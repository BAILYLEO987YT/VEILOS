//! VEILOS `ntdll.dll`: the bottom of the user-mode Windows stack.
//!
//! The `Nt*`/`Zw*` exports are system call stubs written exactly like
//! Windows' own, byte for byte (`syscall_stub!`), so arguments past the fourth
//! are where the kernel expects them on the caller's stack. The numbers come
//! from `nt_abi`. `Rtl*` helpers run entirely in user mode: the
//! heap (`heap.rs`) is created as the process heap when this DLL loads.

#![no_std]

mod address;
mod crt;
mod exception;
mod heap;
mod registry;
mod rtl;
mod sec;
mod thread;

use core::arch::naked_asm;
use nt_abi::{layout, status, sys, NtStatus};

/// A stub's code, as Windows 10's ntdll has it. Programs that patch system
/// calls (Chromium's sandbox) know a stub by these bytes, copy them, and write
/// over them: so the encodings are given, where an assembler has a choice, and
/// each has 32 bytes to itself.
///
///   4C 8B D1                  mov r10, rcx
///   B8 id                     mov eax, id
///   F6 04 25 08 03 FE 7F 01   test byte ptr [7FFE0308h], 1
///   75 03                     jne int2e
///   0F 05, C3                 syscall; ret
///   CD 2E, C3                 int2e: int 2Eh; ret
///
/// VEILOS never sets that byte of KUSER_SHARED_DATA (SystemCall), and has no
/// interrupt 2Eh.
macro_rules! syscall_stub {
    ($id:path) => {
        naked_asm!(
            ".byte 0x4C, 0x8B, 0xD1, 0xB8",
            ".long {id}",
            ".byte 0xF6, 0x04, 0x25, 0x08, 0x03, 0xFE, 0x7F, 0x01, 0x75, 0x03, 0x0F, 0x05, 0xC3, 0xCD, 0x2E, 0xC3",
            ".byte 0x0F, 0x1F, 0x84, 0, 0, 0, 0, 0",
            id = const $id
        )
    };
}

/// Export `$nt` and `$zw` as stubs for syscall `$id`.
macro_rules! syscall_stubs {
    ($($nt:ident, $zw:ident => $id:path;)*) => {$(
        #[unsafe(naked)]
        #[no_mangle]
        pub unsafe extern "system" fn $nt() {
            syscall_stub!($id)
        }
        #[unsafe(naked)]
        #[no_mangle]
        pub unsafe extern "system" fn $zw() {
            syscall_stub!($id)
        }
    )*};
}

