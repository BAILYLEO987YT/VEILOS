// =============================================================================
// VEILOS: FAT12 / FAT16 / FAT32
// =============================================================================
//
// One driver for all three FAT variants, reading and writing: files and
// directories anywhere in the tree, VFAT long file names (read and written),
// create/overwrite, delete, mkdir.
//
// It replaced fat16.rs (read-only) and fat32.rs (writes to the root
// directory only, 8.3 names only). QEMU's default `fat:rw:` disk is FAT16, so
// until then nothing the OS saved (users, settings, editor files) reached
// the disk.
//
// Every operation that changes the volume is one transaction (`mutate`): its
// FAT, directory and FSInfo sectors are collected in a `Vol` and handed to the
// journal together (journal.rs; CRASH_SAFETY_DESIGN.md), so a power cut leaves
// the volume as it was before the operation or after it. Before the first
// write `prepare` replays the journal, checks the volume (fat_check.rs) if it
// wasn't closed cleanly, and makes the journal if there is none. Three kinds
// of volume are written directly, as before the journal: QEMU's `fat:rw:`
// folder disk (it interprets the writes, in the order they come), the RAM disk
// (nothing on it is kept) and one with no room for a journal.
//
// Sector I/O goes through the block layer, whose cache holds the FAT and
// directory sectors. A per-volume lock serialises operations, so a reader
// never sees the FAT or a directory half-updated.
//
// The free-cluster count is kept in memory (`free_bytes`), counted from the
// FAT when first asked for, and written to FAT32's FSInfo when the volume is
// closed (`settle`); while it is in use FSInfo says "unknown", which makes
// other systems recount.
//
// Not done yet: last-access dates.

use alloc::{boxed::Box, collections::BTreeMap, format, string::String, sync::{Arc, Weak}, vec, vec::Vec};
use core::sync::atomic::{AtomicU32, Ordering};
use spin::Mutex;

use crate::fs::journal::{self, FatArea, Journal, Sector, Unusable};
use crate::fs::vfs::{BlockDevice, DirEntry, FileState, FileSystem, FileType, Stat, VfsError};

const SECTOR: usize = 512;
const ENTRY: usize = 32;
const ENTRIES_PER_SECTOR: usize = SECTOR / ENTRY;
/// The most a folder may hold, by the FAT specification: 65536 entries.
pub(super) const DIR_BYTES: usize = 65536 * ENTRY;

const ATTR_HIDDEN: u8 = 0x02;
const ATTR_SYSTEM: u8 = 0x04;
const ATTR_VOLUME: u8 = 0x08;
const ATTR_DIR: u8 = 0x10;
const ATTR_ARCHIVE: u8 = 0x20;
const ATTR_LFN: u8 = 0x0F;

/// Byte 12 of a short entry: base / extension stored lowercase (no LFN needed).
const NT_LOWER_BASE: u8 = 0x08;
const NT_LOWER_EXT: u8 = 0x10;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum FatType {
    Fat12,
    Fat16,
    Fat32,
}

/// Where a directory's entries live.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Dir {
    /// FAT12/16 root: a fixed run of sectors before the data area.
    FixedRoot,
    /// A cluster chain starting here.
    Chain(u32),
}

/// One directory entry, with its long name if it has one.
#[derive(Clone, Debug)]
struct Item {
    name: String,
    short: [u8; 11],
    attr: u8,
    cluster: u32,
    size: u32,
    mtime: i64,
    /// First slot belonging to this entry (its first LFN slot, if any).
    first_slot: usize,
    /// Slot of the short entry.
    slot: usize,
}

impl Item {
    fn is_dir(&self) -> bool {
        self.attr & ATTR_DIR != 0
    }

    fn is_dot(&self) -> bool {
        self.short[0] == b'.'
    }
}

/// `FileState::link`: someone else resized or replaced the file, so its size
/// and clusters must be read again from its directory entry.
const CHANGED: u32 = 1;
/// The directory entry isn't this file's any more (deleted, renamed).
const GONE: u32 = 2;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Mode {
    /// Nothing was written yet: `prepare` comes before the first write.
    Unprepared,
    /// Changes go straight to their places: QEMU's folder disk, the RAM disk,
    /// and a volume with no room for a journal.
    Direct,
    /// Changes go through the journal.
    Journaled,
}

/// What `detect` found of the journal.
#[derive(Clone, PartialEq, Eq, Debug)]
enum Found {
    Good,
    Missing,
    Bad(String),
}

struct State {
    /// Where the next free-cluster search starts.
    next_free: u32,
    mode: Mode,
    found: Found,
    journal: Option<Journal>,
    /// The volume is marked in use on the disk, and its FSInfo unknown.
    in_use: bool,
    /// The check couldn't put everything right: check again next time.
    suspect: bool,
    /// Nothing changed since the last `tick`.
    quiet: bool,
    /// Open files: where their entries are, and how to tell them (`link`).
    open: Vec<(u64, usize, Weak<AtomicU32>)>,
}

pub struct FatFileSystem {
    pub fat_type: FatType,
    pub(super) sectors_per_cluster: u32,
    pub(super) reserved: u32,
    pub(super) fat_count: u32,
    pub(super) sectors_per_fat: u32,
    pub(super) root_dir_sectors: u32,
    pub(super) root_cluster: u32,
    first_data_sector: u32,
    /// Valid clusters are 2 ..= cluster_count + 1.
    pub(super) cluster_count: u32,
    fs_info_sector: u32,
    /// QEMU's fat:rw: folder disk. It stops QEMU with an assertion when it sees
    /// two entries for one file, as a rename does for a moment, so here a file
    /// moves by copying and a folder can't move.
    vvfat: bool,
    /// A per-volume lock: every change to the FAT or a directory is made
    /// holding it, and every look at them.
    state: Mutex<State>,
    /// Free clusters, counted from the FAT the first time it's asked for
    /// and kept by `Vol::merge` after that; `UNCOUNTED` until then.
    free: AtomicU32,
}

const UNCOUNTED: u32 = u32::MAX;

pub(super) fn le16(b: &[u8], o: usize) -> u16 {
    u16::from_le_bytes([b[o], b[o + 1]])
}

pub(super) fn le32(b: &[u8], o: usize) -> u32 {
    u32::from_le_bytes([b[o], b[o + 1], b[o + 2], b[o + 3]])
}

/// Recognise a FAT12/16/32 volume on `device`. The variant is decided by
/// cluster count, as the FAT specification requires.
pub fn detect(device: &dyn BlockDevice) -> Option<(Box<dyn FileSystem>, &'static str)> {
    let b = crate::fs::block::read_boot_sector(device)?;
    if le16(&b, 510) != 0xAA55 {
        return None;
    }
    let bytes_per_sector = le16(&b, 11) as u32;
    let spc = b[13] as u32;
    let reserved = le16(&b, 14) as u32;
    let fat_count = b[16] as u32;
    let root_entries = le16(&b, 17) as u32;
    let total16 = le16(&b, 19) as u32;
    let spf16 = le16(&b, 22) as u32;
    let total32 = le32(&b, 32);
    let spf32 = le32(&b, 36);

    if spc == 0 || !spc.is_power_of_two() || reserved == 0 || fat_count == 0 {
        return None;
    }
    if bytes_per_sector != SECTOR as u32 {
        crate::serial_println!("[FAT] {}-byte sectors not supported", bytes_per_sector);
        return None;
    }
    let sectors_per_fat = if spf16 != 0 { spf16 } else { spf32 };
    let total = if total16 != 0 { total16 } else { total32 };
    let root_dir_sectors = (root_entries * ENTRY as u32).div_ceil(SECTOR as u32);
    // All of these are what the disk says, and any disk plugged in gets here:
    // worked out in 64 bits, and refused where they contradict each other.
    let first_data_sector = reserved as u64 + fat_count as u64 * sectors_per_fat as u64 + root_dir_sectors as u64;
    if sectors_per_fat == 0 || total as u64 <= first_data_sector {
        return None;
    }
    // Below `total` now, so 32 bits hold it and every sector of the volume.
    let first_data_sector = first_data_sector as u32;
    let cluster_count = (total - first_data_sector) / spc;

    let fat_type = if cluster_count < 4085 {
        FatType::Fat12
    } else if cluster_count < 65525 {
        FatType::Fat16
    } else {
        FatType::Fat32
    };
    if (fat_type == FatType::Fat32) != (root_entries == 0) {
        return None; // inconsistent BPB
    }
    // Each FAT must have an entry for every cluster: past its end are the
    // next FAT and the files. (And FAT32 numbers clusters with 28 bits.)
    let entries = cluster_count as u64 + 2;
    let fat_bytes = match fat_type {
        FatType::Fat12 => (entries * 3).div_ceil(2),
        FatType::Fat16 => entries * 2,
        FatType::Fat32 => entries * 4,
    };
    if fat_bytes > sectors_per_fat as u64 * SECTOR as u64 || entries > 0x0FFF_FFF7 {
        crate::serial_println!("[FAT] {} clusters don't fit a FAT of {} sectors: not mounted", cluster_count, sectors_per_fat);
        return None;
    }
    let (root_cluster, fs_info_sector) = if fat_type == FatType::Fat32 {
        // FSInfo is one of the reserved sectors after the first, or there is none.
        let info = le16(&b, 48) as u32;
        (le32(&b, 44), if info < reserved { info } else { 0 })
    } else {
        (0, 0)
    };

    let name = match fat_type {
        FatType::Fat12 => "FAT12",
        FatType::Fat16 => "FAT16",
        FatType::Fat32 => "FAT32",
    };
    crate::serial_println!(
        "[FAT] {}: {} clusters of {} bytes, {} FAT(s) of {} sectors",
        name, cluster_count, spc * SECTOR as u32, fat_count, sectors_per_fat
    );
    let fs = FatFileSystem {
        fat_type,
        sectors_per_cluster: spc,
        reserved,
        fat_count,
        sectors_per_fat,
        root_dir_sectors,
        root_cluster,
        first_data_sector,
        cluster_count,
        fs_info_sector,
        vvfat: b[43..54] == *b"QEMU VVFAT " || b[71..82] == *b"QEMU VVFAT ",
        state: Mutex::new(State {
            next_free: 2,
            mode: Mode::Unprepared,
            found: Found::Missing,
            journal: None,
            in_use: false,
            suspect: false,
            quiet: true,
            open: Vec::new(),
        }),
        free: AtomicU32::new(UNCOUNTED),
    };
    if !fs.vvfat && !device.volatile() {
        fs.load_journal(device, &mut fs.state.lock());
    }
    Some((Box::new(fs), name))
}

impl FatFileSystem {
    pub(super) fn cluster_bytes(&self) -> usize {
        self.sectors_per_cluster as usize * SECTOR
    }

    pub(super) fn cluster_lba(&self, cluster: u32) -> u64 {
        (self.first_data_sector + (cluster - 2) * self.sectors_per_cluster) as u64
    }

    pub(super) fn valid_cluster(&self, c: u32) -> bool {
        c >= 2 && c < self.cluster_count + 2
    }

    fn root_dir(&self) -> Dir {
        if self.fat_type == FatType::Fat32 { Dir::Chain(self.root_cluster) } else { Dir::FixedRoot }
    }

    /// The directory a `..` (or any directory entry) cluster number names.
    fn dir_at(&self, cluster: u32) -> Dir {
        if cluster == 0 { self.root_dir() } else { Dir::Chain(cluster) }
    }

