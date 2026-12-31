// -----| VEILOS shell: kernel glue for the VSH element runtime |-----
//
// Connects ui_runtime::Shell (pure, host-tested) to the desktop:
//
//   start(path) / stop() / reload()   SHELL ON | OFF | RELOAD (terminal) or
//                                     `set SHELL = "/SHELL.VSH";` in /config.vsh
//   pump(ms) -> bool                  once per GUI loop: runs queued handlers,
//                                     window events, kernel variables, live
//                                     refresh + layout, then OS actions.
//   pointer_hook(..) -> bool          from poll_input: hover / press. Runs in
//                                     the timer ISR too, so it never allocates,
//                                     never blocks and never runs script.
//   paint_desktop_layer()             before the wallpaper (root bodies)
//   paint_overlay_layer()             after the windows (everything else)
//   host_*                            what vscript.rs's KernelHost calls
//
// LOCK ORDER (never reversed): GLOBAL_ENGINE -> FONTS -> SHELL. The pointer hook only
// try_locks SHELL. OS actions (launch, focus, lock, shutdown) are queued by
// scripts and executed by pump() with no lock held, because opening a window
// re-enters the window manager.

use alloc::collections::BTreeMap;
use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;
use core::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use spin::Mutex;

use crate::gui::ui_runtime::{time_call, DateTime, Eval, Shell, KINDS};
use crate::vsh::vsh_lang::{CallArg, ElementDef, VValue};

pub static SHELL: Mutex<Shell> = Mutex::new(Shell::new());

static ACTIVE: AtomicBool = AtomicBool::new(false);
/// Set by anything that changes what the shell looks like outside pump()
/// (pointer hook, add/destroy from the terminal). pump() reports and clears it.
static DIRTY: AtomicBool = AtomicBool::new(false);
static SOURCE: Mutex<String> = Mutex::new(String::new());
/// A start requested from inside a script (`set SHELL = ...`), done by pump().
static START_REQUEST: Mutex<Option<String>> = Mutex::new(None);
static PENDING: Mutex<Vec<OsAction>> = Mutex::new(Vec::new());

/// Open `path` as a double-click on it does, at the next pump().
pub fn open_soon(path: &str) {
    PENDING.lock().push(OsAction::Open(String::from(path)));
}

/// Open one of `APPS` at the next pump(), or now if no shell is running.
pub fn launch_soon(app: &str) {
    if is_active() {
        PENDING.lock().push(OsAction::Launch(String::from(app)));
    } else {
        open_app(app);
    }
}

/// The Windows key was pressed alone (or Ctrl+Esc): pump() opens or closes
/// the Start menu.
static START_KEY: AtomicBool = AtomicBool::new(false);
/// The keyboard goes to the shell at the next pump (start_key, Settings
/// asked for from outside).
static KB_ENGAGE: AtomicBool = AtomicBool::new(false);
/// The window that had the keyboard at the last pump: when another gets
/// it, the shell gives the keyboard up.
static LAST_FOCUSED: AtomicU64 = AtomicU64::new(0);
/// A text size chosen in Settings (accessibility), and the Settings page to
/// open again once the shell is built at it: done by pump().
static TEXT_SIZE_REQUEST: Mutex<Option<(u32, String)>> = Mutex::new(None);
/// Settings asked for from outside the shell (Search, the desktop's menu),
/// with the page to show ("" for the one shown last): pump() fires
/// `open_settings(page)`, which SHELL.VSH answers by opening its panel.
///
/// It opens as a window (userland::settings_app); `open_settings` is fired,
/// and the shell shows its own panel, only when that can't be made.
static SETTINGS_REQUEST: Mutex<Option<String>> = Mutex::new(None);
/// The shell is being asked for its own panel: settings_window() says no.
static SETTINGS_PANEL: AtomicBool = AtomicBool::new(false);
/// The user's theme or accent changed in the Settings window: pump() fires
/// `look_changed`.
static LOOK_CHANGED: AtomicBool = AtomicBool::new(false);
/// Windows the shell has been told about: (id, title).
static KNOWN_WINDOWS: Mutex<Vec<(u32, String)>> = Mutex::new(Vec::new());
static NOW: Mutex<DateTime> = Mutex::new(DateTime { year: 2000, month: 1, day: 1, hour: 0, minute: 0, second: 0 });
/// Where time() comes from: the CMOS RTC, unless replaced (host tests).
static CLOCK: Mutex<fn() -> DateTime> = Mutex::new(read_rtc);

/// The local time as the shell last read it (each quarter second, from the GUI
/// loop): for code that can't read the clock chip itself, as two CPUs
/// reading it at once would garble it. None before the first reading, or
/// if it's being updated right now.
pub fn wall_clock_cached() -> Option<DateTime> {
    if LAST_RTC_MS.load(Ordering::Relaxed) == u64::MAX {
        return None;
    }
    NOW.try_lock().map(|t| *t)
}

/// The local time now: the clock chip's reading (or `set_clock_source`'s),
/// in the time zone chosen (sys::timezone).
pub fn wall_clock() -> DateTime {
    crate::sys::timezone::local_from_rtc(&rtc_now())
}

/// What the clock chip says, as it says it (UTC or local time:
/// sys::timezone knows which).
pub fn rtc_now() -> DateTime {
    let f = *CLOCK.lock();
    f()
}

pub fn set_clock_source(f: fn() -> DateTime) {
    *CLOCK.lock() = f;
    LAST_RTC_MS.store(u64::MAX, Ordering::Relaxed);
}
static LAST_RTC_MS: AtomicU64 = AtomicU64::new(u64::MAX);

// CPU usage: idle cycles accumulated by the executor's hlt (see executor.rs hook).
static CPU_SAMPLE: Mutex<(u64, u64, u64)> = Mutex::new((0, 0, u64::MAX)); // (tsc, idle, second)
static LAST_VOLUME: AtomicU64 = AtomicU64::new(u64::MAX);
static LAST_NET_SEC: AtomicU64 = AtomicU64::new(u64::MAX);

/// The network's address (and where it came from) and DNS servers, as
/// Settings shows them.
fn net_texts() -> (String, String) {
    let Some(cfg) = crate::net::network::NETWORK_CONFIG.try_lock().map(|c| c.clone()) else {
        return (String::from("..."), String::from("..."));
    };
    let set = crate::net::netconfig::settings();
    let addr = if crate::net::network::is_ready() {
        format!("{}/{} ({})", cfg.ip.address(), cfg.ip.prefix_len(), cfg.source.name())
    } else if matches!(set.mode, crate::net::netconfig::Mode::Dhcp) {
        String::from("asking DHCP...")
    } else {
        String::from("none")
    };
    let dns: Vec<String> = cfg.dns.iter().map(|d| format!("{}", d)).collect();
    let dns = format!("{}{}", if dns.is_empty() { String::from("none") } else { dns.join(", ") },
        crate::net::network::dns_origin(&set));
    (addr, dns)
}

pub const DEFAULT_PATH: &str = "/SHELL.VSH";

#[derive(Clone, Debug)]
enum OsAction {
    Launch(String),
    /// open(path): a file, folder or program, as a double-click opens it.
    Open(String),
    Focus(u32),
    /// A taskbar button: focus the window, or minimize it if it's the
    /// active one already.
    Toggle(u32),
    Lock,
    SignOut,
    /// Power, from shutdown() / restart() (which asked first if they had to)
    /// and sleep().
    Shutdown,
    Restart,
    /// ACPI S3 (sys/sleep.rs); a refusal is shown as a notice.
    Sleep,
    /// A terminal with this line typed in; true: run it (Enter). How
    /// scripts reach the kernel's hidden password prompts.
    Terminal(String, bool),
    /// pin_menu(path): a Start pin's right-click menu, where it was pressed.
    PinMenu(String),
    /// app_menu(name): the same for one of the menu's own apps.
    AppMenu(String),
}

/// Where the last right press the shell took was (pin_menu's menu opens
/// there).
static RIGHT_AT: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);

/// Open a terminal with `line` typed in (run if `run`): request_password_change
/// and user_create_dialog (vsh/accounts_api.rs). Done by pump.
pub fn request_terminal(line: &str, run: bool) {
    PENDING.lock().push(OsAction::Terminal(String::from(line), run));
}

// =====================================================================
// -----| sessions: events, the user's own script |-----
// =====================================================================
//
// Sign-in, sign-out, lock and unlock are queued where they happen (often
// with locks held) and handled by `drain_session_events`, from the GUI loop
// with no lock held, in every phase:
//   login(user)              the user's /home/<user>/user.vsh is loaded first
//   logout(user)             then their script is unloaded, and the system's
//                            shell is started again: nothing a user's script
//                            drew stays for the next person
//   session_locked(user), session_unlocked(user)

#[derive(Clone, Debug)]
pub enum SessionEvent {
    Login(String),
    Logout(String),
    Locked(String),
    Unlocked(String),
}

static SESSION_EVENTS: Mutex<Vec<SessionEvent>> = Mutex::new(Vec::new());
/// The signed-in user's script, while loaded.
static USER_SCRIPT: Mutex<Option<String>> = Mutex::new(None);
/// The shell the system's own scripts chose (not one a user's script asked
/// for): what sign-out goes back to.
static SYSTEM_SHELL: Mutex<String> = Mutex::new(String::new());

/// The file of `user`'s own script.
pub fn user_script_path(user: &str) -> String {
    format!("/home/{}/user.vsh", user)
}

/// /config.vsh just ran: the shell it asked for (`set SHELL`) is the
/// system's, whatever user script is loaded.
pub fn mark_system_shell() {
    if let Some(path) = START_REQUEST.lock().clone() {
        *SYSTEM_SHELL.lock() = path;
    }
}

/// The Windows key alone, or Ctrl+Esc: open the Start menu, or close it.
/// The shell's `on_event start_key` handler does it; a shell with none has
/// MENU_OPEN flipped, the variable SHELL.VSH's menu shows by. With no shell
/// running, the desktop's own panel's Menu: the App Launcher.
pub fn start_key() {
    if is_active() {
        START_KEY.store(true, Ordering::Release);
        // Opened from the keyboard: the keyboard goes into it (pump's
        // layout puts the focus on its first item).
        KB_ENGAGE.store(true, Ordering::Release);
        DIRTY.store(true, Ordering::Release);
    } else {
        open_app("launcher");
    }
}

