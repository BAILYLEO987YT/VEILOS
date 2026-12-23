//! FLAC: every block size, 4 to 32 bits, 1 to 8 channels, checked against
//! its CRCs. A damaged frame is skipped; the position comes from the frames
//! themselves, so what follows is still where it belongs.

use alloc::vec::Vec;

use super::bits::{crc, crc_table, Msb};
use super::tags::{self, Tags};
use super::{default_mask, Decoder, Error, Format, Input, Order, Result};

static CRC8: [u32; 256] = crc_table(8, 0x07);
static CRC16: [u32; 256] = crc_table(16, 0x8005);

/// What STREAMINFO says every frame has.
struct Info {
    rate: u32,
    channels: usize,
    bits: u32,
    /// Samples a frame has, if all but the last have the same.
    fixed_block: Option<u32>,
    max_block: u32,
}

pub struct Flac {
    input: Input,
    info: Info,
    total: Option<u64>,
    /// The first frame.
    first: u64,
    /// (sample, offset from `first`), in order.
    seek_table: Vec<(u64, u64)>,
    /// The next frame's place in the file.
    at: u64,
    pos: u64,
    /// Drop what comes before this (after a seek).
    from: u64,
    /// The channels being decoded, one after the other.
    chans: Vec<i64>,
}

struct Header {
    block: usize,
    channels: usize,
    /// How two channels are coded: 8 left/side, 9 side/right, 10 mid/side.
    assignment: u32,
    bits: u32,
    /// The first sample's number.
    sample: u64,
    /// Its size in bytes.
    len: usize,
}

/// A frame can't be bigger than this and be read (65,535 samples of 8
/// channels at 32 bits, and a bit over).
const FRAME_MAX: usize = 2_200_000;
/// What most frames fit in.
const FRAME_USUAL: usize = 32 * 1024;

/// The longest header.
const HEADER_MAX: usize = 16;
/// Samples are kept to a bit more than a 32-bit file's side channel holds, so
/// that a damaged file's can't grow without end.
const LIMIT: i64 = 1 << 33;

fn damaged() -> Error {
    Error::Damaged("The FLAC file is damaged")
}

impl Flac {
    pub fn open(mut input: Input, start: u64, tags: &mut Tags) -> Result<Flac> {
        let mut at = start + 4;
        let mut info: Option<[u8; 34]> = None;
        let mut seek_table = Vec::new();
        loop {
            let Some(h) = input.array::<4>(at)? else { return Err(damaged()) };
            let size = u32::from_be_bytes([0, h[1], h[2], h[3]]) as usize;
            let body = at + 4;
            match h[0] & 0x7F {
                0 => info = input.array::<34>(body)?,
                3 => {
                    // Up to 4,096 points are kept.
                    let b = input.bytes(body, size.min(4096 * 18))?;
                    for p in b.chunks_exact(18) {
                        let n = |r: &[u8]| r.iter().fold(0u64, |v, &b| v << 8 | b as u64);
                        let (sample, offset) = (n(&p[..8]), n(&p[8..16]));
                        if sample != u64::MAX && seek_table.last().is_none_or(|l: &(u64, u64)| sample > l.0 && offset > l.1) {
                            seek_table.push((sample, offset));
                        }
                    }
                }
                4 => tags::vorbis_comment(input.bytes(body, size.min(tags::TAG_MAX))?, tags),
                6 => tags::flac_picture(input.bytes(body, size.min(tags::TAG_MAX))?, tags),
                127 => return Err(damaged()),
                _ => {}
            }
            at = body + size as u64;
            if h[0] & 0x80 != 0 {
                break;
            }
        }
        let Some(i) = info else { return Err(damaged()) };
        let (min_block, max_block) = (u16::from_be_bytes([i[0], i[1]]) as u32, u16::from_be_bytes([i[2], i[3]]) as u32);
        let rate = (i[10] as u32) << 12 | (i[11] as u32) << 4 | i[12] as u32 >> 4;
        let channels = (i[12] >> 1 & 7) as usize + 1;
        let bits = ((i[12] as u32 & 1) << 4 | i[13] as u32 >> 4) + 1;
        let total = (i[13] as u64 & 15) << 32 | u32::from_be_bytes([i[14], i[15], i[16], i[17]]) as u64;
        if rate == 0 || bits < 4 || max_block < 16 {
            return Err(damaged());
        }
        Ok(Flac {
            input,
            info: Info { rate, channels, bits, fixed_block: (min_block == max_block).then_some(max_block), max_block },
            total: (total != 0).then_some(total),
            first: at, seek_table, at, pos: 0, from: 0, chans: Vec::new(),
        })
    }

