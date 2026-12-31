//! Shortcuts: .lnk files (gui::lnk) on the desktop and in folders, opened as
//! what they're to, and shown by its icon with an arrow, without ".lnk".
//!
//! They are the files Windows programs use, so one an installer puts on the
//! desktop works here, and one made here opens from a Windows program. One to
//! an app that's part of VEILOS has no program file to name: its target is
//! `shell:AppsFolder\VEILOS.terminal`, the way Windows names apps that have
//! none, and only VEILOS opens it.
//!
//! What makes them: "Add app shortcuts..." on the desktop's menu (AppPanel),
//! "Add shortcut to desktop" on a File Manager's and the Start menu's, and
//! files dragged with Ctrl+Shift.
//!
//! What a shortcut leads to is checked as if it had been opened itself: a
//! shortcut gives nobody a right they don't have. All in the GUI task.

use alloc::format;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::sync::atomic::Ordering;
use spin::Mutex;

use crate::fs::vfs::VFS;
use crate::gfx::graphics::Color;
use crate::gui::desktop::{notify, notify_passing, ContextAction, ContextMenuItem, NotifCategory, DESKTOP_BG};
use crate::gui::look::{self, Kind};
use crate::gui::gui_toolkit::{ColorPalette, Rect, Renderer};
use crate::gui::lnk::{self, Lnk};
use crate::security::access::{user_may, user_may_quiet, Op};
use crate::security::policy::PolicyMode;
use crate::userland::{apps, recycle};

/// Before the name of a VEILOS app in a shortcut's target.
const APPS_FOLDER: &str = "shell:AppsFolder\\VEILOS.";

/// The apps that are part of VEILOS: (vsh::shell::open_app's name, title).
pub fn builtin_apps() -> impl Iterator<Item = (&'static str, &'static str)> {
    let browser = if browser_there() { "Brave" } else { "Browser" };
    crate::gui::search::APPS.iter().map(|a| (a.0, a.1)).chain([("settings", "Settings"), ("browser", browser)])
}

fn browser_there() -> bool {
    VFS.stat(crate::sys::browser::PROGRAM).is_some()
}

/// Is `name` a shortcut's?
pub fn is_shortcut(name: &str) -> bool {
    lnk::stem(name).is_some()
}

/// A file's name as it's shown: a shortcut's without ".lnk".
pub fn shown_name(name: &str, is_dir: bool) -> &str {
    if is_dir { name } else { lnk::stem(name).unwrap_or(name) }
}

// =====================================================================
// -----| what a shortcut leads to |-----
// =====================================================================

