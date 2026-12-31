// -----| Personalisation |-----
//
// Each user's look, as Windows' Personalisation keeps it: a theme (light or
// dark, any /THEMES/*.VSH), an accent colour (the theme's own, or one of
// Windows' accent colours), the wallpaper (the system's, none, or a
// picture) and how it fits the screen. Kept in `<home>/personal.cfg`.
//
// The wallpaper is applied here (desktop::DESKTOP_BG). The theme is the
// shell's: SHELL.VSH sets THEME to `personal_theme()` (the theme file's
// object with the accent put in) at sign-in and when Settings changes it,
// so its elements and the kernel's palette (vscript::apply_theme_object)
// follow it together. At sign-out the shell is rebuilt with its own theme
// and the system's wallpaper (/config.vsh's, noted here) comes back.
//
// A theme file is read on its own (`theme_object`, a scratch interpreter
// that can't change anything), so a theme added to /THEMES is offered
// without editing SHELL.VSH: NAME.VSH defines `var NAME = { ... }`.

use alloc::collections::BTreeMap;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use spin::Mutex;

use crate::fs::vfs::VFS;
use crate::task::pointer::{self, Choices};
use crate::vsh::vsh_lang::{Rgba, VValue};

const FILE: &str = "personal.cfg";
const HEADER: &str = "VPS1";
const THEMES_DIR: &str = "/THEMES";
const DEFAULT_THEME: &str = "DARK";

/// The accent colours (Windows' own), after the theme's.
pub const ACCENTS: &[(&str, Option<(u8, u8, u8)>)] = &[
    ("Theme's own", None),
    ("Blue", Some((0x00, 0x78, 0xD4))),
    ("Teal", Some((0x00, 0x99, 0xBC))),
    ("Green", Some((0x10, 0x89, 0x3E))),
    ("Purple", Some((0x87, 0x64, 0xB8))),
    ("Pink", Some((0xE3, 0x00, 0x8C))),
    ("Red", Some((0xE8, 0x11, 0x23))),
    ("Orange", Some((0xF7, 0x63, 0x0C))),
    ("Gold", Some((0xFF, 0xB9, 0x00))),
    ("Graphite", Some((0x69, 0x79, 0x7E))),
];

/// How the wallpaper fits: Windows' five, by the names WALLPAPER_POSITION
/// takes.
pub const POSITIONS: &[(&str, &str)] = &[
    ("CROP", "Fill"),
    ("WINDOW_FIT", "Fit"),
    ("STRETCH", "Stretch"),
    ("TILE", "Tile"),
    ("CENTER", "Centre"),
];

#[derive(Clone, PartialEq, Eq, Debug)]
pub enum Wall {
    /// The system's (/config.vsh's).
    System,
    /// None: the theme's background colour.
    Plain,
    Picture(String),
}

#[derive(Clone, Debug)]
pub struct Personal {
    pub theme: String,
    /// An index into ACCENTS (0: the theme's own).
    pub accent: usize,
    pub wallpaper: Wall,
    /// An index into POSITIONS; None: the system's.
    pub position: Option<usize>,
    /// Text size (accessibility), in percent: one of TEXT_SIZES.
    pub text_size: u32,
    /// The mouse and the touchpad (task/pointer.rs).
    pub pointer: Choices,
}

impl Personal {
    const fn default() -> Personal {
        Personal { theme: String::new(), accent: 0, wallpaper: Wall::System, position: None, text_size: 100, pointer: Choices::default() }
    }
}

/// The text sizes offered (Windows' Text size goes from 100% to 225%).
pub const TEXT_SIZES: &[u32] = &[100, 125, 150, 175, 200];

/// The signed-in user's text size (100 with nobody signed in): the shell
/// is built at it (vsh::shell), Windows programs get their system fonts at
/// it (nt::user::query).
/// The shell is drawn for 1024x768 at 100%: a text size is offered only
/// where the main display holds the shell at it, as Windows offers only
/// the scales a display holds (a smaller one has the magnifier).
pub fn max_text_size() -> u32 {
    let (_, w, h) = crate::gui::desktop::main_display();
    let fits = (w * 100 / 1024).min(h * 100 / 768);
    TEXT_SIZES.iter().copied().filter(|t| *t <= fits).max().unwrap_or(100)
}

