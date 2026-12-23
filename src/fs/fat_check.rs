// =============================================================================
// VEILOS: FAT volume check and repair
// =============================================================================
//
// What fsck.fat or chkdsk does, for the boot-time check (fat.rs, `prepare`):
// for damage that is there already, from before the journal, from another
// system, or from a drive that lost writes it had confirmed. It runs before
// anything uses the volume, and only then: with no journal log outstanding and
// no file open.
//
// It reads the first FAT whole, walks every directory from the root claiming
// each cluster for the first file that uses it, and puts right:
//
//   FAT copies that differ         the first copy wins (the second where only
//                                  the first has impossible values)
//   a chain that runs into a free, impossible or another file's cluster
//                                  cut there; a file whose clusters another
//                                  file also claims gets copies of them, so
//                                  neither loses anything it still has
//   a size its clusters don't cover, clusters past the size
//                                  the size is reduced; the clusters are freed
//   a directory with no valid start or contents, a name that can't be, two
//   of one name, long-name parts with no name, "." and ".." that point wrong
//   clusters in use by nothing     freed
//
// Repairs go to the disk in three steps with a barrier after each: copied
// data, FATs, directories. A cut in between leaves damage of the same kinds,
// and the volume still marked not clean, so the next start checks it again.

use alloc::{collections::{BTreeMap, BTreeSet}, format, string::String, vec, vec::Vec};

use crate::fs::fat::{le16, le32, lfn_checksum, DIR_BYTES, FatFileSystem, FatType};
use crate::fs::vfs::{BlockDevice, VfsError};

const SECTOR: usize = 512;
const ENTRY: usize = 32;
const ATTR_VOLUME: u8 = 0x08;
const ATTR_DIR: u8 = 0x10;
const ATTR_LFN: u8 = 0x0F;
/// How many problems are written out in the log.
const LOGGED: usize = 40;

#[derive(Default)]
pub struct Report {
    pub files: usize,
    pub dirs: usize,
    pub problems: usize,
    /// The first problem, for the user.
    pub first: String,
    /// Free clusters after it.
    pub free: u32,
    /// Everything was looked at and put right.
    pub complete: bool,
}

/// Clusters another file has, to be copied for the file whose entry is at
/// (`lba`, `off`), after `prev` (0: its first).
struct Shared {
    lba: u64,
    off: usize,
    prev: u32,
    from: Vec<u32>,
    /// Clusters of the file before these.
    kept: usize,
    path: String,
}

struct Check<'a> {
    fs: &'a FatFileSystem,
    dev: &'a dyn BlockDevice,
    fat: Vec<u32>,
    claimed: Vec<u64>,
    /// FAT sectors (within a FAT) to write.
    fat_dirty: BTreeSet<u32>,
    dirs_dirty: BTreeMap<u64, [u8; SECTOR]>,
    shared: Vec<Shared>,
    renamed: u32,
    r: Report,
}

/// Check the volume and repair it.
pub fn run(fs: &FatFileSystem, dev: &dyn BlockDevice) -> Result<Report, VfsError> {
    let entries = fs.cluster_count as usize + 2;
    let mut fat: Vec<u32> = Vec::new();
    let mut claimed: Vec<u64> = Vec::new();
    if fat.try_reserve_exact(entries).is_err() || claimed.try_reserve_exact(entries.div_ceil(64)).is_err() {
        crate::serial_println!("[FSCK] not enough memory to check {} clusters", entries);
        return Ok(Report::default());
    }
    claimed.resize(entries.div_ceil(64), 0);
    let mut c = Check { fs, dev, fat, claimed, fat_dirty: BTreeSet::new(), dirs_dirty: BTreeMap::new(), shared: Vec::new(), renamed: 0, r: Report::default() };
    c.load_fat(entries)?;
    c.walk()?;
    c.free_lost();
    c.copy_shared()?;
    c.write()?;
    c.r.free = c.fat[2..].iter().filter(|&&v| v == 0).count() as u32;
    c.r.complete = true;
    Ok(c.r)
}

