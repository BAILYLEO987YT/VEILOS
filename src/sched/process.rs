use crate::nt::subsystem::Subsystem;
use crate::nt::objects::HandleTable;
use crate::nt::memory::VadSpace;
use crate::security::capability::CapabilitySet;
use crate::security::sandbox::SyscallFilter;
use alloc::boxed::Box;
use alloc::sync::Arc;
use alloc::vec::Vec;
use spin::Mutex;
use core::sync::atomic::{AtomicU32, AtomicU64, Ordering};

pub struct Registers {
    pub rax: u64, pub rbx: u64, pub rcx: u64, pub rdx: u64,
    pub rsi: u64, pub rdi: u64, pub rbp: u64, pub r8:  u64,
    pub r9:  u64, pub r10: u64, pub r11: u64, pub r12: u64,
    pub r13: u64, pub r14: u64, pub r15: u64,
    pub rip: u64, pub rsp: u64, pub rflags: u64,
}

impl Registers {
    pub const fn zeroed() -> Self {
        Self {
            rax: 0, rbx: 0, rcx: 0, rdx: 0,
            rsi: 0, rdi: 0, rbp: 0, r8:  0,
            r9:  0, r10: 0, r11: 0, r12: 0,
            r13: 0, r14: 0, r15: 0,
            rip: 0, rsp: 0, rflags: 0x202, // IF bit set
        }
    }
}

// =====================================================================
// -----| Process Control Block (PCB) |-----
// =====================================================================

pub struct Process {
    pub pid:         u32,
    /// Its program's file name ("notepad.exe"), "kernel" for PID 0.
    pub name:        alloc::string::String,
    pub subsystem:   Box<dyn Subsystem>,

    /// Per-process handle table (NT kernel objects).
    pub handles: Mutex<HandleTable>,
    /// Its I/O that hasn't finished (nt/io.rs).
    pub io: alloc::sync::Arc<crate::nt::io::ProcessIo>,
    /// Virtual Address Descriptor space (NT memory manager).
    pub vad: Mutex<VadSpace>,
    /// Capability set — defines what this process is allowed to do.
    pub capabilities: Mutex<CapabilitySet>,
    /// Syscall filter — per-syscall allow/deny/audit rules.
    pub syscall_filter: Mutex<SyscallFilter>,

