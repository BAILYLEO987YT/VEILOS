//! Direct3D 10 (d3d10.dll, d3d10core.dll and d3d10_1.dll come here): its
//! device is a Direct3D 11 one at feature level 10_0 or 10_1 with its
//! immediate context, and its interfaces are aliases of the same objects
//! (com.rs). What differs is here: descriptions, Map and queries as methods
//! of the resource and the query, and what the getters hand out.
//!
//! A Direct3D 10 device may be called from several threads at once: its
//! calls take turns on one lock, ID3D10Multithread's.

use core::cell::UnsafeCell;
use core::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use crate::com::*;
use crate::context::*;
use crate::device::*;
use crate::res::*;
use crate::state::*;
use crate::vtbl::*;

const NULL: *mut Com = core::ptr::null_mut();

// -----| the lock |-----

#[link(name = "kernel32", kind = "raw-dylib")]
unsafe extern "system" {
    fn InitializeCriticalSection(cs: *mut [u64; 8]);
    fn EnterCriticalSection(cs: *mut [u64; 8]);
    fn LeaveCriticalSection(cs: *mut [u64; 8]);
}

struct Section(UnsafeCell<[u64; 8]>);
unsafe impl Sync for Section {}
static SECTION: Section = Section(UnsafeCell::new([0; 8]));
static MADE: crate::dllrt::Lock<bool> = crate::dllrt::Lock::new(false);
/// ID3D10Multithread::SetMultithreadProtected.
static PROTECTED: AtomicBool = AtomicBool::new(true);

struct Turn(bool);

fn turn() -> Turn {
    let on = PROTECTED.load(Ordering::Acquire);
    if on {
        unsafe { EnterCriticalSection(SECTION.0.get()) };
    }
    Turn(on)
}

impl Drop for Turn {
    fn drop(&mut self) {
        if self.0 {
            unsafe { LeaveCriticalSection(SECTION.0.get()) };
        }
    }
}

pub unsafe extern "system" fn XMT_Enter(_this: *mut Com) {
    core::mem::forget(turn());
}

pub unsafe extern "system" fn XMT_Leave(_this: *mut Com) {
    drop(Turn(PROTECTED.load(Ordering::Acquire)));
}

pub unsafe extern "system" fn XMT_SetMultithreadProtected(_this: *mut Com, on: i32) -> i32 {
    PROTECTED.swap(on != 0, Ordering::AcqRel) as i32
}

pub unsafe extern "system" fn XMT_GetMultithreadProtected(_this: *mut Com) -> i32 {
    PROTECTED.load(Ordering::Acquire) as i32
}

// -----| the aliases |-----

static DEV: [Guid; 2] = [IID_ID3D10DEVICE, IID_ID3D10DEVICE1];
static MT: [Guid; 1] = [IID_ID3D10MULTITHREAD];
static BUF: [Guid; 3] = [IID_ID3D10BUFFER, IID_ID3D10RESOURCE, IID_ID3D10DEVICECHILD];
static T1: [Guid; 3] = [IID_ID3D10TEXTURE1D, IID_ID3D10RESOURCE, IID_ID3D10DEVICECHILD];
static T2: [Guid; 3] = [IID_ID3D10TEXTURE2D, IID_ID3D10RESOURCE, IID_ID3D10DEVICECHILD];
static T3: [Guid; 3] = [IID_ID3D10TEXTURE3D, IID_ID3D10RESOURCE, IID_ID3D10DEVICECHILD];
static SRV: [Guid; 4] = [IID_ID3D10SHADERRESOURCEVIEW, IID_ID3D10SHADERRESOURCEVIEW1, IID_ID3D10VIEW, IID_ID3D10DEVICECHILD];
static RTV: [Guid; 3] = [IID_ID3D10RENDERTARGETVIEW, IID_ID3D10VIEW, IID_ID3D10DEVICECHILD];
static DSV: [Guid; 3] = [IID_ID3D10DEPTHSTENCILVIEW, IID_ID3D10VIEW, IID_ID3D10DEVICECHILD];
static BS: [Guid; 3] = [IID_ID3D10BLENDSTATE, IID_ID3D10BLENDSTATE1, IID_ID3D10DEVICECHILD];
static DSS: [Guid; 2] = [IID_ID3D10DEPTHSTENCILSTATE, IID_ID3D10DEVICECHILD];
static RS: [Guid; 2] = [IID_ID3D10RASTERIZERSTATE, IID_ID3D10DEVICECHILD];
static SAMP: [Guid; 2] = [IID_ID3D10SAMPLERSTATE, IID_ID3D10DEVICECHILD];
static VS: [Guid; 2] = [IID_ID3D10VERTEXSHADER, IID_ID3D10DEVICECHILD];
static GS: [Guid; 2] = [IID_ID3D10GEOMETRYSHADER, IID_ID3D10DEVICECHILD];
static PS: [Guid; 2] = [IID_ID3D10PIXELSHADER, IID_ID3D10DEVICECHILD];
static IL: [Guid; 2] = [IID_ID3D10INPUTLAYOUT, IID_ID3D10DEVICECHILD];
static QUERY: [Guid; 3] = [IID_ID3D10QUERY, IID_ID3D10ASYNCHRONOUS, IID_ID3D10DEVICECHILD];
static PRED: [Guid; 4] = [IID_ID3D10PREDICATE, IID_ID3D10QUERY, IID_ID3D10ASYNCHRONOUS, IID_ID3D10DEVICECHILD];

/// Was `main` made by a Direct3D 10 device (or is it one)?
fn is_ten(main: *mut Com) -> bool {
    let c = unsafe { &*main };
    match &c.body {
        Body::Device(d) => d.ten,
        // A swap chain's or factory's parent isn't a device.
        _ => !c.parent.is_null() && matches!(body(c.parent), Body::Device(d) if d.ten),
    }
}

