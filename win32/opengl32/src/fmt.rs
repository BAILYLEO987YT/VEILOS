//! Pixel formats (WIN32_DESIGN.md G6): GL's internal formats and how their
//! texels are kept, and the formats and types of images in client memory.

use alloc::vec::Vec;

use crate::pixels::PixelStore;

// -----| how texels are kept |-----

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[repr(u8)]
pub enum K {
    /// Normalised 8 and 16 bits, unsigned and signed.
    U8, S8, U16, S16,
    /// Half and full floats.
    F16, F32,
    I8, UI8, I16, UI16, I32, UI32,
    /// Four bytes: sRGB colour with linear alpha.
    Srgb,
    /// 32 bits packed: 10:10:10:2 normalised and integer, 11:11:10 floats,
    /// 9:9:9 with a shared exponent.
    Rgb10A2, Rgb10A2ui, Rg11b10, Rgb9e5,
    /// The window's colour, 0x00RRGGBB (no alpha: it reads 1).
    Bgrx,
    /// The same with alpha on top.
    Bgra,
    /// Depth: 24 bits in 32, and a float; stencil bytes on their own.
    D24, D32f, Stencil,
}

/// A way of keeping texels: the kind and how many components (1, 2 or 4;
/// packed kinds: 4; depth: 1).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Fmt {
    pub k: K,
    pub n: u8,
}

impl Fmt {
    pub const fn new(k: K, n: u8) -> Fmt {
        Fmt { k, n }
    }
    /// Bytes a texel.
    #[inline(always)]
    pub const fn size(self) -> usize {
        match self.k {
            K::U8 | K::S8 | K::I8 | K::UI8 => self.n as usize,
            K::U16 | K::S16 | K::F16 | K::I16 | K::UI16 => 2 * self.n as usize,
            K::F32 | K::I32 | K::UI32 => 4 * self.n as usize,
            K::Stencil => 1,
            _ => 4,
        }
    }
    /// Integers a shader reads as such.
    pub const fn integer(self) -> bool {
        matches!(self.k, K::I8 | K::UI8 | K::I16 | K::UI16 | K::I32 | K::UI32 | K::Rgb10A2ui)
    }
    pub const fn signed(self) -> bool {
        matches!(self.k, K::I8 | K::I16 | K::I32)
    }
    /// Colours are clamped when written.
    pub const fn normalized(self) -> bool {
        matches!(self.k, K::U8 | K::S8 | K::U16 | K::S16 | K::Srgb | K::Rgb10A2 | K::Bgrx | K::Bgra)
    }
}

/// What an internal format means by its components.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Base {
    R, Rg, Rgb, Rgba, A, L, La, I, Depth, DepthStencil, Stencil,
}

#[derive(Clone, Copy, Debug)]
pub struct Ifmt {
    /// The sized internal format's constant.
    pub id: u32,
    pub base: Base,
    pub f: Fmt,
    /// Bits of red, green, blue, alpha, luminance, intensity, depth, stencil.
    pub bits: [u8; 8],
    /// Can be drawn into by every implementation of GL 3.
    pub render: bool,
}

const fn bits(b: Base, n: u8) -> [u8; 8] {
    match b {
        Base::R => [n, 0, 0, 0, 0, 0, 0, 0],
        Base::Rg => [n, n, 0, 0, 0, 0, 0, 0],
        Base::Rgb => [n, n, n, 0, 0, 0, 0, 0],
        Base::Rgba => [n, n, n, n, 0, 0, 0, 0],
        Base::A => [0, 0, 0, n, 0, 0, 0, 0],
        Base::L => [0, 0, 0, 0, n, 0, 0, 0],
        Base::La => [0, 0, 0, n, n, 0, 0, 0],
        Base::I => [0, 0, 0, 0, 0, n, 0, 0],
        Base::Depth => [0, 0, 0, 0, 0, 0, n, 0],
        Base::DepthStencil => [0, 0, 0, 0, 0, 0, n, 8],
        Base::Stencil => [0, 0, 0, 0, 0, 0, 0, n],
    }
}

const fn i(id: u32, base: Base, k: K, b: u8, render: bool) -> Ifmt {
    let n = match base {
        Base::R | Base::A | Base::L | Base::I | Base::Depth | Base::DepthStencil | Base::Stencil => 1,
        Base::Rg | Base::La => 2,
        _ => 4,
    };
    Ifmt { id, base, f: Fmt::new(k, n), bits: bits(base, b), render }
}

use Base::*;

