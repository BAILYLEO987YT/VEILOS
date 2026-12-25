//! The crew runtime (NATIVE_ABI_DESIGN.md §4): the app's work cut into
//! pieces and run on one worker per CPU.
//!
//! The crew is started on first use (`veil_crew_workers`, or any crew
//! function): `veil_sys_topology` says which CPUs the app may use, and
//! `veil_crew_create` starts a worker pinned to each. Each worker has a
//! Chase-Lev deque of tasks: it pushes and pops at the bottom; others steal
//! from the top, the worker on the same core (an SMT sibling) first, then the
//! same package, then the rest. A worker out of work spins a little, then
//! sleeps in `veil_wait` on `epoch`, which every push bumps (waking one
//! sleeper). A thread that isn't a worker hands work to the crew through the
//! `injector` (a short locked queue) and sleeps until it is done; a worker
//! waiting for work it started helps run tasks meanwhile.
//!
//! `veil_crew_for_each` is one task for the whole range, which whoever runs
//! it halves, pushing the upper half for others to steal, until a piece is at
//! most `grain` items: so a CPU that runs out takes a big piece from one that
//! still has plenty, and there is no syscall per piece.
//!
//! A worker finds its own record through the TEB's ArbitraryUserPointer
//! (`gs:[0x28]`), which the kernel zeroes in every thread and which nothing
//! else in a native process uses.
//!
//! With no workers (no crew ability, or no CPU the app may use) everything
//! runs on the calling thread.

use core::cell::UnsafeCell;
use core::sync::atomic::{fence, AtomicI64, AtomicU32, AtomicU64, Ordering};

use veil_abi::{status, CrewGroup, CrewSpec, Topology, MAX_CPUS, WAIT_FOREVER};

use crate::sys;

/// `void body(void *ctx, uint64_t begin, uint64_t end)`.
pub type RangeFn = unsafe extern "C" fn(*mut u8, u64, u64);
/// `void task(void *ctx)`.
pub type TaskFn = unsafe extern "C" fn(*mut u8);

// =====================================================================
// -----| a lock that sleeps instead of spinning on |-----
// =====================================================================

/// 0 free, 1 held, 2 held with (maybe) sleepers. A holder can be preempted
/// for a whole slice; waiters then sleep rather than spin it away.
pub struct Lock(AtomicU32);

impl Lock {
    pub const fn new() -> Self {
        Lock(AtomicU32::new(0))
    }

    pub fn lock(&self) {
        for _ in 0..100 {
            if self.0.compare_exchange_weak(0, 1, Ordering::Acquire, Ordering::Relaxed).is_ok() {
                return;
            }
            core::hint::spin_loop();
        }
        while self.0.swap(2, Ordering::Acquire) != 0 {
            sys::wait(&self.0, 2, WAIT_FOREVER);
        }
    }

    pub fn unlock(&self) {
        if self.0.swap(0, Ordering::Release) == 2 {
            sys::wake(&self.0, 1);
        }
    }
}

// =====================================================================
// -----| tasks and deques |-----
// =====================================================================

/// A piece of work: `run(a, b, c)`. Kept in atomics, since a thief may read
/// a slot while its owner reuses it (it then fails its CAS and drops what
/// it read).
#[repr(C)]
struct Slot {
    run: AtomicU64,
    a: AtomicU64,
    b: AtomicU64,
    c: AtomicU64,
}

#[derive(Clone, Copy)]
struct Task {
    run: unsafe fn(u64, u64, u64),
    a: u64,
    b: u64,
    c: u64,
}

impl Slot {
    fn store(&self, t: Task) {
        self.run.store(t.run as usize as u64, Ordering::Relaxed);
        self.a.store(t.a, Ordering::Relaxed);
        self.b.store(t.b, Ordering::Relaxed);
        self.c.store(t.c, Ordering::Relaxed);
    }

