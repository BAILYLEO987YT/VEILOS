//! What the installer asks of Windows: files, the registry, folders,
//! programs.

use alloc::string::{String, ToString};
use alloc::vec;
use alloc::vec::Vec;
use core::ptr::{null, null_mut};

use crate::cab::Source;

pub type Bool = i32;

#[link(name = "kernel32", kind = "raw-dylib")]
unsafe extern "system" {
    pub fn CloseHandle(h: u64) -> Bool;
    pub fn GetLastError() -> u32;
    fn CreateFileW(name: *const u16, access: u32, share: u32, sa: usize, disposition: u32, flags: u32, template: u64) -> u64;
    fn ReadFile(h: u64, to: *mut u8, n: u32, done: *mut u32, overlapped: usize) -> Bool;
    fn WriteFile(h: u64, from: *const u8, n: u32, done: *mut u32, overlapped: usize) -> Bool;
    fn SetFilePointerEx(h: u64, to: i64, now: *mut i64, from: u32) -> Bool;
    fn GetFileSizeEx(h: u64, size: *mut i64) -> Bool;
    fn GetFileAttributesW(name: *const u16) -> u32;
    fn SetFileAttributesW(name: *const u16, attributes: u32) -> Bool;
    fn CreateDirectoryW(name: *const u16, sa: usize) -> Bool;
    fn RemoveDirectoryW(name: *const u16) -> Bool;
    fn DeleteFileW(name: *const u16) -> Bool;
    fn MoveFileExW(from: *const u16, to: *const u16, flags: u32) -> Bool;
    fn CopyFileW(from: *const u16, to: *const u16, fail: Bool) -> Bool;
    fn FindFirstFileW(name: *const u16, data: *mut u8) -> u64;
    fn FindNextFileW(h: u64, data: *mut u8) -> Bool;
    fn FindClose(h: u64) -> Bool;
    fn GetFullPathNameW(name: *const u16, n: u32, out: *mut u16, part: usize) -> u32;
    fn GetEnvironmentVariableW(name: *const u16, out: *mut u16, n: u32) -> u32;
    fn ExpandEnvironmentStringsW(from: *const u16, to: *mut u16, n: u32) -> u32;
    fn GetTickCount64() -> u64;
    fn GetTempPathW(n: u32, out: *mut u16) -> u32;
    fn GetSystemDirectoryW(out: *mut u16, n: u32) -> u32;
    fn GetWindowsDirectoryW(out: *mut u16, n: u32) -> u32;
    pub fn GetCurrentProcessId() -> u32;
    fn MultiByteToWideChar(cp: u32, flags: u32, s: *const u8, n: i32, out: *mut u16, cap: i32) -> i32;
    fn WideCharToMultiByte(cp: u32, flags: u32, s: *const u16, n: i32, out: *mut u8, cap: i32, default: usize, used: usize) -> i32;
    fn OutputDebugStringA(text: *const u8);
    fn CreateProcessW(app: *const u16, cmd: *mut u16, psa: usize, tsa: usize, inherit: Bool, flags: u32, env: usize,
                      dir: *const u16, si: *const u8, pi: *mut u8) -> Bool;
    pub fn WaitForSingleObject(h: u64, ms: u32) -> u32;
    pub fn GetExitCodeProcess(h: u64, code: *mut u32) -> Bool;
    fn GetFileVersionInfoW(name: *const u16, h: u32, cap: u32, out: *mut u8) -> Bool;
    fn GetFileVersionInfoSizeW(name: *const u16, h: *mut u32) -> u32;
    fn VerQueryValueW(block: *const u8, sub: *const u16, out: *mut *const u8, n: *mut u32) -> Bool;
    fn WritePrivateProfileStringW(section: *const u16, key: *const u16, value: *const u16, file: *const u16) -> Bool;
    fn GetPrivateProfileStringW(section: *const u16, key: *const u16, default: *const u16, out: *mut u16, n: u32, file: *const u16) -> u32;
    fn GetComputerNameW(out: *mut u16, n: *mut u32) -> Bool;
    fn GetUserNameW(out: *mut u16, n: *mut u32) -> Bool;
    fn GetSystemTime(out: *mut [u16; 8]);
    fn GetUserDefaultLangID() -> u16;
    fn OpenProcessToken(process: u64, access: u32, out: *mut u64) -> Bool;
    fn GetTokenInformation(token: u64, class: u32, out: *mut u8, n: u32, needed: *mut u32) -> Bool;
    fn ConvertSidToStringSidW(sid: *const u8, out: *mut *mut u16) -> Bool;
    fn LocalFree(p: *mut u16) -> usize;
    fn IsWow64GuestMachineSupported(machine: u16, supported: *mut Bool) -> i32;
    fn RegOpenKeyExW(key: u64, sub: *const u16, options: u32, sam: u32, out: *mut u64) -> u32;
    fn RegCreateKeyExW(key: u64, sub: *const u16, r: u32, class: usize, options: u32, sam: u32, sa: usize, out: *mut u64, how: *mut u32) -> u32;
    fn RegCloseKey(key: u64) -> u32;
    fn RegQueryValueExW(key: u64, name: *const u16, r: usize, kind: *mut u32, data: *mut u8, n: *mut u32) -> u32;
    fn RegSetValueExW(key: u64, name: *const u16, r: u32, kind: u32, data: *const u8, n: u32) -> u32;
    fn RegDeleteValueW(key: u64, name: *const u16) -> u32;
    fn RegDeleteKeyExW(key: u64, sub: *const u16, sam: u32, r: u32) -> u32;
    fn RegEnumKeyExW(key: u64, i: u32, name: *mut u16, n: *mut u32, r: usize, class: usize, cn: usize, time: usize) -> u32;
    fn RegEnumValueW(key: u64, i: u32, name: *mut u16, n: *mut u32, r: usize, kind: usize, data: usize, size: usize) -> u32;
}

