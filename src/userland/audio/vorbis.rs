//! Ogg Vorbis: everything in the Vorbis I specification but floor type 0
//! (only encoders from before its 1.0 in 2002 wrote it), in fixed point.
//!
//! The first stream in the file is played; one that starts after it ends (a
//! "chained" file) isn't.

use alloc::vec;
use alloc::vec::Vec;

use super::bits::Lsb;
use super::fixed::{mul, q30, sample, sin, sin_cos, PI};
use super::ogg::{find_page, Packets};
use super::tags::{self, Tags};
use super::{Decoder, Error, Format, Input, Order, Result, MAX_CHANNELS};

fn damaged() -> Error {
    Error::Damaged("The Ogg Vorbis file is damaged")
}

/// What codebooks may take between them, in values.
const BOOK_VALUES_MAX: usize = 1 << 21;
/// The most entries of one (encoders use up to a few thousand).
const ENTRIES_MAX: usize = 1 << 17;

// -----| codebooks |-----

/// Bits looked up at once.
const FAST: u32 = 9;

struct Codebook {
    dims: usize,
    /// (code, entry, length), by code; the codes start at the top bit.
    codes: Vec<(u32, u32, u8)>,
    /// For the next FAST bits (first bit highest): the place in `codes` + 1,
    /// or 0 for a longer code.
    fast: Vec<u32>,
    /// The entries' vectors (Q20), one after the other; empty with no lookup.
    values: Vec<i64>,
}

/// A Vorbis float (a 21-bit mantissa and an exponent) times `m`, in Q20.
fn float32(v: u32, m: u32) -> i64 {
    let mant = (v & 0x1F_FFFF) as i64 * m as i64;
    let mant = if v >> 31 != 0 { -mant } else { mant };
    let shift = (v >> 21 & 0x3FF) as i32 - 788 + 20;
    let r = if shift >= 0 {
        (mant as i128) << shift.min(60)
    } else if shift < -62 {
        0
    } else {
        ((mant as i128) + (1 << (-shift - 1))) >> -shift
    };
    r.clamp(-(1 << 40), 1 << 40) as i64
}

/// Bits needed to hold `v`: 0 for 0, 1 for 1, 2 for 2 and 3...
fn ilog(v: u32) -> u32 {
    32 - v.leading_zeros()
}

impl Codebook {
    fn read(r: &mut Lsb, budget: &mut usize) -> Result<Codebook> {
        if r.get(24) != 0x56_4342 {
            return Err(damaged());
        }
        let dims = r.get(16) as usize;
        let entries = r.get(24) as usize;
        if entries == 0 || entries > ENTRIES_MAX || entries > *budget {
            return Err(damaged());
        }
        *budget -= entries;
        let mut lengths = vec![0u8; entries];
        if r.flag() {
            // In order of length: how many have each.
            let mut len = r.get(5) + 1;
            let mut at = 0;
            while at < entries {
                let n = r.get(ilog((entries - at) as u32)) as usize;
                if n > entries - at || len > 32 || r.overrun() {
                    return Err(damaged());
                }
                lengths[at..at + n].fill(len as u8);
                at += n;
                len += 1;
            }
        } else {
            let sparse = r.flag();
            for l in lengths.iter_mut() {
                if !sparse || r.flag() {
                    *l = r.get(5) as u8 + 1;
                }
                if r.overrun() {
                    return Err(damaged());
                }
            }
        }
        let codes = assign(&lengths)?;
        let mut fast = vec![0u32; 1 << FAST];
        for (i, &(code, _, len)) in codes.iter().enumerate() {
            if len as u32 <= FAST {
                let at = (code >> (32 - FAST)) as usize;
                let n = 1usize << (FAST - len as u32);
                if let Some(f) = fast.get_mut(at..at + n) {
                    f.fill(i as u32 + 1);
                }
            }
        }
        let lookup = r.get(4);
        let mut values = Vec::new();
        if lookup == 1 || lookup == 2 {
            let (min, delta) = (r.get(32), r.get(32));
            let bits = r.get(4) + 1;
            let sequence = r.flag();
            let size = entries.saturating_mul(dims);
            if size > *budget || dims == 0 {
                return Err(damaged());
            }
            *budget -= size;
            let count = if lookup == 1 { root(entries, dims) } else { size };
            let mut multiplicands = Vec::with_capacity(count);
            for _ in 0..count {
                multiplicands.push(r.get(bits));
                if r.overrun() {
                    return Err(damaged());
                }
            }
            let min = float32(min, 1);
            values.reserve_exact(size);
            for e in 0..entries {
                let (mut last, mut div) = (0i64, 1usize);
                for d in 0..dims {
                    let m = if lookup == 1 { multiplicands[e / div % count] } else { multiplicands[e * dims + d] };
                    div = div.saturating_mul(count);
                    let v = float32(delta, m).wrapping_add(min).wrapping_add(last);
                    if sequence {
                        last = v;
                    }
                    values.push(v);
                }
            }
        } else if lookup != 0 {
            return Err(damaged());
        }
        Ok(Codebook { dims, codes, fast, values })
    }

