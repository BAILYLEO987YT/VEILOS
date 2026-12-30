use alloc::string::String;
use crate::nt::watch;
use alloc::vec::Vec;
use alloc::boxed::Box;
use alloc::sync::Arc;
use core::sync::atomic::{AtomicBool, Ordering};

// -----| vfs types |-----

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FileType {
    File,
    Directory,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VfsError {
    FileNotFound,
    IsDirectory,
    NotADirectory,
    ReadError,
    WriteError,
    GenericError,
    /// The volume is mounted read-only (it isn't VEILOS's; see block.rs).
    ReadOnly,
    /// The volume has no free space left.
    NoSpace,
    /// A program is running from it: it can't be changed, emptied or
    /// deleted until that program ends (see `Seal`).
    InUse,
}

pub struct DirEntry {
    pub name: String,
    pub size: u64,
    pub cluster: u32, // Internal handle, filesystem-specific
    pub file_type: FileType,
    /// Last write, as a FILETIME (0: not known).
    pub mtime: i64,
}

/// What's at a path.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Stat {
    pub is_dir: bool,
    pub size: u64,
    pub mtime: i64,
}

/// An open file as its filesystem keeps it. A filesystem with real partial I/O
/// (FAT) uses the location fields; the default methods keep the whole file in
/// `whole` and write it back on `sync`.
#[derive(Default)]
pub struct FileState {
    pub path: String,
    pub size: u64,
    pub mtime: i64,
    /// First cluster, and the clusters in order once `chain_loaded`.
    pub first: u32,
    pub chain: Vec<u32>,
    pub chain_loaded: bool,
    /// Where the directory entry is.
    pub entry_lba: u64,
    pub entry_off: usize,
    pub whole: Option<Vec<u8>>,
    /// Written since the last `sync`.
    pub dirty: bool,
    /// Whatever else its filesystem keeps for an open file (exFAT).
    pub private: Option<Box<dyn core::any::Any + Send>>,
    /// How the filesystem tells this open file that it was replaced, resized
    /// or deleted by someone else (`fat.rs`, `CHANGED` and `GONE`).
    pub link: Option<Arc<core::sync::atomic::AtomicU32>>,
}

// -----| traits |-----

/// Anything that can read/write 512-byte sectors (see `block::Partition`).
/// `buffer_virt` is a kernel virtual address of `count * 512` bytes.
pub trait BlockDevice: Send + Sync {
    fn read_sectors(&self, lba: u64, count: u32, buffer_virt: u64) -> bool;
    fn write_sectors(&self, lba: u64, count: u32, buffer_virt: u64) -> bool;
    /// `write_sectors`, straight to the device in either mode, without
    /// keeping a copy in the cache.
    fn write_direct(&self, lba: u64, count: u32, buffer_virt: u64) -> bool {
        self.write_sectors(lba, count, buffer_virt)
    }
    /// A barrier: everything written so far is on the medium, and stays
    /// there if the power goes, once this returns true.
    fn sync(&self) -> bool;
    /// Nothing written here outlives a restart (the RAM disk).
    fn volatile(&self) -> bool {
        false
    }
    /// The disk under this device and where the device starts on it, for
    /// writing with nothing else running (crash.rs). None if it isn't one.
    fn on_disk(&self) -> Option<(alloc::sync::Arc<crate::fs::block::Disk>, u64)> {
        None
    }
}

