//! Questions GPU vendors' user-mode drivers ask user32 (NVIDIA's
//! nvwgf2umx.dll, WDDM_DESIGN.md W5): the cursor, the last input, a
//! window's rectangles, and the display configuration, which VEILOS
//! doesn't describe yet (CCD paths and modes).

use crate::{Bool, Hwnd};

const ERROR_NOT_SUPPORTED: i32 = 50;
const ERROR_INVALID_PARAMETER: u32 = 87;

#[link(name = "kernel32", kind = "raw-dylib")]
unsafe extern "system" {
    pub(crate) fn GetTickCount() -> u32;
    fn SetLastError(e: u32);
}

/// CURSORINFO: cbSize, flags (CURSOR_SHOWING), hCursor at 8, ptScreenPos at 16.
#[no_mangle]
pub unsafe extern "system" fn GetCursorInfo(info: *mut u8) -> Bool {
    if info.is_null() || unsafe { (info as *const u32).read_unaligned() } < 24 {
        unsafe { SetLastError(ERROR_INVALID_PARAMETER) };
        return 0;
    }
    let mut p = [0i32; 2];
    crate::paint::GetCursorPos(&mut p);
    unsafe {
        (info.add(4) as *mut u32).write_unaligned(crate::image::cursor_showing() as u32);
        (info.add(8) as *mut u64).write_unaligned(crate::image::GetCursor());
        (info.add(16) as *mut i32).write_unaligned(p[0]);
        (info.add(20) as *mut i32).write_unaligned(p[1]);
    }
    1
}

/// LASTINPUTINFO: cbSize, dwTime. Input isn't timed here yet: now.
#[no_mangle]
pub unsafe extern "system" fn GetLastInputInfo(info: *mut u32) -> Bool {
    if info.is_null() || unsafe { *info } < 8 {
        unsafe { SetLastError(ERROR_INVALID_PARAMETER) };
        return 0;
    }
    unsafe { *info.add(1) = GetTickCount() };
    1
}

/// WINDOWINFO (60 bytes): cbSize, rcWindow 4, rcClient 20 (screen
/// coordinates), dwStyle 36, dwExStyle 40, dwWindowStatus 44, borders 48
/// and 52, atomWindowType 56, wCreatorVersion 58.
#[no_mangle]
pub unsafe extern "system" fn GetWindowInfo(hwnd: Hwnd, info: *mut u8) -> Bool {
    if info.is_null() || crate::window::IsWindow(hwnd) == 0 {
        unsafe { SetLastError(1400) }; // ERROR_INVALID_WINDOW_HANDLE
        return 0;
    }
    let mut win = [0i32; 4];
    let mut client = [0i32; 4];
    crate::window::GetWindowRect(hwnd, &mut win);
    crate::window::GetClientRect(hwnd, &mut client);
    let mut tl = [client[0], client[1]];
    crate::window::ClientToScreen(hwnd, &mut tl);
    let (w, h) = (client[2] - client[0], client[3] - client[1]);
    let style = crate::window::GetWindowLongW(hwnd, -16) as u32;
    let ex = crate::window::GetWindowLongW(hwnd, -20) as u32;
    unsafe {
        core::ptr::write_bytes(info.add(4), 0, 56);
        for (i, v) in win.iter().chain([tl[0], tl[1], tl[0] + w, tl[1] + h].iter()).enumerate() {
            (info.add(4 + 4 * i) as *mut i32).write_unaligned(*v);
        }
        (info.add(36) as *mut u32).write_unaligned(style);
        (info.add(40) as *mut u32).write_unaligned(ex);
        (info.add(48) as *mut u32).write_unaligned((tl[0] - win[0]).max(0) as u32);
        (info.add(52) as *mut u32).write_unaligned((win[3] - tl[1] - h).max(0) as u32);
        (info.add(58) as *mut u16).write_unaligned(0x0500);
    }
    1
}

/// Every thread can own windows here.
#[no_mangle]
pub extern "system" fn IsGUIThread(_convert: Bool) -> Bool {
    1
}

// -----| display configuration (CCD): not described yet |-----

#[no_mangle]
pub extern "system" fn GetDisplayConfigBufferSizes(_flags: u32, paths: *mut u32, modes: *mut u32) -> i32 {
    if paths.is_null() || modes.is_null() {
        return ERROR_INVALID_PARAMETER as i32;
    }
    ERROR_NOT_SUPPORTED
}

#[no_mangle]
pub extern "system" fn QueryDisplayConfig(_flags: u32, _np: *mut u32, _paths: *mut u8, _nm: *mut u32, _modes: *mut u8, _topology: *mut u32) -> i32 {
    ERROR_NOT_SUPPORTED
}

#[no_mangle]
pub extern "system" fn DisplayConfigGetDeviceInfo(_packet: *mut u8) -> i32 {
    ERROR_NOT_SUPPORTED
}

#[no_mangle]
pub extern "system" fn DisplayConfigSetDeviceInfo(_packet: *const u8) -> i32 {
    ERROR_NOT_SUPPORTED
}
