//! What Settings' pages read and change beyond accounts (accounts_api.rs):
//! the user's look (gui::personal), Security or Performance Mode, About,
//! Storage and Default apps.
//!
//!   personal()                 the look, as text: theme, accent, wallpaper, position
//!   personal_theme()           the user's theme object, accent in ({} if nobody is signed in)
//!   personal_step(what, delta) the next or previous theme / accent / wallpaper / position
//!   mode()                     "Security" or "Performance"
//!   mode_switch()              to the other (Performance asks an administrator)
//!   about()                    this computer: name, version, processor, memory, display, uptime
//!   storage()                  [{ text }] a line per volume
//!   browser_open()             open the browser, or offer to get one (sys/browser)
//!   browser_dialog()           "Get a browser": what there is, and a newer version
//!   update_step(what)          online updates: "check", "download", "install", "cancel",
//!                              "test-on", "test-off" (test builds), "back" (to the build before one)
//!   power_mode_next()          the next power mode (Efficient, Balanced, Performance)
//!   idle_next(what)            the next choice of "battery screen", "mains sleep", "battery lid"...
//!   default_apps()             [{ ext, app }] the user's choices
//!   default_app_reset(ext)     forget one: what opens it otherwise does again
//!   default_app_text(ext)      what opens .ext without a choice
//!   online_answer(id, allow)   what the user says to on_event ask_online
//!   online_shown(block, allow) the elements that question is answered with:
//!                              they must be on the screen, or a plain one is
//!   online_programs()          [{ name, path, state }] who may go online:
//!                              "allowed", "blocked" or "waiting"
//!   online_set(path, what)     "allow", "block" or "forget" one
//!   online_asks()              is the user asked about new ones?
//!   online_ask(on)             ask, or not
//!                              (those that change something: from a click)
//!   bluetooth()                { present, ready, state, searching, busy, trouble, code, code_name,
//!                              paired: [{ address, name, connected, playing, doing }],
//!                              near: [{ address, name, kind, usable, doing }] }; `doing` is
//!                              "pairing", "connecting" or ""; on_event bluetooth_changed
//!                              when any of it does
//!   bluetooth_do(what, address) "search", "pair", "connect", "disconnect", "forget"; "yes" or
//!                              "no" to a pairing code (those three need no address: "").
//!                              "yes" only from a click
//!   display_mode(n, delta)     display n's (1 the left) next or previous mode
//!   display_main(n)            display n becomes the main one
//!   display_move(n, delta)     display n moves left (-1) or right (1)
//!   display_scale(delta)       the scale (DPI scaling): Automatic, 100%, 200%, 300%
//!   display_keep()             keep the change just made (else undone in 15 s)
//!   display_revert()           undo it now
//!
//! DISPLAY_COUNT, DISPLAY_1 .. DISPLAY_4 (each display, as text),
//! DISPLAY_SIZES (their sizes, for About), DISPLAY_SCALE (the scale, as
//! text) and
//! DISPLAY_CONFIRM (seconds until an unkept change is undone; 0: none) are
//! kept current by the kernel (`display_globals`), as are UPDATE_1 to
//! UPDATE_3 (what online updates have to say, in lines) and UPDATE_NEXT (what the button does next),
//! POWER_MODE (arch/powermode.rs), IDLE_... (sys/idle.rs), UPDATE_TEST (test builds are on) and UPDATE_BACK (the build that can be gone
//! back to, or "").

use alloc::collections::BTreeMap;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use crate::vsh::vsh_lang::{CallArg, VValue};

fn s(v: &str) -> VValue {
    VValue::String(String::from(v))
}

