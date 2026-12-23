//! W6b: what draws need on the driver: shaders, input layouts, state
//! objects, samplers, shader resource and depth-stencil views, and the draws
//! themselves. Before each draw the pipeline's bindings (context.rs) are set
//! on the driver, only what changed since the last.

use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use super::*;
use crate::context::Bindings;

// -----| driver objects |-----

/// An object the driver made: its private memory (the handle) and the
/// function that destroys it.
pub struct Obj {
    pub(super) dev: *mut Device,
    mem: Vec<u64>,
    destroy: usize,
    made: bool,
    /// A view's resource (its driver handle), which mustn't go before it.
    of: H,
}

/// A view (render target, shader resource, depth-stencil).
pub type View = Obj;

impl Obj {
    pub fn h(&self) -> H {
        self.mem.as_ptr() as H
    }

    /// Make one: `size` is CalcPrivate*Size's answer, `create(d, drv, h)`
    /// the call that makes it, `destroy` the slot that destroys it.
    fn make(d: &mut Device, what: &str, size: Option<usize>, destroy: usize, create: impl FnOnce(&mut Device, H, H) -> Option<()>) -> Result<Obj, i32> {
        let size = size.ok_or(E_NOTIMPL)?;
        let mut o = Obj { dev: d, mem: zeroed(size), destroy, made: false, of: 0 };
        let h = o.h();
        let drv = d.drv();
        d.checked(what, |d| create(d, drv, h))?.ok_or(E_NOTIMPL)?;
        o.made = true;
        trace(|| format!("{} at {:#x}", what, h));
        Ok(o)
    }

    /// A render target view of `res` (`dim`: the resource's API
    /// dimension): mip `mip`, slices `first`.. `first + count` (a buffer:
    /// elements).
    pub fn render_target(res: &Res, dim: u32, format: u32, mip: u32, first: u32, count: u32) -> Result<Obj, i32> {
        use crate::res::{DIM_BUFFER, DIM_TEXTURE1D, DIM_TEXTURE3D};
        let d = res.device();
        let mut a = [0u8; RTV_SIZE];
        let p = a.as_mut_ptr();
        // A cube texture's views are of the cube kind (faces as slices).
        let rd = match dim {
            DIM_BUFFER => RES_BUFFER,
            DIM_TEXTURE1D => RES_TEXTURE1D,
            DIM_TEXTURE3D => RES_TEXTURE3D,
            _ if res.cube => RES_TEXTURECUBE,
            _ => RES_TEXTURE2D,
        };
        unsafe {
            w64(p, RTV_RESOURCE, res.h() as u64);
            w32(p, RTV_FORMAT, format);
            w32(p, RTV_DIM, rd);
            let (m, f, n) = match rd {
                RES_BUFFER => (usize::MAX, RTV_BUF_FIRST, RTV_BUF_NUM),
                RES_TEXTURE1D => (RTV_T1_MIP, RTV_T1_FIRST, RTV_T1_ARRAY),
                RES_TEXTURE3D => (RTV_T3_MIP, RTV_T3_FIRST, RTV_T3_SIZE),
                RES_TEXTURECUBE => (RTV_CUBE_MIP, RTV_CUBE_FIRST, RTV_CUBE_ARRAY),
                _ => (RTV_T2_MIP, RTV_T2_FIRST, RTV_T2_ARRAY),
            };
            if m != usize::MAX {
                w32(p, m, mip);
            }
            w32(p, f, first);
            w32(p, n, if rd == RES_BUFFER { count } else { count.max(1) });
        }
        let drv = d.drv();
        let size = ddi!(d, DF_CALC_RTV_SIZE, fn(H, *const u8) -> usize, drv, p);
        let o = Obj::make(d, "CreateRenderTargetView", size, DF_DESTROY_RTV, |d, drv, h| ddi!(d, DF_CREATE_RTV, fn(H, *const u8, H, H) -> (), drv, p, h, h));
        o.map(|mut o| {
            o.of = res.h();
            o
        })
    }

    /// A shader resource view of `res`, as `v` (res.rs) describes it.
    pub fn shader_resource(res: &Res, v: &crate::res::View) -> Result<Obj, i32> {
        let d = res.device();
        let mut a = [0u8; SRV_SIZE];
        let p = a.as_mut_ptr();
        unsafe {
            w64(p, SRV_RESOURCE, res.h() as u64);
            w32(p, SRV_FORMAT, v.format);
            // D3D11_SRV_DIMENSION.
            match v.dim {
                1 => {
                    w32(p, SRV_DIM, RES_BUFFER);
                    w32(p, SRV_BUF_FIRST, v.desc[2]);
                    w32(p, SRV_BUF_NUM, v.desc[3]);
                }
                11 => {
                    w32(p, SRV_DIM, RES_BUFFEREX);
                    w32(p, SRV_BUFEX_FIRST, v.desc[2]);
                    w32(p, SRV_BUFEX_NUM, v.desc[3]);
                    w32(p, SRV_BUFEX_FLAGS, v.desc[4]);
                }
                2 | 3 => {
                    w32(p, SRV_DIM, RES_TEXTURE1D);
                    w32(p, SRV_T1_MIP, v.mip);
                    w32(p, SRV_T1_MIPS, v.mips);
                    w32(p, SRV_T1_FIRST, v.first);
                    w32(p, SRV_T1_ARRAY, v.slices);
                }
                4 | 5 => {
                    w32(p, SRV_DIM, RES_TEXTURE2D);
                    w32(p, SRV_T2_MIP, v.mip);
                    w32(p, SRV_T2_MIPS, v.mips);
                    w32(p, SRV_T2_FIRST, v.first);
                    w32(p, SRV_T2_ARRAY, v.slices);
                    // The plane read: depth for a depth/stencil format.
                    w32(p, SRV_T2_PLANE, 0);
                }
                6 | 7 => {
                    w32(p, SRV_DIM, RES_TEXTURE2D);
                    w32(p, SRV_T2_MIPS, 1);
                    w32(p, SRV_T2_FIRST, if v.dim == 7 { v.desc[2] } else { 0 });
                    w32(p, SRV_T2_ARRAY, if v.dim == 7 { v.desc[3] } else { 1 });
                }
                8 => {
                    w32(p, SRV_DIM, RES_TEXTURE3D);
                    w32(p, SRV_T3_MIP, v.mip);
                    w32(p, SRV_T3_MIPS, v.mips);
                }
                // A cube, a cube array (its first face and how many cubes).
                9 | 10 => {
                    w32(p, SRV_DIM, RES_TEXTURECUBE);
                    w32(p, SRV_CUBE_MIP, v.mip);
                    w32(p, SRV_CUBE_MIPS, v.mips);
                    w32(p, SRV_CUBE_FIRST, if v.dim == 10 { v.first } else { 0 });
                    w32(p, SRV_CUBE_NUM, if v.dim == 10 { v.slices } else { 1 });
                }
                _ => {
                    log(format!("shader resource views of dimension {} aren't on the GPU yet", v.dim));
                    return Err(E_NOTIMPL);
                }
            }
        }
        let drv = d.drv();
        let size = ddi!(d, DF_CALC_SRV_SIZE, fn(H, *const u8) -> usize, drv, p);
        let o = Obj::make(d, "CreateShaderResourceView", size, DF_DESTROY_SRV, |d, drv, h| ddi!(d, DF_CREATE_SRV, fn(H, *const u8, H, H) -> (), drv, p, h, h));
        o.map(|mut o| {
            o.of = res.h();
            o
        })
    }

