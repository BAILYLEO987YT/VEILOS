// -----| VEILOS UI runtime: the element tree behind VSH `add element.*` |-----
//
// Pure `alloc` code (no kernel dependencies, no floats), so it is unit tested on
// a host against the real shell script. The kernel glue lives in shell.rs.
//
// The model (dark.vsh header):
//   * `add` turns a definition into an instance. SNAPSHOT properties are baked
//     at that moment (the interpreter evaluates them, see vsh_lang eval_add);
//     LIVE properties keep their expressions and are re-evaluated only when a
//     variable is written (Interp::generation) or, for expressions that call
//     time(), once a second. Nothing is polled.
//   * Instances are never mutated from script: the only changes are variable
//     writes (live re-evaluation) and destroy + add.
//   * Hover / pressed looks are packaged with the element as `hover: {...}` and
//     `pressed: {...}` blocks of live style overrides.
//   * Every element renders into its own CachedLayer, so it is re-rasterised
//     only when its resolved look, size or state changes.
//
// Layers: a ROOT element's own body draws on the desktop (under the wallpaper,
// so it is the fallback colour when no wallpaper covers it); everything added
// under a root draws above windows.

use alloc::collections::{BTreeMap, BTreeSet};
use alloc::format;
use alloc::string::{String, ToString};
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::cell::Cell;

use crate::gfx::font::{fit_with_ellipsis_with, measure_with, draw_text_with, FontLibrary, GlyphCache, TextStyle};
use crate::gfx::render2d::*;
use crate::gfx::vecicon;
use crate::vsh::vsh_lang::{CallArg, ElementDef, Expr, Handler, Host, Interp, InterpPart, ObjEntry, VValue};

// =====================================================================
// -----| property tables (edit here to move a property between lists) |-----
// =====================================================================

pub const KINDS: &[&str] = &["panel", "row", "column", "menu", "button", "label", "divider", "icon"];

/// What an app window's scripts can add (native/ui.rs): the desktop's kinds,
/// `canvas`, a box the app draws in itself (`veil_ui_canvas_present`), and
/// `field`, a line of text the user types (its text goes to the app, never
/// to the scripts).
pub const APP_KINDS: &[&str] = &["panel", "row", "column", "menu", "button", "label", "divider", "icon", "canvas", "field"];

/// Baked at `add`.
pub const SNAPSHOT_KEYS: &[&str] = &[
    "size", "min_width", "max_width", "min_height", "max_height", "position", "anchor", "padding",
    "border_thickness", "shadow", "flow", "rotation", "text_align", "align",
    "cursor", "font_features", "z", "drag_window", "secure", "max_length", "private", "scroll", "wrap",
    "icon_size", "icon_gap", "reserve", "type_to_search", "over_full_screen",
];

/// Re-evaluated when a variable they read is written.
pub const LIVE_KEYS: &[&str] = &[
    "text", "label", "background", "color", "border", "visible", "opacity", "font_size",
    "font_weight", "font_family", "border_radius",
    "icon", "icon_color", "icon_stroke", "picture",
];

/// Packaged live style overrides for interaction states.
pub const STATE_KEYS: &[&str] = &["hover", "pressed"];

/// `on_dismiss`: a press outside the element while it shows, or Esc (a
/// menu closing itself, as the Start menu does).
pub const HANDLER_KEYS: &[&str] = &["on_click", "on_hover_enter", "on_hover_leave", "on_dismiss", "on_right_click"];

pub fn is_snapshot_key(k: &str) -> bool {
    SNAPSHOT_KEYS.contains(&k)
}

fn is_known_key(k: &str) -> bool {
    SNAPSHOT_KEYS.contains(&k) || LIVE_KEYS.contains(&k) || STATE_KEYS.contains(&k) || HANDLER_KEYS.contains(&k) || k == "id"
}

/// Colour used where a property's value is missing or invalid (spec: "a visible
/// error colour rather than crashing").
pub const ERROR_COLOR: Color32 = Color32::rgb(255, 0, 255);

const MAX_ERRORS: usize = 64;
const MAX_EVENTS: usize = 32;
/// Elements bigger than this are painted directly each frame instead of being
/// cached in a layer (a full-screen layer would cost 3 MB and a full blend).
const MAX_CACHED_PIXELS: i64 = 256 * 1024;

// =====================================================================
// -----| value parsing |-----
// =====================================================================

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Panel,
    Row,
    Column,
    Menu,
    Button,
    Label,
    Divider,
    Icon,
    /// A box whose pixels the app gives (`Shell::set_canvas`), drawn over its
    /// body; it takes the pointer for the app (`take_canvas_pointer`).
    Canvas,
    /// A line of text the user types (`Field`): its `text` is the
    /// placeholder shown while it's empty; what is typed goes to the app
    /// (`take_field_events`), and no script can read it.
    Field,
}

impl Kind {
    fn parse(s: &str) -> Option<Kind> {
        Some(match s {
            "panel" => Kind::Panel,
            "row" => Kind::Row,
            "column" => Kind::Column,
            "menu" => Kind::Menu,
            "button" => Kind::Button,
            "label" => Kind::Label,
            "divider" => Kind::Divider,
            "icon" => Kind::Icon,
            "canvas" => Kind::Canvas,
            "field" => Kind::Field,
            _ => return None,
        })
    }
    pub fn name(self) -> &'static str {
        match self {
            Kind::Panel => "panel",
            Kind::Row => "row",
            Kind::Column => "column",
            Kind::Menu => "menu",
            Kind::Button => "button",
            Kind::Label => "label",
            Kind::Divider => "divider",
            Kind::Icon => "icon",
            Kind::Canvas => "canvas",
            Kind::Field => "field",
        }
    }
    fn has_text(self) -> bool {
        matches!(self, Kind::Button | Kind::Label)
    }
    /// Takes `icon` and `picture`.
    fn has_icon(self) -> bool {
        matches!(self, Kind::Button | Kind::Label | Kind::Icon)
    }
}

/// A length: pixels, a percentage of the parent (plus an offset), or auto.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Dim {
    Auto,
    /// `pct_bp` is in basis points (100% = 10000), `px` is added after.
    Rel { pct_bp: i32, px: i32 },
}

impl Dim {
    pub const fn px(n: i32) -> Dim {
        Dim::Rel { pct_bp: 0, px: n }
    }
    fn resolve(self, base: i32, auto: i32) -> i32 {
        match self {
            Dim::Auto => auto,
            Dim::Rel { pct_bp, px } => ((base as i64 * pct_bp as i64) / 10000) as i32 + px,
        }
    }
    fn is_auto(self) -> bool {
        self == Dim::Auto
    }
}

/// Parse "100% - 32", "50%", "auto", "12", "33.5%+4". Integer-only arithmetic.
/// Terms must be joined by '+' or '-' ("10 20" is an error, not 1020).
pub fn parse_dim_str(s: &str) -> Result<Dim, String> {
    let t = s.trim();
    if t.eq_ignore_ascii_case("auto") {
        return Ok(Dim::Auto);
    }
    if t.is_empty() {
        return Err(String::from("empty length"));
    }
    let bad = || format!("bad length '{}' (use pixels, N%, N% - M or auto)", s);
    let (mut pct_bp, mut px) = (0i64, 0i64);
    let b = t.as_bytes();
    let mut i = 0usize;
    let skip_ws = |i: &mut usize| {
        while *i < b.len() && b[*i].is_ascii_whitespace() {
            *i += 1;
        }
    };
    let mut first = true;
    loop {
        skip_ws(&mut i);
        let mut sign = 1i64;
        if i < b.len() && (b[i] == b'+' || b[i] == b'-') {
            sign = if b[i] == b'-' { -1 } else { 1 };
            i += 1;
            skip_ws(&mut i);
        } else if !first {
            return Err(format!("expected '+' or '-' between the parts of '{}'", s));
        }
        first = false;
        let start = i;
        let mut whole: i64 = 0;
        let mut frac: i64 = 0; // hundredths
        let mut frac_digits = 0;
        let mut seen_dot = false;
        while i < b.len() && (b[i].is_ascii_digit() || b[i] == b'.') {
            if b[i] == b'.' {
                if seen_dot {
                    return Err(bad());
                }
                seen_dot = true;
            } else if seen_dot {
                if frac_digits < 2 {
                    frac = frac * 10 + (b[i] - b'0') as i64;
                    frac_digits += 1;
                }
            } else {
                whole = whole.saturating_mul(10).saturating_add((b[i] - b'0') as i64);
            }
            i += 1;
        }
        if i == start {
            return Err(bad());
        }
        while frac_digits < 2 {
            frac *= 10;
            frac_digits += 1;
        }
        if i < b.len() && b[i] == b'%' {
            pct_bp += sign * (whole * 100 + frac);
            i += 1;
        } else {
            if seen_dot {
                return Err(format!("pixel values must be whole numbers in '{}'", s));
            }
            px += sign * whole;
        }
        if pct_bp.abs() > 1_000_000 || px.abs() > 1_000_000 {
            return Err(format!("length '{}' is out of range", s));
        }
        skip_ws(&mut i);
        if i >= b.len() {
            break;
        }
        if b[i] != b'+' && b[i] != b'-' {
            return Err(bad());
        }
    }
    Ok(Dim::Rel { pct_bp: pct_bp as i32, px: px as i32 })
}

fn val_dim(v: &VValue) -> Result<Dim, String> {
    match v {
        VValue::Integer(n) | VValue::IndexVar(n) => {
            if n.abs() > 1_000_000 {
                Err(format!("{} is out of range", n))
            } else {
                Ok(Dim::px(*n as i32))
            }
        }
        VValue::Float(_) => Err(String::from("pixel values must be whole numbers")),
        VValue::String(s) => parse_dim_str(s),
        other => Err(format!("expected a length, got {}", other.type_name())),
    }
}

fn val_int(v: &VValue) -> Result<i64, String> {
    match v {
        VValue::Integer(n) | VValue::IndexVar(n) => Ok(*n),
        VValue::Float(_) => Err(String::from("expected a whole number")),
        other => Err(format!("expected a number, got {}", other.type_name())),
    }
}

fn val_px(v: &VValue, lo: i64, hi: i64) -> Result<i32, String> {
    let n = val_int(v)?;
    if n < lo || n > hi {
        return Err(format!("{} is outside {}..{}", n, lo, hi));
    }
    Ok(n as i32)
}

fn val_color(v: &VValue) -> Result<Color32, String> {
    match v {
        VValue::Color(c) => Ok(Color32::rgba(c.r, c.g, c.b, c.a)),
        VValue::None => Err(String::from("value is missing (a THEME key that does not exist?)")),
        VValue::String(s) if s.starts_with('#') && (s.len() == 7 || s.len() == 9) => {
            let h = |i: usize| u8::from_str_radix(&s[i..i + 2], 16).map_err(|_| format!("bad colour '{}'", s));
            let a = if s.len() == 9 { h(7)? } else { 255 };
            Ok(Color32::rgba(h(1)?, h(3)?, h(5)?, a))
        }
        other => Err(format!("expected a colour, got {}", other.type_name())),
    }
}

fn val_str(v: &VValue) -> Result<String, String> {
    match v {
        VValue::String(s) => Ok(s.clone()),
        VValue::None => Err(String::from("value is missing")),
        other => Ok(other.to_display()),
    }
}

fn val_bool(v: &VValue) -> Result<bool, String> {
    match v {
        VValue::Boolean(b) => Ok(*b),
        VValue::Integer(n) => Ok(*n != 0),
        VValue::None => Err(String::from("value is missing")),
        other => Err(format!("expected true or false, got {}", other.type_name())),
    }
}

fn list_of(v: &VValue) -> Vec<VValue> {
    match v {
        VValue::Array(a) => a.clone(),
        other => alloc::vec![other.clone()],
    }
}

