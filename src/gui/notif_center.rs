//! The notification centre: what the user was told, newest first, for
//! when a toast went before it could be read.
//!
//! Opened with the taskbar's clock (or its "new" count) or Win+N, as on
//! Windows. It shows the date, the notifications kept (desktop::NOTIF_SYS's
//! history, the latest 50, the same one in a row counted rather than listed
//! again), an X on each to clear it, Clear all, and Do not disturb, which
//! keeps information and success notifications from popping up (they are
//! still kept here). While it is open, toasts don't show: what comes is
//! listed here.
//!
//! A press away from it, or Esc, closes it; the press goes on to what is
//! there. Everything here runs in the GUI task.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};

use crate::gui::desktop::{wrap_text, work_area, NOTIF_SYS};
use crate::gui::gui_toolkit::{Rect, Renderer, ACTIVE_THEME};

static OPEN: AtomicBool = AtomicBool::new(false);
/// Notifications scrolled past (the wheel), from the newest.
static SCROLL: AtomicUsize = AtomicUsize::new(0);
/// When a press away from the panel closed it: the press may have been on
/// the clock, whose click then asks to toggle it (shell::run_action), and
/// must not open it again.
static CLOSED_BY_PRESS: AtomicU64 = AtomicU64::new(0);
const REOPEN_GUARD_MS: u64 = 1000;

const PANEL_W: u32 = 360;
const MARGIN: i32 = 8;
/// The list starts below the date, the heading and Do not disturb.
const LIST_TOP: i32 = 116;
const CARD_GAP: i32 = 6;
const CARD_PAD: i32 = 10;
const LINE_H: i32 = 17;
const BODY_LINES: usize = 4;
const X_SIZE: i32 = 18;

fn now_ms() -> u64 {
    crate::arch::interrupts::TICKS.load(Ordering::Relaxed)
}

pub fn is_open() -> bool {
    OPEN.load(Ordering::Acquire)
}

pub fn open() {
    SCROLL.store(0, Ordering::Relaxed);
    {
        let mut ns = NOTIF_SYS.lock();
        ns.unread = 0;
        // Listed here instead.
        ns.hide_toasts();
    }
    OPEN.store(true, Ordering::Release);
}

pub fn close() {
    OPEN.store(false, Ordering::Release);
}

/// The clock, the "new" count, or Win+N.
pub fn toggle() {
    if is_open() {
        close();
    } else if now_ms().saturating_sub(CLOSED_BY_PRESS.load(Ordering::Relaxed)) >= REOPEN_GUARD_MS {
        open();
    }
}

/// Where everything is.
struct Layout {
    panel: Rect,
    clear: Rect,
    dnd: Rect,
    /// (notification id, card, its X, title, body lines, time) for those
    /// that fit, newest first.
    cards: Vec<(u64, Rect, Rect, String, Vec<String>, String)>,
    /// More below the last shown, or above the first.
    more_below: bool,
    more_above: bool,
    empty: bool,
}

fn clock_text(when: &crate::gui::ui_runtime::DateTime, today: &crate::gui::ui_runtime::DateTime) -> String {
    const MONTHS: [&str; 12] = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];
    if (when.year, when.month, when.day) == (today.year, today.month, today.day) {
        format!("{:02}:{:02}", when.hour, when.minute)
    } else {
        format!("{} {} {:02}:{:02}", when.day, MONTHS[(when.month.clamp(1, 12) - 1) as usize], when.hour, when.minute)
    }
}

fn layout() -> Layout {
    let (sw, bottom) = (crate::gui::ui::screen_w() as i32, work_area().1);
    let top = if crate::vsh::shell::is_active() { 0 } else { work_area().0 } + MARGIN;
    let panel = Rect::new(sw - PANEL_W as i32 - MARGIN, top, PANEL_W, (bottom - MARGIN - top).max(160) as u32);
    let px = panel.x;
    let clear = Rect::new(px + PANEL_W as i32 - 86, top + 50, 76, 22);
    let dnd = Rect::new(px + PANEL_W as i32 - 86, top + 80, 76, 22);

    let today = crate::vsh::shell::wall_clock();
    let ns = NOTIF_SYS.lock();
    let total = ns.history.len();
    let skip = SCROLL.load(Ordering::Relaxed).min(total.saturating_sub(1));
    // Room left at the bottom for "older below".
    let list_bottom = panel.y + panel.h as i32 - 26;
    let mut y = top + LIST_TOP;
    let mut cards = Vec::new();
    let mut shown = 0;
    let card_w = PANEL_W - 2 * MARGIN as u32;
    for e in ns.history.iter().rev().skip(skip) {
        let body = wrap_text(&e.body, card_w as i32 - 2 * CARD_PAD, BODY_LINES);
        let body_lines = if e.body.is_empty() { 0 } else { body.len() as i32 };
        let h = CARD_PAD * 2 + 14 + body_lines * LINE_H;
        if y + h > list_bottom && shown > 0 {
            break;
        }
        let card = Rect::new(px + MARGIN, y, card_w, h as u32);
        let x = Rect::new(card.x + card_w as i32 - X_SIZE - 4, y + 4, X_SIZE as u32, X_SIZE as u32);
        let title = if e.count > 1 { format!("{} ({}x)", e.title, e.count) } else { e.title.clone() };
        let body = if e.body.is_empty() { Vec::new() } else { body };
        cards.push((e.id, card, x, title, body, clock_text(&e.when, &today)));
        shown += 1;
        y += h + CARD_GAP;
    }
    Layout {
        panel, clear, dnd,
        more_below: skip + shown < total,
        more_above: skip > 0,
        empty: total == 0,
        cards,
    }
}

