// =============================================================================
// VEILOS: kernel threads
// =============================================================================
//
// Each CPU runs a set of kernel threads, each with its own stack and saved
// register + FPU/SSE state. Thread 0 on every CPU is the code that booted it
// (the BSP's executor, an AP's park loop); it is registered on first use and
// never exits.
//
// Switching policy. A thread must never be suspended while it holds a
// spinlock: on one CPU the next thread would spin on that lock with nobody
// left to release it. So:
//   • A thread interrupted in ring 3 is preempted by the timer once its slice
//     is used up (`preempt_from_timer`). Ring-3 code holds no kernel locks,
//     and syscalls run with IF=0, so the timer can never land inside one.
//   • Kernel code switches only where it chooses to (`yield_now`), at points
//     where it holds nothing: the executor between task polls, or when idle.
//
// Priorities are Windows' levels (`NORMAL_LEVEL` 8, a time-critical thread
// 15). The highest Ready one runs, of equals the one that has waited longest;
// one that becomes Ready above the running thread's takes the CPU from it at the next
// interrupt from ring 3 (the wake's own, `smp::wake_cpu`, or the 1 ms tick).
// One kept waiting by higher ones for `STARVED_MS` gets a slice whatever its
// level; for `FORGOTTEN_MS`, one is as urgent as any. A program's new thread
// goes ahead of ordinary ones for its first turns (`STARTING_LEVEL`).
//
// User threads. A thread running a Windows process carries what used to be
// per CPU (`UserCtx`): the kernel stack that syscalls and ring-3 interrupts
// enter on, the long-jump context back to its launch point, its process and
// a kill flag. A switch installs the next thread's kernel stack in the TSS
// (RSP0) and the per-CPU block (syscall entry), and swaps GS_BASE and
// KERNEL_GS_BASE, which hold the user TEB on one side or the other. So any
// number of processes can share a CPU.
//
// Moving. A thread stays on the CPU it started on, except that one of a
// Windows program, or a device's (`spawn_prompt`), both `movable`, that waits for its turn is taken by a CPU with
// nothing to do, or, if it's urgent, by one running something less so
// (`take_waiting`): a system call can't be interrupted, so a thread that
// plays sound could else wait 50 ms behind one that reads a file. It's taken
// only from where nothing remembers its CPU (`at_rest`): interrupted in ring
// 3, or asleep in `block`, whose callers hold no lock and must ask again
// which CPU they're on. All of a CPU's that it then has is the per-CPU
// block's address in its saved GS bases.
//
// Blocking. A thread can sleep until something wakes it (`block` /
// `unblock`, used by sched/futex.rs) or a deadline passes: it is then
// Blocked and never picked until `unblock` makes it Ready, its deadline
// (TICKS) passes, or it is asked to stop (`kill_pid`, `kill_thread`). A
// wake that comes before the thread has gone to sleep is kept (`wakeup`),
// so `block` returns at once instead of missing it.

use alloc::{boxed::Box, vec::Vec};
use spin::Mutex;
use x86_64::instructions::interrupts::without_interrupts;

use crate::arch::smp::MAX_CPUS;

/// Threads (by id, per CPU) whose spawning and reaping is always logged.
const LOGGED_THREADS: u64 = 2000;

const STACK_SIZE: usize = 64 * 1024;
/// A user thread's stack is also its kernel stack for syscalls and
/// interrupts from ring 3.
const USER_STACK_SIZE: usize = 256 * 1024;

/// How long a ring-3 thread runs before the timer may switch away from it.
pub const USER_SLICE_MS: u64 = 10;
/// Performance Mode (P4): the focused program's threads run three slices
/// before another thread on the CPU gets a turn.
pub const FOREGROUND_SLICE_MS: u64 = 30;
/// The process owning the focused window (desktop.rs), 0 for none.
pub static FOREGROUND_PID: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(0);
/// A native app with the perf.slice grant, on a CPU reserved for it
/// (perf.cores): what's left on such a CPU is its own threads and the
/// CPU's park loop, which needs a turn now and then (S3 sleep stops each
/// CPU there).
pub const RESERVED_SLICE_MS: u64 = 100;

/// Processes whose threads have the perf.slice grant in force (native
/// apps, NATIVE_ABI_DESIGN.md §10): FOREGROUND_SLICE_MS wherever they run,
/// focused or not, and RESERVED_SLICE_MS on CPUs reserved for them. A
/// lock-free table, read by the timer.
const LONG_SLICE_SLOTS: usize = 32;
static LONG_SLICE: [core::sync::atomic::AtomicU32; LONG_SLICE_SLOTS] = [const { core::sync::atomic::AtomicU32::new(0) }; LONG_SLICE_SLOTS];

/// `pid` has (`on`) or no longer has the perf.slice grant. False if the
/// table is full (it then runs with the usual slices).
pub fn set_long_slice(pid: u32, on: bool) -> bool {
    use core::sync::atomic::Ordering;
    if pid == 0 {
        return false;
    }
    let at = LONG_SLICE.iter().position(|p| p.load(Ordering::Acquire) == pid);
    match (at, on) {
        (Some(_), true) => true,
        (Some(i), false) => {
            LONG_SLICE[i].store(0, Ordering::Release);
            true
        }
        (None, false) => true,
        (None, true) => LONG_SLICE.iter().any(|p| p.compare_exchange(0, pid, Ordering::AcqRel, Ordering::Acquire).is_ok()),
    }
}

/// `pid` has long slices (perf.slice).
pub fn long_slice(pid: u32) -> bool {
    pid != 0 && LONG_SLICE.iter().any(|p| p.load(core::sync::atomic::Ordering::Acquire) == pid)
}

/// Saved state of a switched-out thread. `fx` (at offset 64) is the
/// FXSAVE area, or the XSAVE area when the CPU has XSAVE (`smp::XSAVE_MASK`:
/// x87, SSE and, where the CPU has them, AVX and AVX-512), which must be
/// 64-byte aligned.
#[repr(C, align(64))]
struct SavedState {
    rsp: u64,
    _pad: [u64; 7],
    fx: [u8; crate::arch::smp::XSAVE_AREA],
}

impl SavedState {
    const fn new(rsp: u64) -> Self {
        Self { rsp, _pad: [0; 7], fx: [0; crate::arch::smp::XSAVE_AREA] }
    }
}

/// Save this CPU's FPU/SSE/AVX state at `area` (a `SavedState::fx`).
unsafe fn save_fpu(area: *mut u8) {
    let mask = crate::arch::smp::XSAVE_MASK.load(core::sync::atomic::Ordering::Relaxed);
    unsafe {
        if mask != 0 {
            core::arch::asm!("xsave64 [{}]", in(reg) area,
                in("eax") mask as u32, in("edx") (mask >> 32) as u32, options(nostack));
        } else {
            core::arch::asm!("fxsave64 [{}]", in(reg) area, options(nostack));
        }
    }
}

/// The level of a thread nobody gave another: a normal thread of a normal
/// program, and the kernel's own.
pub const NORMAL_LEVEL: u8 = 8;
/// The highest a program's thread can have (time critical). Windows' real-time
/// levels above it need a privilege programs here don't have.
pub const TOP_LEVEL: u8 = 15;
/// A Ready thread that has waited `STARVED_MS` is as urgent as this: above
/// all but time-critical ones, which are to be quick, and once one of those
/// has kept a CPU for its whole slice, above it too.
const STARVED_LEVEL: u8 = TOP_LEVEL - 1;
const STARVED_MS: u64 = 300;
/// A program's thread that yields (`give_way`) comes after every other for
/// this long. It mostly waits for a lock whose holder may be less urgent than
/// it is: two such threads used to hand the CPU to each other thousands of
/// times a second, with the holder waiting behind both (Chrome's new processes
/// started slowly for it).
const GIVE_WAY_MS: u64 = 1;
/// One that has waited this long is as urgent as any: two time-critical
/// threads that spin, waiting for something it holds, would otherwise take
/// turns above it for ever.
const FORGOTTEN_MS: u64 = 1000;
/// ... or this long, for a kernel thread: a CPU's own loop helps draw
/// the desktop.
const KERNEL_STARVED_MS: u64 = 30;
/// A program's new thread is this urgent, once it has waited
/// `STARTING_WAIT_MS`, until it has run for `STARTING_MS`: above
/// ordinary threads, below those that play sound. Programs count on a thread they start being under way soon, as it is
/// where a CPU is free. Kept waiting like any other that's outranked, it often
/// had its first turn 300 ms later, after its creator's next: Chromium's main
/// thread had by then half replaced a function the new thread calls, which
/// went to address 0.
const STARTING_LEVEL: u8 = URGENT_LEVEL - 1;
const STARTING_MS: u64 = 30;
/// (A whole slice was too long: that main thread can get there in 9 ms.)
const STARTING_WAIT_MS: u64 = 1;
/// From this level on a thread that wakes on a busy CPU goes to another at
/// once (Windows' time-critical ones, and those that play sound)...
const URGENT_LEVEL: u8 = 13;
/// ... and others, once they have waited this long.
const SETTLED_MS: u64 = 3;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum State {
    Ready,
    Running,
    /// Asleep in `block` until `unblock`, a kill or its `wake_at`.
    Blocked,
    Dead,
}