    // -----| Hardware Context |-----
    pub cr3:       u64,
    /// Held by whoever is at work in that (`in_memory`).
    pub space:     crate::mm::address_space::Hold,
    pub entry_point: u64,
    pub stack_top: u64,
    /// Low address of the user stack (stack_top is the launch RSP).
    pub stack_base: u64,
    /// Where this image was actually mapped (may differ from the PE's
    /// preferred image base — see the rebasing in loader.rs).
    pub image_base: u64,
    pub registers: Mutex<Registers>,
    pub mapped_pages: Mutex<Vec<u64>>,
    /// Per-process NT environment (TEB, PEB and what they lead to).
    /// These used to be `static mut` globals shared by every process.
    pub nt_env: Mutex<crate::exec::loader::NtEnv>,
    /// The missing imports (by syscall id, modules.rs) it has called: with
    /// `missing_calls_return_zero`, each is logged once.
    pub missing_calls_seen: Mutex<alloc::collections::BTreeSet<u64>>,
    /// What the sandbox refused it, each logged once (security/token.rs).
    pub refusals_said: Mutex<alloc::collections::BTreeSet<alloc::string::String>>,
    /// VEILOS_MISSING_CALLS=zero in its environment: a call to an import
    /// nothing provides returns 0 (and is logged) instead of ending it.
    pub missing_calls_return_zero: core::sync::atomic::AtomicBool,
    /// The first raw input event it may read (nt::raw_input), with bit 32 set
    /// once it has asked for any.
    pub raw_input_start: AtomicU64,
    /// VEILOS_TRACE_SYSCALLS=1 in its environment: its system calls are logged.
    pub trace_syscalls: core::sync::atomic::AtomicBool,
    /// VEILOS_TRACE_NET=1: only its socket calls and waits (quiet enough to
    /// leave a race as it was).
    pub trace_net: core::sync::atomic::AtomicBool,
    /// The console of a console-subsystem program (its std handles refer to it).
    pub console: Option<alloc::sync::Arc<crate::nt::console::Console>>,
    /// After FreeConsole (Some(None)) or AllocConsole (Some(Some(new))): the
    /// console the process has now, instead of `console`.
    pub console_now: Mutex<Option<Option<alloc::sync::Arc<crate::nt::console::Console>>>>,
    /// The module loader, kept for LoadLibrary / GetProcAddress.
    pub linker: crate::sched::kthread::TurnLock<Option<crate::exec::modules::Linker>>,
    /// ntdll's KiUserExceptionDispatcher, where CPU exceptions in user mode
    /// are delivered (0: none, the process just ends).
    pub exception_dispatcher: core::sync::atomic::AtomicU64,
    /// ntdll's RtlUserThreadStart, where threads after the first begin.
    pub thread_entry: core::sync::atomic::AtomicU64,
    /// Bit n: CPU n. Where its threads not pinned to a CPU start (a native
    /// app's placement, NATIVE_ABI_DESIGN.md §9); 0: anywhere.
    pub placed_cpus: core::sync::atomic::AtomicU64,
    /// Its priority class (nt_abi::priority, nt/priority.rs).
    pub priority_class: core::sync::atomic::AtomicU8,
    /// Whether it asked to run slowly, to save power (nt/priority.rs).
    pub speed: crate::nt::priority::Speed,
    /// kernel32's CtrlRoutine: where a console control event (Ctrl+C,
    /// Ctrl+Break) starts a thread in this process, as on Windows.
    pub ctrl_routine: core::sync::atomic::AtomicU64,
    /// Its Windows threads (nt/process.rs); the first is the main thread.
    pub threads: Mutex<alloc::vec::Vec<alloc::sync::Arc<crate::nt::process::ThreadObj>>>,
    /// Threads started and not yet stopped. The last one out ends the process.
    pub live_threads: core::sync::atomic::AtomicUsize,
    /// Exiting: every thread stops at its next chance.
    pub dying: core::sync::atomic::AtomicBool,
    /// Torn down: its handles are signalled.
    pub ended: core::sync::atomic::AtomicBool,
    /// When it was made and when it ended (0: it hasn't), as FILETIMEs.
    pub created: u64,
    pub exited: AtomicU64,
    /// Once ended: the time stamp counter cycles its threads ran for.
    pub cycles: AtomicU64,
    pub parent_pid: core::sync::atomic::AtomicU32,
    /// The account it runs as (security::access): its parent's, else the
    /// signed-in user's; 0 for the kernel and programs started with nobody
    /// signed in.
    pub uid: core::sync::atomic::AtomicU32,

    /// Who it acts as, and how far it's trusted (security/token.rs).
    pub token: Mutex<alloc::sync::Arc<crate::security::token::Token>>,
    /// Its token allows less than the user's own: its system calls go
    /// through `token::gate`. Never cleared.
    pub confined: core::sync::atomic::AtomicBool,
    /// What it has given up (security/mitigation.rs).
    pub mitigations: crate::security::mitigation::Policies,
    /// Whether its user lets it go online, as last looked up (net/online.rs).
    pub online: AtomicU64,
    /// Who may open it, and its threads.
    pub security: Mutex<crate::security::token::Descriptor>,

    // -----| Lifecycle |-----
    pub exit_code: Mutex<Option<i32>>,
    /// Counts it while it is in memory (sys/counters.rs).
    pub counted: crate::sys::counters::Counted,

    /// Its window station and first desktop (nt/winsta.rs), once it matters.
    pub place: Mutex<Option<crate::nt::winsta::Place>>,
    /// The innermost job it's in (nt/job.rs).
    pub job: Mutex<Option<alloc::sync::Arc<crate::nt::job::Job>>>,
    /// What its jobs keep it from doing on the screen (job::UI_*).
    pub ui_limits: core::sync::atomic::AtomicU32,
}

/// The process whose system call the running thread is in: the reference
/// interrupts::syscall_dispatch holds for the call in the thread's record
/// (kthread::UserCtx::syscall_proc). Valid until the call returns or leaves
/// by loader::return_from_usermode: a subsystem's handler borrows it rather
/// than taking a reference of its own, which a call that doesn't return
/// (an exit) would never let go. None outside a system call.
pub fn syscall_process<'a>() -> Option<&'a Arc<Process>> {
    // Only this thread writes the slot, and not while the call runs.
    unsafe { (*crate::sched::kthread::current_user()).syscall_proc.as_ref() }
}

