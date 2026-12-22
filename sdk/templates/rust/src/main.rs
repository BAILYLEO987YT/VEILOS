//! A native VEILOS app in Rust: a window with a counter that it keeps in a
//! file, `count.txt`, in its own folder.
//!
//! - The window's content comes from `ui.vsh`. This program only opens the
//!   window, answers what its buttons emit (`add` with a number, `reset`),
//!   and writes the script variables `count` and `status`.
//! - A native app is `#![no_std]` with `alloc`: `String`, `Vec`, `format!`
//!   and `Box` work; `std` doesn't. The `veil` crate is the rest.
//!
//! `build.sh` builds it, packs it with `veil.toml` and makes the package.
#![no_std]
#![no_main]

extern crate alloc;

use alloc::format;
use veil::fs::{self, open, File};
use veil::ui::{Event, EventValue, Value, Window};

veil::main!(main);

/// Relative paths start at the app's own folder.
const COUNT_FILE: &str = "count.txt";

/// The saved count; `Ok(None)` the first time, before there is a file.
fn load_count() -> veil::Result<Option<i64>> {
    let file = match File::open(COUNT_FILE, open::READ) {
        Ok(f) => f,
        Err(e) if fs::is_not_found(&e) => return Ok(None),
        Err(e) => return Err(e),
    };
    let bytes = file.read_all()?;
    let text = core::str::from_utf8(&bytes).unwrap_or("").trim();
    Ok(Some(text.parse().unwrap_or(0)))
}

fn save_count(count: i64) -> veil::Result<()> {
    let file = File::open(COUNT_FILE, open::WRITE | open::CREATE | open::TRUNCATE)?;
    file.write_at(0, format!("{}", count).as_bytes())?;
    Ok(())
}

fn status(win: &Window, text: &str) {
    let _ = win.set("status", Value::Str(text));
}

fn main() -> i32 {
    // "": the window takes the app's name from the manifest.
    let win = match Window::open("", 320, 150) {
        Ok(w) => w,
        Err(e) => {
            // With `console = false` this goes to the kernel log, as
            // "[NATIVE <pid>] ...": DMESG NATIVE in the terminal shows it.
            veil::println!("The window didn't open: {} (is ui.script in the manifest?)", e);
            return e.0 as i32;
        }
    };

    let mut count = match load_count() {
        Ok(Some(n)) => {
            status(&win, "Loaded from count.txt.");
            n
        }
        Ok(None) => {
            status(&win, "Starting at 0.");
            0
        }
        Err(e) => {
            status(&win, &format!("count.txt didn't load: {}", e));
            0
        }
    };
    let _ = win.set("count", Value::Int(count));

    loop {
        let got = match win.next_event(None) {
            Ok(r) => r,
            Err(_) => break, // the window is gone
        };
        match got.event {
            Event::Close => break,
            Event::Emit { name, value } => {
                match (name.as_str(), value) {
                    ("add", EventValue::Int(n)) => count += n,
                    ("reset", _) => count = 0,
                    _ => continue, // an event this program doesn't know
                }
                let _ = win.set("count", Value::Int(count));
                match save_count(count) {
                    Ok(()) => status(&win, "Saved."),
                    Err(e) => status(&win, &format!("Not saved: {}", e)),
                }
            }
            // A problem in ui.vsh: into the kernel log (DMESG ui.vsh).
            Event::Error(msg) => veil::println!("ui.vsh: {}", msg),
            // Keys, canvases and the rest don't matter to this app.
            _ => {}
        }
    }
    drop(win);
    0
}
