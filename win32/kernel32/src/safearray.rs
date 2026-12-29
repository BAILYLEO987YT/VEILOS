//! oleaut32's SAFEARRAYs: arrays that know their bounds and their elements'
//! type.

use core::ptr::{null_mut, read_unaligned, write_unaligned};

use crate::toolchain::{count, SysAllocStringByteLen, SysFreeString, SysStringByteLen, VariantClear, VariantCopy};

const E_INVALIDARG: i32 = 0x8007_0057u32 as i32;
const E_OUTOFMEMORY: i32 = 0x8007_000Eu32 as i32;
const E_UNEXPECTED: i32 = 0x8000_FFFFu32 as i32;
const DISP_E_BADINDEX: i32 = 0x8002_000Bu32 as i32;
const DISP_E_ARRAYISLOCKED: i32 = 0x8002_000Du32 as i32;

const FADF_HAVEVARTYPE: u16 = 0x80;
const FADF_BSTR: u16 = 0x100;
const FADF_UNKNOWN: u16 = 0x200;
const FADF_DISPATCH: u16 = 0x400;
const FADF_VARIANT: u16 = 0x800;

#[repr(C)]
#[derive(Clone, Copy)]
pub struct Bound {
    count: u32,
    first: i32,
}

#[repr(C)]
pub struct SafeArray {
    dims: u16,
    features: u16,
    element: u32,
    locks: u32,
    data: *mut u8,
    /// `dims` of them, the last dimension's first.
    bounds: [Bound; 0],
}

/// What's kept before the structure: the elements' type in its last 4 bytes.
const PREFIX: usize = 16;

fn alloc(size: usize) -> *mut u8 {
    crate::mem::HeapAlloc(crate::mem::GetProcessHeap(), 8, size) as *mut u8
}

fn free(p: *mut u8) {
    if !p.is_null() {
        crate::mem::HeapFree(crate::mem::GetProcessHeap(), 0, p as _);
    }
}

/// An element's size, and the features that say how it's let go of.
fn element(kind: u16) -> Option<(u32, u16)> {
    Some(match kind {
        16 | 17 => (1, 0),
        2 | 11 | 18 => (2, 0),
        3 | 4 | 10 | 19 | 22 | 23 => (4, 0),
        5 | 6 | 7 | 20 | 21 => (8, 0),
        8 => (8, FADF_BSTR),
        9 => (8, FADF_DISPATCH),
        13 => (8, FADF_UNKNOWN),
        12 => (24, FADF_VARIANT),
        14 => (16, 0),
        _ => return None,
    })
}

impl SafeArray {
    unsafe fn bounds<'a>(this: *const SafeArray) -> &'a [Bound] {
        unsafe { core::slice::from_raw_parts(&raw const (*this).bounds as *const Bound, (*this).dims as usize) }
    }
    unsafe fn len(this: *const SafeArray) -> usize {
        unsafe { Self::bounds(this) }.iter().map(|b| b.count as usize).product()
    }
    unsafe fn at(this: *const SafeArray, mut indices: *const i32) -> Option<*mut u8> {
        // Given for the first dimension first, which moves fastest.
        let (mut at, mut stride) = (0, 1);
        for b in unsafe { Self::bounds(this) }.iter().rev() {
            let i = unsafe { read_unaligned(indices) } as i64 - b.first as i64;
            if i < 0 || i >= b.count as i64 {
                return None;
            }
            at += i as usize * stride;
            stride *= b.count as usize;
            indices = unsafe { indices.add(1) };
        }
        Some(unsafe { (*this).data.add(at * (*this).element as usize) })
    }
    /// Lets go of an element.
    unsafe fn drop_at(features: u16, p: *mut u8) {
        unsafe {
            if features & FADF_BSTR != 0 {
                SysFreeString(read_unaligned(p as *const *mut u16));
            } else if features & (FADF_UNKNOWN | FADF_DISPATCH) != 0 {
                count(read_unaligned(p as *const *mut _), 2);
            } else if features & FADF_VARIANT != 0 {
                VariantClear(p);
            }
        }
    }
    /// Copies an element over nothing.
    unsafe fn copy_to(features: u16, size: u32, from: *const u8, to: *mut u8) -> i32 {
        unsafe {
            if features & FADF_BSTR != 0 {
                let s = read_unaligned(from as *const *const u16);
                let new = if s.is_null() { null_mut() } else { SysAllocStringByteLen(s as *const u8, SysStringByteLen(s)) };
                if new.is_null() && !s.is_null() {
                    return E_OUTOFMEMORY;
                }
                write_unaligned(to as *mut *mut u16, new);
                return 0;
            }
            if features & FADF_VARIANT != 0 {
                core::ptr::write_bytes(to, 0, size as usize);
                return VariantCopy(to, from);
            }
            core::ptr::copy_nonoverlapping(from, to, size as usize);
            if features & (FADF_UNKNOWN | FADF_DISPATCH) != 0 {
                count(read_unaligned(to as *const *mut _), 1);
            }
        }
        0
    }
}

