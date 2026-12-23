//! What a file is, by its name, and its icon: the File Manager's list and
//! icon views, and the desktop. Icons are drawn from rectangles on a 16 x 16
//! grid, scaled by a whole number (16 px in a list, 48 on the desktop, 64 in
//! the File Manager's icon view), so they stay crisp at every size.

use alloc::string::String;
use crate::gfx::graphics::Color;
use crate::gui::gui_toolkit::{ColorPalette, Rect, Renderer};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind {
    Folder,
    /// ".." in a File Manager: the folder above.
    Up,
    Text,
    Image,
    Program,
    /// DLLs and drivers.
    Library,
    Script,
    Archive,
    Audio,
    Video,
    /// A disk or volume image.
    Disk,
    Pdf,
    Other,
}

/// The extension, upper-cased, if the name has one ("" if not).
fn ext(name: &str) -> String {
    match name.rfind('.') {
        Some(i) if i > 0 && i + 1 < name.len() => name[i + 1..].to_ascii_uppercase(),
        _ => String::new(),
    }
}

pub fn kind_of(name: &str, is_dir: bool) -> Kind {
    if name == ".." { return Kind::Up; }
    if is_dir { return Kind::Folder; }
    match ext(name).as_str() {
        "TXT" | "MD" | "LOG" | "INI" | "CFG" | "CONF" | "JSON" | "XML" | "CSV" | "TOML" | "YAML" | "YML"
        | "RS" | "C" | "H" | "CPP" | "HPP" | "PY" | "JS" | "TS" | "HTML" | "HTM" | "CSS" | "INF" | "NFO" => Kind::Text,
        "PNG" | "JPG" | "JPEG" | "GIF" | "BMP" | "TGA" | "ICO" => Kind::Image,
        "EXE" | "COM" => Kind::Program,
        "DLL" | "SYS" | "DRV" | "OCX" | "CPL" => Kind::Library,
        "VSH" | "BAT" | "CMD" | "SH" | "PS1" => Kind::Script,
        "ZIP" | "7Z" | "RAR" | "TAR" | "GZ" | "XZ" | "BZ2" | "CAB" | "MSI" => Kind::Archive,
        "WAV" | "MP3" | "OGG" | "OGA" | "FLAC" | "MID" | "MIDI" => Kind::Audio,
        "VMV" | "MP4" | "AVI" | "MKV" | "WEBM" | "MOV" => Kind::Video,
        // Not "BIN": that's any binary data, not only disk images.
        "IMG" | "ISO" | "VHD" | "VHDX" | "VOL" => Kind::Disk,
        "PDF" => Kind::Pdf,
        _ => Kind::Other,
    }
}

/// The Type column's words, as Explorer has them: "Folder", "Text
/// document", "PNG image", "Application", "EXT file".
pub fn type_label(name: &str, is_dir: bool) -> String {
    if is_dir { return String::from("Folder"); }
    let e = ext(name);
    let fixed = match e.as_str() {
        "TXT" => "Text document",
        "MD" => "Markdown document",
        "LOG" => "Log file",
        "INI" | "CFG" | "CONF" | "INF" => "Settings file",
        "EXE" | "COM" => "Application",
        "DLL" | "OCX" | "CPL" => "Application extension",
        "SYS" | "DRV" => "System file",
        "VSH" => "VSH script",
        "BAT" | "CMD" => "Batch file",
        "JPG" | "JPEG" => "JPEG image",
        "VMV" => "VMV video",
        "PDF" => "PDF document",
        "" => return String::from("File"),
        _ => "",
    };
    if !fixed.is_empty() { return String::from(fixed); }
    match kind_of(name, false) {
        Kind::Image => alloc::format!("{} image", e),
        Kind::Archive => alloc::format!("{} archive", e),
        Kind::Audio => alloc::format!("{} audio", e),
        Kind::Video => alloc::format!("{} video", e),
        Kind::Disk => alloc::format!("{} disk image", e),
        _ => alloc::format!("{} file", e),
    }
}

const PAGE: Color = Color { r: 236, g: 238, b: 244 };
const PAGE_EDGE: Color = Color { r: 140, g: 146, b: 166 };
const FOLD: Color = Color { r: 196, g: 202, b: 218 };
const LINE: Color = Color { r: 150, g: 156, b: 176 };
const FOLDER_BACK: Color = Color { r: 214, g: 160, b: 60 };
const FOLDER_FRONT: Color = Color { r: 244, g: 196, b: 92 };

