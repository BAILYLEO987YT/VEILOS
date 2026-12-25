//! Raw input for Windows programs (nt_abi::raw_input, read by dinput8.dll):
//! the last key and mouse events as the devices sent them, and the mouse
//! kept for one program (DirectInput's exclusive level).
//!
//! What a program may read is what GetAsyncKeyState already shows it: every
//! key while the desktop is up, but not those going into another program's
//! password field (security::secure_input), and nothing from the sign-in and
//! lock screens. GetAsyncKeyState has no past, and neither has this for a
//! program that asks: it gets events from its first question on, whatever
//! number it names, and the log is wiped when the screen is locked or the
//! user signs out (`forget`).

use core::sync::atomic::{AtomicU32, AtomicU64, AtomicU8, Ordering};

use nt_abi::status;
use nt_abi::raw_input::{Batch, Event, BATCH, GRAB_KEYS, GRAB_MOUSE, GRAB_MS, GRAB_WIN_KEY, KEY, MOUSE};
use spin::Mutex;

const RING: usize = 1024;

struct Log {
    /// The next event's number; event `n` is at `n % RING`.
    next: u32,
    /// The oldest event kept: those before it were wiped.
    first: u32,
    events: [Event; RING],
    /// For a key typed into a password field, the only process that may
    /// read it (0: anyone).
    only: [u32; RING],
    /// The keys down, and as programs other than `secret` see them.
    keys: [u32; 8],
    shown: [u32; 8],
    /// Whose password field had the keyboard last (0: none has).
    secret: u32,
}

/// Taken with interrupts off: the PS/2 mouse writes it from its interrupt.
static LOG: Mutex<Log> = Mutex::new(Log {
    next: 1,
    first: 1,
    events: [Event { time: 0, seq: 0, kind: 0, code: 0, down: 0, buttons: 0, dx: 0, dy: 0, wheel: 0 }; RING],
    only: [0; RING],
    keys: [0; 8],
    shown: [0; 8],
    secret: 0,
});

static BUTTONS: AtomicU8 = AtomicU8::new(0);
/// What a program keeps to itself (GRAB_* bits), until when (ms), and which
/// program.
static GRAB_WHAT: AtomicU32 = AtomicU32::new(0);
static GRAB_UNTIL: AtomicU64 = AtomicU64::new(0);
static GRAB_PID: AtomicU32 = AtomicU32::new(0);
/// Buttons pressed while the mouse was kept: the desktop doesn't see them
/// until they've been let go, so the end of a grab isn't a click.
static HIDDEN: AtomicU8 = AtomicU8::new(0);
/// The process whose window had the keyboard when last asked.
static FOCUS: AtomicU32 = AtomicU32::new(0);

fn now() -> u64 {
    crate::arch::interrupts::TICKS.load(Ordering::Relaxed)
}

fn with_log<R>(f: impl FnOnce(&mut Log) -> R) -> R {
    x86_64::instructions::interrupts::without_interrupts(|| f(&mut LOG.lock()))
}

impl Log {
    fn push(&mut self, mut e: Event, only: u32) {
        e.seq = self.next;
        e.time = now() as u32;
        let i = self.next as usize % RING;
        self.events[i] = e;
        self.only[i] = only;
        self.next = self.next.wrapping_add(1);
    }
}

/// Is the desktop up, not the sign-in or lock screen? What happens on those
/// isn't any program's. Asked with the log held, so that nothing is added
/// after `forget`, which comes once the desktop is gone.
fn desktop() -> bool {
    use crate::gui::desktop::{DesktopPhase, DESKTOP_PHASE};
    DESKTOP_PHASE.load(Ordering::Acquire) == DesktopPhase::Desktop as u8
}

/// The screen was locked or the user signed out (DESKTOP_PHASE says so
/// already): nobody reads any more what was typed until now. Keys still held
/// were last seen here; their releases aren't reported.
pub fn forget() {
    with_log(|l| {
        l.first = l.next;
        l.events.fill(Event::default());
        l.only.fill(0);
        l.keys = [0; 8];
        l.shown = [0; 8];
        l.secret = 0;
    });
}

/// A key went down or up (nt::user::key_event, for every key).
pub fn key(scan: u32, ext: bool, down: bool) {
    let code = (scan as u8 & 0x7F) | (ext as u8) << 7;
    let owner = crate::security::secure_input::owner().unwrap_or(0);
    let (word, bit) = (code as usize / 32, 1u32 << (code % 32));
    with_log(|l| {
        // The keyboard's own repeats, and releases of keys not seen pressed.
        if !desktop() || (l.keys[word] & bit != 0) == down {
            return;
        }
        if owner != 0 {
            l.secret = owner;
        }
        // A release goes to those who saw the press, wherever the keyboard
        // has gone since.
        let open = if down { owner == 0 } else { l.shown[word] & bit != 0 };
        l.keys[word] ^= bit;
        if open {
            l.shown[word] ^= bit;
        }
        let only = if open { 0 } else { l.secret };
        l.push(Event { kind: KEY, code, down: down as u8, ..Default::default() }, only);
    });
}

