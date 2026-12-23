//! Making and unpacking zips (sys::archive has the format): what the
//! context menus, the zip window (userland::zip_viewer) and the terminal's
//! ZIP and UNZIP start. Each is a Task on file_ops's worker thread, with its
//! progress card and Cancel, done as the person who started it.
//!
//! Extracting goes through the archive's list twice. The first time nothing
//! is written: the whole archive is refused if one name in it leads out of
//! the folder, if entries overlap (a zip bomb), or if what it unpacks to
//! doesn't fit. The second time each file is unpacked, a piece at a time,
//! and deleted again if its contents turn out damaged. No entry can make
//! more than the size it was counted with.
//!
//! A name already taken is kept both, "name (2)", as when copying; a
//! top-level folder as a whole, so what's extracted never mixes with what
//! was there. Only UNZIP -O merges and replaces.

use alloc::collections::{BTreeMap, BTreeSet};
use alloc::format;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec;
use alloc::vec::Vec;

use crate::fs::vfs::{FileType, VfsError, VfsFile, VFS};
use crate::gui::desktop::{ContextAction, ContextMenuItem, NotifCategory};
use crate::gui::file_ops::{self, access, free_name, name_of, swap_in, unwritable, Fail, Job, Note, Task};
use crate::security::access::{note_created, user_may_quiet, Op};
use crate::sys::archive::read::{Archive, Entry, Failed, Source, Spans};
use crate::sys::archive::write::{self, Stamp, Writer};
use crate::sys::archive::{names, to_dos, Error, Time};
use crate::userland::apps::{human_size, join_in, parent_dir};

/// Bytes written at a time.
const CHUNK: usize = 256 * 1024;
/// The largest file (FAT's limit; the other file systems are read-only).
const MAX_FILE: u64 = u32::MAX as u64;
/// Filesystems without partial reads (NTFS, exFAT) hold an open file in
/// memory: no larger one is opened there.
const MAX_WHOLE: u64 = 32 << 20;
/// An archive that unpacks to more than BOMB_SIZE and over BOMB_RATIO times
/// its own size may take half of the free space, not all of it.
const BOMB_RATIO: u64 = 100;
const BOMB_SIZE: u64 = 64 << 20;
/// How many problems the terminal lists.
const MAX_PROBLEMS: usize = 10;
/// The memory for the names of top-level folders, in bytes.
const MAX_TOPS: usize = 4 << 20;

// -----| files, as sys::archive reads them |-----

/// Open `path` to read a piece at a time, or say why not (after its name).
fn open_large(path: &str) -> Result<VfsFile, String> {
    let size = VFS.stat(path).map_or(0, |s| s.size);
    if size > MAX_WHOLE {
        let volume = VFS
            .volumes()
            .into_iter()
            .filter(|v| v.path == "/" || file_ops::within(path, &v.path))
            .max_by_key(|v| v.path.len());
        if let Some(v) = volume.filter(|v| !v.fs.starts_with("FAT")) {
            return Err(format!(
                "is too large to open where it is: on {} disks VEILOS opens files up to {}. Copy it to another disk first",
                v.fs,
                human_size(MAX_WHOLE)
            ));
        }
    }
    VFS.open(path).map_err(|e| String::from(match e {
        VfsError::FileNotFound => "isn't there",
        VfsError::IsDirectory => "is a folder",
        _ => "couldn't be read",
    }))
}

/// An archive being read; for a job, only until it's cancelled.
pub struct ZipFile<'j> {
    file: VfsFile,
    job: Option<&'j Job>,
}

impl ZipFile<'_> {
    /// `path`, for reading without a job.
    pub fn open(path: &str) -> Result<ZipFile<'static>, String> {
        Ok(ZipFile { file: open_large(path)?, job: None })
    }
}

impl Source for ZipFile<'_> {
    fn size(&self) -> u64 {
        self.file.len()
    }
    fn read_at(&self, off: u64, buf: &mut [u8]) -> Option<usize> {
        // Data can go on without unpacking to anything: Cancel works here
        // too.
        match self.job {
            Some(job) => {
                if job.advance(0) {
                    return None;
                }
            }
            None => crate::sched::kthread::yield_if_slice_used(4),
        }
        self.file.read_at(off, buf).ok()
    }
}

/// An entry's time as a FILETIME, 0 if it doesn't say. One without a zone
/// is taken as local time here.
pub fn filetime(t: Time) -> i64 {
    let secs = match t {
        Time::None => 0,
        Time::Utc(s) => s,
        Time::Local(s) => crate::sys::timezone::local_to_utc(s),
    };
    secs.max(0).saturating_mul(10_000_000)
}

/// A FILETIME for a zip; now, if there's none.
fn stamp(filetime: i64) -> Stamp {
    let utc = if filetime > 0 {
        filetime / 10_000_000
    } else {
        crate::sys::timezone::utc_from_rtc(&crate::vsh::shell::rtc_now()) + crate::sys::archive::UNIX_EPOCH
    };
    Stamp { dos: to_dos(crate::sys::timezone::utc_to_local(utc)), utc }
}

