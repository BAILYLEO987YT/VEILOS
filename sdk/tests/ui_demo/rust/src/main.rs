//! ui_demo: step N3's sample app (NATIVE_ABI_DESIGN.md §6).
//!
//! Its window is defined entirely by `ui.vsh` (in its folder) and the
//! user's override. The app only answers what the window emits (`add`,
//! `reset`), writes the script variables `count` and `status`, and draws in
//! the canvas `view`: a gradient, and dots where the pointer presses or
//! drags. `c` clears the drawing. Closing the window ends the app.
#![no_std]
#![no_main]

extern crate alloc;

use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;
use veil::ui::{Event, EventValue, Pointer, Value, Window};

veil::main!(main);

/// The canvas's pixels (0xAARRGGBB), as big as the canvas.
struct Drawing {
    w: u32,
    h: u32,
    px: Vec<u32>,
}

impl Drawing {
    fn new(w: u32, h: u32) -> Drawing {
        let mut d = Drawing { w, h, px: vec![0; (w as usize) * (h as usize)] };
        d.clear();
        d
    }

    /// A dark blue-to-teal gradient.
    fn clear(&mut self) {
        for y in 0..self.h {
            for x in 0..self.w {
                let r = 20 + (x * 40 / self.w.max(1));
                let g = 30 + (y * 90 / self.h.max(1));
                let b = 70 + (x * 60 / self.w.max(1));
                self.px[(y * self.w + x) as usize] = 0xFF00_0000 | r << 16 | g << 8 | b;
            }
        }
    }

    /// A filled circle of radius 4 at (cx, cy), half see-through.
    fn dot(&mut self, cx: i32, cy: i32) {
        for dy in -4i32..=4 {
            for dx in -4i32..=4 {
                if dx * dx + dy * dy > 16 {
                    continue;
                }
                let (x, y) = (cx + dx, cy + dy);
                if x < 0 || y < 0 || x >= self.w as i32 || y >= self.h as i32 {
                    continue;
                }
                let p = &mut self.px[(y as u32 * self.w + x as u32) as usize];
                // Half way to white.
                let mix = |c: u32| (c + 255) / 2;
                *p = 0xFF00_0000 | mix(*p >> 16 & 0xFF) << 16 | mix(*p >> 8 & 0xFF) << 8 | mix(*p & 0xFF);
            }
        }
    }

    fn present(&self, win: &Window) {
        if self.w > 0 && self.h > 0 {
            let _ = win.present("view", &self.px, self.w, self.h, self.w);
        }
    }
}

fn status(win: &Window, text: &str) {
    let _ = win.set("status", Value::Str(text));
}

fn main() -> i32 {
    let win = match Window::open("UI demo", 520, 420) {
        Ok(w) => w,
        Err(e) => return e.0 as i32,
    };
    let mut count: i64 = 0;
    let mut drawing: Option<Drawing> = None;
    let mut errors = 0u32;
    loop {
        let got = match win.next_event(None) {
            Ok(r) => r,
            // The window went (the app's end is under way).
            Err(_) => break,
        };
        match got.event {
            Event::Emit { name, value } => match (name.as_str(), value) {
                ("add", EventValue::Int(n)) => {
                    count += n;
                    let _ = win.set("count", Value::Int(count));
                    status(&win, &format!("Added {}.", n));
                }
                ("reset", _) => {
                    count = 0;
                    let _ = win.set("count", Value::Int(0));
                    status(&win, "Back to 0.");
                }
                (other, _) => status(&win, &format!("The script emitted '{}', which this app doesn't know.", other)),
            },
            Event::Canvas { id, width, height } if id == "view" => {
                // A new size (or a reload, which empties it): drawn again.
                let d = Drawing::new(width, height);
                d.present(&win);
                drawing = Some(d);
            }
            Event::Pointer { id, action, x, y } if id == "view" => {
                if let Some(d) = drawing.as_mut() {
                    if action != Pointer::Release {
                        d.dot(x, y);
                        d.present(&win);
                    }
                }
                if action == Pointer::Release {
                    status(&win, &format!("Drew up to ({}, {}). Press c to clear.", x, y));
                }
            }
            Event::Key { ch: Some('c'), .. } | Event::Key { ch: Some('C'), .. } => {
                if let Some(d) = drawing.as_mut() {
                    d.clear();
                    d.present(&win);
                }
                status(&win, "Cleared.");
            }
            Event::Key { ch, name } => {
                let what: String = match ch {
                    Some(c) => format!("'{}'", c),
                    None => name,
                };
                status(&win, &format!("Key {}.", what));
            }
            Event::Reloaded => status(&win, "The window's scripts loaded again."),
            Event::Error(msg) => {
                // Said in the window too, while that works (the kernel's log
                // has every one).
                errors += 1;
                if errors <= 3 {
                    status(&win, &format!("Script error: {}", msg));
                }
            }
            Event::Close => break,
            // Its script has no field elements, so it gets no Field events.
            Event::Canvas { .. } | Event::Pointer { .. } | Event::Field { .. } => {}
        }
    }
    drop(win);
    0
}
