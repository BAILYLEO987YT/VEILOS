//! Job objects, over the kernel's (src/nt/job.rs).

use nt_abi::{status, NtStatus};

use crate::mapping::{Attrs, OBJ_OPENIF};
use crate::{check, fail, Bool, Handle};

#[link(name = "ntdll", kind = "raw-dylib")]
unsafe extern "system" {
    fn NtCreateJobObject(job: *mut Handle, access: u32, attrs: *const u8) -> NtStatus;
    fn NtOpenJobObject(job: *mut Handle, access: u32, attrs: *const u8) -> NtStatus;
    fn NtAssignProcessToJobObject(job: Handle, process: Handle) -> NtStatus;
    fn NtSetInformationJobObject(job: Handle, class: u32, info: *const u8, len: u32) -> NtStatus;
    fn NtQueryInformationJobObject(job: Handle, class: u32, info: *mut u8, len: u32, ret: *mut u32) -> NtStatus;
    fn NtTerminateJobObject(job: Handle, code: u32) -> NtStatus;
    fn NtIsProcessInJob(process: Handle, job: Handle) -> NtStatus;
}

const ALL_ACCESS: u32 = 0x001F_003F;

#[no_mangle]
pub unsafe extern "system" fn CreateJobObjectW(sa: usize, name: *const u16) -> Handle {
    // SECURITY_ATTRIBUTES: length, descriptor, bInheritHandle (OBJ_INHERIT).
    let inherit = if sa != 0 && unsafe { *((sa + 16) as *const u32) } != 0 { 2 } else { 0 };
    let mut attrs = Attrs::new(name, OBJ_OPENIF | inherit, sa);
    let mut h: Handle = 0;
    let s = unsafe { NtCreateJobObject(&mut h, ALL_ACCESS, attrs.ptr()) };
    if !status::is_success(s) {
        fail(s);
        return 0;
    }
    crate::SetLastError(if s == status::OBJECT_NAME_EXISTS { 183 } else { 0 }); // ERROR_ALREADY_EXISTS
    h
}

#[no_mangle]
pub unsafe extern "system" fn CreateJobObjectA(sa: usize, name: *const u8) -> Handle {
    if name.is_null() {
        return unsafe { CreateJobObjectW(sa, core::ptr::null()) };
    }
    let w = unsafe { crate::util::widen(name) };
    unsafe { CreateJobObjectW(sa, w.as_ptr()) }
}

#[no_mangle]
pub unsafe extern "system" fn OpenJobObjectW(access: u32, inherit: Bool, name: *const u16) -> Handle {
    if name.is_null() {
        fail(status::INVALID_PARAMETER);
        return 0;
    }
    let mut attrs = Attrs::new(name, if inherit != 0 { 2 } else { 0 }, 0); // OBJ_INHERIT
    let mut h: Handle = 0;
    let s = unsafe { NtOpenJobObject(&mut h, access, attrs.ptr()) };
    if !status::is_success(s) {
        fail(s);
        return 0;
    }
    h
}

#[no_mangle]
pub unsafe extern "system" fn OpenJobObjectA(access: u32, inherit: Bool, name: *const u8) -> Handle {
    if name.is_null() {
        return unsafe { OpenJobObjectW(access, inherit, core::ptr::null()) };
    }
    let w = unsafe { crate::util::widen(name) };
    unsafe { OpenJobObjectW(access, inherit, w.as_ptr()) }
}

#[no_mangle]
pub extern "system" fn AssignProcessToJobObject(job: Handle, process: Handle) -> Bool {
    check(unsafe { NtAssignProcessToJobObject(job, process) })
}

#[no_mangle]
pub extern "system" fn TerminateJobObject(job: Handle, code: u32) -> Bool {
    check(unsafe { NtTerminateJobObject(job, code) })
}

#[no_mangle]
pub unsafe extern "system" fn SetInformationJobObject(job: Handle, class: u32, info: *const u8, size: u32) -> Bool {
    check(unsafe { NtSetInformationJobObject(job, class, info, size) })
}

/// A list of processes that didn't all fit is ERROR_MORE_DATA.
#[no_mangle]
pub unsafe extern "system" fn QueryInformationJobObject(job: Handle, class: u32, info: *mut u8, size: u32, needed: *mut u32) -> Bool {
    check(unsafe { NtQueryInformationJobObject(job, class, info, size, needed) })
}

#[no_mangle]
pub unsafe extern "system" fn IsProcessInJob(process: Handle, job: Handle, result: *mut Bool) -> Bool {
    let s = unsafe { NtIsProcessInJob(process, job) };
    if !status::is_success(s) {
        return fail(s);
    }
    unsafe { *result = (s == status::PROCESS_IN_JOB) as Bool };
    1
}
