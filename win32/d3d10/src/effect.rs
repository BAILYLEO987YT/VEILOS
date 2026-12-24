//! ID3D10Effect, ID3D10EffectPool, ID3D10EffectTechnique and
//! ID3D10EffectPass: what an effect holds, and setting a pass on the device.

use alloc::boxed::Box;
use alloc::vec::Vec;
use core::ops::Range;
use core::sync::atomic::{AtomicU32, Ordering};

use crate::com::*;
use crate::dxbc;
use crate::load::{self, Bad};
use crate::state::*;
use crate::var::*;

const IID_ID3D10EFFECT: Guid = Guid(0x51b0_ca8b, 0xec0b, 0x4519, [0x87, 0x0d, 0x8e, 0xe1, 0xcb, 0x50, 0x17, 0xc7]);
const IID_ID3D10EFFECTPOOL: Guid = Guid(0x9537_ab04, 0x3250, 0x412e, [0x82, 0x13, 0xfc, 0xd2, 0xf8, 0x67, 0x79, 0x33]);

// Shader stages.
pub const VS: usize = 0;
pub const GS: usize = 1;
pub const PS: usize = 2;

/// ID3D10Device's methods for a stage: its shader, constant buffers, shader
/// resources and samplers.
const SET_SHADER: [usize; 3] = [7, 17, 5];
const SET_BUFFERS: [usize; 3] = [3, 16, 10];
const SET_RESOURCES: [usize; 3] = [19, 22, 4];
const SET_SAMPLERS: [usize; 3] = [20, 23, 6];

/// A constant (or texture) buffer: the effect's copy of its contents.
pub struct Cb {
    pub var: *mut Var,
    pub vars: Vec<*mut Var>,
    pub texture: bool,
    pub data: Vec<u8>,
    /// `data` is newer than the buffer.
    pub dirty: bool,
    pub buffer: *mut Unk,
    /// A texture buffer's view.
    pub view: *mut Unk,
    /// The program set its own: `data` isn't used.
    pub theirs: bool,
}

impl Cb {
    pub fn new(var: *mut Var, texture: bool, data: Vec<u8>) -> Cb {
        Cb { var, vars: Vec::new(), texture, data, dirty: true, buffer: NULL, view: NULL, theirs: false }
    }

    unsafe fn make(&mut self, dev: *mut Unk) -> HResult {
        if self.data.is_empty() {
            return S_OK;
        }
        // A texture buffer is a shader resource (8), else constants (4).
        let desc = [self.data.len() as u32, 0, if self.texture { 8 } else { 4 }, 0, 0u32];
        let init = (self.data.as_ptr(), 0u32, 0u32);
        unsafe {
            let create: unsafe extern "system" fn(*mut Unk, *const [u32; 5], *const (*const u8, u32, u32), *mut *mut Unk) -> i32 = method(dev, 71);
            let r = create(dev, &desc, &init, &mut self.buffer);
            if r < 0 {
                return r;
            }
            self.dirty = false;
            if self.texture {
                // R32G32B32A32_FLOAT, a buffer, all of it.
                let desc = [2u32, 1, 0, self.data.len() as u32 / 16, 0, 0];
                let create: unsafe extern "system" fn(*mut Unk, *mut Unk, *const [u32; 6], *mut *mut Unk) -> i32 = method(dev, 75);
                return create(dev, self.buffer, &desc, &mut self.view);
            }
        }
        S_OK
    }

    /// Bring the buffer up to date.
    unsafe fn update(&mut self, dev: *mut Unk) {
        if self.dirty && !self.theirs && !self.buffer.is_null() {
            let f: unsafe extern "system" fn(*mut Unk, *mut Unk, u32, usize, *const u8, u32, u32) = unsafe { method(dev, 34) };
            unsafe { f(dev, self.buffer, 0, 0, self.data.as_ptr(), 0, 0) };
            self.dirty = false;
        }
    }
}

/// What a shader reads at a slot: a place in an effect (its own or its
/// pool's).
enum Reads {
    Buffer(*mut Effect, usize),
    TextureBuffer(*mut Effect, usize),
    Resource(*mut Effect, usize),
    Sampler(*mut Effect, usize),
}

pub struct Shader {
    pub stage: usize,
    code: Range<usize>,
    /// The stream output declaration, as the effect's text has it.
    pub so: *const u8,
    pub inline: bool,
    pub object: *mut Unk,
    /// Its input signature, in a container of its own.
    pub signature: Vec<u8>,
    reads: Vec<(u32, Reads)>,
}

impl Shader {
    pub fn new(stage: usize, code: Range<usize>, so: *const u8, inline: bool) -> Shader {
        Shader { stage, code, so, inline, object: NULL, signature: Vec::new(), reads: Vec::new() }
    }

    pub fn code<'a>(&self, fx: &'a Effect) -> &'a [u8] {
        &fx.data[self.code.clone()]
    }
}

/// "0:POSITION.xyzw; TEXCOORD1.xy; $SKIP.x": (slot, semantic, its index,
/// first component, components). Semantics are given with their NUL.
fn stream_output(text: &[u8]) -> Option<Vec<(u8, Vec<u8>, u32, u8, u8)>> {
    let mut all = Vec::new();
    for e in text.split(|&c| c == b';') {
        let e = e.trim_ascii();
        if e.is_empty() {
            continue;
        }
        let (slot, e) = match e.iter().position(|&c| c == b':') {
            Some(i) => (core::str::from_utf8(&e[..i]).ok()?.trim().parse::<u8>().ok()?, e[i + 1..].trim_ascii()),
            None => (0, e),
        };
        let (name, mask) = match e.iter().position(|&c| c == b'.') {
            Some(i) => (&e[..i], &e[i + 1..]),
            None => (e, &b"xyzw"[..]),
        };
        let at = |c: u8| b"xyzw".iter().position(|&x| x == c).or(b"rgba".iter().position(|&x| x == c));
        let first = at(*mask.first()?)?;
        // Components in a row.
        if mask.iter().enumerate().any(|(i, &c)| at(c) != Some(first + i)) {
            return None;
        }
        let digits = name.iter().rev().take_while(|c| c.is_ascii_digit()).count();
        let (name, index) = name.split_at(name.len() - digits);
        let index = if digits == 0 { 0 } else { core::str::from_utf8(index).ok()?.parse().ok()? };
        let mut name = name.to_vec();
        name.push(0);
        all.push((slot, name, index, first as u8, mask.len() as u8));
    }
    Some(all)
}