// -----| how it went |-----

/// What a job did, for its report.
#[derive(Default)]
struct Tally {
    files: u64,
    folders: u64,
    failed: u64,
    /// Names with something in them that can't be in a name here.
    renamed: u64,
    cancelled: bool,
    problems: Vec<(&'static str, String)>,
}

impl Tally {
    fn problem(&mut self, title: &'static str, text: String) {
        if self.problems.len() < MAX_PROBLEMS {
            self.problems.push((title, text));
        }
    }

    /// `f` for one file: false if the whole job stops.
    fn failed(&mut self, f: Fail) -> bool {
        match f {
            Fail::Cancelled => {
                self.cancelled = true;
                false
            }
            Fail::Problem(title, text) => {
                self.failed += 1;
                self.problem(title, text);
                true
            }
        }
    }

    /// "3 files and 1 folder".
    fn count(&self) -> String {
        let n = |n: u64, one: &str| format!("{} {}{}", n, one, if n == 1 { "" } else { "s" });
        match (self.files, self.folders) {
            (f, 0) => n(f, "file"),
            (0, d) => n(d, "folder"),
            (f, d) => format!("{} and {}", n(f, "file"), n(d, "folder")),
        }
    }

    /// The report: `verb` done ("Extracted") to `place` ("to docs"). For
    /// the terminal, its lines; else notifications.
    fn say(self, title: &'static str, verb: &str, place: &str, terminal: bool) -> Vec<Note> {
        let nothing = self.files + self.folders == 0;
        let mut text = if self.cancelled {
            format!("Cancelled: {} {} {}", verb.to_ascii_lowercase(), self.count(), place)
        } else if nothing && self.failed > 0 {
            format!("Nothing was {}", verb.to_ascii_lowercase())
        } else {
            format!("{} {} {}", verb, self.count(), place)
        };
        if self.failed > 0 {
            text.push_str(&format!("; {} could not be", self.failed));
        }
        if self.renamed > 0 {
            text.push_str(&format!("; {} with characters a name can't have here, now _", self.renamed));
        }
        let kind = if self.cancelled {
            NotifCategory::Info
        } else if self.failed > 0 {
            NotifCategory::Warning
        } else {
            NotifCategory::Success
        };
        let more = self.failed.saturating_sub(self.problems.len() as u64);
        if terminal {
            let mut lines: Vec<String> = self.problems.into_iter().map(|(_, t)| format!("  {}", t)).collect();
            if more > 0 {
                lines.push(format!("  and {} more", more));
            }
            lines.push(text);
            return tell_terminal(lines);
        }
        // As a copy says it: the first problem, then how it went.
        let mut notes: Vec<Note> = self.problems.into_iter().take(1).map(|(t, p)| (NotifCategory::Warning, t, p)).collect();
        notes.push((kind, title, text));
        notes
    }
}

/// The report goes to the terminal: no notifications. In the log too, as
/// they would be (file_ops).
fn tell_terminal(lines: Vec<String>) -> Vec<Note> {
    for l in &lines {
        crate::serial_println!("[FILES] {}", l);
    }
    crate::task::terminal::show_later(lines);
    Vec::new()
}

/// The job didn't start on any file: why.
fn refused(title: &'static str, why: String, terminal: bool) -> Vec<Note> {
    if terminal {
        return tell_terminal(vec![why]);
    }
    vec![(NotifCategory::Warning, title, why)]
}

// -----| extracting |-----

/// The folder extracted into.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Into {
    /// One that's there.
    Existing,
    /// Made if it isn't there.
    Wanted,
    /// A new one; "name (2)" if there's something of its name.
    New,
}

/// Some of an archive: the entries named in one of its folders.
pub struct Only {
    /// That folder, from the top ([]: the top itself), left out of the
    /// paths made.
    pub base: Vec<String>,
    /// What's extracted from it, with everything in it.
    pub names: BTreeSet<String>,
}

impl Only {
    /// Where the entry at `path` goes; None: not one of these.
    fn place<'p>(&self, path: &'p [String]) -> Option<&'p [String]> {
        let rest = path.strip_prefix(&self.base[..])?;
        self.names.contains(rest.first()?).then_some(rest)
    }
}

pub struct Extract {
    pub archive: String,
    pub dest: String,
    pub into: Into,
    pub only: Option<Only>,
    /// Files there already are replaced and folders merged, rather than
    /// both kept.
    pub replace: bool,
    /// Unpack everything and keep nothing: is it all right?
    pub test: bool,
    /// The terminal asked: it gets the report.
    pub terminal: bool,
}

impl Extract {
    pub fn new(archive: String, dest: String, into: Into) -> Extract {
        Extract { archive, dest, into, only: None, replace: false, test: false, terminal: false }
    }

    pub fn start(self) {
        let dest = self.dest.clone();
        file_ops::start_task(Arc::new(self), dest);
    }

