//! Being told of changes in a folder, over NtNotifyChangeDirectoryFile
//! (src/nt/watch.rs).

use nt_abi::{status, IoStatusBlock, NtStatus};

use crate::{fail, Bool, Handle, INVALID_HANDLE_VALUE};

#[link(name = "ntdll", kind = "raw-dylib")]
unsafe extern "system" {
    fn NtNotifyChangeDirectoryFile(dir: Handle, event: Handle, apc: usize, context: usize, iosb: *mut IoStatusBlock, out: *mut u8, len: u32, filter: u32, tree: u8) -> NtStatus;
}

/// FILE_NOTIFY_INFORMATION entries into `out`. A completion routine
/// (`routine`) isn't offered: events and completion ports are.
#[no_mangle]
pub unsafe extern "system" fn ReadDirectoryChangesW(dir: Handle, out: *mut u8, len: u32, tree: Bool, filter: u32, got: *mut u32, overlapped: usize, routine: usize) -> Bool {
    if routine != 0 {
        return fail(status::NOT_IMPLEMENTED);
    }
    let ok = crate::iocp::request(dir, overlapped, got, |event, context, iosb, _| unsafe {
        NtNotifyChangeDirectoryFile(dir, event, 0, context, iosb, out, len, filter, (tree != 0) as u8)
    });
    // Unlike ReadFile's, one that waits for its OVERLAPPED has succeeded.
    (ok != 0 || overlapped != 0 && crate::GetLastError() == 997) as Bool
}

/// Where the requests below say how they ended, which nobody asks: the
/// folder's handle is signalled when there's a change.
static mut ENDED: IoStatusBlock = IoStatusBlock { status: 0, information: 0 };

#[no_mangle]
pub unsafe extern "system" fn FindFirstChangeNotificationW(name: *const u16, tree: Bool, filter: u32) -> Handle {
    const LIST_DIRECTORY: u32 = 1;
    const BACKUP_SEMANTICS_OVERLAPPED: u32 = 0x4200_0000;
    unsafe {
        if crate::file::GetFileAttributesW(name) & 0x10 == 0 {
            crate::SetLastError(267); // ERROR_DIRECTORY
            return INVALID_HANDLE_VALUE;
        }
        let h = crate::file::CreateFileW(name, LIST_DIRECTORY, 7, 0, 3, BACKUP_SEMANTICS_OVERLAPPED, 0);
        if h == INVALID_HANDLE_VALUE {
            return h;
        }
        let s = NtNotifyChangeDirectoryFile(h, 0, 0, 0, &raw mut ENDED, core::ptr::null_mut(), 0, filter, (tree != 0) as u8);
        if !status::is_success(s) {
            crate::CloseHandle(h);
            fail(s);
            return INVALID_HANDLE_VALUE;
        }
        h
    }
}

#[no_mangle]
pub unsafe extern "system" fn FindFirstChangeNotificationA(name: *const u8, tree: Bool, filter: u32) -> Handle {
    let w = unsafe { crate::util::widen(name) };
    unsafe { FindFirstChangeNotificationW(w.as_ptr(), tree, filter) }
}

/// (The folder keeps the filter it was first watched with.)
#[no_mangle]
pub unsafe extern "system" fn FindNextChangeNotification(h: Handle) -> Bool {
    crate::check(unsafe { NtNotifyChangeDirectoryFile(h, 0, 0, 0, &raw mut ENDED, core::ptr::null_mut(), 0, 1, 0) })
}

#[no_mangle]
pub extern "system" fn FindCloseChangeNotification(h: Handle) -> Bool {
    crate::CloseHandle(h)
}
