//! The objects of GL 1.5 to 3.3 besides textures and programs: buffers,
//! vertex arrays, samplers, renderbuffers, framebuffers, queries and sync
//! objects, and what contexts share.

use alloc::boxed::Box;
use alloc::collections::BTreeMap;
use alloc::vec;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicU32, AtomicU64, AtomicUsize, Ordering};

use crate::draw::Fetch;
use crate::fmt::{self, Base, Ifmt, K};
use crate::more::put;
use crate::prog::{ProgObj, ShaderObj};
use crate::rast::Surf;
use crate::tex::{self, Image, Params, TexObj, T_1DA, T_2DA, T_3D, T_CUBE, T_MSA};
use crate::*;

pub const MAX_SAMPLES: u32 = 4;
pub const MAX_COLOR: usize = 8;
pub const MAX_VERTEX_ATTRIBS: usize = 16;

#[link(name = "kernel32", kind = "raw-dylib")]
unsafe extern "system" {
    fn SwitchToThread() -> i32;
    fn GetCurrentThreadId() -> u32;
    fn QueryPerformanceCounter(t: *mut i64) -> i32;
    fn QueryPerformanceFrequency(t: *mut i64) -> i32;
}

/// Nanoseconds since some start.
pub fn now() -> u64 {
    let (mut t, mut f) = (0i64, 1i64);
    unsafe {
        QueryPerformanceCounter(&mut t);
        QueryPerformanceFrequency(&mut f);
    }
    (t as u128 * 1_000_000_000 / f.max(1) as u128) as u64
}

// -----| what contexts share |-----

#[derive(Default)]
pub struct Buf {
    pub data: Vec<u8>,
    pub usage: u32,
    /// The part mapped (offset, length) and its access bits.
    pub map: Option<(usize, usize, u32)>,
}

impl Buf {
    pub fn mapped(&self) -> bool {
        self.map.is_some()
    }
    /// Whether the mapped part has any of these bytes.
    fn mapped_at(&self, off: isize, len: isize) -> bool {
        self.map.is_some_and(|m| (off as usize) < m.0 + m.1 && m.0 < (off + len) as usize)
    }
}

/// Objects shared by contexts (wglShareLists, wglCreateContextAttribsARB).
/// While more than one context has them, a call holds `owner` (recursively)
/// for as long as it runs.
pub struct Share {
    pub refs: AtomicUsize,
    owner: AtomicU32,
    depth: AtomicU32,
    pub bufs: BTreeMap<u32, Box<Buf>>,
    pub tex: BTreeMap<u32, Option<Box<TexObj>>>,
    pub rbs: BTreeMap<u32, Option<Box<Image>>>,
    pub samplers: BTreeMap<u32, Params>,
    pub shaders: BTreeMap<u32, ShaderObj>,
    pub progs: BTreeMap<u32, Box<ProgObj>>,
    pub syncs: Vec<usize>,
    pub lists: BTreeMap<u32, alloc::sync::Arc<Vec<lists::Cmd>>>,
}

pub fn free_name<T>(m: &BTreeMap<u32, T>) -> u32 {
    let last = m.keys().next_back().copied().unwrap_or(0);
    if last < u32::MAX - 1 { last + 1 } else { (1..).find(|n| !m.contains_key(n)).unwrap_or(0) }
}

impl Share {
    pub fn new() -> Share {
        Share {
            refs: AtomicUsize::new(1),
            owner: AtomicU32::new(0),
            depth: AtomicU32::new(0),
            bufs: BTreeMap::new(),
            tex: BTreeMap::new(),
            rbs: BTreeMap::new(),
            samplers: BTreeMap::new(),
            shaders: BTreeMap::new(),
            progs: BTreeMap::new(),
            syncs: Vec::new(),
            lists: BTreeMap::new(),
        }
    }
    pub fn name_tex(&self) -> u32 {
        free_name(&self.tex)
    }
    pub fn lock(&self) -> bool {
        if self.refs.load(Ordering::Acquire) < 2 {
            return false;
        }
        let me = unsafe { GetCurrentThreadId() };
        if self.owner.load(Ordering::Acquire) != me {
            let mut n = 0;
            while self.owner.compare_exchange_weak(0, me, Ordering::Acquire, Ordering::Relaxed).is_err() {
                n += 1;
                if n > 64 {
                    unsafe { SwitchToThread() };
                }
            }
        }
        self.depth.fetch_add(1, Ordering::Relaxed);
        true
    }
    pub fn unlock(&self) {
        if self.depth.fetch_sub(1, Ordering::Relaxed) == 1 {
            self.owner.store(0, Ordering::Release);
        }
    }
}

// -----| this context's state |-----

#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Attach {
    /// 0 nothing, 1 a renderbuffer, 2 a texture.
    pub kind: u8,
    pub name: u32,
    pub level: i32,
    pub face: usize,
    pub layer: u32,
    /// Every layer (glFramebufferTexture).
    pub layered: bool,
}
pub const NO_ATTACH: Attach = Attach { kind: 0, name: 0, level: 0, face: 0, layer: 0, layered: false };

#[derive(Clone)]
pub struct Fbo {
    /// Colours, then depth and stencil.
    pub at: [Attach; MAX_COLOR + 2],
    pub draw: [u32; MAX_COLOR],
    pub read: u32,
}

impl Fbo {
    fn new() -> Fbo {
        let mut draw = [0; MAX_COLOR];
        draw[0] = 0x8CE0;
        Fbo { at: [NO_ATTACH; MAX_COLOR + 2], draw, read: 0x8CE0 }
    }
}

#[derive(Clone, Copy)]
pub struct Vao {
    pub arrays: [Array; NARR],
    pub elements: u32,
}

pub struct Query {
    pub target: u32,
    pub result: Box<AtomicU64>,
    pub active: bool,
    pub start: u64,
}

#[derive(Clone, Copy, Default)]
pub struct Range {
    pub buf: u32,
    pub off: usize,
    /// 0: the whole buffer.
    pub len: usize,
}

/// Transform feedback in progress: the mode, and bytes written so far.
#[derive(Clone, Copy)]
pub struct Tf {
    pub mode: u32,
    pub used: [usize; 4],
    pub prog: u32,
}

/// A texture environment's combiner (GL_COMBINE).
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Combine {
    pub rgb: u32,
    pub alpha: u32,
    pub src: [[u32; 3]; 2],
    pub op: [[u32; 3]; 2],
    pub scale: [u32; 2],
}
impl Combine {
    pub const fn new() -> Combine {
        Combine { rgb: 0x2100, alpha: 0x2100, src: [[0x1702, 0x8578, 0x8576]; 2], op: [[0x300, 0x300, 0x302], [0x302; 3]], scale: [1; 2] }
    }
}

#[derive(Clone, Copy, PartialEq)]
pub struct PointParams {
    pub min: f32,
    pub max: f32,
    pub fade: f32,
    pub atten: [f32; 3],
    pub lower: bool,
}

/// The parts glPushAttrib saves (attrib.rs).
#[derive(Clone)]
pub struct Saved {
    pub second: [f32; 4],
    pub fog_coord: f32,
    pub blend: [rast::Blend; MAX_COLOR],
    pub blend_color: [f32; 4],
    pub masks: [[bool; 4]; MAX_COLOR],
    pub blend_on: [bool; MAX_COLOR],
    pub back: [u32; 7],
    pub point: PointParams,
    pub coord_replace: [bool; UNITS],
    pub combine: [Combine; UNITS],
    pub lod_bias: [f32; UNITS],
    pub coverage: (f32, bool),
    pub sample_mask: u32,
    pub clamp: [u32; 3],
    pub fog_source: u32,
    pub color_control: u32,
    pub provoking_first: bool,
}

pub struct X {
    pub core: bool,
    pub forward: bool,
    pub debug: bool,
    /// The window has alpha (gdi32's third pixel format). GL 1.1's
    /// rasterizer can't keep it: the shader engine draws everything.
    pub alpha: bool,
    /// The buffers are in this DLL's memory (soft.rs), and drawing beyond
    /// GL 1.1 can happen.
    pub win: Option<crate::soft::Win>,
    pub s: Saved,
    pub bind: Vec<[u32; tex::TARGETS]>,
    pub tex0: [Option<Box<TexObj>>; tex::TARGETS],
    pub proxy: [Option<(i32, Image)>; tex::TARGETS],
    pub sampler: [u32; tex_units::ALL],
    pub prog: u32,
    pub cur: [[u32; 4]; MAX_VERTEX_ATTRIBS],
    pub cur_kind: [u32; MAX_VERTEX_ATTRIBS],
    /// Buffers bound by target (`buffer_slot`).
    pub bufs: [u32; 8],
    pub elements: u32,
    pub ubo: Vec<Range>,
    pub tfb: [Range; 4],
    pub vao: u32,
    pub vaos: BTreeMap<u32, Option<Box<Vao>>>,
    /// The default array object while another is bound.
    pub vao0: Option<Box<Vao>>,
    pub draw_fbo: u32,
    pub read_fbo: u32,
    pub fbos: BTreeMap<u32, Option<Fbo>>,
    pub rb: u32,
    pub queries: BTreeMap<u32, Option<Query>>,
    /// The running query of each kind (`query_slot`).
    pub running: [u32; 5],
    pub cond: Option<(u32, u32)>,
    pub tf: Option<Tf>,
    pub restart: u32,
    pub hints: [u32; 4],
    pub ffp: Vec<(Vec<u32>, alloc::sync::Arc<glsl::link::Program>)>,
    /// glBegin's vertices for the shader engine: the attributes kept.
    pub imm: Vec<[u32; 4]>,
    pub imm_slots: Option<Vec<usize>>,
}