    /// The path the entry goes to, inside the folder: None if it isn't
    /// asked for. Err: the archive isn't safe.
    fn place(&self, e: &Entry) -> Result<Option<(Vec<String>, bool)>, String> {
        let path = names::safe_path(&e.name).map_err(|f| match f {
            names::Fault::Escapes => format!(
                "{} isn't safe to extract: \"{}\" in it leads out of the folder. Nothing was extracted",
                name_of(&self.archive),
                shorten(&e.name)
            ),
            names::Fault::TooLong => format!(
                "{} can't be extracted: the path \"{}\" in it is too long. Nothing was extracted",
                name_of(&self.archive),
                shorten(&e.name)
            ),
        })?;
        Ok(match &self.only {
            None => Some((path.parts, path.changed)),
            Some(o) => o.place(&path.parts).map(|p| (Vec::from(p), path.changed)),
        })
    }

    fn work(&self, job: &Job, t: &mut Tally) -> Result<String, String> {
        let p = job.permit();
        let name = name_of(&self.archive);
        if !p.may(&self.archive, Op::Read) {
            return Err(format!("You can't open {}", self.archive));
        }
        let wrong = |e: Error| format!("{} {}", name, e.text());
        let src = ZipFile { file: open_large(&self.archive).map_err(|e| format!("{} {}", name, e))?, job: Some(job) };
        let archive = Archive::open(&src).map_err(wrong)?;

        // Once through the list, writing nothing.
        let mut spans = Spans::default();
        let (mut files, mut bytes, mut need, mut any) = (0u64, 0u64, 0u64, false);
        for e in archive.entries() {
            let e = match e {
                Ok(e) => e,
                Err(_) if job.cancelled() => break,
                Err(e) => return Err(wrong(e)),
            };
            spans.add(&e).map_err(wrong)?;
            if self.place(&e)?.is_none() {
                continue;
            }
            any = true;
            // Files take whole clusters, and each a line in its folder.
            need = need.saturating_add(64);
            if !e.is_dir && e.unsupported().is_none() {
                files += 1;
                bytes = bytes.saturating_add(e.size);
                need = need.saturating_add(e.size.div_ceil(4096).saturating_mul(4096));
            }
        }
        if job.cancelled() {
            t.cancelled = true;
            return Ok(self.dest.clone());
        }
        spans.check().map_err(wrong)?;
        if !any {
            return Err(format!("{} has nothing in it", name));
        }
        if !self.test {
            self.check_room(src.size(), bytes, need)?;
        }
        job.begin(files, bytes);

        let (dest, made) = if self.test { (String::new(), false) } else { self.make_dest(job)? };
        let mut to = Target { x: self, job, dest: &dest, tops: BTreeMap::new(), tops_size: 0, made: String::new(), buf: Vec::new() };
        let mut left = bytes;
        for e in archive.entries() {
            if job.cancelled() {
                t.cancelled = true;
                break;
            }
            // The file can change under us: every check is made again.
            let e = match e {
                Ok(e) => e,
                Err(_) if job.cancelled() => continue,
                Err(e) => return Err(wrong(e)),
            };
            let Some((path, changed)) = self.place(&e)? else { continue };
            if path.is_empty() {
                continue;
            }
            if let Some(why) = e.unsupported() {
                t.failed(Fail::Problem(self.title(), format!("{} {}", shorten(&e.name), why)));
                continue;
            }
            if !e.is_dir {
                left = left.checked_sub(e.size).ok_or_else(|| format!("{} was changed while it was read", name))?;
            }
            let counted = job.done();
            match to.entry(&archive, &e, &path) {
                Ok(()) => {
                    t.renamed += changed as u64;
                    if e.is_dir { t.folders += 1 } else { t.files += 1 }
                }
                Err(Stop::File(f)) => {
                    if !t.failed(f) {
                        break;
                    }
                    // Its bytes count as gone through, so the bar still
                    // reaches the end.
                    job.advance((counted + if e.is_dir { 0 } else { e.size }).saturating_sub(job.done()));
                }
                // The rest would fail the same way.
                Err(Stop::Full(why)) => {
                    t.failed += 1;
                    t.problem(self.title(), why);
                    break;
                }
            }
        }
        if t.files + t.folders == 0 {
            // Folders made for nothing. (They're only deleted if empty.)
            for dir in to.tops.values() {
                let _ = VFS.delete_file(dir);
            }
            if made {
                let _ = VFS.delete_file(&dest);
            }
        }
        Ok(dest)
    }

    /// Does what it unpacks to fit on the disk?
    fn check_room(&self, packed: u64, bytes: u64, need: u64) -> Result<(), String> {
        let name = name_of(&self.archive);
        let on = if self.into == Into::Existing { self.dest.clone() } else { parent_dir(&self.dest) };
        let Some(free) = VFS.free_bytes(&on) else { return Ok(()) };
        if need > free {
            return Err(format!(
                "There isn't enough space on the disk: {} unpacks to {}, and {} is free. Nothing was extracted",
                name,
                human_size(bytes),
                human_size(free)
            ));
        }
        let times = bytes / packed.max(1);
        if bytes > BOMB_SIZE && times > BOMB_RATIO && need > free / 2 {
            return Err(format!(
                "{} may be a zip bomb: it unpacks to {}, {} times its size, more than half of the space left. Nothing was extracted",
                name,
                human_size(bytes),
                times
            ));
        }
        Ok(())
    }

