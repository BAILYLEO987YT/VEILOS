//! GLSL's types.

use alloc::format;
use alloc::string::{String, ToString};
use alloc::sync::Arc;
use alloc::vec::Vec;

use super::ir::Dim;
use super::lex::Sym;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Samp {
    pub dim: Dim,
    pub shadow: bool,
    /// What it returns: 'f', 'i' or 'u'.
    pub kind: u8,
}

#[derive(Clone, PartialEq, Debug)]
pub enum B {
    Void,
    Float,
    Int,
    Uint,
    Bool,
    Samp(Samp),
    Struct(Arc<Struct>),
}

#[derive(PartialEq, Debug)]
pub struct Struct {
    pub name: Sym,
    pub fields: Vec<Field>,
}

#[derive(Clone, PartialEq, Debug)]
pub struct Field {
    pub name: Sym,
    pub ty: Ty,
    /// In a uniform block: a row-major matrix.
    pub row_major: bool,
}

/// `r` components, `c` columns (1: not a matrix), perhaps an array (of 0:
/// not sized yet).
#[derive(Clone, PartialEq, Debug)]
pub struct Ty {
    pub b: B,
    pub r: u8,
    pub c: u8,
    pub arr: Option<u32>,
}

pub const VOID: Ty = Ty::new(B::Void, 1);
pub const FLOAT: Ty = Ty::new(B::Float, 1);
pub const INT: Ty = Ty::new(B::Int, 1);
pub const UINT: Ty = Ty::new(B::Uint, 1);
pub const BOOL: Ty = Ty::new(B::Bool, 1);

impl Ty {
    pub const fn new(b: B, r: u8) -> Ty {
        Ty { b, r, c: 1, arr: None }
    }
    pub const fn vec(n: u8) -> Ty {
        Ty::new(B::Float, n)
    }
    pub fn with(&self, r: u8) -> Ty {
        Ty { b: self.b.clone(), r, c: 1, arr: None }
    }
    pub fn array(&self, n: u32) -> Ty {
        Ty { arr: Some(n), ..self.clone() }
    }
    pub fn elem(&self) -> Ty {
        Ty { arr: None, ..self.clone() }
    }
    pub fn numeric(&self) -> bool {
        self.arr.is_none() && matches!(self.b, B::Float | B::Int | B::Uint)
    }
    /// Scalar, vector or matrix of a basic type.
    pub fn plain(&self) -> bool {
        self.arr.is_none() && matches!(self.b, B::Float | B::Int | B::Uint | B::Bool)
    }
    pub fn scalar(&self) -> bool {
        self.plain() && self.r == 1 && self.c == 1
    }
    pub fn matrix(&self) -> bool {
        self.c > 1
    }
    /// Scalars in it: its registers.
    pub fn size(&self) -> usize {
        let one = match &self.b {
            B::Void => 0,
            B::Struct(s) => s.fields.iter().fold(0usize, |a, f| a.saturating_add(f.ty.size())),
            _ => self.r as usize * self.c as usize,
        };
        one.saturating_mul(self.arr.map_or(1, |n| n as usize))
    }
    pub fn has_sampler(&self) -> bool {
        match &self.b {
            B::Samp(_) => true,
            B::Struct(s) => s.fields.iter().any(|f| f.ty.has_sampler()),
            _ => false,
        }
    }
    pub fn has_array(&self) -> bool {
        self.arr.is_some() || matches!(&self.b, B::Struct(s) if s.fields.iter().any(|f| f.ty.has_array()))
    }
    /// Whether the scalars are all integers.
    pub fn integral(&self) -> bool {
        match &self.b {
            B::Int | B::Uint => true,
            B::Struct(s) => s.fields.iter().any(|f| f.ty.integral()),
            _ => false,
        }
    }

