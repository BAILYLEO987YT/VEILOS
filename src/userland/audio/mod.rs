//! Audio files decoded: WAV, MP3 (MPEG Layer III), FLAC and Ogg Vorbis, for
//! the Music app (userland::music_player).
//!
//! Three rules hold for everything in this folder:
//!
//! - Integer arithmetic. The kernel is built without SSE, so floating point
//!   is done in software; only the tables made when a file is opened use it
//!   (fixed.rs).
//! - No file can panic the kernel. The images are built with overflow checks
//!   on (the dev profile), so arithmetic on what a file says is wrapping,
//!   saturating or checked, slices are taken with `get`, and what a file can
//!   make a decoder allocate is capped.
//! - Nothing here uses the rest of the kernel. tools/audiotest builds these
//!   same files on the host, compares them with ffmpeg, and feeds them
//!   damaged files.
//!
//! Samples are i32 at 24 bits: full scale is 1 << 23, whatever the file has.

pub mod bits;
pub mod fixed;
pub mod flac;
pub mod mp3;
mod mp3_tables;
pub mod ogg;
pub mod resample;
pub mod tags;
pub mod vorbis;
pub mod wav;

use alloc::boxed::Box;
use alloc::vec;
use alloc::vec::Vec;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Error {
    /// The file couldn't be read.
    Read,
    /// It isn't what it seems, or is damaged past playing: why.
    Damaged(&'static str),
    /// A kind of file that isn't decoded: which.
    Unsupported(&'static str),
}

impl Error {
    pub fn text(self) -> &'static str {
        match self {
            Error::Read => "The file can't be read",
            Error::Damaged(why) | Error::Unsupported(why) => why,
        }
    }
}

pub type Result<T> = core::result::Result<T, Error>;

/// Where a file's bytes come from.
pub trait Source {
    fn len(&self) -> u64;
    /// Read at `pos`; 0 at the end of the file.
    fn read_at(&mut self, pos: u64, buf: &mut [u8]) -> Result<usize>;
}

/// The least read from the source at a time.
const READ: usize = 64 * 1024;

/// A file, read through a window that slides along it.
pub struct Input {
    src: Box<dyn Source>,
    len: u64,
    buf: Vec<u8>,
    /// Where `buf` starts in the file.
    at: u64,
}

impl Input {
    pub fn new(src: Box<dyn Source>) -> Input {
        let len = src.len();
        Input { src, len, buf: Vec::new(), at: 0 }
    }

    pub fn len(&self) -> u64 {
        self.len
    }

    /// The `want` bytes at `pos`, or as many as the file has from there.
    pub fn bytes(&mut self, pos: u64, want: usize) -> Result<&[u8]> {
        let want = (want as u64).min(self.len.saturating_sub(pos)) as usize;
        let have_end = self.at + self.buf.len() as u64;
        if pos < self.at || pos + want as u64 > have_end {
            // Keep what the window already has from `pos` on.
            if pos >= self.at && pos < have_end {
                self.buf.drain(..(pos - self.at) as usize);
            } else if self.buf.capacity() > 1 << 20 && want < 1 << 20 {
                // A large picture's space, given back.
                self.buf = Vec::new();
            } else {
                self.buf.clear();
            }
            self.at = pos;
            let mut filled = self.buf.len();
            let target = (want.max(READ) as u64).min(self.len - pos.min(self.len)) as usize;
            self.buf.resize(target.max(filled), 0);
            while filled < target {
                let n = match self.src.read_at(pos + filled as u64, &mut self.buf[filled..target]) {
                    Ok(n) => n.min(target - filled),
                    Err(e) => {
                        self.buf.truncate(filled);
                        return Err(e);
                    }
                };
                if n == 0 {
                    // Shorter than it said (cut since it was opened).
                    self.len = pos + filled as u64;
                    break;
                }
                filled += n;
            }
            self.buf.truncate(filled);
        }
        let start = ((pos - self.at) as usize).min(self.buf.len());
        let end = start.saturating_add(want).min(self.buf.len());
        Ok(&self.buf[start..end])
    }

    /// The `N` bytes at `pos`, if the file has them.
    pub fn array<const N: usize>(&mut self, pos: u64) -> Result<Option<[u8; N]>> {
        Ok(self.bytes(pos, N)?.try_into().ok())
    }
}

/// What a file holds.
#[derive(Clone, Copy, Debug)]
pub struct Format {
    pub kind: &'static str,
    pub rate: u32,
    pub channels: usize,
    /// Bits a sample; 0 where that means nothing (MP3, Vorbis).
    pub bits: u32,
    /// Its length in frames (a sample for each channel), if known.
    pub frames: Option<u64>,
    pub order: Order,
}

/// Which channel is which, past stereo.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Order {
    /// WAV's speaker bits, a channel for each one set, lowest first: front
    /// left, right, centre, LFE, back left, right, left and right of centre,
    /// back centre, side left, right.
    Mask(u32),
    /// Vorbis's own: front left, centre, front right, sides, backs, LFE.
    Vorbis,
}

