//! The keyboard: each thread's view of the keys (GetKeyState, from the
//! messages it has read), the live state (GetAsyncKeyState, the kernel's),
//! virtual-key translations, and the caret.

use nt_abi::Msg;

use crate::dllrt::Lock;
use crate::{state, Bool, Hwnd};

/// The keys as of the last message read: bit 7 down, bit 0 toggled.
static KEYS: Lock<[u8; 256]> = Lock::new([0; 256]);

const VK_LBUTTON: usize = 0x01;
const VK_RBUTTON: usize = 0x02;
const VK_SHIFT: usize = 0x10;
const VK_CONTROL: usize = 0x11;
const VK_MENU: usize = 0x12;

/// A message was read: keep the key state it implies.
pub fn track(m: &Msg) {
    let down = match m.message {
        0x0100 | 0x0104 => true,  // WM_KEYDOWN, WM_SYSKEYDOWN
        0x0101 | 0x0105 => false, // WM_KEYUP, WM_SYSKEYUP
        0x0201 | 0x0202 => return set(VK_LBUTTON, m.message == 0x0201),
        0x0204 | 0x0205 => return set(VK_RBUTTON, m.message == 0x0204),
        _ => return,
    };
    let vk = m.wparam as usize & 0xFF;
    set(vk, down);
    // The left or right Shift, Ctrl or Alt.
    let (scan, ext) = ((m.lparam >> 16) & 0xFF, (m.lparam >> 24) & 1 != 0);
    let side = match vk {
        VK_SHIFT => Some(if scan == 0x36 { 0xA1 } else { 0xA0 }),
        VK_CONTROL => Some(if ext { 0xA3 } else { 0xA2 }),
        VK_MENU => Some(if ext { 0xA5 } else { 0xA4 }),
        _ => None,
    };
    if let Some(s) = side {
        set(s, down);
    }
}

fn set(vk: usize, down: bool) {
    let mut k = KEYS.lock();
    let old = k[vk];
    let toggled = if down && old & 0x80 == 0 { (old ^ 1) & 1 } else { old & 1 };
    k[vk] = toggled | if down { 0x80 } else { 0 };
}

#[no_mangle]
pub extern "system" fn GetKeyState(vk: i32) -> i16 {
    let k = KEYS.lock()[vk as usize & 0xFF];
    (if k & 0x80 != 0 { 0x8000u16 as i16 } else { 0 }) | (k & 1) as i16
}

#[no_mangle]
pub unsafe extern "system" fn GetKeyboardState(out: *mut u8) -> Bool {
    if out.is_null() {
        return 0;
    }
    let k = KEYS.lock();
    unsafe { core::ptr::copy_nonoverlapping(k.as_ptr(), out, 256) };
    1
}

#[no_mangle]
pub unsafe extern "system" fn SetKeyboardState(keys: *const u8) -> Bool {
    if keys.is_null() {
        return 0;
    }
    let mut k = KEYS.lock();
    unsafe { core::ptr::copy_nonoverlapping(keys, k.as_mut_ptr(), 256) };
    1
}

/// The key's state right now (the kernel's).
#[no_mangle]
pub extern "system" fn GetAsyncKeyState(vk: i32) -> i16 {
    let mut v = [0i32; 2];
    unsafe { crate::VeilUserQuery(2 | ((vk as u32 & 0xFF) << 8), &mut v) };
    if v[0] != 0 { 0x8000u16 as i16 } else { 0 }
}

// -----| the keyboard layout (the kernel's: sys::keyboard_layout) |-----

use nt_abi::kbd::{query, LAYOUTS};

fn ask(what: u32) -> [i32; 2] {
    let mut v = [0i32; 2];
    unsafe { crate::VeilUserQuery(what, &mut v) };
    v
}

/// An HKL as programs get it: a handle, sign-extended as Windows does
/// (Dvorak's F0020409 is FFFFFFFFF0020409 to a 64-bit program).
fn hkl(i: usize) -> u64 {
    LAYOUTS[i.min(LAYOUTS.len() - 1)].hkl as i32 as i64 as u64
}

/// The layout in use (an index into LAYOUTS).
fn active() -> usize {
    ask(query::ACTIVE)[0].max(0) as usize
}

