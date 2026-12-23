//! Shader objects: the bytecode parsed (dxbc.rs); a pixel shader also
//! translated to the kernel's program (ps.rs) and made there.

use alloc::boxed::Box;
use alloc::vec::Vec;

use gfx3d::raster3d::PsArgs;

use crate::com::*;
use crate::vtbl::*;

pub struct ShaderObj {
    pub code: Vec<u8>,
    pub sh: crate::dxbc::Shader,
    /// A pixel shader's translation and its kernel program.
    pub ps: Option<crate::ps::PsCode>,
    pub kernel: u64,
    /// Stream output: its declaration.
    pub so: Option<StreamOut>,
    /// On a GPU device (hw/): the driver's shader.
    pub hw: Option<crate::hw::Obj>,
}

/// One D3D11_SO_DECLARATION_ENTRY: (stream, semantic (None: a gap), its
/// index, first component, components, output slot).
pub type SoEntry = (u32, Option<Vec<u8>>, u32, u8, u8, u8);

pub struct StreamOut {
    pub entries: Vec<SoEntry>,
    pub strides: [u32; 4],
    /// The stream rasterized (u32::MAX: none).
    pub rasterized: u32,
}

impl Drop for ShaderObj {
    fn drop(&mut self) {
        crate::res::close_later(self.kernel);
    }
}

pub fn of<'a>(p: *mut Com) -> Option<&'a ShaderObj> {
    if p.is_null() {
        return None;
    }
    match body(p) {
        Body::Shader(s) => Some(s),
        _ => None,
    }
}

static VS_IIDS: [Guid; 2] = [IID_ID3D11DEVICECHILD, IID_ID3D11VERTEXSHADER];
static GS_IIDS: [Guid; 2] = [IID_ID3D11DEVICECHILD, IID_ID3D11GEOMETRYSHADER];
static PS_IIDS: [Guid; 2] = [IID_ID3D11DEVICECHILD, IID_ID3D11PIXELSHADER];
static HS_IIDS: [Guid; 2] = [IID_ID3D11DEVICECHILD, IID_ID3D11HULLSHADER];
static DS_IIDS: [Guid; 2] = [IID_ID3D11DEVICECHILD, IID_ID3D11DOMAINSHADER];

/// Make a shader of `kind` (0 pixel, 1 vertex, 2 geometry, 3 hull, 4
/// domain) from bytecode.
unsafe fn make(this: *mut Com, code: *const u8, len: usize, kind: u32, out: *mut *mut Com) -> i32 {
    if code.is_null() || len < 32 {
        return E_INVALIDARG;
    }
    let bytes = unsafe { core::slice::from_raw_parts(code, len) }.to_vec();
    let Some(sh) = crate::dxbc::parse(&bytes) else { return E_INVALIDARG };
    if sh.kind != kind {
        return E_INVALIDARG;
    }
    // Shader model 5 needs feature level 11_0.
    let dev = main_of(this);
    if sh.major >= 5 && crate::device::of(dev).level < 0xB000 {
        return E_INVALIDARG;
    }
    // On a GPU device the driver compiles the program; the software
    // path's translations aren't needed.
    if let Some(hd) = crate::device::of(dev).hw.as_deref_mut() {
        if kind >= 3 && crate::device::of(dev).level < 0xB000 {
            return E_INVALIDARG;
        }
        let hw = match crate::hw::Obj::shader(hd, kind, &bytes, &sh) {
            Ok(o) => Some(o),
            Err(e) => return e,
        };
        if out.is_null() {
            return S_FALSE;
        }
        let (vt, iids): (&'static Vtbl<7>, &'static [Guid]) = match kind {
            0 => (&ID3D11PIXELSHADER, &PS_IIDS),
            1 => (&ID3D11VERTEXSHADER, &VS_IIDS),
            3 => (&ID3D11HULLSHADER, &HS_IIDS),
            4 => (&ID3D11DOMAINSHADER, &DS_IIDS),
            _ => (&ID3D11GEOMETRYSHADER, &GS_IIDS),
        };
        unsafe { *out = Com::new(vt, iids, dev, Body::Shader(Box::new(ShaderObj { code: bytes, sh, ps: None, kernel: 0, so: None, hw }))) };
        return S_OK;
    }
    if (kind >= 3 && crate::device::of(dev).level < 0xB000) || (kind >= 1 && crate::vm::Vm::new(&sh).is_none()) {
        return E_INVALIDARG;
    }
    let mut ps = None;
    let mut kernel = 0u64;
    if kind == 0 {
        let Some(code) = crate::ps::translate(&sh) else {
            crate::com::unimplemented(b"pixel shader the kernel can't run\0");
            return E_INVALIDARG;
        };
        let args = PsArgs { code: code.ins.as_ptr() as u64, count: code.ins.len() as u32, inputs: code.inputs.len() as u32 };
        if gfx3d::gpu3d(7, 0, &args as *const _ as u64, &mut kernel as *mut u64 as u64) != 0 {
            crate::com::unimplemented(b"pixel shader the kernel refused\0");
            return E_INVALIDARG;
        }
        ps = Some(code);
    }
    if out.is_null() {
        crate::res::close_later(kernel);
        return S_FALSE;
    }
    let (vt, iids): (&'static Vtbl<7>, &'static [Guid]) = match kind {
        0 => (&ID3D11PIXELSHADER, &PS_IIDS),
        1 => (&ID3D11VERTEXSHADER, &VS_IIDS),
        3 => (&ID3D11HULLSHADER, &HS_IIDS),
        4 => (&ID3D11DOMAINSHADER, &DS_IIDS),
        _ => (&ID3D11GEOMETRYSHADER, &GS_IIDS),
    };
    unsafe { *out = Com::new(vt, iids, dev, Body::Shader(Box::new(ShaderObj { code: bytes, sh, ps, kernel, so: None, hw: None }))) };
    S_OK
}