/// The speakers `channels` channels are for if nothing says (FLAC's, which
/// are also Windows' own).
pub fn default_mask(channels: usize) -> u32 {
    [0, 0x4, 0x3, 0x7, 0x33, 0x37, 0x3F, 0x70F, 0x63F][channels.min(8)]
}

pub trait Decoder {
    fn format(&self) -> Format;
    /// The next samples, interleaved, put in `out` (cleared first). False at
    /// the end. True with nothing in `out` means "ask again".
    fn decode(&mut self, out: &mut Vec<i32>) -> Result<bool>;
    /// The frame after the last one `decode` gave.
    fn position(&self) -> u64;
    /// Go to `frame`: the next `decode` starts there.
    fn seek(&mut self, frame: u64) -> Result<()>;
}

/// The highest rate taken (what `Resampler` converts).
pub const MAX_RATE: u32 = 384_000;
pub const MAX_CHANNELS: usize = 8;

/// Open a file by what is in it, whatever its name says.
pub fn open(src: Box<dyn Source>) -> Result<(Box<dyn Decoder>, tags::Tags)> {
    let mut input = Input::new(src);
    if input.len() == 0 {
        return Err(Error::Damaged("The file is empty"));
    }
    // An ID3 tag may be in front of anything.
    let start = tags::skip_id3v2(&mut input, 0)?;
    let magic: [u8; 12] = {
        let b = input.bytes(start, 12)?;
        let mut m = [0; 12];
        m[..b.len()].copy_from_slice(b);
        m
    };
    let mut tags = tags::Tags::default();
    let dec: Box<dyn Decoder> = if &magic[..4] == b"RIFF" && &magic[8..] == b"WAVE" {
        Box::new(wav::Wav::open(input, start, &mut tags)?)
    } else if &magic[..4] == b"fLaC" {
        Box::new(flac::Flac::open(input, start, &mut tags)?)
    } else if &magic[..4] == b"OggS" {
        Box::new(vorbis::Vorbis::open(input, start, &mut tags)?)
    } else if &magic[4..8] == b"ftyp" {
        return Err(Error::Unsupported("MP4 and M4A (AAC) files aren't supported"));
    } else {
        tags::read_id3(&mut input, &mut tags)?;
        Box::new(mp3::Mp3::open(input, start)?)
    };
    let f = dec.format();
    if f.rate == 0 || f.rate > MAX_RATE || f.channels == 0 || f.channels > MAX_CHANNELS {
        return Err(Error::Unsupported("Its sample rate or channels aren't supported"));
    }
    Ok((dec, tags))
}

/// Interleaved `channels` to stereo, added to the end of `out`: mono on both
/// sides; past stereo, the centre and the surrounds in at -3 dB and the
/// whole scaled so that it can't clip (the LFE is left out, as usual).
pub fn to_stereo(samples: &[i32], channels: usize, order: Order, out: &mut Vec<i32>) {
    match channels {
        0 => {}
        1 => out.extend(samples.iter().flat_map(|&s| [s, s])),
        2 => out.extend_from_slice(samples),
        _ => {
            const ONE: i64 = 1 << 16;
            const M3: i64 = 46341; // 1/sqrt 2
            const L: (i64, i64) = (ONE, 0);
            const R: (i64, i64) = (0, ONE);
            const C: (i64, i64) = (M3, M3);
            const SL: (i64, i64) = (M3, 0);
            const SR: (i64, i64) = (0, M3);
            // Back centre: to both, a further 3 dB down.
            const BC: (i64, i64) = (ONE / 2, ONE / 2);
            const LFE: (i64, i64) = (0, 0);
            const BITS: [(i64, i64); 11] = [L, R, C, LFE, SL, SR, L, R, BC, SL, SR];
            let gains: Vec<(i64, i64)> = match (order, channels) {
                (Order::Mask(m), _) => BITS.iter().enumerate().filter(|(i, _)| m >> i & 1 != 0).map(|(_, &g)| g).collect(),
                (Order::Vorbis, 3) => vec![L, C, R],
                (Order::Vorbis, 4) => vec![L, R, SL, SR],
                (Order::Vorbis, 5) => vec![L, C, R, SL, SR],
                (Order::Vorbis, 6) => vec![L, C, R, SL, SR, LFE],
                (Order::Vorbis, 7) => vec![L, C, R, SL, SR, BC, LFE],
                (Order::Vorbis, _) => vec![L, C, R, SL, SR, SL, SR, LFE],
            };
            let side = |f: fn(&(i64, i64)) -> i64| gains.iter().map(f).sum::<i64>();
            let sum = side(|g| g.0).max(side(|g| g.1)).max(ONE);
            for frame in samples.chunks_exact(channels) {
                let (mut l, mut r) = (0i64, 0i64);
                for (s, g) in frame.iter().zip(&gains) {
                    l += *s as i64 * g.0;
                    r += *s as i64 * g.1;
                }
                out.push((l / sum) as i32);
                out.push((r / sum) as i32);
            }
        }
    }
}

/// A sample for the mixer: 16 bits, rounded.
pub fn to_i16(s: i32) -> i16 {
    ((s + 128) >> 8).clamp(-32768, 32767) as i16
}
