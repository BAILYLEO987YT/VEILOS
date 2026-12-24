//! Drawing with the shader engine (WIN32_DESIGN.md G6): fetching vertices,
//! running vertex and geometry shaders, transform feedback, clipping,
//! culling and setting primitives up for rast.rs.

use alloc::sync::Arc;
use alloc::vec;
use alloc::vec::Vec;
use core::cell::UnsafeCell;

use crate::fmt::half_to_f32;
use crate::glsl::ast::Interp;
use crate::glsl::ir::{Lane, W, ZERO};
use crate::glsl::link::{Link, Program, Unit};
use crate::glsl::vm::{self, Emitter, Env};
use crate::pool;
use crate::rast::{self, Kind, Prim, Raster, Src, Vary, SUB};
use crate::sample::{Units, View};

/// A program with everything a draw needs of it.
pub struct Run {
    pub p: Arc<Program>,
    pub vals: Vec<u32>,
    /// Each uniform block's bytes.
    pub blocks: Vec<(usize, usize)>,
}

impl Run {
    /// The registers a stage starts with, and their values.
    pub fn splat(&self, u: &Unit) -> Vec<(u16, u32)> {
        let mut v: Vec<(u16, u32)> = u.consts.clone();
        v.extend(u.uniforms.iter().map(|&(r, o)| (r, self.vals.get(o as usize).copied().unwrap_or(0))));
        v.extend(u.ubos.iter().map(|&(r, b, o, boolean)| {
            let (p, len) = self.blocks.get(b as usize).copied().unwrap_or((0, 0));
            let x = if o as usize + 4 <= len { unsafe { core::ptr::read_unaligned((p + o as usize) as *const u32) } } else { 0 };
            (r, if boolean { if x != 0 { !0 } else { 0 } } else { x })
        }));
        v
    }
}

/// An attribute's memory, or its one value.
#[derive(Clone, Copy, Debug)]
pub struct Fetch {
    pub base: usize,
    /// Bytes from `base` that may be read.
    pub len: usize,
    pub stride: usize,
    pub size: usize,
    pub kind: u32,
    pub norm: bool,
    pub int: bool,
    pub bgra: bool,
    pub divisor: u32,
    /// Without an array: the current value.
    pub value: [u32; 4],
}

impl Fetch {
    pub const fn value(v: [u32; 4]) -> Fetch {
        Fetch { base: 0, len: 0, stride: 0, size: 0, kind: 0, norm: false, int: false, bgra: false, divisor: 0, value: v }
    }

    pub fn elem(kind: u32, size: usize) -> usize {
        match kind {
            0x1400 | 0x1401 => size,
            0x1402 | 0x1403 | 0x140B => 2 * size,
            0x140A => 8 * size,
            0x8368 | 0x8D9F => 4,
            _ => 4 * size,
        }
    }

    #[inline(always)]
    pub fn get(&self, i: usize) -> [u32; 4] {
        if self.base == 0 {
            return self.value;
        }
        let one = if self.int { 1 } else { 0x3F80_0000 };
        let mut o = [0, 0, 0, one];
        let at = i.wrapping_mul(self.stride);
        if at.checked_add(Self::elem(self.kind, self.size)).is_none_or(|e| e > self.len) {
            return o;
        }
        let p = (self.base + at) as *const u8;
        unsafe {
            if self.kind == 0x1406 && !self.int {
                for (k, o) in o.iter_mut().enumerate().take(self.size) {
                    *o = core::ptr::read_unaligned((p as *const u32).add(k));
                }
                return o;
            }
            if self.kind == 0x8368 || self.kind == 0x8D9F {
                // Packed 2:10:10:10, signed or not.
                let w = core::ptr::read_unaligned(p as *const u32);
                for (k, o) in o.iter_mut().enumerate() {
                    let (s, b) = [(0, 10), (10, 10), (20, 10), (30, 2)][k];
                    let u = w >> s & ((1 << b) - 1);
                    let v = if self.kind == 0x8D9F {
                        let i = ((u << (32 - b)) as i32 >> (32 - b)) as f32;
                        // (2 c + 1) / (2^b - 1), as GL 3.3 has it.
                        if self.norm { (2.0 * i + 1.0) / ((1u32 << b) - 1) as f32 } else { i }
                    } else if self.norm {
                        u as f32 / ((1u32 << b) - 1) as f32
                    } else {
                        u as f32
                    };
                    *o = v.to_bits();
                }
                if self.bgra {
                    o.swap(0, 2);
                }
                return o;
            }
            for k in 0..self.size {
                let (i, max): (f64, f64) = match self.kind {
                    0x1400 => (*(p as *const i8).add(k) as f64, 255.0),
                    0x1401 => (*p.add(k) as f64, 255.0),
                    0x1402 => (core::ptr::read_unaligned((p as *const i16).add(k)) as f64, 65535.0),
                    0x1403 => (core::ptr::read_unaligned((p as *const u16).add(k)) as f64, 65535.0),
                    0x1404 => (core::ptr::read_unaligned((p as *const i32).add(k)) as f64, 4294967295.0),
                    0x1405 => (core::ptr::read_unaligned((p as *const u32).add(k)) as f64, 4294967295.0),
                    0x140A => (core::ptr::read_unaligned((p as *const f64).add(k)), 0.0),
                    0x140B => (half_to_f32(core::ptr::read_unaligned((p as *const u16).add(k))) as f64, 0.0),
                    _ => (core::ptr::read_unaligned((p as *const f32).add(k)) as f64, 0.0),
                };
                o[k] = if self.int {
                    i as i64 as u32
                } else if self.norm && max > 0.0 {
                    let signed = matches!(self.kind, 0x1400 | 0x1402 | 0x1404);
                    ((if signed { (2.0 * i + 1.0) / max } else { i / max }) as f32).to_bits()
                } else {
                    (i as f32).to_bits()
                };
            }
        }
        if self.bgra {
            o.swap(0, 2);
        }
        o
    }
}

/// What the last stage before the rasterizer keeps of each vertex.
#[derive(Default, Clone)]
pub struct Rec {
    pub regs: Vec<u16>,
    psize: Option<usize>,
    layer: Option<usize>,
    prim_id: Option<usize>,
    clip: Vec<usize>,
    clip_vertex: Option<usize>,
    /// Front and back.
    vary: Vec<(usize, usize)>,
    /// Transform feedback: a slot a scalar (none: 0).
    fb: Vec<Option<usize>>,
}

