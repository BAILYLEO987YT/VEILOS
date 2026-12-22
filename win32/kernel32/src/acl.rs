//! Security descriptors and access lists (advapi32 forwards here): made, read
//! and changed for real, in Windows' layouts.
//!
//! What's set on a window station or desktop is kept by the kernel and given
//! back, but nothing checks an access list yet (BROWSER_DESIGN.md, B6). Files
//! and other objects keep none: setting one there fails and says so.

use alloc::vec::Vec;
use core::ptr::{null, null_mut, read_unaligned, write_unaligned};

use nt_abi::{winsta, NtStatus};

use crate::support::{sid_len, user_descriptor, IsValidSid};
use crate::{check, Bool, Handle};

const ERROR_NOT_ENOUGH_MEMORY: u32 = 8;
const ERROR_NOT_SUPPORTED: u32 = 50;
const ERROR_INVALID_PARAMETER: u32 = 87;
const ERROR_INSUFFICIENT_BUFFER: u32 = 122;
const ERROR_PRIVILEGE_NOT_HELD: u32 = 1314;
const ERROR_NONE_MAPPED: u32 = 1332;
const ERROR_ALLOTTED_SPACE_EXCEEDED: u32 = 1344;
const ERROR_INVALID_ACL: u32 = 1336;
const ERROR_INVALID_SID: u32 = 1337;

const SE_WINDOW_OBJECT: u32 = 7;

#[link(name = "ntdll", kind = "raw-dylib")]
unsafe extern "system" {
    fn VeilWinsta(op: u64, a: u64, b: u64, c: u64, d: u64, e: u64) -> u32;
    fn RtlCreateSecurityDescriptor(sd: *mut u8, revision: u32) -> NtStatus;
    fn RtlSetOwnerSecurityDescriptor(sd: *mut u8, owner: *const u8, defaulted: u8) -> NtStatus;
    fn RtlSetGroupSecurityDescriptor(sd: *mut u8, group: *const u8, defaulted: u8) -> NtStatus;
    fn RtlSetDaclSecurityDescriptor(sd: *mut u8, present: u8, dacl: *const u8, defaulted: u8) -> NtStatus;
    fn RtlSetSaclSecurityDescriptor(sd: *mut u8, present: u8, sacl: *const u8, defaulted: u8) -> NtStatus;
    fn RtlGetOwnerSecurityDescriptor(sd: *const u8, owner: *mut *mut u8, defaulted: *mut u8) -> NtStatus;
    fn RtlGetGroupSecurityDescriptor(sd: *const u8, group: *mut *mut u8, defaulted: *mut u8) -> NtStatus;
    fn RtlGetDaclSecurityDescriptor(sd: *const u8, present: *mut u8, dacl: *mut *mut u8, defaulted: *mut u8) -> NtStatus;
    fn RtlGetSaclSecurityDescriptor(sd: *const u8, present: *mut u8, sacl: *mut *mut u8, defaulted: *mut u8) -> NtStatus;
    fn RtlGetControlSecurityDescriptor(sd: *const u8, control: *mut u16, revision: *mut u32) -> NtStatus;
    fn RtlAbsoluteToSelfRelativeSD(abs: *const u8, rel: *mut u8, len: *mut u32) -> NtStatus;
}

fn error(e: u32) -> Bool {
    crate::SetLastError(e);
    0
}

unsafe fn put<T>(p: *mut T, v: T) {
    if !p.is_null() {
        unsafe { write_unaligned(p, v) };
    }
}

// -----| security descriptors |-----

#[no_mangle]
pub unsafe extern "system" fn InitializeSecurityDescriptor(sd: *mut u8, rev: u32) -> Bool {
    if sd.is_null() {
        return error(ERROR_INVALID_PARAMETER);
    }
    check(unsafe { RtlCreateSecurityDescriptor(sd, rev) })
}

#[no_mangle]
pub unsafe extern "system" fn IsValidSecurityDescriptor(sd: *const u8) -> Bool {
    if sd.is_null() || unsafe { *sd } != 1 {
        return 0;
    }
    let p = unsafe { parts(sd) };
    let sid = |s: *const u8| s.is_null() || unsafe { IsValidSid(s) } != 0;
    let acl = |a: Option<*const u8>| a.is_none_or(|a| a.is_null() || unsafe { aces(a) }.is_some());
    (sid(p.owner) && sid(p.group) && acl(p.sacl) && acl(p.dacl)) as Bool
}

