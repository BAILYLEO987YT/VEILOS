// -----| native calls: app windows defined by VSH (NATIVE_ABI_DESIGN.md §6) |-----
//
// A window a native app opens with veil_ui_open has its own VSH interpreter
// and element tree (ui_runtime::Shell::for_window), not the desktop shell's
// GLOBAL_ENGINE: its scripts reach only their own window. They are the
// manifest's `ui` scripts, from the app's folder (ui.script), then the
// user's override /home/<user>/apps/<app id>.vsh (ui.user_script), loaded
// after them so the user wins.
//
// Who runs what:
// - The app's threads, in its calls: opening (the scripts load and `start`
//   runs there, on the app's time), veil_ui_set (one variable write),
//   presenting a canvas (the pixels are copied in before the window's lock is
//   taken), reading events (a sleep on the window's event count, futex.rs).
// - The GUI task, each frame (`pump`, `paint`): the element handlers the
//   pointer and keyboard queued, live properties, layout, painting. Handlers
//   are bounded like the shell's (vsh_lang MAX_STEPS each), and at most
//   HANDLERS_PER_FRAME run per window per frame.
//
// Locks, in the order they may be taken: GLOBAL_ENGINE (only to copy the
// system THEME, never held with the rest), FONTS, a window's `ui`, its
// `queue`. DESKTOP_WM is never taken with a window's `ui` or `queue` held,
// except that close() (holding DESKTOP_WM) takes a `queue`, which is a leaf:
// nothing is locked under it. Notifications and activity-log lines a script
// causes are kept in the window's `actions` and done once its lock is let go.
//
// The theme: a window's THEME is the system's (the shell's THEME object, or
// one made from the palette in use) with the keys its scripts `set
// APP_THEME = {...}` laid over it, each set adding to the last, so the
// user's override changes only what it names. The frame (title bar, border,
// buttons) is drawn in the same colours (DesktopWindow::palette).
//
// The outline (N4): `set WINDOW_SHAPE = {...}` gives the window rounded
// corners or a mask (gui::shape), and `set WINDOW_FRAME = "none" | "script"`
// leaves out the desktop's title bar, border and buttons: the window's
// elements are all of it, and the script draws its own, with `drag_window`
// elements to move it by and window_close / window_minimize /
// window_maximize for its buttons. Both are kept in the window's `look` and
// given to its DesktopWindow with no window locked, as the palette is.

use alloc::boxed::Box;
use alloc::collections::{BTreeMap, VecDeque};
use alloc::format;
use alloc::string::{String, ToString};
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicU8, AtomicUsize, Ordering};
use spin::Mutex;
use veil_abi::{ability, event_flags, event_kind, pixel_format, pointer_action, status, value_kind, ui as limits};
use veil_abi::{CanvasInfo, Handle, Image, Status, UiEvent, Value, WindowSpec};

use super::{get, put, App, Object, VeilSubsystem};
use crate::arch::usercopy;
use crate::gui::gui_toolkit::ColorPalette;
use crate::gui::shape::WindowShape;
use crate::gui::ui_runtime::{self, CanvasImage, DateTime, Eval, FieldChange, FieldKey, FieldText, PointerAction, Shell};
use crate::sched::futex::{self, Key, Waited};
use crate::sched::process::Process;
use crate::vsh::vsh_lang::{CallArg, ElementDef, Host, Interp, VValue};

/// Built-in apps whose windows are defined by VSH as these are.
#[path = "builtin.rs"]
pub mod builtin;

/// Element handlers run per window per frame, at most.
const HANDLERS_PER_FRAME: usize = 16;
// A field's whole text fits a FIELD event's text.
const _: () = assert!(ui_runtime::FIELD_MAX_LENGTH as usize * 4 <= limits::TEXT_MAX);

/// Pixels an app's canvases hold, all its windows together (16 MB).
const CANVAS_BUDGET: usize = 4 * 1024 * 1024;
/// The most bytes of a script file.
const SCRIPT_MAX: usize = 1024 * 1024;

// =====================================================================
// -----| a window |-----
// =====================================================================

/// An event waiting for the app (veil_abi::UiEvent once read).
enum Ev {
    /// And whether what a click runs emitted it.
    Emit(String, VValue, bool),
    Close,
    Canvas(String, i32, i32),
    /// A character, or a key without one by name.
    /// With `keys_held()` when it was pressed.
    Key(Option<char>, &'static str, u8),
    /// A key by its name (`key_name`) went down (true) or was let go; it
    /// repeats; `keys_held()` after it. Only for a window with `keys`.
    KeyChange(String, bool, bool, u8),
    Error(String),
    Reloaded,
    /// With `keys_held()` then.
    Pointer(String, PointerAction, i32, i32, u8),
    /// A mode switch (mode.rs), as veil_mode_next_event gives it.
    Mode(veil_abi::ModeEvent),
    /// A field's text (its `id`), wiped once it's given to the app.
    Field(String, FieldChange, FieldText),
    // A built-in app's only (builtin.rs), never given to a process:
    /// The wheel over a canvas: steps, with Ctrl held, and where.
    Wheel(String, i32, bool, i32, i32),
    /// The right button went down on a canvas, there.
    RightPress(String, i32, i32),
    /// The pointer is over a canvas with no button held ("": it left).
    Hover(String, i32, i32),
}

struct Queue {
    q: VecDeque<Ev>,
    /// Events were dropped since the last one read.
    lost: bool,
}

/// Something a script asked for that is done with no window locked.
enum Action {
    Notify(String, String),
    Allowed(u64, String),
    Refused(u64, String),
    /// window_close(): as the close button (the app is told).
    Close,
    Minimize,
    MaximizeRestore,
}

/// The most pixels of a WINDOW_SHAPE mask (1024 x 1024): the whole window
/// is blended each frame it's drawn (gui::shape).
const MASK_MAX_PIXELS: usize = 1024 * 1024;
/// The most bytes of a mask's PNG file.
const MASK_FILE_MAX: usize = 8 * 1024 * 1024;

/// The window's outline and frame, as its scripts set them.
#[derive(Clone)]
struct Look {
    /// WINDOW_FRAME "none" or "script" (or a mask): no desktop frame.
    scripted: bool,
    shape: WindowShape,
    /// Changed since its DesktopWindow was given it.
    dirty: bool,
}

impl Look {
    fn new() -> Look {
        Look { scripted: false, shape: WindowShape::Rect, dirty: true }
    }

    /// Whether the desktop draws no frame: asked for, or a mask's window
    /// (the mask is its whole outline).
    fn no_frame(&self) -> bool {
        self.scripted || matches!(self.shape, WindowShape::Mask(_))
    }

    /// The window's size for content `w` by `h`: its frame around it, or the
    /// mask's own size.
    fn window_size(&self, w: u32, h: u32) -> (u32, u32) {
        if let WindowShape::Mask(m) = &self.shape {
            return (m.w, m.h);
        }
        if self.no_frame() {
            return (w, h);
        }
        let title_h = crate::gui::gui_toolkit::ACTIVE_THEME.lock().titlebar_height;
        (w + 2, h + title_h)
    }

    /// Give it to its DesktopWindow. A mask fixes the window's size (no
    /// resizing or maximizing); without one it may be resized again.
    fn apply(&self, dw: &mut crate::gui::desktop::DesktopWindow) {
        use crate::gui::desktop::WindowState;
        dw.scripted_frame = self.no_frame();
        dw.shape = self.shape.clone();
        // One that draws its own frame, and no shape, is square: its choice.
        dw.rounded = !self.scripted;
        match &self.shape {
            WindowShape::Mask(m) => {
                if dw.state == WindowState::Maximized {
                    dw.restore();
                }
                dw.rect.w = m.w;
                dw.rect.h = m.h;
                dw.saved_rect = dw.rect;
                dw.resizable = false;
            }
            _ => dw.resizable = true,
        }
        dw.dirty = true;
    }
}

/// What the GUI task and the app's calls share about a window's content.
struct AppUi {
    interp: Interp,
    shell: Shell,
    /// The keys `set APP_THEME` gave, checked, the latest of each.
    app_theme: BTreeMap<String, VValue>,
    /// `app_theme` changed since THEME was last written.
    theme_dirty: bool,
    /// The THEME_GEN the system theme was last read at.
    theme_gen: u64,
    /// The keys `set APP_OPTIONS` gave (a built-in app's scripts), the
    /// latest of each.
    options: BTreeMap<String, VValue>,
    /// What veil_ui_set wrote, written again after a reload.
    app_vars: BTreeMap<String, VValue>,
    /// The frame's colours (None: the system's), and whether the desktop
    /// window has them yet.
    palette: Option<ColorPalette>,
    palette_dirty: bool,
    /// WINDOW_SHAPE and WINDOW_FRAME.
    look: Look,
    /// Where, with which fonts (FONTS_GEN) and at which text size it was
    /// last laid out.
    laid: Option<((i32, i32, i32, i32), u64, u32)>,
    /// WINDOW_MAXIMIZED as last written (None: to be written).
    maximized: Option<bool>,
    /// The text size (ui_runtime::scale) its elements were made at.
    scale: u32,
    actions: Vec<Action>,
}

impl AppUi {
    fn new() -> AppUi {
        AppUi {
            interp: Interp::new(),
            shell: Shell::for_window(),
            app_theme: BTreeMap::new(),
            theme_dirty: true,
            theme_gen: u64::MAX,
            options: BTreeMap::new(),
            app_vars: BTreeMap::new(),
            palette: None,
            palette_dirty: true,
            look: Look::new(),
            laid: None,
            maximized: None,
            scale: ui_runtime::scale(),
            actions: Vec::new(),
        }
    }
}

pub struct AppWindow {
    /// Its DesktopWindow (0 until it has one).
    window_id: AtomicU32,
    pid: u32,
    app: App,
    /// It gets KEY_DOWN and KEY_UP events (window_flags::KEYS).
    keys: bool,
    /// Its title (WINDOW_TITLE to its scripts).
    title: String,
    ui: Mutex<AppUi>,
    queue: Mutex<Queue>,
    /// Events queued: what a reader sleeps on while it's 0.
    pending: AtomicU32,
    /// Closed by the app (or its end): readers stop waiting.
    closed: AtomicBool,
    /// Pixels its canvases hold (the app's budget, CANVAS_BUDGET).
    canvas_px: AtomicUsize,
    /// It was told that `secure`/`private` protect nothing without
    /// sec.input (once a window).
    warned_input: AtomicBool,
    /// A built-in app's window: its program is in the kernel (builtin.rs),
    /// and there's no process (`pid` 0).
    builtin: Option<&'static builtin::Def>,
}

impl AppWindow {
    fn id(&self) -> u32 {
        self.window_id.load(Ordering::Acquire)
    }

