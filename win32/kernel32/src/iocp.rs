//! Overlapped I/O and completion ports, over the kernel's (src/nt/io.rs).
//!
//! An OVERLAPPED begins with an IO_STATUS_BLOCK, which the kernel fills in
//! when the request ends; its address is the request's completion context,
//! which comes back in the port's packet. Internal is STATUS_PENDING until
//! then.

use nt_abi::{file as nf, status, CompletionEntry, IoStatusBlock, NtStatus, ObjectAttributes};

use crate::{check, fail, Bool, Handle, INVALID_HANDLE_VALUE};

const ERROR_INVALID_PARAMETER: u32 = 87;
const ERROR_IO_INCOMPLETE: u32 = 996;
const ERROR_ABANDONED_WAIT_0: u32 = 735;
const WAIT_TIMEOUT: u32 = 258;
const WAIT_FAILED: u32 = u32::MAX;

#[link(name = "ntdll", kind = "raw-dylib")]
unsafe extern "system" {
    fn NtCreateIoCompletion(port: *mut Handle, access: u32, attrs: *const ObjectAttributes, threads: u32) -> NtStatus;
    fn NtSetIoCompletion(port: Handle, key: usize, context: usize, status: NtStatus, information: usize) -> NtStatus;
    fn NtRemoveIoCompletionEx(port: Handle, entries: *mut CompletionEntry, count: u32, removed: *mut u32, timeout: *const i64, alertable: u8) -> NtStatus;
    fn NtCancelIoFile(file: Handle, iosb: *mut IoStatusBlock) -> NtStatus;
    fn NtCancelIoFileEx(file: Handle, request: usize, iosb: *mut IoStatusBlock) -> NtStatus;
    fn NtCancelSynchronousIoFile(thread: Handle, request: usize, iosb: *mut IoStatusBlock) -> NtStatus;
    fn NtFsControlFile(file: Handle, event: Handle, apc: usize, context: usize, iosb: *mut IoStatusBlock, code: u32, input: *const u8, in_len: u32, output: *mut u8, out_len: u32) -> NtStatus;
    fn VeilIoDone(file: Handle, event: Handle, context: usize, status: NtStatus, information: usize) -> NtStatus;
}

// -----| requests |-----

/// A request to the kernel in the form of ReadFile's last two arguments.
/// `begin` gets (event, context, IO_STATUS_BLOCK, offset); the bytes moved go
/// to `moved`, and TRUE or the last error say how it went.
pub fn request(file: Handle, overlapped: usize, moved: *mut u32, begin: impl FnOnce(Handle, usize, *mut IoStatusBlock, *const i64) -> NtStatus) -> Bool {
    let put = |n: u64| {
        if !moved.is_null() {
            unsafe { *moved = n as u32 };
        }
    };
    put(0);
    if overlapped != 0 {
        let block = overlapped as *mut IoStatusBlock;
        let o = overlapped as *mut u64;
        unsafe {
            *o = status::PENDING as u64;
            *o.add(1) = 0;
        }
        let (event, context) = event_and_context(overlapped);
        let s = begin(event, context, block, unsafe { o.add(2) } as *const i64);
        if s == status::PENDING {
            return fail(s); // ERROR_IO_PENDING
        }
        if s as u32 >= 0xC000_0000 {
            // Refused: nothing is pending, whatever Internal said.
            unsafe { *o = s as u32 as u64 };
            return fail(s);
        }
        put(unsafe { *o.add(1) });
        return check(s);
    }
    let mut iosb = IoStatusBlock { status: status::PENDING as u64, information: 0 };
    let mut s = begin(0, 0, &mut iosb, core::ptr::null());
    if s == status::PENDING {
        // An overlapped file used without an OVERLAPPED: its handle is
        // signalled as each request on it ends.
        loop {
            unsafe { crate::NtWaitForSingleObject(file, 0, core::ptr::null()) };
            s = unsafe { core::ptr::read_volatile(&iosb.status) } as u32 as NtStatus;
            if s != status::PENDING {
                break;
            }
            crate::sync::SwitchToThread();
        }
    }
    put(iosb.information);
    check(s)
}

