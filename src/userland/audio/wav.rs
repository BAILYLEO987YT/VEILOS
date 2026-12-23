//! WAV: PCM (8, 16, 24 and 32 bits), floating point (32 and 64), A-law and
//! mu-law.

use alloc::string::String;
use alloc::vec::Vec;

use super::{default_mask, Decoder, Error, Format, Input, Order, Result, MAX_CHANNELS, MAX_RATE};
use super::tags::{self, Tags};

#[derive(Clone, Copy, PartialEq, Eq)]
enum Coding {
    Pcm,
    Float,
    ALaw,
    MuLaw,
}

pub struct Wav {
    input: Input,
    coding: Coding,
    rate: u32,
    channels: usize,
    /// Bytes a sample.
    width: usize,
    /// Where the samples are.
    start: u64,
    /// Which speakers the channels are for.
    mask: u32,
    frames: u64,
    pos: u64,
}

/// Frames decoded at a time.
const BLOCK: u64 = 2048;

fn u16_at(b: &[u8], at: usize) -> u32 {
    b.get(at..at + 2).map_or(0, |b| u16::from_le_bytes([b[0], b[1]]) as u32)
}
fn u32_at(b: &[u8], at: usize) -> u32 {
    b.get(at..at + 4).map_or(0, |b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
}

impl Wav {
    pub fn open(mut input: Input, start: u64, tags: &mut Tags) -> Result<Wav> {
        let mut at = start + 12;
        let mut fmt: Option<(Coding, u32, usize, usize, u32)> = None;
        let mut data: Option<(u64, u64)> = None;
        // The chunks; a file with more than this isn't sound.
        for _ in 0..1000 {
            let Some(head) = input.array::<8>(at)? else { break };
            let size = u32_at(&head, 4) as u64;
            let body = at + 8;
            match &head[..4] {
                b"fmt " => {
                    let b = input.bytes(body, size.min(40) as usize)?;
                    if b.len() < 16 {
                        return Err(Error::Damaged("The WAV file's header is damaged"));
                    }
                    let mut tag = u16_at(b, 0);
                    let mut mask = 0;
                    // WAVE_FORMAT_EXTENSIBLE: the coding starts its GUID.
                    if tag == 0xFFFE && b.len() >= 26 {
                        tag = u16_at(b, 24);
                        mask = u32_at(b, 20);
                    }
                    let (channels, rate, bits) = (u16_at(b, 2) as usize, u32_at(b, 4), u16_at(b, 14));
                    let coding = match (tag, bits) {
                        (1, 8 | 16 | 24 | 32) => Coding::Pcm,
                        (3, 32 | 64) => Coding::Float,
                        (6, 8) => Coding::ALaw,
                        (7, 8) => Coding::MuLaw,
                        (2 | 0x11, _) => return Err(Error::Unsupported("ADPCM WAV files aren't supported")),
                        _ => return Err(Error::Unsupported("This kind of WAV file isn't supported")),
                    };
                    if channels == 0 || channels > MAX_CHANNELS || rate == 0 || rate > MAX_RATE {
                        return Err(Error::Unsupported("Its sample rate or channels aren't supported"));
                    }
                    if mask.count_ones() != channels as u32 {
                        mask = default_mask(channels);
                    }
                    fmt = Some((coding, rate, channels, bits as usize / 8, mask));
                }
                b"data" if data.is_none() => {
                    // A recording cut off, or streamed, says 0 or too much:
                    // what is there counts.
                    let there = input.len().saturating_sub(body);
                    let size = if size == 0 || size >= 0xFFFF_FF00 { there } else { size.min(there) };
                    data = Some((body, size));
                }
                b"LIST" => {
                    let b = input.bytes(body, size.min(64 * 1024) as usize)?;
                    if b.starts_with(b"INFO") {
                        info(&b[4..], tags);
                    }
                }
                b"id3 " | b"ID3 " => tags::read_id3v2_at(&mut input, body, tags)?,
                _ => {}
            }
            // Chunks are padded to an even size.
            at = body + size + (size & 1);
        }
        let (Some((coding, rate, channels, width, mask)), Some((start, size))) = (fmt, data) else {
            return Err(Error::Damaged("The WAV file has no sound in it"));
        };
        let frames = size / (channels * width) as u64;
        Ok(Wav { input, coding, rate, channels, width, start, mask, frames, pos: 0 })
    }
}

/// The LIST chunk's INFO: "IART", its size, the text.
fn info(mut b: &[u8], tags: &mut Tags) {
    while b.len() >= 8 {
        let size = (u32_at(b, 4) as usize).min(b.len() - 8);
        let text: String = tags::latin1_or_utf8(&b[8..8 + size]);
        match &b[..4] {
            b"INAM" => tags::set(&mut tags.title, text),
            b"IART" => tags::set(&mut tags.artist, text),
            b"IPRD" => tags::set(&mut tags.album, text),
            _ => {}
        }
        b = b.get(8 + size + (size & 1)..).unwrap_or(&[]);
    }
}

/// An IEEE number (`mant` bits of mantissa, `bias`) as a 24-bit sample,
/// clipped, with no floating point.
fn float_sample(negative: bool, exp: i32, mant: u64, mant_bits: i32, bias: i32) -> i32 {
    if exp == 0 {
        return 0; // zero, or far below one step
    }
    if exp == 2 * bias + 1 {
        return if mant != 0 { 0 } else if negative { -(1 << 23) } else { (1 << 23) - 1 };
    }
    let m = (mant | 1 << mant_bits) as i64;
    // Its value is m * 2^(exp - bias - mant_bits); a sample is that * 2^23.
    let shift = mant_bits - 23 - (exp - bias);
    let v = if shift <= 0 {
        if shift < -8 { 1 << 40 } else { m << -shift }
    } else if shift > 60 {
        0
    } else {
        (m + (1 << (shift - 1))) >> shift
    };
    super::fixed::clip24(if negative { -v } else { v })
}

fn a_law(b: u8) -> i32 {
    let b = b ^ 0x55;
    let (e, m) = ((b >> 4 & 7) as u32, (b & 15) as i32);
    let v = if e == 0 { (m << 4) + 8 } else { ((m << 4) + 0x108) << (e - 1) };
    if b & 0x80 != 0 { v << 8 } else { -v << 8 }
}

fn mu_law(b: u8) -> i32 {
    let b = !b;
    let (e, m) = ((b >> 4 & 7) as u32, (b & 15) as i32);
    let v = (((m << 3) + 0x84) << e) - 0x84;
    if b & 0x80 != 0 { -v << 8 } else { v << 8 }
}

impl Decoder for Wav {
    fn format(&self) -> Format {
        Format {
            kind: "WAV",
            rate: self.rate,
            channels: self.channels,
            bits: self.width as u32 * 8,
            frames: Some(self.frames),
            order: Order::Mask(self.mask),
        }
    }

    fn decode(&mut self, out: &mut Vec<i32>) -> Result<bool> {
        out.clear();
        let n = (self.frames.saturating_sub(self.pos)).min(BLOCK);
        if n == 0 {
            return Ok(false);
        }
        let frame = self.channels * self.width;
        let b = self.input.bytes(self.start + self.pos * frame as u64, n as usize * frame)?;
        let got = b.len() / frame;
        if got == 0 {
            return Ok(false);
        }
        let b = &b[..got * frame];
        match (self.coding, self.width) {
            (Coding::Pcm, 1) => out.extend(b.iter().map(|&s| (s as i32 - 128) << 16)),
            (Coding::Pcm, 2) => out.extend(b.chunks_exact(2).map(|s| (i16::from_le_bytes([s[0], s[1]]) as i32) << 8)),
            (Coding::Pcm, 3) => out.extend(b.chunks_exact(3).map(|s| i32::from_le_bytes([0, s[0], s[1], s[2]]) >> 8)),
            (Coding::Pcm, _) => out.extend(b.chunks_exact(4).map(|s| i32::from_le_bytes([s[0], s[1], s[2], s[3]]) >> 8)),
            (Coding::Float, 4) => out.extend(b.chunks_exact(4).map(|s| {
                let v = u32::from_le_bytes([s[0], s[1], s[2], s[3]]);
                float_sample(v >> 31 != 0, (v >> 23 & 0xFF) as i32, (v & 0x7F_FFFF) as u64, 23, 127)
            })),
            (Coding::Float, _) => out.extend(b.chunks_exact(8).map(|s| {
                let v = u64::from_le_bytes([s[0], s[1], s[2], s[3], s[4], s[5], s[6], s[7]]);
                float_sample(v >> 63 != 0, (v >> 52 & 0x7FF) as i32, v & ((1 << 52) - 1), 52, 1023)
            })),
            (Coding::ALaw, _) => out.extend(b.iter().map(|&s| a_law(s))),
            (Coding::MuLaw, _) => out.extend(b.iter().map(|&s| mu_law(s))),
        }
        self.pos += got as u64;
        Ok(true)
    }

    fn position(&self) -> u64 {
        self.pos
    }

    fn seek(&mut self, frame: u64) -> Result<()> {
        self.pos = frame.min(self.frames);
        Ok(())
    }
}