/// (top, right, bottom, left) from n | (v, h) | (t, h, b) | (t, r, b, l).
fn val_sides(v: &VValue, hi: i64) -> Result<[i32; 4], String> {
    let l = list_of(v);
    let n: Vec<i32> = l.iter().map(|x| val_px(x, 0, hi)).collect::<Result<_, _>>()?;
    Ok(match n.len() {
        1 => [n[0], n[0], n[0], n[0]],
        2 => [n[0], n[1], n[0], n[1]],
        3 => [n[0], n[1], n[2], n[1]],
        4 => [n[0], n[1], n[2], n[3]],
        k => return Err(format!("expected 1, 2, 3 or 4 values, got {}", k)),
    })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HAnchor {
    Left,
    Center,
    Right,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VAnchor {
    Top,
    Center,
    Bottom,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Justify {
    Start,
    Center,
    End,
    SpaceBetween,
    SpaceAround,
    SpaceEvenly,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Align {
    Start,
    Center,
    End,
    Stretch,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TextAlign {
    Left,
    Center,
    Right,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Flow {
    pub horizontal: bool,
    pub justify: Justify,
    pub align: Align,
    pub gap: i32,
    pub padding: [i32; 4],
}

/// `horizontal`: the way it goes without an `axis`, from the element's kind (a
/// column that only gives a gap stays a column).
fn parse_flow(v: &VValue, horizontal: bool) -> Result<Flow, String> {
    let m = match v {
        VValue::Object(m) => m,
        other => return Err(format!("flow must be an object, got {}", other.type_name())),
    };
    let mut f = Flow { horizontal, justify: Justify::Start, align: Align::Start, gap: 0, padding: [0; 4] };
    for (k, x) in m {
        match k.as_str() {
            "axis" => {
                f.horizontal = match val_str(x)?.as_str() {
                    "horizontal" | "row" | "x" => true,
                    "vertical" | "column" | "y" => false,
                    o => return Err(format!("flow.axis '{}' (horizontal | vertical)", o)),
                }
            }
            "justify" => {
                f.justify = match val_str(x)?.as_str() {
                    "start" => Justify::Start,
                    "center" => Justify::Center,
                    "end" => Justify::End,
                    "space_between" => Justify::SpaceBetween,
                    "space_around" => Justify::SpaceAround,
                    "space_evenly" => Justify::SpaceEvenly,
                    o => return Err(format!("flow.justify '{}' (start | center | end | space_between | space_around | space_evenly)", o)),
                }
            }
            "align" => {
                f.align = match val_str(x)?.as_str() {
                    "start" => Align::Start,
                    "center" => Align::Center,
                    "end" => Align::End,
                    "stretch" => Align::Stretch,
                    o => return Err(format!("flow.align '{}' (start | center | end | stretch)", o)),
                }
            }
            "gap" => f.gap = val_px(x, 0, 4096)?,
            "padding" => f.padding = val_sides(x, 4096)?,
            o => return Err(format!("unknown flow key '{}'", o)),
        }
    }
    Ok(f)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Fill {
    None,
    Solid(Color32),
    Linear { angle: i32, stops: Vec<Stop> },
    Radial { cx: u16, cy: u16, stops: Vec<Stop> },
}

fn parse_stops(v: &VValue) -> Result<Vec<Stop>, String> {
    let l = match v {
        VValue::Array(a) => a.clone(),
        other => return Err(format!("stops must be a list, got {}", other.type_name())),
    };
    if l.is_empty() || l.len() > 16 {
        return Err(String::from("a gradient needs 1 to 16 stops"));
    }
    let n = l.len();
    let mut out = Vec::new();
    for (i, s) in l.iter().enumerate() {
        match s {
            VValue::Array(pair) if pair.len() == 2 => {
                let pct = val_px(&pair[0], 0, 100)?;
                out.push(Stop { pos: (pct * 10) as u16, color: val_color(&pair[1])? });
            }
            other => {
                let pos = if n == 1 { 0 } else { (i * 1000 / (n - 1)) as u16 };
                out.push(Stop { pos, color: val_color(other)? });
            }
        }
    }
    Ok(out)
}

fn val_fill(v: &VValue) -> Result<Fill, String> {
    match v {
        VValue::Color(c) if c.a == 0 => Ok(Fill::None),
        VValue::Object(m) => {
            let stops = parse_stops(m.get("stops").ok_or_else(|| String::from("a gradient needs 'stops'"))?)?;
            if m.get("image").is_some() {
                return Err(String::from("image backgrounds are not supported yet"));
            }
            let radial = match m.get("radial") {
                Some(r) => val_bool(r)?,
                None => false,
            };
            if radial {
                let (cx, cy) = match m.get("center") {
                    Some(c) => {
                        let l = list_of(c);
                        if l.len() != 2 {
                            return Err(String::from("center must be (x%, y%)"));
                        }
                        (val_px(&l[0], 0, 100)? as u16 * 10, val_px(&l[1], 0, 100)? as u16 * 10)
                    }
                    None => (500, 500),
                };
                Ok(Fill::Radial { cx, cy, stops })
            } else {
                let angle = match m.get("angle") {
                    Some(a) => val_px(a, -3600, 3600)?,
                    None => 180,
                };
                Ok(Fill::Linear { angle, stops })
            }
        }
        other => Ok(Fill::Solid(val_color(other)?)),
    }
}

// =====================================================================
// -----| resolved properties |-----
// =====================================================================

/// Snapshot properties, parsed once at `add`.
#[derive(Clone, Debug, PartialEq)]
pub struct Snap {
    pub size: (Dim, Dim),
    pub min: (i32, i32),
    pub max: (i32, i32),
    /// `max_height` as a share of the parent's ("100% - 60"), else Auto.
    pub max_height: Dim,
    pub position: Option<(Dim, Dim)>,
    pub z: i32,
    pub anchor: (HAnchor, VAnchor),
    pub padding: [i32; 4],
    pub border_thickness: [i32; 4],
    pub shadow: Option<Shadow>,
    pub flow: Option<Flow>,
    pub rotation: i32,
    pub text_align: Option<TextAlign>,
    pub tabular: bool,
    /// In an app window (native/ui.rs): a press on it, or on an element in
    /// it without on_click, drags the window, as a title bar does (a frame
    /// the app's script draws: WINDOW_FRAME = "script"). No effect on the
    /// desktop.
    pub drag_window: bool,
    /// A field's text is shown as bullets, and while it has the keyboard
    /// other programs can't see the keys (sec.input, native/ui.rs).
    pub secure: bool,
    /// The most characters a field takes.
    pub max_length: u16,
    /// In an app window with sec.input in force: left out of screenshots
    /// (a secure field always is).
    pub private: bool,
    /// A column whose children keep their heights when there are more than
    /// fit, and scroll (the wheel, its bar, the focus
    /// moving). Its right padding is where the bar goes. Not for a built-in
    /// app's canvases, which are drawn past its edges.
    pub scroll: bool,
    /// A label's text goes on in more lines when it's wider than the label.
    pub wrap: bool,
    /// On the desktop: while it shows, a character typed closes it (its
    /// on_dismiss) and opens Search with that character in it, as in Windows'
    /// Start menu.
    pub type_to_search: bool,
    /// The side of the square its icon or picture is drawn in, and the space
    /// between that and the text.
    pub icon_size: i32,
    pub icon_gap: i32,
    /// On the desktop: a bar along this edge of the main display, which
    /// windows keep off (`Shell::reserved`).
    pub reserve: Option<VAnchor>,
    /// On the desktop: shown while a window fills the main display (a film).
    /// Not said: a bar (`reserve`) isn't, the rest is.
    pub over_full_screen: Option<bool>,
}

/// The text size (accessibility), in percent: the shell is laid out and
/// drawn this much bigger, its lengths and its text alike, so larger text
/// still fits where it goes. Set before the shell is built (`set_scale`):
/// lengths are scaled as an element is added, text as it's measured and
/// drawn.
static SCALE_PCT: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(100);

/// Set the text size (100: as written); the shell is to be built again.
pub fn set_scale(pct: u32) {
    SCALE_PCT.store(pct.clamp(50, 400), core::sync::atomic::Ordering::Relaxed);
}

pub fn scale() -> u32 {
    SCALE_PCT.load(core::sync::atomic::Ordering::Relaxed)
}

/// `px` at the text size, rounded; a length that isn't 0 stays at least 1.
fn sc(px: i32) -> i32 {
    let pct = scale() as i64;
    if pct == 100 || px == 0 {
        return px;
    }
    let v = ((px as i64 * pct + if px > 0 { 50 } else { -50 }) / 100) as i32;
    if v == 0 { px.signum() } else { v }
}

fn sc_dim(d: Dim) -> Dim {
    match d {
        Dim::Auto => Dim::Auto,
        Dim::Rel { pct_bp, px } => Dim::Rel { pct_bp, px: sc(px) },
    }
}

/// A font size at the text size.
fn sc_font(px: u32) -> u32 {
    (sc(px as i32).max(1)) as u32
}

impl Snap {
    /// Every length at the text size (`scale`).
    fn scale(&mut self) {
        if scale() == 100 {
            return;
        }
        self.size = (sc_dim(self.size.0), sc_dim(self.size.1));
        self.min = (sc(self.min.0), sc(self.min.1));
        let big = |m: i32| if m == i32::MAX { m } else { sc(m) };
        self.max = (big(self.max.0), big(self.max.1));
        self.max_height = sc_dim(self.max_height);
        self.position = self.position.map(|(x, y)| (sc_dim(x), sc_dim(y)));
        self.padding = self.padding.map(sc);
        self.border_thickness = self.border_thickness.map(sc);
        self.icon_size = sc(self.icon_size);
        self.icon_gap = sc(self.icon_gap);
        if let Some(sh) = self.shadow.as_mut() {
            sh.dx = sc(sh.dx);
            sh.dy = sc(sh.dy);
            sh.blur = sc(sh.blur as i32).max(0) as u16;
            sh.spread = sc(sh.spread);
        }
        if let Some(f) = self.flow.as_mut() {
            f.gap = sc(f.gap);
            f.padding = f.padding.map(sc);
        }
    }

    fn defaults(kind: Kind) -> Snap {
        let flow = match kind {
            Kind::Row => Some(Flow { horizontal: true, justify: Justify::Start, align: Align::Center, gap: 0, padding: [0; 4] }),
            Kind::Column | Kind::Menu => Some(Flow { horizontal: false, justify: Justify::Start, align: Align::Stretch, gap: 0, padding: [0; 4] }),
            _ => None,
        };
        Snap {
            size: (Dim::Auto, Dim::Auto),
            min: (0, 0),
            max: (i32::MAX, i32::MAX),
            max_height: Dim::Auto,
            position: None,
            z: 0,
            anchor: (HAnchor::Left, VAnchor::Top),
            // A field's text sits in from its edge.
            padding: if kind == Kind::Field { [4, 6, 4, 6] } else { [0; 4] },
            border_thickness: [0; 4],
            shadow: None,
            flow,
            rotation: 0,
            text_align: None,
            tabular: false,
            drag_window: false,
            secure: false,
            max_length: FIELD_DEFAULT_LENGTH,
            private: false,
            scroll: false,
            wrap: false,
            type_to_search: false,
            icon_size: 18,
            icon_gap: 8,
            reserve: None,
            over_full_screen: None,
        }
    }

    fn apply(&mut self, key: &str, v: &VValue) -> Result<(), String> {
        match key {
            "size" => {
                let l = list_of(v);
                if l.len() != 2 {
                    return Err(String::from("size must be (width, height)"));
                }
                self.size = (val_dim(&l[0])?, val_dim(&l[1])?);
            }
            "min_width" => self.min.0 = val_px(v, 0, 1 << 20)?,
            "min_height" => self.min.1 = val_px(v, 0, 1 << 20)?,
            "max_width" => self.max.0 = val_px(v, 0, 1 << 20)?,
            "max_height" => match v {
                VValue::String(_) => self.max_height = val_dim(v)?,
                _ => self.max.1 = val_px(v, 0, 1 << 20)?,
            },
            "position" => {
                let l = list_of(v);
                if l.len() != 2 && l.len() != 3 {
                    return Err(String::from("position must be (x, y) or (x, y, z)"));
                }
                self.position = Some((val_dim(&l[0])?, val_dim(&l[1])?));
                if l.len() == 3 {
                    self.z = val_px(&l[2], -1000, 1000)?;
                }
            }
            "z" => self.z = val_px(v, -1000, 1000)?,
            "drag_window" => self.drag_window = val_bool(v)?,
            "secure" => self.secure = val_bool(v)?,
            "max_length" => self.max_length = val_px(v, 1, FIELD_MAX_LENGTH as i64)? as u16,
            "private" => self.private = val_bool(v)?,
            "scroll" => self.scroll = val_bool(v)?,
            "wrap" => self.wrap = val_bool(v)?,
            "type_to_search" => self.type_to_search = val_bool(v)?,
            "icon_size" => self.icon_size = val_px(v, 1, vecicon::MAX_PX as i64)?,
            "icon_gap" => self.icon_gap = val_px(v, 0, 256)?,
            "over_full_screen" => self.over_full_screen = Some(val_bool(v)?),
            "reserve" => {
                self.reserve = match val_str(v)?.as_str() {
                    "none" => None,
                    "top" => Some(VAnchor::Top),
                    "bottom" => Some(VAnchor::Bottom),
                    o => return Err(format!("reserve '{}' (top | bottom | none)", o)),
                }
            }
            "anchor" => {
                // (horizontal, vertical); a single "center" centres both ways.
                let l = list_of(v);
                if l.is_empty() || l.len() > 2 {
                    return Err(String::from("anchor must be (horizontal, vertical)"));
                }
                let mut h = HAnchor::Left;
                let mut vv = VAnchor::Top;
                for (i, a) in l.iter().enumerate() {
                    match val_str(a)?.as_str() {
                        "left" => h = HAnchor::Left,
                        "right" => h = HAnchor::Right,
                        "top" => vv = VAnchor::Top,
                        "bottom" => vv = VAnchor::Bottom,
                        "center" if l.len() == 1 => {
                            h = HAnchor::Center;
                            vv = VAnchor::Center;
                        }
                        "center" if i == 0 => h = HAnchor::Center,
                        "center" => vv = VAnchor::Center,
                        o => return Err(format!("anchor '{}' (left | center | right, top | center | bottom)", o)),
                    }
                }
                self.anchor = (h, vv);
            }
            "padding" => self.padding = val_sides(v, 4096)?,
            "border_thickness" => self.border_thickness = val_sides(v, 256)?,
            "shadow" => {
                self.shadow = match v {
                    VValue::None => None,
                    VValue::Array(l) if l.len() == 4 || l.len() == 5 => {
                        let spread = if l.len() == 5 { val_px(&l[3], -256, 256)? } else { 0 };
                        Some(Shadow {
                            dx: val_px(&l[0], -512, 512)?,
                            dy: val_px(&l[1], -512, 512)?,
                            blur: val_px(&l[2], 0, 256)? as u16,
                            spread,
                            color: val_color(&l[l.len() - 1])?,
                            knockout: true,
                        })
                    }
                    _ => return Err(String::from("shadow must be (x, y, blur, colour) or (x, y, blur, spread, colour)")),
                }
            }
            "flow" => self.flow = Some(parse_flow(v, self.flow.as_ref().map_or(true, |f| f.horizontal))?),
            "rotation" => self.rotation = val_px(v, -36000, 36000)?,
            "text_align" | "align" => {
                self.text_align = Some(match val_str(v)?.as_str() {
                    "left" | "start" => TextAlign::Left,
                    "center" => TextAlign::Center,
                    "right" | "end" => TextAlign::Right,
                    o => return Err(format!("text_align '{}' (left | center | right)", o)),
                })
            }
            "font_features" => {
                let s = val_str(v)?;
                self.tabular = s.split(|c: char| c == ',' || c.is_whitespace()).any(|f| f == "tnum");
            }
            "cursor" => {
                val_str(v)?; // accepted; the OS cursor is not switchable yet
            }
            _ => {}
        }
        Ok(())
    }
}

/// Live properties after evaluation.
#[derive(Clone, Debug, PartialEq)]
pub struct Live {
    pub background: Fill,
    pub color: Color32,
    pub border: Color32,
    pub visible: bool,
    pub opacity: u8,
    pub text: String,
    pub font_size: u32,
    pub font_weight: u16,
    pub font_family: String,
    /// In pixels at 100%, as font_size is.
    pub radius: u16,
    /// White wash drawn over the body (default hover / press feedback).
    pub wash: u8,
    /// The icon before the text: SVG path data on a 24 x 24 grid
    /// (gfx::vecicon). Empty: none.
    pub icon: String,
    /// Its colour; `color` unless given.
    pub icon_color: Option<Color32>,
    /// How wide its lines are, in 1/256 of the grid's unit; 0: filled.
    pub icon_stroke: i32,
    /// On the desktop: a program, icon, picture or shortcut file whose icon
    /// is drawn instead of `icon`, once it's read.
    pub picture: String,
}

impl Live {
    /// `border_radius` at the text size.
    fn corner(&self) -> u16 {
        sc(self.radius as i32).max(0) as u16
    }

    fn defaults() -> Live {
        Live {
            background: Fill::None,
            color: Color32::rgb(235, 238, 250),
            border: Color32::TRANSPARENT,
            visible: true,
            opacity: 255,
            text: String::new(),
            font_size: 14,
            font_weight: 400,
            font_family: String::from("default"),
            radius: 0,
            wash: 0,
            icon: String::new(),
            icon_color: None,
            icon_stroke: 460, // 1.8
            picture: String::new(),
        }
    }

    fn apply(&mut self, key: &str, v: &VValue) -> Result<(), String> {
        match key {
            "background" => self.background = val_fill(v)?,
            "color" => self.color = val_color(v)?,
            "border" => self.border = val_color(v)?,
            "visible" => self.visible = val_bool(v)?,
            "opacity" => {
                self.opacity = match v {
                    VValue::Float(f) => {
                        if !(0.0..=1.0).contains(f) {
                            return Err(String::from("opacity must be between 0.0 and 1.0"));
                        }
                        (*f * 255.0 + 0.5) as u8
                    }
                    VValue::Integer(0) => 0,
                    VValue::Integer(1) => 255,
                    _ => return Err(String::from("opacity must be between 0.0 and 1.0")),
                }
            }
            "text" | "label" => self.text = val_str(v)?,
            "font_size" => {
                self.font_size = match v {
                    VValue::Float(f) if *f >= 1.0 && *f <= 256.0 => (*f + 0.5) as u32,
                    _ => val_px(v, 1, 256)? as u32,
                }
            }
            "font_weight" => self.font_weight = val_px(v, 1, 1000)? as u16,
            "font_family" => self.font_family = val_str(v)?,
            "border_radius" => self.radius = val_px(v, 0, 512)? as u16,
            "wash" => self.wash = val_px(v, 0, 255)? as u8,
            "icon" => {
                let path = val_str(v)?;
                // Read now, so what's wrong with it is said.
                vecicon::Icon::parse(&path)?;
                self.icon = path;
            }
            "icon_color" => self.icon_color = Some(val_color(v)?),
            "icon_stroke" => {
                self.icon_stroke = match v {
                    VValue::Float(f) if *f >= 0.0 && *f <= 12.0 => (*f * 256.0 + 0.5) as i32,
                    _ => val_px(v, 0, 12)? * 256,
                }
            }
            "picture" => self.picture = val_str(v)?,
            _ => {}
        }
        Ok(())
    }

    /// Where a bad value falls back to (the spec's visible error colour for colours).
    fn on_error(&mut self, key: &str) {
        match key {
            "background" => self.background = Fill::Solid(ERROR_COLOR),
            "color" => self.color = ERROR_COLOR,
            "border" => self.border = ERROR_COLOR,
            "text" | "label" => self.text = String::from("?"),
            // A box with a cross.
            "icon" => self.icon = String::from("M4 4H20V20H4ZL20 20M20 4L4 20"),
            "icon_color" => self.icon_color = Some(ERROR_COLOR),
            _ => {}
        }
    }
}

// =====================================================================
// -----| elements |-----
// =====================================================================

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EventKind {
    Click,
    HoverEnter,
    HoverLeave,
    Dismiss,
    RightClick,
}

/// An element's `scope`: made with it and never changed, so it can be shared.
pub type Scope = Arc<BTreeMap<String, VValue>>;

pub struct Elem {
    pub id: u32,
    pub kind: Kind,
    pub parent: Option<u32>,
    pub children: Vec<u32>,
    seq: u64,
    /// The element's named `add` arguments (plus `self`), visible to its expressions.
    pub scope: Scope,
    live_exprs: Vec<(String, Expr)>,
    hover_exprs: Vec<(String, Expr)>,
    pressed_exprs: Vec<(String, Expr)>,
    /// Calls time(): re-evaluated each second. Found in its expressions, or
    /// seen when they ran (a function of the script's calling it).
    uses_time: bool,
    /// The globals its expressions read when last evaluated: only a change
    /// to one of them re-evaluates it. None (not evaluated yet, or it reads
    /// another element's properties): any change does.
    deps: Option<BTreeSet<String>>,
    pub snap: Snap,
    pub live: Live,
    live_hover: Live,
    live_pressed: Live,
    on_click: Option<Handler>,
    on_hover_enter: Option<Handler>,
    on_hover_leave: Option<Handler>,
    on_dismiss: Option<Handler>,
    on_right_click: Option<Handler>,
    pub rect: IRect,
    /// What of the screen it shows in: its scrolling ancestors' boxes.
    clip: IRect,
    /// A scrolling element: how far it is scrolled, and the furthest it can
    /// be (both worked out by the layout, which has the tree borrowed).
    scrolled: Cell<i32>,
    scroll_max: Cell<i32>,
    pub hovered: bool,
    pub pressed: bool,
    layer: CachedLayer,
    evaluated: bool,
    /// A canvas's pixels, and the size last reported by `take_canvas_sizes`.
    canvas: Option<CanvasImage>,
    canvas_reported: (i32, i32),
    /// A field's text and caret.
    field: Option<FieldState>,
    /// The picture for `live.picture`: which, how big it was asked for, and
    /// it (None: it has none).
    picture: Option<(String, i32, Option<CanvasImage>)>,
}

/// What a canvas element shows: premultiplied 0xAARRGGBB pixels, `w` x `h`,
/// drawn 1:1 from the element's top-left and cut to its box.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CanvasImage {
    pub w: i32,
    pub h: i32,
    pub px: Vec<u32>,
}

/// What the pointer did on a canvas (`take_canvas_pointer`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PointerAction {
    Press,
    Release,
    /// Moved with the button held after a press on the canvas.
    Drag,
}

const MAX_POINTER_EVENTS: usize = 32;

/// No clip.
const EVERYWHERE: IRect = IRect { x: -(1 << 20), y: -(1 << 20), w: 1 << 21, h: 1 << 21 };
/// A scroll bar's width, its distance from the right edge (more than the 6 px
/// there that resize a window: gui/desktop.rs) and from the top and bottom,
/// and its least height.
const SCROLL_BAR: (i32, i32, i32, i32) = (6, 7, 3, 28);
/// What a wheel step and an arrow key scroll.
pub const SCROLL_STEP: i32 = 48;

/// The most characters a field takes (`max_length`): its text, 4 bytes a
/// character at most, fits a UiEvent's text (veil_abi ui::TEXT_MAX).
pub const FIELD_MAX_LENGTH: u16 = 256;
/// A field's `max_length` when it gives none.
pub const FIELD_DEFAULT_LENGTH: u16 = 128;
/// A field's width when its `size` doesn't say.
const FIELD_DEFAULT_WIDTH: i32 = 180;
/// A secure field shows this for each character.
const BULLET: char = '\u{2022}';

/// Zero every byte `s` has room for (not only its length: what an edit
/// moved along stays past it), then empty it. Volatile writes, so the
/// compiler can't leave them out because the buffer goes next.
pub fn wipe_string(s: &mut String) {
    // SAFETY: bytes are written within the buffer's capacity, then the
    // length is 0, so no invalid UTF-8 is ever read.
    unsafe {
        let v = s.as_mut_vec();
        let p = v.as_mut_ptr();
        for i in 0..v.capacity() {
            core::ptr::write_volatile(p.add(i), 0);
        }
        v.set_len(0);
    }
}

/// A field's text on its way to the app (`take_field_events`), wiped when
/// it goes.
pub struct FieldText(String);

impl FieldText {
    fn copy_of(s: &str) -> FieldText {
        // Exactly the room it needs: one buffer, never moved.
        let mut t = String::with_capacity(s.len());
        t.push_str(s);
        FieldText(t)
    }
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl Drop for FieldText {
    fn drop(&mut self) {
        wipe_string(&mut self.0);
    }
}

/// What happened to a field (`take_field_events`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FieldChange {
    /// Its text changed (the latest text, once a frame at most).
    Changed,
    /// Enter was pressed in it.
    Submitted,
}

/// A key that moves a field's caret.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FieldKey {
    Left,
    Right,
    Home,
    End,
    /// Delete: the character after the caret.
    Delete,
}

/// What a field holds and where its caret is. The text has one buffer,
/// made at `add` with room for `max_length` characters of 4 bytes, so an
/// edit never moves it (leaving a copy behind in freed memory); it is
/// wiped when the text is replaced and when the field goes.
pub struct FieldState {
    text: String,
    /// In characters, 0 ..= the text's length.
    caret: usize,
    /// How far the text is scrolled left (pixels) to keep the caret in view.
    scroll: i32,
    /// A press put the caret at this x (screen); placed when it's next
    /// drawn, where the fonts are.
    click_x: Option<i32>,
    changed: bool,
    submitted: bool,
}

impl FieldState {
    fn new(max_length: u16) -> FieldState {
        FieldState {
            text: String::with_capacity(max_length as usize * 4),
            caret: 0,
            scroll: 0,
            click_x: None,
            changed: false,
            submitted: false,
        }
    }

    fn chars(&self) -> usize {
        self.text.chars().count()
    }

    /// The byte where character `i` starts.
    fn byte_at(&self, i: usize) -> usize {
        self.text.char_indices().nth(i).map_or(self.text.len(), |(b, _)| b)
    }

    /// Put `ch` at the caret, if there's room (`max`) and the buffer has it.
    fn insert(&mut self, ch: char, max: usize) -> bool {
        if self.chars() >= max || self.text.len() + ch.len_utf8() > self.text.capacity() {
            return false;
        }
        let at = self.byte_at(self.caret);
        self.text.insert(at, ch);
        self.caret += 1;
        self.changed = true;
        true
    }

    fn backspace(&mut self) -> bool {
        if self.caret == 0 {
            return false;
        }
        self.caret -= 1;
        let at = self.byte_at(self.caret);
        self.text.remove(at);
        self.changed = true;
        true
    }

    fn delete(&mut self) -> bool {
        if self.caret >= self.chars() {
            return false;
        }
        let at = self.byte_at(self.caret);
        self.text.remove(at);
        self.changed = true;
        true
    }

    /// Replace the text (the app's `veil_ui_field_set`): the old one wiped,
    /// the new one cut to what fits; the caret at its end.
    fn set(&mut self, text: &str, max: usize) {
        wipe_string(&mut self.text);
        for ch in text.chars().filter(|c| !c.is_control()) {
            if self.chars() >= max || self.text.len() + ch.len_utf8() > self.text.capacity() {
                break;
            }
            self.text.push(ch);
        }
        self.caret = self.chars();
        self.scroll = 0;
    }

    /// What is drawn: the text, or a bullet for each character.
    fn shown(&self, secure: bool) -> String {
        if secure {
            core::iter::repeat(BULLET).take(self.chars()).collect()
        } else {
            self.text.clone()
        }
    }
}

impl Drop for FieldState {
    fn drop(&mut self) {
        wipe_string(&mut self.text);
    }
}

impl Elem {
    /// The look for its current interaction state.
    pub fn current(&self) -> &Live {
        if self.pressed {
            &self.live_pressed
        } else if self.hovered {
            &self.live_hover
        } else {
            &self.live
        }
    }
}

fn expr_calls_time(e: &Expr) -> bool {
    match e {
        Expr::Call(name, args) => name == "time" || args.iter().any(|a| expr_calls_time(&a.value)),
        Expr::Lit(_) | Expr::Var(_) | Expr::Block(_) => false,
        Expr::Object(entries) => entries.iter().any(|en| match en {
            ObjEntry::Prop(_, x) | ObjEntry::Spread(x) => expr_calls_time(x),
        }),
        Expr::Array(items) | Expr::Concat(items) => items.iter().any(expr_calls_time),
        Expr::Interp(parts) => parts.iter().any(|p| matches!(p, InterpPart::Expr(x) if expr_calls_time(x))),
        Expr::Unary(_, x) | Expr::Format(x) | Expr::Field(x, _) => expr_calls_time(x),
        Expr::Binary(_, a, b) | Expr::Index(a, b) => expr_calls_time(a) || expr_calls_time(b),
        Expr::IfExpr(c, a, b) => expr_calls_time(c) || expr_calls_time(a) || expr_calls_time(b),
        Expr::Method(t, _, args) => expr_calls_time(t) || args.iter().any(|a| expr_calls_time(&a.value)),
        Expr::AddElement { args, .. } => args.iter().any(|a| expr_calls_time(&a.value)),
    }
}

// =====================================================================
// -----| the shell |-----
// =====================================================================

/// Something a frame needs the interpreter to evaluate (passed in by the kernel).
pub trait Evaluator {
    fn eval(&mut self, expr: &Expr, scope: &BTreeMap<String, VValue>) -> Result<VValue, String>;
    fn generation(&self) -> u64;
    /// The variables written since generation `since`, when nothing else
    /// changed. None: anything may have changed.
    fn writes_since(&self, since: u64) -> Option<Vec<String>> {
        let _ = since;
        None
    }
    /// Record what the next `eval`s read, until `end_reads`.
    fn begin_reads(&mut self) {}
    /// What was read since `begin_reads`. None when it can't be told by the
    /// variables' names.
    fn end_reads(&mut self) -> Option<Reads> {
        None
    }
}

/// What an element's expressions read (`Evaluator::end_reads`).
pub struct Reads {
    /// The global variables, by name.
    pub globals: BTreeSet<String>,
    /// time() was called.
    pub time: bool,
}

pub struct Shell {
    elems: BTreeMap<u32, Elem>,
    roots: Vec<u32>,
    next_id: u32,
    seq: u64,
    gen_seen: u64,
    time_seen: u64,
    /// Painted above windows, back to front. Only visible elements.
    overlay_order: Vec<u32>,
    /// Root bodies, painted on the desktop under the wallpaper.
    desktop_order: Vec<u32>,
    events: [(u32, EventKind); MAX_EVENTS],
    n_events: usize,
    errors: Vec<String>,
    /// Every error already reported, so a bad live value re-evaluated each
    /// second (CPU_USAGE ticks) is logged once, not once a second.
    reported: alloc::collections::BTreeSet<String>,
    hover_hit: Option<u32>,
    press_target: Option<u32>,
    /// Set when hover/press changed since the last frame (needs a repaint).
    pub state_changed: bool,
    structure_changed: bool,
    screen: (i32, i32),
    /// A window fills the main display: what gives way to one isn't shown
    /// (`gives_way`). Set before `layout`.
    pub full_screen: bool,
    /// Keyboard focus (accessibility): the element Tab, the arrows, Enter
    /// and Space act on. Only while `kb_engaged`: the shell has the
    /// keyboard then (the Start menu opened, a shell element clicked, a
    /// panel opened from the keyboard), until a window gets it back.
    focus: Option<u32>,
    /// Draw the focus ring: the keyboard moved the focus (a click sets the
    /// focus too, without a ring, as browsers' :focus-visible).
    focus_visible: bool,
    kb_engaged: bool,
    /// Put the focus in the newest group at the next layout (Start opened
    /// from the keyboard, Settings asked for by the kernel).
    want_pick: bool,
    /// The focus was put there by `settle_focus`, not by a key or a click:
    /// the first arrow or Tab only shows the ring on it.
    focus_picked: bool,
    /// The group the focus was in, and where in it, for when its element
    /// goes (a row deleted): the focus stays in that group, near there.
    focus_group: Option<u32>,
    focus_index: usize,
    /// The groups (an element under a root: the taskbar, the Start menu, a
    /// panel) shown at the last layout, to see which one just appeared.
    shown_groups: Vec<u32>,
    /// The ring's colours: outer (the theme's text colour) and the line
    /// inside it (its background), so it shows on any fill.
    pub focus_ring: (Color32, Color32),
    /// An app window's tree (`for_window`): roots are hit and painted like
    /// the rest, inside the window, not on the desktop.
    in_window: bool,
    /// The canvas a press landed on, which gets the drags and the release.
    canvas_capture: Option<u32>,
    /// The scroll bar being dragged: its element, and where in the thumb it
    /// was taken.
    bar_held: Option<(u32, i32)>,
    /// The keyboard moved the focus: the next layout scrolls it into sight.
    pub reveal: bool,
    /// (canvas, action, x, y in the canvas), not yet taken.
    pointer_events: [(u32, PointerAction, i32, i32); MAX_POINTER_EVENTS],
    n_pointer_events: usize,
    /// Where the pointer was at the last `pointer` call.
    last_xy: (i32, i32),
    /// The elements as `take_damage` last saw them, back to front: (element,
    /// everywhere it draws, how it looks).
    drawn: Vec<(u32, IRect, u64)>,
}

/// A keyboard action on the shell's elements.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Nav {
    Next,
    Prev,
    First,
    Last,
    /// The nearest one above or below; the previous or next where there is
    /// none (along a bar, or at a grid's edge).
    Up,
    Down,
    /// Enter or Space: the focused element's on_click.
    Activate,
}

impl Shell {
    pub const fn new() -> Shell {
        Shell {
            elems: BTreeMap::new(),
            roots: Vec::new(),
            next_id: 1,
            seq: 0,
            gen_seen: u64::MAX,
            time_seen: u64::MAX,
            overlay_order: Vec::new(),
            desktop_order: Vec::new(),
            events: [(0, EventKind::Click); MAX_EVENTS],
            n_events: 0,
            errors: Vec::new(),
            reported: alloc::collections::BTreeSet::new(),
            hover_hit: None,
            press_target: None,
            state_changed: false,
            structure_changed: false,
            screen: (1024, 768),
            full_screen: false,
            focus: None,
            focus_visible: false,
            kb_engaged: false,
            want_pick: false,
            focus_picked: false,
            focus_group: None,
            focus_index: 0,
            shown_groups: Vec::new(),
            focus_ring: (Color32::rgb(255, 255, 255), Color32::rgb(0, 0, 0)),
            in_window: false,
            canvas_capture: None,
            bar_held: None,
            reveal: false,
            pointer_events: [(0, PointerAction::Press, 0, 0); MAX_POINTER_EVENTS],
            n_pointer_events: 0,
            last_xy: (i32::MIN, i32::MIN),
            drawn: Vec::new(),
        }
    }

    /// A tree for an app's window (native/ui.rs): laid out in its content
    /// box, its roots taking the pointer too, painted with `paint_window`.
    pub fn for_window() -> Shell {
        let mut s = Shell::new();
        s.in_window = true;
        s
    }

    pub fn len(&self) -> usize {
        self.elems.len()
    }

    pub fn is_empty(&self) -> bool {
        self.elems.is_empty()
    }

    pub fn elem(&self, id: u32) -> Option<&Elem> {
        self.elems.get(&id)
    }

    pub fn find_by_id(&self, id_name: &str) -> Option<&Elem> {
        self.elems.values().find(|e| matches!(e.scope.get("id"), Some(VValue::String(s)) if s == id_name))
    }

    pub fn overlay_order(&self) -> &[u32] {
        &self.overlay_order
    }

    pub fn desktop_order(&self) -> &[u32] {
        &self.desktop_order
    }

    pub fn take_errors(&mut self) -> Vec<String> {
        core::mem::take(&mut self.errors)
    }

    fn error(&mut self, msg: String) {
        if self.reported.contains(&msg) {
            return;
        }
        if self.reported.len() < 256 {
            self.reported.insert(msg.clone());
        }
        if self.errors.len() < MAX_ERRORS {
            self.errors.push(msg);
        }
    }

    /// Remove every element (shell reload / shell off).
    pub fn clear(&mut self) {
        self.elems.clear();
        self.roots.clear();
        self.overlay_order.clear();
        self.desktop_order.clear();
        self.n_events = 0;
        self.hover_hit = None;
        self.press_target = None;
        self.gen_seen = u64::MAX;
        self.structure_changed = true;
        self.reported.clear();
        self.focus = None;
        self.kb_engaged = false;
        self.want_pick = false;
        self.shown_groups.clear();
        self.canvas_capture = None;
        self.bar_held = None;
        self.n_pointer_events = 0;
    }

    // ---------------- add / destroy / read ----------------

    /// `add element.<kind>(Def, name: value, ...)`. `snapshot` comes from the
    /// interpreter (evaluated at this moment); named arguments win over the
    /// definition. Problems with individual properties are reported through
    /// `take_errors` and do not stop the element from appearing.
    pub fn add(
        &mut self,
        kind: &str,
        def: &ElementDef,
        named: &[CallArg],
        snapshot: &[(String, Result<VValue, String>)],
    ) -> Result<u32, String> {
        let kind = Kind::parse(kind).ok_or_else(|| format!("unknown element kind '{}'", kind))?;
        let mut scope: BTreeMap<String, VValue> = BTreeMap::new();
        let mut parent: Option<u32> = None;
        for a in named {
            let n = match &a.name {
                Some(n) => n,
                None => continue,
            };
            if n == "parent" {
                match &a.value {
                    VValue::Ref(p) => {
                        if !self.elems.contains_key(p) {
                            return Err(format!("parent element #{} does not exist (destroyed?)", p));
                        }
                        parent = Some(*p);
                    }
                    VValue::None => return Err(String::from("parent is not set (the element_ref variable is empty)")),
                    other => return Err(format!("parent must be an element_ref, got {}", other.type_name())),
                }
            } else {
                scope.insert(n.clone(), a.value.clone());
            }
        }
        let id = self.next_id;
        self.next_id = self.next_id.wrapping_add(1).max(1);
        let label = |k: &str| format!("element.{} #{} '{}'", kind.name(), id, k);
        let mut errors: Vec<String> = Vec::new();

        // Snapshot: definition values (already evaluated), then named arguments.
        let mut snap = Snap::defaults(kind);
        let mut handlers: [Option<Handler>; 5] = [None, None, None, None, None];
        for (k, r) in snapshot {
            match r {
                Ok(v) => {
                    if let Some(i) = HANDLER_KEYS.iter().position(|h| h == k) {
                        match v {
                            VValue::Handler(h) => handlers[i] = Some(h.clone()),
                            VValue::None => {}
                            other => errors.push(format!("{}: expected a function or {{ ... }} block, got {}", label(k), other.type_name())),
                        }
                    } else if k.starts_with("on_") {
                        errors.push(format!("{}: unknown event (use on_click, on_right_click, on_hover_enter, on_hover_leave, on_dismiss)", label(k)));
                    } else if let Err(e) = snap.apply(k, v) {
                        errors.push(format!("{}: {}", label(k), e));
                    }
                }
                Err(e) => errors.push(format!("{}: {}", label(k), e)),
            }
        }
        for (k, v) in &scope {
            if is_snapshot_key(k) {
                if let Err(e) = snap.apply(k, v) {
                    errors.push(format!("{}: {}", label(k), e));
                }
            }
        }
        snap.scale();

        // Live expressions (named arguments become constant expressions).
        let mut live_exprs: Vec<(String, Expr)> = Vec::new();
        let mut hover_exprs: Vec<(String, Expr)> = Vec::new();
        let mut pressed_exprs: Vec<(String, Expr)> = Vec::new();
        for (k, e) in def.props.iter() {
            if !is_known_key(k) && !k.starts_with("on_") {
                errors.push(format!("{}: unknown property", label(k)));
                continue;
            }
            if scope.contains_key(k) {
                continue;
            }
            if LIVE_KEYS.contains(&k.as_str()) {
                live_exprs.push((k.clone(), e.clone()));
            } else if STATE_KEYS.contains(&k.as_str()) {
                let target = if k == "hover" { &mut hover_exprs } else { &mut pressed_exprs };
                match e {
                    Expr::Object(entries) => {
                        for en in entries {
                            match en {
                                ObjEntry::Prop(pk, pe) if LIVE_KEYS.contains(&pk.as_str()) => target.push((pk.clone(), pe.clone())),
                                ObjEntry::Prop(pk, _) => errors.push(format!("{}: '{}' cannot change on {} (only live properties can)", label(k), pk, k)),
                                ObjEntry::Spread(_) => errors.push(format!("{}: spreading inside a {} block is not supported", label(k), k)),
                            }
                        }
                    }
                    _ => errors.push(format!("{}: must be a {{ property: value }} block", label(k))),
                }
            }
        }
        for (k, v) in &scope {
            if LIVE_KEYS.contains(&k.as_str()) {
                live_exprs.push((k.clone(), Expr::Lit(v.clone())));
            }
        }
        let uses_time = live_exprs.iter().chain(hover_exprs.iter()).chain(pressed_exprs.iter()).any(|(_, e)| expr_calls_time(e));
        // A field's events carry its `id`: without one the app can't tell
        // them apart, and they're dropped (as a canvas's are).
        if kind == Kind::Field && !matches!(scope.get("id"), Some(VValue::String(s)) if !s.is_empty()) {
            errors.push(format!("{}: a field needs an id (its text reaches the app by it)", label("id")));
        }
        let field = (kind == Kind::Field).then(|| FieldState::new(snap.max_length));
        scope.insert(String::from("self"), VValue::Ref(id));

        self.seq += 1;
        let e = Elem {
            id,
            kind,
            parent,
            children: Vec::new(),
            seq: self.seq,
            scope: Arc::new(scope),
            live_exprs,
            hover_exprs,
            pressed_exprs,
            uses_time,
            deps: None,
            snap,
            live: Live::defaults(),
            live_hover: Live::defaults(),
            live_pressed: Live::defaults(),
            on_click: handlers[0].take(),
            on_hover_enter: handlers[1].take(),
            on_hover_leave: handlers[2].take(),
            on_dismiss: handlers[3].take(),
            on_right_click: handlers[4].take(),
            rect: IRect::EMPTY,
            clip: EVERYWHERE,
            scrolled: Cell::new(0),
            scroll_max: Cell::new(0),
            hovered: false,
            pressed: false,
            layer: CachedLayer::new(),
            evaluated: false,
            canvas: None,
            canvas_reported: (-1, -1),
            field,
            picture: None,
        };
        self.elems.insert(id, e);
        match parent {
            Some(p) => {
                if let Some(pe) = self.elems.get_mut(&p) {
                    pe.children.push(id);
                }
            }
            None => self.roots.push(id),
        }
        for m in errors {
            self.error(m);
        }
        self.structure_changed = true;
        Ok(id)
    }

    /// Remove an element and everything under it.
    pub fn destroy(&mut self, id: u32) -> Result<(), String> {
        if !self.elems.contains_key(&id) {
            return Err(format!("element #{} does not exist (already destroyed?)", id));
        }
        let mut stack = alloc::vec![id];
        let mut doomed = Vec::new();
        while let Some(x) = stack.pop() {
            if let Some(e) = self.elems.get(&x) {
                stack.extend(e.children.iter().copied());
                doomed.push(x);
            }
        }
        let parent = self.elems.get(&id).and_then(|e| e.parent);
        match parent {
            Some(p) => {
                if let Some(pe) = self.elems.get_mut(&p) {
                    pe.children.retain(|c| *c != id);
                }
            }
            None => self.roots.retain(|r| *r != id),
        }
        for d in &doomed {
            self.elems.remove(d);
            if self.hover_hit == Some(*d) {
                self.hover_hit = None;
            }
            if self.press_target == Some(*d) {
                self.press_target = None;
            }
            if self.canvas_capture == Some(*d) {
                self.canvas_capture = None;
            }
            if self.bar_held.is_some_and(|b| b.0 == *d) {
                self.bar_held = None;
            }
        }
        let mut w = 0;
        for i in 0..self.n_pointer_events {
            if self.elems.contains_key(&self.pointer_events[i].0) {
                self.pointer_events[w] = self.pointer_events[i];
                w += 1;
            }
        }
        self.n_pointer_events = w;
        // Drop queued events for destroyed elements.
        let mut w = 0;
        for i in 0..self.n_events {
            if self.elems.contains_key(&self.events[i].0) {
                self.events[w] = self.events[i];
                w += 1;
            }
        }
        self.n_events = w;
        self.structure_changed = true;
        Ok(())
    }

    /// `ref[key]`: a named `add` argument of a live element.
    pub fn prop(&self, id: u32, key: &str) -> Result<VValue, String> {
        let e = self.elems.get(&id).ok_or_else(|| format!("element #{} does not exist (destroyed?)", id))?;
        match key {
            "kind" => Ok(VValue::String(e.kind.name().to_string())),
            "x" => Ok(VValue::Integer(e.rect.x as i64)),
            "y" => Ok(VValue::Integer(e.rect.y as i64)),
            "width" => Ok(VValue::Integer(e.rect.w as i64)),
            "height" => Ok(VValue::Integer(e.rect.h as i64)),
            "hovered" => Ok(VValue::Boolean(e.hovered)),
            _ => e.scope.get(key).cloned().ok_or_else(|| format!("element #{} has no property '{}'", id, key)),
        }
    }

    /// Every element's scope, so live expressions can read `ref[...]` of other
    /// elements while the tree is borrowed.
    pub fn scopes(&self) -> BTreeMap<u32, Scope> {
        self.elems.iter().map(|(k, e)| (*k, e.scope.clone())).collect()
    }

    /// Whether `refresh` has anything to do: a variable was written, a second
    /// went by, or the elements changed since it last ran.
    pub fn needs_refresh(&self, generation: u64, now_sec: u64) -> bool {
        self.structure_changed || generation != self.gen_seen || now_sec != self.time_seen
    }

    // ---------------- live evaluation ----------------

    /// Re-evaluate live properties if a variable was written since last time
    /// (or, for elements that call time(), when `now_sec` changed). Returns
    /// true if anything visible changed.
    pub fn refresh(&mut self, ev: &mut dyn Evaluator, now_sec: u64) -> bool {
        let generation = ev.generation();
        let all = generation != self.gen_seen;
        let tick = now_sec != self.time_seen;
        if !self.needs_refresh(generation, now_sec) {
            return false;
        }
        // Only the kernel's variables changed (CPU_USAGE each second, the
        // network, ...): just the elements that read them are evaluated
        // again, not every element (40-70 ms of the desktop's loop under
        // QEMU). None: anything may have changed, so everything is.
        let written: Option<BTreeSet<String>> = if all && self.gen_seen != u64::MAX {
            ev.writes_since(self.gen_seen).map(|w| w.into_iter().collect())
        } else {
            None
        };
        self.gen_seen = generation;
        self.time_seen = now_sec;
        let mut changed = self.structure_changed;
        let ids: Vec<u32> = self.elems.keys().copied().collect();
        let mut errs: Vec<String> = Vec::new();
        for id in ids {
            let e = match self.elems.get_mut(&id) {
                Some(e) => e,
                None => continue,
            };
            let inputs_changed = all && match (&written, &e.deps) {
                (Some(w), Some(deps)) => w.iter().any(|name| deps.contains(name)),
                _ => true,
            };
            if !(inputs_changed || !e.evaluated || (tick && e.uses_time)) {
                continue;
            }
            ev.begin_reads();
            let mut base = Live::defaults();
            let mut fail = |k: &str, msg: String, l: &mut Live, kind: Kind| {
                errs.push(format!("element.{} #{} '{}': {}", kind.name(), id, k, msg));
                l.on_error(k);
            };
            for (k, x) in &e.live_exprs {
                match ev.eval(x, &e.scope) {
                    Ok(v) => {
                        if let Err(m) = base.apply(k, &v) {
                            fail(k, m, &mut base, e.kind);
                        }
                    }
                    Err(m) => fail(k, m, &mut base, e.kind),
                }
            }
            let mut hover = base.clone();
            if e.hover_exprs.is_empty() {
                if e.kind == Kind::Button {
                    hover.wash = 20;
                }
            } else {
                for (k, x) in &e.hover_exprs {
                    match ev.eval(x, &e.scope) {
                        Ok(v) => {
                            if let Err(m) = hover.apply(k, &v) {
                                fail(k, m, &mut hover, e.kind);
                            }
                        }
                        Err(m) => fail(k, m, &mut hover, e.kind),
                    }
                }
            }
            let mut pressed = hover.clone();
            if e.pressed_exprs.is_empty() {
                if e.kind == Kind::Button && e.hover_exprs.is_empty() {
                    pressed.wash = 36;
                }
            } else {
                for (k, x) in &e.pressed_exprs {
                    match ev.eval(x, &e.scope) {
                        Ok(v) => {
                            if let Err(m) = pressed.apply(k, &v) {
                                fail(k, m, &mut pressed, e.kind);
                            }
                        }
                        Err(m) => fail(k, m, &mut pressed, e.kind),
                    }
                }
            }
            if base != e.live || hover != e.live_hover || pressed != e.live_pressed || !e.evaluated {
                changed = true;
            }
            e.live = base;
            e.live_hover = hover;
            e.live_pressed = pressed;
            e.evaluated = true;
            match ev.end_reads() {
                Some(reads) => {
                    e.deps = Some(reads.globals);
                    e.uses_time |= reads.time;
                }
                None => e.deps = None,
            }
        }
        for m in errs {
            self.error(m);
        }
        self.structure_changed = false;
        changed
    }

    // ---------------- layout ----------------

    fn text_size(e: &Elem, live: &Live, fonts: Option<&FontLibrary>) -> (i32, i32) {
        if live.text.is_empty() {
            return (0, 0);
        }
        match fonts.and_then(|l| l.pick(&live.font_family, live.font_weight, false)) {
            Some(f) => {
                let mut st = TextStyle::px(sc_font(live.font_size));
                if e.snap.tabular {
                    st = st.tabular();
                }
                let fb = fonts.map(|l| l.fallbacks()).unwrap_or_default();
                let w = (measure_with(f, &fb, &live.text, &st) + 63) / 64;
                let m = f.metrics(st.size_q6);
                (w, (m.ascent_q6 + m.descent_q6 + 63) / 64)
            }
            // Without fonts: the 8x8 legacy cell, so layout still makes sense.
            None => (live.text.chars().count() as i32 * 9, 10),
        }
    }

    /// `text` in lines no wider than `width`, broken between words (inside one
    /// only if it's wider than a line by itself).
    fn wrap_lines(text: &str, width: i32, w_of: &dyn Fn(&str) -> i32) -> Vec<String> {
        let mut out = Vec::new();
        let space = w_of(" ");
        for para in text.split('\n') {
            let mut line = String::new();
            let mut at = 0;
            for word in para.split(' ').filter(|w| !w.is_empty()) {
                let w = w_of(word);
                if !line.is_empty() && at + space + w <= width {
                    line.push(' ');
                    line.push_str(word);
                    at += space + w;
                    continue;
                }
                if !line.is_empty() {
                    out.push(core::mem::take(&mut line));
                }
                at = w;
                if w <= width {
                    line.push_str(word);
                    continue;
                }
                at = 0;
                for ch in word.chars() {
                    let cw = w_of(ch.encode_utf8(&mut [0; 4]));
                    if !line.is_empty() && at + cw > width {
                        out.push(core::mem::take(&mut line));
                        at = 0;
                    }
                    line.push(ch);
                    at += cw;
                }
            }
            out.push(line);
        }
        out
    }

    /// A wrapping label's lines in `width` pixels, how wide they are, and
    /// each one's height.
    fn wrapped(e: &Elem, live: &Live, width: i32, fonts: Option<&FontLibrary>) -> (Vec<String>, i32, i32) {
        let Some(f) = fonts.and_then(|l| l.pick(&live.font_family, live.font_weight, false)) else {
            let w_of = |t: &str| t.chars().count() as i32 * 9;
            let lines = Self::wrap_lines(&live.text, width, &w_of);
            let w = lines.iter().map(|l| w_of(l)).max().unwrap_or(0);
            return (lines, w, 10);
        };
        let mut st = TextStyle::px(sc_font(live.font_size));
        if e.snap.tabular {
            st = st.tabular();
        }
        let fb = fonts.map(|l| l.fallbacks()).unwrap_or_default();
        // In 64ths of a pixel, so that a line's words add up to its width.
        let w_of = |t: &str| measure_with(f, &fb, t, &st);
        let lines = Self::wrap_lines(&live.text, width.saturating_mul(64), &w_of);
        let w = lines.iter().map(|l| w_of(l)).max().unwrap_or(0);
        (lines, (w + 63) / 64, Self::line_height(live, fonts))
    }

    /// A line of text's height in `live`'s font (a field's, whatever it holds).
    /// The side of its icon's square and the space after it: nothing without
    /// an icon, and no space without text.
    fn icon_room(e: &Elem, l: &Live, text_w: i32) -> (i32, i32) {
        if !e.kind.has_icon() || (l.icon.is_empty() && l.picture.is_empty()) {
            return (0, 0);
        }
        (e.snap.icon_size, if text_w > 0 { e.snap.icon_gap } else { 0 })
    }

    fn line_height(live: &Live, fonts: Option<&FontLibrary>) -> i32 {
        match fonts.and_then(|l| l.pick(&live.font_family, live.font_weight, false)) {
            Some(f) => {
                let m = f.metrics(TextStyle::px(sc_font(live.font_size)).size_q6);
                (m.ascent_q6 + m.descent_q6 + 63) / 64
            }
            None => 10,
        }
    }

    fn content_pad(e: &Elem) -> [i32; 4] {
        let p = e.snap.padding;
        match &e.snap.flow {
            Some(f) => [p[0] + f.padding[0], p[1] + f.padding[1], p[2] + f.padding[2], p[3] + f.padding[3]],
            None => p,
        }
    }

    fn in_flow(e: &Elem) -> bool {
        e.snap.position.is_none()
    }

    /// Preferred size of an element given the space its parent offers.
    fn measure(&self, id: u32, avail: (i32, i32), fonts: Option<&FontLibrary>, depth: u32) -> (i32, i32) {
        let e = match self.elems.get(&id) {
            Some(e) => e,
            None => return (0, 0),
        };
        if !e.live.visible || depth > 64 {
            return (0, 0);
        }
        let (dw, dh) = e.snap.size;
        let fixed_w = if dw.is_auto() { None } else { Some(dw.resolve(avail.0, 0)) };
        let fixed_h = if dh.is_auto() { None } else { Some(dh.resolve(avail.1, 0)) };
        let (mut w, mut h) = (fixed_w.unwrap_or(0), fixed_h.unwrap_or(0));
        if fixed_w.is_none() || fixed_h.is_none() {
            let (iw, ih) = self.intrinsic(e, (fixed_w.unwrap_or(avail.0), fixed_h.unwrap_or(avail.1)), fonts, depth);
            if fixed_w.is_none() {
                w = iw;
            }
            if fixed_h.is_none() {
                h = ih;
            }
        }
        let w = w.max(e.snap.min.0).min(e.snap.max.0).max(0);
        let h = h.max(e.snap.min.1).min(e.snap.max.1).min(e.snap.max_height.resolve(avail.1, i32::MAX)).max(0);
        (w, h)
    }

    fn intrinsic(&self, e: &Elem, avail: (i32, i32), fonts: Option<&FontLibrary>, depth: u32) -> (i32, i32) {
        let pad = Self::content_pad(e);
        let (px, py) = (pad[1] + pad[3], pad[0] + pad[2]);
        if e.snap.wrap && e.kind == Kind::Label && e.children.is_empty() && !e.live.text.is_empty() {
            let (iw, gap) = Self::icon_room(e, &e.live, 1);
            let room = avail.0.min(e.snap.max.0) - px - iw - gap;
            let (lines, tw, lh) = Self::wrapped(e, &e.live, room.max(1), fonts);
            return (tw + iw + gap + px, (lines.len() as i32 * lh).max(iw) + py);
        }
        // (Those with a place of their own, as a tip above a button, don't
        // count: it's still as big as its text.)
        if e.kind.has_icon() && !e.children.iter().any(|c| self.elems.get(c).is_some_and(Self::in_flow)) {
            let (tw, th) = if e.kind.has_text() { Self::text_size(e, &e.live, fonts) } else { (0, 0) };
            let (iw, gap) = Self::icon_room(e, &e.live, tw);
            return (iw + gap + tw + px, th.max(iw) + py);
        }
        if e.kind == Kind::Divider && e.children.is_empty() {
            return (sc(1), sc(1));
        }
        if e.kind == Kind::Field {
            return (sc(FIELD_DEFAULT_WIDTH) + px, Self::line_height(&e.live, fonts) + py);
        }
        let inner = ((avail.0 - px).max(0), (avail.1 - py).max(0));
        let kids: Vec<(i32, i32)> = e
            .children
            .iter()
            .filter_map(|c| self.elems.get(c))
            .filter(|c| c.live.visible && Self::in_flow(c))
            .map(|c| self.measure(c.id, inner, fonts, depth + 1))
            .collect();
        if kids.is_empty() {
            return (px, py);
        }
        match &e.snap.flow {
            Some(f) => {
                let gaps = f.gap * (kids.len() as i32 - 1);
                if f.horizontal {
                    (kids.iter().map(|k| k.0).sum::<i32>() + gaps + px, kids.iter().map(|k| k.1).max().unwrap_or(0) + py)
                } else {
                    (kids.iter().map(|k| k.0).max().unwrap_or(0) + px, kids.iter().map(|k| k.1).sum::<i32>() + gaps + py)
                }
            }
            None => (kids.iter().map(|k| k.0).max().unwrap_or(0) + px, kids.iter().map(|k| k.1).max().unwrap_or(0) + py),
        }
    }

    /// The smallest size along one axis that `id` can be shrunk to in a
    /// full flow row: a fixed size, the minimum of one that's a percentage (if
    /// it has one), a text element's `min_width`/`min_height`
    /// (its whole text if it has none), or a container's children's minimums.
    fn min_main(&self, id: u32, horizontal: bool, avail: (i32, i32), fonts: Option<&FontLibrary>, depth: u32) -> i32 {
        let e = match self.elems.get(&id) {
            Some(e) => e,
            None => return 0,
        };
        if !e.live.visible || depth > 64 {
            return 0;
        }
        let measured = self.measure(id, avail, fonts, depth);
        let full = if horizontal { measured.0 } else { measured.1 };
        let dim = if horizontal { e.snap.size.0 } else { e.snap.size.1 };
        let floor = if horizontal { e.snap.min.0 } else { e.snap.min.1 };
        if let Dim::Rel { pct_bp, .. } = dim {
            // A share of the row, with a minimum of its own: down to that, so
            // "100%" beside others is what they leave.
            return if pct_bp > 0 && floor > 0 { floor.min(full) } else { full };
        }
        let kids: Vec<u32> = e
            .children
            .iter()
            .filter(|c| self.elems.get(c).map_or(false, |ce| ce.live.visible && Self::in_flow(ce)))
            .copied()
            .collect();
        if kids.is_empty() {
            // Text: down to its minimum if it has one, else not at all.
            return if floor > 0 { floor.min(full) } else { full };
        }
        let pad = Self::content_pad(e);
        let pad_main = if horizontal { pad[1] + pad[3] } else { pad[0] + pad[2] };
        // What scrolls gives way before what doesn't.
        if !horizontal && self.scrolls(e) {
            return pad_main.max(floor).min(full);
        }
        let mins = kids.iter().map(|&c| self.min_main(c, horizontal, avail, fonts, depth + 1));
        let inner = match &e.snap.flow {
            Some(f) if f.horizontal == horizontal => mins.sum::<i32>() + f.gap * (kids.len() as i32 - 1),
            _ => mins.max().unwrap_or(0),
        };
        (inner + pad_main).max(floor).min(full)
    }

    fn place_abs(e: &Elem, parent: IRect, size: (i32, i32)) -> IRect {
        let (dx, dy) = e.snap.position.unwrap_or((Dim::px(0), Dim::px(0)));
        let ox = dx.resolve(parent.w, 0);
        let oy = dy.resolve(parent.h, 0);
        let x = match e.snap.anchor.0 {
            HAnchor::Left => parent.x + ox,
            HAnchor::Right => parent.right() - ox - size.0,
            HAnchor::Center => parent.x + (parent.w - size.0) / 2 + ox,
        };
        let y = match e.snap.anchor.1 {
            VAnchor::Top => parent.y + oy,
            VAnchor::Bottom => parent.bottom() - oy - size.1,
            VAnchor::Center => parent.y + (parent.h - size.1) / 2 + oy,
        };
        IRect::new(x, y, size.0, size.1)
    }

    fn scrolls(&self, e: &Elem) -> bool {
        e.snap.scroll && e.snap.flow.as_ref().is_some_and(|f| !f.horizontal)
    }

    #[allow(clippy::too_many_arguments)]
    fn arrange(&self, id: u32, rect: IRect, clip: IRect, fonts: Option<&FontLibrary>, out: &mut Vec<(u32, IRect, IRect)>, depth: u32) {
        let e = match self.elems.get(&id) {
            Some(e) => e,
            None => return,
        };
        out.push((id, rect, clip));
        if depth > 64 {
            return;
        }
        let scrolls = self.scrolls(e);
        let clip = if scrolls { clip.intersect(&rect) } else { clip };
        let pad = Self::content_pad(e);
        let mut content = IRect::new(rect.x + pad[3], rect.y + pad[0], (rect.w - pad[1] - pad[3]).max(0), (rect.h - pad[0] - pad[2]).max(0));
        // Positioned children: relative to this element's box.
        let mut flow_kids: Vec<(u32, (i32, i32))> = Vec::new();
        for c in &e.children {
            let ce = match self.elems.get(c) {
                Some(x) => x,
                None => continue,
            };
            if !ce.live.visible || self.gives_way(ce) {
                continue;
            }
            if !Self::in_flow(ce) {
                let size = self.measure(*c, (rect.w, rect.h), fonts, depth + 1);
                self.arrange(*c, Self::place_abs(ce, rect, size), clip, fonts, out, depth + 1);
            } else {
                flow_kids.push((*c, self.measure(*c, (content.w, content.h), fonts, depth + 1)));
            }
        }
        if flow_kids.is_empty() {
            e.scroll_max.set(0);
            return;
        }
        let flow = match &e.snap.flow {
            Some(f) => f.clone(),
            None => {
                // No flow: every child sits at the content origin.
                for (c, s) in flow_kids {
                    self.arrange(c, IRect::new(content.x, content.y, s.0, s.1), clip, fonts, out, depth + 1);
                }
                return;
            }
        };
        let n = flow_kids.len() as i32;
        let (main_len, cross_len) = if flow.horizontal { (content.w, content.h) } else { (content.h, content.w) };
        let mut total: i32 = flow_kids.iter().map(|(_, s)| if flow.horizontal { s.0 } else { s.1 }).sum::<i32>() + flow.gap * (n - 1);
        if scrolls {
            let max = (total - main_len).max(0);
            let at = e.scrolled.get().clamp(0, max);
            e.scroll_max.set(max);
            e.scrolled.set(at);
            content.y -= at;
        }
        // Too long for the row: children shrink, none below its minimum. In a
        // row the widest go first, down to one width, so a taskbar full of
        // windows takes from the long titles and leaves the short ones, the
        // tray and the clock whole. In a column each gives in proportion to
        // how far above its minimum it is.
        if total > main_len && !scrolls {
            let mins: Vec<i32> = flow_kids
                .iter()
                .map(|(c, _)| self.min_main(*c, flow.horizontal, (content.w, content.h), fonts, depth + 1))
                .collect();
            if flow.horizontal {
                let room = main_len - flow.gap * (n - 1);
                let at = |w: i32, m: i32, cap: i32| w.min(cap.max(m));
                let fits = |cap: i32| flow_kids.iter().zip(&mins).map(|((_, s), &m)| at(s.0, m, cap) as i64).sum::<i64>() <= room as i64;
                // The largest cap that fits (0 when even the minimums don't).
                let (mut cap, mut over) = (0, flow_kids.iter().map(|(_, s)| s.0).max().unwrap_or(0) + 1);
                while over - cap > 1 {
                    let mid = cap + (over - cap) / 2;
                    if fits(mid) { cap = mid } else { over = mid }
                }
                for ((_, s), &m) in flow_kids.iter_mut().zip(&mins) { s.0 = at(s.0, m, cap); }
                total = flow_kids.iter().map(|(_, s)| s.0).sum::<i32>() + flow.gap * (n - 1);
            } else {
                let slack: Vec<i64> = flow_kids.iter().zip(&mins).map(|((_, s), &m)| (s.1 - m).max(0) as i64).collect();
                let all_slack: i64 = slack.iter().sum();
                if all_slack > 0 {
                    let deficit = ((total - main_len) as i64).min(all_slack);
                    for ((_, s), &sl) in flow_kids.iter_mut().zip(&slack) {
                        let cut = (deficit * sl + all_slack - 1) / all_slack; // round up: fit for sure
                        let cut = cut.min(sl) as i32;
                        s.1 -= cut;
                        total -= cut;
                    }
                }
            }
        }
        let free = (main_len - total).max(0);
        let (mut cursor, extra) = match flow.justify {
            Justify::Start => (0, 0),
            Justify::Center => (free / 2, 0),
            Justify::End => (free, 0),
            Justify::SpaceBetween => (0, if n > 1 { free / (n - 1) } else { 0 }),
            Justify::SpaceAround => (free / (2 * n), free / n),
            Justify::SpaceEvenly => (free / (n + 1), free / (n + 1)),
        };
        if flow.justify == Justify::SpaceBetween && n == 1 {
            cursor = 0;
        }
        for (i, (c, s)) in flow_kids.iter().enumerate() {
            let ce = &self.elems[c];
            let (mut cw, mut ch) = *s;
            let stretch_cross = flow.align == Align::Stretch
                && if flow.horizontal { ce.snap.size.1.is_auto() } else { ce.snap.size.0.is_auto() };
            if stretch_cross {
                if flow.horizontal {
                    ch = cross_len;
                } else {
                    cw = cross_len;
                }
            }
            // Whatever still doesn't fit is cut at the row's end rather than
            // drawn over what lies past it.
            let room = if scrolls { i32::MAX } else { (main_len - cursor).max(0) };
            if flow.horizontal { cw = cw.min(room) } else { ch = ch.min(room) }
            let (m_size, c_size) = if flow.horizontal { (cw, ch) } else { (ch, cw) };
            let cross_off = match flow.align {
                Align::Start | Align::Stretch => 0,
                Align::Center => (cross_len - c_size) / 2,
                Align::End => cross_len - c_size,
            };
            let r = if flow.horizontal {
                IRect::new(content.x + cursor, content.y + cross_off, cw, ch)
            } else {
                IRect::new(content.x + cross_off, content.y + cursor, cw, ch)
            };
            self.arrange(*c, r, clip, fonts, out, depth + 1);
            cursor += m_size + flow.gap;
            if i + 1 < flow_kids.len() {
                cursor += extra;
            }
        }
    }

    /// Lay out the whole tree for a screen, rebuild the paint order. Returns
    /// true if any element moved or resized.
    /// Lay the elements out in `area` (x, y, width, height): the main
    /// display, where the shell is (desktop::main_display).
    pub fn layout(&mut self, area: (i32, i32, i32, i32), fonts: Option<&FontLibrary>) -> bool {
        let screen = (area.2, area.3);
        self.screen = screen;
        let screen_rect = IRect::new(area.0, area.1, area.2, area.3);
        let mut moved = self.place(screen_rect, fonts);
        // The focus moved out of sight of what scrolls: scrolled to it.
        if core::mem::replace(&mut self.reveal, false) && self.scroll_to_focus() {
            moved |= self.place(screen_rect, fonts);
        }
        // Paint order: depth first; within siblings by (z, insertion order);
        // negative z draws before (behind) the parent.
        let mut overlay = Vec::new();
        let mut desktop = Vec::new();
        for r in self.roots.clone() {
            if let Some(e) = self.elems.get(&r) {
                if !e.live.visible {
                    continue;
                }
                desktop.push(r);
                let kids = self.sorted_children(r);
                for c in kids {
                    self.collect_order(c, &mut overlay, 0);
                }
            }
        }
        if overlay != self.overlay_order || desktop != self.desktop_order {
            moved = true;
        }
        self.overlay_order = overlay;
        self.desktop_order = desktop;
        self.settle_focus();
        moved
    }

    /// Is it out of the way of a window that fills the main display?
    fn gives_way(&self, e: &Elem) -> bool {
        self.full_screen && !e.snap.over_full_screen.unwrap_or(e.snap.reserve.is_none())
    }

    /// Is something open that a press elsewhere closes (the Start menu)?
    pub fn menu_open(&self) -> bool {
        self.elems.values().any(|e| e.on_dismiss.is_some() && e.live.visible && !e.rect.is_empty())
    }

    /// Work out every element's box. True if one moved or resized.
    fn place(&mut self, screen_rect: IRect, fonts: Option<&FontLibrary>) -> bool {
        let screen = (screen_rect.w, screen_rect.h);
        let mut out: Vec<(u32, IRect, IRect)> = Vec::new();
        for r in self.roots.clone() {
            let e = match self.elems.get(&r) {
                Some(e) => e,
                None => continue,
            };
            if !e.live.visible {
                continue;
            }
            let size = self.measure(r, screen, fonts, 0);
            let rect = Self::place_abs(e, screen_rect, size);
            self.arrange(r, rect, EVERYWHERE, fonts, &mut out, 0);
        }
        let mut moved = false;
        let placed: BTreeMap<u32, (IRect, IRect)> = out.into_iter().map(|(id, r, c)| (id, (r, c))).collect();
        for (id, e) in self.elems.iter_mut() {
            // Elements not placed (hidden, or under a hidden parent) get an empty box.
            let (r, c) = placed.get(id).copied().unwrap_or((IRect::EMPTY, EVERYWHERE));
            // A menu that's shown again starts at its top.
            if r.is_empty() && !self.in_window {
                e.scrolled.set(0);
            }
            if r != e.rect || c != e.clip {
                moved = true;
                e.rect = r;
                e.clip = c;
            }
        }
        moved
    }

    // ---------------- scrolling ----------------

    /// The nearest scrolling element at or above `id` with more than fits.
    fn scroller_of(&self, id: u32) -> Option<u32> {
        let mut node = Some(id);
        for _ in 0..65 {
            let e = self.elems.get(&node?)?;
            if self.scrolls(e) && e.scroll_max.get() > 0 {
                return node;
            }
            node = e.parent;
        }
        None
    }

    /// True if it moved (the next layout moves what's in it).
    fn scroll_elem(&mut self, id: u32, to: i32) -> bool {
        let Some(e) = self.elems.get(&id) else { return false };
        let to = to.clamp(0, e.scroll_max.get());
        if e.scrolled.replace(to) == to {
            return false;
        }
        self.state_changed = true;
        true
    }

    /// The wheel at (x, y): `by` pixels down. True if something there scrolls.
    pub fn scroll_at(&mut self, x: i32, y: i32, by: i32) -> bool {
        let Some(s) = self.hit(x, y).and_then(|h| self.scroller_of(h)) else { return false };
        let to = self.elems[&s].scrolled.get().saturating_add(by);
        self.scroll_elem(s, to);
        true
    }

    /// Scroll the element whose `id` is `name` by `pages` of it and `by`
    /// pixels.
    pub fn scroll_named(&mut self, name: &str, pages: i32, by: i32) {
        let Some((id, to)) = self.find_by_id(name).map(|e| {
            let page = (e.rect.h - sc(SCROLL_STEP)).max(1);
            (e.id, e.scrolled.get().saturating_add(pages.saturating_mul(page)).saturating_add(by))
        }) else { return };
        self.scroll_elem(id, to);
    }

    /// Scroll so that the focused element shows. True if anything moved.
    fn scroll_to_focus(&mut self) -> bool {
        let Some(f) = self.focus else { return false };
        let Some(s) = self.scroller_of(f) else { return false };
        let (r, view) = (self.elems[&f].rect, self.elems[&s].rect);
        // With room for the ring, and a little of what is next to it.
        let near = sc(16);
        let by = if r.y - near < view.y {
            r.y - near - view.y
        } else {
            (r.bottom() + near - view.bottom()).max(0)
        };
        let to = self.elems[&s].scrolled.get() + by;
        self.scroll_elem(s, to)
    }

    /// A scrolling element's bar: the column it moves in, and its thumb.
    fn scroll_bar(&self, e: &Elem) -> Option<(IRect, IRect)> {
        let max = e.scroll_max.get();
        if !self.scrolls(e) || max <= 0 || e.rect.is_empty() {
            return None;
        }
        let (w, right, gap) = (sc(SCROLL_BAR.0), sc(SCROLL_BAR.1), sc(SCROLL_BAR.2));
        let r = e.rect;
        let track = IRect::new(r.right() - w - right, r.y + gap, w, (r.h - 2 * gap).max(1));
        // The thumb is to the track as what shows is to all of it.
        let all = (r.h + max) as i64;
        let h = ((track.h as i64 * r.h as i64 / all) as i32).max(sc(SCROLL_BAR.3)).min(track.h);
        let y = track.y + ((track.h - h) as i64 * e.scrolled.get() as i64 / max as i64) as i32;
        Some((track, IRect::new(track.x, y, w, h)))
    }

    /// The pointer on a scroll bar: pressed (beside the thumb, it comes
    /// there), dragged, let go. True if it's the bar's. Allocation-free.
    fn bar_pointer(&mut self, x: i32, y: i32, down_edge: bool, up_edge: bool) -> bool {
        if down_edge {
            let reach = sc(4);
            // The innermost one there.
            let at = self.elems.values().filter_map(|e| self.scroll_bar(e).map(|b| (e, b)))
                .filter(|(e, (track, _))| x >= track.x - reach && x < e.rect.right() && y >= track.y && y < track.bottom()
                    && x < e.clip.right() && y >= e.clip.y && y < e.clip.bottom())
                .last()
                .map(|(e, (_, thumb))| (e.id, if y >= thumb.y && y < thumb.bottom() { y - thumb.y } else { thumb.h / 2 }));
            self.bar_held = at;
        }
        let Some((id, grip)) = self.bar_held else { return false };
        if let Some((track, thumb, max)) = self.elems.get(&id).and_then(|e| self.scroll_bar(e).map(|b| (b.0, b.1, e.scroll_max.get()))) {
            let room = (track.h - thumb.h).max(1);
            let to = ((y - grip - track.y).clamp(0, room) as i64 * max as i64 / room as i64) as i32;
            self.scroll_elem(id, to);
        }
        if up_edge {
            self.bar_held = None;
        }
        true
    }

    fn paint_scroll_bars(&self, c: &mut Canvas, cache: &mut Cache) {
        for e in self.elems.values() {
            let Some((_, thumb)) = self.scroll_bar(e) else { continue };
            let held = self.bar_held.is_some_and(|b| b.0 == e.id);
            let prev = c.push_clip(e.clip);
            let shape = Shape { rect: thumb, radii: Radii::uniform((thumb.w / 2) as u16), rotation: Angle::ZERO };
            // The text's colour, faint: it shows on any background.
            c.fill_shape(&shape, &Paint::Solid(self.focus_ring.0), if held { 170 } else { 90 }, cache);
            c.pop_clip(prev);
        }
    }

    fn sorted_children(&self, id: u32) -> Vec<u32> {
        let mut kids: Vec<(i32, u64, u32)> = match self.elems.get(&id) {
            Some(e) => e.children.iter().filter_map(|c| self.elems.get(c)).map(|c| (c.snap.z, c.seq, c.id)).collect(),
            None => Vec::new(),
        };
        kids.sort();
        kids.into_iter().map(|k| k.2).collect()
    }

    fn collect_order(&self, id: u32, out: &mut Vec<u32>, depth: u32) {
        let e = match self.elems.get(&id) {
            Some(e) => e,
            None => return,
        };
        if !e.live.visible || self.gives_way(e) || depth > 64 {
            return;
        }
        let kids = self.sorted_children(id);
        for c in kids.iter().filter(|c| self.elems[c].snap.z < 0) {
            self.collect_order(*c, out, depth + 1);
        }
        out.push(id);
        for c in kids.iter().filter(|c| self.elems[c].snap.z >= 0) {
            self.collect_order(*c, out, depth + 1);
        }
    }

    // ---------------- input (no allocation: safe from the timer ISR) ----------------

    /// Is one of the shell's elements (shown) at (x, y)?
    pub fn over(&self, x: i32, y: i32) -> bool {
        self.hit(x, y).is_some()
    }

    fn hit(&self, x: i32, y: i32) -> Option<u32> {
        // In a window the roots are its content too (on the desktop their
        // bodies are the desktop's, under the windows).
        let roots: &[u32] = if self.in_window { &self.desktop_order } else { &[] };
        for id in self.overlay_order.iter().rev().chain(roots.iter().rev()) {
            if let Some(e) = self.elems.get(id) {
                let r = e.rect.intersect(&e.clip);
                if x >= r.x && y >= r.y && x < r.right() && y < r.bottom() {
                    return Some(*id);
                }
            }
        }
        None
    }

    /// Does a press at (x, y) drag the window (an app window's frame drawn
    /// by its script)? It does on an element with `drag_window`, or inside
    /// one, unless an element on the way there takes clicks (a button in a
    /// title bar) or is a canvas (whose presses are the app's).
    pub fn drag_area_at(&self, x: i32, y: i32) -> bool {
        let mut node = self.hit(x, y);
        for _ in 0..65 {
            let Some(e) = node.and_then(|n| self.elems.get(&n)) else { return false };
            if e.on_click.is_some() || e.kind == Kind::Canvas || e.kind == Kind::Field {
                return false;
            }
            if e.snap.drag_window {
                return true;
            }
            node = e.parent;
        }
        false
    }

    fn is_ancestor_or_self(&self, anc: u32, mut node: u32) -> bool {
        for _ in 0..65 {
            if node == anc {
                return true;
            }
            match self.elems.get(&node).and_then(|e| e.parent) {
                Some(p) => node = p,
                None => return false,
            }
        }
        false
    }

    fn push_event(&mut self, id: u32, k: EventKind) {
        if self.n_events < MAX_EVENTS {
            self.events[self.n_events] = (id, k);
            self.n_events += 1;
        }
    }

    /// A right press at (x, y): on_right_click of the element there or its
    /// nearest ancestor with one. True if it was on an element (the shell
    /// takes it, handler or not: the desktop's menu isn't for its elements).
    /// Allocation-free.
    pub fn right_press(&mut self, x: i32, y: i32) -> bool {
        let Some(h) = self.hit(x, y) else { return false };
        let mut node = Some(h);
        let mut guard = 0;
        while let Some(n) = node {
            guard += 1;
            if guard > 65 {
                break;
            }
            if self.elems.get(&n).is_some_and(|e| e.on_right_click.is_some()) {
                self.push_event(n, EventKind::RightClick);
                self.state_changed = true;
                break;
            }
            node = self.elems.get(&n).and_then(|e| e.parent);
        }
        true
    }

    /// Feed one pointer sample. `down_edge` / `up_edge` are left-button
    /// transitions. Returns true if the shell took the press (so it must not
    /// reach the windows underneath). Allocation-free.
    pub fn pointer(&mut self, x: i32, y: i32, down_edge: bool, up_edge: bool) -> bool {
        if self.bar_pointer(x, y, down_edge, up_edge) {
            return true;
        }
        let hit = self.hit(x, y);
        if hit != self.hover_hit {
            // Leave: old chain minus new chain. Enter: new chain minus old chain.
            let old = self.hover_hit;
            let mut node = old;
            let mut guard = 0;
            while let Some(n) = node {
                guard += 1;
                if guard > 65 {
                    break;
                }
                let still = hit.map_or(false, |h| self.is_ancestor_or_self(n, h));
                let parent = self.elems.get(&n).and_then(|e| e.parent);
                if !still {
                    let has = self.elems.get(&n).map_or(false, |e| e.on_hover_leave.is_some());
                    if let Some(e) = self.elems.get_mut(&n) {
                        e.hovered = false;
                    }
                    if has {
                        self.push_event(n, EventKind::HoverLeave);
                    }
                }
                node = parent;
            }
            let mut node = hit;
            guard = 0;
            while let Some(n) = node {
                guard += 1;
                if guard > 65 {
                    break;
                }
                let was = old.map_or(false, |o| self.is_ancestor_or_self(n, o));
                let parent = self.elems.get(&n).and_then(|e| e.parent);
                if !was {
                    let has = self.elems.get(&n).map_or(false, |e| e.on_hover_enter.is_some());
                    if let Some(e) = self.elems.get_mut(&n) {
                        e.hovered = true;
                    }
                    if has {
                        self.push_event(n, EventKind::HoverEnter);
                    }
                }
                node = parent;
            }
            self.hover_hit = hit;
            self.state_changed = true;
        }
        self.canvas_pointer(hit, x, y, down_edge, up_edge);
        if up_edge {
            if let Some(p) = self.press_target.take() {
                if let Some(e) = self.elems.get_mut(&p) {
                    e.pressed = false;
                }
                self.state_changed = true;
            }
        }
        if down_edge {
            // A press outside a showing element with on_dismiss (the Start
            // menu) tells it, after any click the press is: a toggle (the
            // Start button) has run first, so the menu ends up closed.
            let took = self.press(hit, x);
            self.dismiss_outside(Some((x, y)));
            return took;
        }
        false
    }

    /// The pointer for the app on a canvas: a press on one, then drags and
    /// the release wherever they are (positions relative to the canvas).
    /// Allocation-free.
    fn canvas_pointer(&mut self, hit: Option<u32>, x: i32, y: i32, down_edge: bool, up_edge: bool) {
        let moved = (x, y) != self.last_xy;
        self.last_xy = (x, y);
        if down_edge {
            if let Some(h) = hit.filter(|h| self.elems.get(h).is_some_and(|e| e.kind == Kind::Canvas)) {
                self.canvas_capture = Some(h);
                self.push_pointer(h, PointerAction::Press, x, y);
            }
            return;
        }
        let Some(c) = self.canvas_capture else { return };
        if up_edge {
            self.canvas_capture = None;
            self.push_pointer(c, PointerAction::Release, x, y);
        } else if moved {
            self.push_pointer(c, PointerAction::Drag, x, y);
        }
    }

    fn push_pointer(&mut self, id: u32, action: PointerAction, x: i32, y: i32) {
        let Some(r) = self.elems.get(&id).map(|e| e.rect) else { return };
        let (cx, cy) = (x - r.x, y - r.y);
        if action == PointerAction::Drag {
            // Only a move makes a drag; moves the app hasn't taken yet
            // become one (the latest position).
            if let Some(last) = self.n_pointer_events.checked_sub(1).map(|i| &mut self.pointer_events[i]) {
                if last.0 == id && last.1 == PointerAction::Drag {
                    *last = (id, action, cx, cy);
                    return;
                }
            }
        }
        if self.n_pointer_events < MAX_POINTER_EVENTS {
            self.pointer_events[self.n_pointer_events] = (id, action, cx, cy);
            self.n_pointer_events += 1;
        }
    }

    /// The canvas pointer events since the last call: (the canvas's `id`
    /// argument, what happened, x, y in the canvas). Canvases without an
    /// `id` have theirs dropped.
    pub fn take_canvas_pointer(&mut self) -> Vec<(String, PointerAction, i32, i32)> {
        let mut out = Vec::new();
        for i in 0..self.n_pointer_events {
            let (id, a, x, y) = self.pointer_events[i];
            if let Some(VValue::String(name)) = self.elems.get(&id).and_then(|e| e.scope.get("id")) {
                out.push((name.clone(), a, x, y));
            }
        }
        self.n_pointer_events = 0;
        out
    }

    /// The canvas element whose `id` argument is `name`.
    fn canvas_named(&self, name: &str) -> Option<u32> {
        self.elems
            .values()
            .find(|e| e.kind == Kind::Canvas && matches!(e.scope.get("id"), Some(VValue::String(s)) if s == name))
            .map(|e| e.id)
    }

    /// The canvas at (x, y), topmost: its `id`, and the point in it.
    pub fn canvas_at(&self, x: i32, y: i32) -> Option<(String, i32, i32)> {
        let e = self.elems.get(&self.hit(x, y)?).filter(|e| e.kind == Kind::Canvas)?;
        match e.scope.get("id") {
            Some(VValue::String(s)) => Some((s.clone(), x - e.rect.x, y - e.rect.y)),
            _ => None,
        }
    }

    /// Where the canvas whose `id` is `name` is on the screen (None if
    /// there's none, or it isn't shown).
    pub fn canvas_rect(&self, name: &str) -> Option<IRect> {
        self.elems.get(&self.canvas_named(name)?).map(|e| e.rect).filter(|r| !r.is_empty())
    }

    /// Give the keyboard to the field whose `id` is `name`, its caret at the
    /// end. False if there's no such field on show (it is laid out first).
    pub fn focus_field(&mut self, name: &str) -> bool {
        let id = self.elems.values()
            .find(|e| e.kind == Kind::Field && matches!(e.scope.get("id"), Some(VValue::String(s)) if s == name))
            .map(|e| e.id);
        let Some(id) = id.filter(|id| self.focusable(*id)) else { return false };
        self.kb_engaged = true;
        self.focus_visible = false;
        self.focus_picked = false;
        self.want_pick = false;
        self.set_focus(id);
        if let Some(f) = self.elems.get_mut(&id).and_then(|e| e.field.as_mut()) {
            f.caret = f.chars();
        }
        true
    }

    /// The size of the canvas whose `id` is `name` (0 x 0 while it isn't
    /// shown), or None if there's no such canvas.
    pub fn canvas_size(&self, name: &str) -> Option<(i32, i32)> {
        let e = self.elems.get(&self.canvas_named(name)?)?;
        Some((e.rect.w.max(0), e.rect.h.max(0)))
    }

    /// Pixels the canvas whose `id` is `name` holds now.
    pub fn canvas_held(&self, name: &str) -> usize {
        self.canvas_named(name).and_then(|id| self.elems.get(&id)).and_then(|e| e.canvas.as_ref()).map_or(0, |c| c.px.len())
    }

    /// Show `img` in the canvas whose `id` is `name`. Returns the image it
    /// showed before, or gives `img` back if there's no such canvas.
    pub fn set_canvas(&mut self, name: &str, img: CanvasImage) -> Result<Option<CanvasImage>, CanvasImage> {
        let Some(id) = self.canvas_named(name) else { return Err(img) };
        let e = self.elems.get_mut(&id).ok_or(CanvasImage::default())?;
        self.state_changed = true;
        Ok(e.canvas.replace(img))
    }

    /// Pixels held by every canvas.
    pub fn canvas_pixels(&self) -> usize {
        self.elems.values().filter_map(|e| e.canvas.as_ref()).map(|c| c.px.len()).sum()
    }

    /// The canvases whose size changed since they were last reported (and
    /// those never reported): (`id`, width, height). Call after `layout`.
    pub fn take_canvas_sizes(&mut self) -> Vec<(String, i32, i32)> {
        let mut out = Vec::new();
        for e in self.elems.values_mut().filter(|e| e.kind == Kind::Canvas) {
            let size = (e.rect.w.max(0), e.rect.h.max(0));
            if size == e.canvas_reported {
                continue;
            }
            e.canvas_reported = size;
            if let Some(VValue::String(name)) = e.scope.get("id") {
                out.push((name.clone(), size.0, size.1));
            }
        }
        out
    }

    /// Esc: every showing element with on_dismiss is told. True if any was.
    pub fn dismiss(&mut self) -> bool {
        self.dismiss_outside(None)
    }

    /// The element typing in opens Search (`type_to_search`), and whether it
    /// shows. None: the script has none.
    pub fn typing_searches(&self) -> Option<bool> {
        let mut shows = None;
        for e in self.elems.values().filter(|e| e.snap.type_to_search) {
            shows = Some(shows == Some(true) || (e.live.visible && e.rect.w > 0 && e.rect.h > 0));
        }
        shows
    }

    /// Queue on_dismiss for the showing elements with one that `at` is
    /// outside of (all of them for None). Allocation-free.
    fn dismiss_outside(&mut self, at: Option<(i32, i32)>) -> bool {
        let mut any = false;
        for (id, e) in self.elems.iter() {
            if e.on_dismiss.is_none() || !e.live.visible || e.rect.w <= 0 || e.rect.h <= 0 {
                continue;
            }
            let r = e.rect;
            let inside = at.is_some_and(|(x, y)| x >= r.x && y >= r.y && x < r.right() && y < r.bottom());
            if !inside && self.n_events < MAX_EVENTS {
                self.events[self.n_events] = (*id, EventKind::Dismiss);
                self.n_events += 1;
                any = true;
            }
        }
        if any {
            self.state_changed = true;
        }
        any
    }

    /// A left press on `hit`: the click goes to it or its nearest ancestor
    /// with on_click. True if the shell took it (it was on an element).
    fn press(&mut self, hit: Option<u32>, x: i32) -> bool {
        // A field takes the keyboard, its caret where it was pressed.
        if let Some(h) = hit.filter(|h| self.elems.get(h).is_some_and(|e| e.kind == Kind::Field)) {
            if let Some(f) = self.elems.get_mut(&h).and_then(|e| e.field.as_mut()) {
                f.click_x = Some(x);
            }
            self.focus = Some(h);
            self.focus_visible = false;
            self.focus_picked = false;
            self.focus_group = self.group_of(h);
            self.kb_engaged = true;
            self.press_target = Some(h);
            self.state_changed = true;
            return true;
        }
        if let Some(h) = hit {
            // The click goes to the nearest element (self or ancestor) with on_click.
            let mut node = Some(h);
            let mut target = h;
            let mut guard = 0;
            while let Some(n) = node {
                guard += 1;
                if guard > 65 {
                    break;
                }
                if self.elems.get(&n).map_or(false, |e| e.on_click.is_some()) {
                    target = n;
                    self.push_event(n, EventKind::Click);
                    // The keyboard follows the click (no ring until a key
                    // moves it).
                    self.focus = Some(n);
                    self.focus_visible = false;
                    self.focus_picked = false;
                    self.focus_group = self.group_of(n);
                    self.kb_engaged = true;
                    break;
                }
                node = self.elems.get(&n).and_then(|e| e.parent);
            }
            if let Some(e) = self.elems.get_mut(&target) {
                e.pressed = true;
            }
            self.press_target = Some(target);
            self.state_changed = true;
            return true;
        }
        // A press on a window or the desktop: the keyboard is theirs again.
        if self.kb_engaged {
            self.kb_engaged = false;
            self.focus = None;
            self.want_pick = false;
            self.state_changed = true;
        }
        false
    }

    /// Handlers to run for queued pointer events, with the element ref as `self`,
    /// and whether the user clicked it (or chose it with a key), not just passed
    /// over it or clicked elsewhere.
    pub fn take_handlers(&mut self) -> Vec<(Handler, VValue, bool)> {
        let mut out = Vec::new();
        for i in 0..self.n_events {
            let (id, k) = self.events[i];
            if let Some(e) = self.elems.get(&id) {
                let h = match k {
                    EventKind::Click => &e.on_click,
                    EventKind::HoverEnter => &e.on_hover_enter,
                    EventKind::HoverLeave => &e.on_hover_leave,
                    EventKind::Dismiss => &e.on_dismiss,
                    EventKind::RightClick => &e.on_right_click,
                };
                if let Some(h) = h {
                    out.push((h.clone(), VValue::Ref(id), matches!(k, EventKind::Click | EventKind::RightClick)));
                }
            }
        }
        self.n_events = 0;
        out
    }

    // ---------------- fields ----------------

    /// The field that has the keyboard, if one does.
    fn focused_field(&self) -> Option<u32> {
        let f = self.focus.filter(|_| self.kb_engaged)?;
        let e = self.elems.get(&f)?;
        (e.kind == Kind::Field && e.live.visible && !e.rect.is_empty()).then_some(f)
    }

    /// Does a field have the keyboard (its keys are its own)?
    pub fn field_has_keys(&self) -> bool {
        self.focused_field().is_some()
    }

    /// Does a secure field have the keyboard?
    pub fn secure_has_keys(&self) -> bool {
        self.focused_field().and_then(|f| self.elems.get(&f)).is_some_and(|e| e.snap.secure)
    }

    /// A typed character for the field that has the keyboard: Backspace
    /// (\x08), Delete (\x7f), Enter (submitted), Esc (the keyboard goes back
    /// to the window), or a character to put at the caret. False if no
    /// field has the keyboard.
    pub fn field_char(&mut self, ch: char) -> bool {
        let Some(id) = self.focused_field() else { return false };
        if ch == '\x1b' {
            self.disengage();
            return true;
        }
        let Some(e) = self.elems.get_mut(&id) else { return false };
        let max = e.snap.max_length as usize;
        let Some(f) = e.field.as_mut() else { return false };
        match ch {
            '\x08' => {
                f.backspace();
            }
            '\x7f' => {
                f.delete();
            }
            '\n' | '\r' => f.submitted = true,
            c if c.is_control() => {}
            c => {
                f.insert(c, max);
            }
        }
        self.state_changed = true;
        true
    }

    /// A key without a character for the field that has the keyboard.
    pub fn field_key(&mut self, k: FieldKey) -> bool {
        let Some(id) = self.focused_field() else { return false };
        let Some(f) = self.elems.get_mut(&id).and_then(|e| e.field.as_mut()) else { return false };
        let n = f.chars();
        match k {
            FieldKey::Left => f.caret = f.caret.saturating_sub(1),
            FieldKey::Right => f.caret = (f.caret + 1).min(n),
            FieldKey::Home => f.caret = 0,
            FieldKey::End => f.caret = n,
            FieldKey::Delete => {
                f.delete();
            }
        }
        self.state_changed = true;
        true
    }

    /// Pasted text for the field that has the keyboard (one line: control
    /// characters are left out), what fits. False if no field has it.
    pub fn field_paste(&mut self, text: &str) -> bool {
        let Some(id) = self.focused_field() else { return false };
        let Some(e) = self.elems.get_mut(&id) else { return false };
        let max = e.snap.max_length as usize;
        let Some(f) = e.field.as_mut() else { return false };
        for c in text.chars().filter(|c| !c.is_control()) {
            if !f.insert(c, max) {
                break;
            }
        }
        self.state_changed = true;
        true
    }

    /// Set the text of the field whose `id` is `name` (the app's call); no
    /// event comes of it. False if there's no such field.
    pub fn set_field(&mut self, name: &str, text: &str) -> bool {
        let Some(e) = self.elems.values_mut().find(|e| e.kind == Kind::Field && matches!(e.scope.get("id"), Some(VValue::String(s)) if s == name)) else {
            return false;
        };
        let max = e.snap.max_length as usize;
        if let Some(f) = e.field.as_mut() {
            f.set(text, max);
        }
        self.state_changed = true;
        true
    }

    /// The fields whose text changed or that were submitted since the last
    /// call: (`id`, what, the text). Fields without an `id` have theirs
    /// dropped.
    pub fn take_field_events(&mut self) -> Vec<(String, FieldChange, FieldText)> {
        let mut out = Vec::new();
        for e in self.elems.values_mut() {
            let Some(f) = e.field.as_mut() else { continue };
            let (changed, submitted) = (core::mem::replace(&mut f.changed, false), core::mem::replace(&mut f.submitted, false));
            let Some(VValue::String(name)) = e.scope.get("id") else { continue };
            if changed {
                out.push((name.clone(), FieldChange::Changed, FieldText::copy_of(&f.text)));
            }
            if submitted {
                out.push((name.clone(), FieldChange::Submitted, FieldText::copy_of(&f.text)));
            }
        }
        out
    }

    /// Where the elements to leave out of a picture of the screen are: the
    /// shown ones marked `private`, and secure fields.
    pub fn private_rects(&self) -> Vec<IRect> {
        self.desktop_order
            .iter()
            .chain(self.overlay_order.iter())
            .filter_map(|id| self.elems.get(id))
            .filter(|e| e.snap.private || (e.kind == Kind::Field && e.snap.secure))
            .map(|e| e.rect)
            .filter(|r| !r.is_empty())
            .collect()
    }

    // ---------------- keyboard focus (accessibility) ----------------
    //
    // The shell's elements can be used without a mouse, as Windows' Start
    // and Settings can: while the shell has the keyboard (kb_engaged), Tab
    // and the arrows move a focus ring over the elements that take a click,
    // within one group (the Start menu, the Settings panel, the taskbar: an
    // element right under a root), and Enter or Space clicks.

    /// The group `id` is in: its ancestor (or itself) right under a root.
    fn group_of(&self, id: u32) -> Option<u32> {
        let mut node = id;
        if self.in_window {
            // A window's whole tree is one group: Tab goes through all of it.
            for _ in 0..65 {
                match self.elems.get(&node)?.parent {
                    None => return Some(node),
                    Some(p) => node = p,
                }
            }
            return None;
        }
        for _ in 0..65 {
            let parent = self.elems.get(&node)?.parent?;
            match self.elems.get(&parent)?.parent {
                None => return Some(node),
                Some(_) => node = parent,
            }
        }
        None
    }

    /// Is `id` on the screen, and does a click on it do something?
    pub fn can_click(&self, id: u32) -> bool {
        self.focusable(id) && self.elems.get(&id).is_some_and(|e| e.on_click.is_some())
    }

    /// Can the keyboard stop on `id`: shown, laid out, and it takes a click
    /// or is a field.
    fn focusable(&self, id: u32) -> bool {
        match self.elems.get(&id) {
            Some(e) => (e.on_click.is_some() || e.kind == Kind::Field) && !e.rect.is_empty() && e.live.visible && e.live.opacity > 0
                && self.overlay_order.contains(&id),
            None => false,
        }
    }

    /// The elements of `group` the keyboard stops on, in paint order (the
    /// order they were added in: reading order).
    fn stops(&self, group: u32) -> Vec<u32> {
        self.overlay_order.iter().copied()
            .filter(|id| self.focusable(*id) && self.group_of(*id) == Some(group))
            .collect()
    }

    /// The groups shown, bottom to top.
    fn groups_shown(&self) -> Vec<u32> {
        if self.in_window {
            return self.desktop_order.iter().copied().filter(|r| self.elems.get(r).is_some_and(|e| !e.rect.is_empty())).collect();
        }
        let mut out: Vec<u32> = Vec::new();
        for id in &self.overlay_order {
            if let Some(e) = self.elems.get(id) {
                if e.parent.map_or(false, |p| self.roots.contains(&p)) && !e.rect.is_empty() && !out.contains(id) {
                    out.push(*id);
                }
            }
        }
        out
    }

    /// A group that closes on a click outside it or Esc (the Start menu).
    fn is_popup(&self, g: u32) -> bool {
        self.elems.get(&g).map_or(false, |e| e.on_dismiss.is_some())
    }

    fn set_focus(&mut self, id: u32) {
        self.focus = Some(id);
        self.focus_group = self.group_of(id);
        if let Some(g) = self.focus_group {
            self.focus_index = self.stops(g).iter().position(|x| *x == id).unwrap_or(0);
        }
        self.reveal = true;
        self.state_changed = true;
    }

    /// After each layout: keep the focus on something that can have it. A
    /// popup that just opened (Start) takes it, then a group that just
    /// appeared (Settings, opened from Start); an element that went (a row
    /// deleted) leaves it near where it was in its group. With nowhere to
    /// be, the keyboard goes back to the windows.
    fn settle_focus(&mut self) {
        let shown = self.groups_shown();
        let fresh: Vec<u32> = shown.iter().copied().filter(|g| !self.shown_groups.contains(g)).collect();
        self.shown_groups = shown.clone();
        if !self.kb_engaged {
            self.want_pick = false;
            return;
        }
        let valid = self.focus.map_or(false, |f| self.focusable(f));
        let fresh_popup = fresh.iter().any(|g| self.is_popup(*g) && !self.stops(*g).is_empty());
        if valid && !self.want_pick && !fresh_popup {
            if let Some(f) = self.focus {
                // Kept current for when it goes.
                if let Some(g) = self.focus_group {
                    if let Some(i) = self.stops(g).iter().position(|x| *x == f) {
                        self.focus_index = i;
                    }
                }
            }
            return;
        }
        self.want_pick = false;
        let mut choice = None;
        let popups: Vec<u32> = shown.iter().rev().copied().filter(|g| self.is_popup(*g)).collect();
        for g in popups.iter().chain(fresh.iter().rev()) {
            if let Some(first) = self.stops(*g).first() {
                choice = Some(*first);
                break;
            }
        }
        if choice.is_none() && !valid {
            if let Some(g) = self.focus_group.filter(|g| shown.contains(g)) {
                let st = self.stops(g);
                if !st.is_empty() {
                    choice = Some(st[self.focus_index.min(st.len() - 1)]);
                }
            }
        }
        match choice {
            Some(c) => {
                if self.focus != Some(c) {
                    self.focus_picked = true;
                }
                self.set_focus(c);
            }
            None if valid => {}
            None => self.disengage(),
        }
    }

    /// The keyboard comes to the shell (the Start key, a panel opened from
    /// the keyboard): the focus goes to what opens, with its ring.
    pub fn engage(&mut self) {
        self.kb_engaged = true;
        self.want_pick = true;
        self.focus_visible = true;
        self.state_changed = true;
    }

    /// The keyboard goes back to the windows.
    pub fn disengage(&mut self) {
        if self.kb_engaged || self.focus.is_some() {
            self.state_changed = true;
        }
        self.kb_engaged = false;
        self.focus = None;
        self.want_pick = false;
        self.focus_picked = false;
    }

    /// The keyboard goes back to the window if a click brought it to an
    /// element, not if keys did (its ring shows: they go on from there).
    pub fn disengage_click(&mut self) {
        if self.kb_engaged && !self.focus_visible {
            self.disengage();
        }
    }

    /// Tab (or Shift+Tab, `forward` false) in an app window: the keyboard
    /// comes to its elements, on the first (last) one that takes a click,
    /// or moves on. False if none takes the keyboard.
    pub fn window_tab(&mut self, forward: bool) -> bool {
        if self.kb_engaged && self.focus.is_some_and(|f| self.focusable(f)) {
            return self.nav(if forward { Nav::Next } else { Nav::Prev });
        }
        let all: Vec<u32> = self.overlay_order.iter().copied().filter(|id| self.focusable(*id)).collect();
        let pick = if forward { all.first() } else { all.last() };
        let Some(&f) = pick else { return false };
        self.kb_engaged = true;
        self.focus_visible = true;
        self.focus_picked = false;
        self.want_pick = false;
        self.set_focus(f);
        true
    }

    /// Does the shell have the keyboard?
    pub fn engaged(&self) -> bool {
        self.kb_engaged
    }

    /// A key while the shell has the keyboard. True if it was taken.
    /// Which of `stops` is nearest straight above or below `id`: in the
    /// closest row, the closest across.
    fn beside(&self, id: u32, stops: &[u32], down: bool) -> Option<usize> {
        let r = self.elems.get(&id)?.rect;
        let mid = |r: &IRect| r.x + r.w / 2;
        stops.iter().enumerate()
            .filter_map(|(i, s)| self.elems.get(s).map(|e| (i, e.rect)))
            .filter(|(_, o)| if down { o.y >= r.bottom() } else { o.bottom() <= r.y })
            .min_by_key(|(_, o)| (if down { o.y - r.bottom() } else { r.y - o.bottom() }, (mid(o) - mid(&r)).abs()))
            .map(|(i, _)| i)
    }

    pub fn nav(&mut self, k: Nav) -> bool {
        if !self.kb_engaged {
            return false;
        }
        let Some(f) = self.focus.filter(|f| self.focusable(*f)) else {
            // Something is opening (the next layout puts the focus there).
            return self.want_pick;
        };
        let reveal_only = !self.focus_visible && self.focus_picked && k != Nav::Activate;
        self.focus_visible = true;
        self.focus_picked = false;
        self.state_changed = true;
        if k == Nav::Activate {
            // A field's Enter is its own (`field_char`); it has no click.
            if self.elems.get(&f).is_some_and(|e| e.kind != Kind::Field) {
                self.push_event(f, EventKind::Click);
            }
            return true;
        }
        if reveal_only {
            return true;
        }
        let Some(g) = self.group_of(f) else { return true };
        let stops = self.stops(g);
        let n = stops.len();
        if n == 0 {
            return true;
        }
        let at = stops.iter().position(|x| *x == f).unwrap_or(0);
        let to = match k {
            Nav::Next => (at + 1) % n,
            Nav::Prev => (at + n - 1) % n,
            Nav::First => 0,
            Nav::Last => n - 1,
            Nav::Up | Nav::Down => {
                let down = k == Nav::Down;
                self.beside(f, &stops, down).unwrap_or(if down { (at + 1) % n } else { (at + n - 1) % n })
            }
            Nav::Activate => at,
        };
        self.set_focus(stops[to]);
        true
    }

    fn paint_focus_ring(&self, c: &mut Canvas, cache: &mut Cache) {
        if !self.kb_engaged || !self.focus_visible {
            return;
        }
        let Some(e) = self.focus.and_then(|f| self.elems.get(&f)) else { return };
        let r = e.rect;
        if r.is_empty() {
            return;
        }
        let rad = e.live.corner();
        let prev = c.push_clip(e.clip);
        let outer = Shape { rect: IRect::new(r.x - 3, r.y - 3, r.w + 6, r.h + 6), radii: Radii::uniform(rad + 3), rotation: Angle::ZERO };
        c.stroke_shape(&outer, &Borders { top: 2, right: 2, bottom: 2, left: 2 }, &Paint::Solid(self.focus_ring.0), 255, cache);
        let inner = Shape { rect: IRect::new(r.x - 1, r.y - 1, r.w + 2, r.h + 2), radii: Radii::uniform(rad + 1), rotation: Angle::ZERO };
        c.stroke_shape(&inner, &Borders { top: 1, right: 1, bottom: 1, left: 1 }, &Paint::Solid(self.focus_ring.1), 255, cache);
        c.pop_clip(prev);
    }

    // ---------------- painting ----------------

    fn shadow_margin(e: &Elem) -> i32 {
        match &e.snap.shadow {
            Some(s) => s.blur as i32 + s.blur as i32 / 2 + s.spread.abs() + s.dx.abs().max(s.dy.abs()) + 2,
            None => 0,
        }
    }

    fn look_key(e: &Elem, l: &Live, w: i32, h: i32, fonts_ver: u64) -> u64 {
        let mut hsh = Fnv::new();
        hsh.u32(w as u32);
        hsh.u32(h as u32);
        hsh.u32(l.corner() as u32);
        for b in e.snap.border_thickness {
            hsh.u32(b as u32);
        }
        for p in e.snap.padding {
            hsh.u32(p as u32);
        }
        hsh.u32(match e.snap.text_align {
            Some(TextAlign::Left) => 1,
            Some(TextAlign::Center) => 2,
            Some(TextAlign::Right) => 3,
            None => 0,
        });
        hsh.u32(e.snap.tabular as u32 | (e.snap.wrap as u32) << 1);
        if let Some(s) = &e.snap.shadow {
            hsh.u32(s.dx as u32);
            hsh.u32(s.dy as u32);
            hsh.u32(s.blur as u32);
            hsh.u32(s.spread as u32);
            hsh.color(s.color);
        }
        match &l.background {
            Fill::None => hsh.u32(0),
            Fill::Solid(c) => {
                hsh.u32(1);
                hsh.color(*c);
            }
            Fill::Linear { angle, stops } => {
                hsh.u32(2);
                hsh.u32(*angle as u32);
                for s in stops {
                    hsh.u32(s.pos as u32);
                    hsh.color(s.color);
                }
            }
            Fill::Radial { cx, cy, stops } => {
                hsh.u32(3);
                hsh.u32(*cx as u32);
                hsh.u32(*cy as u32);
                for s in stops {
                    hsh.u32(s.pos as u32);
                    hsh.color(s.color);
                }
            }
        }
        hsh.color(l.color);
        hsh.color(l.border);
        hsh.u32(sc_font(l.font_size));
        hsh.u32(l.font_weight as u32);
        hsh.bytes(l.font_family.as_bytes());
        hsh.bytes(l.text.as_bytes());
        hsh.u32(l.wash as u32);
        if !l.icon.is_empty() || !l.picture.is_empty() {
            hsh.bytes(l.icon.as_bytes());
            hsh.color(l.icon_color.unwrap_or(l.color));
            hsh.u32(l.icon_stroke as u32);
            hsh.u32(e.snap.icon_size as u32);
            hsh.u32(e.snap.icon_gap as u32);
            hsh.bytes(l.picture.as_bytes());
            hsh.u32(Self::picture_of(e, l).is_some() as u32);
        }
        hsh.u32(fonts_ver as u32);
        hsh.0
    }

    /// Draw one element's body + text with its box at `at` (canvas coordinates).
    #[allow(clippy::too_many_arguments)]
    fn render(e: &Elem, l: &Live, at: IRect, c: &mut Canvas, cache: &mut Cache, fonts: Option<&FontLibrary>, glyphs: &mut GlyphCache) {
        let shape = Shape { rect: at, radii: Radii::uniform(l.corner()), rotation: Angle::ZERO };
        if let Some(s) = &e.snap.shadow {
            c.draw_shadow(&shape, s, 255, cache);
        }
        match &l.background {
            Fill::None => {}
            Fill::Solid(col) => c.fill_shape(&shape, &Paint::Solid(*col), 255, cache),
            Fill::Linear { angle, stops } => c.fill_shape(&shape, &Paint::Linear { angle: Angle::degrees(*angle), stops }, 255, cache),
            Fill::Radial { cx, cy, stops } => c.fill_shape(&shape, &Paint::Radial { cx: *cx, cy: *cy, stops }, 255, cache),
        }
        if l.wash > 0 {
            c.fill_shape(&shape, &Paint::Solid(Color32::rgba(255, 255, 255, l.wash)), 255, cache);
        }
        let bt = e.snap.border_thickness;
        if l.border.a > 0 && bt.iter().any(|b| *b > 0) {
            let b = Borders { top: bt[0] as u16, right: bt[1] as u16, bottom: bt[2] as u16, left: bt[3] as u16 };
            c.stroke_shape(&shape, &b, &Paint::Solid(l.border), 255, cache);
        }
        // The icon, and what is left of the width for the text. Without
        // text (or room for any) the icon is where the text would be.
        let p = e.snap.padding;
        let mut content = IRect::new(at.x + p[3], at.y + p[0], (at.w - p[1] - p[3]).max(0), (at.h - p[0] - p[2]).max(0));
        let align = e.snap.text_align.unwrap_or(if e.kind == Kind::Label { TextAlign::Left } else { TextAlign::Center });
        let text_w = if e.kind.has_text() { Self::text_size(e, l, fonts).0 } else { 0 };
        let (side, gap) = Self::icon_room(e, l, text_w);
        let mut text_fits = true;
        if side > 0 {
            text_fits = text_w > 0 && content.w >= side + gap + text_w.min(side);
            let all = if text_fits { (side + gap + text_w).min(content.w) } else { side };
            let x = match align {
                TextAlign::Left => content.x,
                TextAlign::Center => content.x + (content.w - all) / 2,
                TextAlign::Right => content.right() - all,
            };
            Self::draw_icon(e, l, IRect::new(x, content.y + (content.h - side) / 2, side, side), c);
            if text_fits {
                content = IRect::new(x + side + gap, content.y, all - side - gap, content.h);
            }
        }
        if e.kind.has_text() && !l.text.is_empty() && text_fits {
            if let Some(f) = fonts.and_then(|lib| lib.pick(&l.font_family, l.font_weight, false)) {
                let mut st = TextStyle::px(sc_font(l.font_size));
                if e.snap.tabular {
                    st = st.tabular();
                }
                let fb = fonts.map(|lib| lib.fallbacks()).unwrap_or_default();
                if e.snap.wrap && e.kind == Kind::Label {
                    let (lines, _, lh) = Self::wrapped(e, l, content.w.max(1), fonts);
                    let top = content.y + (content.h - lines.len() as i32 * lh).max(0) / 2;
                    let prev = c.push_clip(content);
                    for (i, line) in lines.iter().enumerate() {
                        let tw = (measure_with(f, &fb, line, &st) + 63) / 64;
                        let x = match e.snap.text_align {
                            Some(TextAlign::Center) => content.x + (content.w - tw) / 2,
                            Some(TextAlign::Right) => content.right() - tw,
                            _ => content.x,
                        };
                        let baseline = f.baseline_for_centre(top + i as i32 * lh + lh / 2, st.size_q6);
                        draw_text_with(c, glyphs, f, &fb, line, x, baseline, l.color, 255, &st);
                    }
                    c.pop_clip(prev);
                    return;
                }
                let shown = fit_with_ellipsis_with(f, &fb, &l.text, &st, content.w * 64);
                let tw = (measure_with(f, &fb, &shown, &st) + 63) / 64;
                let x = match align {
                    TextAlign::Left => content.x,
                    TextAlign::Center => content.x + (content.w - tw) / 2,
                    TextAlign::Right => content.right() - tw,
                };
                let baseline = f.baseline_for_centre(content.y + content.h / 2, st.size_q6);
                let prev = c.push_clip(content);
                draw_text_with(c, glyphs, f, &fb, &shown, x, baseline, l.color, 255, &st);
                c.pop_clip(prev);
            }
        }
    }

    fn picture_of<'a>(e: &'a Elem, l: &Live) -> Option<&'a CanvasImage> {
        e.picture.as_ref().filter(|p| !l.picture.is_empty() && p.0 == l.picture).and_then(|p| p.2.as_ref())
    }

    /// Its picture if that's here, else its icon, in the square `at`.
    fn draw_icon(e: &Elem, l: &Live, at: IRect, c: &mut Canvas) {
        if let Some(p) = Self::picture_of(e, l) {
            c.blit_premul(&p.px, p.w, p.h, at.x + (at.w - p.w) / 2, at.y + (at.h - p.h) / 2, 255);
            return;
        }
        let side = at.w.min(vecicon::MAX_PX);
        if let Ok(icon) = vecicon::Icon::parse(&l.icon) {
            if !icon.is_empty() {
                c.blit_mask(&icon.mask(side, l.icon_stroke), side, side, at.x, at.y, l.icon_color.unwrap_or(l.color), 255);
            }
        }
    }

    /// The pictures wanted and not here: each file, and how big.
    pub fn pictures_wanted(&self) -> Vec<(String, i32)> {
        let mut out: Vec<(String, i32)> = Vec::new();
        for e in self.elems.values() {
            let want = &e.live.picture;
            if want.is_empty() || !e.kind.has_icon() || e.rect.is_empty() {
                continue;
            }
            let have = e.picture.as_ref().is_some_and(|p| p.0 == *want && p.1 == e.snap.icon_size);
            if !have && !out.iter().any(|o| o.0 == *want && o.1 == e.snap.icon_size) {
                out.push((want.clone(), e.snap.icon_size));
            }
        }
        out
    }

    /// The picture for the file `path` at `px`; None: it has none, so the
    /// icon stays.
    pub fn set_picture(&mut self, path: &str, px: i32, img: Option<CanvasImage>) {
        for e in self.elems.values_mut() {
            if e.live.picture == path && e.snap.icon_size == px {
                e.picture = Some((String::from(path), px, img.clone()));
            }
        }
    }

    /// The rows at the screen's top and bottom its bars take (`reserve`).
    /// None: no bar says.
    pub fn reserved(&self) -> Option<(i32, i32)> {
        let mut out = None;
        for e in self.elems.values() {
            let Some(edge) = e.snap.reserve else { continue };
            let (top, bottom) = out.get_or_insert((0, 0));
            if e.rect.is_empty() {
                continue;
            }
            match edge {
                VAnchor::Top => *top = (*top).max(e.rect.bottom()),
                _ => *bottom = (*bottom).max(self.screen.1 - e.rect.y),
            }
        }
        // Windows keep at least half of the screen.
        out.map(|(t, b)| (t.clamp(0, self.screen.1 / 4), b.clamp(0, self.screen.1 / 4)))
    }

    fn paint_one(&mut self, id: u32, c: &mut Canvas, cache: &mut Cache, fonts: Option<&FontLibrary>, glyphs: &mut GlyphCache, fonts_ver: u64) {
        let Some(clip) = self.elems.get(&id).map(|e| e.clip) else { return };
        let prev = c.push_clip(clip);
        self.paint_clipped(id, c, cache, fonts, glyphs, fonts_ver);
        c.pop_clip(prev);
    }

    fn paint_clipped(&mut self, id: u32, c: &mut Canvas, cache: &mut Cache, fonts: Option<&FontLibrary>, glyphs: &mut GlyphCache, fonts_ver: u64) {
        let focused = self.focused_field() == Some(id);
        let e = match self.elems.get_mut(&id) {
            Some(e) => e,
            None => return,
        };
        let r = e.rect;
        if r.is_empty() {
            return;
        }
        // Outside the part of the screen being drawn (a field works out its
        // caret and scroll as it's drawn).
        if e.field.is_none() && Self::draw_bounds(e).intersect(&c.clip()).is_empty() {
            return;
        }
        let l = e.current().clone();
        let opacity = l.opacity;
        if opacity == 0 {
            return;
        }
        let m = Self::shadow_margin(e);
        let (lw, lh) = (r.w + 2 * m, r.h + 2 * m);
        let direct = (lw as i64) * (lh as i64) > MAX_CACHED_PIXELS && e.snap.rotation == 0 && opacity == 255;
        if direct {
            Self::render(e, &l, r, c, cache, fonts, glyphs);
            Self::paint_canvas(e, c, opacity);
            Self::paint_field(e, &l, focused, c, fonts, glyphs);
            return;
        }
        let key = Self::look_key(e, &l, r.w, r.h, fonts_ver);
        let rot = e.snap.rotation;
        // Take the layer out so the element can be read while the layer is written.
        let mut layer = core::mem::replace(&mut e.layer, CachedLayer::new());
        {
            let er: &Elem = &*e;
            let got = layer.get(lw, lh, key, |lc| {
                Self::render(er, &l, IRect::new(m, m, r.w, r.h), lc, cache, fonts, glyphs);
            });
            if let Some(lay) = got {
                if rot == 0 {
                    c.draw_layer(lay, r.x - m, r.y - m, opacity);
                } else {
                    c.draw_layer_xf(lay, r.x + r.w / 2, r.y + r.h / 2, Angle::degrees(rot), 1000, opacity, true);
                }
            }
        }
        e.layer = layer;
        Self::paint_canvas(e, c, opacity);
        Self::paint_field(e, &l, focused, c, fonts, glyphs);
    }

    /// A field's text (bullets for a secure one), or its placeholder (its
    /// `text`) while it's empty, and the caret while it has the keyboard.
    /// Drawn each frame, not kept in the element's layer: the layer holds
    /// what scripts can see, and the text changes with each key.
    fn paint_field(e: &mut Elem, l: &Live, focused: bool, c: &mut Canvas, fonts: Option<&FontLibrary>, glyphs: &mut GlyphCache) {
        let secure = e.snap.secure;
        let (p, r) = (e.snap.padding, e.rect);
        let content = IRect::new(r.x + p[3], r.y + p[0], (r.w - p[1] - p[3]).max(0), (r.h - p[0] - p[2]).max(0));
        let Some(f) = e.field.as_mut() else { return };
        let Some(font) = fonts.and_then(|lib| lib.pick(&l.font_family, l.font_weight, false)) else { return };
        let st = TextStyle::px(sc_font(l.font_size));
        let fb = fonts.map(|lib| lib.fallbacks()).unwrap_or_default();
        let shown = f.shown(secure);
        let width_of = |t: &str| (measure_with(font, &fb, t, &st) + 63) / 64;
        // A press: the caret goes to the gap between characters nearest it.
        if let Some(x) = f.click_x.take() {
            let at = x - content.x + f.scroll;
            let (mut best, mut best_d) = (0usize, i32::MAX);
            let mut prefix = String::new();
            for (i, ch) in core::iter::once(None).chain(shown.chars().map(Some)).enumerate() {
                if let Some(ch) = ch {
                    prefix.push(ch);
                }
                let d = (width_of(&prefix) - at).abs();
                if d < best_d {
                    (best, best_d) = (i, d);
                }
            }
            f.caret = best;
        }
        // Scrolled so the caret shows, and no further than the text's end.
        let caret_px = width_of(&shown.chars().take(f.caret).collect::<String>());
        let room = (content.w - 1).max(0);
        if caret_px - f.scroll > room {
            f.scroll = caret_px - room;
        }
        if caret_px < f.scroll {
            f.scroll = caret_px;
        }
        f.scroll = f.scroll.min((width_of(&shown) - room).max(0)).max(0);
        let baseline = font.baseline_for_centre(content.y + content.h / 2, st.size_q6);
        let prev = c.push_clip(content);
        if shown.is_empty() {
            if !l.text.is_empty() {
                draw_text_with(c, glyphs, font, &fb, &l.text, content.x, baseline, l.color, 128, &st);
            }
        } else {
            draw_text_with(c, glyphs, font, &fb, &shown, content.x - f.scroll, baseline, l.color, 255, &st);
        }
        if focused {
            let m = font.metrics(st.size_q6);
            let h = (m.ascent_q6 + m.descent_q6 + 63) / 64;
            let x = content.x + caret_px - f.scroll;
            c.fill_rect(IRect::new(x.min(content.right() - 1), content.y + (content.h - h) / 2, sc(1).max(1), h), l.color, 255);
        }
        c.pop_clip(prev);
    }

    /// A canvas's pixels over its body, cut to its box (not rotated).
    fn paint_canvas(e: &Elem, c: &mut Canvas, opacity: u8) {
        let Some(img) = e.canvas.as_ref() else { return };
        let prev = c.push_clip(e.rect);
        c.blit_premul(&img.px, img.w, img.h, e.rect.x, e.rect.y, opacity);
        c.pop_clip(prev);
    }

    /// An app window's whole tree (`for_window`), back to front, with the
    /// focus ring: the caller has clipped the canvas to the window.
    ///
    /// From the `from`th element on (0: all). With `views` (a built-in app's
    /// window), it stops after each canvas shown, whose content somebody
    /// else paints: the element to go on from, the canvas's `id` and its
    /// place. None once everything is painted.
    #[allow(clippy::too_many_arguments)]
    pub fn paint_window(&mut self, from: usize, views: bool, c: &mut Canvas, cache: &mut Cache, fonts: Option<&FontLibrary>, glyphs: &mut GlyphCache, fonts_ver: u64) -> Option<(usize, String, IRect)> {
        let order: Vec<u32> = self.desktop_order.iter().chain(self.overlay_order.iter()).copied().collect();
        for (i, id) in order.into_iter().enumerate().skip(from) {
            self.paint_one(id, c, cache, fonts, glyphs, fonts_ver);
            if !views {
                continue;
            }
            if let Some(e) = self.elems.get(&id).filter(|e| e.kind == Kind::Canvas && !e.rect.is_empty() && e.live.opacity > 0) {
                if let Some(VValue::String(name)) = e.scope.get("id") {
                    return Some((i + 1, name.clone(), e.rect));
                }
            }
        }
        self.paint_scroll_bars(c, cache);
        self.paint_focus_ring(c, cache);
        None
    }

    /// Root bodies: call before the wallpaper is drawn.
    pub fn paint_desktop(&mut self, c: &mut Canvas, cache: &mut Cache, fonts: Option<&FontLibrary>, glyphs: &mut GlyphCache, fonts_ver: u64) {
        let order = self.desktop_order.clone();
        for id in order {
            self.paint_one(id, c, cache, fonts, glyphs, fonts_ver);
        }
    }

    /// Everything under the roots: call after windows are drawn.
    pub fn paint_overlay(&mut self, c: &mut Canvas, cache: &mut Cache, fonts: Option<&FontLibrary>, glyphs: &mut GlyphCache, fonts_ver: u64) {
        let order = self.overlay_order.clone();
        for id in order {
            self.paint_one(id, c, cache, fonts, glyphs, fonts_ver);
        }
        self.paint_scroll_bars(c, cache);
        self.paint_focus_ring(c, cache);
    }

    /// Everywhere an element draws: its box, its shadow, and turned, the
    /// square that holds it at any angle.
    fn draw_bounds(e: &Elem) -> IRect {
        let m = Self::shadow_margin(e);
        let r = IRect::new(e.rect.x - m, e.rect.y - m, e.rect.w + 2 * m, e.rect.h + 2 * m);
        if e.snap.rotation == 0 {
            return r;
        }
        let side = r.w + r.h;
        IRect::new(r.x + (r.w - side) / 2, r.y + (r.h - side) / 2, side, side)
    }

    /// Where the elements look different from the last
    /// call: what has to be drawn again.
    pub fn take_damage(&mut self, fonts_ver: u64) -> Vec<IRect> {
        let mut now: Vec<(u32, IRect, u64)> = Vec::with_capacity(self.overlay_order.len() + 1);
        let mut out = Vec::new();
        // (Root bodies too: they show where the wallpaper doesn't cover them.)
        for id in self.desktop_order.iter().chain(&self.overlay_order) {
            let Some(e) = self.elems.get(id) else { continue };
            let l = e.current();
            if e.rect.is_empty() || l.opacity == 0 {
                continue;
            }
            let mut h = Fnv(Self::look_key(e, l, e.rect.w, e.rect.h, fonts_ver));
            h.u32(l.opacity as u32);
            h.u32(e.snap.rotation as u32);
            h.u32(e.rect.x as u32);
            h.u32(e.rect.y as u32);
            // Its scroll bar.
            if self.scrolls(e) {
                h.u32(e.scrolled.get() as u32);
                h.u32(e.scroll_max.get() as u32);
                h.u32(self.bar_held.is_some_and(|b| b.0 == e.id) as u32);
            }
            let r = Self::draw_bounds(e);
            // A field's text and a canvas's picture aren't compared: drawn
            // again each time.
            if e.field.is_some() || e.canvas.is_some() {
                out.push(r);
            }
            now.push((*id, r, h.0));
        }
        // The focus ring, as an element of its own (no id is 0).
        if let Some(e) = self.focus.filter(|_| self.kb_engaged && self.focus_visible).and_then(|f| self.elems.get(&f)) {
            let r = e.rect;
            now.push((0, IRect::new(r.x - 3, r.y - 3, r.w + 6, r.h + 6), e.live.corner() as u64));
        }
        let was: BTreeMap<u32, (IRect, u64)> = self.drawn.iter().map(|d| (d.0, (d.1, d.2))).collect();
        let is: BTreeSet<u32> = now.iter().map(|d| d.0).collect();
        for (id, r, look) in &now {
            match was.get(id) {
                Some((wr, wl)) if wr == r && wl == look => {}
                Some((wr, _)) => out.extend([*wr, *r]),
                None => out.push(*r),
            }
        }
        out.extend(self.drawn.iter().filter(|d| !is.contains(&d.0)).map(|d| d.1));
        // Another order among those that stayed: what is in front changed.
        let kept = self.drawn.iter().filter(|d| is.contains(&d.0)).map(|d| (d.0, d.1));
        let stayed = now.iter().filter(|d| was.contains_key(&d.0)).map(|d| (d.0, d.1));
        for (a, b) in kept.zip(stayed) {
            if a.0 != b.0 {
                out.extend([a.1, b.1]);
            }
        }
        self.drawn = now;
        out
    }
}

struct Fnv(u64);
impl Fnv {
    fn new() -> Fnv {
        Fnv(0xcbf29ce484222325)
    }
    fn bytes(&mut self, b: &[u8]) {
        for x in b {
            self.0 ^= *x as u64;
            self.0 = self.0.wrapping_mul(0x100000001b3);
        }
        self.u32(b.len() as u32);
    }
    fn u32(&mut self, v: u32) {
        for x in v.to_le_bytes() {
            self.0 ^= x as u64;
            self.0 = self.0.wrapping_mul(0x100000001b3);
        }
    }
    fn color(&mut self, c: Color32) {
        self.u32(u32::from_le_bytes([c.r, c.g, c.b, c.a]));
    }
}

// =====================================================================
// -----| read-only evaluation for live properties |-----
// =====================================================================

/// Functions that act on the OS. They are allowed in handlers and events, never
/// inside a live property (a property must not have side effects).
pub const ACTION_FUNCTIONS: &[&str] = &["launch", "focus_window", "toggle_window", "lock_session", "shutdown", "restart", "sleep", "destroy", "print"];

/// Host used while evaluating live properties: reads only.
pub struct ReadOnlyHost<'a> {
    pub scopes: &'a BTreeMap<u32, Scope>,
    pub now: DateTime,
    /// time() was called.
    pub called_time: bool,
    /// Another element's property was read (`ref[...]`).
    pub read_element: bool,
}

