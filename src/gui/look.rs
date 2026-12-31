// -----| what windows, buttons and boxes look like |-----
//
// One set of shapes, sizes and colours for everything the kernel draws
// itself: the title bar and edge of every window, the sign-in screen, and
// the buttons, fields, tick boxes and panels of the apps, questions and
// flyouts that aren't scripts. They match the shell's own (SHELL.VSH), and
// come from a script too: `/LOOK.VSH`'s LOOK object, read as the desktop's
// task starts and each time the shell does, or a shell's `set LOOK`.
// Without it (none on the disk, or a mistake in it) `Style::builtin` has the
// same values.
//
// A colour is kept as the name of a theme colour (`Ink::Of`), so it follows
// the theme, and a window with colours of its own is drawn in those.
//
// Everything here draws inside the clip (ui::clip_set) and the part a frame
// is limited to. Only the GUI task draws; `hit` (the title bar's buttons) is
// also asked from the timer interrupt, so what it reads is in atomics.

use alloc::collections::BTreeMap;
use alloc::format;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicBool, AtomicI32, AtomicU32, AtomicU64, Ordering};
use spin::Mutex;

use crate::gfx::graphics::Color;
use crate::gfx::render2d::{Borders, Color32, IRect, Paint, Shape};
use crate::gfx::render2d_kernel::with_backbuffer;
use crate::gfx::vecicon::Icon;
use crate::gui::desktop::WindowHit;
use crate::gui::gui_toolkit::{ColorPalette, Rect, ACTIVE_THEME};
use crate::gui::text::{self, Face};
use crate::vsh::vsh_lang::VValue;

/// The file, and the name of the object in it.
pub const PATH: &str = "/LOOK.VSH";
const NAME: &str = "LOOK";

// =====================================================================
// -----| the style |-----
// =====================================================================

/// A colour of the style.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Ink {
    /// The theme's: its place in `ColorPalette::all`.
    Of(u8),
    Is(Color),
}

impl Ink {
    /// The theme's colour `key` (a name `vscript::palette_index` knows).
    fn named(key: &str) -> Option<Ink> {
        crate::vsh::vscript::palette_index(key).map(|i| Ink::Of(i as u8))
    }
    pub fn of(self, p: &ColorPalette) -> Color {
        match self {
            Ink::Of(i) => p.all()[i as usize],
            Ink::Is(c) => c,
        }
    }
}

/// A line drawing (gfx::vecicon) at the size it's used at.
#[derive(Clone, Default)]
struct Drawn {
    path: String,
    px: i32,
    stroke: i32,
    mask: Vec<u8>,
}

impl Drawn {
    fn make(path: &str, px: i32, stroke: i32) -> Drawn {
        let mask = Icon::parse(path).map(|i| i.mask(px, stroke)).unwrap_or_default();
        Drawn { path: String::from(path), px, stroke, mask }
    }
    fn paint(&self, cx: i32, cy: i32, c: Color) {
        let _ = with_backbuffer(|canvas, _| canvas.blit_mask(&self.mask, self.px, self.px, cx - self.px / 2, cy - self.px / 2, ink(c), 255));
    }
}

#[derive(Clone, Copy)]
pub struct Shade {
    /// How far it reaches past the edge; 0: none.
    size: i32,
    /// How far down it falls.
    down: i32,
    /// Of 255.
    opacity: i32,
}

#[derive(Clone)]
pub struct Style {
    title_height: i32,
    title: Ink,
    title_text: Ink,
    idle: Ink,
    idle_text: Ink,
    centred: bool,
    title_padding: i32,
    order: Vec<WindowHit>,
    left: bool,
    cap: (i32, i32),
    cap_radius: i32,
    cap_gap: i32,
    cap_edge: i32,
    cap_hover: Ink,
    close_hover: Ink,
    close_text: Ink,
    icon_size: i32,
    icon_stroke: i32,
    minimize: Drawn,
    maximize: Drawn,
    restore: Drawn,
    close: Drawn,

    window_radius: i32,
    window_border: Ink,
    window_shade: Shade,

    panel: Ink,
    panel_border: Ink,
    panel_radius: i32,
    panel_shade: Shade,

    button_radius: i32,
    button: Ink,
    button_text: Ink,
    button_border: Ink,
    button_hover: Ink,
    main: Ink,
    main_text: Ink,
    main_hover: Ink,
    disabled_text: Ink,

    field_radius: i32,
    field: Ink,
    field_border: Ink,
    field_focus: Ink,

    check_size: i32,
    check_radius: i32,
    check: Ink,
    check_border: Ink,
    check_on: Ink,
    check_mark: Ink,
    check_stroke: i32,
    mark: Drawn,

    row_radius: i32,
    row_chosen: Ink,
    row_hover: Ink,
}

fn key(name: &str) -> Ink {
    Ink::named(name).unwrap_or(Ink::Of(0))
}

