//! Type checking and code generation, in one walk over the tree: at
//! glCompileShader each function is walked by itself to find its errors
//! (its code thrown away); at glLinkProgram `main` is walked with every
//! call expanded in place (GLSL has no recursion), and what it reaches is
//! the stage's program.
//!
//! Registers up to 0x7FFF are a stack (variables of open scopes, then the
//! statement's intermediate values); from 0x8000 they are the fixed part:
//! constants, uniforms, inputs, outputs, globals. The fixed part is moved
//! down on top of the deepest stack at the end.

use alloc::boxed::Box;
use alloc::collections::{BTreeMap, BTreeSet};
use alloc::string::{String, ToString};
use alloc::sync::Arc;
use alloc::vec::Vec;
use alloc::{format, vec};

use super::ast::*;
use super::ir::*;
use super::lex::{Log, Sym};
use super::types::{self, *};
use super::Stage;

pub const FIXED: u16 = 0x8000;
/// Longer than this a program is refused (calls expand in place).
const MAX_INS: usize = 150_000;

#[derive(Clone, Debug)]
pub struct Val {
    pub ty: Ty,
    pub r: Vec<u16>,
    /// Fresh registers nothing else refers to.
    pub tmp: bool,
}

#[derive(Clone, Debug)]
pub enum Loc {
    Reg(u16),
    /// Uniform block, byte offset.
    Ubo(u16, u32),
}

/// Somewhere in a variable.
#[derive(Clone, Debug)]
pub struct Place {
    pub ty: Ty,
    pub loc: Loc,
    /// Offset per invocation: registers, or bytes in a block.
    pub dy: Option<u16>,
    /// The first register after the variable.
    pub end: u32,
    /// Components picked by a swizzle.
    pub swz: Option<Vec<u8>>,
    /// In a block: a row-major matrix or a column of one.
    pub rm: bool,
    /// Why it can't be written.
    pub ro: Option<&'static str>,
    /// Control flow depth it was declared at (globals: `GLOBAL`).
    pub depth: u32,
    pub name: Sym,
}

const GLOBAL: u32 = u32::MAX;
/// Added to the depth of what outlives a `return` in its function: the
/// returned value and out parameters.
const RESULT: u32 = 1 << 30;

#[derive(Clone, Debug)]
struct Var {
    ty: Ty,
    base: u16,
    ro: Option<&'static str>,
    depth: u32,
    /// Constant value (its registers).
    val: Option<Val>,
}

#[derive(Clone, Debug)]
enum Entry {
    Var(Var),
    Global(usize),
    /// Field of a global struct (a block's member without an instance).
    Member(usize, usize),
    Type(Ty),
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind {
    Const,
    Uniform,
    In,
    Out,
    Plain,
    /// A uniform block (number `.0` of the stage), or an array of them.
    Ubo(u16),
}

#[derive(Clone, Debug)]
pub struct Global {
    pub name: Sym,
    pub ty: Ty,
    pub kind: Kind,
    pub at: At,
    pub interp: Interp,
    pub centroid: bool,
    pub location: Option<u32>,
    pub index: u32,
    /// First register, once something refers to it.
    pub base: Option<u16>,
    pub val: Option<Val>,
    /// A uniform's initial value.
    pub init: Option<Vec<u32>>,
    pub builtin: bool,
    /// An interface block without an instance name.
    pub block: bool,
    /// Uniform number in the stage, when `base` is set.
    pub num: u32,
    pub redeclared: bool,
}

#[derive(Clone, Debug)]
pub struct Block {
    pub name: Sym,
    pub ty: Ty,
    pub instance: bool,
    /// Elements, and whether it's an array at all.
    pub count: u32,
    pub array: bool,
    pub size: u32,
    pub used: bool,
    pub shared: bool,
}

struct Func {
    def: Arc<FnDef>,
    params: Vec<Ty>,
    ret: Ty,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct GsLayout {
    pub input: Option<u32>,
    pub output: Option<u32>,
    pub max_vertices: Option<u32>,
}

/// A compiled stage.
#[derive(Default)]
pub struct StageCode {
    pub code: Code,
    /// The fixed registers, from `fixed_at`.
    pub fixed: Vec<Fx>,
    pub fixed_at: usize,
    pub globals: Vec<Global>,
    pub blocks: Vec<Block>,
    pub gs: GsLayout,
    pub upper_left: bool,
    pub pixel_center: bool,
    pub kills: bool,
}

pub type R<T> = Result<T, ()>;

pub struct Gen<'a> {
    pub log: &'a mut Log,
    pub stage: Stage,
    pub version: u32,
    pub compat: bool,
    pub explicit_attrib: bool,
    pub fragcoord_exts: bool,
    /// Only looking for errors: calls aren't expanded.
    check: bool,
    pub code: Code,
    pub fixed: Vec<Fx>,
    consts: BTreeMap<u32, u16>,
    const_arrays: BTreeMap<Vec<u32>, u16>,
    top: u32,
    deepest: u32,
    pub globals: Vec<Global>,
    pub blocks: Vec<Block>,
    scopes: Vec<BTreeMap<Sym, Entry>>,
    funcs: BTreeMap<Sym, Vec<Func>>,
    /// Open control flow, and whether lanes may have left the function.
    cf: u32,
    dirty: Vec<bool>,
    loops: Vec<bool>,
    calls: Vec<Sym>,
    ret: Vec<(Ty, Option<Place>, bool)>,
    pub gs: GsLayout,
    pub upper_left: bool,
    pub pixel_center: bool,
    pub kills: bool,
    prelude: bool,
    implicit: BTreeMap<Sym, u32>,
    too_big: bool,
}

/// Every expression in `s`.
fn walk(s: &St, f: &mut dyn FnMut(&Ex)) {
    let decl = |d: &Decl, f: &mut dyn FnMut(&Ex)| {
        for v in &d.vars {
            if let Some(i) = &v.init {
                walk_ex(i, f);
            }
        }
    };
    let cond = |c: &CondEx, f: &mut dyn FnMut(&Ex)| match c {
        CondEx::Ex(e) => walk_ex(e, f),
        CondEx::Decl(d) => decl(d, f),
    };
    match &s.k {
        Sk::Block(v) => v.iter().for_each(|x| walk(x, f)),
        Sk::Decl(d) => decl(d, f),
        Sk::Expr(Some(e)) | Sk::Return(Some(e)) => walk_ex(e, f),
        Sk::If(c, a, b) => {
            walk_ex(c, f);
            walk(a, f);
            if let Some(b) = b {
                walk(b, f);
            }
        }
        Sk::While(c, b) => {
            cond(c, f);
            walk(b, f);
        }
        Sk::DoWhile(b, c) => {
            walk(b, f);
            walk_ex(c, f);
        }
        Sk::For(i, c, st, b) => {
            if let Some(i) = i {
                walk(i, f);
            }
            if let Some(c) = c {
                cond(c, f);
            }
            if let Some(e) = st {
                walk_ex(e, f);
            }
            walk(b, f);
        }
        Sk::Switch(e, v) => {
            walk_ex(e, f);
            v.iter().for_each(|x| walk(x, f));
        }
        _ => {}
    }
}

fn walk_ex(e: &Ex, f: &mut dyn FnMut(&Ex)) {
    f(e);
    match &e.k {
        Ek::Bin(_, a, b) | Ek::Assign(_, a, b) | Ek::Idx(a, b) | Ek::Comma(a, b) => {
            walk_ex(a, f);
            walk_ex(b, f);
        }
        Ek::Un(_, a) | Ek::Inc(_, _, a) | Ek::Field(a, _) | Ek::Len(a) => walk_ex(a, f),
        Ek::Cond(a, b, c) => {
            walk_ex(a, f);
            walk_ex(b, f);
            walk_ex(c, f);
        }
        Ek::Call(_, v) | Ek::New(_, v) => v.iter().for_each(|x| walk_ex(x, f)),
        _ => {}
    }
}

/// The variable an lvalue starts at.
fn root(e: &Ex) -> Option<&Sym> {
    match &e.k {
        Ek::Id(s) => Some(s),
        Ek::Idx(a, _) | Ek::Field(a, _) => root(a),
        _ => None,
    }
}

/// Whether a `return` comes anywhere but last.
fn early_return(b: &[St], tail: bool) -> bool {
    b.iter().enumerate().any(|(i, s)| {
        let last = tail && i + 1 == b.len();
        match &s.k {
            Sk::Return(_) => !last,
            Sk::Block(v) => early_return(v, last),
            Sk::If(_, a, c) => early_return(core::slice::from_ref(a), false) || c.as_ref().is_some_and(|c| early_return(core::slice::from_ref(c), false)),
            Sk::While(_, a) | Sk::DoWhile(a, _) | Sk::For(_, _, _, a) => early_return(core::slice::from_ref(a), false),
            Sk::Switch(_, v) => early_return(v, false),
            _ => false,
        }
    })
}

impl<'a> Gen<'a> {
    pub fn new(log: &'a mut Log, stage: Stage, version: u32, compat: bool, check: bool) -> Self {
        Gen {
            log,
            stage,
            version,
            compat,
            explicit_attrib: false,
            fragcoord_exts: false,
            check,
            code: Code::default(),
            fixed: Vec::new(),
            consts: BTreeMap::new(),
            const_arrays: BTreeMap::new(),
            top: 0,
            deepest: 0,
            globals: Vec::new(),
            blocks: Vec::new(),
            scopes: vec![BTreeMap::new(), BTreeMap::new()],
            funcs: BTreeMap::new(),
            cf: 0,
            dirty: vec![false],
            loops: Vec::new(),
            calls: Vec::new(),
            ret: Vec::new(),
            gs: GsLayout::default(),
            upper_left: false,
            pixel_center: false,
            kills: false,
            prelude: false,
            implicit: BTreeMap::new(),
            too_big: false,
        }
    }

    pub fn err<T>(&mut self, at: At, msg: &str) -> R<T> {
        self.log.error(at, msg);
        Err(())
    }

    // -----| registers |-----

    fn alloc(&mut self, n: usize) -> u16 {
        let b = self.top;
        self.top += n as u32;
        if self.top >= FIXED as u32 {
            if !self.too_big {
                self.too_big = true;
                self.log.error((0, 0), "the shader needs too many registers");
            }
            self.top = n.min(0x4000) as u32;
            return 0;
        }
        self.deepest = self.deepest.max(self.top);
        b as u16
    }
    pub fn temp(&mut self, n: usize) -> Vec<u16> {
        let b = self.alloc(n);
        (0..n).map(|i| b.wrapping_add(i as u16) & 0x7FFF).collect()
    }
    fn fix(&mut self, n: usize, f: impl Fn(usize) -> Fx) -> u16 {
        let b = self.fixed.len();
        if b + n >= 0x7FF0 {
            if !self.too_big {
                self.too_big = true;
                self.log.error((0, 0), "the shader has too many uniforms, constants and global variables");
            }
            return FIXED;
        }
        self.fixed.extend((0..n).map(f));
        FIXED + b as u16
    }
    pub fn k(&mut self, v: u32) -> u16 {
        if let Some(&r) = self.consts.get(&v) {
            return r;
        }
        let r = self.fix(1, |_| Fx::Const(v));
        self.consts.insert(v, r);
        r
    }
    pub fn kf(&mut self, v: f32) -> u16 {
        self.k(v.to_bits())
    }
    pub fn konst(&self, r: u16) -> Option<u32> {
        match self.fixed.get(r.wrapping_sub(FIXED) as usize) {
            Some(Fx::Const(v)) if r >= FIXED => Some(*v),
            _ => None,
        }
    }
    pub fn konsts(&self, v: &Val) -> Option<Vec<u32>> {
        v.r.iter().map(|&r| self.konst(r)).collect()
    }

    // -----| instructions |-----

    pub fn push(&mut self, i: Ins) {
        if self.code.ins.len() >= MAX_INS {
            if !self.too_big {
                self.too_big = true;
                self.log.error((0, 0), "the shader is too long");
            }
            return;
        }
        self.code.ins.push(i);
    }

    /// d = op(a, b, c) over `n` components (`Dot`: one result), a source of
    /// one component spread; constants are worked out here.
    pub fn op(&mut self, op: Op, n: usize, a: &[u16], b: &[u16], c: &[u16]) -> Vec<u16> {
        let mut out = Vec::with_capacity(n);
        let pick = |v: &[u16], i: usize| if v.is_empty() { 0 } else if v.len() == 1 { v[0] } else { v[i.min(v.len() - 1)] };
        let rd = reads(op);
        let mut at = 0;
        while at < n {
            let m = (n - at).min(4);
            let mut i = Ins::new(op);
            i.n = m as u8;
            for j in 0..m {
                i.a[j] = pick(a, at + j);
                i.b[j] = pick(b, at + j);
                i.c[j] = pick(c, at + j);
            }
            let ks = |me: &Self, r: &[u16; 4], on: bool| -> Option<[u32; 4]> {
                let mut o = [0; 4];
                if on {
                    for j in 0..m {
                        o[j] = me.konst(r[j])?;
                    }
                }
                Some(o)
            };
            if super::vm::pure(op) {
                if let (Some(x), Some(y), Some(z)) = (ks(self, &i.a, rd & 1 != 0), ks(self, &i.b, rd & 2 != 0), ks(self, &i.c, rd & 4 != 0)) {
                    let r = super::vm::fold(&i, x, y, z);
                    for v in r.iter().take(if op == Op::Dot { 1 } else { m }) {
                        out.push(self.k(*v));
                    }
                    at += m;
                    continue;
                }
                // x * 1, x + 0, x - 0 for every component.
                let all = |me: &Self, r: &[u16; 4], v: &[u32]| (0..m).all(|j| me.konst(r[j]).is_some_and(|k| v.contains(&k)));
                let one = [0x3F80_0000u32];
                let zero = [0u32, 0x8000_0000];
                let same = match op {
                    Op::Mul | Op::Div if all(self, &i.b, &one) => Some(i.a),
                    Op::Mul if all(self, &i.a, &one) => Some(i.b),
                    Op::Add | Op::Sub if all(self, &i.b, &zero) => Some(i.a),
                    Op::Add if all(self, &i.a, &zero) => Some(i.b),
                    Op::IAdd | Op::ISub if all(self, &i.b, &[0]) => Some(i.a),
                    Op::IAdd if all(self, &i.a, &[0]) => Some(i.b),
                    Op::IMul if all(self, &i.b, &[1]) => Some(i.a),
                    Op::IMul if all(self, &i.a, &[1]) => Some(i.b),
                    _ => None,
                };
                if let Some(r) = same {
                    out.extend_from_slice(&r[..m]);
                    at += m;
                    continue;
                }
            }
            let d = self.temp(if op == Op::Dot { 1 } else { m });
            for (j, r) in d.iter().enumerate() {
                i.d[j] = *r;
            }
            out.extend_from_slice(&d);
            self.push(i);
            at += m;
        }
        out
    }