/// MAPVK_VK_TO_VSC (0), MAPVK_VSC_TO_VK (1), MAPVK_VK_TO_CHAR (2),
/// MAPVK_VSC_TO_VK_EX (3), MAPVK_VK_TO_VSC_EX (4), with the layout in use
/// (on AZERTY, VK_A is the key left of Z).
#[no_mangle]
pub extern "system" fn MapVirtualKeyW(code: u32, kind: u32) -> u32 {
    if kind > 4 || code > 0xFFFF {
        return 0;
    }
    ask(query::MAP_VK | kind << 8 | code << 16)[0] as u32
}

/// With the layout in use, whichever is given.
#[no_mangle]
pub extern "system" fn MapVirtualKeyExW(code: u32, kind: u32, _layout: u64) -> u32 {
    MapVirtualKeyW(code, kind)
}

#[no_mangle]
pub extern "system" fn MapVirtualKeyA(code: u32, kind: u32) -> u32 {
    MapVirtualKeyW(code, kind)
}

/// Keys with names, by scan code (US English, whatever the layout).
const NAMES: [(u32, &str); 51] = [
    (0x01, "Esc"), (0x0E, "Backspace"), (0x0F, "Tab"), (0x1C, "Enter"), (0x1D, "Ctrl"), (0x2A, "Shift"), (0x36, "Right Shift"),
    (0x37, "Num *"), (0x38, "Alt"), (0x39, "Space"), (0x3A, "Caps Lock"), (0x3B, "F1"), (0x3C, "F2"), (0x3D, "F3"), (0x3E, "F4"),
    (0x3F, "F5"), (0x40, "F6"), (0x41, "F7"), (0x42, "F8"), (0x43, "F9"), (0x44, "F10"), (0x45, "Pause"), (0x46, "Scroll Lock"),
    (0x47, "Num 7"), (0x48, "Num 8"), (0x49, "Num 9"), (0x4A, "Num -"), (0x4B, "Num 4"), (0x4C, "Num 5"), (0x4D, "Num 6"),
    (0x4E, "Num +"), (0x4F, "Num 1"), (0x50, "Num 2"), (0x51, "Num 3"), (0x52, "Num 0"), (0x53, "Num Del"), (0x54, "Sys Req"),
    (0x57, "F11"), (0x58, "F12"), (0x7C, "F13"), (0x7D, "F14"), (0x7E, "F15"), (0x7F, "F16"), (0x80, "F17"), (0x81, "F18"),
    (0x82, "F19"), (0x83, "F20"), (0x84, "F21"), (0x85, "F22"), (0x86, "F23"), (0x87, "F24"),
];
/// The same, for extended keys.
const EXTENDED: [(u32, &str); 20] = [
    (0x1C, "Num Enter"), (0x1D, "Right Ctrl"), (0x35, "Num /"), (0x37, "Prnt Scrn"), (0x38, "Right Alt"), (0x45, "Num Lock"),
    (0x46, "Break"), (0x47, "Home"), (0x48, "Up"), (0x49, "Page Up"), (0x4B, "Left"), (0x4D, "Right"), (0x4F, "End"), (0x50, "Down"),
    (0x51, "Page Down"), (0x52, "Insert"), (0x53, "Delete"), (0x5B, "Left Windows"), (0x5C, "Right Windows"), (0x5D, "Application"),
];

/// The name of the key a WM_KEYDOWN's `lparam` is about.
fn key_name(lparam: i32) -> Option<alloc::vec::Vec<u16>> {
    let (mut scan, mut extended) = (lparam as u32 >> 16 & 0xFF, lparam & 1 << 24 != 0);
    // "Don't care" which of two: Shift, Ctrl and Alt.
    if lparam & 1 << 25 != 0 {
        match scan {
            0x36 => scan = 0x2A,
            0x1D | 0x38 => extended = false,
            _ => {}
        }
    }
    if extended {
        return EXTENDED.iter().find(|k| k.0 == scan).map(|k| k.1.encode_utf16().collect());
    }
    if let Some(k) = NAMES.iter().find(|k| k.0 == scan) {
        return Some(k.1.encode_utf16().collect());
    }
    // One that types: what it types, by the layout in use.
    let vk = MapVirtualKeyW(scan, 1);
    match if vk == 0 { 0 } else { MapVirtualKeyW(vk, 2) as u16 } {
        0 => None,
        c => Some(alloc::vec![c]),
    }
}