impl Style {
    /// As the /LOOK.VSH that VEILOS ships has it.
    fn builtin() -> Style {
        let mut s = Style {
            title_height: 32,
            title: key("titlebar"),
            title_text: key("titlebar_text"),
            idle: key("background"),
            idle_text: key("foreground_dim"),
            centred: false,
            title_padding: 12,
            order: alloc::vec![WindowHit::Minimize, WindowHit::MaximizeRestore, WindowHit::Close],
            left: false,
            cap: (34, 24),
            cap_radius: 6,
            cap_gap: 2,
            cap_edge: 4,
            cap_hover: key("border"),
            close_hover: key("danger"),
            close_text: Ink::Is(Color { r: 255, g: 255, b: 255 }),
            icon_size: 16,
            icon_stroke: 435,
            minimize: Drawn { path: String::from("M6 12h12"), ..Drawn::default() },
            maximize: Drawn { path: String::from("M6.5 6.5h11v11h-11z"), ..Drawn::default() },
            restore: Drawn { path: String::from("M9 9V5.5h9.5V15H15M5.5 9H15v9.5H5.5z"), ..Drawn::default() },
            close: Drawn { path: String::from("M6.5 6.5l11 11M17.5 6.5l-11 11"), ..Drawn::default() },
            window_radius: 10,
            window_border: key("border"),
            window_shade: Shade { size: 14, down: 4, opacity: 140 },
            panel: key("surface_raised"),
            panel_border: key("border"),
            panel_radius: 10,
            panel_shade: Shade { size: 20, down: 6, opacity: 140 },
            button_radius: 6,
            button: key("background"),
            button_text: key("foreground"),
            button_border: key("border"),
            button_hover: key("border"),
            main: key("accent"),
            main_text: key("on_accent"),
            main_hover: key("accent_hover"),
            disabled_text: key("text_disabled"),
            field_radius: 6,
            field: key("background"),
            field_border: key("border"),
            field_focus: key("accent"),
            check_size: 18,
            check_radius: 5,
            check: key("background"),
            check_border: key("foreground_dim"),
            check_on: key("accent"),
            check_mark: key("on_accent"),
            check_stroke: 666,
            mark: Drawn { path: String::from("M6 12.5l4 4l8-9"), ..Drawn::default() },
            row_radius: 6,
            row_chosen: key("selection"),
            row_hover: key("border"),
        };
        s.draw_icons();
        s
    }

    fn draw_icons(&mut self) {
        for d in [&mut self.minimize, &mut self.maximize, &mut self.restore, &mut self.close] {
            *d = Drawn::make(&d.path, self.icon_size, self.icon_stroke);
        }
        self.mark = Drawn::make(&self.mark.path, self.check_size, self.check_stroke);
    }

