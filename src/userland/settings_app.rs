//! Settings: a window its scripts define (native/builtin.rs;
//! /system/apps/settings/ui.vsh, restyled by the user in
//! /home/<user>/apps/org.veilos.settings.vsh).
//!
//! The scripts lay the pages out. This gives them what there is to show, and
//! does what is clicked, through the same functions the terminal and the
//! shell's scripts use: with the signed-in user's rights. The user's own
//! passwords are typed only into the kernel's hidden prompts; a new account's
//! first one, in `secure` fields, whose text no script sees and no program can
//! read the keys of (security/secure_input.rs). If its window can't be made
//! (a broken script, safe mode), the shell shows its plain panel instead
//! (/SETTINGS.VSH).
//!
//! What the scripts read:
//!   page       the page shown; `event show_page` when it changes
//!   now        every value shown, as an object of texts and true/false
//!   lists      { themes, accents, displays, volumes, programs, apps, online, methods,
//!              accounts, choices, bt_paired, bt_near }; `event lists_changed` when one does, or
//!              something else a page is laid out by (LAID_OUT_BY)
//!   narrow     the window is too narrow for a name and its control side by
//!              side; `event lists_changed` too
//! What they emit: see `act`.
//!
//! What is shown is read again once a second for the page that's open, and
//! after each change; what takes files or disks to find out (themes,
//! accounts, free space) only when the page opens, after a change, and every
//! ten seconds.

use alloc::boxed::Box;
use alloc::collections::BTreeMap;
use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;
use pc_keyboard::KeyCode;
use spin::Mutex;

use crate::gui::desktop::{notify, NotifCategory, DESKTOP_WM};
use crate::gui::gui_toolkit::{ColorPalette, Rect};
use crate::gui::personal;
use crate::gui::ui_runtime::wipe_string;
use crate::native::ui::builtin::{self, Def, Event, Program, Win};
use crate::net::netconfig;
use crate::security::users;
use crate::sys::idle::{self, Source};
use crate::vsh::vsh_lang::{CallArg, Rgba, VValue};
use crate::vsh::{accounts_api, shell, system_api};

static DEF: Def = Def {
    id: "org.veilos.settings",
    name: "Settings",
    folder: "/system/apps/settings",
    scripts: &["ui.vsh"],
    views: &[],
    place: "settings",
    at: (130, 60),
    size: (820, 600),
    // The list of pages whole, and a page beside it.
    min: (NARROW as u32, 540),
    takes_tab: false,
};

/// The pages, and other names they are asked for by.
const PAGES: &[(&str, &[&str])] = &[
    ("network", &["wifi"]),
    ("bluetooth", &[]),
    ("display", &[]),
    ("sound", &[]),
    ("mouse", &["touchpad"]),
    ("personalise", &[]),
    ("accessibility", &[]),
    ("account", &[]),
    ("time", &["keyboard"]),
    ("apps", &[]),
    ("storage", &[]),
    ("admin", &["accounts"]),
    ("power", &["sleep", "battery"]),
    ("system", &["about", "updates"]),
];
/// What the PC runs on, and its name in the values and the scripts.
const SOURCES: [(Source, &str); 2] = [(Source::Battery, "battery"), (Source::Mains, "mains")];
/// Narrower than this, a control goes under its name.
const NARROW: i32 = 620;
/// What a page is laid out by, besides its lists: when one changes the page
/// is made again. (Not what changes by itself while something is typed.)
const LAID_OUT_BY: &[&str] = &[
    "admin", "confirmed", "time_auto", "wifi", "dhcp", "dns_auto", "many_displays", "scales", "sound", "text_sizes", "my_lock_own", "update_next",
    "update_back", "laptop", "lid", "power", "bt_present", "bt_ready", "bt_searching", "bt_busy", "bt_trouble", "bt_code",
    "touchpad", "touchpad_works",
];
const SECOND: u64 = 1000;
const SLOW: u64 = 10 * SECOND;
/// The Bluetooth page follows a search, and a code to compare, as they come.
const BLUETOOTH: u64 = SECOND / 4;

/// A page asked for while the window is open.
static WANTED: Mutex<Option<String>> = Mutex::new(None);
/// The page last shown, for the next window.
static LAST: Mutex<String> = Mutex::new(String::new());

fn page_named(name: &str) -> Option<&'static str> {
    PAGES.iter().find(|p| p.0 == name || p.1.contains(&name)).map(|p| p.0)
}

/// Open Settings at `page` ("": the last one shown), or bring it to the
/// front there. An Err: its window can't be made. No lock held.
pub fn open(page: &str) -> Result<(), String> {
    if crate::sys::recovery::safe_mode() {
        return Err(String::from("safe mode"));
    }
    if let Some(&id) = builtin::windows_of(DEF.id).first() {
        if page_named(page).is_some() {
            *WANTED.lock() = Some(String::from(page));
        }
        let mut wm = DESKTOP_WM.lock();
        if let Some(w) = wm.windows.iter_mut().find(|w| w.id == id) {
            w.unminimize();
        }
        wm.focus(id);
        return Ok(());
    }
    let last = LAST.lock().clone();
    let page = page_named(page).or_else(|| page_named(&last)).unwrap_or(PAGES[0].0);
    builtin::open(&DEF, Box::new(Settings::new(page))).map(|_| ())
}

// =====================================================================
// -----| values |-----
// =====================================================================

type Object = BTreeMap<String, VValue>;

fn text(s: impl Into<String>) -> VValue {
    VValue::String(s.into())
}

fn object(items: Vec<(&str, VValue)>) -> VValue {
    VValue::Object(items.into_iter().map(|(k, v)| (String::from(k), v)).collect())
}

/// Is this what the user alone may say (as shell::user_clicked, for the shell's
/// scripts): who goes online, and yes to a pairing code?
fn users_alone(what: &str, value: &VValue) -> bool {
    match what {
        "online_asks" | "online_allow" | "online_block" | "online_forget" | "account_create" => true,
        "bluetooth" => string(&field(value, "what")) == "yes",
        _ => false,
    }
}

