//! Pipes (src/nt/pipe.rs in the kernel): CreateNamedPipe and what goes with it.

use alloc::vec::Vec;
use nt_abi::{file as nf, pipe as np, status, IoStatusBlock, NtStatus};

use crate::util::{widen, wstr};
use crate::{check, fail, Bool, Handle, INVALID_HANDLE_VALUE};

const FILE_FLAG_OVERLAPPED: u32 = 0x4000_0000;
const FILE_FLAG_FIRST_PIPE_INSTANCE: u32 = 0x0008_0000;
const PIPE_NOWAIT: u32 = 1;
const PIPE_READMODE_MESSAGE: u32 = 2;
const PIPE_TYPE_MESSAGE: u32 = 4;
const PIPE_REJECT_REMOTE_CLIENTS: u32 = 8;
const ERROR_INVALID_PARAMETER: u32 = 87;
const ERROR_PIPE_BUSY: u32 = 231;
const ERROR_CANNOT_IMPERSONATE: u32 = 1368;

/// Is `name` a pipe's, "\\.\pipe\..." or "\\?\pipe\..."? (libuv names its
/// stdio pipes the second way.)
pub fn is_name(name: &[u16]) -> bool {
    const PREFIX: &[u8] = b"\\\\.\\pipe\\";
    name.len() > PREFIX.len()
        && name.iter().zip(PREFIX).enumerate().all(|(i, (&u, &b))| u < 0x80 && ((i == 2 && u == b'?' as u16) || (u as u8).eq_ignore_ascii_case(&b)))
}

/// NtCreateFile's options for CreateFile's flags: calls wait for their I/O
/// unless it's to be overlapped.
pub fn sync_option(flags: u32) -> u32 {
    if flags & FILE_FLAG_OVERLAPPED != 0 { 0 } else { nf::SYNCHRONOUS_IO_NONALERT }
}

/// CreateFile on a pipe's name: a client end.
pub fn open(name: *const u16, access: u32, flags: u32, sa: usize) -> Handle {
    let mut h: Handle = 0;
    let how = access as u64 | (sync_option(flags) as u64) << 32;
    let s = unsafe { crate::VeilPipe(np::OPEN, name as u64, &mut h as *mut Handle as u64, how) };
    if s != 0 {
        fail(s);
        return INVALID_HANDLE_VALUE;
    }
    crate::process::apply_inherit(h, sa);
    crate::SetLastError(0);
    h
}

#[no_mangle]
pub unsafe extern "system" fn CreateNamedPipeW(name: *const u16, open: u32, mode: u32, max: u32, out_size: u32, in_size: u32, timeout: u32, sa: usize) -> Handle {
    let refused = |e: u32| {
        crate::SetLastError(e);
        INVALID_HANDLE_VALUE
    };
    if !is_name(unsafe { wstr(name) }) {
        return refused(123); // ERROR_INVALID_NAME
    }
    if max == 0 || max > 255 || mode & !(PIPE_NOWAIT | PIPE_READMODE_MESSAGE | PIPE_TYPE_MESSAGE | PIPE_REJECT_REMOTE_CLIENTS) != 0 {
        return refused(ERROR_INVALID_PARAMETER);
    }
    // PIPE_ACCESS_INBOUND: clients write, the server reads; OUTBOUND: the
    // other way about.
    let (access, share) = match open & 3 {
        1 => (nf::GENERIC_READ, 2),
        2 => (nf::GENERIC_WRITE, 1),
        3 => (nf::GENERIC_READ | nf::GENERIC_WRITE, 3),
        _ => return refused(ERROR_INVALID_PARAMETER),
    };
    let args = np::PipeCreate {
        name: name as u64,
        folder: 0,
        security: crate::descriptor_in(sa),
        access,
        share,
        disposition: if open & FILE_FLAG_FIRST_PIPE_INSTANCE != 0 { nf::CREATE } else { nf::OPEN_IF },
        options: sync_option(open),
        message_type: (mode & PIPE_TYPE_MESSAGE != 0) as u32,
        message_read: (mode & PIPE_READMODE_MESSAGE != 0) as u32,
        no_wait: (mode & PIPE_NOWAIT != 0) as u32,
        max_instances: if max == 255 { u32::MAX } else { max }, // PIPE_UNLIMITED_INSTANCES
        in_quota: in_size,
        out_quota: out_size,
        timeout: if timeout == 0 { 50 } else { timeout as u64 } * 10_000,
    };
    let mut h: Handle = 0;
    let s = unsafe { crate::VeilPipe(np::CREATE, &args as *const _ as u64, &mut h as *mut Handle as u64, 0) };
    if s != 0 {
        fail(s);
        return INVALID_HANDLE_VALUE;
    }
    crate::process::apply_inherit(h, sa);
    crate::SetLastError(0);
    h
}