/// Esc: a showing element with `on_dismiss` (the Start menu) closes. True
/// if one was showing: the key is the shell's then, not the window's.
pub fn escape() -> bool {
    if !is_active() {
        return false;
    }
    let mut sh = SHELL.lock();
    let mut took = sh.dismiss();
    // Nothing to close: the keyboard goes back to the windows.
    if !took && sh.engaged() {
        sh.disengage();
        took = true;
    }
    if took {
        DIRTY.store(true, Ordering::Release);
    }
    took
}

/// A character is about to be typed: with Start open (the element with
/// `type_to_search`) it closes, and the character is Search's. True if so.
/// Start may only have been asked for (`start_key`, which pump() has yet to
/// run) when someone types fast: then it isn't opened at all.
pub fn type_to_search() -> bool {
    if !is_active() {
        return false;
    }
    let mut sh = SHELL.lock();
    let Some(shows) = sh.typing_searches() else { return false };
    let asked = START_KEY.load(Ordering::Acquire);
    if shows == asked {
        return false; // Closed, or about to be.
    }
    if asked {
        START_KEY.store(false, Ordering::Release);
        KB_ENGAGE.store(false, Ordering::Release);
    } else {
        sh.dismiss();
    }
    DIRTY.store(true, Ordering::Release);
    true
}

/// The shell's elements without a mouse (accessibility): while the shell
/// has the keyboard (Start opened, a shell element clicked, Settings
/// opened from Search), Tab / Shift+Tab and the arrows move the focus ring,
/// Home and End go to the first and last, Enter and Space click. `code` is
/// the key's make code (0xE0xx extended). True if the shell took it; other
/// keys go on to the window, as before.
pub fn nav_key(code: u16, shift: bool) -> bool {
    use crate::gui::ui_runtime::Nav;
    if !is_active() {
        return false;
    }
    let k = match code {
        0x0F => if shift { Nav::Prev } else { Nav::Next },
        0xE048 => Nav::Up,
        0xE050 => Nav::Down,
        0xE04B => Nav::Prev,
        0xE04D => Nav::Next,
        0xE047 => Nav::First,
        0xE04F => Nav::Last,
        0x1C | 0xE01C | 0x39 => Nav::Activate,
        _ => return false,
    };
    let Some(mut sh) = SHELL.try_lock() else { return false };
    let took = sh.nav(k);
    if took {
        DIRTY.store(true, Ordering::Release);
    }
    took
}

/// The keyboard is the windows' again: a window was activated (by the
/// shell, Alt+Tab, or a program).
fn keyboard_to_windows() {
    let mut sh = SHELL.lock();
    if sh.engaged() {
        sh.disengage();
        DIRTY.store(true, Ordering::Release);
    }
}

/// Open one of `APPS` as the shell's `launch()` does (keyboard shortcuts:
/// Win+E). GUI task only, with no lock held.
/// Open Settings.
pub fn open_settings() {
    open_settings_page("");
}

/// Open Settings at a page ("personalise", "system", ...;
/// userland::settings_app). Done by pump().
pub fn open_settings_page(page: &str) {
    *SETTINGS_REQUEST.lock() = Some(String::from(page));
}

/// The user's theme or accent changed: the shell puts it in its THEME, which
/// everything else follows.
pub fn look_changed() {
    LOOK_CHANGED.store(true, Ordering::Release);
}

/// Open the Settings asked for. The page, if its window can't be made: the
/// shell's own panel is wanted then.
fn settings_wanted() -> Option<String> {
    let page = SETTINGS_REQUEST.lock().take()?;
    match crate::userland::settings_app::open(&page) {
        Ok(()) => None,
        Err(e) => {
            crate::serial_println!("[SHELL] Settings as the shell's panel: {}", e);
            Some(page)
        }
    }
}

/// Settings changed the text size (gui::personal): the shell is built
/// again at it, and Settings opened again at `page`. From a script's
/// handler (the engine is locked): done by pump().
pub fn text_size_changed(pct: u32, page: &str) {
    *TEXT_SIZE_REQUEST.lock() = Some((pct, String::from(page)));
}

/// Build the shell at text size `pct` (ui_runtime::set_scale) if it isn't
/// already, telling Windows programs (their system fonts follow it), and
/// open Settings at `reopen` afterwards. No lock held.
fn rebuild_at(pct: u32, reopen: Option<String>) {
    if pct == crate::gui::ui_runtime::scale() {
        return;
    }
    crate::gui::ui_runtime::set_scale(pct);
    crate::nt::user::metrics_changed();
    let path = SOURCE.lock().clone();
    if !is_active() || path.is_empty() {
        return;
    }
    // What `start` asks of the desktop (SHELL.VSH opens a File Manager on
    // first boot) was done when the shell first started: building it again
    // at another size doesn't do it again.
    let queued = PENDING.lock().len();
    let result = start(&path);
    PENDING.lock().truncate(queued);
    match result {
        Ok(m) => crate::serial_println!("[SHELL] text size {}%: {}", pct, m),
        Err(e) => crate::serial_println!("[SHELL] text size {}%: {}", pct, e),
    }
    if let Some(page) = reopen {
        *SETTINGS_REQUEST.lock() = Some(page);
    }
}

pub fn open_app(name: &str) {
    run_action(OsAction::Launch(String::from(name)));
}

pub fn queue_session_event(e: SessionEvent) {
    SESSION_EVENTS.lock().push(e);
}

fn fire(name: &str, user: &str) {
    let mut payload = BTreeMap::new();
    payload.insert(String::from("user"), VValue::String(String::from(user)));
    let errs = crate::vsh::vscript::GLOBAL_ENGINE.lock().trigger_event_with(name, None, &payload);
    log_errors(&errs);
}

/// From the GUI loop, every frame, with no lock held.
pub fn drain_session_events() {
    let events = core::mem::take(&mut *SESSION_EVENTS.lock());
    for e in events {
        match e {
            SessionEvent::Login(user) => {
                // Their text size: the shell is built at it.
                rebuild_at(crate::gui::personal::text_size(), None);
                let path = user_script_path(&user);
                // Not in safe mode.
                if let (false, Ok(text)) = (crate::sys::recovery::safe_mode(), read_text(&path)) {
                    let errs = crate::vsh::vscript::GLOBAL_ENGINE.lock().execute_named(&path, &text);
                    log_errors(&errs);
                    *USER_SCRIPT.lock() = Some(path.clone());
                    crate::serial_println!("[SHELL] {}'s script {} loaded", user, path);
                    let errs = crate::vsh::vscript::GLOBAL_ENGINE.lock().trigger_source(&path, "start");
                    log_errors(&errs);
                }
                fire("login", &user);
                // Their Start pins (the shell lists them).
                crate::userland::start_pins::mark_changed();
                crate::userland::programs::mark_changed();
            }
            SessionEvent::Logout(user) => {
                crate::userland::programs::mark_changed();
                fire("logout", &user);
                let had = USER_SCRIPT.lock().take();
                if let Some(path) = had {
                    crate::vsh::vscript::GLOBAL_ENGINE.lock().unload(&path);
                    crate::serial_println!("[SHELL] {} unloaded", path);
                }
                // The system's shell again, rebuilt: nothing the user's
                // script added or changed carries over.
                let system = SYSTEM_SHELL.lock().clone();
                // The sign-in screen's text size (the system's).
                if crate::gui::ui_runtime::scale() != 100 {
                    crate::gui::ui_runtime::set_scale(100);
                    crate::nt::user::metrics_changed();
                }
                if is_active() && !system.is_empty() {
                    match start(&system) {
                        Ok(m) => crate::serial_println!("[SHELL] after sign-out: {}", m),
                        Err(e) => crate::serial_println!("[SHELL] after sign-out: {}", e),
                    }
                }
            }
            SessionEvent::Locked(user) => fire("session_locked", &user),
            SessionEvent::Unlocked(user) => fire("session_unlocked", &user),
        }
    }
}

/// Running what an element does when it's clicked.
static IN_CLICK: AtomicBool = AtomicBool::new(false);

/// May a script answer for the user what they alone may (whether a program
/// goes online, whether a pairing code is the same)? Only when they've clicked
/// something, not as it loads, on an event or as the pointer passes over.
pub fn user_clicked() -> bool {
    IN_CLICK.load(Ordering::Acquire)
}

/// The question about going online the shell was last given (online::VIEWS).
static ONLINE_SEEN: AtomicU64 = AtomicU64::new(0);
/// It has no question of its own, or that failed: gui::online_dialog's shows.
static ONLINE_PLAIN: AtomicBool = AtomicBool::new(false);

/// Does the shell show the question about going online?
pub fn asks_online() -> bool {
    is_active() && !ONLINE_PLAIN.load(Ordering::Acquire)
}

fn show_online(eng: &mut crate::vsh::vscript::VScriptEngine) -> Vec<String> {
    let views = crate::net::online::VIEWS.load(Ordering::Acquire) as u64;
    if ONLINE_SEEN.swap(views, Ordering::AcqRel) == views {
        return Vec::new();
    }
    let mut p = BTreeMap::new();
    let Some(q) = crate::net::online::current() else {
        return eng.trigger_event_with("ask_online_over", None, &p);
    };
    p.insert(String::from("id"), VValue::Integer(q.id as i64));
    p.insert(String::from("more"), VValue::Integer(q.more as i64));
    for (k, v) in [("name", q.name), ("path", q.path), ("place", q.place)] {
        p.insert(String::from(k), VValue::String(v));
    }
    // It says with online_shown() where the answers are; `online_missing`
    // sees whether they are.
    ONLINE_BUTTONS.lock().clear();
    ONLINE_PLAIN.store(false, Ordering::Release);
    eng.trigger_event_with("ask_online", None, &p)
}

/// The elements the user answers the question with, as the script has it.
static ONLINE_BUTTONS: Mutex<Vec<u32>> = Mutex::new(Vec::new());

/// After a layout: is there a question that the shell doesn't show, so that
/// nobody could answer? (Its script has none, or failed before it had made it.)
fn online_missing(sh: &Shell) -> bool {
    if ONLINE_PLAIN.load(Ordering::Acquire) || crate::net::online::current().is_none() {
        return false;
    }
    let buttons = ONLINE_BUTTONS.lock();
    buttons.is_empty() || !buttons.iter().all(|&b| sh.can_click(b))
}

