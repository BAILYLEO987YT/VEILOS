//! The shader engine's rasterizer (WIN32_DESIGN.md G6): primitives already
//! in window space, cut into bands of rows that the pool's threads draw,
//! each band in primitive order. Covered pixels are gathered into groups of
//! four 2x2 quads, run through the fragment shader together, then tested,
//! blended and written, to any number of colour buffers of any format, with
//! one or four samples a pixel.
//!
//! Window coordinates here have y upwards, as GL's; a surface's row step
//! says which way its memory goes. Positions are in 1/256 pixel.

use alloc::vec;
use alloc::vec::Vec;
use core::cell::UnsafeCell;
use core::sync::atomic::{AtomicU64, Ordering};

use crate::fmt::{self, Base, Fmt, K};
use crate::glsl::ast::Interp;
use crate::glsl::ir::{Lane, W, ZERO};
use crate::glsl::link::Unit;
use crate::glsl::simd::{self, sp, F};
use crate::glsl::vm;
use crate::pool;
use crate::sample::Units;
use core::arch::x86_64::*;

pub const SUB: i32 = 256;
/// Rows a band has.
const BAND: i32 = 32;
/// The four samples' places in a pixel, in 1/256 (as Direct3D's and other
/// implementations' standard pattern).
pub const SAMPLE_POS: [[i32; 2]; 4] = [[96, 32], [224, 96], [32, 160], [160, 224]];

#[derive(Clone, Copy)]
pub struct Surf {
    /// The first (bottom) row's first pixel; bytes from a row to the one
    /// above, and to the next layer.
    pub p: *mut u8,
    pub row: isize,
    pub layer: isize,
    pub layers: u32,
    pub f: Fmt,
    pub base: Base,
    pub w: i32,
    pub h: i32,
    pub samples: i32,
    /// Encode to sRGB when writing (and decode when blending).
    pub srgb: bool,
    /// A cube's faces as the layers.
    pub cube: Option<[*mut u8; 6]>,
}

unsafe impl Send for Surf {}
unsafe impl Sync for Surf {}

impl Surf {
    #[inline(always)]
    pub fn at(&self, x: i32, y: i32, layer: u32, s: i32) -> *mut u8 {
        let (p, layer) = match &self.cube {
            Some(f) => (f[(layer as usize).min(5)], 0),
            None => (self.p, layer),
        };
        unsafe { p.offset(y as isize * self.row + layer as isize * self.layer + ((x * self.samples + s) as usize * self.f.size()) as isize) }
    }
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Blend {
    pub on: bool,
    /// Colour and alpha.
    pub eq: [u32; 2],
    pub src: [u32; 2],
    pub dst: [u32; 2],
}

#[derive(Clone, Copy, Debug)]
pub struct Sten {
    pub func: u32,
    pub r: u32,
    pub mask: u32,
    pub write: u32,
    /// Stencil fail, depth fail, pass.
    pub ops: [u32; 3],
}

/// A shader output for draw buffer `rt`.
#[derive(Clone, Copy, Debug)]
pub struct Out {
    pub rt: usize,
    pub index: u32,
    pub reg: u16,
    pub n: u8,
}

/// Where a fragment shader input comes from.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Src {
    Vertex,
    /// The place in the point: s, t (and for a replaced texture
    /// coordinate's r and q, 0 and 1).
    Point(u8),
}

#[derive(Clone, Copy, Debug)]
pub struct Vary {
    pub to: u16,
    pub interp: Interp,
    pub centroid: bool,
    pub src: Src,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind {
    Tri, Line, Point,
}

#[derive(Clone, Copy)]
pub struct Prim {
    pub kind: Kind,
    pub front: bool,
    pub layer: u32,
    pub id: u32,
    /// The point planes count from, in pixels.
    pub x0: f32,
    pub y0: f32,
    /// Pixels it can touch: x0, y0, x1, y1 (ends out).
    pub bx: [i32; 4],
    /// Triangles: a x + b y + c >= 0 inside, in 1/256 pixel. Lines: the
    /// ends, where the stipple pattern is at the first, the width in
    /// pixels, half of it in 1/256. Points: the square's sides.
    pub e: [[i64; 3]; 3],
    pub z: [f64; 3],
    pub w: [f32; 3],
    /// 1/w is the same all over.
    pub flat_w: bool,
    /// First of its planes.
    pub planes: u32,
}

pub struct Raster<'a> {
    pub fs: Option<&'a Unit>,
    pub ubo: Vec<(usize, usize)>,
    pub units: Units<'a>,
    pub splat: Vec<(u16, u32)>,
    pub vary: Vec<Vary>,
    pub frag_coord: Option<u16>,
    pub front_facing: Option<u16>,
    pub prim_id: Option<u16>,
    pub depth_out: Option<u16>,
    pub outs: Vec<Out>,
    pub color: [Option<Surf>; 8],
    pub depth: Option<Surf>,
    pub stencil: Option<Surf>,
    pub samples: i32,
    /// x0, y0, x1, y1.
    pub clip: [i32; 4],
    pub height: i32,
    pub blend: [Blend; 8],
    pub blend_color: [f32; 4],
    pub mask: [u8; 8],
    pub logic: Option<u32>,
    pub depth_func: u32,
    pub depth_write: bool,
    pub sten: Option<[Sten; 2]>,
    pub alpha: Option<(u32, f32)>,
    pub a2c: bool,
    pub a2one: bool,
    pub coverage: Option<(f32, bool)>,
    pub sample_mask: u8,
    pub stipple: Option<[u32; 32]>,
    /// The line stipple: its pattern and factor.
    pub dash: Option<(u32, i64)>,
    /// Points, lines, triangles are antialiased (GL_*_SMOOTH): the part of
    /// a pixel they cover scales its alpha.
    pub smooth: [bool; 3],
    pub upper_left: bool,
    pub pixel_center: bool,
    /// Multisampling is on (GL_MULTISAMPLE) in a multisampled target.
    pub ms: bool,
    /// Depth and stencil can be tested before the shader runs.
    pub early: bool,
    pub count: Option<&'a AtomicU64>,
}

