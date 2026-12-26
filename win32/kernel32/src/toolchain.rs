//! What the Rust toolchain and git ask of the system, beyond the rest: pointer
//! encoding, randomness, memory figures, file locks and final paths.

use nt_abi::IoStatusBlock;

use crate::util::{widen, wstr};
use crate::{check, Bool, Handle};

const ERROR_NOT_SUPPORTED: u32 = 50;
const ERROR_INSUFFICIENT_BUFFER: u32 = 122;

// -----| small answers |-----

#[no_mangle]
pub extern "system" fn EncodePointer(p: usize) -> usize {
    p
}

#[no_mangle]
pub extern "system" fn DecodePointer(p: usize) -> usize {
    p
}

#[no_mangle]
pub extern "system" fn AreFileApisANSI() -> Bool {
    1
}

#[no_mangle]
pub unsafe extern "system" fn SetThreadErrorMode(_mode: u32, old: *mut u32) -> Bool {
    if !old.is_null() {
        unsafe { *old = 0 };
    }
    1
}

/// Guard pages aren't kept: the thread's stack is all committed anyway.
#[no_mangle]
pub unsafe extern "system" fn SetThreadStackGuarantee(size: *mut u32) -> Bool {
    if !size.is_null() {
        unsafe { *size = 0 };
    }
    1
}

#[no_mangle]
pub extern "system" fn GetCurrentProcessorNumber() -> u32 {
    let limit: u32;
    unsafe {
        core::arch::asm!("lsl {0:e}, {1:e}", out(reg) limit, in(reg) nt_abi::CPU_SEGMENT as u32, options(nomem, nostack));
    }
    limit - nt_abi::CPU_SEGMENT_LIMIT
}


#[no_mangle]
pub unsafe extern "system" fn IsWow64Process(_process: Handle, wow: *mut Bool) -> Bool {
    unsafe { *wow = 0 };
    1
}

#[no_mangle]
pub extern "system" fn FreeLibraryAndExitThread(_module: Handle, code: u32) -> ! {
    unsafe { crate::process::ExitThread(code) };
    #[allow(clippy::empty_loop)]
    loop {}
}

#[no_mangle]
pub extern "system" fn HeapCompact(_heap: Handle, _flags: u32) -> usize {
    1 << 20
}

#[no_mangle]
pub extern "system" fn HeapQueryInformation(_heap: Handle, _class: u32, _info: usize, _size: usize, _ret: usize) -> Bool {
    crate::SetLastError(ERROR_NOT_SUPPORTED);
    0
}

#[no_mangle]
pub unsafe extern "system" fn GetSystemTimes(idle: *mut u64, kernel: *mut u64, user: *mut u64) -> Bool {
    for p in [idle, kernel, user] {
        if !p.is_null() {
            unsafe { *p = 0 };
        }
    }
    1
}

/// Windows 10 passes every version check a program can ask of it.
#[no_mangle]
pub extern "system" fn VerSetConditionMask(mask: u64, _type_bit: u32, _condition: u8) -> u64 {
    mask
}

#[no_mangle]
pub extern "system" fn VerifyVersionInfoW(_info: usize, _types: u32, _mask: u64) -> Bool {
    1
}

#[no_mangle]
pub extern "system" fn VerifyVersionInfoA(_info: usize, _types: u32, _mask: u64) -> Bool {
    1
}

/// CT_CTYPE1 for ASCII; everything beyond counts as a letter.
#[no_mangle]
pub unsafe extern "system" fn GetStringTypeW(kind: u32, s: *const u16, len: i32, out: *mut u16) -> Bool {
    const CT_CTYPE1: u32 = 1;
    if kind != CT_CTYPE1 {
        crate::SetLastError(87);
        return 0;
    }
    let chars = if len < 0 { unsafe { wstr(s) } } else { unsafe { core::slice::from_raw_parts(s, len as usize) } };
    for (i, &c) in chars.iter().enumerate() {
        let bits: u16 = if c >= 0x80 {
            0x100
        } else {
            let b = c as u8;
            let mut v = 0;
            if b.is_ascii_uppercase() { v |= 0x001 | 0x100; }
            if b.is_ascii_lowercase() { v |= 0x002 | 0x100; }
            if b.is_ascii_digit() { v |= 0x004; }
            if b.is_ascii_whitespace() || b == 0x0B { v |= 0x008; }
            if b.is_ascii_punctuation() { v |= 0x010; }
            if b.is_ascii_control() { v |= 0x020; }
            if b == b' ' || b == b'\t' { v |= 0x040; }
            if b.is_ascii_hexdigit() { v |= 0x080; }
            v
        };
        unsafe { *out.add(i) = bits };
    }
    1
}

