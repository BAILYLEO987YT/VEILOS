// =====================================================================
// -----| Text for the kernel's own screens (ACCOUNTS_DESIGN.md, section 10) |-----
// =====================================================================
//
// One draw / measure pair for the login and lock screens, the panel,
// notifications and the kernel's apps, in the TrueType fonts from /FONTS
// (gfx::render2d_kernel), instead of the 8x8 bitmap placeholder.
//
//   Face::Ui    the theme's font (THEME[font_family], THEME[font_size]):
//               proportional, so layouts measure text instead of counting
//               8 or 9 pixels a character.
//   Face::Mono  a monospaced face (Cascadia Mono when present) sized so one
//               character is exactly MONO_CELL_W pixels wide: the terminal
//               and the text editor are character grids.
//
// Text is placed so its capitals are centred where the 8-pixel bitmap glyphs
// were (on `y + 4`), so the existing layouts keep their vertical alignment.
//
// The bitmap font stays the fallback: before the fonts are loaded, when
// /FONTS has none, when the font library is busy, and for early boot and
// the panic screen (which call ui::draw_string_atomic directly).

use alloc::string::String;
use core::sync::atomic::{AtomicU32, Ordering};
use spin::Mutex;

use crate::gfx::font::{self, Font, TextStyle};
use crate::gfx::graphics::Color;
use crate::gfx::render2d_kernel::{with_text, FONTS};

/// Which face.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Face {
    Ui,
    Mono,
}

/// The width of a character cell on the grids (terminal, text editor), in
/// pixels: the bitmap font's pitch, kept so the grids' arithmetic holds
/// whichever font draws them.
pub const MONO_CELL_W: i32 = 9;

/// Width of a bitmap character (the fallback), in pixels.
const BITMAP_PITCH: i32 = 9;

/// The UI font: family ("default": the first face loaded) and size in px.
static UI_FAMILY: Mutex<String> = Mutex::new(String::new());
static UI_SIZE_PX: AtomicU32 = AtomicU32::new(13);

/// The theme's font (vsh/vscript.rs, `set THEME`). Sizes outside 9..=20 px
/// are clamped: the kernel's layouts are built around a small text size.
pub fn set_ui_font(family: &str, size_px: u32) {
    *UI_FAMILY.lock() = if family.eq_ignore_ascii_case("default") { String::new() } else { String::from(family) };
    UI_SIZE_PX.store(size_px.clamp(9, 20), Ordering::Relaxed);
}

fn ui_font<'a>(lib: &'a crate::gfx::font::FontLibrary) -> Option<&'a Font> {
    let fam = UI_FAMILY.lock().clone();
    if !fam.is_empty() {
        if let Some(f) = lib.pick(&fam, 400, false) {
            return Some(f);
        }
    }
    default_face(lib)
}

/// What "default" is: the first upright regular face that isn't monospaced,
/// else any.
pub fn default_face(lib: &crate::gfx::font::FontLibrary) -> Option<&Font> {
    lib.faces().iter().find(|f| !is_mono(f) && !f.italic && f.weight <= 500)
        .or_else(|| lib.faces().first())
}

fn is_mono(f: &Font) -> bool {
    let fam = f.family.to_ascii_lowercase();
    if fam.contains("mono") || fam.contains("code") || fam.contains("courier") {
        return true;
    }
    // Same advance for a narrow and a wide letter.
    f.advance(f.glyph_index('i')) == f.advance(f.glyph_index('M')) && f.advance(f.glyph_index('M')) > 0
}

fn mono_font(lib: &crate::gfx::font::FontLibrary) -> Option<&Font> {
    lib.faces().iter().find(|f| is_mono(f) && !f.italic && f.weight <= 500)
        .or_else(|| lib.faces().iter().find(|f| is_mono(f)))
}

