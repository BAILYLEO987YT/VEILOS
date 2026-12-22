//! File mapping, emulated: a mapping holds its own duplicate of the file
//! handle (or nothing, for memory backed by the paging file) and one buffer
//! with the contents, read once; every view of the mapping is that buffer,
//! so views agree with each other. Writable mappings are written back to
//! the file when a view is flushed or unmapped. (Two processes mapping
//! the same file each get their own copy.)
//!
//! The mapping handle is a kernel event, so CloseHandle and DuplicateHandle
//! work on it; this table says what it maps.
//!
//! Memory backed by the paging file is a real section instead (NtCreateSection):
//! named ones are shared between processes, and views can be placed where the
//! program asks, as the MSYS2/Cygwin runtime's shared regions need.

use core::sync::atomic::{AtomicBool, Ordering};

use crate::{Bool, Handle, INVALID_HANDLE_VALUE};
use nt_abi::status;

#[link(name = "ntdll", kind = "raw-dylib")]
unsafe extern "system" {
    fn NtCreateSection(out: *mut Handle, access: u32, attrs: *const u8, size: *const i64, protect: u32, alloc: u32, file: Handle) -> i32;
    fn NtOpenSection(out: *mut Handle, access: u32, attrs: *const u8) -> i32;
    fn NtMapViewOfSection(section: Handle, process: Handle, base: *mut usize, zero_bits: usize, commit: usize, offset: *const i64, size: *mut usize, inherit: u32, alloc: u32, protect: u32) -> i32;
    fn NtUnmapViewOfSection(process: Handle, base: usize) -> i32;
}

const SECTION_ALL_ACCESS: u32 = 0x000F_001F;
const SECTION_MAP_READ: u32 = 4;
const SECTION_MAP_EXECUTE: u32 = 8;
const FILE_MAP_COPY: u32 = 1;
const FILE_MAP_EXECUTE: u32 = 0x20;
const OBJ_OPENIF: u32 = 0x80;
const STATUS_OBJECT_NAME_EXISTS: i32 = 0x4000_0000;

/// OBJECT_ATTRIBUTES naming `name` (a Win32 name; the kernel reads Global\
/// and Local\ itself), with the UNICODE_STRING it points at.
struct Attrs {
    us: [u64; 2],
    oa: [u64; 6],
}

impl Attrs {
    /// `name` may be null; `sa` is a SECURITY_ATTRIBUTES, or null.
    fn new(name: *const u16, flags: u32, sa: usize) -> Self {
        let n = if name.is_null() { 0 } else { unsafe { crate::util::wlen(name) } };
        let descriptor = if sa == 0 { 0 } else { unsafe { *((sa + 8) as *const u64) } };
        Self { us: [((n * 2) as u64) | ((n * 2 + 2) as u64) << 16, name as u64], oa: [48, 0, 0, flags as u64, descriptor, 0] }
    }

    fn ptr(&mut self) -> *const u8 {
        self.oa[2] = if self.us[1] == 0 { 0 } else { self.us.as_ptr() as u64 };
        self.oa.as_ptr() as *const u8
    }
}

const PAGE_READWRITE: u32 = 0x04;
const PAGE_WRITECOPY: u32 = 0x08;
const PAGE_EXECUTE_READWRITE: u32 = 0x40;
const FILE_MAP_WRITE: u32 = 0x0002;
const ERROR_INVALID_PARAMETER: u32 = 87;
const ERROR_NOT_ENOUGH_MEMORY: u32 = 8;
const ERROR_FILE_INVALID: u32 = 1006;

#[derive(Clone, Copy)]
struct Mapping {
    /// The mapping's handle (0: free slot).
    handle: Handle,
    /// Its own handle to the file (0: memory only).
    file: Handle,
    size: u64,
    writable: bool,
    /// Created PAGE_EXECUTE_READWRITE: its contents are executable (they
    /// are shared by every view, so executable for all of them).
    executable: bool,
    /// The contents (VirtualAlloc'd), and how many views are open.
    base: usize,
    views: u32,
}

