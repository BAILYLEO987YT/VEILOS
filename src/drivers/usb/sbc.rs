// =============================================================================
// VEILOS: SBC, the Bluetooth audio codec every A2DP device takes
// =============================================================================
//
// The encoder of the A2DP specification's SBC (sub-band codec): 8 sub-bands,
// 16 blocks of 8 samples per frame (128 stereo samples), loudness or SNR bit
// allocation, stereo or joint stereo (no sub-bands joined). Integer only (it
// runs on a kernel thread).
//
// Each block: the 80-sample history times the prototype window C (the
// spec's table: a symmetric low-pass h[n], n = 0..80, with the sign of
// every other 16 taps flipped for the cosine modulation), folded into 16
// sums, then the 8 x 16 cosine matrix (k + 1/2)(i - 4) pi / 8: 8 sub-band
// samples. A decoder's synthesis gives the input back 73 samples later (the
// window was checked so: 64 dB without quantisation).
//
// Then per frame: a scale factor per channel and sub-band (the smallest s
// with every sample under 2^(s+1)), bits from the bit pool (the decoder
// works the same bits out from the scale factors, so this must be exactly
// the spec's allocation), samples quantised to 2^bits - 1 levels, and a
// CRC-8 (x^8 + x^4 + x^3 + x^2 + 1, from 0x0F) over the header and scale
// factors.

use alloc::vec::Vec;

/// The window C[i] in Q30.
const WINDOW: [i32; 80] = [
    0, 168122, 368569, 595519, 884677, 1223985, 1585274, 1915252,
    2160181, 2258852, 2141627, 1735771, 968681, -191991, -1771385, -3755063,
    6076836, 8621515, 11229669, 13687238, 15733030, 17077392, 17417002, 16448018,
    13891192, 9510749, 3139712, -5278279, -15720018, -28035265, -41956610, -57109432,
    73013309, 89104205, 104770779, 119396536, 132354301, 143091576, 151132925, 156111160,
    157791803, 156111160, 151132925, 143091576, 132354301, 119396536, 104770779, 89104205,
    -73013309, -57109432, -41956610, -28035265, -15720018, -5278279, 3139712, 9510749,
    13891192, 16448018, 17417002, 17077392, 15733030, 13687238, 11229669, 8621515,
    -6076836, -3755063, -1771385, -191991, 968681, 1735771, 2141627, 2258852,
    2160181, 1915252, 1585274, 1223985, 884677, 595519, 368569, 168122,
];

/// cos((k + 1/2)(i - 4) pi / 8) in Q15, k = sub-band, i = 0..16.
const MATRIX: [[i32; 16]; 8] = [
    [23170, 27246, 30274, 32138, 32767, 32138, 30274, 27246, 23170, 18205, 12540, 6393, 0, -6393, -12540, -18205],
    [-23170, -6393, 12540, 27246, 32767, 27246, 12540, -6393, -23170, -32138, -30274, -18205, 0, 18205, 30274, 32138],
    [-23170, -32138, -12540, 18205, 32767, 18205, -12540, -32138, -23170, 6393, 30274, 27246, 0, -27246, -30274, -6393],
    [23170, -18205, -30274, 6393, 32767, 6393, -30274, -18205, 23170, 27246, -12540, -32138, 0, 32138, 12540, -27246],
    [23170, 18205, -30274, -6393, 32767, -6393, -30274, 18205, 23170, -27246, -12540, 32138, 0, -32138, 12540, 27246],
    [-23170, 32138, -12540, -18205, 32767, -18205, -12540, 32138, -23170, -6393, 30274, -27246, 0, 27246, -30274, 6393],
    [-23170, 6393, 12540, -27246, 32767, -27246, 12540, 6393, -23170, 32138, -30274, 18205, 0, -18205, 30274, -32138],
    [23170, -27246, 30274, -32138, 32767, -32138, 30274, -27246, 23170, -18205, 12540, -6393, 0, 6393, -12540, 18205],
];

/// Loudness allocation's offsets per sub-band, by sampling rate index
/// (16, 32, 44.1, 48 kHz).
const OFFSET8: [[i32; 8]; 4] = [[-2, 0, 0, 0, 0, 0, 0, 1], [-3, 0, 0, 0, 0, 0, 1, 2], [-4, 0, 0, 0, 0, 0, 1, 2], [-4, 0, 0, 0, 0, 0, 1, 2]];

