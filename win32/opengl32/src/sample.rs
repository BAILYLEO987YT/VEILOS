//! Texture sampling for the shader engine (WIN32_DESIGN.md G6): what a
//! draw needs of a texture and its sampler, and a texture instruction for
//! 16 invocations.

use core::arch::x86_64::*;

use crate::fmt::{self, Fmt, K};
use crate::glsl::ir::{Dim, Lane, TexIns, TexOp, DIMS, W};
use crate::glsl::simd;
use crate::glsl::vm::Textures;

type V = __m128;

pub const LEVELS: usize = 15;

/// One level: each cube face's texels (others: face 0's).
#[derive(Clone, Copy)]
pub struct LevelView {
    pub p: [*const u8; 6],
    pub w: i32,
    pub h: i32,
    /// Slices or layers.
    pub d: i32,
}

pub const NO_LEVEL: LevelView = LevelView { p: [core::ptr::null(); 6], w: 0, h: 0, d: 0 };

/// Where a result component comes from: a texel's component, 0 or 1.
pub const ZERO: u8 = 4;
pub const ONE: u8 = 5;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Wrap {
    Repeat, Mirror, Edge, Border,
    /// GL_CLAMP: the coordinate to 0 ..= 1, so linear filtering reaches
    /// half into the border.
    Clamp,
}

/// A texture as a draw's shaders see it.
#[derive(Clone)]
pub struct View {
    pub dim: Dim,
    /// Complete: otherwise it reads (0, 0, 0, 1).
    pub ok: bool,
    pub f: Fmt,
    pub level: [LevelView; LEVELS],
    /// Levels that exist, `level[0]` the base level.
    pub count: i32,
    pub min_linear: bool,
    pub mag_linear: bool,
    /// 0 none, 1 nearest, 2 linear.
    pub mip: u8,
    pub wrap: [Wrap; 3],
    pub border: [u32; 4],
    pub min_lod: f32,
    pub max_lod: f32,
    pub bias: f32,
    /// GL's function if depths are compared, else 0.
    pub compare: u32,
    pub map: [u8; 4],
    pub seamless: bool,
    pub samples: i32,
    /// The base level's number, for textureSize and texelFetch.
    pub buf_len: usize,
}

unsafe impl Send for View {}
unsafe impl Sync for View {}

/// The textures of a draw: for each unit, one for each kind of sampler.
pub struct Units<'a> {
    pub v: &'a [Option<View>],
}

#[inline(always)]
fn vload(c: [u32; 4]) -> V {
    unsafe { _mm_castsi128_ps(_mm_loadu_si128(c.as_ptr() as *const __m128i)) }
}
#[inline(always)]
fn vget(v: V) -> [u32; 4] {
    let mut o = [0u32; 4];
    unsafe { _mm_storeu_si128(o.as_mut_ptr() as *mut __m128i, _mm_castps_si128(v)) };
    o
}
#[inline(always)]
fn lerp(a: V, b: V, t: f32) -> V {
    unsafe { _mm_add_ps(a, _mm_mul_ps(_mm_sub_ps(b, a), _mm_set1_ps(t))) }
}
/// The same with a weight for each.
#[inline(always)]
fn lerp4(a: V, b: V, t: V) -> V {
    unsafe { _mm_add_ps(a, _mm_mul_ps(_mm_sub_ps(b, a), t)) }
}
#[inline(always)]
fn floor(x: f32) -> f32 {
    unsafe { _mm_cvtss_f32(simd::floor(_mm_set_ss(x))) }
}
/// As an integer; huge and NaN values to the ends.
#[inline(always)]
fn int(x: f32) -> i32 {
    unsafe { _mm_cvttss_si32(_mm_set_ss(x.max(-1e9).min(1e9))) }
}
#[inline(always)]
fn log2(x: f32) -> f32 {
    unsafe { _mm_cvtss_f32(simd::log2(_mm_set_ss(x))) }
}

