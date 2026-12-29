//! Regions: sets of pixels, kept as rectangles in bands (top to bottom, each
//! band's left to right, none overlapping), as Windows gives them out.
//!
//! What draws here clips to one rectangle, so a DC's clip region is one too.
//! World transforms: only the identity. Paths and metafiles: not yet.

use alloc::vec::Vec;

use crate::{Bool, Handle, Obj, TABLE};

pub(crate) type Rect = [i32; 4];

const ERROR: i32 = 0;
const NULLREGION: i32 = 1;
const SIMPLEREGION: i32 = 2;
const COMPLEXREGION: i32 = 3;

fn kind(r: &[Rect]) -> i32 {
    match r.len() {
        0 => NULLREGION,
        1 => SIMPLEREGION,
        _ => COMPLEXREGION,
    }
}

fn bounds(r: &[Rect]) -> Rect {
    r.iter().copied().reduce(|a, b| [a[0].min(b[0]), a[1].min(b[1]), a[2].max(b[2]), a[3].max(b[3])]).unwrap_or([0; 4])
}

fn rect(l: i32, t: i32, r: i32, b: i32) -> Vec<Rect> {
    let r = [l.min(r), t.min(b), l.max(r), t.max(b)];
    if r[0] == r[2] || r[1] == r[3] { Vec::new() } else { alloc::vec![r] }
}

/// The pixels `keep` says yes to, given whether each is in `a` and in `b`.
fn combine(a: &[Rect], b: &[Rect], keep: impl Fn(bool, bool) -> bool) -> Vec<Rect> {
    let mut ys: Vec<i32> = a.iter().chain(b).flat_map(|r| [r[1], r[3]]).collect();
    ys.sort_unstable();
    ys.dedup();
    let mut out: Vec<Rect> = Vec::new();
    let mut above = 0; // where the band before starts in `out`
    for y in ys.windows(2) {
        let spans = |r: &[Rect]| -> Vec<(i32, i32)> { r.iter().filter(|r| r[1] <= y[0] && r[3] >= y[1]).map(|r| (r[0], r[2])).collect() };
        let (sa, sb) = (spans(a), spans(b));
        let mut xs: Vec<i32> = sa.iter().chain(&sb).flat_map(|s| [s.0, s.1]).collect();
        xs.sort_unstable();
        xs.dedup();
        let start = out.len();
        for x in xs.windows(2) {
            let has = |s: &[(i32, i32)]| s.iter().any(|s| s.0 <= x[0] && s.1 >= x[1]);
            if !keep(has(&sa), has(&sb)) {
                continue;
            }
            match out[start..].last_mut() {
                Some(r) if r[2] == x[0] => r[2] = x[1],
                _ => out.push([x[0], y[0], x[1], y[1]]),
            }
        }
        // The same as the band it touches above: one band.
        let same = start - above == out.len() - start
            && out[above..start].iter().zip(&out[start..]).all(|(p, q)| p[3] == q[1] && p[0] == q[0] && p[2] == q[2]);
        if same {
            out.truncate(start);
            out[above..].iter_mut().for_each(|r| r[3] = y[1]);
        } else {
            above = start;
        }
    }
    out
}

pub(crate) fn get(h: Handle) -> Option<Vec<Rect>> {
    match TABLE.lock().get(h) {
        Some(Obj::Region(r)) => Some(r.clone()),
        _ => None,
    }
}

/// What of `r` is within `w` pixels of its left or right side, or `h` of its
/// top or bottom.
pub(crate) fn edge(r: &[Rect], w: i32, h: i32) -> Vec<Rect> {
    let moved = |x: i32, y: i32| -> Vec<Rect> { r.iter().map(|r| [r[0] + x, r[1] + y, r[2] + x, r[3] + y]).collect() };
    let inside = [moved(w, 0), moved(-w, 0), moved(0, h), moved(0, -h)].iter().fold(r.to_vec(), |a, b| combine(&a, b, |a, b| a && b));
    combine(r, &inside, |a, b| a && !b)
}

/// Put `r` in region `h`; what kind it is, ERROR if `h` isn't a region.
fn set(h: Handle, r: Vec<Rect>) -> i32 {
    match TABLE.lock().get(h) {
        Some(Obj::Region(to)) => {
            *to = r;
            kind(to)
        }
        _ => ERROR,
    }
}

