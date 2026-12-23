//! MP3: MPEG-1, 2 and 2.5 Layer III, at constant or variable bit rates, with
//! LAME's gapless information. Not free-format, nor Layers I and II.
//!
//! The order of things in a frame follows ISO/IEC 11172-3; the transforms
//! are the standard's sums, with their symmetries used, in fixed point.

use alloc::vec;
use alloc::vec::Vec;

use super::bits::Msb;
use super::fixed::{cos, mul, q30, sample, sin, PI};
use super::mp3_tables::*;
use super::{Decoder, Error, Format, Input, Order, Result};

/// Lines of the spectrum a granule has, for a channel.
const LINES: usize = 576;
/// How far back a frame's data may start, in bytes.
const RESERVOIR: usize = 511;
/// The decoder's own delay, in samples, on top of the encoder's.
const DECODER_DELAY: u64 = 529;
/// Every this many frames, the index has one's place.
const INDEX_STEP: u64 = 8;

// -----| frame headers |-----

#[derive(Clone, Copy)]
struct Header {
    raw: [u8; 4],
    mpeg1: bool,
    /// 0 to 8: 11025, 12000, 8000, 22050, 24000, 16000, 44100, 48000, 32000.
    rate_index: usize,
    rate: u32,
    mono: bool,
    ms: bool,
    intensity: bool,
    crc: bool,
    /// Its size in bytes, this header included.
    size: usize,
}

impl Header {
    fn parse(b: &[u8]) -> Option<Header> {
        let raw: [u8; 4] = b.get(..4)?.try_into().ok()?;
        if raw[0] != 0xFF || raw[1] & 0xE0 != 0xE0 {
            return None;
        }
        let version = raw[1] >> 3 & 3; // 0: 2.5, 2: 2, 3: 1
        let layer = raw[1] >> 1 & 3; // 1: III
        let (bitrate, rate) = ((raw[2] >> 4) as usize, (raw[2] >> 2 & 3) as usize);
        if version == 1 || layer != 1 || bitrate == 0 || bitrate == 15 || rate == 3 {
            return None;
        }
        let mpeg1 = version == 3;
        const KBPS: [[u32; 15]; 2] = [
            [0, 8, 16, 24, 32, 40, 48, 56, 64, 80, 96, 112, 128, 144, 160],
            [0, 32, 40, 48, 56, 64, 80, 96, 112, 128, 160, 192, 224, 256, 320],
        ];
        let kbps = KBPS[mpeg1 as usize][bitrate];
        let hz = [44_100, 48_000, 32_000][rate] >> match version { 3 => 0, 2 => 1, _ => 2 };
        let (mode, ext) = (raw[3] >> 6, raw[3] >> 4 & 3);
        let size = (if mpeg1 { 144 } else { 72 }) * kbps * 1000 / hz + (raw[2] >> 1 & 1) as u32;
        Some(Header {
            raw,
            mpeg1,
            rate_index: rate + match version { 3 => 6, 2 => 3, _ => 0 },
            rate: hz,
            mono: mode == 3,
            ms: mode == 1 && ext & 2 != 0,
            intensity: mode == 1 && ext & 1 != 0,
            crc: raw[1] & 1 == 0,
            size: size as usize,
        })
    }

    /// Could `other` be another frame of the same file?
    fn like(&self, other: &Header) -> bool {
        (self.raw[1] ^ other.raw[1]) & 0xFE == 0 && self.rate_index == other.rate_index
    }

    fn channels(&self) -> usize {
        if self.mono { 1 } else { 2 }
    }

    fn granules(&self) -> usize {
        if self.mpeg1 { 2 } else { 1 }
    }

    fn samples(&self) -> usize {
        LINES * self.granules()
    }

    /// The subbands that a mixed block has long: 8000 Hz's first bands are
    /// twice as wide.
    fn mixed_subbands(&self) -> usize {
        if self.rate_index == 2 { 4 } else { 2 }
    }

    fn side_size(&self) -> usize {
        match (self.mpeg1, self.mono) {
            (true, false) => 32,
            (true, true) | (false, false) => 17,
            (false, true) => 9,
        }
    }
}

// -----| tables made when a file is opened |-----

struct Tables {
    /// n^(4/3), as mantissa (its top bit set) and how many bits the whole
    /// part has.
    pow43: Vec<(u32, u8)>,
    /// 2^(n/4) in Q30.
    quarter: [i64; 4],
    /// cos((2i + 19)(2k + 1) pi / 72) for the outputs 0-8 and 18-26.
    long: Vec<[i64; 18]>,
    /// cos((2i + 7)(2k + 1) pi / 24).
    short: [[i64; 6]; 12],
    /// The four block types' windows (type 2's is 12 long).
    windows: [[i64; 36]; 4],
    /// Alias reduction.
    cs: [i64; 8],
    ca: [i64; 8],
    /// cos(m (2k + 1) pi / 64).
    dct: Vec<[i64; 16]>,
    /// Intensity stereo's ratios for positions 0-6.
    pan: [(i64, i64); 7],
}

