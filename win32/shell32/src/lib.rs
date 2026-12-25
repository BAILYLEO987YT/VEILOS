//! VEILOS `shell32.dll`: the shell basics programs reach for (WIN32_DESIGN.md,
//! G4): the About box, files dropped on a window (WM_DROPFILES), known and
//! special folders (all in the user's home), ShellExecute for programs,
//! CommandLineToArgvW, icon extraction, and files and folders as shell items
//! (item.rs), which IFileOperation moves, copies and deletes (operation.rs). ID
//! lists aren't here.

#![no_std]

extern crate alloc;

#[path = "../../dllrt.rs"]
#[allow(dead_code)]
mod dllrt;
#[path = "../../dwrite/src/com.rs"]
mod com;
mod item;
mod operation;

use alloc::string::String;
use alloc::vec::Vec;

type Hwnd = u64;
type Bool = i32;
type HResult = i32;

const E_NOTIMPL: HResult = 0x8000_4001u32 as i32;
const E_INVALIDARG: HResult = 0x8007_0057u32 as i32;
const S_OK: HResult = 0;

#[link(name = "kernel32", kind = "raw-dylib")]
unsafe extern "system" {
    fn CreateProcessW(app: *const u16, cmd: *mut u16, psa: usize, tsa: usize, inherit: Bool, flags: u32, env: usize,
                      dir: *const u16, si: *const u8, pi: *mut u8) -> Bool;
    fn CloseHandle(h: u64) -> Bool;
    fn OutputDebugStringA(text: *const u8);
    fn VeilHomeFolder(out: *mut u16) -> u32;
    fn CoTaskMemAlloc(size: usize) -> *mut u8;
    fn CoTaskMemFree(p: *mut u8);
    fn GetLastError() -> u32;
    fn LocalAlloc(flags: u32, size: usize) -> *mut u8;
    fn GetModuleHandleW(name: *const u16) -> u64;
    fn LoadLibraryExW(name: *const u16, file: u64, flags: u32) -> u64;
    fn FreeLibrary(module: u64) -> Bool;
    fn CreateDirectoryW(name: *const u16, sa: usize) -> Bool;
    fn GlobalLock(h: u64) -> *const u8;
    fn GlobalUnlock(h: u64) -> Bool;
    fn GlobalFree(h: u64) -> u64;
    fn WideCharToMultiByte(cp: u32, flags: u32, s: *const u16, n: i32, out: *mut u8, cap: i32, def: usize, used: usize) -> i32;
}

#[link(name = "user32", kind = "raw-dylib")]
unsafe extern "system" {
    fn MessageBoxW(hwnd: Hwnd, text: *const u16, caption: *const u16, kind: u32) -> i32;
    fn LoadImageW(inst: u64, name: *const u16, kind: u32, cx: i32, cy: i32, flags: u32) -> u64;
    fn LoadIconW(inst: u64, name: *const u16) -> u64;
    fn SystemParametersInfoW(what: u32, param: u32, data: *mut u8, flags: u32) -> i32;
    fn GetSystemMetrics(index: i32) -> i32;
    fn GetWindowLongPtrW(hwnd: Hwnd, index: i32) -> i64;
    fn SetWindowLongPtrW(hwnd: Hwnd, index: i32, value: i64) -> i64;
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(core::iter::once(0)).collect()
}

unsafe fn wstr(p: *const u16) -> Vec<u16> {
    if p.is_null() {
        return Vec::new();
    }
    (0..).map(|i| unsafe { *p.add(i) }).take_while(|&c| c != 0).collect()
}

unsafe fn ansi(p: *const u8) -> Vec<u16> {
    if p.is_null() {
        return Vec::new();
    }
    let bytes: Vec<u8> = (0..).map(|i| unsafe { *p.add(i) }).take_while(|&c| c != 0).collect();
    alloc::string::String::from_utf8_lossy(&bytes).encode_utf16().collect()
}

