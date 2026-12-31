// -----| "May this program go online?", plainly |-----
//
// net/online.rs asks; the shell shows the question (SHELL.VSH: `on_event
// ask_online`). This is for a shell script that has none, or with no shell
// running: the same question, drawn as the other plain dialogs are.

use alloc::format;
use core::sync::atomic::{AtomicU32, Ordering};

use crate::gfx::graphics::Color;
use crate::gui::desktop::main_display;
use crate::gui::gui_toolkit::{Rect, ACTIVE_THEME};
use crate::gui::install_dialog::{button, fit, text, PAD};
use crate::gui::ui::{commit_dirty_rect, draw_rect_atomic};
use crate::net::online::{self, View};

const W: i32 = 420;
const H: i32 = 140;
const BTN_W: i32 = 100;
const BTN_H: i32 = 26;

static SEEN: AtomicU32 = AtomicU32::new(0);

/// True once each time the question has changed (main loop: repaint).
pub fn changed() -> bool {
    // (Also when the shell turns out not to ask, or stops running.)
    let plain = !crate::vsh::shell::asks_online();
    let g = online::VIEWS.load(Ordering::Acquire) << 1 | plain as u32;
    let was = SEEN.swap(g, Ordering::Relaxed);
    was != g && (plain || was & 1 != 0)
}

fn current() -> Option<View> {
    if crate::vsh::shell::asks_online() {
        return None;
    }
    online::current()
}

pub fn visible() -> bool {
    current().is_some()
}

fn origin() -> (i32, i32) {
    let (mx, mw, mh) = main_display();
    (mx + (mw as i32 - W) / 2, ((mh as i32 - H) / 3).max(0))
}

/// (block, allow)
fn buttons() -> (Rect, Rect) {
    let (x, y) = origin();
    let by = y + H - BTN_H - 12;
    let at = |n: i32| Rect::new(x + W - n * (BTN_W + 10) - 4, by, BTN_W as u32, BTN_H as u32);
    (at(2), at(1))
}

pub fn paint() {
    let Some(q) = current() else { return };
    let p = ACTIVE_THEME.lock().palette;
    let (x, y) = origin();
    let (ux, uy) = (x.max(0) as usize, y as usize);
    draw_rect_atomic(ux, uy, W as usize, H as usize, p.surface);
    draw_rect_atomic(ux, uy, W as usize, 2, p.accent);
    draw_rect_atomic(ux, uy + H as usize - 1, W as usize, 1, p.border);
    draw_rect_atomic(ux, uy, 1, H as usize, p.border);
    draw_rect_atomic(ux + W as usize - 1, uy, 1, H as usize, p.border);
    let (tx, tw) = (x + PAD, W - 2 * PAD);
    text(&fit(&format!("Let {} go online?", q.name), tw), tx, y + 12, p.accent);
    text(&fit(&format!("It wants to reach {}.", q.place), tw), tx, y + 38, p.text_primary);
    text(&fit(&q.path, tw), tx, y + 60, p.text_secondary);
    let (block, allow) = buttons();
    button(&block, "Block", p.background, p.text_primary);
    let (r, g, b) = crate::gui::personal::text_on((p.accent.r, p.accent.g, p.accent.b));
    button(&allow, "Allow", p.accent, Color { r, g, b });
    commit_dirty_rect(ux, uy, W as usize, H as usize);
}

/// A press at (mx, my): true if the dialog took it.
pub fn handle_click(mx: i32, my: i32) -> bool {
    let Some(q) = current() else { return false };
    let (block, allow) = buttons();
    if block.contains(mx, my) || allow.contains(mx, my) {
        online::answer_soon(q.id, allow.contains(mx, my));
    }
    let (x, y) = origin();
    Rect::new(x, y, W as u32, H as u32).contains(mx, my)
}
