//! Windows' calls, with Rust's types.

use core::sync::atomic::{AtomicBool, AtomicU32, Ordering};

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use core::ptr::{null, null_mut};

type H = u64;
const INVALID: H = u64::MAX;

#[link(name = "kernel32", kind = "raw-dylib")]
unsafe extern "system" {
    fn GetStdHandle(which: u32) -> H;
    fn GetConsoleMode(h: H, mode: *mut u32) -> i32;
    fn SetConsoleMode(h: H, mode: u32) -> i32;
    fn ReadConsoleW(h: H, to: *mut u16, n: u32, done: *mut u32, control: usize) -> i32;
    fn WriteConsoleW(h: H, from: *const u16, n: u32, done: *mut u32, reserved: usize) -> i32;
    fn ReadFile(h: H, to: *mut u8, n: u32, done: *mut u32, overlapped: usize) -> i32;
    fn WriteFile(h: H, from: *const u8, n: u32, done: *mut u32, overlapped: usize) -> i32;
    fn CreateFileW(name: *const u16, access: u32, share: u32, sa: *const Inherit, how: u32, flags: u32, template: H) -> H;
    fn SetFilePointer(h: H, by: i32, high: *mut i32, from: u32) -> u32;
    fn CloseHandle(h: H) -> i32;
    fn CreatePipe(read: *mut H, write: *mut H, sa: *const Inherit, size: u32) -> i32;
    fn SetHandleInformation(h: H, mask: u32, flags: u32) -> i32;
    fn GetLastError() -> u32;
    fn FormatMessageW(flags: u32, from: usize, id: u32, language: u32, to: *mut u16, n: u32, args: usize) -> u32;
    fn GetCommandLineW() -> *const u16;
    fn GetModuleFileNameW(module: H, to: *mut u16, n: u32) -> u32;
    fn GetEnvironmentVariableW(name: *const u16, to: *mut u16, n: u32) -> u32;
    fn SetEnvironmentVariableW(name: *const u16, value: *const u16) -> i32;
    fn GetEnvironmentStringsW() -> *mut u16;
    fn FreeEnvironmentStringsW(p: *mut u16) -> i32;
    fn GetCurrentDirectoryW(n: u32, to: *mut u16) -> u32;
    fn SetCurrentDirectoryW(name: *const u16) -> i32;
    fn GetFullPathNameW(name: *const u16, n: u32, to: *mut u16, file: usize) -> u32;
    fn GetFileAttributesW(name: *const u16) -> u32;
    fn SetFileAttributesW(name: *const u16, attributes: u32) -> i32;
    fn FindFirstFileW(name: *const u16, data: *mut FindData) -> H;
    fn FindNextFileW(h: H, data: *mut FindData) -> i32;
    fn FindClose(h: H) -> i32;
    fn CreateDirectoryW(name: *const u16, sa: usize) -> i32;
    fn RemoveDirectoryW(name: *const u16) -> i32;
    fn DeleteFileW(name: *const u16) -> i32;
    fn CopyFileW(from: *const u16, to: *const u16, keep: i32) -> i32;
    fn MoveFileExW(from: *const u16, to: *const u16, flags: u32) -> i32;
    fn CreateProcessW(app: *const u16, line: *mut u16, psa: usize, tsa: usize, inherit: i32, flags: u32, env: usize, folder: *const u16, si: *const Startup, pi: *mut Started) -> i32;
    fn WaitForSingleObject(h: H, ms: u32) -> u32;
    fn GetExitCodeProcess(h: H, code: *mut u32) -> i32;
    fn OpenProcess(access: u32, inherit: i32, pid: u32) -> H;
    fn TerminateProcess(h: H, code: u32) -> i32;
    fn ExitProcess(code: u32) -> !;
    fn SetConsoleCtrlHandler(f: Option<unsafe extern "system" fn(u32) -> i32>, add: i32) -> i32;
    fn SetConsoleTitleW(s: *const u16) -> i32;
    fn GetLocalTime(t: *mut [u16; 8]);
    fn FileTimeToLocalFileTime(from: *const u64, to: *mut u64) -> i32;
    fn FileTimeToSystemTime(from: *const u64, to: *mut [u16; 8]) -> i32;
    fn GetTickCount() -> u32;
    fn GetDiskFreeSpaceExW(name: *const u16, mine: *mut u64, all: *mut u64, free: *mut u64) -> i32;
}
#[link(name = "shell32", kind = "raw-dylib")]
unsafe extern "system" {
    fn ShellExecuteW(window: H, verb: *const u16, file: *const u16, args: *const u16, folder: *const u16, show: i32) -> usize;
}

