//! The standard mouse pointers (IDC_*), as pictures: drawn by the desktop
//! (`src/gui/pointer.rs`), and by user32 when a program draws one itself.
//!
//! `X` is black, `o` white, a space shows what's under the pointer. Each has
//! the point that is the pointer's position (its hot spot).

pub const ARROW_ID: u16 = 32512;
pub const IBEAM_ID: u16 = 32513;
pub const WAIT_ID: u16 = 32514;
pub const CROSS_ID: u16 = 32515;
pub const UP_ID: u16 = 32516;
pub const SIZE_NWSE_ID: u16 = 32642;
pub const SIZE_NESW_ID: u16 = 32643;
pub const SIZE_WE_ID: u16 = 32644;
pub const SIZE_NS_ID: u16 = 32645;
pub const SIZE_ALL_ID: u16 = 32646;
pub const NO_ID: u16 = 32648;
pub const HAND_ID: u16 = 32649;
pub const STARTING_ID: u16 = 32650;
pub const HELP_ID: u16 = 32651;

/// A pointer of a program's own, for VEIL_USER_CURSOR: `argb` is w x h
/// 0xAARRGGBB, top row first, straight alpha.
#[repr(C)]
#[derive(Default, Clone, Copy)]
pub struct CursorImage {
    pub w: u32,
    pub h: u32,
    pub hot_x: i32,
    pub hot_y: i32,
    pub argb: u64,
}

/// The largest a `CursorImage` is to a side.
pub const MAX_SIDE: u32 = 128;

const ARROW: &[&str] = &[
    "X           ",
    "XX          ",
    "XoX         ",
    "XooX        ",
    "XoooX       ",
    "XooooX      ",
    "XoooooX     ",
    "XooooooX    ",
    "XoooooooX   ",
    "XooooooooX  ",
    "XoooooooooX ",
    "XooooooXXXXX",
    "XoooXooX    ",
    "XooXXooX    ",
    "XoX  XooX   ",
    "XX   XooX   ",
    "X     XooX  ",
    "      XooX  ",
    "       XX   ",
];

const IBEAM: &[&str] = &[
    "XXXX XXXX",
    "XoooXoooX",
    "XXXXoXXXX",
    "   XoX   ",
    "   XoX   ",
    "   XoX   ",
    "   XoX   ",
    "   XoX   ",
    "   XoX   ",
    "   XoX   ",
    "   XoX   ",
    "   XoX   ",
    "   XoX   ",
    "   XoX   ",
    "XXXXoXXXX",
    "XoooXoooX",
    "XXXX XXXX",
];

/// Left-right; up-down is the same turned.
const SIZE_WE: &[&str] = &[
    "    X           X    ",
    "   XX           XX   ",
    "  XoX           XoX  ",
    " XooXXXXXXXXXXXXXooX ",
    "XoooooooooooooooooooX",
    " XooXXXXXXXXXXXXXooX ",
    "  XoX           XoX  ",
    "   XX           XX   ",
    "    X           X    ",
];

/// Top-left to bottom-right; the other diagonal is the same mirrored.
const SIZE_NWSE: &[&str] = &[
    "XXXXXXX      ",
    "XoooooX      ",
    "XooooXX      ",
    "XoooXX       ",
    "XooXoXX      ",
    "XoXXXoXX     ",
    "XXX XXoXX XXX",
    "     XXoXXXoX",
    "      XXoXooX",
    "       XXoooX",
    "      XXooooX",
    "      XoooooX",
    "      XXXXXXX",
];

const HAND: &[&str] = &[
    "     XX          ",
    "    XooX         ",
    "    XooX         ",
    "    XooX         ",
    "    XooX         ",
    "    XooXXX       ",
    "    XooXooXXX    ",
    "    XooXooXooXX  ",
    "    XooXooXooXoX ",
    "XXX XooXooXooXooX",
    "XooXXooooooooXooX",
    "XoooXoooooooooooX",
    " XooXoooooooooooX",
    "  XoXoooooooooooX",
    "  XooooooooooooX ",
    "   XoooooooooooX ",
    "   XoooooooooooX ",
    "    XoooooooooX  ",
    "    XoooooooooX  ",
    "     XoooooooX   ",
    "     XoooooooX   ",
    "     XXXXXXXXX   ",
];

const CROSS: &[&str] = &[
    "       XXX       ",
    "       XoX       ",
    "       XoX       ",
    "       XoX       ",
    "       XoX       ",
    "       XoX       ",
    "       XoX       ",
    "XXXXXXXXoXXXXXXXX",
    "XoooooooooooooooX",
    "XXXXXXXXoXXXXXXXX",
    "       XoX       ",
    "       XoX       ",
    "       XoX       ",
    "       XoX       ",
    "       XoX       ",
    "       XoX       ",
    "       XXX       ",
];

const WAIT: &[&str] = &[
    "XXXXXXXXXXXXX",
    "XoooooooooooX",
    "XXXXXXXXXXXXX",
    " XoooooooooX ",
    " XoXoXoXoXoX ",
    " XooXoXoXooX ",
    "  XooXoXooX  ",
    "   XooXooX   ",
    "    XoooX    ",
    "    XoXoX    ",
    "   XoooooX   ",
    "  XoooXoooX  ",
    " XooooooooXX ",
    " XoooXoXoooX ",
    " XoXoXoXoXoX ",
    " XXoXoXoXoXX ",
    "XXXXXXXXXXXXX",
    "XoooooooooooX",
    "XXXXXXXXXXXXX",
];

