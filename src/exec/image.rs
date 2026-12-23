// =============================================================================
// VEILOS: reading PE images
// =============================================================================
//
// What the loader reads from an image beyond its headers (executable.rs):
// a page's contents and base relocations from the file (nt/demand.rs brings
// pages in with these), and the import and export tables in the mapped image
// (modules.rs). Everything here is the program file's say, so none of it is
// trusted. No page tables and no kernel state: tools/hosttests compiles this
// file on the host and fuzzes it.

use alloc::collections::BTreeMap;
use alloc::string::String;
use alloc::vec::Vec;

use crate::exec::executable::ImportedDll;

const PAGE: u64 = 4096;

/// The file an image is read from.
pub trait ImageFile {
    /// Read at `off`: the bytes read, None if the disk can't be read.
    fn read_at(&self, off: u64, buf: &mut [u8]) -> Option<usize>;
}

/// A section of an image.
#[derive(Clone, Copy)]
pub struct Sec {
    pub va: u32,
    pub vsize: u32,
    pub raw_ptr: u32,
    pub raw_size: u32,
    pub chars: u32,
}

// -----| pages, from the file |-----

/// The contents of the page at `rva` into `bytes` (zeroed): headers and
/// sections from the file, moved by `delta`.
pub fn fill_page(file: &impl ImageFile, headers: u32, sections: &[Sec], delta: u64, relocs: &BTreeMap<u32, (u64, u32)>, rva: u32, bytes: &mut [u8]) {
    if rva < headers {
        let n = (headers - rva).min(PAGE as u32) as usize;
        let _ = file.read_at(rva as u64, &mut bytes[..n]);
    }
    for s in sections {
        let span = s.vsize.max(s.raw_size);
        let (lo, hi) = (s.va, s.va.saturating_add(span));
        if rva + PAGE as u32 <= lo || rva >= (hi as u64).next_multiple_of(PAGE) as u32 {
            continue;
        }
        // Only what's in the file; the rest stays zero.
        let raw = if s.vsize != 0 { s.raw_size.min(s.vsize) } else { s.raw_size };
        let start = lo.max(rva);
        let end = (lo + raw).min(rva + PAGE as u32);
        if start < end {
            let at = (start - rva) as usize;
            let from = s.raw_ptr as u64 + (start - lo) as u64;
            let _ = file.read_at(from, &mut bytes[at..at + (end - start) as usize]);
        }
    }
    if delta != 0 {
        apply_relocs(file, sections, relocs, delta, rva, bytes);
    }
}

fn rva_to_file(sections: &[Sec], rva: u32) -> Option<u64> {
    sections.iter().find(|s| rva >= s.va && rva < s.va + s.raw_size).map(|s| s.raw_ptr as u64 + (rva - s.va) as u64)
}

/// Walk the relocation table once for where each page's entries are.
pub fn index_relocs(file: &impl ImageFile, sections: &[Sec], dir: Option<(u32, u32)>) -> BTreeMap<u32, (u64, u32)> {
    let mut index = BTreeMap::new();
    let Some((rva, size)) = dir else { return index };
    let Some(start) = rva_to_file(sections, rva) else { return index };
    let mut off = 0u64;
    while off + 8 <= size as u64 {
        let mut h = [0u8; 8];
        if !matches!(file.read_at(start + off, &mut h), Some(8)) {
            break;
        }
        let page = u32::from_le_bytes(h[0..4].try_into().unwrap());
        let block = u32::from_le_bytes(h[4..8].try_into().unwrap());
        if block < 8 {
            break;
        }
        index.insert(page, (start + off + 8, (block - 8) / 2));
        off += block as u64;
    }
    index
}

fn apply_relocs(file: &impl ImageFile, sections: &[Sec], relocs: &BTreeMap<u32, (u64, u32)>, delta: u64, rva: u32, bytes: &mut [u8]) {
    const HIGHLOW: u16 = 3;
    const DIR64: u16 = 10;
    if let Some(&(at, n)) = relocs.get(&rva) {
        for e in entries(file, at, n) {
            let off = (e & 0xFFF) as usize;
            match e >> 12 {
                DIR64 if off + 8 <= bytes.len() => {
                    let v = u64::from_le_bytes(bytes[off..off + 8].try_into().unwrap()).wrapping_add(delta);
                    bytes[off..off + 8].copy_from_slice(&v.to_le_bytes());
                }
                // Starts here and ends on the next page: this page's part.
                DIR64 => {
                    if let Some(v) = moved_value(file, sections, rva + off as u32, delta) {
                        let n = bytes.len() - off;
                        bytes[off..].copy_from_slice(&v.to_le_bytes()[..n]);
                    }
                }
                HIGHLOW if off + 4 <= bytes.len() => {
                    let v = u32::from_le_bytes(bytes[off..off + 4].try_into().unwrap()).wrapping_add(delta as u32);
                    bytes[off..off + 4].copy_from_slice(&v.to_le_bytes());
                }
                _ => {}
            }
        }
    }
    // Started on the page before and ends on this one: this page's part.
    if rva >= PAGE as u32 {
        if let Some(&(at, n)) = relocs.get(&(rva - PAGE as u32)) {
            for e in entries(file, at, n) {
                let off = (e & 0xFFF) as usize;
                if e >> 12 == DIR64 && off + 8 > PAGE as usize {
                    if let Some(v) = moved_value(file, sections, rva - PAGE as u32 + off as u32, delta) {
                        let n = off + 8 - PAGE as usize;
                        bytes[..n].copy_from_slice(&v.to_le_bytes()[8 - n..]);
                    }
                }
            }
        }
    }
}

