//! Raw input: the mouse's own movement and the keys as they're pressed, as
//! WM_INPUT. The kernel sends each with what happened packed in lParam
//! (`nt_abi::raw`), which is the handle GetRawInputData is given.

use alloc::vec::Vec;

use nt_abi::raw::{self, Input};

use crate::dllrt::Lock;
use crate::{Bool, Hwnd};

const ERROR_INVALID_HANDLE: u32 = 6;
const ERROR_NOT_SUPPORTED: u32 = 50;
const ERROR_INVALID_PARAMETER: u32 = 87;
const ERROR_INSUFFICIENT_BUFFER: u32 = 122;
const FAILED: u32 = u32::MAX;

/// RAWINPUTDEVICE.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct Device {
    page: u16,
    usage: u16,
    flags: u32,
    target: Hwnd,
}

/// What this process asked for (GetRegisteredRawInputDevices).
static ASKED: Lock<Vec<Device>> = Lock::new(Vec::new());

const RIDEV_REMOVE: u32 = 0x1;
const RIDEV_NOLEGACY: u32 = 0x30;
const RIDEV_INPUTSINK: u32 = 0x100;

/// The mouse's and the keyboard's device handles.
const DEVICES: [(u64, u32); 2] = [(0x0001_0041, 0), (0x0001_0043, 1)];

/// Which of the kernel's devices a usage is: generic desktop's mouse and
/// keyboard. Others (joysticks and the like) can be asked for, but there
/// are none.
fn device_of(d: &Device) -> Option<u64> {
    match (d.page, d.usage) {
        (1, 2) => Some(raw::MOUSE),
        (1, 6) => Some(raw::KEYBOARD),
        _ => None,
    }
}

fn fail(code: u32) -> u32 {
    crate::set_error(code);
    FAILED
}

#[no_mangle]
pub unsafe extern "system" fn RegisterRawInputDevices(devices: *const Device, count: u32, size: u32) -> Bool {
    if devices.is_null() || count == 0 || size as usize != core::mem::size_of::<Device>() {
        fail(ERROR_INVALID_PARAMETER);
        return 0;
    }
    let devices = unsafe { core::slice::from_raw_parts(devices, count as usize) };
    for d in devices {
        let remove = d.flags & RIDEV_REMOVE != 0;
        if remove && d.target != 0 || d.flags & RIDEV_INPUTSINK != 0 && d.target == 0 {
            fail(ERROR_INVALID_PARAMETER);
            return 0;
        }
        // The ordinary messages can't be turned off here.
        if !remove && device_of(d).is_some() && d.flags & RIDEV_NOLEGACY == RIDEV_NOLEGACY {
            fail(ERROR_NOT_SUPPORTED);
            return 0;
        }
    }
    for d in devices {
        let remove = d.flags & RIDEV_REMOVE != 0;
        if let Some(device) = device_of(d) {
            let how = if remove { raw::OFF } else if d.flags & RIDEV_INPUTSINK != 0 { raw::ALWAYS } else { raw::IN_FRONT };
            // The kernel knows top-level windows; a child's top takes it.
            let top = if d.target == 0 { 0 } else { crate::state().root(d.target) };
            if unsafe { crate::VeilUserRaw(device, how, top) } < 0 {
                fail(ERROR_INVALID_HANDLE);
                return 0;
            }
        }
        let mut asked = ASKED.lock();
        asked.retain(|a| (a.page, a.usage) != (d.page, d.usage));
        if !remove {
            asked.push(*d);
        }
    }
    1
}

/// The window WM_INPUT, which came to top-level window `top`, is for.
pub fn target(top: Hwnd, input: u64) -> Hwnd {
    let device = match raw::unpack(input) {
        Some(Input::Mouse { .. }) => raw::MOUSE,
        Some(Input::Key { .. }) => raw::KEYBOARD,
        None => return top,
    };
    let asked = ASKED.lock().iter().find(|d| device_of(d) == Some(device)).map_or(0, |d| d.target);
    if asked != 0 {
        return asked;
    }
    let s = crate::state();
    if s.focus != 0 && s.root(s.focus) == top { s.focus } else { top }
}

#[no_mangle]
pub unsafe extern "system" fn GetRegisteredRawInputDevices(out: *mut Device, count: *mut u32, size: u32) -> u32 {
    if count.is_null() || size as usize != core::mem::size_of::<Device>() {
        return fail(ERROR_INVALID_PARAMETER);
    }
    let asked = ASKED.lock();
    let room = unsafe { *count } as usize;
    unsafe { *count = asked.len() as u32 };
    if out.is_null() {
        return 0;
    }
    if room < asked.len() {
        return fail(ERROR_INSUFFICIENT_BUFFER);
    }
    for (i, d) in asked.iter().enumerate() {
        unsafe { out.add(i).write_unaligned(*d) };
    }
    asked.len() as u32
}