#[derive(Clone, PartialEq)]
pub enum Place {
    /// One of builtin_apps.
    App(&'static str),
    /// A file or folder: its path.
    Path { path: String, is_dir: bool },
    /// Something that isn't there: what the shortcut says.
    Gone(String),
}

/// A shortcut, looked up.
pub struct Look {
    pub place: Place,
    link: Lnk,
    /// Where its icon is, if it's in a file: path, which one, the file's size
    /// and time.
    icon: Option<(String, i32, u64, i64)>,
}

/// A path as a Windows program writes it, "%ProgramFiles%\..." too, as
/// VEILOS's.
pub fn vfs_path(dos: &str) -> Option<String> {
    let mut s = String::from(dos.trim().trim_matches('"'));
    if let Some((name, rest)) = s.strip_prefix('%').and_then(|r| r.split_once('%')) {
        let home = |sub: &str| recycle::home().map(|h| format!("C:{}{}", h.replace('/', "\\"), sub));
        let value = match name.to_ascii_uppercase().as_str() {
            "SYSTEMDRIVE" => Some(String::from("C:")),
            "SYSTEMROOT" | "WINDIR" => Some(String::from("C:\\system")),
            "PROGRAMFILES" | "PROGRAMFILES(X86)" | "PROGRAMW6432" => Some(String::from("C:\\Program Files")),
            "COMMONPROGRAMFILES" | "COMMONPROGRAMFILES(X86)" => Some(String::from("C:\\Program Files\\Common Files")),
            "PROGRAMDATA" | "ALLUSERSPROFILE" => Some(String::from("C:\\ProgramData")),
            "PUBLIC" => Some(String::from("C:\\ProgramData\\Public")),
            "USERPROFILE" => home(""),
            "APPDATA" => home("\\AppData\\Roaming"),
            "LOCALAPPDATA" => home("\\AppData\\Local"),
            _ => None,
        }?;
        s = value + rest;
    }
    crate::nt::file::vfs_path(&s)
}

/// The shortcut file at `path`.
fn read(path: &str) -> Option<Lnk> {
    if VFS.stat(path).is_none_or(|s| s.is_dir || s.size > lnk::MAX_FILE) { return None; }
    lnk::parse(&VFS.read_file(path).ok()?)
}

/// What `link` leads to, from folder `dir`.
fn place_of(link: &Lnk, dir: &str) -> Place {
    if link.target.get(..APPS_FOLDER.len()).is_some_and(|p| p.eq_ignore_ascii_case(APPS_FOLDER)) {
        let name = &link.target[APPS_FOLDER.len()..];
        return match builtin_apps().find(|a| a.0.eq_ignore_ascii_case(name)) {
            Some(a) => Place::App(a.0),
            None => Place::Gone(link.target.clone()),
        };
    }
    // Its own path; or if that's gone or it has none, where it is from here.
    let beside = || crate::nt::file::vfs_path(&format!("C:{}\\{}", dir.replace('/', "\\"), link.relative)).filter(|_| !link.relative.is_empty());
    for path in [vfs_path(&link.target).filter(|_| !link.target.is_empty()), beside()].into_iter().flatten() {
        if path == "/" { return Place::Path { path, is_dir: true }; }
        if let Some(s) = VFS.stat(&path) { return Place::Path { path, is_dir: s.is_dir }; }
    }
    Place::Gone(if link.target.is_empty() { link.relative.clone() } else { link.target.clone() })
}

fn look_up(link: Lnk, dir: &str) -> Look {
    let place = place_of(&link, dir);
    let own = match &place {
        Place::App("browser") => Some(String::from(crate::sys::browser::PROGRAM)),
        Place::Path { path, is_dir: false } if has_icons(path) => Some(path.clone()),
        _ => None,
    };
    let named = vfs_path(&link.icon).filter(|p| !link.icon.is_empty() && has_icons(p)).map(|p| (p, link.icon_index));
    // (An icon file the user may not read isn't shown to them.)
    let icon = [named, own.map(|p| (p, 0))].into_iter().flatten()
        .find_map(|(p, i)| VFS.stat(&p).filter(|s| !s.is_dir && user_may_quiet(&p, Op::Read)).map(|s| (p, i, s.size, s.mtime)));
    Look { place, link, icon }
}

/// Can the file at `path` have icons in it (gui::thumbs::icon reads them)?
fn has_icons(path: &str) -> bool {
    let up = path.to_ascii_uppercase();
    [".EXE", ".DLL", ".ICO"].iter().any(|e| up.ends_with(e))
}

/// The shortcut at `path`, followed. None: it isn't one that can be read.
pub fn follow(path: &str) -> Option<Look> {
    Some(look_up(read(path)?, &apps::parent_dir(path)))
}

/// The folder the shortcut at `path` is to, if it's to one.
pub fn folder_of(path: &str) -> Option<String> {
    if !is_shortcut(path) { return None; }
    match follow(path)?.place {
        Place::Path { path, is_dir: true } => Some(path),
        _ => None,
    }
}

/// The program the shortcut at `path` runs, if it's to one.
pub fn program_of(path: &str) -> Option<String> {
    if !is_shortcut(path) { return None; }
    match follow(path)?.place {
        Place::Path { path, is_dir: false } if crate::gui::open_with::is_program(&path) => Some(path),
        _ => None,
    }
}

/// Shortcuts looked up for drawing, so a frame reads no files: kept by path,
/// size and time as thumbnails are, for the user they were looked up for.
/// What one leads to can come and go, so each is looked up again after
/// LOOK_MS.
struct Known {
    path: String,
    size: u64,
    mtime: i64,
    at: u64,
    look: Option<Arc<Look>>,
}
static KNOWN: Mutex<(u32, Vec<Known>)> = Mutex::new((0, Vec::new()));
const LOOK_MS: u64 = 10_000;
const KNOWN_MAX: usize = 256;

fn known(path: &str, size: u64, mtime: i64) -> Option<Arc<Look>> {
    let now = crate::arch::interrupts::TICKS.load(Ordering::Relaxed);
    let uid = crate::security::access::session_uid();
    let mut k = KNOWN.lock();
    if k.0 != uid { *k = (uid, Vec::new()); }
    let list = &mut k.1;
    let i = list.iter().position(|e| e.path == path);
    if let Some(e) = i.map(|i| &list[i]) {
        if e.size == size && e.mtime == mtime && now.saturating_sub(e.at) < LOOK_MS { return e.look.clone(); }
    }
    let look = if user_may_quiet(path, Op::Read) { follow(path).map(Arc::new) } else { None };
    // It leads elsewhere than it was drawn, or to nothing now: only part of
    // its icon may be drawn now, and it may show in other places.
    if let Some(e) = i.map(|i| &list[i]) {
        let shows = |l: &Option<Arc<Look>>| l.as_ref().map(|l| (l.place.clone(), l.icon.clone()));
        if shows(&e.look) != shows(&look) { crate::gui::damage::all(); }
    }
    let made = Known { path: String::from(path), size, mtime, at: now, look: look.clone() };
    match i {
        Some(i) => list[i] = made,
        None => {
            if list.len() >= KNOWN_MAX { list.remove(0); }
            list.push(made);
        }
    }
    look
}

/// Properties' rows for the shortcut at `path`: what it opens, with what,
/// and where it starts.
pub fn properties(path: &str) -> Vec<(&'static str, String)> {
    let Some(look) = follow(path) else { return Vec::new() };
    let show = crate::userland::file_prefs::show_path;
    let mut rows = alloc::vec![("Opens", match &look.place {
        Place::App(name) => format!("{} (part of VEILOS)", title_of(name)),
        Place::Path { path, .. } => show(path),
        Place::Gone(said) => format!("{} (not there)", said),
    })];
    if !look.link.arguments.is_empty() { rows.push(("Arguments", look.link.arguments.clone())); }
    if !look.link.folder.is_empty() { rows.push(("Starts in", vfs_path(&look.link.folder).map_or(look.link.folder.clone(), |p| show(&p)))); }
    rows
}

fn title_of(app: &str) -> &'static str {
    builtin_apps().find(|a| a.0 == app).map_or("", |a| a.1)
}