    /// The cluster number a `..` naming `dir` holds: 0 for the root.
    fn dotdot(&self, dir: Dir) -> u32 {
        match dir {
            Dir::Chain(p) if p != self.root_cluster || self.fat_type != FatType::Fat32 => p,
            _ => 0,
        }
    }

    pub(super) fn eoc(&self) -> u32 {
        match self.fat_type {
            FatType::Fat12 => 0xFFF,
            FatType::Fat16 => 0xFFFF,
            FatType::Fat32 => 0x0FFF_FFFF,
        }
    }

    /// True for end-of-chain and bad-cluster markers.
    pub(super) fn is_end(&self, v: u32) -> bool {
        v >= self.eoc() - 8
    }

    /// The bit of the FAT's second entry that is 1 while the volume is closed
    /// cleanly (0 on FAT12, which has none).
    pub(super) fn clean_bit(&self) -> u32 {
        match self.fat_type {
            FatType::Fat12 => 0,
            FatType::Fat16 => 0x8000,
            FatType::Fat32 => 0x0800_0000,
        }
    }

    /// Byte offset of `cluster`'s entry within a FAT.
    fn fat_offset(&self, cluster: u32) -> u32 {
        match self.fat_type {
            FatType::Fat12 => cluster + cluster / 2,
            FatType::Fat16 => cluster * 2,
            FatType::Fat32 => cluster * 4,
        }
    }

    fn fat_area(&self) -> FatArea {
        FatArea { start: self.reserved as u64, sectors: self.sectors_per_fat as u64, copies: self.fat_count as u64 }
    }

    /// The first FAT sector holding `cluster`'s entry.
    fn fat_sector(&self, cluster: u32) -> u64 {
        (self.reserved + self.fat_offset(cluster) / SECTOR as u32) as u64
    }

    fn view<'a>(&'a self, dev: &'a dyn BlockDevice, st: &'a mut State) -> Vol<'a> {
        let orphans = st.journal.as_ref().map_or(Vec::new(), |j| j.orphans.clone());
        Vol { fs: self, dev, st, staged: BTreeMap::new(), freed: Vec::new(), free_delta: 0, before: orphans.clone(), orphans, unowned: Vec::new() }
    }

    /// Run one operation that changes the volume. All its metadata changes
    /// take effect together when `f` returns Ok; on an error none does
    /// (except in `Direct` mode, where they are on the disk already).
    /// `lazy`: it need not be in the log when this returns, even in Security
    /// Mode (a file growing under a program's writes: `sync` follows).
    fn mutate<T>(&self, dev: &dyn BlockDevice, lazy: bool, f: impl FnOnce(&mut Vol) -> Result<T, VfsError>) -> Result<T, VfsError> {
        let mut st = self.state.lock();
        self.begin(dev, &mut st)?;
        let mut v = self.view(dev, &mut st);
        let done = f(&mut v).and_then(|t| v.merge().map(|_| t));
        match done {
            Ok(t) => {
                if let Some(j) = st.journal.as_mut().filter(|_| !lazy && !crate::fs::block::write_back_here()) {
                    j.commit(dev)?;
                }
                Ok(t)
            }
            Err(e) => {
                v.abandon();
                Err(e)
            }
        }
    }

    /// Before a change: the volume prepared, marked in use, and the disk
    /// taking writes.
    fn begin(&self, dev: &dyn BlockDevice, st: &mut State) -> Result<(), VfsError> {
        if st.mode == Mode::Unprepared {
            self.prepare_locked(dev, st)?;
        }
        st.quiet = false;
        if let Some(j) = &mut st.journal {
            j.check(dev)?;
        }
        if !st.in_use {
            self.mark_in_use(dev, st)?;
        }
        Ok(())
    }

    // -----| in use, closed |-----

    /// Whether the volume calls itself cleanly closed (FAT16/32).
    fn marked_clean(&self, dev: &dyn BlockDevice, st: &mut State) -> Result<bool, VfsError> {
        let bit = self.clean_bit();
        Ok(bit == 0 || self.view(dev, st).fat_get(1)? & bit != 0)
    }

    /// Mark the volume in use before the first change, so any system that
    /// finds it so after a cut knows to check it, and its FSInfo free count
    /// unknown, so none trusts a stale number.
    fn mark_in_use(&self, dev: &dyn BlockDevice, st: &mut State) -> Result<(), VfsError> {
        if let Some(j) = &mut st.journal {
            j.clean = false;
            j.write_header(dev)?;
        }
        let ours = !self.vvfat && !dev.volatile();
        self.marks(dev, st, ours.then_some(false), None)?;
        st.in_use = true;
        Ok(())
    }

    /// Write the clean bit (if given) and FSInfo's free count and next free
    /// cluster (None: unknown), to their own places.
    fn marks(&self, dev: &dyn BlockDevice, st: &mut State, clean: Option<bool>, free: Option<(u32, u32)>) -> Result<(), VfsError> {
        let mut v = self.view(dev, st);
        let bit = self.clean_bit();
        if let Some(clean) = clean.filter(|_| bit != 0) {
            let old = v.fat_get(1)?;
            let new = if clean { old | bit } else { old & !bit };
            if new != old {
                v.fat_set_raw(1, new)?;
            }
        }
        if self.fat_type == FatType::Fat32 && self.fs_info_sector != 0 {
            let lba = self.fs_info_sector as u64;
            let mut s = v.read_sector(lba)?;
            let (n, next) = free.unwrap_or((u32::MAX, u32::MAX));
            if le32(&s, 0) == 0x4161_5252 && le32(&s, 484) == 0x6141_7272 && (le32(&s, 488), le32(&s, 492)) != (n, next) {
                s[488..492].copy_from_slice(&n.to_le_bytes());
                s[492..496].copy_from_slice(&next.to_le_bytes());
                v.write_sector(lba, &s)?;
            }
        }
        v.merge()?;
        if let Some(j) = &mut st.journal {
            j.checkpoint(dev)?;
        }
        Ok(())
    }

    fn free_count(&self, dev: &dyn BlockDevice, st: &mut State) -> Result<u32, VfsError> {
        let mut n = self.free.load(Ordering::Relaxed);
        if n == UNCOUNTED {
            n = self.view(dev, st).count_free()?;
            self.free.store(n, Ordering::Relaxed);
        }
        Ok(n)
    }

    // -----| the journal, and the check at start |-----

    /// Find the journal and read its log: from here on every read sees the
    /// volume as it will be after recovery, also where it is only read.
    fn load_journal(&self, dev: &dyn BlockDevice, st: &mut State) {
        st.journal = None;
        st.found = Found::Missing;
        let map = match self.view(dev, st).journal_file() {
            Ok(None) => return,
            Ok(Some(m)) => m,
            Err(e) => {
                st.found = Found::Bad(format!("its file can't be read: {:?}", e));
                return;
            }
        };
        if map.len() < journal::MIN_SECTORS || map.len() > journal::MAX_SECTORS + self.sectors_per_cluster as usize {
            st.found = Found::Bad(format!("its file has {} sectors", map.len()));
            return;
        }
        match Journal::open(dev, map, self.fat_area()) {
            Ok(j) => {
                st.found = Found::Good;
                st.journal = Some(j);
            }
            Err(Unusable::NoHeader) => st.found = Found::Bad(String::from("it has no valid header")),
            Err(Unusable::Read) => st.found = Found::Bad(String::from("the disk couldn't read it")),
            Err(Unusable::Foreign(lba)) => {
                st.found = Found::Bad(format!("sector {} was changed by another system since", lba));
            }
        }
    }

    /// Before the first write: replay the log, check the volume if it wasn't
    /// closed cleanly, and make its journal if it has none. Returns what was
    /// repaired, for the user.
    fn prepare_locked(&self, dev: &dyn BlockDevice, st: &mut State) -> Result<Option<String>, VfsError> {
        if self.vvfat || dev.volatile() {
            st.mode = Mode::Direct;
            return Ok(None);
        }
        let mut why = match &st.found {
            Found::Good => None,
            Found::Missing => Some(String::from("it has no journal yet")),
            Found::Bad(what) => Some(format!("its journal can't be used ({})", what)),
        };
        if let Some(j) = &mut st.journal {
            let (n, clean) = (j.pending(), j.clean);
            j.checkpoint(dev)?;
            if n > 0 {
                crate::serial_println!("[FAT] journal: {} sector(s) of interrupted changes written to their places", n);
            }
            if !clean {
                why = Some(String::from("it wasn't closed cleanly"));
            }
            st.mode = Mode::Journaled;
            // Chains a large operation had not attached yet, or not freed.
            let orphans = j.orphans.clone();
            for c in orphans {
                crate::serial_println!("[FAT] freeing what an interrupted operation left at cluster {}", c);
                let mut v = self.view(dev, st);
                v.orphans.retain(|&o| o != c);
                v.release(c)?;
                v.merge()?;
            }
            if let Some(j) = &mut st.journal {
                j.checkpoint(dev)?;
            }
        }
        if why.is_none() && !self.marked_clean(dev, st)? {
            why = Some(String::from("another system marked it as not closed cleanly"));
        }

        let mut told = None;
        if let Some(why) = why {
            crate::serial_println!("[FAT] checking the volume: {}", why);
            let t = crate::arch::time::now_ms();
            let r = crate::fs::fat_check::run(self, dev).unwrap_or_else(|e| {
                crate::serial_println!("[FAT] the check stopped: {:?}", e);
                crate::fs::fat_check::Report::default()
            });
            crate::serial_println!("[FAT] checked {} files in {} folders: {} problem(s), {} ms", r.files, r.dirs, r.problems, crate::arch::time::now_ms() - t);
            st.suspect = !r.complete;
            self.free.store(if r.complete { r.free } else { UNCOUNTED }, Ordering::Relaxed);
            if r.problems > 0 {
                told = Some(format!(
                    "The VEILOS disk had {} problem(s), probably from a power cut, and they were repaired. {}",
                    r.problems, r.first
                ));
                // The repair may have touched the journal's own file.
                self.load_journal(dev, st);
            }
        }

        if st.journal.is_none() {
            st.mode = Mode::Direct;
            match self.make_journal(dev, st) {
                Ok(j) => {
                    crate::serial_println!("[FAT] journal made: {}", j.describe());
                    st.journal = Some(j);
                }
                Err(e) => crate::serial_println!(
                    "[FAT] no journal ({:?}): a power cut can leave damage, which the check at the next start repairs", e
                ),
            }
        }
        if st.journal.is_some() {
            st.mode = Mode::Journaled;
            st.found = Found::Good;
        }
        Ok(told)
    }

    /// Make the journal's file: its contents first, then its clusters, then
    /// its name, each on the medium before the next, so a cut leaves at most
    /// clusters nobody uses, which the next check frees.
    fn make_journal(&self, dev: &dyn BlockDevice, st: &mut State) -> Result<Journal, VfsError> {
        let per = self.sectors_per_cluster as usize;
        let total = self.cluster_count as usize * per;
        let clusters = (total / 256).clamp(journal::MIN_SECTORS, journal::MAX_SECTORS).div_ceil(per);
        // One that can't be used but has its place already: start it anew.
        let old = self.view(dev, st).journal_file().ok().flatten();
        if let Some(map) = old {
            if (journal::MIN_SECTORS..=journal::MAX_SECTORS + per).contains(&map.len()) {
                return Journal::create(dev, map, self.fat_area());
            }
            let mut v = self.view(dev, st);
            let root = self.root_dir();
            if let Some(item) = v.lookup(root, journal::NAME)? {
                v.remove_entry(root, &item)?;
                v.release(item.cluster)?;
            }
        }
        // Something else has its name (a folder, say): it would get another
        // short name, and not be found by it at the next start.
        if self.view(dev, st).read_dir(self.root_dir())?.iter().any(|it| it.short == journal::SHORT) {
            crate::serial_println!("[FAT] {} is there, but isn't a file: no place for the journal", journal::NAME);
            return Err(VfsError::GenericError);
        }
        if (self.free_count(dev, st)? as usize) < clusters * 4 {
            return Err(VfsError::NoSpace);
        }
        let mut v = self.view(dev, st);
        let chain = match v.find_run(clusters)? {
            Some(first) => (first..first + clusters as u32).collect(),
            None => v.find_free(clusters)?,
        };
        let map: Vec<u64> = chain.iter().flat_map(|&c| (0..per as u64).map(move |i| self.cluster_lba(c) + i)).collect();
        let size = (map.len() * SECTOR) as u32;
        let j = Journal::create(dev, map, self.fat_area())?;
        v.link(&chain)?;
        let synced = |ok: bool| if ok { Ok(()) } else { Err(VfsError::WriteError) };
        synced(dev.sync())?;
        if let Err(e) = v.create_entry(self.root_dir(), journal::NAME, ATTR_ARCHIVE | ATTR_HIDDEN | ATTR_SYSTEM, chain[0], size) {
            v.release(chain[0])?;
            return Err(e);
        }
        synced(dev.sync())?;
        Ok(j)
    }
}

