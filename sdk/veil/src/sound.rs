//! Sound (the `sound.play` ability): [`Sound`], whole in memory, for effects
//! and music, and [`Stream`], for sound made as it plays.
//!
//! ```ignore
//! let shot = veil::sound::Sound::tone(900.0, 200.0, 120)?;
//! shot.play(80)?; // returns at once; any number play together
//! let music = veil::sound::Sound::from_wav(&veil::fs::read("music.wav")?)?;
//! let playing = music.play_loop(40)?;
//! playing.stop();
//! ```
//!
//! Volumes are 0 to 100. `Err(VEIL_NOT_FOUND)` means that the computer has
//! nothing to play on, which a game had better not end for: `let _ =
//! shot.play(80);`.

use super::{check, ffi, Error, Handle, Result};
use alloc::boxed::Box;
use alloc::vec::Vec;
use veil_abi::{sound, sound_control, status, voice_flags, SoundClip, SoundInfo, SoundSpec};

/// A sound in memory. Dropping it stops it wherever it plays.
pub struct Sound {
    samples: Box<[u8]>,
    rate: u32,
    channels: u16,
    bits: u16,
}

/// A sound that was started: what [`Sound::play`] returns, to stop it or
/// change its volume. It needn't be kept.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Voice(u64);

/// 0 to 100 as the kernel's gain. What is heard as half as loud is about a
/// quarter of the height.
fn gain(volume: u32) -> u32 {
    let v = volume.min(100);
    sound::FULL * v / 100 * v / 100
}

/// The sine of `turns` whole turns (`core` has none).
fn sine(turns: f64) -> f64 {
    // To -0.25 ..= 0.25 turns, where the series is exact to 16 bits.
    let mut t = turns - (turns as i64) as f64;
    if t > 0.5 {
        t -= 1.0;
    }
    if t > 0.25 {
        t = 0.5 - t;
    } else if t < -0.25 {
        t = -0.5 - t;
    }
    let x = t * core::f64::consts::TAU;
    let q = x * x;
    x * (1.0 - q / 6.0 * (1.0 - q / 20.0 * (1.0 - q / 42.0 * (1.0 - q / 72.0))))
}

impl Sound {
    fn new(samples: Vec<u8>, rate: u32, channels: u16, bits: u16) -> Result<Sound> {
        if samples.is_empty() || !(1..=2).contains(&channels) || !(1000..=192_000).contains(&rate) || samples.len() % (channels as usize * bits as usize / 8) != 0 {
            return Err(Error(status::INVALID_ARGUMENT));
        }
        Ok(Sound { samples: samples.into_boxed_slice(), rate, channels, bits })
    }

    /// Your own samples, 16 bits, `rate` a second for each of 1 or 2
    /// `channels` (left before right).
    pub fn from_samples(samples: &[i16], channels: u16, rate: u32) -> Result<Sound> {
        Sound::new(samples.iter().flat_map(|s| s.to_le_bytes()).collect(), rate, channels, 16)
    }