// =====================================================================
// -----| opening |-----
// =====================================================================

/// Open what the shortcut at `path` is to; a program held in `mode`, if one
/// is asked for.
pub fn open(path: &str, mode: Option<PolicyMode>) {
    let label = shown_name(name_in(path), false);
    let warn = |text: &str| { notify(NotifCategory::Warning, "Couldn't open", text); };
    let Some(look) = follow(path) else { return warn(&format!("{} isn't a shortcut that can be read", label)) };
    match &look.place {
        Place::App(name) => open_app(name),
        Place::Gone(said) => warn(&format!("{} is a shortcut to {}, which isn't there", label, said)),
        // As Windows: one to another could lead back to itself.
        Place::Path { path, is_dir: false } if is_shortcut(path) => warn(&format!("{} is a shortcut to another shortcut", label)),
        Place::Path { path, is_dir } if *is_dir || !crate::gui::open_with::is_program(path) => apps::open_file_absolute(path, name_in(path)),
        Place::Path { path, .. } => {
            if !user_may(path, Op::Read) { return; }
            apps::FREQUENT_FILES.lock().record(path);
            let folder = Some(&look.link.folder).filter(|f| !f.is_empty()).and_then(|f| vfs_path(f))
                .filter(|f| VFS.stat(f).is_some_and(|s| s.is_dir));
            apps::run_program_at(path, &look.link.arguments, label, mode, folder.as_deref());
        }
    }
}

/// Open an app that's part of VEILOS.
pub fn open_app(name: &str) {
    match name {
        "settings" => crate::vsh::shell::open_settings(),
        "browser" => crate::sys::browser::start(),
        // Not from here if the shell can: a File Manager whose shortcut this
        // is, is still in the middle of its click.
        _ => crate::vsh::shell::launch_soon(name),
    }
}

/// Show the folder what the shortcut at `path` is to is in.
pub fn open_location(path: &str) {
    match follow(path).map(|l| l.place) {
        Some(Place::Path { path, .. }) => apps::open_folder(&apps::parent_dir(&path)),
        _ => { notify(NotifCategory::Warning, "Shortcut", "What this shortcut opens isn't there any more"); }
    }
}

fn name_in(path: &str) -> &str {
    path.trim_end_matches('/').rsplit('/').next().unwrap_or(path)
}

// =====================================================================
// -----| making them |-----
// =====================================================================

fn desktop_dir() -> String {
    DESKTOP_BG.lock().get_desktop_dir()
}