#[no_mangle]
pub extern "system" fn DllMain(_module: usize, _reason: u32, _reserved: usize) -> i32 {
    1
}

// -----| the About box |-----

/// "Windows" (or the caption before a '#') and VEILOS's version, then
/// the program's own lines.
fn about(hwnd: Hwnd, app: &[u16], other: &[u16]) -> Bool {
    let app_s = alloc::string::String::from_utf16_lossy(app);
    let (caption, title) = match app_s.find('#') {
        Some(i) => (alloc::string::String::from(&app_s[..i]), alloc::string::String::from(&app_s[i + 1..])),
        None => (alloc::format!("About {}", app_s), app_s.clone()),
    };
    let mut text = alloc::format!("{}\n\nVEILOS, running Windows programs\nVersion 10.0 (Build 19041)", title);
    if !other.is_empty() {
        text.push_str("\n\n");
        text.push_str(&alloc::string::String::from_utf16_lossy(other));
    }
    let (t, c) = (wide(&text), wide(&caption));
    unsafe { MessageBoxW(hwnd, t.as_ptr(), c.as_ptr(), 0x40) };
    1
}

#[no_mangle]
pub unsafe extern "system" fn ShellAboutW(hwnd: Hwnd, app: *const u16, other: *const u16, _icon: u64) -> Bool {
    about(hwnd, &unsafe { wstr(app) }, &unsafe { wstr(other) })
}

#[no_mangle]
pub unsafe extern "system" fn ShellAboutA(hwnd: Hwnd, app: *const u8, other: *const u8, _icon: u64) -> Bool {
    about(hwnd, &unsafe { ansi(app) }, &unsafe { ansi(other) })
}

// -----| files dropped on a window |-----
//
// user32 gives WM_DROPFILES to a window that accepts files, with an HDROP:
// moveable global memory holding a DROPFILES header (pFiles, pt, fNC,
// fWide) and then the paths, each ended by a NUL, with one more NUL after
// the last, as on Windows (programs may read it themselves).

const GWL_EXSTYLE: i32 = -20;
const WS_EX_ACCEPTFILES: i64 = 0x10;

/// The window takes files dropped on it (WM_DROPFILES), or no longer does.
#[no_mangle]
pub extern "system" fn DragAcceptFiles(hwnd: Hwnd, accept: Bool) {
    let style = unsafe { GetWindowLongPtrW(hwnd, GWL_EXSTYLE) };
    let new = if accept != 0 { style | WS_EX_ACCEPTFILES } else { style & !WS_EX_ACCEPTFILES };
    if new != style {
        unsafe { SetWindowLongPtrW(hwnd, GWL_EXSTYLE, new) };
    }
}

/// A drop's header and its paths: (pt, fNC, the paths). Wide or ANSI, as
/// its fWide says; None for a handle that isn't a drop.
fn read_drop(h: u64) -> Option<([i32; 2], i32, Vec<Vec<u16>>)> {
    if h == 0 {
        return None;
    }
    let p = unsafe { GlobalLock(h) };
    if p.is_null() {
        return None;
    }
    let field = |i: usize| unsafe { (p.add(i * 4) as *const u32).read_unaligned() };
    let (offset, pt, nc, wide) = (field(0) as usize, [field(1) as i32, field(2) as i32], field(3) as i32, field(4) != 0);
    let mut files = Vec::new();
    let mut at = offset;
    // At most as many paths as anyone drops at once: a block that isn't a
    // drop ends there rather than reading on.
    while files.len() < 65_536 {
        let mut name: Vec<u16> = Vec::new();
        loop {
            let c = unsafe {
                if wide { (p.add(at) as *const u16).read_unaligned() } else { *p.add(at) as u16 }
            };
            at += if wide { 2 } else { 1 };
            if c == 0 {
                break;
            }
            name.push(c);
        }
        if name.is_empty() {
            break;
        }
        files.push(name);
    }
    unsafe { GlobalUnlock(h) };
    Some((pt, nc, files))
}

