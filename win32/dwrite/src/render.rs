//! IDWriteGlyphRunAnalysis: a run of glyphs drawn as coverage; and
//! IDWriteRenderingParams3.
//!
//! Two kinds of texture, one byte a pixel (grey, or all or nothing) and
//! three (ClearType: red, green and blue thirds of a pixel). A run has the one
//! its modes ask for; the other's bounds are empty.

use alloc::vec::Vec;

use crate::com::*;
use crate::face::{self, Matrix, Run};
use crate::font;

/// The biggest side of a run's picture, in pixels or thirds.
const MAX_SIDE: i32 = 8192;

pub struct Coverage {
    /// Is it three bytes a pixel?
    thirds: bool,
    /// Left, top, right, bottom in pixels.
    bounds: [i32; 4],
    /// Rows of (right - left) pixels.
    data: Vec<u8>,
}
pub type Analysis = Obj<Coverage>;

static ANALYSIS_VTBL: Vtbl<6> = vtbl![texture_bounds, texture, blend_params];
static ANALYSIS: Kind = Kind::of::<Coverage, 6>(&[Guid(0x7d97dbf7, 0xe085, 0x42d4, [0x81, 0xe3, 0x6a, 0x88, 0x3b, 0xde, 0xd1, 0x18])], &ANALYSIS_VTBL);

/// `scale` is pixels to a unit; `grey`: smooth, without the thirds.
pub unsafe fn analyse(run: *const Run, scale: f32, transform: *const Matrix, mode: u32, grey: bool, origin: (f32, f32), out: *mut *mut Analysis) -> HResult {
    if run.is_null() || out.is_null() {
        return E_INVALIDARG;
    }
    let run = unsafe { &*run };
    // Outline mode is for GetGlyphRunOutline, and Default has to be resolved.
    if mode == 0 || mode == 6 || mode > 7 || run.count != 0 && run.ids.is_null() {
        return E_INVALIDARG;
    }
    if run.sideways != 0 {
        return face::no_sideways();
    }
    let Some(sized) = (unsafe { face::of(run.face) }) else { return E_INVALIDARG };
    let aliased = mode == 1;
    let thirds = !aliased && !grey;
    let m = if transform.is_null() { [1.0, 0.0, 0.0, 1.0, 0.0, 0.0] } else { unsafe { *transform } };
    // To Q8 pixels (thirds of them across, for ClearType).
    let across = if thirds { 768.0 } else { 256.0 };
    let per_unit = run.em / sized.face.font.units_per_em as f32;
    let whole = |v: f32| {
        let v = v.clamp(-8e6, 8e6);
        (if v < 0.0 { v - 0.5 } else { v + 0.5 }) as i32
    };
    let (mut pts, mut ends) = (Vec::new(), Vec::new());
    for (gid, x, y) in unsafe { face::places(&sized.face, run) } {
        let Some(s) = face::shape(sized, gid) else { return DWRITE_E_FILEFORMAT };
        let before = pts.len();
        pts.extend(s.pts.iter().map(|p| {
            let (px, py) = ((origin.0 + x + p.0 * per_unit) * scale, (origin.1 + y - p.1 * per_unit) * scale);
            (whole((px * m[0] + py * m[2] + m[4]) * across), whole((px * m[1] + py * m[3] + m[5]) * 256.0), p.2)
        }));
        ends.extend(s.ends.iter().map(|e| before + e));
    }
    let Some(g) = font::fill(&pts, &ends, MAX_SIDE) else { return E_INVALIDARG };
    let body = if g.data.is_empty() {
        Coverage { thirds, bounds: [0; 4], data: Vec::new() }
    } else if thirds {
        filtered(&g)
    } else {
        let mut data = g.data;
        if aliased {
            data.iter_mut().for_each(|c| *c = if *c >= 128 { 255 } else { 0 });
        }
        Coverage { thirds, bounds: [g.left, g.top, g.left + g.w, g.top + g.h], data }
    };
    unsafe { give(out, &ANALYSIS, body) }
}

/// Each third is spread over the five around it (1 2 3 2 1), so a stem isn't
/// one colour.
fn filtered(g: &font::Glyph) -> Coverage {
    let left = (g.left - 2).div_euclid(3);
    let right = (g.left + g.w + 2 + 2).div_euclid(3);
    let row = (right - left) as usize * 3;
    let mut data = alloc::vec![0u8; row * g.h as usize];
    for (to, from) in data.chunks_exact_mut(row).zip(g.data.chunks_exact(g.w as usize)) {
        for (i, t) in to.iter_mut().enumerate() {
            let at = left * 3 + i as i32 - g.left;
            let sum: u32 = [1u32, 2, 3, 2, 1].iter().zip(at - 2..).map(|(w, k)| w * from.get(k as usize).map_or(0, |&c| c as u32)).sum();
            *t = (sum / 9) as u8;
        }
    }
    Coverage { thirds: true, bounds: [left, g.top, right, g.top + g.h], data }
}

unsafe extern "system" fn texture_bounds(this: &Analysis, kind: u32, out: *mut [i32; 4]) -> HResult {
    if out.is_null() || kind > 1 {
        return E_INVALIDARG;
    }
    unsafe { *out = if (kind == 1) == this.body.thirds { this.body.bounds } else { [0; 4] } };
    S_OK
}

