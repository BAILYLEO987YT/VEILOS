// -----| The package install dialog |-----
//
// Shown when the user opens a `.vpk` (gui/open_with.rs): the package has
// been checked and its files staged (native/package.rs `prepare`), and this
// asks whether to install it. It shows the app's name, version and ID,
// what it may do, the developer key's fingerprint, and whether it's a new
// app (the key is pinned now) or an update signed by the pinned key. A
// package signed by another key never gets here: `prepare` refuses it.
//
// Not modal, like the pairing dialog: the desktop works underneath. The
// check before it and the install after it run on a thread of their own
// (package::check_in_background, install_in_background), and meanwhile
// the dialog shows how far they've got, with Cancel while checking.

use core::sync::atomic::{AtomicU32, Ordering};

use alloc::format;
use alloc::string::String;

use crate::gfx::graphics::Color;
use crate::gui::desktop::{main_display, notify, NotifCategory};
use crate::gui::gui_toolkit::{Rect, ACTIVE_THEME};
use crate::gui::look::{self, Kind as Button};
use crate::native::package::{self, Kind, Offer};

const W: i32 = 480;
const H: i32 = 240;
const BTN_W: i32 = 120;
const BTN_H: i32 = 26;
pub(super) const PAD: i32 = 16;

static SEEN: AtomicU32 = AtomicU32::new(0);

/// True once each time what the dialog shows has changed (main loop:
/// repaint).
pub fn changed() -> bool {
    let g = package::GENERATION.load(Ordering::Relaxed);
    SEEN.swap(g, Ordering::Relaxed) != g
}

pub fn visible() -> bool {
    package::progress().is_some() || package::pending().is_some()
}

/// Open the package at `path`: check and stage it in the background, then
/// ask. A package that fails its checks only says why.
pub fn open(path: &str) {
    if let Err(e) = package::check_in_background(path, package::Then::Ask) {
        notify(NotifCategory::Warning, "Can't install", &e);
    }
}

fn origin() -> (i32, i32) {
    let (mx, mw, mh) = main_display();
    (mx + (mw as i32 - W) / 2, (mh as i32 - H) / 3)
}

/// (cancel, install)
fn buttons() -> (Rect, Rect) {
    let (x, y) = origin();
    let by = y + H - BTN_H - 12;
    (
        Rect::new(x + W - 2 * BTN_W - 24, by, BTN_W as u32, BTN_H as u32),
        Rect::new(x + W - BTN_W - 14, by, BTN_W as u32, BTN_H as u32),
    )
}

pub(super) fn text(s: &str, x: i32, y: i32, c: Color) {
    crate::gui::text::draw(crate::gui::text::Face::Ui, s, x, y, c);
}

/// `s`, cut to fit in `w` pixels.
pub(super) fn fit(s: &str, w: i32) -> String {
    let measure = |t: &str| crate::gui::text::measure(crate::gui::text::Face::Ui, t);
    if measure(s) <= w {
        return String::from(s);
    }
    let mut out = String::from(s);
    while !out.is_empty() && measure(&format!("{}...", out)) > w {
        out.pop();
    }
    format!("{}...", out)
}

pub(super) fn button(r: &Rect, label: &str, kind: Button) {
    look::button(*r, label, kind, &ACTIVE_THEME.lock().palette);
}

/// A bar filled to `done` of `all`.
pub(super) fn bar(x: i32, y: i32, w: i32, done: u64, all: u64) {
    let p = ACTIVE_THEME.lock().palette;
    let part = if all == 0 { 0 } else { (done.min(all) * 1000 / all) as i32 };
    look::bar(Rect::new(x, y, w as u32, 8), part, false, p.accent, &p);
}

fn verb(o: &Offer) -> &'static str {
    match o.kind {
        Kind::Update { .. } => "Update",
        _ => "Install",
    }
}

fn frame(p: &crate::gui::gui_toolkit::ColorPalette) -> (i32, i32) {
    let (x, y) = origin();
    look::panel(Rect::new(x, y, W as u32, H as u32), p);
    (x, y)
}

