// -----| VEILOS Scripting Engine (kernel glue) |-----
//
// The VSH language itself lives in vsh_lang.rs (pure, unit tested). This file
// connects it to the kernel:
//   * GLOBAL_ENGINE           - the one shared interpreter
//   * KernelHost              - implements `set NAME = value`, `print`, `import`
//   * VScriptEngine           - thin wrapper that keeps the old public API
//                               (execute, trigger_event, variables) and adds
//                               named loading (hot reload) and payload events.
//
// Behaviour changes versus the old engine (all deliberate, all reported as
// script errors instead of being silently ignored):
//   * `set` with an unknown name, wrong type or invalid value is an error.
//   * undefined variables and assignment to undeclared variables are errors.
//   * `set` values are stored, so scripts can read them back (THEME[accent]).
//
// Element functions (add, destroy, ref[...], time, launch, focus_window,
// toggle_window, lock_session, shutdown, restart) are implemented in shell.rs.

use alloc::collections::BTreeMap;
use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;
use core::ops::{Deref, DerefMut};
use spin::Mutex;

use crate::gui::desktop::{notify, NotifCategory};
use crate::gfx::graphics::Color;
use crate::gui::gui_toolkit::{ColorPalette, ACTIVE_THEME};
use crate::vsh::vsh_lang::{CallArg, Handler, Host, Interp};

pub use crate::vsh::vsh_lang::VValue;

lazy_static::lazy_static! {
    pub static ref GLOBAL_ENGINE: Mutex<VScriptEngine> = Mutex::new(VScriptEngine::new());
}

// =====================================================================
// -----| engine wrapper |-----
// =====================================================================

pub struct VScriptEngine {
    interp: Interp,
}

// `eng.variables`, `eng.get_global(..)`, `eng.unload(..)` keep working through
// the wrapper.
impl Deref for VScriptEngine {
    type Target = Interp;
    fn deref(&self) -> &Interp { &self.interp }
}

impl DerefMut for VScriptEngine {
    fn deref_mut(&mut self) -> &mut Interp { &mut self.interp }
}

impl VScriptEngine {
    pub fn new() -> Self {
        Self { interp: Interp::new() }
    }

    /// Run a script under an anonymous id (terminal `VSH` command).
    /// Handlers it registers accumulate, exactly like the old engine.
    /// Returns error lines (empty = success).
    pub fn execute(&mut self, script: &str) -> Vec<String> {
        let mut host = KernelHost;
        self.interp.run_anonymous(script, &mut host)
    }

    /// Load or hot-reload a named script (e.g. "/config.vsh"). Loading the
    /// same name again replaces its functions, handlers, globals and imports
    /// instead of duplicating them; a script that fails to parse leaves the
    /// previous version untouched.
    pub fn execute_named(&mut self, source: &str, script: &str) -> Vec<String> {
        let mut host = KernelHost;
        self.interp.load(source, script, &mut host)
    }

    /// Fire an event with string filters only (key_event, start, ...).
    pub fn trigger_event(
        &mut self,
        event_name: &str,
        filters_in: Option<&BTreeMap<String, String>>,
    ) -> Vec<String> {
        self.trigger_event_with(event_name, filters_in, &BTreeMap::new())
    }

    /// Fire an event that also carries values for `on_event name(a, b)`
    /// bindings (window_opened(id, title), ...).
    pub fn trigger_event_with(
        &mut self,
        event_name: &str,
        filters_in: Option<&BTreeMap<String, String>>,
        payload: &BTreeMap<String, VValue>,
    ) -> Vec<String> {
        let mut host = KernelHost;
        self.interp.trigger(event_name, filters_in, payload, &mut host)
    }

    /// Fire an event only for the handlers one script registered (shell reload).
    pub fn trigger_source(&mut self, source: &str, event_name: &str) -> Vec<String> {
        let mut host = KernelHost;
        self.interp.trigger_source(source, event_name, &BTreeMap::new(), &mut host)
    }