fn for_app(name: &str) -> Lnk {
    Lnk { target: format!("{}{}", APPS_FOLDER, name), description: String::from(title_of(name)), show: 1, ..Lnk::default() }
}

/// A shortcut to the file, folder or program at `path`, and what to call it.
/// To a shortcut: another of the same.
fn for_path(path: &str) -> Option<(String, Lnk)> {
    if is_shortcut(path) {
        let look = follow(path)?;
        let mut link = look.link;
        // (Where it is from its own folder isn't where it is from another.)
        if let Place::Path { path, .. } = look.place { link.target = crate::userland::file_prefs::windows_path(&path); }
        link.relative = String::new();
        return Some((String::from(shown_name(name_in(path), false)), link));
    }
    let link = Lnk { target: crate::userland::file_prefs::windows_path(path), show: 1, ..Lnk::default() };
    let label = crate::userland::start_pins::label_of(path);
    Some((if label == "/" { String::from("Computer") } else { label }, link))
}

fn same(a: &Lnk, b: &Lnk) -> bool {
    a.target.eq_ignore_ascii_case(&b.target) && a.arguments == b.arguments
}

/// The shortcuts in folder `dir`: name and what each says.
fn shortcuts_in(dir: &str) -> Vec<(String, Lnk)> {
    let names = VFS.list_dir(dir).unwrap_or_default().into_iter().map(|e| e.name).filter(|n| is_shortcut(n));
    names.filter_map(|n| read(&apps::join_in(dir, &n)).map(|l| (n, l))).collect()
}

/// Make `link`'s file in folder `dir`, called `label` or the next free name
/// like it: the file's name. None: it couldn't be (said why).
fn make(dir: &str, label: &str, link: &Lnk) -> Option<String> {
    let label: String = label.chars().map(|c| if c.is_control() || "\\/:*?\"<>|".contains(c) { ' ' } else { c }).collect();
    let label = label.trim().trim_end_matches('.');
    let label = if label.is_empty() { "Shortcut" } else { label };
    let name = (1..1000)
        .map(|n| if n == 1 { format!("{}.lnk", label) } else { format!("{} ({}).lnk", label, n) })
        .find(|n| VFS.stat(&apps::join_in(dir, n)).is_none())?;
    let path = apps::join_in(dir, &name);
    if !user_may(&path, Op::Write) { return None; }
    let is_dir = vfs_path(&link.target).and_then(|p| VFS.stat(&p)).is_some_and(|s| s.is_dir);
    if let Err(e) = VFS.write_file(&path, &link.to_bytes(is_dir)) {
        let why = match e {
            crate::fs::vfs::VfsError::ReadOnly => ": the disk is read-only",
            crate::fs::vfs::VfsError::NoSpace => ": the disk is full",
            _ => "",
        };
        notify(NotifCategory::Warning, "Shortcut", &format!("The shortcut to {} couldn't be made{}", label, why));
        return None;
    }
    crate::security::access::note_created(crate::security::access::session_uid(), &path);
    apps::refresh_file_managers_in(dir);
    Some(name)
}

/// Put `link` on the desktop, unless one like it is there, and select it.
fn put_on_desktop(label: &str, link: &Lnk) -> bool {
    let dir = desktop_dir();
    let there = shortcuts_in(&dir).into_iter().find(|(_, l)| same(l, link)).map(|(n, _)| n);
    let (name, said) = match there {
        Some(n) => (n, "is already on the desktop"),
        None => match make(&dir, label, link) {
            Some(n) => (n, "is on the desktop now"),
            None => return false,
        },
    };
    notify_passing(NotifCategory::Success, "Desktop", &format!("{} {}", shown_name(&name, false), said));
    let mut bg = DESKTOP_BG.lock();
    bg.selected = Some(name);
    bg.selected_at = 0;
    true
}

/// "Add shortcut to desktop", for a file, folder or program.
pub fn add_path(path: &str) {
    if let Some((label, link)) = for_path(path) { put_on_desktop(&label, &link); }
}

/// The same for an app that's part of VEILOS.
pub fn add_app(name: &str) {
    put_on_desktop(title_of(name), &for_app(name));
}

/// Files dropped into `dir` with Ctrl+Shift: shortcuts to them there.
pub fn make_in(paths: &[String], dir: &str) {
    for (label, link) in paths.iter().filter_map(|p| for_path(p)) {
        if make(dir, &label, &link).is_none() { break; }
    }
}

