//! Shader and program objects (GL 2.0 to 3.3): compiling, linking, and
//! every kind of uniform.

use alloc::string::{String, ToString};
use alloc::sync::Arc;
use alloc::vec::Vec;
use alloc::{boxed::Box, format, vec};

use crate::glsl::lex::Log;
use crate::glsl::link::{self, Program, Uniform, Wishes, MAX_ATTRIBS, MAX_DRAW_BUFFERS};
use crate::glsl::types::{Ty, B};
use crate::glsl::{self, Stage};
use crate::*;

pub struct ShaderObj {
    pub stage: Stage,
    pub src: String,
    pub compiled: Option<glsl::Shader>,
    pub deleted: bool,
}

pub struct Linked {
    pub p: Arc<Program>,
    /// The uniforms' values, a word a scalar (bools all ones or 0).
    pub vals: Vec<u32>,
    /// Each uniform block's binding.
    pub bindings: Vec<u32>,
    /// Transform feedback: each captured scalar's buffer and place, the
    /// bytes a vertex takes in each buffer.
    pub place: Vec<(usize, usize)>,
    pub strides: Vec<usize>,
    /// The shaders it was linked from, for pairing with fixed functions.
    pub shaders: Vec<glsl::Shader>,
}

#[derive(Default)]
pub struct ProgObj {
    pub attached: Vec<u32>,
    pub attribs: Vec<(String, u32)>,
    pub frag_data: Vec<(String, u32, u32)>,
    pub feedback: Vec<String>,
    pub feedback_mode: u32,
    pub linked: Option<Linked>,
    pub ok: bool,
    pub valid: bool,
    pub log: String,
    pub deleted: bool,
    /// Contexts it's current in.
    pub users: u32,
    /// Changes with every link: names the program for caches.
    pub generation: u32,
}

static GENERATION: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(1);

/// A C string from the program (its length given, or up to the 0).
unsafe fn text(p: *const u8, len: i32) -> String {
    if p.is_null() {
        return String::new();
    }
    let n = if len >= 0 { len as usize } else { (0..).find(|&i| unsafe { *p.add(i) } == 0).unwrap_or(0) };
    String::from_utf8_lossy(unsafe { core::slice::from_raw_parts(p, n) }).into_owned()
}

/// Copy `s` out as GL does: cut to `size` with its 0, the length without.
pub unsafe fn give(s: &str, size: i32, len: *mut i32, out: *mut u8) {
    let n = s.len().min((size - 1).max(0) as usize);
    unsafe {
        if size > 0 && !out.is_null() {
            core::ptr::copy_nonoverlapping(s.as_ptr(), out, n);
            *out.add(n) = 0;
        }
        if !len.is_null() {
            *len = if size > 0 { n as i32 } else { 0 };
        }
    }
}

impl Ctx {
    fn name_object(&mut self) -> u32 {
        let sh = self.sh();
        obj::free_name(&sh.shaders).max(obj::free_name(&sh.progs))
    }
    fn shader(&mut self, s: u32) -> Option<&'static mut ShaderObj> {
        let sh = self.sh();
        if let Some(x) = sh.shaders.get_mut(&s) {
            return Some(x);
        }
        self.err(if sh.progs.contains_key(&s) { GL_INVALID_OPERATION } else { GL_INVALID_VALUE });
        None
    }
    fn program(&mut self, p: u32) -> Option<&'static mut ProgObj> {
        let sh = self.sh();
        if let Some(x) = sh.progs.get_mut(&p) {
            return Some(x);
        }
        self.err(if sh.shaders.contains_key(&p) { GL_INVALID_OPERATION } else { GL_INVALID_VALUE });
        None
    }
    fn linked(&mut self, p: u32) -> Option<&'static mut Linked> {
        let l = self.program(p)?.linked.as_mut();
        if l.is_none() {
            self.err(GL_INVALID_OPERATION);
        }
        l
    }
    /// Shaders marked for deletion go when nothing holds them.
    fn sweep(&mut self) {
        let sh = self.sh();
        let gone: Vec<u32> = sh.progs.iter().filter(|p| p.1.deleted && p.1.users == 0).map(|p| *p.0).collect();
        for p in gone {
            sh.progs.remove(&p);
        }
        let held: Vec<u32> = sh.progs.values().flat_map(|p| p.attached.iter().copied()).collect();
        sh.shaders.retain(|k, s| !s.deleted || held.contains(k));
    }
    pub(crate) fn use_program(&mut self, p: u32) {
        let sh = self.sh();
        if let Some(o) = sh.progs.get_mut(&self.x.prog) {
            o.users -= 1;
        }
        if let Some(o) = sh.progs.get_mut(&p) {
            o.users += 1;
        }
        self.x.prog = p;
        self.sweep();
    }
}

