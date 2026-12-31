//! How the mouse and the touchpad behave, as each user likes it (Settings,
//! Mouse and touchpad): how fast the pointer goes, which way they scroll, and
//! whether a tap clicks. Kept with the user's look (gui/personal.rs); with
//! nobody signed in it's as it comes.
//!
//! `apply` puts a user's choices in force. They're read where the movement
//! is: in the mouse's interrupts (task/mouse.rs, usb/hid.rs) and by the
//! touchpad's thread, so atomics only.

use alloc::format;
use alloc::string::String;
use core::sync::atomic::{AtomicBool, AtomicI32, Ordering};

use crate::drivers::touchpad::gestures;

/// A speed of 1, in the parts speeds are given in.
pub const ONE: i32 = 32;
/// The pointer speeds to choose from, 1 to 10: ten of the twenty Windows has
/// (4, 5, 6, 8, 10, 12, 14, 16, 18 and 20), so 1/4 to 3 1/2.
const SPEEDS: [i32; 10] = [8, 12, 16, 24, ONE, 48, 64, 80, 96, 112];
pub const FASTEST: u8 = SPEEDS.len() as u8;
/// The one that is a speed of 1.
pub const USUAL: u8 = 5;

/// What a user chose.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Choices {
    /// 1 to FASTEST.
    pub mouse_speed: u8,
    /// The wheel turned towards the user shows what's further up.
    pub wheel_reversed: bool,
    /// 1 to FASTEST.
    pub pad_speed: u8,
    /// Two fingers move the page as they'd move paper, not as a wheel does.
    pub pad_page_follows: bool,
    pub pad_tap: bool,
}

impl Choices {
    pub const fn default() -> Choices {
        Choices { mouse_speed: USUAL, wheel_reversed: false, pad_speed: USUAL, pad_page_follows: true, pad_tap: true }
    }

    /// One line of the file, if it's one of these; what can't be is left out.
    pub fn read(&mut self, key: &str, value: &str) {
        let speed = || value.parse().ok().filter(|s| (1..=FASTEST).contains(s));
        let yes = || match value {
            "yes" => Some(true),
            "no" => Some(false),
            _ => None,
        };
        fn set<T>(to: &mut T, v: Option<T>) {
            if let Some(v) = v {
                *to = v;
            }
        }
        match key {
            "mouse_speed" => set(&mut self.mouse_speed, speed()),
            "wheel_reversed" => set(&mut self.wheel_reversed, yes()),
            "touchpad_speed" => set(&mut self.pad_speed, speed()),
            "touchpad_page_follows" => set(&mut self.pad_page_follows, yes()),
            "touchpad_tap" => set(&mut self.pad_tap, yes()),
            _ => {}
        }
    }

    /// The lines for what isn't as it comes.
    pub fn lines(&self) -> String {
        let usual = Choices::default();
        let mut out = String::new();
        for (key, now, then) in [("mouse_speed", self.mouse_speed, usual.mouse_speed), ("touchpad_speed", self.pad_speed, usual.pad_speed)] {
            if now != then {
                out.push_str(&format!("{}={}\n", key, now));
            }
        }
        for (key, now, then) in [
            ("wheel_reversed", self.wheel_reversed, usual.wheel_reversed),
            ("touchpad_page_follows", self.pad_page_follows, usual.pad_page_follows),
            ("touchpad_tap", self.pad_tap, usual.pad_tap),
        ] {
            if now != then {
                out.push_str(&format!("{}={}\n", key, if now { "yes" } else { "no" }));
            }
        }
        out
    }
}

/// A speed chosen (1 to FASTEST), in parts of ONE.
fn parts(speed: u8) -> i32 {
    SPEEDS.get((speed as usize).wrapping_sub(1)).copied().unwrap_or(ONE)
}

static MOUSE_SPEED: AtomicI32 = AtomicI32::new(ONE);
static WHEEL_REVERSED: AtomicBool = AtomicBool::new(false);
static PAD_SPEED: AtomicI32 = AtomicI32::new(ONE);
static PAD_PAGE_FOLLOWS: AtomicBool = AtomicBool::new(true);
static PAD_TAP: AtomicBool = AtomicBool::new(true);

pub fn apply(c: &Choices) {
    MOUSE_SPEED.store(parts(c.mouse_speed), Ordering::Relaxed);
    WHEEL_REVERSED.store(c.wheel_reversed, Ordering::Relaxed);
    PAD_SPEED.store(parts(c.pad_speed), Ordering::Relaxed);
    PAD_PAGE_FOLLOWS.store(c.pad_page_follows, Ordering::Relaxed);
    PAD_TAP.store(c.pad_tap, Ordering::Relaxed);
}

/// How fast a mouse moves the pointer, in parts of ONE.
pub fn mouse_speed() -> i32 {
    MOUSE_SPEED.load(Ordering::Relaxed)
}

/// A mouse's wheel, the way the user has it.
pub fn wheel(turned: i32) -> i32 {
    if WHEEL_REVERSED.load(Ordering::Relaxed) { -turned } else { turned }
}

/// What fingers on the touchpad are to mean.
pub fn touchpad() -> gestures::Settings {
    gestures::Settings {
        speed: PAD_SPEED.load(Ordering::Relaxed),
        page_follows: PAD_PAGE_FOLLOWS.load(Ordering::Relaxed),
        tap: PAD_TAP.load(Ordering::Relaxed),
    }
}