    /// Run a handler packaged with an element (click, hover, ...).
    pub fn run_handler(&mut self, handler: &Handler, args: Vec<VValue>) -> Result<(), String> {
        let mut host = KernelHost;
        self.interp.run_handler(handler, args, &mut host)
    }
}

// =====================================================================
// -----| host: what scripts may ask the kernel to do |-----
// =====================================================================

struct KernelHost;

impl Host for KernelHost {
    fn set_system(&mut self, name: &str, value: &VValue) -> Result<(), String> {
        apply_system_setting(name, value)
    }

    fn call(&mut self, name: &str, args: &[CallArg]) -> Option<Result<VValue, String>> {
        match name {
            "print" => {
                let mut out = String::new();
                for (i, a) in args.iter().enumerate() {
                    if i > 0 { out.push(' '); }
                    out.push_str(&a.value.to_display());
                }
                notify(NotifCategory::Info, "VScript", &out);
                Some(Ok(VValue::None))
            }
            // Accounts, policy, file owners (accounts_api.rs), then time,
            // launch, focus_window, toggle_window, lock_session, shutdown,
            // restart, destroy.
            _ => crate::vsh::accounts_api::host_call(name, args)
                .or_else(|| crate::vsh::system_api::host_call(name, args))
                .or_else(|| crate::vsh::shell::host_call(name, args)),
        }
    }

    fn add_element(
        &mut self,
        kind: &str,
        def: &crate::vsh::vsh_lang::ElementDef,
        named: &[CallArg],
        snapshot: &[(String, Result<VValue, String>)],
    ) -> Result<VValue, String> {
        crate::vsh::shell::host_add(kind, def, named, snapshot)
    }

    fn element_prop(&mut self, id: u32, key: &str) -> Result<VValue, String> {
        crate::vsh::shell::host_prop(id, key)
    }

    fn is_element_kind(&self, kind: &str) -> bool {
        crate::vsh::shell::host_is_kind(kind)
    }

    fn snapshot_key(&self, key: &str) -> bool {
        crate::gui::ui_runtime::is_snapshot_key(key)
    }

    /// `import "/path.vsh"`.
    ///
    /// The VFS mount-table lock is only held while resolving a path (never
    /// across I/O or while the caller holds other locks), so this can't
    /// deadlock against the engine lock the way the old long-held VFS lock
    /// could.
    fn read_file(&mut self, path: &str) -> Result<String, String> {
        if let Some(text) = crate::sys::recovery::builtin_file(path) {
            return Ok(text);
        }
        may_read(path)?;
        let bytes = match crate::fs::vfs::VFS.read_file(path) {
            Ok(b) => b,
            Err(_) => return Err(format!("cannot read '{}'", path)),
        };
        match core::str::from_utf8(&bytes) {
            Ok(s) => Ok(s.to_string()),
            Err(_) => Err(String::from("file is not valid UTF-8")),
        }
    }
}

// =====================================================================
// -----| `set NAME = value` system settings |-----
// =====================================================================

/// A script reaches files as the signed-in user (with nobody signed in,
/// the system: /config.vsh).
fn may_read(path: &str) -> Result<(), String> {
    if crate::security::access::user_may_quiet(path, crate::security::access::Op::Read) {
        Ok(())
    } else {
        Err(format!("'{}': permission denied", path))
    }
}

fn want_str<'a>(name: &str, v: &'a VValue) -> Result<&'a str, String> {
    match v {
        VValue::String(s) => Ok(s.as_str()),
        other => Err(format!("{} expects a string, got {}", name, other.type_name())),
    }
}

fn want_bool(name: &str, v: &VValue) -> Result<bool, String> {
    match v {
        VValue::Boolean(b) => Ok(*b),
        other => Err(format!("{} expects true or false, got {}", name, other.type_name())),
    }
}

