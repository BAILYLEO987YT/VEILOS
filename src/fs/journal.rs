// =============================================================================
// VEILOS: metadata journal for a FAT volume
// =============================================================================
//
// A redo log of metadata sectors (FAT, directories, FSInfo) in an ordinary
// file of the volume, VEILOS.JNL, so a change that touches several sectors
// reaches the disk whole or not at all. The design and why it is this one:
// CRASH_SAFETY_DESIGN.md. In short:
//
//   running     changed sectors of finished operations, in memory only
//      | commit: new file data is synced, then they're appended to the log as
//      |         one checksummed record
//   logged      in the log, maybe still in the drive's cache
//      | make_durable: the drive's cache is flushed
//   durable     a power cut now replays it
//      | checkpoint: written to their own places, synced, and the log emptied
//   home
//
// Until its checkpoint a sector is never written to its own place, and every
// reader looks in `overlay` first. The log is replayed in order up to the
// first record that isn't whole, so what comes back is always the volume as
// it was after some operation, never between two.
//
// Three rules keep the data of files, which isn't logged, out of trouble:
//   - data in newly allocated clusters is synced before the record that makes
//     it part of a file (`data_written`), so a file never shows what a former
//     owner left there;
//   - a freed cluster isn't given out again until the record freeing it is
//     durable (`held`), so an operation undone by a cut finds its data intact;
//   - data never goes to a sector the log still has an image of (a freed
//     directory's, `covers`) before a checkpoint, or a replay would undo it.

use alloc::{boxed::Box, collections::{BTreeMap, BTreeSet}, format, string::String, vec, vec::Vec};

use crate::fs::vfs::{BlockDevice, VfsError};

pub const SECTOR: usize = 512;
pub type Sector = Box<[u8; SECTOR]>;

/// The journal's file, in the root directory, and its 8.3 form.
pub const NAME: &str = "VEILOS.JNL";
pub const SHORT: [u8; 11] = *b"VEILOS  JNL";

const HEADER_MAGIC: &[u8; 8] = b"VEILJNL1";
const RECORD_MAGIC: &[u8; 8] = b"VEILREC1";
/// Header copies, written in turn, before the log.
const HEADERS: usize = 2;
/// Bytes of a record before its tags, and of a tag.
const RECORD_FIXED: usize = 96;
const TAG: usize = 16;
/// Chains that belong to no file while a large operation is under way.
pub const MAX_ORPHANS: usize = 8;
/// Bounds of the journal's size in sectors: 256 KiB to 4 MiB.
pub const MIN_SECTORS: usize = 512;
pub const MAX_SECTORS: usize = 8192;

const fn crc_table() -> [u32; 256] {
    let mut t = [0u32; 256];
    let mut i = 0;
    while i < 256 {
        let mut c = i as u32;
        let mut k = 0;
        while k < 8 {
            c = if c & 1 != 0 { 0xEDB8_8320 ^ (c >> 1) } else { c >> 1 };
            k += 1;
        }
        t[i] = c;
        i += 1;
    }
    t
}
static CRC: [u32; 256] = crc_table();

fn crc_more(mut c: u32, data: &[u8]) -> u32 {
    for &b in data {
        c = CRC[((c ^ b as u32) & 0xFF) as usize] ^ (c >> 8);
    }
    c
}

pub fn crc32(data: &[u8]) -> u32 {
    !crc_more(!0, data)
}

fn get32(b: &[u8], o: usize) -> u32 {
    u32::from_le_bytes(b[o..o + 4].try_into().unwrap())
}
fn get64(b: &[u8], o: usize) -> u64 {
    u64::from_le_bytes(b[o..o + 8].try_into().unwrap())
}
fn put32(b: &mut [u8], o: usize, v: u32) {
    b[o..o + 4].copy_from_slice(&v.to_le_bytes());
}
fn put64(b: &mut [u8], o: usize, v: u64) {
    b[o..o + 8].copy_from_slice(&v.to_le_bytes());
}

/// Where the FATs are: the log holds sectors of the first, and a checkpoint
/// writes them to every copy.
#[derive(Clone, Copy)]
pub struct FatArea {
    pub start: u64,
    pub sectors: u64,
    pub copies: u64,
}

impl FatArea {
    /// Every place `lba` is kept.
    pub fn places(&self, lba: u64) -> impl Iterator<Item = u64> + use<> {
        let (n, step) = if lba >= self.start && lba < self.start + self.sectors { (self.copies, self.sectors) } else { (1, 0) };
        (0..n).map(move |k| lba + k * step)
    }
}

