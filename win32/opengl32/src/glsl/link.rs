//! Linking: stages checked against each other, uniforms, attributes and
//! outputs given their places.

use alloc::collections::BTreeMap;
use alloc::string::{String, ToString};
use alloc::sync::Arc;
use alloc::vec::Vec;
use alloc::{format, vec};

use super::ast::Interp;
use super::gen::{array_stride, offsets, Kind, StageCode};
use super::ir::*;
use super::lex::Log;
use super::types::*;
use super::{link_stage, Shader, Stage};

pub const MAX_ATTRIBS: usize = 16;
pub const MAX_VARYING: usize = 64;
pub const MAX_UNIFORMS: usize = 4096;
pub const MAX_BLOCKS: usize = 14;
pub const MAX_DRAW_BUFFERS: usize = 8;

/// A scalar variable of basic type, or an array of them, inside a variable.
#[derive(Clone, Debug)]
pub struct Leaf {
    pub name: String,
    /// The element's type, and how many (1 and not an array: `arr` false).
    pub ty: Ty,
    pub count: u32,
    pub arr: bool,
    /// First scalar.
    pub at: usize,
}

/// `ty`'s leaves under `name`, structs and arrays of structs taken apart.
pub fn flatten(name: &str, ty: &Ty, at: usize, out: &mut Vec<Leaf>) {
    match (&ty.b, ty.arr) {
        (B::Struct(_), Some(n)) => {
            let e = ty.elem();
            for i in 0..n {
                flatten(&format!("{name}[{i}]"), &e, at + i as usize * e.size(), out);
            }
        }
        (B::Struct(s), None) => {
            let mut o = at;
            for f in &s.fields {
                flatten(&format!("{name}.{}", f.name), &f.ty, o, out);
                o += f.ty.size();
            }
        }
        _ => out.push(Leaf { name: name.to_string(), ty: ty.elem(), count: ty.arr.unwrap_or(1), arr: ty.arr.is_some(), at }),
    }
}

#[derive(Clone, Debug)]
pub struct Uniform {
    /// As glGetActiveUniform gives it (arrays end in [0]).
    pub name: String,
    pub ty: Ty,
    pub count: u32,
    pub arr: bool,
    /// Its scalars in the program's values (not for block members).
    pub at: usize,
    pub location: i32,
    /// Its block, byte offset, array stride, matrix stride, row-major.
    pub block: Option<(u32, u32, u32, u32, bool)>,
}

#[derive(Clone, Debug)]
pub struct UBlock {
    pub name: String,
    pub size: u32,
    pub uniforms: Vec<u32>,
    /// Used by the vertex, geometry, fragment stage.
    pub by: [bool; 3],
}

#[derive(Clone, Debug)]
pub struct Attrib {
    pub name: String,
    pub ty: Ty,
    pub count: u32,
    /// -1 for the built-in ones.
    pub location: i32,
    pub reg: u16,
    pub builtin: bool,
}

/// One scalar from a stage to the next.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Link {
    pub from: u16,
    /// Read instead for back faces (two-sided colours). To a geometry
    /// shader: registers from one vertex's to the next's.
    pub back: u16,
    /// The consumer's register; for a geometry shader, vertex 0's.
    pub to: u16,
    pub interp: Interp,
    pub centroid: bool,
    /// One of the built-in colours: glShadeModel applies.
    pub color: bool,
    /// gl_TexCoord[n]'s component k as 4 n + k + 1 (point sprites replace
    /// it), 0 for others.
    pub tc: u8,
}

/// A stage ready to run.
pub struct Unit {
    pub code: Code,
    /// Registers with constant values.
    pub consts: Vec<(u16, u32)>,
    /// Registers from the program's values (offset), built-in ones from the
    /// fixed-function state (see `Program::builtins`).
    pub uniforms: Vec<(u16, u32)>,
    /// Registers from uniform blocks: (register, block, offset, bool).
    pub ubos: Vec<(u16, u32, u32, bool)>,
    /// Variables that start at 0.
    pub zeroed: Vec<u16>,
    /// Stage's block numbers as the program's.
    pub blocks: Vec<u32>,
    pub c: StageCode,
    /// Registers some instruction reads.
    pub read: Vec<bool>,
}

