//! Shell items: a file or folder as an object (IShellItem) and lists of them
//! (IShellItemArray), which the file dialogs give their answers as. An item
//! is its path: the shell's other places (Control Panel, libraries) and its
//! property system aren't here, so there's no IShellItem2.

use alloc::string::String;
use alloc::vec::Vec;
use core::cell::Cell;
use core::ptr::null_mut;

use crate::com::*;
use crate::wstr;

const IID_ITEM: Guid = Guid(0x43826D1E, 0xE718, 0x42EE, [0xBC, 0x55, 0xA1, 0xE2, 0x61, 0xC3, 0x7B, 0xFE]);
const IID_ARRAY: Guid = Guid(0xB63EA76D, 0x1F85, 0x456F, [0xA1, 0x9C, 0x48, 0x15, 0x9E, 0xFA, 0x85, 0x8B]);
const IID_ENUM: Guid = Guid(0x70629033, 0xE363, 0x4A28, [0xA5, 0x67, 0x0D, 0xB7, 0x80, 0x06, 0xE6, 0xD7]);

const S_FALSE: HResult = 1;
const E_OUTOFMEMORY: HResult = 0x8007_000Eu32 as i32;
const MK_E_NOOBJECT: HResult = 0x8004_01E5u32 as i32;

pub const FOLDER: u32 = 0x10; // FILE_ATTRIBUTE_DIRECTORY
pub const NONE: u32 = u32::MAX;

#[link(name = "kernel32", kind = "raw-dylib")]
unsafe extern "system" {
    fn GetFileAttributesW(name: *const u16) -> u32;
    fn GetFullPathNameW(name: *const u16, len: u32, buf: *mut u16, part: *mut *mut u16) -> u32;
    fn GetLastError() -> u32;
    fn CompareStringOrdinal(a: *const u16, an: i32, b: *const u16, bn: i32, ignore_case: i32) -> i32;
}

pub fn z(s: &[u16]) -> Vec<u16> {
    s.iter().copied().chain([0]).collect()
}
pub fn attributes(path: &[u16]) -> u32 {
    unsafe { GetFileAttributesW(z(path).as_ptr()) }
}
/// The whole path a name stands for, without a separator at its end.
pub fn full(name: &[u16]) -> Vec<u16> {
    let name = z(name);
    let mut full = alloc::vec![0u16; unsafe { GetFullPathNameW(name.as_ptr(), 0, null_mut(), null_mut()) } as usize + 1];
    let n = unsafe { GetFullPathNameW(name.as_ptr(), full.len() as u32, full.as_mut_ptr(), null_mut()) } as usize;
    if n == 0 || n >= full.len() {
        return name[..name.len() - 1].to_vec();
    }
    full.truncate(n);
    if n > 3 && full[n - 1] == b'\\' as u16 {
        full.pop();
    }
    full
}
/// A copy of the text for CoTaskMemFree.
pub unsafe fn text_out(s: &[u16], out: *mut *mut u16) -> HResult {
    unsafe {
        let p = crate::CoTaskMemAlloc((s.len() + 1) * 2) as *mut u16;
        if p.is_null() {
            return E_OUTOFMEMORY;
        }
        core::ptr::copy_nonoverlapping(z(s).as_ptr(), p, s.len() + 1);
        *out = p;
    }
    S_OK
}

/// The interface `iid` of a new object, or nothing of it.
pub unsafe fn answer<T>(made: *mut Obj<T>, iid: *const Guid, out: *mut *mut Head) -> HResult {
    unsafe {
        let hr = query(made as *mut Head, iid, out);
        release(made as *mut Head);
        hr
    }
}

// -----| IShellItem |-----

pub type Path = Vec<u16>;
type This = *mut Obj<Path>;

static ITEM: Kind = Kind::of::<Path, 8>(&[IID_ITEM], &ITEM_V);
static ITEM_V: Vtbl<8> = vtbl!(missing!("IShellItem::BindToHandler"), parent, display_name, item_attributes, compare);

/// Where the last name in a path starts.
pub fn name_start(p: &[u16]) -> usize {
    p.iter().rposition(|&c| c == b'\\' as u16).map_or(0, |i| i + 1)
}

unsafe extern "system" fn parent(this: This, out: *mut This) -> HResult {
    if out.is_null() {
        return E_POINTER;
    }
    unsafe {
        *out = null_mut();
        let p = &(*this).body;
        let at = name_start(p);
        if at == 0 || at == p.len() {
            return MK_E_NOOBJECT; // a drive
        }
        // "C:\" keeps its separator.
        *out = new(&ITEM, p[..if at <= 3 { at } else { at - 1 }].to_vec());
    }
    S_OK
}

