//! Access tokens (advapi32 forwards here): restricted ones, impersonation, and
//! asking what a token may do. The tokens are the kernel's
//! (src/security/token.rs), which also holds programs to them.

use alloc::vec::Vec;
use core::ptr::{null, null_mut, read_unaligned};

use nt_abi::NtStatus;

use crate::support::{sid_len, GetTokenInformation, IsValidSid, OpenProcessToken};
use crate::{check, Bool, Handle};

const ERROR_INVALID_PARAMETER: u32 = 87;
const ERROR_INVALID_SID: u32 = 1337;

const TOKEN_DUPLICATE: u32 = 2;
const TOKEN_IMPERSONATE: u32 = 4;
const TOKEN_QUERY: u32 = 8;
const TOKEN_USER: u32 = 1;
const TOKEN_GROUPS: u32 = 2;
const TOKEN_TYPE: u32 = 8;
const TOKEN_RESTRICTED_SIDS: u32 = 11;
const SE_GROUP_ENABLED: u32 = 4;
const SE_GROUP_USE_FOR_DENY_ONLY: u32 = 0x10;
/// GetCurrentThreadEffectiveToken.
const EFFECTIVE: Handle = -6i64 as Handle;

#[link(name = "ntdll", kind = "raw-dylib")]
unsafe extern "system" {
    fn NtFilterToken(token: Handle, flags: u32, disable: *const u64, delete: *const u32, restrict: *const u64, out: *mut Handle) -> NtStatus;
    fn NtDuplicateToken(token: Handle, access: u32, attributes: *const u64, effective_only: u8, kind: u32, out: *mut Handle) -> NtStatus;
    fn NtOpenThreadToken(thread: Handle, access: u32, as_self: u8, out: *mut Handle) -> NtStatus;
    fn NtSetInformationToken(token: Handle, class: u32, info: *const u8, len: u32) -> NtStatus;
    fn NtSetInformationThread(thread: Handle, class: u32, info: *const u8, len: u32) -> NtStatus;
    fn NtAccessCheck(sd: *const u8, token: Handle, wanted: u32, mapping: *const u8, privileges: *mut u8, length: *mut u32, granted: *mut u32, answer: *mut NtStatus) -> NtStatus;
    fn RtlNtStatusToDosError(s: NtStatus) -> u32;
}

fn error(e: u32) -> Bool {
    crate::SetLastError(e);
    0
}

/// A TOKEN_GROUPS of `n` SID_AND_ATTRIBUTES: the count, then the same.
unsafe fn groups(n: u32, list: *const u64) -> Vec<u64> {
    let mut v = Vec::with_capacity(1 + n as usize * 2);
    v.push(n as u64);
    v.extend((0..n as usize * 2).map(|i| unsafe { read_unaligned(list.add(i)) }));
    v
}

#[no_mangle]
pub unsafe extern "system" fn CreateRestrictedToken(token: Handle, flags: u32, disable_count: u32, disable: *const u64, delete_count: u32, delete: *const u32, restrict_count: u32, restrict: *const u64, out: *mut Handle) -> Bool {
    if out.is_null() || [(disable_count, disable.is_null()), (delete_count, delete.is_null()), (restrict_count, restrict.is_null())].iter().any(|&(n, none)| n > 1024 || n != 0 && none) {
        return error(ERROR_INVALID_PARAMETER);
    }
    unsafe {
        let (disable, restrict) = (groups(disable_count, disable), groups(restrict_count, restrict));
        // TOKEN_PRIVILEGES: the count, then a LUID and attributes for each.
        let mut privileges = Vec::with_capacity(1 + delete_count as usize * 3);
        privileges.push(delete_count);
        privileges.extend((0..delete_count as usize * 3).map(|i| read_unaligned(delete.add(i))));
        check(NtFilterToken(token, flags, disable.as_ptr(), privileges.as_ptr(), restrict.as_ptr(), out))
    }
}

/// Whether CreateRestrictedToken gave it restricting SIDs.
#[no_mangle]
pub unsafe extern "system" fn IsTokenRestricted(token: Handle) -> Bool {
    let Some(b) = (unsafe { information(token, TOKEN_RESTRICTED_SIDS) }) else { return 0 };
    crate::SetLastError(0);
    (b[0] as u32 != 0) as Bool
}

#[no_mangle]
pub unsafe extern "system" fn DuplicateTokenEx(token: Handle, access: u32, attributes: *const u8, level: u32, kind: u32, out: *mut Handle) -> Bool {
    if out.is_null() {
        return error(ERROR_INVALID_PARAMETER);
    }
    // SECURITY_ATTRIBUTES' bInheritHandle; SECURITY_QUALITY_OF_SERVICE.
    let inherit = !attributes.is_null() && unsafe { read_unaligned(attributes.add(16) as *const u32) } != 0;
    let service = [12u32, level, 0];
    let object = [48u64, 0, 0, if inherit { 2 } else { 0 }, 0, service.as_ptr() as u64];
    check(unsafe { NtDuplicateToken(token, access, object.as_ptr(), 0, kind, out) })
}

#[no_mangle]
pub unsafe extern "system" fn DuplicateToken(token: Handle, level: u32, out: *mut Handle) -> Bool {
    unsafe { DuplicateTokenEx(token, TOKEN_IMPERSONATE | TOKEN_QUERY, null(), level, 2, out) }
}