#[link(name = "shell32", kind = "raw-dylib")]
unsafe extern "system" {
    fn SHGetFolderPathW(hwnd: u64, csidl: i32, token: u64, flags: u32, out: *mut u16) -> i32;
    fn IsUserAnAdmin() -> Bool;
    fn ShellExecuteExW(info: *mut ShellExecute) -> Bool;
}

pub fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain([0]).collect()
}

pub fn text(w: &[u16]) -> String {
    String::from_utf16_lossy(&w[..w.iter().position(|&c| c == 0).unwrap_or(w.len())])
}

/// # Safety
/// `p` is null or a NUL-terminated text.
pub unsafe fn from_ptr(p: *const u16) -> String {
    if p.is_null() {
        return String::new();
    }
    let n = (0..).position(|i| unsafe { *p.add(i) } == 0).unwrap_or(0);
    String::from_utf16_lossy(unsafe { core::slice::from_raw_parts(p, n) })
}

/// Ask with a growing buffer: `f` says how long the text is, or how long the
/// buffer must be.
fn grown(mut f: impl FnMut(*mut u16, u32) -> u32) -> String {
    let mut b = vec![0u16; 300];
    loop {
        let n = f(b.as_mut_ptr(), b.len() as u32) as usize;
        if n < b.len() {
            return String::from_utf16_lossy(&b[..n]);
        }
        b.resize(n + 1, 0);
    }
}

pub fn decode(b: &[u8], code_page: u32) -> String {
    if b.is_ascii() || code_page == 65001 {
        return String::from_utf8_lossy(b).into_owned();
    }
    let mut out = vec![0u16; b.len() + 1];
    let n = unsafe { MultiByteToWideChar(code_page, 0, b.as_ptr(), b.len() as i32, out.as_mut_ptr(), out.len() as i32) };
    String::from_utf16_lossy(&out[..n.max(0) as usize])
}

/// In single bytes, as programs without UTF-16 have texts.
pub fn encode(s: &str) -> Vec<u8> {
    if s.is_ascii() {
        return s.as_bytes().to_vec();
    }
    let w = wide(s);
    let mut out = vec![0u8; w.len() * 3];
    let n = unsafe { WideCharToMultiByte(0, 0, w.as_ptr(), w.len() as i32 - 1, out.as_mut_ptr(), out.len() as i32, 0, 0) };
    out.truncate(n.max(0) as usize);
    out
}

