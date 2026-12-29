//! Flat scroll bars, which are the ordinary ones here (as they are on Windows
//! with a theme).

use crate::{Bool, Hwnd};

#[link(name = "user32", kind = "raw-dylib")]
unsafe extern "system" {
    fn GetScrollInfo(hwnd: Hwnd, bar: i32, info: *mut u32) -> Bool;
    fn SetScrollInfo(hwnd: Hwnd, bar: i32, info: *const u32, draw: Bool) -> i32;
    fn GetScrollPos(hwnd: Hwnd, bar: i32) -> i32;
    fn SetScrollPos(hwnd: Hwnd, bar: i32, pos: i32, draw: Bool) -> i32;
}

/// Windows says no too where scroll bars can't be made flat.
#[no_mangle]
pub extern "system" fn InitializeFlatSB(_hwnd: Hwnd) -> Bool {
    0
}

#[no_mangle]
pub unsafe extern "system" fn FlatSB_GetScrollInfo(hwnd: Hwnd, bar: i32, info: *mut u32) -> Bool {
    unsafe { GetScrollInfo(hwnd, bar, info) }
}

#[no_mangle]
pub unsafe extern "system" fn FlatSB_SetScrollInfo(hwnd: Hwnd, bar: i32, info: *const u32, draw: Bool) -> i32 {
    unsafe { SetScrollInfo(hwnd, bar, info, draw) }
}

#[no_mangle]
pub extern "system" fn FlatSB_GetScrollPos(hwnd: Hwnd, bar: i32) -> i32 {
    unsafe { GetScrollPos(hwnd, bar) }
}

#[no_mangle]
pub extern "system" fn FlatSB_SetScrollPos(hwnd: Hwnd, bar: i32, pos: i32, draw: Bool) -> i32 {
    unsafe { SetScrollPos(hwnd, bar, pos, draw) }
}

#[no_mangle]
pub extern "system" fn FlatSB_SetScrollProp(_hwnd: Hwnd, _what: u32, _value: i64, _draw: Bool) -> Bool {
    0
}