/// The cube root of `v`, rounded down.
fn cbrt(v: u128) -> u64 {
    let mut r = 0u64;
    for bit in (0..42).rev() {
        let t = r | 1 << bit;
        if (t as u128) * (t as u128) * (t as u128) <= v {
            r = t;
        }
    }
    r
}

/// The square root of 0 <= v, by Newton's method.
fn sqrt(v: f64) -> f64 {
    if v <= 0.0 {
        return 0.0;
    }
    let mut r = if v > 1.0 { v } else { 1.0 };
    for _ in 0..60 {
        r = (r + v / r) / 2.0;
    }
    r
}

impl Tables {
    fn new() -> Tables {
        let pow43 = (0..8207u64).map(|n| {
            if n == 0 {
                return (0, 0);
            }
            // cbrt(n^4), with 24 more bits.
            let r = cbrt((n as u128).pow(4) << 72);
            let bits = 64 - r.leading_zeros();
            let m = if bits >= 32 { r >> (bits - 32) } else { r << (32 - bits) };
            (m as u32, (bits - 24) as u8)
        }).collect();
        let root2 = sqrt(2.0);
        let mut windows = [[0i64; 36]; 4];
        for i in 0..36 {
            let long = sin(PI / 36.0 * (i as f64 + 0.5));
            let short = |k: usize| sin(PI / 12.0 * (k as f64 + 0.5));
            windows[0][i] = q30(long);
            let start = match i {
                0..=17 => long,
                18..=23 => 1.0,
                24..=29 => short(i - 18),
                _ => 0.0,
            };
            windows[1][i] = q30(start);
            windows[3][35 - i] = q30(start);
            if i < 12 {
                windows[2][i] = q30(short(i));
            }
        }
        const C: [f64; 8] = [-0.6, -0.535, -0.33, -0.185, -0.095, -0.041, -0.0142, -0.0037];
        let mut short = [[0i64; 6]; 12];
        for (i, row) in short.iter_mut().enumerate() {
            for (k, v) in row.iter_mut().enumerate() {
                *v = q30(cos(((2 * i + 7) * (2 * k + 1)) as f64 * PI / 24.0));
            }
        }
        // is_ratio = tan(position pi / 12); left ratio / (1 + ratio).
        let mut pan = [(0, 0); 7];
        for (i, p) in pan.iter_mut().enumerate() {
            let (s, c) = (sin(i as f64 * PI / 12.0), cos(i as f64 * PI / 12.0));
            *p = (q30(s / (s + c)), q30(c / (s + c)));
        }
        Tables {
            pow43,
            quarter: [1 << 30, q30(sqrt(root2)), q30(root2), q30(root2 * sqrt(root2))],
            long: (0..9).chain(18..27).map(|i| {
                core::array::from_fn(|k| q30(cos(((2 * i + 19) * (2 * k + 1)) as f64 * PI / 72.0)))
            }).collect(),
            short,
            windows,
            cs: C.map(|c| q30(1.0 / sqrt(1.0 + c * c))),
            ca: C.map(|c| q30(c / sqrt(1.0 + c * c))),
            dct: (0..32).map(|m| {
                core::array::from_fn(|k| q30(cos((m * (2 * k + 1)) as f64 * PI / 64.0)))
            }).collect(),
            pan,
        }
    }

    /// 2^(-e/4) in Q30, for e >= 0.
    fn down(&self, e: u32) -> i64 {
        // 2^(-e/4) = 2^((-e mod 4) / 4) / 2^ceil(e/4)
        self.quarter[(e.wrapping_neg() & 3) as usize] >> e.div_ceil(4).min(63)
    }
}

// -----| a granule |-----

/// One channel of a granule: its side information.
#[derive(Clone, Copy)]
struct Granule {
    /// Bits of scale factors and Huffman codes.
    bits: usize,
    big_values: usize,
    global_gain: i32,
    scalefac_compress: u32,
    block_type: usize,
    mixed: bool,
    tables: [usize; 3],
    /// The first line of regions 1 and 2.
    regions: [usize; 2],
    subblock_gain: [i32; 3],
    preflag: bool,
    scalefac_scale: i32,
    quads_b: bool,
    scfsi: u32,
    bands: &'static [u8],
    long_bands: usize,
    short_bands: usize,
}

