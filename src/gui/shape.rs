// -----| window shapes (NATIVE_ABI_DESIGN.md §6, N4) |-----
//
// A window that isn't a plain rectangle: rounded corners (a radius each) or
// a mask (an alpha image, one byte a pixel). The shape is used for:
//
// - painting: the window is drawn as any other (chrome, then content), and
//   then the pixels it only partly covers are blended with what was under it
//   (`save` before it is drawn, `composite` after), so its edge is smooth and
//   whatever is behind shows through its cut-away parts;
// - the shadow: a mask's is the shape itself, a little right and down; other
//   windows have the soft one of the system's look (gui::look);
// - hit-testing: a point the shape doesn't cover is not the window's, and
//   the click falls through to what is under it (DesktopWindow::hit_test).
//
// Damage: every frame draws from the wallpaper up, all of the screen or only
// the parts that changed (gui::damage, ui::limit). Inside those parts, what
// `save` keeps is always the current frame's pixels below the window; outside
// them nothing is saved or blended (it would be blended twice).
//
// Only the parts the shape partly covers are saved and blended: for a rounded
// window, its four corner squares; for a mask, the whole window. The rest of
// the window is opaque and stays as it was drawn.

use alloc::sync::Arc;
use alloc::vec::Vec;
use spin::Mutex;

use crate::gfx::graphics::Color;
use crate::gfx::render2d::IRect;
use crate::gui::gui_toolkit::Rect;

/// How far a masked window's shadow is offset right and down.
pub const SHADOW: i32 = 4;
/// The largest corner radius.
pub const MAX_RADIUS: u16 = 256;

/// A mask: one alpha byte per pixel, row by row (0 outside the window, 255
/// inside).
pub struct ShapeMask {
    pub w: u32,
    pub h: u32,
    pub alpha: Vec<u8>,
}

#[derive(Clone)]
pub enum WindowShape {
    Rect,
    /// Radii of the top-left, top-right, bottom-right and bottom-left
    /// corners.
    Rounded([u16; 4]),
    Mask(Arc<ShapeMask>),
}

impl WindowShape {
    pub fn is_rect(&self) -> bool {
        match self {
            WindowShape::Rect => true,
            WindowShape::Rounded(r) => r.iter().all(|&r| r == 0),
            WindowShape::Mask(_) => false,
        }
    }

    /// How much of the pixel at (lx, ly), in a window `w` by `h`, the shape
    /// covers: 0 (none) to 255 (all).
    pub fn coverage(&self, lx: i32, ly: i32, w: u32, h: u32) -> u8 {
        match self {
            WindowShape::Rect => {
                if lx >= 0 && ly >= 0 && lx < w as i32 && ly < h as i32 { 255 } else { 0 }
            }
            WindowShape::Rounded(radii) => rounded_coverage(lx, ly, w, h, radii, 0),
            WindowShape::Mask(m) => mask_coverage(m, lx, ly, w, h),
        }
    }

    /// The coverage of the shape drawn 1 px inside its edge: where it is
    /// less than `coverage`, the frame's border goes (a system frame on a
    /// rounded window, whose border follows the corners).
    fn inner_coverage(&self, lx: i32, ly: i32, w: u32, h: u32) -> u8 {
        match self {
            WindowShape::Rounded(radii) => rounded_coverage(lx, ly, w, h, radii, 1),
            _ => self.coverage(lx, ly, w, h),
        }
    }

    /// The parts of a `w` by `h` window that the shape covers only partly,
    /// in window coordinates. Outside them the shape covers every pixel.
    fn partial_rects(&self, w: u32, h: u32) -> Vec<(i32, i32, u32, u32)> {
        match self {
            WindowShape::Rect => Vec::new(),
            WindowShape::Rounded(radii) => {
                let r = clamp_radii(radii, w, h);
                let (w, h) = (w as i32, h as i32);
                let mut out = Vec::new();
                let corners = [(0, 0, r[0]), (w - r[1], 0, r[1]), (w - r[2], h - r[2], r[2]), (0, h - r[3], r[3])];
                for (x, y, r) in corners {
                    if r > 0 {
                        out.push((x, y, r as u32, r as u32));
                    }
                }
                out
            }
            WindowShape::Mask(_) => alloc::vec![(0, 0, w, h)],
        }
    }
}

