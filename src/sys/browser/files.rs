//! The browser's files: unpacked beside the installed one, and put in its
//! place when they're all there.
//!
//! ```text
//! /Program Files/Brave        the installed one
//! /Program Files/Brave.new    the next, being unpacked; whole once it has
//!                             its record (release::Record), written last
//! /Program Files/Brave.old    the last one, while the next takes its place
//! /Program Files/Brave.gone   being deleted
//! ```
//!
//! Only renames change what's installed, so the power can go at any time:
//! `recover` finds one whole browser or none, and finishes.
//!
//! It's in Program Files because containers may read what's there
//! (security/token.rs, `begins_with`). Anywhere else Chromium runs its
//! network process with no sandbox.

use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;
use sha2::{Digest, Sha256};

use super::release::{Hash, Record, SPARE};
use crate::fs::vfs::{FileType, VfsError, VfsFile, VFS};
use crate::sched::kthread::yield_if_slice_used;
use crate::sys::archive::names::safe_path;
use crate::sys::archive::read::{Archive, Failed, Source, Spans};
use crate::vsh::system_api::size_text;

const PROGRAMS: &str = "/Program Files";
pub const DIR: &str = "/Program Files/Brave";
const NEW: &str = "/Program Files/Brave.new";
const OLD: &str = "/Program Files/Brave.old";
const GONE: &str = "/Program Files/Brave.gone";
/// The program, in its folder.
const PROGRAM: &str = "brave.exe";
const RECORD: &str = "veilos-browser.txt";
const PIECE: usize = 256 * 1024;
/// Far more than Brave has (376).
const MOST_FILES: usize = 10_000;

pub fn why(what: &str, path: &str, e: VfsError) -> String {
    match e {
        VfsError::WriteError => format!("{} {}: the disk is full, or can't be written", what, path),
        other => format!("{} {}: {:?}", what, path, other),
    }
}

fn there(path: &str) -> bool {
    VFS.stat(path).is_some()
}

fn record(dir: &str) -> Option<Record> {
    Record::parse(&VFS.read_file(&format!("{}/{}", dir, RECORD)).ok()?)
}

/// The browser VEILOS installed.
pub fn installed() -> Option<Record> {
    record(DIR).filter(|_| there(&format!("{}/{}", DIR, PROGRAM)))
}

/// Is there something in its place that VEILOS didn't put there?
pub fn taken() -> bool {
    there(DIR) && record(DIR).is_none()
}

fn rename(from: &str, to: &str) -> Result<(), String> {
    VFS.rename(from, to).map_err(|e| why("moving", from, e))
}

/// Delete a folder and what's in it, as far as that goes.
fn remove_tree(path: &str) {
    for e in VFS.list_dir(path).unwrap_or_default() {
        if e.name == "." || e.name == ".." {
            continue;
        }
        let child = format!("{}/{}", path, e.name);
        if e.file_type == FileType::Directory {
            remove_tree(&child);
        } else {
            let _ = VFS.delete_file(&child);
        }
        yield_if_slice_used(10);
    }
    if let Err(e) = VFS.delete_file(path) {
        crate::serial_println!("[BROWSER] {} stays: {:?}", path, e);
    }
}

/// Is there anything `clean` would delete?
pub fn leftovers() -> bool {
    [NEW, OLD, GONE].iter().any(|d| there(d))
}

/// Delete what isn't installed.
pub fn clean() {
    for d in [NEW, OLD, GONE] {
        if there(d) {
            remove_tree(d);
        }
    }
}

/// At the start, before any program runs: finish what was being done when
/// VEILOS stopped. What's to be deleted is left to `clean`. Whether a newer
/// one took its place.
pub fn recover() -> bool {
    if record(NEW).is_some() && !taken() {
        return match swap() {
            Ok(()) => true,
            Err(e) => {
                crate::serial_println!("[BROWSER] {}", e);
                false
            }
        };
    }
    if !there(DIR) && record(OLD).is_some() {
        if let Err(e) = rename(OLD, DIR) {
            crate::serial_println!("[BROWSER] {}", e);
        }
    }
    false
}

/// The one unpacked takes the installed one's place.
pub fn swap() -> Result<(), String> {
    if record(NEW).is_none() {
        return Err("what was unpacked isn't whole".into());
    }
    if there(DIR) {
        if there(OLD) {
            remove_tree(OLD);
        }
        rename(DIR, OLD)?;
    }
    if let Err(e) = rename(NEW, DIR) {
        if there(OLD) {
            let _ = rename(OLD, DIR);
        }
        return Err(e);
    }
    settle()
}

fn settle() -> Result<(), String> {
    if crate::fs::block::flush_all() { Ok(()) } else { Err("the disk didn't confirm a write".into()) }
}

/// Take the installed one away.
pub fn remove() -> Result<(), String> {
    if there(GONE) {
        remove_tree(GONE);
    }
    rename(DIR, GONE)?;
    settle()?;
    clean();
    Ok(())
}

/// What uses the installed one: a program's name, or a file.
pub fn in_use() -> Option<String> {
    crate::native::package::in_use(DIR).map(|p| p.1).or_else(|| crate::nt::file::open_under(DIR))
}

// -----| the package |-----

struct Package(VfsFile);