impl<'a> Host for ReadOnlyHost<'a> {
    fn set_system(&mut self, name: &str, _value: &VValue) -> Result<(), String> {
        Err(format!("'set {}' is not allowed inside a live property", name))
    }

    fn call(&mut self, name: &str, args: &[CallArg]) -> Option<Result<VValue, String>> {
        if name == "time" {
            self.called_time = true;
            return Some(time_call(args, &self.now));
        }
        if ACTION_FUNCTIONS.contains(&name) {
            return Some(Err(format!("'{}' cannot be called from a live property (call it from a handler)", name)));
        }
        None
    }

    fn element_prop(&mut self, id: u32, key: &str) -> Result<VValue, String> {
        self.read_element = true;
        let sc = self.scopes.get(&id).ok_or_else(|| format!("element #{} does not exist (destroyed?)", id))?;
        sc.get(key).cloned().ok_or_else(|| format!("element #{} has no property '{}'", id, key))
    }

    fn is_element_kind(&self, kind: &str) -> bool {
        KINDS.contains(&kind)
    }
}

/// `time()` / `time("%H:%M")`.
pub fn time_call(args: &[CallArg], now: &DateTime) -> Result<VValue, String> {
    match args.len() {
        0 => Ok(VValue::String(format_time("%H:%M", now))),
        1 => match &args[0].value {
            VValue::String(f) => Ok(VValue::String(format_time(f, now))),
            other => Err(format!("time(format): format must be a string, got {}", other.type_name())),
        },
        _ => Err(String::from("time() takes at most 1 argument")),
    }
}

