// =====================================================================
// -----| exFAT File System Driver |-----
//
// exFAT is Microsoft's successor to FAT32 for flash media (every SDXC card
// and most sticks over 32 GB). What matters here:
//   - The boot sector's sizes are powers of two; its checksum covers the
//     first 11 sectors except VolumeFlags and PercentInUse.
//   - A file is an *entry set* in its directory: a File entry (attributes,
//     times), a Stream Extension (first cluster, lengths, name hash) and up
//     to 17 File Name entries, with one checksum over all of them.
//   - The allocation bitmap says which clusters are in use. The FAT only
//     links clusters, and only for files that aren't in one piece: a stream
//     with NoFatChain set is contiguous and its FAT entries mean nothing.
//   - ValidDataLength: what lies between it and DataLength was never
//     written and reads as zeros.
//   - Names are UTF-16 and compared through the volume's up-case table.
//
// Reading works on any exFAT volume. Writing is refused (`ReadOnly`) until
// `begin_writes`, which fs::volume_writes calls when an administrator turns
// writing on for one volume, and which checks the volume first: the driver
// changes nothing on one that is marked dirty or whose structures disagree.
//
// How a change is made, so that being cut off in the middle loses as little
// as possible: VolumeDirty goes on the disk before anything else; new
// clusters are marked in the bitmap, linked and filled before an entry set
// points at them; clusters are given back only after nothing points at them.
// So an interrupted change leaves clusters marked used that nothing uses,
// or a file under two names, on a volume that says it needs checking.
// `mark_clean` clears VolumeDirty once the volume has been idle for a second (or
// at a flush), when everything is on the disk. After any I/O error in a
// change the flag stays on and further writes are refused.
//
// Not kept: TexFAT's second FAT and bitmap (such volumes are read-only).
// =====================================================================

use alloc::boxed::Box;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;
use spin::Mutex;

use crate::fs::vfs::{BlockDevice, DirEntry, FileState, FileSystem, FileType, Stat, VfsError};

// -----| on-disk constants |-----

const SECTOR: usize = 512;
const ENTRY: usize = 32;
const ENTRIES_PER_SECTOR: u64 = (SECTOR / ENTRY) as u64;

const ENTRY_END: u8 = 0x00;
/// An entry's type has this bit while it is in use.
const IN_USE: u8 = 0x80;
const ENTRY_ALLOC_BITMAP: u8 = 0x81;
const ENTRY_UPCASE_TABLE: u8 = 0x82;
const ENTRY_FILE: u8 = 0x85;
const ENTRY_STREAM: u8 = 0xC0;
const ENTRY_NAME: u8 = 0xC1;

const ATTR_DIRECTORY: u16 = 0x10;
const ATTR_ARCHIVE: u16 = 0x20;

/// GeneralSecondaryFlags: the stream may have clusters; they are contiguous.
const ALLOCATION_POSSIBLE: u8 = 0x01;
const NO_FAT_CHAIN: u8 = 0x02;

const FAT_END: u32 = 0xFFFF_FFFF;

/// Boot sector fields that change (and that its checksum leaves out).
const VOLUME_FLAGS: usize = 106;
const PERCENT_IN_USE: usize = 112;
const FLAG_ACTIVE_FAT: u16 = 0x01;
const FLAG_VOLUME_DIRTY: u16 = 0x02;
const FLAG_MEDIA_FAILURE: u16 = 0x04;

/// The specification's largest directory.
const MAX_DIRECTORY: u64 = 256 << 20;
const MAX_NAME: usize = 255;
const NAME_UNITS: usize = 15;

/// Directories are read in pieces the sector cache keeps (block.rs).
const DIR_PIECE: usize = 64 * SECTOR;
/// FAT sectors written with one command.
const FAT_BATCH: u64 = 64;
/// VolumeDirty is cleared this long after the last write.
const IDLE_MS: u64 = 1000;

fn le16(b: &[u8], o: usize) -> u16 {
    u16::from_le_bytes([b[o], b[o + 1]])
}

fn le32(b: &[u8], o: usize) -> u32 {
    u32::from_le_bytes([b[o], b[o + 1], b[o + 2], b[o + 3]])
}

fn le64(b: &[u8], o: usize) -> u64 {
    le32(b, o) as u64 | (le32(b, o + 4) as u64) << 32
}

// -----| clusters in order |-----

/// Consecutive clusters of a file: `len` of them from `start`, the first
/// being the file's `at`th.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Run {
    at: u32,
    start: u32,
    len: u32,
}

/// Add clusters to the end of `runs`, merging them if they follow on.
fn push_run(runs: &mut Vec<Run>, start: u32, len: u32) {
    match runs.last_mut() {
        Some(l) if l.start + l.len == start => l.len += len,
        Some(l) => {
            let at = l.at + l.len;
            runs.push(Run { at, start, len });
        }
        None => runs.push(Run { at: 0, start, len }),
    }
}

fn cluster_total(runs: &[Run]) -> u32 {
    runs.last().map_or(0, |l| l.at + l.len)
}

/// Cut `runs` to `keep` clusters; what was cut off.
fn split_runs(runs: &mut Vec<Run>, keep: u32) -> Vec<Run> {
    let mut cut = Vec::new();
    while let Some(l) = runs.last_mut() {
        if l.at >= keep {
            cut.push(*l);
            runs.pop();
        } else {
            let left = keep - l.at;
            if left < l.len {
                cut.push(Run { at: keep, start: l.start + left, len: l.len - left });
                l.len = left;
            }
            break;
        }
    }
    cut
}

// -----| a file or directory |-----

struct Node {
    name: String,
    /// The entry set as on the disk, and where each entry is (the device's
    /// 32-byte units). Both empty for the root directory, which has none.
    set: Vec<u8>,
    slots: Vec<u64>,
    attr: u16,
    first: u32,
    len: u64,
    valid: u64,
    /// NoFatChain.
    contiguous: bool,
    mtime: i64,
    /// Its clusters, once needed.
    runs: Option<Vec<Run>>,
    /// Its entry set and clusters make sense. If not, it is only read.
    sound: bool,
    /// All its clusters were found marked in the bitmap (`changeable`).
    checked: bool,
    /// Data changed in place: the entry still has the time before it.
    touched: bool,
    /// Deleted while open: its clusters may be another file's by now.
    dead: bool,
}

impl Node {
    fn is_dir(&self) -> bool {
        self.attr & ATTR_DIRECTORY != 0
    }

    /// From an entry set (File, Stream, names and whatever follows).
    fn parse(set: &[u8]) -> Option<Node> {
        if set.len() < 3 * ENTRY || set[0] != ENTRY_FILE || set[ENTRY] != ENTRY_STREAM {
            return None;
        }
        let stream = &set[ENTRY..2 * ENTRY];
        let units = name_units(set)?;
        let (valid, len) = (le64(stream, 8), le64(stream, 24));
        let contiguous = stream[1] & NO_FAT_CHAIN != 0;
        Some(Node {
            name: String::from_utf16_lossy(&units),
            attr: le16(set, 4),
            first: le32(stream, 20),
            len,
            valid: valid.min(len),
            contiguous,
            mtime: filetime_of(le32(set, 12), set[21], set[23]),
            runs: None,
            sound: valid <= len && le16(set, 2) == set_checksum(set),
            checked: false,
            touched: false,
            dead: false,
            slots: Vec::new(),
            set: set.to_vec(),
        })
    }

    /// Put the fields into the entry set, with its checksum.
    fn encode(&mut self, mtime: Option<i64>) {
        if let Some(t) = mtime {
            let (stamp, tens) = stamp_of(t);
            self.set[12..16].copy_from_slice(&stamp.to_le_bytes());
            self.set[16..20].copy_from_slice(&stamp.to_le_bytes()); // accessed
            self.set[21] = tens;
            self.set[23] = UTC;
            self.set[24] = UTC;
            self.mtime = filetime_of(stamp, tens, UTC);
        }
        self.set[4..6].copy_from_slice(&self.attr.to_le_bytes());
        let s = &mut self.set[ENTRY..2 * ENTRY];
        s[1] = ALLOCATION_POSSIBLE | if self.contiguous { NO_FAT_CHAIN } else { 0 };
        s[8..16].copy_from_slice(&self.valid.to_le_bytes());
        s[20..24].copy_from_slice(&self.first.to_le_bytes());
        s[24..32].copy_from_slice(&self.len.to_le_bytes());
        seal(&mut self.set);
    }

    fn count(&self) -> u32 {
        cluster_total(self.runs.as_deref().unwrap_or(&[]))
    }
}

/// The name in an entry set, as UTF-16.
fn name_units(set: &[u8]) -> Option<Vec<u16>> {
    let n = set[ENTRY + 3] as usize;
    let entries = n.div_ceil(NAME_UNITS);
    if n == 0 || set.len() < (2 + entries) * ENTRY {
        return None;
    }
    let mut units = Vec::with_capacity(n);
    for e in set[2 * ENTRY..(2 + entries) * ENTRY].chunks_exact(ENTRY) {
        if e[0] != ENTRY_NAME {
            return None;
        }
        units.extend((0..NAME_UNITS).map(|k| le16(e, 2 + 2 * k)));
    }
    units.truncate(n);
    Some(units)
}

