//! Compiled effects, fx_4_0 and fx_4_1: an "FX10" part in a DXBC container.
//! A header of counts, then a block of loose data (names, types, defaults,
//! shaders) others point into, then the constant buffers with their
//! variables, the objects, and the techniques with their passes.
//!
//! Every offset is checked: a damaged file is refused, not followed.

use alloc::boxed::Box;
use alloc::vec::Vec;

use crate::com::*;
use crate::dxbc::{self, u32_at};
use crate::effect::*;
use crate::var::*;

/// The file is damaged, or holds what isn't done.
pub enum Bad {
    Data,
    Expression,
    /// A child effect, without its pool.
    NoPool,
}

type Res<T> = Result<T, Bad>;

fn ok<T>(o: Option<T>) -> Res<T> {
    o.ok_or(Bad::Data)
}

/// The header's words.
struct Header([u32; 19]);

struct Reader<'a> {
    fx: *mut Effect,
    /// The loose data (the effect's own copy).
    loose: &'a [u8],
    b: &'a [u8],
    at: usize,
}

const TAG_4_0: u32 = 0xFEFF_1001;
const TAG_4_1: u32 = 0xFEFF_1011;

// Object types, as the file numbers them.
const OT_STRING: u32 = 1;
const OT_BLEND: u32 = 2;
const OT_DEPTH_STENCIL: u32 = 3;
const OT_RASTERIZER: u32 = 4;
const OT_PIXEL_SHADER: u32 = 5;
const OT_VERTEX_SHADER: u32 = 6;
const OT_GEOMETRY_SHADER: u32 = 7;
const OT_GEOMETRY_SHADER_SO: u32 = 8;
const OT_TEXTURE: u32 = 9;
const OT_TEXTURE_CUBE: u32 = 17;
pub const OT_CONSTANT_BUFFER: u32 = 18;
const OT_RENDER_TARGET_VIEW: u32 = 19;
const OT_DEPTH_STENCIL_VIEW: u32 = 20;
const OT_SAMPLER: u32 = 21;
const OT_BUFFER: u32 = 22;
const OT_TEXTURE_CUBE_ARRAY: u32 = 23;

fn kind_of_object(ot: u32) -> Option<Kind> {
    Some(match ot {
        OT_STRING => Kind::String,
        OT_BLEND => Kind::Blend,
        OT_DEPTH_STENCIL => Kind::DepthStencil,
        OT_RASTERIZER => Kind::Rasterizer,
        OT_PIXEL_SHADER | OT_VERTEX_SHADER | OT_GEOMETRY_SHADER | OT_GEOMETRY_SHADER_SO => Kind::Shader,
        OT_TEXTURE..=OT_TEXTURE_CUBE | OT_BUFFER | OT_TEXTURE_CUBE_ARRAY => Kind::Resource,
        OT_RENDER_TARGET_VIEW => Kind::RenderTarget,
        OT_DEPTH_STENCIL_VIEW => Kind::DepthStencilView,
        OT_SAMPLER => Kind::Sampler,
        _ => return None,
    })
}

/// D3D10_SHADER_VARIABLE_TYPE.
fn svt_of_object(ot: u32) -> u32 {
    match ot {
        OT_STRING => 4,
        OT_BLEND => 24,
        OT_DEPTH_STENCIL => 23,
        OT_RASTERIZER => 22,
        OT_PIXEL_SHADER => 15,
        OT_VERTEX_SHADER => 16,
        OT_GEOMETRY_SHADER | OT_GEOMETRY_SHADER_SO => 21,
        // Texture, 1D, 1DArray, 2D, 2DArray, 2DMS, 2DMSArray, 3D, Cube.
        9 => 5,
        10 => 6,
        11 => 28,
        12 => 7,
        13 => 29,
        14 => 32,
        15 => 33,
        16 => 8,
        17 => 9,
        OT_RENDER_TARGET_VIEW => 30,
        OT_DEPTH_STENCIL_VIEW => 31,
        OT_SAMPLER => 10,
        OT_BUFFER => 25,
        OT_TEXTURE_CUBE_ARRAY => 34,
        _ => 0,
    }
}

/// The most elements of an array, assignments of a block, and such: more
/// than any effect has, few enough for a damaged file not to eat memory.
const MANY: u32 = 4096;

impl<'a> Reader<'a> {
    fn fx(&mut self) -> &mut Effect {
        unsafe { &mut *self.fx }
    }

