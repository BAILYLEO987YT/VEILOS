//! COM and WinRT basics, and the shlwapi/shcore path and string helpers
//! programs import through API sets (api-ms-win-core-com, -winrt-*,
//! -shlwapi-legacy, api-ms-win-shcore-*), hosted here until combase,
//! shlwapi and shcore exist.
//!
//! COM's classes are those of VEILOS's DLLs (`CLASSES`) and any in-process
//! ones programs register; for others CoCreateInstance answers
//! REGDB_E_CLASSNOTREG. A class is used on the thread that asks: there are no
//! proxies between apartments, and no classes in other processes. WinRT has
//! strings but no activatable classes.

use core::sync::atomic::{AtomicU64, Ordering};

use crate::util::{alloc, free, wstr};
use crate::{Bool, Handle};

type HResult = i32;
const S_OK: HResult = 0;
const S_FALSE: HResult = 1;
const E_NOTIMPL: HResult = 0x8000_4001u32 as i32;
const E_INVALIDARG: HResult = 0x8007_0057u32 as i32;
const E_OUTOFMEMORY: HResult = 0x8007_000Eu32 as i32;
const E_FAIL: HResult = 0x8000_4005u32 as i32;
const E_POINTER: HResult = 0x8000_4003u32 as i32;
const CO_E_ERRORINDLL: HResult = 0x8004_01F9u32 as i32;
const REGDB_E_CLASSNOTREG: HResult = 0x8004_0154u32 as i32;

// -----| COM |-----

const RPC_E_CHANGED_MODE: HResult = 0x8001_0106u32 as i32;
const CO_E_NOTINITIALIZED: HResult = 0x8004_01F0u32 as i32;
const COINIT_APARTMENTTHREADED: u32 = 2;

/// The first thread to have an apartment of its own (0: none yet), and how
/// many threads share the multithreaded one.
static MAIN_STA: AtomicU64 = AtomicU64::new(0);
static IN_MTA: AtomicU64 = AtomicU64::new(0);

/// What TEB.ReservedForOle points to, as far as Windows' own is known:
/// Chromium reads the flags through it to learn a thread's apartment. Here
/// once the thread has entered one.
#[repr(C)]
struct OleData {
    _thread_base: usize,
    _allocator: usize,
    /// The thread's id in an apartment of its own, else 0.
    apartment: u32,
    flags: u32,
    _tls: [usize; 2],
    /// How many times the thread has entered its apartment.
    entered: u32,
}
const OLETLS_APARTMENTTHREADED: u32 = 0x80;
const OLETLS_MULTITHREADED: u32 = 0x140;
/// Room for what comes after on Windows, all zero.
const OLE_DATA_SIZE: usize = 0x200;

fn reserved_for_ole() -> *mut *mut OleData {
    let teb: u64;
    unsafe { core::arch::asm!("mov {}, gs:[0x30]", out(reg) teb, options(nostack, readonly)) };
    (teb + 0x1758) as *mut *mut OleData
}

/// The calling thread's own, if it's in an apartment.
fn entered() -> Option<&'static mut OleData> {
    unsafe { (*reserved_for_ole()).as_mut() }.filter(|d| d.entered != 0)
}

impl OleData {
    fn own(&self) -> bool {
        self.flags & OLETLS_APARTMENTTHREADED != 0
    }

    fn leave(&mut self) {
        if self.own() {
            let _ = MAIN_STA.compare_exchange(self.apartment as u64, 0, Ordering::Relaxed, Ordering::Relaxed);
        } else {
            IN_MTA.fetch_sub(1, Ordering::Relaxed);
        }
        (self.apartment, self.flags, self.entered) = (0, 0, 0);
    }
}

/// The thread is ending: out of its apartment, however often it entered.
pub fn thread_ends() {
    let at = reserved_for_ole();
    if let Some(d) = entered() {
        d.leave();
    }
    unsafe {
        if !(*at).is_null() {
            crate::util::free(core::mem::replace(&mut *at, core::ptr::null_mut()) as *mut u8);
        }
    }
}

#[no_mangle]
pub extern "system" fn CoInitializeEx(_reserved: usize, model: u32) -> HResult {
    let own = model & COINIT_APARTMENTTHREADED != 0;
    if let Some(d) = entered() {
        if d.own() != own {
            return RPC_E_CHANGED_MODE;
        }
        d.entered += 1;
        return S_FALSE;
    }
    let at = reserved_for_ole();
    let d = unsafe {
        if (*at).is_null() {
            let p = crate::util::alloc(OLE_DATA_SIZE);
            if p.is_null() {
                return E_OUTOFMEMORY;
            }
            core::ptr::write_bytes(p, 0, OLE_DATA_SIZE);
            *at = p as *mut OleData;
        }
        &mut **at
    };
    d.entered = 1;
    if own {
        (d.apartment, d.flags) = (crate::GetCurrentThreadId(), OLETLS_APARTMENTTHREADED);
        let _ = MAIN_STA.compare_exchange(0, d.apartment as u64, Ordering::Relaxed, Ordering::Relaxed);
    } else {
        d.flags = OLETLS_MULTITHREADED;
        IN_MTA.fetch_add(1, Ordering::Relaxed);
    }
    S_OK
}

#[no_mangle]
pub extern "system" fn CoInitialize(reserved: usize) -> HResult {
    CoInitializeEx(reserved, COINIT_APARTMENTTHREADED)
}

#[no_mangle]
pub extern "system" fn OleInitialize(reserved: usize) -> HResult {
    CoInitialize(reserved)
}

#[no_mangle]
pub extern "system" fn CoUninitialize() {
    match entered() {
        Some(d) if d.entered > 1 => d.entered -= 1,
        Some(d) => d.leave(),
        None => {}
    }
}