/// The Direct3D 10 interfaces `main` answers to, its own first.
fn iids_of(main: *mut Com) -> &'static [Guid] {
    let c = unsafe { &*main };
    match &c.body {
        Body::Device(_) => &DEV,
        Body::Resource(r) => match r.dim {
            DIM_BUFFER => &BUF,
            DIM_TEXTURE1D => &T1,
            DIM_TEXTURE2D => &T2,
            _ => &T3,
        },
        Body::View(v) => match v.kind {
            VIEW_SRV => &SRV,
            VIEW_RTV => &RTV,
            VIEW_DSV => &DSV,
            _ => &[],
        },
        Body::State(s) => match s.s {
            StateObj::Blend(_) => &BS,
            StateObj::DepthStencil(_) => &DSS,
            StateObj::Rasterizer(_) => &RS,
            StateObj::Sampler(_) => &SAMP,
        },
        // By what it was made as: a geometry shader that only streams out
        // holds a vertex shader's code.
        Body::Shader(_) if c.iids.contains(&IID_ID3D11VERTEXSHADER) => &VS,
        Body::Shader(_) if c.iids.contains(&IID_ID3D11GEOMETRYSHADER) => &GS,
        Body::Shader(_) if c.iids.contains(&IID_ID3D11PIXELSHADER) => &PS,
        Body::InputLayout(_) => &IL,
        Body::Query(_) if c.iids.contains(&IID_ID3D11PREDICATE) => &PRED,
        Body::Query(_) => &QUERY,
        _ => &[],
    }
}

/// An alias of `main` for the Direct3D 10 interface `iid`, if it has one.
pub fn alias_for(main: *mut Com, iid: &Guid) -> Option<*mut Com> {
    if !is_ten(main) {
        return None;
    }
    if *iid == IID_ID3D10MULTITHREAD && matches!(body(main), Body::Device(_)) {
        return Some(alias(&ID3D10MULTITHREAD, &MT));
    }
    let iids = iids_of(main);
    if !iids.contains(iid) {
        return None;
    }
    Some(match iids[0] {
        IID_ID3D10DEVICE => alias(&ID3D10DEVICE1, iids),
        IID_ID3D10BUFFER => alias(&ID3D10BUFFER, iids),
        IID_ID3D10TEXTURE1D => alias(&ID3D10TEXTURE1D, iids),
        IID_ID3D10TEXTURE2D => alias(&ID3D10TEXTURE2D, iids),
        IID_ID3D10TEXTURE3D => alias(&ID3D10TEXTURE3D, iids),
        IID_ID3D10SHADERRESOURCEVIEW => alias(&ID3D10SHADERRESOURCEVIEW1, iids),
        IID_ID3D10RENDERTARGETVIEW => alias(&ID3D10RENDERTARGETVIEW, iids),
        IID_ID3D10DEPTHSTENCILVIEW => alias(&ID3D10DEPTHSTENCILVIEW, iids),
        IID_ID3D10BLENDSTATE => alias(&ID3D10BLENDSTATE1, iids),
        IID_ID3D10DEPTHSTENCILSTATE => alias(&ID3D10DEPTHSTENCILSTATE, iids),
        IID_ID3D10RASTERIZERSTATE => alias(&ID3D10RASTERIZERSTATE, iids),
        IID_ID3D10SAMPLERSTATE => alias(&ID3D10SAMPLERSTATE, iids),
        IID_ID3D10VERTEXSHADER => alias(&ID3D10VERTEXSHADER, iids),
        IID_ID3D10GEOMETRYSHADER => alias(&ID3D10GEOMETRYSHADER, iids),
        IID_ID3D10PIXELSHADER => alias(&ID3D10PIXELSHADER, iids),
        IID_ID3D10INPUTLAYOUT => alias(&ID3D10INPUTLAYOUT, iids),
        IID_ID3D10PREDICATE => alias(&ID3D10PREDICATE, iids),
        _ => alias(&ID3D10QUERY, iids),
    })
}

/// The Direct3D 10 interface of the object behind `p`, whose reference (if
/// any) it takes over: they count on the object.
fn ten(p: *mut Com) -> *mut Com {
    if p.is_null() {
        return p;
    }
    let main = main_of(p);
    let mut out = NULL;
    if let Some(iid) = iids_of(main).first() {
        unsafe {
            if query(main, iid, &mut out) == S_OK {
                release(main);
            }
        }
    }
    out
}

/// `n` interface pointers a Direct3D 11 getter wrote, as Direct3D 10's.
unsafe fn ten_all(out: *mut *mut Com, n: u32) {
    if !out.is_null() {
        for i in 0..n as usize {
            unsafe { *out.add(i) = ten(*out.add(i)) };
        }
    }
}

/// What a Direct3D 11 creator (called with where to put it) makes, as
/// Direct3D 10's.
unsafe fn made(out: *mut *mut Com, f: impl FnOnce(*mut *mut Com) -> i32) -> i32 {
    let _t = turn();
    if out.is_null() {
        // Only the check.
        return f(core::ptr::null_mut());
    }
    let mut o = NULL;
    let r = f(&mut o);
    unsafe { *out = if r >= 0 { ten(o) } else { NULL } };
    r
}

/// The device a child came from, and its immediate context.
fn context_of(this: *mut Com) -> *mut Com {
    of(unsafe { (*main_of(this)).parent }).ctx
}

// -----| creation |-----

pub const LEVEL_9: [u32; 3] = [0x9100, 0x9200, 0x9300];

