//! File mappings: sections (NtCreateSection), of a file or of memory. The
//! kernel keeps one set of pages for a file (nt/file.rs), so every view of
//! it, in any process, and every read and write agree.

use crate::{Bool, Handle, INVALID_HANDLE_VALUE};
use nt_abi::status;

#[link(name = "ntdll", kind = "raw-dylib")]
unsafe extern "system" {
    pub(crate) fn NtCreateSection(out: *mut Handle, access: u32, attrs: *const u8, size: *const i64, protect: u32, alloc: u32, file: Handle) -> i32;
    fn NtOpenSection(out: *mut Handle, access: u32, attrs: *const u8) -> i32;
    fn NtMapViewOfSection(section: Handle, process: Handle, base: *mut usize, zero_bits: usize, commit: usize, offset: *const i64, size: *mut usize, inherit: u32, alloc: u32, protect: u32) -> i32;
    fn NtFlushVirtualMemory(process: Handle, base: *mut usize, size: *mut usize, iosb: *mut nt_abi::IoStatusBlock) -> i32;
    fn NtUnmapViewOfSection(process: Handle, base: usize) -> i32;
    fn NtMapViewOfSectionEx(section: Handle, process: Handle, base: *mut usize, offset: *const i64, size: *mut usize, kind: u32, protect: u32, params: *const u8, count: u32) -> i32;
    fn NtUnmapViewOfSectionEx(process: Handle, base: usize, flags: u32) -> i32;
}

const SECTION_ALL_ACCESS: u32 = 0x000F_001F;
const SECTION_MAP_READ: u32 = 4;
const SECTION_MAP_EXECUTE: u32 = 8;
const FILE_MAP_COPY: u32 = 1;
const FILE_MAP_EXECUTE: u32 = 0x20;
pub const OBJ_OPENIF: u32 = 0x80;
const STATUS_OBJECT_NAME_EXISTS: i32 = 0x4000_0000;

/// OBJECT_ATTRIBUTES naming `name` (a Win32 name; the kernel reads Global\
/// and Local\ itself), with the UNICODE_STRING it points at.
pub struct Attrs {
    us: [u64; 2],
    oa: [u64; 6],
}

impl Attrs {
    /// `name` may be null; `sa` is a SECURITY_ATTRIBUTES, or null.
    pub fn new(name: *const u16, flags: u32, sa: usize) -> Self {
        let n = if name.is_null() { 0 } else { unsafe { crate::util::wlen(name) } };
        let descriptor = if sa == 0 { 0 } else { unsafe { *((sa + 8) as *const u64) } };
        Self { us: [((n * 2) as u64) | ((n * 2 + 2) as u64) << 16, name as u64], oa: [48, 0, 0, flags as u64, descriptor, 0] }
    }

    pub fn ptr(&mut self) -> *const u8 {
        self.oa[2] = if self.us[1] == 0 { 0 } else { self.us.as_ptr() as u64 };
        self.oa.as_ptr() as *const u8
    }
}

const PAGE_READONLY: u32 = 0x02;
const PAGE_READWRITE: u32 = 0x04;
const PAGE_WRITECOPY: u32 = 0x08;
const FILE_MAP_WRITE: u32 = 0x0002;
const SEC_COMMIT: u32 = 0x0800_0000;

#[no_mangle]
pub unsafe extern "system" fn CreateFileMappingW(file: Handle, sa: usize, protect: u32, hi: u32, lo: u32, name: *const u16) -> Handle {
    let size = ((hi as u64) << 32 | lo as u64) as i64;
    let file = if file == INVALID_HANDLE_VALUE { 0 } else { file };
    if file == 0 && size == 0 {
        crate::SetLastError(87); // ERROR_INVALID_PARAMETER
        return 0;
    }
    let mut attrs = Attrs::new(name, OBJ_OPENIF, sa);
    // SEC_* flags come with the protection.
    let kind = match protect & 0xFF00_0000 {
        0 => SEC_COMMIT,
        k => k,
    };
    let mut h: Handle = 0;
    let s = unsafe { NtCreateSection(&mut h, SECTION_ALL_ACCESS, attrs.ptr(), &size, protect & 0xFF, kind, file) };
    if !status::is_success(s) {
        crate::fail(s);
        return 0;
    }
    crate::SetLastError(if s == STATUS_OBJECT_NAME_EXISTS { 183 } else { 0 }); // ERROR_ALREADY_EXISTS
    h
}

#[no_mangle]
pub unsafe extern "system" fn CreateFileMappingA(file: Handle, sa: usize, protect: u32, hi: u32, lo: u32, name: *const u8) -> Handle {
    if name.is_null() {
        return unsafe { CreateFileMappingW(file, sa, protect, hi, lo, core::ptr::null()) };
    }
    let w = unsafe { crate::util::widen(name) };
    unsafe { CreateFileMappingW(file, sa, protect, hi, lo, w.as_ptr()) }
}

