// -----| Mesh sync: /mesh kept the same on every paired node |-----
//
// Each node keeps a record of what's in its own /mesh and asks its paired
// nodes for theirs. A node only ever changes its own files: it reads the
// other's list, fetches what is newer there (a DFS read), checks its
// SHA-256 and puts it in place. Nothing is pushed.
//
// Which copy is newer isn't decided by clocks. Every record carries a
// version vector: how many times each node has changed that file. One that
// has seen everything the other has, and more, is newer. If each has
// something the other hasn't, both were changed apart: the same node's copy
// wins on both sides, and the other copy is kept beside it as
// "name (PC-NAME).ext".
//
// A deleted file stays in the record as deleted, so it isn't fetched again.
// On the other nodes it goes to the Recycle Bin; that needs somebody signed
// in there, and waits until somebody is.
//
// What's asked, on the DFS port (7701), of a paired node only:
//   MeshSyncAsk    [replica 8] [generation u64]     the list last seen
//   MeshSyncList   [status u8] [replica 8] [generation u64] [count u32]
//                  and the records, when it isn't that list any more
//   MeshSyncNudge  "mine changed, ask me"; answered with an empty list
//
// The record is /etc/keys/mesh_sync.vms:
//   "VMS1" [replica 8] [on u8] [count u32] records [SHA-256 of it all]
// The replica id names this record in version vectors, not the node: if
// the file is lost or damaged a new record gets a new id, so its counts
// can't be mistaken for the old one's, and nothing is taken as deleted.
// INSTALL and UPDATE don't copy it (its files may not be there).
//
// Files over MAX_FILE aren't synced (one DFS read is one frame).

use alloc::collections::BTreeMap;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use core::cmp::Ordering;
use core::sync::atomic::{AtomicBool, AtomicU64, Ordering as Atomic};

use sha2::{Digest, Sha256};
use smoltcp::wire::Ipv4Address;
use spin::Mutex;

use crate::fs::vfs::{VfsError, VFS};
use crate::net::distributed::{decode_message, encode_message, DistributedFs, MessageType, DFS_PORT};
use crate::net::mesh_link::{Link, LinkError, MAX_FRAME};
use crate::security::access::MESH_SHARED;

pub const STATE_PATH: &str = "/etc/keys/mesh_sync.vms";
const MAGIC: &[u8; 4] = b"VMS1";
/// A file being fetched, until it's whole and checked.
const TEMP: &str = "/var/cache/mesh_sync.tmp";
/// Names the file being replaced while neither copy is in /mesh, so a
/// power cut then isn't taken for the user deleting it.
const REPLACING: &str = "/var/cache/mesh_sync.now";

/// The biggest file synced: a frame, less room for its header.
pub const MAX_FILE: u64 = MAX_FRAME as u64 - 4096;
const MAX_RECORDS: usize = 20_000;
const MAX_NODES: usize = 255;

/// A change is looked at once nothing more has changed for this long: more
/// than the 2 s a FAT file's time counts in, so a later change shows in it.
const SETTLE_MS: u64 = 3_000;
/// ...or once it has waited this long, if things keep changing.
const SETTLE_MAX_MS: u64 = 30_000;
/// Nodes tell each other of changes; this is for a message that got lost.
const ASK_EVERY_MS: u64 = 60_000;
const RETRY_MS: u64 = 2_000;
const RETRY_MAX_MS: u64 = 60_000;
/// A node that has sync off, or isn't ready.
const NOT_READY_MS: u64 = 15_000;
/// A file here that's open or couldn't be read: looked at again after.
const BUSY_MS: u64 = 5_000;
const JOB_TIMEOUT_MS: u64 = 15_000;

const LIST_SAME: u8 = 0;
const LIST_FULL: u8 = 1;
/// Sync is off there, or its files haven't been looked at yet.
const LIST_NONE: u8 = 2;

type Id = [u8; 8];

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Kind {
    Deleted = 0,
    File = 1,
    Dir = 2,
}

/// One name in /mesh ("a/b.txt"), as some node has it.
#[derive(Clone, Debug)]
struct Rec {
    name: String,
    kind: Kind,
    size: u64,
    hash: [u8; 32],
    /// The version vector, by replica id: (id, changes it has made).
    seen: Vec<(Id, u64)>,
    /// This node's own: the file's time when it was last read.
    mtime: i64,
}

impl Rec {
    fn same_content(&self, o: &Rec) -> bool {
        self.kind == o.kind && (self.kind != Kind::File || self.hash == o.hash)
    }

    fn count(&self, id: &Id) -> u64 {
        self.seen.iter().find(|(i, _)| i == id).map_or(0, |(_, n)| *n)
    }

    /// Which of two versions is newer; None: changed on both sides.
    fn age(&self, o: &Rec) -> Option<Ordering> {
        let more = self.seen.iter().any(|(i, n)| *n > o.count(i));
        let less = o.seen.iter().any(|(i, n)| *n > self.count(i));
        match (more, less) {
            (true, true) => None,
            (true, false) => Some(Ordering::Greater),
            (false, true) => Some(Ordering::Less),
            (false, false) => Some(Ordering::Equal),
        }
    }

    fn merge_seen(&mut self, o: &Rec) {
        for (id, n) in &o.seen {
            match self.seen.iter_mut().find(|(i, _)| i == id) {
                Some((_, m)) => *m = (*m).max(*n),
                None => self.seen.push((*id, *n)),
            }
        }
    }

