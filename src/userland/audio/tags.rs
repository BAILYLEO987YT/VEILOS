//! What a file says of itself: title, artist, album and cover picture, from
//! ID3 (v1, v2.2 to v2.4), Vorbis comments and FLAC pictures. Anything
//! damaged is left out.

use alloc::string::String;
use alloc::vec::Vec;

use super::{Input, Result};

#[derive(Default)]
pub struct Tags {
    pub title: String,
    pub artist: String,
    pub album: String,
    /// The cover, as it is in the file: a JPEG or a PNG.
    pub cover: Vec<u8>,
    /// It is marked as the front cover.
    front: bool,
}

/// The most of an ID3 tag that is read, and the largest picture taken.
pub const TAG_MAX: usize = 8 << 20;
/// The longest text kept, in characters.
const TEXT_MAX: usize = 256;

/// Set `field` unless it already has something: on one line, trimmed.
pub fn set(field: &mut String, text: String) {
    if field.is_empty() {
        let text: String = text.chars().map(|c| if c.is_control() { ' ' } else { c }).take(TEXT_MAX).collect();
        *field = String::from(text.trim());
    }
}

/// Text up to a 0: UTF-8 if it can be, Latin-1 otherwise.
pub fn latin1_or_utf8(b: &[u8]) -> String {
    let b = &b[..b.iter().position(|&c| c == 0).unwrap_or(b.len())];
    match core::str::from_utf8(b) {
        Ok(s) => String::from(s),
        Err(_) => b.iter().map(|&c| c as char).collect(),
    }
}

fn picture(tags: &mut Tags, kind: u32, data: &[u8]) {
    let known = data.starts_with(&[0xFF, 0xD8]) || data.starts_with(b"\x89PNG");
    // The front cover (3), or else the first there is.
    if known && data.len() <= TAG_MAX && (tags.cover.is_empty() || (kind == 3 && !tags.front)) {
        tags.cover = data.to_vec();
        tags.front = kind == 3;
    }
}

// -----| ID3 |-----

/// 28 bits in 4 bytes.
fn syncsafe(b: &[u8]) -> usize {
    b.iter().take(4).fold(0, |v, &b| v << 7 | (b & 0x7F) as usize)
}

/// Where what follows the ID3v2 tags at `at` starts.
pub fn skip_id3v2(input: &mut Input, mut at: u64) -> Result<u64> {
    // (A file can have more than one.)
    for _ in 0..16 {
        let Some(h) = input.array::<10>(at)? else { break };
        if &h[..3] != b"ID3" || h[3] == 0xFF {
            break;
        }
        at += 10 + syncsafe(&h[6..]) as u64 + if h[5] & 0x10 != 0 { 10 } else { 0 };
    }
    Ok(at)
}

pub fn read_id3(input: &mut Input, tags: &mut Tags) -> Result<()> {
    read_id3v2_at(input, 0, tags)?;
    // v1: the last 128 bytes.
    let at = input.len().saturating_sub(128);
    if let Some(b) = input.array::<128>(at)? {
        if &b[..3] == b"TAG" {
            set(&mut tags.title, latin1_or_utf8(&b[3..33]));
            set(&mut tags.artist, latin1_or_utf8(&b[33..63]));
            set(&mut tags.album, latin1_or_utf8(&b[63..93]));
        }
    }
    Ok(())
}

/// The ID3v2 tag at `at`, if there is one.
pub fn read_id3v2_at(input: &mut Input, at: u64, tags: &mut Tags) -> Result<()> {
    let Some(h) = input.array::<10>(at)? else { return Ok(()) };
    let version = h[3];
    if &h[..3] != b"ID3" || !(2..=4).contains(&version) {
        return Ok(());
    }
    let body = input.bytes(at + 10, syncsafe(&h[6..]).min(TAG_MAX))?;
    if h[5] & 0x80 != 0 && version < 4 {
        let plain = resync(body);
        frames(&plain, version, h[5], tags);
    } else {
        frames(body, version, h[5], tags);
    }
    Ok(())
}

/// Undo "unsynchronisation": FF 00 was FF.
fn resync(b: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(b.len());
    let mut after = false;
    for &c in b {
        if !(after && c == 0) {
            out.push(c);
        }
        after = c == 0xFF;
    }
    out
}

fn frames(mut b: &[u8], version: u8, flags: u8, tags: &mut Tags) {
    // v2.3 and v2.4: an extended header first.
    if version > 2 && flags & 0x40 != 0 && b.len() >= 4 {
        let size = if version == 4 { syncsafe(b) } else { be(&b[..4]).saturating_add(4) };
        b = b.get(size..).unwrap_or(&[]);
    }
    let head = if version == 2 { 6 } else { 10 };
    while b.len() > head && b[0] != 0 {
        let (id, size) = match version {
            2 => (&b[..3], be(&b[3..6])),
            3 => (&b[..4], be(&b[4..8])),
            _ => (&b[..4], syncsafe(&b[4..8])),
        };
        let flags = if version == 2 { 0 } else { b[9] };
        let Some(data) = b.get(head..head.saturating_add(size)) else { break };
        let plain;
        let mut data = data;
        if version == 4 {
            // Its real length may come first.
            if flags & 1 != 0 {
                data = data.get(4..).unwrap_or(&[]);
            }
            if flags & 2 != 0 {
                plain = resync(data);
                data = &plain;
            }
        }
        // Compressed or encrypted: not read.
        let packed = flags & if version == 4 { 0x0C } else { 0xC0 } != 0;
        if !packed {
            match id {
                b"TIT2" | b"TT2" => set(&mut tags.title, text(data)),
                b"TPE1" | b"TP1" => set(&mut tags.artist, text(data)),
                b"TALB" | b"TAL" => set(&mut tags.album, text(data)),
                b"APIC" | b"PIC" => apic(data, version, tags),
                _ => {}
            }
        }
        b = &b[head + size..];
    }
}

