//! Alt+Tab: the window switcher.
//!
//! Holding Alt, Tab shows the open windows, most recently used first, with
//! the one behind the active window picked; each Tab picks the next
//! (Shift+Tab the one before, the arrow keys too) and letting go of Alt
//! switches to the picked window, bringing it back if it was minimized.
//! Esc closes the switcher without switching; Enter switches at once.
//!
//! Most recently used is the window manager's stacking order: focusing a
//! window raises it. Minimized windows come after the others, as on
//! Windows, whatever their place in the stack.
//!
//! Everything here runs in the GUI task (the key loop in main.rs and the
//! desktop's paint).

use alloc::string::String;
use alloc::vec::Vec;
use spin::Mutex;

use crate::gui::desktop::{WindowState, DESKTOP_WM};
use crate::gui::gui_toolkit::{Rect, Renderer, ACTIVE_THEME};

struct Switcher {
    /// (window id, title), in switching order.
    windows: Vec<(u32, String)>,
    pick: usize,
}

static SWITCHER: Mutex<Option<Switcher>> = Mutex::new(None);

const ROW_H: i32 = 28;
/// The most rows shown at once; more scroll with the pick.
const MAX_ROWS: usize = 12;

pub fn is_open() -> bool {
    SWITCHER.lock().is_some()
}

/// Alt+Tab (`back`: Alt+Shift+Tab). The first opens the switcher; the next
/// move the pick. False when there is no window to switch to: the key does
/// nothing then, as on Windows with no windows open.
pub fn tab(back: bool) -> bool {
    let mut g = SWITCHER.lock();
    if let Some(s) = g.as_mut() {
        step(s, back);
        return true;
    }
    let (windows, focused) = {
        let wm = DESKTOP_WM.lock();
        let mut ws: Vec<(bool, i32, u32, String)> = wm.windows.iter()
            .filter(|w| !w.frameless && w.taskbar)
            .map(|w| (w.state == WindowState::Minimized, w.z_order, w.id, w.title.clone()))
            .collect();
        // Showing ones first, the front-most first; then the minimized.
        ws.sort_by(|a, b| a.0.cmp(&b.0).then(b.1.cmp(&a.1)));
        (ws.into_iter().map(|(_, _, id, t)| (id, t)).collect::<Vec<_>>(), wm.focused_id)
    };
    if windows.is_empty() {
        return false;
    }
    let mut s = Switcher { windows, pick: 0 };
    // The active window is first: Alt+Tab goes to the one behind it (with
    // the desktop active, to the front-most window).
    if focused == Some(s.windows[0].0) {
        if back {
            s.pick = s.windows.len() - 1;
        } else {
            s.pick = 1 % s.windows.len();
        }
    } else if back {
        s.pick = s.windows.len() - 1;
    }
    *g = Some(s);
    true
}

fn step(s: &mut Switcher, back: bool) {
    let n = s.windows.len();
    s.pick = if back { (s.pick + n - 1) % n } else { (s.pick + 1) % n };
}

/// A key pressed while the switcher shows (Alt still held): Tab, the
/// arrows, Esc and Enter mean something; every other key is ignored, and
/// none of them reaches a window.
pub fn on_key(code: u16, shift: bool) {
    match code {
        0x0F => { let _ = tab(shift); }
        0xE04B | 0xE048 => {
            if let Some(s) = SWITCHER.lock().as_mut() { step(s, true); }
        }
        0xE04D | 0xE050 => {
            if let Some(s) = SWITCHER.lock().as_mut() { step(s, false); }
        }
        0x01 => cancel(),
        0x1C | 0xE01C => commit(),
        _ => {}
    }
}

/// Alt let go (or Enter): switch to the picked window.
pub fn commit() {
    let Some(s) = SWITCHER.lock().take() else { return };
    // A context menu open on the window being left closes.
    crate::gui::desktop::CONTEXT_MENU.lock().close();
    if let Some(&(id, _)) = s.windows.get(s.pick) {
        let mut wm = DESKTOP_WM.lock();
        if let Some(w) = wm.windows.iter_mut().find(|w| w.id == id) {
            if w.state == WindowState::Minimized {
                w.state = WindowState::Normal;
            }
            w.dirty = true;
            wm.focus(id);
            wm.z_order_dirty = true;
        }
    }
    // The program now active never had the Tab: its Alt isn't alone.
    crate::nt::user::mask_alt();
}

/// Esc: close the switcher, staying on the active window.
pub fn cancel() {
    *SWITCHER.lock() = None;
    // The Alt still held, let go, isn't Alt alone to the program either.
    crate::nt::user::mask_alt();
}

/// Drawn above the windows and the shell, centred on the screen.
pub fn paint() {
    let g = SWITCHER.lock();
    let Some(s) = g.as_ref() else { return };
    let r = Renderer::new(0);
    let p = ACTIVE_THEME.lock().palette;
    // On the main display.
    let (mx, sw, sh) = crate::gui::desktop::main_display();
    let (sw, sh) = (sw as i32, sh as i32);

    let rows = s.windows.len().min(MAX_ROWS);
    let widest = s.windows.iter().map(|(_, t)| r.text_width(t)).max().unwrap_or(0);
    let w = (widest + 48).clamp(260, (sw - 80).max(260));
    let h = 44 + rows as i32 * ROW_H + 12;
    let panel = Rect::new(mx + (sw - w) / 2, (sh - h) / 2, w as u32, h as u32);
    r.fill_rect(panel, p.surface);
    r.stroke_rect(panel, p.accent);
    r.draw_text("Switch to", panel.x + 16, panel.y + 16, p.text_secondary);

    // The rows shown: a page around the pick.
    let top = if s.pick >= rows { s.pick + 1 - rows } else { 0 };
    for (k, (_, title)) in s.windows.iter().enumerate().skip(top).take(rows) {
        let y = panel.y + 40 + (k - top) as i32 * ROW_H;
        let row = Rect::new(panel.x + 8, y, panel.w - 16, ROW_H as u32 - 2);
        if k == s.pick {
            r.fill_rect(row, p.selection);
        }
        let label = if title.is_empty() { String::from("(untitled)") } else { title.clone() };
        r.draw_text(&r.fit_text(&label, row.w as i32 - 16), row.x + 8, y + 7, p.text_primary);
    }
    // More than fit: a bar on the right.
    if s.windows.len() > rows {
        let n = s.windows.len() as i32;
        let list_h = rows as i32 * ROW_H;
        let bar_h = (list_h * rows as i32 / n).max(12);
        let bar_y = panel.y + 40 + (list_h - bar_h) * top as i32 / (n - rows as i32).max(1);
        r.fill_rect(Rect::new(panel.x + panel.w as i32 - 6, bar_y, 3, bar_h as u32), p.border);
    }
}
