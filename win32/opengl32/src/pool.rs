//! Threads that share a draw's work (WIN32_DESIGN.md G6): one for each CPU
//! besides the caller's own, made when the first big enough job comes and
//! asleep between jobs. If another context's thread is using them the
//! caller does its job alone.

use core::sync::atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering};

#[link(name = "kernel32", kind = "raw-dylib")]
unsafe extern "system" {
    fn CreateThread(attrs: usize, stack: usize, start: unsafe extern "system" fn(*mut u8) -> u32, param: *mut u8, flags: u32, id: *mut u32) -> usize;
    fn CloseHandle(h: usize) -> i32;
    fn GetSystemInfo(info: *mut [u64; 8]);
    fn CreateSemaphoreW(attrs: usize, initial: i32, max: i32, name: usize) -> usize;
    fn ReleaseSemaphore(h: usize, n: i32, prev: *mut i32) -> i32;
    fn WaitForSingleObject(h: usize, ms: u32) -> u32;
    fn GetModuleHandleExW(flags: u32, addr: usize, out: *mut usize) -> i32;
}

/// As many threads as this take part, the caller included.
pub const MAX: usize = 16;

static BUSY: AtomicBool = AtomicBool::new(false);
static THREADS: AtomicUsize = AtomicUsize::new(0);
static WAKE: AtomicUsize = AtomicUsize::new(0);
static DONE: AtomicUsize = AtomicUsize::new(0);
static JOB: AtomicUsize = AtomicUsize::new(0);
static NEXT_ID: AtomicUsize = AtomicUsize::new(1);

struct Job<'a> {
    /// (task, worker)
    f: &'a (dyn Fn(usize, usize) + Sync),
    tasks: usize,
    next: AtomicUsize,
    /// Workers still to finish.
    left: AtomicU32,
}

impl Job<'_> {
    fn work(&self, worker: usize) {
        loop {
            let i = self.next.fetch_add(1, Ordering::Relaxed);
            if i >= self.tasks {
                return;
            }
            (self.f)(i, worker);
        }
    }
}

unsafe extern "system" fn main(_: *mut u8) -> u32 {
    let id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
    loop {
        unsafe { WaitForSingleObject(WAKE.load(Ordering::Acquire), u32::MAX) };
        let j = unsafe { &*(JOB.load(Ordering::Acquire) as *const Job) };
        j.work(id);
        // The last one out wakes the caller; the job may be gone after.
        if j.left.fetch_sub(1, Ordering::AcqRel) == 1 {
            unsafe { ReleaseSemaphore(DONE.load(Ordering::Acquire), 1, core::ptr::null_mut()) };
        }
    }
}

/// Threads made, the caller's included; makes them the first time.
fn threads() -> usize {
    let n = THREADS.load(Ordering::Acquire);
    if n != 0 {
        return n;
    }
    unsafe {
        let mut si = [0u64; 8];
        GetSystemInfo(&mut si);
        let cpus = (si[4] as u32 as usize).clamp(1, MAX);
        let (wake, done) = (CreateSemaphoreW(0, 0, i32::MAX, 0), CreateSemaphoreW(0, 0, i32::MAX, 0));
        let mut made = 1;
        if wake != 0 && done != 0 {
            WAKE.store(wake, Ordering::Release);
            DONE.store(done, Ordering::Release);
            // The threads run this DLL's code: it must stay loaded.
            let mut m = 0;
            GetModuleHandleExW(1 | 4, threads as *const () as usize, &mut m);
            for _ in 1..cpus {
                let h = CreateThread(0, 1 << 20, main, core::ptr::null_mut(), 0, core::ptr::null_mut());
                if h == 0 {
                    break;
                }
                CloseHandle(h);
                made += 1;
            }
        }
        THREADS.store(made, Ordering::Release);
        made
    }
}

/// Run `f(task, worker)` for each task, on every CPU; `worker` is below
/// MAX, and no two threads have the same one at once.
pub fn run(tasks: usize, f: &(dyn Fn(usize, usize) + Sync)) {
    if tasks <= 1 || BUSY.compare_exchange(false, true, Ordering::Acquire, Ordering::Relaxed).is_err() {
        (0..tasks).for_each(|i| f(i, 0));
        return;
    }
    let helpers = (threads() - 1).min(tasks - 1);
    if helpers == 0 {
        BUSY.store(false, Ordering::Release);
        (0..tasks).for_each(|i| f(i, 0));
        return;
    }
    let j = Job { f, tasks, next: AtomicUsize::new(0), left: AtomicU32::new(helpers as u32) };
    JOB.store(&j as *const Job as usize, Ordering::Release);
    unsafe {
        ReleaseSemaphore(WAKE.load(Ordering::Acquire), helpers as i32, core::ptr::null_mut());
        j.work(0);
        WaitForSingleObject(DONE.load(Ordering::Acquire), u32::MAX);
    }
    BUSY.store(false, Ordering::Release);
}