/// A shortcut to folder `path` in `dir`, called `label`, unless there is one.
/// False if it couldn't be made.
pub fn to_folder(dir: &str, label: &str, path: &str) -> bool {
    let link = Lnk { target: crate::userland::file_prefs::windows_path(path), show: 1, ..Lnk::default() };
    let file = apps::join_in(dir, &format!("{}.lnk", label));
    VFS.stat(&file).is_some() || VFS.write_file(&file, &link.to_bytes(true)).is_ok()
}

fn item(label: &str, action: ContextAction) -> ContextMenuItem {
    ContextMenuItem { label: String::from(label), action, enabled: true }
}

/// What a menu on the file or folder at `path` has about shortcuts.
pub fn menu_items(path: &str) -> Vec<ContextMenuItem> {
    let mut items = Vec::new();
    if is_shortcut(path) && matches!(follow(path), Some(Look { place: Place::Path { .. }, .. })) {
        items.push(item("Open its location", ContextAction::OpenLocation(String::from(path))));
    }
    let on_desktop = apps::parent_dir(path).trim_end_matches('/').eq_ignore_ascii_case(desktop_dir().trim_end_matches('/'));
    if !on_desktop { items.push(item("Add shortcut to desktop", ContextAction::AddToDesktop(String::from(path)))); }
    if crate::userland::programs::is_listed(path) { items.push(item("Remove...", ContextAction::RemovePrograms)); }
    items
}

/// The menu of an app in Start.
pub fn app_menu(name: &str) -> Vec<ContextMenuItem> {
    let Some((name, _)) = builtin_apps().find(|a| a.0 == name) else { return Vec::new() };
    alloc::vec![item("Open", ContextAction::OpenApp(name)), item("Add shortcut to desktop", ContextAction::AddAppToDesktop(name))]
}

// =====================================================================
// -----| drawing |-----
// =====================================================================

/// The icon of the shortcut at `path` (its size and time from the listing):
/// what it's to, and an arrow.
pub fn draw(r: &Renderer, path: &str, bytes: u64, mtime: i64, x: i32, y: i32, size: i32, p: ColorPalette) {
    match known(path, bytes, mtime) {
        Some(look) => draw_look(r, &look, x, y, size, p),
        None => crate::gui::file_icons::draw(r, crate::gui::file_icons::Kind::Other, x, y, size, p),
    }
}

/// The picture the file at `path` has of its own (its size and time from the
/// listing), `px` big, once it's made: a program's icon, that of what a
/// shortcut is to, or a small copy of a picture.
pub fn picture(path: &str, bytes: u64, mtime: i64, px: i32) -> Option<Arc<crate::gui::thumbs::Thumb>> {
    use crate::gui::thumbs;
    if is_shortcut(path) {
        let look = known(path, bytes, mtime)?;
        let (path, i, bytes, time) = look.icon.as_ref()?;
        return thumbs::icon(path, *i, *bytes, *time, px);
    }
    if thumbs::is_picture(path) { return thumbs::get(path, bytes, mtime); }
    if has_icons(path) { thumbs::icon(path, 0, bytes, mtime, px) } else { None }
}

/// What a Start pin is ("folder", "program" or "file"), and may it have a
/// `picture`?
pub fn pin_look(path: &str) -> (&'static str, bool) {
    if VFS.stat(path).is_some_and(|s| s.is_dir) { return ("folder", false); }
    let program = crate::gui::open_with::is_program(path) || program_of(path).is_some();
    let picture = is_shortcut(path) || has_icons(path) || crate::gui::thumbs::is_picture(path);
    (if program { "program" } else { "file" }, picture)
}

fn draw_look(r: &Renderer, look: &Look, x: i32, y: i32, size: i32, p: ColorPalette) {
    use crate::gui::file_icons::{self, Kind};
    if let Some(t) = look.icon.as_ref().and_then(|(path, i, bytes, time)| crate::gui::thumbs::icon(path, *i, *bytes, *time, size)) {
        crate::gui::thumbs::draw(&t, x, y, size);
        return;
    }
    let kind = match &look.place {
        Place::App(name) => return draw_app(r, name, x, y, size, p),
        Place::Path { path, is_dir } => file_icons::kind_of(name_in(path), *is_dir),
        Place::Gone(_) => Kind::Other,
    };
    file_icons::draw(r, kind, x, y, size, p);
}

