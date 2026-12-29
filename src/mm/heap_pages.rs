//! Which pages of the kernel heap's address range are given out, and which
//! have memory behind them: the heap's book-keeping, with nothing of the
//! hardware in it (allocator.rs has that), so tools/hosttests can test it.
//!
//! A page is one of
//!   used    given out, with memory behind it,
//!   spare   free, its memory kept for the next who wants a page,
//!   empty   free, with no memory behind it.
//!
//! Pages are given out from the lowest address that fits, so what's in use
//! gathers at the bottom and the spare ones at the top can be given back.

/// `WORDS` * 64 pages, a bit each.
pub struct Pages<const WORDS: usize> {
    used: [u64; WORDS],
    /// Has memory behind it.
    backed: [u64; WORDS],
    /// Pages there are (the rest of the bits aren't).
    len: usize,
    /// The most that may be used at once.
    most: usize,
    /// No page below this is free.
    low: usize,
    in_use: usize,
    spare: usize,
    /// The fewest there were spare since `unneeded` last asked.
    least_spare: usize,
}

/// The bits of word `w` that are in [start, end).
fn mask(w: usize, start: usize, end: usize) -> u64 {
    let from = start.max(w * 64) - w * 64;
    let to = end.min(w * 64 + 64) - w * 64;
    (u64::MAX >> (64 - (to - from))) << from
}

fn fill(bits: &mut [u64], start: usize, end: usize, set: bool) {
    if start >= end {
        return;
    }
    for w in start / 64..=(end - 1) / 64 {
        let m = mask(w, start, end);
        if set { bits[w] |= m } else { bits[w] &= !m }
    }
}

fn count(bits: &[u64], start: usize, end: usize) -> usize {
    if start >= end {
        return 0;
    }
    (start / 64..=(end - 1) / 64).map(|w| (bits[w] & mask(w, start, end)).count_ones() as usize).sum()
}

/// The first page in [from, to) whose bit is `set`; `to` if none is.
fn first(bits: &[u64], set: bool, from: usize, to: usize) -> usize {
    let mut at = from;
    while at < to {
        let word = if set { bits[at / 64] } else { !bits[at / 64] };
        let rest = word >> (at % 64);
        if rest != 0 {
            return (at + rest.trailing_zeros() as usize).min(to);
        }
        at = (at / 64 + 1) * 64;
    }
    to
}

impl<const WORDS: usize> Pages<WORDS> {
    pub const fn new() -> Self {
        Self { used: [0; WORDS], backed: [0; WORDS], len: 0, most: 0, low: 0, in_use: 0, spare: 0, least_spare: 0 }
    }

    /// `len` pages, of which up to `most` may be used at once.
    pub fn init(&mut self, len: usize, most: usize) {
        self.len = len.min(WORDS * 64);
        self.most = most.min(self.len);
    }

    pub fn in_use(&self) -> usize {
        self.in_use
    }

    /// Pages with memory behind them.
    pub fn backed(&self) -> usize {
        self.in_use + self.spare
    }

    /// Mark [start, end), all free, used. Those with no memory behind them
    /// are the caller's to back (`next_empty`), or to give back whole.
    fn claim(&mut self, start: usize, end: usize) {
        let backed = count(&self.backed, start, end);
        fill(&mut self.used, start, end, true);
        self.in_use += end - start;
        self.spare -= backed;
        self.least_spare = self.least_spare.min(self.spare);
    }

    /// `count` free pages in a row, the first a multiple of `align`, now
    /// used. None if there's no such run, or that would be too many.
    pub fn take(&mut self, count: usize, align: usize) -> Option<usize> {
        if count == 0 || count > self.most - self.in_use {
            return None;
        }
        self.low = first(&self.used, false, self.low, self.len);
        let mut start = self.low;
        loop {
            start = first(&self.used, false, start, self.len).next_multiple_of(align);
            let end = start.checked_add(count).filter(|&e| e <= self.len)?;
            let taken = first(&self.used, true, start, end);
            if taken == end {
                self.claim(start, end);
                return Some(start);
            }
            start = taken + 1;
        }
    }

    /// The pages [start + old, start + new) too, for a block that is
    /// [start, start + old): false, nothing changed, if they aren't all free.
    pub fn extend(&mut self, start: usize, old: usize, new: usize) -> bool {
        let (from, to) = (start + old, start + new);
        if to > self.len || new - old > self.most - self.in_use || first(&self.used, true, from, to) != to {
            return false;
        }
        self.claim(from, to);
        true
    }

    /// The first page of [from, to) with no memory behind it.
    pub fn next_empty(&self, from: usize, to: usize) -> Option<usize> {
        Some(first(&self.backed, false, from, to)).filter(|&p| p < to)
    }

    /// `page`, which is used, has memory behind it now.
    pub fn back(&mut self, page: usize) {
        fill(&mut self.backed, page, page + 1, true);
    }

    /// [start, end) isn't used any more.
    pub fn give(&mut self, start: usize, end: usize) {
        debug_assert!(first(&self.used, false, start, end) == end);
        fill(&mut self.used, start, end, false);
        self.in_use -= end - start;
        self.spare += count(&self.backed, start, end);
        self.low = self.low.min(start);
    }

    /// How many of the spare pages nobody wanted since this was last asked,
    /// beyond `keep`.
    pub fn unneeded(&mut self, keep: usize) -> usize {
        core::mem::replace(&mut self.least_spare, self.spare).saturating_sub(keep)
    }

    /// Take up to `most` spare pages out, from the top down and below `end`:
    /// `f` is told each. They have no memory behind them now, and nobody gets
    /// them until `emptied`. Where it stopped: the lowest it took, or 0 with
    /// none left to take.
    pub fn evict(&mut self, most: usize, end: usize, mut f: impl FnMut(usize)) -> usize {
        let mut left = most.min(self.spare);
        let mut w = end.min(self.len).div_ceil(64);
        while left != 0 && w != 0 {
            w -= 1;
            let mut can = self.backed[w] & !self.used[w];
            if end < w * 64 + 64 {
                can &= mask(w, w * 64, end);
            }
            while can != 0 && left != 0 {
                let bit = 63 - can.leading_zeros() as usize;
                can &= !(1 << bit);
                let page = w * 64 + bit;
                self.backed[w] &= !(1 << bit);
                self.used[w] |= 1 << bit;
                self.spare -= 1;
                left -= 1;
                f(page);
                if left == 0 {
                    self.least_spare = self.least_spare.min(self.spare);
                    return page;
                }
            }
        }
        self.least_spare = self.least_spare.min(self.spare);
        0
    }

    /// `page`, taken out by `evict`, may be given out again; `backed`: its
    /// memory is still there after all.
    pub fn emptied(&mut self, page: usize, backed: bool) {
        fill(&mut self.used, page, page + 1, false);
        if backed {
            fill(&mut self.backed, page, page + 1, true);
            self.spare += 1;
        }
        self.low = self.low.min(page);
    }
}
