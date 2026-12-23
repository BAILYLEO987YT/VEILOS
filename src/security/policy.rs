use crate::println;
use spin::Mutex;

// -----| policy types |-----

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PolicyMode {
    /// Strict isolation (Ring 3). Security over performance.
    Security,
    /// Direct execution (Ring 0). Performance over isolation.
    Performance,
}

pub struct PolicyManager {
    current_mode: PolicyMode,
}

impl PolicyManager {
    pub const fn new() -> Self {
        Self {
            current_mode: PolicyMode::Security, // Default to secure
        }
    }

    pub fn set_mode(&mut self, mode: PolicyMode) {
        if self.current_mode == mode { return; }
        self.current_mode = mode;
        PERFORMANCE.store(mode == PolicyMode::Performance, core::sync::atomic::Ordering::Relaxed);
        crate::VERBOSE_LOG.store(mode == PolicyMode::Security, core::sync::atomic::Ordering::Relaxed);
        if mode == PolicyMode::Security {
            // Nothing may stay only in Performance Mode's write-back cache.
            crate::fs::block::flush_all();
        }
        println!("\n[POLICY] Switching to {:?} Mode...", mode);
        let old = match mode {
            PolicyMode::Security => PolicyMode::Performance,
            PolicyMode::Performance => PolicyMode::Security,
        };
        // The programs held in a mode, and the native apps (which take part
        // in a switch), are sorted out by the popup; the others follow now.
        crate::native::mode::system_switched(old, mode);

        match mode {
            PolicyMode::Security => {
                println!("  -> Enforcing Ring 3 isolation, capability checks, syscall filter.");
                // Every program elevated by Performance Mode gets its own
                // set back, unless the user holds it in Performance Mode
                // (not only the one in front now: focus may have moved
                // since it was elevated).
                let mut engine = crate::security::sandbox::POLICY_ENGINE.lock();
                for pid in engine.elevated() {
                    if !performance_of(pid) {
                        engine.on_security_mode(pid);
                    }
                }
            }
            PolicyMode::Performance => {
                println!("  -> Performance Mode: elevating the active process's capabilities.");
                // The program in front, if it follows the system.
                let active = crate::sched::process::PROCESSOR.lock().get_active();
                if let Some(proc) = active {
                    if proc.pid != 0 && performance_of(proc.pid) && proc.subsystem.veil().is_none() {
                        crate::security::sandbox::POLICY_ENGINE.lock().on_performance_mode(proc.pid);
                    }
                }
            }
        }
    }

    pub fn get_mode(&self) -> PolicyMode {
        self.current_mode
    }

    /// Execute a native binary (like an ELF or PE) according to the current policy.
    pub fn run_task(&self, entry_point: u64, stack_top: u64) -> ! {
        match self.current_mode {
            PolicyMode::Performance => {
                println!("[POLICY] Performance Mode Active. Preparing Ring-0 isolated execution.");

                // Validate that the entry point address is within the mapped
                // user-space region before we transfer control.  A raw jmp
                // into an unmapped page would immediately triple-fault the CPU
                // with no recovery path.
                let entry_page = x86_64::VirtAddr::new(entry_point & !0xFFF);
                let stack_page = x86_64::VirtAddr::new(stack_top & !0xFFF);

                unsafe {
                    use x86_64::structures::paging::{PageTableFlags, Page, Mapper, Size4KiB};
                    let mapper = crate::mm::memory::get_mapper();

                    // If the entry page is not yet mapped, create a present,
                    // writable, user-accessible mapping for it so the first
                    // instruction fetch does not fault.
                    if mapper.translate_page(Page::<Size4KiB>::containing_address(entry_page)).is_err() {
                        println!("[POLICY] Perf: mapping entry page {:#x}", entry_point);
                        let mut mapper_mut = crate::mm::memory::get_mapper();
                        let mut fa = crate::mm::memory::GlobalFrameAllocator;
                        if let Some(frame) = crate::mm::memory::allocate_frame() {
                            crate::mm::memory::map_page(
                                Page::<Size4KiB>::containing_address(entry_page),
                                frame,
                                PageTableFlags::PRESENT
                                    | PageTableFlags::WRITABLE
                                    | PageTableFlags::USER_ACCESSIBLE,
                                &mut mapper_mut,
                                &mut fa,
                            );
                        } else {
                            panic!("[POLICY] Perf: OOM mapping entry page");
                        }
                    }

                    // Ensure the stack page is mapped as well.
                    if mapper.translate_page(Page::<Size4KiB>::containing_address(stack_page)).is_err() {
                        println!("[POLICY] Perf: mapping stack page {:#x}", stack_top);
                        let mut mapper_mut = crate::mm::memory::get_mapper();
                        let mut fa = crate::mm::memory::GlobalFrameAllocator;
                        if let Some(frame) = crate::mm::memory::allocate_frame() {
                            crate::mm::memory::map_page(
                                Page::<Size4KiB>::containing_address(stack_page),
                                frame,
                                PageTableFlags::PRESENT
                                    | PageTableFlags::WRITABLE
                                    | PageTableFlags::USER_ACCESSIBLE,
                                &mut mapper_mut,
                                &mut fa,
                            );
                        } else {
                            panic!("[POLICY] Perf: OOM mapping stack page");
                        }
                    }
                }

                println!("[POLICY] Perf: entry={:#x} stack={:#x} — transferring control (Ring 0).",
                    entry_point, stack_top);

                // With pages verified/mapped we can safely switch the stack
                // and jump.  This stays in Ring 0; there is no IRET or SYSCALL
                // involved, which is precisely what Performance Mode requires.
                unsafe {
                    // Properly switch to the process's address space before executing.
                    if let Some(proc) = crate::sched::process::PROCESSOR.lock().get_active() {
                        if proc.cr3 != 0 {
                            core::arch::asm!(
                                "mov cr3, {0}",
                                in(reg) proc.cr3,
                            );
                        }
                    }
                    core::arch::asm!(
                        "mov rsp, {stack_top}",
                        "jmp {entry_point}",
                        stack_top = in(reg) stack_top,
                        entry_point = in(reg) entry_point,
                        options(noreturn)
                    );
                }
            }
            PolicyMode::Security => {
                println!("[POLICY] Security Mode Active. Dropping to Ring 3 (Isolated).");
                unsafe {
                    crate::arch::gdt::drop_to_ring_3(entry_point, stack_top);
                }
            }
        }
    }
}