syscall_stubs! {
    NtTerminateProcess, ZwTerminateProcess => sys::NT_TERMINATE_PROCESS;
    NtWriteFile, ZwWriteFile => sys::NT_WRITE_FILE;
    NtClose, ZwClose => sys::NT_CLOSE;
    NtReadFile, ZwReadFile => sys::NT_READ_FILE;
    NtDelayExecution, ZwDelayExecution => sys::NT_DELAY_EXECUTION;
    NtProtectVirtualMemory, ZwProtectVirtualMemory => sys::NT_PROTECT_VIRTUAL_MEMORY;
    NtQueryVirtualMemory, ZwQueryVirtualMemory => sys::NT_QUERY_VIRTUAL_MEMORY;
    NtCreateFile, ZwCreateFile => sys::NT_CREATE_FILE;
    NtOpenFile, ZwOpenFile => sys::NT_OPEN_FILE;
    NtQueryFullAttributesFile, ZwQueryFullAttributesFile => sys::NT_QUERY_FULL_ATTRIBUTES_FILE;
    NtQueryInformationFile, ZwQueryInformationFile => sys::NT_QUERY_INFORMATION_FILE;
    NtSetInformationFile, ZwSetInformationFile => sys::NT_SET_INFORMATION_FILE;
    NtQueryDirectoryFile, ZwQueryDirectoryFile => sys::NT_QUERY_DIRECTORY_FILE;
    NtQueryAttributesFile, ZwQueryAttributesFile => sys::NT_QUERY_ATTRIBUTES_FILE;
    NtDeleteFile, ZwDeleteFile => sys::NT_DELETE_FILE;
    VeilAtRestart, ZwVeilAtRestart => sys::VEIL_AT_RESTART;
    NtFlushBuffersFile, ZwFlushBuffersFile => sys::NT_FLUSH_BUFFERS_FILE;
    NtDeviceIoControlFile, ZwDeviceIoControlFile => sys::NT_DEVICE_IO_CONTROL_FILE;
    NtCreateEvent, ZwCreateEvent => sys::NT_CREATE_EVENT;
    NtSetEvent, ZwSetEvent => sys::NT_SET_EVENT;
    NtResetEvent, ZwResetEvent => sys::NT_RESET_EVENT;
    NtWaitForSingleObject, ZwWaitForSingleObject => sys::NT_WAIT_FOR_SINGLE_OBJECT;
    VeilLoadDll, ZwVeilLoadDll => sys::VEIL_LOAD_DLL;
    VeilGetProcAddress, ZwVeilGetProcAddress => sys::VEIL_GET_PROC_ADDRESS;
    NtWaitForMultipleObjects, ZwWaitForMultipleObjects => sys::NT_WAIT_FOR_MULTIPLE_OBJECTS;
    NtQueryInformationProcess, ZwQueryInformationProcess => sys::NT_QUERY_INFORMATION_PROCESS;
    NtQueryInformationThread, ZwQueryInformationThread => sys::NT_QUERY_INFORMATION_THREAD;
    NtSuspendThread, ZwSuspendThread => sys::NT_SUSPEND_THREAD;
    NtGetContextThread, ZwGetContextThread => sys::NT_GET_CONTEXT_THREAD;
    NtSetContextThread, ZwSetContextThread => sys::NT_SET_CONTEXT_THREAD;
    NtSuspendProcess, ZwSuspendProcess => sys::NT_SUSPEND_PROCESS;
    NtResumeProcess, ZwResumeProcess => sys::NT_RESUME_PROCESS;
    NtResumeThread, ZwResumeThread => sys::NT_RESUME_THREAD;
    NtDuplicateObject, ZwDuplicateObject => sys::NT_DUPLICATE_OBJECT;
    NtOpenProcess, ZwOpenProcess => sys::NT_OPEN_PROCESS;
    VeilSocket, ZwVeilSocket => sys::VEIL_SOCKET;
    VeilConsole, ZwVeilConsole => sys::VEIL_CONSOLE;
    NtReadVirtualMemory, ZwReadVirtualMemory => sys::NT_READ_VIRTUAL_MEMORY;
    NtWriteVirtualMemory, ZwWriteVirtualMemory => sys::NT_WRITE_VIRTUAL_MEMORY;
    NtCreateSection, ZwCreateSection => sys::NT_CREATE_SECTION;
    NtMapViewOfSection, ZwMapViewOfSection => sys::NT_MAP_VIEW_OF_SECTION;
    NtUnmapViewOfSection, ZwUnmapViewOfSection => sys::NT_UNMAP_VIEW_OF_SECTION;
    NtMapViewOfSectionEx, ZwMapViewOfSectionEx => sys::NT_MAP_VIEW_OF_SECTION_EX;
    NtUnmapViewOfSectionEx, ZwUnmapViewOfSectionEx => sys::NT_UNMAP_VIEW_OF_SECTION_EX;
    NtCreateMutant, ZwCreateMutant => sys::NT_CREATE_MUTANT;
    NtCreateDirectoryObject, ZwCreateDirectoryObject => sys::NT_CREATE_DIRECTORY_OBJECT;
    NtOpenEvent, ZwOpenEvent => sys::NT_OPEN_EVENT;
    NtOpenMutant, ZwOpenMutant => sys::NT_OPEN_MUTANT;
    NtOpenSemaphore, ZwOpenSemaphore => sys::NT_OPEN_SEMAPHORE;
    NtOpenSection, ZwOpenSection => sys::NT_OPEN_SECTION;
    NtOpenDirectoryObject, ZwOpenDirectoryObject => sys::NT_OPEN_DIRECTORY_OBJECT;
    NtQueryEvent, ZwQueryEvent => sys::NT_QUERY_EVENT;
    NtQuerySemaphore, ZwQuerySemaphore => sys::NT_QUERY_SEMAPHORE;
    NtCreateTimer, ZwCreateTimer => sys::NT_CREATE_TIMER;
    NtSetTimer, ZwSetTimer => sys::NT_SET_TIMER;
    NtCancelTimer, ZwCancelTimer => sys::NT_CANCEL_TIMER;
    NtQueryTimer, ZwQueryTimer => sys::NT_QUERY_TIMER;
    NtAllocateVirtualMemoryEx, ZwAllocateVirtualMemoryEx => sys::NT_ALLOCATE_VIRTUAL_MEMORY_EX;
    NtCreateSymbolicLinkObject, ZwCreateSymbolicLinkObject => sys::NT_CREATE_SYMBOLIC_LINK_OBJECT;
    NtOpenSymbolicLinkObject, ZwOpenSymbolicLinkObject => sys::NT_OPEN_SYMBOLIC_LINK_OBJECT;
    NtQuerySymbolicLinkObject, ZwQuerySymbolicLinkObject => sys::NT_QUERY_SYMBOLIC_LINK_OBJECT;
    NtQueryDirectoryObject, ZwQueryDirectoryObject => sys::NT_QUERY_DIRECTORY_OBJECT;
    NtQueryVolumeInformationFile, ZwQueryVolumeInformationFile => sys::NT_QUERY_VOLUME_INFORMATION_FILE;
    VeilCreateThread, ZwVeilCreateThread => sys::VEIL_CREATE_THREAD;
    VeilCreateProcess, ZwVeilCreateProcess => sys::VEIL_CREATE_PROCESS;
    VeilCreatePipe, ZwVeilCreatePipe => sys::VEIL_CREATE_PIPE;
    NtSetInformationObject, ZwSetInformationObject => sys::NT_SET_INFORMATION_OBJECT;
    NtQueryObject, ZwQueryObject => sys::NT_QUERY_OBJECT;
    NtCreateSemaphore, ZwCreateSemaphore => sys::NT_CREATE_SEMAPHORE;
    NtReleaseSemaphore, ZwReleaseSemaphore => sys::NT_RELEASE_SEMAPHORE;
    VeilClipSet, ZwVeilClipSet => sys::VEIL_CLIP_SET;
    VeilClipGet, ZwVeilClipGet => sys::VEIL_CLIP_GET;
    VeilReg, ZwVeilReg => sys::VEIL_REG;
    NtFlushVirtualMemory, ZwFlushVirtualMemory => sys::NT_FLUSH_VIRTUAL_MEMORY;
    VeilNameObject, ZwVeilNameObject => sys::VEIL_NAME_OBJECT;
    VeilOpenNamed, ZwVeilOpenNamed => sys::VEIL_OPEN_NAMED;
    VeilWaitAddress, ZwVeilWaitAddress => sys::VEIL_WAIT_ADDRESS;
    VeilWakeAddress, ZwVeilWakeAddress => sys::VEIL_WAKE_ADDRESS;
    VeilPipe, ZwVeilPipe => sys::VEIL_PIPE;
    VeilMutex, ZwVeilMutex => sys::VEIL_MUTEX;
    VeilSysInfo, ZwVeilSysInfo => sys::VEIL_SYSINFO;
    VeilUserCreateWindow, ZwVeilUserCreateWindow => sys::VEIL_USER_CREATE_WINDOW;
    VeilUserDestroyWindow, ZwVeilUserDestroyWindow => sys::VEIL_USER_DESTROY_WINDOW;
    VeilUserShowWindow, ZwVeilUserShowWindow => sys::VEIL_USER_SHOW_WINDOW;
    VeilUserSetText, ZwVeilUserSetText => sys::VEIL_USER_SET_TEXT;
    VeilUserSetPos, ZwVeilUserSetPos => sys::VEIL_USER_SET_POS;
    VeilUserGetPos, ZwVeilUserGetPos => sys::VEIL_USER_GET_POS;
    VeilUserPresent, ZwVeilUserPresent => sys::VEIL_USER_PRESENT;
    VeilUserPost, ZwVeilUserPost => sys::VEIL_USER_POST;
    VeilUserGetMessage, ZwVeilUserGetMessage => sys::VEIL_USER_GET_MESSAGE;
    VeilUserTimer, ZwVeilUserTimer => sys::VEIL_USER_TIMER;
    VeilUserQuery, ZwVeilUserQuery => sys::VEIL_USER_QUERY;
    VeilUserReply, ZwVeilUserReply => sys::VEIL_USER_REPLY;
    VeilUserDrop, ZwVeilUserDrop => sys::VEIL_USER_DROP;
    VeilUserSecure, ZwVeilUserSecure => sys::VEIL_USER_SECURE;
    VeilUserLook, ZwVeilUserLook => sys::VEIL_USER_LOOK;
    VeilUserInfo, ZwVeilUserInfo => sys::VEIL_USER_INFO;
    VeilUserSurface, ZwVeilUserSurface => sys::VEIL_USER_SURFACE;
    VeilUserOpenSurface, ZwVeilUserOpenSurface => sys::VEIL_USER_OPEN_SURFACE;
    VeilUserDrag, ZwVeilUserDrag => sys::VEIL_USER_DRAG;
    VeilUserShape, ZwVeilUserShape => sys::VEIL_USER_SHAPE;
    VeilUserAt, ZwVeilUserAt => sys::VEIL_USER_AT;
    VeilUserCursor, ZwVeilUserCursor => sys::VEIL_USER_CURSOR;
    VeilUserMouse, ZwVeilUserMouse => sys::VEIL_USER_MOUSE;
    VeilUserRaw, ZwVeilUserRaw => sys::VEIL_USER_RAW;
    VeilUserWait, ZwVeilUserWait => sys::VEIL_USER_WAIT;
    VeilUserSent, ZwVeilUserSent => sys::VEIL_USER_SENT;
    NtCreateJobObject, ZwCreateJobObject => sys::NT_CREATE_JOB_OBJECT;
    NtOpenJobObject, ZwOpenJobObject => sys::NT_OPEN_JOB_OBJECT;
    NtAssignProcessToJobObject, ZwAssignProcessToJobObject => sys::NT_ASSIGN_PROCESS_TO_JOB_OBJECT;
    NtSetInformationJobObject, ZwSetInformationJobObject => sys::NT_SET_INFORMATION_JOB_OBJECT;
    NtQueryInformationJobObject, ZwQueryInformationJobObject => sys::NT_QUERY_INFORMATION_JOB_OBJECT;
    NtTerminateJobObject, ZwTerminateJobObject => sys::NT_TERMINATE_JOB_OBJECT;
    NtSetInformationThread, ZwSetInformationThread => sys::NT_SET_INFORMATION_THREAD;
    NtSetInformationProcess, ZwSetInformationProcess => sys::NT_SET_INFORMATION_PROCESS;
    NtIsProcessInJob, ZwIsProcessInJob => sys::NT_IS_PROCESS_IN_JOB;
    NtLockFile, ZwLockFile => sys::NT_LOCK_FILE;
    NtUnlockFile, ZwUnlockFile => sys::NT_UNLOCK_FILE;
    NtNotifyChangeDirectoryFile, ZwNotifyChangeDirectoryFile => sys::NT_NOTIFY_CHANGE_DIRECTORY_FILE;
    VeilUserLayer, ZwVeilUserLayer => sys::VEIL_USER_LAYER;
    VeilClipPublish, ZwVeilClipPublish => sys::VEIL_CLIP_PUBLISH;
    VeilClipFormats, ZwVeilClipFormats => sys::VEIL_CLIP_FORMATS;
    VeilClipRead, ZwVeilClipRead => sys::VEIL_CLIP_READ;
    VeilDrag, ZwVeilDrag => sys::VEIL_DRAG;
    VeilGpu3d, ZwVeilGpu3d => sys::VEIL_GPU3D;
    VeilSound, ZwVeilSound => sys::VEIL_SOUND;
    VeilCred, ZwVeilCred => sys::VEIL_CRED;
    VeilD3dkmt, ZwVeilD3dkmt => sys::VEIL_D3DKMT;
    VeilWinsta, ZwVeilWinsta => sys::VEIL_WINSTA;
    VeilProcessInfo, ZwVeilProcessInfo => sys::VEIL_PROCESS_INFO;
    NtOpenThread, ZwOpenThread => sys::NT_OPEN_THREAD;
    NtQuerySection, ZwQuerySection => sys::NT_QUERY_SECTION;
    NtCreateIoCompletion, ZwCreateIoCompletion => sys::NT_CREATE_IO_COMPLETION;
    NtSetIoCompletion, ZwSetIoCompletion => sys::NT_SET_IO_COMPLETION;
    NtRemoveIoCompletionEx, ZwRemoveIoCompletionEx => sys::NT_REMOVE_IO_COMPLETION_EX;
    NtCancelIoFile, ZwCancelIoFile => sys::NT_CANCEL_IO_FILE;
    NtCancelIoFileEx, ZwCancelIoFileEx => sys::NT_CANCEL_IO_FILE_EX;
    NtCancelSynchronousIoFile, ZwCancelSynchronousIoFile => sys::NT_CANCEL_SYNCHRONOUS_IO_FILE;
    NtFsControlFile, ZwFsControlFile => sys::NT_FS_CONTROL_FILE;
    VeilIoDone, ZwVeilIoDone => sys::VEIL_IO_DONE;
    NtOpenProcessToken, ZwOpenProcessToken => sys::NT_OPEN_PROCESS_TOKEN;
    NtOpenProcessTokenEx, ZwOpenProcessTokenEx => sys::NT_OPEN_PROCESS_TOKEN_EX;
    NtOpenThreadToken, ZwOpenThreadToken => sys::NT_OPEN_THREAD_TOKEN;
    NtOpenThreadTokenEx, ZwOpenThreadTokenEx => sys::NT_OPEN_THREAD_TOKEN_EX;
    NtDuplicateToken, ZwDuplicateToken => sys::NT_DUPLICATE_TOKEN;
    NtFilterToken, ZwFilterToken => sys::NT_FILTER_TOKEN;
    NtQueryInformationToken, ZwQueryInformationToken => sys::NT_QUERY_INFORMATION_TOKEN;
    NtSetInformationToken, ZwSetInformationToken => sys::NT_SET_INFORMATION_TOKEN;
    NtAccessCheck, ZwAccessCheck => sys::NT_ACCESS_CHECK;
    NtCreateLowBoxToken, ZwCreateLowBoxToken => sys::NT_CREATE_LOW_BOX_TOKEN;
    NtQuerySecurityObject, ZwQuerySecurityObject => sys::NT_QUERY_SECURITY_OBJECT;
    NtSetSecurityObject, ZwSetSecurityObject => sys::NT_SET_SECURITY_OBJECT;
    NtCompareObjects, ZwCompareObjects => sys::NT_COMPARE_OBJECTS;
    NtSetThreadExecutionState, ZwSetThreadExecutionState => sys::NT_SET_THREAD_EXECUTION_STATE;
    VeilPowerRequest, ZwVeilPowerRequest => sys::VEIL_POWER_REQUEST;
}

