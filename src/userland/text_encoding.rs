//! Text files in the encodings Windows writes them in: UTF-8 (with or
//! without the byte order mark Notepad used to add), UTF-16 (what Windows
//! calls "Unicode"; little-endian, or big-endian), and Windows-1252
//! (Notepad's "ANSI" on Western systems, a superset of Latin-1).
//!
//! `decode` works out which a file is and gives its text; `encode` writes
//! text back the same way, so opening and saving a file doesn't change its
//! encoding (the Text Editor keeps it; the terminal's CAT and HEAD read
//! with it). UTF-16 is written with its byte order mark, as Notepad
//! writes it, even if it was read without one: without it, which order
//! the bytes are in is only a guess when the file is read again.

use alloc::string::String;
use alloc::vec::Vec;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Encoding {
    Utf8,
    Utf8Bom,
    Utf16Le,
    Utf16Be,
    /// Windows-1252 ("ANSI").
    Ansi,
}

impl Encoding {
    pub fn name(self) -> &'static str {
        match self {
            Encoding::Utf8 => "UTF-8",
            Encoding::Utf8Bom => "UTF-8 with BOM",
            Encoding::Utf16Le => "UTF-16 LE",
            Encoding::Utf16Be => "UTF-16 BE",
            Encoding::Ansi => "ANSI",
        }
    }

    /// The next one, to switch a file's encoding (the Text Editor's label).
    pub fn next(self) -> Encoding {
        match self {
            Encoding::Utf8 => Encoding::Utf8Bom,
            Encoding::Utf8Bom => Encoding::Utf16Le,
            Encoding::Utf16Le => Encoding::Utf16Be,
            Encoding::Utf16Be => Encoding::Ansi,
            Encoding::Ansi => Encoding::Utf8,
        }
    }
}

/// Windows-1252's 0x80..=0x9F. The five bytes it leaves undefined (81, 8D,
/// 8F, 90, 9D) are the control characters of the same number, as Windows
/// itself maps them, so every byte reads as something and writes back as
/// itself.
const CP1252_HIGH: [char; 32] = [
    '\u{20AC}', '\u{0081}', '\u{201A}', '\u{0192}', '\u{201E}', '\u{2026}', '\u{2020}', '\u{2021}',
    '\u{02C6}', '\u{2030}', '\u{0160}', '\u{2039}', '\u{0152}', '\u{008D}', '\u{017D}', '\u{008F}',
    '\u{0090}', '\u{2018}', '\u{2019}', '\u{201C}', '\u{201D}', '\u{2022}', '\u{2013}', '\u{2014}',
    '\u{02DC}', '\u{2122}', '\u{0161}', '\u{203A}', '\u{0153}', '\u{009D}', '\u{017E}', '\u{0178}',
];

fn cp1252_char(b: u8) -> char {
    match b {
        0x80..=0x9F => CP1252_HIGH[(b - 0x80) as usize],
        _ => b as char,
    }
}

fn cp1252_byte(c: char) -> Option<u8> {
    let u = c as u32;
    if u < 0x80 || (0xA0..=0xFF).contains(&u) {
        return Some(u as u8);
    }
    CP1252_HIGH.iter().position(|&h| h == c).map(|i| 0x80 + i as u8)
}

/// A control byte no text file has (NUL and the like; tab, line breaks,
/// form feed, DOS's end-of-file mark and Esc are fine).
fn is_binary_byte(b: u8) -> bool {
    b < 0x20 && !matches!(b, b'\t' | b'\n' | b'\r' | 0x0C | 0x1A | 0x1B)
}

fn is_binary_char(c: char) -> bool {
    (c as u32) < 0x20 && is_binary_byte(c as u8)
}

/// UTF-16 code units, decoded; None at a surrogate without its pair (but
/// `cut`: a first half at the very end lost its pair to the cut).
fn utf16(units: impl Iterator<Item = u16>, cut: bool) -> Option<String> {
    let mut units: Vec<u16> = units.collect();
    if cut && units.last().is_some_and(|u| (0xD800..0xDC00).contains(u)) {
        units.pop();
    }
    char::decode_utf16(units.iter().copied()).collect::<Result<String, _>>().ok()
}

