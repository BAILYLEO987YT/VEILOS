//! IAudioEndpointVolumeEx: the system's volume, the one the tray's slider
//! sets (0-100, src/drivers/audio.rs). The scalar volume is the slider's
//! position; the mixer's gain is its square, so in decibels it is
//! 40 log10 of it. Both channels share it: there is no balance.

use alloc::vec::Vec;

use sndrt::com::{add_ref, body, query_interface, release, slot, Com, Guid, Ptr, Unknown, Vtbl};
use sndrt::lock::Lock;
use sndrt::math::{db_to_gain, gain_to_db};
use sndrt::stream::{device, set_master};
use sndrt::{sys, Bool, HResult, E_INVALIDARG, E_NOTFOUND, E_NOTIMPL, E_OUTOFMEMORY, E_POINTER, S_FALSE, S_OK};

use crate::E_DEVICE_INVALIDATED;

pub const IID_ENDPOINTVOLUME: Guid = Guid(0x5cdf2c82, 0x841e, 0x4546, [0x97, 0x22, 0x0c, 0xf7, 0x40, 0x78, 0x22, 0x9a]);
pub const IID_ENDPOINTVOLUMEEX: Guid = Guid(0x66e11784, 0xf695, 0x4f28, [0xa5, 0x05, 0xa7, 0x08, 0x00, 0x81, 0xa7, 0x8f]);

/// The slider's lowest step above silence, and its range.
const MIN_DB: f32 = -80.0;
const MAX_DB: f32 = 0.0;
const STEP_DB: f32 = 0.5;
/// VolumeStepUp and Down: 2 of the slider's 100, as Windows' volume keys.
const STEP: u32 = 2;
const CHANNELS: u32 = 2;

fn volume_db(v: u32) -> f32 {
    if v == 0 { MIN_DB } else { (2.0 * gain_to_db(v as f64 / 100.0)) as f32 }
}

// -----| news of changes |-----

/// A change made here, to be reported with the caller's context.
struct Made {
    volume: u32,
    muted: u32,
    ctx: Guid,
}

struct Watch {
    sinks: Vec<Unknown>,
    made: Vec<Made>,
    thread: bool,
}

static WATCH: Lock<Watch> = Lock::new(Watch { sinks: Vec::new(), made: Vec::new(), thread: false });

/// Looks at the volume ten times a second while anyone wants to know, so
/// changes made elsewhere (the tray, another program) are reported too.
unsafe extern "system" fn watch(event: usize) -> u32 {
    let mut last = device();
    loop {
        unsafe { sys::WaitForSingleObject(event as u64, 100) };
        let (sinks, made) = {
            let mut w = WATCH.lock();
            if w.sinks.is_empty() {
                w.thread = false;
                w.made.clear();
                unsafe { sys::CloseHandle(event as u64) };
                return 0;
            }
            (w.sinks.clone(), core::mem::take(&mut w.made))
        };
        let now = device();
        for m in &made {
            tell(&sinks, m.volume, m.muted, m.ctx);
            (last.volume, last.muted) = (m.volume, m.muted);
        }
        if (now.volume, now.muted) != (last.volume, last.muted) {
            tell(&sinks, now.volume, now.muted, Guid::default());
            (last.volume, last.muted) = (now.volume, now.muted);
        }
    }
}

/// AUDIO_VOLUME_NOTIFICATION_DATA.
#[repr(C)]
struct News {
    ctx: Guid,
    muted: Bool,
    master: f32,
    channels: u32,
    volumes: [f32; CHANNELS as usize],
}

fn tell(sinks: &[Unknown], volume: u32, muted: u32, ctx: Guid) {
    let v = volume as f32 / 100.0;
    let n = News { ctx, muted: muted as Bool, master: v, channels: CHANNELS, volumes: [v; CHANNELS as usize] };
    for k in sinks {
        unsafe {
            let f: unsafe extern "system" fn(Ptr, *const News) -> HResult = core::mem::transmute(slot(k.ptr(), 3));
            f(k.ptr(), &n);
        }
    }
}

