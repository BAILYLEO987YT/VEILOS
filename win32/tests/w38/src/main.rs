//! W38: the displays as a program sees them: the screen and virtual screen
//! (GetSystemMetrics), each monitor (EnumDisplayMonitors, GetMonitorInfoW),
//! which monitor a point is on (MonitorFromPoint), the work area
//! (SystemParametersInfoW), the current mode (EnumDisplaySettingsW).

#![no_std]
#![no_main]

extern crate alloc;

#[path = "../../../dllrt.rs"]
#[allow(dead_code)]
mod dllrt;

use alloc::format;
use alloc::string::String;

#[link(name = "kernel32", kind = "raw-dylib")]
unsafe extern "system" {
    fn GetStdHandle(which: u32) -> u64;
    fn WriteFile(h: u64, buf: *const u8, len: u32, written: *mut u32, ov: usize) -> i32;
    fn ExitProcess(code: u32) -> !;
}

#[link(name = "user32", kind = "raw-dylib")]
unsafe extern "system" {
    fn GetSystemMetrics(i: i32) -> i32;
    fn EnumDisplayMonitors(hdc: u64, clip: *const [i32; 4], proc: usize, lp: i64) -> i32;
    fn GetMonitorInfoW(mon: u64, out: *mut u8) -> i32;
    fn MonitorFromPoint(pt: i64, flags: u32) -> u64;
    fn SystemParametersInfoW(action: u32, p: u32, out: *mut u8, ini: u32) -> i32;
    fn EnumDisplaySettingsW(dev: *const u16, mode: u32, dm: *mut u8) -> i32;
}

fn say(s: &str) {
    let mut n = 0u32;
    unsafe {
        WriteFile(GetStdHandle(-11i32 as u32), s.as_ptr(), s.len() as u32, &mut n, 0);
        WriteFile(GetStdHandle(-11i32 as u32), b"\r\n".as_ptr(), 2, &mut n, 0);
    }
}

unsafe extern "system" fn each(mon: u64, _hdc: u64, r: *const [i32; 4], _lp: i64) -> i32 {
    // MONITORINFOEXW: cbSize, rcMonitor, rcWork, dwFlags, szDevice[32].
    let mut info = [0u8; 104];
    info[0..4].copy_from_slice(&104u32.to_le_bytes());
    let ok = unsafe { GetMonitorInfoW(mon, info.as_mut_ptr()) };
    let rect = |at: usize| -> [i32; 4] {
        let mut v = [0i32; 4];
        for (k, x) in v.iter_mut().enumerate() {
            let o = at + k * 4;
            *x = i32::from_le_bytes([info[o], info[o + 1], info[o + 2], info[o + 3]]);
        }
        v
    };
    let flags = u32::from_le_bytes([info[36], info[37], info[38], info[39]]);
    let mut name = String::new();
    for i in 0..32 {
        let c = u16::from_le_bytes([info[40 + i * 2], info[41 + i * 2]]);
        if c == 0 {
            break;
        }
        name.push(c as u8 as char);
    }
    let r = unsafe { *r };
    say(&format!("mon1: monitor {:X} {} enum {:?} monitor {:?} work {:?}{} (ok {})",
        mon, name, r, rect(4), rect(20), if flags & 1 != 0 { " primary" } else { "" }, ok));
    1
}

#[no_mangle]
pub extern "system" fn start() -> ! {
    let m = |i| unsafe { GetSystemMetrics(i) };
    say(&format!("mon1: screen {}x{}, virtual {},{} {}x{}, {} monitor(s), maximized {}x{}",
        m(0), m(1), m(76), m(77), m(78), m(79), m(80), m(61), m(62)));
    unsafe { EnumDisplayMonitors(0, core::ptr::null(), each as usize, 0) };
    for (x, y) in [(10, 10), (1100, 10), (5000, 10), (10, 5000)] {
        let pt = (x as u32 as i64) | ((y as i64) << 32);
        let near = unsafe { MonitorFromPoint(pt, 2) };
        let null = unsafe { MonitorFromPoint(pt, 0) };
        say(&format!("mon1: point ({}, {}) on {:X} (nearest), {:X} (or none)", x, y, near, null));
    }
    let mut wa = [0i32; 4];
    unsafe { SystemParametersInfoW(0x30, 0, wa.as_mut_ptr() as *mut u8, 0) };
    say(&format!("mon1: work area {:?}", wa));
    // DEVMODEW: dmPelsWidth at 172, dmPelsHeight at 176.
    let mut dm = [0u8; 220];
    dm[68..70].copy_from_slice(&220u16.to_le_bytes());
    let ok = unsafe { EnumDisplaySettingsW(core::ptr::null(), 0xFFFF_FFFF, dm.as_mut_ptr()) };
    let w = u32::from_le_bytes([dm[172], dm[173], dm[174], dm[175]]);
    let h = u32::from_le_bytes([dm[176], dm[177], dm[178], dm[179]]);
    say(&format!("mon1: current mode {}x{} (ok {})", w, h, ok));
    unsafe { ExitProcess(0) }
}