impl Granule {
    fn read(r: &mut Msb, h: &Header, scfsi: u32) -> Option<Granule> {
        // 11025 and 12000 Hz have the same bands.
        let bands_at = h.rate_index.saturating_sub(1);
        let bits = r.get(12) as usize;
        let big_values = r.get(9) as usize;
        if big_values > LINES / 2 {
            return None;
        }
        let global_gain = r.get(8) as i32;
        let scalefac_compress = r.get(if h.mpeg1 { 4 } else { 9 });
        let mut g = Granule {
            bits, big_values, global_gain, scalefac_compress,
            block_type: 0, mixed: false, tables: [0; 3], regions: [LINES; 2], subblock_gain: [0; 3],
            preflag: false, scalefac_scale: 0, quads_b: false, scfsi,
            bands: SFB_LONG[bands_at], long_bands: 22, short_bands: 0,
        };
        let counts;
        if r.get(1) != 0 {
            g.block_type = r.get(2) as usize;
            if g.block_type == 0 {
                return None;
            }
            g.mixed = r.get(1) != 0;
            counts = [if g.block_type == 2 && !g.mixed { 9 } else { 8 }, usize::MAX];
            if g.block_type == 2 {
                if g.mixed {
                    g.bands = SFB_MIXED[bands_at];
                    g.long_bands = if h.mpeg1 { 8 } else { 6 };
                    g.short_bands = 30;
                } else {
                    g.bands = SFB_SHORT[bands_at];
                    g.long_bands = 0;
                    g.short_bands = 39;
                }
            }
            g.tables = [r.get(5) as usize, r.get(5) as usize, 0];
            for s in g.subblock_gain.iter_mut() {
                *s = r.get(3) as i32;
            }
        } else {
            g.tables = [r.get(5) as usize, r.get(5) as usize, r.get(5) as usize];
            let first = r.get(4) as usize + 1;
            counts = [first, first + r.get(3) as usize + 1];
        }
        for (end, n) in g.regions.iter_mut().zip(counts) {
            *end = g.bands.iter().take(n).map(|&b| b as usize).sum();
        }
        g.preflag = if h.mpeg1 { r.get(1) != 0 } else { scalefac_compress >= 500 };
        g.scalefac_scale = r.get(1) as i32;
        g.quads_b = r.get(1) != 0;
        Some(g)
    }

    fn band_count(&self) -> usize {
        self.long_bands + self.short_bands
    }

    /// How many of the 32 subbands are coded in long blocks.
    fn long_subbands(&self, h: &Header) -> usize {
        match (self.block_type, self.mixed) {
            (2, false) => 0,
            (2, true) => h.mixed_subbands(),
            _ => 32,
        }
    }
}

/// The Huffman coded values of a granule, in `is`; how many there are. `end`
/// is the bit its data ends at.
fn huffman(r: &mut Msb, g: &Granule, end: usize, is: &mut [i32; LINES]) -> usize {
    is.fill(0);
    let big = g.big_values * 2;
    let mut i = 0;
    while i < big {
        let region = g.regions.iter().filter(|&&e| i >= e).count();
        let stop = if region < 2 { g.regions[region].min(big) } else { big };
        let (at, linbits) = HUFFMAN_AT[g.tables[region] & 31];
        let table = &HUFFMAN[at as usize..];
        while i < stop {
            let mut look = r.peek();
            let (mut used, mut w, mut base) = (0usize, 5u32, 0usize);
            let leaf = loop {
                let e = table.get(base + (look >> (64 - w)) as usize).copied().unwrap_or(0) as i32;
                // The longest code has 19 bits.
                if e >= 0 || used > 32 {
                    break e.max(0) as usize;
                }
                look <<= w;
                used += w as usize;
                w = (e & 7) as u32;
                base = (-(e >> 3)) as usize;
                if w == 0 {
                    break 0;
                }
            };
            r.skip(used + (leaf >> 8));
            for k in 0..2 {
                let mut v = (leaf >> (4 * k) & 15) as i32;
                if v == 15 && linbits > 0 {
                    v += r.get(linbits as u32) as i32;
                }
                if v != 0 && r.get(1) != 0 {
                    v = -v;
                }
                if let Some(o) = is.get_mut(i + k) {
                    *o = v;
                }
            }
            i += 2;
        }
        if r.pos > end {
            break;
        }
    }
    let table: &[u8] = if g.quads_b { &QUADS_B } else { &QUADS_A };
    while i + 4 <= LINES && r.pos < end {
        let look = r.peek();
        let mut e = table[(look >> 60) as usize] as usize;
        if e & 8 == 0 {
            let more = e & 3;
            e = table.get((e >> 3) + (look << 4 >> (64 - more.max(1))) as usize).copied().unwrap_or(1) as usize;
        }
        r.skip(e & 7);
        for k in 0..4 {
            if e & (128 >> k) != 0 {
                is[i + k] = if r.get(1) != 0 { -1 } else { 1 };
            }
        }
        if r.pos > end {
            // Past its end: not values, but what filled the space.
            is[i..i + 4].fill(0);
            break;
        }
        i += 4;
    }
    i.min(LINES)
}

/// One channel's state from frame to frame.
struct Channel {
    /// The scale factors (or intensity positions), kept for scfsi.
    scf: [u8; 40],
    /// Each subband's second half of the last block.
    overlap: Vec<[i64; 18]>,
    /// The synthesis filter's memory, and where its newest 64 are.
    v: Vec<i64>,
    v_at: usize,
}