unsafe extern "system" fn display_name(this: This, form: u32, out: *mut *mut u16) -> HResult {
    if out.is_null() {
        return E_POINTER;
    }
    let p = unsafe { &(*this).body };
    let s = match form {
        // SIGDN_FILESYSPATH, DESKTOPABSOLUTEPARSING, DESKTOPABSOLUTEEDITING
        0x8005_8000 | 0x8002_8000 | 0x8004_C000 => p.clone(),
        0x8006_8000 => url(p), // SIGDN_URL
        // The name in its folder, however it's to be shown.
        0 | 0x8008_0001 | 0x8003_1001 | 0x8007_C001 | 0x8009_4001 | 0x8001_8001 => match name_start(p) {
            at if at == p.len() => p.clone(),
            at => p[at..].to_vec(),
        },
        _ => return E_INVALIDARG,
    };
    unsafe { text_out(&s, out) }
}

/// The path as a file: URL.
fn url(p: &[u16]) -> Vec<u16> {
    let mut u = String::from("file:///");
    for b in String::from_utf16_lossy(p).bytes() {
        match b {
            b'\\' => u.push('/'),
            b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' | b'/' | b':' | b'!' | b'$' | b'&' | b'\'' | b'(' | b')' | b'+' | b',' | b';' | b'=' | b'@' => u.push(b as char),
            _ => {
                u.push('%');
                for n in [b >> 4, b & 15] {
                    u.push(b"0123456789ABCDEF"[n as usize] as char);
                }
            }
        }
    }
    u.encode_utf16().collect()
}

/// The SFGAO_* of a path: part of the file system, and a folder (which may
/// hold others) or a stream.
pub fn shell_attributes(p: &[u16]) -> u32 {
    const FILESYSTEM: u32 = 0x4000_0000;
    const IS_FOLDER: u32 = 0x2000_0000 | 0x1000_0000 | 0x8;
    const STREAM: u32 = 0x40_0000;
    match attributes(p) {
        NONE => FILESYSTEM,
        a if a & FOLDER != 0 => FILESYSTEM | IS_FOLDER,
        _ => FILESYSTEM | STREAM,
    }
}

unsafe extern "system" fn item_attributes(this: This, mask: u32, out: *mut u32) -> HResult {
    if out.is_null() {
        return E_POINTER;
    }
    let have = unsafe { shell_attributes(&(*this).body) } & mask;
    unsafe { *out = have };
    if have == mask { S_OK } else { S_FALSE }
}

unsafe extern "system" fn compare(this: This, other: *mut (), _hint: u32, order: *mut i32) -> HResult {
    if other.is_null() || order.is_null() {
        return E_POINTER;
    }
    type Name = unsafe extern "system" fn(*mut (), u32, *mut *mut u16) -> HResult;
    unsafe {
        let mut text = null_mut();
        let hr = method::<Name>(other, 5)(other, 0x8005_8000, &mut text);
        if hr < 0 {
            return hr;
        }
        let b = wstr(text);
        crate::CoTaskMemFree(text as *mut u8);
        let a = &(*this).body;
        *order = CompareStringOrdinal(a.as_ptr(), a.len() as i32, b.as_ptr(), b.len() as i32, 1) - 2;
        if *order == 0 { S_OK } else { S_FALSE }
    }
}

/// A path as an item, with one reference, the caller's.
pub fn of_path(p: Path) -> *mut Head {
    new(&ITEM, p) as *mut Head
}

/// Do two paths name the same file (their case aside)?
pub unsafe fn same_path(a: &[u16], b: &[u16]) -> bool {
    unsafe { CompareStringOrdinal(a.as_ptr(), a.len() as i32, b.as_ptr(), b.len() as i32, 1) == 2 }
}

/// A path as an item, whether or not it's there. For comdlg32: Save As names
/// files that aren't yet.
#[no_mangle]
pub unsafe extern "system" fn VeilShellItem(path: *const u16, iid: *const Guid, out: *mut *mut Head) -> HResult {
    unsafe { answer(new(&ITEM, wstr(path)), iid, out) }
}

#[no_mangle]
pub unsafe extern "system" fn SHCreateItemFromParsingName(path: *const u16, _bc: usize, iid: *const Guid, out: *mut *mut Head) -> HResult {
    if out.is_null() {
        return E_POINTER;
    }
    unsafe { *out = null_mut() };
    if path.is_null() {
        return E_INVALIDARG;
    }
    unsafe {
        if GetFileAttributesW(path) == NONE {
            return 0x8007_0000u32 as i32 | (GetLastError() & 0xFFFF) as i32;
        }
        let mut full = alloc::vec![0u16; GetFullPathNameW(path, 0, null_mut(), null_mut()) as usize + 1];
        let n = GetFullPathNameW(path, full.len() as u32, full.as_mut_ptr(), null_mut()) as usize;
        if n == 0 || n >= full.len() {
            return E_INVALIDARG;
        }
        full.truncate(n);
        if n > 3 && full[n - 1] == b'\\' as u16 {
            full.pop();
        }
        answer(new(&ITEM, full), iid, out)
    }
}

