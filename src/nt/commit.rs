// =============================================================================
// VEILOS: which pages are committed (WIN32_DESIGN.md, "Virtual memory")
// =============================================================================
//
// The committed private pages of an address space, as runs that share a
// protection, and how much of the machine's memory has been promised to
// programs. The pages themselves are nt/demand.rs's: a committed page has no
// memory of its own until it's touched.

use alloc::collections::BTreeMap;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicU64, Ordering};

/// Committed ranges: start -> (end, PAGE_* protection). They don't overlap,
/// and neighbours with the same protection are one run.
#[derive(Default)]
pub struct Runs {
    map: BTreeMap<u64, (u64, u32)>,
    bytes: u64,
}

impl Runs {
    /// The run holding `addr`: (start, end, protection).
    pub fn get(&self, addr: u64) -> Option<(u64, u64, u32)> {
        let (&start, &(end, protect)) = self.map.range(..=addr).next_back()?;
        (addr < end).then_some((start, end, protect))
    }

    /// Where the first run after `addr` starts.
    pub fn next_after(&self, addr: u64) -> Option<u64> {
        self.map.range(addr + 1..).next().map(|(&s, _)| s)
    }

    /// How many bytes of [start, end) are committed.
    pub fn committed_in(&self, start: u64, end: u64) -> u64 {
        let first = self.get(start).map_or(0, |(_, e, _)| e.min(end) - start);
        first + self.map.range(start + 1..end.max(start + 1)).map(|(&s, &(e, _))| e.min(end) - s).sum::<u64>()
    }

    pub fn total(&self) -> u64 {
        self.bytes
    }

    /// Each run in [start, end), cut to it: (start, end, protection).
    pub fn within(&self, start: u64, end: u64) -> Vec<(u64, u64, u32)> {
        let from = self.get(start).map_or(start, |(s, _, _)| s);
        self.map.range(from..end).map(|(&s, &(e, p))| (s.max(start), e.min(end), p)).collect()
    }

    /// Cut the run holding `at` in two there.
    fn split(&mut self, at: u64) {
        if let Some((start, end, protect)) = self.get(at).filter(|r| r.0 != at) {
            self.map.insert(start, (at, protect));
            self.map.insert(at, (end, protect));
        }
    }

    /// [start, end) isn't committed any more. How many bytes of it were.
    pub fn clear(&mut self, start: u64, end: u64) -> u64 {
        self.split(start);
        self.split(end);
        let mut gone = 0;
        while let Some((&s, &(e, _))) = self.map.range(start..end).next() {
            self.map.remove(&s);
            gone += e - s;
        }
        self.bytes -= gone;
        gone
    }

    /// [start, end) is committed with `protect`.
    pub fn set(&mut self, start: u64, end: u64, protect: u32) {
        self.clear(start, end);
        self.bytes += end - start;
        let (mut s, mut e) = (start, end);
        if let Some((&before, &(be, bp))) = self.map.range(..start).next_back() {
            if be == start && bp == protect {
                s = before;
            }
        }
        if let Some(&(ae, ap)) = self.map.get(&end) {
            if ap == protect {
                self.map.remove(&end);
                e = ae;
            }
        }
        self.map.insert(s, (e, protect));
    }
}

/// Bytes committed by every program.
static COMMITTED: AtomicU64 = AtomicU64::new(0);

/// The most that may be. With no page file, that's the machine's memory: a
/// page promised must be there when it's touched.
pub fn limit() -> u64 {
    crate::mm::memory::total_frame_count() as u64 * 4096
}

pub fn committed() -> u64 {
    COMMITTED.load(Ordering::Relaxed)
}

/// Promise `bytes` more; false if that's past the limit.
pub fn charge(bytes: u64) -> bool {
    COMMITTED.fetch_update(Ordering::AcqRel, Ordering::Relaxed, |c| c.checked_add(bytes).filter(|&n| n <= limit())).is_ok()
}

pub fn uncharge(bytes: u64) {
    COMMITTED.fetch_sub(bytes, Ordering::AcqRel);
}