static FORMATS: &[Ifmt] = &[
    // The generic ones resolve to the first of their base kept in 8 bits.
    i(0x8058, Rgba, K::U8, 8, true),   // RGBA8
    i(0x8051, Rgb, K::U8, 8, true),    // RGB8
    i(0x8229, R, K::U8, 8, true),
    i(0x822B, Rg, K::U8, 8, true),
    i(0x803C, A, K::U8, 8, false),
    i(0x8040, L, K::U8, 8, false),
    i(0x8045, La, K::U8, 8, false),
    i(0x804B, I, K::U8, 8, false),
    // 8 bits kept for the smaller ones.
    i(0x2A10, Rgb, K::U8, 8, true), i(0x804F, Rgb, K::U8, 8, true), i(0x8050, Rgb, K::U8, 8, true), i(0x8D62, Rgb, K::U8, 8, true),
    i(0x8055, Rgba, K::U8, 8, true), i(0x8056, Rgba, K::U8, 8, true), i(0x8057, Rgba, K::U8, 8, true),
    i(0x803B, A, K::U8, 8, false), i(0x803F, L, K::U8, 8, false), i(0x8043, La, K::U8, 8, false), i(0x8044, La, K::U8, 8, false), i(0x804A, I, K::U8, 8, false),
    // 16 bits.
    i(0x8052, Rgb, K::U16, 16, true), i(0x8053, Rgb, K::U16, 16, true), i(0x8054, Rgb, K::U16, 16, true), i(0x805A, Rgba, K::U16, 16, true), i(0x805B, Rgba, K::U16, 16, true),
    i(0x822A, R, K::U16, 16, true), i(0x822C, Rg, K::U16, 16, true),
    i(0x803D, A, K::U16, 16, false), i(0x803E, A, K::U16, 16, false), i(0x8041, L, K::U16, 16, false), i(0x8042, L, K::U16, 16, false), i(0x8046, La, K::U16, 16, false),
    i(0x8047, La, K::U16, 16, false), i(0x8048, La, K::U16, 16, false), i(0x804C, I, K::U16, 16, false), i(0x804D, I, K::U16, 16, false),
    Ifmt { id: 0x8059, base: Rgba, f: Fmt::new(K::Rgb10A2, 4), bits: [10, 10, 10, 2, 0, 0, 0, 0], render: true },
    Ifmt { id: 0x906F, base: Rgba, f: Fmt::new(K::Rgb10A2ui, 4), bits: [10, 10, 10, 2, 0, 0, 0, 0], render: true },
    Ifmt { id: 0x8C3A, base: Rgb, f: Fmt::new(K::Rg11b10, 4), bits: [11, 11, 10, 0, 0, 0, 0, 0], render: true },
    Ifmt { id: 0x8C3D, base: Rgb, f: Fmt::new(K::Rgb9e5, 4), bits: [9, 9, 9, 0, 0, 0, 0, 0], render: false },
    // Signed normalised.
    i(0x8F94, R, K::S8, 8, true), i(0x8F95, Rg, K::S8, 8, true), i(0x8F96, Rgb, K::S8, 8, true), i(0x8F97, Rgba, K::S8, 8, true),
    i(0x8F98, R, K::S16, 16, true), i(0x8F99, Rg, K::S16, 16, true), i(0x8F9A, Rgb, K::S16, 16, true), i(0x8F9B, Rgba, K::S16, 16, true),
    // sRGB.
    i(0x8C41, Rgb, K::Srgb, 8, false), i(0x8C43, Rgba, K::Srgb, 8, true), i(0x8C47, L, K::Srgb, 8, false), i(0x8C45, La, K::Srgb, 8, false),
    // Floats.
    i(0x822D, R, K::F16, 16, true), i(0x822F, Rg, K::F16, 16, true), i(0x881B, Rgb, K::F16, 16, true), i(0x881A, Rgba, K::F16, 16, true),
    i(0x822E, R, K::F32, 32, true), i(0x8230, Rg, K::F32, 32, true), i(0x8815, Rgb, K::F32, 32, true), i(0x8814, Rgba, K::F32, 32, true),
    i(0x881C, A, K::F16, 16, false), i(0x881D, I, K::F16, 16, false), i(0x881E, L, K::F16, 16, false), i(0x881F, La, K::F16, 16, false),
    i(0x8816, A, K::F32, 32, false), i(0x8817, I, K::F32, 32, false), i(0x8818, L, K::F32, 32, false), i(0x8819, La, K::F32, 32, false),
    // Integers.
    i(0x8231, R, K::I8, 8, true), i(0x8232, R, K::UI8, 8, true), i(0x8233, R, K::I16, 16, true), i(0x8234, R, K::UI16, 16, true), i(0x8235, R, K::I32, 32, true), i(0x8236, R, K::UI32, 32, true),
    i(0x8237, Rg, K::I8, 8, true), i(0x8238, Rg, K::UI8, 8, true), i(0x8239, Rg, K::I16, 16, true), i(0x823A, Rg, K::UI16, 16, true), i(0x823B, Rg, K::I32, 32, true), i(0x823C, Rg, K::UI32, 32, true),
    i(0x8D8F, Rgb, K::I8, 8, true), i(0x8D7D, Rgb, K::UI8, 8, true), i(0x8D89, Rgb, K::I16, 16, true), i(0x8D77, Rgb, K::UI16, 16, true), i(0x8D83, Rgb, K::I32, 32, true), i(0x8D71, Rgb, K::UI32, 32, true),
    i(0x8D8E, Rgba, K::I8, 8, true), i(0x8D7C, Rgba, K::UI8, 8, true), i(0x8D88, Rgba, K::I16, 16, true), i(0x8D76, Rgba, K::UI16, 16, true), i(0x8D82, Rgba, K::I32, 32, true), i(0x8D70, Rgba, K::UI32, 32, true),
    // Depth and stencil.
    i(0x81A6, Depth, K::D24, 24, true), i(0x81A5, Depth, K::D24, 24, true), i(0x81A7, Depth, K::D24, 24, true), i(0x8CAC, Depth, K::D32f, 32, true),
    i(0x88F0, DepthStencil, K::D24, 24, true), i(0x8CAD, DepthStencil, K::D32f, 32, true),
    i(0x8D48, Stencil, K::Stencil, 8, true), i(0x8D46, Stencil, K::Stencil, 8, true), i(0x8D47, Stencil, K::Stencil, 8, true), i(0x8D49, Stencil, K::Stencil, 8, true),
];