impl Process {
    /// Close a handle: what it referred to is let go after the table's lock.
    pub fn close_handle(&self, handle: crate::nt::objects::Handle) -> bool {
        let entry = self.handles.lock().take(handle);
        entry.is_some()
    }

    /// The console the process is attached to now (FreeConsole, AllocConsole).
    pub fn current_console(&self) -> Option<alloc::sync::Arc<crate::nt::console::Console>> {
        match &*self.console_now.lock() {
            Some(now) => now.clone(),
            None => self.console.clone(),
        }
    }

    pub fn new(pid: u32, name: &str, subsystem: Box<dyn Subsystem>) -> Self {
        // The loader builds every process with its new address space active
        // (address_space::with), so the active CR3 is the process's own.
        use x86_64::registers::control::Cr3;
        let (l4_frame, _) = Cr3::read();

        // Default: Win32 capabilities + permissive syscall filter.
        let caps   = CapabilitySet::new(crate::security::capability::CAP_WIN32);
        let filter = SyscallFilter::permissive();

        Process {
            pid,
            name: alloc::string::String::from(name),
            subsystem,
            handles:        Mutex::new(HandleTable::new()),
            io:             crate::nt::io::ProcessIo::new(l4_frame.start_address().as_u64()),
            vad:            Mutex::new(VadSpace::new()),
            capabilities:   Mutex::new(caps),
            syscall_filter: Mutex::new(filter),
            cr3:         l4_frame.start_address().as_u64(),
            space:       crate::mm::address_space::Hold::new(),
            entry_point: 0,
            stack_top:   0,
            stack_base:  0,
            image_base:  0,
            registers:   Mutex::new(Registers::zeroed()),
            mapped_pages: Mutex::new(alloc::vec::Vec::new()),
            nt_env:      Mutex::new(crate::exec::loader::NtEnv::default()),
            missing_calls_seen: Mutex::new(alloc::collections::BTreeSet::new()),
            refusals_said: Mutex::new(alloc::collections::BTreeSet::new()),
            missing_calls_return_zero: core::sync::atomic::AtomicBool::new(false),
            trace_syscalls: core::sync::atomic::AtomicBool::new(false),
            raw_input_start: AtomicU64::new(0),
            online: AtomicU64::new(0),
            trace_net: core::sync::atomic::AtomicBool::new(false),
            console:     None,
            linker:      crate::sched::kthread::TurnLock::new(None),
            exception_dispatcher: core::sync::atomic::AtomicU64::new(0),
            thread_entry: core::sync::atomic::AtomicU64::new(0),
            placed_cpus: core::sync::atomic::AtomicU64::new(0),
            priority_class: core::sync::atomic::AtomicU8::new(nt_abi::priority::NORMAL),
            speed: crate::nt::priority::Speed::new(),
            ctrl_routine: core::sync::atomic::AtomicU64::new(0),
            console_now: Mutex::new(None),
            threads: Mutex::new(alloc::vec::Vec::new()),
            live_threads: core::sync::atomic::AtomicUsize::new(0),
            dying: core::sync::atomic::AtomicBool::new(false),
            ended: core::sync::atomic::AtomicBool::new(false),
            created: crate::nt::kusd::system_time(),
            exited: AtomicU64::new(0),
            cycles: AtomicU64::new(0),
            parent_pid: core::sync::atomic::AtomicU32::new(0),
            uid: core::sync::atomic::AtomicU32::new(0),
            token:       Mutex::new(crate::security::token::Token::for_user()),
            confined:    core::sync::atomic::AtomicBool::new(false),
            mitigations: Default::default(),
            security:    Mutex::new(crate::security::token::Descriptor::for_user()),
            exit_code:   Mutex::new(None),
            counted: crate::sys::counters::Counted::new(),
            place:       Mutex::new(None),
            job:         Mutex::new(None),
            ui_limits: core::sync::atomic::AtomicU32::new(0),
        }
    }

