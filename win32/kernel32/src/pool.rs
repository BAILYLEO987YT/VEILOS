//! The thread pool, simply: each timer and each work item gets a thread of
//! its own when it first runs, which waits on an event (with a timeout for
//! timers) and calls the callback. A pool of a program's own (CreateThreadpool)
//! is how many of those call at once. Also the interlocked singly-linked
//! lists (SLIST_HEADER), under one lock.

use core::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};

use crate::util::{alloc, free};
use crate::{Bool, Handle};

/// A timer or work item (what PTP_TIMER / PTP_WORK point to).
#[repr(C)]
struct Item {
    pool: *mut Pool,
    callback: u64,
    context: u64,
    /// Signalled to wake the thread (new due time, or closing).
    wake: Handle,
    /// Signalled by the thread after each callback.
    idle: Handle,
    thread: Handle,
    /// Timer: when it's due (milliseconds, GetTickCount64), 0 not set,
    /// and its period. Work: submissions waiting.
    due: AtomicU64,
    period: AtomicU32,
    pending: AtomicU32,
    running: AtomicBool,
    closing: AtomicBool,
    timer: bool,
}

fn event(manual: bool) -> Handle {
    crate::sync::CreateEventW(0, manual as Bool, 0, core::ptr::null())
}

fn new_item(callback: u64, context: u64, env: usize, timer: bool) -> *mut Item {
    let Some(pool) = join(env) else { return core::ptr::null_mut() };
    let p = alloc(core::mem::size_of::<Item>()) as *mut Item;
    if p.is_null() {
        leave_pool(pool);
        return p;
    }
    unsafe {
        p.write(Item {
            pool,
            callback,
            context,
            wake: event(false),
            idle: event(true),
            thread: 0,
            due: AtomicU64::new(0),
            period: AtomicU32::new(0),
            pending: AtomicU32::new(0),
            running: AtomicBool::new(false),
            closing: AtomicBool::new(false),
            timer,
        });
    }
    p
}

unsafe extern "system" fn item_thread(p: u64) -> u32 {
    let it = unsafe { &*(p as *const Item) };
    loop {
        if it.closing.load(Ordering::Acquire) {
            return 0;
        }
        let call = if it.timer {
            let due = it.due.load(Ordering::Acquire);
            let now = crate::time::GetTickCount64();
            if due != 0 && now >= due {
                let period = it.period.load(Ordering::Acquire) as u64;
                it.due.store(if period > 0 { now + period } else { 0 }, Ordering::Release);
                true
            } else {
                let wait = if due == 0 { u32::MAX } else { (due - now).min(u32::MAX as u64 - 1) as u32 };
                crate::sync::WaitForSingleObject(it.wake, wait);
                false
            }
        } else if it.pending.load(Ordering::Acquire) > 0 {
            it.pending.fetch_sub(1, Ordering::AcqRel);
            true
        } else {
            crate::sync::WaitForSingleObject(it.wake, u32::MAX);
            false
        };
        if call {
            it.running.store(true, Ordering::Release);
            crate::sync::ResetEvent(it.idle);
            // Callback(instance, context, timer/work).
            let f: unsafe extern "system" fn(u64, u64, u64) = unsafe { core::mem::transmute(it.callback) };
            in_turn(it.pool, || unsafe { f(0, it.context, p) });
            it.running.store(false, Ordering::Release);
            crate::sync::SetEvent(it.idle);
        }
    }
}

fn start(p: *mut Item) {
    let it = unsafe { &mut *p };
    if it.thread == 0 {
        let mut tid = 0u32;
        it.thread = unsafe { crate::process::CreateThread(0, 0, item_thread as *const () as u64, p as u64, 0, &mut tid) };
    }
    crate::sync::SetEvent(it.wake);
}

/// Wait for a running callback and close the item.
fn close(p: *mut Item) {
    if p.is_null() {
        return;
    }
    let it = unsafe { &*p };
    it.closing.store(true, Ordering::Release);
    crate::sync::SetEvent(it.wake);
    if it.thread != 0 {
        crate::sync::WaitForSingleObject(it.thread, u32::MAX);
        crate::CloseHandle(it.thread);
    }
    crate::CloseHandle(it.wake);
    crate::CloseHandle(it.idle);
    leave_pool(it.pool);
    free(p as *mut u8);
}

