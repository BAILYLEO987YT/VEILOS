//! The compiled form of a shader (WIN32_DESIGN.md G6): instructions over a
//! file of registers, each one scalar for `W` invocations at once (floats,
//! integers and booleans all as 32-bit patterns; true is all ones). An
//! instruction works on up to four components, each operand's component its
//! own register, so swizzles, write masks and scalars spread over a vector
//! cost nothing. Expression results go to fresh registers for every lane;
//! only writes to variables under divergent control flow are masked (`MovM`,
//! `StI`).

use alloc::vec::Vec;

/// Invocations run at once: four 2x2 quads of fragments, or 16 vertices.
pub const W: usize = 16;

#[derive(Clone, Copy)]
#[repr(C, align(64))]
pub struct Lane(pub [u32; W]);

pub const ZERO: Lane = Lane([0; W]);

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[repr(u8)]
pub enum Op {
    Nop,
    // d = f(a), floats.
    Mov, Floor, Ceil, Trunc, Round, RoundEven, Fract, Abs, Neg, Sign, Sqrt, Rsq, Rcp,
    Sin, Cos, Tan, Asin, Acos, Atan, Exp, Log, Exp2, Log2, Sat,
    // d = f(a, b), floats.
    Add, Sub, Mul, Div, Mod, Min, Max, Atan2, Pow, Step,
    /// d[0] = a . b over n components.
    Dot,
    /// d = a * b + c, d = a + (b - a) * c, d = min(max(a, b), c).
    Mad, Mix, Clamp,
    // Comparisons: all ones or 0.
    FLt, FLe, FEq, FNe, ILt, ILe, IEq, INe, ULt, ULe,
    // Integers.
    IAdd, ISub, IMul, IDiv, UDiv, IRem, URem, Shl, Shr, UShr, And, Or, Xor, Not, INeg, IMin, IMax, UMin, UMax, IAbs, ISign,
    // Conversions.
    FtoI, FtoU, ItoF, UtoF,
    /// d = a ? b : c.
    Sel,
    /// d = a in the lanes that are running.
    MovM,
    /// Differences across the quad, in window x and y.
    DFdx, DFdy,
    /// d[k] = file[imm + a[0]] + k ...: a load of n consecutive registers at
    /// a per-lane offset, kept below b[0] (a register count, not a register).
    LdI,
    /// The masked store: file[imm + a[0] + k] = c[k].
    StI,
    /// d[k] = uniform block b[0], byte a[0] + imm + 4 k (b[1]: comes from a
    /// row-major matrix, b[2] bytes between components).
    LdU,
    /// Texture instruction number `imm`.
    Tex,
    // Control flow; `imm` is where to go.
    If, Else, EndIf, Loop, ContPt, LoopEnd, Break, Cont, FnBeg, Ret, FnEnd,
    /// Discard the running lanes; `n` 1: they stop running too (in a loop).
    Kill,
    // Geometry shaders.
    Emit, EndPrim,
}

#[derive(Clone, Copy, Debug)]
pub struct Ins {
    pub op: Op,
    pub n: u8,
    pub imm: u32,
    pub d: [u16; 4],
    pub a: [u16; 4],
    pub b: [u16; 4],
    pub c: [u16; 4],
}

impl Ins {
    pub const fn new(op: Op) -> Ins {
        Ins { op, n: 0, imm: 0, d: [0; 4], a: [0; 4], b: [0; 4], c: [0; 4] }
    }
}

/// How many register operands an instruction reads: a, b, c (a bit each).
pub fn reads(op: Op) -> u8 {
    use Op::*;
    match op {
        Nop | Tex | Else | EndIf | Loop | ContPt | LoopEnd | Cont | FnBeg | Ret | FnEnd | Kill | Emit | EndPrim => 0,
        Mov | Floor | Ceil | Trunc | Round | RoundEven | Fract | Abs | Neg | Sign | Sqrt | Rsq | Rcp | Sin | Cos | Tan | Asin | Acos | Atan | Exp | Log
        | Exp2 | Log2 | Sat | Not | INeg | IAbs | ISign | FtoI | FtoU | ItoF | UtoF | MovM | DFdx | DFdy | If | LdI | LdU | Break => 1,
        Mad | Mix | Clamp | Sel => 7,
        StI => 5,
        _ => 3,
    }
}

// -----| texture instructions |-----

/// What a sampler's coordinates address.
#[derive(Clone, Copy, PartialEq, Eq, Debug, PartialOrd, Ord)]
#[repr(u8)]
pub enum Dim {
    D1, D2, D3, Cube, Rect, A1, A2, Buf, Ms, MsA,
}
pub const DIMS: usize = 10;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum TexOp {
    /// The level from the coordinates' derivatives.
    Auto,
    /// The same with a bias (`lod`).
    Bias,
    Lod,
    Grad,
    /// texelFetch: integer coordinates; `lod` the level or sample.
    Fetch,
    /// textureSize: `lod` the level.
    Size,
}

#[derive(Clone, Debug)]
pub struct TexIns {
    /// The register holding the texture unit.
    pub samp: u16,
    pub dim: Dim,
    pub shadow: bool,
    pub op: TexOp,
    /// Coordinates (layer included), and the depth to compare with.
    pub coord: [u16; 4],
    pub cmp: u16,
    pub lod: u16,
    pub dx: [u16; 3],
    pub dy: [u16; 3],
    pub off: [i8; 3],
    pub d: [u16; 4],
}

/// What a register of the fixed part holds when a shader starts.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Fx {
    Const(u32),
    /// Component `.1` of the stage's uniform `.0`.
    Uniform(u32, u32),
    /// Block, byte offset, and whether it's a bool (normalised when read).
    Ubo(u32, u32, bool),
    /// A variable: starts as 0.
    Var,
}

#[derive(Clone, Default)]
pub struct Code {
    pub ins: Vec<Ins>,
    pub tex: Vec<TexIns>,
    pub nregs: usize,
}