/// The right-hand side of an assignment.
pub enum Value {
    Constant(Vec<(Scalar, u32)>),
    /// A variable, or an element of one.
    Variable(*mut Var, u32),
    /// An array, by another variable.
    Indexed(*mut Var, *mut Var),
}

pub struct Assign {
    pub state: u32,
    pub index: u32,
    pub value: Value,
}

impl Assign {
    /// The variable and the element of it, for one.
    fn variable(&self) -> Option<(&Var, u32)> {
        let (v, i) = match &self.value {
            Value::Constant(_) => return None,
            Value::Variable(v, i) => (*v, *i),
            Value::Indexed(v, by) => {
                let by = unsafe { &**by };
                let x = u32::from_le_bytes(by.bytes()?.get(..4)?.try_into().ok()?);
                (*v, if by.ty().scalar == Scalar::Bool { (x != 0) as u32 } else { convert(x, by.ty().scalar, Scalar::Uint) })
            }
        };
        Some((unsafe { &*v }, i))
    }

    /// The object: its effect and its place there. None: NULL.
    fn object(&self) -> Option<(*mut Effect, usize)> {
        let (v, i) = self.variable()?;
        Some((v.fx, v.slot(i)?))
    }

    /// Its numbers, as `to`.
    fn numbers(&self, to: Scalar) -> [u32; 4] {
        let mut out = [0; 4];
        match &self.value {
            Value::Constant(all) => {
                for (o, &(t, x)) in out.iter_mut().zip(all) {
                    *o = convert(x, t, to);
                }
            }
            _ => {
                if let Some((v, i)) = self.variable() {
                    let t = v.ty();
                    let at = (i * t.stride) as usize * (t.elements != 0) as usize;
                    let words = v.bytes().and_then(|b| b.get(at..)).unwrap_or(&[]).chunks_exact(4);
                    for (o, w) in out.iter_mut().zip(words).take(t.columns as usize) {
                        *o = convert(u32::from_le_bytes(w.try_into().unwrap()), t.scalar, to);
                    }
                }
            }
        }
        // A BOOL in a description is 1.
        if to == Scalar::Bool {
            out = out.map(|v| (v != 0) as u32);
        }
        out
    }
}

/// A state object's description.
#[derive(Clone, PartialEq)]
pub enum Describe {
    /// D3D10_BLEND_DESC1: alpha to coverage, independent, then for each target
    /// enable, source, destination, operation, alpha's three, write mask.
    Blend([u32; 66]),
    DepthStencil([u32; 13]),
    Rasterizer([u32; 10]),
    Sampler([u32; 13]),
}

impl Describe {
    /// The bytes of Direct3D 10's structure.
    pub fn as_direct3d10(&self) -> Vec<u8> {
        let words = |w: &[u32]| w.iter().flat_map(|v| v.to_le_bytes()).collect::<Vec<u8>>();
        match self {
            // One blending for all, on or off for each.
            Describe::Blend(d) => {
                let mut b = words(&d[..1]);
                b.extend((0..8).flat_map(|i| d[2 + 8 * i].to_le_bytes()));
                b.extend(words(&d[3..9]));
                b.extend((0..8).map(|i| d[9 + 8 * i] as u8));
                b
            }
            Describe::DepthStencil(d) => words(d),
            Describe::Rasterizer(d) => words(d),
            Describe::Sampler(d) => words(d),
        }
    }
}

/// A state block: its assignments, and the object they made last.
pub struct Block {
    kind: Kind,
    assigns: Vec<Assign>,
    object: *mut Unk,
    made: Option<Describe>,
}


impl Block {
    pub fn new(kind: Kind, assigns: Vec<Assign>) -> Block {
        Block { kind, assigns, object: NULL, made: None }
    }

    /// The defaults, then the assignments. Effects have defaults of their own
    /// for blending (by alpha) and samplers (point, wrapped, from the first
    /// level), as Wine's have; Effects 11 later took Direct3D's. The states are numbered on
    /// through the kinds, in the order of each description's fields.
    pub fn describe(&self) -> Describe {
        match self.kind {
            Kind::Blend => {
                let mut d = [0u32; 66];
                d[1] = 1;
                for t in d[2..].chunks_exact_mut(8) {
                    t.copy_from_slice(&[0, 5, 6, 1, 5, 6, 1, 0xF]);
                }
                for a in &self.assigns {
                    let t = a.index.min(7) as usize;
                    match a.state {
                        36 => d[0] = a.numbers(Scalar::Bool)[0],
                        37 => d[2 + 8 * t] = a.numbers(Scalar::Bool)[0],
                        // fx_4_0 has one for all targets (index 0).
                        38..=43 => {
                            let v = a.numbers(Scalar::Uint)[0];
                            let field = 3 + (a.state - 38) as usize;
                            if !self.per_target() {
                                (0..8).for_each(|t| d[field + 8 * t] = v);
                            } else {
                                d[field + 8 * t] = v;
                            }
                        }
                        44 => d[9 + 8 * t] = a.numbers(Scalar::Uint)[0],
                        _ => {}
                    }
                }
                Describe::Blend(d)
            }
            Kind::DepthStencil => {
                let mut d = [1, 1, 2, 0, 0xFFFF, 1, 1, 1, 8, 1, 1, 1, 8];
                for a in &self.assigns {
                    match a.state {
                        22 => d[0] = a.numbers(Scalar::Bool)[0],
                        23 | 24 => d[a.state as usize - 22] = a.numbers(Scalar::Uint)[0],
                        25 => d[3] = a.numbers(Scalar::Bool)[0],
                        26 => d[4] = d[4] & 0xFF00 | a.numbers(Scalar::Uint)[0] & 0xFF,
                        27 => d[4] = d[4] & 0x00FF | (a.numbers(Scalar::Uint)[0] & 0xFF) << 8,
                        28..=35 => d[a.state as usize - 23] = a.numbers(Scalar::Uint)[0],
                        _ => {}
                    }
                }
                Describe::DepthStencil(d)
            }
            Kind::Rasterizer => {
                let mut d = [3, 3, 0, 0, 0, 0, 1, 0, 0, 0];
                for a in &self.assigns {
                    let to = match a.state {
                        12 | 13 | 15 => Scalar::Int,
                        16 | 17 => Scalar::Float,
                        14 | 18..=21 => Scalar::Bool,
                        _ => continue,
                    };
                    d[a.state as usize - 12] = a.numbers(to)[0];
                }
                Describe::Rasterizer(d)
            }
            _ => {
                let mut d = [0, 1, 1, 1, 0, 16, 1, 0, 0, 0, 0, 0, f32::MAX.to_bits()];
                for a in &self.assigns {
                    match a.state {
                        45..=48 | 50 | 51 => d[a.state as usize - 45] = a.numbers(Scalar::Uint)[0],
                        49 => d[4] = a.numbers(Scalar::Float)[0],
                        52 => d[7..11].copy_from_slice(&a.numbers(Scalar::Float)),
                        53 | 54 => d[a.state as usize - 42] = a.numbers(Scalar::Float)[0],
                        _ => {}
                    }
                }
                Describe::Sampler(d)
            }
        }
    }