unsafe impl Sync for Raster<'_> {}

/// Whether `r func v` holds.
#[inline(always)]
pub fn holds<T: PartialOrd>(func: u32, r: T, v: T) -> bool {
    match func {
        0x200 => false,
        0x201 => r < v,
        0x202 => r == v,
        0x203 => r <= v,
        0x204 => r > v,
        0x205 => r != v,
        0x206 => r >= v,
        _ => true,
    }
}

fn sten_op(op: u32, v: u8, r: u32) -> u8 {
    match op {
        0 => 0,
        0x1E01 => r as u8,
        0x1E02 => v.saturating_add(1),
        0x1E03 => v.saturating_sub(1),
        0x150A => !v,
        0x8507 => v.wrapping_add(1),
        0x8508 => v.wrapping_sub(1),
        _ => v,
    }
}

#[derive(Clone, Copy, Default)]
struct Quad {
    x: i32,
    y: i32,
    prim: u32,
    /// Covered samples of its four pixels.
    cov: [u8; 4],
    /// The part covered, of 64, when antialiasing.
    part: [u8; 4],
}

struct Slots(Vec<UnsafeCell<Vec<Lane>>>);
unsafe impl Sync for Slots {}

struct Band<'a, 'b> {
    s: &'a Raster<'b>,
    prims: &'a [Prim],
    planes: &'a [[f32; 3]],
    regs: &'a mut Vec<Lane>,
    q: [Quad; 4],
    n: usize,
    count: u64,
    /// `Quad::part` of the next one added.
    part: [u8; 4],
    /// Fragments of overlapping primitives can't share a group: something
    /// reads what an earlier one wrote.
    ordered: bool,
}

/// Draw `prims` (their planes in `planes`, `vary.len()` each).
pub fn draw(s: &Raster, prims: &[Prim], planes: &[[f32; 3]]) {
    let (y0, y1) = (s.clip[1].max(0), s.clip[3]);
    if prims.is_empty() || y0 >= y1 || s.clip[0] >= s.clip[2] {
        return;
    }
    let first = y0 / BAND;
    let n = ((y1 - 1) / BAND - first + 1) as usize;
    let mut bins: Vec<Vec<u32>> = vec![Vec::new(); n];
    let mut area = 0i64;
    for (i, p) in prims.iter().enumerate() {
        let (a, b) = (p.bx[1].max(y0), p.bx[3].min(y1));
        if a >= b || p.bx[0].max(s.clip[0]) >= p.bx[2].min(s.clip[2]) {
            continue;
        }
        area += (b - a) as i64 * (p.bx[2].min(s.clip[2]) - p.bx[0].max(s.clip[0])) as i64;
        for k in a / BAND..=(b - 1) / BAND {
            bins[(k - first) as usize].push(i as u32);
        }
    }
    let slots = Slots((0..pool::MAX).map(|_| UnsafeCell::new(Vec::new())).collect());
    let live: Vec<usize> = (0..n).filter(|&i| !bins[i].is_empty()).collect();
    let slots = &slots;
    let bins = &bins;
    let f = |t: usize, w: usize| {
        let b = live[t];
        let regs = unsafe { &mut *slots.0[w].get() };
        if regs.is_empty() {
            regs.resize(s.fs.map_or(0, |f| f.code.nregs) + 1, ZERO);
            for &(r, v) in &s.splat {
                regs[r as usize] = Lane([v; W]);
            }
        }
        let reads_dst = s.blend.iter().zip(&s.color).any(|(b, c)| b.on && c.is_some()) || s.logic.is_some();
        let mut band = Band { s, prims, planes, regs, q: [Quad::default(); 4], n: 0, count: 0, part: [64; 4], ordered: !s.early || reads_dst };
        let y = (first + b as i32) * BAND;
        band.run(&bins[b], y.max(y0), (y + BAND).min(y1));
    };
    // Waking threads costs more than a small draw.
    if area < 2048 {
        (0..live.len()).for_each(|t| f(t, 0));
    } else {
        pool::run(live.len(), &f);
    }
}

impl Band<'_, '_> {
    fn run(&mut self, list: &[u32], y0: i32, y1: i32) {
        for &i in list {
            let p = &self.prims[i as usize];
            let c = [p.bx[0].max(self.s.clip[0]), p.bx[1].max(y0), p.bx[2].min(self.s.clip[2]), p.bx[3].min(y1)];
            if c[0] >= c[2] || c[1] >= c[3] {
                continue;
            }
            match p.kind {
                Kind::Tri if self.s.smooth[2] => self.soft_tri(i, p, c),
                Kind::Line if self.s.smooth[1] || self.s.ms => self.wide_line(i, p, c),
                Kind::Point if self.s.smooth[0] => self.disc(i, p, c),
                Kind::Tri => self.tri(i, p, c),
                Kind::Line => self.line(i, p, c),
                Kind::Point => self.point(i, p, c),
            }
        }
        self.flush();
        if let Some(c) = self.s.count {
            c.fetch_add(self.count, Ordering::Relaxed);
        }
    }

