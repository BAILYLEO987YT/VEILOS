//! Strings and paths (W7): UNICODE_STRING helpers, DOS paths to NT paths,
//! the version, NtOpenFile, and the token and process calls VEILOS answers
//! simply (no security tokens yet).

use core::ptr::read_unaligned;
use nt_abi::pipe as np;
use nt_abi::{layout, status, NtStatus};

/// A system call stub as the function it is.
macro_rules! stub {
    ($name:ident : $ty:ty) => {
        unsafe { core::mem::transmute::<*const (), $ty>(crate::$name as *const ()) }
    };
}

#[repr(C)]
pub struct UnicodeString {
    pub(crate) length: u16,
    pub(crate) maximum_length: u16,
    pub(crate) buffer: *mut u16,
}

fn heap() -> *mut crate::heap::Heap {
    let peb: u64;
    unsafe {
        core::arch::asm!("mov {}, gs:[0x60]", out(reg) peb, options(nostack, readonly));
        read_unaligned((peb + 0x30) as *const u64) as *mut crate::heap::Heap
    }
}

unsafe fn wlen(p: *const u16) -> usize {
    let mut n = 0;
    while unsafe { *p.add(n) } != 0 {
        n += 1;
    }
    n
}

#[no_mangle]
pub unsafe extern "system" fn RtlInitUnicodeString(s: *mut UnicodeString, text: *const u16) {
    let n = if text.is_null() { 0 } else { unsafe { wlen(text) } };
    unsafe {
        *s = UnicodeString { length: (n * 2) as u16, maximum_length: if text.is_null() { 0 } else { (n * 2 + 2) as u16 }, buffer: text as *mut u16 };
    }
}

#[no_mangle]
pub unsafe extern "system" fn RtlInitUnicodeStringEx(s: *mut UnicodeString, text: *const u16) -> NtStatus {
    unsafe { RtlInitUnicodeString(s, text) };
    status::SUCCESS
}

/// ANSI_STRING has the same shape with bytes.
#[no_mangle]
pub unsafe extern "system" fn RtlInitAnsiString(s: *mut UnicodeString, text: *const u8) {
    let mut n = 0;
    if !text.is_null() {
        while unsafe { *text.add(n) } != 0 {
            n += 1;
        }
    }
    unsafe {
        *s = UnicodeString { length: n as u16, maximum_length: if text.is_null() { 0 } else { (n + 1) as u16 }, buffer: text as *mut u16 };
    }
}

/// A heap copy of `units` as a UNICODE_STRING (NUL-terminated).
pub(crate) unsafe fn make(s: *mut UnicodeString, units: impl Iterator<Item = u16> + Clone) -> bool {
    let n = units.clone().count();
    let buf = unsafe { crate::RtlAllocateHeap(heap(), 0, (n + 1) * 2) } as *mut u16;
    if buf.is_null() {
        return false;
    }
    for (i, u) in units.enumerate() {
        unsafe { *buf.add(i) = u };
    }
    unsafe {
        *buf.add(n) = 0;
        *s = UnicodeString { length: (n * 2) as u16, maximum_length: (n * 2 + 2) as u16, buffer: buf };
    }
    true
}

#[no_mangle]
pub unsafe extern "system" fn RtlCreateUnicodeString(s: *mut UnicodeString, text: *const u16) -> u8 {
    let n = unsafe { wlen(text) };
    unsafe { make(s, core::slice::from_raw_parts(text, n).iter().copied()) as u8 }
}

#[no_mangle]
pub unsafe extern "system" fn RtlCreateUnicodeStringFromAsciiz(s: *mut UnicodeString, text: *const u8) -> u8 {
    let mut n = 0;
    while unsafe { *text.add(n) } != 0 {
        n += 1;
    }
    unsafe { make(s, core::slice::from_raw_parts(text, n).iter().map(|&b| b as u16)) as u8 }
}

#[no_mangle]
pub unsafe extern "system" fn RtlFreeUnicodeString(s: *mut UnicodeString) {
    unsafe {
        if !(*s).buffer.is_null() {
            crate::RtlFreeHeap(heap(), 0, (*s).buffer as *mut u8);
        }
        *s = UnicodeString { length: 0, maximum_length: 0, buffer: core::ptr::null_mut() };
    }
}