impl Unit {
    /// The first register of built-in variable `name`, if it's used.
    pub fn builtin(&self, name: &str) -> Option<u16> {
        self.c.globals.iter().find(|g| g.builtin && &*g.name == name).and_then(|g| g.base)
    }
}

#[derive(Default)]
pub struct Program {
    pub vs: Option<Arc<Unit>>,
    pub gs: Option<Arc<Unit>>,
    pub fs: Option<Arc<Unit>>,
    pub uniforms: Vec<Uniform>,
    pub blocks: Vec<UBlock>,
    /// (uniform, element) by location.
    pub locations: Vec<(u32, u32)>,
    pub init: Vec<u32>,
    /// Built-in uniforms' leaves: name and first scalar, type, count.
    pub builtins: Vec<Leaf>,
    pub attribs: Vec<Attrib>,
    pub vs_gs: Vec<Link>,
    pub to_fs: Vec<Link>,
    /// Fragment outputs: draw buffer, index, register, components, type.
    pub outs: Vec<(u32, u32, u16, u8, B)>,
    /// Names of user outputs with their numbers.
    pub out_names: Vec<(String, u32, u32)>,
    pub depth_out: Option<u16>,
    /// Captured varyings: name, type, count, registers.
    pub feedback: Vec<(String, Ty, u32, Vec<u16>)>,
    /// gl_FragColor goes to every draw buffer.
    pub broadcast: bool,
}

fn reads_of(c: &StageCode) -> Vec<bool> {
    let mut r = vec![false; c.code.nregs];
    let mut set = |x: u16| {
        if let Some(b) = r.get_mut(x as usize) {
            *b = true;
        }
    };
    for i in &c.code.ins {
        let rd = reads(i.op);
        for k in 0..i.n.min(4) as usize {
            if rd & 1 != 0 {
                set(i.a[k]);
            }
            if rd & 2 != 0 && !matches!(i.op, Op::LdI | Op::LdU) {
                set(i.b[k]);
            }
            if rd & 4 != 0 {
                set(i.c[k]);
            }
        }
        if i.op == Op::LdI {
            for x in i.imm..i.imm + i.b[0] as u32 {
                set(x as u16);
            }
        }
        // (Masked writes keep some lanes: what was there counts as read.)
        if i.op == Op::MovM {
            i.d[..i.n.min(4) as usize].iter().for_each(|&x| set(x));
        }
    }
    for t in &c.code.tex {
        t.coord.iter().chain(&t.dx).chain(&t.dy).chain(&[t.samp, t.cmp, t.lod]).for_each(|&x| set(x));
    }
    r
}

/// The output leaves a stage offers, and the inputs a stage takes.
fn io(c: &StageCode, kind: Kind) -> Vec<(Leaf, u16, bool, Interp, bool)> {
    let mut out = Vec::new();
    for g in &c.globals {
        if g.kind != kind {
            continue;
        }
        let mut l = Vec::new();
        flatten(&g.name, &g.ty, 0, &mut l);
        for x in l {
            out.push((x, g.base.unwrap_or(u16::MAX), g.builtin, g.interp, g.centroid));
        }
    }
    out
}