    /// The folder extracted into, there now, and whether it was made here.
    fn make_dest(&self, job: &Job) -> Result<(String, bool), String> {
        let there = VFS.stat(&self.dest);
        let mut dest = self.dest.clone();
        match there {
            Some(s) if s.is_dir && self.into != Into::New => return Ok((dest, false)),
            None if self.into != Into::Existing => {}
            Some(_) if self.into == Into::New => {
                dest = free_name(&dest, true).ok_or_else(|| format!("There's no free name for {}", self.dest))?;
            }
            Some(_) => return Err(format!("{} isn't a folder", dest)),
            None => return Err(format!("There's no folder {}", dest)),
        }
        if !job.permit().may(&dest, Op::Write) {
            return Err(format!("You can't change {}", dest));
        }
        match VFS.create_dir(&dest) {
            Ok(()) => {}
            Err(VfsError::FileNotFound) => return Err(format!("There's no folder {} to make {} in", parent_dir(&dest), name_of(&dest))),
            Err(VfsError::NoSpace) => return Err(String::from("There isn't enough space on the disk")),
            Err(_) => return Err(format!("{} couldn't be made", dest)),
        }
        note_created(job.permit().uid(), &dest);
        Ok((dest, true))
    }
}

/// A name from an archive, short enough to show.
fn shorten(name: &str) -> String {
    let mut s: String = name.chars().take(80).map(|c| if c.is_control() { '_' } else { c }).collect();
    if name.chars().nth(80).is_some() {
        s.push_str("...");
    }
    s
}

impl Task for Extract {
    fn doing(&self) -> String {
        format!("{} {}", if self.test { "Testing" } else { "Extracting" }, name_of(&self.archive))
    }
    fn title(&self) -> &'static str {
        "Extract"
    }
    fn run(&self, job: &Job) -> Vec<Note> {
        let mut t = Tally::default();
        match self.work(job, &mut t) {
            Ok(_) if self.test => t.say("Extract", "Tested", &format!("in {}", name_of(&self.archive)), self.terminal),
            Ok(dest) => t.say("Extract", "Extracted", &format!("to {}", dest), self.terminal),
            Err(why) => refused("Extract", why, self.terminal),
        }
    }
}

enum Stop {
    /// This one file.
    File(Fail),
    /// Everything: the disk is full.
    Full(String),
}

impl From<Fail> for Stop {
    fn from(f: Fail) -> Stop {
        Stop::File(f)
    }
}

/// The folder being extracted into.
struct Target<'a> {
    x: &'a Extract,
    job: &'a Job,
    dest: &'a str,
    /// Top-level folders already begun (in lower case), and the names they
    /// got.
    tops: BTreeMap<String, String>,
    tops_size: usize,
    /// The folder last made or found there: the next file is mostly in it.
    made: String,
    buf: Vec<u8>,
}

