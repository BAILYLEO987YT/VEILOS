//! OLE compound files ([MS-CFB]): the streams an .msi file is made of.

use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

use super::cab::Source;
use super::huffman::Damaged;

/// Sectors past this mean "none", "end of chain" and the like.
const LAST: u32 = 0xFFFF_FFFA;
const NONE: u32 = 0xFFFF_FFFF;

struct Entry {
    name: Vec<u16>,
    kind: u8,
    left: u32,
    right: u32,
    child: u32,
    class: [u8; 16],
    start: u32,
    size: u64,
}

pub struct Compound<S> {
    from: S,
    sector: u64,
    fat: Vec<u32>,
    mini_fat: Vec<u32>,
    /// Where small streams are.
    mini: Vec<u64>,
    small: u64,
    entries: Vec<Entry>,
    /// The entry whose streams are looked at (0: the file's root).
    root: usize,
}

/// Where a stream's pieces are in the file, all the same size but the last.
#[derive(Clone)]
pub struct Stream {
    pieces: Vec<u64>,
    piece: u64,
    pub size: u64,
}

fn word(b: &[u8], at: usize) -> u32 {
    u32::from_le_bytes([b[at], b[at + 1], b[at + 2], b[at + 3]])
}

/// The sectors a chain is in.
fn chain(fat: &[u32], start: u32) -> Result<Vec<u32>, Damaged> {
    let mut out = Vec::new();
    let mut s = start;
    while s < LAST {
        // (One that comes back to itself has no end.)
        if out.len() > fat.len() {
            return Err(Damaged);
        }
        out.push(s);
        s = *fat.get(s as usize).ok_or(Damaged)?;
    }
    Ok(out)
}

impl<S: Source> Compound<S> {
    pub fn open(from: S) -> Result<Self, Damaged> {
        let mut h = [0u8; 512];
        if !from.read(0, &mut h) || h[..8] != [0xD0, 0xCF, 0x11, 0xE0, 0xA1, 0xB1, 0x1A, 0xE1] {
            return Err(Damaged);
        }
        let shift = h[30];
        if shift != 9 && shift != 12 || h[32] != 6 {
            return Err(Damaged);
        }
        let sector = 1u64 << shift;
        let words = sector as usize / 4;
        let mut c = Compound {
            from, sector, fat: Vec::new(), mini_fat: Vec::new(), mini: Vec::new(), small: word(&h, 56) as u64, entries: Vec::new(), root: 0,
        };
        // Where the FAT is: 109 sectors in the header, the rest in a chain.
        let mut at: Vec<u32> = (0..109).map(|i| word(&h, 76 + i * 4)).collect();
        let (mut next, most) = (word(&h, 68), c.from.len() / sector + 1);
        let mut seen = 0;
        while next < LAST {
            seen += 1;
            if seen > most {
                return Err(Damaged);
            }
            let s = c.sector(next)?;
            at.extend((0..words - 1).map(|i| word(&s, i * 4)));
            next = word(&s, sector as usize - 4);
        }
        for s in at.into_iter().filter(|&s| s < LAST) {
            let s = c.sector(s)?;
            c.fat.extend((0..words).map(|i| word(&s, i * 4)));
        }
        for s in chain(&c.fat, word(&h, 60))? {
            let s = c.sector(s)?;
            c.mini_fat.extend((0..words).map(|i| word(&s, i * 4)));
        }
        for s in chain(&c.fat, word(&h, 48))? {
            let s = c.sector(s)?;
            for e in s.chunks_exact(128) {
                let n = (u16::from_le_bytes([e[64], e[65]]) as usize / 2).clamp(1, 32) - 1;
                let mut class = [0; 16];
                class.copy_from_slice(&e[80..96]);
                c.entries.push(Entry {
                    name: (0..n).map(|i| u16::from_le_bytes([e[i * 2], e[i * 2 + 1]])).collect(),
                    kind: e[66], left: word(e, 68), right: word(e, 72), child: word(e, 76), class, start: word(e, 116),
                    // (Files of 512-byte sectors may have rubbish in the high half.)
                    size: word(e, 120) as u64 | if shift == 12 { (word(e, 124) as u64) << 32 } else { 0 },
                });
            }
        }
        let root = c.entries.first().ok_or(Damaged)?;
        c.mini = chain(&c.fat, root.start)?.into_iter().map(|s| (s as u64 + 1) * sector).collect();
        Ok(c)
    }