    pub fn op1(&mut self, op: Op, v: &Val) -> Val {
        let r = self.op(op, v.r.len(), &v.r, &[], &[]);
        Val { ty: v.ty.clone(), r, tmp: true }
    }
    /// Component-wise; the result as wide as the wider operand.
    pub fn op2(&mut self, op: Op, a: &Val, b: &Val) -> Val {
        let ty = if a.r.len() >= b.r.len() { a.ty.clone() } else { b.ty.clone() };
        let r = self.op(op, ty.size(), &a.r, &b.r, &[]);
        Val { ty, r, tmp: true }
    }
    pub fn dot(&mut self, a: &[u16], b: &[u16]) -> u16 {
        // `op` cuts at four components, and no vector is longer.
        let n = a.len();
        let v = self.op(Op::Dot, n, a, b, &[]);
        v[0]
    }
    pub fn fval(&mut self, v: f32) -> Val {
        Val { ty: FLOAT, r: vec![self.kf(v)], tmp: false }
    }
    pub fn val(&self, ty: Ty, r: Vec<u16>) -> Val {
        Val { ty, r, tmp: true }
    }

    /// Whether writes to something declared at `depth` must be masked.
    fn masked(&self, depth: u32) -> bool {
        if depth == GLOBAL {
            self.cf > 0 || self.dirty.contains(&true)
        } else if depth & RESULT != 0 {
            self.cf != depth & !RESULT || self.dirty.last() == Some(&true)
        } else {
            self.cf != depth
        }
    }

    fn movs(&mut self, d: &[u16], s: &[u16], masked: bool) {
        // Overlapping: through fresh registers.
        let s: Vec<u16> = if d.iter().enumerate().any(|(i, r)| s[i.min(s.len() - 1)] != *r && s.contains(r)) {
            let n = s.len();
            let t = self.temp(n);
            self.movs(&t, s, false);
            t
        } else {
            s.to_vec()
        };
        for (d, s) in d.chunks(4).zip(s.chunks(4)) {
            if d == s {
                continue;
            }
            let mut i = Ins::new(if masked { Op::MovM } else { Op::Mov });
            i.n = d.len() as u8;
            i.d[..d.len()].copy_from_slice(d);
            i.a[..s.len()].copy_from_slice(s);
            self.push(i);
        }
    }

    /// d = v, v's last instruction writing straight to d where it can.
    fn assign_regs(&mut self, d: &[u16], v: &Val, masked: bool) {
        if v.tmp && !masked && d.len() <= 4 && d.len() == v.r.len() {
            if let Some(i) = self.code.ins.last_mut() {
                let n = i.n as usize;
                let direct = super::vm::pure(i.op) || matches!(i.op, Op::LdI | Op::LdU | Op::DFdx | Op::DFdy);
                let count = if i.op == Op::Dot { 1 } else { n };
                // Each component is written after its own operands are read
                // but before later components': those mustn't be read then.
                let clash = count != d.len() || i.op != Op::Dot && i.op != Op::LdI && (0..n).any(|j| {
                    (j + 1..n).any(|l| {
                        let rd = reads(i.op);
                        (rd & 1 != 0 && i.a[l] == d[j]) || (rd & 2 != 0 && i.b[l] == d[j]) || (rd & 4 != 0 && i.c[l] == d[j])
                    })
                });
                let clash = clash || (i.op == Op::LdU && d.contains(&i.a[0]));
                if direct && count == d.len() && i.d[..count] == v.r[..] && v.r.iter().all(|&r| r < FIXED) && !clash {
                    i.d[..count].copy_from_slice(d);
                    return;
                }
            }
        }
        self.movs(d, &v.r, masked);
    }

    // -----| places |-----

    pub fn load(&mut self, p: &Place) -> Val {
        let n = p.ty.size();
        let (ty, comps) = match &p.swz {
            Some(s) => (p.ty.clone(), Some(s.clone())),
            None => (p.ty.clone(), None),
        };
        match p.loc {
            Loc::Reg(b) => {
                let regs: Vec<u16> = match (&comps, p.dy) {
                    (Some(s), None) => s.iter().map(|c| b + *c as u16).collect(),
                    (None, None) => (0..n as u32).map(|i| (b as u32 + i).min(0xFFFF) as u16).collect(),
                    (_, Some(dy)) => {
                        let list: Vec<u32> = match &comps {
                            Some(s) => s.iter().map(|&c| c as u32).collect(),
                            None => (0..n as u32).collect(),
                        };
                        let out = self.temp(list.len());
                        // Runs of consecutive registers.
                        let mut i = 0;
                        while i < list.len() {
                            let mut m = 1;
                            while m < 4 && i + m < list.len() && list[i + m] == list[i] + m as u32 {
                                m += 1;
                            }
                            let mut x = Ins::new(Op::LdI);
                            x.n = m as u8;
                            x.imm = b as u32 + list[i];
                            x.a[0] = dy;
                            x.b[0] = p.end.saturating_sub(x.imm).min(0x7FFF) as u16;
                            x.d[..m].copy_from_slice(&out[i..i + m]);
                            self.push(x);
                            i += m;
                        }
                        out
                    }
                };
                Val { ty, r: regs, tmp: p.dy.is_some() }
            }
            Loc::Ubo(blk, off) => {
                if let Some(b) = self.blocks.get_mut(blk as usize) {
                    b.used = true;
                }
                match comps {
                    Some(s) => {
                        let step = if p.rm { 16 } else { 4 };
                        let r = s.iter().map(|&c| self.ubo_load(blk, off + c as u32 * step, p.dy, 1, 4, p.ty.b == B::Bool)[0]).collect();
                        Val { ty, r, tmp: true }
                    }
                    None => {
                        let mut r = Vec::with_capacity(n);
                        let col = p.rm && p.ty.c == 1 && p.ty.plain();
                        self.ubo_type(blk, off, p.dy, &p.ty, p.rm, col, &mut r);
                        Val { ty, r, tmp: true }
                    }
                }
            }
        }
    }

    /// `n` scalars `step` bytes apart in a block.
    fn ubo_load(&mut self, blk: u16, off: u32, dy: Option<u16>, n: usize, step: u32, boolean: bool) -> Vec<u16> {
        match dy {
            None => (0..n).map(|i| {
                let f = Fx::Ubo(blk as u32, off + i as u32 * step, boolean);
                match self.fixed.iter().position(|x| *x == f) {
                    Some(p) => FIXED + p as u16,
                    None => self.fix(1, |_| f),
                }
            }).collect(),
            Some(dy) => {
                let d = self.temp(n);
                let mut i = Ins::new(Op::LdU);
                i.n = n as u8;
                i.imm = off;
                i.a[0] = dy;
                i.b = [blk, 0, step as u16, 0];
                i.d[..n].copy_from_slice(&d);
                self.push(i);
                if boolean { let z = self.k(0); self.op(Op::INe, n, &d, &[z], &[]) } else { d }
            }
        }
    }

    fn ubo_type(&mut self, blk: u16, off: u32, dy: Option<u16>, ty: &Ty, rm: bool, col: bool, out: &mut Vec<u16>) {
        if out.len() > 1 << 16 {
            return;
        }
        if let Some(n) = ty.arr {
            let e = ty.elem();
            let st = array_stride(&e, rm);
            for i in 0..n {
                self.ubo_type(blk, off + i * st, dy, &e, rm, false, out);
            }
            return;
        }
        if let B::Struct(s) = &ty.b {
            let s = s.clone();
            for (f, o) in s.fields.iter().zip(offsets(&s)) {
                self.ubo_type(blk, off + o, dy, &f.ty, f.row_major, false, out);
            }
            return;
        }
        let bo = ty.b == B::Bool;
        for c in 0..ty.c as u32 {
            let v = if ty.c > 1 && rm {
                self.ubo_load(blk, off + c * 4, dy, ty.r as usize, 16, bo)
            } else {
                self.ubo_load(blk, off + c * 16, dy, ty.r as usize, if col { 16 } else { 4 }, bo)
            };
            out.extend(v);
        }
    }

    fn store(&mut self, at: At, p: &Place, v: &Val) -> R<()> {
        if let Some(why) = p.ro {
            return self.err(at, &format!("'{}' : can't be written: {why}", p.name));
        }
        let Loc::Reg(b) = p.loc else { return self.err(at, "a uniform block can't be written") };
        let masked = self.masked(p.depth);
        let list: Vec<u16> = match &p.swz {
            Some(s) => s.iter().map(|&c| c as u16).collect(),
            None => (0..p.ty.size() as u16).collect(),
        };
        match p.dy {
            None => {
                let d: Vec<u16> = list.iter().map(|i| b + i).collect();
                self.assign_regs(&d, v, masked);
            }
            Some(dy) => {
                let mut i = 0;
                while i < list.len() {
                    let mut m = 1;
                    while m < 4 && i + m < list.len() && list[i + m] == list[i] + m as u16 {
                        m += 1;
                    }
                    let mut x = Ins::new(Op::StI);
                    x.n = m as u8;
                    x.imm = b as u32 + list[i] as u32;
                    x.a[0] = dy;
                    x.b[0] = p.end.saturating_sub(x.imm).min(0x7FFF) as u16;
                    x.c[..m].copy_from_slice(&v.r[i..i + m]);
                    self.push(x);
                    i += m;
                }
            }
        }
        Ok(())
    }

    fn lookup(&self, n: &str) -> Option<&Entry> {
        self.scopes.iter().rev().find_map(|s| s.get(n))
    }

    /// The registers of global `g`, given out on first use.
    fn global_base(&mut self, g: usize) -> u16 {
        if let Some(b) = self.globals[g].base {
            return b;
        }
        let n = self.globals[g].ty.size();
        let num = self.globals.iter().filter(|x| x.kind == Kind::Uniform && x.base.is_some()).count() as u32;
        let b = match self.globals[g].kind {
            Kind::Uniform => self.fix(n, |i| Fx::Uniform(num, i as u32)),
            _ => self.fix(n, |_| Fx::Var),
        };
        self.globals[g].base = Some(b);
        self.globals[g].num = num;
        b
    }

    fn global_place(&mut self, g: usize) -> Place {
        let gl = self.globals[g].clone();
        let ro = match gl.kind {
            Kind::Const => Some("it is a constant"),
            Kind::Uniform | Kind::Ubo(_) => Some("it is a uniform"),
            Kind::In => Some(if self.stage == Stage::Vertex { "it is an attribute" } else { "it is an input" }),
            _ => None,
        };
        let (loc, end) = match gl.kind {
            Kind::Ubo(b) => (Loc::Ubo(b, 0), 0),
            _ => {
                let b = self.global_base(g);
                (Loc::Reg(b), b as u32 + gl.ty.size() as u32)
            }
        };
        Place { ty: gl.ty, loc, dy: None, end, swz: None, rm: false, ro, depth: GLOBAL, name: gl.name }
    }

    fn field_place(&mut self, at: At, p: Place, f: &str) -> R<Place> {
        if p.ty.arr.is_some() {
            return self.err(at, &format!("'{f}' : an array has no fields"));
        }
        match &p.ty.b.clone() {
            B::Struct(s) => {
                let Some(i) = s.fields.iter().position(|x| &*x.name == f) else {
                    return self.err(at, &format!("'{f}' : no such field in '{}'", p.ty.name()));
                };
                let ty = s.fields[i].ty.clone();
                let loc = match p.loc {
                    Loc::Reg(b) => Loc::Reg(b + s.fields[..i].iter().map(|x| x.ty.size()).sum::<usize>() as u16),
                    Loc::Ubo(b, o) => Loc::Ubo(b, o + offsets(s)[i]),
                };
                let rm = s.fields[i].row_major && ty.matrix();
                Ok(Place { ty, loc, rm, ..p })
            }
            B::Float | B::Int | B::Uint | B::Bool if p.ty.c == 1 && (p.ty.r > 1 || (p.ty.r == 1 && p.swz.is_some())) => {
                let s = self.swizzle(at, &p.ty, f)?;
                let s: Vec<u8> = match &p.swz {
                    Some(o) => s.iter().map(|&i| o[i as usize]).collect(),
                    None => s,
                };
                Ok(Place { ty: p.ty.with(s.len() as u8), swz: Some(s), ..p })
            }
            _ => self.err(at, &format!("'{f}' : '{}' has no fields", p.ty.name())),
        }
    }

    fn swizzle(&mut self, at: At, ty: &Ty, f: &str) -> R<Vec<u8>> {
        let mut out = Vec::new();
        for set in ["xyzw", "rgba", "stpq"] {
            if f.chars().all(|c| set.contains(c)) && f.len() <= 4 {
                for c in f.chars() {
                    let i = set.find(c).unwrap() as u8;
                    if i >= ty.r {
                        return self.err(at, &format!("'{f}' : '{}' has only {} components", ty.name(), ty.r));
                    }
                    out.push(i);
                }
                return Ok(out);
            }
        }
        self.err(at, &format!("'{f}' : not a swizzle"))
    }