#[no_mangle]
pub unsafe extern "system" fn SafeArrayCreate(kind: u16, dims: u32, bounds: *const Bound) -> *mut SafeArray {
    let Some((size, features)) = element(kind) else { return null_mut() };
    if dims == 0 || dims > 0xFFFF || bounds.is_null() {
        return null_mut();
    }
    let given = unsafe { core::slice::from_raw_parts(bounds, dims as usize) };
    let Some(bytes) = given.iter().try_fold(size as usize, |n, b| n.checked_mul(b.count as usize)).filter(|&n| n < 1 << 40) else { return null_mut() };
    let block = alloc(PREFIX + core::mem::size_of::<SafeArray>() + 8 * dims as usize);
    let data = alloc(bytes.max(1));
    if block.is_null() || data.is_null() {
        free(block);
        free(data);
        return null_mut();
    }
    unsafe {
        *(block.add(PREFIX - 4) as *mut u32) = kind as u32;
        let a = block.add(PREFIX) as *mut SafeArray;
        *a = SafeArray { dims: dims as u16, features: features | FADF_HAVEVARTYPE, element: size, locks: 0, data, bounds: [] };
        let to = &raw mut (*a).bounds as *mut Bound;
        for (i, b) in given.iter().rev().enumerate() {
            *to.add(i) = *b;
        }
        a
    }
}

#[no_mangle]
pub unsafe extern "system" fn SafeArrayCreateVector(kind: u16, first: i32, count: u32) -> *mut SafeArray {
    unsafe { SafeArrayCreate(kind, 1, &Bound { count, first }) }
}

#[no_mangle]
pub unsafe extern "system" fn SafeArrayDestroy(a: *mut SafeArray) -> i32 {
    if a.is_null() {
        return 0;
    }
    unsafe {
        if (*a).locks != 0 {
            return DISP_E_ARRAYISLOCKED;
        }
        for i in 0..SafeArray::len(a) {
            SafeArray::drop_at((*a).features, (*a).data.add(i * (*a).element as usize));
        }
        free((*a).data);
        free((a as *mut u8).sub(PREFIX));
    }
    0
}

#[no_mangle]
pub unsafe extern "system" fn SafeArrayCopy(a: *const SafeArray, out: *mut *mut SafeArray) -> i32 {
    if out.is_null() {
        return E_INVALIDARG;
    }
    unsafe {
        *out = null_mut();
        if a.is_null() {
            return 0;
        }
        let mut kind = 0;
        let e = SafeArrayGetVartype(a, &mut kind);
        if e != 0 {
            return e;
        }
        let mut bounds: alloc::vec::Vec<Bound> = SafeArray::bounds(a).to_vec();
        bounds.reverse();
        let new = SafeArrayCreate(kind, bounds.len() as u32, bounds.as_ptr());
        if new.is_null() {
            return E_OUTOFMEMORY;
        }
        let size = (*a).element as usize;
        for i in 0..SafeArray::len(a) {
            let e = SafeArray::copy_to((*a).features, (*a).element, (*a).data.add(i * size), (*new).data.add(i * size));
            if e != 0 {
                SafeArrayDestroy(new);
                return e;
            }
        }
        *out = new;
    }
    0
}

#[no_mangle]
pub unsafe extern "system" fn SafeArrayGetVartype(a: *const SafeArray, out: *mut u16) -> i32 {
    if a.is_null() || out.is_null() || unsafe { (*a).features } & FADF_HAVEVARTYPE == 0 {
        return E_INVALIDARG;
    }
    unsafe { *out = *((a as *const u8).sub(4) as *const u32) as u16 };
    0
}

#[no_mangle]
pub unsafe extern "system" fn SafeArrayGetDim(a: *const SafeArray) -> u32 {
    if a.is_null() { 0 } else { unsafe { (*a).dims as u32 } }
}

#[no_mangle]
pub unsafe extern "system" fn SafeArrayGetElemsize(a: *const SafeArray) -> u32 {
    if a.is_null() { 0 } else { unsafe { (*a).element } }
}