pub mod tex_units {
    /// Fixed-function units, units a stage can use, all of them.
    pub const STAGE: usize = 16;
    pub const ALL: usize = 48;
}

const BLEND: rast::Blend = rast::Blend { on: false, eq: [0x8006; 2], src: [1; 2], dst: [0; 2] };

impl X {
    pub fn new() -> X {
        X {
            core: false,
            forward: false,
            debug: false, alpha: false,
            win: None,
            s: Saved {
                second: [0.0, 0.0, 0.0, 1.0],
                fog_coord: 0.0,
                blend: [BLEND; MAX_COLOR],
                blend_color: [0.0; 4],
                masks: [[true; 4]; MAX_COLOR],
                blend_on: [false; MAX_COLOR],
                back: [GL_ALWAYS, 0, !0, !0, GL_KEEP, GL_KEEP, GL_KEEP],
                point: PointParams { min: 1.0, max: 256.0, fade: 1.0, atten: [1.0, 0.0, 0.0], lower: false },
                coord_replace: [false; UNITS],
                combine: [Combine::new(); UNITS],
                lod_bias: [0.0; UNITS],
                coverage: (1.0, false),
                sample_mask: !0,
                clamp: [1, 0x891D, 0x891D],
                fog_source: 0x8452,
                color_control: 0x81F9,
                provoking_first: false,
            },
            bind: vec![[0; tex::TARGETS]; tex_units::ALL],
            tex0: Default::default(),
            proxy: Default::default(),
            sampler: [0; tex_units::ALL],
            prog: 0,
            cur: [[0, 0, 0, 0x3F80_0000]; MAX_VERTEX_ATTRIBS],
            cur_kind: [0x1406; MAX_VERTEX_ATTRIBS],
            bufs: [0; 8],
            elements: 0,
            ubo: vec![Range::default(); 42],
            tfb: [Range::default(); 4],
            vao: 0,
            vaos: BTreeMap::new(),
            vao0: None,
            draw_fbo: 0,
            read_fbo: 0,
            fbos: BTreeMap::new(),
            rb: 0,
            queries: BTreeMap::new(),
            running: [0; 5],
            cond: None,
            tf: None,
            restart: 0,
            hints: [0x1100; 4],
            ffp: Vec::new(),
            imm: Vec::new(),
            imm_slots: None,
        }
    }

    pub fn buf(&self, target: u32) -> u32 {
        if target == 0x8893 { self.elements } else { buffer_slot(target).map_or(0, |s| self.bufs[s]) }
    }
}

// -----| buffers |-----

fn buffer_slot(t: u32) -> Option<usize> {
    Some(match t {
        0x8892 => 0,
        0x88EB => 1,
        0x88EC => 2,
        0x8A11 => 3,
        0x8C8E => 4,
        0x8C2A => 5,
        0x8F36 => 6,
        0x8F37 => 7,
        _ => return None,
    })
}

impl Ctx {
    /// The buffer bound to `target`, after GL's checks.
    fn target_buf(&mut self, target: u32) -> Option<&'static mut Buf> {
        if target != 0x8893 && buffer_slot(target).is_none() {
            self.err(GL_INVALID_ENUM);
            return None;
        }
        let n = self.x.buf(target);
        let b = self.sh().bufs.get_mut(&n);
        if b.is_none() {
            self.err(GL_INVALID_OPERATION);
        }
        b.map(|b| &mut **b)
    }
}

unsafe fn gen(n: i32, out: *mut u32, f: impl Fn(&mut Ctx) -> u32) {
    outside(|c| {
        if n < 0 {
            return c.err(GL_INVALID_VALUE);
        }
        for i in 0..n as usize {
            unsafe { *out.add(i) = f(c) };
        }
    })
}
unsafe fn names(n: i32, p: *const u32) -> Vec<u32> {
    if n < 0 {
        with(|c| c.err(GL_INVALID_VALUE));
        return Vec::new();
    }
    (0..n as usize).map(|i| unsafe { *p.add(i) }).filter(|&x| x != 0).collect()
}

pub unsafe extern "system" fn glGenBuffers(n: i32, out: *mut u32) {
    unsafe {
        gen(n, out, |c| {
            let k = free_name(&c.sh().bufs);
            c.sh().bufs.insert(k, Box::new(Buf { usage: 0, ..Default::default() }));
            k
        })
    }
}

pub unsafe extern "system" fn glDeleteBuffers(n: i32, p: *const u32) {
    for b in unsafe { names(n, p) } {
        outside(|c| {
            c.flush();
            if c.sh().bufs.remove(&b).is_none() {
                return;
            }
            c.x.bufs.iter_mut().for_each(|x| if *x == b { *x = 0 });
            if c.x.elements == b {
                c.x.elements = 0;
            }
            c.arrays.iter_mut().for_each(|a| if a.buf == b { (a.buf, a.ptr) = (0, 0) });
            c.x.ubo.iter_mut().chain(c.x.tfb.iter_mut()).for_each(|r| if r.buf == b { *r = Range::default() });
        })
    }
}

pub extern "system" fn glIsBuffer(b: u32) -> u8 {
    with(|c| c.sh().bufs.get(&b).is_some_and(|b| b.usage != 0) as u8)
}

pub extern "system" fn glBindBuffer(target: u32, b: u32) {
    outside(|c| {
        let s = buffer_slot(target);
        if s.is_none() && target != 0x8893 {
            return c.err(GL_INVALID_ENUM);
        }
        if !c.name_buffer(b) {
            return;
        }
        match s {
            Some(4) if c.x.tf.is_some() => c.err(GL_INVALID_OPERATION),
            Some(s) => c.x.bufs[s] = b,
            None => c.x.elements = b,
        }
    })
}

impl Ctx {
    /// A buffer being bound: made now if the name is the program's own
    /// (compatibility profile only).
    fn name_buffer(&mut self, b: u32) -> bool {
        if b == 0 {
            return true;
        }
        let core = self.x.core;
        let sh = self.sh();
        if !sh.bufs.contains_key(&b) {
            if core {
                self.err(GL_INVALID_OPERATION);
                return false;
            }
            sh.bufs.insert(b, Box::default());
        }
        let b = sh.bufs.get_mut(&b).unwrap();
        if b.usage == 0 {
            b.usage = 0x88E4;
        }
        true
    }
}

fn bind_range(target: u32, index: u32, b: u32, off: isize, len: isize, whole: bool) {
    outside(|c| {
        let n = match target {
            0x8A11 => c.x.ubo.len(),
            0x8C8E => 4,
            _ => return c.err(GL_INVALID_ENUM),
        };
        let align = if target == 0x8A11 { 16 } else { 4 };
        if index as usize >= n || (!whole && b != 0 && (len <= 0 || off < 0 || off % align != 0 || (target == 0x8C8E && len % 4 != 0))) {
            return c.err(GL_INVALID_VALUE);
        }
        if target == 0x8C8E && c.x.tf.is_some() {
            return c.err(GL_INVALID_OPERATION);
        }
        if !c.name_buffer(b) {
            return;
        }
        let r = if whole || b == 0 { Range { buf: b, off: 0, len: 0 } } else { Range { buf: b, off: off as usize, len: len as usize } };
        if target == 0x8A11 { c.x.ubo[index as usize] = r } else { c.x.tfb[index as usize] = r }
        let s = buffer_slot(target).unwrap();
        c.x.bufs[s] = b;
    })
}
pub extern "system" fn glBindBufferBase(target: u32, index: u32, b: u32) {
    bind_range(target, index, b, 0, 0, true)
}
pub extern "system" fn glBindBufferRange(target: u32, index: u32, b: u32, off: isize, len: isize) {
    bind_range(target, index, b, off, len, false)
}

pub unsafe extern "system" fn glBufferData(target: u32, size: isize, p: *const u8, usage: u32) {
    outside(|c| {
        if !matches!(usage, 0x88E0..=0x88E2 | 0x88E4..=0x88E6 | 0x88E8..=0x88EA) {
            return c.err(GL_INVALID_ENUM);
        }
        if size < 0 {
            return c.err(GL_INVALID_VALUE);
        }
        c.flush();
        let Some(b) = c.target_buf(target) else { return };
        let n = size as usize;
        let mut v = Vec::new();
        if v.try_reserve_exact(n).is_err() {
            return c.err(0x505);
        }
        if p.is_null() { v.resize(n, 0) } else { v.extend_from_slice(unsafe { core::slice::from_raw_parts(p, n) }) }
        *b = Buf { data: v, usage, map: None };
    })
}

pub unsafe extern "system" fn glBufferSubData(target: u32, off: isize, size: isize, p: *const u8) {
    outside(|c| {
        c.flush();
        let Some(b) = c.target_buf(target) else { return };
        if off < 0 || size < 0 || off as usize + size as usize > b.data.len() {
            return c.err(GL_INVALID_VALUE);
        }
        if b.mapped_at(off, size) {
            return c.err(GL_INVALID_OPERATION);
        }
        unsafe { core::ptr::copy(p, b.data.as_mut_ptr().add(off as usize), size as usize) };
    })
}