    /// Run a syscall through the filter, then the subsystem handler.
    pub fn handle_syscall(&self, id: u64, a0: u64, a1: u64, a2: u64, a3: u64) -> u64 {
        use crate::security::sandbox::FilterAction;
        use crate::nt::objects::STATUS_ACCESS_DENIED;

        // A native call (veil_abi) is refused with the native ABI's status.
        let denied = if veil_abi::is_veil_call(id) { veil_abi::status::DENIED as u64 } else { STATUS_ACCESS_DENIED };
        let action = self.syscall_filter.lock().evaluate(id);
        match action {
            FilterAction::Deny  => return denied,
            FilterAction::Kill  => {
                // Every thread stops, not just the caller's process record:
                // a process kept until its last thread is out (reap_zombies)
                // would otherwise run on with working system calls.
                crate::nt::process::kill_process(self, -1);
                return denied;
            }
            FilterAction::Audit => {
                crate::security::sandbox::audit(self.pid, 0, 0, 0,
                    crate::security::sandbox::AuditAction::Send, id);
            }
            FilterAction::Allow => {}
        }
        self.subsystem.handle_syscall(id, a0, a1, a2, a3)
    }

    /// Run `f` with its address space loaded. None, and `f` isn't run, if
    /// that has gone: a handle outlives its process, and loading page tables
    /// that have been freed stops the machine. `f` must not give up the CPU.
    pub fn in_memory<R>(&self, f: impl FnOnce() -> R) -> Option<R> {
        self.space.with(self.cr3, f)
    }

    pub fn is_alive(&self) -> bool { self.exit_code.lock().is_none() }
    /// The time stamp counter cycles its threads have run for, those that have
    /// ended included.
    pub fn cycles(&self) -> u64 {
        // In this order: the count goes from one to the other as it ends.
        let running = crate::sched::kthread::cpu_time(self.pid);
        match self.cycles.load(core::sync::atomic::Ordering::Acquire) {
            0 => running,
            total => total,
        }
    }

    pub fn terminate(&self, code: i32) { *self.exit_code.lock() = Some(code); }
}

// =====================================================================
// -----| Process Manager |-----
// =====================================================================

pub struct ProcessManager {
    pub processes:   Vec<Arc<Process>>,
    pub current_pid: Option<u32>,
    next_pid:        u32,
}

impl ProcessManager {
    pub const fn new() -> Self {
        Self { processes: Vec::new(), current_pid: None, next_pid: 1 }
    }

    /// Register the kernel/init process (PID 0) with full capabilities.
    pub fn register_kernel(&mut self) {
        use alloc::sync::Arc;
        use crate::security::capability::CAP_KERNEL;
        use crate::nt::subsystem::NoopSubsystem;
        
        let kernel_process = Arc::new(Process {
            pid: 0,
            name: alloc::string::String::from("kernel"),
            subsystem: Box::new(NoopSubsystem),
            handles: Mutex::new(HandleTable::new()),
            io: crate::nt::io::ProcessIo::new(0),
            vad: Mutex::new(VadSpace::new()),
            capabilities: Mutex::new(CapabilitySet::new(CAP_KERNEL)),
            syscall_filter: Mutex::new(SyscallFilter::permissive()),
            cr3: 0,
            space: crate::mm::address_space::Hold::new(),
            entry_point: 0,
            stack_top: 0,
            stack_base: 0,
            image_base: 0,
            registers: Mutex::new(Registers::zeroed()),
            mapped_pages: Mutex::new(alloc::vec::Vec::new()),
            nt_env: Mutex::new(crate::exec::loader::NtEnv::default()),
            missing_calls_seen: Mutex::new(alloc::collections::BTreeSet::new()),
            refusals_said: Mutex::new(alloc::collections::BTreeSet::new()),
            missing_calls_return_zero: core::sync::atomic::AtomicBool::new(false),
            trace_syscalls: core::sync::atomic::AtomicBool::new(false),
            raw_input_start: AtomicU64::new(0),
            online: AtomicU64::new(0),
            trace_net: core::sync::atomic::AtomicBool::new(false),
            console: None,
            linker: crate::sched::kthread::TurnLock::new(None),
            exception_dispatcher: core::sync::atomic::AtomicU64::new(0),
            thread_entry: core::sync::atomic::AtomicU64::new(0),
            placed_cpus: core::sync::atomic::AtomicU64::new(0),
            priority_class: core::sync::atomic::AtomicU8::new(nt_abi::priority::NORMAL),
            speed: crate::nt::priority::Speed::new(),
            ctrl_routine: core::sync::atomic::AtomicU64::new(0),
            console_now: Mutex::new(None),
            threads: Mutex::new(alloc::vec::Vec::new()),
            live_threads: core::sync::atomic::AtomicUsize::new(0),
            dying: core::sync::atomic::AtomicBool::new(false),
            ended: core::sync::atomic::AtomicBool::new(false),
            created: 0,
            exited: AtomicU64::new(0),
            cycles: AtomicU64::new(0),
            parent_pid: core::sync::atomic::AtomicU32::new(0),
            uid: core::sync::atomic::AtomicU32::new(0),
            token:       Mutex::new(crate::security::token::Token::for_user()),
            confined:    core::sync::atomic::AtomicBool::new(false),
            mitigations: Default::default(),
            security:    Mutex::new(crate::security::token::Descriptor::for_user()),
            exit_code: Mutex::new(None),
            counted: crate::sys::counters::Counted::new(),
            place: Mutex::new(None),
            job: Mutex::new(None),
            ui_limits: core::sync::atomic::AtomicU32::new(0),
        });
        self.processes.push(kernel_process);
        crate::println!("[PROC] Kernel process (PID 0) registered with CAP_KERNEL");
    }