impl Channel {
    fn new() -> Channel {
        Channel { scf: [0; 40], overlap: vec![[0; 18]; 32], v: vec![0; 1024], v_at: 0 }
    }

    fn reset(&mut self) {
        self.scf = [0; 40];
        self.overlap.fill([0; 18]);
        self.v.fill(0);
    }

    /// Read the scale factors: the exponent each band is down by, in
    /// quarters of a power of 2.
    fn scale_factors(&mut self, r: &mut Msb, g: &Granule, h: &Header, right: bool) -> [i32; 40] {
        let row = (g.short_bands != 0) as usize + (g.long_bands == 0) as usize;
        let mut counts = &SCF_PARTITIONS[row][..4];
        let mut sizes = [0u32; 4];
        let mut scfsi = 0;
        // MPEG-2's right channel holds intensity positions, the highest
        // value meaning "none".
        let mut positions = false;
        if h.mpeg1 {
            const SIZES: [(u32, u32); 16] = [
                (0, 0), (0, 1), (0, 2), (0, 3), (3, 0), (1, 1), (1, 2), (1, 3),
                (2, 1), (2, 2), (2, 3), (3, 1), (3, 2), (3, 3), (4, 2), (4, 3),
            ];
            let (a, b) = SIZES[g.scalefac_compress as usize & 15];
            sizes = [a, a, b, b];
            scfsi = g.scfsi;
        } else {
            const MODULI: [[u32; 4]; 6] = [[5, 5, 4, 4], [5, 5, 4, 1], [4, 3, 1, 1], [5, 6, 6, 1], [4, 4, 4, 1], [4, 3, 1, 1]];
            positions = right && h.intensity;
            let mut c = g.scalefac_compress >> positions as u32;
            let mut k = if positions { 3 } else { 0 };
            while k < MODULI.len() {
                let m = MODULI[k];
                let all: u32 = m.iter().product();
                if c < all {
                    sizes = [c / (m[1] * m[2] * m[3]) % m[0], c / (m[2] * m[3]) % m[1], c / m[3] % m[2], c % m[3]];
                    break;
                }
                c -= all;
                k += 1;
            }
            counts = SCF_PARTITIONS[row].get(4 + 4 * k..8 + 4 * k).unwrap_or(counts);
        }
        let mut scf = [0i32; 40];
        let mut at = 0;
        for (i, (&n, &bits)) in counts.iter().zip(&sizes).enumerate() {
            for _ in 0..n {
                if at >= 39 {
                    break;
                }
                if scfsi & (8 >> i) == 0 {
                    let v = r.get(bits);
                    self.scf[at] = if positions && bits > 0 && v == (1 << bits) - 1 { 255 } else { v as u8 };
                    scf[at] = v as i32;
                } else {
                    scf[at] = self.scf[at] as i32;
                }
                at += 1;
            }
        }
        for s in self.scf[at..].iter_mut() {
            *s = 0;
        }
        if g.preflag && g.short_bands == 0 {
            const PRE: [i32; 10] = [1, 1, 1, 1, 2, 2, 3, 3, 3, 2];
            for (s, p) in scf[11..21].iter_mut().zip(PRE) {
                *s += p;
            }
        }
        for s in scf.iter_mut() {
            *s <<= 1 + g.scalefac_scale;
        }
        for (i, s) in scf[g.long_bands..g.band_count()].iter_mut().enumerate() {
            if g.short_bands != 0 {
                *s += 8 * g.subblock_gain[i % 3];
            }
        }
        scf
    }

    /// The spectrum `x` to samples of each subband (in time order, a
    /// subband's 18 together), adding the last block's half.
    fn hybrid(&mut self, t: &Tables, g: &Granule, h: &Header, x: &mut [i64]) {
        let (long, mixed) = (g.long_subbands(h), h.mixed_subbands());
        for (sb, (line, over)) in x.chunks_exact_mut(18).zip(self.overlap.iter_mut()).enumerate() {
            let mut y = [0i64; 36];
            if g.block_type == 2 && sb >= long {
                for w in 0..3 {
                    for i in 0..12 {
                        let s = (0..6).fold(0i64, |s, k| s.wrapping_add(line[w + 3 * k].wrapping_mul(t.short[i][k]))) >> 30;
                        let o = &mut y[6 + 6 * w + i];
                        *o = o.wrapping_add(mul(s, t.windows[2][i]));
                    }
                }
            } else {
                // The first subbands of a mixed block have the usual window.
                let window = &t.windows[if g.mixed && sb < mixed { 0 } else { g.block_type }];
                let quiet = line.iter().all(|&v| v == 0);
                for i in 0..9 {
                    if quiet {
                        break;
                    }
                    let sum = |row: &[i64; 18]| line.iter().zip(row).fold(0i64, |s, (a, b)| s.wrapping_add(a.wrapping_mul(*b))) >> 30;
                    let (a, b) = (sum(&t.long[i]), sum(&t.long[9 + i]));
                    // The first half is antisymmetric, the second symmetric.
                    y[i] = mul(a, window[i]);
                    y[17 - i] = mul(a.wrapping_neg(), window[17 - i]);
                    y[18 + i] = mul(b, window[18 + i]);
                    y[35 - i] = mul(b, window[35 - i]);
                }
            }
            for i in 0..18 {
                let v = y[i].wrapping_add(over[i]);
                // Every other subband has its spectrum turned round.
                line[i] = if sb & 1 != 0 && i & 1 != 0 { v.wrapping_neg() } else { v };
                over[i] = y[18 + i];
            }
        }
    }