    fn bump(&mut self, me: &Id) {
        match self.seen.iter_mut().find(|(i, _)| i == me) {
            Some((_, n)) => *n = n.saturating_add(1),
            None => self.seen.push((*me, 1)),
        }
    }

    /// Of two versions changed apart, does this one win? Both nodes must
    /// say the same: a folder, then a file, then a deletion; then by hash.
    fn wins(&self, o: &Rec) -> bool {
        (self.kind as u8, self.hash) > (o.kind as u8, o.hash)
    }

    fn put(&self, out: &mut Vec<u8>) {
        out.push(self.kind as u8);
        out.extend_from_slice(&(self.name.len() as u16).to_le_bytes());
        out.extend_from_slice(self.name.as_bytes());
        out.extend_from_slice(&self.size.to_le_bytes());
        out.extend_from_slice(&self.hash);
        out.push(self.seen.len() as u8);
        for (id, n) in &self.seen {
            out.extend_from_slice(id);
            out.extend_from_slice(&n.to_le_bytes());
        }
    }

    fn take(r: &mut Reader) -> Option<Rec> {
        let kind = match r.u8()? {
            0 => Kind::Deleted,
            1 => Kind::File,
            2 => Kind::Dir,
            _ => return None,
        };
        let len = r.u16()? as usize;
        let name = String::from(core::str::from_utf8(r.bytes(len)?).ok()?);
        let size = r.u64()?;
        let hash = r.bytes(32)?.try_into().ok()?;
        let n = r.u8()? as usize;
        if n == 0 || n > MAX_NODES {
            return None;
        }
        let mut seen = Vec::with_capacity(n);
        for _ in 0..n {
            seen.push((r.bytes(8)?.try_into().ok()?, r.u64()?));
        }
        Some(Rec { name, kind, size, hash, seen, mtime: 0 })
    }
}

struct Reader<'a>(&'a [u8]);

impl<'a> Reader<'a> {
    fn bytes(&mut self, n: usize) -> Option<&'a [u8]> {
        if self.0.len() < n {
            return None;
        }
        let (a, b) = self.0.split_at(n);
        self.0 = b;
        Some(a)
    }
    fn u8(&mut self) -> Option<u8> {
        self.bytes(1).map(|b| b[0])
    }
    fn u16(&mut self) -> Option<u16> {
        self.bytes(2).map(|b| u16::from_le_bytes([b[0], b[1]]))
    }
    fn u32(&mut self) -> Option<u32> {
        Some(u32::from_le_bytes(self.bytes(4)?.try_into().ok()?))
    }
    fn u64(&mut self) -> Option<u64> {
        Some(u64::from_le_bytes(self.bytes(8)?.try_into().ok()?))
    }
}

/// Names are told apart as the disk does (FAT): not by case.
fn key(name: &str) -> String {
    name.to_lowercase()
}

/// Where `name` is on this machine. None for one that could be a place
/// outside /mesh.
fn path_of(name: &str) -> Option<String> {
    if name.is_empty() || name.split('/').any(|p| p.is_empty() || p != p.trim()) {
        return None;
    }
    DistributedFs::shared_path(&format!("/{}", name))
}

// -----| what changed here |-----

/// Names in /mesh written, made, renamed or deleted since the last look,
/// and whether there were too many to keep (then everything is read).
static CHANGED: Mutex<(Vec<String>, bool)> = Mutex::new((Vec::new(), false));
static ANY_CHANGED: AtomicBool = AtomicBool::new(false);
static CHANGED_AT: AtomicU64 = AtomicU64::new(0);
/// When the first of them changed.
static CHANGED_SINCE: AtomicU64 = AtomicU64::new(0);

/// The file system changed `path` (vfs::note_changed).
pub fn noted(path: &str) {
    let root = MESH_SHARED.len();
    if path.len() <= root || !path.is_char_boundary(root) || !path[..root].eq_ignore_ascii_case(MESH_SHARED) || path.as_bytes()[root] != b'/' {
        return;
    }
    let k = key(path[root..].trim_matches('/'));
    let mut c = CHANGED.lock();
    if !c.0.contains(&k) {
        if c.0.len() < 256 {
            c.0.push(k);
        } else {
            c.1 = true;
        }
    }
    CHANGED_AT.store(now(), Atomic::Relaxed);
    if !ANY_CHANGED.swap(true, Atomic::AcqRel) {
        CHANGED_SINCE.store(now(), Atomic::Relaxed);
    }
}

fn now() -> u64 {
    crate::arch::interrupts::TICKS.load(Atomic::Relaxed)
}

/// Is `k` one of `list`, or in a folder that is?
fn covers(list: &[String], k: &str) -> bool {
    list.iter().any(|d| k == d || (k.len() > d.len() && k.starts_with(d.as_str()) && k.as_bytes()[d.len()] == b'/'))
}

/// A look through /mesh: the listing at once, then a file read each tick.
struct Scan {
    /// By key: (name, is a folder, size, time).
    found: BTreeMap<String, (String, bool, u64, i64)>,
    to_read: Vec<String>,
    changed: bool,
}

// -----| the other nodes |-----

