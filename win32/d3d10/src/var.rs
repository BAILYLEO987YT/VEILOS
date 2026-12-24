//! ID3D10EffectVariable, the interfaces for each kind of variable, and
//! ID3D10EffectType. They live as long as their effect.

use alloc::boxed::Box;
use alloc::vec::Vec;

use crate::com::*;
use crate::dxbc;
use crate::effect::*;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Scalar {
    Float,
    Int,
    Uint,
    Bool,
}

/// The kinds of variable, each with its interface.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind {
    Scalar,
    Vector,
    Matrix,
    String,
    Resource,
    RenderTarget,
    DepthStencilView,
    ConstantBuffer,
    Shader,
    Blend,
    DepthStencil,
    Rasterizer,
    Sampler,
    /// Structures (and variables that aren't there) have only the common one.
    Struct,
}

pub struct Member {
    pub name: *const u8,
    pub semantic: *const u8,
    pub offset: u32,
    pub ty: *const Type,
}

/// ID3D10EffectType.
#[repr(C)]
pub struct Type {
    vtbl: *const *const (),
    pub name: *const u8,
    pub kind: Kind,
    /// D3D10_SHADER_VARIABLE_CLASS and _TYPE.
    pub svc: u32,
    pub svt: u32,
    pub elements: u32,
    pub total: u32,
    pub stride: u32,
    pub packed: u32,
    pub rows: u32,
    pub columns: u32,
    pub column_major: bool,
    pub scalar: Scalar,
    /// The file's object type.
    pub object: u32,
    pub members: Vec<Member>,
    /// A constant buffer's: how many variables.
    pub fields: u32,
}

impl Type {
    pub const fn new(name: *const u8) -> Type {
        Type {
            vtbl: TYPE_VTBL.0.as_ptr(),
            name,
            kind: Kind::Struct,
            svc: 0,
            svt: 0,
            elements: 0,
            total: 0,
            stride: 0,
            packed: 0,
            rows: 0,
            columns: 0,
            column_major: false,
            scalar: Scalar::Float,
            object: 0,
            members: Vec::new(),
            fields: 0,
        }
    }

    /// How many there are, arrays or not.
    pub fn count(&self) -> u32 {
        self.elements.max(1)
    }

    /// The bytes one element's numbers reach over: a matrix has each row (or
    /// column) in a register of its own.
    pub fn extent(&self) -> u32 {
        match self.kind {
            Kind::Matrix if self.column_major => 16 * (self.columns - 1) + 4 * self.rows,
            Kind::Matrix => 16 * (self.rows - 1) + 4 * self.columns,
            _ => 4 * self.columns,
        }
    }

    /// One element's type.
    fn single(&self) -> Type {
        let mut t = Type::new(self.name);
        t.members = self.members.iter().map(|m| Member { ..*m }).collect();
        (t.kind, t.svc, t.svt, t.rows, t.columns) = (self.kind, self.svc, self.svt, self.rows, self.columns);
        (t.column_major, t.scalar, t.object, t.stride) = (self.column_major, self.scalar, self.object, self.stride);
        t.total = self.total - self.stride.saturating_mul(self.count() - 1).min(self.total);
        t.packed = self.packed / self.count();
        t
    }
}

pub const FLAG_POOLED: u32 = 1;
pub const FLAG_ANNOTATION: u32 = 2;
pub const FLAG_EXPLICIT_BIND: u32 = 4;

/// ID3D10EffectVariable and those derived from it.
#[repr(C)]
pub struct Var {
    vtbl: *const *const (),
    /// Null: a variable that isn't there (every call but the finders fails).
    pub fx: *mut Effect,
    pub ty: *const Type,
    pub name: *const u8,
    pub semantic: *const u8,
    /// Numbers: the constant buffer (its place in the effect, or -1), and
    /// where in it.
    pub cb: i32,
    pub offset: u32,
    pub flags: u32,
    pub bind: u32,
    pub annotations: Vec<*mut Var>,
    /// Objects: the first one's place among the effect's of that kind.
    pub at: usize,
    /// An annotation's numbers.
    pub default: *const u8,
    /// Members and elements made so far: (which, elements counted from
    /// ELEMENT).
    parts: Vec<(u32, *mut Var)>,
}

const ELEMENT: u32 = 1 << 31;

impl Var {
    pub fn new(fx: *mut Effect, ty: *const Type, name: *const u8) -> Var {
        Var {
            vtbl: vtbl_of(unsafe { (*ty).kind }),
            fx,
            ty,
            name,
            semantic: core::ptr::null(),
            cb: -1,
            offset: 0,
            flags: 0,
            bind: 0,
            annotations: Vec::new(),
            at: 0,
            default: core::ptr::null(),
            parts: Vec::new(),
        }
    }

    /// An object's or constant buffer's `register(...)`, if it has one.
    pub fn bind(&mut self, slot: u32) {
        if slot != u32::MAX {
            self.flags |= FLAG_EXPLICIT_BIND;
            self.bind = slot;
        }
    }

    fn valid(&self) -> bool {
        !self.fx.is_null()
    }

