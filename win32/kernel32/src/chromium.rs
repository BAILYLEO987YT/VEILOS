//! What Chromium imports from kernel32 besides the rest: the user's
//! languages, locked pages, and questions about power, packages, firmware and
//! priority boosts, most of which VEILOS has none of. Those fail and say so.

use nt_abi::awake;

use crate::util::WBuf;
use crate::{Bool, Handle};

const ERROR_NOT_SUPPORTED: u32 = 50;
const ERROR_INVALID_PARAMETER: u32 = 87;
const ERROR_INSUFFICIENT_BUFFER: u32 = 122;
const ERROR_NOT_FOUND: u32 = 1168;

fn error(e: u32) -> Bool {
    crate::SetLastError(e);
    0
}

// -----| languages: English (United States), as locale.rs has it |-----

/// The list of languages, each ended by a 0 and the list by another: by name,
/// or by number in hexadecimal.
unsafe fn languages(flags: u32, count: *mut u32, out: *mut u16, size: *mut u32) -> Bool {
    const BY_ID: u32 = 4;
    const BY_NAME: u32 = 8;
    if count.is_null() || size.is_null() || flags & BY_ID != 0 && flags & BY_NAME != 0 || out.is_null() && unsafe { *size } != 0 {
        return error(ERROR_INVALID_PARAMETER);
    }
    let text = if flags & BY_ID != 0 { "0409\0\0" } else { "en-US\0\0" };
    let room = unsafe { core::mem::replace(&mut *size, text.len() as u32) };
    unsafe { *count = 1 };
    if out.is_null() {
        return 1;
    }
    if (room as usize) < text.len() {
        return error(ERROR_INSUFFICIENT_BUFFER);
    }
    for (i, u) in text.encode_utf16().enumerate() {
        unsafe { *out.add(i) = u };
    }
    1
}

#[no_mangle]
pub unsafe extern "system" fn GetThreadPreferredUILanguages(flags: u32, count: *mut u32, out: *mut u16, size: *mut u32) -> Bool {
    // Also which to merge in, which come to the same: 0x10, 0x20 and 0x40.
    if flags & !0x7C != 0 {
        return error(ERROR_INVALID_PARAMETER);
    }
    unsafe { languages(flags, count, out, size) }
}

#[no_mangle]
pub unsafe extern "system" fn GetUserPreferredUILanguages(flags: u32, count: *mut u32, out: *mut u16, size: *mut u32) -> Bool {
    if flags & !0xC != 0 {
        return error(ERROR_INVALID_PARAMETER);
    }
    unsafe { languages(flags, count, out, size) }
}

// -----| memory |-----

/// Nothing is ever paged out, so a page that's there is locked: this brings
/// in the ones not touched yet.
#[no_mangle]
pub extern "system" fn VirtualLock(base: usize, size: usize) -> Bool {
    let Some(end) = base.checked_add(size).filter(|_| size != 0) else { return error(ERROR_INVALID_PARAMETER) };
    let mut at = base & !0xFFF;
    while at < end {
        // MEMORY_BASIC_INFORMATION: base, size at 24, state at 32, protection at 36.
        let mut info = [0u64; 6];
        if unsafe { crate::mem::VirtualQuery(at, info.as_mut_ptr() as *mut u8, 48) } == 0 {
            return 0;
        }
        let (state, protect) = (info[4] as u32, (info[4] >> 32) as u32);
        // Committed, and neither PAGE_NOACCESS nor PAGE_GUARD.
        if state != 0x1000 || protect & 0x101 != 0 {
            return error(998); // ERROR_NOACCESS
        }
        let next = end.min(info[0] as usize + info[3] as usize);
        while at < next {
            unsafe { core::ptr::read_volatile(at as *const u8) };
            at += 4096;
        }
    }
    1
}

/// The heap's lock is held only within a call; it can't be kept.
#[no_mangle]
pub extern "system" fn HeapLock(_heap: Handle) -> Bool {
    error(ERROR_NOT_SUPPORTED)
}

#[no_mangle]
pub extern "system" fn HeapUnlock(_heap: Handle) -> Bool {
    error(ERROR_NOT_SUPPORTED)
}

// -----| processes, threads and modules |-----

/// The scheduler never boosts a thread's priority: "disabled".
#[no_mangle]
pub unsafe extern "system" fn GetThreadPriorityBoost(_thread: Handle, disabled: *mut Bool) -> Bool {
    if disabled.is_null() {
        return error(ERROR_INVALID_PARAMETER);
    }
    unsafe { *disabled = 1 };
    1
}

#[no_mangle]
pub extern "system" fn SetProcessInformation(_process: Handle, _class: u32, _info: *const u8, _size: u32) -> Bool {
    error(ERROR_NOT_SUPPORTED)
}