fn rotate_add(sum: u16, b: u8) -> u16 {
    sum.rotate_right(1).wrapping_add(b as u16)
}

/// The checksum of an entry set: every byte but the checksum itself.
fn set_checksum(set: &[u8]) -> u16 {
    set.iter().enumerate().filter(|&(i, _)| i != 2 && i != 3).fold(0, |s, (_, &b)| rotate_add(s, b))
}

fn seal(set: &mut [u8]) {
    let sum = set_checksum(set);
    set[2..4].copy_from_slice(&sum.to_le_bytes());
}

/// `u` in upper case by the volume's table (without one: ASCII).
fn fold(upcase: &[u16], u: u16) -> u16 {
    match upcase.get(u as usize) {
        Some(&c) => c,
        None if (0x61..=0x7A).contains(&u) => u - 0x20,
        None => u,
    }
}

fn same_name(upcase: &[u16], a: &str, b: &str) -> bool {
    a.encode_utf16().map(|u| fold(upcase, u)).eq(b.encode_utf16().map(|u| fold(upcase, u)))
}

/// `path`, each name as `same_name` compares it.
fn folded(upcase: &[u16], path: &str) -> String {
    let mut out = String::with_capacity(path.len());
    for name in path.split('/').filter(|s| !s.is_empty()) {
        let units: Vec<u16> = name.encode_utf16().map(|u| fold(upcase, u)).collect();
        out.push('/');
        out.push_str(&String::from_utf16_lossy(&units).to_ascii_lowercase());
    }
    out
}

fn name_hash(upcase: &[u16], units: &[u16]) -> u16 {
    units.iter().flat_map(|&u| fold(upcase, u).to_le_bytes()).fold(0, rotate_add)
}

/// A name to give a file, checked: the specification's forbidden
/// characters, and what Windows can't open (as fat.rs).
fn checked_name(name: &str) -> Result<Vec<u16>, VfsError> {
    let units: Vec<u16> = name.encode_utf16().collect();
    if units.is_empty()
        || units.len() > MAX_NAME
        || units.iter().any(|&u| u < 0x20)
        || name.contains(['"', '*', '/', ':', '<', '>', '?', '\\', '|'])
        || name.ends_with(['.', ' '])
    {
        return Err(VfsError::GenericError);
    }
    Ok(units)
}

/// `set` under the name `units`: its File and Stream entries, new name
/// entries, and the entries after the old name as they were.
fn renamed_set(set: &[u8], units: &[u16], upcase: &[u16]) -> Vec<u8> {
    let old_names = (set[ENTRY + 3] as usize).div_ceil(NAME_UNITS);
    let mut out = set[..2 * ENTRY].to_vec();
    for part in units.chunks(NAME_UNITS) {
        let mut e = [0u8; ENTRY];
        e[0] = ENTRY_NAME;
        for (k, u) in part.iter().enumerate() {
            e[2 + 2 * k..4 + 2 * k].copy_from_slice(&u.to_le_bytes());
        }
        out.extend_from_slice(&e);
    }
    out.extend_from_slice(set.get((2 + old_names) * ENTRY..).unwrap_or(&[]));
    out[1] = (out.len() / ENTRY - 1) as u8;
    out[ENTRY + 3] = units.len() as u8;
    out[ENTRY + 4..ENTRY + 6].copy_from_slice(&name_hash(upcase, units).to_le_bytes());
    seal(&mut out);
    out
}

// -----| times |-----

/// A UtcOffset field: valid, and zero. Times are written in UTC.
const UTC: u8 = 0x80;

fn now() -> i64 {
    crate::sys::timezone::utc_from_rtc(&crate::vsh::shell::rtc_now()) * 10_000_000
}

/// A FILETIME as an exFAT timestamp in UTC and its 10 ms increments (0-199).
fn stamp_of(filetime: i64) -> (u32, u8) {
    let d = crate::sys::timezone::date_of(filetime.div_euclid(10_000_000));
    if d.year < 1980 {
        return (1 << 21 | 1 << 16, 0);
    }
    let stamp = ((d.year - 1980).min(127) as u32) << 25
        | (d.month as u32) << 21
        | (d.day as u32) << 16
        | (d.hour as u32) << 11
        | (d.minute as u32) << 5
        | d.second as u32 / 2;
    (stamp, (d.second % 2) * 100 + (filetime.rem_euclid(10_000_000) / 100_000) as u8)
}

fn filetime_of(stamp: u32, tens: u8, offset: u8) -> i64 {
    let (month, day) = ((stamp >> 21) & 15, (stamp >> 16) & 31);
    if month == 0 || day == 0 {
        return 0;
    }
    let secs = crate::sys::timezone::secs_of(&crate::gui::ui_runtime::DateTime {
        year: (stamp >> 25) as u16 + 1980,
        month: month as u8,
        day: day as u8,
        hour: ((stamp >> 11) & 31) as u8,
        minute: ((stamp >> 5) & 63) as u8,
        second: ((stamp & 31) * 2) as u8,
    });
    // Seven bits, signed, in quarters of an hour; without it, local time.
    let utc = if offset & 0x80 != 0 {
        secs - (((offset << 1) as i8) >> 1) as i64 * 900
    } else {
        crate::sys::timezone::local_to_utc(secs)
    };
    utc * 10_000_000 + tens.min(199) as i64 * 100_000
}

// =====================================================================
// -----| ExFatFileSystem |-----
// =====================================================================

pub struct ExFatFileSystem {
    // In 512-byte sectors from the start of the volume, whatever size the
    // volume's own sectors are.
    cluster_sectors: u32,
    fat_lba: u64,
    heap_lba: u64,
    volume_sectors: u64,
    sector_units: u32,
    cluster_count: u32,
    root_cluster: u32,
    serial: u32,
    state: Mutex<State>,
}

struct State {
    /// The up-case table, once read (empty: it couldn't be, so ASCII).
    upcase: Option<Vec<u16>>,
    /// Open files. Every handle to one file shares its `Node`, and so does
    /// whatever changes it by path.
    open: Vec<Arc<Mutex<Node>>>,
    /// Some while writing is turned on.
    writer: Option<Writer>,
}

struct Writer {
    /// The allocation bitmap, padded to whole sectors, and where it is.
    bitmap: Vec<u8>,
    bitmap_runs: Vec<Run>,
    free: u32,
    /// Where to look for free clusters next (an index: cluster - 2).
    next: u32,
    /// VolumeDirty is on the disk.
    dirty: bool,
    last_write_ms: u64,
    /// A change failed part-way: nothing more is written, and VolumeDirty
    /// stays on for a repair tool to see.
    failed: bool,
}

impl Writer {
    fn used(&self, i: u32) -> bool {
        self.bitmap[i as usize / 8] & (1 << (i % 8)) != 0
    }

    /// The next run of free clusters from index `from` on: (index, length),
    /// no longer than `most`.
    fn free_run(&self, from: u32, count: u32, most: u32) -> Option<(u32, u32)> {
        let mut i = from;
        while i < count {
            if i % 8 == 0 && self.bitmap[i as usize / 8] == 0xFF {
                i += 8;
            } else if self.used(i) {
                i += 1;
            } else {
                let mut n = 1;
                while n < most && i + n < count && !self.used(i + n) {
                    n += 1;
                }
                return Some((i, n));
            }
        }
        None
    }

    /// Choose `n` free clusters: straight after `after` if they are free
    /// there, else in one piece, else in as many as it takes. Marks nothing.
    fn choose(&self, count: u32, n: u32, after: Option<u32>) -> Result<Vec<Run>, VfsError> {
        if n > self.free {
            return Err(VfsError::NoSpace);
        }
        let mut picks = Vec::new();
        let mut left = n;
        let mut skip = None;
        if let Some(last) = after {
            let i = last - 2 + 1;
            if let Some((at, got)) = self.free_run(i, count, left).filter(|r| r.0 == i) {
                push_run(&mut picks, at + 2, got);
                left -= got;
                skip = Some((at, got));
            }
        }
        if left == 0 {
            return Ok(picks);
        }
        let next = if self.next < count { self.next } else { 0 };
        // In one piece, from `next` around to it again.
        for (from, to) in [(next, count), (0, next)] {
            let mut i = from;
            while let Some((at, got)) = self.free_run(i, count, left).filter(|r| r.0 < to) {
                if got == left && skip.is_none_or(|(s, l)| at + got <= s || at >= s + l) {
                    push_run(&mut picks, at + 2, got);
                    return Ok(picks);
                }
                i = at + got;
            }
        }
        // In pieces.
        for (from, to) in [(next, count), (0, next)] {
            let mut i = from;
            while let Some((at, got)) = self.free_run(i, to, left) {
                i = at + got;
                if let Some((s, l)) = skip.filter(|&(s, l)| at < s + l && at + got > s) {
                    // Taken above, and all of that run (`last` is before it).
                    i = s + l;
                    continue;
                }
                push_run(&mut picks, at + 2, got);
                left -= got;
                if left == 0 {
                    return Ok(picks);
                }
            }
        }
        Err(VfsError::NoSpace) // `free` was wrong
    }
}