    fn word(&mut self) -> Res<u32> {
        let v = ok(u32_at(self.b, self.at))?;
        self.at += 4;
        Ok(v)
    }

    fn words<const N: usize>(&mut self) -> Res<[u32; N]> {
        let mut w = [0; N];
        for v in &mut w {
            *v = self.word()?;
        }
        Ok(w)
    }

    fn count(&mut self) -> Res<u32> {
        let n = self.word()?;
        if n > MANY { Err(Bad::Data) } else { Ok(n) }
    }

    fn loose_words<const N: usize>(&self, off: u32) -> Res<[u32; N]> {
        let mut w = [0; N];
        for (i, v) in w.iter_mut().enumerate() {
            *v = ok(u32_at(self.loose, off as usize + 4 * i))?;
        }
        Ok(w)
    }

    /// The name at `off`: null for none (0).
    fn name(&self, off: u32) -> Res<*const u8> {
        if off == 0 {
            return Ok(core::ptr::null());
        }
        Ok(ok(dxbc::str_at(self.loose, off as usize))?.as_ptr())
    }

    fn type_at(&mut self, off: u32, depth: u32) -> Res<*const Type> {
        if let Some(t) = self.fx().types.iter().find(|t| t.0 == off) {
            return Ok(&*t.1);
        }
        if depth > 16 {
            return Err(Bad::Data);
        }
        let [name, class, elements, total, stride, packed] = self.loose_words(off)?;
        let name = self.name(name)?;
        if elements > MANY || total > 1 << 20 || stride > 1 << 20 {
            return Err(Bad::Data);
        }
        let mut t = Type::new(name);
        (t.elements, t.total, t.stride, t.packed) = (elements, total, stride, packed);
        match class {
            // Numbers: layout (scalar, vector, matrix), type, rows, columns.
            1 => {
                let [n] = self.loose_words(off + 24)?;
                (t.rows, t.columns) = (n >> 8 & 7, n >> 11 & 7);
                t.column_major = n >> 14 & 1 != 0;
                t.scalar = ok(match n >> 3 & 31 {
                    1 => Some(Scalar::Float),
                    2 => Some(Scalar::Int),
                    3 => Some(Scalar::Uint),
                    4 => Some(Scalar::Bool),
                    _ => None,
                })?;
                t.svt = [3, 2, 19, 1][t.scalar as usize];
                (t.kind, t.svc) = ok(match n & 7 {
                    1 => Some((Kind::Scalar, 0)),
                    2 => Some((Kind::Vector, 1)),
                    3 => Some((Kind::Matrix, if t.column_major { 3 } else { 2 })),
                    _ => None,
                })?;
                if t.rows == 0 || t.rows > 4 || t.columns == 0 || t.columns > 4 {
                    return Err(Bad::Data);
                }
                // What one element takes, and all of them.
                let one = t.extent();
                let all = if elements == 0 { one } else { stride.checked_mul(elements - 1).and_then(|s| s.checked_add(one)).unwrap_or(u32::MAX) };
                if all > total || elements > 1 && stride < one {
                    return Err(Bad::Data);
                }
            }
            2 => {
                let [ot] = self.loose_words(off + 24)?;
                t.object = ot;
                t.kind = ok(kind_of_object(ot))?;
                (t.svc, t.svt) = (4, svt_of_object(ot));
            }
            3 => {
                let [n] = self.loose_words(off + 24)?;
                if n > MANY {
                    return Err(Bad::Data);
                }
                (t.kind, t.svc) = (Kind::Struct, 5);
                for i in 0..n {
                    let [name, semantic, offset, ty] = self.loose_words(off + 28 + 16 * i)?;
                    let ty = self.type_at(ty, depth + 1)?;
                    let end = offset.checked_add(unsafe { (*ty).total });
                    if end.is_none_or(|e| e > total) {
                        return Err(Bad::Data);
                    }
                    t.members.push(Member { name: self.name(name)?, semantic: self.name(semantic)?, offset, ty });
                }
                if elements > 1 && (stride as u64 * (elements as u64 - 1)) >= total as u64 {
                    return Err(Bad::Data);
                }
            }
            _ => return Err(Bad::Data),
        }
        let fx = self.fx();
        fx.types.push((off, Box::new(t)));
        Ok(&*fx.types[fx.types.len() - 1].1)
    }