pub unsafe extern "system" fn glGetBufferSubData(target: u32, off: isize, size: isize, p: *mut u8) {
    outside(|c| {
        c.flush();
        let Some(b) = c.target_buf(target) else { return };
        if off < 0 || size < 0 || off as usize + size as usize > b.data.len() {
            return c.err(GL_INVALID_VALUE);
        }
        if b.mapped_at(off, size) {
            return c.err(GL_INVALID_OPERATION);
        }
        unsafe { core::ptr::copy(b.data.as_ptr().add(off as usize), p, size as usize) };
    })
}

pub extern "system" fn glCopyBufferSubData(from: u32, to: u32, ro: isize, wo: isize, size: isize) {
    outside(|c| {
        c.flush();
        let (Some(a), Some(b)) = (c.target_buf(from), c.target_buf(to)) else { return };
        let (a, b) = (a as *mut Buf, b as *mut Buf);
        let (al, bl) = unsafe { ((*a).data.len(), (*b).data.len()) };
        if ro < 0 || wo < 0 || size < 0 || ro as usize + size as usize > al || wo as usize + size as usize > bl || (a == b && ro < wo + size && wo < ro + size) {
            return c.err(GL_INVALID_VALUE);
        }
        unsafe {
            if (*a).mapped_at(ro, size) || (*b).mapped_at(wo, size) {
                return c.err(GL_INVALID_OPERATION);
            }
            core::ptr::copy((*a).data.as_ptr().add(ro as usize), (*b).data.as_mut_ptr().add(wo as usize), size as usize);
        }
    })
}

/// A mapping of an empty buffer still needs an address.
static NOTHING: [u64; 2] = [0; 2];

pub extern "system" fn glMapBuffer(target: u32, access: u32) -> usize {
    outside(|c| {
        let bits = match access {
            0x88B8 => 1,
            0x88B9 => 2,
            0x88BA => 3,
            _ => {
                c.err(GL_INVALID_ENUM);
                return 0;
            }
        };
        c.flush();
        let Some(b) = c.target_buf(target) else { return 0 };
        if b.mapped() {
            c.err(GL_INVALID_OPERATION);
            return 0;
        }
        b.map = Some((0, b.data.len(), bits));
        if b.data.is_empty() { NOTHING.as_ptr() as usize } else { b.data.as_mut_ptr() as usize }
    })
}

pub extern "system" fn glMapBufferRange(target: u32, off: isize, len: isize, access: u32) -> usize {
    outside(|c| {
        c.flush();
        let Some(b) = c.target_buf(target) else { return 0 };
        if off < 0 || len < 0 || off as usize + len as usize > b.data.len() || access & !0x3F != 0 {
            c.err(GL_INVALID_VALUE);
            return 0;
        }
        // Read or write; the invalidating and unsynchronised bits only to
        // write; explicit flushes only when writing.
        if b.mapped() || len == 0 || access & 3 == 0 || (access & 1 != 0 && access & 0x2C != 0) || (access & 0x10 != 0 && access & 2 == 0) {
            c.err(GL_INVALID_OPERATION);
            return 0;
        }
        b.map = Some((off as usize, len as usize, access));
        unsafe { b.data.as_mut_ptr().add(off as usize) as usize }
    })
}

pub extern "system" fn glFlushMappedBufferRange(target: u32, off: isize, len: isize) {
    outside(|c| {
        let Some(b) = c.target_buf(target) else { return };
        match b.map {
            Some((_, n, a)) if a & 0x10 != 0 => {
                if off < 0 || len < 0 || off as usize + len as usize > n {
                    c.err(GL_INVALID_VALUE);
                }
            }
            _ => c.err(GL_INVALID_OPERATION),
        }
    })
}

pub extern "system" fn glUnmapBuffer(target: u32) -> u8 {
    outside(|c| {
        let Some(b) = c.target_buf(target) else { return 0 };
        if b.map.take().is_none() {
            c.err(GL_INVALID_OPERATION);
            return 0;
        }
        1
    })
}

fn buffer_param(target: u32, name: u32) -> Option<i64> {
    outside(|c| {
        let b = c.target_buf(target)?;
        let m = b.map;
        Some(match name {
            0x8764 => b.data.len() as i64,
            0x8765 => b.usage as i64,
            0x88BB => m.map_or(0x88BA, |m| [0x88BA, 0x88B8, 0x88B9, 0x88BA][m.2 as usize & 3]) as i64,
            0x88BC => m.is_some() as i64,
            0x911F => m.map_or(0, |m| m.2) as i64,
            0x9120 => m.map_or(0, |m| m.1) as i64,
            0x9121 => m.map_or(0, |m| m.0) as i64,
            _ => {
                c.err(GL_INVALID_ENUM);
                return None;
            }
        })
    })
}
pub unsafe extern "system" fn glGetBufferParameteriv(t: u32, n: u32, out: *mut i32) {
    if let Some(v) = buffer_param(t, n) {
        unsafe { *out = v as i32 }
    }
}
pub unsafe extern "system" fn glGetBufferParameteri64v(t: u32, n: u32, out: *mut i64) {
    if let Some(v) = buffer_param(t, n) {
        unsafe { *out = v }
    }
}
pub unsafe extern "system" fn glGetBufferPointerv(t: u32, n: u32, out: *mut usize) {
    outside(|c| {
        if n != 0x88BD {
            return c.err(GL_INVALID_ENUM);
        }
        if let Some(b) = c.target_buf(t) {
            unsafe { *out = b.map.map_or(0, |m| b.data.as_ptr() as usize + m.0) };
        }
    })
}

// -----| vertex attributes |-----

/// Generic attributes' arrays come after the fixed-function ones.
pub const A_GENERIC: usize = NARR - MAX_VERTEX_ATTRIBS;

fn attrib_pointer(i: u32, size: i32, kind: u32, norm: bool, int: bool, stride: i32, ptr: usize) {
    with(|c| {
        let bgra = size == 0x80E1;
        let packed = matches!(kind, 0x8368 | 0x8D9F);
        if i as usize >= MAX_VERTEX_ATTRIBS || stride < 0 || !((1..=4).contains(&size) || bgra) {
            return c.err(GL_INVALID_VALUE);
        }
        if !(matches!(kind, 0x1400..=0x1405) || (!int && (matches!(kind, 0x1406 | 0x140A | 0x140B) || packed))) {
            return c.err(GL_INVALID_ENUM);
        }
        if (bgra && (!norm || int || !(kind == GL_UNSIGNED_BYTE || packed))) || (packed && !(size == 4 || bgra)) {
            return c.err(GL_INVALID_OPERATION);
        }
        let buf = c.x.bufs[0];
        if c.x.core && (c.x.vao == 0 || (buf == 0 && ptr != 0)) {
            return c.err(GL_INVALID_OPERATION);
        }
        let a = &mut c.arrays[A_GENERIC + i as usize];
        *a = Array { on: a.on, divisor: a.divisor, size: if bgra { 4 } else { size }, kind, stride, ptr, buf, norm, int, bgra };
    })
}
pub extern "system" fn glVertexAttribPointer(i: u32, size: i32, kind: u32, norm: u8, stride: i32, ptr: usize) {
    attrib_pointer(i, size, kind, norm != 0, false, stride, ptr)
}
pub extern "system" fn glVertexAttribIPointer(i: u32, size: i32, kind: u32, stride: i32, ptr: usize) {
    if size == 0x80E1 {
        return with(|c| c.err(GL_INVALID_VALUE));
    }
    attrib_pointer(i, size, kind, false, true, stride, ptr)
}
fn enable_attrib(i: u32, on: bool) {
    with(|c| {
        if i as usize >= MAX_VERTEX_ATTRIBS {
            return c.err(GL_INVALID_VALUE);
        }
        if c.x.core && c.x.vao == 0 {
            return c.err(GL_INVALID_OPERATION);
        }
        c.arrays[A_GENERIC + i as usize].on = on;
    })
}
pub extern "system" fn glEnableVertexAttribArray(i: u32) {
    enable_attrib(i, true)
}
pub extern "system" fn glDisableVertexAttribArray(i: u32) {
    enable_attrib(i, false)
}
pub extern "system" fn glVertexAttribDivisor(i: u32, d: u32) {
    with(|c| if (i as usize) < MAX_VERTEX_ATTRIBS { c.arrays[A_GENERIC + i as usize].divisor = d } else { c.err(GL_INVALID_VALUE) })
}

impl Ctx {
    /// Array `i` as memory to fetch from (its values if it's off).
    pub(crate) fn fetch(&self, i: usize) -> Fetch {
        let a = &self.arrays[i];
        if !a.on {
            return Fetch::value(self.current_value(i));
        }
        let (base, len) = if a.buf != 0 {
            match self.sh().bufs.get(&a.buf) {
                // (An address must not be 0: that means no array.)
                Some(b) if a.ptr < b.data.len() => (b.data.as_ptr() as usize + a.ptr, b.data.len() - a.ptr),
                _ => (NOTHING.as_ptr() as usize, 0),
            }
        } else if a.ptr == 0 {
            (NOTHING.as_ptr() as usize, 0)
        } else {
            (a.ptr, usize::MAX - a.ptr)
        };
        let size = a.size as usize;
        let norm = if i >= A_GENERIC { a.norm } else { matches!(i, A_COLOR | A_NORMAL | A_SECOND) };
        Fetch {
            base,
            len,
            stride: if a.stride > 0 { a.stride as usize } else { Fetch::elem(a.kind, size) },
            size,
            kind: a.kind,
            norm,
            int: a.int,
            bgra: a.bgra,
            divisor: a.divisor,
            value: [0; 4],
        }
    }