fn be(b: &[u8]) -> usize {
    b.iter().fold(0usize, |v, &b| v << 8 | b as usize)
}

/// A text frame: how it's coded, then the text (the first, if there are
/// more).
fn text(b: &[u8]) -> String {
    let Some((&coding, b)) = b.split_first() else { return String::new() };
    match coding {
        1 | 2 => {
            let little = b.starts_with(&[0xFF, 0xFE]);
            let b = if little || b.starts_with(&[0xFE, 0xFF]) { &b[2..] } else { b };
            let units = b.chunks_exact(2)
                .map(|c| if little { u16::from_le_bytes([c[0], c[1]]) } else { u16::from_be_bytes([c[0], c[1]]) })
                .take_while(|&u| u != 0)
                .take(2 * TEXT_MAX);
            char::decode_utf16(units).map(|c| c.unwrap_or('\u{FFFD}')).collect()
        }
        _ => latin1_or_utf8(b),
    }
}

fn apic(b: &[u8], version: u8, tags: &mut Tags) {
    let zero = |b: &[u8]| b.iter().position(|&c| c == 0);
    let Some((&coding, rest)) = b.split_first() else { return };
    // The type of image: three letters, or a MIME type and a 0.
    let after = if version == 2 { Some(3) } else { zero(rest).map(|z| z + 1) };
    let Some((&kind, rest)) = after.and_then(|a| rest.get(a..)).and_then(|r| r.split_first()) else { return };
    // Its description, and one or two 0s.
    let skip = if coding == 1 || coding == 2 {
        rest.chunks_exact(2).position(|c| c == [0, 0]).map(|i| 2 * i + 2)
    } else {
        zero(rest).map(|z| z + 1)
    };
    if let Some(data) = skip.and_then(|s| rest.get(s..)) {
        picture(tags, kind as u32, data);
    }
}

// -----| Vorbis comments, and FLAC's picture block |-----

/// A 32-bit length and that many bytes.
fn counted<'a>(b: &mut &'a [u8], big: bool) -> Option<&'a [u8]> {
    let n: [u8; 4] = b.get(..4)?.try_into().ok()?;
    let n = if big { u32::from_be_bytes(n) } else { u32::from_le_bytes(n) } as usize;
    let data = b.get(4..n.checked_add(4)?)?;
    *b = &b[4 + n..];
    Some(data)
}

/// "NAME=text", counted, after the name of what wrote them.
pub fn vorbis_comment(mut b: &[u8], tags: &mut Tags) {
    if counted(&mut b, false).is_none() || b.len() < 4 {
        return;
    }
    b = &b[4..]; // how many: they are read until they end
    while let Some(c) = counted(&mut b, false) {
        let Some(eq) = c.iter().position(|&c| c == b'=') else { continue };
        let (name, value) = (&c[..eq], &c[eq + 1..]);
        if name.eq_ignore_ascii_case(b"TITLE") {
            set(&mut tags.title, latin1_or_utf8(value));
        } else if name.eq_ignore_ascii_case(b"ARTIST") {
            set(&mut tags.artist, latin1_or_utf8(value));
        } else if name.eq_ignore_ascii_case(b"ALBUM") {
            set(&mut tags.album, latin1_or_utf8(value));
        } else if name.eq_ignore_ascii_case(b"METADATA_BLOCK_PICTURE") {
            flac_picture(&base64(value), tags);
        }
    }
}

pub fn flac_picture(mut b: &[u8], tags: &mut Tags) {
    let kind = b.get(..4).map_or(0, |k| be(k) as u32);
    b = b.get(4..).unwrap_or(&[]);
    // The MIME type, a description; width, height, depth, colours.
    if counted(&mut b, true).is_none() || counted(&mut b, true).is_none() {
        return;
    }
    b = b.get(16..).unwrap_or(&[]);
    if let Some(data) = counted(&mut b, true) {
        picture(tags, kind, data);
    }
}

fn base64(b: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(b.len() / 4 * 3);
    let (mut v, mut n) = (0u32, 0);
    for &c in b {
        let d = match c {
            b'A'..=b'Z' => c - b'A',
            b'a'..=b'z' => c - b'a' + 26,
            b'0'..=b'9' => c - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            _ => break,
        };
        v = (v & 0xFF_FFFF) << 6 | d as u32;
        n += 6;
        if n >= 8 {
            n -= 8;
            out.push((v >> n) as u8);
        }
    }
    out
}