/// A known folder (SHGetKnownFolderPath) as a shell item.
#[no_mangle]
pub unsafe extern "system" fn SHGetKnownFolderItem(id: *const [u8; 16], flags: u32, token: u64, iid: *const Guid, out: *mut *mut Head) -> HResult {
    if out.is_null() {
        return E_POINTER;
    }
    unsafe {
        *out = null_mut();
        let mut path = null_mut();
        let hr = crate::SHGetKnownFolderPath(id, flags, token, &mut path);
        if hr < 0 {
            return hr;
        }
        let hr = SHCreateItemFromParsingName(path, 0, iid, out);
        crate::CoTaskMemFree(path as _);
        hr
    }
}

// -----| IShellItemArray and IEnumShellItems |-----

static ARRAY: Kind = Kind::of::<Vec<Path>, 10>(&[IID_ARRAY], &ARRAY_V);
static ARRAY_V: Vtbl<10> = vtbl!(
    missing!("IShellItemArray::BindToHandler"),
    missing!("IShellItemArray::GetPropertyStore"),
    missing!("IShellItemArray::GetPropertyDescriptionList"),
    array_attributes,
    array_count,
    array_item,
    array_enum,
);

unsafe extern "system" fn array_attributes(this: *mut Obj<Vec<Path>>, how: u32, mask: u32, out: *mut u32) -> HResult {
    if out.is_null() {
        return E_POINTER;
    }
    let list = unsafe { &(*this).body };
    let each = list.iter().map(|p| shell_attributes(p));
    // SIATTRIBFLAGS_OR (2): what any has; else what they all have.
    let have = mask & if how & 3 == 2 { each.fold(0, |a, b| a | b) } else { each.fold(NONE, |a, b| a & b) };
    unsafe { *out = have };
    if have == mask { S_OK } else { S_FALSE }
}
unsafe extern "system" fn array_count(this: *mut Obj<Vec<Path>>, out: *mut u32) -> HResult {
    if out.is_null() {
        return E_POINTER;
    }
    unsafe {
        let list = &(*this).body;
        *out = list.len() as u32;
    }
    S_OK
}
unsafe extern "system" fn array_item(this: *mut Obj<Vec<Path>>, i: u32, out: *mut This) -> HResult {
    if out.is_null() {
        return E_POINTER;
    }
    unsafe {
        *out = null_mut();
        let list = &(*this).body;
        let Some(p) = list.get(i as usize) else { return E_INVALIDARG };
        *out = new(&ITEM, p.clone());
    }
    S_OK
}

struct Walk {
    list: Vec<Path>,
    at: Cell<usize>,
}
static WALK: Kind = Kind::of::<Walk, 7>(&[IID_ENUM], &WALK_V);
static WALK_V: Vtbl<7> = vtbl!(walk_next, walk_skip, walk_reset, walk_clone);

unsafe extern "system" fn array_enum(this: *mut Obj<Vec<Path>>, out: *mut *mut Obj<Walk>) -> HResult {
    unsafe {
        let list = &(*this).body;
        give(out, &WALK, Walk { list: list.clone(), at: Cell::new(0) })
    }
}
unsafe extern "system" fn walk_next(this: *mut Obj<Walk>, n: u32, out: *mut This, got: *mut u32) -> HResult {
    if out.is_null() || (got.is_null() && n != 1) {
        return E_POINTER;
    }
    unsafe {
        let w = &(*this).body;
        let mut given = 0;
        while given < n && w.at.get() < w.list.len() {
            *out.add(given as usize) = new(&ITEM, w.list[w.at.get()].clone());
            w.at.set(w.at.get() + 1);
            given += 1;
        }
        if !got.is_null() {
            *got = given;
        }
        if given == n { S_OK } else { S_FALSE }
    }
}
unsafe extern "system" fn walk_skip(this: *mut Obj<Walk>, n: u32) -> HResult {
    unsafe {
        let w = &(*this).body;
        let to = w.at.get().saturating_add(n as usize);
        w.at.set(to.min(w.list.len()));
        if to <= w.list.len() { S_OK } else { S_FALSE }
    }
}
unsafe extern "system" fn walk_reset(this: *mut Obj<Walk>) -> HResult {
    unsafe {
        let w = &(*this).body;
        w.at.set(0);
    }
    S_OK
}
unsafe extern "system" fn walk_clone(this: *mut Obj<Walk>, out: *mut *mut Obj<Walk>) -> HResult {
    unsafe {
        let w = &(*this).body;
        give(out, &WALK, Walk { list: w.list.clone(), at: w.at.clone() })
    }
}

/// Paths as an array of items, for comdlg32.
#[no_mangle]
pub unsafe extern "system" fn VeilShellItems(n: u32, paths: *const *const u16, out: *mut *mut Obj<Vec<Path>>) -> HResult {
    let list = (0..n as usize).map(|i| unsafe { wstr(*paths.add(i)) }).collect();
    unsafe { give(out, &ARRAY, list) }
}
