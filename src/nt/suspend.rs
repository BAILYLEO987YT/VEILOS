// =============================================================================
// VEILOS: stopping threads, and their registers (BROWSER_DESIGN.md, B6, #13)
// =============================================================================
//
// SuspendThread stops a thread before its next instruction in the program;
// GetThreadContext and SetThreadContext read and change where it is. Crash
// reporters, profilers and garbage collectors use them, and Chromium's sandbox.
//
// A thread stops itself. Each way it has into the kernel that it can wait or be
// switched away in (a system call, the timer) says so in `Stop::frame`, with
// where its registers are; each way out (`leave`) takes that back and then
// looks at the suspend count, and stays if there is one. Whoever suspends it
// counts first and then waits for a frame. So one of the two always sees the
// other: a thread with a count and a frame runs none of the program's code
// until the count is gone. A thread running the program meanwhile has a frame
// by the next tick of its CPU's timer, a millisecond away. (A fault it takes
// isn't one of these ways: it's over soon, and the tick comes after.)
//
// A thread inside a system call when it's stopped goes on with that call,
// waiting included, and stops at its end, as on Windows. Its registers are
// those it made the call with, but for the ones calls don't keep.
//
// New registers are kept beside the thread (`Stop::changed`) and taken by
// itself as it leaves: nobody writes to another thread's kernel stack.

use alloc::boxed::Box;
use alloc::sync::Arc;
use core::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use nt_abi::{status, NtStatus};
use spin::Mutex;

use crate::nt::exception::Trap;
use crate::nt::file::{out_ok, ptr_ok};
use crate::nt::objects::KernelObjectRef;
use crate::nt::process::{object_or_self, ThreadObj};
use crate::sched::futex::{self, Waited};
use crate::sched::kthread::{self, UserCtx};
use crate::sched::process::Process;

/// All of a thread's registers in the program, as `exception::common_entry`
/// lays them out.
#[repr(C, align(16))]
#[derive(Clone)]
pub struct Registers {
    pub fx: [u8; 512],
    pub trap: Trap,
}

/// What `interrupts::syscall_entry` saves, lowest address first.
#[repr(C)]
pub struct CallFrame {
    xmm: [[u8; 16]; 10],
    mxcsr: u64,
    fcw: u64,
    r15: u64,
    r14: u64,
    r13: u64,
    r12: u64,
    rbx: u64,
    rbp: u64,
    r10: u64,
    r9: u64,
    r8: u64,
    rdx: u64,
    rsi: u64,
    rdi: u64,
    /// The call's number; its answer, once it has one.
    rax: u64,
    rflags: u64,
    rip: u64,
    rsp: u64,
}

const RUNNING: u64 = 0;
/// Not in the program yet: it starts with `ThreadObj::start`.
const STARTING: u64 = 1;
const GONE: u64 = 2;
/// With the address of a CallFrame, not of Registers.
const CALL: u64 = 4;

pub struct Stop {
    /// Times it was suspended and not resumed.
    count: AtomicU32,
    /// RUNNING, STARTING, GONE, or where its registers are.
    frame: AtomicU64,
    changed: AtomicBool,
    /// The registers it's to go on with. Held while its frame is looked at,
    /// and as it goes for good: its stack isn't let go of meanwhile.
    next: Mutex<Option<Box<Registers>>>,
}

pub const MOST: u32 = 127;
const SUSPEND_COUNT_EXCEEDED: NtStatus = 0xC000_004Au32 as NtStatus;
const THREAD_IS_TERMINATING: NtStatus = 0xC000_004Bu32 as NtStatus;

impl Stop {
    pub const fn new(suspended: bool) -> Stop {
        Stop { count: AtomicU32::new(suspended as u32), frame: AtomicU64::new(STARTING), changed: AtomicBool::new(false), next: Mutex::new(None) }
    }

    fn count_key(&self) -> futex::Key {
        futex::Key { space: 0, addr: &self.count as *const AtomicU32 as u64 }
    }