#[no_mangle]
pub unsafe extern "system" fn GetRawInputData(input: u64, what: u32, out: *mut u8, size: *mut u32, header: u32) -> u32 {
    const RID_INPUT: u32 = 0x1000_0003;
    const RID_HEADER: u32 = 0x1000_0005;
    const HEADER: usize = 24;
    if size.is_null() || header as usize != HEADER || !matches!(what, RID_INPUT | RID_HEADER) {
        return fail(ERROR_INVALID_PARAMETER);
    }
    let Some(i) = raw::unpack(input) else { return fail(ERROR_INVALID_HANDLE) };
    // RAWINPUTHEADER: type, size, device, WM_INPUT's wParam.
    let mut b = [0u8; 48];
    let mut put = |at: usize, v: &[u8]| b[at..at + v.len()].copy_from_slice(v);
    let (kind, len) = match i {
        Input::Mouse { dx, dy, buttons, wheel } => {
            // RAWMOUSE: relative movement; the wheel's distance with its flag.
            put(28, &buttons.to_le_bytes());
            put(30, &((wheel * 120) as i16).to_le_bytes());
            put(36, &dx.to_le_bytes());
            put(40, &dy.to_le_bytes());
            (0, 48)
        }
        Input::Key { vk, scan, flags, message } => {
            // RAWKEYBOARD.
            put(24, &(scan as u16).to_le_bytes());
            put(26, &(flags as u16).to_le_bytes());
            put(30, &(vk as u16).to_le_bytes());
            put(32, &(message as u32).to_le_bytes());
            (1, 40)
        }
    };
    put(0, &(kind as u32).to_le_bytes());
    put(4, &(len as u32).to_le_bytes());
    put(8, &DEVICES[kind].0.to_le_bytes());
    put(16, &((input & raw::BEHIND != 0) as u64).to_le_bytes());
    let need = if what == RID_HEADER { HEADER } else { len };
    if out.is_null() {
        unsafe { *size = need as u32 };
        return 0;
    }
    if (unsafe { *size } as usize) < need {
        unsafe { *size = need as u32 };
        return fail(ERROR_INSUFFICIENT_BUFFER);
    }
    unsafe { core::ptr::copy_nonoverlapping(b.as_ptr(), out, need) };
    need as u32
}

/// RAWINPUTDEVICELIST: a handle and a type each.
#[no_mangle]
pub unsafe extern "system" fn GetRawInputDeviceList(out: *mut (u64, u32), count: *mut u32, size: u32) -> u32 {
    if count.is_null() || size != 16 {
        return fail(ERROR_INVALID_PARAMETER);
    }
    let room = unsafe { *count } as usize;
    unsafe { *count = DEVICES.len() as u32 };
    if out.is_null() {
        return 0;
    }
    if room < DEVICES.len() {
        return fail(ERROR_INSUFFICIENT_BUFFER);
    }
    for (i, d) in DEVICES.iter().enumerate() {
        let to = unsafe { (out as *mut u8).add(i * 16) };
        unsafe {
            (to as *mut u64).write_unaligned(d.0);
            (to.add(8) as *mut u64).write_unaligned(d.1 as u64);
        }
    }
    DEVICES.len() as u32
}

unsafe fn device_info(device: u64, what: u32, out: *mut u8, size: *mut u32, wide: bool) -> u32 {
    const RIDI_PREPARSEDDATA: u32 = 0x2000_0005;
    const RIDI_DEVICENAME: u32 = 0x2000_0007;
    const RIDI_DEVICEINFO: u32 = 0x2000_000B;
    if size.is_null() {
        return fail(ERROR_INVALID_PARAMETER);
    }
    let Some(&(_, kind)) = DEVICES.iter().find(|d| d.0 == device) else { return fail(ERROR_INVALID_HANDLE) };
    // How much, in what `size` counts: characters for the name.
    let answer: Vec<u8> = match what {
        RIDI_DEVICENAME => {
            let name = if kind == 0 { "\\\\?\\ROOT#VEILOS_MOUSE#0000\0" } else { "\\\\?\\ROOT#VEILOS_KEYBOARD#0000\0" };
            if wide { name.encode_utf16().flat_map(u16::to_le_bytes).collect() } else { name.bytes().collect() }
        }
        RIDI_DEVICEINFO => {
            // RID_DEVICE_INFO: its size, the type, then the mouse's id,
            // buttons, reports a second and side wheel, or the keyboard's
            // type, subtype, mode, and function, light and all keys.
            let words: [u32; 8] = if kind == 0 { [32, 0, 2, 3, 0, 0, 0, 0] } else { [32, 1, 4, 0, 1, 12, 3, 104] };
            words.iter().flat_map(|w| w.to_le_bytes()).collect()
        }
        // Only for devices that aren't a mouse or keyboard.
        RIDI_PREPARSEDDATA => Vec::new(),
        _ => return fail(ERROR_INVALID_PARAMETER),
    };
    let need = if what == RIDI_DEVICENAME && wide { answer.len() / 2 } else { answer.len() } as u32;
    let room = unsafe { core::ptr::replace(size, need) };
    if out.is_null() {
        return 0;
    }
    if room < need {
        return fail(ERROR_INSUFFICIENT_BUFFER);
    }
    unsafe { core::ptr::copy_nonoverlapping(answer.as_ptr(), out, answer.len()) };
    need
}

#[no_mangle]
pub unsafe extern "system" fn GetRawInputDeviceInfoW(device: u64, what: u32, out: *mut u8, size: *mut u32) -> u32 {
    unsafe { device_info(device, what, out, size, true) }
}

#[no_mangle]
pub unsafe extern "system" fn GetRawInputDeviceInfoA(device: u64, what: u32, out: *mut u8, size: *mut u32) -> u32 {
    unsafe { device_info(device, what, out, size, false) }
}

/// It does nothing on Windows either, but check the header's size.
#[no_mangle]
pub extern "system" fn DefRawInputProc(_inputs: *const *const u8, _count: i32, header: u32) -> i64 {
    if header == 24 { 0 } else { -1 }
}