pub fn milliseconds() -> u64 {
    unsafe { GetTickCount64() }
}

pub fn debug(s: &str) {
    let s: Vec<u8> = s.bytes().chain([0]).collect();
    unsafe { OutputDebugStringA(s.as_ptr()) };
}

// -----| files |-----

const INVALID: u64 = u64::MAX;
pub const DIRECTORY: u32 = 0x10;
const READ_ONLY: u32 = 1;

pub struct File(u64);

impl File {
    pub fn open(name: &str) -> Option<File> {
        let h = unsafe { CreateFileW(wide(name).as_ptr(), 0x8000_0000, 1 | 4, 0, 3, 0, 0) };
        (h != INVALID).then_some(File(h))
    }
    /// A new file, over any that's there.
    pub fn create(name: &str) -> Result<File, u32> {
        let h = unsafe { CreateFileW(wide(name).as_ptr(), 0x4000_0000, 1, 0, 2, 0, 0) };
        if h == INVALID { Err(unsafe { GetLastError() }) } else { Ok(File(h)) }
    }
    pub fn write(&self, b: &[u8]) -> Result<(), u32> {
        let mut done = 0;
        for b in b.chunks(1 << 20) {
            if unsafe { WriteFile(self.0, b.as_ptr(), b.len() as u32, &mut done, 0) } == 0 || done as usize != b.len() {
                return Err(unsafe { GetLastError() });
            }
        }
        Ok(())
    }
}

impl Drop for File {
    fn drop(&mut self) {
        unsafe { CloseHandle(self.0) };
    }
}

impl Source for File {
    fn len(&self) -> u64 {
        let mut n = 0;
        unsafe { GetFileSizeEx(self.0, &mut n) };
        n as u64
    }
    fn read(&self, at: u64, to: &mut [u8]) -> bool {
        let mut done = 0;
        (unsafe { SetFilePointerEx(self.0, at as i64, null_mut(), 0) }) != 0
            && unsafe { ReadFile(self.0, to.as_mut_ptr(), to.len() as u32, &mut done, 0) } != 0
            && done as usize == to.len()
    }
}

fn did(ok: Bool) -> Result<(), u32> {
    if ok != 0 { Ok(()) } else { Err(unsafe { GetLastError() }.max(1)) }
}