// -----| memory |-----

/// (total, free) bytes of memory, from the kernel.
pub(crate) fn memory() -> (u64, u64) {
    let m = memory_now();
    (m[0], m[1])
}

/// Memory: total and free bytes, then the most that can be committed, what is
/// by every program, and what is by this one.
fn memory_now() -> [u64; 5] {
    let mut m = [0u64; 5];
    unsafe { crate::VeilSysInfo(1, m.as_mut_ptr() as u64, 40) };
    m
}

/// MEMORYSTATUSEX: dwLength, load, then physical, page file, virtual pairs.
#[no_mangle]
pub unsafe extern "system" fn GlobalMemoryStatusEx(out: *mut u64) -> Bool {
    let [total, free, limit, committed, own] = memory_now();
    let address_space = 1u64 << 47;
    unsafe {
        let load = if total == 0 { 0 } else { 100 - free.saturating_mul(100) / total };
        *(out as *mut u32).add(1) = load as u32;
        *out.add(1) = total;
        *out.add(2) = free;
        // "Page file": how much can be committed, and how much more.
        *out.add(3) = limit;
        *out.add(4) = limit.saturating_sub(committed);
        *out.add(5) = address_space;
        *out.add(6) = address_space - own.min(address_space);
        *out.add(7) = 0;
    }
    1
}

/// PROCESS_MEMORY_COUNTERS: nothing is counted per process yet.
#[no_mangle]
pub unsafe extern "system" fn K32GetProcessMemoryInfo(_process: Handle, out: *mut u32, size: u32) -> Bool {
    unsafe {
        core::ptr::write_bytes(out as *mut u8, 0, size as usize);
        *out = size;
    }
    1
}

#[no_mangle]
pub unsafe extern "system" fn GetProcessMemoryInfo(process: Handle, out: *mut u32, size: u32) -> Bool {
    unsafe { K32GetProcessMemoryInfo(process, out, size) }
}

// -----| randomness |-----

fn random(out: *mut u8, len: usize) -> bool {
    unsafe { crate::VeilSysInfo(0, out as u64, len as u64) == 0 }
}

#[no_mangle]
pub extern "system" fn ProcessPrng(out: *mut u8, len: usize) -> Bool {
    random(out, len) as Bool
}

/// Called RtlGenRandom in the documentation.
#[no_mangle]
pub extern "system" fn SystemFunction036(out: *mut u8, len: u32) -> u8 {
    random(out, len as usize) as u8
}

// -----| crypto that isn't here |-----
//
// What a missing import answers is 0, which for CNG is STATUS_SUCCESS: libssh2
// (in curl) opened its algorithms, believed it, and went on with no handles.
// These say no instead, each in its family's way. Forwarders in bcrypt,
// crypt32, advapi32, wldap32 and iphlpapi point their missing functions here.

/// CNG (bcrypt): STATUS_NOT_SUPPORTED.
#[no_mangle]
pub extern "system" fn VeilCngUnsupported() -> i32 {
    0xC000_00BBu32 as i32
}

/// CryptoAPI and certificate functions: FALSE or NULL, ERROR_NOT_SUPPORTED.
#[no_mangle]
pub extern "system" fn VeilCryptUnsupported() -> usize {
    crate::SetLastError(50);
    0
}

/// CryptoAPI keys: none to import, encrypt with or destroy.
#[no_mangle]
pub extern "system" fn CryptImportKey(_prov: usize, _data: *const u8, _len: u32, _pub: usize, _flags: u32, key: *mut usize) -> i32 {
    if !key.is_null() {
        unsafe { *key = 0 };
    }
    VeilCryptUnsupported() as i32
}

