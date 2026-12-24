//! The window's buffers in this DLL's memory (WIN32_DESIGN.md G6). A
//! context starts with them in the kernel, where GL 1.1's drawing goes;
//! the first draw that needs the shader engine moves them here, and they
//! stay. GL 1.1's drawing then runs on the same rasterizer (raster3d.rs,
//! included in the DLL by gfx3d) on the pool's threads, so it draws exactly
//! what the kernel would.

use alloc::sync::Arc;
use alloc::vec;
use alloc::vec::Vec;

use gfx3d::raster3d::{self as k, Buffers, Group, Pass, Texture, Tri};

use crate::dllrt::Lock;
use crate::fmt::{Base, Fmt, K};
use crate::pool;
use crate::rast::Surf;
use crate::*;

pub struct Win {
    pub w: i32,
    pub h: i32,
    /// The colours have alpha.
    pub alpha: bool,
    /// Top row first: 0x00RRGGBB (0xAARRGGBB), 24-bit depth, stencil.
    pub color: Vec<u32>,
    pub depth: Vec<u32>,
    pub stencil: Vec<u8>,
}

/// Textures of GL 1.1's drawing path kept here: their handles have `HERE`.
static TEXTURES: Lock<Vec<Option<Arc<Texture>>>> = Lock::new(Vec::new());
const HERE: u64 = 1 << 62;

pub fn is_here(h: u64) -> bool {
    h & HERE != 0
}

pub fn close(h: u64) {
    let t = TEXTURES.lock().get_mut((h & !HERE) as usize).and_then(|t| t.take());
    drop(t);
}

/// Make or replace a texture; its handle.
fn upload(h: u64, a: &TexArgs) -> u64 {
    let texels = unsafe { core::slice::from_raw_parts(a.texels as *const u32, k::texel_count(a)) }.to_vec();
    let t = Arc::new(k::texture(a, texels));
    let mut l = TEXTURES.lock();
    if h != 0 {
        l[(h & !HERE) as usize] = Some(t);
        return h;
    }
    let i = l.iter().position(|t| t.is_none()).unwrap_or(l.len());
    if i == l.len() {
        l.push(None);
    }
    l[i] = Some(t);
    i as u64 | HERE
}

impl Win {
    pub fn new(w: i32, h: i32, alpha: bool) -> Win {
        let n = w as usize * h as usize;
        Win { w, h, alpha, color: vec![0; n], depth: vec![0xFF_FFFF; n], stencil: vec![0; n] }
    }

    fn surf(&mut self, k: K) -> Surf {
        let (w, h) = (self.w as usize, self.h as usize);
        let last = (h - 1) * w;
        let (p, f, base) = match k {
            K::D24 => (unsafe { self.depth.as_mut_ptr().add(last) } as *mut u8, Fmt::new(K::D24, 1), Base::Depth),
            K::Stencil => (unsafe { self.stencil.as_mut_ptr().add(last) }, Fmt::new(K::Stencil, 1), Base::Stencil),
            _ => (unsafe { self.color.as_mut_ptr().add(last) } as *mut u8, Fmt::new(k, 4), if k == K::Bgra { Base::Rgba } else { Base::Rgb }),
        };
        Surf { p, row: -((w * f.size()) as isize), layer: 0, layers: 1, f, base, w: self.w, h: self.h, samples: 1, srgb: false, cube: None }
    }
    /// Colour, depth, stencil.
    pub fn surfaces(&mut self) -> [Surf; 3] {
        [self.surf(if self.alpha { K::Bgra } else { K::Bgrx }), self.surf(K::D24), self.surf(K::Stencil)]
    }