/// The text size in use: the user's, as far as the main display holds it.
pub fn text_size() -> u32 {
    let chosen = SESSION.try_lock().and_then(|s| s.as_ref().map(|s| s.p.text_size)).unwrap_or(100);
    chosen.min(max_text_size())
}

struct Session {
    home: String,
    p: Personal,
}

static SESSION: Mutex<Option<Session>> = Mutex::new(None);

/// The system's wallpaper and its position (/config.vsh's): what a user
/// who hasn't chosen gets, and what comes back at sign-out.
static SYSTEM: Mutex<(Option<String>, Option<String>)> = Mutex::new((None, None));

/// /config.vsh is running (apps::load_config_vsh). It runs once the
/// desktop is first up, which can be after the first sign-in, so whether
/// anyone is signed in doesn't say whose a setting is.
static IN_CONFIG: core::sync::atomic::AtomicBool = core::sync::atomic::AtomicBool::new(false);

fn is_system() -> bool {
    IN_CONFIG.load(core::sync::atomic::Ordering::Acquire) || SESSION.lock().is_none()
}

/// vscript: WALLPAPER_PATH set. From /config.vsh, or with nobody signed
/// in, it's the system's.
pub fn note_wallpaper(path: &str) {
    if is_system() {
        SYSTEM.lock().0 = Some(String::from(path));
    }
}

pub fn note_position(pos: &str) {
    if is_system() {
        SYSTEM.lock().1 = Some(String::from(pos));
    }
}

pub fn config_starting() {
    IN_CONFIG.store(true, core::sync::atomic::Ordering::Release);
}

/// /config.vsh has run: what it set is the system's; a user signed in
/// already gets their own wallpaper back (it put the system's up).
pub fn config_done() {
    IN_CONFIG.store(false, core::sync::atomic::Ordering::Release);
    let p = SESSION.lock().as_ref().map(|s| s.p.clone());
    if let Some(p) = p {
        apply_wallpaper(Some(&p));
    }
}

// -----| themes |-----

/// The themes there are: /THEMES/*.VSH by name, the default first.
pub fn themes() -> Vec<String> {
    let mut names: Vec<String> = VFS.list_dir(THEMES_DIR).unwrap_or_default().into_iter()
        .filter(|e| e.file_type != crate::fs::vfs::FileType::Directory)
        .filter_map(|e| {
            let upper = e.name.to_ascii_uppercase();
            upper.strip_suffix(".VSH").map(String::from)
        })
        .filter(|n| !n.is_empty())
        .collect();
    names.sort();
    names.dedup();
    if let Some(i) = names.iter().position(|n| n == DEFAULT_THEME) {
        let d = names.remove(i);
        names.insert(0, d);
    }
    names
}

/// A theme file run where it can't do anything but define its values: no
/// system settings, no functions, no imports, no elements.
struct ThemeHost;

impl crate::vsh::vsh_lang::Host for ThemeHost {
    fn set_system(&mut self, name: &str, _value: &VValue) -> Result<(), String> {
        Err(format!("a file of values can't set {}", name))
    }
    fn call(&mut self, _name: &str, _args: &[crate::vsh::vsh_lang::CallArg]) -> Option<Result<VValue, String>> {
        None
    }
}

/// /THEMES/NAME.VSH's NAME object.
pub fn theme_object(name: &str) -> Result<BTreeMap<String, VValue>, String> {
    object_in(&format!("{}/{}.VSH", THEMES_DIR, name), name)
}

/// The object `name` that the script at `path` defines, which can't do
/// anything else.
pub fn object_in(path: &str, name: &str) -> Result<BTreeMap<String, VValue>, String> {
    let text = VFS.read_file(path).ok().and_then(|b| String::from_utf8(b).ok())
        .ok_or_else(|| format!("{} can't be read", path))?;
    let mut interp = crate::vsh::vsh_lang::Interp::new();
    let errs = interp.load(path, &text, &mut ThemeHost);
    if let Some(e) = errs.first() {
        return Err(format!("{}: {}", path, e));
    }
    match interp.get_global(name) {
        Some(VValue::Object(o)) => Ok(o.clone()),
        _ => Err(format!("{} doesn't define {} = {{ ... }}", path, name)),
    }
}

fn rgba((r, g, b): (u8, u8, u8)) -> VValue {
    VValue::Color(Rgba { r, g, b, a: 255 })
}