/// What `ExFatFileSystem::load_dir` read: the entries before the end mark.
struct Listing {
    raw: Vec<u8>,
}

impl Listing {
    fn len(&self) -> usize {
        self.raw.len() / ENTRY
    }

    /// The entry sets of files and directories: (first entry, entries).
    fn sets(&self) -> impl Iterator<Item = (usize, usize)> + '_ {
        let mut i = 0;
        core::iter::from_fn(move || {
            while i < self.len() {
                let at = i;
                if self.raw[at * ENTRY] == ENTRY_FILE {
                    let n = 1 + self.raw[at * ENTRY + 1] as usize;
                    // Its secondaries must all be there.
                    if at + n <= self.len() && (1..n).all(|k| self.raw[(at + k) * ENTRY] & 0xC0 == 0xC0) {
                        i += n;
                        return Some((at, n));
                    }
                }
                i += 1;
            }
            None
        })
    }

    fn set(&self, at: usize, n: usize) -> &[u8] {
        &self.raw[at * ENTRY..(at + n) * ENTRY]
    }
}

/// Where a new entry set goes in a directory.
struct Room {
    at: usize,
    /// Clusters the directory needs more.
    grow: u32,
    /// The set reaches past the old end mark: what follows it must be one.
    ends: bool,
}

// -----| reading |-----

impl ExFatFileSystem {
    fn cluster_bytes(&self) -> u64 {
        self.cluster_sectors as u64 * SECTOR as u64
    }

    fn clusters_for(&self, bytes: u64) -> Result<u32, VfsError> {
        u32::try_from(bytes.div_ceil(self.cluster_bytes())).map_err(|_| VfsError::NoSpace)
    }

    fn cluster_lba(&self, cluster: u32) -> u64 {
        self.heap_lba + (cluster - 2) as u64 * self.cluster_sectors as u64
    }

    fn valid_cluster(&self, c: u32) -> bool {
        c >= 2 && c - 2 < self.cluster_count
    }

    fn read_sector(&self, dev: &dyn BlockDevice, lba: u64) -> Result<[u8; SECTOR], VfsError> {
        let mut b = [0u8; SECTOR];
        if dev.read_sectors(lba, 1, b.as_mut_ptr() as u64) { Ok(b) } else { Err(VfsError::ReadError) }
    }

    /// Follow the FAT from `first` to the end of the chain.
    fn walk(&self, dev: &dyn BlockDevice, first: u32) -> Result<Vec<Run>, VfsError> {
        let mut runs = Vec::new();
        let mut c = first;
        let mut have = None;
        let mut sector = [0u8; SECTOR];
        for _ in 0..self.cluster_count {
            if !self.valid_cluster(c) {
                return Err(VfsError::ReadError);
            }
            push_run(&mut runs, c, 1);
            let lba = self.fat_lba + c as u64 * 4 / SECTOR as u64;
            if have != Some(lba) {
                sector = self.read_sector(dev, lba)?;
                have = Some(lba);
            }
            c = le32(&sector, c as usize * 4 % SECTOR);
            if c == FAT_END {
                return Ok(runs);
            }
        }
        Err(VfsError::ReadError) // a loop
    }

    fn root(&self) -> Node {
        Node {
            name: String::new(),
            set: Vec::new(),
            slots: Vec::new(),
            attr: ATTR_DIRECTORY,
            first: self.root_cluster,
            len: 0,
            valid: 0,
            contiguous: false,
            mtime: 0,
            runs: None,
            sound: true,
            checked: false,
            touched: false,
            dead: false,
        }
    }

    /// Find `n`'s clusters, if that hasn't been done.
    fn need_runs(&self, dev: &dyn BlockDevice, n: &mut Node) -> Result<(), VfsError> {
        if n.runs.is_some() {
            return Ok(());
        }
        let runs = if n.set.is_empty() {
            // The root's length is its chain's.
            let runs = self.walk(dev, n.first)?;
            n.len = cluster_total(&runs) as u64 * self.cluster_bytes();
            n.valid = n.len;
            runs
        } else {
            let need = self.clusters_for(n.len).map_err(|_| VfsError::ReadError)?;
            if need == 0 {
                n.sound &= n.first == 0;
                Vec::new()
            } else if n.contiguous {
                if !self.valid_cluster(n.first) || need > self.cluster_count - (n.first - 2) {
                    return Err(VfsError::ReadError);
                }
                alloc::vec![Run { at: 0, start: n.first, len: need }]
            } else {
                let runs = self.walk(dev, n.first)?;
                match cluster_total(&runs) {
                    have if have < need => return Err(VfsError::ReadError),
                    have => n.sound &= have == need,
                }
                runs
            }
        };
        n.runs = Some(runs);
        Ok(())
    }

    /// Where byte `off` of `n` is, and how many bytes follow it in one piece
    /// (at most `want`).
    fn span(&self, n: &Node, off: u64, want: u64) -> Option<(u64, u64)> {
        let runs = n.runs.as_deref()?;
        let cb = self.cluster_bytes();
        let k = u32::try_from(off / cb).ok()?;
        let r = runs.get(runs.partition_point(|r| r.at + r.len <= k))?;
        let into = off - r.at as u64 * cb;
        Some((self.cluster_lba(r.start) + into / SECTOR as u64, (r.len as u64 * cb - into).min(want)))
    }

    /// Read what the clusters hold, wherever ValidDataLength is.
    fn read_raw(&self, dev: &dyn BlockDevice, n: &Node, mut off: u64, buf: &mut [u8]) -> Result<(), VfsError> {
        let mut done = 0;
        while done < buf.len() {
            let (lba, run) = self.span(n, off, (buf.len() - done) as u64).ok_or(VfsError::ReadError)?;
            let inside = off as usize % SECTOR;
            let took = if inside != 0 || run < SECTOR as u64 {
                let took = (run as usize).min(SECTOR - inside);
                let s = self.read_sector(dev, lba)?;
                buf[done..done + took].copy_from_slice(&s[inside..inside + took]);
                took
            } else {
                let sectors = (run / SECTOR as u64).min(1 << 16) as usize;
                if !dev.read_sectors(lba, sectors as u32, buf[done..].as_mut_ptr() as u64) {
                    return Err(VfsError::ReadError);
                }
                sectors * SECTOR
            };
            done += took;
            off += took as u64;
        }
        Ok(())
    }

    /// Read a file: `buf` lies inside its length.
    fn read_data(&self, dev: &dyn BlockDevice, n: &mut Node, off: u64, buf: &mut [u8]) -> Result<(), VfsError> {
        self.need_runs(dev, n)?;
        let written = n.valid.saturating_sub(off).min(buf.len() as u64) as usize;
        self.read_raw(dev, n, off, &mut buf[..written])?;
        buf[written..].fill(0);
        Ok(())
    }

    /// Read all of a file (or a table) of `n.len` bytes.
    fn read_whole(&self, dev: &dyn BlockDevice, n: &mut Node) -> Result<Vec<u8>, VfsError> {
        // Before making room for it: a length its clusters can't hold stops here.
        self.need_runs(dev, n)?;
        let len = usize::try_from(n.len).map_err(|_| VfsError::ReadError)?;
        let mut data = Vec::new();
        data.try_reserve_exact(len).map_err(|_| VfsError::ReadError)?;
        data.resize(len, 0);
        self.read_data(dev, n, 0, &mut data)?;
        Ok(data)
    }

    // -----| directories |-----

    /// A directory's entries, up to the end mark.
    fn load_dir(&self, dev: &dyn BlockDevice, dir: &mut Node) -> Result<Listing, VfsError> {
        self.need_runs(dev, dir)?;
        if dir.len > MAX_DIRECTORY || dir.len % ENTRY as u64 != 0 {
            return Err(VfsError::ReadError);
        }
        let mut raw: Vec<u8> = Vec::new();
        while (raw.len() as u64) < dir.len {
            let had = raw.len();
            let piece = (dir.len - had as u64).min(DIR_PIECE as u64) as usize;
            raw.try_reserve(piece).map_err(|_| VfsError::ReadError)?;
            raw.resize(had + piece, 0);
            self.read_raw(dev, dir, had as u64, &mut raw[had..])?;
            if let Some(k) = raw[had..].chunks_exact(ENTRY).position(|e| e[0] == ENTRY_END) {
                raw.truncate(had + k * ENTRY);
                break;
            }
        }
        Ok(Listing { raw })
    }

