//! Reading a zip: its list of files (the central directory, at its end),
//! and the files.

use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

use super::inflate::{inflate, Stop};
use super::{crc32, from_dos, names, Error, Time, UNIX_EPOCH};

/// The file an archive is in.
pub trait Source {
    fn size(&self) -> u64;
    /// Read at `off` into `buf`: how much was read, 0 at the end; None if
    /// the disk couldn't.
    fn read_at(&self, off: u64, buf: &mut [u8]) -> Option<usize>;
}

const LOCAL: u32 = 0x0403_4B50;
const CENTRAL: u32 = 0x0201_4B50;
const SIGNATURE: u32 = 0x0505_4B50;
const END: u32 = 0x0605_4B50;
const END64: u32 = 0x0606_4B50;
const LOCATOR64: u32 = 0x0706_4B50;

/// The most entries gone through (their places are kept, 16 bytes each, to
/// find overlaps).
pub const MAX_ENTRIES: u64 = 1_000_000;

const CUT_SHORT: Error = Error::Damaged("is damaged or cut short");
const BAD_LIST: Error = Error::Damaged("is damaged: its list of files is wrong");

fn le16(b: &[u8], o: usize) -> u16 {
    u16::from_le_bytes([b[o], b[o + 1]])
}
fn le32(b: &[u8], o: usize) -> u32 {
    u32::from_le_bytes([b[o], b[o + 1], b[o + 2], b[o + 3]])
}
fn le64(b: &[u8], o: usize) -> u64 {
    le32(b, o) as u64 | (le32(b, o + 4) as u64) << 32
}

/// Fill `buf` from `off`; `Err(CUT_SHORT)` if the file ends first.
fn read_exact(src: &dyn Source, off: u64, buf: &mut [u8]) -> Result<(), Error> {
    let mut done = 0;
    while done < buf.len() {
        let n = src.read_at(off + done as u64, &mut buf[done..]).ok_or(Error::Read)?;
        if n == 0 {
            return Err(CUT_SHORT);
        }
        done += n;
    }
    Ok(())
}

/// A file or folder in an archive.
#[derive(Clone, Debug)]
pub struct Entry {
    /// Its name as the archive has it (names::safe_path makes a path of it).
    pub name: String,
    pub is_dir: bool,
    /// A link, a device: not a file with contents of its own.
    pub special: bool,
    pub method: u16,
    pub encrypted: bool,
    pub crc: u32,
    /// Its size in the archive, and unpacked.
    pub packed: u64,
    pub size: u64,
    pub time: Time,
    /// Where its local header is in the file.
    offset: u64,
    raw: Vec<u8>,
}

impl Entry {
    /// Why VEILOS can't unpack it, if it can't: after its name.
    pub fn unsupported(&self) -> Option<&'static str> {
        if self.encrypted {
            return Some("needs a password, which VEILOS can't use yet");
        }
        if self.special {
            return Some("is a link or a device, which VEILOS doesn't have");
        }
        match self.method {
            0 | 8 => None,
            9 => Some("is compressed with Deflate64, which VEILOS can't read"),
            12 => Some("is compressed with BZIP2, which VEILOS can't read"),
            14 => Some("is compressed with LZMA, which VEILOS can't read"),
            93 => Some("is compressed with Zstandard, which VEILOS can't read"),
            95 => Some("is compressed with XZ, which VEILOS can't read"),
            _ => Some("is compressed in a way VEILOS can't read"),
        }
    }

    /// The bytes of the file it takes, at least (its local header may have
    /// more than the central one says).
    pub fn span(&self) -> (u64, u64) {
        (self.offset, self.offset + 30 + self.raw.len() as u64 + self.packed)
    }
}

pub struct Archive<'a> {
    src: &'a dyn Source,
    /// Added to every offset: something is in front of the zip (a
    /// self-extracting program).
    base: u64,
    dir: u64,
    dir_end: u64,
    /// How many entries it says there are; the low 16 bits only unless
    /// `exact`.
    count: u64,
    exact: bool,
}

