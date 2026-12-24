//! GL 1.2 to 3.3 besides objects: when the shader engine draws instead of
//! GL 1.1's path, its draws and clears, reading, blitting and drawing
//! pixels in framebuffer objects, and the state those versions added.

use alloc::boxed::Box;
use alloc::collections::BTreeMap;
use alloc::sync::Arc;
use alloc::vec;
use alloc::vec::Vec;
use core::sync::atomic::Ordering;

use crate::draw::{Feedback, Fetch, Job, Run, Setup};
use crate::ffp::{COLOR_SUM, COMBINE, POINT_SPRITE, RESCALE};
use crate::fmt::{self, Base, Class, Ifmt, K};
use crate::glsl::ast::Interp;
use crate::glsl::ir::DIMS;
use crate::glsl::link::Link;
use crate::glsl::types::B;
use crate::glsl::{self, Stage};
use crate::obj::*;
use crate::rast::{Blend, Out, Raster, Sten, Surf};
use crate::sample::{Units, View};
use crate::tex::{self, DIM_TARGET, T_1D, T_2D};
use crate::*;

const DEPTH_CLAMP: u32 = 0x864F;
const DISCARD: u32 = 0x8C89;
const RESTART: u32 = 0x8F9D;
const SRGB: u32 = 0x8DB9;
const SEAMLESS: u32 = 0x884F;
const MULTISAMPLE: u32 = 0x809D;
const PROGRAM_SIZE: u32 = 0x8642;
const TWO_SIDE: u32 = 0x8643;
pub const GL_INVALID_FRAMEBUFFER: u32 = 0x506;

/// A draw's vertices in order: consecutive ones, or by an index.
pub enum List<'a> {
    Run(u32, u32),
    Index(&'a [u32]),
}

/// A surface several threads write different rows of.
struct Shared(Surf);
unsafe impl Sync for Shared {}

/// `f` for each layer's rows of the box `c`, on every CPU if there are many
/// pixels.
fn rows(layers: u32, c: [i32; 4], f: &(dyn Fn(u32, i32) + Sync)) {
    let h = c[3] - c[1];
    let all = layers as i32 * h;
    const PART: i32 = 32;
    let part = |t: usize, _: usize| (t as i32 * PART..((t as i32 + 1) * PART).min(all)).for_each(|i| f((i / h) as u32, c[1] + i % h));
    let parts = (all as usize).div_ceil(PART as usize);
    if (c[2] - c[0]) as i64 * (all as i64) < 1 << 15 {
        (0..parts).for_each(|t| part(t, 0));
    } else {
        crate::pool::run(parts, &part);
    }
}

impl Ctx {
    /// Whether GL 1.1's path draws what's set, the way it always has.
    fn classic(&mut self, mode: u32) -> bool {
        // What the primitives are drawn as: points, lines, filled.
        let as_mode = |m: u32| (m - 0x1B00) as usize;
        let kinds = match mode {
            0 => [0; 2],
            1..=3 => [1; 2],
            _ => self.polygon_mode.map(as_mode),
        };
        if kinds.iter().any(|&k| self.on([0x0B10, 0x0B20, 0x0B41][k])) {
            return false;
        }
        let kind_points = mode == 0;
        let x = &self.x;
        let s = &x.s;
        if x.alpha || x.prog != 0 || x.draw_fbo != 0 || x.running[..4] != [0; 4] || x.tf.is_some() {
            return false;
        }
        let b = &s.blend[0];
        if self.on(GL_BLEND) && (b.eq != [0x8006; 2] || b.src[0] != b.src[1] || b.dst[0] != b.dst[1] || b.src[0] > 0x308 || b.dst[0] > 0x308 || matches!(b.src[0], 0x300 | 0x301) || matches!(b.dst[0], 0x306..=0x308)) {
            return false;
        }
        if self.on(GL_STENCIL_TEST) && s.back != self.stencil {
            return false;
        }
        if s.blend_on[0] != self.caps.contains(&GL_BLEND) || s.masks[0] != self.color_mask {
            return false;
        }
        let odd = [COLOR_SUM, RESCALE, POINT_SPRITE, DEPTH_CLAMP, GL_CLIP_PLANE0 + 6, GL_CLIP_PLANE0 + 7, RESTART];
        if odd.iter().any(|&c| self.caps.contains(&c)) {
            return false;
        }
        if (self.on(GL_LIGHTING) && s.color_control == 0x81FA) || (self.on(GL_FOG) && s.fog_source != 0x8452) || (s.provoking_first && self.shade_model == GL_FLAT) {
            return false;
        }
        if (kind_points && (s.point.atten != [1.0, 0.0, 0.0] || self.point_size > 10.0 || self.point_size > s.point.max)) || self.line_width > 10.0 {
            return false;
        }
        for u in 0..UNITS {
            if !self.tex_on[u].contains(&true) {
                continue;
            }
            if u >= 2 || self.tex_on[u][2..].contains(&true) || self.tex_env[u] == COMBINE || self.x.s.lod_bias[u] != 0.0 || self.x.sampler[u] != 0 {
                return false;
            }
            if self.texgen[u].iter().any(|g| g.on && g.mode > GL_SPHERE_MAP) {
                return false;
            }
            for t in [T_2D, T_1D] {
                if self.tex_on[u][t] {
                    if !self.bound(u, t).classic() {
                        return false;
                    }
                    break;
                }
            }
        }
        true
    }

    /// Whether the shader engine draws the next primitives. Selection and
    /// feedback stay with GL 1.1's path.
    pub(crate) fn modern(&mut self, mode: u32) -> bool {
        self.select.mode == select::GL_RENDER && !self.classic(mode)
    }

    // -----| programs |-----

    /// The program to draw with and its values.
    fn run(&mut self) -> Option<Run> {
        let n = self.x.prog;
        let (p, mut vals, bindings) = match self.sh().progs.get(&n) {
            Some(o) if n != 0 => {
                let l = o.linked.as_ref()?;
                if l.p.vs.is_some() && l.p.fs.is_some() || self.x.core {
                    (l.p.clone(), l.vals.clone(), l.bindings.clone())
                } else {
                    // Fixed functions for the stage it lacks; its uniforms'
                    // values by name.
                    let p = self.fixed_program()?;
                    let mut v = p.init.clone();
                    for u in &p.uniforms {
                        if let Some(o) = l.p.uniforms.iter().find(|o| o.name == u.name && o.block.is_none() && u.block.is_none()) {
                            let k = o.ty.size() * o.count as usize;
                            v[u.at..u.at + k].copy_from_slice(&l.vals[o.at..o.at + k]);
                        }
                    }
                    (p, v, l.bindings.clone())
                }
            }
            _ if self.x.core => return None,
            _ => {
                let p = self.fixed_program()?;
                let v = p.init.clone();
                (p, v, Vec::new())
            }
        };
        self.fill_builtins(&p, &mut vals);
        let blocks = bindings.iter().map(|&b| {
            let r = self.x.ubo[b as usize];
            match self.sh().bufs.get(&r.buf) {
                Some(b) if r.off < b.data.len() => {
                    let n = b.data.len() - r.off;
                    (b.data.as_ptr() as usize + r.off, if r.len == 0 { n } else { n.min(r.len) })
                }
                _ => (0, 0),
            }
        }).collect();
        Some(Run { p, vals, blocks })
    }

    /// The textures its samplers name.
    fn views(&mut self, r: &Run) -> Option<Vec<Option<View>>> {
        let mut v: Vec<Option<View>> = Vec::new();
        let seamless = self.on(SEAMLESS);
        for u in &r.p.uniforms {
            let B::Samp(s) = &u.ty.b else { continue };
            for &unit in &r.vals[u.at..u.at + u.count as usize] {
                let (unit, d) = (unit as usize, s.dim as usize);
                // Two kinds of sampler on one unit can't draw.
                if (0..DIMS).any(|o| o != d && v.get(unit * DIMS + o).is_some_and(|x| x.is_some())) {
                    return None;
                }
                if v.len() < (unit + 1) * DIMS {
                    v.resize(((unit + 1) * DIMS).max(DIMS), None);
                }
                if v[unit * DIMS + d].is_some() {
                    continue;
                }
                let sh = self.sh();
                let so = sh.samplers.get(&self.x.sampler[unit]).copied();
                let bias = if unit < UNITS { self.x.s.lod_bias[unit] } else { 0.0 };
                let o = self.bound(unit, DIM_TARGET[d]);
                let buf = sh.bufs.get(&o.buffer).map(|b| &b.data[..]);
                v[unit * DIMS + d] = Some(o.view(&so.unwrap_or(o.p), seamless, bias, buf));
            }
        }
        Some(v)
    }

    // -----| where drawing goes |-----

    /// The draw framebuffer's surfaces: each draw buffer's, depth, stencil,
    /// the size and samples.
    fn targets(&mut self) -> Option<([Option<Surf>; 8], Option<Surf>, Option<Surf>, i32, i32, i32)> {
        let n = self.x.draw_fbo;
        let mut color = [None; 8];
        if n == 0 {
            self.migrate();
            let none = self.draw_none;
            let w = self.x.win.as_mut()?;
            let [c, d, s] = w.surfaces();
            color[0] = (!none).then_some(c);
            return Some((color, Some(d), Some(s), w.w, w.h, 1));
        }
        if self.fbo_status(n) != 0x8CD5 {
            self.err(GL_INVALID_FRAMEBUFFER);
            return None;
        }
        let f = self.x.fbos.get(&n)?.as_ref()?.clone();
        let srgb = self.on(SRGB);
        for (o, b) in color.iter_mut().zip(f.draw) {
            if b != 0 {
                *o = self.surface(&f.at[b as usize - 0x8CE0], false);
                if let Some(s) = o {
                    s.srgb = srgb && s.f.k == K::Srgb;
                }
            }
        }
        let d = self.surface(&f.at[MAX_COLOR], false);
        let s = if f.at[MAX_COLOR + 1].kind != 0 { self.surface(&f.at[MAX_COLOR + 1], true) } else { None };
        // The area every attachment covers.
        let all: Vec<Surf> = f.at.iter().enumerate().filter(|a| a.1.kind != 0).filter_map(|(i, a)| self.surface(a, i > MAX_COLOR)).collect();
        let (w, h) = (all.iter().map(|s| s.w).min()?, all.iter().map(|s| s.h).min()?);
        Some((color, d, s, w, h, all[0].samples))
    }