    pub fn ty(&self) -> &Type {
        unsafe { &*self.ty }
    }

    fn fx(&self) -> &mut Effect {
        unsafe { &mut *self.fx }
    }

    /// Its numbers, to read.
    pub fn bytes(&self) -> Option<&[u8]> {
        let n = self.ty().total as usize;
        if !self.valid() {
            None
        } else if self.cb >= 0 {
            self.fx().cbs[self.cb as usize].data.get(self.offset as usize..self.offset as usize + n)
        } else if self.default.is_null() {
            None
        } else {
            Some(unsafe { core::slice::from_raw_parts(self.default, n) })
        }
    }

    /// Its numbers, to change (annotations can't be).
    fn bytes_mut(&self) -> Option<&mut [u8]> {
        if !self.valid() || self.cb < 0 {
            return None;
        }
        let cb = &mut self.fx().cbs[self.cb as usize];
        cb.dirty = true;
        cb.data.get_mut(self.offset as usize..self.offset as usize + self.ty().total as usize)
    }

    /// Object `i` of the array, checked: its place in the effect.
    pub fn slot(&self, i: u32) -> Option<usize> {
        (self.valid() && i < self.ty().count()).then_some(self.at + i as usize)
    }

    /// The part `which` (a member, or ELEMENT with an element's number).
    fn part(this: *mut Var, which: u32) -> *mut Var {
        let v = unsafe { &mut *this };
        if let Some(p) = v.parts.iter().find(|p| p.0 == which) {
            return p.1;
        }
        let t = v.ty();
        let mut p = if which & ELEMENT != 0 {
            let i = which & !ELEMENT;
            let ty = if t.elements == 0 { v.ty } else { v.fx().own_type(t.single()) };
            let mut p = Var::new(v.fx, ty, v.name);
            p.semantic = v.semantic;
            p.offset = v.offset + i * t.stride;
            p.at = v.at + i as usize;
            if !v.default.is_null() {
                p.default = unsafe { v.default.add((i * t.stride) as usize) };
            }
            p
        } else {
            let m = &t.members[which as usize];
            let mut p = Var::new(v.fx, m.ty, m.name);
            p.semantic = m.semantic;
            p.offset = v.offset + m.offset;
            if !v.default.is_null() {
                p.default = unsafe { v.default.add(m.offset as usize) };
            }
            p
        };
        (p.cb, p.flags, p.bind) = (v.cb, v.flags, v.bind);
        let p = v.fx().keep(p);
        v.parts.push((which, p));
        p
    }
}

/// A variable that isn't there, for each kind of interface.
pub fn missing(kind: Kind) -> *mut Var {
    struct Missing([Var; 14], Type);
    unsafe impl Sync for Missing {}
    static NO_TYPE: Missing = Missing(
        {
            const fn none(kind: Kind) -> Var {
                Var {
                    vtbl: vtbl_of(kind),
                    fx: core::ptr::null_mut(),
                    ty: &raw const NO_TYPE.1,
                    name: core::ptr::null(),
                    semantic: core::ptr::null(),
                    cb: -1,
                    offset: 0,
                    flags: 0,
                    bind: 0,
                    annotations: Vec::new(),
                    at: 0,
                    default: core::ptr::null(),
                    parts: Vec::new(),
                }
            }
            [
                none(Kind::Scalar),
                none(Kind::Vector),
                none(Kind::Matrix),
                none(Kind::String),
                none(Kind::Resource),
                none(Kind::RenderTarget),
                none(Kind::DepthStencilView),
                none(Kind::ConstantBuffer),
                none(Kind::Shader),
                none(Kind::Blend),
                none(Kind::DepthStencil),
                none(Kind::Rasterizer),
                none(Kind::Sampler),
                none(Kind::Struct),
            ]
        },
        Type::new(core::ptr::null()),
    );
    &NO_TYPE.0[kind as usize] as *const Var as *mut Var
}

/// The type of what isn't there.
fn is_missing_type(t: *const Type) -> bool {
    t == unsafe { (*missing(Kind::Struct)).ty }
}

fn var<'a>(this: *mut Var) -> &'a Var {
    unsafe { &*this }
}

// -----| ID3D10EffectType |-----

static TYPE_VTBL: Vtbl<7> = Vtbl([
    Type_IsValid as *const (),
    Type_GetDesc as *const (),
    Type_GetMemberTypeByIndex as *const (),
    Type_GetMemberTypeByName as *const (),
    Type_GetMemberTypeBySemantic as *const (),
    Type_GetMemberName as *const (),
    Type_GetMemberSemantic as *const (),
]);

/// D3D10_EFFECT_TYPE_DESC.
#[repr(C)]
struct TypeDesc {
    name: *const u8,
    /// Class, type, elements, members, rows, columns, packed and unpacked
    /// size, stride.
    n: [u32; 9],
}

unsafe extern "system" fn Type_IsValid(this: *const Type) -> i32 {
    !is_missing_type(this) as i32
}