impl Rec {
    fn slot(&mut self, r: u16) -> usize {
        // The position's four stay in front.
        match self.regs.iter().skip(4).position(|&x| x == r) {
            Some(i) => i + 4,
            None => {
                self.regs.push(r);
                self.regs.len() - 1
            }
        }
    }

    pub fn new(u: &Unit, links: &[Link], feedback: &[u16], prim_id_reg: bool) -> Rec {
        let mut r = Rec::default();
        let p = u.builtin("gl_Position");
        for k in 0..4 {
            r.regs.push(p.map_or(u16::MAX, |p| p + k));
        }
        r.psize = u.builtin("gl_PointSize").map(|x| r.slot(x));
        r.layer = u.builtin("gl_Layer").map(|x| r.slot(x));
        if prim_id_reg {
            r.prim_id = u.builtin("gl_PrimitiveID").map(|x| r.slot(x));
        }
        if let Some(g) = u.c.globals.iter().find(|g| &*g.name == "gl_ClipDistance" && g.builtin) {
            if let Some(b) = g.base {
                r.clip = (0..g.ty.size() as u16).map(|k| r.slot(b + k)).collect();
            }
        }
        if let Some(b) = u.builtin("gl_ClipVertex") {
            r.clip_vertex = Some(r.regs.len());
            r.regs.extend((0..4).map(|k| b + k));
        }
        r.vary = links.iter().map(|l| (r.slot(l.from), r.slot(l.back))).collect();
        r.fb = feedback.iter().map(|&x| (x != u16::MAX).then(|| r.slot(x))).collect();
        r
    }
}

/// The primitives to draw, as vertex numbers.
#[derive(Clone, Copy)]
pub struct P {
    pub v: [u32; 3],
    pub n: u8,
    /// Triangles: which sides are the polygon's own.
    pub edges: u8,
    /// The vertex whose flat values count.
    pub pv: u32,
    pub id: u32,
}

/// Cut a draw's vertices into primitives: `n` vertices numbered from
/// `base`. `out` for what the rasterizer draws; `adj` instead for a
/// geometry shader's input with its neighbours.
pub fn assemble(mode: u32, base: u32, n: u32, first_provokes: bool, id: &mut u32, out: &mut Vec<P>) {
    let mut push = |v: [u32; 3], n: u8, edges: u8, pv: u32, step: bool| {
        out.push(P { v: v.map(|x| base + x), n, edges, pv: base + pv, id: *id });
        if step {
            *id += 1;
        }
    };
    let f = first_provokes;
    match mode {
        0 => (0..n).for_each(|i| push([i; 3], 1, 0, i, true)),
        1 => (0..n / 2).for_each(|i| push([2 * i, 2 * i + 1, 0], 2, 0, if f { 2 * i } else { 2 * i + 1 }, true)),
        2 | 3 => {
            for i in 1..n {
                push([i - 1, i, 0], 2, 0, if f { i - 1 } else { i }, true);
            }
            if mode == 2 && n >= 2 {
                push([n - 1, 0, 0], 2, 0, if f { n - 1 } else { 0 }, true);
            }
        }
        4 => (0..n / 3).for_each(|i| push([3 * i, 3 * i + 1, 3 * i + 2], 3, 7, if f { 3 * i } else { 3 * i + 2 }, true)),
        5 => {
            for i in 2..n {
                let v = if i % 2 == 0 { [i - 2, i - 1, i] } else { [i - 1, i - 2, i] };
                push(v, 3, 7, if f { i - 2 } else { i }, true);
            }
        }
        6 => {
            for i in 2..n {
                push([0, i - 1, i], 3, 7, if f { i - 1 } else { i }, true);
            }
        }
        7 => {
            for q in 0..n / 4 {
                let b = q * 4;
                let pv = if f { b } else { b + 3 };
                push([b, b + 1, b + 2], 3, 0b011, pv, false);
                push([b, b + 2, b + 3], 3, 0b110, pv, true);
            }
        }
        8 => {
            for q in 0..(n / 2).saturating_sub(1) {
                let b = q * 2;
                let pv = if f { b } else { b + 3 };
                push([b, b + 1, b + 3], 3, 0b011, pv, false);
                push([b, b + 3, b + 2], 3, 0b110, pv, true);
            }
        }
        9 => {
            for i in 2..n {
                let e = (i == 2) as u8 | 0b010 | ((i == n - 1) as u8) << 2;
                push([0, i - 1, i], 3, e, 0, i == n - 1);
            }
        }
        // With adjacency, the neighbours dropped.
        10 => (0..n / 4).for_each(|i| push([4 * i + 1, 4 * i + 2, 0], 2, 0, if f { 4 * i + 1 } else { 4 * i + 2 }, true)),
        11 => (0..n.saturating_sub(3)).for_each(|i| push([i + 1, i + 2, 0], 2, 0, if f { i + 1 } else { i + 2 }, true)),
        12 => (0..n / 6).for_each(|i| push([6 * i, 6 * i + 2, 6 * i + 4], 3, 7, if f { 6 * i } else { 6 * i + 4 }, true)),
        13 => {
            for i in 0..(n / 2).saturating_sub(2) {
                let b = i * 2;
                let v = if i % 2 == 0 { [b, b + 2, b + 4] } else { [b + 2, b, b + 4] };
                push(v, 3, 7, if f { b } else { b + 4 }, true);
            }
        }
        _ => {}
    }
}

/// The input primitives of a geometry shader: `size` vertices each.
fn gs_input(mode: u32, base: u32, n: u32, out: &mut Vec<[u32; 6]>) {
    let mut push = |v: &[u32]| {
        let mut a = [0; 6];
        for (a, v) in a.iter_mut().zip(v) {
            *a = base + v;
        }
        out.push(a);
    };
    match mode {
        10 => (0..n / 4).for_each(|i| push(&[4 * i, 4 * i + 1, 4 * i + 2, 4 * i + 3])),
        11 => (0..n.saturating_sub(3)).for_each(|i| push(&[i, i + 1, i + 2, i + 3])),
        12 => (0..n / 6).for_each(|i| push(&[6 * i, 6 * i + 1, 6 * i + 2, 6 * i + 3, 6 * i + 4, 6 * i + 5])),
        13 => {
            // GL 3.3's table 2.4.
            let k = (n / 2).saturating_sub(2);
            for i in 0..k {
                let b = 2 * i;
                let last = i + 1 == k;
                let v = if k == 1 {
                    [0, 1, 2, 5, 4, 3]
                } else if i == 0 {
                    [0, 1, 2, 6, 4, 3]
                } else if i % 2 == 0 {
                    [b, b - 2, b + 2, if last { b + 5 } else { b + 6 }, b + 4, b + 3]
                } else {
                    [b + 2, b - 2, b, b + 3, b + 4, if last { b + 5 } else { b + 6 }]
                };
                push(&v);
            }
        }
        _ => {
            let mut p = Vec::new();
            let mut id = 0;
            assemble(mode, 0, n, false, &mut id, &mut p);
            p.iter().for_each(|p| push(&p.v[..p.n as usize]));
        }
    }
}