/// An OVERLAPPED's event, and its completion context: itself, or 0 (no
/// packet) if the event handle's low bit is set.
fn event_and_context(overlapped: usize) -> (Handle, usize) {
    let raw = unsafe { *(overlapped as *const u64).add(3) };
    (raw & !1, if raw & 1 != 0 { 0 } else { overlapped })
}

/// NtFsControlFile as such a request.
pub fn control(file: Handle, overlapped: usize, moved: *mut u32, code: u32, input: &[u8], output: *mut u8, out_len: u32) -> Bool {
    request(file, overlapped, moved, |event, context, iosb, _| unsafe {
        NtFsControlFile(file, event, 0, context, iosb, code, input.as_ptr(), input.len() as u32, output, out_len)
    })
}

/// Something done here, not by the kernel, has succeeded before returning:
/// say so in the OVERLAPPED, to its event and to the file's completion port.
pub fn done(file: Handle, overlapped: usize, bytes: usize) -> Bool {
    if overlapped != 0 {
        let (event, context) = event_and_context(overlapped);
        unsafe {
            *(overlapped as *mut u64).add(1) = bytes as u64;
            *(overlapped as *mut u64) = 0;
            return check(VeilIoDone(file, event, context, 0, bytes));
        }
    }
    1
}

#[no_mangle]
pub unsafe extern "system" fn GetOverlappedResult(file: Handle, overlapped: *const u64, done: *mut u32, wait: Bool) -> Bool {
    unsafe { GetOverlappedResultEx(file, overlapped, done, if wait != 0 { u32::MAX } else { 0 }, 0) }
}

#[no_mangle]
pub unsafe extern "system" fn GetOverlappedResultEx(file: Handle, overlapped: *const u64, done: *mut u32, ms: u32, alertable: Bool) -> Bool {
    let current = || unsafe { core::ptr::read_volatile(overlapped) } as u32 as NtStatus;
    if current() == status::PENDING {
        if ms == 0 {
            crate::SetLastError(ERROR_IO_INCOMPLETE);
            return 0;
        }
        // Its event, or the file itself if it has none.
        let event = unsafe { *overlapped.add(3) } & !1;
        let start = crate::time::GetTickCount64();
        while current() == status::PENDING {
            let gone = crate::time::GetTickCount64() - start;
            let left = if ms == u32::MAX { ms } else { (ms as u64).saturating_sub(gone) as u32 };
            let r = crate::sync::WaitForSingleObjectEx(if event != 0 { event } else { file }, left, alertable);
            match r {
                0 if current() == status::PENDING => {
                    crate::sync::SwitchToThread(); // signalled for another request
                }
                0 => {}
                WAIT_FAILED => return 0,
                r => {
                    crate::SetLastError(r); // WAIT_TIMEOUT, WAIT_IO_COMPLETION
                    return 0;
                }
            }
        }
    }
    if !done.is_null() {
        unsafe { *done = core::ptr::read_volatile(overlapped.add(1)) as u32 };
    }
    check(current())
}

#[no_mangle]
pub extern "system" fn CancelIo(file: Handle) -> Bool {
    let mut iosb = IoStatusBlock::default();
    check(unsafe { NtCancelIoFile(file, &mut iosb) })
}

#[no_mangle]
pub extern "system" fn CancelIoEx(file: Handle, overlapped: usize) -> Bool {
    let mut iosb = IoStatusBlock::default();
    check(unsafe { NtCancelIoFileEx(file, overlapped, &mut iosb) })
}

#[no_mangle]
pub extern "system" fn CancelSynchronousIo(thread: Handle) -> Bool {
    let mut iosb = IoStatusBlock::default();
    check(unsafe { NtCancelSynchronousIoFile(thread, 0, &mut iosb) })
}

// -----| completion ports |-----