    /// An unordered access view of `res`, as `v` (res.rs) describes it
    /// (D3D11_UAV_DIMENSION; a buffer's first element, count and flags in
    /// desc[2..5]).
    pub fn unordered_access(res: &Res, v: &crate::res::View) -> Result<Obj, i32> {
        let d = res.device();
        let mut a = [0u8; UAV_SIZE];
        let p = a.as_mut_ptr();
        unsafe {
            w64(p, UAV_RESOURCE, res.h() as u64);
            w32(p, UAV_FORMAT, v.format);
            match v.dim {
                1 => {
                    w32(p, UAV_DIM, RES_BUFFER);
                    w32(p, UAV_BUF_FIRST, v.desc[2]);
                    w32(p, UAV_BUF_NUM, v.desc[3]);
                    w32(p, UAV_BUF_FLAGS, v.desc[4] & (BUFFER_UAV_RAW | BUFFER_UAV_APPEND | BUFFER_UAV_COUNTER));
                }
                2 | 3 => {
                    w32(p, UAV_DIM, RES_TEXTURE1D);
                    w32(p, UAV_T1_MIP, v.mip);
                    w32(p, UAV_T1_FIRST, v.first);
                    w32(p, UAV_T1_ARRAY, v.slices);
                }
                4 | 5 => {
                    w32(p, UAV_DIM, RES_TEXTURE2D);
                    w32(p, UAV_T2_MIP, v.mip);
                    w32(p, UAV_T2_FIRST, v.first);
                    w32(p, UAV_T2_ARRAY, v.slices);
                    w32(p, UAV_T2_PLANE, 0);
                }
                8 => {
                    w32(p, UAV_DIM, RES_TEXTURE3D);
                    w32(p, UAV_T3_MIP, v.mip);
                    w32(p, UAV_T3_FIRST, v.first);
                    // -1: every depth slice from the first.
                    w32(p, UAV_T3_SIZE, v.desc[4]);
                }
                _ => {
                    log(format!("unordered access views of dimension {} aren't on the GPU yet", v.dim));
                    return Err(E_NOTIMPL);
                }
            }
        }
        let drv = d.drv();
        let size = ddi!(d, DF_CALC_UAV_SIZE, fn(H, *const u8) -> usize, drv, p);
        let o = Obj::make(d, "CreateUnorderedAccessView", size, DF_DESTROY_UAV, |d, drv, h| ddi!(d, DF_CREATE_UAV, fn(H, *const u8, H, H) -> (), drv, p, h, h));
        o.map(|mut o| {
            o.of = res.h();
            o
        })
    }

    /// ClearUnorderedAccessViewUint (`float` false: the values' bits) or
    /// ...Float.
    pub fn clear_uav(&self, v: &[u32; 4], float: bool) {
        let d = unsafe { &mut *self.dev };
        let drv = d.drv();
        if float {
            ddi!(d, DF_CLEAR_UAV_FLOAT, fn(H, H, *const u32) -> (), drv, self.h(), v.as_ptr());
        } else {
            ddi!(d, DF_CLEAR_UAV_UINT, fn(H, H, *const u32) -> (), drv, self.h(), v.as_ptr());
        }
        if !d.bound.written.contains(&self.of) {
            d.bound.written.push(self.of);
        }
    }

    /// CopyStructureCount: this view's count into `dst` at byte `off`.
    pub fn copy_count(&self, dst: &Res, off: u32) {
        let d = unsafe { &mut *self.dev };
        let drv = d.drv();
        ddi!(d, DF_COPY_STRUCTURE_COUNT, fn(H, H, u32, H) -> (), drv, dst.h(), off, self.h());
        if !d.bound.written.contains(&dst.h()) {
            d.bound.written.push(dst.h());
        }
    }

    /// A query (D3D11_QUERY `kind`, D3D11_QUERY_MISC `misc`) on the driver.
    pub fn query(d: &mut Device, kind: u32, misc: u32) -> Result<Obj, i32> {
        let mut a = [0u8; CQ_SIZE];
        let p = a.as_mut_ptr();
        unsafe {
            // The API's pipeline statistics are Direct3D 11's (with the
            // hull, domain and compute counts); the rest number alike.
            w32(p, CQ_QUERY, if kind == 4 { QUERY_PIPELINESTATS_11 } else { kind });
            w32(p, CQ_MISC, misc);
            w32(p, CQ_CONTEXT_TYPE, 0);
        }
        let drv = d.drv();
        let size = ddi!(d, DF_CALC_QUERY_SIZE, fn(H, *const u8) -> usize, drv, p);
        Obj::make(d, "CreateQuery", size, DF_DESTROY_QUERY, |d, drv, h| ddi!(d, DF_CREATE_QUERY, fn(H, *const u8, H, H) -> (), drv, p, h, h))
    }

    /// A depth-stencil view of `res`, as `v` describes it.
    pub fn depth_stencil(res: &Res, v: &crate::res::View) -> Result<Obj, i32> {
        let d = res.device();
        let mut a = [0u8; DSV_SIZE];
        let p = a.as_mut_ptr();
        unsafe {
            w64(p, DSV_RESOURCE, res.h() as u64);
            w32(p, DSV_FORMAT, v.format);
            // D3D11_DSV_DIMENSION: 1, 2 1D (array); 3-6 2D (array, MS); a
            // cube texture's are of the cube kind. Their (mip, first slice,
            // count) sit alike in each.
            let dim = if v.dim <= 2 { RES_TEXTURE1D } else if res.cube { RES_TEXTURECUBE } else { RES_TEXTURE2D };
            w32(p, DSV_DIM, dim);
            const _: () = assert!(DSV_CUBE_MIP == DSV_T2_MIP && DSV_CUBE_FIRST == DSV_T2_FIRST && DSV_CUBE_ARRAY == DSV_T2_ARRAY);
            const _: () = assert!(DSV_T1_MIP == DSV_T2_MIP && DSV_T1_FIRST == DSV_T2_FIRST && DSV_T1_ARRAY == DSV_T2_ARRAY);
            w32(p, DSV_FLAGS, (if v.flags & 1 != 0 { DSV_READ_ONLY_DEPTH } else { 0 }) | (if v.flags & 2 != 0 { DSV_READ_ONLY_STENCIL } else { 0 }));
            w32(p, DSV_T2_MIP, v.mip);
            w32(p, DSV_T2_FIRST, v.first);
            w32(p, DSV_T2_ARRAY, v.slices.max(1));
        }
        let drv = d.drv();
        let size = ddi!(d, DF_CALC_DSV_SIZE, fn(H, *const u8) -> usize, drv, p);
        let o = Obj::make(d, "CreateDepthStencilView", size, DF_DESTROY_DSV, |d, drv, h| ddi!(d, DF_CREATE_DSV, fn(H, *const u8, H, H) -> (), drv, p, h, h));
        o.map(|mut o| {
            o.of = res.h();
            o
        })
    }

    /// A shader of `kind` (0 pixel, 1 vertex, 2 geometry, 3 hull, 4
    /// domain, 5 compute): its program (the SHDR or SHEX chunk, as the
    /// runtime hands drivers) and the registers it reads and writes.
    pub fn shader(d: &mut Device, kind: u32, code: &[u8], sh: &crate::dxbc::Shader) -> Result<Obj, i32> {
        let Some(program) = crate::dxbc::program(code) else { return Err(E_INVALIDARG) };
        let drv = d.drv();
        let c = program.as_ptr();
        match kind {
            0 | 1 => {
                // From the declarations: the registers the shader uses.
                let ins = decl_entries(&sh.inputs, &sh.isgn);
                let outs = decl_entries(&sh.outputs, &sh.osgn);
                let sigs = stage_sigs(&ins, &outs);
                let s = sigs.as_ptr();
                let size = ddi!(d, DF_CALC_SHADER_SIZE, fn(H, *const u32, *const u8) -> usize, drv, c, s);
                let (create, what) = if kind == 0 { (DF_CREATE_PS, "CreatePixelShader") } else { (DF_CREATE_VS, "CreateVertexShader") };
                Obj::make(d, what, size, DF_DESTROY_SHADER, |d, drv, h| ddi!(d, create, fn(H, *const u32, H, H, *const u8) -> (), drv, c, h, h, s))
            }
            2 => {
                let ins = sig_entries(&sh.isgn);
                let outs = sig_entries(&sh.osgn);
                let sigs = stage_sigs(&ins, &outs);
                let s = sigs.as_ptr();
                let size = ddi!(d, DF_CALC_SHADER_SIZE, fn(H, *const u32, *const u8) -> usize, drv, c, s);
                Obj::make(d, "CreateGeometryShader", size, DF_DESTROY_SHADER, |d, drv, h| ddi!(d, DF_CREATE_GS, fn(H, *const u32, H, H, *const u8) -> (), drv, c, h, h, s))
            }
            3 | 4 => {
                let ins = sig_entries(&sh.isgn);
                let outs = sig_entries(&sh.osgn);
                let pcs = sig_entries(&sh.pcsg);
                let mut sigs = [0u8; TSIGS_SIZE];
                let s = sigs.as_mut_ptr();
                unsafe {
                    w64(s, TSIGS_IN, ins.as_ptr() as u64);
                    w32(s, TSIGS_NUM_IN, (ins.len() / SIG_SIZE) as u32);
                    w64(s, TSIGS_OUT, outs.as_ptr() as u64);
                    w32(s, TSIGS_NUM_OUT, (outs.len() / SIG_SIZE) as u32);
                    w64(s, TSIGS_PC, pcs.as_ptr() as u64);
                    w32(s, TSIGS_NUM_PC, (pcs.len() / SIG_SIZE) as u32);
                }
                let s = s as *const u8;
                let size = ddi!(d, DF_CALC_TESS_SIZE, fn(H, *const u32, *const u8) -> usize, drv, c, s);
                let (create, what) = if kind == 3 { (DF_CREATE_HS, "CreateHullShader") } else { (DF_CREATE_DS, "CreateDomainShader") };
                Obj::make(d, what, size, DF_DESTROY_SHADER, |d, drv, h| ddi!(d, create, fn(H, *const u32, H, H, *const u8) -> (), drv, c, h, h, s))
            }
            5 => {
                // A compute shader has no signatures to pass.
                let sigs = stage_sigs(&[], &[]);
                let size = ddi!(d, DF_CALC_SHADER_SIZE, fn(H, *const u32, *const u8) -> usize, drv, c, sigs.as_ptr());
                Obj::make(d, "CreateComputeShader", size, DF_DESTROY_SHADER, |d, drv, h| ddi!(d, DF_CREATE_CS, fn(H, *const u32, H, H) -> (), drv, c, h, h))
            }
            _ => Err(E_INVALIDARG),
        }
    }