#[no_mangle]
pub extern "system" fn CryptEncrypt(_key: usize, _hash: usize, _last: i32, _flags: u32, _data: *mut u8, _len: *mut u32, _size: u32) -> i32 {
    VeilCryptUnsupported() as i32
}

#[no_mangle]
pub extern "system" fn CryptDestroyKey(_key: usize) -> i32 {
    VeilCryptUnsupported() as i32
}

/// Calls that answer a Win32 error number (the firewall's Fwpm*, netapi32's
/// Net*): ERROR_NOT_SUPPORTED.
#[no_mangle]
pub extern "system" fn VeilErrorNotSupported() -> u32 {
    50
}

/// COM-style calls that answer an HRESULT (Uniscribe's Script*):
/// E_NOTIMPL, so callers take their own way.
#[no_mangle]
pub extern "system" fn VeilHresultNotImpl() -> i32 {
    0x8000_4001u32 as i32
}

/// The same for calls that hand out a handle: INVALID_HANDLE_VALUE.
#[no_mangle]
pub extern "system" fn VeilNoHandle() -> usize {
    crate::SetLastError(50);
    usize::MAX
}

/// The configuration manager's (cfgmgr32's CM_*): CR_CALL_NOT_IMPLEMENTED.
#[no_mangle]
pub extern "system" fn VeilNoConfigManager() -> u32 {
    0x20
}

/// The TPM's: TBS_E_TPM_NOT_FOUND.
#[no_mangle]
pub extern "system" fn VeilNoTpm() -> u32 {
    0x8028_400F
}

/// Key storage (ncrypt): NTE_NOT_SUPPORTED.
#[no_mangle]
pub extern "system" fn VeilNoKeyStorage() -> i32 {
    0x8009_0029u32 as i32
}

/// The ESE database's Jet*: JET_errFeatureNotAvailable.
#[no_mangle]
pub extern "system" fn VeilNoDatabase() -> i32 {
    -1001
}

/// Calls that answer -1 for an error (DeviceCapabilities).
#[no_mangle]
pub extern "system" fn VeilMinusOne() -> i32 {
    crate::SetLastError(50);
    -1
}

/// Media Foundation's clock: 100 ns since the system started.
#[no_mangle]
pub extern "system" fn MFGetSystemTime() -> i64 {
    crate::time::GetTickCount64() as i64 * 10_000
}

/// Freeing what a call that isn't supported never handed out: nothing to do.
#[no_mangle]
pub extern "system" fn VeilNothingToFree() -> u32 {
    0
}

/// LDAP calls that answer an error number: LDAP_NOT_SUPPORTED.
#[no_mangle]
pub extern "system" fn VeilLdapUnsupported() -> u32 {
    0x5C
}

#[no_mangle]
pub extern "system" fn BCryptGenRandom(_algorithm: usize, out: *mut u8, len: u32, _flags: u32) -> i32 {
    if random(out, len as usize) { 0 } else { 0xC000_0001u32 as i32 }
}

// -----| files |-----

/// Two halves, as Win32 passes a 64-bit number.
fn wide64(lo: u32, hi: u32) -> i64 {
    ((hi as u64) << 32 | lo as u64) as i64
}

#[no_mangle]
pub unsafe extern "system" fn LockFile(h: Handle, lo: u32, hi: u32, n_lo: u32, n_hi: u32) -> Bool {
    let (from, len) = (wide64(lo, hi), wide64(n_lo, n_hi));
    crate::iocp::request(h, 0, core::ptr::null_mut(), |event, context, iosb, _| unsafe {
        crate::NtLockFile(h, event, 0, context, iosb, &from, &len, 0, 1, 1)
    })
}

#[no_mangle]
pub unsafe extern "system" fn UnlockFile(h: Handle, lo: u32, hi: u32, n_lo: u32, n_hi: u32) -> Bool {
    let mut iosb = IoStatusBlock::default();
    check(unsafe { crate::NtUnlockFile(h, &mut iosb, &wide64(lo, hi), &wide64(n_lo, n_hi), 0) })
}