    fn tri(&mut self, i: u32, p: &Prim, c: [i32; 4]) {
        let ns = if self.s.ms { 4 } else { 1 };
        let full = if self.s.ms { 15u8 } else { (1u32 << self.s.samples.max(1)) as u8 - 1 };
        // 8x8 blocks.
        let mut by = c[1] & !7;
        while by < c[3] {
            let mut bx = c[0] & !7;
            // The part of the row of blocks the edges can be inside in.
            while bx < c[2] {
                // Each edge at the block's first pixel's corner, and its
                // furthest in and out over the block.
                let (sx, sy) = (bx as i64 * 256, by as i64 * 256);
                let mut inside = true;
                let mut out = false;
                let mut at = [0i64; 3];
                for (k, e) in p.e.iter().enumerate() {
                    let v = e[0] * sx + e[1] * sy + e[2];
                    at[k] = v;
                    // Sample positions lie in 0 ..= 2047 + 1 of it.
                    let hi = v + e[0].max(0) * 2048 + e[1].max(0) * 2048;
                    let lo = v + e[0].min(0) * 2048 + e[1].min(0) * 2048;
                    out |= hi < 0;
                    inside &= lo >= 0;
                }
                if !out {
                    let whole = bx >= c[0] && by >= c[1] && bx + 8 <= c[2] && by + 8 <= c[3];
                    if inside && whole {
                        for qy in 0..4 {
                            for qx in 0..4 {
                                self.add(i, bx + qx * 2, by + qy * 2, [full; 4]);
                            }
                        }
                    } else {
                        let mut m = [0u64; 4];
                        if inside {
                            m = [!0; 4];
                        } else {
                            for (s, m) in m.iter_mut().enumerate().take(ns) {
                                let pos = if ns == 1 { [128, 128] } else { SAMPLE_POS[s] };
                                let mut acc = !0u64;
                                for (k, e) in p.e.iter().enumerate() {
                                    let mut row = at[k] + e[0] * pos[0] as i64 + e[1] * pos[1] as i64;
                                    let (dx, dy) = (e[0] * 256, e[1] * 256);
                                    let mut bits = 0u64;
                                    for y in 0..8 {
                                        let mut v = row;
                                        for x in 0..8 {
                                            bits |= ((v >= 0) as u64) << (y * 8 + x);
                                            v += dx;
                                        }
                                        row += dy;
                                    }
                                    acc &= bits;
                                }
                                *m = acc;
                            }
                        }
                        if !whole {
                            let mut keep = 0u64;
                            for y in 0..8 {
                                for x in 0..8 {
                                    let (px, py) = (bx + x, by + y);
                                    keep |= ((px >= c[0] && px < c[2] && py >= c[1] && py < c[3]) as u64) << (y * 8 + x);
                                }
                            }
                            m.iter_mut().for_each(|m| *m &= keep);
                        }
                        let any = m[..ns].iter().fold(0, |a, b| a | b);
                        for qy in 0..4 {
                            for qx in 0..4 {
                                let sh = qy * 16 + qx * 2;
                                if any >> sh & 0x303 == 0 {
                                    continue;
                                }
                                let mut cov = [0u8; 4];
                                for (l, o) in cov.iter_mut().enumerate() {
                                    let b = sh + (l & 1) + (l >> 1) * 8;
                                    if ns == 1 {
                                        *o = if m[0] >> b & 1 != 0 { full } else { 0 };
                                    } else {
                                        for (s, m) in m.iter().enumerate() {
                                            *o |= ((m >> b & 1) as u8) << s;
                                        }
                                    }
                                }
                                self.add(i, bx + qx as i32 * 2, by + qy as i32 * 2, cov);
                            }
                        }
                    }
                }
                bx += 8;
            }
            by += 8;
        }
    }

    /// Whether the line stipple has a pixel `at` along a line.
    #[inline(always)]
    fn dashed(&self, at: i64) -> bool {
        self.s.dash.is_none_or(|(bits, factor)| bits >> (at / factor % 16) & 1 != 0)
    }

    /// Add the four pixels at x, y of a shape given by the points (1/256
    /// pixel) in it: each multisample, or for antialiasing 8 by 8 in each
    /// pixel.
    #[inline(always)]
    fn shape(&mut self, i: u32, x: i32, y: i32, c: [i32; 4], hit: &impl Fn(i64, i64) -> bool) {
        let full = (1u32 << self.s.samples.max(1)) as u8 - 1;
        let mut cov = [0u8; 4];
        let mut part = [64u8; 4];
        for l in 0..4 {
            let (px, py) = (x + (l & 1), y + (l >> 1));
            if px < c[0] || px >= c[2] || py < c[1] || py >= c[3] {
                continue;
            }
            let (sx, sy) = (px as i64 * 256, py as i64 * 256);
            let l = l as usize;
            if self.s.ms {
                for (k, o) in SAMPLE_POS.iter().enumerate() {
                    cov[l] |= (hit(sx + o[0] as i64, sy + o[1] as i64) as u8) << k;
                }
            } else {
                let n = (0..64).filter(|k| hit(sx + 16 + (k & 7) * 32, sy + 16 + (k >> 3) * 32)).count();
                if n > 0 {
                    (cov[l], part[l]) = (full, n as u8);
                }
            }
        }
        if cov != [0; 4] {
            self.part = part;
            self.add(i, x, y, cov);
            self.part = [64; 4];
        }
    }

    /// An antialiased or multisampled line: a rectangle.
    fn wide_line(&mut self, i: u32, p: &Prim, c: [i32; 4]) {
        let [x0, y0, phase] = p.e[0];
        let [x1, y1, _] = p.e[1];
        let half = p.e[2][1];
        let (dx, dy) = (x1 - x0, y1 - y0);
        let len2 = dx * dx + dy * dy;
        let len = crate::sqrt(len2 as f64);
        let reach = (half as f64 * len) as i64;
        let steep = dy.abs() > dx.abs();
        let s = self.s;
        let hit = |x: i64, y: i64| {
            let (x, y) = (x - x0, y - y0);
            let along = x * dx + y * dy;
            along >= 0 && along < len2 && (x * dy - y * dx).abs() <= reach && s.dash.is_none_or(|(bits, factor)| {
                // Where this is along the line, on its longer axis.
                let t = along as f64 / len2 as f64 * if steep { dy } else { dx }.abs() as f64 / 256.0;
                bits >> ((phase + t as i64) / factor % 16) & 1 != 0
            })
        };
        let mut y = c[1] & !1;
        while y < c[3] {
            // The part of these two rows near enough to the line.
            let (mut from, mut to) = (c[0], c[2]);
            if dy != 0 {
                let far = (half as f64 + 1.0) * len;
                let (mut a, mut b) = (f64::MAX, f64::MIN);
                for py in [y, y + 2] {
                    for r in [-far, far] {
                        let x = x0 as f64 + ((py as i64 * 256 - y0) as f64 * dx as f64 + r) / dy as f64;
                        (a, b) = (a.min(x), b.max(x));
                    }
                }
                from = from.max((a / 256.0).max(-1e6) as i32 - 1);
                to = to.min((b / 256.0).min(1e6) as i32 + 2);
            }
            let mut x = from & !1;
            while x < to {
                self.shape(i, x, y, c, &hit);
                x += 2;
            }
            y += 2;
        }
    }