    /// A geometry shader with stream output (`sh` a geometry shader's), or
    /// a vertex shader's outputs streamed out with no geometry shader (the
    /// driver is given no program: a geometry shader that passes vertices
    /// on, as the runtime does).
    pub fn shader_so(d: &mut Device, code: &[u8], sh: &crate::dxbc::Shader, so: &crate::shader::StreamOut) -> Result<Obj, i32> {
        let Some(program) = crate::dxbc::program(code) else { return Err(E_INVALIDARG) };
        let c = if sh.kind == 2 { program.as_ptr() } else { core::ptr::null() };
        // A vertex shader's outputs are both sides of its pass-through.
        let ins = sig_entries(if sh.kind == 2 { &sh.isgn } else { &sh.osgn });
        let outs = sig_entries(&sh.osgn);
        let sigs = stage_sigs(&ins, &outs);
        let s = sigs.as_ptr();
        let mut decl = Vec::new();
        for e in &so.entries {
            // The register holding the semantic (in its stream), and its
            // components: the start counts from the element's first one.
            let found = e.1.as_ref().and_then(|name| sh.osgn.iter().find(|x| &x.name == name && x.index == e.2 && x.stream == e.0));
            let (reg, mask) = match found {
                Some(x) => (x.reg, (((1u32 << e.4) - 1) << (e.3 as u32 + x.mask.trailing_zeros())) & 15),
                None if e.1.is_none() => (SO_REGISTER_GAP, ((1u32 << e.4) - 1) << e.3),
                None => return Err(E_INVALIDARG),
            };
            let mut x = [0u8; SODE_SIZE];
            unsafe {
                w32(x.as_mut_ptr(), SODE_STREAM, e.0);
                w32(x.as_mut_ptr(), SODE_SLOT, e.5 as u32);
                w32(x.as_mut_ptr(), SODE_REGISTER, reg);
                x[SODE_MASK] = mask as u8;
            }
            decl.extend_from_slice(&x);
        }
        // Strides: as given, or each slot's entries added up.
        let mut strides = so.strides;
        for (k, st) in strides.iter_mut().enumerate() {
            if *st == 0 {
                *st = so.entries.iter().filter(|e| e.5 as usize == k).map(|e| e.4 as u32 * 4).sum();
            }
        }
        let nstrides = 1 + (0..4).rev().find(|&k| strides[k] != 0).unwrap_or(0);
        let mut a = [0u8; GSSO_SIZE];
        let p = a.as_mut_ptr();
        unsafe {
            w64(p, GSSO_CODE, c as u64);
            w64(p, GSSO_DECL, decl.as_ptr() as u64);
            w32(p, GSSO_NUM, (decl.len() / SODE_SIZE) as u32);
            w64(p, GSSO_STRIDES, strides.as_ptr() as u64);
            w32(p, GSSO_NUM_STRIDES, nstrides as u32);
            w32(p, GSSO_RASTERIZED, so.rasterized);
        }
        let drv = d.drv();
        let size = ddi!(d, DF_CALC_GS_SO_SIZE, fn(H, *const u8, *const u8) -> usize, drv, p, s);
        Obj::make(d, "CreateGeometryShaderWithStreamOutput", size, DF_DESTROY_SHADER, |d, drv, h| {
            ddi!(d, DF_CREATE_GS_SO, fn(H, *const u8, H, H, *const u8) -> (), drv, p, h, h, s)
        })
    }

    /// An input layout: `elems` matched to the vertex shader's inputs
    /// (`isgn`, the signature of the code CreateInputLayout was given) by
    /// semantic. Elements it doesn't read aren't passed on.
    pub fn element_layout(d: &mut Device, elems: &[crate::state::Element], isgn: &[crate::dxbc::SigElem]) -> Result<Obj, i32> {
        let mut list = Vec::new();
        for e in elems {
            let Some(s) = isgn.iter().find(|s| s.index == e.index && s.name.eq_ignore_ascii_case(&e.name)) else { continue };
            let mut ie = [0u8; IE_SIZE];
            let p = ie.as_mut_ptr();
            unsafe {
                w32(p, IE_SLOT, e.slot);
                w32(p, IE_OFFSET, e.offset);
                w32(p, IE_FORMAT, e.format);
                w32(p, IE_CLASS, if e.instanced { INPUT_PER_INSTANCE } else { 0 });
                w32(p, IE_STEP, if e.instanced { e.step } else { 0 });
                w32(p, IE_REGISTER, s.reg);
            }
            list.extend_from_slice(&ie);
        }
        let mut a = [0u8; CEL_SIZE];
        let p = a.as_mut_ptr();
        unsafe {
            w64(p, CEL_LIST, list.as_ptr() as u64);
            w32(p, CEL_NUM, (list.len() / IE_SIZE) as u32);
        }
        let drv = d.drv();
        let size = ddi!(d, DF_CALC_LAYOUT_SIZE, fn(H, *const u8) -> usize, drv, p);
        Obj::make(d, "CreateElementLayout", size, DF_DESTROY_LAYOUT, |d, drv, h| ddi!(d, DF_CREATE_LAYOUT, fn(H, *const u8, H, H) -> (), drv, p, h, h))
    }

