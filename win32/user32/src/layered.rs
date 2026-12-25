//! Windows blended with what's under them (WS_EX_LAYERED) and windows with a
//! shape (SetWindowRgn). A browser's menus, bubbles and shadows are layered
//! windows whose pixels have alpha.

use alloc::vec::Vec;

use crate::{set_error, state, Bool, Hwnd, ERROR_INVALID_PARAMETER, ERROR_INVALID_WINDOW_HANDLE};
use nt_abi::{LAYER_ALPHA, LAYER_KEY, LAYER_PIXELS};

const WS_EX_LAYERED: u32 = 0x0008_0000;
const SWP_KEEP: u32 = 0x4 | 0x10 | 0x8; // SWP_NOZORDER | SWP_NOACTIVATE | SWP_NOREDRAW

/// COLORREF to a pixel.
fn pixel(c: u32) -> u32 {
    (c & 0xFF) << 16 | c & 0xFF00 | c >> 16 & 0xFF
}

/// The window's pixels have alpha that counts, though it isn't layered
/// (DwmExtendFrameIntoClientArea), or no longer do.
pub fn set_glass(hwnd: Hwnd, glass: bool) {
    let was = state().get_mut(hwnd).map(|w| (w.ex_style & WS_EX_LAYERED != 0, core::mem::replace(&mut w.glass, glass)));
    // (A layered window says so itself.)
    if was == Some((false, !glass)) {
        unsafe { crate::VeilUserLayer(hwnd, if glass { LAYER_PIXELS } else { 0 }, 255, 0) };
    }
}

fn is_layered(hwnd: Hwnd) -> bool {
    let known = state().get(hwnd).map(|w| w.kernel && w.ex_style & WS_EX_LAYERED != 0);
    if known.is_none() {
        set_error(ERROR_INVALID_WINDOW_HANDLE);
    } else if known == Some(false) {
        set_error(ERROR_INVALID_PARAMETER);
    }
    known == Some(true)
}

#[no_mangle]
pub extern "system" fn SetLayeredWindowAttributes(hwnd: Hwnd, key: u32, alpha: u8, flags: u32) -> Bool {
    if !is_layered(hwnd) {
        return 0;
    }
    if let Some(w) = state().get_mut(hwnd) {
        w.layer = Some((flags, alpha, key));
    }
    unsafe { crate::VeilUserLayer(hwnd, flags & (LAYER_KEY | LAYER_ALPHA), alpha as u32, pixel(key)) };
    1
}

#[no_mangle]
pub unsafe extern "system" fn GetLayeredWindowAttributes(hwnd: Hwnd, key: *mut u32, alpha: *mut u8, flags: *mut u32) -> Bool {
    let Some((f, a, k)) = state().get(hwnd).and_then(|w| w.layer) else { return 0 };
    unsafe {
        if !key.is_null() {
            *key = k;
        }
        if !alpha.is_null() {
            *alpha = a;
        }
        if !flags.is_null() {
            *flags = f;
        }
    }
    1
}

/// A window's place, size, picture (with its alpha) and blending, all at
/// once. The program's own WM_PAINT draws nothing on the screen from then on
/// that this doesn't replace.
#[no_mangle]
pub unsafe extern "system" fn UpdateLayeredWindow(hwnd: Hwnd, _screen: u64, at: *const [i32; 2], size: *const [i32; 2], from: u64,
                                                  from_at: *const [i32; 2], key: u32, blend: *const u32, flags: u32) -> Bool {
    unsafe { update(hwnd, at, size, from, from_at, key, blend, flags, core::ptr::null()) }
}

/// UPDATELAYEREDWINDOWINFO: cbSize, hdcDst, pptDst, psize, hdcSrc, pptSrc,
/// crKey, pblend, dwFlags, prcDirty.
#[no_mangle]
pub unsafe extern "system" fn UpdateLayeredWindowIndirect(hwnd: Hwnd, info: *const u64) -> Bool {
    if info.is_null() || unsafe { *(info as *const u32) } != 80 {
        set_error(ERROR_INVALID_PARAMETER);
        return 0;
    }
    unsafe {
        let f = |i: usize| *info.add(i);
        update(hwnd, f(2) as _, f(3) as _, f(4), f(5) as _, f(6) as u32, f(7) as _, f(8) as u32, f(9) as _)
    }
}