fn set(volume: u32, muted: bool, ctx: *const Guid) -> HResult {
    if !set_master(volume, muted) {
        return E_DEVICE_INVALIDATED;
    }
    let ctx = if ctx.is_null() { Guid::default() } else { unsafe { *ctx } };
    let mut w = WATCH.lock();
    if !w.sinks.is_empty() {
        w.made.push(Made { volume, muted: muted as u32, ctx });
    }
    S_OK
}

// -----| the interface |-----

/// Its callbacks go when it does.
struct Endpoint {
    mine: Lock<Vec<usize>>,
}

impl Drop for Endpoint {
    fn drop(&mut self) {
        let mine = core::mem::take(&mut *self.mine.lock());
        for k in mine {
            unregister(k as Ptr);
        }
    }
}

fn unregister(sink: Ptr) -> bool {
    let gone = {
        let mut w = WATCH.lock();
        w.sinks.iter().position(|k| k.ptr() == sink).map(|i| w.sinks.remove(i))
    };
    gone.is_some()
}

pub fn create() -> Ptr {
    Com::create([ENDPOINT.ptr()], &[(IID_ENDPOINTVOLUME, 0), (IID_ENDPOINTVOLUMEEX, 0)], Endpoint { mine: Lock::new(Vec::new()) })
}

unsafe extern "system" fn ev_register(this: Ptr, sink: Ptr) -> HResult {
    if sink.is_null() {
        return E_POINTER;
    }
    let k = unsafe { Unknown::new(sink) };
    let mut w = WATCH.lock();
    if !w.thread {
        unsafe {
            let event = sys::CreateEventW(0, 0, 0, core::ptr::null());
            let t = sys::CreateThread(0, 0, watch, event as usize, 0, core::ptr::null_mut());
            if t == 0 {
                sys::CloseHandle(event);
                drop(w);
                return E_OUTOFMEMORY;
            }
            sys::CloseHandle(t);
        }
        w.thread = true;
    }
    w.sinks.push(k);
    drop(w);
    unsafe { body::<Endpoint, 1, 0>(this) }.mine.lock().push(sink as usize);
    S_OK
}

unsafe extern "system" fn ev_unregister(this: Ptr, sink: Ptr) -> HResult {
    if sink.is_null() {
        return E_POINTER;
    }
    let mut mine = unsafe { body::<Endpoint, 1, 0>(this) }.mine.lock();
    let Some(i) = mine.iter().position(|&k| k == sink as usize) else { return E_NOTFOUND };
    mine.remove(i);
    drop(mine);
    if unregister(sink) { S_OK } else { E_NOTFOUND }
}

unsafe extern "system" fn ev_channel_count(_this: Ptr, out: *mut u32) -> HResult {
    if out.is_null() {
        return E_POINTER;
    }
    unsafe { *out = CHANNELS };
    S_OK
}

unsafe extern "system" fn ev_set_level(_this: Ptr, db: f32, ctx: *const Guid) -> HResult {
    if !(MIN_DB..=MAX_DB).contains(&db) {
        return E_INVALIDARG;
    }
    let v = (db_to_gain(db as f64 / 2.0) * 100.0 + 0.5) as u32;
    set(v, device().muted != 0, ctx)
}

unsafe extern "system" fn ev_set_scalar(_this: Ptr, v: f32, ctx: *const Guid) -> HResult {
    if !(0.0..=1.0).contains(&v) {
        return E_INVALIDARG;
    }
    set((v * 100.0 + 0.5) as u32, device().muted != 0, ctx)
}

unsafe extern "system" fn ev_get_level(_this: Ptr, out: *mut f32) -> HResult {
    if out.is_null() {
        return E_POINTER;
    }
    unsafe { *out = volume_db(device().volume) };
    S_OK
}

unsafe extern "system" fn ev_get_scalar(_this: Ptr, out: *mut f32) -> HResult {
    if out.is_null() {
        return E_POINTER;
    }
    unsafe { *out = device().volume as f32 / 100.0 };
    S_OK
}