// -----| the volume, as one operation sees it |-----

/// The volume with an operation's own changes over it. Reads look at what
/// the operation changed, then at the journal, then at the disk.
struct Vol<'a> {
    fs: &'a FatFileSystem,
    dev: &'a dyn BlockDevice,
    st: &'a mut State,
    /// Metadata sectors changed (Journaled), by volume sector; for the FAT
    /// always the first copy's.
    staged: BTreeMap<u64, Sector>,
    freed: Vec<u32>,
    free_delta: i64,
    /// Chains in no file while a large operation is under way: what the
    /// journal will say with the next `merge`.
    orphans: Vec<u32>,
    /// `orphans` as the operation found it.
    before: Vec<u32>,
    /// Chains this operation allocated and nothing refers to yet.
    unowned: Vec<u32>,
}

impl Vol<'_> {
    fn journaled(&self) -> bool {
        self.st.mode == Mode::Journaled && self.st.journal.is_some()
    }

    /// Hand what was changed so far to the journal, as one.
    fn merge(&mut self) -> Result<(), VfsError> {
        if let Some(j) = self.st.journal.as_mut().filter(|_| self.st.mode == Mode::Journaled) {
            j.add(self.dev, core::mem::take(&mut self.staged), &self.freed)?;
            j.set_orphans(self.orphans.clone());
        }
        self.freed.clear();
        let delta = core::mem::take(&mut self.free_delta);
        self.count(delta);
        Ok(())
    }

    fn count(&self, delta: i64) {
        let n = self.fs.free.load(Ordering::Relaxed);
        if n != UNCOUNTED {
            self.fs.free.store((n as i64 + delta).clamp(0, self.fs.cluster_count as i64) as u32, Ordering::Relaxed);
        }
    }

    /// The operation failed: forget its changes and free what it allocated.
    fn abandon(mut self) {
        self.staged.clear();
        self.freed.clear();
        self.free_delta = 0;
        // What is more than staged: on the disk (Direct), or in the journal's
        // hands already (parts of a large allocation or deletion).
        let left = if self.journaled() {
            self.orphans = self.st.journal.as_ref().map_or(Vec::new(), |j| j.orphans.clone());
            self.orphans.iter().copied().filter(|c| !self.before.contains(c)).collect()
        } else {
            core::mem::take(&mut self.unowned)
        };
        for c in left {
            self.orphans.retain(|&o| o != c);
            if let Err(e) = self.release(c).and_then(|_| self.merge()) {
                crate::serial_println!("[FAT] cluster chain {} not freed after a failure: {:?}", c, e);
            }
        }
    }

    /// Something refers to the chain at `first` now.
    fn adopt(&mut self, first: u32) {
        self.unowned.retain(|&c| c != first);
        self.orphans.retain(|&c| c != first);
    }

    /// How many sectors an operation stages before it hands them over in
    /// parts (large allocations and deletions). A quarter of a record, as
    /// one step can add as much again and the rest needs room too.
    fn part(&self) -> usize {
        match &self.st.journal {
            Some(j) if self.journaled() => j.record_limit() / 4,
            _ => usize::MAX,
        }
    }

    // -----| sectors |-----

    fn read_sector(&self, lba: u64) -> Result<[u8; SECTOR], VfsError> {
        if let Some(s) = self.staged.get(&lba) {
            return Ok(**s);
        }
        if let Some(s) = self.st.journal.as_ref().and_then(|j| j.get(lba)) {
            return Ok(*s);
        }
        let mut buf = [0u8; SECTOR];
        if self.dev.read_sectors(lba, 1, buf.as_mut_ptr() as u64) { Ok(buf) } else { Err(VfsError::ReadError) }
    }

    /// Metadata sectors from `lba` on, with one command. Not simply a read of
    /// the disk: the journal may hold newer ones.
    fn read_run(&self, lba: u64, buf: &mut [u8]) -> Result<(), VfsError> {
        if !self.dev.read_sectors(lba, (buf.len() / SECTOR) as u32, buf.as_mut_ptr() as u64) {
            return Err(VfsError::ReadError);
        }
        for (k, to) in buf.chunks_exact_mut(SECTOR).enumerate() {
            let l = lba + k as u64;
            let newer = self.staged.get(&l).map(|s| &**s).or_else(|| self.st.journal.as_ref().and_then(|j| j.get(l)));
            if let Some(s) = newer {
                to.copy_from_slice(s);
            }
        }
        Ok(())
    }

    /// Change a metadata sector (for the FAT, the first copy's; the others follow).
    fn write_sector(&mut self, lba: u64, buf: &[u8; SECTOR]) -> Result<(), VfsError> {
        if self.journaled() {
            self.staged.insert(lba, Box::new(*buf));
            return Ok(());
        }
        for place in self.fs.fat_area().places(lba) {
            if !self.dev.write_sectors(place, 1, buf.as_ptr() as u64) {
                return Err(VfsError::WriteError);
            }
        }
        Ok(())
    }

    /// Write `data` (whole sectors) into a file's clusters, or into a new
    /// directory's before anything refers to it. `fresh`: clusters just
    /// allocated, whose data must be on the medium before the metadata is.
    fn write_data(&mut self, lba: u64, data: &[u8], fresh: bool) -> Result<(), VfsError> {
        let count = data.len() / SECTOR;
        if let Some(j) = self.st.journal.as_mut().filter(|_| self.st.mode == Mode::Journaled) {
            // The cluster was a directory's, and the log still has it.
            if j.covers(lba, count as u64) {
                j.checkpoint(self.dev)?;
            }
            if fresh {
                j.note_data();
            }
        }
        if self.dev.write_sectors(lba, count as u32, data.as_ptr() as u64) { Ok(()) } else { Err(VfsError::WriteError) }
    }

    // -----| the FAT |-----

    fn fat_get(&self, cluster: u32) -> Result<u32, VfsError> {
        let lba = self.fs.fat_sector(cluster);
        let i = (self.fs.fat_offset(cluster) % SECTOR as u32) as usize;
        let s = self.read_sector(lba)?;
        Ok(match self.fs.fat_type {
            FatType::Fat12 => {
                // A 12-bit entry can straddle two sectors.
                let hi = if i == SECTOR - 1 { self.read_sector(lba + 1)?[0] } else { s[i + 1] };
                let v = u16::from_le_bytes([s[i], hi]) as u32;
                if cluster & 1 == 1 { v >> 4 } else { v & 0xFFF }
            }
            FatType::Fat16 => le16(&s, i) as u32,
            FatType::Fat32 => le32(&s, i) & 0x0FFF_FFFF,
        })
    }

    fn fat_set(&mut self, cluster: u32, value: u32) -> Result<(), VfsError> {
        let was = self.fat_set_raw(cluster, value)?;
        self.note_free_change(was, value);
        Ok(())
    }

    /// Set `cluster`'s entry; returns what it was.
    fn fat_set_raw(&mut self, cluster: u32, value: u32) -> Result<u32, VfsError> {
        let lba = self.fs.fat_sector(cluster);
        let i = (self.fs.fat_offset(cluster) % SECTOR as u32) as usize;
        let mut s = self.read_sector(lba)?;
        let was = match self.fs.fat_type {
            FatType::Fat12 => {
                let straddles = i == SECTOR - 1;
                let mut next = if straddles { self.read_sector(lba + 1)? } else { [0u8; SECTOR] };
                let hi_byte = if straddles { next[0] } else { s[i + 1] };
                let old = u16::from_le_bytes([s[i], hi_byte]);
                let v = (value & 0xFFF) as u16;
                let new = if cluster & 1 == 1 { (old & 0x000F) | (v << 4) } else { (old & 0xF000) | v };
                let [lo, hi] = new.to_le_bytes();
                s[i] = lo;
                if straddles {
                    next[0] = hi;
                    self.write_sector(lba + 1, &next)?;
                } else {
                    s[i + 1] = hi;
                }
                (if cluster & 1 == 1 { old >> 4 } else { old & 0xFFF }) as u32
            }
            _ => self.fs.fat_put(&mut s, i, value),
        };
        self.write_sector(lba, &s)?;
        Ok(was)
    }

    /// An entry went from `was` to `value`: keep the free count.
    fn note_free_change(&mut self, was: u32, value: u32) {
        let delta = match (was == 0, value & self.fs.eoc() == 0) {
            (true, false) => -1,
            (false, true) => 1,
            _ => return,
        };
        if self.journaled() { self.free_delta += delta } else { self.count(delta) }
    }

    /// Set many entries (cluster, value), reading and writing each FAT sector
    /// once rather than once per entry.
    fn fat_set_many(&mut self, entries: &[(u32, u32)]) -> Result<(), VfsError> {
        if self.fs.fat_type == FatType::Fat12 {
            // Its entries straddle sectors, and its volumes are small.
            for &(c, v) in entries {
                self.fat_set(c, v)?;
            }
            return Ok(());
        }
        let mut sorted = entries.to_vec();
        // Stable: an entry set twice ends as the later value says.
        sorted.sort_by_key(|&(c, _)| c);
        let mut i = 0;
        while i < sorted.len() {
            let lba = self.fs.fat_sector(sorted[i].0);
            let mut s = self.read_sector(lba)?;
            while i < sorted.len() && self.fs.fat_sector(sorted[i].0) == lba {
                let (c, v) = sorted[i];
                let was = self.fs.fat_put(&mut s, (self.fs.fat_offset(c) % SECTOR as u32) as usize, v);
                self.note_free_change(was, v);
                i += 1;
            }
            self.write_sector(lba, &s)?;
        }
        Ok(())
    }

    /// Call `f(cluster, entry)` for `clusters` in order until it says stop,
    /// reading each FAT sector once.
    fn scan(&self, clusters: impl Iterator<Item = u32>, mut f: impl FnMut(u32, u32) -> bool) -> Result<(), VfsError> {
        let mut at = u64::MAX;
        let mut s = [0u8; SECTOR];
        for c in clusters {
            let v = if self.fs.fat_type == FatType::Fat12 {
                self.fat_get(c)?
            } else {
                let lba = self.fs.fat_sector(c);
                if lba != at {
                    s = self.read_sector(lba)?;
                    at = lba;
                }
                let i = (self.fs.fat_offset(c) % SECTOR as u32) as usize;
                if self.fs.fat_type == FatType::Fat16 { le16(&s, i) as u32 } else { le32(&s, i) & 0x0FFF_FFFF }
            };
            if !f(c, v) {
                break;
            }
        }
        Ok(())
    }

    /// Count the free clusters by reading the first FAT.
    fn count_free(&self) -> Result<u32, VfsError> {
        let mut free = 0u32;
        if self.fs.fat_type == FatType::Fat12 {
            self.scan(2..self.fs.cluster_count + 2, |_, v| {
                free += (v == 0) as u32;
                true
            })?;
            return Ok(free);
        }
        let width = if self.fs.fat_type == FatType::Fat16 { 2 } else { 4 };
        let end = ((self.fs.cluster_count as usize + 2) * width).min(self.fs.sectors_per_fat as usize * SECTOR);
        const RUN: usize = 64;
        let mut buf = vec![0u8; RUN * SECTOR];
        let mut off = 0;
        while off < end {
            let sectors = (end - off).div_ceil(SECTOR).min(RUN);
            let lba = self.fs.reserved as u64 + (off / SECTOR) as u64;
            self.read_run(lba, &mut buf[..sectors * SECTOR])?;
            let n = (sectors * SECTOR).min(end - off);
            for i in (0..n).step_by(width) {
                if (off + i) / width < 2 {
                    continue;
                }
                let v = if width == 2 { le16(&buf, i) as u32 } else { le32(&buf, i) & 0x0FFF_FFFF };
                free += (v == 0) as u32;
            }
            off += sectors * SECTOR;
        }
        Ok(free)
    }

    /// The clusters of the chain starting at `start` (empty for 0). No file
    /// is longer than 4 GiB: a chain that is runs in a circle.
    fn chain(&self, start: u32) -> Result<Vec<u32>, VfsError> {
        self.chain_within(start, u32::MAX as usize / self.fs.cluster_bytes() + 1)
    }

    /// The chain at `start` if it has at most `most` clusters.
    fn chain_within(&self, start: u32, most: usize) -> Result<Vec<u32>, VfsError> {
        // A long chain mostly runs on through the FAT: once it has gone from
        // one sector to the next, those that follow are read along, one
        // command for what would take a hundred. (More at a time than the
        // disk's cache takes: it would push out all the cache is for.)
        const AHEAD: u32 = 128;
        let fs = self.fs;
        let width = match fs.fat_type {
            FatType::Fat12 => 0,
            FatType::Fat16 => 2,
            FatType::Fat32 => 4,
        };
        let mut out = Vec::new();
        // FAT sectors read, and the first one's number within the FAT.
        let (mut held, mut from) = (Vec::new(), 0u32);
        let mut last = u32::MAX - 1;
        let mut c = start;
        while fs.valid_cluster(c) {
            if out.len() >= most.min(fs.cluster_count as usize) || out.try_reserve(1).is_err() {
                crate::serial_println!("[FAT] the cluster chain at {} runs in a circle, or is too long", start);
                return Err(VfsError::ReadError);
            }
            out.push(c);
            let next = if width == 0 {
                self.fat_get(c)?
            } else {
                let sector = fs.fat_offset(c) / SECTOR as u32;
                if sector < from || sector >= from + (held.len() / SECTOR) as u32 {
                    let long = out.len() * width > SECTOR && sector == last + 1;
                    let n = if long { AHEAD.min(fs.sectors_per_fat.saturating_sub(sector)).max(1) } else { 1 };
                    held.resize(n as usize * SECTOR, 0u8);
                    self.read_run((fs.reserved + sector) as u64, &mut held)?;
                    from = sector;
                }
                last = sector;
                let mut i = fs.fat_offset(c) as usize - from as usize * SECTOR;
                if width == 4 {
                    // Clusters that follow each other, as most do, all at
                    // once: a large file has tens of thousands, and the
                    // volume is locked meanwhile.
                    let room = (most.min(fs.cluster_count as usize) - out.len()).min((fs.cluster_count + 1 - c) as usize);
                    let run = held[i..].chunks_exact(4).zip(c + 1..).take(room).take_while(|(e, next)| le32(e, 0) & 0x0FFF_FFFF == *next).count();
                    // The last one's own entry may be in the next sectors.
                    let run = run.min((held.len() - i) / 4 - 1);
                    if run > 0 && out.try_reserve(run).is_ok() {
                        out.extend(c + 1..=c + run as u32);
                        i += run * 4;
                        last = from + (i / SECTOR) as u32;
                    }
                }
                if width == 2 { le16(&held, i) as u32 } else { le32(&held, i) & 0x0FFF_FFFF }
            };
            if fs.is_end(next) {
                break;
            }
            c = next;
        }
        Ok(out)
    }

    /// `n` free clusters, from where the last search ended. Those freed by
    /// an operation a cut could still undo are left alone, unless there is
    /// nothing else: then that operation is made durable first.
    fn find_free(&mut self, n: usize) -> Result<Vec<u32>, VfsError> {
        let total = self.fs.cluster_count;
        for _ in 0..2 {
            let start = self.st.next_free.clamp(2, total + 1);
            let mut found: Vec<u32> = Vec::with_capacity(n);
            let journal = self.st.journal.as_ref();
            self.scan((start..total + 2).chain(2..start), |c, v| {
                if v == 0 && !journal.is_some_and(|j| j.is_held(c)) {
                    found.push(c);
                }
                found.len() < n
            })?;
            if found.len() == n {
                self.st.next_free = found[n - 1] + 1;
                return Ok(found);
            }
            match self.st.journal.as_mut().filter(|j| j.holds_any()) {
                Some(j) => j.make_durable(self.dev)?,
                None => {
                    // The whole FAT was read: what was found is all that's free.
                    crate::serial_println!("[FAT] volume full ({} clusters free, {} wanted)", found.len(), n);
                    return Err(VfsError::NoSpace);
                }
            }
        }
        Err(VfsError::NoSpace)
    }

    /// The first of `n` free clusters in a row.
    fn find_run(&self, n: usize) -> Result<Option<u32>, VfsError> {
        let (mut first, mut len) = (0, 0);
        self.scan(2..self.fs.cluster_count + 2, |c, v| {
            if v != 0 {
                len = 0;
            } else {
                if len == 0 {
                    first = c;
                }
                len += 1;
            }
            len < n
        })?;
        Ok((len == n).then_some(first))
    }

    /// Chain `clusters` in this order.
    fn link(&mut self, clusters: &[u32]) -> Result<(), VfsError> {
        let links: Vec<(u32, u32)> = clusters
            .iter()
            .enumerate()
            .map(|(i, &c)| (c, clusters.get(i + 1).copied().unwrap_or(self.fs.eoc())))
            .collect();
        self.fat_set_many(&links)
    }

    /// Allocate a linked chain of `n` clusters; `adopt` it once something
    /// refers to it. One too long for a record is handed over in parts, and
    /// is an orphan the journal knows of until it is adopted.
    fn alloc_chain(&mut self, n: usize) -> Result<Vec<u32>, VfsError> {
        if n == 0 {
            return Ok(Vec::new());
        }
        let free = self.fs.free.load(Ordering::Relaxed);
        if free != UNCOUNTED && (free as i64 + self.free_delta) < n as i64 {
            return Err(VfsError::NoSpace);
        }
        let chain = self.find_free(n)?;
        self.unowned.push(chain[0]);
        let step = self.part();
        let mut done = 0;
        while done < n {
            let next = done.saturating_add(step).min(n);
            // From the last one linked on, to join the parts.
            self.link(&chain[done.saturating_sub(1)..next])?;
            done = next;
            if done < n && self.staged.len() >= step {
                if !self.orphans.contains(&chain[0]) {
                    self.orphans.push(chain[0]);
                }
                self.merge()?;
            }
        }
        Ok(chain)
    }

    /// Free the chain at `start`, which nothing refers to any more as this
    /// operation leaves things. One too long for a record goes in parts,
    /// the rest being an orphan the journal knows of.
    fn release(&mut self, start: u32) -> Result<(), VfsError> {
        let step = self.part();
        let mut c = start;
        let mut handed = false;
        loop {
            let mut entries = Vec::new();
            let r = (|| {
                while self.fs.valid_cluster(c) && entries.len() < step.min(1 << 16) {
                    let next = self.fat_get(c)?;
                    if next == 0 {
                        c = 0; // free already: a damaged chain
                        break;
                    }
                    entries.push((c, 0));
                    c = next;
                }
                self.fat_set_many(&entries)
            })();
            if let Err(e) = r {
                if !handed {
                    return Err(e);
                }
                // The operation itself is done; the rest of the chain stays
                // an orphan, freed at the next start.
                crate::serial_println!("[FAT] cluster chain from {} not freed yet: {:?}", c, e);
                self.staged.clear();
                self.free_delta = 0;
                return Ok(());
            }
            if self.journaled() {
                self.freed.extend(entries.iter().map(|&(c, _)| c));
            }
            self.orphans.retain(|&o| o != start && !entries.iter().any(|&(f, _)| f == o));
            if !self.fs.valid_cluster(c) {
                return Ok(());
            }
            if self.staged.len() >= step {
                self.orphans.push(c);
                self.merge()?;
                handed = true;
            }
        }
    }

    fn zero_cluster(&mut self, cluster: u32) -> Result<(), VfsError> {
        let zeros = vec![0u8; self.fs.cluster_bytes()];
        self.write_data(self.fs.cluster_lba(cluster), &zeros, true)
    }

    // -----| directories |-----

    /// LBAs of every sector holding `dir`'s entries, in order.
    fn dir_sectors(&self, dir: Dir) -> Result<Vec<u64>, VfsError> {
        let fs = self.fs;
        Ok(match dir {
            Dir::FixedRoot => {
                let start = (fs.reserved + fs.fat_count * fs.sectors_per_fat) as u64;
                (start..start + fs.root_dir_sectors as u64).collect()
            }
            Dir::Chain(c) => self
                .chain_within(c, DIR_BYTES.div_ceil(fs.cluster_bytes()))?
                .into_iter()
                .flat_map(|c| {
                    let lba = fs.cluster_lba(c);
                    lba..lba + fs.sectors_per_cluster as u64
                })
                .collect(),
        })
    }

    /// All raw 32-byte slots of `dir`, plus the sector each block of 16 came from.
    fn read_slots(&self, dir: Dir) -> Result<(Vec<u64>, Vec<u8>), VfsError> {
        let lbas = self.dir_sectors(dir)?;
        let mut raw = vec![0u8; lbas.len() * SECTOR];
        for (k, &lba) in lbas.iter().enumerate() {
            raw[k * SECTOR..(k + 1) * SECTOR].copy_from_slice(&self.read_sector(lba)?);
        }
        Ok((lbas, raw))
    }

    fn read_dir(&self, dir: Dir) -> Result<Vec<Item>, VfsError> {
        let (_, raw) = self.read_slots(dir)?;
        Ok(parse_dir(&raw))
    }

    /// The entry `name` in `dir`.
    ///
    /// Only by the name a listing shows: not by the 8.3 alias of a long name
    /// ("ALEXAN~1"), nor by the "." and ".." entries. Who may touch a file is
    /// decided by its path (security::access), so it must have only one.
    fn lookup(&self, dir: Dir, name: &str) -> Result<Option<Item>, VfsError> {
        Ok(self.read_dir(dir)?.into_iter().find(|it| !it.is_dot() && it.name.eq_ignore_ascii_case(name)))
    }

    /// The sectors of the journal's file, if there is one.
    fn journal_file(&self) -> Result<Option<Vec<u64>>, VfsError> {
        let root = self.fs.root_dir();
        let Some(item) = self.read_dir(root)?.into_iter().find(|it| it.short == journal::SHORT && !it.is_dir()) else {
            return Ok(None);
        };
        let per = self.fs.sectors_per_cluster as u64;
        let map: Vec<u64> = self.chain(item.cluster)?.into_iter().flat_map(|c| (0..per).map(move |i| (c, i))).map(|(c, i)| self.fs.cluster_lba(c) + i).collect();
        // A size that doesn't fit its clusters: not as it was made.
        Ok(Some(if map.len() * SECTOR == item.size as usize { map } else { Vec::new() }))
    }

    /// The directory at `path` (relative to this volume).
    fn resolve_dir(&self, path: &str) -> Result<Dir, VfsError> {
        let mut dir = self.fs.root_dir();
        for part in path.split('/').filter(|s| !s.is_empty()) {
            let item = self.lookup(dir, part)?.ok_or(VfsError::FileNotFound)?;
            if !item.is_dir() {
                return Err(VfsError::NotADirectory);
            }
            dir = self.fs.dir_at(item.cluster);
        }
        Ok(dir)
    }

    /// (parent directory, final component) of `path`. The journal's file
    /// can't be named: nothing may read, change or delete it as a file.
    fn resolve_parent<'p>(&self, path: &'p str) -> Result<(Dir, &'p str), VfsError> {
        let trimmed = path.trim_end_matches('/');
        let (parent, name) = match trimmed.rfind('/') {
            Some(i) => (&trimmed[..i], &trimmed[i + 1..]),
            None => ("", trimmed),
        };
        if name.is_empty() || name == "." || name == ".." {
            return Err(VfsError::GenericError);
        }
        let dir = self.resolve_dir(parent)?;
        if dir == self.fs.root_dir() && name.eq_ignore_ascii_case(journal::NAME) {
            return Err(VfsError::GenericError);
        }
        Ok((dir, name))
    }

    /// Write slots `[first, first + entries.len()/32)` of a directory read
    /// with `read_slots`.
    fn write_slots(&mut self, lbas: &[u64], raw: &mut [u8], first: usize, entries: &[u8]) -> Result<(), VfsError> {
        raw[first * ENTRY..first * ENTRY + entries.len()].copy_from_slice(entries);
        let last = first + entries.len() / ENTRY - 1;
        for k in first / ENTRIES_PER_SECTOR..=last / ENTRIES_PER_SECTOR {
            let s: &[u8; SECTOR] = raw[k * SECTOR..(k + 1) * SECTOR].try_into().unwrap();
            self.write_sector(lbas[k], s)?;
        }
        Ok(())
    }

    /// Append one zeroed cluster to a cluster-chain directory.
    fn grow_dir(&mut self, dir: Dir) -> Result<(), VfsError> {
        let Dir::Chain(start) = dir else {
            crate::serial_println!("[FAT] root directory is full");
            return Err(VfsError::WriteError);
        };
        let chain = self.chain(start)?;
        if chain.len() * self.fs.cluster_bytes() >= DIR_BYTES {
            crate::serial_println!("[FAT] a folder is full");
            return Err(VfsError::WriteError);
        }
        let last = *chain.last().ok_or(VfsError::ReadError)?;
        let c = self.alloc_chain(1)?[0];
        self.zero_cluster(c)?;
        self.fat_set(last, c)?;
        self.adopt(c);
        Ok(())
    }

    /// Add an entry named `name` to `dir`, with LFN slots if the name needs them.
    fn create_entry(&mut self, dir: Dir, name: &str, attr: u8, cluster: u32, size: u32) -> Result<(), VfsError> {
        let items = self.read_dir(dir)?;
        let (short, case_flags, needs_lfn) = make_short_name(name, &items)?;
        let utf16: Vec<u16> = name.encode_utf16().collect();
        let lfn_slots = if needs_lfn { utf16.len().div_ceil(13) } else { 0 };
        if lfn_slots > 20 {
            return Err(VfsError::GenericError); // over 255 characters
        }
        let needed = lfn_slots + 1;

        let mut entries = Vec::with_capacity(needed * ENTRY);
        let sum = lfn_checksum(&short);
        for seq in (1..=lfn_slots).rev() {
            entries.extend_from_slice(&lfn_entry(&utf16, seq, seq == lfn_slots, sum));
        }
        entries.extend_from_slice(&short_entry(&short, case_flags, attr, cluster, size));

        // Find `needed` consecutive free slots, growing the directory if needed
        // (one cluster can hold fewer slots than a 255-character name needs:
        // two of 512 bytes, after a run at the end that is too short).
        for _ in 0..3 {
            let (lbas, mut raw) = self.read_slots(dir)?;
            let slots = raw.len() / ENTRY;
            let mut run = 0;
            for i in 0..slots {
                let b0 = raw[i * ENTRY];
                if b0 == 0x00 || b0 == 0xE5 {
                    run += 1;
                    if run == needed {
                        return self.write_slots(&lbas, &mut raw, i + 1 - needed, &entries);
                    }
                } else {
                    run = 0;
                }
            }
            self.grow_dir(dir)?;
        }
        Err(VfsError::WriteError)
    }

    /// Rewrite the short entry of `item` in `dir` via `f`.
    fn update_entry(&mut self, dir: Dir, item: &Item, f: impl FnOnce(&mut [u8])) -> Result<(), VfsError> {
        let (lbas, mut raw) = self.read_slots(dir)?;
        let mut e = [0u8; ENTRY];
        e.copy_from_slice(&raw[item.slot * ENTRY..(item.slot + 1) * ENTRY]);
        f(&mut e);
        self.write_slots(&lbas, &mut raw, item.slot, &e)
    }

    fn remove_entry(&mut self, dir: Dir, item: &Item) -> Result<(), VfsError> {
        let (lbas, mut raw) = self.read_slots(dir)?;
        let mut slots = raw[item.first_slot * ENTRY..(item.slot + 1) * ENTRY].to_vec();
        for e in slots.chunks_mut(ENTRY) {
            e[0] = 0xE5;
        }
        self.write_slots(&lbas, &mut raw, item.first_slot, &slots)
    }

    // -----| open files |-----

    /// Tell every other handle on the file whose entry is at (`lba`, `off`).
    fn tell(&self, lba: u64, off: usize, what: u32, but: Option<&Arc<AtomicU32>>) {
        for (_, _, w) in self.st.open.iter().filter(|e| e.0 == lba && e.1 == off) {
            if let Some(link) = w.upgrade().filter(|l| !but.is_some_and(|b| Arc::ptr_eq(l, b))) {
                link.fetch_or(what, Ordering::AcqRel);
            }
        }
    }

    fn tell_item(&self, dir: Dir, item: &Item, what: u32) -> Result<(), VfsError> {
        let lba = self.dir_sectors(dir)?[item.slot / ENTRIES_PER_SECTOR];
        self.tell(lba, item.slot % ENTRIES_PER_SECTOR * ENTRY, what, None);
        Ok(())
    }

    /// See that `f` still says what the volume does, and load its clusters.
    /// The file may have been replaced, resized or deleted by its path.
    fn refresh(&self, f: &mut FileState) -> Result<(), VfsError> {
        let flags = f.link.as_ref().map_or(0, |l| l.swap(0, Ordering::AcqRel));
        if flags & GONE != 0 {
            if let Some(l) = &f.link {
                l.store(GONE, Ordering::Release);
            }
            return Err(VfsError::FileNotFound);
        }
        if flags & CHANGED != 0 {
            let s = self.read_sector(f.entry_lba)?;
            let e = &s[f.entry_off..f.entry_off + ENTRY];
            f.first = le16(e, 26) as u32 | (le16(e, 20) as u32) << 16;
            f.size = le32(e, 28) as u64;
            f.chain_loaded = false;
        }
        if !f.chain_loaded {
            f.chain = if f.first != 0 { self.chain(f.first)? } else { Vec::new() };
            f.chain_loaded = true;
        }
        Ok(())
    }

    /// Clusters and directory entry for a file `size` bytes long. The entry
    /// goes before the data: see `write_file`. On an error the caller puts
    /// `f` back as it was (`with_file`).
    fn resize(&mut self, f: &mut FileState, size: u64) -> Result<(), VfsError> {
        if size > u32::MAX as u64 {
            return Err(VfsError::WriteError);
        }
        let need = (size as usize).div_ceil(self.fs.cluster_bytes());
        if need > f.chain.len() {
            let extra = self.alloc_chain(need - f.chain.len())?;
            match f.chain.last() {
                Some(&last) => self.fat_set(last, extra[0])?,
                None => f.first = extra[0],
            }
            // Referred to by the entry below, or by the chain just now.
            self.adopt(extra[0]);
            f.chain.extend(extra);
        }
        let freed = f.chain.get(need).copied();
        if need == 0 {
            f.first = 0;
        }
        f.size = size;
        self.write_entry(f, None)?;
        if let Some(c) = freed {
            if need > 0 {
                self.fat_set(f.chain[need - 1], self.fs.eoc())?;
            }
            self.release(c)?;
        }
        self.tell(f.entry_lba, f.entry_off, CHANGED, f.link.as_ref());
        Ok(())
    }

    /// The directory entry as `f` has it; its time from `mtime`, or now.
    fn write_entry(&mut self, f: &mut FileState, mtime: Option<i64>) -> Result<(), VfsError> {
        let (date, time) = mtime.map_or_else(fat_now, filetime_to_fat);
        f.mtime = fat_to_filetime(date, time);
        let mut s = self.read_sector(f.entry_lba)?;
        fill_entry(&mut s[f.entry_off..f.entry_off + ENTRY], f.first, f.size as u32, date, time);
        self.write_sector(f.entry_lba, &s)
    }

    /// Write inside the clusters the file already has. `fresh`: past what
    /// was its end.
    fn write_inside(&mut self, f: &FileState, mut off: u64, mut data: &[u8], fresh: bool) -> Result<(), VfsError> {
        while !data.is_empty() {
            let (lba, run) = self.fs.extent(f, off, data.len()).ok_or(VfsError::WriteError)?;
            let inside = off as usize % SECTOR;
            let n = if inside != 0 || run < SECTOR {
                let n = run.min(SECTOR - inside);
                let mut s = [0u8; SECTOR];
                if !self.dev.read_sectors(lba, 1, s.as_mut_ptr() as u64) {
                    return Err(VfsError::ReadError);
                }
                s[inside..inside + n].copy_from_slice(&data[..n]);
                self.write_data(lba, &s, fresh)?;
                n
            } else {
                let n = run / SECTOR * SECTOR;
                self.write_data(lba, &data[..n], fresh)?;
                n
            };
            off += n as u64;
            data = &data[n..];
        }
        Ok(())
    }

    /// Zeros from `from` to `to`, in clusters the file already has.
    fn zero_inside(&mut self, f: &FileState, mut from: u64, to: u64) -> Result<(), VfsError> {
        // Neighbouring clusters with one request each 64 KiB.
        let zeros = vec![0u8; self.fs.cluster_bytes().max((to - from).min(64 << 10) as usize)];
        while from < to {
            let n = (zeros.len() as u64).min(to - from) as usize;
            self.write_inside(f, from, &zeros[..n], true)?;
            from += n as u64;
        }
        Ok(())
    }

    /// A whole file's contents into `chain`, the rest of its last cluster zeros.
    fn write_chain(&mut self, chain: &[u32], data: &[u8], fresh: bool) -> Result<(), VfsError> {
        let cb = self.fs.cluster_bytes();
        // At most this much at once (it copies through DMA buffers anyway).
        let most = ((1 << 20) / cb).max(1);
        let mut i = 0;
        while i < chain.len() {
            let mut j = i + 1;
            while j < chain.len() && chain[j] == chain[j - 1] + 1 && j - i < most && (j + 1) * cb <= data.len() {
                j += 1;
            }
            let lba = self.fs.cluster_lba(chain[i]);
            if j * cb <= data.len() {
                self.write_data(lba, &data[i * cb..j * cb], fresh)?;
            } else {
                let mut last = vec![0u8; cb];
                last[..data.len() - i * cb].copy_from_slice(&data[i * cb..]);
                self.write_data(lba, &last, fresh)?;
            }
            i = j;
        }
        Ok(())
    }

    fn read_chain_data(&self, start: u32, size: usize) -> Result<Vec<u8>, VfsError> {
        let cb = self.fs.cluster_bytes();
        let mut chain = self.chain(start)?;
        chain.truncate(size.div_ceil(cb));
        // The size is the disk's word: too much for memory is an error, not
        // the end of the kernel.
        let mut data = Vec::new();
        data.try_reserve_exact(chain.len() * cb).map_err(|_| VfsError::ReadError)?;
        data.resize(chain.len() * cb, 0u8);
        // Read runs of consecutive clusters with one request each.
        let mut i = 0;
        while i < chain.len() {
            let mut j = i + 1;
            while j < chain.len() && chain[j] == chain[j - 1] + 1 {
                j += 1;
            }
            let sectors = ((j - i) as u32) * self.fs.sectors_per_cluster;
            if !self.dev.read_sectors(self.fs.cluster_lba(chain[i]), sectors, data[i * cb..].as_mut_ptr() as u64) {
                return Err(VfsError::ReadError);
            }
            i = j;
        }
        data.truncate(size.min(data.len()));
        Ok(data)
    }
}