/// Bluetooth as scripts see it (drivers/usb/bt.rs).
pub fn bluetooth() -> BTreeMap<String, VValue> {
    use crate::drivers::usb::bt::{self, Doing};
    fn object(items: Vec<(&str, VValue)>) -> VValue {
        VValue::Object(items.into_iter().map(|(k, v)| (String::from(k), v)).collect())
    }
    let doing = |d: Option<Doing>| s(match d {
        Some(Doing::Pairing) => "pairing",
        Some(Doing::Connecting) => "connecting",
        None => "",
    });
    let view = bt::view();
    let mut o = BTreeMap::new();
    let mut put = |k: &str, v: VValue| {
        o.insert(String::from(k), v);
    };
    put("present", VValue::Boolean(view.is_some()));
    let v = view.unwrap_or(bt::View {
        ready: false,
        state: String::from("VEILOS found no Bluetooth adapter in this PC"),
        searching: false,
        busy: false,
        trouble: String::new(),
        code: None,
        paired: Vec::new(),
        near: Vec::new(),
    });
    put("ready", VValue::Boolean(v.ready));
    put("state", VValue::String(v.state));
    put("searching", VValue::Boolean(v.searching));
    put("busy", VValue::Boolean(v.busy));
    put("trouble", VValue::String(v.trouble));
    let (name, code) = v.code.unwrap_or_default();
    put("code_name", VValue::String(name));
    put("code", VValue::String(code));
    put("paired", VValue::Array(v.paired.into_iter().map(|d| object(alloc::vec![
        ("address", VValue::String(d.addr)),
        ("name", VValue::String(d.name)),
        ("connected", VValue::Boolean(d.connected)),
        ("playing", VValue::Boolean(d.playing)),
        ("doing", doing(d.doing)),
    ])).collect()));
    put("near", VValue::Array(v.near.into_iter().map(|d| object(alloc::vec![
        ("address", VValue::String(d.addr)),
        ("name", VValue::String(d.name)),
        ("kind", s(d.kind)),
        ("usable", VValue::Boolean(d.usable)),
        ("doing", doing(d.doing)),
    ])).collect()));
    o
}

/// 1.5 GB, 512 MB, 12 KB, as Windows writes sizes (1024s).
pub fn size_text(b: u64) -> String {
    const UNITS: [&str; 5] = ["bytes", "KB", "MB", "GB", "TB"];
    let mut v = b as f64;
    let mut u = 0;
    while v >= 1024.0 && u < UNITS.len() - 1 {
        v /= 1024.0;
        u += 1;
    }
    if u == 0 {
        format!("{} bytes", b)
    } else if v < 10.0 {
        let tenths = (v * 10.0 + 0.5) as u64;
        format!("{}.{} {}", tenths / 10, tenths % 10, UNITS[u])
    } else {
        format!("{} {}", (v + 0.5) as u64, UNITS[u])
    }
}

/// The processor's own name (CPUID 0x80000002-4), or its vendor.
fn cpu_name() -> String {
    use core::arch::x86_64::__cpuid;
    let max = __cpuid(0x8000_0000).eax;
    let mut bytes: Vec<u8> = Vec::new();
    if max >= 0x8000_0004 {
        for leaf in 0x8000_0002u32..=0x8000_0004 {
            let r = __cpuid(leaf);
            for w in [r.eax, r.ebx, r.ecx, r.edx] {
                bytes.extend_from_slice(&w.to_le_bytes());
            }
        }
    }
    let name: String = String::from_utf8_lossy(&bytes).trim_matches(|c: char| c == '\0' || c.is_whitespace()).into();
    if !name.is_empty() {
        // Collapse the runs of spaces some processors pad with.
        return name.split_whitespace().collect::<Vec<_>>().join(" ");
    }
    let r = __cpuid(0);
    let mut v = Vec::new();
    for w in [r.ebx, r.edx, r.ecx] {
        v.extend_from_slice(&w.to_le_bytes());
    }
    String::from_utf8_lossy(&v).into()
}

