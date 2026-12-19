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

    /// A vertex (`kind` 1) or pixel (0) shader: its program (the SHDR or
    /// SHEX chunk, as the runtime hands drivers) and the registers it reads
    /// and writes, from its declarations.
    pub fn shader(d: &mut Device, kind: u32, code: &[u8], sh: &crate::dxbc::Shader) -> Result<Obj, i32> {
        let create = match kind {
            0 => DF_CREATE_PS,
            1 => DF_CREATE_VS,
            _ => {
                log(format!("{} shaders aren't on the GPU yet", ["", "", "geometry", "hull", "domain", "compute"][kind.min(5) as usize]));
                return Err(E_NOTIMPL);
            }
        };
        let Some(program) = crate::dxbc::program(code) else { return Err(E_INVALIDARG) };
        let entries = |decls: &[crate::dxbc::InDecl], sig: &[crate::dxbc::SigElem]| -> Vec<u8> {
            let mut v = Vec::new();
            for x in decls.iter().filter(|x| x.special == 0) {
                // The component type: the signature's for that register.
                let ty = sig.iter().find(|e| e.reg == x.reg && e.mask & x.mask != 0).map_or(3, |e| e.ctype);
                let mut e = [0u8; SIG_SIZE];
                unsafe {
                    w32(e.as_mut_ptr(), SIG_NAME, x.sysval);
                    w32(e.as_mut_ptr(), SIG_REGISTER, x.reg);
                    w32(e.as_mut_ptr(), SIG_MASK, x.mask as u32);
                    w32(e.as_mut_ptr(), SIG_TYPE, ty);
                }
                v.extend_from_slice(&e);
            }
            v
        };
        let ins = entries(&sh.inputs, &sh.isgn);
        let outs = entries(&sh.outputs, &sh.osgn);
        let mut sigs = [0u8; SIGS_SIZE];
        let s = sigs.as_mut_ptr();
        unsafe {
            w64(s, SIGS_IN, ins.as_ptr() as u64);
            w32(s, SIGS_NUM_IN, (ins.len() / SIG_SIZE) as u32);
            w64(s, SIGS_OUT, outs.as_ptr() as u64);
            w32(s, SIGS_NUM_OUT, (outs.len() / SIG_SIZE) as u32);
        }
        let drv = d.drv();
        let c = program.as_ptr();
        let size = ddi!(d, DF_CALC_SHADER_SIZE, fn(H, *const u32, *const u8) -> usize, drv, c, s);
        let what = if kind == 0 { "CreatePixelShader" } else { "CreateVertexShader" };
        Obj::make(d, what, size, DF_DESTROY_SHADER, |d, drv, h| ddi!(d, create, fn(H, *const u32, H, H, *const u8) -> (), drv, c, h, h, s))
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
    /// Vertex and pixel shaders' constant buffers, views and samplers.
    cbs: [[H; 14]; 2],
    srvs: [Vec<H>; 2],
    samplers: [[H; 16]; 2],
    rs: H,
    blend: (H, [u32; 4], u32),
    dss: (H, u32),
    viewports: Vec<[f32; 6]>,
    scissors: Vec<[i32; 4]>,
    rtvs: Vec<H>,
    dsv: H,
    /// The predicate and the value that skips draws.
    predicate: (H, i32),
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
            || self.predicate.0 == h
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

    /// Set the pipeline `s` on the driver: what differs from what it has.
    fn apply(&mut self, s: &Bindings) -> Result<(), String> {
        use crate::context::{STAGE_PS, STAGE_VS};
        use crate::state::StateObj;
        if self.defaults.is_none() {
            let blend = Obj::state(self, &StateObj::Blend(crate::state::BlendDesc::default_state()));
            let dss = Obj::state(self, &StateObj::DepthStencil(crate::state::DepthStencilDesc::default_state()));
            let rs = Obj::state(self, &StateObj::Rasterizer(crate::state::RasterizerDesc::default_state()));
            let sampler = Obj::state(self, &StateObj::Sampler(crate::state::SamplerDesc::default_state()));
            match (blend, dss, rs, sampler) {
                (Ok(blend), Ok(dss), Ok(rs), Ok(sampler)) => self.defaults = Some(Box::new(Defaults { blend, dss, rs, sampler })),
                _ => return Err(String::from("the default states couldn't be made")),
            }
        }
        if s.uavs.iter().any(|u| !u.is_null()) {
            return Err(String::from("unordered access views in draws aren't on the GPU yet"));
        }
        if s.so.iter().any(|t| !t.0.is_null()) {
            return Err(String::from("stream output isn't on the GPU yet"));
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
        if rtvs != self.bound.rtvs || dsv != self.bound.dsv {
            let n = rtvs.len() as u32;
            let clear = (self.bound.rtvs.len() as u32).saturating_sub(n);
            ddi!(self, DF_SET_RENDER_TARGETS, fn(H, *const H, u32, u32, H, *const H, *const u32, u32, u32, u32, u32) -> (), drv, rtvs.as_ptr(), n, clear, dsv, core::ptr::null(), core::ptr::null(), n, 0, 0, 0);
            self.bound.rtvs = rtvs;
            self.bound.dsv = dsv;
        }
        let targets: Vec<H> = s.rtvs.iter().chain(core::iter::once(&s.dsv)).map(|&v| view_res_h(v)).filter(|&r| r != 0).collect();
        for &r in &targets {
            if !self.bound.written.contains(&r) {
                self.bound.written.push(r);
            }
        }

        // The vertex and pixel shaders' resources.
        let defaults = self.defaults.as_ref().map(|d| (d.blend.h(), d.dss.h(), d.rs.h(), d.sampler.h())).unwrap();
        for (k, st) in [STAGE_VS, STAGE_PS].into_iter().enumerate() {
            let stage = &s.stages[st];
            // A stage with no shader reads nothing: what it has stays (as
            // a runtime that sets only what changes would leave it).
            if shaders[st] == 0 {
                continue;
            }
            let (set_cb, set_srv, set_smp) = if k == 0 { (DF_VS_SET_CBS, DF_VS_SET_SRVS, DF_VS_SET_SAMPLERS) } else { (DF_PS_SET_CBS, DF_PS_SET_SRVS, DF_PS_SET_SAMPLERS) };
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
                if r != 0 && !targets.contains(&r) {
                    if let Some(at) = self.bound.written.iter().position(|&w| w == r) {
                        self.bound.written.swap_remove(at);
                        if OPTS.load(core::sync::atomic::Ordering::Relaxed) & OPT_NOHAZARD == 0 {
                            ddi!(self, DF_SRV_RAW_HAZARD, fn(H, H, H) -> (), drv, srvs[i], r);
                        }
                    }
                }
            }
            if srvs != self.bound.srvs[k] {
                let n = srvs.len().max(self.bound.srvs[k].len());
                let mut all = srvs.clone();
                all.resize(n, 0);
                ddi!(self, set_srv, fn(H, u32, u32, *const H) -> (), drv, 0, n as u32, all.as_ptr());
                self.bound.srvs[k] = srvs;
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
    let drv = d.drv();
    match call {
        Draw::Plain { count, start } => ddi!(d, DF_DRAW, fn(H, u32, u32) -> (), drv, count, start),
        Draw::Indexed { count, start, base } => ddi!(d, DF_DRAW_INDEXED, fn(H, u32, u32, i32) -> (), drv, count, start, base),
        Draw::Instanced { count, instances, start, start_instance } => {
            ddi!(d, DF_DRAW_INSTANCED, fn(H, u32, u32, u32, u32) -> (), drv, count, instances, start, start_instance)
        }
        Draw::IndexedInstanced { count, instances, start, base, start_instance } => {
            ddi!(d, DF_DRAW_INDEXED_INSTANCED, fn(H, u32, u32, u32, i32, u32) -> (), drv, count, instances, start, base, start_instance)
        }
    };
    trace(|| String::from("draw"));
}

impl Device {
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

/// A draw that isn't on the GPU path yet (DrawAuto, indirect draws).
pub fn unsupported(dev: &mut crate::device::Device, what: &str) {
    if let Some(d) = dev.hw.as_deref_mut() {
        d.skipped += 1;
        if d.skipped <= 20 {
            log(format!("a draw left out: {} isn't on the GPU yet", what));
        }
    }
}
