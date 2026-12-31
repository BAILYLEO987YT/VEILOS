//! How the user has files shown: in the Unix or the Windows style, names
//! that are hidden or not, and the icons they chose (gui::icon_rules).
//!
//! They are the File Manager's options (native::builtin), so they are kept
//! in `<home>/apps/org.veilos.files.options.vsh`, and the user's own
//! `org.veilos.files.vsh` there may set them too:
//!
//!   set APP_OPTIONS = {
//!       style:  "windows",      // or "unix"
//!       hidden: true,           // show hidden files too: names starting
//!                               // with a dot, and VEILOS's and programs'
//!                               // own in a home (userland::home_folders)
//!       icons:  [ { match: "*.log", icon: "script" } ],
//!   };
//!
//! Every File Manager, the desktop's icons and the Open and Save As windows
//! of programs go by them, so they are read here, not from a window. `get`
//! gives what was read last; `take_changed` (twice a second, from
//! apps::refresh_changed) looks whether they are others now.
//!
//! The styles: Unix shows paths as VEILOS has them (`/home/me`), a ".." row
//! for the folder above and who owns each file. Windows shows them as
//! Windows programs see them (`C:\home\me`), with no such row. Either style
//! takes paths typed the other's way.

use alloc::format;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use spin::Mutex;

use crate::fs::vfs::VFS;
use crate::gui::desktop::{notify, NotifCategory};
use crate::gui::icon_rules::{self, Icon, Look, Rule, What};
use crate::native::builtin;
use crate::userland::recycle;
use crate::vsh::vsh_lang::VValue;

/// The File Manager's app id: names its options and the user's script.
pub const APP: &str = "org.veilos.files";
const NAME: &str = "File Manager";

/// A choice in a File Manager's menu.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum Menu {
    /// The Windows style (false: the Unix one).
    Windows(bool),
    /// Show hidden files.
    Hidden(bool),
    /// Choose the icon of what's selected.
    Icon,
    /// In a program's Open or Save As: list this kind of file
    /// (apps::Pick::filters).
    Type(usize),
}

pub struct Prefs {
    pub windows: bool,
    /// Hidden files are listed.
    pub hidden: bool,
    pub rules: Vec<Rule>,
    /// The rules' pictures: path, size and time changed.
    pictures: Vec<(String, u64, i64)>,
}

impl Prefs {
    /// A rule's picture, once it's made small.
    pub fn picture(&self, path: &str) -> Option<Arc<crate::gui::thumbs::Thumb>> {
        let (p, size, mtime) = self.pictures.iter().find(|p| p.0 == path)?;
        crate::gui::thumbs::get(p, *size, *mtime)
    }
}

static NOW: Mutex<Option<Arc<Prefs>>> = Mutex::new(None);
/// builtin::options_gen() when NOW was read.
static READ_AT: AtomicU64 = AtomicU64::new(0);
/// Changed here since take_changed last said so.
static CHANGED: AtomicBool = AtomicBool::new(false);

pub fn get() -> Arc<Prefs> {
    if let Some(p) = NOW.lock().as_ref() {
        return p.clone();
    }
    read()
}

fn read() -> Arc<Prefs> {
    let gen_ = builtin::options_gen();
    let o = builtin::user_options(APP);
    let mut wrong: Vec<String> = Vec::new();
    let windows = match o.get("style") {
        None => false,
        Some(VValue::String(s)) if s.eq_ignore_ascii_case("windows") => true,
        Some(VValue::String(s)) if s.eq_ignore_ascii_case("unix") => false,
        Some(v) => {
            wrong.push(format!("style is \"unix\" or \"windows\", not {}", v.to_display()));
            false
        }
    };
    let hidden = match o.get("hidden") {
        None => false,
        Some(VValue::Boolean(b)) => *b,
        Some(v) => {
            wrong.push(format!("hidden is true or false, not {}", v.to_display()));
            false
        }
    };
    let (rules, errors) = icon_rules::parse(o.get("icons").unwrap_or(&VValue::None));
    wrong.extend(errors);
    let mut pictures: Vec<(String, u64, i64)> = Vec::new();
    for r in &rules {
        let Some(Icon::Picture(p)) = &r.look.icon else { continue };
        if pictures.iter().any(|x| x.0 == *p) { continue; }
        match VFS.stat(p).filter(|s| !s.is_dir) {
            Some(s) if crate::gui::thumbs::is_picture(p) => pictures.push((p.clone(), s.size, s.mtime)),
            Some(_) => wrong.push(format!("icons: {} isn't a picture (PNG, JPEG, GIF or BMP)", p)),
            None => wrong.push(format!("icons: there's no {}", p)),
        }
    }
    if let Some(first) = wrong.first() {
        for w in &wrong { crate::serial_println!("[FILES] options: {}", w); }
        let more = if wrong.len() > 1 { format!(" (and {} more)", wrong.len() - 1) } else { String::new() };
        notify(NotifCategory::Warning, NAME, &format!("In your options, {}{}", first, more));
    }
    let p = Arc::new(Prefs { windows, hidden, rules, pictures });
    *NOW.lock() = Some(p.clone());
    READ_AT.store(gen_, Ordering::Release);
    p
}

