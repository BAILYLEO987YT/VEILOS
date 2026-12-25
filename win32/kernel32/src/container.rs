//! AppContainers (userenv and KernelBase forward here): what a container's
//! called, and tokens for one. What they hold a program to is the kernel's
//! (src/security/token.rs).

use alloc::vec::Vec;
use core::ptr::{null, read_unaligned};

use nt_abi::NtStatus;

use crate::util::wstr;
use crate::{check, Bool, Handle};

#[link(name = "ntdll", kind = "raw-dylib")]
unsafe extern "system" {
    fn NtOpenProcessToken(process: Handle, access: u32, token: *mut Handle) -> NtStatus;
    fn NtCreateLowBoxToken(out: *mut Handle, token: Handle, access: u32, attributes: *const u8, package: *const u8, count: u32, capabilities: *const u8, handles: u32, list: *const Handle) -> NtStatus;
}

const E_INVALIDARG: i32 = 0x8007_0057u32 as i32;
const E_OUTOFMEMORY: i32 = 0x8007_000Eu32 as i32;
const MAXIMUM_ALLOWED: u32 = 0x200_0000;

/// SECURITY_CAPABILITIES.
#[repr(C)]
struct Capabilities {
    package: *const u8,
    capabilities: *const u8,
    count: u32,
    reserved: u32,
}

/// DeriveAppContainerSidFromAppContainerName(name, sid*): S-1-15-2 and the
/// first seven numbers of the SHA-256 of the name in lower case. There needn't
/// be such a container. FreeSid frees it.
#[no_mangle]
pub unsafe extern "system" fn DeriveAppContainerSidFromAppContainerName(name: *const u16, out: *mut *mut u8) -> i32 {
    if name.is_null() || out.is_null() {
        return E_INVALIDARG;
    }
    let name = unsafe { wstr(name) };
    if name.is_empty() || name.len() > 64 {
        return E_INVALIDARG;
    }
    let lower: Vec<u8> = name.iter().map(|&c| if (b'A' as u16..=b'Z' as u16).contains(&c) { c + 32 } else { c }).flat_map(u16::to_le_bytes).collect();
    let hash = crate::crypt::sha256(&lower);
    let sid = crate::mem::LocalAlloc(0, 40);
    if sid.is_null() {
        return E_OUTOFMEMORY;
    }
    unsafe {
        core::ptr::copy_nonoverlapping([1u8, 8, 0, 0, 0, 0, 0, 15, 2, 0, 0, 0].as_ptr(), sid, 12);
        core::ptr::copy_nonoverlapping(hash.as_ptr(), sid.add(12), 28);
        *out = sid;
    }
    0
}

/// Where Windows keeps which containers the user has: a key for each, by its
/// SID.
const MAPPINGS: &str = "Software\\Classes\\Local Settings\\Software\\Microsoft\\Windows\\CurrentVersion\\AppContainer\\Mappings\\";
const HKCU: Handle = 0xFFFF_FFFF_8000_0001;
const ALREADY_EXISTS: u32 = 183;

/// The registry's key for a container; None: no SID.
unsafe fn mapping(sid: *const u8) -> Option<Vec<u16>> {
    let mut text: *mut u16 = core::ptr::null_mut();
    if sid.is_null() || unsafe { crate::support::ConvertSidToStringSidW(sid, &mut text) } == 0 {
        return None;
    }
    let key = MAPPINGS.encode_utf16().chain(unsafe { wstr(text) }.iter().copied()).chain([0]).collect();
    crate::mem::LocalFree(text as *mut u8);
    Some(key)
}

fn hresult(e: u32) -> i32 {
    if e == 0 { 0 } else { (0x8007_0000 | e & 0xFFFF) as i32 }
}

/// AppContainerRegisterSid(sid, name, display_name): the user has a container
/// of this name, for programs that show them. Having one already is said, and
/// no harm.
#[no_mangle]
pub unsafe extern "system" fn AppContainerRegisterSid(sid: *const u8, name: *const u16, display: *const u16) -> i32 {
    const REG_SZ: u32 = 1;
    const OPENED: u32 = 2;
    let (Some(path), false) = (unsafe { mapping(sid) }, name.is_null()) else { return E_INVALIDARG };
    let (mut key, mut how) = (0, 0u32);
    let e = unsafe { crate::registry::RegCreateKeyExW(HKCU, path.as_ptr(), 0, 0, 0, 0x2_0006, 0, &mut key, &mut how) };
    if e != 0 {
        return hresult(e);
    }
    let mut e = if how == OPENED { ALREADY_EXISTS } else { 0 };
    for (value, text) in [("Moniker\0", name), ("DisplayName\0", if display.is_null() { name } else { display })] {
        if e != 0 {
            break;
        }
        let value: Vec<u16> = value.encode_utf16().collect();
        let size = (unsafe { wstr(text) }.len() as u32 + 1) * 2;
        e = unsafe { crate::registry::RegSetValueExW(key, value.as_ptr(), 0, REG_SZ, text as *const u8, size) };
    }
    crate::registry::RegCloseKey(key);
    hresult(e)
}

#[no_mangle]
pub unsafe extern "system" fn AppContainerUnregisterSid(sid: *const u8) -> i32 {
    match unsafe { mapping(sid) } {
        Some(path) => hresult(unsafe { crate::registry::RegDeleteTreeW(HKCU, path.as_ptr()) }),
        None => E_INVALIDARG,
    }
}

/// `token` (0: this process's) for the container `what` (SECURITY_CAPABILITIES)
/// says.
pub(crate) unsafe fn boxed(token: Handle, what: *const u8, out: *mut Handle) -> NtStatus {
    const TOKEN_DUPLICATE: u32 = 2;
    if token == 0 {
        let mut own = 0;
        let s = unsafe { NtOpenProcessToken(crate::CURRENT_PROCESS, TOKEN_DUPLICATE, &mut own) };
        if s != 0 {
            return s;
        }
        let s = unsafe { boxed(own, what, out) };
        unsafe { crate::NtClose(own) };
        return s;
    }
    let c = unsafe { read_unaligned(what as *const Capabilities) };
    unsafe { NtCreateLowBoxToken(out, token, MAXIMUM_ALLOWED, null(), c.package, c.count, c.capabilities, 0, null()) }
}

/// CreateAppContainerToken(token, SECURITY_CAPABILITIES*, out*).
#[no_mangle]
pub unsafe extern "system" fn CreateAppContainerToken(token: Handle, what: *const u8, out: *mut Handle) -> Bool {
    if what.is_null() || out.is_null() {
        crate::SetLastError(87); // ERROR_INVALID_PARAMETER
        return 0;
    }
    check(unsafe { boxed(token, what, out) })
}
