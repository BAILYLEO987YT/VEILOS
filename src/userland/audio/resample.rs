//! Any sample rate to the mixer's 48 kHz, in stereo: a windowed sinc filter
//! (Kaiser, about 90 dB down), its shape read from a table at 512 places
//! between two samples and taken straight between those.
//!
//! The mixer converts rates itself, but draws straight lines between the
//! samples, which can be heard in music as added high tones: the player
//! gives it 48 kHz, which it passes through as it is.

use alloc::vec;
use alloc::vec::Vec;

use super::fixed::{clip24, sin, PI};

pub const OUT_RATE: u32 = 48_000;

const PHASES: usize = 512;
/// The filter's length, for a rate that goes up.
const TAPS: usize = 48;
const BETA: f64 = 9.0;

pub struct Resampler {
    rate: u32,
    /// Input samples per output sample, 32.32.
    step: u64,
    taps: usize,
    /// PHASES + 1 rows of `taps` factors, in Q30.
    table: Vec<i32>,
    /// The input not used up, and where the next output is in it (32.32),
    /// counted to the first of the `taps` it's made from.
    kept: Vec<i32>,
    at: u64,
}

/// The Bessel function I0.
fn bessel(x: f64) -> f64 {
    let q = x * x / 4.0;
    let (mut sum, mut term, mut k) = (1.0, 1.0, 1.0);
    while term > sum * 1e-10 {
        term *= q / (k * k);
        sum += term;
        k += 1.0;
    }
    sum
}

impl Resampler {
    pub fn new(rate: u32) -> Resampler {
        let mut r = Resampler {
            rate, step: ((rate as u64) << 32) / OUT_RATE as u64, taps: 0, table: Vec::new(), kept: Vec::new(), at: 0,
        };
        if rate != OUT_RATE {
            // Going down, the filter is lower and as much longer.
            let ratio = if rate > OUT_RATE { rate as f64 / OUT_RATE as f64 } else { 1.0 };
            r.taps = ((TAPS as f64 * ratio) as usize + 1) & !1;
            r.make_table(1.0 / ratio);
        }
        r.reset();
        r
    }

    pub fn rate(&self) -> u32 {
        self.rate
    }

    fn make_table(&mut self, cut: f64) {
        let (taps, half) = (self.taps, self.taps as f64 / 2.0);
        self.table = vec![0; (PHASES + 1) * taps];
        let top = bessel(BETA);
        let mut row = vec![0f64; taps];
        for p in 0..=PHASES / 2 {
            for (k, v) in row.iter_mut().enumerate() {
                // How far tap k is from the output's place.
                let x = k as f64 - half + 1.0 - p as f64 / PHASES as f64;
                let u = x / half;
                let w2 = 1.0 - u * u;
                let window = if w2 <= 0.0 { 0.0 } else { bessel(BETA * root(w2)) / top };
                let a = PI * x * cut;
                *v = if a > -1e-9 && a < 1e-9 { 1.0 } else { sin(a) / a } * window;
            }
            // Exactly 1 in all, so that no phase is louder.
            let sum: f64 = row.iter().sum();
            for (k, v) in row.iter().enumerate() {
                let f = (v / sum * (1u64 << 30) as f64) as i32;
                self.table[p * taps + k] = f;
                // The other half is this one turned round.
                self.table[(PHASES - p) * taps + (taps - 1 - k)] = f;
            }
        }
    }

    /// Start afresh (after a seek).
    pub fn reset(&mut self) {
        self.at = 0;
        self.kept.clear();
        // Silence before the first sample, which is then the first out.
        if self.taps > 0 {
            self.kept.resize((self.taps / 2 - 1) * 2, 0);
        }
    }

    /// Convert `input` (interleaved stereo), adding to `out`.
    pub fn process(&mut self, input: &[i32], out: &mut Vec<i32>) {
        if self.taps == 0 {
            out.extend_from_slice(input);
            return;
        }
        self.kept.extend_from_slice(input);
        let taps = self.taps;
        loop {
            let first = (self.at >> 32) as usize;
            let Some(from) = self.kept.get(first * 2..(first + taps) * 2) else { break };
            let frac = self.at as u32;
            let phase = (frac >> 23) as usize;
            let between = (frac >> 7 & 0xFFFF) as i64;
            let (a, b) = self.table[phase * taps..(phase + 2) * taps].split_at(taps);
            let (mut l, mut r) = (0i64, 0i64);
            for ((s, &a), &b) in from.chunks_exact(2).zip(a).zip(b) {
                let f = a as i64 + ((b as i64 - a as i64) * between >> 16);
                l += s[0] as i64 * f;
                r += s[1] as i64 * f;
            }
            out.push(clip24((l + (1 << 29)) >> 30));
            out.push(clip24((r + (1 << 29)) >> 30));
            self.at += self.step;
        }
        let used = ((self.at >> 32) as usize).min(self.kept.len() / 2);
        self.kept.drain(..used * 2);
        self.at -= (used as u64) << 32;
    }

    /// The end: what the filter still holds.
    pub fn finish(&mut self, out: &mut Vec<i32>) {
        if self.taps > 0 {
            let silence = vec![0; self.taps / 2 * 2];
            self.process(&silence, out);
        }
    }
}

/// The square root of 0 < v <= 1.
fn root(v: f64) -> f64 {
    let mut r = 1.0;
    for _ in 0..24 {
        r = (r + v / r) / 2.0;
    }
    r
}