    fn load(&self) -> (u64, u64, u64, u64) {
        (self.run.load(Ordering::Relaxed), self.a.load(Ordering::Relaxed), self.b.load(Ordering::Relaxed), self.c.load(Ordering::Relaxed))
    }
}

fn task_of((run, a, b, c): (u64, u64, u64, u64)) -> Task {
    // Only ever a value `Slot::store` wrote from a real function.
    Task { run: unsafe { core::mem::transmute::<usize, unsafe fn(u64, u64, u64)>(run as usize) }, a, b, c }
}

const DEQUE_CAP: i64 = 1024;

#[repr(C, align(64))]
struct Padded<T>(T);

/// Chase-Lev work-stealing deque, fixed size (Lê, Pop, Cohen, Zappa Nardelli,
/// "Correct and Efficient Work-Stealing for Weak Memory Models", 2013). When
/// full, a task isn't pushed: its owner runs it instead.
#[repr(C)]
struct Deque {
    top: Padded<AtomicI64>,
    bottom: Padded<AtomicI64>,
    slots: [Slot; DEQUE_CAP as usize],
}

enum Steal {
    Empty,
    Lost,
    Got(Task),
}

impl Deque {
    fn slot(&self, i: i64) -> &Slot {
        &self.slots[(i & (DEQUE_CAP - 1)) as usize]
    }

    /// Owner only.
    fn push(&self, t: Task) -> bool {
        let b = self.bottom.0.load(Ordering::Relaxed);
        let top = self.top.0.load(Ordering::Acquire);
        if b - top >= DEQUE_CAP - 1 {
            return false;
        }
        self.slot(b).store(t);
        fence(Ordering::Release);
        self.bottom.0.store(b + 1, Ordering::Relaxed);
        true
    }

    /// Owner only.
    fn pop(&self) -> Option<Task> {
        let b = self.bottom.0.load(Ordering::Relaxed) - 1;
        self.bottom.0.store(b, Ordering::Relaxed);
        fence(Ordering::SeqCst);
        let t = self.top.0.load(Ordering::Relaxed);
        if t > b {
            self.bottom.0.store(b + 1, Ordering::Relaxed);
            return None;
        }
        let task = task_of(self.slot(b).load());
        if t == b {
            // The last one: race thieves for it.
            let won = self.top.0.compare_exchange(t, t + 1, Ordering::SeqCst, Ordering::Relaxed).is_ok();
            self.bottom.0.store(b + 1, Ordering::Relaxed);
            return won.then_some(task);
        }
        Some(task)
    }

    fn steal(&self) -> Steal {
        let t = self.top.0.load(Ordering::Acquire);
        fence(Ordering::SeqCst);
        let b = self.bottom.0.load(Ordering::Acquire);
        if t >= b {
            return Steal::Empty;
        }
        let raw = self.slot(t).load();
        if self.top.0.compare_exchange(t, t + 1, Ordering::SeqCst, Ordering::Relaxed).is_err() {
            return Steal::Lost;
        }
        Steal::Got(task_of(raw))
    }

    fn looks_empty(&self) -> bool {
        self.top.0.load(Ordering::Acquire) >= self.bottom.0.load(Ordering::Acquire)
    }
}

// =====================================================================
// -----| the crew |-----
// =====================================================================

#[repr(C)]
struct Worker {
    deque: Deque,
    index: u32,
    /// The other workers, nearest first (same core, same package, rest).
    victims: [u8; MAX_CPUS],
    victim_count: u32,
}

const INJECT_CAP: usize = 256;

/// Work from threads that aren't workers.
struct Injector {
    lock: Lock,
    tasks: UnsafeCell<([Option<Task>; INJECT_CAP], usize, usize)>,
    count: AtomicU32,
}

unsafe impl Sync for Injector {}

impl Injector {
    fn push(&self, t: Task) -> bool {
        self.lock.lock();
        let q = unsafe { &mut *self.tasks.get() };
        let ok = q.2 < INJECT_CAP;
        if ok {
            q.0[(q.1 + q.2) % INJECT_CAP] = Some(t);
            q.2 += 1;
            self.count.fetch_add(1, Ordering::SeqCst);
        }
        self.lock.unlock();
        ok
    }

