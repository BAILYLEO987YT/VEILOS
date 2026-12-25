//! mmdevapi.dll: WASAPI, the sound interfaces browsers and games play
//! through. Programs reach it by CoCreateInstance(MMDeviceEnumerator), which
//! kernel32's COM answers from here (`DllGetClassObject`).
//!
//! There's one endpoint, the mixer's output (src/drivers/audio.rs), there for
//! as long as the machine has something to play on. No recording: asked for a
//! capture endpoint, there is none, as on a PC without a microphone.
//!
//! A program's sounds are one session, whatever session GUID it names; its
//! volume and mute are the program's own and aren't kept. Exclusive mode,
//! loopback recording and hardware offload aren't here, and say so.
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
#[path = "../../winmm/src/fmt.rs"]
#[allow(dead_code)]
mod fmt;

mod client;
mod device;
mod session;

use nt_abi::NtStatus;

pub(crate) type Bool = i32;
pub(crate) type Handle = u64;

#[link(name = "ntdll", kind = "raw-dylib")]
unsafe extern "system" {
    pub(crate) fn VeilSound(op: u64, a: u64, b: u64, c: u64) -> NtStatus;
}

#[link(name = "kernel32", kind = "raw-dylib")]
unsafe extern "system" {
    pub(crate) fn OutputDebugStringA(text: *const u8);
    pub(crate) fn CloseHandle(h: Handle) -> Bool;
    pub(crate) fn CreateThread(sa: usize, stack: usize, start: unsafe extern "system" fn(usize) -> u32, param: usize, flags: u32, tid: *mut u32) -> Handle;
    pub(crate) fn GetCurrentProcessId() -> u32;
    pub(crate) fn Sleep(ms: u32);
    pub(crate) fn QueryPerformanceCounter(out: *mut i64) -> Bool;
    pub(crate) fn QueryPerformanceFrequency(out: *mut i64) -> Bool;
    pub(crate) fn CoTaskMemAlloc(size: usize) -> *mut u8;
}

#[no_mangle]
pub extern "system" fn DllMain(_module: usize, _reason: u32, _reserved: usize) -> i32 {
    1
}

/// Copies `bytes` into memory the program frees with CoTaskMemFree.
pub(crate) unsafe fn task_mem(bytes: &[u8]) -> *mut u8 {
    unsafe {
        let p = CoTaskMemAlloc(bytes.len());
        if !p.is_null() {
            core::ptr::copy_nonoverlapping(bytes.as_ptr(), p, bytes.len());
        }
        p
    }
}

/// `*out` is a copy of the text, for CoTaskMemFree.
pub(crate) unsafe fn text_out(s: &str, out: *mut *mut u16) -> com::HResult {
    if out.is_null() {
        return com::E_POINTER;
    }
    let units: alloc::vec::Vec<u8> = s.encode_utf16().chain([0]).flat_map(u16::to_le_bytes).collect();
    unsafe { *out = task_mem(&units) as *mut u16 };
    if unsafe { *out }.is_null() { E_OUTOFMEMORY } else { com::S_OK }
}

pub(crate) unsafe fn wide_str(p: *const u16) -> alloc::string::String {
    if p.is_null() {
        return alloc::string::String::new();
    }
    let mut n = 0;
    unsafe {
        while *p.add(n) != 0 {
            n += 1;
        }
        alloc::string::String::from_utf16_lossy(core::slice::from_raw_parts(p, n))
    }
}

pub(crate) const S_FALSE: com::HResult = 1;
pub(crate) const E_OUTOFMEMORY: com::HResult = 0x8007_000Eu32 as i32;
pub(crate) const E_NOTFOUND: com::HResult = 0x8007_0490u32 as i32;

/// Not here: it needs WinRT's way of starting things, and every program that
/// has it also knows IMMDevice::Activate.
#[no_mangle]
pub extern "system" fn ActivateAudioInterfaceAsync(_path: *const u16, _iid: usize, _params: usize, _done: usize, _op: *mut usize) -> com::HResult {
    com::say(b"[mmdevapi] ActivateAudioInterfaceAsync isn't implemented yet\n\0");
    com::E_NOTIMPL
}
