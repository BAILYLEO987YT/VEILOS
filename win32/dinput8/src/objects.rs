//! What a keyboard and a mouse are made of: their objects (axes, buttons,
//! keys), with the types, offsets and names EnumObjects gives.

use crate::com::*;

pub const DIDFT_RELAXIS: u32 = 1;
pub const DIDFT_AXIS: u32 = 3;
pub const DIDFT_PSHBUTTON: u32 = 4;
pub const DIDFT_BUTTON: u32 = 0xC;
pub const DIDFT_ANYINSTANCE: u32 = 0x00FF_FF00;
pub const DIDFT_OPTIONAL: u32 = 0x8000_0000;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Keyboard,
    Mouse,
}

/// A device's object. Its number (`Object::index`) is a key's DIK_ code, or
/// 0 to 2 for the mouse's axes and 3 to 7 for its buttons.
#[derive(Clone, Copy)]
pub struct Object {
    pub index: usize,
    pub guid: Guid,
    /// DIDFT_*, with the instance in bits 8 to 23.
    pub kind: u32,
    /// Its place in the device's own data (c_dfDIMouse2's, c_dfDIKeyboard's).
    pub offset: u32,
    pub name: &'static str,
}

pub const MOUSE_BUTTONS: usize = 5;

const MOUSE: [(&str, Guid, u32); 3 + MOUSE_BUTTONS] = [
    ("X-axis", GUID_XAXIS, DIDFT_RELAXIS),
    ("Y-axis", GUID_YAXIS, DIDFT_RELAXIS),
    ("Wheel", GUID_ZAXIS, DIDFT_RELAXIS),
    ("Button 0", GUID_BUTTON, DIDFT_PSHBUTTON),
    ("Button 1", GUID_BUTTON, DIDFT_PSHBUTTON),
    ("Button 2", GUID_BUTTON, DIDFT_PSHBUTTON),
    ("Button 3", GUID_BUTTON, DIDFT_PSHBUTTON),
    ("Button 4", GUID_BUTTON, DIDFT_PSHBUTTON),
];

/// The keys VEILOS's keyboard drivers can report, by DIK_ code.
const KEYS: &[(u8, &str)] = &[
    (0x01, "Esc"), (0x02, "1"), (0x03, "2"), (0x04, "3"), (0x05, "4"), (0x06, "5"), (0x07, "6"), (0x08, "7"),
    (0x09, "8"), (0x0A, "9"), (0x0B, "0"), (0x0C, "-"), (0x0D, "="), (0x0E, "Backspace"), (0x0F, "Tab"),
    (0x10, "Q"), (0x11, "W"), (0x12, "E"), (0x13, "R"), (0x14, "T"), (0x15, "Y"), (0x16, "U"), (0x17, "I"),
    (0x18, "O"), (0x19, "P"), (0x1A, "["), (0x1B, "]"), (0x1C, "Enter"), (0x1D, "Ctrl"), (0x1E, "A"),
    (0x1F, "S"), (0x20, "D"), (0x21, "F"), (0x22, "G"), (0x23, "H"), (0x24, "J"), (0x25, "K"), (0x26, "L"),
    (0x27, ";"), (0x28, "'"), (0x29, "`"), (0x2A, "Shift"), (0x2B, "\\"), (0x2C, "Z"), (0x2D, "X"),
    (0x2E, "C"), (0x2F, "V"), (0x30, "B"), (0x31, "N"), (0x32, "M"), (0x33, ","), (0x34, "."), (0x35, "/"),
    (0x36, "Right Shift"), (0x37, "Num *"), (0x38, "Alt"), (0x39, "Space"), (0x3A, "Caps Lock"),
    (0x3B, "F1"), (0x3C, "F2"), (0x3D, "F3"), (0x3E, "F4"), (0x3F, "F5"), (0x40, "F6"), (0x41, "F7"),
    (0x42, "F8"), (0x43, "F9"), (0x44, "F10"), (0x45, "Num Lock"), (0x46, "Scroll Lock"), (0x47, "Num 7"),
    (0x48, "Num 8"), (0x49, "Num 9"), (0x4A, "Num -"), (0x4B, "Num 4"), (0x4C, "Num 5"), (0x4D, "Num 6"),
    (0x4E, "Num +"), (0x4F, "Num 1"), (0x50, "Num 2"), (0x51, "Num 3"), (0x52, "Num 0"), (0x53, "Num Del"),
    (0x56, "\\"), (0x57, "F11"), (0x58, "F12"), (0x70, "Kana"), (0x73, "Ro"), (0x79, "Convert"),
    (0x7B, "No Convert"), (0x7D, "Yen"), (0x9C, "Num Enter"), (0x9D, "Right Ctrl"), (0xB5, "Num /"),
    (0xB7, "Prnt Scrn"), (0xB8, "Right Alt"), (0xC5, "Pause"), (0xC7, "Home"), (0xC8, "Up"),
    (0xC9, "Page Up"), (0xCB, "Left"), (0xCD, "Right"), (0xCF, "End"), (0xD0, "Down"), (0xD1, "Page Down"),
    (0xD2, "Insert"), (0xD3, "Delete"), (0xDB, "Left Windows"), (0xDC, "Right Windows"), (0xDD, "Application"),
];