    pub fn name(&self) -> String {
        let one = match &self.b {
            B::Void => "void".to_string(),
            B::Struct(s) => if s.name.starts_with('#') { "struct".to_string() } else { s.name.to_string() },
            B::Samp(s) => NAMES.iter().find(|n| n.1.b == B::Samp(*s)).map_or("sampler".to_string(), |n| n.0.to_string()),
            _ if self.c > 1 => if self.r == self.c { format!("mat{}", self.r) } else { format!("mat{}x{}", self.c, self.r) },
            b => {
                let (s, v) = match b {
                    B::Float => ("float", "vec"),
                    B::Int => ("int", "ivec"),
                    B::Uint => ("uint", "uvec"),
                    _ => ("bool", "bvec"),
                };
                if self.r == 1 { s.to_string() } else { format!("{v}{}", self.r) }
            }
        };
        match self.arr {
            None => one,
            Some(0) => one + "[]",
            Some(n) => format!("{one}[{n}]"),
        }
    }

    /// GL's constant for the type (GL_FLOAT_VEC4, ...), arrays by element.
    pub fn gl(&self) -> u32 {
        let r = self.r as u32;
        match &self.b {
            B::Float if self.c > 1 => match (self.c, self.r) {
                (2, 2) => 0x8B5A,
                (3, 3) => 0x8B5B,
                (4, 4) => 0x8B5C,
                (2, 3) => 0x8B65,
                (2, 4) => 0x8B66,
                (3, 2) => 0x8B67,
                (3, 4) => 0x8B68,
                (4, 2) => 0x8B69,
                _ => 0x8B6A,
            },
            B::Float => if r == 1 { 0x1406 } else { 0x8B50 + r - 2 },
            B::Int => if r == 1 { 0x1404 } else { 0x8B53 + r - 2 },
            B::Uint => if r == 1 { 0x1405 } else { 0x8DC6 + r - 2 },
            B::Bool => if r == 1 { 0x8B56 } else { 0x8B57 + r - 2 },
            B::Samp(s) => match (s.kind, s.shadow, s.dim) {
                (b'f', false, Dim::D1) => 0x8B5D,
                (b'f', false, Dim::D2) => 0x8B5E,
                (b'f', false, Dim::D3) => 0x8B5F,
                (b'f', false, Dim::Cube) => 0x8B60,
                (b'f', true, Dim::D1) => 0x8B61,
                (b'f', true, Dim::D2) => 0x8B62,
                (b'f', false, Dim::Rect) => 0x8B63,
                (b'f', true, Dim::Rect) => 0x8B64,
                (b'f', false, Dim::A1) => 0x8DC0,
                (b'f', false, Dim::A2) => 0x8DC1,
                (b'f', false, Dim::Buf) => 0x8DC2,
                (b'f', true, Dim::A1) => 0x8DC3,
                (b'f', true, Dim::A2) => 0x8DC4,
                (b'f', true, Dim::Cube) => 0x8DC5,
                (b'f', _, Dim::Ms) => 0x9108,
                (b'f', _, _) => 0x910B,
                (k, _, d) => {
                    let u = (k == b'u') as u32;
                    match d {
                        Dim::D1 => 0x8DC9 + u * 8,
                        Dim::D2 => 0x8DCA + u * 8,
                        Dim::D3 => 0x8DCB + u * 8,
                        Dim::Cube => 0x8DCC + u * 8,
                        Dim::Rect => 0x8DCD + u * 8,
                        Dim::A1 => 0x8DCE + u * 8,
                        Dim::A2 => 0x8DCF + u * 8,
                        Dim::Buf => 0x8DD0 + u * 8,
                        Dim::Ms => 0x9109 + u,
                        Dim::MsA => 0x910C + u,
                    }
                }
            },
            _ => 0,
        }
    }
}

const fn f(b: B, r: u8) -> Ty {
    Ty::new(b, r)
}
const fn m(c: u8, r: u8) -> Ty {
    Ty { b: B::Float, r, c, arr: None }
}
const fn s(dim: Dim, shadow: bool, kind: u8) -> Ty {
    Ty::new(B::Samp(Samp { dim, shadow, kind }), 1)
}