    fn frame_key(&self) -> futex::Key {
        futex::Key { space: 0, addr: &self.frame as *const AtomicU64 as u64 }
    }

    pub fn suspended(&self) -> bool {
        self.count.load(Ordering::SeqCst) != 0
    }

    /// Count one more; how many there were.
    fn hold(&self) -> Result<u32, NtStatus> {
        self.count.fetch_update(Ordering::SeqCst, Ordering::SeqCst, |c| (c < MOST).then_some(c + 1)).map_err(|_| SUSPEND_COUNT_EXCEEDED)
    }

    /// One less; how many there were.
    pub fn let_go(&self) -> u32 {
        let was = self.count.fetch_update(Ordering::SeqCst, Ordering::SeqCst, |c| c.checked_sub(1)).unwrap_or(0);
        if was == 1 {
            futex::wake(self.count_key(), u32::MAX);
        }
        was
    }

    /// Wait for the thread, held already, to be out of the program.
    fn stopped(&self) -> Result<(), NtStatus> {
        loop {
            match self.frame.load(Ordering::SeqCst) {
                RUNNING => {}
                GONE => return Err(THREAD_IS_TERMINATING),
                _ => return Ok(()),
            }
            if kthread::kill_pending() {
                return Err(status::PROCESS_IS_TERMINATING);
            }
            let now = crate::arch::interrupts::TICKS.load(Ordering::Relaxed);
            let _ = futex::wait(self.frame_key(), || Some(self.frame.load(Ordering::SeqCst) == RUNNING), Some(now + 1));
        }
    }

    /// The running thread goes back to the program, once nothing holds it;
    /// until then it's at `here`. The registers to go on with, if they were
    /// changed. Err: it's to end instead.
    fn leave(&self, here: u64) -> Result<Option<Box<Registers>>, ()> {
        loop {
            self.frame.swap(RUNNING, Ordering::SeqCst);
            if self.count.load(Ordering::SeqCst) == 0 {
                return Ok(self.changed.swap(false, Ordering::SeqCst).then(|| self.next.lock().take()).flatten());
            }
            self.frame.store(here, Ordering::SeqCst);
            futex::wake(self.frame_key(), u32::MAX);
            let held = || Some(self.count.load(Ordering::SeqCst) != 0);
            if let Ok(Waited::Stopped) = futex::wait(self.count_key(), held, None) {
                return Err(());
            }
        }
    }
}

// -----| the thread's own side |-----

/// The running thread's `Stop`. (Its ThreadObj outlives its time in the
/// program: nt::process::run_thread_on holds it.)
fn mine(user: *mut UserCtx) -> Option<&'static Stop> {
    unsafe { ((*user).stop as *const Stop).as_ref() }
}

/// The timer interrupted the program, with its registers at `r`.
pub fn enter(r: &Registers) {
    if let Some(s) = mine(kthread::current_user()) {
        s.frame.store(r as *const Registers as u64, Ordering::SeqCst);
    }
}

/// ... and is done.
pub fn leave(r: &mut Registers) {
    let Some(s) = mine(kthread::current_user()) else { return };
    match s.leave(r as *const Registers as u64) {
        Ok(None) => {}
        Ok(Some(new)) => *r = *new,
        Err(()) => crate::exec::loader::kill_if_requested(),
    }
}

/// The program makes a system call.
pub fn enter_call(user: *mut UserCtx, f: &CallFrame) {
    if let Some(s) = mine(user) {
        s.frame.store(f as *const CallFrame as u64 | CALL, Ordering::SeqCst);
    }
}

/// ... which has its answer. With new registers it doesn't return: a call's
/// way back keeps only some of them.
pub fn leave_call(user: *mut UserCtx, f: &mut CallFrame, answer: u64) {
    let Some(s) = mine(user) else { return };
    f.rax = answer;
    match s.leave(f as *const CallFrame as u64 | CALL) {
        Ok(None) => {}
        Ok(Some(mut new)) => {
            // The answer still goes where answers go.
            new.trap.rax = answer;
            // On the stack: nothing is dropped after this. (Moved out in a
            // block of its own: the box they were in is freed at its end,
            // not by the move.)
            let new = {
                let boxed = new;
                *boxed
            };
            unsafe { resume(&new) }
        }
        Err(()) => crate::exec::loader::kill_if_requested(),
    }
}