#[no_mangle]
pub unsafe extern "system" fn RtlFreeAnsiString(s: *mut UnicodeString) {
    unsafe { RtlFreeUnicodeString(s) };
}

#[no_mangle]
pub extern "system" fn RtlFindLeastSignificantBit(set: u64) -> i8 {
    if set == 0 { -1 } else { set.trailing_zeros() as i8 }
}

#[no_mangle]
pub extern "system" fn RtlFindMostSignificantBit(set: u64) -> i8 {
    if set == 0 { -1 } else { 63 - set.leading_zeros() as i8 }
}

/// RTL_OSVERSIONINFOW: size, major, minor, build, platform, CSD.
#[no_mangle]
pub unsafe extern "system" fn RtlGetVersion(info: *mut u32) -> NtStatus {
    unsafe {
        let size = *info as usize;
        core::ptr::write_bytes((info as *mut u8).add(4), 0, size.saturating_sub(4));
        *info.add(1) = 10;
        *info.add(2) = 0;
        *info.add(3) = 19041;
        *info.add(4) = 2;
    }
    status::SUCCESS
}

/// RTL_UNLOAD_EVENT_TRACE: a DLL that was unloaded.
#[repr(C)]
struct Unloaded {
    base: u64,
    size: u64,
    sequence: u32,
    time_date_stamp: u32,
    checksum: u32,
    name: [u16; 32],
    version: [u32; 2],
}
const UNLOADED: usize = 64;
/// The last ones unloaded: none, since a DLL stays until its program ends
/// (kernel32's FreeLibrary). A crash reporter finds the list in its own
/// ntdll and reads it at the same place in the program that crashed.
static UNLOAD_TRACE: [Unloaded; UNLOADED] =
    [const { Unloaded { base: 0, size: 0, sequence: 0, time_date_stamp: 0, checksum: 0, name: [0; 32], version: [0; 2] } }; UNLOADED];
struct Shared<T>(T);
unsafe impl<T> Sync for Shared<T> {}
static UNLOAD_TRACE_AT: Shared<*const Unloaded> = Shared(UNLOAD_TRACE.as_ptr());
static UNLOAD_SIZE: u32 = core::mem::size_of::<Unloaded>() as u32;
static UNLOAD_COUNT: u32 = UNLOADED as u32;

/// Where the list's three facts are kept: the size of an entry, how many
/// there's room for, and the address of the first.
#[no_mangle]
pub unsafe extern "system" fn RtlGetUnloadEventTraceEx(size: *mut *const u32, count: *mut *const u32, trace: *mut *const u8) {
    unsafe {
        *size = &UNLOAD_SIZE;
        *count = &UNLOAD_COUNT;
        *trace = &raw const UNLOAD_TRACE_AT as *const u8;
    }
}

#[no_mangle]
pub extern "system" fn RtlGetUnloadEventTrace() -> *const u8 {
    UNLOAD_TRACE.as_ptr() as *const u8
}

/// What kind of device: Windows' version (four 16-bit parts), a desktop, and
/// no word on its form. Edge doesn't start without an answer.
#[no_mangle]
pub unsafe extern "system" fn RtlGetDeviceFamilyInfoEnum(version: *mut u64, family: *mut u32, form: *mut u32) {
    const DEVICEFAMILYINFOENUM_DESKTOP: u32 = 3;
    const DEVICEFAMILYDEVICEFORM_UNKNOWN: u32 = 0;
    unsafe {
        if !version.is_null() {
            *version = 10 << 48 | 19041 << 16 | 1;
        }
        if !family.is_null() {
            *family = DEVICEFAMILYINFOENUM_DESKTOP;
        }
        if !form.is_null() {
            *form = DEVICEFAMILYDEVICEFORM_UNKNOWN;
        }
    }
}

#[no_mangle]
pub unsafe extern "system" fn RtlGetNtVersionNumbers(major: *mut u32, minor: *mut u32, build: *mut u32) {
    unsafe {
        if !major.is_null() {
            *major = 10;
        }
        if !minor.is_null() {
            *minor = 0;
        }
        if !build.is_null() {
            *build = 19041 | 0xF000_0000;
        }
    }
}