fn want_int(name: &str, v: &VValue, min: i64, max: i64) -> Result<i64, String> {
    match v {
        VValue::Integer(i) | VValue::IndexVar(i) => {
            if *i < min || *i > max {
                Err(format!("{} must be between {} and {}, got {}", name, min, max, i))
            } else {
                Ok(*i)
            }
        }
        other => Err(format!("{} expects a whole number, got {}", name, other.type_name())),
    }
}

fn want_int_list(name: &str, v: &VValue, min: i64, max: i64) -> Result<Vec<u32>, String> {
    match v {
        VValue::Array(items) if !items.is_empty() => {
            let mut out = Vec::new();
            for it in items {
                out.push(want_int(name, it, min, max)? as u32);
            }
            Ok(out)
        }
        VValue::Array(_) => Err(format!("{} must not be an empty list", name)),
        other => Err(format!("{} expects a list of numbers, got {}", name, other.type_name())),
    }
}

fn apply_system_setting(name: &str, v: &VValue) -> Result<(), String> {
    // Account policy (LOCK_IDLE_TIMEOUT, LOGIN_*, ...): users::policy_set,
    // with the signed-in user's rights.
    if let Some(r) = crate::vsh::accounts_api::set_policy_setting(name, v) {
        return r;
    }
    match name {
        "THEME" => match v {
            VValue::Object(obj) => apply_theme_object(obj),
            other => Err(format!("THEME expects an object, got {}", other.type_name())),
        },
        // What windows, buttons and boxes look like (gui::look): over what's
        // in use, /LOOK.VSH's.
        "LOOK" => match v {
            VValue::Object(obj) => crate::gui::look::apply(obj),
            other => Err(format!("LOOK expects an object, got {}", other.type_name())),
        },
        "SHELL" => {
            // `set SHELL = "/SHELL.VSH";` starts the VSH shell once this script finishes.
            let s = want_str(name, v)?;
            if !s.starts_with('/') {
                return Err(format!("SHELL expects an absolute path such as \"/SHELL.VSH\", got '{}'", s));
            }
            crate::vsh::shell::request_start(s);
            Ok(())
        }
        "DESKTOP_DIR" => {
            let s = want_str(name, v)?;
            may_read(s)?;
            crate::gui::desktop::DESKTOP_BG.lock().set_desktop_dir(s);
            Ok(())
        }
        "WALLPAPER_PATH" => {
            let s = want_str(name, v)?;
            may_read(s)?;
            let shown = {
                let mut bg = crate::gui::desktop::DESKTOP_BG.lock();
                bg.set_wallpaper(s);
                bg.current_wallpaper()
            };
            // Set while nobody is signed in: the system's (gui::personal).
            if let Some(path) = shown {
                crate::gui::personal::note_wallpaper(&path);
            }
            Ok(())
        }
        "WALLPAPER_POSITION" => {
            let s = want_str(name, v)?;
            match s.to_uppercase().as_str() {
                "STRETCH" | "CENTER" | "TILE" | "CROP" | "BASIC" | "WINDOW_FIT" | "WINDOW_CENTER" => {}
                _ => return Err(format!(
                    "unknown wallpaper position '{}' (STRETCH, CENTER, TILE, CROP, BASIC, WINDOW_FIT, WINDOW_CENTER)", s
                )),
            }
            crate::gui::desktop::DESKTOP_BG.lock().set_wallpaper_position(s);
            crate::gui::personal::note_position(&s.to_uppercase());
            Ok(())
        }
        "WINDOW_TILES" => {
            let l = want_int_list(name, v, 1, 64)?;
            if l.len() != 2 {
                return Err(format!("WINDOW_TILES expects (columns, rows), got {} value(s)", l.len()));
            }
            crate::gui::desktop::DESKTOP_WM.lock().window_tiles = (l[0], l[1]);
            Ok(())
        }
        "WINDOW_TILE_SIZE_RATIO" => {
            match v {
                VValue::Array(parts) if parts.len() == 2 => {
                    let rx = want_int_list("WINDOW_TILE_SIZE_RATIO", &parts[0], 1, 1000)?;
                    let ry = want_int_list("WINDOW_TILE_SIZE_RATIO", &parts[1], 1, 1000)?;
                    let mut wm = crate::gui::desktop::DESKTOP_WM.lock();
                    wm.window_tile_size_ratio_x = rx;
                    wm.window_tile_size_ratio_y = ry;
                    Ok(())
                }
                _ => Err(String::from("WINDOW_TILE_SIZE_RATIO expects ([x ratios], [y ratios])")),
            }
        }
        "WINDOW_SNAP" => {
            let s = want_str(name, v)?;
            let snap = match s.to_uppercase().as_str() {
                "OFF" => crate::gui::desktop::WindowSnapMode::Off,
                "MAGNETIC" => crate::gui::desktop::WindowSnapMode::Magnetic,
                "STICKY" => crate::gui::desktop::WindowSnapMode::Sticky,
                "SLIPPERY" => crate::gui::desktop::WindowSnapMode::Slippery,
                _ => return Err(format!("unknown snap mode '{}' (OFF, MAGNETIC, STICKY, SLIPPERY)", s)),
            };
            crate::gui::desktop::DESKTOP_WM.lock().window_snap = snap;
            Ok(())
        }
        "WINDOW_STACK" => {
            let b = want_bool(name, v)?;
            crate::gui::desktop::DESKTOP_WM.lock().window_stack = b;
            Ok(())
        }
        "CLIPBOARD_CHANNELS_DEFAULT" => {
            let s = want_str(name, v)?;
            match crate::gui::clipboard::ClipboardChannel::from_str(s) {
                Some(ch) => {
                    crate::gui::clipboard::CLIPBOARD.lock().active_channel = ch;
                    Ok(())
                }
                None => Err(format!("unknown clipboard channel '{}'", s)),
            }
        }
        "CLIPBOARD_STORAGE_DEFAULT" => {
            let s = want_str(name, v)?;
            match crate::gui::clipboard::ClipboardStorage::from_str(s) {
                Some(st) => {
                    crate::gui::clipboard::CLIPBOARD.lock().default_storage = st;
                    Ok(())
                }
                None => Err(format!("unknown clipboard storage '{}'", s)),
            }
        }
        "CLIPBOARD_LOG_SIZE" => {
            let n = want_int(name, v, 0, 1_000_000)?;
            crate::gui::clipboard::CLIPBOARD.lock().max_history = n as usize;
            Ok(())
        }
        "CLIPBOARD_LOCATION" => {
            let s = want_str(name, v)?;
            let mut c = crate::gui::clipboard::CLIPBOARD.lock();
            c.storage_path = s.to_string();
            // Reload history since the path changed.
            c.load_persisted();
            Ok(())
        }
        "CLIPBOARD_FILE_SIZE_LIMIT" => {
            let n = want_int(name, v, 0, i64::MAX)?;
            crate::gui::clipboard::CLIPBOARD.lock().file_size_limit = n as usize;
            Ok(())
        }
        "CLIPBOARD_MAX_SIZE" => {
            let n = want_int(name, v, 0, i64::MAX)?;
            crate::gui::clipboard::CLIPBOARD.lock().max_entry_size = n as usize;
            Ok(())
        }
        other => Err(format!("unknown system setting '{}'", other)),
    }
}