    /// The current value of attribute `i`.
    pub(crate) fn current_value(&self, i: usize) -> [u32; 4] {
        let f = |v: [f32; 4]| v.map(f32::to_bits);
        match i {
            A_VERTEX => f([0.0, 0.0, 0.0, 1.0]),
            A_COLOR => f(self.color),
            A_NORMAL => f([self.normal[0], self.normal[1], self.normal[2], 1.0]),
            A_SECOND => f(self.x.s.second),
            A_FOG => f([self.x.s.fog_coord, 0.0, 0.0, 1.0]),
            i if i >= A_GENERIC => self.x.cur[i - A_GENERIC],
            i => f(self.tc[tc_unit(i)]),
        }
    }
}

/// Set generic attribute `i`; attribute 0 inside glBegin is glVertex.
pub fn attrib(i: u32, v: [u32; 4], kind: u32) {
    rec!(attrib(i, v, kind));
    with(|c| {
        if i as usize >= MAX_VERTEX_ATTRIBS {
            return c.err(GL_INVALID_VALUE);
        }
        c.x.cur[i as usize] = v;
        c.x.cur_kind[i as usize] = kind;
        if i == 0 && c.prim.is_some() && !c.x.core {
            c.vertex_in(v.map(|x| if kind == 0x1406 { f32::from_bits(x) } else { x as i32 as f32 }));
        }
    })
}

macro_rules! attribs {
    ($($n:ident($($p:ident),*): $t:ty, $f:expr;)*) => {
        $(pub extern "system" fn $n(i: u32, $($p: $t),*) {
            let v = [$($p),*];
            let f = $f;
            let g = |k: usize| if k < v.len() { f(v[k]) } else if k == 3 { 1.0f32 } else { 0.0 };
            attrib(i, [g(0), g(1), g(2), g(3)].map(f32::to_bits), 0x1406)
        })*
    };
}
macro_rules! attribs_v {
    ($($n:ident($t:ty, $c:expr), $f:expr;)*) => {
        $(pub unsafe extern "system" fn $n(i: u32, p: *const $t) {
            let f = $f;
            let g = |k: usize| if k < $c { f(unsafe { *p.add(k) }) } else if k == 3 { 1.0f32 } else { 0.0 };
            attrib(i, [g(0), g(1), g(2), g(3)].map(f32::to_bits), 0x1406)
        })*
    };
}
macro_rules! attribs_i {
    ($($n:ident($t:ty, $c:expr, $k:expr);)*) => {
        $(pub unsafe extern "system" fn $n(i: u32, p: *const $t) {
            let g = |k: usize| if k < $c { (unsafe { *p.add(k) }) as i32 as u32 } else { (k == 3) as u32 };
            attrib(i, [g(0), g(1), g(2), g(3)], $k)
        })*
    };
}
attribs! {
    glVertexAttrib1f(x): f32, |x| x; glVertexAttrib2f(x, y): f32, |x| x; glVertexAttrib3f(x, y, z): f32, |x| x; glVertexAttrib4f(x, y, z, w): f32, |x| x;
    glVertexAttrib1d(x): f64, |x| x as f32; glVertexAttrib2d(x, y): f64, |x| x as f32; glVertexAttrib3d(x, y, z): f64, |x| x as f32; glVertexAttrib4d(x, y, z, w): f64, |x| x as f32;
    glVertexAttrib1s(x): i16, |x| x as f32; glVertexAttrib2s(x, y): i16, |x| x as f32; glVertexAttrib3s(x, y, z): i16, |x| x as f32; glVertexAttrib4s(x, y, z, w): i16, |x| x as f32;
    glVertexAttrib4Nub(x, y, z, w): u8, |x| x as f32 / 255.0;
}
attribs_v! {
    glVertexAttrib1fv(f32, 1), |x| x; glVertexAttrib2fv(f32, 2), |x| x; glVertexAttrib3fv(f32, 3), |x| x; glVertexAttrib4fv(f32, 4), |x| x;
    glVertexAttrib1dv(f64, 1), |x| x as f32; glVertexAttrib2dv(f64, 2), |x| x as f32; glVertexAttrib3dv(f64, 3), |x| x as f32; glVertexAttrib4dv(f64, 4), |x| x as f32;
    glVertexAttrib1sv(i16, 1), |x| x as f32; glVertexAttrib2sv(i16, 2), |x| x as f32; glVertexAttrib3sv(i16, 3), |x| x as f32; glVertexAttrib4sv(i16, 4), |x| x as f32;
    glVertexAttrib4bv(i8, 4), |x| x as f32; glVertexAttrib4iv(i32, 4), |x| x as f32; glVertexAttrib4ubv(u8, 4), |x| x as f32;
    glVertexAttrib4usv(u16, 4), |x| x as f32; glVertexAttrib4uiv(u32, 4), |x| x as f32;
    glVertexAttrib4Nbv(i8, 4), |x| (2.0 * x as f32 + 1.0) / 255.0; glVertexAttrib4Nsv(i16, 4), |x| (2.0 * x as f32 + 1.0) / 65535.0;
    glVertexAttrib4Niv(i32, 4), |x| ((2.0 * x as f64 + 1.0) / 4294967295.0) as f32; glVertexAttrib4Nubv(u8, 4), |x| x as f32 / 255.0;
    glVertexAttrib4Nusv(u16, 4), |x| x as f32 / 65535.0; glVertexAttrib4Nuiv(u32, 4), |x| (x as f64 / 4294967295.0) as f32;
}
attribs_i! {
    glVertexAttribI1iv(i32, 1, 0x1404); glVertexAttribI2iv(i32, 2, 0x1404); glVertexAttribI3iv(i32, 3, 0x1404); glVertexAttribI4iv(i32, 4, 0x1404);
    glVertexAttribI1uiv(u32, 1, 0x1405); glVertexAttribI2uiv(u32, 2, 0x1405); glVertexAttribI3uiv(u32, 3, 0x1405); glVertexAttribI4uiv(u32, 4, 0x1405);
    glVertexAttribI4bv(i8, 4, 0x1404); glVertexAttribI4sv(i16, 4, 0x1404); glVertexAttribI4ubv(u8, 4, 0x1405); glVertexAttribI4usv(u16, 4, 0x1405);
}
pub extern "system" fn glVertexAttribI1i(i: u32, x: i32) { attrib(i, [x as u32, 0, 0, 1], 0x1404) }
pub extern "system" fn glVertexAttribI2i(i: u32, x: i32, y: i32) { attrib(i, [x as u32, y as u32, 0, 1], 0x1404) }
pub extern "system" fn glVertexAttribI3i(i: u32, x: i32, y: i32, z: i32) { attrib(i, [x as u32, y as u32, z as u32, 1], 0x1404) }
pub extern "system" fn glVertexAttribI4i(i: u32, x: i32, y: i32, z: i32, w: i32) { attrib(i, [x as u32, y as u32, z as u32, w as u32], 0x1404) }
pub extern "system" fn glVertexAttribI1ui(i: u32, x: u32) { attrib(i, [x, 0, 0, 1], 0x1405) }
pub extern "system" fn glVertexAttribI2ui(i: u32, x: u32, y: u32) { attrib(i, [x, y, 0, 1], 0x1405) }
pub extern "system" fn glVertexAttribI3ui(i: u32, x: u32, y: u32, z: u32) { attrib(i, [x, y, z, 1], 0x1405) }
pub extern "system" fn glVertexAttribI4ui(i: u32, x: u32, y: u32, z: u32, w: u32) { attrib(i, [x, y, z, w], 0x1405) }

/// Packed 2:10:10:10 values as floats; None for another type.
pub fn unpack_1010102(kind: u32, norm: bool, v: u32) -> Option<[f32; 4]> {
    if kind != 0x8368 && kind != 0x8D9F {
        with(|c| c.err(GL_INVALID_ENUM));
        return None;
    }
    let f = Fetch { base: &v as *const u32 as usize, len: 4, stride: 4, size: 4, kind, norm, int: false, bgra: false, divisor: 0, value: [0; 4] };
    Some(f.get(0).map(f32::from_bits))
}
fn attrib_p(i: u32, kind: u32, norm: u8, v: u32, n: usize) {
    if let Some(f) = unpack_1010102(kind, norm != 0, v) {
        let g = |k: usize| if k < n { f[k] } else if k == 3 { 1.0 } else { 0.0 };
        attrib(i, [g(0), g(1), g(2), g(3)].map(f32::to_bits), 0x1406)
    }
}
pub extern "system" fn glVertexAttribP1ui(i: u32, k: u32, n: u8, v: u32) { attrib_p(i, k, n, v, 1) }
pub extern "system" fn glVertexAttribP2ui(i: u32, k: u32, n: u8, v: u32) { attrib_p(i, k, n, v, 2) }
pub extern "system" fn glVertexAttribP3ui(i: u32, k: u32, n: u8, v: u32) { attrib_p(i, k, n, v, 3) }
pub extern "system" fn glVertexAttribP4ui(i: u32, k: u32, n: u8, v: u32) { attrib_p(i, k, n, v, 4) }
pub unsafe extern "system" fn glVertexAttribP1uiv(i: u32, k: u32, n: u8, v: *const u32) { attrib_p(i, k, n, unsafe { *v }, 1) }
pub unsafe extern "system" fn glVertexAttribP2uiv(i: u32, k: u32, n: u8, v: *const u32) { attrib_p(i, k, n, unsafe { *v }, 2) }
pub unsafe extern "system" fn glVertexAttribP3uiv(i: u32, k: u32, n: u8, v: *const u32) { attrib_p(i, k, n, unsafe { *v }, 3) }
pub unsafe extern "system" fn glVertexAttribP4uiv(i: u32, k: u32, n: u8, v: *const u32) { attrib_p(i, k, n, unsafe { *v }, 4) }

