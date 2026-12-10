//! The magnifier (accessibility), as Windows' full-screen Magnifier: the
//! display the pointer is on shows part of itself enlarged 2x to 8x, the
//! part around the pointer, and the view moves when the pointer nears its
//! edge. Win+Plus turns it on and zooms in, Win+Minus zooms out (and off
//! at 1x), Win+Esc turns it off; Settings has it too.
//!
//! The desktop is drawn as ever, into the back buffer at its own size: the
//! enlarging is done where the back buffer reaches the screen
//! (`ui::commit_from`), each screen pixel taking the back buffer's pixel
//! under it (nearest, so text stays sharp-edged). The pointer is drawn
//! enlarged where it shows (`gui::pointer`). Input is unchanged: the
//! pointer's position is still a point on the desktop, so clicks land on
//! what is shown under it.

use core::sync::atomic::{AtomicI32, AtomicU32, Ordering};

pub const MAX_ZOOM: u32 = 8;

/// 1: off.
static ZOOM: AtomicU32 = AtomicU32::new(1);
/// The view's top-left corner on the desktop (logical display).
static VX: AtomicI32 = AtomicI32::new(0);
static VY: AtomicI32 = AtomicI32::new(0);
/// The left edge of the display it's on (graphics::Head::x); -1: none yet.
static HEAD_X: AtomicI32 = AtomicI32::new(-1);

/// The view, while the magnifier is on.
#[derive(Clone, Copy, Debug)]
pub struct View {
    /// The display it's on: its left edge on the logical display, and size.
    pub hx: i32,
    pub hw: i32,
    pub hh: i32,
    /// The view's top-left corner on the desktop.
    pub vx: i32,
    pub vy: i32,
    pub z: i32,
}

impl View {
    /// How much of the desktop it shows (rounded up: the last column or row
    /// of screen pixels may show part of one).
    pub fn size(&self) -> (i32, i32) {
        ((self.hw + self.z - 1) / self.z, (self.hh + self.z - 1) / self.z)
    }

    /// A desktop point's place on the screen (logical display coordinates).
    pub fn to_screen(&self, x: i32, y: i32) -> (i32, i32) {
        (self.hx + (x - self.vx) * self.z, (y - self.vy) * self.z)
    }

    /// The desktop rectangle under a screen rectangle on this display.
    pub fn to_desktop_rect(&self, x: i32, y: i32, w: i32, h: i32) -> (i32, i32, i32, i32) {
        let (x0, y0) = (self.vx + (x - self.hx).max(0) / self.z, self.vy + y.max(0) / self.z);
        let x1 = self.vx + (x + w - self.hx + self.z - 1).max(0) / self.z;
        let y1 = self.vy + (y + h + self.z - 1).max(0) / self.z;
        (x0, y0, (x1 - x0).max(0), (y1 - y0).max(0))
    }

    /// Is screen point (x, y) on its display?
    pub fn on_display(&self, x: i32) -> bool {
        x >= self.hx && x < self.hx + self.hw
    }
}

pub fn zoom() -> u32 {
    ZOOM.load(Ordering::Relaxed)
}

/// The view, if the magnifier is on (and has found its display). Takes the
/// display list's lock: not with `graphics::HEADS` held (`view_on` then).
pub fn view() -> Option<View> {
    let z = zoom();
    let hx = HEAD_X.load(Ordering::Relaxed);
    if z <= 1 || hx < 0 {
        return None;
    }
    let heads = crate::gfx::graphics::HEADS.lock();
    let head = heads.iter().find(|h| h.x as i32 == hx)?;
    view_on(hx, head.fb.width as i32, head.fb.height as i32)
}

/// The view, for a display already found (the caller holds `HEADS`): None
/// unless the magnifier is on and on that display.
pub fn view_on(head_x: i32, w: i32, h: i32) -> Option<View> {
    let z = zoom() as i32;
    if z <= 1 || HEAD_X.load(Ordering::Relaxed) != head_x {
        return None;
    }
    Some(View { hx: head_x, hw: w, hh: h, vx: VX.load(Ordering::Relaxed), vy: VY.load(Ordering::Relaxed), z })
}