    /// A state object or sampler, from its API description.
    pub fn state(d: &mut Device, s: &crate::state::StateObj) -> Result<Obj, i32> {
        use crate::state::StateObj;
        let drv = d.drv();
        match s {
            StateObj::Blend(b) => {
                let mut a = [0u8; BD_SIZE];
                let p = a.as_mut_ptr();
                unsafe {
                    w32(p, BD_ALPHA_TO_COVERAGE, b.alpha_to_coverage as u32);
                    w32(p, BD_INDEPENDENT, b.independent as u32);
                    for i in 0..8 {
                        // Without independent blending, the first's for all.
                        let t = if b.independent != 0 { &b.rt[i] } else { &b.rt[0] };
                        let q = p.add(BD_RT + i * BD_RT_SIZE);
                        w32(q, BT_ENABLE, t.enable as u32);
                        w32(q, BT_SRC, t.src);
                        w32(q, BT_DST, t.dst);
                        w32(q, BT_OP, t.op);
                        w32(q, BT_SRC_A, t.src_a);
                        w32(q, BT_DST_A, t.dst_a);
                        w32(q, BT_OP_A, t.op_a);
                        w32(q, BT_LOGIC_OP, LOGIC_OP_NOOP);
                        *q.add(BT_MASK) = t.mask;
                    }
                }
                let size = ddi!(d, DF_CALC_BLEND_SIZE, fn(H, *const u8) -> usize, drv, p);
                Obj::make(d, "CreateBlendState", size, DF_DESTROY_BLEND, |d, drv, h| ddi!(d, DF_CREATE_BLEND, fn(H, *const u8, H, H) -> (), drv, p, h, h))
            }
            StateObj::DepthStencil(s) => {
                let mut a = [0u8; DS_SIZE];
                let p = a.as_mut_ptr();
                unsafe {
                    w32(p, DS_DEPTH, s.depth as u32);
                    w32(p, DS_WRITE_MASK, s.write_mask);
                    w32(p, DS_FUNC, s.func);
                    w32(p, DS_STENCIL, s.stencil as u32);
                    // Direct3D 11's stencil is two-sided whenever it's on.
                    w32(p, DS_FRONT_ENABLE, s.stencil as u32);
                    w32(p, DS_BACK_ENABLE, s.stencil as u32);
                    *p.add(DS_READ) = s.read;
                    *p.add(DS_WRITE) = s.write;
                    for (at, o) in [(DS_FRONT, &s.front), (DS_BACK, &s.back)] {
                        w32(p, at + SO_FAIL, o.fail);
                        w32(p, at + SO_DEPTH_FAIL, o.depth_fail);
                        w32(p, at + SO_PASS, o.pass);
                        w32(p, at + SO_FUNC, o.func);
                    }
                }
                let size = ddi!(d, DF_CALC_DSS_SIZE, fn(H, *const u8) -> usize, drv, p);
                Obj::make(d, "CreateDepthStencilState", size, DF_DESTROY_DSS, |d, drv, h| ddi!(d, DF_CREATE_DSS, fn(H, *const u8, H, H) -> (), drv, p, h, h))
            }
            StateObj::Rasterizer(r) => {
                let mut a = [0u8; RS_SIZE];
                let p = a.as_mut_ptr();
                unsafe {
                    w32(p, RS_FILL, r.fill);
                    w32(p, RS_CULL, r.cull);
                    w32(p, RS_FRONT_CCW, r.front_ccw as u32);
                    w32(p, RS_BIAS, r.bias as u32);
                    w32(p, RS_BIAS_CLAMP, r.bias_clamp.to_bits());
                    w32(p, RS_SLOPE_BIAS, r.slope_bias.to_bits());
                    w32(p, RS_DEPTH_CLIP, r.depth_clip as u32);
                    w32(p, RS_SCISSOR, r.scissor as u32);
                    w32(p, RS_MULTISAMPLE, r.multisample as u32);
                    w32(p, RS_AA_LINES, r.aa_lines as u32);
                }
                let size = ddi!(d, DF_CALC_RS_SIZE, fn(H, *const u8) -> usize, drv, p);
                Obj::make(d, "CreateRasterizerState", size, DF_DESTROY_RS, |d, drv, h| ddi!(d, DF_CREATE_RS, fn(H, *const u8, H, H) -> (), drv, p, h, h))
            }
            StateObj::Sampler(s) => {
                let mut a = [0u8; SD_SIZE];
                let p = a.as_mut_ptr();
                unsafe {
                    w32(p, SD_FILTER, s.filter);
                    for i in 0..3 {
                        w32(p, SD_ADDRESS + 4 * i, s.address[i]);
                    }
                    w32(p, SD_LOD_BIAS, s.lod_bias.to_bits());
                    w32(p, SD_ANISOTROPY, s.anisotropy);
                    w32(p, SD_COMPARE, s.compare);
                    for i in 0..4 {
                        w32(p, SD_BORDER + 4 * i, s.border[i].to_bits());
                    }
                    w32(p, SD_MIN_LOD, s.min_lod.to_bits());
                    w32(p, SD_MAX_LOD, s.max_lod.to_bits());
                }
                let size = ddi!(d, DF_CALC_SAMPLER_SIZE, fn(H, *const u8) -> usize, drv, p);
                Obj::make(d, "CreateSampler", size, DF_DESTROY_SAMPLER, |d, drv, h| ddi!(d, DF_CREATE_SAMPLER, fn(H, *const u8, H, H) -> (), drv, p, h, h))
            }
        }
    }

    /// Clear a depth-stencil view (`flags`: D3D11_CLEAR_DEPTH 1, STENCIL 2,
    /// the DDI's alike).
    pub fn clear_dsv(&self, flags: u32, depth: f32, stencil: u8) {
        let d = unsafe { &mut *self.dev };
        let drv = d.drv();
        let f = (if flags & 1 != 0 { CLEAR_DEPTH } else { 0 }) | (if flags & 2 != 0 { CLEAR_STENCIL } else { 0 });
        ddi!(d, DF_CLEAR_DSV, fn(H, H, u32, f32, u8) -> (), drv, self.h(), f, depth, stencil);
    }

    /// GenerateMips on a shader resource view.
    pub fn gen_mips(&self) {
        let d = unsafe { &mut *self.dev };
        let drv = d.drv();
        ddi!(d, DF_GEN_MIPS, fn(H, H) -> (), drv, self.h());
    }
}

impl Drop for Obj {
    fn drop(&mut self) {
        if !self.made {
            return;
        }
        let d = unsafe { &mut *self.dev };
        let h = self.h();
        d.retire(h, self.destroy, core::mem::take(&mut self.mem), self.of);
    }
}

/// Signature entries (D3D11_1DDIARG_SIGNATURE_ENTRY2) for the registers a
/// shader declares (`decls`), typed from its signature `sig`.
fn decl_entries(decls: &[crate::dxbc::InDecl], sig: &[crate::dxbc::SigElem]) -> Vec<u8> {
    let mut v = Vec::new();
    for x in decls.iter().filter(|x| x.special == 0) {
        let ty = sig.iter().find(|e| e.reg == x.reg && e.mask & x.mask != 0).map_or(3, |e| e.ctype);
        v.extend_from_slice(&sig_entry(x.sysval, x.reg, x.mask, ty));
    }
    v
}

/// Signature entries from a signature chunk. Its system values are D3D_NAME
/// ones, which number as the bytecode's (D3D10_SB_NAME) up to the sample
/// index. A tessellation factor is one D3D_NAME for each kind, told apart by
/// its semantic index, where the bytecode has a name for each: a quad's
/// edges (11) are 11-14, its insides (12) 15-16, a triangle's edges (13)
/// 17-19, its inside (14) 20, a line's detail and density (15, 16) 21 and
/// 22. Targets, depth and coverage (64 on) aren't system values there.
/// Elements in no register (read through special operands) are left out.
fn sig_entries(sig: &[crate::dxbc::SigElem]) -> Vec<u8> {
    let mut v = Vec::new();
    for e in sig.iter().filter(|e| e.reg != u32::MAX) {
        let name = match e.sysval {
            11 => 11 + e.index.min(3),
            12 => 15 + e.index.min(1),
            13 => 17 + e.index.min(2),
            14 => 20,
            15 => 21,
            16 => 22,
            n if n > 16 => 0,
            n => n,
        };
        v.extend_from_slice(&sig_entry(name, e.reg, e.mask, e.ctype));
    }
    v
}

fn sig_entry(name: u32, reg: u32, mask: u8, ty: u32) -> [u8; SIG_SIZE] {
    let mut e = [0u8; SIG_SIZE];
    unsafe {
        w32(e.as_mut_ptr(), SIG_NAME, name);
        w32(e.as_mut_ptr(), SIG_REGISTER, reg);
        w32(e.as_mut_ptr(), SIG_MASK, mask as u32);
        w32(e.as_mut_ptr(), SIG_TYPE, ty);
    }
    e
}

/// D3D11_1DDIARG_STAGE_IO_SIGNATURES for entries `ins` and `outs` (which
/// must outlive it).
fn stage_sigs(ins: &[u8], outs: &[u8]) -> [u8; SIGS_SIZE] {
    let mut sigs = [0u8; SIGS_SIZE];
    let s = sigs.as_mut_ptr();
    unsafe {
        w64(s, SIGS_IN, ins.as_ptr() as u64);
        w32(s, SIGS_NUM_IN, (ins.len() / SIG_SIZE) as u32);
        w64(s, SIGS_OUT, outs.as_ptr() as u64);
        w32(s, SIGS_NUM_OUT, (outs.len() / SIG_SIZE) as u32);
    }
    sigs
}

// -----| what's set on the driver |-----