/// The running thread's system call ends with exception `code`: its registers,
/// once it leaves, are those that go to the program's handlers.
pub fn raise(user: *mut UserCtx, f: &mut CallFrame, code: u32) {
    let Some(s) = mine(user) else { return };
    f.rax = code as u64;
    let mut r = Registers::of_call(f);
    if crate::nt::exception::send(&mut r, code) {
        *s.next.lock() = Some(Box::new(r));
        s.changed.store(true, Ordering::SeqCst);
    }
}

/// Enter the program with these registers from within a system call.
#[unsafe(naked)]
unsafe extern "C" fn resume(_r: &Registers) -> ! {
    core::arch::naked_asm!(
        "mov rsp, rdi",
        "fxrstor [rsp]",
        "add rsp, 512",
        "pop r15", "pop r14", "pop r13", "pop r12", "pop r11", "pop r10", "pop r9", "pop r8",
        "pop rdi", "pop rsi", "pop rbp", "pop rbx", "pop rdx", "pop rcx", "pop rax",
        "add rsp, 16", // vector, error code
        "swapgs",      // as on a call's usual way back
        "iretq",
    )
}

/// A thread about to enter the program for the first time: the registers to do
/// it with, once nothing holds it. None: it's to end instead.
pub fn begin(t: &ThreadObj) -> Option<Box<Registers>> {
    let new = t.stop.leave(STARTING).ok()?;
    Some(new.unwrap_or_else(|| Box::new(Registers::starting(t))))
}

/// The running thread has left the program for good (or is being made to).
pub fn gone(user: *mut UserCtx) {
    if let Some(s) = mine(user) {
        let next = s.next.lock();
        s.frame.store(GONE, Ordering::SeqCst);
        drop(next);
        futex::wake(s.frame_key(), u32::MAX);
    }
}

// -----| registers |-----

/// Flags a program may set: those POPF gives it, and RF.
const FLAGS: u64 = 0x21_0DD5;
/// Always on: bit 1, and interrupts.
const FLAGS_ON: u64 = 0x202;

impl Registers {
    fn blank() -> Registers {
        let mut fx = [0; 512];
        fx[..2].copy_from_slice(&0x27Fu16.to_le_bytes());
        fx[24..28].copy_from_slice(&0x1F80u32.to_le_bytes());
        let sel = crate::arch::gdt::get_selectors();
        let trap = Trap { rflags: FLAGS_ON, cs: sel.user_code_selector.0 as u64, ss: sel.user_data_selector.0 as u64, ..Trap::default() };
        Registers { fx, trap }
    }

    pub fn starting(t: &ThreadObj) -> Registers {
        Registers::at(t.start.rip, t.start.rsp, [t.start.rcx, t.start.rdx, t.start.r8])
    }

    pub fn at(rip: u64, rsp: u64, args: [u64; 3]) -> Registers {
        let mut r = Registers::blank();
        (r.trap.rip, r.trap.rsp, r.trap.rcx, r.trap.rdx, r.trap.r8) = (rip, rsp, args[0], args[1], args[2]);
        r
    }

    fn of_call(f: &CallFrame) -> Registers {
        let mut r = Registers::blank();
        for (i, x) in f.xmm.iter().enumerate() {
            r.fx[160 + (6 + i) * 16..][..16].copy_from_slice(x);
        }
        r.fx[..2].copy_from_slice(&(f.fcw as u16).to_le_bytes());
        r.fx[24..28].copy_from_slice(&(f.mxcsr as u32).to_le_bytes());
        // SYSCALL itself put these two in RCX and R11.
        r.trap = Trap {
            r15: f.r15, r14: f.r14, r13: f.r13, r12: f.r12, r11: f.rflags, r10: f.r10, r9: f.r9, r8: f.r8,
            rdi: f.rdi, rsi: f.rsi, rbp: f.rbp, rbx: f.rbx, rdx: f.rdx, rcx: f.rip, rax: f.rax,
            rip: f.rip, rflags: f.rflags, rsp: f.rsp, ..r.trap
        };
        r
    }