    /// The next entry's number; None where there's no such code, or no more.
    #[inline]
    fn entry(&self, r: &mut Lsb) -> Option<usize> {
        let look = r.peek().reverse_bits();
        let at = match self.fast[(look >> (32 - FAST)) as usize] {
            0 => {
                let n = self.codes.partition_point(|c| c.0 <= look);
                n.checked_sub(1)?
            }
            n => n as usize - 1,
        };
        let (code, entry, len) = self.codes[at];
        // (A tree with holes: these bits may be in one.)
        if (look ^ code) >> (32 - len as u32) != 0 {
            return None;
        }
        r.skip(len as u32);
        (!r.overrun()).then_some(entry as usize)
    }

    fn vector(&self, r: &mut Lsb) -> Option<&[i64]> {
        let e = self.entry(r)?;
        self.values.get(e * self.dims..(e + 1) * self.dims)
    }
}

/// The largest n with n^dims <= entries.
fn root(entries: usize, dims: usize) -> usize {
    let fits = |n: usize| {
        let mut p = 1usize;
        for _ in 0..dims {
            p = p.saturating_mul(n);
            if p > entries {
                return false;
            }
        }
        true
    };
    // By halving: 1 always fits, more than `entries` never does.
    let (mut lo, mut hi) = (1, entries + 1);
    while hi.saturating_sub(lo) > 1 {
        let mid = lo + (hi - lo) / 2;
        if fits(mid) { lo = mid } else { hi = mid }
    }
    lo
}

/// The codes of each length, given out in order of entry: each takes the
/// lowest free place in the tree.
fn assign(lengths: &[u8]) -> Result<Vec<(u32, u32, u8)>> {
    let mut codes = Vec::new();
    // The free node at each depth (at most one is needed), as a code with
    // the bits below it 0.
    let mut free = [0u32; 33];
    let mut any = false;
    for (entry, &len) in lengths.iter().enumerate() {
        if len == 0 {
            continue;
        }
        let len = len as usize;
        let code;
        if !any {
            any = true;
            code = 0;
            for (d, f) in free.iter_mut().enumerate().take(len + 1).skip(1) {
                *f = 1 << (32 - d);
            }
        } else {
            // The deepest free node no deeper than this.
            let Some(d) = (1..=len).rev().find(|&d| free[d] != 0) else { return Err(damaged()) };
            code = free[d];
            free[d] = 0;
            for (k, f) in free.iter_mut().enumerate().take(len + 1).skip(d + 1) {
                *f = code | 1 << (32 - k);
            }
        }
        codes.push((code, entry as u32, len as u8));
    }
    codes.sort_unstable();
    Ok(codes)
}

// -----| floors, residues, mappings |-----

struct Floor {
    /// Each partition's class.
    partitions: Vec<usize>,
    classes: Vec<Class>,
    multiplier: usize,
    /// The points' places; their order along the spectrum; and for each
    /// after the second, the nearest before it in the list on either side.
    xs: Vec<u32>,
    sorted: Vec<usize>,
    neighbours: Vec<(usize, usize)>,
}

#[derive(Clone, Default)]
struct Class {
    dims: usize,
    subclass_bits: u32,
    master: usize,
    books: [Option<usize>; 8],
}

const RANGES: [i32; 4] = [256, 128, 86, 64];

impl Floor {
    fn read(r: &mut Lsb, books: usize) -> Result<Floor> {
        match r.get(16) {
            1 => {}
            0 => return Err(Error::Unsupported("Its Vorbis version (from before 2002) isn't supported")),
            _ => return Err(damaged()),
        }
        let partitions: Vec<usize> = (0..r.get(5)).map(|_| r.get(4) as usize).collect();
        let mut classes = vec![Class::default(); partitions.iter().max().map_or(0, |m| m + 1)];
        for c in classes.iter_mut() {
            c.dims = r.get(3) as usize + 1;
            c.subclass_bits = r.get(2);
            if c.subclass_bits > 0 {
                c.master = r.get(8) as usize;
                if c.master >= books {
                    return Err(damaged());
                }
            }
            for b in c.books[..1 << c.subclass_bits].iter_mut() {
                *b = (r.get(8) as usize).checked_sub(1);
                if b.is_some_and(|b| b >= books) {
                    return Err(damaged());
                }
            }
        }
        let multiplier = r.get(2) as usize;
        let bits = r.get(4);
        let mut xs = vec![0, 1 << bits];
        for &p in &partitions {
            for _ in 0..classes[p].dims {
                xs.push(r.get(bits));
            }
        }
        if xs.len() > 65 || r.overrun() {
            return Err(damaged());
        }
        let mut sorted: Vec<usize> = (0..xs.len()).collect();
        sorted.sort_by_key(|&i| xs[i]);
        if sorted.windows(2).any(|w| xs[w[0]] == xs[w[1]]) {
            return Err(damaged());
        }
        let neighbours = (2..xs.len()).map(|i| {
            let low = (0..i).filter(|&k| xs[k] < xs[i]).max_by_key(|&k| xs[k]).unwrap_or(0);
            let high = (0..i).filter(|&k| xs[k] > xs[i]).min_by_key(|&k| xs[k]).unwrap_or(1);
            (low, high)
        }).collect();
        Ok(Floor { partitions, classes, multiplier, xs, sorted, neighbours })
    }