#[no_mangle]
pub unsafe extern "system" fn GetSecurityDescriptorControl(sd: *const u8, control: *mut u16, rev: *mut u32) -> Bool {
    if sd.is_null() || control.is_null() || rev.is_null() {
        return error(ERROR_INVALID_PARAMETER);
    }
    check(unsafe { RtlGetControlSecurityDescriptor(sd, control, rev) })
}

macro_rules! sid_field {
    ($get:ident = $rtl_get:ident, $set:ident = $rtl_set:ident) => {
        #[no_mangle]
        pub unsafe extern "system" fn $get(sd: *const u8, sid: *mut *mut u8, defaulted: *mut Bool) -> Bool {
            if sd.is_null() {
                return error(ERROR_INVALID_PARAMETER);
            }
            let (mut p, mut d) = (null_mut(), 0u8);
            unsafe {
                let s = $rtl_get(sd, &mut p, &mut d);
                put(sid, p);
                put(defaulted, d as Bool);
                check(s)
            }
        }

        #[no_mangle]
        pub unsafe extern "system" fn $set(sd: *mut u8, sid: *const u8, defaulted: Bool) -> Bool {
            if sd.is_null() {
                return error(ERROR_INVALID_PARAMETER);
            }
            check(unsafe { $rtl_set(sd, sid, (defaulted != 0) as u8) })
        }
    };
}

sid_field!(GetSecurityDescriptorOwner = RtlGetOwnerSecurityDescriptor, SetSecurityDescriptorOwner = RtlSetOwnerSecurityDescriptor);
sid_field!(GetSecurityDescriptorGroup = RtlGetGroupSecurityDescriptor, SetSecurityDescriptorGroup = RtlSetGroupSecurityDescriptor);

macro_rules! acl_field {
    ($get:ident = $rtl_get:ident, $set:ident = $rtl_set:ident) => {
        /// With no list present, only `present` is written.
        #[no_mangle]
        pub unsafe extern "system" fn $get(sd: *const u8, present: *mut Bool, acl: *mut *mut u8, defaulted: *mut Bool) -> Bool {
            if sd.is_null() {
                return error(ERROR_INVALID_PARAMETER);
            }
            let (mut there, mut p, mut d) = (0u8, null_mut(), 0u8);
            unsafe {
                let s = $rtl_get(sd, &mut there, &mut p, &mut d);
                put(present, there as Bool);
                if there != 0 {
                    put(acl, p);
                    put(defaulted, d as Bool);
                }
                check(s)
            }
        }

        #[no_mangle]
        pub unsafe extern "system" fn $set(sd: *mut u8, present: Bool, acl: *const u8, defaulted: Bool) -> Bool {
            if sd.is_null() {
                return error(ERROR_INVALID_PARAMETER);
            }
            check(unsafe { $rtl_set(sd, (present != 0) as u8, acl, (defaulted != 0) as u8) })
        }
    };
}

acl_field!(GetSecurityDescriptorDacl = RtlGetDaclSecurityDescriptor, SetSecurityDescriptorDacl = RtlSetDaclSecurityDescriptor);
acl_field!(GetSecurityDescriptorSacl = RtlGetSaclSecurityDescriptor, SetSecurityDescriptorSacl = RtlSetSaclSecurityDescriptor);

/// What a descriptor points at. A list that isn't there is None; one that is
/// may be NULL (everyone may do anything).
struct Parts {
    owner: *const u8,
    group: *const u8,
    sacl: Option<*const u8>,
    dacl: Option<*const u8>,
}