    /// In CONTEXT's order, from its offset 0x78.
    fn general(&mut self) -> [&mut u64; 16] {
        let t = &mut self.trap;
        [&mut t.rax, &mut t.rcx, &mut t.rdx, &mut t.rbx, &mut t.rsp, &mut t.rbp, &mut t.rsi, &mut t.rdi,
         &mut t.r8, &mut t.r9, &mut t.r10, &mut t.r11, &mut t.r12, &mut t.r13, &mut t.r14, &mut t.r15]
    }
}

/// `f` on the registers `t` goes on with, held still for it, and whether it's
/// in a system call. If `f` says so, they're its registers from then on.
fn with_registers(t: &ThreadObj, f: impl FnOnce(&mut Registers, bool) -> Result<bool, NtStatus>) -> Result<(), NtStatus> {
    let s = &t.stop;
    let own = unsafe { (*kthread::current_user()).tid } == t.tid;
    if !own {
        s.hold()?;
    }
    // Held, it doesn't go on. But one that was in a system call may be done
    // with it meanwhile, and is RUNNING for a moment on its way to where it
    // waits (`leave`): then wait for that too.
    let still = || loop {
        if !own {
            s.stopped()?;
        }
        let next = s.next.lock();
        match s.frame.load(Ordering::SeqCst) {
            RUNNING if !own => drop(next),
            frame => return Ok((next, frame)),
        }
    };
    let r = still().and_then(|(mut next, frame)| {
        let mut now = match (&*next, frame) {
            (_, GONE | RUNNING) => return Err(THREAD_IS_TERMINATING),
            (Some(n), _) => (**n).clone(),
            (None, STARTING) => Registers::starting(t),
            (None, at) if at & CALL != 0 => Registers::of_call(unsafe { &*((at & !CALL) as *const CallFrame) }),
            (None, at) => unsafe { &*(at as *const Registers) }.clone(),
        };
        if f(&mut now, frame & CALL != 0)? {
            *next = Some(Box::new(now));
            s.changed.store(true, Ordering::SeqCst);
        }
        Ok(())
    });
    if !own {
        s.let_go();
    }
    r
}

// -----| the system calls |-----

fn thread(proc: &Arc<Process>, h: u64) -> Result<Arc<ThreadObj>, NtStatus> {
    match object_or_self(proc, h) {
        Some(KernelObjectRef::Thread(t)) if t.done.load(Ordering::Acquire) => Err(THREAD_IS_TERMINATING),
        Some(KernelObjectRef::Thread(t)) => Ok(t),
        Some(_) => Err(status::OBJECT_TYPE_MISMATCH),
        None => Err(status::INVALID_HANDLE),
    }
}

fn answer(r: Result<(), NtStatus>) -> NtStatus {
    r.err().unwrap_or(status::SUCCESS)
}

/// NtSuspendThread(thread, previous count*). When it returns, the thread has
/// run its last instruction of the program (but for the caller itself, which
/// stops as this returns).
pub fn suspend_thread(proc: &Arc<Process>, h: u64, previous: u64) -> NtStatus {
    answer(thread(proc, h).and_then(|t| {
        let was = t.stop.hold()?;
        if let Err(e) = t.stop.stopped() {
            t.stop.let_go();
            return Err(e);
        }
        if out_ok(previous, 4) {
            unsafe { core::ptr::write_unaligned(previous as *mut u32, was) };
        }
        Ok(())
    }))
}