/// D3D10CreateDevice and D3D10CreateDevice1. Direct3D 10's driver types:
/// HARDWARE 0, REFERENCE 1, NULL 2, SOFTWARE 3, WARP 5.
pub unsafe fn create(adapter: *mut Com, driver: u32, software: usize, flags: u32, level: u32, out: *mut *mut Com) -> i32 {
    if !out.is_null() {
        unsafe { *out = NULL };
    }
    if level != LEVEL_10_0 && level != LEVEL_10_1 && !LEVEL_9.contains(&level) {
        return E_INVALIDARG;
    }
    let kind = match driver {
        // An adapter is a hardware one: Direct3D 11's UNKNOWN.
        0 if !adapter.is_null() => 0,
        0 => 1,
        1 => 2,
        2 => 3,
        // A software rasterizer's module.
        3 if software != 0 => 4,
        5 => 5,
        _ => return E_INVALIDARG,
    };
    if kind != 0 && !adapter.is_null() {
        return E_INVALIDARG;
    }
    {
        let mut m = MADE.lock();
        if !core::mem::replace(&mut *m, true) {
            unsafe { InitializeCriticalSection(SECTION.0.get()) };
        }
    }
    let mut dev = NULL;
    let r = unsafe {
        crate::device::create(adapter, kind, software, flags, &level, 1, 0, if out.is_null() { core::ptr::null_mut() } else { &mut dev }, core::ptr::null_mut(), core::ptr::null_mut())
    };
    if r < 0 || out.is_null() {
        return r;
    }
    of(dev).ten = true;
    // D3D10_CREATE_DEVICE_SINGLETHREADED.
    if flags & 1 != 0 {
        PROTECTED.store(false, Ordering::Release);
    }
    unsafe { *out = ten(dev) };
    S_OK
}

/// ... with a swap chain.
pub unsafe fn create_with_swap_chain(
    adapter: *mut Com,
    driver: u32,
    software: usize,
    flags: u32,
    level: u32,
    desc: *const crate::dxgi::SwapChainDesc,
    swap: *mut *mut Com,
    out: *mut *mut Com,
) -> i32 {
    if !swap.is_null() {
        unsafe { *swap = NULL };
    }
    if !out.is_null() {
        unsafe { *out = NULL };
    }
    let mut dev = NULL;
    let r = unsafe { create(adapter, driver, software, flags, level, &mut dev) };
    if r < 0 {
        return r;
    }
    let mut r = S_OK;
    if !swap.is_null() {
        r = if desc.is_null() { E_INVALIDARG } else { unsafe { crate::dxgi::swap_chain_for(dev, &*desc, swap) } };
    }
    unsafe {
        if r < 0 || out.is_null() {
            release(dev);
        } else {
            *out = dev;
        }
    }
    r
}

// -----| calls that are the same |-----

/// Device methods that are a Direct3D 11 function with a turn on the lock.
macro_rules! same {
    ($(fn $name:ident($($a:ident: $t:ty),*) $(-> $r:ty)? = $f:path;)*) => {
        $(pub unsafe extern "system" fn $name(this: *mut Com, $($a: $t),*) $(-> $r)? {
            let _t = turn();
            unsafe { $f(this, $($a),*) }
        })*
    };
}

type Many = *const *mut Com;