    /// The points' heights from the packet, `None` for each that isn't used;
    /// false if this channel has no sound in this block.
    fn decode(&self, r: &mut Lsb, books: &[Codebook], ys: &mut Vec<Option<i32>>) -> bool {
        ys.clear();
        if !r.flag() {
            return false;
        }
        let range = RANGES[self.multiplier];
        let bits = ilog(range as u32 - 1);
        let mut raw = [0i32; 65];
        raw[0] = r.get(bits) as i32;
        raw[1] = r.get(bits) as i32;
        let mut at = 2;
        for &p in &self.partitions {
            let c = &self.classes[p];
            let mut picks = 0;
            if c.subclass_bits > 0 {
                let Some(v) = books[c.master].entry(r) else { return false };
                picks = v;
            }
            for _ in 0..c.dims {
                if let Some(b) = c.books[picks & ((1 << c.subclass_bits) - 1)] {
                    let Some(v) = books[b].entry(r) else { return false };
                    raw[at] = v as i32;
                }
                picks >>= c.subclass_bits;
                at += 1;
            }
        }
        // Each is how far it is from the line between its neighbours.
        ys.push(Some(raw[0]));
        ys.push(Some(raw[1]));
        let mut heights = [0i32; 65];
        (heights[0], heights[1]) = (raw[0], raw[1]);
        for (i, &(lo, hi)) in self.neighbours.iter().enumerate() {
            let i = i + 2;
            let line = render_point(self.xs[lo], heights[lo], self.xs[hi], heights[hi], self.xs[i]);
            let v = raw[i];
            if v == 0 {
                heights[i] = line;
                ys.push(None);
                continue;
            }
            let (above, below) = (range - line, line);
            let room = 2 * above.min(below);
            let y = if v >= room {
                if above > below { v - below + line } else { line - v + above - 1 }
            } else if v & 1 != 0 {
                line - (v + 1) / 2
            } else {
                line + v / 2
            };
            heights[i] = y.clamp(0, range - 1);
            ys.push(Some(heights[i]));
            // The two it lies between are used too.
            for k in [lo, hi] {
                if ys[k].is_none() {
                    ys[k] = Some(heights[k]);
                }
            }
        }
        true
    }

    /// Multiply the residue `x` (Q20) by the curve through `ys`: Q28 out.
    fn apply(&self, ys: &[Option<i32>], db: &[i64], x: &mut [i64]) {
        let step = self.multiplier as i32 + 1;
        let mut line = |x0: usize, y0: i32, x1: usize, y1: i32| {
            // Bresenham's, as the specification has it.
            let (dy, adx) = (y1 - y0, (x1 - x0) as i32);
            let base = dy / adx;
            let sy = if dy < 0 { base - 1 } else { base + 1 };
            let ady = dy.abs() - base.abs() * adx;
            let (mut y, mut err) = (y0, 0);
            for (i, v) in x.iter_mut().enumerate().take(x1).skip(x0) {
                if i > x0 {
                    err += ady;
                    if err >= adx {
                        err -= adx;
                        y += sy;
                    } else {
                        y += base;
                    }
                }
                *v = v.wrapping_mul(db[(y & 255) as usize]) >> 30;
            }
        };
        let (mut px, mut py) = (0usize, 0i32);
        for (n, &i) in self.sorted.iter().enumerate() {
            let Some(y) = ys.get(i).copied().flatten() else { continue };
            let (nx, ny) = (self.xs[i] as usize, y * step);
            if n > 0 && nx > px {
                line(px, py, nx, ny);
            }
            (px, py) = (nx, ny);
        }
        // Level from the last point on.
        line(px, py, px.max(1 << 14) + 1, py);
    }
}

