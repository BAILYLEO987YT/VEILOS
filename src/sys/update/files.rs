//! An update's files: unpacked and checked while the system runs (`prepare`),
//! put in place at the next start (`apply`) and, if the new build doesn't
//! work, taken out again (`roll_back`).
//!
//! Nothing is moved: files are copied, and what is in a file is told by its
//! SHA-256, never by whether it exists. So `apply` and `roll_back` can be
//! stopped anywhere (the power) and simply run again. Everything they need
//! was made and checked by `prepare`, before anything installed changed:
//!
//! ```text
//! /var/update/plan       a line for each file that changes: what to do, the
//!                        old and new SHA-256, its path
//! /var/update/new/N      line N's new contents
//! /var/update/old/N      line N's old contents
//! /boot/<commit>/        the new kernel and its loader
//! ```
//!
//! While the build before a test build is kept, its plan and old/ stay, and
//! the next update uses /var/update/2/ in the same way (`Area`).
//!
//! What is replaced is what UPDATE <disk> replaces (install::mode_for):
//! /etc, /home, /var, /tmp, /net and /config.vsh only get files they lack.
//! Files the new build no longer has are removed only if the last online
//! update put them there and nobody changed them since; those in
//! install::RETIRED, if they are as an older version shipped them.

use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec;
use alloc::vec::Vec;
use sha2::{Digest, Sha256};

use super::bootslot;
use super::journal::DIR;
use super::manifest::{hex, unhex};
use crate::fs::vfs::{FileType, VfsError, VfsFile, VFS};
use crate::sched::kthread::yield_if_slice_used;
use crate::serial_println;
use crate::sys::archive::read::{Archive, Failed, Source};
use crate::sys::install::{mode_for, Mode, RETIRED};

pub type Hash = [u8; 32];

/// Where an update's files are: /var/update, or (1) /var/update/2.
#[derive(Clone, Copy)]
pub struct Area(pub u8);

impl Area {
    fn at(self, name: &str) -> String {
        format!("{}/{}{}", DIR, if self.0 == 0 { "" } else { "2/" }, name)
    }
    fn plan(self) -> String {
        self.at("plan")
    }
    fn new(self) -> String {
        self.at("new")
    }
    fn old(self) -> String {
        self.at("old")
    }
    /// SHIPPED as it was before a test build that can be taken back.
    fn shipped_before(self) -> String {
        self.at("old/shipped")
    }
}

/// The list of the files the last online update brought.
const SHIPPED: &str = "/var/update/shipped";
const LIST: &str = "files.txt";
const PIECE: usize = 256 * 1024;

fn why(what: &str, path: &str, e: VfsError) -> String {
    format!("{} {}: {}", what, path, match e {
        VfsError::WriteError => String::from("the disk is full, or can't be written"),
        other => format!("{:?}", other),
    })
}

/// SHA-256 of an open file's first `len` bytes.
pub fn hash_open(f: &VfsFile, len: u64) -> Result<Sha256, String> {
    let mut h = Sha256::new();
    let mut buf = vec![0u8; PIECE];
    let mut at = 0;
    while at < len {
        let want = ((len - at) as usize).min(PIECE);
        let n = f.read_at(at, &mut buf[..want]).map_err(|e| format!("reading: {:?}", e))?;
        if n == 0 {
            return Err("a file is shorter than it says".into());
        }
        h.update(&buf[..n]);
        at += n as u64;
        yield_if_slice_used(10);
    }
    Ok(h)
}

/// What is in the file at `path`; None if there is none.
fn hash_of(path: &str) -> Result<Option<Hash>, String> {
    match VFS.stat(path) {
        None => return Ok(None),
        Some(s) if s.is_dir => return Err(format!("{} is a folder", path)),
        _ => {}
    }
    let f = VFS.open(path).map_err(|e| why("opening", path, e))?;
    let h = hash_open(&f, f.len()).map_err(|e| format!("{}: {}", path, e))?;
    Ok(Some(h.finalize().into()))
}

