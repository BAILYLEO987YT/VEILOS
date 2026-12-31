// -----| native calls: sound (sound.play) |-----
//
// A native app's stream is one of the mixer's (drivers/audio.rs), as a
// Windows program's is (nt/sound.rs). It leaves the mixer when its handle is
// closed, which the app's end does too. veil.dll's voices (win32/veil's
// voice.rs) are made of these streams.
//
// The mixer runs in the timer interrupt and wakes nobody, so a write that
// waits for room sleeps for about as long as the queue takes to make some.

use alloc::sync::Arc;
use veil_abi::{ability, sound, sound_control, status, Handle, SoundInfo, SoundSpec, Status};

use super::{get, put, Object, VeilSubsystem};
use crate::arch::usercopy;
use crate::drivers::audio;
use crate::nt::sound::SoundHandle;
use crate::sched::futex::{self, Key, Waited};
use crate::sched::process::Process;

/// Bytes copied and queued at a time (a push has interrupts off).
const PIECE: usize = 4096;

fn stream(sub: &VeilSubsystem, h: Handle) -> Result<Arc<SoundHandle>, Status> {
    match sub.handles.lock().get(h) {
        Some(Object::Sound(s)) => Ok(s.clone()),
        _ => Err(status::BAD_HANDLE),
    }
}

/// veil_sound_open(spec, out).
pub fn open(sub: &VeilSubsystem, proc: &Process, spec: u64, out: u64) -> Result<Status, Status> {
    sub.need(proc, ability::SOUND_PLAY, "a sound")?;
    let size: u32 = get(spec)?;
    if (size as usize) < core::mem::size_of::<SoundSpec>() {
        return Err(status::TOO_SMALL);
    }
    let spec: SoundSpec = get(spec)?;
    if spec.flags != 0 || spec.reserved != 0 {
        return Err(status::INVALID_ARGUMENT);
    }
    if !crate::mm::memory::user_ptr_writable(out, 8) {
        return Err(status::BAD_POINTER);
    }
    if !audio::present() {
        return Err(status::NOT_FOUND);
    }
    let open_now = sub.handles.lock().map.values().filter(|o| matches!(o, Object::Sound(_))).count();
    if open_now >= sound::STREAMS_MAX {
        return Err(status::NO_MEMORY);
    }
    let s = audio::open_stream(spec.rate, spec.channels, spec.bits, spec.room).ok_or(status::INVALID_ARGUMENT)?;
    let s = Arc::new(SoundHandle(s));
    let h = sub.handles.lock().insert(Object::Sound(s)).ok_or(status::NO_MEMORY)?;
    if let Err(e) = put(out, h) {
        let _ = close(sub, h);
        return Err(e);
    }
    Ok(status::OK)
}

/// veil_sound_write(stream, data, len, timeout_ms, done).
pub fn write(sub: &VeilSubsystem, h: Handle, data: u64, len: u64, timeout_ms: u64, done: u64) -> Result<Status, Status> {
    let s = stream(sub, h)?;
    if sub.app.abilities() & ability::SOUND_PLAY == 0 {
        return Err(status::DENIED); // dropped, or gone with a mode switch
    }
    if done != 0 && !crate::mm::memory::user_ptr_writable(done, 8) {
        return Err(status::BAD_POINTER);
    }
    let (frame, rate) = audio::with_stream(&s.0, |st| (st.frame_bytes(), st.rate));
    if len % frame as u64 != 0 {
        return Err(status::INVALID_ARGUMENT);
    }
    if len > isize::MAX as u64 || (len != 0 && !crate::mm::memory::user_ptr_ok(data, len as usize)) {
        return Err(status::BAD_POINTER);
    }
    let until = super::deadline(timeout_ms);
    let mut buf = alloc::vec![0u8; (len as usize).min(PIECE)];
    let mut at = 0u64;
    let mut result = Ok(status::OK);
    while at < len {
        let n = ((len - at) as usize).min(PIECE);
        if !usercopy::read(data + at, &mut buf[..n]) {
            result = Err(status::BAD_POINTER);
            break;
        }
        let took = audio::with_stream(&s.0, |st| st.push(&buf[..n]));
        at += took as u64;
        if took == n {
            continue;
        }
        let now = crate::arch::interrupts::TICKS.load(core::sync::atomic::Ordering::Relaxed);
        // Closed by another thread meanwhile: its queue never moves again.
        if stream(sub, h).is_err() {
            result = Err(status::BAD_HANDLE);
            break;
        }
        if until.is_some_and(|t| now >= t) {
            result = Err(status::TIMEOUT);
            break;
        }
        // About as long as what's left takes to play, 5 to 50 ms.
        let left_ms = (len - at) / frame as u64 * 1000 / rate as u64;
        let nap = now + left_ms.clamp(5, 50);
        let word = 0u32;
        let key = Key { space: 0, addr: &word as *const u32 as u64 };
        if let Ok(Waited::Stopped) = futex::wait(key, || Some(true), Some(until.map_or(nap, |t| nap.min(t)))) {
            result = Err(status::TIMEOUT); // the thread ends as the call returns
            break;
        }
    }
    if done != 0 {
        put(done, at)?;
    }
    result
}

/// veil_sound_info(stream, out).
pub fn info(sub: &VeilSubsystem, h: Handle, out: u64) -> Result<Status, Status> {
    let s = stream(sub, h)?;
    let size: u32 = get(out)?;
    if (size as usize) < core::mem::size_of::<SoundInfo>() {
        return Err(status::TOO_SMALL);
    }
    let played = audio::heard(&s.0);
    let i = audio::with_stream(&s.0, |st| SoundInfo {
        size: core::mem::size_of::<SoundInfo>() as u32,
        paused: st.paused as u32,
        queued: st.queued() as u64,
        room: st.free() as u64,
        played,
    });
    put(out, i).map(|()| status::OK)
}

/// veil_sound_control(stream, what, value).
pub fn control(sub: &VeilSubsystem, h: Handle, what: u32, value: u64) -> Result<Status, Status> {
    let s = stream(sub, h)?;
    let ok = match what {
        sound_control::PAUSE | sound_control::RESUME | sound_control::FLUSH if value == 0 => audio::with_stream(&s.0, |st| {
            match what {
                sound_control::PAUSE => st.paused = true,
                sound_control::RESUME => st.paused = false,
                _ => st.flush(),
            }
            true
        }),
        sound_control::VOLUME => {
            let (left, right) = (value as u32, (value >> 32) as u32);
            let ok = left <= sound::FULL && right <= sound::FULL;
            if ok {
                audio::with_stream(&s.0, |st| st.gain = [left as i64, right as i64]);
            }
            ok
        }
        sound_control::RATE => u32::try_from(value).is_ok_and(|rate| audio::with_stream(&s.0, |st| st.set_rate(rate))),
        _ => false,
    };
    if ok { Ok(status::OK) } else { Err(status::INVALID_ARGUMENT) }
}

/// veil_sound_close(stream).
pub fn close(sub: &VeilSubsystem, h: Handle) -> Result<Status, Status> {
    // Dropped outside the lock: that takes it out of the mixer.
    let s = sub.handles.lock().remove_if(h, |o| matches!(o, Object::Sound(_)));
    s.map(|_| status::OK).ok_or(status::BAD_HANDLE)
}