const EMPTY: Mapping = Mapping { handle: 0, file: 0, size: 0, writable: false, executable: false, base: 0, views: 0 };
static mut TABLE: [Mapping; 128] = [EMPTY; 128];
static LOCK: AtomicBool = AtomicBool::new(false);

fn with<R>(f: impl FnOnce(&mut [Mapping; 128]) -> R) -> R {
    while LOCK.compare_exchange_weak(false, true, Ordering::Acquire, Ordering::Relaxed).is_err() {
        core::hint::spin_loop();
    }
    let r = f(unsafe { &mut *core::ptr::addr_of_mut!(TABLE) });
    LOCK.store(false, Ordering::Release);
    r
}

fn file_size(h: Handle) -> u64 {
    let mut size = 0i64;
    unsafe { crate::file::GetFileSizeEx(h, &mut size) };
    size.max(0) as u64
}

#[no_mangle]
pub unsafe extern "system" fn CreateFileMappingW(file: Handle, sa: usize, protect: u32, hi: u32, lo: u32, name: *const u16) -> Handle {
    let writable = matches!(protect & 0xFF, PAGE_READWRITE | PAGE_WRITECOPY | PAGE_EXECUTE_READWRITE);
    let requested = (hi as u64) << 32 | lo as u64;
    let paged = file == INVALID_HANDLE_VALUE || file == 0;
    if paged && requested == 0 {
        crate::SetLastError(ERROR_INVALID_PARAMETER);
        return 0;
    }
    // Our own handle to the file, so closing the program's is fine.
    let mut own: Handle = 0;
    if !paged {
        let me: Handle = u64::MAX; // GetCurrentProcess()
        if unsafe { crate::process::DuplicateHandle(me, file, me, &mut own, 0, 0, 2) } == 0 {
            return 0;
        }
        // As NtCreateSection has it: a file is read by a handle that can,
        // and one that changes it takes a handle that can write.
        let needed = if matches!(protect & 0xFF, PAGE_READWRITE | PAGE_EXECUTE_READWRITE) { 3 } else { 1 };
        if crate::file::access_of(own) & needed != needed {
            crate::CloseHandle(own);
            crate::SetLastError(5); // ERROR_ACCESS_DENIED
            return 0;
        }
    }
    if paged {
        // A section of its own: shared with whoever opens the name.
        let mut attrs = Attrs::new(name, OBJ_OPENIF, sa);
        let size = requested as i64;
        let mut h: Handle = 0;
        let prot = protect & 0xFF;
        let s = unsafe { NtCreateSection(&mut h, SECTION_ALL_ACCESS, attrs.ptr(), &size, prot, 0x0800_0000, 0) };
        if !status::is_success(s) {
            crate::fail(s);
            return 0;
        }
        crate::SetLastError(if s == STATUS_OBJECT_NAME_EXISTS { 183 } else { 0 }); // ERROR_ALREADY_EXISTS
        return h;
    }
    let size = if requested != 0 { requested } else { file_size(own) };
    if size == 0 {
        crate::SetLastError(ERROR_FILE_INVALID);
        if own != 0 {
            crate::CloseHandle(own);
        }
        return 0;
    }
    let mut handle: Handle = 0;
    if unsafe { crate::NtCreateEvent(&mut handle, 0x1F0003, core::ptr::null(), 0, 0) } != 0 {
        return 0;
    }
    let ok = with(|t| match t.iter_mut().find(|m| m.handle == 0) {
        Some(m) => {
            *m = Mapping { handle, file: own, size, writable, executable: protect & 0xFF == PAGE_EXECUTE_READWRITE, base: 0, views: 0 };
            true
        }
        None => false,
    });
    if !ok {
        crate::CloseHandle(handle);
        crate::SetLastError(ERROR_NOT_ENOUGH_MEMORY);
        return 0;
    }
    handle
}