#[unsafe(naked)]
#[no_mangle]
pub unsafe extern "system" fn VeilDebugPrint(_text: *const u8, _len: usize) -> NtStatus {
    syscall_stub!(sys::VEIL_DEBUG_PRINT)
}
#[unsafe(naked)]
#[no_mangle]
pub unsafe extern "system" fn ZwVeilDebugPrint(_text: *const u8, _len: usize) -> NtStatus {
    syscall_stub!(sys::VEIL_DEBUG_PRINT)
}

#[unsafe(naked)]
#[no_mangle]
pub unsafe extern "system" fn NtTerminateThread(_thread: u64, _code: NtStatus) -> NtStatus {
    syscall_stub!(sys::NT_TERMINATE_THREAD)
}
#[unsafe(naked)]
#[no_mangle]
pub unsafe extern "system" fn ZwTerminateThread(_thread: u64, _code: NtStatus) -> NtStatus {
    syscall_stub!(sys::NT_TERMINATE_THREAD)
}
#[unsafe(naked)]
#[no_mangle]
pub unsafe extern "system" fn NtYieldExecution() -> NtStatus {
    syscall_stub!(sys::NT_YIELD_EXECUTION)
}
#[unsafe(naked)]
#[no_mangle]
pub unsafe extern "system" fn ZwYieldExecution() -> NtStatus {
    syscall_stub!(sys::NT_YIELD_EXECUTION)
}