    fn scissor_rect(&self, w: i32, h: i32) -> [i32; 4] {
        if self.on(GL_SCISSOR_TEST) {
            let [x, y, sw, sh] = self.scissor;
            [x.max(0), y.max(0), x.saturating_add(sw).min(w), y.saturating_add(sh).min(h)]
        } else {
            [0, 0, w, h]
        }
    }

    /// The masks of the draw buffers, the kinds of texture there.
    fn color_masks(&self) -> [u8; 8] {
        self.x.s.masks.map(|m| m.iter().enumerate().fold(0, |a, (i, &b)| a | (b as u8) << i))
    }

    // -----| drawing |-----

    /// Draw with the shader engine: `slots` says where each vertex
    /// attribute array comes from.
    pub(crate) fn engine(&mut self, mode: u32, list: List, instances: u32, slots: &dyn Fn(&Ctx, usize) -> Fetch) {
        self.flush();
        if self.skipped() {
            return;
        }
        let Some((color, depth, stencil, w, h, samples)) = self.targets() else { return };
        let Some(run) = self.run() else {
            // (Nothing is drawn without a program in the core profile.)
            return;
        };
        let Some(views) = self.views(&run) else { return self.err(GL_INVALID_OPERATION) };
        let me = self as *mut Ctx;
        // What the raster state points into (a query's counter, the
        // buffers) isn't touched while it draws.
        let me: &'static Ctx = unsafe { &*me };
        let p = run.p.clone();
        let Some(vs) = p.vs.clone() else { return };
        if let Some(g) = &p.gs {
            let ok = match g.c.gs.input {
                Some(0) => mode == 0,
                Some(1) => (1..=3).contains(&mode),
                Some(4) => (4..=6).contains(&mode),
                Some(10) => matches!(mode, 10 | 11),
                _ => matches!(mode, 12 | 13),
            };
            if !ok {
                return self.err(GL_INVALID_OPERATION);
            }
        }
        let mut fetch = Vec::new();
        for a in &p.attribs {
            let base = if a.builtin {
                match &*a.name {
                    "gl_Vertex" => A_VERTEX,
                    "gl_Normal" => A_NORMAL,
                    "gl_Color" => A_COLOR,
                    "gl_SecondaryColor" => A_SECOND,
                    "gl_FogCoord" => A_FOG,
                    n => tc_array(n.as_bytes()[n.len() - 1] as usize - b'0' as usize),
                }
            } else {
                A_GENERIC + a.location as usize
            };
            for k in 0..a.ty.c as usize * a.count as usize {
                let mut f = slots(self, base + k);
                // glVertex and attribute 0 are the same thing.
                if base + k == A_GENERIC && f.base == 0 && !self.x.core {
                    let v = slots(self, A_VERTEX);
                    if v.base != 0 {
                        f = v;
                    }
                }
                fetch.push((a.reg + (k * a.ty.r as usize) as u16, a.ty.r, f));
            }
        }
        // The vertices each once, and the list in terms of them.
        let restart = if self.on(RESTART) { Some(self.x.restart) } else { None };
        let mut verts: Vec<u32> = Vec::new();
        let mut order: Vec<u32> = Vec::new();
        let mut runs: Vec<(u32, u32, bool)> = Vec::new();
        match list {
            List::Run(first, n) => {
                verts.extend(first..first + n);
                order.extend(0..n);
                runs.push((0, n, true));
            }
            List::Index(ix) => {
                let real = |i: &&u32| Some(**i) != restart;
                let (lo, hi) = ix.iter().filter(real).fold((u32::MAX, 0), |(a, b), &i| (a.min(i), b.max(i)));
                if lo > hi {
                    return;
                }
                let dense = (hi - lo) as usize <= ix.len() * 4 + 64;
                let mut near = vec![u32::MAX; if dense { (hi - lo) as usize + 1 } else { 0 }];
                let mut far: BTreeMap<u32, u32> = BTreeMap::new();
                let mut from = 0;
                for &i in ix {
                    if Some(i) == restart {
                        runs.push((from, order.len() as u32 - from, from == 0));
                        from = order.len() as u32;
                        continue;
                    }
                    let slot = if dense { &mut near[(i - lo) as usize] } else { far.entry(i).or_insert(u32::MAX) };
                    if *slot == u32::MAX {
                        *slot = verts.len() as u32;
                        verts.push(i);
                    }
                    order.push(*slot);
                }
                runs.push((from, order.len() as u32 - from, from == 0));
            }
        }
        if order.is_empty() {
            return;
        }
        let sprite = self.on(POINT_SPRITE) || self.x.core;
        let points = p.gs.as_ref().map_or(mode == 0, |g| g.c.gs.output == Some(0));
        let replace = self.x.s.coord_replace;
        let source = |l: &Link| if l.tc > 0 && sprite && points && replace[(l.tc as usize - 1) / 4] { Some((l.tc - 1) % 4) } else { None };
        let (mut vary, mut interp) = draw::varyings(&p, &source, self.shade_model == GL_FLAT && !self.x.core);
        let fs = p.fs.clone();
        if let Some(r) = fs.as_ref().and_then(|f| f.builtin("gl_PointCoord")) {
            for k in 0..2 {
                vary.push(rast::Vary { to: r + k, interp: Interp::NoPersp, centroid: false, src: rast::Src::Point(k as u8) });
                interp.push(Interp::NoPersp);
            }
        }
        // The outputs, each to the draw buffers it reaches.
        let mut outs: Vec<Out> = Vec::new();
        for &(loc, index, reg, n, _) in &p.outs {
            if p.broadcast {
                outs.extend((0..8).map(|rt| Out { rt, index, reg, n }));
            } else {
                outs.push(Out { rt: loc as usize, index, reg, n });
            }
        }
        let (dt, st) = (self.on(GL_DEPTH_TEST), self.on(GL_STENCIL_TEST));
        let ms = samples > 1 && self.on(MULTISAMPLE);
        let sten = |s: &[u32; 7]| Sten { func: s[0], r: (s[1] as i32).clamp(0, 255) as u32, mask: s[2], write: s[3], ops: [s[4], s[5], s[6]] };
        let alpha = (self.on(GL_ALPHA_TEST) && !self.x.core && self.alpha_func != GL_ALWAYS && !color[0].is_some_and(|c| c.f.integer())).then_some((self.alpha_func, self.alpha_ref));
        let a2c = self.on(0x809E) && ms;
        let depth_out = p.depth_out;
        let raster = (!self.on(DISCARD)).then(|| Raster {
            splat: fs.as_ref().map_or(Vec::new(), |f| run.splat(f)),
            fs: fs.as_deref(),
            ubo: run.blocks.clone(),
            units: Units { v: &views },
            vary,
            frag_coord: fs.as_ref().and_then(|f| f.builtin("gl_FragCoord")),
            front_facing: fs.as_ref().and_then(|f| f.builtin("gl_FrontFacing")),
            prim_id: fs.as_ref().and_then(|f| f.builtin("gl_PrimitiveID")),
            depth_out: depth_out.filter(|_| dt),
            outs,
            color,
            depth: depth.filter(|_| dt),
            stencil: stencil.filter(|_| st),
            samples,
            clip: self.scissor_rect(w, h),
            height: h,
            blend: core::array::from_fn(|i| Blend { on: self.x.s.blend_on[i], ..self.x.s.blend[i] }),
            blend_color: self.x.s.blend_color,
            mask: self.color_masks(),
            logic: self.on(GL_COLOR_LOGIC_OP).then_some(self.logic_op),
            depth_func: self.depth_func,
            depth_write: self.depth_mask,
            sten: (st && stencil.is_some()).then(|| [sten(&self.stencil), sten(&self.x.s.back)]),
            alpha,
            a2c,
            a2one: self.on(0x809F),
            coverage: self.on(0x80A0).then_some(self.x.s.coverage),
            sample_mask: if self.on(0x8E51) { self.x.s.sample_mask as u8 } else { 15 },
            stipple: (self.on(GL_POLYGON_STIPPLE) && !self.x.core).then_some(self.poly_stipple),
            dash: (self.on(GL_LINE_STIPPLE) && !self.x.core).then(|| (self.line_stipple[1], self.line_stipple[0].clamp(1, 256) as i64)),
            smooth: if ms { [false; 3] } else { [self.on(0x0B10) && !sprite && !self.x.core, self.on(0x0B20), self.on(0x0B41)] },
            upper_left: fs.as_ref().is_some_and(|f| f.c.upper_left),
            pixel_center: fs.as_ref().is_some_and(|f| f.c.pixel_center),
            ms,
            early: depth_out.is_none() && !fs.as_ref().is_some_and(|f| f.c.kills) && alpha.is_none() && !a2c && !self.on(0x80A0) && !self.on(0x8E51),
            count: me.count(0).or(me.count(1)),
        });
        let mut planes = [[0f32; 4]; 8];
        let mut clip_on = 0;
        for i in 0..8 {
            clip_on |= (self.on(GL_CLIP_PLANE0 + i as u32) as u32) << i;
            planes[i] = self.clip_planes[i];
        }
        let two = |c: &Ctx| if c.x.prog == 0 || p.vs.as_ref().is_some_and(|_| c.x.prog != 0 && c.sh().progs.get(&c.x.prog).is_some_and(|o| o.linked.as_ref().is_some_and(|l| l.p.vs.is_none()))) { c.light.two_side && c.on(GL_LIGHTING) } else { c.on(TWO_SIDE) };
        let atten = self.x.prog == 0 && self.x.s.point.atten != [1.0, 0.0, 0.0];
        let vp = self.viewport.map(|v| v as f64);
        let setup = Setup {
            raster,
            viewport: vp,
            depth_range: [self.depth_range[0] as f64, self.depth_range[1] as f64],
            depth_clamp: self.on(DEPTH_CLAMP),
            clip_on,
            clip_planes: planes,
            cull: self.on(GL_CULL_FACE).then_some(self.cull_mode),
            front_ccw: self.front_face == GL_CCW,
            polygon_mode: self.polygon_mode,
            offset: [self.poly_offset[0] as f64, self.poly_offset[1] as f64],
            offset_on: [self.on(GL_POLYGON_OFFSET_POINT), self.on(GL_POLYGON_OFFSET_LINE), self.on(GL_POLYGON_OFFSET_FILL)],
            line_width: self.line_width,
            strips: match &p.gs {
                Some(g) => g.c.gs.output == Some(3),
                None => matches!(mode, 2 | 3 | 11),
            },
            point_size: self.point_size,
            point_range: [self.x.s.point.min.max(1.0), self.x.s.point.max.clamp(1.0, 256.0)],
            program_size: atten || self.on(PROGRAM_SIZE),
            two_side: two(self),
            sprite,
            sprite_lower: self.x.s.point.lower,
            interp,
        };
        let place: Vec<(usize, usize)>;
        let mut fb = None;
        if let Some(t) = self.x.tf {
            let want = match (p.gs.as_ref().and_then(|g| g.c.gs.output), mode) {
                (Some(0), _) | (None, 0) => 0,
                (Some(3), _) | (None, 1..=3 | 10 | 11) => 1,
                _ => 4,
            };
            if want != t.mode {
                return self.err(GL_INVALID_OPERATION);
            }
            if let Some(l) = me.sh().progs.get(&t.prog).and_then(|o| o.linked.as_ref()) {
                place = l.place.clone();
                let bufs = l.strides.iter().enumerate().map(|(i, &s)| {
                    let r = me.x.tfb[i];
                    let Some(b) = me.sh().bufs.get_mut(&r.buf) else { return (0, 0, s) };
                    let at = (r.off + t.used[i]).min(b.data.len());
                    let end = if r.len == 0 { b.data.len() } else { (r.off + r.len).min(b.data.len()) };
                    (b.data.as_mut_ptr() as usize + at, end.saturating_sub(at), s)
                }).collect();
                fb = Some(Feedback { bufs, place: &place });
            }
        }
        let instance_id = vs.builtin("gl_InstanceID").or(vs.builtin("gl_InstanceIDARB"));
        let mut job = Job {
            run: &run,
            fetch: &fetch,
            vertex_id: vs.builtin("gl_VertexID"),
            instance_id,
            views: &views,
            mode,
            first_provokes: self.x.s.provoking_first,
            setup,
            fb,
            generated: 0,
            written: 0,
        };
        // Instances together, up to a size.
        let nv = verts.len();
        let each = (65536 / nv).max(1) as u32;
        let mut i = 0;
        while i < instances {
            let n = each.min(instances - i);
            let vs: Vec<(u32, u32)> = (i..i + n).flat_map(|k| verts.iter().map(move |&v| (v, k))).collect();
            if n == 1 {
                job.draw(&vs, &order, &runs);
            } else {
                let mut o = Vec::with_capacity(order.len() * n as usize);
                let mut r = Vec::with_capacity(runs.len() * n as usize);
                for k in 0..n {
                    let base = o.len() as u32;
                    o.extend(order.iter().map(|v| v + k * nv as u32));
                    r.extend(runs.iter().map(|x| (x.0 + base, x.1, x.2)));
                }
                job.draw(&vs, &o, &r);
            }
            i += n;
        }
        let (generated, written) = (job.generated, job.written);
        let strides: Vec<usize> = job.fb.as_ref().map_or(Vec::new(), |f| f.bufs.iter().map(|b| b.2).collect());
        drop(job);
        if let Some(q) = self.count(2) {
            q.fetch_add(generated, Ordering::Relaxed);
        }
        if let Some(q) = self.count(3) {
            q.fetch_add(written, Ordering::Relaxed);
        }
        if let Some(t) = &mut self.x.tf {
            let k = [1, 2, 0, 0, 3][t.mode as usize];
            for (u, s) in t.used.iter_mut().zip(strides) {
                *u += s * written as usize * k;
            }
        }
    }