/// One channel alone can't be set.
unsafe extern "system" fn ev_set_channel(_this: Ptr, ch: u32, _v: f32, _ctx: *const Guid) -> HResult {
    if ch >= CHANNELS { E_INVALIDARG } else { E_NOTIMPL }
}

unsafe extern "system" fn ev_get_channel_level(this: Ptr, ch: u32, out: *mut f32) -> HResult {
    if ch >= CHANNELS { E_INVALIDARG } else { unsafe { ev_get_level(this, out) } }
}

unsafe extern "system" fn ev_get_channel_scalar(this: Ptr, ch: u32, out: *mut f32) -> HResult {
    if ch >= CHANNELS { E_INVALIDARG } else { unsafe { ev_get_scalar(this, out) } }
}

/// S_FALSE when it already was that way.
unsafe extern "system" fn ev_set_mute(_this: Ptr, m: Bool, ctx: *const Guid) -> HResult {
    let d = device();
    if (d.muted != 0) == (m != 0) {
        return S_FALSE;
    }
    set(d.volume, m != 0, ctx)
}

unsafe extern "system" fn ev_get_mute(_this: Ptr, out: *mut Bool) -> HResult {
    if out.is_null() {
        return E_POINTER;
    }
    unsafe { *out = device().muted as Bool };
    S_OK
}

unsafe extern "system" fn ev_step_info(_this: Ptr, step: *mut u32, count: *mut u32) -> HResult {
    if step.is_null() && count.is_null() {
        return E_POINTER;
    }
    unsafe {
        if !step.is_null() {
            *step = device().volume / STEP;
        }
        if !count.is_null() {
            *count = 100 / STEP + 1;
        }
    }
    S_OK
}

unsafe extern "system" fn ev_step_up(_this: Ptr, ctx: *const Guid) -> HResult {
    let d = device();
    set((d.volume + STEP).min(100), d.muted != 0, ctx)
}

unsafe extern "system" fn ev_step_down(_this: Ptr, ctx: *const Guid) -> HResult {
    let d = device();
    set(d.volume.saturating_sub(STEP), d.muted != 0, ctx)
}

/// Volume, mute and metering are all done in software.
unsafe extern "system" fn ev_hardware(_this: Ptr, out: *mut u32) -> HResult {
    if out.is_null() {
        return E_POINTER;
    }
    unsafe { *out = 0 };
    S_OK
}

unsafe extern "system" fn ev_range(_this: Ptr, min: *mut f32, max: *mut f32, step: *mut f32) -> HResult {
    if min.is_null() || max.is_null() || step.is_null() {
        return E_POINTER;
    }
    unsafe {
        *min = MIN_DB;
        *max = MAX_DB;
        *step = STEP_DB;
    }
    S_OK
}

unsafe extern "system" fn ev_channel_range(this: Ptr, ch: u32, min: *mut f32, max: *mut f32, step: *mut f32) -> HResult {
    if ch >= CHANNELS { E_INVALIDARG } else { unsafe { ev_range(this, min, max, step) } }
}

static ENDPOINT: Vtbl<22> = Vtbl([
    query_interface::<Endpoint, 1, 0> as *const (),
    add_ref::<Endpoint, 1, 0> as *const (),
    release::<Endpoint, 1, 0> as *const (),
    ev_register as *const (),
    ev_unregister as *const (),
    ev_channel_count as *const (),
    ev_set_level as *const (),
    ev_set_scalar as *const (),
    ev_get_level as *const (),
    ev_get_scalar as *const (),
    ev_set_channel as *const (),
    ev_set_channel as *const (),
    ev_get_channel_level as *const (),
    ev_get_channel_scalar as *const (),
    ev_set_mute as *const (),
    ev_get_mute as *const (),
    ev_step_info as *const (),
    ev_step_up as *const (),
    ev_step_down as *const (),
    ev_hardware as *const (),
    ev_range as *const (),
    ev_channel_range as *const (),
]);
