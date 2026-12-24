//! Texture objects (WIN32_DESIGN.md G6): every target, internal format and
//! parameter of GL 3.3, and what the drawing paths take from them: the
//! kernel's textures for GL 1.1's (`classic`), a `View` for shaders.

use alloc::boxed::Box;
use alloc::vec;
use alloc::vec::Vec;

use crate::compressed;
use crate::fmt::{self, Base, Class, Ifmt, K};
use crate::glsl::ir::Dim;
use crate::more::put;
use crate::pixels::PixelStore;
use crate::sample::{LevelView, View, Wrap, LEVELS, NO_LEVEL, ONE, ZERO};
use crate::*;

pub const T_2D: usize = 0;
pub const T_1D: usize = 1;
pub const T_3D: usize = 2;
pub const T_CUBE: usize = 3;
pub const T_RECT: usize = 4;
pub const T_1DA: usize = 5;
pub const T_2DA: usize = 6;
pub const T_BUF: usize = 7;
pub const T_MS: usize = 8;
pub const T_MSA: usize = 9;
pub const TARGETS: usize = 10;

pub const MAX_SIZE: i32 = 8192;
pub const MAX_3D: i32 = 512;
pub const MAX_LAYERS: i32 = 512;
pub const MAX_BUFFER_TEXELS: usize = 1 << 26;

const T_ENUM: [u32; TARGETS] = [0x0DE1, 0x0DE0, 0x806F, 0x8513, 0x84F5, 0x8C18, 0x8C1A, 0x8C2A, 0x9100, 0x9102];
pub const DIM_TARGET: [usize; 10] = [T_1D, T_2D, T_3D, T_CUBE, T_RECT, T_1DA, T_2DA, T_BUF, T_MS, T_MSA];
const T_DIM: [Dim; TARGETS] = [Dim::D2, Dim::D1, Dim::D3, Dim::Cube, Dim::Rect, Dim::A1, Dim::A2, Dim::Buf, Dim::Ms, Dim::MsA];

/// A bindable target's number.
pub fn target_index(t: u32) -> Option<usize> {
    T_ENUM.iter().position(|&x| x == t)
}

/// An image's target: its number, cube face, and whether it's a proxy.
pub fn image_target(t: u32) -> Option<(usize, usize, bool)> {
    Some(match t {
        0x8515..=0x851A => (T_CUBE, (t - 0x8515) as usize, false),
        0x8513 => return None,
        0x8063 => (T_1D, 0, true),
        0x8064 => (T_2D, 0, true),
        0x8070 => (T_3D, 0, true),
        0x851B => (T_CUBE, 0, true),
        0x84F7 => (T_RECT, 0, true),
        0x8C19 => (T_1DA, 0, true),
        0x8C1B => (T_2DA, 0, true),
        0x9101 => (T_MS, 0, true),
        0x9103 => (T_MSA, 0, true),
        _ => (target_index(t)?, 0, false),
    })
}

#[derive(Clone)]
pub struct Image {
    pub w: u32,
    pub h: u32,
    /// Slices or layers.
    pub d: u32,
    pub i: &'static Ifmt,
    /// The internal format asked for.
    pub asked: u32,
    pub samples: u32,
    pub fixed: bool,
    /// Texels, the row at t = 0 first; for a stencil-only format, bytes.
    pub data: Vec<u8>,
    /// The stencil half of a depth-stencil format.
    pub stencil: Vec<u8>,
    /// The blocks as given, for a compressed format.
    pub blocks: Vec<u8>,
}

impl Image {
    pub fn new(i: &'static Ifmt, asked: u32, w: u32, h: u32, d: u32, samples: u32) -> Image {
        let n = w as usize * h as usize * d as usize * samples.max(1) as usize;
        Image {
            w,
            h,
            d,
            i,
            asked,
            samples,
            fixed: true,
            data: vec![0; n * i.f.size()],
            stencil: if i.base == Base::DepthStencil { vec![0; n] } else { Vec::new() },
            blocks: Vec::new(),
        }
    }
    fn at(&self, x: usize, y: usize, z: usize) -> usize {
        (z * self.h as usize + y) * self.w as usize + x
    }
    /// Texel (x, y, z) as a shader reads it before swizzling.
    pub fn get(&self, x: usize, y: usize, z: usize) -> [u32; 4] {
        let a = self.at(x, y, z) * self.i.f.size();
        let v = unsafe { fmt::load(self.i.f, self.data.as_ptr().add(a)) };
        if self.i.base == Base::DepthStencil {
            return [v[0], self.stencil[self.at(x, y, z)] as u32, 0, 0];
        }
        if self.i.base == Base::Stencil {
            return [v[0], v[0], 0, 0];
        }
        fmt::expand(self.i.base, v)
    }
    /// Store (r, g, b, a), or (depth, stencil).
    pub fn set(&mut self, x: usize, y: usize, z: usize, c: [u32; 4]) {
        let p = self.at(x, y, z);
        let a = p * self.i.f.size();
        if self.i.base == Base::DepthStencil {
            self.stencil[p] = c[1] as u8;
        }
        let c = if self.i.base == Base::Stencil { [c[1], 0, 0, 0] } else { fmt::collapse(self.i.base, c, if self.i.f.integer() { 1 } else { 0x3F80_0000 }) };
        let c = if self.i.f.k == K::Srgb && self.i.base == Base::La { [c[0], c[1], 0, 0] } else { c };
        unsafe { fmt::store(self.i.f, self.data.as_mut_ptr().add(a), c, 15) };
    }
}

/// Sampling parameters: a texture's own, or a sampler object's.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Params {
    pub min: u32,
    pub mag: u32,
    pub wrap: [u32; 3],
    pub border: [u32; 4],
    pub min_lod: f32,
    pub max_lod: f32,
    pub bias: f32,
    pub cmp_mode: u32,
    pub cmp_func: u32,
}

impl Params {
    pub fn new(rect: bool) -> Params {
        let w = if rect { 0x812F } else { GL_REPEAT };
        Params { min: if rect { GL_LINEAR } else { GL_NEAREST_MIPMAP_LINEAR }, mag: GL_LINEAR, wrap: [w; 3], border: [0; 4], min_lod: -1000.0, max_lod: 1000.0, bias: 0.0, cmp_mode: 0, cmp_func: 0x203 }
    }
}

pub struct TexObj {
    pub target: usize,
    /// Each face's levels (one face but for cubes).
    pub img: Vec<Vec<Option<Box<Image>>>>,
    pub p: Params,
    pub base: i32,
    pub max: i32,
    pub swz: [u32; 4],
    pub depth_mode: u32,
    pub auto_mip: bool,
    pub priority: f32,
    /// A buffer texture's buffer and format.
    pub buffer: u32,
    pub bfmt: Option<&'static Ifmt>,
    pub basked: u32,
    /// The kernel's copy (GL 1.1's drawing path), 0 until first used.
    pub handle: u64,
    pub dirty: bool,
}

impl TexObj {
    pub fn new(target: usize) -> TexObj {
        TexObj {
            target,
            img: (0..if target == T_CUBE { 6 } else { 1 }).map(|_| Vec::new()).collect(),
            p: Params::new(target == T_RECT),
            base: 0,
            max: 1000,
            swz: [0x1903, 0x1904, 0x1905, 0x1906],
            depth_mode: GL_LUMINANCE,
            auto_mip: false,
            priority: 1.0,
            buffer: 0,
            bfmt: None,
            basked: 0x8229,
            handle: 0,
            dirty: true,
        }
    }

    pub fn level(&self, face: usize, l: usize) -> Option<&Image> {
        self.img.get(face)?.get(l)?.as_deref()
    }
    pub fn level_mut(&mut self, face: usize, l: usize) -> Option<&mut Image> {
        self.dirty = true;
        self.img.get_mut(face)?.get_mut(l)?.as_deref_mut()
    }
    pub fn set_level(&mut self, face: usize, l: usize, i: Option<Image>) {
        let f = &mut self.img[face];
        if f.len() <= l {
            f.resize_with(l + 1, || None);
        }
        f[l] = i.map(Box::new);
        self.dirty = true;
    }

    /// The size level `l` should have, from the base level's.
    fn chain_size(&self, b: &Image, n: usize) -> (u32, u32, u32) {
        let s = |v: u32| (v >> n).max(1);
        (s(b.w), if self.target == T_1DA { b.h } else { s(b.h) }, if self.target == T_3D { s(b.d) } else { b.d })
    }

