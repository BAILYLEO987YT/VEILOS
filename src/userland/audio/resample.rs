//! Any sample rate to the mixer's 48 kHz, in stereo: a windowed sinc filter
//! (Kaiser, about 90 dB down), its shape read from a table at 512 places
//! between two samples and taken straight between those.
//!
//! The mixer converts rates itself, but draws straight lines between the
//! samples, which can be heard in music as added high tones: the player
//! gives it 48 kHz, which it passes through as it is.

use alloc::sync::Arc;
use alloc::vec;
use alloc::vec::Vec;

use super::fixed::{clip24, sin_cos, PI};

pub const OUT_RATE: u32 = 48_000;

const PHASES: usize = 512;
/// The filter's length, for a rate that goes up.
const TAPS: usize = 48;
const BETA: f64 = 9.0;

#[derive(Clone)]
pub struct Resampler {
    rate: u32,
    /// Input samples per output sample, 32.32.
    step: u64,
    taps: usize,
    /// PHASES + 1 rows of `taps` factors, in Q30.
    table: Arc<Vec<i32>>,
    /// The input not used up, and where the next output is in it (32.32),
    /// counted to the first of the `taps` it's made from.
    kept: Vec<i32>,
    at: u64,
}

/// The Bessel function I0 of x, given x * x / 4 (up to BETA's, about 20): the
/// first 30 terms of its series, 1 / k!^2 each.
fn bessel(q: f64) -> f64 {
    const TERMS: [f64; 30] = {
        let mut t = [1.0; 30];
        let mut k = 1;
        while k < 30 {
            t[k] = t[k - 1] / (k * k) as f64;
            k += 1;
        }
        t
    };
    TERMS.iter().rev().fold(0.0, |s, t| s * q + t)
}

impl Resampler {
    /// From `rate`. One made before for the same (`like`) shares its table,
    /// which takes a while to make.
    pub fn new(rate: u32, like: Option<&Resampler>) -> Resampler {
        if let Some(l) = like.filter(|l| l.rate == rate) {
            let mut r = l.clone();
            r.reset();
            return r;
        }
        let mut r = Resampler {
            rate, step: ((rate as u64) << 32) / OUT_RATE as u64, taps: 0, table: Arc::new(Vec::new()), kept: Vec::new(), at: 0,
        };
        if rate != OUT_RATE {
            // Going down, the filter is lower and as much longer.
            let ratio = if rate > OUT_RATE { rate as f64 / OUT_RATE as f64 } else { 1.0 };
            r.taps = ((TAPS as f64 * ratio) as usize + 1) & !1;
            r.table = Arc::new(Self::make_table(r.taps, 1.0 / ratio));
        }
        r.reset();
        r
    }

    pub fn rate(&self) -> u32 {
        self.rate
    }

    /// Floating point is done in software here, and there are some 12,000
    /// factors to make: as little of it as will do for each.
    fn make_table(taps: usize, cut: f64) -> Vec<i32> {
        let half = taps as f64 / 2.0;
        let mut table = vec![0; (PHASES + 1) * taps];
        let top = BETA * BETA / 4.0;
        // From one tap to the next, the sine's angle goes on by this.
        let (turn_s, turn_c) = sin_cos(PI * cut);
        let mut row = vec![0f64; taps];
        for p in 0..=PHASES / 2 {
            // How far the first tap is from the output's place.
            let first = 1.0 - half - p as f64 / PHASES as f64;
            let (mut s, mut c) = sin_cos(PI * first * cut);
            let mut sum = 0.0;
            for (k, v) in row.iter_mut().enumerate() {
                let x = first + k as f64;
                let u = x / half;
                let inside = 1.0 - u * u;
                let window = if inside <= 0.0 { 0.0 } else { bessel(top * inside) };
                let a = PI * x * cut;
                *v = if a > -1e-9 && a < 1e-9 { 1.0 } else { s / a } * window;
                sum += *v;
                (s, c) = (s * turn_c + c * turn_s, c * turn_c - s * turn_s);
            }
            // Exactly 1 in all, so that no phase is louder.
            let scale = (1u64 << 30) as f64 / sum;
            for (k, v) in row.iter().enumerate() {
                let f = (v * scale) as i32;
                table[p * taps + k] = f;
                // The other half is this one turned round.
                table[(PHASES - p) * taps + (taps - 1 - k)] = f;
            }
        }
        table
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
