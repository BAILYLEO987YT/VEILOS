//! What programs ask about processes, threads and the system that VEILOS can
//! answer, and the calls Chromium imports for things it doesn't have, which
//! fail and say so (BROWSER_DESIGN.md, B1).

use nt_abi::{pinfo, status, NtStatus};

use crate::util::{eq_ignore_case, wide_out, wstr, WBuf};
use crate::{check, fail, Bool, Handle, CURRENT_PROCESS};

const ERROR_FILE_NOT_FOUND: u32 = 2;
const ERROR_NOT_SUPPORTED: u32 = 50;
const ERROR_INVALID_PARAMETER: u32 = 87;
const ERROR_INSUFFICIENT_BUFFER: u32 = 122;
const ERROR_UNABLE_TO_REMOVE_REPLACED: u32 = 1175;
const ERROR_UNABLE_TO_MOVE_REPLACEMENT: u32 = 1176;
const ERROR_UNABLE_TO_MOVE_REPLACEMENT_2: u32 = 1177;

#[link(name = "ntdll", kind = "raw-dylib")]
unsafe extern "system" {
    fn VeilProcessInfo(op: u64, handle: Handle, out: *mut u8, size: u64, arg: u64) -> NtStatus;
    fn NtOpenThread(thread: *mut Handle, access: u32, attrs: *const u8, client: *const u64) -> NtStatus;
    fn RtlGetProcessHeaps(count: u32, heaps: *mut Handle) -> u32;
}

fn not_supported() -> Bool {
    crate::SetLastError(ERROR_NOT_SUPPORTED);
    0
}

fn invalid() -> Bool {
    crate::SetLastError(ERROR_INVALID_PARAMETER);
    0
}

fn number(op: u64, h: Handle) -> Result<u64, NtStatus> {
    let mut v = 0u64;
    match unsafe { VeilProcessInfo(op, h, &mut v as *mut u64 as *mut u8, 8, 0) } {
        status::SUCCESS => Ok(v),
        s => Err(s),
    }
}

/// A number about `h` to the caller.
unsafe fn give<T>(op: u64, h: Handle, out: *mut T, as_t: impl Fn(u64) -> T) -> Bool {
    if out.is_null() {
        return invalid();
    }
    match number(op, h) {
        Ok(v) => {
            unsafe { *out = as_t(v) };
            1
        }
        Err(s) => fail(s),
    }
}

// -----| processes and threads |-----

#[no_mangle]
pub unsafe extern "system" fn GetProcessHandleCount(process: Handle, count: *mut u32) -> Bool {
    unsafe { give(pinfo::HANDLE_COUNT, process, count, |v| v as u32) }
}

#[no_mangle]
pub unsafe extern "system" fn QueryProcessCycleTime(process: Handle, cycles: *mut u64) -> Bool {
    unsafe { give(pinfo::PROCESS_CYCLES, process, cycles, |v| v) }
}

#[no_mangle]
pub unsafe extern "system" fn QueryThreadCycleTime(thread: Handle, cycles: *mut u64) -> Bool {
    unsafe { give(pinfo::THREAD_CYCLES, thread, cycles, |v| v) }
}

#[no_mangle]
pub unsafe extern "system" fn OpenThread(access: u32, inherit: Bool, tid: u32) -> Handle {
    // OBJECT_ATTRIBUTES: its length, and Attributes at 24 (OBJ_INHERIT).
    let mut attributes = [0u64; 6];
    attributes[0] = 48;
    attributes[3] = if inherit != 0 { 2 } else { 0 };
    let client = [0u64, tid as u64];
    let mut h: Handle = 0;
    match unsafe { NtOpenThread(&mut h, access, attributes.as_ptr() as *const u8, client.as_ptr()) } {
        status::SUCCESS => h,
        s => {
            fail(s);
            0
        }
    }
}

/// How many heaps the process has; the first `count` of them in `heaps`.
#[no_mangle]
pub unsafe extern "system" fn GetProcessHeaps(count: u32, heaps: *mut Handle) -> u32 {
    unsafe { RtlGetProcessHeaps(count, heaps) }
}

/// No debugger can attach to a process yet.
#[no_mangle]
pub unsafe extern "system" fn CheckRemoteDebuggerPresent(process: Handle, present: *mut Bool) -> Bool {
    unsafe { give(pinfo::HANDLE_COUNT, process, present, |_| 0) }
}

/// Memory in another process. The stubs under VirtualAlloc take any process.
#[no_mangle]
pub unsafe extern "system" fn VirtualAllocEx(process: Handle, address: usize, size: usize, kind: u32, protect: u32) -> usize {
    let (mut base, mut len) = (address, size);
    match unsafe { crate::NtAllocateVirtualMemory(process, &mut base, 0, &mut len, kind, protect) } {
        s if status::is_success(s) => base,
        s => {
            fail(s);
            0
        }
    }
}