/// The format internal format `f` names; unsized ones by GL's rules.
pub fn internal(f: u32) -> Option<&'static Ifmt> {
    let id = match f {
        4 | 0x1908 | 0x84EE => 0x8058,          // 4, RGBA, COMPRESSED_RGBA
        3 | 0x1907 | 0x84ED => 0x8051,          // 3, RGB
        1 | 0x1909 | 0x84EA => 0x8040,          // 1, LUMINANCE
        2 | 0x190A | 0x84EB => 0x8045,          // 2, LUMINANCE_ALPHA
        0x1906 | 0x84E9 => 0x803C,              // ALPHA
        0x8049 | 0x84EC => 0x804B,              // INTENSITY
        0x1903 | 0x8225 => 0x8229,              // RED, COMPRESSED_RED
        0x8227 | 0x8226 => 0x822B,              // RG
        0x8C40 | 0x8C48 => 0x8C41,              // SRGB
        0x8C42 | 0x8C49 => 0x8C43,              // SRGB_ALPHA
        0x8C46 | 0x8C4A => 0x8C47,              // SLUMINANCE
        0x8C44 | 0x8C4B => 0x8C45,              // SLUMINANCE_ALPHA
        0x1902 => 0x81A6,                       // DEPTH_COMPONENT
        0x84F9 => 0x88F0,                       // DEPTH_STENCIL
        0x1901 => 0x8D48,                       // STENCIL_INDEX
        _ => f,
    };
    // Compressed ones are kept unpacked (compressed.rs).
    let id = match id {
        0x83F0 => 0x8051,                       // S3TC DXT1 RGB
        0x83F1..=0x83F3 => 0x8058,
        0x8C4C => 0x8C41,
        0x8C4D..=0x8C4F => 0x8C43,
        0x8DBB => 0x8229,                       // RGTC
        0x8DBC => 0x8F94,
        0x8DBD => 0x822B,
        0x8DBE => 0x8F95,
        _ => id,
    };
    FORMATS.iter().find(|x| x.id == id)
}

// -----| small floats |-----

pub fn half_to_f32(h: u16) -> f32 {
    let (s, e, m) = ((h as u32 & 0x8000) << 16, h as u32 >> 10 & 31, h as u32 & 0x3FF);
    f32::from_bits(match e {
        0 => return (if s != 0 { -1.0 } else { 1.0 }) * m as f32 * (1.0 / 16777216.0),
        31 => s | 0x7F80_0000 | m << 13,
        _ => s | (e + 112) << 23 | m << 13,
    })
}

/// To the nearest half, ties to even.
pub fn f32_to_half(v: f32) -> u16 {
    let b = v.to_bits();
    let s = (b >> 16 & 0x8000) as u16;
    let a = b & 0x7FFF_FFFF;
    if a >= 0x7F80_0000 {
        return s | 0x7C00 | if a > 0x7F80_0000 { 0x200 } else { 0 };
    }
    if a >= 0x477F_F000 {
        return s | 0x7C00;
    }
    if a < 0x3880_0000 {
        // Below the smallest normal half: a multiple of 2^-24.
        let x = f32::from_bits(a) * 16777216.0;
        let i = x as u32;
        let r = x - i as f32;
        return s | (i + (r > 0.5 || (r == 0.5 && i & 1 == 1)) as u32) as u16;
    }
    let t = a - 0x3800_0000;
    let r = t & 0x1FFF;
    s | ((t >> 13) + (r > 0x1000 || (r == 0x1000 && t >> 13 & 1 == 1)) as u32) as u16
}

/// An unsigned float of 5 exponent and `m` mantissa bits.
fn small_to_f32(v: u32, m: u32) -> f32 {
    half_to_f32((v << (10 - m)) as u16)
}
fn f32_to_small(v: f32, m: u32) -> u32 {
    if v.is_nan() {
        return 31 << m | 1;
    }
    if v <= 0.0 {
        return 0;
    }
    let max = if m == 6 { 65024.0 } else { 64512.0 };
    if v == f32::INFINITY {
        return 31 << m;
    }
    let v = v.min(max);
    // Rounded down, as the packed float formats' own text allows.
    let a = v.to_bits();
    if a < 0x3880_0000 {
        return (v * (16384 << m) as f32) as u32;
    }
    (a - 0x3800_0000) >> (23 - m)
}

fn rgb9e5(c: [f32; 3]) -> u32 {
    let c = c.map(|x| if x > 0.0 { x.min(65408.0) } else { 0.0 });
    let m = c[0].max(c[1]).max(c[2]);
    let e = ((m.to_bits() >> 23) as i32 - 127).max(-16) + 16;
    // 2^(e - 24): what one step is.
    let step = |e: i32| f32::from_bits(((e - 24 + 127) as u32) << 23);
    let e = if (m / step(e) + 0.5) as u32 == 512 { e + 1 } else { e };
    let q = c.map(|x| (x / step(e) + 0.5) as u32);
    q[0] | q[1] << 9 | q[2] << 18 | (e as u32) << 27
}