/// The range starts where the OVERLAPPED says. On a file opened for
/// overlapped I/O a lock that has to wait is ERROR_IO_PENDING.
#[no_mangle]
pub unsafe extern "system" fn LockFileEx(h: Handle, flags: u32, _reserved: u32, n_lo: u32, n_hi: u32, overlapped: usize) -> Bool {
    const FAIL_IMMEDIATELY: u32 = 1;
    const EXCLUSIVE: u32 = 2;
    if overlapped == 0 {
        return crate::fail(nt_abi::status::INVALID_PARAMETER);
    }
    let len = wide64(n_lo, n_hi);
    let (now, exclusive) = ((flags & FAIL_IMMEDIATELY != 0) as u8, (flags & EXCLUSIVE != 0) as u8);
    crate::iocp::request(h, overlapped, core::ptr::null_mut(), |event, context, iosb, from| unsafe {
        crate::NtLockFile(h, event, 0, context, iosb, from, &len, 0, now, exclusive)
    })
}

#[no_mangle]
pub unsafe extern "system" fn UnlockFileEx(h: Handle, _reserved: u32, n_lo: u32, n_hi: u32, overlapped: usize) -> Bool {
    if overlapped == 0 {
        return crate::fail(nt_abi::status::INVALID_PARAMETER);
    }
    let from = unsafe { *(overlapped as *const i64).add(2) };
    check(unsafe { crate::NtUnlockFile(h, overlapped as *mut IoStatusBlock, &from, &wide64(n_lo, n_hi), 0) })
}

/// The file again, with its own access, share mode and position. (Opened by
/// its name, so not once it has been deleted.)
#[no_mangle]
pub unsafe extern "system" fn ReOpenFile(h: Handle, access: u32, share: u32, flags: u32) -> Handle {
    let mut name = [0u16; 1024];
    let n = unsafe { GetFinalPathNameByHandleW(h, name.as_mut_ptr(), name.len() as u32, 0) } as usize;
    if n == 0 || n >= name.len() {
        return crate::INVALID_HANDLE_VALUE;
    }
    unsafe { crate::file::CreateFileW(name.as_ptr(), access, share, 0, 3, flags, 0) }
}

/// "\\?\C:\path" for VOLUME_NAME_DOS, what `fs::canonicalize` asks for. There's
/// one volume, so the other forms are the same path without a drive.
#[no_mangle]
pub unsafe extern "system" fn GetFinalPathNameByHandleW(h: Handle, out: *mut u16, cap: u32, flags: u32) -> u32 {
    const VOLUME_NAME_NONE: u32 = 4;
    // FILE_NAME_INFORMATION: length, then the name.
    let mut info = [0u8; 4 + 2 * 1024];
    let mut iosb = IoStatusBlock::default();
    let s = unsafe { crate::NtQueryInformationFile(h, &mut iosb, info.as_mut_ptr(), info.len() as u32, nt_abi::file::NAME_INFORMATION) };
    if check(s) == 0 {
        return 0;
    }
    let bytes = u32::from_le_bytes(info[0..4].try_into().unwrap()) as usize;
    let name = unsafe { core::slice::from_raw_parts(info.as_ptr().add(4) as *const u16, bytes / 2) };
    const PREFIX: [u16; 6] = [b'\\' as u16, b'\\' as u16, b'?' as u16, b'\\' as u16, b'C' as u16, b':' as u16];
    let prefix: &[u16] = if flags & VOLUME_NAME_NONE != 0 { &[] } else { &PREFIX };
    let total = prefix.len() + name.len();
    if cap as usize <= total {
        crate::SetLastError(ERROR_INSUFFICIENT_BUFFER);
        return total as u32 + 1;
    }
    unsafe {
        core::ptr::copy_nonoverlapping(prefix.as_ptr(), out, prefix.len());
        core::ptr::copy_nonoverlapping(name.as_ptr(), out.add(prefix.len()), name.len());
        *out.add(total) = 0;
    }
    total as u32
}

#[no_mangle]
pub unsafe extern "system" fn GetDiskFreeSpaceA(root: *const u8, spc: *mut u32, bps: *mut u32, free: *mut u32, total: *mut u32) -> Bool {
    let w = unsafe { widen(root) };
    unsafe { crate::system::GetDiskFreeSpaceW(if root.is_null() { core::ptr::null() } else { w.as_ptr() }, spc, bps, free, total) }
}