// The heap calls these from Rust, so they are declared with their types.
#[unsafe(naked)]
#[no_mangle]
pub unsafe extern "system" fn NtAllocateVirtualMemory(_process: u64, _base: *mut usize, _zero_bits: usize, _size: *mut usize, _kind: u32, _protect: u32) -> i32 {
    syscall_stub!(sys::NT_ALLOCATE_VIRTUAL_MEMORY)
}
#[unsafe(naked)]
#[no_mangle]
pub unsafe extern "system" fn ZwAllocateVirtualMemory(_process: u64, _base: *mut usize, _zero_bits: usize, _size: *mut usize, _kind: u32, _protect: u32) -> i32 {
    syscall_stub!(sys::NT_ALLOCATE_VIRTUAL_MEMORY)
}
#[unsafe(naked)]
#[no_mangle]
pub unsafe extern "system" fn NtFreeVirtualMemory(_process: u64, _base: *mut usize, _size: *mut usize, _kind: u32) -> i32 {
    syscall_stub!(sys::NT_FREE_VIRTUAL_MEMORY)
}
#[unsafe(naked)]
#[no_mangle]
pub unsafe extern "system" fn ZwFreeVirtualMemory(_process: u64, _base: *mut usize, _size: *mut usize, _kind: u32) -> i32 {
    syscall_stub!(sys::NT_FREE_VIRTUAL_MEMORY)
}