/// Per-thread state of a thread that runs a Windows process.
pub struct UserCtx {
    /// Long-jump context saved by `loader::launch_into_usermode`.
    pub jump: [u64; 8],
    pub jump_valid: bool,
    /// Kernel stack top for syscalls and ring-3 interrupts (0: not a user thread).
    pub kernel_rsp: u64,
    pub pid: u32,
    /// Set by `kill_pid`; acted on in ring 3 (timer) or by a blocking syscall.
    pub kill: bool,
    /// Address of its process's `dying` flag (0: none), checked with `kill`.
    pub dying: usize,
    /// Its Windows thread id.
    pub tid: u32,
    /// Where FS starts for its 32-bit code (its 32-bit TEB; 0: it has none).
    pub fs_base: u64,
    /// Address of its thread's `nt::suspend::Stop` (0: none).
    pub stop: usize,
    /// A kernel thread doing a program's work for it (closing a finished
    /// program's files, `acting_for`): whose mode its disk writes take
    /// (0: its own). Only this thread reads or writes it.
    pub acting_for: u32,
    /// How the disk writes it makes now go (`with_write_policy`): one of
    /// the WRITE_* values. Only this thread reads or writes it.
    pub write_policy: u8,
    /// The process whose system call this thread is in, held for the
    /// call's length (interrupts::syscall_dispatch) here, not on the call's
    /// stack: a call that leaves by `loader::return_from_usermode` (an
    /// exit, a kill seen while waiting, a fault) abandons its stack with no
    /// Drop run, and a reference left there would keep the ended process,
    /// its subsystem and its open files (the exe of a native app) for the
    /// rest of the boot. return_from_usermode lets go of this one. Only
    /// this thread reads or writes it.
    pub syscall_proc: Option<alloc::sync::Arc<crate::sched::process::Process>>,
    /// It holds no spinlock wherever `turn` is called (`taking_turns`). Only
    /// this thread reads or writes it.
    taking_turns: bool,
}

impl UserCtx {
    const fn new(pid: u32) -> Self {
        UserCtx { jump: [0; 8], jump_valid: false, kernel_rsp: 0, pid, kill: false, dying: 0, tid: 0,
            fs_base: 0, stop: 0, acting_for: 0, write_policy: WRITE_BY_MODE, syscall_proc: None, taking_turns: false }
    }
}

/// `UserCtx::write_policy`: as the mode of the program the thread works
/// for says (security::policy::performance_here)...
pub const WRITE_BY_MODE: u8 = 0;
/// ...through to the disk, whatever the mode...
pub const WRITE_THROUGH: u8 = 1;
/// ...or back, by the lazy writer (fs/block.rs).
pub const WRITE_BACK: u8 = 2;

struct Thread {
    /// 0 for a CPU's boot thread; else the CPU it started on << 48 | a count.
    id: u64,
    name: &'static str,
    state: State,
    user: UserCtx,
    /// GS_BASE and KERNEL_GS_BASE while switched out (one holds the user TEB
    /// while the thread is in user mode or a syscall).
    gs_base: u64,
    kernel_gs_base: u64,
    /// Lives inside the Box, so its address is stable while the thread exists.
    saved: SavedState,
    /// None for a CPU's boot thread, which runs on the stack it booted on.
    stack: Option<Stack>,
    entry: Option<Box<dyn FnOnce() + Send>>,
    /// Page tables this thread runs on (address_space); 0 = the kernel's.
    cr3: u64,
    /// It last gave up the CPU with nothing to do but look again at what
    /// it waits for (`idle_yield`)...
    polling: bool,
    /// ...and had looked at the CPU's `wakes` count this was.
    seen: u64,
    /// While Blocked: the TICKS at which it runs again anyway (u64::MAX: never).
    wake_at: u64,
    /// `unblock` came (and nothing has cleared it since): `block` doesn't sleep.
    wakeup: bool,
    /// What Windows drivers' KeGetCurrentThread gives for it (KPRCB
    /// CurrentThread): a thread object, signalled when the thread ends...
    nt: Box<NtThread>,
    /// ...or the one its handle names, for a driver's system thread
    /// (PsCreateSystemThread sets it): the two are one object on Windows.
    nt_override: u64,
    /// TSC cycles it has run for, up to when it was last switched away from.
    cycles: u64,
    /// Its priority: 1 to `TOP_LEVEL`.
    level: u8,
    /// Its work can be done slowly, to save power (arch/powermode.rs).
    gentle: bool,
    /// While Ready: the TICKS it became so at.
    ready_at: u64,
    /// It may be moved to another CPU...
    movable: bool,
    /// ...and was last switched away from where it can be: in ring 3 by the
    /// timer, or in `block`.
    at_rest: bool,
    /// (`block` it was.)
    slept: bool,
    /// Until these TICKS it comes after every other (`give_way`).
    behind_until: u64,
}

impl Thread {
    /// Can it be switched to at `now` (TICKS)?
    fn runnable(&self, now: u64) -> bool {
        self.state == State::Ready || (self.state == State::Blocked && now >= self.wake_at)
    }

    /// Waiting for its turn, may it go to another CPU (`take_waiting`)? One
    /// that has just woken stays: most waits are shorter than a move is
    /// worth (moving them all made Chrome start a tenth slower).
    fn can_be_taken(&self, now: u64) -> bool {
        self.movable
            && self.at_rest
            && self.runnable(now)
            && (!self.slept || self.level >= URGENT_LEVEL || now.saturating_sub(self.since()) >= SETTLED_MS)
            && unsafe { (&raw const self.saved.rsp).read_volatile() } != 0
    }

    /// The TICKS it has been waiting for its CPU from, if it's runnable.
    fn since(&self) -> u64 {
        if self.state == State::Ready { self.ready_at } else { self.wake_at }
    }

    /// The level it's chosen by at `now`, if it's runnable.
    fn urgency(&self, now: u64) -> u8 {
        if now < self.behind_until {
            return 0;
        }
        let limit = if self.user.pid == 0 { KERNEL_STARVED_MS } else { STARVED_MS };
        match now.saturating_sub(self.since()) {
            waited if waited >= FORGOTTEN_MS => TOP_LEVEL,
            waited if waited >= limit => self.level.max(STARVED_LEVEL),
            waited if waited >= STARTING_WAIT_MS && self.starting() => self.level.max(STARTING_LEVEL),
            _ => self.level,
        }
    }

    /// Is it a program's new thread, which hasn't run for long yet? (One that
    /// is to run below normal can wait.)
    fn starting(&self) -> bool {
        self.user.pid != 0 && self.level >= NORMAL_LEVEL && self.cycles < crate::arch::time::tsc_hz() / 1000 * STARTING_MS
    }
}

/// A Windows thread object: a dispatcher header (type 6, size 0x10 dwords,
/// SignalState at 4, wait list at 8). A driver stopping keeps its worker
/// threads' KeGetCurrentThread and waits on them to end (NVIDIA's
/// DxgkDdiStopDeviceAndReleasePostDisplayOwnership does): VEILOS's own
/// thread record there never signalled, and was freed when reaped.
#[repr(C, align(16))]
struct NtThread([u8; 0x40]);

impl NtThread {
    fn new() -> Box<NtThread> {
        let mut b = Box::new(NtThread([0; 0x40]));
        let p = b.0.as_mut_ptr();
        unsafe {
            p.write(6);
            p.add(2).write(0x10);
            let list = p.add(8) as *mut u64;
            list.write(list as u64);
            list.add(1).write(list as u64);
        }
        b
    }
}

impl Thread {
    fn nt_address(&self) -> u64 {
        if self.nt_override != 0 { self.nt_override } else { &*self.nt as *const NtThread as u64 }
    }
}

/// Ended threads' objects, kept a while after their thread is reaped: a
/// driver may still wait on one (Windows keeps it while referenced;
/// VEILOS doesn't count references).
static ENDED: Mutex<alloc::collections::VecDeque<Box<NtThread>>> = Mutex::new(alloc::collections::VecDeque::new());
const ENDED_KEPT: usize = 1024;

/// The running thread's Windows thread object is the one at `obj` from
/// now on (a driver's system thread: the object its handle names).
pub fn set_nt_thread_object(obj: u64) {
    let cpu = crate::arch::smp::cpu_index();
    without_interrupts(|| {
        let mut ct = CPUS[cpu].lock();
        let cur = ct.current;
        if let Some(t) = ct.threads.get_mut(cur) {
            t.nt_override = obj;
        }
        crate::arch::smp::set_current_thread(cpu, obj);
    });
}

struct CpuThreads {
    threads: Vec<Box<Thread>>,
    /// Index of the running thread in `threads`.
    current: usize,
    /// TICKS when the running thread was switched in...
    slice_start: u64,
    /// ... and the level it was chosen by, which is its for that slice.
    slice_level: u8,
    /// The TSC when it was switched in (its process's CPU time, `cpu_time`).
    switched_tsc: u64,
    next_id: u64,
    /// Times this CPU woke from sleep (`woke`): what a polling thread waits
    /// for can only have changed since then.
    wakes: u64,
}

impl CpuThreads {
    const fn new() -> Self {
        Self { threads: Vec::new(), current: 0, slice_start: 0, slice_level: NORMAL_LEVEL, switched_tsc: 0, next_id: 1, wakes: 0 }
    }