struct Peer {
    dh: [u8; 32],
    ip: Ipv4Address,
    name: String,
    here: bool,
    /// The list last worked through: its replica and generation.
    had: (Id, u64),
    /// The list being worked through, last first, and which it is.
    todo: Vec<Rec>,
    list: (Id, u64),
    /// Something in the list couldn't be done yet: ask for it again.
    again: bool,
    /// The record in hand was changed on both sides.
    conflict: bool,
    ask_at: u64,
    fails: u32,
    /// Connections for the file in hand that failed, and when to go on.
    tries: u32,
    go_on_at: u64,
    /// Tell it that something changed here, from this time on.
    nudge: Option<u64>,
    wrote: u32,
    deleted: u32,
    synced_at: Option<u64>,
}

impl Peer {
    fn retry_later(&mut self) {
        self.ask_at = now() + (RETRY_MS << self.fails.min(5)).min(RETRY_MAX_MS);
        self.fails = self.fails.saturating_add(1);
    }
}

enum What {
    Ask,
    Nudge,
    Fetch(Rec),
}

/// The one request under way.
struct Job {
    dh: [u8; 32],
    what: What,
    frame: Vec<u8>,
    link: Link,
    sent: bool,
}

struct Sync {
    on: bool,
    me: Id,
    recs: BTreeMap<String, Rec>,
    /// Goes up with every change to `recs`; starts anywhere, so a list from
    /// before a restart isn't taken for this one.
    generation: u64,
    /// /mesh has been looked through since the start.
    looked: bool,
    unsaved: bool,
    save_at: u64,
    scan: Option<Scan>,
    scan_at: u64,
    job: Option<Job>,
    peers: Vec<Peer>,
    peers_at: u64,
    too_big: Vec<String>,
    problem: Option<String>,
}

static SYNC: Mutex<Option<Sync>> = Mutex::new(None);

fn random_id() -> Id {
    let mut b = [0u8; 8];
    crate::net::mesh_trust::random(&mut b);
    b
}

/// Read a file's bytes for the record: its hash, size and time, unless it
/// changed meanwhile.
fn read_whole(path: &str) -> Option<([u8; 32], u64, i64)> {
    let before = VFS.stat(path)?;
    let data = VFS.read_file(path).ok()?;
    let after = VFS.stat(path)?;
    if before.is_dir || (before.size, before.mtime) != (after.size, after.mtime) || data.len() as u64 != after.size {
        return None;
    }
    Some((Sha256::digest(&data).into(), after.size, after.mtime))
}

impl Sync {
    fn load() -> Sync {
        let mut s = Sync {
            on: true,
            me: random_id(),
            recs: BTreeMap::new(),
            generation: u64::from_le_bytes(random_id()) >> 1,
            looked: false,
            unsaved: false,
            save_at: 0,
            scan: None,
            scan_at: 0,
            job: None,
            peers: Vec::new(),
            peers_at: 0,
            too_big: Vec::new(),
            problem: None,
        };
        match VFS.read_file(STATE_PATH) {
            Ok(b) => match Self::parse(&b) {
                Some((me, on, recs)) => {
                    s.me = me;
                    s.on = on;
                    s.recs = recs;
                }
                None => {
                    crate::serial_println!("[SYNC] {} is damaged: started again (nothing is taken as deleted)", STATE_PATH);
                    s.unsaved = true;
                }
            },
            Err(_) => s.unsaved = true,
        }
        // Stopped between taking a file away and putting its new copy there:
        // it's fetched again, not deleted.
        if let Ok(b) = VFS.read_file(REPLACING) {
            if let Ok(k) = core::str::from_utf8(&b) {
                let gone = s.recs.get(k).and_then(|r| path_of(&r.name)).is_some_and(|p| VFS.stat(&p).is_none());
                if gone {
                    s.recs.remove(k);
                    s.unsaved = true;
                }
            }
            let _ = VFS.delete_file(REPLACING);
        }
        let _ = VFS.delete_file(TEMP);
        s
    }

    fn parse(b: &[u8]) -> Option<(Id, bool, BTreeMap<String, Rec>)> {
        let (body, sum) = b.split_at(b.len().checked_sub(32)?);
        if Sha256::digest(body).as_slice() != sum {
            return None;
        }
        let mut r = Reader(body);
        if r.bytes(4)? != MAGIC {
            return None;
        }
        let me = r.bytes(8)?.try_into().ok()?;
        let on = r.u8()? != 0;
        let mut recs = BTreeMap::new();
        for _ in 0..r.u32()? {
            let mut rec = Rec::take(&mut r)?;
            rec.mtime = r.u64()? as i64;
            recs.insert(key(&rec.name), rec);
        }
        Some((me, on, recs))
    }

    fn save(&mut self) {
        let mut b = MAGIC.to_vec();
        b.extend_from_slice(&self.me);
        b.push(self.on as u8);
        b.extend_from_slice(&(self.recs.len() as u32).to_le_bytes());
        // One that changed and hasn't been read again yet goes in with no
        // time, so it's read after a restart even if it looks the same.
        let (names, all) = CHANGED.lock().clone();
        for (k, r) in &self.recs {
            r.put(&mut b);
            let mtime = if all || covers(&names, k) { 0 } else { r.mtime };
            b.extend_from_slice(&mtime.to_le_bytes());
        }
        let sum = Sha256::digest(&b);
        b.extend_from_slice(&sum);
        let _ = VFS.create_dir("/etc/keys");
        self.unsaved = VFS.write_file(STATE_PATH, &b).is_err();
        self.save_at = now() + 2_000;
    }