    pub fn alloc_pid(&mut self) -> u32 {
        let pid = self.next_pid;
        self.next_pid += 1;
        pid
    }

    pub fn register(&mut self, process: Arc<Process>) -> u32 {
        let pid = process.pid;
        self.processes.push(process);
        pid
    }

    pub fn set_active(&mut self, process: Arc<Process>) {
        let pid = process.pid;
        if !self.processes.iter().any(|p| p.pid == pid) {
            self.processes.push(process);
        }
        self.current_pid = Some(pid);
    }

    /// The process the running thread belongs to; on a kernel thread, the
    /// one launched last.
    pub fn get_active(&self) -> Option<Arc<Process>> {
        let pid = match crate::sched::kthread::current_pid() {
            0 => self.current_pid?,
            pid => pid,
        };
        self.find(pid)
    }

    /// How many process ids have been given out.
    pub fn pids_given(&self) -> u32 { self.next_pid - 1 }

    /// Every process there is (the kernel's too).
    pub fn all(&self) -> alloc::vec::Vec<Arc<Process>> {
        self.processes.clone()
    }

    pub fn find(&self, pid: u32) -> Option<Arc<Process>> {
        self.processes.iter().find(|p| p.pid == pid).cloned()
    }

    /// Take a process that never ran off the list (loader::Listed).
    pub fn take_out(&mut self, pid: u32) -> Option<Arc<Process>> {
        if self.current_pid == Some(pid) {
            self.current_pid = None;
        }
        let i = self.processes.iter().position(|p| p.pid == pid)?;
        Some(self.processes.remove(i))
    }

    pub fn reap_zombies(&mut self) {
        // A process is reaped once it has ended and its last thread is out:
        // an exit code is set before its threads stop (they stop at their
        // next chance), and until then they still make system calls, which
        // find their process here.
        let gone = |p: &Arc<Process>| !p.is_alive() && p.live_threads.load(core::sync::atomic::Ordering::Acquire) == 0;
        // Revoke all tokens for terminated processes before removing them.
        for p in self.processes.iter().filter(|p| gone(p)) {
            crate::security::capability::TOKEN_REGISTRY.lock().revoke_all_for(p.pid);
            // Drop any worker threads still attributed to this pid, otherwise
            // THREAD_MANAGER keeps handing stale tids to the Win32 layer.
            if let Some(mut tm) = THREAD_MANAGER.try_lock() {
                tm.remove_threads_for_pid(p.pid);
            }

            // Close NT handles so the object manager can drop refcounts. A
            // file closed here may still have data to write (its directory
            // entry is written at its last close): in the program's mode,
            // write-through if it ran in Security Mode, whatever the system's.
            let handles = p.handles.try_lock().map(|mut h| h.take_all());
            crate::sched::kthread::acting_for(p.pid, || drop(handles));

            // Its own mode, if it had one, and any switch it was in
            // (native::mode; takes no PROCESSOR lock). After the handles:
            // until then its mode is still its own.
            crate::native::mode::process_gone(p.pid);

            // Pages and page tables are released by loader::on_process_exit,
            // which runs on the process's own CPU with its CR3 still active.
            // This reaper runs on the kernel's page tables, where the
            // process's pages were never mapped.
        }
        self.processes.retain(|p| !gone(p));
        if let Some(pid) = self.current_pid {
            if self.find(pid).is_none() { self.current_pid = None; }
        }
    }

