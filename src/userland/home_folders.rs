//! The folders everybody's home has (Desktop, Documents, Downloads, Music,
//! Pictures, Videos), and which files there are VEILOS's own.
//!
//! They are made at an account's first sign-in, once: one the user deletes
//! stays deleted, but for the Desktop, whose files are the icons on it.
//! `<home>/folders.cfg` says it was done.
//!
//! The desktop used to be one folder, /desktop, for every account. What is
//! there is brought along at that same sign-in:
//!
//!   one account on the PC    everything is moved to that account's Desktop
//!   several                  it can't be told whose each file is, so they
//!                            stay where they are, everybody's: each account
//!                            gets a copy of the shortcuts, and a shortcut to
//!                            the folder if there's anything else in it
//!
//! /desktop stays as a folder all accounts share. Welcome.txt stays in it
//! too, to be copied to each new account's Desktop.
//!
//! VEILOS keeps the user's choices in small files at the top of their home,
//! and Windows programs keep theirs in AppData. The File Manager leaves those
//! out (`is_own`) as it does names with a dot, unless hidden files are shown.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use crate::fs::vfs::{FileType, VFS};
use crate::security::users::{self, UserRole};
use crate::serial_println;
use crate::userland::apps::join_in;

pub const DESKTOP: &str = "Desktop";
const FOLDERS: [&str; 6] = [DESKTOP, "Documents", "Downloads", "Music", "Pictures", "Videos"];
/// The desktop every account had, and what of it each new one gets a copy of.
pub const SHARED_DESKTOP: &str = "/desktop";
const WELCOME: &str = "Welcome.txt";

const MARK: &str = "folders.cfg";
const HEADER: &str = "VHF1\n";

/// VEILOS's own at the top of a home, and the programs' (lower case).
const OWN: &[&str] = &[
    MARK, "windows.cfg", "quickaccess.cfg", "startmenu.cfg", "personal.cfg", "keyboard.cfg", "file_types.cfg",
    "clipboard.dat", "appdata",
];

/// The files there that name others by their path, one to a line.
const NAMING: [&str; 3] = ["quickaccess.cfg", "startmenu.cfg", "personal.cfg"];

/// Is `name`, in folder `dir`, one of the files VEILOS or a program keeps in
/// a home folder, not one the user put there?
pub fn is_own(dir: &str, name: &str) -> bool {
    let dir = dir.trim_end_matches('/');
    let home = dir.eq_ignore_ascii_case(users::GUEST_HOME)
        || dir.get(..6).is_some_and(|d| d.eq_ignore_ascii_case("/home/")) && dir.len() > 6 && !dir[6..].contains('/');
    home && OWN.iter().any(|o| o.eq_ignore_ascii_case(name))
}

/// At a sign-in, before anything reads the user's files: their folders, and
/// what was on the shared desktop. The folder their desktop shows.
pub fn start_session(home: &str) -> String {
    let desktop = join_in(home, DESKTOP);
    let mark = join_in(home, MARK);
    if VFS.stat(&mark).is_some() {
        if VFS.stat(&desktop).is_none() {
            let _ = VFS.create_dir(&desktop);
        }
        return desktop;
    }
    for f in FOLDERS {
        let _ = VFS.create_dir(&join_in(home, f));
    }
    if !VFS.stat(&desktop).is_some_and(|s| s.is_dir) {
        serial_println!("[HOME] {} can't be made: the desktop is {}", desktop, SHARED_DESKTOP);
        return String::from(SHARED_DESKTOP);
    }
    let alone = users::USER_DB.lock().users.iter().filter(|u| matches!(u.role, UserRole::Admin | UserRole::Standard)).count() == 1;
    let guest = home.eq_ignore_ascii_case(users::GUEST_HOME);
    // Done unless a file couldn't be brought: then again next time.
    if bring(&desktop, home, alone && !guest) {
        if VFS.write_file(&mark, HEADER.as_bytes()).is_err() {
            serial_println!("[HOME] {} couldn't be written", mark);
        }
    }
    desktop
}

/// Bring what is on the shared desktop to `desktop` (`alone`: all of it).
/// False if something couldn't be.
fn bring(desktop: &str, home: &str, alone: bool) -> bool {
    let Ok(list) = VFS.list_dir(SHARED_DESKTOP) else { return true };
    let mut all = true;
    let mut moved: Vec<(String, String)> = Vec::new();
    let mut left = false;
    for e in list {
        if e.name == "." || e.name == ".." {
            continue;
        }
        let from = join_in(SHARED_DESKTOP, &e.name);
        let to = join_in(desktop, &e.name);
        let is_dir = e.file_type == FileType::Directory;
        let welcome = !is_dir && e.name.eq_ignore_ascii_case(WELCOME);
        let link = !is_dir && crate::gui::shortcuts::is_shortcut(&e.name);
        if alone && !welcome {
            // (Its name is taken when they had a Desktop folder of their own.)
            let to = if VFS.stat(&to).is_none() { Some(to) } else { crate::gui::file_ops::free_name(&to, is_dir) };
            match to.map(|to| (VFS.rename(&from, &to), to)) {
                Some((Ok(()), to)) => {
                    crate::security::access::note_renamed(&from, &to);
                    moved.push((from, to));
                }
                _ => {
                    serial_println!("[HOME] {} couldn't be moved to {}", from, desktop);
                    all = false;
                }
            }
        } else if welcome || link {
            if VFS.stat(&to).is_none() && !VFS.read_file(&from).is_ok_and(|b| VFS.write_file(&to, &b).is_ok()) {
                serial_println!("[HOME] {} couldn't be copied to {}", from, desktop);
                all = false;
            }
        } else {
            left = true;
        }
    }
    if left {
        crate::gui::shortcuts::to_folder(desktop, "Shared desktop", SHARED_DESKTOP);
    }
    if !moved.is_empty() {
        serial_println!("[HOME] {} files moved from {} to {}", moved.len(), SHARED_DESKTOP, desktop);
        for name in NAMING {
            follow(&join_in(home, name), &moved);
        }
    }
    all
}

/// The user's list `file` (Start's pins, Quick Access, their wallpaper) names
/// what was `moved` where it is now.
fn follow(file: &str, moved: &[(String, String)]) {
    let Some(text) = VFS.read_file(file).ok().and_then(|b| String::from_utf8(b).ok()) else { return };
    let new = renamed(&text, moved);
    if new != text && VFS.write_file(file, new.as_bytes()).is_err() {
        serial_println!("[HOME] {} couldn't be written", file);
    }
}

fn renamed(text: &str, moved: &[(String, String)]) -> String {
    let mut out = String::with_capacity(text.len());
    for line in text.lines() {
        // "/a/path", or "wallpaper=/a/path".
        let at = line.find('/').unwrap_or(line.len());
        let (head, path) = line.split_at(at);
        let to = moved.iter().find_map(|(from, to)| {
            let same = path.get(..from.len()).is_some_and(|p| p.eq_ignore_ascii_case(from));
            let rest = same.then(|| &path[from.len()..])?;
            (rest.is_empty() || rest.starts_with('/')).then(|| format!("{}{}", to, rest))
        });
        out.push_str(head);
        out.push_str(to.as_deref().unwrap_or(path));
        out.push('\n');
    }
    out
}