    /// Levels usable from the base on, if the texture is complete for
    /// these parameters; 0 if not.
    pub fn complete(&self, p: &Params) -> usize {
        let b = self.base.max(0) as usize;
        let Some(i0) = self.level(0, b) else { return 0 };
        if self.max < self.base && !matches!(self.target, T_MS | T_MSA | T_RECT) {
            return 0;
        }
        if self.target == T_CUBE && !(0..6).all(|f| self.level(f, b).is_some_and(|i| i.w == i0.w && i.h == i0.w && i.asked == i0.asked)) {
            return 0;
        }
        let nearest = |f: u32| matches!(f, GL_NEAREST | GL_NEAREST_MIPMAP_NEAREST);
        if (i0.i.f.integer() || i0.i.base == Base::Stencil) && (!nearest(p.min) || p.mag != GL_NEAREST) && !matches!(self.target, T_MS | T_MSA) {
            return 0;
        }
        if p.min == GL_NEAREST || p.min == GL_LINEAR || matches!(self.target, T_RECT | T_MS | T_MSA) {
            return 1;
        }
        let m = i0.w.max(if self.target == T_1DA { 1 } else { i0.h }).max(if self.target == T_3D { i0.d } else { 1 });
        let n = (32 - m.leading_zeros() as usize).min((self.max - self.base) as usize + 1);
        for l in 1..n {
            let want = self.chain_size(i0, l);
            for f in 0..self.img.len() {
                if !self.level(f, b + l).is_some_and(|i| (i.w, i.h, i.d) == want && i.asked == i0.asked) {
                    return 0;
                }
            }
        }
        n
    }

    /// Whether GL 1.1's drawing path (raster3d.rs) can sample this just as
    /// it always did.
    pub fn classic(&self) -> bool {
        let Some(i) = self.level(0, 0) else { return true };
        let wrap = |w: u32| matches!(w, GL_REPEAT | GL_CLAMP | 0x812F);
        matches!(self.target, T_2D | T_1D)
            && i.w.is_power_of_two()
            && i.h.is_power_of_two()
            && i.w.max(i.h) <= 2048
            && i.i.f.k == K::U8
            && !matches!(i.i.base, Base::R | Base::Rg)
            && self.base == 0
            && self.max >= 12
            && self.swz == [0x1903, 0x1904, 0x1905, 0x1906]
            && self.p.min_lod <= -1000.0
            && self.p.max_lod >= 1000.0
            && self.p.bias == 0.0
            && wrap(self.p.wrap[0])
            && wrap(self.p.wrap[1])
    }

    /// Level `l` as the kernel takes it: 0xAARRGGBB.
    pub fn classic_level(&self, l: usize) -> Vec<u32> {
        let Some(i) = self.level(0, l) else { return Vec::new() };
        let d = &i.data;
        match i.i.base {
            Base::A => d.iter().map(|&a| (a as u32) << 24 | 0xFF_FFFF).collect(),
            Base::L => d.iter().map(|&v| 0xFF00_0000 | v as u32 * 0x01_0101).collect(),
            Base::I => d.iter().map(|&v| v as u32 * 0x0101_0101).collect(),
            Base::La => d.chunks_exact(2).map(|p| (p[1] as u32) << 24 | p[0] as u32 * 0x01_0101).collect(),
            _ => d.chunks_exact(4).map(|p| (p[3] as u32) << 24 | (p[0] as u32) << 16 | (p[1] as u32) << 8 | p[2] as u32).collect(),
        }
    }

    /// The texture as shaders sample it with parameters `p`.
    pub fn view(&self, p: &Params, seamless: bool, unit_bias: f32, buffer: Option<&[u8]>) -> View {
        let mut v = View {
            dim: T_DIM[self.target],
            ok: false,
            f: fmt::Fmt::new(K::U8, 4),
            level: [NO_LEVEL; LEVELS],
            count: 0,
            min_linear: matches!(p.min, GL_LINEAR | GL_LINEAR_MIPMAP_NEAREST | GL_LINEAR_MIPMAP_LINEAR),
            mag_linear: p.mag == GL_LINEAR,
            mip: match p.min {
                GL_NEAREST | GL_LINEAR => 0,
                GL_NEAREST_MIPMAP_NEAREST | GL_LINEAR_MIPMAP_NEAREST => 1,
                _ => 2,
            },
            wrap: p.wrap.map(|w| match w {
                GL_REPEAT => Wrap::Repeat,
                0x8370 => Wrap::Mirror,
                0x812D => Wrap::Border,
                GL_CLAMP => Wrap::Clamp,
                _ => Wrap::Edge,
            }),
            border: [0; 4],
            min_lod: p.min_lod,
            max_lod: p.max_lod.max(p.min_lod),
            bias: (p.bias + unit_bias).clamp(-16.0, 16.0),
            compare: 0,
            map: [0, 1, 2, 3],
            seamless,
            samples: 1,
            buf_len: 0,
        };
        let i = if self.target == T_BUF {
            let (Some(i), Some(b)) = (self.bfmt, buffer) else { return v };
            v.f = i.f;
            v.buf_len = (b.len() / i.f.size()).min(MAX_BUFFER_TEXELS);
            v.level[0].p[0] = b.as_ptr();
            v.ok = true;
            v.count = 1;
            i
        } else {
            let n = self.complete(p).min(LEVELS);
            if n == 0 {
                return v;
            }
            let b = self.base.max(0) as usize;
            for l in 0..n {
                let Some(i) = self.level(0, b + l) else { return v };
                let mut lv = LevelView { p: [i.data.as_ptr(); 6], w: i.w as i32, h: i.h as i32, d: i.d as i32 };
                if self.target == T_1DA {
                    // Layers were given as rows.
                    (lv.h, lv.d) = (1, i.h as i32);
                }
                for f in 1..self.img.len() {
                    lv.p[f] = self.level(f, b + l).map_or(core::ptr::null(), |i| i.data.as_ptr());
                }
                v.level[l] = lv;
            }
            v.count = n as i32;
            v.ok = true;
            let i = self.level(0, b).unwrap();
            v.f = i.i.f;
            v.samples = i.samples.max(1) as i32;
            i.i
        };
        let depth = matches!(i.base, Base::Depth | Base::DepthStencil);
        if depth && p.cmp_mode == 0x884E {
            v.compare = p.cmp_func;
        }
        let map = match i.base {
            Base::Rgba | Base::Rgb => [0, 1, 2, 3],
            Base::R => [0, ZERO, ZERO, ONE],
            Base::Rg => [0, 1, ZERO, ONE],
            Base::A => [ZERO, ZERO, ZERO, 0],
            Base::L => [0, 0, 0, ONE],
            Base::La => [0, 0, 0, 1],
            Base::I => [0; 4],
            _ => match self.depth_mode {
                0x8049 => [0; 4],
                GL_ALPHA => [ZERO, ZERO, ZERO, 0],
                0x1903 => [0, ZERO, ZERO, ONE],
                _ => [0, 0, 0, ONE],
            },
        };
        v.map = self.swz.map(|s| match s {
            0x1903 => map[0],
            0x1904 => map[1],
            0x1905 => map[2],
            0x1906 => map[3],
            1 => ONE,
            _ => ZERO,
        });
        let one = if i.f.integer() { 1 } else { 0x3F80_0000 };
        let mut c = fmt::collapse(i.base, p.border, one);
        if !i.f.integer() && (i.f.normalized() || depth) {
            c = c.map(|x| f32::from_bits(x).max(if matches!(i.f.k, K::S8 | K::S16) { -1.0 } else { 0.0 }).min(1.0).to_bits());
        }
        v.border = c;
        v
    }

