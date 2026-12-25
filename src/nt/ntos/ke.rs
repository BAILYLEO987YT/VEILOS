// IRQL, spinlocks, dispatcher objects (events, semaphores, mutexes) and
// waits, time, bug checks.
//
// IRQL is CR8, the local APIC's task priority, exactly as on Windows x64:
// the WDK's KeGetCurrentIrql / KeRaiseIrql / KeLowerIrql are inline CR8
// reads and writes, so drivers change it without calling in. CR8 = n masks
// interrupt vectors whose top nibble is n or less: at DISPATCH_LEVEL (2),
// VEILOS's PIT tick (0x20) and PS/2 IRQs wait until it drops; USB (0x50) and
// the AP timer (0x40) still come.
//
// Waits poll the object between pauses (`pause`: another thread's turn, or
// a sleep until the next interrupt); nothing in W1 needs a wait list.

use core::sync::atomic::{AtomicI32, AtomicU64, Ordering};

use super::{NtStatus, STATUS_SUCCESS, STATUS_TIMEOUT};

pub const PASSIVE_LEVEL: u8 = 0;
pub const DISPATCH_LEVEL: u8 = 2;

#[cfg(target_os = "none")]
pub fn irql() -> u8 {
    let v: u64;
    unsafe { core::arch::asm!("mov {}, cr8", out(reg) v, options(nomem, nostack, preserves_flags)) };
    v as u8
}

#[cfg(target_os = "none")]
pub fn set_irql(l: u8) {
    unsafe { core::arch::asm!("mov cr8, {}", in(reg) l as u64, options(nomem, nostack, preserves_flags)) };
}

/// tools/hosttests: CR8 can't be touched there.
#[cfg(not(target_os = "none"))]
pub use crate::shims::{irql, set_irql};

pub extern "win64" fn KeGetCurrentIrql() -> u8 {
    irql()
}

pub extern "win64" fn KfRaiseIrql(new: u8) -> u8 {
    let old = irql();
    if new > old {
        set_irql(new);
    }
    old
}

pub extern "win64" fn KeLowerIrql(new: u8) {
    set_irql(new);
    // Back at PASSIVE_LEVEL, where Windows would preempt it: a driver that
    // polls by raising and lowering IRQL (NVIDIA's mode set does, in a work
    // item) shares its CPU, as at KeStallExecutionProcessor.
    if new == 0 && x86_64::instructions::interrupts::are_enabled() {
        crate::sched::kthread::yield_if_slice_used(STALL_SLICE_MS);
    }
}

// -----| spinlocks (KSPIN_LOCK: one pointer-sized word) |-----

fn spin_acquire(lock: *mut u64) {
    let a = unsafe { &*(lock as *const AtomicU64) };
    while a.compare_exchange_weak(0, 1, Ordering::Acquire, Ordering::Relaxed).is_err() {
        core::hint::spin_loop();
    }
}

fn spin_release(lock: *mut u64) {
    unsafe { &*(lock as *const AtomicU64) }.store(0, Ordering::Release);
}

pub extern "win64" fn KeInitializeSpinLock(lock: *mut u64) {
    unsafe { lock.write(0) };
}

pub extern "win64" fn KeAcquireSpinLockRaiseToDpc(lock: *mut u64) -> u8 {
    let old = KfRaiseIrql(DISPATCH_LEVEL);
    spin_acquire(lock);
    old
}

pub extern "win64" fn KeReleaseSpinLock(lock: *mut u64, new: u8) {
    spin_release(lock);
    set_irql(new);
}

pub extern "win64" fn KeAcquireSpinLockAtDpcLevel(lock: *mut u64) {
    spin_acquire(lock);
}

pub extern "win64" fn KeReleaseSpinLockFromDpcLevel(lock: *mut u64) {
    spin_release(lock);
}