#[no_mangle]
pub unsafe extern "system" fn GetDiskFreeSpaceExA(root: *const u8, avail: *mut u64, total: *mut u64, free: *mut u64) -> Bool {
    let w = unsafe { widen(root) };
    unsafe { crate::system::GetDiskFreeSpaceExW(if root.is_null() { core::ptr::null() } else { w.as_ptr() }, avail, total, free) }
}

// -----| networking and security, until there are sockets (S4) |-----

/// Enough for a library that sets up networking whether or not it uses it.
/// WSADATA: wVersion, wHighVersion, then text.
#[no_mangle]
pub unsafe extern "system" fn WSAStartup(version: u16, data: *mut u8) -> i32 {
    if !data.is_null() {
        unsafe {
            core::ptr::write_bytes(data, 0, 408);
            *(data as *mut u16) = version.min(0x0202);
            *(data as *mut u16).add(1) = 0x0202;
        }
    }
    0
}

#[no_mangle]
pub extern "system" fn WSACleanup() -> i32 {
    0
}

static WSA_ERROR: core::sync::atomic::AtomicI32 = core::sync::atomic::AtomicI32::new(0);

#[no_mangle]
pub extern "system" fn WSAGetLastError() -> i32 {
    WSA_ERROR.load(core::sync::atomic::Ordering::Relaxed)
}

#[no_mangle]
pub extern "system" fn WSASetLastError(e: i32) {
    WSA_ERROR.store(e, core::sync::atomic::Ordering::Relaxed);
}

// -----| the profile folder |-----

/// userenv: the user's home.
#[no_mangle]
pub unsafe extern "system" fn GetUserProfileDirectoryW(_token: Handle, out: *mut u16, size: *mut u32) -> Bool {
    if size.is_null() {
        crate::SetLastError(87);
        return 0;
    }
    let mut home = [0u16; 260];
    let need = unsafe { crate::support::VeilHomeFolder(home.as_mut_ptr()) } + 1;
    let cap = unsafe { *size };
    unsafe { *size = need };
    if out.is_null() || cap < need {
        crate::SetLastError(ERROR_INSUFFICIENT_BUFFER);
        return 0;
    }
    unsafe { core::ptr::copy_nonoverlapping(home.as_ptr(), out, need as usize) };
    1
}

// -----| oleaut32: BSTRs, and no error objects |-----

#[no_mangle]
pub unsafe extern "system" fn SysAllocStringLen(s: *const u16, len: u32) -> *mut u16 {
    let block = unsafe { crate::mem::HeapAlloc(crate::mem::GetProcessHeap(), 0, 4 + (len as usize + 1) * 2) };
    if block.is_null() {
        return core::ptr::null_mut();
    }
    unsafe {
        *(block as *mut u32) = len * 2;
        let out = block.add(4) as *mut u16;
        if !s.is_null() {
            core::ptr::copy_nonoverlapping(s, out, len as usize);
        }
        *out.add(len as usize) = 0;
        out
    }
}

#[no_mangle]
pub unsafe extern "system" fn SysAllocString(s: *const u16) -> *mut u16 {
    if s.is_null() {
        return core::ptr::null_mut();
    }
    unsafe { SysAllocStringLen(s, crate::util::wlen(s) as u32) }
}

/// A BSTR of bytes, any number of them.
#[no_mangle]
pub unsafe extern "system" fn SysAllocStringByteLen(s: *const u8, len: u32) -> *mut u16 {
    let out = unsafe { SysAllocStringLen(core::ptr::null(), len.div_ceil(2)) };
    if !out.is_null() {
        unsafe {
            if len & 1 != 0 {
                *out.add(len as usize / 2) = 0; // The odd byte's neighbour.
            }
            if !s.is_null() {
                core::ptr::copy_nonoverlapping(s, out as *mut u8, len as usize);
            }
            *((out as *mut u8).sub(4) as *mut u32) = len;
        }
    }
    out
}

