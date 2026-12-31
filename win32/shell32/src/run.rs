//! ShellExecute: starts programs, opens shortcuts by what they're to, and
//! other files with the program that's registered for their kind.

use alloc::vec::Vec;

use crate::shortcut::{expand, Shortcut};
use crate::{ansi, wide, wstr, Bool, CloseHandle, CreateProcessW, GetLastError, Hwnd};

#[link(name = "kernel32", kind = "raw-dylib")]
unsafe extern "system" {
    fn VeilCreateProcessAsAdministrator(cmd: *mut u16, dir: *const u16, si: *const u8, pi: *mut u8) -> Bool;
    fn RegGetValueW(key: u64, sub: *const u16, name: *const u16, flags: u32, kind: *mut u32, data: *mut u8, size: *mut u32) -> u32;
    fn SearchPathW(path: *const u16, file: *const u16, ext: *const u16, n: u32, out: *mut u16, part: *mut *mut u16) -> u32;
    fn SetLastError(code: u32);
}

const SE_ERR_FNF: u64 = 2;
const SE_ERR_ACCESSDENIED: u64 = 5;
const SE_ERR_NOASSOC: u64 = 31;
const ERROR_NO_ASSOCIATION: u32 = 1155;
const ERROR_CANCELLED: u32 = 1223;
const ERROR_ELEVATION_REQUIRED: u32 = 740;

struct Ask<'a> {
    window: Hwnd,
    verb: &'a [u16],
    params: &'a [u16],
    folder: &'a [u16],
    show: u32,
    /// Don't show a message box about what went wrong.
    quiet: bool,
}

fn lower(s: &[u16]) -> Vec<u16> {
    s.iter().map(|&c| if (0x41..=0x5A).contains(&c) { c + 32 } else { c }).collect()
}

/// ".txt", in lower case; nothing for a name without one.
fn extension(file: &[u16]) -> Vec<u16> {
    let name = &file[file.iter().rposition(|&c| c == b'\\' as u16 || c == b'/' as u16).map_or(0, |i| i + 1)..];
    name.iter().rposition(|&c| c == b'.' as u16).map_or(Vec::new(), |i| lower(&name[i..]))
}

/// A key's value under HKEY_CLASSES_ROOT.
fn class_value(key: &[u16]) -> Option<Vec<u16>> {
    const HKEY_CLASSES_ROOT: u64 = 0xFFFF_FFFF_8000_0000;
    let key: Vec<u16> = key.iter().copied().chain([0]).collect();
    let mut out = alloc::vec![0u16; 1024];
    let mut size = 2048u32;
    let r = unsafe { RegGetValueW(HKEY_CLASSES_ROOT, key.as_ptr(), core::ptr::null(), 2, core::ptr::null_mut(), out.as_mut_ptr() as *mut u8, &mut size) };
    let n = out.iter().position(|&c| c == 0)?;
    out.truncate(n);
    (r == 0 && n > 0).then_some(out)
}

/// The command that opens a kind of file (or a "scheme:"), with `file` where it
/// says "%1".
fn command_for(kind: &[u16], verb: &[u16], file: &[u16], params: &[u16]) -> Option<Vec<u16>> {
    // A ".txt" says which class it is; a scheme is one (its value is only what
    // it's called: "URL:Visual Studio Code").
    let class = Some(kind).filter(|k| k.first() == Some(&(b'.' as u16))).and_then(class_value).unwrap_or_else(|| kind.to_vec());
    let verb = if verb.is_empty() { "open".encode_utf16().collect() } else { lower(verb) };
    let key: Vec<u16> = class.iter().copied().chain("\\shell\\".encode_utf16()).chain(verb).chain("\\command".encode_utf16()).collect();
    let command = class_value(&key)?;
    let mut out = Vec::new();
    let mut named = false;
    let mut i = 0;
    while i < command.len() {
        let next = command.get(i + 1).copied().and_then(|c| char::from_u32(c as u32));
        match next.filter(|_| command[i] == b'%' as u16) {
            Some('1' | 'l' | 'L') => {
                out.extend_from_slice(file);
                named = true;
            }
            Some('*') => out.extend_from_slice(params),
            _ => {
                out.push(command[i]);
                i += 1;
                continue;
            }
        }
        i += 2;
    }
    if !named {
        out.extend(" \"".encode_utf16().chain(file.iter().copied()).chain("\"".encode_utf16()));
    }
    Some(out)
}

fn quoted(file: &[u16], params: &[u16]) -> Vec<u16> {
    let mut c: Vec<u16> = [b'"' as u16].into_iter().chain(file.iter().copied()).chain([b'"' as u16]).collect();
    if !params.is_empty() {
        c.push(b' ' as u16);
        c.extend_from_slice(params);
    }
    c
}