// -----| pools |-----

/// What CreateThreadpool makes.
struct Pool {
    /// The program, until CloseThreadpool, and what's in it.
    refs: AtomicU32,
    /// Callbacks at once, and how many there are.
    most: AtomicU32,
    running: AtomicU32,
    /// Signalled as one ends, or more may run.
    turn: Handle,
}

/// The pool TP_CALLBACK_ENVIRON `env` names (null: the process's own, which
/// has no limit here), with one more in it. None: it asks for what isn't here.
fn join(env: usize) -> Option<*mut Pool> {
    if env == 0 {
        return Some(core::ptr::null_mut());
    }
    let (pool, cleanup_group) = unsafe { (*((env + 8) as *const usize) as *mut Pool, *((env + 16) as *const usize)) };
    if cleanup_group != 0 {
        crate::SetLastError(50); // ERROR_NOT_SUPPORTED
        return None;
    }
    if !pool.is_null() {
        unsafe { (*pool).refs.fetch_add(1, Ordering::AcqRel) };
    }
    Some(pool)
}

fn leave_pool(p: *mut Pool) {
    if !p.is_null() && unsafe { (*p).refs.fetch_sub(1, Ordering::AcqRel) } == 1 {
        crate::CloseHandle(unsafe { (*p).turn });
        free(p as *mut u8);
    }
}

/// `f`, once the pool has a thread to spare.
fn in_turn(p: *mut Pool, f: impl FnOnce()) {
    let Some(pool) = (unsafe { p.as_ref() }) else { return f() };
    while pool.running.fetch_update(Ordering::AcqRel, Ordering::Acquire, |n| (n < pool.most.load(Ordering::Acquire)).then_some(n + 1)).is_err() {
        // (The event says one thing once, to one of them: look again anyway.)
        crate::sync::WaitForSingleObject(pool.turn, 20);
    }
    f();
    pool.running.fetch_sub(1, Ordering::AcqRel);
    crate::sync::SetEvent(pool.turn);
}

#[no_mangle]
pub extern "system" fn CreateThreadpool(reserved: usize) -> *mut u8 {
    if reserved != 0 {
        crate::SetLastError(87); // ERROR_INVALID_PARAMETER
        return core::ptr::null_mut();
    }
    let p = alloc(core::mem::size_of::<Pool>()) as *mut Pool;
    if !p.is_null() {
        // 500 threads, as Windows' begin with.
        unsafe { p.write(Pool { refs: AtomicU32::new(1), most: AtomicU32::new(500), running: AtomicU32::new(0), turn: event(false) }) };
    }
    p as *mut u8
}

/// It goes once what's in it has.
#[no_mangle]
pub extern "system" fn CloseThreadpool(p: *mut u8) {
    leave_pool(p as *mut Pool);
}

#[no_mangle]
pub extern "system" fn SetThreadpoolThreadMaximum(p: *mut u8, most: u32) {
    if let Some(pool) = unsafe { (p as *mut Pool).as_ref() } {
        pool.most.store(most.max(1), Ordering::Release);
        crate::sync::SetEvent(pool.turn);
    }
}

/// Threads to have ready. Each item's is made as it's first needed and then
/// kept, so there's always one: any number will do.
#[no_mangle]
pub extern "system" fn SetThreadpoolThreadMinimum(p: *mut u8, _least: u32) -> Bool {
    !p.is_null() as Bool
}

// -----| I/O |-----

/// What PTP_IO points to: a file's completion port, and a thread at it.
struct Io {
    pool: *mut Pool,
    callback: u64,
    context: u64,
    port: Handle,
    /// Started, and not called back or cancelled yet.
    pending: AtomicU32,
    /// Signalled after each callback, and as a mark is passed.
    idle: Handle,
    /// Packets before this mark are dropped; the last one passed.
    drop_to: AtomicU32,
    passed: AtomicU32,
}

/// Packets of its own: that it's closed, and a mark.
const CLOSED: usize = 1;
const MARK: usize = 2;