/// Radii no bigger than half the side they're on, so opposite corners never
/// overlap.
fn clamp_radii(radii: &[u16; 4], w: u32, h: u32) -> [i32; 4] {
    let lim = (w.min(h) / 2) as i32;
    radii.map(|r| (r.min(MAX_RADIUS) as i32).min(lim))
}

/// Coverage of a rounded rectangle `w` by `h`, shrunk by `inset` on every
/// side (its radii too), at pixel (lx, ly): 4×4 samples a pixel in the
/// corners, in integer arithmetic (eighths of a pixel), exact elsewhere.
fn rounded_coverage(lx: i32, ly: i32, w: u32, h: u32, radii: &[u16; 4], inset: i32) -> u8 {
    let r = clamp_radii(radii, w, h).map(|r| (r - inset).max(0));
    let (x0, y0) = (inset, inset);
    let (x1, y1) = (w as i32 - inset, h as i32 - inset);
    if lx < x0 || ly < y0 || lx >= x1 || ly >= y1 {
        return 0;
    }
    // The corner whose square holds the pixel, and its circle's centre.
    let (cx, cy, rad) = if lx < x0 + r[0] && ly < y0 + r[0] {
        (x0 + r[0], y0 + r[0], r[0])
    } else if lx >= x1 - r[1] && ly < y0 + r[1] {
        (x1 - r[1], y0 + r[1], r[1])
    } else if lx >= x1 - r[2] && ly >= y1 - r[2] {
        (x1 - r[2], y1 - r[2], r[2])
    } else if lx < x0 + r[3] && ly >= y1 - r[3] {
        (x0 + r[3], y1 - r[3], r[3])
    } else {
        return 255;
    };
    let (cx8, cy8, r8) = (cx as i64 * 8, cy as i64 * 8, rad as i64 * 8);
    let mut inside = 0u32;
    for j in 0..4i64 {
        let dy = ly as i64 * 8 + 2 * j + 1 - cy8;
        for i in 0..4i64 {
            let dx = lx as i64 * 8 + 2 * i + 1 - cx8;
            if dx * dx + dy * dy <= r8 * r8 {
                inside += 1;
            }
        }
    }
    (inside * 255 / 16) as u8
}

/// A mask's coverage at (lx, ly) of a `w` by `h` window: its own pixel, or
/// the nearest one if the window isn't the mask's size.
fn mask_coverage(m: &ShapeMask, lx: i32, ly: i32, w: u32, h: u32) -> u8 {
    if lx < 0 || ly < 0 || lx >= w as i32 || ly >= h as i32 || m.w == 0 || m.h == 0 {
        return 0;
    }
    let mx = if w == m.w { lx as u32 } else { (lx as u64 * m.w as u64 / w.max(1) as u64) as u32 };
    let my = if h == m.h { ly as u32 } else { (ly as u64 * m.h as u64 / h.max(1) as u64) as u32 };
    m.alpha.get((my.min(m.h - 1) * m.w + mx.min(m.w - 1)) as usize).copied().unwrap_or(0)
}

/// a over b by t (0 = all a, 255 = all b), for 0x00RRGGBB pixels.
#[inline]
fn lerp(a: u32, b: u32, t: u32) -> u32 {
    let mut out = 0;
    for shift in [0, 8, 16] {
        let ca = (a >> shift) & 0xFF;
        let cb = (b >> shift) & 0xFF;
        out |= ((ca * (255 - t) + cb * t + 127) / 255) << shift;
    }
    out
}

/// The pixels under shaped windows, kept by `save` until `composite`
/// (only the GUI task draws, one window at a time).
static SAVED: Mutex<Vec<u32>> = Mutex::new(Vec::new());