/// A file's directory entry: written now, `size` bytes from cluster `first`.
fn fill_entry(e: &mut [u8], first: u32, size: u32, date: u16, time: u16) {
    e[11] |= ATTR_ARCHIVE;
    e[20..22].copy_from_slice(&((first >> 16) as u16).to_le_bytes());
    e[26..28].copy_from_slice(&(first as u16).to_le_bytes());
    e[28..32].copy_from_slice(&size.to_le_bytes());
    e[22..24].copy_from_slice(&time.to_le_bytes());
    e[24..26].copy_from_slice(&date.to_le_bytes());
    e[18..20].copy_from_slice(&date.to_le_bytes());
}

impl FatFileSystem {
    /// Set the FAT16/32 entry at `i` of a FAT sector; returns what it was.
    pub(super) fn fat_put(&self, s: &mut [u8], i: usize, value: u32) -> u32 {
        if self.fat_type == FatType::Fat16 {
            let was = le16(s, i) as u32;
            s[i..i + 2].copy_from_slice(&(value as u16).to_le_bytes());
            was
        } else {
            let old = le32(s, i);
            // The top 4 bits are reserved and must be preserved.
            s[i..i + 4].copy_from_slice(&((old & 0xF000_0000) | (value & 0x0FFF_FFFF)).to_le_bytes());
            old & 0x0FFF_FFFF
        }
    }