    /// The next frame header at or after `at` and before `end`: where it is.
    fn find(&mut self, mut at: u64, end: u64) -> Result<Option<(u64, Header)>> {
        while at < end {
            // Room for a header after the last byte searched.
            let b = self.input.bytes(at, 16 * 1024 + HEADER_MAX)?;
            if b.len() < 6 {
                break;
            }
            let search = if b.len() > HEADER_MAX { b.len() - HEADER_MAX } else { b.len() };
            if let Some((i, h)) = (0..search).find_map(|i| Some((i, header(&self.info, &b[i..])?))) {
                let here = at + i as u64;
                return Ok((here < end).then_some((here, h)));
            }
            at += search as u64;
        }
        Ok(None)
    }
}

/// The header at the start of `b`, if there is one this file could have.
fn header(info: &Info, b: &[u8]) -> Option<Header> {
    // The sync code, a reserved 0, and whether block sizes vary.
    if b.len() < 6 || b[0] != 0xFF || b[1] & 0xFE != 0xF8 {
        return None;
    }
    let variable = b[1] & 1 != 0;
    let (block_code, rate_code) = (b[2] >> 4, b[2] & 15);
    let (assignment, size_code) = ((b[3] >> 4) as u32, b[3] >> 1 & 7);
    if block_code == 0 || rate_code == 15 || assignment > 10 || b[3] & 1 != 0 {
        return None;
    }
    let channels = if assignment < 8 { assignment as usize + 1 } else { 2 };
    let bits = match size_code {
        0 => info.bits,
        1 => 8,
        2 => 12,
        4 => 16,
        5 => 20,
        6 => 24,
        7 => 32,
        _ => return None,
    };
    // The frame's (or the sample's) number, coded like UTF-8.
    let lead = b[4].leading_ones() as usize;
    let more = match lead {
        0 => 0,
        2..=7 => lead - 1,
        _ => return None,
    };
    let mut number = if lead >= 7 { 0 } else { (b[4] & (0x7F >> lead)) as u64 };
    for &c in b.get(5..5 + more)? {
        if c & 0xC0 != 0x80 {
            return None;
        }
        number = number << 6 | (c & 0x3F) as u64;
    }
    let mut len = 5 + more;
    let mut extra = |n: usize| -> Option<usize> {
        let v = b.get(len..len + n)?.iter().fold(0usize, |v, &b| v << 8 | b as usize);
        len += n;
        Some(v)
    };
    let block = match block_code {
        1 => 192,
        2..=5 => 576 << (block_code - 2),
        6 => extra(1)? + 1,
        7 => extra(2)? + 1,
        c => 256 << (c - 8),
    };
    // Its rate: checked, not used (the file's is the one).
    let rate = match rate_code {
        0 => info.rate,
        1 => 88_200,
        2 => 176_400,
        3 => 192_000,
        4 => 8_000,
        5 => 16_000,
        6 => 22_050,
        7 => 24_000,
        8 => 32_000,
        9 => 44_100,
        10 => 48_000,
        11 => 96_000,
        12 => extra(1)? as u32 * 1000,
        13 => extra(2)? as u32,
        _ => extra(2)? as u32 * 10,
    };
    if crc(&CRC8, 0, b.get(..len)?) >> 24 != *b.get(len)? as u32 {
        return None;
    }
    if channels != info.channels || rate != info.rate || bits != info.bits || block > info.max_block as usize {
        return None;
    }
    // Fixed block sizes: frames are numbered, all but the last as long.
    let sample = if variable { number } else { number.checked_mul(info.fixed_block.unwrap_or(block as u32) as u64)? };
    Some(Header { block, channels, assignment, bits, sample, len: len + 1 })
}

