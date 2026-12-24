//! What the implementation is and can do: glGetString, glGet and glEnable's
//! capabilities (WIN32_DESIGN.md G5, G6).

use alloc::vec;
use alloc::vec::Vec;

use crate::glsl::link::{MAX_BLOCKS, MAX_DRAW_BUFFERS, MAX_UNIFORMS, MAX_VARYING};
use crate::obj::tex_units;
use crate::*;

/// The version every context has.
pub const VERSION: [i32; 2] = [3, 3];

#[no_mangle]
pub extern "system" fn glGetString(name: u32) -> *const u8 {
    let Some(core) = current().map(|c| c.x.core) else { return core::ptr::null() };
    let s: &'static [u8] = match name {
        0x1F00 => b"VEILOS\0",
        0x1F01 => b"VEILOS software rasterizer\0",
        0x1F02 => b"3.3.0 VEILOS\0",
        0x8B8C => b"3.30 VEILOS\0",
        0x1F03 if !core => ext::EXTENSIONS,
        _ => {
            with(|c| c.err(GL_INVALID_ENUM));
            return core::ptr::null();
        }
    };
    s.as_ptr()
}

/// The extensions one by one, each ending in a 0.
static LIST: crate::dllrt::Lock<Vec<Vec<u8>>> = crate::dllrt::Lock::new(Vec::new());

fn extensions(core: bool) -> Vec<&'static [u8]> {
    // (Not those only the compatibility profile means anything to.)
    ext::EXTENSIONS[..ext::EXTENSIONS.len() - 1].split(|&b| b == b' ').filter(|e| !e.is_empty() && !(core && ext::COMPAT_ONLY.contains(e))).collect()
}

pub extern "system" fn glGetStringi(name: u32, i: u32) -> *const u8 {
    outside(|c| {
        if name != 0x1F03 {
            c.err(GL_INVALID_ENUM);
            return 0;
        }
        let Some(&e) = extensions(c.x.core).get(i as usize) else {
            c.err(GL_INVALID_VALUE);
            return 0;
        };
        let mut l = LIST.lock();
        if let Some(s) = l.iter().find(|s| s[..s.len() - 1] == *e) {
            return s.as_ptr() as usize;
        }
        let mut s = e.to_vec();
        s.push(0);
        let p = s.as_ptr() as usize;
        l.push(s);
        p
    }) as *const u8
}

/// Whether glEnable knows `cap`.
pub fn enable_ok(c: &Ctx, cap: u32) -> bool {
    let both = matches!(cap, GL_BLEND | GL_COLOR_LOGIC_OP | GL_CULL_FACE | GL_DEPTH_TEST | GL_DITHER | GL_SCISSOR_TEST | GL_STENCIL_TEST
        | GL_POLYGON_OFFSET_FILL | GL_POLYGON_OFFSET_LINE | GL_POLYGON_OFFSET_POINT | 0x0B20 | 0x0B41
        | 0x3000..=0x3007 | 0x809D..=0x80A0 | 0x8642 | 0x864F | 0x884F | 0x8C89 | 0x8DB9 | 0x8E51 | 0x8F9D);
    both || (!c.x.core && matches!(cap, GL_ALPHA_TEST | GL_LIGHTING | GL_COLOR_MATERIAL | GL_FOG | GL_NORMALIZE | GL_LINE_STIPPLE | GL_POLYGON_STIPPLE
        | GL_TEXTURE_1D | GL_TEXTURE_2D | 0x806F | 0x8513 | 0x84F5 | 0x0C60..=0x0C63 | 0x4000..=0x4007 | 0x0B10 | 0x0BF1 | 0x0D80
        | 0x0D90..=0x0D98 | 0x0DB0..=0x0DB8 | 0x803A | 0x8458 | 0x8643 | 0x8861))
}