pub trait FileSystem: Send + Sync {
    /// The device sectors holding a file's bytes, in order (crash.rs writes
    /// a reserved file through them). None where it can't say.
    fn file_sectors(&self, device: &dyn BlockDevice, path: &str) -> Option<Vec<u64>> {
        let _ = (device, path);
        None
    }
    fn read_file(&self, device: &dyn BlockDevice, path: &str) -> Result<Vec<u8>, VfsError>;
    fn list_dir(&self, device: &dyn BlockDevice, path: &str) -> Result<Vec<DirEntry>, VfsError>;
    /// Create or overwrite a file with the given data.
    /// Implementations that do not support writes return Err(VfsError::WriteError).
    fn write_file(&self, device: &dyn BlockDevice, path: &str, data: &[u8]) -> Result<(), VfsError> {
        let _ = (device, path, data);
        Err(VfsError::WriteError)
    }
    /// Delete a file (or an empty directory).
    fn delete_file(&self, device: &dyn BlockDevice, path: &str) -> Result<(), VfsError> {
        let _ = (device, path);
        Err(VfsError::WriteError)
    }
    /// Create a directory. Succeeds if it already exists; the parent must exist.
    fn create_dir(&self, device: &dyn BlockDevice, path: &str) -> Result<(), VfsError> {
        let _ = (device, path);
        Err(VfsError::WriteError)
    }
    /// `path` with its names folded as `lookup` compares them, so two paths
    /// of one file come out the same, whether or not it's there. None: only
    /// the case of ASCII letters is ignored, as everywhere else.
    fn case_key(&self, device: &dyn BlockDevice, path: &str) -> Option<String> {
        let _ = (device, path);
        None
    }
    /// Bytes free on the volume. None where it can't say.
    fn free_bytes(&self, device: &dyn BlockDevice) -> Option<u64> {
        let _ = device;
        None
    }
    /// The volume's size (the space for files). None where it can't say.
    fn total_bytes(&self) -> Option<u64> {
        None
    }
    /// What kind of filesystem it is ("FAT32", "NTFS"), for people.
    fn fs_name(&self) -> &'static str {
        "unknown"
    }
    /// What's at `path`. The default looks through its parent's listing.
    fn stat(&self, device: &dyn BlockDevice, path: &str) -> Option<Stat> {
        let trimmed = path.trim_end_matches('/');
        if trimmed.is_empty() {
            return Some(Stat { is_dir: true, size: 0, mtime: 0 });
        }
        let (dir, name) = trimmed.rsplit_once('/').unwrap_or(("", trimmed));
        let listing = self.list_dir(device, if dir.is_empty() { "/" } else { dir }).ok()?;
        listing.into_iter().find(|e| e.name.eq_ignore_ascii_case(name)).map(|e| Stat {
            is_dir: e.file_type == FileType::Directory,
            size: e.size,
            mtime: e.mtime,
        })
    }
    /// Open a file for `read_at` and `write_at`.
    fn open_file(&self, device: &dyn BlockDevice, path: &str) -> Result<FileState, VfsError> {
        let whole = self.read_file(device, path)?;
        Ok(FileState { path: String::from(path), size: whole.len() as u64, whole: Some(whole), ..FileState::default() })
    }
    /// An open file's size, also if it was replaced by its path since.
    fn size(&self, device: &dyn BlockDevice, f: &mut FileState) -> u64 {
        let _ = device;
        f.size
    }
    /// Read at `off`: the bytes read, 0 at or past the end.
    fn read_at(&self, device: &dyn BlockDevice, f: &mut FileState, off: u64, buf: &mut [u8]) -> Result<usize, VfsError> {
        let _ = device;
        let whole = f.whole.as_ref().ok_or(VfsError::ReadError)?;
        let start = (off as usize).min(whole.len());
        let n = buf.len().min(whole.len() - start);
        buf[..n].copy_from_slice(&whole[start..start + n]);
        Ok(n)
    }
    /// Write at `off`, growing the file if needed. A gap reads as zeros.
    fn write_at(&self, device: &dyn BlockDevice, f: &mut FileState, off: u64, data: &[u8]) -> Result<(), VfsError> {
        let _ = device;
        let whole = f.whole.as_mut().ok_or(VfsError::WriteError)?;
        let end = off as usize + data.len();
        if whole.len() < end {
            whole.resize(end, 0);
        }
        whole[off as usize..end].copy_from_slice(data);
        f.size = whole.len() as u64;
        f.dirty = true;
        Ok(())
    }
    fn set_len(&self, device: &dyn BlockDevice, f: &mut FileState, len: u64) -> Result<(), VfsError> {
        let _ = device;
        let whole = f.whole.as_mut().ok_or(VfsError::WriteError)?;
        whole.resize(len as usize, 0);
        f.size = len;
        f.dirty = true;
        Ok(())
    }
    /// Does making a file longer write zeros over all of the new part? That
    /// takes a while, so it's then done in steps (nt/file.rs).
    fn growing_writes(&self) -> bool {
        false
    }
    /// Everything written so far on the disk.
    fn sync(&self, device: &dyn BlockDevice, f: &mut FileState) -> Result<(), VfsError> {
        if !f.dirty {
            return Ok(());
        }
        f.dirty = false;
        match &f.whole {
            Some(whole) => self.write_file(device, &f.path, whole),
            None => Ok(()),
        }
    }
    /// Set the last-write time. Filesystems that can't keep it ignore this.
    fn set_mtime(&self, device: &dyn BlockDevice, f: &mut FileState, mtime: i64) -> Result<(), VfsError> {
        let _ = device;
        f.mtime = mtime;
        Ok(())
    }
    /// The volume is about to be written to: finish what a power cut
    /// interrupted, check it and repair what's wrong. What was repaired, for
    /// the user, if anything. Filesystems that are only read do nothing.
    fn prepare(&self, device: &dyn BlockDevice) -> Option<String> {
        let _ = device;
        None
    }
    /// Every change made so far on the medium (FlushFileBuffers).
    fn commit(&self, device: &dyn BlockDevice) -> Result<(), VfsError> {
        let _ = device;
        Ok(())
    }
    /// Once a second, from the main loop. Must not wait for a lock.
    fn tick(&self, device: &dyn BlockDevice) {
        let _ = device;
    }
    /// The power goes off, or the volume is given up: leave it complete and
    /// marked clean, as another system expects to find it.
    fn settle(&self, device: &dyn BlockDevice) -> Result<(), VfsError> {
        self.commit(device)
    }
    /// Move a file or directory; `to` must not exist. The default copies a file.
    fn rename(&self, device: &dyn BlockDevice, from: &str, to: &str) -> Result<(), VfsError> {
        let data = self.read_file(device, from)?;
        self.write_file(device, to, &data)?;
        self.delete_file(device, from)
    }
    /// Get ready to change a volume that isn't VEILOS's, `sectors` long, which
    /// an administrator turned writing on for (fs::volume_writes): check it,
    /// changing nothing. Refused by every filesystem that doesn't have this.
    fn begin_writes(&self, device: &dyn BlockDevice, sectors: u64) -> Result<(), &'static str> {
        let _ = (device, sectors);
        Err("VEILOS only writes to other disks if they are exFAT")
    }
    /// Mark such a volume as clean again if it has been idle for a moment,
    /// or now (`force`). False once a write has failed.
    fn mark_clean(&self, device: &dyn BlockDevice, force: bool) -> bool {
        let _ = (device, force);
        true
    }
    /// Finish writing to such a volume. False if it needs checking.
    fn end_writes(&self, device: &dyn BlockDevice) -> bool {
        let _ = device;
        true
    }
}