#[no_mangle]
pub unsafe extern "system" fn CreateFileMappingA(file: Handle, sa: usize, protect: u32, hi: u32, lo: u32, name: *const u8) -> Handle {
    if name.is_null() {
        return unsafe { CreateFileMappingW(file, sa, protect, hi, lo, core::ptr::null()) };
    }
    let w = unsafe { crate::util::widen(name) };
    unsafe { CreateFileMappingW(file, sa, protect, hi, lo, w.as_ptr()) }
}

/// Named mappings are sections (paging-file ones; named file mappings
/// aren't kept).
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

/// A view of a section (what isn't one of this table's mappings).
fn section_view(h: Handle, access: u32, offset: u64, bytes: usize, at: usize) -> Option<usize> {
    let mut protect = if access & FILE_MAP_COPY != 0 && access & FILE_MAP_WRITE == 0 {
        PAGE_WRITECOPY
    } else if access & FILE_MAP_WRITE != 0 {
        PAGE_READWRITE
    } else {
        0x02 // PAGE_READONLY
    };
    if access & FILE_MAP_EXECUTE != 0 {
        protect <<= 4; // the PAGE_EXECUTE_* of each
    }
    let mut base = at;
    let mut size = bytes;
    let off = offset as i64;
    let s = unsafe { NtMapViewOfSection(h, u64::MAX, &mut base, 0, 0, &off, &mut size, 1, 0, protect) };
    if !status::is_success(s) {
        crate::fail(s);
        return None;
    }
    Some(base)
}

/// The mapping's contents, read the first time a view asks.
fn contents(i: usize) -> Option<usize> {
    let m = with(|t| t[i]);
    if m.base != 0 {
        return Some(m.base);
    }
    // NX unless the mapping is PAGE_EXECUTE_READWRITE (DEP).
    let protect = if m.executable { PAGE_EXECUTE_READWRITE } else { PAGE_READWRITE };
    let base = unsafe { crate::mem::VirtualAlloc(0, m.size as usize, 0x3000, protect) };
    if base == 0 {
        return None;
    }
    if m.file != 0 {
        let mut pos = 0i64;
        unsafe { crate::file::SetFilePointerEx(m.file, 0, &mut pos, 0) };
        let want = m.size.min(file_size(m.file)) as usize;
        let mut done = 0usize;
        while done < want {
            let mut got = 0u32;
            let chunk = (want - done).min(1 << 30) as u32;
            if unsafe { crate::ReadFile(m.file, (base + done) as *mut u8, chunk, &mut got, 0) } == 0 || got == 0 {
                break;
            }
            done += got as usize;
        }
    }
    with(|t| t[i].base = base);
    Some(base)
}

#[no_mangle]
pub unsafe extern "system" fn MapViewOfFileEx(h: Handle, access: u32, hi: u32, lo: u32, bytes: usize, at: usize) -> usize {
    let Some(i) = with(|t| t.iter().position(|m| m.handle == h && h != 0)) else {
        return section_view(h, access, (hi as u64) << 32 | lo as u64, bytes, at).unwrap_or(0);
    };
    let m = with(|t| t[i]);
    let offset = (hi as u64) << 32 | lo as u64;
    if offset > m.size || (access & FILE_MAP_WRITE != 0 && !m.writable) || offset + bytes as u64 > m.size {
        crate::SetLastError(if access & FILE_MAP_WRITE != 0 && !m.writable { 5 } else { ERROR_INVALID_PARAMETER });
        return 0;
    }
    // A file view nobody writes back comes in from the file as it's touched,
    // however large the file. A view of a read-only mapping can only be that.
    if m.file != 0 && !m.writable {
        let aligned = offset & !0xFFF;
        let size = (if bytes != 0 { bytes as u64 } else { m.size - offset }) + (offset - aligned);
        let flags = (access & FILE_MAP_COPY != 0) as u64 | ((access & FILE_MAP_EXECUTE != 0) as u64) << 1;
        let mut at = 0u64;
        if unsafe { crate::VeilMapView(m.file, aligned, size, &mut at, flags) } != 0 {
            crate::SetLastError(ERROR_NOT_ENOUGH_MEMORY);
            return 0;
        }
        return (at + (offset - aligned)) as usize;
    }
    let Some(base) = contents(i) else {
        crate::SetLastError(ERROR_NOT_ENOUGH_MEMORY);
        return 0;
    };
    with(|t| t[i].views += 1);
    base + offset as usize
}