/// Fraction bits of a sub-band sample (in units of a PCM sample).
const SB_FRAC: u32 = 12;
const BLOCKS: usize = 16;
const SUBBANDS: usize = 8;

pub struct Encoder {
    /// Sampling rate index: 0 16 kHz, 1 32, 2 44.1, 3 48.
    pub rate: u8,
    /// Joint stereo (with nothing joined) rather than stereo.
    pub joint: bool,
    /// SNR allocation rather than loudness.
    pub snr: bool,
    pub bitpool: u8,
    /// Each channel's last 80 samples, newest first.
    history: [[i32; 80]; 2],
}

impl Encoder {
    /// Samples (per channel) per frame.
    pub const SAMPLES: usize = BLOCKS * SUBBANDS;

    pub fn new(rate: u8, joint: bool, snr: bool, bitpool: u8) -> Self {
        Encoder { rate, joint, snr, bitpool, history: [[0; 80]; 2] }
    }

    /// Bytes per frame.
    pub fn frame_len(&self) -> usize {
        let join = if self.joint { SUBBANDS } else { 0 };
        4 + (4 * SUBBANDS * 2) / 8 + (join + BLOCKS * self.bitpool as usize + 7) / 8
    }

    /// One frame from 128 stereo samples (interleaved), added to `out`.
    pub fn encode(&mut self, pcm: &[i16], out: &mut Vec<u8>) {
        // Analysis: sb[block][channel][sub-band].
        let mut sb = [[[0i32; SUBBANDS]; 2]; BLOCKS];
        for (b, blk) in sb.iter_mut().enumerate() {
            for ch in 0..2 {
                let x = &mut self.history[ch];
                x.copy_within(0..72, 8);
                for i in 0..8 {
                    x[7 - i] = pcm.get((b * 8 + i) * 2 + ch).copied().unwrap_or(0) as i32;
                }
                let mut y = [0i64; 16];
                for (i, yi) in y.iter_mut().enumerate() {
                    let mut acc = 0i64;
                    for j in 0..5 {
                        acc += WINDOW[i + 16 * j] as i64 * x[i + 16 * j] as i64;
                    }
                    *yi = acc >> 15; // Q15
                }
                for (k, s) in blk[ch].iter_mut().enumerate() {
                    let mut acc = 0i64;
                    for i in 0..16 {
                        acc += MATRIX[k][i] as i64 * y[i];
                    }
                    *s = (acc >> (30 - SB_FRAC)) as i32;
                }
            }
        }
        // Scale factors.
        let mut sf = [[0u32; SUBBANDS]; 2];
        for ch in 0..2 {
            for k in 0..SUBBANDS {
                let m = sb.iter().map(|b| b[ch][k].unsigned_abs()).max().unwrap_or(0);
                let mut s = 0;
                while s < 15 && m >= 1 << (s + 1 + SB_FRAC) {
                    s += 1;
                }
                sf[ch][k] = s;
            }
        }
        let bits = self.allocate(&sf);

        // Header: sync, rate | 16 blocks | mode | allocation | 8 sub-bands,
        // bit pool, CRC; [join bits]; scale factors; samples.
        let mut w = BitWriter { out: Vec::with_capacity(self.frame_len()), acc: 0, n: 0 };
        let mode = if self.joint { 3 } else { 2 };
        w.put(0x9C, 8);
        w.put((self.rate << 6 | 3 << 4 | mode << 2 | (self.snr as u8) << 1 | 1) as u32, 8);
        w.put(self.bitpool as u32, 8);
        w.put(0, 8); // the CRC, filled in below
        if self.joint {
            w.put(0, SUBBANDS as u32);
        }
        for ch in 0..2 {
            for k in 0..SUBBANDS {
                w.put(sf[ch][k], 4);
            }
        }
        let crc_bits = if self.joint { SUBBANDS } else { 0 } + 4 * SUBBANDS * 2;
        for blk in sb.iter() {
            for ch in 0..2 {
                for k in 0..SUBBANDS {
                    let nb = bits[ch][k];
                    if nb == 0 {
                        continue;
                    }
                    let levels = (1i64 << nb) - 1;
                    let s = sf[ch][k];
                    let v = blk[ch][k] as i64 + (1i64 << (s + 1 + SB_FRAC));
                    let q = ((v * levels) >> (s + 2 + SB_FRAC)).clamp(0, levels - 1);
                    w.put(q as u32, nb);
                }
            }
        }
        w.finish();
        let mut frame = w.out;
        frame[3] = crc8(&frame[1..3], &frame[4..], crc_bits);
        out.extend_from_slice(&frame);
    }