    fn pop(&self) -> Option<Task> {
        if self.count.load(Ordering::Acquire) == 0 {
            return None;
        }
        self.lock.lock();
        let q = unsafe { &mut *self.tasks.get() };
        let t = if q.2 > 0 {
            let t = q.0[q.1].take();
            q.1 = (q.1 + 1) % INJECT_CAP;
            q.2 -= 1;
            self.count.fetch_sub(1, Ordering::SeqCst);
            t
        } else {
            None
        };
        self.lock.unlock();
        t
    }
}

const NONE: u32 = 0;
const STARTING: u32 = 1;
const RUNNING: u32 = 2;
/// Started with no workers (or couldn't start): run inline.
const SOLO: u32 = 3;

struct Crew {
    state: AtomicU32,
    workers: AtomicU32,
    handle: AtomicU64,
    /// `veil_mem_alloc`ed array of `workers` records.
    records: AtomicU64,
    injector: Injector,
    /// Bumped on every push; sleeping workers wait on it.
    epoch: AtomicU32,
    sleepers: AtomicU32,
    quit: AtomicU32,
}

static CREW: Crew = Crew {
    state: AtomicU32::new(NONE),
    workers: AtomicU32::new(0),
    handle: AtomicU64::new(0),
    records: AtomicU64::new(0),
    injector: Injector { lock: Lock::new(), tasks: UnsafeCell::new(([None; INJECT_CAP], 0, 0)), count: AtomicU32::new(0) },
    epoch: AtomicU32::new(0),
    sleepers: AtomicU32::new(0),
    quit: AtomicU32::new(0),
};

fn worker(i: u32) -> &'static Worker {
    unsafe { &*(CREW.records.load(Ordering::Acquire) as *const Worker).add(i as usize) }
}

/// The calling thread's worker record, if it is one of the crew's.
fn me() -> Option<&'static Worker> {
    let p: u64;
    unsafe { core::arch::asm!("mov {}, gs:[0x28]", out(reg) p, options(nostack, readonly, preserves_flags)) };
    (p != 0).then(|| unsafe { &*(p as *const Worker) })
}

fn set_me(w: *const Worker) {
    unsafe { core::arch::asm!("mov gs:[0x28], {}", in(reg) w as u64, options(nostack, preserves_flags)) };
}

/// Start the crew if it hasn't been; how many workers it has.
fn ensure() -> u32 {
    loop {
        match CREW.state.load(Ordering::Acquire) {
            RUNNING => return CREW.workers.load(Ordering::Acquire),
            SOLO => return 0,
            NONE => {
                if CREW.state.compare_exchange(NONE, STARTING, Ordering::AcqRel, Ordering::Acquire).is_ok() {
                    let state = start();
                    CREW.state.store(state, Ordering::Release);
                    sys::wake(&CREW.state, u32::MAX);
                }
            }
            s => {
                sys::wait(&CREW.state, s, WAIT_FOREVER);
            }
        }
    }
}

/// Distance between two CPUs for stealing: 0 same core, 1 same package, 2 other.
fn distance(t: &Topology, a: usize, b: usize) -> u32 {
    let (x, y) = (&t.cpus[a], &t.cpus[b]);
    if x.package != y.package {
        2
    } else if x.core != y.core {
        1
    } else {
        0
    }
}