fn about() -> VValue {
    let mut o = BTreeMap::new();
    o.insert(String::from("version"), VValue::String(format!("VEILOS {}", crate::sys::update::version())));
    let cpus = crate::arch::smp::CPU_ONLINE.load(core::sync::atomic::Ordering::Acquire).count_ones();
    o.insert(String::from("processor"), VValue::String(format!("{} ({} CPU{})", cpu_name(), cpus, if cpus == 1 { "" } else { "s" })));
    let ram = crate::mm::memory::total_frame_count() as u64 * 4096;
    let free = crate::mm::memory::available_frame_count() as u64 * 4096;
    o.insert(String::from("memory"), VValue::String(format!("{} ({} free)", size_text(ram), size_text(free))));
    // Each display (Settings' Display rows have the details).
    let heads = crate::gfx::graphics::heads_info();
    let shown: Vec<String> = heads.iter().map(|h| format!("{} x {}", h.width, h.height)).collect();
    o.insert(String::from("display"), VValue::String(if shown.is_empty() {
        format!("{} x {}", crate::gui::ui::screen_w(), crate::gui::ui::screen_h())
    } else {
        shown.join(" + ")
    }));
    let secs = crate::arch::interrupts::TICKS.load(core::sync::atomic::Ordering::Relaxed) / 1000;
    let up = if secs >= 86_400 {
        format!("{} d {} h {} min", secs / 86_400, secs / 3600 % 24, secs / 60 % 60)
    } else {
        format!("{} h {} min", secs / 3600, secs / 60 % 60)
    };
    o.insert(String::from("uptime"), VValue::String(up));
    VValue::Object(o)
}

fn storage() -> VValue {
    let vols = crate::fs::vfs::VFS.volumes();
    let list = vols.iter().filter(|v| !crate::fs::block::is_startup_volume(&v.path)).map(|v| {
        let ro = if v.read_only { ", read-only" } else { "" };
        let text = match (v.total, v.free) {
            (Some(t), Some(f)) => format!("{}  {}, {} free of {}{}", v.path, v.fs, size_text(f), size_text(t), ro),
            (Some(t), None) => format!("{}  {}, {}{}", v.path, v.fs, size_text(t), ro),
            _ => format!("{}  {}{}", v.path, v.fs, ro),
        };
        let mut o = BTreeMap::new();
        o.insert(String::from("text"), VValue::String(text));
        // How full, 0-100 (none known: -1).
        let used = match (v.total, v.free) {
            (Some(t), Some(f)) if t > 0 => ((t.saturating_sub(f)) * 100 / t) as i64,
            _ => -1,
        };
        o.insert(String::from("used_pct"), VValue::Integer(used));
        VValue::Object(o)
    }).collect();
    VValue::Array(list)
}

fn mode() -> &'static str {
    match crate::security::policy::POLICY.lock().get_mode() {
        crate::security::policy::PolicyMode::Security => "Security",
        crate::security::policy::PolicyMode::Performance => "Performance",
    }
}

fn warn(title: &str, e: &str) -> VValue {
    crate::gui::desktop::notify(crate::gui::desktop::NotifCategory::Warning, title, e);
    VValue::Boolean(false)
}

/// What a Bluetooth button does (bt::act); why it can't is a notification.
pub fn bluetooth_act(what: &str, address: &str) -> bool {
    let done = crate::drivers::usb::bt::act(what, address);
    if let Err(e) = &done {
        crate::gui::desktop::notify(crate::gui::desktop::NotifCategory::Warning, "Bluetooth", e);
    }
    done.is_ok()
}