same! {
    fn XDev_VSSetConstantBuffers(s: u32, n: u32, b: Many) = Ctx_VSSetConstantBuffers;
    fn XDev_GSSetConstantBuffers(s: u32, n: u32, b: Many) = Ctx_GSSetConstantBuffers;
    fn XDev_PSSetConstantBuffers(s: u32, n: u32, b: Many) = Ctx_PSSetConstantBuffers;
    fn XDev_VSSetShaderResources(s: u32, n: u32, v: Many) = Ctx_VSSetShaderResources;
    fn XDev_GSSetShaderResources(s: u32, n: u32, v: Many) = Ctx_GSSetShaderResources;
    fn XDev_PSSetShaderResources(s: u32, n: u32, v: Many) = Ctx_PSSetShaderResources;
    fn XDev_VSSetSamplers(s: u32, n: u32, v: Many) = Ctx_VSSetSamplers;
    fn XDev_GSSetSamplers(s: u32, n: u32, v: Many) = Ctx_GSSetSamplers;
    fn XDev_PSSetSamplers(s: u32, n: u32, v: Many) = Ctx_PSSetSamplers;
    fn XDev_IASetInputLayout(l: *mut Com) = Ctx_IASetInputLayout;
    fn XDev_IASetVertexBuffers(s: u32, n: u32, b: Many, strides: *const u32, offsets: *const u32) = Ctx_IASetVertexBuffers;
    fn XDev_IASetIndexBuffer(b: *mut Com, f: u32, o: u32) = Ctx_IASetIndexBuffer;
    fn XDev_IASetPrimitiveTopology(t: u32) = Ctx_IASetPrimitiveTopology;
    fn XDev_IAGetPrimitiveTopology(t: *mut u32) = Ctx_IAGetPrimitiveTopology;
    fn XDev_Draw(n: u32, s: u32) = crate::draw::Ctx_Draw;
    fn XDev_DrawIndexed(n: u32, s: u32, b: i32) = crate::draw::Ctx_DrawIndexed;
    fn XDev_DrawInstanced(n: u32, i: u32, s: u32, si: u32) = crate::draw::Ctx_DrawInstanced;
    fn XDev_DrawIndexedInstanced(n: u32, i: u32, s: u32, b: i32, si: u32) = crate::draw::Ctx_DrawIndexedInstanced;
    fn XDev_DrawAuto() = crate::draw::Ctx_DrawAuto;
    fn XDev_SetPredication(p: *mut Com, v: i32) = Ctx_SetPredication;
    fn XDev_OMSetRenderTargets(n: u32, r: Many, d: *mut Com) = Ctx_OMSetRenderTargets;
    fn XDev_OMSetBlendState(b: *mut Com, f: *const [f32; 4], m: u32) = Ctx_OMSetBlendState;
    fn XDev_OMSetDepthStencilState(d: *mut Com, r: u32) = Ctx_OMSetDepthStencilState;
    fn XDev_SOSetTargets(n: u32, b: Many, o: *const u32) = Ctx_SOSetTargets;
    fn XDev_RSSetState(s: *mut Com) = Ctx_RSSetState;
    fn XDev_RSSetScissorRects(n: u32, r: *const [i32; 4]) = Ctx_RSSetScissorRects;
    fn XDev_RSGetScissorRects(n: *mut u32, r: *mut [i32; 4]) = Ctx_RSGetScissorRects;
    fn XDev_CopySubresourceRegion(d: *mut Com, ds: u32, x: u32, y: u32, z: u32, s: *mut Com, ss: u32, b: *const Box3) = Ctx_CopySubresourceRegion;
    fn XDev_CopyResource(d: *mut Com, s: *mut Com) = Ctx_CopyResource;
    fn XDev_UpdateSubresource(d: *mut Com, s: u32, b: *const Box3, p: *const u8, row: u32, depth: u32) = Ctx_UpdateSubresource;
    fn XDev_ClearRenderTargetView(v: *mut Com, c: *const [f32; 4]) = Ctx_ClearRenderTargetView;
    fn XDev_ClearDepthStencilView(v: *mut Com, f: u32, d: f32, s: u8) = Ctx_ClearDepthStencilView;
    fn XDev_GenerateMips(v: *mut Com) = Ctx_GenerateMips;
    fn XDev_ResolveSubresource(d: *mut Com, ds: u32, s: *mut Com, ss: u32, f: u32) = Ctx_ResolveSubresource;
    fn XDev_ClearState() = Ctx_ClearState;
    fn XDev_Flush() = Ctx_Flush;
    fn XDev_GetDeviceRemovedReason() -> i32 = Dev_GetDeviceRemovedReason;
    fn XDev_SetExceptionMode(f: u32) -> i32 = Dev_SetExceptionMode;
    fn XDev_GetExceptionMode() -> u32 = Dev_GetExceptionMode;
    fn XDev_GetPrivateData(g: *const Guid, n: *mut u32, d: *mut u8) -> i32 = Dev_GetPrivateData;
    fn XDev_SetPrivateData(g: *const Guid, n: u32, d: *const u8) -> i32 = Dev_SetPrivateData;
    fn XDev_SetPrivateDataInterface(g: *const Guid, o: *mut Com) -> i32 = Dev_SetPrivateDataInterface;
    fn XDev_CheckFormatSupport(f: u32, o: *mut u32) -> i32 = Dev_CheckFormatSupport;
    fn XDev_CheckMultisampleQualityLevels(f: u32, n: u32, o: *mut u32) -> i32 = Dev_CheckMultisampleQualityLevels;
    fn XDev_CheckCounterInfo(o: *mut [u32; 3]) = Dev_CheckCounterInfo;
    fn XDev_GetCreationFlags() -> u32 = Dev_GetCreationFlags;
    fn XDev1_GetFeatureLevel() -> u32 = Dev_GetFeatureLevel;
}

// -----| state, as Direct3D 10 has it |-----

macro_rules! shaders {
    ($($set:ident $get:ident = $set11:ident $get11:ident;)*) => {
        $(pub unsafe extern "system" fn $set(this: *mut Com, s: *mut Com) {
            let _t = turn();
            unsafe { $set11(this, s, core::ptr::null(), 0) };
        }
        pub unsafe extern "system" fn $get(this: *mut Com, out: *mut *mut Com) {
            let _t = turn();
            unsafe {
                $get11(this, out, core::ptr::null_mut(), core::ptr::null_mut());
                ten_all(out, 1);
            }
        })*
    };
}

shaders! {
    XDev_VSSetShader XDev_VSGetShader = Ctx_VSSetShader Ctx_VSGetShader;
    XDev_GSSetShader XDev_GSGetShader = Ctx_GSSetShader Ctx_GSGetShader;
    XDev_PSSetShader XDev_PSGetShader = Ctx_PSSetShader Ctx_PSGetShader;
}

macro_rules! getters {
    ($($name:ident = $f:ident;)*) => {
        $(pub unsafe extern "system" fn $name(this: *mut Com, start: u32, n: u32, out: *mut *mut Com) {
            let _t = turn();
            unsafe {
                $f(this, start, n, out);
                ten_all(out, n);
            }
        })*
    };
}

getters! {
    XDev_VSGetConstantBuffers = Ctx_VSGetConstantBuffers;
    XDev_GSGetConstantBuffers = Ctx_GSGetConstantBuffers;
    XDev_PSGetConstantBuffers = Ctx_PSGetConstantBuffers;
    XDev_VSGetShaderResources = Ctx_VSGetShaderResources;
    XDev_GSGetShaderResources = Ctx_GSGetShaderResources;
    XDev_PSGetShaderResources = Ctx_PSGetShaderResources;
    XDev_VSGetSamplers = Ctx_VSGetSamplers;
    XDev_GSGetSamplers = Ctx_GSGetSamplers;
    XDev_PSGetSamplers = Ctx_PSGetSamplers;
}

pub unsafe extern "system" fn XDev_IAGetInputLayout(this: *mut Com, out: *mut *mut Com) {
    let _t = turn();
    unsafe {
        Ctx_IAGetInputLayout(this, out);
        ten_all(out, 1);
    }
}

pub unsafe extern "system" fn XDev_IAGetVertexBuffers(this: *mut Com, start: u32, n: u32, out: *mut *mut Com, strides: *mut u32, offsets: *mut u32) {
    let _t = turn();
    unsafe {
        Ctx_IAGetVertexBuffers(this, start, n, out, strides, offsets);
        ten_all(out, n);
    }
}

pub unsafe extern "system" fn XDev_IAGetIndexBuffer(this: *mut Com, out: *mut *mut Com, format: *mut u32, offset: *mut u32) {
    let _t = turn();
    unsafe {
        Ctx_IAGetIndexBuffer(this, out, format, offset);
        ten_all(out, 1);
    }
}

