//! W37: the keyboard layout as a program sees it: its name and handle, the
//! user's list, which keys type which characters (VkKeyScanW), the
//! virtual keys and scan codes (MapVirtualKeyW), and the key events it
//! reads, until Esc.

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
    fn ReadConsoleInputW(h: u64, records: *mut u8, count: u32, read: *mut u32) -> i32;
    fn ExitProcess(code: u32) -> !;
}

#[link(name = "user32", kind = "raw-dylib")]
unsafe extern "system" {
    fn GetKeyboardLayout(tid: u32) -> u64;
    fn GetKeyboardLayoutNameW(out: *mut u16) -> i32;
    fn GetKeyboardLayoutList(n: i32, out: *mut u64) -> i32;
    fn VkKeyScanW(ch: u16) -> i16;
    fn MapVirtualKeyW(code: u32, kind: u32) -> u32;
}

fn say(s: &str) {
    let mut n = 0u32;
    unsafe {
        WriteFile(GetStdHandle(-11i32 as u32), s.as_ptr(), s.len() as u32, &mut n, 0);
        WriteFile(GetStdHandle(-11i32 as u32), b"\r\n".as_ptr(), 2, &mut n, 0);
    }
}

#[no_mangle]
pub extern "system" fn start() -> ! {
    let mut name = [0u16; 9];
    unsafe { GetKeyboardLayoutNameW(name.as_mut_ptr()) };
    let klid: String = name.iter().take_while(|&&c| c != 0).map(|&c| c as u8 as char).collect();
    say(&format!("kbd1: layout {} HKL {:016X}", klid, unsafe { GetKeyboardLayout(0) }));
    let mut list = [0u64; 8];
    let n = unsafe { GetKeyboardLayoutList(8, list.as_mut_ptr()) };
    let mut s = String::new();
    for h in &list[..n.max(0) as usize] {
        s.push_str(&format!(" {:X}", h));
    }
    say(&format!("kbd1: {} layouts:{} (count {})", n, s, unsafe { GetKeyboardLayoutList(0, core::ptr::null_mut()) }));
    let mut s = String::from("kbd1: VkKeyScanW");
    for c in ['a', 'q', 'z', 'y', 'A', '@', '\\', '{', 'm', ',', ';', 'é', '<', '#'] {
        s.push_str(&format!(" {}={:04X}", c, unsafe { VkKeyScanW(c as u16) } as u16));
    }
    say(&s);
    say(&format!(
        "kbd1: MapVirtualKeyW VK_A->scan {:02X}, scan 10->VK {:02X}, VK_OEM_1->char {:08X}, VK_OEM_102->scan {:02X}, scan 2A->VK {:02X}/{:02X}",
        unsafe { MapVirtualKeyW(0x41, 0) },
        unsafe { MapVirtualKeyW(0x10, 1) },
        unsafe { MapVirtualKeyW(0xBA, 2) },
        unsafe { MapVirtualKeyW(0xE2, 0) },
        unsafe { MapVirtualKeyW(0x2A, 1) },
        unsafe { MapVirtualKeyW(0x2A, 3) },
    ));
    say("kbd1: type keys (Esc ends)");
    let input = unsafe { GetStdHandle(-10i32 as u32) };
    loop {
        // INPUT_RECORD: EventType (u16), pad, KEY_EVENT_RECORD: bKeyDown
        // (i32), wRepeatCount, wVirtualKeyCode, wVirtualScanCode, uChar
        // (u16), dwControlKeyState.
        let mut rec = [0u8; 20];
        let mut got = 0u32;
        if unsafe { ReadConsoleInputW(input, rec.as_mut_ptr(), 1, &mut got) } == 0 || got == 0 {
            break;
        }
        let word = |at: usize| u16::from_le_bytes([rec[at], rec[at + 1]]);
        if word(0) != 1 || rec[4] == 0 {
            continue;
        }
        let (vk, scan, ch) = (word(10), word(12), word(14));
        let state = u32::from_le_bytes([rec[16], rec[17], rec[18], rec[19]]);
        let shown = char::from_u32(ch as u32).filter(|c| !c.is_control()).unwrap_or(' ');
        say(&format!("kbd1: key VK {:02X} scan {:02X} char {:04X} '{}' state {:X}", vk, scan, ch, shown, state));
        if vk == 0x1B {
            break;
        }
    }
    say("kbd1: done");
    unsafe { ExitProcess(0) }
}
