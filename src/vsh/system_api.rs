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
//!   default_apps()             [{ ext, app }] the user's choices
//!   default_app_reset(ext)     forget one: what opens it otherwise does again
//!   default_app_text(ext)      what opens .ext without a choice

use alloc::collections::BTreeMap;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use crate::vsh::vsh_lang::{CallArg, VValue};

fn s(v: &str) -> VValue {
    VValue::String(String::from(v))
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
    o.insert(String::from("version"), VValue::String(format!("VEILOS {} ({})", env!("VEILOS_COMMIT"), env!("VEILOS_DATE"))));
    let cpus = crate::arch::smp::CPU_ONLINE.load(core::sync::atomic::Ordering::Acquire).count_ones();
    o.insert(String::from("processor"), VValue::String(format!("{} ({} CPU{})", cpu_name(), cpus, if cpus == 1 { "" } else { "s" })));
    let ram = crate::mm::memory::total_frame_count() as u64 * 4096;
    let free = crate::mm::memory::free_frame_count() as u64 * 4096;
    o.insert(String::from("memory"), VValue::String(format!("{} ({} free)", size_text(ram), size_text(free))));
    o.insert(String::from("display"), VValue::String(format!("{} x {}", crate::gui::ui::screen_w(), crate::gui::ui::screen_h())));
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
    let list = vols.iter().map(|v| {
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
        "about" => Ok(about()),
        "storage" => Ok(storage()),
        "default_apps" => {
            let list = crate::gui::open_with::choices().into_iter().map(|(ext, app)| {
                let mut o = BTreeMap::new();
                o.insert(String::from("ext"), VValue::String(ext));
                o.insert(String::from("app"), VValue::String(app));
                VValue::Object(o)
            }).collect();
            Ok(VValue::Array(list))
        }
        "default_app_reset" => one_str("default_app_reset").map(|ext| VValue::Boolean(crate::gui::open_with::forget_choice(&ext))),
        "default_app_text" => one_str("default_app_text").map(|ext| {
            VValue::String(crate::gui::open_with::default_for(&ext).unwrap_or_else(|| String::from("asks")))
        }),
        _ => return None,
    })
}