/// One of the functions the shell's scripts have, called as they call it.
/// False if it said no (and told the user why).
fn call(name: &str, args: &[VValue]) -> VValue {
    let args: Vec<CallArg> = args.iter().map(|v| CallArg { name: None, value: v.clone() }).collect();
    let r = accounts_api::host_call(name, &args)
        .or_else(|| system_api::host_call(name, &args))
        .or_else(|| shell::host_call(name, &args));
    match r {
        Some(Ok(v)) => v,
        Some(Err(e)) => {
            crate::serial_println!("[SETTINGS] {}: {}", name, e);
            VValue::None
        }
        None => VValue::None,
    }
}

fn field(v: &VValue, key: &str) -> VValue {
    match v {
        VValue::Object(o) => o.get(key).cloned().unwrap_or(VValue::None),
        _ => VValue::None,
    }
}

fn int(v: &VValue) -> i64 {
    match v {
        VValue::Integer(n) | VValue::IndexVar(n) => *n,
        _ => 0,
    }
}

fn truth(v: &VValue) -> bool {
    matches!(v, VValue::Boolean(true))
}

fn string(v: &VValue) -> String {
    match v {
        VValue::String(s) => s.clone(),
        _ => String::new(),
    }
}

fn warn(title: &str, e: &str) {
    notify(NotifCategory::Warning, title, e);
}

fn told(title: &str, r: Result<(), &'static str>) {
    if let Err(e) = r {
        warn(title, e);
    }
}

fn minutes(secs: i64) -> String {
    match secs {
        0 => String::from("Never"),
        60 => String::from("1 minute"),
        s if s % 60 == 0 => format!("{} minutes", s / 60),
        s => format!("{} seconds", s),
    }
}

// =====================================================================
// -----| the program |-----
// =====================================================================

/// What a list of choices is for (the page "pick").
#[derive(Clone, PartialEq)]
enum Pick {
    Wallpaper,
    Position,
    TextSize,
    Zone,
    Keyboard,
    KeyboardAlso,
    Output,
    Scale,
    Mode(usize),
    /// What closing the lid does.
    Lid(Source),
}

struct Picking {
    what: Pick,
    title: String,
    /// Every choice, the one in force, and what is typed to find one.
    all: Vec<String>,
    at: usize,
    filter: String,
    /// The page to go back to.
    from: &'static str,
}

struct Settings {
    page: &'static str,
    pick: Option<Picking>,
    now: Object,
    lists: Object,
    narrow: bool,
    /// What is typed in the fields, by their ids.
    typed: BTreeMap<String, String>,
    read_ms: u64,
    slow_ms: u64,
    /// An account whose Delete was pressed once, or a program whose Remove was.
    deleting: String,
    /// The form for a new account shows, in place of the Accounts page.
    adding: bool,
    /// It is to be an administrator's.
    new_admin: bool,
    /// The registry as the Apps page last read it (registry::changed_at).
    registry_at: u64,
}

impl Settings {
    fn new(page: &'static str) -> Settings {
        Settings {
            page,
            pick: None,
            now: Object::new(),
            lists: Object::new(),
            narrow: false,
            typed: BTreeMap::new(),
            read_ms: 0,
            slow_ms: 0,
            deleting: String::new(),
            adding: false,
            new_admin: false,
            registry_at: 0,
        }
    }

    fn put(&mut self, name: &str, v: VValue) {
        self.now.insert(String::from(name), v);
    }

    fn say(&mut self, name: &str, v: impl Into<String>) {
        self.put(name, text(v));
    }

    fn list(&mut self, name: &str, v: Vec<VValue>) {
        self.lists.insert(String::from(name), VValue::Array(v));
    }

    // -----| reading |-----

    /// Read what the page shows; `slow` too, what takes files or disks.
    fn read(&mut self, slow: bool) {
        let me = users::SESSION.lock().username.clone();
        let admin = truth(&call("session_is_admin", &[]));
        self.say("user", me);
        self.say("role", match string(&call("session_role", &[])).to_ascii_lowercase().as_str() {
            "admin" => "Administrator",
            "root" => "Root",
            "guest" => "Guest",
            _ => "Standard user",
        });
        self.put("admin", VValue::Boolean(admin));
        // Changes to accounts and rules want the password typed lately.
        self.put("confirmed", VValue::Boolean(!admin || users::elevated()));
        match self.page {
            "network" => self.read_network(),
            "bluetooth" => self.read_bluetooth(),
            "display" => self.read_displays(),
            "sound" => self.read_sound(),
            "mouse" => self.read_mouse(),
            "personalise" if slow => self.read_look(),
            "accessibility" => {
                self.say("text_size", format!("{}%", personal::text_size()));
                self.put("text_sizes", VValue::Boolean(personal::max_text_size() > 100));
                let zoom = crate::gui::magnifier::zoom();
                self.put("magnifier", VValue::Integer(zoom as i64));
                self.say("magnifier_text", if zoom > 1 { format!("{}x", zoom) } else { String::from("Off") });
            }
            "account" => self.read_account(),
            "time" => self.read_time(),
            "apps" => {
                self.say("browser", crate::sys::browser::summary());
                // An uninstaller has done its work: seen within a second.
                let at = crate::nt::registry::changed_at();
                if slow || at != self.registry_at {
                    self.registry_at = at;
                    self.read_apps();
                }
            }
            "storage" if slow => self.read_storage(),
            "admin" if slow => self.read_accounts(),
            "power" => self.read_power(),
            "system" => self.read_system(),
            _ => {}
        }
    }

    fn read_network(&mut self) {
        use crate::drivers::net::wifi;
        use crate::net::network;
        use netconfig::Mode;
        let set = netconfig::settings();
        let online = network::is_ready();
        let on = wifi::present().then(|| wifi::view().on).flatten();
        self.put("wifi", VValue::Boolean(wifi::present()));
        self.put("online", VValue::Boolean(online));
        self.say("net_state", match (&on, online) {
            (Some(ssid), true) => format!("Connected to {}", wifi::name(ssid)),
            (Some(ssid), false) => format!("Joined {}, waiting for an address", wifi::name(ssid)),
            (None, true) => String::from("Connected"),
            (None, false) => String::from("Not connected"),
        });
        self.say("wifi_state", match &on {
            Some(ssid) => format!("Joined {}", wifi::name(ssid)),
            None => String::from("Not joined to a network"),
        });
        let dhcp = matches!(set.mode, Mode::Dhcp);
        self.put("dhcp", VValue::Boolean(dhcp));
        // (Busy while it's being worked out: as it was, until next time.)
        if let Some(cfg) = network::NETWORK_CONFIG.try_lock().map(|c| c.clone()) {
            let none = || String::from("None");
            self.say("net_address", if online { format!("{}/{}", cfg.ip.address(), cfg.ip.prefix_len()) } else { none() });
            self.say("net_gateway", cfg.gateway.map_or_else(none, |g| g.to_string()));
            let dns: Vec<String> = cfg.dns.iter().map(|d| d.to_string()).collect();
            self.say("net_dns", if dns.is_empty() { none() } else { dns.join(", ") });
        }
        self.put("dns_auto", VValue::Boolean(set.dns.is_empty()));
    }