    /// Does the block say something for a target other than the first?
    /// (fx_4_1's compiler writes all eight out.)
    fn per_target(&self) -> bool {
        self.assigns.iter().any(|a| (38..=43).contains(&a.state) && a.index != 0)
    }

    /// Does it take anything from a variable?
    fn varies(&self) -> bool {
        self.assigns.iter().any(|a| !matches!(a.value, Value::Constant(_)))
    }

    /// The object, made (again) if what it's described as changed.
    unsafe fn object(&mut self, dev: *mut Unk) -> Result<*mut Unk, HResult> {
        if self.made.is_some() && !self.varies() {
            return Ok(self.object);
        }
        let d = self.describe();
        if self.made.as_ref() == Some(&d) {
            return Ok(self.object);
        }
        let mut o = NULL;
        type Create = unsafe extern "system" fn(*mut Unk, *const u8, *mut *mut Unk) -> i32;
        let r = unsafe {
            match &d {
                Describe::Blend(b) if self.per_target() => {
                    // Direct3D 10.1's: different blending for each target.
                    let Some(one) = query(dev, &IID_ID3D10DEVICE1) else { return Err(E_FAIL) };
                    let r = method::<Create>(one, 99)(one, b.as_ptr() as *const u8, &mut o);
                    release(one);
                    r
                }
                _ => {
                    let at = match d {
                        Describe::Blend(_) => 83,
                        Describe::DepthStencil(_) => 84,
                        Describe::Rasterizer(_) => 85,
                        Describe::Sampler(_) => 86,
                    };
                    let mut b = d.as_direct3d10();
                    // As whole words, however long the masks at the end are.
                    b.resize(b.len().next_multiple_of(4), 0);
                    let words: Vec<u32> = b.chunks_exact(4).map(|w| u32::from_le_bytes(w.try_into().unwrap())).collect();
                    method::<Create>(dev, at)(dev, words.as_ptr() as *const u8, &mut o)
                }
            }
        };
        if r < 0 {
            return Err(r);
        }
        unsafe { release(core::mem::replace(&mut self.object, o)) };
        self.made = Some(d);
        Ok(o)
    }
}

#[repr(C)]
pub struct Pass {
    vtbl: *const *const (),
    fx: *mut Effect,
    name: *const u8,
    annotations: Vec<*mut Var>,
    assigns: Vec<Assign>,
}

impl Pass {
    pub fn new(fx: *mut Effect, name: *const u8, annotations: Vec<*mut Var>, assigns: Vec<Assign>) -> Pass {
        Pass { vtbl: PASS.0.as_ptr(), fx, name, annotations, assigns }
    }
}

#[repr(C)]
pub struct Technique {
    vtbl: *const *const (),
    fx: *mut Effect,
    name: *const u8,
    annotations: Vec<*mut Var>,
    passes: Vec<Box<Pass>>,
}

impl Technique {
    pub fn new(fx: *mut Effect, name: *const u8, annotations: Vec<*mut Var>, passes: Vec<Box<Pass>>) -> Technique {
        Technique { vtbl: TECHNIQUE.0.as_ptr(), fx, name, annotations, passes }
    }
}

struct Absent<T>(T);
unsafe impl<T> Sync for Absent<T> {}
static NO_PASS: Absent<Pass> =
    Absent(Pass { vtbl: PASS.0.as_ptr(), fx: core::ptr::null_mut(), name: core::ptr::null(), annotations: Vec::new(), assigns: Vec::new() });
static NO_TECHNIQUE: Absent<Technique> = Absent(Technique {
    vtbl: TECHNIQUE.0.as_ptr(),
    fx: core::ptr::null_mut(),
    name: core::ptr::null(),
    annotations: Vec::new(),
    passes: Vec::new(),
});

#[repr(C)]
pub struct Effect {
    vtbl: *const *const (),
    refs: AtomicU32,
    dev: *mut Unk,
    /// The pool whose variables it shares (held).
    pub pool: *mut Effect,
    /// It is a pool itself.
    pub pooled: bool,
    /// The file's loose data: names and code are used from here.
    pub data: Vec<u8>,
    /// Types: by their place in the file, and made here.
    pub types: Vec<(u32, Box<Type>)>,
    made_types: Vec<Box<Type>>,
    /// The variables a program finds by number, and all there are.
    pub vars: Vec<*mut Var>,
    all: Vec<*mut Var>,
    pub cbs: Vec<Box<Cb>>,
    pub strings: Vec<*const u8>,
    /// Annotations' numbers.
    pub defaults: Vec<Box<[u8]>>,
    pub views: Vec<*mut Unk>,
    pub shaders: Vec<Shader>,
    pub blocks: Vec<Block>,
    pub techniques: Vec<Box<Technique>>,
    /// What it takes from the pool: constant buffers, variables.
    pub shared: [u32; 2],
    optimized: bool,
}