    /// An antialiased point.
    fn disc(&mut self, i: u32, p: &Prim, c: [i32; 4]) {
        // (Twice the middle, and twice the radius.)
        let (mx, my, d) = (p.e[0][0] + p.e[1][0], p.e[0][1] + p.e[1][1], p.e[1][0] - p.e[0][0]);
        for y in ((c[1] & !1)..c[3]).step_by(2) {
            for x in ((c[0] & !1)..c[2]).step_by(2) {
                self.shape(i, x, y, c, &|x, y| (2 * x - mx).pow(2) + (2 * y - my).pow(2) <= d * d);
            }
        }
    }

    /// An antialiased triangle.
    fn soft_tri(&mut self, i: u32, p: &Prim, c: [i32; 4]) {
        let e = &p.e;
        let full = (1u32 << self.s.samples.max(1)) as u8 - 1;
        for y in ((c[1] & !1)..c[3]).step_by(2) {
            for x in ((c[0] & !1)..c[2]).step_by(2) {
                let (mut inside, mut out) = (x >= c[0] && x + 2 <= c[2] && y >= c[1] && y + 2 <= c[3], false);
                for e in e {
                    let v = e[0] * x as i64 * 256 + e[1] * y as i64 * 256 + e[2];
                    inside &= v + (e[0].min(0) + e[1].min(0)) * 512 >= 0;
                    out |= v + (e[0].max(0) + e[1].max(0)) * 512 < 0;
                }
                if inside {
                    self.add(i, x, y, [full; 4]);
                } else if !out {
                    self.shape(i, x, y, c, &|x, y| e.iter().all(|e| e[0] * x + e[1] * y + e[2] >= 0));
                }
            }
        }
    }

    /// GL's lines: a pixel for each step along the longer axis whose
    /// diamond the line leaves, widened across.
    fn line(&mut self, i: u32, p: &Prim, c: [i32; 4]) {
        let full = (1u32 << self.s.samples.max(1)) as u8 - 1;
        let [x0, y0, _] = p.e[0];
        let [x1, y1, _] = p.e[1];
        let width = p.e[2][0].max(1) as i32;
        let (dx, dy) = (x1 - x0, y1 - y0);
        let steep = dy.abs() > dx.abs();
        // (a: along, b: across.)
        let (a0, b0, a1, b1) = if steep { (y0, x0, y1, x1) } else { (x0, y0, x1, y1) };
        let (da, db) = (a1 - a0, b1 - b0);
        if da == 0 {
            return;
        }
        let half = 128i64;
        // Whether point (a, b) is inside the diamond of the pixel `at`.
        let inside = |a: i64, b: i64, pa: i64, pb: i64| (a - pa * 256 - half).abs() + (b - pb * 256 - half).abs() < half;
        let across = |pa: i64| -> i64 {
            // The line's middle at the pixel's centre, rounded down.
            let num = b0 * da + (pa * 256 + half - a0) * db;
            // (Euclid's division rounds down only by a positive number.)
            if da < 0 { (-num).div_euclid(-da * 256) } else { num.div_euclid(da * 256) }
        };
        let (mut first, mut last) = (a0.div_euclid(256), a1.div_euclid(256));
        let phase = p.e[0][2];
        let fwd = da > 0;
        // The start's pixel if the line leaves its diamond: it starts
        // inside, or before its centre. The end's not if it ends inside.
        let started = inside(a0, b0, first, across(first)) || if fwd { a0 <= first * 256 + half } else { a0 >= first * 256 + half };
        if !started {
            first += if fwd { 1 } else { -1 };
        }
        let ended = !inside(a1, b1, last, across(last)) && if fwd { a1 > last * 256 + half } else { a1 < last * 256 + half };
        if !ended {
            last -= if fwd { 1 } else { -1 };
        }
        if if fwd { first > last } else { first < last } {
            return;
        }
        let (lo, hi) = (first.min(last), first.max(last));
        let (ca, cb) = if steep { ([c[1], c[3]], [c[0], c[2]]) } else { ([c[0], c[2]], [c[1], c[3]]) };
        let mut pa = lo.max(ca[0] as i64) & !1;
        let mut list: Vec<(i32, i32, [u8; 4])> = Vec::new();
        while pa <= hi && pa < ca[1] as i64 {
            list.clear();
            for k in 0..2 {
                let a = pa + k;
                if a < lo || a > hi || a < ca[0] as i64 || a >= ca[1] as i64 || !self.dashed(phase + (a - first).abs()) {
                    continue;
                }
                let mid = across(a) as i32;
                let from = mid - (width - 1) / 2;
                for b in from.max(cb[0])..(from + width).min(cb[1]) {
                    let (x, y) = if steep { (b, a as i32) } else { (a as i32, b) };
                    let key = (x & !1, y & !1);
                    let l = ((x & 1) + (y & 1) * 2) as usize;
                    match list.iter_mut().find(|q| (q.0, q.1) == key) {
                        Some(q) => q.2[l] = full,
                        None => {
                            let mut m = [0; 4];
                            m[l] = full;
                            list.push((key.0, key.1, m));
                        }
                    }
                }
            }
            for &(x, y, m) in &list {
                self.add(i, x, y, m);
            }
            pa += 2;
        }
    }

