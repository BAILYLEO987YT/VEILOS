//! VEILOS `xinput1_4.dll`: XInput, for Xbox controllers. xinput1_3.dll and
//! xinput9_1_0.dll are jumps to it (win32/build.sh).
//!
//! VEILOS has no driver for game controllers yet, so all four slots are
//! empty and answer ERROR_DEVICE_NOT_CONNECTED, as on Windows with nothing
//! plugged in. `pad` is where a driver comes in: `pad::read`, `pad::rumble`.

#![no_std]
#![allow(non_snake_case, clippy::missing_safety_doc)]

mod pad;

use core::sync::atomic::{AtomicBool, Ordering};

#[link(name = "kernel32", kind = "raw-dylib")]
unsafe extern "system" {
    fn ExitProcess(code: u32) -> !;
}

#[panic_handler]
fn panic(_: &core::panic::PanicInfo) -> ! {
    unsafe { ExitProcess(0xDEAD) }
}

const ERROR_SUCCESS: u32 = 0;
const ERROR_CALL_NOT_IMPLEMENTED: u32 = 120;
const ERROR_BAD_ARGUMENTS: u32 = 160;
const ERROR_DEVICE_NOT_CONNECTED: u32 = 1167;

/// XUSER_MAX_COUNT.
const SLOTS: u32 = 4;
const XUSER_INDEX_ANY: u32 = 0xFF;
const XINPUT_FLAG_GAMEPAD: u32 = 1;
/// XINPUT_GAMEPAD_GUIDE: only XInputGetStateEx tells of it.
const GUIDE: u16 = 0x0400;

/// XINPUT_GAMEPAD.
#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct Gamepad {
    pub buttons: u16,
    pub triggers: [u8; 2],
    pub left: [i16; 2],
    pub right: [i16; 2],
}

/// XINPUT_STATE.
#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct State {
    /// Another number whenever `pad` is different.
    pub packet: u32,
    pub pad: Gamepad,
}

/// XINPUT_VIBRATION.
#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct Vibration {
    pub left: u16,
    pub right: u16,
}

/// XINPUT_CAPABILITIES.
#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct Capabilities {
    /// XINPUT_DEVTYPE_GAMEPAD, 1.
    pub kind: u8,
    pub subtype: u8,
    pub flags: u16,
    /// The bits each control can set.
    pub pad: Gamepad,
    pub vibration: Vibration,
}

/// XINPUT_BATTERY_INFORMATION.
#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct Battery {
    pub kind: u8,
    pub level: u8,
}

#[no_mangle]
pub extern "system" fn DllMain(_module: usize, _reason: u32, _reserved: usize) -> i32 {
    1
}

// The exports have Windows' ordinals, so build.rs lists them for the linker.
// Rust would export a #[no_mangle] function itself, with a number of its
// own: these are jumps it doesn't know of.
macro_rules! exports {
    ($($f:ident)*) => { $(core::arch::global_asm!(concat!(".globl ", stringify!($f)), concat!(stringify!($f), ": jmp {}"), sym $f);)* };
}
exports!(
    XInputGetState
    XInputGetStateEx
    XInputSetState
    XInputGetCapabilities
    XInputGetBatteryInformation
    XInputEnable
    XInputGetKeystroke
    XInputGetAudioDeviceIds
    XInputGetDSoundAudioDeviceGuids
    XInputWaitForGuideButton
    XInputCancelGuideButtonWait
    XInputPowerOffController
);

/// XInputEnable: off, controllers read as at rest.
static ENABLED: AtomicBool = AtomicBool::new(true);

/// The controller in `slot`, or the error for that slot.
fn connected(slot: u32) -> Result<pad::Pad, u32> {
    if slot >= SLOTS {
        return Err(ERROR_BAD_ARGUMENTS);
    }
    pad::read(slot).ok_or(ERROR_DEVICE_NOT_CONNECTED)
}

