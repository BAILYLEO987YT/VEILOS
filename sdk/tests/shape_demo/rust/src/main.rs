//! shape_demo: step N4's sample app (NATIVE_ABI_DESIGN.md §6).
//!
//! It opens two windows, each on a thread of its own: "Rounded" (16 px
//! corners, a title bar and buttons its script draws) and "Masked" (the
//! outline of `mask.png`, a disc with a hole). Both come from `ui.vsh`,
//! which tells them apart by `WINDOW_TITLE`. Each counts the clicks its
//! window emits and writes `clicks` back. The app ends when both windows
//! are closed.
#![no_std]
#![no_main]

extern crate alloc;

use veil::ui::{Event, Value, Window};

veil::main!(main);

/// Runs one window until it is closed: 0, or the status it couldn't open
/// with.
fn run(title: &str, width: u32, height: u32) -> u32 {
    let win = match Window::open(title, width, height) {
        Ok(w) => w,
        Err(e) => return e.0 as u32,
    };
    let mut clicks: i64 = 0;
    loop {
        let got = match win.next_event(None) {
            Ok(r) => r,
            Err(_) => break,
        };
        match got.event {
            Event::Emit { name, .. } if name == "click" => {
                clicks += 1;
                let _ = win.set("clicks", Value::Int(clicks));
            }
            Event::Close => break,
            // Script errors are in the kernel's log ([APPUI]); the rest
            // (keys, a reload) need nothing here.
            _ => {}
        }
    }
    0
}

fn main() -> i32 {
    // The masked window's size is its mask's (300 x 300): the size asked
    // for here is its content's only without a mask.
    let masked = veil::thread::spawn(|| run("Masked", 300, 300));
    let rounded = run("Rounded", 440, 300);
    let masked = match masked {
        Ok(t) => t.join().unwrap_or(1),
        Err(e) => e.0 as u32,
    };
    (rounded | masked) as i32
}
