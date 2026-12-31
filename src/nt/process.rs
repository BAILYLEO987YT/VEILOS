// =============================================================================
// VEILOS: Windows threads, child processes and pipes (WIN32_DESIGN.md, W6)
// =============================================================================
//
// A Windows process runs any number of threads. Each is a `ThreadObj`: a
// TEB and a user stack in the process, and a kernel thread (kthread) of its
// own, placed on the least-loaded CPU. The first starts at the loader's
// startup routine; the others at ntdll's RtlUserThreadStart(start, param,
// extra), which sets up their TLS and calls the DLLs before the start
// routine (`extra` is 0, or a crew worker's number: native/thread.rs).
//
// A process ends when its last thread stops: that thread tears it down
// (loader::on_process_exit). ExitProcess or TerminateProcess marks it
// `dying`; every thread checks that whenever it could be stopped (a timer
// tick in user mode, any wait in a syscall), so all of them stop and the
// last one out cleans up.
//
// Processes, threads and anonymous pipes are handle-table objects. Process
// and thread handles are signalled once the process has been torn down or
// the thread has stopped; waits (single, any, all) give the CPU away until
// then. CreateProcess loads the program with the loader's options (command
// line, environment, current directory, console, standard handles).

use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use nt_abi::{status, NtStatus, ProcessParams, ProcessResult, ThreadResult, CURRENT_PROCESS, CURRENT_THREAD};
use spin::Mutex;
use x86_64::structures::paging::{Mapper, Page, PageTableFlags, Size4KiB};
use x86_64::VirtAddr;

use crate::arch::interrupts::syscall_stack_arg as stack;
use crate::nt::file::{out_ok, ptr_ok};
use crate::nt::objects::{KernelObjectRef, MutexObject};
use crate::sched::process::Process;

/// Where and how a thread enters user mode.
#[derive(Clone, Copy)]
pub struct Start {
    pub rip: u64,
    pub rsp: u64,
    pub teb: u64,
    pub rcx: u64,
    pub rdx: u64,
    pub r8: u64,
}

pub struct ThreadObj {
    pub tid: u32,
    pub pid: u32,
    pub teb: u64,
    pub start: Start,
    /// Created suspended and not started yet: it has no kthread.
    pub suspended: AtomicBool,
    /// Its suspend count, and its registers while it's stopped.
    pub stop: crate::nt::suspend::Stop,
    /// The kthread running it (0 until started).
    pub kthread: AtomicU64,
    pub exit_code: Mutex<Option<u32>>,
    /// Stopped: its handles are signalled.
    pub done: AtomicBool,
    /// Once stopped: the time stamp counter cycles it ran for.
    pub cycles: AtomicU64,
    /// When it was made and when it stopped (0: it hasn't), as FILETIMEs.
    pub created: u64,
    pub exited: AtomicU64,
    pub priority: crate::nt::priority::Priority,
    /// Its TEB pages (the first thread's belong to the process).
    pub pages: Mutex<Vec<u64>>,
    /// Its stack's lowest address, to free once it stops (0: the process's).
    pub stack: AtomicU64,
    /// Its desktop and the handle it was set by, if not its process's
    /// (nt/winsta.rs).
    pub desktop: Mutex<Option<(Arc<crate::nt::winsta::Desktop>, u32)>>,
    /// What it acts by instead of its process's token (security/token.rs).
    pub token: Mutex<Option<Arc<crate::security::token::Token>>>,
}

static NEXT_TID: AtomicU32 = AtomicU32::new(1);

/// Thread ids, like Windows', are multiples of 4.
pub fn alloc_tid() -> u32 {
    NEXT_TID.fetch_add(1, Ordering::Relaxed) * 4
}

impl ThreadObj {
    pub fn new(pid: u32, tid: u32, start: Start, suspended: bool, pages: Vec<u64>) -> Self {
        ThreadObj {
            tid,
            pid,
            teb: start.teb,
            start,
            suspended: AtomicBool::new(suspended),
            stop: crate::nt::suspend::Stop::new(suspended),
            kthread: AtomicU64::new(0),
            exit_code: Mutex::new(None),
            done: AtomicBool::new(false),
            cycles: AtomicU64::new(0),
            created: crate::nt::kusd::system_time(),
            exited: AtomicU64::new(0),
            priority: crate::nt::priority::Priority::new(),
            pages: Mutex::new(pages),
            stack: AtomicU64::new(0),
            desktop: Mutex::new(None),
            token: Mutex::new(None),
        }
    }

    /// The time stamp counter cycles it has run for.
    pub fn ran(&self) -> u64 {
        // In this order: the count goes from one to the other as it stops.
        let running = crate::sched::kthread::thread_time(self.kthread.load(Ordering::Acquire));
        match self.cycles.load(Ordering::Acquire) {
            0 => running,
            total => total,
        }
    }
}

// -----| running threads |-----

/// Run `thread` (counted as live already) on the least-loaded CPU: of the
/// process's placement if it has one (native/hw.rs), else of the APs. CPUs
/// reserved for another program (perf.cores) are never chosen.
///
/// It's on that CPU's list at once. The CPU's own loop (smp.rs) used to take
/// it from a queue, but on a busy CPU that loop waits for its turn, up to
/// 30 ms, and so did the new thread before it was even there to be chosen.
pub fn start_thread(process: Arc<Process>, thread: Arc<ThreadObj>) {
    let placed = process.placed_cpus.load(Ordering::Acquire) & crate::arch::smp::usable_by(process.pid);
    if let Some(cpu) = (placed != 0).then(|| crate::arch::smp::least_loaded_in(placed)).flatten() {
        run_thread_on(cpu, process, thread);
    } else {
        // When it waits for its turn there and another CPU has nothing to do,
        // that one takes it over.
        let cpu = crate::arch::smp::least_loaded_ap().unwrap_or_else(crate::arch::smp::cpu_index);
        run_thread_on(cpu, process, thread.clone());
        crate::sched::kthread::let_move(thread.kthread.load(Ordering::Acquire));
    }
}

/// Start `thread` (counted as live already) on a new kthread on CPU `cpu`
/// (an online one), where it stays. A CPU reserved for another program
/// since it was chosen (perf.cores, smp::PLACING) isn't used: the thread
/// goes to the least busy CPU that isn't.
pub fn run_thread_on(cpu: usize, process: Arc<Process>, thread: Arc<ThreadObj>) {
    let (pid, cr3) = (process.pid, process.cr3);
    let placing = crate::arch::smp::PLACING.lock();
    let cpu = crate::arch::smp::unreserved_or(cpu, pid);
    crate::arch::smp::USER_THREADS[cpu].fetch_add(1, Ordering::AcqRel);
    let (t, owner) = (thread.clone(), process.clone());
    let id = crate::sched::kthread::spawn_user_on(cpu, "user-thread", cr3, pid, move || {
        unsafe {
            let user = crate::sched::kthread::current_user();
            (*user).dying = &process.dying as *const AtomicBool as usize;
            (*user).tid = t.tid;
            (*user).stop = &t.stop as *const crate::nt::suspend::Stop as usize;
        }
        // Suspended before it began, it waits here.
        let registers = if process.dying.load(Ordering::Acquire) { None } else { crate::nt::suspend::begin(&t) };
        if let Some(registers) = registers {
            unsafe { crate::exec::loader::launch_with_registers(&registers, t.start.teb) };
            // Back here by the long jump out of ring 3 (thread or process
            // exit, a fault, a kill), with interrupts still off.
            x86_64::instructions::interrupts::enable();
        }
        thread_stopped(&process, &t);
        let cpu = crate::arch::smp::cpu_index();
        crate::arch::smp::USER_THREADS[cpu].fetch_sub(1, Ordering::AcqRel);
    });
    drop(placing);
    thread.kthread.store(id, Ordering::Release);
    crate::nt::priority::apply(&owner, &thread);
}

/// What a wait for `thread` to stop sleeps on (sched/futex.rs).
pub fn done_key(thread: &ThreadObj) -> crate::sched::futex::Key {
    crate::sched::futex::Key { space: 0, addr: &thread.done as *const AtomicBool as u64 }
}

