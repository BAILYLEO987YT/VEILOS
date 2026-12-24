//! Extensions and wglGetProcAddress (WIN32_DESIGN.md G5c, G6). GL 1.2 to
//! 3.3's own functions are reached here too, as on Windows, under their
//! names; those of the extensions that became them, under the names with
//! ARB or EXT. A name that isn't here isn't implemented, and gives 0.
//!
//! WGL's additions: WGL_ARB_create_context(_profile), WGL_ARB_pixel_format,
//! WGL_EXT_swap_control and the extension strings.

use alloc::vec::Vec;

use crate::caps::*;
use crate::more::glPolygonOffset;
use crate::prog::*;
use crate::tex::*;
use crate::*;

pub(crate) const EXTENSIONS: &[u8] = b"GL_ARB_multitexture GL_ARB_texture_env_add GL_EXT_bgra GL_EXT_compiled_vertex_array \
GL_EXT_draw_range_elements GL_EXT_polygon_offset GL_EXT_texture_edge_clamp GL_EXT_texture_env_add GL_EXT_texture_object \
GL_EXT_vertex_array GL_SGIS_texture_edge_clamp GL_WIN_swap_hint \
GL_ARB_compatibility GL_ARB_copy_buffer GL_ARB_depth_buffer_float GL_ARB_depth_clamp GL_ARB_depth_texture GL_ARB_draw_buffers \
GL_ARB_draw_elements_base_vertex GL_ARB_draw_instanced GL_ARB_explicit_attrib_location GL_ARB_fragment_coord_conventions \
GL_ARB_fragment_shader GL_ARB_framebuffer_object GL_ARB_framebuffer_sRGB GL_ARB_half_float_pixel GL_ARB_half_float_vertex \
GL_ARB_instanced_arrays GL_ARB_map_buffer_range GL_ARB_multisample GL_ARB_occlusion_query GL_ARB_occlusion_query2 \
GL_ARB_pixel_buffer_object GL_ARB_point_parameters GL_ARB_point_sprite GL_ARB_provoking_vertex GL_ARB_sampler_objects \
GL_ARB_seamless_cube_map GL_ARB_shader_bit_encoding GL_ARB_shader_objects GL_ARB_shader_texture_lod GL_ARB_shading_language_100 \
GL_ARB_shadow GL_ARB_sync GL_ARB_texture_border_clamp GL_ARB_texture_buffer_object GL_ARB_texture_compression \
GL_ARB_texture_compression_rgtc GL_ARB_texture_cube_map GL_ARB_texture_env_combine GL_ARB_texture_env_crossbar \
GL_ARB_texture_env_dot3 GL_ARB_texture_float GL_ARB_texture_mirrored_repeat GL_ARB_texture_multisample \
GL_ARB_texture_non_power_of_two GL_ARB_texture_rectangle GL_ARB_texture_rg GL_ARB_texture_rgb10_a2ui GL_ARB_texture_swizzle \
GL_ARB_timer_query GL_ARB_transpose_matrix GL_ARB_uniform_buffer_object GL_ARB_vertex_array_bgra GL_ARB_vertex_array_object \
GL_ARB_vertex_buffer_object GL_ARB_vertex_shader GL_ARB_vertex_type_2_10_10_10_rev GL_ARB_window_pos GL_ARB_blend_func_extended \
GL_EXT_blend_color GL_EXT_blend_equation_separate GL_EXT_blend_func_separate GL_EXT_blend_minmax \
GL_EXT_blend_subtract GL_EXT_fog_coord GL_EXT_framebuffer_blit GL_EXT_framebuffer_multisample GL_EXT_framebuffer_object \
GL_EXT_multi_draw_arrays GL_EXT_packed_depth_stencil GL_EXT_packed_float GL_EXT_packed_pixels GL_EXT_rescale_normal \
GL_EXT_secondary_color GL_EXT_separate_specular_color GL_EXT_shadow_funcs GL_EXT_stencil_wrap GL_EXT_texture3D \
GL_EXT_texture_compression_s3tc GL_EXT_texture_lod_bias GL_EXT_texture_sRGB GL_EXT_texture_shared_exponent \
GL_SGIS_generate_mipmap GL_SGIS_texture_border_clamp GL_SGIS_texture_lod\0";

/// Extensions about functions the core profile hasn't.
pub(crate) const COMPAT_ONLY: &[&[u8]] = &[
    b"GL_ARB_multitexture", b"GL_ARB_texture_env_add", b"GL_EXT_compiled_vertex_array", b"GL_EXT_polygon_offset", b"GL_EXT_texture_env_add", b"GL_EXT_vertex_array",
    b"GL_ARB_compatibility", b"GL_ARB_texture_env_combine", b"GL_ARB_texture_env_crossbar", b"GL_ARB_texture_env_dot3", b"GL_ARB_transpose_matrix", b"GL_ARB_window_pos",
    b"GL_EXT_fog_coord", b"GL_EXT_rescale_normal", b"GL_EXT_secondary_color", b"GL_EXT_separate_specular_color", b"GL_SGIS_generate_mipmap", b"GL_ARB_shader_objects",
];

