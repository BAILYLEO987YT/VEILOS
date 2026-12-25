//! dsound.dll: DirectSound, the sound interface of older games and media
//! players. Programs reach it by DirectSoundCreate(8) or CoCreateInstance.
//!
//! As on Windows since Vista there is no sound hardware to speak of: every
//! buffer is mixed in software, here by the kernel (src/drivers/audio.rs),
//! with winmm's and WASAPI's streams. A secondary buffer is memory the
//! program writes; while it plays, a thread copies it to a kernel stream a
//! little ahead of the mixer (`buffer.rs`).
//!
//! One device, the endpoint mmdevapi.dll has too. No recording: there is no
//! capture device, as on a PC without a microphone. Not here, and refused by
//! name in the debug output: 3D buffers and the listener, effects, and
//! writing the primary buffer (DSSCL_WRITEPRIMARY). A buffer without
//! DSBCAPS_GLOBALFOCUS goes on being heard when its window loses the focus.
#![no_std]
#![no_main]
// Windows' names and calling convention; every caller passes raw pointers.
#![allow(non_snake_case, clippy::missing_safety_doc)]

extern crate alloc;

#[path = "../../dllrt.rs"]
mod dllrt;
#[path = "../../dwrite/src/com.rs"]
#[allow(dead_code, unused_macros, unused_imports)]
mod com;
#[path = "../../winmm/src/fmt.rs"]
#[allow(dead_code)]
mod fmt;

mod buffer;
mod device;
mod gain;

use core::ptr::null_mut;

use com::*;
use device::Sound;
use nt_abi::NtStatus;

pub(crate) type Bool = i32;
pub(crate) type Handle = u64;

#[link(name = "ntdll", kind = "raw-dylib")]
unsafe extern "system" {
    pub(crate) fn VeilSound(op: u64, a: u64, b: u64, c: u64) -> NtStatus;
}

#[link(name = "kernel32", kind = "raw-dylib")]
unsafe extern "system" {
    pub(crate) fn OutputDebugStringA(text: *const u8);
    pub(crate) fn CloseHandle(h: Handle) -> Bool;
    pub(crate) fn CreateEventW(sa: usize, manual: Bool, initial: Bool, name: *const u16) -> Handle;
    pub(crate) fn SetEvent(h: Handle) -> Bool;
    pub(crate) fn WaitForSingleObject(h: Handle, ms: u32) -> u32;
    pub(crate) fn CreateThread(sa: usize, stack: usize, start: unsafe extern "system" fn(usize) -> u32, param: usize, flags: u32, tid: *mut u32) -> Handle;
    pub(crate) fn GetCurrentThreadId() -> u32;
}

#[no_mangle]
pub extern "system" fn DllMain(_module: usize, _reason: u32, _reserved: usize) -> i32 {
    1
}

// -----| DSERR_* |-----

const fn dserr(n: u32) -> HResult {
    (0x8878_0000 | n) as i32
}
pub(crate) const DSERR_CONTROLUNAVAIL: HResult = dserr(30);
pub(crate) const DSERR_INVALIDCALL: HResult = dserr(50);
pub(crate) const DSERR_PRIOLEVELNEEDED: HResult = dserr(70);
pub(crate) const DSERR_BADFORMAT: HResult = dserr(100);
pub(crate) const DSERR_NODRIVER: HResult = dserr(120);
pub(crate) const DSERR_ALREADYINITIALIZED: HResult = dserr(130);
pub(crate) const DSERR_UNINITIALIZED: HResult = dserr(170);
pub(crate) const DSERR_OBJECTNOTFOUND: HResult = dserr(4449);
pub(crate) const E_OUTOFMEMORY: HResult = 0x8007_000Eu32 as i32;
const S_FALSE: HResult = 1;
const CLASS_E_NOAGGREGATION: HResult = 0x8004_0110u32 as i32;
const CLASS_E_CLASSNOTAVAILABLE: HResult = 0x8004_0111u32 as i32;

/// Has the machine something to play on just now?
pub(crate) fn present() -> bool {
    let mut d = [0u32; 2];
    unsafe { VeilSound(4, d.as_mut_ptr() as u64, 0, 0) >= 0 && d[0] != 0 }
}

// -----| devices |-----