unsafe fn parts(sd: *const u8) -> Parts {
    let (mut owner, mut group, mut sacl, mut dacl) = (null_mut(), null_mut(), null_mut(), null_mut());
    let (mut d, mut s_there, mut d_there) = (0u8, 0u8, 0u8);
    unsafe {
        RtlGetOwnerSecurityDescriptor(sd, &mut owner, &mut d);
        RtlGetGroupSecurityDescriptor(sd, &mut group, &mut d);
        RtlGetSaclSecurityDescriptor(sd, &mut s_there, &mut sacl, &mut d);
        RtlGetDaclSecurityDescriptor(sd, &mut d_there, &mut dacl, &mut d);
    }
    Parts { owner, group, sacl: (s_there != 0).then_some(sacl as *const u8), dacl: (d_there != 0).then_some(dacl as *const u8) }
}

// -----| access lists |-----
//
// ACL: revision, 0, size u16, ACE count u16, 0u16; then the ACEs, each a type,
// flags and size u16, and for the kinds used here a mask and a SID.

const ACCESS_ALLOWED: u8 = 0;
const ACCESS_DENIED: u8 = 1;
const MANDATORY_LABEL: u8 = 0x11;
const INHERITED_ACE: u8 = 0x10;

/// The ACEs, if the list holds together: each one's bytes.
unsafe fn aces<'a>(acl: *const u8) -> Option<Vec<&'a [u8]>> {
    unsafe {
        let size = read_unaligned(acl.add(2) as *const u16) as usize;
        if !(2..=4).contains(&*acl) || size < 8 {
            return None;
        }
        let mut list = Vec::new();
        let mut at = 8;
        for _ in 0..read_unaligned(acl.add(4) as *const u16) {
            if at + 4 > size {
                return None;
            }
            let n = read_unaligned(acl.add(at + 2) as *const u16) as usize;
            if n < 4 || at + n > size {
                return None;
            }
            list.push(core::slice::from_raw_parts(acl.add(at), n));
            at += n;
        }
        Some(list)
    }
}

fn ace(kind: u8, flags: u8, mask: u32, sid: &[u8]) -> Vec<u8> {
    let mut a = Vec::with_capacity(8 + sid.len());
    a.extend_from_slice(&[kind, flags]);
    a.extend_from_slice(&(8 + sid.len() as u16).to_le_bytes());
    a.extend_from_slice(&mask.to_le_bytes());
    a.extend_from_slice(sid);
    a
}

#[no_mangle]
pub unsafe extern "system" fn InitializeAcl(acl: *mut u8, len: u32, rev: u32) -> Bool {
    if acl.is_null() || !(2..=4).contains(&rev) || len > 0xFFFF {
        return error(ERROR_INVALID_PARAMETER);
    }
    if len < 8 {
        return error(ERROR_INSUFFICIENT_BUFFER);
    }
    unsafe {
        core::ptr::write_bytes(acl, 0, 8);
        *acl = rev as u8;
        write_unaligned(acl.add(2) as *mut u16, len as u16);
    }
    1
}

#[no_mangle]
pub unsafe extern "system" fn IsValidAcl(acl: *const u8) -> Bool {
    (!acl.is_null() && unsafe { aces(acl) }.is_some()) as Bool
}

/// `class` 1: the revision. 2: the ACE count, bytes used and bytes free.
#[no_mangle]
pub unsafe extern "system" fn GetAclInformation(acl: *const u8, out: *mut u32, len: u32, class: u32) -> Bool {
    if acl.is_null() || out.is_null() {
        return error(ERROR_INVALID_PARAMETER);
    }
    let Some(list) = (unsafe { aces(acl) }) else { return error(ERROR_INVALID_ACL) };
    let used = 8 + list.iter().map(|a| a.len()).sum::<usize>() as u32;
    let size = unsafe { read_unaligned(acl.add(2) as *const u16) } as u32;
    let all = [list.len() as u32, used, size - used];
    let revision = [unsafe { *acl } as u32];
    let info: &[u32] = match class {
        1 => &revision,
        2 => &all,
        _ => return error(ERROR_INVALID_PARAMETER),
    };
    if (len as usize) < info.len() * 4 {
        return error(ERROR_INSUFFICIENT_BUFFER);
    }
    unsafe { core::ptr::copy_nonoverlapping(info.as_ptr(), out, info.len()) };
    1
}