fn start() -> u32 {
    let mut topo = Topology::default();
    if sys::topology(&mut topo) < 0 || topo.allowed == 0 {
        return SOLO;
    }
    let cpus: [usize; MAX_CPUS] = {
        let mut c = [0; MAX_CPUS];
        let mut n = 0;
        for cpu in 0..MAX_CPUS {
            if topo.allowed & (1u64 << cpu) != 0 {
                c[n] = cpu;
                n += 1;
            }
        }
        c
    };
    let n = topo.allowed.count_ones() as usize;
    let bytes = n * core::mem::size_of::<Worker>();
    let Some(mem) = sys::alloc(bytes) else { return SOLO };
    // The memory comes zeroed: empty deques, no victims.
    let records = mem as *mut Worker;
    for i in 0..n {
        let w = unsafe { &mut *records.add(i) };
        w.index = i as u32;
        let mut order: [(u32, usize, u8); MAX_CPUS] = [(u32::MAX, 0, 0); MAX_CPUS];
        let mut k = 0;
        for j in 0..n {
            if j != i {
                // Ties go round from the next worker, so thieves spread out.
                order[k] = (distance(&topo, cpus[i], cpus[j]), (j + n - i) % n, j as u8);
                k += 1;
            }
        }
        order[..k].sort_unstable();
        for (m, o) in order[..k].iter().enumerate() {
            w.victims[m] = o.2;
        }
        w.victim_count = k as u32;
    }
    CREW.records.store(mem, Ordering::Release);
    CREW.workers.store(n as u32, Ordering::Release);
    CREW.quit.store(0, Ordering::Release);
    let spec = CrewSpec {
        size: core::mem::size_of::<CrewSpec>() as u32,
        flags: 0,
        cpus: topo.allowed,
        entry: worker_main as *const () as u64,
        arg: 0,
    };
    let mut handle = 0u64;
    let got = sys::crew_create(&spec, &mut handle);
    if got != n as i64 {
        // Refused, or the CPUs changed under us: run without a crew.
        if got >= 0 {
            CREW.quit.store(1, Ordering::Release);
            bump_epoch_and_wake(u32::MAX);
            sys::crew_destroy(handle);
        }
        CREW.records.store(0, Ordering::Release);
        sys::free(mem);
        CREW.workers.store(0, Ordering::Release);
        return SOLO;
    }
    CREW.handle.store(handle, Ordering::Release);
    RUNNING
}

/// A worker's thread.
unsafe extern "C" fn worker_main(_arg: *mut u8, index: u32) -> u32 {
    let w = worker(index);
    set_me(w);
    loop {
        if let Some(t) = find_work(w) {
            unsafe { (t.run)(t.a, t.b, t.c) };
            continue;
        }
        if CREW.quit.load(Ordering::Acquire) != 0 {
            break;
        }
        idle(w);
    }
    set_me(core::ptr::null());
    0
}

/// Something to run: from its own deque, the injector, or a victim's.
fn find_work(w: &Worker) -> Option<Task> {
    if let Some(t) = w.deque.pop() {
        return Some(t);
    }
    if let Some(t) = CREW.injector.pop() {
        return Some(t);
    }
    steal(w)
}

fn steal(w: &Worker) -> Option<Task> {
    for _ in 0..2 {
        let mut lost = false;
        for k in 0..w.victim_count as usize {
            match worker(w.victims[k] as u32).deque.steal() {
                Steal::Got(t) => return Some(t),
                Steal::Lost => lost = true,
                Steal::Empty => {}
            }
        }
        if !lost {
            break;
        }
    }
    None
}

/// Is there anything to take, anywhere?
fn any_work() -> bool {
    let n = CREW.workers.load(Ordering::Acquire);
    CREW.injector.count.load(Ordering::SeqCst) != 0 || (0..n).any(|i| !worker(i).deque.looks_empty())
}

/// How many times an idle worker looks for work before it sleeps.
const SPINS: u32 = 200;

/// Nothing to do: look a while, then sleep until a push.
fn idle(w: &Worker) {
    for _ in 0..SPINS {
        if any_work() || CREW.quit.load(Ordering::Relaxed) != 0 {
            return;
        }
        for _ in 0..32 {
            core::hint::spin_loop();
        }
    }
    let _ = w;
    let e = CREW.epoch.load(Ordering::SeqCst);
    CREW.sleepers.fetch_add(1, Ordering::SeqCst);
    if !any_work() && CREW.quit.load(Ordering::SeqCst) == 0 {
        sys::wait(&CREW.epoch, e, WAIT_FOREVER);
    }
    CREW.sleepers.fetch_sub(1, Ordering::SeqCst);
}