/// The Bluetooth the shell was last given (bt::View), and when it was looked
/// at.
static BLUETOOTH_SEEN: Mutex<Option<crate::drivers::usb::bt::View>> = Mutex::new(None);
static LAST_BLUETOOTH: AtomicU64 = AtomicU64::new(0);
static ASKS_BLUETOOTH: AtomicBool = AtomicBool::new(false);
const BLUETOOTH_MS: u64 = 250;

/// Does the shell ask whether a pairing code is the same on both? (It has
/// `on_event bluetooth_changed`.)
pub fn asks_bluetooth() -> bool {
    is_active() && ASKS_BLUETOOTH.load(Ordering::Acquire)
}

/// Tell the script when anything of Bluetooth changed. (It shows its panel by
/// the variable BT_OPEN.)
fn show_bluetooth(eng: &mut crate::vsh::vscript::VScriptEngine, ms: u64) -> Vec<String> {
    let has = eng.has_event("bluetooth_changed");
    ASKS_BLUETOOTH.store(has, Ordering::Release);
    if !has || ms.wrapping_sub(LAST_BLUETOOTH.load(Ordering::Relaxed)) < BLUETOOTH_MS {
        return Vec::new();
    }
    LAST_BLUETOOTH.store(ms, Ordering::Relaxed);
    if matches!(eng.get_global("BT_OPEN"), Some(VValue::Boolean(true))) {
        crate::drivers::usb::bt::watched();
    }
    let view = crate::drivers::usb::bt::view();
    {
        let mut seen = BLUETOOTH_SEEN.lock();
        if *seen == view {
            return Vec::new();
        }
        *seen = view;
    }
    eng.trigger_event_with("bluetooth_changed", None, &BTreeMap::new())
}

/// App names `launch()` understands.
pub const APPS: &[&str] = &[
    "files", "terminal", "clipboard", "mesh", "launcher", "apps", "editor",
    // The taskbar's Search, volume, network and clock (SHELL.VSH).
    "search", "volume", "network_settings", "battery", "calendar",
    // The notification centre (the clock and the tray's count open it).
    "notifications",
    // Logs (userland::log_viewer).
    "logs",
    // The music player (userland::music_player).
    "music",
    // The Task Manager (userland::task_manager).
    "taskmgr",
    // Install VEILOS on another disk (userland::installer).
    "installer",
    // The tray's keyboard layout (the next one).
    "keyboard",
];

/// Does the running shell script have anything on the screen? None: there
/// is no shell running, or it is busy.
pub fn has_elements() -> Option<bool> {
    if !is_active() {
        return None;
    }
    SHELL.try_lock().map(|s| s.len() > 0)
}

pub fn is_active() -> bool {
    ACTIVE.load(Ordering::Acquire)
}

// =====================================================================
// -----| starting and stopping |-----
// =====================================================================

fn read_text(path: &str) -> Result<String, String> {
    if let Some(text) = crate::sys::recovery::builtin_file(path) {
        return Ok(text);
    }
    // SHELL ON takes any path.
    if !crate::security::access::user_may_quiet(path, crate::security::access::Op::Read) {
        return Err(format!("{}: permission denied", path));
    }
    let bytes = {
        let vfs = &crate::fs::vfs::VFS;
        vfs.read_file(path)
    };
    let bytes = bytes.map_err(|_| format!("cannot read {}", path))?;
    core::str::from_utf8(&bytes).map(|s| s.to_string()).map_err(|_| format!("{} is not valid UTF-8", path))
}

fn log_errors(errs: &[String]) {
    for e in errs {
        crate::serial_println!("[SHELL] {}", e);
    }
    if !errs.is_empty() {
        crate::gui::desktop::notify(
            crate::gui::desktop::NotifCategory::Warning,
            "Shell",
            &format!("{} problem(s) in the shell script, see the serial log", errs.len()),
        );
    }
}

/// Load (or reload) a shell script and run its `start`. Returns a one-line
/// summary for the terminal. Must not be called with GLOBAL_ENGINE held.
pub fn start(path: &str) -> Result<String, String> {
    crate::gfx::render2d_kernel::ensure_fonts();
    let text = read_text(path)?;
    // What the kernel draws itself looks like (a changed /LOOK.VSH).
    crate::gui::look::load();
    // A different file replaces the old shell completely.
    let old = SOURCE.lock().clone();
    {
        let mut eng = crate::vsh::vscript::GLOBAL_ENGINE.lock();
        if !old.is_empty() && old != path {
            eng.unload(&old);
        }
        let load_errs = eng.execute_named(path, &text);
        if load_errs.iter().any(|e| e.starts_with("PARSE ERROR") || e.starts_with("LEX ERROR")) {
            // The engine kept the previous version; keep the current shell too.
            log_errors(&load_errs);
            return Err(format!("{} did not parse: {}", path, load_errs[0]));
        }
        SHELL.lock().clear();
        KNOWN_WINDOWS.lock().clear();
        // (No VIEWS is this: it's given the question again.)
        ONLINE_SEEN.store(u64::MAX, Ordering::Release);
        // (It's told of Bluetooth again.)
        *BLUETOOTH_SEEN.lock() = None;
        let start_errs = eng.trigger_source(path, "start");
        let mut all = load_errs;
        all.extend(start_errs);
        all.extend(SHELL.lock().take_errors());
        log_errors(&all);
    }
    // Safe mode: nothing the script launches as it starts is opened.
    if crate::sys::recovery::safe_mode() {
        PENDING.lock().clear();
    }
    *SOURCE.lock() = String::from(path);
    // The taskbar starts from the volume kept, not the script's own number.
    let vol = crate::drivers::audio::get_volume() as u64;
    crate::vsh::vscript::GLOBAL_ENGINE.lock().set_global("VOLUME_LEVEL", VValue::Integer(vol as i64));
    LAST_VOLUME.store(vol, Ordering::Relaxed);
    ACTIVE.store(true, Ordering::Release);
    DIRTY.store(true, Ordering::Release);
    crate::gui::damage::all();
    // Its THEME is the system's now (app windows follow it).
    crate::vsh::vscript::theme_changed();
    let n = SHELL.lock().len();
    crate::serial_println!("[SHELL] {} running: {} elements", path, n);
    Ok(format!("{} running: {} elements (problems, if any, are on the serial log)", path, n))
}

pub fn reload() -> Result<String, String> {
    let path = SOURCE.lock().clone();
    if path.is_empty() {
        return Err(String::from("no shell is loaded (SHELL ON [path])"));
    }
    start(&path)
}

/// Remove the shell: elements, handlers and its variables. The built-in panel
/// keeps working the whole time.
pub fn stop() {
    ACTIVE.store(false, Ordering::Release);
    let path = core::mem::take(&mut *SOURCE.lock());
    if !path.is_empty() {
        crate::vsh::vscript::GLOBAL_ENGINE.lock().unload(&path);
    }
    SHELL.lock().clear();
    KNOWN_WINDOWS.lock().clear();
    DIRTY.store(true, Ordering::Release);
    crate::gui::damage::all();
    crate::vsh::vscript::theme_changed();
}

/// Called by `set SHELL = "/PATH";` (engine is locked then, so it is deferred).
pub fn request_start(path: &str) {
    *START_REQUEST.lock() = Some(String::from(path));
}

pub fn status() -> String {
    let s = SHELL.lock();
    format!(
        "shell {} ({}), {} elements, {} on top of windows",
        if is_active() { "ON" } else { "OFF" },
        {
            let p = SOURCE.lock().clone();
            if p.is_empty() { String::from("no script") } else { p }
        },
        s.len(),
        s.overlay_order().len()
    )
}

// =====================================================================
// -----| host functions (called by vscript.rs while the engine is locked) |-----
// =====================================================================

pub fn host_add(kind: &str, def: &ElementDef, named: &[CallArg], snapshot: &[(String, Result<VValue, String>)]) -> Result<VValue, String> {
    let r = SHELL.lock().add(kind, def, named, snapshot).map(VValue::Ref);
    DIRTY.store(true, Ordering::Release);
    r
}

pub fn host_prop(id: u32, key: &str) -> Result<VValue, String> {
    SHELL.lock().prop(id, key)
}

pub fn host_is_kind(kind: &str) -> bool {
    KINDS.contains(&kind)
}