/// Read a file that must hold what `hash` says.
fn read_checked(path: &str, hash: &Hash) -> Result<Vec<u8>, String> {
    let data = VFS.read_file(path).map_err(|e| why("reading", path, e))?;
    if Hash::from(Sha256::digest(&data)) != *hash {
        return Err(format!("{} isn't what it should be", path));
    }
    Ok(data)
}

fn make_dirs(path: &str) -> Result<(), String> {
    let mut at = 0;
    while let Some(i) = path[at + 1..].find('/') {
        at += 1 + i;
        let dir = &path[..at];
        if VFS.stat(dir).is_none() {
            VFS.create_dir(dir).map_err(|e| why("making", dir, e))?;
        }
    }
    Ok(())
}

/// Delete a folder and everything in it. What can't be stays, and is said.
pub fn remove_tree(path: &str) {
    let Ok(list) = VFS.list_dir(path) else { return };
    for e in list {
        let child = format!("{}/{}", path, e.name);
        match e.file_type {
            FileType::Directory => remove_tree(&child),
            FileType::File => {
                let _ = VFS.delete_file(&child);
            }
        }
        yield_if_slice_used(10);
    }
    if let Err(e) = VFS.delete_file(path) {
        serial_println!("[UPDATE] {} stays: {:?}", path, e);
    }
}

// -----| lists |-----

#[derive(Clone, Copy, PartialEq, Debug)]
enum Do {
    Replace,
    Add,
    Remove,
}

struct Step {
    what: Do,
    old: Hash,
    new: Hash,
    path: String,
}

fn plan_text(plan: &[Step]) -> String {
    let mut t = String::new();
    for s in plan {
        let c = match s.what { Do::Replace => 'R', Do::Add => 'A', Do::Remove => 'D' };
        t.push_str(&format!("{} {} {} {}\n", c, hex(&s.old), hex(&s.new), s.path));
    }
    t
}

fn load_plan(area: Area, hash: &Hash) -> Result<Vec<Step>, String> {
    let bytes = read_checked(&area.plan(), hash)?;
    let text = core::str::from_utf8(&bytes).map_err(|_| "the update's plan is damaged")?;
    text.lines().map(|l| {
        let mut f = l.splitn(4, ' ');
        let what = match f.next()? { "R" => Do::Replace, "A" => Do::Add, "D" => Do::Remove, _ => return None };
        Some(Step { what, old: unhex(f.next()?)?, new: unhex(f.next()?)?, path: f.next()?.into() })
    }).collect::<Option<Vec<_>>>().ok_or_else(|| "the update's plan is damaged".into())
}

/// files.txt: "SHA256 SIZE NAME" a line, NAME as in the package.
fn parse_list(text: &str) -> Option<Vec<(Hash, u64, String)>> {
    text.lines().filter(|l| !l.is_empty()).map(|l| {
        let mut f = l.splitn(3, ' ');
        Some((unhex(f.next()?)?, f.next()?.parse().ok()?, f.next()?.to_string()))
    }).collect()
}

/// Where the package's `root/...` goes, if it is a path an update may write.
fn target(name: &str) -> Option<String> {
    let path = name.strip_prefix("root")?;
    let ok = path.starts_with('/')
        && path.len() > 1
        && crate::fs::vfs::clean_path(path) == path
        && !path.contains([':', '\n', '\r'])
        && ![DIR, bootslot::SLOTS].iter().any(|d| path.len() >= d.len() && path.is_char_boundary(d.len()) && path[..d.len()].eq_ignore_ascii_case(d));
    ok.then(|| path.to_string())
}

fn mode(path: &str) -> Mode {
    mode_for(path[1..].split('/').next().unwrap_or(""))
}

// -----| prepare |-----

struct Package(VfsFile);

impl Source for Package {
    fn size(&self) -> u64 {
        self.0.len()
    }
    fn read_at(&self, off: u64, buf: &mut [u8]) -> Option<usize> {
        self.0.read_at(off, buf).ok()
    }
}