/// Dimensions count from 1.
unsafe fn bound(a: *const SafeArray, dim: u32) -> Result<Bound, i32> {
    if a.is_null() {
        return Err(E_INVALIDARG);
    }
    let b = unsafe { SafeArray::bounds(a) };
    (dim as usize).checked_sub(1).and_then(|d| b.iter().rev().nth(d).copied()).ok_or(DISP_E_BADINDEX)
}

#[no_mangle]
pub unsafe extern "system" fn SafeArrayGetLBound(a: *const SafeArray, dim: u32, out: *mut i32) -> i32 {
    match unsafe { bound(a, dim) } {
        Ok(b) if !out.is_null() => {
            unsafe { *out = b.first };
            0
        }
        Ok(_) => E_INVALIDARG,
        Err(e) => e,
    }
}

#[no_mangle]
pub unsafe extern "system" fn SafeArrayGetUBound(a: *const SafeArray, dim: u32, out: *mut i32) -> i32 {
    match unsafe { bound(a, dim) } {
        Ok(b) if !out.is_null() => {
            unsafe { *out = b.first.wrapping_add(b.count as i32).wrapping_sub(1) };
            0
        }
        Ok(_) => E_INVALIDARG,
        Err(e) => e,
    }
}

#[no_mangle]
pub unsafe extern "system" fn SafeArrayLock(a: *mut SafeArray) -> i32 {
    if a.is_null() {
        return E_INVALIDARG;
    }
    unsafe { (*a).locks += 1 };
    0
}

#[no_mangle]
pub unsafe extern "system" fn SafeArrayUnlock(a: *mut SafeArray) -> i32 {
    if a.is_null() {
        return E_INVALIDARG;
    }
    if unsafe { (*a).locks } == 0 {
        return E_UNEXPECTED;
    }
    unsafe { (*a).locks -= 1 };
    0
}

#[no_mangle]
pub unsafe extern "system" fn SafeArrayAccessData(a: *mut SafeArray, out: *mut *mut u8) -> i32 {
    if out.is_null() {
        return E_INVALIDARG;
    }
    let e = unsafe { SafeArrayLock(a) };
    if e == 0 {
        unsafe { *out = (*a).data };
    }
    e
}

#[no_mangle]
pub unsafe extern "system" fn SafeArrayUnaccessData(a: *mut SafeArray) -> i32 {
    unsafe { SafeArrayUnlock(a) }
}

#[no_mangle]
pub unsafe extern "system" fn SafeArrayGetElement(a: *const SafeArray, indices: *const i32, out: *mut u8) -> i32 {
    if a.is_null() || indices.is_null() || out.is_null() {
        return E_INVALIDARG;
    }
    match unsafe { SafeArray::at(a, indices) } {
        Some(p) => unsafe { SafeArray::copy_to((*a).features, (*a).element, p, out) },
        None => DISP_E_BADINDEX,
    }
}

/// `value`: the element, or (strings and objects) the pointer itself.
#[no_mangle]
pub unsafe extern "system" fn SafeArrayPutElement(a: *mut SafeArray, indices: *const i32, value: *const u8) -> i32 {
    if a.is_null() || indices.is_null() {
        return E_INVALIDARG;
    }
    let Some(p) = (unsafe { SafeArray::at(a, indices) }) else { return DISP_E_BADINDEX };
    unsafe {
        let (features, size) = ((*a).features, (*a).element);
        let by_pointer = features & (FADF_BSTR | FADF_UNKNOWN | FADF_DISPATCH) != 0;
        let from = if by_pointer { &raw const value as *const u8 } else { value };
        if from.is_null() {
            return E_INVALIDARG;
        }
        let mut new = [0u8; 24];
        let e = SafeArray::copy_to(features, size, from, new.as_mut_ptr());
        if e == 0 {
            SafeArray::drop_at(features, p);
            core::ptr::copy_nonoverlapping(new.as_ptr(), p, size as usize);
        }
        e
    }
}

/// Where an element is.
#[no_mangle]
pub unsafe extern "system" fn SafeArrayPtrOfIndex(a: *mut SafeArray, indices: *const i32, out: *mut *mut u8) -> i32 {
    if a.is_null() || indices.is_null() || out.is_null() {
        return E_INVALIDARG;
    }
    match unsafe { SafeArray::at(a, indices) } {
        Some(p) => {
            unsafe { *out = p };
            0
        }
        None => DISP_E_BADINDEX,
    }
}
