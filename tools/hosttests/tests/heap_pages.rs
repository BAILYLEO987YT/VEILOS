//! The kernel heap's pages (src/mm/heap_pages.rs) against a plain list of
//! what each page is, through many random blocks taken, resized and freed,
//! and memory given back in between.

#[path = "../../../src/mm/heap_pages.rs"]
mod heap_pages;

use heap_pages::Pages;

#[derive(Clone, Copy, PartialEq, Debug)]
enum Page {
    Used,
    Spare,
    Empty,
    /// Its memory is being taken: nobody's.
    Leaving,
}
use Page::*;

const LEN: usize = 1000; // not a whole number of words
const MOST: usize = 700;

struct Both {
    pages: Pages<16>,
    model: Vec<Page>,
}

impl Both {
    fn check(&self) {
        let n = |k| self.model.iter().filter(|&&p| p == k).count();
        assert_eq!(self.pages.in_use(), n(Used));
        assert_eq!(self.pages.backed(), n(Used) + n(Spare));
    }

    /// Where the lowest run is, looked for one page at a time.
    fn lowest(&self, count: usize, align: usize) -> Option<usize> {
        let free = |p: &Page| matches!(p, Spare | Empty);
        let used = self.model.iter().filter(|&&p| p == Used).count();
        (0..LEN).step_by(align).find(|&s| s + count <= LEN && self.model[s..s + count].iter().all(free)).filter(|_| used + count <= MOST)
    }

    /// Back [from, to), as allocator.rs does: only pages that had no memory
    /// are asked about.
    fn back(&mut self, from: usize, to: usize) {
        let mut at = from;
        while let Some(p) = self.pages.next_empty(at, to) {
            assert_eq!(self.model[p], Empty, "page {p}");
            self.pages.back(p);
            self.model[p] = Spare;
            at = p + 1;
        }
        assert!(self.model[from..to].iter().all(|&p| p == Spare));
        self.model[from..to].fill(Used);
    }
}

fn random(seed: &mut u64) -> usize {
    *seed ^= *seed << 13;
    *seed ^= *seed >> 7;
    *seed ^= *seed << 17;
    (*seed >> 11) as usize
}

#[test]
fn as_the_plain_list() {
    let (mut moved, mut refused, mut evicted) = (0, 0, 0);
    for start in 1..=20u64 {
        let mut seed = start * 0x9E37_79B9;
        let mut b = Both { pages: Pages::new(), model: vec![Empty; LEN] };
        b.pages.init(LEN, MOST);
        let mut blocks: Vec<(usize, usize)> = Vec::new();
        for _ in 0..3000 {
            match random(&mut seed) % 8 {
                0..=2 => {
                    let count = if random(&mut seed) % 4 == 0 { 1 + random(&mut seed) % 200 } else { 1 + random(&mut seed) % 8 };
                    let align = [1, 1, 1, 2, 16, 64][random(&mut seed) % 6];
                    let want = b.lowest(count, align);
                    let got = b.pages.take(count, align);
                    assert_eq!(got, want, "{count} pages at a multiple of {align}");
                    match got {
                        Some(s) => {
                            b.back(s, s + count);
                            blocks.push((s, count));
                        }
                        None => refused += 1,
                    }
                }
                3..=4 if !blocks.is_empty() => {
                    let (s, n) = blocks.swap_remove(random(&mut seed) % blocks.len());
                    b.pages.give(s, s + n);
                    b.model[s..s + n].fill(Spare);
                }
                5 if !blocks.is_empty() => {
                    let i = random(&mut seed) % blocks.len();
                    let (s, old) = blocks[i];
                    let new = old + 1 + random(&mut seed) % 20;
                    let used = b.model.iter().filter(|&&p| p == Used).count();
                    let room = s + new <= LEN && used + new - old <= MOST && b.model[s + old..s + new].iter().all(|p| matches!(p, Spare | Empty));
                    assert_eq!(b.pages.extend(s, old, new), room);
                    if room {
                        b.back(s + old, s + new);
                        blocks[i].1 = new;
                        moved += 1;
                    }
                }
                6 => {
                    // Memory taken back, now and then not after all, with a
                    // block wanted meanwhile.
                    let (most, end) = (random(&mut seed) % 100, random(&mut seed) % (LEN + 100));
                    let mut spare: Vec<usize> = (0..LEN.min(end)).filter(|&p| b.model[p] == Spare).collect();
                    let mut left = Vec::new();
                    b.pages.evict(most, end, |p| left.push(p));
                    spare.reverse();
                    spare.truncate(most);
                    assert_eq!(left, spare);
                    evicted += left.len();
                    left.iter().for_each(|&p| b.model[p] = Leaving);
                    b.check();
                    let want = b.lowest(3, 1);
                    assert_eq!(b.pages.take(3, 1), want);
                    if let Some(s) = want {
                        b.back(s, s + 3);
                        blocks.push((s, 3));
                    }
                    let kept = random(&mut seed) % 5 == 0;
                    for p in left {
                        b.pages.emptied(p, kept);
                        b.model[p] = if kept { Spare } else { Empty };
                    }
                }
                _ => {}
            }
            b.check();
        }
        for (s, n) in blocks.drain(..) {
            b.pages.give(s, s + n);
        }
        assert_eq!(b.pages.in_use(), 0);
    }
    assert!(moved > 100 && refused > 100 && evicted > 1000, "{moved} {refused} {evicted}");
}

/// Only what nobody used between two questions is unneeded.
#[test]
fn unneeded_is_what_stayed_spare() {
    let mut p = Pages::<16>::new();
    p.init(LEN, MOST);
    let mut take = |p: &mut Pages<16>, n| {
        let s = p.take(n, 1).unwrap();
        while let Some(e) = p.next_empty(s, s + n) {
            p.back(e);
        }
        s
    };
    let a = take(&mut p, 500);
    p.give(a, a + 500);
    assert_eq!(p.unneeded(10), 0, "it was in use a moment ago");
    let b = take(&mut p, 300);
    p.give(b, b + 300);
    assert_eq!(p.unneeded(10), 190, "300 of the 500 were wanted again");
    assert_eq!(p.unneeded(10), 490, "none were since");
}
