// -----| "Get a browser" |-----
//
// The dialog of sys/browser: what it says and its buttons come from there
// (`view`); this draws them and takes the presses. Not modal: the desktop
// works underneath, and what's going on goes on when it's closed.

use core::sync::atomic::{AtomicU32, Ordering};

use crate::gui::desktop::main_display;
use crate::gui::gui_toolkit::{Rect, ACTIVE_THEME};
use crate::gui::install_dialog::{button, fit, text, PAD};
use crate::gui::ui::{commit_dirty_rect, draw_rect_atomic};
use crate::sys::browser;
use crate::vsh::system_api::lines_of;

const W: i32 = 480;
const H: i32 = 250;
const BTN_W: i32 = 130;
const BTN_H: i32 = 26;
const LINE: i32 = 18;
/// What fits in a line of the text.
const CHARS: usize = 54;

static SEEN: AtomicU32 = AtomicU32::new(0);

/// True once each time what the dialog shows has changed (main loop:
/// repaint).
pub fn changed() -> bool {
    let g = browser::GENERATION.load(Ordering::Relaxed);
    SEEN.swap(g, Ordering::Relaxed) != g
}

fn origin() -> (i32, i32) {
    let (mx, mw, mh) = main_display();
    (mx + (mw as i32 - W) / 2, (mh as i32 - H) / 3)
}

/// (left, right)
fn buttons() -> (Rect, Rect) {
    let (x, y) = origin();
    let by = y + H - BTN_H - 12;
    let at = |n: i32| Rect::new(x + W - n * (BTN_W + 12), by, BTN_W as u32, BTN_H as u32);
    (at(2), at(1))
}

pub fn paint() {
    if !browser::visible() {
        return;
    }
    let v = browser::view();
    let p = ACTIVE_THEME.lock().palette;
    let (x, y) = origin();
    let (ux, uy) = (x.max(0) as usize, y.max(0) as usize);
    draw_rect_atomic(ux, uy, W as usize, H as usize, p.border);
    draw_rect_atomic(ux + 1, uy + 1, W as usize - 2, H as usize - 2, p.surface);
    draw_rect_atomic(ux, uy, W as usize, 2, p.accent);
    let (tx, tw) = (x + PAD, W - 2 * PAD);
    text(v.title, tx, y + 12, p.accent);
    text(&fit(&v.head, tw), tx, y + 36, p.text_primary);
    let mut ty = y + 64;
    for (i, (warn, t)) in v.text.iter().enumerate() {
        for l in lines_of(t, CHARS) {
            if ty + LINE <= y + H - BTN_H - 16 {
                text(&fit(&l, tw), tx, ty, if *warn { p.warning } else { p.text_secondary });
            }
            ty += LINE;
        }
        ty += 6;
        if let (0, Some(part)) = (i, v.part) {
            draw_rect_atomic(tx.max(0) as usize, ty.max(0) as usize, tw as usize, 10, p.background);
            let filled = (tw as u64 * part.min(100) / 100) as usize;
            if filled > 0 {
                draw_rect_atomic(tx.max(0) as usize, ty.max(0) as usize, filled, 10, p.accent);
            }
            ty += 22;
        }
    }
    let (left, right) = buttons();
    if let Some((label, _)) = v.left {
        button(&left, label, p.background, p.text_primary);
    }
    if let Some((label, _)) = v.right {
        button(&right, label, p.accent, p.titlebar_text);
    }
    commit_dirty_rect(ux, uy, W as usize, H as usize);
}

/// A press at (mx, my): true if the dialog took it.
pub fn handle_click(mx: i32, my: i32) -> bool {
    if !browser::visible() {
        return false;
    }
    let v = browser::view();
    let (left, right) = buttons();
    let pressed = v.left.filter(|_| left.contains(mx, my)).or(v.right.filter(|_| right.contains(mx, my)));
    if let Some((_, act)) = pressed {
        browser::act(act);
        crate::gui::ui::request_full_repaint();
        return true;
    }
    let (x, y) = origin();
    Rect::new(x, y, W as u32, H as u32).contains(mx, my)
}
