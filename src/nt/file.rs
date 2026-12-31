// =============================================================================
// VEILOS: files for Windows programs (WIN32_DESIGN.md, W4)
// =============================================================================
//
// NtCreateFile and friends over the VFS. Paths arrive as NT paths
// ("\??\C:\dir\file.txt", made by kernel32 from DOS paths): any drive letter
// is the VFS root, backslashes become slashes.
//
// Each file open anywhere has one `SharedFile` (found by path in OPEN_FILES),
// so every handle to it sees the others' writes and its deletion waits for the
// last of them. Reads and writes go to the VFS at the handle's position; they
// don't pass through a copy of the file.

use alloc::collections::BTreeMap;
use alloc::string::String;
use alloc::sync::{Arc, Weak};
use alloc::vec::Vec;
use core::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use nt_abi::{file, status, IoStatusBlock, NtStatus, ObjectAttributes, UnicodeString};
use spin::Mutex;

use crate::fs::vfs::{FileType, VfsFile, VFS};
use crate::nt::watch::{self, Watch};
use crate::security::access::{may_access, process_actor, Actor, Op};
use crate::security::mode::require_access;

/// A file with at least one handle open, or mapped as an image.
pub struct SharedFile {
    file: VfsFile,
    /// VFS path; follows a rename.
    path: Mutex<String>,
    delete_pending: AtomicBool,
    /// Images running from it: it can't be deleted or emptied meanwhile.
    images: AtomicUsize,
    /// How many sections there are of it (`MappedFile`).
    sections: AtomicUsize,
    /// The pages of it those sections' views have touched, by page number.
    /// Every view in every process maps these, reads see them and writes go
    /// to them too, so they all agree.
    pages: Mutex<BTreeMap<u64, MappedPage>>,
    /// What each file object open on it does, and lets others do.
    uses: Mutex<Vec<Use>>,
    /// Locks on parts of it.
    locks: crate::nt::locks::Locks,
}

/// Share modes: the access a file object was opened with that counts
/// (FILE_SHARE_* bits for reading, writing and deleting), and what it lets
/// others have.
struct Use {
    id: u64,
    does: u32,
    shares: u32,
}

const SHARE_READ: u32 = 1;
const SHARE_WRITE: u32 = 2;
const SHARE_DELETE: u32 = 4;

/// The part of `access` share modes are about. (Asking a file's attributes
/// always goes.)
fn uses_of(access: u32) -> u32 {
    let a = specific_access(access);
    let bit = |rights: u32, b: u32| if a & rights != 0 { b } else { 0 };
    bit(file::READ_DATA | 0x20, SHARE_READ) | bit(file::WRITE_DATA | file::APPEND_DATA, SHARE_WRITE) | bit(file::DELETE, SHARE_DELETE)
}

struct MappedPage {
    phys: u64,
    /// A view that can write has it: it may differ from the file.
    writable: bool,
}

impl MappedPage {
    #[allow(clippy::mut_from_ref)]
    fn bytes(&self) -> &mut [u8] {
        let at = crate::mm::memory::get_phys_mem_offset().as_u64() + self.phys;
        unsafe { core::slice::from_raw_parts_mut(at as *mut u8, PAGE as usize) }
    }
}

const PAGE: u64 = 4096;

/// For each of `pages` that [off, off + len) reaches: the page, where in it
/// that starts, where in the range, and how many bytes.
fn overlap(pages: &BTreeMap<u64, MappedPage>, off: u64, len: usize) -> impl Iterator<Item = (&MappedPage, usize, usize, usize)> {
    let end = off.saturating_add(len as u64);
    pages.range(off / PAGE..end.div_ceil(PAGE).max(off / PAGE)).map(move |(&n, p)| {
        let from = off.max(n * PAGE);
        let to = end.min((n + 1) * PAGE);
        (p, (from - n * PAGE) as usize, (from - off) as usize, (to - from) as usize)
    })
}

/// A section's hold on its file. The last to go writes back what views
/// changed, and frees the pages.
pub struct MappedFile(Arc<SharedFile>);

impl MappedFile {
    pub fn new(file: Arc<SharedFile>) -> Self {
        {
            let _pages = file.pages.lock();
            file.sections.fetch_add(1, Ordering::AcqRel);
        }
        Self(file)
    }

    pub fn file(&self) -> &Arc<SharedFile> {
        &self.0
    }

    /// The physical page behind page `index`, brought in if it's the first
    /// time. `writable`: views of this section may change it.
    pub fn frame(&self, index: u64, writable: bool) -> Option<u64> {
        let mut pages = self.0.pages.lock();
        if let Some(p) = pages.get_mut(&index) {
            p.writable |= writable;
            return Some(p.phys);
        }
        let page = MappedPage { phys: crate::mm::memory::allocate_frame()?.start_address().as_u64(), writable };
        page.bytes().fill(0);
        let _ = self.0.file.read_at(index * PAGE, page.bytes());
        let phys = page.phys;
        pages.insert(index, page);
        Some(phys)
    }

    /// Write what views changed in [from, to) of the file to it.
    pub fn write_back(&self, from: u64, to: u64) -> Result<(), crate::fs::vfs::VfsError> {
        self.0.write_back(&self.0.pages.lock(), from, to)
    }
}

impl Drop for MappedFile {
    fn drop(&mut self) {
        let mut pages = self.0.pages.lock();
        if self.0.sections.load(Ordering::Acquire) == 1 {
            if self.0.write_back(&pages, 0, u64::MAX).is_err() {
                crate::serial_println!("[FILE] {}: could not write back what was changed in a view", self.0.path());
            }
            for (_, p) in core::mem::take(&mut *pages) {
                crate::mm::memory::deallocate_frame(x86_64::structures::paging::PhysFrame::containing_address(x86_64::PhysAddr::new(p.phys)));
            }
        }
        // Last: until then reads and writes wait for the pages.
        self.0.sections.fetch_sub(1, Ordering::AcqRel);
    }
}

impl crate::nt::io::Waiting for SharedFile {
    fn forget(&self, request: &Arc<crate::nt::io::Request>) {
        self.locks.forget(request);
    }
}

impl SharedFile {
    /// May it be used so, given who has it open? On success it's noted as
    /// file object `id`'s, unless that's 0.
    fn claim(&self, id: u64, does: u32, shares: u32) -> Result<(), NtStatus> {
        // (Neither is written while it runs.)
        if does & SHARE_WRITE != 0 && self.images.load(Ordering::Acquire) != 0 {
            return Err(status::SHARING_VIOLATION);
        }
        let mut uses = self.uses.lock();
        if does != 0 && uses.iter().any(|u| u.does != 0 && (does & !u.shares != 0 || u.does & !shares != 0)) {
            return Err(status::SHARING_VIOLATION);
        }
        if id != 0 {
            uses.push(Use { id, does, shares });
        }
        Ok(())
    }

    pub fn read_at(&self, off: u64, buf: &mut [u8]) -> Result<usize, crate::fs::vfs::VfsError> {
        if self.sections.load(Ordering::Acquire) == 0 {
            return self.file.read_at(off, buf);
        }
        let pages = self.pages.lock();
        let n = self.file.read_at(off, buf)?;
        for (p, in_page, at, len) in overlap(&pages, off, n) {
            buf[at..at + len].copy_from_slice(&p.bytes()[in_page..in_page + len]);
        }
        Ok(n)
    }

    /// The pages that may differ from the file, where they do.
    fn write_back(&self, pages: &BTreeMap<u64, MappedPage>, from: u64, to: u64) -> Result<(), crate::fs::vfs::VfsError> {
        let size = self.file.len();
        let mut was = alloc::vec![0u8; PAGE as usize];
        for (&n, p) in pages.range(from / PAGE..).take_while(|(n, _)| **n * PAGE < to.min(size)).filter(|(_, p)| p.writable) {
            // (Not past the file's end: a view can't make it longer.)
            let len = (size - n * PAGE).min(PAGE) as usize;
            if self.file.read_at(n * PAGE, &mut was[..len])? != len || was[..len] != p.bytes()[..len] {
                self.file.write_at(n * PAGE, &p.bytes()[..len])?;
            }
        }
        Ok(())
    }

    /// Make it `len` long, which an image can't be, nor a mapped file be cut
    /// shorter.
    ///
    /// Growing one can mean writing zeros to all of the new part. A thread in
    /// a system call keeps its CPU, so that goes in steps, with a turn for
    /// others in between: Chrome makes a large file soon after it starts, and the
    /// sound it was playing broke off for as long as that took in one go.
    /// Call it holding no lock.
    fn set_len(&self, len: u64) -> NtStatus {
        const STEP: u64 = 128 << 10;
        let before = self.len();
        let mut at = before;
        while self.file.growing_writes() && len > at && len - at > STEP {
            let s = self.set_len_now(at + STEP);
            if s != status::SUCCESS {
                // As long as it was, unless another changed it since.
                if at != before && self.len() == at {
                    self.set_len_now(before);
                }
                return s;
            }
            at += STEP;
            crate::sched::kthread::yield_if_slice_used(2);
            if self.len() != at {
                break; // another is changing it too: the rest at once
            }
        }
        let s = self.set_len_now(len);
        if s != status::SUCCESS && at != before && self.len() == at {
            self.set_len_now(before);
        }
        s
    }