    /// sec.input is in force (the mode it runs in now gives it).
    fn secure_input(&self) -> bool {
        self.app.abilities() & ability::SEC_INPUT != 0
    }

    fn key(&self) -> Key {
        Key { space: 0, addr: &self.pending as *const AtomicU32 as u64 }
    }

    fn push(&self, ev: Ev) {
        {
            let mut q = self.queue.lock();
            // A field's text that changed again before the app read the
            // last change: that one is out of date (dropped, so wiped).
            if let Ev::Field(n, FieldChange::Changed, _) = &ev {
                let stale = q.q.iter().position(|e| matches!(e, Ev::Field(m, FieldChange::Changed, _) if m == n));
                if let Some(i) = stale {
                    q.q[i] = ev;
                    return;
                }
            }
            if q.q.len() >= limits::EVENTS_MAX {
                q.lost = true;
                return;
            }
            q.q.push_back(ev);
            self.pending.fetch_add(1, Ordering::Release);
        }
        futex::wake(self.key(), u32::MAX);
    }

    fn pop(&self) -> Option<(Ev, bool)> {
        let mut q = self.queue.lock();
        let ev = q.q.pop_front()?;
        self.pending.fetch_sub(1, Ordering::Release);
        let lost = core::mem::replace(&mut q.lost, false);
        Some((ev, lost))
    }

    /// A script problem: the app's event, and the kernel's log.
    fn error(&self, msg: String) {
        crate::serial_println!("[APPUI] {} (pid {}): {}", self.app.id, self.pid, msg);
        self.push(Ev::Error(msg));
    }
}

/// Every app window open, in the order they opened.
static WINDOWS: Mutex<Vec<Arc<AppWindow>>> = Mutex::new(Vec::new());
/// Something to draw that `pump` wouldn't otherwise see (a canvas
/// presented, a variable set, a window opened or closed).
static DIRTY: AtomicBool = AtomicBool::new(false);
/// The window whose element or canvas the left button went down on, while
/// it is held: it gets the moves and the release.
static POINTER_OWNER: AtomicU32 = AtomicU32::new(0);
/// The window the pointer was last over (for its hover to end).
static HOVERED: AtomicU32 = AtomicU32::new(0);
static LAST_LEFT: AtomicBool = AtomicBool::new(false);
static WINDOWS_OPENED: AtomicU64 = AtomicU64::new(0);

fn find(window_id: u32) -> Option<Arc<AppWindow>> {
    if window_id == 0 {
        return None;
    }
    WINDOWS.lock().iter().find(|w| w.id() == window_id).cloned()
}

/// Is `window_id` an app window (native/ui.rs)?
pub fn owns(window_id: u32) -> bool {
    find(window_id).is_some()
}

// =====================================================================
// -----| the scripts' host |-----
// =====================================================================

struct AppHost<'a> {
    win: &'a AppWindow,
    shell: &'a mut Shell,
    app_theme: &'a mut BTreeMap<String, VValue>,
    theme_dirty: &'a mut bool,
    look: &'a mut Look,
    options: &'a mut BTreeMap<String, VValue>,
    actions: &'a mut Vec<Action>,
    now: DateTime,
    /// It runs what a click on an element does.
    clicked: bool,
}

fn now() -> DateTime {
    crate::vsh::shell::wall_clock_cached().unwrap_or_default()
}

/// Where scripts may import from: the app's folder, the system's themes,
/// the user's own app scripts.
fn may_import(app: &App, path: &str) -> bool {
    let lower = path.to_ascii_lowercase();
    if app.owns(path) || lower.starts_with("/themes/") {
        return true;
    }
    user_apps_folder().is_some_and(|f| lower.starts_with(&format!("{}/", f.to_ascii_lowercase())))
}

/// The signed-in user's folder of app overrides.
fn user_apps_folder() -> Option<String> {
    let s = crate::security::users::SESSION.lock();
    (s.logged_in && !s.username.is_empty()).then(|| format!("/home/{}/apps", s.username))
}

fn read_script(path: &str) -> Result<String, String> {
    let bytes = crate::fs::vfs::VFS.read_file(path).map_err(|_| format!("can't read {}", path))?;
    if bytes.len() > SCRIPT_MAX {
        return Err(format!("{} is bigger than {} bytes", path, SCRIPT_MAX));
    }
    String::from_utf8(bytes).map_err(|_| format!("{} isn't UTF-8 text", path))
}

fn one_string(args: &[CallArg], i: usize, what: &str) -> Result<String, String> {
    match args.get(i).map(|a| &a.value) {
        Some(VValue::String(s)) => Ok(s.clone()),
        Some(other) => Err(format!("{}: expected a string, got {}", what, other.type_name())),
        None => Err(format!("{}: missing", what)),
    }
}

/// A corner radius in a WINDOW_SHAPE: a whole number of pixels, 0 to
/// shape::MAX_RADIUS.
fn radius_of(v: &VValue) -> Result<u16, String> {
    let n = match v {
        VValue::Integer(i) => *i,
        // Rounded to the nearest pixel (a negative one is refused below).
        VValue::Float(f) if f.is_finite() => if *f < 0.0 { -1 } else { (*f + 0.5) as i64 },
        other => return Err(format!("a radius is a number, not {}", other.type_name())),
    };
    if !(0..=crate::gui::shape::MAX_RADIUS as i64).contains(&n) {
        return Err(format!("a radius is 0 to {}, not {}", crate::gui::shape::MAX_RADIUS, n));
    }
    Ok(n as u16)
}

impl AppHost<'_> {
    /// WINDOW_SHAPE's value: `{ radius: 12 }`, `{ radii: [tl, tr, br, bl] }`,
    /// `{ mask: "shape.png" }` (from the app's folder), or `"rect"` / none /
    /// `{}` for a plain rectangle.
    fn window_shape(&self, value: &VValue) -> Result<WindowShape, String> {
        let obj = match value {
            VValue::None => return Ok(WindowShape::Rect),
            VValue::String(s) if s == "rect" => return Ok(WindowShape::Rect),
            VValue::Object(o) => o,
            other => return Err(format!("WINDOW_SHAPE expects an object ({{radius}}, {{radii}} or {{mask}}), got {}", other.type_name())),
        };
        if obj.len() > 1 {
            return Err(String::from("WINDOW_SHAPE takes one of radius, radii or mask"));
        }
        let Some((key, v)) = obj.iter().next() else { return Ok(WindowShape::Rect) };
        match key.as_str() {
            "radius" => {
                let r = radius_of(v)?;
                Ok(WindowShape::Rounded([r; 4]))
            }
            "radii" => {
                let VValue::Array(l) = v else {
                    return Err(String::from("radii is a list of 4: [top left, top right, bottom right, bottom left]"));
                };
                if l.len() != 4 {
                    return Err(format!("radii has 4 corners (top left, top right, bottom right, bottom left), not {}", l.len()));
                }
                Ok(WindowShape::Rounded([radius_of(&l[0])?, radius_of(&l[1])?, radius_of(&l[2])?, radius_of(&l[3])?]))
            }
            "mask" => {
                let VValue::String(path) = v else {
                    return Err(format!("mask is a PNG file's name, not {}", v.type_name()));
                };
                load_mask(&self.win.app, path).map(|m| WindowShape::Mask(Arc::new(m)))
            }
            other => Err(format!("WINDOW_SHAPE has no key {} (radius, radii or mask)", other)),
        }
    }
}

/// A WINDOW_SHAPE mask from a PNG in the app's folder (or where its scripts
/// may import from): its alpha channel, or without one its brightness, is
/// how much of each pixel is the window's.
fn load_mask(app: &App, path: &str) -> Result<crate::gui::shape::ShapeMask, String> {
    let full = super::file::resolve(&app.folder, path);
    if !may_import(app, &full) {
        return Err(format!("{} is outside the app's folder", full));
    }
    let raw = crate::fs::vfs::VFS.read_file(&full).map_err(|_| format!("can't read {}", full))?;
    if raw.len() > MASK_FILE_MAX {
        return Err(format!("{} is bigger than {} bytes", full, MASK_FILE_MAX));
    }
    let (w, h, channels, px) = crate::gui::ui::decode_png_within(&raw, MASK_MAX_PIXELS)
        .ok_or_else(|| format!("{} isn't a PNG of at most {} pixels", full, MASK_MAX_PIXELS))?;
    let (w, h) = (w as u32, h as u32);
    if w == 0 || h == 0 || w > limits::MAX_SIDE || h > limits::MAX_SIDE {
        return Err(format!("{} is {}x{}", full, w, h));
    }
    // 8 bits a channel (a 16-bit PNG comes out with 2 bytes a channel).
    if px.len() != (w * h) as usize * channels {
        return Err(format!("{}: only 8-bit PNGs can be masks", full));
    }
    let alpha: Vec<u8> = match channels {
        4 => px.chunks_exact(4).map(|p| p[3]).collect(),
        _ => px.chunks_exact(3).map(|p| ((p[0] as u32 * 77 + p[1] as u32 * 150 + p[2] as u32 * 29) >> 8) as u8).collect(),
    };
    if alpha.iter().all(|&a| a < 128) {
        return Err(format!("{} covers no pixel: the window would be invisible", full));
    }
    Ok(crate::gui::shape::ShapeMask { w, h, alpha })
}