    /// `p[i]`.
    fn index_place(&mut self, at: At, p: Place, i: &Val) -> R<Place> {
        if !matches!(i.ty.b, B::Int | B::Uint) || !i.ty.scalar() {
            return self.err(at, "'[]' : an index must be an integer");
        }
        let (count, ety, what) = if let Some(n) = p.ty.arr {
            (n, p.ty.elem(), "array")
        } else if p.ty.matrix() {
            (p.ty.c as u32, p.ty.with(p.ty.r), "matrix")
        } else if p.ty.plain() && p.ty.r > 1 {
            (p.ty.r as u32, p.ty.with(1), "vector")
        } else {
            return self.err(at, &format!("'[]' : '{}' can't be indexed", p.ty.name()));
        };
        let k = self.konst(i.r[0]);
        if let Some(k) = k {
            if (k >= count && count > 0) || k as i32 != k.min(i32::MAX as u32) as i32 {
                return self.err(at, &format!("'[]' : index {} is outside the {what} '{}' of {count}", k as i32, p.name));
            }
        }
        if let Some(s) = &p.swz {
            // A component of a swizzle.
            return match k {
                Some(k) => Ok(Place { ty: ety, swz: Some(vec![s[k as usize]]), ..p }),
                None => self.err(at, "'[]' : a swizzle needs a constant index"),
            };
        }
        let stride = match p.loc {
            Loc::Reg(_) => ety.size() as u32,
            Loc::Ubo(..) => match what {
                "array" => array_stride(&ety, p.rm),
                "matrix" => if p.rm { 4 } else { 16 },
                _ => if p.rm { 16 } else { 4 },
            },
        };
        if let Some(k) = k {
            let loc = match p.loc {
                Loc::Reg(b) => Loc::Reg(b.wrapping_add((k * stride) as u16)),
                Loc::Ubo(b, o) => Loc::Ubo(b, o + k * stride),
            };
            return Ok(Place { ty: ety, loc, ..p });
        }
        if count == 0 {
            return self.err(at, &format!("'{}' : an array without a size needs constant indices", p.name));
        }
        let st = self.k(stride);
        let o = self.op(Op::IMul, 1, &i.r, &[st], &[]);
        let dy = match p.dy {
            Some(d) => self.op(Op::IAdd, 1, &[d], &o, &[])[0],
            // (An index variable may change before the place is used.)
            None if stride == 1 && !i.tmp => self.op(Op::Mov, 1, &o, &[], &[])[0],
            None => o[0],
        };
        Ok(Place { ty: ety, dy: Some(dy), ..p })
    }

    /// `e` as somewhere in a variable, if it is that.
    fn place(&mut self, e: &Ex) -> R<Option<Place>> {
        match &e.k {
            Ek::Id(s) => {
                let Some(x) = self.lookup(s).cloned() else {
                    return self.err(e.at, &format!("'{s}' : undeclared identifier"));
                };
                Ok(match x {
                    Entry::Var(v) => {
                        if let Some(k) = &v.val {
                            let _ = k;
                            return Ok(None);
                        }
                        let end = v.base as u32 + v.ty.size() as u32;
                        Some(Place { ty: v.ty, loc: Loc::Reg(v.base), dy: None, end, swz: None, rm: false, ro: v.ro, depth: v.depth, name: s.clone() })
                    }
                    Entry::Global(g) => {
                        if self.globals[g].val.is_some() {
                            return Ok(None);
                        }
                        if self.globals[g].block {
                            return self.err(e.at, &format!("'{s}' : undeclared identifier"));
                        }
                        if matches!(self.globals[g].kind, Kind::Ubo(_)) && self.globals[g].ty.arr.is_some() {
                            return self.err(e.at, &format!("'{s}' : an array of uniform blocks must be indexed"));
                        }
                        Some(self.global_place(g))
                    }
                    Entry::Member(g, f) => {
                        let p = self.global_place(g);
                        let B::Struct(st) = &self.globals[g].ty.b else { return Err(()) };
                        let n = st.fields[f].name.clone();
                        let mut p = self.field_place(e.at, p, &n)?;
                        p.name = n;
                        Some(p)
                    }
                    Entry::Type(_) => return self.err(e.at, &format!("'{s}' : is a type")),
                })
            }
            Ek::Field(a, f) => match self.place(a)? {
                Some(p) => Ok(Some(self.field_place(e.at, p, f)?)),
                None => Ok(None),
            },
            Ek::Idx(a, i) => {
                // An element of an array of uniform blocks.
                if let Ek::Id(s) = &a.k {
                    if let Some(Entry::Global(g)) = self.lookup(s) {
                        let g = *g;
                        if let (Kind::Ubo(b), Some(n)) = (self.globals[g].kind, self.globals[g].ty.arr) {
                            let i = self.eval(i)?;
                            return match self.konst(i.r[0]) {
                                Some(k) if k < n => {
                                    let ty = self.globals[g].ty.elem();
                                    Ok(Some(Place { ty, loc: Loc::Ubo(b + k as u16, 0), dy: None, end: 0, swz: None, rm: false, ro: Some("it is a uniform"), depth: GLOBAL, name: s.clone() }))
                                }
                                Some(_) => self.err(e.at, &format!("'{s}' : index out of range")),
                                None => self.err(e.at, &format!("'{s}' : an array of uniform blocks needs a constant index")),
                            };
                        }
                    }
                }
                match self.place(a)? {
                    Some(p) => {
                        let i = self.eval(i)?;
                        Ok(Some(self.index_place(e.at, p, &i)?))
                    }
                    None => Ok(None),
                }
            }
            _ => Ok(None),
        }
    }

    /// `v` in registers one after another.
    fn contiguous(&mut self, v: &Val) -> Place {
        let n = v.r.len();
        let base = if v.r.windows(2).all(|w| w[1] == w[0].wrapping_add(1)) && n > 0 {
            v.r[0]
        } else if let Some(k) = self.konsts(v) {
            match self.const_arrays.get(&k) {
                Some(&b) => b,
                None => {
                    let b = self.fix(n, |i| Fx::Const(k[i]));
                    self.const_arrays.insert(k, b);
                    b
                }
            }
        } else {
            let t = self.temp(n);
            self.movs(&t, &v.r, false);
            t.first().copied().unwrap_or(0)
        };
        Place { ty: v.ty.clone(), loc: Loc::Reg(base), dy: None, end: base as u32 + n as u32, swz: None, rm: false, ro: Some("it is not a variable"), depth: 0, name: "value".into() }
    }

    // -----| conversions |-----

    /// What `from` may silently become `to`.
    fn converts(&self, from: &Ty, to: &Ty) -> bool {
        if from == to {
            return true;
        }
        if from.arr.is_some() || to.arr.is_some() || from.r != to.r || from.c != to.c || self.version < 120 {
            return false;
        }
        matches!((&from.b, &to.b), (B::Int | B::Uint, B::Float)) || (self.version >= 130 && matches!((&from.b, &to.b), (B::Int, B::Uint)))
    }

    /// `v`'s scalars as `to`'s basic type.
    pub fn cast(&mut self, v: &Val, to: &B) -> Val {
        let n = v.r.len();
        let r = match (&v.ty.b, to) {
            (a, b) if a == b => return v.clone(),
            (B::Int, B::Float) => self.op(Op::ItoF, n, &v.r, &[], &[]),
            (B::Uint, B::Float) => self.op(Op::UtoF, n, &v.r, &[], &[]),
            (B::Float, B::Int) => self.op(Op::FtoI, n, &v.r, &[], &[]),
            (B::Float, B::Uint) => self.op(Op::FtoU, n, &v.r, &[], &[]),
            (B::Int, B::Uint) | (B::Uint, B::Int) => return Val { ty: Ty { b: to.clone(), ..v.ty.clone() }, ..v.clone() },
            (B::Bool, B::Float) => {
                let k = self.kf(1.0);
                self.op(Op::And, n, &v.r, &[k], &[])
            }
            (B::Bool, _) => {
                let k = self.k(1);
                self.op(Op::And, n, &v.r, &[k], &[])
            }
            (B::Float, _) => {
                let k = self.kf(0.0);
                self.op(Op::FNe, n, &v.r, &[k], &[])
            }
            _ => {
                let k = self.k(0);
                self.op(Op::INe, n, &v.r, &[k], &[])
            }
        };
        Val { ty: Ty { b: to.clone(), ..v.ty.clone() }, r, tmp: true }
    }

    pub fn convert(&mut self, at: At, v: Val, to: &Ty, what: &str) -> R<Val> {
        if v.ty == *to {
            return Ok(v);
        }
        if self.converts(&v.ty, to) {
            return Ok(self.cast(&v, &to.b.clone()));
        }
        self.err(at, &format!("{what} : cannot convert from '{}' to '{}'", v.ty.name(), to.name()))
    }

    /// Copies registers a variable owns, so a later write can't change them.
    fn pin(&mut self, v: Val) -> Val {
        if v.tmp || v.r.iter().all(|&r| self.steady(r)) {
            return v;
        }
        let t = self.temp(v.r.len());
        self.movs(&t, &v.r, false);
        Val { r: t, tmp: true, ..v }
    }

    /// A register nothing writes while the shader runs.
    fn steady(&self, r: u16) -> bool {
        if r < FIXED {
            return false;
        }
        match self.fixed.get((r - FIXED) as usize) {
            Some(Fx::Var) => self.globals.iter().any(|g| g.kind == Kind::In && g.base.is_some_and(|b| r >= b && ((r - b) as usize) < g.ty.size())),
            _ => true,
        }
    }

    /// Whether evaluating `e` can change something (or run user code).
    fn effects(&self, e: &Ex) -> bool {
        let mut y = false;
        walk_ex(e, &mut |x| match &x.k {
            Ek::Assign(..) | Ek::Inc(..) => y = true,
            Ek::Call(n, _) if self.funcs.contains_key(n) => y = true,
            _ => {}
        });
        y
    }

    // -----| expressions |-----

    pub fn eval(&mut self, e: &Ex) -> R<Val> {
        match &e.k {
            Ek::Int(v) => Ok(Val { ty: INT, r: vec![self.k(*v)], tmp: false }),
            Ek::Uint(v) => Ok(Val { ty: UINT, r: vec![self.k(*v)], tmp: false }),
            Ek::Float(v) => Ok(Val { ty: FLOAT, r: vec![self.kf(*v)], tmp: false }),
            Ek::Bool(v) => Ok(Val { ty: BOOL, r: vec![self.k(if *v { !0 } else { 0 })], tmp: false }),
            Ek::Id(s) => {
                if let Some(p) = self.place(e)? {
                    return Ok(self.load(&p));
                }
                match self.lookup(s) {
                    Some(Entry::Var(v)) if v.val.is_some() => Ok(v.val.clone().unwrap()),
                    Some(Entry::Global(g)) => match &self.globals[*g].val {
                        Some(v) => Ok(v.clone()),
                        None => Err(()),
                    },
                    _ => Err(()),
                }
            }
            Ek::Field(a, f) => {
                if let Some(p) = self.place(e)? {
                    return Ok(self.load(&p));
                }
                let v = self.eval(a)?;
                self.field_of(e.at, v, f)
            }
            Ek::Idx(a, i) => {
                if let Some(p) = self.place(e)? {
                    return Ok(self.load(&p));
                }
                let v = self.eval(a)?;
                let v = if self.effects(i) { self.pin(v) } else { v };
                let i = self.eval(i)?;
                if let (Some(k), None, true) = (i.r.first().and_then(|r| self.konst(*r)), v.ty.arr, v.ty.plain()) {
                    // A constant component or column.
                    let (n, ty) = if v.ty.matrix() { (v.ty.c, v.ty.with(v.ty.r)) } else { (v.ty.r, v.ty.with(1)) };
                    if n > 1 && matches!(i.ty.b, B::Int | B::Uint) {
                        if k >= n as u32 {
                            return self.err(e.at, &format!("'[]' : index {} is outside '{}'", k as i32, v.ty.name()));
                        }
                        let w = ty.size();
                        return Ok(Val { r: v.r[k as usize * w..][..w].to_vec(), ty, tmp: false });
                    }
                }
                let p = self.contiguous(&v);
                let p = self.index_place(e.at, p, &i)?;
                Ok(self.load(&p))
            }
            Ek::Len(a) => {
                if self.version < 120 {
                    return self.err(e.at, "'length' : needs GLSL 1.20");
                }
                let ty = match self.place(a)? {
                    Some(p) => p.ty,
                    None => self.eval(a)?.ty,
                };
                match ty.arr {
                    Some(0) => self.err(e.at, "'length' : the array has no size yet"),
                    Some(n) => Ok(Val { ty: INT, r: vec![self.k(n)], tmp: false }),
                    None => self.err(e.at, "'length' : only arrays have it"),
                }
            }
            Ek::Comma(a, b) => {
                self.eval(a)?;
                self.eval(b)
            }
            Ek::Un(op, a) => self.unary(e.at, op, a),
            Ek::Bin(op, a, b) => self.binary(e.at, op, a, b),
            Ek::Inc(inc, post, a) => {
                let Some(p) = self.place(a)? else { return self.err(e.at, "'++', '--' : not a variable") };
                if !p.ty.numeric() {
                    return self.err(e.at, &format!("'++', '--' : wrong operand type '{}'", p.ty.name()));
                }
                let old = self.load(&p);
                let old = if *post { self.pin(old) } else { old };
                let one = if p.ty.b == B::Float { self.kf(1.0) } else { self.k(1) };
                let op = match (p.ty.b == B::Float, *inc) {
                    (true, true) => Op::Add,
                    (true, false) => Op::Sub,
                    (false, true) => Op::IAdd,
                    _ => Op::ISub,
                };
                let r = self.op(op, old.r.len(), &old.r, &[one], &[]);
                let new = Val { ty: p.ty.clone(), r, tmp: true };
                self.store(e.at, &p, &new)?;
                if *post { Ok(old) } else { Ok(self.load(&p)) }
            }
            Ek::Assign(op, a, b) => {
                // The left side's own side effects first; then the right.
                let Some(p) = self.place(a)? else {
                    self.eval(a)?;
                    return self.err(e.at, "'=' : the left side is not a variable");
                };
                if let Some(s) = &p.swz {
                    if s.iter().enumerate().any(|(i, c)| s[..i].contains(c)) {
                        return self.err(e.at, "'=' : a component is written twice");
                    }
                }
                let mut v = self.eval(b)?;
                if *op != "=" {
                    let old = self.load(&p);
                    v = self.arith(e.at, op, old, v)?;
                }
                if p.ty.arr.is_some() && self.version < 120 {
                    return self.err(e.at, "'=' : arrays can't be assigned before GLSL 1.20");
                }
                if p.ty.has_sampler() {
                    return self.err(e.at, "'=' : samplers can't be assigned");
                }
                if p.ty.b == B::Void {
                    return self.err(e.at, "'=' : a void value");
                }
                let v = self.convert(e.at, v, &p.ty, "'='")?;
                self.store(e.at, &p, &v)?;
                if p.dy.is_some() { Ok(v) } else { Ok(self.load(&p)) }
            }
            Ek::Cond(c, a, b) => {
                let c = self.eval(c)?;
                if c.ty != BOOL {
                    return self.err(e.at, "'?:' : the condition must be a bool");
                }
                if let Some(k) = self.konst(c.r[0]) {
                    // Both sides are checked; one is the value.
                    let mark = (self.code.ins.len(), self.code.tex.len());
                    let (x, y) = if k != 0 { (a, b) } else { (b, a) };
                    if !self.effects(y) {
                        let other = self.eval(y)?;
                        self.code.ins.truncate(mark.0);
                        self.code.tex.truncate(mark.1);
                        let v = self.eval(x)?;
                        let ty = if self.converts(&v.ty, &other.ty) { other.ty } else { v.ty.clone() };
                        return self.convert(e.at, v, &ty, "'?:'");
                    }
                }
                if !self.effects(a) && !self.effects(b) {
                    let x = self.eval(a)?;
                    let y = self.eval(b)?;
                    let ty = if self.converts(&x.ty, &y.ty) { y.ty.clone() } else { x.ty.clone() };
                    let x = self.convert(e.at, x, &ty, "'?:'")?;
                    let y = self.convert(e.at, y, &ty, "'?:'")?;
                    let r = self.op(Op::Sel, x.r.len(), &c.r, &x.r, &y.r);
                    return Ok(Val { ty, r, tmp: true });
                }
                // The type first: evaluated once and thrown away.
                let save = (self.code.ins.len(), self.code.tex.len(), self.top);
                let check = core::mem::replace(&mut self.check, true);
                let types = self.eval(a).and_then(|x| Ok((x.ty, self.eval(b)?.ty)));
                self.check = check;
                let (tx, ty) = types?;
                self.code.ins.truncate(save.0);
                self.code.tex.truncate(save.1);
                self.top = save.2;
                let ty = if self.converts(&tx, &ty) { ty } else { tx };
                let d = self.temp(ty.size());
                let me = &mut *self;
                me.branch(c.r[0], |g| {
                    let v = g.eval(a)?;
                    let v = g.convert(e.at, v, &ty, "'?:'")?;
                    g.movs(&d, &v.r, true);
                    Ok(())
                }, Some(&mut |g: &mut Self| {
                    let v = g.eval(b)?;
                    let v = g.convert(e.at, v, &ty, "'?:'")?;
                    g.movs(&d, &v.r, true);
                    Ok(())
                }))?;
                Ok(Val { ty, r: d, tmp: false })
            }
            Ek::New(t, args) => self.construct(e.at, t, args),
            Ek::Call(n, args) => self.call(e.at, n, args),
        }
    }