// -----| shaders |-----

pub extern "system" fn glCreateShader(kind: u32) -> u32 {
    outside(|c| {
        let stage = match kind {
            0x8B31 => Stage::Vertex,
            0x8B30 => Stage::Fragment,
            0x8DD9 => Stage::Geometry,
            _ => {
                c.err(GL_INVALID_ENUM);
                return 0;
            }
        };
        let n = c.name_object();
        c.sh().shaders.insert(n, ShaderObj { stage, src: String::new(), compiled: None, deleted: false });
        n
    })
}
pub extern "system" fn glDeleteShader(s: u32) {
    outside(|c| {
        if s == 0 {
            return;
        }
        if let Some(o) = c.shader(s) {
            o.deleted = true;
            c.sweep();
        }
    })
}
pub extern "system" fn glIsShader(s: u32) -> u8 {
    with(|c| c.sh().shaders.contains_key(&s) as u8)
}
pub unsafe extern "system" fn glShaderSource(s: u32, n: i32, strs: *const *const u8, lens: *const i32) {
    outside(|c| {
        if n < 0 {
            return c.err(GL_INVALID_VALUE);
        }
        if let Some(o) = c.shader(s) {
            o.src = (0..n as usize).map(|i| unsafe { text(*strs.add(i), if lens.is_null() { -1 } else { *lens.add(i) }) }).collect();
        }
    })
}
pub extern "system" fn glCompileShader(s: u32) {
    outside(|c| {
        let compat = !c.x.core;
        if let Some(o) = c.shader(s) {
            o.compiled = Some(glsl::compile(&o.src, o.stage, compat));
        }
    })
}
pub unsafe extern "system" fn glGetShaderiv(s: u32, name: u32, out: *mut i32) {
    outside(|c| {
        let Some(o) = c.shader(s) else { return };
        let v = match name {
            0x8B4F => match o.stage {
                Stage::Vertex => 0x8B31,
                Stage::Fragment => 0x8B30,
                Stage::Geometry => 0x8DD9,
            },
            0x8B80 => o.deleted as i32,
            0x8B81 => o.compiled.as_ref().is_some_and(|c| c.ok) as i32,
            0x8B84 => o.compiled.as_ref().map_or(0, |c| if c.log.is_empty() { 0 } else { c.log.len() as i32 + 1 }),
            0x8B88 => if o.src.is_empty() { 0 } else { o.src.len() as i32 + 1 },
            _ => return c.err(GL_INVALID_ENUM),
        };
        unsafe { *out = v };
    })
}
pub unsafe extern "system" fn glGetShaderInfoLog(s: u32, size: i32, len: *mut i32, out: *mut u8) {
    outside(|c| {
        if size < 0 {
            return c.err(GL_INVALID_VALUE);
        }
        if let Some(o) = c.shader(s) {
            unsafe { give(o.compiled.as_ref().map_or("", |c| &c.log), size, len, out) };
        }
    })
}
pub unsafe extern "system" fn glGetShaderSource(s: u32, size: i32, len: *mut i32, out: *mut u8) {
    outside(|c| {
        if size < 0 {
            return c.err(GL_INVALID_VALUE);
        }
        if let Some(o) = c.shader(s) {
            unsafe { give(&o.src, size, len, out) };
        }
    })
}

// -----| programs |-----