const WGL_EXTENSIONS: &[u8] = b"WGL_ARB_create_context WGL_ARB_create_context_profile WGL_ARB_extensions_string WGL_ARB_pixel_format WGL_EXT_extensions_string WGL_EXT_swap_control\0";

const GL_TEXTURE0: u32 = 0x84C0;

// -----| multitexture |-----

#[no_mangle]
pub extern "system" fn glActiveTextureARB(unit: u32) {
    rec!(glActiveTextureARB(unit));
    outside(|c| {
        let u = unit.wrapping_sub(GL_TEXTURE0) as usize;
        if u >= tex_units::ALL {
            return c.err(GL_INVALID_ENUM);
        }
        c.active = u;
        c.unit = u.min(UNITS - 1);
    })
}

#[no_mangle]
pub extern "system" fn glClientActiveTextureARB(unit: u32) {
    legacy!();
    with(|c| if (GL_TEXTURE0..GL_TEXTURE0 + UNITS as u32).contains(&unit) { c.client_unit = (unit - GL_TEXTURE0) as usize } else { c.err(GL_INVALID_ENUM) })
}

pub(crate) fn multi_tc(unit: u32, s: f32, t: f32, r: f32, q: f32) {
    legacy!();
    rec!(multi_tc(unit, s, t, r, q));
    with(|c| if (GL_TEXTURE0..GL_TEXTURE0 + UNITS as u32).contains(&unit) { c.tc[(unit - GL_TEXTURE0) as usize] = [s, t, r, q] } else { c.err(GL_INVALID_ENUM) })
}

macro_rules! multi {
    ($($name:ident($($p:ident),*): $t:ty;)*) => {
        $(pub extern "system" fn $name(u: u32, $($p: $t),*) {
            let v = [$($p as f32),*];
            let g = |i: usize| if i < v.len() { v[i] } else if i == 3 { 1.0 } else { 0.0 };
            multi_tc(u, g(0), g(1), g(2), g(3))
        })*
    };
}
macro_rules! multi_v {
    ($($name:ident($t:ty, $n:expr);)*) => {
        $(pub unsafe extern "system" fn $name(u: u32, v: *const $t) {
            let g = |i: usize| if i < $n { (unsafe { *v.add(i) }) as f32 } else if i == 3 { 1.0 } else { 0.0 };
            multi_tc(u, g(0), g(1), g(2), g(3))
        })*
    };
}
multi! {
    glMultiTexCoord1sARB(s): i16; glMultiTexCoord1iARB(s): i32; glMultiTexCoord1fARB(s): f32; glMultiTexCoord1dARB(s): f64;
    glMultiTexCoord2sARB(s, t): i16; glMultiTexCoord2iARB(s, t): i32; glMultiTexCoord2fARB(s, t): f32; glMultiTexCoord2dARB(s, t): f64;
    glMultiTexCoord3sARB(s, t, r): i16; glMultiTexCoord3iARB(s, t, r): i32; glMultiTexCoord3fARB(s, t, r): f32; glMultiTexCoord3dARB(s, t, r): f64;
    glMultiTexCoord4sARB(s, t, r, q): i16; glMultiTexCoord4iARB(s, t, r, q): i32; glMultiTexCoord4fARB(s, t, r, q): f32; glMultiTexCoord4dARB(s, t, r, q): f64;
}
multi_v! {
    glMultiTexCoord1svARB(i16, 1); glMultiTexCoord1ivARB(i32, 1); glMultiTexCoord1fvARB(f32, 1); glMultiTexCoord1dvARB(f64, 1);
    glMultiTexCoord2svARB(i16, 2); glMultiTexCoord2ivARB(i32, 2); glMultiTexCoord2fvARB(f32, 2); glMultiTexCoord2dvARB(f64, 2);
    glMultiTexCoord3svARB(i16, 3); glMultiTexCoord3ivARB(i32, 3); glMultiTexCoord3fvARB(f32, 3); glMultiTexCoord3dvARB(f64, 3);
    glMultiTexCoord4svARB(i16, 4); glMultiTexCoord4ivARB(i32, 4); glMultiTexCoord4fvARB(f32, 4); glMultiTexCoord4dvARB(f64, 4);
}

// -----| arrays |-----

/// GL_EXT_compiled_vertex_array: arrays are read when drawn anyway.
pub extern "system" fn glLockArraysEXT(_first: i32, _count: i32) {}
pub extern "system" fn glUnlockArraysEXT() {}

pub unsafe extern "system" fn glDrawRangeElementsEXT(mode: u32, _start: u32, _end: u32, count: i32, kind: u32, indices: usize) {
    unsafe { glDrawElements(mode, count, kind, indices) }
}