/// Starts a command line: the process, or a SE_ERR_*, the last error saying
/// more.
fn start(mut command: Vec<u16>, ask: &Ask) -> Result<u64, u64> {
    command.push(0);
    let folder: Vec<u16> = ask.folder.iter().copied().chain([0]).collect();
    let folder = if ask.folder.is_empty() { core::ptr::null() } else { folder.as_ptr() };
    // STARTUPINFOW: its size, STARTF_USESHOWWINDOW and how to show it.
    let mut si = [0u64; 13];
    si[0] = 104;
    let bytes = si.as_mut_ptr() as *mut u8;
    unsafe {
        (bytes.add(60) as *mut u32).write_unaligned(1);
        (bytes.add(64) as *mut u16).write_unaligned(ask.show as u16);
    }
    let mut pi = [0u64; 3];
    let (si, pi_at) = (si.as_ptr() as *const u8, pi.as_mut_ptr() as *mut u8);
    let admin = lower(ask.verb).iter().copied().eq("runas".encode_utf16());
    let ok = unsafe {
        if admin {
            VeilCreateProcessAsAdministrator(command.as_mut_ptr(), folder, si, pi_at)
        } else {
            const CREATE_NEW_CONSOLE: u32 = 0x10;
            CreateProcessW(core::ptr::null(), command.as_mut_ptr(), 0, 0, 0, CREATE_NEW_CONSOLE, 0, folder, si, pi_at)
        }
    };
    if ok != 0 {
        unsafe { CloseHandle(pi[1]) };
        return Ok(pi[0]);
    }
    let e = unsafe { GetLastError() };
    if e == ERROR_ELEVATION_REQUIRED {
        // Windows would ask for an administrator's password; nobody is asked
        // here, so it's as if they had said no.
        if !ask.quiet {
            let text = "This program needs an administrator account.\n\nSign in as an administrator, then run it again.";
            unsafe { crate::MessageBoxW(ask.window, wide(text).as_ptr(), wide("Administrator needed").as_ptr(), 0x30) };
        }
        unsafe { SetLastError(ERROR_CANCELLED) };
        return Err(SE_ERR_ACCESSDENIED);
    }
    unsafe { SetLastError(e) };
    Err(if e == 5 { SE_ERR_ACCESSDENIED } else { SE_ERR_FNF })
}

fn is(ext: &[u16], what: &str) -> bool {
    ext.iter().copied().eq(what.encode_utf16())
}

/// Ok(0): done, with no process of its own.
fn execute(file: &[u16], ask: &Ask) -> Result<u64, u64> {
    let quote = b'"' as u16;
    let file = expand(file.strip_prefix(&[quote]).and_then(|f| f.strip_suffix(&[quote])).unwrap_or(file));
    let ext = extension(&file);
    if ext.is_empty() || is(&ext, ".exe") || is(&ext, ".com") || is(&ext, ".bat") || is(&ext, ".cmd") || is(&ext, ".tmp") {
        // "scheme:..." is somebody's to open, not a program.
        let scheme = file.iter().position(|&c| c == b':' as u16).filter(|&i| i > 1);
        if let Some(i) = scheme {
            return open(&file[..i], &file, ask);
        }
        // One in the folder it's to start in comes first.
        let mut at = file.clone();
        if !file.contains(&(b'\\' as u16)) && !ask.folder.is_empty() {
            let mut p = ask.folder.to_vec();
            p.push(b'\\' as u16);
            p.extend_from_slice(&file);
            if crate::item::attributes(&p) != crate::item::NONE {
                at = p;
            }
        }
        return start(quoted(&at, ask.params), ask);
    }
    if file.windows(3).any(|w| w == [b':' as u16, b'/' as u16, b'/' as u16]) {
        let i = file.iter().position(|&c| c == b':' as u16).unwrap();
        return open(&file[..i], &file, ask);
    }
    let path = find(&file, ask.folder);
    if crate::item::attributes(&path) == crate::item::NONE {
        unsafe { SetLastError(2) };
        return Err(SE_ERR_FNF);
    }
    if is(&ext, ".lnk") {
        let Ok(link) = Shortcut::read(&path) else {
            unsafe { SetLastError(ERROR_NO_ASSOCIATION) };
            return Err(SE_ERR_NOASSOC);
        };
        if is(&extension(&link.target), ".lnk") {
            return Err(SE_ERR_NOASSOC);
        }
        let mut params = link.arguments;
        if !ask.params.is_empty() {
            params.push(b' ' as u16);
            params.extend_from_slice(ask.params);
        }
        return execute(&link.target, &Ask { params: &params, folder: &expand(&link.folder), show: link.show, ..*ask });
    }
    if is(&ext, ".msi") {
        let how = if is(&lower(ask.verb), "uninstall") { "msiexec.exe /x \"" } else { "msiexec.exe /i \"" };
        let mut c: Vec<u16> = how.encode_utf16().chain(path.iter().copied()).chain("\" ".encode_utf16()).collect();
        c.extend_from_slice(ask.params);
        return start(c, ask);
    }
    open(&ext, &path, ask)
}