/// A check or install the dialog started, while it runs.
fn paint_progress(g: &package::Progress) {
    let p = ACTIVE_THEME.lock().palette;
    let (x, y) = frame(&p);
    let tx = x + PAD;
    let tw = W - 2 * PAD;
    let title = if g.installing { "Installing" } else { "Checking the package" };
    look::title(title, tx, y + 14, tw, &p);
    text(&fit(&g.label, tw), tx, y + 36, p.text_primary);
    let line = if g.installing {
        String::from("Putting its files in place.")
    } else if g.total == 0 {
        String::from("Checking its signature.")
    } else {
        format!("Every file against its signed hash: {} of {} KiB.", g.done.div_ceil(1024), g.total.div_ceil(1024))
    };
    text(&fit(&line, tw), tx, y + 60, p.text_secondary);
    // The bar: how much of the package has been checked.
    let (bx, by, bw) = (tx, y + 90, tw);
    if g.installing { bar(bx, by, bw, 1, 1) } else { bar(bx, by, bw, g.done, g.total) }
    text(&fit("You can keep using the desktop meanwhile.", tw), tx, y + 116, p.text_secondary);
    if !g.installing {
        let (cancel, _) = buttons();
        button(&cancel, "Cancel", Button::Plain);
    }
}

pub fn paint() {
    if let Some(g) = package::progress() {
        return paint_progress(&g);
    }
    let Some(o) = package::pending() else { return };
    let p = ACTIVE_THEME.lock().palette;
    let (x, y) = frame(&p);

    let tx = x + PAD;
    let tw = W - 2 * PAD;
    let title = match &o.kind {
        Kind::Update { .. } => "Update an app",
        _ => "Install an app",
    };
    look::title(title, tx, y + 14, tw, &p);
    text(&fit(&format!("{}  {}", o.name, o.version), tw), tx, y + 36, p.text_primary);
    text(&fit(&format!("{}, {} file(s), {} KiB", o.id, o.files(), o.bytes.div_ceil(1024)), tw), tx, y + 56, p.text_secondary);
    text(&format!("Developer key  {}", o.fingerprint), tx, y + 80, p.text_primary);
    // Signed by the pinned key, or by a key it handed the app over to.
    let (same, same_colour) = match o.handover_from {
        Some(_) => ("a new developer key", p.warning),
        None => ("same developer key", p.success),
    };
    let (line, colour) = match &o.kind {
        Kind::New => (String::from("New app: this key is pinned to it; its updates must be signed by it."), p.text_secondary),
        // The same version again (a rebuild, or a repair): its files are
        // replaced all the same.
        Kind::Update { from } if *from == o.version => (format!("{} is installed: its files are replaced; {}.", from, same), same_colour),
        Kind::Update { from } => (format!("Update from {}, signed by {}.", from, same), same_colour),
        Kind::Reinstall => (format!("Installed before and removed; signed by {}.", same), same_colour),
    };
    text(&fit(&line, tw), tx, y + 100, colour);
    if let Some(from) = &o.handover_from {
        // The pinned key, which signed the handover to the new one.
        text(&fit(&format!("Handed over by  {}", from), tw), tx, y + 166, p.warning);
    }
    text(&fit(&format!("May use: {}", o.abilities), tw), tx, y + 126, p.text_secondary);
    let grants = format!("Security Mode: {}.  Performance Mode: {}.", o.security_grants, o.performance_grants);
    text(&fit(&grants, tw), tx, y + 146, p.text_secondary);

    let (cancel, install) = buttons();
    button(&cancel, "Cancel", Button::Plain);
    button(&install, verb(&o), Button::Main);
}

/// A press at (mx, my): true if the dialog took it.
pub fn handle_click(mx: i32, my: i32) -> bool {
    let (cancel, install) = buttons();
    let (x, y) = origin();
    if let Some(g) = package::progress() {
        if !g.installing && cancel.contains(mx, my) {
            package::cancel();
        }
        return Rect::new(x, y, W as u32, H as u32).contains(mx, my);
    }
    if package::pending().is_none() {
        return false;
    }
    if install.contains(mx, my) && !package::busy() {
        if let Some(o) = package::take_pending() {
            let name = o.name.clone();
            if let Err(e) = package::install_in_background(o) {
                notify(NotifCategory::Warning, "Not installed", &format!("{}: {}", name, e));
            }
        }
        crate::gui::ui::request_full_repaint();
        return true;
    }
    if cancel.contains(mx, my) {
        package::discard();
        crate::gui::ui::request_full_repaint();
        return true;
    }
    Rect::new(x, y, W as u32, H as u32).contains(mx, my)
}
