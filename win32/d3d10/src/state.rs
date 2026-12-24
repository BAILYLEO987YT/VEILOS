//! D3D10_STATE_BLOCK_MASK and ID3D10StateBlock: remember some of a device's
//! state and put it back.

use alloc::boxed::Box;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicU32, Ordering};

use crate::com::*;

// D3D10_DEVICE_STATE_TYPES.
const SO_BUFFERS: u32 = 1;
pub const RENDER_TARGETS: u32 = 2;
pub const DEPTH_STENCIL_STATE: u32 = 3;
pub const BLEND_STATE: u32 = 4;
/// Each stage (vertex, geometry, pixel) from here: its shader, samplers,
/// resources and constant buffers.
const STAGES: u32 = 5;
const VERTEX_BUFFERS: u32 = 17;
const INDEX_BUFFER: u32 = 18;
const INPUT_LAYOUT: u32 = 19;
const TOPOLOGY: u32 = 20;
const VIEWPORTS: u32 = 21;
const SCISSOR_RECTS: u32 = 22;
pub const RASTERIZER_STATE: u32 = 23;
const PREDICATION: u32 = 24;

/// A stage's state: 0 its shader, 1 samplers, 2 resources, 3 constant
/// buffers.
pub fn shader_state(stage: usize, what: u32) -> u32 {
    STAGES + stage as u32 * 4 + what
}

/// D3D10_STATE_BLOCK_MASK: bits, a byte at least for each kind of state.
#[repr(C)]
#[derive(Clone, Copy, PartialEq)]
pub struct Mask([u8; SIZE]);

const SIZE: usize = 76;

/// Where a kind of state's bits are, and how many.
fn place(state: u32) -> Option<(usize, u32)> {
    Some(match state {
        STAGES..VERTEX_BUFFERS => {
            let (stage, what) = ((state - STAGES) as usize / 4, (state - STAGES) as usize % 4);
            (stage * 21 + [0, 1, 3, 19][what], [1, 16, 128, 14][what])
        }
        VERTEX_BUFFERS => (63, 16),
        INDEX_BUFFER => (65, 1),
        INPUT_LAYOUT => (66, 1),
        TOPOLOGY => (67, 1),
        RENDER_TARGETS => (68, 1),
        DEPTH_STENCIL_STATE => (69, 1),
        BLEND_STATE => (70, 1),
        VIEWPORTS => (71, 1),
        SCISSOR_RECTS => (72, 1),
        RASTERIZER_STATE => (73, 1),
        SO_BUFFERS => (74, 1),
        PREDICATION => (75, 1),
        _ => return None,
    })
}

impl Mask {
    pub const NONE: Mask = Mask([0; SIZE]);

    pub fn set(&mut self, state: u32, i: u32, on: bool) {
        if let Some((at, n)) = place(state).filter(|p| i < p.1) {
            let _ = n;
            let b = &mut self.0[at + i as usize / 8];
            *b = if on { *b | 1 << (i % 8) } else { *b & !(1 << (i % 8)) };
        }
    }

    fn has(&self, state: u32, i: u32) -> bool {
        place(state).is_some_and(|(at, n)| i < n && self.0[at + i as usize / 8] >> (i % 8) & 1 != 0)
    }

    fn range(&mut self, state: u32, first: u32, n: u32, on: bool) -> HResult {
        match place(state) {
            Some((_, all)) if first.checked_add(n).is_some_and(|e| e <= all) => {
                (first..first + n).for_each(|i| self.set(state, i, on));
                S_OK
            }
            _ => E_INVALIDARG,
        }
    }
}

macro_rules! combine {
    ($($name:ident |$a:ident, $b:ident| $f:expr;)*) => {
        $(#[no_mangle]
        pub unsafe extern "system" fn $name(a: *const Mask, b: *const Mask, out: *mut Mask) -> HResult {
            if a.is_null() || b.is_null() || out.is_null() {
                return E_INVALIDARG;
            }
            let (a, b) = unsafe { (*a, *b) };
            unsafe { *out = Mask(core::array::from_fn(|i| { let ($a, $b) = (a.0[i], b.0[i]); $f })) };
            S_OK
        })*
    };
}

combine! {
    D3D10StateBlockMaskUnion |a, b| a | b;
    D3D10StateBlockMaskIntersect |a, b| a & b;
    // What only one has.
    D3D10StateBlockMaskDifference |a, b| a ^ b;
}

#[no_mangle]
pub unsafe extern "system" fn D3D10StateBlockMaskEnableCapture(m: *mut Mask, state: u32, first: u32, n: u32) -> HResult {
    unsafe { m.as_mut() }.map_or(E_INVALIDARG, |m| m.range(state, first, n, true))
}