    /// The spec's bit allocation for two channels sharing the bit pool
    /// (stereo, joint stereo).
    fn allocate(&self, sf: &[[u32; SUBBANDS]; 2]) -> [[u32; SUBBANDS]; 2] {
        let mut need = [[0i32; SUBBANDS]; 2];
        for ch in 0..2 {
            for k in 0..SUBBANDS {
                let s = sf[ch][k] as i32;
                need[ch][k] = if self.snr {
                    s
                } else if s == 0 {
                    -5
                } else {
                    let loud = s - OFFSET8[self.rate as usize & 3][k];
                    if loud > 0 { loud / 2 } else { loud }
                };
            }
        }
        let pool = self.bitpool as i32;
        let max_need = need.iter().flatten().copied().max().unwrap_or(0);
        let (mut count, mut slice_count, mut slice) = (0i32, 0i32, max_need + 1);
        loop {
            slice -= 1;
            count += slice_count;
            slice_count = 0;
            for &n in need.iter().flatten() {
                if n > slice + 1 && n < slice + 16 {
                    slice_count += 1;
                } else if n == slice + 1 {
                    slice_count += 2;
                }
            }
            if count + slice_count >= pool {
                break;
            }
        }
        if count + slice_count == pool {
            count += slice_count;
            slice -= 1;
        }
        let mut bits = [[0i32; SUBBANDS]; 2];
        for ch in 0..2 {
            for k in 0..SUBBANDS {
                bits[ch][k] = if need[ch][k] < slice + 2 { 0 } else { (need[ch][k] - slice).min(16) };
            }
        }
        let (mut ch, mut k) = (0, 0);
        while count < pool && k < SUBBANDS {
            if bits[ch][k] >= 2 && bits[ch][k] < 16 {
                bits[ch][k] += 1;
                count += 1;
            } else if need[ch][k] == slice + 1 && pool > count + 1 {
                bits[ch][k] = 2;
                count += 2;
            }
            if ch == 1 {
                ch = 0;
                k += 1;
            } else {
                ch = 1;
            }
        }
        let (mut ch, mut k) = (0, 0);
        while count < pool && k < SUBBANDS {
            if bits[ch][k] < 16 {
                bits[ch][k] += 1;
                count += 1;
            }
            if ch == 1 {
                ch = 0;
                k += 1;
            } else {
                ch = 1;
            }
        }
        let mut out = [[0u32; SUBBANDS]; 2];
        for ch in 0..2 {
            for k in 0..SUBBANDS {
                out[ch][k] = bits[ch][k] as u32;
            }
        }
        out
    }
}

struct BitWriter {
    out: Vec<u8>,
    acc: u64,
    n: u32,
}

impl BitWriter {
    fn put(&mut self, v: u32, bits: u32) {
        self.acc = self.acc << bits | (v as u64 & ((1u64 << bits) - 1));
        self.n += bits;
        while self.n >= 8 {
            self.n -= 8;
            self.out.push((self.acc >> self.n) as u8);
        }
    }
    fn finish(&mut self) {
        if self.n > 0 {
            self.out.push((self.acc << (8 - self.n)) as u8);
            self.n = 0;
        }
    }
}

/// CRC-8 over whole `bytes` then the first `bits` bits of `more`.
fn crc8(bytes: &[u8], more: &[u8], bits: usize) -> u8 {
    let mut crc = 0x0Fu8;
    let mut bit = |b: u8| {
        let fb = (crc >> 7 ^ b) & 1;
        crc <<= 1;
        if fb != 0 {
            crc ^= 0x1D;
        }
    };
    for &x in bytes {
        for i in (0..8).rev() {
            bit(x >> i & 1);
        }
    }
    for i in 0..bits {
        bit(more[i / 8] >> (7 - i % 8) & 1);
    }
    crc
}