pub unsafe extern "system" fn Dev_CreateVertexShader(this: *mut Com, code: *const u8, len: usize, _link: *mut Com, out: *mut *mut Com) -> i32 {
    unsafe { make(this, code, len, 1, out) }
}

pub unsafe extern "system" fn Dev_CreatePixelShader(this: *mut Com, code: *const u8, len: usize, _link: *mut Com, out: *mut *mut Com) -> i32 {
    unsafe { make(this, code, len, 0, out) }
}

/// Hull and domain shaders (feature level 11_0).
pub unsafe extern "system" fn Dev_CreateHullShader(this: *mut Com, code: *const u8, len: usize, _link: *mut Com, out: *mut *mut Com) -> i32 {
    unsafe { make(this, code, len, 3, out) }
}

pub unsafe extern "system" fn Dev_CreateDomainShader(this: *mut Com, code: *const u8, len: usize, _link: *mut Com, out: *mut *mut Com) -> i32 {
    unsafe { make(this, code, len, 4, out) }
}

pub unsafe extern "system" fn Dev_CreateGeometryShader(this: *mut Com, code: *const u8, len: usize, _link: *mut Com, out: *mut *mut Com) -> i32 {
    unsafe { make(this, code, len, 2, out) }
}

/// D3D11_SO_DECLARATION_ENTRY.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct SoDecl {
    pub stream: u32,
    pub name: *const u8,
    pub index: u32,
    pub start: u8,
    pub count: u8,
    pub slot: u8,
}

/// A geometry shader with stream output, or a vertex shader's code to
/// stream its vertices out with no geometry shader (the "geometry shader"
/// then only passes them on).
pub unsafe extern "system" fn Dev_CreateGeometryShaderWithStreamOutput(
    this: *mut Com,
    code: *const u8,
    len: usize,
    decls: *const SoDecl,
    n: u32,
    strides: *const u32,
    nstrides: u32,
    rasterized: u32,
    _link: *mut Com,
    out: *mut *mut Com,
) -> i32 {
    if code.is_null() || len < 32 || (decls.is_null() && n > 0) || n > 64 || nstrides > 4 {
        return E_INVALIDARG;
    }
    let bytes = unsafe { core::slice::from_raw_parts(code, len) }.to_vec();
    let Some(sh) = crate::dxbc::parse(&bytes) else { return E_INVALIDARG };
    let dev = main_of(this);
    let gpu = crate::device::of(dev).hw.is_some();
    // The software path runs the shader itself; the driver compiles it.
    if !matches!(sh.kind, 1 | 2) || (!gpu && crate::vm::Vm::new(&sh).is_none()) {
        return E_INVALIDARG;
    }
    let mut entries = Vec::new();
    for i in 0..n as usize {
        let d = unsafe { *decls.add(i) };
        let name = (!d.name.is_null()).then(|| unsafe { core::ffi::CStr::from_ptr(d.name as *const core::ffi::c_char) }.to_bytes().to_ascii_uppercase());
        if d.slot > 3 || d.start as u32 + d.count as u32 > 4 && name.is_some() {
            return E_INVALIDARG;
        }
        entries.push((d.stream, name, d.index, d.start, d.count, d.slot));
    }
    let mut st = [0u32; 4];
    for i in 0..nstrides as usize {
        st[i] = unsafe { *strides.add(i) };
    }
    let so = StreamOut { entries, strides: st, rasterized };
    let hw = match crate::device::of(dev).hw.as_deref_mut() {
        Some(hd) => match crate::hw::Obj::shader_so(hd, &bytes, &sh, &so) {
            Ok(o) => Some(o),
            Err(e) => return e,
        },
        None => None,
    };
    if out.is_null() {
        return S_FALSE;
    }
    unsafe { *out = Com::new(&ID3D11GEOMETRYSHADER, &GS_IIDS, dev, Body::Shader(Box::new(ShaderObj { code: bytes, sh, ps: None, kernel: 0, so: Some(so), hw }))) };
    S_OK
}