/// Everything about a draw besides its vertices.
pub struct Job<'a> {
    pub run: &'a Run,
    pub fetch: &'a [(u16, u8, Fetch)],
    pub vertex_id: Option<u16>,
    pub instance_id: Option<u16>,
    pub views: &'a [Option<View>],
    pub mode: u32,
    pub first_provokes: bool,
    pub setup: Setup<'a>,
    pub fb: Option<Feedback<'a>>,
    /// Primitives a geometry shader (or assembly) made, and written by
    /// transform feedback.
    pub generated: u64,
    pub written: u64,
}

/// Transform feedback's buffers: (address, bytes free, bytes a vertex).
pub struct Feedback<'a> {
    pub bufs: Vec<(usize, usize, usize)>,
    /// For each captured scalar: its buffer, and place in the vertex.
    pub place: &'a [(usize, usize)],
}

/// The state primitive setup needs.
pub struct Setup<'a> {
    pub raster: Option<Raster<'a>>,
    pub viewport: [f64; 4],
    pub depth_range: [f64; 2],
    pub depth_clamp: bool,
    pub clip_on: u32,
    pub clip_planes: [[f32; 4]; 8],
    pub cull: Option<u32>,
    pub front_ccw: bool,
    pub polygon_mode: [u32; 2],
    pub offset: [f64; 2],
    pub offset_on: [bool; 3],
    pub line_width: f32,
    /// Lines come from strips: the stipple goes on from one to the next.
    pub strips: bool,
    pub point_size: f32,
    pub point_range: [f32; 2],
    pub program_size: bool,
    pub two_side: bool,
    pub sprite: bool,
    pub sprite_lower: bool,
    pub interp: Vec<Interp>,
}

struct Vecs(Vec<UnsafeCell<Vec<Lane>>>);
unsafe impl Sync for Vecs {}
impl Vecs {
    fn new() -> Vecs {
        Vecs((0..pool::MAX).map(|_| UnsafeCell::new(Vec::new())).collect())
    }
    /// Worker `w`'s registers, holding a stage's constants.
    #[allow(clippy::mut_from_ref)]
    fn get(&self, w: usize, u: &Unit, splat: &[(u16, u32)]) -> &mut Vec<Lane> {
        let r = unsafe { &mut *self.0[w].get() };
        if r.is_empty() {
            r.resize(u.code.nregs + 1, ZERO);
            for &(i, v) in splat {
                r[i as usize] = Lane([v; W]);
            }
        }
        r
    }
}

struct Out(*mut u32);
unsafe impl Sync for Out {}

