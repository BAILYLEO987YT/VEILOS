//! What Edge imports from kernel32, advapi32, shlwapi and COM besides what
//! Chromium does. What VEILOS has the parts for works; the rest fails and
//! says so.

use crate::time::SystemTime;
use crate::util::{wlen, wstr, WBuf};
use crate::{Bool, Handle};

type HResult = i32;

const ERROR_FILE_NOT_FOUND: u32 = 2;
const ERROR_NOT_SUPPORTED: u32 = 50;
const ERROR_INVALID_PARAMETER: u32 = 87;
const ERROR_INSUFFICIENT_BUFFER: u32 = 122;
const ERROR_MORE_DATA: u32 = 234;
const ERROR_NOT_FOUND: u32 = 1168;
const E_INVALIDARG: HResult = 0x8007_0057u32 as i32;
const CO_E_IIDSTRING: HResult = 0x8004_01F4u32 as i32;

fn error(e: u32) -> Bool {
    crate::SetLastError(e);
    0
}

// -----| DLL folders |-----

/// The folder SetDllDirectoryW added: never one (chromium.rs).
#[no_mangle]
pub unsafe extern "system" fn GetDllDirectoryW(size: u32, out: *mut u16) -> u32 {
    crate::SetLastError(0);
    if size == 0 || out.is_null() {
        return 1;
    }
    unsafe { *out = 0 };
    0
}

/// DLLs come from the program's folder and system32; no other can be added.
#[no_mangle]
pub extern "system" fn AddDllDirectory(_folder: *const u16) -> usize {
    error(ERROR_NOT_SUPPORTED) as usize
}

#[no_mangle]
pub extern "system" fn RemoveDllDirectory(_cookie: usize) -> Bool {
    error(ERROR_INVALID_PARAMETER)
}

// -----| packages: none is installed, and no program is in one |-----

const APPMODEL_ERROR_NO_PACKAGE: u32 = 15700;
const APPMODEL_ERROR_NO_APPLICATION: u32 = 15703;

#[no_mangle]
pub extern "system" fn GetCurrentPackagePath(_length: *mut u32, _path: *mut u16) -> u32 {
    APPMODEL_ERROR_NO_PACKAGE
}

#[no_mangle]
pub extern "system" fn GetPackageFamilyName(_process: Handle, _length: *mut u32, _name: *mut u16) -> u32 {
    APPMODEL_ERROR_NO_PACKAGE
}

#[no_mangle]
pub extern "system" fn GetApplicationUserModelId(_process: Handle, _length: *mut u32, _id: *mut u16) -> u32 {
    APPMODEL_ERROR_NO_APPLICATION
}