/// Unpack the package (its own hash checked already) and make backups.
/// Changes nothing installed. The plan's hash.
pub fn prepare(area: Area, package: &str, slot: &str, stop: &dyn Fn() -> bool, progress: &dyn Fn(u64, u64)) -> Result<Hash, String> {
    let src = Package(VFS.open(package).map_err(|e| why("opening", package, e))?);
    let bad = |e: crate::sys::archive::Error| format!("the update's package can't be read ({:?})", e);
    let zip = Archive::open(&src).map_err(bad)?;
    let mut entries = Vec::new();
    for e in zip.entries() {
        let e = e.map_err(bad)?;
        if !e.is_dir {
            entries.push(e);
        }
    }
    let unpack = |name: &str, size: u64, out: &mut dyn FnMut(&[u8]) -> Result<(), String>| -> Result<(), String> {
        let e = entries.iter().find(|e| e.name == name).ok_or_else(|| format!("the update's package lacks {}", name))?;
        if e.size > size {
            return Err(format!("the update's {} is larger than its list says", name));
        }
        zip.unpack(e, out).map_err(|f| match f {
            Failed::Archive(a) => bad(a),
            Failed::Out(s) => s,
        })
    };
    let mut list = Vec::new();
    unpack(LIST, 1 << 20, &mut |b| {
        list.extend_from_slice(b);
        Ok(())
    })?;
    let list_text = String::from_utf8(list).map_err(|_| "the update's list of files isn't text")?;
    let files = parse_list(&list_text).ok_or("the update's list of files can't be read")?;
    let total: u64 = files.iter().map(|f| f.1).sum();

    let (new, old) = (area.new(), area.old());
    for d in [&new, &old, &bootslot::dir(slot)] {
        remove_tree(d);
        make_dirs(&format!("{}/x", d))?;
    }
    // Unpack to a file, checking it against the list.
    let to_file = |name: &str, hash: &Hash, size: u64, path: &str| -> Result<(), String> {
        VFS.write_file(path, &[]).map_err(|e| why("writing", path, e))?;
        let f = VFS.open(path).map_err(|e| why("opening", path, e))?;
        let (mut at, mut buf) = (0u64, Vec::with_capacity(PIECE));
        unpack(name, size, &mut |b| {
            buf.extend_from_slice(b);
            if buf.len() >= PIECE {
                f.write_at(at, &buf).map_err(|e| why("writing", path, e))?;
                at += buf.len() as u64;
                buf.clear();
                yield_if_slice_used(10);
                if stop() {
                    return Err("stopped".into());
                }
            }
            Ok(())
        })?;
        f.write_at(at, &buf).map_err(|e| why("writing", path, e))?;
        f.sync().map_err(|e| why("writing", path, e))?;
        // What the disk has, not what was sent to it.
        let got: Hash = hash_open(&f, f.len())?.finalize().into();
        if got != *hash {
            return Err(format!("{} in the update isn't what its list says", name));
        }
        Ok(())
    };

    let (mut plan, mut done) = (Vec::<Step>::new(), 0u64);
    let mut boot = 0;
    for (hash, size, name) in &files {
        if stop() {
            return Err("stopped".into());
        }
        progress(done, total);
        done += size;
        if let Some(part) = name.strip_prefix("boot/") {
            if part != bootslot::KERNEL && part != bootslot::LOADER {
                return Err(format!("the update has a {} this VEILOS doesn't know", name));
            }
            to_file(name, hash, *size, &format!("{}/{}", bootslot::dir(slot), part))?;
            boot += 1;
            continue;
        }
        let path = target(name).ok_or_else(|| format!("the update has a file that can't be put anywhere: {}", name))?;
        // The accounts and who owns what, and what is this PC's alone: not even
        // where they are missing (a damaged one is for the next start to mend
        // from its copy).
        if crate::sys::install::stays_here(&path) || crate::sys::install::its_own(&path) {
            serial_println!("[UPDATE] {} is left as it is", path);
            continue;
        }
        let now = hash_of(&path)?;
        let what = match now {
            Some(h) if h == *hash => continue,
            Some(_) if mode(&path) == Mode::MissingOnly => continue,
            Some(_) => Do::Replace,
            None => Do::Add,
        };
        let n = plan.len();
        to_file(name, hash, *size, &format!("{}/{}", new, n))?;
        if let Some(h) = now {
            back_up(&old, &path, &h, n)?;
        }
        plan.push(Step { what, old: now.unwrap_or_default(), new: *hash, path });
    }
    if boot != 2 {
        return Err("the update has no kernel".into());
    }
    // What the last online update brought and this build lacks.
    let before = VFS.read_file(SHIPPED).ok().and_then(|b| String::from_utf8(b).ok()).and_then(|t| parse_list(&t)).unwrap_or_default();
    for (hash, _, name) in before {
        let Some(path) = target(&name) else { continue };
        if mode(&path) != Mode::Replace || files.iter().any(|f| f.2.eq_ignore_ascii_case(&name)) || hash_of(&path)? != Some(hash) {
            continue;
        }
        back_up(&old, &path, &hash, plan.len())?;
        plan.push(Step { what: Do::Remove, old: hash, new: [0; 32], path });
    }
    // And what no version ships any more, wherever this disk got it.
    for (path, hash) in RETIRED {
        let Some(hash) = unhex(hash) else { continue };
        let in_update = files.iter().any(|f| target(&f.2).is_some_and(|p| p.eq_ignore_ascii_case(path)));
        if in_update || hash_of(path).ok().flatten() != Some(hash) {
            continue;
        }
        back_up(&old, path, &hash, plan.len())?;
        plan.push(Step { what: Do::Remove, old: hash, new: [0; 32], path: path.into() });
    }
    let text = plan_text(&plan);
    VFS.write_file(&format!("{}/shipped", new), list_text.as_bytes()).map_err(|e| why("writing", &new, e))?;
    VFS.write_file(&area.plan(), text.as_bytes()).map_err(|e| why("writing", &area.plan(), e))?;
    if !crate::fs::block::flush_all() {
        return Err("the disk didn't confirm a write".into());
    }
    serial_println!("[UPDATE] prepared: {} of {} files change", plan.len(), files.len() - 2);
    Ok(Sha256::digest(text.as_bytes()).into())
}

