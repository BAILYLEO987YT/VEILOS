//! Functions programs link to that VEILOS doesn't do: global hot keys,
//! DDE, touch and pens, shared input, icons in files, themes. Each fails,
//! saying its name in the debug output unless failing is the whole answer.
//! And the desktop window manager's questions (dwmapi), some of which it can
//! answer.

use crate::{Bool, Hwnd};

#[link(name = "kernel32", kind = "raw-dylib")]
unsafe extern "system" {
    fn OutputDebugStringA(text: *const u8);
    fn SetLastError(code: u32);
}

const ERROR_CALL_NOT_IMPLEMENTED: u32 = 120;

/// `Name -> what it answers` for each.
macro_rules! missing {
    ($($name:ident -> $answer:expr),* $(,)?) => {
        $(
            #[no_mangle]
            pub extern "system" fn $name() -> i64 {
                unsafe {
                    OutputDebugStringA(concat!("[USER32] ", stringify!($name), " isn't implemented yet\n\0").as_ptr());
                    SetLastError(ERROR_CALL_NOT_IMPLEMENTED);
                }
                $answer
            }
        )*
    };
}

missing! {
    // DDE: DdeInitializeW answers an error (DMLERR_SYS_ERROR).
    DdeInitializeW -> 0x400F, DdeUninitialize -> 0, DdeGetLastError -> 0x400F, DdeConnect -> 0, DdeDisconnect -> 0,
    DdeClientTransaction -> 0, DdeCreateStringHandleW -> 0, DdeFreeStringHandle -> 0, DdeAbandonTransaction -> 0,
    // Input a program makes up, and hot keys.
    SendInput -> 0, keybd_event -> 0, RegisterHotKey -> 0, UnregisterHotKey -> 0, AttachThreadInput -> 0,
    // Touch and pens.
    CloseTouchInputHandle -> 0, GetPointerDevice -> 0, GetPointerInfo -> 0, GetPointerInputTransform -> 0, GetPointerPenInfo -> 0, GetPointerType -> 0, RegisterPointerDeviceNotifications -> 0,
    CloseGestureInfoHandle -> 0, GetGestureInfo -> 0, SetGestureConfig -> 0,
    // Windows.
    PrintWindow -> 0, SetWindowDisplayAffinity -> 0, FlashWindowEx -> 0,
    IsWindowArranged -> 0, ArrangeIconicWindows -> 0, RegisterShellHookWindow -> 0, DeregisterShellHookWindow -> 0,
    // Restarting or signing out from a program.
    ExitWindowsEx -> 0,
    GetScrollBarInfo -> 0,
    // Where a popup window would go.
    CalculatePopupWindowPosition -> 0,
    // Icons in files: how many it got.
    PrivateExtractIconsW -> 0,
}

/// WDA_NONE: any window can be captured.
#[no_mangle]
pub unsafe extern "system" fn GetWindowDisplayAffinity(hwnd: Hwnd, out: *mut u32) -> Bool {
    if out.is_null() || crate::window::IsWindow(hwnd) == 0 {
        return 0;
    }
    unsafe { *out = 0 };
    1
}

/// No program's messages are kept from another's windows for its integrity
/// level, so there's nothing to let through (1) or put back (0). Keeping one
/// out (2) can't be done. `status` is { size, what the filter did: nothing }.
#[no_mangle]
pub unsafe extern "system" fn ChangeWindowMessageFilterEx(hwnd: Hwnd, _msg: u32, action: u32, status: *mut [u32; 2]) -> Bool {
    const ERROR_INVALID_PARAMETER: u32 = 87;
    const ERROR_NOT_SUPPORTED: u32 = 50;
    const ERROR_INVALID_WINDOW_HANDLE: u32 = 1400;
    let why = if crate::window::IsWindow(hwnd) == 0 {
        ERROR_INVALID_WINDOW_HANDLE
    } else if action > 2 || !status.is_null() && unsafe { (*status)[0] } != 8 {
        ERROR_INVALID_PARAMETER
    } else if action == 2 {
        ERROR_NOT_SUPPORTED
    } else {
        if !status.is_null() {
            unsafe { (*status)[1] = 0 };
        }
        return 1;
    };
    unsafe { SetLastError(why) };
    0
}