/// The Win32 error code for an NTSTATUS (the common ones; anything else maps
/// to ERROR_MR_MID_NOT_FOUND, as Windows does for codes it doesn't know).
#[no_mangle]
pub extern "system" fn RtlNtStatusToDosError(s: NtStatus) -> u32 {
    match s {
        status::SUCCESS => 0,                   // ERROR_SUCCESS
        status::TIMEOUT => 1460,                // ERROR_TIMEOUT
        status::DISK_FULL => 112,               // ERROR_DISK_FULL
        status::SECTION_TOO_BIG => 8,           // ERROR_NOT_ENOUGH_MEMORY
        status::SECTION_PROTECTION => 87,       // ERROR_INVALID_PARAMETER
        status::MAPPED_FILE_SIZE_ZERO => 1006,  // ERROR_FILE_INVALID
        status::NOT_MAPPED_DATA => 487,         // ERROR_INVALID_ADDRESS
        status::USER_MAPPED_FILE => 1224,       // ERROR_USER_MAPPED_FILE
        s if s == 0xC000_00D4u32 as NtStatus => 17,  // STATUS_NOT_SAME_DEVICE
        status::PIPE_NOT_AVAILABLE | status::INSTANCE_NOT_AVAILABLE | status::PIPE_BUSY => 231, // ERROR_PIPE_BUSY
        status::CONNECTION_RESET => 64,         // ERROR_NETNAME_DELETED
        status::CONNECTION_REFUSED => 1225,     // ERROR_CONNECTION_REFUSED
        status::NETWORK_UNREACHABLE => 1231,    // ERROR_NETWORK_UNREACHABLE
        status::INVALID_CONNECTION => 1229,     // ERROR_CONNECTION_INVALID
        status::PIPE_LISTENING => 536,          // ERROR_PIPE_LISTENING
        status::PIPE_CONNECTED => 535,          // ERROR_PIPE_CONNECTED
        status::PIPE_DISCONNECTED => 233,       // ERROR_PIPE_NOT_CONNECTED
        status::PIPE_CLOSING | status::PIPE_EMPTY => 232, // ERROR_NO_DATA
        status::INVALID_PIPE_STATE | status::INVALID_READ_MODE => 230, // ERROR_BAD_PIPE
        status::IO_TIMEOUT => 121,              // ERROR_SEM_TIMEOUT
        status::INSUFFICIENT_RESOURCES => 1450, // ERROR_NO_SYSTEM_RESOURCES
        status::ABANDONED_WAIT_0 => 735,        // ERROR_ABANDONED_WAIT_0
        s if s == 0xC000_0046u32 as NtStatus => 288, // STATUS_MUTANT_NOT_OWNED: ERROR_NOT_OWNER
        s if s == 0xC000_0120u32 as NtStatus => 995, // STATUS_CANCELLED: ERROR_OPERATION_ABORTED
        s if s == 0xC000_0604u32 as NtStatus => 1655, // STATUS_DYNAMIC_CODE_BLOCKED (W^X)
        s if s == 0xC000_005Fu32 as NtStatus => 1312, // STATUS_NO_SUCH_LOGON_SESSION
        s if s == 0xC000_0225u32 as NtStatus => 1168, // STATUS_NOT_FOUND: ERROR_NOT_FOUND
        s if s == 0xC000_00F0u32 as NtStatus => 13,   // STATUS_INVALID_PARAMETER_2 (VEIL_CRED: a blob that doesn't open): ERROR_INVALID_DATA
        status::NO_MORE_FILES => 18,            // ERROR_NO_MORE_FILES
        status::PROCESS_IS_TERMINATING => 5,    // ERROR_ACCESS_DENIED
        status::PARTIAL_COPY => 299,            // ERROR_PARTIAL_COPY
        status::NOT_IMPLEMENTED => 1,           // ERROR_INVALID_FUNCTION
        s if s == 0xC000_0010u32 as NtStatus => 1,   // STATUS_INVALID_DEVICE_REQUEST (a driver refused the IOCTL)
        s if s == 0x8000_0005u32 as NtStatus => 234, // STATUS_BUFFER_OVERFLOW: ERROR_MORE_DATA
        s if s == 0xC000_000Bu32 as NtStatus => 87,  // STATUS_INVALID_CID (no such thread)
        s if s == 0xC000_0098u32 as NtStatus => 1006, // STATUS_FILE_INVALID
        s if s == 0xC000_017Cu32 as NtStatus => 1018, // STATUS_KEY_DELETED
        // Virtual memory: STATUS_CONFLICTING_ADDRESSES, STATUS_NOT_COMMITTED,
        // STATUS_FREE_VM_NOT_AT_BASE, STATUS_MEMORY_NOT_ALLOCATED: ERROR_INVALID_ADDRESS
        s if [0xC000_0018u32, 0xC000_002D, 0xC000_009F, 0xC000_00A0].contains(&(s as u32)) => 487,
        // STATUS_UNABLE_TO_FREE_VM, STATUS_INVALID_PAGE_PROTECTION: ERROR_INVALID_PARAMETER
        s if [0xC000_001Au32, 0xC000_0045].contains(&(s as u32)) => 87,
        s if s == 0xC000_0061u32 as NtStatus => 1314, // STATUS_PRIVILEGE_NOT_HELD
        s if s == 0xC000_004Au32 as NtStatus => 156, // STATUS_SUSPEND_COUNT_EXCEEDED: ERROR_SIGNAL_REFUSED
        s if s == 0xC000_004Bu32 as NtStatus => 5, // STATUS_THREAD_IS_TERMINATING
        s if s == 0xC000_007Cu32 as NtStatus => 1008, // STATUS_NO_TOKEN
        s if s == 0xC000_005Cu32 as NtStatus => 1309, // STATUS_NO_IMPERSONATION_TOKEN
        s if s == 0xC000_00A5u32 as NtStatus => 1346, // STATUS_BAD_IMPERSONATION_LEVEL
        s if s == 0xC000_00A8u32 as NtStatus => 1349, // STATUS_BAD_TOKEN_TYPE
        s if s == 0xC000_0077u32 as NtStatus => 1336, // STATUS_INVALID_ACL
        s if s == 0xC000_0078u32 as NtStatus => 1337, // STATUS_INVALID_SID
        s if s == 0xC000_0079u32 as NtStatus => 1338, // STATUS_INVALID_SECURITY_DESCR
        s if s == 0xC000_00E6u32 as NtStatus => 1360, // STATUS_GENERIC_NOT_MAPPED
        s if s == 0xC000_012Du32 as NtStatus => 1455, // STATUS_COMMITMENT_LIMIT
        status::INVALID_INFO_CLASS => 87,       // ERROR_INVALID_PARAMETER
        status::INVALID_HANDLE => 6,            // ERROR_INVALID_HANDLE
        status::OBJECT_TYPE_MISMATCH => 6,      // ERROR_INVALID_HANDLE
        status::INVALID_PARAMETER => 87,        // ERROR_INVALID_PARAMETER
        status::ACCESS_VIOLATION => 998,        // ERROR_NOACCESS
        status::END_OF_FILE => 38,              // ERROR_HANDLE_EOF
        status::NO_MEMORY => 8,                 // ERROR_NOT_ENOUGH_MEMORY
        status::ELEVATION_REQUIRED => 740,      // ERROR_ELEVATION_REQUIRED
        status::ACCESS_DENIED => 5,             // ERROR_ACCESS_DENIED
        status::BUFFER_TOO_SMALL => 122,        // ERROR_INSUFFICIENT_BUFFER
        status::OBJECT_NAME_INVALID => 123,     // ERROR_INVALID_NAME
        status::OBJECT_NAME_NOT_FOUND => 2,     // ERROR_FILE_NOT_FOUND
        status::OBJECT_NAME_COLLISION => 183,   // ERROR_ALREADY_EXISTS
        status::OBJECT_PATH_NOT_FOUND => 3,     // ERROR_PATH_NOT_FOUND
        status::FILE_IS_A_DIRECTORY => 5,       // ERROR_ACCESS_DENIED
        status::DIRECTORY_NOT_EMPTY => 145,     // ERROR_DIR_NOT_EMPTY
        status::NOT_A_DIRECTORY => 267,         // ERROR_DIRECTORY
        status::DLL_NOT_FOUND => 126,           // ERROR_MOD_NOT_FOUND
        status::PROCEDURE_NOT_FOUND => 127,     // ERROR_PROC_NOT_FOUND
        status::PIPE_BROKEN => 109,             // ERROR_BROKEN_PIPE
        status::INVALID_IMAGE_FORMAT => 193,    // ERROR_BAD_EXE_FORMAT
        status::INVALID_IMAGE_HASH => 577,      // ERROR_INVALID_IMAGE_HASH
        status::INFO_LENGTH_MISMATCH => 24,     // ERROR_BAD_LENGTH
        status::NOT_SUPPORTED => 50,            // ERROR_NOT_SUPPORTED
        status::QUOTA_EXCEEDED => 1816,         // ERROR_NOT_ENOUGH_QUOTA
        status::PROCESS_IS_TERMINATING => 5,    // ERROR_ACCESS_DENIED
        status::SHARING_VIOLATION => 32,        // ERROR_SHARING_VIOLATION
        status::FILE_LOCK_CONFLICT | status::LOCK_NOT_GRANTED => 33, // ERROR_LOCK_VIOLATION
        status::DELETE_PENDING => 5,            // ERROR_ACCESS_DENIED
        status::RANGE_NOT_LOCKED => 158,        // ERROR_NOT_LOCKED
        status::INVALID_LOCK_RANGE => 307,      // ERROR_INVALID_LOCK_RANGE
        status::NOTIFY_ENUM_DIR => 1022,        // ERROR_NOTIFY_ENUM_DIR
        status::PENDING => 997,                 // ERROR_IO_PENDING
        // A Win32 error made a status (NTSTATUS_FROM_WIN32, facility 7) is
        // itself: libuv keeps errors so, and looks for a pipe's end in them.
        s if matches!(s as u32 >> 16, 0xC007 | 0x8007) => s as u32 & 0xFFFF,
        _ => 317,                               // ERROR_MR_MID_NOT_FOUND
    }
}

