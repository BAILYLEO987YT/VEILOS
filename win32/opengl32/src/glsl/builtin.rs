//! GLSL's built-in functions, as instructions.

use alloc::string::String;
use alloc::vec::Vec;
use alloc::{format, vec};

use super::ast::At;
use super::gen::{Gen, Val, R};
use super::ir::*;
use super::types::*;
use super::Stage;

const NAMES: &[&str] = &[
    "radians", "degrees", "sin", "cos", "tan", "asin", "acos", "atan", "sinh", "cosh", "tanh", "asinh", "acosh", "atanh", "pow", "exp", "log", "exp2", "log2",
    "sqrt", "inversesqrt", "abs", "sign", "floor", "trunc", "round", "roundEven", "ceil", "fract", "mod", "modf", "min", "max", "clamp", "mix", "step",
    "smoothstep", "isnan", "isinf", "floatBitsToInt", "floatBitsToUint", "intBitsToFloat", "uintBitsToFloat", "length", "distance", "dot", "cross", "normalize",
    "ftransform", "faceforward", "reflect", "refract", "matrixCompMult", "outerProduct", "transpose", "determinant", "inverse", "lessThan", "lessThanEqual",
    "greaterThan", "greaterThanEqual", "equal", "notEqual", "any", "all", "not", "dFdx", "dFdy", "fwidth", "noise1", "noise2", "noise3", "noise4", "EmitVertex",
    "EndPrimitive",
];

pub fn known(n: &str) -> bool {
    NAMES.contains(&n) || n.starts_with("texture") || n.starts_with("shadow") || n.starts_with("texelFetch")
}

/// A texture function's name, taken apart.
#[derive(Default, Clone, Copy, Debug)]
struct TexFn {
    /// The sampler it needs (the old names say it), if it isn't by type.
    dim: Option<Dim>,
    shadow: bool,
    proj: bool,
    lod: bool,
    grad: bool,
    offset: bool,
    fetch: bool,
    size: bool,
}

fn tex_name(n: &str, version: u32, compat: bool, stage: Stage) -> Option<TexFn> {
    let mut f = TexFn::default();
    if version >= 130 {
        if n == "textureSize" {
            return Some(TexFn { size: true, ..f });
        }
        if let Some(r) = n.strip_prefix("texelFetch") {
            return match r {
                "" => Some(TexFn { fetch: true, ..f }),
                "Offset" => Some(TexFn { fetch: true, offset: true, ..f }),
                _ => None,
            };
        }
        if let Some(mut r) = n.strip_prefix("texture") {
            let take = |r: &mut &str, w: &str| match r.strip_prefix(w) {
                Some(x) => {
                    *r = x;
                    true
                }
                None => false,
            };
            f.proj = take(&mut r, "Proj");
            f.lod = take(&mut r, "Lod");
            f.grad = !f.lod && take(&mut r, "Grad");
            f.offset = take(&mut r, "Offset");
            if r.is_empty() {
                return Some(f);
            }
        }
    }
    // The names of GLSL 1.10 and 1.20 (gone from the core profile's 1.40).
    let mut f = TexFn::default();
    let (mut r, shadow) = match n.strip_prefix("texture") {
        Some(r) => (r, false),
        None => (n.strip_prefix("shadow")?, true),
    };
    f.shadow = shadow;
    let dims: &[(&str, Dim)] = &[("2DRect", Dim::Rect), ("1D", Dim::D1), ("2D", Dim::D2), ("3D", Dim::D3), ("Cube", Dim::Cube)];
    let (w, d) = dims.iter().find(|d| r.starts_with(d.0))?;
    if shadow && matches!(d, Dim::D3 | Dim::Cube) {
        return None;
    }
    r = &r[w.len()..];
    f.dim = Some(*d);
    if let Some(x) = r.strip_prefix("Proj") {
        if *d == Dim::Cube {
            return None;
        }
        f.proj = true;
        r = x;
    }
    if *d != Dim::Rect || r.starts_with("Grad") {
        if let Some(x) = r.strip_prefix("GradARB") {
            f.grad = true;
            r = x;
        } else if let Some(x) = r.strip_prefix("Lod") {
            // In a fragment shader: from GL_ARB_shader_texture_lod.
            let _ = stage;
            f.lod = true;
            r = x;
        }
    }
    if !r.is_empty() || (!compat && version >= 140) {
        return None;
    }
    Some(f)
}

fn coords(d: Dim) -> usize {
    match d {
        Dim::D1 | Dim::Buf => 1,
        Dim::D2 | Dim::Rect | Dim::A1 | Dim::Ms => 2,
        _ => 3,
    }
}