    fn annotations(&mut self) -> Res<Vec<*mut Var>> {
        let n = self.count()?;
        let mut all = Vec::new();
        for _ in 0..n {
            let [name, ty] = self.words()?;
            let ty = self.type_at(ty, 0)?;
            let t = unsafe { &*ty };
            let mut v = Var::new(self.fx, ty, self.name(name)?);
            v.flags = FLAG_ANNOTATION;
            if t.kind == Kind::String {
                v.at = self.strings(t.count())?;
            } else {
                let off = self.word()? as usize;
                let mut b = alloc::vec![0u8; t.total as usize];
                self.numbers(t, off, &mut b)?;
                // Boxed: it doesn't move when `defaults` grows.
                let b = b.into_boxed_slice();
                v.default = b.as_ptr();
                self.fx().defaults.push(b);
            }
            all.push(self.fx().keep(v));
        }
        Ok(all)
    }

    /// A default value, at `off` with its numbers one after another (a
    /// matrix by rows, whichever way it's kept), put where a constant buffer
    /// has them. Gives where the next one is.
    fn numbers(&self, t: &Type, mut off: usize, to: &mut [u8]) -> Res<usize> {
        for i in 0..t.count() as usize {
            let to = ok(to.get_mut(i * t.stride as usize * (t.elements != 0) as usize..))?;
            if t.kind == Kind::Struct {
                for m in &t.members {
                    off = self.numbers(unsafe { &*m.ty }, off, ok(to.get_mut(m.offset as usize..))?)?;
                }
                continue;
            }
            for (r, c) in (0..t.rows.max(1)).flat_map(|r| (0..t.columns).map(move |c| (r, c))) {
                let at = if t.column_major { 16 * c + 4 * r } else { 16 * r + 4 * c } as usize;
                let x = ok(off.checked_add(4).and_then(|e| self.loose.get(off..e)))?;
                ok(to.get_mut(at..at + 4))?.copy_from_slice(x);
                off += 4;
            }
        }
        Ok(off)
    }

    /// `n` offsets of strings: their place among the effect's.
    fn strings(&mut self, n: u32) -> Res<usize> {
        let at = self.fx().strings.len();
        for _ in 0..n {
            let off = self.word()?;
            let s = ok(dxbc::str_at(self.loose, off as usize))?.as_ptr();
            self.fx().strings.push(s);
        }
        Ok(at)
    }

    /// The shader whose size and code are at `off` (0: none).
    fn shader(&mut self, off: u32, so: u32, stage: usize, inline: bool) -> Res<usize> {
        let mut code = 0..0;
        if off != 0 {
            let [len] = self.loose_words(off)?;
            let start = off as usize + 4;
            code = start..start + len as usize;
            ok(self.loose.get(code.clone()))?;
        }
        let so = if so == 0 { core::ptr::null() } else { self.name(so)? };
        let fx = self.fx();
        fx.shaders.push(Shader::new(stage, code, so, inline));
        Ok(fx.shaders.len() - 1)
    }

    fn assignments(&mut self, n: u32) -> Res<Vec<Assign>> {
        let mut all = Vec::new();
        for _ in 0..n {
            let [state, index, how, off] = self.words()?;
            let value = match how {
                1 => {
                    let [n] = self.loose_words(off)?;
                    if n == 0 || n > 16 {
                        return Err(Bad::Data);
                    }
                    let mut v = Vec::new();
                    for i in 0..n {
                        let [t, x] = self.loose_words(off + 4 + 8 * i)?;
                        let t = ok(match t {
                            1 => Some(Scalar::Float),
                            2 => Some(Scalar::Int),
                            3 => Some(Scalar::Uint),
                            4 => Some(Scalar::Bool),
                            _ => None,
                        })?;
                        v.push((t, x));
                    }
                    if matches!(state, 6..=8) {
                        // SetVertexShader(NULL): a shader without code.
                        self.nameless(state, 0, 0)?
                    } else {
                        Value::Constant(v)
                    }
                }
                2 => Value::Variable(self.variable(off)?, 0),
                3 => {
                    let [name, i] = self.loose_words(off)?;
                    let v = self.variable(name)?;
                    if i >= unsafe { (*(*v).ty).count() } {
                        return Err(Bad::Data);
                    }
                    Value::Variable(v, i)
                }
                4 => {
                    let [name, by] = self.loose_words(off)?;
                    Value::Indexed(self.variable(name)?, self.variable(by)?)
                }
                5 | 6 => return Err(Bad::Expression),
                7 => {
                    let [code, so] = self.loose_words(off)?;
                    self.nameless(state, code, so)?
                }
                _ => return Err(Bad::Data),
            };
            all.push(Assign { state, index, value });
        }
        Ok(all)
    }