unsafe extern "system" fn io_thread(p: u64) -> u32 {
    let io = unsafe { &*(p as *const Io) };
    let mut closed = false;
    while !(closed && io.pending.load(Ordering::Acquire) == 0) {
        let (mut bytes, mut key, mut overlapped) = (0u32, 0usize, 0usize);
        let ok = unsafe { crate::iocp::GetQueuedCompletionStatus(io.port, &mut bytes, &mut key, &mut overlapped, u32::MAX) };
        let error = if ok != 0 { 0 } else { crate::GetLastError() };
        match key {
            CLOSED => closed = true,
            MARK => io.passed.store(bytes, Ordering::Release),
            // The port itself failed: nothing comes from it any more.
            _ if overlapped == 0 && ok == 0 => break,
            _ => {
                if io.drop_to.load(Ordering::Acquire) == io.passed.load(Ordering::Acquire) {
                    // Callback(instance, context, overlapped, result, bytes, io).
                    let f: unsafe extern "system" fn(u64, u64, usize, u32, usize, u64) = unsafe { core::mem::transmute(io.callback) };
                    in_turn(io.pool, || unsafe { f(0, io.context, overlapped, error, bytes as usize, p) });
                }
                io.pending.fetch_sub(1, Ordering::AcqRel);
            }
        }
        crate::sync::SetEvent(io.idle);
    }
    crate::CloseHandle(io.port);
    crate::CloseHandle(io.idle);
    leave_pool(io.pool);
    free(p as *mut u8);
    0
}

/// CreateThreadpoolIo(file, callback, context, environment): what's finished
/// on `file` is called back, once StartThreadpoolIo has said it's coming.
#[no_mangle]
pub extern "system" fn CreateThreadpoolIo(file: Handle, callback: u64, context: u64, env: usize) -> *mut u8 {
    let Some(pool) = join(env) else { return core::ptr::null_mut() };
    let port = unsafe { crate::iocp::CreateIoCompletionPort(file, 0, 0, 1) };
    let p = if port != 0 { alloc(core::mem::size_of::<Io>()) as *mut Io } else { core::ptr::null_mut() };
    let failed = |error: u32| {
        if port != 0 {
            crate::CloseHandle(port);
        }
        leave_pool(pool);
        crate::SetLastError(error);
        core::ptr::null_mut()
    };
    if p.is_null() {
        return failed(if port == 0 { crate::GetLastError() } else { 8 }); // ERROR_NOT_ENOUGH_MEMORY
    }
    let idle = event(false);
    unsafe {
        p.write(Io {
            pool, callback, context, port, idle,
            pending: AtomicU32::new(0),
            drop_to: AtomicU32::new(0),
            passed: AtomicU32::new(0),
        });
    }
    let mut tid = 0;
    let h = unsafe { crate::process::CreateThread(0, 0, io_thread as *const () as u64, p as u64, 0, &mut tid) };
    if h == 0 {
        let error = crate::GetLastError();
        crate::CloseHandle(idle);
        free(p as *mut u8);
        return failed(error);
    }
    crate::CloseHandle(h);
    p as *mut u8
}

/// Before each call that starts something on the file.
#[no_mangle]
pub extern "system" fn StartThreadpoolIo(io: *mut u8) {
    if let Some(io) = unsafe { (io as *mut Io).as_ref() } {
        io.pending.fetch_add(1, Ordering::AcqRel);
    }
}

/// ... if that failed: nothing will come.
#[no_mangle]
pub extern "system" fn CancelThreadpoolIo(io: *mut u8) {
    if let Some(io) = unsafe { (io as *mut Io).as_ref() } {
        io.pending.fetch_sub(1, Ordering::AcqRel);
        crate::sync::SetEvent(io.idle);
    }
}

/// Wait for the callbacks of all that's started or, with `cancel`, only for
/// one that's running: those waiting to be called aren't.
#[no_mangle]
pub extern "system" fn WaitForThreadpoolIoCallbacks(io: *mut u8, cancel: Bool) {
    let Some(io) = (unsafe { (io as *mut Io).as_ref() }) else { return };
    if cancel != 0 {
        let mark = io.drop_to.fetch_add(1, Ordering::AcqRel) + 1;
        if crate::iocp::PostQueuedCompletionStatus(io.port, mark, MARK, 0) == 0 {
            io.drop_to.fetch_sub(1, Ordering::AcqRel);
            return;
        }
        while (io.passed.load(Ordering::Acquire).wrapping_sub(mark) as i32) < 0 {
            crate::sync::WaitForSingleObject(io.idle, 10);
        }
        return;
    }
    while io.pending.load(Ordering::Acquire) > 0 {
        crate::sync::WaitForSingleObject(io.idle, 10);
    }
}