/// Every window is drawn at 96 dots an inch (GetDpiForWindow), so a point is
/// the same both ways.
#[no_mangle]
pub unsafe extern "system" fn PhysicalToLogicalPointForPerMonitorDPI(hwnd: Hwnd, point: *mut [i32; 2]) -> Bool {
    (!point.is_null() && (hwnd == 0 || crate::window::IsWindow(hwnd) != 0)) as Bool
}

#[no_mangle]
pub unsafe extern "system" fn PhysicalToLogicalPoint(hwnd: Hwnd, point: *mut [i32; 2]) -> Bool {
    unsafe { PhysicalToLogicalPointForPerMonitorDPI(hwnd, point) }
}

/// Nobody waits for a program to be ready for its first message: it's taken
/// to be.
#[no_mangle]
pub extern "system" fn WaitForInputIdle(_process: u64, _ms: u32) -> u32 {
    0
}

/// There are no windows within windows of the old kind (MDI): their frames
/// and documents are windows like the others, and no keys belong to them.
#[no_mangle]
pub extern "system" fn DefFrameProcW(hwnd: Hwnd, _client: Hwnd, msg: u32, wp: u64, lp: i64) -> i64 {
    crate::message::DefWindowProcW(hwnd, msg, wp, lp)
}

#[no_mangle]
pub extern "system" fn DefMDIChildProcW(hwnd: Hwnd, msg: u32, wp: u64, lp: i64) -> i64 {
    crate::message::DefWindowProcW(hwnd, msg, wp, lp)
}

#[no_mangle]
pub extern "system" fn TranslateMDISysAccel(_client: Hwnd, _msg: *const u8) -> Bool {
    0
}

// -----| dwmapi |-----

const E_NOTIMPL: i32 = 0x8000_4001u32 as i32;
const E_INVALIDARG: i32 = 0x8007_0057u32 as i32;
const E_HANDLE: i32 = 0x8007_0006u32 as i32;

/// The desktop puts every window on the screen itself.
#[no_mangle]
pub unsafe extern "system" fn DwmIsCompositionEnabled(out: *mut Bool) -> i32 {
    if out.is_null() {
        return E_INVALIDARG;
    }
    unsafe { *out = 1 };
    0
}

#[no_mangle]
pub unsafe extern "system" fn DwmGetWindowAttribute(hwnd: Hwnd, what: u32, out: *mut u8, size: u32) -> i32 {
    const CAPTION_BUTTON_BOUNDS: u32 = 5;
    const EXTENDED_FRAME_BOUNDS: u32 = 9;
    const CLOAKED: u32 = 14;
    if out.is_null() {
        return E_INVALIDARG;
    }
    if crate::window::IsWindow(hwnd) == 0 {
        return E_HANDLE;
    }
    match (what, size) {
        // Its shadow isn't part of a window here, so its bounds are its own.
        (EXTENDED_FRAME_BOUNDS, 16..) => {
            crate::window::GetWindowRect(hwnd, out as *mut [i32; 4]);
            0
        }
        (CLOAKED, 4..) => {
            unsafe { *(out as *mut u32) = 0 };
            0
        }
        (CAPTION_BUTTON_BOUNDS, _) => E_NOTIMPL,
        _ => E_INVALIDARG,
    }
}

/// The colour windows' frames have, 0xAARRGGBB.
#[no_mangle]
pub unsafe extern "system" fn DwmGetColorizationColor(color: *mut u32, opaque: *mut Bool) -> i32 {
    if color.is_null() || opaque.is_null() {
        return E_INVALIDARG;
    }
    const COLOR_ACTIVECAPTION: i32 = 2;
    let c = crate::paint::GetSysColor(COLOR_ACTIVECAPTION);
    unsafe {
        *color = 0xFF00_0000 | (c & 0xFF) << 16 | c & 0xFF00 | c >> 16 & 0xFF;
        *opaque = 1;
    }
    0
}

/// None of the attributes (dark frames, corners, cloaking) can be set.
#[no_mangle]
pub extern "system" fn DwmSetWindowAttribute(_hwnd: Hwnd, _what: u32, _value: *const u8, _size: u32) -> i32 {
    E_INVALIDARG
}