// =====================================================================
// -----| THEME |-----
// =====================================================================

pub fn theme_color(key: &str, v: &VValue) -> Result<Color, String> {
    match v {
        // The palette has no alpha channel yet; alpha is dropped here.
        VValue::Color(c) => Ok(Color { r: c.r, g: c.g, b: c.b }),
        VValue::String(s) if s.len() == 7 && s.starts_with('#') => {
            let ch = |a: usize, b: usize| u8::from_str_radix(&s[a..b], 16);
            match (ch(1, 3), ch(3, 5), ch(5, 7)) {
                (Ok(r), Ok(g), Ok(b)) => Ok(Color { r, g, b }),
                _ => Err(format!("THEME[{}]: bad color '{}'", key, s)),
            }
        }
        other => Err(format!("THEME[{}] expects a color, got {}", key, other.type_name())),
    }
}

fn palette_slot<'a>(p: &'a mut ColorPalette, key: &str) -> Option<&'a mut Color> {
    match key {
        "background" => Some(&mut p.background),
        "foreground" | "text_primary" => Some(&mut p.text_primary),
        "foreground_dim" | "text_secondary" => Some(&mut p.text_secondary),
        "text_disabled" => Some(&mut p.text_disabled),
        "surface_raised" | "surface" => Some(&mut p.surface),
        "border" => Some(&mut p.border),
        "accent" => Some(&mut p.accent),
        "accent_hover" => Some(&mut p.accent_hover),
        "accent_press" => Some(&mut p.accent_press),
        "danger" => Some(&mut p.danger),
        "warning" => Some(&mut p.warning),
        "success" => Some(&mut p.success),
        "titlebar" => Some(&mut p.titlebar),
        "titlebar_text" => Some(&mut p.titlebar_text),
        "selection" => Some(&mut p.selection),
        "cursor" => Some(&mut p.cursor),
        "surface_sunken" => Some(&mut p.sunken),
        "on_accent" => Some(&mut p.on_accent),
        _ => None,
    }
}