impl Job<'_> {
    /// Run the vertex shader for each (vertex, instance); `rec.regs.len()`
    /// values each.
    fn shade(&self, verts: &[(u32, u32)], rec: &Rec) -> Vec<u32> {
        let vs = self.run.p.vs.as_ref().unwrap();
        let n = rec.regs.len();
        let mut out = vec![0u32; verts.len() * n];
        let splat = self.run.splat(vs);
        let regs = Vecs::new();
        let units = Units { v: self.views };
        let o = Out(out.as_mut_ptr());
        let o = &o;
        const TASK: usize = 16 * W;
        let f = |t: usize, w: usize| {
            let r = regs.get(w, vs, &splat);
            for (b, part) in verts[t * TASK..((t + 1) * TASK).min(verts.len())].chunks(W).enumerate() {
                for &z in &vs.zeroed {
                    r[z as usize] = ZERO;
                }
                for &(reg, comps, ref f) in self.fetch {
                    for (l, &(v, inst)) in part.iter().enumerate() {
                        let i = if f.divisor == 0 { v } else { inst / f.divisor };
                        let x = f.get(i as usize);
                        for k in 0..comps as usize {
                            r[reg as usize + k].0[l] = x[k];
                        }
                    }
                }
                if let Some(i) = self.vertex_id {
                    part.iter().enumerate().for_each(|(l, v)| r[i as usize].0[l] = v.0);
                }
                if let Some(i) = self.instance_id {
                    part.iter().enumerate().for_each(|(l, v)| r[i as usize].0[l] = v.1);
                }
                let mut env = Env { ubo: &self.run.blocks, tex: Some(&units), emit: None };
                vm::run(&vs.code, r, ((1u64 << part.len()) - 1) as u32, &mut env);
                let at = t * TASK + b * W;
                for (k, &g) in rec.regs.iter().enumerate() {
                    if g == u16::MAX {
                        continue;
                    }
                    for l in 0..part.len() {
                        unsafe { *o.0.add((at + l) * n + k) = r[g as usize].0[l] };
                    }
                }
            }
        };
        pool::run(verts.len().div_ceil(TASK), &f);
        out
    }

    /// Draw vertices `verts` (vertex, instance), cut into runs of (first in
    /// `list`, count): `list` numbers them, `ids` each run's first
    /// primitive number is 0.
    pub fn draw(&mut self, verts: &[(u32, u32)], list: &[u32], runs: &[(u32, u32, bool)]) {
        let p = self.run.p.clone();
        let fb: Vec<u16> = if self.fb.is_some() { p.feedback.iter().flat_map(|f| f.3.iter().copied()).collect() } else { Vec::new() };
        let mut prims: Vec<P> = Vec::new();
        let (data, rec);
        if let Some(gs) = &p.gs {
            let mut r = Rec::default();
            // (The geometry shader's inputs needn't start with a position.)
            r.regs = vec![u16::MAX; 4];
            let links: Vec<(usize, u16, u16)> = p.vs_gs.iter().map(|l| (r.slot(l.from), l.to, l.back)).collect();
            let vout = self.shade(verts, &r);
            let mut input: Vec<([u32; 6], u32)> = Vec::new();
            let mut id = 0;
            for &(first, count, start) in runs {
                if start {
                    id = 0;
                }
                let mut v = Vec::new();
                gs_input(self.mode, first, count, &mut v);
                for x in v {
                    input.push((x.map(|i| list.get(i as usize).copied().unwrap_or(0)), id));
                    id += 1;
                }
            }
            rec = Rec::new(gs, &p.to_fs, &fb, true);
            data = self.geometry(gs, &links, &vout, r.regs.len(), &input, &rec, &mut prims);
        } else {
            let Some(vs) = &p.vs else { return };
            rec = Rec::new(vs, &p.to_fs, &fb, false);
            data = self.shade(verts, &rec);
            let mut id = 0;
            for &(first, count, start) in runs {
                if start {
                    id = 0;
                }
                assemble(self.mode, first, count, self.first_provokes, &mut id, &mut prims);
            }
            for x in prims.iter_mut() {
                x.v = x.v.map(|i| list.get(i as usize).copied().unwrap_or(0));
                x.pv = list.get(x.pv as usize).copied().unwrap_or(0);
            }
            self.generated += prims.len() as u64;
        }
        if prims.is_empty() {
            return;
        }
        self.capture(&data, &rec, &prims);
        if self.setup.raster.is_none() {
            return;
        }
        self.setup.go(&data, &rec, &prims);
    }

    fn geometry(&mut self, gs: &Unit, links: &[(usize, u16, u16)], vout: &[u32], vn: usize, input: &[([u32; 6], u32)], rec: &Rec, prims: &mut Vec<P>) -> Vec<u32> {
        struct Collect<'a> {
            rec: &'a Rec,
            max: u32,
            /// Each lane's vertices, and the lengths of its strips.
            v: [Vec<u32>; W],
            n: [u32; W],
            cuts: [Vec<u32>; W],
        }
        impl Emitter for Collect<'_> {
            fn emit(&mut self, r: &[Lane], mask: u32) {
                for l in (0..W).filter(|l| mask >> l & 1 != 0) {
                    if self.n[l] >= self.max {
                        continue;
                    }
                    self.n[l] += 1;
                    self.v[l].extend(self.rec.regs.iter().map(|&g| if g == u16::MAX { 0 } else { r[g as usize].0[l] }));
                }
            }
            fn end(&mut self, mask: u32) {
                for l in (0..W).filter(|l| mask >> l & 1 != 0) {
                    self.cuts[l].push(self.n[l]);
                }
            }
        }
        let splat = self.run.splat(gs);
        let regs = Vecs::new();
        let units = Units { v: self.views };
        let nv = match gs.c.gs.input {
            Some(0) => 1,
            Some(1) => 2,
            Some(4) => 3,
            Some(10) => 4,
            _ => 6,
        };
        let max = gs.c.gs.max_vertices.unwrap_or(0);
        let pid = gs.builtin("gl_PrimitiveIDIn");
        let tasks = input.len().div_ceil(W);
        type R = (Vec<u32>, Vec<(u32, u32)>);
        struct Res(Vec<UnsafeCell<R>>);
        unsafe impl Sync for Res {}
        let res = Res((0..tasks).map(|_| UnsafeCell::new((Vec::new(), Vec::new()))).collect());
        let res = &res;
        let blocks = &self.run.blocks;
        let n = rec.regs.len();
        let f = |t: usize, w: usize| {
            let r = regs.get(w, gs, &splat);
            let part = &input[t * W..((t + 1) * W).min(input.len())];
            for &z in &gs.zeroed {
                r[z as usize] = ZERO;
            }
            for (l, (v, id)) in part.iter().enumerate() {
                for &(slot, to, step) in links {
                    for k in 0..nv {
                        r[to as usize + k * step as usize].0[l] = vout.get(v[k] as usize * vn + slot).copied().unwrap_or(0);
                    }
                }
                if let Some(p) = pid {
                    r[p as usize].0[l] = *id;
                }
            }
            let mut c = Collect { rec, max, v: Default::default(), n: [0; W], cuts: Default::default() };
            let mut env = Env { ubo: blocks, tex: Some(&units), emit: Some(&mut c) };
            vm::run(&gs.code, r, ((1u64 << part.len()) - 1) as u32, &mut env);
            let o = unsafe { &mut *res.0[t].get() };
            for l in 0..part.len() {
                let base = (o.0.len() / n) as u32;
                o.0.append(&mut c.v[l]);
                let mut from = 0;
                c.cuts[l].push(c.n[l]);
                for &to in &c.cuts[l] {
                    if to > from {
                        o.1.push((base + from, to - from));
                    }
                    from = to;
                }
            }
        };
        pool::run(tasks, &f);
        let mode = gs.c.gs.output.unwrap_or(0);
        let mut data = Vec::new();
        for r in &res.0 {
            let (v, strips) = unsafe { &*r.get() };
            let base = (data.len() / n) as u32;
            data.extend_from_slice(v);
            for &(first, count) in strips {
                let mut id = 0;
                assemble(mode, base + first, count, self.first_provokes, &mut id, prims);
            }
        }
        self.generated += prims.len() as u64;
        // gl_PrimitiveID as the shader set it.
        if let Some(s) = rec.prim_id {
            prims.iter_mut().for_each(|p| p.id = data[p.pv as usize * n + s]);
        }
        data
    }

    fn capture(&mut self, data: &[u32], rec: &Rec, prims: &[P]) {
        let Some(fb) = &mut self.fb else { return };
        let n = rec.regs.len();
        for p in prims {
            let k = p.n as usize;
            // A primitive is written whole or not at all.
            if fb.bufs.iter().any(|b| b.2 * k > b.1) {
                break;
            }
            for &v in &p.v[..k] {
                for (slot, &(b, at)) in rec.fb.iter().zip(fb.place) {
                    let x = slot.map_or(0, |s| data[v as usize * n + s]);
                    unsafe { core::ptr::write_unaligned((fb.bufs[b].0 + at) as *mut u32, x) };
                }
                for b in fb.bufs.iter_mut() {
                    b.0 += b.2;
                    b.1 -= b.2;
                }
            }
            self.written += 1;
        }
    }
}

type Vx = Vec<f32>;

/// A vertex in the window: x, y in 1/256 pixel, depth, 1/w.
#[derive(Clone, Copy)]
struct Win {
    x: i64,
    y: i64,
    z: f64,
    w: f32,
}

