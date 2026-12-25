//! VEILOS `audioses.dll`: WASAPI (WIN32_DESIGN.md; V1_CHECKLIST.md audio).
//! mmdevapi.dll's IMMDevice::Activate makes its objects here
//! (`VeilAudioActivate`):
//!
//! - `client.rs`: IAudioClient to IAudioClient3 in shared mode, and what
//!   their GetService gives (render client, clocks, stream volume);
//! - `session.rs`: audio sessions: their volume, state and events, and
//!   the session manager;
//! - `endpoint.rs`: the system's volume (IAudioEndpointVolume).
//!
//! A client's buffer is a kernel sound stream's queue (src/nt/sound.rs) of
//! that length, so its padding is what the mixer hasn't taken yet. The
//! mixer's format is the kernel's: 48 kHz stereo, offered to programs as
//! 32-bit float, like Windows' engine. There is one playback device and no
//! recording, no exclusive mode, no hardware offload and no loopback
//! capture: asking for those fails with WASAPI's own errors.

#![no_std]

extern crate alloc;

#[path = "../../dllrt.rs"]
#[allow(dead_code)]
mod dllrt;

mod client;
mod endpoint;
mod session;

use sndrt::com::{Guid, Ptr};
use sndrt::{hr, HResult, CLASS_E_CLASSNOTAVAILABLE, E_NOINTERFACE, E_POINTER, S_FALSE};

#[no_mangle]
pub extern "system" fn DllMain(_module: usize, _reason: u32, _reserved: usize) -> i32 {
    1
}

// -----| AUDCLNT_E_* |-----

const fn audclnt(code: u32) -> HResult {
    hr(0x8889_0000 | code)
}
pub(crate) const E_NOT_INITIALIZED: HResult = audclnt(0x001);
pub(crate) const E_ALREADY_INITIALIZED: HResult = audclnt(0x002);
pub(crate) const E_WRONG_ENDPOINT_TYPE: HResult = audclnt(0x003);
pub(crate) const E_DEVICE_INVALIDATED: HResult = audclnt(0x004);
pub(crate) const E_NOT_STOPPED: HResult = audclnt(0x005);
pub(crate) const E_BUFFER_TOO_LARGE: HResult = audclnt(0x006);
pub(crate) const E_OUT_OF_ORDER: HResult = audclnt(0x007);
pub(crate) const E_UNSUPPORTED_FORMAT: HResult = audclnt(0x008);
pub(crate) const E_INVALID_SIZE: HResult = audclnt(0x009);
pub(crate) const E_BUFFER_OPERATION_PENDING: HResult = audclnt(0x00B);
pub(crate) const E_EXCLUSIVE_MODE_NOT_ALLOWED: HResult = audclnt(0x00E);
pub(crate) const E_ENDPOINT_CREATE_FAILED: HResult = audclnt(0x00F);
pub(crate) const E_EVENTHANDLE_NOT_EXPECTED: HResult = audclnt(0x011);
pub(crate) const E_EVENTHANDLE_NOT_SET: HResult = audclnt(0x014);
pub(crate) const E_INVALID_DEVICE_PERIOD: HResult = audclnt(0x020);
pub(crate) const E_INVALID_STREAM_FLAG: HResult = audclnt(0x021);
pub(crate) const E_ENDPOINT_OFFLOAD_NOT_CAPABLE: HResult = audclnt(0x022);
pub(crate) const E_OFFLOAD_MODE_ONLY: HResult = audclnt(0x024);

// -----| exports |-----

/// IMMDevice::Activate on the playback endpoint, for mmdevapi.dll: a new
/// object with interface `iid`.
///
/// # Safety
/// `iid` and `out` are the program's.
#[no_mangle]
pub unsafe extern "system" fn VeilAudioActivate(iid: *const Guid, out: *mut Ptr) -> HResult {
    if iid.is_null() || out.is_null() {
        return E_POINTER;
    }
    unsafe {
        *out = core::ptr::null_mut();
        let made = match *iid {
            client::IID_AUDIOCLIENT | client::IID_AUDIOCLIENT2 | client::IID_AUDIOCLIENT3 => client::create(),
            session::IID_MANAGER | session::IID_MANAGER2 => session::create_manager(),
            endpoint::IID_ENDPOINTVOLUME | endpoint::IID_ENDPOINTVOLUMEEX => endpoint::create(),
            _ => return E_NOINTERFACE,
        };
        sndrt::com::hand_out(made, iid, out)
    }
}

/// Its objects come from IMMDevice::Activate, not from a class.
///
/// # Safety
/// `out` is null or writable.
#[no_mangle]
pub unsafe extern "system" fn DllGetClassObject(_clsid: *const Guid, _iid: *const Guid, out: *mut Ptr) -> HResult {
    if out.is_null() {
        return E_POINTER;
    }
    unsafe { *out = core::ptr::null_mut() };
    CLASS_E_CLASSNOTAVAILABLE
}

/// Never: its callback threads run on.
#[no_mangle]
pub extern "system" fn DllCanUnloadNow() -> HResult {
    S_FALSE
}