    /// The vertices given between glBegin and glEnd.
    pub(crate) fn draw_immediate(&mut self, mode: u32) {
        let Some(slots) = self.x.imm_slots.clone() else { return };
        let data = core::mem::take(&mut self.x.imm);
        let n = data.len() / slots.len().max(1);
        if n > 0 {
            let base = data.as_ptr() as usize;
            let (len, stride) = (data.len() * 16, slots.len() * 16);
            self.engine(mode, List::Run(0, n as u32), 1, &|c, a| match slots.iter().position(|&s| s == a) {
                Some(i) => Fetch { base: base + i * 16, len: len - i * 16, stride, size: 4, kind: 0x1406, norm: false, int: false, bgra: false, divisor: 0, value: [0; 4] },
                None => Fetch::value(c.current_value(a)),
            });
        }
        self.x.imm = data;
        self.x.imm.clear();
    }

    /// The attributes glBegin's vertices carry for the program in use.
    pub(crate) fn immediate_slots(&self) -> Vec<usize> {
        let mut v = vec![A_VERTEX];
        let user = self.sh().progs.get(&self.x.prog).and_then(|o| o.linked.as_ref()).and_then(|l| l.p.vs.is_some().then(|| l.p.clone()));
        match user {
            Some(p) => {
                for a in &p.attribs {
                    if a.builtin {
                        v.extend(match &*a.name {
                            "gl_Vertex" => None,
                            "gl_Normal" => Some(A_NORMAL),
                            "gl_Color" => Some(A_COLOR),
                            "gl_SecondaryColor" => Some(A_SECOND),
                            "gl_FogCoord" => Some(A_FOG),
                            n => Some(tc_array(n.as_bytes()[n.len() - 1] as usize - b'0' as usize)),
                        });
                    } else {
                        // (Attribute 0 is the vertex itself.)
                        v.extend((0..a.ty.c as usize * a.count as usize).map(|k| A_GENERIC + a.location as usize + k).filter(|&s| s != A_GENERIC));
                    }
                }
            }
            None => {
                v.extend([A_COLOR, A_NORMAL, A_SECOND, A_FOG]);
                v.extend((0..UNITS).filter(|&u| self.x.prog != 0 || self.tex_on[u].contains(&true)).map(tc_array));
            }
        }
        v
    }

    // -----| clearing |-----

    /// Fill `s`'s part inside the scissor box with a value.
    fn fill(&mut self, s: &Surf, v: [u32; 4], mask: u32) {
        let c = self.scissor_rect(s.w, s.h);
        if c[0] >= c[2] || c[1] >= c[3] {
            return;
        }
        let mask = if s.base == Base::Rgb { mask & 7 } else { mask };
        let mut px = [0u8; 16];
        unsafe { fmt::store(s.f, px.as_mut_ptr(), v, 15) };
        let n = s.f.size();
        let whole = mask & 15 == 15 || (s.f.n < 4 && mask & 3 == 3) || (s.base == Base::Rgb && mask == 7);
        let row = (c[2] - c[0]) as usize * s.samples as usize;
        // (A row's samples lie together.)
        let texels: Vec<u8> = if whole { px[..n].iter().copied().cycle().take(row * n).collect() } else { Vec::new() };
        let s = Shared(*s);
        rows(s.0.layers, c, &|l, y| {
            let s = &s;
            let p = s.0.at(c[0], y, l, 0);
            unsafe {
                if whole {
                    core::ptr::copy_nonoverlapping(texels.as_ptr(), p, texels.len());
                } else {
                    (0..row).for_each(|i| fmt::store(s.0.f, p.add(i * n), v, mask));
                }
            }
        });
    }

    fn fill_stencil(&mut self, s: &Surf, v: u32) {
        let c = self.scissor_rect(s.w, s.h);
        let m = self.stencil[3] as u8;
        if c[0] >= c[2] || c[1] >= c[3] {
            return;
        }
        let row = (c[2] - c[0]) as usize * s.samples as usize;
        let s = Shared(*s);
        rows(s.0.layers, c, &|l, y| {
            let s = &s;
            let r = unsafe { core::slice::from_raw_parts_mut(s.0.at(c[0], y, l, 0), row) };
            if m == 0xFF {
                r.fill(v as u8);
            } else {
                r.iter_mut().for_each(|p| *p = *p & !m | v as u8 & m);
            }
        });
    }

    /// glClear in a framebuffer object.
    pub(crate) fn clear_fbo(&mut self, mask: u32) {
        let Some((color, d, s, ..)) = self.targets() else { return };
        if self.on(DISCARD) {
            return;
        }
        let masks = self.color_masks();
        if mask & GL_COLOR_BUFFER_BIT != 0 {
            for (i, c) in color.iter().enumerate() {
                if let Some(c) = c {
                    // (What integer buffers get is undefined: the bits.)
                    let v = self.clear_value(c);
                    self.fill(c, v, masks[i] as u32);
                }
            }
        }
        if let (true, Some(d), true) = (mask & GL_DEPTH_BUFFER_BIT != 0, d, self.depth_mask) {
            let z = self.clear_depth.to_bits();
            self.fill(&d, [z, 0, 0, 0], 15);
        }
        if let (true, Some(s)) = (mask & GL_STENCIL_BUFFER_BIT != 0, s) {
            let v = self.clear_stencil;
            self.fill_stencil(&s, v);
        }
    }

    fn clear_value(&self, c: &Surf) -> [u32; 4] {
        let mut v = self.clear_color;
        if c.srgb {
            v.iter_mut().take(3).for_each(|x| *x = fmt::linear_to_srgb(*x));
        }
        v.map(f32::to_bits)
    }

    // -----| reading |-----

    /// The surface reads come from: colour, depth or stencil.
    fn read_surface(&mut self, class: Class) -> Option<Surf> {
        let n = self.x.read_fbo;
        if n == 0 {
            self.migrate();
            let i = match class {
                Class::Color => 0,
                Class::Stencil => 2,
                _ => 1,
            };
            return Some(self.x.win.as_mut()?.surfaces()[i]);
        }
        if self.fbo_status(n) != 0x8CD5 {
            self.err(GL_INVALID_FRAMEBUFFER);
            return None;
        }
        let f = self.x.fbos.get(&n)?.as_ref()?.clone();
        let r = match class {
            Class::Color => if f.read == 0 { None } else { self.surface(&f.at[f.read as usize - 0x8CE0], false) },
            Class::Stencil => self.surface(&f.at[MAX_COLOR + 1], true),
            _ => self.surface(&f.at[MAX_COLOR], false),
        };
        if r.is_none() {
            self.err(GL_INVALID_OPERATION);
        }
        r
    }