// -----| paths |-----

/// `path` as the one path its file has: from the root, single slashes (`\`
/// is one too: no name can hold it), none at the end, "." dropped and ".."
/// gone up (never above the root). There are no links, so ".." can be worked
/// out from the text.
///
/// Every VfsManager call takes its path through this, and so does what
/// decides by path (security::access, mode::system_path): otherwise
/// "/home/me/../bob" and "/home//bob" are Bob's folder to one and not to the
/// other.
pub fn clean_path(path: &str) -> String {
    let mut out = String::with_capacity(path.len() + 1);
    for part in path.split(['/', '\\']) {
        match part {
            "" | "." => {}
            ".." => out.truncate(out.rfind('/').unwrap_or(0)),
            p => {
                out.push('/');
                out.push_str(p);
            }
        }
    }
    if out.is_empty() {
        out.push('/');
    }
    out
}

// -----| vfs manager |-----

/// A volume, as Settings' Storage shows it (VfsManager::volumes).
pub struct VolumeInfo {
    pub path: String,
    pub fs: &'static str,
    pub total: Option<u64>,
    pub free: Option<u64>,
    pub read_only: bool,
}

pub struct MountedFileSystem {
    pub path: String,
    pub fs: Box<dyn FileSystem>,
    pub device: Box<dyn BlockDevice>,
    /// Nothing may change on it, unless `opened`.
    pub read_only: bool,
    /// An administrator turned writing on for it (fs::volume_writes).
    pub opened: AtomicBool,
}

impl MountedFileSystem {
    pub fn is_read_only(&self) -> bool {
        self.read_only && !self.opened.load(Ordering::Acquire)
    }
    fn writable(&self) -> Result<(), VfsError> {
        if self.is_read_only() { Err(VfsError::ReadOnly) } else { Ok(()) }
    }
}

/// An open file. Reads and writes reach the disk without passing through a
/// copy of the whole file, unless its filesystem works that way.
pub struct VfsFile {
    mount: Arc<MountedFileSystem>,
    state: spin::Mutex<FileState>,
    /// Written to: its folder is noted as changed when it closes.
    written: core::sync::atomic::AtomicBool,
}

/// Files open, through any path (sys/counters.rs).
pub fn open_count() -> usize { OPEN.load(Ordering::Relaxed) }
static OPEN: core::sync::atomic::AtomicUsize = core::sync::atomic::AtomicUsize::new(0);

impl Drop for VfsFile {
    fn drop(&mut self) {
        OPEN.fetch_sub(1, Ordering::Relaxed);
        if *self.written.get_mut() {
            let path = &self.state.get_mut().path;
            note_changed(&alloc::format!("{}/{}", self.mount.path.trim_end_matches('/'), path.trim_start_matches('/')));
        }
    }
}