pub fn srgb_to_linear(x: f32) -> f32 {
    if x <= 0.04045 { x / 12.92 } else { crate::light::pow((x as f64 + 0.055) / 1.055, 2.4) as f32 }
}
pub fn linear_to_srgb(x: f32) -> f32 {
    if x.is_nan() || x <= 0.0 { 0.0 } else if x < 0.0031308 { x * 12.92 } else if x >= 1.0 { 1.0 } else { (1.055 * crate::light::pow(x as f64, 1.0 / 2.4) - 0.055) as f32 }
}

/// Each sRGB byte's linear value.
static SRGB: crate::dllrt::Lock<Option<alloc::boxed::Box<[f32; 256]>>> = crate::dllrt::Lock::new(None);
static SRGB_PTR: core::sync::atomic::AtomicUsize = core::sync::atomic::AtomicUsize::new(0);

pub fn srgb_table() -> &'static [f32; 256] {
    use core::sync::atomic::Ordering;
    let p = SRGB_PTR.load(Ordering::Acquire);
    if p != 0 {
        return unsafe { &*(p as *const [f32; 256]) };
    }
    let mut l = SRGB.lock();
    let b = l.get_or_insert_with(|| alloc::boxed::Box::new(core::array::from_fn(|i| srgb_to_linear(i as f32 / 255.0))));
    let p = &**b as *const [f32; 256];
    SRGB_PTR.store(p as usize, Ordering::Release);
    unsafe { &*p }
}

// -----| one texel |-----

#[inline(always)]
fn unorm(v: f32, max: f32) -> f32 {
    // (NaN: 0.)
    if v > 0.0 { if v < 1.0 { v * max + 0.5 } else { max + 0.25 } } else { 0.0 }
}
#[inline(always)]
fn snorm(v: f32, max: f32) -> i32 {
    let x = v.clamp(-1.0, 1.0) * max;
    if x.is_nan() { 0 } else if x >= 0.0 { (x + 0.5) as i32 } else { (x - 0.5) as i32 }
}

/// The texel at `p` as (r, g, b, a), missing ones 0, 0, 0, 1; floats, or
/// integers for integer formats.
///
/// # Safety
/// `p` points at a texel of format `f`.
#[inline(always)]
pub unsafe fn load(f: Fmt, p: *const u8) -> [u32; 4] {
    let one = if f.integer() { 1 } else { 0x3F80_0000 };
    let mut o = [0, 0, 0, one];
    unsafe {
        macro_rules! each {
            ($t:ty, $g:expr) => {
                for k in 0..f.n as usize {
                    let v = core::ptr::read_unaligned((p as *const $t).add(k));
                    o[k] = $g(v);
                }
            };
        }
        match f.k {
            K::U8 => each!(u8, |v| (v as f32 * (1.0 / 255.0)).to_bits()),
            K::S8 => each!(i8, |v| (v as f32 / 127.0).max(-1.0).to_bits()),
            K::U16 => each!(u16, |v| (v as f32 / 65535.0).to_bits()),
            K::S16 => each!(i16, |v| (v as f32 / 32767.0).max(-1.0).to_bits()),
            K::F16 => each!(u16, |v| half_to_f32(v).to_bits()),
            K::F32 | K::I32 | K::UI32 => each!(u32, |v| v),
            K::I8 => each!(i8, |v| v as i32 as u32),
            K::UI8 => each!(u8, |v| v as u32),
            K::I16 => each!(i16, |v| v as i32 as u32),
            K::UI16 => each!(u16, |v| v as u32),
            K::Srgb => {
                let t = srgb_table();
                let c = core::ptr::read_unaligned(p as *const [u8; 4]);
                if f.n == 4 {
                    o = [t[c[0] as usize].to_bits(), t[c[1] as usize].to_bits(), t[c[2] as usize].to_bits(), (c[3] as f32 / 255.0).to_bits()];
                } else {
                    // Luminance (and alpha): the first and last byte.
                    o[0] = t[c[0] as usize].to_bits();
                    o[1] = (c[1] as f32 / 255.0).to_bits();
                }
            }
            K::Rgb10A2 => {
                let v = core::ptr::read_unaligned(p as *const u32);
                o = [(v & 1023) as f32 / 1023.0, (v >> 10 & 1023) as f32 / 1023.0, (v >> 20 & 1023) as f32 / 1023.0, (v >> 30) as f32 / 3.0].map(f32::to_bits);
            }
            K::Rgb10A2ui => {
                let v = core::ptr::read_unaligned(p as *const u32);
                o = [v & 1023, v >> 10 & 1023, v >> 20 & 1023, v >> 30];
            }
            K::Rg11b10 => {
                let v = core::ptr::read_unaligned(p as *const u32);
                o = [small_to_f32(v & 0x7FF, 6).to_bits(), small_to_f32(v >> 11 & 0x7FF, 6).to_bits(), small_to_f32(v >> 22, 5).to_bits(), one];
            }
            K::Rgb9e5 => {
                let v = core::ptr::read_unaligned(p as *const u32);
                let s = f32::from_bits(((v >> 27) + 127 - 24) << 23);
                o = [((v & 511) as f32 * s).to_bits(), ((v >> 9 & 511) as f32 * s).to_bits(), ((v >> 18 & 511) as f32 * s).to_bits(), one];
            }
            K::Bgrx => {
                let v = core::ptr::read_unaligned(p as *const u32);
                let c = |s: u32| ((v >> s & 255) as f32 * (1.0 / 255.0)).to_bits();
                o = [c(16), c(8), c(0), one];
            }
            K::Bgra => {
                let v = core::ptr::read_unaligned(p as *const u32);
                o = [16, 8, 0, 24].map(|s| ((v >> s & 255) as f32 * (1.0 / 255.0)).to_bits());
            }
            K::D24 => o[0] = ((core::ptr::read_unaligned(p as *const u32) as f64 / 16777215.0) as f32).to_bits(),
            K::D32f => o[0] = core::ptr::read_unaligned(p as *const u32),
            K::Stencil => o[0] = *p as u32,
        }
    }
    o
}