impl Effect {
    /// Keep a variable for as long as the effect.
    pub fn keep(&mut self, v: Var) -> *mut Var {
        let v = Box::into_raw(Box::new(v));
        self.all.push(v);
        v
    }

    pub fn own_type(&mut self, t: Type) -> *mut Type {
        self.made_types.push(Box::new(t));
        &mut **self.made_types.last_mut().unwrap()
    }

    /// The type of a shader without a name.
    pub fn shader_type(&mut self, object: u32, svt: u32) -> *const Type {
        let mut t = Type::new(core::ptr::null());
        (t.kind, t.object, t.svc, t.svt) = (Kind::Shader, object, 4, svt);
        self.own_type(t)
    }

    /// The variable called `name`, here or in the pool.
    pub fn find(&self, name: &[u8]) -> Option<*mut Var> {
        let v = self.vars.iter().copied().find(|&v| unsafe { cstr((*v).name) } == name);
        v.or_else(|| unsafe { self.pool.as_ref() }?.find(name))
    }

    fn find_buffer(&mut self, name: &[u8]) -> Option<(*mut Effect, usize)> {
        if let Some(i) = self.cbs.iter().position(|c| unsafe { cstr((*c.var).name) } == name) {
            return Some((self, i));
        }
        unsafe { self.pool.as_mut() }?.find_buffer(name)
    }

    /// The state object of block `i`.
    pub fn state_object(&mut self, i: usize) -> Result<*mut Unk, HResult> {
        let dev = self.dev;
        unsafe { self.blocks[i].object(dev) }
    }

    /// What shader `i` reads, by the names in its bindings.
    fn resolve(&mut self, i: usize) -> Option<Vec<(u32, Reads)>> {
        let mut reads = Vec::new();
        // Its code, apart from `self` (it never moves).
        let code: &[u8] = unsafe { &*(self.shaders[i].code(self) as *const [u8]) };
        for (name, kind, slot, count) in dxbc::bindings(code)? {
            match kind {
                dxbc::CBUFFER | dxbc::TBUFFER => {
                    let (fx, at) = self.find_buffer(name)?;
                    reads.push((slot, if kind == dxbc::CBUFFER { Reads::Buffer(fx, at) } else { Reads::TextureBuffer(fx, at) }));
                }
                _ => {
                    // An array's element is "name[i]" by itself.
                    let (name, first) = match name.iter().position(|&c| c == b'[') {
                        Some(b) => (&name[..b], core::str::from_utf8(name[b + 1..].strip_suffix(b"]")?).ok()?.parse::<u32>().ok()?),
                        None => (name, 0),
                    };
                    let v = unsafe { &*self.find(name)? };
                    for k in 0..count.min(128) {
                        let at = v.slot(first.checked_add(k)?)?;
                        reads.push((
                            slot + k,
                            match (kind, v.ty().kind) {
                                (dxbc::TEXTURE, Kind::Resource) => Reads::Resource(v.fx, at),
                                (dxbc::SAMPLER, Kind::Sampler) => Reads::Sampler(v.fx, at),
                                _ => return None,
                            },
                        ));
                    }
                }
            }
        }
        Some(reads)
    }

    /// Make the device's objects.
    unsafe fn make(&mut self) -> HResult {
        let dev = self.dev;
        for cb in &mut self.cbs {
            let r = unsafe { cb.make(dev) };
            if r < 0 {
                return r;
            }
        }
        for i in 0..self.shaders.len() {
            if self.shaders[i].code.is_empty() {
                continue;
            }
            let Some(reads) = self.resolve(i) else { return E_FAIL };
            let code = self.shaders[i].code(self);
            let signature = dxbc::extract(code, &[b"ISGN"]).unwrap_or_default();
            let mut o = NULL;
            let r = unsafe { make_shader(dev, &self.shaders[i], code, &mut o) };
            let s = &mut self.shaders[i];
            (s.reads, s.signature, s.object) = (reads, signature, o);
            if r < 0 {
                return r;
            }
        }
        for b in &mut self.blocks {
            if let Err(e) = unsafe { b.object(dev) } {
                return e;
            }
        }
        S_OK
    }

    /// Set shader `i` of `fx` (or none) on its stage, with what it reads.
    unsafe fn set_shader(dev: *mut Unk, stage: usize, shader: Option<(*mut Effect, usize)>) -> HResult {
        type Set = unsafe extern "system" fn(*mut Unk, u32, u32, *const *mut Unk);
        let mut object = NULL;
        if let Some((fx, i)) = shader {
            let s = unsafe { &(&(*fx).shaders)[i] };
            object = s.object;
            for (slot, r) in &s.reads {
                let (at, o) = unsafe {
                    match *r {
                        Reads::Buffer(fx, i) => {
                            let cb = &mut (&mut (*fx).cbs)[i];
                            cb.update(dev);
                            (SET_BUFFERS[stage], cb.buffer)
                        }
                        Reads::TextureBuffer(fx, i) => {
                            let cb = &mut (&mut (*fx).cbs)[i];
                            cb.update(dev);
                            (SET_RESOURCES[stage], cb.view)
                        }
                        Reads::Resource(fx, i) => (SET_RESOURCES[stage], (&(*fx).views)[i]),
                        Reads::Sampler(fx, i) => match (*fx).state_object(i) {
                            Ok(o) => (SET_SAMPLERS[stage], o),
                            Err(e) => return e,
                        },
                    }
                };
                unsafe { method::<Set>(dev, at)(dev, *slot, 1, &o) };
            }
        }
        unsafe { method::<unsafe extern "system" fn(*mut Unk, *mut Unk)>(dev, SET_SHADER[stage])(dev, object) };
        S_OK
    }
}

