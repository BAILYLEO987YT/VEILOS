//! Deflate (RFC 1951), streaming: LZ77 with hash chains and lazy matching
//! over a 32 KB window, a block for every 64 KB of input, each written the
//! shortest way: with Huffman codes made for it, the fixed ones, or stored.

use alloc::vec;
use alloc::vec::Vec;

const WINDOW: usize = 32 * 1024;
const BLOCK: usize = 64 * 1024;
const MIN_MATCH: usize = 3;
const MAX_MATCH: usize = 258;
const HASH_BITS: u32 = 15;
/// How many earlier places are tried for a match, and a match long enough
/// to look no further.
const CHAIN: usize = 96;
const NICE: usize = 130;
/// With a match this long already, the next byte's isn't tried.
const LAZY: usize = 32;

const END: usize = 256;

pub struct Deflater {
    /// WINDOW bytes of history, then the block being filled.
    buf: Vec<u8>,
    /// Bytes of the block there.
    len: usize,
    /// The latest place (in `buf`; 0: none) with each hash, and the one
    /// before each place.
    head: Vec<u32>,
    prev: Vec<u32>,
    /// Literals (the byte) and matches (length << 16 | distance).
    tokens: Vec<u32>,
    bits: u64,
    nbits: u32,
}

/// The code for a match of `len`: (symbol, extra bits, their value).
fn len_code(len: usize) -> (usize, u32, u32) {
    if len == MAX_MATCH {
        return (285, 0, 0);
    }
    let l = (len - MIN_MATCH) as u32;
    if l < 8 {
        return (257 + l as usize, 0, 0);
    }
    let e = 29 - l.leading_zeros(); // (bits in l) - 3
    ((265 + (e - 1) * 4 + ((l >> e) & 3)) as usize, e, l & ((1 << e) - 1))
}

fn dist_code(dist: usize) -> (usize, u32, u32) {
    let d = dist as u32 - 1;
    if d < 4 {
        return (d as usize, 0, 0);
    }
    let e = 30 - d.leading_zeros(); // (bits in d) - 2
    ((2 * e + 2 + ((d >> e) & 1)) as usize, e, d & ((1 << e) - 1))
}

/// Code lengths, at most `max`, for symbols used `freq` times.
fn lengths(freq: &[u32], max: usize, out: &mut [u8]) {
    out.fill(0);
    let mut syms: Vec<(u32, u16)> = freq.iter().enumerate().filter(|(_, f)| **f > 0).map(|(i, f)| (*f, i as u16)).collect();
    // A code needs two symbols to be complete: decoders differ on others.
    for i in 0..freq.len() {
        if syms.len() >= 2 {
            break;
        }
        if freq[i] == 0 {
            syms.push((1, i as u16));
        }
    }
    syms.sort_unstable();
    let n = syms.len();
    // Two queues: the leaves in order, and the nodes made, which come out
    // in order too.
    let mut parent = vec![0usize; 2 * n - 1];
    let mut weight: Vec<u64> = syms.iter().map(|s| s.0 as u64).collect();
    let (mut leaf, mut node) = (0, n);
    for k in n..2 * n - 1 {
        let mut pick = || {
            if leaf < n && (node >= k || weight[leaf] <= weight[node]) {
                leaf += 1;
                leaf - 1
            } else {
                node += 1;
                node - 1
            }
        };
        let (a, b) = (pick(), pick());
        parent[a] = k;
        parent[b] = k;
        let w = weight[a] + weight[b];
        weight.push(w);
    }
    // Depths, from the root down; those too deep are put at `max`, and the
    // code made to fit again by lengthening shorter ones.
    let mut depth = vec![0usize; 2 * n - 1];
    let mut count = [0usize; 16];
    for k in (0..2 * n - 2).rev() {
        depth[k] = depth[parent[k]] + 1;
        if k < n {
            count[depth[k].min(max)] += 1;
        }
    }
    let mut room: usize = (1..=max).map(|l| count[l] << (max - l)).sum();
    while room > 1 << max {
        let l = (1..max).rev().find(|&l| count[l] > 0).unwrap_or(1);
        count[l] -= 1;
        count[l + 1] += 2;
        count[max] -= 1;
        room -= 1;
    }
    // The rarest symbols get the longest codes.
    let mut at = 0;
    for l in (1..=max).rev() {
        for _ in 0..count[l] {
            out[syms[at].1 as usize] = l as u8;
            at += 1;
        }
    }
}

/// The canonical codes for `lens`, bits reversed as they're written.
fn codes(lens: &[u8], out: &mut [u16]) {
    let mut count = [0u32; 16];
    for &l in lens {
        count[l as usize] += 1;
    }
    count[0] = 0;
    let mut next = [0u32; 16];
    for l in 1..16 {
        next[l] = (next[l - 1] + count[l - 1]) << 1;
    }
    for (i, &l) in lens.iter().enumerate() {
        if l > 0 {
            out[i] = (next[l as usize].reverse_bits() >> (32 - l as u32)) as u16;
            next[l as usize] += 1;
        }
    }
}

