//! Shapes to pixels: curves to lines, strokes to shapes, and shapes to
//! rows of coverage (0 to 255), by either winding rule.
//!
//! Coverage is exact across a row and sampled down it, 16 or 8 lines to a
//! pixel. Coordinates are pixels, y down.

use alloc::vec::Vec;

use super::limits::{Fuel, Grow, Result};
use super::math::{self, Matrix};
use super::path::{Path, Seg};

/// Coordinates are cut to this: past any page at any zoom.
const FAR: f64 = 1.0e6;

/// A rectangle of pixels; x1 and y1 are past its end.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Box2 {
    pub x0: i32,
    pub y0: i32,
    pub x1: i32,
    pub y1: i32,
}

impl Box2 {
    pub fn new(x0: i32, y0: i32, x1: i32, y1: i32) -> Box2 {
        Box2 { x0, y0, x1, y1 }
    }

    /// Every pixel `r` = (x0, y0, x1, y1) touches.
    pub fn around(r: [f64; 4]) -> Box2 {
        // A hair inside, so an edge on a pixel boundary stays there.
        let e = 1.0 / 512.0;
        Box2::new(math::to_i32(math::floor(r[0] + e)), math::to_i32(math::floor(r[1] + e)), math::to_i32(math::ceil(r[2] - e)), math::to_i32(math::ceil(r[3] - e)))
    }

    pub fn and(&self, o: &Box2) -> Box2 {
        let r = Box2::new(self.x0.max(o.x0), self.y0.max(o.y0), self.x1.min(o.x1), self.y1.min(o.y1));
        if r.is_empty() { Box2::new(r.x0, r.y0, r.x0, r.y0) } else { r }
    }

    pub fn is_empty(&self) -> bool {
        self.x1 <= self.x0 || self.y1 <= self.y0
    }

    pub fn w(&self) -> usize {
        (self.x1 - self.x0).max(0) as usize
    }