pub unsafe extern "system" fn XDev_GetPredication(this: *mut Com, out: *mut *mut Com, value: *mut i32) {
    let _t = turn();
    unsafe {
        Ctx_GetPredication(this, out, value);
        ten_all(out, 1);
    }
}

pub unsafe extern "system" fn XDev_OMGetRenderTargets(this: *mut Com, n: u32, rtvs: *mut *mut Com, dsv: *mut *mut Com) {
    let _t = turn();
    unsafe {
        Ctx_OMGetRenderTargets(this, n, rtvs, dsv);
        ten_all(rtvs, n);
        ten_all(dsv, 1);
    }
}

pub unsafe extern "system" fn XDev_OMGetBlendState(this: *mut Com, out: *mut *mut Com, factor: *mut [f32; 4], mask: *mut u32) {
    let _t = turn();
    unsafe {
        Ctx_OMGetBlendState(this, out, factor, mask);
        ten_all(out, 1);
    }
}

pub unsafe extern "system" fn XDev_OMGetDepthStencilState(this: *mut Com, out: *mut *mut Com, r: *mut u32) {
    let _t = turn();
    unsafe {
        Ctx_OMGetDepthStencilState(this, out, r);
        ten_all(out, 1);
    }
}

pub unsafe extern "system" fn XDev_RSGetState(this: *mut Com, out: *mut *mut Com) {
    let _t = turn();
    unsafe {
        Ctx_RSGetState(this, out);
        ten_all(out, 1);
    }
}

pub unsafe extern "system" fn XDev_SOGetTargets(this: *mut Com, n: u32, out: *mut *mut Com, offsets: *mut u32) {
    let _t = turn();
    unsafe {
        Ctx_SOGetTargets(this, n, out);
        ten_all(out, n);
        if !offsets.is_null() {
            for i in 0..n as usize {
                *offsets.add(i) = of(main_of(this)).state.so.get(i).map_or(0, |s| s.1);
            }
        }
    }
}

/// D3D10_VIEWPORT: whole pixels.
#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct Viewport {
    x: i32,
    y: i32,
    w: u32,
    h: u32,
    z: [f32; 2],
}

pub unsafe extern "system" fn XDev_RSSetViewports(this: *mut Com, n: u32, v: *const Viewport) {
    let _t = turn();
    let mut a = [[0f32; 6]; 16];
    let n = if v.is_null() { 0 } else { n.min(16) };
    for (i, o) in a.iter_mut().enumerate().take(n as usize) {
        let v = unsafe { *v.add(i) };
        *o = [v.x as f32, v.y as f32, v.w as f32, v.h as f32, v.z[0], v.z[1]];
    }
    unsafe { Ctx_RSSetViewports(this, n, a.as_ptr()) };
}

pub unsafe extern "system" fn XDev_RSGetViewports(this: *mut Com, n: *mut u32, out: *mut Viewport) {
    let _t = turn();
    if n.is_null() || out.is_null() {
        unsafe { Ctx_RSGetViewports(this, n, core::ptr::null_mut()) };
        return;
    }
    let mut a = [[0f32; 6]; 16];
    let room = unsafe { *n };
    unsafe {
        *n = room.min(16);
        Ctx_RSGetViewports(this, n, a.as_mut_ptr());
        for i in 0..room as usize {
            let v = a.get(i).copied().unwrap_or_default();
            *out.add(i) = Viewport { x: v[0] as i32, y: v[1] as i32, w: v[2] as u32, h: v[3] as u32, z: [v[4], v[5]] };
        }
    }
}

/// SetTextFilterSize: kept, as the filter it's for (D3D10_FILTER_TEXT_1BIT)
/// isn't here.
static TEXT_FILTER: AtomicU64 = AtomicU64::new(0);

pub unsafe extern "system" fn XDev_SetTextFilterSize(_this: *mut Com, w: u32, h: u32) {
    TEXT_FILTER.store(w as u64 | (h as u64) << 32, Ordering::Release);
}

pub unsafe extern "system" fn XDev_GetTextFilterSize(_this: *mut Com, w: *mut u32, h: *mut u32) {
    let v = TEXT_FILTER.load(Ordering::Acquire);
    unsafe {
        if !w.is_null() {
            *w = v as u32;
        }
        if !h.is_null() {
            *h = (v >> 32) as u32;
        }
    }
}

// -----| making things |-----

/// D3D10_RESOURCE_MISC_* as Direct3D 11's: the keyed mutex and GDI ones have
/// other bits.
fn misc_to_11(m: u32) -> u32 {
    m & 0x7 | (m & 0x30) << 4 | m & !0x37
}

fn misc_to_10(m: u32) -> u32 {
    m & 0x7 | (m & 0x300) >> 4
}

pub unsafe extern "system" fn XDev_CreateBuffer(this: *mut Com, d: *const [u32; 5], init: *const SubData, out: *mut *mut Com) -> i32 {
    if d.is_null() {
        return E_INVALIDARG;
    }
    let [size, usage, bind, cpu, misc] = unsafe { *d };
    let d = BufferDesc { size, usage, bind, cpu, misc: misc_to_11(misc), stride: 0 };
    unsafe { made(out, |o| Dev_CreateBuffer(this, &d, init, o)) }
}

macro_rules! textures {
    ($($name:ident = $f:ident, $d:ident;)*) => {
        $(pub unsafe extern "system" fn $name(this: *mut Com, d: *const $d, init: *const SubData, out: *mut *mut Com) -> i32 {
            if d.is_null() {
                return E_INVALIDARG;
            }
            let mut d = unsafe { *d };
            d.misc = misc_to_11(d.misc);
            unsafe { made(out, |o| $f(this, &d, init, o)) }
        })*
    };
}