fn back_up(old: &str, path: &str, hash: &Hash, n: usize) -> Result<(), String> {
    let copy = format!("{}/{}", old, n);
    let data = read_checked(path, hash)?;
    VFS.write_file(&copy, &data).map_err(|e| why("writing", &copy, e))?;
    if hash_of(&copy)? != Some(*hash) {
        return Err(format!("the copy of {} isn't right", path));
    }
    Ok(())
}

// -----| apply and roll back |-----

/// Put the new files in place. Can be run again after being stopped.
pub fn apply(area: Area, plan: &Hash) -> Result<usize, String> {
    let plan = load_plan(area, plan)?;
    let (new_dir, old_dir) = (area.new(), area.old());
    // Look at everything before touching anything: a file changed since
    // `prepare` has no backup.
    let mut largest = 0;
    for (n, s) in plan.iter().enumerate() {
        let now = hash_of(&s.path)?;
        let known = match s.what {
            Do::Replace => now.is_none() || now == Some(s.old) || now == Some(s.new) || hash_of(&format!("{}/{}", old_dir, n))? == Some(s.old),
            Do::Add | Do::Remove => true,
        };
        if !known {
            return Err(format!("the backup of {} is damaged", s.path));
        }
        if s.what != Do::Remove {
            let new = format!("{}/{}", new_dir, n);
            if hash_of(&new)? != Some(s.new) {
                return Err(format!("the new {} is damaged on the disk", s.path));
            }
            largest = largest.max(VFS.stat(&new).map_or(0, |f| f.size));
        }
    }
    if let Some(free) = VFS.free_bytes("/") {
        if free < largest * 2 + (4 << 20) {
            return Err("the disk is too full to put the update in place".into());
        }
    }
    for (n, s) in plan.iter().enumerate() {
        match s.what {
            Do::Remove => {
                if hash_of(&s.path)? == Some(s.old) {
                    VFS.delete_file(&s.path).map_err(|e| why("removing", &s.path, e))?;
                }
            }
            Do::Add | Do::Replace => {
                let now = hash_of(&s.path)?;
                if now == Some(s.new) || (now.is_some() && mode(&s.path) == Mode::MissingOnly) {
                    continue;
                }
                let data = read_checked(&format!("{}/{}", new_dir, n), &s.new)?;
                make_dirs(&s.path)?;
                VFS.write_file(&s.path, &data).map_err(|e| why("writing", &s.path, e))?;
            }
        }
    }
    if !crate::fs::block::flush_all() {
        return Err("the disk didn't confirm a write".into());
    }
    for s in &plan {
        if s.what == Do::Replace && hash_of(&s.path)? != Some(s.new) {
            return Err(format!("{} didn't take the change", s.path));
        }
    }
    Ok(plan.len())
}