/// What `to` (a geometry or fragment shader) reads from `from`.
pub fn connect(from: &Unit, to: &Unit, stage: Stage, log: &mut Log) -> Option<Vec<Link>> {
    let mut links = Vec::new();
    let outs = io(&from.c, Kind::Out);
    let mut seen: Vec<String> = Vec::new();
    let mut bad = false;
    if stage == Stage::Geometry {
        // Inputs are arrays: element 0's leaves name the outputs.
        for g in to.c.globals.iter().filter(|g| g.kind == Kind::In && g.base.is_some() && &*g.name != "gl_PrimitiveIDIn") {
            let e = g.ty.elem();
            let mut l = Vec::new();
            flatten(&g.name, &e, 0, &mut l);
            let base = g.base.unwrap();
            for x in l {
                let name = x.name.strip_prefix("gl_PerVertex.").unwrap_or(&x.name);
                let Some(o) = outs.iter().find(|o| o.0.name == name) else {
                    if !g.builtin {
                        log.error((0, 0), &format!("geometry shader input '{name}' is not an output of the vertex shader"));
                        bad = true;
                    }
                    continue;
                };
                if o.0.ty != x.ty || o.0.count.min(x.count) != x.count {
                    log.error((0, 0), &format!("'{name}' : '{}' in the vertex shader, '{}' in the geometry shader", o.0.ty.name(), x.ty.name()));
                    bad = true;
                    continue;
                }
                if o.1 == u16::MAX {
                    continue;
                }
                for k in 0..x.ty.size() * x.count as usize {
                    let r = base as usize + x.at + k;
                    let used = (0..g.ty.arr.unwrap_or(1) as usize).any(|v| to.read.get(r + v * e.size()).copied().unwrap_or(false));
                    if used {
                        links.push(Link { from: o.1 + (o.0.at + k) as u16, back: e.size() as u16, to: r as u16, interp: Interp::Smooth, centroid: false, color: false, tc: 0 });
                    }
                }
            }
        }
    } else {
        for (x, base, builtin, interp, centroid) in io(&to.c, Kind::In) {
            if base == u16::MAX {
                continue;
            }
            if builtin && matches!(&*x.name, "gl_FragCoord" | "gl_FrontFacing" | "gl_PointCoord") {
                continue;
            }
            let (front, back) = match &*x.name {
                "gl_Color" => ("gl_FrontColor", "gl_BackColor"),
                "gl_SecondaryColor" => ("gl_FrontSecondaryColor", "gl_BackSecondaryColor"),
                n => (n, n),
            };
            let n = x.ty.size() * x.count as usize;
            let used = (0..n).any(|k| to.read.get(base as usize + x.at + k).copied().unwrap_or(false));
            let find = |n: &str| outs.iter().find(|o| o.0.name == n);
            let Some(o) = find(front) else {
                if !builtin && used {
                    log.error((0, 0), &format!("fragment shader input '{}' is not an output of the stage before", x.name));
                    bad = true;
                }
                continue;
            };
            if o.0.ty != x.ty || o.0.count < x.count {
                log.error((0, 0), &format!("'{}' : '{}' in the fragment shader, '{}' in the stage before", x.name, x.ty.name(), o.0.ty.name()));
                bad = true;
                continue;
            }
            if !builtin && (o.3 == Interp::Flat) != (interp == Interp::Flat) && !o.2 {
                log.error((0, 0), &format!("'{}' : flat in one stage and not in the other", x.name));
                bad = true;
                continue;
            }
            if seen.contains(&x.name) || (o.1 == u16::MAX && front == back) {
                continue;
            }
            seen.push(x.name.clone());
            let b = find(back).filter(|b| b.1 != u16::MAX);
            for k in 0..n {
                let to_r = base as usize + x.at + k;
                if !to.read.get(to_r).copied().unwrap_or(false) || o.1 == u16::MAX {
                    continue;
                }
                let from = o.1 + (o.0.at + k) as u16;
                let back = b.map_or(from, |b| b.1 + (b.0.at + k) as u16);
                links.push(Link { from, back, to: to_r as u16, interp: if x.ty.integral() { Interp::Flat } else { interp }, centroid, color: matches!(&*x.name, "gl_Color" | "gl_SecondaryColor"), tc: if x.name == "gl_TexCoord" { k as u8 + 1 } else { 0 } });
            }
        }
    }
    if links.len() > if stage == Stage::Geometry { MAX_VARYING } else { MAX_VARYING * 2 } {
        log.error((0, 0), &format!("too many varyings: {} components, {MAX_VARYING} at most", links.len()));
        bad = true;
    }
    (!bad).then_some(links)
}

fn uniform_name(l: &Leaf) -> String {
    if l.arr { format!("{}[0]", l.name) } else { l.name.clone() }
}