/// The DIK_ code of the kernel's key code (a scan code, bit 7 for an
/// extended key): the same, but for Pause and Num Lock, which share a scan
/// code and are the other way round in Windows' key messages.
pub fn dik(code: u8) -> u8 {
    match code {
        0x45 => 0xC5,
        0xC5 => 0x45,
        c => c,
    }
}

impl Kind {
    pub fn count(self) -> usize {
        match self {
            Kind::Keyboard => KEYS.len(),
            Kind::Mouse => MOUSE.len(),
        }
    }

    /// The `n`th object, in EnumObjects' order.
    pub fn object(self, n: usize) -> Object {
        match self {
            Kind::Keyboard => {
                let (code, name) = KEYS[n];
                Object { index: code as usize, guid: GUID_KEY, kind: DIDFT_PSHBUTTON | (code as u32) << 8, offset: code as u32, name }
            }
            Kind::Mouse => {
                let (name, guid, kind) = MOUSE[n];
                let offset = if n < 3 { n * 4 } else { 12 + n - 3 };
                Object { index: n, guid, kind: kind | (n as u32) << 8, offset: offset as u32, name }
            }
        }
    }

    pub fn objects(self) -> impl Iterator<Item = Object> {
        (0..self.count()).map(move |n| self.object(n))
    }

    /// The object DIPH_BYOFFSET (1), DIPH_BYID (2) or DIPH_BYUSAGE (3) names,
    /// given a map from the program's offsets to object numbers.
    pub fn find(self, how: u32, obj: u32, by_offset: impl Fn(u32) -> Option<usize>) -> Option<Object> {
        match how {
            1 => {
                let i = by_offset(obj)?;
                self.objects().find(|o| o.index == i)
            }
            2 => self.objects().find(|o| o.kind & 0xFFFF00 == obj & 0xFFFF00 && o.kind & obj & 0xFF != 0),
            _ => None,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Kind::Keyboard => "Keyboard",
            Kind::Mouse => "Mouse",
        }
    }

    pub fn guid(self) -> Guid {
        match self {
            Kind::Keyboard => GUID_SYSKEYBOARD,
            Kind::Mouse => GUID_SYSMOUSE,
        }
    }

    /// DIDEVICEINSTANCE's dwDevType: a PC enhanced keyboard, a traditional
    /// mouse, as DirectInput 8 (`v8`) or its predecessors number them.
    pub fn dev_type(self, v8: bool) -> u32 {
        match (self, v8) {
            (Kind::Keyboard, true) => 0x0413,
            (Kind::Mouse, true) => 0x0112,
            (Kind::Keyboard, false) => 0x0403,
            (Kind::Mouse, false) => 0x0202,
        }
    }

    /// HID usage page and usage.
    pub fn usage(self) -> (u16, u16) {
        match self {
            Kind::Keyboard => (1, 6),
            Kind::Mouse => (1, 2),
        }
    }
}