    fn read_bluetooth(&mut self) {
        crate::drivers::usb::bt::watched();
        // As the shell's scripts have it: what's in it as `now[bt_...]`, its
        // lists as `lists.bt_...`.
        for (k, v) in system_api::bluetooth() {
            let to = if matches!(v, VValue::Array(_)) { &mut self.lists } else { &mut self.now };
            to.insert(format!("bt_{}", k), v);
        }
    }

    fn read_displays(&mut self) {
        use crate::gfx::graphics;
        let heads = graphics::heads_info();
        let many = heads.len() > 1;
        let rows = heads.iter().enumerate().map(|(i, h)| object(alloc::vec![
            ("n", VValue::Integer(i as i64 + 1)),
            ("name", text(if h.main && many { format!("Display {} (main)", i + 1) } else { format!("Display {}", i + 1) })),
            ("size", text(format!("{} x {}", h.width, h.height))),
            ("fixed", text(h.fixed.map_or(String::new(), |why| format!("Can't be changed: {}", why)))),
            ("main", VValue::Boolean(h.main)),
            ("first", VValue::Boolean(i == 0)),
            ("last", VValue::Boolean(i + 1 == heads.len())),
        ])).collect();
        self.list("displays", rows);
        self.put("many_displays", VValue::Boolean(many));
        let (pct, auto, _, max) = graphics::scale_info();
        self.say("scale", if auto { format!("Automatic ({}%)", pct) } else { format!("{}%", pct) });
        self.put("scales", VValue::Boolean(max > 100));
    }

    fn read_sound(&mut self) {
        use crate::drivers::audio;
        let v = audio::get_volume() as i64;
        self.put("volume", VValue::Integer(v));
        self.say("volume_text", format!("{}%", v));
        self.put("muted", VValue::Boolean(audio::muted()));
        self.put("sound", VValue::Boolean(audio::present()));
        let on: Vec<String> = audio::outputs().into_iter().filter(|o| o.1).map(|o| o.0).collect();
        self.say("output", audio::output_choice_name());
        self.say("output_now", if let Some(name) = crate::drivers::usb::bt::playing_on() {
            format!("Playing on {}, by Bluetooth", name)
        } else if !audio::present() {
            String::from("No sound device was found")
        } else if on.is_empty() {
            String::from("Nothing to play on is connected")
        } else {
            format!("Playing on {}", on.join(", "))
        });
    }

    fn read_mouse(&mut self) {
        use crate::drivers::touchpad;
        use crate::task::pointer::{Choices, FASTEST, USUAL};
        let c = personal::current().map_or(Choices::default(), |p| p.pointer);
        for (name, speed) in [("mouse_speed", c.mouse_speed), ("touchpad_speed", c.pad_speed)] {
            self.put(name, VValue::Integer(speed as i64));
            self.say(&format!("{}_text", name), format!("{} of {}{}", speed, FASTEST, if speed == USUAL { ", the usual" } else { "" }));
        }
        self.put("wheel_reversed", VValue::Boolean(c.wheel_reversed));
        self.put("touchpad_page_follows", VValue::Boolean(c.pad_page_follows));
        self.put("touchpad_tap", VValue::Boolean(c.pad_tap));
        self.put("touchpad", VValue::Boolean(touchpad::present()));
        self.put("touchpad_works", VValue::Boolean(touchpad::works()));
        self.put("laptop", VValue::Boolean(idle::laptop()));
    }

    fn read_look(&mut self) {
        let look = call("personal", &[]);
        self.say("wallpaper", string(&field(&look, "wallpaper")));
        self.say("position", string(&field(&look, "position")));
        self.say("accent", string(&field(&look, "accent")));
        let (names, at) = personal::choices("theme");
        let themes = names.iter().enumerate().map(|(i, n)| object(alloc::vec![
            ("n", VValue::Integer(i as i64)),
            ("name", text(n.as_str())),
            ("on", VValue::Boolean(i == at)),
        ])).collect();
        self.list("themes", themes);
        // A high-contrast theme keeps its own colours, whatever is chosen.
        let at = personal::choices("accent").1;
        let accents = personal::ACCENTS.iter().enumerate().map(|(i, (name, c))| object(alloc::vec![
            ("n", VValue::Integer(i as i64)),
            ("name", text(*name)),
            ("color", c.map_or(VValue::None, |(r, g, b)| VValue::Color(Rgba { r, g, b, a: 255 }))),
            ("on", VValue::Boolean(i == at)),
        ])).collect();
        self.list("accents", accents);
    }

    fn read_account(&mut self) {
        let p = call("policy", &[]);
        let (mine, all) = (int(&field(&p, "MY_LOCK_TIMEOUT")), int(&field(&p, "LOCK_IDLE_TIMEOUT")));
        self.put("my_lock_own", VValue::Boolean(mine != 0));
        self.say("my_lock", minutes(if mine == 0 { all } else { mine }));
        let methods = match call("signin_methods", &[]) {
            VValue::Array(l) => l.into_iter().filter(|m| !truth(&field(m, "builtin"))).collect(),
            _ => Vec::new(),
        };
        self.list("methods", methods);
    }

