//! PDF functions: sampled (0), exponential (2), stitching (3) and
//! PostScript calculators (4). They make tints and gradients.

use alloc::boxed::Box;
use alloc::vec::Vec;

use super::document::Document;
use super::limits::{Error, Grow, Result};
use super::math;
use super::object::{Dict, Item, Obj, Parser};

/// Inputs and outputs a function may have.
pub const MAX_VALUES: usize = 32;
const MAX_DEPTH: u32 = 6;
const MAX_OPS: usize = 20_000;

pub enum Function {
    Sampled { domain: Vec<[f64; 2]>, range: Vec<[f64; 2]>, encode: Vec<[f64; 2]>, size: Vec<usize>, samples: Vec<f32> },
    Power { domain: Vec<[f64; 2]>, range: Vec<[f64; 2]>, c0: Vec<f64>, c1: Vec<f64>, n: f64 },
    Stitch { domain: Vec<[f64; 2]>, range: Vec<[f64; 2]>, parts: Vec<Function>, bounds: Vec<f64>, encode: Vec<[f64; 2]> },
    Calc { domain: Vec<[f64; 2]>, range: Vec<[f64; 2]>, code: Vec<Op> },
    /// One function for each output.
    Each(Vec<Function>),
}

/// Function values: a small fixed array, so evaluating allocates nothing.
#[derive(Clone, Copy)]
pub struct Values {
    pub v: [f64; MAX_VALUES],
    pub n: usize,
}

impl Values {
    pub fn new(from: &[f64]) -> Values {
        let mut o = Values { v: [0.0; MAX_VALUES], n: from.len().min(MAX_VALUES) };
        o.v[..o.n].copy_from_slice(&from[..o.n]);
        o
    }

    pub fn as_slice(&self) -> &[f64] {
        &self.v[..self.n]
    }

    fn push(&mut self, x: f64) {
        if self.n < MAX_VALUES {
            self.v[self.n] = x;
            self.n += 1;
        }
    }
}

fn pairs(v: Option<Vec<f64>>) -> Vec<[f64; 2]> {
    v.unwrap_or_default().chunks_exact(2).take(MAX_VALUES).map(|c| [c[0], c[1]]).collect()
}

/// `v` within `r` (whichever way round it is; NaN goes to its start).
fn within(v: f64, r: [f64; 2]) -> f64 {
    let (lo, hi) = (r[0].min(r[1]), r[0].max(r[1]));
    if v > hi { hi } else if v >= lo { v } else { lo }
}

fn between(v: f64, from: [f64; 2], to: [f64; 2]) -> f64 {
    let d = from[1] - from[0];
    if d == 0.0 { to[0] } else { to[0] + (v - from[0]) * (to[1] - to[0]) / d }
}

impl Function {
    pub fn load(doc: &Document, o: &Obj) -> Result<Function> {
        Self::load_at(doc, o, 0)
    }