/// Write (r, g, b, a) at `p`, the components of `mask` only.
///
/// # Safety
/// As `load`.
#[inline(always)]
pub unsafe fn store(f: Fmt, p: *mut u8, c: [u32; 4], mask: u32) {
    let fl = |i: usize| f32::from_bits(c[i]);
    unsafe {
        macro_rules! each {
            ($t:ty, $g:expr) => {
                for k in 0..f.n as usize {
                    if mask >> k & 1 != 0 {
                        core::ptr::write_unaligned((p as *mut $t).add(k), $g(k));
                    }
                }
            };
        }
        macro_rules! packed {
            ($m:expr, $v:expr) => {{
                let m: u32 = $m;
                let v: u32 = $v;
                let q = p as *mut u32;
                core::ptr::write_unaligned(q, if m == !0 { v } else { core::ptr::read_unaligned(q) & !m | v & m });
            }};
        }
        let field = |w: [(u32, u32); 4]| (0..4).fold(0u32, |a, i| if mask >> i & 1 != 0 { a | (((1u64 << w[i].1) - 1) as u32) << w[i].0 } else { a });
        match f.k {
            K::U8 => each!(u8, |k| unorm(fl(k), 255.0) as u8),
            K::S8 => each!(i8, |k| snorm(fl(k), 127.0) as i8),
            K::U16 => each!(u16, |k| unorm(fl(k), 65535.0) as u16),
            K::S16 => each!(i16, |k| snorm(fl(k), 32767.0) as i16),
            K::F16 => each!(u16, |k| f32_to_half(fl(k))),
            K::F32 | K::I32 | K::UI32 => each!(u32, |k: usize| c[k]),
            K::I8 => each!(i8, |k: usize| (c[k] as i32).clamp(-128, 127) as i8),
            K::UI8 => each!(u8, |k: usize| c[k].min(255) as u8),
            K::I16 => each!(i16, |k: usize| (c[k] as i32).clamp(-32768, 32767) as i16),
            K::UI16 => each!(u16, |k: usize| c[k].min(65535) as u16),
            // (Encoded or not is decided before this: the bytes as given.)
            K::Srgb => each!(u8, |k| unorm(fl(k), 255.0) as u8),
            K::Rgb10A2 => {
                let u = |i, m| unorm(fl(i), m) as u32;
                packed!(field([(0, 10), (10, 10), (20, 10), (30, 2)]), u(0, 1023.0) | u(1, 1023.0) << 10 | u(2, 1023.0) << 20 | u(3, 3.0) << 30)
            }
            K::Rgb10A2ui => packed!(field([(0, 10), (10, 10), (20, 10), (30, 2)]), c[0].min(1023) | c[1].min(1023) << 10 | c[2].min(1023) << 20 | c[3].min(3) << 30),
            K::Rg11b10 => packed!(field([(0, 11), (11, 11), (22, 10), (0, 0)]), f32_to_small(fl(0), 6) | f32_to_small(fl(1), 6) << 11 | f32_to_small(fl(2), 5) << 22),
            K::Rgb9e5 => packed!(!0, rgb9e5([fl(0), fl(1), fl(2)])),
            K::Bgrx => {
                let u = |i| unorm(fl(i), 255.0) as u32;
                packed!(field([(16, 8), (8, 8), (0, 8), (0, 0)]), u(0) << 16 | u(1) << 8 | u(2))
            }
            K::Bgra => {
                let u = |i| unorm(fl(i), 255.0) as u32;
                packed!(field([(16, 8), (8, 8), (0, 8), (24, 8)]), u(0) << 16 | u(1) << 8 | u(2) | u(3) << 24)
            }
            K::D24 => core::ptr::write_unaligned(p as *mut u32, depth24(fl(0))),
            K::D32f => core::ptr::write_unaligned(p as *mut u32, clamp01(fl(0)).to_bits()),
            K::Stencil => *p = c[0] as u8,
        }
    }
}

fn clamp01(v: f32) -> f32 {
    if v > 0.0 { v.min(1.0) } else { 0.0 }
}
pub fn depth24(v: f32) -> u32 {
    (clamp01(v) as f64 * 16777215.0 + 0.5) as u32
}