/// The back buffer, with every drawing queued so far done.
fn back_buffer() -> Option<(*mut u32, i32)> {
    let ptr = crate::gui::ui::painter_ptr_flushed();
    if ptr.is_null() {
        return None;
    }
    Some((ptr, crate::gui::ui::screen_w() as i32))
}

/// Every pixel being drawn of `rect`'s partial parts, in order.
fn for_partial(rect: Rect, shape: &WindowShape, sw: i32, mut f: impl FnMut(i32, i32, usize)) {
    for (px, py, pw, ph) in shape.partial_rects(rect.w, rect.h) {
        for_limited(rect, (px, py, pw as i32, ph as i32), sw, &mut f);
    }
}

/// The pixels of a window's `part` (x, y, w, h, in window coordinates) that
/// the frame is drawing (ui::limit): `f(lx, ly, index in the back buffer)`.
fn for_limited(rect: Rect, part: (i32, i32, i32, i32), sw: i32, f: &mut impl FnMut(i32, i32, usize)) {
    let on = IRect::new(rect.x + part.0, rect.y + part.1, part.2, part.3).intersect(&crate::gui::ui::limit());
    for y in on.y..on.bottom() {
        for x in on.x..on.right() {
            f(x - rect.x, y - rect.y, (y * sw + x) as usize);
        }
    }
}

/// Keep what is under the parts of a window at `rect` that its shape only
/// partly covers: call before the window is drawn.
pub fn save(rect: Rect, shape: &WindowShape) {
    let Some((ptr, sw)) = back_buffer() else { return };
    let mut saved = SAVED.lock();
    saved.clear();
    for_partial(rect, shape, sw, |_, _, i| {
        // SAFETY: i is inside the screen-sized back buffer (for_partial
        // stays inside ui::limit, which is on the screen), which the frame's BackBufferGuard
        // holds for the GUI task.
        saved.push(unsafe { *ptr.add(i) });
    });
}

/// Finish a window at `rect` drawn since `save`: blend its partly covered
/// pixels with what was under them and draw `border` along a rounded edge (a
/// system frame). A mask's shadow is drawn in its shape; a rounded window's is
/// already there (look::window_shadow, before `save`).
pub fn composite(rect: Rect, shape: &WindowShape, border: Option<Color>) {
    let Some((ptr, sw)) = back_buffer() else { return };
    let saved = SAVED.lock();
    let (w, h) = (rect.w, rect.h);
    let border = border.map(|c| (c.r as u32) << 16 | (c.g as u32) << 8 | c.b as u32);
    let masked = matches!(shape, WindowShape::Mask(_));
    let shadow = |lx: i32, ly: i32| if masked { shape.coverage(lx - SHADOW, ly - SHADOW, w, h) as u32 } else { 0 };
    let mut k = 0;
    for_partial(rect, shape, sw, |lx, ly, i| {
        let under = saved.get(k).copied().unwrap_or(0);
        k += 1;
        // SAFETY: as in save.
        let px = unsafe { &mut *ptr.add(i) };
        let a = shape.coverage(lx, ly, w, h) as u32;
        let mut drawn = *px;
        if let Some(b) = border {
            let inner = shape.inner_coverage(lx, ly, w, h) as u32;
            if inner < 255 {
                drawn = lerp(b, drawn, inner);
            }
        }
        if a == 255 {
            *px = drawn;
            return;
        }
        let under = lerp(under, 0, shadow(lx, ly));
        *px = lerp(under, drawn, a);
    });
    if !masked {
        return;
    }
    // The shadow beyond the window's right and bottom edges, where nothing
    // of the window was drawn.
    let strips = [
        (w as i32, SHADOW, SHADOW, h as i32),
        (SHADOW, h as i32, w as i32 - SHADOW, SHADOW),
    ];
    for strip in strips {
        for_limited(rect, strip, sw, &mut |lx, ly, i| {
            let s = shadow(lx, ly);
            if s != 0 {
                // SAFETY: as in save.
                let p = unsafe { &mut *ptr.add(i) };
                *p = lerp(*p, 0, s);
            }
        });
    }
}
