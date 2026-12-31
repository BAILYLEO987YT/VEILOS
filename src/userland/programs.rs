//! The programs the user installed: those Windows installers put in their
//! Start menu folders, and VEILOS's own packages. The shell lists them in
//! Start (`programs()`, and `on_event programs_changed`), Search finds them
//! by name, and Settings, Apps lists what can be removed, which is what
//! installers register under "Uninstall" in the registry, as on Windows.
//!
//! Removing one runs the uninstaller it came with, as the user, who still
//! answers whatever that asks. Nothing is deleted here except the entry of a
//! program whose uninstaller is gone.
//!
//! The list for Start is made again when a folder it depends on changes (the
//! Start menu's, and those the programs are in: a shortcut may be there
//! before its program is, or after). GUI task only.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicBool, Ordering};
use spin::Mutex;

use crate::gui::desktop::{notify, NotifCategory};
use crate::gui::shortcuts::{self, Place};
use crate::native::package;
use crate::nt::registry;
use crate::security::access::{user_may_quiet, Op};
use crate::userland::uninstall_line::{self, is_uninstaller};
use crate::userland::{apps, recycle};

// =====================================================================
// -----| for Start and Search |-----
// =====================================================================

#[derive(Clone, PartialEq)]
pub struct Program {
    pub title: String,
    /// What opens it: its shortcut, or a package's program.
    pub path: String,
    /// The program itself.
    pub program: String,
}

struct Listed {
    home: Option<String>,
    programs: Vec<Program>,
    /// The folders whose changes matter, besides the Start menu's.
    folders: Vec<String>,
}

static LISTED: Mutex<Listed> = Mutex::new(Listed { home: None, programs: Vec::new(), folders: Vec::new() });
static STALE: AtomicBool = AtomicBool::new(true);

pub fn list() -> Vec<Program> {
    LISTED.lock().programs.clone()
}

/// Is `path` one of the list's (what Start's menu for it offers)?
pub fn is_listed(path: &str) -> bool {
    LISTED.lock().programs.iter().any(|p| p.path.eq_ignore_ascii_case(path))
}

/// Someone signed in or out.
pub fn mark_changed() {
    STALE.store(true, Ordering::Release);
}

/// Something changed in `folders` (`more`: and in others).
pub fn folders_changed(folders: &[String], more: bool) {
    let matters = |d: &String| {
        let low = d.to_ascii_lowercase();
        low.contains("/start menu") || low.starts_with("/etc/packages") || LISTED.lock().folders.iter().any(|f| f.eq_ignore_ascii_case(d))
    };
    if more || folders.iter().any(matters) {
        mark_changed();
    }
}

/// Make the list again if something changed. True: it's another one.
pub fn refresh() -> bool {
    if !STALE.swap(false, Ordering::AcqRel) {
        return false;
    }
    let home = recycle::home();
    let (programs, folders) = if home.is_some() { read() } else { (Vec::new(), Vec::new()) };
    let mut l = LISTED.lock();
    let other = l.home != home || l.programs != programs;
    crate::gui::search::files_changed();
    if other {
        let titles: Vec<&str> = programs.iter().map(|p| p.title.as_str()).collect();
        crate::serial_println!("[PROGRAMS] in Start: {}", if titles.is_empty() { String::from("none") } else { titles.join(", ") });
    }
    *l = Listed { home, programs, folders };
    other
}