/// None: there's nothing by that name.
pub fn attributes(name: &str) -> Option<u32> {
    let a = unsafe { GetFileAttributesW(wide(name).as_ptr()) };
    (a != u32::MAX).then_some(a)
}
pub fn is_file(name: &str) -> bool {
    attributes(name).is_some_and(|a| a & DIRECTORY == 0)
}
pub fn is_folder(name: &str) -> bool {
    attributes(name).is_some_and(|a| a & DIRECTORY != 0)
}
pub fn set_attributes(name: &str, a: u32) {
    unsafe { SetFileAttributesW(wide(name).as_ptr(), a) };
}
pub fn make_folder(name: &str) -> Result<(), u32> {
    did(unsafe { CreateDirectoryW(wide(name).as_ptr(), 0) })
}
pub fn remove_folder(name: &str) -> bool {
    unsafe { RemoveDirectoryW(wide(name).as_ptr()) != 0 }
}
pub fn delete(name: &str) -> Result<(), u32> {
    if attributes(name).is_some_and(|a| a & READ_ONLY != 0) {
        set_attributes(name, 0x80);
    }
    did(unsafe { DeleteFileW(wide(name).as_ptr()) })
}
pub fn delete_at_restart(name: &str) {
    unsafe { MoveFileExW(wide(name).as_ptr(), null(), 4) };
}
pub fn rename(from: &str, to: &str) -> Result<(), u32> {
    did(unsafe { MoveFileExW(wide(from).as_ptr(), wide(to).as_ptr(), 1) })
}
pub fn rename_at_restart(from: &str, to: &str) -> Result<(), u32> {
    did(unsafe { MoveFileExW(wide(from).as_ptr(), wide(to).as_ptr(), 1 | 4) })
}
pub fn copy(from: &str, to: &str) -> Result<(), u32> {
    did(unsafe { CopyFileW(wide(from).as_ptr(), wide(to).as_ptr(), 0) })
}
/// The names in a folder that fit `mask`, and whether each is a folder.
pub fn list(folder: &str, mask: &str) -> Vec<(String, bool)> {
    let mut data = [0u8; 600];
    let mut out = Vec::new();
    let h = unsafe { FindFirstFileW(wide(&(folder.to_string() + mask)).as_ptr(), data.as_mut_ptr()) };
    if h == INVALID {
        return out;
    }
    loop {
        let name: Vec<u16> = data[44..44 + 520].chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
        let name = text(&name);
        if name != "." && name != ".." {
            out.push((name, data[0] as u32 & DIRECTORY != 0));
        }
        if unsafe { FindNextFileW(h, data.as_mut_ptr()) } == 0 {
            break;
        }
    }
    unsafe { FindClose(h) };
    out
}
pub fn full_path(name: &str) -> String {
    let name = wide(name);
    grown(|b, n| unsafe { GetFullPathNameW(name.as_ptr(), n, b, 0) })
}
/// A program's version, "1.2.3.4".
pub fn file_version(name: &str) -> Option<String> {
    let name = wide(name);
    let n = unsafe { GetFileVersionInfoSizeW(name.as_ptr(), null_mut()) };
    let mut b = vec![0u8; n as usize];
    let (mut p, mut len) = (null(), 0);
    if n == 0 || unsafe { GetFileVersionInfoW(name.as_ptr(), 0, n, b.as_mut_ptr()) } == 0
        || unsafe { VerQueryValueW(b.as_ptr(), wide("\\").as_ptr(), &mut p, &mut len) } == 0 || len < 52 {
        return None;
    }
    let v = |i: usize| unsafe { (p as *const u32).add(i).read_unaligned() };
    let (high, low) = (v(2), v(3));
    Some(alloc::format!("{}.{}.{}.{}", high >> 16, high & 0xFFFF, low >> 16, low & 0xFFFF))
}
pub fn write_ini(file: &str, section: &str, key: &str, value: Option<&str>) -> Result<(), u32> {
    let value = value.map(wide);
    did(unsafe { WritePrivateProfileStringW(wide(section).as_ptr(), wide(key).as_ptr(), value.as_ref().map_or(null(), |v| v.as_ptr()), wide(file).as_ptr()) })
}
pub fn read_ini(file: &str, section: &str, key: &str) -> String {
    let (file, section, key, none) = (wide(file), wide(section), wide(key), wide(""));
    let mut b = vec![0u16; 4096];
    let n = unsafe { GetPrivateProfileStringW(section.as_ptr(), key.as_ptr(), none.as_ptr(), b.as_mut_ptr(), b.len() as u32, file.as_ptr()) };
    String::from_utf16_lossy(&b[..n as usize])
}

// -----| the registry |-----

pub const HKCR: u32 = 0x8000_0000;
pub const HKCU: u32 = 0x8000_0001;
pub const HKLM: u32 = 0x8000_0002;
pub const HKU: u32 = 0x8000_0003;
pub const SZ: u32 = 1;
pub const EXPAND_SZ: u32 = 2;
pub const BINARY: u32 = 3;
pub const DWORD: u32 = 4;
pub const MULTI_SZ: u32 = 7;
const KEY_READ: u32 = 0x2_0019;
const KEY_ALL: u32 = 0xF_003F;

/// A key by its root and path, as 64-bit or 32-bit programs see it.
#[derive(Clone, Debug, PartialEq)]
pub struct Key {
    pub root: u32,
    pub path: String,
    pub bits32: bool,
}

pub struct Open(u64);

impl Drop for Open {
    fn drop(&mut self) {
        unsafe { RegCloseKey(self.0) };
    }
}