pub extern "system" fn glVertexPointerEXT(size: i32, kind: u32, stride: i32, _count: i32, p: usize) { glVertexPointer(size, kind, stride, p) }
pub extern "system" fn glColorPointerEXT(size: i32, kind: u32, stride: i32, _count: i32, p: usize) { glColorPointer(size, kind, stride, p) }
pub extern "system" fn glTexCoordPointerEXT(size: i32, kind: u32, stride: i32, _count: i32, p: usize) { glTexCoordPointer(size, kind, stride, p) }
pub extern "system" fn glNormalPointerEXT(kind: u32, stride: i32, _count: i32, p: usize) { glNormalPointer(kind, stride, p) }
pub extern "system" fn glIndexPointerEXT(_kind: u32, _stride: i32, _count: i32, _p: usize) {}
pub extern "system" fn glEdgeFlagPointerEXT(_stride: i32, _count: i32, _p: usize) {}

// -----| others |-----

pub extern "system" fn glPolygonOffsetEXT(factor: f32, bias: f32) {
    // The EXT's bias is in depth units, GL 1.1's units in depth steps.
    glPolygonOffset(factor, bias * 16777215.0)
}

/// GL_WIN_swap_hint: the whole frame is shown anyway.
pub extern "system" fn glAddSwapHintRectWIN(_x: i32, _y: i32, _w: i32, _h: i32) {}

pub extern "system" fn wglSwapIntervalEXT(i: i32) -> Bool {
    with(|c| {
        if i < 0 {
            unsafe { SetLastError(87) };
            return 0;
        }
        c.swap_interval = i;
        1
    })
}

pub extern "system" fn wglGetSwapIntervalEXT() -> i32 {
    with(|c| c.swap_interval)
}

pub extern "system" fn wglGetExtensionsStringARB(_hdc: u64) -> *const u8 {
    WGL_EXTENSIONS.as_ptr()
}

pub extern "system" fn wglGetExtensionsStringEXT() -> *const u8 {
    WGL_EXTENSIONS.as_ptr()
}

// -----| WGL_ARB_create_context, WGL_ARB_pixel_format |-----

/// A 0-terminated list of attribute pairs.
unsafe fn pairs(p: *const i32) -> Vec<(i32, i32)> {
    let mut v = Vec::new();
    if !p.is_null() {
        while unsafe { *p.add(2 * v.len()) } != 0 && v.len() < 64 {
            let i = v.len() * 2;
            v.push(unsafe { (*p.add(i), *p.add(i + 1)) });
        }
    }
    v
}

pub unsafe extern "system" fn wglCreateContextAttribsARB(hdc: u64, share: u64, attribs: *const i32) -> u64 {
    let (mut major, mut minor, mut flags, mut profile) = (1, 0, 0, None);
    let fail = |e: u32| {
        unsafe { SetLastError(e) };
        0
    };
    for (k, v) in unsafe { pairs(attribs) } {
        match k {
            0x2091 => major = v,
            0x2092 => minor = v,
            // The layer: only the main plane.
            0x2093 if v == 0 => {}
            0x2094 if v & !3 == 0 => flags = v,
            0x9126 => profile = Some(v),
            _ => return fail(87),
        }
    }
    // Versions there never were, and those not here.
    let exists = match major {
        1 => (0..=5).contains(&minor),
        2 => (0..=1).contains(&minor),
        3 => (0..=3).contains(&minor),
        _ => false,
    };
    if !exists || (flags & 2 != 0 && major < 3) {
        return fail(0x2095);
    }
    let core = if (major, minor) >= (3, 2) {
        match profile.unwrap_or(1) {
            1 => true,
            2 => false,
            _ => return fail(0x2096),
        }
    } else {
        // GL 3.1 and before: everything (GL_ARB_compatibility), unless a
        // forward-compatible context is asked for.
        (major, minor) == (3, 1) && flags & 2 != 0
    };
    let sh = if share == 0 {
        core::ptr::null_mut()
    } else if valid(share) {
        unsafe { (*(share as *const Ctx)).share }
    } else {
        return fail(6);
    };
    let h = create_context(hdc, sh);
    if h != 0 {
        let c = unsafe { &mut *(h as *mut Ctx) };
        c.x.core = core;
        c.x.forward = flags & 2 != 0;
        c.x.debug = flags & 1 != 0;
    }
    h
}

/// Attribute `a` of pixel format `n`, from gdi32's description.
fn format_attrib(hdc: u64, n: i32, a: i32) -> Option<i32> {
    // WGL_NUMBER_PIXEL_FORMATS_ARB
    if a == 0x2000 {
        return Some(unsafe { DescribePixelFormat(hdc, 1, 0, core::ptr::null_mut()) });
    }
    let mut d = [0u8; 40];
    if unsafe { DescribePixelFormat(hdc, n, 40, d.as_mut_ptr()) } == 0 {
        return None;
    }
    let flags = u32::from_le_bytes([d[4], d[5], d[6], d[7]]);
    Some(match a {
        0x2001 => (flags & 4 != 0) as i32,
        0x2002 => (flags & 8 != 0) as i32,
        // No acceleration to speak of, but the program should take it:
        // what a CPU renderer that is the system's own reports.
        0x2003 => 0x2027,
        0x2007 => 0x2028,
        0x200F => (flags & 0x10 != 0) as i32,
        0x2010 => (flags & 0x20 != 0) as i32,
        0x2011 => (flags & 1 != 0) as i32,
        0x2013 => 0x202B,
        // Colour, red, its shift, green, ... alpha shift; accumulation;
        // depth, stencil.
        0x2014 => 24,
        0x2015..=0x201C => d[10 + a as usize - 0x2015] as i32,
        0x201D..=0x2021 => d[18 + a as usize - 0x201D] as i32,
        0x2022 => d[23] as i32,
        0x2023 => d[24] as i32,
        // Overlays, underlays, transparency, stereo, auxiliary buffers,
        // palettes, sharing across planes.
        0x2004..=0x2006 | 0x2008..=0x200E | 0x2012 | 0x2024 | 0x2037..=0x203B => 0,
        _ => return None,
    })
}