/// A texel's place on one axis: -1 for the border.
#[inline(always)]
fn wrap(w: Wrap, i: i32, n: i32) -> i32 {
    match w {
        Wrap::Repeat => if n & (n - 1) == 0 { i & (n - 1) } else { i.rem_euclid(n) },
        Wrap::Mirror => {
            let m = i.rem_euclid(2 * n);
            if m >= n { 2 * n - 1 - m } else { m }
        }
        Wrap::Edge => i.max(0).min(n - 1),
        Wrap::Border | Wrap::Clamp => if i < 0 || i >= n { -1 } else { i },
    }
}

/// Two texels and the weight of the second, or one.
#[inline(always)]
fn axis(w: Wrap, x: f32, n: i32, linear: bool) -> (i32, i32, f32) {
    // `x` in texels.
    let x = if w == Wrap::Clamp { x.max(0.0).min(n as f32) } else { x };
    // Repeating: whole turns out first, for the fraction's sake.
    let x = match w {
        Wrap::Repeat => x - floor(x / n as f32) * n as f32,
        _ => x,
    };
    if !linear {
        let i = int(floor(x));
        let i = if w == Wrap::Clamp { i.max(0).min(n - 1) } else { i };
        return (wrap(w, i, n), 0, 0.0);
    }
    let x = x - 0.5;
    let f = floor(x);
    let i = int(f);
    (wrap(w, i, n), wrap(w, i.saturating_add(1), n), x - f)
}

impl View {
    #[inline(always)]
    fn texel(&self, l: &LevelView, face: usize, x: i32, y: i32, z: i32) -> V {
        if (x | y | z) < 0 {
            return vload(self.border);
        }
        let i = (z as usize * l.h as usize + y as usize) * l.w as usize + x as usize;
        unsafe {
            if self.f.k == K::U8 && self.f.n == 4 {
                let p = _mm_cvtsi32_si128(core::ptr::read_unaligned((l.p[face] as *const i32).add(i)));
                let z = _mm_setzero_si128();
                let p = _mm_unpacklo_epi16(_mm_unpacklo_epi8(p, z), z);
                return _mm_mul_ps(_mm_cvtepi32_ps(p), _mm_set1_ps(1.0 / 255.0));
            }
            vload(fmt::load(self.f, l.p[face].add(i * self.f.size())))
        }
    }

    /// A depth compared: 1 or 0.
    #[inline(always)]
    fn compared(&self, v: V, r: f32) -> V {
        let d = unsafe { _mm_cvtss_f32(v) };
        let y = match self.compare {
            0x201 => r < d,
            0x202 => r == d,
            0x203 => r <= d,
            0x204 => r > d,
            0x205 => r != d,
            0x206 => r >= d,
            0x207 => true,
            _ => false,
        };
        unsafe { _mm_set1_ps(if y { 1.0 } else { 0.0 }) }
    }

    /// A texel of a cube, `x` or `y` perhaps one past the face's edge:
    /// carried over to the neighbouring face.
    fn cube_texel(&self, l: &LevelView, face: usize, x: i32, y: i32) -> V {
        let n = l.w;
        let (ox, oy) = (x < 0 || x >= n, y < 0 || y >= n);
        if !ox && !oy {
            return self.texel(l, face, x, y, 0);
        }
        if ox && oy {
            // A corner: only three faces meet there; their mean.
            let (cx, cy) = (x.max(0).min(n - 1), y.max(0).min(n - 1));
            let (a, b, c) = (self.cube_texel(l, face, x, cy), self.cube_texel(l, face, cx, y), self.texel(l, face, cx, cy, 0));
            return unsafe { _mm_mul_ps(_mm_add_ps(_mm_add_ps(a, b), c), _mm_set1_ps(1.0 / 3.0)) };
        }
        let u = (x as f32 + 0.5) / n as f32 * 2.0 - 1.0;
        let v = (y as f32 + 0.5) / n as f32 * 2.0 - 1.0;
        let d = match face {
            0 => [1.0, -v, -u],
            1 => [-1.0, -v, u],
            2 => [u, 1.0, v],
            3 => [u, -1.0, -v],
            4 => [u, -v, 1.0],
            _ => [-u, -v, -1.0],
        };
        let (f, s, t) = cube_face(d);
        let at = |c: f32| int(floor(c * n as f32)).max(0).min(n - 1);
        self.texel(l, f, at(s), at(t), 0)
    }