impl Host for AppHost<'_> {
    fn set_system(&mut self, name: &str, value: &VValue) -> Result<(), String> {
        match name {
            "APP_THEME" => {
                let VValue::Object(obj) = value else {
                    return Err(format!("APP_THEME expects an object, got {}", value.type_name()));
                };
                for (k, v) in obj {
                    crate::vsh::vscript::check_app_theme_key(k, v)?;
                }
                for (k, v) in obj {
                    self.app_theme.insert(k.clone(), v.clone());
                }
                *self.theme_dirty = true;
                Ok(())
            }
            "WINDOW_SHAPE" => {
                let shape = self.window_shape(value)?;
                self.look.shape = shape;
                self.look.dirty = true;
                Ok(())
            }
            "WINDOW_FRAME" => {
                self.look.scripted = match value {
                    VValue::String(s) if s == "system" => false,
                    VValue::String(s) if s == "none" || s == "script" => true,
                    other => return Err(format!("WINDOW_FRAME is \"system\", \"none\" or \"script\", not {}", other.to_display())),
                };
                self.look.dirty = true;
                Ok(())
            }
            "APP_OPTIONS" if self.win.builtin.is_some() => builtin::take_options(self.options, value),
            _ => Err(format!("an app's script can only set APP_THEME, WINDOW_SHAPE and WINDOW_FRAME, not {}", name)),
        }
    }

    fn call(&mut self, name: &str, args: &[CallArg]) -> Option<Result<VValue, String>> {
        Some(match name {
            "time" => ui_runtime::time_call(args, &self.now),
            "print" => {
                let line: Vec<String> = args.iter().map(|a| a.value.to_display()).collect();
                crate::serial_println!("[APPUI] {}: {}", self.win.app.id, line.join(" "));
                Ok(VValue::None)
            }
            // emit(name) or emit(name, value): an event for the app.
            "emit" => (|| {
                if args.is_empty() || args.len() > 2 {
                    return Err(String::from("emit(name, value) takes 1 or 2 arguments"));
                }
                let ev = one_string(args, 0, "emit's name")?;
                if ev.is_empty() || ev.len() > limits::NAME_MAX {
                    return Err(format!("emit's name must be 1 to {} bytes", limits::NAME_MAX));
                }
                let value = args.get(1).map_or(VValue::None, |a| a.value.clone());
                self.win.push(Ev::Emit(ev, value, self.clicked));
                Ok(VValue::None)
            })(),
            // The window's own buttons, for a frame its script draws
            // (WINDOW_FRAME = "script"): as the desktop's. Closing tells the
            // app, which decides.
            "window_close" | "window_minimize" | "window_maximize" => {
                if !args.is_empty() {
                    return Some(Err(format!("{}() takes no arguments", name)));
                }
                self.actions.push(match name {
                    "window_close" => Action::Close,
                    "window_minimize" => Action::Minimize,
                    _ => Action::MaximizeRestore,
                });
                Ok(VValue::None)
            }
            "destroy" => match args {
                [a] => match a.value {
                    VValue::Ref(id) => self.shell.destroy(id).map(|()| VValue::None),
                    ref other => Err(format!("destroy(element): expected an element_ref, got {}", other.type_name())),
                },
                _ => Err(String::from("destroy() takes exactly 1 argument")),
            },
            // notify(title, text): a notification, with ui.notify.
            "notify" => (|| {
                if args.len() != 2 {
                    return Err(String::from("notify(title, text) takes 2 arguments"));
                }
                let title = one_string(args, 0, "notify's title")?;
                let text = one_string(args, 1, "notify's text")?;
                if self.win.app.abilities() & ability::UI_NOTIFY == 0 {
                    self.actions.push(Action::Refused(ability::UI_NOTIFY, title));
                    return Err(String::from("notify needs the ui.notify ability"));
                }
                self.actions.push(Action::Allowed(ability::UI_NOTIFY, title.clone()));
                self.actions.push(Action::Notify(title, text));
                Ok(VValue::None)
            })(),
            _ => return None,
        })
    }

    fn add_element(&mut self, kind: &str, def: &ElementDef, named: &[CallArg], snapshot: &[(String, Result<VValue, String>)]) -> Result<VValue, String> {
        let id = self.shell.add(kind, def, named, snapshot)?;
        // `secure` and `private` ask for sec.input's protection: an app
        // that declares it in neither mode is told, once, that it has none
        // (a secure field still shows bullets).
        let asks = snapshot.iter().any(|(k, v)| matches!(k.as_str(), "secure" | "private") && matches!(v, Ok(VValue::Boolean(true))));
        let app = &self.win.app;
        let declared = (app.base | app.security_grants | app.performance_grants) & ability::SEC_INPUT != 0;
        if asks && !declared && !self.win.warned_input.swap(true, Ordering::AcqRel) {
            self.win.error(String::from(
                "`secure`/`private` elements are protected only with the sec.input grant, which the manifest doesn't ask for: other programs can read these keys and the screen",
            ));
        }
        Ok(VValue::Ref(id))
    }

    fn snapshot_key(&self, key: &str) -> bool {
        ui_runtime::is_snapshot_key(key)
    }

    fn element_prop(&mut self, id: u32, key: &str) -> Result<VValue, String> {
        self.shell.prop(id, key)
    }

    fn is_element_kind(&self, kind: &str) -> bool {
        ui_runtime::APP_KINDS.contains(&kind)
    }

    fn read_file(&mut self, path: &str) -> Result<String, String> {
        let full = super::file::resolve(&self.win.app.folder, path);
        if !may_import(&self.win.app, &full) {
            return Err(format!("{} is outside the app's folder (an app's script imports from its folder or /THEMES)", full));
        }
        read_script(&full)
    }
}

// =====================================================================
// -----| loading and theming |-----
// =====================================================================

/// The system's THEME object: one made from the palette in use, with the
/// shell's THEME laid over it. The shell's theme contract (THEMES/DARK.VSH)
/// has fewer keys than the palette (no titlebar, titlebar_text,
/// accent_press, ...): the palette's fill them in, so an app window has
/// every key whichever theme is set.
fn system_theme() -> BTreeMap<String, VValue> {
    let shell_theme = match crate::vsh::vscript::GLOBAL_ENGINE.lock().get_global("THEME") {
        Some(VValue::Object(o)) => Some(o.clone()),
        _ => None,
    };
    let mut theme = crate::vsh::vscript::theme_object_from_palette();
    for (k, v) in shell_theme.into_iter().flatten() {
        theme.insert(k, v);
    }
    theme
}

/// Write the window's THEME (the system's with the app's keys over it) and
/// work out its frame's colours.
fn apply_theme(ui: &mut AppUi, system: &BTreeMap<String, VValue>) {
    let mut theme = system.clone();
    for (k, v) in &ui.app_theme {
        theme.insert(k.clone(), v.clone());
    }
    ui.interp.set_global("THEME", VValue::Object(theme));
    let base = crate::gui::gui_toolkit::ACTIVE_THEME.lock().palette;
    let palette = crate::vsh::vscript::palette_with(base, &ui.app_theme);
    if palette != ui.palette {
        ui.palette = palette;
        ui.palette_dirty = true;
    }
    ui.theme_dirty = false;
}

/// The scripts to load: the manifest's (from the app's folder), then the
/// user's override. A script that can't be read is an error event; the
/// override without ui.user_script is skipped, and logged.
///
/// A built-in app's saved options come between the two (what the user
/// writes in the override wins over what its window saved); without
/// `with_user`, only the shipped scripts.
fn gather_scripts(win: &AppWindow, with_user: bool) -> Vec<(String, Result<String, String>)> {
    let mut out = Vec::new();
    for rel in &win.app.ui_scripts {
        let full = super::file::resolve(&win.app.folder, rel);
        if !win.app.owns(&full) {
            out.push((full.clone(), Err(format!("{} is outside the app's folder", full))));
            continue;
        }
        let text = read_script(&full);
        out.push((full, text));
    }
    if !with_user {
        return out;
    }
    if let Some(folder) = user_apps_folder() {
        if win.builtin.is_some() {
            let path = builtin::options_file(&folder, &win.app.id);
            if crate::fs::vfs::VFS.stat(&path).is_some() {
                let text = read_script(&path);
                out.push((path, text));
            }
        }
        let path = format!("{}/{}.vsh", folder, win.app.id);
        if crate::fs::vfs::VFS.read_file(&path).is_ok() {
            if win.app.abilities() & ability::UI_USER_SCRIPT != 0 {
                let text = read_script(&path);
                out.push((path, text));
            } else {
                win.ui.lock().actions.push(Action::Refused(ability::UI_USER_SCRIPT, path));
            }
        }
    }
    out
}

/// Start the window's content again from `scripts`: a new interpreter and
/// tree, the scripts loaded in order, the app's variables written again,
/// THEME, then `start`.
fn load(win: &AppWindow, scripts: Vec<(String, Result<String, String>)>) {
    for e in load_scripts(win, scripts) {
        win.error(e);
    }
    if win.ui.lock().shell.is_empty() {
        win.error(String::from("the window's scripts added no elements (does one have `on_event start`?)"));
    }
}

/// `load`, giving what went wrong back.
fn load_scripts(win: &AppWindow, scripts: Vec<(String, Result<String, String>)>) -> Vec<String> {
    let system = system_theme();
    let theme_gen = crate::vsh::vscript::THEME_GEN.load(Ordering::Acquire);
    let mut errs: Vec<String> = Vec::new();
    {
        let mut guard = win.ui.lock();
        let ui = &mut *guard;
        ui.interp = Interp::new();
        ui.shell = Shell::for_window();
        ui.scale = ui_runtime::scale();
        ui.app_theme.clear();
        ui.options.clear();
        if win.builtin.is_some() {
            ui.interp.set_global("OPTIONS", VValue::Object(BTreeMap::new()));
        }
        ui.theme_dirty = true;
        // Its outline and frame are the scripts' again (dirty: given to the
        // desktop window, even if the same).
        ui.look = Look::new();
        ui.interp.set_global("WINDOW_TITLE", VValue::String(win.title.clone()));
        ui.interp.set_global("WINDOW_MAXIMIZED", VValue::Boolean(false));
        ui.maximized = None;
        let now = now();
        // THEME is there while the scripts load (a top-level `var` may read it).
        apply_theme(ui, &system);
        ui.theme_gen = theme_gen;
        let mut host = AppHost {
            win,
            shell: &mut ui.shell,
            app_theme: &mut ui.app_theme,
            theme_dirty: &mut ui.theme_dirty,
            look: &mut ui.look,
            options: &mut ui.options,
            actions: &mut ui.actions,
            now,
            clicked: false,
        };
        for (path, text) in &scripts {
            match text {
                Ok(t) => errs.extend(ui.interp.load(path, t, &mut host).into_iter().map(|e| format!("{}: {}", path, e))),
                Err(e) => errs.push(e.clone()),
            }
        }
        for (k, v) in &ui.app_vars {
            ui.interp.set_global(k, v.clone());
        }
        if win.builtin.is_some() {
            ui.interp.set_global("OPTIONS", VValue::Object(ui.options.clone()));
        }
        apply_theme(ui, &system);
        let mut host = AppHost {
            win,
            shell: &mut ui.shell,
            app_theme: &mut ui.app_theme,
            theme_dirty: &mut ui.theme_dirty,
            look: &mut ui.look,
            options: &mut ui.options,
            actions: &mut ui.actions,
            now,
            clicked: false,
        };
        errs.extend(ui.interp.trigger("start", None, &BTreeMap::new(), &mut host));
        if ui.theme_dirty {
            apply_theme(ui, &system);
        }
        errs.extend(ui.shell.take_errors());
    }
    DIRTY.store(true, Ordering::Release);
    errs
}