/// The pipeline as the driver has it: handles (0: none).
#[derive(Default)]
pub struct Bound {
    /// By stage: vertex, hull, domain, geometry, pixel.
    shaders: [H; 5],
    layout: H,
    vbs: [(H, u32, u32); 32],
    ib: (H, u32, u32),
    topology: u32,
    /// Each graphics stage's constant buffers, views and samplers (by
    /// stage, as `shaders`).
    cbs: [[H; 14]; 5],
    srvs: [Vec<H>; 5],
    /// Each of those views' resource.
    srv_res: [Vec<H>; 5],
    samplers: [[H; 16]; 5],
    /// Stream output targets and the offset last given (u32::MAX: on
    /// from where the last draw left off).
    so: [(H, u32); 4],
    rs: H,
    blend: (H, [u32; 4], u32),
    dss: (H, u32),
    viewports: Vec<[f32; 6]>,
    scissors: Vec<[i32; 4]>,
    rtvs: Vec<H>,
    dsv: H,
    /// The drawing stages' unordered access views and their resources.
    uavs: [H; 8],
    uav_res: [H; 8],
    /// The predicate and the value that skips draws.
    predicate: (H, i32),
    /// The compute shader, its constant buffers, views, samplers and
    /// unordered access views (with each one's resource).
    cs: H,
    cs_cbs: [H; 14],
    cs_srvs: Vec<H>,
    cs_srv_res: Vec<H>,
    cs_samplers: [H; 16],
    cs_uavs: [H; 8],
    cs_uav_res: [H; 8],
    /// Resources drawn into since they were last read through a view
    /// (the driver's told before they are: a read-after-write hazard).
    pub(super) written: Vec<H>,
}

impl Bound {
    fn holds(&self, h: H) -> bool {
        self.shaders.contains(&h)
            || self.layout == h
            || self.vbs.iter().any(|v| v.0 == h)
            || self.ib.0 == h
            || self.cbs.iter().any(|c| c.contains(&h))
            || self.srvs.iter().any(|s| s.contains(&h))
            || self.samplers.iter().any(|s| s.contains(&h))
            || self.rs == h
            || self.blend.0 == h
            || self.dss.0 == h
            || self.rtvs.contains(&h)
            || self.dsv == h
            || self.uavs.contains(&h)
            || self.predicate.0 == h
            || self.so.iter().any(|t| t.0 == h)
            || self.cs == h
            || self.cs_cbs.contains(&h)
            || self.cs_srvs.contains(&h)
            || self.cs_samplers.contains(&h)
            || self.cs_uavs.contains(&h)
    }
}

/// Direct3D's default states, for when none is set (drivers are always
/// given one).
pub struct Defaults {
    blend: Obj,
    dss: Obj,
    rs: Obj,
    sampler: Obj,
}

/// A draw call's arguments.
pub enum Draw {
    Plain { count: u32, start: u32 },
    Indexed { count: u32, start: u32, base: i32 },
    Instanced { count: u32, instances: u32, start: u32, start_instance: u32 },
    IndexedInstanced { count: u32, instances: u32, start: u32, base: i32, start_instance: u32 },
    /// DrawInstancedIndirect (`indexed`: DrawIndexedInstancedIndirect): the
    /// arguments in a buffer at an offset.
    Indirect { indexed: bool, args: *mut Com, offset: u32 },
    /// DrawAuto: as many vertices as stream output put in vertex buffer 0.
    Auto,
}


/// The driver's handle of a buffer bound (0: none). Err: it's not on the GPU.
fn res_h(p: *mut Com) -> Result<H, String> {
    if p.is_null() {
        return Ok(0);
    }
    crate::res::resource(p).hw.as_ref().map(|r| r.h()).ok_or_else(|| String::from("a resource that isn't on the GPU"))
}

fn view_h(p: *mut Com) -> Result<H, String> {
    match crate::res::view(p) {
        None => Ok(0),
        Some(v) => v.hw.as_ref().map(|o| o.h()).ok_or_else(|| format!("a view (kind {}) that isn't on the GPU", v.kind)),
    }
}

/// The resource a view is of: its driver handle.
fn view_res_h(p: *mut Com) -> H {
    crate::res::view(p).and_then(|v| crate::res::resource(v.res).hw.as_ref().map(|r| r.h())).unwrap_or(0)
}

fn query_h(p: *mut Com) -> Result<H, String> {
    if p.is_null() {
        return Ok(0);
    }
    crate::state::query_hw(p).ok_or_else(|| String::from("a predicate that isn't on the GPU"))
}

fn state_h(p: *mut Com) -> Result<Option<H>, String> {
    if p.is_null() {
        return Ok(None);
    }
    crate::state::state_hw(p).map(Some).ok_or_else(|| String::from("a state object that isn't on the GPU"))
}

impl Device {
    /// An object is going. If the driver still has it set (the pipeline is
    /// only brought up to date at draws), it stays until a draw has set
    /// something else in its place: the driver is never asked to unbind
    /// what the program didn't, which the runtime never does either.
    /// A resource also stays while a view of it does (`of`: a view's
    /// resource), as a view keeps its resource on Windows.
    pub(crate) fn retire(&mut self, h: H, destroy: usize, mem: Vec<u64>, of: H) {
        self.pending.push((h, destroy, mem, of));
        self.reap(false);
    }

    fn destroy_now(&mut self, h: H, destroy: usize) {
        let drv = self.drv();
        ddi!(self, destroy, fn(H, H) -> (), drv, h);
        if destroy == DF_DESTROY_RESOURCE {
            self.bound.written.retain(|&w| w != h);
            self.resources.retain(|r| r.0 != h);
        }
    }

    /// Destroy what was kept for the driver and isn't set any more (`all`:
    /// everything, the device going): views before their resources.
    pub(crate) fn reap(&mut self, all: bool) {
        loop {
            let pending = &self.pending;
            let free = |i: usize| {
                let h = pending[i].0;
                (all || !self.bound.holds(h)) && !pending.iter().any(|p| p.3 == h)
            };
            let Some(i) = (0..pending.len()).find(|&i| free(i)) else {
                break;
            };
            let (h, destroy, mem, _) = self.pending.swap_remove(i);
            self.destroy_now(h, destroy);
            drop(mem);
        }
    }

    /// Direct3D's default states, made on the driver.
    fn make_defaults(&mut self) -> Result<(), String> {
        use crate::state::StateObj;
        let blend = Obj::state(self, &StateObj::Blend(crate::state::BlendDesc::default_state()));
        let dss = Obj::state(self, &StateObj::DepthStencil(crate::state::DepthStencilDesc::default_state()));
        let rs = Obj::state(self, &StateObj::Rasterizer(crate::state::RasterizerDesc::default_state()));
        let sampler = Obj::state(self, &StateObj::Sampler(crate::state::SamplerDesc::default_state()));
        match (blend, dss, rs, sampler) {
            (Ok(blend), Ok(dss), Ok(rs), Ok(sampler)) => {
                self.defaults = Some(Box::new(Defaults { blend, dss, rs, sampler }));
                Ok(())
            }
            _ => Err(String::from("the default states couldn't be made")),
        }
    }

