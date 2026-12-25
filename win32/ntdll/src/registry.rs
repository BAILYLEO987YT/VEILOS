//! The registry through ntdll: Nt*Key over the kernel's one store
//! (`VEIL_REG`, the same as kernel32's Reg* calls use), with NT's names for
//! keys (`\REGISTRY\MACHINE\...`), and NT's answers.
//!
//! Handles from here and from RegOpenKeyEx are the same thing, and NtClose
//! closes both. Access masks and security descriptors aren't looked at: the
//! registry has one user, who may do anything in it.

use core::ptr::{read_unaligned, write_unaligned};

use nt_abi::reg::{self, RegCall};
use nt_abi::{status, NtStatus};

use crate::rtl::UnicodeString;

const HKEY_LOCAL_MACHINE: u64 = 0x8000_0002;
const HKEY_USERS: u64 = 0x8000_0003;

const STATUS_BUFFER_OVERFLOW: NtStatus = 0x8000_0005u32 as i32;
const STATUS_OBJECT_PATH_SYNTAX_BAD: NtStatus = 0xC000_003Bu32 as i32;
const STATUS_CANNOT_DELETE: NtStatus = 0xC000_0121u32 as i32;
const STATUS_KEY_DELETED: NtStatus = 0xC000_017Cu32 as i32;
const STATUS_UNSUCCESSFUL: NtStatus = 0xC000_0001u32 as i32;

const ERROR_FILE_NOT_FOUND: i32 = 2;
const ERROR_ACCESS_DENIED: i32 = 5;

fn run(c: &mut RegCall) -> i32 {
    let call: unsafe extern "system" fn(*mut RegCall) -> i32 = unsafe { core::mem::transmute(crate::VeilReg as *const ()) };
    unsafe { call(c) }
}

/// The kernel's Win32 error as an NTSTATUS.
fn nt(e: i32) -> NtStatus {
    match e {
        0 => status::SUCCESS,
        ERROR_FILE_NOT_FOUND => status::OBJECT_NAME_NOT_FOUND,
        ERROR_ACCESS_DENIED => status::ACCESS_DENIED,
        6 => status::INVALID_HANDLE,
        87 => status::INVALID_PARAMETER,
        998 => status::ACCESS_VIOLATION,
        1018 => STATUS_KEY_DELETED,
        _ => STATUS_UNSUCCESSFUL,
    }
}

unsafe fn units<'a>(s: *const UnicodeString) -> &'a [u16] {
    unsafe {
        if s.is_null() || (*s).buffer.is_null() {
            return &[];
        }
        core::slice::from_raw_parts((*s).buffer, (*s).length as usize / 2)
    }
}

/// `path` without `prefix` (ASCII, any case), if it starts with that and ends
/// there or goes on with a backslash.
fn below<'a>(path: &'a [u16], prefix: &str) -> Option<&'a [u16]> {
    let n = prefix.len();
    if path.len() < n || !path[..n].iter().zip(prefix.bytes()).all(|(&u, b)| u < 0x80 && (u as u8).eq_ignore_ascii_case(&b)) {
        return None;
    }
    match path.get(n) {
        None => Some(&[]),
        Some(&c) if c == b'\\' as u16 => Some(&path[n + 1..]),
        _ => None,
    }
}

/// The key and the path under it that OBJECT_ATTRIBUTES name: RootDirectory
/// at 8, ObjectName at 16.
unsafe fn place<'a>(attrs: *const u8) -> Result<(u64, &'a [u16]), NtStatus> {
    if attrs.is_null() {
        return Err(status::ACCESS_VIOLATION);
    }
    let (root, name) = unsafe { (read_unaligned(attrs.add(8) as *const u64), units(read_unaligned(attrs.add(16) as *const *const UnicodeString))) };
    if root != 0 {
        // Under an open key: the name can't be a whole path as well.
        return if name.first() == Some(&(b'\\' as u16)) { Err(STATUS_OBJECT_PATH_SYNTAX_BAD) } else { Ok((root, name)) };
    }
    if let Some(rest) = below(name, "\\REGISTRY\\MACHINE") {
        return Ok((HKEY_LOCAL_MACHINE, rest));
    }
    if let Some(rest) = below(name, "\\REGISTRY\\USER") {
        return Ok((HKEY_USERS, rest));
    }
    Err(if name.first() == Some(&(b'\\' as u16)) { status::OBJECT_NAME_NOT_FOUND } else { STATUS_OBJECT_PATH_SYNTAX_BAD })
}