/// Do what scripts asked for outside their window, with no window locked.
fn run_actions(win: &AppWindow, actions: Vec<Action>) {
    if actions.is_empty() {
        return;
    }
    let proc = crate::sched::process::PROCESSOR.lock().find(win.pid);
    for a in actions {
        match a {
            Action::Notify(title, text) => {
                crate::gui::desktop::notify(crate::gui::desktop::NotifCategory::Info, &title, &text);
            }
            Action::Allowed(bit, target) => {
                if let Some(p) = &proc {
                    super::log::allowed(p, &win.app, bit, &target);
                }
            }
            Action::Refused(bit, target) => {
                if let Some(p) = &proc {
                    super::log::refused(p, &win.app, bit, &target, "not declared in its manifest", bit != ability::UI_USER_SCRIPT);
                }
            }
            Action::Close => {
                close_requested(win.id());
            }
            Action::Minimize => {
                crate::gui::desktop::DESKTOP_WM.lock().minimize(win.id());
            }
            Action::MaximizeRestore => {
                crate::gui::desktop::DESKTOP_WM.lock().maximize_restore(win.id());
                DIRTY.store(true, Ordering::Release);
            }
        }
    }
}

fn take_actions(win: &AppWindow) -> Vec<Action> {
    core::mem::take(&mut win.ui.lock().actions)
}

// =====================================================================
// -----| the calls |-----
// =====================================================================

/// The window behind handle `h`.
fn window_of(sub: &VeilSubsystem, h: Handle) -> Result<Arc<AppWindow>, Status> {
    match sub.handles.lock().get(h) {
        Some(Object::Window(w)) => Ok(w.clone()),
        _ => Err(status::BAD_HANDLE),
    }
}

/// `len` bytes of UTF-8 at `ptr`.
pub(super) fn read_text(ptr: u64, len: u64, max: usize) -> Result<String, Status> {
    if len == 0 {
        return Ok(String::new());
    }
    if len > max as u64 {
        return Err(status::INVALID_ARGUMENT);
    }
    if !crate::mm::memory::user_ptr_ok(ptr, len as usize) {
        return Err(status::BAD_POINTER);
    }
    let mut bytes = alloc::vec![0u8; len as usize];
    if !usercopy::read(ptr, &mut bytes) {
        return Err(status::BAD_POINTER);
    }
    String::from_utf8(bytes).map_err(|_| status::INVALID_ARGUMENT)
}

/// veil_ui_open(spec, out).
pub fn open(sub: &VeilSubsystem, proc: &Process, spec_ptr: u64, out: u64) -> Result<Status, Status> {
    sub.need(proc, ability::UI_SCRIPT, "a window")?;
    let spec: WindowSpec = get(spec_ptr)?;
    if (spec.size as usize) < core::mem::size_of::<WindowSpec>() || spec.flags & !veil_abi::window_flags::ALL != 0 {
        return Err(status::INVALID_ARGUMENT);
    }
    if spec.width > limits::MAX_SIDE || spec.height > limits::MAX_SIDE {
        return Err(status::INVALID_ARGUMENT);
    }
    let title = read_text(spec.title, spec.title_len, limits::TITLE_MAX)?;
    if title.chars().any(|c| c.is_control()) {
        return Err(status::INVALID_ARGUMENT);
    }
    // Checked before the work: the handle is written last.
    if !crate::mm::memory::user_ptr_writable(out, 8) {
        return Err(status::BAD_POINTER);
    }
    let open_now = sub.handles.lock().map.values().filter(|o| matches!(o, Object::Window(_))).count();
    if open_now >= limits::WINDOWS_MAX {
        return Err(status::NO_MEMORY);
    }
    let w = if spec.width == 0 { limits::DEFAULT_WIDTH } else { spec.width };
    let h = if spec.height == 0 { limits::DEFAULT_HEIGHT } else { spec.height };
    let title = if title.is_empty() { sub.app.name_or_id().to_string() } else { title };

    crate::gfx::render2d_kernel::ensure_fonts();
    let win = Arc::new(AppWindow {
        window_id: AtomicU32::new(0),
        pid: proc.pid,
        app: sub.app.clone(),
        keys: spec.flags & veil_abi::window_flags::KEYS != 0,
        title: title.clone(),
        ui: Mutex::new(AppUi::new()),
        queue: Mutex::new(Queue { q: VecDeque::new(), lost: false }),
        pending: AtomicU32::new(0),
        closed: AtomicBool::new(false),
        canvas_px: AtomicUsize::new(0),
        warned_input: AtomicBool::new(false),
        builtin: None,
    });
    let scripts = gather_scripts(&win, true);
    load(&win, scripts);

    // Its frame: the content size asked for (in the frame, or the whole
    // window without one; a mask's own size), on the main display, each new
    // one a step down and right of the last.
    let (palette, look) = {
        let mut ui = win.ui.lock();
        ui.palette_dirty = false;
        ui.look.dirty = false;
        (ui.palette, ui.look.clone())
    };
    let (fw, fh) = look.window_size(w, h);
    let (dx, dw, dh) = crate::gui::desktop::main_display();
    let (top, bottom) = crate::gui::desktop::work_of((dx, dw, dh));
    let step = (WINDOWS_OPENED.fetch_add(1, Ordering::Relaxed) % 8) as i32 * 28;
    let x = dx + ((dw as i32 - fw as i32) / 2).max(0) + step;
    let y = top + ((bottom - top - fh as i32) / 2).max(0) + step;
    let id = {
        let mut wm = crate::gui::desktop::DESKTOP_WM.lock();
        let id = wm.open(&title, x, y, fw, fh, proc.pid);
        if let Some(dw) = wm.window_mut(id) {
            dw.palette = palette;
            look.apply(dw);
        }
        id
    };
    win.window_id.store(id, Ordering::Release);
    // What `start` asked for (a notification, or a window button's action,
    // which needs the window to be there).
    let actions = take_actions(&win);
    run_actions(&win, actions);

    let handle = match sub.handles.lock().insert(Object::Window(win.clone())) {
        Some(h) => h,
        None => {
            close_window(&win);
            return Err(status::NO_MEMORY);
        }
    };
    WINDOWS.lock().push(win.clone());
    DIRTY.store(true, Ordering::Release);
    crate::serial_println!("[APPUI] {} (pid {}): window {} \"{}\" opened, {} elements", sub.app.id, proc.pid, id, title, win.ui.lock().shell.len());
    put(out, handle).map(|()| status::OK)
}

/// The window goes: off the desktop and the list, its readers woken.
fn close_window(win: &AppWindow) {
    win.closed.store(true, Ordering::Release);
    futex::wake(win.key(), u32::MAX);
    let id = win.id();
    WINDOWS.lock().retain(|w| !core::ptr::eq(&**w, win));
    if id != 0 {
        // try_lock: an app's end can come while the desktop holds it
        // (closing it from its frame); the desktop's next poll does it then.
        match crate::gui::desktop::DESKTOP_WM.try_lock() {
            Some(mut wm) => wm.close_silent(id),
            None => crate::gui::desktop::schedule_close_silent(id),
        }
    }
    let _ = POINTER_OWNER.compare_exchange(id, 0, Ordering::AcqRel, Ordering::Relaxed);
    let _ = HOVERED.compare_exchange(id, 0, Ordering::AcqRel, Ordering::Relaxed);
    DIRTY.store(true, Ordering::Release);
}

/// veil_ui_close(window).
pub fn close(sub: &VeilSubsystem, h: Handle) -> Result<Status, Status> {
    let obj = sub.handles.lock().remove_if(h, |o| matches!(o, Object::Window(_)));
    match obj {
        Some(Object::Window(w)) => {
            close_window(&w);
            Ok(status::OK)
        }
        _ => Err(status::BAD_HANDLE),
    }
}

/// The app has ended (VeilSubsystem::on_exit): its windows go.
/// A mode switch of process `pid` (mode.rs): to each of its windows too, so
/// an app that waits on its windows' events hears of it there.
pub fn mode_event(pid: u32, ev: &veil_abi::ModeEvent) {
    let wins: Vec<Arc<AppWindow>> = WINDOWS.lock().iter().filter(|w| w.pid == pid).cloned().collect();
    for w in wins {
        w.push(Ev::Mode(*ev));
    }
}

pub fn app_ended(windows: Vec<Arc<AppWindow>>) {
    for w in windows {
        close_window(&w);
    }
}

/// A script variable's name the app may set.
fn valid_name(n: &str) -> bool {
    let mut b = n.bytes();
    matches!(b.next(), Some(c) if c.is_ascii_alphabetic() || c == b'_')
        && b.all(|c| c.is_ascii_alphanumeric() || c == b'_')
        && !matches!(n, "THEME" | "APP_THEME" | "WINDOW_SHAPE" | "WINDOW_FRAME" | "WINDOW_TITLE" | "WINDOW_MAXIMIZED")
}

/// veil_ui_set(window, name, name_len, value).
pub fn set(sub: &VeilSubsystem, h: Handle, name_ptr: u64, name_len: u64, value_ptr: u64) -> Result<Status, Status> {
    let win = window_of(sub, h)?;
    if name_len == 0 || name_len > limits::NAME_MAX as u64 {
        return Err(status::INVALID_ARGUMENT);
    }
    let name = read_text(name_ptr, name_len, limits::NAME_MAX)?;
    if !valid_name(&name) {
        return Err(status::INVALID_ARGUMENT);
    }
    let v: Value = get(value_ptr)?;
    if v.reserved != 0 {
        return Err(status::INVALID_ARGUMENT);
    }
    let value = match v.kind {
        value_kind::NONE => VValue::None,
        value_kind::BOOL => VValue::Boolean(v.int_value != 0),
        value_kind::INT => VValue::Integer(v.int_value),
        value_kind::FLOAT if v.float_value.is_finite() => VValue::Float(v.float_value),
        value_kind::STRING => VValue::String(read_text(v.str, v.str_len, limits::STRING_MAX)?),
        _ => return Err(status::INVALID_ARGUMENT),
    };
    let mut ui = win.ui.lock();
    ui.interp.set_global(&name, value.clone());
    ui.app_vars.insert(name, value);
    drop(ui);
    DIRTY.store(true, Ordering::Release);
    Ok(status::OK)
}

