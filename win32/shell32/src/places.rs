//! The folders Windows has names and numbers for (CSIDL_*, FOLDERID_*), and ID
//! lists, which name a file here by its path: one item that holds it.

use alloc::string::String;
use alloc::vec::Vec;
use core::ptr::null_mut;

use crate::com::Guid;
use crate::{home, wide, wstr, CoTaskMemAlloc, CoTaskMemFree, HResult, Hwnd, E_INVALIDARG, S_OK};

const E_OUTOFMEMORY: HResult = 0x8007_000Eu32 as i32;

const MENU: [&str; 5] = ["AppData", "Roaming", "Microsoft", "Windows", "Start Menu"];

/// A folder of every user's: its path, made if it isn't there and this user
/// may.
fn common(within: &[&str]) -> String {
    let mut path = String::from("C:");
    for part in within {
        path.push('\\');
        path.push_str(part);
        unsafe { crate::CreateDirectoryW(wide(&path).as_ptr(), 0) };
    }
    path
}

/// The user's folders are in their home folder, as VEILOS makes them
/// (userland/home_folders.rs), and so is programs' own data. Everybody's
/// desktop is the user's too: the desktop shows one folder, and what an
/// installer puts there is to be seen.
pub fn folder(csidl: u32) -> String {
    let system = || String::from("C:\\system");
    match csidl & 0xFF {
        0x02 => home(&[&MENU[..], &["Programs"]].concat()),
        0x07 => home(&[&MENU[..], &["Programs", "Startup"]].concat()),
        0x0B => home(&MENU),
        0x00 | 0x10 | 0x19 => home(&["Desktop"]),
        0x05 | 0x0C => home(&["Documents"]),
        0x0D => home(&["Music"]),
        0x0E => home(&["Videos"]),
        0x27 => home(&["Pictures"]),
        0x15 => home(&["AppData", "Roaming", "Microsoft", "Windows", "Templates"]),
        0x16 => common(&["ProgramData", "Microsoft", "Windows", "Start Menu"]),
        0x17 => common(&["ProgramData", "Microsoft", "Windows", "Start Menu", "Programs"]),
        0x18 => common(&["ProgramData", "Microsoft", "Windows", "Start Menu", "Programs", "Startup"]),
        0x1A => home(&["AppData", "Roaming"]),
        0x1C => home(&["AppData", "Local"]),
        0x14 => String::from("C:\\system\\fonts"),
        0x23 => common(&["ProgramData"]),
        0x2D => common(&["ProgramData", "Microsoft", "Windows", "Templates"]),
        0x2E => common(&["ProgramData", "Public"]),
        // Windows, its system folder, and that of 32-bit programs.
        0x24 | 0x25 | 0x29 => system(),
        // Programs (32-bit ones too), and what they share.
        0x26 | 0x2A => String::from("C:\\Program Files"),
        0x2B | 0x2C => String::from("C:\\Program Files\\Common Files"),
        _ => home(&[]),
    }
}