/// The coverage in `want`; there's none outside the bounds.
unsafe extern "system" fn texture(this: &Analysis, kind: u32, want: *const [i32; 4], out: *mut u8, size: u32) -> HResult {
    if want.is_null() || out.is_null() || kind > 1 {
        return E_INVALIDARG;
    }
    let c = &this.body;
    let [l, t, r, b] = unsafe { *want };
    let deep = if kind == 1 { 3 } else { 1 };
    let (w, h) = ((r as i64 - l as i64).max(0), (b as i64 - t as i64).max(0));
    if w * h * deep as i64 > size as i64 {
        return E_NOT_SUFFICIENT_BUFFER;
    }
    let (w, h) = (w as usize, h as usize);
    let out = unsafe { core::slice::from_raw_parts_mut(out, w * h * deep) };
    out.fill(0);
    if (kind == 1) != c.thirds || out.is_empty() {
        return S_OK;
    }
    let [cl, ct, cr, cb] = c.bounds;
    let (x0, x1) = (l.max(cl), r.min(cr));
    if x0 >= x1 {
        return S_OK;
    }
    let row = (cr - cl) as usize * deep;
    let n = (x1 - x0) as usize * deep;
    for y in t.max(ct)..b.min(cb) {
        let from = (y - ct) as usize * row + (x0 - cl) as usize * deep;
        let to = (y - t) as usize * w * deep + (x0 - l) as usize * deep;
        out[to..to + n].copy_from_slice(&c.data[from..from + n]);
    }
    S_OK
}

unsafe extern "system" fn blend_params(_this: *mut (), params: *mut (), gamma: *mut f32, contrast: *mut f32, level: *mut f32) -> HResult {
    if params.is_null() || gamma.is_null() || contrast.is_null() || level.is_null() {
        return E_INVALIDARG;
    }
    unsafe {
        for (i, out) in [gamma, contrast, level].into_iter().enumerate() {
            *out = method::<unsafe extern "system" fn(*mut ()) -> f32>(params, 3 + i)(params);
        }
    }
    S_OK
}

// -----| rendering parameters |-----

#[derive(Clone, Copy)]
pub struct Params {
    pub gamma: f32,
    pub contrast: f32,
    pub grey_contrast: f32,
    pub level: f32,
    /// 0 flat, 1 RGB, 2 BGR.
    pub geometry: u32,
    pub mode: u32,
    pub grid: u32,
}
pub type ParamsObj = Obj<Params>;

impl Params {
    /// Windows' defaults.
    pub const DEFAULT: Params = Params { gamma: 1.8, contrast: 0.5, grey_contrast: 1.0, level: 1.0, geometry: 1, mode: 0, grid: 0 };

    pub unsafe fn give(self, out: *mut *mut ParamsObj) -> HResult {
        let positive = |v: f32| v >= 0.0;
        if !(self.gamma > 0.0 && self.gamma <= 256.0 && positive(self.contrast) && positive(self.grey_contrast) && (0.0..=1.0).contains(&self.level))
            || self.geometry > 2 || self.mode > 7 || self.grid > 2
        {
            return E_INVALIDARG;
        }
        unsafe { give(out, &PARAMS, self) }
    }
}

static PARAMS_VTBL: Vtbl<11> = vtbl![gamma, contrast, level, geometry, mode, grey_contrast, grid, mode1];
static PARAMS: Kind = Kind::of::<Params, 11>(
    &[
        Guid(0x2f0da53a, 0x2add, 0x47cd, [0x82, 0xee, 0xd9, 0xec, 0x34, 0x68, 0x8e, 0x75]),
        Guid(0x94413cf4, 0xa6fc, 0x4248, [0x8b, 0x50, 0x66, 0x74, 0x34, 0x8f, 0xca, 0xd3]),
        Guid(0xf9d711c3, 0x9777, 0x40ae, [0x87, 0xe8, 0x3e, 0x5a, 0xf9, 0xbf, 0x09, 0x48]),
        Guid(0xb7924baa, 0x391b, 0x412a, [0x8c, 0x5c, 0xe4, 0x4c, 0xc2, 0xd8, 0x67, 0xdc]),
    ],
    &PARAMS_VTBL,
);

unsafe extern "system" fn gamma(this: &ParamsObj) -> f32 {
    this.body.gamma
}
unsafe extern "system" fn contrast(this: &ParamsObj) -> f32 {
    this.body.contrast
}
unsafe extern "system" fn level(this: &ParamsObj) -> f32 {
    this.body.level
}
unsafe extern "system" fn grey_contrast(this: &ParamsObj) -> f32 {
    this.body.grey_contrast
}
unsafe extern "system" fn geometry(this: &ParamsObj) -> u32 {
    this.body.geometry
}
/// The older interface has no "downsampled" mode.
unsafe extern "system" fn mode(this: &ParamsObj) -> u32 {
    if this.body.mode == 7 { 5 } else { this.body.mode }
}
unsafe extern "system" fn mode1(this: &ParamsObj) -> u32 {
    this.body.mode
}
unsafe extern "system" fn grid(this: &ParamsObj) -> u32 {
    this.body.grid
}
