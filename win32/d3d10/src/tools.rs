//! The shader tools d3d10.dll exports. Signatures and debug information are
//! taken from the container here. Compiling, preprocessing, disassembling
//! and reflecting are done by Microsoft's compiler DLL, as on Windows, if
//! the program has brought one (many do); VEILOS has none of its own, and
//! without one the calls fail with ERROR_MOD_NOT_FOUND.

use core::ffi::CStr;

use crate::com::*;
use crate::dxbc;

#[link(name = "kernel32", kind = "raw-dylib")]
unsafe extern "system" {
    fn LoadLibraryA(name: *const u8) -> usize;
    fn GetProcAddress(module: usize, name: *const u8) -> usize;
    fn OutputDebugStringA(s: *const u8);
}

pub fn note(s: &CStr) {
    unsafe { OutputDebugStringA(s.as_ptr() as *const u8) };
}

const NO_COMPILER: HResult = 0x8007_007Eu32 as i32;

/// `name` in the program's compiler DLL.
fn compiler(name: &CStr) -> Option<usize> {
    [c"d3dcompiler_47.dll", c"d3dcompiler_43.dll", c"d3dcompiler_46.dll", c"d3dcompiler_42.dll"].iter().find_map(|dll| unsafe {
        let m = LoadLibraryA(dll.as_ptr() as *const u8);
        let f = if m == 0 { 0 } else { GetProcAddress(m, name.as_ptr() as *const u8) };
        (f != 0).then_some(f)
    })
}

/// Call `$name` of the compiler DLL, a function of type `$t`, or say there's none.
macro_rules! compiler_call {
    ($name:literal as $t:ty, $($a:expr),*) => {
        match compiler($name) {
            Some(f) => unsafe { core::mem::transmute::<usize, $t>(f)($($a),*) },
            None => {
                note(c"d3d10: no d3dcompiler DLL to compile with\n");
                NO_COMPILER
            }
        }
    };
}

unsafe fn clear(out: *mut *mut Unk) {
    if !out.is_null() {
        unsafe { *out = NULL };
    }
}

type Compile = unsafe extern "system" fn(*const u8, usize, *const u8, usize, usize, *const u8, *const u8, u32, u32, *mut *mut Unk, *mut *mut Unk) -> i32;

#[no_mangle]
pub unsafe extern "system" fn D3D10CompileShader(
    src: *const u8,
    len: usize,
    file: *const u8,
    defines: usize,
    include: usize,
    entry: *const u8,
    profile: *const u8,
    flags: u32,
    out: *mut *mut Unk,
    errors: *mut *mut Unk,
) -> HResult {
    unsafe {
        clear(out);
        clear(errors);
    }
    compiler_call!(c"D3DCompile" as Compile, src, len, file, defines, include, entry, profile, flags, 0, out, errors)
}

#[no_mangle]
pub unsafe extern "system" fn D3D10CompileEffectFromMemory(
    src: *const u8,
    len: usize,
    file: *const u8,
    defines: usize,
    include: usize,
    flags: u32,
    fx_flags: u32,
    out: *mut *mut Unk,
    errors: *mut *mut Unk,
) -> HResult {
    unsafe {
        clear(out);
        clear(errors);
    }
    let profile = c"fx_4_0".as_ptr() as *const u8;
    compiler_call!(c"D3DCompile" as Compile, src, len, file, defines, include, core::ptr::null(), profile, flags, fx_flags, out, errors)
}

#[no_mangle]
pub unsafe extern "system" fn D3D10PreprocessShader(
    src: *const u8,
    len: usize,
    file: *const u8,
    defines: usize,
    include: usize,
    out: *mut *mut Unk,
    errors: *mut *mut Unk,
) -> HResult {
    unsafe {
        clear(out);
        clear(errors);
    }
    type F = unsafe extern "system" fn(*const u8, usize, *const u8, usize, usize, *mut *mut Unk, *mut *mut Unk) -> i32;
    compiler_call!(c"D3DPreprocess" as F, src, len, file, defines, include, out, errors)
}

#[no_mangle]
pub unsafe extern "system" fn D3D10DisassembleShader(code: *const u8, len: usize, colour: i32, comments: *const u8, out: *mut *mut Unk) -> HResult {
    unsafe { clear(out) };
    type F = unsafe extern "system" fn(*const u8, usize, u32, *const u8, *mut *mut Unk) -> i32;
    // D3D_DISASM_ENABLE_COLOR_CODE.
    compiler_call!(c"D3DDisassemble" as F, code, len, (colour != 0) as u32, comments, out)
}