/// A FOLDERID_*, by its first number.
pub fn known(first: u32) -> String {
    folder(match first {
        0xF38BF404 => 0x24,                                                 // Windows
        0x1AC14E77 | 0xD65231B0 => 0x25,                                    // System, SystemX86
        0x905E63B6 | 0x6D809377 | 0x7C5A40EF => 0x26,                       // ProgramFiles, X64, X86
        0xF7F1ED05 | 0x6365D5A7 | 0xDE974D24 => 0x2B,                       // ProgramFilesCommon, X64, X86
        0x5CD7AEE2 => return home(&["AppData", "Local", "Programs"]),       // UserProgramFiles
        0xBCBD3057 => return home(&["AppData", "Local", "Programs", "Common"]), // UserProgramFilesCommon
        0x62AB5D82 => 0x23,                                                 // ProgramData
        0xB4BFCC3A | 0xC4AA340D => 0x10,                                    // Desktop, PublicDesktop
        0xFDD39AD0 => 0x05,                                                 // Documents
        0x4BD8D571 => 0x0D,                                                 // Music
        0x18989B1D => 0x0E,                                                 // Videos
        0x33E28130 => 0x27,                                                 // Pictures
        0x3EB685DB => 0x1A,                                                 // RoamingAppData
        0xF1B32785 => 0x1C,                                                 // LocalAppData
        0xA520A1A4 => return home(&["AppData", "LocalLow"]),                // LocalAppDataLow
        0x374DE290 => return home(&["Downloads"]),                          // Downloads
        0xA77F5D77 => 0x02,                                                 // Programs
        0x625B53C3 => 0x0B,                                                 // StartMenu
        0xB97D20BB => 0x07,                                                 // Startup
        0x0139D44E => 0x17,                                                 // CommonPrograms
        0xA4115719 => 0x16,                                                 // CommonStartMenu
        0x82A5EA35 => 0x18,                                                 // CommonStartup
        0xFD228CB7 => 0x14,                                                 // Fonts
        0xDFDF76A2 | 0xED4824AF => 0x2E,                                    // Public, PublicDocuments
        _ => return home(&[]),
    })
}

// -----| ID lists |-----

/// What starts an item, after its size: that it's one of these.
const MARK: u16 = 0x4C56;

/// An ID list for a path, for CoTaskMemFree (null: no memory).
pub fn id_list(path: &[u16]) -> *mut u8 {
    let size = 4 + path.len() * 2;
    if size > 0xFFFE {
        return null_mut();
    }
    let units: Vec<u16> = [size as u16, MARK].into_iter().chain(path.iter().copied()).chain([0]).collect();
    let p = unsafe { CoTaskMemAlloc(units.len() * 2) };
    if !p.is_null() {
        unsafe { core::ptr::copy_nonoverlapping(units.as_ptr() as *const u8, p, units.len() * 2) };
    }
    p
}

pub fn path_of(list: *const u16) -> Option<Vec<u16>> {
    if list.is_null() {
        return None;
    }
    let (size, mark) = unsafe { (list.read_unaligned(), list.add(1).read_unaligned()) };
    if size < 4 || mark != MARK {
        return None;
    }
    Some((2..size as usize / 2).map(|i| unsafe { list.add(i).read_unaligned() }).collect())
}

unsafe fn give(path: &[u16], out: *mut *mut u8) -> HResult {
    unsafe { *out = id_list(path) };
    if unsafe { *out }.is_null() { E_OUTOFMEMORY } else { S_OK }
}

#[no_mangle]
pub unsafe extern "system" fn SHGetSpecialFolderLocation(_hwnd: Hwnd, csidl: i32, out: *mut *mut u8) -> HResult {
    if out.is_null() {
        return E_INVALIDARG;
    }
    let p: Vec<u16> = folder(csidl as u32).encode_utf16().collect();
    unsafe { give(&p, out) }
}

#[no_mangle]
pub unsafe extern "system" fn SHGetFolderLocation(hwnd: Hwnd, csidl: i32, _token: u64, _reserved: u32, out: *mut *mut u8) -> HResult {
    unsafe { SHGetSpecialFolderLocation(hwnd, csidl, out) }
}

#[no_mangle]
pub unsafe extern "system" fn ILCreateFromPathW(path: *const u16) -> *mut u8 {
    let p = unsafe { wstr(path) };
    if crate::item::attributes(&p) == crate::item::NONE { null_mut() } else { id_list(&p) }
}

#[no_mangle]
pub unsafe extern "system" fn SHParseDisplayName(name: *const u16, _bc: usize, out: *mut *mut u8, wanted: u32, got: *mut u32) -> HResult {
    if out.is_null() || name.is_null() {
        return E_INVALIDARG;
    }
    unsafe { *out = null_mut() };
    let p = unsafe { wstr(name) };
    if crate::item::attributes(&p) == crate::item::NONE {
        return 0x8007_0002u32 as i32;
    }
    if !got.is_null() {
        unsafe { *got = wanted & crate::item::shell_attributes(&p) };
    }
    unsafe { give(&p, out) }
}

