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
use crate::gui::look::{self, Kind};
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

fn button(r: &Rect, label: &str, kind: Kind) {
    look::button(*r, label, kind, &ACTIVE_THEME.lock().palette);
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
    look::panel(Rect::new(x, y, W as u32, h as u32), &p);

    let tx = x + 16;
    look::title(&alloc::format!("The system is now in {} Mode", mode_name(pop.to)), tx, y + 14, W - 60, &p);
    text("Should these programs follow it, or stay where they are?", tx, y + 36, p.text_secondary);
    let cb = close_box(&pop);
    let sign = look::button_box(cb, Kind::Bare, look::hovered(cb), &p);
    look::close_icon(cb.x + cb.w as i32 / 2, cb.y + cb.h as i32 / 2, sign);

    for (i, r) in pop.rows.iter().take(ROWS_MAX).enumerate() {
        let (follow, stay) = row_buttons(&pop, i);
        let line = alloc::format!("{}  ({} Mode)", r.name, mode_name(r.from));
        text(&fit(&line, follow.x - tx - 8), tx, follow.y + 4, p.text_primary);
        button(&follow, "Follow", Kind::main(!r.stay));
        button(&stay, "Stay", Kind::main(r.stay));
    }
    if pop.rows.len() > ROWS_MAX {
        let more = pop.rows.len() - ROWS_MAX;
        text(&alloc::format!("and {} more (as preselected; MODE in the terminal)", more), tx, y + 64 + ROWS_MAX as i32 * ROW_H, p.text_secondary);
    }
    let done = done_button(&pop);
    button(&done, "Done", Kind::Main);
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