    /// Set the pipeline `s` on the driver: what differs from what it has.
    fn apply(&mut self, s: &Bindings) -> Result<(), String> {
        if self.defaults.is_none() {
            self.make_defaults()?;
        }
        let drv = self.drv();

        // Shaders.
        let mut shaders = [0; 5];
        for (st, sh) in shaders.iter_mut().enumerate() {
            let p = s.stages[st].shader;
            if p.is_null() {
                continue;
            }
            *sh = crate::shader::of(p).and_then(|o| o.hw.as_ref()).map(|o| o.h()).ok_or_else(|| {
                format!("a {} shader that isn't on the GPU", ["vertex", "hull", "domain", "geometry", "pixel"][st])
            })?;
        }
        if shaders[0] == 0 {
            return Err(String::from("no vertex shader"));
        }
        if s.topology == 0 {
            return Err(String::from("no topology"));
        }
        let set = [DF_VS_SET_SHADER, DF_HS_SET_SHADER, DF_DS_SET_SHADER, DF_GS_SET_SHADER, DF_PS_SET_SHADER];
        for st in 0..5 {
            if shaders[st] != self.bound.shaders[st] {
                ddi!(self, set[st], fn(H, H) -> (), drv, shaders[st]);
                self.bound.shaders[st] = shaders[st];
            }
        }

        // The input assembler.
        let layout = match unsafe { s.layout.as_ref() } {
            None => 0,
            Some(_) => match body(s.layout) {
                Body::InputLayout(l) => l.hw.as_ref().map_or(0, |o| o.h()),
                _ => 0,
            },
        };
        if layout != self.bound.layout {
            ddi!(self, DF_IA_SET_LAYOUT, fn(H, H) -> (), drv, layout);
            self.bound.layout = layout;
        }
        let mut vbs = [(0, 0, 0); 32];
        for (i, v) in s.vbs.iter().enumerate() {
            vbs[i] = (res_h(v.0)?, v.1, v.2);
        }
        if vbs != self.bound.vbs {
            let n = 1 + (0..32).rev().find(|&i| vbs[i].0 != 0 || self.bound.vbs[i].0 != 0).unwrap_or(0);
            let hs: Vec<H> = vbs[..n].iter().map(|v| v.0).collect();
            let strides: Vec<u32> = vbs[..n].iter().map(|v| v.1).collect();
            let offs: Vec<u32> = vbs[..n].iter().map(|v| v.2).collect();
            ddi!(self, DF_IA_SET_VBS, fn(H, u32, u32, *const H, *const u32, *const u32) -> (), drv, 0, n as u32, hs.as_ptr(), strides.as_ptr(), offs.as_ptr());
            self.bound.vbs = vbs;
        }
        let ib = match res_h(s.ib.0)? {
            0 => (0, 0, 0),
            h => (h, s.ib.1, s.ib.2),
        };
        if ib != self.bound.ib {
            ddi!(self, DF_IA_SET_IB, fn(H, H, u32, u32) -> (), drv, ib.0, ib.1, ib.2);
            self.bound.ib = ib;
        }
        if s.topology != self.bound.topology {
            ddi!(self, DF_IA_SET_TOPOLOGY, fn(H, u32) -> (), drv, s.topology);
            self.bound.topology = s.topology;
        }
        let predicate = (query_h(s.predicate.0)?, s.predicate.1);
        if predicate != self.bound.predicate {
            ddi!(self, DF_SET_PREDICATION, fn(H, H, i32) -> (), drv, predicate.0, predicate.1);
            self.bound.predicate = predicate;
        }

        // Render targets (before the views read: their resources are then
        // known to have been drawn into).
        let mut rtvs = Vec::new();
        for &v in &s.rtvs {
            rtvs.push(view_h(v)?);
        }
        while rtvs.last() == Some(&0) {
            rtvs.pop();
        }
        let dsv = view_h(s.dsv)?;
        // Unordered access views share the targets' slots, after them.
        let mut uavs = [0; 8];
        let mut uav_res = [0; 8];
        for (i, &v) in s.uavs.iter().enumerate().skip(rtvs.len()) {
            uavs[i] = view_h(v)?;
            uav_res[i] = view_res_h(v);
        }
        let counted = (0..8).any(|i| uavs[i] != 0 && s.uav_counts[i] != u32::MAX);
        let retargeted = rtvs != self.bound.rtvs || dsv != self.bound.dsv || uavs != self.bound.uavs;
        if retargeted || counted {
            // Nothing's bound to read and write at once, even in passing.
            self.unbind_srvs(&uav_res);
            self.unbind_cs_srvs(&uav_res);
            self.unbind_cs_uavs(&uav_res);
            self.set_targets(rtvs, dsv, uavs, uav_res, &s.uav_counts);
        }
        let targets: Vec<H> = s.rtvs.iter().chain(core::iter::once(&s.dsv)).map(|&v| view_res_h(v)).chain(uav_res).filter(|&r| r != 0).collect();
        // Those written before this draw: it may read a level (or slice)
        // of one that an earlier draw wrote, and write another.
        let before: Vec<H> = targets.iter().copied().filter(|r| self.bound.written.contains(r)).collect();
        for &r in &targets {
            if !self.bound.written.contains(&r) {
                self.bound.written.push(r);
            }
        }

        // Stream output: offsets as set (u32::MAX: append), sent again
        // whenever the program sets them (draw() then marks them used).
        let mut so = [(0, 0); 4];
        for (i, t) in s.so.iter().enumerate() {
            so[i] = match res_h(t.0)? {
                0 => (0, 0),
                h => (h, t.1),
            };
        }
        // An offset given is always sent: the driver has moved on from it,
        // even if it's what was sent last.
        if so != self.bound.so || so.iter().any(|t| t.0 != 0 && t.1 != u32::MAX) {
            let n = 1 + (0..4).rev().find(|&i| so[i].0 != 0 || self.bound.so[i].0 != 0).unwrap_or(0);
            let hs: Vec<H> = so[..n].iter().map(|t| t.0).collect();
            let offs: Vec<u32> = so[..n].iter().map(|t| t.1).collect();
            ddi!(self, DF_SO_SET_TARGETS, fn(H, u32, u32, *const H, *const u32) -> (), drv, n as u32, 0, hs.as_ptr(), offs.as_ptr());
            self.bound.so = so;
        }
        for t in so.iter().filter(|t| t.0 != 0) {
            if !self.bound.written.contains(&t.0) {
                self.bound.written.push(t.0);
            }
        }

        // Each stage's resources.
        let defaults = self.defaults.as_ref().map(|d| (d.blend.h(), d.dss.h(), d.rs.h(), d.sampler.h())).unwrap();
        for k in 0..5 {
            let st = k;
            let stage = &s.stages[st];
            // A stage with no shader reads nothing: what it has stays (as
            // a runtime that sets only what changes would leave it).
            if shaders[st] == 0 {
                continue;
            }
            let (set_cb, set_srv, set_smp) = STAGE_SETS[k];
            let mut cbs = [0; 14];
            for (i, &b) in stage.cbs.iter().enumerate() {
                cbs[i] = res_h(b)?;
            }
            if cbs != self.bound.cbs[k] {
                let n = 1 + (0..14).rev().find(|&i| cbs[i] != 0 || self.bound.cbs[k][i] != 0).unwrap_or(0);
                ddi!(self, set_cb, fn(H, u32, u32, *const H, *const u32, *const u32) -> (), drv, 0, n as u32, cbs.as_ptr(), core::ptr::null(), core::ptr::null());
                self.bound.cbs[k] = cbs;
            }
            let mut srvs = Vec::new();
            for &v in &stage.srvs {
                srvs.push(view_h(v)?);
            }
            while srvs.last() == Some(&0) {
                srvs.pop();
            }
            // Read after drawn into: the driver's told first.
            for (i, &v) in stage.srvs.iter().enumerate().take(srvs.len()) {
                let r = view_res_h(v);
                if r != 0 && targets.contains(&r) {
                    // While neither side changes, what's written isn't
                    // what's read: said once.
                    if before.contains(&r) && (retargeted || srvs != self.bound.srvs[k]) {
                        self.hazard(srvs[i], r);
                    }
                } else if r != 0 {
                    if let Some(at) = self.bound.written.iter().position(|&w| w == r) {
                        self.bound.written.swap_remove(at);
                        self.hazard(srvs[i], r);
                    }
                }
            }
            if srvs != self.bound.srvs[k] {
                // A resource read here that compute shaders have as an
                // unordered access view: unbound there first.
                let res: Vec<H> = stage.srvs.iter().take(srvs.len()).map(|&v| view_res_h(v)).collect();
                self.unbind_cs_uavs(&res);
                let n = srvs.len().max(self.bound.srvs[k].len());
                let mut all = srvs.clone();
                all.resize(n, 0);
                ddi!(self, set_srv, fn(H, u32, u32, *const H) -> (), drv, 0, n as u32, all.as_ptr());
                self.bound.srvs[k] = srvs;
                self.bound.srv_res[k] = res;
            }
            // Samplers: the default one where the shader samples through
            // a slot nothing's set in.
            let mut smps = [0; 16];
            for (i, &p) in stage.samplers.iter().enumerate() {
                smps[i] = state_h(p)?.unwrap_or(0);
            }
            if let Some(sh) = crate::shader::of(stage.shader) {
                for &(r, _) in &sh.sh.samplers {
                    if (r as usize) < 16 && smps[r as usize] == 0 {
                        smps[r as usize] = defaults.3;
                    }
                }
            }
            if smps != self.bound.samplers[k] {
                let n = 1 + (0..16).rev().find(|&i| smps[i] != 0 || self.bound.samplers[k][i] != 0).unwrap_or(0);
                ddi!(self, set_smp, fn(H, u32, u32, *const H) -> (), drv, 0, n as u32, smps.as_ptr());
                self.bound.samplers[k] = smps;
            }
        }

        // States.
        let rs = state_h(s.rs)?.unwrap_or(defaults.2);
        if rs != self.bound.rs {
            ddi!(self, DF_SET_RS, fn(H, H) -> (), drv, rs);
            self.bound.rs = rs;
        }
        let blend = (state_h(s.blend)?.unwrap_or(defaults.0), s.blend_factor.map(f32::to_bits), s.sample_mask);
        if blend != self.bound.blend {
            ddi!(self, DF_SET_BLEND, fn(H, H, *const f32, u32) -> (), drv, blend.0, s.blend_factor.as_ptr(), blend.2);
            self.bound.blend = blend;
        }
        let dss = (state_h(s.dss)?.unwrap_or(defaults.1), s.stencil_ref);
        if dss != self.bound.dss {
            ddi!(self, DF_SET_DSS, fn(H, H, u32) -> (), drv, dss.0, dss.1);
            self.bound.dss = dss;
        }
        if s.viewports != self.bound.viewports {
            let clear = (self.bound.viewports.len() as u32).saturating_sub(s.viewports.len() as u32);
            ddi!(self, DF_SET_VIEWPORTS, fn(H, u32, u32, *const [f32; 6]) -> (), drv, s.viewports.len() as u32, clear, s.viewports.as_ptr());
            self.bound.viewports = s.viewports.clone();
        }
        if s.scissors != self.bound.scissors {
            let clear = (self.bound.scissors.len() as u32).saturating_sub(s.scissors.len() as u32);
            ddi!(self, DF_SET_SCISSORS, fn(H, u32, u32, *const [i32; 4]) -> (), drv, s.scissors.len() as u32, clear, s.scissors.as_ptr());
            self.bound.scissors = s.scissors.clone();
        }
        Ok(())
    }
}