    /// Fill the levels after the base by averaging.
    pub fn generate(&mut self) {
        let b = self.base.max(0) as usize;
        for f in 0..self.img.len() {
            let Some(i0) = self.level(f, b) else { continue };
            let m = i0.w.max(if self.target == T_1DA { 1 } else { i0.h }).max(if self.target == T_3D { i0.d } else { 1 });
            let n = (32 - m.leading_zeros() as usize).min((self.max - self.base).max(0) as usize + 1);
            for l in 1..n {
                let (w, h, d) = self.chain_size(self.level(f, b).unwrap(), l);
                let src = self.level(f, b + l - 1).unwrap();
                let mut o = Image::new(src.i, src.asked, w, h, d, 1);
                // Each side's texels: two, or one where it doesn't shrink.
                let two = |s: u32, o: u32, i: usize| -> (usize, usize) { if s > o { ((2 * i).min(s as usize - 1), (2 * i + 1).min(s as usize - 1)) } else { (i, i) } };
                let int = src.i.f.integer();
                for z in 0..d as usize {
                    let (z0, z1) = two(src.d, d, z);
                    for y in 0..h as usize {
                        let (y0, y1) = two(src.h, h, y);
                        for x in 0..w as usize {
                            let (x0, x1) = two(src.w, w, x);
                            let mut s = [0.0f32; 4];
                            let first = src.get(x0, y0, z0);
                            for (a, b, c) in [(x0, y0, z0), (x1, y0, z0), (x0, y1, z0), (x1, y1, z0), (x0, y0, z1), (x1, y0, z1), (x0, y1, z1), (x1, y1, z1)] {
                                let v = src.get(a, b, c);
                                for k in 0..4 {
                                    s[k] += f32::from_bits(v[k]) * 0.125;
                                }
                            }
                            let mut c = s.map(f32::to_bits);
                            if int {
                                c = first;
                            } else if src.i.f.k == K::Srgb {
                                for v in c.iter_mut().take(3) {
                                    *v = fmt::linear_to_srgb(f32::from_bits(*v)).to_bits();
                                }
                            }
                            o.set(x, y, z, c);
                        }
                    }
                }
                self.set_level(f, b + l, Some(o));
            }
        }
        self.dirty = true;
    }
}

impl Drop for TexObj {
    fn drop(&mut self) {
        if self.handle != 0 {
            unsafe { NtClose(self.handle) };
        }
    }
}

// -----| binding |-----

impl Ctx {
    /// The texture bound to `target` of unit `unit` (made if its name is
    /// new).
    pub(crate) fn bound(&mut self, unit: usize, target: usize) -> &mut TexObj {
        let n = self.x.bind[unit][target];
        if n == 0 {
            return self.x.tex0[target].get_or_insert_with(|| Box::new(TexObj::new(target)));
        }
        let t = self.sh().tex.entry(n).or_insert_with(|| None);
        t.get_or_insert_with(|| Box::new(TexObj::new(target)))
    }
    pub(crate) fn here(&mut self, target: usize) -> &mut TexObj {
        let u = self.active;
        self.bound(u, target)
    }
}

#[no_mangle]
pub unsafe extern "system" fn glGenTextures(n: i32, out: *mut u32) {
    outside(|c| {
        if n < 0 {
            return c.err(GL_INVALID_VALUE);
        }
        for i in 0..n as usize {
            let name = c.sh().name_tex();
            c.sh().tex.insert(name, None);
            unsafe { *out.add(i) = name };
        }
    })
}

#[no_mangle]
pub unsafe extern "system" fn glDeleteTextures(n: i32, names: *const u32) {
    outside(|c| {
        if n < 0 {
            return c.err(GL_INVALID_VALUE);
        }
        c.flush();
        for i in 0..n as usize {
            let name = unsafe { *names.add(i) };
            if name == 0 {
                continue;
            }
            for u in c.x.bind.iter_mut() {
                for b in u.iter_mut().filter(|b| **b == name) {
                    *b = 0;
                }
            }
            c.detach_texture(name);
            c.sh().tex.remove(&name);
        }
    })
}

#[no_mangle]
pub extern "system" fn glIsTexture(name: u32) -> u8 {
    with(|c| (name != 0 && c.sh().tex.get(&name).is_some_and(|t| t.is_some())) as u8)
}

#[no_mangle]
pub extern "system" fn glBindTexture(target: u32, name: u32) {
    rec!(glBindTexture(target, name));
    outside(|c| {
        let Some(t) = target_index(target) else { return c.err(GL_INVALID_ENUM) };
        if let Some(Some(x)) = c.sh().tex.get(&name) {
            if x.target != t {
                return c.err(GL_INVALID_OPERATION);
            }
        } else if name != 0 && c.x.core && !c.sh().tex.contains_key(&name) {
            return c.err(GL_INVALID_OPERATION);
        }
        c.flush();
        let u = c.active;
        c.x.bind[u][t] = name;
        c.bound(u, t);
    })
}

// -----| images |-----

/// Pixels in client memory (or a buffer) with how they're laid out.
#[derive(Clone)]
pub struct Pixels {
    pub st: PixelStore,
    pub format: u32,
    pub kind: u32,
    pub ptr: *const u8,
    /// The bytes themselves, for display lists.
    pub own: Option<Vec<u8>>,
}

impl Pixels {
    fn at(&self) -> *const u8 {
        self.own.as_ref().map_or(self.ptr, |o| o.as_ptr())
    }
    /// With its own copy of the bytes.
    fn keep(mut self, w: i32, h: i32, d: i32) -> Pixels {
        if !self.ptr.is_null() {
            if let Some((px, comp)) = fmt::client(self.format).and_then(|f| fmt::client_size(&f, self.kind)) {
                let n = fmt::client_extent(&self.st, w.max(0) as usize, h.max(0) as usize, d.max(0) as usize, px, comp);
                self.own = Some(unsafe { core::slice::from_raw_parts(self.ptr, n) }.to_vec());
            }
        }
        self
    }
}

unsafe impl Send for Pixels {}

/// GL's errors for a client format and type; the format.
fn check_format(c: &mut Ctx, format: u32, kind: u32) -> Option<fmt::Cfmt> {
    let f = fmt::client(format);
    if f.is_none() || !fmt::known_type(kind) {
        c.err(GL_INVALID_ENUM);
        return None;
    }
    let f = f.unwrap();
    if fmt::client_size(&f, kind).is_none() {
        c.err(GL_INVALID_OPERATION);
        return None;
    }
    Some(f)
}

/// Whether pixels of `f` can become texels of `i`.
fn fits(f: &fmt::Cfmt, i: &Ifmt) -> bool {
    let depth = matches!(i.base, Base::Depth | Base::DepthStencil);
    match f.class {
        Class::Color => !depth && i.base != Base::Stencil && f.int == i.f.integer(),
        Class::Depth | Class::DepthStencil => depth,
        Class::Stencil => i.base == Base::Stencil,
    }
}

/// Copy client pixels into `img` at (x, y, z).
fn fill(c: &Ctx, img: &mut Image, at: [usize; 3], size: [usize; 3], p: &Pixels, f: &fmt::Cfmt, volume: bool) {
    // The common case in bulk: bytes that are already right.
    let plain = f.class == Class::Color && c.transfer.identity();
    let tr = (!c.transfer.identity() && f.class == Class::Color && !f.int).then(|| c.transfer.clone());
    if plain && img.i.f == fmt::Fmt::new(K::U8, 4) && img.i.base == Base::Rgba && p.format == GL_RGBA && matches!(p.kind, GL_UNSIGNED_BYTE | 0x8367) {
        let (skip, row, im) = fmt::client_layout(&p.st, size[0], size[1], 4, if p.kind == GL_UNSIGNED_BYTE { 1 } else { 4 }, volume);
        for z in 0..size[2] {
            for y in 0..size[1] {
                let to = img.at(at[0], at[1] + y, at[2] + z) * 4;
                unsafe { core::ptr::copy_nonoverlapping(p.at().add(skip + z * im + y * row), img.data.as_mut_ptr().add(to), size[0] * 4) };
            }
        }
        return;
    }
    let depth = f.class == Class::Depth && (c.transfer.scale[4] != 1.0 || c.transfer.bias[4] != 0.0);
    unsafe {
        fmt::unpack(&p.st, size[0], size[1], size[2], volume, f, p.kind, p.at(), |x, y, z, mut v| {
            if let Some(t) = &tr {
                v = t.apply(v.map(f32::from_bits)).map(f32::to_bits);
            }
            if depth {
                v[0] = (f32::from_bits(v[0]) * c.transfer.scale[4] + c.transfer.bias[4]).to_bits();
            }
            img.set(at[0] + x, at[1] + y, at[2] + z, v)
        })
    }
}