    /// The subbands' samples `x` to sound: 576 samples in every `step`th of
    /// `out`.
    fn synthesis(&mut self, t: &Tables, x: &[i64], out: &mut [i32], step: usize) {
        for slot in 0..18 {
            // The 32 points' DCT, by even and odd rows.
            let mut c = [0i64; 32];
            let (mut even, mut odd) = ([0i64; 16], [0i64; 16]);
            for k in 0..16 {
                let (a, b) = (x[k * 18 + slot], x[(31 - k) * 18 + slot]);
                even[k] = a.wrapping_add(b);
                odd[k] = a.wrapping_sub(b);
            }
            for (m, c) in c.iter_mut().enumerate() {
                let half = if m & 1 == 0 { &even } else { &odd };
                *c = half.iter().zip(&t.dct[m]).fold(0i64, |s, (a, b)| s.wrapping_add(a.wrapping_mul(*b))) >> 30;
            }
            self.v_at = (self.v_at + 1024 - 64) % 1024;
            let v = &mut self.v[self.v_at..self.v_at + 64];
            for i in 0..16 {
                v[i] = c[16 + i];
                v[48 + i] = c[i].wrapping_neg();
            }
            v[16] = 0;
            for i in 17..48 {
                v[i] = c[48 - i].wrapping_neg();
            }
            for j in 0..32 {
                let mut s = 0i64;
                for i in 0..8 {
                    let a = self.v[(self.v_at + 128 * i + j) % 1024];
                    let b = self.v[(self.v_at + 128 * i + 96 + j) % 1024];
                    s = s.wrapping_add(a.wrapping_mul(WINDOW[64 * i + j] as i64))
                        .wrapping_add(b.wrapping_mul(WINDOW[64 * i + 32 + j] as i64));
                }
                if let Some(o) = out.get_mut((slot * 32 + j) * step) {
                    *o = sample(s.wrapping_add(1 << 15) >> 16);
                }
            }
        }
    }
}

/// The quantized values to the spectrum (Q28).
fn dequantize(t: &Tables, g: &Granule, h: &Header, scf: &[i32; 40], is: &[i32; LINES], x: &mut [i64]) {
    // Middle and side are each down by 1/sqrt 2.
    let gain = g.global_gain - 210 - if h.ms { 2 } else { 0 };
    let mut at = 0;
    for (band, &width) in g.bands.iter().enumerate() {
        let e = gain - scf[band.min(39)];
        let frac = t.quarter[(e & 3) as usize] as u64;
        for i in at..(at + width as usize).min(LINES) {
            let v = is[i];
            x[i] = if v == 0 {
                0
            } else {
                let (m, whole) = t.pow43[(v.unsigned_abs() as usize).min(8206)];
                // m * 2^(whole - 32) * frac * 2^-30 * 2^(e >> 2), in Q28.
                let p = m as u64 * frac;
                let shift = 34 - whole as i32 - (e >> 2);
                let v28 = if shift <= 0 { 1 << 32 } else if shift > 62 { 0 } else { ((p >> (shift - 1)) + 1 >> 1).min(1 << 32) as i64 };
                if v < 0 { -v28 } else { v28 }
            };
        }
        at += width as usize;
    }
}

