//! Waits kept by kernel32 itself, each on a thread of its own as the thread
//! pool's are (pool.rs): RegisterWaitForSingleObject, and waitable timers
//! (an event the timer's thread signals when it's due).

use core::sync::atomic::{AtomicU32, AtomicU64, Ordering};

use crate::util::{alloc, free};
use crate::{Bool, Handle};

const WAIT_TIMEOUT: u32 = 258;
const INVALID_HANDLE_VALUE: Handle = usize::MAX as Handle;
const WT_EXECUTEONLYONCE: u32 = 8;
const DUPLICATE_SAME_ACCESS: u32 = 2;
const ERROR_INVALID_PARAMETER: u32 = 87;
const ERROR_IO_PENDING: u32 = 997;

fn event(manual: bool) -> Handle {
    crate::sync::CreateEventW(0, manual as Bool, 0, core::ptr::null())
}

fn thread(start: unsafe extern "system" fn(u64) -> u32, param: u64, tid: &mut u32) -> Handle {
    unsafe { crate::process::CreateThread(0, 0, start as *const () as u64, param, 0, tid) }
}


// -----| RegisterWaitForSingleObject |-----

#[repr(C)]
struct Wait {
    /// A handle of its own: the program may close the one it gave as soon as
    /// the wait is unregistered.
    object: Handle,
    callback: u64,
    context: u64,
    ms: u32,
    flags: u32,
    cancel: Handle,
    /// Its thread's, which says so itself: a callback can come before
    /// CreateThread has returned.
    tid: AtomicU32,
    /// RUNNING and CANCELLED.
    state: AtomicU32,
    /// The event to set once the running callback is done (0: none). Stored
    /// before CANCELLED is.
    completion: AtomicU64,
    /// The thread, and the registration: the last to go frees it.
    holders: AtomicU32,
}

/// In its callback.
const RUNNING: u32 = 1;
/// Unregistered: no callback begins any more.
const CANCELLED: u32 = 2;

fn let_go(p: *mut Wait) {
    let w = unsafe { &*p };
    if w.holders.fetch_sub(1, Ordering::AcqRel) == 1 {
        crate::CloseHandle(w.object);
        crate::CloseHandle(w.cancel);
        free(p as *mut u8);
    }
}

unsafe extern "system" fn wait_thread(p: u64) -> u32 {
    let w = unsafe { &*(p as *const Wait) };
    w.tid.store(crate::GetCurrentThreadId(), Ordering::Release);
    let handles = [w.cancel, w.object];
    loop {
        let r = unsafe { crate::process::WaitForMultipleObjects(2, handles.as_ptr(), 0, w.ms) };
        if r != 1 && r != WAIT_TIMEOUT {
            break; // cancelled, or the object can't be waited for
        }
        if w.state.compare_exchange(0, RUNNING, Ordering::AcqRel, Ordering::Acquire).is_err() {
            break; // unregistered as the object was signalled
        }
        // WAITORTIMERCALLBACK(context, timed_out)
        let f: unsafe extern "system" fn(u64, u8) = unsafe { core::mem::transmute(w.callback) };
        unsafe { f(w.context, (r == WAIT_TIMEOUT) as u8) };
        if w.state.fetch_and(!RUNNING, Ordering::AcqRel) & CANCELLED != 0 {
            let done = w.completion.load(Ordering::Acquire) as Handle;
            if done != 0 {
                crate::sync::SetEvent(done);
            }
            break;
        }
        if w.flags & WT_EXECUTEONLYONCE != 0 {
            break;
        }
    }
    let_go(p as *mut Wait);
    0
}

