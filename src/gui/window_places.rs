//! Where the built-in apps' windows were: each opens where its last window
//! was closed (moved, sized, maximized), as Notepad does on Windows. Kept
//! per user in `<home>/windows.cfg`, read at sign-in.
//!
//! The places are taken from the windows as they stand (`tick`, each turn of
//! the GUI loop), not when one closes: a window can be closed from the timer
//! interrupt (poll_input), where nothing can be written. The one in front
//! of an app's windows is the one kept, so after the last of them closes,
//! its place is the one remembered. They are written once the pointer is let
//! go and a second has passed, not during a drag.
//!
//! A place no longer on any display (one was taken away) isn't used: the
//! app's own place is.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicU64, Ordering};
use spin::Mutex;

use crate::fs::vfs::VFS;
use crate::gui::desktop::{displays, WindowState, DESKTOP_WM};
use crate::gui::gui_toolkit::Rect;
use crate::userland::apps::join_in;

const FILE: &str = "windows.cfg";
const HEADER: &str = "VWP1";

#[derive(Clone, Copy, PartialEq, Eq)]
struct Place {
    /// Its size and place when not maximized.
    rect: Rect,
    maximized: bool,
}

struct Places {
    home: String,
    list: Vec<(String, Place)>,
    /// Changed since written, and when.
    dirty: bool,
}

static PLACES: Mutex<Option<Places>> = Mutex::new(None);
static CHANGED_AT: AtomicU64 = AtomicU64::new(0);
const WRITE_AFTER_MS: u64 = 1000;

/// Someone signed in: their places (none yet: the apps' own).
pub fn start_session(home: Option<String>) {
    let Some(home) = home else {
        *PLACES.lock() = None;
        return;
    };
    let mut list = Vec::new();
    if let Some(text) = VFS.read_file(&join_in(&home, FILE)).ok().and_then(|b| String::from_utf8(b).ok()) {
        let mut lines = text.lines();
        if lines.next() == Some(HEADER) {
            for line in lines {
                let Some((app, rest)) = line.split_once('\t') else { continue };
                let n: Vec<i64> = rest.split(' ').filter_map(|v| v.parse().ok()).collect();
                if let [x, y, w, h, m] = n[..] {
                    if w > 0 && h > 0 {
                        list.push((String::from(app), Place {
                            rect: Rect::new(x as i32, y as i32, w as u32, h as u32),
                            maximized: m != 0,
                        }));
                    }
                }
            }
        }
    }
    *PLACES.lock() = Some(Places { home, list, dirty: false });
}

/// Signing out: what changed is written, and the places are forgotten.
pub fn end_session() {
    if let Some(p) = PLACES.lock().take() {
        if p.dirty {
            write(&p);
        }
    }
}

fn write(p: &Places) {
    let mut text = String::from(HEADER);
    text.push('\n');
    for (app, pl) in &p.list {
        let r = pl.rect;
        text.push_str(&format!("{}\t{} {} {} {} {}\n", app, r.x, r.y, r.w, r.h, pl.maximized as u8));
    }
    if VFS.write_file(&join_in(&p.home, FILE), text.as_bytes()).is_err() {
        crate::serial_println!("[WINDOWS] {} couldn't be written", FILE);
    }
}

/// Is enough of `r`'s title bar on a display to take hold of it?
fn reachable(r: &Rect) -> bool {
    const GRIP: i32 = 48;
    let (top, bottom) = crate::gui::desktop::work_of(crate::gui::desktop::display_of(r));
    if r.y < top || r.y + 24 > bottom {
        return false;
    }
    displays().iter().any(|&(dx, dw, dh)| {
        let left = r.x.max(dx);
        let right = (r.x + r.w as i32).min(dx + dw as i32);
        right - left >= GRIP && r.y + 24 <= dh as i32
    })
}

/// Where `app`'s window opens: its last place, and whether it was
/// maximized; None for its own place. (Called with DESKTOP_WM held.)
pub fn recall(app: &str) -> Option<(Rect, bool)> {
    let g = PLACES.try_lock()?;
    let (_, p) = g.as_ref()?.list.iter().find(|(a, _)| a == app)?;
    reachable(&p.rect).then_some((p.rect, p.maximized))
}

/// The GUI loop: take the places of the apps' windows as they stand, and
/// write them once they have stayed put a second with no button held.
pub fn tick(ms: u64) {
    let mut changed = false;
    {
        let Some(wm) = DESKTOP_WM.try_lock() else { return };
        let mut g = PLACES.lock();
        let Some(p) = g.as_mut() else { return };
        // Back to front: the one in front of an app's windows is kept.
        let mut ws: Vec<_> = wm.windows.iter()
            .filter(|w| !w.app.is_empty() && w.state != WindowState::Minimized)
            .collect();
        ws.sort_by_key(|w| w.z_order);
        let mut seen: Vec<&str> = Vec::new();
        for w in ws.into_iter().rev() {
            if seen.contains(&w.app) {
                continue;
            }
            seen.push(w.app);
            let place = match w.state {
                WindowState::Maximized => Place { rect: w.saved_rect, maximized: true },
                _ => Place { rect: w.rect, maximized: false },
            };
            match p.list.iter_mut().find(|(a, _)| a == w.app) {
                Some((_, old)) if *old == place => {}
                Some((_, old)) => { *old = place; changed = true; }
                None => { p.list.push((String::from(w.app), place)); changed = true; }
            }
        }
        if changed {
            p.dirty = true;
        }
    }
    if changed {
        CHANGED_AT.store(ms, Ordering::Relaxed);
        return;
    }
    let (left, right) = crate::task::mouse::buttons();
    if left || right || ms.saturating_sub(CHANGED_AT.load(Ordering::Relaxed)) < WRITE_AFTER_MS {
        return;
    }
    let mut g = PLACES.lock();
    if let Some(p) = g.as_mut().filter(|p| p.dirty) {
        p.dirty = false;
        write(p);
    }
}