struct Pending {
    data: Sector,
    /// CRC of what the sector's own place holds until the next checkpoint:
    /// a replay checks that nobody else has written there since.
    home: u32,
}

/// Why a journal can't be used.
#[derive(Debug)]
pub enum Unusable {
    Read,
    /// Neither header is one.
    NoHeader,
    /// The volume was changed by another system after the log was written.
    Foreign(u64),
}

pub struct Journal {
    /// Volume sector of each sector of the file.
    map: Vec<u64>,
    fat: FatArea,
    /// The log's current life: records of an earlier one don't count.
    epoch: u64,
    /// Which header is newer.
    generation: u64,
    /// Next record's number, and its place in the log (sectors).
    seq: u32,
    head: usize,
    overlay: BTreeMap<u64, Pending>,
    /// The part of `overlay` no record has yet.
    running: BTreeSet<u64>,
    /// `orphans` differs from what the last record says.
    orphans_changed: bool,
    pub orphans: Vec<u32>,
    /// Records written since the drive's cache was last flushed.
    unflushed: bool,
    /// Data went to newly allocated clusters since the last sync.
    data_written: bool,
    /// Runs of freed clusters (first, length) whose freeing isn't durable.
    held: BTreeMap<u32, u32>,
    /// The volume was closed cleanly, as the header on disk says.
    pub clean: bool,
    /// A write or flush failed: nothing new until one succeeds.
    failed: bool,
    /// Just opened: what comes after the last whole record isn't known. A
    /// cut can lose a record and keep a later one, which would count again
    /// behind a new record of the same length. So nothing is written before
    /// a checkpoint has begun a new epoch, also when the log looks empty.
    opened: bool,
}

impl Journal {
    fn empty(map: Vec<u64>, fat: FatArea) -> Self {
        Self {
            map,
            fat,
            epoch: 1,
            generation: 0,
            seq: 0,
            head: 0,
            overlay: BTreeMap::new(),
            running: BTreeSet::new(),
            orphans_changed: false,
            orphans: Vec::new(),
            unflushed: false,
            data_written: false,
            held: BTreeMap::new(),
            clean: false,
            failed: false,
            opened: false,
        }
    }

    /// Sectors for the log itself.
    fn capacity(&self) -> usize {
        self.map.len() - HEADERS
    }

    fn descriptor_sectors(n: usize) -> usize {
        (RECORD_FIXED + n * TAG).div_ceil(SECTOR)
    }

    /// The most sectors one record may hold: two of them always fit.
    pub fn record_limit(&self) -> usize {
        let half = self.capacity() / 2;
        half - Self::descriptor_sectors(half)
    }

    // -----| what the volume looks like |-----

    pub fn get(&self, lba: u64) -> Option<&[u8; SECTOR]> {
        self.overlay.get(&lba).map(|p| &*p.data)
    }

    /// Does the log or memory hold a newer image of any of these sectors?
    pub fn covers(&self, lba: u64, count: u64) -> bool {
        self.overlay.range(lba..lba + count).next().is_some()
    }

    pub fn is_idle(&self) -> bool {
        self.running.is_empty() && !self.orphans_changed && !self.unflushed
    }

    pub fn is_empty(&self) -> bool {
        self.overlay.is_empty() && self.head == 0 && self.is_idle()
    }

    /// Sectors changed and not at home yet.
    pub fn pending(&self) -> usize {
        self.overlay.len()
    }

    // -----| freed clusters |-----

    /// `c` was freed by an operation that a cut could still undo.
    pub fn is_held(&self, c: u32) -> bool {
        self.held.range(..=c).next_back().is_some_and(|(&s, &n)| c - s < n)
    }

    pub fn holds_any(&self) -> bool {
        !self.held.is_empty()
    }

    fn hold(&mut self, freed: &[u32]) {
        for &c in freed {
            if let Some((_, n)) = self.held.range_mut(..c).next_back().filter(|(s, n)| **s + **n == c) {
                *n += 1;
            } else {
                self.held.insert(c, 1);
            }
        }
    }

    pub fn note_data(&mut self) {
        self.data_written = true;
    }

    // -----| changes |-----