impl<'a> Archive<'a> {
    pub fn open(src: &'a dyn Source) -> Result<Archive<'a>, Error> {
        let size = src.size();
        let mut magic = [0u8; 4];
        let starts_as_one = size >= 4 && {
            read_exact(src, 0, &mut magic)?;
            le32(&magic, 0) == LOCAL
        };
        // The end record is in the last 64 KB: a comment may follow it.
        let tail_len = size.min(22 + 0xFFFF) as usize;
        let mut tail = vec![0u8; tail_len];
        let tail_at = size - tail_len as u64;
        read_exact(src, tail_at, &mut tail)?;
        let mut wrong = None;
        for k in (0..(tail_len + 1).saturating_sub(22)).rev() {
            if le32(&tail, k) != END || k + 22 + le16(&tail, k + 20) as usize > tail_len {
                continue;
            }
            // A comment can hold the same bytes: the first that leads to a
            // list of files is it.
            match Self::from_end(src, tail_at + k as u64, &tail[k..k + 22]) {
                Ok(a) => return Ok(a),
                Err(Error::Read) => return Err(Error::Read),
                Err(e) => wrong = wrong.or(Some(e)),
            }
        }
        Err(wrong.unwrap_or(if starts_as_one { CUT_SHORT } else { Error::NotZip }))
    }

    /// The archive whose end record `e` is at `at`.
    fn from_end(src: &'a dyn Source, at: u64, e: &[u8]) -> Result<Archive<'a>, Error> {
        let (mut disk, mut dir_disk) = (le16(e, 4) as u32, le16(e, 6) as u32);
        let mut count = le16(e, 10) as u64;
        let (mut dir_size, mut dir_at) = (le32(e, 12) as u64, le32(e, 16) as u64);
        let (mut dir_end, mut exact) = (at, false);
        // ZIP64: a locator just before it, and that leads to a longer end
        // record. Offsets are off by what's in front of the zip, if
        // anything, so it's looked for where it would be too.
        let mut loc = [0u8; 20];
        if at >= 20 {
            read_exact(src, at - 20, &mut loc)?;
        }
        if le32(&loc, 0) == LOCATOR64 {
            if le32(&loc, 16) > 1 {
                return Err(Error::Split);
            }
            let mut e64 = [0u8; 56];
            let mut found = None;
            for p in [Some(le64(&loc, 8)), (at - 20).checked_sub(56)].into_iter().flatten() {
                if p.checked_add(56).is_some_and(|end| end <= at - 20) {
                    read_exact(src, p, &mut e64)?;
                    if le32(&e64, 0) == END64 {
                        found = Some(p);
                        break;
                    }
                }
            }
            dir_end = found.ok_or(BAD_LIST)?;
            (disk, dir_disk) = (le32(&e64, 16), le32(&e64, 20));
            count = le64(&e64, 32);
            (dir_size, dir_at) = (le64(&e64, 40), le64(&e64, 48));
            exact = true;
        }
        if disk != 0 || dir_disk != 0 {
            return Err(Error::Split);
        }
        // The list is right before its end record; where it says it is may
        // be less, by what's in front of the zip.
        let dir = dir_end.checked_sub(dir_size).ok_or(BAD_LIST)?;
        let base = dir.checked_sub(dir_at).ok_or(BAD_LIST)?;
        if dir_size == 0 {
            if count != 0 {
                return Err(BAD_LIST);
            }
        } else {
            let mut first = [0u8; 4];
            if dir_size < 46 {
                return Err(BAD_LIST);
            }
            read_exact(src, dir, &mut first)?;
            if le32(&first, 0) != CENTRAL {
                return Err(BAD_LIST);
            }
        }
        Ok(Archive { src, base, dir, dir_end, count, exact })
    }

    /// How many entries it says it has.
    pub fn count(&self) -> u64 {
        self.count
    }

    /// Its entries, read as they're asked for, in the list's order. After
    /// an error there are no more.
    pub fn entries(&self) -> Entries<'_, 'a> {
        Entries { a: self, next: self.dir, buf: Vec::new(), at: 0, seen: 0, done: false }
    }

    /// Where an entry's data starts, its local header checked.
    fn data_at(&self, e: &Entry) -> Result<u64, Error> {
        const WRONG: Error = Error::Damaged("is damaged: its header is wrong");
        let mut h = [0u8; 30];
        read_exact(self.src, e.offset, &mut h)?;
        // The list says what an entry is; a local header that names another
        // is damage, or meant to deceive.
        if le32(&h, 0) != LOCAL || le16(&h, 8) != e.method || le16(&h, 26) as usize != e.raw.len() {
            return Err(WRONG);
        }
        let mut name = vec![0u8; e.raw.len()];
        read_exact(self.src, e.offset + 30, &mut name)?;
        if name != e.raw {
            return Err(WRONG);
        }
        let at = e.offset + 30 + e.raw.len() as u64 + le16(&h, 28) as u64;
        // No overflow: entries() made sure these are inside the file.
        if at + e.packed > self.dir {
            return Err(WRONG);
        }
        Ok(at)
    }

    /// Unpack `e`, handing its contents to `out` in order, never more than
    /// `e.size` bytes. Ok only if all of it came and its CRC is right.
    pub fn unpack<E>(&self, e: &Entry, out: &mut dyn FnMut(&[u8]) -> Result<(), E>) -> Result<(), Failed<E>> {
        const BAD_DATA: Error = Error::Damaged("is damaged: its contents don't unpack");
        if let Some(why) = e.unsupported() {
            return Err(Failed::Archive(Error::Damaged(why)));
        }
        let mut at = self.data_at(e).map_err(Failed::Archive)?;
        let mut left = e.packed;
        let (mut crc, mut size) = (0u32, 0u64);
        let mut write = |data: &[u8]| {
            crc = crc32(crc, data);
            size += data.len() as u64;
            out(data).map_err(Failed::Out)
        };
        let mut read = |buf: &mut [u8]| {
            let want = left.min(buf.len() as u64) as usize;
            if want == 0 {
                return Ok(0);
            }
            match self.src.read_at(at, &mut buf[..want]) {
                None => Err(Failed::Archive(Error::Read)),
                Some(0) => Err(Failed::Archive(CUT_SHORT)),
                Some(n) => {
                    at += n as u64;
                    left -= n as u64;
                    Ok(n)
                }
            }
        };
        if e.method == 0 {
            if e.packed != e.size {
                return Err(Failed::Archive(BAD_DATA));
            }
            let mut buf = vec![0u8; 64 * 1024];
            loop {
                match read(&mut buf)? {
                    0 => break,
                    n => write(&buf[..n])?,
                }
            }
        } else {
            inflate(&mut read, &mut write, e.size).map_err(|s| match s {
                Stop::Damaged | Stop::TooLong => Failed::Archive(BAD_DATA),
                Stop::Io(e) => e,
            })?;
        }
        if size != e.size || crc != e.crc {
            return Err(Failed::Archive(Error::Damaged("is damaged: its contents aren't what was put in (CRC)")));
        }
        Ok(())
    }
}

/// Why an entry wasn't unpacked.
pub enum Failed<E> {
    Archive(Error),
    /// `out` refused it.
    Out(E),
}

pub struct Entries<'b, 'a> {
    a: &'b Archive<'a>,
    /// Where in the file `buf` ends, and how much of `buf` is used.
    next: u64,
    buf: Vec<u8>,
    at: usize,
    seen: u64,
    done: bool,
}

impl Entries<'_, '_> {
    /// At least `n` bytes in `buf` from `at` (n <= 46 + 3 * 65535). False
    /// if the list ends first.
    fn fill(&mut self, n: usize) -> Result<bool, Error> {
        if self.buf.len() - self.at >= n {
            return Ok(true);
        }
        self.buf.drain(..self.at);
        self.at = 0;
        let have = self.buf.len();
        let more = (self.a.dir_end - self.next).min((n.max(64 * 1024) - have) as u64) as usize;
        self.buf.resize(have + more, 0);
        read_exact(self.a.src, self.next, &mut self.buf[have..])?;
        self.next += more as u64;
        Ok(self.buf.len() >= n)
    }

    fn entry(&mut self) -> Result<Option<Entry>, Error> {
        let ended = !self.fill(4)?;
        if ended || le32(&self.buf[self.at..], 0) == SIGNATURE {
            // An archive with 65536 files or more that isn't ZIP64 says the
            // low 16 bits.
            let right = if self.a.exact { self.seen == self.a.count } else { self.seen & 0xFFFF == self.a.count };
            return if right && (!ended || self.buf.len() == self.at) { Ok(None) } else { Err(BAD_LIST) };
        }
        if !self.fill(46)? || le32(&self.buf[self.at..], 0) != CENTRAL {
            return Err(BAD_LIST);
        }
        let h = &self.buf[self.at..];
        let (n, m, k) = (le16(h, 28) as usize, le16(h, 30) as usize, le16(h, 32) as usize);
        if !self.fill(46 + n + m + k)? {
            return Err(BAD_LIST);
        }
        self.seen += 1;
        if self.seen > MAX_ENTRIES {
            return Err(Error::TooMany);
        }
        let rec = &self.buf[self.at..self.at + 46 + n + m];
        self.at += 46 + n + m + k;
        let e = self.parse(rec, n)?;
        Ok(Some(e))
    }

    fn parse(&self, h: &[u8], n: usize) -> Result<Entry, Error> {
        let raw = &h[46..46 + n];
        let made_by = h[5];
        let flags = le16(h, 8);
        let (mut packed, mut size) = (le32(h, 20) as u64, le32(h, 24) as u64);
        let mut offset = le32(h, 42) as u64;
        let mut time = from_dos(le16(h, 14), le16(h, 12)).map_or(Time::None, Time::Local);
        let mut unicode = None;
        let mut x = &h[46 + n..];
        while x.len() >= 4 {
            let (id, len) = (le16(x, 0), le16(x, 2) as usize);
            // Some programs pad with a bit too little to be a field.
            let Some(f) = x.get(4..4 + len) else { break };
            x = &x[4 + len..];
            match id {
                // ZIP64: the values that don't fit their 32 bits, in order.
                0x0001 => {
                    let mut at = 0;
                    for v in [&mut size, &mut packed, &mut offset] {
                        if *v == 0xFFFF_FFFF {
                            if f.len() < at + 8 {
                                return Err(BAD_LIST);
                            }
                            *v = le64(f, at);
                            at += 8;
                        }
                    }
                }
                // NTFS: tag 1 is the modification time, a FILETIME.
                0x000A if len >= 32 && le16(f, 4) == 1 && le16(f, 6) >= 24 => {
                    let ft = le64(f, 8) / 10_000_000;
                    if ft != 0 {
                        time = Time::Utc(ft as i64);
                    }
                }
                // Unix time, to a second.
                0x5455 if len >= 5 && f[0] & 1 != 0 && !matches!(time, Time::Utc(_)) => {
                    time = Time::Utc(le32(f, 1) as i32 as i64 + UNIX_EPOCH);
                }
                // The name in UTF-8, with the CRC of the one it goes with.
                0x7075 if len >= 5 && f[0] == 1 && le32(f, 1) == crc32(0, raw) => {
                    unicode = core::str::from_utf8(&f[5..]).ok();
                }
                _ => {}
            }
        }
        let offset = offset.checked_add(self.a.base).ok_or(BAD_LIST)?;
        let end = offset.checked_add(30 + n as u64).and_then(|o| o.checked_add(packed));
        if end.is_none_or(|end| end > self.a.dir) {
            return Err(Error::Damaged("is damaged: files in its list aren't in it"));
        }
        // From a Unix (3) or a Mac (19), the high 16 bits are its mode.
        let unix = made_by == 3 || made_by == 19;
        let kind = if unix { le32(h, 38) >> 28 } else { 0 };
        let name = names::decode(raw, flags & 0x800 != 0, unicode, unix);
        let is_dir = name.ends_with(['/', '\\']) || kind == 4 || (!unix && le32(h, 38) & 0x10 != 0 && size == 0);
        Ok(Entry {
            is_dir,
            special: !is_dir && !matches!(kind, 0 | 8),
            name,
            method: le16(h, 10),
            encrypted: flags & 1 != 0,
            crc: le32(h, 16),
            packed,
            size,
            time,
            offset,
            raw: Vec::from(raw),
        })
    }
}

impl Iterator for Entries<'_, '_> {
    type Item = Result<Entry, Error>;
    fn next(&mut self) -> Option<Self::Item> {
        if self.done {
            return None;
        }
        let r = self.entry();
        self.done = !matches!(r, Ok(Some(_)));
        r.transpose()
    }
}

/// The bytes each entry takes, to find entries that share some: a small
/// archive can unpack to petabytes that way.
#[derive(Default)]
pub struct Spans(Vec<(u64, u64)>);

impl Spans {
    pub fn add(&mut self, e: &Entry) -> Result<(), Error> {
        self.0.try_reserve(1).map_err(|_| Error::Memory)?;
        self.0.push(e.span());
        Ok(())
    }

    pub fn check(mut self) -> Result<(), Error> {
        self.0.sort_unstable();
        if self.0.windows(2).any(|w| w[1].0 < w[0].1) {
            return Err(Error::Overlap);
        }
        Ok(())
    }
}