/// Black or white, whichever reads on `c` (Gold wants black).
pub(super) fn text_on(c: (u8, u8, u8)) -> (u8, u8, u8) {
    let luma = (c.0 as u32 * 299 + c.1 as u32 * 587 + c.2 as u32 * 114) / 1000;
    if luma > 160 { (0, 0, 0) } else { (255, 255, 255) }
}

fn mix(a: (u8, u8, u8), b: (u8, u8, u8), t: u32) -> (u8, u8, u8) {
    let m = |x: u8, y: u8| ((x as u32 * (100 - t) + y as u32 * t) / 100) as u8;
    (m(a.0, b.0), m(a.1, b.1), m(a.2, b.2))
}

/// The signed-in user's theme with their accent in it (hover, press and
/// selection made from it, lighter or darker as the theme is dark or
/// light). None with nobody signed in.
pub fn theme_for_user() -> Option<Result<BTreeMap<String, VValue>, String>> {
    let p = SESSION.lock().as_ref()?.p.clone();
    let name = if p.theme.is_empty() { String::from(DEFAULT_THEME) } else { p.theme.clone() };
    let mut obj = match theme_object(&name) {
        Ok(o) => o,
        // A theme that's gone or broken: the default, rather than nothing.
        Err(e) if name != DEFAULT_THEME => {
            crate::serial_println!("[PERSONAL] {}; using {}", e, DEFAULT_THEME);
            match theme_object(DEFAULT_THEME) {
                Ok(o) => o,
                Err(e) => return Some(Err(e)),
            }
        }
        Err(e) => return Some(Err(e)),
    };
    // A high-contrast theme keeps its own colours: an accent picked for
    // another theme could make text unreadable on it.
    let high_contrast = matches!(obj.get("high_contrast"), Some(VValue::Boolean(true)));
    if let Some(Some(c)) = ACCENTS.get(p.accent).map(|a| a.1).filter(|_| !high_contrast) {
        let bg = match obj.get("background") {
            Some(VValue::Color(b)) => (b.r, b.g, b.b),
            _ => (0, 0, 0),
        };
        let dark = (bg.0 as u32 * 299 + bg.1 as u32 * 587 + bg.2 as u32 * 114) / 1000 < 128;
        let (hover, press) = if dark {
            (mix(c, (255, 255, 255), 20), mix(c, (0, 0, 0), 20))
        } else {
            (mix(c, (0, 0, 0), 15), mix(c, (0, 0, 0), 30))
        };
        obj.insert(String::from("accent"), rgba(c));
        obj.insert(String::from("accent_hover"), rgba(hover));
        obj.insert(String::from("accent_press"), rgba(press));
        obj.insert(String::from("selection"), rgba(mix(c, bg, 45)));
        obj.insert(String::from("on_accent"), rgba(text_on(c)));
    }
    // A theme without it: worked out from its accent.
    if !obj.contains_key("on_accent") {
        if let Some(VValue::Color(a)) = obj.get("accent") {
            let c = text_on((a.r, a.g, a.b));
            obj.insert(String::from("on_accent"), rgba(c));
        }
    }
    Some(Ok(obj))
}

// -----| the wallpaper |-----

fn position_name(p: &Personal) -> Option<String> {
    match p.position {
        Some(i) => POSITIONS.get(i).map(|x| String::from(x.0)),
        None => SYSTEM.lock().1.clone(),
    }
}

/// Put `p`'s wallpaper on the desktop (or the system's, with None).
fn apply_wallpaper(p: Option<&Personal>) {
    let (sys_wall, sys_pos) = SYSTEM.lock().clone();
    let (wall, pos) = match p {
        Some(p) => (
            match &p.wallpaper {
                Wall::System => sys_wall,
                Wall::Plain => None,
                Wall::Picture(path) => Some(path.clone()),
            },
            position_name(p),
        ),
        None => (sys_wall, sys_pos),
    };
    let mut bg = crate::gui::desktop::DESKTOP_BG.lock();
    bg.set_wallpaper_position(pos.as_deref().unwrap_or("STRETCH"));
    match wall {
        Some(path) => {
            if bg.current_wallpaper().as_deref() != Some(path.as_str()) {
                bg.set_wallpaper(&path);
            }
        }
        None => bg.clear_wallpaper(),
    }
    drop(bg);
    crate::gui::desktop::DESKTOP_WM.lock().z_order_dirty = true;
}

