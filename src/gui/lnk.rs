//! Shortcut files: the .lnk files Windows programs and their installers make
//! ([MS-SHLLINK]), read and written. What a shortcut opens and how that's
//! shown is gui::shortcuts.
//!
//! The same fields as shell32's IShellLink (win32/shell32) keeps, so a
//! shortcut made on either side reads the same on the other. ID lists are
//! skipped: they hold what only Windows' own shell knows.
//!
//! The file is anybody's, so nothing in it is trusted. No kernel calls here:
//! it is tested and fuzzed on the host (tools/hosttests).

use alloc::string::String;
use alloc::vec::Vec;

/// A shortcut file bigger than this isn't read.
pub const MAX_FILE: u64 = 64 << 10;

/// What a shortcut says. Paths are as Windows programs write them.
#[derive(Clone, Default, PartialEq, Eq, Debug)]
pub struct Lnk {
    /// What it opens.
    pub target: String,
    /// The same, from the shortcut's own folder ("..\app\app.exe").
    pub relative: String,
    pub arguments: String,
    /// The folder it starts in.
    pub folder: String,
    pub description: String,
    /// The file its icon is in, and which of the icons there.
    pub icon: String,
    pub icon_index: i32,
    /// SW_*: 1 a usual window, 3 maximized, 7 minimized.
    pub show: u32,
}

const HEADER: usize = 0x4C;
/// The header's start: its size, and the class of shortcuts.
const MAGIC: [u8; 20] = [0x4C, 0, 0, 0, 1, 0x14, 2, 0, 0, 0, 0, 0, 0xC0, 0, 0, 0, 0, 0, 0, 0x46];
// LinkFlags.
const HAS_ID_LIST: u32 = 1;
const HAS_INFO: u32 = 2;
/// The texts, in the order they come in: description, relative path, folder,
/// arguments, icon.
const TEXTS: [u32; 5] = [4, 8, 0x10, 0x20, 0x40];
const UNICODE: u32 = 0x80;
/// A block has the target as it was given, "%ProgramFiles%\..." perhaps.
const HAS_ENVIRONMENT: u32 = 0x200;
const ENVIRONMENT_BLOCK: u32 = 0xA000_0001;

/// Single bytes as text: ASCII is itself, others are taken as Latin-1.
fn narrow(b: &[u8]) -> String {
    b.iter().map(|&c| c as char).collect()
}

fn wide(b: &[u8]) -> String {
    let units: Vec<u16> = b.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
    String::from_utf16_lossy(&units)
}

struct Reader<'a>(&'a [u8]);

impl<'a> Reader<'a> {
    fn bytes(&self, at: usize, n: usize) -> Option<&'a [u8]> {
        self.0.get(at..at.checked_add(n)?)
    }
    fn u16(&self, at: usize) -> Option<usize> {
        self.bytes(at, 2).map(|b| u16::from_le_bytes([b[0], b[1]]) as usize)
    }
    fn u32(&self, at: usize) -> Option<u32> {
        self.bytes(at, 4).map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
    }
    /// The NUL-terminated text at `at`.
    fn narrow_z(&self, at: usize) -> Option<String> {
        let b = self.0.get(at..)?;
        Some(narrow(&b[..b.iter().position(|&c| c == 0).unwrap_or(b.len())]))
    }
    fn wide_z(&self, at: usize) -> Option<String> {
        let b = self.0.get(at..)?;
        let n = b.chunks_exact(2).position(|c| c == [0, 0]).unwrap_or(b.len() / 2);
        Some(wide(&b[..n * 2]))
    }
}