    /// Set `group`'s `name`. Err: what's wrong with it.
    fn set(&mut self, group: &str, name: &str, v: &VValue) -> Result<(), String> {
        let bad = |what: &str| format!("LOOK[{}][{}] expects {}", group, name, what);
        let ink = || match v {
            VValue::String(s) if !s.starts_with('#') => Ink::named(s).ok_or_else(|| bad("a theme colour's name or a colour")),
            v => crate::vsh::vscript::theme_color(name, v).map(Ink::Is).map_err(|_| bad("a theme colour's name or a colour")),
        };
        let px = |lo: i64, hi: i64| match v {
            VValue::Integer(n) if (lo..=hi).contains(n) => Ok(*n as i32),
            _ => Err(bad(&format!("a whole number from {} to {}", lo, hi))),
        };
        // A number of thousandths, from 0 to `hi`.
        let part = |hi: i32| {
            let n = match v {
                VValue::Integer(n) => (*n).clamp(-1, 1000) as i32 * 1000,
                VValue::Float(f) if *f >= 0.0 && *f <= 1000.0 => (*f * 1000.0) as i32,
                _ => -1,
            };
            if (0..=hi).contains(&n) { Ok(n) } else { Err(bad(&format!("a number from 0 to {}", hi / 1000))) }
        };
        let path = || match v {
            VValue::String(s) => Icon::parse(s).map(|_| Drawn { path: s.clone(), ..Drawn::default() }).map_err(|e| format!("LOOK[{}][{}]: {}", group, name, e)),
            _ => Err(bad("an icon's path")),
        };
        let word = |a: &str, b: &str| match v {
            VValue::String(s) if s == a => Ok(false),
            VValue::String(s) if s == b => Ok(true),
            _ => Err(bad(&format!("\"{}\" or \"{}\"", a, b))),
        };
        match (group, name) {
            ("title_bar", "height") => self.title_height = px(24, 64)?,
            ("title_bar", "color") => self.title = ink()?,
            ("title_bar", "text") => self.title_text = ink()?,
            ("title_bar", "idle_color") => self.idle = ink()?,
            ("title_bar", "idle_text") => self.idle_text = ink()?,
            ("title_bar", "align") => self.centred = word("left", "center")?,
            ("title_bar", "padding") => self.title_padding = px(0, 64)?,
            ("title_bar", "buttons") => {
                let names = || bad("a list of \"minimize\", \"maximize\" and \"close\"");
                let VValue::Array(items) = v else { return Err(names()) };
                let mut order = Vec::new();
                for i in items {
                    let hit = match i {
                        VValue::String(s) if s == "minimize" => WindowHit::Minimize,
                        VValue::String(s) if s == "maximize" => WindowHit::MaximizeRestore,
                        VValue::String(s) if s == "close" => WindowHit::Close,
                        _ => return Err(names()),
                    };
                    if order.contains(&hit) {
                        return Err(names());
                    }
                    order.push(hit);
                }
                self.order = order;
            }
            ("title_bar", "side") => self.left = word("right", "left")?,
            ("title_bar", "button_size") => match v {
                VValue::Array(a) => match a.as_slice() {
                    [VValue::Integer(w), VValue::Integer(h)] if (12..=96).contains(w) && (12..=64).contains(h) => self.cap = (*w as i32, *h as i32),
                    _ => return Err(bad("(width, height)")),
                },
                _ => return Err(bad("(width, height)")),
            },
            ("title_bar", "button_radius") => self.cap_radius = px(0, 32)?,
            ("title_bar", "button_gap") => self.cap_gap = px(0, 32)?,
            ("title_bar", "button_edge") => self.cap_edge = px(0, 32)?,
            ("title_bar", "hover") => self.cap_hover = ink()?,
            ("title_bar", "close_hover") => self.close_hover = ink()?,
            ("title_bar", "close_text") => self.close_text = ink()?,
            ("title_bar", "icon_size") => self.icon_size = px(8, 48)?,
            ("title_bar", "icon_stroke") => self.icon_stroke = part(8000)? * 256 / 1000,
            ("title_bar", "minimize") => self.minimize = path()?,
            ("title_bar", "maximize") => self.maximize = path()?,
            ("title_bar", "restore") => self.restore = path()?,
            ("title_bar", "close") => self.close = path()?,

            ("window", "radius") => self.window_radius = px(0, 24)?,
            ("window", "border") => self.window_border = ink()?,
            ("window", "shadow_size") => self.window_shade.size = px(0, 48)?,
            ("window", "shadow_down") => self.window_shade.down = px(0, 48)?,
            ("window", "shadow_opacity") => self.window_shade.opacity = part(1000)? * 255 / 1000,

            ("panel", "color") => self.panel = ink()?,
            ("panel", "border") => self.panel_border = ink()?,
            ("panel", "radius") => self.panel_radius = px(0, 24)?,
            ("panel", "shadow_size") => self.panel_shade.size = px(0, 48)?,
            ("panel", "shadow_down") => self.panel_shade.down = px(0, 48)?,
            ("panel", "shadow_opacity") => self.panel_shade.opacity = part(1000)? * 255 / 1000,

            ("button", "radius") => self.button_radius = px(0, 32)?,
            ("button", "color") => self.button = ink()?,
            ("button", "text") => self.button_text = ink()?,
            ("button", "border") => self.button_border = ink()?,
            ("button", "hover") => self.button_hover = ink()?,
            ("button", "main") => self.main = ink()?,
            ("button", "main_text") => self.main_text = ink()?,
            ("button", "main_hover") => self.main_hover = ink()?,
            ("button", "disabled_text") => self.disabled_text = ink()?,

            ("field", "radius") => self.field_radius = px(0, 32)?,
            ("field", "color") => self.field = ink()?,
            ("field", "border") => self.field_border = ink()?,
            ("field", "focus") => self.field_focus = ink()?,

            ("check", "size") => self.check_size = px(12, 32)?,
            ("check", "radius") => self.check_radius = px(0, 16)?,
            ("check", "color") => self.check = ink()?,
            ("check", "border") => self.check_border = ink()?,
            ("check", "on") => self.check_on = ink()?,
            ("check", "mark") => self.check_mark = ink()?,
            ("check", "icon") => self.mark = path()?,
            ("check", "icon_stroke") => self.check_stroke = part(8000)? * 256 / 1000,

            ("row", "radius") => self.row_radius = px(0, 32)?,
            ("row", "chosen") => self.row_chosen = ink()?,
            ("row", "hover") => self.row_hover = ink()?,
            _ => return Err(format!("LOOK[{}] has no '{}'", group, name)),
        }
        Ok(())
    }
}

static STYLE: Mutex<Option<Arc<Style>>> = Mutex::new(None);
/// Bumped with each change of the style (gui::damage draws all of it again).
pub static GEN: AtomicU64 = AtomicU64::new(0);

fn style() -> Arc<Style> {
    STYLE.lock().get_or_insert_with(|| Arc::new(Style::builtin())).clone()
}

fn use_style(s: Style) {
    METRICS.keep(&s);
    ACTIVE_THEME.lock().titlebar_height = s.title_height as u32;
    let old = STYLE.lock().replace(Arc::new(s));
    drop(old);
    GEN.fetch_add(1, Ordering::Release);
    crate::gui::damage::all();
}

/// `obj`'s values over `base`'s. Nothing changes if one of them is wrong.
fn with(base: Style, obj: &BTreeMap<String, VValue>) -> Result<Style, String> {
    let mut s = base;
    for (group, v) in obj {
        let VValue::Object(values) = v else { return Err(format!("LOOK[{}] expects an object", group)) };
        for (name, v) in values {
            s.set(group, name, v)?;
        }
    }
    s.draw_icons();
    Ok(s)
}