/// How long it is: cut to what fits in `cap` with its NUL.
#[no_mangle]
pub unsafe extern "system" fn GetKeyNameTextW(lparam: i32, out: *mut u16, cap: i32) -> i32 {
    match key_name(lparam) {
        Some(name) if !out.is_null() && cap > 0 => unsafe { crate::copy_out(&name, out, cap as usize) as i32 },
        _ => {
            crate::set_error(87); // ERROR_INVALID_PARAMETER
            0
        }
    }
}

#[no_mangle]
pub unsafe extern "system" fn GetKeyNameTextA(lparam: i32, out: *mut u8, cap: i32) -> i32 {
    match key_name(lparam) {
        Some(name) if !out.is_null() && cap > 0 => unsafe { crate::copy_out(&crate::to_ansi(&name), out, cap as usize) as i32 },
        _ => {
            crate::set_error(87);
            0
        }
    }
}

/// The key and shift state that type `ch` in the layout in use: low byte
/// the virtual key, high byte 1 Shift, 2 Ctrl, 4 Alt (AltGr is 6). -1 if
/// no key does.
#[no_mangle]
pub extern "system" fn VkKeyScanW(ch: u16) -> i16 {
    ask(query::VK_SCAN | (ch as u32) << 8)[0] as i16
}

/// `ch` in the ANSI code page, which is UTF-8 (kernel32's GetACP): a byte
/// past 7F is part of a character, not one.
#[no_mangle]
pub extern "system" fn VkKeyScanA(ch: u8) -> i16 {
    if ch > 0x7F {
        return -1;
    }
    VkKeyScanW(ch as u16)
}

/// The dead key ToUnicode was last given, waiting for the letter it goes on.
static DEAD: Lock<Option<char>> = Lock::new(None);

/// What `vk` types with the keys in `keys` down, in `layout`: how many UTF-16
/// units went to `out`; -1 for a dead key (its own character in `out`).
#[no_mangle]
pub unsafe extern "system" fn ToUnicodeEx(vk: u32, scan: u32, keys: *const u8, out: *mut u16, size: i32, flags: u32, layout: u64) -> i32 {
    const KEEP_STATE: u32 = 4;
    if keys.is_null() || out.is_null() || size <= 0 || vk > 0xFF || scan & 0x8000 != 0 {
        return 0; // (A key let go types nothing.)
    }
    let key = |k: usize| unsafe { *keys.add(k) };
    let down = |k: usize| key(k) & 0x80 != 0;
    let shift = down(VK_SHIFT) || down(0xA0) || down(0xA1);
    let ctrl = down(VK_CONTROL) || down(0xA2) || down(0xA3);
    let alt = down(VK_MENU) || down(0xA4) || down(0xA5);
    let caps = key(0x14) & 1 != 0;
    let i = nt_abi::kbd::by_hkl(layout as u32).unwrap_or_else(active);
    let altgr = ctrl && alt;
    if altgr && !LAYOUTS[i.min(LAYOUTS.len() - 1)].altgr {
        return 0;
    }
    let (ch, dead) = match vk {
        // The numeric keypad: the same everywhere.
        0x60..=0x69 => (b'0' as u32 + vk - 0x60, false),
        0x6A | 0x6B | 0x6D | 0x6F => (b"*+,-./"[vk as usize - 0x6A] as u32, false),
        // Ctrl alone types control characters.
        0x08 if ctrl && !alt => (0x7F, false),
        0x0D if ctrl && !alt => (0x0A, false),
        _ => {
            let state = if shift { query::SHIFT } else { 0 } | if altgr { query::ALTGR } else { 0 } | if caps { query::CAPS } else { 0 };
            let [ch, dead] = ask(query::CHAR | vk << 8 | state << 16 | (i as u32) << 24);
            match char::from_u32(ch as u32) {
                Some(c) if ctrl && !alt => match c.to_ascii_uppercase() {
                    c @ ('A'..='Z' | '[' | '\\' | ']') => (c as u32 & 0x1F, false),
                    ' ' => (0x20, false),
                    _ => (0, false),
                },
                _ => (ch as u32, dead != 0),
            }
        }
    };
    let Some(ch) = char::from_u32(ch).filter(|&c| c != '\0') else { return 0 };
    let mut waiting = DEAD.lock();
    let before = *waiting;
    if flags & KEEP_STATE == 0 {
        *waiting = if dead && before.is_none() { Some(ch) } else { None };
    }
    let (first, second) = match before {
        None => (ch, None),
        Some(d) if ch == ' ' && !dead => (d, None),
        Some(d) => match nt_abi::kbd::combine(d, ch) {
            Some(c) if !dead => (c, None),
            _ if ch.is_control() => (ch, None),
            _ => (d, Some(ch)),
        },
    };
    unsafe { *out = first as u16 };
    match second {
        Some(c) if size > 1 => {
            unsafe { *out.add(1) = c as u16 };
            2
        }
        _ if dead && before.is_none() => -1,
        _ => 1,
    }
}

