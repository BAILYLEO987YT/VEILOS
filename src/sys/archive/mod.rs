//! Archives: zip files, read and written.
//!
//! - `read`: finding a zip's list of files (ZIP64 too), going through it,
//!   and unpacking one entry, stored or deflated, with its CRC checked.
//! - `write`: making a zip, deflated, ZIP64 where the sizes need it.
//! - `names`: an entry's name as text (UTF-8 or the old code page), and as
//!   a path that is safe to make files at.
//! - `inflate` and `deflate`: the compression.
//!
//! This is the format only: no files, windows or permissions
//! (gui::archive_ops has those). It uses nothing of the kernel's, so
//! tools/zip_test builds the same code for Linux and tests it against
//! Info-ZIP, 7-Zip and Python, and with damaged and hostile archives.
//!
//! An archive is untrusted. Everything is streamed, what is kept in memory
//! has a limit, and every number read from the file is checked before it's
//! used: the kernel builds with overflow checks on, so a sum that didn't
//! fit would be a panic.

pub mod deflate;
pub mod inflate;
pub mod names;
pub mod read;
pub mod write;

/// What's wrong with an archive.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    /// The disk wouldn't read it.
    Read,
    /// It isn't a zip file.
    NotZip,
    /// It is one, damaged or cut short: what was found.
    Damaged(&'static str),
    /// One part of an archive split over several files.
    Split,
    /// Two entries share the same bytes: made to unpack to far more than it
    /// holds (a zip bomb).
    Overlap,
    /// More files than VEILOS goes through.
    TooMany,
    /// Not enough memory.
    Memory,
}

impl Error {
    /// For people, after the archive's name: "x.zip isn't a zip file".
    pub fn text(self) -> &'static str {
        match self {
            Error::Read => "couldn't be read",
            Error::NotZip => "isn't a zip file",
            Error::Damaged(what) => what,
            Error::Split => "is one part of an archive split into several files, which VEILOS can't open",
            Error::Overlap => "isn't safe to open: files in it overlap, as in a zip bomb",
            Error::TooMany => "holds too many files",
            Error::Memory => "needs more memory than there is",
        }
    }
}

// -----| CRC-32 |-----

const fn crc_tables() -> [[u32; 256]; 8] {
    let mut t = [[0u32; 256]; 8];
    let mut i = 0;
    while i < 256 {
        let mut c = i as u32;
        let mut k = 0;
        while k < 8 {
            c = if c & 1 != 0 { 0xEDB8_8320 ^ (c >> 1) } else { c >> 1 };
            k += 1;
        }
        t[0][i] = c;
        i += 1;
    }
    let mut n = 1;
    while n < 8 {
        let mut i = 0;
        while i < 256 {
            let c = t[n - 1][i];
            t[n][i] = t[0][(c & 0xFF) as usize] ^ (c >> 8);
            i += 1;
        }
        n += 1;
    }
    t
}

static CRC: [[u32; 256]; 8] = crc_tables();

/// The CRC-32 of what `crc` is of, followed by `data` (start with 0).
pub fn crc32(crc: u32, data: &[u8]) -> u32 {
    let mut c = !crc;
    let mut eights = data.chunks_exact(8);
    for b in &mut eights {
        let lo = u32::from_le_bytes([b[0], b[1], b[2], b[3]]) ^ c;
        c = CRC[7][(lo & 0xFF) as usize]
            ^ CRC[6][(lo >> 8 & 0xFF) as usize]
            ^ CRC[5][(lo >> 16 & 0xFF) as usize]
            ^ CRC[4][(lo >> 24) as usize]
            ^ CRC[3][b[4] as usize]
            ^ CRC[2][b[5] as usize]
            ^ CRC[1][b[6] as usize]
            ^ CRC[0][b[7] as usize];
    }
    for &b in eights.remainder() {
        c = CRC[0][((c ^ b as u32) & 0xFF) as usize] ^ (c >> 8);
    }
    !c
}

// -----| dates |-----

/// Seconds from 1601 (FILETIMEs) to 1970 (Unix).
pub const UNIX_EPOCH: i64 = 11_644_473_600;

/// An entry's modification time, as its archive says it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Time {
    None,
    /// Seconds since 1601, UTC.
    Utc(i64),
    /// Seconds since 1601 on the clock of whoever made it, which zone that
    /// was isn't known.
    Local(i64),
}

/// A DOS date and time (to 2 seconds) as seconds since 1601. None if it
/// isn't a date.
pub fn from_dos(date: u16, time: u16) -> Option<i64> {
    let (y, m, d) = ((date >> 9) as i64 + 1980, (date >> 5 & 15) as i64, (date & 31) as i64);
    let (h, min, s) = ((time >> 11) as i64, (time >> 5 & 63) as i64, (time & 31) as i64 * 2);
    if !(1..=12).contains(&m) || d == 0 || h > 23 || min > 59 || s > 59 {
        return None;
    }
    // Days since 1970 (Howard Hinnant's days_from_civil).
    let y = if m <= 2 { y - 1 } else { y };
    let yoe = y % 400;
    let doy = (153 * (m + if m > 2 { -3 } else { 9 }) + 2) / 5 + d - 1;
    let days = y / 400 * 146_097 + yoe * 365 + yoe / 4 - yoe / 100 + doy - 719_468;
    Some(days * 86_400 + h * 3600 + min * 60 + s + UNIX_EPOCH)
}

/// Seconds since 1601 as a DOS (date, time), kept within what it can say:
/// 1980 to 2107.
pub fn to_dos(secs: i64) -> (u16, u16) {
    let secs = secs.clamp(UNIX_EPOCH + 315_532_800, UNIX_EPOCH + 4_354_819_198) - UNIX_EPOCH;
    let (days, rem) = (secs / 86_400, secs % 86_400);
    // civil_from_days.
    let z = days + 719_468;
    let (era, doe) = (z / 146_097, z % 146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + if m <= 2 { 1 } else { 0 };
    (
        ((y - 1980) as u16) << 9 | (m as u16) << 5 | d as u16,
        ((rem / 3600) as u16) << 11 | ((rem % 3600 / 60) as u16) << 5 | (rem % 60 / 2) as u16,
    )
}
