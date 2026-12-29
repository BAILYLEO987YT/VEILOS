//! Copying and moving files and folders (a paste, a drop, Copy to Desktop),
//! away from the desktop's loop.
//!
//! The desktop only queues a job (start). A worker thread, on another CPU
//! where there is one, does the work, one job after another:
//!
//!   1. Each item is checked and its name settled: a name already taken is
//!      kept both ("name (2).ext"), skipped, or replaced, as the File
//!      Manager's question said. Replacing a folder with a folder merges
//!      them, files in it replacing those of the same name, as Explorer
//!      does. A move within one volume is a rename and is done here.
//!   2. What's left is counted (files and bytes), for the progress card.
//!   3. Files are streamed CHUNK bytes at a time (VfsFile::read_at and
//!      write_at), never read whole into memory, keeping their modification
//!      time. Folders are walked with a stack of their own, not recursion.
//!      A replaced file is copied beside the old one first, and the old one
//!      goes only once the new one is all there. A move between volumes
//!      deletes each file once its copy is written, then the folders left
//!      empty.
//!
//! Permission is checked for every file, as the person who started the job
//! (security::access::Permit), so signing out midway changes nothing.
//! Cancel (the card's X, or sign-out and shutdown: session_end) stops
//! between chunks, and the file half written is deleted. The desktop's loop
//! calls poll(): it shows the card once a job has run SHOW_AFTER_MS, reads
//! again the folders a running copy writes to now and then, and when a job
//! ends says how it went and reads every folder involved again.
//!
//! Every move, rename and delete into the Recycle Bin is remembered, latest
//! last, until sign-out (Change): undo() puts the latest back, a move with
//! another job.
//!
//! Other work on files that takes a while (making and unpacking zips:
//! archive_ops) is a Task: one more job in the same queue, with the same
//! card and Cancel.

use alloc::format;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicBool, AtomicU64, AtomicU8, Ordering};
use spin::Mutex;

use crate::fs::vfs::{VfsError, VFS};
use crate::gui::clipboard::Clash;
use crate::gui::gui_toolkit::{Rect, Renderer};
use crate::security::access::{self, note_created, Op, Ownership, Permit};
use crate::userland::apps::{human_size, join_in, parent_dir};

/// Bytes read and written at a time.
const CHUNK: usize = 256 * 1024;
/// A job that's done sooner shows no card, just how it went.
const SHOW_AFTER_MS: u64 = 500;
/// How often the card is drawn again, and the folder written to read again.
const REPAINT_MS: u64 = 250;
const REFRESH_MS: u64 = 1500;

const CARD_W: u32 = 340;
const CARD_H: u32 = 92;
const CARD_GAP: i32 = 6;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Phase {
    /// Behind another job.
    Waiting = 0,
    /// Settling names, moving what can be renamed, and counting.
    Preparing = 1,
    Copying = 2,
    Finished = 3,
}

impl Phase {
    fn from_u8(v: u8) -> Phase {
        match v {
            0 => Phase::Waiting,
            1 => Phase::Preparing,
            2 => Phase::Copying,
            _ => Phase::Finished,
        }
    }
}