unsafe fn get_attribs(hdc: u64, n: i32, k: u32, names: *const i32, mut put: impl FnMut(usize, i32)) -> Bool {
    for i in 0..k as usize {
        match format_attrib(hdc, n, unsafe { *names.add(i) }) {
            Some(v) => put(i, v),
            None => {
                unsafe { SetLastError(87) };
                return 0;
            }
        }
    }
    1
}
pub unsafe extern "system" fn wglGetPixelFormatAttribivARB(hdc: u64, n: i32, _layer: i32, k: u32, names: *const i32, out: *mut i32) -> Bool {
    unsafe { get_attribs(hdc, n, k, names, |i, v| *out.add(i) = v) }
}
pub unsafe extern "system" fn wglGetPixelFormatAttribfvARB(hdc: u64, n: i32, _layer: i32, k: u32, names: *const i32, out: *mut f32) -> Bool {
    unsafe { get_attribs(hdc, n, k, names, |i, v| *out.add(i) = v as f32) }
}

pub unsafe extern "system" fn wglChoosePixelFormatARB(hdc: u64, ints: *const i32, floats: *const f32, max: u32, out: *mut i32, count: *mut u32) -> Bool {
    let mut want = unsafe { pairs(ints) };
    if !floats.is_null() {
        let mut i = 0;
        while unsafe { *floats.add(i) } != 0.0 && i < 128 {
            want.push(unsafe { (*floats.add(i) as i32, *floats.add(i + 1) as i32) });
            i += 2;
        }
    }
    let total = unsafe { DescribePixelFormat(hdc, 1, 0, core::ptr::null_mut()) };
    let mut n = 0;
    for f in 1..=total {
        let fits = want.iter().all(|&(a, v)| match format_attrib(hdc, f, a) {
            // Sizes: at least; the rest exactly.
            Some(x) if matches!(a, 0x2014..=0x2024) => x >= v || (a == 0x2014 && v <= 32),
            Some(x) => x == v,
            None => v == 0,
        });
        if fits && n < max {
            unsafe { *out.add(n as usize) = f };
            n += 1;
        }
    }
    unsafe { *count = n };
    1
}

// -----| GL_ARB_shader_objects: one kind of handle |-----

fn is_program(h: u32) -> bool {
    glIsProgram(h) != 0
}
pub extern "system" fn glDeleteObjectARB(h: u32) {
    if is_program(h) { glDeleteProgram(h) } else { glDeleteShader(h) }
}
pub extern "system" fn glGetHandleARB(name: u32) -> u32 {
    if name == 0x8B40 { with(|c| c.x.prog) } else { with(|c| c.err(GL_INVALID_ENUM)); 0 }
}
pub unsafe extern "system" fn glGetObjectParameterivARB(h: u32, name: u32, out: *mut i32) {
    match name {
        0x8B4E => unsafe { *out = if is_program(h) { 0x8B40 } else { 0x8B48 } },
        _ if is_program(h) => unsafe { glGetProgramiv(h, name, out) },
        _ => unsafe { glGetShaderiv(h, name, out) },
    }
}
pub unsafe extern "system" fn glGetObjectParameterfvARB(h: u32, name: u32, out: *mut f32) {
    let mut v = 0;
    unsafe {
        glGetObjectParameterivARB(h, name, &mut v);
        *out = v as f32;
    }
}
pub unsafe extern "system" fn glGetInfoLogARB(h: u32, size: i32, len: *mut i32, out: *mut u8) {
    if is_program(h) { unsafe { glGetProgramInfoLog(h, size, len, out) } } else { unsafe { glGetShaderInfoLog(h, size, len, out) } }
}
pub unsafe extern "system" fn glGetAttachedObjectsARB(p: u32, max: i32, n: *mut i32, out: *mut u32) {
    unsafe { glGetAttachedShaders(p, max, n, out) }
}

// -----| wglGetProcAddress |-----

macro_rules! table {
    ($($f:ident),* $(,)?) => {
        alloc::vec![$((stringify!($f), $f as *const () as usize)),*]
    };
}