/// It goes once all that's started has been called back.
#[no_mangle]
pub extern "system" fn CloseThreadpoolIo(io: *mut u8) {
    if let Some(p) = unsafe { (io as *mut Io).as_ref() } {
        crate::iocp::PostQueuedCompletionStatus(p.port, 0, CLOSED, 0);
    }
}

// -----| timers and work |-----

#[no_mangle]
pub extern "system" fn CreateThreadpoolTimer(callback: u64, context: u64, env: usize) -> *mut u8 {
    new_item(callback, context, env, true) as *mut u8
}

/// due: a FILETIME, negative for relative (100 ns units), null to stop.
#[no_mangle]
pub unsafe extern "system" fn SetThreadpoolTimer(t: *mut u8, due: *const i64, period_ms: u32, _window: u32) {
    let p = t as *mut Item;
    if p.is_null() {
        return;
    }
    let it = unsafe { &*p };
    let now = crate::time::GetTickCount64();
    let when = if due.is_null() {
        0
    } else {
        let d = unsafe { *due };
        if d < 0 {
            now + ((-d) as u64 / 10_000)
        } else if d == 0 {
            now
        } else {
            // Absolute: as a time from now.
            let mut ft = 0u64;
            unsafe { crate::time::GetSystemTimeAsFileTime(&mut ft) };
            now + ((d - ft as i64).max(0) as u64 / 10_000)
        }
    };
    it.period.store(period_ms, Ordering::Release);
    it.due.store(when.max(if due.is_null() { 0 } else { 1 }), Ordering::Release);
    start(p);
}

#[no_mangle]
pub extern "system" fn IsThreadpoolTimerSet(t: *mut u8) -> Bool {
    (!t.is_null() && unsafe { (*(t as *const Item)).due.load(Ordering::Acquire) } != 0) as Bool
}

#[no_mangle]
pub extern "system" fn WaitForThreadpoolTimerCallbacks(t: *mut u8, cancel: Bool) {
    let p = t as *mut Item;
    if p.is_null() {
        return;
    }
    let it = unsafe { &*p };
    if cancel != 0 {
        it.due.store(0, Ordering::Release);
    }
    if it.running.load(Ordering::Acquire) {
        crate::sync::WaitForSingleObject(it.idle, u32::MAX);
    }
}

#[no_mangle]
pub extern "system" fn CloseThreadpoolTimer(t: *mut u8) {
    close(t as *mut Item);
}

#[no_mangle]
pub extern "system" fn CreateThreadpoolWork(callback: u64, context: u64, env: usize) -> *mut u8 {
    new_item(callback, context, env, false) as *mut u8
}

#[no_mangle]
pub extern "system" fn SubmitThreadpoolWork(w: *mut u8) {
    let p = w as *mut Item;
    if p.is_null() {
        return;
    }
    unsafe { (*p).pending.fetch_add(1, Ordering::AcqRel) };
    start(p);
}

#[no_mangle]
pub extern "system" fn WaitForThreadpoolWorkCallbacks(w: *mut u8, cancel: Bool) {
    let p = w as *mut Item;
    if p.is_null() {
        return;
    }
    let it = unsafe { &*p };
    if cancel != 0 {
        it.pending.store(0, Ordering::Release);
    }
    while it.pending.load(Ordering::Acquire) > 0 || it.running.load(Ordering::Acquire) {
        crate::sync::WaitForSingleObject(it.idle, 10);
    }
}

#[no_mangle]
pub extern "system" fn CloseThreadpoolWork(w: *mut u8) {
    close(w as *mut Item);
}