/// `set LOOK = { ... }` in a shell: over what's in use.
pub fn apply(obj: &BTreeMap<String, VValue>) -> Result<(), String> {
    let now = (*style()).clone();
    use_style(with(now, obj)?);
    Ok(())
}

/// The style of /LOOK.VSH, or the built-in one without it or in safe mode.
pub fn load() {
    let read = if crate::sys::recovery::safe_mode() || crate::fs::vfs::VFS.stat(PATH).is_none() {
        Ok(Style::builtin())
    } else {
        crate::gui::personal::object_in(PATH, NAME).and_then(|o| with(Style::builtin(), &o))
    };
    use_style(read.unwrap_or_else(|e| {
        crate::serial_println!("[LOOK] {}: not used: {}", PATH, e);
        Style::builtin()
    }));
}

// =====================================================================
// -----| a window's title bar, edge and shadow |-----
// =====================================================================

/// What the timer interrupt needs of the style.
struct Metrics {
    height: AtomicI32,
    cap_w: AtomicI32,
    cap_h: AtomicI32,
    gap: AtomicI32,
    edge: AtomicI32,
    left: AtomicBool,
    /// Two bits a button, the first in the lowest: 1 minimize, 2 maximize,
    /// 3 close, 0 no more.
    order: AtomicU32,
    radius: AtomicI32,
    shadow: AtomicI32,
    down: AtomicI32,
}

static METRICS: Metrics = Metrics {
    height: AtomicI32::new(32),
    cap_w: AtomicI32::new(34),
    cap_h: AtomicI32::new(24),
    gap: AtomicI32::new(2),
    edge: AtomicI32::new(4),
    left: AtomicBool::new(false),
    order: AtomicU32::new(0b11_10_01),
    radius: AtomicI32::new(10),
    shadow: AtomicI32::new(14),
    down: AtomicI32::new(4),
};

/// The theme has square corners (`border_radius: 0`).
static SQUARE: AtomicBool = AtomicBool::new(false);

/// The theme's border_radius (vscript::apply_theme_object).
pub fn set_theme_radius(r: u32) {
    SQUARE.store(r == 0, Ordering::Relaxed);
}

impl Metrics {
    fn keep(&self, s: &Style) {
        let mut order = 0;
        for (i, b) in s.order.iter().take(3).enumerate() {
            order |= match b {
                WindowHit::Minimize => 1,
                WindowHit::MaximizeRestore => 2,
                _ => 3,
            } << (2 * i);
        }
        let shadow = if s.window_shade.opacity == 0 { 0 } else { s.window_shade.size };
        for (slot, v) in [
            (&self.height, s.title_height), (&self.cap_w, s.cap.0), (&self.cap_h, s.cap.1.min(s.title_height)), (&self.gap, s.cap_gap),
            (&self.edge, s.cap_edge), (&self.radius, s.window_radius), (&self.shadow, shadow), (&self.down, s.window_shade.down),
        ] {
            slot.store(v, Ordering::Relaxed);
        }
        self.left.store(s.left, Ordering::Relaxed);
        self.order.store(order, Ordering::Relaxed);
    }
}

/// A radius of the style, or 0 in a theme with square corners.
pub fn corner(r: i32) -> i32 {
    if SQUARE.load(Ordering::Relaxed) { 0 } else { r }
}

/// The corners of a window that says nothing about its own.
pub fn window_radius() -> i32 {
    corner(METRICS.radius.load(Ordering::Relaxed))
}

/// The height of a title bar.
pub fn title_height() -> i32 {
    METRICS.height.load(Ordering::Relaxed)
}

/// Which of the title bar's buttons a window has.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Caps {
    pub minimize: bool,
    pub maximize: bool,
}

/// The buttons in the title bar of a window at `r`, left to right.
pub fn caption_buttons(r: Rect, caps: Caps) -> [Option<(WindowHit, Rect)>; 3] {
    let m = &METRICS;
    let get = |a: &AtomicI32| a.load(Ordering::Relaxed);
    let (w, h, gap, edge) = (get(&m.cap_w), get(&m.cap_h), get(&m.gap), get(&m.edge));
    let order = m.order.load(Ordering::Relaxed);
    let mut hits = [None; 3];
    let mut n = 0;
    for i in 0..3 {
        let hit = match order >> (2 * i) & 3 {
            1 if caps.minimize => WindowHit::Minimize,
            2 if caps.maximize => WindowHit::MaximizeRestore,
            3 => WindowHit::Close,
            _ => continue,
        };
        hits[n] = Some(hit);
        n += 1;
    }
    let all = n as i32 * (w + gap) - gap;
    let x0 = if m.left.load(Ordering::Relaxed) { r.x + edge } else { r.x + r.w as i32 - edge - all };
    let y = r.y + (get(&m.height) - h) / 2;
    let mut out = [None; 3];
    for (i, hit) in hits.into_iter().enumerate() {
        out[i] = hit.map(|hit| (hit, Rect::new(x0 + i as i32 * (w + gap), y, w as u32, h as u32)));
    }
    out
}

