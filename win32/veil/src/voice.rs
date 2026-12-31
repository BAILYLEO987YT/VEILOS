//! Voices (`veil_abi::LIBRARY`, `veil_voice_*`): sounds that are whole in
//! memory, each played by a stream of its own that this file keeps filled.
//!
//! `play` queues what fits (up to two seconds) before it returns, so a sound
//! starts without waiting for another thread to run. The rest is the
//! feeder's: a thread that tops up long and looping sounds and closes the
//! streams of those that are done, as an open stream keeps the kernel's mixer
//! at work. It sleeps until there is something to do, and ends after a while
//! with no voices: a thread that stayed would keep an app from ending with
//! its last thread.

use core::cell::UnsafeCell;
use core::sync::atomic::{AtomicU32, Ordering};
use veil_abi::{sound, sound_control, status, voice_flags, SoundClip, SoundInfo, SoundSpec};

use crate::crew::Lock;
use crate::sys;

/// How long the feeder stays with nothing to play, in ms.
const LINGER_MS: u64 = 5000;

#[derive(Clone, Copy)]
struct Voice {
    /// Its number; 0: a free place.
    id: u64,
    stream: u64,
    samples: u64,
    length: u64,
    /// Bytes of the clip queued (since its start, when it loops).
    at: u64,
    loops: bool,
    bytes_per_second: u64,
}

struct Table {
    voices: [Voice; sound::VOICES_MAX],
    last_id: u64,
    /// The feeder's thread is there.
    feeding: bool,
}

struct Shared(UnsafeCell<Table>);
// Only reached through `with`, which holds LOCK.
unsafe impl Sync for Shared {}

static LOCK: Lock = Lock::new();
static TABLE: Shared = Shared(UnsafeCell::new(Table {
    voices: [Voice { id: 0, stream: 0, samples: 0, length: 0, at: 0, loops: false, bytes_per_second: 1 }; sound::VOICES_MAX],
    last_id: 0,
    feeding: false,
}));
/// Changes with every new voice: what the feeder sleeps on.
static NEWS: AtomicU32 = AtomicU32::new(0);

/// `f` must not call `with` again.
fn with<R>(f: impl FnOnce(&mut Table) -> R) -> R {
    LOCK.lock();
    let r = f(unsafe { &mut *TABLE.0.get() });
    LOCK.unlock();
    r
}

impl Voice {
    fn close(&mut self) {
        sys::sound_close(self.stream);
        self.id = 0;
    }

    /// Everything it will ever play is queued.
    fn all_queued(&self) -> bool {
        !self.loops && self.at == self.length
    }

    /// Queue what fits now.
    fn fill(&mut self) -> i64 {
        while self.at < self.length {
            let mut done = 0u64;
            let s = sys::sound_write(self.stream, self.samples + self.at, self.length - self.at, 0, &mut done);
            self.at += done;
            if s == status::TIMEOUT {
                break; // full
            }
            if s < 0 {
                return s;
            }
            if self.loops {
                self.at = 0;
            }
        }
        status::OK
    }

    /// Fill it, and close it if it is done or can't go on (its samples are
    /// gone, sound.play was dropped). In how many ms it needs this again.
    fn tend(&mut self) -> Option<u64> {
        let mut info = SoundInfo::default();
        if self.fill() < 0 || sys::sound_info(self.stream, &mut info) < 0 || (self.all_queued() && info.queued == 0) {
            self.close();
            return None;
        }
        let left = info.queued * 1000 / self.bytes_per_second;
        Some(if self.all_queued() { left + 1 } else { left / 2 }.max(5))
    }
}

impl Table {
    fn find(&mut self, id: u64) -> Option<&mut Voice> {
        self.voices.iter_mut().find(|v| v.id == id && id != 0)
    }

    /// Tend every voice; in how many ms the first needs it again.
    fn tend(&mut self) -> Option<u64> {
        self.voices.iter_mut().filter(|v| v.id != 0).filter_map(|v| v.tend()).min()
    }