/// A thread has left user mode for good. The last one out ends the process.
fn thread_stopped(process: &Arc<Process>, thread: &Arc<ThreadObj>) {
    crate::exec::loader::release_leaked_locks();
    let code = {
        let mut c = thread.exit_code.lock();
        *c.get_or_insert_with(|| process.exit_code.lock().map_or(0, |c| c as u32))
    };
    thread.cycles.store(crate::sched::kthread::thread_time(crate::sched::kthread::current_id()), Ordering::Release);
    thread.exited.store(crate::nt::kusd::system_time(), Ordering::Release);
    crate::nt::user::thread_exited(thread.tid);
    crate::sys::awake::thread_exited(thread.tid);
    process.io.thread_stopped(thread.tid);
    *thread.desktop.lock() = None;
    *thread.token.lock() = None;
    let last = process.live_threads.fetch_sub(1, Ordering::AcqRel) == 1;
    if last {
        if process.is_alive() {
            crate::serial_println!("[NT] pid {}: last thread {} exited with {}", process.pid, thread.tid, code as i32);
            process.terminate(code as i32);
        }
        process.dying.store(true, Ordering::Release);
        thread.done.store(true, Ordering::Release);
        // Every thread's own pages, then the process.
        let threads: Vec<Arc<ThreadObj>> = process.threads.lock().clone();
        for t in &threads {
            free_pages(&mut t.pages.lock());
            t.done.store(true, Ordering::Release);
            crate::sched::futex::wake(done_key(t), u32::MAX);
        }
        crate::exec::loader::on_process_exit(process);
        process.ended.store(true, Ordering::Release);
        crate::sched::futex::wake(crate::nt::io::key_of(&process.ended), u32::MAX);
        crate::nt::job::process_ended(process);
    } else {
        // Its stack and TEB, while the process's other threads run on: they
        // may have those pages in their TLBs, so they forget them before the
        // frames are freed.
        free_pages(&mut thread.pages.lock());
        let stack = thread.stack.swap(0, Ordering::AcqRel);
        if stack != 0 {
            let mut vad = process.vad.lock();
            let _ = vad.virtual_free(stack, 0, crate::nt::memory::MEM_RELEASE);
            vad.forget(thread.teb);
        }
        thread.done.store(true, Ordering::Release);
        crate::nt::sent::thread_exited(thread.tid);
        crate::sched::futex::wake(done_key(thread), u32::MAX);
        crate::exec::loader::invalidate_exec_context();
        crate::serial_println!("[NT] pid {}: thread {} exited with {}", process.pid, thread.tid, code as i32);
    }
}

/// Unmap and free pages of the current address space, once every CPU has
/// forgotten them.
fn free_pages(pages: &mut Vec<u64>) {
    if pages.is_empty() {
        return;
    }
    let mut mapper = unsafe { crate::mm::memory::get_mapper() };
    let frames: Vec<_> = pages
        .drain(..)
        .filter_map(|addr| {
            let page = Page::<Size4KiB>::containing_address(VirtAddr::new(addr));
            mapper.unmap(page).ok().map(|(frame, flush)| {
                flush.ignore(); // all at once below
                frame
            })
        })
        .collect();
    if crate::mm::address_space::flush_everywhere(crate::mm::address_space::active()) {
        frames.into_iter().for_each(crate::mm::memory::deallocate_frame);
    }
}

/// End process `p` (another, or this one) with `code`: all its threads
/// stop at their next chance.
pub fn kill_process(p: &Process, code: i32) {
    if p.is_alive() {
        p.terminate(code);
    }
    p.dying.store(true, Ordering::Release);
    crate::sched::kthread::kill_pid(p.pid);
    // Created suspended and never run: its first thread starts, finds this
    // and ends the process.
    let first = p.threads.lock().first().cloned();
    if let Some(t) = first.filter(|t| p.live_threads.load(Ordering::Acquire) == 0 && t.suspended.swap(false, Ordering::AcqRel)) {
        let process = crate::sched::process::PROCESSOR.lock().find(p.pid);
        if let Some(process) = process {
            process.live_threads.fetch_add(1, Ordering::AcqRel);
            start_thread(process, t);
        }
    }
}

/// The running thread's ThreadObj.
pub fn current_thread(proc: &Process) -> Option<Arc<ThreadObj>> {
    let tid = unsafe { (*crate::sched::kthread::current_user()).tid };
    proc.threads.lock().iter().find(|t| t.tid == tid).cloned()
}

// -----| thread services |-----

/// User stacks of threads after the first: 1 MiB each, in their own range.
const THREAD_STACK: u64 = 0x10_0000;
static NEXT_STACK: AtomicU64 = AtomicU64::new(0x6000_0000_0000);

/// Map `pages` fresh zeroed user pages at `base` in the current address space.
fn map_user(base: u64, pages: u64, exec: bool, out: &mut Vec<u64>) -> Result<(), NtStatus> {
    let mut mapper = unsafe { crate::mm::memory::get_mapper() };
    let mut fa = crate::mm::memory::GlobalFrameAllocator;
    let mut flags = PageTableFlags::PRESENT | PageTableFlags::WRITABLE | PageTableFlags::USER_ACCESSIBLE;
    if !exec {
        flags |= PageTableFlags::NO_EXECUTE;
    }
    for i in 0..pages {
        let page = Page::containing_address(VirtAddr::new(base + i * 0x1000));
        let frame = crate::mm::memory::allocate_frame().ok_or(status::NO_MEMORY)?;
        crate::mm::memory::map_page(page, frame, flags, &mut mapper, &mut fa);
        out.push(page.start_address().as_u64());
        unsafe { core::ptr::write_bytes((base + i * 0x1000) as *mut u8, 0, 4096) };
    }
    Ok(())
}

/// VEIL_CREATE_THREAD(start, parameter, flags, result*).
pub fn create_thread(proc: &Arc<Process>, start: u64, param: u64, flags: u64, result: u64) -> NtStatus {
    if !out_ok(result, core::mem::size_of::<ThreadResult>()) {
        return status::ACCESS_VIOLATION;
    }
    match spawn_thread(proc, start, param, flags) {
        Ok(t) => {
            let h = proc.handles.lock().allocate_ref(KernelObjectRef::Thread(t.clone()), 0x001F_FFFF, 0);
            unsafe { (result as *mut ThreadResult).write_unaligned(ThreadResult { handle: h as u64, tid: t.tid as u64 }) };
            status::SUCCESS
        }
        Err(s) => s,
    }
}

/// A new thread in `proc` at `start(param)`, through the process's thread
/// entry; running unless `flags` says CREATE_SUSPENDED. The kernel starts
/// threads this way itself too (console control events).
pub fn spawn_thread(proc: &Arc<Process>, start: u64, param: u64, flags: u64) -> Result<Arc<ThreadObj>, NtStatus> {
    let entry = proc.thread_entry.load(Ordering::Acquire);
    if entry == 0 {
        return Err(status::PROCEDURE_NOT_FOUND);
    }
    // Stack: its size in pages in the upper half of `flags`, at least the
    // default.
    let suspended = flags as u32 & 4 != 0; // CREATE_SUSPENDED
    let t = new_thread(proc, entry, [start, param, 0], (flags >> 32) * 0x1000, false, suspended)?;
    proc.threads.lock().push(t.clone());
    if !suspended {
        proc.live_threads.fetch_add(1, Ordering::AcqRel);
        start_thread(proc.clone(), t.clone());
    }
    Ok(t)
}