#[no_mangle]
pub unsafe extern "system" fn MapViewOfFile(h: Handle, access: u32, hi: u32, lo: u32, bytes: usize) -> usize {
    unsafe { MapViewOfFileEx(h, access, hi, lo, bytes, 0) }
}

/// `Mapping::handle` once the handle has closed with views still open.
const CLOSED: Handle = u64::MAX - 7;

/// The mapping whose contents hold `addr`.
fn holding(addr: usize) -> Option<usize> {
    with(|t| t.iter().position(|m| m.handle != 0 && m.base != 0 && addr >= m.base && addr < m.base + m.size as usize))
}

/// Write a writable file mapping's contents back to its file.
fn write_back(i: usize) {
    let m = with(|t| t[i]);
    if !m.writable || m.file == 0 || m.base == 0 {
        return;
    }
    let mut pos = 0i64;
    unsafe { crate::file::SetFilePointerEx(m.file, 0, &mut pos, 0) };
    let mut done = 0usize;
    while done < m.size as usize {
        let mut put = 0u32;
        let chunk = (m.size as usize - done).min(1 << 30) as u32;
        if unsafe { crate::WriteFile(m.file, (m.base + done) as *const u8, chunk, &mut put, 0) } == 0 || put == 0 {
            break;
        }
        done += put as usize;
    }
}

#[no_mangle]
pub extern "system" fn FlushViewOfFile(addr: usize, _bytes: usize) -> Bool {
    match holding(addr) {
        Some(i) => {
            write_back(i);
            1
        }
        None => 0,
    }
}

#[no_mangle]
pub extern "system" fn UnmapViewOfFile(addr: usize) -> Bool {
    if unsafe { crate::VeilUnmapView(addr as u64) } == 0 {
        return 1;
    }
    if unsafe { NtUnmapViewOfSection(u64::MAX, addr) } == 0 {
        return 1;
    }
    let Some(i) = holding(addr) else {
        crate::SetLastError(487); // ERROR_INVALID_ADDRESS
        return 0;
    };
    write_back(i);
    with(|t| t[i].views = t[i].views.saturating_sub(1));
    // Its handle went while views were open: the last view ends it.
    let m = with(|t| t[i]);
    if m.handle == CLOSED && m.views == 0 {
        release(i);
    }
    1
}

#[no_mangle]
pub extern "system" fn UnmapViewOfFileEx(addr: usize, _flags: u32) -> Bool {
    UnmapViewOfFile(addr)
}

/// CloseHandle on a mapping: its file handle goes, and its contents once
/// no view is open.
pub fn closed(h: Handle) {
    let Some(i) = with(|t| t.iter().position(|m| m.handle == h && h != 0)) else { return };
    let m = with(|t| t[i]);
    write_back(i);
    // Programs close the mapping and go on writing through a view of it.
    if m.views != 0 {
        with(|t| t[i].handle = CLOSED);
        return;
    }
    release(i);
}

fn release(i: usize) {
    let m = with(|t| t[i]);
    if m.file != 0 {
        crate::CloseHandle(m.file);
    }
    if m.base != 0 {
        unsafe { crate::mem::VirtualFree(m.base, 0, 0x8000) };
    }
    with(|t| t[i] = EMPTY);
}