fn read() -> (Vec<Program>, Vec<String>) {
    let mut programs: Vec<Program> = Vec::new();
    let mut folders: Vec<String> = Vec::new();
    let mut add = |title: String, path: String, program: String| {
        // (In everybody's Start menu and in the user's own.)
        if !programs.iter().any(|p| p.title.eq_ignore_ascii_case(&title) && p.program.eq_ignore_ascii_case(&program)) {
            programs.push(Program { title, path, program });
        }
    };
    for (title, path) in shortcuts::start_menu_links() {
        let Some(look) = shortcuts::follow(&path) else { continue };
        let target = match &look.place {
            Place::Path { path, is_dir: false } => path.clone(),
            Place::Gone(said) => match shortcuts::vfs_path(said) {
                Some(p) => p,
                None => continue,
            },
            _ => continue,
        };
        let folder = apps::parent_dir(&target);
        if !folders.iter().any(|f| f.eq_ignore_ascii_case(&folder)) {
            folders.push(folder);
        }
        // Programs only: not their help or their maker's site.
        if crate::gui::open_with::is_program(&target) && !is_uninstaller(name_in(&target)) {
            add(title, path, target);
        }
    }
    for r in package::list().unwrap_or_default().into_iter().filter(|r| r.installed) {
        let path = format!("{}/{}", package::app_folder(&user(), &r.id), r.entry);
        add(if r.name.is_empty() { r.id } else { r.name }, path.clone(), path);
    }
    programs.sort_by(|a, b| apps::natural_cmp(&a.title, &b.title));
    (programs, folders)
}

fn user() -> String {
    crate::security::users::SESSION.lock().username.clone()
}

fn name_in(path: &str) -> &str {
    path.rsplit('/').next().unwrap_or(path)
}

// =====================================================================
// -----| for Settings |-----
// =====================================================================

/// How one is removed.
enum How {
    /// Its uninstaller: the program, and what to pass it.
    Run(String, String),
    /// Its uninstaller isn't there any more: only its entry is left.
    Gone,
    /// It says it can't be.
    Not,
    /// A VEILOS package, by its id.
    Package(String),
}

pub struct Installed {
    /// Where its entry is: "HKLM\...", or a package's "package:ID".
    pub id: String,
    pub name: String,
    /// Its maker, version and size, as far as they're known.
    pub about: String,
    how: How,
}

impl Installed {
    /// "remove", "forget" (only the entry is left) or "" (it can't be).
    pub fn can(&self) -> &'static str {
        match self.how {
            How::Run(..) | How::Package(_) => "remove",
            How::Gone => "forget",
            How::Not => "",
        }
    }
}

/// Where installers register: for everyone, 32-bit ones, for one user.
const ENTRIES: [&str; 4] = [
    r"HKLM\SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall",
    r"HKLM\SOFTWARE\WOW6432Node\Microsoft\Windows\CurrentVersion\Uninstall",
    r"HKU\.DEFAULT\SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall",
    r"HKU\.DEFAULT\SOFTWARE\WOW6432Node\Microsoft\Windows\CurrentVersion\Uninstall",
];
const PACKAGE: &str = "package:";

/// What a key says, read once.
struct Entry(Vec<(String, u32, Vec<u8>)>);

impl Entry {
    fn value(&self, name: &str) -> Option<&(String, u32, Vec<u8>)> {
        self.0.iter().find(|v| v.0.eq_ignore_ascii_case(name))
    }
    fn text(&self, name: &str) -> String {
        const SZ: u32 = 1;
        const EXPAND_SZ: u32 = 2;
        let Some((_, SZ | EXPAND_SZ, data)) = self.value(name) else { return String::new() };
        let units: Vec<u16> = data.chunks_exact(2).map(|b| u16::from_le_bytes([b[0], b[1]])).take_while(|&u| u != 0).collect();
        String::from(String::from_utf16_lossy(&units).trim())
    }
    fn number(&self, name: &str) -> u32 {
        match self.value(name) {
            Some((_, 4, data)) if data.len() >= 4 => u32::from_le_bytes([data[0], data[1], data[2], data[3]]),
            _ => 0,
        }
    }
}

/// The program a command names, if it's there: a path, or one of the
/// system's by its name ("MsiExec.exe").
fn find(name: &str) -> Option<String> {
    let path = if name.contains(['\\', '/', ':', '%']) { shortcuts::vfs_path(name)? } else { format!("/system/{}", name) };
    crate::gui::open_with::is_program(&path).then_some(path)
}