// -----| changed folders |-----

/// The folders something changed in since `take_changed`, each once, and
/// whether there were too many to keep.
static CHANGED: spin::Mutex<(Vec<String>, bool)> = spin::Mutex::new((Vec::new(), false));

/// `path` was made, written, renamed or deleted: its folder's listing is
/// no longer what it was.
fn note_changed(path: &str) {
    crate::net::mesh_sync::noted(path);
    let dir = match path.trim_end_matches('/').rsplit_once('/') {
        Some((d, _)) if !d.is_empty() => d,
        _ => "/",
    };
    let mut c = CHANGED.lock();
    if c.0.iter().any(|d| d.eq_ignore_ascii_case(dir)) {
        return;
    }
    if c.0.len() < 64 {
        c.0.push(String::from(dir));
    } else {
        c.1 = true;
    }
}

/// The folders changed since the last call, for whoever shows them; true:
/// there were more.
pub fn take_changed() -> (Vec<String>, bool) {
    core::mem::take(&mut *CHANGED.lock())
}

impl VfsFile {
    /// Keep this file as it is for as long as the seal lives: its bytes can't
    /// be written, it can't be resized, overwritten or deleted, through this
    /// handle or any other. It can still be read and renamed (the seal follows
    /// a rename). For a program's image: what runs is what's on the disk.
    pub fn seal(&self) -> Seal {
        let (path, first) = {
            let st = self.state.lock();
            (st.path.to_ascii_lowercase(), st.first)
        };
        let id = NEXT_SEAL.fetch_add(1, core::sync::atomic::Ordering::Relaxed);
        SEALS.lock().push(SealEntry { id, mount: Arc::as_ptr(&self.mount) as usize, path, first });
        Seal(id)
    }
    fn sealed(&self) -> Result<(), VfsError> {
        let mount = Arc::as_ptr(&self.mount) as usize;
        let mut st = self.state.lock();
        // Replaced by its path since: it starts elsewhere now.
        self.mount.fs.size(&*self.mount.device, &mut st);
        let (path, first) = (&st.path, st.first);
        // A filesystem that writes in place (FAT) is matched by where the
        // file is as well, so a handle opened before a rename still can't
        // write into it.
        let hit = SEALS.lock().iter().any(|e| e.mount == mount && ((first != 0 && e.first == first) || e.path.eq_ignore_ascii_case(path)));
        if hit { Err(VfsError::InUse) } else { Ok(()) }
    }
    pub fn len(&self) -> u64 {
        self.mount.fs.size(&*self.mount.device, &mut self.state.lock())
    }
    pub fn mtime(&self) -> i64 {
        self.state.lock().mtime
    }
    pub fn read_at(&self, off: u64, buf: &mut [u8]) -> Result<usize, VfsError> {
        self.mount.fs.read_at(&*self.mount.device, &mut self.state.lock(), off, buf)
    }
    pub fn write_at(&self, off: u64, data: &[u8]) -> Result<(), VfsError> {
        self.mount.writable()?;
        self.sealed()?;
        self.written.store(true, core::sync::atomic::Ordering::Relaxed);
        self.mount.fs.write_at(&*self.mount.device, &mut self.state.lock(), off, data)
    }
    /// See `FileSystem::growing_writes`.
    pub fn growing_writes(&self) -> bool {
        self.mount.fs.growing_writes()
    }
    pub fn set_len(&self, len: u64) -> Result<(), VfsError> {
        self.mount.writable()?;
        self.sealed()?;
        self.written.store(true, core::sync::atomic::Ordering::Relaxed);
        self.mount.fs.set_len(&*self.mount.device, &mut self.state.lock(), len)
    }
    pub fn sync(&self) -> Result<(), VfsError> {
        if self.mount.is_read_only() {
            return Ok(()); // nothing was written
        }
        self.mount.fs.sync(&*self.mount.device, &mut self.state.lock())
    }
    pub fn set_mtime(&self, mtime: i64) -> Result<(), VfsError> {
        self.mount.writable()?;
        self.mount.fs.set_mtime(&*self.mount.device, &mut self.state.lock(), mtime)
    }
    /// The file now lives at the volume path of VFS path `path`: look it up
    /// again, as its directory entry has moved.
    pub fn moved(&self, path: &str) -> Result<(), VfsError> {
        let path = clean_path(path);
        let rel = VfsManager::strip_mount_prefix(&path, &self.mount.path);
        *self.state.lock() = self.mount.fs.open_file(&*self.mount.device, rel)?;
        Ok(())
    }
}