unsafe fn make_shader(dev: *mut Unk, s: &Shader, code: &[u8], out: *mut *mut Unk) -> HResult {
    type Create = unsafe extern "system" fn(*mut Unk, *const u8, usize, *mut *mut Unk) -> i32;
    if s.so.is_null() {
        let at = [79, 80, 82][s.stage];
        return unsafe { method::<Create>(dev, at)(dev, code.as_ptr(), code.len(), out) };
    }
    /// D3D10_SO_DECLARATION_ENTRY.
    #[repr(C)]
    struct Entry(*const u8, u32, u8, u8, u8);
    let Some(d) = stream_output(unsafe { cstr(s.so) }) else { return E_FAIL };
    let entries: Vec<Entry> = d
        .iter()
        // "$SKIP" leaves room.
        .map(|e| Entry(if e.1 == b"$SKIP\0" { core::ptr::null() } else { e.1.as_ptr() }, e.2, e.3, e.4, e.0))
        .collect();
    let stride = d.iter().map(|e| e.4 as u32 * 4).sum();
    type CreateSo = unsafe extern "system" fn(*mut Unk, *const u8, usize, *const Entry, u32, u32, *mut *mut Unk) -> i32;
    unsafe { method::<CreateSo>(dev, 81)(dev, code.as_ptr(), code.len(), entries.as_ptr(), entries.len() as u32, stride, out) }
}

impl Drop for Effect {
    fn drop(&mut self) {
        unsafe {
            for v in self.views.drain(..) {
                release(v);
            }
            for s in &self.shaders {
                release(s.object);
            }
            for b in &self.blocks {
                release(b.object);
            }
            for c in &self.cbs {
                release(c.view);
                release(c.buffer);
            }
            for v in self.all.drain(..) {
                drop_var(v);
            }
            if !self.pool.is_null() {
                Effect_Release(self.pool);
            }
            release(self.dev);
        }
    }
}

/// An effect from a compiled one.
unsafe fn create(data: *const u8, len: usize, dev: *mut Unk, pool: *mut Effect, pooled: bool) -> Result<*mut Effect, HResult> {
    if data.is_null() || dev.is_null() {
        return Err(E_INVALIDARG);
    }
    unsafe {
        add_ref(dev);
        if !pool.is_null() {
            Effect_AddRef(pool);
        }
    }
    let mut fx = Box::new(Effect {
        vtbl: EFFECT.0.as_ptr(),
        refs: AtomicU32::new(1),
        dev,
        pool,
        pooled,
        data: Vec::new(),
        types: Vec::new(),
        made_types: Vec::new(),
        vars: Vec::new(),
        all: Vec::new(),
        cbs: Vec::new(),
        strings: Vec::new(),
        defaults: Vec::new(),
        views: Vec::new(),
        shaders: Vec::new(),
        blocks: Vec::new(),
        techniques: Vec::new(),
        shared: [0; 2],
        optimized: false,
    });
    match load::load(&mut fx, unsafe { core::slice::from_raw_parts(data, len) }) {
        Ok(()) => {}
        Err(Bad::Data) => return Err(E_FAIL),
        Err(Bad::NoPool) => return Err(E_FAIL),
        Err(Bad::Expression) => {
            crate::tools::note(c"d3d10: this effect's states depend on expressions, which aren't done\n");
            return Err(E_NOTIMPL);
        }
    }
    let r = unsafe { fx.make() };
    if r < 0 { Err(r) } else { Ok(Box::into_raw(fx)) }
}

#[no_mangle]
pub unsafe extern "system" fn D3D10CreateEffectFromMemory(data: *const u8, len: usize, _flags: u32, dev: *mut Unk, pool: *mut Pool, out: *mut *mut Effect) -> HResult {
    if out.is_null() {
        return E_INVALIDARG;
    }
    unsafe { *out = core::ptr::null_mut() };
    let pool = if pool.is_null() { core::ptr::null_mut() } else { unsafe { (*pool).effect } };
    match unsafe { create(data, len, dev, pool, false) } {
        Ok(fx) => {
            unsafe { *out = fx };
            S_OK
        }
        Err(e) => e,
    }
}

#[no_mangle]
pub unsafe extern "system" fn D3D10CreateEffectPoolFromMemory(data: *const u8, len: usize, _flags: u32, dev: *mut Unk, out: *mut *mut Pool) -> HResult {
    if out.is_null() {
        return E_INVALIDARG;
    }
    unsafe { *out = core::ptr::null_mut() };
    match unsafe { create(data, len, dev, core::ptr::null_mut(), true) } {
        Ok(effect) => {
            unsafe { *out = Box::into_raw(Box::new(Pool { vtbl: POOL.0.as_ptr(), refs: AtomicU32::new(1), effect })) };
            S_OK
        }
        Err(e) => e,
    }
}

// -----| ID3D10Effect |-----

static EFFECT: Vtbl<16> = Vtbl([
    Effect_QueryInterface as *const (),
    Effect_AddRef as *const (),
    Effect_Release as *const (),
    Effect_IsValid as *const (),
    Effect_IsPool as *const (),
    Effect_GetDevice as *const (),
    Effect_GetDesc as *const (),
    Effect_GetConstantBufferByIndex as *const (),
    Effect_GetConstantBufferByName as *const (),
    Effect_GetVariableByIndex as *const (),
    Effect_GetVariableByName as *const (),
    Effect_GetVariableBySemantic as *const (),
    Effect_GetTechniqueByIndex as *const (),
    Effect_GetTechniqueByName as *const (),
    Effect_Optimize as *const (),
    Effect_IsOptimized as *const (),
]);

fn fx<'a>(this: *mut Effect) -> &'a mut Effect {
    unsafe { &mut *this }
}

unsafe extern "system" fn Effect_QueryInterface(this: *mut Effect, iid: *const Guid, out: *mut *mut Effect) -> HResult {
    if iid.is_null() || out.is_null() {
        return E_INVALIDARG;
    }
    let ok = matches!(unsafe { *iid }, i if i == IID_IUNKNOWN || i == IID_ID3D10EFFECT);
    unsafe {
        *out = if ok { this } else { core::ptr::null_mut() };
        if ok {
            Effect_AddRef(this);
        }
    }
    if ok { S_OK } else { E_NOINTERFACE }
}