    /// if (c) a else b.
    fn branch(&mut self, c: u16, a: impl FnOnce(&mut Self) -> R<()>, b: Option<&mut dyn FnMut(&mut Self) -> R<()>>) -> R<()> {
        let at = self.code.ins.len();
        let mut i = Ins::new(Op::If);
        i.n = 1;
        i.a[0] = c;
        self.push(i);
        self.cf += 1;
        let ra = a(self);
        let mut from = at;
        let mut rb = Ok(());
        if let Some(b) = b {
            let e = self.code.ins.len();
            self.push(Ins::new(Op::Else));
            self.patch(at, e);
            from = e;
            rb = b(self);
        }
        self.cf -= 1;
        let end = self.code.ins.len();
        self.push(Ins::new(Op::EndIf));
        self.patch(from, end);
        ra.and(rb)
    }

    fn patch(&mut self, i: usize, to: usize) {
        if let Some(x) = self.code.ins.get_mut(i) {
            x.imm = to as u32;
        }
    }

    pub fn field_of(&mut self, at: At, v: Val, f: &str) -> R<Val> {
        if v.ty.arr.is_none() {
            if let B::Struct(s) = &v.ty.b {
                let mut o = 0;
                for x in &s.fields {
                    let n = x.ty.size();
                    if &*x.name == f {
                        return Ok(Val { ty: x.ty.clone(), r: v.r[o..o + n].to_vec(), tmp: false });
                    }
                    o += n;
                }
                return self.err(at, &format!("'{f}' : no such field in '{}'", v.ty.name()));
            }
            if v.ty.plain() && !v.ty.matrix() && v.ty.r > 1 {
                let s = self.swizzle(at, &v.ty, f)?;
                return Ok(Val { ty: v.ty.with(s.len() as u8), r: s.iter().map(|&c| v.r[c as usize]).collect(), tmp: false });
            }
        }
        self.err(at, &format!("'{f}' : '{}' has no fields", v.ty.name()))
    }

    fn unary(&mut self, at: At, op: &str, a: &Ex) -> R<Val> {
        // (-2147483648 and the like: the literal's bits negated.)
        let v = self.eval(a)?;
        let bad = |me: &mut Self| me.err(at, &format!("'{op}' : wrong operand type '{}'", v.ty.name()));
        match op {
            "+" if v.ty.numeric() => Ok(v),
            "-" if v.ty.numeric() => Ok(self.op1(if v.ty.b == B::Float { Op::Neg } else { Op::INeg }, &v)),
            "!" if v.ty == BOOL => Ok(self.op1(Op::Not, &v)),
            "~" if self.version >= 130 && v.ty.numeric() && v.ty.b != B::Float => Ok(self.op1(Op::Not, &v)),
            _ => bad(self),
        }
    }

    fn binary(&mut self, at: At, op: &'static str, a: &Ex, b: &Ex) -> R<Val> {
        if matches!(op, "&&" | "||" | "^^") {
            let x = self.eval(a)?;
            if x.ty != BOOL {
                return self.err(at, &format!("'{op}' : wrong operand types '{}'; bools are needed", x.ty.name()));
            }
            let c = self.konst(x.r[0]);
            if op != "^^" && self.effects(b) && !(c.is_some_and(|c| (c != 0) == (op == "&&"))) {
                // The right side only runs where it decides.
                let d = self.temp(1);
                self.movs(&d, &x.r, false);
                let go = if op == "&&" { d[0] } else { self.op(Op::Not, 1, &d, &[], &[])[0] };
                self.branch(go, |g| {
                    let y = g.eval(b)?;
                    if y.ty != BOOL {
                        return g.err(at, &format!("'{op}' : wrong operand types; bools are needed"));
                    }
                    g.movs(&d, &y.r, true);
                    Ok(())
                }, None)?;
                return Ok(Val { ty: BOOL, r: d, tmp: false });
            }
            let x = if self.effects(b) { self.pin(x) } else { x };
            let y = self.eval(b)?;
            if y.ty != BOOL {
                return self.err(at, &format!("'{op}' : wrong operand types '{}'; bools are needed", y.ty.name()));
            }
            return Ok(self.op2(match op { "&&" => Op::And, "||" => Op::Or, _ => Op::Xor }, &x, &y));
        }
        let x = self.eval(a)?;
        let x = if self.effects(b) { self.pin(x) } else { x };
        let y = self.eval(b)?;
        self.arith(at, op, x, y)
    }

    fn arith(&mut self, at: At, op: &str, x: Val, y: Val) -> R<Val> {
        let types = (x.ty.name(), y.ty.name());
        let bad = |me: &mut Self| me.err(at, &format!("'{op}' : wrong operand types '{}' and '{}'", types.0, types.1));
        if matches!(op, "==" | "!=") {
            let (x, y) = if self.converts(&x.ty, &y.ty) { (self.convert(at, x, &y.ty, op)?, y) } else if self.converts(&y.ty, &x.ty) { let t = x.ty.clone(); (x, self.convert(at, y, &t, op)?) } else { return bad(self) };
            if x.ty.has_sampler() || x.ty.b == B::Void || (x.ty.has_array() && self.version < 120) {
                return bad(self);
            }
            let r = self.equal(&x, &y);
            return Ok(if op == "==" { r } else { self.op1(Op::Not, &r) });
        }
        // Integers become floats next to floats, ints uints next to uints.
        let (mut x, mut y) = (x, y);
        if x.ty.plain() && y.ty.plain() && x.ty.b != y.ty.b {
            let (tx, ty) = (Ty { b: y.ty.b.clone(), ..x.ty.clone() }, Ty { b: x.ty.b.clone(), ..y.ty.clone() });
            if self.converts(&x.ty, &tx) {
                x = self.cast(&x, &tx.b);
            } else if self.converts(&y.ty, &ty) {
                y = self.cast(&y, &ty.b);
            } else if !matches!(op, "<<" | ">>") {
                return bad(self);
            }
        }
        if !x.ty.numeric() || !y.ty.numeric() {
            return bad(self);
        }
        let float = x.ty.b == B::Float;
        let signed = x.ty.b == B::Int;
        if matches!(op, "<" | ">" | "<=" | ">=") {
            if !x.ty.scalar() || !y.ty.scalar() {
                return bad(self);
            }
            let (a, b) = if op.starts_with('<') { (&x, &y) } else { (&y, &x) };
            let o = match (op.len() == 1, float, signed) {
                (true, true, _) => Op::FLt,
                (false, true, _) => Op::FLe,
                (true, _, true) => Op::ILt,
                (false, _, true) => Op::ILe,
                (true, ..) => Op::ULt,
                _ => Op::ULe,
            };
            let r = self.op(o, 1, &a.r, &b.r, &[]);
            return Ok(Val { ty: BOOL, r, tmp: true });
        }
        let bits = matches!(op, "%" | "&" | "|" | "^" | "<<" | ">>");
        if bits && (float || self.version < 130) {
            if self.version < 130 {
                return self.err(at, &format!("'{op}' : needs GLSL 1.30"));
            }
            return bad(self);
        }
        if matches!(op, "<<" | ">>") && x.ty.r == 1 && y.ty.r > 1 {
            return bad(self);
        }
        // Matrices.
        if op == "*" && (x.ty.matrix() || y.ty.matrix()) && !x.ty.scalar() && !y.ty.scalar() {
            return self.mat_mul(at, x, y);
        }
        if x.ty != y.ty && !x.ty.scalar() && !y.ty.scalar() {
            return bad(self);
        }
        let o = match (op, float, signed) {
            ("+", true, _) => Op::Add,
            ("-", true, _) => Op::Sub,
            ("*", true, _) => Op::Mul,
            ("/", true, _) => Op::Div,
            ("+", ..) => Op::IAdd,
            ("-", ..) => Op::ISub,
            ("*", ..) => Op::IMul,
            ("/", _, true) => Op::IDiv,
            ("/", ..) => Op::UDiv,
            ("%", _, true) => Op::IRem,
            ("%", ..) => Op::URem,
            ("&", ..) => Op::And,
            ("|", ..) => Op::Or,
            ("^", ..) => Op::Xor,
            ("<<", ..) => Op::Shl,
            (">>", _, true) => Op::Shr,
            (">>", ..) => Op::UShr,
            _ => return bad(self),
        };
        // a * b + c in one instruction, if the product was only for this.
        if o == Op::Add {
            for (m, c) in [(&x, &y), (&y, &x)] {
                let n = m.r.len();
                if m.tmp && n <= 4 && c.r.len() <= n {
                    if let Some(i) = self.code.ins.last().copied() {
                        if i.op == Op::Mul && i.n as usize == n && i.d[..n] == m.r[..] && !c.r.iter().any(|r| m.r.contains(r)) {
                            self.code.ins.pop();
                            let r = self.op(Op::Mad, n, &i.a[..n], &i.b[..n], &c.r);
                            return Ok(Val { ty: m.ty.clone(), r, tmp: true });
                        }
                    }
                }
            }
        }
        Ok(self.op2(o, &x, &y))
    }

    /// Whether every scalar of `x` and `y` is equal.
    fn equal(&mut self, x: &Val, y: &Val) -> Val {
        let mut kinds = Vec::new();
        leaves(&x.ty, &mut kinds);
        let mut parts: Vec<u16> = Vec::new();
        let mut i = 0;
        while i < kinds.len() {
            let mut j = i;
            while j < kinds.len() && kinds[j] == kinds[i] {
                j += 1;
            }
            let r = self.op(if kinds[i] { Op::FEq } else { Op::IEq }, j - i, &x.r[i..j], &y.r[i..j], &[]);
            parts.extend(r);
            i = j;
        }
        let r = self.all(parts, Op::And);
        Val { ty: BOOL, r: vec![r], tmp: true }
    }

    /// Fold a list of bools with And or Or.
    pub fn all(&mut self, mut v: Vec<u16>, op: Op) -> u16 {
        while v.len() > 1 {
            let h = v.len() / 2;
            let mut r = self.op(op, h, &v[..h], &v[h..2 * h], &[]);
            r.extend_from_slice(&v[2 * h..]);
            v = r;
        }
        v.first().copied().unwrap_or_else(|| self.k(!0))
    }

    /// Sum over i of cols[i] * s[i].
    fn combine(&mut self, cols: &[&[u16]], s: &[u16]) -> Vec<u16> {
        let n = cols[0].len();
        let mut acc = self.op(Op::Mul, n, cols[0], &[s[0]], &[]);
        for (c, s) in cols.iter().zip(s).skip(1) {
            acc = self.op(Op::Mad, n, c, &[*s], &acc);
        }
        acc
    }

    fn mat_mul(&mut self, at: At, x: Val, y: Val) -> R<Val> {
        let (r1, c1) = (x.ty.r as usize, x.ty.c as usize);
        let (r2, c2) = (y.ty.r as usize, y.ty.c as usize);
        if !x.ty.matrix() {
            // Row vector times matrix.
            if r1 != r2 {
                return self.err(at, &format!("'*' : wrong operand types '{}' and '{}'", x.ty.name(), y.ty.name()));
            }
            let r = (0..c2).map(|c| self.dot(&x.r, &y.r[c * r2..][..r2])).collect();
            return Ok(Val { ty: Ty::vec(c2 as u8), r, tmp: true });
        }
        if c1 != r2 {
            return self.err(at, &format!("'*' : wrong operand types '{}' and '{}'", x.ty.name(), y.ty.name()));
        }
        let cols: Vec<&[u16]> = x.r.chunks(r1).collect();
        let mut out = Vec::new();
        for c in 0..c2 {
            out.extend(self.combine(&cols, &y.r[c * r2..][..r2]));
        }
        let ty = Ty { b: B::Float, r: r1 as u8, c: c2 as u8, arr: None };
        Ok(Val { ty, r: out, tmp: true })
    }