/// A generic attribute's parameter; the current value as bits.
fn get_attrib(i: u32, name: u32) -> Option<([u32; 4], bool, u32)> {
    with(|c| {
        if i as usize >= MAX_VERTEX_ATTRIBS {
            c.err(GL_INVALID_VALUE);
            return None;
        }
        let a = c.arrays[A_GENERIC + i as usize];
        let one = |v: u32| Some(([v, 0, 0, 0], false, 0));
        match name {
            0x8622 => one(a.on as u32),
            0x8623 => one(if a.bgra { 0x80E1 } else { a.size as u32 }),
            0x8624 => one(a.stride as u32),
            0x8625 => one(a.kind),
            0x886A => one(a.norm as u32),
            0x88FD => one(a.int as u32),
            0x88FE => one(a.divisor),
            0x889F => one(a.buf),
            0x8626 => Some((c.x.cur[i as usize], true, c.x.cur_kind[i as usize])),
            _ => {
                c.err(GL_INVALID_ENUM);
                None
            }
        }
    })
}
fn attrib_f64(i: u32, name: u32) -> Option<([f64; 4], usize)> {
    get_attrib(i, name).map(|(v, cur, k)| (v.map(|x| if cur && k == 0x1406 { f32::from_bits(x) as f64 } else if k == 0x1404 { x as i32 as f64 } else { x as f64 }), if cur { 4 } else { 1 }))
}
pub unsafe extern "system" fn glGetVertexAttribfv(i: u32, n: u32, out: *mut f32) { if let Some((v, k)) = attrib_f64(i, n) { put(out, &v, k) } }
pub unsafe extern "system" fn glGetVertexAttribdv(i: u32, n: u32, out: *mut f64) { if let Some((v, k)) = attrib_f64(i, n) { put(out, &v, k) } }
pub unsafe extern "system" fn glGetVertexAttribiv(i: u32, n: u32, out: *mut i32) { if let Some((v, k)) = attrib_f64(i, n) { put(out, &v, k) } }
pub unsafe extern "system" fn glGetVertexAttribIiv(i: u32, n: u32, out: *mut i32) {
    if let Some((v, cur, _)) = get_attrib(i, n) {
        (0..if cur { 4 } else { 1 }).for_each(|k| unsafe { *out.add(k) = v[k] as i32 });
    }
}
pub unsafe extern "system" fn glGetVertexAttribIuiv(i: u32, n: u32, out: *mut u32) { unsafe { glGetVertexAttribIiv(i, n, out as *mut i32) } }
pub unsafe extern "system" fn glGetVertexAttribPointerv(i: u32, n: u32, out: *mut usize) {
    with(|c| {
        if n != 0x8645 {
            return c.err(GL_INVALID_ENUM);
        }
        if i as usize >= MAX_VERTEX_ATTRIBS {
            return c.err(GL_INVALID_VALUE);
        }
        unsafe { *out = c.arrays[A_GENERIC + i as usize].ptr };
    })
}

// -----| vertex array objects |-----

pub unsafe extern "system" fn glGenVertexArrays(n: i32, out: *mut u32) {
    unsafe {
        gen(n, out, |c| {
            let k = free_name(&c.x.vaos);
            c.x.vaos.insert(k, None);
            k
        })
    }
}
pub extern "system" fn glBindVertexArray(v: u32) {
    outside(|c| {
        if v != 0 && !c.x.vaos.contains_key(&v) {
            return c.err(GL_INVALID_OPERATION);
        }
        let was = Box::new(Vao { arrays: c.arrays, elements: c.x.elements });
        if c.x.vao == 0 { c.x.vao0 = Some(was) } else if let Some(s) = c.x.vaos.get_mut(&c.x.vao) { *s = Some(was) }
        let new = if v == 0 { c.x.vao0.as_deref().copied() } else { c.x.vaos.get(&v).and_then(|v| v.as_deref().copied()) };
        let new = new.unwrap_or(Vao { arrays: new_arrays(), elements: 0 });
        c.arrays = new.arrays;
        c.x.elements = new.elements;
        c.x.vao = v;
        if v != 0 {
            c.x.vaos.insert(v, Some(Box::new(new)));
        }
    })
}
pub unsafe extern "system" fn glDeleteVertexArrays(n: i32, p: *const u32) {
    for v in unsafe { names(n, p) } {
        if with(|c| c.x.vao == v) {
            glBindVertexArray(0);
        }
        outside(|c| {
            c.x.vaos.remove(&v);
        })
    }
}
pub extern "system" fn glIsVertexArray(v: u32) -> u8 {
    with(|c| (c.x.vao == v && v != 0 || c.x.vaos.get(&v).is_some_and(|v| v.is_some())) as u8)
}

// -----| samplers |-----

pub unsafe extern "system" fn glGenSamplers(n: i32, out: *mut u32) {
    unsafe {
        gen(n, out, |c| {
            let k = free_name(&c.sh().samplers);
            c.sh().samplers.insert(k, Params::new(false));
            k
        })
    }
}
pub unsafe extern "system" fn glDeleteSamplers(n: i32, p: *const u32) {
    for s in unsafe { names(n, p) } {
        outside(|c| {
            c.sh().samplers.remove(&s);
            c.x.sampler.iter_mut().for_each(|x| if *x == s { *x = 0 });
        })
    }
}
pub extern "system" fn glIsSampler(s: u32) -> u8 {
    with(|c| c.sh().samplers.contains_key(&s) as u8)
}
pub extern "system" fn glBindSampler(unit: u32, s: u32) {
    outside(|c| {
        if unit as usize >= tex_units::ALL {
            return c.err(GL_INVALID_VALUE);
        }
        if s != 0 && !c.sh().samplers.contains_key(&s) {
            return c.err(GL_INVALID_OPERATION);
        }
        c.flush();
        c.x.sampler[unit as usize] = s;
    })
}
fn sampler_param(s: u32, name: u32, v: tex::Val4, one: bool) {
    outside(|c| {
        if one && tex::values(name) == 4 {
            return c.err(GL_INVALID_ENUM);
        }
        c.flush();
        let core = c.x.core;
        let Some(p) = c.sh().samplers.get_mut(&s) else { return c.err(GL_INVALID_VALUE) };
        match tex::set_param(p, name, &v, core, false) {
            Some(Ok(())) => {}
            Some(Err(e)) => c.err(e),
            None => c.err(GL_INVALID_ENUM),
        }
    })
}
unsafe fn four<T: Copy + Default>(name: u32, v: *const T) -> [T; 4] {
    let n = tex::values(name);
    core::array::from_fn(|i| if i < n { unsafe { *v.add(i) } } else { T::default() })
}
pub extern "system" fn glSamplerParameteri(s: u32, n: u32, v: i32) { sampler_param(s, n, tex::from_i([v, 0, 0, 0]), true) }
pub extern "system" fn glSamplerParameterf(s: u32, n: u32, v: f32) { sampler_param(s, n, tex::from_f([v, 0.0, 0.0, 0.0]), true) }
pub unsafe extern "system" fn glSamplerParameteriv(s: u32, n: u32, v: *const i32) { sampler_param(s, n, tex::from_i(unsafe { four(n, v) }), false) }
pub unsafe extern "system" fn glSamplerParameterfv(s: u32, n: u32, v: *const f32) { sampler_param(s, n, tex::from_f(unsafe { four(n, v) }), false) }
pub unsafe extern "system" fn glSamplerParameterIiv(s: u32, n: u32, v: *const i32) { sampler_param(s, n, tex::Val4 { raw: true, ..tex::from_i(unsafe { four(n, v) }) }, false) }
pub unsafe extern "system" fn glSamplerParameterIuiv(s: u32, n: u32, v: *const u32) { unsafe { glSamplerParameterIiv(s, n, v as *const i32) } }
fn sampler_get(s: u32, name: u32, raw: bool) -> Option<[f64; 4]> {
    with(|c| {
        let Some(p) = c.sh().samplers.get(&s) else {
            c.err(GL_INVALID_VALUE);
            return None;
        };
        let r = if raw && name == 0x1004 { Some(p.border.map(|b| b as i32 as f64)) } else { tex::get_param(p, name) };
        if r.is_none() {
            c.err(GL_INVALID_ENUM);
        }
        r
    })
}
pub unsafe extern "system" fn glGetSamplerParameteriv(s: u32, n: u32, out: *mut i32) { if let Some(v) = sampler_get(s, n, false) { put(out, &tex::border_int(n, v), tex::values(n)) } }
pub unsafe extern "system" fn glGetSamplerParameterfv(s: u32, n: u32, out: *mut f32) { if let Some(v) = sampler_get(s, n, false) { put(out, &v, tex::values(n)) } }
pub unsafe extern "system" fn glGetSamplerParameterIiv(s: u32, n: u32, out: *mut i32) { if let Some(v) = sampler_get(s, n, true) { put(out, &v, tex::values(n)) } }
pub unsafe extern "system" fn glGetSamplerParameterIuiv(s: u32, n: u32, out: *mut u32) { unsafe { glGetSamplerParameterIiv(s, n, out as *mut i32) } }