/// SECURITY_ATTRIBUTES.
#[repr(C)]
struct Inherit {
    size: u32,
    descriptor: u64,
    inherit: i32,
}
const INHERIT: Inherit = Inherit { size: 24, descriptor: 0, inherit: 1 };

#[repr(C)]
struct Startup {
    size: u32,
    texts: [u64; 3],
    place: [u32; 7],
    flags: u32,
    show: u16,
    more: u16,
    reserved: u64,
    std: [H; 3],
}
#[repr(C)]
struct Started {
    process: H,
    thread: H,
    ids: [u32; 2],
}

/// WIN32_FIND_DATAW.
#[repr(C)]
struct FindData {
    attributes: u32,
    times: [u32; 6],
    high: u32,
    low: u32,
    reserved: [u32; 2],
    name: [u16; 260],
    short: [u16; 14],
}

fn z(s: &str) -> Vec<u16> {
    s.encode_utf16().filter(|&u| u != 0).chain([0]).collect()
}
fn text(u: &[u16]) -> String {
    String::from_utf16_lossy(&u[..u.iter().position(|&c| c == 0).unwrap_or(u.len())])
}
unsafe fn from_z(p: *const u16) -> String {
    let n = (0..).take_while(|&i| unsafe { *p.add(i) } != 0).count();
    String::from_utf16_lossy(unsafe { core::slice::from_raw_parts(p, n) })
}
/// What a call writes that says how much room it needs.
fn asked(f: impl Fn(*mut u16, u32) -> u32) -> Option<String> {
    let mut b = alloc::vec![0u16; 512];
    loop {
        let n = f(b.as_mut_ptr(), b.len() as u32) as usize;
        if n == 0 {
            return None;
        }
        if n < b.len() {
            return Some(String::from_utf16_lossy(&b[..n]));
        }
        b.resize(n + 1, 0);
    }
}

// -----| input and output |-----