#[no_mangle]
pub unsafe extern "system" fn D3D10StateBlockMaskDisableCapture(m: *mut Mask, state: u32, first: u32, n: u32) -> HResult {
    unsafe { m.as_mut() }.map_or(E_INVALIDARG, |m| m.range(state, first, n, false))
}

#[no_mangle]
pub unsafe extern "system" fn D3D10StateBlockMaskEnableAll(m: *mut Mask) -> HResult {
    if m.is_null() {
        return E_INVALIDARG;
    }
    unsafe { *m = Mask([0xFF; SIZE]) };
    S_OK
}

#[no_mangle]
pub unsafe extern "system" fn D3D10StateBlockMaskDisableAll(m: *mut Mask) -> HResult {
    if m.is_null() {
        return E_INVALIDARG;
    }
    unsafe { *m = Mask::NONE };
    S_OK
}

#[no_mangle]
pub unsafe extern "system" fn D3D10StateBlockMaskGetSetting(m: *const Mask, state: u32, i: u32) -> i32 {
    unsafe { m.as_ref() }.is_some_and(|m| m.has(state, i)) as i32
}

// -----| ID3D10StateBlock |-----

/// Something remembered.
enum Saved {
    /// A stage's sampler, resource or constant buffer: (its setter, slot).
    Slot(usize, u32, *mut Unk),
    /// Set with one call that takes only it.
    One(usize, *mut Unk),
    Vertices(u32, *mut Unk, u32, u32),
    Indices(*mut Unk, u32, u32),
    Topology(u32),
    Targets([*mut Unk; 8], *mut Unk),
    DepthStencil(*mut Unk, u32),
    Blend(*mut Unk, [f32; 4], u32),
    Viewports(Vec<[u32; 6]>),
    Scissors(Vec<[i32; 4]>),
    StreamOut([*mut Unk; 4], [u32; 4]),
    Predication(*mut Unk, i32),
}

impl Drop for Saved {
    fn drop(&mut self) {
        unsafe {
            match self {
                Saved::Slot(_, _, o) | Saved::One(_, o) | Saved::Vertices(_, o, ..) | Saved::Indices(o, ..) => release(*o),
                Saved::DepthStencil(o, _) | Saved::Blend(o, ..) | Saved::Predication(o, _) => release(*o),
                Saved::Targets(r, d) => {
                    r.iter().for_each(|&o| release(o));
                    release(*d);
                }
                Saved::StreamOut(b, _) => b.iter().for_each(|&o| release(o)),
                Saved::Topology(_) | Saved::Viewports(_) | Saved::Scissors(_) => {}
            }
        }
    }
}

type SetMany = unsafe extern "system" fn(*mut Unk, u32, u32, *const *mut Unk);
type GetMany = unsafe extern "system" fn(*mut Unk, u32, u32, *mut *mut Unk);
type SetOne = unsafe extern "system" fn(*mut Unk, *mut Unk);
type GetOne = unsafe extern "system" fn(*mut Unk, *mut *mut Unk);

/// ID3D10Device's (setter, getter) for each stage's shader, samplers,
/// resources and constant buffers.
const STAGE_METHODS: [[(usize, usize); 4]; 3] =
    [[(7, 43), (20, 52), (19, 51), (3, 39)], [(17, 49), (23, 55), (22, 54), (16, 48)], [(5, 41), (6, 42), (4, 40), (10, 44)]];

