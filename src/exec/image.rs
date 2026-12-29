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

use alloc::string::String;
use alloc::vec::Vec;

use crate::exec::executable::{ImportedDll, MAX_IMPORTS, MAX_NAME};

const PAGE: u64 = 4096;

/// The file an image is read from.
pub trait ImageFile {
    /// Read at `off`: the bytes read, None if the disk can't be read.
    fn read_at(&self, off: u64, buf: &mut [u8]) -> Option<usize>;
    /// Called between steps of long work: others may go first here.
    fn turn(&self) {}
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

impl Sec {
    /// Does any of it lie in the page at `rva`? In 64 bits: a section may
    /// claim to reach past what 32 hold.
    pub fn on_page(&self, rva: u32) -> bool {
        let (lo, page) = (self.va as u64, rva as u64);
        let end = (lo + self.vsize.max(self.raw_size) as u64).next_multiple_of(PAGE);
        lo < page + PAGE && page < end
    }
}

// -----| pages, from the file |-----

/// An image's relocation table, kept while the image is: every page brought
/// in needs its own entries and those of the page before it, and reading them
/// from the file each time made thousands of small reads of a large image.
#[derive(Default)]
pub struct Relocs {
    table: Vec<u8>,
    /// By page RVA: the page, where its entries start in the table, and how
    /// many bytes. (Linkers write them in this order, so there's nothing to
    /// sort: a large image has tens of thousands.)
    index: Vec<(u32, u32, u32)>,
}

impl Relocs {
    /// The entries of the page at `rva`: type << 12 | offset in the page.
    fn of(&self, rva: u32) -> impl Iterator<Item = u16> + '_ {
        // Of two blocks for one page, the later.
        let after = self.index.partition_point(|b| b.0 <= rva);
        let (at, n) = after.checked_sub(1).map(|i| self.index[i]).filter(|b| b.0 == rva).map_or((0, 0), |b| (b.1 as usize, b.2 as usize));
        self.table[at..at + n].chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]]))
    }
}

/// Relocation entries one page can have: an entry for each of its bytes, and
/// one to pad the block. A block that claims more is damaged.
const MAX_ENTRIES: u32 = PAGE as u32 + 1;
/// Blocks in a table: one for each page 32 bits reach.
const MAX_BLOCKS: u32 = 1 << 20;

/// The parts of the page at `rva` that are in the file: (where in the page,
/// where in the file, how many bytes). The rest is zeros.
pub fn in_file(headers: u32, sections: &[Sec], rva: u32) -> impl Iterator<Item = (usize, u64, usize)> + '_ {
    let page = rva as u64;
    let head = (rva < headers).then(|| (0, page, ((headers - rva) as u64).min(PAGE) as usize));
    head.into_iter().chain(sections.iter().filter_map(move |s| {
        let raw = if s.vsize != 0 { s.raw_size.min(s.vsize) } else { s.raw_size };
        let lo = s.va as u64;
        let start = lo.max(page);
        let end = (lo + raw as u64).min(page + PAGE);
        (start < end).then(|| ((start - page) as usize, s.raw_ptr as u64 + (start - lo), (end - start) as usize))
    }))
}

/// The contents of the page at `rva` into `bytes` (a zeroed page): headers
/// and sections from the file, moved by `delta`.
pub fn fill_page(file: &impl ImageFile, headers: u32, sections: &[Sec], delta: u64, relocs: &Relocs, rva: u32, bytes: &mut [u8]) {
    for (at, from, n) in in_file(headers, sections, rva) {
        let _ = file.read_at(from, &mut bytes[at..at + n]);
    }
    if delta != 0 {
        apply_relocs(file, sections, relocs, delta, rva, bytes);
    }
}

fn rva_to_file(sections: &[Sec], rva: u32) -> Option<u64> {
    sections.iter().find(|s| rva >= s.va && rva - s.va < s.raw_size).map(|s| s.raw_ptr as u64 + (rva - s.va) as u64)
}

/// Read the relocation table, and find each page's entries in it.
pub fn index_relocs(file: &impl ImageFile, sections: &[Sec], dir: Option<(u32, u32)>) -> Relocs {
    // The header can claim any size: read on only while the file goes on.
    const PIECE: usize = 1 << 16;
    // And it's the kernel's memory: 32 million places to move is more than
    // any program has (Chromium's 350 MB chrome.dll: about a million).
    const MAX_TABLE: usize = 64 << 20;
    let mut r = Relocs::default();
    let Some((rva, size)) = dir else { return r };
    let Some(start) = rva_to_file(sections, rva) else { return r };
    let size = (size as usize).min(MAX_TABLE);
    while r.table.len() < size {
        let at = r.table.len();
        let want = (size - at).min(PIECE);
        if r.table.try_reserve(want).is_err() {
            return Relocs::default();
        }
        r.table.resize(at + want, 0);
        let got = file.read_at(start + at as u64, &mut r.table[at..]).unwrap_or(0);
        r.table.truncate(at + got);
        if got < want {
            break;
        }
        file.turn();
    }
    let mut off = 0;
    for i in 0..MAX_BLOCKS {
        if i % 4096 == 4095 {
            file.turn();
        }
        let Some(h) = r.table.get(off..off + 8) else { break };
        let page = u32::from_le_bytes(h[0..4].try_into().unwrap());
        let block = u32::from_le_bytes(h[4..8].try_into().unwrap());
        if block < 8 || (block - 8) / 2 > MAX_ENTRIES {
            break;
        }
        let end = (off + block as usize).min(r.table.len());
        r.index.push((page, off as u32 + 8, (end - off - 8) as u32 & !1));
        off += block as usize;
    }
    if !r.index.is_sorted_by_key(|b| b.0) {
        r.index.sort_by_key(|b| b.0);
    }
    r
}