/// The interpreter as an `Evaluator` for `Shell::refresh`.
pub struct Eval<'a> {
    pub interp: &'a mut Interp,
    pub scopes: BTreeMap<u32, Scope>,
    pub now: DateTime,
    /// Since `begin_reads`: time() called, another element's property read.
    called_time: bool,
    read_element: bool,
}

impl<'a> Eval<'a> {
    pub fn new(interp: &'a mut Interp, scopes: BTreeMap<u32, Scope>, now: DateTime) -> Self {
        Eval { interp, scopes, now, called_time: false, read_element: false }
    }
}

impl<'a> Evaluator for Eval<'a> {
    fn eval(&mut self, expr: &Expr, scope: &BTreeMap<String, VValue>) -> Result<VValue, String> {
        let mut host = ReadOnlyHost { scopes: &self.scopes, now: self.now, called_time: false, read_element: false };
        let r = self.interp.eval_in(expr, scope, &mut host);
        self.called_time |= host.called_time;
        self.read_element |= host.read_element;
        r
    }
    fn generation(&self) -> u64 {
        self.interp.generation
    }
    fn writes_since(&self, since: u64) -> Option<Vec<String>> {
        self.interp.writes_since(since).map(|w| w.into_iter().map(String::from).collect())
    }
    fn begin_reads(&mut self) {
        self.called_time = false;
        self.read_element = false;
        self.interp.begin_reads();
    }
    fn end_reads(&mut self) -> Option<Reads> {
        let globals = self.interp.end_reads();
        // Other elements' properties aren't variables: re-evaluated on any
        // change, as before.
        if self.read_element {
            return None;
        }
        Some(Reads { globals, time: self.called_time })
    }
}