unsafe extern "system" fn Type_GetDesc(this: *const Type, out: *mut TypeDesc) -> HResult {
    if out.is_null() {
        return E_INVALIDARG;
    }
    if is_missing_type(this) {
        return E_FAIL;
    }
    let t = unsafe { &*this };
    let members = t.members.len() as u32 + t.fields;
    unsafe { *out = TypeDesc { name: t.name, n: [t.svc, t.svt, t.elements, members, t.rows, t.columns, t.packed, t.total, t.stride] } };
    S_OK
}

unsafe fn member_type(this: *const Type, f: impl Fn(usize, &Member) -> bool) -> *const Type {
    let t = unsafe { &*this };
    match t.members.iter().enumerate().find(|(i, m)| f(*i, m)) {
        Some((_, m)) => m.ty,
        None => unsafe { (*missing(Kind::Struct)).ty },
    }
}

unsafe extern "system" fn Type_GetMemberTypeByIndex(this: *const Type, i: u32) -> *const Type {
    unsafe { member_type(this, |k, _| k == i as usize) }
}

unsafe extern "system" fn Type_GetMemberTypeByName(this: *const Type, name: *const u8) -> *const Type {
    unsafe { member_type(this, |_, m| !name.is_null() && cstr(m.name) == cstr(name)) }
}

unsafe extern "system" fn Type_GetMemberTypeBySemantic(this: *const Type, s: *const u8) -> *const Type {
    unsafe { member_type(this, |_, m| !s.is_null() && cstr(m.semantic).eq_ignore_ascii_case(cstr(s))) }
}

unsafe extern "system" fn Type_GetMemberName(this: *const Type, i: u32) -> *const u8 {
    unsafe { &*this }.members.get(i as usize).map_or(core::ptr::null(), |m| m.name)
}

unsafe extern "system" fn Type_GetMemberSemantic(this: *const Type, i: u32) -> *const u8 {
    unsafe { &*this }.members.get(i as usize).map_or(core::ptr::null(), |m| m.semantic)
}

// -----| what every variable has |-----

unsafe extern "system" fn IsValid(this: *mut Var) -> i32 {
    var(this).valid() as i32
}

unsafe extern "system" fn GetType(this: *mut Var) -> *const Type {
    var(this).ty
}

/// D3D10_EFFECT_VARIABLE_DESC.
#[repr(C)]
struct VarDesc {
    name: *const u8,
    semantic: *const u8,
    flags: u32,
    annotations: u32,
    offset: u32,
    bind: u32,
}

unsafe extern "system" fn GetDesc(this: *mut Var, out: *mut VarDesc) -> HResult {
    if out.is_null() {
        return E_INVALIDARG;
    }
    let v = var(this);
    if !v.valid() {
        return E_FAIL;
    }
    let pooled = if v.fx().pooled { FLAG_POOLED } else { 0 };
    unsafe { *out = VarDesc { name: v.name, semantic: v.semantic, flags: v.flags | pooled, annotations: v.annotations.len() as u32, offset: v.offset, bind: v.bind } };
    S_OK
}

/// The one of `all` that's number `i`.
pub fn by_index(all: &[*mut Var], i: u32) -> *mut Var {
    all.get(i as usize).copied().unwrap_or(missing(Kind::Struct))
}

/// The one of `all` called `name`.
pub unsafe fn by_name(all: &[*mut Var], name: *const u8) -> *mut Var {
    if name.is_null() {
        return missing(Kind::Struct);
    }
    let n = unsafe { cstr(name) };
    all.iter().copied().find(|&v| unsafe { cstr(var(v).name) } == n).unwrap_or(missing(Kind::Struct))
}

/// The one of `all` with semantic `s` (in any case).
pub unsafe fn by_semantic(all: &[*mut Var], s: *const u8) -> *mut Var {
    if s.is_null() {
        return missing(Kind::Struct);
    }
    let n = unsafe { cstr(s) };
    all.iter().copied().find(|&v| !var(v).semantic.is_null() && unsafe { cstr(var(v).semantic) }.eq_ignore_ascii_case(n)).unwrap_or(missing(Kind::Struct))
}

unsafe extern "system" fn GetAnnotationByIndex(this: *mut Var, i: u32) -> *mut Var {
    by_index(&var(this).annotations, i)
}

unsafe extern "system" fn GetAnnotationByName(this: *mut Var, name: *const u8) -> *mut Var {
    unsafe { by_name(&var(this).annotations, name) }
}

/// A structure's member, or a constant buffer's variable, that `f` finds.
fn member(this: *mut Var, fields: impl Fn(&[*mut Var]) -> *mut Var, f: impl Fn(usize, &Member) -> bool) -> *mut Var {
    let v = var(this);
    if !v.valid() {
        return missing(Kind::Struct);
    }
    if v.ty().kind == Kind::ConstantBuffer {
        return fields(&v.fx().cbs[v.at].vars);
    }
    match v.ty().members.iter().enumerate().find(|(i, m)| f(*i, m)) {
        Some((i, _)) if v.ty().elements == 0 => Var::part(this, i as u32),
        // An array's members are its first element's.
        Some((i, _)) => Var::part(Var::part(this, ELEMENT), i as u32),
        None => missing(Kind::Struct),
    }
}

