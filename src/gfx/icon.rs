//! The icons in .ico files and in programs (.exe, .dll: RT_GROUP_ICON and
//! RT_ICON resources), as pixels; and what a program calls itself.
//!
//! Only the parts of a program that lead to one icon are read, so a browser
//! of hundreds of megabytes costs a few small reads. The file is anybody's:
//! nothing in it is trusted, and what's read is bounded. No kernel state
//! here: it is tested and fuzzed on the host (tools/hosttests).

use alloc::string::String;
use alloc::vec::Vec;

use crate::exec::image::ImageFile;

/// One picture of an icon.
#[derive(Debug, PartialEq)]
pub enum Icon {
    /// A PNG file's bytes: large ones are kept so.
    Png(Vec<u8>),
    /// Width, height, RGBA rows from the top.
    Pixels(i32, i32, Vec<u8>),
}

/// The largest picture read: 256 x 256 at 4 bytes a pixel, its mask, and room.
const MAX_BYTES: usize = 512 << 10;
const MAX_SIDE: i32 = 512;
/// Entries read of any one directory in the resources.
const MAX_ENTRIES: usize = 4096;

fn u16_at(b: &[u8], at: usize) -> Option<u16> {
    Some(u16::from_le_bytes(b.get(at..at.checked_add(2)?)?.try_into().ok()?))
}

fn u32_at(b: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_le_bytes(b.get(at..at.checked_add(4)?)?.try_into().ok()?))
}

/// The best entry of an icon directory for a square of `want` pixels: the
/// smallest at least that big, else the biggest; of two alike the one with
/// more colours. Entries are `size` bytes; the answer is its place.
fn best(dir: &[u8], size: usize, want: u32) -> Option<usize> {
    let n = u16_at(dir, 4)? as usize;
    (0..n)
        .map(|i| 6 + i * size)
        .take_while(|&at| at + size <= dir.len())
        .min_by_key(|&at| {
            let side = if dir[at] == 0 { 256 } else { dir[at] as u32 };
            let bits = u16_at(dir, at + 6).unwrap_or(0) as u32;
            let far = if side >= want { side - want } else { 1000 + want - side };
            (far, u32::MAX - bits)
        })
}

/// A .ico file's picture for a square of `want` pixels.
pub fn from_ico(file: &[u8], want: u32) -> Option<Icon> {
    if u32_at(file, 0)? != 0x0001_0000 { return None; }
    let at = best(file, 16, want)?;
    let (size, from) = (u32_at(file, at + 8)? as usize, u32_at(file, at + 12)? as usize);
    picture(file.get(from..from.checked_add(size)?)?)
}

struct Resources<'a, F: ImageFile> {
    file: &'a F,
    /// The sections: address, size in the file, place in the file.
    sections: Vec<(u32, u32, u32)>,
    /// Where the resources are.
    root: u32,
}

impl<F: ImageFile> Resources<'_, F> {
    /// `n` bytes at `rva`, all of them in one section.
    fn read(&self, rva: u32, n: usize) -> Option<Vec<u8>> {
        let &(va, size, raw) = self.sections.iter().find(|s| rva >= s.0 && rva - s.0 < s.1)?;
        let from = rva - va;
        if n > (size - from) as usize { return None; }
        let mut b = alloc::vec![0u8; n];
        (self.file.read_at(raw as u64 + from as u64, &mut b)? == n).then_some(b)
    }

    /// A directory's entries: (name or number, where it leads).
    fn entries(&self, at: u32) -> Option<Vec<(u32, u32)>> {
        let base = self.root.checked_add(at)?;
        let head = self.read(base, 16)?;
        let n = (u16_at(&head, 12)? as usize + u16_at(&head, 14)? as usize).min(MAX_ENTRIES);
        let b = self.read(base.checked_add(16)?, n * 8)?;
        Some(b.chunks_exact(8).filter_map(|e| Some((u32_at(e, 0)?, u32_at(e, 4)?))).collect())
    }

    /// The directory an entry leads to (they are 3 deep, and no deeper
    /// however the file has them).
    fn below(&self, entry: u32) -> Option<Vec<(u32, u32)>> {
        if entry >> 31 == 0 { return None; }
        self.entries(entry & 0x7FFF_FFFF)
    }

    /// A resource's bytes in its first language, from its entry.
    fn data(&self, entry: u32) -> Option<Vec<u8>> {
        let &(_, leaf) = self.below(entry)?.first()?;
        if leaf >> 31 != 0 { return None; }
        let d = self.read(self.root.checked_add(leaf)?, 16)?;
        let size = u32_at(&d, 4)? as usize;
        if size > MAX_BYTES { return None; }
        self.read(u32_at(&d, 0)?, size)
    }
}

/// The resources of a program.
fn resources<F: ImageFile>(file: &F) -> Option<Resources<'_, F>> {
    // The headers: the sections' are in the first page or two.
    let mut head = alloc::vec![0u8; 8192];
    let n = file.read_at(0, &mut head)?;
    let head = head.get(..n)?;
    if head.get(..2)? != b"MZ" { return None; }
    let pe = u32_at(head, 0x3C)? as usize;
    if head.get(pe..pe.checked_add(4)?)? != b"PE\0\0" { return None; }
    let count = u16_at(head, pe + 6)? as usize;
    let optional = pe + 24;
    // Where the table of directories is: a 64-bit program's header is longer.
    let dirs = optional + match u16_at(head, optional)? { 0x20B => 112, 0x10B => 96, _ => return None };
    if u32_at(head, dirs - 4)? < 3 { return None; }
    let root = u32_at(head, dirs + 2 * 8)?;
    if root == 0 { return None; }
    let first = optional + u16_at(head, pe + 20)? as usize;
    let sections = (0..count)
        .map_while(|i| {
            let s = first + i * 40;
            Some((u32_at(head, s + 12)?, u32_at(head, s + 16)?, u32_at(head, s + 20)?))
        })
        .collect();
    Some(Resources { file, sections, root })
}