    pub fn h(&self) -> usize {
        (self.y1 - self.y0).max(0) as usize
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Rule {
    NonZero,
    EvenOdd,
}

/// Straight lines: each contour's points. A contour is closed when filled;
/// `closed` says whether a stroke joins its ends.
#[derive(Default)]
pub struct Lines {
    pub pts: Vec<(f64, f64)>,
    /// (where the contour's points end, closed).
    pub ends: Vec<(usize, bool)>,
}

impl Lines {
    fn end(&mut self, start: &mut usize, closed: bool) -> Result<()> {
        if self.pts.len() > *start {
            self.ends.add((self.pts.len(), closed))?;
        }
        *start = self.pts.len();
        Ok(())
    }

    pub fn contours(&self) -> impl Iterator<Item = (&[(f64, f64)], bool)> {
        let mut start = 0;
        self.ends.iter().map(move |&(end, closed)| {
            let c = &self.pts[start..end];
            start = end;
            (c, closed)
        })
    }

    /// The box around the points: x0, y0, x1, y1.
    pub fn bounds(&self) -> [f64; 4] {
        let mut b = [f64::MAX, f64::MAX, f64::MIN, f64::MIN];
        for &(x, y) in &self.pts {
            b = [b[0].min(x), b[1].min(y), b[2].max(x), b[3].max(y)];
        }
        b
    }
}

fn near(v: f64) -> f64 {
    // Not `clamp`: NaN becomes 0.
    if v > FAR { FAR } else if v >= -FAR { v } else if v < -FAR { -FAR } else { 0.0 }
}

/// `path` through `m`, its curves cut into lines short enough to look round
/// at `scale` pixels to a unit of the result.
pub fn flatten(path: &Path, m: &Matrix, scale: f64, fuel: &Fuel) -> Result<Lines> {
    let mut out = Lines::default();
    let mut start = 0usize;
    let mut cur = (0.0, 0.0);
    let mut first = (0.0, 0.0);
    // After a close, drawing goes on from the contour's start.
    let mut fresh = true;
    fuel.burn(path.segs.len())?;
    let at = |x: f32, y: f32| {
        let p = m.apply(x as f64, y as f64);
        (near(p.0), near(p.1))
    };
    for s in &path.segs {
        match *s {
            Seg::Move(x, y) => {
                out.end(&mut start, false)?;
                cur = at(x, y);
                first = cur;
                out.pts.add(cur)?;
                fresh = false;
            }
            Seg::Line(x, y) => {
                if fresh {
                    out.pts.add(cur)?;
                    fresh = false;
                }
                cur = at(x, y);
                out.pts.add(cur)?;
            }
            Seg::Curve(ax, ay, bx, by, x, y) => {
                if fresh {
                    out.pts.add(cur)?;
                    fresh = false;
                }
                let (a, b, p) = (at(ax, ay), at(bx, by), at(x, y));
                // How far the curve bends from a line gives the pieces
                // needed to stay within a tenth of a pixel or so.
                let dev = |i: f64, j: f64, k: f64| (i - 2.0 * j + k).abs();
                let d = dev(cur.0, a.0, b.0).max(dev(a.0, b.0, p.0)) + dev(cur.1, a.1, b.1).max(dev(a.1, b.1, p.1));
                let n = math::sqrt(d * scale * 5.0).min(99.0) as i32 + 1;
                fuel.burn(n as usize)?;
                let step = 1.0 / n as f64;
                for i in 1..n {
                    let t = i as f64 * step;
                    let u = 1.0 - t;
                    let (c0, c1, c2, c3) = (u * u * u, 3.0 * u * u * t, 3.0 * u * t * t, t * t * t);
                    out.pts.add((c0 * cur.0 + c1 * a.0 + c2 * b.0 + c3 * p.0, c0 * cur.1 + c1 * a.1 + c2 * b.1 + c3 * p.1))?;
                }
                out.pts.add(p)?;
                cur = p;
            }
            Seg::Close => {
                out.end(&mut start, true)?;
                cur = first;
                fresh = true;
            }
        }
    }
    out.end(&mut start, false)?;
    Ok(out)
}

/// If `l` is one rectangle with upright sides: x0, y0, x1, y1.
pub fn as_rect(l: &Lines) -> Option<[f64; 4]> {
    if l.ends.len() != 1 {
        return None;
    }
    let mut p = &l.pts[..];
    if p.len() == 5 && p[0] == p[4] {
        p = &p[..4];
    }
    let &[a, b, c, d] = p else { return None };
    let same = |x: f64, y: f64| (x - y).abs() < 1.0e-3;
    let upright = same(a.0, b.0) && same(b.1, c.1) && same(c.0, d.0) && same(d.1, a.1);
    let level = same(a.1, b.1) && same(b.0, c.0) && same(c.1, d.1) && same(d.0, a.0);
    (upright || level).then(|| [a.0.min(c.0), a.1.min(c.1), a.0.max(c.0), a.1.max(c.1)])
}

// -----| filling |-----

/// A line that goes down: x in 1/65536 pixel, y in sample lines.
struct Edge {
    from: i32,
    to: i32,
    x: i64,
    dx: i64,
    up: bool,
}

/// Fill `lines`, within `clip`: `row(y, x, coverage)` for each row that has
/// any, left to right from `x`.
pub fn fill(lines: &Lines, rule: Rule, clip: &Box2, fuel: &Fuel, row: &mut dyn FnMut(i32, i32, &[u8]) -> Result<()>) -> Result<()> {
    if lines.pts.is_empty() || clip.is_empty() {
        return Ok(());
    }
    let b = lines.bounds();
    let area = Box2::around([b[0] - 0.01, b[1] - 0.01, b[2] + 0.01, b[3] + 0.01]).and(clip);
    if area.is_empty() {
        return Ok(());
    }
    fuel.burn(lines.pts.len() + 4)?;
    let n = if b[3] - b[1] <= 80.0 { 16 } else { 8 };
    let nf = n as f64;
    let (top, bottom) = (area.y0 * n, area.y1 * n);
    let mut edges: Vec<Edge> = Vec::new();
    for (c, _) in lines.contours() {
        let mut p = c[c.len() - 1];
        for &q in c {
            let (a, b, up) = if p.1 <= q.1 { (p, q, false) } else { (q, p, true) };
            p = q;
            // The sample lines are at (i + 1/2) / n.
            let from = math::to_i32(math::ceil(a.1 * nf - 0.5)).max(top);
            let to = math::to_i32(math::ceil(b.1 * nf - 0.5)).min(bottom);
            if from >= to {
                continue;
            }
            let slope = (b.0 - a.0) / (b.1 - a.1);
            let x = a.0 + ((from as f64 + 0.5) / nf - a.1) * slope;
            edges.add(Edge { from, to, x: (x * 65536.0) as i64, dx: (slope / nf * 65536.0) as i64, up })?;
        }
    }
    if edges.is_empty() {
        return Ok(());
    }
    edges.sort_unstable_by_key(|e| e.from);
    let w = area.w();
    // Where coverage changes, and how much; a running sum gives it.
    let mut acc: Vec<i32> = super::limits::filled(w + 2, 0)?;
    let mut cov: Vec<u8> = super::limits::filled(w, 0)?;
    let (lo, hi) = ((area.x0 as i64) << 8, (area.x1 as i64) << 8);
    let mut active: Vec<usize> = Vec::new();
    let mut next = 0;
    let mut y = edges[0].from / n;
    while y < area.y1 {
        if active.is_empty() {
            // On to the next edge.
            match edges.get(next) {
                Some(e) => y = y.max(e.from.div_euclid(n)),
                None => break,
            }
        }
        // The pixels touched.
        let (mut left, mut right) = (w, 0usize);
        for line in y * n..(y + 1) * n {
            while next < edges.len() && edges[next].from <= line {
                active.add(next)?;
                next += 1;
            }
            active.retain(|&i| edges[i].to > line);
            if active.is_empty() {
                continue;
            }
            fuel.burn(1 + active.len() / 4)?;
            // Nearly in order from the line before.
            for i in 1..active.len() {
                let mut j = i;
                while j > 0 && edges[active[j - 1]].x > edges[active[j]].x {
                    active.swap(j - 1, j);
                    j -= 1;
                }
                if i - j > 32 {
                    fuel.burn((i - j) / 16)?;
                }
            }
            let mut wind = 0i32;
            let mut from = 0i64;
            for &i in &active {
                let e = &mut edges[i];
                let x = (e.x >> 8).clamp(lo, hi) - lo;
                e.x = e.x.wrapping_add(e.dx);
                let was = if rule == Rule::NonZero { wind != 0 } else { wind & 1 != 0 };
                wind += if e.up { -1 } else { 1 };
                let is = if rule == Rule::NonZero { wind != 0 } else { wind & 1 != 0 };
                if !was && is {
                    from = x;
                } else if was && !is && x > from {
                    for (x, sign) in [(from, 1), (x, -1)] {
                        let (p, f) = ((x >> 8) as usize, (x & 255) as i32);
                        acc[p] += sign * (256 - f);
                        acc[p + 1] += sign * f;
                    }
                    left = left.min((from >> 8) as usize);
                    right = right.max(((x + 255) >> 8) as usize);
                }
            }
        }
        if left < right {
            let right = right.min(w);
            fuel.burn((right - left) / 16)?;
            let shift = if n == 16 { 12 } else { 11 };
            let mut sum = 0i32;
            for i in left..right {
                sum += acc[i];
                acc[i] = 0;
                cov[i] = ((sum.clamp(0, 1 << shift) * 255 + (1 << (shift - 1))) >> shift) as u8;
            }
            acc[right] = 0;
            acc[right + 1] = 0;
            row(y, area.x0 + left as i32, &cov[left..right])?;
        }
        y += 1;
    }
    Ok(())
}

// -----| strokes |-----

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Cap {
    Butt,
    Round,
    Square,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Join {
    Miter,
    Round,
    Bevel,
}

#[derive(Clone, Debug)]
pub struct Pen {
    pub width: f64,
    pub cap: Cap,
    pub join: Join,
    pub miter: f64,
    pub dash: Vec<f64>,
    pub phase: f64,
}

/// Lines thinner than this many pixels are drawn this wide, or fine rules
/// would fade away when zoomed out.
const THINNEST: f64 = 1.0;
/// Dashes to a stroke: more are drawn solid.
const MAX_DASHES: f64 = 50_000.0;

type P = (f64, f64);

/// Collects a stroke's pieces, each turned the same way round so that the
/// non-zero rule makes one shape of them.
struct Pieces<'a> {
    out: Lines,
    m: &'a Matrix,
    start: usize,
}

impl Pieces<'_> {
    fn piece(&mut self, pts: &[P]) -> Result<()> {
        let mut twice = 0.0;
        let from = self.out.pts.len();
        for &p in pts {
            let q = self.m.apply(p.0, p.1);
            self.out.pts.add((near(q.0), near(q.1)))?;
        }
        let q = &mut self.out.pts[from..];
        for i in 0..q.len() {
            let (a, b) = (q[i], q[(i + 1) % q.len()]);
            twice += a.0 * b.1 - b.0 * a.1;
        }
        if twice < 0.0 {
            q.reverse();
        }
        self.out.end(&mut self.start, true)
    }

    /// A round corner or cap: the fan from `a` to `b` around `c`, the
    /// shorter way (or, where they're opposite, the way `side` is).
    fn round(&mut self, c: P, a: P, b: P, r: f64, steps: f64, side: P) -> Result<()> {
        let from = math::atan2(a.1 - c.1, a.0 - c.0);
        let mut turn = math::atan2(b.1 - c.1, b.0 - c.0) - from;
        while turn > math::PI {
            turn -= 2.0 * math::PI;
        }
        while turn < -math::PI {
            turn += 2.0 * math::PI;
        }
        if turn.abs() > math::PI - 1.0e-6 {
            let (s, k) = math::sin_cos(from + turn / 2.0);
            if k * side.0 + s * side.1 < 0.0 {
                turn = -turn;
            }
        }
        let n = ((turn.abs() / (2.0 * math::PI) * steps) as usize + 1).min(64);
        let mut fan = [(0.0, 0.0); 67];
        fan[0] = c;
        fan[1] = a;
        for i in 1..n {
            let (s, k) = math::sin_cos(from + turn * i as f64 / n as f64);
            fan[1 + i] = (c.0 + r * k, c.1 + r * s);
        }
        fan[1 + n] = b;
        self.piece(&fan[..n + 2])
    }
}

/// The shape a pen drawn along `path` covers, in pixels, to be filled with
/// the non-zero rule. `m` takes the path's units to pixels.
pub fn stroke(path: &Path, pen: &Pen, m: &Matrix, fuel: &Fuel) -> Result<Lines> {
    let scale = math::sqrt(math::hypot(m.a, m.b) * math::hypot(m.c, m.d)).max(m.mean_scale());
    if !(scale > 0.0) || !scale.is_finite() {
        return Ok(Lines::default());
    }
    // In the path's units, so a matrix that squeezes one way squeezes the
    // pen too.
    let mut src = flatten(path, &Matrix::IDENTITY, scale, fuel)?;
    let mut width = pen.width.abs();
    if width * scale < THINNEST {
        width = THINNEST / scale;
    }
    let plain = m.b.abs() + m.c.abs() < 1.0e-9 * scale || m.a.abs() + m.d.abs() < 1.0e-9 * scale;
    if plain && pen.dash.is_empty() {
        width = snap(&mut src, width, m, scale);
    }
    if !pen.dash.is_empty() {
        src = dash(&src, pen, scale, fuel)?;
    }
    let r = width / 2.0;
    // Segments to a full circle.
    let steps = (math::sqrt(r * scale) * 10.0).clamp(8.0, 64.0);
    let mut out = Pieces { out: Lines::default(), m, start: 0 };
    for (c, closed) in src.contours() {
        fuel.burn(c.len() * 4)?;
        // Without points on top of each other.
        let mut pts: Vec<P> = Vec::new();
        for &p in c {
            if pts.last().is_none_or(|&q: &P| (p.0 - q.0).abs() + (p.1 - q.1).abs() > 1.0e-6 / scale) {
                pts.add(p)?;
            }
        }
        if closed && pts.len() > 1 && pts[0] == pts[pts.len() - 1] {
            pts.pop();
        }
        if pts.len() == 1 {
            // A dot: round caps draw a disc, square ones a square.
            let (x, y) = pts[0];
            match pen.cap {
                Cap::Round => {
                    out.round((x, y), (x + r, y), (x - r, y), r, steps, (0.0, 1.0))?;
                    out.round((x, y), (x + r, y), (x - r, y), r, steps, (0.0, -1.0))?;
                }
                Cap::Square => out.piece(&[(x - r, y - r), (x + r, y - r), (x + r, y + r), (x - r, y + r)])?,
                Cap::Butt => {}
            }
            continue;
        }
        let n = pts.len();
        let segs = if closed { n } else { n - 1 };
        // The unit direction of each segment.
        let dir = |i: usize| -> P {
            let (a, b) = (pts[i % n], pts[(i + 1) % n]);
            let l = math::hypot(b.0 - a.0, b.1 - a.1);
            if l > 0.0 { ((b.0 - a.0) / l, (b.1 - a.1) / l) } else { (1.0, 0.0) }
        };
        let mut d = dir(0);
        for i in 0..segs {
            let (mut a, mut b) = (pts[i], pts[(i + 1) % n]);
            let (nx, ny) = (-d.1 * r, d.0 * r);
            if !closed {
                if i == 0 {
                    match pen.cap {
                        Cap::Square => a = (a.0 - d.0 * r, a.1 - d.1 * r),
                        Cap::Round => out.round(a, (a.0 + nx, a.1 + ny), (a.0 - nx, a.1 - ny), r, steps, (-d.0, -d.1))?,
                        Cap::Butt => {}
                    }
                }
                if i == segs - 1 {
                    match pen.cap {
                        Cap::Square => b = (b.0 + d.0 * r, b.1 + d.1 * r),
                        Cap::Round => out.round(b, (b.0 + nx, b.1 + ny), (b.0 - nx, b.1 - ny), r, steps, d)?,
                        Cap::Butt => {}
                    }
                }
            }
            out.piece(&[(a.0 + nx, a.1 + ny), (b.0 + nx, b.1 + ny), (b.0 - nx, b.1 - ny), (a.0 - nx, a.1 - ny)])?;
            if i + 1 < segs || closed {
                let e = dir(i + 1);
                let turn = d.0 * e.1 - d.1 * e.0;
                let along = d.0 * e.0 + d.1 * e.1;
                // The outside of the corner is where a gap would be.
                if turn.abs() > 1.0e-4 || along < 0.0 {
                    let s = if turn > 0.0 { -1.0 } else { 1.0 };
                    let c = pts[(i + 1) % n];
                    let p = (c.0 - d.1 * r * s, c.1 + d.0 * r * s);
                    let q = (c.0 - e.1 * r * s, c.1 + e.0 * r * s);
                    match pen.join {
                        Join::Round => out.round(c, p, q, r, steps, d)?,
                        Join::Miter if (1.0 + along) * pen.miter * pen.miter >= 2.0 && along > -0.9999 => {
                            // Where the two outer edges meet.
                            let k = r * s / (1.0 + along);
                            let tip = (c.0 - (d.1 + e.1) * k, c.1 + (d.0 + e.0) * k);
                            out.piece(&[c, p, tip, q])?;
                        }
                        _ => out.piece(&[c, p, q])?,
                    }
                }
                d = e;
            }
        }
    }
    Ok(out.out)
}

/// Thin level and upright lines are moved onto whole pixels, as PDF's
/// stroke adjustment has it: a table's rules all come out as sharp and as
/// thick as each other. Returns the pen's width.
fn snap(src: &mut Lines, width: f64, m: &Matrix, scale: f64) -> f64 {
    let px = width * scale;
    // Only shapes made of such lines; both ways scaled alike.
    let even = (math::hypot(m.a, m.b) - math::hypot(m.c, m.d)).abs() < 0.01 * scale;
    if px > 4.0 || !even || src.pts.len() > 1000 {
        return width;
    }
    for (c, closed) in src.contours() {
        let level = |a: &P, b: &P| (a.0 - b.0).abs() < 1.0e-4 || (a.1 - b.1).abs() < 1.0e-4;
        if !c.windows(2).all(|w| level(&w[0], &w[1])) || (closed && !level(&c[0], &c[c.len() - 1])) {
            return width;
        }
    }
    let Some(back) = m.invert() else { return width };
    let whole = math::round(px).max(1.0);
    let odd = whole as i64 % 2 == 1;
    let fit = |v: f64| if odd { math::floor(v) + 0.5 } else { math::round(v) };
    // Across a line, its middle goes to the pixels; its ends stay where
    // they are, except at corners, which move with both their lines.
    let mut start = 0;
    for &(end, closed) in &src.ends {
        let c = &mut src.pts[start..end];
        start = end;
        let n = c.len();
        let old: Vec<P> = c.iter().map(|p| m.apply(p.0, p.1)).collect();
        for i in 0..n {
            let mut p = old[i];
            let mut across = |q: P| {
                if (q.0 - old[i].0).abs() < 1.0e-3 {
                    p.0 = fit(old[i].0);
                }
                if (q.1 - old[i].1).abs() < 1.0e-3 {
                    p.1 = fit(old[i].1);
                }
            };
            if n > 1 {
                if i > 0 || closed {
                    across(old[(i + n - 1) % n]);
                }
                if i + 1 < n || closed {
                    across(old[(i + 1) % n]);
                }
            }
            c[i] = back.apply(p.0, p.1);
        }
    }
    whole / scale
}

/// `src` cut into dashes.
fn dash(src: &Lines, pen: &Pen, scale: f64, fuel: &Fuel) -> Result<Lines> {
    let total: f64 = pen.dash.iter().sum();
    let mut out = Lines::default();
    let mut start = 0;
    let length: f64 = src
        .contours()
        .map(|(c, closed)| {
            let l: f64 = c.windows(2).map(|w| math::hypot(w[1].0 - w[0].0, w[1].1 - w[0].1)).sum();
            if closed { l + math::hypot(c[0].0 - c[c.len() - 1].0, c[0].1 - c[c.len() - 1].1) } else { l }
        })
        .sum();
    let solid = !(total * scale > 0.05) || !(length / total * pen.dash.len() as f64 <= MAX_DASHES);
    for (c, closed) in src.contours() {
        if solid {
            out.pts.add_all(c)?;
            out.end(&mut start, closed)?;
            continue;
        }
        // Where in the pattern it starts.
        let mut k = 0;
        let mut left = pen.phase - math::floor(pen.phase / (2.0 * total)) * 2.0 * total;
        // (A dash of no length at the very start is still a dot.)
        while left >= pen.dash[k % pen.dash.len()] && left > 0.0 && k < 4 * pen.dash.len() {
            left -= pen.dash[k % pen.dash.len()];
            k += 1;
        }
        let mut rest = pen.dash[k % pen.dash.len()] - left;
        let mut on = k % 2 == 0;
        let n = c.len();
        if on {
            out.pts.add(c[0])?;
        }
        for i in 0..if closed { n } else { n - 1 } {
            let (a, b) = (c[i], c[(i + 1) % n]);
            let l = math::hypot(b.0 - a.0, b.1 - a.1);
            let mut at = 0.0;
            while l - at > rest {
                fuel.burn(2)?;
                at += rest;
                let t = at / l;
                let p = (a.0 + (b.0 - a.0) * t, a.1 + (b.1 - a.1) * t);
                out.pts.add(p)?;
                if on {
                    out.end(&mut start, false)?;
                }
                on = !on;
                k += 1;
                rest = pen.dash[k % pen.dash.len()];
            }
            rest -= l - at;
            if on {
                out.pts.add(b)?;
            }
        }
        if on {
            out.end(&mut start, false)?;
        } else {
            out.pts.truncate(start);
        }
    }
    Ok(out)
}