textures! {
    XDev_CreateTexture1D = Dev_CreateTexture1D, Tex1DDesc;
    XDev_CreateTexture2D = Dev_CreateTexture2D, Tex2DDesc;
    XDev_CreateTexture3D = Dev_CreateTexture3D, Tex3DDesc;
}

/// A view description of `N` words, as the 6 the Direct3D 11 functions read.
unsafe fn words<const N: usize>(d: *const [u32; N]) -> Option<[u32; 6]> {
    let d = unsafe { d.as_ref() }?;
    let mut w = [0; 6];
    w[..N].copy_from_slice(d);
    Some(w)
}

fn ptr<T>(o: &Option<T>) -> *const T {
    o.as_ref().map_or(core::ptr::null(), |v| v as *const T)
}

pub unsafe extern "system" fn XDev_CreateShaderResourceView(this: *mut Com, res: *mut Com, d: *const [u32; 6], out: *mut *mut Com) -> i32 {
    unsafe { made(out, |o| Dev_CreateShaderResourceView(this, res, d, o)) }
}

pub unsafe extern "system" fn XDev1_CreateShaderResourceView1(this: *mut Com, res: *mut Com, d: *const [u32; 6], out: *mut *mut Com) -> i32 {
    unsafe { XDev_CreateShaderResourceView(this, res, d, out) }
}

pub unsafe extern "system" fn XDev_CreateRenderTargetView(this: *mut Com, res: *mut Com, d: *const [u32; 5], out: *mut *mut Com) -> i32 {
    unsafe {
        let d = words(d);
        made(out, |o| Dev_CreateRenderTargetView(this, res, ptr(&d), o))
    }
}

/// D3D10_DEPTH_STENCIL_VIEW_DESC has no flags before the dimension's fields.
pub unsafe extern "system" fn XDev_CreateDepthStencilView(this: *mut Com, res: *mut Com, d: *const [u32; 5], out: *mut *mut Com) -> i32 {
    unsafe {
        let d = words(d).map(|w| [w[0], w[1], 0, w[2], w[3], w[4]]);
        made(out, |o| Dev_CreateDepthStencilView(this, res, ptr(&d), o))
    }
}

pub unsafe extern "system" fn XDev_CreateInputLayout(this: *mut Com, e: *const ElementDesc, n: u32, code: *const u8, len: usize, out: *mut *mut Com) -> i32 {
    unsafe { made(out, |o| Dev_CreateInputLayout(this, e, n, code, len, o)) }
}

pub unsafe extern "system" fn XDev_CreateVertexShader(this: *mut Com, code: *const u8, len: usize, out: *mut *mut Com) -> i32 {
    unsafe { made(out, |o| crate::shader::Dev_CreateVertexShader(this, code, len, NULL, o)) }
}

pub unsafe extern "system" fn XDev_CreateGeometryShader(this: *mut Com, code: *const u8, len: usize, out: *mut *mut Com) -> i32 {
    unsafe { made(out, |o| crate::shader::Dev_CreateGeometryShader(this, code, len, NULL, o)) }
}

pub unsafe extern "system" fn XDev_CreatePixelShader(this: *mut Com, code: *const u8, len: usize, out: *mut *mut Com) -> i32 {
    unsafe { made(out, |o| crate::shader::Dev_CreatePixelShader(this, code, len, NULL, o)) }
}

/// D3D10_SO_DECLARATION_ENTRY.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct SoDecl10 {
    name: *const u8,
    index: u32,
    start: u8,
    count: u8,
    slot: u8,
}

/// One stream, rasterized too. The stride is for one buffer with several
/// elements; with several buffers each holds one element.
pub unsafe extern "system" fn XDev_CreateGeometryShaderWithStreamOutput(
    this: *mut Com,
    code: *const u8,
    len: usize,
    decls: *const SoDecl10,
    n: u32,
    stride: u32,
    out: *mut *mut Com,
) -> i32 {
    if decls.is_null() && n > 0 || n > 64 {
        return E_INVALIDARG;
    }
    let mut d = [crate::shader::SoDecl { stream: 0, name: core::ptr::null(), index: 0, start: 0, count: 0, slot: 0 }; 64];
    let mut strides = [0u32; 4];
    for i in 0..n as usize {
        let e = unsafe { *decls.add(i) };
        if e.slot > 3 {
            return E_INVALIDARG;
        }
        d[i] = crate::shader::SoDecl { stream: 0, name: e.name, index: e.index, start: e.start, count: e.count, slot: e.slot };
        strides[e.slot as usize] += e.count as u32 * 4;
    }
    if d[..n as usize].iter().all(|e| e.slot == 0) && stride != 0 {
        strides[0] = stride;
    }
    unsafe {
        made(out, |o| crate::shader::Dev_CreateGeometryShaderWithStreamOutput(this, code, len, d.as_ptr(), n, strides.as_ptr(), 4, 0, NULL, o))
    }
}

/// D3D10_BLEND_DESC: one blending for all targets, on or off for each.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct Blend10 {
    alpha_to_coverage: i32,
    enable: [i32; 8],
    /// Source, destination and operation, then alpha's.
    how: [u32; 6],
    mask: [u8; 8],
}

pub unsafe extern "system" fn XDev_CreateBlendState(this: *mut Com, d: *const Blend10, out: *mut *mut Com) -> i32 {
    let Some(d) = (unsafe { d.as_ref() }) else { return E_INVALIDARG };
    let mut b = BlendDesc { alpha_to_coverage: d.alpha_to_coverage, independent: 1, ..Default::default() };
    for (i, t) in b.rt.iter_mut().enumerate() {
        t.enable = d.enable[i];
        [t.src, t.dst, t.op, t.src_a, t.dst_a, t.op_a] = d.how;
        t.mask = d.mask[i];
    }
    unsafe { made(out, |o| Dev_CreateBlendState(this, &b, o)) }
}