/// The frame behind the window's own picture: with margins of -1, behind all
/// of it, so its pixels' alpha decides what of the desktop shows through (the
/// browsers' menus and bubbles). A frame reaching only some way in isn't done.
#[no_mangle]
pub unsafe extern "system" fn DwmExtendFrameIntoClientArea(hwnd: Hwnd, margins: *const [i32; 4]) -> i32 {
    if margins.is_null() {
        return E_INVALIDARG;
    }
    let m = unsafe { *margins };
    if !crate::state().get(hwnd).is_some_and(|w| w.kernel) {
        return E_HANDLE;
    }
    let glass = m.iter().any(|&v| v < 0);
    if !glass && m != [0; 4] {
        return E_NOTIMPL;
    }
    crate::layered::set_glass(hwnd, glass);
    0
}

#[no_mangle]
pub extern "system" fn DwmGetCompositionTimingInfo(_hwnd: Hwnd, _info: *mut u8) -> i32 {
    E_NOTIMPL
}

/// It has no part of the frame to handle messages for.
#[no_mangle]
pub extern "system" fn DwmDefWindowProc(_hwnd: Hwnd, _msg: u32, _wp: u64, _lp: i64, _result: *mut i64) -> Bool {
    0
}

// -----| uxtheme: no visual styles, so programs draw the classic way |-----

macro_rules! no_theme {
    ($($name:ident -> $answer:expr),* $(,)?) => {
        $(
            #[no_mangle]
            pub extern "system" fn $name() -> i32 {
                $answer
            }
        )*
    };
}

no_theme! {
    IsAppThemed -> 0, IsThemeActive -> 0,
    // Of a theme, which none can have open; or giving a window one.
    CloseThemeData -> E_HANDLE, DrawThemeBackground -> E_HANDLE, DrawThemeBackgroundEx -> E_HANDLE, GetThemeBackgroundContentRect -> E_HANDLE,
    GetThemePartSize -> E_HANDLE, SetWindowTheme -> E_HANDLE,
}

#[no_mangle]
pub extern "system" fn OpenThemeData(_hwnd: Hwnd, _classes: *const u16) -> u64 {
    const E_PROP_ID_UNSUPPORTED: u32 = 0x8007_0490;
    unsafe { SetLastError(E_PROP_ID_UNSUPPORTED) };
    0
}

#[no_mangle]
pub extern "system" fn OpenThemeDataForDpi(hwnd: Hwnd, classes: *const u16, _dpi: u32) -> u64 {
    OpenThemeData(hwnd, classes)
}

/// Text in a theme's font: of a theme, which none can have open.
#[no_mangle]
pub extern "system" fn DrawThemeTextEx() -> i32 {
    E_HANDLE
}

// Drawing into a buffer first: programs draw to the window itself when they
// can't have one (a null buffer).

#[no_mangle]
pub extern "system" fn BufferedPaintInit() -> i32 {
    0
}

#[no_mangle]
pub extern "system" fn BufferedPaintUnInit() -> i32 {
    0
}

#[no_mangle]
pub unsafe extern "system" fn BeginBufferedPaint(_hdc: u64, _target: *const [i32; 4], _format: u32, _params: *const u8, out: *mut u64) -> u64 {
    if !out.is_null() {
        unsafe { *out = 0 };
    }
    unsafe { SetLastError(ERROR_CALL_NOT_IMPLEMENTED) };
    0
}

#[no_mangle]
pub extern "system" fn EndBufferedPaint(_buffer: u64, _update: Bool) -> i32 {
    E_INVALIDARG
}

#[no_mangle]
pub extern "system" fn BufferedPaintSetAlpha(_buffer: u64, _rect: *const [i32; 4], _alpha: u8) -> i32 {
    E_INVALIDARG
}

/// Nor does anything fade from one look to the next.
#[no_mangle]
pub unsafe extern "system" fn BeginBufferedAnimation(_hwnd: Hwnd, _hdc: u64, _target: *const [i32; 4], _format: u32, _paint: *const u8, _animation: *const u8, from: *mut u64, to: *mut u64) -> u64 {
    for out in [from, to] {
        if !out.is_null() {
            unsafe { *out = 0 };
        }
    }
    0
}

#[no_mangle]
pub extern "system" fn EndBufferedAnimation(_buffer: u64, _update: Bool) -> i32 {
    E_INVALIDARG
}

#[no_mangle]
pub extern "system" fn BufferedPaintRenderAnimation(_hwnd: Hwnd, _hdc: u64) -> Bool {
    0
}

#[no_mangle]
pub extern "system" fn BufferedPaintStopAllAnimations(_hwnd: Hwnd) -> i32 {
    0
}
