//! Disks for the test: a file, with every write recorded.

use crate::fs::vfs::BlockDevice;
use std::{cell::RefCell, fs::File, os::unix::fs::FileExt, sync::{Arc, Mutex}};

pub const SECTOR: usize = 512;

/// What the drive was told, in order, and where the workload was.
pub enum Event {
    Write(u64, Vec<u8>),
    Flush,
    /// Operation n begins.
    Begin(usize),
    /// Operation n returned, and is one that Security Mode hands to the drive
    /// before it returns.
    Logged(usize),
    /// A `flush_all` returned true: operations up to n must outlive a cut.
    Durable(usize),
}

pub type Log = Arc<Mutex<Vec<Event>>>;

/// The drive under the kernel's `block::Disk` while the workload runs.
pub struct Recorder {
    pub file: File,
    pub log: Log,
}

impl crate::fs::block::Transport for Recorder {
    fn read(&mut self, lba: u64, buf: &mut [u8]) -> bool {
        self.file.read_exact_at(buf, lba * 512).is_ok()
    }
    fn write(&mut self, lba: u64, buf: &[u8]) -> bool {
        self.log.lock().unwrap().push(Event::Write(lba, buf.to_vec()));
        self.file.write_all_at(buf, lba * 512).is_ok()
    }
    fn flush(&mut self) -> bool {
        self.log.lock().unwrap().push(Event::Flush);
        true
    }
}

/// A disk after a cut: reads and writes go to the file at once, and can all
/// be undone.
pub struct Scratch {
    pub file: File,
    base: u64,
    inner: RefCell<Inner>,
}

#[derive(Default)]
struct Inner {
    undo: Vec<(u64, Vec<u8>)>,
    log: Vec<Event>,
}

// One thread uses it; the trait wants it to be shareable.
unsafe impl Sync for Scratch {}

impl Scratch {
    pub fn new(file: File, base: u64) -> Self {
        Self { file, base, inner: RefCell::default() }
    }

    pub fn put(&self, lba: u64, data: &[u8]) {
        let mut old = vec![0; data.len()];
        self.file.read_exact_at(&mut old, lba * 512).unwrap();
        self.inner.borrow_mut().undo.push((lba, old));
        self.file.write_all_at(data, lba * 512).unwrap();
    }

    /// How much was written so far; `undo_to` goes back there.
    pub fn mark(&self) -> usize {
        self.inner.borrow().undo.len()
    }

    pub fn undo_to(&self, mark: usize) {
        let mut inner = self.inner.borrow_mut();
        while inner.undo.len() > mark {
            let (lba, old) = inner.undo.pop().unwrap();
            self.file.write_all_at(&old, lba * 512).unwrap();
        }
    }

    pub fn take_log(&self) -> Vec<Event> {
        std::mem::take(&mut self.inner.borrow_mut().log)
    }
}

impl BlockDevice for Scratch {
    fn read_sectors(&self, lba: u64, count: u32, to: u64) -> bool {
        let buf = unsafe { std::slice::from_raw_parts_mut(to as *mut u8, count as usize * SECTOR) };
        self.file.read_exact_at(buf, (self.base + lba) * 512).is_ok()
    }
    fn write_sectors(&self, lba: u64, count: u32, from: u64) -> bool {
        let buf = unsafe { std::slice::from_raw_parts(from as *const u8, count as usize * SECTOR) };
        self.put(self.base + lba, buf);
        self.inner.borrow_mut().log.push(Event::Write(self.base + lba, buf.to_vec()));
        true
    }
    #[cfg(has_journal)]
    fn sync(&self) -> bool {
        self.inner.borrow_mut().log.push(Event::Flush);
        true
    }
}

/// A small, repeatable source of random numbers (xorshift64*).
pub struct Rng(pub u64);
impl Rng {
    pub fn next(&mut self) -> u64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }
    pub fn below(&mut self, n: usize) -> usize {
        (self.next() >> 16) as usize % n.max(1)
    }
}