/// The pictures offered as wallpapers: the system's, /pictures and the
/// user's Pictures folder (screenshots go there).
pub fn pictures() -> Vec<String> {
    let mut list: Vec<String> = Vec::new();
    if let Some(w) = SYSTEM.lock().0.clone() {
        list.push(w);
    }
    let mut dirs = alloc::vec![String::from("/pictures")];
    if let Some(home) = SESSION.lock().as_ref().map(|s| s.home.clone()) {
        dirs.push(crate::userland::apps::join_in(&home, "Pictures"));
    }
    for dir in dirs {
        let mut found: Vec<String> = VFS.list_dir(&dir).unwrap_or_default().into_iter()
            .filter(|e| e.file_type != crate::fs::vfs::FileType::Directory && is_wallpaper(&e.name))
            .map(|e| crate::userland::apps::join_in(&dir, &e.name))
            .collect();
        found.sort_by_key(|p| p.to_ascii_lowercase());
        for f in found {
            if !list.iter().any(|l| l.eq_ignore_ascii_case(&f)) {
                list.push(f);
            }
        }
    }
    list
}

/// A picture the desktop can show (DesktopBackground::refresh decodes these).
pub fn is_wallpaper(name: &str) -> bool {
    let u = name.to_ascii_uppercase();
    [".JPG", ".JPEG", ".PNG", ".GIF"].iter().any(|e| u.ends_with(e))
}

// -----| kept |-----

fn parse(text: &str) -> Personal {
    let mut p = Personal::default();
    let mut lines = text.lines();
    if lines.next() != Some(HEADER) {
        return p;
    }
    for line in lines {
        match line.split_once('=') {
            Some(("theme", v)) => p.theme = String::from(v.trim()),
            Some(("accent", v)) => p.accent = ACCENTS.iter().position(|a| a.0.eq_ignore_ascii_case(v.trim())).unwrap_or(0),
            Some(("wallpaper", v)) => p.wallpaper = match v.trim() {
                "system" => Wall::System,
                "none" => Wall::Plain,
                path if path.starts_with('/') => Wall::Picture(String::from(path)),
                _ => Wall::System,
            },
            Some(("position", v)) => p.position = POSITIONS.iter().position(|x| x.0.eq_ignore_ascii_case(v.trim())),
            Some(("text_size", v)) => {
                if let Ok(n) = v.trim().parse::<u32>() {
                    if TEXT_SIZES.contains(&n) {
                        p.text_size = n;
                    }
                }
            }
            Some((key, v)) => p.pointer.read(key, v.trim()),
            None => {}
        }
    }
    p
}

fn save(home: &str, p: &Personal) -> bool {
    let mut text = format!("{}\n", HEADER);
    if !p.theme.is_empty() {
        text.push_str(&format!("theme={}\n", p.theme));
    }
    text.push_str(&format!("accent={}\n", ACCENTS[p.accent.min(ACCENTS.len() - 1)].0));
    text.push_str(&format!("wallpaper={}\n", match &p.wallpaper {
        Wall::System => String::from("system"),
        Wall::Plain => String::from("none"),
        Wall::Picture(path) => path.clone(),
    }));
    if let Some(i) = p.position {
        text.push_str(&format!("position={}\n", POSITIONS[i].0));
    }
    if p.text_size != 100 {
        text.push_str(&format!("text_size={}\n", p.text_size));
    }
    text.push_str(&p.pointer.lines());
    VFS.write_file(&crate::userland::apps::join_in(home, FILE), text.as_bytes()).is_ok()
}

/// At sign-in: the user's look (the theme by the shell's `login` handler).
pub fn start_session(home: Option<String>) {
    let Some(home) = home else { return };
    // Safe mode: the built-in look, not the user's.
    if crate::sys::recovery::safe_mode() {
        return;
    }
    let p = VFS.read_file(&crate::userland::apps::join_in(&home, FILE)).ok()
        .and_then(|b| String::from_utf8(b).ok())
        .map(|t| parse(&t))
        .unwrap_or_else(Personal::default);
    apply_wallpaper(Some(&p));
    pointer::apply(&p.pointer);
    *SESSION.lock() = Some(Session { home, p });
}

/// At sign-out: the system's wallpaper again (the shell is rebuilt with
/// its own theme), and the mouse as it comes.
pub fn end_session() {
    *SESSION.lock() = None;
    pointer::apply(&Choices::default());
    apply_wallpaper(None);
}

