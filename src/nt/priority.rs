//! Thread and process priorities, as Windows has them: a process has a class,
//! a thread a priority within it, and the two give the level the scheduler
//! goes by (sched/kthread.rs). A thread that plays sound can ask for more
//! (avrt.dll's AvSetMmThreadCharacteristics), whatever its process's class.

use alloc::sync::Arc;
use core::sync::atomic::{AtomicI32, AtomicU64, AtomicU8, Ordering};

use nt_abi::{priority, status, NtStatus};

use crate::nt::file::ptr_ok;
use crate::nt::objects::KernelObjectRef;
use crate::nt::process::{object_or_self, ThreadObj};
use crate::sched::kthread;
use crate::sched::process::Process;

/// THREAD_PRIORITY_TIME_CRITICAL; the other end, THREAD_PRIORITY_IDLE, is its
/// negative.
const TIME_CRITICAL: i32 = 15;

/// What a thread asked for.
pub struct Priority {
    /// Within its process's class: -2 to 2, or one of the ends.
    within: AtomicI32,
    /// The level it has for playing sound, instead (0: none).
    media: AtomicU8,
}

impl Priority {
    pub const fn new() -> Self {
        Priority { within: AtomicI32::new(0), media: AtomicU8::new(0) }
    }

    /// What NtQueryInformationThread gives as its BasePriority: the ends are
    /// one further out there.
    pub fn base(&self) -> i32 {
        let p = self.within.load(Ordering::Relaxed);
        if p.abs() == TIME_CRITICAL { p + p.signum() } else { p }
    }
}

/// The level of a normal thread of a process of `class`.
fn class_level(class: u8) -> u8 {
    match class {
        priority::IDLE => 4,
        priority::BELOW_NORMAL => 6,
        priority::ABOVE_NORMAL => 10,
        priority::HIGH => 13,
        _ => kthread::NORMAL_LEVEL,
    }
}

/// The level `thread` runs at.
pub fn level(process: &Process, thread: &ThreadObj) -> u8 {
    let media = thread.priority.media.load(Ordering::Relaxed);
    if media != 0 {
        return media;
    }
    match thread.priority.within.load(Ordering::Relaxed) {
        TIME_CRITICAL => kthread::TOP_LEVEL,
        p if p == -TIME_CRITICAL => 1,
        p => (class_level(process.priority_class.load(Ordering::Relaxed)) as i32 + p) as u8,
    }
}

/// Have the scheduler go by what `thread` asked for (nothing, if it hasn't
/// started: starting it does this too).
pub fn apply(process: &Process, thread: &ThreadObj) {
    kthread::set_level(thread.kthread.load(Ordering::Acquire), level(process, thread));
}

/// A new process's class, by its creation flags and its parent's: normal,
/// unless told, or the parent is below that.
pub fn class_for_child(flags: u32, parent: u8) -> u8 {
    for (flag, class) in priority::FLAGS {
        if flags & flag != 0 {
            return without_privilege(class);
        }
    }
    if matches!(parent, priority::IDLE | priority::BELOW_NORMAL) { parent } else { priority::NORMAL }
}

/// The real-time class needs a privilege no program here has; Windows gives
/// the high one instead.
fn without_privilege(class: u8) -> u8 {
    if class == priority::REALTIME { priority::HIGH } else { class }
}

/// NtSetInformationThread(handle, class, info*, length).
pub fn set_thread(proc: &Arc<Process>, h: u64, class: u32, info: u64, length: u32) -> NtStatus {
    let Some(KernelObjectRef::Thread(t)) = object_or_self(proc, h) else { return status::INVALID_HANDLE };
    if class == nt_abi::token::THREAD_IMPERSONATION {
        return if length == 8 { crate::security::token::impersonate(proc, &t, info) } else { status::INFO_LENGTH_MISMATCH };
    }
    if !matches!(class, priority::THREAD_BASE_PRIORITY | priority::THREAD_MEDIA) {
        // Hints (power throttling, memory and I/O priorities) and names, which
        // nothing here goes by: taken, and said once each.
        static SAID: AtomicU64 = AtomicU64::new(0);
        if SAID.fetch_or(1 << (class & 63), Ordering::Relaxed) & 1 << (class & 63) == 0 {
            crate::serial_println!("[NT] pid {}: NtSetInformationThread class {} is taken and not kept", proc.pid, class);
        }
        return status::SUCCESS;
    }
    if length != 4 {
        return status::INFO_LENGTH_MISMATCH;
    }
    if !ptr_ok(info, 4) {
        return status::ACCESS_VIOLATION;
    }
    let value = unsafe { core::ptr::read_unaligned(info as *const i32) };
    if class == priority::THREAD_MEDIA {
        if value != 0 && !(kthread::NORMAL_LEVEL as i32..=kthread::TOP_LEVEL as i32).contains(&value) {
            return status::INVALID_PARAMETER;
        }
        t.priority.media.store(value as u8, Ordering::Relaxed);
    } else {
        let within = match value {
            -2..=2 => value,
            // The ends: one further out than SetThreadPriority's.
            16 => TIME_CRITICAL,
            -16 => -TIME_CRITICAL,
            _ => return status::INVALID_PARAMETER,
        };
        t.priority.within.store(within, Ordering::Relaxed);
    }
    let owner = if t.pid == proc.pid { Some(proc.clone()) } else { crate::sched::process::PROCESSOR.lock().find(t.pid) };
    if let Some(owner) = owner {
        apply(&owner, &t);
    }
    status::SUCCESS
}

/// NtSetInformationProcess(handle, ProcessPriorityClass, info*, length): a
/// PROCESS_PRIORITY_CLASS, whether it's in the foreground (which isn't taken
/// from programs here) and its class.
pub fn set_process(proc: &Arc<Process>, h: u64, class: u32, info: u64, length: u32) -> NtStatus {
    let Some(KernelObjectRef::Process(p)) = object_or_self(proc, h) else { return status::INVALID_HANDLE };
    if class == nt_abi::mitigation::CLASS {
        // A process's own, and only by itself: whoever starts it says the rest.
        if p.pid != proc.pid {
            return status::ACCESS_DENIED;
        }
        if length != 8 {
            return status::INFO_LENGTH_MISMATCH;
        }
        if !ptr_ok(info, 8) {
            return status::ACCESS_VIOLATION;
        }
        let [which, flags] = unsafe { core::ptr::read_unaligned(info as *const [u32; 2]) };
        return crate::security::mitigation::set(&p, which as usize, flags).err().unwrap_or(status::SUCCESS);
    }
    if class != priority::PROCESS_PRIORITY_CLASS {
        // As for threads: hints (error mode, memory and I/O priority).
        static SAID: AtomicU64 = AtomicU64::new(0);
        if SAID.fetch_or(1 << (class & 63), Ordering::Relaxed) & 1 << (class & 63) == 0 {
            crate::serial_println!("[NT] pid {}: NtSetInformationProcess class {} is taken and not kept", proc.pid, class);
        }
        return status::SUCCESS;
    }
    if length != 2 {
        return status::INFO_LENGTH_MISMATCH;
    }
    if !ptr_ok(info, 2) {
        return status::ACCESS_VIOLATION;
    }
    let [_, wanted] = unsafe { *(info as *const [u8; 2]) };
    if !(priority::IDLE..=priority::ABOVE_NORMAL).contains(&wanted) {
        return status::INVALID_PARAMETER;
    }
    p.priority_class.store(without_privilege(wanted), Ordering::Relaxed);
    let threads = p.threads.lock().clone();
    for t in threads {
        apply(&p, &t);
    }
    status::SUCCESS
}