    fn read_time(&mut self) {
        let t = shell::wall_clock_cached().unwrap_or_default();
        self.say("date", shell::long_date(&t));
        self.say("clock", format!("{:02}:{:02}", t.hour, t.minute));
        let z = crate::sys::timezone::zone();
        self.say("zone", z.display);
        self.put("time_auto", VValue::Boolean(crate::sys::timezone::auto()));
        self.say("time_auto_text", crate::sys::clock_sync::status());
        self.put("rtc_local", VValue::Boolean(crate::sys::timezone::rtc_local()));
        let k = call("keyboard", &[]);
        self.say("keyboard", string(&field(&k, "first")));
        self.say("keyboard_also", match string(&field(&k, "others")) {
            s if s == "none" => String::from("None"),
            s => s,
        });
        self.say("keyboard_signin", string(&field(&k, "signin")));
    }

    fn read_apps(&mut self) {
        let apps = match call("default_apps", &[]) {
            VValue::Array(l) => l,
            _ => Vec::new(),
        };
        let rows = apps.iter().map(|a| {
            let ext = string(&field(a, "ext"));
            let otherwise = string(&call("default_app_text", &[text(ext.as_str())]));
            object(alloc::vec![
                ("name", text(format!(".{} files", ext))),
                ("app", field(a, "app")),
                ("otherwise", text(if otherwise == "asks" { String::from("Without this, VEILOS asks") } else { format!("Without this, they open in {}", otherwise) })),
                ("ext", text(ext)),
            ])
        }).collect();
        self.list("apps", rows);
        let rows = crate::userland::programs::installed().into_iter().map(|p| object(alloc::vec![
            ("can", text(p.can())),
            ("sure", VValue::Boolean(p.id == self.deleting)),
            ("name", text(p.name)),
            ("about", text(p.about)),
            ("id", text(p.id)),
        ])).collect();
        self.list("programs", rows);
        // Who may go online.
        self.put("online_asks", VValue::Boolean(crate::net::online::asks()));
        let rows = crate::net::online::programs().into_iter().map(|k| object(alloc::vec![
            ("name", text(k.name)),
            ("path", text(k.path)),
            ("state", text(match k.allow { Some(true) => "allowed", Some(false) => "blocked", None => "waiting" })),
        ])).collect();
        self.list("online", rows);
    }

    fn read_storage(&mut self) {
        let rows = crate::fs::vfs::VFS.volumes().iter().filter(|v| !crate::fs::block::is_startup_volume(&v.path)).map(|v| {
            let name = crate::userland::quick_access::volume_name(&v.path);
            let kind = format!("{}{} at {}", v.fs, if v.read_only { ", read only" } else { "" }, v.path);
            let (space, used) = match (v.total, v.free) {
                (Some(t), Some(f)) if t > 0 => (
                    format!("{} free of {}", system_api::size_text(f), system_api::size_text(t)),
                    (t.saturating_sub(f) * 100 / t) as i64,
                ),
                (Some(t), _) => (system_api::size_text(t), -1),
                _ => (String::new(), -1),
            };
            object(alloc::vec![("name", text(name)), ("kind", text(kind)), ("space", text(space)), ("used", VValue::Integer(used))])
        }).collect();
        self.list("volumes", rows);
    }

    fn read_accounts(&mut self) {
        let p = call("policy", &[]);
        let n = |k: &str| int(&field(&p, k));
        self.say("all_lock", minutes(n("LOCK_IDLE_TIMEOUT")));
        self.put("guest", field(&p, "LOGIN_GUEST"));
        self.say("tries", format!("{}", n("LOGIN_BACKOFF_AFTER")));
        self.say("wait", format!("{} seconds", n("LOGIN_BACKOFF_MAX")));
        self.say("pin_length", format!("{} digits", n("PIN_MIN_LENGTH")));
        self.say("password_length", format!("{} characters", n("PASSWORD_MIN_LENGTH")));
        self.put("steps_admin", VValue::Boolean(n("MIN_STEPS_ADMIN") > 0));
        self.put("steps_standard", VValue::Boolean(n("MIN_STEPS_STANDARD") > 0));
        let me = users::SESSION.lock().username.clone();
        let list = match call("users", &[]) {
            VValue::Array(l) => l,
            _ => Vec::new(),
        };
        let rows = list.iter().filter(|u| string(&field(u, "role")) != "guest").map(|u| {
            let name = string(&field(u, "name"));
            let admin = string(&field(u, "role")) == "admin";
            object(alloc::vec![
                ("mine", VValue::Boolean(name.eq_ignore_ascii_case(&me))),
                ("deleting", VValue::Boolean(name == self.deleting)),
                ("name", text(name)),
                ("role", text(if admin { "Administrator" } else { "Standard user" })),
                ("admin", VValue::Boolean(admin)),
                ("on", field(u, "enabled")),
            ])
        }).collect();
        self.list("accounts", rows);
        self.put("new_admin", VValue::Boolean(self.new_admin));
    }

    fn read_power(&mut self) {
        use crate::arch::powermode;
        self.say("power", powermode::mode().name());
        self.say("power_help", powermode::describe());
        let laptop = idle::laptop();
        self.put("laptop", VValue::Boolean(laptop));
        self.put("lid", VValue::Boolean(idle::has_lid()));
        for (source, on) in SOURCES {
            let p = idle::plan(source);
            self.say(&format!("screen_{}", on), idle::rules::words(p.screen));
            self.say(&format!("sleep_{}", on), idle::rules::words(p.sleep));
            self.say(&format!("lid_{}", on), p.lid.name());
        }
        if laptop {
            let s = crate::sys::acpi::status();
            self.say("battery", match s.battery {
                Some(b) => {
                    let time = b.minutes.map(|m| format!(", {}:{:02} to {}", m / 60, m % 60, if b.charging { "full" } else { "empty" }));
                    format!("{}%, {}{}", b.percent, if s.ac == Some(false) { "on battery" } else if b.charging { "charging" } else { "plugged in" }, time.unwrap_or_default())
                }
                None => String::from("No battery is fitted"),
            });
        }
        self.say("sleep_note", idle::in_the_way().unwrap_or_default());
    }