#[no_mangle]
pub unsafe extern "system" fn ToUnicode(vk: u32, scan: u32, keys: *const u8, out: *mut u16, size: i32, flags: u32) -> i32 {
    unsafe { ToUnicodeEx(vk, scan, keys, out, size, flags, 0) }
}

#[no_mangle]
pub extern "system" fn GetKeyboardLayout(_tid: u32) -> u64 {
    hkl(active())
}

/// The user's layouts (Win+Space goes round them), as their HKLs.
#[no_mangle]
pub unsafe extern "system" fn GetKeyboardLayoutList(n: i32, out: *mut u64) -> i32 {
    let count = ask(query::LIST)[1].max(0);
    if n <= 0 || out.is_null() {
        return count;
    }
    let mut put = 0;
    for at in 0..count.min(n) {
        let i = ask(query::LIST | (at as u32) << 8)[0];
        if i < 0 {
            break;
        }
        unsafe { *out.add(put as usize) = hkl(i as usize) };
        put += 1;
    }
    put
}

/// The layout in use's KLID ("00000407").
#[no_mangle]
pub unsafe extern "system" fn GetKeyboardLayoutNameW(out: *mut u16) -> Bool {
    if out.is_null() {
        return 0;
    }
    let klid = LAYOUTS[active().min(LAYOUTS.len() - 1)].klid;
    for (j, b) in klid.bytes().chain(core::iter::once(0)).enumerate() {
        unsafe { *out.add(j) = b as u16 };
    }
    1
}

#[no_mangle]
pub unsafe extern "system" fn GetKeyboardLayoutNameA(out: *mut u8) -> Bool {
    if out.is_null() {
        return 0;
    }
    let klid = LAYOUTS[active().min(LAYOUTS.len() - 1)].klid;
    for (j, b) in klid.bytes().chain(core::iter::once(0)).enumerate() {
        unsafe { *out.add(j) = b };
    }
    1
}

/// On Windows a thread can use a layout of its own; VEILOS has one for
/// the whole session, chosen by the user (Win+Space, Settings), which a
/// program doesn't change for everyone: the one in use stays, and is
/// what this answers (Windows answers the one that was in use).
#[no_mangle]
pub extern "system" fn ActivateKeyboardLayout(_hkl: u64, _flags: u32) -> u64 {
    hkl(active())
}

#[no_mangle]
pub extern "system" fn GetKeyboardType(which: i32) -> i32 {
    match which {
        0 => 4,  // enhanced 101/102-key
        2 => 12, // function keys
        _ => 0,
    }
}

// -----| the caret |-----

struct Caret {
    hwnd: Hwnd,
    w: i32,
    h: i32,
    x: i32,
    y: i32,
    /// ShowCaret count minus HideCaret count (shown when > 0).
    shown: i32,
    /// Drawn (inverted) on the window now.
    drawn: bool,
}

static CARET: Lock<Option<Caret>> = Lock::new(None);

/// Invert the caret's rectangle in its window.
fn invert(c: &Caret) {
    let hdc = crate::paint::GetDC(c.hwnd);
    unsafe { crate::PatBlt(hdc, c.x, c.y, c.w, c.h, 0x0055_0009) };
    crate::paint::ReleaseDC(c.hwnd, hdc);
}

fn redraw(want: bool) {
    let mut g = CARET.lock();
    let Some(c) = g.as_mut() else { return };
    if c.drawn != want {
        c.drawn = want;
        invert(c);
    }
}

fn update() {
    let want = CARET.lock().as_ref().is_some_and(|c| c.shown > 0);
    redraw(want);
}