pub extern "win64" fn KeTryToAcquireSpinLockAtDpcLevel(lock: *mut u64) -> u8 {
    let a = unsafe { &*(lock as *const AtomicU64) };
    a.compare_exchange(0, 1, Ordering::Acquire, Ordering::Relaxed).is_ok() as u8
}

/// KLOCK_QUEUE_HANDLE: LockQueue { Next, Lock } (16 bytes), then OldIrql.
/// VEILOS keeps the lock as a plain spinlock: the queue is Windows' way to be
/// fair, and drivers never look inside it.
pub extern "win64" fn KeAcquireInStackQueuedSpinLock(lock: *mut u64, handle: *mut u8) {
    let old = KfRaiseIrql(DISPATCH_LEVEL);
    spin_acquire(lock);
    unsafe {
        (handle as *mut u64).write(0);
        (handle as *mut *mut u64).add(1).write(lock);
        handle.add(16).write(old);
    }
}

pub extern "win64" fn KeReleaseInStackQueuedSpinLock(handle: *mut u8) {
    unsafe {
        let lock = (handle as *mut *mut u64).add(1).read();
        let old = handle.add(16).read();
        spin_release(lock);
        set_irql(old);
    }
}

pub extern "win64" fn KeAcquireInStackQueuedSpinLockAtDpcLevel(lock: *mut u64, handle: *mut u8) {
    spin_acquire(lock);
    unsafe { (handle as *mut *mut u64).add(1).write(lock) };
}

pub extern "win64" fn KeReleaseInStackQueuedSpinLockFromDpcLevel(handle: *mut u8) {
    spin_release(unsafe { (handle as *mut *mut u64).add(1).read() });
}

// -----| dispatcher objects |-----
//
// DISPATCHER_HEADER (0x18 bytes): Type (u8) at 0, Size (u8, in dwords) at
// 2, SignalState (i32) at 4, WaitListHead (LIST_ENTRY) at 8.
//
// The state is in the driver's own memory, with no room for anything of
// VEILOS's beside it, so what keeps changes apart is one lock for all of
// them, Windows' dispatcher lock: a wait for all of several objects looks at
// every one and takes every one under it, so nobody sees or gets some of
// them, and there is never anything to give back. Every change to a state
// that a wait can take goes through it (timers' too: dpc.rs). Threads'
// objects don't need it: they are signalled once, and a wait leaves them so.

const NOTIFICATION_EVENT: u8 = 0;
const SYNCHRONIZATION_EVENT: u8 = 1;
const MUTANT: u8 = 2;
const SEMAPHORE: u8 = 5;
const SYNCHRONIZATION_TIMER: u8 = 9;

fn header_init(obj: *mut u8, kind: u8, size_bytes: usize, state: i32) {
    unsafe {
        core::ptr::write_bytes(obj, 0, 0x18);
        obj.write(kind);
        obj.add(2).write((size_bytes / 4) as u8);
        (obj.add(4) as *mut i32).write(state);
        let list = obj.add(8) as *mut u64;
        list.write(list as u64);
        list.add(1).write(list as u64);
    }
}

fn signal(obj: *mut u8) -> &'static AtomicI32 {
    unsafe { &*(obj.add(4) as *const AtomicI32) }
}

static DISPATCHER: spin::Mutex<()> = spin::Mutex::new(());

/// Run `f` holding the dispatcher lock. With interrupts off, as interrupt
/// routines signal objects too; `f` takes no other lock and waits for nothing.
fn dispatcher<R>(f: impl FnOnce() -> R) -> R {
    x86_64::instructions::interrupts::without_interrupts(|| {
        let _held = DISPATCHER.lock();
        f()
    })
}

/// Set an event's or a timer's state; the previous one.
pub fn set_signal(obj: *mut u8, state: i32) -> i32 {
    dispatcher(|| signal(obj).swap(state, Ordering::AcqRel))
}

pub extern "win64" fn KeInitializeEvent(ev: *mut u8, kind: u32, state: u8) {
    header_init(ev, kind as u8, 0x18, state as i32);
}