pub fn host_call(name: &str, args: &[CallArg]) -> Option<Result<VValue, String>> {
    let one_str = |what: &str| -> Result<String, String> {
        match args {
            [CallArg { value: VValue::String(v), .. }] => Ok(v.clone()),
            _ => Err(format!("{}(text): expected one string", what)),
        }
    };
    Some(match name {
        "personal" => Ok(VValue::Object(crate::gui::personal::describe())),
        // An empty object when there's none to apply (nobody signed in, or
        // the theme couldn't be read: said in a notification).
        "personal_theme" => match crate::gui::personal::theme_for_user() {
            None => Ok(VValue::Object(BTreeMap::new())),
            Some(Ok(o)) => Ok(VValue::Object(o)),
            Some(Err(e)) => {
                crate::gui::desktop::notify(crate::gui::desktop::NotifCategory::Warning, "Theme", &e);
                Ok(VValue::Object(BTreeMap::new()))
            }
        },
        "personal_step" => match args {
            [CallArg { value: VValue::String(what), .. }, CallArg { value: VValue::Integer(d), .. }] => {
                match crate::gui::personal::step_setting(what, *d) {
                    Ok(()) => Ok(VValue::Boolean(true)),
                    Err(e) => Ok(warn("Personalise", e)),
                }
            }
            _ => Err(String::from("personal_step(what, delta): expected a string and a number")),
        },
        "mode" => Ok(s(mode())),
        "mode_switch" => {
            let before = mode();
            crate::userland::apps::toggle_policy_mode();
            Ok(VValue::Boolean(mode() != before))
        }
        "power_mode_next" => {
            use crate::arch::powermode::{mode, set, MODES};
            Ok(match set(MODES[(mode() as usize + 1) % MODES.len()]) {
                Ok(()) => VValue::Boolean(true),
                Err(e) => warn("Power", e),
            })
        }
        "idle_next" => one_str("idle_next").map(|what| {
            use crate::sys::idle::{plan, rules, set, step, Source, LIDS};
            let (on, what) = what.split_once(' ').unwrap_or(("mains", &what));
            let source = if on == "battery" { Source::Battery } else { Source::Mains };
            let now = plan(source);
            let done = match what {
                "lid" => set(source, |c| c.lid = Some(LIDS[(now.lid as usize + 1) % LIDS.len()])),
                // Past never, round to the shortest.
                _ => step(source, what == "screen", if (if what == "screen" { now.screen } else { now.sleep }) == 0 { -(rules::MINUTES.len() as i64) } else { 1 }),
            };
            done.map_or_else(|e| warn("Power", e), |()| VValue::Boolean(true))
        }),
        "about" => Ok(about()),
        "storage" => Ok(storage()),
        "update_step" => one_str("update_step").map(|what| match crate::sys::update::step(&what) {
            Ok(()) => VValue::Boolean(true),
            Err(e) => warn("Update", &e),
        }),
        // The browser (sys/browser): open it, or offer to get one; and its
        // dialog.
        "browser_open" => {
            crate::sys::browser::start();
            Ok(VValue::None)
        }
        "browser_dialog" => {
            crate::sys::browser::show();
            Ok(VValue::None)
        }
        "default_apps" => {
            let list = crate::gui::open_with::choices().into_iter().map(|(ext, app)| {
                let mut o = BTreeMap::new();
                o.insert(String::from("ext"), VValue::String(ext));
                o.insert(String::from("app"), VValue::String(app));
                VValue::Object(o)
            }).collect();
            Ok(VValue::Array(list))
        }
        "display_mode" | "display_move" => match args {
            [CallArg { value: VValue::Integer(n), .. }, CallArg { value: VValue::Integer(d), .. }] => {
                let r = if name == "display_mode" {
                    crate::gfx::graphics::step_mode(*n as usize, *d)
                } else {
                    crate::gfx::graphics::move_head(*n as usize, *d)
                };
                Ok(match r {
                    Ok(()) => VValue::Boolean(true),
                    Err(e) => warn("Display", e),
                })
            }
            _ => Err(format!("{}(display, delta): expected two numbers", name)),
        },
        "display_scale" => match args {
            [CallArg { value: VValue::Integer(d), .. }] => Ok(match crate::gfx::graphics::step_scale(*d) {
                Ok(()) => VValue::Boolean(true),
                Err(e) => warn("Display", e),
            }),
            _ => Err(String::from("display_scale(delta): expected a number")),
        },
        "display_main" => match args {
            [CallArg { value: VValue::Integer(n), .. }] => Ok(match crate::gfx::graphics::make_main(*n as usize) {
                Ok(()) => VValue::Boolean(true),
                Err(e) => warn("Display", e),
            }),
            _ => Err(String::from("display_main(display): expected a number")),
        },
        "display_keep" => Ok(match crate::gfx::graphics::keep() {
            Ok(()) => VValue::Boolean(true),
            Err(e) => warn("Display", e),
        }),
        "display_revert" => {
            crate::gfx::graphics::revert();
            Ok(VValue::Boolean(true))
        }
        "online_programs" => {
            use crate::net::online;
            Ok(VValue::Array(online::programs().into_iter().map(|k| {
                let mut o = BTreeMap::new();
                let state = match k.allow { Some(true) => "allowed", Some(false) => "blocked", None => "waiting" };
                for (key, v) in [("name", k.name), ("path", k.path), ("state", String::from(state))] {
                    o.insert(String::from(key), VValue::String(v));
                }
                VValue::Object(o)
            }).collect()))
        }
        "online_asks" => Ok(VValue::Boolean(crate::net::online::asks())),
        "online_answer" | "online_set" | "online_ask" if !crate::vsh::shell::user_clicked() => {
            Err(format!("{}(): only from what a click runs", name))
        }
        "bluetooth_do" if matches!(args.first(), Some(CallArg { value: VValue::String(what), .. }) if what == "yes")
            && !crate::vsh::shell::user_clicked() =>
        {
            Err(String::from("bluetooth_do(\"yes\"): only from what a click runs"))
        }
        "online_answer" => match args {
            [CallArg { value: VValue::Integer(id), .. }, CallArg { value: VValue::Boolean(allow), .. }] => {
                crate::net::online::answer(*id as u32, *allow);
                Ok(VValue::None)
            }
            _ => Err(String::from("online_answer(id, allow): expected a number and true or false")),
        },
        "online_set" => match args {
            [CallArg { value: VValue::String(path), .. }, CallArg { value: VValue::String(what), .. }] => {
                let allow = match what.as_str() { "allow" => Some(true), "block" => Some(false), _ => None };
                crate::net::online::set(path, allow);
                Ok(VValue::None)
            }
            _ => Err(String::from("online_set(path, what): expected two strings")),
        },
        "online_ask" => match args {
            [CallArg { value: VValue::Boolean(on), .. }] => {
                crate::net::online::set_asks(*on);
                Ok(VValue::None)
            }
            _ => Err(String::from("online_ask(on): expected true or false")),
        },
        "bluetooth" => Ok(VValue::Object(bluetooth())),
        "bluetooth_do" => match args {
            [CallArg { value: VValue::String(what), .. }, CallArg { value: VValue::String(address), .. }] => {
                Ok(VValue::Boolean(bluetooth_act(what, address)))
            }
            _ => Err(String::from("bluetooth_do(what, address): expected two strings")),
        },
        "default_app_reset" => one_str("default_app_reset").map(|ext| VValue::Boolean(crate::gui::open_with::forget_choice(&ext))),
        "default_app_text" => one_str("default_app_text").map(|ext| {
            VValue::String(crate::gui::open_with::default_for(&ext).unwrap_or_else(|| String::from("asks")))
        }),
        _ => return None,
    })
}

