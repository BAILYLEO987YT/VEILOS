// -----| Sound streams for Win32 programs |-----
//
// VEIL_SOUND(op, a, b, c): what winmm.dll (waveOut, PlaySound),
// mmdevapi.dll (WASAPI), dsound.dll and kernel32's Beep stand on. A stream
// is a handle object; closing its last handle (or the process ending) takes it out of the mixer (audio.rs).

use alloc::sync::Arc;

use nt_abi::{status, NtStatus};

use crate::nt::file::{out_ok, ptr_ok};
use crate::nt::objects::KernelObjectRef;
use crate::sched::process::Process;

/// The handle object. Dropped with its last handle.
pub struct SoundHandle(pub Arc<crate::drivers::audio::Stream>);

impl Drop for SoundHandle {
    fn drop(&mut self) {
        crate::drivers::audio::close_stream(&self.0);
    }
}

/// STATUS_DEVICE_DOES_NOT_EXIST: no sound device.
const NO_DEVICE: NtStatus = 0xC000_00C0u32 as i32;

/// VEIL_SOUND op 1's argument.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct SoundWrite {
    pub data: u64,
    pub len: u32,
    /// Out: the bytes queued (whole frames; less than `len` when the queue
    /// is full).
    pub written: u32,
}

/// VEIL_SOUND op 2's result.
#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct SoundInfo {
    /// Bytes the mixer has taken since the stream opened.
    pub consumed: u64,
    pub queued: u32,
    pub free: u32,
}

/// VEIL_SOUND op 4's result.
#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct SoundDevice {
    pub present: u32,
    /// 0-100.
    pub volume: u32,
}

fn stream(proc: &Process, h: u64) -> Option<Arc<SoundHandle>> {
    match crate::nt::process::object(proc, h) {
        Some(KernelObjectRef::Sound(s)) => Some(s),
        _ => None,
    }
}

/// VEIL_SOUND(op, a, b, c): see nt_abi.
pub fn call(proc: &Process, op: u64, a: u64, b: u64, c: u64) -> NtStatus {
    match op {
        // Open: a = rate, b = room in frames << 32 | bits << 8 | channels,
        // c = handle out*.
        0 => {
            if !crate::drivers::audio::present() {
                return NO_DEVICE;
            }
            if !out_ok(c, 8) {
                return status::ACCESS_VIOLATION;
            }
            let Some(s) = crate::drivers::audio::open_stream(a as u32, (b & 0xFF) as u16, ((b >> 8) & 0xFF) as u16, (b >> 32) as u32) else {
                return status::INVALID_PARAMETER;
            };
            let h = proc.handles.lock().allocate_ref(KernelObjectRef::Sound(Arc::new(SoundHandle(s))), 0x001F_0003, 0);
            unsafe { (c as *mut u64).write_unaligned(h as u64) };
            status::SUCCESS
        }
        // Write: a = stream, b = SoundWrite*.
        1 => {
            let Some(s) = stream(proc, a) else { return status::INVALID_HANDLE };
            if !out_ok(b, core::mem::size_of::<SoundWrite>()) {
                return status::ACCESS_VIOLATION;
            }
            let mut w = unsafe { core::ptr::read_unaligned(b as *const SoundWrite) };
            if !ptr_ok(w.data, w.len as usize) {
                return status::ACCESS_VIOLATION;
            }
            let data = unsafe { core::slice::from_raw_parts(w.data as *const u8, w.len as usize) };
            // In pieces, so interrupts are never off for long.
            let mut done = 0usize;
            while done < data.len() {
                let piece = &data[done..data.len().min(done + 4096)];
                let n = crate::drivers::audio::with_stream(&s.0, |st| st.push(piece));
                done += n;
                if n < piece.len() {
                    break;
                }
            }
            w.written = done as u32;
            unsafe { core::ptr::write_unaligned(b as *mut SoundWrite, w) };
            status::SUCCESS
        }
        // Info: a = stream, b = SoundInfo* out.
        2 => {
            let Some(s) = stream(proc, a) else { return status::INVALID_HANDLE };
            if !out_ok(b, core::mem::size_of::<SoundInfo>()) {
                return status::ACCESS_VIOLATION;
            }
            let i = crate::drivers::audio::with_stream(&s.0, |st| SoundInfo {
                consumed: st.consumed,
                queued: st.queued() as u32,
                free: st.free() as u32,
            });
            unsafe { core::ptr::write_unaligned(b as *mut SoundInfo, i) };
            status::SUCCESS
        }
        // Control: a = stream, b = what, c = value. 0 pause, 1 resume,
        // 2 flush the queue, 3 volume (c = left | right << 16, 0-0xFFFF),
        // 4 rate (c = 100-200,000 a second).
        3 => {
            let Some(s) = stream(proc, a) else { return status::INVALID_HANDLE };
            let ok = crate::drivers::audio::with_stream(&s.0, |st| {
                match b {
                    0 => st.paused = true,
                    1 => st.paused = false,
                    2 => st.flush(),
                    3 => {
                        let g = |v: u64| -> i64 { let v = (v & 0xFFFF) as i64; if v == 0xFFFF { 0x10000 } else { v } };
                        st.gain = [g(c), g(c >> 16)];
                    }
                    4 => return u32::try_from(c).is_ok_and(|rate| st.set_rate(rate)),
                    _ => return false,
                }
                true
            });
            if ok { status::SUCCESS } else { status::INVALID_PARAMETER }
        }
        // Device: a = SoundDevice* out.
        4 => {
            if !out_ok(a, core::mem::size_of::<SoundDevice>()) {
                return status::ACCESS_VIOLATION;
            }
            let d = SoundDevice { present: crate::drivers::audio::present() as u32, volume: crate::drivers::audio::get_volume() as u32 };
            unsafe { core::ptr::write_unaligned(a as *mut SoundDevice, d) };
            status::SUCCESS
        }
        // Event: a = stream, b = event, c = how many of the stream's frames
        // between one signal and the next.
        5 => {
            let Some(s) = stream(proc, a) else { return status::INVALID_HANDLE };
            let e = match crate::nt::process::object(proc, b) {
                Some(KernelObjectRef::Event(e)) => e,
                Some(_) => return status::OBJECT_TYPE_MISMATCH,
                None => return status::INVALID_HANDLE,
            };
            if c == 0 || c > u32::MAX as u64 {
                return status::INVALID_PARAMETER;
            }
            crate::drivers::audio::set_event(&s.0, e, c as u32);
            status::SUCCESS
        }
        // Heard: a = stream, b = u64* out: the bytes that have come out of
        // the device since the stream opened.
        6 => {
            let Some(s) = stream(proc, a) else { return status::INVALID_HANDLE };
            if !out_ok(b, 8) {
                return status::ACCESS_VIOLATION;
            }
            let n = crate::drivers::audio::heard(&s.0);
            unsafe { core::ptr::write_unaligned(b as *mut u64, n) };
            status::SUCCESS
        }
        _ => status::INVALID_PARAMETER,
    }
}