    fn read_system(&mut self) {
        let a = call("about", &[]);
        for k in ["version", "processor", "memory", "uptime"] {
            self.put(k, field(&a, k));
        }
        self.put("performance", VValue::Boolean(string(&call("mode", &[])) == "Performance"));
        let (say, next) = crate::sys::update::summary();
        self.say("update", say);
        self.say("update_next", next);
        self.say("update_button", match next {
            "download" => "Download",
            "install" => "Install at next start",
            "restart" => "Restart now...",
            "stop" => "Stop",
            _ => "Look for updates",
        });
        // Test builds, and the way back from one. Asked for already: the
        // button is Restart now.
        self.put("update_test", VValue::Boolean(crate::sys::update::wants_test()));
        let back = if next == "restart" { None } else { crate::sys::update::previous() };
        self.say("update_back", back.unwrap_or_default());
    }

    // -----| showing |-----

    /// Give the scripts what changed since `before` (`now`, `lists`).
    fn show(&mut self, win: &Win, before: &(Object, Object)) {
        win.set("now", VValue::Object(self.now.clone()));
        let other_layout = LAID_OUT_BY.iter().any(|k| self.now.get(*k) != before.0.get(*k));
        if self.lists != before.1 || other_layout {
            win.set("lists", VValue::Object(self.lists.clone()));
            win.trigger("lists_changed", &[]);
            self.fill_form(win);
        }
    }

    fn again(&mut self, win: &Win, slow: bool) {
        let before = (self.now.clone(), self.lists.clone());
        self.read(slow);
        self.show(win, &before);
        self.read_ms = crate::arch::time::now_ms();
        if slow {
            self.slow_ms = self.read_ms;
        }
    }

    /// Everything the scripts read, as it is before they build the page.
    fn write_all(&mut self, win: &Win) {
        self.read(true);
        self.read_ms = crate::arch::time::now_ms();
        self.slow_ms = self.read_ms;
        win.set_text("page", if self.pick.is_some() { "pick" } else if self.adding { "new_account" } else { self.page });
        win.set_text("page_from", self.page);
        win.set("narrow", VValue::Boolean(self.narrow));
        win.set("now", VValue::Object(self.now.clone()));
        win.set("lists", VValue::Object(self.lists.clone()));
    }

    fn go(&mut self, win: &Win, page: &'static str) {
        self.page = page;
        *LAST.lock() = String::from(page);
        self.pick = None;
        self.adding = false;
        self.forget_typed();
        self.deleting.clear();
        self.write_all(win);
        win.trigger("show_page", &[]);
    }

    fn fill_choices(&mut self) {
        let Some(p) = &self.pick else { return };
        let title = p.title.clone();
        let many = p.all.len() > 12;
        let want = p.filter.to_lowercase();
        let rows = p.all.iter().enumerate()
            .filter(|(_, name)| want.split_whitespace().all(|w| name.to_lowercase().contains(w)))
            .map(|(i, name)| object(alloc::vec![
                ("n", VValue::Integer(i as i64)),
                ("name", text(name.as_str())),
                ("on", VValue::Boolean(i == p.at)),
            ])).collect();
        self.say("pick_title", title);
        self.put("pick_many", VValue::Boolean(many));
        self.list("choices", rows);
    }

    /// Show a list to choose from.
    fn ask(&mut self, win: &Win, what: Pick) {
        use crate::gfx::graphics;
        use crate::sys::keyboard_layout as kl;
        let layouts = || nt_abi::kbd::LAYOUTS.iter().map(|l| String::from(l.name));
        let (title, all, at) = match &what {
            Pick::Wallpaper => { let (l, at) = personal::choices("wallpaper"); ("Wallpaper", l, at) }
            Pick::Position => { let (l, at) = personal::choices("position"); ("How the wallpaper fits", l, at) }
            Pick::TextSize => { let (l, at) = personal::choices("text_size"); ("Text size", l, at) }
            Pick::Zone => (
                "Time zone",
                crate::sys::timezone::ZONES.iter().map(|z| String::from(z.display)).collect(),
                crate::sys::timezone::zone_index(),
            ),
            Pick::Keyboard => ("Keyboard layout", layouts().collect(), kl::list()[0]),
            Pick::KeyboardAlso => (
                "Second keyboard layout",
                core::iter::once(String::from("None")).chain(layouts()).collect(),
                kl::list().get(1).map_or(0, |i| i + 1),
            ),
            Pick::Output => (
                "Play sound on",
                core::iter::once(String::from("Automatic")).chain(crate::drivers::audio::outputs().into_iter().map(|o| o.0)).collect(),
                crate::drivers::audio::output_choice(),
            ),
            Pick::Scale => {
                let (pct, auto, best, max) = graphics::scale_info();
                let mut l = alloc::vec![format!("Automatic ({}%)", best)];
                l.extend([100, 200, 300].iter().filter(|p| **p <= max).map(|p| format!("{}%", p)));
                ("Scale", l, if auto { 0 } else { (pct / 100) as usize })
            }
            Pick::Lid(source) => {
                let now = idle::plan(*source).lid;
                (
                    if *source == Source::Battery { "When the lid closes, on battery" } else { "When the lid closes, plugged in" },
                    idle::LIDS.iter().map(|l| String::from(l.name())).collect(),
                    idle::LIDS.iter().position(|l| *l == now).unwrap_or(0),
                )
            }
            Pick::Mode(n) => {
                let heads = graphics::heads_info();
                let Some(h) = heads.get(n.wrapping_sub(1)) else { return };
                let at = h.modes.iter().position(|m| *m == (h.width, h.height)).unwrap_or(usize::MAX);
                ("Resolution", h.modes.iter().map(|m| format!("{} x {}", m.0, m.1)).collect(), at)
            }
        };
        self.pick = Some(Picking { what, title: String::from(title), all, at, filter: String::new(), from: self.page });
        self.fill_choices();
        self.write_all(win);
        win.trigger("show_page", &[]);
        // (No such field when there are few to choose from.)
        win.focus("find");
    }