#[no_mangle]
pub extern "system" fn OleUninitialize() {
    CoUninitialize();
}

/// Keep the multithreaded apartment there with no thread in it. Rust's
/// `windows` crate does before its first WinRT call.
#[no_mangle]
pub unsafe extern "system" fn CoIncrementMTAUsage(cookie: *mut usize) -> HResult {
    if cookie.is_null() {
        return E_INVALIDARG;
    }
    unsafe { *cookie = IN_MTA.fetch_add(1, Ordering::Relaxed) as usize + 1 };
    S_OK
}

#[no_mangle]
pub extern "system" fn CoDecrementMTAUsage(cookie: usize) -> HResult {
    if cookie == 0 {
        return E_INVALIDARG;
    }
    IN_MTA.fetch_sub(1, Ordering::Relaxed);
    S_OK
}

/// APTTYPE_STA (0), MTA (1) or MAINSTA (3); a thread with none is in the
/// multithreaded one if there is one (qualifier 1).
#[no_mangle]
pub unsafe extern "system" fn CoGetApartmentType(kind: *mut u32, qualifier: *mut u32) -> HResult {
    if kind.is_null() || qualifier.is_null() {
        return E_INVALIDARG;
    }
    let now = entered().map(|d| d.own());
    let (k, q) = if now == Some(true) {
        (if MAIN_STA.load(Ordering::Relaxed) == crate::GetCurrentThreadId() as u64 { 3 } else { 0 }, 0)
    } else if now == Some(false) {
        (1, 0)
    } else if IN_MTA.load(Ordering::Relaxed) != 0 {
        (1, 1)
    } else {
        unsafe { (*kind, *qualifier) = (u32::MAX, 0) }; // APTTYPE_CURRENT
        return CO_E_NOTINITIALIZED;
    };
    unsafe { (*kind, *qualifier) = (k, q) };
    S_OK
}

/// "{xxxxxxxx-xxxx-xxxx-xxxx-xxxxxxxxxxxx}"; names of programs aren't
/// registered, so aren't looked up.
#[no_mangle]
pub unsafe extern "system" fn CLSIDFromString(s: *const u16, out: *mut [u8; 16]) -> HResult {
    const CO_E_CLASSSTRING: HResult = 0x8004_01F3u32 as i32;
    if out.is_null() {
        return E_INVALIDARG;
    }
    unsafe { *out = [0; 16] };
    if s.is_null() {
        return S_OK;
    }
    let s = unsafe { crate::util::wstr(s) };
    // Which two characters each byte is; the first three fields are numbers.
    const AT: [usize; 16] = [7, 5, 3, 1, 12, 10, 17, 15, 20, 22, 25, 27, 29, 31, 33, 35];
    let marks = [(0, b'{'), (9, b'-'), (14, b'-'), (19, b'-'), (24, b'-'), (37, b'}')];
    if s.len() != 38 || marks.iter().any(|&(i, c)| s[i] != c as u16) {
        return CO_E_CLASSSTRING;
    }
    let digit = |i: usize| char::from_u32(s[i] as u32).and_then(|c| c.to_digit(16));
    let mut g = [0u8; 16];
    for (b, &i) in g.iter_mut().zip(&AT) {
        match (digit(i), digit(i + 1)) {
            (Some(h), Some(l)) => *b = (h << 4 | l) as u8,
            _ => return CO_E_CLASSSTRING,
        }
    }
    unsafe { *out = g };
    S_OK
}

/// A class by its name: what HKEY_CLASSES_ROOT\\<name>\\CLSID says.
#[no_mangle]
pub unsafe extern "system" fn CLSIDFromProgID(name: *const u16, out: *mut [u8; 16]) -> HResult {
    const CO_E_CLASSSTRING: HResult = 0x8004_01F3u32 as i32;
    const HKEY_CLASSES_ROOT: Handle = 0xFFFF_FFFF_8000_0000;
    if name.is_null() || out.is_null() {
        return E_INVALIDARG;
    }
    unsafe { *out = [0; 16] };
    let key: alloc::vec::Vec<u16> = unsafe { wstr(name) }.iter().copied().chain("\\CLSID\0".encode_utf16()).collect();
    let mut text = [0u16; 40];
    let mut size = 80u32;
    let r = unsafe { crate::registry::RegGetValueW(HKEY_CLASSES_ROOT, key.as_ptr(), core::ptr::null(), 2, core::ptr::null_mut(), text.as_mut_ptr() as *mut u8, &mut size) };
    if r != 0 { CO_E_CLASSSTRING } else { unsafe { CLSIDFromString(text.as_ptr(), out) } }
}

#[no_mangle]
pub unsafe extern "system" fn IsEqualGUID(a: *const [u8; 16], b: *const [u8; 16]) -> Bool {
    unsafe { *a == *b }.into()
}

/// StringFromGUID2, in memory for CoTaskMemFree.
#[no_mangle]
pub unsafe extern "system" fn StringFromCLSID(g: *const [u8; 16], out: *mut *mut u16) -> HResult {
    let s = CoTaskMemAlloc(39 * 2) as *mut u16;
    if s.is_null() {
        return 0x8007_000Eu32 as i32;
    }
    unsafe {
        StringFromGUID2(g, s, 39);
        *out = s;
    }
    S_OK
}

/// Say which class a program wanted, once for each.
fn no_class(name: alloc::string::String) {
    /// Hashes (FNV-1a) of those said; once full, every one is.
    static SAID: [AtomicU64; 64] = [const { AtomicU64::new(0) }; 64];
    let hash = name.bytes().fold(0xCBF2_9CE4_8422_2325u64, |h, b| (h ^ b as u64).wrapping_mul(0x100_0000_01B3));
    for slot in &SAID {
        match slot.compare_exchange(0, hash, Ordering::Relaxed, Ordering::Relaxed) {
            Err(h) if h == hash => return,
            Err(_) => {}
            Ok(_) => break,
        }
    }
    let line = alloc::format!("[COM] there is no class {name}\n\0");
    unsafe { crate::process::OutputDebugStringA(line.as_ptr()) };
}

