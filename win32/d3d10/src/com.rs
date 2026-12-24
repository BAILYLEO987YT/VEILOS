//! Calling COM objects through their vtables, and ID3D10Blob.

use alloc::boxed::Box;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicU32, Ordering};

pub type HResult = i32;

pub const S_OK: HResult = 0;
pub const E_NOTIMPL: HResult = 0x8000_4001u32 as i32;
pub const E_NOINTERFACE: HResult = 0x8000_4002u32 as i32;
pub const E_FAIL: HResult = 0x8000_4005u32 as i32;
pub const E_INVALIDARG: HResult = 0x8007_0057u32 as i32;
pub const DXGI_ERROR_NOT_FOUND: HResult = 0x887A_0002u32 as i32;
/// D3DERR_INVALIDCALL, the effect framework's for calls it can't take.
pub const D3DERR_INVALIDCALL: HResult = 0x8876_086Cu32 as i32;

#[repr(C)]
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Guid(pub u32, pub u16, pub u16, pub [u8; 8]);

pub const IID_IUNKNOWN: Guid = Guid(0, 0, 0, [0xC0, 0, 0, 0, 0, 0, 0, 0x46]);
pub const IID_ID3D10DEVICE1: Guid = Guid(0x9b7e_4c8f, 0x342c, 0x4106, [0xa1, 0x9f, 0x4f, 0x27, 0x04, 0xf6, 0x89, 0xf0]);
pub const IID_ID3D10BLOB: Guid = Guid(0x8ba5_fb08, 0x5195, 0x40e2, [0xac, 0x58, 0x0d, 0x98, 0x9c, 0x3a, 0x01, 0x02]);

/// Some COM object.
#[repr(C)]
pub struct Unk(*const *const ());

pub const NULL: *mut Unk = core::ptr::null_mut();

/// Method `i` of `o`, as the function type `T`.
pub unsafe fn method<T: Copy>(o: *mut Unk, i: usize) -> T {
    unsafe { core::mem::transmute_copy(&*(*o).0.add(i)) }
}

pub unsafe fn add_ref(o: *mut Unk) {
    if !o.is_null() {
        unsafe { method::<unsafe extern "system" fn(*mut Unk) -> u32>(o, 1)(o) };
    }
}

pub unsafe fn release(o: *mut Unk) {
    if !o.is_null() {
        unsafe { method::<unsafe extern "system" fn(*mut Unk) -> u32>(o, 2)(o) };
    }
}

pub unsafe fn query(o: *mut Unk, iid: &Guid) -> Option<*mut Unk> {
    let mut out = NULL;
    let r = unsafe { method::<unsafe extern "system" fn(*mut Unk, *const Guid, *mut *mut Unk) -> i32>(o, 0)(o, iid, &mut out) };
    (r >= 0 && !out.is_null()).then_some(out)
}

/// `slot` holds `new` from now on (with a reference of its own).
pub unsafe fn hold(slot: &mut *mut Unk, new: *mut Unk) {
    unsafe {
        add_ref(new);
        release(core::mem::replace(slot, new));
    }
}

/// `o` with a reference through `out`.
pub unsafe fn give(out: *mut *mut Unk, o: *mut Unk) -> HResult {
    if out.is_null() {
        return E_INVALIDARG;
    }
    unsafe {
        add_ref(o);
        *out = o;
    }
    S_OK
}

/// A vtable.
#[repr(C)]
pub struct Vtbl<const N: usize>(pub [*const (); N]);
unsafe impl<const N: usize> Sync for Vtbl<N> {}

/// The bytes of a NUL-terminated string (none for null).
pub unsafe fn cstr<'a>(p: *const u8) -> &'a [u8] {
    if p.is_null() {
        return &[];
    }
    unsafe { core::ffi::CStr::from_ptr(p as *const core::ffi::c_char) }.to_bytes()
}

// -----| ID3D10Blob |-----

#[repr(C)]
struct Blob {
    vtbl: *const *const (),
    refs: AtomicU32,
    data: Vec<u8>,
}

static BLOB: Vtbl<5> = Vtbl([
    Blob_QueryInterface as *const (),
    Blob_AddRef as *const (),
    Blob_Release as *const (),
    Blob_GetBufferPointer as *const (),
    Blob_GetBufferSize as *const (),
]);

/// `data` as a blob, through `out`.
pub unsafe fn blob(data: Vec<u8>, out: *mut *mut Unk) -> HResult {
    if out.is_null() {
        return E_INVALIDARG;
    }
    let b = Box::new(Blob { vtbl: BLOB.0.as_ptr(), refs: AtomicU32::new(1), data });
    unsafe { *out = Box::into_raw(b) as *mut Unk };
    S_OK
}

unsafe extern "system" fn Blob_QueryInterface(this: *mut Blob, iid: *const Guid, out: *mut *mut Blob) -> HResult {
    if iid.is_null() || out.is_null() {
        return E_INVALIDARG;
    }
    let ok = matches!(unsafe { *iid }, i if i == IID_IUNKNOWN || i == IID_ID3D10BLOB);
    unsafe {
        *out = if ok { this } else { core::ptr::null_mut() };
        if ok {
            Blob_AddRef(this);
        }
    }
    if ok { S_OK } else { E_NOINTERFACE }
}

unsafe extern "system" fn Blob_AddRef(this: *mut Blob) -> u32 {
    unsafe { &*this }.refs.fetch_add(1, Ordering::AcqRel) + 1
}

unsafe extern "system" fn Blob_Release(this: *mut Blob) -> u32 {
    let n = unsafe { &*this }.refs.fetch_sub(1, Ordering::AcqRel) - 1;
    if n == 0 {
        drop(unsafe { Box::from_raw(this) });
    }
    n
}

unsafe extern "system" fn Blob_GetBufferPointer(this: *mut Blob) -> *const u8 {
    unsafe { &*this }.data.as_ptr()
}

unsafe extern "system" fn Blob_GetBufferSize(this: *mut Blob) -> usize {
    unsafe { &*this }.data.len()
}

#[no_mangle]
pub unsafe extern "system" fn D3D10CreateBlob(size: usize, out: *mut *mut Unk) -> HResult {
    unsafe { blob(alloc::vec![0; size], out) }
}
