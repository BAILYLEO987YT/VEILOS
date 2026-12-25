//! msctf.dll: the Text Services Framework. A program describes its text here
//! (documents, contexts, a text store), and an input method would compose in
//! it. VEILOS has no input methods, so the framework is as on a PC with only
//! keyboard layouts: characters keep coming as WM_CHAR, nothing ever asks a
//! text store for a lock, and there are no compositions.
//!
//! What's real: a manager for each thread, which document has the focus, the
//! stack of contexts, compartments and their sinks, the active layout as the
//! active profile, the language sink, and key trace sinks (user32 says which
//! keys were taken, `VeilTextKeys`). Registering text services, edit sessions,
//! properties and the language bar aren't here, and say so. A program's own
//! changes to its text aren't passed on to ITfTextEditSink.
//!
//! Chrome needs it: without a thread manager it never lets go of a closed
//! tab's text field, and the next key goes to freed memory.
#![no_std]
#![no_main]
// Windows' names and calling convention; every caller passes raw pointers.
#![allow(non_snake_case, clippy::missing_safety_doc)]

extern crate alloc;

#[path = "../../dllrt.rs"]
mod dllrt;
#[path = "../../dwrite/src/com.rs"]
#[allow(dead_code)]
mod com;

mod document;
mod manager;
mod profiles;
mod shared;

use com::*;

pub(crate) type Bool = i32;
pub(crate) type Hwnd = u64;

#[link(name = "kernel32", kind = "raw-dylib")]
unsafe extern "system" {
    pub(crate) fn OutputDebugStringA(text: *const u8);
    pub(crate) fn GetCurrentThreadId() -> u32;
    pub(crate) fn LoadLibraryW(name: *const u16) -> u64;
    pub(crate) fn CoTaskMemAlloc(size: usize) -> *mut u8;
    pub(crate) fn VariantClear(v: *mut u8) -> HResult;
    pub(crate) fn VariantCopy(to: *mut u8, from: *const u8) -> HResult;
}

#[link(name = "user32", kind = "raw-dylib")]
unsafe extern "system" {
    pub(crate) fn GetFocus() -> Hwnd;
    pub(crate) fn GetForegroundWindow() -> Hwnd;
    pub(crate) fn GetWindowThreadProcessId(hwnd: Hwnd, pid: *mut u32) -> u32;
    pub(crate) fn GetKeyboardLayout(tid: u32) -> u64;
    pub(crate) fn VeilTextKeys(told: unsafe extern "system" fn(u32, u64, i64));
}

#[no_mangle]
pub extern "system" fn DllMain(_module: usize, _reason: u32, _reserved: usize) -> i32 {
    1
}

pub(crate) const S_FALSE: HResult = 1;
pub(crate) const E_UNEXPECTED: HResult = 0x8000_FFFFu32 as i32;
pub(crate) const E_OUTOFMEMORY: HResult = 0x8007_000Eu32 as i32;
const CLASS_E_CLASSNOTAVAILABLE: HResult = 0x8004_0111u32 as i32;
const CLASS_E_NOAGGREGATION: HResult = 0x8004_0110u32 as i32;

// -----| the classes |-----

const CLSID_THREAD_MGR: Guid = Guid(0x529A9E6B, 0x6587, 0x4F23, [0xAB, 0x9E, 0x9C, 0x7D, 0x68, 0x3E, 0x3C, 0x50]);
const CLSID_PROFILES: Guid = Guid(0x33C53A50, 0xF456, 0x4884, [0xB0, 0x49, 0x85, 0xFD, 0x64, 0x3E, 0xCF, 0xED]);
const CLSID_CATEGORY_MGR: Guid = Guid(0xA4B544A1, 0x438D, 0x4B41, [0x93, 0x25, 0x86, 0x95, 0x23, 0xE2, 0xD6, 0xC7]);
const CLSID_DISPLAY_ATTRIBUTE_MGR: Guid = Guid(0x3CE74DE4, 0x53D3, 0x4D74, [0x8B, 0x83, 0x43, 0x1B, 0x38, 0x28, 0xBA, 0x53]);
const IID_CLASS_FACTORY: Guid = Guid(1, 0, 0, [0xC0, 0, 0, 0, 0, 0, 0, 0x46]);

type Make = fn() -> *mut Head;

static FACTORY: Kind = Kind::of::<Make, 5>(&[IID_CLASS_FACTORY], &FACTORY_V);
static FACTORY_V: Vtbl<5> = vtbl!(create_instance, lock_server);

unsafe extern "system" fn create_instance(this: *mut Obj<Make>, outer: usize, iid: *const Guid, out: *mut *mut Head) -> HResult {
    if out.is_null() {
        return E_POINTER;
    }
    unsafe {
        *out = core::ptr::null_mut();
        if outer != 0 {
            return CLASS_E_NOAGGREGATION;
        }
        shared::hand_over(((*this).body)(), iid, out)
    }
}
unsafe extern "system" fn lock_server(_this: *mut (), _lock: Bool) -> HResult {
    // The DLL is never unloaded.
    S_OK
}

#[no_mangle]
pub unsafe extern "system" fn DllGetClassObject(clsid: *const Guid, iid: *const Guid, out: *mut *mut Head) -> HResult {
    if out.is_null() || clsid.is_null() {
        return E_POINTER;
    }
    unsafe {
        *out = core::ptr::null_mut();
        let make: Make = match *clsid {
            CLSID_THREAD_MGR => manager::of_thread,
            CLSID_PROFILES => profiles::profiles,
            CLSID_CATEGORY_MGR => profiles::categories,
            CLSID_DISPLAY_ATTRIBUTE_MGR => profiles::attributes,
            _ => return CLASS_E_CLASSNOTAVAILABLE,
        };
        shared::hand_over(new(&FACTORY, make) as *mut Head, iid, out)
    }
}

#[no_mangle]
pub extern "system" fn DllCanUnloadNow() -> HResult {
    S_FALSE
}

unsafe fn made(out: *mut *mut Head, make: Make) -> HResult {
    if out.is_null() {
        return E_INVALIDARG;
    }
    unsafe { *out = make() };
    S_OK
}

#[no_mangle]
pub unsafe extern "system" fn TF_CreateThreadMgr(out: *mut *mut Head) -> HResult {
    unsafe { made(out, manager::of_thread) }
}
/// The thread's manager, if it has one already.
#[no_mangle]
pub unsafe extern "system" fn TF_GetThreadMgr(out: *mut *mut Head) -> HResult {
    if out.is_null() {
        return E_INVALIDARG;
    }
    unsafe { *out = manager::existing() };
    if unsafe { *out }.is_null() { S_FALSE } else { S_OK }
}
#[no_mangle]
pub unsafe extern "system" fn TF_CreateInputProcessorProfiles(out: *mut *mut Head) -> HResult {
    unsafe { made(out, profiles::profiles) }
}
#[no_mangle]
pub unsafe extern "system" fn TF_CreateCategoryMgr(out: *mut *mut Head) -> HResult {
    unsafe { made(out, profiles::categories) }
}
#[no_mangle]
pub unsafe extern "system" fn TF_CreateDisplayAttributeMgr(out: *mut *mut Head) -> HResult {
    unsafe { made(out, profiles::attributes) }
}
