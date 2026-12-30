//! Module handles and names (from PEB.Ldr), LoadLibrary and GetProcAddress
//! (through the kernel's loader).

use nt_abi::{layout, status, InitCall, UnicodeString};

use crate::util::{eq_ignore_case, narrow_out, wide_out, widen, wstr, WBuf};
use crate::{fail, Bool, Handle};

const GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS: u32 = 0x4;

/// Each loaded module: (base, size, full name, base name).
pub(crate) fn modules(mut f: impl FnMut(u64, u32, &[u16], &[u16]) -> bool) {
    unsafe {
        let ldr = *(crate::peb().add(layout::PEB_LDR) as *const u64);
        let head = ldr + layout::LDR_IN_LOAD_ORDER as u64;
        let mut entry = *(head as *const u64);
        let mut guard = 0;
        while entry != head && entry != 0 && guard < 1024 {
            let base = *((entry + layout::LDR_ENTRY_DLL_BASE as u64) as *const u64);
            let size = *((entry + 0x40) as *const u32);
            let full = &*((entry + layout::LDR_ENTRY_FULL_NAME as u64) as *const UnicodeString);
            let short = &*((entry + layout::LDR_ENTRY_BASE_NAME as u64) as *const UnicodeString);
            let full = core::slice::from_raw_parts(full.buffer, full.length as usize / 2);
            let short = core::slice::from_raw_parts(short.buffer, short.length as usize / 2);
            if !f(base, size, full, short) {
                return;
            }
            entry = *(entry as *const u64);
            guard += 1;
        }
    }
}

fn image_base() -> u64 {
    unsafe { *(crate::peb().add(layout::PEB_IMAGE_BASE) as *const u64) }
}

/// The module called `name` ("kernel32", "KERNEL32.DLL", "C:\x\a.dll").
fn is_kernel_base(name: &[u16]) -> bool {
    let is = |s: &str| {
        let mut w = WBuf::new();
        w.push_str(s);
        eq_ignore_case(name, w.as_slice())
    };
    is("kernelbase") || is("kernelbase.dll")
}

/// The DLL behind an API set's name, which is no file and so in no list of
/// modules (the kernel's `api_set_host` has them all, for loading). Rust's
/// parking_lot looks for WaitOnAddress in api-ms-win-core-synch-l1-2-0.dll
/// this way, and ends the program without it.
fn api_set_host(name: &[u16]) -> Option<&'static str> {
    let starts = |s: &str| {
        let mut w = WBuf::new();
        w.push_str(s);
        name.len() >= s.len() && eq_ignore_case(&name[..s.len()], w.as_slice())
    };
    if starts("api-ms-win-core-") {
        Some("kernel32.dll")
    } else if starts("api-ms-win-crt-") {
        Some("ucrtbase.dll")
    } else {
        None
    }
}

/// Whether an API set is there ("api-ms-win-core-file-l1-1-0", in ASCII).
#[no_mangle]
pub unsafe extern "system" fn IsApiSetImplemented(name: *const u8) -> Bool {
    if name.is_null() {
        return 0;
    }
    let w = unsafe { widen(name) };
    api_set_host(unsafe { wstr(w.as_ptr()) }).is_some() as Bool
}

fn find(name: &[u16]) -> Option<u64> {
    let file = match name.iter().rposition(|&u| u == b'\\' as u16 || u == b'/' as u16) {
        Some(i) => &name[i + 1..],
        None => name,
    };
    let mut want = WBuf::new();
    want.extend(file);
    if !file.contains(&(b'.' as u16)) {
        want.push_str(".dll");
    }
    if let Some(host) = api_set_host(want.as_slice()) {
        want = WBuf::new();
        want.push_str(host);
    }
    let mut found = None;
    modules(|base, _, _, short| {
        if eq_ignore_case(short, want.as_slice()) {
            found = Some(base);
            return false;
        }
        true
    });
    found
}

#[no_mangle]
pub unsafe extern "system" fn GetModuleHandleW(name: *const u16) -> Handle {
    if name.is_null() {
        return image_base();
    }
    match find(unsafe { wstr(name) }) {
        Some(b) => b,
        // In every process on Windows, as kernel32 needs it. Here it's the
        // other way round, so it comes in once somebody asks.
        None if is_kernel_base(unsafe { wstr(name) }) => unsafe { LoadLibraryExW(name, 0, nt_abi::dll_dirs::SYSTEM) },
        None => {
            crate::SetLastError(126); // ERROR_MOD_NOT_FOUND
            0
        }
    }
}

#[no_mangle]
pub unsafe extern "system" fn GetModuleHandleA(name: *const u8) -> Handle {
    if name.is_null() {
        return image_base();
    }
    let w = unsafe { widen(name) };
    unsafe { GetModuleHandleW(w.as_ptr()) }
}