#[no_mangle]
pub unsafe extern "system" fn RegisterWaitForSingleObject(out: *mut Handle, object: Handle, callback: u64, context: u64, ms: u32, flags: u32) -> Bool {
    if out.is_null() {
        crate::SetLastError(ERROR_INVALID_PARAMETER);
        return 0;
    }
    let me = crate::GetCurrentProcess();
    let mut own: Handle = 0;
    if unsafe { crate::process::DuplicateHandle(me, object, me, &mut own, 0, 0, DUPLICATE_SAME_ACCESS) } == 0 {
        return 0; // (with its error)
    }
    let p = alloc(core::mem::size_of::<Wait>()) as *mut Wait;
    if p.is_null() {
        crate::CloseHandle(own);
        crate::SetLastError(8); // ERROR_NOT_ENOUGH_MEMORY
        return 0;
    }
    let cancel = event(true);
    unsafe {
        p.write(Wait {
            object: own,
            callback,
            context,
            ms,
            flags,
            cancel,
            tid: AtomicU32::new(0),
            state: AtomicU32::new(0),
            completion: AtomicU64::new(0),
            holders: AtomicU32::new(2),
        });
        // Before its thread starts: the callback may look for it there.
        *out = p as Handle;
    }
    let mut tid = 0;
    let started = if cancel != 0 { thread(wait_thread, p as u64, &mut tid) } else { 0 };
    if started == 0 {
        // (With the error of what couldn't be made.)
        let e = crate::GetLastError();
        unsafe { *out = 0 };
        if cancel != 0 {
            crate::CloseHandle(cancel);
        }
        crate::CloseHandle(own);
        free(p as *mut u8);
        crate::SetLastError(e);
        return 0;
    }
    crate::CloseHandle(started);
    1
}

/// UnregisterWaitEx(wait, completion): no callback begins after it. One that
/// is running is waited for with INVALID_HANDLE_VALUE (unless called from
/// it); else the answer is ERROR_IO_PENDING, and an event given is set once
/// the callback is done, or at once if none runs. The wait's thread is never
/// waited for: on a busy machine it takes a while to end, and Chrome's main
/// thread, which calls this for each process it starts, stood still meanwhile
/// (BROWSER_DESIGN.md, "Google's own build").
#[no_mangle]
pub unsafe extern "system" fn UnregisterWaitEx(wait: Handle, completion: Handle) -> Bool {
    let p = wait as *mut Wait;
    if p.is_null() {
        crate::SetLastError(6); // ERROR_INVALID_HANDLE
        return 0;
    }
    let w = unsafe { &*p };
    let blocks = completion == INVALID_HANDLE_VALUE;
    let mine = w.tid.load(Ordering::Acquire) == crate::GetCurrentThreadId();
    let done = match completion {
        INVALID_HANDLE_VALUE if mine => 0,
        INVALID_HANDLE_VALUE => event(true),
        e => e,
    };
    w.completion.store(done as u64, Ordering::Release);
    let running = w.state.fetch_or(CANCELLED, Ordering::AcqRel) & RUNNING != 0;
    crate::sync::SetEvent(w.cancel);
    if blocks {
        if running && done != 0 {
            crate::sync::WaitForSingleObject(done, u32::MAX);
        } else if running && !mine {
            // No event could be made.
            while w.state.load(Ordering::Acquire) & RUNNING != 0 {
                crate::time::Sleep(1);
            }
        }
        if done != 0 {
            crate::CloseHandle(done);
        }
    } else if !running && done != 0 {
        crate::sync::SetEvent(done);
    }
    let_go(p);
    if running && !blocks {
        crate::SetLastError(ERROR_IO_PENDING);
        return 0;
    }
    1
}

#[no_mangle]
pub unsafe extern "system" fn UnregisterWait(wait: Handle) -> Bool {
    unsafe { UnregisterWaitEx(wait, 0) }
}

// -----| waitable timers |-----

#[repr(C)]
struct Timer {
    event: Handle,
    wake: Handle,
    /// When it's due (GetTickCount64 milliseconds), 0 if not set.
    due: AtomicU64,
    period: AtomicU32,
}

/// Timers by their event handle.
const MAX_TIMERS: usize = 256;
static TIMERS: [AtomicU64; MAX_TIMERS] = [const { AtomicU64::new(0) }; MAX_TIMERS];