/// A thread of `proc`, not started yet nor listed in `proc.threads`: a
/// stack of at least `stack_size` bytes (at least the default) and a TEB,
/// entering user mode at `rip` with `args` in RCX, RDX and R8. With `tls`,
/// it also gets its own TLS blocks, copied from each module's template as
/// the loader made the first thread's (native threads: nothing in user mode
/// does it for them, as ntdll does for a Windows program's).
pub fn new_thread(proc: &Arc<Process>, rip: u64, args: [u64; 3], stack_size: u64, tls: bool, suspended: bool) -> Result<Arc<ThreadObj>, NtStatus> {
    let tid = alloc_tid();
    let mut pages = Vec::new();

    // Zero pages as they're touched; a gap below catches overflow.
    let stack_size = stack_size.max(THREAD_STACK).next_multiple_of(0x1_0000);
    let low = {
        let mut vad = proc.vad.lock();
        // (With a gap above, below whatever comes next.)
        vad.is_low().then(|| vad.reserve_view((stack_size + 0x1_0000) as usize))
    };
    let stack_base = match low {
        Some(at) => at.ok_or(status::NO_MEMORY)?,
        None => NEXT_STACK.fetch_add(stack_size + THREAD_STACK, Ordering::Relaxed),
    };
    let stack_top = stack_base + stack_size;
    // As if called: a null return address and home space.
    let rsp = stack_top - 40;

    // TLS: the pointer array, then each module's block (64-byte aligned),
    // after the TEB's two pages.
    let templates = if tls { proc.linker.lock().as_ref().map(|l| l.tls_templates()).unwrap_or_default() } else { Vec::new() };
    let array_bytes = nt_abi::layout::TLS_ARRAY_SLOTS as u64 * 8;
    let mut tls_bytes = if templates.is_empty() { 0 } else { array_bytes };
    let mut blocks = Vec::new();
    for &(index, start, end, zero) in &templates {
        if index as usize >= nt_abi::layout::TLS_ARRAY_SLOTS {
            continue;
        }
        let len = end.saturating_sub(start) + zero;
        blocks.push((index, start, end.saturating_sub(start), tls_bytes));
        tls_bytes = (tls_bytes + len).next_multiple_of(64);
    }
    let tls_pages = tls_bytes.div_ceil(0x1000);
    let teb = crate::exec::loader::alloc_teb_range(2 + tls_pages);
    let peb = proc.nt_env.lock().peb_base;

    // All of this goes into `proc`'s address space, which needn't be the
    // active one: the kernel starts threads from the terminal (Ctrl+C), and
    // GenerateConsoleCtrlEvent starts them in other processes.
    let mapped = proc.in_memory(|| {
        if !proc.vad.lock().record_stack(stack_base, stack_size as usize) {
            return Err(status::NO_MEMORY);
        }
        // TEB: like the first thread's (loader.rs), sharing its PEB.
        map_user(teb, 2 + tls_pages, false, &mut pages)?;
        unsafe {
            use nt_abi::layout::*;
            let w = |o: usize, v: u64| core::ptr::write_unaligned((teb as usize + o) as *mut u64, v);
            w(0x00, u64::MAX);
            w(0x08, stack_top);
            w(0x10, stack_base);
            w(0x1478, stack_base);
            w(0x30, teb);
            w(TEB_PROCESS_ID, proc.pid as u64);
            w(TEB_THREAD_ID, tid as u64);
            w(TEB_PEB, peb);
            if tls_pages > 0 {
                let area = teb + 0x2000;
                for &(index, start, len, at) in &blocks {
                    // The template is the module's own (relocated) data.
                    if len > 0 {
                        core::ptr::copy_nonoverlapping(start as *const u8, (area + at) as *mut u8, len as usize);
                    }
                    core::ptr::write_unaligned((area + index as u64 * 8) as *mut u64, area + at);
                }
                w(0x58, area); // TEB.ThreadLocalStoragePointer
            }
        }
        Ok(())
    });
    if let Err(s) = mapped.unwrap_or(Err(status::PROCESS_IS_TERMINATING)) {
        proc.in_memory(|| {
            free_pages(&mut pages);
            let _ = proc.vad.lock().virtual_free(stack_base, 0, crate::nt::memory::MEM_RELEASE);
        });
        return Err(s);
    }
    proc.vad.lock().record_image(teb, ((2 + tls_pages) * 0x1000) as usize);
    let start = Start { rip, rsp, teb, rcx: args[0], rdx: args[1], r8: args[2] };
    let t = Arc::new(ThreadObj::new(proc.pid, tid, start, suspended, pages));
    t.stack.store(stack_base, Ordering::Release);
    Ok(t)
}

/// NtTerminateThread(handle, code).
pub fn terminate_thread(proc: &Arc<Process>, handle: u64, code: u64) -> NtStatus {
    let target = if handle == CURRENT_THREAD || handle == 0 {
        current_thread(proc)
    } else {
        match object(proc, handle) {
            Some(KernelObjectRef::Thread(t)) => Some(t),
            Some(_) => return status::OBJECT_TYPE_MISMATCH,
            None => return status::INVALID_HANDLE,
        }
    };
    let Some(t) = target else { return status::INVALID_HANDLE };
    {
        let mut c = t.exit_code.lock();
        if c.is_none() {
            *c = Some(code as u32);
        }
    }
    let mine = unsafe { (*crate::sched::kthread::current_user()).tid } == t.tid;
    if mine {
        drop(t); // the jump runs no Drop
        unsafe { crate::exec::loader::return_from_usermode() }
    }
    if t.suspended.swap(false, Ordering::AcqRel) {
        // Never started: nothing runs, it's simply over.
        t.stop.let_go();
        t.done.store(true, Ordering::Release);
        return status::SUCCESS;
    }
    crate::sched::kthread::kill_thread(t.kthread.load(Ordering::Acquire));
    status::SUCCESS
}

/// NtResumeThread(handle, previous_count*).
pub fn resume_thread(proc: &Arc<Process>, handle: u64, prev: u64) -> NtStatus {
    let Some(KernelObjectRef::Thread(t)) = object_or_self(proc, handle) else { return status::INVALID_HANDLE };
    let was = resume(&t);
    if out_ok(prev, 4) {
        unsafe { (prev as *mut u32).write_unaligned(was) };
    }
    status::SUCCESS
}

/// One suspension less: the last lets the thread run, or start, if it was
/// created suspended. How many there were.
pub fn resume(t: &Arc<ThreadObj>) -> u32 {
    let was = t.stop.let_go();
    if was == 1 && t.suspended.swap(false, Ordering::AcqRel) {
        // (It may belong to a child process created suspended.)
        if let Some(owner) = crate::sched::process::PROCESSOR.lock().find(t.pid) {
            owner.live_threads.fetch_add(1, Ordering::AcqRel);
            start_thread(owner, t.clone());
        }
    }
    was
}

// -----| objects, waits and queries |-----

pub fn object(proc: &Process, handle: u64) -> Option<KernelObjectRef> {
    let h = u32::try_from(handle).ok()?;
    proc.handles.lock().get_ref(h).cloned()
}

/// A handle, or one of the pseudo handles for this process and thread.
pub fn object_or_self(proc: &Arc<Process>, handle: u64) -> Option<KernelObjectRef> {
    match handle {
        CURRENT_PROCESS => Some(KernelObjectRef::Process(proc.clone())),
        CURRENT_THREAD => current_thread(proc).map(KernelObjectRef::Thread),
        h => object(proc, h),
    }
}

/// What a call answers when its thread is asked to stop while it waits
/// (STATUS_THREAD_IS_TERMINATING). The program never sees it: the thread
/// ends as the call returns (interrupts::syscall_dispatch). A wait returns
/// this rather than ending the thread itself (loader::kill_if_requested),
/// which leaves the kernel stack by a long jump and runs no Drop: the pipe
/// end, socket or event waited on stayed open for the rest of the boot, and
/// whoever was at its other end never heard that it closed.
pub const STOPPED: NtStatus = 0xC000_004Bu32 as NtStatus;

/// Is `obj` signalled? (Only a look: `take` is what ends a wait.)
fn signalled(obj: &KernelObjectRef) -> bool {
    match obj {
        KernelObjectRef::Event(ev) => ev.is_signaled(),
        KernelObjectRef::Semaphore(s) => s.current_count() > 0,
        KernelObjectRef::Mutex(m) => !m.is_locked() || m.owner() == MutexObject::current_owner(),
        KernelObjectRef::Timer(t) => t.check(),
        KernelObjectRef::Process(p) => p.ended.load(Ordering::Acquire),
        KernelObjectRef::Thread(t) => t.done.load(Ordering::Acquire),
        // A console's input handle: signalled while input is waiting.
        KernelObjectRef::Console(c) => c.input_count() > 0,
        // A file: once its last request has ended.
        KernelObjectRef::Pipe(p) => p.file.signaled.load(Ordering::Acquire),
        KernelObjectRef::File(f) => f.io.signaled.load(Ordering::Acquire),
        KernelObjectRef::Socket(s) => s.io.signaled.load(Ordering::Acquire),
        KernelObjectRef::Port(p) => p.0.has_packets(),
        // (Only a time limit would signal it.)
        KernelObjectRef::Job(_) => false,
        _ => true,
    }
}

/// Take `obj` for a wait, if it's signalled: an auto-reset event or a
/// synchronization timer is reset, a semaphore counts down, a mutex is owned.
/// Returns what `give_back` needs.
fn take(obj: &KernelObjectRef) -> Option<u32> {
    match obj {
        KernelObjectRef::Event(ev) => ev.take(),
        KernelObjectRef::Semaphore(s) => s.try_acquire().then_some(0),
        KernelObjectRef::Mutex(m) => m.try_acquire(MutexObject::current_owner()).then_some(0),
        KernelObjectRef::Timer(t) => t.take(),
        // The others stay as they are.
        _ => signalled(obj).then_some(0),
    }
}

/// Undo a `take` that returned `taken`, and wake those waiting for `obj`.
fn give_back(obj: &KernelObjectRef, taken: u32) {
    match obj {
        KernelObjectRef::Event(ev) => ev.give_back(taken),
        KernelObjectRef::Semaphore(s) => s.give_back(),
        KernelObjectRef::Mutex(m) => {
            let _ = m.release(MutexObject::current_owner());
        }
        KernelObjectRef::Timer(t) => t.give_back(taken),
        _ => {}
    }
}