pub extern "system" fn glCreateProgram() -> u32 {
    outside(|c| {
        let n = c.name_object();
        c.sh().progs.insert(n, Box::new(ProgObj { feedback_mode: 0x8C8C, ..Default::default() }));
        n
    })
}
pub extern "system" fn glDeleteProgram(p: u32) {
    outside(|c| {
        if p == 0 {
            return;
        }
        c.flush();
        if let Some(o) = c.program(p) {
            o.deleted = true;
            c.sweep();
        }
    })
}
pub extern "system" fn glIsProgram(p: u32) -> u8 {
    with(|c| c.sh().progs.contains_key(&p) as u8)
}
pub extern "system" fn glAttachShader(p: u32, s: u32) {
    outside(|c| {
        let (Some(o), Some(_)) = (c.program(p), c.shader(s)) else { return };
        if o.attached.contains(&s) { c.err(GL_INVALID_OPERATION) } else { o.attached.push(s) }
    })
}
pub extern "system" fn glDetachShader(p: u32, s: u32) {
    outside(|c| {
        let (Some(o), Some(_)) = (c.program(p), c.shader(s)) else { return };
        match o.attached.iter().position(|&x| x == s) {
            Some(i) => {
                o.attached.remove(i);
                c.sweep();
            }
            None => c.err(GL_INVALID_OPERATION),
        }
    })
}
pub unsafe extern "system" fn glGetAttachedShaders(p: u32, max: i32, n: *mut i32, out: *mut u32) {
    outside(|c| {
        if max < 0 {
            return c.err(GL_INVALID_VALUE);
        }
        let Some(o) = c.program(p) else { return };
        let k = o.attached.len().min(max as usize);
        unsafe {
            (0..k).for_each(|i| *out.add(i) = o.attached[i]);
            if !n.is_null() {
                *n = k as i32;
            }
        }
    })
}

/// Lay out what transform feedback captures.
fn feedback_layout(p: &Program, mode: u32, log: &mut Log) -> Option<(Vec<(usize, usize)>, Vec<usize>)> {
    let inter = mode == 0x8C8C;
    let mut place = Vec::new();
    let mut strides = Vec::new();
    for (i, f) in p.feedback.iter().enumerate() {
        if !inter || i == 0 {
            strides.push(0);
        }
        let b = strides.len() - 1;
        for _ in 0..f.3.len() {
            place.push((b, strides[b]));
            strides[b] += 4;
        }
        if !inter && strides[b] > 16 {
            log.error((0, 0), &format!("transform feedback varying '{}' : more than 4 components in a separate buffer", f.0));
            return None;
        }
    }
    if strides.len() > 4 || (inter && strides.first().is_some_and(|&s| s > 64 * 4)) {
        log.error((0, 0), "too many transform feedback varyings");
        return None;
    }
    Some((place, strides))
}

pub extern "system" fn glLinkProgram(p: u32) {
    outside(|c| {
        c.flush();
        if c.x.tf.is_some_and(|t| t.prog == p) {
            return c.err(GL_INVALID_OPERATION);
        }
        let Some(o) = c.program(p) else { return };
        let sh = c.sh();
        let shaders: Vec<glsl::Shader> = o.attached.iter().filter_map(|s| sh.shaders.get(s)).map(|s| {
            s.compiled.clone().unwrap_or(glsl::Shader { stage: s.stage, items: Vec::new(), version: 110, compat: true, explicit_attrib: false, fragcoord_exts: false, ok: false, log: String::new() })
        }).collect();
        let mut log = Log::default();
        let refs: Vec<&glsl::Shader> = shaders.iter().collect();
        let mut done = link::link(&refs, &Wishes { attribs: &o.attribs, frag_data: &o.frag_data, feedback: &o.feedback }, &mut log);
        if let Some(l) = &done {
            if c.x.core && l.vs.is_none() {
                log.error((0, 0), "a program needs a vertex shader in the core profile");
                done = None;
            }
        }
        let r = done.and_then(|l| {
            let (place, strides) = feedback_layout(&l, o.feedback_mode, &mut log)?;
            Some(Linked { vals: l.init.clone(), bindings: vec![0; l.blocks.len()], p: Arc::new(l), place, strides, shaders: shaders.clone() })
        });
        o.log = log.text;
        o.ok = r.is_some();
        o.valid = false;
        // A failed link leaves a current program's old code in use.
        if o.ok || o.users == 0 {
            o.linked = r;
            o.generation = GENERATION.fetch_add(1, core::sync::atomic::Ordering::Relaxed);
        }
    })
}

pub extern "system" fn glUseProgram(p: u32) {
    rec!(glUseProgram(p));
    outside(|c| {
        if p != 0 {
            let Some(o) = c.program(p) else { return };
            if !o.ok {
                return c.err(GL_INVALID_OPERATION);
            }
        }
        if c.x.tf.is_some() {
            return c.err(GL_INVALID_OPERATION);
        }
        if p != c.x.prog {
            c.flush();
            c.use_program(p);
        }
    })
}

pub extern "system" fn glValidateProgram(p: u32) {
    outside(|c| {
        let Some(o) = c.program(p) else { return };
        let why = match &o.linked {
            None => "the program is not linked\n",
            Some(l) if o.ok => if samplers_agree(l) { "" } else { "two samplers of different types use one texture unit\n" },
            _ => "the program did not link\n",
        };
        o.valid = why.is_empty();
        o.log = why.to_string();
    })
}