/// The errors and limits of an image's size.
fn size_ok(t: usize, level: i32, w: i32, h: i32, d: i32) -> bool {
    let max = |m: i32| if level < 32 { (m >> level).max(1) } else { 1 };
    let ok = |v: i32, m: i32| v >= 0 && v <= m;
    match t {
        T_1D => ok(w, max(MAX_SIZE)),
        T_2D | T_MS => ok(w, max(MAX_SIZE)) && ok(h, max(MAX_SIZE)),
        T_CUBE => ok(w, max(MAX_SIZE)) && w == h,
        T_RECT => ok(w, MAX_SIZE) && ok(h, MAX_SIZE) && level == 0,
        T_1DA => ok(w, max(MAX_SIZE)) && ok(h, MAX_LAYERS),
        T_2DA | T_MSA => ok(w, max(MAX_SIZE)) && ok(h, max(MAX_SIZE)) && ok(d, MAX_LAYERS),
        _ => ok(w, max(MAX_3D)) && ok(h, max(MAX_3D)) && ok(d, max(MAX_3D)),
    }
}

#[allow(clippy::too_many_arguments)]
fn tex_image(dims: u32, target: u32, level: i32, ifmt: i32, w: i32, h: i32, d: i32, border: i32, p: Pixels) {
    if recording() {
        let k = p.clone().keep(w, h, d);
        // (Proxies answer at once.)
        if !image_target(target).is_some_and(|t| t.2) {
            rec!(tex_image(dims, target, level, ifmt, w, h, d, border, k.clone()));
        }
    }
    outside(|c| {
        let ok = |t: usize| match dims {
            1 => t == T_1D,
            2 => matches!(t, T_2D | T_CUBE | T_RECT | T_1DA),
            _ => matches!(t, T_3D | T_2DA),
        };
        let Some((t, face, proxy)) = image_target(target).filter(|t| ok(t.0)) else { return c.err(GL_INVALID_ENUM) };
        let Some(i) = fmt::internal(ifmt as u32).filter(|i| i.base != Base::Stencil) else { return c.err(GL_INVALID_VALUE) };
        let Some(f) = check_format(c, p.format, p.kind) else { return };
        // A border of 1 exists only in the compatibility profile; it is
        // taken and left out, as other implementations without borders do.
        if !(0..=1).contains(&border) || (border == 1 && (c.x.core || t == T_RECT)) || level < 0 || level >= LEVELS as i32 {
            return c.err(GL_INVALID_VALUE);
        }
        let b2 = 2 * border;
        let (iw, ih, id) = (w - b2, if dims >= 2 && t != T_1DA { h - b2 } else { h }, if t == T_3D { d - b2 } else { d });
        if !size_ok(t, level, iw, ih, id) {
            if proxy {
                c.here(t); // (its state stays; the proxy's is cleared)
                c.x.proxy[t] = None;
                return;
            }
            return c.err(GL_INVALID_VALUE);
        }
        if !fits(&f, i) || (matches!(i.base, Base::Depth | Base::DepthStencil) && t == T_3D) {
            return c.err(GL_INVALID_OPERATION);
        }
        if proxy {
            c.x.proxy[t] = Some((level, Image { data: Vec::new(), stencil: Vec::new(), w: iw as u32, h: ih as u32, d: id as u32, i, asked: ifmt as u32, samples: 1, fixed: true, blocks: Vec::new() }));
            return;
        }
        c.flush();
        let mut img = Image::new(i, ifmt as u32, iw as u32, ih as u32, id as u32, 1);
        if !p.at().is_null() {
            let mut p = p.clone();
            if border == 1 {
                if p.st.row_length == 0 {
                    p.st.row_length = w;
                }
                if p.st.image_height == 0 {
                    p.st.image_height = h;
                }
                p.st.skip_pixels += 1;
                p.st.skip_rows += (ih != h) as i32;
                p.st.skip_images += (id != d) as i32;
            }
            fill(c, &mut img, [0; 3], [iw as usize, ih as usize, id as usize], &p, &f, dims == 3);
        }
        let empty = iw == 0 || ih == 0 || id == 0;
        let o = c.here(t);
        o.set_level(face, level as usize, (!empty).then_some(img));
        if o.auto_mip && level == o.base {
            o.generate();
        }
    })
}

/// Where client pixels to read are: memory, or the bound unpack buffer.
pub fn source(c: &mut Ctx, p: *const u8, need: usize) -> Option<*const u8> {
    let b = c.x.buf(0x88EC);
    if b == 0 {
        return Some(p);
    }
    let Some(b) = c.sh().bufs.get(&b) else { return Some(core::ptr::null()) };
    if b.mapped() || (p as usize).checked_add(need).is_none_or(|e| e > b.data.len()) {
        c.err(GL_INVALID_OPERATION);
        return None;
    }
    Some(unsafe { b.data.as_ptr().add(p as usize) })
}

/// The same for writing, through the pack buffer.
pub fn sink(c: &mut Ctx, p: *mut u8, need: usize) -> Option<*mut u8> {
    let b = c.x.buf(0x88EB);
    if b == 0 {
        return Some(p);
    }
    let b = c.sh().bufs.get_mut(&b)?;
    if b.mapped() || (p as usize).checked_add(need).is_none_or(|e| e > b.data.len()) {
        c.err(GL_INVALID_OPERATION);
        return None;
    }
    Some(unsafe { b.data.as_mut_ptr().add(p as usize) })
}

/// `Pixels` for an upload from `ptr`; None after an error.
fn pixels_for(w: i32, h: i32, d: i32, format: u32, kind: u32, ptr: *const u8) -> Option<Pixels> {
    let c = current()?;
    let need = fmt::client(format).and_then(|f| fmt::client_size(&f, kind)).map_or(0, |(px, comp)| fmt::client_extent(&c.unpack, w.max(0) as usize, h.max(0) as usize, d.max(0) as usize, px, comp));
    let ptr = source(c, ptr, need)?;
    Some(Pixels { st: c.unpack, format, kind, ptr, own: None })
}

#[no_mangle]
pub unsafe extern "system" fn glTexImage1D(target: u32, level: i32, ifmt: i32, w: i32, border: i32, format: u32, kind: u32, p: *const u8) {
    if let Some(p) = pixels_for(w, 1, 1, format, kind, p) {
        tex_image(1, target, level, ifmt, w, 1, 1, border, p)
    }
}
#[no_mangle]
pub unsafe extern "system" fn glTexImage2D(target: u32, level: i32, ifmt: i32, w: i32, h: i32, border: i32, format: u32, kind: u32, p: *const u8) {
    if let Some(p) = pixels_for(w, h, 1, format, kind, p) {
        tex_image(2, target, level, ifmt, w, h, 1, border, p)
    }
}
pub unsafe extern "system" fn glTexImage3D(target: u32, level: i32, ifmt: i32, w: i32, h: i32, d: i32, border: i32, format: u32, kind: u32, p: *const u8) {
    if let Some(p) = pixels_for(w, h, d, format, kind, p) {
        tex_image(3, target, level, ifmt, w, h, d, border, p)
    }
}

fn sub_target(c: &mut Ctx, dims: u32, target: u32) -> Option<(usize, usize)> {
    let r = image_target(target).filter(|t| !t.2 && match dims {
        1 => t.0 == T_1D,
        2 => matches!(t.0, T_2D | T_CUBE | T_RECT | T_1DA),
        _ => matches!(t.0, T_3D | T_2DA),
    });
    if r.is_none() {
        c.err(GL_INVALID_ENUM);
    }
    r.map(|r| (r.0, r.1))
}

/// The image a part of which changes, after GL's checks.
fn sub_image(c: &mut Ctx, t: usize, face: usize, level: i32, at: [i32; 3], size: [i32; 3]) -> Option<&mut Image> {
    if level < 0 || size.iter().any(|&s| s < 0) {
        c.err(GL_INVALID_VALUE);
        return None;
    }
    let o = c.here(t);
    let Some(i) = o.level(face, level as usize) else {
        c.err(GL_INVALID_OPERATION);
        return None;
    };
    let dim = [i.w, i.h, i.d];
    if (0..3).any(|k| at[k] < 0 || at[k] as i64 + size[k] as i64 > dim[k] as i64) {
        c.err(GL_INVALID_VALUE);
        return None;
    }
    let i = c.here(t).level_mut(face, level as usize)?;
    i.blocks = Vec::new();
    Some(i)
}

fn after(c: &mut Ctx, t: usize, level: i32) {
    let o = c.here(t);
    if o.auto_mip && level == o.base {
        o.generate();
    }
}

