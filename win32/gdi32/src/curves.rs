//! Curves (arcs, pies, chords, Bezier splines) as short straight lines, and
//! the drawing calls few programs make: flood fills, gradients, region frames,
//! blits through a mask.

use alloc::vec::Vec;

use crate::draw::{self, pixel};
use crate::{dev, with_dc, Bool, Handle, Obj, TABLE};

type Point = (i32, i32);

/// The cosine and sine of one degree.
const DEGREE: (f64, f64) = (0.999_847_695_156_391_2, 0.017_452_406_437_283_512);

/// (x, y) turned counter-clockwise by an angle's (cosine, sine).
fn turn(v: (f64, f64), by: (f64, f64)) -> (f64, f64) {
    (v.0 * by.0 - v.1 * by.1, v.0 * by.1 + v.1 * by.0)
}

fn sqrt(v: f64) -> f64 {
    let mut r = v.max(1.0);
    for _ in 0..60 {
        let next = (r + v / r) / 2.0;
        if (next - r).abs() <= r * 1e-12 {
            break;
        }
        r = next;
    }
    r
}

fn nearest(v: f64) -> i32 {
    (if v < 0.0 { v - 0.5 } else { v + 0.5 }) as i32
}

/// The points of the ellipse in a rectangle from where the line from its
/// middle to `from` crosses it, counter-clockwise, to where the one to `to`
/// does (all the way round if that's the same), and the middle.
fn arc(l: i32, t: i32, r: i32, b: i32, from: Point, to: Point) -> (Vec<Point>, Point) {
    let (l, r, t, b) = (l.min(r) as f64, l.max(r) as f64 - 1.0, t.min(b) as f64, t.max(b) as f64 - 1.0);
    let (cx, cy, rx, ry) = ((l + r) / 2.0, (t + b) / 2.0, ((r - l) / 2.0).max(0.0), ((b - t) / 2.0).max(0.0));
    let toward = |p: Point| {
        let (x, y) = ((p.0 as f64 - cx) / rx.max(0.5), (cy - p.1 as f64) / ry.max(0.5));
        let n = sqrt(x * x + y * y);
        if n < 1e-9 { (1.0, 0.0) } else { (x / n, y / n) }
    };
    let at = |v: (f64, f64)| (nearest(cx + rx * v.0), nearest(cy - ry * v.1));
    let (mut v, end) = (toward(from), toward(to));
    let mut out = Vec::with_capacity(362);
    let near = |v: (f64, f64)| {
        let (dot, cross) = (v.0 * end.0 + v.1 * end.1, v.0 * end.1 - v.1 * end.0);
        dot >= DEGREE.0 && cross >= -1e-9
    };
    let whole = (v.0 - end.0).abs() < 1e-9 && (v.1 - end.1).abs() < 1e-9;
    for i in 0..360 {
        out.push(at(v));
        if near(v) && !(whole && i == 0) {
            break;
        }
        v = turn(v, DEGREE);
    }
    out.push(at(end));
    out.dedup();
    (out, (nearest(cx), nearest(cy)))
}

fn lines(hdc: Handle, pts: &[Point]) -> Bool {
    unsafe { crate::Polyline(hdc, pts.as_ptr() as *const i32, pts.len() as i32) }
}

fn shape(hdc: Handle, pts: &[Point]) -> Bool {
    unsafe { crate::Polygon(hdc, pts.as_ptr() as *const i32, pts.len() as i32) }
}

#[no_mangle]
pub extern "system" fn Arc(hdc: Handle, l: i32, t: i32, r: i32, b: i32, x0: i32, y0: i32, x1: i32, y1: i32) -> Bool {
    lines(hdc, &arc(l, t, r, b, (x0, y0), (x1, y1)).0)
}

/// Arc, with a line to it from where the DC is, which moves to its end.
#[no_mangle]
pub extern "system" fn ArcTo(hdc: Handle, l: i32, t: i32, r: i32, b: i32, x0: i32, y0: i32, x1: i32, y1: i32) -> Bool {
    let pts = arc(l, t, r, b, (x0, y0), (x1, y1)).0;
    unsafe { crate::PolylineTo(hdc, pts.as_ptr() as *const i32, pts.len() as i32) }
}

#[no_mangle]
pub extern "system" fn Chord(hdc: Handle, l: i32, t: i32, r: i32, b: i32, x0: i32, y0: i32, x1: i32, y1: i32) -> Bool {
    shape(hdc, &arc(l, t, r, b, (x0, y0), (x1, y1)).0)
}