    /// Take over the sectors of a finished operation. They belong together:
    /// one record holds them all.
    pub fn add(&mut self, dev: &dyn BlockDevice, staged: BTreeMap<u64, Sector>, freed: &[u32]) -> Result<(), VfsError> {
        if staged.len() > self.record_limit() {
            crate::serial_println!("[JOURNAL] an operation of {} sectors is too large for one record", staged.len());
            return Err(VfsError::WriteError);
        }
        if self.running.len() + staged.len() > self.record_limit() {
            self.commit(dev)?;
        }
        // Read every home sector first: a failure must change nothing.
        let mut homes = Vec::with_capacity(staged.len());
        for &lba in staged.keys() {
            homes.push(match self.overlay.get(&lba) {
                Some(p) => p.home,
                None => crc32(&read(dev, lba)?),
            });
        }
        for ((lba, data), home) in staged.into_iter().zip(homes) {
            self.overlay.insert(lba, Pending { data, home });
            self.running.insert(lba);
        }
        self.hold(freed);
        Ok(())
    }

    /// Goes into the next record, with what was added last.
    pub fn set_orphans(&mut self, mut orphans: Vec<u32>) {
        if orphans.len() > MAX_ORPHANS {
            crate::serial_println!("[JOURNAL] more chains to free than it can note: the next check frees the rest");
            orphans.truncate(MAX_ORPHANS);
        }
        if orphans != self.orphans {
            self.orphans = orphans;
            self.orphans_changed = true;
        }
    }

    /// After a failed write: try again before anything new is accepted.
    pub fn check(&mut self, dev: &dyn BlockDevice) -> Result<(), VfsError> {
        if self.failed { self.make_durable(dev) } else { Ok(()) }
    }

    fn sync(&mut self, dev: &dyn BlockDevice) -> Result<(), VfsError> {
        if !dev.sync() {
            self.failed = true;
            return Err(VfsError::WriteError);
        }
        self.data_written = false;
        self.unflushed = false;
        Ok(())
    }

    /// Append what's running to the log as one record. It counts after a
    /// power cut once the drive has it on its medium (`make_durable`).
    pub fn commit(&mut self, dev: &dyn BlockDevice) -> Result<(), VfsError> {
        if self.running.is_empty() && !self.orphans_changed {
            return Ok(());
        }
        if self.opened {
            crate::serial_println!("[JOURNAL] written to before its recovery was finished");
            return Err(VfsError::WriteError);
        }
        if self.data_written {
            self.sync(dev)?;
        }
        let n = self.running.len();
        let descriptors = Self::descriptor_sectors(n);
        let total = descriptors + n;
        // `commit` leaves room for the next record, whatever its size.
        if self.head + total > self.capacity() {
            crate::serial_println!("[JOURNAL] no room for a record of {} sectors at {}", total, self.head);
            self.failed = true;
            return Err(VfsError::WriteError);
        }
        let mut rec = vec![0u8; total * SECTOR];
        for (i, lba) in self.running.iter().enumerate() {
            let p = &self.overlay[lba];
            let at = (descriptors + i) * SECTOR;
            rec[at..at + SECTOR].copy_from_slice(&*p.data);
            let tag = RECORD_FIXED + i * TAG;
            put64(&mut rec, tag, *lba);
            put32(&mut rec, tag + 8, p.home);
            put32(&mut rec, tag + 12, crc32(&*p.data));
        }
        rec[..8].copy_from_slice(RECORD_MAGIC);
        put64(&mut rec, 8, self.epoch);
        put32(&mut rec, 16, self.seq);
        put32(&mut rec, 20, n as u32);
        put32(&mut rec, 24, self.orphans.len() as u32);
        for (i, &c) in self.orphans.iter().enumerate() {
            put32(&mut rec, 32 + i * 4, c);
        }
        // Over the descriptor with this field 0; the tags hold the images'.
        let crc = crc32(&rec[..descriptors * SECTOR]);
        put32(&mut rec, 28, crc);
        if !self.write_log(dev, self.head, &rec) {
            self.failed = true;
            return Err(VfsError::WriteError);
        }
        self.unflushed = true;
        self.failed = false;
        self.head += total;
        self.seq += 1;
        self.running.clear();
        self.orphans_changed = false;
        let largest = Self::descriptor_sectors(self.record_limit()) + self.record_limit();
        if self.head + largest > self.capacity() {
            self.checkpoint(dev)?;
        }
        Ok(())
    }

    /// Everything so far survives a power cut from here on.
    pub fn make_durable(&mut self, dev: &dyn BlockDevice) -> Result<(), VfsError> {
        self.commit(dev)?;
        if self.unflushed {
            self.sync(dev)?;
        }
        self.failed = false;
        self.held.clear();
        Ok(())
    }