/// A uniform block's member leaves with their layout.
fn block_leaves(name: &str, ty: &Ty, at: u32, rm: bool, out: &mut Vec<(Leaf, u32, u32, u32, bool)>) {
    if let B::Struct(s) = &ty.b {
        if let Some(n) = ty.arr {
            let e = ty.elem();
            let st = array_stride(&e, rm);
            for i in 0..n {
                block_leaves(&format!("{name}[{i}]"), &e, at + i * st, rm, out);
            }
            return;
        }
        for (f, o) in s.fields.iter().zip(offsets(s)) {
            let n = if name.is_empty() { f.name.to_string() } else { format!("{name}.{}", f.name) };
            block_leaves(&n, &f.ty, at + o, f.row_major, out);
        }
        return;
    }
    let e = ty.elem();
    let stride = if ty.arr.is_some() { array_stride(&e, rm) } else { 0 };
    let l = Leaf { name: name.to_string(), count: ty.arr.unwrap_or(1), arr: ty.arr.is_some(), at: 0, ty: e.clone() };
    out.push((l, at, stride, if e.matrix() { 16 } else { 0 }, rm && e.matrix()));
}

/// What the application asked for before linking.
#[derive(Default)]
pub struct Wishes<'a> {
    pub attribs: &'a [(String, u32)],
    /// Name, colour number, index.
    pub frag_data: &'a [(String, u32, u32)],
    pub feedback: &'a [String],
}

struct Values {
    /// Top-level uniforms: type and first scalar.
    vars: BTreeMap<String, (Ty, usize)>,
    len: usize,
}

fn unit(c: StageCode, p: &mut Program, vals: &mut Values, stage: Stage, log: &mut Log) -> Option<Unit> {
    let read = reads_of(&c);
    let si = stage as usize;
    let mut nums: Vec<usize> = Vec::new();
    // Uniforms in the order the stage numbered them.
    let mut us: Vec<_> = c.globals.iter().filter(|g| g.kind == Kind::Uniform && g.base.is_some()).collect();
    us.sort_by_key(|g| g.num);
    let mut size = 0;
    let mut samplers = 0;
    for g in us {
        size += if g.ty.has_sampler() { 0 } else { g.ty.size() };
        let at = match vals.vars.get(&*g.name) {
            Some((ty, at)) => {
                if *ty != g.ty {
                    log.error((0, 0), &format!("uniform '{}' : '{}' in the {} shader, '{}' in another", g.name, g.ty.name(), stage.name(), ty.name()));
                    return None;
                }
                *at
            }
            None => {
                let at = vals.len;
                vals.len += g.ty.size();
                vals.vars.insert(g.name.to_string(), (g.ty.clone(), at));
                p.init.resize(vals.len, 0);
                let mut l = Vec::new();
                flatten(&g.name, &g.ty, at, &mut l);
                if g.builtin {
                    p.builtins.extend(l);
                } else {
                    for x in l {
                        if matches!(x.ty.b, B::Samp(_)) {
                            samplers += x.count;
                        }
                        let ui = p.uniforms.len() as u32;
                        let location = p.locations.len() as i32;
                        p.locations.extend((0..x.count).map(|e| (ui, e)));
                        p.uniforms.push(Uniform { name: uniform_name(&x), ty: x.ty, count: x.count, arr: x.arr, at: x.at, location, block: None });
                    }
                }
                at
            }
        };
        if let Some(i) = &g.init {
            p.init[at..at + i.len()].copy_from_slice(i);
        }
        nums.push(at);
    }
    if size > MAX_UNIFORMS {
        log.error((0, 0), &format!("the {} shader has too many uniform components: {size}, {MAX_UNIFORMS} at most", stage.name()));
        return None;
    }
    if samplers > 16 * 3 {
        log.error((0, 0), "too many samplers");
        return None;
    }
    // Uniform blocks: matched by name.
    let mut map = Vec::new();
    let mut i = 0;
    while i < c.blocks.len() {
        let b = &c.blocks[i];
        for k in 0..b.count {
            // Blocks of the shared and std140 layouts are active even when
            // nothing uses them; here only those used take room.
            let used = c.blocks[i + k as usize].used || b.shared && c.blocks[i..i + b.count as usize].iter().any(|b| b.used);
            if !used {
                map.push(0);
                continue;
            }
            let name = if b.array { format!("{}[{k}]", b.name) } else { b.name.to_string() };
            let n = match p.blocks.iter().position(|x| x.name == name) {
                Some(n) => {
                    if p.blocks[n].size != b.size {
                        log.error((0, 0), &format!("uniform block '{name}' : declared differently in two stages"));
                        return None;
                    }
                    n
                }
                None => {
                    let n = p.blocks.len();
                    let mut ub = UBlock { name, size: b.size, uniforms: Vec::new(), by: [false; 3] };
                    let mut l = Vec::new();
                    block_leaves(if b.instance { &b.name } else { "" }, &b.ty, 0, false, &mut l);
                    for (x, at, st, ms, rm) in l {
                        // An array of blocks lists its members once.
                        let nm = uniform_name(&x);
                        if let Some(u) = p.uniforms.iter().position(|u| u.name == nm && u.block.is_some() && b.array) {
                            ub.uniforms.push(u as u32);
                            continue;
                        }
                        ub.uniforms.push(p.uniforms.len() as u32);
                        p.uniforms.push(Uniform { name: nm, ty: x.ty, count: x.count, arr: x.arr, at: 0, location: -1, block: Some((n as u32, at, st, ms, rm)) });
                    }
                    p.blocks.push(ub);
                    n
                }
            };
            p.blocks[n].by[si] = true;
            map.push(n as u32);
        }
        i += b.count as usize;
    }
    if p.blocks.iter().filter(|b| b.by[si]).count() > MAX_BLOCKS {
        log.error((0, 0), &format!("too many uniform blocks in the {} shader: {MAX_BLOCKS} at most", stage.name()));
        return None;
    }
    let mut code = c.code.clone();
    for i in code.ins.iter_mut().filter(|i| i.op == Op::LdU) {
        i.b[0] = map[i.b[0] as usize] as u16;
    }
    let mut u = Unit { code, consts: Vec::new(), uniforms: Vec::new(), ubos: Vec::new(), zeroed: Vec::new(), blocks: map, read, c };
    for (i, f) in u.c.fixed.iter().enumerate() {
        let r = (u.c.fixed_at + i) as u16;
        match *f {
            Fx::Const(v) => u.consts.push((r, v)),
            Fx::Uniform(n, k) => {
                if u.read[r as usize] {
                    u.uniforms.push((r, nums[n as usize] as u32 + k));
                }
            }
            Fx::Ubo(b, o, z) => u.ubos.push((r, u.blocks[b as usize], o, z)),
            Fx::Var => {
                let input = u.c.globals.iter().any(|g| g.kind == Kind::In && g.base.is_some_and(|b| r >= b && ((r - b) as usize) < g.ty.size()));
                if !input || stage != Stage::Fragment {
                    u.zeroed.push(r);
                }
            }
        }
    }
    Some(u)
}