unsafe fn open(out: *mut u64, attrs: *const u8, op: u32, flags: u32) -> Result<u32, NtStatus> {
    if out.is_null() {
        return Err(status::ACCESS_VIOLATION);
    }
    let (key, name) = unsafe { place(attrs)? };
    let mut c = RegCall { op, flags, key, name: name.as_ptr() as u64, name_len: name.len() as u32, ..RegCall::default() };
    match run(&mut c) {
        0 => {
            unsafe { write_unaligned(out, c.out_key) };
            Ok(c.flags)
        }
        e => Err(nt(e)),
    }
}

#[no_mangle]
pub unsafe extern "system" fn NtOpenKey(out: *mut u64, _access: u32, attrs: *const u8) -> NtStatus {
    unsafe { open(out, attrs, reg::OPEN, 0) }.err().unwrap_or(status::SUCCESS)
}

/// NtOpenKeyEx: with REG_OPTION_* flags. Backup access and links are what they
/// ask for, and neither is kept here.
#[no_mangle]
pub unsafe extern "system" fn NtOpenKeyEx(out: *mut u64, access: u32, attrs: *const u8, _options: u32) -> NtStatus {
    unsafe { NtOpenKey(out, access, attrs) }
}

/// NtCreateKey: opens the key, or makes it if the one it goes in exists.
/// `disposition`: 1 made, 2 opened. Every key is kept, volatile ones too.
#[no_mangle]
pub unsafe extern "system" fn NtCreateKey(out: *mut u64, _access: u32, attrs: *const u8, _index: u32, _class: *const u8, _options: u32, disposition: *mut u32) -> NtStatus {
    match unsafe { open(out, attrs, reg::CREATE, reg::CREATE_LAST_ONLY) } {
        Ok(how) => {
            if !disposition.is_null() {
                unsafe { write_unaligned(disposition, how) };
            }
            status::SUCCESS
        }
        Err(s) => s,
    }
}

/// NtDeleteKey: the key an open handle is to, if nothing's under it.
#[no_mangle]
pub extern "system" fn NtDeleteKey(key: u64) -> NtStatus {
    match run(&mut RegCall { op: reg::DELETE_KEY, key, ..RegCall::default() }) {
        ERROR_ACCESS_DENIED => STATUS_CANNOT_DELETE,
        ERROR_FILE_NOT_FOUND => STATUS_KEY_DELETED,
        e => nt(e),
    }
}

/// NtQueryValueKey(key, name, class, info*, length, result_length*): the
/// basic, full and partial KEY_VALUE_*_INFORMATION, and the two aligned forms.
#[no_mangle]
pub unsafe extern "system" fn NtQueryValueKey(key: u64, name: *const UnicodeString, class: u32, info: *mut u8, len: u32, ret: *mut u32) -> NtStatus {
    const BASIC: u32 = 0;
    const FULL: u32 = 1;
    const PARTIAL: u32 = 2;
    const FULL_ALIGN64: u32 = 3;
    const PARTIAL_ALIGN64: u32 = 4;
    let name = unsafe { units(name) };
    let ask = |data: u64, room: u32| {
        let mut c = RegCall {
            op: reg::QUERY_VALUE,
            key,
            name: name.as_ptr() as u64,
            name_len: name.len() as u32,
            data,
            data_len: room,
            ..RegCall::default()
        };
        (run(&mut c), c.kind, c.data_len)
    };
    // How big it is, then the value itself, which may have grown meanwhile.
    let (e, _, mut size) = ask(0, 0);
    if e != 0 {
        return nt(e);
    }
    let heap = crate::process_heap();
    let mut data = unsafe { crate::RtlAllocateHeap(heap, 0, size.max(1) as usize) };
    let kind = loop {
        if data.is_null() {
            return status::NO_MEMORY;
        }
        let (e, k, n) = ask(data as u64, size);
        size = n;
        match e {
            0 => break k,
            234 => {
                unsafe { crate::RtlFreeHeap(heap, 0, data) };
                data = unsafe { crate::RtlAllocateHeap(heap, 0, size as usize) };
            }
            e => {
                unsafe { crate::RtlFreeHeap(heap, 0, data) };
                return nt(e);
            }
        }
    };
    let name_bytes = name.len() as u32 * 2;
    let align = if matches!(class, FULL_ALIGN64) { 8 } else { 4 };
    let data_at = (20 + name_bytes).next_multiple_of(align);
    // The fixed part's words, where the name goes, and where the data does.
    let (head, name_at, data_at): (&[u32], Option<u32>, Option<u32>) = match class {
        BASIC => (&[0, kind, name_bytes], Some(12), None),
        FULL | FULL_ALIGN64 => (&[0, kind, data_at, size, name_bytes], Some(20), Some(data_at)),
        PARTIAL => (&[0, kind, size], None, Some(12)),
        PARTIAL_ALIGN64 => (&[kind, size], None, Some(8)),
        _ => {
            unsafe { crate::RtlFreeHeap(heap, 0, data) };
            return status::INVALID_PARAMETER;
        }
    };
    let whole = match data_at {
        Some(at) => at + size,
        None => 12 + name_bytes,
    };
    unsafe {
        if !ret.is_null() {
            write_unaligned(ret, whole);
        }
        let fixed = head.len() as u32 * 4;
        let s = if len < fixed || info.is_null() {
            status::BUFFER_TOO_SMALL
        } else {
            // As much as there's room for.
            let put = |at: u32, from: *const u8, n: u32| {
                core::ptr::copy_nonoverlapping(from, info.add(at as usize), n.min(len.saturating_sub(at)) as usize);
            };
            put(0, head.as_ptr() as *const u8, fixed);
            if let Some(at) = name_at {
                put(at, name.as_ptr() as *const u8, name_bytes);
            }
            if let Some(at) = data_at.filter(|&at| at < len) {
                put(at, data, size);
            }
            if len < whole { STATUS_BUFFER_OVERFLOW } else { status::SUCCESS }
        };
        crate::RtlFreeHeap(heap, 0, data);
        s
    }
}