    /// Clusters from `off` on: (sector, bytes available in consecutive
    /// clusters, limited to `want`).
    fn extent(&self, f: &FileState, off: u64, want: usize) -> Option<(u64, usize)> {
        let cb = self.cluster_bytes() as u64;
        let mut k = (off / cb) as usize;
        let first = *f.chain.get(k)?;
        let inside = off % cb;
        let mut run = cb - inside;
        while (run as usize) < want && f.chain.get(k + 1) == Some(&(f.chain[k] + 1)) {
            k += 1;
            run += cb;
        }
        Some((self.cluster_lba(first) + inside / SECTOR as u64, (run as usize).min(want)))
    }

    /// Change an open file: `f` is as before if `op` fails. If it shrank,
    /// its clusters past the end are dropped once that is done.
    fn with_file(
        &self,
        dev: &dyn BlockDevice,
        lazy: bool,
        f: &mut FileState,
        op: impl FnOnce(&mut Vol, &mut FileState) -> Result<(), VfsError>,
    ) -> Result<(), VfsError> {
        let mut before = None;
        let r = self.mutate(dev, lazy, |v| {
            v.refresh(f)?;
            before = Some((f.first, f.chain.len(), f.size, f.mtime));
            op(v, f)
        });
        if let Some((first, len, size, mtime)) = before {
            if r.is_err() {
                f.chain.truncate(len);
                (f.first, f.size, f.mtime) = (first, size, mtime);
            } else if f.size != size {
                f.chain.truncate((f.size as usize).div_ceil(self.cluster_bytes()));
            }
        }
        r
    }