/// One entry. None: not something to list (a part of another program, an
/// update, one of another user's).
fn entry(id: String) -> Option<Installed> {
    let e = Entry(registry::kernel_values(&id)?);
    let name = e.text("DisplayName");
    if name.is_empty() || e.number("SystemComponent") == 1 || !e.text("ParentKeyName").is_empty() {
        return None;
    }
    let mut line = e.text("UninstallString");
    if line.is_empty() {
        if e.number("WindowsInstaller") != 1 {
            return None;
        }
        line = format!("MsiExec.exe /X{}", id.rsplit('\\').next()?);
    }
    let how = match uninstall_line::split(&line, &find) {
        // Every user's own entries are kept in one place (nt::registry): one
        // in another's home isn't this user's.
        Some((program, _)) if !user_may_quiet(&program, Op::Read) => return None,
        _ if e.number("NoRemove") == 1 => How::Not,
        Some((program, args)) => How::Run(program, args),
        None if elsewhere(&line) => return None,
        None => How::Gone,
    };
    let version = e.text("DisplayVersion");
    let size = match e.number("EstimatedSize") {
        0 => String::new(),
        kb => crate::vsh::system_api::size_text(kb as u64 * 1024),
    };
    Some(Installed { id, name, about: about(&e.text("Publisher"), &version, &size), how })
}

/// Is what `line` names in another user's home?
fn elsewhere(line: &str) -> bool {
    let line = line.trim_start_matches('"').replace('\\', "/").to_ascii_lowercase();
    let mine = recycle::home().map(|h| format!("c:{}/", h.to_ascii_lowercase()));
    line.starts_with("c:/home/") && !mine.is_some_and(|m| line.starts_with(&m))
}

fn about(maker: &str, version: &str, size: &str) -> String {
    let version = if version.is_empty() { String::new() } else { format!("version {}", version) };
    let parts: Vec<&str> = [maker, &version, size].into_iter().filter(|s| !s.is_empty()).collect();
    parts.join(", ")
}

/// What's installed and can be listed, by name.
pub fn installed() -> Vec<Installed> {
    if recycle::home().is_none() {
        return Vec::new();
    }
    let mut out: Vec<Installed> = Vec::new();
    for key in ENTRIES {
        for sub in registry::kernel_subkeys(key).unwrap_or_default() {
            out.extend(entry(format!("{}\\{}", key, sub)));
        }
    }
    for r in package::list().unwrap_or_default().into_iter().filter(|r| r.installed) {
        out.push(Installed {
            id: format!("{}{}", PACKAGE, r.id),
            about: about("", &r.version, ""),
            how: How::Package(r.id.clone()),
            name: if r.name.is_empty() { r.id } else { r.name },
        });
    }
    out.sort_by(|a, b| apps::natural_cmp(&a.name, &b.name));
    out
}

/// Remove the one `installed` listed as `id`, read again: it's what it says
/// now that counts.
pub fn remove(id: &str) {
    let Some(p) = installed().into_iter().find(|p| p.id == id) else { return };
    match p.how {
        How::Run(program, args) => {
            crate::serial_println!("[PROGRAMS] removing {}: {} {}", p.name, program, args);
            apps::run_program_at(&program, &args, &format!("Removing {}", p.name), None, None);
        }
        How::Gone => {
            crate::serial_println!("[PROGRAMS] {} has no uninstaller: its entry goes", p.name);
            registry::kernel_delete_tree(&p.id);
        }
        How::Package(id) => match package::remove(&id, false) {
            Ok(said) => {
                crate::serial_println!("[PROGRAMS] {}", said);
                notify(NotifCategory::Success, "Removed", &format!("{} was removed. What it saved is kept.", p.name));
                mark_changed();
            }
            Err(e) => { notify(NotifCategory::Warning, "Couldn't remove it", &e); }
        },
        How::Not => {}
    }
}