#[no_mangle]
pub unsafe extern "system" fn D3D10DisassembleEffect(effect: *mut Unk, colour: i32, out: *mut *mut Unk) -> HResult {
    unsafe { clear(out) };
    type F = unsafe extern "system" fn(*mut Unk, u32, *mut *mut Unk) -> i32;
    compiler_call!(c"D3DDisassemble10Effect" as F, effect, (colour != 0) as u32, out)
}

const IID_ID3D10SHADERREFLECTION: Guid = Guid(0xd40e_20b6, 0xf8f7, 0x42ad, [0xab, 0x20, 0x4b, 0xaf, 0x8f, 0x15, 0xdf, 0xaa]);

#[no_mangle]
pub unsafe extern "system" fn D3D10ReflectShader(code: *const u8, len: usize, out: *mut *mut Unk) -> HResult {
    unsafe { clear(out) };
    type F = unsafe extern "system" fn(*const u8, usize, *const Guid, *mut *mut Unk) -> i32;
    compiler_call!(c"D3DReflect" as F, code, len, &IID_ID3D10SHADERREFLECTION, out)
}

/// The parts of a container called one of `names`, as a blob.
unsafe fn parts(code: *const u8, len: usize, names: &[&[u8; 4]], out: *mut *mut Unk) -> HResult {
    if code.is_null() || out.is_null() {
        return E_INVALIDARG;
    }
    unsafe { clear(out) };
    match dxbc::extract(unsafe { core::slice::from_raw_parts(code, len) }, names) {
        Some(b) => unsafe { blob(b, out) },
        None => E_FAIL,
    }
}

#[no_mangle]
pub unsafe extern "system" fn D3D10GetInputSignatureBlob(code: *const u8, len: usize, out: *mut *mut Unk) -> HResult {
    unsafe { parts(code, len, &[b"ISGN"], out) }
}

#[no_mangle]
pub unsafe extern "system" fn D3D10GetOutputSignatureBlob(code: *const u8, len: usize, out: *mut *mut Unk) -> HResult {
    unsafe { parts(code, len, &[b"OSGN"], out) }
}

#[no_mangle]
pub unsafe extern "system" fn D3D10GetInputAndOutputSignatureBlob(code: *const u8, len: usize, out: *mut *mut Unk) -> HResult {
    unsafe { parts(code, len, &[b"ISGN", b"OSGN"], out) }
}

#[no_mangle]
pub unsafe extern "system" fn D3D10GetShaderDebugInfo(code: *const u8, len: usize, out: *mut *mut Unk) -> HResult {
    if code.is_null() || out.is_null() {
        return E_INVALIDARG;
    }
    unsafe { clear(out) };
    match dxbc::part(unsafe { core::slice::from_raw_parts(code, len) }, &[b"SDBG"]) {
        Some((_, p)) => unsafe { blob(p.to_vec(), out) },
        None => DXGI_ERROR_NOT_FOUND,
    }
}

/// The shader model for a device: 4.1 at feature level 10_1.
unsafe fn profile(dev: *mut Unk, names: [&'static CStr; 2]) -> *const u8 {
    if dev.is_null() {
        return core::ptr::null();
    }
    let level = unsafe {
        query(dev, &IID_ID3D10DEVICE1).map_or(0xA000, |one| {
            let l = method::<unsafe extern "system" fn(*mut Unk) -> u32>(one, 100)(one);
            release(one);
            l
        })
    };
    names[(level == 0xA100) as usize].as_ptr() as *const u8
}

#[no_mangle]
pub unsafe extern "system" fn D3D10GetVertexShaderProfile(dev: *mut Unk) -> *const u8 {
    unsafe { profile(dev, [c"vs_4_0", c"vs_4_1"]) }
}

#[no_mangle]
pub unsafe extern "system" fn D3D10GetGeometryShaderProfile(dev: *mut Unk) -> *const u8 {
    unsafe { profile(dev, [c"gs_4_0", c"gs_4_1"]) }
}

#[no_mangle]
pub unsafe extern "system" fn D3D10GetPixelShaderProfile(dev: *mut Unk) -> *const u8 {
    unsafe { profile(dev, [c"ps_4_0", c"ps_4_1"]) }
}