pub extern "win64" fn KeSetEvent(ev: *mut u8, _increment: i32, _wait: u8) -> i32 {
    let was = set_signal(ev, 1);
    if let Some(e) = super::ob::tied_event(ev) {
        e.set(); // a program's event (ob.rs)
    }
    was
}

pub extern "win64" fn KeResetEvent(ev: *mut u8) -> i32 {
    if let Some(e) = super::ob::tied_event(ev) {
        e.reset();
    }
    set_signal(ev, 0)
}

pub extern "win64" fn KeClearEvent(ev: *mut u8) {
    if let Some(e) = super::ob::tied_event(ev) {
        e.reset();
    }
    set_signal(ev, 0);
}

pub extern "win64" fn KeReadStateEvent(ev: *mut u8) -> i32 {
    signal(ev).load(Ordering::Acquire)
}

/// KSEMAPHORE: header, then Limit (i32) at 0x18.
pub extern "win64" fn KeInitializeSemaphore(sem: *mut u8, count: i32, limit: i32) {
    header_init(sem, SEMAPHORE, 0x20, count);
    unsafe { (sem.add(0x18) as *mut i32).write(limit) };
}

pub extern "win64" fn KeReleaseSemaphore(sem: *mut u8, _increment: i32, adjustment: i32, _wait: u8) -> i32 {
    let limit = unsafe { (sem.add(0x18) as *const i32).read() };
    dispatcher(|| {
        let s = signal(sem);
        let old = s.load(Ordering::Acquire);
        // Over the limit, the count stays as it was.
        if let Some(new) = old.checked_add(adjustment).filter(|&n| n <= limit) {
            s.store(new, Ordering::Release);
        }
        old
    })
}

/// KMUTANT: header, then MutantListEntry (0x18), OwnerThread (0x28), Abandoned
/// (0x30), ApcDisable (0x31). As Windows keeps it: SignalState 1 = free,
/// and 1 - n while its owner holds it n times over (a mutex is recursive
/// for its owner). OwnerThread is the owner's KeGetCurrentThread.
const MUTANT_OWNER: usize = 0x28;

pub extern "win64" fn KeInitializeMutex(m: *mut u8, _level: u32) {
    header_init(m, MUTANT, 0x38, 1);
    unsafe { core::ptr::write_bytes(m.add(0x18), 0, 0x20) };
}

fn mutant_owner(m: *mut u8) -> &'static AtomicU64 {
    unsafe { &*(m.add(MUTANT_OWNER) as *const AtomicU64) }
}

/// KeReleaseMutex: one hold less; free once the last is given back. The
/// previous SignalState.
pub extern "win64" fn KeReleaseMutex(m: *mut u8, _wait: u8) -> i32 {
    dispatcher(|| {
        let s = signal(m);
        let old = s.load(Ordering::Acquire);
        if old >= 1 {
            return old; // not held (Windows bugchecks: MUTANT_NOT_OWNED)
        }
        if old == 0 {
            mutant_owner(m).store(0, Ordering::Release);
        }
        s.store(old + 1, Ordering::Release);
        old
    })
}

pub extern "win64" fn KeReadStateMutex(m: *mut u8) -> i32 {
    signal(m).load(Ordering::Acquire)
}

/// Would a wait for `obj` be over? (Only a look: `take_all` ends it.)
fn signalled(obj: *mut u8) -> bool {
    let state = signal(obj).load(Ordering::Acquire);
    match unsafe { obj.read() } {
        SYNCHRONIZATION_EVENT | SYNCHRONIZATION_TIMER => state == 1,
        // Free, or this thread's already.
        MUTANT => state > 0 || mutant_owner(obj).load(Ordering::Acquire) == crate::arch::smp::current_thread(),
        _ => state > 0,
    }
}