fn bump_epoch_and_wake(n: u32) {
    CREW.epoch.fetch_add(1, Ordering::SeqCst);
    if CREW.sleepers.load(Ordering::SeqCst) != 0 {
        sys::wake(&CREW.epoch, n);
    }
}

/// Work was pushed: wake a sleeping worker to take it.
fn notify() {
    fence(Ordering::SeqCst);
    bump_epoch_and_wake(1);
}

/// Hand `t` to the crew: the calling worker's deque, or the injector. False
/// if there's no room (the caller runs it).
fn submit(t: Task) -> bool {
    let ok = match me() {
        Some(w) => w.deque.push(t),
        None => CREW.injector.push(t),
    };
    if ok {
        notify();
    }
    ok
}

/// Until `done(word)`: run tasks meanwhile (a worker), and sleep on `word`
/// when there's nothing to run. Whoever makes it done changes `word` as its
/// last touch of the memory and then wakes it (a wake only names the
/// address), so the waiter can return, and free that memory, as soon as it
/// sees the change.
fn wait_for(word: &AtomicU32, done: impl Fn(u32) -> bool) {
    let w = me();
    loop {
        let seen = word.load(Ordering::SeqCst);
        if done(seen) {
            return;
        }
        if let Some(w) = w {
            if let Some(t) = find_work(w) {
                unsafe { (t.run)(t.a, t.b, t.c) };
                continue;
            }
            // Pieces still running elsewhere: look a little, then sleep.
            let mut found = false;
            for _ in 0..SPINS {
                if done(word.load(Ordering::SeqCst)) || any_work() {
                    found = true;
                    break;
                }
                core::hint::spin_loop();
            }
            if found {
                continue;
            }
        }
        sys::wait(word, seen, WAIT_FOREVER);
    }
}

// =====================================================================
// -----| for_each |-----
// =====================================================================

#[repr(C)]
struct Batch {
    body: RangeFn,
    ctx: u64,
    grain: u64,
    /// Items not done yet.
    remaining: AtomicU64,
    /// Set to 1 (and woken) once `remaining` has reached 0.
    done: AtomicU32,
}

/// Run `begin .. end` of `batch`, pushing halves for others while it's
/// bigger than a piece.
unsafe fn run_range(batch: u64, begin: u64, end: u64) {
    let b = unsafe { &*(batch as *const Batch) };
    let mut end = end;
    while end - begin > b.grain {
        let mid = begin + (end - begin) / 2;
        if !submit(Task { run: run_range, a: batch, b: mid, c: end }) {
            break;
        }
        end = mid;
    }
    // Normally one piece by now; if the deques were full it is more, run
    // here a piece at a time (a piece never has more than `grain` items).
    unsafe { run_pieces(b.body, b.ctx as *mut u8, begin, end, b.grain) };
    let n = end - begin;
    if b.remaining.fetch_sub(n, Ordering::AcqRel) == n {
        // The last piece. Setting `done` is the last touch of the batch: the
        // waiter may return and reuse its memory straight after.
        let done = &b.done as *const AtomicU32;
        b.done.store(1, Ordering::SeqCst);
        sys::wake_addr(done, u32::MAX);
    }
}

/// `body` over `begin .. end` on this thread, in pieces of at most `grain`.
unsafe fn run_pieces(body: RangeFn, ctx: *mut u8, begin: u64, end: u64, grain: u64) {
    let mut at = begin;
    while at < end {
        let stop = at + grain.min(end - at);
        unsafe { body(ctx, at, stop) };
        at = stop;
    }
}