    /// Where entry `i` of `dir` is on the device, in 32-byte units.
    fn slot(&self, dir: &Node, i: usize) -> Option<u64> {
        let off = (i * ENTRY) as u64;
        let (lba, _) = self.span(dir, off, 1)?;
        Some(lba * ENTRIES_PER_SECTOR + off / ENTRY as u64 % ENTRIES_PER_SECTOR)
    }

    fn lookup(&self, dev: &dyn BlockDevice, upcase: &[u16], dir: &mut Node, name: &str) -> Result<Option<Node>, VfsError> {
        let list = self.load_dir(dev, dir)?;
        let units = name.encode_utf16().count();
        for (at, n) in list.sets() {
            let set = list.set(at, n);
            if n < 3 || set[ENTRY + 3] as usize != units {
                continue;
            }
            let Some(mut node) = Node::parse(set) else { continue };
            if same_name(upcase, &node.name, name) {
                node.slots = (at..at + n).map(|i| self.slot(dir, i)).collect::<Option<_>>().ok_or(VfsError::ReadError)?;
                return Ok(Some(node));
            }
        }
        Ok(None)
    }

    /// The directory at `path`, and the entry sets on the way to it (each by
    /// its first slot).
    fn resolve_dir(&self, dev: &dyn BlockDevice, upcase: &[u16], path: &str) -> Result<(Node, Vec<u64>), VfsError> {
        let mut dir = self.root();
        let mut trail = Vec::new();
        for part in path.split('/').filter(|s| !s.is_empty()) {
            let next = self.lookup(dev, upcase, &mut dir, part)?.ok_or(VfsError::FileNotFound)?;
            if !next.is_dir() {
                return Err(VfsError::NotADirectory);
            }
            trail.push(next.slots[0]);
            dir = next;
        }
        Ok((dir, trail))
    }

    /// The directory holding `path`, the way there, and the last name.
    fn resolve_parent<'a>(&self, dev: &dyn BlockDevice, upcase: &[u16], path: &'a str) -> Result<(Node, Vec<u64>, &'a str), VfsError> {
        let path = path.trim_end_matches('/');
        let (dir, name) = path.rsplit_once('/').unwrap_or(("", path));
        if name.is_empty() {
            return Err(VfsError::IsDirectory); // the root
        }
        let (dir, trail) = self.resolve_dir(dev, upcase, dir)?;
        Ok((dir, trail, name))
    }

    /// The file or directory at `path` (not the root).
    fn find(&self, dev: &dyn BlockDevice, upcase: &[u16], path: &str) -> Result<Node, VfsError> {
        let (mut dir, _, name) = self.resolve_parent(dev, upcase, path)?;
        self.lookup(dev, upcase, &mut dir, name)?.ok_or(VfsError::FileNotFound)
    }

    // -----| the bitmap and the up-case table |-----

    /// The root directory's one critical entry of type `kind`: a node over
    /// its clusters, and its checksum field.
    fn table(&self, dev: &dyn BlockDevice, kind: u8) -> Result<(Node, u32), VfsError> {
        let mut root = self.root();
        let list = self.load_dir(dev, &mut root)?;
        let mut found = list.raw.chunks_exact(ENTRY).filter(|e| e[0] == kind);
        let e = found.next().ok_or(VfsError::ReadError)?;
        if found.next().is_some() {
            return Err(VfsError::ReadError);
        }
        // Always a FAT chain: these entries have no NoFatChain.
        let mut n = self.root();
        n.first = le32(e, 20);
        n.runs = Some(self.walk(dev, n.first)?);
        n.len = le64(e, 24);
        n.valid = n.len;
        if n.len > n.count() as u64 * self.cluster_bytes() {
            return Err(VfsError::ReadError);
        }
        Ok((n, le32(e, 4)))
    }

    fn read_upcase(&self, dev: &dyn BlockDevice) -> Result<Vec<u16>, VfsError> {
        let (mut n, sum) = self.table(dev, ENTRY_UPCASE_TABLE)?;
        if n.len > 2 * 0x1_0000 || n.len % 2 != 0 {
            return Err(VfsError::ReadError);
        }
        let raw = self.read_whole(dev, &mut n)?;
        if raw.iter().fold(0u32, |s, &b| s.rotate_right(1).wrapping_add(b as u32)) != sum {
            return Err(VfsError::ReadError);
        }
        // Compressed: 0xFFFF and a count stand for that many characters
        // that are their own upper case.
        let mut table: Vec<u16> = Vec::with_capacity(0x1_0000);
        let mut units = raw.chunks_exact(2).map(|b| le16(b, 0));
        while let Some(u) = units.next() {
            match u {
                0xFFFF if table.len() < 0xFFFF => {
                    for _ in 0..units.next().ok_or(VfsError::ReadError)? {
                        table.push(table.len() as u16);
                    }
                }
                _ => table.push(u),
            }
            if table.len() > 0x1_0000 {
                return Err(VfsError::ReadError);
            }
        }
        while table.len() < 0x1_0000 {
            table.push(table.len() as u16);
        }
        Ok(table)
    }

    /// The volume lock, with the up-case table read.
    fn lock(&self, dev: &dyn BlockDevice) -> spin::MutexGuard<'_, State> {
        let mut st = self.state.lock();
        if st.upcase.is_none() {
            st.upcase = Some(self.read_upcase(dev).unwrap_or_else(|_| {
                crate::serial_println!("[EXFAT] the up-case table can't be read: names match ignoring ASCII case only");
                Vec::new()
            }));
        }
        st
    }
}

impl State {
    /// The parts, for a change: the up-case table, the open files, the writer.
    fn parts(&mut self) -> Result<(&[u16], &mut Vec<Arc<Mutex<Node>>>, &mut Writer), VfsError> {
        let w = self.writer.as_mut().ok_or(VfsError::ReadOnly)?;
        if w.failed {
            return Err(VfsError::WriteError);
        }
        Ok((self.upcase.as_deref().unwrap_or(&[]), &mut self.open, w))
    }

    fn upcase(&self) -> &[u16] {
        self.upcase.as_deref().unwrap_or(&[])
    }
}

/// `node` as the open file it is, if it is one.
fn shared(open: &[Arc<Mutex<Node>>], node: Node) -> Arc<Mutex<Node>> {
    let same = open.iter().find(|a| {
        let n = a.lock();
        !n.dead && n.slots.first() == node.slots.first()
    });
    match same {
        Some(a) => a.clone(),
        None => Arc::new(Mutex::new(node)),
    }
}

// =====================================================================
// -----| writing |-----
// =====================================================================
//
// `put` is the only way to the disk, and every function here that has begun
// to change something reports an error through `Writer::failed` as well (put
// and `fetch` do it themselves). What can be refused cleanly (no space, a bad
// name, a damaged file) is checked before the first `put`.

/// A structure that isn't what it was a moment ago.
fn broken(w: &mut Writer) -> VfsError {
    w.failed = true;
    VfsError::WriteError
}

impl ExFatFileSystem {
    fn put(&self, w: &mut Writer, dev: &dyn BlockDevice, lba: u64, data: &[u8]) -> Result<(), VfsError> {
        if w.failed {
            return Err(VfsError::WriteError);
        }
        w.last_write_ms = crate::arch::time::now_ms();
        if !w.dirty {
            w.dirty = true;
            if !self.write_flags(dev, true, None) || !dev.sync() {
                crate::serial_println!("[EXFAT] couldn't mark the volume as being written to");
                return Err(broken(w));
            }
        }
        if !dev.write_sectors(lba, (data.len() / SECTOR) as u32, data.as_ptr() as u64) {
            crate::serial_println!("[EXFAT] writing at {} failed: the volume stays marked for checking", lba);
            return Err(broken(w));
        }
        Ok(())
    }

    /// Read a sector in the middle of a change.
    fn fetch(&self, w: &mut Writer, dev: &dyn BlockDevice, lba: u64) -> Result<[u8; SECTOR], VfsError> {
        self.read_sector(dev, lba).map_err(|_| broken(w))
    }

    /// Set or clear VolumeDirty (in the main boot sector only: the backup's
    /// flags are stale by definition).
    fn write_flags(&self, dev: &dyn BlockDevice, dirty: bool, percent: Option<u8>) -> bool {
        let Ok(mut s) = self.read_sector(dev, 0) else { return false };
        let flags = le16(&s, VOLUME_FLAGS) & !FLAG_VOLUME_DIRTY | if dirty { FLAG_VOLUME_DIRTY } else { 0 };
        s[VOLUME_FLAGS..VOLUME_FLAGS + 2].copy_from_slice(&flags.to_le_bytes());
        if let Some(p) = percent {
            s[PERCENT_IN_USE] = p;
        }
        dev.write_sectors(0, 1, s.as_ptr() as u64)
    }

    // -----| clusters |-----

