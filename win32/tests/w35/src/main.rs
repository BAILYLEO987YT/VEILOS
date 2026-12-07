//! W35: what a program is told about the date, time and time zone.
//!
//! GetTimeZoneInformation (and which part of the year it is),
//! GetSystemTime against GetLocalTime, FileTimeToLocalFileTime, and the C
//! runtime: localtime with strftime's %Z and %z, mktime back to the same
//! time_t, _get_timezone. Each line is checked where it can be: "ok" or
//! "WRONG".

#![no_std]
#![no_main]

extern crate alloc;

#[path = "../../../dllrt.rs"]
#[allow(dead_code)]
mod dllrt;

use alloc::format;
use alloc::string::String;

#[repr(C)]
#[derive(Default, Clone, Copy)]
struct SystemTime { year: u16, month: u16, dow: u16, day: u16, hour: u16, minute: u16, second: u16, ms: u16 }

#[repr(C)]
struct Tzi {
    bias: i32,
    std_name: [u16; 32],
    std_date: SystemTime,
    std_bias: i32,
    dlt_name: [u16; 32],
    dlt_date: SystemTime,
    dlt_bias: i32,
}

#[repr(C)]
#[derive(Default, Clone, Copy)]
struct Tm { sec: i32, min: i32, hour: i32, mday: i32, mon: i32, year: i32, wday: i32, yday: i32, isdst: i32 }

#[link(name = "kernel32", kind = "raw-dylib")]
unsafe extern "system" {
    fn GetStdHandle(which: u32) -> u64;
    fn WriteFile(h: u64, buf: *const u8, len: u32, written: *mut u32, ov: usize) -> i32;
    fn ExitProcess(code: u32) -> !;
    fn GetTimeZoneInformation(info: *mut Tzi) -> u32;
    fn GetSystemTime(st: *mut SystemTime);
    fn GetLocalTime(st: *mut SystemTime);
    fn GetSystemTimeAsFileTime(ft: *mut u64);
    fn FileTimeToLocalFileTime(ft: *const u64, local: *mut u64) -> i32;
    fn SystemTimeToTzSpecificLocalTime(zone: *const Tzi, utc: *const SystemTime, local: *mut SystemTime) -> i32;
}

#[link(name = "ucrtbase", kind = "raw-dylib")]
unsafe extern "C" {
    fn _time64(t: *mut i64) -> i64;
    fn _localtime64_s(out: *mut Tm, t: *const i64) -> i32;
    fn _gmtime64_s(out: *mut Tm, t: *const i64) -> i32;
    fn _mktime64(tm: *mut Tm) -> i64;
    fn strftime(out: *mut u8, max: usize, fmt: *const u8, tm: *const Tm) -> usize;
    fn _get_timezone(v: *mut i32) -> i32;
}

fn say(s: &str) {
    let mut n = 0u32;
    unsafe {
        WriteFile(GetStdHandle(-11i32 as u32), s.as_ptr(), s.len() as u32, &mut n, 0);
        WriteFile(GetStdHandle(-11i32 as u32), b"\r\n".as_ptr(), 2, &mut n, 0);
    }
}

fn name(w: &[u16; 32]) -> String {
    char::decode_utf16(w.iter().copied().take_while(|&u| u != 0)).map(|c| c.unwrap_or('?')).collect()
}

fn st(t: &SystemTime) -> String {
    format!("{:04}-{:02}-{:02} {:02}:{:02}:{:02}", t.year, t.month, t.day, t.hour, t.minute, t.second)
}

fn minutes(t: &SystemTime) -> i64 {
    // Minutes since some day: enough to compare two times days apart.
    let days = t.year as i64 * 372 + t.month as i64 * 31 + t.day as i64;
    days * 1440 + t.hour as i64 * 60 + t.minute as i64
}

fn check(ok: bool) -> &'static str {
    if ok { "ok" } else { "WRONG" }
}

#[no_mangle]
pub extern "system" fn start() -> ! {
    let mut tzi: Tzi = unsafe { core::mem::zeroed() };
    let id = unsafe { GetTimeZoneInformation(&mut tzi) };
    let part = match id { 0 => "no daylight saving", 1 => "standard time", 2 => "daylight time", _ => "?" };
    say(&format!("tz1: zone {} / {}, bias {} min, daylight bias {} ({}, id {})",
        name(&tzi.std_name), name(&tzi.dlt_name), tzi.bias, tzi.dlt_bias, part, id));
    let bias_now = tzi.bias + if id == 2 { tzi.dlt_bias } else { tzi.std_bias };

    let (mut utc, mut local) = (SystemTime::default(), SystemTime::default());
    unsafe { GetSystemTime(&mut utc); GetLocalTime(&mut local); }
    let diff = minutes(&utc) - minutes(&local);
    say(&format!("tz1: system {} UTC, local {}: {} min apart, bias {}: {}",
        st(&utc), st(&local), diff, bias_now, check(diff == bias_now as i64)));

    let mut conv = SystemTime::default();
    unsafe { SystemTimeToTzSpecificLocalTime(core::ptr::null(), &utc, &mut conv) };
    say(&format!("tz1: SystemTimeToTzSpecificLocalTime {}: {}", st(&conv), check(minutes(&conv) == minutes(&local))));

    let (mut ft, mut lft) = (0u64, 0u64);
    unsafe { GetSystemTimeAsFileTime(&mut ft); FileTimeToLocalFileTime(&ft, &mut lft); }
    let fdiff = (ft as i64 - lft as i64) / 600_000_000;
    say(&format!("tz1: FileTimeToLocalFileTime: {} min: {}", fdiff, check(fdiff == bias_now as i64)));

    let t = unsafe { _time64(core::ptr::null_mut()) };
    let (mut lt, mut gt) = (Tm::default(), Tm::default());
    unsafe { _localtime64_s(&mut lt, &t); _gmtime64_s(&mut gt, &t); }
    let mut buf = [0u8; 96];
    let n = unsafe { strftime(buf.as_mut_ptr(), buf.len(), b"%Y-%m-%d %H:%M:%S %Z %z\0".as_ptr(), &lt) };
    let text = core::str::from_utf8(&buf[..n]).unwrap_or("?");
    let cdiff = (gt.hour * 60 + gt.min) - (lt.hour * 60 + lt.min);
    let cdiff = if cdiff > 720 { cdiff - 1440 } else if cdiff < -720 { cdiff + 1440 } else { cdiff };
    say(&format!("tz1: localtime {} (isdst {}), {} min from gmtime: {}", text, lt.isdst, cdiff, check(cdiff == bias_now)));

    let mut back = lt;
    back.isdst = -1;
    let t2 = unsafe { _mktime64(&mut back) };
    say(&format!("tz1: mktime gives back {} for {}: {}", t2, t, check(t2 == t)));

    let mut tz = 0i32;
    unsafe { _get_timezone(&mut tz) };
    say(&format!("tz1: _get_timezone {} s: {}", tz, check(tz == (tzi.bias + tzi.std_bias) * 60)));
    unsafe { ExitProcess(0) }
}