/// The button of the title bar at (x, y). A maximized window's reach up to
/// the screen's edge and to the side they're at, so that a push of the
/// pointer into the corner is on one. Called from the timer interrupt too.
pub fn hit(r: Rect, caps: Caps, maximized: bool, x: i32, y: i32) -> Option<WindowHit> {
    let left = METRICS.left.load(Ordering::Relaxed);
    let all = caption_buttons(r, caps);
    let last = all.iter().flatten().count().wrapping_sub(1);
    for (i, (hit, b)) in all.iter().flatten().enumerate() {
        let (mut x0, mut x1, mut y0) = (b.x, b.x + b.w as i32, b.y);
        if maximized {
            y0 = r.y;
            if left && i == 0 {
                x0 = r.x;
            }
            if !left && i == last {
                x1 = r.x + r.w as i32;
            }
        }
        if x >= x0 && x < x1 && y >= y0 && y < b.y + b.h as i32 {
            return Some(*hit);
        }
    }
    None
}

/// The title bar's button under the pointer: window << 8 | button, 0: none.
static HOVER: AtomicU64 = AtomicU64::new(0);

fn hit_code(hit: WindowHit) -> u64 {
    match hit {
        WindowHit::Minimize => 1,
        WindowHit::MaximizeRestore => 2,
        WindowHit::Close => 3,
        _ => 0,
    }
}

/// The pointer is on `on`'s title bar button, or on none (gui::pointer).
/// The title bars that changes are drawn again.
fn hover(on: Option<(u32, WindowHit)>) {
    let now = on.map_or(0, |(id, h)| match hit_code(h) {
        0 => 0,
        c => (id as u64) << 8 | c,
    });
    let was = HOVER.swap(now, Ordering::Relaxed);
    if was == now {
        return;
    }
    let Some(wm) = crate::gui::desktop::DESKTOP_WM.try_lock() else { return crate::gui::damage::all() };
    for code in [was, now] {
        let id = (code >> 8) as u32;
        if let Some(w) = wm.windows.iter().find(|w| code != 0 && w.id == id) {
            crate::gui::damage::window_part(id, IRect::new(w.rect.x, w.rect.y, w.rect.w as i32, title_height()));
        }
    }
}

/// How a window's title bar shows.
pub struct Caption<'a> {
    pub id: u32,
    pub title: &'a str,
    /// It has the keyboard.
    pub active: bool,
    pub maximized: bool,
    pub caps: Caps,
}

/// The title bar of a window at `r`.
pub fn title_bar(r: Rect, c: &Caption, p: &ColorPalette) {
    let s = style();
    let (back, ink_) = if c.active { (s.title, s.title_text) } else { (s.idle, s.idle_text) };
    let (back, words) = (back.of(p), ink_.of(p));
    fill(Rect::new(r.x, r.y, r.w, s.title_height as u32), back);
    let hover = HOVER.load(Ordering::Relaxed);
    let buttons = caption_buttons(r, c.caps);
    // The words have the room the buttons leave.
    let (mut x0, mut x1) = (r.x + s.title_padding, r.x + r.w as i32 - s.title_padding);
    for (hit, b) in buttons.iter().flatten() {
        if s.left {
            x0 = x0.max(b.x + b.w as i32 + s.title_padding / 2);
        } else {
            x1 = x1.min(b.x - s.title_padding / 2);
        }
        let on = hover != 0 && hover == (c.id as u64) << 8 | hit_code(*hit);
        let mut sign = words;
        if on {
            let closing = *hit == WindowHit::Close;
            round(*b, corner(s.cap_radius), if closing { s.close_hover } else { s.cap_hover }.of(p));
            sign = if closing { s.close_text } else { s.title_text }.of(p);
        }
        let icon = match hit {
            WindowHit::Minimize => &s.minimize,
            WindowHit::Close => &s.close,
            _ if c.maximized => &s.restore,
            _ => &s.maximize,
        };
        icon.paint(b.x + b.w as i32 / 2, b.y + b.h as i32 / 2, sign);
    }
    if x1 > x0 {
        let shown = text::fit(Face::Ui, c.title, x1 - x0);
        let y = r.y + s.title_height / 2 - 4;
        let x = if s.centred { (r.x + (r.w as i32 - text::measure(Face::Ui, &shown)) / 2).clamp(x0, (x1 - text::measure(Face::Ui, &shown)).max(x0)) } else { x0 };
        text::draw(Face::Ui, &shown, x, y, words);
    }
}

/// The colour of a window's edge.
pub fn window_border(p: &ColorPalette) -> Color {
    style().window_border.of(p)
}

/// How far past each edge a window's shadow goes: left, top, right, bottom.
pub fn shadow_margins() -> [i32; 4] {
    margins(METRICS.shadow.load(Ordering::Relaxed), METRICS.down.load(Ordering::Relaxed))
}

fn margins(size: i32, down: i32) -> [i32; 4] {
    if size == 0 { [0; 4] } else { [size, (size - down).max(0), size, size + down] }
}

/// The shadow of a window at `r` with corners of `radius`: only around it
/// (and in the corners it's cut away at), before it's drawn.
pub fn window_shadow(r: Rect, radius: i32) {
    shadow(r, radius, style().window_shade);
}