/// How display `h` reads in Settings.
pub fn display_text(n: usize, h: &crate::gfx::graphics::HeadInfo) -> String {
    let mut t = format!("Display {}: {} x {}", n, h.width, h.height);
    if h.main {
        t.push_str(", main");
    }
    if h.fixed.is_some() {
        t.push_str(" (fixed)");
    }
    t
}

/// `text` in lines of at most `max` characters, broken between words.
pub fn lines_of(text: &str, max: usize) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for w in text.split_whitespace() {
        match out.last_mut() {
            Some(l) if l.chars().count() + 1 + w.chars().count() <= max => {
                l.push(' ');
                l.push_str(w);
            }
            _ => out.push(String::from(w)),
        }
    }
    out
}

/// The Display page's globals, when the displays changed or a second went
/// by (the countdown).
pub fn display_globals(eng: &mut crate::vsh::vscript::VScriptEngine, now_ms: u64) {
    use core::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
    static SEEN_GEN: AtomicUsize = AtomicUsize::new(usize::MAX);
    static SEEN_SEC: AtomicU64 = AtomicU64::new(u64::MAX);
    let changes = crate::gfx::graphics::generation();
    let sec = now_ms / 1000;
    let same_gen = SEEN_GEN.swap(changes, Ordering::Relaxed) == changes;
    let same_sec = SEEN_SEC.swap(sec, Ordering::Relaxed) == sec;
    if same_gen && same_sec {
        return;
    }
    let heads = crate::gfx::graphics::heads_info();
    eng.set_global("DISPLAY_COUNT", VValue::Integer(heads.len() as i64));
    for n in 1..=4 {
        let t = heads.get(n - 1).map_or(String::new(), |h| display_text(n, h));
        eng.set_global(&format!("DISPLAY_{}", n), VValue::String(t));
    }
    let sizes: Vec<String> = heads.iter().map(|h| format!("{} x {}", h.width, h.height)).collect();
    eng.set_global("DISPLAY_SIZES", VValue::String(sizes.join(" + ")));
    let (pct, auto, recommended, max) = crate::gfx::graphics::scale_info();
    let scale = if auto {
        format!("{}% (automatic)", pct)
    } else if pct == recommended {
        format!("{}% (recommended)", pct)
    } else {
        format!("{}% (recommended: {}%)", pct, recommended)
    };
    let scale = if max <= 100 { format!("{}; this display is too small for more", scale) } else { scale };
    eng.set_global("DISPLAY_SCALE", VValue::String(scale));
    let left = crate::gfx::graphics::confirm_left(now_ms).unwrap_or(0);
    eng.set_global("DISPLAY_CONFIRM", VValue::Integer(left as i64));
    let (text, next) = crate::sys::update::summary();
    let mut lines = lines_of(&text, 62).into_iter();
    for name in ["UPDATE_1", "UPDATE_2", "UPDATE_3"] {
        eng.set_global(name, VValue::String(lines.next().unwrap_or_default()));
    }
    eng.set_global("UPDATE_NEXT", s(next));
    eng.set_global("UPDATE_TEST", VValue::Boolean(crate::sys::update::wants_test()));
    // Asked for already: the button is Restart now.
    let back = if next == "restart" { None } else { crate::sys::update::previous() };
    eng.set_global("UPDATE_BACK", VValue::String(back.unwrap_or_default()));
    eng.set_global("POWER_MODE", s(crate::arch::powermode::mode().name()));
    {
        use crate::sys::idle::{self, rules::words, Source};
        eng.set_global("IDLE_LAPTOP", VValue::Boolean(idle::laptop()));
        for (source, screen, sleep, lid) in [(Source::Battery, "IDLE_SCREEN_B", "IDLE_SLEEP_B", "IDLE_LID_B"), (Source::Mains, "IDLE_SCREEN", "IDLE_SLEEP", "IDLE_LID")] {
            let p = idle::plan(source);
            eng.set_global(screen, VValue::String(words(p.screen)));
            eng.set_global(sleep, VValue::String(words(p.sleep)));
            eng.set_global(lid, s(p.lid.name()));
        }
    }
    eng.set_global("BROWSER_LABEL", s(crate::sys::browser::label()));
    eng.set_global("BROWSER_PICTURE", s(crate::sys::browser::picture()));
    let mut lines = lines_of(&crate::sys::browser::summary(), 62).into_iter();
    for name in ["BROWSER_1", "BROWSER_2"] {
        eng.set_global(name, VValue::String(lines.next().unwrap_or_default()));
    }
}