// -----| seals |-----

/// A sealed file (`VfsFile::seal`): on which mount, its mount-relative path
/// (lower case; it follows a rename) and, where the filesystem has one, its
/// first cluster.
struct SealEntry {
    id: u64,
    mount: usize,
    path: String,
    first: u32,
}

static SEALS: spin::Mutex<Vec<SealEntry>> = spin::Mutex::new(Vec::new());
static NEXT_SEAL: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(1);

/// The file stays sealed while this lives.
pub struct Seal(u64);

impl Drop for Seal {
    fn drop(&mut self) {
        SEALS.lock().retain(|e| e.id != self.0);
    }
}

/// Is `rel` on `mount` sealed?
fn path_sealed(mount: &Arc<MountedFileSystem>, rel: &str) -> Result<(), VfsError> {
    let m = Arc::as_ptr(mount) as usize;
    if SEALS.lock().iter().any(|e| e.mount == m && e.path.eq_ignore_ascii_case(rel)) {
        Err(VfsError::InUse)
    } else {
        Ok(())
    }
}

/// `from` on `mount` is now `to`: seals at or under it follow.
fn seals_renamed(mount: &Arc<MountedFileSystem>, from: &str, to: &str) {
    let m = Arc::as_ptr(mount) as usize;
    let from = from.trim_end_matches('/').to_ascii_lowercase();
    let to = to.trim_end_matches('/').to_ascii_lowercase();
    for e in SEALS.lock().iter_mut().filter(|e| e.mount == m) {
        if e.path == from {
            e.path = to.clone();
        } else if e.path.len() > from.len() && e.path.starts_with(&from) && e.path.as_bytes()[from.len()] == b'/' {
            e.path = alloc::format!("{}{}", to, &e.path[from.len()..]);
        }
    }
}

/// The mount table.
///
/// The lock is held only to find the mount that owns a path; the filesystem
/// call itself runs without it. It used to be one `spin::Mutex<VfsManager>`
/// held across every disk operation, which serialised all file I/O
/// system-wide. Each disk has its own lock now (`block::Disk`).
pub struct VfsManager {
    mounts: spin::Mutex<Vec<Arc<MountedFileSystem>>>,
}

impl VfsManager {
    pub const fn new() -> Self {
        Self { mounts: spin::Mutex::new(Vec::new()) }
    }

    pub fn mount(&self, path: String, fs: Box<dyn FileSystem>, device: Box<dyn BlockDevice>, read_only: bool) {
        self.mounts.lock().push(Arc::new(MountedFileSystem { path, fs, device, read_only, opened: AtomicBool::new(false) }));
    }

    /// The filesystem mounted at `/`.
    pub fn root_mount(&self) -> Option<Arc<MountedFileSystem>> {
        self.mounts.lock().iter().find(|m| m.path == "/").cloned()
    }

    /// Every mount, and the one at exactly `path`.
    pub fn all_mounts(&self) -> Vec<Arc<MountedFileSystem>> {
        self.mounts.lock().clone()
    }
    pub fn mount_at(&self, path: &str) -> Option<Arc<MountedFileSystem>> {
        self.mounts.lock().iter().find(|m| m.path.eq_ignore_ascii_case(path)).cloned()
    }

    /// Forget every mount on disk `name` (the installer, before it erases
    /// it). Returns how many there were.
    pub fn unmount_disk(&self, name: &str) -> usize {
        // Files open on it must not write to it any more.
        crate::fs::volume_writes::end_disk(name);
        let mut mounts = self.mounts.lock();
        let before = mounts.len();
        mounts.retain(|m| !m.device.on_disk().is_some_and(|(d, _)| d.name == name));
        before - mounts.len()
    }

    pub fn mount_count(&self) -> usize {
        self.mounts.lock().len()
    }

    /// The volumes that can be written to.
    fn writable_mounts(&self) -> Vec<Arc<MountedFileSystem>> {
        self.mounts.lock().iter().filter(|m| !m.read_only).cloned().collect()
    }

    /// Every change made so far onto the media. False if one couldn't be.
    /// Call `block::flush_all`, which also does the disks' caches.
    pub fn commit_all(&self) -> bool {
        let mut ok = true;
        for m in self.writable_mounts() {
            if let Err(e) = m.fs.commit(&*m.device) {
                crate::serial_println!("[VFS] {}: changes couldn't be written to the disk: {:?}", m.path, e);
                ok = false;
            }
        }
        ok
    }