    fn load_at(doc: &Document, o: &Obj, depth: u32) -> Result<Function> {
        if depth > MAX_DEPTH {
            return Err(Error::Damaged);
        }
        // Dear, and asked for: functions made of the same function many times
        // over, a few levels deep, would otherwise fill the memory.
        doc.fuel.burn(10_000)?;
        if !super::limits::may_take(64 * 1024) {
            return Err(Error::Memory);
        }
        let o = doc.resolve(o)?;
        if let Some(a) = o.array() {
            let mut v = Vec::new();
            for f in a.iter().take(MAX_VALUES) {
                v.add(Self::load_at(doc, f, depth + 1)?)?;
            }
            return Ok(Function::Each(v));
        }
        let d = o.dict().ok_or(Error::Damaged)?.clone();
        let get = |k: &[u8]| -> Result<Option<Vec<f64>>> { doc.numbers(d.get(k)) };
        let domain = pairs(get(b"Domain")?);
        let range = pairs(get(b"Range")?);
        if domain.is_empty() {
            return Err(Error::Damaged);
        }
        match doc.get(&d, b"FunctionType")?.int() {
            Some(0) => Self::sampled(doc, &o, &d, domain, range),
            Some(2) => {
                let c0: Vec<f64> = get(b"C0")?.unwrap_or(alloc::vec![0.0]);
                let c1: Vec<f64> = get(b"C1")?.unwrap_or(alloc::vec![1.0]);
                let n = doc.get(&d, b"N")?.num().unwrap_or(1.0);
                Ok(Function::Power { domain, range, c0, c1, n })
            }
            Some(3) => {
                let list = doc.get(&d, b"Functions")?;
                let mut parts = Vec::new();
                for f in list.array().unwrap_or(&[]).iter().take(1000) {
                    parts.add(Self::load_at(doc, f, depth + 1)?)?;
                }
                let bounds = get(b"Bounds")?.unwrap_or_default();
                let mut encode: Vec<[f64; 2]> = get(b"Encode")?.unwrap_or_default().chunks_exact(2).map(|c| [c[0], c[1]]).collect();
                encode.resize(parts.len(), [0.0, 1.0]);
                if parts.is_empty() || bounds.len() + 1 < parts.len() {
                    return Err(Error::Damaged);
                }
                Ok(Function::Stitch { domain, range, parts, bounds, encode })
            }
            Some(4) => {
                let Obj::Stream(s) = &o else { return Err(Error::Damaged) };
                let data = doc.decode(s)?;
                let mut p = Parser::content(&data, &doc.fuel);
                if !matches!(p.item()?, Item::Word(b"{")) {
                    return Err(Error::Damaged);
                }
                let mut count = 0;
                let code = block(&mut p, 0, &mut count)?;
                Ok(Function::Calc { domain, range, code })
            }
            _ => Err(Error::Damaged),
        }
    }

    fn sampled(doc: &Document, o: &Obj, d: &Dict, domain: Vec<[f64; 2]>, range: Vec<[f64; 2]>) -> Result<Function> {
        let Obj::Stream(s) = o else { return Err(Error::Damaged) };
        let m = domain.len();
        let n = range.len();
        let size: Vec<usize> = doc.numbers(d.get(b"Size"))?.unwrap_or_default().iter().map(|&v| (v.max(1.0) as usize).min(1 << 20)).collect();
        // Every corner of the cell around the input is looked at: 2^m.
        if size.len() < m || n == 0 || m > 6 {
            return Err(Error::Damaged);
        }
        let bits = doc.get(d, b"BitsPerSample")?.int().unwrap_or(8);
        if !matches!(bits, 1 | 2 | 4 | 8 | 12 | 16 | 24 | 32) {
            return Err(Error::Damaged);
        }
        let mut encode = pairs(doc.numbers(d.get(b"Encode"))?);
        for i in encode.len()..m {
            encode.push([0.0, size[i] as f64 - 1.0]);
        }
        let mut decode = pairs(doc.numbers(d.get(b"Decode"))?);
        for r in range.iter().skip(decode.len()) {
            decode.push(*r);
        }
        let total = size[..m].iter().try_fold(n, |t, &s| t.checked_mul(s)).filter(|&t| t <= 4 << 20).ok_or(Error::Memory)?;
        let data = doc.decode(s)?;
        doc.fuel.burn(total)?;
        let max = ((1u64 << bits) - 1) as f64;
        let mut samples = super::limits::room_for(total)?;
        for i in 0..total {
            let at = i * bits as usize;
            let mut v = 0u64;
            // Whole bytes that cover it, then the bits wanted.
            let (first, last) = (at / 8, (at + bits as usize - 1) / 8);
            for b in first..=last {
                v = v << 8 | data.get(b).copied().unwrap_or(0) as u64;
            }
            let v = v >> ((last + 1) * 8 - at - bits as usize) & ((1u64 << bits) - 1);
            samples.push(between(v as f64, [0.0, max], decode[i % n]) as f32);
        }
        Ok(Function::Sampled { domain, range, encode, size, samples })
    }