    fn ensure_boot_thread(&mut self) {
        if self.threads.is_empty() {
            self.threads.push(Box::new(Thread {
                id: 0,
                name: "boot",
                state: State::Running,
                user: UserCtx::new(0),
                gs_base: 0,
                kernel_gs_base: 0,
                saved: SavedState::new(0),
                stack: None,
                entry: None,
                cr3: 0,
                polling: false,
                seen: 0,
                wake_at: u64::MAX,
                wakeup: false,
                nt: NtThread::new(),
                nt_override: 0,
                cycles: 0,
                level: NORMAL_LEVEL,
                gentle: false,
                ready_at: 0,
                movable: false,
                at_rest: false,
                slept: false,
                behind_until: 0,
            }));
            self.current = 0;
        }
    }

    /// The most urgent thread `may` allows that can run, other than the
    /// current one: of equals, the one that has waited longest, so they take
    /// turns whoever comes in between.
    fn best(&self, may: impl Fn(&Thread) -> bool) -> Option<usize> {
        let n = self.threads.len();
        let now = now_ms();
        let mut best: Option<(u8, u64, usize)> = None;
        for i in (1..n).map(|k| (self.current + k) % n) {
            let t = &self.threads[i];
            if t.runnable(now) && may(t) {
                let (urgency, since) = (t.urgency(now), t.since());
                if best.is_none_or(|b| urgency > b.0 || urgency == b.0 && since < b.1) {
                    best = Some((urgency, since, i));
                }
            }
        }
        best.map(|b| b.2)
    }

    /// Is it another thread's turn: one more urgent than the current one, or
    /// one as urgent once that has run for `slice` ms?
    fn turn_over(&self, slice: u64) -> bool {
        let now = now_ms();
        let used = now.wrapping_sub(self.slice_start) >= slice;
        let mine = self.threads.get(self.current).map_or(NORMAL_LEVEL, |t| t.level);
        let other = self.next_ready().map_or(0, |i| self.threads[i].urgency(now));
        if used { other >= mine.min(STARVED_LEVEL) } else { other > self.slice_level.max(mine) }
    }

    /// The thread to run next, if there's another.
    fn next_ready(&self) -> Option<usize> {
        self.best(|_| true)
    }

    /// The thread worth switching to from an idle one: one with
    /// work, or a polling one that hasn't looked since the CPU last woke.
    /// (Polling threads handing the CPU round between themselves would
    /// keep it busy forever and never let it sleep.)
    fn next_worth_running(&self) -> Option<usize> {
        self.best(|t| !t.polling || t.seen != self.wakes)
    }
}

// -----| resting CPUs (arch/rest.rs) |-----

/// What `rest::how_long` asks.
pub enum Next {
    /// A thread can run now.
    Now,
    /// Something is only found by looking every millisecond.
    Look,
    /// Nothing before this (TICKS).
    At(u64),
}

/// When this CPU, `cpu`, in its idle loop with interrupts off, next has a
/// thread of its own to run: `until` at the latest.
pub fn next_on(cpu: usize, until: u64) -> Next {
    let now = now_ms();
    let ct = CPUS[cpu].lock();
    let mut at = until;
    let mut look = false;
    for (i, t) in ct.threads.iter().enumerate() {
        match t.state {
            _ if i == ct.current => {}
            State::Ready if t.polling && t.seen == ct.wakes => look = true,
            State::Ready => return Next::Now,
            State::Blocked if t.wake_at <= now => return Next::Now,
            State::Blocked => at = at.min(t.wake_at),
            State::Running | State::Dead => {}
        }
    }
    if look { Next::Look } else { Next::At(at) }
}

// The lookout. A program's thread that waits behind another on a busy CPU is
// taken over by a CPU with nothing to do (`take_waiting`), and the busy one
// can't always say so: a system call runs with interrupts off, and the
// waiting thread's time may come in the middle of it. Every idle AP used to
// look each millisecond. Now one does, from when the first such thread is
// due, and the others rest. It is found out who that is and when it looks
// next with interrupts off, just before the CPU sleeps, so a wake sent after
// the look ends the sleep:
//
//   * an idle AP looks at the busy CPUs each time it is about to sleep, and
//     becomes the lookout if a thread is due there before it wakes anyway;
//   * a CPU that switches to a program's thread, readies one behind it, or
//     finds one waiting in its tick, wakes an idle AP unless the lookout
//     looks soon enough (`lookout_by`);
//   * a lookout that gets work hands over (`leave_lookout`).

struct Lookout {
    cpu: usize,
    /// When it looks next (TICKS).
    at: u64,
}

const NO_LOOKOUT: Lookout = Lookout { cpu: usize::MAX, at: u64::MAX };
static LOOKOUT: Mutex<Lookout> = Mutex::new(NO_LOOKOUT);

/// When the first of `ct`'s threads that another CPU may take over is ready
/// to run, other than the one at `running`. (Now: at 0.)
fn first_to_take(ct: &CpuThreads, running: usize) -> u64 {
    let first = ct.threads.iter().enumerate().filter(|&(i, t)| i != running && t.movable && t.at_rest).map(|(_, t)| match t.state {
        State::Ready => 0,
        State::Blocked => t.wake_at,
        State::Running | State::Dead => u64::MAX,
    });
    first.min().unwrap_or(u64::MAX)
}

/// For idle AP `cpu`, about to sleep until `until`, interrupts off: when it is
/// to look for threads waiting on other CPUs.
pub fn keep_lookout(cpu: usize, until: u64) -> Next {
    use crate::arch::smp;
    if smp::reserved_by(cpu) != 0 {
        return Next::At(until);
    }
    // First, so that whoever readies a thread after the look below finds no
    // lookout and wakes this CPU.
    {
        let mut l = LOOKOUT.lock();
        if l.cpu == cpu {
            *l = NO_LOOKOUT;
        }
    }
    let now = now_ms();
    let online = smp::CPU_ONLINE.load(AtomicOrdering::Acquire) & !(1u64 << cpu);
    let mut at = u64::MAX;
    for c in (0..MAX_CPUS).filter(|&c| online & (1u64 << c) != 0) {
        at = at.min(match CPUS[c].try_lock() {
            Some(ct) => match first_to_take(&ct, ct.current) {
                // With nothing else to do it wakes by itself for these.
                t if t > now && ct.threads.get(ct.current).is_none_or(|t| t.id == 0) => u64::MAX,
                t => t,
            },
            None => 0,
        });
    }
    if at >= until {
        return Next::At(until);
    }
    let mut l = LOOKOUT.lock();
    if l.cpu != usize::MAX && l.at <= at.max(now) {
        return Next::At(until);
    }
    *l = Lookout { cpu, at: at.max(now) };
    if at <= now { Next::Look } else { Next::At(at) }
}

/// CPU `cpu`, this one, has work: if it was the lookout, another idle AP is to
/// look now.
pub fn leave_lookout(cpu: usize) {
    without_interrupts(|| {
        {
            let mut l = LOOKOUT.lock();
            if l.cpu != cpu {
                return;
            }
            *l = NO_LOOKOUT;
        }
        crate::arch::smp::wake_idle_ap();
    });
}

/// A thread another CPU may take over is ready to run at `at` (TICKS): an idle
/// AP is to look by then. One that rests looks again within `AP_MAX_MS`
/// without being told.
fn lookout_by(at: u64) {
    use crate::arch::rest;
    if !rest::allowed() || !crate::arch::smp::any_idle_ap() {
        return;
    }
    without_interrupts(|| {
        let now = now_ms();
        let at = at.max(now);
        if at < now + rest::AP_MAX_MS && LOOKOUT.lock().at > at {
            crate::arch::smp::wake_idle_ap();
        }
    });
}

/// From every CPU's timer interrupt: is a thread waiting here that an idle AP
/// could take over?
pub fn ask_for_lookout() {
    if !crate::arch::rest::allowed() || !crate::arch::smp::any_idle_ap() {
        return;
    }
    let Some(ct) = CPUS[crate::arch::smp::cpu_index()].try_lock() else { return };
    let at = first_to_take(&ct, ct.current);
    drop(ct);
    if at <= now_ms() {
        lookout_by(at);
    }
}

static CPUS: [Mutex<CpuThreads>; MAX_CPUS] = [const { Mutex::new(CpuThreads::new()) }; MAX_CPUS];

// -----| CPU time (Task Manager) |-----
//
// Each process's time on the CPUs, in TSC cycles: a thread's time is added
// to its process when it's switched away from (`reschedule`), and the
// running ones' so far when asked (`cpu_time`), so a program alone on a CPU
// that never switches counts too. Kept lock-free (switches run with
// interrupts off), in a table a process's slot is claimed in and given back
// when it ends (`forget_cpu_time`). Idle time (`hlt`) is counted on every
// CPU (`note_idle`), for the whole machine's figure.

use core::sync::atomic::{AtomicU32, AtomicU64, Ordering as AtomicOrdering};

const CPU_TIME_SLOTS: usize = 256;
static CPU_TIME_PID: [AtomicU32; CPU_TIME_SLOTS] = [const { AtomicU32::new(0) }; CPU_TIME_SLOTS];
static CPU_TIME: [AtomicU64; CPU_TIME_SLOTS] = [const { AtomicU64::new(0) }; CPU_TIME_SLOTS];
static IDLE_TSC: AtomicU64 = AtomicU64::new(0);

fn rdtsc() -> u64 {
    // SAFETY: rdtsc has no preconditions.
    unsafe { core::arch::x86_64::_rdtsc() }
}