    /// Mark `runs` used or free, here and on the disk.
    fn mark(&self, w: &mut Writer, dev: &dyn BlockDevice, runs: &[Run], used: bool) -> Result<(), VfsError> {
        for r in runs {
            let (from, to) = (r.start - 2, r.start - 2 + r.len);
            for i in from..to {
                if w.used(i) == used {
                    // Another file's, or nobody's: the bitmap can't be trusted.
                    crate::serial_println!("[EXFAT] cluster {} was already {}", i + 2, if used { "in use" } else { "free" });
                    return Err(broken(w));
                }
                w.bitmap[i as usize / 8] ^= 1 << (i % 8);
            }
            if used { w.free -= r.len } else { w.free += r.len }
            let mut s = from as usize / 8 / SECTOR;
            let end = (to as usize - 1) / 8 / SECTOR + 1;
            while s < end {
                let (lba, n) = self.bitmap_span(w, s, end - s).ok_or_else(|| broken(w))?;
                let bytes = w.bitmap[s * SECTOR..(s + n) * SECTOR].to_vec();
                self.put(w, dev, lba, &bytes)?;
                s += n;
            }
        }
        if let (true, Some(l)) = (used, runs.last()) {
            w.next = l.start - 2 + l.len;
        }
        Ok(())
    }

    /// Where the bitmap's sector `s` is, and how many follow it in one piece.
    fn bitmap_span(&self, w: &Writer, s: usize, want: usize) -> Option<(u64, usize)> {
        let k = (s / self.cluster_sectors as usize) as u32;
        let r = w.bitmap_runs.get(w.bitmap_runs.partition_point(|r| r.at + r.len <= k))?;
        let into = s - r.at as usize * self.cluster_sectors as usize;
        let room = r.len as usize * self.cluster_sectors as usize - into;
        Some((self.cluster_lba(r.start) + into as u64, room.min(want)))
    }

    /// Link the clusters of `runs` in the FAT, in order, ending the chain.
    fn link(&self, w: &mut Writer, dev: &dyn BlockDevice, runs: &[Run]) -> Result<(), VfsError> {
        // FAT sectors `at..` being changed.
        let mut at = 0u64;
        let mut buf: Vec<u8> = Vec::new();
        for (k, r) in runs.iter().enumerate() {
            for j in 0..r.len {
                let c = r.start + j;
                let next = if j + 1 < r.len { c + 1 } else { runs.get(k + 1).map_or(FAT_END, |n| n.start) };
                let sector = c as u64 * 4 / SECTOR as u64;
                if buf.is_empty() || sector < at || sector >= at + (buf.len() / SECTOR) as u64 {
                    if !buf.is_empty() {
                        self.put(w, dev, self.fat_lba + at, &buf)?;
                    }
                    // This sector and those the rest of this run reaches.
                    let last = (r.start + r.len - 1) as u64 * 4 / SECTOR as u64;
                    let n = (last - sector + 1).min(FAT_BATCH) as usize;
                    at = sector;
                    buf.clear();
                    buf.resize(n * SECTOR, 0);
                    if !dev.read_sectors(self.fat_lba + at, n as u32, buf.as_mut_ptr() as u64) {
                        return Err(broken(w));
                    }
                }
                let o = c as usize * 4 - at as usize * SECTOR;
                buf[o..o + 4].copy_from_slice(&next.to_le_bytes());
            }
        }
        if !buf.is_empty() {
            self.put(w, dev, self.fat_lba + at, &buf)?;
        }
        Ok(())
    }

    /// One FAT entry.
    fn set_link(&self, w: &mut Writer, dev: &dyn BlockDevice, cluster: u32, next: u32) -> Result<(), VfsError> {
        let lba = self.fat_lba + cluster as u64 * 4 / SECTOR as u64;
        let mut s = self.fetch(w, dev, lba)?;
        let o = cluster as usize * 4 % SECTOR;
        s[o..o + 4].copy_from_slice(&next.to_le_bytes());
        self.put(w, dev, lba, &s)
    }

    /// Give `n` `extra` more clusters, zeroed if it is a directory. NoSpace
    /// changes nothing. The entry set isn't written: that comes last.
    fn grow(&self, w: &mut Writer, dev: &dyn BlockDevice, n: &mut Node, extra: u32) -> Result<(), VfsError> {
        if extra == 0 {
            return Ok(());
        }
        let runs = n.runs.as_mut().ok_or(VfsError::WriteError)?;
        let have = cluster_total(runs);
        let last = runs.last().map(|l| l.start + l.len - 1);
        let picks = w.choose(self.cluster_count, extra, last)?;
        self.mark(w, dev, &picks, true)?;
        if n.attr & ATTR_DIRECTORY != 0 {
            let zeros = alloc::vec![0u8; (self.cluster_bytes() as usize).min(1 << 16)];
            for r in &picks {
                let (mut lba, end) = (self.cluster_lba(r.start), self.cluster_lba(r.start + r.len));
                while lba < end {
                    let k = (zeros.len() / SECTOR).min((end - lba) as usize);
                    self.put(w, dev, lba, &zeros[..k * SECTOR])?;
                    lba += k as u64;
                }
            }
        }
        let was_contiguous = n.contiguous || have == 0;
        for r in &picks {
            push_run(runs, r.start, r.len);
        }
        if was_contiguous && runs.len() == 1 {
            n.contiguous = true;
        } else if was_contiguous {
            // Its clusters weren't linked until now.
            self.link(w, dev, runs)?;
            n.contiguous = false;
        } else {
            self.link(w, dev, &picks)?;
            self.set_link(w, dev, last.unwrap_or(0), picks[0].start)?;
        }
        n.first = runs[0].start;
        Ok(())
    }

    /// Write `n` with only its first `keep` clusters (its lengths are set
    /// already), then give back the rest.
    fn shrink(&self, w: &mut Writer, dev: &dyn BlockDevice, n: &mut Node, keep: u32, mtime: Option<i64>) -> Result<(), VfsError> {
        let runs = n.runs.as_mut().ok_or(VfsError::WriteError)?;
        let cut = split_runs(runs, keep);
        let last = runs.last().map(|l| l.start + l.len - 1);
        if keep == 0 {
            n.first = 0;
            n.contiguous = false;
        }
        self.commit(w, dev, n, mtime)?;
        if let (false, Some(last), false) = (n.contiguous, last, cut.is_empty()) {
            self.set_link(w, dev, last, FAT_END)?;
        }
        self.mark(w, dev, &cut, false)
    }

    // -----| data |-----

    /// Write into the clusters `n` has.
    fn write_raw(&self, w: &mut Writer, dev: &dyn BlockDevice, n: &Node, mut off: u64, mut data: &[u8]) -> Result<(), VfsError> {
        while !data.is_empty() {
            let (lba, run) = self.span(n, off, data.len() as u64).ok_or_else(|| broken(w))?;
            let inside = off as usize % SECTOR;
            let took = if inside != 0 || run < SECTOR as u64 {
                let took = (run as usize).min(SECTOR - inside);
                let mut s = self.fetch(w, dev, lba)?;
                s[inside..inside + took].copy_from_slice(&data[..took]);
                self.put(w, dev, lba, &s)?;
                took
            } else {
                let took = (run / SECTOR as u64).min(1 << 16) as usize * SECTOR;
                self.put(w, dev, lba, &data[..took])?;
                took
            };
            off += took as u64;
            data = &data[took..];
        }
        Ok(())
    }

    fn write_zeros(&self, w: &mut Writer, dev: &dyn BlockDevice, n: &Node, mut from: u64, to: u64) -> Result<(), VfsError> {
        if from >= to {
            return Ok(());
        }
        let zeros = alloc::vec![0u8; (to - from).min(1 << 16) as usize];
        while from < to {
            // To a sector boundary first, so the rest goes in whole sectors.
            let k = ((1 << 16) - from % SECTOR as u64).min(to - from);
            self.write_raw(w, dev, n, from, &zeros[..k as usize])?;
            from += k;
        }
        Ok(())
    }

    // -----| entry sets |-----

    /// Write entries to their places.
    fn write_slots(&self, w: &mut Writer, dev: &dyn BlockDevice, slots: &[u64], set: &[u8]) -> Result<(), VfsError> {
        let mut i = 0;
        while i < slots.len() {
            let lba = slots[i] / ENTRIES_PER_SECTOR;
            let mut s = self.fetch(w, dev, lba)?;
            while i < slots.len() && slots[i] / ENTRIES_PER_SECTOR == lba {
                let o = (slots[i] % ENTRIES_PER_SECTOR) as usize * ENTRY;
                s[o..o + ENTRY].copy_from_slice(&set[i * ENTRY..(i + 1) * ENTRY]);
                i += 1;
            }
            self.put(w, dev, lba, &s)?;
        }
        Ok(())
    }

    /// Write `n`'s entry set as its fields have it (the root has none).
    fn commit(&self, w: &mut Writer, dev: &dyn BlockDevice, n: &mut Node, mtime: Option<i64>) -> Result<(), VfsError> {
        if n.slots.is_empty() {
            return Ok(());
        }
        n.encode(mtime);
        if mtime.is_some() {
            n.touched = false;
        }
        self.write_slots(w, dev, &n.slots, &n.set)
    }