/// A texel's components as its base format gives them to a shader.
#[inline(always)]
pub fn expand(b: Base, c: [u32; 4]) -> [u32; 4] {
    const ONE: u32 = 0x3F80_0000;
    match b {
        Base::Rgba => c,
        Base::Rgb => [c[0], c[1], c[2], c[3]],
        Base::R => [c[0], 0, 0, c[3]],
        Base::Rg => [c[0], c[1], 0, c[3]],
        Base::A => [0, 0, 0, c[0]],
        Base::L => [c[0], c[0], c[0], ONE],
        Base::La => [c[0], c[0], c[0], c[1]],
        Base::I => [c[0]; 4],
        _ => [c[0], 0, 0, ONE],
    }
}

/// (r, g, b, a) as `b` keeps them: the other way round.
#[inline(always)]
pub fn collapse(b: Base, c: [u32; 4], one: u32) -> [u32; 4] {
    match b {
        Base::A => [c[3], 0, 0, one],
        Base::La => [c[0], c[3], 0, one],
        Base::Rgb => [c[0], c[1], c[2], one],
        _ => c,
    }
}

// -----| client memory |-----

/// A client format: how many components, which of r, g, b, a each is (5:
/// luminance), integer or not. Depth is component 0, stencil 1.
#[derive(Clone, Copy)]
pub struct Cfmt {
    pub n: usize,
    pub map: [u8; 4],
    pub int: bool,
    pub class: Class,
}
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Class {
    Color, Depth, Stencil, DepthStencil,
}

pub fn client(format: u32) -> Option<Cfmt> {
    let c = |n, map| Some(Cfmt { n, map, int: false, class: Class::Color });
    let ci = |n, map| Some(Cfmt { n, map, int: true, class: Class::Color });
    match format {
        0x1903 => c(1, [0, 0, 0, 0]),
        0x1904 => c(1, [1, 0, 0, 0]),
        0x1905 => c(1, [2, 0, 0, 0]),
        0x1906 => c(1, [3, 0, 0, 0]),
        0x8227 => c(2, [0, 1, 0, 0]),
        0x1907 => c(3, [0, 1, 2, 0]),
        0x80E0 => c(3, [2, 1, 0, 0]),
        0x1908 => c(4, [0, 1, 2, 3]),
        0x80E1 => c(4, [2, 1, 0, 3]),
        0x1909 => c(1, [5, 0, 0, 0]),
        0x190A => c(2, [5, 3, 0, 0]),
        0x8D94 => ci(1, [0, 0, 0, 0]),
        0x8D95 => ci(1, [1, 0, 0, 0]),
        0x8D96 => ci(1, [2, 0, 0, 0]),
        0x8D97 => ci(1, [3, 0, 0, 0]),
        0x8228 => ci(2, [0, 1, 0, 0]),
        0x8D98 => ci(3, [0, 1, 2, 0]),
        0x8D9A => ci(3, [2, 1, 0, 0]),
        0x8D99 => ci(4, [0, 1, 2, 3]),
        0x8D9B => ci(4, [2, 1, 0, 3]),
        0x1902 => Some(Cfmt { n: 1, map: [0; 4], int: false, class: Class::Depth }),
        0x1901 => Some(Cfmt { n: 1, map: [0; 4], int: true, class: Class::Stencil }),
        0x84F9 => Some(Cfmt { n: 2, map: [0, 1, 0, 0], int: false, class: Class::DepthStencil }),
        _ => None,
    }
}

/// Bytes a pixel of `n` components of `kind` takes, and a component (for
/// packed kinds: the whole). None if they don't go together.
pub fn client_size(f: &Cfmt, kind: u32) -> Option<(usize, usize)> {
    let n = f.n;
    let each = |s: usize| Some((n * s, s));
    let pack = |want: bool, s: usize| want.then_some((s, s));
    if f.class == Class::DepthStencil {
        return match kind {
            0x84FA => Some((4, 4)),
            0x8DAD => Some((8, 4)),
            _ => None,
        };
    }
    match kind {
        0x1400 | 0x1401 => each(1),
        0x1402 | 0x1403 => each(2),
        0x140B if !f.int => each(2),
        0x1404 | 0x1405 => each(4),
        0x1406 if !f.int => each(4),
        0x8032 | 0x8362 => pack(n == 3, 1),
        0x8363 | 0x8364 => pack(n == 3, 2),
        0x8033 | 0x8034 | 0x8365 | 0x8366 => pack(n == 4, 2),
        0x8035 | 0x8036 | 0x8367 | 0x8368 => pack(n == 4, 4),
        0x8C3B | 0x8C3E => pack(n == 3 && !f.int, 4),
        _ => None,
    }
}

/// Whether type `kind` exists at all (else GL_INVALID_ENUM).
pub fn known_type(kind: u32) -> bool {
    matches!(kind, 0x1400..=0x1406 | 0x140B | 0x8032..=0x8036 | 0x8362..=0x8368 | 0x84FA | 0x8DAD | 0x8C3B | 0x8C3E)
}