/// veil_ui_field_set(window, id, id_len, text, text_len): the text of the
/// field whose `id` that is (no FIELD event comes of it). NOT_FOUND if the
/// window has no such field.
pub fn field_set(sub: &VeilSubsystem, h: Handle, id_ptr: u64, id_len: u64, text_ptr: u64, text_len: u64) -> Result<Status, Status> {
    let win = window_of(sub, h)?;
    if id_len == 0 {
        return Err(status::INVALID_ARGUMENT);
    }
    let id = read_text(id_ptr, id_len, limits::NAME_MAX)?;
    let max = ui_runtime::FIELD_MAX_LENGTH as usize * 4;
    let mut text = read_text(text_ptr, text_len, max)?;
    let found = win.ui.lock().shell.set_field(&id, &text);
    // It may be a password: no copy left in the kernel's heap.
    ui_runtime::wipe_string(&mut text);
    if !found {
        return Err(status::NOT_FOUND);
    }
    DIRTY.store(true, Ordering::Release);
    Ok(status::OK)
}

/// Copy `s` into `buf`, cut at a character's start if it doesn't fit.
/// Returns (bytes written, whether it was cut).
fn fill(buf: &mut [u8], s: &str) -> (u32, bool) {
    let mut n = s.len().min(buf.len());
    while !s.is_char_boundary(n) {
        n -= 1;
    }
    buf[..n].copy_from_slice(&s.as_bytes()[..n]);
    (n as u32, n < s.len())
}

/// `keys_held()`'s bits as event flags.
fn held_flags(held: u8) -> u32 {
    [(1, event_flags::CTRL), (2, event_flags::SHIFT), (4, event_flags::ALT)].iter().filter(|(b, _)| held & b != 0).map(|(_, f)| f).sum()
}

/// `keys`: the window gets KEY_DOWN and KEY_UP events, and with them the
/// Shift, Ctrl and Alt flags.
fn to_abi(ev: Ev, lost: bool, keys: bool) -> UiEvent {
    let mut e = UiEvent::default();
    let mut cut = false;
    let name = |e: &mut UiEvent, s: &str| {
        let (n, c) = fill(&mut e.name, s);
        e.name_len = n;
        c
    };
    match ev {
        Ev::Emit(n, v, _) => {
            e.kind = event_kind::EMIT;
            cut |= name(&mut e, &n);
            match v {
                VValue::None => e.value_kind = value_kind::NONE,
                VValue::Boolean(b) => {
                    e.value_kind = value_kind::BOOL;
                    e.int_value = b as i64;
                }
                VValue::Integer(i) | VValue::IndexVar(i) => {
                    e.value_kind = value_kind::INT;
                    e.int_value = i;
                }
                VValue::Float(f) => {
                    e.value_kind = value_kind::FLOAT;
                    e.float_value = f;
                }
                other => {
                    e.value_kind = value_kind::STRING;
                    let s = match other {
                        VValue::String(s) => s,
                        o => o.to_display(),
                    };
                    let (n, c) = fill(&mut e.text, &s);
                    e.text_len = n;
                    cut |= c;
                }
            }
        }
        Ev::Close => e.kind = event_kind::CLOSE,
        Ev::Canvas(n, w, h) => {
            e.kind = event_kind::CANVAS;
            cut |= name(&mut e, &n);
            e.width = w.max(0) as u32;
            e.height = h.max(0) as u32;
        }
        Ev::KeyChange(n, down, repeat, held) => {
            e.kind = if down { event_kind::KEY_DOWN } else { event_kind::KEY_UP };
            name(&mut e, &n);
            e.flags = held_flags(held) | if repeat { event_flags::REPEAT } else { 0 };
        }
        Ev::Key(ch, key_name, held) => {
            e.kind = event_kind::KEY;
            if keys {
                e.flags = held_flags(held);
            }
            match ch {
                Some(c) => {
                    e.int_value = c as i64;
                    let mut b = [0u8; 4];
                    let (n, _) = fill(&mut e.text, c.encode_utf8(&mut b));
                    e.text_len = n;
                }
                None => {
                    name(&mut e, key_name);
                }
            }
        }
        Ev::Error(m) => {
            e.kind = event_kind::ERROR;
            let (n, c) = fill(&mut e.text, &m);
            e.text_len = n;
            cut |= c;
        }
        Ev::Reloaded => e.kind = event_kind::RELOADED,
        Ev::Pointer(n, a, x, y, held) => {
            e.kind = event_kind::POINTER;
            if keys {
                e.flags = held_flags(held);
            }
            cut |= name(&mut e, &n);
            e.int_value = match a {
                PointerAction::Press => pointer_action::PRESS,
                PointerAction::Release => pointer_action::RELEASE,
                PointerAction::Drag => pointer_action::DRAG,
            };
            e.x = x;
            e.y = y;
        }
        Ev::Field(n, change, text) => {
            e.kind = event_kind::FIELD;
            cut |= name(&mut e, &n);
            e.value_kind = value_kind::STRING;
            e.int_value = match change {
                FieldChange::Changed => veil_abi::field_change::CHANGED,
                FieldChange::Submitted => veil_abi::field_change::SUBMITTED,
            };
            let (n, c) = fill(&mut e.text, text.as_str());
            e.text_len = n;
            cut |= c;
        }
        // Never queued for a process's window (builtin.rs).
        Ev::Wheel(..) | Ev::RightPress(..) | Ev::Hover(..) => {}
        Ev::Mode(m) => {
            e.kind = event_kind::MODE;
            let changing = m.kind == veil_abi::mode_event::CHANGING;
            name(&mut e, if changing { "changing" } else { "changed" });
            e.int_value = m.to as i64;
            e.x = m.from as i32;
            if changing {
                e.width = m.deadline_ms.min(u32::MAX as u64) as u32;
            } else {
                e.height = m.flags;
            }
        }
    }
    if cut {
        e.flags |= event_flags::TRUNCATED;
    }
    if lost {
        e.flags |= event_flags::LOST;
    }
    e
}

/// Zero an event's text (volatile: the event is about to go out of scope).
fn wipe_text(e: &mut UiEvent) {
    for b in e.text.iter_mut() {
        // SAFETY: a byte of the event's own array.
        unsafe { core::ptr::write_volatile(b, 0) };
    }
}

/// veil_ui_next_event(window, event, timeout_ms).
pub fn next_event(sub: &VeilSubsystem, h: Handle, ev_ptr: u64, timeout_ms: u64) -> Result<Status, Status> {
    let win = window_of(sub, h)?;
    let size: u32 = get(ev_ptr)?;
    if (size as usize) < core::mem::size_of::<UiEvent>() {
        return Err(status::TOO_SMALL);
    }
    if !crate::mm::memory::user_ptr_writable(ev_ptr, core::mem::size_of::<UiEvent>()) {
        return Err(status::BAD_POINTER);
    }
    let until = super::deadline(timeout_ms);
    loop {
        if let Some((ev, lost)) = win.pop() {
            let mut abi = to_abi(ev, lost, win.keys);
            let r = put(ev_ptr, abi).map(|()| status::OK);
            // A field's text was in it: not left on the kernel's stack.
            if abi.kind == event_kind::FIELD {
                wipe_text(&mut abi);
            }
            return r;
        }
        if win.closed.load(Ordering::Acquire) {
            return Err(status::BAD_HANDLE);
        }
        if timeout_ms == 0 {
            return Err(status::TIMEOUT);
        }
        let held = || Some(win.pending.load(Ordering::Acquire) == 0 && !win.closed.load(Ordering::Acquire));
        match futex::wait(win.key(), held, until) {
            Ok(Waited::TimedOut) => return Err(status::TIMEOUT),
            Ok(Waited::Stopped) => {
                // The thread ends as the call returns.
                return Err(status::TIMEOUT);
            }
            Ok(Waited::Woken) | Ok(Waited::Changed) | Err(()) => {}
        }
    }
}

/// Load a window's scripts again from their files.
fn reload_window(win: &AppWindow) {
    if win.builtin.is_some() {
        builtin::load_checked(win);
    } else {
        let scripts = gather_scripts(win, true);
        load(win, scripts);
    }
    let actions = take_actions(win);
    run_actions(win, actions);
    // Its canvases start empty: the app is told their sizes again.
    win.canvas_px.store(0, Ordering::Release);
    win.push(Ev::Reloaded);
    let id = win.id();
    let (palette, look) = {
        let mut ui = win.ui.lock();
        ui.palette_dirty = false;
        ui.look.dirty = false;
        (ui.palette, ui.look.clone())
    };
    if let Some(dw) = crate::gui::desktop::DESKTOP_WM.lock().window_mut(id) {
        dw.palette = palette;
        look.apply(dw);
    }
}

/// veil_ui_reload(window).
pub fn reload(sub: &VeilSubsystem, h: Handle) -> Result<Status, Status> {
    let win = window_of(sub, h)?;
    reload_window(&win);
    Ok(status::OK)
}

/// veil_ui_canvas_info(window, id, id_len, info).
pub fn canvas_info(sub: &VeilSubsystem, h: Handle, id_ptr: u64, id_len: u64, info_ptr: u64) -> Result<Status, Status> {
    let win = window_of(sub, h)?;
    let id = read_text(id_ptr, id_len, limits::NAME_MAX)?;
    let size: u32 = get(info_ptr)?;
    if (size as usize) < core::mem::size_of::<CanvasInfo>() {
        return Err(status::TOO_SMALL);
    }
    let (w, hgt) = win.ui.lock().shell.canvas_size(&id).ok_or(status::NOT_FOUND)?;
    let info = CanvasInfo { size: core::mem::size_of::<CanvasInfo>() as u32, width: w as u32, height: hgt as u32, reserved: 0 };
    put(info_ptr, info).map(|()| status::OK)
}

/// Straight-alpha BGRA to the premultiplied 0xAARRGGBB the renderer blends.
fn premultiply(p: u32) -> u32 {
    let a = p >> 24;
    match a {
        255 => p,
        0 => 0,
        _ => {
            let ch = |shift: u32| (((p >> shift) & 0xFF) * a + 127) / 255;
            a << 24 | ch(16) << 16 | ch(8) << 8 | ch(0)
        }
    }
}