    fn choose(&mut self, win: &Win, n: usize) {
        use crate::gfx::graphics;
        use crate::sys::keyboard_layout as kl;
        let Some(p) = self.pick.take() else { return };
        if n < p.all.len() && n != p.at {
            let by = n as i64 - p.at as i64;
            match p.what {
                Pick::Wallpaper => told("Personalise", personal::step_setting("wallpaper", by)),
                Pick::Position => told("Personalise", personal::step_setting("position", by)),
                Pick::TextSize => told("Text size", personal::step_setting("text_size", by)),
                Pick::Zone => told("Time zone", crate::sys::timezone::set_zone(n)),
                Pick::Keyboard | Pick::KeyboardAlso => {
                    // The first is the one in use at sign-in; one layout is
                    // in the list once.
                    let mut list = kl::list();
                    let new = if p.what == Pick::Keyboard { Some(n) } else { n.checked_sub(1) };
                    let slot = (p.what == Pick::KeyboardAlso) as usize;
                    if let Some(old) = new.and_then(|new| list.iter().position(|&i| i == new)) {
                        if slot < list.len() {
                            list.swap(slot, old);
                        }
                    } else {
                        match new {
                            Some(new) if slot < list.len() => list[slot] = new,
                            Some(new) => list.push(new),
                            None => list.truncate(1),
                        }
                    }
                    told("Keyboard", kl::set_list(&list));
                }
                Pick::Output => crate::drivers::audio::set_output(n),
                Pick::Scale => told("Display", graphics::set_scale(n.checked_sub(1).map(|i| [100, 200, 300][i.min(2)]))),
                Pick::Lid(source) => told("Power", idle::set(source, |c| c.lid = Some(idle::LIDS[n]))),
                Pick::Mode(d) => {
                    if let Some(&m) = graphics::heads_info().get(d - 1).and_then(|h| h.modes.get(n)) {
                        told("Display", graphics::set_mode_to(d, m));
                    }
                }
            }
        }
        self.go(win, p.from);
    }

    // -----| doing |-----

    /// What a script emitted: `value` is a number, a name or an object.
    fn act(&mut self, win: &Win, what: &str, value: VValue) {
        let n = int(&value);
        let name = string(&value);
        match what {
            // The pages and the lists to choose from.
            "page" => {
                if let Some(p) = page_named(&name) {
                    self.go(win, p);
                }
                return;
            }
            "back" => {
                let to = self.pick.as_ref().map_or(self.page, |p| p.from);
                self.go(win, to);
                return;
            }
            "choose" => return self.choose(win, n as usize),
            "pick" => {
                let what = match name.as_str() {
                    "wallpaper" => Pick::Wallpaper,
                    "position" => Pick::Position,
                    "text_size" => Pick::TextSize,
                    "zone" => Pick::Zone,
                    "keyboard" => Pick::Keyboard,
                    "keyboard_also" => Pick::KeyboardAlso,
                    "output" => Pick::Output,
                    "scale" => Pick::Scale,
                    "lid_battery" => Pick::Lid(Source::Battery),
                    "lid_mains" => Pick::Lid(Source::Mains),
                    _ => return,
                };
                return self.ask(win, what);
            }
            "pick_mode" => return self.ask(win, Pick::Mode(n as usize)),

            // Network.
            "wifi" => shell::open_app("network_settings"),
            "net_auto" => {
                let mut s = netconfig::settings();
                s.mode = netconfig::Mode::Dhcp;
                told("Network", netconfig::set(s));
            }
            "dns_auto" => {
                let mut s = netconfig::settings();
                s.dns.clear();
                told("Network", netconfig::set(s));
            }
            "net_save" => self.save_address(),
            "dns_save" => self.save_dns(),

            // Bluetooth: { what, address }.
            "bluetooth" => { system_api::bluetooth_act(&string(&field(&value, "what")), &string(&field(&value, "address"))); }

            // Displays: undone in 15 s unless kept (the shell asks).
            "display_main" => { call("display_main", &[value]); }
            "display_left" => { call("display_move", &[value, VValue::Integer(-1)]); }
            "display_right" => { call("display_move", &[value, VValue::Integer(1)]); }

            // Sound.
            "volume" => crate::drivers::audio::set_volume(n.clamp(0, 100) as u8),
            "volume_by" => {
                let now = crate::drivers::audio::get_volume() as i64;
                crate::drivers::audio::set_volume((now + n).clamp(0, 100) as u8);
            }
            "mute" => crate::drivers::audio::set_muted(!crate::drivers::audio::muted()),

            // The mouse and the touchpad: a speed to have, or to add to it.
            "mouse_speed" | "touchpad_speed" | "mouse_speed_by" | "touchpad_speed_by" => told("Mouse and touchpad", personal::change_pointer(|c| {
                let speed = if what.starts_with("mouse") { &mut c.mouse_speed } else { &mut c.pad_speed };
                let to = if what.ends_with("_by") { *speed as i64 + n } else { n };
                *speed = to.clamp(1, crate::task::pointer::FASTEST as i64) as u8;
            })),
            "wheel_reversed" => told("Mouse and touchpad", personal::change_pointer(|c| c.wheel_reversed = !c.wheel_reversed)),
            "touchpad_page_follows" => told("Mouse and touchpad", personal::change_pointer(|c| c.pad_page_follows = !c.pad_page_follows)),
            "touchpad_tap" => told("Mouse and touchpad", personal::change_pointer(|c| c.pad_tap = !c.pad_tap)),

            // The user's look.
            "theme" | "accent" => {
                let at = personal::choices(what).1 as i64;
                told("Personalise", personal::step_setting(what, n - at));
                shell::look_changed();
            }
            "magnifier" => told("Magnifier", personal::step_setting("magnifier", n)),

            // The user's account.
            "password" => { call("request_password_change", &[]); }
            "my_lock" => {
                let p = call("policy", &[]);
                let own = int(&field(&p, "MY_LOCK_TIMEOUT"));
                let from = if own == 0 { int(&field(&p, "LOCK_IDLE_TIMEOUT")) } else { own };
                call("my_lock_timeout", &[VValue::Integer((from + n).max(60))]);
            }
            "my_lock_default" => { call("my_lock_timeout", &[VValue::Integer(0)]); }
            "signin_add" => { call("request_signin_add", &[value]); }
            "signin_drop" => { call("request_signin_drop", &[value]); }

            // Time and keyboard.
            "set_time" => self.set_time(),
            "time_auto" => { call("time_auto", &[VValue::Boolean(!crate::sys::timezone::auto())]); }
            "rtc_local" => { call("time_rtc_local", &[VValue::Boolean(!crate::sys::timezone::rtc_local())]); }
            "keyboard_signin" => { call("keyboard_signin", &[]); }

            // Apps, disks, the system.
            "browser" => { call("browser_dialog", &[]); }
            // Asked for twice: some uninstallers don't ask.
            "program_remove" => {
                if self.deleting == name {
                    self.deleting.clear();
                    crate::userland::programs::remove(&name);
                } else {
                    self.deleting = name;
                }
            }
            "app_reset" => { call("default_app_reset", &[value]); }
            "online_asks" => crate::net::online::set_asks(!crate::net::online::asks()),
            "online_allow" => crate::net::online::set(&name, Some(true)),
            "online_block" => crate::net::online::set(&name, Some(false)),
            "online_forget" => crate::net::online::set(&name, None),
            "install" => shell::open_app("installer"),
            "mode" => { call("mode_switch", &[]); }
            "power" => {
                if let Some(m) = crate::arch::powermode::Mode::named(&name) {
                    told("Power", crate::arch::powermode::set(m));
                }
            }
            // { on: "battery", what: "screen", by: 1 }
            "idle" => {
                let on = string(&field(&value, "on"));
                if let Some((source, _)) = SOURCES.into_iter().find(|s| s.1 == on) {
                    told("Power", idle::step(source, string(&field(&value, "what")) == "screen", int(&field(&value, "by"))));
                }
            }
            "safe_mode" => { call("restart", &[text("safe")]); }
            "update" => match crate::sys::update::summary().1 {
                "restart" => { call("restart", &[]); }
                next => { call("update_step", &[text(next)]); }
            },
            "update_cancel" => { call("update_step", &[text("cancel")]); }
            "update_test" => { call("update_step", &[text(if crate::sys::update::wants_test() { "test-off" } else { "test-on" })]); }
            "update_back" => { call("update_step", &[text("back")]); }

            // Everyone's accounts and rules (administrators).
            "confirm" => { call("request_elevation", &[]); }
            "guest" => {
                let on = truth(&field(&call("policy", &[]), "LOGIN_GUEST"));
                call("policy_set", &[text("LOGIN_GUEST"), VValue::Boolean(!on)]);
            }
            "steps" => {
                let on = int(&field(&call("policy", &[]), &name)) > 0;
                call("policy_set", &[value, VValue::Integer(!on as i64)]);
            }
            "policy" => {
                let name = field(&value, "name");
                let from = int(&field(&call("policy", &[]), &string(&name)));
                let to = (from + int(&field(&value, "by"))).max(int(&field(&value, "lowest")));
                call("policy_set", &[name, VValue::Integer(to)]);
            }
            "account_new" => {
                self.pick = None;
                self.adding = true;
                self.new_admin = false;
                self.forget_typed();
                self.deleting.clear();
                self.say("new_error", "");
                self.write_all(win);
                win.trigger("show_page", &[]);
                return win.focus("new_name");
            }
            "new_role" => self.new_admin = name == "admin",
            "account_create" if self.adding => {
                match self.create_account() {
                    Ok(said) => {
                        notify(NotifCategory::Success, "Accounts", &said);
                        return self.go(win, "admin");
                    }
                    Err(e) => self.say("new_error", e),
                }
            }
            "account_on" | "account_role" | "account_delete" => self.change_account(what, &name),
            _ => {
                crate::serial_println!("[SETTINGS] nothing does \"{}\"", what);
                return;
            }
        }
        if !matches!(what, "account_delete" | "program_remove") {
            self.deleting.clear();
        }
        self.again(win, true);
    }