pub fn current() -> Option<Personal> {
    SESSION.lock().as_ref().map(|s| s.p.clone())
}

/// Change the signed-in user's choices with `f`, put them in force with
/// `apply`, and keep them.
fn change_with(f: impl FnOnce(&mut Personal), apply: impl FnOnce(&Personal)) -> Result<(), &'static str> {
    let (home, p) = {
        let mut g = SESSION.lock();
        let Some(s) = g.as_mut() else { return Err("nobody is signed in") };
        f(&mut s.p);
        (s.home.clone(), s.p.clone())
    };
    apply(&p);
    if save(&home, &p) { Ok(()) } else { Err("changed, but couldn't be kept") }
}

/// Their look: its wallpaper goes on the desktop.
fn change(f: impl FnOnce(&mut Personal)) -> Result<(), &'static str> {
    change_with(f, |p| apply_wallpaper(Some(p)))
}

/// Their mouse and touchpad.
pub fn change_pointer(f: impl FnOnce(&mut Choices)) -> Result<(), &'static str> {
    change_with(|p| f(&mut p.pointer), |p| pointer::apply(&p.pointer))
}

fn step(i: usize, n: usize, d: i64) -> usize {
    (i as i64 + d).rem_euclid(n as i64) as usize
}

/// The wallpapers to choose from: the system's, the pictures there are,
/// then none.
fn walls() -> Vec<Wall> {
    let sys = SYSTEM.lock().0.clone();
    let mut choices: Vec<Wall> = alloc::vec![Wall::System];
    choices.extend(pictures().into_iter().filter(|p| Some(p) != sys.as_ref()).map(Wall::Picture));
    choices.push(Wall::Plain);
    choices
}

/// What there is to choose for one of `step_setting`'s settings, and which
/// is chosen: in the order it steps through them.
pub fn choices(what: &str) -> (Vec<String>, usize) {
    let p = current().unwrap_or_else(Personal::default);
    match what {
        "theme" => {
            let list = themes();
            let now = if p.theme.is_empty() { DEFAULT_THEME } else { p.theme.as_str() };
            let at = list.iter().position(|t| t == now).unwrap_or(0);
            (list.iter().map(|t| title_of(t)).collect(), at)
        }
        "accent" => (ACCENTS.iter().map(|a| String::from(a.0)).collect(), p.accent),
        "wallpaper" => {
            let list = walls();
            let at = list.iter().position(|c| *c == p.wallpaper).unwrap_or(0);
            let names = list.iter().map(|w| match w {
                Wall::System => String::from("The system's"),
                Wall::Plain => String::from("None (a plain colour)"),
                Wall::Picture(path) => String::from(path.rsplit('/').next().unwrap_or(path)),
            });
            (names.collect(), at)
        }
        "position" => {
            let names = core::iter::once("The system's").chain(POSITIONS.iter().map(|x| x.1));
            (names.map(String::from).collect(), p.position.map_or(0, |i| i + 1))
        }
        "text_size" => {
            let max = max_text_size();
            let list: Vec<u32> = TEXT_SIZES.iter().copied().filter(|t| *t <= max).collect();
            let at = list.iter().position(|t| *t == p.text_size.min(max)).unwrap_or(0);
            (list.iter().map(|t| format!("{}%", t)).collect(), at)
        }
        _ => (Vec::new(), 0),
    }
}

/// A theme file's name as it's shown: "High contrast".
fn title_of(theme: &str) -> String {
    let mut title = String::new();
    for (i, c) in theme.chars().enumerate() {
        title.push(if i == 0 { c } else { c.to_ascii_lowercase() });
    }
    title.replace('_', " ")
}