    /// One filtered level at (s, t, r) (normalised, except for rectangles;
    /// a layer in `layer`).
    #[inline(always)]
    fn filtered(&self, li: i32, face: usize, c: [f32; 3], layer: i32, off: [i32; 3], linear: bool, r: f32) -> V {
        let l = &self.level[li as usize];
        let rect = self.dim == Dim::Rect;
        let sc = |c: f32, n: i32, o: i32| (if rect { c } else { c * n as f32 }) + o as f32;
        let cmp = self.compare != 0;
        macro_rules! get {
            ($x:expr, $y:expr, $z:expr) => {{
                let v = self.texel(l, face, $x, $y, $z);
                if cmp { self.compared(v, r) } else { v }
            }};
        }
        let (x0, x1, fx) = axis(self.wrap[0], sc(c[0], l.w, off[0]), l.w, linear);
        if matches!(self.dim, Dim::D1 | Dim::A1) {
            if !linear {
                return get!(x0, 0, layer);
            }
            return lerp(get!(x0, 0, layer), get!(x1, 0, layer), fx);
        }
        if self.dim == Dim::Cube && linear && self.seamless {
            let g = |x, y| {
                let v = self.cube_texel(l, face, x, y);
                if cmp { self.compared(v, r) } else { v }
            };
            let (x, y) = (c[0] * l.w as f32 - 0.5, c[1] * l.h as f32 - 0.5);
            let (ix, iy) = (floor(x), floor(y));
            let (i, j) = (int(ix), int(iy));
            return lerp(lerp(g(i, j), g(i + 1, j), x - ix), lerp(g(i, j + 1), g(i + 1, j + 1), x - ix), y - iy);
        }
        let (y0, y1, fy) = axis(self.wrap[1], sc(c[1], l.h, off[1]), l.h, linear);
        if self.dim == Dim::D3 {
            let (z0, z1, fz) = axis(self.wrap[2], sc(c[2], l.d, off[2]), l.d, linear);
            if !linear {
                return get!(x0, y0, z0);
            }
            let a = lerp(lerp(get!(x0, y0, z0), get!(x1, y0, z0), fx), lerp(get!(x0, y1, z0), get!(x1, y1, z0), fx), fy);
            let b = lerp(lerp(get!(x0, y0, z1), get!(x1, y0, z1), fx), lerp(get!(x0, y1, z1), get!(x1, y1, z1), fx), fy);
            return lerp(a, b, fz);
        }
        if !linear {
            return get!(x0, y0, layer);
        }
        lerp(lerp(get!(x0, y0, layer), get!(x1, y0, layer), fx), lerp(get!(x0, y1, layer), get!(x1, y1, layer), fx), fy)
    }

    /// Choose levels by `lod` and filter.
    #[inline(always)]
    fn at_lod(&self, lod: f32, face: usize, c: [f32; 3], layer: i32, off: [i32; 3], r: f32) -> V {
        // Where magnifying ends (GL 3.3, 3.8.9).
        let turn = if self.mag_linear && !self.min_linear && self.mip != 0 { 0.5 } else { 0.0 };
        if !(lod > turn) {
            return self.filtered(0, face, c, layer, off, self.mag_linear, r);
        }
        let top = self.count - 1;
        match self.mip {
            0 => self.filtered(0, face, c, layer, off, self.min_linear, r),
            1 => {
                // Level ceil(lod + 1/2) - 1.
                let l = if lod <= 0.5 { 0 } else { -int(floor(-(lod + 0.5))) - 1 };
                self.filtered(l.max(0).min(top), face, c, layer, off, self.min_linear, r)
            }
            _ => {
                let f = floor(lod);
                let l = int(f).max(0);
                let a = self.filtered(l.min(top), face, c, layer, off, self.min_linear, r);
                if l >= top {
                    return a;
                }
                lerp(a, self.filtered(l + 1, face, c, layer, off, self.min_linear, r), lod - f)
            }
        }
    }