unsafe extern "system" fn GetMemberByIndex(this: *mut Var, i: u32) -> *mut Var {
    member(this, |all| by_index(all, i), |k, _| k == i as usize)
}

unsafe extern "system" fn GetMemberByName(this: *mut Var, name: *const u8) -> *mut Var {
    member(this, |all| unsafe { by_name(all, name) }, |_, m| !name.is_null() && unsafe { cstr(m.name) == cstr(name) })
}

unsafe extern "system" fn GetMemberBySemantic(this: *mut Var, s: *const u8) -> *mut Var {
    member(
        this,
        |all| unsafe { by_semantic(all, s) },
        |_, m| !s.is_null() && !m.semantic.is_null() && unsafe { cstr(m.semantic).eq_ignore_ascii_case(cstr(s)) },
    )
}

unsafe extern "system" fn GetElement(this: *mut Var, i: u32) -> *mut Var {
    let v = var(this);
    if !v.valid() || i >= v.ty().count() {
        return missing(Kind::Struct);
    }
    if v.ty().elements == 0 { this } else { Var::part(this, ELEMENT | i) }
}

unsafe extern "system" fn GetParentConstantBuffer(this: *mut Var) -> *mut Var {
    let v = var(this);
    if v.valid() && v.cb >= 0 { v.fx().cbs[v.cb as usize].var } else { missing(Kind::ConstantBuffer) }
}

macro_rules! casts {
    ($($f:ident $k:ident)*) => {
        $(unsafe extern "system" fn $f(this: *mut Var) -> *mut Var {
            let v = var(this);
            if v.valid() && v.ty().kind == Kind::$k { this } else { missing(Kind::$k) }
        })*
    };
}

casts! {
    AsScalar Scalar AsVector Vector AsMatrix Matrix AsString String AsShaderResource Resource AsRenderTargetView RenderTarget
    AsDepthStencilView DepthStencilView AsConstantBuffer ConstantBuffer AsShader Shader AsBlend Blend AsDepthStencil DepthStencil
    AsRasterizer Rasterizer AsSampler Sampler
}

/// A constant buffer's whole contents, or a variable's.
unsafe extern "system" fn SetRawValue(this: *mut Var, data: *const u8, offset: u32, n: u32) -> HResult {
    if data.is_null() {
        return E_INVALIDARG;
    }
    let v = var(this);
    let to = if v.valid() && v.ty().kind == Kind::ConstantBuffer {
        let cb = &mut v.fx().cbs[v.at];
        cb.dirty = true;
        Some(&mut cb.data[..])
    } else {
        v.bytes_mut()
    };
    let Some(to) = to else { return E_FAIL };
    match to.get_mut(offset as usize..offset as usize + n as usize) {
        Some(to) => {
            unsafe { core::ptr::copy_nonoverlapping(data, to.as_mut_ptr(), to.len()) };
            S_OK
        }
        None => E_INVALIDARG,
    }
}

unsafe extern "system" fn GetRawValue(this: *mut Var, data: *mut u8, offset: u32, n: u32) -> HResult {
    if data.is_null() {
        return E_INVALIDARG;
    }
    let v = var(this);
    let from = if v.valid() && v.ty().kind == Kind::ConstantBuffer { Some(&v.fx().cbs[v.at].data[..]) } else { v.bytes() };
    let Some(from) = from else { return E_FAIL };
    match from.get(offset as usize..offset as usize + n as usize) {
        Some(from) => {
            unsafe { core::ptr::copy_nonoverlapping(from.as_ptr(), data, from.len()) };
            S_OK
        }
        None => E_INVALIDARG,
    }
}

// -----| numbers |-----

/// `x`, a number of type `from`, as `to` has it. A Boolean in a constant
/// buffer is all ones; one read as another type is 1.
pub fn convert(x: u32, from: Scalar, to: Scalar) -> u32 {
    use Scalar::*;
    match (from, to) {
        (Float, Float) | (Int | Uint, Int | Uint) => x,
        (Float, Bool) => if f32::from_bits(x) != 0.0 { u32::MAX } else { 0 },
        (_, Bool) => if x != 0 { u32::MAX } else { 0 },
        (Float, _) => f32::from_bits(x) as i32 as u32,
        (Int, Float) => (x as i32 as f32).to_bits(),
        (Uint, Float) => (x as f32).to_bits(),
        (Bool, Float) => ((x != 0) as u32 as f32).to_bits(),
        (Bool, _) => (x != 0) as u32,
    }
}

/// How the program has a number: `Scalar`, but BOOLs are given out as 1.
fn to_program(x: u32, from: Scalar, to: Scalar) -> u32 {
    let v = convert(x, from, to);
    if to == Scalar::Bool { (v != 0) as u32 } else { v }
}