#[no_mangle]
pub extern "system" fn CreateCaret(hwnd: Hwnd, _bitmap: u64, w: i32, h: i32) -> Bool {
    DestroyCaret();
    if state().get(hwnd).is_none() {
        return 0;
    }
    *CARET.lock() = Some(Caret { hwnd, w: if w == 0 { 1 } else { w }, h: if h == 0 { 16 } else { h }, x: 0, y: 0, shown: 0, drawn: false });
    caret_event(EVENT_OBJECT_CREATE);
    1
}

const EVENT_OBJECT_CREATE: u32 = 0x8000;
const EVENT_OBJECT_DESTROY: u32 = 0x8001;
const EVENT_OBJECT_SHOW: u32 = 0x8002;
const EVENT_OBJECT_HIDE: u32 = 0x8003;
const EVENT_OBJECT_LOCATIONCHANGE: u32 = 0x800B;
const OBJID_CARET: i32 = -8;

/// Tells WinEvent hooks about the caret (accessibility tools, and programs
/// like Notepad that follow it).
fn caret_event(event: u32) {
    let hwnd = CARET.lock().as_ref().map_or(0, |c| c.hwnd);
    if hwnd != 0 {
        crate::message::win_event(event, hwnd, OBJID_CARET, 0);
    }
}

#[no_mangle]
pub extern "system" fn DestroyCaret() -> Bool {
    redraw(false);
    caret_event(EVENT_OBJECT_DESTROY);
    CARET.lock().take().is_some() as Bool
}

#[no_mangle]
pub extern "system" fn ShowCaret(hwnd: Hwnd) -> Bool {
    if let Some(c) = CARET.lock().as_mut().filter(|c| hwnd == 0 || c.hwnd == hwnd) {
        c.shown = (c.shown + 1).min(1);
    }
    update();
    caret_event(EVENT_OBJECT_SHOW);
    1
}

#[no_mangle]
pub extern "system" fn HideCaret(hwnd: Hwnd) -> Bool {
    if let Some(c) = CARET.lock().as_mut().filter(|c| hwnd == 0 || c.hwnd == hwnd) {
        c.shown -= 1;
    }
    update();
    caret_event(EVENT_OBJECT_HIDE);
    1
}

#[no_mangle]
pub extern "system" fn SetCaretPos(x: i32, y: i32) -> Bool {
    redraw(false);
    if let Some(c) = CARET.lock().as_mut() {
        c.x = x;
        c.y = y;
    }
    update();
    caret_event(EVENT_OBJECT_LOCATIONCHANGE);
    1
}

#[no_mangle]
pub extern "system" fn GetCaretPos(out: *mut [i32; 2]) -> Bool {
    let g = CARET.lock();
    match (g.as_ref(), out.is_null()) {
        (Some(c), false) => {
            unsafe { *out = [c.x, c.y] };
            1
        }
        _ => 0,
    }
}

#[no_mangle]
pub extern "system" fn GetCaretBlinkTime() -> u32 {
    530
}

#[no_mangle]
pub extern "system" fn SetCaretBlinkTime(_ms: u32) -> Bool {
    1
}

/// BeginPaint hides the caret of the window it paints (painting would
/// leave half an inversion), and EndPaint brings it back.
pub fn hide_caret_for_paint(hwnd: Hwnd) {
    if CARET.lock().as_ref().is_some_and(|c| c.hwnd == hwnd && c.drawn) {
        // Painting draws over it: it's gone without inverting back.
        if let Some(c) = CARET.lock().as_mut() {
            c.drawn = false;
        }
    }
}

pub fn show_caret_after_paint(hwnd: Hwnd) {
    if CARET.lock().as_ref().is_some_and(|c| c.hwnd == hwnd) {
        update();
    }
}

/// The layout with this name ("00000409"), if VEILOS has it: another program's
/// choice doesn't change the user's, so what's in use otherwise.
#[no_mangle]
pub unsafe extern "system" fn LoadKeyboardLayoutW(name: *const u16, _flags: u32) -> u64 {
    if name.is_null() {
        return 0;
    }
    let name = unsafe { crate::wstr(name) };
    let i = LAYOUTS.iter().position(|l| l.klid.encode_utf16().eq(name.iter().copied()));
    hkl(i.unwrap_or_else(active))
}