// -----| DOS paths to NT paths |-----

/// The current directory (with its trailing backslash), from the process
/// parameters.
fn current_directory() -> &'static [u16] {
    unsafe {
        let peb: u64;
        core::arch::asm!("mov {}, gs:[0x60]", out(reg) peb, options(nostack, readonly));
        let pp = read_unaligned((peb + layout::PEB_PROCESS_PARAMETERS as u64) as *const u64);
        let us = pp + layout::PARAMS_CURRENT_DIRECTORY as u64;
        let len = read_unaligned(us as *const u16) as usize / 2;
        let buf = read_unaligned((us + 8) as *const u64) as *const u16;
        core::slice::from_raw_parts(buf, len)
    }
}

const SLASH: u16 = b'\\' as u16;

/// `dos` made absolute and normalised ("C:\dir\file"), in `out`. Returns
/// the length and where the last component starts.
pub(crate) fn full_dos_path(dos: &[u16], out: &mut [u16; 1024]) -> Option<(usize, usize)> {
    let mut n = 0;
    fn push(out: &mut [u16; 1024], u: u16, n: &mut usize) {
        if *n < out.len() - 1 {
            out[*n] = if u == b'/' as u16 { SLASH } else { u };
            *n += 1;
        }
    }
    let cwd = current_directory();
    let is_sep = |u: u16| u == SLASH || u == b'/' as u16;
    // The root ("C:\") and the rest.
    let rest: &[u16] = if dos.len() >= 2 && dos[1] == b':' as u16 {
        push(out, dos[0], &mut n);
        push(out, b':' as u16, &mut n);
        push(out, SLASH, &mut n);
        if dos.len() >= 3 && is_sep(dos[2]) {
            &dos[3..]
        } else {
            // "C:name": relative to the current directory if it's on C:.
            if cwd.len() > 3 && (cwd[0] | 0x20) == (dos[0] | 0x20) {
                for &u in &cwd[3..] {
                    push(out, u, &mut n);
                }
            }
            &dos[2..]
        }
    } else if !dos.is_empty() && is_sep(dos[0]) {
        for &u in cwd.iter().take(3) {
            push(out, u, &mut n);
        }
        &dos[1..]
    } else {
        for &u in cwd {
            push(out, u, &mut n);
        }
        dos
    };
    if n > 0 && out[n - 1] != SLASH {
        push(out, SLASH, &mut n);
    }
    // Components, with "." dropped and ".." going up (not above the root).
    for part in rest.split(|&u| is_sep(u)) {
        if part.is_empty() || part == [b'.' as u16] {
            continue;
        }
        if part == [b'.' as u16, b'.' as u16] {
            if n > 3 {
                n -= 1; // the trailing backslash
                while n > 3 && out[n - 1] != SLASH {
                    n -= 1;
                }
            }
            continue;
        }
        for &u in part {
            push(out, u, &mut n);
        }
        push(out, SLASH, &mut n);
    }
    // No trailing backslash unless the path is a root or ended with one.
    let trailing = rest.last().is_some_and(|&u| is_sep(u)) || n <= 3;
    if !trailing && n > 3 {
        n -= 1;
    }
    let last = out[..n].iter().rposition(|&u| u == SLASH).map_or(0, |i| i + 1);
    Some((n, last))
}

/// RTL_RELATIVE_NAME_U: RelativeName (UNICODE_STRING), ContainingDirectory, CurDirRef.
#[repr(C)]
pub struct RelativeName {
    relative: UnicodeString,
    directory: u64,
    reference: u64,
}

unsafe fn dos_to_nt(dos: *const u16, nt: *mut UnicodeString, part: *mut *mut u16, relative: *mut RelativeName) -> NtStatus {
    if dos.is_null() || nt.is_null() {
        return status::OBJECT_NAME_INVALID;
    }
    let src = unsafe { core::slice::from_raw_parts(dos, wlen(dos)) };
    let mut full = [0u16; 1024];
    let Some((len, last)) = full_dos_path(src, &mut full) else { return status::OBJECT_NAME_INVALID };
    let prefix: [u16; 4] = [SLASH, b'?' as u16, b'?' as u16, SLASH];
    if !unsafe { make(nt, prefix.iter().copied().chain(full[..len].iter().copied())) } {
        return status::NO_MEMORY;
    }
    unsafe {
        if !part.is_null() {
            *part = if last < len { (*nt).buffer.add(4 + last) } else { core::ptr::null_mut() };
        }
        if !relative.is_null() {
            core::ptr::write_bytes(relative as *mut u8, 0, core::mem::size_of::<RelativeName>());
        }
    }
    status::SUCCESS
}