    // -----| constructors |-----

    pub fn const_int(&mut self, e: &Ex, what: &str) -> R<u32> {
        let v = self.eval(e)?;
        match v.r.first().and_then(|r| self.konst(*r)) {
            Some(k) if v.ty.scalar() && matches!(v.ty.b, B::Int | B::Uint) => Ok(k),
            _ => self.err(e.at, &format!("{what} : must be a constant integer")),
        }
    }

    fn sized(&mut self, ty: Ty, a: &Option<Option<Box<Ex>>>, at: At) -> R<Ty> {
        Ok(match a {
            None => ty,
            Some(_) if ty.arr.is_some() => return self.err(at, "arrays of arrays need GLSL 4.30"),
            Some(None) => ty.array(0),
            Some(Some(e)) => {
                let n = self.const_int(e, "an array's size")?;
                if n as i32 <= 0 {
                    return self.err(e.at, "an array's size must be above 0");
                }
                if n > 1 << 16 {
                    return self.err(e.at, "the array is too big");
                }
                ty.array(n)
            }
        })
    }

    pub fn type_of(&mut self, t: &TypeSpec) -> R<Ty> {
        let b = match &t.name {
            TypeName::Name(n) => match self.lookup(n) {
                Some(Entry::Type(t)) => t.clone(),
                _ => match types::basic(n) {
                    Some(b) if self.prelude || types::keyword_in(n, self.version) => b.clone(),
                    Some(_) => return self.err(t.at, &format!("'{n}' : the type needs a later GLSL version than {}.{:02}", self.version / 100, self.version % 100)),
                    None => return self.err(t.at, &format!("'{n}' : undeclared type")),
                },
            },
            TypeName::Struct(d) => self.struct_type(d)?,
        };
        self.sized(b, &t.array, t.at)
    }

    fn fields(&mut self, v: &[Decl], row_major: bool, block: bool) -> R<Vec<Field>> {
        let mut out: Vec<Field> = Vec::new();
        for d in v {
            let t = self.type_of(&d.ty)?;
            if t.b == B::Void {
                return self.err(d.at, "a field can't be void");
            }
            let mut rm = row_major;
            for (at, n, _) in &d.q.layout {
                match &**n {
                    "row_major" if block => rm = true,
                    "column_major" if block => rm = false,
                    _ => return self.err(*at, &format!("'{n}' : not a layout qualifier for a member")),
                }
            }
            for x in &d.vars {
                let ty = self.sized(t.clone(), &x.array, x.at)?;
                if out.iter().any(|f| f.name == x.name) {
                    return self.err(x.at, &format!("'{}' : field declared twice", x.name));
                }
                if ty.size() > 1 << 16 {
                    return self.err(x.at, &format!("'{}' : too big", x.name));
                }
                out.push(Field { name: x.name.clone(), ty, row_major: rm });
            }
        }
        if out.is_empty() {
            return self.err(v.first().map_or((0, 0), |d| d.at), "a struct needs at least one field");
        }
        Ok(out)
    }

    fn struct_type(&mut self, d: &StructDef) -> R<Ty> {
        let fields = self.fields(&d.fields, false, false)?;
        if let Some(f) = fields.iter().find(|f| f.ty.arr == Some(0)) {
            let n = f.name.clone();
            return self.err(d.at, &format!("'{n}' : an array in a struct needs a size"));
        }
        if d.name.starts_with("gl_") && !self.prelude {
            return self.err(d.at, &format!("'{}' : names starting with gl_ are reserved", d.name));
        }
        let ty = Ty::new(B::Struct(Arc::new(Struct { name: d.name.clone(), fields })), 1);
        let old = self.scopes.last_mut().unwrap().insert(d.name.clone(), Entry::Type(ty.clone()));
        // (Shaders of one stage may each define the same struct.)
        if old.is_some_and(|o| self.check || !matches!(o, Entry::Type(t) if t == ty)) {
            return self.err(d.at, &format!("'{}' : redefinition", d.name));
        }
        Ok(ty)
    }

    fn construct(&mut self, at: At, t: &TypeSpec, args: &[Ex]) -> R<Val> {
        let mut ty = self.type_of(t)?;
        let mut v = Vec::new();
        for a in args {
            let x = self.eval(a)?;
            v.push(self.pin(x));
        }
        self.construct_vals(at, &mut ty, v)
    }

    pub fn construct_vals(&mut self, at: At, ty: &mut Ty, v: Vec<Val>) -> R<Val> {
        if let Some(n) = ty.arr {
            if self.version < 120 {
                return self.err(at, "array constructors need GLSL 1.20");
            }
            if n == 0 {
                ty.arr = Some(v.len() as u32);
            }
            if ty.arr != Some(v.len() as u32) || v.is_empty() {
                return self.err(at, &format!("'{}' : wrong number of constructor arguments ({})", ty.name(), v.len()));
            }
            let e = ty.elem();
            let mut r = Vec::new();
            for x in v {
                r.extend(self.convert(at, x, &e, "constructor")?.r);
            }
            return Ok(Val { ty: ty.clone(), r, tmp: false });
        }
        match ty.b.clone() {
            B::Struct(s) => {
                if s.fields.len() != v.len() {
                    return self.err(at, &format!("'{}' : wrong number of constructor arguments ({}, not {})", ty.name(), v.len(), s.fields.len()));
                }
                let mut r = Vec::new();
                for (x, f) in v.into_iter().zip(&s.fields) {
                    r.extend(self.convert(at, x, &f.ty, "constructor")?.r);
                }
                Ok(Val { ty: ty.clone(), r, tmp: false })
            }
            B::Float | B::Int | B::Uint | B::Bool => {
                if v.is_empty() {
                    return self.err(at, &format!("'{}' : a constructor needs arguments", ty.name()));
                }
                if let Some(x) = v.iter().find(|x| !x.ty.plain()) {
                    let n = x.ty.name();
                    return self.err(at, &format!("'{}' : can't be made from a '{n}'", ty.name()));
                }
                let need = ty.size();
                if ty.matrix() && v.len() == 1 {
                    let x = self.cast(&v[0], &B::Float);
                    let (zero, one) = (self.kf(0.0), self.kf(1.0));
                    if x.ty.scalar() {
                        let r = (0..need).map(|i| if i / ty.r as usize == i % ty.r as usize { x.r[0] } else { zero }).collect();
                        return Ok(Val { ty: ty.clone(), r, tmp: false });
                    }
                    if x.ty.matrix() {
                        if self.version < 120 {
                            return self.err(at, "a matrix from a matrix needs GLSL 1.20");
                        }
                        let (sr, sc) = (x.ty.r as usize, x.ty.c as usize);
                        let r = (0..need).map(|i| {
                            let (c, r) = (i / ty.r as usize, i % ty.r as usize);
                            if c < sc && r < sr { x.r[c * sr + r] } else if c == r { one } else { zero }
                        }).collect();
                        return Ok(Val { ty: ty.clone(), r, tmp: false });
                    }
                }
                if v.len() == 1 && v[0].ty.scalar() {
                    let x = self.cast(&v[0], &ty.b);
                    return Ok(Val { r: vec![x.r[0]; need], ty: ty.clone(), tmp: x.tmp && need == 1 });
                }
                let mut r: Vec<u16> = Vec::new();
                let count = v.len();
                for (i, x) in v.into_iter().enumerate() {
                    if r.len() >= need {
                        return self.err(at, &format!("'{}' : too many constructor arguments", ty.name()));
                    }
                    if ty.matrix() && x.ty.matrix() {
                        return self.err(at, &format!("'{}' : a matrix takes no other matrix among several arguments", ty.name()));
                    }
                    let x = self.cast(&x, &ty.b);
                    r.extend(x.r);
                    let _ = i;
                }
                if r.len() < need || (r.len() > need && count > 1 && ty.matrix()) {
                    return self.err(at, &format!("'{}' : not enough data for the constructor", ty.name()));
                }
                r.truncate(need);
                Ok(Val { ty: ty.clone(), r, tmp: false })
            }
            _ => self.err(at, &format!("'{}' : has no constructor", ty.name())),
        }
    }

    // -----| calls |-----

    fn call(&mut self, at: At, name: &Sym, args: &[Ex]) -> R<Val> {
        if self.lookup(name).is_some_and(|e| !matches!(e, Entry::Global(_))) {
            return self.err(at, &format!("'{name}' : is not a function"));
        }
        if &**name == "modf" && args.len() == 2 && self.version >= 130 && !self.funcs.contains_key(name) {
            let x = self.eval(&args[0])?;
            let x = self.convert(at, x.clone(), &Ty { b: B::Float, ..x.ty }, "'modf'")?;
            let Some(p) = self.place(&args[1])? else { return self.err(at, "an out argument must be a variable") };
            if p.ty != x.ty || x.ty.matrix() {
                return self.err(at, "'modf' : no matching function");
            }
            let (f, w) = self.modf(&x);
            self.store(at, &p, &w)?;
            return Ok(f);
        }
        // Out arguments need places; the rest are values.
        let mut vals: Vec<Val> = Vec::new();
        let mut places: Vec<Option<Place>> = Vec::new();
        let user = self.funcs.contains_key(name);
        for (i, a) in args.iter().enumerate() {
            let p = if user { self.place(a)? } else { None };
            let v = match &p {
                Some(p) if p.ty.b == B::Void => return self.err(a.at, "a void value"),
                Some(p) => self.load(p),
                None => self.eval(a)?,
            };
            let later = args[i + 1..].iter().any(|x| self.effects(x));
            vals.push(if later { self.pin(v) } else { v });
            places.push(p);
        }
        if let Some(fs) = self.funcs.get(name) {
            // An exact match, or one with implicit conversions.
            let fits = |me: &Self, f: &Func, exact: bool| {
                f.params.len() == vals.len()
                    && f.params.iter().zip(&vals).zip(&f.def.params).all(|((p, v), q)| {
                        let (from, to) = if q.q.storage == Storage::Out { (p, &v.ty) } else { (&v.ty, p) };
                        if exact { from == to } else { me.converts(from, to) && (q.q.storage != Storage::InOut || from == to) }
                    })
            };
            let pick = |me: &Self, exact: bool| -> Vec<usize> { (0..fs.len()).filter(|&i| fits(me, &fs[i], exact)).collect() };
            let mut found = pick(self, true);
            if found.is_empty() {
                found = pick(self, false);
            }
            match found[..] {
                [i, ..] if found.len() == 1 || pick(self, true).len() == 1 => {
                    let f = &fs[i];
                    let (def, params, ret) = (f.def.clone(), f.params.clone(), f.ret.clone());
                    return self.expand(at, def, params, ret, vals, places);
                }
                [] => {}
                _ => return self.err(at, &format!("'{name}' : the call fits more than one function")),
            }
        }
        if let Some(r) = self.builtin(at, name, &vals) {
            return r;
        }
        let types: Vec<String> = vals.iter().map(|v| v.ty.name()).collect();
        if user || super::builtin::known(name) {
            self.err(at, &format!("'{name}' : no matching function for ({})", types.join(", ")))
        } else {
            self.err(at, &format!("'{name}' : no function with that name"))
        }
    }

    fn expand(&mut self, at: At, def: Arc<FnDef>, params: Vec<Ty>, ret: Ty, vals: Vec<Val>, places: Vec<Option<Place>>) -> R<Val> {
        for (i, p) in def.params.iter().enumerate() {
            if matches!(p.q.storage, Storage::Out | Storage::InOut) {
                match &places[i] {
                    Some(x) if x.ro.is_none() => {}
                    Some(x) => {
                        let (n, why) = (x.name.clone(), x.ro.unwrap());
                        return self.err(at, &format!("'{n}' : can't be an out argument: {why}"));
                    }
                    None => return self.err(at, "an out argument must be a variable"),
                }
            }
        }
        if self.check {
            // Nothing is expanded; the results are unknown values. The
            // places written still count as used.
            let r = self.temp(ret.size());
            return Ok(Val { ty: ret, r, tmp: true });
        }
        let Some(body) = def.body.as_ref() else {
            return self.err(at, &format!("'{}' : function is called but has no body", def.name));
        };
        if self.calls.contains(&key(&def.name, &params)) {
            return self.err(at, &format!("'{}' : recursion is not allowed", def.name));
        }
        if self.calls.len() > 60 {
            return self.err(at, "calls are nested too deeply");
        }
        // What the body writes: other parameters needn't be copied.
        let mut written: BTreeSet<Sym> = BTreeSet::new();
        let mut effects = false;
        for s in body {
            walk(s, &mut |e| match &e.k {
                Ek::Assign(_, a, _) | Ek::Inc(_, _, a) => {
                    if let Some(r) = root(a) {
                        written.insert(r.clone());
                    }
                }
                Ek::Call(n, a) if self.funcs.contains_key(n) => {
                    effects = true;
                    for x in a {
                        if let Some(r) = root(x) {
                            written.insert(r.clone());
                        }
                    }
                }
                _ => {}
            });
        }
        let globals_change = effects || self.writes_outside(&written, &scope_names(&def));
        let rd = self.temp(ret.size());
        let mark = self.top;
        let mut scope: BTreeMap<Sym, Entry> = BTreeMap::new();
        let mut outs: Vec<(Place, Ty, u16)> = Vec::new();
        for (i, p) in def.params.iter().enumerate() {
            let ty = &params[i];
            let st = p.q.storage;
            let out = matches!(st, Storage::Out | Storage::InOut);
            let v = if st == Storage::Out { None } else { Some(self.convert(at, vals[i].clone(), ty, "argument")?) };
            let Some(name) = p.name.clone() else { continue };
            // (The caller's own variables can't change meanwhile; globals can.)
            let steady = |me: &Self, v: &Val| v.tmp || !globals_change || v.r.iter().all(|&r| r < FIXED || me.steady(r));
            let var = match v {
                Some(v) if !out && !written.contains(&name) && (steady(self, &v) || ty.has_sampler()) => {
                    // The argument itself, under the parameter's name.
                    if self.konsts(&v).is_some() || !v.r.windows(2).all(|w| w[1] == w[0].wrapping_add(1)) {
                        if ty.arr.is_some() || ty.matrix() || matches!(ty.b, B::Struct(_)) {
                            let pl = self.contiguous(&v);
                            let Loc::Reg(b) = pl.loc else { return Err(()) };
                            Var { ty: ty.clone(), base: b, ro: None, depth: self.cf, val: None }
                        } else {
                            Var { ty: ty.clone(), base: 0, ro: Some("it is a parameter"), depth: self.cf, val: Some(v) }
                        }
                    } else {
                        Var { ty: ty.clone(), base: v.r.first().copied().unwrap_or(0), ro: None, depth: self.cf, val: None }
                    }
                }
                v => {
                    let b = self.alloc(ty.size());
                    if let Some(v) = v {
                        let d: Vec<u16> = (0..ty.size() as u16).map(|i| b + i).collect();
                        self.movs(&d, &v.r, false);
                    }
                    if out {
                        outs.push((places[i].clone().unwrap(), ty.clone(), b));
                    }
                    Var { ty: ty.clone(), base: b, ro: if p.q.is_const { Some("it is a const parameter") } else { None }, depth: if out { self.cf | RESULT } else { self.cf }, val: None }
                }
            };
            scope.insert(name, Entry::Var(var));
        }
        // Only the globals and the parameters are visible inside.
        let hidden = self.scopes.split_off(2);
        self.scopes.push(scope);
        self.calls.push(key(&def.name, &params));
        let rp = Place { ty: ret.clone(), loc: Loc::Reg(rd.first().copied().unwrap_or(0)), dy: None, end: 0, swz: None, rm: false, ro: None, depth: self.cf | RESULT, name: def.name.clone() };
        let early = early_return(body, true);
        self.ret.push((ret.clone(), Some(rp), early));
        let loops = core::mem::take(&mut self.loops);
        self.dirty.push(false);
        if early {
            let f = Ins::new(Op::FnBeg);
            self.push(f);
        }
        let r = self.stmts(body);
        if early {
            self.push(Ins::new(Op::FnEnd));
        }
        self.dirty.pop();
        self.loops = loops;
        self.ret.pop();
        self.calls.pop();
        self.scopes.truncate(2);
        self.scopes.extend(hidden);
        r?;
        for (p, ty, b) in outs {
            let v = Val { r: (0..ty.size() as u16).map(|i| b + i).collect(), ty, tmp: false };
            let to = p.ty.clone();
            let v = self.convert(at, v, &to, "out argument")?;
            self.store(at, &p, &v)?;
        }
        self.top = mark.max(rd.last().map_or(0, |r| *r as u32 + 1));
        Ok(Val { ty: ret, r: rd, tmp: false })
    }