/// Which of `ColorPalette::all` the theme key `key` is.
pub fn palette_index(key: &str) -> Option<usize> {
    // Marked with a colour none of a palette's others can be.
    let black = Color { r: 0, g: 0, b: 0 };
    let mark = Color { r: 1, g: 2, b: 3 };
    let mut p = ColorPalette { ..ColorPalette::high_contrast() };
    for k in ["background", "foreground", "foreground_dim", "text_disabled", "surface_raised", "border", "accent", "accent_hover", "accent_press",
        "danger", "warning", "success", "titlebar", "titlebar_text", "selection", "cursor", "surface_sunken", "on_accent"] {
        *palette_slot(&mut p, k)? = black;
    }
    *palette_slot(&mut p, key)? = mark;
    p.all().iter().position(|c| *c == mark)
}

/// Bumped each time the system theme changes (`set THEME`, a shell started or
/// stopped): app windows (native/ui.rs) take the new one on their next frame.
pub static THEME_GEN: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);

pub fn theme_changed() {
    THEME_GEN.fetch_add(1, core::sync::atomic::Ordering::Release);
}

/// An app's `set APP_THEME = {...}` (native/ui.rs): each key must be one of
/// the theme contract's, with a value of its type. `high_contrast` is the
/// system's alone.
pub fn check_app_theme_key(k: &str, v: &VValue) -> Result<(), String> {
    let mut p = ColorPalette::veil();
    if palette_slot(&mut p, k).is_some() {
        return theme_color(k, v).map(|_| ());
    }
    match k {
        "border_radius" => want_int("APP_THEME[border_radius]", v, 0, 64).map(|_| ()),
        "font_family" => want_str("APP_THEME[font_family]", v).map(|_| ()),
        "font_size" => want_int("APP_THEME[font_size]", v, 4, 128).map(|_| ()),
        "high_contrast" => Err(String::from("high_contrast is the system's setting, not an app's")),
        _ => Err(format!("'{}' is not a theme key", k)),
    }
}

/// `base` with the colours an app's theme (checked keys) gives: what its
/// window's frame is drawn in. None if it gives none.
pub fn palette_with(base: ColorPalette, theme: &BTreeMap<String, VValue>) -> Option<ColorPalette> {
    let mut p = base;
    let mut any = false;
    for (k, v) in theme {
        if let (Some(slot), Ok(c)) = (palette_slot(&mut p, k), theme_color(k, v)) {
            *slot = c;
            any = true;
        }
    }
    any.then_some(p)
}