fn render_point(x0: u32, y0: i32, x1: u32, y1: i32, x: u32) -> i32 {
    let (dy, adx) = (y1 - y0, x1 as i32 - x0 as i32);
    let off = dy.abs() * (x as i32 - x0 as i32) / adx.max(1);
    if dy < 0 { y0 - off } else { y0 + off }
}

struct Residue {
    kind: u32,
    begin: usize,
    end: usize,
    size: usize,
    classbook: usize,
    /// For each class, a book for each of 8 passes.
    books: Vec<[Option<usize>; 8]>,
}

impl Residue {
    fn read(r: &mut Lsb, books: &[Codebook]) -> Result<Residue> {
        let kind = r.get(16);
        let (begin, end) = (r.get(24) as usize, r.get(24) as usize);
        let size = r.get(24) as usize + 1;
        let classes = r.get(6) as usize + 1;
        let classbook = r.get(8) as usize;
        if kind > 2 || end < begin || books.get(classbook).is_none_or(|b| b.dims == 0) {
            return Err(damaged());
        }
        let cascades: Vec<u32> = (0..classes).map(|_| {
            let low = r.get(3);
            if r.flag() { r.get(5) << 3 | low } else { low }
        }).collect();
        let mut list = Vec::with_capacity(classes);
        for c in cascades {
            let mut row = [None; 8];
            for (pass, b) in row.iter_mut().enumerate() {
                if c >> pass & 1 != 0 {
                    let n = r.get(8) as usize;
                    // It must have vectors.
                    if books.get(n).is_none_or(|b| b.values.is_empty()) {
                        return Err(damaged());
                    }
                    *b = Some(n);
                }
            }
            list.push(row);
        }
        Ok(Residue { kind, begin, end, size, classbook, books: list })
    }

    /// Add this residue to the channels in `x` (`half` values each) that
    /// aren't `skip`ped. It ends early where the packet does.
    fn decode(&self, r: &mut Lsb, books: &[Codebook], half: usize, x: &mut [&mut [i64]], skip: &[bool], classes: &mut Vec<u8>) {
        // Type 2: the channels' values in turn, as if they were one.
        let together = self.kind == 2;
        let nch = x.len();
        if nch == 0 || (together && skip.iter().all(|&s| s)) {
            return;
        }
        let (streams, len) = if together { (1, half * nch) } else { (nch, half) };
        let (begin, end) = (self.begin.min(len), self.end.min(len));
        let parts = (end - begin) / self.size;
        if parts == 0 {
            return;
        }
        let classbook = &books[self.classbook];
        classes.clear();
        classes.resize(streams * parts, 0);
        for pass in 0..8 {
            let mut p = 0;
            while p < parts {
                if pass == 0 {
                    for s in 0..streams {
                        if !together && skip[s] {
                            continue;
                        }
                        let Some(mut v) = classbook.entry(r) else { return };
                        for k in (0..classbook.dims).rev() {
                            if let Some(c) = classes[s * parts..(s + 1) * parts].get_mut(p + k) {
                                *c = (v % self.books.len()) as u8;
                            }
                            v /= self.books.len();
                        }
                    }
                }
                for p in p..(p + classbook.dims).min(parts) {
                    for s in 0..streams {
                        if !together && skip[s] {
                            continue;
                        }
                        let Some(b) = self.books[classes[s * parts + p] as usize][pass] else { continue };
                        let book = &books[b];
                        let from = begin + p * self.size;
                        let ok = match self.kind {
                            0 => {
                                let step = self.size / book.dims;
                                (0..step).try_for_each(|i| {
                                    for (d, v) in book.vector(r)?.iter().enumerate() {
                                        let o = &mut x[s][from + i + d * step];
                                        *o = o.wrapping_add(*v);
                                    }
                                    Some(())
                                })
                            }
                            1 => (0..self.size.div_ceil(book.dims)).try_for_each(|i| {
                                let at = from + i * book.dims;
                                for (o, v) in x[s][at..from + self.size].iter_mut().zip(book.vector(r)?) {
                                    *o = o.wrapping_add(*v);
                                }
                                Some(())
                            }),
                            _ => (0..self.size.div_ceil(book.dims)).try_for_each(|i| {
                                let at = from + i * book.dims;
                                for (k, v) in (at..from + self.size).zip(book.vector(r)?) {
                                    let o = &mut x[k % nch][k / nch];
                                    *o = o.wrapping_add(*v);
                                }
                                Some(())
                            }),
                        };
                        if ok.is_none() {
                            return;
                        }
                    }
                }
                p += classbook.dims;
            }
        }
    }
}

struct Mapping {
    /// (magnitude, angle).
    coupling: Vec<(usize, usize)>,
    /// Each channel's submap; each submap's (floor, residue).
    mux: Vec<usize>,
    submaps: Vec<(usize, usize)>,
}