/// veil_ui_canvas_present(window, id, id_len, image).
pub fn canvas_present(sub: &VeilSubsystem, h: Handle, id_ptr: u64, id_len: u64, img_ptr: u64) -> Result<Status, Status> {
    let win = window_of(sub, h)?;
    let id = read_text(id_ptr, id_len, limits::NAME_MAX)?;
    let img: Image = get(img_ptr)?;
    if (img.size as usize) < core::mem::size_of::<Image>() || img.format != pixel_format::BGRA8 {
        return Err(status::INVALID_ARGUMENT);
    }
    if img.width == 0 || img.height == 0 || img.width > limits::CANVAS_MAX || img.height > limits::CANVAS_MAX {
        return Err(status::INVALID_ARGUMENT);
    }
    if img.stride < img.width as u64 * 4 {
        return Err(status::INVALID_ARGUMENT);
    }
    // Only what the canvas shows is copied: the rest would be cut anyway.
    let ((cw, ch), held) = {
        let ui = win.ui.lock();
        (ui.shell.canvas_size(&id).ok_or(status::NOT_FOUND)?, ui.shell.canvas_held(&id))
    };
    let w = (img.width as i32).min(cw).max(0) as usize;
    let hgt = (img.height as i32).min(ch).max(0) as usize;
    let px_count = w * hgt;
    // Every canvas of the app's, with this one's image replaced. (Two of its
    // threads presenting at once can each pass this; the budget is a bound
    // on what an app holds, not an exact count.)
    let all: usize = WINDOWS.lock().iter().filter(|o| o.pid == win.pid).map(|o| o.canvas_px.load(Ordering::Acquire)).sum();
    if all.saturating_sub(held) + px_count > CANVAS_BUDGET {
        return Err(status::NO_MEMORY);
    }
    let mut px: Vec<u32> = Vec::new();
    px.try_reserve_exact(px_count).map_err(|_| status::NO_MEMORY)?;
    if px_count > 0 {
        let row_bytes = w * 4;
        let last_row_end = img.stride.checked_mul(hgt as u64 - 1).and_then(|o| o.checked_add(row_bytes as u64)).ok_or(status::INVALID_ARGUMENT)?;
        if !crate::mm::memory::user_ptr_ok(img.pixels, last_row_end as usize) {
            return Err(status::BAD_POINTER);
        }
        let mut row = alloc::vec![0u8; row_bytes];
        for y in 0..hgt {
            if !usercopy::read(img.pixels + y as u64 * img.stride, &mut row) {
                return Err(status::BAD_POINTER);
            }
            px.extend(row.chunks_exact(4).map(|b| premultiply(u32::from_le_bytes([b[0], b[1], b[2], b[3]]))));
        }
    }
    let image = CanvasImage { w: w as i32, h: hgt as i32, px };
    let mut ui = win.ui.lock();
    match ui.shell.set_canvas(&id, image) {
        Ok(_) => {}
        // The canvas went while the pixels were copied.
        Err(_) => return Err(status::NOT_FOUND),
    }
    let total = ui.shell.canvas_pixels();
    drop(ui);
    win.canvas_px.store(total, Ordering::Release);
    DIRTY.store(true, Ordering::Release);
    Ok(status::OK)
}

// =====================================================================
// -----| the GUI task: each frame |-----
// =====================================================================

/// Handlers, live properties and layout for every app window (main loop,
/// after the shell's pump). What needs drawing again is told to gui::damage.
pub fn pump(ms: u64) {
    // The built-in apps' programs first: what they write shows this frame.
    builtin::run(ms);
    let wins: Vec<Arc<AppWindow>> = WINDOWS.lock().clone();
    // Something changed in one of them (not said which).
    let any = DIRTY.swap(false, Ordering::AcqRel);
    if wins.is_empty() {
        return;
    }
    check_down();
    // Where each window's content is, and which has the keyboard.
    // Where each window's content is (None while minimized), whether it's
    // maximized, and which has the keyboard.
    let (content, focused) = {
        let wm = crate::gui::desktop::DESKTOP_WM.lock();
        let content: BTreeMap<u32, (Option<(i32, i32, i32, i32)>, bool)> = wins
            .iter()
            .filter_map(|aw| {
                let w = wm.windows.iter().find(|w| w.id == aw.id())?;
                let shown = w.state != crate::gui::desktop::WindowState::Minimized;
                let maximized = w.state == crate::gui::desktop::WindowState::Maximized;
                let c = w.content_rect();
                let r = (c.x, c.y, c.w as i32, c.h as i32);
                Some((aw.id(), (shown.then_some(r), maximized)))
            })
            .collect();
        (content, wm.focused_id)
    };
    let theme_gen = crate::vsh::vscript::THEME_GEN.load(Ordering::Acquire);
    let needs_theme = wins.iter().any(|w| w.ui.lock().theme_gen != theme_gen);
    let system = needs_theme.then(system_theme);
    let now = now();
    let now_sec = now.hour as u64 * 3600 + now.minute as u64 * 60 + now.second as u64;
    let mut palettes: Vec<(u32, Option<ColorPalette>)> = Vec::new();
    let mut looks: Vec<(u32, Look)> = Vec::new();

    for win in &wins {
        let Some(&(area, maximized)) = content.get(&win.id()) else { continue };
        let mut changed = any;
        let mut errs: Vec<String> = Vec::new();
        let mut canvas_events: Vec<Ev> = Vec::new();
        // Scripts first, with no font lock held (the shell's paint wants it).
        {
            let mut guard = win.ui.lock();
            let ui = &mut *guard;
            if let Some(sys) = &system {
                if ui.theme_gen != theme_gen {
                    apply_theme(ui, sys);
                    ui.theme_gen = theme_gen;
                }
            }
            // WINDOW_MAXIMIZED, for a frame the script draws (its maximize
            // button's look); live properties that read it follow.
            if ui.maximized != Some(maximized) {
                ui.maximized = Some(maximized);
                ui.interp.set_global("WINDOW_MAXIMIZED", VValue::Boolean(maximized));
                changed = true;
            }
            // The keyboard went to another window: no focus ring here.
            if focused != Some(win.id()) && ui.shell.engaged() {
                ui.shell.disengage();
            }
            // 1. Element handlers the pointer and keyboard queued.
            let handlers = ui.shell.take_handlers();
            if handlers.len() > HANDLERS_PER_FRAME {
                errs.push(format!("{} clicks at once: only the first {} ran", handlers.len(), HANDLERS_PER_FRAME));
            }
            for (hd, me, clicked) in handlers.into_iter().take(HANDLERS_PER_FRAME) {
                let mut host = AppHost {
                    win,
                    shell: &mut ui.shell,
                    app_theme: &mut ui.app_theme,
                    theme_dirty: &mut ui.theme_dirty,
                    look: &mut ui.look,
                    options: &mut ui.options,
                    actions: &mut ui.actions,
                    now,
                    clicked,
                };
                if let Err(e) = ui.interp.run_handler(&hd, alloc::vec![me], &mut host) {
                    errs.push(format!("handler: {}", e));
                }
                changed = true;
            }
            if ui.theme_dirty {
                let sys = system.clone().unwrap_or_else(system_theme);
                apply_theme(ui, &sys);
            }
            // 2. Live properties.
            if ui.shell.needs_refresh(ui.interp.generation, now_sec) {
                let scopes = ui.shell.scopes();
                changed |= ui.shell.refresh(&mut Eval::new(&mut ui.interp, scopes, now), now_sec);
            }
        }
        // 3. Layout in the content box (FONTS before the window, as paint).
        {
            let fonts_guard = crate::gfx::render2d_kernel::FONTS.lock();
            let fonts = if fonts_guard.is_empty() { None } else { Some(&*fonts_guard) };
            let mut guard = win.ui.lock();
            let ui = &mut *guard;
            changed |= core::mem::replace(&mut ui.shell.state_changed, false);
            if let Some(a) = area {
                // Measuring a page of text every frame is most of what an
                // idle window costs: only when something in it, its place or
                // the fonts changed.
                let laid = Some((a, crate::gfx::render2d_kernel::FONTS_GEN.load(Ordering::Relaxed), ui_runtime::scale()));
                if changed || ui.shell.reveal || ui.laid != laid {
                    changed |= ui.shell.layout(a, fonts);
                    ui.laid = laid;
                }
            }
            changed |= core::mem::replace(&mut ui.shell.state_changed, false);
            errs.extend(ui.shell.take_errors());
            for (n, w, h) in ui.shell.take_canvas_sizes() {
                canvas_events.push(Ev::Canvas(n, w, h));
            }
            for (n, a, x, y) in ui.shell.take_canvas_pointer() {
                canvas_events.push(Ev::Pointer(n, a, x, y, keys_held()));
            }
            for (n, change, text) in ui.shell.take_field_events() {
                canvas_events.push(Ev::Field(n, change, text));
            }
            if ui.palette_dirty {
                ui.palette_dirty = false;
                palettes.push((win.id(), ui.palette));
            }
            if ui.look.dirty {
                ui.look.dirty = false;
                looks.push((win.id(), ui.look.clone()));
            }
        }
        for e in canvas_events {
            win.push(e);
        }
        for e in errs {
            win.error(e);
        }
        let actions = take_actions(win);
        run_actions(win, actions);
        if changed {
            crate::gui::damage::window(win.id());
        }
    }
    if !palettes.is_empty() || !looks.is_empty() {
        let mut wm = crate::gui::desktop::DESKTOP_WM.lock();
        for (id, p) in palettes {
            if let Some(w) = wm.window_mut(id) {
                w.palette = p;
            }
        }
        for (id, look) in looks {
            if let Some(w) = wm.window_mut(id) {
                look.apply(w);
            }
        }
    }
}

/// Draw an app window's content (desktop.rs's window loop, clipped to the
/// content box). False if `window_id` isn't an app window.
pub fn paint(window_id: u32) -> bool {
    let Some(win) = find(window_id) else { return false };
    let mut from = Some(0);
    while let Some(at) = from {
        // A built-in app's views (its canvases) are painted by its program,
        // in their place among the elements, with nothing locked.
        let view = paint_elements(&win, at);
        from = view.as_ref().map(|v| v.0);
        if let Some((_, name, rect)) = view {
            builtin::paint_view(&win, &name, rect);
        }
    }
    true
}

