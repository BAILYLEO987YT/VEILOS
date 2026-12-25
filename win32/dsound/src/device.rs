//! IDirectSound8, and the thread that keeps its playing buffers fed.

use alloc::sync::{Arc, Weak};
use alloc::vec::Vec;
use core::ptr::null_mut;
use core::sync::atomic::{AtomicBool, Ordering};

use crate::buffer::{self, Body, Buffer};
use crate::com::*;
use crate::dllrt::Lock;
use crate::*;

const IID_SOUND: Guid = Guid(0x279AFA83, 0x4981, 0x11CE, [0xA5, 0x21, 0x00, 0x20, 0xAF, 0x0B, 0xE5, 0x60]);
const IID_SOUND8: Guid = Guid(0xC50A7E93, 0xF395, 0x4834, [0x9E, 0xF6, 0x7F, 0xA9, 0x9D, 0xE5, 0x09, 0x66]);

pub const DSSCL_PRIORITY: u32 = 2;
const DSSCL_EXCLUSIVE: u32 = 3;
const DSSCL_WRITEPRIMARY: u32 = 4;

// -----| the feeder |-----

/// What the feeder thread works on. It holds this and not the device, so the
/// device can end it.
pub struct Feeder {
    buffers: Lock<Vec<Weak<Buffer>>>,
    /// Set by the mixer as it takes sound from a playing buffer's stream, and
    /// when a buffer starts.
    pub wake: Handle,
    quit: AtomicBool,
}

unsafe extern "system" fn feed(p: usize) -> u32 {
    let f = unsafe { Arc::from_raw(p as *const Feeder) };
    while !f.quit.load(Ordering::Acquire) {
        let all: Vec<Arc<Buffer>> = {
            let mut list = f.buffers.lock();
            list.retain(|b| b.strong_count() > 0);
            list.iter().filter_map(Weak::upgrade).collect()
        };
        let mut playing = false;
        for b in &all {
            playing |= b.turn();
        }
        // Let go of outside the list's lock: one may be the last reference.
        drop(all);
        // The mixer's signals stop with the sound device.
        unsafe { WaitForSingleObject(f.wake, if playing { 100 } else { 0xFFFF_FFFF }) };
    }
    0
}

// -----| the device |-----

/// What the program set on the device or its primary buffer.
pub struct Settings {
    pub level: u32,
    speakers: u32,
    pub volume: i32,
    pub pan: i32,
    /// The primary buffer's format, as SetFormat gave it.
    pub format: Vec<u8>,
    pub playing: bool,
}

pub struct Device {
    pub set: Lock<Settings>,
    pub feeder: Arc<Feeder>,
    thread: Handle,
    thread_id: u32,
}

impl Device {
    fn new() -> Option<Arc<Device>> {
        let wake = unsafe { CreateEventW(0, 0, 0, core::ptr::null()) };
        if wake == 0 {
            return None;
        }
        let feeder = Arc::new(Feeder { buffers: Lock::new(Vec::new()), wake, quit: AtomicBool::new(false) });
        let p = Arc::into_raw(feeder.clone());
        let mut thread_id = 0;
        let thread = unsafe { CreateThread(0, 0, feed, p as usize, 0, &mut thread_id) };
        if thread == 0 {
            unsafe {
                drop(Arc::from_raw(p));
                CloseHandle(wake);
            }
            return None;
        }
        let set = Settings {
            level: 0,
            // DSSPEAKER_STEREO, 20 degrees wide.
            speakers: 4 | 20 << 16,
            volume: 0,
            pan: 0,
            format: buffer::plain_format(2, 48_000, 16),
            playing: false,
        };
        Some(Arc::new(Device { set: Lock::new(set), feeder, thread, thread_id }))
    }

    pub fn add(&self, b: &Arc<Buffer>) {
        self.feeder.buffers.lock().push(Arc::downgrade(b));
    }

    /// The primary buffer's volume or pan changed.
    pub fn regain(&self) {
        let all: Vec<Arc<Buffer>> = self.feeder.buffers.lock().iter().filter_map(Weak::upgrade).collect();
        for b in &all {
            b.set_gain();
        }
    }
}

impl Drop for Device {
    fn drop(&mut self) {
        self.feeder.quit.store(true, Ordering::Release);
        unsafe {
            SetEvent(self.feeder.wake);
            // The feeder itself may have held the last buffer.
            if GetCurrentThreadId() != self.thread_id {
                WaitForSingleObject(self.thread, 0xFFFF_FFFF);
            }
            CloseHandle(self.thread);
        }
    }
}

impl Drop for Feeder {
    fn drop(&mut self) {
        unsafe { CloseHandle(self.wake) };
    }
}

// -----| IDirectSound8 |-----

/// None until Initialize.
pub struct Sound(Lock<Option<Arc<Device>>>);
type This = *mut Obj<Sound>;