unsafe fn no_clsid(clsid: *const [u8; 16]) {
    let mut text = [0u16; 39];
    if !clsid.is_null() && unsafe { StringFromGUID2(clsid, text.as_mut_ptr(), 39) } == 39 {
        no_class(alloc::string::String::from_utf16_lossy(&text[..38]));
    }
}

/// The class named by an HSTRING.
unsafe fn no_winrt_class(name: usize) {
    let mut n = 0u32;
    let p = unsafe { crate::hstring::WindowsGetStringRawBuffer(name, &mut n) };
    no_class(alloc::string::String::from_utf16_lossy(unsafe { core::slice::from_raw_parts(p, n as usize) }));
}

/// The classes VEILOS's own DLLs have.
const CLASSES: &[([u8; 16], &str)] = &[
    // MMDeviceEnumerator {BCDE0395-E52F-467C-8E3D-C4579291692E}
    ([0x95, 0x03, 0xDE, 0xBC, 0x2F, 0xE5, 0x7C, 0x46, 0x8E, 0x3D, 0xC4, 0x57, 0x92, 0x91, 0x69, 0x2E], "mmdevapi.dll"),
    // FileOpenDialog {DC1C5A9C-E88A-4DDE-A5A1-60F82A20AEF7}
    ([0x9C, 0x5A, 0x1C, 0xDC, 0x8A, 0xE8, 0xDE, 0x4D, 0xA5, 0xA1, 0x60, 0xF8, 0x2A, 0x20, 0xAE, 0xF7], "comdlg32.dll"),
    // FileSaveDialog {C0B4E2F3-BA21-4773-8DBA-335EC946EB8B}
    ([0xF3, 0xE2, 0xB4, 0xC0, 0x21, 0xBA, 0x73, 0x47, 0x8D, 0xBA, 0x33, 0x5E, 0xC9, 0x46, 0xEB, 0x8B], "comdlg32.dll"),
    // FileOperation {3AD05575-8857-4850-9277-11B85BDB8E09}
    ([0x75, 0x55, 0xD0, 0x3A, 0x57, 0x88, 0x50, 0x48, 0x92, 0x77, 0x11, 0xB8, 0x5B, 0xDB, 0x8E, 0x09], "shell32.dll"),
    // ShellLink {00021401-0000-0000-C000-000000000046}
    ([0x01, 0x14, 0x02, 0, 0, 0, 0, 0, 0xC0, 0, 0, 0, 0, 0, 0, 0x46], "shell32.dll"),
    // The Text Services Framework: TF_ThreadMgr {529A9E6B-6587-4F23-AB9E-9C7D683E3C50},
    // TF_InputProcessorProfiles {33C53A50-F456-4884-B049-85FD643ECFED},
    // TF_CategoryMgr {A4B544A1-438D-4B41-9325-869523E2D6C7} and
    // TF_DisplayAttributeMgr {3CE74DE4-53D3-4D74-8B83-431B3828BA53}
    ([0x6B, 0x9E, 0x9A, 0x52, 0x87, 0x65, 0x23, 0x4F, 0xAB, 0x9E, 0x9C, 0x7D, 0x68, 0x3E, 0x3C, 0x50], "msctf.dll"),
    ([0x50, 0x3A, 0xC5, 0x33, 0x56, 0xF4, 0x84, 0x48, 0xB0, 0x49, 0x85, 0xFD, 0x64, 0x3E, 0xCF, 0xED], "msctf.dll"),
    ([0xA1, 0x44, 0xB5, 0xA4, 0x8D, 0x43, 0x41, 0x4B, 0x93, 0x25, 0x86, 0x95, 0x23, 0xE2, 0xD6, 0xC7], "msctf.dll"),
    ([0xE4, 0x4D, 0xE7, 0x3C, 0xD3, 0x53, 0x74, 0x4D, 0x8B, 0x83, 0x43, 0x1B, 0x38, 0x28, 0xBA, 0x53], "msctf.dll"),
    // DirectSound {47D4D946-62E8-11CF-93BC-444553540000} and DirectSound8 {3901CC3F-84B5-4FA4-BA35-AA8172B8A09B}
    ([0x46, 0xD9, 0xD4, 0x47, 0xE8, 0x62, 0xCF, 0x11, 0x93, 0xBC, 0x44, 0x45, 0x53, 0x54, 0, 0], "dsound.dll"),
    ([0x3F, 0xCC, 0x01, 0x39, 0xB5, 0x84, 0xA4, 0x4F, 0xBA, 0x35, 0xAA, 0x81, 0x72, 0xB8, 0xA0, 0x9B], "dsound.dll"),
    // DirectInput {25E609E0-B259-11CF-BFC7-444553540000} and DirectInput8 {25E609E4-...}
    ([0xE0, 0x09, 0xE6, 0x25, 0x59, 0xB2, 0xCF, 0x11, 0xBF, 0xC7, 0x44, 0x45, 0x53, 0x54, 0, 0], "dinput.dll"),
    ([0xE4, 0x09, 0xE6, 0x25, 0x59, 0xB2, 0xCF, 0x11, 0xBF, 0xC7, 0x44, 0x45, 0x53, 0x54, 0, 0], "dinput8.dll"),
];