#[no_mangle]
pub extern "system" fn CreateRectRgn(l: i32, t: i32, r: i32, b: i32) -> Handle {
    TABLE.lock().add(Obj::Region(rect(l, t, r, b)))
}

#[no_mangle]
pub unsafe extern "system" fn CreateRectRgnIndirect(r: *const Rect) -> Handle {
    if r.is_null() {
        return 0;
    }
    let [l, t, r, b] = unsafe { *r };
    CreateRectRgn(l, t, r, b)
}

#[no_mangle]
pub extern "system" fn SetRectRgn(h: Handle, l: i32, t: i32, r: i32, b: i32) -> Bool {
    (set(h, rect(l, t, r, b)) != ERROR) as Bool
}

/// RGN_AND 1, OR 2, XOR 3, DIFF 4, COPY 5.
#[no_mangle]
pub extern "system" fn CombineRgn(to: Handle, a: Handle, b: Handle, mode: i32) -> i32 {
    let Some(a) = get(a) else { return ERROR };
    if mode == 5 {
        return set(to, a);
    }
    let Some(b) = get(b) else { return ERROR };
    let r = match mode {
        1 => combine(&a, &b, |a, b| a && b),
        2 => combine(&a, &b, |a, b| a || b),
        3 => combine(&a, &b, |a, b| a != b),
        4 => combine(&a, &b, |a, b| a && !b),
        _ => return ERROR,
    };
    set(to, r)
}

#[no_mangle]
pub extern "system" fn EqualRgn(a: Handle, b: Handle) -> Bool {
    match (get(a), get(b)) {
        (Some(a), Some(b)) => (a == b) as Bool,
        _ => 0,
    }
}

#[no_mangle]
pub unsafe extern "system" fn GetRgnBox(h: Handle, out: *mut Rect) -> i32 {
    let Some(r) = get(h).filter(|_| !out.is_null()) else { return ERROR };
    unsafe { *out = bounds(&r) };
    kind(&r)
}

#[no_mangle]
pub extern "system" fn PtInRegion(h: Handle, x: i32, y: i32) -> Bool {
    get(h).is_some_and(|r| r.iter().any(|&[l, t, r, b]| (l..r).contains(&x) && (t..b).contains(&y))) as Bool
}

/// Whether any of the rectangle is in the region.
#[no_mangle]
pub unsafe extern "system" fn RectInRegion(h: Handle, rect: *const Rect) -> Bool {
    let Some(r) = get(h).filter(|_| !rect.is_null()) else { return 0 };
    let [x0, y0, x1, y1] = unsafe { rect.read_unaligned() };
    let (left, right, top, bottom) = (x0.min(x1), x0.max(x1), y0.min(y1), y0.max(y1));
    r.iter().any(|&[l, t, r, b]| l < right && left < r && t < bottom && top < b) as Bool
}

/// RGNDATA: a 32-byte header (its size, RDH_RECTANGLES, how many, their
/// bytes, their bounds), and the rectangles. The size it takes with no buffer.
#[no_mangle]
pub unsafe extern "system" fn GetRegionData(h: Handle, size: u32, out: *mut u8) -> u32 {
    let Some(r) = get(h) else { return 0 };
    let bytes = r.len() * 16;
    let need = 32 + bytes as u32;
    if out.is_null() {
        return need;
    }
    if size < need {
        return 0;
    }
    unsafe {
        (out as *mut [u32; 4]).write_unaligned([32, 1, r.len() as u32, bytes as u32]);
        (out.add(16) as *mut Rect).write_unaligned(bounds(&r));
        core::ptr::copy_nonoverlapping(r.as_ptr() as *const u8, out.add(32), bytes);
    }
    need
}

/// The DC draws only in the region (device coordinates); 0: everywhere.
#[no_mangle]
pub extern "system" fn SelectClipRgn(hdc: Handle, h: Handle) -> i32 {
    let clip = if h == 0 {
        None
    } else {
        let Some(r) = get(h) else { return ERROR };
        if r.len() > 1 {
            say(b"[GDI32] SelectClipRgn clips to the box around the region\n\0");
        }
        Some(bounds(&r))
    };
    match TABLE.lock().dc(hdc) {
        Some(dc) => {
            dc.s.clip = clip.map(|c| (c[0], c[1], c[2], c[3]));
            if clip.is_some_and(|c| c[0] == c[2]) { NULLREGION } else { SIMPLEREGION }
        }
        None => ERROR,
    }
}