    /// Everything to its own place, and the log emptied.
    pub fn checkpoint(&mut self, dev: &dyn BlockDevice) -> Result<(), VfsError> {
        self.make_durable(dev)?;
        if self.overlay.is_empty() && self.head == 0 && !self.opened {
            return Ok(());
        }
        let mut all: Vec<(u64, u64)> = Vec::with_capacity(self.overlay.len());
        for &lba in self.overlay.keys() {
            all.extend(self.fat.places(lba).map(|place| (place, lba)));
        }
        all.sort_unstable();
        let mut run: Vec<u8> = Vec::new();
        let mut i = 0;
        while i < all.len() {
            let start = all[i].0;
            run.clear();
            while i < all.len() && all[i].0 == start + (run.len() / SECTOR) as u64 && run.len() < 128 * SECTOR {
                run.extend_from_slice(&*self.overlay[&all[i].1].data);
                i += 1;
            }
            if !dev.write_sectors(start, (run.len() / SECTOR) as u32, run.as_ptr() as u64) {
                self.failed = true;
                return Err(VfsError::WriteError);
            }
        }
        self.sync(dev)?;
        // From here the log isn't needed. The new header must be on the
        // medium before a new record overwrites the old ones, or a cut could
        // replay the first few of them alone.
        self.epoch += 1;
        self.seq = 0;
        self.head = 0;
        self.write_header(dev)?;
        self.overlay.clear();
        self.opened = false;
        Ok(())
    }

    fn write_log(&self, dev: &dyn BlockDevice, at: usize, data: &[u8]) -> bool {
        self.write_file(dev, HEADERS + at, data)
    }

    /// Sectors of the journal file from `at` on, in as few writes as its
    /// place on the disk allows.
    fn write_file(&self, dev: &dyn BlockDevice, at: usize, data: &[u8]) -> bool {
        let n = data.len() / SECTOR;
        let mut i = 0;
        while i < n {
            let mut j = i + 1;
            while j < n && self.map[at + j] == self.map[at + j - 1] + 1 {
                j += 1;
            }
            if !dev.write_direct(self.map[at + i], (j - i) as u32, data[i * SECTOR..].as_ptr() as u64) {
                return false;
            }
            i = j;
        }
        true
    }

    /// Write the header that isn't the newest, and see it onto the medium.
    pub fn write_header(&mut self, dev: &dyn BlockDevice) -> Result<(), VfsError> {
        self.generation += 1;
        let mut h = [0u8; SECTOR];
        h[..8].copy_from_slice(HEADER_MAGIC);
        put64(&mut h, 8, self.generation);
        put64(&mut h, 16, self.epoch);
        put32(&mut h, 24, self.map.len() as u32);
        put32(&mut h, 28, self.clean as u32);
        put32(&mut h, 32, self.orphans.len() as u32);
        for (i, &c) in self.orphans.iter().enumerate() {
            put32(&mut h, 36 + i * 4, c);
        }
        let crc = crc32(&h[..SECTOR - 4]);
        put32(&mut h, SECTOR - 4, crc);
        if !self.write_file(dev, (self.generation % HEADERS as u64) as usize, &h) {
            self.failed = true;
            return Err(VfsError::WriteError);
        }
        self.unflushed = true;
        self.sync(dev)
    }

    // -----| making and opening one |-----

    /// An empty journal in a file whose sectors are `map`, contents unknown.
    pub fn create(dev: &dyn BlockDevice, map: Vec<u64>, fat: FatArea) -> Result<Self, VfsError> {
        let mut j = Self::empty(map, fat);
        // A log that was here before must not look like this one's: start
        // past its epoch, or at 1 if there was none.
        for k in 0..HEADERS {
            if let Some(h) = read(dev, j.map[k]).ok().filter(|h| header_ok(h)) {
                j.epoch = j.epoch.max(get64(&h, 16).saturating_add(1));
                j.generation = j.generation.max(get64(&h, 8));
            }
        }
        // All of it: what a former file left there could hold old records.
        if !j.write_file(dev, 0, &vec![0u8; j.map.len() * SECTOR]) {
            return Err(VfsError::WriteError);
        }
        j.write_header(dev)?;
        Ok(j)
    }