    /// The record changed: other nodes should hear of it.
    fn changed(&mut self) {
        self.generation += 1;
        self.unsaved = true;
    }

    // -----| looking through /mesh |-----

    fn start_scan(&mut self) {
        ANY_CHANGED.store(false, Atomic::Release);
        let (names, all) = core::mem::take(&mut *CHANGED.lock());
        let mut found = BTreeMap::new();
        let mut dirs = alloc::vec![String::new()];
        let mut ok = true;
        while let Some(dir) = dirs.pop() {
            let at = if dir.is_empty() { String::from(MESH_SHARED) } else { format!("{}/{}", MESH_SHARED, dir) };
            let Ok(list) = VFS.list_dir(&at) else {
                ok = false;
                break;
            };
            for e in list {
                if e.name == "." || e.name == ".." {
                    continue;
                }
                let name = if dir.is_empty() { e.name.clone() } else { format!("{}/{}", dir, e.name) };
                if path_of(&name).is_none() {
                    continue;
                }
                let is_dir = e.file_type == crate::fs::vfs::FileType::Directory;
                if is_dir {
                    dirs.push(name.clone());
                }
                found.insert(key(&name), (name, is_dir, e.size, e.mtime));
            }
            if found.len() > MAX_RECORDS {
                ok = false;
                break;
            }
        }
        if !ok {
            // Never take files as deleted because the disk couldn't be read.
            self.problem = Some(if found.len() > MAX_RECORDS {
                format!("/mesh has more than {} files", MAX_RECORDS)
            } else {
                String::from("/mesh couldn't be read")
            });
            CHANGED.lock().1 = true;
            self.scan_at = now() + RETRY_MAX_MS;
            ANY_CHANGED.store(true, Atomic::Release);
            return;
        }
        self.problem = None;
        self.too_big.clear();
        let mut to_read = Vec::new();
        for (k, (name, is_dir, size, mtime)) in &found {
            if *is_dir {
                continue;
            }
            if *size > MAX_FILE {
                self.too_big.push(name.clone());
                continue;
            }
            let known = self.recs.get(k).is_some_and(|r| r.kind == Kind::File && r.size == *size && r.mtime == *mtime);
            if !known || all || covers(&names, k) {
                to_read.push(k.clone());
            }
        }
        self.scan = Some(Scan { found, to_read, changed: false });
    }

    /// One file of the look, or its end.
    fn step_scan(&mut self) {
        let Some(mut scan) = self.scan.take() else { return };
        if let Some(k) = scan.to_read.pop() {
            let name = scan.found[&k].0.clone();
            let path = path_of(&name).unwrap_or_default();
            // (Not one a program has open: it may be half written.)
            match (!crate::nt::file::in_use(&path)).then(|| read_whole(&path)).flatten() {
                Some((hash, size, mtime)) => {
                    let me = self.me;
                    let old = self.recs.get(&k);
                    let same = old.is_some_and(|r| r.kind == Kind::File && r.hash == hash);
                    let mut r = old.cloned().unwrap_or(Rec { name: name.clone(), kind: Kind::File, size, hash, seen: Vec::new(), mtime });
                    if !same {
                        r.name = name;
                        r.bump(&me);
                        scan.changed = true;
                    }
                    if !same || (r.size, r.mtime) != (size, mtime) {
                        (r.kind, r.size, r.hash, r.mtime) = (Kind::File, size, hash, mtime);
                        self.recs.insert(k, r);
                        self.unsaved = true;
                    }
                }
                // Being written, or gone again: looked at once more later.
                None => {
                    noted(&path);
                    self.scan_at = now() + BUSY_MS;
                }
            }
            self.scan = Some(scan);
            return;
        }
        // Folders, and what isn't there any more.
        let me = self.me;
        for (k, (name, is_dir, _, _)) in &scan.found {
            if !is_dir || self.recs.get(k).is_some_and(|r| r.kind == Kind::Dir) {
                continue;
            }
            let mut r = self.recs.remove(k).unwrap_or(Rec { name: name.clone(), kind: Kind::Dir, size: 0, hash: [0; 32], seen: Vec::new(), mtime: 0 });
            (r.name, r.kind, r.size, r.hash) = (name.clone(), Kind::Dir, 0, [0; 32]);
            r.bump(&me);
            self.recs.insert(k.clone(), r);
            scan.changed = true;
        }
        for (k, r) in self.recs.iter_mut() {
            if r.kind == Kind::Deleted || scan.found.contains_key(k) {
                continue;
            }
            if path_of(&r.name).is_some_and(|p| VFS.stat(&p).is_some()) {
                continue; // it came back during the look
            }
            (r.kind, r.size, r.hash, r.mtime) = (Kind::Deleted, 0, [0; 32], 0);
            r.bump(&me);
            scan.changed = true;
        }
        self.looked = true;
        if scan.changed {
            self.changed();
            for p in &mut self.peers {
                p.nudge = Some(0);
            }
        }
    }

    // -----| bringing in another node's changes |-----