/// `n` elements of scalars or vectors from `first`, between the variable and
/// the program's `data`, where each takes `apart` numbers.
unsafe fn numbers(this: *mut Var, data: *mut u32, first: u32, n: u32, t: Scalar, apart: usize, set: bool) -> HResult {
    if data.is_null() {
        return E_INVALIDARG;
    }
    let v = var(this);
    let ty = v.ty();
    if !v.valid() {
        return E_FAIL;
    }
    if first.checked_add(n).is_none_or(|e| e > ty.count()) {
        return E_INVALIDARG;
    }
    let place = |i: u32, c: u32| ((first + i) * ty.stride * (ty.elements != 0) as u32 + 4 * c) as usize;
    if set {
        let Some(b) = v.bytes_mut() else { return E_FAIL };
        for (i, c) in (0..n).flat_map(|i| (0..ty.columns).map(move |c| (i, c))) {
            let x = unsafe { data.add(i as usize * apart + c as usize).read_unaligned() };
            b[place(i, c)..][..4].copy_from_slice(&convert(x, t, ty.scalar).to_le_bytes());
        }
    } else {
        let Some(b) = v.bytes() else { return E_FAIL };
        for (i, c) in (0..n).flat_map(|i| (0..ty.columns).map(move |c| (i, c))) {
            let x = u32::from_le_bytes(b[place(i, c)..][..4].try_into().unwrap());
            unsafe { data.add(i as usize * apart + c as usize).write_unaligned(to_program(x, ty.scalar, t)) };
        }
    }
    S_OK
}

macro_rules! scalars {
    ($($t:ident $r:ty: $set:ident $get:ident $seta:ident $geta:ident)*) => {
        $(unsafe extern "system" fn $set(this: *mut Var, v: $r) -> HResult {
            let mut x = v;
            unsafe { numbers(this, &mut x as *mut $r as *mut u32, 0, 1, Scalar::$t, 1, true) }
        }
        unsafe extern "system" fn $get(this: *mut Var, out: *mut u32) -> HResult {
            unsafe { numbers(this, out, 0, 1, Scalar::$t, 1, false) }
        }
        unsafe extern "system" fn $seta(this: *mut Var, data: *mut u32, first: u32, n: u32) -> HResult {
            unsafe { numbers(this, data, first, n, Scalar::$t, 1, true) }
        }
        unsafe extern "system" fn $geta(this: *mut Var, data: *mut u32, first: u32, n: u32) -> HResult {
            unsafe { numbers(this, data, first, n, Scalar::$t, 1, false) }
        })*
    };
}

scalars! {
    Float f32: SetFloat GetFloat SetFloatArray GetFloatArray
    Int i32: SetInt GetInt SetIntArray GetIntArray
    Bool i32: SetBool GetBool SetBoolArray GetBoolArray
}

/// Vectors: one as long as the variable's, or an array of four numbers each.
macro_rules! vectors {
    ($($t:ident: $set:ident $get:ident $seta:ident $geta:ident)*) => {
        $(unsafe extern "system" fn $set(this: *mut Var, data: *mut u32) -> HResult {
            unsafe { numbers(this, data, 0, 1, Scalar::$t, 4, true) }
        }
        unsafe extern "system" fn $get(this: *mut Var, data: *mut u32) -> HResult {
            unsafe { numbers(this, data, 0, 1, Scalar::$t, 4, false) }
        }
        unsafe extern "system" fn $seta(this: *mut Var, data: *mut u32, first: u32, n: u32) -> HResult {
            unsafe { numbers(this, data, first, n, Scalar::$t, 4, true) }
        }
        unsafe extern "system" fn $geta(this: *mut Var, data: *mut u32, first: u32, n: u32) -> HResult {
            unsafe { numbers(this, data, first, n, Scalar::$t, 4, false) }
        })*
    };
}

vectors! {
    Bool: SetBoolVector GetBoolVector SetBoolVectorArray GetBoolVectorArray
    Int: SetIntVector GetIntVector SetIntVectorArray GetIntVectorArray
    Float: SetFloatVector GetFloatVector SetFloatVectorArray GetFloatVectorArray
}

/// `n` matrices from `first`: the program's are 4x4, by rows (`transpose`:
/// by columns). What the variable hasn't is left out, or read as 0.
unsafe fn matrices(this: *mut Var, data: *mut f32, first: u32, n: u32, transpose: bool, set: bool) -> HResult {
    if data.is_null() {
        return E_INVALIDARG;
    }
    let v = var(this);
    let ty = v.ty();
    if !v.valid() {
        return E_FAIL;
    }
    if first.checked_add(n).is_none_or(|e| e > ty.count()) {
        return E_INVALIDARG;
    }
    let base = |i: u32| (first + i) * ty.stride * (ty.elements != 0) as u32;
    let place = |i: u32, r: u32, c: u32| (base(i) + if ty.column_major { 16 * c + 4 * r } else { 16 * r + 4 * c }) as usize;
    let theirs = |i: u32, r: u32, c: u32| (16 * i + if transpose { 4 * c + r } else { 4 * r + c }) as usize;
    let all = (0..n).flat_map(|i| (0..16u32).map(move |k| (i, k / 4, k % 4)));
    if set {
        let Some(b) = v.bytes_mut() else { return E_FAIL };
        for (i, r, c) in all.filter(|x| x.1 < ty.rows && x.2 < ty.columns) {
            let x = unsafe { data.add(theirs(i, r, c)).read_unaligned() }.to_bits();
            b[place(i, r, c)..][..4].copy_from_slice(&convert(x, Scalar::Float, ty.scalar).to_le_bytes());
        }
    } else {
        let Some(b) = v.bytes() else { return E_FAIL };
        for (i, r, c) in all {
            let x = if r < ty.rows && c < ty.columns {
                let x = u32::from_le_bytes(b[place(i, r, c)..][..4].try_into().unwrap());
                f32::from_bits(convert(x, ty.scalar, Scalar::Float))
            } else {
                0.0
            };
            unsafe { data.add(theirs(i, r, c)).write_unaligned(x) };
        }
    }
    S_OK
}