/// Take every one of `objs` (at most 64), or none: another CPU can take one
/// after it was seen signalled, and those taken before it are given back.
fn take_all(objs: &[KernelObjectRef]) -> bool {
    if !objs.iter().all(signalled) {
        return false;
    }
    let mut taken = [0; 64];
    for (i, obj) in objs.iter().enumerate() {
        match take(obj) {
            Some(t) => taken[i] = t,
            None => {
                for (obj, &t) in objs[..i].iter().zip(&taken) {
                    give_back(obj, t);
                }
                return false;
            }
        }
    }
    true
}

/// What a wait for `obj` sleeps on: woken when it's signalled. None: it has
/// to be looked at now and then (a console's input).
fn wait_key(obj: &KernelObjectRef) -> Option<crate::sched::futex::Key> {
    use crate::nt::io::key_of;
    Some(match obj {
        KernelObjectRef::Event(e) => e.key(),
        KernelObjectRef::Semaphore(s) => s.key(),
        KernelObjectRef::Mutex(m) => m.key(),
        KernelObjectRef::Process(p) => key_of(&p.ended),
        KernelObjectRef::Thread(t) => done_key(t),
        KernelObjectRef::Pipe(p) => key_of(&p.file.signaled),
        KernelObjectRef::File(f) => key_of(&f.io.signaled),
        KernelObjectRef::Socket(s) => key_of(&s.io.signaled),
        KernelObjectRef::Port(p) => p.0.key(),
        KernelObjectRef::Timer(t) => key_of(&t.due),
        _ => return None,
    })
}

/// When `obj` will be signalled by itself (in TICKS), if that's known.
fn due(obj: &KernelObjectRef) -> Option<u64> {
    match obj {
        KernelObjectRef::Timer(t) => Some(t.due.load(Ordering::Acquire)).filter(|&d| d != 0),
        _ => None,
    }
}

/// Wait for one (`all` false) or all of `objs`. Returns the index of the
/// signalled object (any), 0 (all), or STATUS_TIMEOUT.
pub fn wait(objs: Vec<KernelObjectRef>, all: bool, until: Option<u64>) -> NtStatus {
    wait_with(objs, all, until, &[], || (None, None))
}

/// `wait`, or for something else: what `other` answers with, looked at
/// again when one of `other_keys` is woken, and at the time it names.
fn wait_with(mut objs: Vec<KernelObjectRef>, all: bool, until: Option<u64>, other_keys: &[crate::sched::futex::Key], other: impl Fn() -> (Option<NtStatus>, Option<u64>)) -> NtStatus {
    if all {
        // Every wait takes them in the same order, so that of several that
        // want the same ones, one gets them all.
        objs.sort_by_key(|o| wait_key(o).map(|k| k.addr));
        // Named twice, one could never be taken twice. (Windows refuses it too.)
        if objs.windows(2).any(|w| wait_key(&w[0]).is_some_and(|k| wait_key(&w[1]) == Some(k))) {
            return status::INVALID_PARAMETER;
        }
    }
    let look = |objs: &[KernelObjectRef]| {
        if objs.is_empty() {
            None
        } else if all {
            take_all(objs).then_some(status::SUCCESS)
        } else {
            objs.iter().position(|o| take(o).is_some()).map(|i| i as NtStatus)
        }
    };
    if let Some(r) = look(&objs) {
        return r;
    }
    let mut note = crate::nt::syscalls::WaitNote::new(match objs.first() {
        Some(KernelObjectRef::Event(_)) => "a wait on an event",
        Some(KernelObjectRef::Semaphore(_)) => "a wait on a semaphore",
        Some(KernelObjectRef::Mutex(_)) => "a wait on a mutex",
        Some(KernelObjectRef::Thread(_)) => "a wait on a thread",
        Some(KernelObjectRef::Process(_)) => "a wait on a process",
        _ => "a wait",
    });
    let mut keys: Vec<_> = objs.iter().filter_map(wait_key).collect();
    let polled = keys.len() < objs.len();
    keys.extend_from_slice(other_keys);
    loop {
        let (found, at) = other();
        if let Some(r) = found {
            return r;
        }
        let now = crate::arch::interrupts::TICKS.load(Ordering::Relaxed);
        if until.is_some_and(|u| now >= u) {
            return status::TIMEOUT;
        }
        // (A program idle at its message loop isn't worth a note.)
        let mut until = if polled {
            now + 1
        } else if other_keys.is_empty() {
            note.until(until)
        } else {
            until.unwrap_or(u64::MAX)
        };
        for t in objs.iter().filter_map(due).chain(at) {
            until = until.min(t.max(now + 1));
        }
        match crate::sched::futex::wait_any(&keys, || look(&objs).or_else(|| other().0), Some(until)) {
            Ok(r) => return r,
            Err(crate::sched::futex::Waited::Stopped) => {
                return STOPPED;
            }
            Err(_) if other_keys.is_empty() => note.tick(),
            Err(_) => {}
        }
    }
}

/// NtWaitForSingleObject(handle, alertable, timeout*).
pub fn wait_single(proc: &Arc<Process>, h: u64, timeout: u64) -> NtStatus {
    let Some(obj) = object_or_self(proc, h) else { return status::INVALID_HANDLE };
    wait(alloc::vec![obj], false, crate::nt::syscalls::deadline(timeout))
}

/// NtWaitForMultipleObjects(count, handles*, wait_type, alertable, timeout*).
pub fn wait_multiple(proc: &Arc<Process>, count: u64, handles: u64, kind: u64) -> NtStatus {
    let timeout = stack(4).unwrap_or(0);
    let (n, kind) = (count as u32 as usize, kind as u32);
    if n == 0 || n > 64 || !ptr_ok(handles, n * 8) {
        return status::INVALID_PARAMETER;
    }
    let mut objs = Vec::with_capacity(n);
    for i in 0..n {
        let h = unsafe { core::ptr::read_unaligned((handles as *const u64).add(i)) };
        match object_or_self(proc, h) {
            Some(o) => objs.push(o),
            None => return status::INVALID_HANDLE,
        }
    }
    wait(objs, kind == 0, crate::nt::syscalls::deadline(timeout))
}

/// VEIL_USER_WAIT(count, handles*, all, timeout_ms).
pub fn wait_or_message(proc: &Arc<Process>, count: u64, handles: u64, all: bool, timeout: u32) -> NtStatus {
    let n = count as u32 as usize;
    if n >= 64 || n > 0 && !ptr_ok(handles, n * 8) {
        return status::INVALID_PARAMETER;
    }
    let mut objs = Vec::with_capacity(n);
    for i in 0..n {
        let h = unsafe { core::ptr::read_unaligned((handles as *const u64).add(i)) };
        match object_or_self(proc, h) {
            Some(o) => objs.push(o),
            None => return status::INVALID_HANDLE,
        }
    }
    let until = (timeout != u32::MAX).then(|| crate::arch::interrupts::TICKS.load(Ordering::Relaxed) + timeout as u64);
    let tid = unsafe { (*crate::sched::kthread::current_user()).tid };
    let keys = crate::nt::user::message_keys(tid);
    let r = wait_with(objs, all, until, &keys, || {
        let (any, at) = crate::nt::user::anything(tid);
        (any.then_some(n as NtStatus), at)
    });
    crate::nt::user::awake(tid);
    r
}

/// ProcessTimes and ThreadTimes: one KERNEL_USER_TIMES at `out`.
fn put_times(out: u64, length: u32, ret_len: u64, created: u64, exited: u64, cycles: u64) -> NtStatus {
    use nt_abi::times::KernelUserTimes;
    const SIZE: usize = core::mem::size_of::<KernelUserTimes>();
    if length as usize != SIZE {
        return status::INFO_LENGTH_MISMATCH;
    }
    if !out_ok(out, SIZE) {
        return status::ACCESS_VIOLATION;
    }
    let user = (cycles as u128 * 10_000_000 / crate::arch::time::tsc_hz().max(1) as u128) as u64;
    unsafe { (out as *mut KernelUserTimes).write_unaligned(KernelUserTimes { created, exited, kernel: 0, user }) };
    if out_ok(ret_len, 4) {
        unsafe { (ret_len as *mut u32).write_unaligned(SIZE as u32) };
    }
    status::SUCCESS
}