    /// Once a second (`block::tick`).
    pub fn tick_all(&self) {
        let mounts: Vec<Arc<MountedFileSystem>> = match self.mounts.try_lock() {
            Some(m) => m.iter().filter(|m| !m.read_only).cloned().collect(),
            None => return,
        };
        for m in mounts {
            m.fs.tick(&*m.device);
        }
    }

    /// The power goes off: leave every volume complete and marked clean.
    /// Later writes are still safe (they mark it in use again).
    pub fn settle_all(&self) {
        for m in self.writable_mounts() {
            if let Err(e) = m.fs.settle(&*m.device) {
                crate::serial_println!("[VFS] {}: not closed cleanly: {:?}", m.path, e);
            }
        }
    }

    /// Where each volume is mounted, in the order they were.
    pub fn mount_points(&self) -> Vec<String> {
        self.mounts.lock().iter().map(|m| m.path.clone()).collect()
    }

    /// Returns true if `path` falls under `mount_point`.
    /// Handles three cases:
    ///   1. Root mount ("/") — matches every absolute path.
    ///   2. Exact match — path IS the mount point (e.g. listing the mount dir itself).
    ///   3. Prefix match — path starts with mount_point followed by '/'
    ///      so "/foo" never incorrectly matches "/foobar/file.txt".
    /// Case-insensitive, like the FAT names underneath (the terminal
    /// upper-cases what it's given, so `/MNT/D1P0` must reach `/mnt/d1p0`).
    fn path_under_mount(path: &str, mount_point: &str) -> bool {
        if mount_point == "/" {
            return true;
        }
        let n = mount_point.len();
        path.len() >= n
            && path.is_char_boundary(n)
            && path[..n].eq_ignore_ascii_case(mount_point)
            && (path.len() == n || path[n..].starts_with('/'))
    }