#[no_mangle]
pub extern "system" fn Pie(hdc: Handle, l: i32, t: i32, r: i32, b: i32, x0: i32, y0: i32, x1: i32, y1: i32) -> Bool {
    let (mut pts, middle) = arc(l, t, r, b, (x0, y0), (x1, y1));
    pts.push(middle);
    shape(hdc, &pts)
}

/// A line from where the DC is to the start of an arc, and the arc: degrees
/// from the right, counter-clockwise (clockwise for a negative `sweep`).
#[no_mangle]
pub extern "system" fn AngleArc(hdc: Handle, x: i32, y: i32, radius: u32, start: f32, sweep: f32) -> Bool {
    if !start.is_finite() || !sweep.is_finite() {
        return 0;
    }
    // Any number of degrees, by whole ones and what's left.
    let turned = |mut v: (f64, f64), degrees: f64| {
        let degrees = degrees - (degrees / 360.0) as i64 as f64 * 360.0;
        let one = if degrees < 0.0 { (DEGREE.0, -DEGREE.1) } else { DEGREE };
        for _ in 0..degrees.abs() as i32 {
            v = turn(v, one);
        }
        let left = (degrees - degrees as i32 as f64) * core::f64::consts::PI / 180.0;
        turn(v, (1.0 - left * left / 2.0, left - left * left * left / 6.0))
    };
    let at = |v: (f64, f64)| (nearest(x as f64 + radius as f64 * v.0), nearest(y as f64 - radius as f64 * v.1));
    let first = turned((1.0, 0.0), start as f64);
    let sweep = (sweep as f64).clamp(-360.0, 360.0);
    let mut pts = alloc::vec![at(first)];
    for i in 1..=sweep.abs() as i32 {
        pts.push(at(turned(first, if sweep < 0.0 { -i as f64 } else { i as f64 })));
    }
    pts.push(at(turned(first, sweep)));
    pts.dedup();
    unsafe { crate::PolylineTo(hdc, pts.as_ptr() as *const i32, pts.len() as i32) }
}

/// The points of splines joined end to end, each of the last one's end, two
/// points it's pulled towards and its own end.
fn splines(pts: &[Point]) -> Vec<Point> {
    let mut out = alloc::vec![pts[0]];
    for s in pts[..].windows(4).step_by(3) {
        let length: i64 = s.windows(2).map(|p| (p[1].0 as i64 - p[0].0 as i64).abs() + (p[1].1 as i64 - p[0].1 as i64).abs()).sum();
        let steps = (length / 4).clamp(4, 200);
        for i in 1..=steps {
            let u = i as f64 / steps as f64;
            let w = 1.0 - u;
            let k = [w * w * w, 3.0 * w * w * u, 3.0 * w * u * u, u * u * u];
            let sum = |f: fn(&Point) -> i32| nearest(s.iter().zip(k).map(|(p, k)| f(p) as f64 * k).sum());
            out.push((sum(|p| p.0), sum(|p| p.1)));
        }
    }
    out.dedup();
    out
}

#[no_mangle]
pub unsafe extern "system" fn PolyBezier(hdc: Handle, pts: *const i32, n: u32) -> Bool {
    if pts.is_null() || n < 4 || n % 3 != 1 {
        return 0;
    }
    lines(hdc, &splines(&unsafe { crate::points(pts, n as i32) }))
}

/// PolyBezier from where the DC is, which moves to the end.
#[no_mangle]
pub unsafe extern "system" fn PolyBezierTo(hdc: Handle, pts: *const i32, n: u32) -> Bool {
    if pts.is_null() || n < 3 || n % 3 != 0 {
        return 0;
    }
    let Some(start) = TABLE.lock().dc(hdc).map(|dc| dc.s.pos) else { return 0 };
    let mut all = alloc::vec![start];
    all.extend(unsafe { crate::points(pts, n as i32) });
    let line = splines(&all);
    unsafe { crate::PolylineTo(hdc, line[1..].as_ptr() as *const i32, line.len() as i32 - 1) }
}

/// Calls `proc` with each point of a line but the last.
#[no_mangle]
pub unsafe extern "system" fn LineDDA(x0: i32, y0: i32, x1: i32, y1: i32, proc: Option<unsafe extern "system" fn(i32, i32, i64)>, lp: i64) -> Bool {
    let Some(proc) = proc else { return 0 };
    let (dx, dy) = (x1 as i64 - x0 as i64, y1 as i64 - y0 as i64);
    let n = dx.abs().max(dy.abs());
    let along = |from: i32, d: i64, i: i64| {
        let twice = 2 * d.abs() * i + n;
        (from as i64 + d.signum() * (twice / (2 * n))) as i32
    };
    for i in 0..n {
        unsafe { proc(along(x0, dx, i), along(y0, dy, i), lp) };
    }
    1
}