pub fn handles() -> [H; 3] {
    [-10i32, -11, -12].map(|n| unsafe { GetStdHandle(n as u32) })
}
pub fn is_console(h: H) -> bool {
    let mut m = 0;
    unsafe { GetConsoleMode(h, &mut m) != 0 }
}
pub fn write(h: H, s: &str) {
    let mut n = 0;
    if is_console(h) {
        let u: Vec<u16> = s.encode_utf16().collect();
        for part in u.chunks(8000) {
            unsafe { WriteConsoleW(h, part.as_ptr(), part.len() as u32, &mut n, 0) };
        }
    } else {
        write_bytes(h, s.as_bytes());
    }
}
pub fn write_bytes(h: H, mut b: &[u8]) {
    while !b.is_empty() {
        let mut n = 0;
        if unsafe { WriteFile(h, b.as_ptr(), b.len().min(1 << 20) as u32, &mut n, 0) } == 0 || n == 0 {
            return;
        }
        b = &b[n as usize..];
    }
}
/// A line, without its end. None at the end of what's there.
pub fn read_line(h: H) -> Option<String> {
    let mut mode = 0;
    if unsafe { GetConsoleMode(h, &mut mode) } != 0 {
        // Programs that ran may have left it otherwise: lines, echoed, with
        // Ctrl+C.
        unsafe { SetConsoleMode(h, mode | 7) };
        let mut all: Vec<u16> = Vec::new();
        loop {
            let (mut b, mut n) = ([0u16; 1024], 0u32);
            if unsafe { ReadConsoleW(h, b.as_mut_ptr(), 1024, &mut n, 0) } == 0 {
                return None;
            }
            all.extend_from_slice(&b[..n as usize]);
            // (Nothing at all: Ctrl+C.)
            if n == 0 || all.last() == Some(&10) {
                let s = String::from_utf16_lossy(&all);
                return Some(String::from(s.trim_end_matches(['\r', '\n'])));
            }
        }
    }
    let mut all = Vec::new();
    loop {
        let (mut b, mut n) = ([0u8; 1], 0u32);
        // One at a time: what's after the line is for the programs it starts.
        if unsafe { ReadFile(h, b.as_mut_ptr(), 1, &mut n, 0) } == 0 || n == 0 {
            return (!all.is_empty()).then(|| String::from_utf8_lossy(&all).into_owned());
        }
        if b[0] == b'\n' {
            let s = String::from_utf8_lossy(&all);
            return Some(String::from(s.trim_end_matches('\r')));
        }
        all.push(b[0]);
    }
}
pub fn read_all(h: H) -> Vec<u8> {
    let mut all = Vec::new();
    let mut b = alloc::vec![0u8; 1 << 16];
    loop {
        let mut n = 0;
        if unsafe { ReadFile(h, b.as_mut_ptr(), b.len() as u32, &mut n, 0) } == 0 || n == 0 {
            return all;
        }
        all.extend_from_slice(&b[..n as usize]);
    }
}
pub fn read_file(name: &str) -> Option<Vec<u8>> {
    let h = open(name, true, false)?;
    let all = read_all(h);
    close(h);
    Some(all)
}
/// A file to read or write, for the programs that are started too.
pub fn open(name: &str, read: bool, append: bool) -> Option<H> {
    let special = match name.to_ascii_lowercase().as_str() {
        "nul" => Some("NUL"),
        "con" => Some(if read { "CONIN$" } else { "CONOUT$" }),
        _ => None,
    };
    let how = if read { 3 } else if append { 4 } else { 2 };
    // GENERIC_READ or GENERIC_WRITE, shared.
    let h = unsafe { CreateFileW(z(special.unwrap_or(name)).as_ptr(), if read { 0x8000_0000 } else { 0x4000_0000 }, 3, &INHERIT, how, 0x80, 0) };
    if h == INVALID {
        return None;
    }
    if append {
        unsafe { SetFilePointer(h, 0, null_mut(), 2) };
    }
    Some(h)
}
pub fn close(h: H) {
    unsafe { CloseHandle(h) };
}
pub fn pipe() -> Option<(H, H)> {
    let (mut r, mut w) = (0, 0);
    (unsafe { CreatePipe(&mut r, &mut w, &INHERIT, 1 << 16) } != 0).then_some((r, w))
}
/// `own`: programs that are started don't get it.
pub fn keep(h: H, own: bool) {
    unsafe { SetHandleInformation(h, 1, !own as u32) };
}

pub fn last() -> u32 {
    unsafe { GetLastError() }
}
pub fn why(error: u32) -> String {
    // FORMAT_MESSAGE_FROM_SYSTEM, IGNORE_INSERTS
    let s = asked(|p, n| unsafe { FormatMessageW(0x1200, 0, error, 0, p, n, 0) }).unwrap_or_default();
    let s = s.trim();
    if s.is_empty() { format!("It didn't work (error {error}).") } else { String::from(s) }
}

// -----| variables and folders |-----

pub fn get(name: &str) -> Option<String> {
    let n = z(name);
    asked(|p, k| unsafe { GetEnvironmentVariableW(n.as_ptr(), p, k) })
}
pub fn set(name: &str, value: Option<&str>) -> bool {
    let v = value.map(z);
    unsafe { SetEnvironmentVariableW(z(name).as_ptr(), v.as_ref().map_or(null(), |v| v.as_ptr())) != 0 }
}
/// NAME=value, each.
pub fn variables() -> Vec<String> {
    let mut all = Vec::new();
    unsafe {
        let p = GetEnvironmentStringsW();
        if p.is_null() {
            return all;
        }
        let mut at = p;
        while *at != 0 {
            let s = from_z(at);
            at = at.add(s.encode_utf16().count() + 1);
            all.push(s);
        }
        FreeEnvironmentStringsW(p);
    }
    all
}
pub fn folder() -> String {
    asked(|p, n| unsafe { GetCurrentDirectoryW(n, p) }).unwrap_or_default()
}
pub fn set_folder(name: &str) -> bool {
    unsafe { SetCurrentDirectoryW(z(name).as_ptr()) != 0 }
}
pub fn full(name: &str) -> String {
    let n = z(name);
    asked(|p, k| unsafe { GetFullPathNameW(n.as_ptr(), k, p, 0) }).unwrap_or_else(|| String::from(name))
}
pub fn join(folder: &str, name: &str) -> String {
    if folder.is_empty() || folder.ends_with(['\\', '/']) { format!("{folder}{name}") } else { format!("{folder}\\{name}") }
}