struct Sink {
    prims: Vec<Prim>,
    planes: Vec<[f32; 3]>,
}

/// Pixels along a line.
fn steps(a: &Win, b: &Win) -> i64 {
    ((b.x - a.x).abs().max((b.y - a.y).abs()) + 128) / 256
}

impl Setup<'_> {
    fn go(&self, data: &[u32], rec: &Rec, prims: &[P]) {
        let r = self.raster.as_ref().unwrap();
        const TASK: usize = 512;
        let tasks = prims.len().div_ceil(TASK);
        let phases = self.phases(data, rec, prims);
        struct Res(Vec<UnsafeCell<Sink>>);
        unsafe impl Sync for Res {}
        // A part at a time, so memory stays bounded.
        for (base, part) in prims.chunks(TASK * 128).enumerate().map(|(i, p)| (i * TASK * 128, p)) {
            let tasks = tasks.min(part.len().div_ceil(TASK));
            let res = Res((0..tasks).map(|_| UnsafeCell::new(Sink { prims: Vec::new(), planes: Vec::new() })).collect());
            let res = &res;
            pool::run(tasks, &|t, _| {
                let s = unsafe { &mut *res.0[t].get() };
                for (i, p) in part.iter().enumerate().take((t + 1) * TASK).skip(t * TASK) {
                    self.prim(data, rec, p, phases.get(base + i).copied().unwrap_or(0), s);
                }
            });
            let mut all = Sink { prims: Vec::new(), planes: Vec::new() };
            for s in &res.0 {
                let s = unsafe { &mut *s.get() };
                let at = all.planes.len() as u32;
                if all.prims.is_empty() {
                    core::mem::swap(&mut all, s);
                } else {
                    all.planes.append(&mut s.planes);
                    all.prims.extend(s.prims.iter().map(|p| Prim { planes: p.planes + at, ..*p }));
                }
            }
            rast::draw(r, &all.prims, &all.planes);
        }
    }

    /// Where the line stipple is at each line's start, if there is one: it
    /// counts the pixels drawn since the strip's start.
    fn phases(&self, data: &[u32], rec: &Rec, prims: &[P]) -> Vec<i64> {
        if self.raster.as_ref().is_none_or(|r| r.dash.is_none()) || prims[0].n == 1 {
            return Vec::new();
        }
        let n = rec.regs.len();
        if prims[0].n == 3 {
            if !self.polygon_mode.contains(&0x1B01) {
                return Vec::new();
            }
            // Outlines: on through the triangles a polygon was cut into.
            let mut at = 0;
            return prims.iter().map(|p| {
                if p.edges & 1 != 0 {
                    at = 0;
                }
                let phase = at;
                let w = p.v.map(|v| self.window(self.vertex(data, n, v)));
                at += (0..3).filter(|i| p.edges >> i & 1 != 0).map(|i| steps(&w[i], &w[(i + 1) % 3])).sum::<i64>();
                phase
            }).collect();
        }
        let cuts = self.planes(rec);
        let (mut at, mut last) = (0, u32::MAX);
        prims.iter().map(|p| {
            if !self.strips || p.v[0] != last {
                at = 0;
            }
            last = p.v[1];
            let phase = at;
            if self.strips {
                let (a, b) = (self.vertex(data, n, p.v[0]).to_vec(), self.vertex(data, n, p.v[1]).to_vec());
                if let Some((a, b)) = self.cut_line(rec, &cuts, a, b) {
                    at += steps(&self.window(&a), &self.window(&b));
                }
            }
            phase
        }).collect()
    }

    fn vertex<'d>(&self, data: &'d [u32], n: usize, v: u32) -> &'d [f32] {
        let s = data.get(v as usize * n..(v as usize + 1) * n).unwrap_or(&data[..n]);
        unsafe { core::slice::from_raw_parts(s.as_ptr() as *const f32, n) }
    }

    /// Distance from user clip plane `i`.
    fn clip_dist(&self, rec: &Rec, v: &[f32], i: usize) -> f32 {
        if !rec.clip.is_empty() {
            return rec.clip.get(i).map_or(0.0, |&s| v[s]);
        }
        match rec.clip_vertex {
            Some(s) => (0..4).map(|k| self.clip_planes[i][k] * v[s + k]).sum(),
            None => 0.0,
        }
    }

    fn window(&self, v: &[f32]) -> Win {
        let iw = 1.0 / v[3] as f64;
        let [vx, vy, vw, vh] = self.viewport;
        let [n, f] = self.depth_range;
        let fix = |x: f64| {
            let x = x * SUB as f64;
            (if x >= 0.0 { x + 0.5 } else { x - 0.5 }) as i64
        };
        Win {
            x: fix((v[0] as f64 * iw + 1.0) * vw * 0.5 + vx),
            y: fix((v[1] as f64 * iw + 1.0) * vh * 0.5 + vy),
            z: v[2] as f64 * iw * (f - n) * 0.5 + (f + n) * 0.5,
            w: iw as f32,
        }
    }

    /// Distances from the planes everything is cut by: w, near, far, and
    /// four far outside the view, that keep coordinates in range.
    fn planes(&self, rec: &Rec) -> Vec<Cut> {
        let mut v = vec![Cut::W];
        if !self.depth_clamp {
            v.extend([Cut::Axis(2, 1.0, 1.0), Cut::Axis(2, -1.0, 1.0)]);
        }
        let g = |s: f64| (16000.0 / (s * 0.5).max(1.0)).max(1.0) as f32;
        let (gx, gy) = (g(self.viewport[2]), g(self.viewport[3]));
        v.extend([Cut::Axis(0, 1.0, gx), Cut::Axis(0, -1.0, gx), Cut::Axis(1, 1.0, gy), Cut::Axis(1, -1.0, gy)]);
        if !rec.clip.is_empty() || rec.clip_vertex.is_some() {
            v.extend((0..8).filter(|i| self.clip_on >> i & 1 != 0).map(Cut::User));
        }
        v
    }

    fn dist(&self, rec: &Rec, c: Cut, v: &[f32]) -> f32 {
        match c {
            Cut::W => v[3] - 1e-7,
            Cut::Axis(a, s, g) => v[3] * g + s * v[a],
            Cut::User(i) => self.clip_dist(rec, v, i),
        }
    }

    fn prim(&self, data: &[u32], rec: &Rec, p: &P, phase: i64, out: &mut Sink) {
        let n = rec.regs.len();
        let pv = self.vertex(data, n, p.pv);
        let mut layer = rec.layer.map_or(0, |s| pv[s].to_bits());
        if layer != 0 {
            // Without layers it's ignored; one that isn't there draws
            // nothing (GL leaves that undefined). The depth and stencil
            // tests rely on it being inside.
            let r = self.raster.as_ref().unwrap();
            let have = || r.color.iter().flatten().chain(&r.depth).chain(&r.stencil).map(|s| s.layers);
            if have().max().unwrap_or(1) <= 1 {
                layer = 0;
            } else if have().min().is_some_and(|n| layer >= n) {
                return;
            }
        }
        let cuts = self.planes(rec);
        match p.n {
            1 => {
                let v = self.vertex(data, n, p.v[0]);
                let w = v[3];
                let out_of = |k: usize| v[k] < -w || v[k] > w;
                if !(w > 0.0) || out_of(0) || out_of(1) || (!self.depth_clamp && out_of(2)) || cuts.iter().any(|&c| matches!(c, Cut::User(_)) && self.dist(rec, c, v) < 0.0) {
                    return;
                }
                self.point(rec, v, pv, layer, p.id, true, 0.0, out);
            }
            2 => {
                let (a, b) = (self.vertex(data, n, p.v[0]).to_vec(), self.vertex(data, n, p.v[1]).to_vec());
                if let Some((a, b)) = self.cut_line(rec, &cuts, a, b) {
                    self.line(rec, &a, &b, pv, layer, p.id, true, 0.0, phase, out);
                }
            }
            _ => {
                let vs = [self.vertex(data, n, p.v[0]), self.vertex(data, n, p.v[1]), self.vertex(data, n, p.v[2])];
                let inside = cuts.iter().all(|&c| vs.iter().all(|v| self.dist(rec, c, v) >= 0.0));
                if inside {
                    return self.polygon(rec, &vs, &[p.edges & 1 != 0, p.edges & 2 != 0, p.edges & 4 != 0], pv, layer, p.id, phase, out);
                }
                // (vertex, whether the side after it is the polygon's own)
                let mut poly: Vec<(Vx, bool)> = vs.iter().enumerate().map(|(i, v)| (v.to_vec(), p.edges >> i & 1 != 0)).collect();
                for &c in &cuts {
                    let d: Vec<f32> = poly.iter().map(|v| self.dist(rec, c, &v.0)).collect();
                    if d.iter().all(|&d| d >= 0.0) {
                        continue;
                    }
                    let mut o: Vec<(Vx, bool)> = Vec::with_capacity(poly.len() + 1);
                    for i in 0..poly.len() {
                        let j = (i + 1) % poly.len();
                        let (da, db) = (d[i], d[j]);
                        if da >= 0.0 {
                            o.push(poly[i].clone());
                        }
                        if (da >= 0.0) != (db >= 0.0) {
                            // From the inside point always, so both
                            // triangles of an edge cut it at one place.
                            let (x, y, t) = if da >= 0.0 { (&poly[i].0, &poly[j].0, da / (da - db)) } else { (&poly[j].0, &poly[i].0, db / (db - da)) };
                            let v = x.iter().zip(y).map(|(x, y)| x + (y - x) * t).collect();
                            // Leaving: the new side is the cut, nobody's.
                            o.push((v, if da >= 0.0 { matches!(c, Cut::User(_)) } else { poly[i].1 }));
                        }
                    }
                    poly = o;
                    if poly.len() < 3 {
                        return;
                    }
                }
                let v: Vec<&[f32]> = poly.iter().map(|p| &p.0[..]).collect();
                let e: Vec<bool> = poly.iter().map(|p| p.1).collect();
                self.polygon(rec, &v, &e, pv, layer, p.id, phase, out);
            }
        }
    }

    fn cut_line(&self, rec: &Rec, cuts: &[Cut], a: Vx, b: Vx) -> Option<(Vx, Vx)> {
        let (mut t0, mut t1) = (0.0f32, 1.0f32);
        for &c in cuts {
            let (da, db) = (self.dist(rec, c, &a), self.dist(rec, c, &b));
            if da < 0.0 && db < 0.0 {
                return None;
            }
            if da < 0.0 {
                t0 = t0.max(da / (da - db));
            } else if db < 0.0 {
                t1 = t1.min(da / (da - db));
            }
        }
        if t0 > t1 {
            return None;
        }
        let at = |t: f32| -> Vx { a.iter().zip(&b).map(|(x, y)| x + (y - x) * t).collect() };
        Some((if t0 > 0.0 { at(t0) } else { a.clone() }, if t1 < 1.0 { at(t1) } else { b.clone() }))
    }

    #[allow(clippy::too_many_arguments)]
    fn polygon(&self, rec: &Rec, vs: &[&[f32]], edges: &[bool], pv: &[f32], layer: u32, id: u32, mut phase: i64, out: &mut Sink) {
        let w: Vec<Win> = vs.iter().map(|v| self.window(v)).collect();
        let mut area = 0i64;
        for i in 0..w.len() {
            let (a, b) = (w[i], w[(i + 1) % w.len()]);
            area += a.x * b.y - b.x * a.y;
        }
        let front = (area > 0) == self.front_ccw;
        match self.cull {
            Some(0x408) => return,
            Some(0x404) if front => return,
            Some(0x405) if !front => return,
            _ => {}
        }
        let mode = self.polygon_mode[!front as usize];
        // glPolygonOffset: from the triangle's steepest slope.
        let k = match mode {
            0x1B00 => 0,
            0x1B01 => 1,
            _ => 2,
        };
        let mut off = 0.0;
        if self.offset_on[k] && area != 0 {
            let (a, b, c) = (w[0], w[1], w[2]);
            let f = |x: i64| x as f64 / 256.0;
            let (e1, e2) = ([f(b.x - a.x), f(b.y - a.y), b.z - a.z], [f(c.x - a.x), f(c.y - a.y), c.z - a.z]);
            let d = e1[0] * e2[1] - e1[1] * e2[0];
            let slope = if d == 0.0 {
                0.0
            } else {
                let gx = (e1[2] * e2[1] - e2[2] * e1[1]) / d;
                let gy = (e2[2] * e1[0] - e1[2] * e2[0]) / d;
                gx.abs().max(gy.abs())
            };
            let float = self.raster.as_ref().and_then(|r| r.depth).is_some_and(|d| d.f.k == crate::fmt::K::D32f);
            let unit = if float {
                let m = w.iter().map(|w| w.z.abs()).fold(0.0, f64::max) as f32;
                f32::from_bits((m.to_bits() & 0x7F80_0000).max(24 << 23) - (23 << 23)) as f64
            } else {
                1.0 / 16777215.0
            };
            off = self.offset[0] * slope + self.offset[1] * unit;
        }
        match mode {
            0x1B01 => {
                for i in 0..vs.len() {
                    if edges[i] {
                        self.line(rec, vs[i], vs[(i + 1) % vs.len()], pv, layer, id, front, off, phase, out);
                        phase += steps(&w[i], &w[(i + 1) % w.len()]);
                    }
                }
            }
            0x1B00 => {
                for (i, v) in vs.iter().enumerate() {
                    // A corner two of the polygon's own sides meet at.
                    if edges[i] || edges[(i + vs.len() - 1) % vs.len()] {
                        self.point(rec, v, pv, layer, id, front, off, out);
                    }
                }
            }
            _ => {
                for i in 1..vs.len() - 1 {
                    self.tri(rec, [vs[0], vs[i], vs[i + 1]], [w[0], w[i], w[i + 1]], pv, layer, id, front, off, out);
                }
            }
        }
    }

    /// The value of varying `i` at a vertex.
    #[inline(always)]
    fn value(&self, rec: &Rec, i: usize, v: &[f32], front: bool) -> f32 {
        let (a, b) = rec.vary[i];
        v[if front || !self.two_side { a } else { b }]
    }

    #[allow(clippy::too_many_arguments)]
    fn tri(&self, rec: &Rec, v: [&[f32]; 3], w: [Win; 3], pv: &[f32], layer: u32, id: u32, front: bool, off: f64, out: &mut Sink) {
        // Counter-clockwise from here on.
        let area = (w[1].x - w[0].x) * (w[2].y - w[0].y) - (w[2].x - w[0].x) * (w[1].y - w[0].y);
        if area == 0 {
            return;
        }
        let (v, w) = if area < 0 { ([v[0], v[2], v[1]], [w[0], w[2], w[1]]) } else { (v, w) };
        let r = self.raster.as_ref().unwrap();
        let flip = r.color.iter().flatten().next().or(r.depth.as_ref()).is_some_and(|s| s.row < 0);
        let mut e = [[0i64; 3]; 3];
        for (i, e) in e.iter_mut().enumerate() {
            let (a, b) = (w[i], w[(i + 1) % 3]);
            // Left of a -> b: inside.
            let (ex, ey) = (a.y - b.y, b.x - a.x);
            let c = -(ex * a.x + ey * a.y);
            // A centre exactly on a side belongs to the top or left one, in
            // the order the target's rows lie in memory.
            let owns = if ex != 0 { ex > 0 } else if flip { ey < 0 } else { ey > 0 };
            *e = [ex, ey, if owns { c } else { c - 1 }];
        }
        let fl = |x: i64| x as f64 / 256.0;
        let (x0, y0) = (fl(w[0].x), fl(w[0].y));
        let (dx1, dy1) = (fl(w[1].x) - x0, fl(w[1].y) - y0);
        let (dx2, dy2) = (fl(w[2].x) - x0, fl(w[2].y) - y0);
        let id1 = 1.0 / (dx1 * dy2 - dx2 * dy1);
        let plane = |a: f64, b: f64, c: f64| [((b - a) * dy2 - (c - a) * dy1) * id1, ((c - a) * dx1 - (b - a) * dx2) * id1, a];
        let f3 = |p: [f64; 3]| p.map(|x| x as f32);
        let z = plane(w[0].z + off, w[1].z + off, w[2].z + off);
        let flat_w = w[0].w == w[1].w && w[1].w == w[2].w;
        let planes = out.planes.len() as u32;
        for (i, vy) in r.vary.iter().enumerate() {
            let p = match (vy.src, self.interp[i]) {
                (Src::Point(k), _) => [0.0, 0.0, if k == 3 { w[0].w } else { 0.0 }],
                (_, Interp::Flat) => [0.0, 0.0, self.value(rec, i, pv, front)],
                (_, Interp::Smooth) => {
                    let g = |j: usize| self.value(rec, i, v[j], front) as f64 * w[j].w as f64;
                    f3(plane(g(0), g(1), g(2)))
                }
                _ => {
                    let g = |j: usize| self.value(rec, i, v[j], front) as f64;
                    f3(plane(g(0), g(1), g(2)))
                }
            };
            out.planes.push(p);
        }
        let (minx, maxx) = (w.iter().map(|w| w.x).min().unwrap(), w.iter().map(|w| w.x).max().unwrap());
        let (miny, maxy) = (w.iter().map(|w| w.y).min().unwrap(), w.iter().map(|w| w.y).max().unwrap());
        out.prims.push(Prim {
            kind: Kind::Tri,
            front,
            layer,
            id,
            x0: x0 as f32,
            y0: y0 as f32,
            bx: self.inside([minx.div_euclid(256) as i32, miny.div_euclid(256) as i32, maxx.div_euclid(256) as i32 + 1, maxy.div_euclid(256) as i32 + 1]),
            e,
            z,
            w: f3(plane(w[0].w as f64, w[1].w as f64, w[2].w as f64)),
            flat_w,
            planes,
        });
    }

    /// Only inside the viewport: what the guard band let through.
    fn inside(&self, b: [i32; 4]) -> [i32; 4] {
        let v = self.viewport;
        [b[0].max(v[0] as i32), b[1].max(v[1] as i32), b[2].min((v[0] + v[2]) as i32), b[3].min((v[1] + v[3]) as i32)]
    }

    #[allow(clippy::too_many_arguments)]
    fn line(&self, rec: &Rec, a: &[f32], b: &[f32], pv: &[f32], layer: u32, id: u32, front: bool, off: f64, phase: i64, out: &mut Sink) {
        let r = self.raster.as_ref().unwrap();
        let (wa, wb) = (self.window(a), self.window(b));
        let (dx, dy) = (wb.x - wa.x, wb.y - wa.y);
        if dx == 0 && dy == 0 {
            return;
        }
        let fl = |x: i64| x as f64 / 256.0;
        let steep = dy.abs() > dx.abs();
        let planes = out.planes.len() as u32;
        let wide = r.ms || r.smooth[1];
        // Along the line: the longer axis's gradient (a wide multisampled
        // one is a rectangle: along the line itself).
        let len2 = fl(dx) * fl(dx) + fl(dy) * fl(dy);
        let plane = |f0: f64, f1: f64| -> [f64; 3] {
            let d = f1 - f0;
            if wide { [d * fl(dx) / len2, d * fl(dy) / len2, f0] } else if steep { [0.0, d / fl(dy), f0] } else { [d / fl(dx), 0.0, f0] }
        };
        let f3 = |p: [f64; 3]| p.map(|x| x as f32);
        for (i, vy) in r.vary.iter().enumerate() {
            let p = match (vy.src, self.interp[i]) {
                (Src::Point(k), _) => [0.0, 0.0, if k == 3 { wa.w } else { 0.0 }],
                (_, Interp::Flat) => [0.0, 0.0, self.value(rec, i, pv, front)],
                (_, Interp::Smooth) => f3(plane(self.value(rec, i, a, front) as f64 * wa.w as f64, self.value(rec, i, b, front) as f64 * wb.w as f64)),
                _ => f3(plane(self.value(rec, i, a, front) as f64, self.value(rec, i, b, front) as f64)),
            };
            out.planes.push(p);
        }
        let width = ((self.line_width + 0.5) as i64).max(1);
        let half = (self.line_width.max(1.0) * 128.0) as i64;
        let m = (width as i32 / 2 + 1).max(half as i32 / 256 + 2);
        let (x0, x1, y0, y1) = (wa.x.min(wb.x), wa.x.max(wb.x), wa.y.min(wb.y), wa.y.max(wb.y));
        let px = |v: i64| v.div_euclid(256) as i32;
        let base = Prim {
            kind: Kind::Line,
            front,
            layer,
            id,
            x0: fl(wa.x) as f32,
            y0: fl(wa.y) as f32,
            bx: self.inside([px(x0) - m, px(y0) - m, px(x1) + m + 1, px(y1) + m + 1]),
            e: [[wa.x, wa.y, phase], [wb.x, wb.y, 0], [width, half, 0]],
            z: plane(wa.z + off, wb.z + off),
            w: f3(plane(wa.w as f64, wb.w as f64)),
            flat_w: wa.w == wb.w,
            planes,
        };
        if !r.ms || r.dash.is_some() {
            out.prims.push(base);
            return;
        }
        // Multisampled: a rectangle, as two triangles.
        let len = crate::sqrt((dx * dx + dy * dy) as f64);
        let h = self.line_width.max(1.0) as f64 * 128.0 / len;
        let (nx, ny) = ((-(dy as f64) * h) as i64, (dx as f64 * h) as i64);
        let c = [(wa.x - nx, wa.y - ny), (wb.x - nx, wb.y - ny), (wb.x + nx, wb.y + ny), (wa.x + nx, wa.y + ny)];
        for t in [[c[0], c[1], c[2]], [c[0], c[2], c[3]]] {
            let mut e = [[0i64; 3]; 3];
            for (i, e) in e.iter_mut().enumerate() {
                let (a, b) = (t[i], t[(i + 1) % 3]);
                let (ex, ey) = (a.1 - b.1, b.0 - a.0);
                let owns = if ex != 0 { ex > 0 } else { ey > 0 };
                *e = [ex, ey, -(ex * a.0 + ey * a.1) - !owns as i64];
            }
            out.prims.push(Prim { kind: Kind::Tri, e, ..base });
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn point(&self, rec: &Rec, v: &[f32], pv: &[f32], layer: u32, id: u32, front: bool, off: f64, out: &mut Sink) {
        let r = self.raster.as_ref().unwrap();
        let w = self.window(v);
        let size = match rec.psize {
            Some(s) if self.program_size => v[s],
            _ => self.point_size,
        };
        let size = if size > 0.0 { size.max(self.point_range[0]).min(self.point_range[1]) } else { self.point_range[0] };
        // Without sprites or multisampling, whole pixels.
        let size = if self.sprite || r.ms || r.smooth[0] { size } else { ((size + 0.5) as i32).max(1) as f32 };
        let half = (size * 128.0) as i64;
        let planes = out.planes.len() as u32;
        let g = 1.0 / size;
        for (i, vy) in r.vary.iter().enumerate() {
            let p = match (vy.src, self.interp[i]) {
                // (Smooth ones are divided by 1/w again.)
                (Src::Point(k), it) => {
                    let m = if it == Interp::Smooth { w.w } else { 1.0 };
                    match k {
                        0 => [g * m, 0.0, 0.5 * m],
                        1 => [0.0, if self.sprite_lower { g * m } else { -g * m }, 0.5 * m],
                        2 => [0.0; 3],
                        _ => [0.0, 0.0, m],
                    }
                }
                (_, Interp::Flat) => [0.0, 0.0, self.value(rec, i, pv, front)],
                (_, Interp::Smooth) => [0.0, 0.0, self.value(rec, i, v, front) * w.w],
                _ => [0.0, 0.0, self.value(rec, i, v, front)],
            };
            out.planes.push(p);
        }
        let px = |v: i64| v.div_euclid(256) as i32;
        let e = [[w.x - half, w.y - half, 0], [w.x + half, w.y + half, 0], [0; 3]];
        out.prims.push(Prim {
            kind: Kind::Point,
            front,
            layer,
            id,
            x0: w.x as f32 / 256.0,
            y0: w.y as f32 / 256.0,
            bx: [px(e[0][0]), px(e[0][1]), px(e[1][0]) + 1, px(e[1][1]) + 1],
            e,
            z: [0.0, 0.0, w.z + off],
            w: [0.0, 0.0, w.w],
            flat_w: true,
            planes,
        });
    }
}

#[derive(Clone, Copy, Debug)]
enum Cut {
    W,
    /// w * .2 + .1 * coordinate .0 >= 0.
    Axis(usize, f32, f32),
    User(usize),
}

/// The fragment shader's inputs in rast.rs's terms.
pub fn varyings(p: &Program, sprite: &dyn Fn(&Link) -> Option<u8>, flat: bool) -> (Vec<Vary>, Vec<Interp>) {
    let v: Vec<Vary> = p.to_fs.iter().map(|l| Vary {
        to: l.to,
        interp: if l.color && flat { Interp::Flat } else { l.interp },
        centroid: l.centroid,
        src: sprite(l).map_or(Src::Vertex, Src::Point),
    }).collect();
    let i = v.iter().map(|v| v.interp).collect();
    (v, i)
}