// -----| heap |-----

use heap::Heap;

#[no_mangle]
pub unsafe extern "system" fn RtlCreateHeap(flags: u32, _base: usize, _reserve: usize, _commit: usize, _lock: usize, _params: usize) -> *mut Heap {
    unsafe { Heap::create(flags) }
}

#[no_mangle]
pub unsafe extern "system" fn RtlDestroyHeap(heap: *mut Heap) -> *mut Heap {
    if !heap.is_null() {
        unsafe { Heap::destroy(heap) };
    }
    core::ptr::null_mut()
}

#[no_mangle]
pub unsafe extern "system" fn RtlAllocateHeap(heap: *mut Heap, flags: u32, size: usize) -> *mut u8 {
    if heap.is_null() {
        return core::ptr::null_mut();
    }
    unsafe { (*heap).alloc(size, flags) }
}

#[no_mangle]
pub unsafe extern "system" fn RtlFreeHeap(heap: *mut Heap, _flags: u32, p: *mut u8) -> u8 {
    if p.is_null() {
        return 1;
    }
    if heap.is_null() {
        return 0;
    }
    let ok = unsafe { (*heap).free(p) };
    if !ok {
        heap_damaged();
    }
    ok as u8
}

#[no_mangle]
pub unsafe extern "system" fn RtlReAllocateHeap(heap: *mut Heap, flags: u32, p: *mut u8, size: usize) -> *mut u8 {
    if heap.is_null() {
        return core::ptr::null_mut();
    }
    if p.is_null() {
        return unsafe { (*heap).alloc(size, flags) };
    }
    unsafe { (*heap).realloc(p, size, flags) }
}