    /// Take an entry set out of its directory.
    fn erase(&self, w: &mut Writer, dev: &dyn BlockDevice, slots: &[u64], set: &[u8]) -> Result<(), VfsError> {
        let mut gone = set.to_vec();
        for e in gone.chunks_exact_mut(ENTRY) {
            e[0] &= !IN_USE;
        }
        self.write_slots(w, dev, slots, &gone)
    }

    /// Where `n` more entries fit in `dir`: the first unused ones there are
    /// enough of, or at the end.
    fn room(&self, dev: &dyn BlockDevice, w: &Writer, dir: &mut Node, n: usize) -> Result<Room, VfsError> {
        self.changeable(dev, w, dir)?;
        let list = self.load_dir(dev, dir)?;
        let mut free = 0;
        for i in 0..list.len() {
            if list.raw[i * ENTRY] & IN_USE != 0 {
                free = 0;
                continue;
            }
            free += 1;
            if free == n {
                return Ok(Room { at: i + 1 - n, grow: 0, ends: false });
            }
        }
        let at = list.len() - free;
        let bytes = ((at + n) * ENTRY) as u64;
        if bytes > MAX_DIRECTORY {
            return Err(VfsError::NoSpace);
        }
        let need = self.clusters_for(bytes)?;
        Ok(Room { at, grow: need.saturating_sub(dir.count()), ends: true })
    }

    /// Put `set` into `dir` at `room`. Returns where its entries are.
    fn insert(&self, w: &mut Writer, dev: &dyn BlockDevice, dir: &mut Node, room: &Room, set: &[u8]) -> Result<Vec<u64>, VfsError> {
        if room.grow > 0 {
            self.grow(w, dev, dir, room.grow)?;
            dir.len = dir.count() as u64 * self.cluster_bytes();
            dir.valid = dir.len;
            self.commit(w, dev, dir, None)?;
        }
        let n = set.len() / ENTRY;
        let after = room.at + n;
        if room.ends && ((after * ENTRY) as u64) < dir.len {
            // The new end mark, before the old one is overwritten.
            let slot = self.slot(dir, after).ok_or_else(|| broken(w))?;
            let (lba, o) = (slot / ENTRIES_PER_SECTOR, (slot % ENTRIES_PER_SECTOR) as usize * ENTRY);
            let mut s = self.fetch(w, dev, lba)?;
            if s[o] != ENTRY_END {
                s[o..o + ENTRY].fill(0);
                self.put(w, dev, lba, &s)?;
            }
        }
        let slots: Vec<u64> = (room.at..after).map(|i| self.slot(dir, i)).collect::<Option<_>>().ok_or_else(|| broken(w))?;
        self.write_slots(w, dev, &slots, set)?;
        Ok(slots)
    }

    /// Whether `n` may be changed: its entry set and chain are sound, and
    /// the bitmap has all its clusters in use. Loads its clusters.
    fn changeable(&self, dev: &dyn BlockDevice, w: &Writer, n: &mut Node) -> Result<(), VfsError> {
        self.need_runs(dev, n)?;
        if !n.checked {
            let marked = n.runs.iter().flatten().all(|r| (r.start..r.start + r.len).all(|c| w.used(c - 2)));
            n.sound &= marked;
            n.checked = true;
        }
        if !n.sound {
            crate::serial_println!("[EXFAT] '{}' is damaged: not changed", n.name);
            return Err(VfsError::WriteError);
        }
        Ok(())
    }

    /// A new entry set, for the clusters `n` has.
    fn new_set(&self, upcase: &[u16], units: &[u16], n: &mut Node) {
        let t = now();
        let mut set = [0u8; 2 * ENTRY];
        set[0] = ENTRY_FILE;
        let (stamp, tens) = stamp_of(t);
        set[8..12].copy_from_slice(&stamp.to_le_bytes()); // created
        set[20] = tens;
        set[22] = UTC;
        set[ENTRY] = ENTRY_STREAM;
        n.set = renamed_set(&set, units, upcase);
        n.encode(Some(t));
    }

    /// Fill a file (`n` has no more clusters than `data` needs, or none).
    fn fill(&self, w: &mut Writer, dev: &dyn BlockDevice, n: &mut Node, data: &[u8]) -> Result<(), VfsError> {
        let need = self.clusters_for(data.len() as u64)?;
        self.grow(w, dev, n, need.saturating_sub(n.count()))?;
        self.write_raw(w, dev, n, 0, data)?;
        n.len = data.len() as u64;
        n.valid = n.len;
        Ok(())
    }

    // -----| turning writing on |-----

    /// Check the volume and read its bitmap.
    fn check_writable(&self, dev: &dyn BlockDevice, upcase: &[u16], device_sectors: u64) -> Result<Writer, &'static str> {
        const UNREADABLE: &str = "it can't be read";
        const DAMAGED: &str = "its structures don't agree: check it with chkdsk or fsck.exfat first";

        let boot = self.read_sector(dev, 0).map_err(|_| UNREADABLE)?;
        match Self::from_boot(&boot) {
            Some(b) if b.serial == self.serial && b.cluster_count == self.cluster_count && b.heap_lba == self.heap_lba && b.root_cluster == self.root_cluster => {}
            _ => return Err("it isn't the volume that was mounted"),
        }
        // The checksum of the first 11 sectors fills the twelfth.
        let sector = self.sector_units as usize * SECTOR;
        let mut region = alloc::vec![0u8; 12 * sector];
        if !dev.read_sectors(0, 12 * self.sector_units, region.as_mut_ptr() as u64) {
            return Err(UNREADABLE);
        }
        let sum = region[..11 * sector]
            .iter()
            .enumerate()
            .filter(|(i, _)| !matches!(*i, 106 | 107 | 112))
            .fold(0u32, |s, (_, &b)| s.rotate_right(1).wrapping_add(b as u32));
        if region[11 * sector..].chunks_exact(4).any(|c| le32(c, 0) != sum) {
            return Err("its boot region is damaged");
        }
        if boot[110] != 1 {
            return Err("it has two FATs (TexFAT), which VEILOS only reads");
        }
        let flags = le16(&boot, VOLUME_FLAGS);
        if flags & FLAG_MEDIA_FAILURE != 0 {
            return Err("it is marked as failing");
        }
        if flags & FLAG_VOLUME_DIRTY != 0 {
            return Err("it wasn't removed safely: check it with chkdsk or fsck.exfat first");
        }
        if self.volume_sectors > device_sectors {
            return Err("it is larger than its partition");
        }
        if upcase.is_empty() {
            return Err("its up-case table is damaged");
        }

        let (mut table, _) = self.table(dev, ENTRY_ALLOC_BITMAP).map_err(|_| DAMAGED)?;
        if table.len != (self.cluster_count as u64).div_ceil(8) {
            return Err(DAMAGED);
        }
        let mut bitmap = self.read_whole(dev, &mut table).map_err(|_| UNREADABLE)?;
        // To whole sectors, with what the disk has after the bitmap.
        let used_len = bitmap.len();
        bitmap.resize(used_len.next_multiple_of(SECTOR), 0);
        self.read_raw(dev, &table, used_len as u64, &mut bitmap[used_len..]).map_err(|_| UNREADABLE)?;