unsafe fn capture(dev: *mut Unk, m: &Mask) -> Vec<Saved> {
    let mut all = Vec::new();
    unsafe {
        let one = |at: usize| {
            let mut o = NULL;
            method::<GetOne>(dev, at)(dev, &mut o);
            o
        };
        // Targets before resources: a texture can't be both, and what was
        // bound as one last wins.
        if m.has(RENDER_TARGETS, 0) {
            let (mut r, mut d) = ([NULL; 8], NULL);
            method::<unsafe extern "system" fn(*mut Unk, u32, *mut *mut Unk, *mut *mut Unk)>(dev, 56)(dev, 8, r.as_mut_ptr(), &mut d);
            all.push(Saved::Targets(r, d));
        }
        for (stage, methods) in STAGE_METHODS.iter().enumerate() {
            if m.has(shader_state(stage, 0), 0) {
                all.push(Saved::One(methods[0].0, one(methods[0].1)));
            }
            for what in 1..4 {
                for slot in (0..128).filter(|&i| m.has(shader_state(stage, what), i)) {
                    let mut o = NULL;
                    method::<GetMany>(dev, methods[what as usize].1)(dev, slot, 1, &mut o);
                    all.push(Saved::Slot(methods[what as usize].0, slot, o));
                }
            }
        }
        for slot in (0..16).filter(|&i| m.has(VERTEX_BUFFERS, i)) {
            let (mut o, mut stride, mut offset) = (NULL, 0, 0);
            method::<unsafe extern "system" fn(*mut Unk, u32, u32, *mut *mut Unk, *mut u32, *mut u32)>(dev, 46)(dev, slot, 1, &mut o, &mut stride, &mut offset);
            all.push(Saved::Vertices(slot, o, stride, offset));
        }
        if m.has(INDEX_BUFFER, 0) {
            let (mut o, mut format, mut offset) = (NULL, 0, 0);
            method::<unsafe extern "system" fn(*mut Unk, *mut *mut Unk, *mut u32, *mut u32)>(dev, 47)(dev, &mut o, &mut format, &mut offset);
            all.push(Saved::Indices(o, format, offset));
        }
        if m.has(INPUT_LAYOUT, 0) {
            all.push(Saved::One(11, one(45)));
        }
        if m.has(TOPOLOGY, 0) {
            let mut t = 0;
            method::<unsafe extern "system" fn(*mut Unk, *mut u32)>(dev, 50)(dev, &mut t);
            all.push(Saved::Topology(t));
        }
        if m.has(DEPTH_STENCIL_STATE, 0) {
            let (mut o, mut r) = (NULL, 0);
            method::<unsafe extern "system" fn(*mut Unk, *mut *mut Unk, *mut u32)>(dev, 58)(dev, &mut o, &mut r);
            all.push(Saved::DepthStencil(o, r));
        }
        if m.has(BLEND_STATE, 0) {
            let (mut o, mut f, mut mask) = (NULL, [0.0; 4], 0);
            method::<unsafe extern "system" fn(*mut Unk, *mut *mut Unk, *mut [f32; 4], *mut u32)>(dev, 57)(dev, &mut o, &mut f, &mut mask);
            all.push(Saved::Blend(o, f, mask));
        }
        if m.has(VIEWPORTS, 0) {
            let (mut n, mut v) = (16, [[0u32; 6]; 16]);
            method::<unsafe extern "system" fn(*mut Unk, *mut u32, *mut [u32; 6])>(dev, 61)(dev, &mut n, v.as_mut_ptr());
            all.push(Saved::Viewports(v[..n.min(16) as usize].to_vec()));
        }
        if m.has(SCISSOR_RECTS, 0) {
            let (mut n, mut v) = (16, [[0i32; 4]; 16]);
            method::<unsafe extern "system" fn(*mut Unk, *mut u32, *mut [i32; 4])>(dev, 62)(dev, &mut n, v.as_mut_ptr());
            all.push(Saved::Scissors(v[..n.min(16) as usize].to_vec()));
        }
        if m.has(RASTERIZER_STATE, 0) {
            all.push(Saved::One(29, one(60)));
        }
        if m.has(SO_BUFFERS, 0) {
            let (mut b, mut o) = ([NULL; 4], [0; 4]);
            method::<unsafe extern "system" fn(*mut Unk, u32, *mut *mut Unk, *mut u32)>(dev, 59)(dev, 4, b.as_mut_ptr(), o.as_mut_ptr());
            all.push(Saved::StreamOut(b, o));
        }
        if m.has(PREDICATION, 0) {
            let (mut p, mut v) = (NULL, 0);
            method::<unsafe extern "system" fn(*mut Unk, *mut *mut Unk, *mut i32)>(dev, 53)(dev, &mut p, &mut v);
            all.push(Saved::Predication(p, v));
        }
    }
    all
}