/// Whether any of the rectangle can be drawn on.
#[no_mangle]
pub unsafe extern "system" fn RectVisible(hdc: Handle, rect: *const [i32; 4]) -> Bool {
    if rect.is_null() {
        return 0;
    }
    let mut clip = [0i32; 4];
    if crate::GetClipBox(hdc, &mut clip) <= 1 {
        return 0; // An error, or nothing.
    }
    let r = unsafe { rect.read_unaligned() };
    (r[0].min(r[2]) < clip[2] && clip[0] < r[0].max(r[2]) && r[1].min(r[3]) < clip[3] && clip[1] < r[1].max(r[3])) as Bool
}

/// Where brushes' patterns start: always the corner.
#[no_mangle]
pub unsafe extern "system" fn GetBrushOrgEx(hdc: Handle, out: *mut [i32; 2]) -> Bool {
    if out.is_null() || TABLE.lock().dc(hdc).is_none() {
        return 0;
    }
    unsafe { *out = [0; 2] };
    1
}

/// (Brushes are plain colours here, so where they start doesn't show.)
#[no_mangle]
pub unsafe extern "system" fn SetBrushOrgEx(hdc: Handle, _x: i32, _y: i32, old: *mut [i32; 2]) -> Bool {
    if TABLE.lock().dc(hdc).is_none() {
        return 0;
    }
    if !old.is_null() {
        unsafe { *old = [0; 2] };
    }
    1
}

/// Fills with the brush from (x, y): up to `color` (FLOODFILLBORDER, 0), or as
/// far as `color` goes (FLOODFILLSURFACE, 1).
#[no_mangle]
pub extern "system" fn ExtFloodFill(hdc: Handle, x: i32, y: i32, color: u32, kind: u32) -> Bool {
    let mut filled = false;
    with_dc(hdc, |t, c| {
        let (x, y) = dev(t, hdc, x, y);
        let Some(brush) = t.dc_brush(hdc) else { return };
        let key = pixel(color) & 0xFF_FFFF;
        if !c.contains(x, y) {
            return;
        }
        let (w, h) = ((c.x1 - c.x0) as usize, (c.y1 - c.y0) as usize);
        let mut seen = alloc::vec![false; w * h];
        let mut left = alloc::vec![(x, y)];
        while let Some((x, y)) = left.pop() {
            let Some(p) = c.get(x, y) else { continue };
            let i = (y - c.y0) as usize * w + (x - c.x0) as usize;
            if seen[i] || (p == key) != (kind == 1) {
                continue;
            }
            seen[i] = true;
            c.put(x, y, brush, draw::R2_COPYPEN);
            filled = true;
            left.extend([(x - 1, y), (x + 1, y), (x, y - 1), (x, y + 1)]);
        }
    });
    filled as Bool
}

/// Fills rectangles (a region's) with a brush.
fn fill(hdc: Handle, brush: Handle, rects: &[[i32; 4]]) -> Bool {
    let old = crate::SelectObject(hdc, brush);
    if old == 0 {
        return 0;
    }
    const PATCOPY: u32 = 0x00F0_0021;
    for r in rects {
        crate::PatBlt(hdc, r[0], r[1], r[2] - r[0], r[3] - r[1], PATCOPY);
    }
    crate::SelectObject(hdc, old);
    1
}

#[no_mangle]
pub extern "system" fn FillRgn(hdc: Handle, region: Handle, brush: Handle) -> Bool {
    match crate::region::get(region) {
        Some(r) => fill(hdc, brush, &r),
        None => 0,
    }
}

/// A region's edge, `w` wide at the sides and `h` high above and below.
#[no_mangle]
pub extern "system" fn FrameRgn(hdc: Handle, region: Handle, brush: Handle, w: i32, h: i32) -> Bool {
    match crate::region::get(region) {
        Some(r) if w > 0 && h > 0 => fill(hdc, brush, &crate::region::edge(&r, w, h)),
        _ => 0,
    }
}