    fn set_len_now(&self, len: u64) -> NtStatus {
        let pages = self.pages.lock();
        if self.images.load(Ordering::Acquire) != 0 {
            return status::ACCESS_DENIED;
        }
        if self.sections.load(Ordering::Acquire) != 0 && len < self.file.len() {
            return status::USER_MAPPED_FILE;
        }
        let before = self.file.len();
        match self.file.set_len(len) {
            Ok(()) => {
                drop(pages);
                if len != before {
                    watch::modified(&self.path(), watch::SIZE | watch::LAST_WRITE);
                }
                status::SUCCESS
            }
            Err(crate::fs::vfs::VfsError::InUse) => status::ACCESS_DENIED,
            Err(_) => status::DISK_FULL,
        }
    }

    /// For a section larger than it.
    pub fn grow(&self, len: u64) -> NtStatus {
        if len > self.len() { self.set_len(len) } else { status::SUCCESS }
    }

    pub fn len(&self) -> u64 {
        self.file.len()
    }
    pub fn write_at(&self, off: u64, data: &[u8]) -> Result<(), crate::fs::vfs::VfsError> {
        let before = self.file.len();
        self.put(off, data)?;
        if watch::any() {
            let size = if self.file.len() != before { watch::SIZE } else { 0 };
            watch::modified(&self.path(), size | watch::LAST_WRITE);
        }
        Ok(())
    }

    fn put(&self, off: u64, data: &[u8]) -> Result<(), crate::fs::vfs::VfsError> {
        if self.sections.load(Ordering::Acquire) == 0 {
            return self.file.write_at(off, data);
        }
        let pages = self.pages.lock();
        self.file.write_at(off, data)?;
        for (p, in_page, at, len) in overlap(&pages, off, data.len()) {
            p.bytes()[in_page..in_page + len].copy_from_slice(&data[at..at + len]);
        }
        Ok(())
    }
    /// Its VFS path now (it follows a rename).
    pub fn path(&self) -> String {
        self.path.lock().clone()
    }
    /// Its size and directory entry written (the sectors then go as the
    /// writer's policy says: fs/block.rs).
    pub fn sync(&self) -> Result<(), crate::fs::vfs::VfsError> {
        self.file.sync()
    }
}

// -----| for native apps (native/file.rs) |-----
//
// A native app's files are the same `SharedFile`s as Windows programs', so
// both kinds see each other's writes, and the same rules hold: a deleted
// file's name stays taken while it's open, and a running image can't be
// emptied. The caller has already checked who may do what.

/// Why `native_open` failed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NativeOpenError {
    NotFound,
    IsFolder,
    Exists,
    Busy,
    ReadOnly,
    Io,
}

/// Open the file at VFS path `path`: create it if it doesn't exist and
/// `create` (failing with `Exists` if it does and `exclusive`), empty it if
/// `truncate`. Returns the file and whether it was created.
pub fn native_open(path: &str, create: bool, exclusive: bool, truncate: bool) -> Result<(Arc<SharedFile>, bool), NativeOpenError> {
    use crate::fs::vfs::VfsError;
    let vfs_err = |e: VfsError| match e {
        VfsError::FileNotFound | VfsError::NotADirectory => NativeOpenError::NotFound,
        VfsError::IsDirectory => NativeOpenError::IsFolder,
        VfsError::ReadOnly => NativeOpenError::ReadOnly,
        _ => NativeOpenError::Io,
    };
    let _name = Naming::new(path);
    match stat(path) {
        Some((true, _)) => Err(NativeOpenError::IsFolder),
        Some((false, _)) if create && exclusive => Err(NativeOpenError::Exists),
        Some((false, _)) => {
            let s = open_shared(path).map_err(vfs_err)?;
            // A Windows program may have it to itself.
            let does = SHARE_READ | if truncate { SHARE_WRITE } else { 0 };
            if s.claim(0, does, 7).is_err() {
                return Err(NativeOpenError::Busy);
            }
            if truncate {
                match s.set_len(0) {
                    status::SUCCESS => {}
                    status::DISK_FULL => return Err(NativeOpenError::Io),
                    _ => return Err(NativeOpenError::Busy),
                }
            }
            Ok((s, false))
        }
        // Deleted, but still open somewhere: the name is taken until it closes.
        None if find_open(path).is_some() => Err(if create { NativeOpenError::Busy } else { NativeOpenError::NotFound }),
        None if !create || !parent_exists(path) => Err(NativeOpenError::NotFound),
        None => {
            VFS.write_file(path, &[]).map_err(vfs_err)?;
            Ok((open_shared(path).map_err(vfs_err)?, true))
        }
    }
}

/// What's at VFS path `path`: (is a folder, length, last write as a
/// FILETIME, 0 if not known). Sees files open elsewhere as they are now.
pub fn native_stat(path: &str) -> Option<(bool, u64, i64)> {
    let (is_dir, len) = stat(path)?;
    let mtime = match find_open(path) {
        Some(s) => s.file.mtime(),
        None => VFS.stat(path).map_or(0, |s| s.mtime),
    };
    Some((is_dir, len, mtime))
}

/// What's in the folder at VFS path `path`, in the order of the names,
/// capitals or not: (name, is a folder, length, last write as a FILETIME, 0
/// if not known). Files open elsewhere are as they are now (`native_stat`).
pub fn native_list(path: &str) -> Result<Vec<(String, bool, u64, i64)>, crate::fs::vfs::VfsError> {
    let within = path.trim_end_matches('/');
    let mut out: Vec<(String, bool, u64, i64)> = VFS
        .list_dir(path)?
        .into_iter()
        .filter(|e| e.name != "." && e.name != "..")
        .filter_map(|e| {
            let is_dir = e.file_type == FileType::Directory;
            match if is_dir { None } else { find_open(&alloc::format!("{}/{}", within, e.name)) } {
                // Deleted, and gone once whoever has it open closes it.
                Some(s) if s.delete_pending.load(Ordering::Acquire) => None,
                Some(s) => Some((e.name, false, s.file.len(), s.file.mtime())),
                None => Some((e.name, is_dir, if is_dir { 0 } else { e.size }, e.mtime)),
            }
        })
        .collect();
    out.sort_by_cached_key(|e| (e.0.to_lowercase(), e.0.clone()));
    Ok(out)
}

