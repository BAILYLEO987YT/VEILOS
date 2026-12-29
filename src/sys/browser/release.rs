//! What Brave's releases are called, and what VEILOS keeps about the one it
//! installed. Only text here: everything comes from the network or the disk.

use alloc::format;
use alloc::string::String;

/// "1.101.68".
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Version(pub u32, pub u32, pub u32);

impl core::fmt::Display for Version {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        write!(f, "{}.{}.{}", self.0, self.1, self.2)
    }
}

impl Version {
    pub fn parse(s: &str) -> Option<Version> {
        let mut it = s.split('.').map(|p| {
            // One way to write each, as it becomes part of an address.
            let plain = p.bytes().all(|b| b.is_ascii_digit()) && (p == "0" || !p.starts_with('0'));
            if plain { p.parse::<u32>().ok() } else { None }
        });
        let v = Version(it.next()??, it.next()??, it.next()??);
        it.next().is_none().then_some(v)
    }

    /// Its Windows package.
    pub fn package(self) -> String {
        format!("brave-v{}-win32-x64.zip", self)
    }

    /// Where a file of its release is, under `base` (".../releases/").
    pub fn address(self, base: &str, file: &str) -> String {
        format!("{}download/v{}/{}", base, self, file)
    }

    /// The version whose page "BASElatest" leads to: "BASEtag/v1.101.68".
    pub fn from_page(base: &str, page: &str) -> Option<Version> {
        Version::parse(page.strip_prefix(base)?.strip_prefix("tag/v")?)
    }
}

pub type Hash = [u8; 32];

fn unhex(s: &str) -> Option<Hash> {
    if s.len() != 64 || !s.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let mut h = [0; 32];
    for (i, b) in h.iter_mut().enumerate() {
        *b = u8::from_str_radix(&s[2 * i..2 * i + 2], 16).ok()?;
    }
    Some(h)
}

/// A .sha256 file, "HASH  NAME": the hash, if it's of the file `name`. The
/// name has the version in it, and is signed with the hash: a signed older
/// release can't be passed off as this one.
pub fn checksum(text: &[u8], name: &str) -> Option<Hash> {
    let line = core::str::from_utf8(text).ok()?.trim_end();
    let (hash, of) = line.split_once(' ')?;
    // " NAME", or "*NAME" for one read as bytes.
    let of = of.strip_prefix([' ', '*'])?;
    (of == name).then(|| unhex(hash))?
}

/// What was installed: kept in its folder, and written last, so that a
/// folder with one is whole.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Record {
    pub version: Version,
    /// Unix time, or 0.
    pub installed: u64,
}

const HEAD: &str = "VEILOS browser 1";

impl Record {
    pub fn text(&self) -> String {
        format!("{}\nversion={}\ninstalled={}\nend\n", HEAD, self.version, self.installed)
    }

    pub fn parse(text: &[u8]) -> Option<Record> {
        let mut l = core::str::from_utf8(text).ok()?.lines();
        if l.next()? != HEAD {
            return None;
        }
        let version = Version::parse(l.next()?.strip_prefix("version=")?)?;
        let installed = l.next()?.strip_prefix("installed=")?.parse().ok()?;
        (l.next()? == "end").then_some(Record { version, installed })
    }
}

/// When Brave's site was last asked, and the newest version it had.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Asked {
    pub when: u64,
    pub newest: Version,
}

impl Asked {
    pub fn text(&self) -> String {
        format!("{} {}\n", self.when, self.newest)
    }

    pub fn parse(text: &[u8]) -> Option<Asked> {
        let (when, newest) = core::str::from_utf8(text).ok()?.trim_end().split_once(' ')?;
        Some(Asked { when: when.parse().ok()?, newest: Version::parse(newest)? })
    }
}

/// Room for a package of `size` bytes, what's in it, and some more. What is
/// in it is only known once it's here: 1.101.68 unpacks to 2.18 times its
/// size.
pub fn room_for(size: u64) -> u64 {
    size.saturating_mul(13) / 4 + SPARE
}

/// Left free on the disk for everything else.
pub const SPARE: u64 = 64 << 20;