/// Middle/side and intensity stereo.
fn stereo(t: &Tables, g: &[Granule; 2], h: &Header, scf: &mut [u8; 40], x: &mut [i64]) {
    let (left, right) = x.split_at_mut(LINES);
    let ms = |l: &mut [i64], r: &mut [i64]| {
        for (l, r) in l.iter_mut().zip(r) {
            (*l, *r) = (l.wrapping_add(*r), l.wrapping_sub(*r));
        }
    };
    if !h.intensity {
        if h.ms {
            ms(left, right);
        }
        return;
    }
    let g0 = &g[0];
    // The last band with anything in it in the right channel (for each
    // window of short blocks): intensity starts after it.
    let mut last = [-1i32; 3];
    let mut at = 0;
    for (i, &w) in g0.bands.iter().enumerate() {
        if right[at..at + w as usize].iter().any(|&v| v != 0) {
            last[i % 3] = i as i32;
        }
        at += w as usize;
    }
    if g0.long_bands != 0 {
        last = [*last.iter().max().unwrap_or(&-1); 3];
    }
    // The last band has no position of its own: the one before's.
    let n = g0.band_count();
    let windows = if g0.short_bands != 0 { 3 } else { 1 };
    for (i, &l) in last.iter().enumerate().take(windows) {
        let top = n - windows + i;
        let before = top - windows;
        scf[top] = if l >= before as i32 { if h.mpeg1 { 3 } else { 0 } } else { scf[before] };
    }
    let half_steps = g[1].scalefac_compress & 1 != 0;
    let mut at = 0;
    for (i, &w) in g0.bands.iter().enumerate() {
        let (l, r) = (&mut left[at..at + w as usize], &mut right[at..at + w as usize]);
        at += w as usize;
        let position = scf[i.min(39)] as usize;
        if i as i32 > last[i % 3] && position < if h.mpeg1 { 7 } else { 64 } {
            let (mut kl, mut kr) = if h.mpeg1 {
                t.pan[position]
            } else {
                let k = t.down((position as u32).div_ceil(2) << half_steps as u32);
                if position & 1 != 0 { (k, 1 << 30) } else { (1 << 30, k) }
            };
            if h.ms {
                // Not down by 1/sqrt 2 after all.
                kl = mul(kl, t.quarter[2]);
                kr = mul(kr, t.quarter[2]);
            }
            for (l, r) in l.iter_mut().zip(r) {
                *r = mul(*l, kr);
                *l = mul(*l, kl);
            }
        } else if h.ms {
            ms(l, r);
        }
    }
}

/// Short blocks' lines from window by window to line by line.
fn reorder(bands: &[u8], x: &mut [i64], scratch: &mut Vec<i64>) {
    scratch.clear();
    scratch.extend_from_slice(x);
    let mut at = 0;
    for w in bands.chunks_exact(3) {
        let w = w[0] as usize;
        for i in 0..w {
            for k in 0..3 {
                if let (Some(o), Some(&v)) = (x.get_mut(at + 3 * i + k), scratch.get(at + w * k + i)) {
                    *o = v;
                }
            }
        }
        at += 3 * w;
    }
}

// -----| the decoder |-----

pub struct Mp3 {
    input: Input,
    tables: Tables,
    /// The first frame's header: the others are like it.
    first: Header,
    channels: usize,
    /// Where the frames with sound start.
    start: u64,
    /// Samples to drop from the start (the encoder's and decoder's delay).
    delay: u64,
    /// The length once they are dropped.
    total: Option<u64>,
    /// Where every INDEX_STEPth frame is, as far as they have been found;
    /// the next to look at, and its number.
    index: Vec<u64>,
    scan_at: u64,
    scanned: u64,
    /// Where the next frame to decode is.
    at: u64,
    /// The sample (delay included) the next `decode` is to start from, and
    /// the one the next frame starts at.
    from: u64,
    pos: u64,
    /// The end of the frames before, which the next may use.
    reservoir: Vec<u8>,
    chan: [Channel; 2],
    /// Both channels' spectrum, then their subbands.
    x: Vec<i64>,
    scratch: Vec<i64>,
}

impl Mp3 {
    pub fn open(mut input: Input, start: u64) -> Result<Mp3> {
        let Some((at, first)) = find(&mut input, start, None)? else {
            // Layers I and II, and free-format, have a sync too.
            let b = input.bytes(start, 4)?;
            if b.len() == 4 && b[0] == 0xFF && b[1] & 0xE0 == 0xE0 {
                return Err(Error::Unsupported("This kind of MPEG audio isn't supported"));
            }
            return Err(Error::Unsupported("It isn't a WAV, MP3, FLAC or Ogg Vorbis file"));
        };
        let mut m = Mp3 {
            input, tables: Tables::new(), first, channels: first.channels(),
            start: at, delay: 0, total: None, index: Vec::new(), scan_at: at, scanned: 0,
            at, from: 0, pos: 0, reservoir: Vec::new(),
            chan: [Channel::new(), Channel::new()], x: vec![0; 2 * LINES], scratch: Vec::new(),
        };
        let frames = m.info_frame()?;
        m.at = m.start;
        m.scan_at = m.start;
        let spf = first.samples() as u64;
        if m.total.is_none() {
            let frames = match frames {
                Some(n) => n,
                // Nothing says: count them.
                None => {
                    m.scan(u64::MAX)?;
                    m.scanned
                }
            };
            m.total = Some(frames.saturating_mul(spf));
        }
        m.from = m.delay;
        Ok(m)
    }