/// Put the old files back. Goes on past a file it can't, and says which.
/// Can be run again.
pub fn roll_back(area: Area, plan: &Hash) -> Result<usize, String> {
    let plan = load_plan(area, plan)?;
    let old_dir = area.old();
    // The new files aren't needed any more, and their room may be.
    remove_tree(&area.new());
    let mut wrong = Vec::new();
    let mut count = 0;
    for (n, s) in plan.iter().enumerate() {
        let one = || -> Result<bool, String> {
            // A file that can't be read is as good as one not there.
            let now = hash_of(&s.path).unwrap_or(None);
            match s.what {
                Do::Add => {
                    if now != Some(s.new) {
                        return Ok(false);
                    }
                    VFS.delete_file(&s.path).map_err(|e| why("removing", &s.path, e))?;
                }
                Do::Replace | Do::Remove => {
                    if now == Some(s.old) {
                        return Ok(false);
                    }
                    let data = read_checked(&format!("{}/{}", old_dir, n), &s.old)?;
                    if VFS.write_file(&s.path, &data).is_err() {
                        // No room for both: what's there is wrong anyway,
                        // and the backup stays until all is done.
                        let _ = VFS.delete_file(&s.path);
                        VFS.write_file(&s.path, &data).map_err(|e| why("writing", &s.path, e))?;
                    }
                    if hash_of(&s.path)? != Some(s.old) {
                        return Err(format!("{} didn't take the change", s.path));
                    }
                }
            }
            Ok(true)
        };
        match one() {
            Ok(changed) => count += changed as usize,
            Err(e) => {
                serial_println!("[UPDATE] putting back: {}", e);
                wrong.push(e);
            }
        }
    }
    if !crate::fs::block::flush_all() {
        wrong.push("the disk didn't confirm a write".into());
    }
    match wrong.first() {
        None => Ok(count),
        Some(e) => Err(format!("{} file(s) couldn't be put back; the first: {}", wrong.len(), e)),
    }
}

/// The new build works: keep its list for the next update.
pub fn keep_list(area: Area) {
    if let Ok(b) = VFS.read_file(&format!("{}/shipped", area.new())) {
        let _ = VFS.write_file(SHIPPED, &b);
    }
}

/// Before `keep_list`, for a build that can be taken back: the list as it is
/// (empty: there is none).
pub fn save_list(area: Area) -> Result<(), String> {
    let (list, to) = (VFS.read_file(SHIPPED).unwrap_or_default(), area.shipped_before());
    VFS.write_file(&to, &list).map_err(|e| why("writing", &to, e))
}

/// A build was taken back: the list from before it.
pub fn restore_list(area: Area) {
    match VFS.read_file(&area.shipped_before()) {
        Ok(b) if !b.is_empty() => {
            let _ = VFS.write_file(SHIPPED, &b);
        }
        Ok(_) if VFS.stat(SHIPPED).is_some() => {
            let _ = VFS.delete_file(SHIPPED);
        }
        _ => {}
    }
}

/// What isn't needed once the new build is in place: all but what takes it
/// back.
pub fn clear_new(area: Area) {
    remove_tree(&area.new());
    remove_package();
}

/// Everything an update left but its state and the list of its files.
pub fn clear(area: Area) {
    remove_area(area);
    remove_package();
}

/// The same, but for the package: that may be another update's.
pub fn remove_area(area: Area) {
    remove_tree(&area.new());
    remove_tree(&area.old());
    if VFS.stat(&area.plan()).is_some() {
        let _ = VFS.delete_file(&area.plan());
    }
    if area.0 != 0 {
        remove_tree(area.at("").trim_end_matches('/'));
    }
}

fn remove_package() {
    if VFS.stat(super::PACKAGE).is_some() {
        let _ = VFS.delete_file(super::PACKAGE);
    }
}