    fn play(&mut self, clip: &SoundClip, left: u32, right: u32, loops: bool) -> i64 {
        if self.voices.iter().all(|v| v.id != 0) {
            self.tend(); // one may just be done
        }
        let Some(i) = self.voices.iter().position(|v| v.id == 0) else { return status::BUSY };
        let frame = clip.channels as u64 * clip.bits as u64 / 8;
        let two_seconds = clip.rate.saturating_mul(2);
        let spec = SoundSpec {
            size: core::mem::size_of::<SoundSpec>() as u32,
            flags: 0,
            rate: clip.rate,
            channels: clip.channels,
            bits: clip.bits,
            room: if loops { two_seconds } else { (clip.length / frame).min(two_seconds as u64) as u32 },
            reserved: 0,
        };
        let mut stream = 0u64;
        let s = sys::sound_open(&spec, &mut stream);
        if s < 0 {
            return s;
        }
        let mut v = Voice {
            id: self.last_id + 1,
            stream,
            samples: clip.samples,
            length: clip.length,
            at: 0,
            loops,
            bytes_per_second: clip.rate as u64 * frame,
        };
        let mut s = sys::sound_control(stream, sound_control::VOLUME, left as u64 | (right as u64) << 32);
        if s >= 0 {
            s = v.fill();
        }
        if s >= 0 && !self.feeding {
            s = sys::thread(feeder);
            self.feeding = s >= 0;
        }
        if s < 0 {
            v.close();
            return s;
        }
        self.last_id = v.id;
        self.voices[i] = v;
        NEWS.fetch_add(1, Ordering::Release);
        v.id as i64
    }
}

unsafe extern "C" fn feeder(_: *mut u8, _: u32) -> u32 {
    loop {
        let (next, news) = with(|t| (t.tend(), NEWS.load(Ordering::Acquire)));
        let s = sys::wait(&NEWS, news, next.unwrap_or(LINGER_MS));
        if next.is_none() && s == status::TIMEOUT {
            let over = with(|t| {
                t.feeding = t.voices.iter().any(|v| v.id != 0);
                !t.feeding
            });
            if over {
                return 0;
            }
        }
    }
}

pub fn play(clip: *const SoundClip, left: u32, right: u32, flags: u32) -> i64 {
    if clip.is_null() {
        return status::BAD_POINTER;
    }
    let clip = unsafe { *clip };
    if (clip.size as usize) < core::mem::size_of::<SoundClip>() {
        return status::TOO_SMALL;
    }
    let frame = clip.channels as u64 * clip.bits as u64 / 8;
    if flags & !voice_flags::LOOP != 0
        || clip.reserved != 0
        || !(1..=2).contains(&clip.channels)
        || !(clip.bits == 8 || clip.bits == 16)
        || clip.rate == 0
        || clip.length == 0
        || clip.length % frame != 0
        || left > sound::FULL
        || right > sound::FULL
    {
        return status::INVALID_ARGUMENT;
    }
    let s = with(|t| t.play(&clip, left, right, flags & voice_flags::LOOP != 0));
    if s > 0 {
        sys::wake(&NEWS, 1);
    }
    s
}

pub fn stop(id: u64) {
    with(|t| t.voices.iter_mut().filter(|v| v.id != 0 && (id == 0 || v.id == id)).for_each(Voice::close));
}

pub fn forget(samples: u64) {
    with(|t| t.voices.iter_mut().filter(|v| v.id != 0 && v.samples == samples).for_each(Voice::close));
}

pub fn volume(id: u64, left: u32, right: u32) {
    let (left, right) = (left.min(sound::FULL), right.min(sound::FULL));
    with(|t| {
        if let Some(v) = t.find(id) {
            sys::sound_control(v.stream, sound_control::VOLUME, left as u64 | (right as u64) << 32);
        }
    });
}

pub fn playing(id: u64) -> bool {
    with(|t| t.find(id).is_some_and(|v| v.tend().is_some()))
}