    /// (r, g, b, a) of `w` x `h` pixels, bottom row first; outside: 0.
    fn read_rect(s: &Surf, x: i32, y: i32, w: i32, h: i32) -> Vec<[u32; 4]> {
        let mut v = vec![[0; 4]; w as usize * h as usize];
        for j in 0..h {
            for i in 0..w {
                let (px, py) = (x.wrapping_add(i), y.wrapping_add(j));
                if px >= 0 && py >= 0 && px < s.w && py < s.h {
                    v[(j * w + i) as usize] = unsafe { fmt::expand(s.base, fmt::load(s.f, s.at(px, py, 0, 0))) };
                }
            }
        }
        v
    }

    /// Pixels for glCopyTexImage: (r, g, b, a), or (depth, stencil).
    pub(crate) fn read_texels(&mut self, x: i32, y: i32, w: i32, h: i32, i: &Ifmt) -> Option<Vec<[u32; 4]>> {
        if matches!(i.base, Base::Depth | Base::DepthStencil) {
            let d = self.read_surface(Class::Depth)?;
            let mut v = Self::read_rect(&d, x, y, w, h);
            if i.base == Base::DepthStencil {
                let s = self.read_surface(Class::Stencil)?;
                for (v, s) in v.iter_mut().zip(Self::read_rect(&s, x, y, w, h)) {
                    v[1] = s[0];
                }
            }
            return Some(v);
        }
        if self.x.read_fbo == 0 {
            // The window's, front or back, wherever it is.
            let f = |v: u32| (v as f32 / 255.0).to_bits();
            let tr = self.transfer.clone();
            let mut v: Vec<[u32; 4]> = self.read_color(x, y, w, h).into_iter().map(|p| [f(p >> 16 & 255), f(p >> 8 & 255), f(p & 255), f(p >> 24)]).collect();
            if !tr.identity() {
                v.iter_mut().for_each(|v| *v = tr.apply(v.map(f32::from_bits)).map(f32::to_bits));
            }
            return Some(v);
        }
        let s = self.read_surface(Class::Color)?;
        if s.samples > 1 || s.f.integer() != i.f.integer() || (s.f.integer() && s.f.signed() != i.f.signed()) {
            self.err(GL_INVALID_OPERATION);
            return None;
        }
        Some(Self::read_rect(&s, x, y, w, h))
    }

    /// glReadPixels in a framebuffer object, or in a format GL 1.1 hadn't.
    pub(crate) fn read_modern(&mut self, x: i32, y: i32, w: i32, h: i32, format: u32, kind: u32, out: *mut u8) {
        let f = fmt::client(format);
        let Some(f) = f.filter(|_| fmt::known_type(kind)) else { return self.err(GL_INVALID_ENUM) };
        if fmt::client_size(&f, kind).is_none() {
            return self.err(GL_INVALID_OPERATION);
        }
        let v = match f.class {
            Class::Color => {
                let Some(s) = self.read_surface(Class::Color) else { return };
                if s.samples > 1 || f.int != s.f.integer() {
                    return self.err(GL_INVALID_OPERATION);
                }
                if self.x.read_fbo == 0 {
                    match self.read_texels(x, y, w, h, fmt::internal(GL_RGBA).unwrap()) {
                        Some(v) => v,
                        None => return,
                    }
                } else {
                    let mut v = Self::read_rect(&s, x, y, w, h);
                    if s.f.k == K::Srgb {
                        // The values as stored.
                        for p in v.iter_mut().flat_map(|p| p.iter_mut().take(3)) {
                            *p = fmt::linear_to_srgb(f32::from_bits(*p)).to_bits();
                        }
                    }
                    v
                }
            }
            _ => {
                let one = |c: &mut Ctx, k| c.read_surface(k).filter(|s| s.samples == 1).map(|s| Self::read_rect(&s, x, y, w, h));
                let d = if f.class != Class::Stencil { one(self, Class::Depth) } else { None };
                let s = if f.class != Class::Depth { one(self, Class::Stencil) } else { None };
                match (d, s) {
                    (Some(mut d), Some(s)) => {
                        d.iter_mut().zip(s).for_each(|(d, s)| d[1] = s[0]);
                        d
                    }
                    (Some(d), None) if f.class == Class::Depth => d,
                    (None, Some(s)) if f.class == Class::Stencil => s,
                    _ => return self.err(GL_INVALID_OPERATION),
                }
            }
        };
        let clamp = match self.x.s.clamp[2] {
            1 => true,
            0 => false,
            _ => self.x.read_fbo == 0 || !v.is_empty() && self.read_surface(Class::Color).is_some_and(|s| s.f.normalized() && !matches!(s.f.k, K::S8 | K::S16)),
        };
        tex::write_out(self, w as usize, h as usize, 1, false, &f, kind, out, clamp && f.class == Class::Color, &|x, y, _| v[y * w as usize + x]);
    }

    /// Draw an image at the raster position in a framebuffer object: its
    /// fragments go through the per-fragment operations (not texturing or
    /// fog).
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn image_fbo(&mut self, x: f64, y: f64, w: i32, h: i32, img: &[u32], zoom: [f32; 2], mask: Option<[f32; 4]>) {
        let src = "#version 120\nuniform sampler2DRect t; uniform vec4 k; uniform float m; void main() { vec4 c = texture2DRect(t, gl_TexCoord[0].xy); if (m > 0.5) { if (c.a < 0.5) discard; c = k; } gl_FragColor = c; }";
        let vs = "#version 120\nvoid main() { gl_Position = gl_Vertex; gl_TexCoord[0] = gl_MultiTexCoord0; }";
        let (a, b) = (glsl::compile(vs, Stage::Vertex, true), glsl::compile(src, Stage::Fragment, true));
        let mut log = glsl::lex::Log::default();
        let Some(p) = glsl::link::link(&[&a, &b], &Default::default(), &mut log) else { return };
        let mut i = tex::Image::new(fmt::internal(GL_RGBA).unwrap(), GL_RGBA, w as u32, h as u32, 1, 1);
        i.data.chunks_exact_mut(4).zip(img).for_each(|(d, p)| d.copy_from_slice(&[(p >> 16) as u8, (p >> 8) as u8, *p as u8, (p >> 24) as u8]));
        let mut t = tex::TexObj::new(tex::T_RECT);
        t.p.min = GL_NEAREST;
        t.p.mag = GL_NEAREST;
        t.set_level(0, 0, Some(i));
        let mut vals = p.init.clone();
        for u in &p.uniforms {
            match &*u.name {
                "k" => vals[u.at..u.at + 4].copy_from_slice(&mask.unwrap_or([1.0; 4]).map(f32::to_bits)),
                "m" => vals[u.at] = (mask.is_some() as u32 as f32).to_bits(),
                _ => {}
            }
        }
        // As a program object of its own, for one draw.
        let n = u32::MAX;
        let gen = prog::ProgObj { linked: Some(prog::Linked { p: Arc::new(p), vals, bindings: Vec::new(), place: Vec::new(), strides: Vec::new(), shaders: Vec::new() }), ok: true, ..Default::default() };
        self.sh().progs.insert(n, Box::new(gen));
        self.sh().tex.insert(n, Some(Box::new(t)));
        let was = (self.x.prog, self.x.bind[0][tex::T_RECT], self.x.sampler[0], self.viewport, self.polygon_mode, self.depth_range);
        let caps = self.caps.clone();
        self.x.prog = n;
        self.x.bind[0][tex::T_RECT] = n;
        self.x.sampler[0] = 0;
        self.polygon_mode = [GL_FILL; 2];
        self.depth_range = [0.0, 1.0];
        self.caps.retain(|c| !matches!(*c, GL_CULL_FACE | GL_POLYGON_STIPPLE | GL_POLYGON_OFFSET_FILL | 0x0B41) && !(GL_CLIP_PLANE0..GL_CLIP_PLANE0 + 8).contains(c));
        // Window coordinates over a viewport of a size of its own.
        self.viewport = [0, 0, 8192, 8192];
        let z = self.raster.win[2] * 2.0 - 1.0;
        let mut v: Vec<[u32; 4]> = Vec::new();
        for (cx, cy) in [(0, 0), (1, 0), (1, 1), (0, 1)] {
            let px = x + cx as f64 * w as f64 * zoom[0] as f64;
            let py = y + cy as f64 * h as f64 * zoom[1] as f64;
            v.push([(px / 4096.0 - 1.0) as f32, (py / 4096.0 - 1.0) as f32, z as f32, 1.0].map(f32::to_bits));
            v.push([(cx * w) as f32, (cy * h) as f32, 0.0, 1.0].map(f32::to_bits));
        }
        let base = v.as_ptr() as usize;
        self.engine(6, List::Run(0, 4), 1, &|c, a| match a {
            A_VERTEX | A_TEXCOORD => {
                let o = (a == A_TEXCOORD) as usize * 16;
                Fetch { base: base + o, len: 128 - o, stride: 32, size: 4, kind: 0x1406, norm: false, int: false, bgra: false, divisor: 0, value: [0; 4] }
            }
            _ => Fetch::value(c.current_value(a)),
        });
        self.caps = caps;
        (self.x.prog, self.x.bind[0][tex::T_RECT], self.x.sampler[0], self.viewport, self.polygon_mode, self.depth_range) = was;
        self.sh().progs.remove(&n);
        self.sh().tex.remove(&n);
    }