    /// The swizzled result.
    #[inline(always)]
    fn put(&self, out: &mut [Lane; 4], l: usize, v: V) {
        let c = vget(v);
        let one = if self.f.integer() { 1 } else { 0x3F80_0000 };
        let all = [c[0], c[1], c[2], c[3], 0, one];
        for k in 0..4 {
            out[k].0[l] = all[self.map[k] as usize & 7];
        }
    }
}

/// A direction's cube face and the place on it, 0 ..= 1.
#[inline(always)]
pub fn cube_face(d: [f32; 3]) -> (usize, f32, f32) {
    let a = [d[0].abs(), d[1].abs(), d[2].abs()];
    let f = if a[0] >= a[1] && a[0] >= a[2] { (d[0] < 0.0) as usize } else if a[1] >= a[2] { 2 + (d[1] < 0.0) as usize } else { 4 + (d[2] < 0.0) as usize };
    let (s, t) = on_face(f, d);
    (f, s, t)
}

/// Where `d` meets face `f`'s plane, 0 ..= 1 on the face.
#[inline(always)]
fn on_face(f: usize, d: [f32; 3]) -> (f32, f32) {
    let (s, t, m) = match f {
        0 => (-d[2], -d[1], d[0]),
        1 => (d[2], -d[1], -d[0]),
        2 => (d[0], d[2], d[1]),
        3 => (d[0], -d[2], -d[1]),
        4 => (d[0], -d[1], d[2]),
        _ => (-d[0], -d[1], -d[2]),
    };
    let k = if m == 0.0 { 0.0 } else { 0.5 / m };
    (s * k + 0.5, t * k + 0.5)
}

const EMPTY: Lane = Lane([0; W]);

impl Textures for Units<'_> {
    fn sample(&self, t: &TexIns, r: &mut [Lane], mask: u32) {
        // One unit for all: the first running lane's.
        let first = if mask == 0 { 0 } else { mask.trailing_zeros() as usize };
        let unit = r[t.samp as usize].0[first] as usize;
        let mut out = [EMPTY, EMPTY, EMPTY, Lane([0x3F80_0000; W])];
        let v = self.v.get(unit * DIMS + t.dim as usize).and_then(|v| v.as_ref());
        if let Some(v) = v.filter(|v| v.ok) {
            v.run(t, r, &mut out);
        }
        if t.shadow {
            r[t.d[0] as usize] = out[0];
        } else {
            for k in 0..4 {
                r[t.d[k] as usize] = out[k];
            }
        }
    }
}