    fn point(&mut self, i: u32, p: &Prim, c: [i32; 4]) {
        let ns = if self.s.ms { 4 } else { 1 };
        let full = (1u32 << self.s.samples.max(1)) as u8 - 1;
        let [x0, y0, _] = p.e[0];
        let [x1, y1, _] = p.e[1];
        let mut y = c[1] & !1;
        while y < c[3] {
            let mut x = c[0] & !1;
            while x < c[2] {
                let mut cov = [0u8; 4];
                for (l, o) in cov.iter_mut().enumerate() {
                    let (px, py) = (x + (l & 1) as i32, y + (l >> 1) as i32);
                    if px < c[0] || px >= c[2] || py < c[1] || py >= c[3] {
                        continue;
                    }
                    for s in 0..ns {
                        let pos = if ns == 1 { [128, 128] } else { SAMPLE_POS[s] };
                        let (sx, sy) = ((px * 256 + pos[0]) as i64, (py * 256 + pos[1]) as i64);
                        if sx >= x0 && sx < x1 && sy >= y0 && sy < y1 {
                            *o |= if ns == 1 { full } else { 1 << s };
                        }
                    }
                }
                self.add(i, x, y, cov);
                x += 2;
            }
            y += 2;
        }
    }

    /// Depth and stencil tests for one pixel's samples, writing them;
    /// what's left of `cov`.
    #[inline(always)]
    fn test(&mut self, p: &Prim, x: i32, y: i32, cov: u8, z: &dyn Fn(i32) -> f64) -> u8 {
        let s = self.s;
        let mut left = 0;
        for k in 0..s.samples.max(1) {
            if cov >> k & 1 == 0 {
                continue;
            }
            let mut sp = core::ptr::null_mut();
            let mut st = None;
            if let (Some(t), Some(b)) = (&s.sten, &s.stencil) {
                let t = &t[!p.front as usize];
                sp = b.at(x, y, p.layer, k);
                let v = unsafe { *sp };
                st = Some((t, v));
                if !holds(t.func, t.r & t.mask, v as u32 & t.mask) {
                    let n = sten_op(t.ops[0], v, t.r);
                    unsafe { *sp = v & !(t.write as u8) | n & t.write as u8 };
                    continue;
                }
            }
            let mut pass = true;
            if let Some(d) = &s.depth {
                let q = d.at(x, y, p.layer, k) as *mut u32;
                let zv = z(k);
                unsafe {
                    if d.f.k == K::D32f {
                        let v = if zv > 0.0 { zv.min(1.0) as f32 } else { 0.0 };
                        pass = holds(s.depth_func, v, f32::from_bits(*q));
                        if pass && s.depth_write {
                            *q = v.to_bits();
                        }
                    } else {
                        let v = (if zv > 0.0 { zv.min(1.0) } else { 0.0 } * 16777215.0 + 0.5) as u32;
                        pass = holds(s.depth_func, v, *q);
                        if pass && s.depth_write {
                            *q = v;
                        }
                    }
                }
            }
            if let Some((t, v)) = st {
                let n = sten_op(t.ops[if pass { 2 } else { 1 }], v, t.r);
                unsafe { *sp = v & !(t.write as u8) | n & t.write as u8 };
            }
            if pass {
                left |= 1 << k;
            }
        }
        left
    }

    #[inline(always)]
    fn depth_at(p: &Prim, x: i32, y: i32, ms: bool, k: i32) -> f64 {
        let o = if ms { SAMPLE_POS[k as usize & 3] } else { [128, 128] };
        let dx = x as f64 + o[0] as f64 / 256.0 - p.x0 as f64;
        let dy = y as f64 + o[1] as f64 / 256.0 - p.y0 as f64;
        p.z[2] + p.z[0] * dx + p.z[1] * dy
    }

    fn add(&mut self, prim: u32, x: i32, y: i32, mut cov: [u8; 4]) {
        let s = self.s;
        if let Some(st) = &s.stipple {
            if self.prims[prim as usize].kind == Kind::Tri {
                for (l, c) in cov.iter_mut().enumerate() {
                    let (px, py) = (x + (l & 1) as i32, y + (l >> 1) as i32);
                    if st[(py & 31) as usize] >> (31 - (px & 31)) & 1 == 0 {
                        *c = 0;
                    }
                }
            }
        }
        if s.early {
            let p = &self.prims[prim as usize];
            if s.depth.is_some() || s.sten.is_some() {
                for l in 0..4 {
                    if cov[l] != 0 {
                        let (px, py) = (x + (l & 1) as i32, y + (l >> 1) as i32);
                        cov[l] = self.test(p, px, py, cov[l], &|k| Self::depth_at(p, px, py, s.ms, k));
                    }
                }
            }
            if self.s.count.is_some() {
                self.count += cov.iter().map(|c| c.count_ones() as u64).sum::<u64>();
            }
        }
        if cov == [0; 4] {
            return;
        }
        if s.fs.is_none() && s.early {
            return;
        }
        if self.ordered && self.q[..self.n].iter().any(|q| q.x == x && q.y == y) {
            self.flush();
        }
        self.q[self.n] = Quad { x, y, prim, cov, part: self.part };
        self.n += 1;
        if self.n == 4 {
            self.flush();
        }
    }