    /// Write depth or stencil values straight in (framebuffer objects).
    pub(crate) fn write_other_fbo(&mut self, which: u32, x: i32, y: i32, w: i32, h: i32, vals: &[u32], mask: u32) {
        let Some((_, d, s, fw, fh, _)) = self.targets() else { return };
        let Some(t) = (if which == 1 { d } else { s }) else { return };
        let c = self.scissor_rect(fw, fh);
        for j in 0..h {
            for i in 0..w {
                let (px, py) = (x + i, y + j);
                if px < c[0] || py < c[1] || px >= c[2] || py >= c[3] {
                    continue;
                }
                let v = vals[(j * w + i) as usize];
                for k in 0..t.samples {
                    let p = t.at(px, py, 0, k);
                    unsafe {
                        if which == 1 {
                            fmt::store(t.f, p, [((v as f64 / DEPTH_MAX) as f32).to_bits(), 0, 0, 0], 15);
                        } else {
                            *p = *p & !(mask as u8) | v as u8 & mask as u8;
                        }
                    }
                }
            }
        }
    }
}

// -----| draw calls |-----

fn count_ok(c: &mut Ctx, mode: u32, count: i32, instances: i32) -> bool {
    let ok = if c.x.core { matches!(mode, 0..=6 | 10..=13) } else { mode <= 13 };
    if !ok {
        c.err(GL_INVALID_ENUM);
        return false;
    }
    if count < 0 || instances < 0 {
        c.err(GL_INVALID_VALUE);
        return false;
    }
    if c.x.core && c.x.vao == 0 {
        c.err(GL_INVALID_OPERATION);
        return false;
    }
    let fbo = c.x.draw_fbo;
    if c.fbo_status(fbo) != 0x8CD5 {
        c.err(GL_INVALID_FRAMEBUFFER);
        return false;
    }
    count > 0 && instances > 0
}

impl Ctx {
    /// Whether the arrays give positions at all.
    fn has_positions(&self) -> bool {
        self.arrays[A_VERTEX].on || self.arrays[A_GENERIC].on || self.sh().progs.get(&self.x.prog).is_some_and(|o| o.linked.as_ref().is_some_and(|l| l.p.vs.is_some()))
    }

    pub(crate) fn draw_arrays(&mut self, mode: u32, first: i32, count: i32, instances: i32) {
        if first < 0 && count >= 0 {
            return self.err(GL_INVALID_VALUE);
        }
        if !count_ok(self, mode, count, instances) || !self.has_positions() {
            return;
        }
        if recording() {
            return self.record_elements(mode, first as usize..first as usize + count as usize);
        }
        if instances == 1 && mode <= GL_POLYGON && !self.modern(mode) {
            return self.draw_elements(mode, first as usize..first as usize + count as usize);
        }
        self.engine(mode, List::Run(first as u32, count as u32), instances as u32, &|c, a| c.fetch(a));
    }

    pub(crate) fn draw_indexed(&mut self, mode: u32, count: i32, kind: u32, at: usize, base: i32, instances: i32) {
        let size = match kind {
            GL_UNSIGNED_BYTE => 1,
            GL_UNSIGNED_SHORT => 2,
            GL_UNSIGNED_INT => 4,
            _ => return self.err(GL_INVALID_ENUM),
        };
        if !count_ok(self, mode, count, instances) || !self.has_positions() {
            return;
        }
        let n = count as usize;
        let (p, n) = if self.x.elements != 0 {
            match self.sh().bufs.get(&self.x.elements) {
                Some(b) if !b.mapped() => (b.data.as_ptr() as usize + at.min(b.data.len()), n.min(b.data.len().saturating_sub(at) / size)),
                Some(_) => return self.err(GL_INVALID_OPERATION),
                None => return,
            }
        } else if self.x.core {
            return self.err(GL_INVALID_OPERATION);
        } else {
            (at, n)
        };
        if p == 0 {
            return;
        }
        let restart = if self.on(RESTART) { Some(self.x.restart) } else { None };
        let ix: Vec<u32> = (0..n).map(|i| unsafe {
            let v = match size {
                1 => *(p as *const u8).add(i) as u32,
                2 => core::ptr::read_unaligned((p as *const u16).add(i)) as u32,
                _ => core::ptr::read_unaligned((p as *const u32).add(i)),
            };
            if Some(v) == restart { v } else { v.wrapping_add(base as u32) }
        }).collect();
        if recording() {
            return self.record_elements(mode, ix.into_iter().map(|i| i as usize));
        }
        if instances == 1 && mode <= GL_POLYGON && !self.modern(mode) {
            return self.draw_elements(mode, ix.into_iter().map(|i| i as usize));
        }
        self.engine(mode, List::Index(&ix), instances as u32, &|c, a| c.fetch(a));
    }
}

#[no_mangle]
pub extern "system" fn glDrawArrays(mode: u32, first: i32, count: i32) {
    outside(|c| c.draw_arrays(mode, first, count, 1))
}
#[no_mangle]
pub unsafe extern "system" fn glDrawElements(mode: u32, count: i32, kind: u32, indices: usize) {
    outside(|c| c.draw_indexed(mode, count, kind, indices, 0, 1))
}
pub extern "system" fn glDrawArraysInstanced(mode: u32, first: i32, count: i32, n: i32) {
    outside(|c| c.draw_arrays(mode, first, count, n))
}
pub extern "system" fn glDrawElementsInstanced(mode: u32, count: i32, kind: u32, ix: usize, n: i32) {
    outside(|c| c.draw_indexed(mode, count, kind, ix, 0, n))
}
pub extern "system" fn glDrawElementsBaseVertex(mode: u32, count: i32, kind: u32, ix: usize, base: i32) {
    outside(|c| c.draw_indexed(mode, count, kind, ix, base, 1))
}
pub extern "system" fn glDrawElementsInstancedBaseVertex(mode: u32, count: i32, kind: u32, ix: usize, n: i32, base: i32) {
    outside(|c| c.draw_indexed(mode, count, kind, ix, base, n))
}
pub extern "system" fn glDrawRangeElements(mode: u32, start: u32, end: u32, count: i32, kind: u32, ix: usize) {
    outside(|c| if end < start { c.err(GL_INVALID_VALUE) } else { c.draw_indexed(mode, count, kind, ix, 0, 1) })
}
pub extern "system" fn glDrawRangeElementsBaseVertex(mode: u32, start: u32, end: u32, count: i32, kind: u32, ix: usize, base: i32) {
    outside(|c| if end < start { c.err(GL_INVALID_VALUE) } else { c.draw_indexed(mode, count, kind, ix, base, 1) })
}
pub unsafe extern "system" fn glMultiDrawArrays(mode: u32, first: *const i32, count: *const i32, n: i32) {
    if n < 0 {
        return with(|c| c.err(GL_INVALID_VALUE));
    }
    (0..n as usize).for_each(|i| unsafe { glDrawArrays(mode, *first.add(i), *count.add(i)) })
}
pub unsafe extern "system" fn glMultiDrawElements(mode: u32, count: *const i32, kind: u32, ix: *const usize, n: i32) {
    if n < 0 {
        return with(|c| c.err(GL_INVALID_VALUE));
    }
    (0..n as usize).for_each(|i| unsafe { glDrawElements(mode, *count.add(i), kind, *ix.add(i)) })
}
pub unsafe extern "system" fn glMultiDrawElementsBaseVertex(mode: u32, count: *const i32, kind: u32, ix: *const usize, n: i32, base: *const i32) {
    if n < 0 {
        return with(|c| c.err(GL_INVALID_VALUE));
    }
    (0..n as usize).for_each(|i| unsafe { glDrawElementsBaseVertex(mode, *count.add(i), kind, *ix.add(i), *base.add(i)) })
}
pub extern "system" fn glPrimitiveRestartIndex(i: u32) {
    with(|c| c.x.restart = i)
}
pub extern "system" fn glProvokingVertex(m: u32) {
    rec!(glProvokingVertex(m));
    outside(|c| if matches!(m, 0x8E4D | 0x8E4E) { c.flush(); c.x.s.provoking_first = m == 0x8E4D } else { c.err(GL_INVALID_ENUM) })
}

// -----| transform feedback |-----

pub extern "system" fn glBeginTransformFeedback(mode: u32) {
    outside(|c| {
        if !matches!(mode, 0 | 1 | 4) {
            return c.err(GL_INVALID_ENUM);
        }
        c.flush();
        let p = c.x.prog;
        let l = c.sh().progs.get(&p).and_then(|o| o.linked.as_ref()).filter(|l| !l.p.feedback.is_empty());
        let Some(l) = l.filter(|_| c.x.tf.is_none()) else { return c.err(GL_INVALID_OPERATION) };
        if (0..l.strides.len()).any(|i| !c.sh().bufs.contains_key(&c.x.tfb[i].buf)) {
            return c.err(GL_INVALID_OPERATION);
        }
        c.x.tf = Some(Tf { mode, used: [0; 4], prog: p });
    })
}
pub extern "system" fn glEndTransformFeedback() {
    outside(|c| {
        c.flush();
        if c.x.tf.take().is_none() {
            c.err(GL_INVALID_OPERATION)
        }
    })
}

// -----| framebuffer operations |-----

