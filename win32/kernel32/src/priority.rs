//! Priorities: a thread's, a process's class, and what avrt.dll gives the
//! threads that play sound (build.sh forwards it here). The kernel keeps them
//! (src/nt/priority.rs) and the scheduler goes by them.

use nt_abi::{priority, status, NtStatus};

use crate::{fail, SetLastError};

type Bool = i32;
type Handle = u64;

const ERROR_INVALID_HANDLE: u32 = 6;
const ERROR_INVALID_PARAMETER: u32 = 87;
const ERROR_NOT_SUPPORTED: u32 = 50;
const ERROR_INVALID_TASK_NAME: u32 = 1550;
/// GetCurrentThread's handle.
const CURRENT_THREAD: Handle = -2i64 as u64;

#[link(name = "ntdll", kind = "raw-dylib")]
extern "system" {
    fn NtSetInformationThread(thread: Handle, class: u32, info: *const u8, length: u32) -> NtStatus;
    fn NtSetInformationProcess(process: Handle, class: u32, info: *const u8, length: u32) -> NtStatus;
    fn NtQueryInformationProcess(process: Handle, class: u32, info: *mut u8, length: u32, ret: *mut u32) -> NtStatus;
}

fn done(s: NtStatus) -> Bool {
    if s != status::SUCCESS {
        fail(s);
        return 0;
    }
    1
}

fn error(e: u32) -> Bool {
    SetLastError(e);
    0
}

// -----| threads |-----

/// THREAD_PRIORITY_IDLE and _TIME_CRITICAL are -15 and 15 here, 16 to NT.
const END: i32 = 15;
/// THREAD_MODE_BACKGROUND_BEGIN and _END: how it reads the disk as well,
/// which nothing here keeps.
const BACKGROUND: core::ops::RangeInclusive<i32> = 0x10000..=0x20000;

#[no_mangle]
pub extern "system" fn SetThreadPriority(thread: Handle, wanted: i32) -> Bool {
    if BACKGROUND.contains(&wanted) {
        return done(status::NOT_SUPPORTED);
    }
    let base = match wanted {
        END => END + 1,
        w if w == -END => -END - 1,
        -2..=2 => wanted,
        _ => return error(ERROR_INVALID_PARAMETER),
    };
    done(unsafe { NtSetInformationThread(thread, priority::THREAD_BASE_PRIORITY, &base as *const i32 as *const u8, 4) })
}

#[no_mangle]
pub extern "system" fn GetThreadPriority(thread: Handle) -> i32 {
    // THREAD_PRIORITY_ERROR_RETURN.
    let Some(info) = crate::process::thread_info(thread) else { return i32::MAX };
    ((info[5] >> 32) as i32).clamp(-END, END)
}

/// ThreadPowerThrottling is kept (the kernel runs it slowly, to save power).
/// Memory and CPU priorities aren't.
#[no_mangle]
pub extern "system" fn SetThreadInformation(thread: Handle, class: u32, info: *const u8, size: u32) -> Bool {
    const THREAD_POWER_THROTTLING: u32 = 3;
    if class != THREAD_POWER_THROTTLING {
        return error(ERROR_NOT_SUPPORTED);
    }
    done(unsafe { NtSetInformationThread(thread, priority::THREAD_POWER_THROTTLING, info, size) })
}

// -----| processes |-----

/// The same for a process: ProcessPowerThrottling.
#[no_mangle]
pub extern "system" fn SetProcessInformation(process: Handle, class: u32, info: *const u8, size: u32) -> Bool {
    const PROCESS_POWER_THROTTLING: u32 = 4;
    if class != PROCESS_POWER_THROTTLING {
        return error(ERROR_NOT_SUPPORTED);
    }
    done(unsafe { NtSetInformationProcess(process, priority::PROCESS_POWER_THROTTLING, info, size) })
}

#[no_mangle]
pub extern "system" fn SetPriorityClass(process: Handle, wanted: u32) -> Bool {
    // PROCESS_MODE_BACKGROUND_BEGIN and _END.
    if matches!(wanted, 0x10_0000 | 0x20_0000) {
        return done(status::NOT_SUPPORTED);
    }
    let Some(&(_, class)) = priority::FLAGS.iter().find(|f| f.0 == wanted) else { return error(ERROR_INVALID_PARAMETER) };
    done(unsafe { NtSetInformationProcess(process, priority::PROCESS_PRIORITY_CLASS, [0, class].as_ptr(), 2) })
}