/// The mouse moved, or its buttons or wheel did: `dy` down, `wheel` away
/// from the user. True if a program has the mouse to itself: the pointer
/// isn't to move, and the buttons aren't clicks. May be in an interrupt.
pub fn mouse(dx: i32, dy: i32, buttons: u8, wheel: i32) -> bool {
    if BUTTONS.swap(buttons, Ordering::AcqRel) != buttons || dx != 0 || dy != 0 || wheel != 0 {
        with_log(|l| {
            if desktop() {
                l.push(Event { kind: MOUSE, buttons, dx, dy, wheel, ..Default::default() }, 0);
            }
        });
    }
    let kept = kept(GRAB_MOUSE);
    if kept {
        HIDDEN.store(buttons, Ordering::Release);
    }
    kept
}

/// The buttons the desktop gets: those pressed for the program that kept
/// the mouse stay hidden until let go.
pub fn visible_buttons(buttons: u8) -> u8 {
    buttons & !HIDDEN.fetch_and(buttons, Ordering::AcqRel)
}

/// Does a window of process `pid` have the keyboard?
fn focused(pid: u32) -> bool {
    use crate::gui::desktop::DESKTOP_WM;
    if !desktop() {
        return false;
    }
    // Busy: as it was a moment ago.
    if let Some(id) = DESKTOP_WM.try_lock().map(|wm| wm.focused_id) {
        FOCUS.store(id.and_then(crate::nt::user::pid_of_window).unwrap_or(0), Ordering::Release);
    }
    FOCUS.load(Ordering::Acquire) == pid
}

/// READ for process `pid`.
pub fn read(pid: u32, since: u32, from_now: bool, out: u64) -> nt_abi::NtStatus {
    if !crate::nt::file::out_ok(out, core::mem::size_of::<Batch>()) {
        return status::ACCESS_VIOLATION;
    }
    let Some(process) = crate::sched::process::PROCESSOR.lock().find(pid) else { return status::ACCESS_DENIED };
    let mut b = Batch {
        next: 0, count: 0, lost: 0, focused: focused(pid) as u32, now: now() as u32,
        buttons: if desktop() { BUTTONS.load(Ordering::Acquire) as u32 } else { 0 }, keys: [0; 8], events: [Event::default(); BATCH],
    };
    with_log(|l| {
        b.keys = if l.secret == pid { l.keys } else { l.shown };
        // Its first question: the log starts here for it.
        const ASKED: u64 = 1 << 32;
        let start = match process.raw_input_start.load(Ordering::Relaxed) {
            0 => {
                process.raw_input_start.store(ASKED | l.next as u64, Ordering::Relaxed);
                l.next
            }
            s => s as u32,
        };
        // How far behind it is, but not from before its start (nor by a
        // number never given out), and how much of that is still here.
        let behind = if from_now { 0 } else { l.next.wrapping_sub(since).min(l.next.wrapping_sub(start)) };
        let here = behind.min(RING as u32).min(l.next.wrapping_sub(l.first));
        b.lost = behind - here;
        let mut at = l.next.wrapping_sub(here);
        while at != l.next && (b.count as usize) < BATCH {
            let i = at as usize % RING;
            at = at.wrapping_add(1);
            if l.only[i] != 0 && l.only[i] != pid {
                continue;
            }
            b.events[b.count as usize] = l.events[i];
            b.count += 1;
        }
        b.next = at;
    });
    unsafe { core::ptr::write_unaligned(out as *mut Batch, b) };
    status::SUCCESS
}

/// Does a program keep `what` to itself now?
fn kept(what: u32) -> bool {
    GRAB_WHAT.load(Ordering::Acquire) & what != 0 && now() < GRAB_UNTIL.load(Ordering::Acquire)
}

/// Process `pid`'s window has the keyboard and the program reads it itself:
/// the window gets no key messages.
pub fn keys_kept(pid: u32) -> bool {
    kept(GRAB_KEYS) && GRAB_PID.load(Ordering::Acquire) == pid
}

/// A program has the mouse to itself: the pointer isn't shown.
pub fn mouse_kept() -> bool {
    kept(GRAB_MOUSE)
}

/// The Windows key is off, for the program in front.
pub fn win_key_off() -> bool {
    kept(GRAB_WIN_KEY)
}

/// GRAB for process `pid`: what of `what` is its now.
pub fn grab(pid: u32, what: u32) -> u32 {
    if what != 0 && focused(pid) {
        GRAB_PID.store(pid, Ordering::Release);
        GRAB_WHAT.store(what, Ordering::Release);
        GRAB_UNTIL.store(now() + GRAB_MS, Ordering::Release);
        return what;
    }
    if GRAB_PID.load(Ordering::Acquire) == pid {
        GRAB_WHAT.store(0, Ordering::Release);
    }
    0
}