/// Values GL 1.2 to 3.3 added, and those GL 1.1's getter lacked.
fn newer(c: &mut Ctx, name: u32) -> Option<Vec<f64>> {
    let one = |v: f64| Some(vec![v]);
    let int = |v: i64| Some(vec![v as f64]);
    let f4 = |v: [f32; 4]| Some(v.map(|x| x as f64).to_vec());
    let x = &c.x;
    let s = &x.s;
    let u = c.active;
    let core = x.core;
    // The array state's own names.
    let arr = |a: usize, k: usize| {
        let a = &c.arrays[a];
        [a.on as i64, if a.bgra { 0x80E1 } else { a.size as i64 }, a.kind as i64, a.stride as i64, a.buf as i64][k]
    };
    let tc = tc_array(c.client_unit);
    if !core {
        match name {
            GL_VERTEX_ARRAY => return int(arr(A_VERTEX, 0)),
            GL_NORMAL_ARRAY => return int(arr(A_NORMAL, 0)),
            GL_COLOR_ARRAY => return int(arr(A_COLOR, 0)),
            GL_TEXTURE_COORD_ARRAY => return int(arr(tc, 0)),
            0x845E => return int(arr(A_SECOND, 0)),
            0x8457 => return int(arr(A_FOG, 0)),
            0x807A..=0x807C => return int(arr(A_VERTEX, name as usize - 0x8079)),
            0x807E | 0x807F => return int(arr(A_NORMAL, name as usize - 0x807C)),
            0x8081..=0x8083 => return int(arr(A_COLOR, name as usize - 0x8080)),
            0x8088..=0x808A => return int(arr(tc, name as usize - 0x8087)),
            0x845A..=0x845C => return int(arr(A_SECOND, name as usize - 0x8459)),
            0x8454 | 0x8455 => return int(arr(A_FOG, name as usize - 0x8452)),
            0x8896 => return int(arr(A_VERTEX, 4)),
            0x8897 => return int(arr(A_NORMAL, 4)),
            0x8898 => return int(arr(A_COLOR, 4)),
            0x889A => return int(arr(tc, 4)),
            0x889C => return int(arr(A_SECOND, 4)),
            0x889D => return int(arr(A_FOG, 4)),
            // Lighting and fog.
            0x0B51 => return int(c.light.local_viewer as i64),
            0x0B52 => return int(c.light.two_side as i64),
            0x0B53 => return f4(c.light.model_ambient),
            0x81F8 => return int(s.color_control as i64),
            0x0B55 => return int(c.light.cm_face as i64),
            0x0B56 => return int(c.light.cm_mode as i64),
            0x0B62 => return one(c.fog.density as f64),
            0x0B63 => return one(c.fog.start as f64),
            0x0B64 => return one(c.fog.end as f64),
            0x0B65 => return int(c.fog.mode as i64),
            0x0B66 => return f4(c.fog.color),
            0x8450 => return int(s.fog_source as i64),
            0x8453 => return one(s.fog_coord as f64),
            0x8459 => return f4(s.second),
            0x0B02 => return Some(c.normal.map(|x| x as f64).to_vec()),
            0x0B03 => return f4(c.tc[c.unit]),
            0x0BC1 => return int(c.alpha_func as i64),
            0x0BC2 => return one(c.alpha_ref as f64),
            0x0BA3 => return int(c.stacks[0].len() as i64),
            0x0BA4 => return int(c.stacks[1].len() as i64),
            0x0BA5 => return int(c.stacks[2 + c.unit].len() as i64),
            0x84E3..=0x84E6 => {
                let m = c.stacks[[0, 1, 2 + c.unit, 0][name as usize - 0x84E3]].last().unwrap();
                return Some((0..16).map(|i| m[(i % 4) * 4 + i / 4] as f64).collect());
            }
            0x0D30 => return int(64),
            0x0D32 => return int(8),
            0x0D34 => return int(256),
            0x0D37 => return int(64),
            0x8871 => return int(UNITS as i64),
            0x8126 => return one(s.point.min as f64),
            0x8127 => return one(s.point.max as f64),
            0x8129 => return Some(s.point.atten.map(|x| x as f64).to_vec()),
            0x891A | 0x891B => return int(s.clamp[name as usize - 0x891A] as i64),
            0x0C30 | 0x0C33 => return int(0),
            0x0C31 => return int(1),
            0x0B40 => return Some(c.polygon_mode.map(|x| x as f64).to_vec()),
            0x8192 => return int(x.hints[0] as i64),
            0x0C51 | 0x0C52 | 0x0C53 => return int(0x1100),
            0x0BC3 | 0x0D50 | 0x0D51 => return int(0),
            0x0D10 | 0x0D11 => return int((name == 0x0D10 && c.transfer.map_color) as i64),
            _ => {}
        }
    }
    let b = &x.bind[u];
    let bits = |c: &mut Ctx, k: usize| -> Option<Vec<f64>> {
        // The draw framebuffer's component sizes.
        let f = x_fbo(c)?;
        let a = f.at.get(if k < 4 { (f.draw[0].wrapping_sub(0x8CE0) as usize).min(MAX_COLOR + 1) } else { MAX_COLOR + k - 4 })?;
        let n = c.attachment_bits(a);
        Some(vec![n.map_or(0, |b| b[if k < 4 { k } else { k + 2 }]) as f64])
    };
    match name {
        0x821B => int(VERSION[0] as i64),
        0x821C => int(VERSION[1] as i64),
        0x821D => int(extensions(core).len() as i64),
        0x821E => int(x.forward as i64 | (x.debug as i64) << 1),
        0x9126 => int(if core { 1 } else { 2 }),
        0x0B40 => int(c.polygon_mode[0] as i64),
        0x0B70 => Some(c.depth_range.map(|x| x as f64).to_vec()),
        0x0B73 => one(c.clear_depth as f64),
        0x0B91 => int(c.clear_stencil as i32 as i64),
        0x0B92 => int(c.stencil[0] as i64),
        0x0B93 => int(c.stencil[2] as i32 as i64),
        0x0B94..=0x0B96 => int(c.stencil[name as usize - 0x0B90] as i64),
        0x0B97 => int(c.stencil[1] as i64),
        0x0B98 => int(c.stencil[3] as i32 as i64),
        0x8800 => int(s.back[0] as i64),
        0x8801..=0x8803 => int(s.back[name as usize - 0x8801 + 4] as i64),
        0x8CA3 => int(s.back[1] as i64),
        0x8CA4 => int(s.back[2] as i32 as i64),
        0x8CA5 => int(s.back[3] as i32 as i64),
        0x0BE0 | 0x80CB => int(if name == 0x80CB { s.blend[0].src[1] } else { s.blend[0].dst[0] } as i64),
        0x0BE1 | 0x80C9 => int(s.blend[0].src[0] as i64),
        0x80C8 => int(s.blend[0].dst[0] as i64),
        0x80CA => int(s.blend[0].dst[1] as i64),
        0x8009 => int(s.blend[0].eq[0] as i64),
        0x883D => int(s.blend[0].eq[1] as i64),
        0x8005 => f4(s.blend_color),
        0x0C23 => Some(c.color_mask.map(|b| b as u32 as f64).to_vec()),
        0x0D52..=0x0D57 if x.draw_fbo != 0 => bits(c, name as usize - 0x0D52),
        0x0B12 | 0x846D => Some(vec![1.0, 256.0]),
        0x0B13 | 0x0B23 => one(1.0),
        0x0B22 | 0x846E => Some(vec![1.0, 64.0]),
        0x8128 => one(s.point.fade as f64),
        0x8CA0 => int(if s.point.lower { 0x8CA1 } else { 0x8CA2 }),
        0x8E4F => int(if s.provoking_first { 0x8E4D } else { 0x8E4E }),
        0x8E4C => int(1),
        0x80AA => one(s.coverage.0 as f64),
        0x80AB => int(s.coverage.1 as i64),
        0x80A8 | 0x80A9 => {
            let n = x.draw_fbo;
            let k = if n == 0 { 1 } else { x_fbo(c).and_then(|f| f.at.iter().find(|a| a.kind != 0).and_then(|a| c.surface(a, false).or(c.surface(a, true)))).map_or(1, |s| s.samples) };
            int(if k > 1 { if name == 0x80A9 { k as i64 } else { 1 } } else { 0 })
        }
        0x8E59 => int(1),
        0x910E..=0x9110 => int(MAX_SAMPLES as i64),
        0x8D57 => int(MAX_SAMPLES as i64),
        0x891C => int(s.clamp[2] as i64),
        0x84EF => int(x.hints[1] as i64),
        0x8B8B => int(x.hints[2] as i64),
        0x806B => int(c.pack.skip_images as i64),
        0x806C => int(c.pack.image_height as i64),
        0x806D => int(c.unpack.skip_images as i64),
        0x806E => int(c.unpack.image_height as i64),
        // What is bound.
        0x8069 => int(b[tex::T_2D] as i64),
        0x8068 => int(b[tex::T_1D] as i64),
        0x806A => int(b[tex::T_3D] as i64),
        0x8514 => int(b[tex::T_CUBE] as i64),
        0x84F6 => int(b[tex::T_RECT] as i64),
        0x8C1C => int(b[tex::T_1DA] as i64),
        0x8C1D => int(b[tex::T_2DA] as i64),
        0x8C2C => int(b[tex::T_BUF] as i64),
        0x9104 => int(b[tex::T_MS] as i64),
        0x9105 => int(b[tex::T_MSA] as i64),
        0x8919 => int(x.sampler[u] as i64),
        0x8894 => int(x.bufs[0] as i64),
        0x8895 => int(x.elements as i64),
        0x88ED => int(x.bufs[1] as i64),
        0x88EF => int(x.bufs[2] as i64),
        0x8A28 => int(x.bufs[3] as i64),
        0x8C8F => int(x.bufs[4] as i64),
        0x8C2A => int(x.bufs[5] as i64),
        0x85B5 => int(x.vao as i64),
        0x8CA6 => int(x.draw_fbo as i64),
        0x8CAA => int(x.read_fbo as i64),
        0x8CA7 => int(x.rb as i64),
        0x8B8D => int(x.prog as i64),
        0x8F9E => int(x.restart as i64),
        0x0C01 | 0x8825..=0x882C if x.draw_fbo != 0 => {
            let i = if name == 0x0C01 { 0 } else { name as usize - 0x8825 };
            int(x_fbo(c).map_or(0, |f| f.draw[i]) as i64)
        }
        0x8826..=0x882C => int(0),
        0x0C02 if x.read_fbo != 0 => int(x.fbos.get(&x.read_fbo).and_then(|f| f.as_ref()).map_or(0, |f| f.read) as i64),
        0x8B9A | 0x8B9B => {
            // The type and format glReadPixels likes best.
            int(if name == 0x8B9B { 0x80E1 } else { 0x1401 })
        }
        // Limits.
        0x0D3A => Some(vec![tex::MAX_SIZE as f64; 2]),
        0x8073 => int(tex::MAX_3D as i64),
        0x851C | 0x84F8 | 0x84E8 => int(tex::MAX_SIZE as i64),
        0x88FF => int(tex::MAX_LAYERS as i64),
        0x8C2B => int(tex::MAX_BUFFER_TEXELS as i64),
        0x84FD => one(16.0),
        0x8872 | 0x8B4C | 0x8C29 => int(tex_units::STAGE as i64),
        0x8B4D => int(tex_units::ALL as i64),
        0x8869 => int(MAX_VERTEX_ATTRIBS as i64),
        0x8B4A | 0x8B49 | 0x8DDF => int(MAX_UNIFORMS as i64),
        0x8B4B | 0x9122 | 0x9123 | 0x8DDD | 0x8DDE => int(MAX_VARYING as i64),
        0x9124 | 0x9125 => int(2 * MAX_VARYING as i64),
        0x8DE0 => int(256),
        0x8DE1 => int(1024),
        0x8824 | 0x8CDF => int(MAX_DRAW_BUFFERS as i64),
        0x88FC => int(1),
        0x8904 => int(-8),
        0x8905 => int(7),
        0x0D32 => int(8),
        0x8A2B..=0x8A2D => int(MAX_BLOCKS as i64),
        0x8A2E => int(3 * MAX_BLOCKS as i64),
        0x8A2F => int(x.ubo.len() as i64),
        0x8A30 => int(65536),
        0x8A31..=0x8A33 => int((MAX_UNIFORMS + MAX_BLOCKS * 16384) as i64),
        0x8A34 => int(16),
        0x8C8A => int(64),
        0x8C8B | 0x8C80 => int(4),
        0x80E8 | 0x80E9 => int(65536),
        0x9111 => int(0),
        0x86A2 => int(4),
        0x86A3 => Some(vec![0x83F0 as f64, 0x83F1 as f64, 0x83F2 as f64, 0x83F3 as f64]),
        0x8E28 => int(now() as i64),
        _ => None,
    }
}

