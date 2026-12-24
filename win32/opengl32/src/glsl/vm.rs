//! Runs compiled shaders (ir.rs), `W` invocations at a time.

use alloc::vec::Vec;
use core::arch::x86_64::*;

use super::ir::*;
use super::simd::{self, F};

/// Textures as an instruction reaches them.
pub trait Textures {
    /// Do `t` for the lanes of `mask` (and, for derivatives, their quads).
    fn sample(&self, t: &TexIns, r: &mut [Lane], mask: u32);
}

/// What a geometry shader's EmitVertex and EndPrimitive reach.
pub trait Emitter {
    fn emit(&mut self, r: &[Lane], mask: u32);
    fn end(&mut self, mask: u32);
}

pub struct Env<'a> {
    /// Each uniform block's bytes (address, length).
    pub ubo: &'a [(usize, usize)],
    pub tex: Option<&'a dyn Textures>,
    pub emit: Option<&'a mut dyn Emitter>,
}

const ALL: u32 = (1 << W) - 1;

/// Lanes whose register is not 0 as a boolean.
#[inline(always)]
pub fn bits(l: &Lane) -> u32 {
    let mut m = 0;
    for q in 0..W / 4 {
        m |= (unsafe { _mm_movemask_ps(_mm_load_ps(l.0.as_ptr().add(q * 4) as *const f32)) } as u32) << (q * 4);
    }
    m
}

/// A bit a lane as all ones or 0.
#[inline(always)]
pub fn spread(m: u32) -> Lane {
    let mut o = ZERO;
    unsafe {
        let b = _mm_set_epi32(8, 4, 2, 1);
        for q in 0..W / 4 {
            let v = _mm_and_si128(_mm_set1_epi32((m >> (q * 4)) as i32), b);
            _mm_store_si128(o.0.as_mut_ptr().add(q * 4) as *mut __m128i, _mm_cmpeq_epi32(v, b));
        }
    }
    o
}

type P = *mut Lane;

#[inline(always)]
unsafe fn f(r: P, i: u16, q: usize) -> F {
    unsafe { _mm_load_ps((r.add(i as usize) as *const f32).add(q * 4)) }
}
#[inline(always)]
unsafe fn put(r: P, i: u16, q: usize, v: F) {
    unsafe { _mm_store_ps((r.add(i as usize) as *mut f32).add(q * 4), v) }
}
#[inline(always)]
unsafe fn un(r: P, i: &Ins, g: impl Fn(F) -> F) {
    for k in 0..i.n as usize {
        for q in 0..W / 4 {
            unsafe { put(r, i.d[k], q, g(f(r, i.a[k], q))) }
        }
    }
}
#[inline(always)]
unsafe fn bin(r: P, i: &Ins, g: impl Fn(F, F) -> F) {
    for k in 0..i.n as usize {
        for q in 0..W / 4 {
            unsafe { put(r, i.d[k], q, g(f(r, i.a[k], q), f(r, i.b[k], q))) }
        }
    }
}
#[inline(always)]
unsafe fn tern(r: P, i: &Ins, g: impl Fn(F, F, F) -> F) {
    for k in 0..i.n as usize {
        for q in 0..W / 4 {
            unsafe { put(r, i.d[k], q, g(f(r, i.a[k], q), f(r, i.b[k], q), f(r, i.c[k], q))) }
        }
    }
}
/// Integers a lane at a time (the compiler makes vectors of most).
#[inline(always)]
unsafe fn ibin(r: P, i: &Ins, g: impl Fn(u32, u32) -> u32) {
    for k in 0..i.n as usize {
        unsafe {
            let (a, b) = (*r.add(i.a[k] as usize), *r.add(i.b[k] as usize));
            let d = &mut *r.add(i.d[k] as usize);
            for l in 0..W {
                d.0[l] = g(a.0[l], b.0[l]);
            }
        }
    }
}
#[inline(always)]
unsafe fn iun(r: P, i: &Ins, g: impl Fn(u32) -> u32) {
    for k in 0..i.n as usize {
        unsafe {
            let a = *r.add(i.a[k] as usize);
            let d = &mut *r.add(i.d[k] as usize);
            for l in 0..W {
                d.0[l] = g(a.0[l]);
            }
        }
    }
}
#[inline(always)]
fn b(x: bool) -> u32 {
    if x { !0 } else { 0 }
}

