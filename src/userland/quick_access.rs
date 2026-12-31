//! Quick Access: the places a File Manager's sidebar lists. Home, the
//! Desktop, the folders the user pinned there, the Recycle Bin, and each
//! disk. Pinned folders are kept per user, one path a line, in
//! `<home>/quickaccess.cfg` (as the clipboard keeps `clipboard.dat`).

use alloc::string::String;
use alloc::vec::Vec;
use spin::Mutex;
use crate::fs::vfs::VFS;
use crate::userland::apps::join_in;
use crate::userland::recycle;

/// What to call the volume mounted at `path`: "USB drive (32 GB)".
pub fn volume_name(path: &str) -> String {
    if path == "/" {
        return String::from("System disk");
    }
    match crate::fs::block::volume_about(path) {
        Some((what, bytes)) => alloc::format!("{} ({})", what, crate::vsh::system_api::size_text(bytes)),
        None => alloc::format!("Disk {}", path.rsplit('/').next().unwrap_or("")),
    }
}

/// What a place is (its icon, and its menu).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind {
    Home,
    Desktop,
    Pinned,
    Bin,
    Disk,
}

#[derive(Clone, Debug)]
pub struct Place {
    pub label: String,
    /// A folder's path, or recycle::BIN.
    pub path: String,
    pub kind: Kind,
}

/// At most this many pinned folders.
const MAX_PINS: usize = 20;
const FILE: &str = "quickaccess.cfg";
const HEADER: &str = "VQA1";

/// The pinned folders, and whose home they were read from.
static PINS: Mutex<Option<(String, Vec<String>)>> = Mutex::new(None);

/// The signed-in user's pinned folders (read from their home the first
/// time, and again for another user).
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

/// Is folder `path` pinned?
pub fn is_pinned(path: &str) -> bool {
    pinned().iter().any(|p| p.eq_ignore_ascii_case(path))
}

/// Keep `list` as the user's pinned folders. False (said why) if it can't
/// be written.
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
    } else {
        crate::gui::desktop::notify(crate::gui::desktop::NotifCategory::Warning, "Quick Access",
            "Quick Access couldn't be saved: your home folder can't be written");
    }
    ok
}

/// Pin folder `path` to Quick Access (at the end).
pub fn pin(path: &str) {
    let mut list = pinned();
    if list.iter().any(|p| p.eq_ignore_ascii_case(path)) {
        return;
    }
    if list.len() >= MAX_PINS {
        crate::gui::desktop::notify(crate::gui::desktop::NotifCategory::Warning, "Quick Access",
            &alloc::format!("Quick Access holds {} folders. Unpin one first.", MAX_PINS));
        return;
    }
    list.push(String::from(path));
    save(list);
}

/// Unpin folder `path`.
pub fn unpin(path: &str) {
    let mut list = pinned();
    let before = list.len();
    list.retain(|p| !p.eq_ignore_ascii_case(path));
    if list.len() != before {
        save(list);
    }
}

/// A folder's name for a label ("/" for the top).
fn name_of(path: &str) -> String {
    match path.trim_end_matches('/').rsplit('/').next() {
        Some(n) if !n.is_empty() => String::from(n),
        _ => String::from("/"),
    }
}

/// The desktop's folder, if the desktop isn't busy with it (else the
/// default).
fn desktop_dir() -> String {
    crate::gui::desktop::DESKTOP_BG.try_lock()
        .map(|bg| bg.get_desktop_dir())
        .unwrap_or_else(|| String::from("/desktop"))
}

/// Does the sidebar list `path` whatever is pinned (Home, the Desktop, a
/// disk)? Then there's no pinning it.
pub fn always_listed(path: &str) -> bool {
    let same = |a: &str, b: &str| a.trim_end_matches('/').eq_ignore_ascii_case(b.trim_end_matches('/'));
    recycle::home().is_some_and(|h| same(&h, path))
        || same(&desktop_dir(), path)
        || recycle::is_bin(path)
        || VFS.mount_points().iter().any(|m| same(m, path))
}

/// Every place, in the sidebar's order. `desktop`: the desktop's folder.
pub fn places(desktop: &str) -> Vec<Place> {
    let place = |label: String, path: String, kind| Place { label, path, kind };
    let mut out = Vec::new();
    if let Some(home) = recycle::home() {
        out.push(place(String::from("Home"), home, Kind::Home));
    }
    out.push(place(String::from("Desktop"), String::from(desktop), Kind::Desktop));
    // (Not one listed anyway: pinned before it was, say, the home folder.)
    for p in pinned() {
        if always_listed(&p) { continue; }
        out.push(place(name_of(&p), p, Kind::Pinned));
    }
    if recycle::folder().is_some() {
        out.push(place(String::from(recycle::BIN), String::from(recycle::BIN), Kind::Bin));
    }
    // The system disk first, then the others as they were mounted.
    let mut mounts = VFS.mount_points();
    mounts.sort_by_key(|m| m != "/");
    // (Not what the PC starts from: nothing there is the user's.)
    for m in mounts.into_iter().filter(|m| !crate::fs::block::is_startup_volume(m)) {
        let windows = m == "/" && crate::userland::file_prefs::get().windows;
        let label = if windows { String::from("Local Disk (C:)") } else { volume_name(&m) };
        out.push(place(label, m, Kind::Disk));
    }
    out
}