impl Deflater {
    pub fn new() -> Deflater {
        Deflater {
            buf: vec![0; WINDOW + BLOCK],
            len: 0,
            head: vec![0; 1 << HASH_BITS],
            prev: vec![0; WINDOW],
            tokens: Vec::with_capacity(BLOCK),
            bits: 0,
            nbits: 0,
        }
    }

    /// Ready for another stream, keeping the memory.
    pub fn reset(&mut self) {
        self.len = 0;
        self.head.fill(0);
        self.bits = 0;
        self.nbits = 0;
    }

    /// Compress `data`, adding what's ready to `out`.
    pub fn write(&mut self, mut data: &[u8], out: &mut Vec<u8>) {
        while !data.is_empty() {
            if self.len == BLOCK {
                self.block(false, out);
            }
            let n = data.len().min(BLOCK - self.len);
            let at = WINDOW + self.len;
            self.buf[at..at + n].copy_from_slice(&data[..n]);
            self.len += n;
            data = &data[n..];
        }
    }

    /// The end of the stream: the rest of it into `out`.
    pub fn finish(&mut self, out: &mut Vec<u8>) {
        self.block(true, out);
        self.align(out);
    }

    fn put(&mut self, v: u32, n: u32, out: &mut Vec<u8>) {
        self.bits |= (v as u64) << self.nbits;
        self.nbits += n;
        while self.nbits >= 8 {
            out.push(self.bits as u8);
            self.bits >>= 8;
            self.nbits -= 8;
        }
    }

    fn align(&mut self, out: &mut Vec<u8>) {
        if self.nbits > 0 {
            out.push(self.bits as u8);
            self.bits = 0;
            self.nbits = 0;
        }
    }

    fn hash(&self, i: usize) -> usize {
        let v = self.buf[i] as u32 | (self.buf[i + 1] as u32) << 8 | (self.buf[i + 2] as u32) << 16;
        (v.wrapping_mul(0x9E37_79B1) >> (32 - HASH_BITS)) as usize
    }

    /// Remember the place `i`; the one before it with the same hash.
    fn insert(&mut self, i: usize) -> usize {
        let h = self.hash(i);
        let before = self.head[h];
        self.prev[i % WINDOW] = before;
        self.head[h] = i as u32;
        before as usize
    }

    /// The longest match for `i`, longer than `best`, starting from the
    /// earlier place `at`: (length, distance), or (0, 0).
    fn longest(&self, i: usize, mut at: usize, mut best: usize) -> (usize, usize) {
        let end = WINDOW + self.len;
        let max = MAX_MATCH.min(end - i);
        let mut found = (0, 0);
        if best >= max {
            return found;
        }
        for _ in 0..CHAIN {
            if at == 0 || i - at > WINDOW {
                break;
            }
            if self.buf[at + best] == self.buf[i + best] && self.buf[at] == self.buf[i] {
                let n = self.buf[at..].iter().zip(&self.buf[i..i + max]).take_while(|(a, b)| a == b).count();
                if n > best {
                    best = n;
                    found = (n, i - at);
                    if n >= NICE || n == max {
                        break;
                    }
                }
            }
            let before = self.prev[at % WINDOW] as usize;
            if before >= at {
                break; // overwritten since: older than the window
            }
            at = before;
        }
        found
    }

    fn find_matches(&mut self) {
        self.tokens.clear();
        let end = WINDOW + self.len;
        let mut i = WINDOW;
        // The match found for the byte before, waiting to see if this
        // byte's is longer.
        let mut held = (0usize, 0usize);
        while i < end {
            let mut m = (0, 0);
            if i + MIN_MATCH <= end {
                let before = self.insert(i);
                if held.0 < LAZY {
                    m = self.longest(i, before, held.0.max(MIN_MATCH - 1));
                }
            }
            if held.0 > 0 {
                if m.0 > held.0 {
                    self.tokens.push(self.buf[i - 1] as u32);
                    held = m;
                    i += 1;
                    continue;
                }
                self.tokens.push((held.0 as u32) << 16 | held.1 as u32);
                // It started at i - 1; i is in the table already.
                let next = i - 1 + held.0;
                for k in i + 1..next {
                    if k + MIN_MATCH <= end {
                        self.insert(k);
                    }
                }
                i = next;
                held = (0, 0);
                continue;
            }
            if m.0 > 0 {
                held = m;
            } else {
                self.tokens.push(self.buf[i] as u32);
            }
            i += 1;
        }
        if held.0 > 0 {
            self.tokens.push((held.0 as u32) << 16 | held.1 as u32);
        }
    }