#[no_mangle]
pub unsafe extern "system" fn GetAce(acl: *const u8, index: u32, out: *mut *const u8) -> Bool {
    if acl.is_null() || out.is_null() {
        return error(ERROR_INVALID_PARAMETER);
    }
    let Some(list) = (unsafe { aces(acl) }) else { return error(ERROR_INVALID_ACL) };
    match list.get(index as usize) {
        Some(a) => {
            unsafe { *out = a.as_ptr() };
            1
        }
        None => error(ERROR_INVALID_PARAMETER),
    }
}

/// A mandatory label: `policy` is what lower integrity levels may not do.
#[no_mangle]
pub unsafe extern "system" fn AddMandatoryAce(acl: *mut u8, _rev: u32, flags: u32, policy: u32, label: *const u8) -> Bool {
    const LABEL_AUTHORITY: [u8; 6] = [0, 0, 0, 0, 0, 16];
    if acl.is_null() || policy & !7 != 0 {
        return error(ERROR_INVALID_PARAMETER);
    }
    unsafe {
        if IsValidSid(label) == 0 || core::slice::from_raw_parts(label.add(2), 6) != LABEL_AUTHORITY {
            return error(ERROR_INVALID_SID);
        }
        let Some(list) = aces(acl) else { return error(ERROR_INVALID_ACL) };
        let used = 8 + list.iter().map(|a| a.len()).sum::<usize>();
        let new = ace(MANDATORY_LABEL, flags as u8, policy, core::slice::from_raw_parts(label, sid_len(label)));
        if used + new.len() > read_unaligned(acl.add(2) as *const u16) as usize {
            return error(ERROR_ALLOTTED_SPACE_EXCEEDED);
        }
        core::ptr::copy_nonoverlapping(new.as_ptr(), acl.add(used), new.len());
        write_unaligned(acl.add(4) as *mut u16, list.len() as u16 + 1);
    }
    1
}

/// TRUSTEE_W: pMultipleTrustee, MultipleTrusteeOperation, TrusteeForm (0 is
/// a SID), TrusteeType, ptstrName.
#[repr(C)]
pub struct Trustee {
    multiple: usize,
    operation: u32,
    form: u32,
    kind: u32,
    name: *const u8,
}

#[repr(C)]
pub struct ExplicitAccess {
    mask: u32,
    mode: u32,
    inheritance: u32,
    trustee: Trustee,
}

#[no_mangle]
pub unsafe extern "system" fn BuildTrusteeWithSidW(trustee: *mut Trustee, sid: *const u8) {
    if !trustee.is_null() {
        unsafe { *trustee = Trustee { multiple: 0, operation: 0, form: 0, kind: 0, name: sid } };
    }
}