/// File `i` of a drop: 0xFFFFFFFF, how many; no buffer, its length (in
/// characters, no NUL); otherwise copied, cut to fit, with a NUL, and the
/// characters copied.
#[no_mangle]
pub unsafe extern "system" fn DragQueryFileW(drop: u64, i: u32, out: *mut u16, cap: u32) -> u32 {
    let Some((_, _, files)) = read_drop(drop) else { return 0 };
    if i == u32::MAX {
        return files.len() as u32;
    }
    let Some(name) = files.get(i as usize) else { return 0 };
    if out.is_null() || cap == 0 {
        return name.len() as u32;
    }
    let n = name.len().min(cap as usize - 1);
    unsafe {
        core::ptr::copy_nonoverlapping(name.as_ptr(), out, n);
        *out.add(n) = 0;
    }
    n as u32
}

/// DragQueryFileW, in the ANSI code page.
#[no_mangle]
pub unsafe extern "system" fn DragQueryFileA(drop: u64, i: u32, out: *mut u8, cap: u32) -> u32 {
    let Some((_, _, files)) = read_drop(drop) else { return 0 };
    if i == u32::MAX {
        return files.len() as u32;
    }
    let Some(name) = files.get(i as usize) else { return 0 };
    let needed = unsafe { WideCharToMultiByte(0, 0, name.as_ptr(), name.len() as i32, core::ptr::null_mut(), 0, 0, 0) }.max(0) as u32;
    if out.is_null() || cap == 0 {
        return needed;
    }
    let n = unsafe { WideCharToMultiByte(0, 0, name.as_ptr(), name.len() as i32, out, cap as i32 - 1, 0, 0) }.max(0) as usize;
    unsafe { *out.add(n) = 0 };
    n as u32
}

/// Where the files were dropped, in the window's client coordinates; TRUE
/// if that's in its client area.
#[no_mangle]
pub unsafe extern "system" fn DragQueryPoint(drop: u64, pt: *mut [i32; 2]) -> Bool {
    let Some((at, nc, _)) = read_drop(drop) else { return 0 };
    if !pt.is_null() {
        unsafe { *pt = at };
    }
    (nc == 0) as Bool
}

/// The program is done with the drop: its memory goes.
#[no_mangle]
pub extern "system" fn DragFinish(drop: u64) {
    if drop != 0 {
        unsafe { GlobalFree(drop) };
    }
}

// -----| folders |-----

/// The user's home folder, or one in it, made if it isn't there (as a
/// Windows profile has them from the start).
fn home(within: &[&str]) -> String {
    let mut w = [0u16; 260];
    let n = unsafe { VeilHomeFolder(w.as_mut_ptr()) } as usize;
    let mut path = String::from_utf16_lossy(&w[..n]);
    for part in within {
        path.push('\\');
        path.push_str(part);
        unsafe { CreateDirectoryW(wide(&path).as_ptr(), 0) };
    }
    path
}

/// Programs' own data (and what they download) has its folders in the home
/// folder; every other user folder is the home folder itself. System folders are C:\SYSTEM.
fn folder_for_csidl(csidl: u32) -> String {
    match csidl & 0xFF {
        0x1A => home(&["AppData", "Roaming"]),
        0x1C => home(&["AppData", "Local"]),
        0x24 | 0x25 | 0x29 | 0x2A => String::from("C:\\system"), // Windows, System, SystemX86, Program Files ...
        0x26 | 0x2B => String::from("C:\\"),
        0x10 | 0x19 => String::from("C:\\desktop"),             // Desktop
        _ => home(&[]),
    }
}

fn copy_path(path: &str, out: *mut u16) {
    let w = wide(path);
    unsafe { core::ptr::copy_nonoverlapping(w.as_ptr(), out, w.len()) };
}