/// How a job went, for its notification.
#[derive(Default)]
struct Outcome {
    /// Items asked for (not counting what's in folders): done, skipped
    /// because the name was taken, and refused or failed.
    done: usize,
    skipped: usize,
    failed: usize,
    /// Files and folders inside folders that couldn't be copied (or moved).
    inside_failed: usize,
    /// Folders were among the items ("items" rather than "files").
    folders: bool,
    cancelled: bool,
    /// The first thing that went wrong: (title, text).
    problem: Option<(&'static str, String)>,
    /// A Task's own notifications, in place of the above.
    notes: Vec<Note>,
    /// Items moved whole, which undo() can put back.
    moved: Vec<Moved>,
}

/// A notification: what kind, its title and its text.
pub type Note = (crate::gui::desktop::NotifCategory, &'static str, String);

/// Work on files other than copying them.
pub trait Task: Send + Sync {
    /// What it's doing, for its card: "Extracting x.zip".
    fn doing(&self) -> String;
    /// The title of what it reports about a file (Fail::Problem).
    fn title(&self) -> &'static str;
    /// Do it, on the worker thread; how it went, to be said.
    fn run(&self, job: &Job) -> Vec<Note>;
}

impl Outcome {
    fn note(&mut self, title: &'static str, text: String) {
        if self.problem.is_none() {
            self.problem = Some((title, text));
        }
    }
}

pub struct Job {
    paths: Vec<String>,
    /// Undoing a move: where each of `paths` goes back to (`dest` is the
    /// folder they were all in). Otherwise empty.
    back: Vec<Moved>,
    dest: String,
    is_cut: bool,
    clash: Clash,
    title: &'static str,
    verb: &'static str,
    permit: Permit,
    queued_ms: u64,
    phase: AtomicU8,
    cancel: AtomicBool,
    total_bytes: AtomicU64,
    done_bytes: AtomicU64,
    total_files: AtomicU64,
    done_files: AtomicU64,
    /// When copying began (for the speed and time left).
    copy_ms: AtomicU64,
    /// The file being copied now.
    current: Mutex<String>,
    outcome: Mutex<Option<Outcome>>,
    /// Not a copy or a move: this.
    task: Option<Arc<dyn Task>>,
}

/// What a Task's run uses of its job.
impl Job {
    pub fn permit(&self) -> Permit {
        self.permit
    }
    /// It's clear how much there is to do: the bar starts.
    pub fn begin(&self, files: u64, bytes: u64) {
        self.total_files.store(files, Ordering::Relaxed);
        self.total_bytes.store(bytes, Ordering::Relaxed);
        self.copy_ms.store(now_ms(), Ordering::Release);
        self.set_phase(Phase::Copying);
    }
    /// `name` is being worked on.
    pub fn at_file(&self, name: &str) {
        *self.current.lock() = String::from(name);
    }
    /// How many bytes are.
    pub fn done(&self) -> u64 {
        self.done_bytes.load(Ordering::Relaxed)
    }
    /// `bytes` more are done: cancelled meanwhile? Other threads get their
    /// turn here.
    pub fn advance(&self, bytes: u64) -> bool {
        self.done_bytes.fetch_add(bytes, Ordering::Relaxed);
        crate::sched::kthread::yield_if_slice_used(4);
        self.cancelled()
    }
}

impl Job {
    fn phase(&self) -> Phase {
        Phase::from_u8(self.phase.load(Ordering::Acquire))
    }
    fn set_phase(&self, p: Phase) {
        self.phase.store(p as u8, Ordering::Release);
    }
    pub fn cancelled(&self) -> bool {
        self.cancel.load(Ordering::Acquire)
    }
}

/// Jobs not yet reported, in the order they were started.
static JOBS: Mutex<Vec<Arc<Job>>> = Mutex::new(Vec::new());
/// The worker thread is running (it clears this, under JOBS, when there's
/// nothing left to do).
static WORKER: AtomicBool = AtomicBool::new(false);
static LAST_REPAINT: AtomicU64 = AtomicU64::new(0);
static LAST_REFRESH: AtomicU64 = AtomicU64::new(0);

fn now_ms() -> u64 {
    crate::arch::interrupts::TICKS.load(Ordering::Relaxed)
}

/// Copy (or with `is_cut`, move) `paths` into the folder `dest`, `clash`
/// saying what to do where a name is taken; how it went is a notification
/// titled `title` ("<verb> 3 files").
pub fn start(paths: Vec<String>, dest: String, is_cut: bool, clash: Clash, title: &'static str, verb: &'static str) {
    if paths.is_empty() {
        return;
    }
    queue(paths, dest, is_cut, clash, title, verb, None, Vec::new());
}

/// Do `task` when the jobs before it are done, as the signed-in user; it
/// changes the folder `dest`.
pub fn start_task(task: Arc<dyn Task>, dest: String) {
    queue(Vec::new(), dest, false, Clash::KeepBoth, task.title(), "", Some(task), Vec::new());
}

fn queue(paths: Vec<String>, dest: String, is_cut: bool, clash: Clash, title: &'static str, verb: &'static str, task: Option<Arc<dyn Task>>, back: Vec<Moved>) {
    let job = Arc::new(Job {
        paths,
        back,
        dest,
        is_cut,
        clash,
        title,
        verb,
        permit: Permit::of_session(),
        queued_ms: now_ms(),
        phase: AtomicU8::new(Phase::Waiting as u8),
        cancel: AtomicBool::new(false),
        total_bytes: AtomicU64::new(0),
        done_bytes: AtomicU64::new(0),
        total_files: AtomicU64::new(0),
        done_files: AtomicU64::new(0),
        copy_ms: AtomicU64::new(0),
        current: Mutex::new(String::new()),
        outcome: Mutex::new(None),
        task,
    });
    JOBS.lock().push(job);
    if !WORKER.swap(true, Ordering::AcqRel) {
        start_worker();
    }
}

/// A job is waiting or running (session_end waits for it).
pub fn busy() -> bool {
    JOBS.lock().iter().any(|j| j.phase() != Phase::Finished)
}

/// Stop every job (session_end: signing out or shutting down anyway). They
/// stop between chunks; busy() says when they have.
pub fn cancel_all() {
    for j in JOBS.lock().iter() {
        j.cancel.store(true, Ordering::Release);
    }
}

/// The last application processor running, if any, so the desktop's CPU
/// (the BSP) keeps drawing.
fn worker_cpu() -> usize {
    let online = crate::arch::smp::CPU_ONLINE.load(Ordering::Acquire) & !1;
    if online == 0 { 0 } else { 63 - online.leading_zeros() as usize }
}

fn start_worker() {
    let work = || loop {
        let job = {
            let jobs = JOBS.lock();
            match jobs.iter().find(|j| j.phase() == Phase::Waiting) {
                Some(j) => j.clone(),
                None => {
                    WORKER.store(false, Ordering::Release);
                    break;
                }
            }
        };
        if let Some(task) = &job.task {
            crate::serial_println!("[FILES] {}", task.doing());
            let notes = task.run(&job);
            for (_, title, text) in &notes {
                crate::serial_println!("[FILES] {}: {}", title, text);
            }
            *job.outcome.lock() = Some(Outcome { notes, ..Outcome::default() });
            job.set_phase(Phase::Finished);
            continue;
        }
        crate::serial_println!("[COPY] {} {} item(s) to {}", if job.is_cut { "moving" } else { "copying" }, job.paths.len(), job.dest);
        let outcome = run(&job);
        crate::serial_println!("[COPY] done {}, skipped {}, failed {}, inside failed {}{}; {} bytes",
            outcome.done, outcome.skipped, outcome.failed, outcome.inside_failed,
            if outcome.cancelled { ", cancelled" } else { "" }, job.done_bytes.load(Ordering::Relaxed));
        *job.outcome.lock() = Some(outcome);
        job.set_phase(Phase::Finished);
    };
    spawn_away("file copy", work);
}

/// Run `work` on a thread of its own, off the desktop's CPU if it can be.
pub(crate) fn spawn_away(name: &'static str, work: impl FnOnce() + Send + 'static) {
    match worker_cpu() {
        0 => { crate::sched::kthread::spawn(name, work); }
        cpu => { crate::sched::kthread::spawn_on(cpu, name, work); }
    }
}

// -----| The work (the worker thread) |-----

/// One item asked for, once its name is settled.
struct Item {
    src: String,
    /// Where it's copied to: its name, or a free one beside the file it
    /// replaces.
    dest: String,
    is_dir: bool,
    /// The file `dest` takes the place of once it's all there.
    replacing: Option<String>,
    /// A folder copied into the folder of the same name that's there.
    merge: bool,
    /// Whose it was (a move).
    owner: Option<Ownership>,
}

/// Why a file wasn't copied.
pub(crate) enum Fail {
    Cancelled,
    /// (notification title, what happened)
    Problem(&'static str, String),
}

/// Why `src` can't be moved, where it may not be deleted.
fn cant_move(src: &str) -> String {
    if access::is_needed(src) { access::needed_text(src) } else { format!("You can't move {}", src) }
}

pub(crate) fn access(text: String) -> Fail {
    Fail::Problem("Access", text)
}

/// Writing `path` failed with `e`: a full disk says so.
pub(crate) fn unwritable(job: &Job, path: &str, e: VfsError) -> Fail {
    if e == VfsError::NoSpace {
        Fail::Problem(job.title, format!("There isn't enough space on the disk for {}", name_of(path)))
    } else if e == VfsError::InUse {
        Fail::Problem(job.title, format!("{} is a running program: close it first", name_of(path)))
    } else {
        Fail::Problem(job.title, format!("{} couldn't be written", path))
    }
}

pub(crate) fn name_of(path: &str) -> &str {
    path.trim_end_matches('/').rsplit('/').next().unwrap_or(path)
}

/// A name not taken in `path`'s folder: "name (2).ext", "name (3).ext"...
/// (a folder's whole name gets the number).
pub(crate) fn free_name(path: &str, is_dir: bool) -> Option<String> {
    let dir = parent_dir(path);
    let name = name_of(path);
    let (stem, ext) = match name.rfind('.') {
        Some(i) if i > 0 && !is_dir => (&name[..i], &name[i..]),
        _ => (name, ""),
    };
    (2..1000).map(|n| join_in(&dir, &format!("{} ({}){}", stem, n, ext))).find(|p| VFS.stat(p).is_none())
}

/// Is `path` `dir` or inside it?
pub(crate) fn within(path: &str, dir: &str) -> bool {
    // As bytes: `dir`'s length can fall inside a character of `path`.
    let (p, d) = (path.trim_end_matches('/').as_bytes(), dir.trim_end_matches('/').as_bytes());
    p.eq_ignore_ascii_case(d)
        || (p.len() > d.len() && p[..d.len()].eq_ignore_ascii_case(d) && (d.is_empty() || p[d.len()] == b'/'))
}

fn run(job: &Job) -> Outcome {
    let mut o = Outcome::default();
    job.set_phase(Phase::Preparing);
    let mut items = Vec::new();
    for (i, src) in job.paths.iter().enumerate() {
        if job.cancelled() {
            o.cancelled = true;
            break;
        }
        match prepare(job, src, job.back.get(i), &mut o) {
            Ok(Some(item)) => items.push(item),
            Ok(None) => {}
            Err(Fail::Cancelled) => o.cancelled = true,
            Err(Fail::Problem(title, text)) => {
                o.failed += 1;
                o.note(title, text);
            }
        }
    }
    let mut room = Room::default();
    for item in &items {
        if job.cancelled() {
            break;
        }
        room.frees_source = job.is_cut && VFS.same_volume(&item.src, &job.dest);
        count(job, item, &mut room);
    }
    // Room for it all? Checked before anything is written, as Explorer does.
    // A disk that fills up all the same, with something else writing too,
    // fails the file being written with the same reason.
    if !items.is_empty() && !job.cancelled() {
        if let Some(free) = VFS.free_bytes(&job.dest) {
            let need = room.peak.max(0) as u64;
            if need > free {
                crate::serial_println!("[COPY] {} bytes needed, {} free on {}", need, free, job.dest);
                o.failed += items.len();
                o.note(
                    job.title,
                    format!(
                        "There isn't enough space on the disk: {} needs {}, and {} is free",
                        name_of(&job.dest),
                        human_size(need),
                        human_size(free)
                    ),
                );
                return o;
            }
        }
    }
    job.copy_ms.store(now_ms(), Ordering::Release);
    job.set_phase(Phase::Copying);
    let mut buf = Vec::new();
    for item in &items {
        if job.cancelled() {
            o.cancelled = true;
            break;
        }
        let inside_failed = o.inside_failed;
        let result = if item.is_dir {
            copy_folder(job, item, &mut buf, &mut o)
        } else {
            copy_file(job, &item.src, &item.dest, item.replacing.as_deref(), job.is_cut, &mut buf)
        };
        match result {
            Ok(()) => {
                o.done += 1;
                // Not what was put into a folder or in a file's place.
                if !item.merge && item.replacing.is_none() && o.inside_failed == inside_failed {
                    if let Some(owner) = item.owner.clone() {
                        moved(job, &item.src, &item.dest, owner, &mut o);
                    }
                }
            }
            Err(Fail::Cancelled) => {
                o.cancelled = true;
                break;
            }
            Err(Fail::Problem(title, text)) => {
                o.failed += 1;
                o.note(title, text);
            }
        }
    }
    o
}

/// `src` has been moved to `dest`, whole: undo() can move it back. If this
/// was that, it's whose it was again.
fn moved(job: &Job, src: &str, dest: &str, owner: Ownership, o: &mut Outcome) {
    if let Some(back) = job.back.iter().find(|b| b.to == src) {
        access::put_ownership(dest, &back.owner);
    }
    o.moved.push(Moved { from: String::from(src), to: String::from(dest), owner });
}

/// Settle `src`'s name in the destination and check it may go there; a
/// move within the volume is done here (Ok(None)), as is a skip. `back`: it's
/// going back where that says.
fn prepare(job: &Job, src: &str, back: Option<&Moved>, o: &mut Outcome) -> Result<Option<Item>, Fail> {
    let p = &job.permit;
    let name = name_of(src);
    let st = VFS.stat(src).ok_or_else(|| Fail::Problem(job.title, format!("{} is no longer there", src)))?;
    let mut dest = back.map_or_else(|| join_in(&job.dest, name), |b| b.from.clone());
    if back.is_some() && !VFS.stat(&job.dest).is_some_and(|s| s.is_dir) {
        return Err(Fail::Problem(job.title, format!("{} can't go back: {} is no longer there", name, job.dest)));
    }
    // (Undoing a rename may change only the case of its letters.)
    let recased = back.is_some() && dest != src && dest.eq_ignore_ascii_case(src);
    let same = dest.eq_ignore_ascii_case(src) && !recased;
    if same && job.is_cut {
        // Moved to where it already is.
        o.done += 1;
        return Ok(None);
    }
    if st.is_dir {
        o.folders = true;
        if within(&job.dest, src) {
            return Err(Fail::Problem(job.title, format!("{} can't be copied into itself", name)));
        }
    }
    if job.is_cut && VFS.holds_mount(src) {
        return Err(Fail::Problem(job.title, format!("{} holds a disk, so it can't be moved", name)));
    }
    let taken = || Fail::Problem(job.title, format!("There's no free name for {} in {}", name, job.dest));
    let mut replacing = None;
    let mut merge = false;
    if let Some(there) = VFS.stat(&dest).filter(|_| !recased) {
        match job.clash {
            _ if same => dest = free_name(&dest, st.is_dir).ok_or_else(taken)?,
            Clash::KeepBoth => dest = free_name(&dest, st.is_dir).ok_or_else(taken)?,
            Clash::Skip => {
                o.skipped += 1;
                return Ok(None);
            }
            Clash::Replace => match (st.is_dir, there.is_dir) {
                (false, false) => {
                    if !p.may_replace(&dest) {
                        return Err(access(format!("You can't replace {}", dest)));
                    }
                    replacing = Some(dest.clone());
                    // Copied beside it first: the old file goes only once
                    // the new one is there.
                    dest = free_name(&dest, false).ok_or_else(taken)?;
                }
                (true, true) => merge = true,
                (false, true) => return Err(Fail::Problem(job.title,
                    format!("A folder named {} is already there; it can't be replaced by a file", name))),
                (true, false) => return Err(Fail::Problem(job.title,
                    format!("A file named {} is already there; it can't be replaced by a folder", name))),
            },
        }
    }
    if !p.may(src, Op::Read) {
        return Err(access(format!("You can't open {}", src)));
    }
    if !p.may(&dest, Op::Write) {
        return Err(access(format!("You can't change {}", dest)));
    }
    if job.is_cut && !p.may(src, Op::Delete) {
        return Err(access(cant_move(src)));
    }
    let owner = job.is_cut.then(|| access::ownership(src));
    if job.is_cut && !merge {
        // A move within one volume is a rename (the owner goes with it).
        note_created(p.uid(), &dest);
        if VFS.rename(src, &dest).is_ok() {
            match (replacing, owner) {
                (Some(old), _) => swap_in(job, &dest, &old)?,
                (None, Some(owner)) => moved(job, src, &dest, owner, o),
                (None, None) => {}
            }
            o.done += 1;
            return Ok(None);
        }
    }
    Ok(Some(Item { src: String::from(src), dest, is_dir: st.is_dir, replacing, merge, owner }))
}

/// The new copy at `new` takes the place of `old`. If that fails the new
/// one stays, under its own name.
pub(crate) fn swap_in(job: &Job, new: &str, old: &str) -> Result<(), Fail> {
    if VFS.delete_file(old).is_err() || VFS.rename(new, old).is_err() {
        return Err(Fail::Problem(job.title, format!("{} couldn't be replaced; the new copy is {}", old, name_of(new))));
    }
    Ok(())
}

/// Add `item`'s files and bytes to the job's totals.
/// The space a job takes on the destination's disk as it goes, in the
/// order it copies: the most it needs at once is `peak`.
#[derive(Default)]
struct Room {
    /// Bytes taken so far (less once files are given back).
    used: i64,
    peak: i64,
    /// Each source file is deleted once copied, on the destination's disk
    /// (a move into a folder of the same name there).
    frees_source: bool,
}

impl Room {
    /// A file of `size` bytes copied; `replaces` bytes, the file it takes
    /// the place of, given back once it's written.
    fn add(&mut self, size: u64, replaces: u64) {
        self.used += size as i64;
        self.peak = self.peak.max(self.used);
        self.used -= replaces as i64;
        if self.frees_source {
            self.used -= size as i64;
        }
    }
}

/// Add up `item`'s files for the bar, and the space they take for `room`.
/// It goes through folders in the order `copy_folder` does.
fn count(job: &Job, item: &Item, room: &mut Room) {
    let replaced_size = |path: &str| match VFS.stat(path) {
        Some(st) if !st.is_dir => st.size,
        _ => 0,
    };
    if !item.is_dir {
        let size = VFS.stat(&item.src).map_or(0, |st| st.size);
        job.total_bytes.fetch_add(size, Ordering::Relaxed);
        job.total_files.fetch_add(1, Ordering::Relaxed);
        room.add(size, item.replacing.as_deref().map_or(0, replaced_size));
        return;
    }
    let mut stack = vec![(item.src.clone(), item.dest.clone())];
    while let Some((dir, to)) = stack.pop() {
        if job.cancelled() {
            return;
        }
        let Ok(list) = VFS.list_dir(&dir) else { continue };
        for e in list {
            if e.name == "." || e.name == ".." {
                continue;
            }
            if e.file_type == crate::fs::vfs::FileType::Directory {
                stack.push((join_in(&dir, &e.name), join_in(&to, &e.name)));
            } else {
                job.total_bytes.fetch_add(e.size, Ordering::Relaxed);
                job.total_files.fetch_add(1, Ordering::Relaxed);
                // Only a merge has files already there to replace.
                let replaces = if item.merge { replaced_size(&join_in(&to, &e.name)) } else { 0 };
                room.add(e.size, replaces);
            }
        }
        crate::sched::kthread::yield_if_slice_used(4);
    }
}

/// Copy the folder `item.src` to `item.dest` (into it, if merging), and
/// with a move delete what was copied. Files that fail are counted in
/// `o.inside_failed`; the folder itself still counts as done.
fn copy_folder(job: &Job, item: &Item, buf: &mut Vec<u8>, o: &mut Outcome) -> Result<(), Fail> {
    let p = &job.permit;
    if !item.merge {
        VFS.create_dir(&item.dest).map_err(|e| unwritable(job, &item.dest, e))?;
        note_created(p.uid(), &item.dest);
    }
    // The folders gone through, deleted last (deepest first) after a move.
    let mut walked = vec![item.src.clone()];
    let mut stack = vec![(item.src.clone(), item.dest.clone())];
    while let Some((from, to)) = stack.pop() {
        if job.cancelled() {
            return Err(Fail::Cancelled);
        }
        let list = match VFS.list_dir(&from) {
            Ok(l) => l,
            Err(_) => {
                o.inside_failed += 1;
                o.note(job.title, format!("{} couldn't be read", from));
                continue;
            }
        };
        for e in list {
            if e.name == "." || e.name == ".." {
                continue;
            }
            let (src, dest) = (join_in(&from, &e.name), join_in(&to, &e.name));
            if e.file_type == crate::fs::vfs::FileType::Directory {
                match VFS.stat(&dest) {
                    Some(st) if st.is_dir => {}
                    Some(_) => {
                        o.inside_failed += 1;
                        o.note(job.title, format!("A file named {} is in the way in {}", e.name, to));
                        continue;
                    }
                    None => {
                        if !p.may(&src, Op::Read) || !p.may(&dest, Op::Write) {
                            o.inside_failed += 1;
                            o.note("Access", format!("You can't copy {}", src));
                            continue;
                        }
                        if let Err(e) = VFS.create_dir(&dest) {
                            o.inside_failed += 1;
                            if let Fail::Problem(title, text) = unwritable(job, &dest, e) {
                                o.note(title, text);
                            }
                            continue;
                        }
                        note_created(p.uid(), &dest);
                    }
                }
                walked.push(src.clone());
                stack.push((src, dest));
                continue;
            }
            // A file: one already there is replaced (only when merging, as
            // a folder just made is empty).
            let result = match VFS.stat(&dest) {
                Some(st) if st.is_dir => Err(Fail::Problem(job.title, format!("A folder named {} is in the way in {}", e.name, to))),
                Some(_) if !p.may_replace(&dest) => Err(access(format!("You can't replace {}", dest))),
                Some(_) => match free_name(&dest, false) {
                    Some(beside) => copy_file(job, &src, &beside, Some(&dest), job.is_cut, buf),
                    None => Err(Fail::Problem(job.title, format!("There's no free name for {} in {}", e.name, to))),
                },
                None => copy_file(job, &src, &dest, None, job.is_cut, buf),
            };
            match result {
                Ok(()) => {}
                Err(Fail::Cancelled) => return Err(Fail::Cancelled),
                Err(Fail::Problem(title, text)) => {
                    // Its bytes count as gone through, so the bar still
                    // reaches the end.
                    job.done_bytes.fetch_add(e.size, Ordering::Relaxed);
                    job.done_files.fetch_add(1, Ordering::Relaxed);
                    o.inside_failed += 1;
                    o.note(title, text);
                }
            }
        }
    }
    if job.is_cut {
        // Deepest first; one with something left in it (a file that
        // couldn't be moved) stays.
        for dir in walked.iter().rev() {
            let _ = VFS.delete_file(dir);
        }
    }
    Ok(())
}

/// Copy the file `src` to `dest` (a name not taken), streaming it; then
/// put it in `replacing`'s place, and with `delete_src` delete `src`. On
/// failure or cancel, the part written is deleted.
fn copy_file(job: &Job, src: &str, dest: &str, replacing: Option<&str>, delete_src: bool, buf: &mut Vec<u8>) -> Result<(), Fail> {
    let p = &job.permit;
    if !p.may(src, Op::Read) {
        return Err(access(format!("You can't open {}", src)));
    }
    if !p.may(dest, Op::Write) {
        return Err(access(format!("You can't change {}", dest)));
    }
    if delete_src && !p.may(src, Op::Delete) {
        return Err(access(cant_move(src)));
    }
    *job.current.lock() = String::from(name_of(src));
    let unreadable = || Fail::Problem(job.title, format!("{} couldn't be read", src));
    let unwritable = |e: VfsError| unwritable(job, dest, e);
    let from = VFS.open(src).map_err(|_| unreadable())?;
    let (len, mtime) = (from.len(), from.mtime());
    VFS.write_file(dest, &[]).map_err(unwritable)?;
    note_created(p.uid(), dest);
    let streamed = (|| -> Result<(), Fail> {
        let to = VFS.open(dest).map_err(unwritable)?;
        if buf.len() < CHUNK {
            buf.resize(CHUNK, 0);
        }
        let mut off = 0u64;
        while off < len {
            if job.cancelled() {
                return Err(Fail::Cancelled);
            }
            let want = (len - off).min(CHUNK as u64) as usize;
            let n = from.read_at(off, &mut buf[..want]).map_err(|_| unreadable())?;
            if n == 0 {
                return Err(unreadable());
            }
            to.write_at(off, &buf[..n]).map_err(unwritable)?;
            off += n as u64;
            job.done_bytes.fetch_add(n as u64, Ordering::Relaxed);
            crate::sched::kthread::yield_if_slice_used(4);
        }
        // Its modification time goes with it, as Explorer keeps it.
        if mtime != 0 {
            to.set_mtime(mtime).map_err(unwritable)?;
        }
        to.sync().map_err(unwritable)
    })();
    if let Err(e) = streamed {
        let _ = VFS.delete_file(dest);
        return Err(e);
    }
    job.done_files.fetch_add(1, Ordering::Relaxed);
    if let Some(old) = replacing {
        swap_in(job, dest, old)?;
    }
    if delete_src && VFS.delete_file(src).is_err() {
        return Err(Fail::Problem(job.title, format!("{} was copied but couldn't be deleted", src)));
    }
    Ok(())
}

// -----| Undo |-----

/// Something moved or renamed, from one path to another, and whose it was
/// there.
#[derive(Clone)]
struct Moved {
    from: String,
    to: String,
    owner: Ownership,
}

/// What undo() can put back.
enum Change {
    Moved(Vec<Moved>),
    Renamed(Moved),
    /// Into the Recycle Bin: what they're called there.
    Deleted(Vec<String>),
}

/// The latest changes, latest last, and who made them. Forgotten when they
/// sign out.
static CHANGES: Mutex<Vec<(u32, Change)>> = Mutex::new(Vec::new());
const MAX_CHANGES: usize = 50;

fn remember(uid: u32, change: Change) {
    let mut c = CHANGES.lock();
    if c.len() >= MAX_CHANGES {
        c.remove(0);
    }
    c.push((uid, change));
}

/// The signed-in user renamed `from` to `to`; it was `owner`'s.
pub fn renamed(from: &str, to: &str, owner: Ownership) {
    remember(access::session_uid(), Change::Renamed(Moved { from: String::from(from), to: String::from(to), owner }));
}

/// The signed-in user deleted these (their names in the Recycle Bin).
pub fn deleted(ids: Vec<String>) {
    if !ids.is_empty() {
        remember(access::session_uid(), Change::Deleted(ids));
    }
}

/// At sign-out: what they did is theirs to undo.
pub fn forget_changes() {
    CHANGES.lock().clear();
}

/// What undo() would do, for a menu. None: nothing.
pub fn undo_label() -> Option<&'static str> {
    let me = access::session_uid();
    CHANGES.lock().last().filter(|(uid, _)| *uid == me).map(|(_, c)| match c {
        Change::Moved(_) => "Undo move",
        Change::Renamed(_) => "Undo rename",
        Change::Deleted(_) => "Undo delete",
    })
}

/// Put back what was last moved, renamed or deleted (Ctrl+Z in a File
/// Manager or on the desktop, or Undo in their menus). No File Manager may be
/// locked. False if there's nothing.
pub fn undo() -> bool {
    let me = access::session_uid();
    let change = {
        let mut c = CHANGES.lock();
        c.retain(|(uid, _)| *uid == me);
        c.pop()
    };
    let (moves, verb) = match change {
        None => return false,
        Some((_, Change::Deleted(ids))) => {
            let mut items = crate::userland::recycle::list();
            items.retain(|i| ids.contains(&i.id));
            if items.is_empty() {
                crate::gui::desktop::notify(crate::gui::desktop::NotifCategory::Warning, "Undo", "What was deleted isn't in the Recycle Bin any more");
            } else {
                crate::userland::apps::restore_and_report(&items);
            }
            return true;
        }
        Some((_, Change::Moved(m))) => (m, "Moved back"),
        Some((_, Change::Renamed(m))) => (vec![m], "Renamed back"),
    };
    put_back(moves, verb);
    true
}

/// A job for each folder that `moves` were from.
fn put_back(mut moves: Vec<Moved>, verb: &'static str) {
    while let Some(first) = moves.first() {
        let dir = parent_dir(&first.from);
        let (these, rest) = moves.into_iter().partition(|m| parent_dir(&m.from) == dir);
        moves = rest;
        let these: Vec<Moved> = these;
        let paths = these.iter().map(|m| m.to.clone()).collect();
        queue(paths, dir, true, Clash::KeepBoth, "Undo", verb, None, these);
    }
}

// -----| The desktop's side |-----

/// From the desktop's loop: report finished jobs, and read again the
/// folders running ones write to. True if the screen needs drawing again
/// (a card changed or a job ended).
pub fn poll(ms: u64) -> bool {
    let (finished, running, shown) = {
        let mut jobs = JOBS.lock();
        let finished: Vec<Arc<Job>> = jobs.iter().filter(|j| j.phase() == Phase::Finished).cloned().collect();
        jobs.retain(|j| j.phase() != Phase::Finished);
        let running: Vec<String> = jobs.iter().filter(|j| j.phase() == Phase::Copying).map(|j| j.dest.clone()).collect();
        let shown = jobs.iter().any(|j| ms.saturating_sub(j.queued_ms) >= SHOW_AFTER_MS);
        (finished, running, shown)
    };
    for job in &finished {
        report(job);
    }
    let listed = crate::userland::zip_viewer::poll();
    if !running.is_empty() && ms.saturating_sub(LAST_REFRESH.load(Ordering::Relaxed)) >= REFRESH_MS {
        LAST_REFRESH.store(ms, Ordering::Relaxed);
        for dest in &running {
            crate::userland::apps::refresh_file_managers_in(dest);
        }
    }
    let repaint = shown && ms.saturating_sub(LAST_REPAINT.load(Ordering::Relaxed)) >= REPAINT_MS;
    if repaint {
        LAST_REPAINT.store(ms, Ordering::Relaxed);
    }
    !finished.is_empty() || repaint || listed
}

/// A job ended: say how it went, and read again every folder it changed.
fn report(job: &Job) {
    use crate::gui::desktop::{notify, NotifCategory};
    let Some(mut o) = job.outcome.lock().take() else { return };
    let moved = core::mem::take(&mut o.moved);
    let mut can_undo = false;
    if job.back.is_empty() {
        if !moved.is_empty() {
            can_undo = true;
            remember(job.permit.uid(), Change::Moved(moved));
        }
    } else if o.cancelled {
        // What hasn't gone back still can.
        let rest: Vec<Moved> = job.back.iter().filter(|b| !moved.iter().any(|m| m.from == b.to)).cloned().collect();
        if !rest.is_empty() {
            remember(job.permit.uid(), Change::Moved(rest));
        }
    }
    if job.task.is_some() {
        for (kind, title, text) in &o.notes {
            notify(*kind, title, text);
        }
        crate::userland::apps::refresh_file_managers_in(&job.dest);
        crate::userland::apps::refresh_file_managers_in(&parent_dir(&job.dest));
        return;
    }
    let noun = |n: usize| match (o.folders, n) {
        (true, 1) => String::from("1 item"),
        (true, n) => format!("{} items", n),
        (false, 1) => String::from("1 file"),
        (false, n) => format!("{} files", n),
    };
    let text = if o.cancelled {
        format!("Cancelled: {} {} of {}", job.verb.to_ascii_lowercase(), o.done, noun(job.paths.len()))
    } else if o.done == 0 && o.skipped == 0 && o.failed > 0 {
        // Why is the notification above (problem).
        format!("Nothing was {}", job.verb.to_ascii_lowercase())
    } else {
        let mut t = format!("{} {}", job.verb, noun(o.done));
        if o.skipped > 0 { t.push_str(&format!("; skipped {}", o.skipped)); }
        if o.failed > 0 { t.push_str(&format!("; {} could not be", o.failed)); }
        if o.inside_failed > 0 {
            t.push_str(&format!("; {} inside could not be", o.inside_failed));
        }
        if can_undo { t.push_str(". Ctrl+Z undoes it."); }
        t
    };
    let kind = if o.cancelled {
        NotifCategory::Info
    } else if o.failed == 0 && o.inside_failed == 0 {
        NotifCategory::Success
    } else {
        NotifCategory::Warning
    };
    if let Some((title, problem)) = o.problem.as_ref() {
        notify(NotifCategory::Warning, title, problem);
    }
    notify(kind, job.title, &text);
    crate::userland::apps::refresh_file_managers_in(&job.dest);
    if job.is_cut {
        for p in &job.paths {
            crate::userland::apps::refresh_file_managers_in(&parent_dir(p));
        }
    }
}

/// The cards on show, newest at the top, the oldest just above the
/// taskbar (where notifications start: they go above these).
fn cards() -> Vec<(Arc<Job>, Rect)> {
    let now = now_ms();
    let jobs = JOBS.lock();
    // At the main display's right, above its taskbar.
    let (mx, mw, _) = crate::gui::desktop::main_display();
    let x = mx + mw as i32 - CARD_W as i32 - 8;
    let mut y = crate::gui::desktop::work_area().1 - 8;
    let mut out = Vec::new();
    for j in jobs.iter() {
        if j.phase() == Phase::Finished || now.saturating_sub(j.queued_ms) < SHOW_AFTER_MS {
            continue;
        }
        y -= CARD_H as i32;
        out.push((j.clone(), Rect::new(x, y, CARD_W, CARD_H)));
        y -= CARD_GAP;
    }
    out
}

/// The height the cards take above the taskbar (gaps included).
pub fn stack_height() -> i32 {
    let n = cards().len() as i32;
    if n == 0 { 0 } else { n * (CARD_H as i32 + CARD_GAP) }
}

fn cancel_rect(card: Rect) -> Rect {
    Rect::new(card.x + card.w as i32 - 28, card.y + 6, 22, 22)
}

/// "3.4 MB" for the card.
fn size(n: u64) -> String {
    human_size(n)
}

/// "2 min", "15 s".
fn duration(secs: u64) -> String {
    if secs >= 3600 {
        format!("{} h {} min", secs / 3600, secs % 3600 / 60)
    } else if secs >= 60 {
        format!("{} min", (secs + 30) / 60)
    } else {
        format!("{} s", secs.max(1))
    }
}

/// The cards: what each job is doing, a bar, and a button to cancel it.
pub fn paint() {
    let shown = cards();
    if shown.is_empty() {
        return;
    }
    let r = Renderer::new(0);
    let p = crate::gui::gui_toolkit::ACTIVE_THEME.lock().palette;
    let now = now_ms();
    for (job, c) in shown {
        r.fill_rect(c, p.surface);
        r.stroke_rect(c, p.border);
        r.fill_rect(Rect::new(c.x, c.y, 4, c.h), p.accent);
        let doing = if job.is_cut { "Moving" } else { "Copying" };
        let n = job.paths.len();
        let what = if let [one] = &job.paths[..] { String::from(name_of(one)) } else { format!("{} items", n) };
        let to = if job.dest == "/" { "/" } else { name_of(&job.dest) };
        let (total, done) = (job.total_bytes.load(Ordering::Relaxed), job.done_bytes.load(Ordering::Relaxed));
        let pct = if total == 0 { 0 } else { (done.min(total) * 100 / total) as u32 };
        let phase = job.phase();
        let pct_text = if phase == Phase::Copying { format!("{}%", pct) } else { String::new() };
        let room = c.w as i32 - 24 - 30 - r.text_width(&pct_text) - 8;
        let title = match &job.task {
            Some(task) => task.doing(),
            None => format!("{} {} to {}", doing, what, to),
        };
        let title = r.fit_text(&title, room);
        r.draw_text(&title, c.x + 14, c.y + 10, p.text_primary);
        let pw = r.text_width(&pct_text);
        r.draw_text(&pct_text, cancel_rect(c).x - 8 - pw, c.y + 10, p.text_secondary);

        // Cancel: an X.
        let b = cancel_rect(c);
        r.fill_rect(b, p.background);
        r.stroke_rect(b, p.border);
        let xw = r.text_width("x");
        r.draw_text("x", b.x + (b.w as i32 - xw) / 2, b.y + 4, p.text_primary);

        // The bar.
        let bar = Rect::new(c.x + 14, c.y + 34, c.w - 28, 8);
        r.fill_rect(bar, p.background);
        r.stroke_rect(bar, p.border);
        if phase == Phase::Copying && pct > 0 {
            r.fill_rect(Rect::new(bar.x + 1, bar.y + 1, (bar.w - 2) * pct / 100, bar.h - 2), p.accent);
        }

        let (line1, line2) = if job.cancelled() {
            (String::from("Cancelling..."), String::new())
        } else {
            match phase {
                Phase::Waiting => (String::from("Waiting for the one before it"), String::new()),
                Phase::Preparing => {
                    let files = job.total_files.load(Ordering::Relaxed);
                    (String::from("Getting ready..."),
                     if files > 0 { format!("{} files, {} so far", files, size(total)) } else { String::new() })
                }
                Phase::Copying | Phase::Finished => {
                    let current = job.current.lock().clone();
                    let elapsed = now.saturating_sub(job.copy_ms.load(Ordering::Relaxed));
                    let mut line = format!("{} of {}", size(done), size(total));
                    // Speed and time left once there's enough to go on.
                    if elapsed >= 1500 && done > 0 {
                        let per_s = done * 1000 / elapsed;
                        line.push_str(&format!(", {}/s", size(per_s)));
                        if per_s > 0 && total > done {
                            line.push_str(&format!(", {} left", duration((total - done) / per_s)));
                        }
                    }
                    (current, line)
                }
            }
        };
        let room = c.w as i32 - 28;
        r.draw_text(&r.fit_text(&line1, room), c.x + 14, c.y + 50, p.text_secondary);
        r.draw_text(&r.fit_text(&line2, room), c.x + 14, c.y + 68, p.text_secondary);
    }
}

/// A press at (x, y): true if a card took it (its X cancels the job).
pub fn pointer_press(x: i32, y: i32) -> bool {
    for (job, c) in cards() {
        if !c.contains(x, y) {
            continue;
        }
        if cancel_rect(c).contains(x, y) {
            job.cancel.store(true, Ordering::Release);
        }
        return true;
    }
    false
}