    /// Is what's at `k` still what the record says? If not, somebody here
    /// has just changed it, and that's recorded first.
    fn as_recorded(&self, k: &str, path: &str) -> bool {
        if CHANGED.lock().0.iter().any(|c| c == k) {
            return false;
        }
        let st = VFS.stat(path);
        match self.recs.get(k) {
            Some(r) if r.kind == Kind::File => st.is_some_and(|s| !s.is_dir && s.size == r.size && s.mtime == r.mtime) && !crate::nt::file::in_use(path),
            Some(r) if r.kind == Kind::Dir => st.is_some_and(|s| s.is_dir),
            _ => st.is_none(),
        }
    }

    /// Take one record of a node's list. Some(job): its bytes are needed
    /// first. Err: it can't be done now.
    fn consider(&mut self, r: Rec, from: usize) -> Result<Option<Rec>, ()> {
        let k = key(&r.name);
        let Some(path) = path_of(&r.name) else { return Ok(None) };
        let mut new = r;
        if let Some(mine) = self.recs.get_mut(&k) {
            let age = mine.age(&new);
            if matches!(age, Some(Ordering::Greater | Ordering::Equal)) {
                return Ok(None);
            }
            if mine.same_content(&new) {
                mine.merge_seen(&new);
                self.changed();
                return Ok(None);
            }
            // Changed on both sides: the other node takes ours if it wins.
            // (If not, `new` counts as having seen ours only once it's in
            // place: until then it may have to be asked for again.)
            if age.is_none() && mine.wins(&new) {
                return Ok(None);
            }
        }
        if !self.as_recorded(&k, &path) {
            return Err(());
        }
        match new.kind {
            Kind::File if new.size > MAX_FILE => Err(()),
            Kind::File => {
                // A file where a folder is here: what was in the folder goes
                // first (later in the list). If that doesn't empty it,
                // something new here is in it, and the folder stays.
                if self.recs.get(&k).is_some_and(|m| m.kind == Kind::Dir) && !is_empty(&path) {
                    if self.peers[from].fails < 3 {
                        return Err(());
                    }
                    self.keep_folder(&k, &new);
                    return Ok(None);
                }
                Ok(Some(new))
            }
            Kind::Dir => {
                self.clear_way(&k, &path, &new, from)?;
                make_folder(&path)?;
                if let Some(mine) = self.recs.get(&k) {
                    new.merge_seen(mine);
                }
                self.recs.insert(k, new);
                self.changed();
                Ok(None)
            }
            Kind::Deleted => {
                match self.recs.get(&k).map(|m| m.kind) {
                    Some(Kind::File) => {
                        to_bin(&path)?;
                        self.peers[from].deleted += 1;
                    }
                    Some(Kind::Dir) => {
                        if !is_empty(&path) {
                            if self.peers[from].again {
                                return Err(()); // what's in it is still to go
                            }
                            // Something new here is in it: the folder stays.
                            self.keep_folder(&k, &new);
                            return Ok(None);
                        }
                        VFS.delete_file(&path).map_err(|_| ())?;
                    }
                    _ => {}
                }
                self.recs.insert(k, new);
                self.changed();
                Ok(None)
            }
        }
    }

    /// The folder at `k` stays, whatever `new` says: a newer version of it.
    fn keep_folder(&mut self, k: &str, new: &Rec) {
        let me = self.me;
        if let Some(m) = self.recs.get_mut(k) {
            m.merge_seen(new);
            m.bump(&me);
        }
        self.changed();
        for p in &mut self.peers {
            p.nudge = Some(0);
        }
    }

    /// Move what's at `path` out of the way of `new`: aside under another
    /// name if it was changed here as well, otherwise into the Recycle Bin
    /// if it's another kind of thing. A file that `new` simply replaces is
    /// left for the caller.
    fn clear_way(&mut self, k: &str, path: &str, new: &Rec, from: usize) -> Result<(), ()> {
        let Some(mine) = self.recs.get(k) else { return Ok(()) };
        let apart = self.peers[from].conflict;
        match mine.kind {
            Kind::Deleted => Ok(()),
            Kind::File if apart => {
                let to = beside(path).ok_or(())?;
                VFS.rename(path, &to).map_err(|_| ())?;
                let shown = path.rsplit('/').next().unwrap_or(path);
                crate::serial_println!("[SYNC] a file was changed on two nodes: both kept");
                crate::gui::desktop::notify(crate::gui::desktop::NotifCategory::Info, "Mesh",
                    &format!("{} was changed on two PCs. Both are in /mesh.", shown));
                Ok(())
            }
            Kind::File if new.kind == Kind::Dir => to_bin(path),
            Kind::File => Ok(()),
            Kind::Dir if new.kind == Kind::Dir => Ok(()),
            Kind::Dir => VFS.delete_file(path).map_err(|_| ()),
        }
    }