fn x_fbo(c: &Ctx) -> Option<Fbo> {
    c.x.fbos.get(&c.x.draw_fbo)?.clone()
}

/// A state value for glGet*: how many numbers it is.
fn get(name: u32, out: &mut [f64; 16]) -> usize {
    outside(|c| {
        if let Some(v) = newer(c, name) {
            let n = v.len().min(16);
            out[..n].copy_from_slice(&v[..n]);
            return n;
        }
        let one = |out: &mut [f64; 16], x: f64| {
            out[0] = x;
            1
        };
        match name {
            0x0BA2 => {
                for i in 0..4 {
                    out[i] = c.viewport[i] as f64;
                }
                4
            }
            0x0C10 => {
                for i in 0..4 {
                    out[i] = c.scissor[i] as f64;
                }
                4
            }
            0x0BA6 | 0x0BA7 | 0x0BA8 => {
                let s = if name == 0x0BA8 { 2 + c.unit } else { (name - 0x0BA6) as usize };
                let m = c.stacks[s].last().unwrap();
                for i in 0..16 {
                    out[i] = m[i] as f64;
                }
                16
            }
            0x0BA0 => one(out, c.matrix_mode as f64),
            0x0D33 => one(out, tex::MAX_SIZE as f64),
            0x0D36 | 0x0D38 | 0x0D39 => one(out, STACK_DEPTH as f64),
            0x0D52..=0x0D54 => one(out, 8.0),
            0x0D55 => one(out, if c.x.alpha { 8.0 } else { 0.0 }),
            0x0D56 => one(out, 24.0),
            0x0D57 => one(out, 8.0),
            0x0B21 => one(out, c.line_width as f64),
            0x0B11 => one(out, c.point_size as f64),
            0x0B32 => one(out, c.lists.base as f64),
            0x0D31 => one(out, 8.0),
            // Multitexture: units, the active and client-active unit.
            0x84E2 => one(out, UNITS as f64),
            0x84E0 => one(out, (0x84C0 + c.active) as f64),
            0x84E1 => one(out, (0x84C0 + c.client_unit) as f64),
            0x0B31 => one(out, c.attrib_stack.len() as f64),
            0x0BB0 => one(out, c.attrib_stack.len() as f64),
            0x0BB1 => one(out, c.client_stack.len() as f64),
            0x0D35 | 0x0D3B => one(out, 16.0),
            0x0C40 => one(out, c.select.mode as f64),
            0x0B43 => one(out, c.edge_flag as u32 as f64),
            // GL_POLYGON_OFFSET_FACTOR, GL_POLYGON_OFFSET_UNITS
            0x8038 => one(out, c.poly_offset[0] as f64),
            0x2A00 => one(out, c.poly_offset[1] as f64),
            0x0B25 => one(out, c.line_stipple[1] as f64),
            0x0B26 => one(out, c.line_stipple[0] as f64),
            0x0BF0 => one(out, c.logic_op as f64),
            0x0C01 | 0x8825 => one(out, if c.draw_none { 0.0 } else if c.draw_front || !c.double { 0x404 as f64 } else { 0x405 as f64 }),
            0x0C02 => one(out, if c.read_front || !c.double { 0x404 as f64 } else { 0x405 as f64 }),
            0x0D3A => {
                out[0] = tex::MAX_SIZE as f64;
                out[1] = tex::MAX_SIZE as f64;
                2
            }
            0x0C54 => one(out, if c.fog_nicest { 0x1102 as f64 } else { 0x1100 as f64 }),
            0x0C50 => one(out, if c.perspective { 0x1102 as f64 } else { 0x1100 as f64 }),
            0x0C32 => one(out, c.double as u32 as f64),
            0x0B74 => one(out, c.depth_func as f64),
            0x0B72 => one(out, c.depth_mask as u32 as f64),
            0x0B54 => one(out, c.shade_model as f64),
            0x0B45 => one(out, c.cull_mode as f64),
            0x0B46 => one(out, c.front_face as f64),
            GL_UNPACK_ALIGNMENT => one(out, c.unpack.align as f64),
            GL_PACK_ALIGNMENT => one(out, c.pack.align as f64),
            0x0CF0 => one(out, c.unpack.swap_bytes as u32 as f64),
            0x0CF1 => one(out, c.unpack.lsb_first as u32 as f64),
            0x0CF2 => one(out, c.unpack.row_length as f64),
            0x0CF3 => one(out, c.unpack.skip_rows as f64),
            0x0CF4 => one(out, c.unpack.skip_pixels as f64),
            0x0D00 => one(out, c.pack.swap_bytes as u32 as f64),
            0x0D01 => one(out, c.pack.lsb_first as u32 as f64),
            0x0D02 => one(out, c.pack.row_length as f64),
            0x0D03 => one(out, c.pack.skip_rows as f64),
            0x0D04 => one(out, c.pack.skip_pixels as f64),
            0x0D16 => one(out, c.transfer.zoom[0] as f64),
            0x0D17 => one(out, c.transfer.zoom[1] as f64),
            // The raster position, its validity, colour, distance, texture.
            0x0B07 => {
                let r = c.raster.win;
                out[..4].copy_from_slice(&[r[0], r[1], r[2], 1.0]);
                4
            }
            0x0B08 => one(out, c.raster.valid as u32 as f64),
            0x0B04 => {
                out[..4].copy_from_slice(&c.raster.color.map(|x| x as f64));
                4
            }
            0x0B09 => one(out, c.raster.dist as f64),
            0x0B06 => {
                out[..4].copy_from_slice(&c.raster.tc.map(|x| x as f64));
                4
            }
            // Accumulation buffer bits: 16 a channel.
            0x0D58..=0x0D5B => one(out, 16.0),
            0x0B80 => {
                out[..4].copy_from_slice(&c.clear_accum.map(|x| x as f64));
                4
            }
            0x0C22 => {
                out[..4].copy_from_slice(&c.clear_color.map(|x| x as f64));
                4
            }
            0x0B00 => {
                out[..4].copy_from_slice(&c.color.map(|x| x as f64));
                4
            }
            cap if enable_ok(c, cap) => one(out, c.on(cap) as u32 as f64),
            _ => {
                c.err(GL_INVALID_ENUM);
                0
            }
        }
    })
}