fn add_cpu_time(pid: u32, cycles: u64) {
    for i in 0..CPU_TIME_SLOTS {
        let p = CPU_TIME_PID[i].load(AtomicOrdering::Acquire);
        if p == pid {
            CPU_TIME[i].fetch_add(cycles, AtomicOrdering::Release);
            return;
        }
        if p == 0 && CPU_TIME_PID[i].compare_exchange(0, pid, AtomicOrdering::AcqRel, AtomicOrdering::Acquire).is_ok() {
            CPU_TIME[i].store(cycles, AtomicOrdering::Relaxed);
            return;
        }
    }
    // Full (256 processes at once): its time isn't counted.
}

/// Process `pid`'s time on the CPUs so far, in TSC cycles.
pub fn cpu_time(pid: u32) -> u64 {
    let counted = || {
        (0..CPU_TIME_SLOTS)
            .find(|&i| CPU_TIME_PID[i].load(AtomicOrdering::Acquire) == pid)
            .map_or(0, |i| CPU_TIME[i].load(AtomicOrdering::Acquire))
    };
    // A thread switched away from between the two looks would be missed by
    // both, with all it ran since it was switched to: look again then. (Not
    // for ever: a process that switches all the time has short turns.)
    let mut before = counted();
    for _ in 0..8 {
        let running = running_time(pid);
        let after = counted();
        if after == before {
            return before.saturating_add(running);
        }
        before = after;
    }
    before
}

/// How long process `pid`'s threads that are running now have been, since
/// each was switched to, in TSC cycles.
fn running_time(pid: u32) -> u64 {
    let mut t = 0u64;
    let now = rdtsc();
    let online = crate::arch::smp::CPU_ONLINE.load(AtomicOrdering::Acquire);
    for cpu in 0..MAX_CPUS {
        if online & (1 << cpu) == 0 {
            continue;
        }
        without_interrupts(|| {
            let ct = CPUS[cpu].lock();
            if let Some(th) = ct.threads.get(ct.current) {
                // Switched in after `now` was read (another CPU, or its
                // TSC a little ahead): nothing yet, not a wrapped difference.
                if th.user.pid == pid && ct.switched_tsc != 0 {
                    t = t.saturating_add(now.saturating_sub(ct.switched_tsc));
                }
            }
        });
    }
    t
}

/// Program thread `id`'s time on the CPUs so far, in TSC cycles (0: no such
/// thread, or it has ended).
pub fn thread_time(id: u64) -> u64 {
    if id == 0 {
        return 0;
    }
    on_every_cpu(|_, ct| {
        let i = ct.threads.iter().position(|t| t.id == id)?;
        let now = if i == ct.current && ct.switched_tsc != 0 { rdtsc().saturating_sub(ct.switched_tsc) } else { 0 };
        Some(ct.threads[i].cycles + now)
    })
    .unwrap_or(0)
}

/// The process has ended: its slot is free for another.
pub fn forget_cpu_time(pid: u32) {
    for i in 0..CPU_TIME_SLOTS {
        if CPU_TIME_PID[i].load(AtomicOrdering::Acquire) == pid {
            CPU_TIME[i].store(0, AtomicOrdering::Relaxed);
            CPU_TIME_PID[i].store(0, AtomicOrdering::Release);
        }
    }
}

/// Free the slots of every process not in `alive` (one that ended after
/// its slot was given back can take one again with its last switch).
pub fn forget_cpu_time_except(alive: &[u32]) {
    for i in 0..CPU_TIME_SLOTS {
        let p = CPU_TIME_PID[i].load(AtomicOrdering::Acquire);
        if p != 0 && !alive.contains(&p) {
            CPU_TIME[i].store(0, AtomicOrdering::Relaxed);
            CPU_TIME_PID[i].store(0, AtomicOrdering::Release);
        }
    }
}

/// A CPU spent `cycles` halted with nothing to do.
pub fn note_idle(cycles: u64) {
    IDLE_TSC.fetch_add(cycles, AtomicOrdering::Relaxed);
}

/// The running thread halted for `cycles` waiting (a program's thread
/// waiting for a message or an object with nothing else to run): idle
/// time, not the program's.
pub fn halted(cycles: u64) {
    note_idle(cycles);
    let cpu = crate::arch::smp::cpu_index();
    without_interrupts(|| {
        let mut ct = CPUS[cpu].lock();
        if ct.switched_tsc != 0 {
            ct.switched_tsc = ct.switched_tsc.wrapping_add(cycles);
        }
    });
}

/// When each CPU resting in its idle loop went to sleep (TSC); 0: it isn't.
static RESTING_SINCE: [AtomicU64; crate::arch::smp::MAX_CPUS] = [const { AtomicU64::new(0) }; crate::arch::smp::MAX_CPUS];

/// CPU `cpu`'s idle loop: `sleep`, counted as idle time, also while it lasts
/// (an idle CPU sleeps for up to half a second at a time).
pub fn rest_counted(cpu: usize, sleep: impl FnOnce()) {
    let t0 = rdtsc();
    RESTING_SINCE[cpu].store(t0, AtomicOrdering::Release);
    sleep();
    RESTING_SINCE[cpu].store(0, AtomicOrdering::Release);
    note_idle(rdtsc().wrapping_sub(t0));
}

/// Idle cycles on all CPUs so far, those resting now included. Asked while a
/// CPU wakes, it may be a rest short: compare two with `saturating_sub`.
pub fn idle_time() -> u64 {
    let now = rdtsc();
    let resting: u64 = RESTING_SINCE.iter().map(|s| s.load(AtomicOrdering::Acquire)).filter(|&s| s != 0).map(|s| now.saturating_sub(s)).sum();
    IDLE_TSC.load(AtomicOrdering::Acquire).wrapping_add(resting)
}

/// How busy the whole PC was between two readings, each (TSC, `idle_time`):
/// thousandths of all its CPUs' time.
pub fn busy_permille(from: (u64, u64), to: (u64, u64)) -> u32 {
    let ncpu = crate::arch::smp::CPU_ONLINE.load(AtomicOrdering::Acquire).count_ones().max(1) as u64;
    let all = to.0.saturating_sub(from.0).saturating_mul(ncpu).max(1);
    let idle = to.1.saturating_sub(from.1).min(all);
    1000 - (idle.saturating_mul(1000) / all) as u32
}

fn now_ms() -> u64 {
    crate::arch::interrupts::TICKS.load(core::sync::atomic::Ordering::Relaxed)
}

/// Save the current thread's callee-saved registers, RFLAGS and FPU/SSE/AVX state
/// into `old`, then resume the thread whose state is in `new`.
#[unsafe(naked)]
unsafe extern "C" fn switch_context(old: *mut SavedState, new: *const SavedState) {
    core::arch::naked_asm!(
        "pushfq",
        "push rbp",
        "push rbx",
        "push r12",
        "push r13",
        "push r14",
        "push r15",
        "mov rax, qword ptr [rip + {mask}]",
        "test rax, rax",
        "jz 2f",
        "mov rdx, rax",
        "shr rdx, 32",
        "xsave64 [rdi + 64]",
        "mov [rdi], rsp",
        "mov rsp, [rsi]",
        "xrstor64 [rsi + 64]",
        "jmp 3f",
        "2:",
        "fxsave64 [rdi + 64]",
        "mov [rdi], rsp",
        "mov rsp, [rsi]",
        "fxrstor64 [rsi + 64]",
        "3:",
        "pop r15",
        "pop r14",
        "pop r13",
        "pop r12",
        "pop rbx",
        "pop rbp",
        "popfq",
        "ret",
        mask = sym crate::arch::smp::XSAVE_MASK,
    );
}

/// First code a new thread runs (reached by `switch_context`'s `ret`).
extern "C" fn thread_start() -> ! {
    let cpu = crate::arch::smp::cpu_index();
    let entry = {
        let mut ct = CPUS[cpu].lock();
        let cur = ct.current;
        ct.threads[cur].entry.take()
    };
    // Switched in with IF=0 (the initial RFLAGS); the thread itself runs with
    // interrupts on.
    x86_64::instructions::interrupts::enable();
    if let Some(f) = entry {
        f();
    }
    exit_current()
}

/// Switch from the running thread to the next Ready one, leaving the running
/// one in `becomes`. Interrupts must be off. Returns false (and does nothing)
/// if no other thread is Ready.
unsafe fn reschedule(cpu: usize, becomes: State, idle: bool) -> bool {
    unsafe { reschedule_until(cpu, becomes, idle, u64::MAX) }
}

