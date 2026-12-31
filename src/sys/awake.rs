// =============================================================================
// VEILOS: what keeps the PC awake with nobody at the keyboard
// =============================================================================
//
// A program that plays a film, or is busy with something long, says so, and
// neither the idle lock (security/users.rs) nor sleep (net/mesh_sleep.rs)
// interrupts it. Windows programs have two ways, and both end up here:
//
//   SetThreadExecutionState   what the calling thread needs from now on, until
//                             it says otherwise or ends; or, without
//                             ES_CONTINUOUS, as if someone had touched the PC
//   PowerCreateRequest, -Set, -Clear
//                             a request with a reason, held by a handle: gone
//                             once the last one closes, as when a program is
//                             ended
//
// Two things can be kept up: the display (a film: no lock, and no sleep
// either), and the system (a download: no sleep, but it may lock).
//
// Whoever has an idle timer counts from the last input or, if that's later,
// from `display_until` or `system_until`: now while something is held, and the
// moment it was let go of after that. So a film that ends leaves the full time
// before the lock, and not none. Locking by hand works whatever is held.

use alloc::format;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use nt_abi::{awake as abi, status, NtStatus};
use spin::Mutex;

use crate::nt::file::{out_ok, ptr_ok};
use crate::nt::objects::KernelObjectRef;
use crate::sched::process::Process;

/// One thing up: whether it's held now, and when it last was (TICKS, ms).
struct Kept {
    now: AtomicBool,
    until: AtomicU64,
}

impl Kept {
    const fn new() -> Kept {
        Kept { now: AtomicBool::new(false), until: AtomicU64::new(0) }
    }

    fn touch(&self) {
        self.until.fetch_max(ticks(), Ordering::Relaxed);
    }

    fn set(&self, held: bool) {
        // Touched first: a timer that looks in between finds one or the other.
        if self.now.load(Ordering::Acquire) {
            self.touch();
        }
        self.now.store(held, Ordering::Release);
    }

    fn until(&self) -> u64 {
        if self.now.load(Ordering::Acquire) { ticks() } else { self.until.load(Ordering::Relaxed) }
    }
}

static DISPLAY: Kept = Kept::new();
static SYSTEM: Kept = Kept::new();

struct Hold {
    /// The thread's id, or the request's number (`REQUESTS` and up).
    key: u64,
    pid: u32,
    display: bool,
    system: bool,
    why: String,
}

static HOLDS: Mutex<Vec<Hold>> = Mutex::new(Vec::new());

/// Requests are numbered from here, past every thread's id.
const REQUESTS: u64 = 1 << 32;

fn ticks() -> u64 {
    crate::arch::interrupts::TICKS.load(Ordering::Relaxed)
}

/// Until when something kept the display on: now, while it does.
pub fn display_until() -> u64 {
    DISPLAY.until()
}

/// The same for the system, which has to stay up for the display too.
pub fn system_until() -> u64 {
    SYSTEM.until().max(DISPLAY.until())
}

/// A film goes on: counts as someone touching the PC does. For what plays one
/// frame by frame (VEILOS's own viewer).
pub fn touch_display() {
    DISPLAY.touch();
}

/// Who keeps the PC up now, and why if they said, for a person to read.
pub fn holders() -> Vec<String> {
    let holds: Vec<(u32, String)> = HOLDS.lock().iter().map(|h| (h.pid, h.why.clone())).collect();
    holds
        .into_iter()
        .map(|(pid, why)| {
            let program = crate::sched::process::PROCESSOR.lock().find(pid).map(|p| p.name.clone()).unwrap_or_default();
            let program = program.rsplit(['/', '\\']).next().unwrap_or("");
            if why.is_empty() { String::from(program) } else { format!("{} ({})", program, why) }
        })
        .collect()
}

/// What `key` holds from now on; nothing takes it off the list.
fn hold(key: u64, pid: u32, display: bool, system: bool, why: &str) {
    let mut holds = HOLDS.lock();
    let at = holds.iter().position(|h| h.key == key);
    let was = at.map_or((false, false), |i| (holds[i].display, holds[i].system));
    if was == (display, system) {
        return;
    }
    match at {
        Some(i) if !display && !system => {
            holds.swap_remove(i);
        }
        Some(i) => (holds[i].display, holds[i].system) = (display, system),
        None => holds.push(Hold { key, pid, display, system, why: String::from(why) }),
    }
    // (Under the lock, so that two at once can't leave the wrong one.)
    DISPLAY.set(holds.iter().any(|h| h.display));
    SYSTEM.set(holds.iter().any(|h| h.system));
    drop(holds);
    let what = match (display, system) {
        (true, _) => "keeps the display on",
        (false, true) => "keeps the PC from sleeping",
        _ => "lets the PC rest again",
    };
    crate::serial_println!("[AWAKE] pid {} {}{}{}", pid, what, if why.is_empty() { "" } else { ": " }, why);
}