/// Decode the frame `h` in `b` (which starts with it) into `chans`: its
/// size, or None if it's damaged or goes past `b`.
fn frame(chans: &mut Vec<i64>, b: &[u8], h: &Header) -> Option<usize> {
    let mut r = Msb::new(b);
    r.skip(h.len * 8);
    let need = h.block * h.channels;
    if chans.len() < need {
        chans.resize(need, 0);
    }
    for (c, out) in chans[..need].chunks_exact_mut(h.block).enumerate() {
        // The side channel has a bit more.
        let side = matches!((h.assignment, c), (8, 1) | (9, 0) | (10, 1));
        subframe(&mut r, out, h.bits + side as u32)?;
    }
    r.align();
    let end = r.pos / 8;
    let stored = b.get(end..end + 2)?;
    if crc(&CRC16, 0, &b[..end]) >> 16 != u16::from_be_bytes([stored[0], stored[1]]) as u32 {
        return None;
    }
    Some(end + 2)
}
/// One channel of a frame, at `bits` a sample.
fn subframe(r: &mut Msb, out: &mut [i64], bits: u32) -> Option<()> {
    if r.get(1) != 0 {
        return None;
    }
    let kind = r.get(6);
    let wasted = if r.get(1) != 0 { r.unary()? + 1 } else { 0 };
    let bits = bits.checked_sub(wasted).filter(|&b| b > 0)?;
    let raw = |r: &mut Msb| -> i64 {
        // Up to 33 bits (a 32-bit file's side channel).
        if bits > 32 {
            let high = r.get_signed(bits - 32) as i64;
            high << 32 | r.get(32) as i64
        } else {
            r.get_signed(bits) as i64
        }
    };
    match kind {
        0 => {
            let v = raw(r);
            out.fill(v);
        }
        1 => {
            for o in out.iter_mut() {
                *o = raw(r);
            }
        }
        8..=12 => {
            let order = kind as usize - 8;
            if order > out.len() {
                return None;
            }
            for o in out[..order].iter_mut() {
                *o = raw(r);
            }
            residual(r, out, order)?;
            const FIXED: [&[i64]; 5] = [&[], &[1], &[2, -1], &[3, -3, 1], &[4, -6, 4, -1]];
            predict(out, FIXED[order], 0);
        }
        32..=63 => {
            let order = kind as usize - 31;
            if order > out.len() {
                return None;
            }
            for o in out[..order].iter_mut() {
                *o = raw(r);
            }
            let precision = r.get(4) + 1;
            let shift = r.get_signed(5);
            if precision == 16 || shift < 0 {
                return None;
            }
            let mut coefs = [0i64; 32];
            for c in coefs[..order].iter_mut() {
                *c = r.get_signed(precision) as i64;
            }
            residual(r, out, order)?;
            predict(out, &coefs[..order], shift as u32);
        }
        _ => return None,
    }
    if r.overrun() {
        return None;
    }
    if wasted > 0 {
        let limit = LIMIT >> wasted;
        for o in out.iter_mut() {
            *o = (*o).clamp(-limit, limit) << wasted;
        }
    }
    Some(())
}

/// Add the prediction from the samples before to each residual in `out`
/// after the first `coefs.len()`.
fn predict(out: &mut [i64], coefs: &[i64], shift: u32) {
    let order = coefs.len();
    for i in order..out.len() {
        let (before, rest) = out.split_at_mut(i);
        let sum = coefs.iter().zip(before.iter().rev()).fold(0i64, |s, (c, v)| s.wrapping_add(c.wrapping_mul(*v)));
        rest[0] = rest[0].wrapping_add(sum >> shift).clamp(-LIMIT, LIMIT);
    }
}

