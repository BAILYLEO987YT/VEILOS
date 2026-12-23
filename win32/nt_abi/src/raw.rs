//! Raw input: what the kernel puts in WM_INPUT's lParam, which is also the
//! HRAWINPUT the program gives GetRawInputData.

pub const MOUSE: u64 = 0;
pub const KEYBOARD: u64 = 1;

pub const OFF: u64 = 0;
pub const IN_FRONT: u64 = 1;
/// Also while another program is in front (RIDEV_INPUTSINK).
pub const ALWAYS: u64 = 2;

/// Set in each, so it's never 0.
const TAG: u64 = 1 << 63;
const IS_KEYBOARD: u64 = 1 << 62;
/// The program wasn't in front.
pub const BEHIND: u64 = 1 << 61;

/// `buttons` are RI_MOUSE_*; `wheel` in notches, away from the user positive.
pub fn mouse(dx: i32, dy: i32, buttons: u16, wheel: i32) -> u64 {
    let short = |v: i32| v.clamp(i16::MIN as i32, i16::MAX as i32) as i16 as u16 as u64;
    TAG | short(dx) | short(dy) << 16 | (buttons as u64) << 32 | (wheel.clamp(-128, 127) as i8 as u8 as u64) << 48
}

/// `flags` are RI_KEY_* (1 let go, 2 E0); `message` is the WM_KEYDOWN or
/// other it goes with.
pub fn key(vk: u8, scan: u8, flags: u8, message: u16) -> u64 {
    TAG | IS_KEYBOARD | vk as u64 | (scan as u64) << 8 | (flags as u64) << 16 | (message as u64) << 32
}

pub enum Input {
    Mouse { dx: i32, dy: i32, buttons: u16, wheel: i32 },
    Key { vk: u8, scan: u8, flags: u8, message: u16 },
}

pub fn unpack(v: u64) -> Option<Input> {
    if v & TAG == 0 {
        return None;
    }
    Some(if v & IS_KEYBOARD != 0 {
        Input::Key { vk: v as u8, scan: (v >> 8) as u8, flags: (v >> 16) as u8, message: (v >> 32) as u16 }
    } else {
        Input::Mouse { dx: v as i16 as i32, dy: (v >> 16) as i16 as i32, buttons: (v >> 32) as u16, wheel: (v >> 48) as i8 as i32 }
    })
}