/// BitBlt, by raster operation `rop4 & 0xFFFFFF` where the mask bitmap has a 1
/// and by the one for the background (its top byte) where it has a 0.
#[no_mangle]
pub unsafe extern "system" fn MaskBlt(dst: Handle, x: i32, y: i32, w: i32, h: i32, src: Handle, sx: i32, sy: i32, mask: Handle, mx: i32, my: i32, rop4: u32) -> Bool {
    let (front, back) = (rop4 & 0xFF_FFFF, rop4 >> 8 & 0xFF_0000);
    if mask == 0 {
        return crate::BitBlt(dst, x, y, w, h, src, sx, sy, front);
    }
    let (mw, mh) = match TABLE.lock().get(mask) {
        Some(Obj::Bitmap(b)) => (b.w, b.h),
        _ => return 0,
    };
    if w <= 0 || h <= 0 || mx < 0 || my < 0 || mx + w > mw || my + h > mh {
        return 0;
    }
    let mut bmi = [0u32; 13];
    bmi[..4].copy_from_slice(&[40, mw as u32, -mh as u32, 1 | 32 << 16]);
    let mut bits = alloc::vec![0u32; (mw * mh) as usize];
    unsafe { crate::dib::GetDIBits(0, mask, 0, mh as u32, bits.as_mut_ptr() as *mut u8, bmi.as_mut_ptr() as *mut u8, 0) };
    for row in 0..h {
        let line = &bits[((my + row) * mw + mx) as usize..][..w as usize];
        let mut at = 0;
        while at < w {
            let on = line[at as usize] & 0xFF_FFFF != 0;
            let run = line[at as usize..].iter().take_while(|&&p| (p & 0xFF_FFFF != 0) == on).count() as i32;
            if crate::BitBlt(dst, x + at, y + row, run, 1, src, sx + at, sy + row, if on { front } else { back }) == 0 {
                return 0;
            }
            at += run;
        }
    }
    1
}

/// TRIVERTEX: x, y, then red, green, blue and alpha, 16 bits each.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct Vertex {
    x: i32,
    y: i32,
    c: [u16; 4],
}

/// Colours that run from one corner to another: across (0) or down (1) a
/// rectangle's two corners, or over a triangle's three (2).
#[no_mangle]
pub unsafe extern "system" fn GdiGradientFill(hdc: Handle, v: *const Vertex, n: u32, mesh: *const u32, count: u32, mode: u32) -> Bool {
    if v.is_null() || mesh.is_null() || mode > 2 {
        return 0;
    }
    let v = unsafe { core::slice::from_raw_parts(v, n as usize) };
    let corners = if mode == 2 { 3 } else { 2 };
    let mesh = unsafe { core::slice::from_raw_parts(mesh, count as usize * corners) };
    if mesh.iter().any(|&i| i >= n) {
        return 0;
    }
    let colour = |parts: &[(Vertex, i64)], whole: i64| {
        let one = |k: usize| (parts.iter().map(|(v, w)| v.c[k] as i64 * w).sum::<i64>() / whole.max(1) >> 8).clamp(0, 255) as u32;
        one(0) << 16 | one(1) << 8 | one(2)
    };
    with_dc(hdc, |t, c| {
        let v: Vec<Vertex> = v.iter().map(|p| {
            let (x, y) = dev(t, hdc, p.x, p.y);
            Vertex { x, y, c: p.c }
        }).collect();
        for m in mesh.chunks_exact(corners) {
            let p: Vec<Vertex> = m.iter().map(|&i| v[i as usize]).collect();
            let (x0, x1) = (p.iter().map(|p| p.x).min().unwrap(), p.iter().map(|p| p.x).max().unwrap());
            let (y0, y1) = (p.iter().map(|p| p.y).min().unwrap(), p.iter().map(|p| p.y).max().unwrap());
            for y in y0.max(c.y0)..y1.min(c.y1) {
                for x in x0.max(c.x0)..x1.min(c.x1) {
                    let at = match mode {
                        0 | 1 => {
                            let (i, whole) = if mode == 0 { ((x - p[0].x).abs(), x1 - x0) } else { ((y - p[0].y).abs(), y1 - y0) };
                            colour(&[(p[0], (whole - i) as i64), (p[1], i as i64)], whole as i64)
                        }
                        _ => {
                            let side = |a: Vertex, b: Vertex| (b.x - a.x) as i64 * (y - a.y) as i64 - (b.y - a.y) as i64 * (x - a.x) as i64;
                            let mut w = [side(p[1], p[2]), side(p[2], p[0]), side(p[0], p[1])];
                            let mut whole: i64 = w.iter().sum();
                            if whole < 0 {
                                w.iter_mut().for_each(|w| *w = -*w);
                                whole = -whole;
                            }
                            if whole == 0 || w.iter().any(|&w| w < 0) {
                                continue;
                            }
                            colour(&[(p[0], w[0]), (p[1], w[1]), (p[2], w[2])], whole)
                        }
                    };
                    c.put(x, y, at, draw::R2_COPYPEN);
                }
            }
        }
    })
}