    /// The bytes of `new` have come: check them and put them in place.
    fn install(&mut self, mut new: Rec, data: &[u8], from: usize) -> Result<(), ()> {
        if data.len() as u64 != new.size || Sha256::digest(data).as_slice() != new.hash {
            return Err(()); // changed there since the list
        }
        let k = key(&new.name);
        let path = path_of(&new.name).ok_or(())?;
        if !self.as_recorded(&k, &path) {
            return Err(());
        }
        if let Some((dir, _)) = path.rsplit_once('/') {
            make_folder(dir)?;
        }
        if let Err(e) = VFS.write_file(TEMP, data) {
            let _ = VFS.delete_file(TEMP);
            if e == VfsError::NoSpace {
                self.problem = Some(String::from("the disk is full"));
            }
            return Err(());
        }
        let done = self.clear_way(&k, &path, &new, from).and_then(|_| {
            let replaces = VFS.stat(&path).is_some();
            if replaces {
                VFS.write_file(REPLACING, k.as_bytes()).map_err(|_| ())?;
                if VFS.delete_file(&path).is_err() {
                    let _ = VFS.delete_file(REPLACING);
                    return Err(());
                }
            }
            let mut r = VFS.rename(TEMP, &path).map_err(|_| ());
            if r.is_err() {
                r = VFS.write_file(&path, data).map_err(|_| ());
            }
            if r.is_ok() && replaces {
                let _ = VFS.delete_file(REPLACING);
            }
            r
        });
        if done.is_err() {
            let _ = VFS.delete_file(TEMP);
            if VFS.stat(&path).is_none() {
                // Ours is gone and theirs isn't there: not a deletion.
                self.recs.remove(&k);
                self.changed();
            }
            return Err(());
        }
        let st = VFS.stat(&path).ok_or(())?;
        new.mtime = st.mtime;
        if let Some(mine) = self.recs.get(&k) {
            new.merge_seen(mine);
        }
        self.recs.insert(k, new);
        self.changed();
        self.peers[from].wrote += 1;
        Ok(())
    }

    /// A list has come from `self.peers[i]`.
    fn listed(&mut self, i: usize, payload: &[u8]) -> Option<()> {
        let mut r = Reader(payload);
        let status = r.u8()?;
        let list = (r.bytes(8)?.try_into().ok()?, r.u64()?);
        let p = &mut self.peers[i];
        p.ask_at = now() + ASK_EVERY_MS;
        match status {
            LIST_SAME => {
                p.fails = 0;
                p.synced_at = Some(now());
                return Some(());
            }
            LIST_FULL => {}
            _ => {
                p.ask_at = now() + NOT_READY_MS;
                return Some(());
            }
        }
        let count = r.u32()? as usize;
        if count > MAX_RECORDS * 2 {
            return None;
        }
        let mut recs = Vec::new();
        for _ in 0..count {
            recs.push(Rec::take(&mut r)?);
        }
        // What to do, in order: things made and changed, folders before
        // what's in them; then deletions, a folder after what was in it.
        // Taken from the end, so the other way round here.
        recs.sort_by_key(|r| (r.kind == Kind::Deleted, r.name.matches('/').count(), key(&r.name)));
        let (made, gone): (Vec<_>, Vec<_>) = recs.into_iter().partition(|r| r.kind != Kind::Deleted);
        p.todo = gone;
        p.todo.extend(made.into_iter().rev());
        p.list = list;
        p.again = false;
        (p.wrote, p.deleted) = (0, 0);
        Some(())
    }

    /// The end of a node's list.
    fn worked_through(&mut self, i: usize) {
        let p = &mut self.peers[i];
        if p.wrote + p.deleted > 0 {
            crate::serial_println!("[SYNC] from {}: {} written, {} deleted", p.name, p.wrote, p.deleted);
            crate::security::access::seclog_as(0, &format!("mesh sync: from {}: {} written, {} deleted in {}", p.name, p.wrote, p.deleted, MESH_SHARED));
            if p.deleted > 0 {
                crate::userland::recycle::refresh_views();
            }
        }
        (p.wrote, p.deleted) = (0, 0);
        if p.again {
            p.retry_later();
        } else {
            p.had = p.list;
            p.fails = 0;
            p.synced_at = Some(now());
        }
        p.list = NO_LIST;
    }

    // -----| requests |-----

    fn start_job(&mut self, i: usize, what: What) {
        let p = &mut self.peers[i];
        let frame = match &what {
            What::Ask => {
                let mut b = p.had.0.to_vec();
                b.extend_from_slice(&p.had.1.to_le_bytes());
                encode_message(MessageType::MeshSyncAsk, &b)
            }
            What::Nudge => encode_message(MessageType::MeshSyncNudge, &[]),
            What::Fetch(r) => encode_message(MessageType::DfsReadRequest, format!("/{}", r.name).as_bytes()),
        };
        let link = {
            let mut net = crate::net::network::NETWORK.lock();
            net.as_mut().and_then(|s| Link::connect(s, p.ip, DFS_PORT, p.dh).ok())
        };
        match link {
            Some(link) => self.job = Some(Job { dh: p.dh, what, frame, link, sent: false }),
            None => {
                match what {
                    What::Fetch(_) => p.again = true,
                    What::Nudge => p.nudge = Some(now() + RETRY_MS),
                    What::Ask => p.retry_later(),
                }
            }
        }
    }