/// Draw the window's elements from the `from`th on. A built-in app's stop
/// at each view: where to go on from, its name and its place.
fn paint_elements(win: &AppWindow, from: usize) -> Option<(usize, String, crate::gfx::render2d::IRect)> {
    let fonts_guard = crate::gfx::render2d_kernel::FONTS.lock();
    let fonts = if fonts_guard.is_empty() { None } else { Some(&*fonts_guard) };
    let mut ui = win.ui.lock();
    if let Some(t) = crate::gui::gui_toolkit::ACTIVE_THEME.try_lock() {
        let p = ui.palette.unwrap_or(t.palette);
        let (f, b) = (p.text_primary, p.background);
        ui.shell.focus_ring = (crate::gfx::render2d::Color32::rgb(f.r, f.g, f.b), crate::gfx::render2d::Color32::rgb(b.r, b.g, b.b));
    }
    let ver = crate::gfx::render2d_kernel::FONTS_GEN.load(Ordering::Relaxed);
    let mut shared = crate::gfx::render2d_kernel::GLYPHS.try_lock();
    let mut temp = crate::gfx::font::GlyphCache::new();
    let glyphs: &mut crate::gfx::font::GlyphCache = match shared.as_mut() {
        Some(g) => &mut **g,
        None => &mut temp,
    };
    crate::gfx::render2d_kernel::with_backbuffer(|c, cache| {
        ui.shell.paint_window(from, win.builtin.is_some(), c, cache, fonts, glyphs, ver)
    })
    .flatten()
}

// =====================================================================
// -----| input (the GUI task) |-----
// =====================================================================

/// keys_held() at the last left press on an app window.
pub(super) static PRESS_HELD: AtomicU8 = AtomicU8::new(0);

/// Ctrl (1), Shift (2) and Alt (4), held now.
pub(super) fn keys_held() -> u8 {
    crate::CTRL_HELD.load(Ordering::Relaxed) as u8 | (crate::SHIFT_HELD.load(Ordering::Relaxed) as u8) << 1 | (crate::ALT_HELD.load(Ordering::Relaxed) as u8) << 2
}

/// A left press on an app window's content (desktop.rs dispatch_pending_click).
/// False if it isn't one.
pub fn press(window_id: u32, x: i32, y: i32) -> bool {
    let Some(win) = find(window_id) else { return false };
    // The pointer was over another window, or the desktop, before.
    let was = HOVERED.swap(window_id, Ordering::AcqRel);
    if was != window_id {
        leave(was);
    }
    // A drag area of a frame the script draws: the window moves, as by
    // its title bar (DESKTOP_WM after the window's lock: the order above).
    let drag = win.ui.lock().shell.drag_area_at(x, y);
    if drag {
        crate::gui::desktop::DESKTOP_WM.lock().begin_drag(window_id, x, y);
        return true;
    }
    PRESS_HELD.store(keys_held(), Ordering::Relaxed);
    win.ui.lock().shell.pointer(x, y, true, false);
    POINTER_OWNER.store(window_id, Ordering::Release);
    LAST_LEFT.store(true, Ordering::Release);
    DIRTY.store(true, Ordering::Release);
    true
}

/// The pointer left window `id`: its hover ends.
fn leave(id: u32) {
    if let Some(w) = find(id) {
        if w.builtin.is_some() {
            builtin::hover(&w, i32::MIN / 2, i32::MIN / 2);
        }
        w.ui.lock().shell.pointer(i32::MIN / 2, i32::MIN / 2, false, false);
        DIRTY.store(true, Ordering::Release);
    }
}

/// The pointer each poll (desktop.rs poll_input, after clicks): hover for
/// the app window under it, and the moves and release for the one a press
/// went to.
pub fn pointer_tick(mx: i32, my: i32, left: bool) {
    let was_left = LAST_LEFT.swap(left, Ordering::AcqRel);
    let up_edge = was_left && !left;
    let owner = POINTER_OWNER.load(Ordering::Acquire);
    if owner != 0 {
        if let Some(w) = find(owner) {
            w.ui.lock().shell.pointer(mx, my, false, up_edge);
        }
        if up_edge || find(owner).is_none() {
            POINTER_OWNER.store(0, Ordering::Release);
        }
        return;
    }
    if WINDOWS.lock().is_empty() {
        return;
    }
    // The app window whose content is topmost under the pointer, if any.
    let under = match crate::gui::desktop::DESKTOP_WM.try_lock() {
        Some(wm) => wm.content_at(mx, my).filter(|id| owns(*id)).unwrap_or(0),
        None => return,
    };
    let was = HOVERED.swap(under, Ordering::AcqRel);
    if was != under && was != 0 {
        leave(was);
    }
    if let Some(w) = find(under) {
        w.ui.lock().shell.pointer(mx, my, false, false);
        if w.builtin.is_some() {
            builtin::hover(&w, mx, my);
        }
    }
}

/// A right press on an app window's content: a built-in app's element with
/// on_right_click runs it, a view tells its program. (A process's window
/// has no use for one yet.)
pub fn right_press(window_id: u32, x: i32, y: i32) {
    let Some(win) = find(window_id).filter(|w| w.builtin.is_some()) else { return };
    let view = {
        let mut ui = win.ui.lock();
        ui.shell.right_press(x, y);
        ui.shell.canvas_at(x, y)
    };
    if let Some((name, vx, vy)) = view {
        win.push(Ev::RightPress(name, vx, vy));
    }
    DIRTY.store(true, Ordering::Release);
}

/// The wheel over an app window: a built-in app's view takes it, or what
/// scrolls there does. True if it isn't for anything else.
pub fn wheel(x: i32, y: i32, by: i32) -> bool {
    if by == 0 || WINDOWS.lock().is_empty() {
        return false;
    }
    let Some(id) = crate::gui::desktop::DESKTOP_WM.try_lock().and_then(|wm| wm.content_at(x, y)) else { return false };
    let Some(win) = find(id) else { return false };
    let mut ui = win.ui.lock();
    let view = ui.shell.canvas_at(x, y).filter(|_| win.builtin.is_some());
    if let Some((name, vx, vy)) = view {
        drop(ui);
        win.push(Ev::Wheel(name, by, crate::CTRL_HELD.load(Ordering::Relaxed), vx, vy));
        return true;
    }
    let step = ui_runtime::SCROLL_STEP * ui_runtime::scale() as i32 / 100;
    if ui.shell.scroll_at(x, y, by.saturating_mul(step)) {
        DIRTY.store(true, Ordering::Release);
        return true;
    }
    win.builtin.is_some()
}

/// The close button on an app window (DesktopWindowManager::close, which
/// holds DESKTOP_WM): the app is told, and decides. Pressed again while it
/// hasn't read that, the app is ended. False if it isn't an app window.
pub fn close_requested(window_id: u32) -> bool {
    let Some(win) = find(window_id) else { return false };
    let unread = win.queue.lock().q.iter().any(|e| matches!(e, Ev::Close));
    if win.builtin.is_some() {
        // Its program is asked in the next frame (builtin::run).
        if !unread {
            win.push(Ev::Close);
        }
    } else if unread {
        crate::serial_println!("[APPUI] {} (pid {}): closed again without answering, ending it", win.app.id, win.pid);
        if let Some(p) = crate::sched::process::PROCESSOR.lock().find(win.pid) {
            crate::nt::process::kill_process(&p, 0);
        }
    } else {
        win.push(Ev::Close);
    }
    true
}

/// The focused window, if it's an app window.
fn focused() -> Option<Arc<AppWindow>> {
    let id = crate::gui::desktop::DESKTOP_WM.try_lock()?.focused_id?;
    find(id)
}

/// Tab, Shift+Tab, the arrows, Enter and Space (main.rs, by scan code) for
/// the focused app window's elements. True if they took it.
pub fn nav_key(code: u16, shift: bool) -> bool {
    use crate::gui::ui_runtime::Nav;
    // Every scan code comes here (releases too): the rest go on untouched,
    // and nothing is locked for them.
    if !matches!(code, 0x0F | 0xE048 | 0xE04B | 0xE050 | 0xE04D | 0xE047 | 0xE04F | 0x1C | 0xE01C | 0x39) {
        return false;
    }
    if WINDOWS.lock().is_empty() {
        return false;
    }
    let Some(win) = focused() else { return false };
    let mut ui = win.ui.lock();
    if win.builtin.is_some_and(|d| d.takes_tab) && !ui.shell.field_has_keys() {
        return false;
    }
    // A field with the keyboard keeps Left/Right/Home/End, Enter and Space
    // (its caret and text); Tab and Up/Down still move the focus.
    if ui.shell.field_has_keys() && matches!(code, 0xE04B | 0xE04D | 0xE047 | 0xE04F | 0x1C | 0xE01C | 0x39) {
        return false;
    }
    let took = match code {
        0x0F => ui.shell.window_tab(!shift),
        // The arrows, Home and End move the focus only while an element
        // has it; otherwise they are the app's keys.
        0xE048 | 0xE04B if ui.shell.engaged() => ui.shell.nav(Nav::Prev),
        0xE050 | 0xE04D if ui.shell.engaged() => ui.shell.nav(Nav::Next),
        0xE047 if ui.shell.engaged() => ui.shell.nav(Nav::First),
        0xE04F if ui.shell.engaged() => ui.shell.nav(Nav::Last),
        0x1C | 0xE01C | 0x39 if ui.shell.engaged() => ui.shell.nav(Nav::Activate),
        _ => false,
    };
    if took {
        DIRTY.store(true, Ordering::Release);
    }
    took
}

/// The keys whose KEY_DOWN went to an app window and that haven't been let
/// go: the window, and each key with the name it went by.
static DOWN: Mutex<(u32, Vec<(pc_keyboard::KeyCode, String)>)> = Mutex::new((0, Vec::new()));

/// The app window KEY_DOWN events go to now: the focused one, if it asked
/// for them and neither a field of it nor anything of the desktop's (a menu,
/// a question, Start, Search, the lock screen) has the keyboard.
fn keys_target() -> Option<Arc<AppWindow>> {
    use crate::gui::desktop::{dialog_has_keys, DesktopPhase, DESKTOP_PHASE, DESKTOP_WM};
    if DesktopPhase::from_u8(DESKTOP_PHASE.load(Ordering::Acquire)) != DesktopPhase::Desktop || dialog_has_keys() || crate::gui::search::is_open() || crate::vsh::shell::has_keys() {
        return None;
    }
    let id = DESKTOP_WM.lock().focused_id?;
    let win = find(id).filter(|w| w.keys)?;
    let in_field = win.ui.lock().shell.field_has_keys();
    (!in_field).then_some(win)
}

/// Tell window `id` that the keys `keys` were let go.
fn let_go(id: u32, keys: Vec<(pc_keyboard::KeyCode, String)>) {
    let Some(win) = find(id) else { return };
    for (_, name) in keys {
        win.push(Ev::KeyChange(name, false, false, 0));
    }
}