/// A value that crosses a page, read whole from the file and moved.
fn moved_value(file: &impl ImageFile, sections: &[Sec], rva: u32, delta: u64) -> Option<u64> {
    let mut b = [0u8; 8];
    let from = rva_to_file(sections, rva)?;
    matches!(file.read_at(from, &mut b), Some(8)).then(|| u64::from_le_bytes(b).wrapping_add(delta))
}

fn entries(file: &impl ImageFile, at: u64, n: u32) -> Vec<u16> {
    let mut raw = alloc::vec![0u8; n as usize * 2];
    let _ = file.read_at(at, &mut raw);
    raw.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect()
}

// -----| tables, in the mapped image |-----

/// IMAGE_IMPORT_DESCRIPTORs of the image at `base`.
pub fn read_imports(base: u64, dir: u32) -> Vec<ImportedDll> {
    let mut out = Vec::new();
    if dir == 0 {
        return out;
    }
    let mut at = base + dir as u64;
    loop {
        let (oft, name, ft) = (read_u32(at), read_u32(at + 12), read_u32(at + 16));
        if name == 0 && ft == 0 {
            return out;
        }
        out.push(ImportedDll { name: read_cstr(base + name as u64), original_first_thunk: oft, first_thunk: ft });
        at += 20;
    }
}

/// An export's RVA by name: export names are sorted, so a binary search touches
/// only a few pages of even a very large table.
pub fn export_by_name(base: u64, dir: u32, name: &str) -> Option<u32> {
    if dir == 0 {
        return None;
    }
    let d = base + dir as u64;
    let (functions, names, ordinals) = (read_u32(d + 28), read_u32(d + 32), read_u32(d + 36));
    let (mut lo, mut hi) = (0u64, read_u32(d + 24) as u64);
    while lo < hi {
        let mid = (lo + hi) / 2;
        let candidate = read_cstr(base + read_u32(base + names as u64 + mid * 4) as u64);
        match candidate.as_str().cmp(name) {
            core::cmp::Ordering::Equal => {
                let ord = unsafe { core::ptr::read_unaligned((base + ordinals as u64 + mid * 2) as *const u16) } as u64;
                return Some(read_u32(base + functions as u64 + ord * 4));
            }
            core::cmp::Ordering::Less => lo = mid + 1,
            core::cmp::Ordering::Greater => hi = mid,
        }
    }
    None
}

pub fn export_by_ordinal(base: u64, dir: u32, ordinal: u16) -> Option<u32> {
    if dir == 0 {
        return None;
    }
    let d = base + dir as u64;
    let (ord_base, count, functions) = (read_u32(d + 16), read_u32(d + 20), read_u32(d + 28));
    let i = (ordinal as u32).checked_sub(ord_base)?;
    if i >= count {
        return None;
    }
    Some(read_u32(base + functions as u64 + i as u64 * 4)).filter(|&rva| rva != 0)
}

pub fn read_u32(addr: u64) -> u32 {
    unsafe { core::ptr::read_unaligned(addr as *const u32) }
}
pub fn read_u64(addr: u64) -> u64 {
    unsafe { core::ptr::read_unaligned(addr as *const u64) }
}
pub fn write_u64(addr: u64, v: u64) {
    unsafe { core::ptr::write_unaligned(addr as *mut u64, v) }
}

/// A NUL-terminated ASCII string in mapped memory (at most 512 bytes).
pub fn read_cstr(addr: u64) -> String {
    let mut s = String::new();
    for i in 0..512 {
        let b = unsafe { *((addr + i) as *const u8) };
        if b == 0 {
            break;
        }
        s.push(b as char);
    }
    s
}

/// Offset of the optional header in a mapped or file image.
fn opt_header(image: u64) -> u64 {
    image + read_u32(image + 0x3C) as u64 + 24
}

/// (rva, size) of data directory `index` of a mapped image.
pub fn data_dir(base: u64, index: usize) -> (u32, u32) {
    let d = opt_header(base) + 112 + index as u64 * 8;
    (read_u32(d), read_u32(d + 4))
}