impl Target<'_> {
    fn problem(&self, text: String) -> Stop {
        Stop::File(Fail::Problem(self.x.title(), text))
    }

    fn entry(&mut self, archive: &Archive, e: &Entry, path: &[String]) -> Result<(), Stop> {
        let (name, folders) = path.split_last().ok_or_else(|| self.problem(String::from("a file has no name")))?;
        self.job.at_file(name);
        if self.x.test {
            return if e.is_dir { Ok(()) } else { self.unpack(archive, e, None) };
        }
        if e.is_dir {
            return self.folder(path).map(|_| ());
        }
        let dir = self.folder(folders)?;
        let dest = join_in(&dir, name);
        let taken = |s: &Self| s.problem(format!("There's no free name for {} in {}", name, dir));
        match VFS.stat(&dest) {
            None => self.file(archive, e, &dest, None),
            Some(st) if self.x.replace => {
                if st.is_dir {
                    return Err(self.problem(format!("A folder named {} is in the way in {}", name, dir)));
                }
                if !self.job.permit().may(&dest, Op::Delete) {
                    return Err(access(format!("You can't replace {}", dest)).into());
                }
                // Unpacked beside it first: the old one goes only once the
                // new one is there and right.
                let beside = free_name(&dest, false).ok_or_else(|| taken(self))?;
                self.file(archive, e, &beside, Some(&dest))
            }
            Some(_) => {
                let free = free_name(&dest, false).ok_or_else(|| taken(self))?;
                self.file(archive, e, &free, None)
            }
        }
    }

    /// The folder at `parts` in the destination, made if it isn't there.
    fn folder(&mut self, parts: &[String]) -> Result<String, Stop> {
        let mut dir = String::from(self.dest);
        for (k, part) in parts.iter().enumerate() {
            let mut next = join_in(&dir, part);
            if k == 0 && !self.x.replace {
                let key = part.to_lowercase();
                if let Some(got) = self.tops.get(&key) {
                    dir = got.clone();
                    continue;
                }
                if VFS.stat(&next).is_some() {
                    next = free_name(&next, true)
                        .ok_or_else(|| self.problem(format!("There's no free name for {} in {}", part, dir)))?;
                }
                self.tops_size += key.len() + next.len() + 64;
                if self.tops_size > MAX_TOPS {
                    return Err(Stop::Full(format!("{} has too many folders", name_of(&self.x.archive))));
                }
                self.make(&next)?;
                self.tops.insert(key, next.clone());
            } else if !file_ops::within(&self.made, &next) {
                match VFS.stat(&next) {
                    Some(s) if s.is_dir => {}
                    Some(_) => return Err(self.problem(format!("A file named {} is in the way in {}", part, dir))),
                    None => self.make(&next)?,
                }
            }
            dir = next;
        }
        self.made = dir.clone();
        Ok(dir)
    }

    fn make(&self, dir: &str) -> Result<(), Stop> {
        if !self.job.permit().may(dir, Op::Write) {
            return Err(access(format!("You can't change {}", dir)).into());
        }
        VFS.create_dir(dir).map_err(|e| self.unwritable(dir, 0, e))?;
        note_created(self.job.permit().uid(), dir);
        Ok(())
    }

    fn unwritable(&self, path: &str, size: u64, e: VfsError) -> Stop {
        match unwritable(self.job, path, e) {
            Fail::Problem(_, why) if e == VfsError::NoSpace => Stop::Full(why),
            _ if size > MAX_FILE => self.problem(format!("{} is larger than 4 GB, the most a file can be here", name_of(path))),
            f => f.into(),
        }
    }

    /// Unpack the entry to a new file at `dest`, then put it in
    /// `replacing`'s place. If it fails, what was written is deleted.
    fn file(&mut self, archive: &Archive, e: &Entry, dest: &str, replacing: Option<&str>) -> Result<(), Stop> {
        let p = self.job.permit();
        if !p.may(dest, Op::Write) {
            return Err(access(format!("You can't change {}", dest)).into());
        }
        VFS.write_file(dest, &[]).map_err(|err| self.unwritable(dest, e.size, err))?;
        note_created(p.uid(), dest);
        let done = match VFS.open(dest) {
            Ok(f) => self.unpack(archive, e, Some((dest, &f))),
            Err(err) => Err(self.unwritable(dest, e.size, err)),
        };
        if done.is_err() {
            let _ = VFS.delete_file(dest);
            return done;
        }
        if let Some(old) = replacing {
            swap_in(self.job, dest, old)?;
        }
        Ok(())
    }

    /// Unpack the entry into the (empty) file `to`; None: only check it.
    fn unpack(&mut self, archive: &Archive, e: &Entry, to: Option<(&str, &VfsFile)>) -> Result<(), Stop> {
        let mut buf = core::mem::take(&mut self.buf);
        buf.clear();
        let mut at = 0u64;
        let mut flush = |buf: &mut Vec<u8>| -> Result<(), Stop> {
            if let Some((path, f)) = to {
                f.write_at(at, buf).map_err(|err| self.unwritable(path, e.size, err))?;
            }
            at += buf.len() as u64;
            buf.clear();
            Ok(())
        };
        let r = archive.unpack(e, &mut |mut data: &[u8]| {
            if self.job.advance(data.len() as u64) {
                return Err(Fail::Cancelled.into());
            }
            while !data.is_empty() {
                let n = data.len().min(CHUNK - buf.len());
                buf.extend_from_slice(&data[..n]);
                data = &data[n..];
                if buf.len() == CHUNK {
                    flush(&mut buf)?;
                }
            }
            Ok(())
        });
        let r = match r {
            Ok(()) => flush(&mut buf),
            Err(Failed::Out(stop)) => Err(stop),
            // A read stops when the job is cancelled.
            Err(Failed::Archive(_)) if self.job.cancelled() => Err(Fail::Cancelled.into()),
            Err(Failed::Archive(err)) => Err(self.problem(format!("{} {}", shorten(&e.name), err.text()))),
        };
        self.buf = buf;
        r?;
        if let Some((path, f)) = to {
            // When it was last changed, as the archive says.
            let t = filetime(e.time);
            let kept = if t != 0 { f.set_mtime(t) } else { Ok(()) };
            kept.and_then(|_| f.sync()).map_err(|err| self.unwritable(path, e.size, err))?;
        }
        Ok(())
    }
}

// -----| compressing |-----

pub struct Compress {
    pub items: Vec<String>,
    /// The archive to make.
    pub archive: String,
    /// "name (2).zip" if its name is taken; otherwise that's refused.
    pub any_name: bool,
    pub terminal: bool,
}

impl Compress {
    pub fn start(self) {
        let dest = parent_dir(&self.archive);
        file_ops::start_task(Arc::new(self), dest);
    }