/// Keys are down for a window that no longer gets them (another window, a
/// field or a menu has the keyboard): it hears that they were let go, as
/// their release will go elsewhere. Each frame.
fn check_down() {
    if DOWN.lock().1.is_empty() {
        return;
    }
    let target = keys_target().map_or(0, |w| w.id());
    let gone = {
        let mut d = DOWN.lock();
        if d.0 == target {
            return;
        }
        (d.0, core::mem::take(&mut d.1))
    };
    let_go(gone.0, gone.1);
}

/// Every key the desktop didn't take, down (its repeats too) and up (main.rs,
/// before what it types is worked out), for windows with KEY_DOWN and KEY_UP
/// events.
pub fn key_change(code: pc_keyboard::KeyCode, state: pc_keyboard::KeyState) {
    use pc_keyboard::KeyState;
    if WINDOWS.lock().is_empty() {
        return;
    }
    if state == KeyState::Up {
        // To the window it went down in, whoever has the keyboard now.
        let (id, name) = {
            let mut d = DOWN.lock();
            let Some(i) = d.1.iter().position(|k| k.0 == code) else { return };
            let (_, name) = d.1.remove(i);
            // The other Shift is still down: so is "shift".
            if d.1.iter().any(|k| k.1 == name) {
                return;
            }
            (d.0, name)
        };
        if let Some(win) = find(id) {
            win.push(Ev::KeyChange(name, false, false, keys_held()));
        }
        return;
    }
    check_down();
    let Some(win) = keys_target() else { return };
    let Some(name) = key_name(code) else { return };
    let repeat = {
        let mut d = DOWN.lock();
        d.0 = win.id();
        let was = d.1.iter().any(|k| k.1 == name);
        // A key with no release (a one-shot) isn't kept as down.
        if state == KeyState::Down && !d.1.iter().any(|k| k.0 == code) {
            d.1.push((code, name.clone()));
        }
        was
    };
    win.push(Ev::KeyChange(name.clone(), true, repeat, keys_held()));
    if state != KeyState::Down {
        win.push(Ev::KeyChange(name, false, false, keys_held()));
    }
}

/// A key's name in KEY_DOWN and KEY_UP events (veil_abi::event_kind): what it
/// types without Shift in the layout in use, or a word.
fn key_name(code: pc_keyboard::KeyCode) -> Option<String> {
    use pc_keyboard::KeyCode as K;
    if let Some(name) = raw_key_name(code) {
        return Some(String::from(name));
    }
    let name = match code {
        // The row of digits, which types something else on some layouts.
        K::Key0 => "0",
        K::Key1 => "1",
        K::Key2 => "2",
        K::Key3 => "3",
        K::Key4 => "4",
        K::Key5 => "5",
        K::Key6 => "6",
        K::Key7 => "7",
        K::Key8 => "8",
        K::Key9 => "9",
        K::Spacebar => "space",
        K::Return | K::NumpadEnter => "enter",
        K::Escape => "escape",
        K::Backspace => "backspace",
        K::Tab => "tab",
        K::LShift | K::RShift => "shift",
        K::LControl | K::RControl | K::RControl2 => "ctrl",
        K::LAlt => "alt",
        K::RAltGr | K::RAlt2 => if crate::sys::keyboard_layout::info().altgr { "altgr" } else { "alt" },
        K::LWin | K::RWin => "win",
        K::Apps => "menu",
        K::CapsLock => "caps_lock",
        K::NumpadLock => "num_lock",
        K::ScrollLock => "scroll_lock",
        K::PrintScreen | K::SysRq => "print_screen",
        K::PauseBreak => "pause",
        K::Numpad0 => "pad_0",
        K::Numpad1 => "pad_1",
        K::Numpad2 => "pad_2",
        K::Numpad3 => "pad_3",
        K::Numpad4 => "pad_4",
        K::Numpad5 => "pad_5",
        K::Numpad6 => "pad_6",
        K::Numpad7 => "pad_7",
        K::Numpad8 => "pad_8",
        K::Numpad9 => "pad_9",
        K::NumpadAdd => "pad_add",
        K::NumpadSubtract => "pad_subtract",
        K::NumpadMultiply => "pad_multiply",
        K::NumpadDivide => "pad_divide",
        K::NumpadPeriod => "pad_point",
        _ => {
            use crate::sys::keyboard_layout::{active, char_of};
            let c = char_of(active(), code, false, false).filter(|c| !c.is_control())?;
            return Some(c.to_lowercase().collect());
        }
    };
    Some(String::from(name))
}

/// A typed character for an app window (desktop.rs dispatch_key). False if
/// `window_id` isn't one.
pub fn key(window_id: u32, ch: char) -> bool {
    let Some(win) = find(window_id) else { return false };
    // A field with the keyboard takes it: the app gets the field's text
    // (a FIELD event), never the keys themselves.
    if win.ui.lock().shell.field_char(ch) {
        DIRTY.store(true, Ordering::Release);
        return true;
    }
    win.push(Ev::Key(Some(ch), "", keys_held()));
    true
}

/// A key without a character for an app window (dispatch_raw_key). False
/// if `window_id` isn't one.
pub fn raw_key(window_id: u32, key: pc_keyboard::KeyCode) -> bool {
    use pc_keyboard::KeyCode as K;
    let Some(win) = find(window_id) else { return false };
    let field_key = match key {
        K::ArrowLeft => Some(FieldKey::Left),
        K::ArrowRight => Some(FieldKey::Right),
        K::Home => Some(FieldKey::Home),
        K::End => Some(FieldKey::End),
        K::Delete => Some(FieldKey::Delete),
        _ => None,
    };
    if let Some(k) = field_key {
        if win.ui.lock().shell.field_key(k) {
            DIRTY.store(true, Ordering::Release);
            return true;
        }
    }
    if let Some(name) = raw_key_name(key) {
        win.push(Ev::Key(None, name, keys_held()));
    }
    true
}

/// The name of a key without a character, in KEY events.
fn raw_key_name(key: pc_keyboard::KeyCode) -> Option<&'static str> {
    use pc_keyboard::KeyCode as K;
    Some(match key {
        K::ArrowLeft => "left",
        K::ArrowRight => "right",
        K::ArrowUp => "up",
        K::ArrowDown => "down",
        K::Home => "home",
        K::End => "end",
        K::PageUp => "page_up",
        K::PageDown => "page_down",
        K::Insert => "insert",
        K::Delete => "delete",
        K::F1 => "f1",
        K::F2 => "f2",
        K::F3 => "f3",
        K::F4 => "f4",
        K::F5 => "f5",
        K::F6 => "f6",
        K::F7 => "f7",
        K::F8 => "f8",
        K::F9 => "f9",
        K::F10 => "f10",
        K::F11 => "f11",
        K::F12 => "f12",
        _ => return None,
    })
}

/// Is the user in a window of process `pid`: is the focused one its, with the
/// desktop there (not locked)?
pub(super) fn has_focus(pid: u32) -> bool {
    use crate::gui::desktop::{DesktopPhase, DESKTOP_PHASE};
    if DesktopPhase::from_u8(DESKTOP_PHASE.load(Ordering::Acquire)) != DesktopPhase::Desktop {
        return false;
    }
    let id = crate::gui::desktop::DESKTOP_WM.lock().focused_id;
    id.and_then(find).is_some_and(|w| w.pid == pid)
}

/// Does a field of app window `window_id` have the keyboard?
pub fn field_has_keys(window_id: u32) -> bool {
    find(window_id).is_some_and(|w| w.ui.lock().shell.field_has_keys())
}

/// Ctrl+V on an app window (clipboard.rs): the text goes into the field
/// that has the keyboard. False if no field has it (or it isn't an app
/// window).
pub fn paste(window_id: u32, text: &str) -> bool {
    let Some(win) = find(window_id) else { return false };
    let took = win.ui.lock().shell.field_paste(text);
    if took {
        DIRTY.store(true, Ordering::Release);
    }
    took
}

/// The app process whose secure field has the keyboard in app window
/// `window_id`, with sec.input in force (security/secure_input.rs). None
/// for any other window. DESKTOP_WM must not be held (a window's lock
/// comes first).
pub fn secure_focus(window_id: u32) -> Option<u32> {
    let win = find(window_id)?;
    if !win.secure_input() {
        return None;
    }
    win.ui.lock().shell.secure_has_keys().then_some(win.pid)
}

/// Where the app windows with sec.input in force have elements to leave out
/// of a picture of the screen (`private` ones and secure fields), by window
/// id (gui/screenshot.rs). DESKTOP_WM must not be held.
pub fn private_rects() -> Vec<(u32, Vec<crate::gfx::render2d::IRect>)> {
    let wins: Vec<Arc<AppWindow>> = WINDOWS.lock().clone();
    wins.iter()
        .filter(|w| w.secure_input())
        .filter_map(|w| {
            let rects = w.ui.lock().shell.private_rects();
            (!rects.is_empty()).then(|| (w.id(), rects))
        })
        .collect()
}

// =====================================================================
// -----| the terminal's APPUI |-----
// =====================================================================

/// One line per app window: for APPUI.
pub fn list() -> Vec<String> {
    WINDOWS
        .lock()
        .iter()
        .map(|w| {
            let ui = w.ui.lock();
            format!(
                "window {}  pid {}  {}  {} elements, {} events unread{}",
                w.id(),
                w.pid,
                w.app.id,
                ui.shell.len(),
                w.pending.load(Ordering::Acquire),
                if ui.app_theme.is_empty() { String::new() } else { format!(", APP_THEME: {}", ui.app_theme.keys().cloned().collect::<Vec<_>>().join(" ")) }
            )
        })
        .collect()
}

/// APPUI RELOAD <app id, its last part, or a window number>: the matching
/// windows load their scripts again. How many did.
pub fn reload_matching(what: &str) -> usize {
    let lower = what.to_ascii_lowercase();
    let wins: Vec<Arc<AppWindow>> = WINDOWS
        .lock()
        .iter()
        .filter(|w| {
            w.app.id == lower
                || w.app.id.rsplit('.').next() == Some(lower.as_str())
                || what.parse::<u32>().ok() == Some(w.id())
        })
        .cloned()
        .collect();
    for w in &wins {
        reload_window(w);
        crate::serial_println!("[APPUI] {} (pid {}): window {} reloaded", w.app.id, w.pid, w.id());
    }
    wins.len()
}