    pub fn eval(&self, input: &[f64]) -> Values {
        let mut out = Values::new(&[]);
        match self {
            Function::Each(fs) => {
                for f in fs {
                    out.push(f.eval(input).v[0]);
                }
            }
            Function::Power { domain, range, c0, c1, n } => {
                let x = within(input.first().copied().unwrap_or(0.0), domain[0]);
                let p = math::pow(x, *n);
                for (a, b) in c0.iter().zip(c1) {
                    out.push(a + p * (b - a));
                }
                clamp(&mut out, range);
            }
            Function::Stitch { domain, range, parts, bounds, encode } => {
                let x = within(input.first().copied().unwrap_or(0.0), domain[0]);
                let last = parts.len() - 1;
                let k = bounds[..last].iter().position(|&b| x < b).unwrap_or(last);
                let lo = if k == 0 { domain[0][0] } else { bounds[k - 1] };
                let hi = if k == last { domain[0][1] } else { bounds[k] };
                out = parts[k].eval(&[between(x, [lo, hi], encode[k])]);
                clamp(&mut out, range);
            }
            Function::Sampled { domain, range, encode, size, samples } => {
                let (m, n) = (domain.len(), range.len());
                let mut base = [0usize; 8];
                let mut frac = [0.0f64; 8];
                for i in 0..m {
                    let x = within(input.get(i).copied().unwrap_or(0.0), domain[i]);
                    let e = within(between(x, domain[i], encode[i]), [0.0, size[i] as f64 - 1.0]);
                    base[i] = (e as usize).min(size[i].saturating_sub(2));
                    frac[i] = e - base[i] as f64;
                }
                for j in 0..n {
                    let mut sum = 0.0;
                    for corner in 0..1usize << m {
                        let (mut at, mut stride, mut weight) = (0, 1, 1.0);
                        for i in 0..m {
                            let up = corner >> i & 1;
                            weight *= if up == 1 { frac[i] } else { 1.0 - frac[i] };
                            at += (base[i] + up).min(size[i] - 1) * stride;
                            stride *= size[i];
                        }
                        if weight != 0.0 {
                            sum += weight * samples.get(at * n + j).copied().unwrap_or(0.0) as f64;
                        }
                    }
                    out.push(sum);
                }
                clamp(&mut out, range);
            }
            Function::Calc { domain, range, code } => {
                let mut s = Stack { v: [0.0; 100], n: 0 };
                for (x, d) in input.iter().zip(domain) {
                    s.push(within(*x, *d));
                }
                // A program that breaks the rules gives what it has.
                let _ = s.run(code);
                let n = range.len();
                for i in 0..n {
                    // The outputs are the top `n`.
                    out.push(if i + s.n >= n { s.v[i + s.n - n] } else { 0.0 });
                }
                clamp(&mut out, range);
            }
        }
        for v in &mut out.v[..out.n] {
            if !v.is_finite() {
                *v = 0.0;
            }
        }
        out
    }

    /// What one evaluation costs, in units of work.
    pub fn cost(&self) -> usize {
        match self {
            Function::Each(f) => f.iter().map(|f| f.cost()).sum(),
            Function::Power { .. } => 20,
            Function::Stitch { parts, .. } => 5 + parts.iter().map(|f| f.cost()).max().unwrap_or(0),
            Function::Sampled { size, range, .. } => range.len() * (1 << size.len().min(6)),
            Function::Calc { code, .. } => 5 + count(code),
        }
    }
}

fn count(code: &[Op]) -> usize {
    code.iter().map(|o| if let Op::If(a, b) = o { 1 + count(a) + count(b) } else { 1 }).sum()
}

fn clamp(out: &mut Values, range: &[[f64; 2]]) {
    for (v, r) in out.v.iter_mut().zip(range).take(out.n) {
        *v = within(*v, *r);
    }
}

// -----| PostScript calculators |-----

