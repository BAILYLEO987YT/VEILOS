//! W34: files dropped on a window (WM_DROPFILES). The window accepts files
//! (DragAcceptFiles) and lists, for the last drop, what DragQueryFileW and
//! DragQueryFileA say about each file and where DragQueryPoint says it was
//! dropped. A child control covers part of it: a drop there comes to the
//! window as well. N: stop accepting files (a drop does nothing); Y: accept
//! them again.

#![no_std]
#![no_main]

extern crate alloc;

#[path = "../../../dllrt.rs"]
#[allow(dead_code)]
mod dllrt;

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use dllrt::Lock;

type Hwnd = u64;

#[link(name = "kernel32", kind = "raw-dylib")]
unsafe extern "system" {
    fn GetModuleHandleW(name: *const u16) -> u64;
    fn ExitProcess(code: u32) -> !;
}

#[link(name = "user32", kind = "raw-dylib")]
unsafe extern "system" {
    fn RegisterClassW(class: *const WndClass) -> u16;
    fn CreateWindowExW(ex: u32, class: *const u16, title: *const u16, style: u32, x: i32, y: i32, w: i32, h: i32,
                       parent: Hwnd, menu: u64, inst: u64, param: u64) -> Hwnd;
    fn DefWindowProcW(hwnd: Hwnd, msg: u32, wp: u64, lp: i64) -> i64;
    fn GetMessageW(msg: *mut [u64; 6], hwnd: Hwnd, min: u32, max: u32) -> i32;
    fn TranslateMessage(msg: *const [u64; 6]) -> i32;
    fn DispatchMessageW(msg: *const [u64; 6]) -> i64;
    fn PostQuitMessage(code: i32);
    fn BeginPaint(hwnd: Hwnd, ps: *mut [u8; 72]) -> u64;
    fn EndPaint(hwnd: Hwnd, ps: *const [u8; 72]) -> i32;
    fn InvalidateRect(hwnd: Hwnd, rect: *const [i32; 4], erase: i32) -> i32;
    fn LoadCursorW(inst: u64, name: u64) -> u64;
}

#[link(name = "gdi32", kind = "raw-dylib")]
unsafe extern "system" {
    fn TextOutW(dc: u64, x: i32, y: i32, s: *const u16, n: i32) -> i32;
}

#[link(name = "shell32", kind = "raw-dylib")]
unsafe extern "system" {
    fn DragAcceptFiles(hwnd: Hwnd, accept: i32);
    fn DragQueryFileW(drop: u64, i: u32, out: *mut u16, cap: u32) -> u32;
    fn DragQueryFileA(drop: u64, i: u32, out: *mut u8, cap: u32) -> u32;
    fn DragQueryPoint(drop: u64, pt: *mut [i32; 2]) -> i32;
    fn DragFinish(drop: u64);
}

#[repr(C)]
struct WndClass {
    style: u32,
    proc_: unsafe extern "system" fn(Hwnd, u32, u64, i64) -> i64,
    cls_extra: i32,
    wnd_extra: i32,
    inst: u64,
    icon: u64,
    cursor: u64,
    background: u64,
    menu: *const u16,
    name: *const u16,
}

const WM_DESTROY: u32 = 0x0002;
const WM_PAINT: u32 = 0x000F;
const WM_CHAR: u32 = 0x0102;
const WM_DROPFILES: u32 = 0x0233;
const WS_OVERLAPPEDWINDOW: u32 = 0x00CF_0000;
const WS_VISIBLE: u32 = 0x1000_0000;
const WS_CHILD: u32 = 0x4000_0000;
const WS_BORDER: u32 = 0x0080_0000;
const COLOR_WINDOW: u64 = 5;
const IDC_ARROW: u64 = 32512;

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(core::iter::once(0)).collect()
}

/// What the window shows.
static LINES: Lock<Vec<String>> = Lock::new(Vec::new());
static DROPS: Lock<u32> = Lock::new(0);

fn set_lines(hwnd: Hwnd, lines: Vec<String>) {
    *LINES.lock() = lines;
    unsafe { InvalidateRect(hwnd, core::ptr::null(), 1) };
}