pub fn for_each(count: u64, grain: u64, body: RangeFn, ctx: *mut u8) {
    if count == 0 {
        return;
    }
    let workers = ensure() as u64;
    if workers == 0 {
        // No crew: all on this thread, still in pieces of at most `grain`
        // (0: one piece, there being nobody to share it with).
        unsafe { run_pieces(body, ctx, 0, count, if grain != 0 { grain } else { count }) };
        return;
    }
    // Auto: about 32 pieces per worker. Pieces come from halving (a deque
    // push each), so small ones cost little, and the last pieces of a run are
    // what idle workers wait on: at 8 per worker a CPU-bound run left each
    // worker idle ~5% of it (half a piece, on average) at the end.
    let grain = if grain != 0 { grain } else { (count / (workers * 32)).max(1) };
    let batch = Batch { body, ctx: ctx as u64, grain, remaining: AtomicU64::new(count), done: AtomicU32::new(0) };
    let addr = &batch as *const Batch as u64;
    if me().is_some() {
        // A worker: start on it here; others steal the halves.
        unsafe { run_range(addr, 0, count) };
    } else if !submit(Task { run: run_range, a: addr, b: 0, c: count }) {
        unsafe { run_range(addr, 0, count) };
    }
    wait_for(&batch.done, |d| d != 0);
}

// =====================================================================
// -----| spawn / wait |-----
// =====================================================================

/// What a group's waiter sleeps on: the low half of `pending` (x86 is
/// little-endian), so the decrement that finishes the group is both the
/// last touch of it and the change the waiter wakes for.
fn pending_word(g: &CrewGroup) -> &AtomicU32 {
    unsafe { &*(&g.pending as *const AtomicU64 as *const AtomicU32) }
}

unsafe fn run_spawned(group: u64, task: u64, ctx: u64) {
    let g = unsafe { &*(group as *const CrewGroup) };
    let f: TaskFn = unsafe { core::mem::transmute::<usize, TaskFn>(task as usize) };
    unsafe { f(ctx as *mut u8) };
    let word = pending_word(g) as *const AtomicU32;
    if g.pending.fetch_sub(1, Ordering::SeqCst) == 1 {
        sys::wake_addr(word, u32::MAX);
    }
}

pub fn spawn(group: &CrewGroup, task: TaskFn, ctx: *mut u8) {
    let gaddr = group as *const CrewGroup as u64;
    if ensure() == 0 {
        // No crew: run it now (it may spawn more, which run now too).
        unsafe { task(ctx) };
        return;
    }
    group.pending.fetch_add(1, Ordering::AcqRel);
    let t = Task { run: run_spawned, a: gaddr, b: task as usize as u64, c: ctx as u64 };
    if !submit(t) {
        unsafe { run_spawned(gaddr, t.b, t.c) };
    }
}

pub fn wait(group: &CrewGroup) {
    wait_for(pending_word(group), |_| group.pending.load(Ordering::SeqCst) == 0);
}

pub fn workers() -> u32 {
    ensure()
}

/// Is the calling thread one of the crew's?
pub fn is_worker() -> bool {
    me().is_some()
}

pub fn shutdown() -> i64 {
    if me().is_some() {
        return status::INVALID_ARGUMENT;
    }
    if CREW.state.compare_exchange(RUNNING, STARTING, Ordering::AcqRel, Ordering::Acquire).is_err() {
        // Not running: nothing to stop (a crew-less app stays crew-less).
        return status::OK;
    }
    CREW.quit.store(1, Ordering::SeqCst);
    bump_epoch_and_wake(u32::MAX);
    let s = sys::crew_destroy(CREW.handle.load(Ordering::Acquire));
    let mem = CREW.records.swap(0, Ordering::AcqRel);
    CREW.workers.store(0, Ordering::Release);
    sys::free(mem);
    CREW.state.store(NONE, Ordering::Release);
    sys::wake(&CREW.state, u32::MAX);
    if s < 0 { s } else { status::OK }
}