#[no_mangle]
pub unsafe extern "system" fn NtSetValueKey(key: u64, name: *const UnicodeString, _index: u32, kind: u32, data: *const u8, len: u32) -> NtStatus {
    let name = unsafe { units(name) };
    nt(run(&mut RegCall {
        op: reg::SET_VALUE,
        key,
        name: name.as_ptr() as u64,
        name_len: name.len() as u32,
        kind,
        data: data as u64,
        data_len: len,
        ..RegCall::default()
    }))
}

#[no_mangle]
pub unsafe extern "system" fn NtDeleteValueKey(key: u64, name: *const UnicodeString) -> NtStatus {
    let name = unsafe { units(name) };
    nt(run(&mut RegCall { op: reg::DELETE_VALUE, key, name: name.as_ptr() as u64, name_len: name.len() as u32, ..RegCall::default() }))
}

/// RtlFormatCurrentUserKeyPath(path*): NT's name for HKEY_CURRENT_USER, for
/// the caller to free with RtlFreeUnicodeString.
#[no_mangle]
pub unsafe extern "system" fn RtlFormatCurrentUserKeyPath(path: *mut UnicodeString) -> NtStatus {
    if path.is_null() {
        return status::ACCESS_VIOLATION;
    }
    let text = "\\REGISTRY\\USER\\".encode_utf16().chain(nt_abi::USER_SID_TEXT.encode_utf16());
    if unsafe { crate::rtl::make(path, text) } { status::SUCCESS } else { status::NO_MEMORY }
}

macro_rules! zw {
    ($($zw:ident = $nt:ident($($a:ident: $t:ty),*);)*) => {$(
        #[no_mangle]
        pub unsafe extern "system" fn $zw($($a: $t),*) -> NtStatus {
            #[allow(unused_unsafe)]
            unsafe { $nt($($a),*) }
        }
    )*};
}

zw! {
    ZwOpenKey = NtOpenKey(out: *mut u64, access: u32, attrs: *const u8);
    ZwOpenKeyEx = NtOpenKeyEx(out: *mut u64, access: u32, attrs: *const u8, options: u32);
    ZwCreateKey = NtCreateKey(out: *mut u64, access: u32, attrs: *const u8, index: u32, class: *const u8, options: u32, disposition: *mut u32);
    ZwDeleteKey = NtDeleteKey(key: u64);
    ZwDeleteValueKey = NtDeleteValueKey(key: u64, name: *const UnicodeString);
    ZwQueryValueKey = NtQueryValueKey(key: u64, name: *const UnicodeString, class: u32, info: *mut u8, len: u32, ret: *mut u32);
    ZwSetValueKey = NtSetValueKey(key: u64, name: *const UnicodeString, index: u32, kind: u32, data: *const u8, len: u32);
}