pub enum Op {
    Push(f64),
    Do(Word),
    /// if (an empty second part) and ifelse.
    If(Box<[Op]>, Box<[Op]>),
}

#[derive(Clone, Copy, PartialEq)]
pub enum Word {
    Abs, Add, And, Atan, Bitshift, Ceiling, Copy, Cos, Cvi, Cvr, Div, Dup, Eq, Exch, Exp, False, Floor, Ge, Gt, Idiv, Index, Le, Ln, Log,
    Lt, Mod, Mul, Ne, Neg, Not, Or, Pop, Roll, Round, Sin, Sqrt, Sub, True, Truncate, Xor,
}

const WORDS: [(&[u8], Word); 40] = [
    (b"abs", Word::Abs), (b"add", Word::Add), (b"and", Word::And), (b"atan", Word::Atan), (b"bitshift", Word::Bitshift),
    (b"ceiling", Word::Ceiling), (b"copy", Word::Copy), (b"cos", Word::Cos), (b"cvi", Word::Cvi), (b"cvr", Word::Cvr), (b"div", Word::Div),
    (b"dup", Word::Dup), (b"eq", Word::Eq), (b"exch", Word::Exch), (b"exp", Word::Exp), (b"false", Word::False), (b"floor", Word::Floor),
    (b"ge", Word::Ge), (b"gt", Word::Gt), (b"idiv", Word::Idiv), (b"index", Word::Index), (b"le", Word::Le), (b"ln", Word::Ln),
    (b"log", Word::Log), (b"lt", Word::Lt), (b"mod", Word::Mod), (b"mul", Word::Mul), (b"ne", Word::Ne), (b"neg", Word::Neg),
    (b"not", Word::Not), (b"or", Word::Or), (b"pop", Word::Pop), (b"roll", Word::Roll), (b"round", Word::Round), (b"sin", Word::Sin),
    (b"sqrt", Word::Sqrt), (b"sub", Word::Sub), (b"true", Word::True), (b"truncate", Word::Truncate), (b"xor", Word::Xor),
];

/// The operators up to the "}".
fn block(p: &mut Parser, depth: u32, total: &mut usize) -> Result<Vec<Op>> {
    if depth > 16 {
        return Err(Error::Damaged);
    }
    let mut out: Vec<Op> = Vec::new();
    let mut parts: Vec<Vec<Op>> = Vec::new();
    loop {
        *total += 1;
        if *total > MAX_OPS {
            return Err(Error::Damaged);
        }
        match p.item()? {
            Item::Obj(Obj::Bool(b)) => out.add(Op::Push(b as u8 as f64))?,
            Item::Obj(o) => out.add(Op::Push(o.num().ok_or(Error::Damaged)?))?,
            Item::Word(b"{") => parts.push(block(p, depth + 1, total)?),
            Item::Word(b"}") => return Ok(out),
            Item::Word(b"if") => {
                let a = parts.pop().ok_or(Error::Damaged)?;
                out.add(Op::If(a.into(), Box::new([])))?;
            }
            Item::Word(b"ifelse") => {
                let b = parts.pop().ok_or(Error::Damaged)?;
                let a = parts.pop().ok_or(Error::Damaged)?;
                out.add(Op::If(a.into(), b.into()))?;
            }
            Item::Word(w) => {
                let i = WORDS.binary_search_by(|e| e.0.cmp(w)).map_err(|_| Error::Damaged)?;
                out.add(Op::Do(WORDS[i].1))?;
            }
            Item::End => return Err(Error::Damaged),
        }
    }
}

struct Stack {
    v: [f64; 100],
    n: usize,
}

impl Stack {
    fn push(&mut self, x: f64) {
        if self.n < self.v.len() {
            self.v[self.n] = x;
            self.n += 1;
        }
    }

    fn pop(&mut self) -> Option<f64> {
        self.n = self.n.checked_sub(1)?;
        Some(self.v[self.n])
    }