/// What ending a wait does to `obj`, seen signalled since the dispatcher
/// lock was taken.
fn satisfy(obj: *mut u8) {
    let s = signal(obj);
    let state = s.load(Ordering::Relaxed);
    match unsafe { obj.read() } {
        SYNCHRONIZATION_EVENT | SYNCHRONIZATION_TIMER => s.store(0, Ordering::Release),
        MUTANT => {
            if state > 0 {
                mutant_owner(obj).store(crate::arch::smp::current_thread(), Ordering::Release);
            }
            s.store(state - 1, Ordering::Release);
        }
        // (Its last count may have gone to the same semaphore, named twice.)
        SEMAPHORE if state > 0 => s.store(state - 1, Ordering::Release),
        _ => {}
    }
}

/// Take every one of `objs` if all are signalled at once, else change none.
fn take_all(objs: &[*mut u8]) -> bool {
    let ready = || objs.iter().all(|&o| signalled(o));
    // A look first without the lock: most of a waiting thread's find nothing.
    ready() && dispatcher(|| {
        let all = ready();
        if all {
            objs.iter().for_each(|&o| satisfy(o));
        }
        all
    })
}

/// Take the object if it's signalled; true if this wait is satisfied.
fn try_take(obj: *mut u8) -> bool {
    take_all(&[obj])
}

/// A Windows timeout (100 ns units; negative = relative, positive =
/// absolute system time) as a deadline in TSC-calibrated milliseconds,
/// None for "wait forever".
fn deadline(timeout: *const i64) -> Option<u64> {
    if timeout.is_null() {
        return None;
    }
    let t = unsafe { timeout.read() };
    let now = crate::arch::time::now_ms();
    Some(if t < 0 {
        now + ((-t) as u64).div_ceil(10_000)
    } else {
        let sys = system_time();
        now + (t.saturating_sub(sys).max(0) as u64).div_ceil(10_000)
    })
}

/// Wait until `done()` (another part of ntos's own wait: KeRemoveQueue).
pub fn wait_for(done: impl FnMut() -> bool, timeout: *const i64) -> NtStatus {
    wait_until(done, timeout, 0)
}

/// While spinning on a lock or a busy object: pause below DISPATCH_LEVEL,
/// just spin at or above it.
pub fn pause_at_current_irql() {
    if irql() < DISPATCH_LEVEL {
        pause();
    } else {
        core::hint::spin_loop();
    }
}

/// Every wait's loop (one object, several, a delay, a queue). `what`: the
/// object waited on (the first of several), 0 for none. While tracing, a
/// wait not over at once is noted for the long-wait log.
fn wait_until(mut done: impl FnMut() -> bool, timeout: *const i64, what: u64) -> NtStatus {
    let end = deadline(timeout);
    if done() {
        return STATUS_SUCCESS;
    }
    let token = super::tracing().then(|| wait_begin(what as *mut u8, timeout));
    let st = loop {
        if done() {
            break STATUS_SUCCESS;
        }
        if end.is_some_and(|e| crate::arch::time::now_ms() >= e) {
            break STATUS_TIMEOUT;
        }
        if irql() < DISPATCH_LEVEL {
            pause();
        } else {
            core::hint::spin_loop();
        }
    };
    if let Some(t) = token {
        wait_end(t);
    }
    st
}

/// Between looks at what a wait waits for, below DISPATCH_LEVEL: another
/// thread on this CPU if one is ready (a driver's own system thread or work
/// item, say), else sleep until the next interrupt. A program's system call
/// runs with interrupts off, and a driver's IOCTL waits inside one: then
/// interrupts are on only for the HLT, as VEILOS's own waits
/// (nt_syscalls::wait_a_little) do it, so the tick that fires timers and
/// DPCs still comes. Elsewhere they're left as they were.
fn pause() {
    use x86_64::instructions::interrupts;
    if crate::sched::kthread::idle_yield() {
        return;
    }
    let were_on = interrupts::are_enabled();
    let t0 = unsafe { core::arch::x86_64::_rdtsc() };
    interrupts::enable_and_hlt();
    let slept = unsafe { core::arch::x86_64::_rdtsc() }.wrapping_sub(t0);
    crate::sched::kthread::woke();
    if !were_on {
        interrupts::disable();
    }
    // Idle time, not the waiting thread's (the Task Manager's CPU).
    crate::sched::kthread::halted(slept);
}

