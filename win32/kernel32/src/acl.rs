//! Security descriptors and access lists (advapi32 forwards here): made, read
//! and changed for real, in Windows' layouts.
//!
//! What's set on a window station or desktop is kept by the kernel, given back,
//! and holds for sandboxed programs (src/security/token.rs). A file's or
//! folder's list holds for every program (src/security/file_acl.rs). Other
//! objects keep none set later: that fails and says so.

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

const SE_FILE_OBJECT: u32 = 1;
const SE_KERNEL_OBJECT: u32 = 6;
const SE_WINDOW_OBJECT: u32 = 7;

#[link(name = "ntdll", kind = "raw-dylib")]
unsafe extern "system" {
    fn VeilWinsta(op: u64, a: u64, b: u64, c: u64, d: u64, e: u64) -> u32;
    fn NtQuerySecurityObject(h: Handle, info: u32, sd: *mut u8, length: u32, needed: *mut u32) -> NtStatus;
    fn NtSetSecurityObject(h: Handle, info: u32, sd: *const u8) -> NtStatus;
    fn RtlNtStatusToDosError(s: NtStatus) -> u32;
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

/// Takes entry `index` out, and closes the gap.
#[no_mangle]
pub unsafe extern "system" fn DeleteAce(acl: *mut u8, index: u32) -> Bool {
    if acl.is_null() {
        return error(ERROR_INVALID_PARAMETER);
    }
    let Some(list) = (unsafe { aces(acl) }) else { return error(ERROR_INVALID_ACL) };
    let Some(gone) = list.get(index as usize) else { return error(ERROR_INVALID_PARAMETER) };
    let (at, size, count) = (gone.as_ptr() as *mut u8, gone.len(), list.len() as u16);
    let after: usize = list[index as usize + 1..].iter().map(|a| a.len()).sum();
    unsafe {
        core::ptr::copy(at.add(size), at, after);
        write_unaligned(acl.add(4) as *mut u16, count - 1);
    }
    1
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
/// in `old` (NULL: an empty one), for LocalFree. Trustees by SID, or by a
/// name `sid_of_name` knows. In the order Windows keeps: denied, allowed, inherited.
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
        let sid = match unsafe { trustee_sid(&e.trustee) } {
            Ok(s) => s,
            Err(e) => return e,
        };
        let sid = &sid[..];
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

/// BuildExplicitAccessWithNameW(entry*, name, mask, mode, inheritance).
#[no_mangle]
pub unsafe extern "system" fn BuildExplicitAccessWithNameW(entry: *mut ExplicitAccess, name: *const u16, mask: u32, mode: u32, inheritance: u32) {
    if !entry.is_null() {
        let trustee = Trustee { multiple: 0, operation: 0, form: 1, kind: 0, name: name as *const u8 };
        unsafe { *entry = ExplicitAccess { mask, mode, inheritance, trustee } };
    }
}

/// BuildSecurityDescriptorW: a self-relative descriptor for LocalFree, from
/// trustees and entries, over what `old` has. Not for auditing.
#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "system" fn BuildSecurityDescriptorW(
    owner: *const Trustee, group: *const Trustee, count: u32, entries: *const ExplicitAccess, audits: u32, _audit: *const ExplicitAccess,
    old: *const u8, size: *mut u32, out: *mut *mut u8,
) -> u32 {
    if size.is_null() || out.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    if audits != 0 {
        return ERROR_NOT_SUPPORTED;
    }
    let (mut o, mut g, mut dacl): (*mut u8, *mut u8, *mut u8) = (core::ptr::null_mut(), core::ptr::null_mut(), core::ptr::null_mut());
    let (mut present, mut defaulted) = (0, 0);
    unsafe {
        if !old.is_null() && (GetSecurityDescriptorOwner(old, &mut o, &mut defaulted) == 0
            || GetSecurityDescriptorGroup(old, &mut g, &mut defaulted) == 0
            || GetSecurityDescriptorDacl(old, &mut present, &mut dacl, &mut defaulted) == 0)
        {
            return ERROR_INVALID_PARAMETER;
        }
        let who = |given: *const Trustee, had: *const u8| match (given.is_null(), had.is_null()) {
            (false, _) => trustee_sid(&*given).map(Some),
            (true, false) => Ok(Some(core::slice::from_raw_parts(had, sid_len(had)).to_vec())),
            (true, true) => Ok(None),
        };
        let (owner, group) = match (who(owner, o), who(group, g)) {
            (Ok(o), Ok(g)) => (o, g),
            (Err(e), _) | (_, Err(e)) => return e,
        };
        let mut made: *mut u8 = core::ptr::null_mut();
        if count != 0 {
            let e = SetEntriesInAclW(count, entries, dacl, &mut made);
            if e != 0 {
                return e;
            }
            (present, dacl) = (1, made);
        }
        // Revision, control, offsets of the owner, group, SACL and DACL.
        let mut sd: Vec<u8> = alloc::vec![0; 20];
        let mut control = 0x8000u16; // Self-relative.
        for (at, sid) in [(4, &owner), (8, &group)] {
            if let Some(s) = sid {
                let here = sd.len() as u32;
                sd[at..at + 4].copy_from_slice(&here.to_le_bytes());
                sd.extend_from_slice(s);
            }
        }
        if present != 0 {
            control |= 4;
            if !dacl.is_null() {
                let here = sd.len() as u32;
                sd[16..20].copy_from_slice(&here.to_le_bytes());
                sd.extend_from_slice(core::slice::from_raw_parts(dacl, read_unaligned(dacl.add(2) as *const u16) as usize));
            }
        }
        crate::mem::LocalFree(made as _);
        sd[0] = 1;
        sd[2..4].copy_from_slice(&control.to_le_bytes());
        match crate::sddl::local(&sd) {
            Some(p) => {
                *out = p;
                *size = sd.len() as u32;
                0
            }
            None => ERROR_NOT_ENOUGH_MEMORY,
        }
    }
}

/// A trustee's SID: given, or by name.
unsafe fn trustee_sid(t: &Trustee) -> Result<Vec<u8>, u32> {
    match t.form {
        _ if t.multiple != 0 => Err(ERROR_NOT_SUPPORTED),
        0 if unsafe { IsValidSid(t.name) } == 0 => Err(ERROR_INVALID_SID),
        0 => Ok(unsafe { core::slice::from_raw_parts(t.name, sid_len(t.name)) }.to_vec()),
        1 => sid_of_name(unsafe { crate::util::wstr(t.name as *const u16) }).ok_or(ERROR_NONE_MAPPED),
        _ => Err(ERROR_NOT_SUPPORTED),
    }
}

/// The groups every Windows has, by name (in English), and this account
/// (CURRENT_USER, or its name). A SID's text is a name for it too.
fn sid_of_name(name: &[u16]) -> Option<Vec<u8>> {
    let name = alloc::string::String::from_utf16(name).ok()?;
    let bare = ["BUILTIN\\", "NT AUTHORITY\\"].iter().find_map(|p| name.get(..p.len()).filter(|s| s.eq_ignore_ascii_case(p)).map(|_| &name[p.len()..])).unwrap_or(&name);
    let mut user = [0u16; 257];
    let mut n = user.len() as u32;
    let own = unsafe { crate::support::GetUserNameW(user.as_mut_ptr(), &mut n) } != 0;
    if bare.eq_ignore_ascii_case("CURRENT_USER") || own && alloc::string::String::from_utf16_lossy(&user[..n as usize - 1]).eq_ignore_ascii_case(bare) {
        return Some(nt_abi::USER_SID.to_vec());
    }
    const NAMES: &[(&str, &str)] = &[
        ("Everyone", "WD"), ("CREATOR OWNER", "CO"), ("CREATOR GROUP", "CG"), ("SYSTEM", "SY"), ("LOCAL SERVICE", "LS"), ("NETWORK SERVICE", "NS"),
        ("Authenticated Users", "AU"), ("INTERACTIVE", "IU"), ("NETWORK", "NU"), ("SERVICE", "SU"), ("ANONYMOUS LOGON", "AN"), ("RESTRICTED", "RC"),
        ("Administrators", "BA"), ("Users", "BU"), ("Guests", "BG"),
    ];
    let known = NAMES.iter().find(|k| k.0.eq_ignore_ascii_case(bare)).map(|k| k.1);
    crate::sddl::sid(known.or(name.starts_with("S-1-").then_some(&name[..]))?.as_bytes()).ok()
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
    let data = match kind {
        SE_WINDOW_OBJECT => match stored(h) {
            Ok(d) => d,
            Err(e) => return e,
        },
        SE_FILE_OBJECT | SE_KERNEL_OBJECT if let Ok(d) = of_file(h, info) => d,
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
        hand_out(&data, info, owner, group, dacl, sacl, descriptor)
    }
}

/// `data`, a self-relative descriptor, for the caller to free, and where the
/// parts `info` names are in it.
unsafe fn hand_out(data: &[u8], info: u32, owner: *mut *const u8, group: *mut *const u8, dacl: *mut *const u8, sacl: *mut *const u8, descriptor: *mut *mut u8) -> u32 {
    unsafe {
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

/// A file's or folder's descriptor, by its handle.
fn of_file(h: Handle, info: u32) -> Result<Vec<u8>, u32> {
    let mut data = alloc::vec![0u8; 512];
    loop {
        let mut needed = 0u32;
        match unsafe { NtQuerySecurityObject(h, info & (OWNER | GROUP | DACL | LABEL), data.as_mut_ptr(), data.len() as u32, &mut needed) } {
            0 => {
                data.truncate(needed as usize);
                return Ok(data);
            }
            nt_abi::status::BUFFER_TOO_SMALL if needed as usize > data.len() => data.resize(needed as usize, 0),
            s => return Err(unsafe { RtlNtStatusToDosError(s) }),
        }
    }
}

const READ_CONTROL: u32 = 0x2_0000;
const WRITE_DAC: u32 = 0x4_0000;
const WRITE_OWNER: u32 = 0x8_0000;

/// The access setting these parts takes.
fn writing(info: u32) -> u32 {
    READ_CONTROL | if info & DACL != 0 { WRITE_DAC } else { 0 } | if info & LABEL != 0 { WRITE_OWNER } else { 0 }
}

const PROTECTED_AND_NOT: u32 = 0xA000_0000;

/// `f` with the file or folder `name` open just for its descriptor: its error.
unsafe fn with_file(name: *const u16, access: u32, f: impl FnOnce(Handle) -> u32) -> u32 {
    if name.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    match crate::file::open_exactly(unsafe { crate::util::wstr(name) }, access) {
        Ok(h) => {
            let e = f(h);
            unsafe { crate::NtClose(h) };
            e
        }
        Err(s) => unsafe { RtlNtStatusToDosError(s) },
    }
}

/// Set a file's access list and label, all of what can be set of its
/// descriptor.
unsafe fn set_file(h: Handle, info: u32, dacl: *const u8, sacl: *const u8) -> u32 {
    if info & !(DACL | LABEL | PROTECTED_AND_NOT) != 0 {
        let line = alloc::format!("[KERNEL32] setting a file's security: parts {info:#x} aren't all kept: refused\0");
        unsafe { crate::process::OutputDebugStringA(line.as_ptr()) };
        return if info & SACL != 0 { ERROR_PRIVILEGE_NOT_HELD } else { ERROR_NOT_SUPPORTED };
    }
    if info & DACL != 0 && !dacl.is_null() && unsafe { IsValidAcl(dacl) } == 0 || info & LABEL != 0 && !sacl.is_null() && unsafe { IsValidAcl(sacl) } == 0 {
        return ERROR_INVALID_ACL;
    }
    let mut abs = [0u64; 5];
    let abs = abs.as_mut_ptr() as *mut u8;
    unsafe {
        RtlCreateSecurityDescriptor(abs, 1);
        if info & DACL != 0 {
            RtlSetDaclSecurityDescriptor(abs, 1, dacl, 0);
        }
        if info & LABEL != 0 {
            RtlSetSaclSecurityDescriptor(abs, 1, sacl, 0);
        }
        match NtSetSecurityObject(h, info, abs) {
            0 => 0,
            s => RtlNtStatusToDosError(s),
        }
    }
}

/// GetNamedSecurityInfoW, of a file or folder. The caller frees `descriptor`
/// with LocalFree; the pointers are into it.
#[no_mangle]
pub unsafe extern "system" fn GetNamedSecurityInfoW(name: *const u16, kind: u32, info: u32, owner: *mut *const u8, group: *mut *const u8, dacl: *mut *const u8, sacl: *mut *const u8, descriptor: *mut *mut u8) -> u32 {
    if kind != SE_FILE_OBJECT {
        return ERROR_INVALID_PARAMETER;
    }
    let mut data = Vec::new();
    let e = unsafe {
        with_file(name, READ_CONTROL, |h| match of_file(h, info) {
            Ok(d) => {
                data = d;
                0
            }
            Err(e) => e,
        })
    };
    if e != 0 { e } else { unsafe { hand_out(&data, info, owner, group, dacl, sacl, descriptor) } }
}

/// SetNamedSecurityInfoW, of a file or folder: its access list.
#[no_mangle]
pub unsafe extern "system" fn SetNamedSecurityInfoW(name: *const u16, kind: u32, info: u32, _owner: *const u8, _group: *const u8, dacl: *const u8, sacl: *const u8) -> u32 {
    if kind != SE_FILE_OBJECT {
        return ERROR_NOT_SUPPORTED;
    }
    unsafe { with_file(name, writing(info), |h| set_file(h, info, dacl, sacl)) }
}

/// GetFileSecurityW(name, information, descriptor*, length, needed*).
#[no_mangle]
pub unsafe extern "system" fn GetFileSecurityW(name: *const u16, info: u32, sd: *mut u8, length: u32, needed: *mut u32) -> Bool {
    let e = unsafe {
        with_file(name, READ_CONTROL, |h| {
            let mut n = 0u32;
            let s = NtQuerySecurityObject(h, info, sd, length, &mut n);
            if !needed.is_null() {
                *needed = n;
            }
            if s == 0 { 0 } else { RtlNtStatusToDosError(s) }
        })
    };
    crate::SetLastError(e);
    (e == 0) as Bool
}

/// SetFileSecurityW(name, information, descriptor*).
#[no_mangle]
pub unsafe extern "system" fn SetFileSecurityW(name: *const u16, info: u32, sd: *const u8) -> Bool {
    let e = unsafe {
        with_file(name, writing(info), |h| match NtSetSecurityObject(h, info, sd) {
            0 => 0,
            s => RtlNtStatusToDosError(s),
        })
    };
    crate::SetLastError(e);
    (e == 0) as Bool
}

/// GetKernelObjectSecurity(object, information, descriptor*, length, needed*):
/// a file's or token's.
#[no_mangle]
pub unsafe extern "system" fn GetKernelObjectSecurity(h: Handle, info: u32, sd: *mut u8, length: u32, needed: *mut u32) -> Bool {
    let mut n = 0u32;
    let s = unsafe { NtQuerySecurityObject(h, info, sd, length, &mut n) };
    if !needed.is_null() {
        unsafe { *needed = n };
    }
    crate::check(s)
}

/// SetKernelObjectSecurity(object, information, descriptor*): the same.
#[no_mangle]
pub unsafe extern "system" fn SetKernelObjectSecurity(h: Handle, info: u32, sd: *const u8) -> Bool {
    crate::check(unsafe { NtSetSecurityObject(h, info, sd) })
}

/// SetSecurityInfo: the parts `info` names, on a window station or desktop.
/// The one list kept in the SACL is the label: auditing needs a privilege no
/// program has.
#[no_mangle]
pub unsafe extern "system" fn SetSecurityInfo(h: Handle, kind: u32, info: u32, owner: *const u8, group: *const u8, dacl: *const u8, sacl: *const u8) -> u32 {
    if kind == SE_FILE_OBJECT || kind == SE_KERNEL_OBJECT {
        // (A token; other kernel objects' can't be changed, and it's said.)
        return unsafe { set_file(h, info, dacl, sacl) };
    }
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