    /// The first frame may hold no sound but a Xing, Info or VBRI header:
    /// step over it, and take the number of frames (and LAME's delays, which
    /// give `total`) from it.
    fn info_frame(&mut self) -> Result<Option<u64>> {
        let h = self.first;
        let len = self.input.len();
        let b = self.input.bytes(self.start, h.size)?;
        let n32 = |at: usize| b.get(at..at + 4).map(|b| u32::from_be_bytes([b[0], b[1], b[2], b[3]]) as u64);
        let at = 4 + h.side_size();
        let (mut frames, mut bytes) = (None, None);
        let magic = b.get(at..at + 4).unwrap_or(&[]);
        if magic == b"Xing" || magic == b"Info" {
            let flags = n32(at + 4).unwrap_or(0);
            let mut p = at + 8;
            if flags & 1 != 0 {
                frames = n32(p);
                p += 4;
            }
            if flags & 2 != 0 {
                bytes = n32(p);
                p += 4;
            }
            p += if flags & 4 != 0 { 100 } else { 0 } + if flags & 8 != 0 { 4 } else { 0 };
            // LAME's (or another encoder's) name, then its delay and padding.
            if let (Some(name), Some(d)) = (b.get(p..p + 4), b.get(p + 21..p + 24)) {
                let delay = (d[0] as u64) << 4 | d[1] as u64 >> 4;
                let padding = (d[1] as u64 & 15) << 8 | d[2] as u64;
                if name.iter().all(|c| c.is_ascii_graphic()) && delay + padding > 0 {
                    self.delay = delay + DECODER_DELAY;
                    self.total = frames.map(|f| f.saturating_mul(h.samples() as u64).saturating_sub(delay + padding));
                }
            }
        } else if b.get(36..40) == Some(b"VBRI") {
            bytes = n32(46);
            frames = n32(50);
        } else {
            return Ok(None);
        }
        // A file cut short (or joined to another) isn't what it says.
        let there = len - self.start;
        if frames == Some(0) || bytes.is_some_and(|n| n > there.saturating_add(4096)) {
            frames = None;
            self.total = None;
        }
        self.start += h.size as u64;
        Ok(frames)
    }

    /// Find frames up to number `to`, noting where they are.
    fn scan(&mut self, to: u64) -> Result<()> {
        while self.scanned < to {
            let Some((at, h)) = find(&mut self.input, self.scan_at, Some(&self.first))? else { break };
            if self.scanned % INDEX_STEP == 0 {
                self.index.push(at);
            }
            self.scanned += 1;
            self.scan_at = at + h.size as u64;
        }
        Ok(())
    }

    /// Decode the frame in `b` into `out`; the granules that are damaged
    /// come out silent.
    fn frame(&mut self, at: u64, h: &Header, out: &mut Vec<i32>) -> Result<()> {
        let b = self.input.bytes(at, h.size)?;
        let nch = h.channels();
        out.resize(h.samples() * self.channels, 0);
        let side_at = 4 + if h.crc { 2 } else { 0 };
        let data_at = side_at + h.side_size();
        // Its side information.
        let mut r = Msb::new(b.get(side_at..data_at).unwrap_or(&[]));
        let begin = r.get(if h.mpeg1 { 9 } else { 8 }) as usize;
        r.skip(match (h.mpeg1, h.mono) { (true, true) => 5, (true, false) => 3, (false, true) => 1, (false, false) => 2 });
        let mut scfsi = [0u32; 2];
        if h.mpeg1 {
            for s in scfsi[..nch].iter_mut() {
                *s = r.get(4);
            }
        }
        let mut granules: [[Option<Granule>; 2]; 2] = [[None; 2]; 2];
        for (n, g) in granules[..h.granules()].iter_mut().enumerate() {
            for c in 0..nch {
                g[c] = Granule::read(&mut r, h, if n == 1 { scfsi[c] } else { 0 });
            }
        }
        // Its data starts up to 511 bytes before.
        let have = self.reservoir.len();
        let whole = begin <= have;
        self.reservoir.extend_from_slice(b.get(data_at..).unwrap_or(&[]));
        let data = self.reservoir.get(have.saturating_sub(begin)..).unwrap_or(&[]);
        let mut r = Msb::new(data);
        let mut is = [0i32; LINES];
        for (n, g) in granules[..h.granules()].iter().enumerate() {
            let mut both = [None; 2];
            for c in 0..nch {
                let x = &mut self.x[c * LINES..(c + 1) * LINES];
                let end = r.pos + g[c].map_or(0, |g| g.bits);
                match g[c] {
                    Some(g) if whole && end <= data.len() * 8 => {
                        let scf = self.chan[c].scale_factors(&mut r, &g, h, c == 1);
                        huffman(&mut r, &g, end, &mut is);
                        dequantize(&self.tables, &g, h, &scf, &is, x);
                        both[c] = Some(g);
                    }
                    _ => x.fill(0),
                }
                r.pos = end;
            }
            if let [Some(a), Some(b)] = both {
                stereo(&self.tables, &[a, b], h, &mut self.chan[1].scf, &mut self.x);
            }
            for c in 0..nch {
                let x = &mut self.x[c * LINES..(c + 1) * LINES];
                let Some(g) = both[c].or(g[c]) else {
                    x.fill(0);
                    self.chan[c].overlap.fill([0; 18]);
                    continue;
                };
                let long = g.long_subbands(h);
                if g.block_type == 2 {
                    reorder(&g.bands[g.long_bands..], &mut x[long * 18..], &mut self.scratch);
                }
                for sb in 1..if g.block_type == 2 { long.max(1) } else { 32 } {
                    for i in 0..8 {
                        let (u, d) = (x[sb * 18 - 1 - i], x[sb * 18 + i]);
                        let (cs, ca) = (self.tables.cs[i], self.tables.ca[i]);
                        x[sb * 18 - 1 - i] = mul(u, cs).wrapping_sub(mul(d, ca));
                        x[sb * 18 + i] = mul(d, cs).wrapping_add(mul(u, ca));
                    }
                }
                self.chan[c].hybrid(&self.tables, &g, h, x);
            }
            let from = n * LINES * self.channels;
            for c in 0..nch.min(self.channels) {
                let x = &self.x[c * LINES..(c + 1) * LINES];
                self.chan[c].synthesis(&self.tables, x, &mut out[from + c..], self.channels);
            }
            // A mono frame in a stereo file: on both sides.
            if nch < self.channels {
                for f in out[from..].chunks_exact_mut(2) {
                    f[1] = f[0];
                }
            }
        }
        let drop = self.reservoir.len().saturating_sub(RESERVOIR);
        self.reservoir.drain(..drop);
        Ok(())
    }
}