const STARTING: &[&str] = &[
    "X                     ",
    "XX           XXXXXXXXX",
    "XoX          XoooooooX",
    "XooX         XXXXXXXXX",
    "XoooX         XoXoXoX ",
    "XooooX        XooXooX ",
    "XoooooX        XooooX ",
    "XooooooX        XooX  ",
    "XoooooooX       XooX  ",
    "XooooooooX     XooooX ",
    "XoooooooooX   XoooXooX",
    "XooooooXXXXX  XoXoXoXX",
    "XoooXooX     XXXXXXXXX",
    "XooXXooX     XoooooooX",
    "XoX  XooX    XXXXXXXXX",
    "XX   XooX             ",
    "X     XooX            ",
    "      XooX            ",
    "       XX             ",
];

const HELP: &[&str] = &[
    "X                   ",
    "XX           XXXXX  ",
    "XoX         XoooooX ",
    "XooX       XooXXXooX",
    "XoooX      XooX XooX",
    "XooooX      XX  XooX",
    "XoooooX        XooX ",
    "XooooooX      XooX  ",
    "XoooooooX     XooX  ",
    "XooooooooX    XooX  ",
    "XoooooooooX    XX   ",
    "XooooooXXXXX  XooX  ",
    "XoooXooX      XooX  ",
    "XooXXooX       XX   ",
    "XoX  XooX           ",
    "XX   XooX           ",
    "X     XooX          ",
    "      XooX          ",
    "       XX           ",
];

const NO: &[&str] = &[
    "     XXXXXXX     ",
    "   XXoooooooXX   ",
    "  XoooooooooooX  ",
    " XooooXXXXXooooX ",
    " XoooXX   XXoooX ",
    "XoooooXX    XoooX",
    "XooXoooXX    XooX",
    "XooXXoooXX   XooX",
    "XooX XXoooXX XooX",
    "XooX   XXoooXXooX",
    "XooX    XXoooXooX",
    "XoooX    XXoooooX",
    " XoooXX   XXoooX ",
    " XooooXXXXXooooX ",
    "  XoooooooooooX  ",
    "   XXoooooooXX   ",
    "     XXXXXXX     ",
];

const UP: &[&str] = &[
    "    X    ",
    "   XoX   ",
    "  XoooX  ",
    " XoooooX ",
    "XoooooooX",
    "XXXXoXXXX",
    "   XoX   ",
    "   XoX   ",
    "   XoX   ",
    "   XoX   ",
    "   XoX   ",
    "   XoX   ",
    "   XoX   ",
    "   XoX   ",
    "   XoX   ",
    "   XoX   ",
    "   XXX   ",
];

/// All four ways: the left-right one and the same turned, together.
const SIZE_ALL: &[&str] = &[
    "          X          ",
    "         XoX         ",
    "        XoooX        ",
    "       XoooooX       ",
    "       XXXoXXX       ",
    "         XoX         ",
    "         XoX         ",
    "   XX    XoX    XX   ",
    "  XoX    XoX    XoX  ",
    " XooXXXXXXoXXXXXXooX ",
    "XoooooooooooooooooooX",
    " XooXXXXXXoXXXXXXooX ",
    "  XoX    XoX    XoX  ",
    "   XX    XoX    XX   ",
    "         XoX         ",
    "         XoX         ",
    "       XXXoXXX       ",
    "       XoooooX       ",
    "        XoooX        ",
    "         XoX         ",
    "          X          ",
];

pub struct Picture {
    rows: &'static [&'static str],
    /// The hot spot, in the picture as drawn.
    pub hot: (i32, i32),
    /// Drawn turned a quarter (rows become columns), or mirrored.
    turned: bool,
    mirrored: bool,
}

impl Picture {
    /// A standard pointer's; None if it isn't one.
    pub fn of(id: u16) -> Option<Picture> {
        let p = |rows, hot, turned, mirrored| Some(Picture { rows, hot, turned, mirrored });
        match id {
            ARROW_ID => p(ARROW, (0, 0), false, false),
            IBEAM_ID => p(IBEAM, (4, 8), false, false),
            WAIT_ID => p(WAIT, (6, 9), false, false),
            CROSS_ID => p(CROSS, (8, 8), false, false),
            UP_ID => p(UP, (4, 0), false, false),
            SIZE_NWSE_ID => p(SIZE_NWSE, (6, 6), false, false),
            SIZE_NESW_ID => p(SIZE_NWSE, (6, 6), false, true),
            SIZE_WE_ID => p(SIZE_WE, (10, 4), false, false),
            SIZE_NS_ID => p(SIZE_WE, (4, 10), true, false),
            SIZE_ALL_ID => p(SIZE_ALL, (10, 10), false, false),
            NO_ID => p(NO, (8, 8), false, false),
            HAND_ID => p(HAND, (5, 0), false, false),
            STARTING_ID => p(STARTING, (0, 0), false, false),
            HELP_ID => p(HELP, (0, 0), false, false),
            _ => None,
        }
    }

    pub fn size(&self) -> (i32, i32) {
        let w = self.rows.iter().map(|r| r.len()).max().unwrap_or(0) as i32;
        let h = self.rows.len() as i32;
        if self.turned { (h, w) } else { (w, h) }
    }

    /// The colour at (x, y) of the picture as drawn; None where it's clear.
    pub fn at(&self, x: i32, y: i32) -> Option<u32> {
        let (w, _) = self.size();
        let x = if self.mirrored { w - 1 - x } else { x };
        let (col, row) = if self.turned { (y, x) } else { (x, y) };
        match self.rows.get(row as usize)?.as_bytes().get(col as usize)? {
            b'X' => Some(0x00_00_00),
            b'o' => Some(0xFF_FF_FF),
            _ => None,
        }
    }
}