/// No texture unit is used by samplers of two types.
pub fn samplers_agree(l: &Linked) -> bool {
    let mut seen: Vec<(u32, glsl::ir::Dim)> = Vec::new();
    for u in &l.p.uniforms {
        if let B::Samp(s) = &u.ty.b {
            for &unit in &l.vals[u.at..u.at + u.count as usize] {
                match seen.iter().find(|x| x.0 == unit) {
                    Some(x) if x.1 != s.dim => return false,
                    Some(_) => {}
                    None => seen.push((unit, s.dim)),
                }
            }
        }
    }
    true
}

pub unsafe extern "system" fn glGetProgramiv(p: u32, name: u32, out: *mut i32) {
    outside(|c| {
        let Some(o) = c.program(p) else { return };
        let l = o.linked.as_ref();
        let longest = |v: Vec<usize>| v.into_iter().max().map_or(0, |m| m as i32 + 1);
        let v = match name {
            0x8B80 => o.deleted as i32,
            0x8B82 => o.ok as i32,
            0x8B83 => o.valid as i32,
            0x8B84 => if o.log.is_empty() { 0 } else { o.log.len() as i32 + 1 },
            0x8B85 => o.attached.len() as i32,
            0x8B86 => l.map_or(0, |l| l.p.uniforms.len() as i32),
            0x8B87 => l.map_or(0, |l| longest(l.p.uniforms.iter().map(|u| u.name.len()).collect())),
            0x8B89 => l.map_or(0, |l| l.p.attribs.len() as i32),
            0x8B8A => l.map_or(0, |l| longest(l.p.attribs.iter().map(|u| u.name.len()).collect())),
            0x8A36 => l.map_or(0, |l| l.p.blocks.len() as i32),
            0x8A35 => l.map_or(0, |l| longest(l.p.blocks.iter().map(|u| u.name.len()).collect())),
            0x8C7F => o.feedback_mode as i32,
            0x8C83 => l.map_or(0, |l| l.p.feedback.len() as i32),
            0x8C76 => l.map_or(0, |l| longest(l.p.feedback.iter().map(|u| u.0.len()).collect())),
            0x8916..=0x8918 => {
                let Some(g) = l.and_then(|l| l.p.gs.as_ref()).map(|g| g.c.gs) else { return c.err(GL_INVALID_OPERATION) };
                match name {
                    0x8916 => g.max_vertices.unwrap_or(0) as i32,
                    0x8917 => g.input.unwrap_or(0) as i32,
                    _ => g.output.unwrap_or(0) as i32,
                }
            }
            _ => return c.err(GL_INVALID_ENUM),
        };
        unsafe { *out = v };
    })
}
pub unsafe extern "system" fn glGetProgramInfoLog(p: u32, size: i32, len: *mut i32, out: *mut u8) {
    outside(|c| {
        if size < 0 {
            return c.err(GL_INVALID_VALUE);
        }
        if let Some(o) = c.program(p) {
            unsafe { give(&o.log, size, len, out) };
        }
    })
}

// -----| attributes, outputs, feedback |-----