// -----| renderbuffers |-----

pub unsafe extern "system" fn glGenRenderbuffers(n: i32, out: *mut u32) {
    unsafe {
        gen(n, out, |c| {
            let k = free_name(&c.sh().rbs);
            c.sh().rbs.insert(k, None);
            k
        })
    }
}
/// A renderbuffer before it has storage.
fn empty_image() -> Image {
    Image::new(fmt::internal(GL_RGBA).unwrap(), GL_RGBA, 0, 0, 1, 0)
}
pub extern "system" fn glBindRenderbuffer(target: u32, rb: u32) {
    outside(|c| {
        if target != 0x8D41 {
            return c.err(GL_INVALID_ENUM);
        }
        if rb != 0 {
            if c.x.core && !c.sh().rbs.contains_key(&rb) {
                return c.err(GL_INVALID_OPERATION);
            }
            c.sh().rbs.entry(rb).or_insert(None).get_or_insert_with(|| Box::new(empty_image()));
        }
        c.x.rb = rb;
    })
}
pub unsafe extern "system" fn glDeleteRenderbuffers(n: i32, p: *const u32) {
    for r in unsafe { names(n, p) } {
        outside(|c| {
            c.flush();
            c.detach(1, r);
            c.sh().rbs.remove(&r);
            if c.x.rb == r {
                c.x.rb = 0;
            }
        })
    }
}
pub extern "system" fn glIsRenderbuffer(r: u32) -> u8 {
    with(|c| c.sh().rbs.get(&r).is_some_and(|r| r.is_some()) as u8)
}
pub extern "system" fn glRenderbufferStorageMultisample(target: u32, samples: i32, ifmt: u32, w: i32, h: i32) {
    outside(|c| {
        if target != 0x8D41 {
            return c.err(GL_INVALID_ENUM);
        }
        let Some(i) = fmt::internal(ifmt).filter(|i| i.render && !(1..=4).contains(&ifmt)) else { return c.err(GL_INVALID_ENUM) };
        if w < 0 || h < 0 || w > tex::MAX_SIZE || h > tex::MAX_SIZE || samples < 0 || samples > MAX_SAMPLES as i32 {
            return c.err(if samples > MAX_SAMPLES as i32 && i.f.integer() { GL_INVALID_OPERATION } else { GL_INVALID_VALUE });
        }
        let n = c.x.rb;
        c.flush();
        let Some(r) = c.sh().rbs.get_mut(&n) else { return c.err(GL_INVALID_OPERATION) };
        *r = Some(Box::new(Image::new(i, ifmt, w as u32, h as u32, 1, if samples > 1 { 4 } else { samples as u32 })));
    })
}
pub extern "system" fn glRenderbufferStorage(target: u32, ifmt: u32, w: i32, h: i32) {
    glRenderbufferStorageMultisample(target, 0, ifmt, w, h)
}
pub unsafe extern "system" fn glGetRenderbufferParameteriv(target: u32, name: u32, out: *mut i32) {
    outside(|c| {
        if target != 0x8D41 {
            return c.err(GL_INVALID_ENUM);
        }
        let n = c.x.rb;
        let Some(Some(r)) = c.sh().rbs.get(&n) else { return c.err(GL_INVALID_OPERATION) };
        let v = match name {
            0x8D42 => r.w,
            0x8D43 => r.h,
            0x8D44 => r.asked,
            0x8CAB => r.samples,
            0x8D50..=0x8D53 => r.i.bits[name as usize - 0x8D50] as u32,
            0x8D54 => r.i.bits[6] as u32,
            0x8D55 => r.i.bits[7] as u32,
            _ => return c.err(GL_INVALID_ENUM),
        };
        unsafe { *out = v as i32 };
    })
}

// -----| framebuffers |-----

pub unsafe extern "system" fn glGenFramebuffers(n: i32, out: *mut u32) {
    unsafe {
        gen(n, out, |c| {
            let k = free_name(&c.x.fbos);
            c.x.fbos.insert(k, None);
            k
        })
    }
}
pub extern "system" fn glBindFramebuffer(target: u32, f: u32) {
    outside(|c| {
        if !matches!(target, 0x8D40 | 0x8CA8 | 0x8CA9) {
            return c.err(GL_INVALID_ENUM);
        }
        c.flush();
        if f != 0 {
            if c.x.core && !c.x.fbos.contains_key(&f) {
                return c.err(GL_INVALID_OPERATION);
            }
            c.x.fbos.entry(f).or_insert(None).get_or_insert_with(Fbo::new);
        }
        if target != 0x8CA8 {
            c.x.draw_fbo = f;
        }
        if target != 0x8CA9 {
            c.x.read_fbo = f;
        }
    })
}
pub unsafe extern "system" fn glDeleteFramebuffers(n: i32, p: *const u32) {
    for f in unsafe { names(n, p) } {
        outside(|c| {
            c.flush();
            c.x.fbos.remove(&f);
            if c.x.draw_fbo == f {
                c.x.draw_fbo = 0;
            }
            if c.x.read_fbo == f {
                c.x.read_fbo = 0;
            }
        })
    }
}
pub extern "system" fn glIsFramebuffer(f: u32) -> u8 {
    with(|c| c.x.fbos.get(&f).is_some_and(|f| f.is_some()) as u8)
}

/// An attachment point's places in `Fbo::at`.
fn attach_slots(a: u32) -> Option<Vec<usize>> {
    match a {
        0x8CE0..=0x8CE7 => Some(vec![a as usize - 0x8CE0]),
        0x8D00 => Some(vec![MAX_COLOR]),
        0x8D20 => Some(vec![MAX_COLOR + 1]),
        0x821A => Some(vec![MAX_COLOR, MAX_COLOR + 1]),
        _ => None,
    }
}

impl Ctx {
    pub(crate) fn fbo(&mut self, target: u32) -> Option<&mut Fbo> {
        let n = match target {
            0x8D40 | 0x8CA9 => self.x.draw_fbo,
            0x8CA8 => self.x.read_fbo,
            _ => {
                self.err(GL_INVALID_ENUM);
                return None;
            }
        };
        if n == 0 {
            self.err(GL_INVALID_OPERATION);
            return None;
        }
        self.x.fbos.get_mut(&n)?.as_mut()
    }

    fn attach(&mut self, target: u32, at: u32, a: Attach) {
        if !matches!(target, 0x8D40 | 0x8CA8 | 0x8CA9) {
            return self.err(GL_INVALID_ENUM);
        }
        let Some(s) = attach_slots(at) else {
            return self.err(if (0x8CE8..=0x8CFF).contains(&at) { GL_INVALID_OPERATION } else { GL_INVALID_ENUM });
        };
        self.flush();
        if let Some(f) = self.fbo(target) {
            s.iter().for_each(|&s| f.at[s] = a);
        }
    }

    /// A deleted object leaves the bound framebuffers.
    fn detach(&mut self, kind: u8, name: u32) {
        for f in [self.x.draw_fbo, self.x.read_fbo] {
            if let Some(Some(f)) = self.x.fbos.get_mut(&f) {
                f.at.iter_mut().for_each(|a| if a.kind == kind && a.name == name { *a = NO_ATTACH });
            }
        }
    }
    pub(crate) fn detach_texture(&mut self, name: u32) {
        self.detach(2, name)
    }