pub fn host_call(name: &str, args: &[CallArg]) -> Option<Result<VValue, String>> {
    let one = |what: &str| -> Result<&VValue, String> {
        if args.len() != 1 {
            Err(format!("{}() takes exactly 1 argument", what))
        } else {
            Ok(&args[0].value)
        }
    };
    Some(match name {
        "time" => time_call(args, &NOW.lock()),
        "destroy" => match one("destroy") {
            Ok(VValue::Ref(id)) => {
                let r = SHELL.lock().destroy(*id).map(|_| VValue::None);
                DIRTY.store(true, Ordering::Release);
                r
            }
            Ok(other) => Err(format!("destroy(ref): expected an element_ref, got {}", other.type_name())),
            Err(e) => Err(e),
        },
        "online_shown" => {
            let refs: Vec<u32> = args.iter().filter_map(|a| match a.value { VValue::Ref(id) => Some(id), _ => None }).collect();
            if refs.len() < 2 || refs.len() != args.len() {
                return Some(Err(String::from("online_shown(block, allow): expected the elements the question is answered with")));
            }
            *ONLINE_BUTTONS.lock() = refs;
            Ok(VValue::None)
        }
        "launch" => match one("launch") {
            Ok(VValue::String(app)) => {
                let a = app.to_ascii_lowercase();
                if APPS.contains(&a.as_str()) {
                    PENDING.lock().push(OsAction::Launch(a));
                    Ok(VValue::Boolean(true))
                } else {
                    // Not a script bug: the app just is not installed. Tell the user, return false.
                    crate::gui::desktop::notify(crate::gui::desktop::NotifCategory::Info, "Shell", &format!("No app called '{}' is installed", app));
                    Ok(VValue::Boolean(false))
                }
            }
            Ok(other) => Err(format!("launch(name): expected a string, got {}", other.type_name())),
            Err(e) => Err(e),
        },
        // settings_window(page): open Settings as a window, at a page ("":
        // the last one). False when the shell is asked for its own panel,
        // because a window can't be made.
        "settings_window" => match one(name) {
            Ok(VValue::String(page)) => {
                let window = !SETTINGS_PANEL.load(Ordering::Acquire);
                if window {
                    open_settings_page(page);
                }
                Ok(VValue::Boolean(window))
            }
            Ok(other) => Err(format!("settings_window(page): expected a string, got {}", other.type_name())),
            Err(e) => Err(e),
        },
        // open("/notepad.exe"): open a file, folder or program as a
        // double-click does (the Start menu's programs and pins).
        "open" => match one("open") {
            Ok(VValue::String(path)) if path.starts_with('/') => {
                PENDING.lock().push(OsAction::Open(path.clone()));
                Ok(VValue::None)
            }
            Ok(other) => Err(format!("open(path): expected a path from / (\"/notepad.exe\"), got {}", other.to_display())),
            Err(e) => Err(e),
        },
        // pin_menu("/notepad.exe"): a Start pin's right-click menu (Open,
        // Open in Security/Performance Mode for a program, Unpin), where the
        // right press was.
        "pin_menu" => match one("pin_menu") {
            Ok(VValue::String(path)) if path.starts_with('/') => {
                PENDING.lock().push(OsAction::PinMenu(path.clone()));
                Ok(VValue::None)
            }
            Ok(other) => Err(format!("pin_menu(path): expected a path from /, got {}", other.to_display())),
            Err(e) => Err(e),
        },
        // app_menu("files"): the same for one of launch()'s apps (Open, Add
        // shortcut to desktop); "settings" and "browser" too.
        "app_menu" => match one("app_menu") {
            Ok(VValue::String(app)) => {
                PENDING.lock().push(OsAction::AppMenu(app.clone()));
                Ok(VValue::None)
            }
            Ok(other) => Err(format!("app_menu(app): expected an app's name (\"files\"), got {}", other.to_display())),
            Err(e) => Err(e),
        },
        // pins(): what the user pinned to Start, each { "title": label,
        // "target": path }, in their order (userland::start_pins).
        // Date and time (sys::timezone): the zone, as an object; step
        // through the zones; what the clock chip keeps; set the time (in
        // the terminal: DATE SET).
        "time_zone" => {
            use crate::sys::timezone as tz;
            let z = tz::zone();
            let mut o = BTreeMap::new();
            let short: String = if z.display.chars().count() > 46 {
                z.display.chars().take(45).chain(core::iter::once('.')).collect()
            } else {
                String::from(z.display)
            };
            o.insert(String::from("name"), VValue::String(short));
            o.insert(String::from("key"), VValue::String(String::from(z.key)));
            o.insert(String::from("rtc_local"), VValue::Boolean(tz::rtc_local()));
            o.insert(String::from("auto"), VValue::Boolean(tz::auto()));
            Ok(VValue::Object(o))
        }
        "time_zone_step" => match one(name) {
            Ok(VValue::Integer(d)) => {
                use crate::sys::timezone as tz;
                let n = tz::ZONES.len() as i64;
                let to = (tz::zone_index() as i64 + d).rem_euclid(n) as usize;
                match tz::set_zone(to) {
                    Ok(()) => Ok(VValue::Boolean(true)),
                    Err(e) => {
                        crate::gui::desktop::notify(crate::gui::desktop::NotifCategory::Warning, "Time zone", e);
                        Ok(VValue::Boolean(false))
                    }
                }
            }
            Ok(other) => Err(format!("time_zone_step(n): expected a number, got {}", other.to_display())),
            Err(e) => Err(e),
        },
        // The clock sets itself from the internet (sys::clock_sync).
        "time_auto" => match one(name) {
            Ok(VValue::Boolean(on)) => match crate::sys::timezone::set_auto(*on) {
                Ok(()) => {
                    crate::sys::clock_sync::ask_now();
                    Ok(VValue::Boolean(true))
                }
                Err(e) => {
                    crate::gui::desktop::notify(crate::gui::desktop::NotifCategory::Warning, "Clock", e);
                    Ok(VValue::Boolean(false))
                }
            },
            Ok(other) => Err(format!("time_auto(on): expected true or false, got {}", other.to_display())),
            Err(e) => Err(e),
        },
        "time_rtc_local" => match one(name) {
            Ok(VValue::Boolean(local)) => match crate::sys::timezone::set_rtc_local(*local) {
                Ok(()) => Ok(VValue::Boolean(true)),
                Err(e) => {
                    crate::gui::desktop::notify(crate::gui::desktop::NotifCategory::Warning, "Clock", e);
                    Ok(VValue::Boolean(false))
                }
            },
            Ok(other) => Err(format!("time_rtc_local(local): expected true or false, got {}", other.to_display())),
            Err(e) => Err(e),
        },
        // Keyboard layouts (sys::keyboard_layout): this user's list (the first
        // in use at sign-in), the one in use, and the sign-in screen's.
        "keyboard" => {
            use crate::sys::keyboard_layout as kl;
            let list = kl::list();
            let mut o = BTreeMap::new();
            o.insert(String::from("name"), VValue::String(String::from(kl::info().name)));
            o.insert(String::from("first"), VValue::String(String::from(nt_abi::kbd::LAYOUTS[list[0]].name)));
            let others: Vec<usize> = list[1..].to_vec();
            o.insert(String::from("others"), VValue::String(if others.is_empty() {
                String::from("none")
            } else {
                kl::list_text(&others)
            }));
            o.insert(String::from("count"), VValue::Integer(list.len() as i64));
            let signin = kl::signin_layouts();
            o.insert(String::from("signin"), VValue::String(kl::list_text(&signin)));
            o.insert(String::from("signin_first"), VValue::String(String::from(nt_abi::kbd::LAYOUTS[signin[0]].name)));
            o.insert(String::from("signin_count"), VValue::Integer(signin.len() as i64));
            Ok(VValue::Object(o))
        }
        // keyboard_step(slot, delta): the layout in the list's `slot` (0 the
        // first) to the next or previous one not already in it; past the
        // last, a slot after the first is taken out ("none").
        "keyboard_step" => match args {
            [CallArg { value: VValue::Integer(slot), .. }, CallArg { value: VValue::Integer(d), .. }] => {
                use crate::sys::keyboard_layout as kl;
                let n = nt_abi::kbd::LAYOUTS.len() as i64;
                let mut list = kl::list();
                let slot = (*slot).clamp(0, list.len().min(nt_abi::kbd::MAX_LIST - 1) as i64) as usize;
                // The choices: the layouts not elsewhere in the list, and
                // for a slot after the first, none (`n`).
                let now = list.get(slot).map_or(n, |&i| i as i64);
                let mut to = now;
                let pick = loop {
                    to = (to + d.signum()).rem_euclid(n + 1);
                    if to == now {
                        break None;
                    }
                    if to == n {
                        if slot > 0 {
                            break Some(None);
                        }
                        continue;
                    }
                    if !list.iter().enumerate().any(|(j, &i)| j != slot && i as i64 == to) {
                        break Some(Some(to as usize));
                    }
                };
                match pick {
                    Some(Some(i)) if slot < list.len() => list[slot] = i,
                    Some(Some(i)) => list.push(i),
                    Some(None) if slot < list.len() => { list.remove(slot); }
                    _ => return Some(Ok(VValue::Boolean(false))),
                }
                match kl::set_list(&list) {
                    Ok(()) => Ok(VValue::Boolean(true)),
                    Err(e) => {
                        crate::gui::desktop::notify(crate::gui::desktop::NotifCategory::Warning, "Keyboard", e);
                        Ok(VValue::Boolean(false))
                    }
                }
            }
            _ => Err(String::from("keyboard_step(slot, delta): expected two numbers")),
        },
        // An administrator's layouts for the sign-in screen too.
        "keyboard_signin" => match crate::sys::keyboard_layout::copy_to_signin() {
            Ok(()) => Ok(VValue::Boolean(true)),
            Err(e) => {
                crate::gui::desktop::notify(crate::gui::desktop::NotifCategory::Warning, "Keyboard", e);
                Ok(VValue::Boolean(false))
            }
        },
        // The network (net::netconfig): how it's set up and what's in force;
        // DHCP; an address or DNS servers to give (in the terminal: NET SET
        // STATIC, NET DNS, prefilled).
        "net_status" => {
            let (address, dns) = net_texts();
            let mut o = BTreeMap::new();
            o.insert(String::from("dhcp"), VValue::Boolean(matches!(crate::net::netconfig::settings().mode, crate::net::netconfig::Mode::Dhcp)));
            o.insert(String::from("address"), VValue::String(address));
            o.insert(String::from("dns"), VValue::String(dns));
            Ok(VValue::Object(o))
        }
        "net_use_dhcp" => {
            let mut s = crate::net::netconfig::settings();
            s.mode = crate::net::netconfig::Mode::Dhcp;
            s.dns.clear();
            match crate::net::netconfig::set(s) {
                Ok(()) => Ok(VValue::Boolean(true)),
                Err(e) => {
                    crate::gui::desktop::notify(crate::gui::desktop::NotifCategory::Warning, "Network", e);
                    Ok(VValue::Boolean(false))
                }
            }
        }
        "net_dialog" => match one(name) {
            Ok(VValue::String(kind)) => {
                request_terminal(if kind == "dns" { "net dns " } else { "net set static " }, false);
                Ok(VValue::None)
            }
            Ok(other) => Err(format!("net_dialog(kind): expected \"address\" or \"dns\", got {}", other.to_display())),
            Err(e) => Err(e),
        },
        "time_set_dialog" => {
            request_terminal("date set ", false);
            Ok(VValue::None)
        }
        "pins" => {
            if !args.is_empty() {
                return Some(Err(String::from("pins() takes no arguments")));
            }
            let list = crate::userland::start_pins::pinned().into_iter().map(|p| {
                let mut o = BTreeMap::new();
                o.insert(String::from("title"), VValue::String(crate::userland::start_pins::label_of(&p)));
                // "folder", "program" or "file"; and where its picture
                // is, if it has one of its own ("": it doesn't).
                let (kind, picture) = crate::gui::shortcuts::pin_look(&p);
                o.insert(String::from("kind"), VValue::String(String::from(kind)));
                o.insert(String::from("picture"), VValue::String(if picture { p.clone() } else { String::new() }));
                o.insert(String::from("target"), VValue::String(p));
                VValue::Object(o)
            }).collect();
            Ok(VValue::Array(list))
        }
        // programs(): what the user installed, each { "title", "target",
        // "kind", "picture" } as pins() has them, by name
        // (userland::programs).
        "programs" => {
            if !args.is_empty() {
                return Some(Err(String::from("programs() takes no arguments")));
            }
            Ok(VValue::Array(crate::userland::programs::list().into_iter().map(|p| {
                let (kind, picture) = crate::gui::shortcuts::pin_look(&p.path);
                let mut o = BTreeMap::new();
                o.insert(String::from("title"), VValue::String(p.title));
                o.insert(String::from("kind"), VValue::String(String::from(kind)));
                o.insert(String::from("picture"), VValue::String(if picture { p.path.clone() } else { String::new() }));
                o.insert(String::from("target"), VValue::String(p.path));
                VValue::Object(o)
            }).collect()))
        }
        "focus_window" | "toggle_window" => match one(name) {
            Ok(VValue::Integer(id)) if *id >= 0 && *id <= u32::MAX as i64 => {
                let id = *id as u32;
                PENDING.lock().push(if name == "focus_window" { OsAction::Focus(id) } else { OsAction::Toggle(id) });
                Ok(VValue::None)
            }
            Ok(other) => Err(format!("{}(id): expected a window id, got {}", name, other.to_display())),
            Err(e) => Err(e),
        },
        // As the App Launcher's Sign out, once the script has asked.
        "sign_out" => {
            PENDING.lock().push(OsAction::SignOut);
            Ok(VValue::None)
        }
        "lock_session" => {
            PENDING.lock().push(OsAction::Lock);
            Ok(VValue::None)
        }
        // Power needs system.power (the guest has none).
        // shutdown() / restart() ask first (a second call within 5 s goes
        // ahead), as a menu click should; shutdown("now") doesn't ask, and
        // sleep() never does (nothing is lost: the power button wakes it).
        // True if it goes ahead (the menu closes then), false if it only
        // asked or the account may not.
        "shutdown" | "restart" | "sleep" => {
            let ask = match args.first().map(|a| &a.value) {
                None => name != "sleep",
                Some(VValue::String(s)) if s.eq_ignore_ascii_case("now") => false,
                // restart("safe"): in safe mode. Asks twice, as a restart does.
                Some(VValue::String(s)) if name == "restart" && s.eq_ignore_ascii_case("safe") => true,
                Some(other) => return Some(Err(format!("{}(): expected no argument, \"now\" or (restart) \"safe\", got {}", name, other.to_display()))),
            };
            let me = crate::security::users::SESSION.lock().username.clone();
            let may = me.is_empty() || crate::security::users::USER_DB.lock()
                .capability_set_for(&me).has(crate::security::capability::Capability::SystemPower);
            if !may {
                crate::gui::desktop::notify(crate::gui::desktop::NotifCategory::Warning, "Power", "This account can't restart, shut down or sleep");
                return Some(Ok(VValue::Boolean(false)));
            }
            let go = !ask
                || if name == "shutdown" {
                    crate::gui::desktop::confirm_twice("Shut down", "Choose Shut down again to turn off")
                } else {
                    crate::gui::desktop::confirm_twice("Restart", "Choose Restart again to restart")
                };
            if go {
                let safe = matches!(args.first().map(|a| &a.value), Some(VValue::String(s)) if s.eq_ignore_ascii_case("safe"));
                crate::sys::recovery::safe_next(safe);
                PENDING.lock().push(match name {
                    "shutdown" => OsAction::Shutdown,
                    "sleep" => OsAction::Sleep,
                    _ => OsAction::Restart,
                });
            }
            Ok(VValue::Boolean(go))
        }
        _ => return None,
    })
}

