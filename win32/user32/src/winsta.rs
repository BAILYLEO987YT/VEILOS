//! Window stations and desktops: the kernel's objects (src/nt/winsta.rs),
//! as user32's calls.

use alloc::vec::Vec;

use nt_abi::winsta as op;

use crate::{set_error, Bool};

const ERROR_NOACCESS: u32 = 998;
const ERROR_ALREADY_EXISTS: u32 = 183;
const ERROR_NO_MORE_ITEMS: u32 = 259;

#[link(name = "ntdll", kind = "raw-dylib")]
unsafe extern "system" {
    fn VeilWinsta(op: u64, a: u64, b: u64, c: u64, d: u64, e: u64) -> u32;
}

fn call(op: u64, a: u64, b: u64, c: u64, d: u64, e: u64) -> u32 {
    unsafe { VeilWinsta(op, a, b, c, d, e) }
}

/// TRUE, or FALSE with the error set.
fn done(e: u32) -> Bool {
    if e != 0 {
        set_error(e);
    }
    (e == 0) as Bool
}

/// The handle, or NULL with the error set.
fn handle(e: u32, h: u64) -> u64 {
    if done(e) != 0 { h } else { 0 }
}

/// SECURITY_ATTRIBUTES' bInheritHandle. (Its descriptor isn't enforced.)
unsafe fn inherits(sa: *const u8) -> u64 {
    (!sa.is_null() && unsafe { (sa.add(16) as *const i32).read_unaligned() } != 0) as u64
}

/// An ANSI name as UTF-16 with a NUL.
unsafe fn widen(p: *const u8) -> Option<Vec<u16>> {
    (!p.is_null()).then(|| {
        let mut w = unsafe { crate::from_ansi(p, -1) };
        w.push(0);
        w
    })
}

fn name_ptr(name: &Option<Vec<u16>>) -> *const u16 {
    name.as_ref().map_or(core::ptr::null(), |n| n.as_ptr())
}

// -----| window stations |-----

/// The process's: not for it to close.
#[no_mangle]
pub extern "system" fn GetProcessWindowStation() -> u64 {
    let mut h = 0u64;
    let e = call(op::PROCESS_STATION, &mut h as *mut u64 as u64, 0, 0, 0, 0);
    handle(e, h)
}

#[no_mangle]
pub extern "system" fn SetProcessWindowStation(station: u64) -> Bool {
    done(call(op::SET_PROCESS_STATION, station, 0, 0, 0, 0))
}

/// `flags` 1 (CWF_CREATE_ONLY): fail if it's there already.
#[no_mangle]
pub unsafe extern "system" fn CreateWindowStationW(name: *const u16, flags: u32, _access: u32, sa: *const u8) -> u64 {
    let mut out = [0u64; 2];
    let e = call(op::CREATE_STATION, name as u64, (flags & 1) as u64, unsafe { inherits(sa) }, out.as_mut_ptr() as u64, 0);
    let h = handle(e, out[0]);
    if h != 0 {
        set_error(if out[1] != 0 { ERROR_ALREADY_EXISTS } else { 0 });
    }
    h
}

#[no_mangle]
pub unsafe extern "system" fn CreateWindowStationA(name: *const u8, flags: u32, access: u32, sa: *const u8) -> u64 {
    unsafe { CreateWindowStationW(name_ptr(&widen(name)), flags, access, sa) }
}

#[no_mangle]
pub extern "system" fn OpenWindowStationW(name: *const u16, inherit: Bool, _access: u32) -> u64 {
    let mut h = 0u64;
    let e = call(op::OPEN_STATION, name as u64, (inherit != 0) as u64, &mut h as *mut u64 as u64, 0, 0);
    handle(e, h)
}

#[no_mangle]
pub unsafe extern "system" fn OpenWindowStationA(name: *const u8, inherit: Bool, access: u32) -> u64 {
    OpenWindowStationW(name_ptr(&unsafe { widen(name) }), inherit, access)
}

#[no_mangle]
pub extern "system" fn CloseWindowStation(station: u64) -> Bool {
    done(call(op::CLOSE_STATION, station, 0, 0, 0, 0))
}

// -----| desktops |-----