impl Mapping {
    fn read(r: &mut Lsb, channels: usize, floors: usize, residues: usize) -> Result<Mapping> {
        if r.get(16) != 0 {
            return Err(damaged());
        }
        let count = if r.flag() { r.get(4) as usize + 1 } else { 1 };
        let mut coupling = Vec::new();
        if r.flag() {
            let bits = ilog(channels as u32 - 1);
            for _ in 0..r.get(8) + 1 {
                let (m, a) = (r.get(bits) as usize, r.get(bits) as usize);
                if m == a || m >= channels || a >= channels {
                    return Err(damaged());
                }
                coupling.push((m, a));
            }
        }
        if r.get(2) != 0 {
            return Err(damaged());
        }
        let mux: Vec<usize> = (0..channels).map(|_| if count > 1 { r.get(4) as usize } else { 0 }).collect();
        let submaps: Vec<(usize, usize)> = (0..count).map(|_| {
            r.get(8);
            (r.get(8) as usize, r.get(8) as usize)
        }).collect();
        if mux.iter().any(|&m| m >= count) || submaps.iter().any(|&(f, r)| f >= floors || r >= residues) {
            return Err(damaged());
        }
        Ok(Mapping { coupling, mux, submaps })
    }
}

// -----| the inverse MDCT |-----

/// For blocks of `n` samples, from n / 2 lines, through a complex FFT of
/// n / 4 points.
struct Mdct {
    n: usize,
    /// exp(-i pi (8k + 1) / 4n), for k < n / 4: before and after the FFT.
    twist: Vec<(i64, i64)>,
    /// exp(-2 i pi k / (n / 4)), for k < n / 8.
    roots: Vec<(i64, i64)>,
    /// The rising half of the window.
    window: Vec<i64>,
    work: Vec<(i64, i64)>,
}

#[inline(always)]
fn cmul(a: (i64, i64), b: (i64, i64)) -> (i64, i64) {
    let (re, im) = (
        a.0.wrapping_mul(b.0).wrapping_sub(a.1.wrapping_mul(b.1)),
        a.0.wrapping_mul(b.1).wrapping_add(a.1.wrapping_mul(b.0)),
    );
    (re.wrapping_add(1 << 29) >> 30, im.wrapping_add(1 << 29) >> 30)
}

impl Mdct {
    fn new(n: usize) -> Mdct {
        let e = |x: f64| {
            let (s, c) = sin_cos(x);
            (q30(c), q30(-s))
        };
        Mdct {
            n,
            twist: (0..n / 4).map(|k| e(PI * (8 * k + 1) as f64 / (4 * n) as f64)).collect(),
            roots: (0..n / 8).map(|k| e(2.0 * PI * k as f64 / (n / 4) as f64)).collect(),
            window: (0..n / 2).map(|i| {
                let s = sin((i as f64 + 0.5) / n as f64 * PI);
                q30(sin(PI / 2.0 * s * s))
            }).collect(),
            work: vec![(0, 0); n / 4],
        }
    }

    /// `x`'s n / 2 lines to `y`'s n samples (no window yet).
    fn inverse(&mut self, x: &[i64], y: &mut [i64]) {
        let (n, m, q) = (self.n, self.n / 2, self.n / 4);
        let bits = q.trailing_zeros();
        for k in 0..q {
            let v = cmul((x[2 * k], x[m - 1 - 2 * k]), self.twist[k]);
            self.work[k.reverse_bits() >> (usize::BITS - bits)] = v;
        }
        let mut size = 2;
        while size <= q {
            let step = q / size;
            for block in self.work.chunks_exact_mut(size) {
                let (a, b) = block.split_at_mut(size / 2);
                for (k, (a, b)) in a.iter_mut().zip(b).enumerate() {
                    let t = cmul(*b, self.roots[k * step]);
                    *b = (a.0.wrapping_sub(t.0), a.1.wrapping_sub(t.1));
                    *a = (a.0.wrapping_add(t.0), a.1.wrapping_add(t.1));
                }
            }
            size *= 2;
        }
        // The DCT-IV's m values, unfolded to n samples: d(j) for j from m/2,
        // with d(m + j) = -d(m - 1 - j).
        let mut put = |j: usize, v: i64| {
            // j is where v is in the DCT-IV.
            if j >= q {
                y[j - q] = v;
                y[n - 1 - j - q] = v.wrapping_neg();
            } else {
                y[n - q + j] = v.wrapping_neg();
                y[n - 1 - q - j] = v.wrapping_neg();
            }
        };
        for k in 0..q {
            let v = cmul(self.work[k], self.twist[k]);
            put(2 * k, v.0);
            put(m - 1 - 2 * k, v.1.wrapping_neg());
        }
    }
}

// -----| the decoder |-----