#[no_mangle]
pub unsafe extern "system" fn RtlDosPathNameToNtPathName_U(dos: *const u16, nt: *mut UnicodeString, part: *mut *mut u16, relative: *mut RelativeName) -> u8 {
    (unsafe { dos_to_nt(dos, nt, part, relative) } == status::SUCCESS) as u8
}

#[no_mangle]
pub unsafe extern "system" fn RtlDosPathNameToNtPathName_U_WithStatus(dos: *const u16, nt: *mut UnicodeString, part: *mut *mut u16, relative: *mut RelativeName) -> NtStatus {
    unsafe { dos_to_nt(dos, nt, part, relative) }
}

#[no_mangle]
pub unsafe extern "system" fn RtlDosPathNameToRelativeNtPathName_U(dos: *const u16, nt: *mut UnicodeString, part: *mut *mut u16, relative: *mut RelativeName) -> u8 {
    unsafe { RtlDosPathNameToNtPathName_U(dos, nt, part, relative) }
}

#[no_mangle]
pub unsafe extern "system" fn RtlDosPathNameToRelativeNtPathName_U_WithStatus(dos: *const u16, nt: *mut UnicodeString, part: *mut *mut u16, relative: *mut RelativeName) -> NtStatus {
    unsafe { dos_to_nt(dos, nt, part, relative) }
}

#[no_mangle]
pub extern "system" fn RtlReleaseRelativeName(_relative: *mut RelativeName) {}

/// RtlGetFullPathName_U: the absolute DOS path, in bytes written.
#[no_mangle]
pub unsafe extern "system" fn RtlGetFullPathName_U(dos: *const u16, size: u32, out: *mut u16, part: *mut *mut u16) -> u32 {
    let src = unsafe { core::slice::from_raw_parts(dos, wlen(dos)) };
    let mut full = [0u16; 1024];
    let Some((len, last)) = full_dos_path(src, &mut full) else { return 0 };
    if (len + 1) * 2 > size as usize {
        return ((len + 1) * 2) as u32;
    }
    unsafe {
        core::ptr::copy_nonoverlapping(full.as_ptr(), out, len);
        *out.add(len) = 0;
        if !part.is_null() {
            *part = if last < len { out.add(last) } else { core::ptr::null_mut() };
        }
    }
    (len * 2) as u32
}

// -----| files, tokens, process |-----

/// NtSignalAndWaitForSingleObject(signal, wait, alertable, timeout*): an event
/// set, a mutex released or a semaphore's count raised by one, then the wait.
/// Two steps here: another thread can run between them.
#[no_mangle]
pub unsafe extern "system" fn NtSignalAndWaitForSingleObject(signal: u64, wait: u64, alertable: u8, timeout: *const i64) -> NtStatus {
    const RELEASE: u64 = 1;
    let set = stub!(NtSetEvent: unsafe extern "system" fn(u64, *mut i32) -> NtStatus);
    let mutex = stub!(VeilMutex: unsafe extern "system" fn(u64, u64, u64) -> NtStatus);
    let semaphore = stub!(NtReleaseSemaphore: unsafe extern "system" fn(u64, i32, *mut i32) -> NtStatus);
    let wait_for = stub!(NtWaitForSingleObject: unsafe extern "system" fn(u64, u8, *const i64) -> NtStatus);
    let not_that = |s: NtStatus| matches!(s, status::INVALID_HANDLE | status::OBJECT_TYPE_MISMATCH);
    unsafe {
        let mut s = set(signal, core::ptr::null_mut());
        if not_that(s) {
            s = mutex(RELEASE, signal, 0);
        }
        if not_that(s) {
            s = semaphore(signal, 1, core::ptr::null_mut());
        }
        if s != status::SUCCESS { s } else { wait_for(wait, alertable, timeout) }
    }
}