pub static POLICY: Mutex<PolicyManager> = Mutex::new(PolicyManager::new());

/// The mode without the lock, for hot paths (the timer interrupt, the disk
/// cache). Kept equal to POLICY's by `set_mode`.
pub static PERFORMANCE: core::sync::atomic::AtomicBool = core::sync::atomic::AtomicBool::new(false);

/// The *system's* mode: the default for every program the user hasn't held
/// in a mode of its own. For a check about one program, use
/// `performance_of` (or `performance_here` for the running one).
pub fn performance() -> bool {
    PERFORMANCE.load(core::sync::atomic::Ordering::Relaxed)
}

/// The system's mode.
pub fn system() -> PolicyMode {
    if performance() { PolicyMode::Performance } else { PolicyMode::Security }
}

// -----| a mode per program (NATIVE_ABI_DESIGN.md §10) |-----
//
// The system's mode is the default, not a rule: a program can be held in
// Security Mode while the system runs in Performance Mode, or the other way
// round ("Open in Security Mode", the popup on a switch, MODE APP). A held
// program is checked exactly as if the whole system were in its mode: the
// checks that used to read the one global flag ask `performance_of(pid)`.
//
// The holds are a small table read without a lock, because some of those
// checks run where no lock may be taken (the timer interrupt's slice, the
// page-fault handler's SMAP decision) or on every disk write. Each entry is
// `pid | mode << 32` (mode: HELD_SECURITY or HELD_PERFORMANCE; 0 is a free
// slot), or for a cell `pid | (FOLLOWS_APP | app << 3) << 32`: a cell is in
// its app's mode, whatever that becomes. Changes are made under HOLD_LOCK, so two writers can't take the same
// slot; readers see an entry whole or not at all (one 64-bit word).
// `native::mode` keeps what belongs to an app's switch (the popup, the
// protocol, its grants); this table is only who is in which mode.

use core::sync::atomic::{AtomicU64, AtomicUsize, Ordering};

const HOLDS: usize = 64;
const HELD_SECURITY: u64 = 1;
const HELD_PERFORMANCE: u64 = 2;
/// A cell (native::cell): it is in whatever mode its app is, the app's pid
/// in the bits above this one.
const FOLLOWS_APP: u64 = 4;

static HELD: [AtomicU64; HOLDS] = [const { AtomicU64::new(0) }; HOLDS];
/// Entries in use, and of those how many hold Performance Mode: the hot
/// paths skip the table when it's empty.
static HELD_COUNT: AtomicUsize = AtomicUsize::new(0);
static HELD_PERF: AtomicUsize = AtomicUsize::new(0);
static HOLD_LOCK: Mutex<()> = Mutex::new(());

fn code(mode: PolicyMode) -> u64 {
    match mode {
        PolicyMode::Security => HELD_SECURITY,
        PolicyMode::Performance => HELD_PERFORMANCE,
    }
}

/// `pid`'s entry's tag (the bits above the pid), if it has one.
fn entry_of(pid: u32) -> Option<u64> {
    HELD.iter().map(|s| s.load(Ordering::Acquire)).find(|&e| e != 0 && e as u32 == pid).map(|e| e >> 32)
}

/// The mode `pid` is held in, if it is held. A cell is held where its app
/// is (an app is never itself a cell, so this looks one step at most).
pub fn held(pid: u32) -> Option<PolicyMode> {
    if pid == 0 || HELD_COUNT.load(Ordering::Acquire) == 0 {
        return None;
    }
    let mut tag = entry_of(pid)?;
    if tag & FOLLOWS_APP != 0 {
        tag = entry_of((tag >> 3) as u32).filter(|t| t & FOLLOWS_APP == 0)?;
    }
    Some(if tag == HELD_PERFORMANCE { PolicyMode::Performance } else { PolicyMode::Security })
}