pub fn parse(b: &[u8]) -> Option<Lnk> {
    let r = Reader(b);
    if r.bytes(0, MAGIC.len())? != MAGIC { return None; }
    let flags = r.u32(0x14)?;
    let mut s = Lnk { icon_index: r.u32(0x38)? as i32, show: r.u32(0x3C)?, ..Lnk::default() };
    let mut at = HEADER;
    if flags & HAS_ID_LIST != 0 {
        at += 2 + r.u16(at)?;
    }
    if flags & HAS_INFO != 0 {
        // Where it is on a local disk: a base, and the rest of the path. The
        // offsets are from the structure's start, and don't leave it.
        let size = r.u32(at)? as usize;
        let info = Reader(r.bytes(at, size)?);
        let (header, kind) = (info.u32(4)?, info.u32(8)?);
        if kind & 1 != 0 {
            let part = |field: usize| info.u32(field).map(|o| o as usize);
            s.target = if header >= 0x24 {
                info.wide_z(part(28)?)? + &info.wide_z(part(32)?)?
            } else {
                info.narrow_z(part(16)?)? + &info.narrow_z(part(24)?)?
            };
        }
        at += size;
    }
    let mut texts: [String; 5] = Default::default();
    for (t, bit) in texts.iter_mut().zip(TEXTS) {
        if flags & bit == 0 { continue; }
        let n = r.u16(at)?;
        at += 2;
        let size = if flags & UNICODE != 0 { n * 2 } else { n };
        let raw = r.bytes(at, size)?;
        *t = if flags & UNICODE != 0 { wide(raw) } else { narrow(raw) };
        at += size;
    }
    [s.description, s.relative, s.folder, s.arguments, s.icon] = texts;
    // The blocks after them, up to one too small to be one.
    while s.target.is_empty() && flags & HAS_ENVIRONMENT != 0 {
        let Some(size) = r.u32(at).map(|n| n as usize).filter(|&n| n >= 8) else { break };
        if r.u32(at + 4)? == ENVIRONMENT_BLOCK {
            // In single bytes, then in UTF-16.
            let block = Reader(r.bytes(at, size)?);
            s.target = block.wide_z(8 + 260).filter(|t| !t.is_empty()).or_else(|| block.narrow_z(8))?;
            break;
        }
        at = at.checked_add(size)?;
    }
    Some(s)
}

impl Lnk {
    /// The file. `is_dir`: the target is a folder.
    pub fn to_bytes(&self, is_dir: bool) -> Vec<u8> {
        let units = |s: &str| -> Vec<u16> { s.encode_utf16().collect() };
        let raw = |u: &[u16]| -> Vec<u8> { u.iter().flat_map(|c| c.to_le_bytes()).collect() };
        let texts = [&self.description, &self.relative, &self.folder, &self.arguments, &self.icon].map(|t| units(t));
        let flags = texts.iter().zip(TEXTS).filter(|(t, _)| !t.is_empty()).fold(HAS_INFO | UNICODE, |f, (_, bit)| f | bit);
        let mut b = alloc::vec![0u8; HEADER];
        b[..MAGIC.len()].copy_from_slice(&MAGIC);
        let mut put = |at: usize, v: u32| b[at..at + 4].copy_from_slice(&v.to_le_bytes());
        put(0x14, flags);
        put(0x18, if is_dir { 0x10 } else { 0x20 });
        put(0x38, self.icon_index as u32);
        put(0x3C, if self.show == 0 { 1 } else { self.show });
        // Where it is: on a fixed disk with no name, its path in single bytes
        // and in UTF-16, and nothing more after either.
        let target = units(&self.target);
        let one_byte: Vec<u8> = target.iter().map(|&u| if u < 0x80 { u as u8 } else { b'?' }).chain([0]).collect();
        let volume = 0x24u32;
        let path = volume + 0x11;
        let after = path + one_byte.len() as u32;
        let wide_at = (after + 1).next_multiple_of(2);
        let wide_after = wide_at + target.len() as u32 * 2 + 2;
        let info = [wide_after + 2, 0x24, 1, volume, path, 0, after, wide_at, wide_after];
        let start = b.len();
        for v in info.into_iter().chain([0x11, 3, 0, 0x10]) {
            b.extend_from_slice(&v.to_le_bytes());
        }
        b.push(0);
        b.extend_from_slice(&one_byte);
        b.resize(start + wide_at as usize, 0);
        b.extend(raw(&target));
        b.resize(start + info[0] as usize, 0);
        for t in texts.iter().filter(|t| !t.is_empty()) {
            let t = &t[..t.len().min(u16::MAX as usize)];
            b.extend_from_slice(&(t.len() as u16).to_le_bytes());
            b.extend(raw(t));
        }
        b.extend_from_slice(&[0; 4]); // No more blocks.
        b
    }
}

/// `name` without the ".lnk" a shortcut's has; None for other files.
pub fn stem(name: &str) -> Option<&str> {
    let at = name.len().checked_sub(4).filter(|&at| at > 0)?;
    // (Not inside a character: `get`.)
    name.get(at..).filter(|e| e.eq_ignore_ascii_case(".lnk")).map(|_| &name[..at])
}