/// The arrow over a shortcut's icon, at its bottom left.
pub fn draw_arrow(r: &Renderer, x: i32, y: i32, size: i32) {
    const PAGE: Color = Color { r: 250, g: 250, b: 252 };
    const EDGE: Color = Color { r: 110, g: 116, b: 136 };
    const ARROW: Color = Color { r: 24, g: 92, b: 200 };
    // A 5 x 5 arrow on a 9 x 9 page; in a big icon twice the size, on 7 x 7.
    let (u, pad) = if size >= 48 { (2, 1) } else { (1, 2) };
    let page = (5 + 2 * pad) * u;
    let top = y + size - page;
    r.fill_rect(Rect::new(x, top, page as u32, page as u32), EDGE);
    r.fill_rect(Rect::new(x + 1, top + 1, page as u32 - 2, page as u32 - 2), PAGE);
    let fill = |gx: i32, gy: i32, gw: i32, gh: i32| {
        r.fill_rect(Rect::new(x + (pad + gx) * u, top + (pad + gy) * u, (gw * u) as u32, (gh * u) as u32), ARROW);
    };
    // Up and to the right.
    fill(1, 0, 4, 1);
    fill(4, 0, 1, 4);
    for i in 0..4 { fill(3 - i, 1 + i, 1, 1); }
}

/// The icon of an app that's part of VEILOS, as file_icons draws: from
/// rectangles on a 16 x 16 grid.
pub fn draw_app(r: &Renderer, name: &str, x: i32, y: i32, size: i32, p: ColorPalette) {
    if name == "files" { return crate::gui::file_icons::draw(r, crate::gui::file_icons::Kind::Folder, x, y, size, p); }
    const fn rgb(r: u8, g: u8, b: u8) -> Color { Color { r, g, b } }
    let tile = match name {
        "terminal" => rgb(64, 72, 98),
        "editor" => rgb(58, 122, 214),
        "clipboard" => rgb(206, 134, 40),
        "logs" => rgb(96, 108, 132),
        "music" => rgb(150, 80, 190),
        "taskmgr" => rgb(38, 142, 98),
        "installer" => rgb(24, 140, 150),
        "mesh" => rgb(44, 110, 190),
        "launcher" => rgb(84, 92, 200),
        "browser" => rgb(30, 128, 208),
        _ => rgb(86, 94, 112),
    };
    let u = (size / 16).max(1);
    let (x, y) = (x + (size - u * 16) / 2, y + (size - u * 16) / 2);
    let fill = |gx: i32, gy: i32, gw: i32, gh: i32, c: Color| {
        r.fill_rect(Rect::new(x + gx * u, y + gy * u, (gw * u) as u32, (gh * u) as u32), c);
    };
    // A tile without its corners.
    fill(2, 1, 12, 14, tile);
    fill(1, 2, 14, 12, tile);
    const W: Color = rgb(246, 248, 252);
    let draw = |cells: &[(i32, i32, i32, i32)]| cells.iter().for_each(|&(gx, gy, gw, gh)| fill(gx, gy, gw, gh, W));
    match name {
        "terminal" => {
            draw(&[(8, 10, 4, 1)]);
            for (gx, gy) in [(4, 5), (5, 6), (6, 7), (5, 8), (4, 9)] { fill(gx, gy, 1, 1, rgb(90, 214, 130)); }
        }
        "editor" => draw(&[(4, 4, 8, 1), (4, 6, 8, 1), (4, 8, 6, 1), (4, 10, 4, 1), (10, 10, 2, 2)]),
        "clipboard" => {
            draw(&[(4, 4, 8, 9), (6, 3, 4, 1)]);
            for gy in [6, 8, 10] { fill(6, gy, 4, 1, tile); }
        }
        "logs" => draw(&[(4, 4, 1, 1), (6, 4, 6, 1), (4, 7, 1, 1), (6, 7, 6, 1), (4, 10, 1, 1), (6, 10, 4, 1)]),
        "music" => draw(&[(7, 4, 1, 7), (8, 4, 4, 1), (11, 5, 1, 5), (5, 10, 3, 2), (9, 9, 3, 2)]),
        "taskmgr" => draw(&[(4, 9, 2, 3), (7, 6, 2, 6), (10, 4, 2, 8)]),
        "installer" => draw(&[(7, 3, 2, 5), (5, 7, 6, 1), (6, 8, 4, 1), (7, 9, 2, 1), (4, 11, 8, 1)]),
        "mesh" => {
            draw(&[(6, 3, 4, 3), (3, 10, 4, 3), (9, 10, 4, 3)]);
            fill(7, 6, 1, 2, W);
            fill(5, 8, 6, 1, W);
            fill(5, 9, 1, 1, W);
            fill(10, 9, 1, 1, W);
        }
        "launcher" => for gy in 0..3 { for gx in 0..3 { fill(4 + gx * 3, 4 + gy * 3, 2, 2, W); } },
        "browser" => {
            // A globe.
            draw(&[(6, 3, 4, 1), (4, 4, 2, 1), (10, 4, 2, 1), (3, 6, 1, 4), (12, 6, 1, 4), (4, 11, 2, 1), (10, 11, 2, 1), (6, 12, 4, 1),
                (4, 5, 1, 1), (11, 5, 1, 1), (4, 10, 1, 1), (11, 10, 1, 1), (4, 7, 8, 1), (7, 4, 1, 8)]);
        }
        // Settings: sliders.
        _ => draw(&[(4, 5, 8, 1), (9, 4, 2, 3), (4, 10, 8, 1), (5, 9, 2, 3)]),
    }
}

