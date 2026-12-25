//! The kernel's sound streams (VEIL_SOUND, src/nt/sound.rs): bytes queued
//! here are mixed with every other program's.

use nt_abi::NtStatus;

use crate::sys::{CloseHandle, VeilSound};
use crate::Handle;

#[repr(C)]
struct SoundWrite {
    data: u64,
    len: u32,
    written: u32,
}

/// Bytes since the stream opened: taken by the mixer, and of those already
/// heard (the mixer works some way ahead).
#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct Position {
    pub consumed: u64,
    pub heard: u64,
    pub queued: u32,
    pub free: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Default, PartialEq)]
pub struct Device {
    pub present: u32,
    /// 0-100.
    pub volume: u32,
    pub muted: u32,
    pub latency_ms: u32,
}

pub fn device() -> Device {
    let mut d = Device::default();
    unsafe { VeilSound(6, &mut d as *mut _ as u64, 0, 0) };
    d
}

pub fn present() -> bool {
    device().present != 0
}

/// Set the system's volume (0-100) and mute.
pub fn set_master(volume: u32, muted: bool) -> bool {
    unsafe { VeilSound(7, volume as u64, muted as u64, 0) == 0 }
}

pub struct Stream(Handle);

impl Stream {
    /// A stream of `bits` (8 or 16) and 1 or 2 channels, with a queue of
    /// `frames`.
    pub fn open(rate: u32, channels: u16, bits: u16, frames: u32) -> Result<Stream, NtStatus> {
        let mut h: Handle = 0;
        let b = (frames as u64) << 32 | (bits as u64) << 8 | channels as u64;
        let s = unsafe { VeilSound(0, rate as u64, b, &mut h as *mut _ as u64) };
        if s == 0 { Ok(Stream(h)) } else { Err(s) }
    }
    /// Queue `data`: the bytes that fit.
    pub fn write(&self, data: &[u8]) -> usize {
        let mut w = SoundWrite { data: data.as_ptr() as u64, len: data.len() as u32, written: 0 };
        unsafe { VeilSound(1, self.0, &mut w as *mut _ as u64, 0) };
        w.written as usize
    }
    pub fn position(&self) -> Position {
        let mut p = Position::default();
        unsafe { VeilSound(5, self.0, &mut p as *mut _ as u64, 0) };
        p
    }
    fn control(&self, what: u64, value: u64) -> bool {
        unsafe { VeilSound(3, self.0, what, value) == 0 }
    }
    pub fn pause(&self) {
        self.control(0, 0);
    }
    pub fn resume(&self) {
        self.control(1, 0);
    }
    pub fn flush(&self) {
        self.control(2, 0);
    }
    /// Left and right, 0 to 1.
    pub fn set_gain(&self, left: f64, right: f64) {
        let g = |v: f64| (v.clamp(0.0, 1.0) * 65535.0 + 0.5) as u64;
        self.control(3, g(left) | g(right) << 16);
    }
    /// 100 Hz to 200 kHz.
    pub fn set_rate(&self, rate: u32) -> bool {
        self.control(4, rate as u64)
    }
}

impl Drop for Stream {
    fn drop(&mut self) {
        unsafe { CloseHandle(self.0) };
    }
}
