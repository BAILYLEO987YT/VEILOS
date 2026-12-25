//! The kernel32 and ntdll functions the sound DLLs stand on.

use crate::{Bool, Handle};

#[link(name = "ntdll", kind = "raw-dylib")]
unsafe extern "system" {
    pub fn VeilSound(op: u64, a: u64, b: u64, c: u64) -> nt_abi::NtStatus;
}

#[link(name = "kernel32", kind = "raw-dylib")]
unsafe extern "system" {
    pub fn CloseHandle(h: Handle) -> Bool;
    pub fn CreateEventW(sa: usize, manual: Bool, initial: Bool, name: *const u16) -> Handle;
    pub fn SetEvent(h: Handle) -> Bool;
    pub fn WaitForSingleObject(h: Handle, ms: u32) -> u32;
    pub fn CreateThread(sa: usize, stack: usize, start: unsafe extern "system" fn(usize) -> u32, param: usize, flags: u32, tid: *mut u32) -> Handle;
    pub fn GetCurrentThreadId() -> u32;
    pub fn GetCurrentProcessId() -> u32;
    pub fn QueryPerformanceCounter(v: *mut i64) -> Bool;
    pub fn QueryPerformanceFrequency(v: *mut i64) -> Bool;
    pub fn AcquireSRWLockExclusive(l: *mut usize);
    pub fn ReleaseSRWLockExclusive(l: *mut usize);
    pub fn GetModuleFileNameW(module: Handle, buffer: *mut u16, size: u32) -> u32;
    pub fn CoTaskMemAlloc(size: usize) -> *mut u8;
    pub fn CoTaskMemFree(p: *mut u8);
}

pub const INFINITE: u32 = 0xFFFF_FFFF;

/// The performance counter in 100 ns units, the clock WASAPI's positions are
/// stamped with.
pub fn now_100ns() -> u64 {
    let (mut c, mut f) = (0i64, 0i64);
    unsafe {
        QueryPerformanceCounter(&mut c);
        QueryPerformanceFrequency(&mut f);
    }
    (c as u128 * 10_000_000 / f.max(1) as u128) as u64
}