/// The file is running as an image for as long as this lives: it's sealed
/// (fs/vfs.rs), so nothing can change the bytes the program's pages are
/// read from while it runs.
pub struct ImageHold(Arc<SharedFile>, #[allow(dead_code)] crate::fs::vfs::Seal);

impl ImageHold {
    pub fn new(file: Arc<SharedFile>) -> Self {
        file.images.fetch_add(1, Ordering::AcqRel);
        let seal = file.file.seal();
        Self(file, seal)
    }
    pub fn path(&self) -> String {
        self.0.path()
    }

    pub fn file(&self) -> &Arc<SharedFile> {
        &self.0
    }
}

impl Drop for ImageHold {
    fn drop(&mut self) {
        self.0.images.fetch_sub(1, Ordering::AcqRel);
    }
}

/// `path` is open (a running image, or a file a program has open).
pub fn in_use(path: &str) -> bool {
    find_open(path).is_some()
}

/// A file open at or under folder `dir` (a running image, or a file a
/// program has open): its path, the first found.
pub fn open_under(dir: &str) -> Option<String> {
    let prefix = alloc::format!("{}/", open_key(dir.trim_end_matches('/')));
    let open = OPEN_FILES.lock();
    open.iter()
        .filter(|(k, _)| k.starts_with(&prefix))
        .find_map(|(_, w)| w.upgrade().map(|s| s.path.lock().clone()))
}

/// `from` is about to be renamed (VfsManager::rename calls this): if it's
/// open, its size and directory entry go to the disk first, as `moved`
/// then reads them again from the entry's new place.
pub fn before_rename(from: &str) {
    settle(from.trim_end_matches('/'), true);
    if let Some(s) = find_open(from.trim_end_matches('/')) {
        let _ = s.file.sync();
    }
}

/// `from` was renamed to `to` (VfsManager::rename calls this, whoever
/// renamed it): whatever is open at or under the old path follows it, so a
/// new file made at the old path isn't taken for the open one.
pub fn follow_rename(from: &str, to: &str) {
    let from = from.trim_end_matches('/');
    let to = to.trim_end_matches('/');
    let prefix = alloc::format!("{}/", open_key(from));
    let mut held = Vec::new();
    let mut table = OPEN_FILES.lock();
    let moved: Vec<String> = table.keys().filter(|k| **k == open_key(from) || k.starts_with(&prefix)).cloned().collect();
    for key in moved {
        let Some(weak) = table.remove(&key) else { continue };
        let Some(shared) = weak.upgrade() else { continue };
        let new = alloc::format!("{}{}", to, &key[from.len()..]);
        // Files under a moved directory keep their entries.
        if key.len() == from.len() {
            let _ = shared.file.moved(&new);
        }
        *shared.path.lock() = new.clone();
        table.insert(open_key(&new), weak);
        // Not dropped under the lock: the last reference's drop takes it.
        held.push(shared);
    }
    drop(table);
    drop(held);
    // Open folders too.
    let mut folders = OPEN_FOLDERS.lock();
    folders.retain(|f| f.strong_count() != 0);
    for f in folders.iter().filter_map(Weak::upgrade) {
        let mut at = f.lock();
        let key = open_key(&at);
        if key == open_key(from) || key.starts_with(&prefix) {
            *at = alloc::format!("{}{}", to, &at[from.len()..]);
        }
    }
}

/// Open `path` to map it.
pub fn open_mapped(path: &str) -> Result<Arc<SharedFile>, crate::fs::vfs::VfsError> {
    open_shared(path)
}

/// Open files by lower-case VFS path.
static OPEN_FILES: Mutex<BTreeMap<String, Weak<SharedFile>>> = Mutex::new(BTreeMap::new());

/// Files programs have open (sys/counters.rs).
pub fn open_count() -> usize { OPEN_FILES.lock().len() }

fn open_key(path: &str) -> String {
    path.to_ascii_lowercase()
}

/// The paths of folders programs have open, which follow a rename.
static OPEN_FOLDERS: Mutex<Vec<Weak<Mutex<String>>>> = Mutex::new(Vec::new());

/// A file whose last handle is closing is still in the table until it's
/// written back or deleted: wait for that, or the next to open it would find
/// it as it was before. `under`: for whatever is in the folder as well.
/// Call holding no spinlock.
fn settle(path: &str, under: bool) {
    let key = open_key(path);
    let prefix = alloc::format!("{}/", key);
    loop {
        {
            let table = OPEN_FILES.lock();
            let closing = |w: &Weak<SharedFile>| w.strong_count() == 0;
            let busy = table.get(&key).is_some_and(closing)
                || under && table.range(prefix.clone()..).take_while(|(k, _)| k.starts_with(&prefix)).any(|(_, w)| closing(w));
            if !busy {
                return;
            }
        }
        crate::sched::kthread::yield_now();
    }
}

/// Paths being opened, made, renamed or deleted right now: one at a time
/// each, so what was found there still holds when it's acted on (two
/// programs can't both make a file that mustn't exist).
static NAMING: Mutex<Vec<String>> = Mutex::new(Vec::new());

struct Naming(String);

impl Naming {
    /// Call holding no spinlock.
    fn new(path: &str) -> Self {
        let key = open_key(path);
        loop {
            {
                let mut busy = NAMING.lock();
                if !busy.contains(&key) {
                    busy.push(key.clone());
                    return Naming(key);
                }
            }
            crate::sched::kthread::yield_now();
        }
    }

    /// Two paths, always in the same order.
    fn both(a: &str, b: &str) -> (Self, Option<Self>) {
        let (a, b) = if open_key(a) <= open_key(b) { (a, b) } else { (b, a) };
        let first = Naming::new(a);
        let second = (open_key(a) != open_key(b)).then(|| Naming::new(b));
        (first, second)
    }
}

impl Drop for Naming {
    fn drop(&mut self) {
        let mut busy = NAMING.lock();
        if let Some(i) = busy.iter().position(|k| *k == self.0) {
            busy.swap_remove(i);
        }
    }
}

fn find_open(path: &str) -> Option<Arc<SharedFile>> {
    settle(path, false);
    OPEN_FILES.lock().get(&open_key(path)).and_then(Weak::upgrade)
}

fn open_shared(path: &str) -> Result<Arc<SharedFile>, crate::fs::vfs::VfsError> {
    if let Some(s) = find_open(path) {
        return Ok(s);
    }
    let shared = Arc::new(SharedFile {
        file: VFS.open(path)?,
        path: Mutex::new(String::from(path)),
        delete_pending: AtomicBool::new(false),
        images: AtomicUsize::new(0),
        sections: AtomicUsize::new(0),
        pages: Mutex::new(BTreeMap::new()),
        uses: Mutex::new(Vec::new()),
        locks: Default::default(),
    });
    let mut table = OPEN_FILES.lock();
    // Another CPU may have opened it meanwhile: then that one it is.
    if let Some(first) = table.get(&open_key(path)).and_then(Weak::upgrade) {
        drop(table);
        return Ok(first);
    }
    table.insert(open_key(path), Arc::downgrade(&shared));
    drop(table);
    Ok(shared)
}

impl Drop for SharedFile {
    fn drop(&mut self) {
        let path = self.path.lock().clone();
        let here = self as *const SharedFile;
        let mine = |w: Option<&Weak<SharedFile>>| w.is_some_and(|w| Weak::as_ptr(w) == here);
        if !mine(OPEN_FILES.lock().get(&open_key(&path))) {
            return; // (Another was opened first, `open_shared`.)
        }
        if self.delete_pending.load(Ordering::Acquire) {
            let _ = VFS.delete_file(&path);
        } else if self.file.sync().is_err() {
            crate::serial_println!("[FILE] {}: could not write back", path);
        }
        // Last: who opens it from here on finds it as it is now (`settle`).
        let mut table = OPEN_FILES.lock();
        if mine(table.get(&open_key(&path))) {
            table.remove(&open_key(&path));
        }
    }
}

const STATUS_NOT_SAME_DEVICE: NtStatus = 0xC000_00D4u32 as NtStatus;
const STATUS_IO_DEVICE_ERROR: NtStatus = 0xC000_0185u32 as NtStatus;

pub struct FileObject {
    id: u64,
    /// VFS path ("/dir/file.txt"), as opened; a folder's follows a rename.
    path: Arc<Mutex<String>>,
    is_dir: bool,
    /// None for a directory.
    shared: Option<Arc<SharedFile>>,
    position: Mutex<u64>,
    /// FILE_DELETE_ON_CLOSE, or a directory's disposition: who asked for it.
    delete_on_close: Mutex<Option<Actor>>,
    /// Directory listing for NtQueryDirectoryFile: entries and next index.
    listing: Mutex<Option<(Vec<ListEntry>, usize)>>,
    /// Its completion port and whether its calls wait (nt/io.rs).
    pub io: Arc<crate::nt::io::FileIo>,
    /// What's watched in the folder (nt/watch.rs), once it is.
    watch: Mutex<Option<Arc<Watch>>>,
}

static NEXT_ID: AtomicU64 = AtomicU64::new(1);

#[derive(Clone)]
struct ListEntry {
    name: String,
    size: u64,
    is_dir: bool,
    mtime: i64,
}

impl FileObject {
    fn flush(&self) -> NtStatus {
        match &self.shared {
            Some(s) if s.file.sync().is_err() => status::ACCESS_DENIED,
            _ => status::SUCCESS,
        }
    }

    fn file(&self) -> Option<&SharedFile> {
        self.shared.as_deref()
    }

    /// Where it is now.
    pub fn current_path(&self) -> String {
        match &self.shared {
            Some(s) => s.path.lock().clone(),
            None => self.path.lock().clone(),
        }
    }

    /// The open file, for mapping.
    pub fn shared(&self) -> Option<Arc<SharedFile>> {
        self.shared.clone()
    }
}

impl Drop for FileObject {
    fn drop(&mut self) {
        if let Some(w) = self.watch.lock().take() {
            w.closed();
        }
        if let Some(s) = &self.shared {
            s.uses.lock().retain(|u| u.id != self.id);
            crate::nt::io::finish_all(s.locks.closed(self.id));
        }
        let Some(who) = self.delete_on_close.lock().take() else { return };
        match &self.shared {
            Some(s) => s.delete_pending.store(true, Ordering::Release),
            None => {
                // (Its watchers look at the path.)
                let path = self.path.lock().clone();
                // Nothing keeps an open folder from being deleted meanwhile,
                // and something else, or someone else's, made in its place.
                // (Without waiting for a name, `Naming`: a dead program's
                // handles are dropped under a lock.)
                if VFS.stat(&path).is_some_and(|s| s.is_dir) && may_access(who, &path, Op::Delete) {
                    let _ = VFS.delete_file(&path);
                }
            }
        }
    }
}

// -----| user memory |-----

pub fn ptr_ok(p: u64, len: usize) -> bool {
    len == 0 || crate::mm::memory::user_ptr_ok(p, len)
}

/// The same for memory the kernel is to write to: the program must be
/// allowed to write there itself. (`ptr_ok` alone would let a program have a
/// system call write to what it may only read, such as the code of ntdll.dll,
/// whose pages every program shares.)
pub fn out_ok(p: u64, len: usize) -> bool {
    len == 0 || crate::mm::memory::user_ptr_writable(p, len)
}

/// A UNICODE_STRING at `us` (user memory).
fn read_unicode(us: u64) -> Option<String> {
    if !ptr_ok(us, core::mem::size_of::<UnicodeString>()) {
        return None;
    }
    let s = unsafe { core::ptr::read_unaligned(us as *const UnicodeString) };
    let units = s.length as usize / 2;
    if units == 0 {
        return Some(String::new());
    }
    if !ptr_ok(s.buffer as u64, units * 2) {
        return None;
    }
    let list = unsafe { crate::arch::usercopy::list::<u16>(s.buffer as u64, units) };
    Some(char::decode_utf16(list).map(|c| c.unwrap_or('?')).collect())
}

/// The name in OBJECT_ATTRIBUTES at `oa` (user memory).
pub fn read_object_name(oa: u64) -> Option<String> {
    if !ptr_ok(oa, core::mem::size_of::<ObjectAttributes>()) {
        return None;
    }
    let attrs = unsafe { (oa as *const ObjectAttributes).read_unaligned() };
    // (No name: what the root directory's handle is to.)
    if attrs.object_name as u64 == 0 { Some(String::new()) } else { read_unicode(attrs.object_name as u64) }
}

/// NT path → VFS path: "\??\C:\a\b" → "/a/b". None if it isn't a drive path.
pub fn vfs_path(nt: &str) -> Option<String> {
    let p = nt.strip_prefix("\\??\\").or_else(|| nt.strip_prefix("\\\\?\\")).unwrap_or(nt);
    let b = p.as_bytes();
    if b.len() < 2 || b[1] != b':' || !b[0].is_ascii_alphabetic() {
        return None;
    }
    // Characters no Windows name has: ERROR_INVALID_NAME, which cmd relies on
    // to tell a quoted command from a file's name.
    if p[2..].chars().any(|c| matches!(c, '"' | '<' | '>' | '|' | '*' | '?') || (c as u32) < 0x20) {
        return None;
    }
    let mut out = String::from("/");
    for part in p[2..].split(|c| c == '\\' || c == '/').filter(|s| !s.is_empty()) {
        match part {
            "." => {}
            ".." => {
                if let Some(i) = out.trim_end_matches('/').rfind('/') {
                    out.truncate(i + 1);
                }
            }
            _ => {
                out.push_str(part);
                out.push('/');
            }
        }
    }
    if out.len() > 1 {
        out.pop();
    }
    Some(system_folder(out))
}

/// Windows' system folder is %windir%\System32, and Sysnative to 32-bit
/// programs: programs put these names together themselves (VS Code, to find
/// cmd.exe). VEILOS's is /SYSTEM. A folder really called so is itself.
fn system_folder(path: String) -> String {
    let first = path[1..].split('/').next().unwrap_or("");
    if !(first.eq_ignore_ascii_case("System32") || first.eq_ignore_ascii_case("Sysnative")) {
        return path;
    }
    let end = 1 + first.len();
    if VFS.stat(&path[..end]).is_some() {
        return path;
    }
    // (Windows' own cmd.exe, if the owner has added it, is used before the
    // Terminal's.)
    if path[end..].eq_ignore_ascii_case("/cmd.exe") && crate::gui::open_with::own_cmd() {
        return String::from("/cmd.exe");
    }
    let mut out = String::from("/SYSTEM");
    out.push_str(&path[end..]);
    out
}

/// The path of the file `name`, relative to the directory `root` is a handle to
/// (0: a whole path).
fn path_from(proc: &crate::sched::process::Process, root: u64, name: &str) -> Result<String, NtStatus> {
    if root == 0 {
        return vfs_path(name).ok_or(status::OBJECT_NAME_INVALID);
    }
    match crate::nt::process::object(proc, root) {
        Some(crate::nt::objects::KernelObjectRef::File(dir)) => Ok(relative_path(&dir.current_path(), name)),
        _ => Err(status::INVALID_HANDLE),
    }
}

/// `name` (backslashes, no drive) from the directory at `dir`: the one path
/// its file has, as open files are known by it.
fn relative_path(dir: &str, name: &str) -> String {
    crate::fs::vfs::clean_path(&alloc::format!("{}/{}", dir, name))
}

/// What's at `path`: (is a directory, size). An open file's size is the live one.
fn stat(path: &str) -> Option<(bool, u64)> {
    if path == "/" {
        return Some((true, 0));
    }
    if let Some(s) = find_open(path) {
        return (!s.delete_pending.load(Ordering::Acquire)).then(|| (false, s.file.len()));
    }
    VFS.stat(path).map(|s| (s.is_dir, s.size))
}

/// The last-write time at `path`; an unknown time reads as now.
fn mtime_of(path: &str) -> i64 {
    let t = match find_open(path) {
        Some(s) => s.file.mtime(),
        None => VFS.stat(path).map_or(0, |s| s.mtime),
    };
    if t != 0 { t } else { now_filetime() }
}

fn parent_exists(path: &str) -> bool {
    match path.rsplit_once('/') {
        Some(("", _)) | None => true,
        Some((dir, _)) => stat(dir).is_some_and(|(d, _)| d),
    }
}

// -----| services |-----

fn write_iosb(iosb: u64, status: NtStatus, information: u64) {
    if out_ok(iosb, 16) {
        unsafe { (iosb as *mut IoStatusBlock).write_unaligned(IoStatusBlock { status: status as u32 as u64, information }) };
    }
}

/// NtCreateFile(FileHandle*, DesiredAccess, ObjectAttributes*, IoStatusBlock*,
/// AllocationSize*, FileAttributes, ShareAccess, CreateDisposition,
/// CreateOptions, EaBuffer, EaLength).
pub fn create_file(proc: &crate::sched::process::Process, out: u64, access: u64, oa: u64, iosb: u64) -> NtStatus {
    use crate::arch::interrupts::syscall_stack_arg as stack;
    let (Some(disposition), Some(options)) = (stack(7), stack(8)) else { return status::ACCESS_VIOLATION };
    open_or_create(proc, out, access as u32, oa, iosb, stack(6).unwrap_or(0) as u32, disposition as u32, options as u32)
}

/// NtOpenFile(FileHandle*, DesiredAccess, ObjectAttributes*, IoStatusBlock*,
/// ShareAccess, OpenOptions).
pub fn open_file(proc: &crate::sched::process::Process, out: u64, access: u64, oa: u64, iosb: u64) -> NtStatus {
    use crate::arch::interrupts::syscall_stack_arg as stack;
    let (Some(share), Some(options)) = (stack(4), stack(5)) else { return status::ACCESS_VIOLATION };
    open_or_create(proc, out, access as u32, oa, iosb, share as u32, file::OPEN, options as u32)
}

#[allow(clippy::too_many_arguments)]
fn open_or_create(proc: &crate::sched::process::Process, out: u64, access: u32, oa: u64, iosb: u64, share: u32, disposition: u32, options: u32) -> NtStatus {
    if !out_ok(out, 8) {
        return status::ACCESS_VIOLATION;
    }
    let Some(name) = read_object_name(oa) else { return status::ACCESS_VIOLATION };
    // (All of `oa` is there: the name was read.)
    let (root, attributes) = unsafe { ((oa as *const ObjectAttributes).read_unaligned().root_directory as u64, (oa as *const ObjectAttributes).read_unaligned().attributes) };
    // A pipe, or another device that is the kernel's own.
    if let Some(s) = crate::nt::pipe::open_by_name(proc, root, &name, out, access, options) {
        if s == status::SUCCESS {
            // A child holding the write end of its own stdin would never see
            // the end of it: pipes go to children only if they're to.
            let h = unsafe { (out as *const u64).read_unaligned() } as u32;
            proc.handles.lock().set_inheritable(h, attributes & 2 != 0); // OBJ_INHERIT
            write_iosb(iosb, s, file::OPENED);
        }
        return s;
    }
    // A device a Windows driver made ("\??\Name" from CreateFile("\\.\Name"),
    // or "\Device\Name"): IRP_MJ_CREATE to its driver.
    if let Some(r) = (!crate::security::token::confined(proc)).then(|| crate::nt::ntos::io::open_device(&name)).flatten() {
        return match r {
            Ok(dev) => {
                let inherit = unsafe { (oa as *const ObjectAttributes).read_unaligned().attributes } & 2 != 0; // OBJ_INHERIT
                let kept = if inherit { 0 } else { crate::nt::objects::HANDLE_NO_INHERIT };
                let obj = crate::nt::objects::KernelObjectRef::Device(alloc::sync::Arc::new(dev));
                let h = proc.handles.lock().allocate_ref(obj, access, kept);
                unsafe { (out as *mut u64).write_unaligned(h as u64) };
                write_iosb(iosb, status::SUCCESS, file::OPENED);
                status::SUCCESS
            }
            Err(s) => s,
        };
    }
    let path = match path_from(proc, root, &name) {
        Ok(p) => p,
        Err(s) => return s,
    };
    let _name = Naming::new(&path);
    let access = file_access(proc, &path, access);
    let existing = stat(&path);
    let want_dir = options & file::DIRECTORY_FILE != 0;

    // Security Mode (security/mode.rs): reading needs fs.read; writing, creating,
    // replacing or truncating fs.write; deleting fs.modify.
    {
        use crate::security::capability::Capability as C;
        let creates = matches!(disposition, file::SUPERSEDE | file::CREATE | file::OVERWRITE | file::OVERWRITE_IF)
            || (disposition == file::OPEN_IF && existing.is_none());
        // Write data or attributes, append.
        let writes = access & (file::WRITE_DATA | file::APPEND_DATA | 0x0000_0110) != 0;
        let deletes = access & file::DELETE != 0 || options & file::DELETE_ON_CLOSE != 0;
        let checks = [
            (true, C::FsRead, "reading files"),
            (creates || writes, C::FsWrite, "writing files"),
            (deletes, C::FsModify, "deleting files"),
        ];
        for (needed, cap, what) in checks {
            if needed {
                if let Err(s) = crate::security::mode::require(proc, cap, what) {
                    return s;
                }
            }
        }
        // Who owns it (security::access): opening at all needs read,
        // creating or writing write, deleting delete.
        // Opening it only to see or change who may use it doesn't (the one
        // whose it is always may), but by the account's rules.
        const ABOUT: u32 = 0x1E_0000; // READ_CONTROL, WRITE_DAC, WRITE_OWNER, SYNCHRONIZE
        let reads = creates || access & !ABOUT != 0;
        if !reads && !may_access(process_actor(proc), &path, Op::Read) {
            return status::ACCESS_DENIED;
        }
        if let Err(s) = crate::security::token::may_see_list(proc, &path, access) {
            return s;
        }
        let ops = [(reads, Op::Read), (creates || writes, Op::Write), (deletes, Op::Delete)];
        for (needed, op) in ops {
            if needed {
                if let Err(s) = require_access(proc, &path, op) {
                    return s;
                }
            }
        }
        // A new file belongs to whoever made it (where nothing more
        // specific says otherwise).
        if creates && existing.is_none() {
            crate::security::access::note_created(proc.uid.load(core::sync::atomic::Ordering::Relaxed), &path);
        }
    }

    // A deleted file's name is gone at once (as on Windows 11), though its
    // handles go on working. It can't be made again until they've closed.
    if existing.is_none() && find_open(&path).is_some() && disposition != file::OPEN && disposition != file::OVERWRITE {
        return status::ACCESS_DENIED;
    }
    let id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
    let does = uses_of(access) | if options & file::DELETE_ON_CLOSE != 0 { SHARE_DELETE } else { 0 };
    let object = |is_dir: bool, shared: Option<Arc<SharedFile>>| {
        let path = Arc::new(Mutex::new(path.clone()));
        if is_dir {
            let mut folders = OPEN_FOLDERS.lock();
            folders.retain(|f| f.strong_count() != 0);
            folders.push(Arc::downgrade(&path));
        }
        FileObject {
            id,
            path,
            is_dir,
            shared,
            position: Mutex::new(0),
            delete_on_close: Mutex::new(None),
            listing: Mutex::new(None),
            io: crate::nt::io::FileIo::with_options(options),
            watch: Mutex::new(None),
        }
    };
    // Share modes, before anything is done to it. (Folders have none here.)
    let open = |p: &str| {
        let s = open_shared(p).map_err(|_| status::ACCESS_DENIED)?;
        s.claim(id, does, share)?;
        Ok(object(false, Some(s)))
    };
    let (obj, info) = match (existing, disposition) {
        (Some(_), file::CREATE) => return status::OBJECT_NAME_COLLISION,
        (None, file::OPEN | file::OVERWRITE) => {
            return if parent_exists(&path) { status::OBJECT_NAME_NOT_FOUND } else { status::OBJECT_PATH_NOT_FOUND };
        }
        (Some((true, _)), _) if options & file::NON_DIRECTORY_FILE != 0 => return status::FILE_IS_A_DIRECTORY,
        (Some((false, _)), _) if want_dir => return status::NOT_A_DIRECTORY,
        (Some((true, _)), _) => (object(true, None), file::OPENED),
        (Some((false, _)), file::OPEN | file::OPEN_IF) => match open(&path) {
            Ok(f) => (f, file::OPENED),
            Err(e) => return e,
        },
        (Some((false, _)), _) => {
            // SUPERSEDE / OVERWRITE / OVERWRITE_IF: start empty.
            let f = match open(&path) {
                Ok(f) => f,
                Err(e) => return e,
            };
            match f.file().map_or(status::ACCESS_DENIED, |s| s.set_len(0)) {
                status::SUCCESS => {}
                status::USER_MAPPED_FILE => return status::USER_MAPPED_FILE,
                _ => return status::ACCESS_DENIED,
            }
            (f, if disposition == file::SUPERSEDE { file::SUPERSEDED } else { file::OVERWRITTEN })
        }
        (None, _) => {
            if !parent_exists(&path) {
                return status::OBJECT_PATH_NOT_FOUND;
            }
            let made = if want_dir { VFS.create_dir(&path) } else { VFS.write_file(&path, &[]) };
            if made.is_err() {
                return status::ACCESS_DENIED;
            }
            let f = if want_dir {
                object(true, None)
            } else {
                match open(&path) {
                    Ok(f) => f,
                    Err(e) => return e,
                }
            };
            (f, file::CREATED)
        }
    };
    if options & file::DELETE_ON_CLOSE != 0 {
        *obj.delete_on_close.lock() = Some(process_actor(proc));
    }
    let obj = Arc::new(obj);
    let inherit = unsafe { (oa as *const ObjectAttributes).read_unaligned().attributes } & 2 != 0; // OBJ_INHERIT
    let kept = if inherit { 0 } else { crate::nt::objects::HANDLE_NO_INHERIT };
    let h = proc.handles.lock().allocate_ref(crate::nt::objects::KernelObjectRef::File(obj), access, kept);
    unsafe { (out as *mut u64).write_unaligned(h as u64) };
    write_iosb(iosb, status::SUCCESS, info);
    status::SUCCESS
}

/// Reading or writing by a handle with `access`. (What a file may be used
/// for goes by the handle: a duplicate can have less than its source.)
pub fn can_read(access: u32) -> bool {
    access & file::READ_DATA != 0
}

pub fn can_write(access: u32) -> bool {
    access & (file::WRITE_DATA | file::APPEND_DATA) != 0
}

/// The offset an I/O starts at: ByteOffset if given (-1 = end of file,
/// -2 = current position), else the handle's position.
fn start_offset(f: &FileObject, access: u32, offset_ptr: u64, len: u64) -> u64 {
    let given = (offset_ptr != 0 && ptr_ok(offset_ptr, 8)).then(|| unsafe { (offset_ptr as *const i64).read_unaligned() });
    match given {
        Some(-1) => len,
        Some(o) if o >= 0 => o as u64,
        _ if access & file::APPEND_DATA != 0 && access & file::WRITE_DATA == 0 => len,
        _ => *f.position.lock(),
    }
}

/// The most read from a file at a time.
const READ_PART: usize = 256 * 1024;

pub fn read(f: &FileObject, access: u32, iosb: u64, buffer: u64, length: usize, offset_ptr: u64) -> NtStatus {
    let Some(shared) = f.file() else { return status::FILE_IS_A_DIRECTORY };
    if !can_read(access) {
        return status::ACCESS_DENIED;
    }
    let size = shared.file.len();
    let start = start_offset(f, access, offset_ptr, size);
    if !shared.locks.allows(f.id, crate::sched::kthread::current_pid() as u32, start, length, false) {
        write_iosb(iosb, status::FILE_LOCK_CONFLICT, 0);
        return status::FILE_LOCK_CONFLICT;
    }
    if start >= size && length > 0 {
        write_iosb(iosb, status::END_OF_FILE, 0);
        return status::END_OF_FILE;
    }
    // By way of the kernel's memory: the file is locked while it's read, and
    // would stay so if another thread took the buffer away meanwhile.
    let mut part = alloc::vec![0u8; length.min(READ_PART)];
    let mut n = 0;
    while n < length {
        let want = (length - n).min(part.len());
        let Ok(got) = shared.read_at(start + n as u64, &mut part[..want]) else {
            write_iosb(iosb, status::ACCESS_DENIED, 0);
            return status::ACCESS_DENIED;
        };
        if !crate::arch::usercopy::write(buffer + n as u64, &part[..got]) {
            write_iosb(iosb, status::ACCESS_VIOLATION, 0);
            return status::ACCESS_VIOLATION;
        }
        n += got;
        if got < want {
            break;
        }
    }
    *f.position.lock() = start + n as u64;
    write_iosb(iosb, status::SUCCESS, n as u64);
    status::SUCCESS
}

pub fn write(f: &FileObject, access: u32, iosb: u64, buffer: u64, length: usize, offset_ptr: u64) -> NtStatus {
    let Some(shared) = f.file() else { return status::FILE_IS_A_DIRECTORY };
    if !can_write(access) {
        return status::ACCESS_DENIED;
    }
    let start = start_offset(f, access, offset_ptr, shared.file.len());
    if !shared.locks.allows(f.id, crate::sched::kthread::current_pid() as u32, start, length, true) {
        write_iosb(iosb, status::FILE_LOCK_CONFLICT, 0);
        return status::FILE_LOCK_CONFLICT;
    }
    let data = unsafe { crate::arch::usercopy::bytes(buffer, length) };
    if let Err(e) = shared.write_at(start, data) {
        // A running program's image is sealed (ImageHold).
        let st = if e == crate::fs::vfs::VfsError::InUse { status::ACCESS_DENIED } else { status::DISK_FULL };
        write_iosb(iosb, st, 0);
        return st;
    }
    *f.position.lock() = start + length as u64;
    write_iosb(iosb, status::SUCCESS, length as u64);
    status::SUCCESS
}

fn attributes(is_dir: bool) -> u32 {
    if is_dir { file::ATTRIBUTE_DIRECTORY } else { file::ATTRIBUTE_ARCHIVE }
}

fn now_filetime() -> i64 {
    let k = nt_abi::kusd::ADDRESS as u64 + nt_abi::kusd::SYSTEM_TIME as u64;
    // Read through the process's own mapping of the shared page.
    unsafe { core::ptr::read_unaligned(k as *const i64) }
}

/// FILE_BASIC_INFORMATION (40 bytes) at `out`. One time is kept per file.
fn put_basic(out: u64, is_dir: bool, t: i64) {
    unsafe {
        for i in 0..4 {
            core::ptr::write_unaligned((out + i * 8) as *mut i64, t);
        }
        core::ptr::write_unaligned((out + 32) as *mut u32, attributes(is_dir));
        core::ptr::write_unaligned((out + 36) as *mut u32, 0);
    }
}

/// An access mask as Windows keeps it: generic rights mapped to the file
/// rights they stand for (MSYS2 checks FILE_WRITE_DATA on its std handles).
pub fn specific_access(access: u32) -> u32 {
    let mut a = access & 0x00FF_FFFF;
    if access & 0x8000_0000 != 0 { a |= 0x0012_0089; } // GENERIC_READ
    if access & 0x4000_0000 != 0 { a |= 0x0012_0116; } // GENERIC_WRITE
    if access & 0x2000_0000 != 0 { a |= 0x0012_00A0; } // GENERIC_EXECUTE
    if access & 0x1200_0000 != 0 { a |= 0x001F_01FF; } // GENERIC_ALL, MAXIMUM_ALLOWED
    a
}

/// The access asked for of the file at `path`, as Windows keeps it. For
/// MAXIMUM_ALLOWED that's what `proc` may do to it, and no more: a handle's
/// access is what writing goes by later.
fn file_access(proc: &crate::sched::process::Process, path: &str, access: u32) -> u32 {
    use crate::security::capability::Capability as C;
    const MAXIMUM_ALLOWED: u32 = 0x0200_0000;
    let mut a = specific_access(access & !MAXIMUM_ALLOWED);
    if access & MAXIMUM_ALLOWED != 0 {
        a |= specific_access(0xA000_0000); // GENERIC_READ | GENERIC_EXECUTE
        let who = process_actor(proc);
        let may = |cap, op| proc.capabilities.lock().has(cap) && may_access(who, path, op);
        if may(C::FsWrite, Op::Write) {
            a |= specific_access(file::GENERIC_WRITE);
        }
        if may(C::FsModify, Op::Delete) {
            a |= file::DELETE;
        }
    }
    a
}

/// NtQueryInformationFile(FileHandle, IoStatusBlock*, FileInformation*, Length, Class).
/// Basic, standard, internal, EA, access, name, position, mode, alignment,
/// all of those at once (FileAllInformation), network-open and
/// attribute-tag information.
pub fn query_information(f: &FileObject, access: u32, iosb: u64, out: u64, length: usize, class: u32) -> NtStatus {
    const EA: u32 = 7;
    const ACCESS: u32 = 8;
    const MODE: u32 = 16;
    const ALIGNMENT: u32 = 17;
    const ALL: u32 = 18;
    const NETWORK_OPEN: u32 = 34;
    const ATTRIBUTE_TAG: u32 = 35;
    const STATUS_BUFFER_OVERFLOW: NtStatus = 0x8000_0005u32 as NtStatus;

    let size = f.file().map_or(0, |s| s.file.len());
    let mtime = match f.file() {
        Some(s) if s.file.mtime() != 0 => s.file.mtime(),
        Some(_) => now_filetime(),
        None => mtime_of(&f.path.lock()),
    };
    let pending = f.delete_on_close.lock().is_some() || f.file().is_some_and(|s| s.delete_pending.load(Ordering::Relaxed));
    // A number for the file: its path, which is what two opens share.
    let id = {
        let mut h = 0xCBF2_9CE4_8422_2325u64;
        for b in open_key(&f.current_path()).bytes() {
            h = (h ^ b as u64).wrapping_mul(0x0100_0000_01B3);
        }
        h
    };
    let mut basic = [0u8; 40];
    put_basic(basic.as_mut_ptr() as u64, f.is_dir, mtime);
    let mut standard = [0u8; 24];
    standard[0..8].copy_from_slice(&((size + 4095) & !4095).to_le_bytes()); // AllocationSize
    standard[8..16].copy_from_slice(&size.to_le_bytes()); // EndOfFile
    standard[16..20].copy_from_slice(&1u32.to_le_bytes()); // NumberOfLinks
    standard[20] = pending as u8;
    standard[21] = f.is_dir as u8;
    let position = (*f.position.lock()).to_le_bytes();

    let mut info: Vec<u8> = Vec::new();
    let mut with_name = false;
    match class {
        file::BASIC_INFORMATION => info.extend_from_slice(&basic),
        file::STANDARD_INFORMATION => info.extend_from_slice(&standard),
        file::INTERNAL_INFORMATION => info.extend_from_slice(&id.to_le_bytes()),
        MODE => info.extend_from_slice(&if f.io.sync { file::SYNCHRONOUS_IO_NONALERT } else { 0 }.to_le_bytes()),
        EA | ALIGNMENT => info.extend_from_slice(&0u32.to_le_bytes()),
        ACCESS => info.extend_from_slice(&access.to_le_bytes()),
        file::POSITION_INFORMATION => info.extend_from_slice(&position),
        file::NAME_INFORMATION => with_name = true,
        ALL => {
            info.extend_from_slice(&basic);
            info.extend_from_slice(&standard);
            info.extend_from_slice(&id.to_le_bytes());
            info.extend_from_slice(&0u32.to_le_bytes()); // EaSize
            info.extend_from_slice(&access.to_le_bytes());
            info.extend_from_slice(&position);
            info.extend_from_slice(&0u32.to_le_bytes()); // Mode
            info.extend_from_slice(&0u32.to_le_bytes()); // AlignmentRequirement
            with_name = true;
        }
        NETWORK_OPEN => {
            info.extend_from_slice(&basic[..32]); // the four times
            info.extend_from_slice(&standard[..16]); // AllocationSize, EndOfFile
            info.extend_from_slice(&basic[32..36]); // FileAttributes
            info.extend_from_slice(&0u32.to_le_bytes());
        }
        ATTRIBUTE_TAG => {
            info.extend_from_slice(&basic[32..36]);
            info.extend_from_slice(&0u32.to_le_bytes()); // ReparseTag
        }
        _ => return status::INVALID_INFO_CLASS,
    }
    let mut st = status::SUCCESS;
    if with_name {
        // FileNameLength, then the name (as much as fits: STATUS_BUFFER_OVERFLOW).
        let path = f.current_path();
        let units: Vec<u16> = path.chars().map(|c| if c == '/' { '\\' } else { c }).collect::<String>().encode_utf16().collect();
        info.extend_from_slice(&((units.len() * 2) as u32).to_le_bytes());
        let fixed = info.len();
        if length < fixed {
            return status::BUFFER_TOO_SMALL;
        }
        for u in &units {
            info.extend_from_slice(&u.to_le_bytes());
        }
        if info.len() > length {
            info.truncate(length);
            st = STATUS_BUFFER_OVERFLOW;
        }
    } else if length < info.len() {
        return status::BUFFER_TOO_SMALL;
    }
    if !out_ok(out, info.len()) {
        return status::ACCESS_VIOLATION;
    }
    unsafe { core::ptr::copy_nonoverlapping(info.as_ptr(), out as *mut u8, info.len()) };
    write_iosb(iosb, st, info.len() as u64);
    st
}

/// NtSetInformationFile(FileHandle, IoStatusBlock*, FileInformation*, Length, Class).
///
/// Two things have to allow it: the handle's `access`, and, for deleting,
/// renaming and dating, whose file it is, by where it is now. (Its length goes
/// by the handle, as writing does: opening it to write asked whose it is.)
pub fn set_information(proc: &crate::sched::process::Process, f: &FileObject, access: u32, iosb: u64, info: u64, length: usize, class: u32) -> NtStatus {
    if !ptr_ok(info, length) || length == 0 {
        return status::ACCESS_VIOLATION;
    }
    let needed = match class {
        file::END_OF_FILE_INFORMATION | file::ALLOCATION_INFORMATION => file::WRITE_DATA,
        file::DISPOSITION_INFORMATION | file::RENAME_INFORMATION => file::DELETE,
        file::BASIC_INFORMATION => 0x100, // FILE_WRITE_ATTRIBUTES
        _ => 0,
    };
    if access & needed != needed {
        return status::ACCESS_DENIED;
    }
    match class {
        file::POSITION_INFORMATION if length >= 8 => *f.position.lock() = unsafe { (info as *const u64).read_unaligned() },
        file::END_OF_FILE_INFORMATION if length >= 8 => {
            let Some(shared) = f.file() else { return status::INVALID_PARAMETER };
            let s = shared.set_len(unsafe { (info as *const u64).read_unaligned() });
            if s != status::SUCCESS {
                return s;
            }
        }
        file::DISPOSITION_INFORMATION => {
            let on = unsafe { *(info as *const u8) } != 0;
            if on {
                if let Err(s) = require_access(proc, &f.current_path(), Op::Delete) {
                    return s;
                }
            }
            match f.file() {
                Some(s) if on && s.images.load(Ordering::Acquire) != 0 => return status::ACCESS_DENIED,
                Some(s) => s.delete_pending.store(on, Ordering::Release),
                None => {
                    let path = f.path.lock();
                    if on && !VFS.list_dir(&path).unwrap_or_default().is_empty() {
                        return status::DIRECTORY_NOT_EMPTY;
                    }
                    *f.delete_on_close.lock() = on.then(|| process_actor(proc));
                }
            }
        }
        file::RENAME_INFORMATION if length >= 20 => {
            let s = rename(proc, f, info, length);
            if s != status::SUCCESS {
                return s;
            }
        }
        file::BASIC_INFORMATION if length >= 40 => {
            // Times of 0 and -1 leave a time as it is. Attributes aren't kept.
            let t = unsafe { core::ptr::read_unaligned((info + 16) as *const i64) };
            if t > 0 {
                if let Err(s) = require_access(proc, &f.current_path(), Op::Write) {
                    return s;
                }
                if let Some(s) = f.file() {
                    let _ = s.file.set_mtime(t);
                }
            }
        }
        // Preallocation needs nothing.
        file::BASIC_INFORMATION | file::ALLOCATION_INFORMATION => {}
        _ => return status::INVALID_INFO_CLASS,
    }
    write_iosb(iosb, status::SUCCESS, 0);
    status::SUCCESS
}

/// FILE_RENAME_INFORMATION: ReplaceIfExists, RootDirectory, FileNameLength,
/// FileName. The name is a whole NT path.
fn rename(proc: &crate::sched::process::Process, f: &FileObject, info: u64, length: usize) -> NtStatus {
    let replace = unsafe { *(info as *const u8) } != 0;
    let bytes = unsafe { core::ptr::read_unaligned((info + 16) as *const u32) } as usize;
    if bytes % 2 != 0 || 20 + bytes > length {
        return status::INVALID_PARAMETER;
    }
    let units: Vec<u16> = (0..bytes / 2).map(|i| unsafe { core::ptr::read_unaligned((info + 20 + i as u64 * 2) as *const u16) }).collect();
    let name: String = char::decode_utf16(units).map(|c| c.unwrap_or('?')).collect();
    let Some(to) = vfs_path(&name) else { return status::OBJECT_NAME_INVALID };
    let from = f.current_path();
    // (Asked while nobody else can put another file at either.)
    let _names = Naming::both(&from, &to);
    for (path, op) in [(&from, Op::Delete), (&to, Op::Write)] {
        if let Err(s) = require_access(proc, path, op) {
            return s;
        }
    }
    let same = from.eq_ignore_ascii_case(&to);
    if !same {
        if !parent_exists(&to) {
            return status::OBJECT_PATH_NOT_FOUND;
        }
        match stat(&to) {
            None => {}
            Some(_) if !replace => return status::OBJECT_NAME_COLLISION,
            Some((true, _)) => return status::ACCESS_DENIED,
            Some(_) if find_open(&to).is_some() => return status::ACCESS_DENIED,
            Some(_) => {
                if VFS.delete_file(&to).is_err() {
                    return status::ACCESS_DENIED;
                }
            }
        }
    }
    // Windows reports a move between volumes this way; callers then copy.
    match VFS.rename(&from, &to) {
        Ok(()) => {}
        Err(crate::fs::vfs::VfsError::GenericError) => return STATUS_NOT_SAME_DEVICE,
        Err(_) => return status::ACCESS_DENIED,
    }
    // What's open at or under `from` has followed it (follow_rename).
    *f.path.lock() = to;
    status::SUCCESS
}

/// `name` matches a DOS wildcard `mask` (`*`, `?`), ignoring case.
fn wildcard(mask: &[char], name: &[char]) -> bool {
    match mask.first() {
        None => name.is_empty(),
        Some('*') => (0..=name.len()).any(|i| wildcard(&mask[1..], &name[i..])),
        Some('?') => !name.is_empty() && wildcard(&mask[1..], &name[1..]),
        Some(&c) => name.first().is_some_and(|&n| n.eq_ignore_ascii_case(&c)) && wildcard(&mask[1..], &name[1..]),
    }
}

/// NtQueryDirectoryFile(FileHandle, Event, ApcRoutine, ApcContext,
/// IoStatusBlock*, FileInformation*, Length, FileInformationClass,
/// ReturnSingleEntry, FileName*, RestartScan): one FILE_DIRECTORY_INFORMATION
/// entry per call. The mask (default "*") is taken on the first call.
pub fn query_directory(proc: &crate::sched::process::Process, f: &FileObject) -> NtStatus {
    // Arguments 4-10: IoStatusBlock, FileInformation, Length, Class,
    // ReturnSingleEntry (always treated as TRUE), FileName, RestartScan.
    let args: Vec<u64> = (4..11).map(|i| crate::arch::interrupts::syscall_stack_arg(i).unwrap_or(0)).collect();
    let (iosb, out, length, class, mask_ptr, restart) = (args[0], args[1], args[2] as u32 as usize, args[3] as u32, args[5], args[6] as u8 != 0);
    if !f.is_dir {
        return status::INVALID_PARAMETER;
    }
    // All start the same; the name's place is what differs. (The rest of what
    // the longer ones add stays zero: no EAs, no short names, no file ids.)
    let name_at = match class {
        file::DIRECTORY_INFORMATION => file::DIRECTORY_INFORMATION_SIZE,
        file::FULL_DIRECTORY_INFORMATION => 68,
        file::BOTH_DIRECTORY_INFORMATION => 94,
        file::ID_FULL_DIRECTORY_INFORMATION => 80,
        file::ID_BOTH_DIRECTORY_INFORMATION => 104,
        _ => return status::INVALID_INFO_CLASS,
    };
    let mut listing = f.listing.lock();
    if listing.is_none() || restart {
        let mask: Vec<char> = if mask_ptr != 0 { read_unicode(mask_ptr).unwrap_or_default().chars().collect() } else { Vec::new() };
        let mask = if mask.is_empty() { alloc::vec!['*'] } else { mask };
        let path = f.path.lock().clone();
        // The folder it opened may be gone, and someone else's in its place.
        if let Err(s) = require_access(proc, &path, Op::Read) {
            return s;
        }
        let now = now_filetime();
        let mut entries: Vec<ListEntry> = Vec::new();
        if path != "/" {
            for dot in [".", ".."] {
                entries.push(ListEntry { name: String::from(dot), size: 0, is_dir: true, mtime: now });
            }
        }
        for e in VFS.list_dir(&path).unwrap_or_default() {
            let is_dir = e.file_type == FileType::Directory;
            entries.push(ListEntry { name: e.name, size: e.size, is_dir, mtime: if e.mtime != 0 { e.mtime } else { now } });
        }
        entries.retain(|e| wildcard(&mask, &e.name.chars().collect::<Vec<_>>()));
        *listing = Some((entries, 0));
    }
    let (entries, next) = listing.as_mut().unwrap();
    let Some(ListEntry { name, size, is_dir, mtime }) = entries.get(*next).cloned() else {
        write_iosb(iosb, status::NO_MORE_FILES, 0);
        return status::NO_MORE_FILES;
    };
    let units: Vec<u16> = name.encode_utf16().collect();
    let need = name_at + units.len() * 2;
    if length < need {
        return status::BUFFER_TOO_SMALL;
    }
    if !out_ok(out, need) {
        return status::ACCESS_VIOLATION;
    }
    *next += 1;
    unsafe {
        core::ptr::write_bytes(out as *mut u8, 0, name_at);
        put_basic(out + 8, is_dir, mtime); // the four times, then (overwritten below) attributes
        core::ptr::write_unaligned((out + 40) as *mut u64, size); // EndOfFile
        core::ptr::write_unaligned((out + 48) as *mut u64, (size + 4095) & !4095); // AllocationSize
        core::ptr::write_unaligned((out + 56) as *mut u32, attributes(is_dir));
        core::ptr::write_unaligned((out + 60) as *mut u32, (units.len() * 2) as u32);
        crate::arch::usercopy::put_list(out + name_at as u64, &units);
    }
    write_iosb(iosb, status::SUCCESS, need as u64);
    status::SUCCESS
}

/// NtQueryAttributesFile(ObjectAttributes*, FILE_BASIC_INFORMATION*).
pub fn query_attributes(proc: &crate::sched::process::Process, oa: u64, out: u64) -> NtStatus {
    let (path, is_dir, _) = match look_up(proc, oa) {
        Ok(f) => f,
        Err(s) => return s,
    };
    if !out_ok(out, 40) {
        return status::ACCESS_VIOLATION;
    }
    put_basic(out, is_dir, mtime_of(&path));
    status::SUCCESS
}

/// NtQueryFullAttributesFile(ObjectAttributes*, FILE_NETWORK_OPEN_INFORMATION*):
/// its times, its sizes, then its attributes.
pub fn query_full_attributes(proc: &crate::sched::process::Process, oa: u64, out: u64) -> NtStatus {
    let (path, is_dir, size) = match look_up(proc, oa) {
        Ok(f) => f,
        Err(s) => return s,
    };
    if !out_ok(out, 56) {
        return status::ACCESS_VIOLATION;
    }
    // (One that's open may be longer than the disk knows yet.)
    let open = find_open(&path);
    let size = if is_dir { 0 } else { open.as_ref().map_or(size, |s| s.file.len()) };
    let t = open.map(|s| s.file.mtime()).filter(|&t| t != 0).unwrap_or_else(|| mtime_of(&path)) as u64;
    let info = [t, t, t, t, size.next_multiple_of(4096), size, attributes(is_dir) as u64];
    unsafe { core::ptr::write_unaligned(out as *mut [u64; 7], info) };
    status::SUCCESS
}

/// The file ObjectAttributes names, for asking about it: its path, whether it's
/// a folder, and its size.
fn look_up(proc: &crate::sched::process::Process, oa: u64) -> Result<(String, bool, u64), NtStatus> {
    let name = read_object_name(oa).ok_or(status::ACCESS_VIOLATION)?;
    let root = unsafe { (oa as *const ObjectAttributes).read_unaligned().root_directory } as u64;
    let path = path_from(proc, root, &name)?;
    crate::security::token::may_file(proc, &path, Op::Read)?;
    match stat(&path) {
        Some((is_dir, size)) => Ok((path, is_dir, size)),
        None if parent_exists(&path) => Err(status::OBJECT_NAME_NOT_FOUND),
        None => Err(status::OBJECT_PATH_NOT_FOUND),
    }
}

/// VEIL_AT_RESTART(from ObjectAttributes*, to ObjectAttributes* or 0, replace):
/// MoveFileEx's MOVEFILE_DELAY_UNTIL_REBOOT (nt/restart.rs).
pub fn at_restart(proc: &crate::sched::process::Process, from: u64, to: u64, replace: bool) -> NtStatus {
    let path = |oa: u64| read_object_name(oa).ok_or(status::ACCESS_VIOLATION).and_then(|n| vfs_path(&n).ok_or(status::OBJECT_NAME_INVALID));
    let (from, to) = match (path(from), if to == 0 { Ok(None) } else { path(to).map(Some) }) {
        (Ok(f), Ok(t)) => (f, t),
        (Err(s), _) | (_, Err(s)) => return s,
    };
    for (path, op) in [Some((&from, Op::Delete)), to.as_ref().map(|t| (t, Op::Write))].into_iter().flatten() {
        if let Err(s) = require_access(proc, path, op) {
            return s;
        }
    }
    if stat(&from).is_none() {
        return status::OBJECT_NAME_NOT_FOUND;
    }
    if to.as_ref().is_some_and(|t| !VFS.same_volume(&from, t)) {
        return STATUS_NOT_SAME_DEVICE;
    }
    crate::nt::restart::add(process_actor(proc).uid, &from, to.as_deref(), replace)
}

/// NtDeleteFile(ObjectAttributes*): a file, or an empty directory.
pub fn delete(proc: &crate::sched::process::Process, oa: u64) -> NtStatus {
    let Some(name) = read_object_name(oa) else { return status::ACCESS_VIOLATION };
    let Some(path) = vfs_path(&name) else { return status::OBJECT_NAME_INVALID };
    // (Asked while nobody else can put another file there.)
    let _name = Naming::new(&path);
    if let Err(s) = require_access(proc, &path, Op::Delete) {
        return s;
    }
    // Open somewhere: it goes when the last handle closes, if all of them
    // let it.
    if let Some(s) = find_open(&path) {
        if s.delete_pending.load(Ordering::Acquire) {
            return status::OBJECT_NAME_NOT_FOUND;
        }
        if let Err(e) = s.claim(0, SHARE_DELETE, 7) {
            return e;
        }
        if s.images.load(Ordering::Acquire) != 0 {
            return status::ACCESS_DENIED;
        }
        s.delete_pending.store(true, Ordering::Release);
        return status::SUCCESS;
    }
    match stat(&path) {
        None => status::OBJECT_NAME_NOT_FOUND,
        Some((true, _)) if !VFS.list_dir(&path).unwrap_or_default().is_empty() => status::DIRECTORY_NOT_EMPTY,
        Some(_) => match VFS.delete_file(&path) {
            Ok(()) => status::SUCCESS,
            Err(_) => status::ACCESS_DENIED,
        },
    }
}

pub fn flush(f: &FileObject, iosb: u64) -> NtStatus {
    let s = f.flush();
    // FlushFileBuffers means on the disk, write-back cache or not.
    let s = if crate::fs::block::flush_all() { s } else { STATUS_IO_DEVICE_ERROR };
    write_iosb(iosb, s, 0);
    s
}

// -----| locks and watches |-----

/// The range NtLockFile and NtUnlockFile are given: (offset, length).
fn lock_range(offset: u64, len: u64) -> Result<(u64, u64), NtStatus> {
    if !ptr_ok(offset, 8) || !ptr_ok(len, 8) {
        return Err(status::ACCESS_VIOLATION);
    }
    let (from, len) = unsafe { (core::ptr::read_unaligned(offset as *const u64), core::ptr::read_unaligned(len as *const u64)) };
    // It may end at the last byte there can be, not after it.
    if len != 0 && from.checked_add(len - 1).is_none() {
        return Err(status::INVALID_LOCK_RANGE);
    }
    Ok((from, len))
}

/// Begin a request on `f` with `begin`, which answers at once (Some) or
/// leaves it waiting (Some has claimed it); on a file opened for synchronous I/O, wait for it.
/// What it reads goes to `buffer`.
fn request(
    proc: &crate::sched::process::Process,
    f: Arc<FileObject>,
    (iosb, event, context): (u64, u64, u64),
    what: &'static str,
    buffer: u64,
    begin: impl FnOnce(&FileObject, &Arc<crate::nt::io::Request>) -> Option<(NtStatus, u64, Option<Vec<u8>>)>,
) -> NtStatus {
    let event = match crate::nt::io::begin_event(proc, event) {
        Ok(e) => e,
        Err(s) => return s,
    };
    let io = f.io.clone();
    if !io.sync {
        io.signaled.store(false, Ordering::Release);
    }
    let request = crate::nt::io::Request::new(proc, io.clone(), iosb, event.clone(), context);
    let begun = begin(&f, &request);
    // (Not kept while waiting: a thread stopped there never lets go of it.)
    drop(f);
    let (mut st, n, data) = match begun {
        Some(r) => {
            request.ended_in_call();
            r
        }
        None if !io.sync => return status::PENDING,
        None => request.wait(what),
    };
    if let Some(data) = data {
        if !out_ok(buffer, data.len()) || !crate::arch::usercopy::write(buffer, &data) {
            st = status::ACCESS_VIOLATION;
        }
    }
    write_iosb(iosb, st, n);
    io.ended_now(event.as_deref(), context, st, n);
    st
}

/// NtLockFile(file, event, apc, apc_context, iosb*, offset*, length*, key,
/// fail_immediately, exclusive).
pub fn lock(proc: &crate::sched::process::Process, f: Arc<FileObject>, access: u32, event: u64, apc: u64, context: u64) -> NtStatus {
    use crate::nt::locks::{Owner, Range, Taken};
    let args: Vec<u64> = (4..10).map(|i| crate::arch::interrupts::syscall_stack_arg(i).unwrap_or(0)).collect();
    if apc != 0 {
        return status::NOT_IMPLEMENTED;
    }
    if !can_read(access) && !can_write(access) {
        return status::ACCESS_DENIED;
    }
    let Some(shared) = f.shared() else { return status::INVALID_PARAMETER };
    let (from, len) = match lock_range(args[1], args[2]) {
        Ok(r) => r,
        Err(s) => return s,
    };
    let owner = Owner { file: f.id, pid: proc.pid as u32, key: args[3] as u32 };
    let range = Range { owner, from, len, exclusive: args[5] as u8 != 0 };
    let now = args[4] as u8 != 0;
    request(proc, f, (args[0], event, context), "a lock on a file", 0, move |_, request| {
        let place: Weak<dyn crate::nt::io::Waiting> = Arc::downgrade(&shared) as Weak<SharedFile>;
        request.waits_at(place);
        match shared.locks.take(range, request, now) {
            Taken::Granted => Some((status::SUCCESS, 0, None)),
            Taken::Refused => Some((status::LOCK_NOT_GRANTED, 0, None)),
            Taken::Waits => None,
        }
    })
}

/// NtUnlockFile(file, iosb*, offset*, length*, key).
pub fn unlock(proc: &crate::sched::process::Process, f: &FileObject, iosb: u64, offset: u64, len: u64) -> NtStatus {
    let key = crate::arch::interrupts::syscall_stack_arg(4).unwrap_or(0) as u32;
    let Some(shared) = f.file() else { return status::INVALID_PARAMETER };
    let (from, len) = match lock_range(offset, len) {
        Ok(r) => r,
        Err(s) => return s,
    };
    let s = match shared.locks.release(crate::nt::locks::Owner { file: f.id, pid: proc.pid as u32, key }, from, len) {
        Ok(ended) => {
            crate::nt::io::finish_all(ended);
            status::SUCCESS
        }
        Err(s) => s,
    };
    write_iosb(iosb, s, 0);
    s
}

/// NtNotifyChangeDirectoryFile(file, event, apc, apc_context, iosb*,
/// buffer*, length, filter, tree).
pub fn notify_change(proc: &crate::sched::process::Process, f: Arc<FileObject>, access: u32, event: u64, apc: u64, context: u64) -> NtStatus {
    let args: Vec<u64> = (4..9).map(|i| crate::arch::interrupts::syscall_stack_arg(i).unwrap_or(0)).collect();
    let (iosb, buffer, len) = (args[0], args[1], args[2] as u32 as usize);
    if apc != 0 {
        return status::NOT_IMPLEMENTED;
    }
    if !f.is_dir {
        return status::INVALID_PARAMETER;
    }
    if !can_read(access) {
        return status::ACCESS_DENIED; // FILE_LIST_DIRECTORY
    }
    if !out_ok(buffer, len) {
        return status::ACCESS_VIOLATION;
    }
    let watch = {
        let mut at = f.watch.lock();
        match &*at {
            Some(w) => w.clone(),
            None => match Watch::new(f.path.clone(), process_actor(proc), args[4] as u8 != 0, args[3] as u32, len) {
                Ok(w) => at.insert(w).clone(),
                Err(s) => return s,
            },
        }
    };
    request(proc, f, (iosb, event, context), "a change in a folder", buffer, move |_, request| {
        let place: Weak<dyn crate::nt::io::Waiting> = Arc::downgrade(&watch) as Weak<Watch>;
        request.waits_at(place);
        watch.next(request, buffer, len)
    })
}