impl View {
    fn run(&self, t: &TexIns, r: &[Lane], out: &mut [Lane; 4]) {
        let reg = |i: u16| -> &Lane { &r[i as usize] };
        let off = [t.off[0] as i32, t.off[1] as i32, t.off[2] as i32];
        if t.op == TexOp::Size {
            let l = reg(t.lod);
            for i in 0..W {
                let n = l.0[i] as i32;
                let v = if t.dim == Dim::Buf {
                    [self.buf_len as u32, 0, 0]
                } else if n < 0 || n >= self.count {
                    [0; 3]
                } else {
                    let l = &self.level[n as usize];
                    let d = if t.dim == Dim::A1 { l.d } else { l.h };
                    [l.w as u32, d as u32, l.d as u32]
                };
                for k in 0..3 {
                    out[k].0[i] = v[k];
                }
            }
            return;
        }
        let c = [reg(t.coord[0]), reg(t.coord[1]), reg(t.coord[2])];
        if t.op == TexOp::Fetch {
            let lod = reg(t.lod);
            for i in 0..W {
                let (x, y, z, n) = (c[0].0[i] as i32, c[1].0[i] as i32, c[2].0[i] as i32, lod.0[i] as i32);
                if t.dim == Dim::Buf {
                    let v = if x >= 0 && (x as usize) < self.buf_len { unsafe { fmt::load(self.f, self.level[0].p[0].add(x as usize * self.f.size())) } } else { [0; 4] };
                    self.put(out, i, vload(v));
                    continue;
                }
                let ms = matches!(t.dim, Dim::Ms | Dim::MsA);
                let l = if ms || t.dim == Dim::Rect { &self.level[0] } else if n >= 0 && n < self.count { &self.level[n as usize] } else { &NO_LEVEL };
                let (x, y, z) = match t.dim {
                    Dim::D1 => (x + off[0], 0, 0),
                    Dim::A1 => (x + off[0], 0, y),
                    Dim::D2 | Dim::Rect | Dim::Ms => (x + off[0], y + off[1], 0),
                    Dim::D3 => (x + off[0], y + off[1], z + off[2]),
                    _ => (x + off[0], y + off[1], z),
                };
                let v = if x < 0 || y < 0 || z < 0 || x >= l.w || y >= l.h || z >= l.d || (ms && (n < 0 || n >= self.samples)) {
                    [0; 4]
                } else if ms {
                    let at = (((z * l.h + y) as usize * l.w as usize) + x as usize) * self.samples as usize + n as usize;
                    unsafe { fmt::load(self.f, l.p[0].add(at * self.f.size())) }
                } else {
                    vget(self.texel(l, 0, x, y, z))
                };
                self.put(out, i, vload(v));
            }
            return;
        }
        // Filtered.
        let f = |l: &Lane, i: usize| f32::from_bits(l.0[i]);
        let cmp = reg(t.cmp);
        let size = [self.level[0].w as f32, self.level[0].h as f32, self.level[0].d as f32];
        let mut lods = [0f32; W];
        let extra = reg(t.lod);
        let one_level = self.mip == 0 && self.min_linear == self.mag_linear;
        match t.op {
            TexOp::Lod => (0..W).for_each(|i| lods[i] = f(extra, i)),
            _ if one_level => {}
            TexOp::Grad => {
                let (dx, dy) = ([reg(t.dx[0]), reg(t.dx[1]), reg(t.dx[2])], [reg(t.dy[0]), reg(t.dy[1]), reg(t.dy[2])]);
                for i in 0..W {
                    let g = |d: &[&Lane; 3]| -> [f32; 3] { [f(d[0], i), f(d[1], i), f(d[2], i)] };
                    let (a, b) = (g(&dx), g(&dy));
                    let (a, b) = if t.dim == Dim::Cube {
                        // Along the face the direction is on.
                        let p = [f(c[0], i), f(c[1], i), f(c[2], i)];
                        let (fc, s, tt) = cube_face(p);
                        let step = |d: [f32; 3]| {
                            // The derivative of the projection.
                            let m = [p[0].abs(), p[1].abs(), p[2].abs()][fc / 2];
                            let sg = if fc % 2 == 0 { 1.0 } else { -1.0 };
                            let dm = d[fc / 2] * sg;
                            let (sc, tc) = ((s - 0.5) * 2.0, (tt - 0.5) * 2.0);
                            let (ds, dt) = match fc {
                                0 => (-d[2], -d[1]),
                                1 => (d[2], -d[1]),
                                2 => (d[0], d[2]),
                                3 => (d[0], -d[2]),
                                4 => (d[0], -d[1]),
                                _ => (-d[0], -d[1]),
                            };
                            [0.5 * (ds - sc * dm) / m, 0.5 * (dt - tc * dm) / m, 0.0]
                        };
                        (step(a), step(b))
                    } else {
                        (a, b)
                    };
                    lods[i] = self.rho(a, b, size);
                }
            }
            _ => {
                for q in 0..W / 4 {
                    let p = |k: usize| [f(c[0], q * 4 + k), f(c[1], q * 4 + k), f(c[2], q * 4 + k)];
                    let (mut a, mut x, mut y) = (p(0), p(1), p(2));
                    if t.dim == Dim::Cube {
                        let (fc, ..) = cube_face(a);
                        for v in [&mut a, &mut x, &mut y] {
                            let (s, tt) = on_face(fc, *v);
                            *v = [s, tt, 0.0];
                        }
                    }
                    let d = |b: [f32; 3]| [b[0] - a[0], b[1] - a[1], b[2] - a[2]];
                    let l = self.rho(d(x), d(y), size);
                    for k in 0..4 {
                        lods[q * 4 + k] = l + if t.op == TexOp::Bias { f(extra, q * 4 + k) } else { 0.0 };
                    }
                }
            }
        }
        if let (Dim::D2, 0, K::U8, 4, true) = (t.dim, self.compare, self.f.k, self.f.n, self.wrap[..2].iter().all(|w| matches!(w, Wrap::Repeat | Wrap::Edge))) {
            // (As at_lod chooses.)
            let turn = if self.mag_linear && !self.min_linear && self.mip != 0 { 0.5 } else { 0.0 };
            if one_level || lods.iter().all(|l| !((l + self.bias).min(self.max_lod).max(self.min_lod) > turn)) {
                return self.plain(c[0], c[1], off, out);
            }
        }
        for i in 0..W {
            let lod = (lods[i] + self.bias).min(self.max_lod).max(self.min_lod);
            let mut p = [f(c[0], i), f(c[1], i), f(c[2], i)];
            let mut face = 0;
            let mut layer = 0;
            match t.dim {
                Dim::Cube => {
                    let (fc, s, tt) = cube_face(p);
                    face = fc;
                    p = [s, tt, 0.0];
                }
                Dim::A1 => layer = int(floor(p[1] + 0.5)).max(0).min(self.level[0].d - 1),
                Dim::A2 => layer = int(floor(p[2] + 0.5)).max(0).min(self.level[0].d - 1),
                _ => {}
            }
            let r = f(cmp, i);
            let r = if self.f.k == K::D32f { r } else { r.max(0.0).min(1.0) };
            let v = self.at_lod(lod, face, p, layer, off, r);
            if self.compare != 0 {
                let v = unsafe { _mm_cvtss_f32(v) }.to_bits();
                (0..3).for_each(|k| out[k].0[i] = v);
            } else {
                self.put(out, i, v);
            }
        }
    }