/// Move what's in the page at `rva` by `delta`.
pub fn apply_relocs(file: &impl ImageFile, sections: &[Sec], relocs: &Relocs, delta: u64, rva: u32, bytes: &mut [u8]) {
    const HIGHLOW: u16 = 3;
    const DIR64: u16 = 10;
    for e in relocs.of(rva) {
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
            // (The four bytes after the value may be past the end of the file.)
            HIGHLOW => {
                if let Some(v) = moved_dword(file, sections, rva + off as u32, delta) {
                    let n = bytes.len() - off;
                    bytes[off..].copy_from_slice(&v.to_le_bytes()[..n]);
                }
            }
            _ => {}
        }
    }
    // Started on the page before and ends on this one: this page's part.
    let Some(before) = rva.checked_sub(PAGE as u32) else { return };
    for e in relocs.of(before) {
        let off = (e & 0xFFF) as usize;
        if e >> 12 == DIR64 && off + 8 > PAGE as usize {
            if let Some(v) = moved_value(file, sections, before + off as u32, delta) {
                let n = off + 8 - PAGE as usize;
                bytes[..n].copy_from_slice(&v.to_le_bytes()[8 - n..]);
            }
        }
        if e >> 12 == HIGHLOW && off + 4 > PAGE as usize {
            if let Some(v) = moved_dword(file, sections, before + off as u32, delta) {
                let n = off + 4 - PAGE as usize;
                bytes[..n].copy_from_slice(&v.to_le_bytes()[4 - n..]);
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

/// The same for a 32-bit image's.
fn moved_dword(file: &impl ImageFile, sections: &[Sec], rva: u32, delta: u64) -> Option<u32> {
    let mut b = [0u8; 4];
    let from = rva_to_file(sections, rva)?;
    matches!(file.read_at(from, &mut b), Some(4)).then(|| u32::from_le_bytes(b).wrapping_add(delta as u32))
}

// -----| tables, in the mapped image |-----

/// An image mapped at `base`, `size` bytes (its SizeOfImage). Every read is
/// checked to be inside: an RVA or address in its tables may be anything,
/// and what lies past the image is another module's, not there (the kernel
/// would fault, with no program to end if it's still being loaded), or the
/// kernel's own.
#[derive(Clone, Copy)]
pub struct Mapped {
    pub base: u64,
    pub size: u64,
}

/// A module's thread-local storage, its places checked to be in the image.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Tls {
    /// The template's data (start, end), and the zeros after it.
    pub start: u64,
    pub end: u64,
    pub zero_fill: u64,
    /// Where the module's index goes; 0 for nowhere.
    pub index: u64,
    pub callbacks: Vec<u64>,
}

impl Mapped {
    /// The address of `len` bytes at `rva`, if they are all in the image.
    pub fn at(&self, rva: u64, len: u64) -> Option<u64> {
        (rva.checked_add(len)? <= self.size).then(|| self.base + rva)
    }

    /// Are the `len` bytes at the address `addr` in the image?
    fn holds(&self, addr: u64, len: u64) -> bool {
        addr.checked_sub(self.base).is_some_and(|rva| self.at(rva, len).is_some())
    }

    pub fn u16(&self, rva: u64) -> Option<u16> {
        // SAFETY (here and below): `at` checked it is in the image, whose
        // pages are there or come in when touched.
        self.at(rva, 2).map(|a| unsafe { core::ptr::read_unaligned(a as *const u16) })
    }

    pub fn u32(&self, rva: u64) -> Option<u32> {
        self.at(rva, 4).map(|a| unsafe { core::ptr::read_unaligned(a as *const u32) })
    }

    pub fn u64(&self, rva: u64) -> Option<u64> {
        self.at(rva, 8).map(|a| unsafe { core::ptr::read_unaligned(a as *const u64) })
    }

    /// Write 8 bytes at `rva`; false (nothing written) outside the image.
    pub fn set_u64(&self, rva: u64, v: u64) -> bool {
        self.at(rva, 8).map(|a| unsafe { core::ptr::write_unaligned(a as *mut u64, v) }).is_some()
    }

    /// The NUL-terminated ASCII string at `rva` (its first `MAX_NAME`
    /// bytes); None if it starts or runs outside the image.
    pub fn cstr(&self, rva: u64) -> Option<String> {
        let mut s = String::new();
        for i in 0..MAX_NAME as u64 {
            let b = self.at(rva + i, 1).map(|a| unsafe { core::ptr::read(a as *const u8) })?;
            if b == 0 {
                break;
            }
            s.push(b as char);
        }
        Some(s)
    }

    /// The `len` bytes at `rva`.
    pub fn bytes(&self, rva: u64, len: usize) -> Option<alloc::vec::Vec<u8>> {
        self.at(rva, len as u64).map(|a| unsafe { core::slice::from_raw_parts(a as *const u8, len) }.to_vec())
    }

    /// (rva, size) of data directory `index`.
    pub fn data_dir(&self, index: u64) -> Option<(u32, u32)> {
        let opt = self.u32(0x3C)? as u64 + 24;
        // (A 32-bit image's optional header is shorter before them.)
        let d = opt + if self.u16(opt)? == 0x10B { 96 } else { 112 } + index * 8;
        Some((self.u32(d)?, self.u32(d + 4)?))
    }

    /// The IMAGE_IMPORT_DESCRIPTORs at `dir` (0: none).
    pub fn imports(&self, dir: u32) -> Result<Vec<ImportedDll>, &'static str> {
        const BAD: &str = "the import table runs outside the image";
        let mut out = Vec::new();
        if dir == 0 {
            return Ok(out);
        }
        let mut at = dir as u64;
        loop {
            let (oft, name, ft) = (self.u32(at).ok_or(BAD)?, self.u32(at + 12).ok_or(BAD)?, self.u32(at + 16).ok_or(BAD)?);
            if name == 0 && ft == 0 {
                return Ok(out);
            }
            if out.len() == MAX_IMPORTS {
                return Err("too many imported DLLs");
            }
            out.push(ImportedDll { name: self.cstr(name as u64).ok_or(BAD)?, original_first_thunk: oft, first_thunk: ft });
            at += 20;
        }
    }

    /// An export's RVA by name: export names are sorted, so a binary search touches
    /// only a few pages of even a very large table.
    pub fn export_by_name(&self, dir: u32, name: &str) -> Option<u32> {
        if dir == 0 {
            return None;
        }
        let d = dir as u64;
        let (functions, names, ordinals) = (self.u32(d + 28)? as u64, self.u32(d + 32)? as u64, self.u32(d + 36)? as u64);
        let (mut lo, mut hi) = (0u64, self.u32(d + 24)? as u64);
        while lo < hi {
            let mid = (lo + hi) / 2;
            let candidate = self.cstr(self.u32(names + mid * 4)? as u64)?;
            match candidate.as_str().cmp(name) {
                core::cmp::Ordering::Equal => {
                    let ord = self.u16(ordinals + mid * 2)? as u64;
                    return self.u32(functions + ord * 4);
                }
                core::cmp::Ordering::Less => lo = mid + 1,
                core::cmp::Ordering::Greater => hi = mid,
            }
        }
        None
    }

    pub fn export_by_ordinal(&self, dir: u32, ordinal: u16) -> Option<u32> {
        if dir == 0 {
            return None;
        }
        let d = dir as u64;
        let (ord_base, count, functions) = (self.u32(d + 16)?, self.u32(d + 20)?, self.u32(d + 28)?);
        let i = (ordinal as u32).checked_sub(ord_base)?;
        if i >= count {
            return None;
        }
        self.u32(functions as u64 + i as u64 * 4).filter(|&rva| rva != 0)
    }

    /// The image's TLS directory, if it has one. It holds addresses, not
    /// RVAs (relocated with the rest): the loader copies the template into
    /// the program's memory and writes the index, so both must be the
    /// image's own.
    pub fn tls(&self) -> Result<Option<Tls>, &'static str> {
        const BAD: &str = "the TLS directory points outside the image";
        const DIR_TLS: u64 = 9;
        let Some((rva, _)) = self.data_dir(DIR_TLS).filter(|&(rva, size)| rva != 0 && size >= 40) else { return Ok(None) };
        let field = |i: u64| self.u64(rva as u64 + i * 8).ok_or(BAD);
        let (start, end, index, callbacks) = (field(0)?, field(1)?, field(2)?, field(3)?);
        let zero_fill = self.u32(rva as u64 + 32).ok_or(BAD)? as u64;
        if (end > start && !self.holds(start, end - start)) || (index != 0 && !self.holds(index, 4)) {
            return Err(BAD);
        }
        let mut list = Vec::new();
        if callbacks != 0 {
            let at = callbacks.checked_sub(self.base).ok_or(BAD)?;
            for k in 0..64 {
                match self.u64(at.saturating_add(k * 8)).ok_or(BAD)? {
                    0 => break,
                    cb => list.push(cb),
                }
            }
        }
        Ok(Some(Tls { start, end, zero_fill, index, callbacks: list }))
    }
}