    /// Any program runs (process 0 is the kernel).
    pub fn programs_run(&self) -> bool {
        self.processes.iter().any(|p| p.pid != 0 && p.is_alive())
    }

    pub fn live_count(&self) -> usize {
        self.processes.iter().filter(|p| p.is_alive()).count()
    }
}

pub static PROCESSOR: Mutex<ProcessManager> = Mutex::new(ProcessManager::new());

// =====================================================================
// -----| Worker Thread Model |-----
// =====================================================================
//
// A WorkerThread is a first-class kernel object distinct from a Process.
// It represents a unit of parallelisable work that the OffloadBroker may
// elect to dispatch to a remote mesh node, subject to:
//   - is_native == true  : has MeshOffload capability; full offload path
//                          including checkpointing and retry.
//   - is_native == false : Win32 subsystem thread; best-effort offload
//                          only — no checkpoint, no retry beyond notification.
//   - offload_eligible   : set at spawn time and re-evaluated when the
//                          subsystem is Win32 (see ThreadManager::spawn_worker).

/// Which subsystem owns this thread, used to gate offload behaviour.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum ThreadSubsystem {
    /// Native VEILOS thread — designed for offloading from the ground up.
    Native = 0,
    /// Win32 subsystem thread — best-effort offload only.
    Win32 = 1,
}

/// The lifecycle state of a worker thread.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum ThreadState {
    /// Waiting to be scheduled.
    Ready = 0,
    /// Currently executing (locally or on a remote node).
    Running = 1,
    /// Paused at a step boundary; a checkpoint may exist.
    Suspended = 2,
    /// Offloaded to a remote node; awaiting result.
    Offloaded = 3,
    /// Execution complete; result available.
    Finished = 4,
    /// Terminated with error.
    Failed = 5,
}

/// A worker thread — an independently schedulable unit of work owned by
/// a parent process.  Multiple workers can be spawned from the same process
/// and are eligible for mesh offloading based on the flags below.
pub struct WorkerThread {
    /// Unique thread ID across the whole system.
    pub thread_id:          u32,
    /// PID of the owning process.
    pub owner_pid:          u32,
    /// Human-readable name, null-padded to 32 bytes.
    pub name:               [u8; 32],
    /// Whether this thread may be offloaded to a remote mesh node.
    /// For Win32 threads this is evaluated at spawn; for native threads
    /// it is always true unless explicitly cleared.
    pub offload_eligible:   bool,
    /// Which subsystem created this thread.
    pub subsystem:          ThreadSubsystem,
    /// Entry-point offset inside the owning process's virtual address space.
    pub entry_vram_offset:  u64,
    /// Stack size in bytes (rounded up to page boundary by the caller).
    pub stack_size:         u32,
    /// Current lifecycle state.
    pub state:              ThreadState,
    /// Capability requirements the remote node must satisfy to accept this thread.
    /// Encoded as a bitfield matching the distributed::CAP_* constants.
    pub required_node_caps: u32,
    /// The current step index (incremented as the thread completes steps and
    /// the CheckpointManager writes a checkpoint).
    pub step_index:         u32,
    /// Job ID assigned by the OffloadBroker when this thread is in flight.
    /// Zero means the thread has not been submitted to the broker yet.
    pub job_id:             u64,
}

impl WorkerThread {
    /// Returns true if this thread is a candidate for mesh offloading.
    /// For native threads: always true (they were designed for it).
    /// For Win32 threads: true only when IpcSharedMemory is NOT in
    /// `required_node_caps` — shared-memory semantics can't cross a
    /// network boundary safely (see Task 7).
    pub fn is_offload_candidate(&self) -> bool {
        if !self.offload_eligible { return false; }
        if self.subsystem == ThreadSubsystem::Win32 {
            // IpcSharedMemory (bit 10 in the process capability space) maps to
            // the node's resource-sharing model; a Win32 thread that relies on
            // shared memory sections is ineligible for cross-node offload.
            const SHARED_MEM_BIT: u32 = 1 << 10;
            return self.required_node_caps & SHARED_MEM_BIT == 0;
        }
        true
    }

    /// Name as a UTF-8 string slice (trims trailing NULs).
    pub fn name_str(&self) -> &str {
        let end = self.name.iter().position(|&b| b == 0).unwrap_or(32);
        core::str::from_utf8(&self.name[..end]).unwrap_or("?")
    }
}

// =====================================================================
// -----| Thread Manager |-----
// =====================================================================