impl Check<'_> {
    fn problem(&mut self, what: String) {
        self.r.problems += 1;
        if self.r.problems <= LOGGED {
            crate::serial_println!("[FSCK] {}", what);
        }
        if self.r.problems == 1 {
            self.r.first = what;
        }
    }

    fn read(&self, lba: u64, sectors: usize) -> Result<Vec<u8>, VfsError> {
        let mut b = vec![0u8; sectors * SECTOR];
        if self.dev.read_sectors(lba, sectors as u32, b.as_mut_ptr() as u64) { Ok(b) } else { Err(VfsError::ReadError) }
    }

    fn write_sectors(&self, lba: u64, data: &[u8]) -> Result<(), VfsError> {
        if self.dev.write_sectors(lba, (data.len() / SECTOR) as u32, data.as_ptr() as u64) { Ok(()) } else { Err(VfsError::WriteError) }
    }

    fn sync(&self) -> Result<(), VfsError> {
        if self.dev.sync() { Ok(()) } else { Err(VfsError::WriteError) }
    }

    // -----| the FAT |-----

    /// Bytes `entries` entries take, and where one starts.
    fn at(&self, c: usize) -> usize {
        match self.fs.fat_type {
            FatType::Fat12 => c + c / 2,
            FatType::Fat16 => c * 2,
            FatType::Fat32 => c * 4,
        }
    }

    /// The entries whole within `raw`, which starts at entry `from`'s byte.
    fn decode(&self, raw: &[u8], from: usize, to: usize, out: &mut Vec<u32>) {
        let base = self.at(from);
        for c in from..to {
            let o = self.at(c) - base;
            out.push(match self.fs.fat_type {
                FatType::Fat12 => {
                    let v = le16(raw, o) as u32;
                    if c & 1 == 1 { v >> 4 } else { v & 0xFFF }
                }
                FatType::Fat16 => le16(raw, o) as u32,
                FatType::Fat32 => le32(raw, o) & 0x0FFF_FFFF,
            });
        }
    }

    fn possible(&self, v: u32) -> bool {
        v == 0 || self.fs.valid_cluster(v) || self.fs.is_end(v)
    }

    fn load_fat(&mut self, entries: usize) -> Result<(), VfsError> {
        let used = (self.at(entries - 1) + 4).div_ceil(SECTOR).min(self.fs.sectors_per_fat as usize);
        let start = |copy: u32| (self.fs.reserved + copy * self.fs.sectors_per_fat) as u64;
        if self.fs.fat_type == FatType::Fat12 {
            // Entries straddle sectors, but it is 6 KiB at most.
            let raw = self.read(start(0), used)?;
            let mut fat = core::mem::take(&mut self.fat);
            self.decode(&raw, 0, entries, &mut fat);
            self.fat = fat;
            for copy in 1..self.fs.fat_count {
                if self.read(start(copy), used)? != raw {
                    self.problem(format!("copy {} of the FAT differs from the first", copy + 1));
                    self.fat_dirty.extend(0..used as u32);
                }
            }
            return Ok(());
        }
        let per = SECTOR / self.at(1);
        const RUN: usize = 128;
        let mut k = 0;
        let mut differing = 0usize;
        while k < used {
            let n = (used - k).min(RUN);
            let first = self.read(start(0) + k as u64, n)?;
            let mut others = Vec::new();
            for copy in 1..self.fs.fat_count {
                others.push(self.read(start(copy) + k as u64, n)?);
            }
            for s in 0..n {
                let (from, to) = ((k + s) * per, ((k + s + 1) * per).min(entries));
                if from >= to {
                    break;
                }
                let mine = &first[s * SECTOR..(s + 1) * SECTOR];
                let mut fat = core::mem::take(&mut self.fat);
                self.decode(mine, from, to, &mut fat);
                for o in &others {
                    let theirs = &o[s * SECTOR..(s + 1) * SECTOR];
                    if theirs == mine {
                        continue;
                    }
                    differing += 1;
                    self.fat_dirty.insert((k + s) as u32);
                    let mut other = Vec::with_capacity(per);
                    self.decode(theirs, from, to, &mut other);
                    // Entries 0 and 1 aren't cluster numbers.
                    let skip = 2usize.saturating_sub(from);
                    if fat[from + skip..].iter().any(|&v| !self.possible(v)) && other[skip..].iter().all(|&v| self.possible(v)) {
                        fat.truncate(from);
                        fat.extend_from_slice(&other);
                    }
                }
                self.fat = fat;
            }
            k += n;
        }
        if differing > 0 {
            self.problem(format!("the copies of the FAT differ in {} sector(s)", differing));
        }
        Ok(())
    }

    fn set(&mut self, c: u32, v: u32) {
        self.fat[c as usize] = v;
        let at = self.at(c as usize);
        self.fat_dirty.insert((at / SECTOR) as u32);
        if self.fs.fat_type == FatType::Fat12 {
            self.fat_dirty.insert(((at + 1) / SECTOR) as u32);
        }
    }

    fn is_claimed(&self, c: u32) -> bool {
        self.claimed[c as usize / 64] >> (c % 64) & 1 != 0
    }

    fn claim(&mut self, c: u32) {
        self.claimed[c as usize / 64] |= 1 << (c % 64);
    }

    /// Claim the chain at `start`, at most `limit` clusters of it. Where it
    /// runs into something that can't be its own it is ended, and what it
    /// ran into is returned with it: another chain's cluster, or 0.
    fn claim_chain(&mut self, start: u32, limit: usize, what: &str) -> (Vec<u32>, Option<u32>) {
        let mut chain: Vec<u32> = Vec::new();
        let mut c = start;
        let into = loop {
            if chain.len() == limit {
                // The file ends here; what follows is nobody's.
                if let Some(&last) = chain.last() {
                    self.problem(format!("{}: more clusters than its size needs, or a folder may have", what));
                    self.set(last, self.fs.eoc());
                }
                break None;
            }
            if !self.fs.valid_cluster(c) || self.fat[c as usize] == 0 {
                break Some(0);
            }
            if self.is_claimed(c) {
                break Some(if chain.contains(&c) { 0 } else { c });
            }
            self.claim(c);
            chain.push(c);
            let next = self.fat[c as usize];
            if self.fs.is_end(next) {
                break None;
            }
            c = next;
        };
        if let (Some(_), Some(&last)) = (into, chain.last()) {
            self.set(last, self.fs.eoc());
        }
        (chain, into)
    }

    // -----| the tree |-----

    fn walk(&mut self) -> Result<(), VfsError> {
        let fs = self.fs;
        let per = fs.sectors_per_cluster as u64;
        let sectors = |chain: &[u32]| -> Vec<u64> {
            chain.iter().flat_map(|&c| (0..per).map(move |i| (c, i))).map(|(c, i)| fs.cluster_lba(c) + i).collect()
        };
        // (its sectors, its first cluster or 0 for the root, its parent's, path)
        let mut todo: Vec<(Vec<u64>, u32, u32, String)> = Vec::new();
        if fs.fat_type == FatType::Fat32 {
            let root = fs.root_cluster;
            if !fs.valid_cluster(root) {
                self.problem(String::from("the root directory has no valid place"));
                return Err(VfsError::ReadError);
            }
            if self.fat[root as usize] == 0 {
                self.problem(String::from("the root directory's cluster was marked free"));
                self.set(root, fs.eoc());
            }
            let (chain, into) = self.claim_chain(root, DIR_BYTES.div_ceil(fs.cluster_bytes()), "the root directory");
            if into.is_some() {
                self.problem(String::from("the root directory's chain is broken"));
            }
            todo.push((sectors(&chain), 0, 0, String::new()));
        } else {
            let start = (fs.reserved + fs.fat_count * fs.sectors_per_fat) as u64;
            todo.push(((start..start + fs.root_dir_sectors as u64).collect(), 0, 0, String::new()));
        }
        while let Some((lbas, own, parent, path)) = todo.pop() {
            self.r.dirs += 1;
            for (chain, child, name) in self.directory(&lbas, own, parent, &path)? {
                todo.push((sectors(&chain), child, own, name));
            }
        }
        Ok(())
    }

    /// Check one directory's entries; returns its subdirectories.
    fn directory(&mut self, lbas: &[u64], own: u32, parent: u32, path: &str) -> Result<Vec<(Vec<u32>, u32, String)>, VfsError> {
        let fs = self.fs;
        let mut raw = Vec::with_capacity(lbas.len() * SECTOR);
        let mut k = 0;
        while k < lbas.len() {
            let mut n = 1;
            while k + n < lbas.len() && lbas[k + n] == lbas[k] + n as u64 && n < 64 {
                n += 1;
            }
            raw.extend_from_slice(&self.read(lbas[k], n)?);
            k += n;
        }
        let was = raw.clone();
        let slots = raw.len() / ENTRY;
        let mut names: BTreeSet<[u8; 11]> = BTreeSet::new();
        let mut subdirs = Vec::new();
        let mut labelled = false;
        // Long-name slots seen and not used yet: from where, the sequence
        // number expected next, and their checksum.
        let mut long: Option<(usize, u8, u8)> = None;
        let drop_long = |raw: &mut [u8], long: &mut Option<(usize, u8, u8)>, to: usize| -> bool {
            let Some((from, _, _)) = long.take() else { return false };
            for s in from..to {
                raw[s * ENTRY] = 0xE5;
            }
            true
        };
        for i in 0..slots {
            let at = i * ENTRY;
            let e: [u8; ENTRY] = raw[at..at + ENTRY].try_into().unwrap();
            if own != 0 && i < 2 {
                // "." and "..": the caller saw that they are there.
                let (want, name) = if i == 0 { (own, b".          ") } else { (parent, b"..         ") };
                if cluster(&e) != want || e[..11] != *name || le32(&e, 28) != 0 {
                    self.problem(format!("{}: its \"{}\" pointed wrong", path, if i == 0 { "." } else { ".." }));
                    raw[at..at + 11].copy_from_slice(name);
                    set_start(&mut raw[at..at + ENTRY], want, 0);
                }
                continue;
            }
            if e[0] == 0 {
                if drop_long(&mut raw, &mut long, i) {
                    self.problem(format!("{}/: a long name without its file", path));
                }
                // The end: nothing may follow it.
                if raw[at..].iter().any(|&b| b != 0) {
                    if raw[at..].chunks(ENTRY).any(|e| e[0] != 0 && e[0] != 0xE5) {
                        self.problem(format!("{}/: entries after its end", path));
                    }
                    raw[at..].fill(0);
                }
                break;
            }
            if e[0] == 0xE5 {
                if drop_long(&mut raw, &mut long, i) {
                    self.problem(format!("{}/: a long name without its file", path));
                }
                continue;
            }
            if e[11] == ATTR_LFN {
                // No cluster belongs in one, and its type is 0.
                if le16(&e, 26) != 0 || e[12] != 0 {
                    self.problem(format!("{}/: a part of a long name with a cluster or type", path));
                    raw[at + 12] = 0;
                    raw[at + 26..at + 28].fill(0);
                }
                let seq = e[0] & 0x1F;
                let follows = long.is_some_and(|(_, next, sum)| e[0] & 0x40 == 0 && seq == next && e[13] == sum);
                if follows {
                    long = long.map(|(from, next, sum)| (from, next - 1, sum));
                    continue;
                }
                if drop_long(&mut raw, &mut long, i) {
                    self.problem(format!("{}/: a long name without its file", path));
                }
                if e[0] & 0x40 != 0 && (1..=20).contains(&seq) {
                    long = Some((i, seq - 1, e[13]));
                } else {
                    self.problem(format!("{}/: a stray part of a long name", path));
                    raw[at] = 0xE5;
                }
                continue;
            }
            let short: [u8; 11] = e[..11].try_into().unwrap();
            if long.is_some_and(|(_, next, sum)| next != 0 || sum != lfn_checksum(&short)) {
                drop_long(&mut raw, &mut long, i);
                self.problem(format!("{}/: a long name without its file", path));
            }
            // Beside the case of its letters (0x18) and Windows' encryption
            // (0x03), these bits must be 0.
            if e[12] & !0x1B != 0 {
                self.problem(format!("{}/: an entry with reserved bits set", path));
                raw[at + 12] &= 0x1B;
            }
            // The slots of this entry, its long name's first.
            let from = long.map_or(i, |l| l.0);
            if e[11] & ATTR_VOLUME != 0 {
                drop_long(&mut raw, &mut long, i);
                // The volume label: one, in the root, a name and nothing more.
                let label = own == 0 && !labelled && e[11] & !0x28 == 0 && cluster(&e) == 0 && le32(&e, 28) == 0 && name_possible(&short);
                if label {
                    labelled = true;
                } else {
                    self.problem(format!("{}/: a volume label that isn't one; removed", path));
                    raw[at] = 0xE5;
                }
                continue;
            }
            long = None;
            let name = format!("{}/{}", path, readable(&raw[from * ENTRY..at + ENTRY]));
            let (start, size, dir) = (cluster(&e), le32(&e, 28), e[11] & ATTR_DIR != 0);
            let remove = |raw: &mut [u8]| (from..=i).for_each(|s| raw[s * ENTRY] = 0xE5);

            let bad_name = !name_possible(&short) || e[11] & 0xC0 != 0;
            let startless = start != 0 && (!fs.valid_cluster(start) || self.fat[start as usize] == 0);
            if bad_name && (startless || (start != 0 && self.is_claimed(start))) {
                self.problem(format!("{}: not a file; removed", name));
                remove(&mut raw);
                continue;
            }
            let twice = names.contains(&short);
            if twice && start != 0 && fs.valid_cluster(start) && self.is_claimed(start) {
                self.problem(format!("{}: there twice; one removed", name));
                remove(&mut raw);
                continue;
            }
            let upper = short.map(|c| c.to_ascii_uppercase());
            if bad_name || twice {
                // Only small letters, which don't belong there: made large.
                let new = if name_possible(&upper) && !names.contains(&upper) { upper } else { loop {
                    let mut n = *b"FSCK0000REN";
                    for (k, d) in (4..8).rev().zip([1, 10, 100, 1000]) {
                        n[k] = b'0' + (self.renamed / d % 10) as u8;
                    }
                    self.renamed += 1;
                    if !names.contains(&n) {
                        break n;
                    }
                } };
                self.problem(format!("{}: a name that can't be, or is there twice; now {}", name, core::str::from_utf8(&new).unwrap_or("")));
                (from..i).for_each(|s| raw[s * ENTRY] = 0xE5);
                raw[at..at + 11].copy_from_slice(&new);
                raw[at + 11] &= 0x3F;
                raw[at + 12] = 0;
            }
            names.insert(raw[at..at + 11].try_into().unwrap());

            if dir {
                let dots = !startless && start != 0 && !self.is_claimed(start) && {
                    let s = self.read(fs.cluster_lba(start), 1)?;
                    s[0] == b'.' && s[ENTRY] == b'.' && s[11] & ATTR_DIR != 0 && s[ENTRY + 11] & ATTR_DIR != 0
                };
                if !dots {
                    self.problem(format!("{}: a folder with no contents of its own; removed", name));
                    remove(&mut raw);
                    continue;
                }
                let (chain, into) = self.claim_chain(start, DIR_BYTES.div_ceil(fs.cluster_bytes()), &name);
                if into.is_some() {
                    self.problem(format!("{}: the folder's chain is broken; cut to {} cluster(s)", name, chain.len()));
                }
                if size != 0 {
                    self.problem(format!("{}: a folder with a size", name));
                    set_start(&mut raw[at..at + ENTRY], start, 0);
                }
                subdirs.push((chain, start, name));
                continue;
            }

            self.r.files += 1;
            let cb = fs.cluster_bytes();
            let need = (size as usize).div_ceil(cb);
            if need == 0 {
                if start != 0 {
                    self.problem(format!("{}: empty, but with clusters", name));
                    set_start(&mut raw[at..at + ENTRY], 0, 0);
                }
                continue;
            }
            let (chain, into) = self.claim_chain(start, need, &name);
            if chain.len() == need {
                continue;
            }
            // The clusters missing are another file's: copy them. Each file
            // keeps all it can read now; which of them they belong to can't
            // be told.
            if let Some(mut c) = into.filter(|&c| c != 0) {
                let mut theirs = Vec::new();
                while theirs.len() < need - chain.len() && fs.valid_cluster(c) && self.fat[c as usize] != 0 {
                    theirs.push(c);
                    c = self.fat[c as usize];
                }
                self.problem(format!("{}: shares {} cluster(s) with another file; copied", name, theirs.len()));
                self.shared.push(Shared {
                    lba: lbas[at / SECTOR],
                    off: at % SECTOR,
                    prev: chain.last().copied().unwrap_or(0),
                    from: theirs,
                    kept: chain.len(),
                    path: name,
                });
                continue;
            }
            let left = (chain.len() * cb) as u32;
            self.problem(format!("{}: only {} of its {} bytes are there; cut to that", name, left, size));
            set_start(&mut raw[at..at + ENTRY], if chain.is_empty() { 0 } else { start }, left);
        }
        if drop_long(&mut raw, &mut long, slots) {
            self.problem(format!("{}/: a long name without its file", path));
        }
        for (k, &lba) in lbas.iter().enumerate() {
            let s = &raw[k * SECTOR..(k + 1) * SECTOR];
            if s != &was[k * SECTOR..(k + 1) * SECTOR] {
                self.dirs_dirty.insert(lba, s.try_into().unwrap());
            }
        }
        Ok(subdirs)
    }

    // -----| what the walk leaves to do |-----

    /// Clusters in use that no file or folder has.
    fn free_lost(&mut self) {
        let mut lost = 0;
        for c in 2..self.fat.len() as u32 {
            let v = self.fat[c as usize];
            // One before the end marks is a bad cluster: it stays.
            if v != 0 && v != self.fs.eoc() - 8 && !self.is_claimed(c) {
                self.set(c, 0);
                lost += 1;
            }
        }
        if lost > 0 {
            self.problem(format!("{} cluster(s) in use by no file; freed", lost));
        }
    }

    /// Copies for files that share clusters with another.
    fn copy_shared(&mut self) -> Result<(), VfsError> {
        let mut next = 2u32;
        for s in core::mem::take(&mut self.shared) {
            let mut new: Vec<u32> = Vec::new();
            for &from in &s.from {
                while next < self.fat.len() as u32 && (self.fat[next as usize] != 0 || self.is_claimed(next)) {
                    next += 1;
                }
                if next >= self.fat.len() as u32 {
                    self.problem(format!("{}: no room for the copy; cut short", s.path));
                    break;
                }
                let data = self.read(self.fs.cluster_lba(from), self.fs.sectors_per_cluster as usize)?;
                self.write_sectors(self.fs.cluster_lba(next), &data)?;
                self.claim(next);
                new.push(next);
            }
            for (i, &c) in new.iter().enumerate() {
                self.set(c, new.get(i + 1).copied().unwrap_or(self.fs.eoc()));
            }
            if let (Some(&first), true) = (new.first(), s.prev != 0) {
                self.set(s.prev, first);
            }
            let mut sector = match self.dirs_dirty.get(&s.lba) {
                Some(d) => *d,
                None => self.read(s.lba, 1)?.try_into().unwrap(),
            };
            let e = &mut sector[s.off..s.off + ENTRY];
            let start = if s.prev != 0 { cluster(e) } else { new.first().copied().unwrap_or(0) };
            let have = ((s.kept + new.len()) * self.fs.cluster_bytes()) as u64;
            let size = have.min(le32(e, 28) as u64) as u32;
            set_start(e, start, size);
            self.dirs_dirty.insert(s.lba, sector);
        }
        Ok(())
    }

    fn write(&mut self) -> Result<(), VfsError> {
        if self.fat_dirty.is_empty() && self.dirs_dirty.is_empty() {
            return Ok(());
        }
        self.sync()?;
        let start = self.fs.reserved as u64;
        for &k in &self.fat_dirty {
            if k >= self.fs.sectors_per_fat {
                continue;
            }
            let lba = start + k as u64;
            let mut s = self.read(lba, 1)?;
            if self.fs.fat_type == FatType::Fat12 {
                // Byte by byte: entries straddle sectors.
                for (i, b) in s.iter_mut().enumerate() {
                    let at = k as usize * SECTOR + i;
                    let pair = at / 3 * 2;
                    let v = |c: usize| self.fat.get(c).copied();
                    let (Some(a), z) = (v(pair), v(pair + 1).unwrap_or(0)) else { continue };
                    *b = match at % 3 {
                        0 => a as u8,
                        1 => (a >> 8) as u8 & 0x0F | (z << 4) as u8,
                        _ => (z >> 4) as u8,
                    };
                }
            } else {
                let width = self.at(1);
                for i in 0..SECTOR / width {
                    if let Some(&v) = self.fat.get(k as usize * (SECTOR / width) + i) {
                        self.fs.fat_put(&mut s, i * width, v);
                    }
                }
            }
            for copy in 0..self.fs.fat_count as u64 {
                self.write_sectors(lba + copy * self.fs.sectors_per_fat as u64, &s)?;
            }
        }
        self.sync()?;
        for (&lba, s) in &self.dirs_dirty {
            self.write_sectors(lba, s)?;
        }
        self.sync()
    }
}