    fn run(&mut self, code: &[Op]) -> Option<()> {
        for op in code {
            match op {
                Op::Push(v) => self.push(*v),
                Op::If(a, b) => {
                    if self.pop()? != 0.0 { self.run(a)? } else { self.run(b)? }
                }
                Op::Do(w) => self.apply(*w)?,
            }
        }
        Some(())
    }

    fn apply(&mut self, w: Word) -> Option<()> {
        let int = |v: f64| v as i64;
        let truth = |b: bool| b as u8 as f64;
        let deg = math::PI / 180.0;
        let r = match w {
            Word::True => 1.0,
            Word::False => 0.0,
            Word::Pop => return self.pop().map(|_| ()),
            Word::Dup => {
                let a = self.pop()?;
                self.push(a);
                a
            }
            Word::Exch => {
                let (b, a) = (self.pop()?, self.pop()?);
                self.push(b);
                a
            }
            Word::Copy => {
                let n = self.pop()? as usize;
                if n > self.n {
                    return None;
                }
                for i in self.n - n..self.n {
                    self.push(self.v[i]);
                }
                return Some(());
            }
            Word::Index => {
                let n = self.pop()? as usize;
                self.v[self.n.checked_sub(n.checked_add(1)?)?]
            }
            Word::Roll => {
                let (j, n) = (int(self.pop()?), self.pop()? as usize);
                if n > self.n {
                    return None;
                }
                if n > 0 {
                    let from = self.n - n;
                    self.v[from..self.n].rotate_right(j.rem_euclid(n as i64) as usize);
                }
                return Some(());
            }
            Word::Abs | Word::Neg | Word::Ceiling | Word::Floor | Word::Round | Word::Truncate | Word::Cvi | Word::Cvr | Word::Sqrt | Word::Sin | Word::Cos | Word::Ln | Word::Log | Word::Not => {
                let a = self.pop()?;
                match w {
                    Word::Abs => a.abs(),
                    Word::Neg => -a,
                    Word::Ceiling => math::ceil(a),
                    Word::Floor => math::floor(a),
                    Word::Round => math::round(a),
                    Word::Truncate | Word::Cvi => a as i64 as f64,
                    Word::Sqrt => math::sqrt(a),
                    Word::Sin => math::sin_cos(a * deg).0,
                    Word::Cos => math::sin_cos(a * deg).1,
                    Word::Ln => math::ln(a),
                    Word::Log => math::ln(a) / core::f64::consts::LN_10,
                    // Of a truth value (they're 0 and 1 here).
                    Word::Not => {
                        if a == 0.0 || a == 1.0 { 1.0 - a } else { !int(a) as f64 }
                    }
                    _ => a,
                }
            }
            _ => {
                let (b, a) = (self.pop()?, self.pop()?);
                match w {
                    Word::Add => a + b,
                    Word::Sub => a - b,
                    Word::Mul => a * b,
                    Word::Div => if b == 0.0 { 0.0 } else { a / b },
                    Word::Idiv => int(a).checked_div(int(b)).unwrap_or(0) as f64,
                    Word::Mod => int(a).checked_rem(int(b)).unwrap_or(0) as f64,
                    Word::Exp => math::pow(a, b),
                    Word::Atan => {
                        let v = math::atan2(a, b) / deg;
                        if v < 0.0 { v + 360.0 } else { v }
                    }
                    Word::Eq => truth(a == b),
                    Word::Ne => truth(a != b),
                    Word::Lt => truth(a < b),
                    Word::Le => truth(a <= b),
                    Word::Gt => truth(a > b),
                    Word::Ge => truth(a >= b),
                    Word::And => (int(a) & int(b)) as f64,
                    Word::Or => (int(a) | int(b)) as f64,
                    Word::Xor => (int(a) ^ int(b)) as f64,
                    Word::Bitshift => {
                        let n = int(b).clamp(-63, 63);
                        (if n >= 0 { int(a) << n } else { int(a) >> -n }) as f64
                    }
                    _ => return None,
                }
            }
        };
        self.push(r);
        Some(())
    }
}