pub unsafe extern "system" fn glBindAttribLocation(p: u32, i: u32, name: *const u8) {
    let n = unsafe { text(name, -1) };
    outside(|c| {
        if i as usize >= MAX_ATTRIBS {
            return c.err(GL_INVALID_VALUE);
        }
        if n.starts_with("gl_") {
            return c.err(GL_INVALID_OPERATION);
        }
        if let Some(o) = c.program(p) {
            o.attribs.retain(|a| a.0 != n);
            o.attribs.push((n, i));
        }
    })
}
pub unsafe extern "system" fn glGetAttribLocation(p: u32, name: *const u8) -> i32 {
    let n = unsafe { text(name, -1) };
    outside(|c| {
        let Some(l) = c.linked(p) else { return -1 };
        l.p.attribs.iter().find(|a| a.name == n && !a.builtin).map_or(-1, |a| a.location)
    })
}
pub unsafe extern "system" fn glGetActiveAttrib(p: u32, i: u32, size: i32, len: *mut i32, count: *mut i32, kind: *mut u32, name: *mut u8) {
    outside(|c| {
        let Some(o) = c.program(p) else { return };
        let Some(a) = o.linked.as_ref().and_then(|l| l.p.attribs.get(i as usize)).filter(|_| size >= 0) else { return c.err(GL_INVALID_VALUE) };
        unsafe {
            give(&a.name, size, len, name);
            *count = a.count as i32;
            *kind = a.ty.gl();
        }
    })
}
pub unsafe extern "system" fn glBindFragDataLocationIndexed(p: u32, color: u32, index: u32, name: *const u8) {
    let n = unsafe { text(name, -1) };
    outside(|c| {
        if color as usize >= MAX_DRAW_BUFFERS || index > 1 || (index == 1 && color > 0) {
            return c.err(GL_INVALID_VALUE);
        }
        if n.starts_with("gl_") {
            return c.err(GL_INVALID_OPERATION);
        }
        if let Some(o) = c.program(p) {
            o.frag_data.retain(|a| a.0 != n);
            o.frag_data.push((n, color, index));
        }
    })
}
pub unsafe extern "system" fn glBindFragDataLocation(p: u32, color: u32, name: *const u8) {
    unsafe { glBindFragDataLocationIndexed(p, color, 0, name) }
}
unsafe fn frag_data(p: u32, name: *const u8, index: bool) -> i32 {
    let n = unsafe { text(name, -1) };
    outside(|c| {
        let Some(l) = c.linked(p) else { return -1 };
        let n = n.strip_suffix("[0]").unwrap_or(&n);
        l.p.out_names.iter().find(|o| o.0 == n).map_or(-1, |o| if index { o.2 } else { o.1 } as i32)
    })
}
pub unsafe extern "system" fn glGetFragDataLocation(p: u32, name: *const u8) -> i32 {
    unsafe { frag_data(p, name, false) }
}
pub unsafe extern "system" fn glGetFragDataIndex(p: u32, name: *const u8) -> i32 {
    unsafe { frag_data(p, name, true) }
}
pub unsafe extern "system" fn glTransformFeedbackVaryings(p: u32, n: i32, names: *const *const u8, mode: u32) {
    outside(|c| {
        if !matches!(mode, 0x8C8C | 0x8C8D) {
            return c.err(GL_INVALID_ENUM);
        }
        if n < 0 || (mode == 0x8C8D && n > 4) {
            return c.err(GL_INVALID_VALUE);
        }
        if let Some(o) = c.program(p) {
            o.feedback = (0..n as usize).map(|i| unsafe { text(*names.add(i), -1) }).collect();
            o.feedback_mode = mode;
        }
    })
}
pub unsafe extern "system" fn glGetTransformFeedbackVarying(p: u32, i: u32, size: i32, len: *mut i32, count: *mut i32, kind: *mut u32, name: *mut u8) {
    outside(|c| {
        let Some(o) = c.program(p) else { return };
        let Some(f) = o.linked.as_ref().and_then(|l| l.p.feedback.get(i as usize)).filter(|_| size >= 0) else { return c.err(GL_INVALID_VALUE) };
        unsafe {
            give(&f.0, size, len, name);
            *count = f.2 as i32;
            *kind = f.1.gl();
        }
    })
}

// -----| uniforms |-----

/// Uniform `name`'s number and element.
fn find(l: &Linked, name: &str) -> Option<(usize, u32)> {
    if let Some(i) = l.p.uniforms.iter().position(|u| u.name == name || (u.arr && u.name.strip_suffix("[0]") == Some(name))) {
        return Some((i, 0));
    }
    let (b, e) = name.strip_suffix(']')?.rsplit_once('[')?;
    let e: u32 = e.parse().ok()?;
    let i = l.p.uniforms.iter().position(|u| u.arr && u.name.strip_suffix("[0]") == Some(b))?;
    (e < l.p.uniforms[i].count).then_some((i, e))
}