/// A value's kind and data.
pub type Value = (u32, Vec<u8>);

impl Key {
    pub fn new(root: u32, path: impl Into<String>) -> Key {
        Key { root, path: path.into(), bits32: false }
    }
    pub fn under(&self, name: &str) -> Key {
        Key { path: alloc::format!("{}\\{}", self.path, name), ..self.clone() }
    }
    fn view(&self) -> u32 {
        if self.bits32 { 0x200 } else { 0x100 }
    }
    fn root(&self) -> u64 {
        self.root as i32 as i64 as u64
    }
    pub fn open(&self) -> Option<Open> {
        let mut h = 0;
        (unsafe { RegOpenKeyExW(self.root(), wide(&self.path).as_ptr(), 0, KEY_READ | self.view(), &mut h) } == 0).then_some(Open(h))
    }
    /// Open it, made if it's not there.
    fn make(&self) -> Result<Open, u32> {
        let mut h = 0;
        match unsafe { RegCreateKeyExW(self.root(), wide(&self.path).as_ptr(), 0, 0, 0, KEY_ALL | self.view(), 0, &mut h, null_mut()) } {
            0 => Ok(Open(h)),
            e => Err(e),
        }
    }
    pub fn get(&self, name: &str) -> Option<Value> {
        let k = self.open()?;
        let name = wide(name);
        let (mut kind, mut n) = (0, 0);
        if unsafe { RegQueryValueExW(k.0, name.as_ptr(), 0, &mut kind, null_mut(), &mut n) } != 0 {
            return None;
        }
        let mut b = vec![0u8; n as usize + 2];
        if unsafe { RegQueryValueExW(k.0, name.as_ptr(), 0, &mut kind, b.as_mut_ptr(), &mut n) } != 0 {
            return None;
        }
        b.truncate(n as usize);
        Some((kind, b))
    }
    pub fn text(&self, name: &str) -> Option<String> {
        let (kind, b) = self.get(name)?;
        (kind == SZ || kind == EXPAND_SZ).then(|| utf16(&b))
    }
    pub fn set(&self, name: &str, value: &Value) -> Result<(), u32> {
        let k = self.make()?;
        match unsafe { RegSetValueExW(k.0, wide(name).as_ptr(), 0, value.0, value.1.as_ptr(), value.1.len() as u32) } {
            0 => Ok(()),
            e => Err(e),
        }
    }
    pub fn remove(&self, name: &str) -> bool {
        self.make().is_ok_and(|k| unsafe { RegDeleteValueW(k.0, wide(name).as_ptr()) } == 0)
    }
    /// Delete it, if it has no keys under it.
    pub fn delete(&self) -> bool {
        unsafe { RegDeleteKeyExW(self.root(), wide(&self.path).as_ptr(), self.view(), 0) == 0 }
    }
    pub fn keys(&self) -> Vec<String> {
        let Some(k) = self.open() else { return Vec::new() };
        (0..).map_while(|i| {
            let mut b = [0u16; 256];
            let mut n = 256;
            (unsafe { RegEnumKeyExW(k.0, i, b.as_mut_ptr(), &mut n, 0, 0, 0, 0) } == 0).then(|| text(&b))
        }).collect()
    }
    pub fn names(&self) -> Vec<String> {
        let Some(k) = self.open() else { return Vec::new() };
        (0..).map_while(|i| {
            let mut b = vec![0u16; 16384];
            let mut n = 16384;
            (unsafe { RegEnumValueW(k.0, i, b.as_mut_ptr(), &mut n, 0, 0, 0, 0) } == 0).then(|| text(&b))
        }).collect()
    }
}

fn utf16(b: &[u8]) -> String {
    text(&b.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect::<Vec<_>>())
}

pub fn sz(s: &str) -> Value {
    (SZ, units(s))
}
pub fn dword(v: u32) -> Value {
    (DWORD, v.to_le_bytes().to_vec())
}
/// UTF-16 with a NUL after it, as bytes.
pub fn units(s: &str) -> Vec<u8> {
    s.encode_utf16().chain([0]).flat_map(|u| u.to_le_bytes()).collect()
}