#[no_mangle]
pub unsafe extern "system" fn VirtualFreeEx(process: Handle, address: usize, size: usize, kind: u32) -> Bool {
    const MEM_RELEASE: u32 = 0x8000;
    if kind & MEM_RELEASE != 0 && size != 0 {
        return invalid();
    }
    let (mut base, mut len) = (address, size);
    check(unsafe { crate::NtFreeVirtualMemory(process, &mut base, &mut len, kind) })
}

/// PSAPI_WORKING_SET_EX_INFORMATION: an address, then what's known of its page.
#[no_mangle]
pub unsafe extern "system" fn K32QueryWorkingSetEx(process: Handle, pages: *mut u8, size: u32) -> Bool {
    check(unsafe { VeilProcessInfo(pinfo::WORKING_SET, process, pages, size as u64, 0) })
}

/// PERFORMANCE_INFORMATION: sizes in pages. The kernel's own memory isn't
/// counted, and the most ever committed isn't kept: what's committed now is.
#[no_mangle]
pub unsafe extern "system" fn K32GetPerformanceInfo(out: *mut u8, size: u32) -> Bool {
    const SIZE: usize = 104;
    if out.is_null() || (size as usize) < SIZE {
        return invalid();
    }
    let mut totals = [0u64; 3];
    let s = unsafe { VeilProcessInfo(pinfo::TOTALS, CURRENT_PROCESS, totals.as_mut_ptr() as *mut u8, 24, 0) };
    if s != status::SUCCESS {
        return fail(s);
    }
    let (total, free) = crate::toolchain::memory();
    let (total, free) = (total / 4096, free / 4096);
    let used = total - free.min(total);
    unsafe {
        core::ptr::write_bytes(out, 0, SIZE);
        *(out as *mut u32) = SIZE as u32;
        // CommitTotal, CommitLimit, CommitPeak, PhysicalTotal, PhysicalAvailable.
        for (i, v) in [used, total, used, total, free].into_iter().enumerate() {
            *(out as *mut u64).add(1 + i) = v;
        }
        *(out as *mut u64).add(10) = 4096; // PageSize
        for (i, v) in totals.into_iter().enumerate() {
            *(out as *mut u32).add(22 + i) = v as u32;
        }
    }
    1
}

// -----| what's running, and what's mapped |-----

/// The volume's name in NT's namespace: what "C:" stands for.
const VOLUME: &str = "\\Device\\HarddiskVolume0";

/// A path from the kernel ("/dir/file") after `prefix`, with backslashes.
fn file_of(op: u64, process: Handle, address: usize, prefix: &str) -> Result<WBuf, NtStatus> {
    let mut path = [0u16; 520];
    let s = unsafe { VeilProcessInfo(op, process, path.as_mut_ptr() as *mut u8, core::mem::size_of_val(&path) as u64, address as u64) };
    if s != status::SUCCESS {
        return Err(s);
    }
    let mut out = WBuf::new();
    out.push_str(prefix);
    for &u in path.iter().take_while(|&&u| u != 0) {
        out.push(if u == b'/' as u16 { b'\\' as u16 } else { u });
    }
    Ok(out)
}

/// As the K32 calls give names: cut to fit and ended with a NUL, saying so.
/// The characters copied.
unsafe fn cut_to(name: &[u16], out: *mut u16, size: u32) -> u32 {
    if out.is_null() || size == 0 {
        crate::SetLastError(ERROR_INSUFFICIENT_BUFFER);
        return 0;
    }
    if (size as usize) > name.len() {
        return unsafe { wide_out(name, out, size) };
    }
    unsafe {
        core::ptr::copy_nonoverlapping(name.as_ptr(), out, size as usize);
        *out.add(size as usize - 1) = 0;
    }
    crate::SetLastError(ERROR_INSUFFICIENT_BUFFER);
    size
}

/// The file mapped at `address`, by the volume's NT name.
#[no_mangle]
pub unsafe extern "system" fn K32GetMappedFileNameW(process: Handle, address: usize, out: *mut u16, size: u32) -> u32 {
    match file_of(pinfo::MAPPED_FILE, process, address, VOLUME) {
        Ok(name) => unsafe { cut_to(name.as_slice(), out, size) },
        Err(s) => {
            fail(s);
            0
        }
    }
}