/// A packed type's fields: (shift, bits), first component first.
fn fields(kind: u32) -> Option<&'static [(u32, u32)]> {
    Some(match kind {
        0x8032 => &[(5, 3), (2, 3), (0, 2)],
        0x8362 => &[(0, 3), (3, 3), (6, 2)],
        0x8363 => &[(11, 5), (5, 6), (0, 5)],
        0x8364 => &[(0, 5), (5, 6), (11, 5)],
        0x8033 => &[(12, 4), (8, 4), (4, 4), (0, 4)],
        0x8365 => &[(0, 4), (4, 4), (8, 4), (12, 4)],
        0x8034 => &[(11, 5), (6, 5), (1, 5), (0, 1)],
        0x8366 => &[(0, 5), (5, 5), (10, 5), (15, 1)],
        0x8035 => &[(24, 8), (16, 8), (8, 8), (0, 8)],
        0x8367 => &[(0, 8), (8, 8), (16, 8), (24, 8)],
        0x8036 => &[(22, 10), (12, 10), (2, 10), (0, 2)],
        0x8368 => &[(0, 10), (10, 10), (20, 10), (30, 2)],
        _ => return None,
    })
}

unsafe fn word(p: *const u8, size: usize, swap: bool) -> u32 {
    unsafe {
        match size {
            1 => *p as u32,
            2 => {
                let v = core::ptr::read_unaligned(p as *const u16);
                (if swap { v.swap_bytes() } else { v }) as u32
            }
            _ => {
                let v = core::ptr::read_unaligned(p as *const u32);
                if swap { v.swap_bytes() } else { v }
            }
        }
    }
}
unsafe fn put_word(p: *mut u8, size: usize, swap: bool, v: u32) {
    unsafe {
        match size {
            1 => *p = v as u8,
            2 => core::ptr::write_unaligned(p as *mut u16, if swap { (v as u16).swap_bytes() } else { v as u16 }),
            _ => core::ptr::write_unaligned(p as *mut u32, if swap { v.swap_bytes() } else { v }),
        }
    }
}

/// The pixel at `p` as (r, g, b, a), missing ones 0, 0, 0, 1; for depth and
/// stencil, (depth, stencil).
///
/// # Safety
/// `p` points at a pixel of that format and type (client_size checked).
pub unsafe fn read(f: &Cfmt, kind: u32, p: *const u8, swap: bool) -> [u32; 4] {
    let mut v = [0u32; 4];
    unsafe {
        if f.class == Class::DepthStencil {
            let w = word(p, 4, swap);
            return if kind == 0x84FA { [((w >> 8) as f32 / 16777215.0).to_bits(), w & 255, 0, 0] } else { [w, word(p.add(4), 4, swap) & 255, 0, 0] };
        }
        if let Some(fs) = fields(kind) {
            let size = match kind {
                0x8032 | 0x8362 => 1,
                0x8363..=0x8366 | 0x8033 | 0x8034 => 2,
                _ => 4,
            };
            let w = word(p, size, swap);
            for (o, &(s, b)) in v.iter_mut().zip(fs) {
                let m = ((1u64 << b) - 1) as u32;
                let x = w >> s & m;
                *o = if f.int { x } else { (x as f32 / m as f32).to_bits() };
            }
        } else if kind == 0x8C3B || kind == 0x8C3E {
            let w = word(p, 4, swap);
            v = load(Fmt::new(if kind == 0x8C3B { K::Rg11b10 } else { K::Rgb9e5 }, 4), &w as *const u32 as *const u8);
        } else {
            for (k, o) in v.iter_mut().enumerate().take(f.n) {
                *o = match kind {
                    0x1400 | 0x1401 => word(p.add(k), 1, false),
                    0x1402 | 0x1403 | 0x140B => word(p.add(2 * k), 2, swap),
                    _ => word(p.add(4 * k), 4, swap),
                };
                let w = *o;
                *o = match (kind, f.int) {
                    (0x1400, true) => w as i8 as i32 as u32,
                    (0x1402, true) => w as i16 as i32 as u32,
                    (_, true) => w,
                    (0x1400, _) => (w as i8 as f32 / 127.0).max(-1.0).to_bits(),
                    (0x1401, _) => (w as f32 / 255.0).to_bits(),
                    (0x1402, _) => (w as i16 as f32 / 32767.0).max(-1.0).to_bits(),
                    (0x1403, _) => (w as f32 / 65535.0).to_bits(),
                    (0x1404, _) => ((w as i32 as f64 / 2147483647.0).max(-1.0) as f32).to_bits(),
                    (0x1405, _) => ((w as f64 / 4294967295.0) as f32).to_bits(),
                    (0x140B, _) => half_to_f32(w as u16).to_bits(),
                    _ => w,
                };
            }
        }
    }
    if f.class != Class::Color {
        return [v[0], v[0], 0, 0];
    }
    let mut o = [0, 0, 0, if f.int { 1 } else { 0x3F80_0000 }];
    for k in 0..f.n {
        match f.map[k] {
            5 => o[..3].fill(v[k]),
            i => o[i as usize] = v[k],
        }
    }
    o
}