fn table() -> Vec<(&'static str, usize)> {
    table!(
        glActiveTextureARB, glClientActiveTextureARB,
        glMultiTexCoord1sARB, glMultiTexCoord1iARB, glMultiTexCoord1fARB, glMultiTexCoord1dARB,
        glMultiTexCoord2sARB, glMultiTexCoord2iARB, glMultiTexCoord2fARB, glMultiTexCoord2dARB,
        glMultiTexCoord3sARB, glMultiTexCoord3iARB, glMultiTexCoord3fARB, glMultiTexCoord3dARB,
        glMultiTexCoord4sARB, glMultiTexCoord4iARB, glMultiTexCoord4fARB, glMultiTexCoord4dARB,
        glMultiTexCoord1svARB, glMultiTexCoord1ivARB, glMultiTexCoord1fvARB, glMultiTexCoord1dvARB,
        glMultiTexCoord2svARB, glMultiTexCoord2ivARB, glMultiTexCoord2fvARB, glMultiTexCoord2dvARB,
        glMultiTexCoord3svARB, glMultiTexCoord3ivARB, glMultiTexCoord3fvARB, glMultiTexCoord3dvARB,
        glMultiTexCoord4svARB, glMultiTexCoord4ivARB, glMultiTexCoord4fvARB, glMultiTexCoord4dvARB,
        glLockArraysEXT, glUnlockArraysEXT, glDrawRangeElementsEXT,
        glVertexPointerEXT, glColorPointerEXT, glTexCoordPointerEXT, glNormalPointerEXT, glIndexPointerEXT, glEdgeFlagPointerEXT,
        glPolygonOffsetEXT, glAddSwapHintRectWIN,
        wglSwapIntervalEXT, wglGetSwapIntervalEXT, wglGetExtensionsStringARB, wglGetExtensionsStringEXT,
        wglCreateContextAttribsARB, wglChoosePixelFormatARB, wglGetPixelFormatAttribivARB, wglGetPixelFormatAttribfvARB,
        glDeleteObjectARB, glGetHandleARB, glGetObjectParameterivARB, glGetObjectParameterfvARB, glGetInfoLogARB, glGetAttachedObjectsARB,
        // GL 1.2 to 3.3.
        glAttachShader, glBeginConditionalRender, glBeginQuery, glBeginTransformFeedback, glBindAttribLocation, glBindBuffer, glBindBufferBase,
        glBindBufferRange, glBindFragDataLocation, glBindFragDataLocationIndexed, glBindFramebuffer, glBindRenderbuffer, glBindSampler, glBindVertexArray,
        glBlendColor, glBlendEquation, glBlendEquationSeparate, glBlendFuncSeparate, glBlitFramebuffer, glBufferData, glBufferSubData,
        glCheckFramebufferStatus, glClampColor, glClearBufferfi, glClearBufferfv, glClearBufferiv, glClearBufferuiv, glClientWaitSync, glColorMaski,
        glColorP3ui, glColorP3uiv, glColorP4ui, glColorP4uiv, glCompileShader, glCompressedTexImage1D, glCompressedTexImage2D, glCompressedTexImage3D,
        glCompressedTexSubImage1D, glCompressedTexSubImage2D, glCompressedTexSubImage3D, glCopyBufferSubData, glCopyTexSubImage3D, glCreateProgram,
        glCreateShader, glDeleteBuffers, glDeleteFramebuffers, glDeleteProgram, glDeleteQueries, glDeleteRenderbuffers, glDeleteSamplers, glDeleteShader,
        glDeleteSync, glDeleteVertexArrays, glDetachShader, glDisableVertexAttribArray, glDisablei, glDrawArraysInstanced, glDrawBuffers,
        glDrawElementsBaseVertex, glDrawElementsInstanced, glDrawElementsInstancedBaseVertex, glDrawRangeElements, glDrawRangeElementsBaseVertex,
        glEnableVertexAttribArray, glEnablei, glEndConditionalRender, glEndQuery, glEndTransformFeedback, glFenceSync, glFlushMappedBufferRange,
        glFogCoordPointer, glFogCoordd, glFogCoorddv, glFogCoordf, glFogCoordfv, glFramebufferRenderbuffer, glFramebufferTexture, glFramebufferTexture1D,
        glFramebufferTexture2D, glFramebufferTexture3D, glFramebufferTextureLayer, glGenBuffers, glGenFramebuffers, glGenQueries, glGenRenderbuffers,
        glGenSamplers, glGenVertexArrays, glGenerateMipmap, glGetActiveAttrib, glGetActiveUniform, glGetActiveUniformBlockName, glGetActiveUniformBlockiv,
        glGetActiveUniformName, glGetActiveUniformsiv, glGetAttachedShaders, glGetAttribLocation, glGetBooleani_v, glGetBufferParameteri64v,
        glGetBufferParameteriv, glGetBufferPointerv, glGetBufferSubData, glGetCompressedTexImage, glGetFragDataIndex, glGetFragDataLocation,
        glGetFramebufferAttachmentParameteriv, glGetInteger64i_v, glGetInteger64v, glGetIntegeri_v, glGetMultisamplefv, glGetProgramInfoLog, glGetProgramiv,
        glGetQueryObjecti64v, glGetQueryObjectiv, glGetQueryObjectui64v, glGetQueryObjectuiv, glGetQueryiv, glGetRenderbufferParameteriv,
        glGetSamplerParameterIiv, glGetSamplerParameterIuiv, glGetSamplerParameterfv, glGetSamplerParameteriv, glGetShaderInfoLog, glGetShaderSource,
        glGetShaderiv, glGetStringi, glGetSynciv, glGetTexParameterIiv, glGetTexParameterIuiv, glGetTransformFeedbackVarying, glGetUniformBlockIndex,
        glGetUniformIndices, glGetUniformLocation, glGetUniformfv, glGetUniformiv, glGetUniformuiv, glGetVertexAttribIiv, glGetVertexAttribIuiv,
        glGetVertexAttribPointerv, glGetVertexAttribdv, glGetVertexAttribfv, glGetVertexAttribiv, glIsBuffer, glIsEnabledi, glIsFramebuffer, glIsProgram,
        glIsQuery, glIsRenderbuffer, glIsSampler, glIsShader, glIsSync, glIsVertexArray, glLinkProgram, glLoadTransposeMatrixd, glLoadTransposeMatrixf,
        glMapBuffer, glMapBufferRange, glMultTransposeMatrixd, glMultTransposeMatrixf, glMultiDrawArrays, glMultiDrawElements, glMultiDrawElementsBaseVertex,
        glMultiTexCoordP1ui, glMultiTexCoordP1uiv, glMultiTexCoordP2ui, glMultiTexCoordP2uiv, glMultiTexCoordP3ui, glMultiTexCoordP3uiv, glMultiTexCoordP4ui,
        glMultiTexCoordP4uiv, glNormalP3ui, glNormalP3uiv, glPointParameterf, glPointParameterfv, glPointParameteri, glPointParameteriv,
        glPrimitiveRestartIndex, glProvokingVertex, glQueryCounter, glRenderbufferStorage, glRenderbufferStorageMultisample, glSampleCoverage, glSampleMaski,
        glSamplerParameterIiv, glSamplerParameterIuiv, glSamplerParameterf, glSamplerParameterfv, glSamplerParameteri, glSamplerParameteriv,
        glSecondaryColor3b, glSecondaryColor3bv, glSecondaryColor3d, glSecondaryColor3dv, glSecondaryColor3f, glSecondaryColor3fv, glSecondaryColor3i,
        glSecondaryColor3iv, glSecondaryColor3s, glSecondaryColor3sv, glSecondaryColor3ub, glSecondaryColor3ubv, glSecondaryColor3ui, glSecondaryColor3uiv,
        glSecondaryColor3us, glSecondaryColor3usv, glSecondaryColorP3ui, glSecondaryColorP3uiv, glSecondaryColorPointer, glShaderSource, glStencilFuncSeparate,
        glStencilMaskSeparate, glStencilOpSeparate, glTexBuffer, glTexCoordP1ui, glTexCoordP1uiv, glTexCoordP2ui, glTexCoordP2uiv, glTexCoordP3ui,
        glTexCoordP3uiv, glTexCoordP4ui, glTexCoordP4uiv, glTexImage2DMultisample, glTexImage3D, glTexImage3DMultisample, glTexParameterIiv,
        glTexParameterIuiv, glTexSubImage3D, glTransformFeedbackVaryings, glUniform1f, glUniform1fv, glUniform1i, glUniform1iv, glUniform1ui, glUniform1uiv,
        glUniform2f, glUniform2fv, glUniform2i, glUniform2iv, glUniform2ui, glUniform2uiv, glUniform3f, glUniform3fv, glUniform3i, glUniform3iv, glUniform3ui,
        glUniform3uiv, glUniform4f, glUniform4fv, glUniform4i, glUniform4iv, glUniform4ui, glUniform4uiv, glUniformBlockBinding, glUniformMatrix2fv,
        glUniformMatrix2x3fv, glUniformMatrix2x4fv, glUniformMatrix3fv, glUniformMatrix3x2fv, glUniformMatrix3x4fv, glUniformMatrix4fv, glUniformMatrix4x2fv,
        glUniformMatrix4x3fv, glUnmapBuffer, glUseProgram, glValidateProgram, glVertexAttrib1d, glVertexAttrib1dv, glVertexAttrib1f, glVertexAttrib1fv,
        glVertexAttrib1s, glVertexAttrib1sv, glVertexAttrib2d, glVertexAttrib2dv, glVertexAttrib2f, glVertexAttrib2fv, glVertexAttrib2s, glVertexAttrib2sv,
        glVertexAttrib3d, glVertexAttrib3dv, glVertexAttrib3f, glVertexAttrib3fv, glVertexAttrib3s, glVertexAttrib3sv, glVertexAttrib4Nbv, glVertexAttrib4Niv,
        glVertexAttrib4Nsv, glVertexAttrib4Nub, glVertexAttrib4Nubv, glVertexAttrib4Nuiv, glVertexAttrib4Nusv, glVertexAttrib4bv, glVertexAttrib4d,
        glVertexAttrib4dv, glVertexAttrib4f, glVertexAttrib4fv, glVertexAttrib4iv, glVertexAttrib4s, glVertexAttrib4sv, glVertexAttrib4ubv, glVertexAttrib4uiv,
        glVertexAttrib4usv, glVertexAttribDivisor, glVertexAttribI1i, glVertexAttribI1iv, glVertexAttribI1ui, glVertexAttribI1uiv, glVertexAttribI2i,
        glVertexAttribI2iv, glVertexAttribI2ui, glVertexAttribI2uiv, glVertexAttribI3i, glVertexAttribI3iv, glVertexAttribI3ui, glVertexAttribI3uiv,
        glVertexAttribI4bv, glVertexAttribI4i, glVertexAttribI4iv, glVertexAttribI4sv, glVertexAttribI4ubv, glVertexAttribI4ui, glVertexAttribI4uiv,
        glVertexAttribI4usv, glVertexAttribIPointer, glVertexAttribP1ui, glVertexAttribP1uiv, glVertexAttribP2ui, glVertexAttribP2uiv, glVertexAttribP3ui,
        glVertexAttribP3uiv, glVertexAttribP4ui, glVertexAttribP4uiv, glVertexAttribPointer, glVertexP2ui, glVertexP2uiv, glVertexP3ui, glVertexP3uiv,
        glVertexP4ui, glVertexP4uiv, glWaitSync, glWindowPos2d, glWindowPos2dv, glWindowPos2f, glWindowPos2fv, glWindowPos2i, glWindowPos2iv, glWindowPos2s,
        glWindowPos2sv, glWindowPos3d, glWindowPos3dv, glWindowPos3f, glWindowPos3fv, glWindowPos3i, glWindowPos3iv, glWindowPos3s, glWindowPos3sv,
    )
}