// =====================================================================
// -----| real-time clock (CMOS) |-----
// =====================================================================

/// The chip answers for the register last named on port 0x70, whoever named
/// it: one CPU at a time, or a reading goes wrong, and a writing goes to the
/// wrong register. (Going to sleep, sys/sleep.rs uses it alone.)
static CMOS: Mutex<()> = Mutex::new(());

fn cmos(reg: u8) -> u8 {
    use x86_64::instructions::port::Port;
    let mut addr: Port<u8> = Port::new(0x70);
    let mut data: Port<u8> = Port::new(0x71);
    // SAFETY: standard CMOS index/data ports; reads only. Bit 7 (NMI disable) is left clear.
    unsafe {
        addr.write(reg & 0x7F);
        data.read()
    }
}

pub(crate) fn read_rtc() -> DateTime {
    x86_64::instructions::interrupts::without_interrupts(|| {
        // The crash screen dates itself too, and may have stopped the CPU that
        // holds this: it isn't waited for past the longest it is held.
        let mut _alone = CMOS.try_lock();
        let end = crate::arch::time::Deadline::after_us(50_000);
        while _alone.is_none() && !end.expired() {
            core::hint::spin_loop();
            _alone = CMOS.try_lock();
        }
        let raw = || {
            let mut guard = 0;
            while cmos(0x0A) & 0x80 != 0 && guard < 100_000 {
                guard += 1; // update in progress (lasts < 2 ms)
            }
            [cmos(0x00), cmos(0x02), cmos(0x04), cmos(0x07), cmos(0x08), cmos(0x09)]
        };
        // Read until two consecutive reads agree (avoids a torn read mid-update).
        let mut a = raw();
        for _ in 0..5 {
            let b = raw();
            if a == b {
                break;
            }
            a = b;
        }
        let reg_b = cmos(0x0B);
        let bcd = reg_b & 0x04 == 0;
        let h24 = reg_b & 0x02 != 0;
        let conv = |v: u8| if bcd { (v & 0x0F) + (v >> 4) * 10 } else { v };
        let pm = a[2] & 0x80 != 0;
        let mut hour = conv(a[2] & 0x7F);
        if !h24 {
            hour %= 12;
            if pm {
                hour += 12;
            }
        }
        DateTime {
            year: 2000 + conv(a[5]) as u16,
            month: conv(a[4]).clamp(1, 12),
            day: conv(a[3]).clamp(1, 31),
            hour: hour.min(23),
            minute: conv(a[1]).min(59),
            second: conv(a[0]).min(59),
        }
    })
}

fn cmos_write(reg: u8, v: u8) {
    use x86_64::instructions::port::Port;
    let mut addr: Port<u8> = Port::new(0x70);
    let mut data: Port<u8> = Port::new(0x71);
    // SAFETY: standard CMOS index/data ports; NMI disable bit left clear.
    unsafe {
        addr.write(reg & 0x7F);
        data.write(v);
    }
}

/// Set the clock chip to `t` (in what it keeps: sys::timezone::set_clock
/// works that out), in its own format (BCD or binary, 12 or 24 hours),
/// with its updates held off while it's written. Years 2000-2099.
pub fn write_rtc(t: &DateTime) {
    x86_64::instructions::interrupts::without_interrupts(|| {
        let _alone = CMOS.lock();
        let reg_b = cmos(0x0B);
        let bcd = reg_b & 0x04 == 0;
        let h24 = reg_b & 0x02 != 0;
        let enc = |v: u8| if bcd { (v / 10) << 4 | (v % 10) } else { v };
        let hour = if h24 {
            enc(t.hour)
        } else {
            let h12 = match t.hour % 12 { 0 => 12, h => h };
            enc(h12) | if t.hour >= 12 { 0x80 } else { 0 }
        };
        // SET: the chip stops updating while it's written.
        cmos_write(0x0B, reg_b | 0x80);
        cmos_write(0x00, enc(t.second));
        cmos_write(0x02, enc(t.minute));
        cmos_write(0x04, hour);
        cmos_write(0x07, enc(t.day));
        cmos_write(0x08, enc(t.month));
        cmos_write(0x09, enc((t.year % 100) as u8));
        cmos_write(0x0B, reg_b & !0x80);
    });
    // The next reading is fresh.
    LAST_RTC_MS.store(u64::MAX, Ordering::Relaxed);
}

// =====================================================================
// -----| CPU usage |-----
// =====================================================================

/// How busy the whole PC was over the last second, in percent, as the Task
/// Manager has it. None until another second has passed.
fn cpu_usage(sec: u64) -> Option<f64> {
    let mut s = CPU_SAMPLE.lock();
    if s.2 == sec {
        return None;
    }
    let now = (crate::arch::time::rdtsc(), crate::sched::kthread::idle_time());
    let prev = core::mem::replace(&mut *s, (now.0, now.1, sec));
    if prev.2 == u64::MAX {
        return None;
    }
    Some(crate::sched::kthread::busy_permille((prev.0, prev.1), now) as f64 / 10.0)
}

// =====================================================================
// -----| per-frame pump |-----
// =====================================================================