    /// Whether any name in `written` is not one of the function's own.
    fn writes_outside(&self, written: &BTreeSet<Sym>, own: &BTreeSet<Sym>) -> bool {
        written.iter().any(|w| !own.contains(w))
    }

    // -----| statements |-----

    fn stmts(&mut self, v: &[St]) -> R<()> {
        self.scopes.push(BTreeMap::new());
        let mark = self.top;
        let mut r = Ok(());
        for s in v {
            if self.stmt(s).is_err() {
                r = Err(());
            }
        }
        self.top = mark;
        self.scopes.pop();
        r
    }

    fn body(&mut self, s: &St) -> R<()> {
        match &s.k {
            Sk::Block(v) => self.stmts(v),
            _ => self.stmts(core::slice::from_ref(s)),
        }
    }

    fn bool_ex(&mut self, e: &Ex, what: &str) -> R<u16> {
        let v = self.eval(e)?;
        if v.ty != BOOL {
            return self.err(e.at, &format!("'{what}' : the condition must be a bool, not '{}'", v.ty.name()));
        }
        Ok(v.r[0])
    }

    /// A loop's condition: leave the loop where it's false.
    fn loop_cond(&mut self, c: &CondEx, what: &str) -> R<()> {
        let r = match c {
            CondEx::Ex(e) => self.bool_ex(e, what)?,
            CondEx::Decl(d) => {
                self.decl(d)?;
                let n = d.vars[0].name.clone();
                self.bool_ex(&Ex { at: d.at, k: Ek::Id(n) }, what)?
            }
        };
        if self.konst(r) == Some(!0) {
            return Ok(());
        }
        let mut i = Ins::new(Op::Break);
        i.n = 1;
        i.a[0] = r;
        self.push(i);
        Ok(())
    }

    fn stmt(&mut self, s: &St) -> R<()> {
        // Intermediate values last until the statement's end, declared
        // variables until their scope's.
        let mark = self.top;
        let r = self.stmt_in(s);
        if !matches!(s.k, Sk::Decl(_)) {
            self.top = mark;
        }
        r
    }

    fn stmt_in(&mut self, s: &St) -> R<()> {
        match &s.k {
            Sk::Block(v) => self.stmts(v),
            Sk::Decl(d) => self.decl(d),
            Sk::Expr(None) => Ok(()),
            Sk::Expr(Some(e)) => self.eval(e).map(|_| ()),
            Sk::If(c, a, b) => {
                let c = self.bool_ex(c, "if")?;
                match self.konst(c) {
                    // Known at compile time: only that side's code (the
                    // other side is checked and dropped).
                    Some(k) => {
                        let (yes, no) = if k != 0 { (Some(a), b.as_ref()) } else { (b.as_ref(), Some(a)) };
                        if self.check {
                            if let Some(x) = no {
                                self.body(x)?;
                            }
                        }
                        match yes {
                            Some(x) => self.body(x),
                            None => Ok(()),
                        }
                    }
                    None => match b {
                        Some(b) => self.branch(c, |g| g.body(a), Some(&mut |g: &mut Self| g.body(b))),
                        None => self.branch(c, |g| g.body(a), None),
                    },
                }
            }
            Sk::While(c, b) => {
                let start = self.code.ins.len() + 1;
                self.push(Ins::new(Op::Loop));
                self.cf += 1;
                self.loops.push(true);
                self.scopes.push(BTreeMap::new());
                let r1 = self.loop_cond(c, "while");
                let r2 = self.body(b);
                self.scopes.pop();
                self.push(Ins::new(Op::ContPt));
                self.end_loop(start);
                r1.and(r2)
            }
            Sk::DoWhile(b, c) => {
                let start = self.code.ins.len() + 1;
                self.push(Ins::new(Op::Loop));
                self.cf += 1;
                self.loops.push(true);
                let r1 = self.body(b);
                self.push(Ins::new(Op::ContPt));
                let r2 = self.loop_cond(&CondEx::Ex(c.clone()), "while");
                self.end_loop(start);
                r1.and(r2)
            }
            Sk::For(init, c, step, b) => {
                self.scopes.push(BTreeMap::new());
                let mut r = match init {
                    Some(i) => self.stmt(i),
                    None => Ok(()),
                };
                let start = self.code.ins.len() + 1;
                self.push(Ins::new(Op::Loop));
                self.cf += 1;
                self.loops.push(true);
                if let Some(c) = c {
                    r = r.and(self.loop_cond(c, "for"));
                }
                r = r.and(self.body(b));
                self.push(Ins::new(Op::ContPt));
                if let Some(e) = step {
                    r = r.and(self.eval(e).map(|_| ()));
                }
                self.end_loop(start);
                self.scopes.pop();
                r
            }
            Sk::Switch(e, v) => self.switch(e, v),
            Sk::Case(_) => self.err(s.at, "'case' : outside a switch"),
            Sk::Break => {
                if self.loops.is_empty() {
                    return self.err(s.at, "'break' : outside a loop or switch");
                }
                self.push(Ins::new(Op::Break));
                Ok(())
            }
            Sk::Continue => match self.loops.iter().rev().position(|l| *l) {
                Some(n) => {
                    let mut i = Ins::new(Op::Cont);
                    i.imm = n as u32;
                    self.push(i);
                    Ok(())
                }
                None => self.err(s.at, "'continue' : outside a loop"),
            },
            Sk::Discard => {
                if self.stage != Stage::Fragment {
                    return self.err(s.at, "'discard' : only in fragment shaders");
                }
                let mut i = Ins::new(Op::Kill);
                i.n = !self.loops.is_empty() as u8;
                self.push(i);
                self.kills = true;
                Ok(())
            }
            Sk::Return(e) => {
                let Some((ty, place, early)) = self.ret.last().cloned() else { return Err(()) };
                match e {
                    Some(e) => {
                        if ty == VOID {
                            return self.err(s.at, "'return' : a void function returns no value");
                        }
                        let v = self.eval(e)?;
                        let v = self.convert(s.at, v, &ty, "'return'")?;
                        if let Some(p) = place {
                            // Nothing else has been returned yet at the
                            // function's own level: no lanes to protect.
                            self.store(s.at, &p, &v)?;
                        }
                    }
                    None if ty != VOID => return self.err(s.at, "'return' : the function returns a value"),
                    None => {}
                }
                if early {
                    self.push(Ins::new(Op::Ret));
                    if let Some(d) = self.dirty.last_mut() {
                        *d = true;
                    }
                }
                Ok(())
            }
        }
    }

    fn end_loop(&mut self, start: usize) {
        let mut i = Ins::new(Op::LoopEnd);
        i.imm = start as u32;
        self.push(i);
        self.cf -= 1;
        self.loops.pop();
    }

    /// A loop that runs once; `on` says which lanes are past a matching
    /// label.
    fn switch(&mut self, e: &Ex, v: &[St]) -> R<()> {
        let x = self.eval(e)?;
        if !x.ty.scalar() || !matches!(x.ty.b, B::Int | B::Uint) {
            return self.err(e.at, "'switch' : needs an integer");
        }
        let x = self.pin(x);
        let mut labels: Vec<Option<u32>> = Vec::new();
        for s in v {
            if let Sk::Case(c) = &s.k {
                let l = match c {
                    Some(c) => Some(self.const_int(c, "'case'")?),
                    None => None,
                };
                if labels.contains(&l) {
                    return self.err(s.at, "'case' : the same label twice");
                }
                labels.push(l);
            }
        }
        if let Some(s) = v.first() {
            if !matches!(s.k, Sk::Case(_)) {
                return self.err(s.at, "'switch' : a statement before the first label");
            }
        }
        let on = self.temp(1);
        let zero = self.k(0);
        self.movs(&on, &[zero], false);
        let start = self.code.ins.len() + 1;
        self.push(Ins::new(Op::Loop));
        self.cf += 1;
        self.loops.push(false);
        self.scopes.push(BTreeMap::new());
        let mut r = Ok(());
        let mut i = 0;
        let mut nth = 0;
        while i < v.len() {
            while let Some(St { k: Sk::Case(_), .. }) = v.get(i) {
                let hit = match labels[nth] {
                    Some(l) => {
                        let l = self.k(l);
                        self.op(Op::IEq, 1, &x.r, &[l], &[])[0]
                    }
                    None => {
                        let all: Vec<u16> = labels.clone().into_iter().flatten().map(|l| {
                            let l = self.k(l);
                            self.op(Op::IEq, 1, &x.r, &[l], &[])[0]
                        }).collect();
                        if all.is_empty() {
                            self.k(!0)
                        } else {
                            let any = self.all(all, Op::Or);
                            self.op(Op::Not, 1, &[any], &[], &[])[0]
                        }
                    }
                };
                let o = self.op(Op::Or, 1, &on, &[hit], &[]);
                self.movs(&on, &o, false);
                nth += 1;
                i += 1;
            }
            let from = i;
            while i < v.len() && !matches!(v[i].k, Sk::Case(_)) {
                i += 1;
            }
            if from < i {
                let part = &v[from..i];
                let x = self.branch(on[0], |g| {
                    let mut r = Ok(());
                    for s in part {
                        r = g.stmt(s).and(r);
                    }
                    r
                }, None);
                r = r.and(x);
            }
        }
        self.scopes.pop();
        self.push(Ins::new(Op::Break));
        self.end_loop(start);
        r
    }

    // -----| declarations |-----

    fn check_name(&mut self, at: At, n: &str) -> R<()> {
        if n.starts_with("gl_") && !self.prelude {
            return self.err(at, &format!("'{n}' : names starting with gl_ are reserved"));
        }
        Ok(())
    }

    /// Local variables.
    fn decl(&mut self, d: &Decl) -> R<()> {
        if d.q.storage != Storage::None || d.q.interp.is_some() || !d.q.layout.is_empty() {
            return self.err(d.at, "a local variable takes no storage, interpolation or layout qualifier");
        }
        let t = self.type_of(&d.ty)?;
        let mut r = Ok(());
        for v in &d.vars {
            if self.local(d, &t, v).is_err() {
                r = Err(());
                // Later uses shouldn't each complain.
                let base = self.alloc(t.size());
                let var = Var { ty: t.clone(), base, ro: None, depth: self.cf, val: None };
                self.scopes.last_mut().unwrap().entry(v.name.clone()).or_insert(Entry::Var(var));
            }
        }
        r
    }

    fn local(&mut self, d: &Decl, t: &Ty, v: &Declarator) -> R<()> {
        self.check_name(v.at, &v.name)?;
        let mut ty = self.sized(t.clone(), &v.array, v.at)?;
        if ty.b == B::Void || ty.has_sampler() {
            return self.err(v.at, &format!("'{}' : a local variable can't be a '{}'", v.name, ty.name()));
        }
        if self.scopes.last().unwrap().contains_key(&v.name) {
            return self.err(v.at, &format!("'{}' : redefinition", v.name));
        }
        if ty.arr == Some(0) {
            ty.arr = match &v.init {
                // Its size comes from the value (evaluated once to see it).
                Some(i) => {
                    let save = (self.code.ins.len(), self.code.tex.len(), self.top);
                    let check = core::mem::replace(&mut self.check, true);
                    let x = self.eval(i);
                    self.check = check;
                    let x = x?;
                    self.code.ins.truncate(save.0);
                    self.code.tex.truncate(save.1);
                    self.top = save.2;
                    x.ty.arr.or(Some(1))
                }
                None => Some(self.implicit.get(&v.name).copied().unwrap_or(1)),
            };
        }
        // The variable's registers first, so what working out its value
        // needed can go afterwards.
        let base = self.alloc(ty.size());
        let mark = self.top;
        let mut val = None;
        if let Some(i) = &v.init {
            if ty.arr.is_some() && self.version < 120 {
                return self.err(v.at, "array initializers need GLSL 1.20");
            }
            let x = self.eval(i)?;
            let x = self.convert(v.at, x, &ty, "initializer")?;
            if d.q.is_const {
                if self.konsts(&x).is_none() {
                    return self.err(v.at, &format!("'{}' : a const needs a constant initializer", v.name));
                }
                val = Some(x);
            } else {
                // No lane outside this scope can see the variable: no mask.
                let regs: Vec<u16> = (0..ty.size() as u16).map(|i| base + i).collect();
                self.assign_regs(&regs, &x, false);
            }
        } else if d.q.is_const {
            return self.err(v.at, &format!("'{}' : a const needs an initializer", v.name));
        }
        self.top = mark;
        let var = Var { ty, base, ro: None, depth: self.cf, val };
        self.scopes.last_mut().unwrap().insert(v.name.clone(), Entry::Var(var));
        Ok(())
    }