/// The face and style for `face`, or None (use the bitmap font).
fn pick<'a>(lib: &'a crate::gfx::font::FontLibrary, face: Face) -> Option<(&'a Font, TextStyle)> {
    match face {
        Face::Ui => ui_font(lib).map(|f| (f, TextStyle::px(UI_SIZE_PX.load(Ordering::Relaxed)))),
        Face::Mono => mono_font(lib).and_then(|f| {
            // The size whose advance is exactly one cell.
            let adv = f.advance(f.glyph_index('M')) as u32;
            if adv == 0 {
                return None;
            }
            let size_q6 = (MONO_CELL_W as u32 * 64 * f.units_per_em as u32) / adv;
            // One cell a character, whichever face draws it (a fallback
            // face's wider glyph mustn't push the grid out of line).
            Some((f, TextStyle::q6(size_q6).cells(MONO_CELL_W * 64)))
        }),
    }
}

/// Draw `s` at (x, y), y being where the top of an 8-pixel bitmap line
/// would be. Returns its width in pixels.
pub fn draw(face: Face, s: &str, x: i32, y: i32, color: Color) -> i32 {
    if s.is_empty() {
        return 0;
    }
    let drawn = with_text(|canvas, glyphs, lib| {
        let (f, style) = pick(lib, face)?;
        let baseline = f.baseline_for_centre(y + 4, style.size_q6);
        let c = crate::gfx::render2d::Color32::rgb(color.r, color.g, color.b);
        let fb = lib.fallbacks();
        let adv = font::draw_text_with(canvas, glyphs, f, &fb, s, x, baseline, c, 255, &style);
        Some((adv + 63) / 64)
    }).flatten();
    match drawn {
        Some(w) => w,
        None => {
            if x >= 0 && y >= 0 {
                crate::gui::ui::draw_string_atomic(s, x as usize, y as usize, color);
            }
            s.chars().count() as i32 * BITMAP_PITCH
        }
    }
}

/// Draw `s` as a grid of cells `cell_w` pixels wide, its capitals centred on
/// `centre_y`: Face::Mono at any size, in the monospaced family `family` if
/// there is one of that name.
pub fn draw_cells(s: &str, x: i32, centre_y: i32, cell_w: i32, family: &str, color: Color) {
    if s.is_empty() || cell_w <= 0 {
        return;
    }
    let drawn = with_text(|canvas, glyphs, lib| {
        let named = if family.is_empty() { None } else { lib.pick(family, 400, false).filter(|f| is_mono(f)) };
        let f = named.or_else(|| mono_font(lib))?;
        let adv = f.advance(f.glyph_index('M')) as u32;
        if adv == 0 {
            return None;
        }
        let style = TextStyle::q6(cell_w as u32 * 64 * f.units_per_em as u32 / adv).cells(cell_w * 64);
        let baseline = f.baseline_for_centre(centre_y, style.size_q6);
        let c = crate::gfx::render2d::Color32::rgb(color.r, color.g, color.b);
        font::draw_text_with(canvas, glyphs, f, &lib.fallbacks(), s, x, baseline, c, 255, &style);
        Some(())
    }).flatten();
    if drawn.is_none() && x >= 0 && centre_y >= 4 {
        // No fonts: the bitmap one, a character a cell.
        for (i, ch) in s.chars().enumerate() {
            let mut b = [0u8; 4];
            crate::gui::ui::draw_string_atomic(ch.encode_utf8(&mut b), (x + i as i32 * cell_w) as usize, (centre_y - 4) as usize, color);
        }
    }
}

/// How many grid cells `s` takes (a wide character two: font::cell_width).
pub fn cols(s: &str) -> usize {
    s.chars().map(font::cell_width).sum()
}

/// The character index in `s` at grid column `col` (the one that column
/// falls in; the length past the end).
pub fn char_at_col(s: &str, col: usize) -> usize {
    let mut c = 0;
    for (i, ch) in s.chars().enumerate() {
        let w = font::cell_width(ch);
        if col < c + w.max(1) && w > 0 {
            return i;
        }
        c += w;
    }
    s.chars().count()
}