// -----| about the PC and who is here |-----

pub fn environment(name: &str) -> String {
    let name = wide(name);
    grown(|b, n| unsafe { GetEnvironmentVariableW(name.as_ptr(), b, n) })
}
pub fn expand(s: &str) -> String {
    let s = wide(s);
    // (It counts the NUL.)
    grown(|b, n| unsafe { ExpandEnvironmentStringsW(s.as_ptr(), b, n) }).trim_end_matches('\0').to_string()
}
fn slashed(mut s: String) -> String {
    if !s.is_empty() && !s.ends_with('\\') {
        s.push('\\');
    }
    s
}
/// A shell folder, with a backslash after it.
pub fn folder(csidl: i32) -> String {
    let mut b = [0u16; 300];
    unsafe { SHGetFolderPathW(0, csidl, 0, 0, b.as_mut_ptr()) };
    slashed(text(&b))
}
pub fn temp() -> String {
    slashed(grown(|b, n| unsafe { GetTempPathW(n, b) }))
}
pub fn system() -> String {
    slashed(grown(|b, n| unsafe { GetSystemDirectoryW(b, n) }))
}
pub fn windows() -> String {
    slashed(grown(|b, n| unsafe { GetWindowsDirectoryW(b, n) }))
}
pub fn is_admin() -> bool {
    unsafe { IsUserAnAdmin() != 0 }
}
/// Do 32-bit programs run here?
pub fn runs_x86() -> bool {
    let mut yes = 0;
    unsafe { IsWow64GuestMachineSupported(0x14C, &mut yes) };
    yes != 0
}
pub fn computer() -> String {
    let (mut b, mut n) = ([0u16; 64], 64);
    unsafe { GetComputerNameW(b.as_mut_ptr(), &mut n) };
    text(&b)
}
pub fn user() -> String {
    let (mut b, mut n) = ([0u16; 257], 257);
    unsafe { GetUserNameW(b.as_mut_ptr(), &mut n) };
    text(&b)
}
pub fn user_sid() -> String {
    let mut token = 0;
    if unsafe { OpenProcessToken(u64::MAX, 8, &mut token) } == 0 {
        return String::new();
    }
    let mut b = [0u64; 32];
    let (mut n, mut p) = (0, null_mut());
    let ok = unsafe { GetTokenInformation(token, 1, b.as_mut_ptr() as *mut u8, 256, &mut n) } != 0
        && unsafe { ConvertSidToStringSidW(b[0] as *const u8, &mut p) } != 0;
    unsafe { CloseHandle(token) };
    if !ok {
        return String::new();
    }
    let s = unsafe { from_ptr(p) };
    unsafe { LocalFree(p) };
    s
}
pub fn language() -> u16 {
    unsafe { GetUserDefaultLangID() }
}
/// Year, month, day, hour, minute, second.
pub fn now() -> [u16; 6] {
    let mut t = [0u16; 8];
    unsafe { GetSystemTime(&mut t) };
    [t[0], t[1], t[3], t[4], t[5], t[6]]
}

// -----| programs |-----

/// Start a program; its process handle.
pub fn run(command: &str, folder: Option<&str>) -> Result<u64, u32> {
    let mut command = wide(command);
    let folder = folder.map(wide);
    let mut si = [0u64; 13];
    si[0] = 104;
    let mut pi = [0u64; 3];
    did(unsafe {
        CreateProcessW(null(), command.as_mut_ptr(), 0, 0, 0, 0, 0, folder.as_ref().map_or(null(), |f| f.as_ptr()), si.as_ptr() as *const u8, pi.as_mut_ptr() as *mut u8)
    })?;
    unsafe { CloseHandle(pi[1]) };
    Ok(pi[0])
}

#[repr(C)]
struct ShellExecute {
    size: u32,
    mask: u32,
    window: u64,
    verb: *const u16,
    file: *const u16,
    parameters: *const u16,
    folder: *const u16,
    show: i32,
    instance: u64,
    id_list: usize,
    class: *const u16,
    class_key: u64,
    hot_key: u32,
    icon: u64,
    process: u64,
}