/// The DLL with a class: VEILOS's own, or the one a program registered under
/// HKEY_CLASSES_ROOT\CLSID\{...}\InprocServer32.
unsafe fn server(clsid: *const [u8; 16]) -> Option<alloc::vec::Vec<u16>> {
    if let Some((_, dll)) = CLASSES.iter().find(|(id, _)| id == unsafe { &*clsid }) {
        return Some(dll.encode_utf16().chain([0]).collect());
    }
    const HKEY_CLASSES_ROOT: Handle = 0xFFFF_FFFF_8000_0000;
    const RRF_RT_REG_SZ: u32 = 2; // and REG_EXPAND_SZ, expanded
    let mut id = [0u16; 39];
    unsafe { StringFromGUID2(clsid, id.as_mut_ptr(), 39) };
    let key: alloc::vec::Vec<u16> = "CLSID\\".encode_utf16().chain(id[..38].iter().copied()).chain("\\InprocServer32\0".encode_utf16()).collect();
    let mut path = alloc::vec![0u16; 1024];
    let mut size = 2048u32;
    let r = unsafe { crate::registry::RegGetValueW(HKEY_CLASSES_ROOT, key.as_ptr(), core::ptr::null(), RRF_RT_REG_SZ, core::ptr::null_mut(), path.as_mut_ptr() as *mut u8, &mut size) };
    (r == 0 && path[0] != 0).then_some(path)
}

/// Is the thread in an apartment, its own or the one all share?
fn in_apartment() -> bool {
    entered().is_some() || IN_MTA.load(Ordering::Relaxed) != 0
}

const CLSCTX_INPROC_SERVER: u32 = 1;
const IID_CLASS_FACTORY: [u8; 16] = [1, 0, 0, 0, 0, 0, 0, 0, 0xC0, 0, 0, 0, 0, 0, 0, 0x46];

#[no_mangle]
pub unsafe extern "system" fn CoCreateInstance(clsid: *const [u8; 16], outer: usize, ctx: u32, iid: *const u8, out: *mut usize) -> HResult {
    if out.is_null() {
        return E_POINTER;
    }
    unsafe { *out = 0 };
    let mut factory = 0usize;
    let hr = unsafe { CoGetClassObject(clsid, ctx, 0, IID_CLASS_FACTORY.as_ptr(), &mut factory) };
    if hr < 0 {
        return hr;
    }
    type Create = unsafe extern "system" fn(usize, usize, *const u8, *mut usize) -> HResult;
    type Release = unsafe extern "system" fn(usize) -> u32;
    unsafe {
        let vtbl = *(factory as *const *const usize);
        let hr = core::mem::transmute::<usize, Create>(*vtbl.add(3))(factory, outer, iid, out);
        core::mem::transmute::<usize, Release>(*vtbl.add(2))(factory);
        hr
    }
}

/// A class's factory, from its DLL's DllGetClassObject. The DLL stays loaded.
#[no_mangle]
pub unsafe extern "system" fn CoGetClassObject(clsid: *const [u8; 16], ctx: u32, _info: usize, iid: *const u8, out: *mut usize) -> HResult {
    if out.is_null() || clsid.is_null() || iid.is_null() {
        return E_POINTER;
    }
    unsafe { *out = 0 };
    if !in_apartment() {
        return CO_E_NOTINITIALIZED;
    }
    let Some(dll) = (if ctx & CLSCTX_INPROC_SERVER != 0 { unsafe { server(clsid) } } else { None }) else {
        unsafe { no_clsid(clsid) };
        return REGDB_E_CLASSNOTREG;
    };
    type Get = unsafe extern "system" fn(*const [u8; 16], *const u8, *mut usize) -> HResult;
    unsafe {
        let module = crate::module::LoadLibraryW(dll.as_ptr());
        if module == 0 {
            return 0x8007_0000u32 as i32 | (crate::GetLastError() & 0xFFFF) as i32;
        }
        let get = crate::module::GetProcAddress(module, c"DllGetClassObject".as_ptr() as *const u8);
        if get == 0 {
            return CO_E_ERRORINDLL;
        }
        core::mem::transmute::<usize, Get>(get)(clsid, iid, out)
    }
}

#[no_mangle]
pub extern "system" fn CoTaskMemAlloc(size: usize) -> *mut u8 {
    alloc(size.max(1))
}

#[no_mangle]
pub extern "system" fn CoTaskMemFree(p: *mut u8) {
    if !p.is_null() {
        free(p);
    }
}

#[no_mangle]
pub extern "system" fn CoTaskMemRealloc(p: *mut u8, size: usize) -> *mut u8 {
    if p.is_null() {
        return CoTaskMemAlloc(size);
    }
    crate::mem::HeapReAlloc(crate::util::process_heap() as Handle, 0, p, size.max(1))
}

// CoGetMalloc's IMalloc: the task allocator above, as an object. There's one,
// for good, so its reference counts say nothing.

#[repr(C)]
struct MallocVtbl {
    query_interface: unsafe extern "system" fn(*const TaskMalloc, *const [u8; 16], *mut *const TaskMalloc) -> HResult,
    add_ref: extern "system" fn(*const TaskMalloc) -> u32,
    release: extern "system" fn(*const TaskMalloc) -> u32,
    alloc: extern "system" fn(*const TaskMalloc, usize) -> *mut u8,
    realloc: extern "system" fn(*const TaskMalloc, *mut u8, usize) -> *mut u8,
    free: extern "system" fn(*const TaskMalloc, *mut u8),
    get_size: extern "system" fn(*const TaskMalloc, *mut u8) -> usize,
    did_alloc: extern "system" fn(*const TaskMalloc, *mut u8) -> i32,
    heap_minimize: extern "system" fn(*const TaskMalloc),
}

