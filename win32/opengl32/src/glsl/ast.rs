//! GLSL's syntax tree.

use alloc::boxed::Box;
use alloc::sync::Arc;
use alloc::vec::Vec;

use super::lex::Sym;

pub type At = (u32, u32);

#[derive(Clone, Debug)]
pub struct Ex {
    pub at: At,
    pub k: Ek,
}

#[derive(Clone, Debug)]
pub enum Ek {
    Id(Sym),
    Int(u32),
    Uint(u32),
    Float(f32),
    Bool(bool),
    Bin(&'static str, Box<Ex>, Box<Ex>),
    Un(&'static str, Box<Ex>),
    /// `++` or `--`, and whether it's after the operand.
    Inc(bool, bool, Box<Ex>),
    /// "=" or a compound assignment's operator ("+", ...).
    Assign(&'static str, Box<Ex>, Box<Ex>),
    Cond(Box<Ex>, Box<Ex>, Box<Ex>),
    Call(Sym, Vec<Ex>),
    /// A constructor.
    New(TypeSpec, Vec<Ex>),
    Idx(Box<Ex>, Box<Ex>),
    Field(Box<Ex>, Sym),
    /// a.length()
    Len(Box<Ex>),
    Comma(Box<Ex>, Box<Ex>),
}

#[derive(Clone, Debug)]
pub enum TypeName {
    Name(Sym),
    Struct(Arc<StructDef>),
}

#[derive(Clone, Debug)]
pub struct TypeSpec {
    pub at: At,
    pub name: TypeName,
    /// [] or [n].
    pub array: Option<Option<Box<Ex>>>,
}

#[derive(Debug)]
pub struct StructDef {
    pub at: At,
    pub name: Sym,
    pub fields: Vec<Decl>,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum Interp {
    #[default]
    Smooth,
    Flat,
    NoPersp,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum Storage {
    #[default]
    None,
    Const,
    In,
    Out,
    InOut,
    Uniform,
    Attribute,
    Varying,
}

#[derive(Clone, Debug, Default)]
pub struct Quals {
    pub storage: Storage,
    pub is_const: bool,
    pub centroid: bool,
    pub interp: Option<Interp>,
    pub invariant: bool,
    pub layout: Vec<(At, Sym, Option<Ex>)>,
}

#[derive(Clone, Debug)]
pub struct Declarator {
    pub at: At,
    pub name: Sym,
    pub array: Option<Option<Box<Ex>>>,
    pub init: Option<Ex>,
}

#[derive(Clone, Debug)]
pub struct Decl {
    pub at: At,
    pub q: Quals,
    pub ty: TypeSpec,
    pub vars: Vec<Declarator>,
}

#[derive(Clone, Debug)]
pub struct St {
    pub at: At,
    pub k: Sk,
}

#[derive(Clone, Debug)]
pub enum CondEx {
    Ex(Ex),
    Decl(Box<Decl>),
}

#[derive(Clone, Debug)]
pub enum Sk {
    Block(Vec<St>),
    Decl(Decl),
    Expr(Option<Ex>),
    If(Ex, Box<St>, Option<Box<St>>),
    While(CondEx, Box<St>),
    DoWhile(Box<St>, Ex),
    For(Option<Box<St>>, Option<CondEx>, Option<Ex>, Box<St>),
    Switch(Ex, Vec<St>),
    Case(Option<Ex>),
    Break,
    Continue,
    Return(Option<Ex>),
    Discard,
}

#[derive(Clone, Debug)]
pub struct Param {
    pub at: At,
    pub q: Quals,
    pub ty: TypeSpec,
    pub name: Option<Sym>,
    pub array: Option<Option<Box<Ex>>>,
}

#[derive(Debug)]
pub struct FnDef {
    pub at: At,
    pub name: Sym,
    pub ret: TypeSpec,
    pub params: Vec<Param>,
    pub body: Option<Vec<St>>,
}

#[derive(Debug)]
pub struct Block {
    pub at: At,
    pub q: Quals,
    pub name: Sym,
    pub fields: Vec<Decl>,
    pub instance: Option<Sym>,
    pub array: Option<Option<Box<Ex>>>,
}

#[derive(Clone, Debug)]
pub enum Item {
    Decl(Arc<Decl>),
    Fn(Arc<FnDef>),
    Block(Arc<Block>),
    /// `layout(...) in;`
    Layout(At, Quals),
    /// `invariant gl_Position;` and the like.
    Invariant(At, Vec<Sym>),
}