/// A simple callback (instance, context) on a thread of its own.
#[no_mangle]
pub extern "system" fn TrySubmitThreadpoolCallback(callback: u64, context: u64, env: usize) -> Bool {
    let Some(pool) = join(env) else { return 0 };
    // On a plain thread, with the callback, context and pool in a block.
    let block = alloc(24) as *mut u64;
    if block.is_null() {
        leave_pool(pool);
        return 0;
    }
    unsafe {
        *block = callback;
        *block.add(1) = context;
        *block.add(2) = pool as u64;
    }
    unsafe extern "system" fn run(b: u64) -> u32 {
        let (cb, ctx, pool) = unsafe { (*(b as *const u64), *(b as *const u64).add(1), *(b as *const u64).add(2) as *mut Pool) };
        free(b as *mut u8);
        let f: unsafe extern "system" fn(u64, u64) = unsafe { core::mem::transmute(cb) };
        in_turn(pool, || unsafe { f(0, ctx) });
        leave_pool(pool);
        0
    }
    let mut tid = 0;
    let h = unsafe { crate::process::CreateThread(0, 0, run as *const () as u64, block as u64, 0, &mut tid) };
    if h == 0 {
        free(block as *mut u8);
        leave_pool(pool);
        return 0;
    }
    crate::CloseHandle(h);
    1
}

#[no_mangle]
pub extern "system" fn QueueUserWorkItem(f: u64, context: u64, _flags: u32) -> Bool {
    let mut tid = 0;
    let h = unsafe { crate::process::CreateThread(0, 0, f, context, 0, &mut tid) };
    if h == 0 {
        return 0;
    }
    crate::CloseHandle(h);
    1
}

// -----| interlocked singly-linked lists |-----
//
// SLIST_HEADER (16 bytes): the first entry, and a depth count.

static SLIST: AtomicBool = AtomicBool::new(false);

fn locked<R>(f: impl FnOnce() -> R) -> R {
    let mut spins = 0;
    while SLIST.compare_exchange_weak(false, true, Ordering::Acquire, Ordering::Relaxed).is_err() {
        crate::sync::wait_a_turn(&mut spins);
    }
    let r = f();
    SLIST.store(false, Ordering::Release);
    r
}

#[no_mangle]
pub unsafe extern "system" fn InitializeSListHead(h: *mut u64) {
    unsafe {
        *h = 0;
        *h.add(1) = 0;
    }
}

#[no_mangle]
pub unsafe extern "system" fn InterlockedPushEntrySList(h: *mut u64, e: *mut u64) -> *mut u64 {
    locked(|| unsafe {
        let first = *h;
        *e = first;
        *h = e as u64;
        *h.add(1) += 1;
        first as *mut u64
    })
}

/// Push a chain already linked (`list` first, `end` last, `count` entries).
#[no_mangle]
pub unsafe extern "system" fn InterlockedPushListSListEx(h: *mut u64, list: *mut u64, end: *mut u64, count: u32) -> *mut u64 {
    locked(|| unsafe {
        let first = *h;
        *end = first;
        *h = list as u64;
        *h.add(1) += count as u64;
        first as *mut u64
    })
}

#[no_mangle]
pub unsafe extern "system" fn InterlockedPopEntrySList(h: *mut u64) -> *mut u64 {
    locked(|| unsafe {
        let first = *h as *mut u64;
        if !first.is_null() {
            *h = *first;
            *h.add(1) -= 1;
        }
        first
    })
}

#[no_mangle]
pub unsafe extern "system" fn InterlockedFlushSList(h: *mut u64) -> *mut u64 {
    locked(|| unsafe {
        let first = *h as *mut u64;
        *h = 0;
        *h.add(1) = 0;
        first
    })
}

#[no_mangle]
pub unsafe extern "system" fn QueryDepthSList(h: *const u64) -> u16 {
    unsafe { *h.add(1) as u16 }
}

// -----| thread pool waits |-----
//
// Not here yet: CreateThreadpoolWait says so (NULL), and what would act on
// one has nothing to do.

#[no_mangle]
pub extern "system" fn CreateThreadpoolWait(_callback: u64, _context: u64, _env: usize) -> *mut u8 {
    crate::SetLastError(50);
    core::ptr::null_mut()
}

#[no_mangle]
pub extern "system" fn SetThreadpoolWait(_w: *mut u8, _h: Handle, _timeout: *const i64) {}

#[no_mangle]
pub extern "system" fn CloseThreadpoolWait(_w: *mut u8) {}

#[no_mangle]
pub extern "system" fn FreeLibraryWhenCallbackReturns(_instance: *mut u8, _module: u64) {}
