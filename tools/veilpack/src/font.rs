//! sdk/lib/mono.font: the letters `va_text` (C) and `veil::draw` (Rust) put
//! into a canvas, which the kernel draws no text in. Cascadia Mono
//! (storage/FONTS, SIL Open Font License), drawn once at the size where its
//! letters are exactly CELL_W pixels apart.
//!
//! The file: "VFNT", then a byte each for the cell's width and height, then
//! for the characters 32 to 126 and 160 to 255, CELL_W * CELL_H bytes of
//! coverage (0 to 255), rows top to bottom.

use crate::gfx::font::{draw_text, Font, GlyphCache, TextStyle};
use crate::gfx::render2d::{Canvas, Color32};
use crate::Result;

pub const CELL_W: usize = 9;
pub const CELL_H: usize = 19;

pub fn make() -> Result<Vec<u8>> {
    let font = Font::parse(include_bytes!("../../../storage/FONTS/CascadiaMono.ttf").to_vec()).map_err(|e| e.describe().to_string())?;
    // The advance is 1200 of 2048 units: 15.36 px (983 / 64) gives 9 px a letter.
    let style = TextStyle { size_q6: 983, ..TextStyle::px(15) };
    let mut glyphs = GlyphCache::new();
    let mut out = b"VFNT".to_vec();
    out.extend([CELL_W as u8, CELL_H as u8]);
    for code in (32u32..127).chain(160..256) {
        let mut px = vec![0u32; CELL_W * CELL_H];
        let text = char::from_u32(code).unwrap_or(' ').to_string();
        if let Some(mut c) = Canvas::new_opaque(&mut px, CELL_W as i32, CELL_H as i32) {
            draw_text(&mut c, &mut glyphs, &font, &text, 0, 15, Color32::WHITE, 255, &style);
        }
        out.extend(px.iter().map(|p| *p as u8));
    }
    Ok(out)
}

/// `veilpack font [-o FILE]`.
pub fn command(args: &[String]) -> Result<()> {
    match args {
        [o, path] if o == "-o" => std::fs::write(path, make()?).map_err(|e| format!("{path}: {e}")),
        _ => Err("usage: veilpack font -o mono.font".into()),
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_sdks_font_is_this_one() {
        assert_eq!(super::make().unwrap(), include_bytes!("../../../sdk/lib/mono.font"));
    }
}