pub struct Vorbis {
    input: Input,
    packets: Packets,
    rate: u32,
    channels: usize,
    books: Vec<Codebook>,
    floors: Vec<Floor>,
    residues: Vec<Residue>,
    mappings: Vec<Mapping>,
    /// (long blocks, mapping).
    modes: Vec<(bool, usize)>,
    /// Short and long blocks'.
    mdct: [Mdct; 2],
    /// The curve's levels in Q38: 256 steps of 35/64 dB, to full scale.
    db: Vec<i64>,
    /// The first page with sound in it.
    start: u64,
    /// The granule its first sample has: below 0 if there are samples before
    /// the first to be heard.
    first: i64,
    total: Option<u64>,
    /// The granule after the last sample decoded (None after a seek, until a
    /// page says), and the one wanted.
    granule: Option<i64>,
    from: i64,
    /// The last block's second half (windowed), for each channel, and how
    /// many samples of it there are.
    last: Vec<Vec<i64>>,
    last_len: usize,
    lines: Vec<Vec<i64>>,
    block: Vec<i64>,
    ended: bool,
}

impl Vorbis {
    pub fn open(mut input: Input, start: u64, tags: &mut Tags) -> Result<Vorbis> {
        // The stream that starts with a Vorbis header, among those that
        // start together.
        let mut at = start;
        let mut other = "This Ogg file has no Vorbis sound in it";
        let end = input.len().min(start + (1 << 20));
        let serial = loop {
            let Some(p) = find_page(&mut input, at, end, None)?.filter(|p| p.first) else {
                return Err(Error::Unsupported(other));
            };
            let size: usize = p.lengths.iter().sum();
            let b = input.bytes(p.end - size as u64, 8)?;
            if b.starts_with(b"\x01vorbis") {
                break p.serial;
            }
            if b.starts_with(b"OpusHead") {
                other = "Opus files aren't supported";
            } else if b.starts_with(b"\x7FFLAC") {
                other = "FLAC in an Ogg file isn't supported";
            }
            at = p.end;
        };
        let mut packets = Packets::new(serial, start);
        let mut header = |input: &mut Input, kind: u8| -> Result<Vec<u8>> {
            let p = packets.next(input)?.ok_or_else(damaged)?.data;
            if p.first() != Some(&kind) || p.get(1..7) != Some(b"vorbis") {
                return Err(damaged());
            }
            Ok(p)
        };
        let id = header(&mut input, 1)?;
        let mut r = Lsb::new(&id[7..]);
        let version = r.get(32);
        let channels = r.get(8) as usize;
        let rate = r.get(32);
        r.skip(96);
        let (short, long) = (r.get(4), r.get(4));
        if version != 0 || rate == 0 || !(6..=13).contains(&short) || long < short || long > 13 || !r.flag() {
            return Err(damaged());
        }
        if channels == 0 || channels > MAX_CHANNELS {
            return Err(Error::Unsupported("Its sample rate or channels aren't supported"));
        }
        let comment = header(&mut input, 3)?;
        tags::vorbis_comment(&comment[7..], tags);
        drop(comment);
        let setup = header(&mut input, 5)?;
        let mut r = Lsb::new(&setup[7..]);
        let mut budget = BOOK_VALUES_MAX;
        let mut books = Vec::new();
        for _ in 0..r.get(8) + 1 {
            books.push(Codebook::read(&mut r, &mut budget)?);
        }
        for _ in 0..r.get(6) + 1 {
            if r.get(16) != 0 {
                return Err(damaged());
            }
        }
        let mut floors = Vec::new();
        for _ in 0..r.get(6) + 1 {
            floors.push(Floor::read(&mut r, books.len())?);
        }
        let mut residues = Vec::new();
        for _ in 0..r.get(6) + 1 {
            residues.push(Residue::read(&mut r, &books)?);
        }
        let mut mappings = Vec::new();
        for _ in 0..r.get(6) + 1 {
            mappings.push(Mapping::read(&mut r, channels, floors.len(), residues.len())?);
        }
        let mut modes = Vec::new();
        for _ in 0..r.get(6) + 1 {
            let long = r.flag();
            let (window, transform, mapping) = (r.get(16), r.get(16), r.get(8) as usize);
            if window != 0 || transform != 0 || mapping >= mappings.len() {
                return Err(damaged());
            }
            modes.push((long, mapping));
        }
        if !r.flag() || r.overrun() {
            return Err(damaged());
        }
        // From full scale down, 35/64 dB a step.
        let mut db = vec![0i64; 256];
        let mut level = 1.0f64;
        for v in db.iter_mut().rev() {
            *v = (level * (1u64 << 38) as f64 + 0.5) as i64;
            level /= 1.064985635350429;
        }
        let half = 1usize << (long - 1);
        let mut v = Vorbis {
            input, packets, rate, channels, books, floors, residues, mappings, modes,
            mdct: [Mdct::new(1 << short), Mdct::new(1 << long)],
            db, start: 0, first: 0, total: None, granule: None, from: 0,
            last: vec![vec![0; half]; channels], last_len: 0,
            lines: vec![vec![0; half]; channels], block: vec![0; 2 * half], ended: false,
        };
        v.measure()?;
        Ok(v)
    }