    /// Every file and folder of the items, a folder before what's in it:
    /// `each` gets its path, its name in the archive, and what it is.
    /// False from `each` ends it.
    fn walk(&self, job: &Job, t: &mut Tally, each: &mut dyn FnMut(&mut Tally, &str, String, bool, u64, i64) -> bool) {
        let mut seen: BTreeSet<String> = BTreeSet::new();
        let mut stack: Vec<(String, String)> = Vec::new();
        for item in &self.items {
            let name = String::from(name_of(item));
            let Some(st) = VFS.stat(item) else {
                t.failed(Fail::Problem(self.title(), format!("{} isn't there", item)));
                continue;
            };
            if name.is_empty() || name == "/" {
                t.failed(Fail::Problem(self.title(), String::from("A whole disk can't be compressed: choose what's on it")));
                continue;
            }
            if !seen.insert(name.to_lowercase()) {
                t.failed(Fail::Problem(self.title(), format!("There are two items named {}", name)));
                continue;
            }
            if !st.is_dir {
                if !each(t, item, name, false, st.size, st.mtime) {
                    return;
                }
                continue;
            }
            if !each(t, item, format!("{}/", name), true, 0, st.mtime) {
                return;
            }
            stack.push((item.clone(), name));
            while let Some((dir, inside)) = stack.pop() {
                if job.advance(0) {
                    return;
                }
                if !job.permit().may(&dir, Op::Read) {
                    t.failed(access(format!("You can't open {}", dir)));
                    continue;
                }
                let Ok(list) = VFS.list_dir(&dir) else {
                    t.failed(Fail::Problem(self.title(), format!("{} couldn't be read", dir)));
                    continue;
                };
                for e in list {
                    if e.name == "." || e.name == ".." {
                        continue;
                    }
                    let path = join_in(&dir, &e.name);
                    let name = format!("{}/{}", inside, e.name);
                    if e.file_type == FileType::Directory {
                        if !each(t, &path, format!("{}/", name), true, 0, e.mtime) {
                            return;
                        }
                        stack.push((path, name));
                    } else if !each(t, &path, name, false, e.size, e.mtime) {
                        return;
                    }
                }
            }
        }
    }

    fn work(&self, job: &Job, t: &mut Tally) -> Result<(String, u64), String> {
        let p = job.permit();
        let mut dest = self.archive.clone();
        if VFS.stat(&dest).is_some() {
            if !self.any_name {
                return Err(format!("{} is already there", dest));
            }
            dest = free_name(&dest, false).ok_or_else(|| format!("There's no free name for {}", self.archive))?;
        }
        if !p.may(&dest, Op::Write) {
            return Err(format!("You can't change {}", dest));
        }
        // How much there is; what can't be read is told the second time.
        let (mut files, mut bytes) = (0u64, 0u64);
        self.walk(job, &mut Tally::default(), &mut |_, _, _, is_dir, size, _| {
            files += !is_dir as u64;
            bytes = bytes.saturating_add(size);
            !job.cancelled()
        });
        job.begin(files, bytes);

        let text = |f: Fail| match f {
            Fail::Problem(_, text) => text,
            Fail::Cancelled => String::new(),
        };
        VFS.write_file(&dest, &[]).map_err(|e| text(unwritable(job, &dest, e)))?;
        note_created(p.uid(), &dest);
        let made = match VFS.open(&dest) {
            Ok(f) => self.fill(job, t, &dest, &f),
            Err(e) => Err(text(unwritable(job, &dest, e))),
        };
        // An archive cut short is no use to anyone.
        if made.is_err() || t.cancelled || t.files + t.folders == 0 {
            let _ = VFS.delete_file(&dest);
        }
        made.map(|size| (dest, size))
    }

    /// Everything into the empty file `out`: how long the archive is.
    fn fill(&self, job: &Job, t: &mut Tally, dest: &str, out: &VfsFile) -> Result<u64, String> {
        let mut put = |at: u64, b: &[u8]| -> Result<(), String> {
            out.write_at(at, b).map_err(|e| match unwritable(job, dest, e) {
                _ if at + b.len() as u64 > MAX_FILE => format!("{} would be larger than 4 GB, the most a file can be here", name_of(dest)),
                Fail::Problem(_, text) => text,
                Fail::Cancelled => String::new(),
            })
        };
        let mut w = Writer::new(&mut put);
        let mut buf = vec![0u8; CHUNK];
        let mut fatal: Option<String> = None;
        self.walk(job, t, &mut |t, path, name, is_dir, size, mtime| {
            if path.eq_ignore_ascii_case(dest) {
                return true; // the archive itself
            }
            job.at_file(name_of(path));
            match self.add(job, &mut w, &mut buf, path, &name, is_dir, size, mtime) {
                Ok(()) => {
                    if is_dir { t.folders += 1 } else { t.files += 1 }
                    true
                }
                Err(Add::File(f)) => {
                    w.abandon();
                    t.failed(f)
                }
                Err(Add::Archive(why)) => {
                    fatal = Some(why);
                    false
                }
            }
        });
        if let Some(why) = fatal {
            return Err(why);
        }
        t.cancelled |= job.cancelled();
        if t.cancelled {
            return Ok(0);
        }
        let len = w.finish().map_err(|e| self.stopped(e))?;
        let end = if out.len() != len { out.set_len(len) } else { Ok(()) };
        end.and_then(|_| out.sync()).map_err(|_| format!("{} couldn't be written", dest))?;
        Ok(len)
    }

