//! Laptop touchpads on an I2C bus (HID over I2C): the pointer, taps, and
//! scrolling with two fingers.
//!
//! Firmware makes most of these look like a PS/2 mouse, which has no
//! scrolling, until somebody talks to them over I2C. sys/acpi.rs finds them
//! in the firmware's tables and calls `start`; from there a thread of its
//! own has the controller (`i2c`), the touchpad (`device`) and what fingers
//! mean (`gestures`). If anything in that fails, the touchpad is left, or
//! made again, the PS/2 mouse it was.
//!
//! The touchpad is asked whether it has something to say, often while it's
//! touched: its interrupt comes through the chipset's GPIO pins, which
//! VEILOS has no driver for.

pub mod device;
pub mod firmware;
pub mod gestures;
pub mod i2c;

/// Talking to one device on an I2C bus.
pub trait Bus {
    /// Write `send`, then (without letting the bus go) read all of `receive`.
    fn transfer(&mut self, send: &[u8], receive: &mut [u8]) -> Result<(), &'static str>;
    fn sleep_ms(&mut self, ms: u64);
}

#[cfg(target_os = "none")]
mod run;
#[cfg(target_os = "none")]
pub use run::{after_wake, present, start, works};