/// The residuals: Rice codes in 2^n partitions, after `order` samples.
fn residual(r: &mut Msb, out: &mut [i64], order: usize) -> Option<()> {
    let method = r.get(2);
    if method > 1 {
        return None;
    }
    let param_bits = 4 + method;
    let escape = (1 << param_bits) - 1;
    let partitions = 1usize << r.get(4);
    let each = out.len() / partitions;
    if each * partitions != out.len() || each < order {
        return None;
    }
    for p in 0..partitions {
        let start = if p == 0 { order } else { p * each };
        let part = &mut out[start..(p + 1) * each];
        let k = r.get(param_bits);
        if k == escape {
            let bits = r.get(5);
            for o in part.iter_mut() {
                *o = r.get_signed(bits) as i64;
            }
        } else {
            for o in part.iter_mut() {
                let q = r.unary()? as u64;
                let v = q << k | r.get(k) as u64;
                *o = (v >> 1) as i64 ^ -((v & 1) as i64);
            }
        }
        if r.overrun() {
            return None;
        }
    }
    Some(())
}

impl Decoder for Flac {
    fn format(&self) -> Format {
        Format {
            kind: "FLAC",
            rate: self.info.rate,
            channels: self.info.channels,
            bits: self.info.bits,
            frames: self.total,
            order: Order::Mask(default_mask(self.info.channels)),
        }
    }

    fn decode(&mut self, out: &mut Vec<i32>) -> Result<bool> {
        out.clear();
        if self.total.is_some_and(|t| self.pos >= t) {
            return Ok(false);
        }
        let end = self.input.len();
        let Some((at, h)) = self.find(self.at, end)? else { return Ok(false) };
        // More of the file each time, until the whole frame is there.
        let mut want = FRAME_USUAL;
        let size = loop {
            let b = self.input.bytes(at, want)?;
            let all = b.len() < want;
            match frame(&mut self.chans, b, &h) {
                Some(n) => break Some(n),
                None if !all && want < FRAME_MAX => want *= 4,
                None => break None,
            }
        };
        let Some(size) = size else {
            // Damaged (or not a frame at all): look for the next.
            self.at = at + 1;
            return Ok(true);
        };
        self.at = at + size as u64;
        // Before where a seek is going, or a number that goes back.
        let skip = self.from.saturating_sub(h.sample).min(h.block as u64) as usize;
        let mut keep = h.block;
        if let Some(t) = self.total {
            keep = keep.min(t.saturating_sub(h.sample).min(h.block as u64) as usize);
        }
        self.pos = h.sample.saturating_add(keep as u64);
        if skip >= keep {
            return Ok(true);
        }
        let c = &self.chans;
        let n = h.block;
        out.reserve((keep - skip) * h.channels);
        let up = 24i32 - h.bits as i32;
        let fit = |v: i64| -> i32 {
            let v = if up >= 0 { v << up } else { v >> -up };
            super::fixed::clip24(v)
        };
        for i in skip..keep {
            match h.assignment {
                8 => {
                    let (l, s) = (c[i], c[n + i]);
                    out.extend_from_slice(&[fit(l), fit(l - s)]);
                }
                9 => {
                    let (s, r) = (c[i], c[n + i]);
                    out.extend_from_slice(&[fit(s + r), fit(r)]);
                }
                10 => {
                    let (m, s) = (c[i], c[n + i]);
                    let m = m << 1 | s & 1;
                    out.extend_from_slice(&[fit((m + s) >> 1), fit((m - s) >> 1)]);
                }
                _ => out.extend((0..h.channels).map(|k| fit(c[k * n + i]))),
            }
        }
        Ok(true)
    }

    fn position(&self) -> u64 {
        // (Still on the way there, after a seek.)
        self.pos.max(self.from)
    }

    fn seek(&mut self, frame: u64) -> Result<()> {
        let frame = self.total.map_or(frame, |t| frame.min(t));
        // Between two points of the seek table, then halving.
        let (mut lo, mut hi) = (self.first, self.input.len());
        for &(sample, offset) in &self.seek_table {
            let at = self.first.saturating_add(offset);
            if at >= hi {
                break;
            }
            if sample <= frame {
                lo = at;
            } else {
                hi = at;
                break;
            }
        }
        while hi.saturating_sub(lo) > 32 * 1024 {
            let mid = lo + (hi - lo) / 2;
            match self.find(mid, hi)? {
                Some((at, h)) if h.sample <= frame => lo = at,
                _ => hi = mid,
            }
        }
        self.at = lo;
        self.from = frame;
        self.pos = frame;
        Ok(())
    }
}
