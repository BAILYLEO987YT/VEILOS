//! W39: a window that stops responding. It answers its messages until it's
//! clicked; then it spins forever, taking no more messages and keeping a
//! CPU busy: the Task Manager shows it "Not responding" with its CPU, its
//! title says "(Not responding)", closing it asks End now or Wait, and End
//! task ends it.

#![no_std]
#![no_main]

extern crate alloc;

#[path = "../../../dllrt.rs"]
#[allow(dead_code)]
mod dllrt;

use alloc::vec::Vec;

#[link(name = "kernel32", kind = "raw-dylib")]
unsafe extern "system" {
    fn GetStdHandle(which: u32) -> u64;
    fn WriteFile(h: u64, buf: *const u8, len: u32, written: *mut u32, ov: usize) -> i32;
    fn GetModuleHandleW(name: *const u16) -> u64;
    fn ExitProcess(code: u32) -> !;
}

#[repr(C)]
struct WndClassW {
    style: u32,
    proc_: usize,
    cls_extra: i32,
    wnd_extra: i32,
    instance: u64,
    icon: u64,
    cursor: u64,
    background: u64,
    menu: *const u16,
    class: *const u16,
}

#[repr(C)]
struct Msg {
    hwnd: u64,
    message: u32,
    wparam: u64,
    lparam: i64,
    time: u32,
    pt: [i32; 2],
    private: u32,
}

#[link(name = "user32", kind = "raw-dylib")]
unsafe extern "system" {
    fn RegisterClassW(c: *const WndClassW) -> u16;
    fn CreateWindowExW(ex: u32, class: *const u16, title: *const u16, style: u32, x: i32, y: i32, w: i32, h: i32,
        parent: u64, menu: u64, inst: u64, param: usize) -> u64;
    fn ShowWindow(h: u64, cmd: i32) -> i32;
    fn GetMessageW(m: *mut Msg, h: u64, min: u32, max: u32) -> i32;
    fn TranslateMessage(m: *const Msg) -> i32;
    fn DispatchMessageW(m: *const Msg) -> i64;
    fn DefWindowProcW(h: u64, m: u32, w: u64, l: i64) -> i64;
    fn PostQuitMessage(code: i32);
}

fn say(s: &str) {
    let mut n = 0u32;
    unsafe {
        WriteFile(GetStdHandle(-11i32 as u32), s.as_ptr(), s.len() as u32, &mut n, 0);
        WriteFile(GetStdHandle(-11i32 as u32), b"\r\n".as_ptr(), 2, &mut n, 0);
    }
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(core::iter::once(0)).collect()
}

unsafe extern "system" fn proc_(h: u64, m: u32, w: u64, l: i64) -> i64 {
    const WM_DESTROY: u32 = 0x0002;
    const WM_LBUTTONDOWN: u32 = 0x0201;
    match m {
        WM_LBUTTONDOWN => {
            say("hang1: clicked: spinning now, no more messages");
            let mut x: u64 = 0;
            loop {
                x = x.wrapping_add(1);
                core::hint::black_box(x);
            }
        }
        WM_DESTROY => {
            say("hang1: closed normally");
            unsafe { PostQuitMessage(0) };
            0
        }
        _ => unsafe { DefWindowProcW(h, m, w, l) },
    }
}

#[no_mangle]
pub extern "system" fn start() -> ! {
    let inst = unsafe { GetModuleHandleW(core::ptr::null()) };
    let class = wide("Hang1Class");
    let title = wide("Hang test (click to hang)");
    let wc = WndClassW {
        style: 0, proc_: proc_ as usize, cls_extra: 0, wnd_extra: 0, instance: inst, icon: 0, cursor: 0,
        background: 6, menu: core::ptr::null(), class: class.as_ptr(),
    };
    unsafe { RegisterClassW(&wc) };
    // WS_OVERLAPPEDWINDOW
    let h = unsafe { CreateWindowExW(0, class.as_ptr(), title.as_ptr(), 0x00CF_0000, 200, 200, 360, 200, 0, 0, inst, 0) };
    unsafe { ShowWindow(h, 1) };
    say("hang1: window up; click it to make it hang");
    let mut m = Msg { hwnd: 0, message: 0, wparam: 0, lparam: 0, time: 0, pt: [0, 0], private: 0 };
    while unsafe { GetMessageW(&mut m, 0, 0, 0) } > 0 {
        unsafe {
            TranslateMessage(&m);
            DispatchMessageW(&m);
        }
    }
    unsafe { ExitProcess(0) }
}