    /// Open the journal in the file whose sectors are `map` and read its log
    /// into `overlay`. Writes nothing: a volume mounted read-only is seen as
    /// it will be after recovery.
    pub fn open(dev: &dyn BlockDevice, map: Vec<u64>, fat: FatArea) -> Result<Self, Unusable> {
        let mut j = Self::empty(map, fat);
        let mut newest: Option<[u8; SECTOR]> = None;
        for k in 0..HEADERS {
            let h = read(dev, j.map[k]).map_err(|_| Unusable::Read)?;
            if header_ok(&h) && get32(&h, 24) as usize == j.map.len() && newest.is_none_or(|n| get64(&h, 8) > get64(&n, 8)) {
                newest = Some(h);
            }
        }
        let h = newest.ok_or(Unusable::NoHeader)?;
        j.opened = true;
        j.generation = get64(&h, 8);
        j.epoch = get64(&h, 16);
        j.clean = get32(&h, 28) == 1;
        j.orphans = orphans(&h, 32, 36);

        // Per sector: what its place held before the log, and every image
        // the log has of it; its place must hold one of them.
        let mut images: BTreeMap<u64, Vec<u32>> = BTreeMap::new();
        while let Some(rec) = j.read_record(dev)? {
            let n = get32(&rec, 20) as usize;
            let descriptors = Self::descriptor_sectors(n);
            for i in 0..n {
                let tag = RECORD_FIXED + i * TAG;
                let (lba, home) = (get64(&rec, tag), get32(&rec, tag + 8));
                let mut data: Sector = Box::new([0; SECTOR]);
                data.copy_from_slice(&rec[(descriptors + i) * SECTOR..(descriptors + i + 1) * SECTOR]);
                images.entry(lba).or_insert_with(|| vec![home]).push(get32(&rec, tag + 12));
                j.overlay.insert(lba, Pending { data, home });
            }
            j.orphans = orphans(&rec, 24, 32);
            j.head += descriptors + n;
            j.seq += 1;
        }
        for (&lba, known) in &images {
            let now = crc32(&read(dev, lba).map_err(|_| Unusable::Read)?);
            if !known.contains(&now) {
                return Err(Unusable::Foreign(lba));
            }
        }
        Ok(j)
    }

    /// The record at `head`, if there is a whole one of this life of the log.
    fn read_record(&self, dev: &dyn BlockDevice) -> Result<Option<Vec<u8>>, Unusable> {
        if self.head >= self.capacity() {
            return Ok(None);
        }
        let first = read(dev, self.map[HEADERS + self.head]).map_err(|_| Unusable::Read)?;
        let n = get32(&first, 20) as usize;
        if first[..8] != *RECORD_MAGIC || get64(&first, 8) != self.epoch || get32(&first, 16) != self.seq || n > self.capacity() {
            return Ok(None);
        }
        let descriptors = Self::descriptor_sectors(n);
        let total = descriptors + n;
        if self.head + total > self.capacity() || get32(&first, 24) as usize > MAX_ORPHANS {
            return Ok(None);
        }
        let mut rec = vec![0u8; total * SECTOR];
        let map = &self.map[HEADERS + self.head..][..total];
        let mut i = 0;
        while i < total {
            let mut j = i + 1;
            while j < total && map[j] == map[j - 1] + 1 {
                j += 1;
            }
            if !dev.read_sectors(map[i], (j - i) as u32, rec[i * SECTOR..].as_mut_ptr() as u64) {
                return Err(Unusable::Read);
            }
            i = j;
        }
        let crc = get32(&rec, 28);
        put32(&mut rec, 28, 0);
        if crc32(&rec[..descriptors * SECTOR]) != crc {
            return Ok(None);
        }
        let whole = (0..n).all(|i| {
            let at = (descriptors + i) * SECTOR;
            crc32(&rec[at..at + SECTOR]) == get32(&rec, RECORD_FIXED + i * TAG + 12)
        });
        Ok(whole.then_some(rec))
    }

    pub fn describe(&self) -> String {
        format!("{} KiB at sector {}", self.map.len() / 2, self.map[0])
    }
}

fn header_ok(h: &[u8; SECTOR]) -> bool {
    h[..8] == *HEADER_MAGIC && get32(h, SECTOR - 4) == crc32(&h[..SECTOR - 4])
}

fn orphans(b: &[u8], count: usize, at: usize) -> Vec<u32> {
    (0..(get32(b, count) as usize).min(MAX_ORPHANS)).map(|i| get32(b, at + i * 4)).collect()
}

fn read(dev: &dyn BlockDevice, lba: u64) -> Result<[u8; SECTOR], VfsError> {
    let mut b = [0u8; SECTOR];
    if dev.read_sectors(lba, 1, b.as_mut_ptr() as u64) { Ok(b) } else { Err(VfsError::ReadError) }
}