#[allow(clippy::too_many_arguments)]
pub extern "system" fn glBlitFramebuffer(sx0: i32, sy0: i32, sx1: i32, sy1: i32, dx0: i32, dy0: i32, dx1: i32, dy1: i32, mask: u32, filter: u32) {
    rec!(glBlitFramebuffer(sx0, sy0, sx1, sy1, dx0, dy0, dx1, dy1, mask, filter));
    outside(|c| {
        if mask & !(GL_COLOR_BUFFER_BIT | GL_DEPTH_BUFFER_BIT | GL_STENCIL_BUFFER_BIT) != 0 {
            return c.err(GL_INVALID_VALUE);
        }
        if !matches!(filter, GL_NEAREST | GL_LINEAR) {
            return c.err(GL_INVALID_ENUM);
        }
        if filter == GL_LINEAR && mask & (GL_DEPTH_BUFFER_BIT | GL_STENCIL_BUFFER_BIT) != 0 {
            return c.err(GL_INVALID_OPERATION);
        }
        c.flush();
        let rn = c.x.read_fbo;
        if c.fbo_status(rn) != 0x8CD5 {
            return c.err(GL_INVALID_FRAMEBUFFER);
        }
        let Some((color, d, s, w, h, samples)) = c.targets() else { return };
        let clip = c.scissor_rect(w, h);
        // (A buffer missing on one side: nothing happens to it.)
        let err = c.error;
        let mut jobs: Vec<(Surf, Surf, bool)> = Vec::new();
        if mask & GL_COLOR_BUFFER_BIT != 0 {
            if let Some(r) = c.read_surface(Class::Color) {
                for o in color.iter().flatten() {
                    if r.f.integer() != o.f.integer() || (r.f.integer() && (r.f.signed() != o.f.signed() || filter == GL_LINEAR)) {
                        return c.err(GL_INVALID_OPERATION);
                    }
                    jobs.push((r, *o, true));
                }
            }
        }
        if let (true, Some(d)) = (mask & GL_DEPTH_BUFFER_BIT != 0, d) {
            if let Some(r) = c.read_surface(Class::Depth) {
                if r.f != d.f {
                    return c.err(GL_INVALID_OPERATION);
                }
                jobs.push((r, d, false));
            }
        }
        if let (true, Some(s)) = (mask & GL_STENCIL_BUFFER_BIT != 0, s) {
            if let Some(r) = c.read_surface(Class::Stencil) {
                jobs.push((r, s, false));
            }
        }
        c.error = err;
        let same = (sx1 - sx0).abs() == (dx1 - dx0).abs() && (sy1 - sy0).abs() == (dy1 - dy0).abs();
        if jobs.iter().any(|(r, o, _)| (r.samples > 1 && !same) || (samples > 1 && r.samples > 1 && r.samples != o.samples) || (samples > 1 && r.samples == 1 && !same)) {
            return c.err(GL_INVALID_OPERATION);
        }
        let srgb = c.on(SRGB);
        for (r, o, col) in jobs {
            blit(&r, &o, [sx0, sy0, sx1, sy1], [dx0, dy0, dx1, dy1], clip, filter == GL_LINEAR && !same, col, srgb);
        }
    })
}

#[allow(clippy::too_many_arguments)]
fn blit(r: &Surf, o: &Surf, s: [i32; 4], d: [i32; 4], clip: [i32; 4], linear: bool, color: bool, srgb: bool) {
    let (x0, x1) = (d[0].min(d[2]).max(clip[0]), d[0].max(d[2]).min(clip[2]));
    let (y0, y1) = (d[1].min(d[3]).max(clip[1]), d[1].max(d[3]).min(clip[3]));
    if x0 >= x1 || y0 >= y1 || s[0] == s[2] || s[1] == s[3] {
        return;
    }
    // Source position of a destination centre.
    let map = |p: i32, d0: i32, d1: i32, s0: i32, s1: i32| (p as f64 + 0.5 - d0 as f64) / (d1 - d0) as f64 * (s1 - s0) as f64 + s0 as f64;
    // The encoded bytes go across as they are unless conversion is on.
    let raw = r.f.k == K::Srgb && !(srgb && color);
    let get = |x: i32, y: i32, k: i32| -> [u32; 4] {
        let p = r.at(x, y, 0, k);
        if raw {
            let b = unsafe { *(p as *const [u8; 4]) };
            return b.map(|b| (b as f32 / 255.0).to_bits());
        }
        unsafe { fmt::load(r.f, p) }
    };
    // A row at a time first, in case source and destination are one.
    let mut out: Vec<([u32; 4], i32)> = Vec::with_capacity((x1 - x0) as usize * o.samples as usize);
    let up = !(r.p == o.p && s[1] < d[1]);
    let rows: Vec<i32> = if up { (y0..y1).collect() } else { (y0..y1).rev().collect() };
    for y in rows {
        out.clear();
        let fy = map(y, d[1], d[3], s[1], s[3]);
        for x in x0..x1 {
            let fx = map(x, d[0], d[2], s[0], s[2]);
            let (ix, iy) = (floor(fx) as i32, floor(fy) as i32);
            for k in 0..o.samples {
                if ix < 0 || iy < 0 || ix >= r.w || iy >= r.h {
                    out.push(([0; 4], 0));
                    continue;
                }
                let v = if linear && color {
                    let cx = |v: i32| v.clamp(s[0].min(s[2]).max(0), s[0].max(s[2]).min(r.w) - 1);
                    let cy = |v: i32| v.clamp(s[1].min(s[3]).max(0), s[1].max(s[3]).min(r.h) - 1);
                    let (ax, ay) = (floor(fx - 0.5), floor(fy - 0.5));
                    let (tx, ty) = ((fx - 0.5 - ax) as f32, (fy - 0.5 - ay) as f32);
                    let (ax, ay) = (ax as i32, ay as i32);
                    let q = [get(cx(ax), cy(ay), 0), get(cx(ax + 1), cy(ay), 0), get(cx(ax), cy(ay + 1), 0), get(cx(ax + 1), cy(ay + 1), 0)].map(|v| v.map(f32::from_bits));
                    core::array::from_fn(|i| {
                        let a = q[0][i] + (q[1][i] - q[0][i]) * tx;
                        let b = q[2][i] + (q[3][i] - q[2][i]) * tx;
                        (a + (b - a) * ty).to_bits()
                    })
                } else if r.samples > 1 && o.samples == 1 && color && !r.f.integer() {
                    // Resolving: the samples' mean.
                    let mut m = [0f32; 4];
                    for k in 0..r.samples {
                        get(ix, iy, k).iter().zip(m.iter_mut()).for_each(|(v, m)| *m += f32::from_bits(*v) / r.samples as f32);
                    }
                    m.map(f32::to_bits)
                } else {
                    get(ix, iy, if r.samples > 1 && o.samples > 1 { k } else { 0 })
                };
                out.push((v, 1));
            }
        }
        for (i, (v, ok)) in out.iter().enumerate() {
            if *ok == 0 {
                continue;
            }
            let (x, k) = (x0 + i as i32 / o.samples, i as i32 % o.samples);
            let mut v = *v;
            if o.srgb && color {
                v.iter_mut().take(3).for_each(|x| *x = fmt::linear_to_srgb(f32::from_bits(*x)).to_bits());
            }
            unsafe { fmt::store(o.f, o.at(x, y, 0, k), v, if o.base == Base::Rgb { 7 } else { 15 }) };
        }
    }
}

/// glClearBuffer*: one buffer, with a value of the buffer's own type.
fn clear_buffer(buffer: u32, n: i32, v: [u32; 4], kind: u32) {
    rec!(clear_buffer(buffer, n, v, kind));
    outside(|c| {
        let ok = match (buffer, kind) {
            (0x1800, _) => (0..8).contains(&n),
            (0x1801, 0x1406) | (0x1802, 0x1404) | (0x84F9, 0x84F9) => n == 0,
            _ => return c.err(GL_INVALID_ENUM),
        };
        if !ok {
            return c.err(GL_INVALID_VALUE);
        }
        c.flush();
        if c.on(DISCARD) {
            return;
        }
        let Some((color, d, s, ..)) = c.targets() else { return };
        if buffer == 0x1800 {
            if let Some(t) = &color[n as usize] {
                let m = c.color_masks()[n as usize] as u32;
                let mut v = v;
                if t.srgb {
                    v.iter_mut().take(3).for_each(|x| *x = fmt::linear_to_srgb(f32::from_bits(*x)).to_bits());
                }
                c.fill(t, v, m);
            }
            return;
        }
        if let (true, Some(d), true) = (buffer != 0x1802, &d, c.depth_mask) {
            c.fill(d, [v[0], 0, 0, 0], 15);
        }
        if let (true, Some(s)) = (buffer != 0x1801, &s) {
            c.fill_stencil(s, if buffer == 0x1802 { v[0] } else { v[1] });
        }
    })
}
unsafe fn clear_words(buffer: u32, v: *const u32) -> [u32; 4] {
    core::array::from_fn(|i| if i == 0 || buffer == 0x1800 { unsafe { *v.add(i) } } else { 0 })
}
pub unsafe extern "system" fn glClearBufferfv(b: u32, n: i32, v: *const f32) { clear_buffer(b, n, unsafe { clear_words(b, v as *const u32) }, 0x1406) }
pub unsafe extern "system" fn glClearBufferiv(b: u32, n: i32, v: *const i32) { clear_buffer(b, n, unsafe { clear_words(b, v as *const u32) }, 0x1404) }
pub unsafe extern "system" fn glClearBufferuiv(b: u32, n: i32, v: *const u32) { clear_buffer(b, n, unsafe { clear_words(b, v) }, 0x1405) }
pub extern "system" fn glClearBufferfi(b: u32, n: i32, d: f32, s: i32) { clear_buffer(b, n, [d.to_bits(), s as u32, 0, 0], 0x84F9) }

pub unsafe extern "system" fn glDrawBuffers(n: i32, bufs: *const u32) {
    if n < 0 || n > MAX_COLOR as i32 {
        return with(|c| c.err(GL_INVALID_VALUE));
    }
    let v: Vec<u32> = (0..n as usize).map(|i| unsafe { *bufs.add(i) }).collect();
    draw_buffers(v)
}
fn draw_buffers(v: Vec<u32>) {
    let k = v.clone();
    rec!(draw_buffers(k.clone()));
    outside(|c| {
        c.flush();
        let color = |b: u32| (0x8CE0..0x8CE0 + MAX_COLOR as u32).contains(&b);
        for (i, &b) in v.iter().enumerate() {
            let named = b == 0 || color(b) || (0x400..=0x403).contains(&b);
            if !named {
                return c.err(if (0x8CE8..=0x8CFF).contains(&b) { GL_INVALID_OPERATION } else { GL_INVALID_ENUM });
            }
            if b != 0 && (v[..i].contains(&b) || color(b) != (c.x.draw_fbo != 0)) {
                return c.err(GL_INVALID_OPERATION);
            }
        }
        if c.x.draw_fbo != 0 {
            if let Some(f) = c.fbo(0x8CA9) {
                f.draw = core::array::from_fn(|i| v.get(i).copied().unwrap_or(0));
            }
            return;
        }
        // The window has one colour buffer to draw to; output 0's.
        c.draw_none = v.first().is_none_or(|&b| b == 0);
        c.draw_front = c.double && v.first().is_some_and(|&b| b == 0x400);
    })
}

// -----| blending and masks |-----