unsafe fn restore(dev: *mut Unk, all: &[Saved]) {
    unsafe {
        for s in all {
            match s {
                Saved::Slot(at, slot, o) => method::<SetMany>(dev, *at)(dev, *slot, 1, o),
                Saved::One(at, o) => method::<SetOne>(dev, *at)(dev, *o),
                Saved::Vertices(slot, o, stride, offset) => {
                    method::<unsafe extern "system" fn(*mut Unk, u32, u32, *const *mut Unk, *const u32, *const u32)>(dev, 12)(dev, *slot, 1, o, stride, offset)
                }
                Saved::Indices(o, format, offset) => method::<unsafe extern "system" fn(*mut Unk, *mut Unk, u32, u32)>(dev, 13)(dev, *o, *format, *offset),
                Saved::Topology(t) => method::<unsafe extern "system" fn(*mut Unk, u32)>(dev, 18)(dev, *t),
                Saved::Targets(r, d) => method::<unsafe extern "system" fn(*mut Unk, u32, *const *mut Unk, *mut Unk)>(dev, 24)(dev, 8, r.as_ptr(), *d),
                Saved::DepthStencil(o, r) => method::<unsafe extern "system" fn(*mut Unk, *mut Unk, u32)>(dev, 26)(dev, *o, *r),
                Saved::Blend(o, f, m) => method::<unsafe extern "system" fn(*mut Unk, *mut Unk, *const [f32; 4], u32)>(dev, 25)(dev, *o, f, *m),
                Saved::Viewports(v) => method::<unsafe extern "system" fn(*mut Unk, u32, *const [u32; 6])>(dev, 30)(dev, v.len() as u32, v.as_ptr()),
                Saved::Scissors(v) => method::<unsafe extern "system" fn(*mut Unk, u32, *const [i32; 4])>(dev, 31)(dev, v.len() as u32, v.as_ptr()),
                Saved::StreamOut(b, o) => method::<unsafe extern "system" fn(*mut Unk, u32, *const *mut Unk, *const u32)>(dev, 27)(dev, 4, b.as_ptr(), o.as_ptr()),
                Saved::Predication(p, v) => method::<unsafe extern "system" fn(*mut Unk, *mut Unk, i32)>(dev, 21)(dev, *p, *v),
            }
        }
    }
}

const IID_ID3D10STATEBLOCK: Guid = Guid(0x0803_425a, 0x57f5, 0x4dd6, [0x94, 0x65, 0xa8, 0x75, 0x70, 0x83, 0x4a, 0x08]);

#[repr(C)]
pub struct StateBlock {
    vtbl: *const *const (),
    refs: AtomicU32,
    dev: *mut Unk,
    mask: Mask,
    saved: Vec<Saved>,
}

static STATE_BLOCK: Vtbl<7> = Vtbl([
    SB_QueryInterface as *const (),
    SB_AddRef as *const (),
    SB_Release as *const (),
    SB_Capture as *const (),
    SB_Apply as *const (),
    SB_ReleaseAllDeviceObjects as *const (),
    SB_GetDevice as *const (),
]);

#[no_mangle]
pub unsafe extern "system" fn D3D10CreateStateBlock(dev: *mut Unk, mask: *const Mask, out: *mut *mut StateBlock) -> HResult {
    if dev.is_null() || mask.is_null() || out.is_null() {
        return E_INVALIDARG;
    }
    unsafe {
        add_ref(dev);
        let b = StateBlock { vtbl: STATE_BLOCK.0.as_ptr(), refs: AtomicU32::new(1), dev, mask: *mask, saved: Vec::new() };
        *out = Box::into_raw(Box::new(b));
    }
    S_OK
}

unsafe extern "system" fn SB_QueryInterface(this: *mut StateBlock, iid: *const Guid, out: *mut *mut StateBlock) -> HResult {
    if iid.is_null() || out.is_null() {
        return E_INVALIDARG;
    }
    let ok = matches!(unsafe { *iid }, i if i == IID_IUNKNOWN || i == IID_ID3D10STATEBLOCK);
    unsafe {
        *out = if ok { this } else { core::ptr::null_mut() };
        if ok {
            SB_AddRef(this);
        }
    }
    if ok { S_OK } else { E_NOINTERFACE }
}

unsafe extern "system" fn SB_AddRef(this: *mut StateBlock) -> u32 {
    unsafe { &*this }.refs.fetch_add(1, Ordering::AcqRel) + 1
}

unsafe extern "system" fn SB_Release(this: *mut StateBlock) -> u32 {
    let n = unsafe { &*this }.refs.fetch_sub(1, Ordering::AcqRel) - 1;
    if n == 0 {
        let b = unsafe { Box::from_raw(this) };
        let dev = b.dev;
        drop(b);
        unsafe { release(dev) };
    }
    n
}

unsafe extern "system" fn SB_Capture(this: *mut StateBlock) -> HResult {
    let b = unsafe { &mut *this };
    b.saved = unsafe { capture(b.dev, &b.mask) };
    S_OK
}

unsafe extern "system" fn SB_Apply(this: *mut StateBlock) -> HResult {
    let b = unsafe { &*this };
    unsafe { restore(b.dev, &b.saved) };
    S_OK
}

unsafe extern "system" fn SB_ReleaseAllDeviceObjects(this: *mut StateBlock) -> HResult {
    unsafe { &mut *this }.saved.clear();
    S_OK
}

unsafe extern "system" fn SB_GetDevice(this: *mut StateBlock, out: *mut *mut Unk) -> HResult {
    unsafe { give(out, (*this).dev) }
}