        let mut w = Writer {
            bitmap,
            bitmap_runs: Vec::new(),
            free: 0,
            next: 0,
            dirty: false,
            last_write_ms: 0,
            failed: false,
        };
        w.free = (0..self.cluster_count).filter(|&i| !w.used(i)).count() as u32;
        // The system's own clusters must be marked, or a file could get them.
        let (upcase_table, _) = self.table(dev, ENTRY_UPCASE_TABLE).map_err(|_| DAMAGED)?;
        let mut root = self.root();
        self.need_runs(dev, &mut root).map_err(|_| DAMAGED)?;
        for n in [&table, &upcase_table, &root] {
            if n.runs.iter().flatten().any(|r| (r.start..r.start + r.len).any(|c| !w.used(c - 2))) {
                return Err(DAMAGED);
            }
        }
        w.bitmap_runs = table.runs.unwrap_or_default();
        Ok(w)
    }

    /// An open file from before writing was turned on (again): its entry set
    /// must still be what it was.
    fn recheck_open(&self, dev: &dyn BlockDevice, n: &mut Node) {
        let same = n.slots.iter().zip(n.set.chunks_exact(ENTRY)).all(|(&slot, e)| {
            let o = (slot % ENTRIES_PER_SECTOR) as usize * ENTRY;
            self.read_sector(dev, slot / ENTRIES_PER_SECTOR).is_ok_and(|s| s[o..o + ENTRY] == *e)
        });
        n.dead |= !same;
        n.runs = None;
        n.checked = false;
    }

    /// Clear VolumeDirty. False if it couldn't be.
    fn settle_writer(&self, w: &mut Writer, dev: &dyn BlockDevice) -> bool {
        if w.failed {
            return false;
        }
        if !w.dirty {
            return true;
        }
        let percent = ((self.cluster_count - w.free) as u64 * 100 / self.cluster_count as u64) as u8;
        if !dev.sync() || !self.write_flags(dev, false, Some(percent)) || !dev.sync() {
            w.failed = true;
            return false;
        }
        w.dirty = false;
        true
    }

    // -----| detection |-----

    /// The volume a boot sector describes, if it is exFAT and adds up. Its
    /// numbers come from whoever made the stick, so none is trusted.
    fn from_boot(b: &[u8; SECTOR]) -> Option<ExFatFileSystem> {
        if &b[3..11] != b"EXFAT   " || le16(b, 510) != 0xAA55 || b[11..64].iter().any(|&x| x != 0) {
            return None;
        }
        let (sector_shift, cluster_shift, fats) = (b[108], b[109], b[110]);
        if !(9..=12).contains(&sector_shift) || cluster_shift > 25 - sector_shift || !matches!(fats, 1 | 2) {
            return None;
        }
        let units = 1u32 << (sector_shift - 9);
        let at = |o: usize| le32(b, o) as u64 * units as u64;
        let volume_sectors = le64(b, 72).checked_mul(units as u64)?;
        let (fat_offset, fat_length, heap_lba) = (at(80), at(84), at(88));
        let (cluster_count, root_cluster) = (le32(b, 92), le32(b, 96));
        let cluster_sectors = units << cluster_shift;
        // Clusters are numbered from 2; the last few numbers mean other things.
        if cluster_count == 0 || cluster_count > 0xFFFF_FFF5 || root_cluster < 2 || root_cluster - 2 >= cluster_count {
            return None;
        }
        let fats_end = fat_offset + fat_length * fats as u64;
        if fat_offset < 24 * units as u64
            || fat_length * (SECTOR as u64) < (cluster_count as u64 + 2) * 4
            || heap_lba < fats_end
            || heap_lba + cluster_count as u64 * cluster_sectors as u64 > volume_sectors
        {
            return None;
        }
        let second = fats == 2 && le16(b, VOLUME_FLAGS) & FLAG_ACTIVE_FAT != 0;
        Some(ExFatFileSystem {
            cluster_sectors,
            fat_lba: fat_offset + if second { fat_length } else { 0 },
            heap_lba,
            volume_sectors,
            sector_units: units,
            cluster_count,
            root_cluster,
            serial: le32(b, 100),
            state: Mutex::new(State { upcase: None, open: Vec::new(), writer: None }),
        })
    }
}

// =====================================================================
// -----| FileSystem trait implementation |-----
// =====================================================================

/// An open file's node, which `open_file` put in its `FileState`.
fn node_of(f: &FileState) -> Result<Arc<Mutex<Node>>, VfsError> {
    f.private.as_ref().and_then(|p| p.downcast_ref::<Arc<Mutex<Node>>>()).cloned().ok_or(VfsError::GenericError)
}

/// Bring a handle's own copies up to date.
fn refresh(f: &mut FileState, n: &Node) {
    f.size = n.len;
    f.mtime = n.mtime;
    f.first = n.first;
}

impl FileSystem for ExFatFileSystem {
    fn total_bytes(&self) -> Option<u64> {
        Some(self.cluster_count as u64 * self.cluster_bytes())
    }