/// UTF-16 with no byte order mark? Text in it has a zero byte in most
/// characters of Latin script, all at the same side of each pair (the high
/// byte: the second for little-endian), and hardly any at the other.
fn utf16_without_bom(bytes: &[u8]) -> Option<Encoding> {
    let pairs = bytes.len() / 2;
    if pairs < 2 {
        return None;
    }
    let zero_even = bytes.iter().step_by(2).filter(|&&b| b == 0).count();
    let zero_odd = bytes.iter().skip(1).step_by(2).filter(|&&b| b == 0).count();
    let (many, few, enc) = if zero_odd >= zero_even {
        (zero_odd, zero_even, Encoding::Utf16Le)
    } else {
        (zero_even, zero_odd, Encoding::Utf16Be)
    };
    (many * 3 >= pairs && few * 10 <= pairs).then_some(enc)
}

/// The text of `bytes` and how it was written; None for what isn't text
/// in any of these (a NUL or another control character in it). `cut`: the
/// bytes are only the start of the file, so a character may be cut off at
/// their end.
pub fn decode_part(bytes: &[u8], cut: bool) -> Option<(String, Encoding)> {
    // A byte order mark says.
    if let Some(rest) = bytes.strip_prefix(&[0xEF, 0xBB, 0xBF]) {
        return utf8(rest, cut).map(|s| (s, Encoding::Utf8Bom));
    }
    if let Some(enc) = match bytes {
        [0xFF, 0xFE, ..] => Some(Encoding::Utf16Le),
        [0xFE, 0xFF, ..] => Some(Encoding::Utf16Be),
        _ => None,
    } {
        return from_utf16(&bytes[2..], enc, cut).map(|s| (s, enc));
    }
    // NUL bytes: UTF-16 (whose ASCII is valid UTF-8 too, so asked first),
    // or not text.
    if bytes.contains(&0) {
        let enc = utf16_without_bom(bytes)?;
        let s = from_utf16(bytes, enc, cut)?;
        return (!s.chars().any(is_binary_char)).then_some((s, enc));
    }
    if let Some(s) = utf8(bytes, cut) {
        return (!s.chars().any(is_binary_char)).then_some((s, Encoding::Utf8));
    }
    // Not UTF-8: one byte a character, as Notepad's ANSI.
    if bytes.iter().any(|&b| is_binary_byte(b)) {
        return None;
    }
    Some((bytes.iter().map(|&b| cp1252_char(b)).collect(), Encoding::Ansi))
}

/// A whole file's text and encoding.
pub fn decode(bytes: &[u8]) -> Option<(String, Encoding)> {
    decode_part(bytes, false)
}

fn utf8(bytes: &[u8], cut: bool) -> Option<String> {
    match core::str::from_utf8(bytes) {
        Ok(s) => Some(String::from(s)),
        // Only a character cut off at the end.
        Err(e) if cut && e.error_len().is_none() => {
            Some(String::from(core::str::from_utf8(&bytes[..e.valid_up_to()]).ok()?))
        }
        Err(_) => None,
    }
}

fn from_utf16(bytes: &[u8], enc: Encoding, cut: bool) -> Option<String> {
    if bytes.len() % 2 != 0 && !cut {
        return None;
    }
    let big = enc == Encoding::Utf16Be;
    utf16(
        bytes.chunks_exact(2).map(|p| if big { u16::from_be_bytes([p[0], p[1]]) } else { u16::from_le_bytes([p[0], p[1]]) }),
        cut,
    )
}

/// `text` written in `enc`; Err with the first character ANSI has no byte
/// for.
pub fn encode(text: &str, enc: Encoding) -> Result<Vec<u8>, char> {
    let mut out = Vec::with_capacity(text.len() + 3);
    match enc {
        Encoding::Utf8 => out.extend_from_slice(text.as_bytes()),
        Encoding::Utf8Bom => {
            out.extend_from_slice(&[0xEF, 0xBB, 0xBF]);
            out.extend_from_slice(text.as_bytes());
        }
        Encoding::Utf16Le | Encoding::Utf16Be => {
            let big = enc == Encoding::Utf16Be;
            out.extend_from_slice(if big { &[0xFE, 0xFF] } else { &[0xFF, 0xFE] });
            for u in text.encode_utf16() {
                out.extend_from_slice(&if big { u.to_be_bytes() } else { u.to_le_bytes() });
            }
        }
        Encoding::Ansi => {
            for c in text.chars() {
                out.push(cp1252_byte(c).ok_or(c)?);
            }
        }
    }
    Ok(out)
}