/// Something was freed that isn't a block. A program that asked to (Heap-
/// EnableTerminationOnCorruption, or a policy it was started with) ends.
fn heap_damaged() {
    use nt_abi::mitigation;
    type Query = unsafe extern "system" fn(u64, u32, *mut [u32; 2], u32, *mut u32) -> NtStatus;
    type End = unsafe extern "system" fn(u64, NtStatus) -> NtStatus;
    let (query, end) = unsafe { (core::mem::transmute::<*const (), Query>(NtQueryInformationProcess as *const ()), core::mem::transmute::<*const (), End>(NtTerminateProcess as *const ())) };
    let mut info = [mitigation::HEAP as u32, 0];
    unsafe {
        if query(u64::MAX, mitigation::CLASS, &mut info, 8, core::ptr::null_mut()) == status::SUCCESS && info[1] != 0 {
            end(u64::MAX, 0xC000_0374u32 as NtStatus); // STATUS_HEAP_CORRUPTION
        }
    }
}

/// The size the block at `p` was allocated with, or (SIZE_T)-1.
#[no_mangle]
pub unsafe extern "system" fn RtlSizeHeap(_heap: *mut Heap, _flags: u32, p: *mut u8) -> usize {
    unsafe { Heap::size(p) }.unwrap_or(usize::MAX)
}