#[no_mangle]
pub unsafe extern "system" fn SHGetFolderPathW(_hwnd: Hwnd, csidl: i32, _token: u64, _flags: u32, out: *mut u16) -> HResult {
    if out.is_null() {
        return E_INVALIDARG;
    }
    let p = folder_for_csidl(csidl as u32);
    if csidl & 0x8000 != 0 {
        // CSIDL_FLAG_CREATE
        let w = wide(&p);
        unsafe { CreateDirectoryW(w.as_ptr(), 0) };
    }
    copy_path(&p, out);
    S_OK
}

#[no_mangle]
pub unsafe extern "system" fn SHGetFolderPathA(hwnd: Hwnd, csidl: i32, token: u64, flags: u32, out: *mut u8) -> HResult {
    let mut w = [0u16; 260];
    let r = unsafe { SHGetFolderPathW(hwnd, csidl, token, flags, w.as_mut_ptr()) };
    if r == S_OK {
        let n = w.iter().position(|&c| c == 0).unwrap_or(0);
        for i in 0..=n {
            unsafe { *out.add(i) = w[i] as u8 };
        }
    }
    r
}

#[no_mangle]
pub unsafe extern "system" fn SHGetSpecialFolderPathW(_hwnd: Hwnd, out: *mut u16, csidl: i32, _create: Bool) -> Bool {
    if out.is_null() {
        return 0;
    }
    copy_path(&folder_for_csidl(csidl as u32), out);
    1
}

/// SHGetKnownFolderPath: a CoTaskMemAlloc'd path.
#[no_mangle]
pub unsafe extern "system" fn SHGetKnownFolderPath(id: *const [u8; 16], _flags: u32, _token: u64, out: *mut *mut u16) -> HResult {
    if out.is_null() {
        return E_INVALIDARG;
    }
    // FOLDERID_Windows, FOLDERID_System, FOLDERID_ProgramFiles start
    // with these bytes; the rest are the user's.
    let first = if id.is_null() { 0 } else { unsafe { u32::from_le_bytes([(*id)[0], (*id)[1], (*id)[2], (*id)[3]]) } };
    let p = match first {
        0xF38BF404 | 0x1AC14E77 | 0x905E63B6 | 0xD65231B0 => String::from("C:\\system"),
        0xB4BFCC3A => String::from("C:\\desktop"),
        0x3EB685DB => folder_for_csidl(0x1A), // FOLDERID_RoamingAppData
        0xF1B32785 => folder_for_csidl(0x1C), // FOLDERID_LocalAppData
        0x374DE290 => home(&["Downloads"]),   // FOLDERID_Downloads
        _ => home(&[]),
    };
    let w = wide(&p);
    let mem = unsafe { CoTaskMemAlloc(w.len() * 2) } as *mut u16;
    if mem.is_null() {
        return 0x8007_000Eu32 as i32;
    }
    unsafe {
        core::ptr::copy_nonoverlapping(w.as_ptr(), mem, w.len());
        *out = mem;
    }
    S_OK
}

/// No shell namespace: item IDs and shell items aren't there yet.
#[no_mangle]
pub unsafe extern "system" fn SHGetSpecialFolderLocation(_hwnd: Hwnd, _csidl: i32, out: *mut usize) -> HResult {
    if !out.is_null() {
        unsafe { *out = 0 };
    }
    E_NOTIMPL
}

#[no_mangle]
pub unsafe extern "system" fn SHGetIDListFromObject(_object: usize, out: *mut usize) -> HResult {
    if !out.is_null() {
        unsafe { *out = 0 };
    }
    E_NOTIMPL
}

#[no_mangle]
pub unsafe extern "system" fn SHGetNameFromIDList(_pidl: usize, _form: u32, out: *mut *mut u16) -> HResult {
    if !out.is_null() {
        unsafe { *out = core::ptr::null_mut() };
    }
    E_NOTIMPL
}