#[no_mangle]
pub unsafe extern "system" fn CreateNamedPipeA(name: *const u8, open: u32, mode: u32, max: u32, out_size: u32, in_size: u32, timeout: u32, sa: usize) -> Handle {
    let w = unsafe { widen(name) };
    unsafe { CreateNamedPipeW(w.as_ptr(), open, mode, max, out_size, in_size, timeout, sa) }
}

#[no_mangle]
pub unsafe extern "system" fn ConnectNamedPipe(h: Handle, overlapped: usize) -> Bool {
    crate::iocp::control(h, overlapped, core::ptr::null_mut(), np::FSCTL_LISTEN, &[], core::ptr::null_mut(), 0)
}

#[no_mangle]
pub extern "system" fn DisconnectNamedPipe(h: Handle) -> Bool {
    crate::iocp::control(h, 0, core::ptr::null_mut(), np::FSCTL_DISCONNECT, &[], core::ptr::null_mut(), 0)
}

/// What's waiting to be read, left where it is.
#[no_mangle]
pub unsafe extern "system" fn PeekNamedPipe(h: Handle, buffer: *mut u8, size: u32, read: *mut u32, avail: *mut u32, left: *mut u32) -> Bool {
    // FILE_PIPE_PEEK_BUFFER: state, bytes there, messages there, the first
    // message's length, then the data.
    let mut small = [0u8; 16 + 256];
    let mut large = Vec::new();
    let room = if buffer.is_null() { 0 } else { size as usize };
    let answer = if room <= 256 {
        &mut small[..16 + room]
    } else {
        if large.try_reserve_exact(16 + room).is_err() {
            return fail(status::NO_MEMORY);
        }
        large.resize(16 + room, 0u8);
        &mut large[..]
    };
    let mut n = 0u32;
    if crate::iocp::control(h, 0, &mut n, np::FSCTL_PEEK, &[], answer.as_mut_ptr(), answer.len() as u32) == 0
        // (More than fits is no failure here.)
        && crate::GetLastError() != 234
    {
        return 0;
    }
    let word = |i: usize| u32::from_le_bytes(answer[i * 4..i * 4 + 4].try_into().unwrap());
    let got = n.saturating_sub(16);
    for (p, v) in [(read, got), (avail, word(1)), (left, word(3).saturating_sub(got))] {
        if !p.is_null() {
            unsafe { *p = v };
        }
    }
    if got > 0 {
        unsafe { core::ptr::copy_nonoverlapping(answer[16..].as_ptr(), buffer, got as usize) };
    }
    1
}

#[no_mangle]
pub unsafe extern "system" fn TransactNamedPipe(h: Handle, input: *const u8, in_len: u32, output: *mut u8, out_len: u32, read: *mut u32, overlapped: usize) -> Bool {
    let message = if in_len == 0 { &[][..] } else { unsafe { core::slice::from_raw_parts(input, in_len as usize) } };
    crate::iocp::control(h, overlapped, read, np::FSCTL_TRANSCEIVE, message, output, out_len)
}

/// Connect, ask, and hang up.
#[no_mangle]
pub unsafe extern "system" fn CallNamedPipeW(name: *const u16, input: *const u8, in_len: u32, output: *mut u8, out_len: u32, read: *mut u32, timeout: u32) -> Bool {
    let h = loop {
        let h = open(name, nf::GENERIC_READ | nf::GENERIC_WRITE, 0, 0);
        if h != INVALID_HANDLE_VALUE {
            break h;
        }
        if crate::GetLastError() != ERROR_PIPE_BUSY || unsafe { WaitNamedPipeW(name, timeout) } == 0 {
            return 0;
        }
    };
    let mode = PIPE_READMODE_MESSAGE;
    let r = unsafe {
        SetNamedPipeHandleState(h, &mode, core::ptr::null(), core::ptr::null()) != 0
            && TransactNamedPipe(h, input, in_len, output, out_len, read, 0) != 0
    };
    let error = crate::GetLastError();
    crate::CloseHandle(h);
    if !r {
        crate::SetLastError(error);
    }
    r as Bool
}

#[no_mangle]
pub unsafe extern "system" fn CallNamedPipeA(name: *const u8, input: *const u8, in_len: u32, output: *mut u8, out_len: u32, read: *mut u32, timeout: u32) -> Bool {
    let w = unsafe { widen(name) };
    unsafe { CallNamedPipeW(w.as_ptr(), input, in_len, output, out_len, read, timeout) }
}

