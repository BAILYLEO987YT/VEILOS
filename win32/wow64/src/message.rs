//! Window messages whose parameters point at structures that differ.

use crate::layout::{narrow, sizes, widen, Room};

const LVM: u32 = 0x1000;
const TVM: u32 = 0x1100;
const HDM: u32 = 0x1200;
const TCM: u32 = 0x1300;
const USER: u32 = 0x400;

/// The structure at `lParam`, and whether the receiver may change it.
fn structure(message: u32, wp: u64) -> Option<(&'static str, bool)> {
    Some(match message {
        0x01 | 0x81 => ("CREATESTRUCT", true),
        0x46 => ("WINDOWPOS", true),
        0x47 => ("WINDOWPOS", false),
        0x2B => ("DRAWITEM", false),
        0x2C => ("MEASUREITEM", true),
        0x2D => ("DELETEITEM", false),
        0x39 => ("COMPAREITEM", false),
        0x4A => ("COPYDATA", false),
        0x53 => ("HELPINFO", false),
        0x220 => ("MDICREATE", false),
        0x87 => ("MSG", false),
        _ => return private(message, wp),
    })
}

/// The common controls' own.
fn private(message: u32, _wp: u64) -> Option<(&'static str, bool)> {
    Some(match message {
        _ if message == LVM + 5 || message == LVM + 75 => ("LVITEM", true),
        _ if [6, 7, 43, 76, 77, 116, 45, 115, 46].iter().any(|m| message == LVM + m) => ("LVITEM", true),
        _ if [25, 26, 27, 95, 96, 97].iter().any(|m| message == LVM + m) => ("LVCOLUMN", true),
        _ if message == LVM + 13 || message == LVM + 83 => ("LVFINDINFO", false),
        _ if message == TVM || message == TVM + 50 => ("TVINSERT", false),
        _ if [12, 13, 62, 63].iter().any(|m| message == TVM + m) => ("TVITEM", true),
        _ if message == TVM + 17 => ("TVHITTEST", true),
        _ if [5, 6, 7, 60, 61, 62].iter().any(|m| message == TCM + m) => ("TCITEM", true),
        _ if [1, 3, 4, 10, 11, 12].iter().any(|m| message == HDM + m) => ("HDITEM", true),
        _ => return None,
    })
}

/// The classes of windows whose own messages have structures.
const OWN: [&core::ffi::CStr; 7] = [c"RichEdit50W", c"RichEdit20W", c"RichEdit20A", c"RichEdit60W", c"RichEdit", c"tooltips_class32", c"ToolbarWindow32"];

/// WM_USER and up mean what the window's class says, or, for a message handed
/// to a window procedure (`proc`), the class whose procedure that is: a
/// program may have made its own class out of it, under another name (Delphi's
/// controls, Inno Setup's among them, are all made so).
fn by_class(hwnd: u64, proc: Option<u32>, message: u32) -> Option<(&'static str, bool)> {
    if !(USER..USER + 0x100).contains(&message) {
        return None;
    }
    let mut name = [0u8; 32];
    let n = unsafe { crate::sys::GetClassNameA(hwnd, name.as_mut_ptr(), 32) }.max(0) as usize;
    let name = &name[..n.min(32)];
    let class = OWN.iter().find(|c| name.eq_ignore_ascii_case(c.to_bytes())).or_else(|| {
        let proc = proc? as u64;
        OWN.iter().find(|c| {
            let mut info = [0u64; 9]; // WNDCLASSA: the procedure is its second field
            let known = unsafe { crate::sys::GetClassInfoA(0, c.as_ptr() as *const u8, info.as_mut_ptr() as *mut u8) };
            known != 0 && info[1] == proc
        })
    })?;
    let class = class.to_bytes();
    let m = message - USER;
    match class {
        b"tooltips_class32" => match m {
            4 | 5 | 6 | 7 | 8 | 9 | 11 | 12 | 13 | 14 | 15 | 50 | 51 | 53 | 54 | 56 | 57 | 58 | 59 | 60 => Some(("TOOLINFO", true)),
            _ => None,
        },
        b"ToolbarWindow32" => match m {
            21 | 67 => Some(("TBBUTTON", false)),
            23 => Some(("TBBUTTON", true)),
            19 => Some(("TBADDBITMAP", false)),
            _ => None,
        },
        _ => match m {
            73 | 74 => Some(("EDITSTREAM", true)),
            75 => Some(("TEXTRANGE", false)),
            _ => None,
        },
    }
}