fn tex_sub(dims: u32, target: u32, level: i32, at: [i32; 3], size: [i32; 3], p: Pixels) {
    if recording() {
        let k = p.clone().keep(size[0], size[1], size[2]);
        rec!(tex_sub(dims, target, level, at, size, k.clone()));
    }
    outside(|c| {
        let Some((t, face)) = sub_target(c, dims, target) else { return };
        let Some(f) = check_format(c, p.format, p.kind) else { return };
        c.flush();
        let cp = c as *mut Ctx;
        let Some(img) = sub_image(c, t, face, level, at, size) else { return };
        // (The image lives in a texture, apart from the context's state.)
        let c = unsafe { &mut *cp };
        if !fits(&f, img.i) {
            return c.err(GL_INVALID_OPERATION);
        }
        if !p.at().is_null() {
            fill(c, img, at.map(|x| x as usize), size.map(|x| x as usize), &p, &f, dims == 3);
        }
        after(c, t, level);
    })
}

#[no_mangle]
pub unsafe extern "system" fn glTexSubImage1D(target: u32, level: i32, x: i32, w: i32, format: u32, kind: u32, p: *const u8) {
    if let Some(p) = pixels_for(w, 1, 1, format, kind, p) {
        tex_sub(1, target, level, [x, 0, 0], [w, 1, 1], p)
    }
}
#[no_mangle]
pub unsafe extern "system" fn glTexSubImage2D(target: u32, level: i32, x: i32, y: i32, w: i32, h: i32, format: u32, kind: u32, p: *const u8) {
    if let Some(p) = pixels_for(w, h, 1, format, kind, p) {
        tex_sub(2, target, level, [x, y, 0], [w, h, 1], p)
    }
}
pub unsafe extern "system" fn glTexSubImage3D(target: u32, level: i32, x: i32, y: i32, z: i32, w: i32, h: i32, d: i32, format: u32, kind: u32, p: *const u8) {
    if let Some(p) = pixels_for(w, h, d, format, kind, p) {
        tex_sub(3, target, level, [x, y, z], [w, h, d], p)
    }
}

// -----| from the framebuffer |-----

#[allow(clippy::too_many_arguments)]
fn copy_image(dims: u32, target: u32, level: i32, ifmt: u32, x: i32, y: i32, w: i32, h: i32, border: i32) {
    rec!(copy_image(dims, target, level, ifmt, x, y, w, h, border));
    outside(|c| {
        let Some((t, face)) = sub_target(c, dims, target) else { return };
        let Some(i) = fmt::internal(ifmt).filter(|i| i.base != Base::Stencil) else { return c.err(GL_INVALID_ENUM) };
        if border != 0 || level < 0 || !size_ok(t, level, w, h, 1) {
            return c.err(GL_INVALID_VALUE);
        }
        c.flush();
        let Some(px) = c.read_texels(x, y, w, h, i) else { return };
        let mut img = Image::new(i, ifmt, w as u32, h as u32, 1, 1);
        for (n, v) in px.iter().enumerate() {
            img.set(n % w as usize, n / w as usize, 0, *v);
        }
        c.here(t).set_level(face, level as usize, (w > 0 && h > 0).then_some(img));
        after(c, t, level);
    })
}

#[no_mangle]
pub extern "system" fn glCopyTexImage2D(target: u32, level: i32, ifmt: u32, x: i32, y: i32, w: i32, h: i32, border: i32) {
    copy_image(2, target, level, ifmt, x, y, w, h, border)
}
#[no_mangle]
pub extern "system" fn glCopyTexImage1D(target: u32, level: i32, ifmt: u32, x: i32, y: i32, w: i32, border: i32) {
    copy_image(1, target, level, ifmt, x, y, w, 1, border)
}

fn copy_sub(dims: u32, target: u32, level: i32, at: [i32; 3], x: i32, y: i32, w: i32, h: i32) {
    rec!(copy_sub(dims, target, level, at, x, y, w, h));
    outside(|c| {
        let Some((t, face)) = sub_target(c, dims, target) else { return };
        c.flush();
        let Some(i) = sub_image(c, t, face, level, at, [w, h, 1]).map(|i| i.i) else { return };
        let Some(px) = c.read_texels(x, y, w, h, i) else { return };
        let img = c.here(t).level_mut(face, level as usize).unwrap();
        for (n, v) in px.iter().enumerate() {
            img.set(at[0] as usize + n % w as usize, at[1] as usize + n / w as usize, at[2] as usize, *v);
        }
        after(c, t, level);
    })
}

#[no_mangle]
pub extern "system" fn glCopyTexSubImage1D(target: u32, level: i32, xo: i32, x: i32, y: i32, w: i32) {
    copy_sub(1, target, level, [xo, 0, 0], x, y, w, 1)
}
#[no_mangle]
pub extern "system" fn glCopyTexSubImage2D(target: u32, level: i32, xo: i32, yo: i32, x: i32, y: i32, w: i32, h: i32) {
    copy_sub(2, target, level, [xo, yo, 0], x, y, w, h)
}
pub extern "system" fn glCopyTexSubImage3D(target: u32, level: i32, xo: i32, yo: i32, zo: i32, x: i32, y: i32, w: i32, h: i32) {
    copy_sub(3, target, level, [xo, yo, zo], x, y, w, h)
}

// -----| compressed images |-----

#[allow(clippy::too_many_arguments)]
fn compressed_image(dims: u32, target: u32, level: i32, ifmt: u32, w: i32, h: i32, d: i32, border: i32, data: Option<Vec<u8>>, len: i32) {
    if recording() {
        let k = data.clone();
        rec!(compressed_image(dims, target, level, ifmt, w, h, d, border, k.clone(), len));
    }
    outside(|c| {
        let Some((t, face, proxy)) = image_target(target) else { return c.err(GL_INVALID_ENUM) };
        let Some(i) = fmt::internal(ifmt).filter(|_| compressed::block(ifmt).is_some()) else { return c.err(GL_INVALID_ENUM) };
        if !matches!((dims, t), (2, T_2D | T_CUBE) | (3, T_2DA)) {
            return c.err(if dims == 1 || t == T_RECT { GL_INVALID_ENUM } else { GL_INVALID_OPERATION });
        }
        let one = compressed::size(ifmt, w.max(0) as usize, h.max(0) as usize).unwrap_or(0);
        if border != 0 || level < 0 || !size_ok(t, level, w, h, d) || one * d.max(0) as usize != len as usize {
            return c.err(GL_INVALID_VALUE);
        }
        if proxy {
            return;
        }
        c.flush();
        let mut img = Image::new(i, ifmt, w as u32, h as u32, d as u32, 1);
        if let Some(b) = data {
            img.data = b.chunks(one.max(1)).flat_map(|b| compressed::decode(ifmt, w as usize, h as usize, b)).collect();
            img.data.resize(w as usize * h as usize * d as usize * i.f.size(), 0);
            img.blocks = b;
        }
        let o = c.here(t);
        o.set_level(face, level as usize, (w > 0 && h > 0 && d > 0).then_some(img));
        after(c, t, level);
    })
}

fn blocks_from(p: *const u8, len: i32) -> Option<Option<Vec<u8>>> {
    let c = current()?;
    if len < 0 {
        c.err(GL_INVALID_VALUE);
        return None;
    }
    let p = source(c, p, len as usize)?;
    Some((!p.is_null()).then(|| unsafe { core::slice::from_raw_parts(p, len as usize) }.to_vec()))
}

pub unsafe extern "system" fn glCompressedTexImage1D(target: u32, level: i32, f: u32, w: i32, border: i32, len: i32, p: *const u8) {
    if let Some(d) = blocks_from(p, len) {
        compressed_image(1, target, level, f, w, 1, 1, border, d, len)
    }
}
pub unsafe extern "system" fn glCompressedTexImage2D(target: u32, level: i32, f: u32, w: i32, h: i32, border: i32, len: i32, p: *const u8) {
    if let Some(d) = blocks_from(p, len) {
        compressed_image(2, target, level, f, w, h, 1, border, d, len)
    }
}
pub unsafe extern "system" fn glCompressedTexImage3D(target: u32, level: i32, f: u32, w: i32, h: i32, d: i32, border: i32, len: i32, p: *const u8) {
    if let Some(b) = blocks_from(p, len) {
        compressed_image(3, target, level, f, w, h, d, border, b, len)
    }
}