pub extern "win64" fn KeWaitForSingleObject(obj: *mut u8, _reason: u32, _mode: u8, _alertable: u8, timeout: *const i64) -> NtStatus {
    let st = wait_until(|| try_take(obj), timeout, obj as u64);
    if st == STATUS_TIMEOUT && super::tracing() {
        note_timeout(obj, timeout);
    }
    st
}

// While tracing: the waits under way, so a driver stuck waiting (its
// start-up on the PC stopped with no error and no timed-out wait) can be
// named: what, since when, the thread, and the driver frames on its stack.

struct Waiting {
    token: u64,
    obj: u64,
    thread: u64,
    since: u64,
    timeout: i64,
    frames: [u64; 8],
    n: usize,
}

static WAITS: spin::Mutex<alloc::vec::Vec<Waiting>> = spin::Mutex::new(alloc::vec::Vec::new());
static WAIT_TOKEN: AtomicU64 = AtomicU64::new(1);

fn wait_begin(obj: *mut u8, timeout: *const i64) -> u64 {
    let token = WAIT_TOKEN.fetch_add(1, Ordering::Relaxed);
    let rsp: u64;
    unsafe { core::arch::asm!("mov {}, rsp", out(reg) rsp, options(nomem, nostack, preserves_flags)) };
    let mut frames = [0u64; 8];
    let n = super::seh::scan_stack(rsp, &mut frames);
    let w = Waiting {
        token,
        obj: obj as u64,
        thread: crate::arch::smp::current_thread(),
        since: crate::arch::time::now_ms(),
        timeout: if timeout.is_null() { i64::MIN } else { unsafe { timeout.read() } },
        frames,
        n,
    };
    x86_64::instructions::interrupts::without_interrupts(|| WAITS.lock().push(w));
    token
}

fn wait_end(token: u64) {
    x86_64::instructions::interrupts::without_interrupts(|| WAITS.lock().retain(|w| w.token != token));
}

/// Log the waits under way for at least `min_ms`: the object (kind, state,
/// a mutex's owner), the waiting thread, how long, and its driver frames.
pub fn log_long_waits(min_ms: u64) {
    let now = crate::arch::time::now_ms();
    let lines: alloc::vec::Vec<alloc::string::String> = x86_64::instructions::interrupts::without_interrupts(|| {
        WAITS.lock().iter().filter(|w| now.saturating_sub(w.since) >= min_ms).map(|w| {
            let obj = w.obj as *mut u8;
            let what = if obj.is_null() {
                alloc::string::String::from("no object (a delay or a queue)")
            } else {
                let kind = unsafe { obj.read() };
                let owner = if kind == MUTANT { mutant_owner(obj).load(Ordering::Relaxed) } else { 0 };
                let mut at = alloc::string::String::new();
                let _ = super::seh::write_address(&mut at, w.obj);
                alloc::format!("{} (kind {}, signal {}, owner {:#x})", at, kind, signal(obj).load(Ordering::Relaxed), owner)
            };
            let mut s = alloc::format!(
                "[NTOS] trace: thread {:#x} has waited {} s on {}, timeout {}:",
                w.thread, now.saturating_sub(w.since) / 1000, what,
                if w.timeout == i64::MIN { alloc::string::String::from("none") } else { alloc::format!("{} ms", w.timeout.unsigned_abs() / 10_000) }
            );
            for &f in &w.frames[..w.n] {
                s.push(' ');
                let _ = super::seh::write_address(&mut s, f);
            }
            s
        }).collect()
    });
    for l in lines {
        crate::serial_println!("{}", l);
    }
}

