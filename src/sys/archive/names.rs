//! Entry names: as text, and as paths safe to make files at.

use alloc::string::String;
use alloc::vec::Vec;

/// Code page 437 from 0x80 on: what a zip's names are in when it doesn't
/// say they're UTF-8.
const CP437: &str = "ÇüéâäàåçêëèïîìÄÅÉæÆôöòûùÿÖÜ¢£¥₧ƒáíóúñÑªº¿⌐¬½¼¡«»░▒▓│┤╡╢╖╕╣║╗╝╜╛┐└┴┬├─┼╞╟╚╔╩╦╠═╬╧╨╤╥╙╘╒╓╫╪┘┌█▄▌▐▀αßΓπΣσµτΦΘΩδ∞φε∩≡±≥≤⌠⌡÷≈°∙·√ⁿ²■\u{A0}";

/// The longest name of a file or folder, in UTF-16 units (FAT and NTFS),
/// the longest path, and the most folders deep.
const MAX_PART: usize = 255;
const MAX_PATH: usize = 1024;
const MAX_DEPTH: usize = 64;

fn cp437(raw: &[u8]) -> String {
    raw.iter().map(|&b| if b < 0x80 { b as char } else { CP437.chars().nth(b as usize - 0x80).unwrap_or('_') }).collect()
}

/// An entry's name as text. `utf8`: the archive says it's UTF-8;
/// `unicode`: the name in UTF-8 beside it (Info-ZIP's extra field); `unix`:
/// it was made on a Unix or a Mac.
///
/// A name that is said to be UTF-8 and isn't is read as code page 437, so
/// that different names stay different. One that isn't said to be, from a
/// Unix or a Mac, and is, is taken as UTF-8: macOS's Archive Utility and
/// others write it without saying so, and nothing on those systems writes
/// code page 437.
pub fn decode(raw: &[u8], utf8: bool, unicode: Option<&str>, unix: bool) -> String {
    if let Some(u) = unicode {
        return String::from(u);
    }
    match core::str::from_utf8(raw) {
        Ok(s) if utf8 || unix || raw.is_ascii() => String::from(s),
        _ => cp437(raw),
    }
}

/// Why no file can be made with an entry's name.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Fault {
    /// It leads out of the folder extracted to: "..", an absolute path, a
    /// drive letter.
    Escapes,
    /// Longer, or more folders deep, than a path can be.
    TooLong,
}

/// An entry's name as a path inside the folder it's extracted to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SafePath {
    /// The folders, then the name. None at all for "." (the folder itself).
    pub parts: Vec<String>,
    /// Something in it can't be in a name here (a ":" say) and is "_".
    pub changed: bool,
}

/// `name`'s path, or why it has none. "\" separates too: some Windows
/// programs write it, and no name here can hold one.
pub fn safe_path(name: &str) -> Result<SafePath, Fault> {
    let b = name.as_bytes();
    if matches!(b.first(), Some(b'/' | b'\\')) || (b.len() >= 2 && b[0].is_ascii_alphabetic() && b[1] == b':') {
        return Err(Fault::Escapes);
    }
    let mut out = SafePath { parts: Vec::new(), changed: false };
    let mut total = 0;
    for part in name.split(['/', '\\']) {
        if part.is_empty() || part == "." {
            continue;
        }
        // "..", and what a system that drops spaces and dots at a name's
        // end would take for it: ".. ", "...".
        if part.chars().all(|c| c == '.' || c == ' ') {
            return Err(Fault::Escapes);
        }
        let mut clean: String = part
            .chars()
            .map(|c| if c.is_control() || matches!(c, ':' | '*' | '?' | '"' | '<' | '>' | '|') { '_' } else { c })
            .collect();
        // Names here don't end with a dot or a space.
        if clean.ends_with(['.', ' ']) {
            clean.pop();
            clean.push('_');
        }
        out.changed |= clean != part;
        total += clean.len() + 1;
        if clean.encode_utf16().count() > MAX_PART || total > MAX_PATH || out.parts.len() == MAX_DEPTH {
            return Err(Fault::TooLong);
        }
        out.parts.push(clean);
    }
    Ok(out)
}