#[allow(clippy::too_many_arguments)]
unsafe fn update(hwnd: Hwnd, at: *const [i32; 2], size: *const [i32; 2], from: u64, from_at: *const [i32; 2], key: u32, blend: *const u32,
                 flags: u32, dirty: *const [i32; 4]) -> Bool {
    if !is_layered(hwnd) {
        return 0;
    }
    const ULW_COLORKEY: u32 = 1;
    const ULW_ALPHA: u32 = 2;
    let read = |p: *const [i32; 2]| (!p.is_null()).then(|| unsafe { *p });
    // One or the other; and a picture needs its size.
    if state().get(hwnd).is_some_and(|w| w.layer.is_some()) || (from != 0 && size.is_null()) {
        set_error(ERROR_INVALID_PARAMETER);
        return 0;
    }
    let (p, s) = (read(at).unwrap_or([0; 2]), read(size).unwrap_or([0; 2]));
    let keep = if at.is_null() { 0x2 } else { 0 } | if size.is_null() { 0x1 } else { 0 }; // SWP_NOMOVE, SWP_NOSIZE
    if keep != 3 {
        crate::window::set_window_pos(hwnd, 0, p[0], p[1], s[0], s[1], SWP_KEEP | keep);
    }
    if from != 0 {
        let o = read(from_at).unwrap_or([0; 2]);
        let d = if dirty.is_null() { [0, 0, s[0], s[1]] } else { crate::intersect(unsafe { *dirty }, [0, 0, s[0], s[1]]) };
        if !crate::empty(d) {
            crate::paint::copy_with_alpha(hwnd, d, from, [o[0] + d[0], o[1] + d[1]]);
        }
    }
    // BLENDFUNCTION: op, flags, constant alpha, AC_SRC_ALPHA.
    let b = if flags & ULW_ALPHA != 0 && !blend.is_null() { unsafe { *blend } } else { 0x00FF_0000 };
    let mut layer = if flags & ULW_ALPHA == 0 { 0 } else if b >> 24 & 1 != 0 { LAYER_PIXELS } else { LAYER_ALPHA };
    if flags & ULW_COLORKEY != 0 {
        layer |= LAYER_KEY;
    }
    unsafe { crate::VeilUserLayer(hwnd, layer, b >> 16 & 0xFF, pixel(key)) };
    1
}

// -----| regions |-----

/// The window shows, and takes the mouse, only inside the region (in its
/// window's coordinates), which is Windows' from now on; 0: all of it.
#[no_mangle]
pub extern "system" fn SetWindowRgn(hwnd: Hwnd, region: u64, redraw: Bool) -> i32 {
    let Some((old, kernel, frame)) = state().get_mut(hwnd).map(|w| (core::mem::replace(&mut w.region, region), w.kernel, w.frame())) else {
        set_error(ERROR_INVALID_WINDOW_HANDLE);
        return 0;
    };
    if old != 0 && old != region {
        unsafe { crate::DeleteObject(old) };
    }
    if kernel {
        // RGNDATA: a 32-byte header with the count at 8, then the RECTs, here
        // moved to the window's pixels.
        let rects: Vec<[i32; 4]> = if region == 0 { Vec::new() } else {
            let n = unsafe { crate::GetRegionData(region, 0, core::ptr::null_mut()) } as usize;
            let mut data = alloc::vec![0u32; n.div_ceil(4)];
            unsafe { crate::GetRegionData(region, n as u32, data.as_mut_ptr() as *mut u8) };
            data.get(8..).unwrap_or(&[]).chunks_exact(4)
                .map(|r| [r[0] as i32 - frame[0], r[1] as i32 - frame[1], r[2] as i32 - frame[0], r[3] as i32 - frame[1]]).collect()
        };
        let p = if region == 0 { core::ptr::null() } else { rects.as_ptr() };
        unsafe { crate::VeilUserShape(hwnd, p, rects.len() as u32) };
    }
    if redraw != 0 {
        crate::paint::invalidate(hwnd, None, true);
    }
    1
}

/// A copy of it into `region`. ERROR (0) if it has none.
#[no_mangle]
pub extern "system" fn GetWindowRgn(hwnd: Hwnd, region: u64) -> i32 {
    match state().get(hwnd).map_or(0, |w| w.region) {
        0 => 0,
        r => unsafe { crate::CombineRgn(region, r, 0, 5) }, // RGN_COPY
    }
}

#[no_mangle]
pub extern "system" fn GetWindowRgnBox(hwnd: Hwnd, out: *mut [i32; 4]) -> i32 {
    match state().get(hwnd).map_or(0, |w| w.region) {
        0 => 0,
        r => unsafe { crate::GetRgnBox(r, out) },
    }
}