/// Files' properties aren't there yet.
#[no_mangle]
pub unsafe extern "system" fn SHGetPropertyStoreFromParsingName(_path: *const u16, _bc: usize, _flags: u32, _iid: *const [u8; 16], out: *mut usize) -> HResult {
    if !out.is_null() {
        unsafe { *out = 0 };
    }
    E_NOTIMPL
}

/// A folder and those above it that aren't there: an error's number, or 0.
#[no_mangle]
pub unsafe extern "system" fn SHCreateDirectoryExW(_hwnd: Hwnd, path: *const u16, security: usize) -> i32 {
    const ERROR_PATH_NOT_FOUND: u32 = 3;
    const ERROR_BAD_PATHNAME: i32 = 161;
    if path.is_null() {
        return ERROR_BAD_PATHNAME;
    }
    let mut p: Vec<u16> = (0..).map(|i| unsafe { *path.add(i) }).take_while(|&c| c != 0).collect();
    let sep = |c: u16| c == b'\\' as u16 || c == b'/' as u16;
    // It must say where it is ("C:\\...").
    if p.len() < 3 || p[1] != b':' as u16 || !sep(p[2]) {
        return ERROR_BAD_PATHNAME;
    }
    while p.len() > 3 && sep(p[p.len() - 1]) {
        p.pop();
    }
    p.push(0);
    // 0, or why not.
    let make = |p: &[u16]| unsafe { if CreateDirectoryW(p.as_ptr(), security) != 0 { 0 } else { GetLastError() } };
    let mut e = make(&p);
    if e == ERROR_PATH_NOT_FOUND {
        for i in 3..p.len() - 1 {
            if sep(p[i]) {
                let c = core::mem::replace(&mut p[i], 0);
                // (One that's there already is no matter; what is, the last says.)
                make(&p);
                p[i] = c;
            }
        }
        e = make(&p);
    }
    e as i32
}

#[no_mangle]
pub extern "system" fn SHGetPathFromIDListW(_pidl: usize, _out: *mut u16) -> Bool {
    0
}

#[no_mangle]
pub extern "system" fn SHBrowseForFolderW(_bi: *const u8) -> usize {
    0
}

#[no_mangle]
pub extern "system" fn SHAddToRecentDocs(_flags: u32, _pv: usize) {}

#[no_mangle]
pub extern "system" fn SHChangeNotify(_event: i32, _flags: u32, _a: usize, _b: usize) {}

#[no_mangle]
pub extern "system" fn ILFree(_pidl: usize) {}

// -----| running things |-----

/// Programs (.exe) start; documents need file associations, which don't
/// exist yet (SE_ERR_NOASSOC).
fn execute(file: &[u16], params: &[u16], dir: &[u16]) -> u64 {
    let lower: Vec<u16> = file.iter().map(|&c| if (0x41..=0x5A).contains(&c) { c + 32 } else { c }).collect();
    let is_exe = lower.ends_with(&".exe".encode_utf16().collect::<Vec<u16>>()) || !lower.contains(&(b'.' as u16));
    if !is_exe {
        return 31;
    }
    let mut cmd: Vec<u16> = Vec::new();
    cmd.push(b'"' as u16);
    cmd.extend_from_slice(file);
    cmd.push(b'"' as u16);
    if !params.is_empty() {
        cmd.push(b' ' as u16);
        cmd.extend_from_slice(params);
    }
    cmd.push(0);
    let mut dirz = dir.to_vec();
    dirz.push(0);
    // STARTUPINFOW: cb first.
    let mut si = [0u8; 104];
    si[0..4].copy_from_slice(&104u32.to_le_bytes());
    let mut pi = [0u8; 24];
    let ok = unsafe {
        CreateProcessW(core::ptr::null(), cmd.as_mut_ptr(), 0, 0, 0, 0, 0, if dir.is_empty() { core::ptr::null() } else { dirz.as_ptr() }, si.as_ptr(), pi.as_mut_ptr())
    };
    if ok == 0 {
        return 2; // SE_ERR_FNF
    }
    unsafe {
        CloseHandle(u64::from_le_bytes(pi[0..8].try_into().unwrap()));
        CloseHandle(u64::from_le_bytes(pi[8..16].try_into().unwrap()));
    }
    33
}