    /// Shade and write the waiting quads.
    fn flush(&mut self) {
        let n = core::mem::take(&mut self.n);
        if n == 0 {
            return;
        }
        let s = self.s;
        let active = ((1u64 << (n * 4)) - 1) as u32;
        let mut cov = [0u8; W];
        for (i, q) in self.q[..n].iter().enumerate() {
            cov[i * 4..i * 4 + 4].copy_from_slice(&q.cov);
        }
        if let Some(fs) = s.fs {
            self.inputs(n);
            for &r in &fs.zeroed {
                if fs.read[r as usize] {
                    self.regs[r as usize] = ZERO;
                }
            }
            let mut env = vm::Env { ubo: &s.ubo, tex: Some(&s.units), emit: None };
            let killed = vm::run(&fs.code, self.regs, active, &mut env);
            for (l, c) in cov.iter_mut().enumerate() {
                if killed >> l & 1 != 0 {
                    *c = 0;
                }
            }
        }
        // How much antialiasing leaves of each alpha.
        let mut part = None;
        if s.smooth != [false; 3] {
            let mut v = [1.0f32; W];
            for (i, q) in self.q[..n].iter().enumerate() {
                for l in 0..4 {
                    v[i * 4 + l] = q.part[l] as f32 / 64.0;
                }
            }
            part = Some(v);
        }
        let part = part.as_ref();
        // The alpha of the first output: the alpha test and coverage.
        if let Some(a) = s.outs.iter().find(|o| o.rt == 0 && o.index == 0 && o.n == 4).map(|o| self.regs[o.reg as usize + 3]) {
            if let Some((func, r)) = s.alpha {
                for l in 0..W {
                    if !holds(func, f32::from_bits(a.0[l]) * part.map_or(1.0, |p| p[l]), r) {
                        cov[l] = 0;
                    }
                }
            }
            if s.a2c && s.ms {
                for l in 0..W {
                    let v = f32::from_bits(a.0[l]);
                    let k = (v.max(0.0).min(1.0) * 4.0 + 0.5) as u32;
                    cov[l] &= ((1u32 << k) - 1) as u8;
                }
            }
        }
        if let (Some((v, inv)), true) = (s.coverage, s.ms) {
            let k = (v * 4.0 + 0.5) as u32;
            let m = ((1u32 << k) - 1) as u8;
            cov.iter_mut().for_each(|c| *c &= if inv { !m } else { m });
        }
        if s.ms {
            cov.iter_mut().for_each(|c| *c &= s.sample_mask);
        }
        if !s.early {
            for i in 0..n {
                let q = self.q[i];
                let p = &self.prims[q.prim as usize];
                for l in 0..4 {
                    let at = i * 4 + l;
                    if cov[at] == 0 {
                        continue;
                    }
                    let (px, py) = (q.x + (l & 1) as i32, q.y + (l >> 1) as i32);
                    cov[at] = match s.depth_out {
                        Some(r) => {
                            let z = f32::from_bits(self.regs[r as usize].0[at]) as f64;
                            self.test(p, px, py, cov[at], &|_| z)
                        }
                        None => self.test(p, px, py, cov[at], &|k| Self::depth_at(p, px, py, s.ms, k)),
                    };
                }
            }
            if s.count.is_some() {
                self.count += cov[..n * 4].iter().map(|c| c.count_ones() as u64).sum::<u64>();
            }
        }
        if cov == [0; W] {
            return;
        }
        for o in s.outs.iter().filter(|o| o.index == 0) {
            if let Some(surf) = &s.color[o.rt] {
                let mask = s.mask[o.rt] as u32 & if surf.base == Base::Rgb { 7 } else { 15 };
                if mask != 0 {
                    self.write(n, &cov, o, surf, mask, part);
                }
            }
        }
    }

    /// The shader's inputs for the waiting quads.
    fn inputs(&mut self, n: usize) {
        let s = self.s;
        let nv = s.vary.len();
        let k05 = sp(0.5);
        for i in 0..n {
            let q = self.q[i];
            let p = &self.prims[q.prim as usize];
            unsafe {
                let ox = _mm_set_ps(1.0, 0.0, 1.0, 0.0);
                let oy = _mm_set_ps(1.0, 1.0, 0.0, 0.0);
                let dx = _mm_add_ps(sp(q.x as f32 + 0.5 - p.x0), ox);
                let dy = _mm_add_ps(sp(q.y as f32 + 0.5 - p.y0), oy);
                let ev = |pl: &[f32; 3], dx: F, dy: F| _mm_add_ps(_mm_add_ps(_mm_mul_ps(sp(pl[0]), dx), _mm_mul_ps(sp(pl[1]), dy)), sp(pl[2]));
                let iw = if p.flat_w { sp(p.w[2]) } else { ev(&p.w, dx, dy) };
                let w = _mm_div_ps(sp(1.0), iw);
                // Centroid: a covered sample's place where the centre may
                // be outside.
                let (mut cx, mut cy, mut cw) = (dx, dy, w);
                if s.ms && q.cov != [15; 4] {
                    let (mut ax, mut ay) = ([0.0f32; 4], [0.0f32; 4]);
                    for l in 0..4 {
                        if q.cov[l] != 15 && q.cov[l] != 0 {
                            let o = SAMPLE_POS[q.cov[l].trailing_zeros() as usize & 3];
                            ax[l] = (o[0] - 128) as f32 / 256.0;
                            ay[l] = (o[1] - 128) as f32 / 256.0;
                        }
                    }
                    cx = _mm_add_ps(dx, _mm_loadu_ps(ax.as_ptr()));
                    cy = _mm_add_ps(dy, _mm_loadu_ps(ay.as_ptr()));
                    cw = _mm_div_ps(sp(1.0), if p.flat_w { sp(p.w[2]) } else { ev(&p.w, cx, cy) });
                }
                let pl = &self.planes[p.planes as usize..p.planes as usize + nv];
                for (v, pl) in s.vary.iter().zip(pl) {
                    let out = (self.regs.as_mut_ptr().add(v.to as usize) as *mut f32).add(i * 4);
                    let x = match v.interp {
                        Interp::Flat => sp(pl[2]),
                        Interp::Smooth if v.centroid => _mm_mul_ps(ev(pl, cx, cy), cw),
                        Interp::Smooth => _mm_mul_ps(ev(pl, dx, dy), w),
                        Interp::NoPersp if v.centroid => ev(pl, cx, cy),
                        Interp::NoPersp => ev(pl, dx, dy),
                    };
                    _mm_store_ps(out, x);
                }
                let lane = |regs: &mut Vec<Lane>, r: u16, v: F| _mm_store_ps((regs.as_mut_ptr().add(r as usize) as *mut f32).add(i * 4), v);
                if let Some(r) = s.frag_coord {
                    let c = if s.pixel_center { sp(0.0) } else { k05 };
                    lane(self.regs, r, _mm_add_ps(_mm_add_ps(sp(q.x as f32), ox), c));
                    let y = _mm_add_ps(sp(q.y as f32), oy);
                    let y = if s.upper_left { _mm_sub_ps(sp((s.height - 1) as f32), y) } else { y };
                    lane(self.regs, r + 1, _mm_add_ps(y, c));
                    let mut z = [0f32; 4];
                    for (l, z) in z.iter_mut().enumerate() {
                        *z = Self::depth_at(p, q.x + (l & 1) as i32, q.y + (l >> 1) as i32, false, 0).max(0.0).min(1.0) as f32;
                    }
                    lane(self.regs, r + 2, _mm_loadu_ps(z.as_ptr()));
                    lane(self.regs, r + 3, iw);
                }
                if let Some(r) = s.front_facing {
                    lane(self.regs, r, sp(f32::from_bits(if p.front { !0 } else { 0 })));
                }
                if let Some(r) = s.prim_id {
                    lane(self.regs, r, sp(f32::from_bits(p.id)));
                }
            }
        }
    }