#[no_mangle]
pub unsafe extern "system" fn OpenThreadToken(thread: Handle, access: u32, as_self: Bool, out: *mut Handle) -> Bool {
    if out.is_null() {
        return error(ERROR_INVALID_PARAMETER);
    }
    check(unsafe { NtOpenThreadToken(thread, access, as_self as u8, out) })
}

#[no_mangle]
pub unsafe extern "system" fn SetTokenInformation(token: Handle, class: u32, info: *const u8, len: u32) -> Bool {
    check(unsafe { NtSetInformationToken(token, class, info, len) })
}

/// SetThreadToken(thread* (NULL: this one), token (NULL: stop)).
#[no_mangle]
pub unsafe extern "system" fn SetThreadToken(thread: *const Handle, token: Handle) -> Bool {
    let thread = if thread.is_null() { crate::GetCurrentThread() } else { unsafe { *thread } };
    check(unsafe { NtSetInformationThread(thread, nt_abi::token::THREAD_IMPERSONATION, &token as *const Handle as *const u8, 8) })
}

#[no_mangle]
pub unsafe extern "system" fn RevertToSelf() -> Bool {
    unsafe { SetThreadToken(null(), 0) }
}

#[no_mangle]
pub unsafe extern "system" fn ImpersonateLoggedOnUser(token: Handle) -> Bool {
    let (mut kind, mut n) = (0u32, 0u32);
    unsafe {
        if GetTokenInformation(token, TOKEN_TYPE, &mut kind as *mut u32 as *mut u8, 4, &mut n) == 0 {
            return 0;
        }
        // A primary token: one to impersonate with, made from it.
        let mut own = 0;
        if kind == 1 && DuplicateToken(token, 2, &mut own) == 0 {
            return 0;
        }
        let r = SetThreadToken(null(), if kind == 1 { own } else { token });
        if own != 0 {
            let e = crate::GetLastError();
            crate::CloseHandle(own);
            crate::SetLastError(e);
        }
        r
    }
}

#[no_mangle]
pub unsafe extern "system" fn ImpersonateSelf(level: u32) -> Bool {
    let (mut own, mut copy) = (0, 0);
    unsafe {
        if OpenProcessToken(crate::CURRENT_PROCESS, TOKEN_DUPLICATE, &mut own) == 0 {
            return 0;
        }
        let made = DuplicateToken(own, level, &mut copy);
        crate::CloseHandle(own);
        if made == 0 {
            return 0;
        }
        let r = SetThreadToken(null(), copy);
        crate::CloseHandle(copy);
        r
    }
}

/// GetTokenInformation into memory of its own.
unsafe fn information(token: Handle, class: u32) -> Option<Vec<u64>> {
    let mut n = 0u32;
    unsafe { GetTokenInformation(token, class, null_mut(), 0, &mut n) };
    if n == 0 {
        return None;
    }
    let mut v = alloc::vec![0u64; (n as usize).div_ceil(8)];
    (unsafe { GetTokenInformation(token, class, v.as_mut_ptr() as *mut u8, n, &mut n) } != 0).then_some(v)
}

/// Whether an access list naming `sid` would let `token` (NULL: the thread's
/// or the process's) in.
#[no_mangle]
pub unsafe extern "system" fn CheckTokenMembership(token: Handle, sid: *const u8, member: *mut Bool) -> Bool {
    if member.is_null() {
        return error(ERROR_INVALID_PARAMETER);
    }
    if sid.is_null() || unsafe { IsValidSid(sid) } == 0 {
        return error(ERROR_INVALID_SID);
    }
    let token = if token == 0 { EFFECTIVE } else { token };
    let same = |p: u64| unsafe {
        let (n, p) = (sid_len(sid), p as *const u8);
        n == sid_len(p) && core::slice::from_raw_parts(sid, n) == core::slice::from_raw_parts(p, n)
    };
    let (user, groups, restricted) = unsafe { (information(token, TOKEN_USER), information(token, TOKEN_GROUPS), information(token, TOKEN_RESTRICTED_SIDS)) };
    let (Some(user), Some(groups), Some(restricted)) = (user, groups, restricted) else { return 0 };
    // A TOKEN_GROUPS's SIDs and attributes.
    let list = |g: &Vec<u64>| (0..g[0] as u32 as usize).map(|i| (g[1 + i * 2], g[2 + i * 2] as u32)).collect::<Vec<_>>();
    let is = user[1] as u32 & SE_GROUP_USE_FOR_DENY_ONLY == 0 && same(user[0])
        || list(&groups).iter().any(|&(s, how)| how & SE_GROUP_ENABLED != 0 && how & SE_GROUP_USE_FOR_DENY_ONLY == 0 && same(s));
    let past = restricted[0] as u32 == 0 || list(&restricted).iter().any(|&(s, _)| same(s));
    unsafe { *member = (is && past) as Bool };
    1
}

/// Whether `token` (one to impersonate with) may do `wanted` to something with
/// this descriptor. FALSE is a failure to ask; the answer is in `allowed`.
#[no_mangle]
pub unsafe extern "system" fn AccessCheck(sd: *const u8, token: Handle, wanted: u32, mapping: *const u8, privileges: *mut u8, length: *mut u32, granted: *mut u32, allowed: *mut Bool) -> Bool {
    let mut answer = 0;
    let s = unsafe { NtAccessCheck(sd, token, wanted, mapping, privileges, length, granted, &mut answer) };
    if check(s) == 0 {
        return 0;
    }
    unsafe {
        *allowed = (answer == 0) as Bool;
        if answer != 0 {
            crate::SetLastError(RtlNtStatusToDosError(answer));
        }
    }
    1
}