#[no_mangle]
pub unsafe extern "system" fn SysStringByteLen(s: *const u16) -> u32 {
    if s.is_null() { 0 } else { unsafe { *((s as *const u8).sub(4) as *const u32) } }
}

/// VARCMP_LT, _EQ or _GT (0, 1, 2); NULL is the empty string. NORM_IGNORECASE
/// (1) is the one flag that's kept.
#[no_mangle]
pub unsafe extern "system" fn VarBstrCmp(a: *const u16, b: *const u16, _locale: u32, flags: u32) -> i32 {
    let text = |s: *const u16| if s.is_null() { &[][..] } else { unsafe { core::slice::from_raw_parts(s, SysStringLen(s) as usize) } };
    let fold = |&c: &u16| if flags & 1 != 0 && (65..=90).contains(&c) { c + 32 } else { c };
    text(a).iter().map(fold).cmp(text(b).iter().map(fold)) as i32 + 1
}

/// `a` and `b` as one new BSTR; NULL is the empty string.
#[no_mangle]
pub unsafe extern "system" fn VarBstrCat(a: *const u16, b: *const u16, out: *mut *mut u16) -> i32 {
    if out.is_null() {
        return 0x8007_0057u32 as i32; // E_INVALIDARG
    }
    unsafe {
        let (left, right) = (SysStringByteLen(a) as usize, SysStringByteLen(b) as usize);
        let both = u32::try_from(left + right).map_or(core::ptr::null_mut(), |n| SysAllocStringByteLen(core::ptr::null(), n));
        *out = both;
        if both.is_null() {
            return 0x8007_000Eu32 as i32; // E_OUTOFMEMORY
        }
        if left != 0 {
            core::ptr::copy_nonoverlapping(a as *const u8, both as *mut u8, left);
        }
        if right != 0 {
            core::ptr::copy_nonoverlapping(b as *const u8, (both as *mut u8).add(left), right);
        }
    }
    0
}

/// No type libraries are registered: TYPE_E_LIBNOTREGISTERED.
#[no_mangle]
pub unsafe extern "system" fn LoadRegTypeLib(_id: *const u8, _major: u16, _minor: u16, _locale: u32, out: *mut usize) -> i32 {
    if !out.is_null() {
        unsafe { *out = 0 };
    }
    0x8002_801Du32 as i32
}

#[no_mangle]
pub unsafe extern "system" fn SysFreeString(s: *mut u16) {
    if !s.is_null() {
        unsafe { crate::mem::HeapFree(crate::mem::GetProcessHeap(), 0, (s as *mut u8).sub(4)) };
    }
}

#[no_mangle]
pub unsafe extern "system" fn SysStringLen(s: *const u16) -> u32 {
    if s.is_null() {
        return 0;
    }
    unsafe { *((s as *const u8).sub(4) as *const u32) / 2 }
}

#[no_mangle]
pub unsafe extern "system" fn GetErrorInfo(_reserved: u32, out: *mut usize) -> i32 {
    unsafe { *out = 0 };
    1 // S_FALSE: there isn't one.
}

#[no_mangle]
pub extern "system" fn SetErrorInfo(_reserved: u32, _info: usize) -> i32 {
    0
}

/// VARIANT: its type (vt) first; nothing in it yet.
#[no_mangle]
pub unsafe extern "system" fn VariantInit(v: *mut u8) {
    if !v.is_null() {
        unsafe { core::ptr::write_bytes(v, 0, 8) };
    }
}

const VT_BSTR: u16 = 8;
const VT_DISPATCH: u16 = 9;
const VT_UNKNOWN: u16 = 13;
const DISP_E_BADVARTYPE: i32 = 0x8002_0008u32 as i32;

/// Does a VARIANT of this type hold its value itself? (Empty, null, numbers,
/// dates, errors, booleans, decimals.) So does one that points to another's
/// (VT_BYREF).
fn plain(kind: u16) -> bool {
    kind & 0x4000 != 0 || matches!(kind, 0..=7 | 10 | 11 | 14 | 16..=23)
}

/// AddRef (1) or Release (2) an object.
pub unsafe fn count(object: *mut *const [usize; 3], method: usize) {
    if !object.is_null() {
        unsafe { core::mem::transmute::<usize, extern "system" fn(*mut *const [usize; 3]) -> u32>((**object)[method])(object) };
    }
}