#[no_mangle]
pub unsafe extern "system" fn GetModuleHandleExW(flags: u32, name: *const u16, module: *mut Handle) -> Bool {
    let h = if flags & GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS != 0 {
        let addr = name as u64;
        let mut found = 0;
        modules(|base, size, _, _| {
            if addr >= base && addr < base + size as u64 {
                found = base;
                return false;
            }
            true
        });
        found
    } else {
        unsafe { GetModuleHandleW(name) }
    };
    unsafe { *module = h };
    if h != 0 { 1 } else { fail(status::DLL_NOT_FOUND) }
}

#[no_mangle]
pub unsafe extern "system" fn GetModuleHandleExA(flags: u32, name: *const u8, module: *mut Handle) -> Bool {
    if flags & GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS != 0 || name.is_null() {
        return unsafe { GetModuleHandleExW(flags, name as *const u16, module) };
    }
    let w = unsafe { widen(name) };
    unsafe { GetModuleHandleExW(flags, w.as_ptr(), module) }
}

/// The module's full path, truncated to `size` as Windows does (then
/// ERROR_INSUFFICIENT_BUFFER).
fn module_file_name(module: Handle, f: impl FnOnce(&[u16]) -> u32) -> u32 {
    let want = if module == 0 { image_base() } else { module };
    let mut name: Option<(*const u16, usize)> = None;
    modules(|base, _, full, _| {
        if base == want {
            name = Some((full.as_ptr(), full.len()));
            return false;
        }
        true
    });
    match name {
        Some((p, n)) => f(unsafe { core::slice::from_raw_parts(p, n) }),
        None => {
            crate::SetLastError(126);
            0
        }
    }
}

#[no_mangle]
pub unsafe extern "system" fn GetModuleFileNameW(module: Handle, buffer: *mut u16, size: u32) -> u32 {
    module_file_name(module, |full| {
        if (size as usize) > full.len() {
            return unsafe { wide_out(full, buffer, size) };
        }
        if size > 0 {
            unsafe {
                core::ptr::copy_nonoverlapping(full.as_ptr(), buffer, size as usize - 1);
                *buffer.add(size as usize - 1) = 0;
            }
        }
        crate::SetLastError(122);
        size
    })
}

#[no_mangle]
pub unsafe extern "system" fn GetModuleFileNameA(module: Handle, buffer: *mut u8, size: u32) -> u32 {
    module_file_name(module, |full| {
        if (size as usize) > full.len() {
            return unsafe { narrow_out(full, buffer, size) };
        }
        if size > 0 {
            unsafe { narrow_out(&full[..size as usize - 1], buffer, size) };
        }
        crate::SetLastError(122);
        size
    })
}

type DllEntry = unsafe extern "system" fn(u64, u32, usize) -> i32;

/// Where DLLs are looked for when LoadLibrary isn't told
/// (SetDefaultDllDirectories); 0: the system's folder and the program's.
static DLL_DIRS: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(0);

/// Whether `name` is a full path on a drive: C:\..., or \\?\C:\...
fn on_a_drive(name: &[u16]) -> bool {
    let slash = |c: &u16| *c == b'\\' as u16 || *c == b'/' as u16;
    let long = [b'\\', b'\\', b'?', b'\\'].map(u16::from);
    let name = name.strip_prefix(&long).unwrap_or(name);
    name.get(1) == Some(&(b':' as u16)) && name.get(2).is_some_and(slash)
}

/// `flags` with LOAD_LIBRARY_SEARCH_DEFAULT_DIRS taken apart.
fn dll_dirs(flags: u32) -> u32 {
    use nt_abi::dll_dirs::*;
    let flags = flags & ALL;
    if flags & DEFAULT != 0 { flags & !DEFAULT | APPLICATION | USER | SYSTEM } else { flags }
}

/// SetDefaultDllDirectories(flags): DLLs are never looked for in the current
/// directory or PATH; this gives up the program's own folder as well, or the
/// system's, for DLLs loaded from now on by name.
#[no_mangle]
pub extern "system" fn SetDefaultDllDirectories(flags: u32) -> Bool {
    use nt_abi::dll_dirs::*;
    if flags == 0 || flags & !(ALL & !OF_THE_DLL) != 0 {
        return fail(status::INVALID_PARAMETER);
    }
    DLL_DIRS.store(dll_dirs(flags), core::sync::atomic::Ordering::Relaxed);
    1
}