fn compressed_sub(dims: u32, target: u32, level: i32, at: [i32; 3], size: [i32; 3], f: u32, data: Option<Vec<u8>>, len: i32) {
    if recording() {
        let k = data.clone();
        rec!(compressed_sub(dims, target, level, at, size, f, k.clone(), len));
    }
    outside(|c| {
        let Some((t, face)) = sub_target(c, dims, target) else { return };
        let Some(bs) = compressed::block(f) else { return c.err(GL_INVALID_ENUM) };
        c.flush();
        let cp = c as *mut Ctx;
        let old = c.here(t).level(face, level.max(0) as usize).map(|i| i.blocks.clone());
        let Some(img) = sub_image(c, t, face, level, at, size) else { return };
        let c = unsafe { &mut *cp };
        let [w, h, d] = size.map(|x| x as usize);
        let edge = |a: i32, s: i32, m: u32| a % 4 != 0 || (s % 4 != 0 && (a + s) as u32 != m);
        if img.asked != f || edge(at[0], size[0], img.w) || edge(at[1], size[1], img.h) {
            return c.err(GL_INVALID_OPERATION);
        }
        let one = bs * w.div_ceil(4) * h.div_ceil(4);
        if one * d != len as usize {
            return c.err(GL_INVALID_VALUE);
        }
        let Some(b) = data else { return };
        let n = img.i.f.size();
        let (iw, ih) = (img.w as usize, img.h as usize);
        let mut blocks = old.unwrap_or_default();
        for z in 0..d {
            let src = &b[z * one..(z + 1) * one];
            let px = compressed::decode(f, w, h, src);
            for y in 0..h {
                let to = img.at(at[0] as usize, at[1] as usize + y, at[2] as usize + z) * n;
                img.data[to..to + w * n].copy_from_slice(&px[y * w * n..(y + 1) * w * n]);
            }
            if !blocks.is_empty() {
                let (rb, whole) = (iw.div_ceil(4) * bs, iw.div_ceil(4) * ih.div_ceil(4) * bs);
                for y in 0..h.div_ceil(4) {
                    let to = (at[2] as usize + z) * whole + (at[1] as usize / 4 + y) * rb + at[0] as usize / 4 * bs;
                    let k = w.div_ceil(4) * bs;
                    blocks[to..to + k].copy_from_slice(&src[y * k..(y + 1) * k]);
                }
            }
        }
        img.blocks = blocks;
        after(c, t, level);
    })
}

pub unsafe extern "system" fn glCompressedTexSubImage1D(target: u32, level: i32, x: i32, w: i32, f: u32, len: i32, p: *const u8) {
    if let Some(d) = blocks_from(p, len) {
        compressed_sub(1, target, level, [x, 0, 0], [w, 1, 1], f, d, len)
    }
}
pub unsafe extern "system" fn glCompressedTexSubImage2D(target: u32, level: i32, x: i32, y: i32, w: i32, h: i32, f: u32, len: i32, p: *const u8) {
    if let Some(d) = blocks_from(p, len) {
        compressed_sub(2, target, level, [x, y, 0], [w, h, 1], f, d, len)
    }
}
pub unsafe extern "system" fn glCompressedTexSubImage3D(target: u32, level: i32, x: i32, y: i32, z: i32, w: i32, h: i32, d: i32, f: u32, len: i32, p: *const u8) {
    if let Some(b) = blocks_from(p, len) {
        compressed_sub(3, target, level, [x, y, z], [w, h, d], f, b, len)
    }
}

/// The blocks of an image, packed now if it was given uncompressed.
fn image_blocks(i: &Image) -> Vec<u8> {
    if !i.blocks.is_empty() {
        return i.blocks.clone();
    }
    i.data.chunks(i.w as usize * i.h as usize * i.i.f.size()).flat_map(|d| compressed::encode(i.asked, i.w as usize, i.h as usize, d)).collect()
}

pub unsafe extern "system" fn glGetCompressedTexImage(target: u32, level: i32, out: *mut u8) {
    with(|c| {
        let Some((t, face, false)) = image_target(target) else { return c.err(GL_INVALID_ENUM) };
        if level < 0 {
            return c.err(GL_INVALID_VALUE);
        }
        let Some(b) = c.here(t).level(face, level as usize).filter(|i| compressed::block(i.asked).is_some()).map(image_blocks) else { return c.err(GL_INVALID_OPERATION) };
        if let Some(p) = sink(c, out, b.len()) {
            unsafe { core::ptr::copy_nonoverlapping(b.as_ptr(), p, b.len()) };
        }
    })
}

// -----| buffer and multisample textures |-----

pub extern "system" fn glTexBuffer(target: u32, ifmt: u32, buffer: u32) {
    outside(|c| {
        if target != 0x8C2A {
            return c.err(GL_INVALID_ENUM);
        }
        let Some(i) = fmt::internal(ifmt).filter(|i| i.id == ifmt && !matches!(i.base, Base::Depth | Base::DepthStencil | Base::Stencil) && matches!(i.f.k, K::U8 | K::U16 | K::F16 | K::F32 | K::I8 | K::UI8 | K::I16 | K::UI16 | K::I32 | K::UI32) && i.base != Base::Rgb && i.bits[0].max(i.bits[3]).max(i.bits[4]).max(i.bits[5]) as usize * i.f.n as usize == i.f.size() * 8) else {
            return c.err(GL_INVALID_ENUM);
        };
        if buffer != 0 && !c.sh().bufs.contains_key(&buffer) {
            return c.err(GL_INVALID_OPERATION);
        }
        let o = c.here(T_BUF);
        o.buffer = buffer;
        o.bfmt = Some(i);
        o.basked = ifmt;
    })
}

fn image_ms(target: u32, want: usize, samples: i32, ifmt: i32, w: i32, h: i32, d: i32, fixed: bool) {
    outside(|c| {
        let Some((t, _, proxy)) = image_target(target).filter(|t| t.0 == want) else { return c.err(GL_INVALID_ENUM) };
        let Some(i) = fmt::internal(ifmt as u32) else { return c.err(GL_INVALID_ENUM) };
        if !size_ok(t, 0, w, h, d) || samples < 0 {
            return if proxy { c.x.proxy[t] = None } else { c.err(GL_INVALID_VALUE) };
        }
        if !i.render {
            return c.err(GL_INVALID_OPERATION);
        }
        if samples > crate::obj::MAX_SAMPLES as i32 {
            return c.err(GL_INVALID_OPERATION);
        }
        // Four samples, or one.
        let n = if samples > 1 { 4 } else { 1 };
        if proxy {
            c.x.proxy[t] = Some((0, Image { data: Vec::new(), stencil: Vec::new(), w: w as u32, h: h as u32, d: d as u32, i, asked: ifmt as u32, samples: n, fixed, blocks: Vec::new() }));
            return;
        }
        let mut img = Image::new(i, ifmt as u32, w as u32, h as u32, d as u32, n);
        img.fixed = fixed;
        c.here(t).set_level(0, 0, (w > 0 && h > 0 && d > 0).then_some(img));
    })
}

pub extern "system" fn glTexImage2DMultisample(target: u32, samples: i32, ifmt: i32, w: i32, h: i32, fixed: u8) {
    image_ms(target, T_MS, samples, ifmt, w, h, 1, fixed != 0)
}
pub extern "system" fn glTexImage3DMultisample(target: u32, samples: i32, ifmt: i32, w: i32, h: i32, d: i32, fixed: u8) {
    image_ms(target, T_MSA, samples, ifmt, w, h, d, fixed != 0)
}

pub extern "system" fn glGenerateMipmap(target: u32) {
    rec!(glGenerateMipmap(target));
    outside(|c| {
        let Some(t) = target_index(target).filter(|t| !matches!(*t, T_RECT | T_BUF | T_MS | T_MSA)) else { return c.err(GL_INVALID_ENUM) };
        c.flush();
        let o = c.here(t);
        let b = o.base.max(0) as usize;
        if t == T_CUBE && !(0..6).all(|f| o.level(f, b).is_some_and(|i| o.level(0, b).is_some_and(|z| z.w == i.w && z.asked == i.asked))) {
            return c.err(GL_INVALID_OPERATION);
        }
        o.generate();
    })
}

// -----| parameters |-----