/// The next frame at or after `at` (one `like` this, if given), and where:
/// one right at `at` is taken as it is; past that, another must follow it.
fn find(input: &mut Input, mut at: u64, like: Option<&Header>) -> Result<Option<(u64, Header)>> {
    let fits = |b: &[u8]| Header::parse(b).filter(|h| like.is_none_or(|l| l.like(h)));
    let len = input.len();
    if like.is_some() {
        if let Some(h) = fits(input.bytes(at, 4)?) {
            if at + h.size as u64 <= len {
                return Ok(Some((at, h)));
            }
        }
    }
    while at + 4 <= len {
        // A few frames' worth, to look ahead in.
        let b = input.bytes(at, 32 * 1024)?;
        let last = at + b.len() as u64 >= len;
        let search = if last { b.len() } else { b.len() - 4096 };
        for i in 0..search {
            if b[i] != 0xFF {
                continue;
            }
            let Some(h) = fits(&b[i..]) else { continue };
            let next = i + h.size;
            // The next one is there, or the file ends just where this does.
            let good = match b.get(next..next + 4) {
                Some(n) => Header::parse(n).is_some_and(|n| h.like(&n)) || n.starts_with(b"TAG") || n == b"APET",
                None => next <= b.len(),
            };
            if good {
                return Ok(Some((at + i as u64, h)));
            }
        }
        at += search.max(1) as u64;
    }
    Ok(None)
}

impl Decoder for Mp3 {
    fn format(&self) -> Format {
        Format {
            kind: "MP3",
            rate: self.first.rate,
            channels: self.channels,
            bits: 0,
            frames: self.total,
            order: Order::Mask(3),
        }
    }

    fn decode(&mut self, out: &mut Vec<i32>) -> Result<bool> {
        out.clear();
        if self.total.is_some_and(|t| self.pos >= t.saturating_add(self.delay)) {
            return Ok(false);
        }
        let Some((at, h)) = find(&mut self.input, self.at, Some(&self.first))? else { return Ok(false) };
        self.frame(at, &h, out)?;
        self.at = at + h.size as u64;
        // Only what lies between `from` and the end.
        let n = h.samples() as u64;
        let end = self.total.map_or(u64::MAX, |t| t.saturating_add(self.delay));
        let keep = end.saturating_sub(self.pos).min(n) as usize;
        let skip = (self.from.saturating_sub(self.pos).min(n) as usize).min(keep);
        self.pos += n;
        out.truncate(keep * self.channels);
        out.drain(..skip * self.channels);
        Ok(true)
    }

    fn position(&self) -> u64 {
        let end = self.total.unwrap_or(u64::MAX);
        self.pos.max(self.from).saturating_sub(self.delay).min(end)
    }

    fn seek(&mut self, frame: u64) -> Result<()> {
        let to = self.total.map_or(frame, |t| frame.min(t)).saturating_add(self.delay);
        let spf = self.first.samples() as u64;
        self.scan(to / spf + 1)?;
        if self.scanned == 0 {
            return Ok(());
        }
        let target = (to / spf).min(self.scanned - 1);
        // From far enough back that the reservoir (511 bytes) is full, and
        // the overlap and the filter's memory are right.
        let step = (target.saturating_sub(2) / INDEX_STEP) as usize;
        let place = |n: usize| self.index.get(n).copied().unwrap_or(self.start);
        let want = place(step);
        let mut n = step.saturating_sub(1);
        while n > 0 && want.saturating_sub(place(n)) < 2 * RESERVOIR as u64 + 512 {
            n -= 1;
        }
        self.at = place(n);
        self.pos = n as u64 * INDEX_STEP * spf;
        self.from = to;
        self.reservoir.clear();
        for c in self.chan.iter_mut() {
            c.reset();
        }
        Ok(())
    }
}
