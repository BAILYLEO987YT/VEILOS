//! How each display shows the back buffer (DPI scaling and the magnifier),
//! and the magnifier itself.
//!
//! The desktop is drawn as ever, into the back buffer, in logical pixels.
//! Where it reaches a display (`ui::commit_from`) each logical pixel is
//! shown as `z` x `z` of the display's: `z` is the scale (graphics::scale,
//! 100% to 300%), times the magnifier's zoom on the display it's on. The
//! pointer is drawn the same way (`gui::pointer`). Input is unchanged: the
//! pointer's position is a point on the desktop, so clicks land on what is
//! shown under it.
//!
//! The magnifier, as Windows' full-screen Magnifier: the display the
//! pointer is on shows part of itself enlarged 2x to 8x, the part around
//! the pointer, and the view moves when the pointer nears its edge.
//! Win+Plus turns it on and zooms in, Win+Minus zooms out (and off at 1x),
//! Win+Esc turns it off; Settings has it too.

use core::sync::atomic::{AtomicI32, AtomicU32, Ordering};

use crate::gfx::graphics::Head;

pub const MAX_ZOOM: u32 = 8;

/// 1: off.
static ZOOM: AtomicU32 = AtomicU32::new(1);
/// The view's top-left corner on the desktop (logical display).
static VX: AtomicI32 = AtomicI32::new(0);
static VY: AtomicI32 = AtomicI32::new(0);
/// The logical left edge of the display it's on; -1: none yet.
static HEAD_X: AtomicI32 = AtomicI32::new(-1);

/// How one display shows the back buffer.
#[derive(Clone, Copy, Debug)]
pub struct Show {
    /// The display on the desktop: its logical left edge and size.
    pub hx: i32,
    pub lw: i32,
    pub lh: i32,
    /// Its own size, in its pixels.
    pub pw: i32,
    pub ph: i32,
    /// The view's top-left corner on the desktop (the display's own corner
    /// but under the magnifier).
    pub vx: i32,
    pub vy: i32,
    /// The display's pixels to a logical pixel, each way.
    pub z: i32,
}

impl Show {
    /// How much of the desktop it shows (the display's whole logical size,
    /// or the magnifier's part of it).
    pub fn view_size(&self) -> (i32, i32) {
        (self.pw / self.z, self.ph / self.z)
    }

    /// A desktop point's place on the display, in its pixels.
    pub fn to_display(&self, x: i32, y: i32) -> (i32, i32) {
        ((x - self.vx) * self.z, (y - self.vy) * self.z)
    }
}

/// How `head` shows the back buffer now.
pub fn show_of(head: &Head) -> Show {
    let s = crate::gfx::graphics::scale() as i32;
    let (pw, ph) = (head.fb.width as i32, head.fb.height as i32);
    let (hx, lw, lh) = (head.x as i32, pw / s, ph / s);
    let zm = zoom() as i32;
    if zm > 1 && HEAD_X.load(Ordering::Relaxed) == hx {
        Show { hx, lw, lh, pw, ph, vx: VX.load(Ordering::Relaxed), vy: VY.load(Ordering::Relaxed), z: s * zm }
    } else {
        Show { hx, lw, lh, pw, ph, vx: hx, vy: 0, z: s }
    }
}

pub fn zoom() -> u32 {
    ZOOM.load(Ordering::Relaxed)
}

/// Keep the pointer (desktop point x, y) in view: the view moves when it
/// comes within an eighth of the view's edge, or goes to the display it's
/// on, centred on it. `centre`: centre it on the pointer whatever. True if
/// the view changed (everything is to be put on the displays again).
pub fn follow(x: i32, y: i32, centre: bool) -> bool {
    let zm = zoom() as i32;
    if zm <= 1 {
        return false;
    }
    let s = crate::gfx::graphics::scale() as i32;
    let (hx, lw, lh, pw, ph) = {
        let heads = crate::gfx::graphics::HEADS.lock();
        let Some(h) = heads.iter().find(|h| x >= h.x as i32 && x < h.x as i32 + h.fb.width as i32 / s)
            .or_else(|| heads.first()) else { return false };
        (h.x as i32, h.fb.width as i32 / s, h.fb.height as i32 / s, h.fb.width as i32, h.fb.height as i32)
    };
    let z = s * zm;
    let (vw, vh) = (pw / z, ph / z);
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
    vx = vx.clamp(hx, (hx + lw - vw).max(hx));
    vy = vy.clamp(0, (lh - vh).max(0));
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
        (s.x, s.y)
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

/// The whole desktop to the displays again, and the pointer over it.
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
