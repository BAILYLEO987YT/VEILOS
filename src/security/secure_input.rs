//! Secure input (sec.input, NATIVE_ABI_DESIGN.md §10): while a password is
//! being typed, no other program sees the keys or the field.
//!
//! Secure input is on while the focused window's keyboard focus is in
//!
//! - a native app's `secure` field (gui/ui_runtime.rs), with sec.input in
//!   force for the app (native/ui.rs `secure_focus`), or
//! - a Windows program's password edit (user32's ES_PASSWORD edit control
//!   reports its focus with VEIL_USER_SECURE: nt/user.rs `secure_focus`).
//!   Every Windows program has this: it needs no grant.
//! - the desktop's own: the box for a Wi-Fi password (gui/wifi_panel.rs), or
//!   a built-in window's `secure` field (Settings, for a new account's). The
//!   owner is then DESKTOP, no process.
//!
//! The process whose field it is is the *owner*. While it's on:
//!
//! - GetAsyncKeyState (VEIL_USER_QUERY) shows other programs the keys as
//!   they were when it came on (nt/user.rs keeps a second table), so the
//!   keys can't be polled. Key messages only ever go to the focused window.
//! - The user's VSH scripts get no `key_event` (main.rs).
//! - No other program's window takes the focus: a new window opens behind
//!   the focused one (desktop.rs `open`), and ShowWindow/SetForegroundWindow
//!   from another program shows a window without focusing it.
//! - No other program moves, resizes, maximizes or hides the owner's
//!   Windows windows, or posts to them or its threads (nt/user.rs
//!   `refuse_while_secure`, `post`): a posted WM_CLOSE or WM_SYSCOMMAND
//!   would have the owner's own user32 close or minimize the window.
//! - Print Screen covers a native app's `secure` and `private` elements
//!   (gui/screenshot.rs).
//!
//! The GUI task calls `refresh` before each key and each frame, so the
//! state is right for every key it hands out.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicU32, Ordering};
use spin::Mutex;

/// The owner while the desktop itself takes a password: no process's pid.
pub const DESKTOP: u32 = u32::MAX;

/// The owner's pid (0: secure input is off).
static OWNER: AtomicU32 = AtomicU32::new(0);
/// The owner's desktop window.
static WINDOW: AtomicU32 = AtomicU32::new(0);

/// Refusals for the security log, written by `refresh` (the GUI task, with
/// nothing locked: a refusal is found with DESKTOP_WM held).
static PENDING: Mutex<Vec<String>> = Mutex::new(Vec::new());
/// The programs refused since secure input last came on: each is logged
/// once, not for every try.
static REFUSED: Mutex<Vec<u32>> = Mutex::new(Vec::new());

/// The process whose secure field has the keyboard, if one does.
pub fn owner() -> Option<u32> {
    match OWNER.load(Ordering::Acquire) {
        0 => None,
        p => Some(p),
    }
}

/// Is secure input on?
pub fn on() -> bool {
    owner().is_some()
}

/// May process `pid` read the live key state? Not while another program's
/// secure field has the keyboard.
pub fn may_read_keys(pid: u32) -> bool {
    owner().is_none_or(|o| o == pid)
}

/// May a window of process `pid` (0: the desktop's own, opened by the user)
/// take the focus? Not while another program's secure field has it.
pub fn may_take_focus(pid: u32) -> bool {
    pid == 0 || owner().is_none_or(|o| o == pid)
}

/// Process `pid` was kept from `what` (the focus, ...): the kernel log
/// every time, the security log once while secure input stays on.
pub fn refused(pid: u32, what: &str) {
    let owner = OWNER.load(Ordering::Acquire);
    crate::serial_println!("[SECURE] pid {}: {} refused (pid {} is taking a password)", pid, what, owner);
    let mut r = REFUSED.lock();
    if !r.contains(&pid) {
        r.push(pid);
        PENDING.lock().push(format!("sec.input: {} {} refused while pid {} took a password", process_name(pid), what, owner));
    }
}

fn process_name(pid: u32) -> String {
    let name = crate::sched::process::PROCESSOR
        .try_lock()
        .and_then(|p| p.find(pid).map(|p| p.name.clone()))
        .unwrap_or_default();
    if name.is_empty() {
        format!("pid {}", pid)
    } else {
        format!("{} (pid {})", name, pid)
    }
}

/// Work out who has secure input now (the GUI task: before each key and
/// each frame, with nothing locked).
pub fn refresh() {
    let focused = crate::gui::desktop::DESKTOP_WM.lock().focused_id;
    let now = focused.and_then(|id| {
        // A window's lock before DESKTOP_WM (native/ui.rs): it's let go.
        crate::native::ui::secure_focus(id).or_else(|| crate::nt::user::secure_focus(id)).map(|pid| (pid, id))
    });
    let now = if crate::gui::wifi_panel::taking_password() { Some((DESKTOP, 0)) } else { now };
    let (pid, window) = now.unwrap_or((0, 0));
    let was = OWNER.swap(pid, Ordering::AcqRel);
    let was_window = WINDOW.swap(window, Ordering::AcqRel);
    if was != pid || was_window != window {
        if pid == 0 {
            // Other programs see the keys again from here on.
            crate::nt::user::thaw_keys();
            crate::serial_println!("[SECURE] off (pid {} window {})", was, was_window);
        } else {
            crate::serial_println!("[SECURE] on: pid {} window {}", pid, window);
        }
        REFUSED.lock().clear();
    }
    let lines = core::mem::take(&mut *PENDING.lock());
    for l in lines {
        crate::security::access::seclog(&l);
    }
}