/// `reschedule`, and for `becomes` Blocked: asleep until `wake_at` (TICKS)
/// at the latest. A thread with a wake already pending doesn't go to
/// sleep (returns false, the pending wake used up).
unsafe fn reschedule_until(cpu: usize, becomes: State, idle: bool, wake_at: u64) -> bool {
    let (old, new, program, to_take) = {
        let mut ct = CPUS[cpu].lock();
        ct.ensure_boot_thread();
        let cur = ct.current;
        if becomes == State::Blocked {
            if ct.threads[cur].wakeup {
                ct.threads[cur].wakeup = false;
                return false;
            }
            ct.threads[cur].wake_at = wake_at;
            ct.threads[cur].behind_until = 0;
        }
        let next = if idle { ct.next_worth_running() } else { ct.next_ready() };
        let wakes = ct.wakes;
        ct.threads[cur].polling = idle;
        ct.threads[cur].seen = wakes;
        let Some(next) = next else { return false };
        // The time it ran, to its process (`cpu_time`).
        let tsc = rdtsc();
        let pid = ct.threads[cur].user.pid;
        if pid != 0 && ct.switched_tsc != 0 {
            let ran = tsc.wrapping_sub(ct.switched_tsc);
            add_cpu_time(pid, ran);
            ct.threads[cur].cycles += ran;
        }
        ct.switched_tsc = tsc;
        let now = now_ms();
        ct.slice_level = ct.threads[next].urgency(now);
        ct.threads[cur].state = becomes;
        ct.threads[cur].ready_at = now;
        // Not to be taken by another CPU until `switch_context` has saved it
        // all: it writes this last.
        unsafe { (&raw mut ct.threads[cur].saved.rsp).write_volatile(0) };
        ct.threads[cur].slept = becomes == State::Blocked;
        ct.threads[cur].at_rest |= becomes == State::Blocked;
        ct.threads[next].at_rest = false;
        ct.threads[next].state = State::Running;
        ct.current = next;
        ct.slice_start = now;
        // Kernel memory (including every thread's stack) is mapped in every
        // address space, so switching tables before the stack is safe.
        crate::mm::address_space::activate(ct.threads[next].cr3);
        unsafe {
            use x86_64::registers::model_specific::Msr;
            let (mut gs, mut kgs) = (Msr::new(0xC000_0101), Msr::new(0xC000_0102));
            ct.threads[cur].gs_base = gs.read();
            ct.threads[cur].kernel_gs_base = kgs.read();
            gs.write(ct.threads[next].gs_base);
            kgs.write(ct.threads[next].kernel_gs_base);
            if ct.threads[next].user.fs_base != 0 {
                load_wow_segments(ct.threads[next].user.fs_base);
            }
        }
        // Windows drivers' KeGetCurrentThread: this thread's own record.
        crate::arch::smp::set_current_thread(cpu, ct.threads[next].nt_address());
        let krsp = ct.threads[next].user.kernel_rsp;
        if krsp != 0 {
            crate::arch::gdt::set_rsp0(cpu, krsp);
            crate::arch::smp::set_syscall_stack(cpu, krsp);
        }
        crate::arch::cpupower::running(cpu, ct.threads[next].gentle);
        let program = ct.threads[next].id != 0;
        let to_take = if program { first_to_take(&ct, next) } else { u64::MAX };
        (
            &mut ct.threads[cur].saved as *mut SavedState,
            &ct.threads[next].saved as *const SavedState,
            program,
            to_take,
        )
    };
    if program {
        leave_lookout(cpu);
        if to_take != u64::MAX {
            lookout_by(to_take);
        }
    }
    unsafe { switch_context(old, new) };
    true
}

/// Start a kernel thread on the current CPU, on the kernel's page tables. It
/// first runs the next time this CPU switches threads.
pub fn spawn(name: &'static str, f: impl FnOnce() + Send + 'static) -> u64 {
    spawn_in(name, 0, f)
}

/// Like `spawn`, but the thread runs on the page tables at `cr3` (a process's
/// address space; 0 = the kernel's).
pub fn spawn_in(name: &'static str, cr3: u64, f: impl FnOnce() + Send + 'static) -> u64 {
    spawn_with(name, cr3, 0, STACK_SIZE, f)
}

/// A thread for process `pid`, on its page tables, with a stack big enough
/// to also serve its syscalls and interrupts from ring 3.
pub fn spawn_user(name: &'static str, cr3: u64, pid: u32, f: impl FnOnce() + Send + 'static) -> u64 {
    spawn_with(name, cr3, pid, USER_STACK_SIZE, f)
}

/// A thread for process `pid` (as `spawn_user`) on CPU `cpu`, an online
/// one, where it stays: a native app's thread pinned to a CPU
/// (native/thread.rs). The CPU is woken to run it.
pub fn spawn_user_on(cpu: usize, name: &'static str, cr3: u64, pid: u32, f: impl FnOnce() + Send + 'static) -> u64 {
    let id = spawn_for(cpu, name, cr3, pid, USER_STACK_SIZE, f);
    if cpu != crate::arch::smp::cpu_index() {
        crate::arch::smp::wake_cpu(cpu);
    }
    id
}

/// A kernel thread on CPU `cpu` (an online one) rather than this one: work
/// that may keep its CPU a long time without giving it back (a Windows
/// driver starting, ntos/image.rs) goes where it can't freeze the desktop
/// on the BSP. The CPU is woken to run it.
///
/// A CPU reserved for a native app (perf.cores) gets no kernel work: the
/// thread goes to the least busy CPU that isn't reserved instead.
pub fn spawn_on(cpu: usize, name: &'static str, f: impl FnOnce() + Send + 'static) -> u64 {
    let _placing = crate::arch::smp::PLACING.lock();
    let cpu = crate::arch::smp::unreserved_or(cpu, 0);
    let id = spawn_for(cpu, name, 0, 0, STACK_SIZE, f);
    crate::arch::smp::wake_aps();
    id
}

/// A kernel thread for a device that somebody waits for each moment (a
/// touchpad): short turns, between which it sleeps in `block` holding no lock
/// and remembering no CPU. It begins on `cpu`, but if that's busy when its
/// time comes, a CPU with nothing to do takes it over: other kernel work
/// gives its CPU back only where it chooses to, which can take as long as a
/// disk does.
pub fn spawn_prompt(cpu: usize, name: &'static str, f: impl FnOnce() + Send + 'static) -> u64 {
    // (Nobody takes it over before it's marked: `take_waiting` needs PLACING.)
    let _placing = crate::arch::smp::PLACING.lock();
    let cpu = crate::arch::smp::unreserved_or(cpu, 0);
    let id = spawn_for(cpu, name, 0, 0, STACK_SIZE, f);
    without_interrupts(|| {
        if let Some(t) = CPUS[cpu].lock().threads.iter_mut().find(|t| t.id == id) {
            t.movable = true;
            t.level = TOP_LEVEL;
        }
    });
    crate::arch::smp::wake_aps();
    id
}

/// A kernel thread on the page tables at `cr3` (a process's) that will
/// keep a CPU busy: a ring's poller (native/ring.rs). It goes on the least
/// busy AP nothing has reserved, never CPU 0 (the desktop's); None, and
/// nothing started, if there is no such AP. The CPU it went to.
pub fn spawn_on_free_ap(name: &'static str, cr3: u64, f: impl FnOnce() + Send + 'static) -> Option<usize> {
    let _placing = crate::arch::smp::PLACING.lock();
    let free = crate::arch::smp::CPU_ONLINE.load(core::sync::atomic::Ordering::Acquire) & !crate::arch::smp::reserved_mask() & !1;
    let cpu = crate::arch::smp::least_loaded_in(free)?;
    spawn_for(cpu, name, cr3, 0, STACK_SIZE, f);
    if cpu != crate::arch::smp::cpu_index() {
        crate::arch::smp::wake_cpu(cpu);
    }
    Some(cpu)
}

/// On this CPU, unless it is reserved for another process than `pid`
/// (perf.cores): then on the least busy CPU that isn't, as `spawn_on`. A
/// driver's PsCreateSystemThread, for one, may run on an app's reserved CPU.
/// `spawn_on` with a stack of `stack_size` bytes, for work that recurses (a
/// PDF's nested forms, userland/pdf).
pub fn spawn_on_stack(cpu: usize, name: &'static str, stack_size: usize, f: impl FnOnce() + Send + 'static) -> u64 {
    let id = spawn_for(cpu, name, 0, 0, stack_size, f);
    if cpu != crate::arch::smp::cpu_index() {
        crate::arch::smp::wake_aps();
    }
    id
}

fn spawn_with(name: &'static str, cr3: u64, pid: u32, stack_size: usize, f: impl FnOnce() + Send + 'static) -> u64 {
    let _placing = crate::arch::smp::PLACING.lock();
    let here = crate::arch::smp::cpu_index();
    let cpu = crate::arch::smp::unreserved_or(here, pid);
    let id = spawn_for(cpu, name, cr3, pid, stack_size, f);
    if cpu != here {
        crate::arch::smp::wake_cpu(cpu);
    }
    id
}

/// A thread's stack. Windows code expects kernel addresses in the upper
/// half (above MmUserProbeAddress): NVIDIA's driver refuses a parameter
/// block on a stack below it as a user-mode caller's. VEILOS's heap is in
/// the lower half, so a stack is physically contiguous frames used through
/// the physical-memory map (upper half, in every address space), and comes
/// from the heap only when no such run is free.
enum Stack {
    Frames { base: u64, first: x86_64::structures::paging::PhysFrame, count: usize },
    Heap(Box<[u8]>),
}

impl Stack {
    fn new(size: usize) -> Stack {
        let count = size.div_ceil(4096);
        if let Some(first) = crate::mm::memory::allocate_contiguous(count, 1, u64::MAX) {
            let base = crate::mm::memory::get_phys_mem_offset().as_u64() + first.start_address().as_u64();
            unsafe { core::ptr::write_bytes(base as *mut u8, 0, count * 4096) };
            return Stack::Frames { base, first, count };
        }
        Stack::Heap(alloc::vec![0u8; size].into_boxed_slice())
    }

    /// Lowest address, one past the highest.
    fn range(&self) -> (u64, u64) {
        match self {
            Stack::Frames { base, count, .. } => (*base, *base + *count as u64 * 4096),
            Stack::Heap(b) => (b.as_ptr() as u64, b.as_ptr() as u64 + b.len() as u64),
        }
    }
}