    fn change_account(&mut self, what: &str, name: &str) {
        let found = users::USER_DB.lock().find(name).map(|u| (u.enabled, u.role.name() == "admin"));
        let Some((on, admin)) = found else { return };
        match what {
            "account_on" => { call("user_enable", &[text(name), VValue::Boolean(!on)]); }
            "account_role" => { call("user_role", &[text(name), text(if admin { "standard" } else { "admin" })]); }
            // Asked for twice: it can't be undone.
            _ if self.deleting == name => {
                self.deleting.clear();
                call("user_delete", &[text(name)]);
            }
            _ => self.deleting = String::from(name),
        }
    }

    /// What is typed, a new account's password with it, is gone.
    fn forget_typed(&mut self) {
        for s in self.typed.values_mut() {
            wipe_string(s);
        }
        self.typed.clear();
    }

    /// The form was made again (its rows changed): what was typed is put
    /// back.
    fn fill_form(&self, win: &Win) {
        if self.adding {
            for name in ["new_name", "new_password", "new_again"] {
                if let Some(s) = self.typed.get(name) {
                    win.set_field(name, s);
                }
            }
        }
    }

    /// The account the form describes: what to say of it, or why there is
    /// none.
    fn create_account(&mut self) -> Result<String, String> {
        use crate::task::terminal::{account_create, account_prepare_create};
        // They say it as the terminal's USERADD does.
        let plain = |s: &str| {
            let s = s.trim_start_matches("useradd: ");
            let mut c = s.chars();
            c.next().map_or(String::new(), |f| f.to_uppercase().chain(c).collect())
        };
        if self.typed("new_name").is_empty() {
            return Err(String::from("Type a name for the account first"));
        }
        let role = if self.new_admin { "admin" } else { "standard" };
        let (name, role) = account_prepare_create(self.typed("new_name"), Some(role)).map_err(|e| plain(&e))?;
        // (As typed: a password can start or end with a space.)
        let password = self.typed.get("new_password").map_or("", |s| s.as_str());
        if password != self.typed.get("new_again").map_or("", |s| s.as_str()) {
            return Err(String::from("The two passwords aren't the same. Type them again"));
        }
        if password.is_empty() && users::POLICY.lock().min_steps_for(role) > 0 {
            return Err(String::from("This account needs a password (Rules for everyone)"));
        }
        let none = password.is_empty();
        let said = account_create(&name, role, password);
        if users::USER_DB.lock().find(&name).is_none() {
            return Err(plain(said.first().map_or("The account couldn't be made", |s| s.as_str())));
        }
        Ok(if none {
            format!("{} can sign in now, with no password", name)
        } else {
            format!("{} can sign in now, and then chooses a password of their own", name)
        })
    }