    /// Blend and write output `o` to `d`.
    fn write(&mut self, n: usize, cov: &[u8; W], o: &Out, d: &Surf, mask: u32, part: Option<&[f32; W]>) {
        let s = self.s;
        let mut src = [ZERO, ZERO, ZERO, Lane([if d.f.integer() { 1 } else { 0x3F80_0000 }; W])];
        for (k, c) in src.iter_mut().enumerate().take(o.n as usize) {
            *c = self.regs[o.reg as usize + k];
        }
        if s.a2one && s.ms {
            src[3] = Lane([0x3F80_0000; W]);
        }
        let b = &s.blend[o.rt];
        let blend = b.on && !d.f.integer() && s.logic.is_none();
        let fixed = d.f.normalized();
        if fixed && !d.f.integer() && !matches!(d.f.k, K::S8 | K::S16) {
            for c in src.iter_mut() {
                clamp(c);
            }
        }
        if let (Some(p), false) = (part, d.f.integer()) {
            for (a, p) in src[3].0.iter_mut().zip(p) {
                *a = (f32::from_bits(*a) * p).to_bits();
            }
        }
        let mut other = [ZERO, ZERO, ZERO, Lane([0x3F80_0000; W])];
        let mut src1 = &src;
        if let (true, Some(x)) = (blend, s.outs.iter().find(|x| x.rt == o.rt && x.index == 1)) {
            for (k, c) in other.iter_mut().enumerate().take(x.n as usize) {
                *c = self.regs[x.reg as usize + k];
                if fixed {
                    clamp(c);
                }
            }
            src1 = &other;
        }
        for k in 0..s.samples.max(1) {
            let mut at = [core::ptr::null_mut::<u8>(); W];
            let mut any = false;
            for i in 0..n {
                let q = self.q[i];
                let layer = self.prims[q.prim as usize].layer.min(d.layers - 1);
                for l in 0..4 {
                    if cov[i * 4 + l] >> k & 1 != 0 {
                        let (x, y) = (q.x + (l & 1) as i32, q.y + (l >> 1) as i32);
                        at[i * 4 + l] = d.at(x, y, layer, k);
                        any = true;
                    }
                }
            }
            if !any {
                continue;
            }
            // Bytes in 32 bits, the usual targets: where each channel is.
            let bytes = match d.f.k {
                K::U8 if d.f.n == 4 => Some([0, 8, 16, 24]),
                K::Bgra | K::Bgrx => Some([16, 8, 0, 24]),
                _ => None,
            };
            if let (Some(sh), None, false) = (bytes, s.logic, d.srgb) {
                let solid = d.f.k == K::Bgrx;
                let mut old = ZERO;
                let mut dst = [ZERO, ZERO, ZERO, Lane([0x3F80_0000; W])];
                if blend || mask != 15 || solid {
                    for (o, p) in old.0.iter_mut().zip(&at) {
                        if !p.is_null() {
                            *o = unsafe { core::ptr::read_unaligned(*p as *const u32) };
                        }
                    }
                }
                let mut mixed = [ZERO; 4];
                let mut c = &src;
                if blend {
                    for (k, v) in dst.iter_mut().enumerate().take(if solid { 3 } else { 4 }) {
                        byte_to_float(&old, sh[k], v);
                    }
                    mix(b, &src, src1, &dst, &s.blend_color, fixed, &mut mixed);
                    c = &mixed;
                }
                let new = floats_to_bytes(c, &sh);
                let keep = (0..4).fold(0u32, |a, k| if mask >> k & 1 == 0 { a | 0xFF << sh[k] } else { a }) | if solid { 0xFF00_0000 } else { 0 };
                for l in 0..W {
                    if !at[l].is_null() {
                        unsafe { core::ptr::write_unaligned(at[l] as *mut u32, new.0[l] & !keep | old.0[l] & keep) };
                    }
                }
                continue;
            }
            let mut c = src;
            if blend {
                let mut dst = [ZERO, ZERO, ZERO, ZERO];
                for l in 0..W {
                    if !at[l].is_null() {
                        let mut v = unsafe { fmt::load(d.f, at[l]) };
                        if d.f.k == K::Srgb && !d.srgb {
                            // Stored bytes as they are.
                            let raw = unsafe { *(at[l] as *const [u8; 4]) };
                            v = raw.map(|x| (x as f32 / 255.0).to_bits());
                        }
                        for j in 0..4 {
                            dst[j].0[l] = v[j];
                        }
                    }
                }
                mix(b, &src, src1, &dst, &s.blend_color, fixed, &mut c);
            }
            if d.srgb {
                for c in c.iter_mut().take(3) {
                    for v in c.0.iter_mut() {
                        *v = fmt::linear_to_srgb(f32::from_bits(*v)).to_bits();
                    }
                }
            }
            for l in 0..W {
                if at[l].is_null() {
                    continue;
                }
                let v = [c[0].0[l], c[1].0[l], c[2].0[l], c[3].0[l]];
                unsafe {
                    match s.logic {
                        Some(op) if !matches!(d.f.k, K::F16 | K::F32 | K::Rg11b10 | K::Srgb) => {
                            let mut t = [0u8; 16];
                            fmt::store(d.f, t.as_mut_ptr(), v, 15);
                            for (j, t) in t.iter_mut().enumerate().take(d.f.size()) {
                                *t = logic(op, *t, *at[l].add(j));
                            }
                            let v = fmt::load(d.f, t.as_ptr());
                            fmt::store(d.f, at[l], v, mask);
                        }
                        _ => fmt::store(d.f, at[l], v, mask),
                    }
                }
            }
        }
    }
}