#[no_mangle]
pub unsafe extern "system" fn WaitNamedPipeW(name: *const u16, ms: u32) -> Bool {
    // NMPWAIT_USE_DEFAULT_WAIT (0): the time its server gave.
    let ms = if ms == u32::MAX { u64::MAX } else { ms as u64 };
    check(unsafe { crate::VeilPipe(np::WAIT, name as u64, ms, 0) })
}

#[no_mangle]
pub unsafe extern "system" fn WaitNamedPipeA(name: *const u8, ms: u32) -> Bool {
    let w = unsafe { widen(name) };
    unsafe { WaitNamedPipeW(w.as_ptr(), ms) }
}

/// The collection settings are for pipes on other machines, of which there
/// are none.
#[no_mangle]
pub unsafe extern "system" fn SetNamedPipeHandleState(h: Handle, mode: *const u32, max: *const u32, timeout: *const u32) -> Bool {
    let mode = if mode.is_null() { None } else { Some(unsafe { *mode }) };
    if !max.is_null() || !timeout.is_null() || mode.is_some_and(|m| m & !(PIPE_NOWAIT | PIPE_READMODE_MESSAGE) != 0) {
        crate::SetLastError(ERROR_INVALID_PARAMETER);
        return 0;
    }
    let Some(m) = mode else { return 1 };
    let info = [(m & PIPE_READMODE_MESSAGE != 0) as u32, (m & PIPE_NOWAIT != 0) as u32];
    let mut iosb = IoStatusBlock::default();
    check(unsafe { crate::NtSetInformationFile(h, &mut iosb, info.as_ptr() as *const u8, 8, nf::PIPE_INFORMATION) })
}

/// A pipe's `N` words of information `class`.
fn query<const N: usize>(h: Handle, class: u32) -> Result<[u32; N], NtStatus> {
    let mut info = [0u32; N];
    let mut iosb = IoStatusBlock::default();
    match unsafe { crate::NtQueryInformationFile(h, &mut iosb, info.as_mut_ptr() as *mut u8, N as u32 * 4, class) } {
        s if status::is_success(s) => Ok(info),
        s => Err(s),
    }
}

#[no_mangle]
pub unsafe extern "system" fn GetNamedPipeHandleStateW(h: Handle, state: *mut u32, instances: *mut u32, max: *mut u32, timeout: *mut u32, user: *mut u16, _size: u32) -> Bool {
    // (The client's user name: only a server that can act as its client may
    // ask, and none can.)
    if !max.is_null() || !timeout.is_null() || !user.is_null() {
        crate::SetLastError(if user.is_null() { ERROR_INVALID_PARAMETER } else { ERROR_CANNOT_IMPERSONATE });
        return 0;
    }
    match (query::<2>(h, nf::PIPE_INFORMATION), query::<10>(h, nf::PIPE_LOCAL_INFORMATION)) {
        (Ok([message, no_wait]), Ok(local)) => {
            unsafe {
                if !state.is_null() {
                    *state = message * PIPE_READMODE_MESSAGE | no_wait * PIPE_NOWAIT;
                }
                if !instances.is_null() {
                    *instances = local[3];
                }
            }
            1
        }
        (Err(s), _) | (_, Err(s)) => fail(s),
    }
}

#[no_mangle]
pub unsafe extern "system" fn GetNamedPipeHandleStateA(h: Handle, state: *mut u32, instances: *mut u32, max: *mut u32, timeout: *mut u32, user: *mut u8, size: u32) -> Bool {
    unsafe { GetNamedPipeHandleStateW(h, state, instances, max, timeout, user as *mut u16, size) }
}

#[no_mangle]
pub unsafe extern "system" fn GetNamedPipeInfo(h: Handle, flags: *mut u32, out_size: *mut u32, in_size: *mut u32, max: *mut u32) -> Bool {
    // FILE_PIPE_LOCAL_INFORMATION: type, configuration, most instances,
    // instances, inbound quota, to read, outbound quota, room, state, end.
    let i = match query::<10>(h, nf::PIPE_LOCAL_INFORMATION) {
        Ok(i) => i,
        Err(s) => return fail(s),
    };
    for (p, v) in [(flags, i[9] | i[0] * PIPE_TYPE_MESSAGE), (out_size, i[6]), (in_size, i[4]), (max, i[2].min(255))] {
        if !p.is_null() {
            unsafe { *p = v };
        }
    }
    1
}

#[no_mangle]
pub extern "system" fn GetNamedPipeClientProcessId(h: Handle, pid: *mut u32) -> Bool {
    check(unsafe { crate::VeilPipe(np::PROCESS_ID, h, pid as u64, 0) })
}

#[no_mangle]
pub extern "system" fn GetNamedPipeServerProcessId(h: Handle, pid: *mut u32) -> Bool {
    check(unsafe { crate::VeilPipe(np::PROCESS_ID, h, pid as u64, 1) })
}