unsafe extern "system" fn Effect_AddRef(this: *mut Effect) -> u32 {
    fx(this).refs.fetch_add(1, Ordering::AcqRel) + 1
}

unsafe extern "system" fn Effect_Release(this: *mut Effect) -> u32 {
    let n = fx(this).refs.fetch_sub(1, Ordering::AcqRel) - 1;
    if n == 0 {
        drop(unsafe { Box::from_raw(this) });
    }
    n
}

unsafe extern "system" fn Effect_IsValid(_this: *mut Effect) -> i32 {
    1
}

unsafe extern "system" fn Effect_IsPool(this: *mut Effect) -> i32 {
    fx(this).pooled as i32
}

unsafe extern "system" fn Effect_GetDevice(this: *mut Effect, out: *mut *mut Unk) -> HResult {
    unsafe { give(out, fx(this).dev) }
}

/// D3D10_EFFECT_DESC: a child, constant buffers, shared ones, variables,
/// shared ones, techniques.
unsafe extern "system" fn Effect_GetDesc(this: *mut Effect, out: *mut [u32; 6]) -> HResult {
    if out.is_null() {
        return E_INVALIDARG;
    }
    let f = fx(this);
    let child = !f.pool.is_null();
    unsafe { *out = [child as u32, f.cbs.len() as u32, f.shared[0], f.vars.len() as u32, f.shared[1], f.techniques.len() as u32] };
    S_OK
}

/// The pool's variables come after the effect's own.
fn everything(f: &Effect) -> Vec<*mut Var> {
    let mut all = f.vars.clone();
    if let Some(p) = unsafe { f.pool.as_ref() } {
        all.extend(&p.vars);
    }
    all
}

unsafe fn buffers(f: &Effect) -> Vec<*mut Var> {
    let mut all: Vec<*mut Var> = f.cbs.iter().map(|c| c.var).collect();
    if let Some(p) = unsafe { f.pool.as_ref() } {
        all.extend(p.cbs.iter().map(|c| c.var));
    }
    all
}

/// The interface for constant buffers that aren't there has more methods.
fn or_no_buffer(v: *mut Var) -> *mut Var {
    if v == missing(Kind::Struct) { missing(Kind::ConstantBuffer) } else { v }
}

unsafe extern "system" fn Effect_GetConstantBufferByIndex(this: *mut Effect, i: u32) -> *mut Var {
    or_no_buffer(by_index(&unsafe { buffers(fx(this)) }, i))
}

unsafe extern "system" fn Effect_GetConstantBufferByName(this: *mut Effect, name: *const u8) -> *mut Var {
    or_no_buffer(unsafe { by_name(&buffers(fx(this)), name) })
}

unsafe extern "system" fn Effect_GetVariableByIndex(this: *mut Effect, i: u32) -> *mut Var {
    by_index(&everything(fx(this)), i)
}

unsafe extern "system" fn Effect_GetVariableByName(this: *mut Effect, name: *const u8) -> *mut Var {
    unsafe { by_name(&everything(fx(this)), name) }
}

unsafe extern "system" fn Effect_GetVariableBySemantic(this: *mut Effect, s: *const u8) -> *mut Var {
    unsafe { by_semantic(&everything(fx(this)), s) }
}

unsafe extern "system" fn Effect_GetTechniqueByIndex(this: *mut Effect, i: u32) -> *const Technique {
    fx(this).techniques.get(i as usize).map_or(&NO_TECHNIQUE.0, |t| &**t)
}

unsafe extern "system" fn Effect_GetTechniqueByName(this: *mut Effect, name: *const u8) -> *const Technique {
    let found = fx(this).techniques.iter().find(|t| !name.is_null() && !t.name.is_null() && unsafe { cstr(t.name) == cstr(name) });
    found.map_or(&NO_TECHNIQUE.0, |t| &**t)
}

/// On Windows this frees what only reflection needs. Here that's in use, so
/// it stays, and only IsOptimized tells.
unsafe extern "system" fn Effect_Optimize(this: *mut Effect) -> HResult {
    fx(this).optimized = true;
    S_OK
}

unsafe extern "system" fn Effect_IsOptimized(this: *mut Effect) -> i32 {
    fx(this).optimized as i32
}

// -----| ID3D10EffectPool |-----

#[repr(C)]
pub struct Pool {
    vtbl: *const *const (),
    refs: AtomicU32,
    /// Held.
    effect: *mut Effect,
}

static POOL: Vtbl<4> = Vtbl([
    Pool_QueryInterface as *const (),
    Pool_AddRef as *const (),
    Pool_Release as *const (),
    Pool_AsEffect as *const (),
]);

unsafe extern "system" fn Pool_QueryInterface(this: *mut Pool, iid: *const Guid, out: *mut *mut Pool) -> HResult {
    if iid.is_null() || out.is_null() {
        return E_INVALIDARG;
    }
    let ok = matches!(unsafe { *iid }, i if i == IID_IUNKNOWN || i == IID_ID3D10EFFECTPOOL);
    unsafe {
        *out = if ok { this } else { core::ptr::null_mut() };
        if ok {
            Pool_AddRef(this);
        }
    }
    if ok { S_OK } else { E_NOINTERFACE }
}

unsafe extern "system" fn Pool_AddRef(this: *mut Pool) -> u32 {
    unsafe { &*this }.refs.fetch_add(1, Ordering::AcqRel) + 1
}

unsafe extern "system" fn Pool_Release(this: *mut Pool) -> u32 {
    let n = unsafe { &*this }.refs.fetch_sub(1, Ordering::AcqRel) - 1;
    if n == 0 {
        let p = unsafe { Box::from_raw(this) };
        unsafe { Effect_Release(p.effect) };
    }
    n
}

/// Not a new reference.
unsafe extern "system" fn Pool_AsEffect(this: *mut Pool) -> *mut Effect {
    unsafe { (*this).effect }
}

// -----| ID3D10EffectTechnique |-----

static TECHNIQUE: Vtbl<7> = Vtbl([
    Technique_IsValid as *const (),
    Technique_GetDesc as *const (),
    Technique_GetAnnotationByIndex as *const (),
    Technique_GetAnnotationByName as *const (),
    Technique_GetPassByIndex as *const (),
    Technique_GetPassByName as *const (),
    Technique_ComputeStateBlockMask as *const (),
]);