/// `flags` 1 (PROCESS_NAME_NATIVE): by the volume's NT name.
#[no_mangle]
pub unsafe extern "system" fn QueryFullProcessImageNameW(process: Handle, flags: u32, out: *mut u16, size: *mut u32) -> Bool {
    if size.is_null() || out.is_null() || flags > 1 {
        return invalid();
    }
    let name = match file_of(pinfo::IMAGE_FILE, process, 0, if flags == 1 { VOLUME } else { "C:" }) {
        Ok(n) => n,
        Err(s) => return fail(s),
    };
    if name.len >= unsafe { *size } as usize {
        crate::SetLastError(ERROR_INSUFFICIENT_BUFFER);
        return 0;
    }
    unsafe { *size = wide_out(name.as_slice(), out, *size) };
    1
}

/// A module's file: this process's from the loader, another's (`module` 0 for
/// its program) from the kernel.
fn module_file(process: Handle, module: Handle) -> Result<WBuf, NtStatus> {
    if process == CURRENT_PROCESS {
        let mut name = WBuf::new();
        name.len = unsafe { crate::module::GetModuleFileNameW(module, name.buf.as_mut_ptr(), name.buf.len() as u32) } as usize;
        return if name.len == 0 { Err(status::INVALID_HANDLE) } else { Ok(name) };
    }
    let op = if module == 0 { pinfo::IMAGE_FILE } else { pinfo::MAPPED_FILE };
    file_of(op, process, module as usize, "C:")
}

#[no_mangle]
pub unsafe extern "system" fn K32GetModuleFileNameExW(process: Handle, module: Handle, out: *mut u16, size: u32) -> u32 {
    match module_file(process, module) {
        Ok(name) => unsafe { cut_to(name.as_slice(), out, size) },
        Err(s) => {
            fail(s);
            0
        }
    }
}

#[no_mangle]
pub unsafe extern "system" fn GetModuleFileNameExW(process: Handle, module: Handle, out: *mut u16, size: u32) -> u32 {
    unsafe { K32GetModuleFileNameExW(process, module, out, size) }
}

#[no_mangle]
pub unsafe extern "system" fn K32GetModuleFileNameExA(process: Handle, module: Handle, out: *mut u8, size: u32) -> u32 {
    let mut wide = [0u16; 1024];
    let n = unsafe { K32GetModuleFileNameExW(process, module, wide.as_mut_ptr(), size.min(wide.len() as u32)) };
    for (i, &u) in wide[..n as usize].iter().enumerate() {
        unsafe { *out.add(i) = if u < 0x100 { u as u8 } else { b'?' } };
    }
    if n != 0 && n < size {
        unsafe { *out.add(n as usize) = 0 };
    }
    n
}

/// QueryDosDeviceW(name, out, size): what a drive stands for, or with no name
/// the names there are, each ended with a NUL and the last with two.
#[no_mangle]
pub unsafe extern "system" fn QueryDosDeviceW(name: *const u16, out: *mut u16, size: u32) -> u32 {
    let mut text = WBuf::new();
    if name.is_null() {
        text.push_str("C:");
    } else if eq_ignore_case(unsafe { wstr(name) }, &[b'C' as u16, b':' as u16]) {
        text.push_str(VOLUME);
    } else {
        crate::SetLastError(ERROR_FILE_NOT_FOUND);
        return 0;
    }
    let n = text.len + 2;
    if out.is_null() || (size as usize) < n {
        crate::SetLastError(ERROR_INSUFFICIENT_BUFFER);
        return 0;
    }
    unsafe {
        core::ptr::copy_nonoverlapping(text.as_ptr(), out, text.len);
        *out.add(text.len) = 0;
        *out.add(text.len + 1) = 0;
    }
    n as u32
}

// -----| the system |-----

/// The edition the registry gives (EditionID, Core), for any version asked of.
#[no_mangle]
pub unsafe extern "system" fn GetProductInfo(major: u32, _minor: u32, _sp_major: u32, _sp_minor: u32, kind: *mut u32) -> Bool {
    const PRODUCT_CORE: u32 = 0x65;
    if kind.is_null() || major < 6 {
        return invalid();
    }
    unsafe { *kind = PRODUCT_CORE };
    1
}

const ALL_PROCESSOR_GROUPS: u16 = 0xFFFF;

/// Every processor is in the one group, group 0.
#[no_mangle]
pub extern "system" fn GetActiveProcessorCount(group: u16) -> u32 {
    if group != 0 && group != ALL_PROCESSOR_GROUPS {
        invalid();
        return 0;
    }
    unsafe { *(crate::peb().add(0xB8) as *const u32) }.max(1)
}

#[no_mangle]
pub extern "system" fn GetMaximumProcessorCount(group: u16) -> u32 {
    GetActiveProcessorCount(group)
}