/// While tracing: a wait on `obj` that timed out, logged the first time
/// and every 10000th (a driver waiting in a loop for something VEILOS
/// never signals timed out 200000 times on the test PC): the object's kind,
/// state, owner if a mutex, and the timeout.
fn note_timeout(obj: *mut u8, timeout: *const i64) {
    static SEEN: spin::Mutex<alloc::vec::Vec<(u64, u64)>> = spin::Mutex::new(alloc::vec::Vec::new());
    let Some(mut seen) = SEEN.try_lock() else { return };
    let n = match seen.iter_mut().find(|e| e.0 == obj as u64) {
        Some(e) => {
            e.1 += 1;
            e.1
        }
        None => {
            if seen.len() >= 64 {
                return;
            }
            seen.push((obj as u64, 1));
            1
        }
    };
    drop(seen);
    if n != 1 && n % 10_000 != 0 {
        return;
    }
    let kind = unsafe { obj.read() };
    let name = match kind {
        NOTIFICATION_EVENT => "notification event",
        SYNCHRONIZATION_EVENT => "synchronization event",
        MUTANT => "mutex",
        SEMAPHORE => "semaphore",
        8 => "notification timer",
        SYNCHRONIZATION_TIMER => "synchronization timer",
        6 => "thread",
        _ => "object",
    };
    let owner = if kind == MUTANT { mutant_owner(obj).load(Ordering::Relaxed) } else { 0 };
    let t = if timeout.is_null() { 0 } else { unsafe { timeout.read() } };
    let mut at = alloc::string::String::new();
    let _ = super::seh::write_address(&mut at, obj as u64);
    crate::serial_println!(
        "[NTOS] trace: wait #{} on {} ({} {}, signal {}, owner {:#x}) timed out after {} ms; this thread {:#x}",
        n, at, name, kind, signal(obj).load(Ordering::Relaxed), owner, t.unsigned_abs() / 10_000,
        crate::arch::smp::current_thread()
    );
}

/// WaitAny (1): the index of the object that ended the wait; WaitAll (0):
/// STATUS_SUCCESS once all are signalled at the same time, and only then is
/// any of them taken.
pub extern "win64" fn KeWaitForMultipleObjects(
    count: u32,
    objs: *const *mut u8,
    wait_type: u32,
    _reason: u32,
    _mode: u8,
    _alertable: u8,
    timeout: *const i64,
    _blocks: *mut u8,
) -> NtStatus {
    let objs = unsafe { core::slice::from_raw_parts(objs, count as usize) };
    if wait_type == 1 {
        let mut which = 0;
        let st = wait_until(
            || {
                for (i, &o) in objs.iter().enumerate() {
                    if try_take(o) {
                        which = i;
                        return true;
                    }
                }
                false
            },
            timeout,
            objs.first().map_or(0, |&o| o as u64),
        );
        if st == STATUS_SUCCESS { which as NtStatus } else { st }
    } else {
        wait_until(|| take_all(objs), timeout, objs.first().map_or(0, |&o| o as u64))
    }
}

pub extern "win64" fn KeDelayExecutionThread(_mode: u8, _alertable: u8, interval: *const i64) -> NtStatus {
    let _ = wait_until(|| false, interval, 0);
    STATUS_SUCCESS
}

// -----| time |-----

/// Windows system time: 100 ns units since 1601-01-01 UTC: the shared
/// page's (the clock chip's, in UTC: sys::timezone), as programs see it.
/// (The network's clock offset, which only an NTP answer sets and nothing
/// asks for yet, gave drivers 1970.)
pub fn system_time() -> i64 {
    match crate::nt::kusd::system_time() {
        0 => {
            const UNIX_TO_1601_US: i64 = 11_644_473_600_000_000;
            (crate::net::network::wall_clock_us() + UNIX_TO_1601_US) * 10
        }
        t => t as i64,
    }
}