fn process(proc: &Arc<Process>, h: u64) -> Result<Arc<Process>, NtStatus> {
    match object_or_self(proc, h) {
        Some(KernelObjectRef::Process(p)) => Ok(p),
        Some(_) => Err(status::OBJECT_TYPE_MISMATCH),
        None => Err(status::INVALID_HANDLE),
    }
}

/// NtSuspendProcess(process): all its threads. One whose count is full stays
/// as it is; if any other can't be stopped, none is.
pub fn suspend_process(proc: &Arc<Process>, h: u64) -> NtStatus {
    answer(process(proc, h).and_then(|p| {
        if p.dying.load(Ordering::Acquire) {
            return Err(status::PROCESS_IS_TERMINATING);
        }
        let threads: alloc::vec::Vec<_> = p.threads.lock().iter().filter(|t| !t.done.load(Ordering::Acquire)).cloned().collect();
        let held: alloc::vec::Vec<_> = threads.into_iter().filter(|t| t.stop.hold().is_ok()).collect();
        for t in &held {
            match t.stop.stopped() {
                // Ended meanwhile: as stopped as can be.
                Ok(()) | Err(THREAD_IS_TERMINATING) => {}
                Err(e) => {
                    held.iter().for_each(|t| { t.stop.let_go(); });
                    return Err(e);
                }
            }
        }
        Ok(())
    }))
}

/// NtResumeProcess(process).
pub fn resume_process(proc: &Arc<Process>, h: u64) -> NtStatus {
    answer(process(proc, h).map(|p| {
        let threads = p.threads.lock().clone();
        threads.iter().for_each(|t| { crate::nt::process::resume(t); });
    }))
}

const CONTEXT_SIZE: usize = 0x4D0;
const AMD64: u32 = 0x10_0000;
const CONTROL: u32 = 1;
const INTEGER: u32 = 2;
const SEGMENTS: u32 = 4;
const FLOATING_POINT: u32 = 8;
const DEBUG_REGISTERS: u32 = 0x10;
const EXCEPTION_REQUEST: u32 = 0x4000_0000;
const EXCEPTION_REPORTING: u32 = 0x8000_0000;
const SERVICE_ACTIVE: u32 = 0x1000_0000;

/// The parts a CONTEXT's flags ask for. AVX's upper halves (CONTEXT_XSTATE)
/// aren't given: asking fails.
/// `filled`: the CONTEXT is to be written to.
fn parts(context: u64, filled: bool) -> Result<u32, NtStatus> {
    if !(if filled { out_ok(context, CONTEXT_SIZE) } else { ptr_ok(context, CONTEXT_SIZE) }) {
        return Err(status::ACCESS_VIOLATION);
    }
    let flags = unsafe { core::ptr::read_unaligned((context + 0x30) as *const u32) };
    match flags & 0xFF {
        _ if flags & AMD64 == 0 => Err(status::INVALID_PARAMETER),
        p if p & !(CONTROL | INTEGER | SEGMENTS | FLOATING_POINT | DEBUG_REGISTERS) != 0 => Err(status::NOT_SUPPORTED),
        _ => Ok(flags),
    }
}

/// Another program's registers may hold what it keeps secret (sec.secret).
fn no_secrets(proc: &Process, t: &ThreadObj, what: &str) -> Result<(), NtStatus> {
    let owner = if t.pid == proc.pid { None } else { crate::sched::process::PROCESSOR.lock().find(t.pid) };
    match owner {
        Some(p) if p.vad.lock().has_secret() => {
            crate::nt::process::secret_refused(proc, &p, what);
            Err(status::ACCESS_DENIED)
        }
        _ => Ok(()),
    }
}