    fn sector(&self, s: u32) -> Result<Vec<u8>, Damaged> {
        let mut b = vec![0; self.sector as usize];
        let at = (s as u64 + 1) * self.sector;
        // (The last sector may be cut short.)
        let there = self.from.len().saturating_sub(at).min(self.sector) as usize;
        if there == 0 || !self.from.read(at, &mut b[..there]) { Err(Damaged) } else { Ok(b) }
    }

    /// What's directly in the root: storages (true) or streams.
    fn inside(&self, storages: bool) -> Vec<usize> {
        let mut out = Vec::new();
        let mut look = vec![self.entries[self.root].child];
        let mut left = self.entries.len();
        while let Some(i) = look.pop() {
            let Some(e) = self.entries.get(i as usize).filter(|_| i != NONE && left > 0) else { continue };
            left -= 1;
            if e.kind == if storages { 1 } else { 2 } {
                out.push(i as usize);
            }
            look.extend([e.left, e.right]);
        }
        out
    }

    /// The root's class: what kind of file it is.
    pub fn class(&self) -> [u8; 16] {
        self.entries[self.root].class
    }

    /// The streams, by name.
    pub fn streams(&self) -> Vec<Vec<u16>> {
        self.inside(false).into_iter().map(|i| self.entries[i].name.clone()).collect()
    }

    pub fn find(&self, name: &[u16]) -> Option<Stream> {
        let e = &self.entries[self.inside(false).into_iter().find(|&i| self.entries[i].name == name)?];
        let (pieces, piece) = if e.size < self.small {
            let per = self.sector / 64;
            let at = |m: u32| Some(self.mini.get((m as u64 / per) as usize)? + m as u64 % per * 64);
            (chain(&self.mini_fat, e.start).ok()?.into_iter().map(at).collect::<Option<Vec<u64>>>()?, 64)
        } else {
            (chain(&self.fat, e.start).ok()?.into_iter().map(|s| (s as u64 + 1) * self.sector).collect(), self.sector)
        };
        (pieces.len() as u64 * piece >= e.size).then_some(Stream { pieces, piece, size: e.size })
    }

    pub fn read(&self, s: &Stream, mut at: u64, mut to: &mut [u8]) -> bool {
        if at + to.len() as u64 > s.size {
            return false;
        }
        while !to.is_empty() {
            // Pieces that follow each other are read at once.
            let (i, skip) = ((at / s.piece) as usize, at % s.piece);
            let mut n = 1;
            while n * s.piece < skip + to.len() as u64 && s.pieces.get(i + n as usize) == Some(&(s.pieces[i] + n * s.piece)) {
                n += 1;
            }
            let n = ((n * s.piece - skip) as usize).min(to.len());
            let (now, rest) = to.split_at_mut(n);
            if !self.from.read(s.pieces[i] + skip, now) {
                return false;
            }
            to = rest;
            at += n as u64;
        }
        true
    }

    pub fn all(&self, s: &Stream) -> Option<Vec<u8>> {
        // (No longer than the file: its size is only what it says.)
        let mut b = vec![0; usize::try_from(s.size).ok().filter(|&n| n as u64 <= self.from.len())?];
        self.read(s, 0, &mut b).then_some(b)
    }
}

/// An installer's stream names have two letters in each character. A table's
/// begins with '!' (U+4840).
pub fn plain_name(name: &[u16]) -> String {
    let letter = |v: u16| match v {
        0..=9 => (b'0' + v as u8) as char,
        10..=35 => (b'A' + v as u8 - 10) as char,
        36..=61 => (b'a' + v as u8 - 36) as char,
        62 => '.',
        _ => '_',
    };
    let mut plain = Vec::new();
    for &c in name {
        match c {
            0x3800..=0x47FF => plain.extend([letter(c - 0x3800 & 0x3F) as u16, letter((c - 0x3800) >> 6) as u16]),
            0x4800..=0x483F => plain.push(letter(c - 0x4800) as u16),
            0x4840 => plain.push(b'!' as u16),
            c => plain.push(c),
        }
    }
    String::from_utf16_lossy(&plain)
}