/// One stage by itself, for the generated fixed-function programs.
pub fn link(shaders: &[&Shader], w: &Wishes, log: &mut Log) -> Option<Program> {
    let mut p = Program::default();
    let of = |s: Stage| -> Vec<&Shader> { shaders.iter().copied().filter(|x| x.stage == s).collect() };
    for s in shaders {
        if !s.ok {
            log.error((0, 0), &format!("the {} shader is not compiled", s.stage.name()));
            return None;
        }
    }
    if shaders.is_empty() {
        log.error((0, 0), "no shaders are attached");
        return None;
    }
    let mut vals = Values { vars: BTreeMap::new(), len: 0 };
    let mut units: [Option<Arc<Unit>>; 3] = [None, None, None];
    for st in [Stage::Vertex, Stage::Geometry, Stage::Fragment] {
        let v = of(st);
        if v.is_empty() {
            continue;
        }
        let mut l = Log::default();
        let c = link_stage(&v, &mut l);
        if l.errors > 0 {
            log.errors += l.errors;
            log.text += &format!("In the {} shader:\n{}", st.name(), l.text);
        }
        let c = c?;
        if st == Stage::Geometry {
            if c.gs.input.is_none() || c.gs.output.is_none() || c.gs.max_vertices.is_none() {
                log.error((0, 0), "the geometry shader needs layouts for its input primitive, output primitive and max_vertices");
                return None;
            }
        }
        units[st as usize] = Some(Arc::new(unit(c, &mut p, &mut vals, st, log)?));
    }
    let [vs, gs, fs] = units;
    if gs.is_some() && vs.is_none() {
        log.error((0, 0), "a geometry shader needs a vertex shader");
        return None;
    }
    if let Some(vs) = &vs {
        attributes(vs, &mut p, w, log)?;
    }
    if let (Some(v), Some(g)) = (&vs, &gs) {
        p.vs_gs = connect(v, g, Stage::Geometry, log)?;
    }
    let last = gs.as_ref().or(vs.as_ref()).cloned();
    if let (Some(l), Some(f)) = (&last, &fs) {
        p.to_fs = connect(l, f, Stage::Fragment, log)?;
    }
    if let Some(f) = &fs {
        outputs(f, &mut p, w, log)?;
    }
    if !w.feedback.is_empty() {
        let Some(l) = &last else {
            log.error((0, 0), "transform feedback needs a vertex shader");
            return None;
        };
        feedback(l, &mut p, w, log)?;
    }
    if p.blocks.len() > MAX_BLOCKS * 3 {
        log.error((0, 0), "too many uniform blocks");
        return None;
    }
    p.vs = vs;
    p.gs = gs;
    p.fs = fs;
    Some(p)
}