/// Keep the pointer (desktop point x, y) in view: the view moves when it
/// comes within an eighth of the view's edge, or goes to the display it's
/// on, centred on it. `centre`: centre it on the pointer whatever. True if
/// the view changed (everything is to be put on the screen again).
pub fn follow(x: i32, y: i32, centre: bool) -> bool {
    let z = zoom() as i32;
    if z <= 1 {
        return false;
    }
    let (hx, hw, hh) = {
        let heads = crate::gfx::graphics::HEADS.lock();
        let Some(h) = heads.iter().find(|h| x >= h.x as i32 && x < (h.x + h.fb.width) as i32)
            .or_else(|| heads.first()) else { return false };
        (h.x as i32, h.fb.width as i32, h.fb.height as i32)
    };
    let (vw, vh) = ((hw + z - 1) / z, (hh + z - 1) / z);
    let moved_display = HEAD_X.load(Ordering::Relaxed) != hx;
    let (mut vx, mut vy) = (VX.load(Ordering::Relaxed), VY.load(Ordering::Relaxed));
    if centre || moved_display {
        vx = x - vw / 2;
        vy = y - vh / 2;
    } else {
        let (mx, my) = (vw / 8, vh / 8);
        if x < vx + mx {
            vx = x - mx;
        } else if x >= vx + vw - mx {
            vx = x - vw + mx + 1;
        }
        if y < vy + my {
            vy = y - my;
        } else if y >= vy + vh - my {
            vy = y - vh + my + 1;
        }
    }
    vx = vx.clamp(hx, hx + hw - vw);
    vy = vy.clamp(0, (hh - vh).max(0));
    let changed = moved_display || vx != VX.load(Ordering::Relaxed) || vy != VY.load(Ordering::Relaxed);
    VX.store(vx, Ordering::Relaxed);
    VY.store(vy, Ordering::Relaxed);
    HEAD_X.store(hx, Ordering::Relaxed);
    changed
}

/// Set the zoom (1: off), centred on the pointer, and put everything on the
/// screen again. GUI task, no lock held.
pub fn set_zoom(z: u32) {
    let z = z.clamp(1, MAX_ZOOM);
    let was = ZOOM.swap(z, Ordering::Relaxed);
    if was == z {
        return;
    }
    let (mx, my) = {
        let s = crate::task::mouse::MOUSE_STATE.lock();
        (s.x as i32, s.y as i32)
    };
    if z > 1 {
        follow(mx, my, true);
    } else {
        HEAD_X.store(-1, Ordering::Relaxed);
    }
    crate::serial_println!("[MAGNIFIER] {}", if z > 1 { alloc::format!("{}x", z) } else { alloc::string::String::from("off") });
    redraw();
}

/// Win+Plus: on, or nearer.
pub fn zoom_in() {
    set_zoom(zoom().max(1) + 1);
}

/// Win+Minus: further, and off at 1x.
pub fn zoom_out() {
    set_zoom(zoom().saturating_sub(1).max(1));
}

/// Win+Esc: off. False if it was off (the key goes on as usual).
pub fn off() -> bool {
    if zoom() <= 1 {
        return false;
    }
    set_zoom(1);
    true
}

/// The whole desktop to the screen again, and the pointer over it.
pub fn redraw() {
    crate::gui::ui::commit_back_buffer();
    crate::gui::ui::WINDOW_MANAGER.lock().draw_cursor_hw();
    crate::gui::desktop::DESKTOP_WM.lock().z_order_dirty = true;
}

/// Settings' text: "Off" or "3x".
pub fn describe() -> alloc::string::String {
    match zoom() {
        0 | 1 => alloc::string::String::from("Off"),
        z => alloc::format!("{}x (Win+Plus, Win+Minus, Win+Esc)", z),
    }
}