    fn stopped(&self, e: write::Failed<String>) -> String {
        match e {
            write::Failed::Out(why) => why,
            write::Failed::TooMany => String::from("There are too many files for one archive"),
            write::Failed::Grew => String::from("A file changed while it was read"),
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn add(&self, job: &Job, w: &mut Writer<String>, buf: &mut [u8], path: &str, name: &str, is_dir: bool, size: u64, mtime: i64) -> Result<(), Add> {
        let problem = |text: String| Add::File(Fail::Problem(self.title(), text));
        let archive = |e: write::Failed<String>| match e {
            write::Failed::Grew => problem(format!("{} changed while it was read", path)),
            e => Add::Archive(self.stopped(e)),
        };
        if is_dir {
            w.start(name, stamp(mtime), 0).map_err(archive)?;
            return w.end().map_err(archive);
        }
        if !job.permit().may(path, Op::Read) {
            return Err(Add::File(access(format!("You can't open {}", path))));
        }
        let src = open_large(path).map_err(|why| problem(format!("{} {}", path, why)))?;
        w.start(name, stamp(mtime), size.max(src.len())).map_err(archive)?;
        let mut off = 0;
        loop {
            let n = src.read_at(off, buf).map_err(|_| problem(format!("{} couldn't be read", path)))?;
            if n == 0 {
                break;
            }
            w.write(&buf[..n]).map_err(archive)?;
            off += n as u64;
            if job.advance(n as u64) {
                return Err(Add::File(Fail::Cancelled));
            }
        }
        if off < src.len() {
            return Err(problem(format!("{} couldn't be read", path)));
        }
        w.end().map_err(archive)
    }
}

/// Why something wasn't added.
enum Add {
    /// This file: the rest can be.
    File(Fail),
    /// The archive can't be written.
    Archive(String),
}

impl Task for Compress {
    fn doing(&self) -> String {
        format!("Compressing to {}", name_of(&self.archive))
    }
    fn title(&self) -> &'static str {
        "Compress"
    }
    fn run(&self, job: &Job) -> Vec<Note> {
        let mut t = Tally::default();
        match self.work(job, &mut t) {
            Ok(_) if t.cancelled => {
                let text = format!("Cancelled: {} wasn't made", name_of(&self.archive));
                if self.terminal { refused("Compress", text, true) } else { vec![(NotifCategory::Info, "Compress", text)] }
            }
            Ok((dest, size)) => t.say("Compress", "Compressed", &format!("to {} ({})", dest, human_size(size)), self.terminal),
            Err(why) => refused("Compress", why, self.terminal),
        }
    }
}

// -----| the menus |-----

/// What the context menus start (ContextAction::Archive).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Menu {
    /// Each archive into the folder it's in.
    ExtractHere(Vec<String>),
    /// Each into a new folder of its name, there.
    ExtractToFolder(Vec<String>),
    /// All of these into one archive, beside them.
    Compress(Vec<String>),
}

pub fn is_zip(name: &str) -> bool {
    name.len() > 4 && name.is_char_boundary(name.len() - 4) && name[name.len() - 4..].eq_ignore_ascii_case(".zip")
}

/// "docs" for "docs.zip" (or a folder's whole name).
fn stem(path: &str, is_dir: bool) -> String {
    let name = name_of(path);
    String::from(match name.rfind('.') {
        Some(i) if i > 0 && !is_dir => &name[..i],
        _ => name,
    })
}

/// The folder an archive is extracted to unless told otherwise: its name,
/// beside it.
pub fn folder_for(archive: &str) -> String {
    let s = stem(archive, false);
    let s = s.trim_end_matches(['.', ' ']);
    join_in(&parent_dir(archive), if s.is_empty() { "Archive" } else { s })
}

/// The zip items of a context menu on `paths`, all in one folder.
pub fn menu_items(paths: &[String]) -> Vec<ContextMenuItem> {
    let Some(first) = paths.first() else { return Vec::new() };
    let may_write = user_may_quiet(&parent_dir(first), Op::Write);
    let item = |label: &str, menu: Menu| ContextMenuItem {
        label: String::from(label),
        action: ContextAction::Archive(menu),
        enabled: may_write,
    };
    let mut items = Vec::new();
    if paths.iter().all(|p| is_zip(p) && VFS.stat(p).is_some_and(|s| !s.is_dir)) {
        items.push(item("Extract here", Menu::ExtractHere(paths.to_vec())));
        items.push(item("Extract to folder", Menu::ExtractToFolder(paths.to_vec())));
    }
    items.push(item("Compress to zip", Menu::Compress(paths.to_vec())));
    items
}

pub fn run_menu(menu: Menu) {
    match menu {
        Menu::ExtractHere(zips) => {
            for z in zips {
                let dir = parent_dir(&z);
                Extract::new(z, dir, Into::Existing).start();
            }
        }
        Menu::ExtractToFolder(zips) => {
            for z in zips {
                let dir = folder_for(&z);
                Extract::new(z, dir, Into::New).start();
            }
        }
        Menu::Compress(items) => {
            let Some(first) = items.first() else { return };
            // One item: its name. More: the name of the folder they're in.
            let dir = parent_dir(first);
            let name = if items.len() == 1 { stem(first, VFS.stat(first).is_some_and(|s| s.is_dir)) } else { String::from(name_of(&dir)) };
            let name = if name.is_empty() || name == "/" { String::from("Archive") } else { name };
            let archive = join_in(&dir, &format!("{}.zip", name));
            Compress { items, archive, any_name: true, terminal: false }.start();
        }
    }
}