fn attributes(vs: &Unit, p: &mut Program, w: &Wishes, log: &mut Log) -> Option<()> {
    let mut taken = [false; MAX_ATTRIBS];
    let mut wait = Vec::new();
    for g in vs.c.globals.iter().filter(|g| g.kind == Kind::In) {
        let Some(base) = g.base else { continue };
        if g.builtin {
            if !matches!(&*g.name, "gl_VertexID" | "gl_InstanceID" | "gl_InstanceIDARB") {
                p.attribs.push(Attrib { name: g.name.to_string(), ty: g.ty.clone(), count: 1, location: -1, reg: base, builtin: true });
            }
            continue;
        }
        let slots = g.ty.c as usize * g.ty.arr.unwrap_or(1) as usize;
        let want = g.location.or_else(|| w.attribs.iter().rev().find(|a| *a.0 == *g.name).map(|a| a.1));
        let a = Attrib { name: g.name.to_string(), ty: g.ty.elem(), count: g.ty.arr.unwrap_or(1), location: 0, reg: base, builtin: false };
        match want {
            Some(l) => {
                if l as usize + slots > MAX_ATTRIBS {
                    log.error((0, 0), &format!("attribute '{}' : location {l} is too high", a.name));
                    return None;
                }
                taken[l as usize..l as usize + slots].fill(true);
                p.attribs.push(Attrib { location: l as i32, ..a });
            }
            None => wait.push((slots, a)),
        }
    }
    // The widest first, each at the first gap it fits.
    wait.sort_by_key(|x| core::cmp::Reverse(x.0));
    for (slots, a) in wait {
        let at = (0..=MAX_ATTRIBS.saturating_sub(slots)).find(|&l| l + slots <= MAX_ATTRIBS && !taken[l..l + slots].contains(&true));
        let Some(l) = at else {
            log.error((0, 0), &format!("too many attributes: no room for '{}'", a.name));
            return None;
        };
        taken[l..l + slots].fill(true);
        p.attribs.push(Attrib { location: l as i32, ..a });
    }
    Some(())
}