    /// The shader of a pass's `state`, written there: a variable without a
    /// name, for GetVertexShaderDesc.
    fn nameless(&mut self, state: u32, code: u32, so: u32) -> Res<Value> {
        let (stage, object) = ok(match state {
            6 => Some((VS, OT_VERTEX_SHADER)),
            7 => Some((PS, OT_PIXEL_SHADER)),
            8 => Some((GS, OT_GEOMETRY_SHADER)),
            _ => None,
        })?;
        // (NULL doesn't count as written in the pass.)
        let at = self.shader(code, so, stage, code != 0)?;
        let ty = self.fx().shader_type(object, svt_of_object(object));
        let mut v = Var::new(self.fx, ty, core::ptr::null());
        v.at = at;
        Ok(Value::Variable(self.fx().keep(v), 0))
    }

    fn variable(&self, name: u32) -> Res<*mut Var> {
        let n = ok(dxbc::str_at(self.loose, name as usize))?;
        ok(unsafe { &*self.fx }.find(n))
    }

    fn constant_buffer(&mut self) -> Res<()> {
        let [name, size, flags, n, bind] = self.words()?;
        if size > 1 << 20 || n > MANY {
            return Err(Bad::Data);
        }
        let tbuffer = flags & 1 != 0;
        let at = self.fx().cbs.len();
        let mut ty = Type::new(if tbuffer { c"tbuffer" } else { c"cbuffer" }.as_ptr() as *const u8);
        (ty.kind, ty.object, ty.svc) = (Kind::ConstantBuffer, OT_CONSTANT_BUFFER, 4);
        // D3D10_SVT_CBUFFER, _TBUFFER.
        ty.svt = if tbuffer { 27 } else { 26 };
        (ty.total, ty.stride, ty.fields) = (size, size, n);
        let own = self.fx().own_type(ty);
        let ty = own as *const Type;
        let mut v = Var::new(self.fx, ty, self.name(name)?);
        v.at = at;
        v.bind(bind);
        v.annotations = self.annotations()?;
        let var = self.fx().keep(v);
        let data = alloc::vec![0u8; size.next_multiple_of(16) as usize];
        self.fx().cbs.push(Box::new(Cb::new(var, tbuffer, data)));
        for _ in 0..n {
            let [name, ty, semantic, offset, default, flags] = self.words()?;
            let ty = self.type_at(ty, 0)?;
            let total = unsafe { (*ty).total };
            unsafe { (*own).packed = (*own).packed.saturating_add((*ty).packed) };
            let end = offset.checked_add(total);
            if end.is_none_or(|e| e > size) || unsafe { (*ty).svc } == 4 {
                return Err(Bad::Data);
            }
            let mut v = Var::new(self.fx, ty, self.name(name)?);
            v.semantic = self.name(semantic)?;
            (v.cb, v.offset) = (at as i32, offset);
            if flags & 1 != 0 {
                v.flags |= FLAG_EXPLICIT_BIND;
                v.bind = offset;
            }
            if default != 0 {
                let to = unsafe { &mut (&mut (*self.fx).cbs)[at].data[offset as usize..][..total as usize] };
                self.numbers(unsafe { &*ty }, default as usize, to)?;
            }
            v.annotations = self.annotations()?;
            let v = self.fx().keep(v);
            let fx = self.fx();
            fx.vars.push(v);
            fx.cbs[at].vars.push(v);
        }
        Ok(())
    }

    fn object(&mut self) -> Res<()> {
        let [name, ty, semantic, bind] = self.words()?;
        let ty = self.type_at(ty, 0)?;
        let t = unsafe { &*ty };
        if t.svc != 4 {
            return Err(Bad::Data);
        }
        let n = t.count();
        let mut v = Var::new(self.fx, ty, self.name(name)?);
        v.semantic = self.name(semantic)?;
        v.bind(bind);
        match t.kind {
            Kind::String => v.at = self.strings(n)?,
            Kind::Shader => {
                let stage = match t.object {
                    OT_VERTEX_SHADER => VS,
                    OT_PIXEL_SHADER => PS,
                    _ => GS,
                };
                v.at = self.fx().shaders.len();
                for _ in 0..n {
                    let code = self.word()?;
                    let so = if t.object == OT_GEOMETRY_SHADER_SO { self.word()? } else { 0 };
                    self.shader(code, so, stage, false)?;
                }
            }
            Kind::Blend | Kind::DepthStencil | Kind::Rasterizer | Kind::Sampler => {
                v.at = self.fx().blocks.len();
                for _ in 0..n {
                    let count = self.count()?;
                    let a = self.assignments(count)?;
                    self.fx().blocks.push(Block::new(t.kind, a));
                }
            }
            // Views: what the program sets.
            _ => {
                v.at = self.fx().views.len();
                self.fx().views.extend((0..n).map(|_| NULL));
            }
        }
        v.annotations = self.annotations()?;
        let v = self.fx().keep(v);
        self.fx().vars.push(v);
        Ok(())
    }