fn timer(h: Handle) -> Option<&'static Timer> {
    TIMERS.iter().map(|t| t.load(Ordering::Acquire)).filter(|&p| p != 0).map(|p| unsafe { &*(p as *const Timer) }).find(|t| t.event == h)
}

unsafe extern "system" fn timer_thread(p: u64) -> u32 {
    let t = unsafe { &*(p as *const Timer) };
    loop {
        let due = t.due.load(Ordering::Acquire);
        let now = crate::time::GetTickCount64();
        if due != 0 && now >= due {
            let period = t.period.load(Ordering::Acquire) as u64;
            // Unless SetWaitableTimer moved it meanwhile.
            let next = if period > 0 { due + period } else { 0 };
            if t.due.compare_exchange(due, next, Ordering::AcqRel, Ordering::Acquire).is_ok() {
                crate::sync::SetEvent(t.event);
            }
            continue;
        }
        let ms = if due == 0 { u32::MAX } else { (due - now).min(u32::MAX as u64 - 1) as u32 };
        crate::sync::WaitForSingleObject(t.wake, ms);
    }
}

/// CREATE_WAITABLE_TIMER_MANUAL_RESET (1) in `flags`; high resolution (2)
/// asks nothing more of a millisecond timer.
#[no_mangle]
pub extern "system" fn CreateWaitableTimerExW(_sa: usize, _name: *const u16, flags: u32, _access: u32) -> Handle {
    let p = alloc(core::mem::size_of::<Timer>()) as *mut Timer;
    if p.is_null() {
        crate::SetLastError(8);
        return 0;
    }
    let Some(slot) = TIMERS.iter().find(|t| t.compare_exchange(0, p as u64, Ordering::AcqRel, Ordering::Acquire).is_ok()) else {
        free(p as *mut u8);
        crate::SetLastError(8);
        return 0;
    };
    let h = event(flags & 1 != 0);
    unsafe { p.write(Timer { event: h, wake: event(false), due: AtomicU64::new(0), period: AtomicU32::new(0) }) };
    let _ = slot;
    let mut tid = 0;
    let th = thread(timer_thread, p as u64, &mut tid);
    crate::CloseHandle(th);
    h
}

#[no_mangle]
pub extern "system" fn CreateWaitableTimerW(sa: usize, manual: Bool, name: *const u16) -> Handle {
    CreateWaitableTimerExW(sa, name, (manual != 0) as u32, 0)
}

/// due: a FILETIME, negative for relative (100 ns units). Completion
/// routines (APCs) aren't run.
#[no_mangle]
pub unsafe extern "system" fn SetWaitableTimer(h: Handle, due: *const i64, period_ms: i32, _apc: u64, _arg: u64, _resume: Bool) -> Bool {
    let Some(t) = timer(h) else {
        crate::SetLastError(6);
        return 0;
    };
    if due.is_null() {
        crate::SetLastError(87);
        return 0;
    }
    let now = crate::time::GetTickCount64();
    let d = unsafe { *due };
    let when = if d < 0 {
        now + ((-d) as u64).div_ceil(10_000)
    } else {
        let mut ft = 0u64;
        unsafe { crate::time::GetSystemTimeAsFileTime(&mut ft) };
        now + ((d - ft as i64).max(0) as u64).div_ceil(10_000)
    };
    crate::sync::ResetEvent(h);
    t.period.store(period_ms.max(0) as u32, Ordering::Release);
    t.due.store(when.max(1), Ordering::Release);
    crate::sync::SetEvent(t.wake);
    1
}

#[no_mangle]
pub unsafe extern "system" fn SetWaitableTimerEx(h: Handle, due: *const i64, period_ms: i32, apc: u64, arg: u64, _context: usize, _delay: u32) -> Bool {
    unsafe { SetWaitableTimer(h, due, period_ms, apc, arg, 0) }
}

#[no_mangle]
pub extern "system" fn CancelWaitableTimer(h: Handle) -> Bool {
    let Some(t) = timer(h) else {
        crate::SetLastError(6);
        return 0;
    };
    t.due.store(0, Ordering::Release);
    crate::sync::SetEvent(t.wake);
    1
}
