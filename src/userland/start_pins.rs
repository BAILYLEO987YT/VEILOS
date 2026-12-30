//! What the user pinned to the Start menu: programs, files and folders,
//! with "Pin to Start" on a File Manager's or the desktop's menu. Kept per
//! user, one path a line, in `<home>/startmenu.cfg` (as Quick Access keeps
//! `quickaccess.cfg`).
//!
//! The shell lists them (SHELL.VSH reads `pins()`, and rebuilds its list
//! when told `pins_changed`: after a pin or unpin, and at sign-in).

use alloc::string::String;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicBool, Ordering};
use spin::Mutex;
use crate::fs::vfs::VFS;
use crate::userland::apps::join_in;
use crate::userland::recycle;

/// At most this many: the menu has to fit on the screen.
const MAX_PINS: usize = 12;
const FILE: &str = "startmenu.cfg";
const HEADER: &str = "VSM1";

/// The pins, and whose home they were read from.
static PINS: Mutex<Option<(String, Vec<String>)>> = Mutex::new(None);
/// The list changed: the shell rebuilds its menu (vsh::shell::pump).
static CHANGED: AtomicBool = AtomicBool::new(false);

/// The signed-in user's pins (read from their home the first time, and
/// again for another user). None signed in: none.
pub fn pinned() -> Vec<String> {
    let Some(home) = recycle::home() else { return Vec::new() };
    if let Some((h, list)) = PINS.lock().as_ref() {
        if *h == home {
            return list.clone();
        }
    }
    let list: Vec<String> = VFS
        .read_file(&join_in(&home, FILE))
        .ok()
        .and_then(|b| String::from_utf8(b).ok())
        .map(|text| {
            let mut lines = text.lines();
            if lines.next() != Some(HEADER) {
                return Vec::new();
            }
            lines.filter(|l| l.starts_with('/')).take(MAX_PINS).map(String::from).collect()
        })
        .unwrap_or_default();
    *PINS.lock() = Some((home, list.clone()));
    list
}

pub fn is_pinned(path: &str) -> bool {
    pinned().iter().any(|p| p.eq_ignore_ascii_case(path))
}

/// Someone signed in or out: the shell's list is for someone else now.
pub fn mark_changed() {
    CHANGED.store(true, Ordering::Release);
}

/// Has the list changed since this was last asked? (vsh::shell::pump)
pub fn take_changed() -> bool {
    CHANGED.swap(false, Ordering::AcqRel)
}

fn save(list: Vec<String>) -> bool {
    let Some(home) = recycle::home() else { return false };
    let mut text = String::from(HEADER);
    text.push('\n');
    for p in &list {
        text.push_str(p);
        text.push('\n');
    }
    let ok = VFS.write_file(&join_in(&home, FILE), text.as_bytes()).is_ok();
    if ok {
        *PINS.lock() = Some((home, list));
        mark_changed();
    } else {
        crate::gui::desktop::notify(crate::gui::desktop::NotifCategory::Warning, "Start",
            "The Start menu couldn't be saved: your home folder can't be written");
    }
    ok
}

/// Pin `path` to the Start menu (at the end).
pub fn pin(path: &str) {
    let mut list = pinned();
    if list.iter().any(|p| p.eq_ignore_ascii_case(path)) {
        return;
    }
    if list.len() >= MAX_PINS {
        crate::gui::desktop::notify(crate::gui::desktop::NotifCategory::Warning, "Start",
            &alloc::format!("The Start menu holds {} pins. Unpin one first.", MAX_PINS));
        return;
    }
    list.push(String::from(path));
    save(list);
}

pub fn unpin(path: &str) {
    let mut list = pinned();
    let before = list.len();
    list.retain(|p| !p.eq_ignore_ascii_case(path));
    if list.len() != before {
        save(list);
    }
}

/// A pin's label: its name, without the extension for a program
/// ("notepad.exe": "notepad"), as Windows shows a program's shortcut.
pub fn label_of(path: &str) -> String {
    // An installed app's program: the app's name (native::package).
    if let Some(name) = crate::native::package::label_for(path) {
        return name;
    }
    let name = match path.trim_end_matches('/').rsplit('/').next() {
        Some(n) if !n.is_empty() => n,
        _ => "/",
    };
    let name = crate::gui::shortcuts::shown_name(name, false);
    let lower = name.to_ascii_lowercase();
    if (lower.ends_with(".exe") || lower.ends_with(".com")) && name.len() > 4 {
        return String::from(&name[..name.len() - 4]);
    }
    String::from(name)
}

/// "Pin to Start" or "Unpin from Start" for `path` on a menu, if signed in.
pub fn menu_item(path: String) -> Option<crate::gui::desktop::ContextMenuItem> {
    recycle::home()?;
    use crate::gui::desktop::ContextAction as A;
    let (label, action) = if is_pinned(&path) {
        ("Unpin from Start", A::UnpinStart(path))
    } else {
        ("Pin to Start", A::PinStart(path))
    };
    Some(crate::gui::desktop::ContextMenuItem { label: String::from(label), action, enabled: true })
}