/// What `f` finds in the controller in `slot`, to `out`.
unsafe fn answer<T>(slot: u32, out: *mut T, f: impl FnOnce(pad::Pad) -> T) -> u32 {
    if out.is_null() {
        return ERROR_BAD_ARGUMENTS;
    }
    match connected(slot) {
        Ok(p) => {
            unsafe { out.write_unaligned(f(p)) };
            ERROR_SUCCESS
        }
        Err(e) => e,
    }
}

unsafe fn state(slot: u32, out: *mut State, hide: u16) -> u32 {
    let f = |p: pad::Pad| {
        let mut s = p.state;
        if !ENABLED.load(Ordering::Acquire) {
            s.pad = Gamepad::default();
        }
        s.pad.buttons &= !hide;
        s
    };
    unsafe { answer(slot, out, f) }
}

unsafe extern "system" fn XInputGetState(slot: u32, out: *mut State) -> u32 {
    unsafe { state(slot, out, GUIDE) }
}

/// Ordinal 100: with the guide button.
unsafe extern "system" fn XInputGetStateEx(slot: u32, out: *mut State) -> u32 {
    unsafe { state(slot, out, 0) }
}

unsafe extern "system" fn XInputSetState(slot: u32, v: *const Vibration) -> u32 {
    if v.is_null() {
        return ERROR_BAD_ARGUMENTS;
    }
    match connected(slot) {
        Ok(_) => {
            let on = ENABLED.load(Ordering::Acquire);
            pad::rumble(slot, if on { unsafe { v.read_unaligned() } } else { Vibration::default() })
        }
        Err(e) => e,
    }
}

unsafe extern "system" fn XInputGetCapabilities(slot: u32, flags: u32, out: *mut Capabilities) -> u32 {
    if flags & !XINPUT_FLAG_GAMEPAD != 0 {
        return ERROR_BAD_ARGUMENTS;
    }
    unsafe { answer(slot, out, |p| p.caps) }
}

unsafe extern "system" fn XInputGetBatteryInformation(slot: u32, device: u8, out: *mut Battery) -> u32 {
    // BATTERY_DEVTYPE_GAMEPAD, _HEADSET.
    if device > 1 {
        return ERROR_BAD_ARGUMENTS;
    }
    // Disconnected (0): the headset.
    unsafe { answer(slot, out, |p| if device == 0 { p.battery } else { Battery::default() }) }
}

extern "system" fn XInputEnable(on: i32) {
    ENABLED.store(on != 0, Ordering::Release);
}

/// Buttons as key presses: not made yet from a controller's state, which
/// it says for one that's there.
unsafe extern "system" fn XInputGetKeystroke(slot: u32, _reserved: u32, out: *mut u8) -> u32 {
    if out.is_null() || slot >= SLOTS && slot != XUSER_INDEX_ANY {
        return ERROR_BAD_ARGUMENTS;
    }
    let any = if slot == XUSER_INDEX_ANY { (0..SLOTS).any(|s| pad::read(s).is_some()) } else { pad::read(slot).is_some() };
    if any { ERROR_CALL_NOT_IMPLEMENTED } else { ERROR_DEVICE_NOT_CONNECTED }
}

/// A controller's headset: no sound device belongs to one here.
fn headset(slot: u32) -> u32 {
    match connected(slot) {
        Ok(_) => ERROR_CALL_NOT_IMPLEMENTED,
        Err(e) => e,
    }
}

unsafe extern "system" fn XInputGetAudioDeviceIds(slot: u32, _render: *mut u16, _nrender: *mut u32, _capture: *mut u16, _ncapture: *mut u32) -> u32 {
    headset(slot)
}

unsafe extern "system" fn XInputGetDSoundAudioDeviceGuids(slot: u32, _render: *mut u8, _capture: *mut u8) -> u32 {
    headset(slot)
}

// Ordinals 101 to 103: the guide button and turning a controller off.

extern "system" fn XInputWaitForGuideButton(slot: u32, _flags: u32, _out: usize) -> u32 {
    headset(slot)
}

extern "system" fn XInputCancelGuideButtonWait(slot: u32) -> u32 {
    headset(slot)
}

extern "system" fn XInputPowerOffController(slot: u32) -> u32 {
    headset(slot)
}