    /// The image an attachment names.
    fn attached(&self, a: &Attach) -> Option<&'static mut Image> {
        match a.kind {
            1 => self.sh().rbs.get_mut(&a.name)?.as_deref_mut(),
            2 => {
                let t = self.sh().tex.get_mut(&a.name)?.as_deref_mut()?;
                t.level_mut(a.face, a.level as usize)
            }
            _ => None,
        }
    }

    pub(crate) fn attachment_bits(&self, a: &Attach) -> Option<[u8; 8]> {
        self.attached(a).map(|i| i.i.bits)
    }

    /// Why framebuffer `n` can't be used, or GL_FRAMEBUFFER_COMPLETE.
    pub(crate) fn fbo_status(&self, n: u32) -> u32 {
        const OK: u32 = 0x8CD5;
        if n == 0 {
            return OK;
        }
        let Some(Some(f)) = self.x.fbos.get(&n) else { return 0x8CD6 };
        let mut samples = None;
        let mut layered = None;
        for (i, a) in f.at.iter().enumerate() {
            if a.kind == 0 {
                continue;
            }
            let Some(img) = self.attached(a) else { return 0x8CD6 };
            let depth = matches!(img.i.base, Base::Depth | Base::DepthStencil);
            let right = match i {
                MAX_COLOR => depth,
                i if i > MAX_COLOR => matches!(img.i.base, Base::DepthStencil | Base::Stencil),
                _ => !depth && img.i.base != Base::Stencil && img.i.render,
            };
            if img.w == 0 || img.h == 0 || !right || (a.kind == 2 && a.layer >= img.d.max(if img.d == 1 { img.h } else { 0 })) {
                return 0x8CD6;
            }
            if *samples.get_or_insert(img.samples.max(1)) != img.samples.max(1) {
                return 0x8D56;
            }
            if *layered.get_or_insert(a.layered) != a.layered {
                return 0x8DA8;
            }
        }
        if samples.is_none() {
            return 0x8CD7;
        }
        let missing = |b: u32| b != 0 && f.at.get(b.wrapping_sub(0x8CE0) as usize).is_none_or(|a| a.kind == 0);
        if f.draw.iter().any(|&b| missing(b)) {
            return 0x8CDB;
        }
        if missing(f.read) {
            return 0x8CDC;
        }
        let (d, s) = (&f.at[MAX_COLOR], &f.at[MAX_COLOR + 1]);
        if d.kind != 0 && s.kind != 0 && (d.kind, d.name) != (s.kind, s.name) {
            return 0x8CDD;
        }
        OK
    }

    /// An attached image as a surface; `stencil` its stencil half.
    pub(crate) fn surface(&self, a: &Attach, stencil: bool) -> Option<Surf> {
        let img = self.attached(a)?;
        let own = img.i.base == Base::Stencil;
        let alone = stencil && !own;
        let f = if stencil { fmt::Fmt::new(K::Stencil, 1) } else { img.i.f };
        let ns = img.samples.max(1) as usize;
        let one_d = a.kind == 2 && self.sh().tex.get(&a.name)?.as_ref()?.target == T_1DA;
        let row = img.w as usize * f.size() * ns;
        let p = if alone { img.stencil.as_mut_ptr() } else { img.data.as_mut_ptr() };
        // (A 1D array's layers are its rows.)
        let (h, layers, layer) = if one_d { (1, img.h, row) } else { (img.h, img.d, row * img.h as usize) };
        let (first, mut layers) = if a.layered { (0, layers) } else { (a.layer as usize, 1) };
        // A cube's faces lie apart in memory.
        let mut cube = None;
        if a.layered && self.sh().tex.get(&a.name)?.as_ref()?.target == T_CUBE {
            let mut p = [core::ptr::null_mut(); 6];
            for (face, p) in p.iter_mut().enumerate() {
                let i = self.attached(&Attach { face, layered: false, ..*a })?;
                if (i.w, i.h, i.i.id) != (img.w, img.h, img.i.id) {
                    return None;
                }
                *p = if alone { i.stencil.as_mut_ptr() } else { i.data.as_mut_ptr() };
            }
            cube = Some(p);
            layers = 6;
        }
        Some(Surf {
            p: unsafe { p.add(first * layer) },
            row: row as isize,
            layer: layer as isize,
            layers,
            f,
            base: if stencil { Base::Stencil } else { img.i.base },
            w: img.w as i32,
            h: h as i32,
            samples: ns as i32,
            srgb: false,
            cube,
        })
    }
}

pub extern "system" fn glCheckFramebufferStatus(target: u32) -> u32 {
    outside(|c| match target {
        0x8D40 | 0x8CA9 => c.fbo_status(c.x.draw_fbo),
        0x8CA8 => c.fbo_status(c.x.read_fbo),
        _ => {
            c.err(GL_INVALID_ENUM);
            0
        }
    })
}

pub extern "system" fn glFramebufferRenderbuffer(target: u32, at: u32, rt: u32, rb: u32) {
    outside(|c| {
        if rt != 0x8D41 {
            return c.err(GL_INVALID_ENUM);
        }
        if rb != 0 && !c.sh().rbs.get(&rb).is_some_and(|r| r.is_some()) {
            return c.err(GL_INVALID_OPERATION);
        }
        c.attach(target, at, if rb == 0 { NO_ATTACH } else { Attach { kind: 1, name: rb, ..NO_ATTACH } });
    })
}

/// `want`: the texture target named, if the call has one.
fn fb_texture(target: u32, at: u32, want: Option<(u32, u32)>, t: u32, level: i32, layer: Option<i32>) {
    outside(|c| {
        if t == 0 {
            return c.attach(target, at, NO_ATTACH);
        }
        let Some(Some(o)) = c.sh().tex.get(&t) else { return c.err(if want.is_some() { GL_INVALID_OPERATION } else { GL_INVALID_VALUE }) };
        let mut a = Attach { kind: 2, name: t, level, ..NO_ATTACH };
        if level < 0 || level >= sample::LEVELS as i32 {
            return c.err(GL_INVALID_VALUE);
        }
        if let Some((dims, tt)) = want {
            let ok = tex::image_target(tt).filter(|x| !x.2 && x.0 == o.target).filter(|x| match dims {
                1 => x.0 == tex::T_1D,
                2 => matches!(x.0, tex::T_2D | tex::T_RECT | T_CUBE | tex::T_MS),
                _ => x.0 == T_3D,
            });
            let Some(x) = ok else { return c.err(GL_INVALID_OPERATION) };
            a.face = x.1;
        }
        match layer {
            Some(l) => {
                if l < 0 {
                    return c.err(GL_INVALID_VALUE);
                }
                if want.is_none() && !matches!(o.target, T_3D | T_1DA | T_2DA | T_MSA) {
                    return c.err(GL_INVALID_OPERATION);
                }
                a.layer = l as u32;
            }
            // glFramebufferTexture: every layer.
            None if want.is_none() => a.layered = matches!(o.target, T_3D | T_1DA | T_2DA | T_MSA | T_CUBE),
            None => {}
        }
        c.attach(target, at, a);
    })
}
pub extern "system" fn glFramebufferTexture1D(target: u32, at: u32, tt: u32, t: u32, level: i32) { fb_texture(target, at, Some((1, tt)), t, level, None) }
pub extern "system" fn glFramebufferTexture2D(target: u32, at: u32, tt: u32, t: u32, level: i32) { fb_texture(target, at, Some((2, tt)), t, level, None) }
pub extern "system" fn glFramebufferTexture3D(target: u32, at: u32, tt: u32, t: u32, level: i32, layer: i32) { fb_texture(target, at, Some((3, tt)), t, level, Some(layer)) }
pub extern "system" fn glFramebufferTextureLayer(target: u32, at: u32, t: u32, level: i32, layer: i32) { fb_texture(target, at, None, t, level, Some(layer)) }
pub extern "system" fn glFramebufferTexture(target: u32, at: u32, t: u32, level: i32) { fb_texture(target, at, None, t, level, None) }

pub unsafe extern "system" fn glGetFramebufferAttachmentParameteriv(target: u32, at: u32, name: u32, out: *mut i32) {
    outside(|c| {
        let n = match target {
            0x8D40 | 0x8CA9 => c.x.draw_fbo,
            0x8CA8 => c.x.read_fbo,
            _ => return c.err(GL_INVALID_ENUM),
        };
        let bits;
        let mut a = NO_ATTACH;
        let mut kind = 0x8C17;
        if n == 0 {
            // The window's: its colour, depth and stencil buffers.
            bits = match at {
                0x400..=0x405 => [8, 8, 8, if c.x.alpha { 8 } else { 0 }, 0, 0, 0, 0],
                0x1801 | 0x8D00 => [0, 0, 0, 0, 0, 0, 24, 0],
                0x1802 | 0x8D20 => [0, 0, 0, 0, 0, 0, 0, 8],
                _ => return c.err(GL_INVALID_ENUM),
            };
        } else {
            let Some(s) = attach_slots(at) else { return c.err(GL_INVALID_ENUM) };
            let Some(Some(f)) = c.x.fbos.get(&n) else { return };
            a = f.at[s[0]];
            if s.len() == 2 && f.at[s[1]] != a {
                return c.err(GL_INVALID_OPERATION);
            }
            let i = c.attached(&a).map(|i| i.i);
            bits = i.map_or([0; 8], |i| i.bits);
            kind = i.map_or(0, |i: &Ifmt| match i.f.k {
                K::F16 | K::F32 | K::Rg11b10 | K::D32f => 0x1406,
                K::S8 | K::S16 => 0x8F9C,
                K::I8 | K::I16 | K::I32 => 0x1404,
                K::UI8 | K::UI16 | K::UI32 | K::Rgb10A2ui => 0x1405,
                K::Stencil => 0x1900,
                _ => 0x8C17,
            });
            if a.kind == 0 && name != 0x8CD0 {
                if name == 0x8CD1 {
                    unsafe { *out = 0 };
                    return;
                }
                return c.err(GL_INVALID_OPERATION);
            }
        }
        let srgb = c.attached(&a).is_some_and(|i| i.i.f.k == K::Srgb);
        let v = match name {
            0x8CD0 => if n == 0 { 0x8218 } else { [0, 0x8D41, GL_TEXTURE][a.kind as usize] },
            0x8CD1 => a.name,
            0x8CD2 => a.level as u32,
            0x8CD3 => {
                let cube = a.kind == 2 && c.sh().tex.get(&a.name).is_some_and(|t| t.as_ref().is_some_and(|t| t.target == T_CUBE));
                if cube { 0x8515 + a.face as u32 } else { 0 }
            }
            0x8CD4 => a.layer,
            0x8DA7 => a.layered as u32,
            0x8210 => if srgb { 0x8C40 } else { 0x2601 },
            0x8211 => kind,
            0x8212..=0x8215 => bits[name as usize - 0x8212] as u32,
            0x8216 => bits[6] as u32,
            0x8217 => bits[7] as u32,
            _ => return c.err(GL_INVALID_ENUM),
        };
        unsafe { *out = v as i32 };
    })
}