macro_rules! matrix {
    ($($one:ident $many:ident $transpose:literal $set:literal)*) => {
        $(unsafe extern "system" fn $one(this: *mut Var, data: *mut f32) -> HResult {
            unsafe { matrices(this, data, 0, 1, $transpose, $set) }
        }
        unsafe extern "system" fn $many(this: *mut Var, data: *mut f32, first: u32, n: u32) -> HResult {
            unsafe { matrices(this, data, first, n, $transpose, $set) }
        })*
    };
}

matrix! {
    SetMatrix SetMatrixArray false true
    GetMatrix GetMatrixArray false false
    SetMatrixTranspose SetMatrixTransposeArray true true
    GetMatrixTranspose GetMatrixTransposeArray true false
}

// -----| strings and views |-----

unsafe extern "system" fn GetString(this: *mut Var, out: *mut *const u8) -> HResult {
    unsafe { GetStringArray(this, out, 0, 1) }
}

unsafe extern "system" fn GetStringArray(this: *mut Var, out: *mut *const u8, first: u32, n: u32) -> HResult {
    if out.is_null() {
        return E_INVALIDARG;
    }
    let v = var(this);
    if !v.valid() {
        return E_FAIL;
    }
    for i in 0..n {
        let Some(s) = first.checked_add(i).and_then(|k| v.slot(k)) else { return E_INVALIDARG };
        unsafe { *out.add(i as usize) = v.fx().strings[s] };
    }
    S_OK
}

/// Shader resources, render targets and depth-stencil views alike.
unsafe extern "system" fn SetView(this: *mut Var, view: *mut Unk) -> HResult {
    unsafe { SetViewArray(this, &view, 0, 1) }
}

unsafe extern "system" fn GetView(this: *mut Var, out: *mut *mut Unk) -> HResult {
    unsafe { GetViewArray(this, out, 0, 1) }
}

unsafe extern "system" fn SetViewArray(this: *mut Var, views: *const *mut Unk, first: u32, n: u32) -> HResult {
    if views.is_null() {
        return E_INVALIDARG;
    }
    let v = var(this);
    if !v.valid() {
        return E_FAIL;
    }
    if first.checked_add(n).is_none_or(|e| e > v.ty().count()) {
        return E_INVALIDARG;
    }
    for i in 0..n as usize {
        unsafe { hold(&mut v.fx().views[v.at + first as usize + i], *views.add(i)) };
    }
    S_OK
}

unsafe extern "system" fn GetViewArray(this: *mut Var, out: *mut *mut Unk, first: u32, n: u32) -> HResult {
    if out.is_null() {
        return E_INVALIDARG;
    }
    let v = var(this);
    if !v.valid() {
        return E_FAIL;
    }
    if first.checked_add(n).is_none_or(|e| e > v.ty().count()) {
        return E_INVALIDARG;
    }
    for i in 0..n as usize {
        unsafe { give(out.add(i), v.fx().views[v.at + first as usize + i]) };
    }
    S_OK
}

// -----| constant buffers |-----

/// The effect's constant buffer, if `this` is one, and of that kind.
fn buffer<'a>(this: *mut Var, texture: bool) -> Result<&'a mut Cb, HResult> {
    let v = var(this);
    if !v.valid() {
        return Err(E_FAIL);
    }
    let cb = &mut *v.fx().cbs[v.at];
    // The effect lives as long as the caller's pointer to it.
    let cb = unsafe { &mut *(cb as *mut Cb) };
    if cb.texture == texture { Ok(cb) } else { Err(D3DERR_INVALIDCALL) }
}

/// The program's own buffer from here on: its contents are the program's.
unsafe extern "system" fn SetConstantBuffer(this: *mut Var, b: *mut Unk) -> HResult {
    match buffer(this, false) {
        Ok(cb) => {
            unsafe { hold(&mut cb.buffer, b) };
            cb.theirs = true;
            S_OK
        }
        Err(e) => e,
    }
}

unsafe extern "system" fn GetConstantBuffer(this: *mut Var, out: *mut *mut Unk) -> HResult {
    match buffer(this, false) {
        Ok(cb) => unsafe { give(out, cb.buffer) },
        Err(e) => e,
    }
}