/// A soft shadow around `r`: what a blurred copy of the rectangle, `down`
/// below it, covers of each pixel. A blurred rectangle is the product of its
/// two sides', so a row is made from one row of numbers; the inside, which
/// the box covers, isn't drawn.
fn shadow(r: Rect, radius: i32, shade: Shade) {
    let (e, down) = (shade.size, shade.down);
    if e == 0 || shade.opacity == 0 || r.w == 0 || r.h == 0 {
        return;
    }
    let (w, h) = (r.w as i32, r.h as i32);
    let [l, t, rt, b] = margins(e, down);
    // How much of the blurred side `n` long is at `at` (0 to 255): smooth
    // from `e` outside each end to `e` inside it.
    let side = |at: i32, n: i32| -> i32 {
        let up = |d: i32| {
            let v = ((d + e) * 2 + 1).clamp(0, 4 * e) * 256 / (4 * e);
            (v * v * (768 - 2 * v)) >> 16
        };
        ((up(at) + up(n - 1 - at) - 256).clamp(0, 256) * 255) >> 8
    };
    let across: Vec<u32> = (-l..w + rt).map(|x| (side(x, w) * shade.opacity) as u32).collect();
    let _ = with_backbuffer(|c, _| {
        let clip = c.clip();
        let mut row = alloc::vec![0u8; across.len()];
        // What `row` was made for: beside a tall box, most rows are the same.
        let mut made = 0;
        for y in (-t).max(clip.y - r.y)..(h + b).min(clip.bottom() - r.y) {
            let v = side(y - down, h) as u32;
            if v == 0 {
                continue;
            }
            if v != made {
                made = v;
                for (o, a) in row.iter_mut().zip(&across) {
                    *o = (*a * v / (255 * 255)) as u8;
                }
            }
            // Beside the box, and under its round corners.
            let cut = if y < 0 || y >= h { w } else if y < radius || y >= h - radius { radius.min(w) } else { 0 };
            if cut == w {
                c.darken_row(r.x - l, r.y + y, &row);
            } else {
                c.darken_row(r.x - l, r.y + y, &row[..(l + cut) as usize]);
                c.darken_row(r.x + w - cut, r.y + y, &row[(l + w - cut) as usize..]);
            }
        }
    });
}

// =====================================================================
// -----| shapes |-----
// =====================================================================

fn ink(c: Color) -> Color32 {
    Color32::rgb(c.r, c.g, c.b)
}

fn irect(r: Rect) -> IRect {
    IRect::new(r.x, r.y, r.w as i32, r.h as i32)
}

fn fill(r: Rect, c: Color) {
    crate::gui::gui_toolkit::Renderer::new(0).fill_rect(r, c);
}

/// `r` filled, its corners rounded and smooth.
pub fn round(r: Rect, radius: i32, c: Color) {
    if radius <= 0 {
        return fill(r, c);
    }
    let _ = with_backbuffer(|canvas, cache| canvas.fill_shape(&Shape::rounded(irect(r), radius as u16), &Paint::Solid(ink(c)), 255, cache));
}

/// A line `width` wide inside `r`'s edge, its corners rounded and smooth.
pub fn round_line(r: Rect, radius: i32, width: i32, c: Color) {
    let _ = with_backbuffer(|canvas, cache| {
        canvas.stroke_shape(&Shape::rounded(irect(r), radius.max(0) as u16), &Borders::uniform(width as u16), &Paint::Solid(ink(c)), 255, cache)
    });
}

fn boxed(r: Rect, radius: i32, back: Color, edge: Color) {
    round(r, radius, back);
    if edge != back {
        round_line(r, radius, 1, edge);
    }
}

/// `c`, `t` of 100 of the way to `to`.
pub fn mix(c: Color, to: Color, t: u32) -> Color {
    let m = |a: u8, b: u8| ((a as u32 * (100 - t) + b as u32 * t) / 100) as u8;
    Color { r: m(c.r, to.r), g: m(c.g, to.g), b: m(c.b, to.b) }
}

// =====================================================================
// -----| panels, buttons, fields |-----
// =====================================================================

/// A button drawn, where the pointer being on it shows.
struct Spot {
    /// The window it's in; 0: above the windows.
    win: u32,
    r: Rect,
    /// It was last drawn with the pointer on it.
    hot: bool,
}

static SPOTS: Mutex<Vec<Spot>> = Mutex::new(Vec::new());
/// What is being drawn: a window's id, 0 for what is above the windows, or
/// `NOTHING` (the sign-in screen, which has a way of its own).
static DRAWING: AtomicU32 = AtomicU32::new(NOTHING);
pub const NOTHING: u32 = u32::MAX;
/// Where the pointer is (y << 32 | x), and the window it's over the content
/// of (0: none).
static AT: AtomicU64 = AtomicU64::new(u64::MAX);
static OVER: AtomicU32 = AtomicU32::new(0);

/// `win` is drawn from here on (desktop::paint_all).
pub fn drawing(win: u32) {
    if win != NOTHING {
        let mut spots = SPOTS.lock();
        spots.retain(|s| s.win != win);
        // (Closed windows' are left behind.)
        if spots.len() > 512 {
            spots.clear();
        }
    }
    DRAWING.store(win, Ordering::Relaxed);
}