const fn default_device(n: u32) -> Guid {
    Guid(0xDEF0_0000 | n, 0x9C6D, 0x47ED, [0xAA, 0xF1, 0x4D, 0xDA, 0x8F, 0x2B, 0x5C, 0x03])
}
const DEFAULT_PLAYBACK: Guid = default_device(0);
const DEFAULT_VOICE_PLAYBACK: Guid = default_device(2);
/// The endpoint's GUID, id and name, as mmdevapi.dll has them.
const ENDPOINT: Guid = Guid(0x6D8F3F0A, 0x5C1E, 0x4B7E, [0x9A, 0x52, 0x56, 0x45, 0x49, 0x4C, 0x4F, 0x53]);
const ENDPOINT_ID: &str = "{0.0.0.00000000}.{6d8f3f0a-5c1e-4b7e-9a52-5645494c4f53}\0";
const ENDPOINT_NAME: &str = "Speakers (VEILOS Audio)\0";
const PRIMARY_NAME: &str = "Primary Sound Driver\0";

/// Does `id` (null: the default) name the playback device, with one there?
pub(crate) unsafe fn is_device(id: *const Guid) -> bool {
    (id.is_null() || matches!(unsafe { *id }, DEFAULT_PLAYBACK | DEFAULT_VOICE_PLAYBACK | ENDPOINT)) && present()
}