    // -----| global declarations |-----

    pub fn items(&mut self, items: &[Item], prelude: bool) {
        self.prelude = prelude;
        if !prelude {
            // How far constant indices go into arrays declared without a size.
            let mut m = core::mem::take(&mut self.implicit);
            for i in items {
                if let Item::Fn(f) = i {
                    for s in f.body.iter().flatten() {
                        walk(s, &mut |e| {
                            if let Ek::Idx(a, i) = &e.k {
                                if let (Ek::Id(n), Ek::Int(k)) = (&a.k, &i.k) {
                                    let x = m.entry(n.clone()).or_insert(0);
                                    *x = (*x).max((*k).min(4095) + 1);
                                }
                            }
                        });
                    }
                }
            }
            self.implicit = m;
            // The geometry shader's input size comes from its layout.
            for i in items {
                if let Item::Layout(at, q) = i {
                    let _ = self.layout_decl(*at, q);
                }
            }
        }
        for i in items {
            let _ = match i {
                Item::Decl(d) => self.global_decl(d),
                Item::Fn(f) => self.func(f),
                Item::Block(b) => self.block(b),
                Item::Invariant(at, names) => {
                    for n in names {
                        if !matches!(self.lookup(n), Some(Entry::Global(_))) {
                            let _ = self.err::<()>(*at, &format!("'{n}' : undeclared identifier"));
                        }
                    }
                    Ok(())
                }
                Item::Layout(..) => Ok(()),
            };
        }
    }

    fn layout_decl(&mut self, at: At, q: &Quals) -> R<()> {
        if self.stage != Stage::Geometry {
            if q.storage == Storage::Uniform || q.layout.is_empty() {
                return Ok(());
            }
            return self.err(at, "a layout without a declaration is for geometry shaders");
        }
        for (at, n, v) in &q.layout {
            let set = |me: &mut Self, slot: fn(&mut GsLayout) -> &mut Option<u32>, v: u32| {
                let s = slot(&mut me.gs);
                if s.is_some_and(|x| x != v) {
                    return me.err(*at, &format!("'{n}' : conflicts with an earlier layout"));
                }
                *s = Some(v);
                Ok(())
            };
            match (q.storage, &**n) {
                (Storage::In, "points") => set(self, |g| &mut g.input, 0)?,
                (Storage::In, "lines") => set(self, |g| &mut g.input, 1)?,
                (Storage::In, "triangles") => set(self, |g| &mut g.input, 4)?,
                (Storage::In, "lines_adjacency") => set(self, |g| &mut g.input, 10)?,
                (Storage::In, "triangles_adjacency") => set(self, |g| &mut g.input, 12)?,
                (Storage::Out, "points") => set(self, |g| &mut g.output, 0)?,
                (Storage::Out, "line_strip") => set(self, |g| &mut g.output, 3)?,
                (Storage::Out, "triangle_strip") => set(self, |g| &mut g.output, 5)?,
                (Storage::Out, "max_vertices") => {
                    let k = match v {
                        Some(e) => self.const_int(e, "max_vertices")?,
                        None => return self.err(*at, "'max_vertices' : needs a value"),
                    };
                    if k > 256 {
                        return self.err(*at, "'max_vertices' : 256 at most");
                    }
                    set(self, |g| &mut g.max_vertices, k)?
                }
                _ if q.storage == Storage::Uniform => {}
                _ => return self.err(*at, &format!("'{n}' : not a layout qualifier here")),
            }
        }
        Ok(())
    }

    /// Vertices a geometry shader's input primitive has.
    pub fn gs_vertices(&self) -> Option<u32> {
        self.gs.input.map(|p| match p {
            0 => 1,
            1 => 2,
            4 => 3,
            10 => 4,
            _ => 6,
        })
    }

    fn io_kind(&mut self, at: At, q: &Quals) -> R<Kind> {
        let old = |me: &mut Self, n: &str| {
            if !me.compat && me.version >= 140 {
                return me.err(at, &format!("'{n}' : not in the core profile; use in and out"));
            }
            Ok(())
        };
        if matches!(q.storage, Storage::In | Storage::Out) && self.version < 130 && !self.prelude {
            return self.err(at, "global in and out variables need GLSL 1.30");
        }
        Ok(match (q.storage, self.stage) {
            (Storage::None, _) => if q.is_const { Kind::Const } else { Kind::Plain },
            (Storage::Uniform, _) => Kind::Uniform,
            (Storage::Attribute, Stage::Vertex) => {
                old(self, "attribute")?;
                Kind::In
            }
            (Storage::Attribute, _) => return self.err(at, "'attribute' : only in vertex shaders"),
            (Storage::Varying, Stage::Vertex) => {
                old(self, "varying")?;
                Kind::Out
            }
            (Storage::Varying, Stage::Fragment) => {
                old(self, "varying")?;
                Kind::In
            }
            (Storage::In, _) => Kind::In,
            (Storage::Out, _) => Kind::Out,
            _ => return self.err(at, "a storage qualifier that global variables can't have"),
        })
    }

    fn global_decl(&mut self, d: &Decl) -> R<()> {
        let kind = self.io_kind(d.at, &d.q)?;
        let t = self.type_of(&d.ty)?;
        let mut r = Ok(());
        for v in &d.vars {
            if self.global_var(d, kind, &t, v).is_err() {
                r = Err(());
                if !self.scopes.last().unwrap().contains_key(&v.name) {
                    let g = self.new_global(&v.name, t.clone(), Kind::Plain, v.at);
                    self.scopes.last_mut().unwrap().insert(v.name.clone(), Entry::Global(g));
                }
            }
        }
        r
    }

    fn new_global(&mut self, name: &Sym, ty: Ty, kind: Kind, at: At) -> usize {
        self.globals.push(Global {
            name: name.clone(),
            ty,
            kind,
            at,
            interp: Interp::Smooth,
            centroid: false,
            location: None,
            index: 0,
            base: None,
            val: None,
            init: None,
            builtin: self.prelude,
            block: false,
            num: 0,
            redeclared: false,
        });
        self.globals.len() - 1
    }

    fn global_var(&mut self, d: &Decl, kind: Kind, t: &Ty, v: &Declarator) -> R<()> {
        let mut ty = self.sized(t.clone(), &v.array, v.at)?;
        let q = &d.q;
        if ty.b == B::Void {
            return self.err(v.at, &format!("'{}' : a variable can't be void", v.name));
        }
        if ty.has_sampler() && kind != Kind::Uniform {
            return self.err(v.at, &format!("'{}' : samplers must be uniforms", v.name));
        }
        if ty.size() > 1 << 16 {
            return self.err(v.at, &format!("'{}' : too big", v.name));
        }
        let mut location = None;
        let mut index = 0;
        for (at, n, x) in &q.layout {
            match &**n {
                "location" if self.version >= 330 || self.explicit_attrib => {
                    if !matches!((kind, self.stage), (Kind::In, Stage::Vertex) | (Kind::Out, Stage::Fragment)) {
                        return self.err(*at, "'location' : only on vertex inputs and fragment outputs");
                    }
                    location = Some(match x {
                        Some(e) => self.const_int(e, "location")?,
                        None => return self.err(*at, "'location' : needs a value"),
                    });
                }
                "index" if (self.version >= 330 || self.explicit_attrib) && kind == Kind::Out && self.stage == Stage::Fragment => {
                    index = match x {
                        Some(e) => self.const_int(e, "index")?,
                        None => return self.err(*at, "'index' : needs a value"),
                    };
                    if index > 1 {
                        return self.err(*at, "'index' : must be 0 or 1");
                    }
                }
                "origin_upper_left" | "pixel_center_integer" if &*v.name == "gl_FragCoord" && (self.version >= 150 || self.fragcoord_exts) => {
                    if &**n == "origin_upper_left" { self.upper_left = true } else { self.pixel_center = true }
                }
                _ => return self.err(*at, &format!("'{n}' : not a layout qualifier here")),
            }
        }
        // A geometry shader's inputs are arrays, one element a vertex.
        if self.stage == Stage::Geometry && kind == Kind::In && !self.prelude {
            let n = self.gs_vertices();
            match (ty.arr, n) {
                (None, _) => return self.err(v.at, &format!("'{}' : geometry shader inputs must be arrays", v.name)),
                (Some(0), Some(n)) => ty.arr = Some(n),
                (Some(0), None) => ty.arr = Some(6),
                (Some(k), Some(n)) if k != n => return self.err(v.at, &format!("'{}' : {k} elements, but the input primitive has {n} vertices", v.name)),
                _ => {}
            }
        }
        if v.name.starts_with("gl_") && !self.prelude {
            // Redeclaring a built-in: its size, interpolation or layout.
            let Some(Entry::Global(g)) = self.scopes[0].get(&v.name).cloned() else {
                return self.err(v.at, &format!("'{}' : names starting with gl_ are reserved", v.name));
            };
            let gl = &mut self.globals[g];
            let sized = ty.arr != Some(0);
            let max = gl.ty.arr;
            if gl.ty.b != ty.b || gl.ty.r != ty.r || gl.ty.arr.is_some() != ty.arr.is_some() || (sized && ty.arr > max) || gl.kind != kind {
                return self.err(v.at, &format!("'{}' : redeclared differently", v.name));
            }
            if sized && gl.base.is_none() {
                gl.ty.arr = ty.arr;
            }
            if let Some(i) = q.interp {
                gl.interp = i;
            }
            gl.redeclared = true;
            return Ok(());
        }
        self.check_name(v.at, &v.name)?;
        if matches!(kind, Kind::In | Kind::Out) && !self.prelude {
            if ty.b == B::Bool || matches!(&ty.b, B::Struct(_)) && (self.version < 150 || self.stage == Stage::Vertex && kind == Kind::In || self.stage == Stage::Fragment && kind == Kind::Out) {
                return self.err(v.at, &format!("'{}' : an input or output can't be a '{}'", v.name, ty.name()));
            }
            if ty.integral() && self.stage == Stage::Fragment && kind == Kind::In && q.interp != Some(Interp::Flat) {
                return self.err(v.at, &format!("'{}' : an integer input must be flat", v.name));
            }
            if ty.matrix() && self.stage == Stage::Fragment && kind == Kind::Out {
                return self.err(v.at, &format!("'{}' : a fragment output can't be a matrix", v.name));
            }
        }
        if ty.arr == Some(0) && v.init.is_none() && !self.prelude {
            ty.arr = Some(self.implicit.get(&v.name).copied().unwrap_or(1));
        }
        // The same global from another shader of the stage.
        if let Some(Entry::Global(g)) = self.scopes[1].get(&v.name).cloned() {
            let gl = self.globals[g].clone();
            if self.check || gl.at == v.at && gl.kind == Kind::Const {
                return self.err(v.at, &format!("'{}' : redefinition", v.name));
            }
            if gl.ty != ty && !(gl.ty.elem() == ty.elem() && gl.ty.arr.is_some() && ty.arr.is_some()) || gl.kind != kind {
                return self.err(v.at, &format!("'{}' : declared as '{}' here and as '{}' in another shader", v.name, ty.name(), gl.ty.name()));
            }
            if ty.arr > gl.ty.arr && gl.base.is_none() {
                self.globals[g].ty = ty.clone();
            }
            if v.init.is_none() {
                return Ok(());
            }
            return self.global_init(d, kind, ty, v, g);
        }
        if self.scopes[1].contains_key(&v.name) && !self.prelude {
            return self.err(v.at, &format!("'{}' : redefinition", v.name));
        }
        let g = self.new_global(&v.name, ty.clone(), kind, v.at);
        let gl = &mut self.globals[g];
        gl.interp = q.interp.unwrap_or_default();
        gl.centroid = q.centroid;
        gl.location = location;
        gl.index = index;
        if v.init.is_some() {
            self.global_init(d, kind, ty, v, g)?;
        } else if kind == Kind::Const {
            return self.err(v.at, &format!("'{}' : a const needs an initializer", v.name));
        }
        let s = if self.prelude { 0 } else { 1 };
        self.scopes[s].insert(v.name.clone(), Entry::Global(g));
        Ok(())
    }

    fn global_init(&mut self, d: &Decl, kind: Kind, ty: Ty, v: &Declarator, g: usize) -> R<()> {
        let i = v.init.as_ref().unwrap();
        if matches!(kind, Kind::In | Kind::Out) && kind == Kind::In || (kind == Kind::Uniform && self.version < 120) {
            return self.err(v.at, &format!("'{}' : can't have an initializer", v.name));
        }
        let x = self.eval(i)?;
        let mut ty = ty;
        if ty.arr == Some(0) {
            ty.arr = x.ty.arr;
            self.globals[g].ty = ty.clone();
        }
        let x = self.convert(v.at, x, &ty, "initializer")?;
        match kind {
            Kind::Const => {
                if self.konsts(&x).is_none() {
                    return self.err(v.at, &format!("'{}' : a const needs a constant initializer", v.name));
                }
                self.globals[g].val = Some(x);
            }
            Kind::Uniform => match self.konsts(&x) {
                Some(k) => self.globals[g].init = Some(k),
                None => return self.err(v.at, &format!("'{}' : a uniform's initializer must be constant", v.name)),
            },
            _ => {
                let p = self.global_place(g);
                self.store(d.at, &p, &x)?;
            }
        }
        self.top = 0;
        Ok(())
    }