/// A document's whole path.
fn find(file: &[u16], folder: &[u16]) -> Vec<u16> {
    let (f, d) = (crate::item::z(file), crate::item::z(folder));
    let mut out = [0u16; 520];
    let n = unsafe { SearchPathW(if folder.is_empty() { core::ptr::null() } else { d.as_ptr() }, f.as_ptr(), core::ptr::null(), 520, out.as_mut_ptr(), core::ptr::null_mut()) } as usize;
    if n == 0 || n >= out.len() { file.to_vec() } else { out[..n].to_vec() }
}

fn open(kind: &[u16], file: &[u16], ask: &Ask) -> Result<u64, u64> {
    match command_for(kind, ask.verb, file, ask.params) {
        Some(c) => start(c, ask),
        None => {
            unsafe { SetLastError(ERROR_NO_ASSOCIATION) };
            Err(SE_ERR_NOASSOC)
        }
    }
}

/// More than 32 if it started.
fn simply(window: Hwnd, verb: &[u16], file: &[u16], params: &[u16], folder: &[u16], show: i32) -> u64 {
    match execute(file, &Ask { window, verb, params, folder, show: show as u32, quiet: false }) {
        Ok(process) => {
            if process != 0 {
                unsafe { CloseHandle(process) };
            }
            42
        }
        Err(e) => e,
    }
}

#[no_mangle]
pub unsafe extern "system" fn ShellExecuteW(hwnd: Hwnd, verb: *const u16, file: *const u16, params: *const u16, dir: *const u16, show: i32) -> u64 {
    unsafe { simply(hwnd, &wstr(verb), &wstr(file), &wstr(params), &wstr(dir), show) }
}

#[no_mangle]
pub unsafe extern "system" fn ShellExecuteA(hwnd: Hwnd, verb: *const u8, file: *const u8, params: *const u8, dir: *const u8, show: i32) -> u64 {
    unsafe { simply(hwnd, &ansi(verb), &ansi(file), &ansi(params), &ansi(dir), show) }
}

/// SHELLEXECUTEINFO: cbSize, fMask, hwnd, verb, file, parameters, directory,
/// nShow, hInstApp, an ID list, a class, its key, a hot key, an icon, hProcess.
unsafe fn execute_ex(info: *mut u8, text: unsafe fn(u64) -> Vec<u16>) -> Bool {
    const SEE_MASK_IDLIST: u32 = 4;
    const SEE_MASK_NOCLOSEPROCESS: u32 = 0x40;
    const SEE_MASK_FLAG_NO_UI: u32 = 0x400;
    if info.is_null() {
        return 0;
    }
    unsafe {
        let at = |o: usize| (info.add(o) as *const u64).read_unaligned();
        let (mask, show) = ((info.add(4) as *const u32).read_unaligned(), (info.add(48) as *const u32).read_unaligned());
        let (verb, mut file, params, folder) = (text(at(16)), text(at(24)), text(at(32)), text(at(40)));
        if file.is_empty() && mask & SEE_MASK_IDLIST != 0 {
            file = crate::places::path_of(at(64) as *const u16).unwrap_or_default();
        }
        let ask = Ask { window: at(8), verb: &verb, params: &params, folder: &folder, show, quiet: mask & SEE_MASK_FLAG_NO_UI != 0 };
        let r = execute(&file, &ask);
        let mut process = r.unwrap_or(0);
        if mask & SEE_MASK_NOCLOSEPROCESS == 0 && process != 0 {
            CloseHandle(process);
            process = 0;
        }
        (info.add(56) as *mut u64).write_unaligned(r.map_or_else(|e| e, |_| 42));
        if mask & SEE_MASK_NOCLOSEPROCESS != 0 {
            (info.add(104) as *mut u64).write_unaligned(process);
        }
        r.is_ok() as Bool
    }
}

#[no_mangle]
pub unsafe extern "system" fn ShellExecuteExW(info: *mut u8) -> Bool {
    unsafe { execute_ex(info, |p| wstr(p as *const u16)) }
}

#[no_mangle]
pub unsafe extern "system" fn ShellExecuteExA(info: *mut u8) -> Bool {
    unsafe { execute_ex(info, |p| ansi(p as *const u8)) }
}