static SOUND: Kind = Kind::of::<Sound, 12>(&[IID_SOUND, IID_SOUND8], &SOUND_V);
static SOUND_V: Vtbl<12> = vtbl!(
    create_buffer,
    get_caps,
    duplicate,
    set_level,
    compact,
    get_speakers,
    set_speakers,
    initialize,
    // IDirectSound8
    verify_certification,
);

pub fn new_sound() -> *mut Obj<Sound> {
    new(&SOUND, Sound(Lock::new(None)))
}

unsafe fn with(this: This, f: impl FnOnce(&Arc<Device>) -> HResult) -> HResult {
    let d = unsafe { &(*this).body }.0.lock().clone();
    d.map_or(DSERR_UNINITIALIZED, |d| f(&d))
}

pub unsafe extern "system" fn initialize(this: This, id: *const Guid) -> HResult {
    let mut d = unsafe { &(*this).body }.0.lock();
    if d.is_some() {
        return DSERR_ALREADYINITIALIZED;
    }
    if !unsafe { is_device(id) } {
        return DSERR_NODRIVER;
    }
    *d = Device::new();
    if d.is_some() { S_OK } else { E_OUTOFMEMORY }
}

unsafe extern "system" fn create_buffer(this: This, desc: *const u32, out: *mut *mut Obj<Body>, outer: usize) -> HResult {
    if out.is_null() {
        return E_INVALIDARG;
    }
    unsafe { *out = null_mut() };
    if outer != 0 {
        return CLASS_E_NOAGGREGATION;
    }
    unsafe { with(this, |d| buffer::create(d, desc, out)) }
}

/// DSCAPS: 24 numbers, the first its size.
unsafe extern "system" fn get_caps(this: This, caps: *mut u32) -> HResult {
    if caps.is_null() || unsafe { *caps } < 96 {
        return E_INVALIDARG;
    }
    // Primary and secondary buffers mono or stereo, 8- or 16-bit; any rate.
    const FLAGS: u32 = 0xF | 0x10 | 0xF00;
    unsafe {
        with(this, |_| {
            core::ptr::write_bytes(caps.add(1), 0, 23);
            *caps.add(1) = FLAGS;
            *caps.add(2) = 100; // the rates of secondary buffers
            *caps.add(3) = 200_000;
            *caps.add(4) = 1; // primary buffers
            S_OK
        })
    }
}

unsafe extern "system" fn duplicate(this: This, of: *mut Obj<Body>, out: *mut *mut Obj<Body>) -> HResult {
    if out.is_null() || of.is_null() {
        return E_INVALIDARG;
    }
    unsafe { *out = null_mut() };
    unsafe { with(this, |d| buffer::duplicate(d, of, out)) }
}

unsafe extern "system" fn set_level(this: This, hwnd: u64, level: u32) -> HResult {
    if hwnd == 0 || !(1..=DSSCL_WRITEPRIMARY).contains(&level) {
        return E_INVALIDARG;
    }
    if level == DSSCL_WRITEPRIMARY {
        say(b"[dsound] writing the primary buffer (DSSCL_WRITEPRIMARY) isn't implemented yet\n\0");
        return E_NOTIMPL; // DSERR_UNSUPPORTED
    }
    unsafe {
        with(this, |d| {
            // EXCLUSIVE has been PRIORITY since DirectX 8.
            d.set.lock().level = if level == DSSCL_EXCLUSIVE { DSSCL_PRIORITY } else { level };
            S_OK
        })
    }
}

/// Sound memory on the card, put in order: there is none.
unsafe extern "system" fn compact(this: This) -> HResult {
    unsafe { with(this, |d| if d.set.lock().level < DSSCL_PRIORITY { DSERR_PRIOLEVELNEEDED } else { S_OK }) }
}

unsafe extern "system" fn get_speakers(this: This, out: *mut u32) -> HResult {
    if out.is_null() {
        return E_INVALIDARG;
    }
    unsafe {
        with(this, |d| {
            *out = d.set.lock().speakers;
            S_OK
        })
    }
}

/// Told, not obeyed, as on Windows since Vista: the system's own setting
/// counts, which here is stereo.
unsafe extern "system" fn set_speakers(this: This, config: u32) -> HResult {
    // DSSPEAKER_HEADPHONE to DSSPEAKER_5POINT1_SURROUND.
    if !(1..=9).contains(&(config & 0xFF)) {
        return E_INVALIDARG;
    }
    unsafe {
        with(this, |d| {
            d.set.lock().speakers = config;
            S_OK
        })
    }
}

/// DS_UNCERTIFIED: no driver of Windows' is behind it.
unsafe extern "system" fn verify_certification(this: This, out: *mut u32) -> HResult {
    if out.is_null() {
        return E_INVALIDARG;
    }
    unsafe {
        with(this, |_| {
            *out = 1;
            S_OK
        })
    }
}