/// Whether `op` only computes d from its operands (so can be done once at
/// compile time when they're constants).
pub fn pure(op: Op) -> bool {
    use Op::*;
    !matches!(op, Nop | MovM | DFdx | DFdy | LdI | StI | LdU | Tex | If | Else | EndIf | Loop | ContPt | LoopEnd | Break | Cont | FnBeg | Ret | FnEnd | Kill | Emit | EndPrim)
}

/// The computing instructions; false if `i` isn't one.
#[inline(always)]
unsafe fn compute(r: P, i: &Ins) -> bool {
    use Op::*;
    use simd::sp;
    unsafe {
        match i.op {
            Mov => un(r, i, |a| a),
            Add => bin(r, i, |a, b| _mm_add_ps(a, b)),
            Sub => bin(r, i, |a, b| _mm_sub_ps(a, b)),
            Mul => bin(r, i, |a, b| _mm_mul_ps(a, b)),
            Mad => tern(r, i, |a, b, c| _mm_add_ps(_mm_mul_ps(a, b), c)),
            Div => bin(r, i, |a, b| _mm_div_ps(a, b)),
            Dot => {
                for q in 0..W / 4 {
                    let mut s = _mm_mul_ps(f(r, i.a[0], q), f(r, i.b[0], q));
                    for k in 1..i.n as usize {
                        s = _mm_add_ps(s, _mm_mul_ps(f(r, i.a[k], q), f(r, i.b[k], q)));
                    }
                    put(r, i.d[0], q, s);
                }
            }
            Mix => tern(r, i, |a, b, c| _mm_add_ps(_mm_mul_ps(a, _mm_sub_ps(sp(1.0), c)), _mm_mul_ps(b, c))),
            Clamp => tern(r, i, |a, b, c| _mm_min_ps(_mm_max_ps(a, b), c)),
            Min => bin(r, i, |a, b| _mm_min_ps(a, b)),
            Max => bin(r, i, |a, b| _mm_max_ps(a, b)),
            Mod => bin(r, i, |a, b| _mm_sub_ps(a, _mm_mul_ps(b, simd::floor(_mm_div_ps(a, b))))),
            Step => bin(r, i, |a, b| _mm_and_ps(_mm_cmpge_ps(b, a), sp(1.0))),
            Atan2 => bin(r, i, |a, b| simd::atan2(a, b)),
            Pow => bin(r, i, |a, b| simd::pow(a, b)),
            Sat => un(r, i, |a| _mm_min_ps(_mm_max_ps(a, sp(0.0)), sp(1.0))),
            Neg => un(r, i, |a| _mm_xor_ps(a, sp(-0.0))),
            Abs => un(r, i, |a| simd::abs(a)),
            Sign => un(r, i, |a| _mm_sub_ps(_mm_and_ps(_mm_cmpgt_ps(a, sp(0.0)), sp(1.0)), _mm_and_ps(_mm_cmplt_ps(a, sp(0.0)), sp(1.0)))),
            Floor => un(r, i, |a| simd::floor(a)),
            Ceil => un(r, i, |a| simd::ceil(a)),
            Trunc => un(r, i, |a| simd::trunc(a)),
            Round | RoundEven => un(r, i, |a| simd::round_even(a)),
            Fract => un(r, i, |a| _mm_sub_ps(a, simd::floor(a))),
            Sqrt => un(r, i, |a| _mm_sqrt_ps(a)),
            Rsq => un(r, i, |a| _mm_div_ps(sp(1.0), _mm_sqrt_ps(a))),
            Rcp => un(r, i, |a| _mm_div_ps(sp(1.0), a)),
            Sin => un(r, i, |a| simd::sin_cos(a, false)),
            Cos => un(r, i, |a| simd::sin_cos(a, true)),
            Tan => un(r, i, |a| _mm_div_ps(simd::sin_cos(a, false), simd::sin_cos(a, true))),
            Asin => un(r, i, |a| simd::asin(a)),
            Acos => un(r, i, |a| simd::acos(a)),
            Atan => un(r, i, |a| simd::atan2(a, sp(1.0))),
            Exp2 => un(r, i, |a| simd::exp2(a)),
            Exp => un(r, i, |a| simd::exp2(_mm_mul_ps(a, sp(core::f32::consts::LOG2_E)))),
            Log2 => un(r, i, |a| simd::log2(a)),
            Log => un(r, i, |a| _mm_mul_ps(simd::log2(a), sp(core::f32::consts::LN_2))),
            FLt => bin(r, i, |a, b| _mm_cmplt_ps(a, b)),
            FLe => bin(r, i, |a, b| _mm_cmple_ps(a, b)),
            FEq => bin(r, i, |a, b| _mm_cmpeq_ps(a, b)),
            FNe => bin(r, i, |a, b| _mm_cmpneq_ps(a, b)),
            And => bin(r, i, |a, b| _mm_and_ps(a, b)),
            Or => bin(r, i, |a, b| _mm_or_ps(a, b)),
            Xor => bin(r, i, |a, b| _mm_xor_ps(a, b)),
            Sel => tern(r, i, |a, b, c| simd::sel(a, b, c)),
            Not => iun(r, i, |a| !a),
            ILt => ibin(r, i, |x, y| b((x as i32) < y as i32)),
            ILe => ibin(r, i, |x, y| b(x as i32 <= y as i32)),
            IEq => ibin(r, i, |x, y| b(x == y)),
            INe => ibin(r, i, |x, y| b(x != y)),
            ULt => ibin(r, i, |x, y| b(x < y)),
            ULe => ibin(r, i, |x, y| b(x <= y)),
            IAdd => ibin(r, i, |x, y| x.wrapping_add(y)),
            ISub => ibin(r, i, |x, y| x.wrapping_sub(y)),
            IMul => ibin(r, i, |x, y| x.wrapping_mul(y)),
            // By zero: undefined in GLSL; 0 here.
            IDiv => ibin(r, i, |x, y| if y == 0 { 0 } else { (x as i32).wrapping_div(y as i32) as u32 }),
            IRem => ibin(r, i, |x, y| if y == 0 { 0 } else { (x as i32).wrapping_rem(y as i32) as u32 }),
            UDiv => ibin(r, i, |x, y| if y == 0 { 0 } else { x / y }),
            URem => ibin(r, i, |x, y| if y == 0 { 0 } else { x % y }),
            Shl => ibin(r, i, |x, y| x.wrapping_shl(y)),
            Shr => ibin(r, i, |x, y| (x as i32).wrapping_shr(y) as u32),
            UShr => ibin(r, i, |x, y| x.wrapping_shr(y)),
            IMin => ibin(r, i, |x, y| (x as i32).min(y as i32) as u32),
            IMax => ibin(r, i, |x, y| (x as i32).max(y as i32) as u32),
            UMin => ibin(r, i, |x, y| x.min(y)),
            UMax => ibin(r, i, |x, y| x.max(y)),
            INeg => iun(r, i, |x| x.wrapping_neg()),
            IAbs => iun(r, i, |x| (x as i32).wrapping_abs() as u32),
            ISign => iun(r, i, |x| (x as i32).signum() as u32),
            FtoI => un(r, i, |a| {
                // Out of range: undefined in GLSL; the nearest integer here.
                let v = _mm_castsi128_ps(_mm_cvttps_epi32(a));
                simd::sel(_mm_cmpge_ps(a, sp(2147483648.0)), _mm_castsi128_ps(_mm_set1_epi32(i32::MAX)), v)
            }),
            FtoU => un(r, i, |a| {
                // A negative float: as its integer's bits, as GPUs do.
                let neg = _mm_castsi128_ps(_mm_cvttps_epi32(a));
                simd::sel(_mm_cmplt_ps(a, sp(0.0)), neg, _mm_castsi128_ps(simd::to_u32(a)))
            }),
            ItoF => un(r, i, |a| _mm_cvtepi32_ps(_mm_castps_si128(a))),
            UtoF => un(r, i, |a| simd::from_u32(_mm_castps_si128(a))),
            _ => return false,
        }
    }
    true
}