#[no_mangle]
pub unsafe extern "system" fn ZwSignalAndWaitForSingleObject(signal: u64, wait: u64, alertable: u8, timeout: *const i64) -> NtStatus {
    unsafe { NtSignalAndWaitForSingleObject(signal, wait, alertable, timeout) }
}

// There are no ALPC ports.

#[no_mangle]
pub extern "system" fn NtAlpcConnectPort(_port: *mut u64, _name: *const u8, _attrs: *const u8, _port_attrs: *const u8, _flags: u32, _sid: *const u8, _message: *mut u8, _length: *mut usize, _out: *mut u8, _in: *mut u8, _timeout: *const i64) -> NtStatus {
    status::NOT_IMPLEMENTED
}

/// OBJECT_ATTRIBUTES: Length, RootDirectory at 8, ObjectName at 16.
unsafe fn pipe_attrs(attrs: *const u8) -> (u64, &'static [u16]) {
    unsafe {
        let root = core::ptr::read_unaligned(attrs.add(8) as *const u64);
        let name = core::ptr::read_unaligned(attrs.add(16) as *const *const u8);
        if name.is_null() {
            return (root, &[]);
        }
        let len = core::ptr::read_unaligned(name as *const u16) as usize / 2;
        let buf = core::ptr::read_unaligned(name.add(8) as *const *const u16);
        (root, if len == 0 { &[] } else { core::slice::from_raw_parts(buf, len) })
    }
}

/// The kernel's name for a pipe, "\\\\.\\pipe\\NAME" and a NUL, if `name` (under
/// `root`) is one: relative to the pipe folder's handle, or under
/// \\Device\\NamedPipe\\ or \\??\\pipe\\.
fn pipe_full_name(root: u64, name: &[u16]) -> Option<[u16; 300]> {
    fn strip<'a>(n: &'a [u16], prefix: &[u8]) -> Option<&'a [u16]> {
        (n.len() > prefix.len() && n.iter().zip(prefix).all(|(&u, &b)| u < 0x80 && (u as u8).eq_ignore_ascii_case(&b))).then(|| &n[prefix.len()..])
    }
    // (The kernel sees to it that `root` is the folder's.)
    let rest = if root != 0 { name } else { strip(name, b"\\Device\\NamedPipe\\").or_else(|| strip(name, b"\\??\\pipe\\"))? };
    if rest.is_empty() || rest.len() > 280 {
        return None;
    }
    let mut out = [0u16; 300];
    let prefix = b"\\\\.\\pipe\\";
    for (o, &b) in out.iter_mut().zip(prefix) {
        *o = b as u16;
    }
    out[prefix.len()..prefix.len() + rest.len()].copy_from_slice(rest);
    Some(out)
}

fn veil_pipe() -> unsafe extern "system" fn(u64, u64, u64, u64) -> NtStatus {
    unsafe { core::mem::transmute(crate::VeilPipe as *const ()) }
}

/// A pipe end goes to children only with OBJ_INHERIT: a child holding the write
/// end of its own stdin would never see the end of it.
unsafe fn apply_inherit(handle: *mut u64, attrs: *const u8) {
    // OBJECT_ATTRIBUTES.Attributes, after the length, root and name.
    let inherit = !attrs.is_null() && unsafe { *(attrs.add(24) as *const u32) } & 2 != 0;
    let info = [inherit as u8, 0];
    type SetObject = unsafe extern "system" fn(u64, u32, *const u8, u32) -> NtStatus;
    let set: SetObject = unsafe { core::mem::transmute(crate::NtSetInformationObject as *const ()) };
    unsafe { set(*handle, 4, info.as_ptr(), 2) };
}