// =====================================================================
// -----| "Add app shortcuts" |-----
// =====================================================================

/// The desktop's panel of apps (desktop_files::DeskPanel): VEILOS's own, the
/// native ones installed, and those Windows installers put in their Start
/// menu. A click puts one on the desktop.
pub struct AppPanel {
    apps: Vec<PanelApp>,
    /// The one the keyboard is on.
    at: usize,
}

struct PanelApp {
    title: String,
    look: Look,
    on_desktop: bool,
}

const ROW_H: i32 = 42;
const HEAD_H: i32 = 58;
const FOOT_H: i32 = 48;

/// The shortcuts installers made in the Start menu, everybody's and the
/// user's (win32/shell32/src/places.rs): title and path, those to
/// uninstallers left out.
pub fn start_menu_links() -> Vec<(String, String)> {
    let Some(home) = recycle::home() else { return Vec::new() };
    let mut folders: Vec<(String, usize)> = start_menu_folders(&home).into_iter().map(|d| (d, 0)).collect();
    let mut out = Vec::new();
    while let Some((dir, depth)) = folders.pop() {
        if !user_may_quiet(&dir, Op::Read) { continue; }
        for e in VFS.list_dir(&dir).unwrap_or_default() {
            if e.name.starts_with('.') || out.len() >= 200 { continue; }
            if e.file_type == crate::fs::vfs::FileType::Directory {
                if depth < 3 { folders.push((apps::join_in(&dir, &e.name), depth + 1)); }
            } else if let Some(title) = lnk::stem(&e.name).filter(|t| !crate::userland::uninstall_line::is_uninstaller(t)) {
                out.push((String::from(title), apps::join_in(&dir, &e.name)));
            }
        }
    }
    out
}

/// The Start menu folders installers use, for Search to look in.
pub fn start_menu_folders(home: &str) -> [String; 2] {
    ["/ProgramData", &format!("{}/AppData/Roaming", home)].map(|d| format!("{}/Microsoft/Windows/Start Menu/Programs", d))
}

impl AppPanel {
    pub fn new() -> AppPanel {
        let there = shortcuts_in(&desktop_dir());
        let mut list: Vec<PanelApp> = Vec::new();
        let mut add = |title: String, link: Lnk, dir: &str| {
            let on_desktop = there.iter().any(|(_, l)| same(l, &link));
            let look = look_up(link, dir);
            let dup = list.iter().any(|a| a.title.eq_ignore_ascii_case(&title) && a.look.place == look.place);
            if !dup && !matches!(look.place, Place::Gone(_)) { list.push(PanelApp { title, look, on_desktop }); }
        };
        for (name, title) in builtin_apps().filter(|a| crate::gui::search::offered(a.0)) { add(String::from(title), for_app(name), "/"); }
        let user = crate::security::users::SESSION.lock().username.clone();
        for r in crate::native::package::list().unwrap_or_default().into_iter().filter(|r| r.installed) {
            let path = format!("{}/{}", crate::native::package::app_folder(&user, &r.id), r.entry);
            if let Some((_, link)) = for_path(&path) { add(r.name, link, "/"); }
        }
        for (title, path) in start_menu_links() {
            if let Some(link) = read(&path) { add(title, link, &apps::parent_dir(&path)); }
        }
        list.sort_by(|a, b| apps::natural_cmp(&a.title, &b.title));
        AppPanel { apps: list, at: 0 }
    }