    /// What VEIL_GPU3D does to a target.
    unsafe fn op(&mut self, op: u64, b: u64) {
        let (w, h) = (self.w as usize, self.h as usize);
        let buf = Buffers { color: self.color.as_mut_ptr(), depth: self.depth.as_mut_ptr(), stencil: self.stencil.as_mut_ptr(), w, h, dw: w, dh: h };
        match op {
            1 => k::clear(buf, unsafe { &*(b as *const ClearArgs) }),
            2 => {
                let d = unsafe { &*(b as *const DrawArgs) };
                let groups = unsafe { core::slice::from_raw_parts(d.groups as *const Group, d.group_count as usize) };
                let tris = unsafe { core::slice::from_raw_parts(d.tris as *const Tri, d.tri_count as usize) };
                let texs: Vec<[Option<Arc<Texture>>; k::SAMPLERS]> = {
                    let l = TEXTURES.lock();
                    groups.iter().map(|g| core::array::from_fn(|i| if is_here(g.samplers[i].texture) { l.get((g.samplers[i].texture & !HERE) as usize).cloned().flatten() } else { None })).collect()
                };
                let passes: Vec<Pass> = groups.iter().zip(&texs).map(|(g, t)| Pass { g: *g, tex: core::array::from_fn(|i| t[i].as_deref()), ps: None, attrs: &[] }).collect();
                const BAND: usize = 32;
                let band = |i: usize, _: usize| k::render_band(buf, tris, &passes, (i * BAND) as i32, ((i + 1) * BAND).min(h) as i32);
                pool::run(h.div_ceil(BAND), &band);
            }
            3 => {
                let r = unsafe { &*(b as *const ReadArgs) };
                for row in 0..r.h {
                    let y = r.y + row;
                    if y < 0 || y >= self.h {
                        continue;
                    }
                    let (a, z) = (r.x.max(0), (r.x + r.w).min(self.w));
                    if a < z {
                        let from = &self.color[y as usize * w + a as usize..][..(z - a) as usize];
                        let to = ((r.dst as i64 + row as i64 * r.stride) as *mut u32).wrapping_add((a - r.x) as usize);
                        unsafe { core::ptr::copy_nonoverlapping(from.as_ptr(), to, from.len()) };
                    }
                }
            }
            _ => {
                let pa = unsafe { &*(b as *const PixelArgs) };
                let n = pa.w as usize;
                let mut vals = vec![0u32; n * pa.h as usize];
                let row = |r: usize| (pa.ptr as i64 + r as i64 * pa.stride) as *mut u32;
                if op == 5 {
                    (0..pa.h as usize).for_each(|r| unsafe { core::ptr::copy_nonoverlapping(row(r), vals.as_mut_ptr().add(r * n), n) });
                    k::write_pixels(buf, pa, &vals);
                } else {
                    k::read_pixels(buf, pa, &mut vals);
                    (0..pa.h as usize).for_each(|r| unsafe { core::ptr::copy_nonoverlapping(vals.as_ptr().add(r * n), row(r), n) });
                }
            }
        }
    }
}

impl Ctx {
    /// VEIL_GPU3D `op` on the window's buffers, wherever they are.
    pub(crate) fn gpu<T>(&mut self, op: u64, args: &T) {
        let a = args as *const T as u64;
        match &mut self.x.win {
            Some(w) => unsafe { w.op(op, a) },
            None => unsafe {
                VeilGpu3d(op, self.target, a, 0);
            },
        }
    }

    /// Make a texture for GL 1.1's drawing, or replace `h`; 0 if it can't.
    pub(crate) fn upload(&mut self, h: u64, a: &TexArgs) -> u64 {
        // One made for the other place is of no use.
        let here = self.x.win.is_some();
        let h = if h != 0 && is_here(h) != here {
            unsafe { NtClose(h) };
            0
        } else {
            h
        };
        if here {
            return upload(h, a);
        }
        let mut o = h;
        let r = unsafe { VeilGpu3d(4, h, a as *const _ as u64, &mut o as *mut u64 as u64) };
        if r == 0 { o } else { h }
    }

    /// Bring the window's buffers here.
    pub(crate) fn migrate(&mut self) {
        if self.x.win.is_some() {
            return;
        }
        self.flush();
        let mut w = Win::new(self.w, self.h, self.x.alpha);
        let r = ReadArgs { x: 0, y: 0, w: self.w, h: self.h, dst: w.color.as_mut_ptr() as u64, stride: self.w as i64 * 4 };
        let px = |which: u32, p: *mut u32| PixelArgs { x: 0, y: 0, w: self.w, h: self.h, ptr: p as u64, stride: self.w as i64 * 4, which, mask: 0, scissor: [0; 4] };
        let mut st = vec![0u32; w.stencil.len()];
        unsafe {
            VeilGpu3d(3, self.target, &r as *const _ as u64, 0);
            VeilGpu3d(6, self.target, &px(1, w.depth.as_mut_ptr()) as *const _ as u64, 0);
            VeilGpu3d(6, self.target, &px(2, st.as_mut_ptr()) as *const _ as u64, 0);
            NtClose(self.target);
        }
        w.stencil.iter_mut().zip(&st).for_each(|(a, b)| *a = *b as u8);
        self.target = 0;
        self.x.win = Some(w);
    }
}
