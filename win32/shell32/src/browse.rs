//! SHBrowseForFolder, through the file dialog's way of choosing a folder.

use alloc::vec::Vec;
use core::ptr::null_mut;

use crate::com::{method, Guid, HResult};
use crate::dllrt::Lock;
use crate::{ansi, places, wstr, Hwnd};

#[link(name = "kernel32", kind = "raw-dylib")]
unsafe extern "system" {
    fn CoCreateInstance(clsid: *const Guid, outer: usize, ctx: u32, iid: *const Guid, out: *mut *mut ()) -> HResult;
    fn CoInitializeEx(reserved: usize, how: u32) -> HResult;
    fn CoUninitialize();
}
#[link(name = "user32", kind = "raw-dylib")]
unsafe extern "system" {
    fn CreateWindowExW(ex: u32, class: *const u16, name: *const u16, style: u32, x: i32, y: i32, w: i32, h: i32, parent: Hwnd, menu: u64, inst: u64, param: usize) -> Hwnd;
    fn DestroyWindow(hwnd: Hwnd) -> i32;
    fn DefWindowProcW(hwnd: Hwnd, msg: u32, wp: u64, lp: i64) -> i64;
}

/// The folder a program's callback asked to start in.
static CHOSEN: Lock<Vec<u16>> = Lock::new(Vec::new());

/// Stands in for the dialog in the callback's messages, of which the one that
/// chooses where to start means something before it's shown.
unsafe extern "system" fn stand_in(hwnd: Hwnd, msg: u32, wp: u64, lp: i64) -> i64 {
    const BFFM_SETSELECTIONA: u32 = 0x400 + 102;
    const BFFM_SETSELECTIONW: u32 = 0x400 + 103;
    if matches!(msg, BFFM_SETSELECTIONA | BFFM_SETSELECTIONW) && lp != 0 {
        *CHOSEN.lock() = unsafe {
            match (wp != 0, msg) {
                (false, _) => places::path_of(lp as *const u16).unwrap_or_default(),
                (true, BFFM_SETSELECTIONW) => wstr(lp as *const u16),
                (true, _) => ansi(lp as *const u8),
            }
        };
        return 0;
    }
    unsafe { DefWindowProcW(hwnd, msg, wp, lp) }
}

/// The folder the user chooses, starting from `from` if that's there.
unsafe fn choose(owner: Hwnd, title: &[u16], mut from: Vec<u16>) -> Option<Vec<u16>> {
    const CLSID_OPEN: Guid = Guid(0xDC1C5A9C, 0xE88A, 0x4DDE, [0xA5, 0xA1, 0x60, 0xF8, 0x2A, 0x20, 0xAE, 0xF7]);
    const IID_DIALOG: Guid = Guid(0x42F85136, 0xDB7E, 0x439C, [0x85, 0xF1, 0xE4, 0x07, 0x5D, 0x13, 0x5F, 0xC8]);
    const FOS_PICKFOLDERS: u32 = 0x20;
    const FOS_FORCEFILESYSTEM: u32 = 0x40;
    type Object = *mut ();
    unsafe {
        let mut d: Object = null_mut();
        if CoCreateInstance(&CLSID_OPEN, 0, 1, &IID_DIALOG, &mut d) < 0 {
            return None;
        }
        let release = |p: Object| method::<unsafe extern "system" fn(Object) -> u32>(p, 2)(p);
        method::<unsafe extern "system" fn(Object, u32) -> HResult>(d, 9)(d, FOS_PICKFOLDERS | FOS_FORCEFILESYSTEM);
        // It takes a line: the program's text can be several.
        let first: Vec<u16> = title.iter().copied().take_while(|&c| c != 13 && c != 10).chain([0]).collect();
        if first.len() > 1 {
            method::<unsafe extern "system" fn(Object, *const u16) -> HResult>(d, 17)(d, first.as_ptr());
        }
        // An installer's suggestion isn't there yet: the nearest that is.
        while !from.is_empty() && crate::item::attributes(&from) == crate::item::NONE {
            let at = from.iter().rposition(|&c| c == b'\\' as u16).unwrap_or(0);
            from.truncate(at);
        }
        if from.last() == Some(&(b':' as u16)) {
            from.push(b'\\' as u16);
        }
        if !from.is_empty() {
            let item = crate::item::of_path(from) as Object;
            method::<unsafe extern "system" fn(Object, Object) -> HResult>(d, 12)(d, item);
            release(item);
        }
        let mut chosen = None;
        if method::<unsafe extern "system" fn(Object, Hwnd) -> HResult>(d, 3)(d, owner) >= 0 {
            let mut item: Object = null_mut();
            if method::<unsafe extern "system" fn(Object, *mut Object) -> HResult>(d, 20)(d, &mut item) >= 0 {
                let mut text = null_mut();
                if method::<unsafe extern "system" fn(Object, u32, *mut *mut u16) -> HResult>(item, 5)(item, 0x8005_8000, &mut text) >= 0 {
                    chosen = Some(wstr(text));
                    crate::CoTaskMemFree(text as *mut u8);
                }
                release(item);
            }
        }
        release(d);
        chosen
    }
}

/// BROWSEINFO: its owner, the root (any folder can be chosen here), room for
/// the chosen one's name, a title, flags, a callback and its number, an image.
unsafe fn browse(info: *const u8, wide: bool) -> *mut u8 {
    type Callback = unsafe extern "system" fn(Hwnd, u32, i64, i64) -> i32;
    const BFFM_INITIALIZED: u32 = 1;
    const HWND_MESSAGE: Hwnd = -3i64 as u64;
    if info.is_null() {
        return null_mut();
    }
    unsafe {
        let at = |o: usize| (info.add(o) as *const u64).read_unaligned();
        let (owner, name, callback, number) = (at(0), at(16), at(40), at(48) as i64);
        let title = if wide { wstr(at(24) as *const u16) } else { ansi(at(24) as *const u8) };
        let mut from = Vec::new();
        if callback != 0 {
            CHOSEN.lock().clear();
            let class = crate::wide("STATIC");
            let hwnd = CreateWindowExW(0, class.as_ptr(), class[6..].as_ptr(), 0, 0, 0, 0, 0, HWND_MESSAGE, 0, 0, 0);
            crate::SetWindowLongPtrW(hwnd, -4, stand_in as *const () as i64);
            core::mem::transmute::<u64, Callback>(callback)(hwnd, BFFM_INITIALIZED, 0, number);
            DestroyWindow(hwnd);
            from = core::mem::take(&mut *CHOSEN.lock());
        }
        let entered = CoInitializeEx(0, 2);
        let chosen = choose(owner, &title, from);
        if entered >= 0 {
            CoUninitialize();
        }
        let Some(path) = chosen else { return null_mut() };
        if name != 0 {
            let start = Some(crate::item::name_start(&path)).filter(|&i| i < path.len()).unwrap_or(0);
            let part: Vec<u16> = path[start..].iter().copied().take(259).chain([0]).collect();
            if wide {
                core::ptr::copy_nonoverlapping(part.as_ptr(), name as *mut u16, part.len());
            } else {
                crate::WideCharToMultiByte(0, 0, part.as_ptr(), -1, name as *mut u8, 260, 0, 0);
            }
        }
        places::id_list(&path)
    }
}

#[no_mangle]
pub unsafe extern "system" fn SHBrowseForFolderW(info: *const u8) -> *mut u8 {
    unsafe { browse(info, true) }
}

#[no_mangle]
pub unsafe extern "system" fn SHBrowseForFolderA(info: *const u8) -> *mut u8 {
    unsafe { browse(info, false) }
}