pub extern "win64" fn KeQuerySystemTimePrecise(out: *mut i64) {
    unsafe { out.write(system_time()) };
}

pub extern "win64" fn KeQuerySystemTime(out: *mut i64) {
    unsafe { out.write(system_time()) };
}

/// UTC to local time, in the time zone chosen (sys::timezone).
pub extern "win64" fn ExSystemTimeToLocalTime(sys: *const i64, local: *mut i64) {
    let t = unsafe { sys.read() };
    let secs = t.div_euclid(10_000_000);
    let rest = t.rem_euclid(10_000_000);
    unsafe { local.write(crate::sys::timezone::utc_to_local(secs) * 10_000_000 + rest) };
}

/// The clock interrupt's period in 100 ns units: VEILOS's tick is 1 ms.
pub extern "win64" fn KeQueryTimeIncrement() -> u32 {
    10_000
}

/// hal.dll: a counter (the TSC) and its frequency.
pub extern "win64" fn KeQueryPerformanceCounter(freq: *mut i64) -> i64 {
    if !freq.is_null() {
        unsafe { freq.write(crate::arch::time::tsc_hz() as i64) };
    }
    unsafe { core::arch::x86_64::_rdtsc() as i64 }
}

/// How long a driver thread may busy-wait in KeStallExecutionProcessor at
/// PASSIVE_LEVEL before the other threads on its CPU get a turn.
const STALL_SLICE_MS: u64 = 10;

/// KeStallExecutionProcessor(MicroSeconds): spin. At PASSIVE_LEVEL, once the
/// thread has had its slice, the CPU's other threads get a turn too. Windows
/// preempts a thread that polls like this; VEILOS's kernel threads switch
/// only where they choose to, and a driver polling here for something its
/// own work item does (NVIDIA's start-up waiting on a display mode change,
/// its work items queued on the polling thread's CPU) would wait forever.
/// At PASSIVE_LEVEL the driver holds no spinlock, and VEILOS holds nothing
/// here.
pub extern "win64" fn KeStallExecutionProcessor(us: u32) {
    crate::arch::time::spin_until(us as u64, || false);
    if irql() == 0 && x86_64::instructions::interrupts::are_enabled() {
        crate::sched::kthread::yield_if_slice_used(STALL_SLICE_MS);
    }
}

pub extern "win64" fn KeQueryInterruptTime() -> u64 {
    crate::arch::time::now_ms() * 10_000
}

// -----| processors |-----

pub extern "win64" fn KeQueryActiveProcessorCount(affinity: *mut u64) -> u32 {
    let n = crate::arch::smp::CPU_ONLINE.load(Ordering::Relaxed).count_ones();
    if !affinity.is_null() {
        unsafe { affinity.write(if n >= 64 { u64::MAX } else { (1u64 << n) - 1 }) };
    }
    n
}

pub extern "win64" fn KeGetCurrentProcessorNumberEx(number: *mut u8) -> u32 {
    let cpu = crate::arch::smp::cpu_index() as u32;
    if !number.is_null() {
        unsafe {
            (number as *mut u16).write(0); // group
            number.add(2).write(cpu as u8);
            number.add(3).write(0);
        }
    }
    cpu
}

// -----| critical regions (APC disabling): nothing to do without APCs |-----

pub extern "win64" fn KeEnterCriticalRegion() {}
pub extern "win64" fn KeLeaveCriticalRegion() {}

// -----| bug checks |-----

pub extern "win64" fn KeBugCheckEx(code: u32, p1: u64, p2: u64, p3: u64, p4: u64) -> ! {
    panic!("driver bug check {:#010x} ({:#x}, {:#x}, {:#x}, {:#x})", code, p1, p2, p3, p4);
}

pub extern "win64" fn KeBugCheck(code: u32) -> ! {
    KeBugCheckEx(code, 0, 0, 0, 0)
}
