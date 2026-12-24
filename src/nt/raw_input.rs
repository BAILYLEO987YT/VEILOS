//! Raw input for Windows programs (nt_abi::raw_input, read by dinput8.dll):
//! the last key and mouse events as the devices sent them, and the mouse
//! kept for one program (DirectInput's exclusive level).
//!
//! What a program may read is what GetAsyncKeyState already shows it: every
//! key while the desktop is up, but not those going into another program's
//! password field (security::secure_input), and none from the sign-in and
//! lock screens.

use core::sync::atomic::{AtomicU32, AtomicU64, AtomicU8, Ordering};

use nt_abi::status;
use nt_abi::raw_input::{Batch, Event, BATCH, GRAB_KEYS, GRAB_MOUSE, GRAB_MS, GRAB_WIN_KEY, KEY, MOUSE};
use spin::Mutex;

const RING: usize = 1024;

struct Log {
    /// The next event's number; event `n` is at `n % RING`.
    next: u32,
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

/// A key went down or up (nt::user::key_event, for every key).
pub fn key(scan: u32, ext: bool, down: bool) {
    use crate::gui::desktop::{DesktopPhase, DESKTOP_PHASE};
    let code = (scan as u8 & 0x7F) | (ext as u8) << 7;
    // The sign-in and lock screens' keys aren't anyone's; a release still
    // counts, for a key held as the screen was locked.
    if down && DESKTOP_PHASE.load(Ordering::Acquire) != DesktopPhase::Desktop as u8 {
        return;
    }
    let owner = crate::security::secure_input::owner().unwrap_or(0);
    let (word, bit) = (code as usize / 32, 1u32 << (code % 32));
    with_log(|l| {
        // The keyboard's own repeats, and releases of keys not seen pressed.
        if (l.keys[word] & bit != 0) == down {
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
        with_log(|l| l.push(Event { kind: MOUSE, buttons, dx, dy, wheel, ..Default::default() }, 0));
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
    use crate::gui::desktop::{DesktopPhase, DESKTOP_PHASE, DESKTOP_WM};
    if DESKTOP_PHASE.load(Ordering::Acquire) != DesktopPhase::Desktop as u8 {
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
    if !crate::nt::file::ptr_ok(out, core::mem::size_of::<Batch>()) {
        return status::ACCESS_VIOLATION;
    }
    let mut b = Batch {
        next: 0, count: 0, lost: 0, focused: focused(pid) as u32, now: now() as u32,
        buttons: BUTTONS.load(Ordering::Acquire) as u32, keys: [0; 8], events: [Event::default(); BATCH],
    };
    with_log(|l| {
        b.keys = if l.secret == pid { l.keys } else { l.shown };
        let mut at = since;
        // More behind than the log holds (or a number never given out).
        let behind = l.next.wrapping_sub(since);
        if from_now {
            at = l.next;
        } else if behind as usize > RING {
            at = l.next.wrapping_sub(RING as u32);
            b.lost = behind - RING as u32;
        }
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