/// Colours, depths and normals become integers over their whole range.
fn scaled(name: u32) -> bool {
    matches!(name, 0x0B00 | 0x0B02 | 0x0B66 | 0x0B53 | 0x0B70 | 0x0B73 | 0x0BC2 | 0x0C22 | 0x0B80 | 0x8005 | 0x8459)
}
fn to_int(name: u32, v: f64) -> i64 {
    if scaled(name) { (v.clamp(-1.0, 1.0) * 2147483647.0) as i64 } else if v >= 0.0 { (v + 0.5) as i64 } else { (v - 0.5) as i64 }
}

#[no_mangle]
pub unsafe extern "system" fn glGetIntegerv(name: u32, out: *mut i32) {
    let mut v = [0f64; 16];
    let n = get(name, &mut v);
    v[..n].iter().enumerate().for_each(|(i, x)| unsafe { *out.add(i) = to_int(name, *x) as i32 });
}
#[no_mangle]
pub unsafe extern "system" fn glGetFloatv(name: u32, out: *mut f32) {
    let mut v = [0f64; 16];
    let n = get(name, &mut v);
    v[..n].iter().enumerate().for_each(|(i, x)| unsafe { *out.add(i) = *x as f32 });
}
#[no_mangle]
pub unsafe extern "system" fn glGetDoublev(name: u32, out: *mut f64) {
    let mut v = [0f64; 16];
    let n = get(name, &mut v);
    v[..n].iter().enumerate().for_each(|(i, x)| unsafe { *out.add(i) = *x });
}
#[no_mangle]
pub unsafe extern "system" fn glGetBooleanv(name: u32, out: *mut u8) {
    let mut v = [0f64; 16];
    let n = get(name, &mut v);
    v[..n].iter().enumerate().for_each(|(i, x)| unsafe { *out.add(i) = (*x != 0.0) as u8 });
}
pub unsafe extern "system" fn glGetInteger64v(name: u32, out: *mut i64) {
    let mut v = [0f64; 16];
    let n = get(name, &mut v);
    v[..n].iter().enumerate().for_each(|(i, x)| unsafe { *out.add(i) = to_int(name, *x) });
}

