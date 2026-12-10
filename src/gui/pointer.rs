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
//! Windows programs' own pointers (SetCursor) aren't shown: user32 keeps
//! the one set without telling the kernel, so over a program's window the
//! pointer is the arrow (and its frame's resize arrows).
//!
//! Runs in the GUI task.

use core::sync::atomic::{AtomicI32, AtomicU8, Ordering};

use crate::gui::desktop::WindowHit;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[repr(u8)]
pub enum Shape {
    Arrow,
    IBeam,
    /// Left-right, up-down, and the two diagonals.
    SizeWE,
    SizeNS,
    SizeNWSE,
    SizeNESW,
}

impl Shape {
    fn from_u8(v: u8) -> Shape {
        match v {
            1 => Shape::IBeam,
            2 => Shape::SizeWE,
            3 => Shape::SizeNS,
            4 => Shape::SizeNWSE,
            5 => Shape::SizeNESW,
            _ => Shape::Arrow,
        }
    }

    /// The pointer over a window's frame there.
    fn for_hit(hit: WindowHit) -> Option<Shape> {
        Some(match hit {
            WindowHit::ResizeLeft | WindowHit::ResizeRight => Shape::SizeWE,
            WindowHit::ResizeTop | WindowHit::ResizeBottom => Shape::SizeNS,
            WindowHit::ResizeTopLeft | WindowHit::ResizeBottomRight => Shape::SizeNWSE,
            WindowHit::ResizeTopRight | WindowHit::ResizeBottomLeft => Shape::SizeNESW,
            _ => return None,
        })
    }
}

// -----| the pictures |-----
//
// `X` is black, `o` white, a space shows what's under the pointer. Each
// has the point that is the pointer's position (its hot spot).

const ARROW: &[&str] = &[
    "X           ",
    "XX          ",
    "XoX         ",
    "XooX        ",
    "XoooX       ",
    "XooooX      ",
    "XoooooX     ",
    "XooooooX    ",
    "XoooooooX   ",
    "XooooooooX  ",
    "XoooooooooX ",
    "XooooooXXXXX",
    "XoooXooX    ",
    "XooXXooX    ",
    "XoX  XooX   ",
    "XX   XooX   ",
    "X     XooX  ",
    "      XooX  ",
    "       XX   ",
];

const IBEAM: &[&str] = &[
    "XXXX XXXX",
    "XoooXoooX",
    "XXXXoXXXX",
    "   XoX   ",
    "   XoX   ",
    "   XoX   ",
    "   XoX   ",
    "   XoX   ",
    "   XoX   ",
    "   XoX   ",
    "   XoX   ",
    "   XoX   ",
    "   XoX   ",
    "   XoX   ",
    "XXXXoXXXX",
    "XoooXoooX",
    "XXXX XXXX",
];

/// Left-right; up-down is the same turned.
const SIZE_WE: &[&str] = &[
    "    X           X    ",
    "   XX           XX   ",
    "  XoX           XoX  ",
    " XooXXXXXXXXXXXXXooX ",
    "XoooooooooooooooooooX",
    " XooXXXXXXXXXXXXXooX ",
    "  XoX           XoX  ",
    "   XX           XX   ",
    "    X           X    ",
];

/// Top-left to bottom-right; the other diagonal is the same mirrored.
const SIZE_NWSE: &[&str] = &[
    "XXXXXXX      ",
    "XoooooX      ",
    "XooooXX      ",
    "XoooXX       ",
    "XooXoXX      ",
    "XoXXXoXX     ",
    "XXX XXoXX XXX",
    "     XXoXXXoX",
    "      XXoXooX",
    "       XXoooX",
    "      XXooooX",
    "      XoooooX",
    "      XXXXXXX",
];

struct Picture {
    rows: &'static [&'static str],
    /// The hot spot, in the picture as drawn.
    hot: (i32, i32),
    /// Drawn turned a quarter (rows become columns), or mirrored.
    turned: bool,
    mirrored: bool,
}

impl Picture {
    fn of(shape: Shape) -> Picture {
        let p = |rows, hot, turned, mirrored| Picture { rows, hot, turned, mirrored };
        match shape {
            Shape::Arrow => p(ARROW, (0, 0), false, false),
            Shape::IBeam => p(IBEAM, (4, 8), false, false),
            Shape::SizeWE => p(SIZE_WE, (10, 4), false, false),
            Shape::SizeNS => p(SIZE_WE, (4, 10), true, false),
            Shape::SizeNWSE => p(SIZE_NWSE, (6, 6), false, false),
            Shape::SizeNESW => p(SIZE_NWSE, (6, 6), false, true),
        }
    }

    fn size(&self) -> (i32, i32) {
        let w = self.rows.iter().map(|r| r.len()).max().unwrap_or(0) as i32;
        let h = self.rows.len() as i32;
        if self.turned { (h, w) } else { (w, h) }
    }

    /// The colour at (x, y) of the picture as drawn; None where it's clear.
    fn at(&self, x: i32, y: i32) -> Option<u32> {
        let (w, _) = self.size();
        let x = if self.mirrored { w - 1 - x } else { x };
        let (col, row) = if self.turned { (y, x) } else { (x, y) };
        match self.rows.get(row as usize)?.as_bytes().get(col as usize)? {
            b'X' => Some(0x00_00_00),
            b'o' => Some(0xFF_FF_FF),
            _ => None,
        }
    }
}