    /// In Security Mode what is finished goes to the log when it's finished;
    /// this is for what was left for later (`mutate`'s `lazy`).
    fn log(&self, dev: &dyn BlockDevice) -> Result<(), VfsError> {
        match &mut self.state.lock().journal {
            Some(j) if !crate::fs::block::write_back_here() => j.commit(dev),
            _ => Ok(()),
        }
    }
}

/// A FAT date and time as a FILETIME (100 ns since 1601).
fn fat_to_filetime(date: u16, time: u16) -> i64 {
    let (y, m, d) = ((date >> 9) as i64 + 1980, ((date >> 5) & 15) as i64, (date & 31) as i64);
    if m == 0 || d == 0 {
        return 0;
    }
    // Days since 1970-01-01 (Howard Hinnant's days_from_civil).
    let y2 = if m <= 2 { y - 1 } else { y };
    let era = y2.div_euclid(400);
    let yoe = y2 - era * 400;
    let doy = (153 * (m + if m > 2 { -3 } else { 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146097 + doe - 719468;
    let secs = days * 86400 + ((time >> 11) as i64) * 3600 + (((time >> 5) & 63) as i64) * 60 + ((time & 31) as i64) * 2;
    // FAT keeps local time (as Windows writes it); a FILETIME is UTC.
    crate::sys::timezone::local_to_utc(secs + 11_644_473_600) * 10_000_000
}

fn filetime_to_fat(ft: i64) -> (u16, u16) {
    // UTC, to the local time FAT keeps.
    let secs = crate::sys::timezone::utc_to_local(ft / 10_000_000) - 11_644_473_600;
    let days = secs.div_euclid(86400);
    let rem = secs.rem_euclid(86400);
    // civil_from_days.
    let z = days + 719468;
    let era = z.div_euclid(146097);
    let doe = z - era * 146097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + if m <= 2 { 1 } else { 0 };
    if y < 1980 {
        return ((1 << 5) | 1, 0);
    }
    (
        (((y - 1980).min(127) as u16) << 9) | ((m as u16) << 5) | d as u16,
        (((rem / 3600) as u16) << 11) | ((((rem % 3600) / 60) as u16) << 5) | ((rem % 60 / 2) as u16),
    )
}

impl FileSystem for FatFileSystem {
    fn total_bytes(&self) -> Option<u64> {
        Some(self.cluster_count as u64 * self.cluster_bytes() as u64)
    }

    fn fs_name(&self) -> &'static str {
        match self.fat_type {
            FatType::Fat12 => "FAT12",
            FatType::Fat16 => "FAT16",
            FatType::Fat32 => "FAT32",
        }
    }

    fn free_bytes(&self, dev: &dyn BlockDevice) -> Option<u64> {
        let mut st = self.state.lock();
        Some(self.free_count(dev, &mut st).ok()? as u64 * self.cluster_bytes() as u64)
    }

    fn prepare(&self, dev: &dyn BlockDevice) -> Option<String> {
        let mut st = self.state.lock();
        if st.mode != Mode::Unprepared {
            return None;
        }
        self.prepare_locked(dev, &mut st).unwrap_or_else(|e| {
            crate::serial_println!("[FAT] the volume can't be written to: {:?}", e);
            Some(String::from("The VEILOS disk can't be written to: nothing will be saved."))
        })
    }

    fn commit(&self, dev: &dyn BlockDevice) -> Result<(), VfsError> {
        match &mut self.state.lock().journal {
            Some(j) => j.make_durable(dev),
            None => Ok(()),
        }
    }

    fn tick(&self, dev: &dyn BlockDevice) {
        let Some(mut st) = self.state.try_lock() else { return };
        if st.mode != Mode::Journaled {
            return;
        }
        let quiet = core::mem::replace(&mut st.quiet, true);
        let Some(j) = &mut st.journal else { return };
        let r = if !j.is_idle() {
            j.make_durable(dev)
        } else if quiet && !j.is_empty() {
            // Nothing for a second: put the volume itself in order, so it is
            // whole for a system that doesn't know the journal.
            j.checkpoint(dev)
        } else {
            Ok(())
        };
        if let Err(e) = r {
            crate::serial_println!("[FAT] changes couldn't be written to the disk, trying again: {:?}", e);
        }
    }

    fn settle(&self, dev: &dyn BlockDevice) -> Result<(), VfsError> {
        let mut st = self.state.lock();
        // Nothing was written, and the header says clean already (it doesn't
        // after a check: this volume was found open).
        if st.mode == Mode::Unprepared || self.vvfat || dev.volatile() {
            return Ok(());
        }
        let clean = match &st.journal {
            Some(j) => j.clean,
            None => self.marked_clean(dev, &mut st)?,
        };
        if !st.in_use && clean {
            return Ok(());
        }
        if let Some(j) = &mut st.journal {
            j.checkpoint(dev)?;
        }
        if st.suspect || !dev.sync() {
            return Err(VfsError::WriteError);
        }
        let free = self.free_count(dev, &mut st)?;
        let next = st.next_free.clamp(2, self.cluster_count + 1);
        self.marks(dev, &mut st, Some(true), Some((free, next)))?;
        if let Some(j) = &mut st.journal {
            j.clean = true;
            j.write_header(dev)?;
        } else if !dev.sync() {
            return Err(VfsError::WriteError);
        }
        st.in_use = false;
        crate::serial_println!("[FAT] volume closed cleanly");
        Ok(())
    }

    fn file_sectors(&self, dev: &dyn BlockDevice, path: &str) -> Option<Vec<u64>> {
        let mut f = self.open_file(dev, path).ok()?;
        let mut st = self.state.lock();
        self.view(dev, &mut st).refresh(&mut f).ok()?;
        let per = (self.cluster_bytes() / SECTOR) as u64;
        let want = f.size.div_ceil(SECTOR as u64) as usize;
        let lbas: Vec<u64> = f.chain.iter().flat_map(|&c| (0..per).map(move |i| self.cluster_lba(c) + i)).take(want).collect();
        (lbas.len() == want).then_some(lbas)
    }

    fn stat(&self, dev: &dyn BlockDevice, path: &str) -> Option<Stat> {
        if path.trim_end_matches('/').is_empty() {
            return Some(Stat { is_dir: true, size: 0, mtime: 0 });
        }
        let mut st = self.state.lock();
        let v = self.view(dev, &mut st);
        let (dir, name) = v.resolve_parent(path).ok()?;
        let it = v.lookup(dir, name).ok()??;
        Some(Stat { is_dir: it.is_dir(), size: it.size as u64, mtime: it.mtime })
    }

    fn open_file(&self, dev: &dyn BlockDevice, path: &str) -> Result<FileState, VfsError> {
        let mut st = self.state.lock();
        let v = self.view(dev, &mut st);
        let (dir, name) = v.resolve_parent(path).map_err(|_| VfsError::FileNotFound)?;
        let item = v.lookup(dir, name)?.ok_or(VfsError::FileNotFound)?;
        if item.is_dir() {
            return Err(VfsError::IsDirectory);
        }
        let entry_lba = v.dir_sectors(dir)?[item.slot / ENTRIES_PER_SECTOR];
        let entry_off = item.slot % ENTRIES_PER_SECTOR * ENTRY;
        let link = Arc::new(AtomicU32::new(0));
        st.open.retain(|(_, _, w)| w.strong_count() > 0);
        st.open.push((entry_lba, entry_off, Arc::downgrade(&link)));
        Ok(FileState {
            path: String::from(path),
            size: item.size as u64,
            mtime: item.mtime,
            first: item.cluster,
            entry_lba,
            entry_off,
            link: Some(link),
            ..FileState::default()
        })
    }

    fn size(&self, dev: &dyn BlockDevice, f: &mut FileState) -> u64 {
        if f.link.as_ref().is_some_and(|l| l.load(Ordering::Acquire) & CHANGED != 0) {
            let mut st = self.state.lock();
            // Deleted since, or unreadable: the size it had.
            let _ = self.view(dev, &mut st).refresh(f);
        }
        f.size
    }

    fn read_at(&self, dev: &dyn BlockDevice, f: &mut FileState, off: u64, buf: &mut [u8]) -> Result<usize, VfsError> {
        loop {
            let mut st = self.state.lock();
            self.view(dev, &mut st).refresh(f)?;
            drop(st);
            if off >= f.size || buf.is_empty() {
                return Ok(0);
            }
            let total = buf.len().min((f.size - off) as usize);
            let mut done = 0;
            while done < total {
                let at = off + done as u64;
                let (lba, run) = self.extent(f, at, total - done).ok_or(VfsError::ReadError)?;
                let inside = at as usize % SECTOR;
                let mut s = [0u8; SECTOR];
                let (n, sectors, to) = if inside != 0 || run < SECTOR {
                    (run.min(SECTOR - inside), 1, s.as_mut_ptr())
                } else {
                    (run / SECTOR * SECTOR, run / SECTOR, buf[done..].as_mut_ptr())
                };
                if !dev.read_sectors(lba, sectors as u32, to as u64) {
                    return Err(VfsError::ReadError);
                }
                if inside != 0 || run < SECTOR {
                    buf[done..done + n].copy_from_slice(&s[inside..inside + n]);
                }
                done += n;
            }
            // Replaced or resized meanwhile (the volume's lock isn't held
            // while reading): its clusters may have been someone else's.
            if f.link.as_ref().is_none_or(|l| l.load(Ordering::Acquire) == 0) {
                return Ok(total);
            }
        }
    }

    fn write_at(&self, dev: &dyn BlockDevice, f: &mut FileState, off: u64, data: &[u8]) -> Result<(), VfsError> {
        if data.is_empty() {
            return Ok(());
        }
        let end = off + data.len() as u64;
        // The volume's lock is held throughout: these clusters stay this
        // file's while they're written.
        self.with_file(dev, true, f, |v, f| {
            let old = f.size;
            if end > old {
                v.resize(f, end)?;
                if off > old {
                    v.zero_inside(f, old, off)?;
                }
            }
            v.write_inside(f, off, data, end > old)
        })?;
        f.dirty = true;
        Ok(())
    }

    fn set_len(&self, dev: &dyn BlockDevice, f: &mut FileState, len: u64) -> Result<(), VfsError> {
        self.with_file(dev, true, f, |v, f| {
            let old = f.size;
            if len != old {
                v.resize(f, len)?;
                if len > old {
                    v.zero_inside(f, old, len)?;
                }
            }
            Ok(())
        })
    }

    fn growing_writes(&self) -> bool {
        true
    }

    fn sync(&self, dev: &dyn BlockDevice, f: &mut FileState) -> Result<(), VfsError> {
        if f.dirty {
            match self.with_file(dev, true, f, |v, f| v.write_entry(f, None)) {
                // Deleted or renamed under this handle: nothing left to write to.
                Err(VfsError::FileNotFound) => {}
                r => r?,
            }
            f.dirty = false;
        }
        self.log(dev)
    }

    fn set_mtime(&self, dev: &dyn BlockDevice, f: &mut FileState, mtime: i64) -> Result<(), VfsError> {
        self.with_file(dev, false, f, |v, f| v.write_entry(f, Some(mtime)))?;
        f.dirty = false;
        Ok(())
    }

    fn rename(&self, dev: &dyn BlockDevice, from: &str, to: &str) -> Result<(), VfsError> {
        if self.vvfat {
            if self.stat(dev, from).is_none_or(|s| s.is_dir) {
                return Err(VfsError::WriteError);
            }
            // Only the case changes: the host folder ignores case too, and QEMU
            // stops if it can't delete what it then sees as gone. The name stays.
            if from.eq_ignore_ascii_case(to) {
                return Ok(());
            }
            let data = self.read_file(dev, from)?;
            self.write_file(dev, to, &data)?;
            return self.delete_file(dev, from);
        }
        self.mutate(dev, false, |v| {
            let (from_dir, from_name) = v.resolve_parent(from)?;
            let item = v.lookup(from_dir, from_name)?.ok_or(VfsError::FileNotFound)?;
            let (to_dir, to_name) = v.resolve_parent(to)?;
            // Only a change of case may find itself there.
            let same_entry = to_dir == from_dir && to_name.eq_ignore_ascii_case(&item.name);
            if !same_entry && v.lookup(to_dir, to_name)?.is_some() {
                return Err(VfsError::WriteError);
            }
            // A directory can't go inside itself.
            if item.is_dir() && to.len() > from.len() && to.as_bytes()[..from.len()].eq_ignore_ascii_case(from.as_bytes()) && to.as_bytes()[from.len()] == b'/' {
                return Err(VfsError::WriteError);
            }
            // Without a journal, in this order: a failure in the middle
            // leaves the data named.
            if same_entry {
                v.remove_entry(from_dir, &item)?;
                v.create_entry(to_dir, to_name, item.attr, item.cluster, item.size)?;
            } else {
                v.create_entry(to_dir, to_name, item.attr, item.cluster, item.size)?;
                v.remove_entry(from_dir, &item)?;
            }
            // The time goes with it.
            if let Some(moved) = v.lookup(to_dir, to_name)? {
                let (date, time) = filetime_to_fat(item.mtime);
                v.update_entry(to_dir, &moved, |e| {
                    e[22..24].copy_from_slice(&time.to_le_bytes());
                    e[24..26].copy_from_slice(&date.to_le_bytes());
                })?;
            }
            // A directory's ".." names its parent.
            if item.is_dir() && to_dir != from_dir && self.valid_cluster(item.cluster) {
                let parent = self.dotdot(to_dir);
                let lba = self.cluster_lba(item.cluster);
                let mut s = v.read_sector(lba)?;
                s[ENTRY + 20..ENTRY + 22].copy_from_slice(&((parent >> 16) as u16).to_le_bytes());
                s[ENTRY + 26..ENTRY + 28].copy_from_slice(&(parent as u16).to_le_bytes());
                v.write_sector(lba, &s)?;
            }
            // Handles on it look it up again (`VfsFile::moved`).
            v.tell_item(from_dir, &item, GONE)
        })
    }

    fn read_file(&self, dev: &dyn BlockDevice, path: &str) -> Result<Vec<u8>, VfsError> {
        let mut st = self.state.lock();
        let v = self.view(dev, &mut st);
        // A folder that can't be read isn't one without the file.
        let (dir, name) = v.resolve_parent(path).map_err(|e| if matches!(e, VfsError::ReadError) { e } else { VfsError::FileNotFound })?;
        let item = v.lookup(dir, name)?.ok_or(VfsError::FileNotFound)?;
        if item.is_dir() {
            return Err(VfsError::IsDirectory);
        }
        v.read_chain_data(item.cluster, item.size as usize)
    }

    fn list_dir(&self, dev: &dyn BlockDevice, path: &str) -> Result<Vec<DirEntry>, VfsError> {
        let mut st = self.state.lock();
        let v = self.view(dev, &mut st);
        let dir = v.resolve_dir(path)?;
        let root = dir == self.root_dir();
        Ok(v.read_dir(dir)?
            .into_iter()
            .filter(|it| !it.is_dot() && !(root && it.short == journal::SHORT))
            .map(|it| DirEntry {
                file_type: if it.is_dir() { FileType::Directory } else { FileType::File },
                name: it.name,
                size: it.size as u64,
                cluster: it.cluster,
                mtime: it.mtime,
            })
            .collect())
    }

    fn write_file(&self, dev: &dyn BlockDevice, path: &str, data: &[u8]) -> Result<(), VfsError> {
        let size: u32 = data.len().try_into().map_err(|_| VfsError::WriteError)?; // FAT max 4 GiB - 1
        self.mutate(dev, false, |v| {
            let (dir, name) = v.resolve_parent(path)?;
            let existing = v.lookup(dir, name)?;
            if existing.as_ref().is_some_and(|it| it.is_dir()) {
                return Err(VfsError::IsDirectory);
            }
            let need = data.len().div_ceil(self.cluster_bytes());
            let old = match &existing {
                Some(it) if it.cluster != 0 => v.chain(it.cluster)?,
                _ => Vec::new(),
            };
            // An existing file's new contents go to new clusters, and its
            // entry changes over to them with the journal: after a cut the
            // file is the old one or the new one, whole.
            //
            // In place, the file keeping its first cluster and its chain
            // growing or shrinking, only without a journal and when there is
            // no room for both. Without a journal because QEMU's vvfat (the
            // default `fat:rw:` disk) tracks host files by first cluster and
            // reads a changed first cluster as a delete: the host file
            // disappeared.
            let anew = if old.is_empty() || v.journaled() {
                match v.alloc_chain(need) {
                    Ok(chain) => Some(chain),
                    Err(VfsError::NoSpace) if !old.is_empty() => {
                        crate::serial_println!("[FAT] no room to write {} anew: overwriting it in place", path);
                        None
                    }
                    Err(e) => return Err(e),
                }
            } else {
                None
            };
            let in_place = anew.is_none();
            let chain = match anew {
                Some(chain) => chain,
                None if need > old.len() => {
                    let extra = v.alloc_chain(need - old.len())?;
                    v.fat_set(*old.last().unwrap(), extra[0])?;
                    v.adopt(extra[0]);
                    old.iter().copied().chain(extra).collect()
                }
                None => old[..need].to_vec(),
            };

            let first = chain.first().copied().unwrap_or(0);
            // An existing file's entry goes before its data: vvfat commits a
            // file when its clusters are written, with the size the entry has
            // by then. Written after, the host file keeps the size of the
            // write before. (With a journal both take effect together.)
            if let Some(item) = &existing {
                let (date, time) = fat_now();
                v.update_entry(dir, item, |e| fill_entry(e, first, size, date, time))?;
                if !v.journaled() {
                    v.adopt(first);
                }
            }
            v.write_chain(&chain, data, !in_place || need > old.len())?;
            match &existing {
                Some(item) => {
                    v.adopt(first);
                    // Release the clusters the file no longer uses.
                    if !in_place || need == 0 {
                        if let Some(&c) = old.first() {
                            v.release(c)?;
                        }
                    } else if need < old.len() {
                        v.fat_set(old[need - 1], self.eoc())?;
                        v.release(old[need])?;
                    }
                    v.tell_item(dir, item, CHANGED)
                }
                None => {
                    v.create_entry(dir, name, ATTR_ARCHIVE, first, size)?;
                    v.adopt(first);
                    Ok(())
                }
            }
        })
    }

    fn delete_file(&self, dev: &dyn BlockDevice, path: &str) -> Result<(), VfsError> {
        self.mutate(dev, false, |v| {
            let (dir, name) = v.resolve_parent(path)?;
            let item = v.lookup(dir, name)?.ok_or(VfsError::FileNotFound)?;
            if item.is_dir() {
                // Only empty directories may go.
                let children = v.read_dir(Dir::Chain(item.cluster))?;
                if children.iter().any(|c| !c.is_dot()) {
                    return Err(VfsError::IsDirectory);
                }
            }
            v.tell_item(dir, &item, GONE)?;
            v.remove_entry(dir, &item)?;
            v.release(item.cluster)
        })
    }

    fn create_dir(&self, dev: &dyn BlockDevice, path: &str) -> Result<(), VfsError> {
        // Already there: nothing to change (or to mark the volume in use for).
        if let Some(st) = self.stat(dev, path) {
            return if st.is_dir { Ok(()) } else { Err(VfsError::NotADirectory) };
        }
        self.mutate(dev, false, |v| {
            let (parent, name) = v.resolve_parent(path)?;
            if let Some(item) = v.lookup(parent, name)? {
                return if item.is_dir() { Ok(()) } else { Err(VfsError::NotADirectory) };
            }
            let c = v.alloc_chain(1)?[0];
            // "." and "..", the rest zeros.
            let mut raw = vec![0u8; self.cluster_bytes()];
            raw[..ENTRY].copy_from_slice(&short_entry(b".          ", 0, ATTR_DIR, c, 0));
            raw[ENTRY..2 * ENTRY].copy_from_slice(&short_entry(b"..         ", 0, ATTR_DIR, self.dotdot(parent), 0));
            v.write_data(self.cluster_lba(c), &raw, true)?;
            v.create_entry(parent, name, ATTR_DIR, c, 0)?;
            v.adopt(c);
            Ok(())
        })
    }
}

// -----| directory entry encoding |-----

/// Parse raw directory slots, attaching long names to their short entries.
fn parse_dir(raw: &[u8]) -> Vec<Item> {
    let mut items = Vec::new();
    let mut lfn: Vec<(u8, [u16; 13])> = Vec::new();
    let mut lfn_start = 0;
    let mut lfn_sum = 0u8;
    for (i, e) in raw.chunks_exact(ENTRY).enumerate() {
        match e[0] {
            0x00 => break,
            0xE5 => {
                lfn.clear();
                continue;
            }
            _ => {}
        }
        let attr = e[11];
        if attr == ATTR_LFN {
            if e[0] & 0x40 != 0 {
                lfn.clear();
                lfn_start = i;
                lfn_sum = e[13];
            }
            let mut chars = [0u16; 13];
            for (k, &o) in [1, 3, 5, 7, 9, 14, 16, 18, 20, 22, 24, 28, 30].iter().enumerate() {
                chars[k] = le16(e, o);
            }
            lfn.push((e[0] & 0x1F, chars));
            continue;
        }
        if attr & ATTR_VOLUME != 0 {
            lfn.clear();
            continue;
        }
        let mut short = [0u8; 11];
        short.copy_from_slice(&e[0..11]);
        if short[0] == 0x05 {
            short[0] = 0xE5; // 0x05 escapes a real 0xE5 first character
        }
        let on_disk: [u8; 11] = e[0..11].try_into().unwrap();
        let long = (!lfn.is_empty() && lfn_sum == lfn_checksum(&on_disk)).then(|| {
            lfn.sort_by_key(|(seq, _)| *seq);
            let units: Vec<u16> = lfn.iter().flat_map(|(_, c)| c.iter().copied()).take_while(|&u| u != 0).collect();
            String::from_utf16_lossy(&units)
        });
        let first_slot = if long.is_some() { lfn_start } else { i };
        items.push(Item {
            name: long.unwrap_or_else(|| short_to_string(&short, e[12])),
            short,
            attr,
            cluster: (le16(e, 26) as u32) | ((le16(e, 20) as u32) << 16),
            size: le32(e, 28),
            mtime: fat_to_filetime(le16(e, 24), le16(e, 22)),
            first_slot,
            slot: i,
        });
        lfn.clear();
    }
    items
}

fn short_to_string(short: &[u8; 11], nt_flags: u8) -> String {
    let part = |b: &[u8], lower: bool| -> String {
        b.iter()
            .take_while(|&&c| c != b' ')
            .map(|&c| if lower { (c as char).to_ascii_lowercase() } else { c as char })
            .collect()
    };
    let mut s = part(&short[0..8], nt_flags & NT_LOWER_BASE != 0);
    let ext = part(&short[8..11], nt_flags & NT_LOWER_EXT != 0);
    if !ext.is_empty() {
        s.push('.');
        s.push_str(&ext);
    }
    s
}

pub(super) fn lfn_checksum(short: &[u8; 11]) -> u8 {
    short.iter().fold(0u8, |sum, &c| (sum >> 1).wrapping_add(sum << 7).wrapping_add(c))
}

fn valid_short_char(c: u8) -> bool {
    c.is_ascii_uppercase() || c.is_ascii_digit() || b"$%'-_@~`!(){}^#&".contains(&c)
}

/// The 8.3 name for `name`: (short name, NT case flags, whether LFN slots
/// are needed). Names that fit 8.3 exactly (all one case per part) need no
/// LFN, if no alias has taken them; others get a unique `BASIS~N.EXT` alias.
fn make_short_name(name: &str, existing: &[Item]) -> Result<([u8; 11], u8, bool), VfsError> {
    if name.bytes().any(|c| c < 0x20 || b"\\/:*?\"<>|".contains(&c)) || name.ends_with('.') || name.ends_with(' ') {
        return Err(VfsError::GenericError);
    }

    let (base, ext) = match name.rfind('.') {
        Some(i) if i > 0 => (&name[..i], &name[i + 1..]),
        _ => (name, ""),
    };
    let single_case = |s: &str| !(s.bytes().any(|c| c.is_ascii_lowercase()) && s.bytes().any(|c| c.is_ascii_uppercase()));
    let fits = |s: &str, max: usize| {
        !s.is_empty() && s.len() <= max && s.bytes().all(|c| valid_short_char(c.to_ascii_uppercase()))
    };
    if fits(base, 8) && (ext.is_empty() || fits(ext, 3)) && single_case(base) && single_case(ext) {
        let mut short = [b' '; 11];
        for (k, c) in base.bytes().enumerate() {
            short[k] = c.to_ascii_uppercase();
        }
        for (k, c) in ext.bytes().enumerate() {
            short[8 + k] = c.to_ascii_uppercase();
        }
        let mut flags = 0;
        if base.bytes().any(|c| c.is_ascii_lowercase()) { flags |= NT_LOWER_BASE; }
        if ext.bytes().any(|c| c.is_ascii_lowercase()) { flags |= NT_LOWER_EXT; }
        // Unless it's the alias of a long name here: then this one is kept
        // as a long name too, with an alias of its own.
        if !existing.iter().any(|it| it.short == short) {
            return Ok((short, flags, false));
        }
    }

    // Long name: a numbered alias from the valid characters of base and ext.
    let clean = |s: &str, max: usize| -> Vec<u8> {
        s.bytes()
            .map(|c| c.to_ascii_uppercase())
            .filter(|&c| c != b' ' && c != b'.')
            .map(|c| if valid_short_char(c) { c } else { b'_' })
            .take(max)
            .collect()
    };
    let base_clean = clean(base, 8);
    let ext_clean = clean(ext, 3);
    for n in 1..1_000_000u32 {
        let tail = alloc::format!("~{}", n);
        let keep = 8usize.saturating_sub(tail.len()).min(base_clean.len());
        let mut short = [b' '; 11];
        short[..keep].copy_from_slice(&base_clean[..keep]);
        if keep == 0 {
            short[0] = b'_';
        }
        let start = keep.max(1);
        short[start..start + tail.len()].copy_from_slice(tail.as_bytes());
        short[8..8 + ext_clean.len()].copy_from_slice(&ext_clean);
        if !existing.iter().any(|it| it.short == short) {
            return Ok((short, 0, true));
        }
    }
    Err(VfsError::WriteError)
}

fn short_entry(short: &[u8; 11], nt_flags: u8, attr: u8, cluster: u32, size: u32) -> [u8; ENTRY] {
    let (date, time) = fat_now();
    let mut e = [0u8; ENTRY];
    e[0..11].copy_from_slice(short);
    e[11] = attr;
    e[12] = nt_flags;
    e[14..16].copy_from_slice(&time.to_le_bytes()); // created
    e[16..18].copy_from_slice(&date.to_le_bytes());
    e[18..20].copy_from_slice(&date.to_le_bytes()); // accessed
    e[20..22].copy_from_slice(&((cluster >> 16) as u16).to_le_bytes());
    e[22..24].copy_from_slice(&time.to_le_bytes()); // modified
    e[24..26].copy_from_slice(&date.to_le_bytes());
    e[26..28].copy_from_slice(&(cluster as u16).to_le_bytes());
    e[28..32].copy_from_slice(&size.to_le_bytes());
    e
}

/// LFN slot `seq` (1-based) holding characters `(seq-1)*13 ..` of `name`.
fn lfn_entry(name: &[u16], seq: usize, last: bool, checksum: u8) -> [u8; ENTRY] {
    let mut e = [0u8; ENTRY];
    e[0] = seq as u8 | if last { 0x40 } else { 0 };
    e[11] = ATTR_LFN;
    e[13] = checksum;
    for (k, &o) in [1, 3, 5, 7, 9, 14, 16, 18, 20, 22, 24, 28, 30].iter().enumerate() {
        let idx = (seq - 1) * 13 + k;
        let unit = match idx.cmp(&name.len()) {
            core::cmp::Ordering::Less => name[idx],
            core::cmp::Ordering::Equal => 0x0000, // terminator
            core::cmp::Ordering::Greater => 0xFFFF, // padding
        };
        e[o..o + 2].copy_from_slice(&unit.to_le_bytes());
    }
    e
}

/// Current (date, time) in FAT format, from the RTC.
fn fat_now() -> (u16, u16) {
    let t = crate::vsh::shell::wall_clock();
    let year = t.year.clamp(1980, 2107);
    let date = ((year - 1980) << 9) | ((t.month as u16) << 5) | t.day as u16;
    let time = ((t.hour as u16) << 11) | ((t.minute as u16) << 5) | (t.second as u16 / 2);
    (date, time)
}