#[no_mangle]
pub unsafe extern "system" fn ShellExecuteW(_hwnd: Hwnd, _op: *const u16, file: *const u16, params: *const u16, dir: *const u16, _show: i32) -> u64 {
    execute(&unsafe { wstr(file) }, &unsafe { wstr(params) }, &unsafe { wstr(dir) })
}

#[no_mangle]
pub unsafe extern "system" fn ShellExecuteA(_hwnd: Hwnd, _op: *const u8, file: *const u8, params: *const u8, dir: *const u8, _show: i32) -> u64 {
    execute(&unsafe { ansi(file) }, &unsafe { ansi(params) }, &unsafe { ansi(dir) })
}

/// SHELLEXECUTEINFOW: cbSize, fMask, hwnd, verb, file, parameters,
/// directory, nShow, hInstApp, ...
#[no_mangle]
pub unsafe extern "system" fn ShellExecuteExW(info: *mut u8) -> Bool {
    if info.is_null() {
        return 0;
    }
    let rd = |o: usize| unsafe { *(info.add(o) as *const u64) };
    let r = execute(&unsafe { wstr(rd(24) as *const u16) }, &unsafe { wstr(rd(32) as *const u16) }, &unsafe { wstr(rd(40) as *const u16) });
    unsafe { *(info.add(56) as *mut u64) = r };
    (r > 32) as Bool
}

/// Split a command line as the C runtime does; one LocalAlloc'd block of
/// pointers then strings.
#[no_mangle]
pub unsafe extern "system" fn CommandLineToArgvW(line: *const u16, count: *mut i32) -> *mut *mut u16 {
    let s = unsafe { wstr(line) };
    let mut args: Vec<Vec<u16>> = Vec::new();
    let mut i = 0;
    let q = b'"' as u16;
    let bs = b'\\' as u16;
    // The program name: up to the closing quote or a space, no escapes.
    if !s.is_empty() {
        let mut a = Vec::new();
        if s[0] == q {
            i = 1;
            while i < s.len() && s[i] != q {
                a.push(s[i]);
                i += 1;
            }
            i += 1;
        } else {
            while i < s.len() && s[i] > 32 {
                a.push(s[i]);
                i += 1;
            }
        }
        args.push(a);
    }
    loop {
        while i < s.len() && (s[i] == 32 || s[i] == 9) {
            i += 1;
        }
        if i >= s.len() {
            break;
        }
        let mut a = Vec::new();
        let mut quoted = false;
        while i < s.len() && (quoted || (s[i] != 32 && s[i] != 9)) {
            if s[i] == bs {
                let mut n = 0;
                while i < s.len() && s[i] == bs {
                    n += 1;
                    i += 1;
                }
                if i < s.len() && s[i] == q {
                    a.extend(core::iter::repeat_n(bs, n / 2));
                    if n % 2 == 1 {
                        a.push(q);
                        i += 1;
                    }
                } else {
                    a.extend(core::iter::repeat_n(bs, n));
                }
            } else if s[i] == q {
                if quoted && i + 1 < s.len() && s[i + 1] == q {
                    a.push(q);
                    i += 2;
                    continue;
                }
                quoted = !quoted;
                i += 1;
            } else {
                a.push(s[i]);
                i += 1;
            }
        }
        args.push(a);
    }
    let ptrs = (args.len() + 1) * 8;
    let chars: usize = args.iter().map(|a| a.len() + 1).sum();
    let block = unsafe { LocalAlloc(0x40, ptrs + chars * 2) };
    if block.is_null() {
        return core::ptr::null_mut();
    }
    let table = block as *mut *mut u16;
    let mut text = unsafe { block.add(ptrs) } as *mut u16;
    for (k, a) in args.iter().enumerate() {
        unsafe {
            *table.add(k) = text;
            core::ptr::copy_nonoverlapping(a.as_ptr(), text, a.len());
            *text.add(a.len()) = 0;
            text = text.add(a.len() + 1);
        }
    }
    if !count.is_null() {
        unsafe { *count = args.len() as i32 };
    }
    table
}