    /// Where the sound starts and ends: the first page's granule less the
    /// samples in it, and the last page's.
    fn measure(&mut self) -> Result<()> {
        // The setup header ends its page.
        self.start = self.packets.next_at();
        let mut samples = 0i64;
        let mut before = None;
        while let Some(p) = self.packets.next(&mut self.input)? {
            if let Some(n) = self.block_size(&p.data) {
                samples += before.map_or(0, |b: usize| (b / 4 + n / 4) as i64);
                before = Some(n);
            }
            if let Some(g) = p.granule {
                // Fewer than there are: the first aren't heard, or, where
                // the stream also ends here, the last.
                let first = g as i64 - samples;
                self.first = if p.last { first.max(0) } else { first };
                break;
            }
        }
        // The last page: looked for in more and more of the file's end.
        let len = self.input.len();
        let mut back = 128 * 1024u64;
        loop {
            let mut at = len.saturating_sub(back).max(self.start);
            let mut last = None;
            while let Some(p) = find_page(&mut self.input, at, len, Some(self.packets.serial))? {
                last = p.granule.or(last);
                at = p.end;
            }
            if let Some(g) = last {
                self.total = Some(g.saturating_sub(self.first.max(0) as u64));
                break;
            }
            if back >= len || back > 8 << 20 {
                break;
            }
            back *= 4;
        }
        self.packets.go_to(self.start);
        self.granule = Some(self.first);
        self.from = self.first.max(0);
        Ok(())
    }

    /// The samples of the block in packet `p`, if it is one.
    fn block_size(&self, p: &[u8]) -> Option<usize> {
        let mut r = Lsb::new(p);
        if p.is_empty() || r.flag() {
            return None;
        }
        let mode = r.get(ilog(self.modes.len() as u32 - 1)) as usize;
        Some(self.mdct[self.modes.get(mode)?.0 as usize].n)
    }

    /// Decode a packet: `out` gets the samples it finishes. None if it isn't
    /// sound.
    fn block(&mut self, p: &[u8], out: &mut Vec<i32>) -> Option<()> {
        let mut r = Lsb::new(p);
        if p.is_empty() || r.flag() {
            return None;
        }
        let &(long, mapping) = self.modes.get(r.get(ilog(self.modes.len() as u32 - 1)) as usize)?;
        let n = self.mdct[long as usize].n;
        let half = n / 2;
        // A long block next to a short one has a shorter slope there.
        let (left, right) = if long {
            let (l, r) = (r.flag(), r.flag());
            (l, r)
        } else {
            (false, false)
        };
        let map = &self.mappings[mapping];
        let mut silent = [false; MAX_CHANNELS];
        let mut curves: [Vec<Option<i32>>; MAX_CHANNELS] = Default::default();
        for c in 0..self.channels {
            let floor = &self.floors[map.submaps[map.mux[c]].0];
            silent[c] = !floor.decode(&mut r, &self.books, &mut curves[c]);
        }
        // A channel coupled with one that has sound has a residue.
        let mut skip = silent;
        for &(m, a) in &map.coupling {
            if !skip[m] || !skip[a] {
                (skip[m], skip[a]) = (false, false);
            }
        }
        for l in self.lines.iter_mut() {
            l[..half].fill(0);
        }
        let mut classes = Vec::new();
        for (s, &(_, residue)) in map.submaps.iter().enumerate() {
            let mut skips = [false; MAX_CHANNELS];
            let mut chans: Vec<&mut [i64]> = Vec::with_capacity(self.channels);
            for (c, l) in self.lines.iter_mut().enumerate() {
                if map.mux[c] == s {
                    skips[chans.len()] = skip[c];
                    chans.push(&mut l[..half]);
                }
            }
            let count = chans.len();
            self.residues[residue].decode(&mut r, &self.books, half, &mut chans, &skips[..count], &mut classes);
        }
        for &(m, a) in map.coupling.iter().rev() {
            for i in 0..half {
                let (mag, ang) = (self.lines[m][i], self.lines[a][i]);
                let other = if (mag > 0) == (ang > 0) { mag.wrapping_sub(ang) } else { mag.wrapping_add(ang) };
                (self.lines[m][i], self.lines[a][i]) = if ang > 0 { (mag, other) } else { (other, mag) };
            }
        }
        // Where the slopes are: from n/4 - w/4 to n/4 + w/4, for a window
        // of w.
        let slope = |full: bool| if long && !full { self.mdct[0].n } else { n };
        let (wl, wr) = (slope(left), slope(right));
        let (l0, r0) = (n / 4 - wl / 4, 3 * n / 4 - wr / 4);
        let finished = if self.last_len == 0 { 0 } else { self.last_len / 2 + n / 4 };
        let base = out.len();
        out.resize(base + finished * self.channels, 0);
        for c in 0..self.channels {
            let y = &mut self.block[..n];
            if silent[c] {
                y.fill(0);
            } else {
                let floor = &self.floors[map.submaps[map.mux[c]].0];
                floor.apply(&curves[c], &self.db, &mut self.lines[c][..half]);
                self.mdct[long as usize].inverse(&self.lines[c][..half], y);
            }
            y[..l0].fill(0);
            let w = &self.mdct[(wl != self.mdct[0].n) as usize].window;
            for (v, w) in y[l0..].iter_mut().zip(w) {
                *v = mul(*v, *w);
            }
            let w = &self.mdct[(wr != self.mdct[0].n) as usize].window;
            for (v, w) in y[r0..].iter_mut().zip(w.iter().rev()) {
                *v = mul(*v, *w);
            }
            y[r0 + wr / 2..].fill(0);
            // The middles of the last block and this one come together:
            // finished, from the last's middle to this one's.
            if finished > 0 {
                let last = &self.last[c];
                let quarter = self.last_len / 2;
                for i in 0..finished {
                    let a = last.get(i).copied().filter(|_| i < self.last_len).unwrap_or(0);
                    // This block's sample for i: its quarter point is the
                    // last's three-quarter point.
                    let b = (i + n / 4).checked_sub(quarter).map_or(0, |k| y[k]);
                    out[base + i * self.channels + c] = sample(a.wrapping_add(b));
                }
            }
            self.last[c][..half].copy_from_slice(&y[half..]);
        }
        self.last_len = half;
        Some(())
    }
}