#[no_mangle]
pub unsafe extern "system" fn SHGetPathFromIDListW(list: *const u16, out: *mut u16) -> i32 {
    const MAX_PATH: usize = 260;
    if out.is_null() {
        return 0;
    }
    let p = path_of(list).filter(|p| p.len() < MAX_PATH).unwrap_or_default();
    unsafe {
        core::ptr::copy_nonoverlapping(p.as_ptr(), out, p.len());
        *out.add(p.len()) = 0;
    }
    !p.is_empty() as i32
}

#[no_mangle]
pub unsafe extern "system" fn SHGetPathFromIDListA(list: *const u16, out: *mut u8) -> i32 {
    let mut w = [0u16; 260];
    if out.is_null() || unsafe { SHGetPathFromIDListW(list, w.as_mut_ptr()) } == 0 {
        return 0;
    }
    unsafe { crate::WideCharToMultiByte(0, 0, w.as_ptr(), -1, out, 260, 0, 0) };
    1
}

/// Its path, or (SIGDN_NORMALDISPLAY and the like) the last name in it.
#[no_mangle]
pub unsafe extern "system" fn SHGetNameFromIDList(list: *const u16, form: u32, out: *mut *mut u16) -> HResult {
    if out.is_null() {
        return E_INVALIDARG;
    }
    unsafe { *out = null_mut() };
    let Some(p) = path_of(list) else { return E_INVALIDARG };
    let at = match form {
        0x8005_8000 | 0x8002_8000 | 0x8004_C000 => 0,
        _ => Some(crate::item::name_start(&p)).filter(|&i| i < p.len()).unwrap_or(0),
    };
    unsafe { crate::item::text_out(&p[at..], out) }
}

/// Of a shell item: anything with a path.
#[no_mangle]
pub unsafe extern "system" fn SHGetIDListFromObject(object: *mut (), out: *mut *mut u8) -> HResult {
    const IID_ITEM: Guid = Guid(0x43826D1E, 0xE718, 0x42EE, [0xBC, 0x55, 0xA1, 0xE2, 0x61, 0xC3, 0x7B, 0xFE]);
    type Query = unsafe extern "system" fn(*mut (), *const Guid, *mut *mut ()) -> HResult;
    type Name = unsafe extern "system" fn(*mut (), u32, *mut *mut u16) -> HResult;
    type Release = unsafe extern "system" fn(*mut ()) -> u32;
    if out.is_null() || object.is_null() {
        return E_INVALIDARG;
    }
    unsafe {
        *out = null_mut();
        let mut item = null_mut();
        let hr = crate::com::method::<Query>(object, 0)(object, &IID_ITEM, &mut item);
        if hr < 0 {
            return hr;
        }
        let mut text = null_mut();
        let hr = crate::com::method::<Name>(item, 5)(item, 0x8005_8000, &mut text);
        crate::com::method::<Release>(item, 2)(item);
        if hr < 0 {
            return hr;
        }
        let p = wstr(text);
        CoTaskMemFree(text as *mut u8);
        give(&p, out)
    }
}

#[no_mangle]
pub extern "system" fn ILFree(list: *mut u8) {
    unsafe { CoTaskMemFree(list) };
}

#[no_mangle]
pub unsafe extern "system" fn ILClone(list: *const u16) -> *mut u8 {
    path_of(list).map_or(null_mut(), |p| id_list(&p))
}

/// SHGetSpecialFolderLocation, by an older name. (Folders are made as they're
/// asked for.)
#[no_mangle]
pub extern "system" fn SHCloneSpecialIDList(_hwnd: Hwnd, csidl: i32, _make: i32) -> *mut u8 {
    id_list(&folder(csidl as u32).encode_utf16().collect::<Vec<u16>>())
}