#[no_mangle]
pub extern "system" fn GetMaximumProcessorGroupCount() -> u16 {
    1
}

// -----| files |-----

/// ReplaceFileW: `replacement` takes the name of `replaced`, which goes to
/// `backup` if there's one, and its creation time isn't kept (no file's is).
///
/// Open handles don't matter if they share deleting: a replaced file that's
/// still open goes on under another name until they close. A power cut
/// between two renames leaves the old file whole at its other name.
#[no_mangle]
pub unsafe extern "system" fn ReplaceFileW(replaced: *const u16, replacement: *const u16, backup: *const u16, _flags: u32, _exclude: usize, _reserved: usize) -> Bool {
    const REPLACE_EXISTING: u32 = 1;
    const ERROR_SHARING_VIOLATION: u32 = 32;
    if replaced.is_null() || replacement.is_null() {
        return invalid();
    }
    unsafe {
        for name in [replaced, replacement] {
            let attrs = crate::file::GetFileAttributesW(name);
            if attrs == u32::MAX {
                return 0;
            }
            if attrs & 0x10 != 0 {
                return fail(status::ACCESS_DENIED); // folders aren't replaced
            }
        }
        // Nothing of one name in use: a single rename does it.
        if backup.is_null() && crate::system::MoveFileExW(replacement, replaced, REPLACE_EXISTING) != 0 {
            return 1;
        }
        let mut aside = crate::file::full_path(crate::util::wstr(replaced));
        if backup.is_null() {
            aside.push_str("~RF");
            let mut n = crate::time::GetTickCount64();
            for _ in 0..6 {
                aside.push(b"0123456789abcdef"[n as usize & 15] as u16);
                n >>= 4;
            }
            aside.push_str(".TMP");
        }
        let kept = if backup.is_null() { aside.as_ptr() } else { backup };
        if crate::system::MoveFileExW(replaced, kept, REPLACE_EXISTING) == 0 {
            if crate::GetLastError() != ERROR_SHARING_VIOLATION {
                crate::SetLastError(ERROR_UNABLE_TO_REMOVE_REPLACED);
            }
            return 0;
        }
        if crate::system::MoveFileExW(replacement, replaced, 0) == 0 {
            // Back as it was, if that can be done.
            let error = crate::GetLastError();
            let back = crate::system::MoveFileExW(kept, replaced, 0) != 0;
            crate::SetLastError(match (back, error) {
                (true, ERROR_SHARING_VIOLATION) => error,
                (true, _) => ERROR_UNABLE_TO_MOVE_REPLACEMENT,
                _ => ERROR_UNABLE_TO_MOVE_REPLACEMENT_2,
            });
            return 0;
        }
        if backup.is_null() {
            crate::file::DeleteFileW(kept);
        }
    }
    1
}

// -----| DLLs |-----

/// SetDefaultDllDirectories(flags): DLLs are looked for in the system folder,
/// then the program's, and never in the current directory or PATH. That's what
/// the application and default flags ask for. The system folder alone can't be
/// had.
#[no_mangle]
pub extern "system" fn SetDefaultDllDirectories(flags: u32) -> Bool {
    const APPLICATION_DIR: u32 = 0x200;
    const USER_DIRS: u32 = 0x400;
    const SYSTEM32: u32 = 0x800;
    const DEFAULT_DIRS: u32 = 0x1000;
    if flags == 0 || flags & !(APPLICATION_DIR | USER_DIRS | SYSTEM32 | DEFAULT_DIRS) != 0 {
        return invalid();
    }
    let both = APPLICATION_DIR | SYSTEM32;
    if flags & DEFAULT_DIRS != 0 || flags & both == both { 1 } else { not_supported() }
}

// -----| not here yet |-----

/// Programs aren't told of a shutdown in any order.
#[no_mangle]
pub extern "system" fn SetProcessShutdownParameters(_level: u32, _flags: u32) -> Bool {
    not_supported()
}

/// Memory priority, CPU priority, power throttling: none is kept.
#[no_mangle]
pub extern "system" fn SetThreadInformation(_thread: Handle, _class: u32, _info: *const u8, _size: u32) -> Bool {
    not_supported()
}

/// There are no 32-bit programs.
#[no_mangle]
pub extern "system" fn Wow64GetThreadContext(_thread: Handle, _context: *mut u8) -> Bool {
    not_supported()
}

/// Crashes aren't reported by the system: no module is asked about them.
#[no_mangle]
pub extern "system" fn WerRegisterRuntimeExceptionModule(_module: *const u16, _context: usize) -> i32 {
    0x8000_4001u32 as i32 // E_NOTIMPL
}