/// Write (r, g, b, a), or (depth, stencil), at `p`.
///
/// # Safety
/// As `read`.
pub unsafe fn write(f: &Cfmt, kind: u32, p: *mut u8, c: [u32; 4], swap: bool, clamp: bool) {
    let get = |k: usize| -> u32 {
        if f.class != Class::Color {
            return c[k];
        }
        match f.map[k] {
            // Luminance: the sum.
            5 if f.int => c[0].wrapping_add(c[1]).wrapping_add(c[2]),
            5 => {
                let s = f32::from_bits(c[0]) + f32::from_bits(c[1]) + f32::from_bits(c[2]);
                (if clamp { clamp01(s) } else { s }).to_bits()
            }
            i => c[i as usize],
        }
    };
    let fl = |k: usize| {
        let v = f32::from_bits(get(k));
        if clamp { clamp01(v) } else { v }
    };
    unsafe {
        if f.class == Class::DepthStencil {
            if kind == 0x84FA {
                put_word(p, 4, swap, depth24(f32::from_bits(c[0])) << 8 | c[1] & 255);
            } else {
                put_word(p, 4, swap, c[0]);
                put_word(p.add(4), 4, swap, c[1] & 255);
            }
            return;
        }
        if let Some(fs) = fields(kind) {
            let size = match kind {
                0x8032 | 0x8362 => 1,
                0x8363..=0x8366 | 0x8033 | 0x8034 => 2,
                _ => 4,
            };
            let mut w = 0;
            for (k, &(s, b)) in fs.iter().enumerate() {
                let m = ((1u64 << b) - 1) as u32;
                w |= (if f.int { get(k).min(m) } else { unorm(fl(k), m as f32) as u32 }) << s;
            }
            return put_word(p, size, swap, w);
        }
        if kind == 0x8C3B || kind == 0x8C3E {
            let mut w = 0u32;
            store(Fmt::new(if kind == 0x8C3B { K::Rg11b10 } else { K::Rgb9e5 }, 4), &mut w as *mut u32 as *mut u8, [get(0), get(1), get(2), 0], 15);
            return put_word(p, 4, swap, w);
        }
        for k in 0..f.n {
            let g = get(k);
            let (size, v) = match (kind, f.int) {
                (0x1400, true) => (1, (g as i32).clamp(-128, 127) as u32),
                (0x1401, true) => (1, g.min(255)),
                (0x1402, true) => (2, (g as i32).clamp(-32768, 32767) as u32),
                (0x1403, true) => (2, g.min(65535)),
                (_, true) => (4, g),
                (0x1400, _) => (1, snorm(fl(k), 127.0) as u32),
                (0x1401, _) => (1, unorm(fl(k), 255.0) as u32),
                (0x1402, _) => (2, snorm(fl(k), 32767.0) as u32),
                (0x1403, _) => (2, unorm(fl(k), 65535.0) as u32),
                (0x1404, _) => (4, (fl(k).clamp(-1.0, 1.0) as f64 * 2147483647.0) as i32 as u32),
                (0x1405, _) => (4, (clamp01(fl(k)) as f64 * 4294967295.0 + 0.5) as u32),
                (0x140B, _) => (2, f32_to_half(fl(k)) as u32),
                _ => (4, fl(k).to_bits()),
            };
            put_word(p.add(k * size), size, swap, v);
        }
    }
}

/// Where pixels of a client image are: the first one's offset, and the
/// distances between rows and images.
pub fn client_layout(st: &PixelStore, w: usize, h: usize, px: usize, comp: usize, volume: bool) -> (usize, usize, usize) {
    let len = if st.row_length > 0 { st.row_length as usize } else { w };
    let a = st.align as usize;
    // (Components as big as the alignment or bigger pack closely.)
    let row = if comp >= a { len * px } else { (len * px).div_ceil(a) * a };
    let ih = if volume && st.image_height > 0 { st.image_height as usize } else { h };
    let img = row * ih;
    let skip = st.skip_pixels as usize * px + st.skip_rows as usize * row + if volume { st.skip_images as usize * img } else { 0 };
    (skip, row, img)
}

/// Bytes a client image reaches to, for checking against a buffer's size.
pub fn client_extent(st: &PixelStore, w: usize, h: usize, d: usize, px: usize, comp: usize) -> usize {
    if w == 0 || h == 0 || d == 0 {
        return 0;
    }
    let (skip, row, img) = client_layout(st, w, h, px, comp, d > 1);
    skip + (d - 1) * img + (h - 1) * row + w * px
}

/// A client image as rows of (r, g, b, a) in the way `load` gives texels.
///
/// # Safety
/// `p` points at the whole image as `st` lays it out.
pub unsafe fn unpack(st: &PixelStore, w: usize, h: usize, d: usize, volume: bool, f: &Cfmt, kind: u32, p: *const u8, mut out: impl FnMut(usize, usize, usize, [u32; 4])) {
    let Some((px, comp)) = client_size(f, kind) else { return };
    let (skip, row, img) = client_layout(st, w, h, px, comp, volume);
    for z in 0..d {
        for y in 0..h {
            for x in 0..w {
                let v = unsafe { read(f, kind, p.add(skip + z * img + y * row + x * px), st.swap_bytes) };
                out(x, y, z, v);
            }
        }
    }
}

#[allow(dead_code)]
pub fn all() -> Vec<u32> {
    FORMATS.iter().map(|f| f.id).collect()
}