unsafe extern "system" fn Technique_IsValid(this: *const Technique) -> i32 {
    !unsafe { &*this }.fx.is_null() as i32
}

/// D3D10_TECHNIQUE_DESC.
#[repr(C)]
struct TechniqueDesc {
    name: *const u8,
    passes: u32,
    annotations: u32,
}

unsafe extern "system" fn Technique_GetDesc(this: *const Technique, out: *mut TechniqueDesc) -> HResult {
    let t = unsafe { &*this };
    if out.is_null() {
        return E_INVALIDARG;
    }
    if t.fx.is_null() {
        return E_FAIL;
    }
    unsafe { *out = TechniqueDesc { name: t.name, passes: t.passes.len() as u32, annotations: t.annotations.len() as u32 } };
    S_OK
}

unsafe extern "system" fn Technique_GetAnnotationByIndex(this: *const Technique, i: u32) -> *mut Var {
    by_index(&unsafe { &*this }.annotations, i)
}

unsafe extern "system" fn Technique_GetAnnotationByName(this: *const Technique, name: *const u8) -> *mut Var {
    unsafe { by_name(&(*this).annotations, name) }
}

unsafe extern "system" fn Technique_GetPassByIndex(this: *const Technique, i: u32) -> *const Pass {
    unsafe { &*this }.passes.get(i as usize).map_or(&NO_PASS.0, |p| &**p)
}

unsafe extern "system" fn Technique_GetPassByName(this: *const Technique, name: *const u8) -> *const Pass {
    let found = unsafe { &*this }.passes.iter().find(|p| !name.is_null() && !p.name.is_null() && unsafe { cstr(p.name) == cstr(name) });
    found.map_or(&NO_PASS.0, |p| &**p)
}

unsafe extern "system" fn Technique_ComputeStateBlockMask(this: *const Technique, out: *mut Mask) -> HResult {
    let t = unsafe { &*this };
    if out.is_null() {
        return E_INVALIDARG;
    }
    if t.fx.is_null() {
        return E_FAIL;
    }
    let mut m = Mask::NONE;
    for p in &t.passes {
        p.touches(&mut m);
    }
    unsafe { *out = m };
    S_OK
}

// -----| ID3D10EffectPass |-----

static PASS: Vtbl<9> = Vtbl([
    Pass_IsValid as *const (),
    Pass_GetDesc as *const (),
    Pass_GetVertexShaderDesc as *const (),
    Pass_GetGeometryShaderDesc as *const (),
    Pass_GetPixelShaderDesc as *const (),
    Pass_GetAnnotationByIndex as *const (),
    Pass_GetAnnotationByName as *const (),
    Pass_Apply as *const (),
    Pass_ComputeStateBlockMask as *const (),
]);

// Pass states, as the file numbers them.
const S_RASTERIZER: u32 = 0;
const S_DEPTH_STENCIL: u32 = 1;
const S_BLEND: u32 = 2;
const S_RENDER_TARGET: u32 = 3;
const S_DEPTH_STENCIL_VIEW: u32 = 4;
const S_GENERATE_MIPS: u32 = 5;
const S_STENCIL_REF: u32 = 9;
const S_BLEND_FACTOR: u32 = 10;
const S_SAMPLE_MASK: u32 = 11;
/// The state that sets each stage's shader.
const S_SHADER: [u32; 3] = [6, 8, 7];

impl Pass {
    fn assign(&self, state: u32) -> Option<&Assign> {
        self.assigns.iter().find(|a| a.state == state)
    }

    fn stencil_ref(&self) -> u32 {
        self.assign(S_STENCIL_REF).map_or(0, |a| a.numbers(Scalar::Uint)[0])
    }

    /// 0 if the pass doesn't say (SetBlendState, which uses it, always does).
    fn sample_mask(&self) -> u32 {
        self.assign(S_SAMPLE_MASK).map_or(0, |a| a.numbers(Scalar::Uint)[0])
    }

    fn blend_factor(&self) -> [f32; 4] {
        self.assign(S_BLEND_FACTOR).map_or([0.0; 4], |a| a.numbers(Scalar::Float).map(f32::from_bits))
    }

    /// The shader the pass sets for `stage` (None: NULL, or nothing said).
    fn shader(&self, stage: usize) -> Option<(*mut Effect, usize)> {
        self.assign(S_SHADER[stage])?.object()
    }

    /// What setting the pass changes.
    fn touches(&self, m: &mut Mask) {
        for (stage, &state) in S_SHADER.iter().enumerate() {
            let Some(a) = self.assign(state) else { continue };
            m.set(shader_state(stage, 0), 0, true);
            let Some((fx, i)) = a.object() else { continue };
            for (slot, r) in unsafe { &(&(*fx).shaders)[i].reads } {
                let what = match r {
                    Reads::Sampler(..) => 1,
                    Reads::Resource(..) | Reads::TextureBuffer(..) => 2,
                    Reads::Buffer(..) => 3,
                };
                m.set(shader_state(stage, what), *slot, true);
            }
        }
        for (state, what) in [
            (S_RASTERIZER, RASTERIZER_STATE),
            (S_DEPTH_STENCIL, DEPTH_STENCIL_STATE),
            (S_BLEND, BLEND_STATE),
            (S_RENDER_TARGET, RENDER_TARGETS),
            (S_DEPTH_STENCIL_VIEW, RENDER_TARGETS),
        ] {
            if self.assign(state).is_some() {
                m.set(what, 0, true);
            }
        }
    }
}

unsafe extern "system" fn Pass_IsValid(this: *const Pass) -> i32 {
    !unsafe { &*this }.fx.is_null() as i32
}

/// D3D10_PASS_DESC.
#[repr(C)]
struct PassDesc {
    name: *const u8,
    annotations: u32,
    signature: *const u8,
    signature_len: usize,
    stencil_ref: u32,
    sample_mask: u32,
    blend_factor: [f32; 4],
}