static NEXT_THREAD_ID: AtomicU32 = AtomicU32::new(1);

pub struct ThreadManager {
    threads: Vec<WorkerThread>,
}

impl ThreadManager {
    pub const fn new() -> Self {
        Self { threads: Vec::new() }
    }

    /// Spawn a new worker thread for `owner_pid`.
    ///
    /// `name`            — human-readable label (truncated to 31 chars).
    /// `subsystem`       — Native or Win32.
    /// `entry`           — entry-point VA offset.
    /// `stack_size`      — requested stack in bytes.
    /// `node_caps`       — node capability requirements (distributed::CAP_*).
    ///
    /// Offload eligibility rules:
    ///   Native threads: eligible by default.
    ///   Win32 threads:  eligible only when `node_caps` does not include
    ///                   the IpcSharedMemory bit (0x400).
    pub fn spawn_worker(
        &mut self,
        owner_pid:   u32,
        name:        &str,
        subsystem:   ThreadSubsystem,
        entry:       u64,
        stack_size:  u32,
        node_caps:   u32,
    ) -> u32 {
        let tid = NEXT_THREAD_ID.fetch_add(1, Ordering::Relaxed);

        let mut name_buf = [0u8; 32];
        for (i, b) in name.bytes().take(31).enumerate() {
            name_buf[i] = b;
        }

        // Win32: disqualify threads that need IpcSharedMemory (bit 10).
        const SHARED_MEM_BIT: u32 = 1 << 10;
        let eligible = match subsystem {
            ThreadSubsystem::Native => true,
            ThreadSubsystem::Win32  => node_caps & SHARED_MEM_BIT == 0,
        };

        self.threads.push(WorkerThread {
            thread_id:         tid,
            owner_pid,
            name:              name_buf,
            offload_eligible:  eligible,
            subsystem,
            entry_vram_offset: entry,
            stack_size,
            state:             ThreadState::Ready,
            required_node_caps: node_caps,
            step_index:        0,
            job_id:            0,
        });

        crate::println!(
            "[THREAD] Spawned tid={} owner={} name={} sub={:?} eligible={}",
            tid, owner_pid, name, subsystem, eligible
        );
        tid
    }

    /// Find a thread by its ID.
    pub fn find_thread(&self, tid: u32) -> Option<&WorkerThread> {
        self.threads.iter().find(|t| t.thread_id == tid)
    }

    /// Find a thread mutably by its ID.
    pub fn find_thread_mut(&mut self, tid: u32) -> Option<&mut WorkerThread> {
        self.threads.iter_mut().find(|t| t.thread_id == tid)
    }

    /// Mark a thread as offload-eligible (or not) after spawn.
    pub fn mark_offload_eligible(&mut self, tid: u32, eligible: bool) {
        if let Some(t) = self.find_thread_mut(tid) {
            t.offload_eligible = eligible;
        }
    }

    /// Remove all finished/failed threads (called periodically by the scheduler).
    pub fn reap_finished(&mut self) {
        self.threads.retain(|t| {
            let dead = matches!(t.state, ThreadState::Finished | ThreadState::Failed);
            !dead
        });
    }

    /// Remove every thread belonging to `pid` (called on process teardown).
    ///
    /// Without this, a closed process's threads stayed in the table forever
    /// and `threads_for_pid()` kept returning tids the Win32 layer then used
    /// to look up windows that no longer existed.
    pub fn remove_threads_for_pid(&mut self, pid: u32) {
        let mut removed = 0usize;
        self.threads.retain(|t| {
            if t.owner_pid == pid {
                removed += 1;
                false
            } else {
                true
            }
        });
        if removed > 0 {
            crate::trace_println!("[THREAD] Removed {} thread(s) for pid {}", removed, pid);
        }
    }

    /// All live threads for a given PID.
    pub fn threads_for_pid(&self, pid: u32) -> impl Iterator<Item = &WorkerThread> {
        self.threads.iter().filter(move |t| t.owner_pid == pid)
    }

    /// All offload-eligible threads across all processes.
    pub fn eligible_threads(&self) -> impl Iterator<Item = &WorkerThread> {
        self.threads.iter().filter(|t| t.is_offload_candidate())
    }

    pub fn thread_count(&self) -> usize { self.threads.len() }
}

pub static THREAD_MANAGER: Mutex<ThreadManager> = Mutex::new(ThreadManager::new());