static SHAPE: AtomicU8 = AtomicU8::new(Shape::Arrow as u8);
/// Where it was last drawn: x, y, width, height (width 0: nowhere).
static DRAWN: [AtomicI32; 4] = [const { AtomicI32::new(0) }; 4];

pub fn shape() -> Shape {
    Shape::from_u8(SHAPE.load(Ordering::Relaxed))
}

/// The area the pointer was last drawn over (x, y, w, h), on the screen.
pub fn drawn_area() -> (usize, usize, usize, usize) {
    let [x, y, w, h] = [0, 1, 2, 3].map(|i| DRAWN[i].load(Ordering::Relaxed));
    (x.max(0) as usize, y.max(0) as usize, (x + w - x.max(0)).max(0) as usize, (y + h - y.max(0)).max(0) as usize)
}

/// Take the pointer off the screen: what the back buffer has there goes
/// back.
pub fn erase() {
    let (x, y, w, h) = drawn_area();
    if w > 0 && h > 0 {
        // Enlarged (gui::magnifier): the desktop under where it showed.
        if let Some(v) = crate::gui::magnifier::view().filter(|v| v.on_display(x as i32)) {
            let (lx, ly, lw, lh) = v.to_desktop_rect(x as i32, y as i32, w as i32, h as i32);
            crate::gui::ui::commit_dirty_rect(lx.max(0) as usize, ly.max(0) as usize, lw as usize, lh as usize);
            return;
        }
        crate::gui::ui::commit_dirty_rect(x, y, w, h);
    }
}

/// Draw the pointer, its hot spot at (x, y), straight on the screen.
pub fn draw(x: usize, y: usize) {
    let pic = Picture::of(shape());
    // Where it shows, and how big: enlarged with the rest under the
    // magnifier (gui::magnifier).
    let (sx, sy, k) = match crate::gui::magnifier::view() {
        Some(v) if v.on_display(x as i32) => {
            let (sx, sy) = v.to_screen(x as i32, y as i32);
            (sx, sy, v.z)
        }
        _ => (x as i32, y as i32, 1),
    };
    let (w, h) = pic.size();
    let (w, h) = (w * k, h * k);
    let (ox, oy) = (sx - pic.hot.0 * k, sy - pic.hot.1 * k);
    for (i, v) in [ox, oy, w, h].into_iter().enumerate() {
        DRAWN[i].store(v, Ordering::Relaxed);
    }
    for head in crate::gfx::graphics::HEADS.lock().iter() {
        let fb = &head.fb;
        let (hx0, hx1) = (head.x as i32, (head.x + fb.width) as i32);
        let x0 = ox.max(hx0);
        let x1 = (ox + w).min(hx1);
        let y0 = oy.max(0);
        let y1 = (oy + h).min(fb.height as i32);
        if x0 >= x1 || y0 >= y1 {
            continue;
        }
        for py in y0..y1 {
            for px in x0..x1 {
                if let Some(c) = pic.at((px - ox) / k, (py - oy) / k) {
                    let off = py as usize * fb.stride + (px - hx0) as usize;
                    unsafe { *((fb.base_addr + off as u64 * 4) as *mut u32) = c; }
                }
            }
        }
        crate::gfx::graphics::presented(head, (x0 - hx0) as usize, y0 as usize, (x1 - x0) as usize, (y1 - y0) as usize);
    }
}

// -----| which shape |-----

/// Work out the shape for the pointer at (x, y). True if it changed (it
/// is to be drawn again even if the pointer didn't move).
pub fn update(x: i32, y: i32) -> bool {
    let Some(s) = shape_at(x, y) else { return false };
    SHAPE.swap(s as u8, Ordering::Relaxed) != s as u8
}

/// None: something it depends on is busy right now (the shape stays).
fn shape_at(x: i32, y: i32) -> Option<Shape> {
    use crate::gui::desktop::{DesktopPhase, DESKTOP_PHASE, DESKTOP_WM, NOTIF_SYS, CONTEXT_MENU};
    if DesktopPhase::from_u8(DESKTOP_PHASE.load(Ordering::Acquire)) != DesktopPhase::Desktop {
        return Some(Shape::Arrow);
    }
    let wm = DESKTOP_WM.try_lock()?;
    // Resizing: the resize arrows wherever the pointer goes; moving a
    // window: the arrow.
    if wm.resizing_id.is_some() {
        return Some(Shape::for_hit(wm.resize_hit).unwrap_or(Shape::Arrow));
    }
    if wm.dragging_id.is_some() {
        return Some(Shape::Arrow);
    }
    drop(wm);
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
        return Some(Shape::Arrow);
    }
    if !crate::gui::notif_center::is_open() && NOTIF_SYS.try_lock()?.over_toast(x, y) {
        return Some(Shape::Arrow);
    }
    // The window on top there.
    let (id, rect, hit) = {
        let wm = DESKTOP_WM.try_lock()?;
        let Some((id, rect, hit)) = wm.windows.iter().rev().find_map(|w| match w.hit_test(x, y) {
            WindowHit::None => None,
            hit => Some((w.id, w.rect.clone(), hit)),
        }) else {
            return Some(Shape::Arrow);
        };
        (id, rect, hit)
    };
    if let Some(s) = Shape::for_hit(hit) {
        return Some(s);
    }
    if hit != WindowHit::Content {
        return Some(Shape::Arrow);
    }
    let text = crate::userland::apps::pointer_over_text(id, rect, x, y)?;
    Some(if text { Shape::IBeam } else { Shape::Arrow })
}