/// A parameter's values as given: integers, floats (and whether integers
/// are to be read as such, glTexParameterI*).
#[derive(Clone, Copy)]
pub struct Val4 {
    pub i: [i64; 4],
    pub f: [f32; 4],
    pub raw: bool,
    pub float: bool,
}

pub fn from_i(v: [i32; 4]) -> Val4 {
    Val4 { i: v.map(|x| x as i64), f: v.map(|x| x as f32), raw: false, float: false }
}
pub fn from_f(v: [f32; 4]) -> Val4 {
    Val4 { i: v.map(|x| if x >= 0.0 { x + 0.5 } else { x - 0.5 } as i64), f: v, raw: false, float: true }
}

pub fn values(name: u32) -> usize {
    if matches!(name, 0x1004 | 0x8E46) { 4 } else { 1 }
}

/// Set a sampling parameter; an error if it can't be. None: not one.
pub fn set_param(p: &mut Params, name: u32, v: &Val4, core: bool, rect: bool) -> Option<Result<(), u32>> {
    let e = v.i[0] as u32;
    let ok = |y: bool| if y { Ok(()) } else { Err(GL_INVALID_ENUM) };
    let wrap = |e: u32| matches!(e, 0x812F | 0x812D) || (e == GL_CLAMP && !core) || (matches!(e, GL_REPEAT | 0x8370) && !rect);
    Some(match name {
        GL_TEXTURE_MIN_FILTER => ok(matches!(e, GL_NEAREST | GL_LINEAR) || (matches!(e, 0x2700..=0x2703) && !rect)).map(|_| p.min = e),
        GL_TEXTURE_MAG_FILTER => ok(matches!(e, GL_NEAREST | GL_LINEAR)).map(|_| p.mag = e),
        GL_TEXTURE_WRAP_S => ok(wrap(e)).map(|_| p.wrap[0] = e),
        GL_TEXTURE_WRAP_T => ok(wrap(e)).map(|_| p.wrap[1] = e),
        0x8072 => ok(wrap(e)).map(|_| p.wrap[2] = e),
        0x1004 => {
            p.border = if v.raw { v.i.map(|x| x as u32) } else if v.float { v.f.map(f32::to_bits) } else { v.i.map(|x| ((x as f64 / 2147483647.0).max(-1.0) as f32).to_bits()) };
            Ok(())
        }
        0x813A => {
            p.min_lod = v.f[0];
            Ok(())
        }
        0x813B => {
            p.max_lod = v.f[0];
            Ok(())
        }
        0x8501 => {
            p.bias = v.f[0];
            Ok(())
        }
        0x884C => ok(matches!(e, 0 | 0x884E)).map(|_| p.cmp_mode = e),
        0x884D => ok(is_func(e)).map(|_| p.cmp_func = e),
        _ => return None,
    })
}

fn tex_param(target: u32, name: u32, v: Val4) {
    rec!(tex_param(target, name, v));
    outside(|c| {
        let Some(t) = target_index(target).filter(|&t| t != T_BUF) else { return c.err(GL_INVALID_ENUM) };
        c.flush();
        let core = c.x.core;
        let ms = matches!(t, T_MS | T_MSA);
        let o = c.here(t);
        o.dirty = true;
        let e = v.i[0];
        let r = match name {
            0x813C => {
                if e < 0 {
                    Err(GL_INVALID_VALUE)
                } else if (t == T_RECT || ms) && e != 0 {
                    Err(GL_INVALID_OPERATION)
                } else {
                    o.base = e.min(1000) as i32;
                    Ok(())
                }
            }
            0x813D => if e < 0 { Err(GL_INVALID_VALUE) } else { o.max = e.min(1000) as i32; Ok(()) },
            0x8E42..=0x8E45 => {
                if matches!(e, 0 | 1 | 0x1903..=0x1906) {
                    o.swz[name as usize - 0x8E42] = e as u32;
                    Ok(())
                } else {
                    Err(GL_INVALID_ENUM)
                }
            }
            0x8E46 => {
                if v.i.iter().all(|e| matches!(e, 0 | 1 | 0x1903..=0x1906)) {
                    o.swz = v.i.map(|e| e as u32);
                    Ok(())
                } else {
                    Err(GL_INVALID_ENUM)
                }
            }
            0x8191 if !core => {
                o.auto_mip = e != 0;
                Ok(())
            }
            0x8066 if !core => {
                o.priority = clamp01(v.f[0]);
                Ok(())
            }
            0x884B if !core => {
                if matches!(e as u32, GL_LUMINANCE | 0x8049 | GL_ALPHA | 0x1903) {
                    o.depth_mode = e as u32;
                    Ok(())
                } else {
                    Err(GL_INVALID_ENUM)
                }
            }
            _ if ms => Err(GL_INVALID_ENUM),
            _ => set_param(&mut o.p, name, &v, core, t == T_RECT).unwrap_or(Err(GL_INVALID_ENUM)),
        };
        if let Err(e) = r {
            c.err(e);
        }
    })
}

unsafe fn four<T: Copy + Default>(name: u32, v: *const T) -> [T; 4] {
    let n = values(name);
    core::array::from_fn(|i| if i < n { unsafe { *v.add(i) } } else { T::default() })
}
fn scalar(name: u32, t: u32, v: Val4) {
    if values(name) == 4 {
        return with(|c| c.err(GL_INVALID_ENUM));
    }
    tex_param(t, name, v)
}

#[no_mangle] pub extern "system" fn glTexParameteri(t: u32, n: u32, v: i32) { scalar(n, t, from_i([v, 0, 0, 0])) }
#[no_mangle] pub extern "system" fn glTexParameterf(t: u32, n: u32, v: f32) { scalar(n, t, from_f([v, 0.0, 0.0, 0.0])) }
#[no_mangle] pub unsafe extern "system" fn glTexParameteriv(t: u32, n: u32, v: *const i32) { tex_param(t, n, from_i(unsafe { four(n, v) })) }
#[no_mangle] pub unsafe extern "system" fn glTexParameterfv(t: u32, n: u32, v: *const f32) { tex_param(t, n, from_f(unsafe { four(n, v) })) }
pub unsafe extern "system" fn glTexParameterIiv(t: u32, n: u32, v: *const i32) { tex_param(t, n, Val4 { raw: true, ..from_i(unsafe { four(n, v) }) }) }
pub unsafe extern "system" fn glTexParameterIuiv(t: u32, n: u32, v: *const u32) { tex_param(t, n, Val4 { raw: true, ..from_i(unsafe { four(n, v) }.map(|x| x as i32)) }) }

/// A sampling parameter's values: as numbers, or bits (borders).
pub fn get_param(p: &Params, name: u32) -> Option<[f64; 4]> {
    let one = |v: f64| Some([v, 0.0, 0.0, 0.0]);
    match name {
        GL_TEXTURE_MIN_FILTER => one(p.min as f64),
        GL_TEXTURE_MAG_FILTER => one(p.mag as f64),
        GL_TEXTURE_WRAP_S => one(p.wrap[0] as f64),
        GL_TEXTURE_WRAP_T => one(p.wrap[1] as f64),
        0x8072 => one(p.wrap[2] as f64),
        0x1004 => Some(p.border.map(|b| f32::from_bits(b) as f64)),
        0x813A => one(p.min_lod as f64),
        0x813B => one(p.max_lod as f64),
        0x8501 => one(p.bias as f64),
        0x884C => one(p.cmp_mode as f64),
        0x884D => one(p.cmp_func as f64),
        _ => None,
    }
}

fn tex_parameter(target: u32, name: u32, raw: bool) -> Option<[f64; 4]> {
    with(|c| {
        let Some(t) = target_index(target).filter(|&t| t != T_BUF) else {
            c.err(GL_INVALID_ENUM);
            return None;
        };
        let core = c.x.core;
        let o = c.here(t);
        let one = |v: f64| Some([v, 0.0, 0.0, 0.0]);
        let r = match name {
            0x1004 if raw => Some(o.p.border.map(|b| b as i32 as f64)),
            0x813C => one(o.base as f64),
            0x813D => one(o.max as f64),
            0x8E42..=0x8E45 => one(o.swz[name as usize - 0x8E42] as f64),
            0x8E46 => Some(o.swz.map(|x| x as f64)),
            0x8191 if !core => one(o.auto_mip as u32 as f64),
            0x8066 if !core => one(o.priority as f64),
            0x8067 if !core => one(1.0),
            0x884B if !core => one(o.depth_mode as f64),
            _ => get_param(&o.p, name),
        };
        if r.is_none() {
            c.err(GL_INVALID_ENUM);
        }
        r
    })
}