/// "%~dpnx1" and so on.
pub fn modified(how: &str, value: &str) -> String {
    let value = value.strip_prefix('"').map_or(value, |v| v.strip_suffix('"').unwrap_or(v));
    if how.is_empty() || value.is_empty() {
        return String::from(value);
    }
    let how = how.to_ascii_lowercase();
    let path = full(value);
    let (drive, rest) = path.split_at(if path.as_bytes().get(1) == Some(&b':') { 2 } else { 0 });
    let (folder, file) = rest.split_at(rest.rfind('\\').map_or(0, |i| i + 1));
    let (stem, end) = file.split_at(file.rfind('.').unwrap_or(file.len()));
    let mut out = String::new();
    let mut add = |s: &str| {
        if !out.is_empty() {
            out.push(' ');
        }
        out.push_str(s);
    };
    if how.contains('a') || how.contains('t') || how.contains('z') {
        if let Some(f) = list(&path).into_iter().next() {
            if how.contains('a') {
                add(&format!("{}{}-------", if f.is_folder() { 'd' } else { '-' }, if f.attributes & 1 != 0 { 'r' } else { '-' }));
            }
            if how.contains('t') {
                add(&format!("{} {}", date(f.time), time(f.time, false)));
            }
            if how.contains('z') {
                add(&format!("{}", f.size));
            }
        }
    }
    let mut p = String::new();
    if how.contains('f') {
        p.push_str(&path);
    } else {
        for (c, s) in [('d', drive), ('p', folder), ('n', stem), ('x', end)] {
            if how.contains(c) {
                p.push_str(s);
            }
        }
    }
    if !p.is_empty() {
        add(&p);
    }
    out
}

// -----| files |-----

pub struct File {
    pub name: String,
    pub attributes: u32,
    pub size: u64,
    /// SYSTEMTIME, here.
    pub time: [u16; 8],
}
impl File {
    pub fn is_folder(&self) -> bool {
        self.attributes & 0x10 != 0
    }
    /// A link to elsewhere.
    pub fn is_link(&self) -> bool {
        self.attributes & 0x400 != 0
    }
}

pub fn attributes(name: &str) -> Option<u32> {
    let a = unsafe { GetFileAttributesW(z(name).as_ptr()) };
    (a != u32::MAX).then_some(a)
}
pub fn is_folder(name: &str) -> bool {
    attributes(name).is_some_and(|a| a & 0x10 != 0)
}
/// What fits a name with "*" or "?" (or is called so), in order, without "."
/// and "..".
pub fn list(pattern: &str) -> Vec<File> {
    let mut all = Vec::new();
    unsafe {
        let mut d: FindData = core::mem::zeroed();
        let h = FindFirstFileW(z(pattern).as_ptr(), &mut d);
        if h == INVALID {
            return all;
        }
        loop {
            let name = text(&d.name);
            if name != "." && name != ".." {
                let (mut here, mut t) = (0u64, [0u16; 8]);
                let written = d.times[4] as u64 | (d.times[5] as u64) << 32;
                FileTimeToLocalFileTime(&written, &mut here);
                FileTimeToSystemTime(&here, &mut t);
                all.push(File { name, attributes: d.attributes, size: (d.high as u64) << 32 | d.low as u64, time: t });
            }
            if FindNextFileW(h, &mut d) == 0 {
                break;
            }
        }
        FindClose(h);
    }
    all.sort_by_key(|f| f.name.to_lowercase());
    all
}
pub fn make_folder(name: &str) -> bool {
    unsafe { CreateDirectoryW(z(name).as_ptr(), 0) != 0 }
}
pub fn remove_folder(name: &str) -> bool {
    unsafe { RemoveDirectoryW(z(name).as_ptr()) != 0 }
}
pub fn delete(name: &str, even_read_only: bool) -> bool {
    let n = z(name);
    if even_read_only {
        if let Some(a) = attributes(name).filter(|a| a & 1 != 0) {
            unsafe { SetFileAttributesW(n.as_ptr(), a & !1) };
        }
    }
    unsafe { DeleteFileW(n.as_ptr()) != 0 }
}
pub fn copy(from: &str, to: &str) -> bool {
    unsafe { CopyFileW(z(from).as_ptr(), z(to).as_ptr(), 0) != 0 }
}
/// `over`: in place of a file that's there.
pub fn rename(from: &str, to: &str, over: bool) -> bool {
    // MOVEFILE_COPY_ALLOWED, REPLACE_EXISTING
    unsafe { MoveFileExW(z(from).as_ptr(), z(to).as_ptr(), 2 | over as u32) != 0 }
}
pub fn free_space(folder: &str) -> u64 {
    let (mut mine, mut all, mut free) = (0, 0, 0);
    unsafe { GetDiskFreeSpaceExW(z(folder).as_ptr(), &mut mine, &mut all, &mut free) };
    mine
}