/// The grid column character `i` of `s` starts at.
pub fn col_of_char(s: &str, i: usize) -> usize {
    s.chars().take(i).map(font::cell_width).sum()
}

/// The width `draw` would give `s`, in pixels.
pub fn measure(face: Face, s: &str) -> i32 {
    if face == Face::Mono {
        return cols(s) as i32 * MONO_CELL_W;
    }
    let measured = FONTS.try_lock().and_then(|lib| {
        let (f, style) = pick(&lib, face)?;
        Some((font::measure_with(f, &lib.fallbacks(), s, &style) + 63) / 64)
    });
    measured.unwrap_or(s.chars().count() as i32 * BITMAP_PITCH)
}

/// `s` shortened with an ellipsis to fit in `max_w` pixels.
pub fn fit(face: Face, s: &str, max_w: i32) -> String {
    if measure(face, s) <= max_w {
        return String::from(s);
    }
    let fitted = FONTS.try_lock().and_then(|lib| {
        let (f, style) = pick(&lib, face)?;
        Some(font::fit_with_ellipsis_with(f, &lib.fallbacks(), s, &style, max_w * 64))
    });
    fitted.unwrap_or_else(|| {
        let n = (max_w / BITMAP_PITCH).max(0) as usize;
        s.chars().take(n).collect()
    })
}

/// Draw `s` centred on `centre_x`.
pub fn draw_centred(face: Face, s: &str, centre_x: i32, y: i32, color: Color) {
    let w = measure(face, s);
    draw(face, s, centre_x - w / 2, y, color);
}

/// Draw `s` in the UI font at `size_px` (headings, the lock screen's clock),
/// its capitals centred on `centre_y`. Returns its width in pixels.
pub fn draw_px(s: &str, x: i32, centre_y: i32, size_px: u32, color: Color) -> i32 {
    if s.is_empty() {
        return 0;
    }
    let drawn = with_text(|canvas, glyphs, lib| {
        let f = ui_font(lib)?;
        let style = TextStyle::px(size_px);
        let baseline = f.baseline_for_centre(centre_y, style.size_q6);
        let c = crate::gfx::render2d::Color32::rgb(color.r, color.g, color.b);
        Some((font::draw_text_with(canvas, glyphs, f, &lib.fallbacks(), s, x, baseline, c, 255, &style) + 63) / 64)
    }).flatten();
    match drawn {
        Some(w) => w,
        None => draw(Face::Ui, s, x, centre_y - 4, color),
    }
}

/// The UI font's size, in pixels.
pub fn ui_px() -> u32 {
    UI_SIZE_PX.load(Ordering::Relaxed)
}

/// `s` shortened with an ellipsis to fit in `max_w` pixels at `size_px`.
pub fn fit_px(s: &str, size_px: u32, max_w: i32) -> String {
    if measure_px(s, size_px) <= max_w {
        return String::from(s);
    }
    FONTS.try_lock().and_then(|lib| {
        let f = ui_font(&lib)?;
        Some(font::fit_with_ellipsis_with(f, &lib.fallbacks(), s, &TextStyle::px(size_px), max_w * 64))
    }).unwrap_or_else(|| fit(Face::Ui, s, max_w))
}

/// The width `draw_px` gives `s`.
pub fn measure_px(s: &str, size_px: u32) -> i32 {
    FONTS.try_lock().and_then(|lib| {
        let f = ui_font(&lib)?;
        Some((font::measure_with(f, &lib.fallbacks(), s, &TextStyle::px(size_px)) + 63) / 64)
    }).unwrap_or(s.chars().count() as i32 * BITMAP_PITCH)
}

/// Whether words in `c` can be read on `back`: their lightness is far enough
/// apart.
pub fn reads(c: Color, back: Color) -> bool {
    let luma = |c: Color| (c.r as i32 * 299 + c.g as i32 * 587 + c.b as i32 * 114) / 1000;
    (luma(c) - luma(back)).abs() >= 90
}
