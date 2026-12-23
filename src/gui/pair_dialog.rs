// -----| The mesh pairing dialog |-----
//
// Shown while a pairing (net/mesh_pair.rs) is under way: the other node's
// name and fingerprint, and the six-digit code to compare with the other
// machine's screen. "Codes match" confirms here; the pairing finishes when
// both machines have confirmed. It's not modal: the rest of the desktop
// (the terminal's MESH PAIR CONFIRM included) still works underneath.
//
// Desktop only: on the login and lock screens nobody who may pair is
// signed in, so the dialog waits (and the pairing times out on its own).

use core::sync::atomic::{AtomicU32, Ordering};

use crate::gfx::graphics::Color;
use crate::gui::desktop::{main_display, notify, NotifCategory};
use crate::gui::gui_toolkit::{Rect, ACTIVE_THEME};
use crate::gui::ui::{commit_dirty_rect, draw_rect_atomic};
use crate::net::mesh_pair::{self, format_code, Phase, View};

const W: i32 = 380;
const H: i32 = 156;
const BTN_W: i32 = 120;
const BTN_H: i32 = 26;

static SEEN: AtomicU32 = AtomicU32::new(0);

/// True once each time what the dialog shows has changed (main loop:
/// repaint).
pub fn changed() -> bool {
    let g = mesh_pair::GENERATION.load(Ordering::Relaxed);
    SEEN.swap(g, Ordering::Relaxed) != g
}

/// What to show, if anything. A responder's handshake isn't shown (nothing
/// to say yet; it might be a port scan).
fn current() -> Option<View> {
    let v = mesh_pair::view()?;
    if v.phase == Phase::Handshake && !v.initiator {
        return None;
    }
    Some(v)
}

pub fn visible() -> bool {
    current().is_some()
}

fn origin() -> (i32, i32) {
    let (mx, mw, mh) = main_display();
    (mx + (mw as i32 - W) / 2, (mh as i32 - H) / 3)
}

/// The buttons: (cancel, confirm). Confirm only while there's a code to
/// confirm and this side hasn't yet.
fn buttons(v: &View) -> (Option<Rect>, Option<Rect>) {
    let (x, y) = origin();
    let by = y + H - BTN_H - 12;
    let confirm = Rect::new(x + W - BTN_W - 14, by, BTN_W as u32, BTN_H as u32);
    let cancel_x = if v.phase == Phase::Confirm && !v.local_ok { x + W - 2 * BTN_W - 24 } else { x + W - BTN_W - 14 };
    let cancel = Rect::new(cancel_x, by, BTN_W as u32, BTN_H as u32);
    match v.phase {
        Phase::Handshake => (Some(cancel), None),
        Phase::Confirm if !v.local_ok => (Some(cancel), Some(confirm)),
        Phase::Confirm => (Some(cancel), None),
        Phase::Paired | Phase::Failed => (None, None),
    }
}

fn text(s: &str, x: i32, y: i32, c: Color) {
    crate::gui::text::draw(crate::gui::text::Face::Ui, s, x, y, c);
}

fn button(r: &Rect, label: &str, fill: Color, fg: Color) {
    draw_rect_atomic(r.x as usize, r.y as usize, r.w as usize, r.h as usize, fill);
    let tw = crate::gui::text::measure(crate::gui::text::Face::Ui, label).max(0);
    text(label, r.x + (r.w as i32 - tw) / 2, r.y + 6, fg);
}

pub fn paint() {
    let Some(v) = current() else { return };
    let p = ACTIVE_THEME.lock().palette;
    let (x, y) = origin();
    let (ux, uy) = (x.max(0) as usize, y.max(0) as usize);
    draw_rect_atomic(ux, uy, W as usize, H as usize, p.surface);
    draw_rect_atomic(ux, uy, W as usize, 2, p.accent);
    draw_rect_atomic(ux, uy + H as usize - 1, W as usize, 1, p.border);
    draw_rect_atomic(ux, uy, 1, H as usize, p.border);
    draw_rect_atomic(ux + W as usize - 1, uy, 1, H as usize, p.border);

    let tx = x + 16;
    text("Pair with another machine", tx, y + 12, p.accent);
    let who = v.peer.as_ref().map(|q| alloc::format!("{}  {}", q.name, q.id.fingerprint()))
        .unwrap_or_else(|| alloc::format!("{}", v.ip));
    match v.phase {
        Phase::Handshake => {
            text(&alloc::format!("Connecting to {}...", v.ip), tx, y + 40, p.text_primary);
        }
        Phase::Confirm => {
            text(&who, tx, y + 36, p.text_secondary);
            text(&alloc::format!("Code:  {}", format_code(v.code.unwrap_or(0))), tx, y + 60, p.text_primary);
            let line = if v.local_ok {
                "Waiting for the other machine to confirm..."
            } else if v.remote_ok {
                "The other machine confirmed. Same code here?"
            } else {
                "Does the other machine show the same code?"
            };
            text(line, tx, y + 84, p.text_secondary);
        }
        Phase::Paired => {
            text(&who, tx, y + 36, p.text_secondary);
            text("Paired.", tx, y + 64, p.success);
        }
        Phase::Failed => {
            text(&who, tx, y + 36, p.text_secondary);
            text(&alloc::format!("Didn't pair: {}.", v.why), tx, y + 64, p.danger);
        }
    }
    let (cancel, confirm) = buttons(&v);
    if let Some(r) = cancel {
        button(&r, "Cancel", p.background, p.text_primary);
    }
    if let Some(r) = confirm {
        button(&r, "Codes match", p.accent, p.titlebar_text);
    }
    commit_dirty_rect(ux, uy, W as usize, H as usize);
}

/// A press at (mx, my): true if the dialog took it.
pub fn handle_click(mx: i32, my: i32) -> bool {
    let Some(v) = current() else { return false };
    let (cancel, confirm) = buttons(&v);
    if confirm.is_some_and(|r| r.contains(mx, my)) {
        if let Err(e) = mesh_pair::confirm() {
            notify(NotifCategory::Warning, "Mesh", &alloc::format!("Can't confirm: {}.", e));
        }
        return true;
    }
    if cancel.is_some_and(|r| r.contains(mx, my)) {
        mesh_pair::reject();
        return true;
    }
    // Presses on the dialog's own area stop there.
    let (x, y) = origin();
    Rect::new(x, y, W as u32, H as u32).contains(mx, my)
}