/// SetEntriesInAclW(count, entries, old, new*): a list with the entries made
/// in `old` (NULL: an empty one), for LocalFree. Trustees by SID only: names
/// aren't looked up. In the order Windows keeps: denied, allowed, inherited.
#[no_mangle]
pub unsafe extern "system" fn SetEntriesInAclW(count: u32, entries: *const ExplicitAccess, old: *const u8, new: *mut *mut u8) -> u32 {
    const GRANT: u32 = 1;
    const SET: u32 = 2;
    const DENY: u32 = 3;
    const REVOKE: u32 = 4;
    if new.is_null() || (count != 0 && entries.is_null()) {
        return ERROR_INVALID_PARAMETER;
    }
    let mut revision = 2;
    let mut list: Vec<Vec<u8>> = Vec::new();
    if !old.is_null() {
        let Some(have) = (unsafe { aces(old) }) else { return ERROR_INVALID_ACL };
        revision = unsafe { *old };
        list.extend(have.into_iter().map(|a| a.to_vec()));
    }
    // An entry of the list itself (not inherited) of this kind for this SID.
    let is = |a: &[u8], kind: u8, sid: &[u8]| a[0] == kind && a[1] & INHERITED_ACE == 0 && a.len() >= 8 + sid.len() && a[8..8 + sid.len()] == *sid;
    for i in 0..count as usize {
        let e = unsafe { &*entries.add(i) };
        if e.trustee.form != 0 || e.trustee.multiple != 0 {
            return if e.trustee.form == 1 { ERROR_NONE_MAPPED } else { ERROR_NOT_SUPPORTED };
        }
        if unsafe { IsValidSid(e.trustee.name) } == 0 {
            return ERROR_INVALID_SID;
        }
        let sid = unsafe { core::slice::from_raw_parts(e.trustee.name, sid_len(e.trustee.name)) };
        let flags = e.inheritance as u8 & 0x0F;
        let kind = match e.mode {
            GRANT => ACCESS_ALLOWED,
            DENY => ACCESS_DENIED,
            SET => {
                list.retain(|a| !is(a, ACCESS_ALLOWED, sid) && !is(a, ACCESS_DENIED, sid));
                ACCESS_ALLOWED
            }
            REVOKE => {
                list.retain(|a| !is(a, ACCESS_ALLOWED, sid));
                continue;
            }
            0 => continue,
            _ => return ERROR_NOT_SUPPORTED, // Auditing.
        };
        if let Some(a) = list.iter_mut().find(|a| is(a, kind, sid) && a[1] == flags) {
            let mask = u32::from_le_bytes([a[4], a[5], a[6], a[7]]) | e.mask;
            a[4..8].copy_from_slice(&mask.to_le_bytes());
            continue;
        }
        let at = if kind == ACCESS_DENIED { 0 } else { list.iter().position(|a| a[1] & INHERITED_ACE != 0).unwrap_or(list.len()) };
        list.insert(at, ace(kind, flags, e.mask, sid));
    }
    let size = 8 + list.iter().map(|a| a.len()).sum::<usize>();
    if size > 0xFFFF {
        return ERROR_INVALID_ACL;
    }
    let acl = crate::mem::LocalAlloc(0x40, size);
    if acl.is_null() {
        return ERROR_NOT_ENOUGH_MEMORY;
    }
    unsafe {
        *acl = revision;
        write_unaligned(acl.add(2) as *mut u16, size as u16);
        write_unaligned(acl.add(4) as *mut u16, list.len() as u16);
        let mut at = 8;
        for a in &list {
            core::ptr::copy_nonoverlapping(a.as_ptr(), acl.add(at), a.len());
            at += a.len();
        }
        *new = acl;
    }
    0
}

// -----| on objects |-----

const OWNER: u32 = 1;
const GROUP: u32 = 2;
const DACL: u32 = 4;
const SACL: u32 = 8;
const LABEL: u32 = 0x10;

/// What was set on a window station or desktop, self-relative; empty if
/// nothing was.
fn stored(h: Handle) -> Result<Vec<u8>, u32> {
    let mut data: Vec<u8> = Vec::new();
    loop {
        let mut needed = 0u32;
        let e = unsafe {
            VeilWinsta(winsta::GET_SECURITY, h as u64, data.as_mut_ptr() as u64, data.len() as u64, &mut needed as *mut u32 as u64, 0)
        };
        match e {
            0 => {
                data.truncate(needed as usize);
                return Ok(data);
            }
            ERROR_INSUFFICIENT_BUFFER => data.resize(needed as usize, 0),
            e => return Err(e),
        }
    }
}

/// The owner, group, lists and descriptor of an object by its handle: a file,
/// a kernel object, or a window station or desktop. Where none was set, it's
/// the user's and has no list.
#[no_mangle]
pub unsafe extern "system" fn GetSecurityInfo(h: Handle, kind: u32, info: u32, owner: *mut *const u8, group: *mut *const u8, dacl: *mut *const u8, sacl: *mut *const u8, descriptor: *mut *mut u8) -> u32 {
    const SE_FILE_OBJECT: u32 = 1;
    const SE_KERNEL_OBJECT: u32 = 6;
    let data = match kind {
        SE_WINDOW_OBJECT => match stored(h) {
            Ok(d) => d,
            Err(e) => return e,
        },
        SE_FILE_OBJECT | SE_KERNEL_OBJECT => {
            let mut flags = 0u32;
            let pseudo = h == crate::CURRENT_PROCESS || h == crate::GetCurrentThread();
            if !pseudo && unsafe { crate::process::GetHandleInformation(h, &mut flags) } == 0 {
                return crate::GetLastError();
            }
            Vec::new()
        }
        _ => return ERROR_INVALID_PARAMETER,
    };
    unsafe {
        if data.is_empty() {
            return user_descriptor(owner, group, dacl as *mut usize, sacl as *mut usize, descriptor);
        }
        // Without somewhere to put it, the pointers would be to nothing.
        if descriptor.is_null() {
            return ERROR_INVALID_PARAMETER;
        }
        let sd = crate::mem::LocalAlloc(0, data.len());
        if sd.is_null() {
            return ERROR_NOT_ENOUGH_MEMORY;
        }
        core::ptr::copy_nonoverlapping(data.as_ptr(), sd, data.len());
        let p = parts(sd);
        put(owner, if info & OWNER != 0 { p.owner } else { null() });
        put(group, if info & GROUP != 0 { p.group } else { null() });
        put(dacl, if info & DACL != 0 { p.dacl.unwrap_or(null()) } else { null() });
        put(sacl, if info & (SACL | LABEL) != 0 { p.sacl.unwrap_or(null()) } else { null() });
        *descriptor = sd;
    }
    0
}