pub unsafe extern "system" fn glGetUniformLocation(p: u32, name: *const u8) -> i32 {
    let n = unsafe { text(name, -1) };
    outside(|c| {
        let Some(l) = c.linked(p) else { return -1 };
        match find(l, &n) {
            Some((i, e)) if l.p.uniforms[i].location >= 0 => l.p.uniforms[i].location + e as i32,
            _ => -1,
        }
    })
}
pub unsafe extern "system" fn glGetActiveUniform(p: u32, i: u32, size: i32, len: *mut i32, count: *mut i32, kind: *mut u32, name: *mut u8) {
    outside(|c| {
        let Some(o) = c.program(p) else { return };
        let Some(u) = o.linked.as_ref().and_then(|l| l.p.uniforms.get(i as usize)).filter(|_| size >= 0) else { return c.err(GL_INVALID_VALUE) };
        unsafe {
            give(&u.name, size, len, name);
            *count = u.count as i32;
            *kind = u.ty.gl();
        }
    })
}
pub unsafe extern "system" fn glGetActiveUniformName(p: u32, i: u32, size: i32, len: *mut i32, name: *mut u8) {
    outside(|c| {
        let Some(o) = c.program(p) else { return };
        let Some(u) = o.linked.as_ref().and_then(|l| l.p.uniforms.get(i as usize)).filter(|_| size >= 0) else { return c.err(GL_INVALID_VALUE) };
        unsafe { give(&u.name, size, len, name) };
    })
}
pub unsafe extern "system" fn glGetUniformIndices(p: u32, n: i32, names: *const *const u8, out: *mut u32) {
    outside(|c| {
        if n < 0 {
            return c.err(GL_INVALID_VALUE);
        }
        let Some(o) = c.program(p) else { return };
        for i in 0..n as usize {
            let s = unsafe { text(*names.add(i), -1) };
            let v = o.linked.as_ref().and_then(|l| find(l, &s)).filter(|f| f.1 == 0).map_or(u32::MAX, |f| f.0 as u32);
            unsafe { *out.add(i) = v };
        }
    })
}
pub unsafe extern "system" fn glGetActiveUniformsiv(p: u32, n: i32, idx: *const u32, name: u32, out: *mut i32) {
    outside(|c| {
        if n < 0 {
            return c.err(GL_INVALID_VALUE);
        }
        let Some(o) = c.program(p) else { return };
        let us = o.linked.as_ref().map_or(&[][..], |l| &l.p.uniforms[..]);
        if (0..n as usize).any(|i| unsafe { *idx.add(i) } as usize >= us.len()) {
            return c.err(GL_INVALID_VALUE);
        }
        for i in 0..n as usize {
            let u = &us[unsafe { *idx.add(i) } as usize];
            let b = u.block;
            let v = match name {
                0x8A37 => u.ty.gl() as i32,
                0x8A38 => u.count as i32,
                0x8A39 => u.name.len() as i32 + 1,
                0x8A3A => b.map_or(-1, |b| b.0 as i32),
                0x8A3B => b.map_or(-1, |b| b.1 as i32),
                0x8A3C => b.map_or(-1, |b| b.2 as i32),
                0x8A3D => b.map_or(-1, |b| b.3 as i32),
                0x8A3E => b.is_some_and(|b| b.4) as i32,
                _ => return c.err(GL_INVALID_ENUM),
            };
            unsafe { *out.add(i) = v };
        }
    })
}
pub unsafe extern "system" fn glGetUniformBlockIndex(p: u32, name: *const u8) -> u32 {
    let n = unsafe { text(name, -1) };
    outside(|c| {
        let Some(o) = c.program(p) else { return u32::MAX };
        o.linked.as_ref().and_then(|l| l.p.blocks.iter().position(|b| b.name == n || b.name.strip_suffix("[0]") == Some(&n))).map_or(u32::MAX, |i| i as u32)
    })
}
pub unsafe extern "system" fn glGetActiveUniformBlockiv(p: u32, i: u32, name: u32, out: *mut i32) {
    outside(|c| {
        let Some(o) = c.program(p) else { return };
        let Some((b, bind)) = o.linked.as_ref().and_then(|l| Some((l.p.blocks.get(i as usize)?, l.bindings[i as usize]))) else { return c.err(GL_INVALID_VALUE) };
        let v = match name {
            0x8A3F => bind,
            0x8A40 => b.size,
            0x8A41 => b.name.len() as u32 + 1,
            0x8A42 => b.uniforms.len() as u32,
            0x8A43 => {
                b.uniforms.iter().enumerate().for_each(|(k, &u)| unsafe { *out.add(k) = u as i32 });
                return;
            }
            0x8A44 => b.by[0] as u32,
            0x8A45 => b.by[1] as u32,
            0x8A46 => b.by[2] as u32,
            _ => return c.err(GL_INVALID_ENUM),
        };
        unsafe { *out = v as i32 };
    })
}
pub unsafe extern "system" fn glGetActiveUniformBlockName(p: u32, i: u32, size: i32, len: *mut i32, name: *mut u8) {
    outside(|c| {
        let Some(o) = c.program(p) else { return };
        let Some(b) = o.linked.as_ref().and_then(|l| l.p.blocks.get(i as usize)).filter(|_| size >= 0) else { return c.err(GL_INVALID_VALUE) };
        unsafe { give(&b.name, size, len, name) };
    })
}
pub extern "system" fn glUniformBlockBinding(p: u32, i: u32, b: u32) {
    outside(|c| {
        let n = c.x.ubo.len();
        c.flush();
        let Some(o) = c.program(p) else { return };
        match o.linked.as_mut().and_then(|l| l.bindings.get_mut(i as usize)) {
            Some(x) if (b as usize) < n => *x = b,
            _ => c.err(GL_INVALID_VALUE),
        }
    })
}