// -----| the terminal's ZIP and UNZIP |-----

/// How many of its files UNZIP -L lists.
const MAX_LISTED: usize = 500;

/// A command line's words, "in quotes" being one.
fn words(line: &str) -> Vec<String> {
    let mut out = Vec::new();
    let (mut word, mut quoted, mut any) = (String::new(), false, false);
    for c in line.chars() {
        match c {
            '"' => {
                quoted = !quoted;
                any = true;
            }
            c if c.is_whitespace() && !quoted => {
                if any {
                    out.push(core::mem::take(&mut word));
                }
                any = false;
            }
            c => {
                word.push(c);
                any = true;
            }
        }
    }
    if any {
        out.push(word);
    }
    out
}

/// A path typed in the terminal: from "/", with no "." or ".." in it.
fn typed_path(p: &str) -> String {
    let mut parts: Vec<&str> = Vec::new();
    for part in p.split(['/', '\\']) {
        match part {
            "" | "." => {}
            ".." => {
                parts.pop();
            }
            p => parts.push(p),
        }
    }
    format!("/{}", parts.join("/"))
}

/// ZIP and UNZIP: what to show now. The work itself goes on in the
/// background, and its result is shown when it's done.
pub fn command(line: &str) -> Vec<String> {
    let mut w = words(line).into_iter();
    let zip = w.next().is_some_and(|c| c.eq_ignore_ascii_case("ZIP"));
    let (mut list, mut test, mut replace) = (false, false, false);
    let mut paths = Vec::new();
    for a in w {
        match a.to_ascii_uppercase().as_str() {
            "-L" if !zip => list = true,
            "-T" if !zip => test = true,
            "-O" if !zip => replace = true,
            o if o.starts_with('-') => return vec![format!("{}: there's no option {}", if zip { "ZIP" } else { "UNZIP" }, a)],
            _ => paths.push(typed_path(&a)),
        }
    }
    if zip {
        if paths.len() < 2 {
            return vec![
                String::from("Usage: ZIP <archive.zip> <file or folder>..."),
                String::from("  A path with spaces goes in \"quotes\"."),
            ];
        }
        let mut archive = paths.remove(0);
        if !name_of(&archive).contains('.') {
            archive.push_str(".zip");
        }
        let started = vec![format!("Compressing to {} (its card's X cancels it)...", archive)];
        Compress { items: paths, archive, any_name: false, terminal: true }.start();
        return started;
    }
    if paths.is_empty() || paths.len() > 2 || (list || test) && (paths.len() > 1 || replace || list == test) {
        return vec![
            String::from("Usage: UNZIP <archive.zip> [folder]     extract it (into the folder it's in)"),
            String::from("       UNZIP -O <archive.zip> [folder]  the same, replacing files already there"),
            String::from("       UNZIP -L <archive.zip>           list what's in it"),
            String::from("       UNZIP -T <archive.zip>           test it"),
            String::from("  A path with spaces goes in \"quotes\"."),
        ];
    }
    let archive = paths.remove(0);
    if !user_may_quiet(&archive, Op::Read) {
        return vec![format!("Error: '{}': permission denied", archive)];
    }
    if list {
        return listing(&archive).unwrap_or_else(|e| vec![format!("{} {}", archive, e)]);
    }
    let mut x = match paths.pop() {
        Some(dir) => Extract::new(archive, dir, Into::Wanted),
        None => {
            let dir = parent_dir(&archive);
            Extract::new(archive, dir, Into::Existing)
        }
    };
    (x.replace, x.test, x.terminal) = (replace, test, true);
    let started = vec![format!("{} (its card's X cancels it)...", x.doing())];
    x.start();
    started
}

fn listing(path: &str) -> Result<Vec<String>, String> {
    let src = ZipFile::open(path)?;
    let archive = Archive::open(&src).map_err(|e| String::from(e.text()))?;
    let mut out = vec![String::from("        Size  Modified          Name")];
    let (mut shown, mut bytes) = (0usize, 0u64);
    for e in archive.entries() {
        let e = e.map_err(|e| String::from(e.text()))?;
        if shown == MAX_LISTED {
            out.push(format!("  the first {} of {} are listed", shown, archive.count()));
            return Ok(out);
        }
        shown += 1;
        bytes = bytes.saturating_add(e.size);
        let t = filetime(e.time);
        let when = if t > 0 { crate::userland::apps::filetime_text(t) } else { String::new() };
        out.push(format!("{:>12}  {:16}  {}", e.size, when, shorten(&e.name)));
    }
    out.push(format!("{:>12}  {} in all", bytes, shown));
    Ok(out)
}