/// Draw `kind`'s icon in the square at (x, y), `size` pixels (a multiple
/// of 16 draws exactly; others are rounded down).
pub fn draw(r: &Renderer, kind: Kind, x: i32, y: i32, size: i32, p: ColorPalette) {
    let u = (size / 16).max(1);
    // Centred if `size` isn't a multiple of 16.
    let (x, y) = (x + (size - u * 16) / 2, y + (size - u * 16) / 2);
    let fill = |gx: i32, gy: i32, gw: i32, gh: i32, c: Color| {
        r.fill_rect(Rect::new(x + gx * u, y + gy * u, (gw * u) as u32, (gh * u) as u32), c);
    };
    // A page with a folded corner: most files start from it.
    let page = || {
        fill(3, 1, 10, 14, PAGE_EDGE);
        fill(4, 2, 8, 12, PAGE);
        fill(10, 1, 3, 3, PAGE_EDGE);
        fill(10, 2, 2, 2, FOLD);
    };
    match kind {
        Kind::Folder | Kind::Up => {
            fill(1, 3, 6, 2, FOLDER_BACK);
            fill(1, 4, 14, 10, FOLDER_BACK);
            fill(1, 6, 14, 8, FOLDER_FRONT);
            if kind == Kind::Up {
                // An arrow pointing up.
                let a = Color { r: 90, g: 60, b: 10 };
                fill(7, 7, 2, 6, a);
                fill(6, 8, 4, 1, a);
                fill(5, 9, 6, 1, a);
            }
        }
        Kind::Text => {
            page();
            for (i, w) in [6, 6, 6, 4].iter().enumerate() {
                fill(5, 5 + i as i32 * 2, *w, 1, LINE);
            }
        }
        Kind::Image => {
            page();
            fill(5, 5, 6, 6, Color { r: 120, g: 180, b: 236 });
            fill(9, 6, 1, 1, Color { r: 250, g: 214, b: 80 });
            fill(5, 9, 3, 2, Color { r: 70, g: 150, b: 80 });
            fill(7, 8, 4, 3, Color { r: 50, g: 120, b: 64 });
        }
        Kind::Program => {
            fill(1, 2, 14, 12, PAGE_EDGE);
            fill(2, 5, 12, 8, PAGE);
            fill(2, 3, 12, 2, p.accent);
            fill(11, 3, 2, 1, PAGE);
            fill(4, 7, 4, 1, LINE);
            fill(4, 9, 6, 1, LINE);
        }
        Kind::Library => {
            page();
            let g = Color { r: 110, g: 116, b: 136 };
            fill(6, 6, 4, 4, g);
            fill(7, 5, 2, 6, g);
            fill(5, 7, 6, 2, g);
            fill(7, 7, 2, 2, PAGE);
        }
        Kind::Script => {
            page();
            let c = Color { r: 46, g: 150, b: 90 };
            fill(5, 6, 1, 1, c);
            fill(6, 7, 1, 1, c);
            fill(5, 8, 1, 1, c);
            fill(8, 8, 3, 1, c);
            fill(5, 11, 6, 1, LINE);
        }
        Kind::Archive => {
            page();
            let c = Color { r: 120, g: 96, b: 60 };
            for i in 0..5 {
                fill(if i % 2 == 0 { 7 } else { 8 }, 2 + i * 2, 1, 1, c);
            }
            fill(7, 11, 2, 2, c);
        }
        Kind::Audio => {
            page();
            let c = Color { r: 150, g: 80, b: 170 };
            fill(8, 5, 1, 6, c);
            fill(9, 5, 2, 1, c);
            fill(6, 10, 3, 2, c);
        }
        Kind::Video => {
            page();
            let c = Color { r: 200, g: 70, b: 70 };
            fill(6, 6, 1, 5, c);
            fill(7, 7, 1, 3, c);
            fill(8, 8, 1, 1, c);
            fill(5, 12, 6, 1, LINE);
        }
        Kind::Disk => {
            fill(2, 4, 12, 9, PAGE_EDGE);
            fill(3, 5, 10, 7, Color { r: 200, g: 204, b: 214 });
            fill(4, 6, 8, 2, Color { r: 170, g: 176, b: 190 });
            fill(10, 10, 2, 1, p.success);
        }
        Kind::Pdf => {
            // Lines of text, and a red band across the foot.
            page();
            fill(5, 5, 5, 1, LINE);
            fill(5, 7, 6, 1, LINE);
            fill(2, 9, 12, 4, Color { r: 206, g: 54, b: 50 });
            fill(4, 10, 2, 2, PAGE);
            fill(7, 10, 2, 2, PAGE);
            fill(10, 10, 2, 2, PAGE);
        }
        Kind::Other => page(),
    }
}