/// (CreateToolhelp32Snapshot fails, so there's no snapshot to read.)
#[no_mangle]
pub extern "system" fn Module32FirstW(_snapshot: Handle, _entry: *mut u8) -> Bool {
    error(6) // ERROR_INVALID_HANDLE
}

#[no_mangle]
pub extern "system" fn Module32NextW(_snapshot: Handle, _entry: *mut u8) -> Bool {
    error(6)
}

#[no_mangle]
pub unsafe extern "system" fn QueryFullProcessImageNameA(process: Handle, flags: u32, out: *mut u8, size: *mut u32) -> Bool {
    if out.is_null() || size.is_null() {
        return error(ERROR_INVALID_PARAMETER);
    }
    let mut name = WBuf::new();
    let mut n = name.buf.len() as u32;
    unsafe {
        if crate::query::QueryFullProcessImageNameW(process, flags, name.buf.as_mut_ptr(), &mut n) == 0 {
            return 0;
        }
        if n >= *size {
            return error(ERROR_INSUFFICIENT_BUFFER);
        }
        *size = crate::util::narrow_out(&name.buf[..n as usize], out, *size);
    }
    1
}

/// DLLs are looked for beside the program and in system32, never in the
/// current directory: what an empty name asks for. No other folder can be
/// added.
#[no_mangle]
pub unsafe extern "system" fn SetDllDirectoryW(folder: *const u16) -> Bool {
    if folder.is_null() || unsafe { *folder } == 0 { 1 } else { error(ERROR_NOT_SUPPORTED) }
}

#[no_mangle]
pub unsafe extern "system" fn SetDllDirectoryA(folder: *const u8) -> Bool {
    if folder.is_null() || unsafe { *folder } == 0 { 1 } else { error(ERROR_NOT_SUPPORTED) }
}

/// The one session (ProcessIdToSessionId's).
#[no_mangle]
pub extern "system" fn WTSGetActiveConsoleSessionId() -> u32 {
    1
}

#[no_mangle]
pub unsafe extern "system" fn FindFirstFileExA(pattern: *const u8, _level: u32, data: *mut u8, _op: u32, _filter: usize, _flags: u32) -> Handle {
    unsafe { crate::file::FindFirstFileA(pattern, data) }
}

// -----| power, firmware, the console's display |-----

#[link(name = "ntdll", kind = "raw-dylib")]
unsafe extern "system" {
    fn NtSetThreadExecutionState(new: u32, previous: *mut u32) -> i32;
    fn VeilPowerRequest(op: u64, a: u64, b: u64) -> i32;
}

/// REASON_CONTEXT: Version (0), Flags, then the reason itself or where in a
/// module's resources it is, which isn't looked up: the request has none then.
#[no_mangle]
pub unsafe extern "system" fn PowerCreateRequest(context: *const u8) -> Handle {
    const SIMPLE_STRING: u32 = 1;
    const DETAILED_STRING: u32 = 2;
    let mut reason = 0u64;
    let known = !context.is_null() && unsafe {
        let [version, flags] = (context as *const [u32; 2]).read_unaligned();
        if flags == SIMPLE_STRING {
            reason = (context.add(8) as *const u64).read_unaligned();
        }
        version == 0 && matches!(flags, SIMPLE_STRING | DETAILED_STRING)
    };
    if !known {
        error(ERROR_INVALID_PARAMETER);
        return crate::INVALID_HANDLE_VALUE;
    }
    let mut handle: Handle = 0;
    if crate::check(unsafe { VeilPowerRequest(awake::CREATE, reason, &raw mut handle as u64) }) == 0 {
        return crate::INVALID_HANDLE_VALUE;
    }
    handle
}

/// The display on, or the PC up, until as many PowerClearRequests or until the
/// handle is closed.
#[no_mangle]
pub extern "system" fn PowerSetRequest(request: Handle, kind: u32) -> Bool {
    crate::check(unsafe { VeilPowerRequest(awake::SET, request, kind as u64) })
}

#[no_mangle]
pub extern "system" fn PowerClearRequest(request: Handle, kind: u32) -> Bool {
    crate::check(unsafe { VeilPowerRequest(awake::CLEAR, request, kind as u64) })
}

/// What the thread needs from now on (ES_CONTINUOUS), or as if the PC had been
/// touched. Gives what it was, or 0.
#[no_mangle]
pub extern "system" fn SetThreadExecutionState(state: u32) -> u32 {
    let mut previous = 0;
    if crate::check(unsafe { NtSetThreadExecutionState(state, &mut previous) }) == 0 { 0 } else { previous }
}

#[no_mangle]
pub extern "system" fn GetFirmwareType(_kind: *mut u32) -> Bool {
    error(ERROR_NOT_SUPPORTED)
}