    /// The height it likes, where there's room for `room`.
    pub fn height(&self, room: u32) -> u32 {
        let rows = (self.apps.len() as i32 + 1) / 2;
        let most = ((room as i32 - HEAD_H - FOOT_H) / ROW_H).max(1);
        (HEAD_H + FOOT_H + rows.min(most) * ROW_H) as u32
    }

    fn per_page(panel: Rect) -> usize {
        ((panel.h as i32 - HEAD_H - FOOT_H) / ROW_H).max(1) as usize * 2
    }

    fn pages(&self, panel: Rect) -> usize {
        self.apps.len().div_ceil(Self::per_page(panel)).max(1)
    }

    /// The apps of the page shown, and where each is.
    fn shown(&self, panel: Rect) -> impl Iterator<Item = (usize, Rect)> {
        let per = Self::per_page(panel);
        let first = self.at / per * per;
        let w = (panel.w as i32 - 24) / 2;
        (first..self.apps.len().min(first + per)).map(move |i| {
            let k = (i - first) as i32;
            (i, Rect::new(panel.x + 12 + k % 2 * w, panel.y + HEAD_H + k / 2 * ROW_H, w as u32 - 4, ROW_H as u32 - 4))
        })
    }

    pub fn paint(&self, r: &Renderer, panel: Rect, p: ColorPalette) {
        look::panel(panel, &p);
        look::title("Add app shortcuts", panel.x + 16, panel.y + 14, panel.w as i32 - 32, &p);
        r.draw_text(&r.fit_text("Click an app to put it on the desktop", panel.w as i32 - 32), panel.x + 16, panel.y + 34, p.text_secondary);
        for (i, c) in self.shown(panel) {
            let a = &self.apps[i];
            if i == self.at {
                look::chosen(c, &p);
            }
            draw_look(r, &a.look, c.x + 4, c.y + 3, 32, p);
            let (tx, room) = (c.x + 44, c.w as i32 - 48);
            if a.on_desktop {
                r.draw_text(&r.fit_text(&a.title, room), tx, c.y + 6, p.text_primary);
                r.draw_text(&r.fit_text("On the desktop", room), tx, c.y + 21, p.text_secondary);
            } else {
                r.draw_text(&r.fit_text(&a.title, room), tx, c.y + 13, p.text_primary);
            }
        }
        let pages = self.pages(panel);
        if pages > 1 {
            let page = self.at / Self::per_page(panel) + 1;
            r.draw_text(&format!("Page {} of {}", page, pages), panel.x + 16, panel.y + panel.h as i32 - 30, p.text_secondary);
            apps::panel_button_paint(apps::panel_button(panel, 1), "Next page", Kind::Plain, p);
        }
        apps::panel_button_paint(apps::panel_button(panel, 0), "Done", Kind::Main, p);
    }

    fn add(&mut self) {
        if let Some(a) = self.apps.get_mut(self.at) {
            if put_on_desktop(&a.title, &a.look.link) { a.on_desktop = true; }
        }
    }

    fn next_page(&mut self, panel: Rect) {
        let per = Self::per_page(panel);
        self.at = (self.at / per + 1) % self.pages(panel) * per;
    }

    /// A click at (x, y). True: the panel is done with.
    pub fn click(&mut self, panel: Rect, x: i32, y: i32) -> bool {
        if apps::panel_button(panel, 0).contains(x, y) { return true; }
        if self.pages(panel) > 1 && apps::panel_button(panel, 1).contains(x, y) {
            self.next_page(panel);
            return false;
        }
        let over = self.shown(panel).find(|(_, c)| c.contains(x, y)).map(|(i, _)| i);
        if let Some(i) = over {
            self.at = i;
            self.add();
        }
        false
    }

    /// A typed key. True: the panel is done with.
    pub fn key(&mut self, ch: char) -> bool {
        match ch {
            '\n' | '\r' | ' ' => self.add(),
            '\x1b' => return true,
            _ => {}
        }
        false
    }

    /// The arrows and Page Down.
    pub fn raw_key(&mut self, key: pc_keyboard::KeyCode, panel: Rect) {
        use pc_keyboard::KeyCode as K;
        let to = match key {
            K::ArrowLeft => self.at.checked_sub(1),
            K::ArrowUp => self.at.checked_sub(2),
            K::ArrowRight => Some(self.at + 1),
            K::ArrowDown => Some(self.at + 2),
            K::PageDown => return self.next_page(panel),
            _ => None,
        };
        if let Some(to) = to.filter(|&t| t < self.apps.len()) { self.at = to; }
    }
}