/// The system theme as a THEME object with the contract's keys, made from
/// the palette in use: for app windows when no script has set THEME.
pub fn theme_object_from_palette() -> BTreeMap<String, VValue> {
    let (p, radius) = {
        let t = ACTIVE_THEME.lock();
        (t.palette, t.corner_radius)
    };
    let c = |c: Color| VValue::Color(crate::vsh::vsh_lang::Rgba { r: c.r, g: c.g, b: c.b, a: 255 });
    let mut o = BTreeMap::new();
    o.insert(String::from("background"), c(p.background));
    o.insert(String::from("foreground"), c(p.text_primary));
    o.insert(String::from("foreground_dim"), c(p.text_secondary));
    o.insert(String::from("text_disabled"), c(p.text_disabled));
    o.insert(String::from("accent"), c(p.accent));
    o.insert(String::from("accent_hover"), c(p.accent_hover));
    o.insert(String::from("accent_press"), c(p.accent_press));
    o.insert(String::from("on_accent"), c(p.on_accent));
    o.insert(String::from("danger"), c(p.danger));
    o.insert(String::from("warning"), c(p.warning));
    o.insert(String::from("success"), c(p.success));
    o.insert(String::from("border"), c(p.border));
    o.insert(String::from("surface_raised"), c(p.surface));
    o.insert(String::from("surface_sunken"), c(p.sunken));
    o.insert(String::from("titlebar"), c(p.titlebar));
    o.insert(String::from("titlebar_text"), c(p.titlebar_text));
    o.insert(String::from("selection"), c(p.selection));
    o.insert(String::from("border_radius"), VValue::Integer(radius as i64));
    o.insert(String::from("font_family"), VValue::String(String::from("default")));
    o.insert(String::from("font_size"), VValue::Integer(14));
    o
}

/// Validate the whole THEME object first, then apply it. A theme replaces the
/// palette (unspecified colors come from the Veil palette, as before), so a
/// bad object changes nothing.
pub fn apply_theme_object(obj: &BTreeMap<String, VValue>) -> Result<(), String> {
    let mut p = ColorPalette::veil();
    let mut radius: u32 = 4;
    let mut unknown: Vec<String> = Vec::new();
    // The kernel's own screens follow the theme's font (gui::text).
    let mut family = String::from("default");
    let mut size_px: i64 = 13;
    // A high-contrast theme: Windows programs get its colours too.
    let mut high_contrast = false;

    for (k, v) in obj {
        if let Some(slot) = palette_slot(&mut p, k) {
            *slot = theme_color(k, v)?;
            continue;
        }
        match k.as_str() {
            "border_radius" => radius = want_int("THEME[border_radius]", v, 0, 64)? as u32,
            "font_family" => { family = String::from(want_str("THEME[font_family]", v)?); }
            "font_size" => { size_px = want_int("THEME[font_size]", v, 4, 128)?; }
            "high_contrast" => {
                high_contrast = match v {
                    VValue::Boolean(b) => *b,
                    _ => return Err(String::from("THEME[high_contrast] must be true or false")),
                };
            }
            _ => unknown.push(k.clone()),
        }
    }
    if !obj.contains_key("on_accent") {
        p.on_accent = crate::gui::gui_toolkit::text_on(p.accent);
    }
    if !obj.contains_key("surface_sunken") {
        p.sunken = p.background;
    }
    if !unknown.is_empty() {
        return Err(format!("unknown THEME key(s): {}", unknown.join(", ")));
    }

    {
        let mut t = ACTIVE_THEME.lock();
        t.palette = p;
        t.corner_radius = radius;
    }
    crate::gui::look::set_theme_radius(radius);
    crate::gui::text::set_ui_font(&family, size_px as u32);
    crate::gui::gui_toolkit::set_high_contrast(if high_contrast { Some(&p) } else { None });
    crate::gui::desktop::DESKTOP_WM.lock().z_order_dirty = true;
    theme_changed();
    Ok(())
}