/// Run once per GUI loop iteration from gui_refresh_task (task context, never
/// the ISR). Returns true when the screen needs repainting.
/// True if anything on the screen may have changed. What only changed the
/// shell's own elements is told to gui::damage, element by element.
pub fn pump(ms: u64) -> bool {
    let size_request = TEXT_SIZE_REQUEST.lock().take();
    if let Some((pct, page)) = size_request {
        rebuild_at(pct, Some(page));
    } else if is_active() && SESSION_EVENTS.lock().is_empty() {
        // The main display changed to one that holds less (or more of the
        // size chosen): the shell is built again at what it holds.
        let want = crate::gui::personal::text_size();
        if want != crate::gui::ui_runtime::scale() {
            rebuild_at(want, None);
        }
    }
    if let Some(path) = START_REQUEST.lock().take() {
        // Asked for with no user script loaded (the terminal's SHELL ON, a
        // system script): the shell sign-out returns to.
        if USER_SCRIPT.lock().is_none() && SYSTEM_SHELL.lock().is_empty() {
            *SYSTEM_SHELL.lock() = path.clone();
        }
        match start(&path) {
            Ok(m) => crate::serial_println!("[SHELL] {}", m),
            Err(e) => crate::serial_println!("[SHELL] could not start: {}", e),
        }
    }
    let settings_panel = settings_wanted();
    if !is_active() {
        // What the Settings window asked for (a terminal, a restart).
        let asked = core::mem::take(&mut *PENDING.lock());
        for a in asked {
            run_action(a);
        }
        return DIRTY.swap(false, Ordering::AcqRel);
    }
    wifi_hint();

    // Clock: the RTC is read at most 4 times a second; time() is stable within a frame.
    if LAST_RTC_MS.load(Ordering::Relaxed) == u64::MAX || ms.wrapping_sub(LAST_RTC_MS.load(Ordering::Relaxed)) >= 250 {
        *NOW.lock() = wall_clock();
        LAST_RTC_MS.store(ms, Ordering::Relaxed);
    }
    let now = *NOW.lock();
    let now_sec = now.hour as u64 * 3600 + now.minute as u64 * 60 + now.second as u64;

    // Window list diff (the window manager is not modified).
    let mut opened: Vec<(u32, String, &'static str, String)> = Vec::new();
    let mut closed: Vec<u32> = Vec::new();
    let mut retitled: Vec<(u32, String)> = Vec::new();
    let mut focused: i64 = 0;
    let mut focus_read = false;
    // (The window manager is busy: as it was.)
    let mut full_screen = FULL_SCREEN.load(Ordering::Relaxed);
    if let Some(wm) = crate::gui::desktop::DESKTOP_WM.try_lock() {
        focused = wm.focused_id.map(|f| f as i64).unwrap_or(0);
        focus_read = true;
        full_screen = wm.full_screen().is_some();
        let mut known = KNOWN_WINDOWS.lock();
        for w in wm.windows.iter().filter(|w| !w.frameless && w.taskbar) {
            // A program in another mode than the system's says so on its
            // button (native/mode.rs): the button changes when it switches.
            let title = match crate::security::policy::held(w.owner_pid) {
                Some(m) if !w.title.is_empty() && m != crate::security::policy::system() =>
                    format!("{} ({})", w.title, crate::security::policy::mode_name(m)),
                _ => w.title.clone(),
            };
            match known.iter_mut().find(|(id, _)| *id == w.id) {
                // Announced once it has a title (a Windows program names
                // its window after creating it).
                None if !title.is_empty() => {
                    // (Not just now, if the program's list of modules is busy.)
                    if let Some(program) = program_of(w.owner_pid) {
                        opened.push((w.id, title, w.app, program));
                    }
                }
                Some((_, t)) if *t != title => {
                    *t = title.clone();
                    retitled.push((w.id, title));
                }
                _ => {}
            }
        }
        for (id, _) in known.iter() {
            if !wm.windows.iter().any(|w| w.id == *id && !w.frameless && w.taskbar) {
                closed.push(*id);
            }
        }
        known.retain(|(id, _)| !closed.contains(id));
        for o in &opened {
            known.push((o.0, o.1.clone()));
        }
    }

    // Another window got the keyboard (Alt+Tab, a program, a click):
    // the shell's focus ring goes.
    if focus_read && LAST_FOCUSED.swap(focused as u64, Ordering::Relaxed) != focused as u64 {
        keyboard_to_windows();
    }
    if KB_ENGAGE.swap(false, Ordering::AcqRel) {
        SHELL.lock().engage();
    }
    let programs = crate::userland::programs::refresh();
    let handlers = SHELL.lock().take_handlers();
    let mut errs: Vec<String> = Vec::new();
    let mut changed;
    let bars;
    let wanted;
    {
        let mut eng = crate::vsh::vscript::GLOBAL_ENGINE.lock();
        // 1. Element handlers queued by the pointer hook.
        for (h, me, clicked) in handlers {
            IN_CLICK.store(clicked, Ordering::Release);
            if let Err(e) = eng.run_handler(&h, alloc::vec![me]) {
                errs.push(format!("handler: {}", e));
            }
        }
        IN_CLICK.store(false, Ordering::Release);
        // A program that wants to go online (net::online): the shell asks.
        errs.extend(show_online(&mut eng));
        errs.extend(show_bluetooth(&mut eng, ms));
        // Pinned to Start, or unpinned, or someone else signed in: the
        // shell rebuilds its list.
        if crate::userland::start_pins::take_changed() {
            errs.extend(eng.trigger_event_with("pins_changed", None, &BTreeMap::new()));
        }
        // A program was installed or removed.
        if programs {
            errs.extend(eng.trigger_event_with("programs_changed", None, &BTreeMap::new()));
        }
        // The theme or accent chosen in Settings.
        if LOOK_CHANGED.swap(false, Ordering::AcqRel) {
            if eng.has_event("look_changed") {
                errs.extend(eng.trigger_event_with("look_changed", None, &BTreeMap::new()));
            } else if let Some(Ok(theme)) = crate::gui::personal::theme_for_user() {
                errs.extend(crate::vsh::vscript::apply_theme_object(&theme).err());
                crate::vsh::vscript::theme_changed();
            }
        }
        // Settings, when it can't be a window.
        if let Some(page) = settings_panel {
            if eng.has_event("open_settings") {
                let mut p = BTreeMap::new();
                p.insert(String::from("page"), VValue::String(page));
                SETTINGS_PANEL.store(true, Ordering::Release);
                errs.extend(eng.trigger_event_with("open_settings", None, &p));
                SETTINGS_PANEL.store(false, Ordering::Release);
                // As a window that opens gets the keyboard.
                KB_ENGAGE.store(true, Ordering::Release);
            } else {
                crate::gui::desktop::notify(crate::gui::desktop::NotifCategory::Info, "Settings",
                    "Its window can't be made, and this shell has no panel for it (no open_settings event)");
            }
        }
        // The Windows key: the Start menu.
        if START_KEY.swap(false, Ordering::AcqRel) {
            if eng.has_event("start_key") {
                errs.extend(eng.trigger_event_with("start_key", None, &BTreeMap::new()));
            } else if let Some(VValue::Boolean(open)) = eng.get_global("MENU_OPEN") {
                let open = *open;
                eng.set_global("MENU_OPEN", VValue::Boolean(!open));
            }
        }
        // 2. Window events.
        let src = SOURCE.lock().clone();
        for (id, title, app, program) in &opened {
            let mut p = BTreeMap::new();
            // Which of VEILOS's own apps it's of ("files"), or its program's
            // path: what its icon is found by.
            p.insert(String::from("app"), VValue::String(String::from(*app)));
            p.insert(String::from("program"), VValue::String(program.clone()));
            p.insert(String::from("id"), VValue::Integer(*id as i64));
            p.insert(String::from("title"), VValue::String(title.clone()));
            errs.extend(eng.trigger_event_with("window_opened", None, &p));
        }
        for id in &closed {
            let mut p = BTreeMap::new();
            p.insert(String::from("id"), VValue::Integer(*id as i64));
            errs.extend(eng.trigger_event_with("window_closed", None, &p));
        }
        for (id, title) in &retitled {
            let mut p = BTreeMap::new();
            p.insert(String::from("id"), VValue::Integer(*id as i64));
            p.insert(String::from("title"), VValue::String(title.clone()));
            errs.extend(eng.trigger_event_with("window_title_changed", None, &p));
        }
        let _ = src;
        // 3. Kernel-owned variables (a write only happens when the value changes).
        if let Some(cpu) = cpu_usage(now_sec) {
            eng.set_global("CPU_USAGE", VValue::Float(cpu));
            // The package temperature beside it, when the CPU has a sensor.
            let temp = crate::arch::cpupower::package_temp().map(|t| alloc::format!(" {}\u{b0}C", t)).unwrap_or_default();
            eng.set_global("CPU_TEMP", VValue::String(temp));
        }
        // Of the PC's memory, as the Task Manager has it.
        let size = crate::mm::memory::total_frame_count();
        if size > 0 {
            let used = size.saturating_sub(crate::mm::memory::available_frame_count());
            let pct = (used as u64 * 1000 / size as u64) as f64 / 10.0;
            eng.set_global("MEM_USAGE", VValue::Float(pct));
        }
        eng.set_global("NETWORK_UP", VValue::Boolean(crate::net::network::is_ready()));
        // Notifications not yet seen in the notification centre (the tray's
        // count).
        let unread = crate::gui::desktop::NOTIF_SYS.lock().unread;
        eng.set_global("NOTIFY_COUNT", VValue::Integer(unread as i64));
        eng.set_global("VOLUME_MUTED", VValue::Boolean(crate::drivers::audio::muted()));
        // The displays and a change's countdown (Settings' Display page).
        crate::vsh::system_api::display_globals(&mut eng, ms);
        // The magnifier (Settings shows it; Win+Plus/Minus/Esc change it).
        eng.set_global("MAGNIFIER", VValue::String(crate::gui::magnifier::describe()));
        // The width the taskbar has, as the shell's sizes are written (they
        // are for text at 100%).
        let width = crate::gui::desktop::main_display().1 as i64;
        eng.set_global("SCREEN_WIDTH", VValue::Integer(width * 100 / crate::gui::ui_runtime::scale().max(1) as i64));
        // The keyboard layout in use, for the tray (shown with more than one).
        eng.set_global("KBD_SHORT", VValue::String(String::from(crate::sys::keyboard_layout::info().short)));
        eng.set_global("KBD_COUNT", VValue::Integer(crate::sys::keyboard_layout::list().len() as i64));
        // The network as it is (Settings' labels read these, so they follow
        // DHCP and changes), once a second.
        if now_sec != LAST_NET_SEC.swap(now_sec, Ordering::Relaxed) {
            let (addr, dns) = net_texts();
            // The battery beside it (acpi.rs), once a second too.
            let power = crate::sys::acpi::status();
            eng.set_global("BATTERY_PRESENT", VValue::Boolean(power.battery.is_some()));
            if let Some(b) = &power.battery {
                eng.set_global("BATTERY_LEVEL", VValue::Integer(b.percent as i64));
                eng.set_global("BATTERY_CHARGING", VValue::Boolean(b.charging));
            }
            eng.set_global("NET_ADDRESS", VValue::String(addr));
            eng.set_global("NET_DNS", VValue::String(dns));
            // How it's connected, and whether it could be by Wi-Fi.
            let nets = crate::net::network::local_nets();
            let bars = crate::drivers::net::wifi::bars();
            // The made-up card (tools/wifi_test) carries no traffic: a wired
            // one does.
            let wired = nets.first().is_some_and(|n| n.wired) && !(cfg!(feature = "wifi-test") && bars > 0);
            eng.set_global("NET_WIRED", VValue::Boolean(wired));
            eng.set_global("WIFI_SIGNAL", VValue::Integer(bars as i64));
            eng.set_global("WIFI_PRESENT", VValue::Boolean(crate::drivers::net::wifi::present()));
        }
        // Security or Performance Mode, for the tray (kept as it was if the
        // policy is being changed right now).
        if let Some(policy) = crate::security::policy::POLICY.try_lock() {
            let perf = policy.get_mode() == crate::security::policy::PolicyMode::Performance;
            drop(policy);
            eng.set_global("PERFORMANCE_MODE", VValue::Boolean(perf));
        }
        eng.set_global("FOCUSED_WINDOW", VValue::Integer(focused));
        // Script -> kernel: volume.
        // Kernel -> script: a change made elsewhere (the launcher's volume
        // slider) shows on the taskbar instead of leaving it stale.
        if let Some(VValue::Integer(v)) = eng.get_global("VOLUME_LEVEL") {
            let v = (*v).clamp(0, 100) as u64;
            if LAST_VOLUME.swap(v, Ordering::Relaxed) != v {
                crate::drivers::audio::set_volume(v as u8);
            } else {
                let actual = crate::drivers::audio::get_volume() as u64;
                if actual != v {
                    LAST_VOLUME.store(actual, Ordering::Relaxed);
                    eng.set_global("VOLUME_LEVEL", VValue::Integer(actual as i64));
                }
            }
        }
        // 4. Live refresh + layout.
        let fonts_guard = crate::gfx::render2d_kernel::FONTS.lock();
        let fonts = if fonts_guard.is_empty() { None } else { Some(&*fonts_guard) };
        let mut sh = SHELL.lock();
        changed = sh.needs_refresh(eng.generation, now_sec) && {
            let scopes = sh.scopes();
            sh.refresh(&mut Eval::new(&mut **eng, scopes, now), now_sec)
        };
        // The taskbar gives way to a film that fills the screen, unless the
        // user is doing something with it: Start, or one of its panels.
        sh.full_screen = full_screen && !sh.menu_open() && !crate::gui::flyout::is_open() && !crate::gui::notif_center::is_open();
        // On the main display: the taskbar, Start and the panels go there.
        let (mx, mw, mh) = crate::gui::desktop::main_display();
        changed |= sh.layout((mx, 0, mw as i32, mh as i32), fonts);
        changed |= core::mem::replace(&mut sh.state_changed, false);
        errs.extend(sh.take_errors());
        bars = (!sh.full_screen).then(|| sh.reserved());
        wanted = sh.pictures_wanted();
        let missing = online_missing(&sh);
        drop(sh);
        if missing {
            crate::serial_println!("[SHELL] it doesn't show the question about going online: the plain one does");
            ONLINE_PLAIN.store(true, Ordering::Release);
            errs.extend(eng.trigger_event_with("ask_online_over", None, &BTreeMap::new()));
        }
    }
    FULL_SCREEN.store(full_screen, Ordering::Relaxed);
    // (While the bars give way, the other windows stay where they are.)
    if let Some(bars) = bars {
        keep_off(bars);
    }
    changed |= find_pictures(wanted, ms);
    if !errs.is_empty() {
        log_errors(&errs);
    }

    // 5. OS actions, with no lock held.
    let actions: Vec<OsAction> = core::mem::take(&mut *PENDING.lock());
    // Opening or showing a window gives it the keyboard (not the tray's
    // flyouts, Search or the notification centre, which have their own).
    let to_window = actions.iter().any(|a| match a {
        OsAction::Launch(app) => !matches!(app.as_str(),
            "volume" | "network_settings" | "battery" | "keyboard" | "search" | "calendar" | "notifications"),
        OsAction::Open(_) | OsAction::Focus(_) | OsAction::Toggle(_) | OsAction::Terminal(..)
            | OsAction::Lock | OsAction::SignOut => true,
        OsAction::Shutdown | OsAction::Restart | OsAction::Sleep | OsAction::PinMenu(_) | OsAction::AppMenu(_) => false,
    });
    if to_window {
        keyboard_to_windows();
    }
    let acted = !actions.is_empty();
    for a in actions {
        run_action(a);
    }
    if changed | DIRTY.swap(false, Ordering::AcqRel) {
        let ver = crate::gfx::render2d_kernel::FONTS_GEN.load(Ordering::Relaxed);
        for r in SHELL.lock().take_damage(ver) {
            crate::gui::damage::rect(r);
        }
    }
    acted
}

/// The path of the program process `pid` runs; empty if it has none (the
/// kernel's own windows). None: it can't be told just now.
fn program_of(pid: u32) -> Option<String> {
    if pid == 0 {
        return Some(String::new());
    }
    let process = crate::sched::process::PROCESSOR.try_lock()?.find(pid);
    let Some(process) = process else { return Some(String::new()) };
    let linker = process.linker.try_lock()?;
    Some(linker.as_ref().and_then(|l| l.exe_path()).unwrap_or_default())
}

// -----| what the shell's bars take of the screen |-----

/// The rows at the main display's top and bottom the shell's bars take:
/// what its script says (`reserve`), as they are laid out.
static BARS: AtomicU64 = AtomicU64::new(u64::MAX);

/// Whether a window filled the main display at the last `pump`.
static FULL_SCREEN: AtomicBool = AtomicBool::new(false);

pub fn bars() -> (i32, i32) {
    match BARS.load(Ordering::Relaxed) {
        // Not said: a bar of 32 rows at the bottom, as SHELL.VSH had when
        // there was no way to say.
        u64::MAX => (0, (32 * crate::gui::ui_runtime::scale() / 100) as i32),
        v => ((v >> 32) as i32, v as u32 as i32),
    }
}

/// The bars as laid out: when they changed, windows keep off them.
fn keep_off(now: Option<(i32, i32)>) {
    let v = now.map_or(u64::MAX, |(t, b)| (t as u64) << 32 | b as u64);
    let was = bars();
    BARS.store(v, Ordering::Relaxed);
    if bars() != was {
        crate::gui::desktop::displays_changed();
        crate::gui::damage::all();
    }
}

// -----| the pictures its elements show (`picture`) |-----

/// Asked for and not made yet: the file, how big, its size and time, and
/// until when to wait for it.
static MAKING: Mutex<Vec<(String, i32, u64, i64, u64)>> = Mutex::new(Vec::new());
const PICTURE_WAIT_MS: u64 = 10_000;

/// Give the shell the pictures it wants, once each is made (gui::thumbs, on
/// another CPU). True if it got one. With no lock held.
fn find_pictures(wanted: Vec<(String, i32)>, ms: u64) -> bool {
    let mut making = MAKING.lock();
    making.retain(|m| wanted.iter().any(|w| w.0 == m.0 && w.1 == m.1));
    let mut got = false;
    for (path, px) in wanted {
        use crate::security::access::{user_may_quiet, Op};
        let known = making.iter().position(|m| m.0 == path && m.1 == px);
        let at = match known {
            Some(i) => i,
            None => {
                let Some(s) = crate::fs::vfs::VFS.stat(&path).filter(|s| !s.is_dir && user_may_quiet(&path, Op::Read)) else {
                    SHELL.lock().set_picture(&path, px, None);
                    continue;
                };
                making.push((path.clone(), px, s.size, s.mtime, ms + PICTURE_WAIT_MS));
                making.len() - 1
            }
        };
        let (size, mtime, until) = (making[at].2, making[at].3, making[at].4);
        let thumb = crate::gui::shortcuts::picture(&path, size, mtime, px);
        if thumb.is_none() && ms < until {
            // Asked again at the next pass.
            continue;
        }
        making.remove(at);
        SHELL.lock().set_picture(&path, px, thumb.map(|t| premultiplied(&t, px)));
        got = true;
    }
    got
}

/// `t` no bigger than `px`, as the shell draws it.
fn premultiplied(t: &crate::gui::thumbs::Thumb, px: i32) -> crate::gui::ui_runtime::CanvasImage {
    let small;
    let t = if t.w > px || t.h > px {
        small = crate::gui::thumbs::shrink_to(&t.rgba, t.w, t.h, 4, px);
        &small
    } else {
        t
    };
    let px = t.rgba.chunks_exact(4).map(|p| crate::gfx::render2d::Color32::rgba(p[0], p[1], p[2], p[3]).premul_px()).collect();
    crate::gui::ui_runtime::CanvasImage { w: t.w, h: t.h, px }
}

/// Once after a start, to a user signed in on a PC on no network, with a
/// Wi-Fi card and no network kept for it: where to join one.
fn wifi_hint() {
    static DONE: AtomicBool = AtomicBool::new(false);
    /// After the sign-in's own notifications, and time for a cable's DHCP.
    const AFTER_MS: u64 = 8000;
    if DONE.load(Ordering::Relaxed) || !crate::drivers::net::wifi::present() {
        return;
    }
    let since = {
        let s = crate::security::users::SESSION.lock();
        if !s.logged_in || s.locked { return; }
        s.login_tick
    };
    if crate::arch::interrupts::TICKS.load(Ordering::Relaxed).saturating_sub(since) < AFTER_MS {
        return;
    }
    DONE.store(true, Ordering::Relaxed);
    if crate::net::network::local_nets().is_empty() && !crate::drivers::net::wifi::any_kept() {
        crate::gui::desktop::notify(crate::gui::desktop::NotifCategory::Info, "Not connected",
            "To join a Wi-Fi network, click the network icon at the right of the taskbar.");
    }
}

/// "Saturday 5 December 2026".
pub fn long_date(d: &DateTime) -> String {
    const DAYS: [&str; 7] = ["Sunday", "Monday", "Tuesday", "Wednesday", "Thursday", "Friday", "Saturday"];
    const MONTHS: [&str; 12] = ["January", "February", "March", "April", "May", "June", "July",
        "August", "September", "October", "November", "December"];
    let m = d.month.clamp(1, 12) as usize;
    // Sakamoto's day-of-week method (0 = Sunday).
    const T: [i32; 12] = [0, 3, 2, 5, 0, 3, 5, 1, 4, 6, 2, 4];
    let y = d.year as i32 - if m < 3 { 1 } else { 0 };
    let dow = (y + y / 4 - y / 100 + y / 400 + T[m - 1] + d.day as i32).rem_euclid(7) as usize;
    format!("{} {} {} {}", DAYS[dow], d.day, MONTHS[m - 1], d.year)
}

fn run_action(a: OsAction) {
    match a {
        OsAction::Launch(app) => {
            let p = crate::gui::desktop::work_area().0;
            match app.as_str() {
                "files" => {
                    crate::userland::apps::open_file_manager(100, 60, 520, 400, 0);
                }
                "terminal" => {
                    crate::userland::apps::open_terminal(80, 80, 550, 380, 0);
                }
                "clipboard" => {
                    crate::userland::apps::open_clipboard_viewer(200, 150, 400, 500, 0);
                }
                "mesh" => {
                    crate::userland::apps::open_mesh_manager(150, 100, 600, 450, 0);
                }
                // The tray's flyouts (gui::flyout).
                "volume" => crate::gui::flyout::toggle(crate::gui::flyout::Flyout::Volume),
                "network_settings" => crate::gui::flyout::toggle(crate::gui::flyout::Flyout::Network),
                "battery" => crate::gui::flyout::toggle(crate::gui::flyout::Flyout::Battery),
                // The tray's keyboard layout: the next one, as Win+Space.
                "keyboard" => { let _ = crate::sys::keyboard_layout::next(); }
                // The launcher: an open one is reused.
                // Search (gui::search): apps, settings, files, commands.
                "search" => crate::gui::search::toggle(),
                "launcher" | "apps" => {
                    use crate::userland::apps::QuickSettingOverlay as O;
                    let panel = O::None;
                    let slot = match crate::userland::apps::live_launcher() {
                        Some((id, idx)) => {
                            let mut wm = crate::gui::desktop::DESKTOP_WM.lock();
                            if let Some(w) = wm.windows.iter_mut().find(|w| w.id == id) {
                                w.unminimize();
                            }
                            wm.focus(id);
                            Some(idx)
                        }
                        None => crate::userland::apps::open_app_launcher(0, p, 600, 480, 0).map(|(_, idx)| idx),
                    };
                    if let Some(idx) = slot {
                        crate::userland::apps::APP_LAUNCHER_POOL[idx].lock().overlay = panel;
                    }
                }
                // The clock: the notification centre, which shows the date
                // at its top (as the clock's flyout does on Windows).
                "calendar" | "notifications" => crate::gui::notif_center::toggle(),
                "logs" => crate::userland::log_viewer::open(None),
                "music" => crate::userland::music_player::open(None),
                "taskmgr" => crate::userland::task_manager::open(),
                "installer" => crate::userland::installer::open(),
                "editor" => {
                    crate::userland::apps::open_text_editor(100, 80, 560, 400, 0, "");
                }
                _ => {}
            }
        }
        OsAction::Toggle(id) => {
            use crate::gui::desktop::WindowState;
            let mut wm = crate::gui::desktop::DESKTOP_WM.lock();
            let showing = wm.windows.iter().any(|w| w.id == id && w.state != WindowState::Minimized);
            if showing && wm.focused_id == Some(id) {
                wm.minimize(id);
            } else {
                drop(wm);
                run_action(OsAction::Focus(id));
            }
        }
        OsAction::Focus(id) => {
            let mut wm = crate::gui::desktop::DESKTOP_WM.lock();
            if let Some(w) = wm.windows.iter_mut().find(|w| w.id == id) {
                w.unminimize();
                wm.focus(id);
            }
        }
        OsAction::Open(path) => {
            let name = path.trim_end_matches('/').rsplit('/').next().unwrap_or("").to_string();
            crate::userland::apps::open_file_absolute(&path, &name);
        }
        OsAction::PinMenu(path) => {
            use crate::gui::desktop::{ContextAction as A, ContextMenuItem};
            let at = RIGHT_AT.load(Ordering::Relaxed);
            let (x, y) = ((at >> 32) as u32 as i32, at as u32 as i32);
            let mut items = alloc::vec![ContextMenuItem { label: String::from("Open"), action: A::OpenPath(path.clone()), enabled: true }];
            items.extend(crate::gui::open_with::mode_item(&path));
            items.extend(crate::gui::shortcuts::menu_items(&path));
            items.extend(crate::userland::start_pins::menu_item(path));
            crate::gui::desktop::CONTEXT_MENU.lock().open(items, x, y, None);
        }
        OsAction::AppMenu(app) => {
            let at = RIGHT_AT.load(Ordering::Relaxed);
            let items = crate::gui::shortcuts::app_menu(&app);
            if !items.is_empty() {
                crate::gui::desktop::CONTEXT_MENU.lock().open(items, (at >> 32) as u32 as i32, at as u32 as i32, None);
            }
        }
        OsAction::SignOut => crate::gui::session_end::request(crate::gui::session_end::Action::SignOut),
        OsAction::Lock => crate::gui::desktop::lock_desktop(),
        OsAction::Terminal(line, run) => crate::userland::apps::open_terminal_with(&line, run),
        OsAction::Shutdown => crate::gui::session_end::request(crate::gui::session_end::Action::Shutdown),
        OsAction::Restart => crate::gui::session_end::request(crate::gui::session_end::Action::Restart),
        OsAction::Sleep => crate::sys::idle::sleep_now(),
    }
}

/// What has to reach the disk before the power goes: users, scheduler
/// profiles, the audit and app activity logs, and the disk cache last. Also before a restart.
pub fn save_for_power_off() {
    crate::sys::recovery::closing();
    crate::gfx::backlight::keep();
    crate::security::users::USER_DB.lock().save();
    crate::sched::scheduler::SCHEDULER.lock().flush_profiles();
    crate::security::mode::flush_audit(0);
    crate::native::log::flush(0);
    crate::fs::volume_writes::end_all("sleep, restart or power-off");
    crate::fs::block::flush_all();
    crate::fs::vfs::VFS.settle_all();
}

/// Power-off: ACPI S5 (power.rs), then the emulators' fixed ports. If the
/// machine is still running afterwards, the user is told.
pub fn power_off() {
    use x86_64::instructions::port::Port;
    crate::serial_println!("[SHELL] shutdown requested");
    save_for_power_off();
    let devices = crate::hal::wake::before_power_off();
    // ACPI S5 from the FADT and DSDT (power.rs): any PC.
    crate::sys::power::acpi_power_off();
    // SAFETY: these ports are the ACPI PM1a control registers of QEMU (newer, older)
    // and VirtualBox; writing the SLP_EN|SLP_TYP value powers the VM off.
    unsafe {
        Port::<u16>::new(0x604).write(0x2000);
        Port::<u16>::new(0xB004).write(0x2000);
        Port::<u16>::new(0x4004).write(0x3400);
    }
    crate::hal::wake::still_on(&devices);
    crate::gui::desktop::notify(crate::gui::desktop::NotifCategory::Warning, "Shut down", "Power-off is not supported on this machine yet");
}

// =====================================================================
// -----| input and painting hooks |-----
// =====================================================================

/// From poll_input, before windows see the click. Returns true when the shell
/// took a left press. ISR-safe: try_lock only, no allocation, no script.
pub fn pointer_hook(mx: i32, my: i32, mb: bool, last_mb: bool) -> bool {
    if !is_active() {
        return false;
    }
    let mut s = match SHELL.try_lock() {
        Some(s) => s,
        None => return false,
    };
    let took = s.pointer(mx, my, mb && !last_mb, !mb && last_mb);
    if s.state_changed {
        DIRTY.store(true, Ordering::Release);
    }
    took
}

/// From poll_input: a right press. True when it was on one of the shell's
/// elements (its on_right_click, if any, runs in pump). ISR-safe like
/// pointer_hook.
pub fn right_pointer_hook(mx: i32, my: i32) -> bool {
    if !is_active() {
        return false;
    }
    let Some(mut s) = SHELL.try_lock() else { return false };
    let took = s.right_press(mx, my);
    if took {
        RIGHT_AT.store((mx as u32 as u64) << 32 | my as u32 as u64, Ordering::Relaxed);
        DIRTY.store(true, Ordering::Release);
    }
    took
}

/// The wheel over one of the shell's elements, `by` notches down: what
/// scrolls there does (the Start menu), and it isn't for the window behind.
pub fn wheel(x: i32, y: i32, by: i32) -> bool {
    if by == 0 || !is_active() {
        return false;
    }
    let Some(mut s) = SHELL.try_lock() else { return false };
    if !s.over(x, y) {
        return false;
    }
    let step = crate::gui::ui_runtime::SCROLL_STEP * crate::gui::ui_runtime::scale() as i32 / 100;
    if s.scroll_at(x, y, by.saturating_mul(step)) {
        DIRTY.store(true, Ordering::Release);
    }
    true
}

/// Is the shell's taskbar, menu or another of its elements at (x, y)? None
/// if the shell is busy right now.
pub fn over(x: i32, y: i32) -> Option<bool> {
    if !is_active() {
        return Some(false);
    }
    Some(SHELL.try_lock()?.over(x, y))
}

/// TSC cycles spent in `paint` since the last `take_paint_cycles` (the
/// `[GUI] perf` line's "shell" figure).
static PAINT_CYCLES: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);

