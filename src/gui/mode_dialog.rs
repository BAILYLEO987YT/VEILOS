// -----| The follow-or-stay popup on a mode switch |-----
//
// Shown after the system changes mode while some programs are not simply
// following (native/mode.rs): the native apps whose mode would change (they
// stay where they were until the user chooses here, "Follow" preselected),
// and the programs the user holds in the other mode ("Stay" preselected).
// Each row has Follow / Stay; Done (or the close box) applies the choices.
// Like the pairing dialog it isn't modal.

use alloc::string::String;
use core::sync::atomic::{AtomicU32, Ordering};

use crate::gui::desktop::{main_display, notify, NotifCategory};
use crate::gui::gui_toolkit::{Rect, ACTIVE_THEME};
use crate::gui::ui::{commit_dirty_rect, draw_rect_atomic};
use crate::gfx::graphics::Color;
use crate::native::mode::{self, Popup};
use crate::security::policy::mode_name;

const W: i32 = 440;
const ROW_H: i32 = 30;
/// Rows shown; the others keep what was preselected.
const ROWS_MAX: usize = 6;
const BTN_W: i32 = 64;
const BTN_H: i32 = 22;

static SEEN: AtomicU32 = AtomicU32::new(0);

/// True once each time what the popup shows has changed (main loop: repaint).
pub fn changed() -> bool {
    let g = mode::GENERATION.load(Ordering::Relaxed);
    SEEN.swap(g, Ordering::Relaxed) != g
}

pub fn visible() -> bool {
    mode::popup().is_some()
}

fn height(p: &Popup) -> i32 {
    let rows = p.rows.len().min(ROWS_MAX) as i32;
    let more = if p.rows.len() > ROWS_MAX { 20 } else { 0 };
    70 + rows * ROW_H + more + BTN_H + 24
}

fn origin(p: &Popup) -> (i32, i32) {
    let (mx, mw, mh) = main_display();
    (mx + (mw as i32 - W) / 2, ((mh as i32 - height(p)) / 3).max(0))
}

/// Row `i`'s Follow and Stay buttons.
fn row_buttons(p: &Popup, i: usize) -> (Rect, Rect) {
    let (x, y) = origin(p);
    let ry = y + 64 + i as i32 * ROW_H;
    let stay = Rect::new(x + W - BTN_W - 14, ry, BTN_W as u32, BTN_H as u32);
    let follow = Rect::new(x + W - 2 * BTN_W - 20, ry, BTN_W as u32, BTN_H as u32);
    (follow, stay)
}

fn done_button(p: &Popup) -> Rect {
    let (x, y) = origin(p);
    Rect::new(x + W - 100 - 14, y + height(p) - BTN_H - 12, 100, BTN_H as u32)
}

fn close_box(p: &Popup) -> Rect {
    let (x, y) = origin(p);
    Rect::new(x + W - 26, y + 8, 18, 18)
}

fn text(s: &str, x: i32, y: i32, c: Color) {
    crate::gui::text::draw(crate::gui::text::Face::Ui, s, x, y, c);
}

fn button(r: &Rect, label: &str, fill: Color, fg: Color) {
    draw_rect_atomic(r.x.max(0) as usize, r.y.max(0) as usize, r.w as usize, r.h as usize, fill);
    let tw = crate::gui::text::measure(crate::gui::text::Face::Ui, label).max(0);
    text(label, r.x + (r.w as i32 - tw) / 2, r.y + 4, fg);
}

/// `s` cut to fit `px` pixels.
fn fit(s: &str, px: i32) -> String {
    let face = crate::gui::text::Face::Ui;
    if crate::gui::text::measure(face, s) <= px {
        return String::from(s);
    }
    let mut out = String::new();
    for c in s.chars() {
        out.push(c);
        if crate::gui::text::measure(face, &out) > px - 12 {
            out.pop();
            break;
        }
    }
    out.push_str("...");
    out
}

pub fn paint() {
    let Some(pop) = mode::popup() else { return };
    let p = ACTIVE_THEME.lock().palette;
    let (x, y) = origin(&pop);
    let h = height(&pop);
    let (ux, uy) = (x.max(0) as usize, y.max(0) as usize);
    draw_rect_atomic(ux, uy, W as usize, h as usize, p.surface);
    draw_rect_atomic(ux, uy, W as usize, 2, p.accent);
    draw_rect_atomic(ux, uy + h as usize - 1, W as usize, 1, p.border);
    draw_rect_atomic(ux, uy, 1, h as usize, p.border);
    draw_rect_atomic(ux + W as usize - 1, uy, 1, h as usize, p.border);

    let tx = x + 16;
    text(&alloc::format!("The system is now in {} Mode", mode_name(pop.to)), tx, y + 12, p.accent);
    text("Should these programs follow it, or stay where they are?", tx, y + 36, p.text_secondary);
    let cb = close_box(&pop);
    text("x", cb.x + 5, cb.y + 1, p.text_secondary);

    for (i, r) in pop.rows.iter().take(ROWS_MAX).enumerate() {
        let (follow, stay) = row_buttons(&pop, i);
        let line = alloc::format!("{}  ({} Mode)", r.name, mode_name(r.from));
        text(&fit(&line, follow.x - tx - 8), tx, follow.y + 4, p.text_primary);
        let (on, off) = ((p.accent, p.titlebar_text), (p.background, p.text_primary));
        let (f, s) = if r.stay { (off, on) } else { (on, off) };
        button(&follow, "Follow", f.0, f.1);
        button(&stay, "Stay", s.0, s.1);
    }
    if pop.rows.len() > ROWS_MAX {
        let more = pop.rows.len() - ROWS_MAX;
        text(&alloc::format!("and {} more (as preselected; MODE in the terminal)", more), tx, y + 64 + ROWS_MAX as i32 * ROW_H, p.text_secondary);
    }
    let done = done_button(&pop);
    button(&done, "Done", p.accent, p.titlebar_text);
    commit_dirty_rect(ux, uy, W as usize, h as usize);
}

fn finish() {
    let lines = mode::finish_popup();
    if !lines.is_empty() {
        notify(NotifCategory::Info, "Mode", &lines.join(" "));
    }
}

/// A press at (mx, my): true if the popup took it.
pub fn handle_click(mx: i32, my: i32) -> bool {
    let Some(pop) = mode::popup() else { return false };
    if done_button(&pop).contains(mx, my) || close_box(&pop).contains(mx, my) {
        finish();
        return true;
    }
    for (i, r) in pop.rows.iter().take(ROWS_MAX).enumerate() {
        let (follow, stay) = row_buttons(&pop, i);
        if follow.contains(mx, my) {
            mode::choose(r.pid, false);
            return true;
        }
        if stay.contains(mx, my) {
            mode::choose(r.pid, true);
            return true;
        }
    }
    let (x, y) = origin(&pop);
    Rect::new(x, y, W as u32, height(&pop) as u32).contains(mx, my)
}