// =====================================================================
// -----| time() formatting |-----
// =====================================================================

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct DateTime {
    pub year: u16,
    pub month: u8,
    pub day: u8,
    pub hour: u8,
    pub minute: u8,
    pub second: u8,
}

/// strftime subset: %H %M %S %I %p %d %m %y %Y %%. Unknown codes are kept literally.
const DAYS: [&str; 7] = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"];
const MONTHS: [&str; 12] = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];

/// 0 is Sunday (Sakamoto's method).
fn weekday(t: &DateTime) -> usize {
    const SHIFT: [u32; 12] = [0, 3, 2, 5, 0, 3, 5, 1, 4, 6, 2, 4];
    let m = t.month.clamp(1, 12);
    let y = t.year as u32 + 400 - (m < 3) as u32;
    ((y + y / 4 - y / 100 + y / 400 + SHIFT[m as usize - 1] + t.day as u32) % 7) as usize
}

pub fn format_time(fmt: &str, t: &DateTime) -> String {
    let mut out = String::new();
    let mut it = fmt.chars();
    while let Some(ch) = it.next() {
        if ch != '%' {
            out.push(ch);
            continue;
        }
        match it.next() {
            Some('H') => out.push_str(&format!("{:02}", t.hour)),
            Some('M') => out.push_str(&format!("{:02}", t.minute)),
            Some('S') => out.push_str(&format!("{:02}", t.second)),
            Some('I') => out.push_str(&format!("{:02}", if t.hour % 12 == 0 { 12 } else { t.hour % 12 })),
            Some('p') => out.push_str(if t.hour < 12 { "AM" } else { "PM" }),
            Some('d') => out.push_str(&format!("{:02}", t.day)),
            Some('m') => out.push_str(&format!("{:02}", t.month)),
            // "Wed" and "Dec".
            Some('a') => out.push_str(DAYS[weekday(t)]),
            Some('b') => out.push_str(MONTHS[(t.month.clamp(1, 12) - 1) as usize]),
            Some('y') => out.push_str(&format!("{:02}", t.year % 100)),
            Some('Y') => out.push_str(&format!("{}", t.year)),
            Some('%') => out.push('%'),
            Some(o) => {
                out.push('%');
                out.push(o);
            }
            None => out.push('%'),
        }
    }
    out
}

#[allow(dead_code)]
fn _unused(_: &dyn ToString) {}