    /// What a child effect shares: its pool must have each buffer and
    /// variable, of that size. (The file says no more about them.)
    fn shared(&mut self, cbs: u32, objects: u32) -> Res<()> {
        let pool = ok(unsafe { self.fx().pool.as_ref() })?;
        for _ in 0..cbs {
            let [name, size, _flags, n, _bind] = self.words()?;
            let name = ok(dxbc::str_at(self.loose, name as usize))?;
            let cb = pool.cbs.iter().find(|c| unsafe { cstr((*c.var).name) } == name);
            if ok(cb)?.data.len() < size as usize || n > MANY {
                return Err(Bad::Data);
            }
            for _ in 0..n {
                let [name, ty, _semantic, offset, _default, _flags] = self.words()?;
                self.in_pool(pool, name, ty, offset)?;
            }
        }
        for _ in 0..objects {
            let [name, ty, _semantic, _bind] = self.words()?;
            self.in_pool(pool, name, ty, 0)?;
        }
        Ok(())
    }

    fn in_pool(&mut self, pool: &Effect, name: u32, ty: u32, offset: u32) -> Res<()> {
        let ty = unsafe { &*self.type_at(ty, 0)? };
        let v = unsafe { &*ok(pool.find(ok(dxbc::str_at(self.loose, name as usize))?))? };
        let t = v.ty();
        if (t.kind, t.object, t.total, t.elements, v.offset) != (ty.kind, ty.object, ty.total, ty.elements, offset) {
            return Err(Bad::Data);
        }
        Ok(())
    }

    fn technique(&mut self) -> Res<()> {
        let [name, n] = self.words()?;
        if n > MANY {
            return Err(Bad::Data);
        }
        let name = self.name(name)?;
        let annotations = self.annotations()?;
        let mut passes = Vec::new();
        for _ in 0..n {
            let [name, count] = self.words()?;
            if count > MANY {
                return Err(Bad::Data);
            }
            let name = self.name(name)?;
            let annotations = self.annotations()?;
            let assigns = self.assignments(count)?;
            passes.push(Box::new(Pass::new(self.fx, name, annotations, assigns)));
        }
        let t = Box::new(Technique::new(self.fx, name, annotations, passes));
        self.fx().techniques.push(t);
        Ok(())
    }
}

/// Fill `fx` in from a compiled effect.
pub fn load(fx: &mut Effect, file: &[u8]) -> Res<()> {
    let (_, b) = ok(dxbc::part(file, &[b"FX10"]))?;
    let mut h = Header([0; 19]);
    for (i, w) in h.0.iter_mut().enumerate() {
        *w = ok(u32_at(b, i * 4))?;
    }
    let [tag, cbs, _numbers, objects, pool_cbs, pool_numbers, pool_objects, techniques, loose, ..] = h.0;
    if tag != TAG_4_0 && tag != TAG_4_1 || cbs > MANY || objects > MANY || techniques > MANY || pool_cbs > MANY || pool_objects > MANY {
        return Err(Bad::Data);
    }
    fx.shared = [pool_cbs, pool_numbers.saturating_add(pool_objects)];
    let loose = ok(b.get(76..76usize + loose as usize))?;
    // Names and shader code are used in place from here on.
    fx.data = loose.to_vec();
    let mut r = Reader {
        fx,
        loose: unsafe { core::slice::from_raw_parts((*(&raw const fx.data)).as_ptr(), loose.len()) },
        b,
        at: 76 + loose.len(),
    };
    for _ in 0..cbs {
        r.constant_buffer()?;
    }
    for _ in 0..objects {
        r.object()?;
    }
    if pool_cbs != 0 || pool_objects != 0 {
        if r.fx().pool.is_null() {
            return Err(Bad::NoPool);
        }
        r.shared(pool_cbs, pool_objects)?;
    }
    for _ in 0..techniques {
        r.technique()?;
    }
    Ok(())
}