    fn typed(&self, name: &str) -> &str {
        self.typed.get(name).map_or("", |s| s.trim())
    }

    fn save_address(&mut self) {
        let ip = self.typed("net_ip");
        let Some(ip) = netconfig::parse_cidr(ip) else {
            return warn("Network", "Type the address like this: 192.168.1.20/24");
        };
        let gateway = match self.typed("net_gateway") {
            "" => None,
            g => match netconfig::parse_ip(g) {
                Some(g) => Some(g),
                None => return warn("Network", "Type the router's address like this: 192.168.1.1"),
            },
        };
        let mut s = netconfig::settings();
        s.mode = netconfig::Mode::Static { ip, gateway };
        told("Network", netconfig::set(s));
    }

    fn save_dns(&mut self) {
        let mut list = Vec::new();
        for a in self.typed("net_dns").split(|c: char| c == ',' || c.is_whitespace()).filter(|a| !a.is_empty()) {
            match netconfig::parse_ip(a) {
                Some(a) => list.push(a),
                None => return warn("Network", "Type DNS servers like this: 1.1.1.1, 8.8.8.8"),
            }
        }
        if list.is_empty() {
            return warn("Network", "Type a DNS server's address first, like 1.1.1.1");
        }
        list.truncate(4);
        let mut s = netconfig::settings();
        s.dns = list;
        told("Network", netconfig::set(s));
    }

    /// The date (2026-12-31) and time (18:30) typed; one left empty stays.
    fn set_time(&mut self) {
        let mut t = shell::wall_clock();
        let numbers = |s: &str, sep: char| -> Option<Vec<u16>> { s.split(sep).map(|n| n.trim().parse().ok()).collect() };
        let (date, time) = (self.typed("date"), self.typed("time"));
        if date.is_empty() && time.is_empty() {
            return warn("Clock", "Type a date like 2026-12-31, a time like 18:30, or both");
        }
        if !date.is_empty() {
            match numbers(date, '-').as_deref() {
                Some(&[y, m, d]) if m <= 12 && d <= 31 => (t.year, t.month, t.day) = (y, m as u8, d as u8),
                _ => return warn("Clock", "Type the date like this: 2026-12-31"),
            }
        }
        if !time.is_empty() {
            match numbers(time, ':').as_deref() {
                Some(&[h, m]) if h < 24 && m < 60 => (t.hour, t.minute, t.second) = (h as u8, m as u8, 0),
                _ => return warn("Clock", "Type the time like this: 18:30"),
            }
        }
        match crate::sys::timezone::set_clock(&t) {
            Ok(()) => {
                notify(NotifCategory::Info, "Clock", "The time is set");
            }
            Err(e) => warn("Clock", e),
        }
    }
}

impl Program for Settings {
    fn opening(&mut self, win: &Win) {
        *LAST.lock() = String::from(self.page);
        self.write_all(win);
    }

    fn event(&mut self, win: &Win, ev: Event) {
        match ev {
            // The user's own script for this window mustn't answer for them.
            Event::Emit(what, value, false) if users_alone(&what, &value) => {
                crate::serial_println!("[SETTINGS] {}: only from what a click runs", what);
            }
            Event::Emit(what, value, _) => self.act(win, &what, value),
            Event::Field { name, text, submitted } => {
                if name == "find" {
                    if let Some(p) = &mut self.pick {
                        p.filter = text;
                        if submitted {
                            // Enter: the only one left.
                            let only = match self.lists.get("choices") {
                                Some(VValue::Array(l)) if l.len() == 1 => Some(int(&field(&l[0], "n")) as usize),
                                _ => None,
                            };
                            if let Some(n) = only {
                                self.choose(win, n);
                            }
                            return;
                        }
                    }
                    let before = (self.now.clone(), self.lists.clone());
                    self.fill_choices();
                    self.show(win, &before);
                    return;
                }
                let save = match name.as_str() {
                    "net_ip" | "net_gateway" => "net_save",
                    "net_dns" => "dns_save",
                    "date" | "time" => "set_time",
                    "new_name" | "new_password" | "new_again" => "account_create",
                    _ => "",
                };
                if let Some(mut old) = self.typed.insert(name, text) {
                    wipe_string(&mut old);
                }
                if submitted && !save.is_empty() {
                    self.act(win, save, VValue::None);
                }
            }
            Event::Key(KeyCode::PageUp) => win.scroll("content", -1, 0),
            Event::Key(KeyCode::PageDown) => win.scroll("content", 1, 0),
            Event::Key(KeyCode::ArrowUp) => win.scroll("content", 0, -crate::gui::ui_runtime::SCROLL_STEP),
            Event::Key(KeyCode::ArrowDown) => win.scroll("content", 0, crate::gui::ui_runtime::SCROLL_STEP),
            Event::Key(KeyCode::Home) => win.scroll("content", -1000, 0),
            Event::Key(KeyCode::End) => win.scroll("content", 1000, 0),
            // Esc: out of a list.
            Event::Char('\u{1b}') if self.pick.is_some() => self.act(win, "back", VValue::None),
            Event::Char('\u{1b}') if self.adding => self.go(win, "admin"),
            _ => {}
        }
    }

    fn closed(&mut self) {
        self.forget_typed();
    }

    fn paint(&mut self, _: &Win, _: &str, _: Rect, _: &ColorPalette) {}

    fn tick(&mut self, win: &Win, ms: u64) -> bool {
        // (A statement of its own: `go` mustn't find it locked.)
        let wanted = WANTED.lock().take();
        if let Some(p) = wanted.as_deref().and_then(page_named) {
            self.go(win, p);
        }
        if let Some(w) = win.width() {
            if (w < NARROW) != self.narrow {
                self.narrow = w < NARROW;
                // The page is made again, its fields empty (but the form's).
                if !self.adding {
                    self.forget_typed();
                }
                win.set("narrow", VValue::Boolean(self.narrow));
                win.trigger("lists_changed", &[]);
                self.fill_form(win);
            }
            let every = if self.page == "bluetooth" && self.pick.is_none() { BLUETOOTH } else { SECOND };
            if ms.wrapping_sub(self.read_ms) >= every {
                self.again(win, ms.wrapping_sub(self.slow_ms) >= SLOW);
            }
        }
        false
    }
}