/// Each graphics stage's (by `Bound::shaders`' order) functions that set
/// constant buffers, shader resource views and samplers.
const STAGE_SETS: [(usize, usize, usize); 5] = [
    (DF_VS_SET_CBS, DF_VS_SET_SRVS, DF_VS_SET_SAMPLERS),
    (DF_HS_SET_CBS, DF_HS_SET_SRVS, DF_HS_SET_SAMPLERS),
    (DF_DS_SET_CBS, DF_DS_SET_SRVS, DF_DS_SET_SAMPLERS),
    (DF_GS_SET_CBS, DF_GS_SET_SRVS, DF_GS_SET_SAMPLERS),
    (DF_PS_SET_CBS, DF_PS_SET_SRVS, DF_PS_SET_SAMPLERS),
];

/// Empty the slots of `views` (each one's resource in `of`) that are of any
/// of `res`. Whether there were any.
fn without(views: &mut [H], of: &mut [H], res: &[H]) -> bool {
    let mut any = false;
    for (v, r) in views.iter_mut().zip(of) {
        if *r != 0 && res.contains(r) {
            (*v, *r) = (0, 0);
            any = true;
        }
    }
    any
}

/// Draw on the driver, `dev`'s pipeline set first. A draw it can't do
/// (something bound that isn't on the GPU) is left out and said in the log.
pub fn draw(dev: &mut crate::device::Device, call: Draw) {
    let state = &dev.state;
    let Some(d) = dev.hw.as_deref_mut() else { return };
    if let Err(e) = d.apply(state) {
        d.skipped += 1;
        if d.skipped <= 20 {
            log(format!("a draw left out: {}", e));
        }
        return;
    }
    d.reap(false);
    dev.state.drawn();
    let Some(d) = dev.hw.as_deref_mut() else { return };
    let drv = d.drv();
    if let Draw::Indirect { indexed, args, offset } = call {
        let h = match res_h(args) {
            Ok(h) if h != 0 => h,
            _ => {
                log(String::from("a draw left out: its arguments aren't in a buffer on the GPU"));
                return;
            }
        };
        let f = if indexed { DF_DRAW_INDEXED_INSTANCED_INDIRECT } else { DF_DRAW_INSTANCED_INDIRECT };
        ddi!(d, f, fn(H, H, u32) -> (), drv, h, offset);
        trace(|| String::from("draw"));
        return;
    }
    match call {
        Draw::Plain { count, start } => ddi!(d, DF_DRAW, fn(H, u32, u32) -> (), drv, count, start),
        Draw::Indexed { count, start, base } => ddi!(d, DF_DRAW_INDEXED, fn(H, u32, u32, i32) -> (), drv, count, start, base),
        Draw::Instanced { count, instances, start, start_instance } => {
            ddi!(d, DF_DRAW_INSTANCED, fn(H, u32, u32, u32, u32) -> (), drv, count, instances, start, start_instance)
        }
        Draw::IndexedInstanced { count, instances, start, base, start_instance } => {
            ddi!(d, DF_DRAW_INDEXED_INSTANCED, fn(H, u32, u32, u32, i32, u32) -> (), drv, count, instances, start, base, start_instance)
        }
        Draw::Auto => ddi!(d, DF_DRAW_AUTO, fn(H) -> (), drv),
        Draw::Indirect { .. } => None,
    };
    trace(|| String::from("draw"));
}

impl Device {
    /// Tell the driver that view `srv` is about to read `res`, written since
    /// it was last read.
    fn hazard(&self, srv: H, res: H) {
        if OPTS.load(core::sync::atomic::Ordering::Relaxed) & OPT_NOHAZARD == 0 {
            ddi!(self, DF_SRV_RAW_HAZARD, fn(H, H, H) -> (), self.drv(), srv, res);
        }
    }

    /// The render targets, depth-stencil view and drawing stages' unordered
    /// access views (each with its resource and starting count).
    fn set_targets(&mut self, rtvs: Vec<H>, dsv: H, uavs: [H; 8], uav_res: [H; 8], counts: &[u32; 8]) {
        let drv = self.drv();
        let n = rtvs.len() as u32;
        let clear = (self.bound.rtvs.len() as u32).saturating_sub(n);
        // The slots set, and the range of all that change (emptied too).
        let span = |used: &dyn Fn(usize) -> bool| match ((0..8).find(|&i| used(i)), (0..8).rev().find(|&i| used(i))) {
            (Some(a), Some(b)) => (a, b + 1 - a),
            _ => (rtvs.len(), 0),
        };
        let old = self.bound.uavs;
        let (at, num) = span(&|i| uavs[i] != 0);
        let (from, range) = match span(&|i| uavs[i] != 0 || old[i] != 0) {
            (_, 0) => (0, 0),
            r => r,
        };
        let (views, starts) = if num == 0 { (core::ptr::null(), core::ptr::null()) } else { (uavs[at..].as_ptr(), counts[at..].as_ptr()) };
        ddi!(self, DF_SET_RENDER_TARGETS, fn(H, *const H, u32, u32, H, *const H, *const u32, u32, u32, u32, u32) -> (),
            drv, rtvs.as_ptr(), n, clear, dsv, views, starts, at as u32, num as u32, from as u32, range as u32);
        self.bound.rtvs = rtvs;
        self.bound.dsv = dsv;
        self.bound.uavs = uavs;
        self.bound.uav_res = uav_res;
    }

    /// Take the drawing stages' views of any of `res` off the driver (the
    /// next draw sets again what it needs).
    fn unbind_srvs(&mut self, res: &[H]) {
        let drv = self.drv();
        for (k, sets) in STAGE_SETS.iter().enumerate() {
            if !without(&mut self.bound.srvs[k], &mut self.bound.srv_res[k], res) {
                continue;
            }
            let all = self.bound.srvs[k].clone();
            ddi!(self, sets.1, fn(H, u32, u32, *const H) -> (), drv, 0, all.len() as u32, all.as_ptr());
        }
    }

    /// The same for the compute shader's views.
    fn unbind_cs_srvs(&mut self, res: &[H]) {
        if without(&mut self.bound.cs_srvs, &mut self.bound.cs_srv_res, res) {
            let drv = self.drv();
            let all = self.bound.cs_srvs.clone();
            ddi!(self, DF_CS_SET_SRVS, fn(H, u32, u32, *const H) -> (), drv, 0, all.len() as u32, all.as_ptr());
        }
    }

    /// The same for the compute shader's unordered access views.
    fn unbind_cs_uavs(&mut self, res: &[H]) {
        if without(&mut self.bound.cs_uavs, &mut self.bound.cs_uav_res, res) {
            let drv = self.drv();
            let (all, keep) = (self.bound.cs_uavs, [u32::MAX; 8]);
            ddi!(self, DF_CS_SET_UAVS, fn(H, u32, u32, *const H, *const u32) -> (), drv, 0, 8, all.as_ptr(), keep.as_ptr());
        }
    }

    /// The same for the drawing stages' unordered access views.
    fn unbind_om_uavs(&mut self, res: &[H]) {
        let (mut uavs, mut uav_res) = (self.bound.uavs, self.bound.uav_res);
        if without(&mut uavs, &mut uav_res, res) {
            self.set_targets(self.bound.rtvs.clone(), self.bound.dsv, uavs, uav_res, &[u32::MAX; 8]);
        }
    }