#[derive(Clone, Copy, PartialEq)]
enum U {
    F,
    I,
    Ui,
}

/// Set `n` elements of the uniform at `loc` from `v` (`r` x `c` scalars
/// each, column by column).
fn uniform(loc: i32, kind: U, r: usize, cols: usize, n: i32, v: Vec<u32>) {
    if recording() {
        let v = v.clone();
        rec!(uniform(loc, kind, r, cols, n, v.clone()));
    }
    outside(|c| {
        let p = c.x.prog;
        if p == 0 {
            return c.err(GL_INVALID_OPERATION);
        }
        if n < 0 {
            return c.err(GL_INVALID_VALUE);
        }
        if loc == -1 {
            return;
        }
        let Some(l) = c.linked(p) else { return };
        let Some(&(ui, e)) = l.p.locations.get(loc as usize) else { return c.err(GL_INVALID_OPERATION) };
        let p = l.p.clone();
        let u: &Uniform = &p.uniforms[ui as usize];
        let samp = matches!(u.ty.b, B::Samp(_));
        let fits = match (&u.ty.b, kind) {
            (B::Bool, _) => cols == 1,
            (B::Float, U::F) | (B::Int, U::I) | (B::Uint, U::Ui) => true,
            (B::Samp(_), U::I) => r == 1,
            _ => false,
        };
        if !fits || (u.ty.r as usize, u.ty.c as usize) != (r, cols) || (n > 1 && !u.arr) {
            return c.err(GL_INVALID_OPERATION);
        }
        if samp && v.iter().any(|&x| x as usize >= obj::tex_units::ALL) {
            return c.err(GL_INVALID_VALUE);
        }
        let k = r * cols;
        let m = (n as usize).min((u.count - e) as usize) * k;
        let at = u.at + e as usize * k;
        for (d, &s) in l.vals[at..at + m].iter_mut().zip(&v) {
            *d = match (&u.ty.b, kind) {
                (B::Bool, U::F) => if f32::from_bits(s) != 0.0 { !0 } else { 0 },
                (B::Bool, _) => if s != 0 { !0 } else { 0 },
                _ => s,
            };
        }
    })
}

unsafe fn words<T: Copy>(p: *const T, n: i32, k: usize) -> Vec<u32> {
    unsafe { core::slice::from_raw_parts(p as *const u32, if n > 0 { n as usize * k } else { 0 }) }.to_vec()
}