/// NtQueryInformationProcess(handle, class, info*, length, return_length*).
pub fn query_process(proc: &Arc<Process>, h: u64, class: u64, out: u64, length: u64) -> NtStatus {
    let ret_len = stack(4).unwrap_or(0);
    let (class, length) = (class as u32, length as u32);
    let Some(KernelObjectRef::Process(p)) = object_or_self(proc, h) else { return status::INVALID_HANDLE };
    if class == nt_abi::priority::PROCESS_PRIORITY_CLASS {
        if length != 2 {
            return status::INFO_LENGTH_MISMATCH;
        }
        if !out_ok(out, 2) {
            return status::ACCESS_VIOLATION;
        }
        unsafe { (out as *mut [u8; 2]).write_unaligned([0, p.priority_class.load(Ordering::Relaxed)]) };
        if out_ok(ret_len, 4) {
            unsafe { (ret_len as *mut u32).write_unaligned(2) };
        }
        return status::SUCCESS;
    }
    if class == nt_abi::times::PROCESS_TIMES {
        return put_times(out, length, ret_len, p.created, p.exited.load(Ordering::Acquire), p.cycles());
    }
    if class == nt_abi::mitigation::CLASS {
        if length != 8 {
            return status::INFO_LENGTH_MISMATCH;
        }
        if !out_ok(out, 8) {
            return status::ACCESS_VIOLATION;
        }
        let which = unsafe { core::ptr::read_unaligned(out as *const u32) } as usize;
        return match crate::security::mitigation::query(&p, which) {
            Ok(flags) => {
                unsafe { core::ptr::write_unaligned((out + 4) as *mut u32, flags) };
                status::SUCCESS
            }
            Err(s) => s,
        };
    }
    // ProcessHandleInformation and ProcessHandleTable: its handles. (Not those
    // to registry keys, which aren't in the table: nt/registry.rs.)
    if class == 51 || class == 58 {
        let list = p.handles.lock().list();
        let mut info: Vec<u8> = Vec::new();
        if class == 58 {
            list.iter().for_each(|h| info.extend_from_slice(&h.0.to_le_bytes()));
        } else {
            info.extend_from_slice(&(list.len() as u64).to_le_bytes());
            info.extend_from_slice(&0u64.to_le_bytes());
            for (h, access, inherit) in &list {
                // The handle; how many handles and references its object has
                // (not kept); its access, its type's number (not kept),
                // attributes, 0.
                [*h as u64, 1, 1].iter().for_each(|v| info.extend_from_slice(&v.to_le_bytes()));
                [*access, 0, if *inherit { 2 } else { 0 }, 0].iter().for_each(|v| info.extend_from_slice(&v.to_le_bytes()));
            }
        }
        if out_ok(ret_len, 4) {
            unsafe { (ret_len as *mut u32).write_unaligned(info.len() as u32) };
        }
        if (length as usize) < info.len() {
            return status::INFO_LENGTH_MISMATCH;
        }
        if info.is_empty() {
            return status::SUCCESS;
        }
        return if out_ok(out, info.len()) && crate::arch::usercopy::write(out, &info) { status::SUCCESS } else { status::ACCESS_VIOLATION };
    }
    if class != 0 {
        crate::serial_println!("[NT] pid {}: NtQueryInformationProcess class {} isn't implemented yet", proc.pid, class);
        return status::INVALID_INFO_CLASS;
    }
    if length < 48 {
        return status::BUFFER_TOO_SMALL;
    }
    if !out_ok(out, 48) {
        return status::ACCESS_VIOLATION;
    }
    let exit = if p.ended.load(Ordering::Acquire) { p.exit_code.lock().unwrap_or(0) } else { status::PENDING };
    unsafe {
        let o = out as *mut u64;
        core::ptr::write_bytes(o as *mut u8, 0, 48);
        o.write_unaligned(exit as u32 as u64);
        o.add(1).write_unaligned(p.nt_env.lock().peb_base);
        o.add(2).write_unaligned(1);
        o.add(3).write_unaligned(8);
        o.add(4).write_unaligned(p.pid as u64);
        o.add(5).write_unaligned(p.parent_pid.load(Ordering::Relaxed) as u64);
    }
    if out_ok(ret_len, 4) {
        unsafe { (ret_len as *mut u32).write_unaligned(48) };
    }
    status::SUCCESS
}

/// NtReadVirtualMemory(handle, address, buffer*, size, read*): another
/// process's memory (cmd.exe reads a child's PE header this way, to know
/// whether to wait for it). A page at a time through a kernel buffer, with
/// the target's address space loaded to read; PARTIAL_COPY where it ends.
pub fn read_memory(proc: &Arc<Process>, h: u64, addr: u64, buf: u64, size: u64) -> NtStatus {
    let read_out = stack(4).unwrap_or(0);
    let Some(KernelObjectRef::Process(p)) = object_or_self(proc, h) else { return status::INVALID_HANDLE };
    if !out_ok(buf, size as usize) {
        return status::ACCESS_VIOLATION;
    }
    let mut done = 0u64;
    let mut page = alloc::vec![0u8; 0x1000];
    let mut result = status::SUCCESS;
    while done < size {
        let at = addr.wrapping_add(done);
        let n = (0x1000 - (at & 0xFFF)).min(size - done) as usize;
        // Another program's secret memory (sec.secret) isn't read, whatever
        // the reader may otherwise do (ProcTrace, Performance Mode).
        if p.pid != proc.pid && p.vad.lock().is_secret(at, n as u64) {
            secret_refused(proc, &p, "read");
            result = if done == 0 { status::ACCESS_DENIED } else { status::PARTIAL_COPY };
            break;
        }
        let ok = p.in_memory(|| {
            if !ptr_ok(at, n) {
                return false;
            }
            unsafe { core::ptr::copy_nonoverlapping(at as *const u8, page.as_mut_ptr(), n) };
            true
        });
        if ok != Some(true) {
            result = status::PARTIAL_COPY;
            break;
        }
        // Back in the caller's space (as on entry).
        unsafe { core::ptr::copy_nonoverlapping(page.as_ptr(), (buf + done) as *mut u8, n) };
        done += n as u64;
    }
    if out_ok(read_out, 8) {
        unsafe { (read_out as *mut u64).write_unaligned(done) };
    }
    result
}

/// `proc` was refused another program's secret memory (NATIVE_ABI_DESIGN.md
/// §10, sec.secret): said on the security log.
pub fn secret_refused(proc: &Process, target: &Process, what: &str) {
    let line = alloc::format!(
        "pid {} ({}) refused: {} the secret memory of pid {} ({})",
        proc.pid,
        proc.name,
        what,
        target.pid,
        target.name
    );
    crate::serial_println!("[SECURITY] {}", line);
    crate::security::access::seclog(&line);
}

/// NtQueryInformationThread(handle, class, info*, length, return_length*).
pub fn query_thread(proc: &Arc<Process>, h: u64, class: u64, out: u64, length: u64) -> NtStatus {
    let ret_len = stack(4).unwrap_or(0);
    let (class, length) = (class as u32, length as u32);
    let Some(KernelObjectRef::Thread(t)) = object_or_self(proc, h) else { return status::INVALID_HANDLE };
    if class == nt_abi::times::THREAD_TIMES {
        return put_times(out, length, ret_len, t.created, t.exited.load(Ordering::Acquire), t.ran());
    }
    if class != 0 {
        return status::INVALID_INFO_CLASS;
    }
    if length < 48 {
        return status::BUFFER_TOO_SMALL;
    }
    if !out_ok(out, 48) {
        return status::ACCESS_VIOLATION;
    }
    let exit = if t.done.load(Ordering::Acquire) { t.exit_code.lock().unwrap_or(0) as i32 } else { status::PENDING };
    unsafe {
        let o = out as *mut u64;
        core::ptr::write_bytes(o as *mut u8, 0, 48);
        o.write_unaligned(exit as u32 as u64);
        o.add(1).write_unaligned(t.teb);
        o.add(2).write_unaligned(t.pid as u64);
        o.add(3).write_unaligned(t.tid as u64);
        o.add(4).write_unaligned(1);
        (o.add(5) as *mut u32).write_unaligned(crate::sched::process::PROCESSOR.lock().find(t.pid).map_or(0, |p| crate::nt::priority::level(&p, &t)) as u32);
        (o.add(5) as *mut i32).add(1).write_unaligned(t.priority.base());
    }
    if out_ok(ret_len, 4) {
        unsafe { (ret_len as *mut u32).write_unaligned(48) };
    }
    status::SUCCESS
}