pub unsafe extern "system" fn XDev1_CreateBlendState1(this: *mut Com, d: *const BlendDesc, out: *mut *mut Com) -> i32 {
    unsafe { made(out, |o| Dev_CreateBlendState(this, d, o)) }
}

pub unsafe extern "system" fn XDev_CreateDepthStencilState(this: *mut Com, d: *const DepthStencilDesc, out: *mut *mut Com) -> i32 {
    unsafe { made(out, |o| Dev_CreateDepthStencilState(this, d, o)) }
}

pub unsafe extern "system" fn XDev_CreateRasterizerState(this: *mut Com, d: *const RasterizerDesc, out: *mut *mut Com) -> i32 {
    unsafe { made(out, |o| Dev_CreateRasterizerState(this, d, o)) }
}

pub unsafe extern "system" fn XDev_CreateSamplerState(this: *mut Com, d: *const SamplerDesc, out: *mut *mut Com) -> i32 {
    unsafe { made(out, |o| Dev_CreateSamplerState(this, d, o)) }
}

pub unsafe extern "system" fn XDev_CreateQuery(this: *mut Com, d: *const [u32; 2], out: *mut *mut Com) -> i32 {
    unsafe { made(out, |o| Dev_CreateQuery(this, d, o)) }
}

pub unsafe extern "system" fn XDev_CreatePredicate(this: *mut Com, d: *const [u32; 2], out: *mut *mut Com) -> i32 {
    unsafe { made(out, |o| Dev_CreatePredicate(this, d, o)) }
}

// -----| children |-----

pub unsafe extern "system" fn XChild_GetDevice(this: *mut Com, out: *mut *mut Com) {
    let _t = turn();
    unsafe {
        Child_GetDevice(this, out);
        ten_all(out, 1);
    }
}

/// D3D10_RESOURCE_DIMENSION has Direct3D 11's values.
pub unsafe extern "system" fn XRes_GetType(this: *mut Com, out: *mut u32) {
    unsafe { Res_GetType(this, out) };
}

pub unsafe extern "system" fn XRes_SetEvictionPriority(this: *mut Com, p: u32) {
    unsafe { Res_SetEvictionPriority(this, p) };
}

pub unsafe extern "system" fn XRes_GetEvictionPriority(this: *mut Com) -> u32 {
    unsafe { Res_GetEvictionPriority(this) }
}

/// Map for a resource's own Map method: only what the processor may have,
/// and that way.
unsafe fn map(this: *mut Com, sub: u32, kind: u32, flags: u32) -> Result<Mapped, i32> {
    let _t = turn();
    const CPU_WRITE: u32 = 0x1_0000;
    const CPU_READ: u32 = 0x2_0000;
    let r = resource(this);
    let need = match kind {
        1 => CPU_READ,
        2 | 4 | 5 => CPU_WRITE,
        3 => CPU_READ | CPU_WRITE,
        _ => return Err(E_INVALIDARG),
    };
    // Dynamic (2) resources are written with DISCARD or NO_OVERWRITE,
    // staging (3) ones any other way.
    let way = match r.usage {
        2 => kind == 4 || kind == 5,
        3 => kind <= 3,
        _ => false,
    };
    if !way || r.cpu & need != need {
        return Err(E_INVALIDARG);
    }
    let mut m = Mapped { data: core::ptr::null_mut(), row: 0, depth: 0 };
    match unsafe { Ctx_Map(context_of(this), this, sub, kind, flags, &mut m) } {
        S_OK => Ok(m),
        e => Err(e),
    }
}

unsafe fn unmap(this: *mut Com, sub: u32) {
    let _t = turn();
    unsafe { Ctx_Unmap(context_of(this), this, sub) };
}

pub unsafe extern "system" fn XBuf_Map(this: *mut Com, kind: u32, flags: u32, out: *mut *mut u8) -> i32 {
    if out.is_null() {
        return E_INVALIDARG;
    }
    let r = unsafe { map(this, 0, kind, flags) };
    unsafe { *out = r.as_ref().map_or(core::ptr::null_mut(), |m| m.data) };
    r.err().unwrap_or(S_OK)
}

pub unsafe extern "system" fn XBuf_Unmap(this: *mut Com) {
    unsafe { unmap(this, 0) };
}

pub unsafe extern "system" fn XBuf_GetDesc(this: *mut Com, out: *mut [u32; 5]) {
    if !out.is_null() {
        let r = resource(this);
        unsafe { *out = [r.w, r.usage, r.bind, r.cpu, misc_to_10(r.misc)] };
    }
}

pub unsafe extern "system" fn XT1_Map(this: *mut Com, sub: u32, kind: u32, flags: u32, out: *mut *mut u8) -> i32 {
    if out.is_null() {
        return E_INVALIDARG;
    }
    let r = unsafe { map(this, sub, kind, flags) };
    unsafe { *out = r.as_ref().map_or(core::ptr::null_mut(), |m| m.data) };
    r.err().unwrap_or(S_OK)
}

pub unsafe extern "system" fn XT1_Unmap(this: *mut Com, sub: u32) {
    unsafe { unmap(this, sub) };
}

pub unsafe extern "system" fn XT1_GetDesc(this: *mut Com, out: *mut Tex1DDesc) {
    if !out.is_null() {
        unsafe {
            T1_GetDesc(this, out);
            (*out).misc = misc_to_10((*out).misc);
        }
    }
}

/// D3D10_MAPPED_TEXTURE2D: (data, row pitch).
#[repr(C)]
pub struct Mapped2D {
    data: *mut u8,
    row: u32,
}