unsafe extern "system" fn SetTextureBuffer(this: *mut Var, view: *mut Unk) -> HResult {
    match buffer(this, true) {
        Ok(cb) => {
            unsafe { hold(&mut cb.view, view) };
            cb.theirs = true;
            S_OK
        }
        Err(e) => e,
    }
}

unsafe extern "system" fn GetTextureBuffer(this: *mut Var, out: *mut *mut Unk) -> HResult {
    match buffer(this, true) {
        Ok(cb) => unsafe { give(out, cb.view) },
        Err(e) => e,
    }
}

// -----| shaders |-----

/// D3D10_EFFECT_SHADER_DESC.
#[repr(C)]
struct ShaderDesc {
    signature: *const u8,
    inline: i32,
    code: *const u8,
    len: u32,
    so: *const u8,
    inputs: u32,
    outputs: u32,
}

fn shader<'a>(this: *mut Var, i: u32) -> Result<&'a Shader, HResult> {
    let v = var(this);
    if !v.valid() {
        return Err(E_FAIL);
    }
    let s = v.slot(i).ok_or(E_INVALIDARG)?;
    Ok(unsafe { &*(&v.fx().shaders[s] as *const Shader) })
}

unsafe extern "system" fn GetShaderDesc(this: *mut Var, i: u32, out: *mut ShaderDesc) -> HResult {
    if out.is_null() {
        return E_INVALIDARG;
    }
    let s = match shader(this, i) {
        Ok(s) => s,
        Err(e) => return e,
    };
    let code = s.code(var(this).fx());
    let entries = |name| dxbc::part(code, &[name]).and_then(|p| dxbc::u32_at(p.1, 0)).unwrap_or(0);
    unsafe {
        *out = ShaderDesc {
            signature: if s.signature.is_empty() { core::ptr::null() } else { s.signature.as_ptr() },
            inline: s.inline as i32,
            code: if code.is_empty() { core::ptr::null() } else { code.as_ptr() },
            len: code.len() as u32,
            so: s.so,
            inputs: entries(b"ISGN"),
            outputs: entries(b"OSGN"),
        }
    };
    S_OK
}

unsafe fn get_shader(this: *mut Var, i: u32, out: *mut *mut Unk, stage: usize) -> HResult {
    match shader(this, i) {
        Ok(s) if s.stage == stage => unsafe { give(out, s.object) },
        Ok(_) => D3DERR_INVALIDCALL,
        Err(e) => e,
    }
}

unsafe extern "system" fn GetVertexShader(this: *mut Var, i: u32, out: *mut *mut Unk) -> HResult {
    unsafe { get_shader(this, i, out, VS) }
}

unsafe extern "system" fn GetGeometryShader(this: *mut Var, i: u32, out: *mut *mut Unk) -> HResult {
    unsafe { get_shader(this, i, out, GS) }
}

unsafe extern "system" fn GetPixelShader(this: *mut Var, i: u32, out: *mut *mut Unk) -> HResult {
    unsafe { get_shader(this, i, out, PS) }
}

/// D3D10_SIGNATURE_PARAMETER_DESC.
#[repr(C)]
struct ParamDesc {
    name: *const u8,
    index: u32,
    register: u32,
    system_value: u32,
    kind: u32,
    mask: u8,
    used: u8,
}

unsafe fn element(this: *mut Var, i: u32, e: u32, out: *mut ParamDesc, name: &[u8; 4]) -> HResult {
    if out.is_null() {
        return E_INVALIDARG;
    }
    let s = match shader(this, i) {
        Ok(s) => s,
        Err(e) => return e,
    };
    let Some((_, p)) = dxbc::part(s.code(var(this).fx()), &[name]) else { return D3DERR_INVALIDCALL };
    let all = dxbc::signature(p).unwrap_or_default();
    let Some(x) = all.get(e as usize) else { return E_INVALIDARG };
    unsafe {
        *out = ParamDesc { name: p.as_ptr().add(x.name), index: x.index, register: x.register, system_value: x.system_value, kind: x.kind, mask: x.mask, used: x.used }
    };
    S_OK
}

unsafe extern "system" fn GetInputSignatureElementDesc(this: *mut Var, i: u32, e: u32, out: *mut ParamDesc) -> HResult {
    unsafe { element(this, i, e, out, b"ISGN") }
}

unsafe extern "system" fn GetOutputSignatureElementDesc(this: *mut Var, i: u32, e: u32, out: *mut ParamDesc) -> HResult {
    unsafe { element(this, i, e, out, b"OSGN") }
}

// -----| state objects |-----

/// Blend, depth-stencil, rasterizer and sampler states alike: the object.
unsafe extern "system" fn GetState(this: *mut Var, i: u32, out: *mut *mut Unk) -> HResult {
    let v = var(this);
    if !v.valid() {
        return E_FAIL;
    }
    let Some(s) = v.slot(i) else { return E_INVALIDARG };
    match v.fx().state_object(s) {
        Ok(o) => unsafe { give(out, o) },
        Err(e) => e,
    }
}