fn on_it(win: u32, r: &Rect) -> bool {
    let at = AT.load(Ordering::Relaxed);
    (win == 0 || win == OVER.load(Ordering::Relaxed)) && r.contains(at as u32 as i32, (at >> 32) as u32 as i32)
}

/// The pointer is on `r`, a button being drawn. It's drawn again when that
/// changes.
pub fn hovered(r: Rect) -> bool {
    let win = DRAWING.load(Ordering::Relaxed);
    if win == NOTHING {
        return false;
    }
    let hot = on_it(win, &r);
    SPOTS.lock().push(Spot { win, r, hot });
    hot
}

/// The pointer is at (x, y), over `on` (gui::pointer): the title bars and
/// buttons it came onto or left are drawn again, and nothing else.
pub fn pointer_at(x: i32, y: i32, on: Option<(u32, WindowHit)>) {
    hover(on);
    AT.store((y as u32 as u64) << 32 | x as u32 as u64, Ordering::Relaxed);
    OVER.store(on.filter(|o| o.1 == WindowHit::Content).map_or(0, |o| o.0), Ordering::Relaxed);
    for s in SPOTS.lock().iter_mut() {
        let hot = on_it(s.win, &s.r);
        if hot != s.hot {
            s.hot = hot;
            crate::gui::damage::rect(irect(s.r));
        }
    }
}

/// A box on top of the windows, its shadow with it.
pub fn panel(r: Rect, p: &ColorPalette) {
    let s = style();
    let radius = corner(s.panel_radius);
    shadow(r, radius, s.panel_shade);
    boxed(r, radius, s.panel.of(p), s.panel_border.of(p));
}