/// `i` on constants: each operand component's value, the results.
pub fn fold(i: &Ins, a: [u32; 4], bv: [u32; 4], c: [u32; 4]) -> [u32; 4] {
    let mut r = [ZERO; 16];
    for k in 0..4 {
        r[4 + k] = Lane([a[k]; W]);
        r[8 + k] = Lane([bv[k]; W]);
        r[12 + k] = Lane([c[k]; W]);
    }
    let mut j = *i;
    j.d = [0, 1, 2, 3];
    j.a = [4, 5, 6, 7];
    j.b = [8, 9, 10, 11];
    j.c = [12, 13, 14, 15];
    unsafe { compute(r.as_mut_ptr(), &j) };
    core::array::from_fn(|k| r[k].0[0])
}

/// Every register and jump inside bounds, so `run` needn't check them.
pub fn verify(code: &Code) -> bool {
    let n = code.nregs;
    let ok = |r: &[u16], k: usize| r[..k].iter().all(|&x| (x as usize) < n);
    code.ins.iter().all(|i| {
        let k = i.n as usize;
        if k > 4 {
            return false;
        }
        let rd = reads(i.op);
        match i.op {
            Op::If => ok(&i.a, 1) && (i.imm as usize) < code.ins.len(),
            Op::Else | Op::LoopEnd => (i.imm as usize) < code.ins.len(),
            Op::Kill => true,
            Op::Break => k == 0 || ok(&i.a, 1),
            Op::Tex => code.tex.get(i.imm as usize).is_some_and(|t| {
                ok(&[t.samp, t.cmp, t.lod], 3) && ok(&t.coord, 4) && ok(&t.dx, 3) && ok(&t.dy, 3) && ok(&t.d, 4)
            }),
            Op::LdI => ok(&i.a, 1) && ok(&i.d, k),
            Op::LdU => ok(&i.a, 1) && ok(&i.d, k),
            Op::StI => ok(&i.a, 1) && ok(&i.c, k),
            _ => ok(&i.d, if i.op == Op::Dot { 1 } else { k }) && (rd & 1 == 0 || ok(&i.a, k)) && (rd & 2 == 0 || ok(&i.b, k)) && (rd & 4 == 0 || ok(&i.c, k)),
        }
    })
}