/// Cell `pid` runs in its app's mode, whatever that is now or becomes
/// (until `hold(pid, None)`, which reaping does). Err if the table is full.
pub fn follow_app(pid: u32, app: u32) -> Result<(), &'static str> {
    if pid == 0 || app == 0 || app as u64 >= 1 << 29 {
        return Err("no such program");
    }
    let _g = HOLD_LOCK.lock();
    let entry = pid as u64 | (FOLLOWS_APP | (app as u64) << 3) << 32;
    if let Some(slot) = HELD.iter().find(|s| {
        let e = s.load(Ordering::Relaxed);
        e != 0 && e as u32 == pid
    }) {
        if slot.load(Ordering::Relaxed) >> 32 == HELD_PERFORMANCE {
            HELD_PERF.fetch_sub(1, Ordering::AcqRel);
        }
        slot.store(entry, Ordering::Release);
        return Ok(());
    }
    let free = HELD.iter().position(|s| s.load(Ordering::Relaxed) == 0).ok_or("too many programs are held in a mode of their own")?;
    HELD_COUNT.fetch_add(1, Ordering::AcqRel);
    HELD[free].store(entry, Ordering::Release);
    Ok(())
}

/// The mode program `pid` runs in: its own if held, else the system's
/// (pid 0, the kernel's own work, always the system's).
pub fn mode_of(pid: u32) -> PolicyMode {
    held(pid).unwrap_or_else(system)
}

/// Is program `pid` in Performance Mode?
pub fn performance_of(pid: u32) -> bool {
    mode_of(pid) == PolicyMode::Performance
}

/// Is the program running on this CPU in Performance Mode? (A kernel
/// thread: the system's mode, unless it is acting for a program,
/// kthread::acting_for.) With nothing held this reads one flag; otherwise it
/// takes this CPU's scheduler lock briefly (kthread::current_user), so an
/// interrupt handler may call it only where that lock can't be held under
/// it: the timer's ring-3 path, a fault on user memory.
pub fn performance_here() -> bool {
    if HELD_COUNT.load(Ordering::Acquire) == 0 {
        return performance();
    }
    performance_of(crate::sched::kthread::mode_pid())
}

/// Does anything run in Performance Mode (the system, or a program held in
/// it)? The disk cache keeps its Performance size while it does, so a held
/// program's written-back sectors aren't squeezed out at once.
pub fn any_performance() -> bool {
    performance() || HELD_PERF.load(Ordering::Acquire) != 0
}

/// Hold `pid` in `mode`, or (None) let it follow the system's mode again.
/// Err if the table is full. Callers (native::mode) do what the change
/// means for the program; this only records it.
pub fn hold(pid: u32, mode: Option<PolicyMode>) -> Result<(), &'static str> {
    if pid == 0 {
        return Err("the kernel always runs in the system's mode");
    }
    let _g = HOLD_LOCK.lock();
    let at = HELD.iter().position(|s| {
        let e = s.load(Ordering::Relaxed);
        e != 0 && e as u32 == pid
    });
    let old = at.map(|i| HELD[i].load(Ordering::Relaxed) >> 32);
    match (at, mode) {
        (Some(i), Some(m)) => HELD[i].store(pid as u64 | code(m) << 32, Ordering::Release),
        (Some(i), None) => {
            HELD[i].store(0, Ordering::Release);
            HELD_COUNT.fetch_sub(1, Ordering::AcqRel);
        }
        (None, Some(m)) => {
            let free = HELD.iter().position(|s| s.load(Ordering::Relaxed) == 0)
                .ok_or("too many programs are held in a mode of their own")?;
            // Count first: a reader that sees the entry also sees the count.
            HELD_COUNT.fetch_add(1, Ordering::AcqRel);
            HELD[free].store(pid as u64 | code(m) << 32, Ordering::Release);
        }
        (None, None) => {}
    }
    let new = mode.map(code);
    if old == Some(HELD_PERFORMANCE) && new != Some(HELD_PERFORMANCE) {
        HELD_PERF.fetch_sub(1, Ordering::AcqRel);
    } else if old != Some(HELD_PERFORMANCE) && new == Some(HELD_PERFORMANCE) {
        HELD_PERF.fetch_add(1, Ordering::AcqRel);
    }
    Ok(())
}

/// Every hold, as (pid, mode); a cell whose app is held, as its app.
pub fn holds() -> alloc::vec::Vec<(u32, PolicyMode)> {
    HELD.iter()
        .map(|s| s.load(Ordering::Acquire))
        .filter(|&e| e != 0)
        .filter_map(|e| held(e as u32).map(|m| (e as u32, m)))
        .collect()
}

pub fn mode_name(mode: PolicyMode) -> &'static str {
    match mode {
        PolicyMode::Security => "Security",
        PolicyMode::Performance => "Performance",
    }
}