/// What a program says it is, for people (the FileDescription in its version:
/// "Brave Browser"): one line of at most 60 characters.
pub fn description(file: &impl ImageFile) -> Option<String> {
    const RT_VERSION: u32 = 16;
    let r = resources(file)?;
    let kind = r.entries(0)?.into_iter().find(|e| e.0 == RT_VERSION)?;
    let version = r.data(r.below(kind.1)?.first()?.1)?;
    let units: Vec<u16> = version.chunks_exact(2).map(|b| u16::from_le_bytes([b[0], b[1]])).collect();
    // The name, a zero, zeros up to a multiple of 4 bytes, the text, a zero.
    let name: Vec<u16> = "FileDescription\0".encode_utf16().collect();
    let at = units.windows(name.len()).position(|w| w == name)? + name.len();
    let text = units.get(at.next_multiple_of(2)..)?.split(|&u| u == 0).next()?;
    let text: String = char::decode_utf16(text.iter().copied()).filter_map(|c| c.ok()).filter(|c| shown(*c)).take(60).collect();
    let text = text.trim();
    (!text.is_empty()).then(|| String::from(text))
}

/// Not a character that changes how others look (a program could seem another).
fn shown(c: char) -> bool {
    !c.is_control() && !matches!(c, '\u{200B}'..='\u{200F}' | '\u{2028}'..='\u{202E}' | '\u{2060}'..='\u{206F}' | '\u{FEFF}')
}

/// A program's icon for a square of `want` pixels. `index`: which, from 0;
/// or if it's negative, the one whose number it is without the minus.
pub fn from_program(file: &impl ImageFile, index: i32, want: u32) -> Option<Icon> {
    let r = resources(file)?;
    const RT_ICON: u32 = 3;
    const RT_GROUP_ICON: u32 = 14;
    let kinds = r.entries(0)?;
    let of = |kind: u32| r.below(kinds.iter().find(|e| e.0 == kind)?.1);
    let groups = of(RT_GROUP_ICON)?;
    let group = match usize::try_from(index) {
        Ok(i) => groups.get(i),
        Err(_) => groups.iter().find(|e| e.0 == index.unsigned_abs()),
    }?;
    let dir = r.data(group.1)?;
    let id = u16_at(&dir, best(&dir, 14, want)? + 12)? as u32;
    let icon = of(RT_ICON)?.into_iter().find(|e| e.0 == id)?;
    picture(&r.data(icon.1)?)
}

/// An icon's picture: a PNG, or a bitmap (BITMAPINFOHEADER, its colours, the
/// rows from the bottom, then a mask of a bit a pixel).
fn picture(b: &[u8]) -> Option<Icon> {
    if b.starts_with(b"\x89PNG") { return Some(Icon::Png(b.to_vec())); }
    let head = u32_at(b, 0)? as usize;
    // Twice its height, for the mask.
    let (w, h) = (u32_at(b, 4)? as i32, u32_at(b, 8)? as i32 / 2);
    let bits = u16_at(b, 14)? as usize;
    if head < 40 || !(1..=MAX_SIDE).contains(&w) || !(1..=MAX_SIDE).contains(&h) || u32_at(b, 16)? != 0 { return None; }
    let (w, h) = (w as usize, h as usize);
    let colours = match bits {
        1 | 4 | 8 => match u32_at(b, 32)? as usize { 0 => 1 << bits, n => n.min(1 << bits) },
        24 | 32 => 0,
        _ => return None,
    };
    let palette = b.get(head..head.checked_add(colours * 4)?)?;
    let stride = (w * bits).div_ceil(32) * 4;
    let rows = b.get(head + colours * 4..)?;
    let mask_stride = w.div_ceil(32) * 4;
    let mask = rows.get(stride * h..)?;
    let mut out = alloc::vec![0u8; w * h * 4];
    let mut solid = false;
    for y in 0..h {
        let row = &rows[(h - 1 - y) * stride..][..stride];
        for x in 0..w {
            let px: [u8; 4] = match bits {
                32 => row[x * 4..x * 4 + 4].try_into().ok()?,
                24 => [row[x * 3], row[x * 3 + 1], row[x * 3 + 2], 255],
                _ => {
                    // Several to a byte, the leftmost in its high bits.
                    let shift = 8 - bits - x * bits % 8;
                    let i = (row[x * bits / 8] >> shift) as usize & ((1 << bits) - 1);
                    let c = palette.get(i * 4..i * 4 + 3).unwrap_or(&[0; 3]);
                    [c[0], c[1], c[2], 255]
                }
            };
            solid |= px[3] != 0;
            out[(y * w + x) * 4..][..4].copy_from_slice(&[px[2], px[1], px[0], px[3]]);
        }
    }
    // Clear where the mask is set. With 32 bits the pixels say how clear they
    // are, unless none says anything: those are older than that.
    if bits != 32 || !solid {
        for (i, px) in out.chunks_exact_mut(4).enumerate() {
            let (x, y) = (i % w, i / w);
            let set = mask.get((h - 1 - y) * mask_stride + x / 8).is_some_and(|m| m >> (7 - x % 8) & 1 != 0);
            px[3] = if set { 0 } else { 255 };
        }
    }
    Some(Icon::Pixels(w as i32, h as i32, out))
}
