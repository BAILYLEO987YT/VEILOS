//! Search: one box for apps, settings, files and commands, as Windows'
//! search opens from the taskbar (its Search button, or Win+S), and from Start
//! by typing.
//!
//! What it finds, in this order:
//! - Apps: the built-in ones (by name, and by the names they go by on
//!   Windows: "explorer", "notepad", "cmd"), and the installed programs
//!   (userland::programs), by name. After them, other programs (.exe) in the
//!   files below, by path. Not uninstallers: Settings, Apps removes
//!   programs.
//! - Settings: the Settings panel and what's reached elsewhere (password,
//!   volume, network, notifications, lock, sign out, the mode).
//! - Files and folders: the signed-in user's home and the system disk, as
//!   far as they may read them, a few levels down (read again when Search
//!   opens, if older than half a minute).
//! - Commands: what's typed, run in the Terminal, when its first word is
//!   one of the terminal's commands (or after a '>').
//!
//! Up and Down pick, Enter opens, Esc or a press elsewhere closes. It
//! takes the keys while it's open. Runs in the GUI task.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicBool, Ordering};
use spin::Mutex;

use crate::gui::gui_toolkit::{Rect, Renderer, ACTIVE_THEME};

#[derive(Clone)]
enum Action {
    /// A built-in app (vsh::shell::open_app's name).
    App(&'static str),
    /// A file, program or folder.
    Open(String),
    Setting(Setting),
    /// A line for the terminal.
    Command(String),
}

#[derive(Clone, Copy)]
enum Setting {
    /// Settings, at a page of SETTINGS.VSH ("" for the one shown last).
    Panel(&'static str),
    Password,
    Volume,
    Network,
    Notifications,
    Lock,
    SignOut,
    Mode,
    Logs,
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Group {
    Apps,
    Settings,
    Files,
    Commands,
}

impl Group {
    fn name(self) -> &'static str {
        match self {
            Group::Apps => "Apps",
            Group::Settings => "Settings",
            Group::Files => "Files and folders",
            Group::Commands => "Commands",
        }
    }
}

#[derive(Clone)]
struct Hit {
    group: Group,
    title: String,
    detail: String,
    action: Action,
    score: u32,
}

/// The built-in apps: shell name, title, other names it's found by.
pub const APPS: &[(&str, &str, &str)] = &[
    ("files", "File Manager", "explorer files folders browse"),
    ("terminal", "Terminal", "shell console command line prompt"),
    ("editor", "Text Editor", "notepad edit text write"),
    ("clipboard", "Clipboard", "clipboard history paste copy"),
    ("logs", "Logs", "event viewer log security audit crash"),
    ("music", "Music", "music player audio songs sound play mp3 flac ogg wav media"),
    ("taskmgr", "Task Manager", "task manager processes programs end kill cpu memory not responding hung"),
    ("installer", "Install VEILOS", "install installer setup disk ssd drive update upgrade erase"),
    ("mesh", "Mesh Manager", "mesh cluster peers network"),
    ("launcher", "App Launcher", "apps launcher start programs"),
];

/// Is an app one to offer? The App Launcher is the Start menu of a PC whose
/// shell isn't running; beside the shell's own it's the same list twice.
pub fn offered(name: &str) -> bool {
    name != "launcher" || !crate::vsh::shell::is_active()
}

/// Settings: title, what it does, words it's found by.
const SETTINGS: &[(Setting, &str, &str, &str)] = &[
    (Setting::Panel(""), "Settings", "Network, display, sound, look, accounts, system", "settings options preferences control panel"),
    (Setting::Panel("account"), "Your account", "Password, sign-in, locking your screen", "account password sign-in lock timeout pin security key"),
    (Setting::Panel("personalise"), "Personalise", "Theme, accent colour, wallpaper", "personalise personalize theme dark light mode colour color accent wallpaper background picture desktop"),
    (Setting::Panel("accessibility"), "Accessibility", "Text size, magnifier, high contrast", "accessibility ease of access text size bigger larger font zoom magnifier magnify high contrast vision keyboard"),
    (Setting::Panel("system"), "About this computer", "Version, processor, memory, display", "about version system info processor cpu memory ram display build"),
    (Setting::Panel("network"), "Network settings", "Your address, DNS servers", "network settings internet ethernet ip address dns dhcp static router gateway"),
    (Setting::Panel("bluetooth"), "Bluetooth", "Pair and connect headphones and speakers", "bluetooth wireless headphones earbuds headset speaker pair pairing connect device"),
    (Setting::Panel("display"), "Display", "Resolution, scale, several displays", "display screen monitor resolution scale size dpi main"),
    (Setting::Panel("sound"), "Sound settings", "Volume, what it plays on", "sound settings audio output speakers headphones hdmi"),
    (Setting::Panel("mouse"), "Mouse and touchpad", "Pointer speed, scrolling, tap to click", "mouse touchpad trackpad pointer cursor speed sensitivity dpi fast slow scroll scrolling direction natural reverse wheel tap click"),
    (Setting::Panel("system"), "Updates", "Look for a newer VEILOS", "update updates upgrade new version"),
    (Setting::Panel("power"), "Screen and sleep", "When the screen goes off and the PC sleeps, and the lid", "sleep screen off timeout idle lid close battery power standby suspend display turn away"),
    (Setting::Panel("power"), "Power mode", "Efficient, Balanced or Performance", "power mode battery saver efficient balanced performance speed heat fan energy"),
    (Setting::Panel("storage"), "Storage", "Disks and free space", "storage disk drive space free volume"),
    (Setting::Panel("apps"), "Default apps", "What opens each kind of file", "default apps programs open with file types associations"),
    (Setting::Panel("apps"), "Installed programs", "See and remove them", "installed programs apps uninstall remove delete add software"),
    (Setting::Panel("admin"), "Accounts and policies", "Other accounts, guest, sign-in rules (admins)", "accounts users policy guest backoff"),
    (Setting::Password, "Change your password", "In the Terminal (PASSWD)", "password passwd change sign-in security"),
    (Setting::Volume, "Volume", "Sound level and mute", "volume sound audio mute speakers"),
    (Setting::Panel("time"), "Date and time", "Time zone, the clock, and setting it from the internet", "date time clock time zone timezone rtc internet automatic ntp set"),
    (Setting::Panel("time"), "Keyboard layout", "Settings: your layouts (Win+Space switches)", "keyboard layout language input azerty qwertz dvorak colemak german french uk japanese"),
    (Setting::Network, "Wi-Fi and network", "Join a Wi-Fi network, see how you're connected", "network internet wifi wi-fi ethernet ip address"),
    (Setting::Notifications, "Notifications", "History and Do not disturb", "notifications do not disturb dnd calendar date"),
    (Setting::Lock, "Lock the screen", "Win+L", "lock screen away"),
    (Setting::SignOut, "Sign out", "End your session", "sign out log out logout logoff"),
    (Setting::Mode, "Security or Performance Mode", "Switch the system's mode", "security performance mode policy"),
    (Setting::Logs, "Logs", "Security and audit logs, crash reports", "logs event viewer crash audit"),
];

struct Index {
    built_ms: u64,
    home: String,
    /// (name, full path, is a folder)
    entries: Vec<(String, String, bool)>,
}

struct Search {
    query: String,
    hits: Vec<Hit>,
    pick: usize,
}

static OPEN: AtomicBool = AtomicBool::new(false);
/// When a press away from it closed it: that press may have been on the
/// Search button, whose click then asks to toggle it, and mustn't open it
/// again.
static CLOSED_BY_PRESS: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);
static STATE: Mutex<Search> = Mutex::new(Search { query: String::new(), hits: Vec::new(), pick: 0 });
static INDEX: Mutex<Option<Index>> = Mutex::new(None);

const W: u32 = 600;
const BOX_H: i32 = 40;
const ROW_H: i32 = 34;
const HEAD_H: i32 = 22;
const MAX_HITS: usize = 12;
/// Programs found only as files, at most.
const MAX_LOOSE: usize = 4;
const INDEX_MAX: usize = 6000;
const INDEX_DEPTH: usize = 6;
const INDEX_FRESH_MS: u64 = 30_000;

pub fn is_open() -> bool {
    OPEN.load(Ordering::Acquire)
}

pub fn close() {
    OPEN.store(false, Ordering::Release);
}

/// The Search button, Win+S: open (empty), or close.
pub fn toggle() {
    if is_open() {
        close();
        return;
    }
    let now = crate::arch::interrupts::TICKS.load(Ordering::Relaxed);
    if now.saturating_sub(CLOSED_BY_PRESS.load(Ordering::Relaxed)) < 1000 {
        return;
    }
    open();
}

/// Open it, empty (toggle, and the first character typed in Start: main.rs).
pub fn open() {
    crate::gui::flyout::close();
    crate::gui::notif_center::close();
    refresh_index();
    {
        let mut s = STATE.lock();
        s.query.clear();
        s.pick = 0;
        s.hits = find("");
    }
    OPEN.store(true, Ordering::Release);
}

// -----| the files |-----

/// Read the files again if they were read for someone else or a while ago.
fn refresh_index() {
    let Some(home) = crate::userland::recycle::home() else {
        *INDEX.lock() = None;
        return;
    };
    let now = crate::arch::time::now_ms();
    if INDEX.lock().as_ref().is_some_and(|i| i.home == home && now.saturating_sub(i.built_ms) < INDEX_FRESH_MS) {
        return;
    }
    use crate::security::access::{user_may_quiet, Op};
    let mut entries: Vec<(String, String, bool)> = Vec::new();
    // Home first (what the user has most), then the rest of the disk.
    // The Start menus first of all: what installers put there, deeper down
    // than the rest is read.
    let mut queue: Vec<(String, usize)> = crate::gui::shortcuts::start_menu_folders(&home).into_iter().map(|d| (d, INDEX_DEPTH - 3)).collect();
    queue.extend([(home.clone(), 0), (String::from("/"), 0)]);
    let mut seen: Vec<String> = Vec::new();
    let mut qi = 0;
    while qi < queue.len() && entries.len() < INDEX_MAX {
        let (dir, depth) = queue[qi].clone();
        qi += 1;
        let lower = dir.to_ascii_lowercase();
        if seen.contains(&lower) || !user_may_quiet(&dir, Op::Read) {
            continue;
        }
        seen.push(lower);
        let Ok(list) = crate::fs::vfs::VFS.list_dir(&dir) else { continue };
        for e in list {
            if e.name == "." || e.name == ".." || e.name.starts_with('.') {
                continue;
            }
            let path = crate::userland::apps::join_in(&dir, &e.name);
            let is_dir = matches!(e.file_type, crate::fs::vfs::FileType::Directory);
            if is_dir && depth + 1 < INDEX_DEPTH {
                queue.push((path.clone(), depth + 1));
            }
            entries.push((e.name, path, is_dir));
            if entries.len() >= INDEX_MAX {
                break;
            }
        }
    }
    crate::serial_println!("[SEARCH] {} files and folders read in {} ms", entries.len(), crate::arch::time::now_ms().saturating_sub(now));
    *INDEX.lock() = Some(Index { built_ms: now, home, entries });
}

/// Programs came or went: the files are read again when Search next opens.
pub fn files_changed() {
    *INDEX.lock() = None;
}

// -----| matching |-----

/// How well `text` matches the query (lower case): 0 not at all; more for
/// the whole of it, its start, a word's start, anywhere in it.
fn score(text: &str, q: &str) -> u32 {
    if q.is_empty() {
        return 1;
    }
    let t = text.to_ascii_lowercase();
    if t == q {
        return 100;
    }
    if t.starts_with(q) {
        return 80;
    }
    if t.split(|c: char| !c.is_alphanumeric()).any(|w| w.starts_with(q)) {
        return 60;
    }
    if t.contains(q) {
        return 40;
    }
    0
}

fn find(query: &str) -> Vec<Hit> {
    let raw = query.trim();
    let q = raw.to_ascii_lowercase();
    let mut hits: Vec<Hit> = Vec::new();
    // '>': a command, whatever it is.
    if let Some(cmd) = raw.strip_prefix('>') {
        let cmd = cmd.trim();
        if !cmd.is_empty() {
            hits.push(Hit { group: Group::Commands, title: format!("Run \"{}\"", cmd), detail: String::from("In the Terminal"), action: Action::Command(String::from(cmd)), score: 100 });
        }
        return hits;
    }
    for (i, &(name, title, words)) in APPS.iter().enumerate() {
        if !offered(name) { continue; }
        // With nothing typed, all of them, in their own order.
        let s = if q.is_empty() { 100 - i as u32 } else { score(title, &q).max(score(words, &q).saturating_sub(10)) };
        if s > 0 {
            hits.push(Hit { group: Group::Apps, title: String::from(title), detail: String::from("App"), action: Action::App(name), score: s });
        }
    }
    for &(setting, title, detail, words) in SETTINGS {
        if q.is_empty() {
            break;
        }
        let s = score(title, &q).max(score(words, &q).saturating_sub(10));
        if s > 0 {
            hits.push(Hit { group: Group::Settings, title: String::from(title), detail: String::from(detail), action: Action::Setting(setting), score: s });
        }
    }
    // Programs that are only files: after everything that goes by a name.
    let mut loose: Vec<Hit> = Vec::new();
    if !q.is_empty() {
        let programs = crate::userland::programs::list();
        for p in &programs {
            let s = score(&p.title, &q);
            if s > 0 {
                hits.push(Hit { group: Group::Apps, title: p.title.clone(), detail: String::from("App"), action: Action::Open(p.path.clone()), score: s });
            }
        }
        let known = |path: &str| programs.iter().any(|p| p.path.eq_ignore_ascii_case(path) || p.program.eq_ignore_ascii_case(path));
        if let Some(index) = INDEX.lock().as_ref() {
            for (name, path, is_dir) in &index.entries {
                let name = crate::gui::shortcuts::shown_name(name, *is_dir);
                let s = score(name, &q);
                if s == 0 {
                    continue;
                }
                let lower = name.to_ascii_lowercase();
                let program = !is_dir && (lower.ends_with(".exe") || lower.ends_with(".com"));
                if !is_dir && known(path) {
                    continue;
                }
                if (program || crate::gui::shortcuts::is_shortcut(path)) && crate::userland::uninstall_line::is_uninstaller(name) {
                    continue;
                }
                if program {
                    let detail = format!("Program: {}", path);
                    loose.push(Hit { group: Group::Apps, title: String::from(name), detail, action: Action::Open(path.clone()), score: s });
                    continue;
                }
                let (group, detail) = (Group::Files, String::from(path.as_str()));
                let title = if *is_dir { format!("{}/", name) } else { String::from(name) };
                hits.push(Hit { group, title, detail, action: Action::Open(path.clone()), score: s });
            }
        }
        // The first word a terminal command: run it there.
        let first = raw.split_whitespace().next().unwrap_or("");
        if crate::task::terminal::COMMANDS.iter().any(|c| c.eq_ignore_ascii_case(first)) {
            hits.push(Hit { group: Group::Commands, title: format!("Run \"{}\"", raw), detail: String::from("In the Terminal"), action: Action::Command(String::from(raw)), score: 50 });
        }
    }
    // By group, then how well, then shorter names first.
    let by_score = |a: &Hit, b: &Hit| b.score.cmp(&a.score).then(a.title.len().cmp(&b.title.len()));
    hits.sort_by(|a, b| a.group.cmp(&b.group).then(by_score(a, b)));
    loose.sort_by(by_score);
    loose.truncate(MAX_LOOSE);
    let named = hits.iter().take_while(|h| h.group == Group::Apps).count();
    hits.splice(named..named, loose);
    // A few files at most, so the other groups show.
    let mut files = 0;
    hits.retain(|h| {
        if h.group == Group::Files {
            files += 1;
            files <= 6
        } else {
            true
        }
    });
    hits.truncate(MAX_HITS);
    hits
}

// -----| doing |-----

fn run(h: Hit) {
    close();
    match h.action {
        Action::App(name) => crate::vsh::shell::open_app(name),
        Action::Open(path) => {
            let name = String::from(path.trim_end_matches('/').rsplit('/').next().unwrap_or(""));
            crate::userland::apps::open_file_absolute(&path, &name);
        }
        Action::Command(line) => crate::userland::apps::open_terminal_with(&line, true),
        Action::Setting(s) => match s {
            Setting::Panel(page) => crate::vsh::shell::open_settings_page(page),
            Setting::Password => crate::userland::apps::open_terminal_with("passwd", true),
            Setting::Volume => crate::gui::flyout::toggle(crate::gui::flyout::Flyout::Volume),
            Setting::Network => crate::gui::flyout::toggle(crate::gui::flyout::Flyout::Network),
            Setting::Notifications => crate::gui::notif_center::toggle(),
            Setting::Lock => crate::gui::desktop::lock_desktop(),
            Setting::SignOut => crate::gui::session_end::request(crate::gui::session_end::Action::SignOut),
            Setting::Mode => crate::userland::apps::toggle_policy_mode(),
            Setting::Logs => crate::userland::log_viewer::open(None),
        },
    }
}

/// A character typed while Search is open.
pub fn on_key(ch: char) {
    let pick = {
        let mut s = STATE.lock();
        match ch {
            '\x1b' => {
                drop(s);
                close();
                return;
            }
            '\n' | '\r' => s.hits.get(s.pick).cloned(),
            '\x08' => {
                s.query.pop();
                s.hits = find(&s.query.clone());
                s.pick = 0;
                None
            }
            c if !c.is_control() => {
                if s.query.chars().count() < 120 {
                    s.query.push(c);
                }
                s.hits = find(&s.query.clone());
                s.pick = 0;
                None
            }
            _ => None,
        }
    };
    if let Some(h) = pick {
        run(h);
    }
}

/// Pasted text: its first line, typed.
pub fn paste(text: &str) {
    for c in text.lines().next().unwrap_or("").chars() {
        on_key(c);
    }
}

/// A key without a character: Up and Down pick.
pub fn on_raw(key: pc_keyboard::KeyCode) {
    use pc_keyboard::KeyCode as K;
    let mut s = STATE.lock();
    let n = s.hits.len();
    if n == 0 {
        return;
    }
    match key {
        K::ArrowDown => s.pick = (s.pick + 1) % n,
        K::ArrowUp => s.pick = (s.pick + n - 1) % n,
        K::Home => s.pick = 0,
        K::End => s.pick = n - 1,
        _ => {}
    }
}

// -----| where things are, and drawing |-----

/// Its panel, and each hit's row (with whether a group heading is above it).
fn layout(hits: &[Hit]) -> (Rect, Vec<(Rect, bool)>) {
    // On the main display.
    let (mx, sw, _) = crate::gui::desktop::main_display();
    let sw = sw as i32;
    let top = crate::gui::desktop::work_area().0 + 70;
    let mut y = top + BOX_H + 12;
    let mut rows = Vec::new();
    let mut last: Option<Group> = None;
    for h in hits {
        let head = last != Some(h.group);
        if head {
            y += HEAD_H;
        }
        rows.push((Rect::new(mx + (sw - W as i32) / 2 + 8, y, W - 16, ROW_H as u32), head));
        y += ROW_H;
        last = Some(h.group);
    }
    let h = (y - top + 10).max(BOX_H + 60);
    (Rect::new(mx + (sw - W as i32) / 2, top, W, h as u32), rows)
}

pub fn contains(x: i32, y: i32) -> bool {
    is_open() && layout(&STATE.lock().hits).0.contains(x, y)
}

/// A press: on a hit, it opens; elsewhere in the panel, nothing; away from
/// it, Search closes (and the press goes on: false).
pub fn pointer_press(x: i32, y: i32) -> bool {
    if !is_open() {
        // A new press: it may open again.
        CLOSED_BY_PRESS.store(0, Ordering::Relaxed);
        return false;
    }
    let hit = {
        let s = STATE.lock();
        let (panel, rows) = layout(&s.hits);
        if !panel.contains(x, y) {
            drop(s);
            close();
            CLOSED_BY_PRESS.store(crate::arch::interrupts::TICKS.load(Ordering::Relaxed), Ordering::Relaxed);
            return false;
        }
        rows.iter().position(|(r, _)| r.contains(x, y)).and_then(|i| s.hits.get(i).cloned())
    };
    if let Some(h) = hit {
        run(h);
    }
    true
}

pub fn paint() {
    if !is_open() {
        return;
    }
    let s = STATE.lock();
    let r = Renderer::new(0);
    let p = ACTIVE_THEME.lock().palette;
    let (panel, rows) = layout(&s.hits);
    r.fill_rect(panel, p.background);
    r.stroke_rect(panel, p.accent);

    // The box.
    let b = Rect::new(panel.x + 10, panel.y + 10, panel.w - 20, BOX_H as u32 - 8);
    r.fill_rect(b, p.surface);
    r.stroke_rect(b, p.border);
    if s.query.is_empty() {
        r.draw_text("Search apps, settings, files and commands", b.x + 10, b.y + 12, p.text_disabled);
        r.fill_rect(Rect::new(b.x + 8, b.y + 7, 1, b.h - 14), p.cursor);
    } else {
        let shown = r.fit_text(&s.query, b.w as i32 - 24);
        r.draw_text(&shown, b.x + 10, b.y + 12, p.text_primary);
        r.fill_rect(Rect::new(b.x + 10 + r.text_width(&shown) + 1, b.y + 7, 1, b.h - 14), p.cursor);
    }

    if s.hits.is_empty() {
        r.draw_text("Nothing found", panel.x + 20, panel.y + BOX_H + 26, p.text_secondary);
        return;
    }
    for (i, (h, (row, head))) in s.hits.iter().zip(rows.iter()).enumerate() {
        if *head {
            r.draw_text(h.group.name(), row.x + 4, row.y - HEAD_H + 6, p.text_secondary);
        }
        if i == s.pick {
            r.fill_rect(*row, p.selection);
        }
        let title_w = r.text_width(&h.title).min(row.w as i32 / 2);
        r.draw_text(&r.fit_text(&h.title, row.w as i32 / 2), row.x + 10, row.y + 11, p.text_primary);
        let dx = row.x + 10 + title_w + 16;
        r.draw_text(&r.fit_text(&h.detail, row.x + row.w as i32 - 10 - dx), dx, row.y + 11, p.text_secondary);
    }
}