/// A box inside a window or a panel, in `back`.
pub fn card(r: Rect, back: Color, p: &ColorPalette) {
    let s = style();
    boxed(r, corner(s.button_radius + 2), back, s.panel_border.of(p));
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind {
    Plain,
    /// The one Enter presses, or that is on.
    Main,
    /// Something is lost by it.
    Danger,
    /// Nothing happens.
    Off,
    /// No box until the pointer is on it.
    Bare,
}

impl Kind {
    /// `Main` if so, or else `Plain`.
    pub fn main(yes: bool) -> Kind {
        if yes { Kind::Main } else { Kind::Plain }
    }
    /// This, or `Off`.
    pub fn when(self, usable: bool) -> Kind {
        if usable { self } else { Kind::Off }
    }
}

const WHITE: Color = Color { r: 255, g: 255, b: 255 };

/// A button's box, `on` if the pointer is on it. Returns the colour for
/// what is on it.
pub fn button_box(r: Rect, kind: Kind, on: bool, p: &ColorPalette) -> Color {
    let s = style();
    let radius = corner(s.button_radius);
    let border = s.button_border.of(p);
    match kind {
        Kind::Main => {
            boxed(r, radius, if on { s.main_hover } else { s.main }.of(p), if on { s.main_hover } else { s.main }.of(p));
            s.main_text.of(p)
        }
        Kind::Danger => {
            let back = if on { mix(p.danger, WHITE, 12) } else { p.danger };
            boxed(r, radius, back, back);
            crate::gui::gui_toolkit::text_on(back)
        }
        Kind::Off => {
            boxed(r, radius, s.button.of(p), border);
            s.disabled_text.of(p)
        }
        Kind::Bare => {
            if on {
                round(r, radius, s.button_hover.of(p));
            }
            s.button_text.of(p)
        }
        Kind::Plain => {
            // (In a theme of few colours, hovering is an edge twice as wide.)
            let over = s.button_hover.of(p);
            if on && SQUARE.load(Ordering::Relaxed) {
                boxed(r, radius, s.button.of(p), border);
                round_line(r, radius, 2, border);
            } else {
                boxed(r, radius, if on { over } else { s.button.of(p) }, border);
            }
            s.button_text.of(p)
        }
    }
}

/// A button with `label` in the middle.
pub fn button(r: Rect, label: &str, kind: Kind, p: &ColorPalette) {
    button_as(r, label, kind, hovered(r), p);
}

/// `button`, the pointer on it or not as `on` says.
pub fn button_as(r: Rect, label: &str, kind: Kind, on: bool, p: &ColorPalette) {
    let c = button_box(r, kind, on, p);
    let (w, y) = (text::measure(Face::Ui, label), r.y + r.h as i32 / 2 - 4);
    if w <= r.w as i32 - 6 {
        text::draw(Face::Ui, label, r.x + (r.w as i32 - w) / 2, y, c);
    } else {
        text::draw_centred(Face::Ui, &text::fit(Face::Ui, label, r.w as i32 - 6), r.x + r.w as i32 / 2, y, c);
    }
}

/// A button with a filled icon in the middle.
pub fn sign_button(r: Rect, path: &str, px: i32, kind: Kind, p: &ColorPalette) {
    let c = button_box(r, kind, hovered(r), p);
    icon_of(path, r.x + r.w as i32 / 2, r.y + r.h as i32 / 2, px, 0, c);
}

/// A button with an icon (gfx::vecicon's text) `px` big in the middle.
pub fn icon_button(r: Rect, path: &str, px: i32, kind: Kind, p: &ColorPalette) {
    let c = button_box(r, kind, hovered(r), p);
    icon(path, r.x + r.w as i32 / 2, r.y + r.h as i32 / 2, px, c);
}

/// Icons drawn before: they're made once for each size.
static ICONS: Mutex<Vec<Drawn>> = Mutex::new(Vec::new());

/// The icon `path` (gfx::vecicon's text), `px` big, its middle at (cx, cy).
pub fn icon(path: &str, cx: i32, cy: i32, px: i32, c: Color) {
    icon_of(path, cx, cy, px, 461, c);
}

/// `icon` with lines `stroke` / 256 wide, or filled (0).
pub fn icon_of(path: &str, cx: i32, cy: i32, px: i32, stroke: i32, c: Color) {
    let mut icons = ICONS.lock();
    if let Some(d) = icons.iter().find(|d| d.px == px && d.stroke == stroke && d.path == path) {
        return d.paint(cx, cy, c);
    }
    if icons.len() >= 64 {
        icons.remove(0);
    }
    let d = Drawn::make(path, px, stroke);
    d.paint(cx, cy, c);
    icons.push(d);
}

/// What a panel is about, at the top of it: (x, y) as `text::draw` has them.
pub fn title(s: &str, x: i32, y: i32, w: i32, p: &ColorPalette) {
    let px = text::ui_px() + 3;
    text::draw_px(&text::fit_px(s, px, w), x, y + 4, px, p.text_primary);
}

/// The style's own icon for closing something.
pub fn close_icon(cx: i32, cy: i32, c: Color) {
    style().close.paint(cx, cy, c);
}

/// A box to type in, `focus` while that's where typing goes.
pub fn field(r: Rect, focus: bool, p: &ColorPalette) {
    let s = style();
    boxed(r, corner(s.field_radius), s.field.of(p), if focus { s.field_focus } else { s.field_border }.of(p));
}

/// The side of a tick box.
pub fn check_size() -> i32 {
    style().check_size
}

/// A tick box, its top left at (x, y).
pub fn check(x: i32, y: i32, on: bool, hover: bool, p: &ColorPalette) {
    let s = style();
    let n = s.check_size;
    let r = Rect::new(x, y, n as u32, n as u32);
    let radius = corner(s.check_radius);
    if on {
        let c = s.check_on.of(p);
        boxed(r, radius, c, c);
        s.mark.paint(x + n / 2, y + n / 2, s.check_mark.of(p));
    } else {
        boxed(r, radius, s.check.of(p), if hover { s.check_on } else { s.check_border }.of(p));
    }
}

/// The chosen line of a list. Returns the colour for its words.
pub fn chosen(r: Rect, p: &ColorPalette) -> Color {
    let s = style();
    let c = s.row_chosen.of(p);
    round(r, corner(s.row_radius), c);
    // (A light theme's is pale, a high-contrast one's cyan.)
    if text::reads(p.text_primary, c) { p.text_primary } else { crate::gui::gui_toolkit::text_on(c) }
}

/// The line of a list that the pointer is on.
pub fn row_hover(r: Rect, p: &ColorPalette) {
    let s = style();
    round(r, corner(s.row_radius), s.row_hover.of(p));
}

/// A bar `r` filled to `part` of 1000: progress, or a slider with a `knob`.
pub fn bar(r: Rect, part: i32, knob: bool, on: Color, p: &ColorPalette) {
    let s = style();
    let radius = corner(r.h as i32 / 2);
    round(r, radius, s.button_border.of(p));
    let w = (r.w as i64 * part.clamp(0, 1000) as i64 / 1000) as i32;
    if w > 0 {
        round(Rect::new(r.x, r.y, (w as u32).max(r.h.min(r.w)), r.h), radius, on);
    }
    if knob {
        let d = r.h as i32 + 10;
        round(Rect::new(r.x + w - d / 2, r.y + r.h as i32 / 2 - d / 2, d as u32, d as u32), corner(d / 2), p.text_primary);
    }
}

/// How a Windows program's message box looks (user32 draws it): the answer
/// to nt_abi's `colour_query::LOOK`.
pub fn for_programs(what: u32) -> Option<u32> {
    use nt_abi::colour_query as q;
    let s = style();
    let p = ACTIVE_THEME.lock().palette;
    let ink = match what {
        q::LOOK_BACK => s.panel,
        q::LOOK_TEXT => return Some(colorref(p.text_primary)),
        q::LOOK_BUTTON => s.button,
        q::LOOK_BUTTON_TEXT => s.button_text,
        q::LOOK_BUTTON_EDGE => s.button_border,
        q::LOOK_MAIN => s.main,
        q::LOOK_MAIN_TEXT => s.main_text,
        q::LOOK_PUSHED => s.button_hover,
        q::LOOK_MAIN_PUSHED => s.main_hover,
        q::LOOK_RADIUS => return Some(corner(s.button_radius) as u32),
        _ => return None,
    };
    Some(colorref(ink.of(&p)))
}

fn colorref(c: Color) -> u32 {
    c.r as u32 | (c.g as u32) << 8 | (c.b as u32) << 16
}
