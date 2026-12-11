//! Writing PNG files (screenshots: gui/screenshot.rs).
//!
//! 8-bit RGB, no interlace. Each row gets the PNG filter (None, Sub, Up,
//! Average, Paeth) whose output has the smallest sum of absolute values,
//! the usual heuristic, and the rows are compressed with deflate: LZ77
//! matches found through hash chains, coded with Huffman codes made for
//! each block from its symbol counts (RFC 1951 3.2.7), in a zlib stream
//! (RFC 1950). Screens are mostly flat
//! colour, which filtering turns into runs that LZ77 takes in long matches.

use alloc::vec;
use alloc::vec::Vec;

/// A PNG of `w` x `h` pixels from `pixels`, rows top to bottom, each pixel
/// 0x00RRGGBB (the back buffer's format).
pub fn encode_rgb(pixels: &[u32], w: usize, h: usize) -> Vec<u8> {
    let raw = filter_rows(pixels, w, h);
    let mut z = Vec::with_capacity(raw.len() / 8 + 64);
    // zlib header: deflate, 32 KB window; FCHECK makes it a multiple of 31.
    z.push(0x78);
    z.push(0x01);
    deflate(&raw, &mut z);
    z.extend_from_slice(&adler32(&raw).to_be_bytes());

    let mut out = Vec::with_capacity(z.len() + 64);
    out.extend_from_slice(&[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A]);
    let mut ihdr = Vec::with_capacity(13);
    ihdr.extend_from_slice(&(w as u32).to_be_bytes());
    ihdr.extend_from_slice(&(h as u32).to_be_bytes());
    // Bit depth 8, colour type 2 (RGB), deflate, adaptive filtering, no interlace.
    ihdr.extend_from_slice(&[8, 2, 0, 0, 0]);
    chunk(&mut out, b"IHDR", &ihdr);
    chunk(&mut out, b"IDAT", &z);
    chunk(&mut out, b"IEND", &[]);
    out
}

fn chunk(out: &mut Vec<u8>, kind: &[u8; 4], data: &[u8]) {
    out.extend_from_slice(&(data.len() as u32).to_be_bytes());
    let start = out.len();
    out.extend_from_slice(kind);
    out.extend_from_slice(data);
    let crc = crc32(&out[start..]);
    out.extend_from_slice(&crc.to_be_bytes());
}

fn crc32(data: &[u8]) -> u32 {
    let mut table = [0u32; 256];
    for (n, t) in table.iter_mut().enumerate() {
        let mut c = n as u32;
        for _ in 0..8 {
            c = if c & 1 != 0 { 0xEDB8_8320 ^ (c >> 1) } else { c >> 1 };
        }
        *t = c;
    }
    let mut c = 0xFFFF_FFFFu32;
    for &b in data {
        c = table[((c ^ b as u32) & 0xFF) as usize] ^ (c >> 8);
    }
    c ^ 0xFFFF_FFFF
}

fn adler32(data: &[u8]) -> u32 {
    let (mut a, mut b) = (1u32, 0u32);
    // 5552: the most bytes before the sums must be reduced (RFC 1950).
    for block in data.chunks(5552) {
        for &x in block {
            a += x as u32;
            b += a;
        }
        a %= 65521;
        b %= 65521;
    }
    (b << 16) | a
}

/// The image's rows as PNG scanlines: a filter-type byte, then the row
/// filtered with it.
fn filter_rows(pixels: &[u32], w: usize, h: usize) -> Vec<u8> {
    let stride = w * 3;
    let mut out = Vec::with_capacity((stride + 1) * h);
    let mut prev = vec![0u8; stride];
    let mut cur = vec![0u8; stride];
    let mut trial = vec![0u8; stride];
    let mut best = vec![0u8; stride];
    for y in 0..h {
        for (x, &p) in pixels[y * w..y * w + w].iter().enumerate() {
            cur[x * 3] = (p >> 16) as u8;
            cur[x * 3 + 1] = (p >> 8) as u8;
            cur[x * 3 + 2] = p as u8;
        }
        let mut best_kind = 0u8;
        let mut best_cost = u64::MAX;
        for kind in 0..5u8 {
            for i in 0..stride {
                let a = if i >= 3 { cur[i - 3] } else { 0 };
                let b = prev[i];
                let c = if i >= 3 { prev[i - 3] } else { 0 };
                let pred = match kind {
                    0 => 0,
                    1 => a,
                    2 => b,
                    3 => ((a as u16 + b as u16) / 2) as u8,
                    _ => paeth(a, b, c),
                };
                trial[i] = cur[i].wrapping_sub(pred);
            }
            // Bytes as signed: small differences either way cost little.
            let cost: u64 = trial.iter().map(|&v| (v as i8).unsigned_abs() as u64).sum();
            if cost < best_cost {
                best_cost = cost;
                best_kind = kind;
                core::mem::swap(&mut best, &mut trial);
            }
        }
        out.push(best_kind);
        out.extend_from_slice(&best);
        core::mem::swap(&mut prev, &mut cur);
    }
    out
}