/// NtDuplicateObject(source_process, source_handle, target_process,
/// target_handle*, access, attributes, options): from this process, to
/// this process or one it has a handle to.
/// NtOpenProcess: a process by its id. One that has ended is still found while
/// this process holds a handle to it, as a parent does for its child.
pub fn open_process(proc: &Arc<Process>, out: u64, access: u32, attributes: u64, client_id: u64) -> NtStatus {
    if !out_ok(out, 8) || !ptr_ok(client_id, 16) {
        return status::ACCESS_VIOLATION;
    }
    let pid = unsafe { (client_id as *const u64).read_unaligned() } as u32;
    // The kernel's own isn't for programs (Windows' answer for its idle one).
    if pid == 0 {
        return status::INVALID_PARAMETER;
    }
    let found = if pid == proc.pid {
        Some(proc.clone())
    } else {
        // Not both locks at once: the table's is taken while tearing down.
        let held = proc.handles.lock().find_process(pid);
        held.or_else(|| crate::sched::process::PROCESSOR.lock().find(pid))
    };
    let Some(target) = found else { return status::INVALID_PARAMETER };
    // OBJECT_ATTRIBUTES.Attributes; OBJ_INHERIT.
    let inherit = ptr_ok(attributes, 48) && unsafe { ((attributes + 24) as *const u32).read_unaligned() } & 2 != 0;
    let kept = if inherit { 0 } else { crate::nt::objects::HANDLE_NO_INHERIT };
    let access = match crate::security::token::open_process(proc, &target, crate::security::token::Rights::PROCESS, access) {
        Ok(a) => a,
        Err(s) => return s,
    };
    let h = proc.handles.lock().allocate_ref(KernelObjectRef::Process(target), access, kept);
    unsafe { (out as *mut u64).write_unaligned(h as u64) };
    status::SUCCESS
}

/// NtOpenThread: a running thread by its id (and its process's, if given).
pub fn open_thread(proc: &Arc<Process>, out: u64, access: u32, attributes: u64, client_id: u64) -> NtStatus {
    const STATUS_INVALID_CID: NtStatus = 0xC000_000Bu32 as NtStatus;
    if !out_ok(out, 8) || !ptr_ok(client_id, 16) {
        return status::ACCESS_VIOLATION;
    }
    let [pid, tid] = unsafe { core::ptr::read_unaligned(client_id as *const [u64; 2]) };
    let all = crate::sched::process::PROCESSOR.lock().all();
    let found = all.iter().filter(|p| p.pid != 0 && (pid == 0 || p.pid as u64 == pid)).find_map(|p| {
        let t = p.threads.lock().iter().find(|t| t.tid as u64 == tid && !t.done.load(Ordering::Acquire)).cloned()?;
        Some((p.clone(), t))
    });
    let Some((owner, thread)) = found else { return STATUS_INVALID_CID };
    let access = match crate::security::token::open_process(proc, &owner, crate::security::token::Rights::THREAD, access) {
        Ok(a) => a,
        Err(s) => return s,
    };
    let inherit = ptr_ok(attributes, 48) && unsafe { core::ptr::read_unaligned((attributes + 24) as *const u32) } & 2 != 0;
    let kept = if inherit { 0 } else { crate::nt::objects::HANDLE_NO_INHERIT };
    let h = proc.handles.lock().allocate_ref(KernelObjectRef::Thread(thread), access, kept);
    unsafe { core::ptr::write_unaligned(out as *mut u64, h as u64) };
    status::SUCCESS
}

/// VEIL_PROCESS_INFO(op, handle, out*, size, arg): nt_abi::pinfo.
pub fn process_info(proc: &Arc<Process>, op: u64, h: u64, out: u64, size: u64) -> NtStatus {
    use nt_abi::pinfo;
    let arg = stack(4).unwrap_or(0);
    let numbers = |v: &[u64]| {
        if size < v.len() as u64 * 8 {
            return status::BUFFER_TOO_SMALL;
        }
        if !out_ok(out, v.len() * 8) {
            return status::ACCESS_VIOLATION;
        }
        for (i, &v) in v.iter().enumerate() {
            unsafe { core::ptr::write_unaligned((out as *mut u64).add(i), v) };
        }
        status::SUCCESS
    };
    let text = |s: &str| {
        let units: Vec<u16> = s.encode_utf16().chain(core::iter::once(0)).collect();
        if (size as usize) < units.len() * 2 {
            return status::BUFFER_TOO_SMALL;
        }
        if !out_ok(out, units.len() * 2) {
            return status::ACCESS_VIOLATION;
        }
        unsafe { core::ptr::copy_nonoverlapping(units.as_ptr() as *const u8, out as *mut u8, units.len() * 2) };
        status::SUCCESS
    };
    if op == pinfo::SET_FS {
        if h >= nt_abi::wow::END || !proc.vad.lock().is_low() {
            return status::INVALID_PARAMETER;
        }
        crate::sched::kthread::set_fs_base(h);
        return status::SUCCESS;
    }
    if op == pinfo::TOTALS {
        let all = crate::sched::process::PROCESSOR.lock().all();
        let all: Vec<_> = all.iter().filter(|p| p.is_alive()).collect();
        let handles: usize = all.iter().map(|p| p.handles.lock().live_count()).sum();
        let threads: usize = all.iter().map(|p| p.live_threads.load(Ordering::Acquire)).sum();
        return numbers(&[handles as u64, all.len() as u64, threads as u64]);
    }
    let target = match object_or_self(proc, h) {
        Some(KernelObjectRef::Thread(t)) if op == pinfo::THREAD_CYCLES => {
            return numbers(&[t.ran()]);
        }
        Some(KernelObjectRef::Process(p)) if op != pinfo::THREAD_CYCLES => p,
        Some(_) => return status::OBJECT_TYPE_MISMATCH,
        None => return status::INVALID_HANDLE,
    };
    match op {
        pinfo::HANDLE_COUNT => numbers(&[target.handles.lock().live_count() as u64]),
        pinfo::IS_WOW => numbers(&[target.vad.lock().is_low() as u64]),
        pinfo::PROCESS_CYCLES => numbers(&[target.cycles()]),
        pinfo::MAPPED_FILE => {
            let path = target.in_memory(|| crate::nt::demand::mapped_file(arg)).flatten();
            match path {
                Some(p) => text(&p),
                None => 0xC000_0098u32 as NtStatus, // STATUS_FILE_INVALID
            }
        }
        pinfo::IMAGE_FILE => {
            let path = target.linker.lock().as_ref().and_then(|l| l.exe_path());
            match path {
                Some(p) => text(&p),
                None => status::OBJECT_NAME_NOT_FOUND,
            }
        }
        pinfo::WORKING_SET => {
            if size % 16 != 0 || !out_ok(out, size as usize) {
                return if size % 16 != 0 { status::INVALID_PARAMETER } else { status::ACCESS_VIOLATION };
            }
            for i in 0..size as usize / 16 {
                let at = (out as usize + i * 16) as *mut u64;
                let addr = unsafe { core::ptr::read_unaligned(at) };
                let attrs = target.in_memory(|| crate::nt::demand::working_set_page(addr)).unwrap_or(0);
                unsafe { core::ptr::write_unaligned(at.add(1), attrs) };
            }
            status::SUCCESS
        }
        _ => status::INVALID_INFO_CLASS,
    }
}