impl Drop for Stack {
    fn drop(&mut self) {
        if let Stack::Frames { first, count, .. } = self {
            crate::mm::memory::deallocate_contiguous(*first, *count);
        }
    }
}

fn spawn_for(cpu: usize, name: &'static str, cr3: u64, pid: u32, stack_size: usize, f: impl FnOnce() + Send + 'static) -> u64 {
    let stack = Stack::new(stack_size);
    let top = stack.range().1 & !0xF;

    // Initial frame, in the order switch_context pops it: r15 r14 r13 r12 rbx
    // rbp, RFLAGS (IF=0), return address, then a dummy return slot so
    // thread_start sees the stack alignment of a normal call.
    let frame: [u64; 9] = [0, 0, 0, 0, 0, 0, 0x2, thread_start as usize as u64, 0];
    let rsp = top - (frame.len() * 8) as u64;
    unsafe {
        core::ptr::copy_nonoverlapping(frame.as_ptr(), rsp as *mut u64, frame.len());
    }

    let mut thread = Box::new(Thread {
        id: 0,
        name,
        state: State::Ready,
        user: UserCtx::new(pid),
        // A kernel thread runs with GS on the per-CPU block (smp.rs: Windows
        // drivers read their KPCR fields through it); a program's thread
        // gets its TEB there when it enters user mode.
        gs_base: if pid == 0 { crate::arch::smp::percpu_base(cpu) } else { 0 },
        kernel_gs_base: crate::arch::smp::percpu_base(cpu),
        saved: SavedState::new(rsp),
        stack: Some(stack),
        entry: Some(Box::new(f)),
        cr3,
        polling: false,
        seen: 0,
        wake_at: u64::MAX,
        wakeup: false,
        nt: NtThread::new(),
        nt_override: 0,
        cycles: 0,
        level: NORMAL_LEVEL,
        gentle: false,
        ready_at: now_ms(),
        movable: false,
        at_rest: false,
        slept: false,
        behind_until: 0,
    });
    // Start from this CPU's current FPU/SSE control state (MXCSR, x87 CW).
    unsafe { save_fpu(thread.saved.fx.as_mut_ptr()) };

    without_interrupts(|| {
        let mut ct = CPUS[cpu].lock();
        ct.ensure_boot_thread();
        // Its CPU is in it, so no other thread has it.
        let n = ct.next_id;
        ct.next_id += 1;
        let id = (cpu as u64) << 48 | n;
        thread.id = id;
        // A driver queuing work items in a loop spawns thousands: past the
        // first LOGGED_THREADS, one in a thousand is logged.
        if n < LOGGED_THREADS || n % 1000 == 0 {
            crate::trace_println!("[KTHREAD] CPU {}: spawned thread {} '{}'", cpu, n, name);
        }
        ct.threads.push(thread);
        id
    })
}

/// End the running thread. Its stack is freed later by `reap`, from another
/// thread.
pub fn exit_current() -> ! {
    x86_64::instructions::interrupts::disable();
    let cpu = crate::arch::smp::cpu_index();
    // Its thread object is signalled: a driver waiting for it to end goes on.
    {
        let ct = CPUS[cpu].lock();
        if let Some(t) = ct.threads.get(ct.current) {
            unsafe { ((t.nt_address() + 4) as *mut i32).write_volatile(1) };
        }
    }
    unsafe { reschedule(cpu, State::Dead, false) };
    // reschedule only fails if nothing else is Ready, but the CPU's boot
    // thread always is, unless this *is* the boot thread.
    panic!("[KTHREAD] boot thread tried to exit");
}

/// Give the CPU to the next Ready thread, if any. Call only where this thread
/// holds no spinlocks.
pub fn yield_now() {
    let cpu = crate::arch::smp::cpu_index();
    without_interrupts(|| unsafe {
        reschedule(cpu, State::Ready, false);
    });
    reap(cpu);
}

/// A program's thread yields (NtYieldExecution, Sleep(0)): the others that can
/// run go first for a moment, the less urgent ones too.
pub fn give_way() {
    let cpu = crate::arch::smp::cpu_index();
    let others = without_interrupts(|| {
        let mut ct = CPUS[cpu].lock();
        let others = ct.next_ready().is_some();
        let cur = ct.current;
        if others && let Some(t) = ct.threads.get_mut(cur) {
            t.behind_until = now_ms() + GIVE_WAY_MS;
        }
        others
    });
    if others {
        yield_now();
    }
}

/// For a thread with nothing to do but look again at what it waits for
/// (a CPU's idle loop, a driver's wait): give the CPU to a thread with
/// work, or to another such thread that hasn't looked since the CPU last
/// woke. False: nobody needs it, so sleep until an interrupt (then call
/// `woke`).
pub fn idle_yield() -> bool {
    let cpu = crate::arch::smp::cpu_index();
    let switched = without_interrupts(|| unsafe { reschedule(cpu, State::Ready, true) });
    reap(cpu);
    switched
}

/// Sleep for `ms`, whatever wakes come. Not for a CPU's boot thread (id 0),
/// which is what runs when nothing else can.
pub fn sleep_for(ms: u64) {
    let until = now_ms() + ms;
    while now_ms() < until && !kill_pending() {
        block(Some(until));
    }
}

/// Forget a wake that came before the running thread got ready to wait:
/// call before publishing that it waits (sched/futex.rs), so only a wake
/// meant for this wait stops `block`. The wake that came with a kill is
/// kept: `kill_where` sets `kill` and `wakeup` together under this CPU's
/// lock, so a thread asked to stop just before it began to wait would
/// otherwise sleep on with nobody left to wake it (seen as a crew worker
/// that entered veil_wait just after its app's main thread had returned,
/// keeping the app from ever being torn down).
pub fn prepare_block() {
    let cpu = crate::arch::smp::cpu_index();
    without_interrupts(|| {
        let mut ct = CPUS[cpu].lock();
        ct.ensure_boot_thread();
        let cur = ct.current;
        if !ct.threads[cur].user.kill {
            ct.threads[cur].wakeup = false;
        }
    });
}

/// Sleep until `unblock` (or one came since `prepare_block`), a kill, or
/// TICKS reaches `until`. Can return early for no reason: the caller checks
/// what it waits for. Call holding no spinlock.
pub fn block(until: Option<u64>) {
    let cpu = crate::arch::smp::cpu_index();
    // No switch means a wake was pending (now used up): the CPU's boot
    // thread can always run, so there is always a thread to switch to.
    without_interrupts(|| unsafe { reschedule_until(cpu, State::Blocked, false, until.unwrap_or(u64::MAX)) });
    // It may have been moved: this is another CPU's list to tidy then.
    reap(crate::arch::smp::cpu_index());
}

/// Wake thread `id`, last known to be on CPU `cpu`, from `block` (or make its
/// next `block` return at once). Nothing happens if it has ended.
pub fn unblock(cpu: usize, id: u64) {
    if cpu >= MAX_CPUS {
        return;
    }
    // Whether it was asleep, and whether it's to go to another CPU at once
    // if its own is busy.
    let wake = |ct: &mut CpuThreads| {
        let busy = ct.threads.get(ct.current).is_some_and(|t| t.id != 0);
        let t = ct.threads.iter_mut().find(|t| t.id == id)?;
        t.wakeup = true;
        let slept = t.state == State::Blocked;
        if slept {
            t.state = State::Ready;
            t.ready_at = now_ms();
            if busy && t.movable && t.level >= URGENT_LEVEL {
                URGENT_AT.store(t.ready_at, AtomicOrdering::Relaxed);
            }
        }
        Some((slept, busy && t.movable, t.level >= URGENT_LEVEL))
    };
    let mut on = cpu;
    let mut found = without_interrupts(|| wake(&mut CPUS[cpu].lock()));
    // (A boot thread's id is 0 on every CPU; it's never moved.)
    if found.is_none() && id != 0 {
        found = on_every_cpu(|c, ct| {
            on = c;
            wake(ct)
        });
    }
    let Some((true, may_go, urgent)) = found else { return };
    if on != crate::arch::smp::cpu_index() {
        // It may be halted with nothing else to do.
        crate::arch::smp::wake_cpu(on);
    }
    if may_go && urgent {
        crate::arch::smp::wake_idle_ap();
    } else if may_go {
        lookout_by(0);
    }
}

/// This CPU woke from sleep: every polling thread may look again.
pub fn woke() {
    let cpu = crate::arch::smp::cpu_index();
    if cpu < MAX_CPUS {
        without_interrupts(|| CPUS[cpu].lock().wakes += 1);
    }
}

/// Yield if another thread is waiting and this one has run for `slice_ms`.
pub fn yield_if_slice_used(slice_ms: u64) {
    let cpu = crate::arch::smp::cpu_index();
    let due = without_interrupts(|| {
        let ct = CPUS[cpu].lock();
        ct.next_ready().is_some() && now_ms().wrapping_sub(ct.slice_start) >= slice_ms
    });
    if due {
        yield_now();
    }
}

/// Record that the running thread now uses the page tables at `cr3` (0 = the
/// kernel's). The caller loads CR3 itself.
pub fn set_current_cr3(cr3: u64) {
    let cpu = crate::arch::smp::cpu_index();
    without_interrupts(|| {
        let mut ct = CPUS[cpu].lock();
        ct.ensure_boot_thread();
        let cur = ct.current;
        ct.threads[cur].cr3 = cr3;
    });
}