// -----| queries |-----

fn query_slot(t: u32) -> Option<usize> {
    Some(match t {
        0x8914 => 0,
        0x8C2F => 1,
        0x8C87 => 2,
        0x8C88 => 3,
        0x88BF => 4,
        _ => return None,
    })
}
pub unsafe extern "system" fn glGenQueries(n: i32, out: *mut u32) {
    unsafe {
        gen(n, out, |c| {
            let k = free_name(&c.x.queries);
            c.x.queries.insert(k, None);
            k
        })
    }
}
pub unsafe extern "system" fn glDeleteQueries(n: i32, p: *const u32) {
    for q in unsafe { names(n, p) } {
        outside(|c| {
            c.x.queries.remove(&q);
            c.x.running.iter_mut().for_each(|r| if *r == q { *r = 0 });
        })
    }
}
pub extern "system" fn glIsQuery(q: u32) -> u8 {
    with(|c| c.x.queries.get(&q).is_some_and(|q| q.is_some()) as u8)
}
pub extern "system" fn glBeginQuery(target: u32, q: u32) {
    outside(|c| {
        let Some(s) = query_slot(target) else { return c.err(GL_INVALID_ENUM) };
        let busy = c.x.running[s] != 0 || (s < 2 && c.x.running[1 - s] != 0) || c.x.running.contains(&q);
        if busy || q == 0 || (c.x.core && !c.x.queries.contains_key(&q)) || c.x.queries.get(&q).is_some_and(|o| o.as_ref().is_some_and(|o| o.target != target)) {
            return c.err(GL_INVALID_OPERATION);
        }
        // Counting pixels takes the shader engine.
        c.flush();
        c.migrate();
        c.x.queries.insert(q, Some(Query { target, result: Box::new(AtomicU64::new(0)), active: true, start: now() }));
        c.x.running[s] = q;
    })
}
pub extern "system" fn glEndQuery(target: u32) {
    outside(|c| {
        let Some(s) = query_slot(target) else { return c.err(GL_INVALID_ENUM) };
        c.flush();
        let q = core::mem::replace(&mut c.x.running[s], 0);
        match c.x.queries.get_mut(&q) {
            Some(Some(q)) => {
                q.active = false;
                if s == 4 {
                    q.result.store(now() - q.start, Ordering::Relaxed);
                }
            }
            _ => c.err(GL_INVALID_OPERATION),
        }
    })
}
pub extern "system" fn glQueryCounter(q: u32, target: u32) {
    outside(|c| {
        if target != 0x8E28 {
            return c.err(GL_INVALID_ENUM);
        }
        if !c.x.queries.contains_key(&q) || c.x.running.contains(&q) || c.x.queries[&q].as_ref().is_some_and(|q| q.target != target) {
            return c.err(GL_INVALID_OPERATION);
        }
        c.flush();
        c.x.queries.insert(q, Some(Query { target, result: Box::new(AtomicU64::new(now())), active: false, start: 0 }));
    })
}
pub unsafe extern "system" fn glGetQueryiv(target: u32, name: u32, out: *mut i32) {
    outside(|c| {
        let s = query_slot(target);
        if s.is_none() && target != 0x8E28 {
            return c.err(GL_INVALID_ENUM);
        }
        let v = match name {
            0x8864 => if s == Some(1) { 1 } else { 64 },
            0x8865 => s.map_or(0, |s| c.x.running[s]),
            _ => return c.err(GL_INVALID_ENUM),
        };
        unsafe { *out = v as i32 };
    })
}
fn query_value(q: u32, name: u32) -> Option<u64> {
    outside(|c| {
        let Some(Some(o)) = c.x.queries.get(&q) else {
            c.err(GL_INVALID_OPERATION);
            return None;
        };
        if o.active {
            c.err(GL_INVALID_OPERATION);
            return None;
        }
        // Results are there as soon as the query ends.
        match name {
            0x8866 => {
                let v = o.result.load(Ordering::Relaxed);
                Some(if o.target == 0x8C2F { (v != 0) as u64 } else { v })
            }
            0x8867 => Some(1),
            _ => {
                c.err(GL_INVALID_ENUM);
                None
            }
        }
    })
}
pub unsafe extern "system" fn glGetQueryObjectiv(q: u32, n: u32, out: *mut i32) { if let Some(v) = query_value(q, n) { unsafe { *out = v.min(i32::MAX as u64) as i32 } } }
pub unsafe extern "system" fn glGetQueryObjectuiv(q: u32, n: u32, out: *mut u32) { if let Some(v) = query_value(q, n) { unsafe { *out = v.min(u32::MAX as u64) as u32 } } }
pub unsafe extern "system" fn glGetQueryObjecti64v(q: u32, n: u32, out: *mut i64) { if let Some(v) = query_value(q, n) { unsafe { *out = v as i64 } } }
pub unsafe extern "system" fn glGetQueryObjectui64v(q: u32, n: u32, out: *mut u64) { if let Some(v) = query_value(q, n) { unsafe { *out = v } } }

pub extern "system" fn glBeginConditionalRender(q: u32, mode: u32) {
    outside(|c| {
        if !(0x8E13..=0x8E16).contains(&mode) {
            return c.err(GL_INVALID_ENUM);
        }
        match c.x.queries.get(&q) {
            Some(Some(o)) if !o.active && matches!(o.target, 0x8914 | 0x8C2F) && c.x.cond.is_none() => c.x.cond = Some((q, mode)),
            Some(_) => c.err(GL_INVALID_OPERATION),
            None => c.err(if c.x.cond.is_some() { GL_INVALID_OPERATION } else { GL_INVALID_VALUE }),
        }
    })
}
pub extern "system" fn glEndConditionalRender() {
    outside(|c| if c.x.cond.take().is_none() { c.err(GL_INVALID_OPERATION) })
}

impl Ctx {
    /// Whether glBeginConditionalRender's query says not to draw.
    pub(crate) fn skipped(&self) -> bool {
        self.x.cond.is_some_and(|(q, _)| self.x.queries.get(&q).is_some_and(|q| q.as_ref().is_some_and(|q| q.result.load(Ordering::Relaxed) == 0)))
    }
    pub(crate) fn count(&self, slot: usize) -> Option<&AtomicU64> {
        let q = self.x.running[slot];
        Some(&*self.x.queries.get(&q)?.as_ref()?.result)
    }
}

// -----| sync objects |-----

/// Everything a fence waits for is done once the batches are flushed, so a
/// sync object is signalled from the start.
pub extern "system" fn glFenceSync(cond: u32, flags: u32) -> usize {
    outside(|c| {
        if cond != 0x9117 {
            c.err(GL_INVALID_ENUM);
            return 0;
        }
        if flags != 0 {
            c.err(GL_INVALID_VALUE);
            return 0;
        }
        c.flush();
        let p = Box::into_raw(Box::new(0u64)) as usize;
        c.sh().syncs.push(p);
        p
    })
}
pub extern "system" fn glIsSync(s: usize) -> u8 {
    with(|c| c.sh().syncs.contains(&s) as u8)
}
pub extern "system" fn glDeleteSync(s: usize) {
    outside(|c| {
        if s == 0 {
            return;
        }
        match c.sh().syncs.iter().position(|&x| x == s) {
            Some(i) => {
                c.sh().syncs.remove(i);
                drop(unsafe { Box::from_raw(s as *mut u64) });
            }
            None => c.err(GL_INVALID_VALUE),
        }
    })
}
pub extern "system" fn glClientWaitSync(s: usize, flags: u32, _timeout: u64) -> u32 {
    outside(|c| {
        if !c.sh().syncs.contains(&s) || flags & !1 != 0 {
            c.err(GL_INVALID_VALUE);
            return 0x911D;
        }
        0x911A
    })
}
pub extern "system" fn glWaitSync(s: usize, flags: u32, timeout: u64) {
    outside(|c| if !c.sh().syncs.contains(&s) || flags != 0 || timeout != u64::MAX { c.err(GL_INVALID_VALUE) })
}
pub unsafe extern "system" fn glGetSynciv(s: usize, name: u32, size: i32, len: *mut i32, out: *mut i32) {
    outside(|c| {
        if !c.sh().syncs.contains(&s) || size < 0 {
            return c.err(GL_INVALID_VALUE);
        }
        let v = match name {
            0x9112 => 0x9116,
            0x9113 => 0x9117,
            0x9114 => 0x9119,
            0x9115 => 0,
            _ => return c.err(GL_INVALID_ENUM),
        };
        unsafe {
            if size > 0 {
                *out = v;
            }
            if !len.is_null() {
                *len = (size > 0) as i32;
            }
        }
    })
}