fn factor_ok(f: u32) -> bool {
    matches!(f, 0 | 1 | 0x300..=0x308 | 0x8001..=0x8004 | 0x88F9..=0x88FB | 0x8589)
}
fn blend_func(i: Option<u32>, src: [u32; 2], dst: [u32; 2]) {
    rec!(blend_func(i, src, dst));
    outside(|c| {
        // (SRC_ALPHA_SATURATE is no destination factor.)
        if !src.iter().all(|&f| factor_ok(f)) || !dst.iter().all(|&f| factor_ok(f) && f != 0x308) {
            return c.err(GL_INVALID_ENUM);
        }
        if i.is_some_and(|i| i as usize >= MAX_COLOR) {
            return c.err(GL_INVALID_VALUE);
        }
        for (k, b) in c.x.s.blend.iter_mut().enumerate() {
            if i.is_none_or(|i| i as usize == k) {
                (b.src, b.dst) = (src, dst);
            }
        }
        c.blend_src = c.x.s.blend[0].src[0];
        c.blend_dst = c.x.s.blend[0].dst[0];
    })
}
#[no_mangle]
pub extern "system" fn glBlendFunc(s: u32, d: u32) {
    blend_func(None, [s; 2], [d; 2])
}
pub extern "system" fn glBlendFuncSeparate(s: u32, d: u32, sa: u32, da: u32) {
    blend_func(None, [s, sa], [d, da])
}
pub extern "system" fn glBlendEquationSeparate(rgb: u32, alpha: u32) {
    rec!(glBlendEquationSeparate(rgb, alpha));
    let ok = |e: u32| matches!(e, 0x8006..=0x8008 | 0x800A | 0x800B);
    outside(|c| if ok(rgb) && ok(alpha) { c.x.s.blend.iter_mut().for_each(|b| b.eq = [rgb, alpha]) } else { c.err(GL_INVALID_ENUM) })
}
pub extern "system" fn glBlendEquation(e: u32) {
    glBlendEquationSeparate(e, e)
}
pub extern "system" fn glBlendColor(r: f32, g: f32, b: f32, a: f32) {
    rec!(glBlendColor(r, g, b, a));
    outside(|c| c.x.s.blend_color = [r, g, b, a])
}
pub extern "system" fn glColorMaski(i: u32, r: u8, g: u8, b: u8, a: u8) {
    rec!(glColorMaski(i, r, g, b, a));
    outside(|c| {
        if i as usize >= MAX_COLOR {
            return c.err(GL_INVALID_VALUE);
        }
        c.x.s.masks[i as usize] = [r != 0, g != 0, b != 0, a != 0];
        if i == 0 {
            c.color_mask = c.x.s.masks[0];
        }
    })
}
fn cap_i(cap: u32, i: u32, on: bool) {
    rec!(cap_i(cap, i, on));
    outside(|c| {
        if cap != GL_BLEND {
            return c.err(GL_INVALID_ENUM);
        }
        if i as usize >= MAX_COLOR {
            return c.err(GL_INVALID_VALUE);
        }
        c.x.s.blend_on[i as usize] = on;
        if i == 0 {
            c.caps.retain(|&x| x != GL_BLEND);
            if on {
                c.caps.push(GL_BLEND);
            }
        }
    })
}
pub extern "system" fn glEnablei(cap: u32, i: u32) { cap_i(cap, i, true) }
pub extern "system" fn glDisablei(cap: u32, i: u32) { cap_i(cap, i, false) }
pub extern "system" fn glIsEnabledi(cap: u32, i: u32) -> u8 {
    with(|c| {
        if cap != GL_BLEND || i as usize >= MAX_COLOR {
            c.err(if cap != GL_BLEND { GL_INVALID_ENUM } else { GL_INVALID_VALUE });
            return 0;
        }
        c.x.s.blend_on[i as usize] as u8
    })
}

// -----| stencil |-----

pub extern "system" fn glStencilFuncSeparate(face: u32, func: u32, r: i32, mask: u32) {
    rec!(glStencilFuncSeparate(face, func, r, mask));
    outside(|c| {
        if !is_func(func) || !matches!(face, GL_FRONT | GL_BACK | GL_FRONT_AND_BACK) {
            return c.err(GL_INVALID_ENUM);
        }
        let v = [func, r.clamp(0, 255) as u32, mask];
        if face != GL_BACK {
            c.stencil[..3].copy_from_slice(&v);
        }
        if face != GL_FRONT {
            c.x.s.back[..3].copy_from_slice(&v);
        }
    })
}
pub extern "system" fn glStencilOpSeparate(face: u32, a: u32, b: u32, d: u32) {
    rec!(glStencilOpSeparate(face, a, b, d));
    outside(|c| {
        if ![a, b, d].iter().all(|&o| stencil_op_ok(o)) || !matches!(face, GL_FRONT | GL_BACK | GL_FRONT_AND_BACK) {
            return c.err(GL_INVALID_ENUM);
        }
        if face != GL_BACK {
            c.stencil[4..].copy_from_slice(&[a, b, d]);
        }
        if face != GL_FRONT {
            c.x.s.back[4..].copy_from_slice(&[a, b, d]);
        }
    })
}
pub extern "system" fn glStencilMaskSeparate(face: u32, m: u32) {
    rec!(glStencilMaskSeparate(face, m));
    outside(|c| {
        if !matches!(face, GL_FRONT | GL_BACK | GL_FRONT_AND_BACK) {
            return c.err(GL_INVALID_ENUM);
        }
        if face != GL_BACK {
            c.stencil[3] = m;
        }
        if face != GL_FRONT {
            c.x.s.back[3] = m;
        }
    })
}

// -----| points, coverage, clamping |-----

fn point_param(name: u32, v: [f32; 3]) {
    rec!(point_param(name, v));
    outside(|c| {
        let core = c.x.core;
        let p = &mut c.x.s.point;
        match name {
            0x8126 | 0x8127 | 0x8128 if v[0] < 0.0 => c.err(GL_INVALID_VALUE),
            0x8126 if !core => p.min = v[0],
            0x8127 if !core => p.max = v[0],
            0x8128 => p.fade = v[0],
            0x8129 if !core => p.atten = v,
            0x8CA0 if matches!(v[0] as u32, 0x8CA1 | 0x8CA2) => p.lower = v[0] as u32 == 0x8CA1,
            _ => c.err(GL_INVALID_ENUM),
        }
    })
}
pub extern "system" fn glPointParameterf(n: u32, v: f32) { if n == 0x8129 { with(|c| c.err(GL_INVALID_ENUM)) } else { point_param(n, [v, 0.0, 0.0]) } }
pub extern "system" fn glPointParameteri(n: u32, v: i32) { glPointParameterf(n, v as f32) }
pub unsafe extern "system" fn glPointParameterfv(n: u32, v: *const f32) { point_param(n, core::array::from_fn(|i| if i == 0 || n == 0x8129 { unsafe { *v.add(i) } } else { 0.0 })) }
pub unsafe extern "system" fn glPointParameteriv(n: u32, v: *const i32) { point_param(n, core::array::from_fn(|i| if i == 0 || n == 0x8129 { (unsafe { *v.add(i) }) as f32 } else { 0.0 })) }
pub extern "system" fn glSampleCoverage(v: f32, inv: u8) {
    rec!(glSampleCoverage(v, inv));
    outside(|c| c.x.s.coverage = (clamp01(v), inv != 0))
}
pub extern "system" fn glSampleMaski(i: u32, m: u32) {
    rec!(glSampleMaski(i, m));
    outside(|c| if i == 0 { c.x.s.sample_mask = m } else { c.err(GL_INVALID_VALUE) })
}
pub unsafe extern "system" fn glGetMultisamplefv(name: u32, i: u32, out: *mut f32) {
    outside(|c| {
        if name != 0x8E50 {
            return c.err(GL_INVALID_ENUM);
        }
        let n = c.targets().map_or(1, |t| t.5);
        if i as i32 >= n {
            return c.err(GL_INVALID_VALUE);
        }
        let p = if n == 1 { [128, 128] } else { rast::SAMPLE_POS[i as usize] };
        unsafe {
            *out = p[0] as f32 / 256.0;
            *out.add(1) = p[1] as f32 / 256.0;
        }
    })
}
pub extern "system" fn glClampColor(target: u32, v: u32) {
    rec!(glClampColor(target, v));
    outside(|c| {
        if !matches!(target, 0x891A..=0x891C) || !matches!(v, 0 | 1 | 0x891D) || (c.x.core && target != 0x891C) {
            return c.err(GL_INVALID_ENUM);
        }
        c.x.s.clamp[target as usize - 0x891A] = v;
    })
}

// -----| the rest of GL 1.3 and 1.4 |-----

fn fog_coord(v: f32) {
    legacy!();
    rec!(fog_coord(v));
    with(|c| c.x.s.fog_coord = v)
}
pub extern "system" fn glFogCoordf(v: f32) { fog_coord(v) }
pub extern "system" fn glFogCoordd(v: f64) { fog_coord(v as f32) }
pub unsafe extern "system" fn glFogCoordfv(v: *const f32) { fog_coord(unsafe { *v }) }
pub unsafe extern "system" fn glFogCoorddv(v: *const f64) { fog_coord((unsafe { *v }) as f32) }

fn second(r: f32, g: f32, b: f32) {
    legacy!();
    rec!(second(r, g, b));
    with(|c| c.x.s.second = [r, g, b, 1.0])
}
macro_rules! seconds {
    ($($n:ident, $v:ident, $t:ty, $f:expr;)*) => {
        $(pub extern "system" fn $n(r: $t, g: $t, b: $t) { let f = $f; second(f(r), f(g), f(b)) }
        pub unsafe extern "system" fn $v(p: *const $t) { let f = $f; unsafe { second(f(*p), f(*p.add(1)), f(*p.add(2))) } })*
    };
}
seconds! {
    glSecondaryColor3f, glSecondaryColor3fv, f32, |x| x;
    glSecondaryColor3d, glSecondaryColor3dv, f64, |x| x as f32;
    glSecondaryColor3b, glSecondaryColor3bv, i8, |x| (2.0 * x as f32 + 1.0) / 255.0;
    glSecondaryColor3s, glSecondaryColor3sv, i16, |x| (2.0 * x as f32 + 1.0) / 65535.0;
    glSecondaryColor3i, glSecondaryColor3iv, i32, |x| ((2.0 * x as f64 + 1.0) / 4294967295.0) as f32;
    glSecondaryColor3ub, glSecondaryColor3ubv, u8, |x| x as f32 / 255.0;
    glSecondaryColor3us, glSecondaryColor3usv, u16, |x| x as f32 / 65535.0;
    glSecondaryColor3ui, glSecondaryColor3uiv, u32, |x| (x as f64 / 4294967295.0) as f32;
}