    /// A WAV file's bytes: 8, 16, 24 or 32 bits or float, mono or stereo.
    /// `Err(VEIL_INVALID_ARGUMENT)` for any other.
    pub fn from_wav(file: &[u8]) -> Result<Sound> {
        const BAD: Error = Error(status::INVALID_ARGUMENT);
        let u16_at = |b: &[u8], i: usize| b[i] as u16 | (b[i + 1] as u16) << 8;
        let u32_at = |b: &[u8], i: usize| u16_at(b, i) as u32 | (u16_at(b, i + 2) as u32) << 16;
        if file.len() < 12 || &file[..4] != b"RIFF" || &file[8..12] != b"WAVE" {
            return Err(BAD);
        }
        let (mut format, mut channels, mut rate, mut bytes) = (0, 0, 0, 0usize);
        let mut rest = &file[12..];
        while rest.len() >= 8 {
            let (kind, len) = (&rest[..4], u32_at(rest, 4) as usize);
            // Cut short, or written without its length: what there is.
            let chunk = &rest[8..][..len.min(rest.len() - 8)];
            if kind == b"fmt " && chunk.len() >= 16 {
                format = u16_at(chunk, 0);
                channels = u16_at(chunk, 2);
                rate = u32_at(chunk, 4);
                bytes = u16_at(chunk, 14) as usize / 8;
                if format == 0xFFFE && chunk.len() >= 26 {
                    format = u16_at(chunk, 24);
                }
            } else if kind == b"data" {
                let float = format == 3 && bytes == 4;
                if !(float || format == 1 && (1..=4).contains(&bytes)) || !(1..=2).contains(&channels) {
                    return Err(BAD);
                }
                let frame = bytes * channels as usize;
                let data = &chunk[..chunk.len() / frame * frame];
                let samples = match bytes {
                    1 | 2 => data.to_vec(),
                    _ if float => data
                        .chunks_exact(4)
                        .flat_map(|b| ((f32::from_bits(u32_at(b, 0)).clamp(-1.0, 1.0) * 32767.0) as i16).to_le_bytes())
                        .collect(),
                    _ => data.chunks_exact(bytes).flat_map(|b| [b[bytes - 2], b[bytes - 1]]).collect(),
                };
                return Sound::new(samples, rate, channels, if bytes == 1 { 8 } else { 16 });
            }
            // A chunk of odd length has a byte after it.
            rest = rest.get(8 + chunk.len() + chunk.len() % 2..).unwrap_or(&[]);
        }
        Err(BAD)
    }

    /// A made-up sound, needing no file: a note that slides from one pitch
    /// to another (in Hz) and fades out. `tone(440.0, 880.0, 120)` is a
    /// pick-up, `tone(200.0, 60.0, 300)` a hit.
    pub fn tone(from_hz: f64, to_hz: f64, ms: u32) -> Result<Sound> {
        const RATE: u32 = 48_000;
        let frames = ms as usize * (RATE as usize / 1000);
        let mut turn = 0.0;
        let samples: Vec<i16> = (0..frames)
            .map(|i| {
                let at = i as f64 / frames as f64;
                // Up in 2 ms, so it doesn't click, then fading out.
                let up = (i as f64 / 96.0).min(1.0);
                let s = sine(turn) * up * (1.0 - at) * (1.0 - at) * 20_000.0;
                turn += (from_hz + (to_hz - from_hz) * at) / RATE as f64;
                turn -= (turn as i64) as f64;
                s as i16
            })
            .collect();
        Sound::from_samples(&samples, 1, RATE)
    }

    /// Plays it from its start, beside whatever else plays, and returns at
    /// once.
    pub fn play(&self, volume: u32) -> Result<Voice> {
        self.start(volume, volume, 0)
    }

    /// The same, again and again until it is stopped.
    pub fn play_loop(&self, volume: u32) -> Result<Voice> {
        self.start(volume, volume, voice_flags::LOOP)
    }

    /// `play` with a volume for each ear.
    pub fn play_at(&self, left: u32, right: u32) -> Result<Voice> {
        self.start(left, right, 0)
    }

    fn start(&self, left: u32, right: u32, flags: u32) -> Result<Voice> {
        let clip = SoundClip {
            size: core::mem::size_of::<SoundClip>() as u32,
            rate: self.rate,
            channels: self.channels,
            bits: self.bits,
            reserved: 0,
            samples: self.samples.as_ptr() as u64,
            length: self.samples.len() as u64,
        };
        // The samples stay where they are until `drop`, which stops the voice.
        check(unsafe { ffi::veil_voice_play(&clip, gain(left), gain(right), flags) }).map(Voice)
    }

    /// Stops it wherever it plays.
    pub fn stop(&self) {
        unsafe { ffi::veil_voice_forget(self.samples.as_ptr()) }
    }

    /// How long it is.
    pub fn ms(&self) -> u64 {
        let frame = self.channels as u64 * self.bits as u64 / 8;
        self.samples.len() as u64 / frame * 1000 / self.rate as u64
    }
}