/// Type names, and the version that has them.
static NAMES: &[(&str, Ty, u32)] = &[
    ("void", VOID, 110), ("float", FLOAT, 110), ("int", INT, 110), ("uint", UINT, 130), ("bool", BOOL, 110),
    ("vec2", f(B::Float, 2), 110), ("vec3", f(B::Float, 3), 110), ("vec4", f(B::Float, 4), 110),
    ("ivec2", f(B::Int, 2), 110), ("ivec3", f(B::Int, 3), 110), ("ivec4", f(B::Int, 4), 110),
    ("uvec2", f(B::Uint, 2), 130), ("uvec3", f(B::Uint, 3), 130), ("uvec4", f(B::Uint, 4), 130),
    ("bvec2", f(B::Bool, 2), 110), ("bvec3", f(B::Bool, 3), 110), ("bvec4", f(B::Bool, 4), 110),
    ("mat2", m(2, 2), 110), ("mat3", m(3, 3), 110), ("mat4", m(4, 4), 110),
    ("mat2x2", m(2, 2), 120), ("mat3x3", m(3, 3), 120), ("mat4x4", m(4, 4), 120),
    ("mat2x3", m(2, 3), 120), ("mat2x4", m(2, 4), 120), ("mat3x2", m(3, 2), 120), ("mat3x4", m(3, 4), 120), ("mat4x2", m(4, 2), 120), ("mat4x3", m(4, 3), 120),
    ("sampler1D", s(Dim::D1, false, b'f'), 110), ("sampler2D", s(Dim::D2, false, b'f'), 110), ("sampler3D", s(Dim::D3, false, b'f'), 110),
    ("samplerCube", s(Dim::Cube, false, b'f'), 110), ("sampler1DShadow", s(Dim::D1, true, b'f'), 110), ("sampler2DShadow", s(Dim::D2, true, b'f'), 110),
    ("samplerCubeShadow", s(Dim::Cube, true, b'f'), 130), ("sampler1DArray", s(Dim::A1, false, b'f'), 130), ("sampler2DArray", s(Dim::A2, false, b'f'), 130),
    ("sampler1DArrayShadow", s(Dim::A1, true, b'f'), 130), ("sampler2DArrayShadow", s(Dim::A2, true, b'f'), 130),
    ("isampler1D", s(Dim::D1, false, b'i'), 130), ("isampler2D", s(Dim::D2, false, b'i'), 130), ("isampler3D", s(Dim::D3, false, b'i'), 130),
    ("isamplerCube", s(Dim::Cube, false, b'i'), 130), ("isampler1DArray", s(Dim::A1, false, b'i'), 130), ("isampler2DArray", s(Dim::A2, false, b'i'), 130),
    ("usampler1D", s(Dim::D1, false, b'u'), 130), ("usampler2D", s(Dim::D2, false, b'u'), 130), ("usampler3D", s(Dim::D3, false, b'u'), 130),
    ("usamplerCube", s(Dim::Cube, false, b'u'), 130), ("usampler1DArray", s(Dim::A1, false, b'u'), 130), ("usampler2DArray", s(Dim::A2, false, b'u'), 130),
    ("sampler2DRect", s(Dim::Rect, false, b'f'), 110), ("sampler2DRectShadow", s(Dim::Rect, true, b'f'), 110),
    ("isampler2DRect", s(Dim::Rect, false, b'i'), 140), ("usampler2DRect", s(Dim::Rect, false, b'u'), 140),
    ("samplerBuffer", s(Dim::Buf, false, b'f'), 140), ("isamplerBuffer", s(Dim::Buf, false, b'i'), 140), ("usamplerBuffer", s(Dim::Buf, false, b'u'), 140),
    ("sampler2DMS", s(Dim::Ms, false, b'f'), 150), ("isampler2DMS", s(Dim::Ms, false, b'i'), 150), ("usampler2DMS", s(Dim::Ms, false, b'u'), 150),
    ("sampler2DMSArray", s(Dim::MsA, false, b'f'), 150), ("isampler2DMSArray", s(Dim::MsA, false, b'i'), 150), ("usampler2DMSArray", s(Dim::MsA, false, b'u'), 150),
];

pub fn basic(n: &str) -> Option<&'static Ty> {
    NAMES.iter().find(|x| x.0 == n).map(|x| &x.1)
}

/// Whether `n` is a type's name in `version`.
pub fn keyword_in(n: &str, version: u32) -> bool {
    NAMES.iter().any(|x| x.0 == n && x.2 <= version)
}