fn logic(op: u32, s: u8, d: u8) -> u8 {
    match op {
        0x1500 => 0,
        0x1501 => s & d,
        0x1502 => s & !d,
        0x1503 => s,
        0x1504 => !s & d,
        0x1505 => d,
        0x1506 => s ^ d,
        0x1507 => s | d,
        0x1508 => !(s | d),
        0x1509 => !(s ^ d),
        0x150A => !d,
        0x150B => s | !d,
        0x150C => !s,
        0x150D => !s | d,
        0x150E => !(s & d),
        _ => 255,
    }
}

fn clamp(c: &mut Lane) {
    unsafe {
        for q in 0..W / 4 {
            let p = (c.0.as_mut_ptr() as *mut f32).add(q * 4);
            _mm_store_ps(p, _mm_min_ps(_mm_max_ps(_mm_load_ps(p), sp(0.0)), sp(1.0)));
        }
    }
}

/// The bytes at bit `sh` as 0 ..= 1.
#[inline(always)]
fn byte_to_float(v: &Lane, sh: i32, out: &mut Lane) {
    unsafe {
        for q in 0..W / 4 {
            let x = _mm_load_si128((v.0.as_ptr() as *const __m128i).add(q));
            let x = _mm_and_si128(_mm_srl_epi32(x, _mm_cvtsi32_si128(sh)), _mm_set1_epi32(255));
            _mm_store_ps((out.0.as_mut_ptr() as *mut f32).add(q * 4), _mm_mul_ps(_mm_cvtepi32_ps(x), sp(1.0 / 255.0)));
        }
    }
}
/// Colours as bytes, rounded as fmt::store does, each at its `sh`.
#[inline(always)]
fn floats_to_bytes(c: &[Lane; 4], sh: &[i32; 4]) -> Lane {
    let mut out = ZERO;
    unsafe {
        for q in 0..W / 4 {
            let mut v = _mm_setzero_si128();
            for k in 0..4 {
                // (The order makes a NaN 0.)
                let x = _mm_min_ps(_mm_max_ps(_mm_load_ps((c[k].0.as_ptr() as *const f32).add(q * 4)), sp(0.0)), sp(1.0));
                let x = _mm_cvttps_epi32(_mm_add_ps(_mm_mul_ps(x, sp(255.0)), sp(0.5)));
                v = _mm_or_si128(v, _mm_sll_epi32(x, _mm_cvtsi32_si128(sh[k])));
            }
            _mm_store_si128((out.0.as_mut_ptr() as *mut __m128i).add(q), v);
        }
    }
    out
}

/// GL's blending of 16 pixels.
fn mix(b: &Blend, src: &[Lane; 4], src1: &[Lane; 4], dst: &[Lane; 4], konst: &[f32; 4], fixed: bool, out: &mut [Lane; 4]) {
    unsafe {
        for q in 0..W / 4 {
            let get = |v: &[Lane; 4], k: usize| _mm_load_ps((v[k].0.as_ptr() as *const f32).add(q * 4));
            let k1 = sp(1.0);
            for k in 0..4 {
                let a = (k == 3) as usize;
                let cc = |i: usize| {
                    let v = konst[i];
                    sp(if fixed { v.max(0.0).min(1.0) } else { v })
                };
                let factor = |f: u32| -> F {
                    let inv = |v: F| _mm_sub_ps(k1, v);
                    match f {
                        0 => _mm_setzero_ps(),
                        1 => k1,
                        0x300 => get(src, k),
                        0x301 => inv(get(src, k)),
                        0x302 => get(src, 3),
                        0x303 => inv(get(src, 3)),
                        0x304 => get(dst, 3),
                        0x305 => inv(get(dst, 3)),
                        0x306 => get(dst, k),
                        0x307 => inv(get(dst, k)),
                        0x308 => if a == 1 { k1 } else { _mm_min_ps(get(src, 3), inv(get(dst, 3))) },
                        0x8001 => cc(k),
                        0x8002 => inv(cc(k)),
                        0x8003 => cc(3),
                        0x8004 => inv(cc(3)),
                        0x88F9 => get(src1, k),
                        0x88FA => inv(get(src1, k)),
                        0x8589 => get(src1, 3),
                        0x88FB => inv(get(src1, 3)),
                        _ => k1,
                    }
                };
                let (s, d) = (get(src, k), get(dst, k));
                let r = match b.eq[a] {
                    0x8007 => _mm_min_ps(s, d),
                    0x8008 => _mm_max_ps(s, d),
                    e => {
                        let (s, d) = (_mm_mul_ps(s, factor(b.src[a])), _mm_mul_ps(d, factor(b.dst[a])));
                        match e {
                            0x800A => _mm_sub_ps(s, d),
                            0x800B => _mm_sub_ps(d, s),
                            _ => _mm_add_ps(s, d),
                        }
                    }
                };
                _mm_store_ps((out[k].0.as_mut_ptr() as *mut f32).add(q * 4), r);
            }
        }
    }
}