/// Named (under the pipe folder, as the MSYS2 runtime makes its pipes) or
/// nameless: then reached through this handle (NtOpenFile with it as root),
/// as Rust's standard library makes its pipes.
#[no_mangle]
pub unsafe extern "system" fn NtCreateNamedPipeFile(handle: *mut u64, access: u32, attrs: *const u8, iosb: *mut u64, share: u32, disposition: u32, options: u32, pipe_type: u32, read_mode: u32, completion: u32, max: u32, inbound: u32, outbound: u32, timeout: *const i64) -> NtStatus {
    let (root, name) = if attrs.is_null() { (0, &[][..]) } else { unsafe { pipe_attrs(attrs) } };
    let full = pipe_full_name(root, name);
    let args = np::PipeCreate {
        name: full.as_ref().map_or(0, |f| f.as_ptr() as u64),
        folder: if full.is_some() { root } else { 0 },
        security: if attrs.is_null() { 0 } else { unsafe { core::ptr::read_unaligned(attrs.add(32) as *const u64) } },
        access,
        share,
        disposition,
        options,
        message_type: pipe_type & 1, // (2: no clients from other machines)
        message_read: read_mode & 1,
        no_wait: completion & 1,
        max_instances: max,
        in_quota: inbound,
        out_quota: outbound,
        timeout: if timeout.is_null() { 500_000 } else { unsafe { *timeout }.unsigned_abs() },
    };
    let s = unsafe { veil_pipe()(np::CREATE, &args as *const np::PipeCreate as u64, handle as u64, 0) };
    if s == 0 {
        unsafe { apply_inherit(handle, attrs) };
        if !iosb.is_null() {
            unsafe {
                *iosb = 0;
                *iosb.add(1) = 2; // FILE_CREATED
            }
        }
    }
    s
}

/// The status behind the last error: not kept, so nothing to report.
#[no_mangle]
pub extern "system" fn RtlGetLastNtStatus() -> NtStatus {
    0
}

/// One packet: NtRemoveIoCompletionEx's, in its older form.
#[no_mangle]
pub unsafe extern "system" fn NtRemoveIoCompletion(port: u64, key: *mut u64, context: *mut u64, iosb: *mut nt_abi::IoStatusBlock, timeout: *const i64) -> NtStatus {
    type Remove = unsafe extern "system" fn(u64, *mut nt_abi::CompletionEntry, u32, *mut u32, *const i64, u8) -> NtStatus;
    let remove: Remove = unsafe { core::mem::transmute(crate::NtRemoveIoCompletionEx as *const ()) };
    let mut e = nt_abi::CompletionEntry::default();
    let mut n = 0;
    let s = unsafe { remove(port, &mut e, 1, &mut n, timeout, 0) };
    if s == status::SUCCESS {
        unsafe {
            *key = e.key;
            *context = e.context;
            *iosb = nt_abi::IoStatusBlock { status: e.status, information: e.information };
        }
    }
    s
}

#[no_mangle]
pub unsafe extern "system" fn ZwRemoveIoCompletion(port: u64, key: *mut u64, context: *mut u64, iosb: *mut nt_abi::IoStatusBlock, timeout: *const i64) -> NtStatus {
    unsafe { NtRemoveIoCompletion(port, key, context, iosb, timeout) }
}

// -----| what Bun-built programs (claude.exe) reach for |-----

const STATUS_INFO_LENGTH_MISMATCH: NtStatus = 0xC000_0004u32 as i32;

fn peb_u32(offset: u64) -> u32 {
    let peb: u64;
    unsafe {
        core::arch::asm!("mov {}, gs:[0x60]", out(reg) peb, options(nostack, readonly));
        read_unaligned((peb + offset) as *const u32)
    }
}