#[no_mangle]
pub unsafe extern "system" fn CreateIoCompletionPort(file: Handle, existing: Handle, key: usize, threads: u32) -> Handle {
    if file == INVALID_HANDLE_VALUE && existing != 0 {
        crate::SetLastError(ERROR_INVALID_PARAMETER);
        return 0;
    }
    let mut port = existing;
    if existing == 0 {
        let s = unsafe { NtCreateIoCompletion(&mut port, 0x001F_0003, core::ptr::null(), threads) };
        if check(s) == 0 {
            return 0;
        }
    }
    if file != INVALID_HANDLE_VALUE {
        let info = [port, key as u64];
        let mut iosb = IoStatusBlock::default();
        let s = unsafe { crate::NtSetInformationFile(file, &mut iosb, info.as_ptr() as *const u8, 16, nf::COMPLETION_INFORMATION) };
        if !status::is_success(s) {
            if existing == 0 {
                unsafe { crate::NtClose(port) };
            }
            fail(s);
            return 0;
        }
    }
    port
}

#[no_mangle]
pub extern "system" fn SetFileCompletionNotificationModes(file: Handle, modes: u8) -> Bool {
    let info = (modes as u32).to_le_bytes();
    let mut iosb = IoStatusBlock::default();
    check(unsafe { crate::NtSetInformationFile(file, &mut iosb, info.as_ptr(), 4, nf::IO_COMPLETION_NOTIFICATION_INFORMATION) })
}

/// Up to `count` packets into `entries`; the number, or the last error.
fn remove(port: Handle, entries: *mut CompletionEntry, count: u32, ms: u32, alertable: bool) -> Result<u32, u32> {
    let mut n = 0u32;
    let mut failure = 0;
    let mut wait = |ms: u32| {
        let timeout = -(ms as i64 * 10_000);
        let timeout = if ms == u32::MAX { core::ptr::null() } else { &timeout as *const i64 };
        match unsafe { NtRemoveIoCompletionEx(port, entries, count, &mut n, timeout, 0) } {
            status::SUCCESS => 0,
            status::TIMEOUT => WAIT_TIMEOUT,
            status::ABANDONED_WAIT_0 => ERROR_ABANDONED_WAIT_0,
            s => {
                fail(s);
                failure = crate::GetLastError();
                WAIT_FAILED
            }
        }
    };
    match if alertable { crate::apc::alertable(ms, wait) } else { wait(ms) } {
        0 => Ok(n),
        WAIT_FAILED => Err(failure),
        e => Err(e),
    }
}

#[no_mangle]
pub unsafe extern "system" fn GetQueuedCompletionStatus(port: Handle, bytes: *mut u32, key: *mut usize, overlapped: *mut usize, ms: u32) -> Bool {
    let mut e = CompletionEntry::default();
    if let Err(error) = remove(port, &mut e, 1, ms, false) {
        unsafe { *overlapped = 0 };
        crate::SetLastError(error);
        return 0;
    }
    unsafe {
        *bytes = e.information as u32;
        *key = e.key as usize;
        *overlapped = e.context as usize;
    }
    check(e.status as u32 as NtStatus)
}

/// `entries`: OVERLAPPED_ENTRY, which is laid out as the kernel's entries are.
#[no_mangle]
pub unsafe extern "system" fn GetQueuedCompletionStatusEx(port: Handle, entries: *mut CompletionEntry, count: u32, removed: *mut u32, ms: u32, alertable: Bool) -> Bool {
    match remove(port, entries, count, ms, alertable != 0) {
        Ok(n) => {
            unsafe { *removed = n };
            1
        }
        Err(e) => {
            unsafe { *removed = 0 };
            crate::SetLastError(e);
            0
        }
    }
}

#[no_mangle]
pub extern "system" fn PostQueuedCompletionStatus(port: Handle, bytes: u32, key: usize, overlapped: usize) -> Bool {
    check(unsafe { NtSetIoCompletion(port, key, overlapped, status::SUCCESS, bytes as usize) })
}