/// SetSecurityInfo: the parts `info` names, on a window station or desktop.
/// The one list kept in the SACL is the label: auditing needs a privilege no
/// program has.
#[no_mangle]
pub unsafe extern "system" fn SetSecurityInfo(h: Handle, kind: u32, info: u32, owner: *const u8, group: *const u8, dacl: *const u8, sacl: *const u8) -> u32 {
    if kind != SE_WINDOW_OBJECT {
        return ERROR_NOT_SUPPORTED;
    }
    if info & SACL != 0 {
        return ERROR_PRIVILEGE_NOT_HELD;
    }
    for (bit, sid) in [(OWNER, owner), (GROUP, group)] {
        if info & bit != 0 && unsafe { IsValidSid(sid) } == 0 {
            return ERROR_INVALID_SID;
        }
    }
    for (bit, acl) in [(DACL, dacl), (LABEL, sacl)] {
        if info & bit != 0 && !acl.is_null() && unsafe { IsValidAcl(acl) } == 0 {
            return ERROR_INVALID_ACL;
        }
    }
    let have = match stored(h) {
        Ok(d) => d,
        Err(e) => return e,
    };
    let user = nt_abi::USER_SID.as_ptr();
    let mut p = if have.is_empty() { Parts { owner: user, group: user, sacl: None, dacl: None } } else { unsafe { parts(have.as_ptr()) } };
    if info & OWNER != 0 {
        p.owner = owner;
    }
    if info & GROUP != 0 {
        p.group = group;
    }
    if info & DACL != 0 {
        p.dacl = Some(dacl);
    }
    if info & LABEL != 0 {
        p.sacl = Some(sacl);
    }
    let mut abs = [0u64; 5];
    let abs = abs.as_mut_ptr() as *mut u8;
    unsafe {
        RtlCreateSecurityDescriptor(abs, 1);
        RtlSetOwnerSecurityDescriptor(abs, p.owner, 0);
        RtlSetGroupSecurityDescriptor(abs, p.group, 0);
        RtlSetDaclSecurityDescriptor(abs, p.dacl.is_some() as u8, p.dacl.unwrap_or(null()), 0);
        RtlSetSaclSecurityDescriptor(abs, p.sacl.is_some() as u8, p.sacl.unwrap_or(null()), 0);
        let mut n = 0u32;
        RtlAbsoluteToSelfRelativeSD(abs, null_mut(), &mut n);
        let mut rel = alloc::vec![0u8; n as usize];
        let s = RtlAbsoluteToSelfRelativeSD(abs, rel.as_mut_ptr(), &mut n);
        if check(s) == 0 {
            return crate::GetLastError();
        }
        VeilWinsta(winsta::SET_SECURITY, h as u64, rel.as_ptr() as u64, n as u64, 0, 0)
    }
}

// -----| the registry's cached keys |-----

/// RegDisablePredefinedCache: HKEY_CURRENT_USER is looked up at each use here,
/// so there's no cache to turn off.
#[no_mangle]
pub extern "system" fn RegDisablePredefinedCache() -> u32 {
    0
}
