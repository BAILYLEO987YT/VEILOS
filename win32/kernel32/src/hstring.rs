//! Windows Runtime strings (HSTRING), laid out as Windows does: C++/WinRT
//! makes and reads them itself, without calling these.

use core::sync::atomic::{AtomicI32, Ordering};

use crate::Bool;

type HResult = i32;

const S_OK: HResult = 0;
const E_POINTER: HResult = 0x8000_4003u32 as i32;
const E_INVALIDARG: HResult = 0x8007_0057u32 as i32;
const E_OUTOFMEMORY: HResult = 0x8007_000Eu32 as i32;
const E_STRING_NOT_NULL_TERMINATED: HResult = 0x8000_0017u32 as i32;

/// What an HSTRING points to (HSTRING_HEADER). The empty string is no HSTRING.
#[repr(C)]
struct Header {
    flags: u32,
    len: u32,
    _spare: [u32; 2],
    text: *const u16,
}
/// The text is someone else's, and the header on their stack.
const REFERENCE: u32 = 1;

/// One of its own: a block of the process's heap, given back by whoever lets
/// go of it last. The text, with a NUL, follows.
#[repr(C)]
struct Owned {
    header: Header,
    count: AtomicI32,
    text: [u16; 0],
}
const TEXT: usize = core::mem::offset_of!(Owned, text);

fn header(h: usize) -> Option<&'static Header> {
    unsafe { (h as *const Header).as_ref() }
}

fn units(h: usize) -> &'static [u16] {
    match header(h) {
        Some(s) if s.len != 0 => unsafe { core::slice::from_raw_parts(s.text, s.len as usize) },
        _ => &[],
    }
}

/// A new one from `parts` together.
fn make(parts: &[&[u16]], out: *mut usize) -> HResult {
    if out.is_null() {
        return E_INVALIDARG;
    }
    unsafe { *out = 0 };
    let len: usize = parts.iter().map(|p| p.len()).sum();
    if len == 0 {
        return S_OK;
    }
    if len > (i32::MAX as usize - TEXT) / 2 - 1 {
        return E_OUTOFMEMORY;
    }
    let p = crate::util::alloc(TEXT + (len + 1) * 2);
    if p.is_null() {
        return E_OUTOFMEMORY;
    }
    unsafe {
        let text = p.add(TEXT) as *mut u16;
        let mut at = text;
        for part in parts {
            core::ptr::copy_nonoverlapping(part.as_ptr(), at, part.len());
            at = at.add(part.len());
        }
        *at = 0;
        (p as *mut Owned).write(Owned { header: Header { flags: 0, len: len as u32, _spare: [0; 2], text }, count: AtomicI32::new(1), text: [] });
        *out = p as usize;
    }
    S_OK
}

#[no_mangle]
pub unsafe extern "system" fn WindowsCreateString(s: *const u16, len: u32, out: *mut usize) -> HResult {
    if s.is_null() && len != 0 {
        return if out.is_null() { E_INVALIDARG } else { E_POINTER };
    }
    make(&[if len == 0 { &[] } else { unsafe { core::slice::from_raw_parts(s, len as usize) } }], out)
}

/// `head` is the caller's, and the string itself: nothing to delete.
#[no_mangle]
pub unsafe extern "system" fn WindowsCreateStringReference(s: *const u16, len: u32, head: *mut u8, out: *mut usize) -> HResult {
    if out.is_null() || head.is_null() {
        return E_INVALIDARG;
    }
    unsafe {
        *out = 0;
        if s.is_null() {
            return if len == 0 { S_OK } else { E_POINTER };
        }
        if *s.add(len as usize) != 0 {
            return E_STRING_NOT_NULL_TERMINATED;
        }
        if len != 0 {
            (head as *mut Header).write(Header { flags: REFERENCE, len, _spare: [0; 2], text: s });
            *out = head as usize;
        }
    }
    S_OK
}

#[no_mangle]
pub unsafe extern "system" fn WindowsDeleteString(h: usize) -> HResult {
    if header(h).is_some_and(|s| s.flags & REFERENCE == 0) {
        let last = unsafe { &(*(h as *const Owned)).count }.fetch_sub(1, Ordering::AcqRel) == 1;
        if last {
            crate::util::free(h as *mut u8);
        }
    }
    S_OK
}

/// The same string held once more, or a copy of a reference's.
#[no_mangle]
pub unsafe extern "system" fn WindowsDuplicateString(h: usize, out: *mut usize) -> HResult {
    if out.is_null() {
        return E_INVALIDARG;
    }
    match header(h) {
        Some(s) if s.flags & REFERENCE == 0 => unsafe {
            (*(h as *const Owned)).count.fetch_add(1, Ordering::Relaxed);
            *out = h;
            S_OK
        },
        _ => make(&[units(h)], out),
    }
}

#[no_mangle]
pub unsafe extern "system" fn WindowsConcatString(a: usize, b: usize, out: *mut usize) -> HResult {
    make(&[units(a), units(b)], out)
}

#[no_mangle]
pub unsafe extern "system" fn WindowsGetStringRawBuffer(h: usize, len: *mut u32) -> *const u16 {
    static EMPTY: u16 = 0;
    if !len.is_null() {
        unsafe { *len = WindowsGetStringLen(h) };
    }
    header(h).map_or(&raw const EMPTY, |s| s.text)
}

#[no_mangle]
pub extern "system" fn WindowsGetStringLen(h: usize) -> u32 {
    header(h).map_or(0, |s| s.len)
}

#[no_mangle]
pub extern "system" fn WindowsIsStringEmpty(h: usize) -> Bool {
    units(h).is_empty() as Bool
}

#[no_mangle]
pub unsafe extern "system" fn WindowsStringHasEmbeddedNull(h: usize, out: *mut Bool) -> HResult {
    if out.is_null() {
        return E_INVALIDARG;
    }
    unsafe { *out = units(h).contains(&0) as Bool };
    S_OK
}

/// -1, 0 or 1, by the characters' numbers.
#[no_mangle]
pub unsafe extern "system" fn WindowsCompareStringOrdinal(a: usize, b: usize, out: *mut i32) -> HResult {
    if out.is_null() {
        return E_INVALIDARG;
    }
    unsafe { *out = units(a).cmp(units(b)) as i32 };
    S_OK
}