#[no_mangle]
pub extern "system" fn RtlValidateHeap(_heap: *mut Heap, _flags: u32, _p: *mut u8) -> u8 {
    1
}

/// The process heap.
pub(crate) fn process_heap() -> *mut Heap {
    unsafe { *((*(teb().add(layout::TEB_PEB) as *const *mut u8)).add(layout::PEB_PROCESS_HEAP) as *const *mut Heap) }
}

/// RtlGetProcessHeaps(count, heaps*): how many heaps the process has, and as
/// many of them as fit.
#[no_mangle]
pub unsafe extern "system" fn RtlGetProcessHeaps(count: u32, heaps: *mut *mut Heap) -> u32 {
    Heap::each(|i, h| {
        if i < count {
            unsafe { *heaps.add(i as usize) = h };
        }
    })
}

/// This thread's TEB.
fn teb() -> *mut u8 {
    let t: *mut u8;
    unsafe { core::arch::asm!("mov {}, gs:[0x30]", out(reg) t, options(nostack, readonly, preserves_flags)) };
    t
}

/// Process attach (ntdll initialises before every other DLL): create the
/// process heap.
#[no_mangle]
pub extern "system" fn DllMain(_module: usize, reason: u32, _reserved: usize) -> i32 {
    if reason == 1 {
        unsafe {
            let peb = *(teb().add(layout::TEB_PEB) as *const *mut u8);
            *(peb.add(layout::PEB_PROCESS_HEAP) as *mut *mut Heap) = Heap::create(0);
            // PEB.FastPebLock: ntdll's own, as on Windows (sec.rs).
            *(peb.add(0x38) as *mut *mut u8) = sec::fast_peb_lock();
            // PEB.LoaderLock, held until the startup routine is done with the
            // DllMains (LdrVeilStartupDone).
            *(peb.add(0x110) as *mut *mut u8) = thread::loader_lock();
            sec::RtlEnterCriticalSection(thread::loader_lock());
        }
    }
    1
}

/// Normally from the MSVC C runtime: marks that floating point is used.
#[no_mangle]
static _fltused: i32 = 0;

#[panic_handler]
fn panic(_: &core::panic::PanicInfo) -> ! {
    loop {}
}