    /// Set the compute pipeline of `s` on the driver: what differs.
    fn apply_compute(&mut self, s: &Bindings) -> Result<(), String> {
        use crate::context::STAGE_CS;
        if self.defaults.is_none() {
            return Err(String::from("nothing drawn yet: no default states"));
        }
        let drv = self.drv();
        let stage = &s.stages[STAGE_CS];
        let cs = crate::shader::of(stage.shader).and_then(|o| o.hw.as_ref()).map(|o| o.h()).ok_or_else(|| String::from("no compute shader on the GPU"))?;
        if cs != self.bound.cs {
            ddi!(self, DF_CS_SET_SHADER, fn(H, H) -> (), drv, cs);
            self.bound.cs = cs;
        }
        let mut cbs = [0; 14];
        for (i, &b) in stage.cbs.iter().enumerate() {
            cbs[i] = res_h(b)?;
        }
        if cbs != self.bound.cs_cbs {
            let n = 1 + (0..14).rev().find(|&i| cbs[i] != 0 || self.bound.cs_cbs[i] != 0).unwrap_or(0);
            ddi!(self, DF_CS_SET_CBS, fn(H, u32, u32, *const H, *const u32, *const u32) -> (), drv, 0, n as u32, cbs.as_ptr(), core::ptr::null(), core::ptr::null());
            self.bound.cs_cbs = cbs;
        }
        // Unordered access views, each one's resource also unbound from the
        // drawing stages (Direct3D never binds one both ways at once).
        let mut uavs = [0; 8];
        let mut uav_res = [0; 8];
        for (i, &v) in s.cs_uavs.iter().enumerate() {
            uavs[i] = view_h(v)?;
            uav_res[i] = view_res_h(v);
        }
        self.unbind_srvs(&uav_res);
        self.unbind_om_uavs(&uav_res);
        // Views read: told first if written since (by a draw or dispatch).
        let mut srvs = Vec::new();
        for &v in &stage.srvs {
            srvs.push(view_h(v)?);
        }
        while srvs.last() == Some(&0) {
            srvs.pop();
        }
        for (i, &v) in stage.srvs.iter().enumerate().take(srvs.len()) {
            let r = view_res_h(v);
            if r != 0 && uav_res.contains(&r) {
                // One level read, another written (as in a draw).
                if self.bound.written.contains(&r) && (uavs != self.bound.cs_uavs || srvs != self.bound.cs_srvs) {
                    self.hazard(srvs[i], r);
                }
            } else if r != 0 {
                if let Some(at) = self.bound.written.iter().position(|&w| w == r) {
                    self.bound.written.swap_remove(at);
                    self.hazard(srvs[i], r);
                }
            }
        }
        let srv_res: Vec<H> = stage.srvs.iter().take(srvs.len()).map(|&v| view_res_h(v)).collect();
        self.unbind_om_uavs(&srv_res);
        // Unbind views of what's about to be written before the views go on.
        let counted = (0..8).any(|i| uavs[i] != 0 && s.cs_uav_counts[i] != u32::MAX);
        if uavs != self.bound.cs_uavs || counted {
            let n = 1 + (0..8).rev().find(|&i| uavs[i] != 0 || self.bound.cs_uavs[i] != 0).unwrap_or(0);
            if srvs != self.bound.cs_srvs {
                // Views that read a resource now written go first.
                let mut all = self.bound.cs_srvs.clone();
                let mut changed = false;
                for (i, h) in all.iter_mut().enumerate() {
                    if *h != 0 && !srvs.get(i).is_some_and(|&x| x == *h) {
                        *h = 0;
                        changed = true;
                    }
                }
                if changed {
                    ddi!(self, DF_CS_SET_SRVS, fn(H, u32, u32, *const H) -> (), drv, 0, all.len() as u32, all.as_ptr());
                    self.bound.cs_srvs = all;
                }
            }
            ddi!(self, DF_CS_SET_UAVS, fn(H, u32, u32, *const H, *const u32) -> (), drv, 0, n as u32, uavs.as_ptr(), s.cs_uav_counts.as_ptr());
            self.bound.cs_uavs = uavs;
            self.bound.cs_uav_res = uav_res;
        }
        if srvs != self.bound.cs_srvs {
            let n = srvs.len().max(self.bound.cs_srvs.len());
            let mut all = srvs.clone();
            all.resize(n, 0);
            ddi!(self, DF_CS_SET_SRVS, fn(H, u32, u32, *const H) -> (), drv, 0, n as u32, all.as_ptr());
            self.bound.cs_srvs = srvs;
            self.bound.cs_srv_res = srv_res;
        }
        let sampler = self.defaults.as_ref().map(|d| d.sampler.h()).unwrap_or(0);
        let mut smps = [0; 16];
        for (i, &p) in stage.samplers.iter().enumerate() {
            smps[i] = state_h(p)?.unwrap_or(0);
        }
        if let Some(sh) = crate::shader::of(stage.shader) {
            for &(r, _) in &sh.sh.samplers {
                if (r as usize) < 16 && smps[r as usize] == 0 {
                    smps[r as usize] = sampler;
                }
            }
        }
        if smps != self.bound.cs_samplers {
            let n = 1 + (0..16).rev().find(|&i| smps[i] != 0 || self.bound.cs_samplers[i] != 0).unwrap_or(0);
            ddi!(self, DF_CS_SET_SAMPLERS, fn(H, u32, u32, *const H) -> (), drv, 0, n as u32, smps.as_ptr());
            self.bound.cs_samplers = smps;
        }
        Ok(())
    }

    pub fn query_begin(&mut self, q: &Obj) {
        let drv = self.drv();
        ddi!(self, DF_QUERY_BEGIN, fn(H, H) -> (), drv, q.h());
    }

    pub fn query_end(&mut self, q: &Obj) {
        let drv = self.drv();
        ddi!(self, DF_QUERY_END, fn(H, H) -> (), drv, q.h());
    }

    /// GetData: S_OK with the data, S_FALSE while the GPU's still on it
    /// (the driver says so through SetErrorCb), or the driver's error.
    pub fn query_data(&mut self, q: &Obj, data: *mut u8, size: u32, flags: u32) -> i32 {
        let drv = self.drv();
        let before = self.errors;
        let f = if flags & 1 != 0 { GET_DATA_DO_NOT_FLUSH } else { 0 };
        ddi!(self, DF_QUERY_GET_DATA, fn(H, H, *mut u8, u32, u32) -> (), drv, q.h(), data, size, f);
        if self.errors == before {
            S_OK
        } else if self.error as u32 == ERR_WAS_STILL_DRAWING {
            // Not an error the program sees: it asks again.
            self.errors = before;
            1
        } else {
            self.error
        }
    }
}

/// Dispatch on the driver (`indirect`: its arguments in a buffer at an
/// offset), `dev`'s compute pipeline set first. One it can't do is left out
/// and said in the log.
pub fn dispatch(dev: &mut crate::device::Device, groups: [u32; 3], indirect: Option<(*mut Com, u32)>) {
    let state = &dev.state;
    let Some(d) = dev.hw.as_deref_mut() else { return };
    // The default states are made with the first draw's pipeline.
    if d.defaults.is_none() {
        if let Err(e) = d.make_defaults() {
            log(format!("a dispatch left out: {}", e));
            return;
        }
    }
    if let Err(e) = d.apply_compute(state) {
        d.skipped += 1;
        if d.skipped <= 20 {
            log(format!("a dispatch left out: {}", e));
        }
        return;
    }
    d.reap(false);
    dev.state.dispatched();
    let Some(d) = dev.hw.as_deref_mut() else { return };
    let drv = d.drv();
    match indirect {
        Some((b, offset)) => match res_h(b) {
            Ok(h) if h != 0 => ddi!(d, DF_DISPATCH_INDIRECT, fn(H, H, u32) -> (), drv, h, offset),
            _ => {
                log(String::from("a dispatch left out: its arguments aren't in a buffer on the GPU"));
                return;
            }
        },
        None => ddi!(d, DF_DISPATCH, fn(H, u32, u32, u32) -> (), drv, groups[0], groups[1], groups[2]),
    };
    // What it wrote is read through views after a hazard call.
    for r in d.bound.cs_uav_res {
        if r != 0 && !d.bound.written.contains(&r) {
            d.bound.written.push(r);
        }
    }
    trace(|| String::from("dispatch"));
}