/// GL 1.1 calls under their EXT names: the same functions.
fn aliases() -> Vec<(&'static str, usize)> {
    alloc::vec![
        ("glArrayElementEXT", glArrayElement as *const () as usize),
        ("glDrawArraysEXT", glDrawArrays as *const () as usize),
        ("glGetPointervEXT", more::glGetPointerv as *const () as usize),
        ("glGenTexturesEXT", glGenTextures as *const () as usize),
        ("glBindTextureEXT", glBindTexture as *const () as usize),
        ("glDeleteTexturesEXT", glDeleteTextures as *const () as usize),
        ("glIsTextureEXT", glIsTexture as *const () as usize),
        ("glAreTexturesResidentEXT", more::glAreTexturesResident as *const () as usize),
        ("glPrioritizeTexturesEXT", more::glPrioritizeTextures as *const () as usize),
        ("glCopyTexImage1DEXT", tex::glCopyTexImage1D as *const () as usize),
        ("glCopyTexImage2DEXT", tex::glCopyTexImage2D as *const () as usize),
        ("glCopyTexSubImage1DEXT", tex::glCopyTexSubImage1D as *const () as usize),
        ("glCopyTexSubImage2DEXT", tex::glCopyTexSubImage2D as *const () as usize),
        ("glTexSubImage1DEXT", tex::glTexSubImage1D as *const () as usize),
        ("glTexSubImage2DEXT", glTexSubImage2D as *const () as usize),
        ("glActiveTexture", glActiveTextureARB as *const () as usize),
        ("glClientActiveTexture", glClientActiveTextureARB as *const () as usize),
        ("glCreateShaderObjectARB", glCreateShader as *const () as usize),
        ("glCreateProgramObjectARB", glCreateProgram as *const () as usize),
        ("glAttachObjectARB", glAttachShader as *const () as usize),
        ("glDetachObjectARB", glDetachShader as *const () as usize),
        ("glUseProgramObjectARB", glUseProgram as *const () as usize),
        ("glBlendColorEXT", glBlendColor as *const () as usize),
    ]
}