    /// Strip the mount-point prefix from `path`, returning the filesystem-relative path.
    /// For root mounts the path is returned unchanged (it already starts with '/').
    fn strip_mount_prefix<'a>(path: &'a str, mount_point: &str) -> &'a str {
        if mount_point == "/" {
            path
        } else {
            let stripped = &path[mount_point.len()..];
            if stripped.is_empty() { "/" } else { stripped }
        }
    }

    /// The mount owning `path` (the longest matching mount point, so
    /// `/mnt/d1p0/x` goes to that mount rather than to `/`) and the path
    /// relative to it.
    fn resolve(&self, path: &str) -> Option<(Arc<MountedFileSystem>, String)> {
        let path = &clean_path(path);
        let mounts = self.mounts.lock();
        let mount = mounts
            .iter()
            .filter(|m| Self::path_under_mount(path, &m.path))
            .max_by_key(|m| m.path.len())?
            .clone();
        let relative = String::from(Self::strip_mount_prefix(path, &mount.path));
        Some((mount, relative))
    }

    /// What to compare `path` by where its volume ignores the case of more
    /// than ASCII letters (exFAT): the same for every path of one file. None
    /// elsewhere: `clean_path` in lower case is that already.
    pub fn case_key(&self, path: &str) -> Option<String> {
        let (m, rel) = self.resolve(path)?;
        let key = m.fs.case_key(&*m.device, &rel)?;
        Some(alloc::format!("{}{}", m.path.trim_end_matches('/').to_ascii_lowercase(), key.trim_end_matches('/')))
    }

    /// The disk and absolute sectors holding `path`'s bytes (crash.rs).
    pub fn file_sectors(&self, path: &str) -> Option<(alloc::sync::Arc<crate::fs::block::Disk>, Vec<u64>)> {
        let (m, rel) = self.resolve(path)?;
        if m.is_read_only() {
            return None;
        }
        let (disk, start) = m.device.on_disk()?;
        let lbas = m.fs.file_sectors(&*m.device, &rel)?;
        Some((disk, lbas.into_iter().map(|l| start + l).collect()))
    }

    pub fn read_file(&self, path: &str) -> Result<Vec<u8>, VfsError> {
        match self.resolve(path) {
            Some((m, rel)) => m.fs.read_file(&*m.device, &rel),
            None => {
                crate::serial_println!("[VFS] read_file: no mount matched for '{}'", path);
                Err(VfsError::FileNotFound)
            }
        }
    }

    /// List a directory. Mount points that sit directly inside it (e.g.
    /// `mnt` in `/`, `d1p0` in `/mnt`) are listed too, even when the parent
    /// filesystem has no such directory.
    pub fn list_dir(&self, path: &str) -> Result<Vec<DirEntry>, VfsError> {
        let path = &clean_path(path);
        let listed = self.resolve(path).map(|(m, rel)| m.fs.list_dir(&*m.device, &rel));
        let children = self.mount_children(path);
        let as_dir = |name: String| DirEntry { name, size: 0, cluster: 0, file_type: FileType::Directory, mtime: 0 };
        match listed {
            Some(Ok(mut entries)) => {
                for name in children {
                    if !entries.iter().any(|e| e.name.eq_ignore_ascii_case(&name)) {
                        entries.push(as_dir(name));
                    }
                }
                Ok(entries)
            }
            _ if !children.is_empty() => Ok(children.into_iter().map(as_dir).collect()),
            Some(Err(e)) => Err(e),
            None => Err(VfsError::FileNotFound),
        }
    }

    /// Is `path` a mount point, or a folder with one somewhere under it?
    /// Deleting or renaming it would reach into another volume.
    pub fn holds_mount(&self, path: &str) -> bool {
        let p = clean_path(path);
        if p == "/" {
            return true;
        }
        self.mounts.lock().iter().any(|m| {
            m.path.len() >= p.len()
                && m.path.as_bytes()[..p.len()].eq_ignore_ascii_case(p.as_bytes())
                && (m.path.len() == p.len() || m.path.as_bytes()[p.len()] == b'/')
        })
    }

    /// Names of the next path component of every mount point below `dir`.
    fn mount_children(&self, dir: &str) -> Vec<String> {
        let prefix = if dir.ends_with('/') { String::from(dir) } else { alloc::format!("{}/", dir) };
        let mut names: Vec<String> = Vec::new();
        for m in self.mounts.lock().iter() {
            let rest = (m.path.len() > prefix.len() && m.path[..prefix.len()].eq_ignore_ascii_case(&prefix))
                .then(|| &m.path[prefix.len()..]);
            if let Some(rest) = rest {
                if let Some(first) = rest.split('/').next().filter(|s| !s.is_empty()) {
                    if !names.iter().any(|n| n == first) {
                        names.push(String::from(first));
                    }
                }
            }
        }
        names
    }

    /// What's at `path`; a mount point counts as a directory.
    pub fn stat(&self, path: &str) -> Option<Stat> {
        if let Some(s) = self.resolve(path).and_then(|(m, rel)| m.fs.stat(&*m.device, &rel)) {
            return Some(s);
        }
        let path = clean_path(path);
        let (dir, name) = path.rsplit_once('/')?;
        let dir = if dir.is_empty() { "/" } else { dir };
        self.mount_children(dir).iter().any(|c| c.eq_ignore_ascii_case(name)).then_some(Stat { is_dir: true, size: 0, mtime: 0 })
    }

    /// Is `path` on a volume mounted read-only (another disk's, or a
    /// read-only root)?
    pub fn is_read_only(&self, path: &str) -> bool {
        self.resolve(path).is_some_and(|(m, _)| m.is_read_only())
    }

    /// Are `a` and `b` on the same volume?
    pub fn same_volume(&self, a: &str, b: &str) -> bool {
        match (self.resolve(a), self.resolve(b)) {
            (Some((m, _)), Some((n, _))) => Arc::ptr_eq(&m, &n),
            _ => false,
        }
    }

    /// Every volume mounted, for Settings' Storage: where, what, its size
    /// and how much is free (None where the filesystem can't say).
    pub fn volumes(&self) -> Vec<VolumeInfo> {
        let mounts: Vec<Arc<MountedFileSystem>> = self.mounts.lock().clone();
        mounts.iter().map(|m| VolumeInfo {
            path: m.path.clone(),
            fs: m.fs.fs_name(),
            total: m.fs.total_bytes(),
            free: if m.is_read_only() { None } else { m.fs.free_bytes(&*m.device) },
            read_only: m.is_read_only(),
        }).collect()
    }

    /// Bytes free on the volume holding `path`. None where it can't say
    /// (no such volume, or its filesystem doesn't know); 0 if read-only.
    pub fn free_bytes(&self, path: &str) -> Option<u64> {
        let (m, _) = self.resolve(path)?;
        if m.is_read_only() {
            return Some(0);
        }
        m.fs.free_bytes(&*m.device)
    }

    /// The size of the volume holding `path` and the bytes free on it (0
    /// if read-only). None where it can't say.
    pub fn space(&self, path: &str) -> Option<(u64, u64)> {
        let (m, _) = self.resolve(path)?;
        let total = m.fs.total_bytes()?;
        let free = if m.is_read_only() { 0 } else { m.fs.free_bytes(&*m.device)? };
        Some((total, free.min(total)))
    }

    pub fn open(&self, path: &str) -> Result<VfsFile, VfsError> {
        let (mount, rel) = self.resolve(path).ok_or(VfsError::FileNotFound)?;
        let state = mount.fs.open_file(&*mount.device, &rel)?;
        OPEN.fetch_add(1, Ordering::Relaxed);
        Ok(VfsFile { mount, state: spin::Mutex::new(state), written: core::sync::atomic::AtomicBool::new(false) })
    }

    /// Move a file or directory within one volume; `to` must not exist.
    /// GenericError means the two paths are on different volumes.
    pub fn rename(&self, from: &str, to: &str) -> Result<(), VfsError> {
        let (from, to) = (&clean_path(from), &clean_path(to));
        let (m, f) = self.resolve(from).ok_or(VfsError::FileNotFound)?;
        let (n, t) = self.resolve(to).ok_or(VfsError::FileNotFound)?;
        if !Arc::ptr_eq(&m, &n) {
            return Err(VfsError::GenericError);
        }
        m.writable()?;
        // Over a sealed file would delete it (a change of case alone wouldn't).
        if !f.eq_ignore_ascii_case(&t) {
            path_sealed(&n, &t)?;
        }
        crate::nt::file::before_rename(from);
        m.fs.rename(&*m.device, &f, &t)?;
        seals_renamed(&m, &f, &t);
        // Files open at or under it follow it, whoever renamed it.
        crate::nt::file::follow_rename(from, to);
        if watch::any() {
            watch::renamed(from, to, self.stat(to).is_some_and(|s| s.is_dir));
        }
        // Its owner (security::access) goes with it.
        crate::security::access::note_renamed(from, to);
        note_changed(from);
        note_changed(to);
        Ok(())
    }

    /// Create or overwrite a file at `path`. Routes to the mounted filesystem
    /// that owns the path prefix, then delegates to its `write_file` impl.
    pub fn write_file(&self, path: &str, data: &[u8]) -> Result<(), VfsError> {
        let there = watch::any() && self.stat(path).is_some();
        let result = match self.resolve(path) {
            Some((m, rel)) => m.writable().and_then(|_| path_sealed(&m, &rel)).and_then(|_| m.fs.write_file(&*m.device, &rel, data)),
            None => Err(VfsError::FileNotFound),
        };
        if result.is_ok() {
            note_changed(path);
            if there {
                watch::modified(path, watch::SIZE | watch::LAST_WRITE);
            } else {
                watch::named(watch::ADDED, path, false);
            }
        }
        result
    }

    /// Delete a file (or empty directory) at `path`. Routes to the mounted filesystem.
    pub fn delete_file(&self, path: &str) -> Result<(), VfsError> {
        let is_dir = watch::any() && self.stat(path).is_some_and(|s| s.is_dir);
        let result = match self.resolve(path) {
            Some((m, rel)) => m.writable().and_then(|_| path_sealed(&m, &rel)).and_then(|_| m.fs.delete_file(&*m.device, &rel)),
            None => Err(VfsError::FileNotFound),
        };
        // Its owner goes too (security::access): a file made again at this
        // path belongs to whoever makes it.
        if result.is_ok() {
            crate::security::access::note_deleted(path);
            watch::named(watch::REMOVED, path, is_dir);
            note_changed(path);
        }
        result
    }

    /// Create a directory at `path` (its parent must exist).
    pub fn create_dir(&self, path: &str) -> Result<(), VfsError> {
        let there = watch::any() && self.stat(path).is_some();
        let result = match self.resolve(path) {
            Some((m, rel)) => m.writable().and_then(|_| m.fs.create_dir(&*m.device, &rel)),
            None => Err(VfsError::FileNotFound),
        };
        if result.is_ok() {
            note_changed(path);
            if !there {
                watch::named(watch::ADDED, path, true);
            }
        }
        result
    }
}

pub static VFS: VfsManager = VfsManager::new();

/// Directories the kernel writes into (`/etc/users.vdb`, `/tmp/...`
/// checkpoints, `/net/...`, `/home/<user>`). Created on the root volume at
/// boot if missing; a read-only root just leaves them absent.
pub fn ensure_standard_dirs() {
    for dir in ["/etc", "/tmp", "/var", "/var/cache", crate::security::access::MESH_CACHE, "/net", "/home", crate::security::access::MESH_SHARED] {
        if let Err(e) = VFS.create_dir(dir) {
            crate::serial_println!("[VFS] could not create {}: {:?}", dir, e);
        }
    }
}