fn cluster(e: &[u8]) -> u32 {
    le16(e, 26) as u32 | (le16(e, 20) as u32) << 16
}

fn set_start(e: &mut [u8], first: u32, size: u32) {
    e[20..22].copy_from_slice(&((first >> 16) as u16).to_le_bytes());
    e[26..28].copy_from_slice(&(first as u16).to_le_bytes());
    e[28..32].copy_from_slice(&size.to_le_bytes());
}

/// Can this be a short name? (Small letters can't; 0x05 stands for a first byte of 0xE5.)
fn name_possible(short: &[u8; 11]) -> bool {
    short[0] != b' '
        && short.iter().enumerate().all(|(i, &c)| (c >= 0x20 || (i == 0 && c == 0x05)) && c != 0x7F && !c.is_ascii_lowercase() && !b"\"*+,./:;<=>?[\\]|".contains(&c))
}

/// An entry's name, for messages: its long one if it has one.
fn readable(slots: &[u8]) -> String {
    let n = slots.len() / ENTRY;
    let mut units: Vec<u16> = Vec::new();
    for e in slots[..(n - 1) * ENTRY].chunks(ENTRY).rev() {
        units.extend([1, 3, 5, 7, 9, 14, 16, 18, 20, 22, 24, 28, 30].map(|o| le16(e, o)));
    }
    if let Some(end) = units.iter().position(|&u| u == 0) {
        units.truncate(end);
    }
    if !units.is_empty() {
        return String::from_utf16_lossy(&units);
    }
    let e = &slots[(n - 1) * ENTRY..];
    let part = |b: &[u8]| -> String { b.iter().map(|&c| if c.is_ascii_graphic() || c == b' ' { c as char } else { '?' }).collect::<String>().trim_end().into() };
    let (base, ext) = (part(&e[..8]), part(&e[8..11]));
    if ext.is_empty() { base } else { format!("{}.{}", base, ext) }
}