/// Start a program as an administrator, once the person here agrees.
pub fn run_as_admin(file: &str, parameters: &str) -> Result<u64, u32> {
    let (verb, file, parameters) = (wide("runas"), wide(file), wide(parameters));
    let mut i = ShellExecute {
        size: size_of::<ShellExecute>() as u32, mask: 0x440, window: 0, verb: verb.as_ptr(), file: file.as_ptr(), parameters: parameters.as_ptr(),
        folder: null(), show: 1, instance: 0, id_list: 0, class: null(), class_key: 0, hot_key: 0, icon: 0, process: 0,
    };
    did(unsafe { ShellExecuteExW(&mut i) })?;
    Ok(i.process)
}

// -----| shortcuts |-----

#[link(name = "ole32", kind = "raw-dylib")]
unsafe extern "system" {
    fn CoInitializeEx(r: usize, kind: u32) -> i32;
    fn CoUninitialize();
    fn CoCreateInstance(class: *const [u8; 16], outer: usize, context: u32, iid: *const [u8; 16], out: *mut *mut *const *const ()) -> i32;
}

pub struct Shortcut<'a> {
    pub target: &'a str,
    pub arguments: &'a str,
    pub folder: &'a str,
    pub description: &'a str,
    pub icon: &'a str,
    pub icon_index: i32,
    pub show: i32,
    pub key: u16,
}

type This = *mut *const *const ();
/// Method `n` of a COM object.
unsafe fn method(o: This, n: usize) -> *const () {
    unsafe { *(*o).add(n) }
}

pub fn make_shortcut(file: &str, s: &Shortcut) -> Result<(), u32> {
    const fn id(first: u32, last: u8) -> [u8; 16] {
        let b = first.to_le_bytes();
        [b[0], b[1], b[2], b[3], 0, 0, 0, 0, 0xC0, 0, 0, 0, 0, 0, 0, last]
    }
    type Text = unsafe extern "system" fn(This, *const u16) -> i32;
    type Number = unsafe extern "system" fn(This, i32) -> i32;
    type TextNumber = unsafe extern "system" fn(This, *const u16, i32) -> i32;
    type Release = unsafe extern "system" fn(This) -> u32;
    type Query = unsafe extern "system" fn(This, *const [u8; 16], *mut This) -> i32;
    unsafe {
        let began = CoInitializeEx(0, 2) >= 0;
        let (mut link, mut saver): (This, This) = (null_mut(), null_mut());
        let mut r = CoCreateInstance(&id(0x21401, 0x46), 0, 1, &id(0x214F9, 0x46), &mut link);
        if r >= 0 {
            let set = |n: usize, v: &str| if v.is_empty() { 0 } else { core::mem::transmute::<*const (), Text>(method(link, n))(link, wide(v).as_ptr()) };
            r = set(20, s.target).min(set(11, s.arguments)).min(set(9, s.folder)).min(set(7, s.description));
            if !s.icon.is_empty() {
                r = r.min(core::mem::transmute::<*const (), TextNumber>(method(link, 17))(link, wide(s.icon).as_ptr(), s.icon_index));
            }
            if s.show != 0 {
                r = r.min(core::mem::transmute::<*const (), Number>(method(link, 15))(link, s.show));
            }
            if s.key != 0 {
                r = r.min(core::mem::transmute::<*const (), Number>(method(link, 13))(link, s.key as i32));
            }
            r = r.min(core::mem::transmute::<*const (), Query>(method(link, 0))(link, &id(0x10B, 0x46), &mut saver));
        }
        if r >= 0 {
            r = core::mem::transmute::<*const (), TextNumber>(method(saver, 6))(saver, wide(file).as_ptr(), 1);
        }
        for o in [saver, link] {
            if !o.is_null() {
                core::mem::transmute::<*const (), Release>(method(o, 2))(o);
            }
        }
        if began {
            CoUninitialize();
        }
        if r >= 0 { Ok(()) } else { Err(r as u32 & 0xFFFF) }
    }
}
