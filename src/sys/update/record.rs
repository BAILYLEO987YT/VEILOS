//! The boot selector's record: which kernel to start.
//!
//! One file, `veilos/bootsel.dat` on the EFI System Partition: two 512-byte
//! records, written in turn, each with a sequence number and a CRC. A power
//! cut while one is written leaves the other. Shared by the kernel
//! (sys/update/bootslot.rs), the selector (tools/bootselect) and the image
//! builder (tools/mkimage); `core` only.
//!
//! A slot is a folder `/boot/<slot>` on the VEILOS volume of the same disk,
//! holding `loader.efi` and `kernel-x86_64`. No name: the kernel on the EFI
//! System Partition itself, as the image or UPDATE <disk> put it there.

pub const SECTOR: usize = 512;
pub const FILE_BYTES: usize = 2 * SECTOR;
pub const NAME_MAX: usize = 32;
const MAGIC: &[u8; 8] = b"VEILBOOT";
const VERSION: u32 = 1;

/// What the selector last did about a trial.
pub const RESULT_NONE: u32 = 0;
/// It started the kernel on trial.
pub const RESULT_STARTED: u32 = 1;
/// The slot on trial couldn't be loaded.
pub const RESULT_NOT_LOADED: u32 = 2;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Name {
    bytes: [u8; NAME_MAX],
    len: u8,
}

impl Name {
    pub const NONE: Name = Name { bytes: [0; NAME_MAX], len: 0 };

    /// Letters, digits and '-' only: it becomes part of a path.
    pub fn new(s: &str) -> Option<Name> {
        let b = s.as_bytes();
        if b.len() > NAME_MAX || !b.iter().all(|c| c.is_ascii_alphanumeric() || *c == b'-') {
            return None;
        }
        let mut n = Name { bytes: [0; NAME_MAX], len: b.len() as u8 };
        n.bytes[..b.len()].copy_from_slice(b);
        Some(n)
    }
    pub fn as_str(&self) -> &str {
        core::str::from_utf8(&self.bytes[..self.len as usize]).unwrap_or("")
    }
    pub fn is_none(&self) -> bool {
        self.len == 0
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Record {
    pub seq: u32,
    /// Known to work.
    pub good: Name,
    /// Being tried, `tries` more times.
    pub trial: Name,
    pub tries: u32,
    pub result: u32,
}

fn crc32(data: &[u8]) -> u32 {
    let mut c = !0u32;
    for &b in data {
        c ^= b as u32;
        for _ in 0..8 {
            c = if c & 1 != 0 { (c >> 1) ^ 0xEDB8_8320 } else { c >> 1 };
        }
    }
    !c
}

impl Record {
    pub const FIRST: Record = Record { seq: 1, good: Name::NONE, trial: Name::NONE, tries: 0, result: RESULT_NONE };

    pub fn sector(&self) -> [u8; SECTOR] {
        let mut s = [0u8; SECTOR];
        s[..8].copy_from_slice(MAGIC);
        s[8..12].copy_from_slice(&VERSION.to_le_bytes());
        s[12..16].copy_from_slice(&self.seq.to_le_bytes());
        s[16..20].copy_from_slice(&self.tries.to_le_bytes());
        s[20..24].copy_from_slice(&self.result.to_le_bytes());
        s[32..64].copy_from_slice(&self.good.bytes);
        s[64..96].copy_from_slice(&self.trial.bytes);
        let crc = crc32(&s[..SECTOR - 4]);
        s[SECTOR - 4..].copy_from_slice(&crc.to_le_bytes());
        s
    }

    fn parse(s: &[u8]) -> Option<Record> {
        let u32_at = |o: usize| u32::from_le_bytes([s[o], s[o + 1], s[o + 2], s[o + 3]]);
        if s.len() != SECTOR || &s[..8] != MAGIC || u32_at(8) != VERSION || u32_at(SECTOR - 4) != crc32(&s[..SECTOR - 4]) {
            return None;
        }
        let name = |o: usize| {
            let b = &s[o..o + NAME_MAX];
            let n = b.iter().position(|&c| c == 0).unwrap_or(NAME_MAX);
            Name::new(core::str::from_utf8(&b[..n]).ok()?)
        };
        Some(Record { seq: u32_at(12), tries: u32_at(16), result: u32_at(20), good: name(32)?, trial: name(64)? })
    }

    /// The newer good record of the file's two, and which place it has.
    pub fn read(file: &[u8]) -> Option<(Record, usize)> {
        if file.len() < FILE_BYTES {
            return None;
        }
        let a = Record::parse(&file[..SECTOR]).map(|r| (r, 0));
        let b = Record::parse(&file[SECTOR..FILE_BYTES]).map(|r| (r, 1));
        match (a, b) {
            // Sequence numbers may wrap.
            (Some(x), Some(y)) => Some(if (y.0.seq.wrapping_sub(x.0.seq) as i32) > 0 { y } else { x }),
            (x, y) => x.or(y),
        }
    }
}
