//! Raw input: VEIL_USER_QUERY's questions about key and mouse events as the
//! devices send them, for dinput8.dll. Window messages carry neither the
//! mouse's own movement (the pointer stops at the screen's edges), nor its
//! middle button, nor keys pressed between two looks at GetAsyncKeyState.

/// `| since << 32`: the events after number `since`, to `out: *mut Batch`.
/// With `| FROM_NOW`, none of them: only the state and the number to start
/// reading from. A process gets none from before it first asked, nor any from
/// before the screen was locked or the user signed out.
pub const READ: u32 = 0x20;
pub const FROM_NOW: u32 = 1 << 8;
/// `| what << 8` (GRAB_* bits): what the calling program keeps to itself,
/// for DirectInput's exclusive level; what it had and doesn't name is given
/// back. out[0] is what it has: nothing unless one of its windows has the
/// keyboard. It lasts GRAB_MS, so a program keeps it by asking again, and one
/// that hangs or ends gives it back.
pub const GRAB: u32 = 0x21;
pub const GRAB_MS: u64 = 1000;
/// The mouse: the pointer stays where it is and no window gets its clicks.
pub const GRAB_MOUSE: u32 = 1;
/// The keyboard: its window gets no key messages.
pub const GRAB_KEYS: u32 = 2;
/// The Windows key does nothing (DISCL_NOWINKEY).
pub const GRAB_WIN_KEY: u32 = 4;

pub const KEY: u8 = 0;
pub const MOUSE: u8 = 1;

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct Event {
    /// Milliseconds since the start (GetTickCount's).
    pub time: u32,
    /// Its number.
    pub seq: u32,
    /// KEY or MOUSE.
    pub kind: u8,
    /// KEY: the set-1 scan code, with bit 7 for an extended key.
    pub code: u8,
    /// KEY: 1 pressed, 0 let go (repeats are left out).
    pub down: u8,
    /// MOUSE: the buttons down (bit 0 left, 1 right, 2 middle, 3 and 4 the
    /// side ones).
    pub buttons: u8,
    /// MOUSE: movement in the mouse's own counts, y down, and wheel notches,
    /// away from the user positive.
    pub dx: i32,
    pub dy: i32,
    pub wheel: i32,
}

pub const BATCH: usize = 64;

#[repr(C)]
#[derive(Clone, Copy)]
pub struct Batch {
    /// What to pass as `since` next time.
    pub next: u32,
    /// How many of `events` are filled in.
    pub count: u32,
    /// Events after `since` (and after the process first asked) that were
    /// already gone.
    pub lost: u32,
    /// 1 if one of the calling program's windows has the keyboard.
    pub focused: u32,
    /// The time now, as in the events.
    pub now: u32,
    /// The mouse buttons down now.
    pub buttons: u32,
    /// The keys down now, a bit each, by `code`.
    pub keys: [u32; 8],
    pub events: [Event; BATCH],
}
