//! The mouse pointer's shape and its drawing.
//!
//! The pointer is drawn straight onto the screen after each frame (the
//! back buffer never has it), and taken off again by copying back what the
//! back buffer has under it. Its shape follows what a press there would
//! do, as on Windows: the arrows of a window's resize border (and while
//! resizing, wherever the pointer goes), an I-beam over text that can be
//! typed in or selected (the Text Editor's text, a terminal, a File
//! Manager's address and rename boxes), and the arrow everywhere else.
//!
//! Over a Windows program's window it's the one the program chose
//! (SetCursor): a standard one, a picture of its own, or none.
//!
//! Runs in the GUI task.

use core::sync::atomic::{AtomicBool, AtomicI32, Ordering};

use crate::gui::desktop::WindowHit;

use alloc::sync::Arc;
use alloc::vec::Vec;
use nt_abi::cursors::{self, Picture};
use spin::Mutex;

/// A program's own picture for the pointer (SetCursor).
pub struct Image {
    pub w: i32,
    pub h: i32,
    pub hot: (i32, i32),
    /// 0xAARRGGBB, straight alpha.
    pub argb: Vec<u32>,
}

#[derive(Clone)]
pub enum Look {
    /// One of `nt_abi::cursors`' pictures.
    Standard(u16),
    Image(Arc<Image>),
    /// Hidden, as a program has it over its window while it plays.
    Hidden,
}

impl Look {
    fn same(&self, other: &Look) -> bool {
        match (self, other) {
            (Look::Standard(a), Look::Standard(b)) => a == b,
            (Look::Image(a), Look::Image(b)) => Arc::ptr_eq(a, b),
            (Look::Hidden, Look::Hidden) => true,
            _ => false,
        }
    }

    /// Its size and hot spot.
    fn size(&self) -> ((i32, i32), (i32, i32)) {
        match self {
            Look::Standard(id) => Picture::of(*id).map_or(((0, 0), (0, 0)), |p| (p.size(), p.hot)),
            Look::Image(i) => ((i.w, i.h), i.hot),
            Look::Hidden => ((0, 0), (0, 0)),
        }
    }
}

const ARROW: Look = Look::Standard(cursors::ARROW_ID);

/// The pointer over a window's frame there.
fn for_hit(hit: WindowHit) -> Option<Look> {
    Some(Look::Standard(match hit {
        WindowHit::ResizeLeft | WindowHit::ResizeRight => cursors::SIZE_WE_ID,
        WindowHit::ResizeTop | WindowHit::ResizeBottom => cursors::SIZE_NS_ID,
        WindowHit::ResizeTopLeft | WindowHit::ResizeBottomRight => cursors::SIZE_NWSE_ID,
        WindowHit::ResizeTopRight | WindowHit::ResizeBottomLeft => cursors::SIZE_NESW_ID,
        _ => return None,
    }))
}

static LOOK: Mutex<Look> = Mutex::new(ARROW);
/// A program chose another: it's worked out again without a move.
static CHOSEN: AtomicBool = AtomicBool::new(false);
/// Where it was last drawn: x, y, width, height (width 0: nowhere).
static DRAWN: [AtomicI32; 4] = [const { AtomicI32::new(0) }; 4];

pub fn chosen() {
    CHOSEN.store(true, Ordering::Release);
}

/// Whether one was, since last asked.
pub fn take_chosen() -> bool {
    CHOSEN.swap(false, Ordering::AcqRel)
}

/// The area the pointer was last drawn over (x, y, w, h), on the desktop
/// (logical pixels: each display shows it at its scale).
pub fn drawn_area() -> (usize, usize, usize, usize) {
    let [x, y, w, h] = [0, 1, 2, 3].map(|i| DRAWN[i].load(Ordering::Relaxed));
    (x.max(0) as usize, y.max(0) as usize, (x + w - x.max(0)).max(0) as usize, (y + h - y.max(0)).max(0) as usize)
}

/// Take the pointer off the screen: what the back buffer has there goes
/// back.
pub fn erase() {
    let (x, y, w, h) = drawn_area();
    if w > 0 && h > 0 {
        crate::gui::ui::commit_dirty_rect(x, y, w, h);
    }
}