pub extern "system" fn glFogCoordPointer(kind: u32, stride: i32, p: usize) {
    if !matches!(kind, 0x1406 | 0x140A | 0x140B) {
        return with(|c| c.err(GL_INVALID_ENUM));
    }
    pointer(A_FOG, 1, kind, stride, p)
}
pub extern "system" fn glSecondaryColorPointer(size: i32, kind: u32, stride: i32, p: usize) {
    pointer(A_SECOND, size, kind, stride, p)
}

fn window_pos(x: f32, y: f32, z: f32) {
    legacy!();
    rec!(window_pos(x, y, z));
    outside(|c| {
        let [n, f] = c.depth_range;
        let z = n + clamp01(z) * (f - n);
        c.raster = pixels::Raster { valid: true, win: [x as f64, y as f64, z as f64], color: c.color.map(clamp01), tc: c.tc[0], dist: 0.0 };
    })
}
macro_rules! window_poses {
    ($($a:ident, $av:ident, $b:ident, $bv:ident, $t:ty;)*) => {
        $(pub extern "system" fn $a(x: $t, y: $t) { window_pos(x as f32, y as f32, 0.0) }
        pub unsafe extern "system" fn $av(p: *const $t) { unsafe { window_pos(*p as f32, *p.add(1) as f32, 0.0) } }
        pub extern "system" fn $b(x: $t, y: $t, z: $t) { window_pos(x as f32, y as f32, z as f32) }
        pub unsafe extern "system" fn $bv(p: *const $t) { unsafe { window_pos(*p as f32, *p.add(1) as f32, *p.add(2) as f32) } })*
    };
}
window_poses! {
    glWindowPos2f, glWindowPos2fv, glWindowPos3f, glWindowPos3fv, f32;
    glWindowPos2d, glWindowPos2dv, glWindowPos3d, glWindowPos3dv, f64;
    glWindowPos2i, glWindowPos2iv, glWindowPos3i, glWindowPos3iv, i32;
    glWindowPos2s, glWindowPos2sv, glWindowPos3s, glWindowPos3sv, i16;
}

fn transposed<T: Copy>(m: *const T, f: impl Fn(T) -> f32) -> Mat {
    core::array::from_fn(|i| f(unsafe { *m.add((i % 4) * 4 + i / 4) }))
}
pub unsafe extern "system" fn glLoadTransposeMatrixf(m: *const f32) { load_matrix(transposed(m, |x| x), false) }
pub unsafe extern "system" fn glLoadTransposeMatrixd(m: *const f64) { load_matrix(transposed(m, |x| x as f32), false) }
pub unsafe extern "system" fn glMultTransposeMatrixf(m: *const f32) { load_matrix(transposed(m, |x| x), true) }
pub unsafe extern "system" fn glMultTransposeMatrixd(m: *const f64) { load_matrix(transposed(m, |x| x as f32), true) }

// -----| packed vertices (GL 3.3's compatibility profile) |-----

macro_rules! packed {
    ($($n:ident, $v:ident, $norm:expr, $k:expr, $call:expr;)*) => {
        $(pub extern "system" fn $n(kind: u32, v: u32) {
            if let Some(f) = unpack_1010102(kind, $norm, v) {
                let g = |i: usize| if i < $k { f[i] } else if i == 3 { 1.0 } else { 0.0 };
                let call = $call;
                call([g(0), g(1), g(2), g(3)])
            }
        }
        pub unsafe extern "system" fn $v(kind: u32, v: *const u32) { $n(kind, unsafe { *v }) })*
    };
}
packed! {
    glVertexP2ui, glVertexP2uiv, false, 2, |v: [f32; 4]| glVertex4f(v[0], v[1], v[2], v[3]);
    glVertexP3ui, glVertexP3uiv, false, 3, |v: [f32; 4]| glVertex4f(v[0], v[1], v[2], v[3]);
    glVertexP4ui, glVertexP4uiv, false, 4, |v: [f32; 4]| glVertex4f(v[0], v[1], v[2], v[3]);
    glTexCoordP1ui, glTexCoordP1uiv, false, 1, |v: [f32; 4]| glTexCoord4f(v[0], v[1], v[2], v[3]);
    glTexCoordP2ui, glTexCoordP2uiv, false, 2, |v: [f32; 4]| glTexCoord4f(v[0], v[1], v[2], v[3]);
    glTexCoordP3ui, glTexCoordP3uiv, false, 3, |v: [f32; 4]| glTexCoord4f(v[0], v[1], v[2], v[3]);
    glTexCoordP4ui, glTexCoordP4uiv, false, 4, |v: [f32; 4]| glTexCoord4f(v[0], v[1], v[2], v[3]);
    glNormalP3ui, glNormalP3uiv, true, 3, |v: [f32; 4]| glNormal3f(v[0], v[1], v[2]);
    glColorP3ui, glColorP3uiv, true, 3, |v: [f32; 4]| glColor4f(v[0], v[1], v[2], 1.0);
    glColorP4ui, glColorP4uiv, true, 4, |v: [f32; 4]| glColor4f(v[0], v[1], v[2], v[3]);
    glSecondaryColorP3ui, glSecondaryColorP3uiv, true, 3, |v: [f32; 4]| second(v[0], v[1], v[2]);
}
macro_rules! packed_multi {
    ($($n:ident, $v:ident, $k:expr;)*) => {
        $(pub extern "system" fn $n(unit: u32, kind: u32, v: u32) {
            if let Some(f) = unpack_1010102(kind, false, v) {
                let g = |i: usize| if i < $k { f[i] } else if i == 3 { 1.0 } else { 0.0 };
                ext::multi_tc(unit, g(0), g(1), g(2), g(3))
            }
        }
        pub unsafe extern "system" fn $v(unit: u32, kind: u32, v: *const u32) { $n(unit, kind, unsafe { *v }) })*
    };
}
packed_multi! {
    glMultiTexCoordP1ui, glMultiTexCoordP1uiv, 1; glMultiTexCoordP2ui, glMultiTexCoordP2uiv, 2;
    glMultiTexCoordP3ui, glMultiTexCoordP3uiv, 3; glMultiTexCoordP4ui, glMultiTexCoordP4uiv, 4;
}

// -----| texture environments |-----

/// glTexEnv for what GL 1.3 to 2.0 added; false if it's GL 1.1's.
pub fn tex_env(target: u32, name: u32, v: f32) -> bool {
    let known = target != GL_TEXTURE_ENV || !matches!(name, GL_TEXTURE_ENV_MODE | GL_TEXTURE_ENV_COLOR);
    if !known {
        return false;
    }
    set_env(target, name, v);
    true
}
fn set_env(target: u32, name: u32, v: f32) {
    rec!(set_env(target, name, v));
    outside(|c| {
        let u = c.unit;
        let e = v as u32;
        c.flush();
        if u >= UNITS {
            return c.err(GL_INVALID_OPERATION);
        }
        match (target, name) {
            (0x8500, 0x8501) => c.x.s.lod_bias[u] = v,
            (POINT_SPRITE, 0x8862) => c.x.s.coord_replace[u] = v != 0.0,
            (GL_TEXTURE_ENV, _) => {
                let k = &mut c.x.s.combine[u];
                let src = |e: u32| matches!(e, 0x1702 | 0x8576..=0x8578 | 0x84C0..=0x84C7);
                let func = |e: u32, rgb: bool| matches!(e, 0x1E01 | 0x2100 | 0x0104 | 0x8574 | 0x8575 | 0x84E7) || (rgb && matches!(e, 0x86AE | 0x86AF));
                let ok = match name {
                    0x8571 if func(e, true) => { k.rgb = e; true }
                    0x8572 if func(e, false) => { k.alpha = e; true }
                    0x8580..=0x8582 if src(e) => { k.src[0][name as usize - 0x8580] = e; true }
                    0x8588..=0x858A if src(e) => { k.src[1][name as usize - 0x8588] = e; true }
                    0x8590..=0x8592 if matches!(e, 0x300..=0x303) => { k.op[0][name as usize - 0x8590] = e; true }
                    0x8598..=0x859A if matches!(e, 0x302 | 0x303) => { k.op[1][name as usize - 0x8598] = e; true }
                    0x8573 | 0x0D1C => {
                        if v != 1.0 && v != 2.0 && v != 4.0 {
                            return c.err(GL_INVALID_VALUE);
                        }
                        k.scale[(name == 0x0D1C) as usize] = e;
                        true
                    }
                    _ => false,
                };
                if !ok {
                    c.err(GL_INVALID_ENUM);
                }
            }
            _ => c.err(GL_INVALID_ENUM),
        }
    })
}
pub fn get_env(c: &Ctx, target: u32, name: u32) -> Option<f64> {
    let u = c.unit.min(UNITS - 1);
    let k = &c.x.s.combine[u];
    Some(match (target, name) {
        (0x8500, 0x8501) => c.x.s.lod_bias[u] as f64,
        (POINT_SPRITE, 0x8862) => c.x.s.coord_replace[u] as u32 as f64,
        (GL_TEXTURE_ENV, n) => (match n {
            0x8571 => k.rgb,
            0x8572 => k.alpha,
            0x8580..=0x8582 => k.src[0][n as usize - 0x8580],
            0x8588..=0x858A => k.src[1][n as usize - 0x8588],
            0x8590..=0x8592 => k.op[0][n as usize - 0x8590],
            0x8598..=0x859A => k.op[1][n as usize - 0x8598],
            0x8573 => k.scale[0],
            0x0D1C => k.scale[1],
            _ => return None,
        }) as f64,
        _ => return None,
    })
}