/// Settings' < and >: the next or previous theme, accent, wallpaper or
/// position.
pub fn step_setting(what: &str, d: i64) -> Result<(), &'static str> {
    match what {
        "theme" => {
            let list = themes();
            if list.is_empty() {
                return Err("there are no themes in /THEMES");
            }
            change(|p| {
                let now = if p.theme.is_empty() { DEFAULT_THEME } else { p.theme.as_str() };
                let at = list.iter().position(|t| t == now).unwrap_or(0);
                p.theme = list[step(at, list.len(), d)].clone();
            })
        }
        "accent" => change(|p| p.accent = step(p.accent, ACCENTS.len(), d)),
        "wallpaper" => {
            let choices = walls();
            change(|p| {
                let at = choices.iter().position(|c| *c == p.wallpaper).unwrap_or(0);
                p.wallpaper = choices[step(at, choices.len(), d)].clone();
            })
        }
        "position" => change(|p| {
            // The system's, then Windows' five.
            let at = p.position.map_or(0, |i| i + 1);
            let to = step(at, POSITIONS.len() + 1, d);
            p.position = to.checked_sub(1);
        }),
        // Accessibility (Settings, Personalise): the text size, which the
        // shell is built again at, and Windows programs are told of.
        "text_size" => {
            let max = max_text_size();
            if d > 0 && text_size() >= max {
                return Err(if max == 100 {
                    "this display is too small for bigger text (1280x960 or more is needed): the magnifier works on any"
                } else {
                    "that's the biggest this display holds"
                });
            }
            let r = change(|p| {
                let now = p.text_size.min(max);
                let at = TEXT_SIZES.iter().position(|t| *t == now).unwrap_or(0);
                // Not round: from 200% > doesn't go to 100%.
                let to = (at as i64 + d).clamp(0, TEXT_SIZES.len() as i64 - 1) as usize;
                p.text_size = TEXT_SIZES[to].min(max);
            });
            crate::vsh::shell::text_size_changed(text_size(), "accessibility");
            r
        }
        // The magnifier (gui::magnifier): for this session, not kept.
        "magnifier" => {
            crate::gui::magnifier::set_zoom((crate::gui::magnifier::zoom() as i64 + d)
                .clamp(1, crate::gui::magnifier::MAX_ZOOM as i64) as u32);
            Ok(())
        }
        _ => Err("no such setting"),
    }
}

/// "Set as wallpaper" (a picture's menu): this picture, for this user.
pub fn set_wallpaper(path: &str) {
    let r = if SESSION.lock().is_some() {
        change(|p| p.wallpaper = Wall::Picture(String::from(path)))
    } else {
        crate::gui::desktop::DESKTOP_BG.lock().set_wallpaper(path);
        Ok(())
    };
    if let Err(e) = r {
        crate::gui::desktop::notify(crate::gui::desktop::NotifCategory::Warning, "Wallpaper", e);
    }
}

/// What Settings shows.
pub fn describe() -> BTreeMap<String, VValue> {
    let p = current().unwrap_or_else(Personal::default);
    let (sys_wall, sys_pos) = SYSTEM.lock().clone();
    let name_of = |path: &str| String::from(path.rsplit('/').next().unwrap_or(path));
    let wall = match &p.wallpaper {
        Wall::System => match &sys_wall {
            Some(w) => format!("{} (the system's)", name_of(w)),
            None => String::from("none (the system's)"),
        },
        Wall::Plain => String::from("none"),
        Wall::Picture(path) => name_of(path),
    };
    let pos_label = |name: &str| POSITIONS.iter().find(|x| x.0.eq_ignore_ascii_case(name)).map_or(String::from(name), |x| String::from(x.1));
    let pos = match p.position {
        Some(i) => String::from(POSITIONS[i].1),
        None => format!("{} (the system's)", sys_pos.as_deref().map_or(String::from("Stretch"), pos_label)),
    };
    let theme = if p.theme.is_empty() { String::from(DEFAULT_THEME) } else { p.theme.clone() };
    let mut o = BTreeMap::new();
    o.insert(String::from("theme"), VValue::String(title_of(&theme)));
    // A high-contrast theme keeps its own (theme_for_user).
    let hc = matches!(theme_object(&theme).ok().and_then(|o| o.get("high_contrast").cloned()), Some(VValue::Boolean(true)));
    let accent = String::from(ACCENTS[p.accent.min(ACCENTS.len() - 1)].0);
    o.insert(String::from("accent"), VValue::String(if hc { format!("{} (not with this theme)", accent) } else { accent }));
    let max = max_text_size();
    o.insert(String::from("text_size"), VValue::String(if max == 100 {
        String::from("100% (bigger needs a bigger display)")
    } else {
        format!("{}% (up to {}% on this display)", p.text_size.min(max), max)
    }));
    o.insert(String::from("wallpaper"), VValue::String(wall));
    o.insert(String::from("position"), VValue::String(pos));
    o
}