pub extern "system" fn glUniform1f(l: i32, a: f32) { uniform(l, U::F, 1, 1, 1, vec![a.to_bits()]) }
pub extern "system" fn glUniform2f(l: i32, a: f32, b: f32) { uniform(l, U::F, 2, 1, 1, [a, b].map(f32::to_bits).to_vec()) }
pub extern "system" fn glUniform3f(l: i32, a: f32, b: f32, c: f32) { uniform(l, U::F, 3, 1, 1, [a, b, c].map(f32::to_bits).to_vec()) }
pub extern "system" fn glUniform4f(l: i32, a: f32, b: f32, c: f32, d: f32) { uniform(l, U::F, 4, 1, 1, [a, b, c, d].map(f32::to_bits).to_vec()) }
pub extern "system" fn glUniform1i(l: i32, a: i32) { uniform(l, U::I, 1, 1, 1, vec![a as u32]) }
pub extern "system" fn glUniform2i(l: i32, a: i32, b: i32) { uniform(l, U::I, 2, 1, 1, [a, b].map(|x| x as u32).to_vec()) }
pub extern "system" fn glUniform3i(l: i32, a: i32, b: i32, c: i32) { uniform(l, U::I, 3, 1, 1, [a, b, c].map(|x| x as u32).to_vec()) }
pub extern "system" fn glUniform4i(l: i32, a: i32, b: i32, c: i32, d: i32) { uniform(l, U::I, 4, 1, 1, [a, b, c, d].map(|x| x as u32).to_vec()) }
pub extern "system" fn glUniform1ui(l: i32, a: u32) { uniform(l, U::Ui, 1, 1, 1, vec![a]) }
pub extern "system" fn glUniform2ui(l: i32, a: u32, b: u32) { uniform(l, U::Ui, 2, 1, 1, vec![a, b]) }
pub extern "system" fn glUniform3ui(l: i32, a: u32, b: u32, c: u32) { uniform(l, U::Ui, 3, 1, 1, vec![a, b, c]) }
pub extern "system" fn glUniform4ui(l: i32, a: u32, b: u32, c: u32, d: u32) { uniform(l, U::Ui, 4, 1, 1, vec![a, b, c, d]) }
macro_rules! uniform_v {
    ($($n:ident($t:ty, $k:expr, $c:expr);)*) => {
        $(pub unsafe extern "system" fn $n(l: i32, n: i32, p: *const $t) { uniform(l, $k, $c, 1, n, unsafe { words(p, n, $c) }) })*
    };
}
uniform_v! {
    glUniform1fv(f32, U::F, 1); glUniform2fv(f32, U::F, 2); glUniform3fv(f32, U::F, 3); glUniform4fv(f32, U::F, 4);
    glUniform1iv(i32, U::I, 1); glUniform2iv(i32, U::I, 2); glUniform3iv(i32, U::I, 3); glUniform4iv(i32, U::I, 4);
    glUniform1uiv(u32, U::Ui, 1); glUniform2uiv(u32, U::Ui, 2); glUniform3uiv(u32, U::Ui, 3); glUniform4uiv(u32, U::Ui, 4);
}
unsafe fn matrix(l: i32, n: i32, transpose: u8, p: *const f32, cols: usize, r: usize) {
    let mut v = unsafe { words(p, n, cols * r) };
    if transpose != 0 {
        v = v.chunks(cols * r).flat_map(|m| (0..cols * r).map(|i| m[(i % r) * cols + i / r]).collect::<Vec<u32>>()).collect();
    }
    uniform(l, U::F, r, cols, n, v)
}
macro_rules! matrices {
    ($($n:ident($c:expr, $r:expr);)*) => {
        $(pub unsafe extern "system" fn $n(l: i32, n: i32, t: u8, p: *const f32) { unsafe { matrix(l, n, t, p, $c, $r) } })*
    };
}
matrices! {
    glUniformMatrix2fv(2, 2); glUniformMatrix3fv(3, 3); glUniformMatrix4fv(4, 4);
    glUniformMatrix2x3fv(2, 3); glUniformMatrix3x2fv(3, 2); glUniformMatrix2x4fv(2, 4); glUniformMatrix4x2fv(4, 2); glUniformMatrix3x4fv(3, 4); glUniformMatrix4x3fv(4, 3);
}

/// A uniform's value: its words and type.
fn get_uniform(p: u32, loc: i32) -> Option<(Vec<u32>, Ty)> {
    outside(|c| {
        let l = c.linked(p)?;
        let Some(&(ui, e)) = l.p.locations.get(loc as usize) else {
            c.err(GL_INVALID_OPERATION);
            return None;
        };
        let u = &l.p.uniforms[ui as usize];
        let k = u.ty.size();
        let at = u.at + e as usize * k;
        Some((l.vals[at..at + k].to_vec(), u.ty.clone()))
    })
}
fn numbers(v: Vec<u32>, t: &Ty) -> Vec<f64> {
    v.into_iter().map(|x| match t.b {
        B::Float => f32::from_bits(x) as f64,
        B::Uint => x as f64,
        B::Bool => (x != 0) as u32 as f64,
        _ => x as i32 as f64,
    }).collect()
}
pub unsafe extern "system" fn glGetUniformfv(p: u32, l: i32, out: *mut f32) {
    if let Some((v, t)) = get_uniform(p, l) {
        numbers(v, &t).iter().enumerate().for_each(|(i, x)| unsafe { *out.add(i) = *x as f32 });
    }
}
pub unsafe extern "system" fn glGetUniformiv(p: u32, l: i32, out: *mut i32) {
    if let Some((v, t)) = get_uniform(p, l) {
        numbers(v, &t).iter().enumerate().for_each(|(i, x)| unsafe { *out.add(i) = *x as i64 as i32 });
    }
}
pub unsafe extern "system" fn glGetUniformuiv(p: u32, l: i32, out: *mut u32) {
    if let Some((v, t)) = get_uniform(p, l) {
        numbers(v, &t).iter().enumerate().for_each(|(i, x)| unsafe { *out.add(i) = *x as i64 as u32 });
    }
}