#[no_mangle]
pub unsafe extern "system" fn FindPackagesByPackageFamily(_family: *const u16, _filters: u32, count: *mut u32, _names: *mut *mut u16, length: *mut u32, _buffer: *mut u16, _properties: *mut u32) -> u32 {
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
pub extern "system" fn OpenPackageInfoByFullName(_name: *const u16, _reserved: u32, _info: *mut usize) -> u32 {
    ERROR_NOT_FOUND
}

/// `_info` is what OpenPackageInfoByFullName gives: nothing is one.
#[no_mangle]
pub extern "system" fn GetPackageApplicationIds(_info: usize, _length: *mut u32, _buffer: *mut u8, _count: *mut u32) -> u32 {
    ERROR_INVALID_PARAMETER
}

// -----| the computer, its memory and its programs |-----

/// `wide` in a caller's buffer of `size` characters, its NUL among them.
unsafe fn narrow_name(wide: &[u16], out: *mut u8, size: *mut u32) -> Bool {
    unsafe {
        let room = *size;
        if out.is_null() || room as usize <= wide.len() {
            *size = wide.len() as u32 + 1;
            return error(ERROR_MORE_DATA);
        }
        *size = crate::util::narrow_out(wide, out, room);
    }
    1
}

#[no_mangle]
pub unsafe extern "system" fn GetComputerNameExA(format: u32, out: *mut u8, size: *mut u32) -> Bool {
    if size.is_null() {
        return error(ERROR_INVALID_PARAMETER);
    }
    let mut name = [0u16; 256];
    let mut n = name.len() as u32;
    unsafe { crate::bun::GetComputerNameExW(format, name.as_mut_ptr(), &mut n) != 0 && narrow_name(&name[..n as usize], out, size) != 0 }.into()
}

/// secur32's.
#[no_mangle]
pub unsafe extern "system" fn GetUserNameExA(form: u32, out: *mut u8, size: *mut u32) -> u8 {
    if size.is_null() {
        return error(ERROR_INVALID_PARAMETER) as u8;
    }
    let mut name = [0u16; 520];
    let mut n = name.len() as u32;
    unsafe { crate::chromium::GetUserNameExW(form, name.as_mut_ptr(), &mut n) != 0 && narrow_name(&name[..n as usize], out, size) != 0 }.into()
}

/// The firmware's own table of memory modules isn't read.
#[no_mangle]
pub extern "system" fn GetPhysicallyInstalledSystemMemory(_kilobytes: *mut u64) -> Bool {
    error(ERROR_FILE_NOT_FOUND)
}

/// CreateMemoryResourceNotification makes none to ask about.
#[no_mangle]
pub extern "system" fn QueryMemoryResourceNotification(_notification: Handle, _state: *mut Bool) -> Bool {
    error(ERROR_INVALID_PARAMETER)
}

/// Memory in use is never written out to make room, so there's nothing to
/// take from a program.
#[no_mangle]
pub extern "system" fn K32EmptyWorkingSet(_process: Handle) -> Bool {
    error(ERROR_NOT_SUPPORTED)
}

/// Programs can't list the others (CreateToolhelp32Snapshot fails too).
#[no_mangle]
pub extern "system" fn K32EnumProcesses(_ids: *mut u32, _size: u32, _needed: *mut u32) -> Bool {
    error(ERROR_NOT_SUPPORTED)
}

/// Another program's file, by the volume's NT name.
#[no_mangle]
pub unsafe extern "system" fn K32GetProcessImageFileNameW(process: Handle, out: *mut u16, size: u32) -> u32 {
    const PROCESS_NAME_NATIVE: u32 = 1;
    let mut name = WBuf::new();
    let mut n = name.buf.len() as u32;
    unsafe {
        if crate::query::QueryFullProcessImageNameW(process, PROCESS_NAME_NATIVE, name.buf.as_mut_ptr(), &mut n) == 0 {
            return 0;
        }
        if out.is_null() || size <= n {
            return error(ERROR_INSUFFICIENT_BUFFER) as u32;
        }
        crate::util::wide_out(&name.buf[..n as usize], out, size)
    }
}

#[no_mangle]
pub unsafe extern "system" fn K32GetProcessImageFileNameA(process: Handle, out: *mut u8, size: u32) -> u32 {
    let mut name = [0u16; 520];
    let n = unsafe { K32GetProcessImageFileNameW(process, name.as_mut_ptr(), name.len() as u32) };
    if n == 0 {
        return 0;
    }
    if out.is_null() || size <= n {
        return error(ERROR_INSUFFICIENT_BUFFER) as u32;
    }
    unsafe { crate::util::narrow_out(&name[..n as usize], out, size) }
}

/// CreateThreadpoolWait makes none, so no callback of one can be running.
#[no_mangle]
pub extern "system" fn WaitForThreadpoolWaitCallbacks(_wait: *mut u8, _cancel: Bool) {}

/// Ends the program at once: no handler sees it.
#[no_mangle]
pub unsafe extern "system" fn RaiseFailFastException(record: *const u32, _context: *const u8, _flags: u32) {
    const STATUS_FAIL_FAST_EXCEPTION: u32 = 0xC000_0602;
    let code = if record.is_null() { STATUS_FAIL_FAST_EXCEPTION } else { unsafe { *record } };
    crate::process::TerminateProcess(crate::CURRENT_PROCESS, code);
}

#[no_mangle]
pub unsafe extern "system" fn GetSystemPreferredUILanguages(flags: u32, count: *mut u32, out: *mut u16, size: *mut u32) -> Bool {
    unsafe { crate::chromium::GetUserPreferredUILanguages(flags, count, out, size) }
}

/// version.dll's, where `flags` say which language's file to look in: there's
/// only the one.
#[no_mangle]
pub unsafe extern "system" fn GetFileVersionInfoSizeExW(_flags: u32, name: *const u16, handle: *mut u32) -> u32 {
    unsafe { crate::profile::GetFileVersionInfoSizeW(name, handle) }
}

#[no_mangle]
pub unsafe extern "system" fn GetFileVersionInfoExW(_flags: u32, name: *const u16, handle: u32, cap: u32, out: *mut u8) -> Bool {
    unsafe { crate::profile::GetFileVersionInfoW(name, handle, cap, out) }
}

// -----| newer names for older calls |-----

/// CREATEFILE2_EXTENDED_PARAMETERS: size, attributes, flags, security flags,
/// security attributes, template.
#[repr(C)]
pub struct CreateFile2 {
    size: u32,
    attributes: u32,
    flags: u32,
    qos: u32,
    security: usize,
    template: Handle,
}

#[no_mangle]
pub unsafe extern "system" fn CreateFile2(name: *const u16, access: u32, share: u32, creation: u32, more: *const CreateFile2) -> Handle {
    let (flags, security, template) = match unsafe { more.as_ref() } {
        Some(m) if (m.size as usize) < core::mem::size_of::<CreateFile2>() => {
            error(ERROR_INVALID_PARAMETER);
            return crate::INVALID_HANDLE_VALUE;
        }
        Some(m) => (m.attributes | m.flags | m.qos, m.security, m.template),
        None => (0, 0, 0),
    };
    unsafe { crate::file::CreateFileW(name, access, share, security, creation, flags, template) }
}

/// COPYFILE2_EXTENDED_PARAMETERS (size, flags, cancel, progress, context):
/// nothing is told of the progress.
#[no_mangle]
pub unsafe extern "system" fn CopyFile2(from: *const u16, to: *const u16, more: *const [usize; 4]) -> HResult {
    let (flags, cancel) = if more.is_null() { (0, 0) } else { unsafe { (((*more)[0] >> 32) as u32, (*more)[1]) } };
    if unsafe { crate::system::CopyFileExW(from, to, 0, 0, cancel as *mut Bool, flags) } != 0 {
        return 0;
    }
    0x8007_0000u32 as i32 | (crate::GetLastError() & 0xFFFF) as i32
}

/// (The attributes, such as which CPU to start on, are wishes.)
#[no_mangle]
pub unsafe extern "system" fn CreateRemoteThreadEx(process: Handle, sa: usize, stack: usize, start: u64, param: u64, flags: u32, _attributes: usize, tid: *mut u32) -> Handle {
    unsafe { crate::process::CreateRemoteThread(process, sa, stack, start, param, flags, tid) }
}

#[no_mangle]
pub unsafe extern "system" fn GetStringTypeExW(_locale: u32, kind: u32, s: *const u16, len: i32, out: *mut u16) -> Bool {
    unsafe { crate::toolchain::GetStringTypeW(kind, s, len, out) }
}

/// Its own folder is for programs running as SYSTEM, which none does.
#[no_mangle]
pub unsafe extern "system" fn GetTempPath2W(size: u32, out: *mut u16) -> u32 {
    unsafe { crate::file::GetTempPathW(size, out) }
}

/// Takes a path's last backslash, but not a root's: S_FALSE if it had none.
#[no_mangle]
pub unsafe extern "system" fn PathCchRemoveBackslash(path: *mut u16, _room: usize) -> HResult {
    if path.is_null() {
        return E_INVALIDARG;
    }
    unsafe {
        let n = wlen(path);
        PathRemoveBackslashW(path);
        (wlen(path) == n) as HResult
    }
}

/// Ends the program: `hr` is why.
#[no_mangle]
pub extern "system" fn RoFailFastWithErrorContext(hr: HResult) {
    crate::process::TerminateProcess(crate::CURRENT_PROCESS, hr as u32);
}

// -----| power and app states: nothing to be told of |-----

macro_rules! refused {
    ($($name:ident -> $kind:ty = $answer:expr;)*) => {$(
        #[no_mangle]
        pub extern "system" fn $name() -> $kind {
            $answer
        }
    )*};
}

refused! {
    PowerSettingRegisterNotification -> u32 = ERROR_NOT_SUPPORTED;
    PowerSettingUnregisterNotification -> u32 = ERROR_INVALID_PARAMETER;
    PowerRegisterForEffectivePowerModeNotifications -> HResult = 0x8000_4001u32 as i32;
    PowerUnregisterFromEffectivePowerModeNotifications -> HResult = E_INVALIDARG;
    RegisterAppStateChangeNotification -> u32 = ERROR_NOT_SUPPORTED;
    UnregisterAppStateChangeNotification -> () = ();
}

// -----| tokens and access lists |-----

/// Tokens with restricting SIDs can't be had (CreateRestrictedToken).
#[no_mangle]
pub extern "system" fn IsTokenRestricted(_token: Handle) -> Bool {
    error(0)
}

#[no_mangle]
pub unsafe extern "system" fn GetSidIdentifierAuthority(sid: *mut u8) -> *mut u8 {
    crate::SetLastError(0);
    unsafe { sid.add(2) }
}

// -----| COM |-----

/// As RoOriginateError: nobody is listening.
#[no_mangle]
pub extern "system" fn RoOriginateLanguageException(_hr: HResult, _msg: usize, _exception: usize) -> Bool {
    0
}

/// As CLSIDFromString, but for its error.
#[no_mangle]
pub unsafe extern "system" fn IIDFromString(s: *const u16, out: *mut [u8; 16]) -> HResult {
    if out.is_null() {
        return E_INVALIDARG;
    }
    if s.is_null() {
        unsafe { *out = [0; 16] };
        return 0;
    }
    if unsafe { crate::com::CLSIDFromString(s, out) } == 0 { 0 } else { CO_E_IIDSTRING }
}

// -----| shlwapi, oleaut32 |-----

/// Takes a path's last backslash, but not a root's. Where the path then ends,
/// or its last character if that wasn't one.
#[no_mangle]
pub unsafe extern "system" fn PathRemoveBackslashW(path: *mut u16) -> *mut u16 {
    const BACKSLASH: u16 = b'\\' as u16;
    if path.is_null() {
        return path;
    }
    let s = unsafe { wstr(path) };
    let n = s.len();
    if n == 0 {
        return path;
    }
    let root = n == 1 || n == 3 && s[1] == b':' as u16;
    let last = unsafe { path.add(n - 1) };
    if s[n - 1] == BACKSLASH && !root {
        unsafe { *last = 0 };
    }
    last
}

/// Takes the characters in `set` off both ends; whether there were any.
#[no_mangle]
pub unsafe extern "system" fn StrTrimW(text: *mut u16, set: *const u16) -> Bool {
    if text.is_null() || set.is_null() {
        return 0;
    }
    let n = unsafe { wlen(text) };
    let (s, set) = unsafe { (core::slice::from_raw_parts(text, n), wstr(set)) };
    let from = s.iter().position(|c| !set.contains(c)).unwrap_or(n);
    let to = s.iter().rposition(|c| !set.contains(c)).map_or(from, |i| i + 1);
    unsafe {
        core::ptr::copy(text.add(from), text, to - from);
        *text.add(to - from) = 0;
    }
    (to - from != n) as Bool
}

/// A VARIANT's date: days since 30 December 1899, the time of day in the
/// fraction (for dates before then too, whatever the sign), to the second.
#[no_mangle]
pub unsafe extern "system" fn VariantTimeToSystemTime(date: f64, out: *mut SystemTime) -> i32 {
    /// From 1 January 1601, in days.
    const EPOCH: i64 = 109_205;
    if out.is_null() || !(date > -657_435.0 && date < 2_958_466.0) {
        return 0;
    }
    let days = date as i64;
    let fraction = date - days as f64;
    let mut seconds = (if fraction < 0.0 { -fraction } else { fraction } * 86_400.0 + 0.5) as i64;
    let mut day = EPOCH + days;
    if seconds >= 86_400 {
        (seconds, day) = (seconds - 86_400, day + 1);
    }
    unsafe { *out = crate::time::from_days(day, seconds) };
    1
}

// -----| shlwapi's, most of them by number |-----

const E_FAIL: HResult = 0x8000_4005u32 as i32;
const E_NOT_SUFFICIENT_BUFFER: HResult = 0x8007_007Au32 as i32;

/// The languages for a web request: the user's setting, else English (United
/// States), as locale.rs has it. `len` is characters: the room, then the
/// text's own.
#[no_mangle]
pub unsafe extern "system" fn GetAcceptLanguagesW(out: *mut u16, len: *mut u32) -> HResult {
    const HKEY_CURRENT_USER: Handle = 0x8000_0001;
    const RRF_RT_REG_SZ: u32 = 2;
    if out.is_null() || len.is_null() || unsafe { *len } == 0 {
        return E_FAIL;
    }
    let (mut key, mut value) = (WBuf::new(), WBuf::new());
    key.push_str("Software\\Microsoft\\Internet Explorer\\International");
    value.push_str("AcceptLanguage");
    let mut text = [0u16; 512];
    let mut size = core::mem::size_of_val(&text) as u32;
    let found = unsafe { crate::registry::RegGetValueW(HKEY_CURRENT_USER, key.as_ptr(), value.as_ptr(), RRF_RT_REG_SZ, core::ptr::null_mut(), text.as_mut_ptr() as *mut u8, &mut size) } == 0;
    if !found || text[0] == 0 {
        for (to, u) in text.iter_mut().zip("en-US\0".encode_utf16()) {
            *to = u;
        }
    }
    let n = unsafe { wlen(text.as_ptr()) };
    unsafe {
        if n >= *len as usize {
            return E_NOT_SUFFICIENT_BUFFER;
        }
        *len = crate::util::wide_out(&text[..n], out, *len);
    }
    0
}

#[no_mangle]
pub unsafe extern "system" fn GetAcceptLanguagesA(out: *mut u8, len: *mut u32) -> HResult {
    if out.is_null() || len.is_null() || unsafe { *len } == 0 {
        return E_FAIL;
    }
    let mut wide = [0u16; 512];
    let mut n = unsafe { *len }.min(wide.len() as u32);
    let hr = unsafe { GetAcceptLanguagesW(wide.as_mut_ptr(), &mut n) };
    if hr == 0 {
        unsafe { *len = crate::util::narrow_out(&wide[..n as usize], out, *len) };
    }
    hr
}

/// "@file,-7" is string 7 of that file (a comment may follow a semicolon);
/// any other text is itself. Strings of packages ("@{...}") aren't found, as
/// there are none.
#[no_mangle]
pub unsafe extern "system" fn SHLoadIndirectString(source: *const u16, out: *mut u16, room: u32, _reserved: usize) -> HResult {
    const LOAD_LIBRARY_AS_DATAFILE: u32 = 2;
    if source.is_null() || out.is_null() || room == 0 {
        return E_INVALIDARG;
    }
    let s = unsafe { wstr(source) };
    if s.first() != Some(&(b'@' as u16)) {
        // Cut to fit, and ended, saying so.
        let n = s.len().min(room as usize - 1);
        unsafe {
            core::ptr::copy(source, out, n);
            *out.add(n) = 0;
        }
        return if n < s.len() { E_NOT_SUFFICIENT_BUFFER } else { 0 };
    }
    let Some(comma) = s.iter().rposition(|&c| c == b',' as u16) else { return E_FAIL };
    let digits = s[comma + 1..].strip_prefix(&[b'-' as u16]).unwrap_or(&[]);
    let digits = &digits[..digits.iter().position(|&c| c == b';' as u16).unwrap_or(digits.len())];
    if digits.is_empty() || digits.len() > 5 || digits.iter().any(|c| !(b'0' as u16..=b'9' as u16).contains(c)) {
        return E_FAIL;
    }
    let id = digits.iter().fold(0, |n, &c| n * 10 + (c - b'0' as u16) as u32);
    let (mut name, mut file) = (WBuf::new(), WBuf::new());
    name.extend(&s[1..comma]);
    unsafe {
        let n = crate::env::ExpandEnvironmentStringsW(name.as_ptr(), file.buf.as_mut_ptr(), file.buf.len() as u32) as usize;
        if n == 0 || n > file.buf.len() {
            return E_FAIL;
        }
        let module = crate::module::LoadLibraryExW(file.buf.as_ptr(), 0, LOAD_LIBRARY_AS_DATAFILE);
        if module == 0 {
            return E_FAIL;
        }
        let n = crate::resource::LoadStringW(module, id, out, room as i32);
        crate::module::FreeLibrary(module);
        if n == 0 { E_FAIL } else { 0 }
    }
}

type Object = *mut *const usize;

/// Method `n` of a COM object, as `F`.
macro_rules! method {
    ($object:expr, $n:expr, ($($a:ty),*) -> $r:ty) => {
        core::mem::transmute::<usize, unsafe extern "system" fn(Object, $($a),*) -> $r>(*(*$object).add($n))
    };
}

unsafe fn query(object: Object, iid: &[u8; 16]) -> Result<Object, HResult> {
    let mut out: Object = core::ptr::null_mut();
    let hr = unsafe { method!(object, 0, (*const [u8; 16], *mut Object) -> HResult)(object, iid, &mut out) };
    if hr < 0 || out.is_null() { Err(if hr < 0 { hr } else { E_FAIL }) } else { Ok(out) }
}

unsafe fn release(object: Object) {
    unsafe { method!(object, 2, () -> u32)(object) };
}

/// The window of an object that has one (IOleWindow).
#[no_mangle]
pub unsafe extern "system" fn IUnknown_GetWindow(object: Object, hwnd: *mut u64) -> HResult {
    const IID_IOLEWINDOW: [u8; 16] = [0x14, 1, 0, 0, 0, 0, 0, 0, 0xC0, 0, 0, 0, 0, 0, 0, 0x46];
    if object.is_null() || hwnd.is_null() {
        return E_FAIL;
    }
    unsafe {
        *hwnd = 0;
        match query(object, &IID_IOLEWINDOW) {
            Ok(w) => {
                let hr = method!(w, 3, (*mut u64) -> HResult)(w, hwnd);
                release(w);
                hr
            }
            Err(e) => e,
        }
    }
}

/// Have `sink` told of `source`'s events of the kind `events`, or no longer.
/// `point`, if asked for, gets where it was done.
#[no_mangle]
pub unsafe extern "system" fn ConnectToConnectionPoint(sink: Object, events: *const [u8; 16], connect: Bool, source: Object, cookie: *mut u32, point: *mut Object) -> HResult {
    // {B196B284-BAB4-101A-B69C-00AA00341D07}
    const IID_ICONNECTIONPOINTCONTAINER: [u8; 16] = [0x84, 0xB2, 0x96, 0xB1, 0xB4, 0xBA, 0x1A, 0x10, 0xB6, 0x9C, 0, 0xAA, 0, 0x34, 0x1D, 7];
    unsafe {
        if !point.is_null() {
            *point = core::ptr::null_mut();
        }
        if source.is_null() || cookie.is_null() || events.is_null() || connect != 0 && sink.is_null() {
            return E_FAIL;
        }
        let all = match query(source, &IID_ICONNECTIONPOINTCONTAINER) {
            Ok(c) => c,
            Err(e) => return e,
        };
        let mut at: Object = core::ptr::null_mut();
        let mut hr = method!(all, 4, (*const [u8; 16], *mut Object) -> HResult)(all, events, &mut at);
        release(all);
        if hr < 0 || at.is_null() {
            return if hr < 0 { hr } else { E_FAIL };
        }
        if connect != 0 {
            hr = method!(at, 5, (Object, *mut u32) -> HResult)(at, sink, cookie);
        } else {
            hr = method!(at, 6, (u32) -> HResult)(at, *cookie);
            if hr >= 0 {
                *cookie = 0;
            }
        }
        if hr >= 0 && !point.is_null() {
            *point = at;
        } else {
            release(at);
        }
        hr
    }
}
