//! What VEILOS's sound DLLs share: COM objects (`com`), the kernel's sound
//! streams (`stream`), sample formats and their conversion (`fmt`), decibels
//! (`math`), a lock, and a thread that makes the programs' callbacks
//! (`dispatch`). Linked into winmm, audioses, mmdevapi and dsound, each with
//! its own copy; the including DLL brings the allocator (`win32/dllrt.rs`).

#![no_std]

extern crate alloc;

pub mod com;
pub mod dispatch;
pub mod fmt;
pub mod lock;
pub mod math;
pub mod stream;
pub mod sys;

pub type Handle = u64;
pub type Bool = i32;
pub type HResult = i32;

/// An HRESULT from its usual hexadecimal form.
pub const fn hr(v: u32) -> HResult {
    v as i32
}

pub const S_OK: HResult = 0;
pub const S_FALSE: HResult = 1;
pub const E_NOTIMPL: HResult = hr(0x8000_4001);
pub const E_NOINTERFACE: HResult = hr(0x8000_4002);
pub const E_POINTER: HResult = hr(0x8000_4003);
pub const E_FAIL: HResult = hr(0x8000_4005);
pub const E_ACCESSDENIED: HResult = hr(0x8007_0005);
pub const E_OUTOFMEMORY: HResult = hr(0x8007_000E);
pub const E_INVALIDARG: HResult = hr(0x8007_0057);
/// HRESULT_FROM_WIN32(ERROR_NOT_FOUND).
pub const E_NOTFOUND: HResult = hr(0x8007_0490);
pub const CLASS_E_NOAGGREGATION: HResult = hr(0x8004_0110);
pub const CLASS_E_CLASSNOTAVAILABLE: HResult = hr(0x8004_0111);

/// The one playback endpoint's name, as winmm gives it too.
pub const DEVICE_NAME: &str = "Speakers (VEILOS HD Audio)";
/// Its endpoint GUID: the last part of its MMDevice id, and what dsound
/// calls it. VEILOS's own, the same on every machine (there is one device).
pub const ENDPOINT_GUID: com::Guid = com::Guid(0x5645_494c, 0x4f53, 0x4155, [0x84, 0x49, 0x4f, 0x4f, 0x55, 0x54, 0x00, 0x01]);

/// A NUL-terminated UTF-16 string as a slice (without the NUL); empty for a
/// null pointer.
///
/// # Safety
/// `p` is null or points to a NUL-terminated string that outlives the slice.
pub unsafe fn wstr<'a>(p: *const u16) -> &'a [u16] {
    if p.is_null() {
        return &[];
    }
    let mut n = 0;
    while unsafe { *p.add(n) } != 0 {
        n += 1;
    }
    unsafe { core::slice::from_raw_parts(p, n) }
}

/// ASCII as UTF-16, no NUL.
pub fn utf16(s: &str) -> alloc::vec::Vec<u16> {
    s.encode_utf16().collect()
}

/// "{0.0.0.00000000}.{endpoint GUID}": the playback endpoint's MMDevice id.
pub fn endpoint_id() -> alloc::vec::Vec<u16> {
    let mut v = utf16("{0.0.0.00000000}.");
    v.extend_from_slice(&ENDPOINT_GUID.text());
    v
}

/// A copy in CoTaskMemAlloc's memory, with a NUL. Null when out of memory.
pub fn task_str(s: &[u16]) -> *mut u16 {
    let p = unsafe { sys::CoTaskMemAlloc((s.len() + 1) * 2) } as *mut u16;
    if !p.is_null() {
        unsafe {
            core::ptr::copy_nonoverlapping(s.as_ptr(), p, s.len());
            *p.add(s.len()) = 0;
        }
    }
    p
}

/// Hand out a string through `out` as `task_str` copies it.
///
/// # Safety
/// `out` is null or writable.
pub unsafe fn out_str(out: *mut *mut u16, s: &[u16]) -> HResult {
    if out.is_null() {
        return E_POINTER;
    }
    let p = task_str(s);
    unsafe { *out = p };
    if p.is_null() { E_OUTOFMEMORY } else { S_OK }
}