/// The page tables the running thread is recorded as using (0 = the kernel's).
fn current_cr3() -> u64 {
    let cpu = crate::arch::smp::cpu_index();
    without_interrupts(|| {
        let ct = CPUS[cpu].lock();
        ct.threads.get(ct.current).map_or(0, |t| t.cr3)
    })
}

/// `address_space::with` for work that may give up the CPU: this thread comes
/// back on the tables at `cr3` until `f` is done.
pub fn with_cr3<R>(cr3: u64, f: impl FnOnce() -> R) -> R {
    let was = current_cr3();
    set_current_cr3(cr3);
    let r = crate::mm::address_space::with(cr3, f);
    set_current_cr3(was);
    r
}

/// A lock that may be held while others have their turns (`taking_turns`), so
/// a thread that waits for it gives way to the holder, which may be on its CPU.
/// Lock it holding no spinlock.
pub struct TurnLock<T>(Mutex<T>);

impl<T> TurnLock<T> {
    pub const fn new(v: T) -> Self {
        TurnLock(Mutex::new(v))
    }

    pub fn lock(&self) -> spin::MutexGuard<'_, T> {
        loop {
            if let Some(g) = self.0.try_lock() {
                return g;
            }
            give_way();
            core::hint::spin_loop();
        }
    }

    pub fn try_lock(&self) -> Option<spin::MutexGuard<'_, T>> {
        self.0.try_lock()
    }
}

/// True if another thread on this CPU is waiting to run.
pub fn others_ready() -> bool {
    let cpu = crate::arch::smp::cpu_index();
    without_interrupts(|| CPUS[cpu].lock().next_ready().is_some())
}

/// How long the running thread, on CPU `cpu`, keeps it from others that are as
/// urgent.
fn slice_ms(cpu: usize) -> u64 {
    let fg = FOREGROUND_PID.load(core::sync::atomic::Ordering::Relaxed);
    // The focused program's longer slice is Performance Mode's: its own
    // mode, so one held in Security Mode keeps the usual slice.
    let pid = current_pid();
    if long_slice(pid) {
        if crate::arch::smp::reserved_by(cpu) == pid { RESERVED_SLICE_MS } else { FOREGROUND_SLICE_MS }
    } else if fg != 0 && pid == fg && crate::security::policy::performance_of(fg) {
        FOREGROUND_SLICE_MS
    } else {
        USER_SLICE_MS
    }
}

/// Run `f`, in which a system call that takes long gives others their turns,
/// wherever it says it can (`turn`). A thread in a system call keeps its CPU
/// otherwise, and one that plays sound waits. The caller holds no spinlock:
/// another thread on this CPU would wait for it for ever.
pub fn taking_turns<R>(f: impl FnOnce() -> R) -> R {
    let was = unsafe { core::mem::replace(&mut (*current_user()).taking_turns, true) };
    let r = f();
    unsafe { (*current_user()).taking_turns = was };
    r
}

/// A place in long work where nothing is locked but what `taking_turns`'s
/// caller knows of: in it, others go first when they would in ring 3 (the
/// rule is `preempt_from_timer`'s). Elsewhere nothing happens.
pub fn turn() {
    if !unsafe { (*current_user()).taking_turns } {
        return;
    }
    let cpu = crate::arch::smp::cpu_index();
    let slice = slice_ms(cpu);
    if without_interrupts(|| CPUS[cpu].lock().turn_over(slice)) {
        yield_now();
    }
}

/// Called from the timer ISR (interrupts off, no locks held) when it
/// interrupted ring 3: switch away once the thread's slice is used up and
/// another as urgent waits, or at once for a more urgent one.
pub fn preempt_from_timer() {
    let cpu = crate::arch::smp::cpu_index();
    let slice = slice_ms(cpu);
    // Something urgent may be stuck behind a system call on another CPU.
    if cpu != 0 && now_ms().wrapping_sub(URGENT_AT.load(AtomicOrdering::Relaxed)) < URGENT_MS {
        let running = {
            let ct = CPUS[cpu].lock();
            ct.threads.get(ct.current).map_or(0, |t| t.level).max(ct.slice_level)
        };
        take_waiting(running.max(URGENT_LEVEL - 1));
    }
    let due = {
        let mut ct = CPUS[cpu].lock();
        // Time has passed, so threads that sleep or wait may look again. A
        // CPU that a program keeps busy never halts, and `woke` alone would
        // leave them waiting for as long as it runs.
        ct.wakes += 1;
        let due = ct.turn_over(slice);
        let current = ct.current;
        if let Some(t) = ct.threads.get_mut(current) {
            t.at_rest = due;
        }
        due
    };
    if due && !unsafe { reschedule(cpu, State::Ready, false) } {
        // Nobody to switch to after all: it runs on.
        let mut ct = CPUS[cpu].lock();
        let current = ct.current;
        ct.threads[current].at_rest = false;
    }
}

/// Let thread `id`, just started and still on the CPU it began on, be moved
/// to one with nothing to do (`take_waiting`).
pub fn let_move(id: u64) {
    let cpu = (id >> 48) as usize;
    without_interrupts(|| {
        if let Some(t) = CPUS[cpu].lock().threads.iter_mut().find(|t| t.id == id) {
            t.movable = true;
        }
    });
}

/// TICKS when an urgent thread last woke on a busy CPU: for a
/// while after, others look whether it still waits there.
static URGENT_AT: AtomicU64 = AtomicU64::new(0);
const URGENT_MS: u64 = 100;

/// Counts the threads moved, so that whoever looks for one on every CPU in
/// turn can tell that it may have slipped past (`on_every_cpu`).
static MOVES: AtomicU64 = AtomicU64::new(0);

/// Look at every CPU's threads until `look` finds something; again, if a
/// thread moved meanwhile. `look` has a CPU's list locked and interrupts off.
fn on_every_cpu<R>(mut look: impl FnMut(usize, &mut CpuThreads) -> Option<R>) -> Option<R> {
    loop {
        let moves = MOVES.load(AtomicOrdering::Acquire);
        for (c, cpu) in CPUS.iter().enumerate() {
            if let Some(r) = without_interrupts(|| look(c, &mut cpu.lock())) {
                return Some(r);
            }
        }
        if MOVES.load(AtomicOrdering::Acquire) == moves {
            return None;
        }
    }
}

/// For an AP: take over the thread that most needs a CPU of those waiting
/// their turn on another, if it's more urgent than `above` (0 when this one
/// has nothing to do). True: it's on this CPU now, to be run.
pub fn take_waiting(above: u8) -> bool {
    use crate::arch::smp;
    let me = smp::cpu_index();
    let online = smp::CPU_ONLINE.load(AtomicOrdering::Acquire) & !(1u64 << me);
    without_interrupts(|| {
        // One CPU at a time does this, so two never wait for each other's
        // lists; and CPUs aren't reserved meanwhile (native/hw.rs).
        let Some(_placing) = smp::PLACING.try_lock() else { return false };
        if smp::reserved_by(me) != 0 {
            return false;
        }
        let now = now_ms();
        let mut best: Option<(u8, u64, usize, u64)> = None;
        for c in (0..MAX_CPUS).filter(|&c| online & (1u64 << c) != 0) {
            let Some(ct) = CPUS[c].try_lock() else { continue };
            // One that has nothing else to do is about to run it itself.
            let idle = ct.threads.get(ct.current).is_none_or(|t| t.id == 0);
            for t in ct.threads.iter().filter(|t| t.can_be_taken(now)) {
                let (urgency, since) = (t.urgency(now), t.since());
                if urgency <= above || idle && now.saturating_sub(since) < 2 {
                    continue;
                }
                if best.is_none_or(|b| urgency > b.0 || urgency == b.0 && since < b.1) {
                    best = Some((urgency, since, c, t.id));
                }
            }
        }
        let Some((_, _, from, id)) = best else { return false };
        let mut there = CPUS[from].lock();
        // (It may have had its turn since.)
        let Some(i) = there.threads.iter().position(|t| t.id == id && t.can_be_taken(now)) else { return false };
        let mut t = there.threads.remove(i);
        let program = t.user.pid != 0;
        if i < there.current {
            there.current -= 1;
        }
        let (old, new) = (smp::percpu_base(from), smp::percpu_base(me));
        for base in [&mut t.gs_base, &mut t.kernel_gs_base] {
            if *base == old {
                *base = new;
            }
        }
        let mut here = CPUS[me].lock();
        here.ensure_boot_thread();
        here.threads.push(t);
        MOVES.fetch_add(1, AtomicOrdering::AcqRel);
        // Kernel threads aren't among them (nt/process.rs counts).
        if program {
            smp::USER_THREADS[from].fetch_sub(1, AtomicOrdering::AcqRel);
            smp::USER_THREADS[me].fetch_add(1, AtomicOrdering::AcqRel);
        }
        true
    })
}

/// A thread on a CPU's list, as `threads_on` describes it.
pub struct ThreadInfo {
    pub id: u64,
    pub name: &'static str,
    /// Its process (0: a kernel thread).
    pub pid: u32,
    /// The CPU's boot thread (the BSP's executor, an AP's park loop).
    pub boot: bool,
    pub state: &'static str,
}

/// Ended threads' objects kept (sys/counters.rs).
pub fn ended_count() -> usize {
    without_interrupts(|| ENDED.lock().len())
}