/// Is (x, y) on the panel (open)?
pub fn contains(x: i32, y: i32) -> bool {
    is_open() && layout().panel.contains(x, y)
}

/// A press. Inside the panel: its buttons; true (the press is the
/// panel's). Away from it: closes it; false (the press goes on).
pub fn pointer_press(x: i32, y: i32) -> bool {
    if !is_open() {
        return false;
    }
    let l = layout();
    if !l.panel.contains(x, y) {
        close();
        CLOSED_BY_PRESS.store(now_ms(), Ordering::Relaxed);
        return false;
    }
    let mut ns = NOTIF_SYS.lock();
    if l.clear.contains(x, y) {
        ns.history.clear();
        SCROLL.store(0, Ordering::Relaxed);
    } else if l.dnd.contains(x, y) {
        ns.dnd = !ns.dnd;
    } else if let Some((id, ..)) = l.cards.iter().find(|c| c.2.contains(x, y)) {
        ns.history.retain(|e| e.id != *id);
        // Don't leave the list scrolled past its end.
        let max = ns.history.len().saturating_sub(1);
        if SCROLL.load(Ordering::Relaxed) > max {
            SCROLL.store(max, Ordering::Relaxed);
        }
    }
    true
}

/// The wheel over the panel scrolls its list (a notification a notch).
/// True if it was over the panel.
pub fn wheel(x: i32, y: i32, delta: i32) -> bool {
    if !is_open() || delta == 0 {
        return false;
    }
    let l = layout();
    if !l.panel.contains(x, y) {
        return false;
    }
    let s = SCROLL.load(Ordering::Relaxed);
    // Positive is towards the end (as apps::scroll_pointer takes it): older.
    if delta > 0 && l.more_below {
        SCROLL.store(s + 1, Ordering::Relaxed);
    } else if delta < 0 && s > 0 {
        SCROLL.store(s - 1, Ordering::Relaxed);
    }
    true
}

pub fn paint() {
    if !is_open() {
        return;
    }
    let l = layout();
    let r = Renderer::new(0);
    let p = ACTIVE_THEME.lock().palette;
    let panel = l.panel;
    r.fill_rect(panel, p.background);
    r.stroke_rect(panel, p.border);

    // The date and time, as the clock's flyout shows them on Windows.
    let now = crate::vsh::shell::wall_clock();
    let (px, top) = (panel.x, panel.y);
    r.draw_text(&crate::vsh::shell::long_date(&now), px + 14, top + 12, p.text_primary);
    r.draw_text(&format!("{:02}:{:02}", now.hour, now.minute), px + 14, top + 28, p.text_secondary);

    r.draw_text("Notifications", px + 14, top + 57, p.text_primary);
    let button = |rect: Rect, label: &str, on: bool| {
        r.fill_rect(rect, if on { p.accent } else { p.surface });
        r.stroke_rect(rect, p.border);
        let w = r.text_width(label);
        r.draw_text(label, rect.x + (rect.w as i32 - w) / 2, rect.y + 7, p.text_primary);
    };
    button(l.clear, "Clear all", false);
    let dnd = NOTIF_SYS.lock().dnd;
    r.draw_text("Do not disturb", px + 14, top + 87, p.text_secondary);
    button(l.dnd, if dnd { "On" } else { "Off" }, dnd);
    r.fill_rect(Rect::new(px + MARGIN, top + LIST_TOP - 8, PANEL_W - 2 * MARGIN as u32, 1), p.border);

    if l.empty {
        let msg = "No notifications";
        let w = r.text_width(msg);
        r.draw_text(msg, px + (PANEL_W as i32 - w) / 2, top + LIST_TOP + 20, p.text_secondary);
        return;
    }
    let ids: Vec<u64> = l.cards.iter().map(|c| c.0).collect();
    let cats: Vec<crate::gui::desktop::NotifCategory> = {
        let ns = NOTIF_SYS.lock();
        ids.iter().map(|id| ns.history.iter().find(|e| e.id == *id)
            .map_or(crate::gui::desktop::NotifCategory::Info, |e| e.category)).collect()
    };
    for ((_, card, x, title, body, when), cat) in l.cards.iter().zip(cats) {
        let (bg, accent) = cat.colours();
        r.fill_rect(*card, bg);
        r.stroke_rect(*card, p.border);
        r.fill_rect(Rect::new(card.x, card.y, 4, card.h), accent);
        // The time, then the X, at the right of the title.
        let tw = r.text_width(when);
        let time_x = x.x - 8 - tw;
        r.draw_text(when, time_x, card.y + CARD_PAD + 1, p.text_secondary);
        let room = time_x - 8 - (card.x + CARD_PAD + 2);
        r.draw_text(&r.fit_text(title, room), card.x + CARD_PAD + 2, card.y + CARD_PAD + 1, p.text_primary);
        for (i, line) in body.iter().enumerate() {
            r.draw_text(line, card.x + CARD_PAD + 2, card.y + CARD_PAD + 18 + i as i32 * LINE_H, p.text_secondary);
        }
        r.stroke_rect(*x, p.border);
        r.draw_text("x", x.x + (X_SIZE - r.text_width("x")) / 2, x.y + 5, p.text_secondary);
    }
    // More than fit: say which way.
    if l.more_above {
        let n = SCROLL.load(Ordering::Relaxed);
        r.draw_text(&format!("{} newer above", n), px + 120, top + 57, p.text_secondary);
    }
    if l.more_below {
        let hint = "older below: scroll";
        let w = r.text_width(hint);
        r.draw_text(hint, px + (PANEL_W as i32 - w) / 2, panel.y + panel.h as i32 - 18, p.text_secondary);
    }
}