    /// `filtered` for the commonest textures, four pixels at a time: 2D,
    /// bytes, the first level, repeating or clamped to the edge. The same
    /// sums in the same order, so the same results.
    fn plain(&self, s: &Lane, t: &Lane, off: [i32; 3], out: &mut [Lane; 4]) {
        let l = &self.level[0];
        let linear = self.mag_linear;
        unsafe {
            // Both texels' places on an axis, and the second's weight.
            let axis = |w: Wrap, c: V, n: i32, o: i32| -> (__m128i, __m128i, V) {
                let nf = _mm_set1_ps(n as f32);
                let mut x = _mm_add_ps(_mm_mul_ps(c, nf), _mm_set1_ps(o as f32));
                if w == Wrap::Repeat {
                    x = _mm_sub_ps(x, _mm_mul_ps(simd::floor(_mm_div_ps(x, nf)), nf));
                }
                if linear {
                    x = _mm_sub_ps(x, _mm_set1_ps(0.5));
                }
                let f = simd::floor(x);
                let i = _mm_cvttps_epi32(_mm_min_ps(_mm_max_ps(f, _mm_set1_ps(-1e9)), _mm_set1_ps(1e9)));
                let (zero, last) = (_mm_setzero_si128(), _mm_set1_epi32(n - 1));
                let pick = |m: __m128i, a: __m128i, b: __m128i| _mm_or_si128(_mm_and_si128(m, a), _mm_andnot_si128(m, b));
                let place = |i: __m128i| {
                    // (Repeating, it's at most one turn out.)
                    let i = if w == Wrap::Repeat {
                        let i = _mm_add_epi32(i, _mm_and_si128(_mm_cmplt_epi32(i, zero), _mm_set1_epi32(n)));
                        _mm_sub_epi32(i, _mm_and_si128(_mm_cmpgt_epi32(i, last), _mm_set1_epi32(n)))
                    } else {
                        i
                    };
                    let i = _mm_andnot_si128(_mm_cmplt_epi32(i, zero), i);
                    pick(_mm_cmpgt_epi32(i, last), last, i)
                };
                (place(i), place(_mm_add_epi32(i, _mm_set1_epi32(1))), _mm_sub_ps(x, f))
            };
            let ints = |v: __m128i| -> [i32; 4] { core::mem::transmute(v) };
            for q in 0..W / 4 {
                let at = |c: &Lane| _mm_load_ps((c.0.as_ptr() as *const f32).add(q * 4));
                let (x0, x1, fx) = axis(self.wrap[0], at(s), l.w, off[0]);
                let (y0, y1, fy) = axis(self.wrap[1], at(t), l.h, off[1]);
                let (x0, x1, y0, y1) = (ints(x0), ints(x1), ints(y0), ints(y1));
                let texels = |x: &[i32; 4], y: &[i32; 4]| -> __m128i {
                    let g = |i: usize| core::ptr::read_unaligned((l.p[0] as *const i32).add(y[i] as usize * l.w as usize + x[i] as usize));
                    _mm_setr_epi32(g(0), g(1), g(2), g(3))
                };
                let channel = |v: __m128i, k: i32| _mm_mul_ps(_mm_cvtepi32_ps(_mm_and_si128(_mm_srl_epi32(v, _mm_cvtsi32_si128(8 * k)), _mm_set1_epi32(255))), _mm_set1_ps(1.0 / 255.0));
                let mut c = [_mm_setzero_ps(), _mm_setzero_ps(), _mm_setzero_ps(), _mm_setzero_ps(), _mm_setzero_ps(), _mm_set1_ps(1.0), _mm_setzero_ps(), _mm_setzero_ps()];
                let a = texels(&x0, &y0);
                if linear {
                    let (b, d, e) = (texels(&x1, &y0), texels(&x0, &y1), texels(&x1, &y1));
                    for (k, c) in c.iter_mut().enumerate().take(4) {
                        let k = k as i32;
                        *c = lerp4(lerp4(channel(a, k), channel(b, k), fx), lerp4(channel(d, k), channel(e, k), fx), fy);
                    }
                } else {
                    for (k, c) in c.iter_mut().enumerate().take(4) {
                        *c = channel(a, k as i32);
                    }
                }
                for k in 0..4 {
                    _mm_store_ps((out[k].0.as_mut_ptr() as *mut f32).add(q * 4), c[self.map[k] as usize & 7]);
                }
            }
        }
    }

    /// The level of detail from the coordinates' derivatives.
    #[inline(always)]
    fn rho(&self, dx: [f32; 3], dy: [f32; 3], size: [f32; 3]) -> f32 {
        let n = match self.dim {
            Dim::D1 | Dim::A1 => 1,
            Dim::D3 => 3,
            _ => 2,
        };
        let (mut a, mut b) = (0.0, 0.0);
        for k in 0..n {
            let s = if self.dim == Dim::Rect { 1.0 } else { size[k] };
            a += dx[k] * dx[k] * s * s;
            b += dy[k] * dy[k] * s * s;
        }
        0.5 * log2(a.max(b))
    }
}