pub fn duplicate(proc: &Arc<Process>, src_proc: u64, src: u64, dst_proc: u64, out: u64) -> NtStatus {
    use crate::nt::section;
    let asked = stack(4).unwrap_or(0) as u32;
    let attributes = stack(5).unwrap_or(0) as u32;
    let options = stack(6).unwrap_or(0) as u32;
    // From this process, or another this one has a handle to (a forked MSYS2
    // child takes its handles from its parent so).
    let source = if src_proc == CURRENT_PROCESS {
        proc.clone()
    } else {
        match object(proc, src_proc) {
            Some(KernelObjectRef::Process(p)) => p,
            Some(_) => return status::OBJECT_TYPE_MISMATCH,
            None => return status::INVALID_HANDLE,
        }
    };
    let Some(obj) = object_or_self(&source, src) else { return status::INVALID_HANDLE };
    let target = if dst_proc == CURRENT_PROCESS {
        proc.clone()
    } else {
        match object(proc, dst_proc) {
            Some(KernelObjectRef::Process(p)) => p,
            _ => return status::INVALID_HANDLE,
        }
    };
    // DUPLICATE_SAME_ACCESS, or the access asked for. More than the source has
    // is a new opening of the object, which a guarded section refuses.
    let had = source.handles.lock().access(src as u32).unwrap_or(0x001F_FFFF);
    let access = match &obj {
        _ if options & 2 != 0 => had,
        KernelObjectRef::Section(s) => {
            let asked = section::map_generic(asked);
            if asked & !had != 0 && s.guarded {
                return status::ACCESS_DENIED;
            }
            asked
        }
        // A file's or a pipe's can't have more than the source.
        KernelObjectRef::File(_) | KernelObjectRef::Pipe(_) => {
            let asked = if asked & 0x0200_0000 != 0 { had } else { crate::nt::file::specific_access(asked) }; // MAXIMUM_ALLOWED
            if asked & !had != 0 {
                return status::ACCESS_DENIED;
            }
            asked
        }
        // More of a process or thread than the source has is a new opening
        // of it, by whoever asks.
        KernelObjectRef::Process(_) | KernelObjectRef::Thread(_) => {
            use crate::security::token::{open_process, Rights};
            let (rights, pid) = match &obj {
                KernelObjectRef::Process(p) => (Rights::PROCESS, p.pid),
                KernelObjectRef::Thread(t) => (Rights::THREAD, t.pid),
                _ => unreachable!(),
            };
            let asked = if asked & 0x0200_0000 != 0 { had } else { rights.map(asked) };
            if asked & !had != 0 {
                let owner = if pid == proc.pid { Some(proc.clone()) } else { crate::sched::process::PROCESSOR.lock().find(pid) };
                if owner.is_none_or(|o| open_process(proc, &o, rights, asked).is_err()) {
                    return status::ACCESS_DENIED;
                }
            }
            asked
        }
        // What was asked for: a handle only to wait by, given to a sandbox, is
        // no good for more. (Only a sandbox is held to that so far:
        // security/token.rs.) One can't ask for more than it has.
        _ => {
            const ALL: u32 = 0x1200_0000; // GENERIC_ALL, MAXIMUM_ALLOWED
            let generic = if asked & 0x4000_0000 != 0 { 2 } else { 0 } | if asked & 0x8000_0000 != 0 { 1 } else { 0 };
            let asked = if asked & ALL != 0 { had } else { asked & 0x001F_FFFF | generic };
            if asked & !had != 0 && crate::security::token::confined(proc) {
                return status::ACCESS_DENIED;
            }
            asked
        }
    };
    // DUPLICATE_SAME_ATTRIBUTES keeps the source's; otherwise OBJ_INHERIT says.
    let inherit = if options & 4 != 0 {
        source.handles.lock().inheritable(src as u32).unwrap_or(false)
    } else {
        attributes & 2 != 0
    };
    let kept = if inherit { 0 } else { crate::nt::objects::HANDLE_NO_INHERIT };
    let h = target.handles.lock().allocate_ref(obj, access, kept);
    if options & 1 != 0 && src != CURRENT_PROCESS && src != CURRENT_THREAD {
        // DUPLICATE_CLOSE_SOURCE
        source.close_handle(src as u32);
    }
    if out_ok(out, 8) {
        unsafe { (out as *mut u64).write_unaligned(h as u64) };
    }
    status::SUCCESS
}

// -----| processes |-----

/// A NUL-terminated UTF-16 string from the caller (at most `max` units).
pub(crate) fn read_wide(p: u64, max: usize) -> Option<String> {
    if p == 0 {
        return None;
    }
    let mut units = Vec::new();
    while units.len() < max {
        let a = p + units.len() as u64 * 2;
        if !ptr_ok(a, 2) {
            return None;
        }
        let u = unsafe { core::ptr::read_unaligned(a as *const u16) };
        if u == 0 {
            break;
        }
        units.push(u);
    }
    Some(char::decode_utf16(units).map(|c| c.unwrap_or('?')).collect())
}

/// A double-NUL-terminated UTF-16 environment block from the caller.
pub(crate) fn read_environment(p: u64) -> Option<Vec<u16>> {
    if p == 0 {
        return None;
    }
    let mut units = Vec::new();
    loop {
        let a = p + units.len() as u64 * 2;
        if units.len() > 32_000 || !ptr_ok(a, 2) {
            return None;
        }
        let u = unsafe { core::ptr::read_unaligned(a as *const u16) };
        units.push(u);
        let n = units.len();
        if u == 0 && (n == 1 || units[n - 2] == 0) {
            if n == 1 {
                units.push(0);
            }
            return Some(units);
        }
    }
}

const CREATE_SUSPENDED: u64 = 0x4;
const DETACHED_PROCESS: u64 = 0x8;
const CREATE_NEW_CONSOLE: u64 = 0x10;
const CREATE_BREAKAWAY_FROM_JOB: u64 = 0x0100_0000;

/// VEIL_CREATE_PROCESS(params*, result*). It takes a while: others have their
/// turns meanwhile.
pub fn create_process(proc: &Arc<Process>, params: u64, result: u64) -> NtStatus {
    crate::sched::kthread::taking_turns(|| create(proc, params, result))
}

fn create(proc: &Arc<Process>, params: u64, result: u64) -> NtStatus {
    if !ptr_ok(params, core::mem::size_of::<ProcessParams>()) || !out_ok(result, core::mem::size_of::<ProcessResult>()) {
        return status::ACCESS_VIOLATION;
    }
    let p = unsafe { core::ptr::read_unaligned(params as *const ProcessParams) };
    let Some(image) = read_wide(p.image, 520) else { return status::INVALID_PARAMETER };
    let Some(path) = crate::nt::file::vfs_path(&image) else { return status::OBJECT_PATH_NOT_FOUND };
    if crate::fs::vfs::VFS.stat(&path).is_none_or(|s| s.is_dir) {
        return status::OBJECT_NAME_NOT_FOUND;
    }
    crate::sched::kthread::turn();

    // A pseudo-console given (PROC_THREAD_ATTRIBUTE_PSEUDOCONSOLE).
    let pseudo = if p.console != 0 {
        match object(proc, p.console) {
            Some(KernelObjectRef::Console(c)) if c.pty().is_some() => Some(c),
            _ => return status::INVALID_HANDLE,
        }
    } else {
        None
    };
    let console = if let Some(c) = &pseudo {
        crate::exec::loader::ConsoleChoice::Inherit(c.clone())
    } else if p.flags & DETACHED_PROCESS != 0 {
        crate::exec::loader::ConsoleChoice::None
    } else if p.flags & CREATE_NEW_CONSOLE != 0 {
        crate::exec::loader::ConsoleChoice::New
    } else {
        match &proc.current_console() {
            Some(c) => crate::exec::loader::ConsoleChoice::Inherit(c.clone()),
            None => crate::exec::loader::ConsoleChoice::New,
        }
    };
    let std_objects = (p.use_std_handles != 0).then(|| {
        p.std_handles.map(|h| if h == 0 { None } else { object(proc, h).zip(proc.handles.lock().access(h as u32)) })
    });
    // In a pseudo-console, standard handles left empty are its own (as on
    // Windows, where a host gives none so its own redirected ones don't pass on).
    let std_objects = match (&pseudo, std_objects) {
        (Some(c), Some(objects)) => Some([
            objects[0].clone().or_else(|| Some((KernelObjectRef::Console(c.clone()), 0x001F_01FF))),
            objects[1].clone().or_else(|| Some((KernelObjectRef::ConsoleBuffer(c.active()), 0x001F_01FF))),
            objects[2].clone().or_else(|| Some((KernelObjectRef::ConsoleBuffer(c.active()), 0x001F_01FF))),
        ]),
        (_, objects) => objects,
    };
    let runtime_data = if p.runtime_data != 0 && p.runtime_size > 0 && p.runtime_size <= 1024 && ptr_ok(p.runtime_data, p.runtime_size as usize) {
        unsafe { core::slice::from_raw_parts(p.runtime_data as *const u8, p.runtime_size as usize) }.to_vec()
    } else {
        Vec::new()
    };
    let inherited = if p.handles != 0 {
        let n = p.handle_count as usize;
        if p.inherit_handles == 0 || n > 4096 || !ptr_ok(p.handles, n * 8) {
            return status::INVALID_PARAMETER;
        }
        let these: Vec<u64> = (0..n as u64).map(|i| unsafe { core::ptr::read_unaligned((p.handles + i * 8) as *const u64) }).collect();
        match proc.handles.lock().duplicate_these(&these) {
            Some(t) => Some(t),
            None => return status::INVALID_PARAMETER,
        }
    } else {
        (p.inherit_handles != 0).then(|| proc.handles.lock().duplicate_all())
    };
    let job = crate::nt::job::listed(proc, p.jobs, p.job_count)
        .and_then(|jobs| crate::nt::job::place_for_child(proc, p.flags & CREATE_BREAKAWAY_FROM_JOB != 0, &jobs));
    let job = match job {
        Ok(j) => j,
        Err(s) => return s,
    };
    // Its window station and desktop. Windows starts a program told of one that
    // isn't there and ends it as user32 loads; here it isn't started.
    let desktop = read_wide(p.desktop, 520);
    let Some(place) = crate::nt::winsta::place_for_child(proc, desktop.as_deref()) else {
        crate::serial_println!("[NT] CreateProcess {}: no desktop {:?}", path, desktop.unwrap_or_default());
        return status::OBJECT_NAME_NOT_FOUND;
    };
    if let Err(s) = crate::security::token::may_file(proc, &path, crate::security::access::Op::Read) {
        return s;
    }
    let as_admin = p.flags & nt_abi::AS_ADMINISTRATOR != 0;
    if as_admin && (crate::security::token::confined(proc) || !crate::security::token::may_raise(proc.uid.load(Ordering::Relaxed))) {
        return status::ELEVATION_REQUIRED;
    }
    let token = match p.token {
        0 => None,
        h => match crate::security::token::for_child(proc, h, p.less_privileged != 0) {
            Ok(t) => Some(t),
            Err(s) => return s,
        },
    };
    crate::sched::kthread::turn();
    let mitigations = crate::security::mitigation::Wanted { bits: p.mitigations, no_children: p.no_children != 0 };
    if let Err(s) = mitigations.check() {
        return s;
    }
    let options = crate::exec::loader::LaunchOptions {
        token,
        mitigations,
        command_line: read_wide(p.command_line, 32_000),
        current_dir: read_wide(p.current_directory, 520),
        environment: read_environment(p.environment),
        extra_env: Vec::new(),
        console,
        std_objects,
        suspended: p.flags & CREATE_SUSPENDED != 0,
        priority_class: crate::nt::priority::class_for_child(p.flags as u32, proc.priority_class.load(Ordering::Relaxed)),
        parent_pid: proc.pid,
        as_admin,
        inherited,
        startup_flags: p.startup_flags as u32,
        runtime_data,
        place: Some(place),
        job: Mutex::new(job),
        kernel: None,
        cell: None,
        mode: None,
    };
    let mut fa = crate::mm::memory::GlobalFrameAllocator;
    crate::sched::kthread::turn();
    let child = match crate::exec::loader::load_and_spawn_pe_with(&path, options, &mut fa) {
        Ok(c) => c,
        Err(e) => {
            crate::serial_println!("[NT] CreateProcess {}: {}", path, e);
            return if e == crate::exec::loader::NATIVE_IN_SANDBOX { status::ACCESS_DENIED } else { status::INVALID_IMAGE_FORMAT };
        }
    };
    let Some(main) = child.threads.lock().first().cloned() else { return status::INVALID_IMAGE_FORMAT };
    // Whoever traces a program wants its children too, and Chromium's don't get
    // the variable that asks for it.
    if proc.trace_syscalls.load(Ordering::Relaxed) {
        child.trace_syscalls.store(true, Ordering::Relaxed);
        crate::trace_println!("[NT] pid {} is {}", child.pid, read_wide(p.command_line, 32_000).unwrap_or_default());
    }
    let mut handles = proc.handles.lock();
    let ph = handles.allocate_ref(KernelObjectRef::Process(child.clone()), 0x001F_FFFF, 0);
    let th = handles.allocate_ref(KernelObjectRef::Thread(main.clone()), 0x001F_FFFF, 0);
    unsafe {
        (result as *mut ProcessResult).write_unaligned(ProcessResult { process: ph as u64, thread: th as u64, pid: child.pid as u64, tid: main.tid as u64 });
    }
    crate::serial_println!("[NT] pid {} started pid {} ({})", proc.pid, child.pid, path);
    status::SUCCESS
}

