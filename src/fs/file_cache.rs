// =============================================================================
// VEILOS: what was read from the disks, kept in memory
// =============================================================================
//
// Below every disk's sector cache (block.rs), which is small in Security Mode
// and for what is written, is this: the pages of the disks read last, so a
// program or a file opened again comes from memory. It holds only what is on
// the disk already. Nothing waits here to be written, so any page can go at
// any time, and nothing here is lost with the power.
//
// It is one cache for all disks, by disk and place on it, not by file: a file
// renamed, deleted or replaced needs no special care, as whatever changes a
// disk goes through `block::Disk`, which has the sectors it writes forgotten
// here. (Forgotten rather than changed: what is read back to check a write
// then comes from the disk.)
//
// The memory is what nobody else wants. Pages are frames of their own, not
// kernel heap; there are never more than a sixteenth of the PC's memory of
// them, or 256 MiB; it takes none once less than a sixteenth is free, gives
// some back when that happens later (`tick`), and gives up what it has when
// an allocation would fail (memory.rs, `allocate_frame`). So it counts as
// memory that's available (memory.rs, `available_frame_count`).
//
// Which page goes: the hand goes round them, passing over once each page used
// since it last came by (the "clock" way of dropping the least recently used),
// so making room takes no search or sort however many there are.
//
// The lock is only held while memory is copied, never during a disk command.
// Nothing here allocates a frame in a way that could come back here.

use alloc::{collections::BTreeMap, vec::Vec};
use core::sync::atomic::{AtomicU16, AtomicUsize, Ordering};
use spin::Mutex;

use crate::fs::block::SECTOR;
use crate::mm::memory;

const PAGE: usize = 4096;
/// Sectors in a page.
const SECTORS: u64 = (PAGE / SECTOR) as u64;
/// Never more pages than this: 256 MiB.
const MOST: usize = 65_536;
/// A longer read isn't kept: it's a whole large file (a font, a picture),
/// which would push out many smaller ones, and which a disk reads at its best.
const LONGEST: usize = 1 << 20;

/// A page of a disk.
struct Kept {
    key: u64,
    data: memory::SpareFrame,
    /// Which of its sectors are here, a bit each.
    valid: u8,
    /// Since the hand came by.
    used: bool,
}

struct Cache {
    /// Where in `pages` each is, by key.
    index: BTreeMap<u64, u32>,
    pages: Vec<Kept>,
    hand: usize,
}

static CACHE: Mutex<Cache> = Mutex::new(Cache { index: BTreeMap::new(), pages: Vec::new(), hand: 0 });
/// `CACHE.pages.len()`, for those who can't wait for the lock.
static KEPT: AtomicUsize = AtomicUsize::new(0);
static NEXT_DISK: AtomicU16 = AtomicU16::new(1);

/// A number for a disk, never another's. None once they have run out: that
/// disk isn't kept.
pub fn new_disk() -> Option<u16> {
    NEXT_DISK.fetch_update(Ordering::Relaxed, Ordering::Relaxed, |n| n.checked_add(1)).ok()
}

/// Pages here now, all of which can be had back.
pub fn kept() -> usize {
    KEPT.load(Ordering::Relaxed)
}

/// The most there may be.
pub fn limit() -> usize {
    (memory::total_frame_count() / 16).min(MOST)
}

/// Frames to leave free.
fn reserve() -> usize {
    memory::total_frame_count() / 16
}

fn key(disk: u16, lba: u64) -> u64 {
    (disk as u64) << 48 | lba / SECTORS
}

/// The pages `sectors` sectors from `lba` on are in: (a sector in it, the
/// first one's place in the page, how many, how far into the whole).
fn parts(lba: u64, sectors: u64) -> impl Iterator<Item = (u64, usize, usize, usize)> {
    let mut at = lba;
    core::iter::from_fn(move || {
        let end = lba + sectors;
        (at < end).then(|| {
            let first = at % SECTORS;
            let n = (SECTORS - first).min(end - at);
            let part = (at, first as usize, n as usize, (at - lba) as usize);
            at += n;
            part
        })
    })
}

fn bits(first: usize, n: usize) -> u8 {
    (((1u16 << n) - 1) << first) as u8
}

impl Cache {
    /// Take out the page at `i`.
    fn take(&mut self, i: usize) -> Kept {
        let page = self.pages.swap_remove(i);
        self.index.remove(&page.key);
        if let Some(moved) = self.pages.get(i) {
            self.index.insert(moved.key, i as u32);
        }
        KEPT.store(self.pages.len(), Ordering::Relaxed);
        page
    }

    /// The page to go next. (There is one.)
    fn oldest(&mut self) -> usize {
        loop {
            if self.hand >= self.pages.len() {
                self.hand = 0;
            }
            if !core::mem::take(&mut self.pages[self.hand].used) {
                return self.hand;
            }
            self.hand += 1;
        }
    }