/// Tell `callback` of the default device, then of the one there is, until it
/// has had enough. `T` is its characters.
unsafe fn enumerate<T>(callback: usize, context: usize, text: fn(&'static str) -> alloc::vec::Vec<T>) -> HResult {
    if callback == 0 {
        return E_INVALIDARG;
    }
    if !present() {
        return S_OK;
    }
    type Callback<T> = unsafe extern "system" fn(*const Guid, *const T, *const T, usize) -> Bool;
    let f: Callback<T> = unsafe { core::mem::transmute(callback) };
    for (id, name, module) in [(None, PRIMARY_NAME, "\0"), (Some(&ENDPOINT), ENDPOINT_NAME, ENDPOINT_ID)] {
        let (name, module) = (text(name), text(module));
        let id = id.map_or(core::ptr::null(), |g| g as *const Guid);
        if unsafe { f(id, name.as_ptr(), module.as_ptr(), context) } == 0 {
            break;
        }
    }
    S_OK
}

#[no_mangle]
pub unsafe extern "system" fn DirectSoundEnumerateA(callback: usize, context: usize) -> HResult {
    unsafe { enumerate::<u8>(callback, context, |s| s.as_bytes().to_vec()) }
}

#[no_mangle]
pub unsafe extern "system" fn DirectSoundEnumerateW(callback: usize, context: usize) -> HResult {
    unsafe { enumerate::<u16>(callback, context, |s| s.encode_utf16().collect()) }
}

/// The GUID behind one of the DSDEVID_Default ones; any other is its own.
#[no_mangle]
pub unsafe extern "system" fn GetDeviceID(from: *const Guid, to: *mut Guid) -> HResult {
    if from.is_null() || to.is_null() {
        return E_INVALIDARG;
    }
    let id = unsafe { *from };
    let id = match id {
        DEFAULT_PLAYBACK | DEFAULT_VOICE_PLAYBACK if present() => ENDPOINT,
        // With no such device: DSDEVID_DefaultCapture and VoiceCapture.
        _ if id.0 >> 4 == 0xDEF0000 && id.3 == DEFAULT_PLAYBACK.3 => return DSERR_NODRIVER,
        _ => id,
    };
    unsafe { *to = id };
    S_OK
}

// -----| making the object |-----

unsafe fn create(id: *const Guid, out: *mut *mut Obj<Sound>, outer: usize) -> HResult {
    if out.is_null() {
        return E_INVALIDARG;
    }
    unsafe { *out = null_mut() };
    if outer != 0 {
        return CLASS_E_NOAGGREGATION;
    }
    unsafe {
        let made = device::new_sound();
        let hr = device::initialize(made, id);
        if hr < 0 {
            release(made as *mut Head);
        } else {
            *out = made;
        }
        hr
    }
}

#[no_mangle]
pub unsafe extern "system" fn DirectSoundCreate(id: *const Guid, out: *mut *mut Obj<Sound>, outer: usize) -> HResult {
    unsafe { create(id, out, outer) }
}

#[no_mangle]
pub unsafe extern "system" fn DirectSoundCreate8(id: *const Guid, out: *mut *mut Obj<Sound>, outer: usize) -> HResult {
    unsafe { create(id, out, outer) }
}

const CLSID_DIRECTSOUND: Guid = Guid(0x47D4D946, 0x62E8, 0x11CF, [0x93, 0xBC, 0x44, 0x45, 0x53, 0x54, 0, 0]);
const CLSID_DIRECTSOUND8: Guid = Guid(0x3901CC3F, 0x84B5, 0x4FA4, [0xBA, 0x35, 0xAA, 0x81, 0x72, 0xB8, 0xA0, 0x9B]);
const IID_CLASS_FACTORY: Guid = Guid(1, 0, 0, [0xC0, 0, 0, 0, 0, 0, 0, 0x46]);

static FACTORY: Kind = Kind::of::<(), 5>(&[IID_CLASS_FACTORY], &FACTORY_V);
static FACTORY_V: Vtbl<5> = vtbl!(create_instance, lock_server);

/// An object the program calls Initialize on itself.
unsafe extern "system" fn create_instance(_this: *mut (), outer: usize, iid: *const Guid, out: *mut *mut Head) -> HResult {
    if out.is_null() {
        return E_POINTER;
    }
    unsafe { *out = null_mut() };
    if outer != 0 {
        return CLASS_E_NOAGGREGATION;
    }
    unsafe { answer(device::new_sound() as *mut Head, iid, out) }
}
unsafe extern "system" fn lock_server(_this: *mut (), _lock: Bool) -> HResult {
    // COM never unloads the DLL.
    S_OK
}

/// The interface `iid` of a new object, or nothing of it.
unsafe fn answer(made: *mut Head, iid: *const Guid, out: *mut *mut Head) -> HResult {
    unsafe {
        let hr = query(made, iid, out);
        release(made);
        hr
    }
}

#[no_mangle]
pub unsafe extern "system" fn DllGetClassObject(clsid: *const Guid, iid: *const Guid, out: *mut *mut Head) -> HResult {
    if out.is_null() || clsid.is_null() {
        return E_POINTER;
    }
    unsafe {
        *out = null_mut();
        if !matches!(*clsid, CLSID_DIRECTSOUND | CLSID_DIRECTSOUND8) {
            return CLASS_E_CLASSNOTAVAILABLE;
        }
        answer(new(&FACTORY, ()) as *mut Head, iid, out)
    }
}

#[no_mangle]
pub extern "system" fn DllCanUnloadNow() -> HResult {
    S_FALSE
}

// -----| recording: no device |-----

unsafe fn no_capture(out: *mut usize) -> HResult {
    if out.is_null() {
        return E_INVALIDARG;
    }
    unsafe { *out = 0 };
    DSERR_NODRIVER
}

#[no_mangle]
pub unsafe extern "system" fn DirectSoundCaptureCreate(_id: *const Guid, out: *mut usize, _outer: usize) -> HResult {
    unsafe { no_capture(out) }
}

#[no_mangle]
pub unsafe extern "system" fn DirectSoundCaptureCreate8(_id: *const Guid, out: *mut usize, _outer: usize) -> HResult {
    unsafe { no_capture(out) }
}

#[no_mangle]
pub extern "system" fn DirectSoundCaptureEnumerateA(callback: usize, _context: usize) -> HResult {
    if callback == 0 { E_INVALIDARG } else { S_OK }
}

#[no_mangle]
pub extern "system" fn DirectSoundCaptureEnumerateW(callback: usize, _context: usize) -> HResult {
    if callback == 0 { E_INVALIDARG } else { S_OK }
}

/// Playing and recording at once: there's nothing to record with.
#[no_mangle]
pub unsafe extern "system" fn DirectSoundFullDuplexCreate(
    _capture: *const Guid, _render: *const Guid, _capture_desc: usize, _render_desc: usize, _hwnd: u64, _level: u32,
    out: *mut usize, capture_out: *mut usize, render_out: *mut usize, _outer: usize,
) -> HResult {
    for p in [out, capture_out, render_out] {
        if !p.is_null() {
            unsafe { *p = 0 };
        }
    }
    DSERR_NODRIVER
}