unsafe extern "system" fn Pass_GetDesc(this: *const Pass, out: *mut PassDesc) -> HResult {
    let p = unsafe { &*this };
    if out.is_null() {
        return E_INVALIDARG;
    }
    if p.fx.is_null() {
        return E_FAIL;
    }
    // The vertex shader's inputs, or without one the geometry shader's.
    let first = p.shader(VS).or_else(|| p.shader(GS));
    let sig: &[u8] = match first {
        Some((fx, i)) => unsafe { &(&(*fx).shaders)[i].signature },
        None => &[],
    };
    unsafe {
        *out = PassDesc {
            name: p.name,
            annotations: p.annotations.len() as u32,
            signature: if sig.is_empty() { core::ptr::null() } else { sig.as_ptr() },
            signature_len: sig.len(),
            stencil_ref: p.stencil_ref(),
            sample_mask: p.sample_mask(),
            blend_factor: p.blend_factor(),
        }
    };
    S_OK
}

/// D3D10_PASS_SHADER_DESC.
#[repr(C)]
struct PassShaderDesc {
    var: *const Var,
    index: u32,
}

unsafe fn shader_desc(this: *const Pass, out: *mut PassShaderDesc, stage: usize) -> HResult {
    let p = unsafe { &*this };
    if out.is_null() {
        return E_INVALIDARG;
    }
    if p.fx.is_null() {
        return E_FAIL;
    }
    let (var, index) = match p.assign(S_SHADER[stage]).and_then(|a| a.variable()) {
        Some((v, i)) => (v as *const Var, i),
        None => (missing(Kind::Shader) as *const Var, 0),
    };
    unsafe { *out = PassShaderDesc { var, index } };
    S_OK
}

unsafe extern "system" fn Pass_GetVertexShaderDesc(this: *const Pass, out: *mut PassShaderDesc) -> HResult {
    unsafe { shader_desc(this, out, VS) }
}

unsafe extern "system" fn Pass_GetGeometryShaderDesc(this: *const Pass, out: *mut PassShaderDesc) -> HResult {
    unsafe { shader_desc(this, out, GS) }
}

unsafe extern "system" fn Pass_GetPixelShaderDesc(this: *const Pass, out: *mut PassShaderDesc) -> HResult {
    unsafe { shader_desc(this, out, PS) }
}

unsafe extern "system" fn Pass_GetAnnotationByIndex(this: *const Pass, i: u32) -> *mut Var {
    by_index(&unsafe { &*this }.annotations, i)
}

unsafe extern "system" fn Pass_GetAnnotationByName(this: *const Pass, name: *const u8) -> *mut Var {
    unsafe { by_name(&(*this).annotations, name) }
}

/// The states the pass names, on the device; the others stay.
unsafe extern "system" fn Pass_Apply(this: *const Pass, _flags: u32) -> HResult {
    let p = unsafe { &*this };
    if p.fx.is_null() {
        return E_FAIL;
    }
    let dev = unsafe { (*p.fx).dev };
    // A state object (NULL: Direct3D's default state).
    let object = |a: &Assign| match a.object() {
        Some((fx, i)) => unsafe { (*fx).state_object(i) },
        None => Ok(NULL),
    };
    let view = |a: &Assign| a.object().map_or(NULL, |(fx, i)| unsafe { (&(*fx).views)[i] });
    // Render targets first: a shader may read what was one until now.
    let (rtv, dsv) = (p.assign(S_RENDER_TARGET), p.assign(S_DEPTH_STENCIL_VIEW));
    if rtv.is_some() || dsv.is_some() {
        let mut views = [NULL; 8];
        let mut n = 0;
        for a in p.assigns.iter().filter(|a| a.state == S_RENDER_TARGET && a.index < 8) {
            views[a.index as usize] = view(a);
            n = n.max(a.index + 1);
        }
        let f: unsafe extern "system" fn(*mut Unk, u32, *const *mut Unk, *mut Unk) = unsafe { method(dev, 24) };
        unsafe { f(dev, n, views.as_ptr(), dsv.map_or(NULL, view)) };
    }
    if let Some(a) = p.assign(S_BLEND) {
        let o = match object(a) {
            Ok(o) => o,
            Err(e) => return e,
        };
        let f: unsafe extern "system" fn(*mut Unk, *mut Unk, *const [f32; 4], u32) = unsafe { method(dev, 25) };
        unsafe { f(dev, o, &p.blend_factor(), p.sample_mask()) };
    }
    if let Some(a) = p.assign(S_DEPTH_STENCIL) {
        let o = match object(a) {
            Ok(o) => o,
            Err(e) => return e,
        };
        let f: unsafe extern "system" fn(*mut Unk, *mut Unk, u32) = unsafe { method(dev, 26) };
        unsafe { f(dev, o, p.stencil_ref()) };
    }
    if let Some(a) = p.assign(S_RASTERIZER) {
        let o = match object(a) {
            Ok(o) => o,
            Err(e) => return e,
        };
        let f: unsafe extern "system" fn(*mut Unk, *mut Unk) = unsafe { method(dev, 29) };
        unsafe { f(dev, o) };
    }
    for a in p.assigns.iter().filter(|a| a.state == S_GENERATE_MIPS) {
        let v = view(a);
        if !v.is_null() {
            let f: unsafe extern "system" fn(*mut Unk, *mut Unk) = unsafe { method(dev, 37) };
            unsafe { f(dev, v) };
        }
    }
    for (stage, &state) in S_SHADER.iter().enumerate() {
        if let Some(a) = p.assign(state) {
            let r = unsafe { Effect::set_shader(dev, stage, a.object()) };
            if r < 0 {
                return r;
            }
        }
    }
    S_OK
}

unsafe extern "system" fn Pass_ComputeStateBlockMask(this: *const Pass, out: *mut Mask) -> HResult {
    let p = unsafe { &*this };
    if out.is_null() {
        return E_INVALIDARG;
    }
    if p.fx.is_null() {
        return E_FAIL;
    }
    let mut m = Mask::NONE;
    p.touches(&mut m);
    unsafe { *out = m };
    S_OK
}
