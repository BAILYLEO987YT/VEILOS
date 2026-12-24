//! VEILOS `dinput8.dll` and, forwarded to it, `dinput.dll`: DirectInput 1 to
//! 8, for the keyboard and the mouse.
//!
//!   com.rs     GUIDs, result codes and the interface objects
//!   object.rs  IDirectInput8 (and 1, 2, 7): enumeration, creation; the
//!              exports; the class factory CoCreateInstance uses
//!   device.rs  IDirectInputDevice8 (and 1, 2, 7): formats, properties,
//!              cooperative levels, acquiring, immediate and buffered data
//!   objects.rs what a keyboard and a mouse are made of
//!   raw.rs     the kernel's input events (nt_abi::raw_input), and the thread
//!              that signals SetEventNotification's events
//!
//! There are no game controllers: VEILOS has no driver for one, so none is
//! enumerated. Force feedback and action maps belong to controllers; those
//! calls fail as they do on Windows for a keyboard or mouse.

#![no_std]
#![allow(non_snake_case, clippy::missing_safety_doc, clippy::too_many_arguments)]

extern crate alloc;

#[path = "../../dllrt.rs"]
mod dllrt;
mod com;
mod device;
mod object;
mod objects;
mod raw;

#[no_mangle]
pub extern "system" fn DllMain(_module: usize, _reason: u32, _reserved: usize) -> i32 {
    1
}