#[no_mangle]
pub extern "system" fn GetPriorityClass(process: Handle) -> u32 {
    let mut info = [0u8; 2];
    let s = unsafe { NtQueryInformationProcess(process, priority::PROCESS_PRIORITY_CLASS, info.as_mut_ptr(), 2, core::ptr::null_mut()) };
    if done(s) == 0 {
        return 0;
    }
    priority::FLAGS.iter().find(|f| f.1 == info[1]).map_or(0, |f| f.0)
}

// -----| avrt.dll |-----

/// The tasks Windows comes with (SystemProfile\Tasks in its registry).
const TASKS: [&str; 9] =
    ["Audio", "Capture", "DisplayPostProcessing", "Distribution", "Games", "Low Latency", "Playback", "Pro Audio", "Window Manager"];
/// The level each AVRT_PRIORITY gives, from _VERYLOW (-2) to _CRITICAL (2).
const MEDIA_LEVELS: [i32; 5] = [12, 13, 15, 15, 15];

fn media(level: i32) -> Bool {
    done(unsafe { NtSetInformationThread(CURRENT_THREAD, priority::THREAD_MEDIA, &level as *const i32 as *const u8, 4) })
}

/// A thread's own handle to its place among the tasks.
fn task_handle() -> Handle {
    0x4156_0000_0000 | crate::GetCurrentThreadId() as u64
}

unsafe fn join(name: &[u16], index: *mut u32) -> Handle {
    if index.is_null() {
        return error(ERROR_INVALID_PARAMETER) as Handle;
    }
    let is = |task: &&str| task.len() == name.len() && task.bytes().zip(name).all(|(a, &b)| b < 128 && a.eq_ignore_ascii_case(&(b as u8)));
    if !TASKS.iter().any(|t| is(&t)) {
        return error(ERROR_INVALID_TASK_NAME) as Handle;
    }
    // Threads with one index are one task's: a new one gets the thread's id.
    unsafe {
        if *index == 0 {
            *index = crate::GetCurrentThreadId();
        }
    }
    if media(MEDIA_LEVELS[2]) == 0 { 0 } else { task_handle() }
}

#[no_mangle]
pub unsafe extern "system" fn AvSetMmThreadCharacteristicsW(task: *const u16, index: *mut u32) -> Handle {
    if task.is_null() {
        return error(ERROR_INVALID_TASK_NAME) as Handle;
    }
    let n = (0..64).take_while(|&i| unsafe { *task.add(i) } != 0).count();
    unsafe { join(core::slice::from_raw_parts(task, n), index) }
}

#[no_mangle]
pub unsafe extern "system" fn AvSetMmThreadCharacteristicsA(task: *const u8, index: *mut u32) -> Handle {
    if task.is_null() {
        return error(ERROR_INVALID_TASK_NAME) as Handle;
    }
    let mut name = [0u16; 64];
    let n = (0..64).take_while(|&i| unsafe { *task.add(i) } != 0).count();
    for i in 0..n {
        name[i] = unsafe { *task.add(i) } as u16;
    }
    unsafe { join(&name[..n], index) }
}

/// With a second task to fall back on, when the first has no room: here it
/// always has.
#[no_mangle]
pub unsafe extern "system" fn AvSetMmMaxThreadCharacteristicsW(first: *const u16, _second: *const u16, index: *mut u32) -> Handle {
    unsafe { AvSetMmThreadCharacteristicsW(first, index) }
}

#[no_mangle]
pub unsafe extern "system" fn AvSetMmMaxThreadCharacteristicsA(first: *const u8, _second: *const u8, index: *mut u32) -> Handle {
    unsafe { AvSetMmThreadCharacteristicsA(first, index) }
}

#[no_mangle]
pub extern "system" fn AvSetMmThreadPriority(handle: Handle, wanted: i32) -> Bool {
    if handle != task_handle() {
        return error(ERROR_INVALID_HANDLE);
    }
    match MEDIA_LEVELS.get((wanted + 2) as usize) {
        Some(&level) => media(level),
        None => error(ERROR_INVALID_PARAMETER),
    }
}

#[no_mangle]
pub extern "system" fn AvRevertMmThreadCharacteristics(handle: Handle) -> Bool {
    if handle != task_handle() {
        return error(ERROR_INVALID_HANDLE);
    }
    media(0)
}

/// How much of the CPUs is left for everything else, in percent: a thread
/// that keeps one for a whole slice shares it with whatever waits.
#[no_mangle]
pub unsafe extern "system" fn AvQuerySystemResponsiveness(handle: Handle, percent: *mut u32) -> Bool {
    if handle != task_handle() || percent.is_null() {
        return error(ERROR_INVALID_HANDLE);
    }
    unsafe { *percent = 10 };
    1
}