pub unsafe extern "system" fn XT2_Map(this: *mut Com, sub: u32, kind: u32, flags: u32, out: *mut Mapped2D) -> i32 {
    if out.is_null() {
        return E_INVALIDARG;
    }
    match unsafe { map(this, sub, kind, flags) } {
        Ok(m) => {
            unsafe { *out = Mapped2D { data: m.data, row: m.row } };
            S_OK
        }
        Err(e) => {
            unsafe { *out = Mapped2D { data: core::ptr::null_mut(), row: 0 } };
            e
        }
    }
}

pub unsafe extern "system" fn XT2_Unmap(this: *mut Com, sub: u32) {
    unsafe { unmap(this, sub) };
}

pub unsafe extern "system" fn XT2_GetDesc(this: *mut Com, out: *mut Tex2DDesc) {
    if !out.is_null() {
        unsafe {
            T2_GetDesc(this, out);
            (*out).misc = misc_to_10((*out).misc);
        }
    }
}

/// D3D10_MAPPED_TEXTURE3D is D3D11_MAPPED_SUBRESOURCE.
pub unsafe extern "system" fn XT3_Map(this: *mut Com, sub: u32, kind: u32, flags: u32, out: *mut Mapped) -> i32 {
    if out.is_null() {
        return E_INVALIDARG;
    }
    match unsafe { map(this, sub, kind, flags) } {
        Ok(m) => {
            unsafe { *out = m };
            S_OK
        }
        Err(e) => {
            unsafe { *out = Mapped { data: core::ptr::null_mut(), row: 0, depth: 0 } };
            e
        }
    }
}

pub unsafe extern "system" fn XT3_Unmap(this: *mut Com, sub: u32) {
    unsafe { unmap(this, sub) };
}

pub unsafe extern "system" fn XT3_GetDesc(this: *mut Com, out: *mut Tex3DDesc) {
    if !out.is_null() {
        unsafe {
            T3_GetDesc(this, out);
            (*out).misc = misc_to_10((*out).misc);
        }
    }
}

pub unsafe extern "system" fn XView_GetResource(this: *mut Com, out: *mut *mut Com) {
    let _t = turn();
    unsafe {
        View_GetResource(this, out);
        ten_all(out, 1);
    }
}

pub unsafe extern "system" fn XSRV_GetDesc(this: *mut Com, out: *mut u32) {
    unsafe { SRV_GetDesc(this, out) };
}

pub unsafe extern "system" fn XSRV1_GetDesc1(this: *mut Com, out: *mut u32) {
    unsafe { SRV_GetDesc(this, out) };
}

pub unsafe extern "system" fn XRTV_GetDesc(this: *mut Com, out: *mut u32) {
    unsafe { RTV_GetDesc(this, out) };
}

pub unsafe extern "system" fn XDSV_GetDesc(this: *mut Com, out: *mut [u32; 5]) {
    if let (Some(v), false) = (view(this), out.is_null()) {
        let d = v.desc;
        unsafe { *out = [d[0], d[1], d[3], d[4], d[5]] };
    }
}

pub unsafe extern "system" fn XBS_GetDesc(this: *mut Com, out: *mut Blend10) {
    if let (Some(StateObj::Blend(d)), false) = (state(this), out.is_null()) {
        let t = &d.rt[0];
        let how = [t.src, t.dst, t.op, t.src_a, t.dst_a, t.op_a];
        unsafe { *out = Blend10 { alpha_to_coverage: d.alpha_to_coverage, enable: d.rt.map(|t| t.enable), how, mask: d.rt.map(|t| t.mask) } };
    }
}

pub unsafe extern "system" fn XBS1_GetDesc1(this: *mut Com, out: *mut BlendDesc) {
    unsafe { BS_GetDesc(this, out) };
}

pub unsafe extern "system" fn XDSS_GetDesc(this: *mut Com, out: *mut DepthStencilDesc) {
    unsafe { DSS_GetDesc(this, out) };
}

pub unsafe extern "system" fn XRS_GetDesc(this: *mut Com, out: *mut RasterizerDesc) {
    unsafe { RS_GetDesc(this, out) };
}

pub unsafe extern "system" fn XSamp_GetDesc(this: *mut Com, out: *mut SamplerDesc) {
    unsafe { Samp_GetDesc(this, out) };
}

// -----| queries |-----

pub unsafe extern "system" fn XAsync_Begin(this: *mut Com) {
    let _t = turn();
    unsafe { Ctx_Begin(context_of(this), this) };
}

pub unsafe extern "system" fn XAsync_End(this: *mut Com) {
    let _t = turn();
    unsafe { Ctx_End(context_of(this), this) };
}

const QUERY_PIPELINE_STATISTICS: u32 = 4;

/// Direct3D 10's pipeline statistics end before the hull shader's.
pub unsafe extern "system" fn XAsync_GetDataSize(this: *mut Com) -> u32 {
    if query_kind(this) == QUERY_PIPELINE_STATISTICS { 64 } else { unsafe { Async_GetDataSize(this) } }
}

pub unsafe extern "system" fn XAsync_GetData(this: *mut Com, data: *mut u8, size: u32, flags: u32) -> i32 {
    let _t = turn();
    let ctx = context_of(this);
    if query_kind(this) != QUERY_PIPELINE_STATISTICS || data.is_null() || size == 0 {
        return unsafe { Ctx_GetData(ctx, this, data, size, flags) };
    }
    if size < 64 {
        return E_INVALIDARG;
    }
    let mut all = [0u64; 11];
    let r = unsafe { Ctx_GetData(ctx, this, all.as_mut_ptr() as *mut u8, 88, flags) };
    if r == S_OK {
        unsafe { core::ptr::copy_nonoverlapping(all.as_ptr() as *const u8, data, 64) };
    }
    r
}

pub unsafe extern "system" fn XQuery_GetDesc(this: *mut Com, out: *mut [u32; 2]) {
    unsafe { Query_GetDesc(this, out) };
}