impl Gen<'_> {
    pub fn builtin(&mut self, at: At, name: &str, v: &[Val]) -> Option<R<Val>> {
        if let Some(f) = tex_name(name, self.version, self.compat, self.stage) {
            if !v.is_empty() {
                return self.texture(at, name, f, v);
            }
        }
        let since = match name {
            "sinh" | "cosh" | "tanh" | "asinh" | "acosh" | "atanh" | "trunc" | "round" | "roundEven" | "modf" | "isnan" | "isinf" => 130,
            "outerProduct" | "transpose" => 120,
            "determinant" | "inverse" => 140,
            "EmitVertex" | "EndPrimitive" => 150,
            "floatBitsToInt" | "floatBitsToUint" | "intBitsToFloat" | "uintBitsToFloat" => 130,
            _ => 110,
        };
        if self.version < since {
            return None;
        }
        // Integer arguments of functions that want floats.
        let fl = |me: &mut Self, x: &Val| -> Option<Val> {
            if !x.ty.numeric() || x.ty.matrix() {
                return None;
            }
            if x.ty.b == B::Float {
                return Some(x.clone());
            }
            (me.version >= 120).then(|| me.cast(x, &B::Float))
        };
        let one = |op: Op| Some(op);
        // genType f(genType)
        let simple = match name {
            "sin" => one(Op::Sin),
            "cos" => one(Op::Cos),
            "tan" => one(Op::Tan),
            "asin" => one(Op::Asin),
            "acos" => one(Op::Acos),
            "atan" if v.len() == 1 => one(Op::Atan),
            "exp" => one(Op::Exp),
            "log" => one(Op::Log),
            "exp2" => one(Op::Exp2),
            "log2" => one(Op::Log2),
            "sqrt" => one(Op::Sqrt),
            "inversesqrt" => one(Op::Rsq),
            "floor" => one(Op::Floor),
            "trunc" => one(Op::Trunc),
            "round" => one(Op::Round),
            "roundEven" => one(Op::RoundEven),
            "ceil" => one(Op::Ceil),
            "fract" => one(Op::Fract),
            "dFdx" if self.stage == Stage::Fragment => one(Op::DFdx),
            "dFdy" if self.stage == Stage::Fragment => one(Op::DFdy),
            _ => None,
        };
        if let (Some(op), [x]) = (simple, v) {
            let x = fl(self, x)?;
            return Some(Ok(self.op1(op, &x)));
        }
        match (name, v) {
            ("radians" | "degrees", [x]) => {
                let x = fl(self, x)?;
                let k = self.fval(if name == "radians" { core::f32::consts::PI / 180.0 } else { 180.0 / core::f32::consts::PI });
                Some(Ok(self.op2(Op::Mul, &x, &k)))
            }
            ("abs" | "sign", [x]) if matches!(x.ty.b, B::Int) && x.ty.numeric() && self.version >= 130 => Some(Ok(self.op1(if name == "abs" { Op::IAbs } else { Op::ISign }, x))),
            ("abs" | "sign", [x]) => {
                let x = fl(self, x)?;
                Some(Ok(self.op1(if name == "abs" { Op::Abs } else { Op::Sign }, &x)))
            }
            ("sinh" | "cosh" | "tanh", [x]) => {
                let x = fl(self, x)?;
                let e = self.op1(Op::Exp, &x);
                let i = self.op1(Op::Rcp, &e);
                let half = self.fval(0.5);
                let d = self.op2(Op::Sub, &e, &i);
                let s = self.op2(Op::Add, &e, &i);
                Some(Ok(match name {
                    "sinh" => {
                        // Near 0 the difference of exponentials cancels:
                        // the series there.
                        let big = self.op2(Op::Mul, &d, &half);
                        let x2 = self.op2(Op::Mul, &x, &x);
                        let (a, b, one) = (self.fval(1.0 / 120.0), self.fval(1.0 / 6.0), self.fval(1.0));
                        let p = self.op2(Op::Mul, &x2, &a);
                        let p = self.op2(Op::Add, &p, &b);
                        let p = self.op2(Op::Mul, &p, &x2);
                        let p = self.op2(Op::Add, &p, &one);
                        let small = self.op2(Op::Mul, &p, &x);
                        let ax = self.op1(Op::Abs, &x);
                        let near = self.op2(Op::FLt, &ax, &half);
                        self.select(&near, &small, &big)
                    }
                    "cosh" => self.op2(Op::Mul, &s, &half),
                    // Past 9 it's 1 to the last bit, and e^x may be infinite.
                    _ => {
                        let q = self.op2(Op::Div, &d, &s);
                        let nine = self.fval(9.0);
                        let ax = self.op1(Op::Abs, &x);
                        let far = self.op2(Op::FLt, &nine, &ax);
                        let sg = self.op1(Op::Sign, &x);
                        self.select(&far, &sg, &q)
                    }
                }))
            }
            ("asinh" | "acosh" | "atanh", [x]) => {
                let x = fl(self, x)?;
                let one = self.fval(1.0);
                Some(Ok(if name == "atanh" {
                    // ln((1 + x) / (1 - x)) / 2
                    let a = self.op2(Op::Add, &one, &x);
                    let b = self.op2(Op::Sub, &one, &x);
                    let q = self.op2(Op::Div, &a, &b);
                    let l = self.op1(Op::Log, &q);
                    let h = self.fval(0.5);
                    self.op2(Op::Mul, &l, &h)
                } else {
                    // sign(x) ln(|x| + sqrt(x^2 +- 1))
                    let a = if name == "asinh" { self.op1(Op::Abs, &x) } else { x.clone() };
                    let q = self.op2(Op::Mul, &x, &x);
                    let q = self.op2(if name == "asinh" { Op::Add } else { Op::Sub }, &q, &one);
                    let q = self.op1(Op::Sqrt, &q);
                    let q = self.op2(Op::Add, &a, &q);
                    let l = self.op1(Op::Log, &q);
                    if name == "asinh" {
                        let s = self.op1(Op::Sign, &x);
                        self.op2(Op::Mul, &l, &s)
                    } else {
                        l
                    }
                }))
            }
            ("pow" | "atan", [a, b]) => {
                let (a, b) = (fl(self, a)?, fl(self, b)?);
                (a.ty == b.ty).then(|| Ok(self.op2(if name == "pow" { Op::Pow } else { Op::Atan2 }, &a, &b)))
            }
            ("mod", [a, b]) => {
                let (a, b) = (fl(self, a)?, fl(self, b)?);
                (a.ty == b.ty || b.ty.scalar()).then(|| Ok(self.op2(Op::Mod, &a, &b)))
            }
            ("min" | "max", [a, b]) => {
                let (a, b) = self.same(a, b)?;
                (a.ty == b.ty || b.ty.scalar()).then(|| {
                    let op = match (name, &a.ty.b) {
                        ("min", B::Float) => Op::Min,
                        ("min", B::Int) => Op::IMin,
                        ("min", _) => Op::UMin,
                        (_, B::Float) => Op::Max,
                        (_, B::Int) => Op::IMax,
                        _ => Op::UMax,
                    };
                    Ok(self.op2(op, &a, &b))
                })
            }
            ("clamp", [x, a, b]) => {
                let (x, a) = self.same(x, a)?;
                let (x, b) = self.same(&x, b)?;
                let a = self.cast(&a, &x.ty.b);
                if a.ty != b.ty || (a.ty != x.ty && !a.ty.scalar()) {
                    return None;
                }
                let (lo, hi) = match x.ty.b {
                    B::Float => {
                        if self.konst(a.r[0]) == Some(0) && self.konst(b.r[0]) == Some(0x3F80_0000) && a.ty.scalar() {
                            return Some(Ok(self.op1(Op::Sat, &x)));
                        }
                        let r = self.op(Op::Clamp, x.r.len(), &x.r, &a.r, &b.r);
                        return Some(Ok(self.val(x.ty, r)));
                    }
                    B::Int => (Op::IMax, Op::IMin),
                    _ => (Op::UMax, Op::UMin),
                };
                let y = self.op2(lo, &x, &a);
                Some(Ok(self.op2(hi, &y, &b)))
            }
            ("mix", [a, b, c]) if c.ty.b == B::Bool && c.ty.arr.is_none() && self.version >= 130 => {
                let (a, b) = self.same(a, b)?;
                (a.ty == b.ty && a.ty.r == c.ty.r).then(|| Ok(self.select(c, &b, &a)))
            }
            ("mix", [a, b, c]) => {
                let (a, b, c) = (fl(self, a)?, fl(self, b)?, fl(self, c)?);
                if a.ty != b.ty || (c.ty != a.ty && !c.ty.scalar()) {
                    return None;
                }
                let r = self.op(Op::Mix, a.r.len(), &a.r, &b.r, &c.r);
                Some(Ok(self.val(a.ty, r)))
            }
            ("step", [e, x]) => {
                let (e, x) = (fl(self, e)?, fl(self, x)?);
                (e.ty == x.ty || e.ty.scalar()).then(|| Ok(self.op2(Op::Step, &e, &x)))
            }
            ("smoothstep", [a, b, x]) => {
                let (a, b, x) = (fl(self, a)?, fl(self, b)?, fl(self, x)?);
                if a.ty != b.ty || (a.ty != x.ty && !a.ty.scalar()) {
                    return None;
                }
                let n = self.op2(Op::Sub, &x, &a);
                let d = self.op2(Op::Sub, &b, &a);
                let t = self.op2(Op::Div, &n, &d);
                let t = self.op1(Op::Sat, &t);
                let t2 = self.op2(Op::Mul, &t, &t);
                let (two, three) = (self.fval(-2.0), self.fval(3.0));
                let r = self.op(Op::Mad, t.r.len(), &t.r, &two.r, &three.r);
                let r = self.val(t.ty.clone(), r);
                Some(Ok(self.op2(Op::Mul, &t2, &r)))
            }
            ("isnan" | "isinf", [x]) if x.ty.b == B::Float && x.ty.numeric() => {
                let mut r = if name == "isnan" {
                    self.op2(Op::FNe, x, x)
                } else {
                    let a = self.op1(Op::Abs, x);
                    let i = self.fval(f32::INFINITY);
                    self.op2(Op::FEq, &a, &i)
                };
                r.ty = Ty::new(B::Bool, x.ty.r);
                Some(Ok(r))
            }
            ("floatBitsToInt" | "floatBitsToUint", [x]) if x.ty.b == B::Float && x.ty.numeric() => {
                Some(Ok(Val { ty: Ty { b: if name.ends_with("Int") { B::Int } else { B::Uint }, ..x.ty.clone() }, ..x.clone() }))
            }
            ("intBitsToFloat", [x]) if x.ty.b == B::Int && x.ty.numeric() => Some(Ok(Val { ty: Ty { b: B::Float, ..x.ty.clone() }, ..x.clone() })),
            ("uintBitsToFloat", [x]) if x.ty.b == B::Uint && x.ty.numeric() => Some(Ok(Val { ty: Ty { b: B::Float, ..x.ty.clone() }, ..x.clone() })),
            ("length", [x]) => {
                let x = fl(self, x)?;
                Some(Ok(self.length(&x)))
            }
            ("distance", [a, b]) => {
                let (a, b) = (fl(self, a)?, fl(self, b)?);
                (a.ty == b.ty).then(|| {
                    let d = self.op2(Op::Sub, &a, &b);
                    Ok(self.length(&d))
                })
            }
            ("dot", [a, b]) => {
                let (a, b) = (fl(self, a)?, fl(self, b)?);
                (a.ty == b.ty).then(|| {
                    let r = self.dot(&a.r, &b.r);
                    Ok(self.val(FLOAT, vec![r]))
                })
            }
            ("cross", [a, b]) => {
                let (a, b) = (fl(self, a)?, fl(self, b)?);
                if a.ty != Ty::vec(3) || b.ty != a.ty {
                    return None;
                }
                let s = |v: &Val, i: [usize; 3]| -> Vec<u16> { i.iter().map(|&k| v.r[k]).collect() };
                let x = self.op(Op::Mul, 3, &s(&a, [1, 2, 0]), &s(&b, [2, 0, 1]), &[]);
                let y = self.op(Op::Mul, 3, &s(&a, [2, 0, 1]), &s(&b, [1, 2, 0]), &[]);
                let r = self.op(Op::Sub, 3, &x, &y, &[]);
                Some(Ok(self.val(a.ty, r)))
            }
            ("normalize", [x]) => {
                let x = fl(self, x)?;
                if x.ty.r == 1 {
                    return Some(Ok(self.op1(Op::Sign, &x)));
                }
                let d = self.dot(&x.r, &x.r);
                let l = self.op(Op::Rsq, 1, &[d], &[], &[]);
                let r = self.op(Op::Mul, x.r.len(), &x.r, &l, &[]);
                Some(Ok(self.val(x.ty, r)))
            }
            ("faceforward", [n, i, r]) => {
                let (n, i, r) = (fl(self, n)?, fl(self, i)?, fl(self, r)?);
                if n.ty != i.ty || n.ty != r.ty {
                    return None;
                }
                let d = self.dot(&r.r, &i.r);
                let z = self.kf(0.0);
                let c = self.op(Op::FLt, 1, &[d], &[z], &[]);
                let m = self.op1(Op::Neg, &n);
                let c = self.val(BOOL, c);
                Some(Ok(self.select(&c, &n, &m)))
            }
            ("reflect", [i, n]) => {
                let (i, n) = (fl(self, i)?, fl(self, n)?);
                if n.ty != i.ty {
                    return None;
                }
                let d = self.dot(&n.r, &i.r);
                let m2 = self.kf(-2.0);
                let d = self.op(Op::Mul, 1, &[d], &[m2], &[]);
                let r = self.op(Op::Mad, n.r.len(), &n.r, &d, &i.r);
                Some(Ok(self.val(i.ty, r)))
            }
            ("refract", [i, n, e]) => {
                let (i, n, e) = (fl(self, i)?, fl(self, n)?, fl(self, e)?);
                if n.ty != i.ty || !e.ty.scalar() {
                    return None;
                }
                let one = self.kf(1.0);
                let z = self.kf(0.0);
                let d = self.dot(&n.r, &i.r);
                // k = 1 - e^2 (1 - d^2)
                let d2 = self.op(Op::Mul, 1, &[d], &[d], &[]);
                let s = self.op(Op::Sub, 1, &[one], &d2, &[]);
                let e2 = self.op(Op::Mul, 1, &e.r, &e.r, &[]);
                let s = self.op(Op::Mul, 1, &s, &e2, &[]);
                let k = self.op(Op::Sub, 1, &[one], &s, &[]);
                let neg = self.op(Op::FLt, 1, &k, &[z], &[]);
                let k = self.op(Op::Max, 1, &k, &[z], &[]);
                let k = self.op(Op::Sqrt, 1, &k, &[], &[]);
                // e i - (e d + sqrt(k)) n
                let f = self.op(Op::Mad, 1, &e.r, &[d], &k);
                let a = self.op(Op::Mul, i.r.len(), &i.r, &e.r, &[]);
                let b = self.op(Op::Mul, i.r.len(), &n.r, &f, &[]);
                let r = self.op(Op::Sub, i.r.len(), &a, &b, &[]);
                let r = self.op(Op::Sel, i.r.len(), &neg, &[z], &r);
                Some(Ok(self.val(i.ty, r)))
            }
            ("ftransform", []) if self.compat && self.stage == Stage::Vertex => {
                use super::ast::{Ek, Ex};
                use alloc::boxed::Box;
                let id = |n: &str| Box::new(Ex { at, k: Ek::Id(n.into()) });
                let e = Ex { at, k: Ek::Bin("*", id("gl_ModelViewProjectionMatrix"), id("gl_Vertex")) };
                Some(self.eval(&e))
            }
            ("matrixCompMult", [a, b]) if a.ty == b.ty && a.ty.matrix() && a.ty.arr.is_none() => Some(Ok(self.op2(Op::Mul, a, b))),
            ("outerProduct", [c, r]) => {
                let (c, r) = (fl(self, c)?, fl(self, r)?);
                if c.ty.r < 2 || r.ty.r < 2 {
                    return None;
                }
                let mut out = Vec::new();
                for x in &r.r {
                    out.extend(self.op(Op::Mul, c.r.len(), &c.r, &[*x], &[]));
                }
                Some(Ok(self.val(Ty { b: B::Float, r: c.ty.r, c: r.ty.r, arr: None }, out)))
            }
            ("transpose", [m]) if m.ty.matrix() && m.ty.arr.is_none() => {
                let (r, c) = (m.ty.r as usize, m.ty.c as usize);
                let out = (0..r * c).map(|i| m.r[(i % c) * r + i / c]).collect();
                Some(Ok(Val { ty: Ty { b: B::Float, r: c as u8, c: r as u8, arr: None }, r: out, tmp: false }))
            }
            ("determinant" | "inverse", [m]) if m.ty.matrix() && m.ty.arr.is_none() && m.ty.r == m.ty.c => {
                let n = m.ty.r as usize;
                // Cofactors along the first column; the inverse wants all.
                let cof = |me: &mut Self, r: usize, c: usize| -> u16 {
                    let rows: Vec<usize> = (0..n).filter(|&x| x != r).collect();
                    let cols: Vec<usize> = (0..n).filter(|&x| x != c).collect();
                    let v = me.minor(m, &rows, &cols);
                    if (r + c) % 2 == 1 { me.op(Op::Neg, 1, &[v], &[], &[])[0] } else { v }
                };
                let first: Vec<u16> = (0..n).map(|r| cof(self, r, 0)).collect();
                let det = self.dot(&m.r[..n], &first);
                if name == "determinant" {
                    return Some(Ok(self.val(FLOAT, vec![det])));
                }
                let id = self.op(Op::Rcp, 1, &[det], &[], &[]);
                let mut adj = vec![0u16; n * n];
                for c in 0..n {
                    for r in 0..n {
                        // inverse[c][r] = cofactor(c, r) / det
                        adj[c * n + r] = if r == 0 { first[c] } else { cof(self, c, r) };
                    }
                }
                let r = self.op(Op::Mul, n * n, &adj, &id, &[]);
                Some(Ok(self.val(m.ty.clone(), r)))
            }
            ("lessThan" | "lessThanEqual" | "greaterThan" | "greaterThanEqual" | "equal" | "notEqual", [a, b]) => {
                let eq = matches!(name, "equal" | "notEqual");
                let (a, b) = if a.ty == b.ty && a.ty.b == B::Bool && eq { (a.clone(), b.clone()) } else { self.same(a, b)? };
                if a.ty != b.ty || a.ty.r < 2 || !a.ty.plain() || a.ty.matrix() {
                    return None;
                }
                let (x, y) = if name.starts_with("greater") { (&b, &a) } else { (&a, &b) };
                let op = match (eq, name.ends_with("Equal"), &a.ty.b) {
                    (true, _, B::Float) => if name == "equal" { Op::FEq } else { Op::FNe },
                    (true, ..) => if name == "equal" { Op::IEq } else { Op::INe },
                    (_, false, B::Float) => Op::FLt,
                    (_, true, B::Float) => Op::FLe,
                    (_, false, B::Int) => Op::ILt,
                    (_, true, B::Int) => Op::ILe,
                    (_, false, _) => Op::ULt,
                    _ => Op::ULe,
                };
                let mut r = self.op2(op, x, y);
                r.ty = Ty::new(B::Bool, a.ty.r);
                Some(Ok(r))
            }
            ("any" | "all", [x]) if x.ty.b == B::Bool && x.ty.plain() && x.ty.r > 1 => {
                let r = self.all(x.r.clone(), if name == "any" { Op::Or } else { Op::And });
                Some(Ok(self.val(BOOL, vec![r])))
            }
            ("not", [x]) if x.ty.b == B::Bool && x.ty.plain() && x.ty.r > 1 => Some(Ok(self.op1(Op::Not, x))),
            ("fwidth", [x]) if self.stage == Stage::Fragment => {
                let x = fl(self, x)?;
                let a = self.op1(Op::DFdx, &x);
                let a = self.op1(Op::Abs, &a);
                let b = self.op1(Op::DFdy, &x);
                let b = self.op1(Op::Abs, &b);
                Some(Ok(self.op2(Op::Add, &a, &b)))
            }
            // As every driver has them: 0.
            ("noise1" | "noise2" | "noise3" | "noise4", [x]) => {
                fl(self, x)?;
                let n = name.as_bytes()[5] - b'0';
                let z = self.kf(0.0);
                Some(Ok(Val { ty: Ty::vec(n), r: vec![z; n as usize], tmp: false }))
            }
            ("EmitVertex" | "EndPrimitive", []) if self.stage == Stage::Geometry => {
                self.push(Ins::new(if name == "EmitVertex" { Op::Emit } else { Op::EndPrim }));
                Some(Ok(Val { ty: VOID, r: Vec::new(), tmp: false }))
            }
            _ => None,
        }
    }

    /// Whether modf's second argument gets written (gen.rs asks before it
    /// evaluates the arguments): the fraction, and the whole part.
    pub fn modf(&mut self, x: &Val) -> (Val, Val) {
        let w = self.op1(Op::Trunc, x);
        (self.op2(Op::Sub, x, &w), w)
    }

    /// Both numbers with one basic type: ints become floats or uints.
    fn same(&mut self, a: &Val, b: &Val) -> Option<(Val, Val)> {
        if !a.ty.numeric() || !b.ty.numeric() || a.ty.matrix() || b.ty.matrix() {
            return None;
        }
        if a.ty.b == b.ty.b {
            // Before 1.30 only floats have these functions.
            if a.ty.b != B::Float && self.version < 130 {
                return (self.version >= 120).then(|| (self.cast(a, &B::Float), self.cast(b, &B::Float)));
            }
            return Some((a.clone(), b.clone()));
        }
        if self.version < 120 {
            return None;
        }
        let to = if a.ty.b == B::Float || b.ty.b == B::Float { B::Float } else { B::Uint };
        Some((self.cast(a, &to), self.cast(b, &to)))
    }

    /// c ? a : b, `c` one bool or one a component.
    fn select(&mut self, c: &Val, a: &Val, b: &Val) -> Val {
        let r = self.op(Op::Sel, a.r.len(), &c.r, &a.r, &b.r);
        self.val(a.ty.clone(), r)
    }

    fn length(&mut self, x: &Val) -> Val {
        if x.ty.r == 1 {
            return self.op1(Op::Abs, x);
        }
        let d = self.dot(&x.r, &x.r);
        let r = self.op(Op::Sqrt, 1, &[d], &[], &[]);
        self.val(FLOAT, r)
    }

    /// The determinant of `m`'s `rows` and `cols`.
    fn minor(&mut self, m: &Val, rows: &[usize], cols: &[usize]) -> u16 {
        let n = m.ty.r as usize;
        let e = |r: usize, c: usize| m.r[cols[c] * n + rows[r]];
        match rows.len() {
            1 => e(0, 0),
            2 => {
                let a = self.op(Op::Mul, 1, &[e(0, 0)], &[e(1, 1)], &[]);
                let b = self.op(Op::Mul, 1, &[e(1, 0)], &[e(0, 1)], &[]);
                self.op(Op::Sub, 1, &a, &b, &[])[0]
            }
            _ => {
                let mut acc: Option<u16> = None;
                for r in 0..3 {
                    let rr: Vec<usize> = (0..3).filter(|&x| x != r).map(|x| rows[x]).collect();
                    let c = self.minor(m, &rr, &cols[1..]);
                    let t = self.op(Op::Mul, 1, &[e(r, 0)], &[c], &[])[0];
                    acc = Some(match acc {
                        None => t,
                        Some(a) => self.op(if r == 1 { Op::Sub } else { Op::Add }, 1, &[a], &[t], &[])[0],
                    });
                }
                acc.unwrap()
            }
        }
    }

    // -----| textures |-----

    fn texture(&mut self, at: At, name: &str, f: TexFn, v: &[Val]) -> Option<R<Val>> {
        let B::Samp(s) = v[0].ty.b.clone() else { return None };
        if v[0].ty.arr.is_some() {
            return None;
        }
        if let Some(d) = f.dim {
            if d != s.dim || f.shadow != s.shadow || s.kind != b'f' {
                return None;
            }
        }
        // What this kind of sampler can't do.
        let bad = match s.dim {
            Dim::Buf => !(f.fetch || f.size) || f.offset,
            Dim::Ms | Dim::MsA => !(f.fetch || f.size) || f.offset,
            Dim::Rect => f.lod,
            Dim::Cube => f.fetch || f.offset || f.proj,
            Dim::A1 | Dim::A2 => f.proj,
            _ => false,
        };
        let bad = bad || (f.fetch && s.shadow) || (s.shadow && f.lod && matches!(s.dim, Dim::A2 | Dim::Cube)) || (s.shadow && f.offset && s.dim == Dim::A2 && !f.grad);
        if bad || (self.version < 140 && matches!(s.dim, Dim::Rect) && f.dim.is_none() && self.version < 130) {
            return None;
        }
        let z = self.k(0);
        let mut t = TexIns {
            samp: v[0].r[0],
            dim: s.dim,
            shadow: s.shadow,
            op: TexOp::Auto,
            coord: [z; 4],
            cmp: z,
            lod: z,
            dx: [z; 3],
            dy: [z; 3],
            off: [0; 3],
            d: [0; 4],
        };
        let kind = match s.kind {
            b'i' => B::Int,
            b'u' => B::Uint,
            _ => B::Float,
        };
        let mut args = v[1..].iter();
        let n = coords(s.dim);
        let int = |x: Option<&Val>, n: usize| x.filter(|x| x.ty == Ty::new(B::Int, n as u8)).cloned();
        if f.size {
            let levels = !matches!(s.dim, Dim::Rect | Dim::Buf | Dim::Ms | Dim::MsA);
            if levels {
                t.lod = int(args.next(), 1)?.r[0];
            }
            t.op = TexOp::Size;
            let n = if s.dim == Dim::Cube { 2 } else { n };
            return args.next().is_none().then(|| self.tex(t, Ty::new(B::Int, n as u8)));
        }
        if f.fetch {
            let p = int(args.next(), n)?;
            t.coord[..n].copy_from_slice(&p.r);
            if !matches!(s.dim, Dim::Rect | Dim::Buf) {
                t.lod = int(args.next(), 1)?.r[0];
            }
            t.op = TexOp::Fetch;
        } else {
            // The coordinates, then the depth to compare, then the divisor.
            let p = args.next()?;
            let p = if p.ty.b == B::Float { p.clone() } else if p.ty.numeric() && self.version >= 120 { self.cast(p, &B::Float) } else { return None };
            if !p.ty.numeric() || p.ty.matrix() {
                return None;
            }
            let have = p.r.len();
            // (1D shadow coordinates leave the second component out.)
            let cmp_at = if s.shadow { Some(n.max(2)) } else { None };
            let need = cmp_at.map_or(n, |c| c + 1) + f.proj as usize;
            // Projection takes the last component of any longer vector.
            if !(have == need || (f.proj && !s.shadow && have == 4)) || (cmp_at == Some(4)) {
                return None;
            }
            let mut r = p.r.clone();
            if f.proj {
                let q = r[have - 1];
                let m = have - 1;
                let used = need - 1;
                let d = self.op(Op::Div, used, &r[..used], &[q], &[]);
                r[..used].copy_from_slice(&d);
                r.truncate(m);
            }
            t.coord[..n].copy_from_slice(&r[..n]);
            if let Some(c) = cmp_at {
                t.cmp = r[c];
            }
            let float = |me: &mut Self, x: Option<&Val>, n: usize| -> Option<Val> {
                let x = x?;
                let x = if x.ty.b == B::Int && me.version >= 120 { me.cast(x, &B::Float) } else { x.clone() };
                (x.ty == Ty::vec(n as u8)).then_some(x)
            };
            if f.lod {
                t.op = TexOp::Lod;
                t.lod = float(self, args.next(), 1)?.r[0];
            } else if f.grad {
                t.op = TexOp::Grad;
                let m = match s.dim {
                    Dim::A1 => 1,
                    Dim::A2 => 2,
                    _ => n,
                };
                let dx = float(self, args.next(), m)?;
                let dy = float(self, args.next(), m)?;
                t.dx[..m].copy_from_slice(&dx.r);
                t.dy[..m].copy_from_slice(&dy.r);
            }
        }
        if f.offset {
            let m = match s.dim {
                Dim::A1 => 1,
                Dim::A2 => 2,
                _ => n,
            };
            let o = int(args.next(), m)?;
            let Some(k) = self.konsts(&o) else {
                return Some(self.err(at, &format!("'{name}' : the offset must be constant")));
            };
            for (d, k) in t.off.iter_mut().zip(k) {
                if !(-8..=7).contains(&(k as i32)) {
                    return Some(self.err(at, &format!("'{name}' : the offset must be from -8 to 7")));
                }
                *d = k as i32 as i8;
            }
        }
        if t.op == TexOp::Auto && !f.fetch {
            if let Some(b) = args.next() {
                // A bias, in fragment shaders.
                if self.stage != Stage::Fragment || matches!(s.dim, Dim::Rect) || (s.shadow && s.dim == Dim::A2) {
                    return None;
                }
                let b = if b.ty == INT && self.version >= 120 { self.cast(b, &B::Float) } else { b.clone() };
                if b.ty != FLOAT {
                    return None;
                }
                t.lod = b.r[0];
                t.op = TexOp::Bias;
            }
        }
        if args.next().is_some() {
            return None;
        }
        // Outside fragment shaders there are no derivatives: level 0.
        if self.stage != Stage::Fragment && t.op == TexOp::Auto {
            t.op = TexOp::Lod;
        }
        let old_shadow = s.shadow && f.dim.is_some();
        let ty = if s.shadow && !old_shadow { FLOAT } else { Ty::new(kind, 4) };
        if s.shadow {
            let r = match self.tex(t, FLOAT) {
                Ok(r) => r,
                Err(()) => return Some(Err(())),
            };
            if !old_shadow {
                return Some(Ok(r));
            }
            let one = self.kf(1.0);
            return Some(Ok(Val { ty, r: vec![r.r[0], r.r[0], r.r[0], one], tmp: false }));
        }
        let _: Option<String> = None;
        Some(self.tex(t, ty))
    }

    fn tex(&mut self, mut t: TexIns, ty: Ty) -> R<Val> {
        let d = self.temp(4);
        t.d.copy_from_slice(&d);
        let mut i = Ins::new(Op::Tex);
        i.imm = self.code.tex.len() as u32;
        self.code.tex.push(t);
        self.push(i);
        let n = ty.r as usize;
        Ok(Val { ty, r: d[..n].to_vec(), tmp: false })
    }
}