    /// A page for `key`, with nothing in it yet. None: there's no memory for it.
    fn add(&mut self, key: u64) -> Option<usize> {
        if self.pages.len() < limit() && self.pages.try_reserve(1).is_ok() {
            if let Some(data) = memory::SpareFrame::new(reserve()) {
                let i = self.pages.len();
                self.pages.push(Kept { key, data, valid: 0, used: false });
                self.index.insert(key, i as u32);
                KEPT.store(self.pages.len(), Ordering::Relaxed);
                return Some(i);
            }
        }
        if self.pages.is_empty() {
            return None;
        }
        let i = self.oldest();
        self.hand = i + 1;
        let p = &mut self.pages[i];
        self.index.remove(&p.key);
        (p.key, p.valid) = (key, 0);
        self.index.insert(key, i as u32);
        Some(i)
    }
}

/// Fill `buf` from `lba` on, if all of it is here.
pub fn read(disk: u16, lba: u64, buf: &mut [u8]) -> bool {
    let sectors = (buf.len() / SECTOR) as u64;
    let mut c = CACHE.lock();
    let here = |c: &Cache, at, first, n| {
        let want = bits(first, n);
        c.index.get(&key(disk, at)).map(|&i| i as usize).filter(|&i| c.pages[i].valid & want == want)
    };
    if !parts(lba, sectors).all(|(at, first, n, _)| here(&c, at, first, n).is_some()) {
        return false;
    }
    for (at, first, n, from) in parts(lba, sectors) {
        let Some(i) = here(&c, at, first, n) else { return false };
        let p = &mut c.pages[i];
        p.used = true;
        buf[from * SECTOR..(from + n) * SECTOR].copy_from_slice(&p.data.bytes()[first * SECTOR..(first + n) * SECTOR]);
    }
    true
}

/// `data` was read from the disk at `lba`: keep it. False if not all of it is.
pub fn keep(disk: u16, lba: u64, data: &[u8]) -> bool {
    if data.len() > LONGEST {
        return false;
    }
    let mut c = CACHE.lock();
    for (at, first, n, from) in parts(lba, (data.len() / SECTOR) as u64) {
        let key = key(disk, at);
        let known = c.index.get(&key).map(|&i| i as usize);
        let Some(i) = known.or_else(|| c.add(key)) else { return false };
        let p = &mut c.pages[i];
        p.data.bytes()[first * SECTOR..(first + n) * SECTOR].copy_from_slice(&data[from * SECTOR..(from + n) * SECTOR]);
        p.valid |= bits(first, n);
    }
    true
}

/// These sectors are written, or may be different when next read.
pub fn forget(disk: u16, lba: u64, sectors: u64) {
    if sectors == 0 || kept() == 0 {
        return;
    }
    let last = lba + (sectors - 1);
    let mut freed = Vec::new();
    let mut c = CACHE.lock();
    let hit: Vec<u64> = c.index.range(key(disk, lba)..=key(disk, last)).map(|(&k, _)| k).collect();
    for k in hit {
        let Some(&i) = c.index.get(&k) else { continue };
        let start = (k & ((1 << 48) - 1)) * SECTORS;
        let (from, to) = (lba.max(start) - start, last.min(start + SECTORS - 1) - start);
        let p = &mut c.pages[i as usize];
        p.valid &= !bits(from as usize, (to - from + 1) as usize);
        if p.valid == 0 {
            freed.push(c.take(i as usize));
        }
    }
    // Freeing zeroes them: not with the lock held.
    drop(c);
    drop(freed);
}

/// Give back up to `most` pages: whether there were any. For an allocation
/// that failed, whose caller may hold any lock or be an interrupt, so this
/// waits for the lock only as long as another CPU may be copying.
pub fn give_back(most: usize) -> bool {
    let mut given = 0;
    while given < most && kept() != 0 {
        let Some(mut c) = (0..100_000).find_map(|_| {
            core::hint::spin_loop();
            CACHE.try_lock()
        }) else { break };
        // A few at a time, freed without the lock. (No Vec: the heap may be
        // short too.)
        let some: [Option<Kept>; 32] = core::array::from_fn(|n| {
            (given + n < most && !c.pages.is_empty()).then(|| {
                let i = c.oldest();
                c.take(i)
            })
        });
        drop(c);
        given += some.iter().flatten().count();
    }
    given != 0
}

/// Once a second: if programs have taken what was to stay free, give them
/// room before they run into the end of it.
pub fn tick() {
    let short = reserve().saturating_sub(memory::free_frame_count());
    if short != 0 {
        give_back(short);
    }
}