    fn drive_job(&mut self) {
        let Some(job) = self.job.as_mut() else { return };
        let outcome = {
            let mut net = crate::net::network::NETWORK.lock();
            let Some(stack) = net.as_mut() else { return };
            let l = &mut job.link;
            let r = (|| -> Result<Option<Vec<u8>>, LinkError> {
                l.drive(stack)?;
                if l.ready() && !job.sent {
                    l.send(&job.frame)?;
                    job.sent = true;
                    l.flush(stack);
                }
                if let Some(f) = l.take_frame()? {
                    return Ok(Some(f));
                }
                if !stack.tcp_is_active(l.handle) {
                    return Err(LinkError::Network);
                }
                if now().saturating_sub(l.last_progress()) > JOB_TIMEOUT_MS {
                    return Err(LinkError::Timeout);
                }
                Ok(None)
            })();
            if !matches!(r, Ok(None)) {
                stack.close_socket(l.handle);
            }
            r
        };
        let reply = match outcome {
            Ok(None) => return,
            Ok(Some(f)) => Some(f),
            Err(_) => None,
        };
        let Some(job) = self.job.take() else { return };
        let Some(i) = self.peers.iter().position(|p| p.dh == job.dh) else { return };
        let reply = reply.as_deref().and_then(decode_message);
        match (job.what, reply) {
            (What::Nudge, Some(_)) => self.peers[i].nudge = None,
            (What::Ask, Some((MessageType::MeshSyncList, b))) => {
                if self.listed(i, b).is_none() {
                    self.peers[i].todo.clear();
                    self.peers[i].retry_later();
                }
            }
            (What::Fetch(r), Some((MessageType::DfsReadResponse, b))) if b.len() >= 4 && b[..4] == [0; 4] => {
                self.peers[i].tries = 0;
                if self.install(r, &b[4..], i).is_err() {
                    self.peers[i].again = true;
                }
            }
            (What::Fetch(_), Some(_)) => self.peers[i].again = true,
            // Busy with another connection, or gone: once more in a moment,
            // and after a few times drop the list and start again later.
            (What::Fetch(r), None) => {
                let p = &mut self.peers[i];
                p.tries += 1;
                if p.tries < 6 {
                    p.go_on_at = now() + (100 << p.tries);
                    p.todo.push(r);
                } else {
                    p.tries = 0;
                    p.todo.clear();
                    p.again = true;
                }
            }
            // (An older VEILOS doesn't know the question.)
            (What::Ask, _) => self.peers[i].retry_later(),
            (What::Nudge, _) => {
                let p = &mut self.peers[i];
                p.fails = p.fails.saturating_add(1);
                p.nudge = (p.fails < 6).then(|| now() + RETRY_MS);
            }
        }
    }

    /// The paired nodes on the network now.
    fn look_for_peers(&mut self) {
        if now() < self.peers_at {
            return;
        }
        self.peers_at = now() + 500;
        let here = crate::net::distributed::paired_here();
        for p in &mut self.peers {
            p.here = false;
        }
        for (dh, ip, name) in here {
            match self.peers.iter_mut().find(|p| p.dh == dh) {
                Some(p) => {
                    (p.here, p.ip, p.name) = (true, ip, name);
                }
                None => self.peers.push(Peer {
                    dh, ip, name, here: true, had: NO_LIST, todo: Vec::new(), list: NO_LIST, again: false,
                    conflict: false, ask_at: 0, fails: 0, tries: 0, go_on_at: 0, nudge: Some(0), wrote: 0, deleted: 0, synced_at: None,
                }),
            }
        }
        // (One that comes back is new again: asked, and told, at once.)
        self.peers.retain(|p| p.here);
    }

    fn step(&mut self) {
        let t = now();
        if self.unsaved && t >= self.save_at && self.scan.is_none() {
            self.save();
        }
        if !self.on {
            return;
        }
        if self.job.is_some() {
            return self.drive_job();
        }
        if self.scan.is_some() {
            return self.step_scan();
        }
        let settled = t.saturating_sub(CHANGED_AT.load(Atomic::Relaxed)) >= SETTLE_MS
            || t.saturating_sub(CHANGED_SINCE.load(Atomic::Relaxed)) >= SETTLE_MAX_MS;
        if t >= self.scan_at && (!self.looked || (ANY_CHANGED.load(Atomic::Acquire) && settled)) {
            return self.start_scan();
        }
        if !self.looked {
            return;
        }
        self.look_for_peers();
        for i in 0..self.peers.len() {
            if self.peers[i].nudge.is_some_and(|at| t >= at) {
                return self.start_job(i, What::Nudge);
            }
            // A list under way: one thing of it that needs bytes, or a few
            // that don't.
            if t < self.peers[i].go_on_at {
                continue;
            }
            for _ in 0..64 {
                let Some(r) = self.peers[i].todo.pop() else { break };
                self.peers[i].conflict = self.recs.get(&key(&r.name)).is_some_and(|m| m.age(&r).is_none());
                match self.consider(r, i) {
                    Ok(None) => {}
                    Ok(Some(r)) => return self.start_job(i, What::Fetch(r)),
                    Err(()) => self.peers[i].again = true,
                }
            }
            if !self.peers[i].todo.is_empty() {
                return;
            }
            if self.peers[i].list != NO_LIST {
                self.worked_through(i);
            }
            if t >= self.peers[i].ask_at {
                return self.start_job(i, What::Ask);
            }
        }
    }
}

const NO_LIST: (Id, u64) = ([0; 8], 0);

/// Make folder `path` in /mesh, and those above it.
fn make_folder(path: &str) -> Result<(), ()> {
    for (i, _) in path.match_indices('/').skip(1).chain(core::iter::once((path.len(), ""))) {
        match VFS.stat(&path[..i]) {
            Some(s) if s.is_dir => {}
            Some(_) => return Err(()),
            None => VFS.create_dir(&path[..i]).map_err(|_| ())?,
        }
    }
    Ok(())
}