/// Run `code` (checked by `verify`) on `regs` for the lanes of `active`;
/// returns the lanes that discarded.
pub fn run(code: &Code, regs: &mut [Lane], active: u32, env: &mut Env) -> u32 {
    assert!(regs.len() >= code.nregs);
    let r = regs.as_mut_ptr();
    let nregs = code.nregs as u32;
    let mut cur = active;
    let mut mask = spread(cur);
    // Lanes parked by a break, continue or return until it takes effect.
    let mut dead = 0u32;
    let mut killed = 0u32;
    let mut ifs: Vec<(u32, u32)> = Vec::new();
    // (lanes at entry, broken, continuing), (lanes at entry, returned).
    let mut loops: Vec<(u32, u32, u32)> = Vec::new();
    let mut fns: Vec<(u32, u32)> = Vec::new();
    let mut pc = 0;
    macro_rules! set {
        ($m:expr) => {{
            cur = $m;
            mask = spread(cur);
        }};
    }
    while let Some(i) = code.ins.get(pc) {
        pc += 1;
        unsafe {
            if compute(r, i) {
                continue;
            }
            match i.op {
                Op::MovM => {
                    for k in 0..i.n as usize {
                        for q in 0..W / 4 {
                            let m = _mm_load_ps((mask.0.as_ptr() as *const f32).add(q * 4));
                            put(r, i.d[k], q, simd::sel(m, f(r, i.a[k], q), f(r, i.d[k], q)));
                        }
                    }
                }
                Op::DFdx => un(r, i, |a| _mm_sub_ps(_mm_shuffle_ps::<0b11_11_01_01>(a, a), _mm_shuffle_ps::<0b10_10_00_00>(a, a))),
                Op::DFdy => un(r, i, |a| _mm_sub_ps(_mm_shuffle_ps::<0b11_10_11_10>(a, a), _mm_shuffle_ps::<0b01_00_01_00>(a, a))),
                Op::LdI => {
                    let off = *r.add(i.a[0] as usize);
                    let mut o = [ZERO; 4];
                    let (lo, hi) = (i.imm, i.imm + i.b[0] as u32);
                    for (k, o) in o.iter_mut().enumerate().take(i.n as usize) {
                        for l in 0..W {
                            // Past the array: undefined in GLSL; 0 here.
                            let at = lo.wrapping_add(off.0[l]).wrapping_add(k as u32);
                            if at >= lo && at < hi.min(nregs) {
                                o.0[l] = (*r.add(at as usize)).0[l];
                            }
                        }
                    }
                    for k in 0..i.n as usize {
                        *r.add(i.d[k] as usize) = o[k];
                    }
                }
                Op::StI => {
                    let off = *r.add(i.a[0] as usize);
                    let (lo, hi) = (i.imm, i.imm + i.b[0] as u32);
                    let mut v = [ZERO; 4];
                    for k in 0..i.n as usize {
                        v[k] = *r.add(i.c[k] as usize);
                    }
                    for (k, v) in v.iter().enumerate().take(i.n as usize) {
                        for l in 0..W {
                            let at = lo.wrapping_add(off.0[l]).wrapping_add(k as u32);
                            if cur >> l & 1 != 0 && at >= lo && at < hi.min(nregs) {
                                (*r.add(at as usize)).0[l] = v.0[l];
                            }
                        }
                    }
                }
                Op::LdU => {
                    let off = *r.add(i.a[0] as usize);
                    let (p, len) = env.ubo.get(i.b[0] as usize).copied().unwrap_or((0, 0));
                    for k in 0..i.n as usize {
                        let d = &mut (*r.add(i.d[k] as usize)).0;
                        for l in 0..W {
                            let at = off.0[l].wrapping_add(i.imm).wrapping_add(k as u32 * i.b[2] as u32) as usize;
                            d[l] = if at < len && at + 4 <= len { core::ptr::read_unaligned((p + at) as *const u32) } else { 0 };
                        }
                    }
                }
                Op::Tex => {
                    let t = &code.tex[i.imm as usize];
                    if let Some(x) = env.tex {
                        x.sample(t, core::slice::from_raw_parts_mut(r, code.nregs), cur);
                    }
                }
                Op::If => {
                    let c = bits(&*r.add(i.a[0] as usize)) & cur;
                    ifs.push((cur, c));
                    set!(c);
                    if c == 0 {
                        pc = i.imm as usize;
                    }
                }
                Op::Else => {
                    let (at, c) = *ifs.last().unwrap_or(&(0, 0));
                    set!(at & !c & !dead);
                    if cur == 0 {
                        pc = i.imm as usize;
                    }
                }
                Op::EndIf => {
                    let (at, _) = ifs.pop().unwrap_or((0, 0));
                    set!(at & !dead);
                }
                Op::Loop => loops.push((cur, 0, 0)),
                // (With an operand: the lanes where it's false.)
                Op::Break => {
                    let m = if i.n == 1 { cur & !bits(&*r.add(i.a[0] as usize)) } else { cur };
                    if let Some(l) = loops.last_mut() {
                        l.1 |= m;
                        dead |= m;
                        set!(cur & !m);
                    }
                }
                // (`imm` loops further out: from inside a switch.)
                Op::Cont => {
                    let at = loops.len().wrapping_sub(1 + i.imm as usize);
                    if let Some(l) = loops.get_mut(at) {
                        l.2 |= cur;
                        dead |= cur;
                        set!(0);
                    }
                }
                Op::ContPt => {
                    if let Some(l) = loops.last_mut() {
                        dead &= !l.2;
                        l.2 = 0;
                        let at = l.0;
                        set!(at & !dead);
                    }
                }
                Op::LoopEnd => {
                    if cur != 0 {
                        pc = i.imm as usize;
                    } else if let Some((at, brk, cont)) = loops.pop() {
                        dead &= !(brk | cont);
                        set!(at & !dead);
                    }
                }
                Op::FnBeg => fns.push((cur, 0)),
                Op::Ret => {
                    if let Some(l) = fns.last_mut() {
                        l.1 |= cur;
                        dead |= cur;
                        set!(0);
                    }
                }
                Op::FnEnd => {
                    if let Some((at, ret)) = fns.pop() {
                        dead &= !ret;
                        set!(at & !dead);
                    }
                }
                Op::Kill => {
                    killed |= cur;
                    if killed & active == active {
                        return killed;
                    }
                    if i.n == 1 {
                        dead |= cur;
                        set!(0);
                    }
                }
                Op::Emit => {
                    if let Some(e) = env.emit.as_deref_mut() {
                        if cur != 0 {
                            e.emit(core::slice::from_raw_parts(r, code.nregs), cur);
                        }
                    }
                }
                Op::EndPrim => {
                    if let Some(e) = env.emit.as_deref_mut() {
                        e.end(cur);
                    }
                }
                _ => {}
            }
        }
    }
    let _ = ALL;
    killed
}