/// Integers from a border colour: scaled up, as GL's conversion has it.
pub fn border_int(name: u32, v: [f64; 4]) -> [f64; 4] {
    if name == 0x1004 { v.map(|x| x.clamp(-1.0, 1.0) * 2147483647.0) } else { v.map(|x| if x >= 0.0 { x + 0.5 } else { x - 0.5 }) }
}

#[no_mangle] pub unsafe extern "system" fn glGetTexParameteriv(t: u32, n: u32, out: *mut i32) { if let Some(v) = tex_parameter(t, n, false) { put(out, &border_int(n, v), values(n)) } }
#[no_mangle] pub unsafe extern "system" fn glGetTexParameterfv(t: u32, n: u32, out: *mut f32) { if let Some(v) = tex_parameter(t, n, false) { put(out, &v, values(n)) } }
pub unsafe extern "system" fn glGetTexParameterIiv(t: u32, n: u32, out: *mut i32) { if let Some(v) = tex_parameter(t, n, true) { put(out, &v, values(n)) } }
pub unsafe extern "system" fn glGetTexParameterIuiv(t: u32, n: u32, out: *mut u32) { unsafe { glGetTexParameterIiv(t, n, out as *mut i32) } }

fn tex_level(target: u32, level: i32, name: u32) -> Option<f64> {
    with(|c| {
        let Some((t, face, proxy)) = image_target(target) else {
            c.err(GL_INVALID_ENUM);
            return None;
        };
        if level < 0 || level >= LEVELS as i32 {
            c.err(GL_INVALID_VALUE);
            return None;
        }
        let core = c.x.core;
        let cp = c as *mut Ctx;
        let buf = if t == T_BUF {
            let o = c.here(t);
            let (n, i, a) = (o.buffer, o.bfmt, o.basked);
            Some((c.sh().bufs.get(&n).map_or(0, |b| b.data.len()), i, a, n))
        } else {
            None
        };
        let i = if proxy { unsafe { &*cp }.x.proxy[t].as_ref().filter(|p| p.0 == level).map(|p| &p.1) } else { c.here(t).level(face, level as usize) };
        let kind = |i: &Ifmt| match i.f.k {
            K::F16 | K::F32 | K::Rg11b10 | K::Rgb9e5 | K::D32f => 0x1406,
            K::S8 | K::S16 => 0x8F9C,
            K::I8 | K::I16 | K::I32 => 0x1404,
            K::UI8 | K::UI16 | K::UI32 | K::Rgb10A2ui => 0x1405,
            _ => 0x8C17,
        } as f64;
        let bit = |k: usize| i.map_or(0.0, |i| i.i.bits[k] as f64);
        let has = |k: usize| i.map_or(0.0, |i| if i.i.bits[k] != 0 { kind(i.i) } else { 0.0 });
        Some(match name {
            0x1000 => match &buf {
                Some((n, Some(i), ..)) => (n / i.f.size()) as f64,
                _ => i.map_or(0.0, |i| i.w as f64),
            },
            0x1001 => i.map_or(0.0, |i| i.h as f64),
            0x8071 => i.map_or(0.0, |i| i.d as f64),
            0x1003 => match &buf {
                Some((_, _, a, _)) => *a as f64,
                None => i.map_or(if core { GL_RGBA } else { 1 } as f64, |i| if i.asked < 5 { [0x1909, 0x190A, 0x1907, 0x1908][i.asked as usize - 1] as f64 } else { i.asked as f64 }),
            },
            0x1005 => 0.0,
            0x805C..=0x805F => bit(name as usize - 0x805C),
            0x8060 | 0x8061 if !core => bit(name as usize - 0x8060 + 4),
            0x884A => bit(6),
            0x88F1 => bit(7),
            0x8C3F => i.map_or(0.0, |i| if i.i.f.k == K::Rgb9e5 { 5.0 } else { 0.0 }),
            0x8C10..=0x8C13 => has(name as usize - 0x8C10),
            0x8C14 | 0x8C15 if !core => has(name as usize - 0x8C14 + 4),
            0x8C16 => has(6),
            0x86A1 => i.map_or(0.0, |i| compressed::block(i.asked).is_some() as u32 as f64),
            0x86A0 => match i.and_then(|i| Some(compressed::size(i.asked, i.w as usize, i.h as usize)? * i.d as usize)) {
                Some(n) => n as f64,
                None => {
                    unsafe { &mut *cp }.err(GL_INVALID_OPERATION);
                    return None;
                }
            },
            0x9106 => i.map_or(0.0, |i| if i.samples > 1 { i.samples as f64 } else { 0.0 }),
            0x9107 => i.map_or(1.0, |i| i.fixed as u32 as f64),
            0x8C2D => buf.map_or(0.0, |b| b.3 as f64),
            _ => {
                unsafe { &mut *cp }.err(GL_INVALID_ENUM);
                return None;
            }
        })
    })
}

#[no_mangle] pub unsafe extern "system" fn glGetTexLevelParameteriv(t: u32, l: i32, n: u32, out: *mut i32) { if let Some(v) = tex_level(t, l, n) { put(out, &[v], 1) } }
#[no_mangle] pub unsafe extern "system" fn glGetTexLevelParameterfv(t: u32, l: i32, n: u32, out: *mut f32) { if let Some(v) = tex_level(t, l, n) { put(out, &[v], 1) } }

/// Write (r, g, b, a) rows to client memory or the pack buffer.
#[allow(clippy::too_many_arguments)]
pub fn write_out(c: &mut Ctx, w: usize, h: usize, d: usize, volume: bool, f: &fmt::Cfmt, kind: u32, out: *mut u8, clamp: bool, get: &dyn Fn(usize, usize, usize) -> [u32; 4]) {
    let Some((px, comp)) = fmt::client_size(f, kind) else { return };
    let st = c.pack;
    let need = fmt::client_extent(&st, w, h, d, px, comp);
    let Some(out) = sink(c, out, need) else { return };
    if out.is_null() {
        return;
    }
    let tr = (!c.transfer.identity() && f.class == Class::Color && !f.int).then(|| c.transfer.clone());
    let (skip, row, img) = fmt::client_layout(&st, w, h, px, comp, volume);
    for z in 0..d {
        for y in 0..h {
            for x in 0..w {
                let mut v = get(x, y, z);
                if let Some(t) = &tr {
                    v = t.apply(v.map(f32::from_bits)).map(f32::to_bits);
                }
                unsafe { fmt::write(f, kind, out.add(skip + z * img + y * row + x * px), v, st.swap_bytes, clamp) };
            }
        }
    }
}

#[no_mangle]
pub unsafe extern "system" fn glGetTexImage(target: u32, level: i32, format: u32, kind: u32, out: *mut u8) {
    outside(|c| {
        let Some((t, face, false)) = image_target(target).filter(|t| !matches!(t.0, T_BUF | T_MS | T_MSA)) else { return c.err(GL_INVALID_ENUM) };
        let Some(f) = check_format(c, format, kind) else { return };
        if level < 0 {
            return c.err(GL_INVALID_VALUE);
        }
        let cp = c as *mut Ctx;
        let Some(i) = c.here(t).level(face, level as usize) else { return };
        let c = unsafe { &mut *cp };
        if !fits(&f, i.i) {
            return c.err(GL_INVALID_OPERATION);
        }
        let srgb = i.i.f.k == K::Srgb;
        // (Luminance comes back as red alone.)
        let lum = matches!(i.i.base, Base::L | Base::La | Base::I);
        let one = if f.int { 1 } else { 0x3F80_0000 };
        write_out(c, i.w as usize, i.h as usize, i.d as usize, matches!(t, T_3D | T_2DA), &f, kind, out, false, &|x, y, z| {
            let mut v = i.get(x, y, z);
            if srgb {
                // The bytes as kept.
                for v in v.iter_mut().take(3) {
                    *v = fmt::linear_to_srgb(f32::from_bits(*v)).to_bits();
                }
            }
            if lum {
                v = [v[0], 0, 0, if i.i.base == Base::L { one } else { v[3] }];
            }
            v
        });
    })
}

