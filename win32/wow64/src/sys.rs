//! What this needs of the 64-bit DLLs itself.

#[link(name = "kernel32", kind = "raw-dylib")]
unsafe extern "system" {
    pub fn ExitProcess(code: u32) -> !;
    pub fn ExitThread(code: u32) -> !;
    pub fn OutputDebugStringA(s: *const u8);
    pub fn GetProcAddress(m: u64, name: *const u8) -> u64;
    pub fn LoadLibraryA(name: *const u8) -> u64;
    pub fn GetLastError() -> u32;
    pub fn SetLastError(e: u32);
    pub fn VirtualAlloc(at: u64, size: usize, kind: u32, protect: u32) -> u64;
    pub fn VirtualFree(at: u64, size: usize, kind: u32) -> i32;
    pub fn VirtualProtect(at: u64, size: usize, protect: u32, old: *mut u32) -> i32;
    pub fn VirtualQuery(at: u64, out: *mut u8, size: usize) -> usize;
    pub fn CreateFileW(p: *const u16, access: u32, share: u32, sa: usize, how: u32, flags: u32, t: u64) -> i64;
    pub fn ReadFile(h: i64, to: *mut u8, n: u32, got: *mut u32, ov: usize) -> i32;
    pub fn GetFileSize(h: i64, high: *mut u32) -> u32;
    pub fn CloseHandle(h: i64) -> i32;
    pub fn SearchPathW(path: *const u16, file: *const u16, ext: *const u16, n: u32, out: *mut u16, part: *mut *mut u16) -> u32;
    pub fn GetModuleFileNameW(m: u64, out: *mut u16, n: u32) -> u32;
    pub fn GetCommandLineW() -> *const u16;
    pub fn GetCommandLineA() -> *const u8;
    pub fn GetProcessHeap() -> u64;
    pub fn GetCurrentThreadId() -> u32;
    pub fn GetCurrentProcessId() -> u32;
    pub fn CreateThread(sa: *const u8, stack: usize, f: unsafe extern "system" fn(u64) -> u32, arg: u64, flags: u32, id: *mut u32) -> u64;
    pub fn WaitOnAddress(at: *const u32, not: *const u32, size: usize, ms: u32) -> i32;
    pub fn WakeByAddressSingle(at: *const u32);
    pub fn FormatMessageW(flags: u32, src: u64, id: u32, lang: u32, out: u64, n: u32, args: *const u64) -> u32;
    pub fn FormatMessageA(flags: u32, src: u64, id: u32, lang: u32, out: u64, n: u32, args: *const u64) -> u32;
    pub fn WideCharToMultiByte(cp: u32, f: u32, s: *const u16, n: i32, out: *mut u8, m: i32, d: usize, u: usize) -> i32;
    pub fn GetTokenInformation(t: u64, class: u32, out: *mut u8, n: u32, need: *mut u32) -> i32;
}

#[link(name = "ntdll", kind = "raw-dylib")]
unsafe extern "system" {
    pub fn VeilWowExceptions(f: u64);
    pub fn VeilProcessInfo(op: u64, handle: u64, out: u64, size: u64, arg: u64) -> i32;
    pub fn NtQueryInformationProcess(p: i64, class: u32, out: *mut u8, n: u32, need: *mut u32) -> i32;
}

#[link(name = "user32", kind = "raw-dylib")]
unsafe extern "system" {
    pub fn MessageBoxA(h: u64, text: *const u8, title: *const u8, kind: u32) -> i32;
    pub fn GetClassNameA(h: u64, out: *mut u8, n: i32) -> i32;
    pub fn GetWindowLongPtrW(h: u64, i: i32) -> u64;
    pub fn GetWindowLongPtrA(h: u64, i: i32) -> u64;
    pub fn SetWindowLongPtrW(h: u64, i: i32, v: u64) -> u64;
    pub fn SetWindowLongPtrA(h: u64, i: i32, v: u64) -> u64;
    pub fn GetWindowLongW(h: u64, i: i32) -> u32;
    pub fn SetWindowLongW(h: u64, i: i32, v: u32) -> u32;
    pub fn GetClassLongPtrW(h: u64, i: i32) -> u64;
    pub fn wvsprintfW(out: *mut u16, fmt: *const u16, args: *const u64) -> i32;
    pub fn wvsprintfA(out: *mut u8, fmt: *const u8, args: *const u64) -> i32;
}

#[link(name = "gdi32", kind = "raw-dylib")]
unsafe extern "system" {
    pub fn GetObjectW(h: u64, n: i32, out: *mut u8) -> i32;
    pub fn GetObjectA(h: u64, n: i32, out: *mut u8) -> i32;
    pub fn GetObjectType(h: u64) -> u32;
}

#[link(name = "ole32", kind = "raw-dylib")]
unsafe extern "system" {
    pub fn CoCreateInstance(class: *const u8, outer: u64, ctx: u32, iid: *const u8, out: *mut u64) -> i32;
}