fn paeth(a: u8, b: u8, c: u8) -> u8 {
    let p = a as i16 + b as i16 - c as i16;
    let (pa, pb, pc) = ((p - a as i16).abs(), (p - b as i16).abs(), (p - c as i16).abs());
    if pa <= pb && pa <= pc { a } else if pb <= pc { b } else { c }
}

// -----| deflate: LZ77, then Huffman codes made for each block |-----

struct Bits<'a> {
    out: &'a mut Vec<u8>,
    acc: u32,
    n: u32,
}

impl Bits<'_> {
    /// `count` bits of `value`, least significant first (extra bits, headers).
    fn put(&mut self, value: u32, count: u32) {
        self.acc |= value << self.n;
        self.n += count;
        while self.n >= 8 {
            self.out.push(self.acc as u8);
            self.acc >>= 8;
            self.n -= 8;
        }
    }

    /// A Huffman code, which is sent most significant bit first.
    fn code(&mut self, code: u32, len: u32) {
        let mut rev = 0;
        for i in 0..len {
            rev |= ((code >> i) & 1) << (len - 1 - i);
        }
        self.put(rev, len);
    }

    fn flush(&mut self) {
        if self.n > 0 {
            self.out.push(self.acc as u8);
            self.acc = 0;
            self.n = 0;
        }
    }
}

const LEN_BASE: [u16; 29] = [3, 4, 5, 6, 7, 8, 9, 10, 11, 13, 15, 17, 19, 23, 27, 31, 35, 43, 51, 59, 67, 83, 99, 115, 131, 163, 195, 227, 258];
const LEN_EXTRA: [u8; 29] = [0, 0, 0, 0, 0, 0, 0, 0, 1, 1, 1, 1, 2, 2, 2, 2, 3, 3, 3, 3, 4, 4, 4, 4, 5, 5, 5, 5, 0];
const DIST_BASE: [u16; 30] = [1, 2, 3, 4, 5, 7, 9, 13, 17, 25, 33, 49, 65, 97, 129, 193, 257, 385, 513, 769, 1025, 1537, 2049, 3073, 4097, 6145, 8193, 12289, 16385, 24577];
const DIST_EXTRA: [u8; 30] = [0, 0, 0, 0, 1, 1, 2, 2, 3, 3, 4, 4, 5, 5, 6, 6, 7, 7, 8, 8, 9, 9, 10, 10, 11, 11, 12, 12, 13, 13];

const WINDOW: usize = 32 * 1024;
const MIN_MATCH: usize = 3;
const MAX_MATCH: usize = 258;
const HASH_BITS: u32 = 15;
/// How many earlier places with the same three bytes are tried.
const CHAIN: usize = 48;
/// A match this long is taken without looking for a longer one.
const GOOD_ENOUGH: usize = 128;

fn hash3(d: &[u8], i: usize) -> usize {
    let v = (d[i] as u32) << 16 | (d[i + 1] as u32) << 8 | d[i + 2] as u32;
    (v.wrapping_mul(2_654_435_761) >> (32 - HASH_BITS)) as usize
}

/// One LZ77 step: a literal byte (dist 0), or `len` bytes from `dist` back.
#[derive(Clone, Copy)]
struct Token {
    len: u16,
    dist: u16,
}