/// Never full screen.
#[no_mangle]
pub unsafe extern "system" fn GetConsoleDisplayMode(mode: *mut u32) -> Bool {
    if mode.is_null() {
        return error(ERROR_INVALID_PARAMETER);
    }
    unsafe { *mode = 0 };
    1
}

// -----| packages: none is installed |-----

#[no_mangle]
pub unsafe extern "system" fn GetPackagesByPackageFamily(_family: *const u16, count: *mut u32, _names: *mut *mut u16, length: *mut u32, _buffer: *mut u16) -> u32 {
    if count.is_null() || length.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    unsafe {
        *count = 0;
        *length = 0;
    }
    0
}

#[no_mangle]
pub extern "system" fn GetPackagePathByFullName(_name: *const u16, _length: *mut u32, _path: *mut u16) -> u32 {
    ERROR_NOT_FOUND
}

// -----| power plans, profiles, handles |-----

/// STATUS_NOT_SUPPORTED: no battery or processor power tables.
#[no_mangle]
pub extern "system" fn CallNtPowerInformation(_level: u32, _in: *const u8, _in_size: u32, _out: *mut u8, _out_size: u32) -> i32 {
    crate::toolchain::VeilCngUnsupported()
}

#[no_mangle]
pub extern "system" fn PowerDeterminePlatformRoleEx(_version: u32) -> u32 {
    crate::umd::PowerDeterminePlatformRole()
}

#[no_mangle]
pub extern "system" fn PowerGetActiveScheme(_root: usize, _scheme: *mut *mut u8) -> u32 {
    ERROR_NOT_SUPPORTED
}

#[no_mangle]
pub extern "system" fn PowerReadACValue(_root: usize, _scheme: *const u8, _group: *const u8, _setting: *const u8, _kind: *mut u32, _out: *mut u8, _size: *mut u32) -> u32 {
    ERROR_NOT_SUPPORTED
}

#[no_mangle]
pub extern "system" fn PowerReadDCValue(_root: usize, _scheme: *const u8, _group: *const u8, _setting: *const u8, _kind: *mut u32, _out: *mut u8, _size: *mut u32) -> u32 {
    ERROR_NOT_SUPPORTED
}

/// The user's profile is a local one (0), not temporary, roaming or
/// mandatory.
#[no_mangle]
pub unsafe extern "system" fn GetProfileType(flags: *mut u32) -> Bool {
    if flags.is_null() {
        return error(ERROR_INVALID_PARAMETER);
    }
    unsafe { *flags = 0 };
    1
}

/// Do two handles of this process lead to the same object?
#[no_mangle]
pub unsafe extern "system" fn CompareObjectHandles(a: Handle, b: Handle) -> Bool {
    #[link(name = "ntdll", kind = "raw-dylib")]
    unsafe extern "system" {
        fn NtCompareObjects(a: Handle, b: Handle) -> i32;
    }
    crate::check(unsafe { NtCompareObjects(a, b) })
}

/// shlwapi's #437: a workstation (OS_PROFESSIONAL, 20) of the NT kind (1, 3),
/// of Windows 2000 (7), XP (18) or later; no server, no domain.
#[no_mangle]
pub extern "system" fn IsOS(what: u32) -> Bool {
    matches!(what, 1 | 3 | 7 | 18 | 20) as Bool
}

/// secur32's GetUserNameExW: "VEILOS\\user" (NameSamCompatible, 2). The other
/// forms are a domain's.
#[no_mangle]
pub unsafe extern "system" fn GetUserNameExW(form: u32, out: *mut u16, size: *mut u32) -> u8 {
    const ERROR_MORE_DATA: u32 = 234;
    const ERROR_NONE_MAPPED: u32 = 1332;
    if size.is_null() {
        return error(ERROR_INVALID_PARAMETER) as u8;
    }
    if form != 2 {
        return error(ERROR_NONE_MAPPED) as u8;
    }
    let mut name = WBuf::new();
    let mut part = [0u16; 257];
    let mut n = part.len() as u32;
    unsafe { crate::legacy::GetComputerNameW(part.as_mut_ptr(), &mut n) };
    name.extend(&part[..n as usize]);
    name.push(b'\\' as u16);
    n = part.len() as u32;
    unsafe { crate::support::GetUserNameW(part.as_mut_ptr(), &mut n) };
    name.extend(&part[..n as usize - 1]);
    let room = unsafe { *size } as usize;
    if out.is_null() || room <= name.len {
        unsafe { *size = name.len as u32 + 1 };
        return error(ERROR_MORE_DATA) as u8;
    }
    unsafe {
        core::ptr::copy_nonoverlapping(name.as_ptr(), out, name.len + 1);
        *size = name.len as u32;
    }
    1
}