/// Functions whose extensions gave them a suffix: without it, and the
/// suffixes there were.
const SUFFIXED: &[(&str, &[&str])] = &[
    ("ARB", &[
        "glBindBuffer", "glDeleteBuffers", "glGenBuffers", "glIsBuffer", "glBufferData", "glBufferSubData", "glGetBufferSubData", "glMapBuffer", "glUnmapBuffer",
        "glGetBufferParameteriv", "glGetBufferPointerv", "glGenQueries", "glDeleteQueries", "glIsQuery", "glBeginQuery", "glEndQuery", "glGetQueryiv",
        "glGetQueryObjectiv", "glGetQueryObjectuiv", "glCompressedTexImage1D", "glCompressedTexImage2D", "glCompressedTexImage3D", "glCompressedTexSubImage1D",
        "glCompressedTexSubImage2D", "glCompressedTexSubImage3D", "glGetCompressedTexImage", "glPointParameterf", "glPointParameterfv", "glSampleCoverage",
        "glLoadTransposeMatrixf", "glLoadTransposeMatrixd", "glMultTransposeMatrixf", "glMultTransposeMatrixd", "glDrawBuffers", "glWindowPos2f", "glWindowPos2fv",
        "glWindowPos3f", "glWindowPos3fv", "glWindowPos2d", "glWindowPos2dv", "glWindowPos3d", "glWindowPos3dv", "glWindowPos2i", "glWindowPos2iv", "glWindowPos3i",
        "glWindowPos3iv", "glWindowPos2s", "glWindowPos2sv", "glWindowPos3s", "glWindowPos3sv", "glShaderSource", "glCompileShader", "glLinkProgram", "glValidateProgram",
        "glUniform1f", "glUniform2f", "glUniform3f", "glUniform4f", "glUniform1i", "glUniform2i", "glUniform3i", "glUniform4i", "glUniform1fv", "glUniform2fv",
        "glUniform3fv", "glUniform4fv", "glUniform1iv", "glUniform2iv", "glUniform3iv", "glUniform4iv", "glUniformMatrix2fv", "glUniformMatrix3fv",
        "glUniformMatrix4fv", "glGetUniformLocation", "glGetActiveUniform", "glGetUniformfv", "glGetUniformiv", "glGetShaderSource", "glBindAttribLocation",
        "glGetActiveAttrib", "glGetAttribLocation", "glVertexAttribPointer", "glEnableVertexAttribArray", "glDisableVertexAttribArray", "glGetVertexAttribfv",
        "glGetVertexAttribdv", "glGetVertexAttribiv", "glGetVertexAttribPointerv", "glVertexAttribDivisor", "glDrawArraysInstanced", "glDrawElementsInstanced",
        "glTexBuffer", "glClampColor", "glVertexAttrib1f", "glVertexAttrib2f", "glVertexAttrib3f", "glVertexAttrib4f", "glVertexAttrib1fv", "glVertexAttrib2fv",
        "glVertexAttrib3fv", "glVertexAttrib4fv", "glVertexAttrib1d", "glVertexAttrib2d", "glVertexAttrib3d", "glVertexAttrib4d", "glVertexAttrib1dv",
        "glVertexAttrib2dv", "glVertexAttrib3dv", "glVertexAttrib4dv", "glVertexAttrib1s", "glVertexAttrib2s", "glVertexAttrib3s", "glVertexAttrib4s",
        "glVertexAttrib1sv", "glVertexAttrib2sv", "glVertexAttrib3sv", "glVertexAttrib4sv", "glVertexAttrib4Nub", "glVertexAttrib4bv", "glVertexAttrib4iv",
        "glVertexAttrib4ubv", "glVertexAttrib4usv", "glVertexAttrib4uiv", "glVertexAttrib4Nbv", "glVertexAttrib4Nsv", "glVertexAttrib4Niv", "glVertexAttrib4Nubv",
        "glVertexAttrib4Nusv", "glVertexAttrib4Nuiv",
    ]),
    ("EXT", &[
        "glIsRenderbuffer", "glBindRenderbuffer", "glDeleteRenderbuffers", "glGenRenderbuffers", "glRenderbufferStorage", "glGetRenderbufferParameteriv",
        "glIsFramebuffer", "glBindFramebuffer", "glDeleteFramebuffers", "glGenFramebuffers", "glCheckFramebufferStatus", "glFramebufferTexture1D",
        "glFramebufferTexture2D", "glFramebufferTexture3D", "glFramebufferRenderbuffer", "glGetFramebufferAttachmentParameteriv", "glGenerateMipmap",
        "glBlitFramebuffer", "glRenderbufferStorageMultisample", "glBlendEquation", "glBlendEquationSeparate", "glBlendFuncSeparate", "glMultiDrawArrays",
        "glMultiDrawElements", "glFogCoordf", "glFogCoordfv", "glFogCoordd", "glFogCoorddv", "glFogCoordPointer", "glSecondaryColorPointer", "glSecondaryColor3f",
        "glSecondaryColor3fv", "glSecondaryColor3d", "glSecondaryColor3dv", "glSecondaryColor3b", "glSecondaryColor3bv", "glSecondaryColor3s", "glSecondaryColor3sv",
        "glSecondaryColor3i", "glSecondaryColor3iv", "glSecondaryColor3ub", "glSecondaryColor3ubv", "glSecondaryColor3us", "glSecondaryColor3usv",
        "glSecondaryColor3ui", "glSecondaryColor3uiv", "glTexImage3D", "glTexSubImage3D", "glCopyTexSubImage3D",
    ]),
];

#[no_mangle]
pub extern "system" fn wglGetProcAddress(name: *const u8) -> usize {
    if name.is_null() {
        return 0;
    }
    let mut n = 0;
    while n < 256 && unsafe { *name.add(n) } != 0 {
        n += 1;
    }
    // Only for a context that's current, as on Windows.
    if current().is_none() {
        return 0;
    }
    let Ok(s) = core::str::from_utf8(unsafe { core::slice::from_raw_parts(name, n) }) else { return 0 };
    let t = table();
    let find = |s: &str| t.iter().find(|(k, _)| *k == s).map(|e| e.1);
    if let Some(p) = find(s).or_else(|| aliases().into_iter().find(|(k, _)| *k == s).map(|e| e.1)) {
        return p;
    }
    // glMultiTexCoord*, kept under their ARB names.
    if s.starts_with("glMultiTexCoord") && !s.ends_with("ARB") {
        return find(&(alloc::string::String::from(s) + "ARB")).unwrap_or(0);
    }
    for (suffix, names) in SUFFIXED {
        if let Some(b) = s.strip_suffix(suffix) {
            if names.contains(&b) {
                return find(b).unwrap_or(0);
            }
        }
    }
    0
}
