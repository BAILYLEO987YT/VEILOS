//! The keyboard layouts VEILOS has, as Windows names them: the kernel
//! (which turns keys into characters and virtual keys with the one in
//! use) and user32 (GetKeyboardLayout, GetKeyboardLayoutNameW and the
//! rest) take their names and numbers from here.
//!
//! A layout's KLID is the name Windows keeps it under (HKLM\SYSTEM\
//! CurrentControlSet\Control\Keyboard Layouts\<KLID>), its HKL the handle
//! programs see: the language in the low word, the layout in the high
//! one. Programmer Dvorak and Colemak aren't among Windows' own layouts;
//! they have ids in the form Windows gives layouts it was given
//! (KLID a000xxxx, HKL F0xxxxxx).

pub struct Layout {
    /// The short name kept in settings files and typed in commands.
    pub id: &'static str,
    pub name: &'static str,
    /// The tray's and the sign-in screen's few letters.
    pub short: &'static str,
    pub klid: &'static str,
    pub hkl: u32,
    /// Right Alt is AltGr (to Windows programs, Ctrl+Alt), not Alt.
    pub altgr: bool,
}

pub const LAYOUTS: [Layout; 8] = [
    Layout { id: "us", name: "US", short: "US", klid: "00000409", hkl: 0x0409_0409, altgr: false },
    Layout { id: "uk", name: "United Kingdom", short: "UK", klid: "00000809", hkl: 0x0809_0809, altgr: true },
    Layout { id: "de", name: "German", short: "DE", klid: "00000407", hkl: 0x0407_0407, altgr: true },
    Layout { id: "fr", name: "French (AZERTY)", short: "FR", klid: "0000040C", hkl: 0x040C_040C, altgr: true },
    Layout { id: "jp", name: "Japanese", short: "JP", klid: "00000411", hkl: 0x0411_0411, altgr: false },
    Layout { id: "dvorak", name: "US Dvorak", short: "DV", klid: "00010409", hkl: 0xF002_0409, altgr: false },
    Layout { id: "dvp", name: "Programmer Dvorak", short: "DVP", klid: "a0000409", hkl: 0xF0C0_0409, altgr: false },
    Layout { id: "colemak", name: "Colemak", short: "CO", klid: "a0010409", hkl: 0xF0C1_0409, altgr: false },
];

/// The most layouts a user keeps (Win+Space goes round them).
pub const MAX_LIST: usize = 4;

pub fn by_id(id: &str) -> Option<usize> {
    LAYOUTS.iter().position(|l| l.id.eq_ignore_ascii_case(id))
}

pub fn by_hkl(hkl: u32) -> Option<usize> {
    LAYOUTS.iter().position(|l| l.hkl == hkl)
}

/// The accented letter a dead key makes with `base`.
pub fn combine(dead: char, base: char) -> Option<char> {
    let (from, to) = match dead {
        '^' => ("aeiouAEIOU", "âêîôûÂÊÎÔÛ"),
        '´' => ("aeiouyAEIOUY", "áéíóúýÁÉÍÓÚÝ"),
        '`' => ("aeiouAEIOU", "àèìòùÀÈÌÒÙ"),
        '¨' => ("aeiouyAEIOUY", "äëïöüÿÄËÏÖÜŸ"),
        '~' => ("anoANO", "ãñõÃÑÕ"),
        _ => return None,
    };
    let at = from.chars().position(|c| c == base)?;
    to.chars().nth(at)
}

/// VEIL_USER_QUERY's keyboard questions (`what`'s low byte):
pub mod query {
    /// [the layout in use (LAYOUTS index), how many the user has].
    pub const ACTIVE: u32 = 3;
    /// `| n << 8`: [the user's nth layout (LAYOUTS index), how many].
    pub const LIST: u32 = 4;
    /// `| kind << 8 | code << 16`: [MapVirtualKey(code, kind), 0].
    pub const MAP_VK: u32 = 5;
    /// `| ch << 8` (a UTF-16 unit): [VkKeyScan(ch), 0].
    pub const VK_SCAN: u32 = 6;
    /// `| vk << 8 | state << 16 | layout << 24` (LAYOUTS index): [the
    /// character that types, or 0; 1 if it's a dead key].
    pub const CHAR: u32 = 13;
    /// CHAR's state.
    pub const SHIFT: u32 = 1;
    pub const ALTGR: u32 = 2;
    pub const CAPS: u32 = 4;
}