fn notify(code: i32) -> (&'static str, bool) {
    match code {
        -12 => ("NMCUSTOMDRAW", true),
        -109..=-100 | -114 | -115 => ("NMLISTVIEW", false),
        -150 | -177 | -151 | -178 => ("NMLVDISPINFO", true),
        -499..=-450 if code == -451 || code == -452 => ("NMTVDISPINFO", true),
        -403 | -404 | -452 | -453 => ("NMTVDISPINFO", true),
        -499..=-400 => ("NMTREEVIEW", false),
        -520 | -530 => ("NMTTDISPINFO", true),
        0x70B => ("NMLINK", false),
        _ => ("NMHDR", false),
    }
}

/// 64-bit code sends the program a message.
pub fn to_program(hwnd: u64, message: u32, wp: u64, lp: u64, call: impl FnOnce(u32, u32) -> u64) {
    if lp < 0x1_0000 || lp >= 0x8000_0000 {
        call(wp as u32, lp as u32);
        return;
    }
    if message == 0x83 && wp != 0 {
        // NCCALCSIZE_PARAMS: three RECTs, and a WINDOWPOS*.
        let from = lp as *mut u8;
        let mut p = [0u32; 13];
        let mut pos = [0u32; 7];
        unsafe {
            core::ptr::copy_nonoverlapping(from, p.as_mut_ptr() as *mut u8, 48);
            let wide = *(from.add(48) as *const u64);
            if wide != 0 {
                narrow("WINDOWPOS", wide as *mut u8, pos.as_mut_ptr() as u32);
                p[12] = pos.as_ptr() as u32;
            }
            call(wp as u32, p.as_mut_ptr() as u32);
            core::ptr::copy_nonoverlapping(p.as_ptr() as *const u8, from, 48);
        }
        return;
    }
    let (name, back) = if message == 0x4E {
        notify(unsafe { *(lp as *const i32).add(4) })
    } else {
        match structure(message, wp).or_else(|| by_class(hwnd, None, message)) {
            Some(s) => s,
            None => {
                call(wp as u32, lp as u32);
                return;
            }
        }
    };
    let mut small = [0u32; 256];
    let at = small.as_mut_ptr() as u32;
    let l = crate::layout::layout(name);
    // (Those that say their size are cut to it.)
    unsafe { *(at as *mut u32) = sizes(l).0 as u32 };
    narrow(name, lp as *mut u8, at);
    call(wp as u32, at);
    if back {
        let mut room: Room = [0; 128];
        widen(name, at, room.as_mut_ptr() as *mut u8);
        unsafe { core::ptr::copy_nonoverlapping(room.as_ptr() as *const u8, lp as *mut u8, sizes(l).1) };
    }
}

/// The program sends a message, to a window of its own or anyone's, or hands
/// one to the native window procedure `proc`.
pub fn from_program(hwnd: u64, proc: Option<u32>, message: u32, wp: u32, lp: u32, call: impl FnOnce(u64, u64) -> u64) -> u64 {
    let wide = wp as i32 as i64 as u64;
    let plain = lp as i32 as i64 as u64;
    if lp < 0x1_0000 || lp >= 0x8000_0000 {
        return call(wide, plain);
    }
    if message == 0x83 && wp != 0 {
        let from = lp as *mut u32;
        let mut p = [0u64; 7];
        let mut pos: Room = [0; 128];
        unsafe {
            core::ptr::copy_nonoverlapping(from as *const u8, p.as_mut_ptr() as *mut u8, 48);
            if *from.add(12) != 0 {
                widen("WINDOWPOS", *from.add(12), pos.as_mut_ptr() as *mut u8);
                p[6] = pos.as_ptr() as u64;
            }
            let r = call(wide, p.as_mut_ptr() as u64);
            core::ptr::copy_nonoverlapping(p.as_ptr() as *const u8, from as *mut u8, 48);
            return r;
        }
    }
    let found = if message == 0x4E { Some(notify(unsafe { *(lp as *const i32).add(2) })) } else { structure(message, wide).or_else(|| by_class(hwnd, proc, message)) };
    let Some((name, back)) = found else { return call(wide, plain) };
    let mut room: Room = [0; 128];
    widen(name, lp, room.as_mut_ptr() as *mut u8);
    let r = call(wide, room.as_mut_ptr() as u64);
    if back {
        narrow(name, room.as_mut_ptr() as *mut u8, lp);
    }
    r
}