/// The LZ77 tokens for `data`.
fn lz77(data: &[u8]) -> Vec<Token> {
    // head: the latest place each hash was seen (+1; 0 for none). prev: the
    // place before it with the same hash, for each place in the window.
    let mut head = vec![0u32; 1 << HASH_BITS];
    let mut prev = vec![0u32; WINDOW];
    let n = data.len();
    let mut tokens = Vec::with_capacity(n / 8 + 16);
    let insert = |head: &mut [u32], prev: &mut [u32], i: usize| {
        if i + MIN_MATCH <= n {
            let h = hash3(data, i);
            prev[i % WINDOW] = head[h];
            head[h] = i as u32 + 1;
        }
    };
    let mut i = 0;
    while i < n {
        let mut best_len = 0;
        let mut best_dist = 0;
        if i + MIN_MATCH <= n {
            let mut cand = head[hash3(data, i)];
            let limit = (n - i).min(MAX_MATCH);
            let mut tries = 0;
            while cand != 0 && tries < CHAIN {
                let j = cand as usize - 1;
                if i - j > WINDOW - 1 {
                    break;
                }
                let probe = best_len.min(limit - 1);
                if data[j + probe] == data[i + probe] {
                    let mut l = 0;
                    while l < limit && data[j + l] == data[i + l] {
                        l += 1;
                    }
                    if l > best_len {
                        best_len = l;
                        best_dist = i - j;
                        if l >= GOOD_ENOUGH || l == limit {
                            break;
                        }
                    }
                }
                let next = prev[j % WINDOW];
                // Chains only go back: a link that doesn't ends it.
                if next >= cand {
                    break;
                }
                cand = next;
                tries += 1;
            }
        }
        if best_len >= MIN_MATCH {
            tokens.push(Token { len: best_len as u16, dist: best_dist as u16 });
            for k in i..i + best_len {
                insert(&mut head, &mut prev, k);
            }
            i += best_len;
        } else {
            tokens.push(Token { len: data[i] as u16, dist: 0 });
            insert(&mut head, &mut prev, i);
            i += 1;
        }
    }
    tokens
}

fn len_index(len: usize) -> usize {
    LEN_BASE.iter().rposition(|&b| b as usize <= len).unwrap_or(0)
}

fn dist_index(dist: usize) -> usize {
    DIST_BASE.iter().rposition(|&b| b as usize <= dist).unwrap_or(0)
}

/// Code lengths (at most `limit` bits) for symbols used `freq` times: a
/// Huffman code, its counts halved and built again while it is too deep.
/// At least two symbols get a code, so the code is complete, which
/// decoders require (zlib refuses an incomplete code-length code).
fn code_lengths(freq: &[u32], limit: u8) -> Vec<u8> {
    let mut f: Vec<u32> = freq.to_vec();
    let mut k = 0;
    while f.iter().filter(|&&x| x > 0).count() < 2 && k < f.len() {
        if f[k] == 0 {
            f[k] = 1;
        }
        k += 1;
    }
    loop {
        let lens = huffman(&f);
        if lens.iter().all(|&l| l <= limit) {
            return lens;
        }
        for x in f.iter_mut().filter(|x| **x > 0) {
            *x = (*x + 1) / 2;
        }
    }
}

/// Huffman code lengths for the symbols with a count (each leaf's depth).
fn huffman(freq: &[u32]) -> Vec<u8> {
    use alloc::collections::BinaryHeap;
    use core::cmp::Reverse;
    let n = freq.len();
    // Nodes: the leaves, then each merge. parent[k]: the node above k.
    let mut parent: Vec<usize> = vec![usize::MAX; n];
    let mut heap = BinaryHeap::new();
    for (k, &x) in freq.iter().enumerate() {
        if x > 0 {
            heap.push(Reverse((x as u64, k)));
        }
    }
    while heap.len() > 1 {
        let Reverse((a, ka)) = heap.pop().unwrap();
        let Reverse((b, kb)) = heap.pop().unwrap();
        let node = parent.len();
        parent.push(usize::MAX);
        parent[ka] = node;
        parent[kb] = node;
        heap.push(Reverse((a + b, node)));
    }
    let mut lens = vec![0u8; n];
    for (k, l) in lens.iter_mut().enumerate() {
        if freq[k] == 0 {
            continue;
        }
        let mut depth = 0u8;
        let mut node = k;
        while parent[node] != usize::MAX {
            node = parent[node];
            depth = depth.saturating_add(1);
        }
        *l = depth;
    }
    lens
}

/// The canonical codes for `lens` (RFC 1951 3.2.2).
fn canonical(lens: &[u8]) -> Vec<u32> {
    let mut count = [0u32; 16];
    for &l in lens {
        count[l as usize] += 1;
    }
    count[0] = 0;
    let mut next = [0u32; 16];
    let mut code = 0;
    for bits in 1..16 {
        code = (code + count[bits - 1]) << 1;
        next[bits] = code;
    }
    lens.iter().map(|&l| {
        if l == 0 {
            0
        } else {
            let c = next[l as usize];
            next[l as usize] += 1;
            c
        }
    }).collect()
}