/// Files with an icon of their own that moved, for take_changed: from, to.
static MOVED: Mutex<Vec<(String, String)>> = Mutex::new(Vec::new());

/// `from` is `to` now (from any task; Vfs::rename).
pub fn note_renamed(from: &str, to: &str) {
    let Some(now) = NOW.lock().clone() else { return };
    if icon_rules::moved(&mut now.rules.clone(), from, to) {
        MOVED.lock().push((String::from(from), String::from(to)));
    }
}

/// Read them again if they may be others now. True if every window that
/// lists files should list them again.
pub fn take_changed() -> bool {
    let moved = core::mem::take(&mut *MOVED.lock());
    if !moved.is_empty() {
        let mut rules = get().rules.clone();
        for (from, to) in &moved { icon_rules::moved(&mut rules, from, to); }
        save("icons", icon_rules::to_value(&rules));
    }
    if NOW.lock().is_some() && builtin::options_gen() != READ_AT.load(Ordering::Acquire) {
        let old = get();
        let new = read();
        if old.windows != new.windows || old.hidden != new.hidden || old.rules != new.rules || old.pictures != new.pictures {
            CHANGED.store(true, Ordering::Release);
        }
    }
    CHANGED.swap(false, Ordering::AcqRel)
}

/// Keep option `name`, and go by it from now on.
fn save(name: &str, value: VValue) -> bool {
    let ok = builtin::save_user_option(APP, NAME, name, value);
    read();
    CHANGED.store(true, Ordering::Release);
    if !ok && crate::userland::recycle::home().is_some() && builtin::user_options(APP).contains_key(name) {
        notify(NotifCategory::Warning, NAME, &format!("Your own {}.vsh sets \"{}\", and it wins: change it there", APP, name));
    }
    ok
}

pub fn set_windows(on: bool) {
    save("style", VValue::String(String::from(if on { "windows" } else { "unix" })));
}

pub fn set_hidden(on: bool) {
    save("hidden", VValue::Boolean(on));
}

/// `look` for `what` from now on; None: the usual icon.
pub fn set_icon(what: What, look: Option<Look>) -> bool {
    let mut rules = get().rules.clone();
    if look.is_some() && rules.len() >= icon_rules::MAX_RULES && !rules.iter().any(|r| r.what == what) {
        notify(NotifCategory::Warning, NAME, &format!("There are {} icon rules already. Set some back to the usual icon first.", icon_rules::MAX_RULES));
        return false;
    }
    icon_rules::set(&mut rules, what, look);
    save("icons", icon_rules::to_value(&rules))
}

// -----| paths, as the style writes them |-----

/// `path` as the style in use shows it.
pub fn show_path(path: &str) -> String {
    if recycle::is_bin(path) || !get().windows { String::from(path) } else { windows_path(path) }
}

/// `/home/me` as Windows programs see it: `C:\home\me`.
pub fn windows_path(path: &str) -> String {
    format!("C:{}{}", if path.starts_with('/') { "" } else { "\\" }, path.replace('/', "\\"))
}

/// A path somebody typed, in either style, as VEILOS has it. `~` is the
/// home folder.
pub fn typed_path(typed: &str) -> String {
    let t = typed.trim().trim_matches('"').replace('\\', "/");
    if let Some(rest) = t.strip_prefix("C:").or_else(|| t.strip_prefix("c:")) {
        return if rest.starts_with('/') { String::from(rest) } else { format!("/{}", rest) };
    }
    if t == "~" || t.starts_with("~/") {
        if let Some(home) = recycle::home() {
            return format!("{}{}", home.trim_end_matches('/'), &t[1..]);
        }
    }
    t
}