// -----| programs |-----

pub fn command_line() -> String {
    unsafe { from_z(GetCommandLineW()) }
}
pub fn own_path() -> String {
    asked(|p, n| unsafe { GetModuleFileNameW(0, p, n) }).unwrap_or_default()
}
/// The file a command's name stands for: here, then in PATH's folders, as it
/// is or with one of PATHEXT's ends.
pub fn find_program(name: &str) -> Option<String> {
    let there = |p: &str| attributes(p).is_some_and(|a| a & 0x10 == 0);
    let ends = get("PATHEXT").unwrap_or(String::from(".COM;.EXE;.BAT;.CMD"));
    let file = name.rsplit(['\\', '/', ':']).next().unwrap_or(name);
    let whole = file.contains('.');
    let look = |p: String| {
        if whole && there(&p) {
            return Some(p);
        }
        ends.split(';').filter(|e| !e.is_empty()).map(|e| format!("{p}{}", e.to_ascii_lowercase())).find(|p| there(p))
    };
    if file.is_empty() {
        return None;
    }
    if file.len() != name.len() {
        return look(full(name));
    }
    look(join(&folder(), name)).or_else(|| {
        let path = get("PATH")?;
        path.split(';').map(|p| p.trim().trim_matches('"')).filter(|p| !p.is_empty()).find_map(|p| look(join(p, name)))
    })
}
/// Is the program at `path` one with windows (its PE header says)?
pub fn has_windows(path: &str) -> bool {
    let Some(h) = open(path, true, false) else { return false };
    let mut b = [0u8; 4096];
    let mut n = 0;
    unsafe { ReadFile(h, b.as_mut_ptr(), 4096, &mut n, 0) };
    close(h);
    let at = u32::from_le_bytes([b[0x3C], b[0x3D], b[0x3E], b[0x3F]]) as usize;
    b.get(at.saturating_add(0x5C)..at.saturating_add(0x5E)) == Some(&[2, 0])
}
/// Start one: its handle and number.
pub fn start(path: &str, line: &str, std: [H; 3], own_console: bool) -> Option<(H, u32)> {
    // STARTF_USESTDHANDLES, unless it gets a console of its own.
    let si = Startup { size: 104, texts: [0; 3], place: [0; 7], flags: if own_console { 0 } else { 0x100 }, show: 0, more: 0, reserved: 0, std: if own_console { [0; 3] } else { std } };
    let mut pi = Started { process: 0, thread: 0, ids: [0; 2] };
    let mut l = z(line);
    let ok = unsafe { CreateProcessW(z(path).as_ptr(), l.as_mut_ptr(), 0, 0, !own_console as i32, if own_console { 0x10 } else { 0 }, 0, null(), &si, &mut pi) };
    if ok == 0 {
        return None;
    }
    close(pi.thread);
    Some((pi.process, pi.ids[0]))
}
pub fn wait(process: H) -> i32 {
    let mut code = 0;
    unsafe {
        WaitForSingleObject(process, u32::MAX);
        GetExitCodeProcess(process, &mut code);
    }
    close(process);
    code as i32
}
/// Open a file, folder or address with what it opens with.
pub fn open_document(name: &str) -> bool {
    unsafe { ShellExecuteW(0, null(), z(name).as_ptr(), null(), null(), 1) > 32 }
}
pub fn exit(code: u32) -> ! {
    unsafe { ExitProcess(code) }
}
static STOP: AtomicBool = AtomicBool::new(false);
/// Ctrl+C ends the programs that run, and what a batch file or a loop still
/// had to do, but not this.
pub fn mind_ctrl_c() {
    unsafe extern "system" fn handled(event: u32) -> i32 {
        if event <= 1 {
            STOP.store(true, Ordering::Relaxed);
        }
        (event <= 1) as i32
    }
    unsafe { SetConsoleCtrlHandler(Some(handled), 1) };
}
/// Has it been pressed since the last `go_on`?
pub fn stopped() -> bool {
    STOP.load(Ordering::Relaxed)
}
pub fn go_on() {
    STOP.store(false, Ordering::Relaxed);
}