#[no_mangle]
pub unsafe extern "system" fn OpenFileMappingW(access: u32, _inherit: Bool, name: *const u16) -> Handle {
    if name.is_null() {
        crate::SetLastError(87);
        return 0;
    }
    let mut attrs = Attrs::new(name, 0, 0);
    // The FILE_MAP_* bits are the SECTION_* ones, but for these two.
    let access = match access {
        FILE_MAP_COPY => SECTION_MAP_READ,
        a if a & FILE_MAP_EXECUTE != 0 => a & !FILE_MAP_EXECUTE | SECTION_MAP_EXECUTE,
        a => a,
    };
    let mut h: Handle = 0;
    let s = unsafe { NtOpenSection(&mut h, access, attrs.ptr()) };
    if !status::is_success(s) {
        crate::fail(s);
        return 0;
    }
    h
}

#[no_mangle]
pub unsafe extern "system" fn OpenFileMappingA(access: u32, inherit: Bool, name: *const u8) -> Handle {
    if name.is_null() {
        crate::SetLastError(87);
        return 0;
    }
    let w = unsafe { crate::util::widen(name) };
    unsafe { OpenFileMappingW(access, inherit, w.as_ptr()) }
}

#[no_mangle]
pub unsafe extern "system" fn MapViewOfFileEx(h: Handle, access: u32, hi: u32, lo: u32, bytes: usize, at: usize) -> usize {
    let mut protect = if access & FILE_MAP_COPY != 0 && access & FILE_MAP_WRITE == 0 {
        PAGE_WRITECOPY
    } else if access & FILE_MAP_WRITE != 0 {
        PAGE_READWRITE
    } else {
        PAGE_READONLY
    };
    if access & FILE_MAP_EXECUTE != 0 {
        protect <<= 4; // the PAGE_EXECUTE_* of each
    }
    let (mut base, mut size) = (at, bytes);
    let offset = ((hi as u64) << 32 | lo as u64) as i64;
    let s = unsafe { NtMapViewOfSection(h, u64::MAX, &mut base, 0, 0, &offset, &mut size, 1, 0, protect) };
    if status::is_success(s) { base } else { no_view(s) }
}

#[no_mangle]
pub unsafe extern "system" fn MapViewOfFile(h: Handle, access: u32, hi: u32, lo: u32, bytes: usize) -> usize {
    unsafe { MapViewOfFileEx(h, access, hi, lo, bytes, 0) }
}

#[no_mangle]
pub extern "system" fn FlushViewOfFile(addr: usize, bytes: usize) -> Bool {
    let (mut base, mut size) = (addr, bytes);
    let mut iosb = nt_abi::IoStatusBlock::default();
    crate::check(unsafe { NtFlushVirtualMemory(u64::MAX, &mut base, &mut size, &mut iosb) })
}

#[no_mangle]
pub extern "system" fn UnmapViewOfFile(addr: usize) -> Bool {
    if unsafe { NtUnmapViewOfSection(u64::MAX, addr) } == 0 {
        return 1;
    }
    crate::SetLastError(487); // ERROR_INVALID_ADDRESS
    0
}

/// What was asked of a view that couldn't be: the error, and 0.
fn no_view(s: i32) -> usize {
    if s == status::SECTION_PROTECTION {
        crate::SetLastError(5); // ERROR_ACCESS_DENIED: a mapping that doesn't allow it
    } else {
        crate::fail(s);
    }
    0
}

/// MapViewOfFile3(mapping, process, base, offset, size, type, protection,
/// parameters, count): a view with a PAGE_* protection, in any process, and in
/// place of a placeholder (MEM_REPLACE_PLACEHOLDER) or where the parameters
/// say.
#[no_mangle]
pub unsafe extern "system" fn MapViewOfFile3(mapping: Handle, process: Handle, at: usize, offset: u64, bytes: usize, kind: u32, protect: u32, params: *const u8, count: u32) -> usize {
    let process = if process == 0 { nt_abi::CURRENT_PROCESS } else { process };
    let (mut base, mut size, offset) = (at, bytes, offset as i64);
    let s = unsafe { NtMapViewOfSectionEx(mapping, process, &mut base, &offset, &mut size, kind, protect, params, count) };
    if status::is_success(s) { base } else { no_view(s) }
}

/// MapViewOfFile2 is this one, in the SDK's headers. There's one node, so
/// which is preferred says nothing.
#[no_mangle]
pub unsafe extern "system" fn MapViewOfFileNuma2(mapping: Handle, process: Handle, offset: u64, at: usize, bytes: usize, kind: u32, protect: u32, _node: u32) -> usize {
    unsafe { MapViewOfFile3(mapping, process, at, offset, bytes, kind, protect, core::ptr::null(), 0) }
}

fn unmap(process: Handle, addr: usize, flags: u32) -> Bool {
    match unsafe { NtUnmapViewOfSectionEx(process, addr, flags) } {
        0 => 1,
        s @ (status::INVALID_PARAMETER | status::INVALID_HANDLE | status::ACCESS_DENIED) => {
            crate::fail(s);
            0
        }
        _ => {
            crate::SetLastError(487); // ERROR_INVALID_ADDRESS
            0
        }
    }
}

/// With MEM_PRESERVE_PLACEHOLDER a placeholder is left where the view was.
#[no_mangle]
pub extern "system" fn UnmapViewOfFile2(process: Handle, addr: usize, flags: u32) -> Bool {
    unmap(process, addr, flags)
}

#[no_mangle]
pub extern "system" fn UnmapViewOfFileEx(addr: usize, flags: u32) -> Bool {
    unmap(nt_abi::CURRENT_PROCESS, addr, flags)
}