impl Decoder for Vorbis {
    fn format(&self) -> Format {
        Format {
            kind: "Ogg Vorbis",
            rate: self.rate,
            channels: self.channels,
            bits: 0,
            frames: self.total,
            order: Order::Vorbis,
        }
    }

    fn decode(&mut self, out: &mut Vec<i32>) -> Result<bool> {
        out.clear();
        if self.ended {
            return Ok(false);
        }
        let Some(p) = self.packets.next(&mut self.input)? else { return Ok(false) };
        self.ended = p.last;
        if self.block(&p.data, out).is_none() {
            return Ok(true);
        }
        let got = (out.len() / self.channels) as i64;
        let mut end = self.granule.map(|g| g.saturating_add(got));
        let mut keep = got;
        if let Some(g) = p.granule {
            let g = g as i64;
            match end {
                // The stream ends inside the last block.
                Some(e) if p.last && g < e => keep = got.saturating_sub(e - g).max(0),
                _ => {}
            }
            // The page knows best (one before may be missing).
            end = Some(g);
        }
        self.granule = end;
        let Some(end) = end else {
            // Just after a seek: not known where this is, but before what
            // is wanted.
            out.clear();
            return Ok(true);
        };
        let skip = self.from.saturating_sub(end - keep).clamp(0, keep);
        out.truncate(keep as usize * self.channels);
        out.drain(..skip as usize * self.channels);
        Ok(true)
    }

    fn position(&self) -> u64 {
        (self.granule.unwrap_or(0).max(self.from) - self.first.max(0)).max(0) as u64
    }

    fn seek(&mut self, frame: u64) -> Result<()> {
        let to = (self.total.map_or(frame, |t| frame.min(t)).min(1 << 61) as i64).saturating_add(self.first.max(0));
        // A page that ends long enough before it: decoding from its start,
        // its granule says where that is, and two blocks later all is right.
        let early = to.saturating_sub(self.mdct[1].n as i64 * 2);
        let (mut lo, mut hi) = (self.start, self.input.len());
        let serial = Some(self.packets.serial);
        while hi.saturating_sub(lo) > 1 {
            let mid = lo + (hi - lo) / 2;
            // Pages where no packet ends say nothing: go on to one that does.
            let mut at = mid;
            let found = loop {
                match find_page(&mut self.input, at, hi, serial)? {
                    Some(p) if p.granule.is_none() => at = p.end,
                    p => break p,
                }
            };
            match found {
                Some(p) if p.granule.is_some_and(|g| g as i64 <= early) && p.at > lo => lo = p.at,
                _ => hi = mid,
            }
        }
        self.packets.go_to(lo);
        self.granule = if lo == self.start { Some(self.first) } else { None };
        self.from = to;
        self.last_len = 0;
        self.ended = false;
        Ok(())
    }
}