/// Draw the pointer, its hot spot at desktop point (x, y), straight on the
/// displays: as big as the rest there (the scale, the magnifier: each
/// picture pixel `z` x `z` of the display's).
pub fn draw(x: usize, y: usize) {
    if crate::sys::idle::screen_off() {
        return;
    }
    let look = LOOK.lock().clone();
    let ((w, h), hot) = look.size();
    // Where it covers, on the desktop: what `erase` puts back.
    let (lx, ly) = (x as i32 - hot.0, y as i32 - hot.1);
    for (i, v) in [lx, ly, w, h].into_iter().enumerate() {
        DRAWN[i].store(v, Ordering::Relaxed);
    }
    if w == 0 || h == 0 {
        return;
    }
    // Its pixels, blended with what's there (the back buffer never has the
    // pointer).
    let picture = if let Look::Standard(id) = &look { Picture::of(*id) } else { None };
    let mut pixels: Vec<Option<u32>> = Vec::with_capacity((w * h) as usize);
    let under = match &look {
        Look::Image(i) if i.argb.iter().any(|p| !matches!(p >> 24, 0 | 255)) => crate::gui::ui::shown_at(lx, ly, w, h),
        _ => None,
    };
    for i in 0..(w * h) as usize {
        pixels.push(match &look {
            Look::Image(image) => match (image.argb[i], under.as_ref()) {
                (p, _) if p >> 24 == 255 => Some(p & 0xFF_FFFF),
                (p, _) if p >> 24 == 0 => None,
                (p, Some(under)) => {
                    let a = p >> 24;
                    let mix = |s: u32| ((p >> s & 0xFF) * a + (under[i] >> s & 0xFF) * (255 - a)) / 255;
                    Some(mix(16) << 16 | mix(8) << 8 | mix(0))
                }
                // What's under it can't be had now.
                (p, None) => (p >> 24 >= 128).then_some(p & 0xFF_FFFF),
            },
            _ => picture.as_ref().and_then(|p| p.at(i as i32 % w, i as i32 / w)),
        });
    }
    for head in crate::gfx::graphics::HEADS.lock().iter() {
        let fb = &head.fb;
        let v = crate::gui::magnifier::show_of(head);
        // The part of it this display shows (its logical area, or the
        // magnifier's view of it).
        let (vw, vh) = v.view_size();
        if lx + w <= v.vx.max(v.hx) || lx >= (v.vx + vw).min(v.hx + v.lw) || ly + h <= v.vy || ly >= v.vy + vh {
            continue;
        }
        let k = v.z;
        let (ox, oy) = v.to_display(lx, ly);
        let x0 = ox.max(0);
        let x1 = (ox + w * k).min(fb.width as i32);
        let y0 = oy.max(0);
        let y1 = (oy + h * k).min(fb.height as i32);
        if x0 >= x1 || y0 >= y1 {
            continue;
        }
        for py in y0..y1 {
            for px in x0..x1 {
                if let Some(c) = pixels[((py - oy) / k * w + (px - ox) / k) as usize] {
                    let off = py as usize * fb.stride + px as usize;
                    unsafe { *((fb.base_addr + off as u64 * 4) as *mut u32) = c; }
                }
            }
        }
        crate::gfx::graphics::presented(head, x0 as usize, y0 as usize, (x1 - x0) as usize, (y1 - y0) as usize);
    }
}

// -----| which shape |-----

/// Work out the shape for the pointer at (x, y). True if it changed (it
/// is to be drawn again even if the pointer didn't move).
pub fn update(x: i32, y: i32) -> bool {
    let mut on = None;
    let Some(new) = look_at(x, y, &mut on) else { return false };
    crate::gui::look::pointer_at(x, y, on);
    let mut look = LOOK.lock();
    let changed = !look.same(&new);
    *look = new;
    changed
}

/// None: something it depends on is busy right now (the shape stays).
/// `on`: the window there with nothing above it, and which part of it.
fn look_at(x: i32, y: i32, on: &mut Option<(u32, WindowHit)>) -> Option<Look> {
    use crate::gui::desktop::{DesktopPhase, DESKTOP_PHASE, DESKTOP_WM, NOTIF_SYS, CONTEXT_MENU};
    if DesktopPhase::from_u8(DESKTOP_PHASE.load(Ordering::Acquire)) != DesktopPhase::Desktop {
        return Some(ARROW);
    }
    // A DirectInput program has the mouse to itself.
    if crate::nt::raw_input::mouse_kept() {
        return Some(Look::Hidden);
    }
    let wm = DESKTOP_WM.try_lock()?;
    // Resizing: the resize arrows wherever the pointer goes; moving a
    // window: the arrow.
    if wm.resizing_id.is_some() {
        return Some(for_hit(wm.resize_hit).unwrap_or(ARROW));
    }
    if wm.dragging_id.is_some() {
        return Some(ARROW);
    }
    drop(wm);
    // A button held down in a program's window: its pointer, wherever it goes.
    if let Some(look) = crate::nt::user::pointer_held()? {
        return Some(look);
    }
    // What is above the windows: menus, questions, the shell's taskbar and
    // menus, the notifications.
    if CONTEXT_MENU.try_lock()?.visible
        || crate::gui::desktop::dialog_has_keys()
        || crate::gui::switcher::is_open()
        || crate::gui::notif_center::contains(x, y)
        || crate::gui::flyout::contains(x, y)
        || crate::gui::search::contains(x, y)
        || crate::vsh::shell::over(x, y)?
    {
        return Some(ARROW);
    }
    if !crate::gui::notif_center::is_open() && NOTIF_SYS.try_lock()?.over_toast(x, y) {
        return Some(ARROW);
    }
    // The window on top there.
    let (id, rect, hit) = {
        let wm = DESKTOP_WM.try_lock()?;
        let Some((id, rect, hit)) = wm.windows.iter().rev().find_map(|w| match w.hit_test(x, y) {
            WindowHit::None => None,
            hit => Some((w.id, w.rect.clone(), hit)),
        }) else {
            return Some(ARROW);
        };
        (id, rect, hit)
    };
    *on = Some((id, hit));
    if let Some(s) = for_hit(hit) {
        return Some(s);
    }
    if hit != WindowHit::Content {
        return Some(ARROW);
    }
    if let Some(look) = crate::nt::user::pointer_over(id)? {
        return Some(look);
    }
    let text = crate::userland::apps::pointer_over_text(id, rect, x, y)?;
    Some(if text { Look::Standard(cursors::IBEAM_ID) } else { ARROW })
}