pub fn take_paint_cycles() -> u64 {
    PAINT_CYCLES.swap(0, Ordering::Relaxed)
}

fn paint(desktop: bool) {
    if !is_active() {
        return;
    }
    let t0 = crate::arch::time::rdtsc();
    // Same order as pump(): FONTS before SHELL.
    let fonts_guard = crate::gfx::render2d_kernel::FONTS.lock();
    let fonts = if fonts_guard.is_empty() { None } else { Some(&*fonts_guard) };
    let mut sh = SHELL.lock();
    // The focus ring in the theme's text colour, edged with its background.
    if let Some(t) = crate::gui::gui_toolkit::ACTIVE_THEME.try_lock() {
        let (f, b) = (t.palette.text_primary, t.palette.background);
        sh.focus_ring = (crate::gfx::render2d::Color32::rgb(f.r, f.g, f.b), crate::gfx::render2d::Color32::rgb(b.r, b.g, b.b));
    }
    let ver = crate::gfx::render2d_kernel::FONTS_GEN.load(Ordering::Relaxed);
    let mut shared = crate::gfx::render2d_kernel::GLYPHS.try_lock();
    let mut temp = crate::gfx::font::GlyphCache::new();
    let glyphs: &mut crate::gfx::font::GlyphCache = match shared.as_mut() {
        Some(g) => &mut **g,
        None => &mut temp,
    };
    let _ = crate::gfx::render2d_kernel::with_backbuffer(|c, cache| {
        if desktop {
            sh.paint_desktop(c, cache, fonts, glyphs, ver);
        } else {
            sh.paint_overlay(c, cache, fonts, glyphs, ver);
        }
    });
    PAINT_CYCLES.fetch_add(crate::arch::time::rdtsc() - t0, Ordering::Relaxed);
}

/// desktop.rs paint_desktop, right before `bg.paint()` (the wallpaper).
pub fn paint_desktop_layer() {
    paint(true);
}

/// desktop.rs paint_desktop, right after the window loop, before notifications.
pub fn paint_overlay_layer() {
    paint(false);
}