    fn block(&mut self, last: bool, out: &mut Vec<u8>) {
        self.find_matches();
        let (mut lf, mut df) = ([0u32; 286], [0u32; 30]);
        lf[END] = 1;
        let mut extra = 0u64;
        for &t in &self.tokens {
            if t < 256 {
                lf[t as usize] += 1;
            } else {
                let (l, d) = (len_code((t >> 16) as usize), dist_code((t & 0xFFFF) as usize));
                lf[l.0] += 1;
                df[d.0] += 1;
                extra += (l.1 + d.1) as u64;
            }
        }
        let (mut ll, mut dl) = ([0u8; 286], [0u8; 30]);
        lengths(&lf, 15, &mut ll);
        lengths(&df, 15, &mut dl);
        let nlit = ll.iter().rposition(|&l| l > 0).map_or(257, |i| (i + 1).max(257));
        let ndist = dl.iter().rposition(|&l| l > 0).map_or(1, |i| i + 1);

        // The lengths, with runs shortened: (symbol, extra bits, value).
        let all: Vec<u8> = ll[..nlit].iter().chain(&dl[..ndist]).copied().collect();
        let mut runs: Vec<(u8, u32, u32)> = Vec::new();
        let mut i = 0;
        while i < all.len() {
            let v = all[i];
            let mut n = all[i..].iter().take_while(|&&x| x == v).count();
            i += n;
            if v == 0 {
                while n >= 11 {
                    let k = n.min(138);
                    runs.push((18, 7, k as u32 - 11));
                    n -= k;
                }
                if n >= 3 {
                    runs.push((17, 3, n as u32 - 3));
                    n = 0;
                }
            } else {
                runs.push((v, 0, 0));
                n -= 1;
                while n >= 3 {
                    let k = n.min(6);
                    runs.push((16, 2, k as u32 - 3));
                    n -= k;
                }
            }
            for _ in 0..n {
                runs.push((v, 0, 0));
            }
        }
        let mut cf = [0u32; 19];
        for r in &runs {
            cf[r.0 as usize] += 1;
        }
        let mut cl = [0u8; 19];
        lengths(&cf, 7, &mut cl);
        const ORDER: [usize; 19] = [16, 17, 18, 0, 8, 7, 9, 6, 10, 5, 11, 4, 12, 3, 13, 2, 14, 1, 15];
        let nclen = ORDER.iter().rposition(|&k| cl[k] > 0).map_or(4, |i| (i + 1).max(4));

        // Each way's size, in bits.
        let mut fl = [8u8; 288];
        fl[144..256].fill(9);
        fl[256..280].fill(7);
        let cost = |f: &[u32], l: &[u8]| f.iter().zip(l).map(|(f, l)| *f as u64 * *l as u64).sum::<u64>();
        let header = 14 + 3 * nclen as u64 + cost(&cf, &cl) + runs.iter().map(|r| r.1 as u64).sum::<u64>();
        let own = header + cost(&lf, &ll) + cost(&df, &dl) + extra;
        let fixed = cost(&lf, &fl) + cost(&df, &[5; 30]) + extra;
        let stored = 8 * self.len as u64 + 32 + 7 + if self.len > 0xFFFF { 40 } else { 0 };

        if stored < own.min(fixed) {
            let mut at = WINDOW;
            let end = WINDOW + self.len;
            loop {
                let n = (end - at).min(0xFFFF);
                let done = at + n == end;
                self.put((last && done) as u32, 3, out);
                self.align(out);
                out.extend_from_slice(&(n as u16).to_le_bytes());
                out.extend_from_slice(&(!(n as u16)).to_le_bytes());
                out.extend_from_slice(&self.buf[at..at + n]);
                at += n;
                if done {
                    break;
                }
            }
        } else {
            let (mut lc, mut dc) = ([0u16; 288], [0u16; 30]);
            let mut lens = [0u8; 288];
            if fixed <= own {
                self.put(last as u32 | 1 << 1, 3, out);
                lens = fl;
                dl = [5; 30];
            } else {
                self.put(last as u32 | 2 << 1, 3, out);
                self.put(nlit as u32 - 257, 5, out);
                self.put(ndist as u32 - 1, 5, out);
                self.put(nclen as u32 - 4, 4, out);
                for &k in &ORDER[..nclen] {
                    self.put(cl[k] as u32, 3, out);
                }
                let mut cc = [0u16; 19];
                codes(&cl, &mut cc);
                for &(s, n, v) in &runs {
                    self.put(cc[s as usize] as u32, cl[s as usize] as u32, out);
                    self.put(v, n, out);
                }
                lens[..286].copy_from_slice(&ll);
            }
            codes(&lens, &mut lc);
            codes(&dl, &mut dc);
            for k in 0..self.tokens.len() {
                let t = self.tokens[k];
                if t < 256 {
                    self.put(lc[t as usize] as u32, lens[t as usize] as u32, out);
                } else {
                    let (l, d) = (len_code((t >> 16) as usize), dist_code((t & 0xFFFF) as usize));
                    self.put(lc[l.0] as u32, lens[l.0] as u32, out);
                    self.put(l.2, l.1, out);
                    self.put(dc[d.0] as u32, dl[d.0] as u32, out);
                    self.put(d.2, d.1, out);
                }
            }
            self.put(lc[END] as u32, lens[END] as u32, out);
        }

        // The block's end is the next one's history. Every place in the
        // tables moves back BLOCK bytes (a multiple of WINDOW, so `prev`
        // keeps its order), and those that leave the window are forgotten.
        if !last {
            self.buf.copy_within(BLOCK.., 0);
            for v in self.head.iter_mut().chain(self.prev.iter_mut()) {
                *v = v.saturating_sub(BLOCK as u32);
            }
        }
        self.len = 0;
    }
}
