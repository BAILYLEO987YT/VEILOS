//! Files that must not be lost to a damaged disk: the accounts and who owns
//! what. Each is written twice, one after the other, with a checksum, so
//! that whatever happens to one there is the other. Reading says plainly
//! when neither is as it was written: that must not be taken for a new
//! install, nor written over.

use alloc::format;
use alloc::string::String;

use crate::fs::vfs::{VfsError, VFS};

const CRC: &str = "@crc=";

pub struct Kept {
    pub path: &'static str,
    /// The second copy.
    pub copy: &'static str,
    /// Is this whole text the file's? Asked of one without a checksum (from
    /// a build before there was one, or written by hand).
    pub whole: fn(&str) -> bool,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Found {
    Text(String),
    /// The file is damaged or gone; this is its copy.
    Copy(String),
    /// Neither was ever written.
    Nothing,
    /// There was one, and neither can be relied on.
    Damaged,
}

/// `text` with its checksum, on the line after the first: a file cut short
/// anywhere then still says it isn't whole.
pub fn seal(text: &str) -> String {
    let at = text.find('\n').map_or(text.len(), |i| i + 1);
    let (first, rest) = text.split_at(at);
    format!("{first}{CRC}{:08x}\n{rest}", crate::fs::journal::crc32(text.as_bytes()))
}

/// The text of a file, if it is as it was written.
pub fn open(bytes: &[u8], whole: fn(&str) -> bool) -> Option<String> {
    let text = core::str::from_utf8(bytes).ok()?;
    let sealed = text.split_once('\n').and_then(|(first, rest)| Some((first, rest.strip_prefix(CRC)?)));
    let Some((first, rest)) = sealed else {
        // Written whole, it ends its last line. A checksum in the first is
        // one whose line break was damaged.
        let first = text.lines().next().unwrap_or("");
        return (text.ends_with('\n') && !first.contains(CRC) && whole(text)).then(|| String::from(text));
    };
    let (crc, rest) = rest.split_once('\n')?;
    let text = format!("{first}\n{rest}");
    (crc == format!("{:08x}", crate::fs::journal::crc32(text.as_bytes()))).then_some(text)
}

impl Kept {
    pub fn read(&self) -> Found {
        let file = VFS.read_file(self.path);
        if let Some(t) = file.as_ref().ok().and_then(|b| open(b, self.whole)) {
            return Found::Text(t);
        }
        let copy = VFS.read_file(self.copy);
        let gone = |r: &Result<_, VfsError>| matches!(r, Err(VfsError::FileNotFound));
        if gone(&file) && gone(&copy) {
            return Found::Nothing;
        }
        crate::serial_println!("[KEPT] {} is {}", self.path, if gone(&file) { "gone" } else { "damaged" });
        match copy.ok().and_then(|b| open(&b, self.whole)) {
            Some(t) => {
                crate::serial_println!("[KEPT] {} is whole: used", self.copy);
                Found::Copy(t)
            }
            None => {
                crate::serial_println!("[KEPT] {} can't be used either", self.copy);
                Found::Damaged
            }
        }
    }

    /// Keep what is there now, damaged, beside it (`.bad`) before it's
    /// written over. False if some of it couldn't be read or kept.
    pub fn set_aside(&self) -> bool {
        [self.path, self.copy].iter().all(|p| match VFS.read_file(p) {
            Ok(b) if open(&b, self.whole).is_some() => true,
            Ok(b) => VFS.write_file(&format!("{p}.bad"), &b).is_ok(),
            Err(e) => matches!(e, VfsError::FileNotFound),
        })
    }

    /// Write both. The second only once the first is written: one of them is
    /// always whole.
    pub fn write(&self, text: &str) {
        let text = seal(text);
        for p in [self.path, self.copy] {
            if let Err(e) = VFS.write_file(p, text.as_bytes()) {
                crate::serial_println!("[KEPT] {} could not be written: {:?}", p, e);
                return;
            }
        }
    }
}