    fn block(&mut self, b: &super::ast::Block) -> R<()> {
        let kind = match b.q.storage {
            Storage::Uniform if self.version >= 140 => Kind::Uniform,
            Storage::Uniform => return self.err(b.at, "uniform blocks need GLSL 1.40"),
            Storage::In if self.version >= 150 && self.stage != Stage::Vertex || self.prelude => Kind::In,
            Storage::Out if self.version >= 150 && self.stage != Stage::Fragment => Kind::Out,
            _ => return self.err(b.at, &format!("'{}' : a block of this kind isn't allowed here", b.name)),
        };
        let mut rm = false;
        let mut shared = true;
        for (at, n, _) in &b.q.layout {
            match (&**n, kind) {
                ("std140", Kind::Uniform) => shared = false,
                ("shared", Kind::Uniform) => shared = true,
                ("packed", Kind::Uniform) => shared = false,
                ("row_major", Kind::Uniform) => rm = true,
                ("column_major", Kind::Uniform) => rm = false,
                _ => return self.err(*at, &format!("'{n}' : not a layout qualifier for a block")),
            }
        }
        if &*b.name == "gl_PerVertex" && !self.prelude {
            // Redeclared with some of its members: all stay available.
            return Ok(());
        }
        self.check_name(b.at, &b.name)?;
        let mut fields = self.fields(&b.fields, rm, true)?;
        for f in fields.iter_mut().filter(|f| f.ty.arr == Some(0)) {
            f.ty.arr = Some(self.implicit.get(&f.name).copied().unwrap_or(1));
        }
        if let Some(f) = fields.iter().find(|f| f.ty.has_sampler()) {
            let n = f.name.clone();
            return self.err(b.at, &format!("'{n}' : a block can't hold samplers"));
        }
        let st = Arc::new(Struct { name: b.name.clone(), fields });
        let mut ty = self.sized(Ty::new(B::Struct(st.clone()), 1), &b.array, b.at)?;
        if self.stage == Stage::Geometry && kind == Kind::In {
            let n = self.gs_vertices().unwrap_or(6);
            match ty.arr {
                None => return self.err(b.at, &format!("'{}' : a geometry shader's input block must be an array", b.name)),
                Some(0) => ty.arr = Some(if self.prelude { 6 } else { n }),
                Some(k) if self.gs.input.is_some() && k != n => return self.err(b.at, &format!("'{}' : {k} elements, but the input primitive has {n} vertices", b.name)),
                _ => {}
            }
        }
        if let Some(i) = &b.instance {
            self.check_name(b.at, i)?;
        }
        let at = if self.prelude { 0 } else { 1 };
        let label = b.instance.clone().unwrap_or(b.name.clone());
        let gkind = if kind == Kind::Uniform {
            if ty.arr == Some(0) {
                return self.err(b.at, &format!("'{}' : an array of uniform blocks needs a size", b.name));
            }
            if let Some(o) = self.blocks.iter().position(|x| x.name == b.name) {
                if !self.check && self.blocks[o].ty == ty.elem() {
                    // Again, from another shader of the stage.
                    if self.scopes[1].contains_key(&label) || b.instance.is_none() {
                        return Ok(());
                    }
                }
                return self.err(b.at, &format!("'{}' : block declared twice, differently", b.name));
            }
            let first = self.blocks.len() as u16;
            let count = ty.arr.unwrap_or(1).min(64);
            let (_, size) = layout(&ty.elem(), false);
            if size > 65536 {
                return self.err(b.at, &format!("'{}' : a block can hold 65536 bytes at most", b.name));
            }
            for _ in 0..count {
                self.blocks.push(Block { name: b.name.clone(), ty: ty.elem(), instance: b.instance.is_some(), count, array: ty.arr.is_some(), size, used: false, shared });
            }
            Kind::Ubo(first)
        } else {
            kind
        };
        if self.scopes[at].contains_key(&label) {
            if self.check {
                return self.err(b.at, &format!("'{label}' : redefinition"));
            }
            return Ok(());
        }
        // Matching between stages goes by the block's name.
        let g = self.new_global(&b.name, ty, gkind, b.at);
        self.globals[g].block = b.instance.is_none();
        self.globals[g].interp = if st.fields.iter().any(|f| f.ty.integral()) { Interp::Flat } else { b.fields.iter().find_map(|f| f.q.interp).unwrap_or_default() };
        if b.instance.is_some() {
            self.scopes[at].insert(label, Entry::Global(g));
        } else {
            for (i, f) in st.fields.iter().enumerate() {
                self.check_name(b.at, &f.name)?;
                if self.scopes[at].insert(f.name.clone(), Entry::Member(g, i)).is_some() {
                    return self.err(b.at, &format!("'{}' : redefinition", f.name));
                }
            }
        }
        Ok(())
    }

    fn func(&mut self, f: &Arc<FnDef>) -> R<()> {
        self.check_name(f.at, &f.name)?;
        let ret = self.type_of(&f.ret)?;
        if ret.has_sampler() || ret.arr.is_some() && self.version < 120 {
            return self.err(f.at, &format!("'{}' : can't return a '{}'", f.name, ret.name()));
        }
        let mut params = Vec::new();
        for p in &f.params {
            let t = self.type_of(&p.ty)?;
            let t = self.sized(t, &p.array, p.at)?;
            if t.b == B::Void || t.arr == Some(0) {
                return self.err(p.at, &format!("a parameter can't be a '{}'", t.name()));
            }
            if !matches!(p.q.storage, Storage::None | Storage::In | Storage::Out | Storage::InOut) {
                return self.err(p.at, "a parameter can only be in, out, inout or const");
            }
            if t.has_sampler() && matches!(p.q.storage, Storage::Out | Storage::InOut) {
                return self.err(p.at, "a sampler can't be an out parameter");
            }
            params.push(t);
        }
        if &*f.name == "main" && (ret != VOID || !params.is_empty()) {
            return self.err(f.at, "'main' : must be void main()");
        }
        if matches!(self.scopes[1].get(&f.name), Some(Entry::Type(_) | Entry::Global(_))) {
            return self.err(f.at, &format!("'{}' : redefinition", f.name));
        }
        let list = self.funcs.entry(f.name.clone()).or_default();
        match list.iter_mut().find(|x| x.params == params) {
            Some(x) => {
                if x.ret != ret {
                    return self.err(f.at, &format!("'{}' : declared with another return type before", f.name));
                }
                if f.body.is_some() {
                    if x.def.body.is_some() {
                        return self.err(f.at, &format!("'{}' : function already has a body", f.name));
                    }
                    x.def = f.clone();
                }
            }
            None => list.push(Func { def: f.clone(), params: params.clone(), ret: ret.clone() }),
        }
        if self.check {
            if let Some(b) = &f.body {
                return self.check_body(f, &params, ret, b);
            }
        }
        Ok(())
    }

    /// Walk one function for its errors.
    fn check_body(&mut self, f: &FnDef, params: &[Ty], ret: Ty, body: &[St]) -> R<()> {
        self.code = Code::default();
        self.top = 0;
        self.cf = 0;
        self.dirty = vec![false];
        let mut scope = BTreeMap::new();
        for (p, ty) in f.params.iter().zip(params) {
            let base = self.alloc(ty.size());
            if let Some(n) = &p.name {
                self.check_name(p.at, n)?;
                let ro = if p.q.is_const { Some("it is a const parameter") } else if ty.has_sampler() { Some("it is a sampler") } else { None };
                if scope.insert(n.clone(), Entry::Var(Var { ty: ty.clone(), base, ro, depth: 0, val: None })).is_some() {
                    return self.err(p.at, &format!("'{n}' : two parameters with one name"));
                }
            }
        }
        self.scopes.push(scope);
        self.ret.push((ret.clone(), None, true));
        let r = self.stmts(body);
        self.ret.pop();
        self.scopes.truncate(2);
        let mut returns = false;
        for s in body {
            returns |= has_return(s);
        }
        if ret != VOID && !returns {
            return self.err(f.at, &format!("'{}' : no value is returned", f.name));
        }
        r
    }

    /// The program: `main` with everything it calls.
    pub fn main(&mut self) -> R<()> {
        let Some(f) = self.funcs.get("main").and_then(|v| v.iter().find(|f| f.def.body.is_some())).map(|f| f.def.clone()) else {
            return self.err((0, 0), "no main function");
        };
        let body = f.body.as_ref().unwrap();
        let early = early_return(body, true);
        self.calls.push(key("main", &[]));
        self.ret.push((VOID, None, early));
        if early {
            self.push(Ins::new(Op::FnBeg));
        }
        let r = self.stmts(body);
        if early {
            self.push(Ins::new(Op::FnEnd));
        }
        self.ret.pop();
        self.calls.pop();
        if self.too_big { Err(()) } else { r }
    }

    /// The finished stage, its registers in one file.
    pub fn finish(mut self) -> StageCode {
        let at = self.deepest as usize;
        let map = |r: &mut u16| {
            if *r >= FIXED {
                *r = (*r - FIXED + at as u16).min(0xFFFE);
            }
        };
        for i in self.code.ins.iter_mut() {
            let rd = reads(i.op);
            let n = i.n as usize;
            for k in 0..n.min(4) {
                map(&mut i.d[k]);
                if rd & 1 != 0 {
                    map(&mut i.a[k]);
                }
                if rd & 2 != 0 && !matches!(i.op, Op::LdI | Op::LdU) {
                    map(&mut i.b[k]);
                }
                if rd & 4 != 0 {
                    map(&mut i.c[k]);
                }
            }
            if matches!(i.op, Op::LdI | Op::StI) && i.imm >= FIXED as u32 {
                i.imm = i.imm - FIXED as u32 + at as u32;
            }
        }
        for t in self.code.tex.iter_mut() {
            map(&mut t.samp);
            map(&mut t.cmp);
            map(&mut t.lod);
            t.coord.iter_mut().chain(t.dx.iter_mut()).chain(t.dy.iter_mut()).chain(t.d.iter_mut()).for_each(map);
        }
        for g in self.globals.iter_mut() {
            if let Some(b) = g.base.as_mut() {
                map(b);
            }
        }
        self.code.nregs = at + self.fixed.len();
        StageCode {
            code: self.code,
            fixed: self.fixed,
            fixed_at: at,
            globals: self.globals,
            blocks: self.blocks,
            gs: self.gs,
            upper_left: self.upper_left,
            pixel_center: self.pixel_center,
            kills: self.kills,
        }
    }
}

fn has_return(s: &St) -> bool {
    match &s.k {
        Sk::Return(_) => true,
        Sk::Block(v) | Sk::Switch(_, v) => v.iter().any(has_return),
        Sk::If(_, a, b) => has_return(a) || b.as_ref().is_some_and(|b| has_return(b)),
        Sk::While(_, a) | Sk::DoWhile(a, _) | Sk::For(_, _, _, a) => has_return(a),
        _ => false,
    }
}

fn key(name: &str, params: &[Ty]) -> Sym {
    let mut s = String::from(name);
    for p in params {
        s += ",";
        s += &p.name();
    }
    s.into()
}

/// The names a function's own body declares, and its parameters'.
fn scope_names(f: &FnDef) -> BTreeSet<Sym> {
    fn go(s: &St, out: &mut BTreeSet<Sym>) {
        let decl = |d: &Decl, out: &mut BTreeSet<Sym>| d.vars.iter().for_each(|v| {
            out.insert(v.name.clone());
        });
        match &s.k {
            Sk::Decl(d) => decl(d, out),
            Sk::Block(v) | Sk::Switch(_, v) => v.iter().for_each(|x| go(x, out)),
            Sk::If(_, a, b) => {
                go(a, out);
                if let Some(b) = b {
                    go(b, out);
                }
            }
            Sk::While(c, a) => {
                if let CondEx::Decl(d) = c {
                    decl(d, out);
                }
                go(a, out);
            }
            Sk::DoWhile(a, _) => go(a, out),
            Sk::For(i, c, _, b) => {
                if let Some(i) = i {
                    go(i, out);
                }
                if let Some(CondEx::Decl(d)) = c {
                    decl(d, out);
                }
                go(b, out);
            }
            _ => {}
        }
    }
    let mut out: BTreeSet<Sym> = f.params.iter().filter_map(|p| p.name.clone()).collect();
    f.body.iter().flatten().for_each(|s| go(s, &mut out));
    out
}

/// Whether each scalar of `ty` is a float.
fn leaves(ty: &Ty, out: &mut Vec<bool>) {
    for _ in 0..ty.arr.unwrap_or(1) {
        match &ty.b {
            B::Struct(s) => s.fields.iter().for_each(|f| leaves(&f.ty, out)),
            b => out.extend(core::iter::repeat_n(*b == B::Float, ty.r as usize * ty.c as usize)),
        }
    }
}

// -----| std140 |-----

/// Alignment and size of `ty` in a uniform block.
pub fn layout(ty: &Ty, rm: bool) -> (u32, u32) {
    if let Some(n) = ty.arr {
        let st = array_stride(&ty.elem(), rm);
        return (layout(&ty.elem(), rm).0.next_multiple_of(16), st.saturating_mul(n));
    }
    if let B::Struct(s) = &ty.b {
        let mut a = 16;
        let mut o = 0u32;
        for f in &s.fields {
            let (fa, fs) = layout(&f.ty, f.row_major);
            a = a.max(fa);
            o = o.next_multiple_of(fa).saturating_add(fs).min(1 << 30);
        }
        return (a, o.next_multiple_of(a));
    }
    if ty.matrix() {
        return (16, 16 * if rm { ty.r } else { ty.c } as u32);
    }
    match ty.r {
        1 => (4, 4),
        2 => (8, 8),
        n => (16, n as u32 * 4),
    }
}

/// Bytes between elements of an array of `e`.
pub fn array_stride(e: &Ty, rm: bool) -> u32 {
    let (a, s) = layout(e, rm);
    s.next_multiple_of(a.next_multiple_of(16))
}

/// Where each field of `s` is.
pub fn offsets(s: &Struct) -> Vec<u32> {
    let mut o = 0u32;
    s.fields.iter().map(|f| {
        let (a, n) = layout(&f.ty, f.row_major);
        let at = o.next_multiple_of(a);
        o = at.saturating_add(n).min(1 << 30);
        at
    }).collect()
}
