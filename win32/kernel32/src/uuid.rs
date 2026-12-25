//! rpcrt4.dll's UUIDs. No remote procedure calls: those functions refuse.

use crate::com::{CLSIDFromString, CoCreateGuid};
use crate::util::{wlen, wstr, WBuf};
use crate::Bool;

type Uuid = [u8; 16];

const RPC_S_OK: u32 = 0;
const RPC_S_OUT_OF_MEMORY: u32 = 14;
const RPC_S_INVALID_ARG: u32 = 87;
const RPC_S_INVALID_STRING_UUID: u32 = 1705;

/// A random one, as CoCreateGuid's.
#[no_mangle]
pub unsafe extern "system" fn UuidCreate(out: *mut Uuid) -> u32 {
    if out.is_null() {
        return RPC_S_INVALID_ARG;
    }
    if unsafe { CoCreateGuid(out) } == 0 { RPC_S_OK } else { RPC_S_OUT_OF_MEMORY }
}

#[no_mangle]
pub unsafe extern "system" fn UuidCreateNil(out: *mut Uuid) -> u32 {
    unsafe { *out = [0; 16] };
    RPC_S_OK
}

/// (No UUID is the nil one.)
unsafe fn value(u: *const Uuid) -> Uuid {
    if u.is_null() { [0; 16] } else { unsafe { *u } }
}

#[no_mangle]
pub unsafe extern "system" fn UuidIsNil(u: *const Uuid, status: *mut u32) -> Bool {
    unsafe {
        *status = RPC_S_OK;
        (value(u) == [0; 16]) as Bool
    }
}

#[no_mangle]
pub unsafe extern "system" fn UuidEqual(a: *const Uuid, b: *const Uuid, status: *mut u32) -> Bool {
    unsafe {
        *status = RPC_S_OK;
        (value(a) == value(b)) as Bool
    }
}

/// "xxxxxxxx-xxxx-xxxx-xxxx-xxxxxxxxxxxx", in small letters.
fn text(u: &Uuid) -> [u8; 36] {
    const ORDER: [usize; 16] = [3, 2, 1, 0, 5, 4, 7, 6, 8, 9, 10, 11, 12, 13, 14, 15];
    let mut t = [b'-'; 36];
    let mut at = 0;
    for (i, &b) in ORDER.iter().enumerate() {
        if matches!(i, 4 | 6 | 8 | 10) {
            at += 1;
        }
        for n in [u[b] >> 4, u[b] & 15] {
            t[at] = b"0123456789abcdef"[n as usize];
            at += 1;
        }
    }
    t
}

/// The text in memory of its own, which RpcStringFree gives back.
unsafe fn hand_out<C: Copy>(u: *const Uuid, out: *mut *mut C, wide: impl Fn(u8) -> C) -> u32 {
    if out.is_null() {
        return RPC_S_INVALID_ARG;
    }
    unsafe {
        let p = crate::util::alloc(37 * core::mem::size_of::<C>()) as *mut C;
        *out = p;
        if p.is_null() {
            return RPC_S_OUT_OF_MEMORY;
        }
        for (i, c) in text(&value(u)).into_iter().chain([0]).enumerate() {
            *p.add(i) = wide(c);
        }
    }
    RPC_S_OK
}

#[no_mangle]
pub unsafe extern "system" fn UuidToStringW(u: *const Uuid, out: *mut *mut u16) -> u32 {
    unsafe { hand_out(u, out, |c| c as u16) }
}

#[no_mangle]
pub unsafe extern "system" fn UuidToStringA(u: *const Uuid, out: *mut *mut u8) -> u32 {
    unsafe { hand_out(u, out, |c| c) }
}

#[no_mangle]
pub unsafe extern "system" fn RpcStringFreeW(text: *mut *mut u16) -> u32 {
    unsafe {
        if text.is_null() {
            return RPC_S_INVALID_ARG;
        }
        if !(*text).is_null() {
            crate::util::free(core::mem::replace(&mut *text, core::ptr::null_mut()) as *mut u8);
        }
    }
    RPC_S_OK
}

#[no_mangle]
pub unsafe extern "system" fn RpcStringFreeA(text: *mut *mut u8) -> u32 {
    unsafe { RpcStringFreeW(text as *mut *mut u16) }
}

/// Without braces; no text is the nil UUID.
#[no_mangle]
pub unsafe extern "system" fn UuidFromStringW(s: *const u16, out: *mut Uuid) -> u32 {
    if out.is_null() {
        return RPC_S_INVALID_ARG;
    }
    if s.is_null() {
        return unsafe { UuidCreateNil(out) };
    }
    if unsafe { wlen(s) } != 36 {
        return RPC_S_INVALID_STRING_UUID;
    }
    let mut braced = WBuf::new();
    braced.push(b'{' as u16);
    braced.extend(unsafe { wstr(s) });
    braced.push(b'}' as u16);
    let mut u = [0; 16];
    if unsafe { CLSIDFromString(braced.as_ptr(), &mut u) } != 0 {
        return RPC_S_INVALID_STRING_UUID;
    }
    unsafe { *out = u };
    RPC_S_OK
}

#[no_mangle]
pub unsafe extern "system" fn UuidFromStringA(s: *const u8, out: *mut Uuid) -> u32 {
    let wide = unsafe { crate::util::widen(s) };
    unsafe { UuidFromStringW(if s.is_null() { core::ptr::null() } else { wide.as_ptr() }, out) }
}