/// An indexed value.
fn indexed(name: u32, i: u32) -> Option<Vec<i64>> {
    outside(|c| {
        let i = i as usize;
        let ok = match name {
            0x8A28..=0x8A2A => i < c.x.ubo.len(),
            0x8C84 | 0x8C85 | 0x8C8F => i < 4,
            0x0C23 => i < MAX_COLOR,
            0x8E52 => i < 1,
            _ => {
                c.err(GL_INVALID_ENUM);
                return None;
            }
        };
        if !ok {
            c.err(GL_INVALID_VALUE);
            return None;
        }
        Some(match name {
            0x8A28 => vec![c.x.ubo[i].buf as i64],
            0x8A29 => vec![c.x.ubo[i].off as i64],
            0x8A2A => vec![c.x.ubo[i].len as i64],
            0x8C8F => vec![c.x.tfb[i].buf as i64],
            0x8C84 => vec![c.x.tfb[i].off as i64],
            0x8C85 => vec![c.x.tfb[i].len as i64],
            0x8E52 => vec![c.x.s.sample_mask as i64],
            _ => c.x.s.masks[i].map(|b| b as i64).to_vec(),
        })
    })
}
pub unsafe extern "system" fn glGetIntegeri_v(name: u32, i: u32, out: *mut i32) {
    if let Some(v) = indexed(name, i) {
        v.iter().enumerate().for_each(|(k, x)| unsafe { *out.add(k) = *x as i32 });
    }
}
pub unsafe extern "system" fn glGetInteger64i_v(name: u32, i: u32, out: *mut i64) {
    if let Some(v) = indexed(name, i) {
        v.iter().enumerate().for_each(|(k, x)| unsafe { *out.add(k) = *x });
    }
}
pub unsafe extern "system" fn glGetBooleani_v(name: u32, i: u32, out: *mut u8) {
    if let Some(v) = indexed(name, i) {
        v.iter().enumerate().for_each(|(k, x)| unsafe { *out.add(k) = (*x != 0) as u8 });
    }
}