/// A section of the DLL `name` as an image, made as Windows' loader makes one
/// for every DLL. Under the signature policy the system won't make it here; in
/// a sandbox this call may be answered by the program that set the sandbox up,
/// with a section of its own (Chromium does, for chrome.dll). 0: there's none.
fn image_section(name: &[u16], dirs: u32) -> Handle {
    const FILE_EXECUTE: u32 = 0x20;
    const PAGE_EXECUTE: u32 = 0x10;
    const SEC_IMAGE: u32 = 0x100_0000;
    /// To look at, read and run.
    const ACCESS: u32 = 1 | 4 | 8;
    let mut path = WBuf::new();
    if name.contains(&(b'\\' as u16)) || name.contains(&(b'/' as u16)) {
        path.extend(name);
    } else {
        if dirs != 0 && dirs & nt_abi::dll_dirs::APPLICATION == 0 {
            return 0;
        }
        module_file_name(0, |full| {
            let folder = full.iter().rposition(|&c| c == b'\\' as u16).map_or(0, |i| i + 1);
            path.extend(&full[..folder]);
            1
        });
        path.extend(name);
        if !name.contains(&(b'.' as u16)) {
            path.push_str(".dll");
        }
    }
    unsafe {
        let file = crate::file::CreateFileW(path.as_ptr(), FILE_EXECUTE, 5, 0, 3, 0, 0);
        if file == crate::INVALID_HANDLE_VALUE {
            return 0;
        }
        let mut section = 0;
        let s = crate::mapping::NtCreateSection(&mut section, ACCESS, core::ptr::null(), core::ptr::null(), PAGE_EXECUTE, SEC_IMAGE, file);
        crate::NtClose(file);
        if status::is_success(s) { section } else { 0 }
    }
}

#[no_mangle]
pub unsafe extern "system" fn LoadLibraryExW(name: *const u16, _file: Handle, flags: u32) -> Handle {
    const ALTERED_SEARCH_PATH: u32 = 8;
    let mut dirs = dll_dirs(flags);
    if dirs == 0 {
        use nt_abi::dll_dirs::*;
        dirs = DLL_DIRS.load(core::sync::atomic::Ordering::Relaxed);
        // The older way to ask for the DLL's own folder. (Node loads every
        // add-on so, by its \\?\ path.)
        if flags & ALTERED_SEARCH_PATH != 0 && on_a_drive(unsafe { wstr(name) }) {
            // Nothing chosen (0) is these two, which stay.
            dirs = if dirs == 0 { SYSTEM | APPLICATION } else { dirs } | OF_THE_DLL;
        }
    }
    let name = unsafe { wstr(name) };
    if name.is_empty() {
        fail(status::INVALID_PARAMETER);
        return 0;
    }
    let mut base = 0u64;
    let mut inits = [InitCall::default(); 64];
    let mut count = 0u32;
    // Held until the new modules have run their DllMains, as on Windows.
    let mut cookie = 0u64;
    unsafe { crate::LdrLockLoaderLock(0, core::ptr::null_mut(), &mut cookie) };
    unsafe { crate::LdrVeilTlsBegin() };
    let mut load = |image| unsafe { crate::VeilLoadDll(name.as_ptr(), name.len(), &mut base, inits.as_mut_ptr(), inits.len(), &mut count, dirs as usize, image) };
    let mut s = load(0);
    if s == status::INVALID_IMAGE_HASH {
        // Not one this program may load by itself (the signature policy).
        let image = image_section(name, dirs);
        if image != 0 {
            s = load(image);
            crate::NtClose(image);
        }
    }
    unsafe { crate::LdrVeilTlsEnd() };
    if !status::is_success(s) {
        unsafe { crate::LdrUnlockLoaderLock(0, cookie) };
        fail(s);
        return 0;
    }
    // Whoever asked to hear of DLLs (LdrRegisterDllNotification).
    unsafe { crate::LdrVeilDllsLoaded() };
    // DllMain (and TLS callbacks) of what was just loaded, dependencies first.
    for call in &inits[..count as usize] {
        let entry: DllEntry = unsafe { core::mem::transmute(call.routine as usize) };
        unsafe { entry(call.module, 1, 0) };
    }
    unsafe { crate::LdrUnlockLoaderLock(0, cookie) };
    base
}

#[no_mangle]
pub unsafe extern "system" fn LoadLibraryW(name: *const u16) -> Handle {
    unsafe { LoadLibraryExW(name, 0, 0) }
}

#[no_mangle]
pub unsafe extern "system" fn LoadLibraryExA(name: *const u8, file: Handle, flags: u32) -> Handle {
    let w = unsafe { widen(name) };
    unsafe { LoadLibraryExW(w.as_ptr(), file, flags) }
}

#[no_mangle]
pub unsafe extern "system" fn LoadLibraryA(name: *const u8) -> Handle {
    unsafe { LoadLibraryExA(name, 0, 0) }
}

/// `name` is a NUL-terminated name, or an ordinal below 0x10000.
#[no_mangle]
pub unsafe extern "system" fn GetProcAddress(module: Handle, name: *const u8) -> usize {
    let mut addr = 0u64;
    let s = unsafe { crate::VeilGetProcAddress(if module == 0 { image_base() } else { module }, name, &mut addr) };
    if status::is_success(s) {
        addr as usize
    } else {
        fail(s);
        0
    }
}

/// Modules stay loaded until the process exits.
#[no_mangle]
pub extern "system" fn FreeLibrary(_module: Handle) -> Bool {
    1
}

#[no_mangle]
pub extern "system" fn DisableThreadLibraryCalls(_module: Handle) -> Bool {
    1
}