/// NtGetContextThread(thread, context*).
pub fn get_context(proc: &Arc<Process>, h: u64, context: u64) -> NtStatus {
    answer(thread(proc, h).and_then(|t| {
        let flags = parts(context, true)?;
        no_secrets(proc, &t, "read a thread's registers beside")?;
        let mut got = None;
        with_registers(&t, |r, call| {
            got = Some((r.clone(), call));
            Ok(false)
        })?;
        let Some((mut r, call)) = got else { return Err(status::INVALID_PARAMETER) };
        let w64 = |off: u64, v: u64| unsafe { core::ptr::write_unaligned((context + off) as *mut u64, v) };
        let w32 = |off: u64, v: u32| unsafe { core::ptr::write_unaligned((context + off) as *mut u32, v) };
        let w16 = |off: u64, v: u16| unsafe { core::ptr::write_unaligned((context + off) as *mut u16, v) };
        let (cs, ss, rip, rflags) = (r.trap.cs as u16, r.trap.ss as u16, r.trap.rip, r.trap.rflags);
        for (i, v) in r.general().into_iter().enumerate() {
            // RSP is CONTROL's.
            if flags & (if i == 4 { CONTROL } else { INTEGER }) != 0 {
                w64(0x78 + 8 * i as u64, *v);
            }
        }
        if flags & CONTROL != 0 {
            w16(0x38, cs);
            w16(0x42, ss);
            w32(0x44, rflags as u32);
            w64(0xF8, rip);
        }
        if flags & SEGMENTS != 0 {
            [0x3A, 0x3C, 0x3E, 0x40].iter().for_each(|&off| w16(off, ss));
        }
        if flags & FLOATING_POINT != 0 {
            unsafe { core::ptr::copy_nonoverlapping(r.fx.as_ptr(), (context + 0x100) as *mut u8, 512) };
            w32(0x34, u32::from_le_bytes(r.fx[24..28].try_into().unwrap()));
        }
        // No hardware breakpoints are kept, so none are set.
        if flags & DEBUG_REGISTERS != 0 {
            (0..6).for_each(|i| w64(0x48 + 8 * i, 0));
        }
        if flags & EXCEPTION_REQUEST != 0 {
            w32(0x30, flags & !0x1800_0000 | EXCEPTION_REPORTING | if call { SERVICE_ACTIVE } else { 0 });
        }
        Ok(())
    }))
}

/// NtSetContextThread(thread, context*).
pub fn set_context(proc: &Arc<Process>, h: u64, context: u64) -> NtStatus {
    answer(thread(proc, h).and_then(|t| {
        let flags = parts(context, false)?;
        no_secrets(proc, &t, "change a thread's registers beside")?;
        let c = unsafe { core::slice::from_raw_parts(context as *const u8, CONTEXT_SIZE) }.to_vec();
        let u64_at = |off: usize| u64::from_le_bytes(c[off..off + 8].try_into().unwrap());
        let u32_at = |off: usize| u32::from_le_bytes(c[off..off + 4].try_into().unwrap());
        if flags & DEBUG_REGISTERS != 0 && u64_at(0x70) & 0xFF != 0 {
            return Err(status::NOT_SUPPORTED);
        }
        // Where IRETQ or SYSRET would fault in the kernel.
        if flags & CONTROL != 0 && u64_at(0xF8) >= crate::mm::memory::USER_HALF_END {
            return Err(status::INVALID_PARAMETER);
        }
        with_registers(&t, |r, _| {
            for (i, v) in r.general().into_iter().enumerate() {
                if flags & (if i == 4 { CONTROL } else { INTEGER }) != 0 {
                    *v = u64_at(0x78 + 8 * i);
                }
            }
            if flags & CONTROL != 0 {
                r.trap.rip = u64_at(0xF8);
                r.trap.rflags = u32_at(0x44) as u64 & FLAGS | FLAGS_ON;
            }
            if flags & FLOATING_POINT != 0 {
                r.fx.copy_from_slice(&c[0x100..0x300]);
                // Bits the CPU doesn't have fault as they're loaded.
                let mxcsr = u32::from_le_bytes(r.fx[24..28].try_into().unwrap()) & 0xFFBF;
                r.fx[24..28].copy_from_slice(&mxcsr.to_le_bytes());
            }
            Ok(true)
        })
    }))
}