/// In the process's window station; the one there if the name is taken.
#[no_mangle]
pub unsafe extern "system" fn CreateDesktopW(name: *const u16, device: *const u16, mode: *const u8, _flags: u32, _access: u32, sa: *const u8) -> u64 {
    if !device.is_null() || !mode.is_null() {
        set_error(crate::ERROR_INVALID_PARAMETER); // Reserved.
        return 0;
    }
    let mut out = [0u64; 2];
    let e = call(op::CREATE_DESKTOP, name as u64, unsafe { inherits(sa) }, out.as_mut_ptr() as u64, 0, 0);
    let h = handle(e, out[0]);
    if h != 0 {
        set_error(if out[1] != 0 { ERROR_ALREADY_EXISTS } else { 0 });
    }
    h
}

#[no_mangle]
pub unsafe extern "system" fn CreateDesktopA(name: *const u8, device: *const u8, mode: *const u8, flags: u32, access: u32, sa: *const u8) -> u64 {
    unsafe { CreateDesktopW(name_ptr(&widen(name)), device as *const u16, mode, flags, access, sa) }
}

#[no_mangle]
pub extern "system" fn OpenDesktopW(name: *const u16, _flags: u32, inherit: Bool, _access: u32) -> u64 {
    let mut h = 0u64;
    let e = call(op::OPEN_DESKTOP, name as u64, (inherit != 0) as u64, &mut h as *mut u64 as u64, 0, 0);
    handle(e, h)
}

#[no_mangle]
pub unsafe extern "system" fn OpenDesktopA(name: *const u8, flags: u32, inherit: Bool, access: u32) -> u64 {
    OpenDesktopW(name_ptr(&unsafe { widen(name) }), flags, inherit, access)
}

/// The desktop on the screen.
#[no_mangle]
pub extern "system" fn OpenInputDesktop(_flags: u32, inherit: Bool, _access: u32) -> u64 {
    let mut h = 0u64;
    let e = call(op::OPEN_INPUT_DESKTOP, (inherit != 0) as u64, &mut h as *mut u64 as u64, 0, 0, 0);
    handle(e, h)
}

#[no_mangle]
pub extern "system" fn CloseDesktop(desktop: u64) -> Bool {
    done(call(op::CLOSE_DESKTOP, desktop, 0, 0, 0, 0))
}

/// The desktop of one of this process's threads: not for it to close.
#[no_mangle]
pub extern "system" fn GetThreadDesktop(tid: u32) -> u64 {
    let mut h = 0u64;
    let e = call(op::THREAD_DESKTOP, tid as u64, &mut h as *mut u64 as u64, 0, 0, 0);
    handle(e, h)
}

/// Fails if the thread has windows.
#[no_mangle]
pub extern "system" fn SetThreadDesktop(desktop: u64) -> Bool {
    done(call(op::SET_THREAD_DESKTOP, desktop, 0, 0, 0, 0))
}

/// Only to the desktop that's on the screen already.
#[no_mangle]
pub extern "system" fn SwitchDesktop(desktop: u64) -> Bool {
    done(call(op::SWITCH_DESKTOP, desktop, 0, 0, 0, 0))
}

// -----| either |-----

#[no_mangle]
pub extern "system" fn GetUserObjectInformationW(object: u64, class: i32, out: *mut u8, size: u32, needed: *mut u32) -> Bool {
    done(call(op::INFO, object, class as u32 as u64, out as u64, size as u64, needed as u64))
}

type EnumNames = unsafe extern "system" fn(*const u16, i64) -> Bool;

/// Call `f` with the names under `station` (0: the stations') until it says
/// stop; its last answer.
fn names(station: u64, f: EnumNames, lp: i64) -> Bool {
    let mut list: Vec<[u16; 521]> = Vec::new();
    loop {
        let mut name = [0u16; 521];
        match call(op::ENUM, station, list.len() as u64, name.as_mut_ptr() as u64, name.len() as u64, 0) {
            0 => list.push(name),
            ERROR_NO_MORE_ITEMS => break,
            e => return done(e),
        }
    }
    let mut last = 1;
    for name in &list {
        last = unsafe { f(name.as_ptr(), lp) };
        if last == 0 {
            break;
        }
    }
    last
}

#[no_mangle]
pub extern "system" fn EnumWindowStationsW(f: Option<EnumNames>, lp: i64) -> Bool {
    f.map_or_else(|| done(ERROR_NOACCESS), |f| names(0, f, lp))
}

/// No station given: the process's.
#[no_mangle]
pub extern "system" fn EnumDesktopsW(station: u64, f: Option<EnumNames>, lp: i64) -> Bool {
    let station = if station == 0 { GetProcessWindowStation() } else { station };
    f.map_or_else(|| done(ERROR_NOACCESS), |f| names(station, f, lp))
}