    fn fs_name(&self) -> &'static str {
        "exFAT"
    }

    fn case_key(&self, dev: &dyn BlockDevice, path: &str) -> Option<String> {
        Some(folded(self.lock(dev).upcase(), path))
    }

    fn free_bytes(&self, _dev: &dyn BlockDevice) -> Option<u64> {
        let st = self.state.lock();
        st.writer.as_ref().map(|w| w.free as u64 * self.cluster_bytes())
    }

    fn list_dir(&self, dev: &dyn BlockDevice, path: &str) -> Result<Vec<DirEntry>, VfsError> {
        let st = self.lock(dev);
        let (mut dir, _) = self.resolve_dir(dev, st.upcase(), path)?;
        let list = self.load_dir(dev, &mut dir)?;
        Ok(list
            .sets()
            .filter_map(|(at, n)| Node::parse(list.set(at, n)))
            .map(|n| DirEntry {
                file_type: if n.is_dir() { FileType::Directory } else { FileType::File },
                size: if n.is_dir() { 0 } else { n.len },
                cluster: n.first,
                mtime: n.mtime,
                name: n.name,
            })
            .collect())
    }

    fn stat(&self, dev: &dyn BlockDevice, path: &str) -> Option<Stat> {
        if path.trim_end_matches('/').is_empty() {
            return Some(Stat { is_dir: true, size: 0, mtime: 0 });
        }
        let st = self.lock(dev);
        let n = self.find(dev, st.upcase(), path).ok()?;
        Some(Stat { is_dir: n.is_dir(), size: if n.is_dir() { 0 } else { n.len }, mtime: n.mtime })
    }

    fn read_file(&self, dev: &dyn BlockDevice, path: &str) -> Result<Vec<u8>, VfsError> {
        let st = self.lock(dev);
        let mut n = self.find(dev, st.upcase(), path)?;
        if n.is_dir() {
            return Err(VfsError::IsDirectory);
        }
        self.read_whole(dev, &mut n)
    }

    fn open_file(&self, dev: &dyn BlockDevice, path: &str) -> Result<FileState, VfsError> {
        let mut st = self.lock(dev);
        let n = self.find(dev, st.upcase(), path)?;
        if n.is_dir() {
            return Err(VfsError::IsDirectory);
        }
        // Forget the ones nobody has open any more.
        st.open.retain(|a| Arc::strong_count(a) > 1);
        let node = shared(&st.open, n);
        if !st.open.iter().any(|a| Arc::ptr_eq(a, &node)) {
            st.open.push(node.clone());
        }
        let mut f = FileState { path: String::from(path), ..FileState::default() };
        refresh(&mut f, &node.lock());
        f.private = Some(Box::new(node));
        Ok(f)
    }

    fn read_at(&self, dev: &dyn BlockDevice, f: &mut FileState, off: u64, buf: &mut [u8]) -> Result<usize, VfsError> {
        let node = node_of(f)?;
        let _st = self.state.lock();
        let mut n = node.lock();
        if n.dead {
            return Err(VfsError::FileNotFound);
        }
        refresh(f, &n);
        if off >= n.len {
            return Ok(0);
        }
        let total = (n.len - off).min(buf.len() as u64) as usize;
        self.read_data(dev, &mut n, off, &mut buf[..total])?;
        Ok(total)
    }

    fn write_at(&self, dev: &dyn BlockDevice, f: &mut FileState, off: u64, data: &[u8]) -> Result<(), VfsError> {
        if data.is_empty() {
            return Ok(());
        }
        let node = node_of(f)?;
        let mut st = self.lock(dev);
        let (_, _, w) = st.parts()?;
        let mut n = node.lock();
        if n.dead {
            return Err(VfsError::FileNotFound);
        }
        self.changeable(dev, w, &mut n)?;
        let end = off.checked_add(data.len() as u64).ok_or(VfsError::NoSpace)?;
        let extra = self.clusters_for(end.max(n.len))? - n.count();
        self.grow(w, dev, &mut n, extra)?;
        let valid = n.valid;
        self.write_zeros(w, dev, &n, valid, off)?;
        self.write_raw(w, dev, &n, off, data)?;
        if extra > 0 || end > valid {
            n.len = n.len.max(end);
            n.valid = valid.max(end);
            n.attr |= ATTR_ARCHIVE;
            self.commit(w, dev, &mut n, Some(now()))?;
        } else {
            n.touched = true;
        }
        refresh(f, &n);
        Ok(())
    }

    fn set_len(&self, dev: &dyn BlockDevice, f: &mut FileState, len: u64) -> Result<(), VfsError> {
        let node = node_of(f)?;
        let mut st = self.lock(dev);
        let (_, _, w) = st.parts()?;
        let mut n = node.lock();
        if n.dead {
            return Err(VfsError::FileNotFound);
        }
        if len != n.len {
            self.changeable(dev, w, &mut n)?;
            let need = self.clusters_for(len)?;
            let extra = need.saturating_sub(n.count());
            self.grow(w, dev, &mut n, extra)?;
            n.len = len;
            // Longer: the new part was never written, and reads as zeros.
            n.valid = n.valid.min(len);
            n.attr |= ATTR_ARCHIVE;
            self.shrink(w, dev, &mut n, need, Some(now()))?;
        }
        refresh(f, &n);
        Ok(())
    }

    fn sync(&self, dev: &dyn BlockDevice, f: &mut FileState) -> Result<(), VfsError> {
        let node = node_of(f)?;
        let mut st = self.lock(dev);
        let mut n = node.lock();
        if n.touched && !n.dead {
            let (_, _, w) = st.parts()?;
            n.attr |= ATTR_ARCHIVE;
            self.commit(w, dev, &mut n, Some(now()))?;
        }
        refresh(f, &n);
        Ok(())
    }

    fn set_mtime(&self, dev: &dyn BlockDevice, f: &mut FileState, mtime: i64) -> Result<(), VfsError> {
        let node = node_of(f)?;
        let mut st = self.lock(dev);
        let (_, _, w) = st.parts()?;
        let mut n = node.lock();
        if n.dead {
            return Err(VfsError::FileNotFound);
        }
        self.changeable(dev, w, &mut n)?;
        self.commit(w, dev, &mut n, Some(mtime))?;
        refresh(f, &n);
        Ok(())
    }

    fn write_file(&self, dev: &dyn BlockDevice, path: &str, data: &[u8]) -> Result<(), VfsError> {
        let mut st = self.lock(dev);
        let (upcase, open, w) = st.parts()?;
        let (mut dir, _, name) = self.resolve_parent(dev, upcase, path)?;
        let need = self.clusters_for(data.len() as u64)?;

        if let Some(n) = self.lookup(dev, upcase, &mut dir, name)? {
            if n.is_dir() {
                return Err(VfsError::IsDirectory);
            }
            let node = shared(open, n);
            let mut n = node.lock();
            self.changeable(dev, w, &mut n)?;
            n.attr |= ATTR_ARCHIVE;
            if need > 0 && need <= w.free {
                // Into new clusters, so the old contents stay until all of
                // the new ones are there.
                let old = n.runs.replace(Vec::new()).unwrap_or_default();
                n.contiguous = false;
                self.fill(w, dev, &mut n, data).map_err(|_| broken(w))?;
                self.commit(w, dev, &mut n, Some(now()))?;
                return self.mark(w, dev, &old, false);
            }
            // No room for both: over the old ones.
            if need > n.count() && need - n.count() > w.free {
                return Err(VfsError::NoSpace);
            }
            self.fill(w, dev, &mut n, data)?;
            return self.shrink(w, dev, &mut n, need, Some(now()));
        }

        let units = checked_name(name)?;
        let room = self.room(dev, w, &mut dir, 2 + units.len().div_ceil(NAME_UNITS))?;
        if need as u64 + room.grow as u64 > w.free as u64 {
            return Err(VfsError::NoSpace);
        }
        let mut n = self.root();
        n.attr = ATTR_ARCHIVE;
        n.first = 0;
        n.runs = Some(Vec::new());
        self.fill(w, dev, &mut n, data)?;
        self.new_set(upcase, &units, &mut n);
        self.insert(w, dev, &mut dir, &room, &n.set).map(|_| ())
    }

    fn create_dir(&self, dev: &dyn BlockDevice, path: &str) -> Result<(), VfsError> {
        if path.trim_end_matches('/').is_empty() {
            return Ok(());
        }
        let mut st = self.lock(dev);
        let (upcase, _, w) = st.parts()?;
        let (mut dir, _, name) = self.resolve_parent(dev, upcase, path)?;
        if let Some(n) = self.lookup(dev, upcase, &mut dir, name)? {
            return if n.is_dir() { Ok(()) } else { Err(VfsError::NotADirectory) };
        }
        let units = checked_name(name)?;
        let room = self.room(dev, w, &mut dir, 2 + units.len().div_ceil(NAME_UNITS))?;
        if 1 + room.grow as u64 > w.free as u64 {
            return Err(VfsError::NoSpace);
        }
        let mut n = self.root();
        n.runs = Some(Vec::new());
        self.grow(w, dev, &mut n, 1)?;
        n.len = self.cluster_bytes();
        n.valid = n.len;
        self.new_set(upcase, &units, &mut n);
        self.insert(w, dev, &mut dir, &room, &n.set).map(|_| ())
    }

    fn delete_file(&self, dev: &dyn BlockDevice, path: &str) -> Result<(), VfsError> {
        let mut st = self.lock(dev);
        let (upcase, open, w) = st.parts()?;
        let mut n = self.find(dev, upcase, path)?;
        if n.is_dir() && self.load_dir(dev, &mut n)?.raw.chunks_exact(ENTRY).any(|e| e[0] & IN_USE != 0) {
            return Err(VfsError::IsDirectory); // not empty
        }
        let node = shared(open, n);
        let mut n = node.lock();
        self.changeable(dev, w, &mut n)?;
        // Entries after the name that this driver doesn't know can have
        // clusters too, and go with the file.
        let mut freed = n.runs.take().unwrap_or_default();
        let names = (n.set[ENTRY + 3] as usize).div_ceil(NAME_UNITS);
        for e in n.set[(2 + names) * ENTRY..].chunks_exact(ENTRY) {
            if e[1] & ALLOCATION_POSSIBLE == 0 || le32(e, 20) == 0 {
                continue;
            }
            let mut extra = self.root();
            extra.set = e.to_vec();
            (extra.first, extra.len, extra.contiguous) = (le32(e, 20), le64(e, 24), e[1] & NO_FAT_CHAIN != 0);
            self.changeable(dev, w, &mut extra)?;
            freed.extend(extra.runs.take().unwrap_or_default());
        }
        n.dead = true;
        self.erase(w, dev, &n.slots, &n.set)?;
        self.mark(w, dev, &freed, false)
    }

    fn rename(&self, dev: &dyn BlockDevice, from: &str, to: &str) -> Result<(), VfsError> {
        let mut st = self.lock(dev);
        let (upcase, open, w) = st.parts()?;
        let (mut from_dir, _, from_name) = self.resolve_parent(dev, upcase, from)?;
        let item = self.lookup(dev, upcase, &mut from_dir, from_name)?.ok_or(VfsError::FileNotFound)?;
        let (mut to_dir, trail, to_name) = self.resolve_parent(dev, upcase, to)?;
        // A directory can't go inside itself.
        if trail.contains(&item.slots[0]) {
            return Err(VfsError::WriteError);
        }
        // Only the item itself (a change of case) may be there already.
        if self.lookup(dev, upcase, &mut to_dir, to_name)?.is_some_and(|n| n.slots[0] != item.slots[0]) {
            return Err(VfsError::WriteError);
        }
        let units = checked_name(to_name)?;
        let node = shared(open, item);
        let mut n = node.lock();
        self.changeable(dev, w, &mut n)?;
        let set = renamed_set(&n.set, &units, upcase);
        if set.len() / ENTRY - 1 > u8::MAX as usize {
            return Err(VfsError::WriteError);
        }
        let same_dir = from_dir.slots.first() == to_dir.slots.first();
        if same_dir && set.len() == n.set.len() {
            self.write_slots(w, dev, &n.slots, &set)?;
        } else {
            let room = self.room(dev, w, &mut to_dir, set.len() / ENTRY)?;
            if room.grow > w.free {
                return Err(VfsError::NoSpace);
            }
            // The new name first: cut off here, the file has two, not none.
            let slots = self.insert(w, dev, &mut to_dir, &room, &set)?;
            self.erase(w, dev, &n.slots, &n.set)?;
            n.slots = slots;
        }
        n.set = set;
        n.name = String::from(to_name);
        Ok(())
    }

    // -----| writing, on and off |-----

    fn begin_writes(&self, dev: &dyn BlockDevice, sectors: u64) -> Result<(), &'static str> {
        let mut st = self.state.lock();
        if st.writer.is_some() {
            return Ok(());
        }
        // Read again, and this time it has to be right.
        st.upcase = Some(self.read_upcase(dev).unwrap_or_default());
        let w = self.check_writable(dev, st.upcase(), sectors)?;
        for a in &st.open {
            self.recheck_open(dev, &mut a.lock());
        }
        st.writer = Some(w);
        Ok(())
    }

    fn mark_clean(&self, dev: &dyn BlockDevice, force: bool) -> bool {
        let st = if force { Some(self.state.lock()) } else { self.state.try_lock() };
        let Some(mut st) = st else { return true };
        let Some(w) = st.writer.as_mut() else { return true };
        let idle = crate::arch::time::now_ms().saturating_sub(w.last_write_ms) >= IDLE_MS;
        if force || idle || w.failed { self.settle_writer(w, dev) } else { true }
    }

    fn end_writes(&self, dev: &dyn BlockDevice) -> bool {
        let mut st = self.state.lock();
        let State { open, writer, .. } = &mut *st;
        let Some(w) = writer.as_mut() else { return true };
        for a in open.iter() {
            let mut n = a.lock();
            if n.touched && !n.dead && !w.failed {
                n.attr |= ATTR_ARCHIVE;
                let _ = self.commit(w, dev, &mut n, Some(now())); // failed says so
            }
        }
        let clean = self.settle_writer(w, dev);
        *writer = None;
        clean
    }
}

/// Recognise an exFAT volume on `device`. `block::mount_disk` mounts it.
pub fn detect(device: &dyn BlockDevice) -> Option<Box<dyn FileSystem>> {
    let raw = crate::fs::block::read_boot_sector(device)?;
    Some(Box::new(ExFatFileSystem::from_boot(&raw)?))
}