impl Source for Package {
    fn size(&self) -> u64 {
        self.0.len()
    }
    fn read_at(&self, off: u64, buf: &mut [u8]) -> Option<usize> {
        self.0.read_at(off, buf).ok()
    }
}

/// The SHA-256 of the file at `path`; None if `stop` said to.
pub fn hash(path: &str, stop: &dyn Fn() -> bool, progress: &dyn Fn(u64, u64)) -> Result<Option<Hash>, String> {
    let f = VFS.open(path).map_err(|e| why("reading", path, e))?;
    let (mut h, mut buf, mut at) = (Sha256::new(), vec![0u8; PIECE], 0);
    loop {
        let n = f.read_at(at, &mut buf).map_err(|e| why("reading", path, e))?;
        if n == 0 {
            return Ok(Some(h.finalize().into()));
        }
        h.update(&buf[..n]);
        at += n as u64;
        progress(at, f.len());
        yield_if_slice_used(10);
        if stop() {
            return Ok(None);
        }
    }
}

/// Unpack `package` (known to be Brave's) beside the installed one. False if
/// `stop` said to stop.
pub fn unpack(package: &str, record: &Record, stop: &dyn Fn() -> bool, progress: &dyn Fn(u64, u64)) -> Result<bool, String> {
    let src = Package(VFS.open(package).map_err(|e| why("reading", package, e))?);
    let bad = |e: crate::sys::archive::Error| format!("the package {}", e.text());
    let zip = Archive::open(&src).map_err(bad)?;
    let (mut files, mut spans, mut total) = (Vec::new(), Spans::default(), 0u64);
    for e in zip.entries() {
        let e = e.map_err(bad)?;
        spans.add(&e).map_err(bad)?;
        let path = safe_path(&e.name).ok().filter(|p| !p.changed).ok_or_else(|| format!("the package has a file that can't be put anywhere: {}", e.name))?;
        if e.is_dir || path.parts.is_empty() {
            continue;
        }
        if files.len() == MOST_FILES {
            return Err("the package has too many files to be a browser".into());
        }
        total = total.checked_add(e.size).ok_or("the package's list of files is wrong")?;
        files.push((path.parts, e));
    }
    spans.check().map_err(bad)?;
    if !files.iter().any(|f| f.0.len() == 1 && f.0[0].eq_ignore_ascii_case(PROGRAM)) {
        return Err(format!("the package has no {}", PROGRAM));
    }
    if files.iter().any(|f| f.0.len() == 1 && f.0[0].eq_ignore_ascii_case(RECORD)) {
        return Err(format!("the package has a {} of its own", RECORD));
    }
    // Now it's known exactly.
    if let Some(free) = VFS.free_bytes(PROGRAMS).or_else(|| VFS.free_bytes("/")) {
        if free < total + SPARE {
            return Err(format!("the disk is too full: Brave takes {} unpacked, and {} is free", size_text(total + SPARE), size_text(free)));
        }
    }
    if !there(PROGRAMS) {
        VFS.create_dir(PROGRAMS).map_err(|e| why("making", PROGRAMS, e))?;
    }
    VFS.create_dir(NEW).map_err(|e| why("making", NEW, e))?;
    // The system's, so that only administrators change it, also where the
    // files of before ownership are someone's. It goes along with the folder.
    use crate::security::access::{set_owner, Actor, Owner};
    set_owner(Actor::KERNEL, NEW, Owner::System)?;

    let mut done = 0;
    let mut made: Vec<String> = Vec::new();
    for (parts, e) in &files {
        let mut path = String::from(NEW);
        for dir in &parts[..parts.len() - 1] {
            path = format!("{}/{}", path, dir);
            if !made.contains(&path) {
                VFS.create_dir(&path).map_err(|e| why("making", &path, e))?;
                made.push(path.clone());
            }
        }
        path = format!("{}/{}", path, parts[parts.len() - 1]);
        VFS.write_file(&path, &[]).map_err(|e| why("writing", &path, e))?;
        let f = VFS.open(&path).map_err(|e| why("writing", &path, e))?;
        let (mut at, mut buf) = (0u64, Vec::with_capacity(PIECE));
        let mut write = |buf: &mut Vec<u8>| {
            f.write_at(at, buf).map_err(|e| Some(why("writing", &path, e)))?;
            at += buf.len() as u64;
            done += buf.len() as u64;
            buf.clear();
            progress(done, total);
            yield_if_slice_used(10);
            if stop() { Err(None) } else { Ok(()) }
        };
        let r = zip.unpack(e, &mut |b| {
            buf.extend_from_slice(b);
            if buf.len() >= PIECE { write(&mut buf) } else { Ok(()) }
        }).map_err(|f| match f {
            Failed::Archive(a) => Some(format!("{} {}", e.name, a.text())),
            Failed::Out(e) => e,
        }).and_then(|_| write(&mut buf));
        match r {
            Ok(()) => f.sync().map_err(|e| why("writing", &path, e))?,
            Err(None) => return Ok(false),
            Err(Some(e)) => return Err(e),
        }
    }
    // All of it is on the disk before the record says so.
    settle()?;
    let path = format!("{}/{}", NEW, RECORD);
    VFS.write_file(&path, record.text().as_bytes()).map_err(|e| why("writing", &path, e))?;
    settle()?;
    Ok(true)
}