/// The description, as the effect has it.
unsafe extern "system" fn GetBackingStore(this: *mut Var, i: u32, out: *mut u8) -> HResult {
    if out.is_null() {
        return E_INVALIDARG;
    }
    let v = var(this);
    if !v.valid() {
        return E_FAIL;
    }
    let Some(s) = v.slot(i) else { return E_INVALIDARG };
    let d = v.fx().blocks[s].describe();
    let bytes = d.as_direct3d10();
    unsafe { core::ptr::copy_nonoverlapping(bytes.as_ptr(), out, bytes.len()) };
    S_OK
}

// -----| the vtables |-----

const COMMON: [*const (); 25] = [
    IsValid as *const (),
    GetType as *const (),
    GetDesc as *const (),
    GetAnnotationByIndex as *const (),
    GetAnnotationByName as *const (),
    GetMemberByIndex as *const (),
    GetMemberByName as *const (),
    GetMemberBySemantic as *const (),
    GetElement as *const (),
    GetParentConstantBuffer as *const (),
    AsScalar as *const (),
    AsVector as *const (),
    AsMatrix as *const (),
    AsString as *const (),
    AsShaderResource as *const (),
    AsRenderTargetView as *const (),
    AsDepthStencilView as *const (),
    AsConstantBuffer as *const (),
    AsShader as *const (),
    AsBlend as *const (),
    AsDepthStencil as *const (),
    AsRasterizer as *const (),
    AsSampler as *const (),
    SetRawValue as *const (),
    GetRawValue as *const (),
];

/// The common methods, then `more`.
const fn with<const N: usize>(more: &[*const ()]) -> Vtbl<N> {
    let mut v = [core::ptr::null(); N];
    let mut i = 0;
    while i < N {
        v[i] = if i < 25 { COMMON[i] } else { more[i - 25] };
        i += 1;
    }
    Vtbl(v)
}

static SCALAR: Vtbl<37> = with(&[
    SetFloat as *const (),
    GetFloat as *const (),
    SetFloatArray as *const (),
    GetFloatArray as *const (),
    SetInt as *const (),
    GetInt as *const (),
    SetIntArray as *const (),
    GetIntArray as *const (),
    SetBool as *const (),
    GetBool as *const (),
    SetBoolArray as *const (),
    GetBoolArray as *const (),
]);
static VECTOR: Vtbl<37> = with(&[
    SetBoolVector as *const (),
    SetIntVector as *const (),
    SetFloatVector as *const (),
    GetBoolVector as *const (),
    GetIntVector as *const (),
    GetFloatVector as *const (),
    SetBoolVectorArray as *const (),
    SetIntVectorArray as *const (),
    SetFloatVectorArray as *const (),
    GetBoolVectorArray as *const (),
    GetIntVectorArray as *const (),
    GetFloatVectorArray as *const (),
]);
static MATRIX: Vtbl<33> = with(&[
    SetMatrix as *const (),
    GetMatrix as *const (),
    SetMatrixArray as *const (),
    GetMatrixArray as *const (),
    SetMatrixTranspose as *const (),
    GetMatrixTranspose as *const (),
    SetMatrixTransposeArray as *const (),
    GetMatrixTransposeArray as *const (),
]);
static STRING: Vtbl<27> = with(&[GetString as *const (), GetStringArray as *const ()]);
static VIEW: Vtbl<29> = with(&[SetView as *const (), GetView as *const (), SetViewArray as *const (), GetViewArray as *const ()]);
static BUFFER: Vtbl<29> = with(&[SetConstantBuffer as *const (), GetConstantBuffer as *const (), SetTextureBuffer as *const (), GetTextureBuffer as *const ()]);
static SHADER: Vtbl<31> = with(&[
    GetShaderDesc as *const (),
    GetVertexShader as *const (),
    GetGeometryShader as *const (),
    GetPixelShader as *const (),
    GetInputSignatureElementDesc as *const (),
    GetOutputSignatureElementDesc as *const (),
]);
static STATE: Vtbl<27> = with(&[GetState as *const (), GetBackingStore as *const ()]);
static PLAIN: Vtbl<25> = with(&[]);

const fn vtbl_of(kind: Kind) -> *const *const () {
    match kind {
        Kind::Scalar => SCALAR.0.as_ptr(),
        Kind::Vector => VECTOR.0.as_ptr(),
        Kind::Matrix => MATRIX.0.as_ptr(),
        Kind::String => STRING.0.as_ptr(),
        Kind::Resource | Kind::RenderTarget | Kind::DepthStencilView => VIEW.0.as_ptr(),
        Kind::ConstantBuffer => BUFFER.0.as_ptr(),
        Kind::Shader => SHADER.0.as_ptr(),
        Kind::Blend | Kind::DepthStencil | Kind::Rasterizer | Kind::Sampler => STATE.0.as_ptr(),
        Kind::Struct => PLAIN.0.as_ptr(),
    }
}

/// Free a variable the effect kept.
pub unsafe fn drop_var(v: *mut Var) {
    drop(unsafe { Box::from_raw(v) });
}