#[repr(C)]
pub struct TaskMalloc(&'static MallocVtbl);

static TASK_MALLOC: TaskMalloc = TaskMalloc(&MallocVtbl {
    query_interface: malloc_query_interface,
    add_ref: malloc_add_ref,
    release: malloc_release,
    alloc: malloc_alloc,
    realloc: malloc_realloc,
    free: malloc_free,
    get_size: malloc_get_size,
    did_alloc: malloc_did_alloc,
    heap_minimize: malloc_heap_minimize,
});

unsafe extern "system" fn malloc_query_interface(this: *const TaskMalloc, iid: *const [u8; 16], out: *mut *const TaskMalloc) -> HResult {
    if iid.is_null() || out.is_null() {
        return 0x8000_4003u32 as i32; // E_POINTER
    }
    // IUnknown and IMalloc: {0000000x-0000-0000-C000-000000000046}, x 0 and 2.
    let iid = unsafe { *iid };
    let ours = matches!(iid[0], 0 | 2) && iid[1..] == [0, 0, 0, 0, 0, 0, 0, 0xC0, 0, 0, 0, 0, 0, 0, 0x46];
    unsafe { *out = if ours { this } else { core::ptr::null() } };
    if ours { S_OK } else { 0x8000_4002u32 as i32 } // E_NOINTERFACE
}

extern "system" fn malloc_add_ref(_this: *const TaskMalloc) -> u32 {
    2
}

extern "system" fn malloc_release(_this: *const TaskMalloc) -> u32 {
    1
}

extern "system" fn malloc_alloc(_this: *const TaskMalloc, size: usize) -> *mut u8 {
    CoTaskMemAlloc(size)
}

/// To no size at all frees it.
extern "system" fn malloc_realloc(_this: *const TaskMalloc, p: *mut u8, size: usize) -> *mut u8 {
    if !p.is_null() && size == 0 {
        CoTaskMemFree(p);
        return core::ptr::null_mut();
    }
    CoTaskMemRealloc(p, size)
}

extern "system" fn malloc_free(_this: *const TaskMalloc, p: *mut u8) {
    CoTaskMemFree(p);
}

extern "system" fn malloc_get_size(_this: *const TaskMalloc, p: *mut u8) -> usize {
    if p.is_null() { usize::MAX } else { crate::mem::HeapSize(crate::util::process_heap() as Handle, 0, p) }
}

/// Whether it's this allocator's memory: -1, it can't tell.
extern "system" fn malloc_did_alloc(_this: *const TaskMalloc, _p: *mut u8) -> i32 {
    -1
}

extern "system" fn malloc_heap_minimize(_this: *const TaskMalloc) {}

/// `context` is 1 (MEMCTX_TASK): there are no others any more.
#[no_mangle]
pub unsafe extern "system" fn CoGetMalloc(context: u32, out: *mut *const TaskMalloc) -> HResult {
    if out.is_null() {
        return E_INVALIDARG;
    }
    unsafe { *out = if context == 1 { &TASK_MALLOC } else { core::ptr::null() } };
    if context == 1 { S_OK } else { E_INVALIDARG }
}

static GUID_STATE: AtomicU64 = AtomicU64::new(0);

/// A version-4 GUID from a time-seeded generator.
#[no_mangle]
pub unsafe extern "system" fn CoCreateGuid(out: *mut [u8; 16]) -> HResult {
    if out.is_null() {
        return E_INVALIDARG;
    }
    let next = || {
        let mut s = GUID_STATE.load(Ordering::Relaxed);
        if s == 0 {
            s = crate::time::GetTickCount64() ^ 0x9E37_79B9_7F4A_7C15;
        }
        s ^= s << 13;
        s ^= s >> 7;
        s ^= s << 17;
        GUID_STATE.store(s, Ordering::Relaxed);
        s
    };
    let (a, b) = (next(), next());
    let mut g = [0u8; 16];
    g[..8].copy_from_slice(&a.to_le_bytes());
    g[8..].copy_from_slice(&b.to_le_bytes());
    g[7] = (g[7] & 0x0F) | 0x40;
    g[8] = (g[8] & 0x3F) | 0x80;
    unsafe { *out = g };
    S_OK
}

/// PROPVARIANT: its storage is freed (strings with CoTaskMemFree) and it
/// becomes VT_EMPTY.
#[no_mangle]
pub unsafe extern "system" fn PropVariantClear(pv: *mut u8) -> HResult {
    if pv.is_null() {
        return E_INVALIDARG;
    }
    let vt = unsafe { *(pv as *const u16) };
    if vt == 31 || vt == 30 || vt == 72 {
        // VT_LPWSTR, VT_LPSTR, VT_CLSID
        CoTaskMemFree(unsafe { *(pv.add(8) as *const *mut u8) });
    } else if vt == 8 {
        // VT_BSTR
        unsafe { crate::toolchain::SysFreeString(*(pv.add(8) as *const *mut u16)) };
    } else if vt == 65 {
        // VT_BLOB: its size, then where it is.
        CoTaskMemFree(unsafe { *(pv.add(16) as *const *mut u8) });
    }
    unsafe { core::ptr::write_bytes(pv, 0, 24) };
    S_OK
}

#[no_mangle]
pub unsafe extern "system" fn CoWaitForMultipleHandles(_flags: u32, ms: u32, n: u32, handles: *const Handle, index: *mut u32) -> HResult {
    let r = unsafe { crate::process::WaitForMultipleObjects(n, handles, 0, ms) };
    if !index.is_null() {
        unsafe { *index = r };
    }
    match r {
        0x102 => 0x8001_011Fu32 as i32, // RPC_S_CALLPENDING
        r if r < n => S_OK,
        _ => E_FAIL,
    }
}

#[no_mangle]
pub extern "system" fn CoCreateFreeThreadedMarshaler(_outer: usize, out: *mut usize) -> HResult {
    if !out.is_null() {
        unsafe { *out = 0 };
    }
    E_NOTIMPL
}

/// "{xxxxxxxx-xxxx-xxxx-xxxx-xxxxxxxxxxxx}"
#[no_mangle]
pub unsafe extern "system" fn StringFromGUID2(g: *const [u8; 16], out: *mut u16, cap: i32) -> i32 {
    if g.is_null() || out.is_null() || cap < 39 {
        return 0;
    }
    let g = unsafe { *g };
    let hex = b"0123456789ABCDEF";
    let mut s = [0u16; 39];
    let mut at = 0;
    let mut put = |c: u8| {
        s[at] = c as u16;
        at += 1;
    };
    put(b'{');
    let order: [usize; 16] = [3, 2, 1, 0, 5, 4, 7, 6, 8, 9, 10, 11, 12, 13, 14, 15];
    for (k, &i) in order.iter().enumerate() {
        if matches!(k, 4 | 6 | 8 | 10) {
            put(b'-');
        }
        put(hex[(g[i] >> 4) as usize]);
        put(hex[(g[i] & 15) as usize]);
    }
    put(b'}');
    unsafe { core::ptr::copy_nonoverlapping(s.as_ptr(), out, 39) };
    39
}

// -----| the Windows Runtime |-----

#[no_mangle]
pub extern "system" fn RoInitialize(kind: u32) -> HResult {
    match kind {
        0 => CoInitializeEx(0, COINIT_APARTMENTTHREADED),
        1 => CoInitializeEx(0, 0),
        _ => E_INVALIDARG,
    }
}

#[no_mangle]
pub extern "system" fn RoUninitialize() {
    CoUninitialize();
}

/// No activatable classes.
#[no_mangle]
pub unsafe extern "system" fn RoGetActivationFactory(class: usize, _iid: *const u8, out: *mut usize) -> HResult {
    if !out.is_null() {
        unsafe { *out = 0 };
    }
    unsafe { no_winrt_class(class) };
    REGDB_E_CLASSNOTREG
}

#[no_mangle]
pub unsafe extern "system" fn RoActivateInstance(class: usize, out: *mut usize) -> HResult {
    if !out.is_null() {
        unsafe { *out = 0 };
    }
    unsafe { no_winrt_class(class) };
    REGDB_E_CLASSNOTREG
}

#[no_mangle]
pub extern "system" fn SetRestrictedErrorInfo(_info: usize) -> HResult {
    S_OK
}

#[no_mangle]
pub unsafe extern "system" fn GetRestrictedErrorInfo(out: *mut usize) -> HResult {
    if !out.is_null() {
        unsafe { *out = 0 };
    }
    S_FALSE
}

#[no_mangle]
pub unsafe extern "system" fn RoGetMatchingRestrictedErrorInfo(_hr: HResult, out: *mut usize) -> HResult {
    if !out.is_null() {
        unsafe { *out = 0 };
    }
    E_FAIL
}

#[no_mangle]
pub extern "system" fn RoOriginateError(_hr: HResult, _msg: usize) -> Bool {
    0
}

#[no_mangle]
pub extern "system" fn RoOriginateErrorW(_hr: HResult, _len: u32, _msg: *const u16) -> Bool {
    0
}

// -----| shlwapi / shcore helpers |-----

const BACKSLASH: u16 = b'\\' as u16;

fn is_sep(c: u16) -> bool {
    c == BACKSLASH || c == b'/' as u16
}

#[no_mangle]
pub unsafe extern "system" fn PathFileExistsW(p: *const u16) -> Bool {
    if p.is_null() {
        return 0;
    }
    (unsafe { crate::file::GetFileAttributesW(p) } != u32::MAX) as Bool
}

#[no_mangle]
pub unsafe extern "system" fn PathFileExistsA(p: *const u8) -> Bool {
    if p.is_null() {
        return 0;
    }
    let w = unsafe { crate::util::widen(p) };
    unsafe { PathFileExistsW(w.as_ptr()) }
}

/// No ':' or path separator.
#[no_mangle]
pub unsafe extern "system" fn PathIsFileSpecW(p: *const u16) -> Bool {
    let s = unsafe { wstr(p) };
    (!s.iter().any(|&c| is_sep(c) || c == b':' as u16)) as Bool
}

/// The last '.' of the file name part, or the terminating NUL.
#[no_mangle]
pub unsafe extern "system" fn PathFindExtensionW(p: *const u16) -> *const u16 {
    if p.is_null() {
        return p;
    }
    let s = unsafe { wstr(p) };
    let name = s.iter().rposition(|&c| is_sep(c)).map_or(0, |i| i + 1);
    match s[name..].iter().rposition(|&c| c == b'.' as u16) {
        Some(i) if !s[name + i..].iter().any(|&c| c == b' ' as u16) => unsafe { p.add(name + i) },
        _ => unsafe { p.add(s.len()) },
    }
}

#[no_mangle]
pub unsafe extern "system" fn PathFindFileNameW(p: *const u16) -> *const u16 {
    if p.is_null() {
        return p;
    }
    let s = unsafe { wstr(p) };
    let mut end = s.len();
    // A trailing separator belongs to the name before it.
    while end > 1 && is_sep(s[end - 1]) {
        end -= 1;
    }
    let start = s[..end].iter().rposition(|&c| is_sep(c) || c == b':' as u16).map_or(0, |i| i + 1);
    unsafe { p.add(start) }
}

#[no_mangle]
pub unsafe extern "system" fn PathRemoveFileSpecW(p: *mut u16) -> Bool {
    if p.is_null() {
        return 0;
    }
    let s = unsafe { wstr(p) };
    let Some(i) = s.iter().rposition(|&c| is_sep(c)) else {
        let had = !s.is_empty();
        unsafe { *p = 0 };
        return had as Bool;
    };
    // Keep the root's separator ("C:\").
    let cut = if i == 2 && s.get(1) == Some(&(b':' as u16)) || i == 0 { i + 1 } else { i };
    let changed = cut < s.len();
    unsafe { *p.add(cut) = 0 };
    changed as Bool
}

#[no_mangle]
pub unsafe extern "system" fn PathAddBackslashW(p: *mut u16) -> *mut u16 {
    let n = unsafe { crate::util::wlen(p) };
    if n > 0 && !is_sep(unsafe { *p.add(n - 1) }) {
        unsafe {
            *p.add(n) = BACKSLASH;
            *p.add(n + 1) = 0;
        }
        return unsafe { p.add(n + 1) };
    }
    unsafe { p.add(n) }
}

#[no_mangle]
pub unsafe extern "system" fn PathAppendW(p: *mut u16, more: *const u16) -> Bool {
    let more = unsafe { wstr(more) };
    let more = if more.first().is_some_and(|&c| is_sep(c)) { &more[1..] } else { more };
    unsafe { PathAddBackslashW(p) };
    let n = unsafe { crate::util::wlen(p) };
    unsafe {
        core::ptr::copy_nonoverlapping(more.as_ptr(), p.add(n), more.len());
        *p.add(n + more.len()) = 0;
    }
    1
}

#[no_mangle]
pub unsafe extern "system" fn PathIsRelativeW(p: *const u16) -> Bool {
    let s = unsafe { wstr(p) };
    let absolute = s.first().is_some_and(|&c| is_sep(c)) || (s.len() >= 2 && s[1] == b':' as u16);
    (!absolute) as Bool
}

/// UNC paths (two leading separators); VEILOS has no network drives.
#[no_mangle]
pub unsafe extern "system" fn PathIsNetworkPathW(p: *const u16) -> Bool {
    let s = unsafe { wstr(p) };
    (s.len() >= 2 && is_sep(s[0]) && is_sep(s[1])) as Bool
}

#[no_mangle]
pub unsafe extern "system" fn PathIsUNCW(p: *const u16) -> Bool {
    unsafe { PathIsNetworkPathW(p) }
}

#[no_mangle]
pub unsafe extern "system" fn PathRemoveExtensionW(p: *mut u16) {
    let e = unsafe { PathFindExtensionW(p) } as *mut u16;
    if !e.is_null() {
        unsafe { *e = 0 };
    }
}

#[no_mangle]
pub unsafe extern "system" fn PathRenameExtensionW(p: *mut u16, ext: *const u16) -> Bool {
    unsafe { PathRemoveExtensionW(p) };
    let n = unsafe { crate::util::wlen(p) };
    let e = unsafe { wstr(ext) };
    unsafe {
        core::ptr::copy_nonoverlapping(e.as_ptr(), p.add(n), e.len());
        *p.add(n + e.len()) = 0;
    }
    1
}

#[no_mangle]
pub unsafe extern "system" fn PathCombineW(out: *mut u16, dir: *const u16, file: *const u16) -> *mut u16 {
    if out.is_null() {
        return out;
    }
    let f = unsafe { wstr(file) };
    let d = unsafe { wstr(dir) };
    let start: &[u16] = if !f.is_empty() && unsafe { PathIsRelativeW(file) } == 0 { &[] } else { d };
    let n = start.len();
    unsafe {
        core::ptr::copy(start.as_ptr(), out, n);
        *out.add(n) = 0;
    }
    if !f.is_empty() {
        unsafe { PathAppendW(out, file) };
    }
    out
}

#[no_mangle]
pub unsafe extern "system" fn StrCmpIW(a: *const u16, b: *const u16) -> i32 {
    let (a, b) = unsafe { (wstr(a), wstr(b)) };
    let up = |c: u16| if (b'a' as u16..=b'z' as u16).contains(&c) { c - 32 } else { c };
    for (x, y) in a.iter().zip(b) {
        let (x, y) = (up(*x) as i32, up(*y) as i32);
        if x != y {
            return x - y;
        }
    }
    a.len() as i32 - b.len() as i32
}

#[no_mangle]
pub unsafe extern "system" fn StrStrIW(s: *const u16, find: *const u16) -> *const u16 {
    let (h, n) = unsafe { (wstr(s), wstr(find)) };
    if n.is_empty() {
        return s;
    }
    let up = |c: u16| if (b'a' as u16..=b'z' as u16).contains(&c) { c - 32 } else { c };
    for i in 0..=h.len().saturating_sub(n.len()) {
        if h.len() >= n.len() && h[i..i + n.len()].iter().zip(n).all(|(a, b)| up(*a) == up(*b)) {
            return unsafe { s.add(i) };
        }
    }
    core::ptr::null()
}

/// A copy in CoTaskMemAlloc'd memory.
#[no_mangle]
pub unsafe extern "system" fn SHStrDupW(s: *const u16, out: *mut *mut u16) -> HResult {
    if out.is_null() {
        return E_INVALIDARG;
    }
    let t = unsafe { wstr(s) };
    let p = CoTaskMemAlloc((t.len() + 1) * 2) as *mut u16;
    if p.is_null() {
        unsafe { *out = core::ptr::null_mut() };
        return E_OUTOFMEMORY;
    }
    unsafe {
        core::ptr::copy_nonoverlapping(t.as_ptr(), p, t.len());
        *p.add(t.len()) = 0;
        *out = p;
    }
    S_OK
}

/// 96 dpi everywhere.
#[no_mangle]
pub unsafe extern "system" fn GetDpiForMonitor(_mon: usize, _kind: u32, x: *mut u32, y: *mut u32) -> HResult {
    unsafe {
        if !x.is_null() {
            *x = 96;
        }
        if !y.is_null() {
            *y = 96;
        }
    }
    S_OK
}

#[no_mangle]
pub extern "system" fn SetProcessDpiAwareness(_v: u32) -> HResult {
    S_OK
}

#[no_mangle]
pub unsafe extern "system" fn GetProcessDpiAwareness(_p: Handle, out: *mut u32) -> HResult {
    if !out.is_null() {
        unsafe { *out = 1 };
    }
    S_OK
}

#[no_mangle]
pub extern "system" fn GetScaleFactorForMonitor(_mon: usize, out: *mut u32) -> HResult {
    if !out.is_null() {
        unsafe { *out = 100 };
    }
    S_OK
}

// -----| urlmon, propsys: the parts programs reach for |-----

/// The MIME type from the name's extension, else from the data (text or
/// not). urlmon.dll forwards here.
#[no_mangle]
pub unsafe extern "system" fn FindMimeFromData(_bc: usize, url: *const u16, buf: *const u8, size: u32, proposed: *const u16,
                                               _flags: u32, out: *mut *mut u16, _reserved: u32) -> HResult {
    if out.is_null() || (url.is_null() && buf.is_null()) {
        return E_INVALIDARG;
    }
    // The extension, lower-case (up to 8 characters).
    let name = unsafe { wstr(url) };
    let mut ext = [0u8; 8];
    let mut n = 0;
    if let Some(i) = name.iter().rposition(|&c| c == b'.' as u16) {
        for &c in name[i + 1..].iter().take(8) {
            ext[n] = (c as u8).to_ascii_lowercase();
            n += 1;
        }
    }
    let by_ext = match &ext[..n] {
        b"txt" | b"log" | b"ini" | b"inf" | b"c" | b"h" | b"cpp" | b"rs" | b"md" | b"csv" | b"bat" | b"cmd" => Some("text/plain"),
        b"htm" | b"html" => Some("text/html"),
        b"xml" => Some("text/xml"),
        b"css" => Some("text/css"),
        b"png" => Some("image/png"),
        b"jpg" | b"jpeg" => Some("image/jpeg"),
        b"gif" => Some("image/gif"),
        b"bmp" => Some("image/bmp"),
        b"zip" => Some("application/x-zip-compressed"),
        b"pdf" => Some("application/pdf"),
        _ => None,
    };
    let mut buf16 = [0u16; 64];
    let mime: &[u16] = match by_ext {
        Some(m) => {
            let k = m.len();
            for (d, b) in buf16.iter_mut().zip(m.bytes()) {
                *d = b as u16;
            }
            &buf16[..k]
        }
        None if !proposed.is_null() => {
            let p = unsafe { wstr(proposed) };
            let k = p.len().min(63);
            buf16[..k].copy_from_slice(&p[..k]);
            &buf16[..k]
        }
        None => {
            let data = if buf.is_null() { &[][..] } else { unsafe { core::slice::from_raw_parts(buf, size as usize) } };
            let text = !data.is_empty() && data.iter().all(|&b| b >= 0x20 || matches!(b, 9 | 10 | 13));
            let m = if text { "text/plain" } else { "application/octet-stream" };
            for (d, b) in buf16.iter_mut().zip(m.bytes()) {
                *d = b as u16;
            }
            &buf16[..m.len()]
        }
    };
    let p = CoTaskMemAlloc((mime.len() + 1) * 2) as *mut u16;
    if p.is_null() {
        return E_OUTOFMEMORY;
    }
    unsafe {
        core::ptr::copy_nonoverlapping(mime.as_ptr(), p, mime.len());
        *p.add(mime.len()) = 0;
        *out = p;
    }
    S_OK
}

/// No property system yet. propsys.dll forwards here.
#[no_mangle]
pub unsafe extern "system" fn PSGetPropertyDescriptionListFromString(_list: *const u16, _iid: *const u8, out: *mut usize) -> HResult {
    if !out.is_null() {
        unsafe { *out = 0 };
    }
    E_NOTIMPL
}

#[no_mangle]
pub unsafe extern "system" fn PropVariantToStringVectorAlloc(_pv: *const u8, out: *mut usize, count: *mut u32) -> HResult {
    unsafe {
        if !out.is_null() {
            *out = 0;
        }
        if !count.is_null() {
            *count = 0;
        }
    }
    E_NOTIMPL
}

/// Does the file name fit one of `spec`'s patterns ("*.txt;a?.c")?
#[no_mangle]
pub unsafe extern "system" fn PathMatchSpecW(name: *const u16, spec: *const u16) -> Bool {
    let fold = |c: u16| if (65..=90).contains(&c) { c + 32 } else { c };
    let (star, any) = (b'*' as u16, b'?' as u16);
    let fits = |mut s: &[u16], mut p: &[u16]| {
        // Where to try again from: after the last *, one character further on.
        let mut retry: Option<(&[u16], &[u16])> = None;
        loop {
            match (p.split_first(), s.split_first()) {
                (Some((&c, rest)), _) if c == star => {
                    retry = Some((s, rest));
                    p = rest;
                }
                (None, None) => return true,
                (Some((&c, p2)), Some((&d, s2))) if c == any || fold(c) == fold(d) => (p, s) = (p2, s2),
                _ => match retry {
                    Some(([_, more @ ..], after)) => {
                        (s, p) = (more, after);
                        retry = Some((more, after));
                    }
                    _ => return false,
                },
            }
        }
    };
    let (name, spec) = unsafe { (crate::util::wstr(name), crate::util::wstr(spec)) };
    spec.split(|&c| c == b';' as u16).any(|p| {
        let start = p.iter().position(|&c| c != b' ' as u16).unwrap_or(p.len());
        fits(name, &p[start..])
    }) as Bool
}