const VT_ARRAY: u16 = 0x2000;

/// Frees what a VARIANT holds and leaves it empty.
#[no_mangle]
pub unsafe extern "system" fn VariantClear(v: *mut u8) -> i32 {
    if v.is_null() {
        return 0x8007_0057u32 as i32; // E_INVALIDARG
    }
    unsafe {
        match *(v as *const u16) {
            VT_BSTR => SysFreeString(*(v.add(8) as *const *mut u16)),
            VT_DISPATCH | VT_UNKNOWN => count(*(v.add(8) as *const *mut _), 2),
            k if plain(k) => {}
            k if k & VT_ARRAY != 0 => {
                let e = crate::safearray::SafeArrayDestroy(*(v.add(8) as *const *mut _));
                if e != 0 {
                    return e;
                }
            }
            _ => return DISP_E_BADVARTYPE,
        }
        core::ptr::write_bytes(v, 0, 8);
    }
    0
}

#[no_mangle]
pub unsafe extern "system" fn VariantCopy(to: *mut u8, from: *const u8) -> i32 {
    if core::ptr::eq(to, from) {
        return 0;
    }
    unsafe {
        let kind = *(from as *const u16);
        if !plain(kind) && kind & VT_ARRAY == 0 && !matches!(kind, VT_BSTR | VT_DISPATCH | VT_UNKNOWN) {
            return DISP_E_BADVARTYPE;
        }
        let e = VariantClear(to);
        if e != 0 {
            return e;
        }
        core::ptr::copy_nonoverlapping(from, to, 24);
        let value = to.add(8) as *mut *mut u16;
        match kind {
            VT_BSTR if !(*value).is_null() => {
                *value = SysAllocStringByteLen(*value as *const u8, SysStringByteLen(*value));
                if (*value).is_null() {
                    core::ptr::write_bytes(to, 0, 8);
                    return 0x8007_000Eu32 as i32; // E_OUTOFMEMORY
                }
            }
            VT_DISPATCH | VT_UNKNOWN => count(*value as *mut _, 1),
            k if !plain(k) && k & VT_ARRAY != 0 => {
                let e = crate::safearray::SafeArrayCopy(*value as *const _, value as *mut *mut _);
                if e != 0 {
                    core::ptr::write_bytes(to, 0, 8);
                    return e;
                }
            }
            _ => {}
        }
    }
    0
}

/// Winsock calls not offered: SOCKET_ERROR, WSAEOPNOTSUPP.
#[no_mangle]
pub extern "system" fn VeilSocketUnsupported() -> i32 {
    crate::SetLastError(10045);
    -1
}

/// LSA calls answer an NTSTATUS; this turns one into a Win32 error.
#[no_mangle]
pub extern "system" fn LsaNtStatusToWinError(status: i32) -> u32 {
    unsafe { crate::RtlNtStatusToDosError(status) }
}

// -----| LSA: a standalone machine, VEILOS, whose domain is the user's |-----

const LSA_HANDLE: usize = 0x4C5341; // "LSA": a pseudo handle

#[no_mangle]
pub unsafe extern "system" fn LsaOpenPolicy(_system: *const u8, _attrs: *const u8, _access: u32, out: *mut usize) -> i32 {
    if out.is_null() {
        return 0xC000_000Du32 as i32;
    }
    unsafe { *out = LSA_HANDLE };
    0
}

#[no_mangle]
pub extern "system" fn LsaClose(_h: usize) -> i32 {
    0
}

#[no_mangle]
pub unsafe extern "system" fn LsaFreeMemory(p: *mut u8) -> i32 {
    crate::mem::LocalFree(p);
    0
}