// -----| icons from files |-----

/// The `index`th icon of a module (only the first is found by index 0;
/// negative indexes are resource ids).
fn extract(file: &[u16], index: i32, size: i32) -> u64 {
    let mut name = file.to_vec();
    name.push(0);
    let module = unsafe { LoadLibraryExW(name.as_ptr(), 0, 0x2) }; // LOAD_LIBRARY_AS_DATAFILE
    let module = if module == 0 { unsafe { GetModuleHandleW(core::ptr::null()) } } else { module };
    let id = if index < 0 { (-index) as usize } else { 1 + index as usize };
    let h = unsafe { LoadImageW(module, id as *const u16, 1, size, size, 0) };
    if h == 0 && index == 0 {
        return unsafe { LoadIconW(0, 32512usize as *const u16) };
    }
    unsafe { FreeLibrary(module) };
    h
}

#[no_mangle]
pub unsafe extern "system" fn ExtractIconW(_inst: u64, file: *const u16, index: u32) -> u64 {
    extract(&unsafe { wstr(file) }, index as i32, 32)
}

#[no_mangle]
pub unsafe extern "system" fn ExtractIconExW(file: *const u16, index: i32, large: *mut u64, small: *mut u64, n: u32) -> u32 {
    let f = unsafe { wstr(file) };
    if index == -1 {
        return 1;
    }
    unsafe {
        if !large.is_null() && n > 0 {
            *large = extract(&f, index, 32);
        }
        if !small.is_null() && n > 0 {
            *small = extract(&f, index, 16);
        }
    }
    1
}

/// SHFILEINFOW: hIcon, iIcon, dwAttributes, szDisplayName[260],
/// szTypeName[80]: the display name is the file name.
#[no_mangle]
pub unsafe extern "system" fn SHGetFileInfoW(path: *const u16, _attrs: u32, info: *mut u8, size: u32, flags: u32) -> usize {
    if info.is_null() || (size as usize) < 696 {
        return 0;
    }
    unsafe { core::ptr::write_bytes(info, 0, 696) };
    let p = unsafe { wstr(path) };
    let name_at = p.iter().rposition(|&c| c == b'\\' as u16 || c == b'/' as u16).map_or(0, |i| i + 1);
    let name = &p[name_at..];
    unsafe { core::ptr::copy_nonoverlapping(name.as_ptr(), info.add(16) as *mut u16, name.len().min(259)) };
    if flags & 0x100 != 0 {
        // SHGFI_ICON: the application icon.
        unsafe { *(info as *mut u64) = LoadIconW(0, 32512usize as *const u16) };
    }
    1
}

/// No notification area yet.
#[no_mangle]
pub extern "system" fn Shell_NotifyIconW(_msg: u32, _data: *const u8) -> Bool {
    0
}

#[no_mangle]
pub extern "system" fn SHFileOperationW(_op: *mut u8) -> i32 {
    0x78 // DE_ACCESSDENIEDSRC: not done
}

#[no_mangle]
pub extern "system" fn SHGetMalloc(out: *mut usize) -> HResult {
    if !out.is_null() {
        unsafe { *out = 0 };
    }
    E_NOTIMPL
}

// -----| what the taskbar and notifications know |-----

/// The ID that groups a program's windows on the taskbar. VEILOS's taskbar
/// goes by the program; the ID is kept for the program to read back.
static APP_ID: dllrt::Lock<Vec<u16>> = dllrt::Lock::new(Vec::new());