/// The code lengths of both alphabets, run-length coded with the
/// code-length alphabet: (symbol, extra bits value).
fn rle_lengths(lens: &[u8]) -> Vec<(u8, u8)> {
    let mut out = Vec::new();
    let mut i = 0;
    while i < lens.len() {
        let l = lens[i];
        let mut run = 1;
        while i + run < lens.len() && lens[i + run] == l {
            run += 1;
        }
        let mut left = run;
        if l == 0 {
            while left >= 11 {
                let k = left.min(138);
                out.push((18, (k - 11) as u8));
                left -= k;
            }
            if left >= 3 {
                out.push((17, (left - 3) as u8));
                left = 0;
            }
        } else {
            // The length itself once, then repeats of it.
            out.push((l, 0));
            left -= 1;
            while left >= 3 {
                let k = left.min(6);
                out.push((16, (k - 3) as u8));
                left -= k;
            }
        }
        for _ in 0..left {
            out.push((l, 0));
        }
        i += run;
    }
    out
}

/// The order the code-length code's lengths are sent in.
const CL_ORDER: [usize; 19] = [16, 17, 18, 0, 8, 7, 9, 6, 10, 5, 11, 4, 12, 3, 13, 2, 14, 1, 15];

/// `tokens` as one deflate block with codes made for it (BTYPE 10).
fn dynamic_block(bits: &mut Bits, tokens: &[Token], last: bool) {
    let mut lit_freq = [0u32; 286];
    let mut dist_freq = [0u32; 30];
    for t in tokens {
        if t.dist == 0 {
            lit_freq[t.len as usize] += 1;
        } else {
            lit_freq[257 + len_index(t.len as usize)] += 1;
            dist_freq[dist_index(t.dist as usize)] += 1;
        }
    }
    lit_freq[256] = 1;
    let lit_lens = code_lengths(&lit_freq, 15);
    let dist_lens = code_lengths(&dist_freq, 15);
    let hlit = lit_lens.iter().rposition(|&l| l > 0).map_or(257, |p| (p + 1).max(257));
    let hdist = dist_lens.iter().rposition(|&l| l > 0).map_or(1, |p| p + 1);
    let mut all = Vec::with_capacity(hlit + hdist);
    all.extend_from_slice(&lit_lens[..hlit]);
    all.extend_from_slice(&dist_lens[..hdist]);
    let rle = rle_lengths(&all);
    let mut cl_freq = [0u32; 19];
    for &(sym, _) in &rle {
        cl_freq[sym as usize] += 1;
    }
    let cl_lens = code_lengths(&cl_freq, 7);
    let hclen = CL_ORDER.iter().rposition(|&k| cl_lens[k] > 0).map_or(4, |p| (p + 1).max(4));

    bits.put(last as u32, 1);
    bits.put(2, 2);
    bits.put((hlit - 257) as u32, 5);
    bits.put((hdist - 1) as u32, 5);
    bits.put((hclen - 4) as u32, 4);
    for &k in &CL_ORDER[..hclen] {
        bits.put(cl_lens[k] as u32, 3);
    }
    let cl_codes = canonical(&cl_lens);
    for &(sym, extra) in &rle {
        bits.code(cl_codes[sym as usize], cl_lens[sym as usize] as u32);
        match sym {
            16 => bits.put(extra as u32, 2),
            17 => bits.put(extra as u32, 3),
            18 => bits.put(extra as u32, 7),
            _ => {}
        }
    }

    let lit_codes = canonical(&lit_lens);
    let dist_codes = canonical(&dist_lens);
    for t in tokens {
        if t.dist == 0 {
            let s = t.len as usize;
            bits.code(lit_codes[s], lit_lens[s] as u32);
        } else {
            let (len, dist) = (t.len as usize, t.dist as usize);
            let li = len_index(len);
            bits.code(lit_codes[257 + li], lit_lens[257 + li] as u32);
            bits.put((len - LEN_BASE[li] as usize) as u32, LEN_EXTRA[li] as u32);
            let di = dist_index(dist);
            bits.code(dist_codes[di], dist_lens[di] as u32);
            bits.put((dist - DIST_BASE[di] as usize) as u32, DIST_EXTRA[di] as u32);
        }
    }
    bits.code(lit_codes[256], lit_lens[256] as u32);
}

/// Tokens a block holds: codes made for each part of the picture.
const BLOCK_TOKENS: usize = 1 << 15;

/// `data` as deflate blocks with codes made for each (dynamic Huffman),
/// appended to `out`.
fn deflate(data: &[u8], out: &mut Vec<u8>) {
    let tokens = lz77(data);
    let mut bits = Bits { out, acc: 0, n: 0 };
    if tokens.is_empty() {
        // An empty stream: one final fixed block holding only its end.
        bits.put(1, 1);
        bits.put(1, 2);
        bits.code(0, 7);
    } else {
        let blocks = tokens.len().div_ceil(BLOCK_TOKENS);
        for (k, part) in tokens.chunks(BLOCK_TOKENS).enumerate() {
            dynamic_block(&mut bits, part, k + 1 == blocks);
        }
    }
    bits.flush();
}