/// PolicyAccountDomainInformation (5): "VEILOS", S-1-5-21-1000-1000-1000.
/// PolicyPrimaryDomainInformation (3) and PolicyDnsDomainInformation (12):
/// in no domain, as a workgroup machine answers (WORKGROUP, empty DNS
/// names, no SID; strings are never NULL). One LocalAlloc block each.
#[no_mangle]
pub unsafe extern "system" fn LsaQueryInformationPolicy(h: usize, class: u32, out: *mut *mut u8) -> i32 {
    if h != LSA_HANDLE || out.is_null() {
        return 0xC000_0008u32 as i32;
    }
    const DOMAIN_SID: [u8; 24] = [1, 4, 0, 0, 0, 0, 0, 5, 21, 0, 0, 0, 0xE8, 3, 0, 0, 0xE8, 3, 0, 0, 0xE8, 3, 0, 0];
    fn wide<const N: usize>(s: &[u8; N]) -> [u16; N] {
        let mut w = [0u16; N];
        for (o, &b) in w.iter_mut().zip(s) {
            *o = b as u16;
        }
        w
    }
    let veilos = wide(b"VEILOS\0");
    let workgroup = wide(b"WORKGROUP\0");
    // Where each UNICODE_STRING (16 bytes) sits, and the SID pointer.
    let (fixed, strings, sid_at): (usize, &[(usize, &[u16])], Option<usize>) = match class {
        5 => (24, &[(0, &veilos[..])], Some(16)),
        3 => (24, &[(0, &workgroup[..])], None),
        12 => (72, &[(0, &workgroup[..]), (16, &[0u16][..]), (32, &[0u16][..])], None),
        _ => return 0xC000_0003u32 as i32, // STATUS_INVALID_INFO_CLASS
    };
    let text: usize = strings.iter().map(|(_, s)| s.len() * 2).sum();
    let size = fixed + text + 8 + DOMAIN_SID.len();
    let p = crate::mem::LocalAlloc(0x40, size);
    if p.is_null() {
        return 0xC000_0017u32 as i32;
    }
    unsafe {
        let mut at = fixed;
        for &(field, s) in strings {
            let buf = p.add(at);
            core::ptr::copy_nonoverlapping(s.as_ptr() as *const u8, buf, s.len() * 2);
            core::ptr::write_unaligned(p.add(field) as *mut u16, ((s.len() - 1) * 2) as u16);
            core::ptr::write_unaligned(p.add(field + 2) as *mut u16, (s.len() * 2) as u16);
            core::ptr::write_unaligned(p.add(field + 8) as *mut u64, buf as u64);
            at += s.len() * 2;
        }
        if let Some(field) = sid_at {
            let sid = p.add(at.next_multiple_of(8));
            core::ptr::copy_nonoverlapping(DOMAIN_SID.as_ptr(), sid, DOMAIN_SID.len());
            core::ptr::write_unaligned(p.add(field) as *mut u64, sid as u64);
        }
        *out = p;
    }
    0
}

/// propsys: which of two values comes first (-1, 0, 1). Of the same type, and
/// numbers, booleans or strings; anything else is -1, as Windows answers for
/// what can't be compared.
#[no_mangle]
pub unsafe extern "system" fn VariantCompare(a: *const u8, b: *const u8) -> i32 {
    use core::cmp::Ordering;
    unsafe {
        let kind = *(a as *const u16);
        if kind != *(b as *const u16) {
            return -1;
        }
        let (a, b) = (a.add(8), b.add(8));
        macro_rules! order {
            ($t:ty) => {
                (*(a as *const $t)).partial_cmp(&*(b as *const $t)).unwrap_or(Ordering::Less) as i32
            };
        }
        match kind {
            0 | 1 => 0,                                        // VT_EMPTY, VT_NULL
            2 | 11 => order!(i16),                             // VT_I2, VT_BOOL
            3 | 10 | 22 => order!(i32),                        // VT_I4, VT_ERROR, VT_INT
            4 => order!(f32),                                  // VT_R4
            5 | 7 => order!(f64),                              // VT_R8, VT_DATE
            6 | 20 => order!(i64),                             // VT_CY, VT_I8
            8 => VarBstrCmp(*(a as *const *const u16), *(b as *const *const u16), 0, 0) - 1, // VT_BSTR: VARCMP_LT, _EQ, _GT are 0, 1, 2
            16 => order!(i8),
            17 => order!(u8),
            18 => order!(u16),
            19 | 23 => order!(u32),
            21 => order!(u64),
            _ => -1,
        }
    }
}