/// Threads there are on every CPU, ended ones not reaped yet included
/// (sys/counters.rs).
pub fn thread_count() -> usize {
    CPUS.iter().map(|c| without_interrupts(|| c.lock().threads.len())).sum()
}

/// The threads on `cpu` that haven't ended (HW CORES, and whether a CPU
/// can be reserved: native/hw.rs).
pub fn threads_on(cpu: usize) -> Vec<ThreadInfo> {
    if cpu >= MAX_CPUS {
        return Vec::new();
    }
    without_interrupts(|| {
        let ct = CPUS[cpu].lock();
        ct.threads
            .iter()
            .filter(|t| t.state != State::Dead)
            .map(|t| ThreadInfo {
                id: t.id,
                name: t.name,
                pid: t.user.pid,
                boot: t.id == 0,
                state: match t.state {
                    State::Ready => "ready",
                    State::Running => "running",
                    State::Blocked => "waiting",
                    State::Dead => "ended",
                },
            })
            .collect()
    })
}

/// The running thread's user state. The pointer stays valid while the
/// thread exists (threads are boxed); only that thread itself uses it.
pub fn current_user() -> *mut UserCtx {
    let cpu = crate::arch::smp::cpu_index();
    without_interrupts(|| {
        let mut ct = CPUS[cpu].lock();
        ct.ensure_boot_thread();
        let cur = ct.current;
        &mut ct.threads[cur].user as *mut UserCtx
    })
}

/// What 32-bit code needs in its segment registers: 64-bit code has them in
/// no use, and another CPU's may hold anything.
fn load_wow_segments(fs_base: u64) {
    unsafe {
        core::arch::asm!("mov ds, {0:e}", "mov es, {0:e}", "mov fs, {0:e}", in(reg) nt_abi::wow::DATA as u32, options(nostack, preserves_flags));
        x86_64::registers::model_specific::Msr::new(0xC000_0100).write(fs_base);
    }
}

/// The running thread's 32-bit code has its TEB at `fs_base`.
pub fn set_fs_base(fs_base: u64) {
    without_interrupts(|| {
        unsafe { (*current_user()).fs_base = fs_base };
        load_wow_segments(fs_base);
    });
}

/// The running thread's id (a boot thread's is its CPU << 48).
pub fn current_id() -> u64 {
    let cpu = crate::arch::smp::cpu_index();
    without_interrupts(|| {
        let ct = CPUS[cpu].lock();
        match ct.threads.get(ct.current) {
            Some(t) if t.id != 0 => t.id,
            _ => (cpu as u64) << 48,
        }
    })
}

/// The running thread's CPU and its id there (what `unblock` takes).
pub fn current_ident() -> (usize, u64) {
    let cpu = crate::arch::smp::cpu_index();
    without_interrupts(|| {
        let ct = CPUS[cpu].lock();
        (cpu, ct.threads.get(ct.current).map_or(0, |t| t.id))
    })
}

/// The running thread has been asked to stop, or its process is exiting
/// (what `take_kill` reports, without clearing it).
pub fn kill_pending() -> bool {
    let u = current_user();
    unsafe {
        let dying = (*u).dying;
        (*u).kill || (dying != 0 && (*(dying as *const core::sync::atomic::AtomicBool)).load(core::sync::atomic::Ordering::Acquire))
    }
}

/// The running thread's stack (lowest address, one past the highest), if
/// VEILOS allocated it (the boot stack and per-CPU idle stacks: None).
pub fn current_stack() -> Option<(u64, u64)> {
    let cpu = crate::arch::smp::cpu_index();
    without_interrupts(|| {
        let ct = CPUS[cpu].lock();
        Some(ct.threads.get(ct.current)?.stack.as_ref()?.range())
    })
}

/// The process the running thread belongs to (0: a kernel thread).
pub fn current_pid() -> u32 {
    unsafe { (*current_user()).pid }
}

/// The program whose mode the running thread's work takes
/// (security::policy::performance_here): its own process, or the one a
/// kernel thread is acting for.
pub fn mode_pid() -> u32 {
    let u = current_user();
    unsafe {
        match (*u).acting_for {
            0 => (*u).pid,
            p => p,
        }
    }
}

/// Run `f` with this thread's work counted as program `pid`'s
/// (security::policy::performance_here): the reaper closing a finished
/// program's files writes them in that program's mode. Per thread, so a
/// wait inside `f` that lets another thread run doesn't lend it the mode.
pub fn acting_for<T>(pid: u32, f: impl FnOnce() -> T) -> T {
    let u = current_user();
    let before = unsafe { core::mem::replace(&mut (*u).acting_for, pid) };
    let r = f();
    unsafe { (*current_user()).acting_for = before };
    r
}

/// Run `f` with this thread's disk writes going `policy` (a WRITE_* value):
/// a native app's file written back or through by its grants, not its mode
/// (native/file.rs, NATIVE_ABI_DESIGN.md §10 perf.writeback). Per thread,
/// like `acting_for`.
pub fn with_write_policy<T>(policy: u8, f: impl FnOnce() -> T) -> T {
    let u = current_user();
    let before = unsafe { core::mem::replace(&mut (*u).write_policy, policy) };
    let r = f();
    unsafe { (*current_user()).write_policy = before };
    r
}

/// The running thread's write policy (fs/block.rs).
pub fn write_policy() -> u8 {
    unsafe { (*current_user()).write_policy }
}

/// Set the running thread's kernel stack for syscalls and ring-3 interrupts,
/// and install it now.
pub fn set_kernel_entry_stack(top: u64) {
    let cpu = crate::arch::smp::cpu_index();
    without_interrupts(|| {
        unsafe { (*current_user()).kernel_rsp = top };
        crate::arch::gdt::set_rsp0(cpu, top);
        crate::arch::smp::set_syscall_stack(cpu, top);
    });
}

/// Ask every thread of process `pid`, on any CPU, to end it.
pub fn kill_pid(pid: u32) {
    kill_where(|t| t.user.pid == pid);
}

/// Set the kill flag of every thread `which` picks, waking any that sleep
/// in `block` so they see it.
fn kill_where(which: impl Fn(&Thread) -> bool) {
    let me = crate::arch::smp::cpu_index();
    let mut any = false;
    on_every_cpu(|c, ct| {
        let mut readied = false;
        for t in ct.threads.iter_mut().filter(|t| which(t)) {
            t.user.kill = true;
            t.wakeup = true;
            if t.state == State::Blocked {
                t.state = State::Ready;
                t.ready_at = now_ms();
                readied = true;
            }
        }
        any |= readied;
        if readied && c != me {
            crate::arch::smp::wake_cpu(c);
        }
        None::<()>
    });
    if any {
        lookout_by(0);
    }
}

/// Give thread `id` (any CPU) the priority `level`, from now on, and say
/// whether its work can be `gentle` (from its next turn on).
pub fn set_level(id: u64, level: u8, gentle: bool) {
    if id == 0 {
        return;
    }
    on_every_cpu(|_, ct| {
        let i = ct.threads.iter().position(|t| t.id == id)?;
        ct.threads[i].level = level.clamp(1, TOP_LEVEL);
        ct.threads[i].gentle = gentle;
        if i == ct.current {
            ct.slice_level = ct.threads[i].level;
        }
        Some(())
    });
}

/// Ask thread `id` (any CPU) to stop.
pub fn kill_thread(id: u64) {
    if id == 0 {
        return;
    }
    kill_where(|t| t.id == id);
}

/// True (once) if the running thread has been asked to stop, or (every
/// time) if its process is exiting.
pub fn take_kill() -> bool {
    let u = current_user();
    unsafe {
        let dying = (*u).dying;
        core::mem::replace(&mut (*u).kill, false)
            || (dying != 0 && (*(dying as *const core::sync::atomic::AtomicBool)).load(core::sync::atomic::Ordering::Acquire))
    }
}

/// Free the stacks of threads that have exited on `cpu`.
fn reap(cpu: usize) {
    let dead: Vec<Box<Thread>> = without_interrupts(|| {
        let mut ct = CPUS[cpu].lock();
        if !ct.threads.iter().any(|t| t.state == State::Dead) {
            return Vec::new();
        }
        let current_id = ct.threads[ct.current].id;
        let (dead, live): (Vec<_>, Vec<_>) =
            core::mem::take(&mut ct.threads).into_iter().partition(|t| t.state == State::Dead);
        ct.threads = live;
        ct.current = ct.threads.iter().position(|t| t.id == current_id).unwrap_or(0);
        dead
    });
    for t in &dead {
        let n = t.id & 0xFFFF_FFFF_FFFF;
        if n < LOGGED_THREADS || n % 1000 == 0 {
            crate::trace_println!("[KTHREAD] CPU {}: reaped thread {} '{}'", cpu, n, t.name);
        }
    }
    // Their thread objects are kept a while; the rest is dropped here, with
    // interrupts on (heap frees are IRQ-safe either way).
    if !dead.is_empty() {
        let mut ended = without_interrupts(|| core::mem::take(&mut *ENDED.lock()));
        let mut old = Vec::new();
        for t in dead {
            ended.push_back(t.nt);
            while ended.len() > ENDED_KEPT {
                old.extend(ended.pop_front());
            }
        }
        without_interrupts(|| {
            let mut e = ENDED.lock();
            // Another CPU's reap may have put some in meanwhile.
            ended.extend(e.drain(..));
            *e = ended;
        });
        drop(old);
    }
}