/// A thread has ended, and what it asked for with it.
pub fn thread_exited(tid: u32) {
    let pid = HOLDS.lock().iter().find(|h| h.key == tid as u64).map(|h| h.pid);
    if let Some(pid) = pid {
        hold(tid as u64, pid, false, false, "");
    }
}

// -----| SetThreadExecutionState |-----

/// NtSetThreadExecutionState(new, previous*).
pub fn set_thread(proc: &Process, new: u32, previous: u64) -> NtStatus {
    use abi::{AWAY_MODE, CONTINUOUS, DISPLAY as SHOW, SYSTEM as RUN, USER};
    let known = CONTINUOUS | AWAY_MODE | USER | SHOW | RUN;
    if new & !known != 0 || new & AWAY_MODE != 0 && new & CONTINUOUS == 0 {
        return status::INVALID_PARAMETER;
    }
    if !out_ok(previous, 4) {
        return status::ACCESS_VIOLATION;
    }
    let tid = crate::nt::user::current_tid();
    let was = HOLDS.lock().iter().find(|h| h.key == tid as u64).map_or(0, |h| (if h.display { SHOW } else { 0 }) | (if h.system { RUN } else { 0 }));
    if new & CONTINUOUS != 0 {
        hold(tid as u64, proc.pid, new & SHOW != 0, new & (RUN | AWAY_MODE) != 0, "");
    } else {
        if new & (SHOW | USER) != 0 {
            DISPLAY.touch();
        }
        if new & (RUN | USER) != 0 {
            SYSTEM.touch();
        }
    }
    unsafe { (previous as *mut u32).write_unaligned(CONTINUOUS | was) };
    status::SUCCESS
}

// -----| PowerCreateRequest |-----

/// What a power request's handles refer to.
pub struct PowerRequest {
    key: u64,
    pid: u32,
    why: String,
    /// How often each kind was set and not yet cleared.
    set: Mutex<[u32; abi::KINDS]>,
}

impl Drop for PowerRequest {
    fn drop(&mut self) {
        hold(self.key, self.pid, false, false, &self.why);
    }
}

impl PowerRequest {
    fn change(&self, kind: usize, on: bool) -> NtStatus {
        let mut set = self.set.lock();
        let Some(count) = set.get_mut(kind) else { return status::INVALID_PARAMETER };
        let Some(n) = (if on { count.checked_add(1) } else { count.checked_sub(1) }) else { return status::INVALID_PARAMETER };
        *count = n;
        let system = [abi::KIND_SYSTEM, abi::KIND_AWAY_MODE, abi::KIND_EXECUTION].iter().any(|&k| set[k as usize] > 0);
        hold(self.key, self.pid, set[abi::KIND_DISPLAY as usize] > 0, system, &self.why);
        status::SUCCESS
    }
}

/// The reason a program gave: up to 128 characters of UTF-16, ended by a 0.
fn reason(at: u64) -> String {
    let mut text = Vec::new();
    while at != 0 && text.len() < 128 {
        let a = at + 2 * text.len() as u64;
        if !ptr_ok(a, 2) {
            break;
        }
        match unsafe { (a as *const u16).read_unaligned() } {
            0 => break,
            u => text.push(u),
        }
    }
    String::from_utf16_lossy(&text).chars().map(|c| if c.is_control() { ' ' } else { c }).collect()
}

/// VEIL_POWER_REQUEST(op, a, b): nt_abi::awake.
pub fn call(proc: &Arc<Process>, op: u64, a: u64, b: u64) -> NtStatus {
    static NEXT: AtomicU64 = AtomicU64::new(REQUESTS);
    match op {
        abi::CREATE => {
            if !out_ok(b, 8) {
                return status::ACCESS_VIOLATION;
            }
            let request = PowerRequest { key: NEXT.fetch_add(1, Ordering::Relaxed), pid: proc.pid, why: reason(a), set: Mutex::new([0; abi::KINDS]) };
            let handle = proc.handles.lock().allocate_ref(KernelObjectRef::PowerRequest(Arc::new(request)), 0x001F_0003, crate::nt::objects::HANDLE_NO_INHERIT);
            unsafe { (b as *mut u64).write_unaligned(handle as u64) };
            status::SUCCESS
        }
        abi::SET | abi::CLEAR => match crate::nt::process::object(proc, a) {
            Some(KernelObjectRef::PowerRequest(r)) => r.change(b as u32 as usize, op == abi::SET),
            Some(_) => status::OBJECT_TYPE_MISMATCH,
            None => status::INVALID_HANDLE,
        },
        _ => status::INVALID_PARAMETER,
    }
}