#[no_mangle]
pub unsafe extern "system" fn SetCurrentProcessExplicitAppUserModelID(id: *const u16) -> HResult {
    if id.is_null() {
        return E_INVALIDARG;
    }
    let mut id = unsafe { wstr(id) };
    id.push(0);
    *APP_ID.lock() = id;
    S_OK
}

#[no_mangle]
pub unsafe extern "system" fn GetCurrentProcessExplicitAppUserModelID(out: *mut *mut u16) -> HResult {
    let id = APP_ID.lock();
    if out.is_null() || id.is_empty() {
        return E_INVALIDARG;
    }
    let mem = unsafe { CoTaskMemAlloc(id.len() * 2) } as *mut u16;
    if mem.is_null() {
        return 0x8007_000Eu32 as i32; // E_OUTOFMEMORY
    }
    unsafe {
        core::ptr::copy_nonoverlapping(id.as_ptr(), mem, id.len());
        *out = mem;
    }
    S_OK
}

/// QUNS_ACCEPTS_NOTIFICATIONS: nothing here keeps them back.
#[no_mangle]
pub unsafe extern "system" fn SHQueryUserNotificationState(out: *mut u32) -> HResult {
    if out.is_null() {
        return E_INVALIDARG;
    }
    unsafe { *out = 5 };
    S_OK
}

/// Whether the program runs with an administrator's rights: programs never
/// have a raised token (ntdll's TokenElevation).
#[no_mangle]
pub extern "system" fn IsUserAnAdmin() -> Bool {
    0
}

/// The taskbar: where it is, and whether it (or one of a program's own)
/// hides. Programs can't add bars of theirs.
#[no_mangle]
pub unsafe extern "system" fn SHAppBarMessage(what: u32, data: *mut u8) -> usize {
    const ABM_GETSTATE: u32 = 4;
    const ABM_GETTASKBARPOS: u32 = 5;
    const ABM_GETAUTOHIDEBAR: u32 = 7;
    const ABM_GETAUTOHIDEBAREX: u32 = 11;
    match what {
        // It never hides by itself, and there are no others.
        ABM_GETSTATE | ABM_GETAUTOHIDEBAR | ABM_GETAUTOHIDEBAREX => 0,
        // APPBARDATA: uEdge at 20, rc at 24. Along the bottom, below what
        // SPI_GETWORKAREA leaves.
        ABM_GETTASKBARPOS if !data.is_null() => {
            let mut work = [0i32; 4];
            let (w, h) = unsafe {
                SystemParametersInfoW(0x30, 0, &mut work as *mut _ as *mut u8, 0);
                (GetSystemMetrics(0), GetSystemMetrics(1))
            };
            unsafe {
                (data.add(20) as *mut u32).write_unaligned(3);
                (data.add(24) as *mut [i32; 4]).write_unaligned([0, work[3], w, h]);
            }
            1
        }
        _ => {
            let line = alloc::format!("[SHELL32] SHAppBarMessage({what}) isn't implemented yet\n\0");
            unsafe { OutputDebugStringA(line.as_ptr()) };
            0
        }
    }
}

macro_rules! missing {
    ($($name:ident -> $answer:expr),* $(,)?) => {
        $(
            #[no_mangle]
            pub extern "system" fn $name() -> i64 {
                unsafe { OutputDebugStringA(concat!("[SHELL32] ", stringify!($name), " isn't implemented yet\n\0").as_ptr()) };
                $answer as i64
            }
        )*
    };
}

missing! {
    SHChangeNotifyRegister -> 0, SHChangeNotifyDeregister -> 0, ILCreateFromPathW -> 0,
    SHCreateAssociationRegistration -> E_NOTIMPL, SHGetDesktopFolder -> E_NOTIMPL, SHGetPropertyStoreForWindow -> E_NOTIMPL, SHGetStockIconInfo -> E_NOTIMPL,
    SHOpenFolderAndSelectItems -> E_NOTIMPL, SHOpenWithDialog -> E_NOTIMPL, SHParseDisplayName -> E_NOTIMPL,
}