impl Drop for Sound {
    fn drop(&mut self) {
        self.stop();
    }
}

impl Voice {
    pub fn stop(self) {
        unsafe { ffi::veil_voice_stop(self.0) }
    }

    pub fn set_volume(self, volume: u32) {
        self.set_volumes(volume, volume)
    }

    pub fn set_volumes(self, left: u32, right: u32) {
        unsafe { ffi::veil_voice_volume(self.0, gain(left), gain(right)) }
    }

    pub fn playing(self) -> bool {
        unsafe { ffi::veil_voice_playing(self.0) != 0 }
    }
}

/// Stops every [`Sound`] that plays.
pub fn stop_all() {
    unsafe { ffi::veil_voice_stop(0) }
}

/// Sound made as it plays: 16-bit samples written into a queue. Closed when
/// dropped, with what is still queued.
#[derive(Debug)]
pub struct Stream {
    handle: Handle,
    channels: u16,
}

impl Stream {
    /// `rate` frames a second of 1 or 2 `channels`, with a queue of
    /// `room_ms` (at most 2000; the longer, the later a change is heard).
    pub fn open(rate: u32, channels: u16, room_ms: u32) -> Result<Stream> {
        let spec = SoundSpec {
            size: core::mem::size_of::<SoundSpec>() as u32,
            flags: 0,
            rate,
            channels,
            bits: 16,
            room: (rate as u64 * room_ms.clamp(1, 2000) as u64 / 1000).max(1) as u32,
            reserved: 0,
        };
        let mut handle = 0;
        check(unsafe { ffi::veil_sound_open(&spec, &mut handle) })?;
        Ok(Stream { handle, channels })
    }

    /// Queues samples (whole frames), waiting up to `timeout_ms` for room
    /// (Some(0): only what fits now; None: no limit). How many it queued.
    pub fn write(&self, samples: &[i16], timeout_ms: Option<u64>) -> Result<usize> {
        let mut done = 0u64;
        let len = core::mem::size_of_val(samples) as u64;
        let s = unsafe { ffi::veil_sound_write(self.handle, samples.as_ptr() as *const u8, len, timeout_ms.unwrap_or(veil_abi::WAIT_FOREVER), &mut done) };
        if s != status::TIMEOUT {
            check(s)?;
        }
        Ok(done as usize / 2)
    }

    /// What is queued, the room left and what was heard, in bytes.
    pub fn info(&self) -> Result<SoundInfo> {
        let mut i = SoundInfo { size: core::mem::size_of::<SoundInfo>() as u32, ..Default::default() };
        check(unsafe { ffi::veil_sound_info(self.handle, &mut i) })?;
        Ok(i)
    }

    /// Samples there is room for now.
    pub fn room(&self) -> usize {
        self.info().map_or(0, |i| i.room as usize / 2 / self.channels as usize * self.channels as usize)
    }

    fn control(&self, what: u32, value: u64) -> Result<()> {
        check(unsafe { ffi::veil_sound_control(self.handle, what, value) }).map(|_| ())
    }

    pub fn pause(&self) -> Result<()> {
        self.control(sound_control::PAUSE, 0)
    }

    pub fn resume(&self) -> Result<()> {
        self.control(sound_control::RESUME, 0)
    }

    /// Drops what is queued.
    pub fn flush(&self) -> Result<()> {
        self.control(sound_control::FLUSH, 0)
    }

    pub fn set_volume(&self, volume: u32) -> Result<()> {
        let g = gain(volume) as u64;
        self.control(sound_control::VOLUME, g | g << 32)
    }

    /// Plays at another speed, and so pitch.
    pub fn set_rate(&self, rate: u32) -> Result<()> {
        self.control(sound_control::RATE, rate as u64)
    }
}

impl Drop for Stream {
    fn drop(&mut self) {
        unsafe { ffi::veil_sound_close(self.handle) };
    }
}