/// What each Drag* function says about the drop.
fn describe(drop: u64) -> Vec<String> {
    let n = {
        let mut d = DROPS.lock();
        *d += 1;
        *d
    };
    let count = unsafe { DragQueryFileW(drop, u32::MAX, core::ptr::null_mut(), 0) };
    let mut pt = [0i32; 2];
    let client = unsafe { DragQueryPoint(drop, &mut pt) };
    let mut lines = alloc::vec![
        format!("drop {}: {} file(s) at ({}, {}), client area: {}", n, count, pt[0], pt[1], client != 0),
    ];
    for i in 0..count {
        let len = unsafe { DragQueryFileW(drop, i, core::ptr::null_mut(), 0) };
        let mut buf = alloc::vec![0u16; len as usize + 1];
        let got = unsafe { DragQueryFileW(drop, i, buf.as_mut_ptr(), buf.len() as u32) };
        let name = String::from_utf16_lossy(&buf[..got as usize]);
        lines.push(format!("W[{}] len {} copied {}: {}", i, len, got, name));
    }
    if count > 0 {
        let len = unsafe { DragQueryFileA(drop, 0, core::ptr::null_mut(), 0) };
        let mut buf = alloc::vec![0u8; len as usize + 1];
        let got = unsafe { DragQueryFileA(drop, 0, buf.as_mut_ptr(), buf.len() as u32) };
        let name: String = buf[..got as usize].iter().map(|&b| b as char).collect();
        lines.push(format!("A[0] len {} copied {}: {}", len, got, name));
        // Cut to fit: 5 characters and a NUL.
        let mut small = [0u16; 6];
        let got = unsafe { DragQueryFileW(drop, 0, small.as_mut_ptr(), 6) };
        lines.push(format!("W[0] in 6: copied {}: {}", got, String::from_utf16_lossy(&small[..got as usize])));
    }
    lines.push(format!("past the end: {}", unsafe { DragQueryFileW(drop, count, core::ptr::null_mut(), 0) }));
    lines
}

unsafe extern "system" fn proc_(hwnd: Hwnd, msg: u32, wp: u64, lp: i64) -> i64 {
    match msg {
        WM_DROPFILES => {
            let lines = describe(wp);
            unsafe { DragFinish(wp) };
            set_lines(hwnd, lines);
            0
        }
        WM_CHAR => {
            match wp as u8 {
                b'n' | b'N' => {
                    unsafe { DragAcceptFiles(hwnd, 0) };
                    set_lines(hwnd, alloc::vec![String::from("not accepting files (Y: accept again)")]);
                }
                b'y' | b'Y' => {
                    unsafe { DragAcceptFiles(hwnd, 1) };
                    set_lines(hwnd, alloc::vec![String::from("accepting files again")]);
                }
                _ => {}
            }
            0
        }
        WM_PAINT => {
            let mut ps = [0u8; 72];
            let dc = unsafe { BeginPaint(hwnd, &mut ps) };
            for (i, line) in LINES.lock().iter().enumerate() {
                let w: Vec<u16> = line.encode_utf16().collect();
                unsafe { TextOutW(dc, 8, 8 + i as i32 * 18, w.as_ptr(), w.len() as i32) };
            }
            unsafe { EndPaint(hwnd, &ps) };
            0
        }
        WM_DESTROY => {
            unsafe { PostQuitMessage(0) };
            0
        }
        _ => unsafe { DefWindowProcW(hwnd, msg, wp, lp) },
    }
}

#[no_mangle]
pub extern "system" fn start() -> ! {
    let inst = unsafe { GetModuleHandleW(core::ptr::null()) };
    let class = wide("Drop1");
    let wc = WndClass {
        style: 0,
        proc_,
        cls_extra: 0,
        wnd_extra: 0,
        inst,
        icon: 0,
        cursor: unsafe { LoadCursorW(0, IDC_ARROW) },
        background: COLOR_WINDOW + 1,
        menu: core::ptr::null(),
        name: class.as_ptr(),
    };
    unsafe { RegisterClassW(&wc) };
    let title = wide("Drop files here");
    let hwnd = unsafe {
        CreateWindowExW(0, class.as_ptr(), title.as_ptr(), WS_OVERLAPPEDWINDOW | WS_VISIBLE, 120, 120, 560, 320, 0, 0, inst, 0)
    };
    let stat = wide("STATIC");
    let text = wide("A child control: a drop here goes to the window");
    unsafe { CreateWindowExW(0, stat.as_ptr(), text.as_ptr(), WS_CHILD | WS_VISIBLE | WS_BORDER, 8, 200, 400, 40, hwnd, 1, inst, 0) };
    unsafe { DragAcceptFiles(hwnd, 1) };
    set_lines(hwnd, alloc::vec![String::from("Drop files on this window (N: stop accepting them)")]);
    let mut msg = [0u64; 6];
    while unsafe { GetMessageW(&mut msg, 0, 0, 0) } > 0 {
        unsafe {
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
    unsafe { ExitProcess(0) }
}