/// NtQueryVolumeInformationFile(handle, iosb*, info*, length, class):
/// FileFsDeviceInformation (the device type GetFileType reports), and of a
/// file's or folder's volume its name, kind, size and free space.
pub fn query_volume(proc: &Arc<Process>, h: u64, iosb: u64, out: u64, length: u64) -> NtStatus {
    const VOLUME: u32 = 1;
    const SIZE: u32 = 3;
    const DEVICE: u32 = 4;
    const ATTRIBUTE: u32 = 5;
    const FULL_SIZE: u32 = 7;
    let class = stack(4).unwrap_or(0) as u32;
    let length = length as usize;
    let obj = object(proc, h);
    let device: u32 = match &obj {
        Some(KernelObjectRef::Null) => 0x15,       // FILE_DEVICE_NULL
        Some(KernelObjectRef::File(_)) => 0x07,    // FILE_DEVICE_DISK
        Some(KernelObjectRef::Console(_)) | Some(KernelObjectRef::ConsoleBuffer(_)) => 0x50, // FILE_DEVICE_CONSOLE
        Some(KernelObjectRef::Pipe(_) | KernelObjectRef::PipeFolder) => 0x11, // FILE_DEVICE_NAMED_PIPE
        Some(_) => 0x22,                           // FILE_DEVICE_UNKNOWN
        None => return status::INVALID_HANDLE,
    };
    let is_file = matches!(obj, Some(KernelObjectRef::File(_)));
    // The volume's size and free space, in the 4 KiB units given below.
    let space = match &obj {
        Some(KernelObjectRef::File(f)) if matches!(class, SIZE | FULL_SIZE) => {
            crate::fs::vfs::VFS.space(&f.current_path()).map(|(total, free)| (total / 4096, free / 4096))
        }
        _ => None,
    };
    let utf16 = |s: &str| -> Vec<u8> { s.encode_utf16().flat_map(|u| u.to_le_bytes()).collect() };
    let mut info: Vec<u8> = Vec::new();
    match class {
        DEVICE => {
            info.extend_from_slice(&device.to_le_bytes());
            info.extend_from_slice(&0u32.to_le_bytes());
        }
        // A volume label and serial number; the label at offset 18.
        VOLUME if is_file => {
            let label = utf16("VEILOS");
            info.extend_from_slice(&0i64.to_le_bytes());
            info.extend_from_slice(&0x5645_494Cu32.to_le_bytes());
            info.extend_from_slice(&(label.len() as u32).to_le_bytes());
            info.extend_from_slice(&[0, 0]);
            info.extend_from_slice(&label);
        }
        // FAT32, case-preserving, Unicode names (so the MSYS2 runtime keeps
        // permissions itself instead of asking for ACLs, which aren't kept).
        ATTRIBUTE if is_file => {
            let name = utf16("FAT32");
            info.extend_from_slice(&(0x2u32 | 0x4).to_le_bytes());
            info.extend_from_slice(&255i32.to_le_bytes());
            info.extend_from_slice(&(name.len() as u32).to_le_bytes());
            info.extend_from_slice(&name);
        }
        SIZE if space.is_some() => {
            let (units, free) = space.unwrap_or_default();
            info.extend_from_slice(&units.to_le_bytes());
            info.extend_from_slice(&free.to_le_bytes());
            info.extend_from_slice(&8u32.to_le_bytes());
            info.extend_from_slice(&512u32.to_le_bytes());
        }
        FULL_SIZE if space.is_some() => {
            let (units, free) = space.unwrap_or_default();
            info.extend_from_slice(&units.to_le_bytes());
            info.extend_from_slice(&free.to_le_bytes());
            info.extend_from_slice(&free.to_le_bytes());
            info.extend_from_slice(&8u32.to_le_bytes());
            info.extend_from_slice(&512u32.to_le_bytes());
        }
        VOLUME | ATTRIBUTE | SIZE | FULL_SIZE => return 0xC000_0010u32 as NtStatus, // STATUS_INVALID_DEVICE_REQUEST
        _ => return status::INVALID_INFO_CLASS,
    }
    let mut st = status::SUCCESS;
    if length < info.len() {
        // Variable-length answers say as much as fits.
        if matches!(class, VOLUME | ATTRIBUTE) && length >= 12 {
            info.truncate(length);
            st = 0x8000_0005u32 as NtStatus; // STATUS_BUFFER_OVERFLOW
        } else {
            return status::BUFFER_TOO_SMALL;
        }
    }
    if !out_ok(out, info.len()) {
        return status::ACCESS_VIOLATION;
    }
    unsafe { core::ptr::copy_nonoverlapping(info.as_ptr(), out as *mut u8, info.len()) };
    if out_ok(iosb, 16) {
        unsafe { (iosb as *mut nt_abi::IoStatusBlock).write_unaligned(nt_abi::IoStatusBlock { status: st as u32 as u64, information: info.len() as u64 }) };
    }
    st
}