// -----| VEILOS's Terminal (nt_abi::terminal) |-----

/// Called directly: ntdll exports no name for it.
#[unsafe(naked)]
unsafe extern "system" fn terminal(_op: u64, _a: *const (), _b: *mut (), _c: *mut u64) -> nt_abi::NtStatus {
    core::arch::naked_asm!("mov r10, rcx", "mov eax, {id}", "syscall", "ret", id = const nt_abi::sys::VEIL_TERMINAL)
}
pub enum Told {
    Said(String),
    /// Only the user gives it, in the Terminal's own window.
    NotHere,
    NoSuch,
}
/// Have VEILOS run one of its commands.
pub fn veilos(line: &str) -> Told {
    let mut room = alloc::vec![0u8; 1 << 16];
    let mut n = room.len() as u64;
    match unsafe { terminal(nt_abi::terminal::RUN, z(line).as_ptr() as _, room.as_mut_ptr() as _, &mut n) } {
        nt_abi::status::SUCCESS => Told::Said(String::from_utf8_lossy(&room[..n as usize]).into_owned()),
        nt_abi::status::ACCESS_DENIED => Told::NotHere,
        _ => Told::NoSuch,
    }
}
/// Is this one line typed in the Terminal? The errorlevel before it.
pub fn terminals_line() -> Option<i32> {
    let mut level = 0i32;
    (unsafe { terminal(nt_abi::terminal::LINE, &raw mut level as _, core::ptr::null_mut(), core::ptr::null_mut()) } == nt_abi::status::SUCCESS).then_some(level)
}
/// The line is over: the Terminal goes on in this folder, with these
/// variables if they aren't as they were.
pub fn leave(before: &[String]) {
    let now = variables();
    let mut block: Vec<u16> = now.iter().flat_map(|v| z(v)).collect();
    block.push(0);
    let block = if now == before { null() } else { block.as_ptr() };
    unsafe { terminal(nt_abi::terminal::LEFT, z(&folder()).as_ptr() as _, block as _, core::ptr::null_mut()) };
}
/// End the program with the number `pid`.
pub fn end(pid: u32) -> bool {
    unsafe {
        let h = OpenProcess(1, 0, pid);
        let ok = h != 0 && TerminateProcess(h, 1) != 0;
        if h != 0 {
            CloseHandle(h);
        }
        ok
    }
}
pub fn title(s: &str) {
    unsafe { SetConsoleTitleW(z(s).as_ptr()) };
}

// -----| time |-----

pub fn now() -> [u16; 8] {
    let mut t = [0; 8];
    unsafe { GetLocalTime(&mut t) };
    t
}
pub fn date(t: [u16; 8]) -> String {
    format!("{:04}-{:02}-{:02}", t[0], t[1], t[3])
}
pub fn time(t: [u16; 8], seconds: bool) -> String {
    if seconds { format!("{:02}:{:02}:{:02}", t[4], t[5], t[6]) } else { format!("{:02}:{:02}", t[4], t[5]) }
}
pub fn random() -> u32 {
    static LAST: AtomicU32 = AtomicU32::new(0);
    let x = LAST.load(Ordering::Relaxed) ^ unsafe { GetTickCount() };
    let x = x.wrapping_mul(1_103_515_245).wrapping_add(12345);
    LAST.store(x, Ordering::Relaxed);
    x >> 16
}