/// The address a syscall stub (crate root) is at, as a typed function.
/// NtQuerySystemInformation: basic information (0) and per-processor times
/// (8, all zero: no accounting yet). Other classes aren't kept.
#[no_mangle]
pub unsafe extern "system" fn NtQuerySystemInformation(class: u32, info: *mut u8, length: u32, ret: *mut u32) -> NtStatus {
    let cpus = peb_u32(0xB8).max(1);
    let need = match class {
        0 => 64,
        8 => 48 * cpus,
        _ => return status::INVALID_INFO_CLASS,
    };
    if !ret.is_null() {
        unsafe { *ret = need };
    }
    if length < need || info.is_null() {
        return STATUS_INFO_LENGTH_MISMATCH;
    }
    unsafe { core::ptr::write_bytes(info, 0, need as usize) };
    if class == 0 {
        let mut mem = [0u64; 2];
        let sysinfo = stub!(VeilSysInfo: unsafe extern "system" fn(u64, *mut u64, u64) -> NtStatus);
        unsafe { sysinfo(1, mem.as_mut_ptr(), 16) };
        let w32 = |o: usize, v: u32| unsafe { core::ptr::write_unaligned(info.add(o) as *mut u32, v) };
        let w64 = |o: usize, v: u64| unsafe { core::ptr::write_unaligned(info.add(o) as *mut u64, v) };
        w32(4, 156_250); // TimerResolution (100 ns units): 15.625 ms
        w32(8, 4096);
        w32(12, (mem[0] / 4096) as u32);
        w32(16, 1);
        w32(20, (mem[0] / 4096) as u32);
        w32(24, 0x1_0000);
        w64(32, 0x1_0000);
        w64(40, 0x7FFF_FFFE_FFFF);
        w64(48, if cpus >= 64 { u64::MAX } else { (1u64 << cpus) - 1 });
        unsafe { *info.add(56) = cpus as u8 };
    }
    status::SUCCESS
}

/// RtlWaitOnAddress(address, compare, size, timeout*): timeout in 100 ns
/// units, negative for relative (the only kind kept), null for forever.
#[no_mangle]
pub unsafe extern "system" fn RtlWaitOnAddress(addr: *const u8, compare: *const u8, size: usize, timeout: *const i64) -> NtStatus {
    let ms = if timeout.is_null() {
        u64::MAX
    } else {
        let t = unsafe { read_unaligned(timeout) };
        if t < 0 { (-t) as u64 / 10_000 } else { 0 }
    };
    let wait = stub!(VeilWaitAddress: unsafe extern "system" fn(u64, u64, u64, u64) -> NtStatus);
    unsafe { wait(addr as u64, compare as u64, size as u64, ms) }
}

#[no_mangle]
pub unsafe extern "system" fn RtlWakeAddressAll(addr: *const u8) {
    let wake = stub!(VeilWakeAddress: unsafe extern "system" fn(u64) -> NtStatus);
    unsafe { wake(addr as u64) };
}

#[no_mangle]
pub unsafe extern "system" fn RtlWakeAddressSingle(addr: *const u8) {
    let wake = stub!(VeilWakeAddress: unsafe extern "system" fn(u64) -> NtStatus);
    unsafe { wake(addr as u64) };
}

/// RtlExitUserProcess: the process ends with `code` (no DLL detach yet).
#[no_mangle]
pub unsafe extern "system" fn RtlExitUserProcess(code: u32) -> ! {
    loop {
        unsafe {
            core::arch::asm!("syscall", in("r10") u64::MAX, in("rdx") code as u64,
                inlateout("rax") nt_abi::sys::NT_TERMINATE_PROCESS as u64 => _, lateout("rcx") _, lateout("r11") _)
        };
    }
}

/// RtlFillMemory(destination, length, fill): note the order.
#[no_mangle]
pub unsafe extern "system" fn RtlFillMemory(dst: *mut u8, length: usize, fill: u8) {
    unsafe { core::ptr::write_bytes(dst, fill, length) };
}

/// VerSetConditionMask: three bits of condition for each VER_* type bit.
#[no_mangle]
pub extern "system" fn VerSetConditionMask(mask: u64, type_mask: u32, condition: u8) -> u64 {
    let mut m = mask;
    for i in 0..8 {
        if type_mask & (1 << i) != 0 {
            m |= ((condition & 7) as u64) << (i * 3);
        }
    }
    m
}

/// RtlAddGrowableFunctionTable: JIT code's unwind data. Kept nowhere yet
/// (exceptions don't unwind through JIT frames), so accepted and dropped.
#[no_mangle]
pub unsafe extern "system" fn RtlAddGrowableFunctionTable(table: *mut u64, _entries: *const u8, _count: u32, _max: u32, _base: u64, _end: u64) -> NtStatus {
    if !table.is_null() {
        unsafe { *table = 1 };
    }
    status::SUCCESS
}

#[no_mangle]
pub extern "system" fn RtlGrowFunctionTable(_table: u64, _count: u32) {}

#[no_mangle]
pub extern "system" fn RtlDeleteGrowableFunctionTable(_table: u64) {}