fn outputs(fs: &Unit, p: &mut Program, w: &Wishes, log: &mut Log) -> Option<()> {
    let mut taken = [[false; MAX_DRAW_BUFFERS]; 2];
    let mut wait = Vec::new();
    let (mut old, mut new) = (false, false);
    for g in fs.c.globals.iter().filter(|g| g.kind == Kind::Out) {
        let Some(base) = g.base else { continue };
        if g.builtin {
            match &*g.name {
                "gl_FragDepth" => p.depth_out = Some(base),
                "gl_FragColor" => {
                    old = true;
                    p.broadcast = true;
                    p.outs.push((0, 0, base, 4, B::Float));
                }
                _ => {
                    if p.broadcast {
                        log.error((0, 0), "a shader can write gl_FragColor or gl_FragData, not both");
                        return None;
                    }
                    old = true;
                    let n = g.ty.arr.unwrap_or(1);
                    // Those some instruction writes.
                    for i in 0..n {
                        let r = base + i as u16 * 4;
                        let hit = fs.code.ins.iter().any(|x| {
                            let dy = x.op == Op::StI && x.imm < r as u32 + 4 && x.imm + x.b[0] as u32 > r as u32;
                            dy || !matches!(x.op, Op::StI | Op::If | Op::Kill | Op::Break) && x.d[..x.n.min(4) as usize].iter().any(|&d| d >= r && d < r + 4)
                        }) || fs.code.tex.iter().any(|t| t.d.iter().any(|&d| d >= r && d < r + 4));
                        if hit {
                            p.outs.push((i, 0, r, 4, B::Float));
                        }
                    }
                }
            }
            continue;
        }
        new = true;
        let want = g.location.map(|l| (l, g.index)).or_else(|| w.frag_data.iter().rev().find(|a| *a.0 == *g.name).map(|a| (a.1, a.2)));
        let n = g.ty.arr.unwrap_or(1);
        match want {
            Some((l, i)) => {
                if l as usize + n as usize > MAX_DRAW_BUFFERS || i > 1 {
                    log.error((0, 0), &format!("output '{}' : location {l} is too high", g.name));
                    return None;
                }
                for k in 0..n {
                    let t = &mut taken[i as usize][(l + k) as usize];
                    if *t {
                        log.error((0, 0), &format!("output '{}' : location {} is taken", g.name, l + k));
                        return None;
                    }
                    *t = true;
                    p.outs.push((l + k, i, base + (k as usize * g.ty.r as usize) as u16, g.ty.r, g.ty.b.clone()));
                }
                p.out_names.push((g.name.to_string(), l, i));
            }
            None => wait.push((g, base, n)),
        }
    }
    for (g, base, n) in wait {
        let at = (0..MAX_DRAW_BUFFERS).find(|&l| l + n as usize <= MAX_DRAW_BUFFERS && !taken[0][l..l + n as usize].contains(&true));
        let Some(l) = at else {
            log.error((0, 0), "too many fragment outputs");
            return None;
        };
        taken[0][l..l + n as usize].fill(true);
        for k in 0..n {
            p.outs.push((l as u32 + k, 0, base + (k as usize * g.ty.r as usize) as u16, g.ty.r, g.ty.b.clone()));
        }
        p.out_names.push((g.name.to_string(), l as u32, 0));
    }
    if old && new {
        log.error((0, 0), "a shader can write its own outputs or gl_FragColor and gl_FragData, not both");
        return None;
    }
    Some(())
}

fn feedback(last: &Unit, p: &mut Program, w: &Wishes, log: &mut Log) -> Option<()> {
    let outs = io(&last.c, Kind::Out);
    for (i, n) in w.feedback.iter().enumerate() {
        if w.feedback[..i].contains(n) {
            log.error((0, 0), &format!("transform feedback varying '{n}' : named twice"));
            return None;
        }
        let (base, elem) = match n.strip_suffix(']').and_then(|x| x.rsplit_once('[')) {
            Some((b, e)) if !outs.iter().any(|o| o.0.name == *n) => (b, e.parse::<u32>().ok()),
            _ => (&n[..], None),
        };
        let Some(o) = outs.iter().find(|o| o.0.name == base) else {
            log.error((0, 0), &format!("transform feedback varying '{n}' : not an output of the {} shader", if last.c.gs.output.is_some() { "geometry" } else { "vertex" }));
            return None;
        };
        let size = o.0.ty.size();
        let (first, count) = match elem {
            Some(e) if o.0.arr && e < o.0.count => (e as usize, 1),
            Some(_) => {
                log.error((0, 0), &format!("transform feedback varying '{n}' : no such element"));
                return None;
            }
            None => (0, o.0.count),
        };
        let regs = (0..size * count as usize).map(|k| if o.1 == u16::MAX { u16::MAX } else { o.1 + (o.0.at + first * size + k) as u16 }).collect();
        p.feedback.push((n.clone(), o.0.ty.clone(), count, regs));
    }
    Some(())
}