/// 1 and the clip region, 0 if there is none, -1 for an error.
#[no_mangle]
pub extern "system" fn GetClipRgn(hdc: Handle, h: Handle) -> i32 {
    let clip = match TABLE.lock().dc(hdc) {
        Some(dc) => dc.s.clip,
        None => return -1,
    };
    match clip {
        None => 0,
        Some((l, t, r, b)) => {
            // An empty clip can come with its edges crossed.
            let r = if l < r && t < b { rect(l, t, r, b) } else { Vec::new() };
            if set(h, r) == ERROR { -1 } else { 1 }
        }
    }
}

// -----| world transforms |-----

const IDENTITY: [f32; 6] = [1.0, 0.0, 0.0, 1.0, 0.0, 0.0];

#[no_mangle]
pub unsafe extern "system" fn GetWorldTransform(hdc: Handle, out: *mut [f32; 6]) -> Bool {
    if out.is_null() || TABLE.lock().dc(hdc).is_none() {
        return 0;
    }
    unsafe { *out = IDENTITY };
    1
}

#[no_mangle]
pub unsafe extern "system" fn SetWorldTransform(hdc: Handle, x: *const [f32; 6]) -> Bool {
    (TABLE.lock().dc(hdc).is_some() && !x.is_null() && unsafe { *x } == IDENTITY) as Bool
}

/// MWT_IDENTITY (1) puts the identity back; the others multiply by `x`.
#[no_mangle]
pub unsafe extern "system" fn ModifyWorldTransform(hdc: Handle, x: *const [f32; 6], mode: u32) -> Bool {
    if mode == 1 {
        return TABLE.lock().dc(hdc).is_some() as Bool;
    }
    unsafe { SetWorldTransform(hdc, x) }
}

// -----| not yet |-----

#[link(name = "kernel32", kind = "raw-dylib")]
unsafe extern "system" {
    fn OutputDebugStringA(text: *const u8);
}

fn say(text: &[u8]) {
    unsafe { OutputDebugStringA(text.as_ptr()) };
}

macro_rules! missing {
    ($($name:ident -> $answer:expr),* $(,)?) => {
        $(
            #[no_mangle]
            pub extern "system" fn $name() -> i64 {
                say(concat!("[GDI32] ", stringify!($name), " isn't implemented yet\n\0").as_bytes());
                $answer
            }
        )*
    };
}

missing! {
    // Paths.
    BeginPath -> 0, EndPath -> 0, CloseFigure -> 0, FillPath -> 0, StrokePath -> 0, StrokeAndFillPath -> 0, WidenPath -> 0, SelectClipPath -> 0,
    SetArcDirection -> 0, SetMiterLimit -> 0,
    // Metafiles.
    CreateEnhMetaFileW -> 0, CloseEnhMetaFile -> 0, DeleteEnhMetaFile -> 0, EnumEnhMetaFile -> 0, GdiComment -> 0, GetEnhMetaFileBits -> 0,
    GetEnhMetaFileHeader -> 0, PlayEnhMetaFile -> 0, PlayEnhMetaFileRecord -> 0, SetEnhMetaFileBits -> 0,
    CopyEnhMetaFileW -> 0, GetEnhMetaFileDescriptionW -> 0, GetEnhMetaFilePaletteEntries -> 0, GetWinMetaFileBits -> 0, SetWinMetaFileBits -> 0,
    // GDI_ERROR.
    GetFontData -> u32::MAX as i64,
}

/// Displays have no colour profiles.
#[no_mangle]
pub extern "system" fn GetICMProfileW(_hdc: Handle, _size: *mut u32, _name: *mut u16) -> Bool {
    0
}

/// Nothing is drawn later, so there's nothing to cancel.
#[no_mangle]
pub extern "system" fn CancelDC(hdc: Handle) -> Bool {
    TABLE.lock().dc(hdc).is_some() as Bool
}