fn is_empty(path: &str) -> bool {
    VFS.list_dir(path).is_ok_and(|l| l.iter().all(|e| e.name == "." || e.name == ".."))
}

/// Into the signed-in user's Recycle Bin. Err: nobody is signed in, or it's
/// in use; tried again later.
fn to_bin(path: &str) -> Result<(), ()> {
    if !crate::userland::recycle::can_recycle(path) {
        return Err(());
    }
    crate::userland::recycle::recycle(path).map(|_| ()).map_err(|_| ())
}

/// "/mesh/a (PC-NAME).txt" for "/mesh/a.txt": a name nothing has.
fn beside(path: &str) -> Option<String> {
    let me: String = crate::net::distributed::NODE_MESH.lock().hostname.chars()
        .filter(|c| c.is_alphanumeric() || matches!(c, '-' | '_')).take(32).collect();
    let (dir, file) = path.rsplit_once('/')?;
    let (stem, ext) = match file.rfind('.') {
        Some(i) if i > 0 => file.split_at(i),
        _ => (file, ""),
    };
    (1..100)
        .map(|n| if n == 1 { format!("{}/{} ({}){}", dir, stem, me, ext) } else { format!("{}/{} ({} {}){}", dir, stem, me, n, ext) })
        .find(|p| VFS.stat(p).is_none())
}

// -----| for the rest of the mesh |-----

/// From distributed::tick, with no mesh lock held. Never waits.
pub fn tick() {
    let Some(mut g) = SYNC.try_lock() else { return };
    if g.is_none() {
        // Nothing to keep the same until something is paired.
        if crate::net::mesh_trust::paired_list().is_empty() {
            return;
        }
        *g = Some(Sync::load());
    }
    g.as_mut().unwrap().step();
}

/// Answer MeshSyncAsk or MeshSyncNudge from the paired node with key `dh`.
pub fn answer(ask: bool, payload: &[u8], dh: &[u8; 32]) -> Vec<u8> {
    let mut out = alloc::vec![LIST_NONE];
    let mut g = SYNC.lock();
    match g.as_mut() {
        Some(s) if s.on && s.looked => {
            if !ask {
                if let Some(p) = s.peers.iter_mut().find(|p| &p.dh == dh) {
                    p.ask_at = 0;
                    p.fails = 0;
                }
            }
            let mut have = s.me.to_vec();
            have.extend_from_slice(&s.generation.to_le_bytes());
            out.extend_from_slice(&have);
            // Nobody hears of a change that isn't on the disk: after a power
            // cut its count would be used again, for another change.
            if ask && s.unsaved && s.scan.is_none() {
                s.save();
                crate::fs::block::flush_all();
            }
            if !ask || payload == have {
                out[0] = LIST_SAME;
            } else if s.unsaved {
                out[0] = LIST_NONE;
            } else {
                out[0] = LIST_FULL;
                out.extend_from_slice(&(s.recs.len() as u32).to_le_bytes());
                for r in s.recs.values() {
                    r.put(&mut out);
                }
                if out.len() as u64 > MAX_FILE {
                    out.truncate(17);
                    out[0] = LIST_NONE;
                    s.problem = Some(String::from("/mesh has too many files"));
                }
            }
        }
        _ => out.extend_from_slice(&[0; 16]),
    }
    encode_message(MessageType::MeshSyncList, &out)
}

/// MESH SYNC ON / OFF.
pub fn set_on(on: bool) {
    let mut g = SYNC.lock();
    let s = g.get_or_insert_with(Sync::load);
    s.on = on;
    if let Some(j) = s.job.take() {
        if let Some(stack) = crate::net::network::NETWORK.lock().as_mut() {
            stack.close_socket(j.link.handle);
        }
    }
    // Off meanwhile, anything may have changed: looked through again.
    s.scan = None;
    s.looked = false;
    s.peers.clear();
    s.peers_at = 0;
    s.scan_at = 0;
    CHANGED.lock().1 = true;
    s.save();
}

/// MESH SYNC, for people.
pub fn status_lines() -> Vec<String> {
    let mut out = Vec::new();
    let g = SYNC.lock();
    let Some(s) = g.as_ref() else {
        out.push(String::from("  Nothing to sync with: no paired nodes."));
        return out;
    };
    if !s.on {
        out.push(String::from("  Sync is off (MESH SYNC ON to start it)."));
        return out;
    }
    let files = s.recs.values().filter(|r| r.kind == Kind::File).count();
    out.push(format!("  Sync is on. {} file(s) in {}.", files, MESH_SHARED));
    if s.peers.is_empty() {
        out.push(String::from("  No paired node is on the network now."));
    }
    for p in &s.peers {
        let left = p.todo.len();
        out.push(match (left, p.again || p.fails > 0, p.synced_at) {
            (1.., _, _) => format!("  {}: syncing, {} to go.", p.name, left),
            (0, true, _) => format!("  {}: some of it is waiting, trying again.", p.name),
            (0, false, Some(at)) => format!("  {}: up to date ({} s ago).", p.name, now().saturating_sub(at) / 1000),
            (0, false, None) => format!("  {}: not synced yet.", p.name),
        });
    }
    for name in s.too_big.iter().take(5) {
        out.push(format!("  Too big to sync (over 15 MB): {}", name));
    }
    if let Some(why) = &s.problem {
        out.push(format!("  Problem: {}.", why));
    }
    out
}
