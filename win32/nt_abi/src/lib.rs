//! The syscall interface between the VEILOS kernel and VEILOS's own
//! `ntdll.dll` (WIN32_DESIGN.md). Both sides build from these numbers and
//! layouts, so they can't drift apart.
//!
//! Calling convention (as NT's): `mov r10, rcx; mov eax, ID; syscall; ret`,
//! arguments 1-4 in r10/rdx/r8/r9, the rest on the caller's stack from
//! `[rsp + 0x28]` at the `syscall`; the NTSTATUS comes back in rax.

#![no_std]

pub mod cursors;
pub mod raw;
pub mod tz;
pub mod kbd;
pub mod raw_input;

/// VEIL_USER_QUERY's questions about the displays (`what`'s low byte). A
/// display's place `n` counts from 0, left to right.
pub mod display_query {
    /// [how many displays, the main one's n].
    pub const COUNT: u32 = 7;
    /// `| n << 8`: [left edge, width << 16 | height].
    pub const DISPLAY: u32 = 8;
    /// `| n << 8`: [top, bottom] of where windows go on it (the main one's
    /// taskbar left out).
    pub const WORK: u32 = 9;
}

/// VEIL_USER_QUERY's questions about the colours and text (`what`'s low
/// byte): a high-contrast theme (Settings, Personalise) gives Windows
/// programs its colours as the system colours, as Windows' contrast themes
/// do, and the text size makes their system fonts bigger.
pub mod colour_query {
    /// [1 while a high-contrast theme is on, else 0; a number that changes
    /// whenever the colours do].
    pub const HIGH_CONTRAST: u32 = 10;
    /// `| index << 8` (COLOR_SCROLLBAR 0 .. COLOR_MENUBAR 30): [1 and the
    /// colour (COLORREF) while a high-contrast theme is on, else 0, 0].
    pub const SYS_COLOR: u32 = 11;
    /// How many system colours there are.
    pub const COUNT: usize = 31;
    /// [the text size in percent (Settings, accessibility: 100 to 200), 0]:
    /// the fonts SystemParametersInfo gives are this much bigger.
    pub const TEXT_SIZE: u32 = 12;
    /// `| what << 8` (`LOOK_*`): [1, how a message box looks, from the theme
    /// and /LOOK.VSH: a colour (COLORREF) or a number of pixels].
    pub const LOOK: u32 = 14;
    pub const LOOK_BACK: u32 = 0;
    pub const LOOK_TEXT: u32 = 1;
    pub const LOOK_BUTTON: u32 = 2;
    pub const LOOK_BUTTON_TEXT: u32 = 3;
    pub const LOOK_BUTTON_EDGE: u32 = 4;
    /// The button Enter presses.
    pub const LOOK_MAIN: u32 = 5;
    pub const LOOK_MAIN_TEXT: u32 = 6;
    /// Pushed: the plain ones, and the main one.
    pub const LOOK_PUSHED: u32 = 7;
    pub const LOOK_MAIN_PUSHED: u32 = 8;
    /// How round a button's corners are.
    pub const LOOK_RADIUS: u32 = 9;
}

/// The network adapter (VEIL_SYSINFO op 7).
pub mod net {
    pub const MAX_DNS: usize = 4;

    /// The one adapter programs see, whichever card is behind it. No address
    /// yet: `address` is 0.0.0.0. The same for the gateway.
    #[repr(C)]
    #[derive(Clone, Copy, Default)]
    pub struct Adapter {
        /// Is there a network card at all?
        pub present: u8,
        /// Is its cable in, or its Wi-Fi joined?
        pub up: u8,
        pub wifi: u8,
        pub dhcp: u8,
        pub mac: [u8; 6],
        pub prefix: u8,
        pub dns_count: u8,
        pub address: [u8; 4],
        pub gateway: [u8; 4],
        pub dns: [[u8; 4]; MAX_DNS],
        pub mtu: u32,
    }
}

/// The clipboard and drag-and-drop between programs (VEIL_CLIP_*, VEIL_DRAG).
///
/// Data goes in Windows clipboard formats, as bytes: a standard format by
/// its number, a registered one by its name (each process numbers those its
/// own way). Only formats that are memory (HGLOBAL) are shared, as between
/// processes on Windows; user32 turns a bitmap into CF_DIB first. The
/// kernel adds formats for what the desktop copies (CF_UNICODETEXT for
/// text, CF_HDROP and "Preferred DropEffect" for files), and reads text and
/// files out of what programs publish, so each side pastes the other's.
pub mod clip {
    /// `source`: the clipboard (else a drag's token).
    pub const CLIPBOARD: u64 = 0;

    /// One format with its data, for VEIL_CLIP_PUBLISH.
    #[repr(C)]
    #[derive(Clone, Copy, Default)]
    pub struct Item {
        /// A standard format (CF_*), or 0 with a name.
        pub format: u32,
        /// The name's length in UTF-16 units (0: standard).
        pub name_len: u32,
        pub name: u64,
        pub data: u64,
        pub len: u64,
    }

    /// The longest registered format name kept.
    pub const NAME_MAX: usize = 128;

    /// One format there is, from VEIL_CLIP_FORMATS.
    #[repr(C)]
    #[derive(Clone, Copy)]
    pub struct Format {
        pub format: u32,
        pub name_len: u32,
        /// Its data's size in bytes.
        pub size: u64,
        pub name: [u16; NAME_MAX],
    }

    impl Default for Format {
        fn default() -> Format {
            Format { format: 0, name_len: 0, size: 0, name: [0; NAME_MAX] }
        }
    }

    /// VEIL_CLIP_READ's question and answer.
    #[repr(C)]
    #[derive(Clone, Copy, Default)]
    pub struct Read {
        pub source: u64,
        pub format: u32,
        pub name_len: u32,
        pub name: u64,
        pub buf: u64,
        pub cap: u64,
        /// Out: the data's size (all of it, however much fitted).
        pub len: u64,
    }

    /// VEIL_DRAG's question and answer.
    #[repr(C)]
    #[derive(Clone, Copy, Default)]
    pub struct Drag {
        pub op: u32,
        /// MK_* keys held (MK_LBUTTON, MK_SHIFT, MK_CONTROL...).
        pub keys: u32,
        /// The drag's token (from VEIL_CLIP_PUBLISH).
        pub token: u64,
        /// Where, on the screen.
        pub x: i32,
        pub y: i32,
        /// DROPEFFECT_* the source allows.
        pub effects: u32,
        /// Out: what is under the point (drag::AT_*).
        pub at: u32,
        /// Out: AT_OWN's top-level window.
        pub hwnd: u64,
        /// Out: a question asked of another program (OVER, DROP; ANSWER
        /// takes it).
        pub question: u32,
        /// Out: the effect (DROPEFFECT_*) the target gave, or the desktop's.
        pub effect: u32,
    }

    pub mod drag {
        /// What is at (x, y) (fills `at`, `hwnd`).
        pub const AT: u32 = 1;
        /// The pointer is at (x, y) with `keys`: another program's window
        /// there is asked (a question), the desktop answers at once.
        pub const OVER: u32 = 2;
        /// Let go at (x, y): the same, dropping.
        pub const DROP: u32 = 3;
        /// The answer to `question`, if given: `effect`; STATUS_PENDING if
        /// not yet.
        pub const ANSWER: u32 = 4;
        /// The pointer left the program it was over (or the drag was
        /// called off there): it's told.
        pub const LEAVE: u32 = 5;
        /// The drag is over: its data is forgotten.
        pub const END: u32 = 6;

        /// Nothing takes a drop there.
        pub const AT_NOTHING: u32 = 0;
        /// A window of this process (`hwnd`): its own drop targets.
        pub const AT_OWN: u32 = 1;
        /// Another program's window.
        pub const AT_PROGRAM: u32 = 2;
        /// The desktop or a File Manager folder: files are copied there.
        pub const AT_DESKTOP: u32 = 3;

        /// The message another program's top-level window is asked with:
        /// wParam the drag's token, lParam `phase | keys << 8 | effects <<
        /// 40`, and MSG's point where. The answer is the effect.
        pub const VEIL_OLEDRAG: u32 = 0x7FFF_0005;
        pub const PHASE_OVER: u64 = 1;
        pub const PHASE_DROP: u64 = 2;
        pub const PHASE_LEAVE: u64 = 3;
    }
}

/// NTSTATUS values used on both sides.
pub type NtStatus = i32;

pub mod status {
    use super::NtStatus;
    pub const SUCCESS: NtStatus = 0;
    pub const TIMEOUT: NtStatus = 0x0000_0102;
    pub const NO_MORE_FILES: NtStatus = 0x8000_0006u32 as i32;
    pub const PARTIAL_COPY: NtStatus = 0x8000_000Du32 as i32;
    pub const NOT_IMPLEMENTED: NtStatus = 0xC000_0002u32 as i32;
    pub const INFO_LENGTH_MISMATCH: NtStatus = 0xC000_0004u32 as i32;
    pub const INVALID_INFO_CLASS: NtStatus = 0xC000_0003u32 as i32;
    pub const ACCESS_VIOLATION: NtStatus = 0xC000_0005u32 as i32;
    pub const INVALID_HANDLE: NtStatus = 0xC000_0008u32 as i32;
    pub const INVALID_PARAMETER: NtStatus = 0xC000_000Du32 as i32;
    pub const END_OF_FILE: NtStatus = 0xC000_0011u32 as i32;
    pub const NO_MEMORY: NtStatus = 0xC000_0017u32 as i32;
    pub const ELEVATION_REQUIRED: NtStatus = 0xC000_042Cu32 as i32;
    pub const ACCESS_DENIED: NtStatus = 0xC000_0022u32 as i32;
    pub const BUFFER_TOO_SMALL: NtStatus = 0xC000_0023u32 as i32;
    pub const NO_MORE_ENTRIES: NtStatus = 0x8000_001Au32 as i32;
    pub const OBJECT_TYPE_MISMATCH: NtStatus = 0xC000_0024u32 as i32;
    pub const OBJECT_NAME_INVALID: NtStatus = 0xC000_0033u32 as i32;
    pub const OBJECT_NAME_NOT_FOUND: NtStatus = 0xC000_0034u32 as i32;
    pub const OBJECT_NAME_COLLISION: NtStatus = 0xC000_0035u32 as i32;
    /// A section would be larger than its file, which it can't make longer.
    pub const SECTION_TOO_BIG: NtStatus = 0xC000_0040u32 as i32;
    /// A view would allow what its section doesn't.
    pub const SECTION_PROTECTION: NtStatus = 0xC000_004Eu32 as i32;
    /// The file has nothing to map.
    pub const MAPPED_FILE_SIZE_ZERO: NtStatus = 0xC000_011Eu32 as i32;
    pub const NOT_MAPPED_DATA: NtStatus = 0xC000_0088u32 as i32;
    /// The file can't be cut short while it's mapped.
    pub const USER_MAPPED_FILE: NtStatus = 0xC000_0243u32 as i32;
    pub const DISK_FULL: NtStatus = 0xC000_007Fu32 as i32;
    pub const OBJECT_PATH_NOT_FOUND: NtStatus = 0xC000_003Au32 as i32;
    pub const FILE_IS_A_DIRECTORY: NtStatus = 0xC000_00BAu32 as i32;
    pub const DIRECTORY_NOT_EMPTY: NtStatus = 0xC000_0101u32 as i32;
    pub const NOT_A_DIRECTORY: NtStatus = 0xC000_0103u32 as i32;
    pub const DLL_NOT_FOUND: NtStatus = 0xC000_0135u32 as i32;
    /// It isn't signed as it has to be (the signature policy).
    pub const INVALID_IMAGE_HASH: NtStatus = 0xC000_0428u32 as i32;
    pub const PROCEDURE_NOT_FOUND: NtStatus = 0xC000_007Au32 as i32;
    pub const PENDING: NtStatus = 0x0000_0103;
    pub const PIPE_BROKEN: NtStatus = 0xC000_014Bu32 as i32;
    pub const ABANDONED_WAIT_0: NtStatus = 0x0000_0080;
    pub const BUFFER_OVERFLOW: NtStatus = 0x8000_0005u32 as i32;
    pub const INVALID_DEVICE_REQUEST: NtStatus = 0xC000_0010u32 as i32;
    pub const INSUFFICIENT_RESOURCES: NtStatus = 0xC000_009Au32 as i32;
    pub const INSTANCE_NOT_AVAILABLE: NtStatus = 0xC000_00ABu32 as i32;
    pub const PIPE_NOT_AVAILABLE: NtStatus = 0xC000_00ACu32 as i32;
    pub const INVALID_PIPE_STATE: NtStatus = 0xC000_00ADu32 as i32;
    pub const CONNECTION_RESET: NtStatus = 0xC000_020Du32 as i32;
    pub const CONNECTION_REFUSED: NtStatus = 0xC000_0236u32 as i32;
    pub const NETWORK_UNREACHABLE: NtStatus = 0xC000_023Cu32 as i32;
    pub const INVALID_CONNECTION: NtStatus = 0xC000_0140u32 as i32;
    pub const PIPE_BUSY: NtStatus = 0xC000_00AEu32 as i32;
    pub const PIPE_DISCONNECTED: NtStatus = 0xC000_00B0u32 as i32;
    pub const PIPE_CLOSING: NtStatus = 0xC000_00B1u32 as i32;
    pub const PIPE_CONNECTED: NtStatus = 0xC000_00B2u32 as i32;
    pub const PIPE_LISTENING: NtStatus = 0xC000_00B3u32 as i32;
    pub const INVALID_READ_MODE: NtStatus = 0xC000_00B4u32 as i32;
    pub const IO_TIMEOUT: NtStatus = 0xC000_00B5u32 as i32;
    pub const PIPE_EMPTY: NtStatus = 0xC000_00D9u32 as i32;
    pub const CANCELLED: NtStatus = 0xC000_0120u32 as i32;
    pub const NOT_FOUND: NtStatus = 0xC000_0225u32 as i32;
    pub const OBJECT_NAME_EXISTS: NtStatus = 0x4000_0000;
    pub const NOT_SUPPORTED: NtStatus = 0xC000_00BBu32 as i32;
    /// A job has as many processes as it may.
    pub const QUOTA_EXCEEDED: NtStatus = 0xC000_0044u32 as i32;
    pub const PROCESS_IS_TERMINATING: NtStatus = 0xC000_010Au32 as i32;
    /// NtIsProcessInJob's answers.
    pub const PROCESS_NOT_IN_JOB: NtStatus = 0x0000_0123;
    pub const PROCESS_IN_JOB: NtStatus = 0x0000_0124;
    /// Another handle's share mode doesn't allow this one, or the other way.
    pub const SHARING_VIOLATION: NtStatus = 0xC000_0043u32 as i32;
    /// Reading or writing what another handle has locked.
    pub const FILE_LOCK_CONFLICT: NtStatus = 0xC000_0054u32 as i32;
    pub const LOCK_NOT_GRANTED: NtStatus = 0xC000_0055u32 as i32;
    pub const DELETE_PENDING: NtStatus = 0xC000_0056u32 as i32;
    pub const RANGE_NOT_LOCKED: NtStatus = 0xC000_007Eu32 as i32;
    pub const INVALID_LOCK_RANGE: NtStatus = 0xC000_01A1u32 as i32;
    /// The watched folder's handle has closed.
    pub const NOTIFY_CLEANUP: NtStatus = 0x0000_010B;
    /// More changed than there was room to say.
    pub const NOTIFY_ENUM_DIR: NtStatus = 0x0000_010C;
    pub const INVALID_IMAGE_FORMAT: NtStatus = 0xC000_007Bu32 as i32;

    /// True for success and informational codes.
    pub const fn is_success(s: NtStatus) -> bool {
        s >= 0
    }
}

/// Syscall numbers. They sit above the loader's unresolved-import stubs
/// (0x0100_0000+). Below those there are none (there used to be).
pub mod sys {
    pub const BASE: u32 = 0x0200_0000;
    pub const NT_TERMINATE_PROCESS: u32 = BASE;
    pub const NT_WRITE_FILE: u32 = BASE + 1;
    pub const NT_CLOSE: u32 = BASE + 2;
    pub const NT_READ_FILE: u32 = BASE + 3;
    pub const NT_DELAY_EXECUTION: u32 = BASE + 4;
    pub const NT_ALLOCATE_VIRTUAL_MEMORY: u32 = BASE + 5;
    pub const NT_FREE_VIRTUAL_MEMORY: u32 = BASE + 6;
    pub const NT_PROTECT_VIRTUAL_MEMORY: u32 = BASE + 7;
    pub const NT_QUERY_VIRTUAL_MEMORY: u32 = BASE + 8;
    pub const NT_CREATE_FILE: u32 = BASE + 9;
    pub const NT_QUERY_INFORMATION_FILE: u32 = BASE + 10;
    pub const NT_SET_INFORMATION_FILE: u32 = BASE + 11;
    pub const NT_QUERY_DIRECTORY_FILE: u32 = BASE + 12;
    pub const NT_QUERY_ATTRIBUTES_FILE: u32 = BASE + 13;
    pub const NT_DELETE_FILE: u32 = BASE + 14;
    pub const NT_FLUSH_BUFFERS_FILE: u32 = BASE + 15;
    pub const NT_CREATE_EVENT: u32 = BASE + 16;
    pub const NT_SET_EVENT: u32 = BASE + 17;
    pub const NT_RESET_EVENT: u32 = BASE + 18;
    pub const NT_WAIT_FOR_SINGLE_OBJECT: u32 = BASE + 19;
    pub const NT_YIELD_EXECUTION: u32 = BASE + 20;
    /// VEILOS-specific: load a DLL into the calling process
    /// (name: *const u16, name_chars, base_out: *mut u64,
    ///  inits: *mut InitCall, inits_capacity, inits_count_out: *mut u32,
    ///  where to look (`dll_dirs`), a section of the file as an image or 0).
    /// The caller runs the returned init calls (TLS callbacks, DllMain).
    pub const VEIL_LOAD_DLL: u32 = BASE + 21;
    /// VEILOS-specific: an export of a loaded module, following forwarders
    /// and falling back to the kernel's built-ins
    /// (module_base, name: *const u8 or an ordinal below 0x10000, address_out: *mut u64).
    pub const VEIL_GET_PROC_ADDRESS: u32 = BASE + 22;
    pub const NT_TERMINATE_THREAD: u32 = BASE + 23;
    /// NtWaitForMultipleObjects(count, handles*, wait_type (0 all, 1 any),
    /// alertable, timeout*).
    pub const NT_WAIT_FOR_MULTIPLE_OBJECTS: u32 = BASE + 24;
    /// NtQueryInformationProcess(handle, class (0: basic), info*, length, return_length*).
    pub const NT_QUERY_INFORMATION_PROCESS: u32 = BASE + 25;
    /// NtQueryInformationThread(handle, class (0: basic), info*, length, return_length*).
    pub const NT_QUERY_INFORMATION_THREAD: u32 = BASE + 26;
    /// NtResumeThread(handle, previous_count*).
    pub const NT_RESUME_THREAD: u32 = BASE + 27;
    /// NtDuplicateObject(source_process, source_handle, target_process,
    /// target_handle*, access, attributes, options).
    pub const NT_DUPLICATE_OBJECT: u32 = BASE + 28;
    /// VEILOS-specific: start a thread in this process at ntdll's
    /// RtlUserThreadStart(start, parameter)
    /// (start, parameter, flags (CREATE_SUSPENDED), result: *mut ThreadResult).
    pub const VEIL_CREATE_THREAD: u32 = BASE + 29;
    /// VEILOS-specific: start a program (params: *const ProcessParams,
    /// result: *mut ProcessResult).
    pub const VEIL_CREATE_PROCESS: u32 = BASE + 30;
    /// VEILOS-specific: an anonymous pipe (read_out*, write_out*, buffer_size).
    pub const VEIL_CREATE_PIPE: u32 = BASE + 31;
    /// NtQueryVolumeInformationFile(handle, iosb*, info*, length, class
    /// (4: FileFsDeviceInformation)).
    pub const NT_QUERY_VOLUME_INFORMATION_FILE: u32 = BASE + 32;
    /// VEILOS-specific: OutputDebugString's text to the kernel log (text: *const u8, length).
    pub const VEIL_DEBUG_PRINT: u32 = BASE + 33;
    /// NtSetInformationObject(handle, class (4: ObjectHandleFlagInformation), info*, length).
    pub const NT_SET_INFORMATION_OBJECT: u32 = BASE + 34;
    /// NtQueryObject(handle, class (4: ObjectHandleFlagInformation), info*, length, return_length*).
    pub const NT_QUERY_OBJECT: u32 = BASE + 35;
    // -----| windows (user32, G1) |-----
    /// VEIL_USER_CREATE_WINDOW(params: *const WindowParams, hwnd_out: *mut u64).
    pub const VEIL_USER_CREATE_WINDOW: u32 = BASE + 36;
    /// VEIL_USER_DESTROY_WINDOW(hwnd).
    pub const VEIL_USER_DESTROY_WINDOW: u32 = BASE + 37;
    /// VEIL_USER_SHOW_WINDOW(hwnd, show: 0 hide, 1 show, 2 minimize, 3 maximize,
    /// 4 show without focus, 5 back to its own size and place). Shown again
    /// (1, 4), a window that was maximized still is. 6: a hidden one is
    /// maximized from now, and stays hidden.
    pub const VEIL_USER_SHOW_WINDOW: u32 = BASE + 38;
    /// VEIL_USER_SET_TEXT(hwnd, title: *const u16).
    pub const VEIL_USER_SET_TEXT: u32 = BASE + 39;
    /// VEIL_USER_SET_POS(hwnd, place: *const WindowPlace, flags: 1 move,
    /// 2 size; 4: only its own place, which a maximized one goes back to).
    pub const VEIL_USER_SET_POS: u32 = BASE + 40;
    /// VEIL_USER_GET_POS(hwnd, place_out: *mut WindowPlace): client origin (screen) and size.
    pub const VEIL_USER_GET_POS: u32 = BASE + 41;
    /// VEIL_USER_PRESENT(hwnd, pixels: *const u32, stride_pixels, rect: *const [i32; 4] x, y, w, h).
    pub const VEIL_USER_PRESENT: u32 = BASE + 42;
    /// VEIL_USER_POST(hwnd, message, wparam, lparam, thread_id (when hwnd is 0)).
    pub const VEIL_USER_POST: u32 = BASE + 43;
    /// VEIL_USER_GET_MESSAGE(msg_out: *mut Msg, timeout_ms (u32::MAX: forever),
    /// flags (1 remove, 2 no timers), hwnd filter, min, max).
    pub const VEIL_USER_GET_MESSAGE: u32 = BASE + 44;
    /// VEIL_USER_TIMER(hwnd, id, interval_ms (0: kill)).
    pub const VEIL_USER_TIMER: u32 = BASE + 45;
    /// VEIL_USER_QUERY(what: 0 screen size, 1 cursor position, 2 | vk << 8 key
    /// state [down, toggled], 3-6 the keyboard layout (kbd::query), 7-9 the
    /// displays (display_query), 10-12 and 14 the colours, text size and look (colour_query), out:
    /// *mut [i32; 2]).
    pub const VEIL_USER_QUERY: u32 = BASE + 46;
    /// NtCreateSemaphore(handle_out*, access, attributes*, initial, maximum).
    pub const NT_CREATE_SEMAPHORE: u32 = BASE + 47;
    /// NtReleaseSemaphore(handle, count, previous*).
    pub const NT_RELEASE_SEMAPHORE: u32 = BASE + 48;
    /// VEIL_CLIP_SET(text: *const u16, chars): the clipboard's text.
    pub const VEIL_CLIP_SET: u32 = BASE + 49;
    /// VEIL_CLIP_GET(buf: *mut u16, cap, chars_out*, sequence_out*): the
    /// clipboard's latest text (buf null: just its length and sequence).
    pub const VEIL_CLIP_GET: u32 = BASE + 50;
    /// VEIL_REG(call: *mut reg::RegCall): the registry; returns a Win32 error.
    pub const VEIL_REG: u32 = BASE + 51;
    // (52 and 53 were for views of files, which are sections' now.)
    /// VEIL_NAME_OBJECT(handle, name*, kind, SECURITY_DESCRIPTOR* or 0). Kinds: 1 event, 2 mutex, 3 semaphore.
    pub const VEIL_NAME_OBJECT: u32 = BASE + 54;
    /// VEIL_OPEN_NAMED(name*, kind, out*, access).
    pub const VEIL_OPEN_NAMED: u32 = BASE + 55;
    /// VEIL_WAIT_ADDRESS(addr, compare*, size, ms).
    pub const VEIL_WAIT_ADDRESS: u32 = BASE + 56;
    /// VEIL_WAKE_ADDRESS(addr).
    pub const VEIL_WAKE_ADDRESS: u32 = BASE + 57;
    /// VEIL_PIPE(op, a, b, c): named pipes (src/nt/pipe.rs).
    pub const VEIL_PIPE: u32 = BASE + 58;
    /// VEIL_MUTEX(op, a, b): create (owned, out*) or release (handle).
    pub const VEIL_MUTEX: u32 = BASE + 59;
    /// VEIL_SYSINFO(op, out*, size). Op 0: random bytes. Op 1: [total, free] memory.
    /// Op 5: a SYSTEM_POWER_STATUS. Op 6: the account the program runs as,
    /// "name\0home folder\0" in UTF-16 (the folder as C:\...), if that fits.
    /// Op 7: the network adapter (net::Adapter).
    pub const VEIL_SYSINFO: u32 = BASE + 60;
    /// NtOpenProcess(handle*, access, attributes*, client_id*).
    pub const NT_OPEN_PROCESS: u32 = BASE + 61;
    /// VEIL_SOCKET(op, a, b, c, [d, e]): Winsock's sockets (src/nt/socket.rs).
    pub const VEIL_SOCKET: u32 = BASE + 62;
    /// VEIL_CONSOLE(op, handle, a, b, [c, d]): the console calls (src/nt/console_calls.rs).
    pub const VEIL_CONSOLE: u32 = BASE + 63;
    /// NtReadVirtualMemory(process, address, buffer*, size, read*).
    pub const NT_READ_VIRTUAL_MEMORY: u32 = BASE + 64;
    /// NtWriteVirtualMemory(process, address, buffer*, size, written*).
    pub const NT_WRITE_VIRTUAL_MEMORY: u32 = BASE + 65;
    /// NtCreateSection(out*, access, attrs*, max_size*, protect, alloc_attrs, file).
    pub const NT_CREATE_SECTION: u32 = BASE + 66;
    /// NtMapViewOfSection(section, process, base*, zero_bits, commit, offset*, view_size*, inherit, alloc_type, protect).
    pub const NT_MAP_VIEW_OF_SECTION: u32 = BASE + 67;
    /// NtUnmapViewOfSection(process, base).
    pub const NT_UNMAP_VIEW_OF_SECTION: u32 = BASE + 68;
    /// NtCreateMutant(out*, access, attrs*, initially_owned).
    pub const NT_CREATE_MUTANT: u32 = BASE + 69;
    /// NtCreateDirectoryObject(out*, access, attrs*).
    pub const NT_CREATE_DIRECTORY_OBJECT: u32 = BASE + 70;
    /// NtOpen{Event,Mutant,Semaphore,Section,DirectoryObject}(out*, access, attrs*).
    pub const NT_OPEN_EVENT: u32 = BASE + 71;
    pub const NT_OPEN_MUTANT: u32 = BASE + 72;
    pub const NT_OPEN_SEMAPHORE: u32 = BASE + 73;
    pub const NT_OPEN_SECTION: u32 = BASE + 74;
    pub const NT_OPEN_DIRECTORY_OBJECT: u32 = BASE + 75;
    /// NtQuery{Event,Semaphore}(h, class, info*, length, ret*).
    pub const NT_QUERY_EVENT: u32 = BASE + 76;
    pub const NT_QUERY_SEMAPHORE: u32 = BASE + 77;
    /// NtCreateTimer(out*, access, attrs*, type).
    pub const NT_CREATE_TIMER: u32 = BASE + 78;
    /// NtSetTimer(h, due*, apc, context, resume, period, previous*).
    pub const NT_SET_TIMER: u32 = BASE + 79;
    /// NtCancelTimer(h, current*).
    pub const NT_CANCEL_TIMER: u32 = BASE + 80;
    /// NtQueryTimer(h, class, info*, length, ret*).
    pub const NT_QUERY_TIMER: u32 = BASE + 81;
    /// NtCreateSymbolicLinkObject(out*, access, attrs*, target*).
    pub const NT_CREATE_SYMBOLIC_LINK_OBJECT: u32 = BASE + 82;
    /// NtOpenSymbolicLinkObject(out*, access, attrs*).
    pub const NT_OPEN_SYMBOLIC_LINK_OBJECT: u32 = BASE + 83;
    /// NtQuerySymbolicLinkObject(link, target*, length*).
    pub const NT_QUERY_SYMBOLIC_LINK_OBJECT: u32 = BASE + 84;
    /// NtAllocateVirtualMemoryEx(process, base*, size*, type, protect, params*, count).
    pub const NT_ALLOCATE_VIRTUAL_MEMORY_EX: u32 = BASE + 85;
    /// One past the last number in use.
    /// NtQueryDirectoryObject(dir, buffer*, length, single, restart, context*, returned*).
    pub const NT_QUERY_DIRECTORY_OBJECT: u32 = BASE + 86;
    /// VEIL_GPU3D(op, a, b, c): the 3D rasterizer (src/gfx/raster3d.rs). Ops:
    /// 0 create a target with colour, depth and stencil (width, height,
    /// handle out*), 1 clear (target, ClearArgs*, depth target), 2 draw
    /// (target, DrawArgs*, depth target), 3 read pixels (target,
    /// ReadArgs*), 4 create (0, TexArgs*, handle out*) or replace (texture,
    /// TexArgs*) a texture, 5 write pixels straight in (target,
    /// PixelArgs*), 6 read depth or stencil (target, PixelArgs*), 7 create a
    /// pixel shader (0, PsArgs*, handle out*). A depth
    /// target (0: the target's own) lends its depth and stencil buffers.
    pub const VEIL_GPU3D: u32 = BASE + 87;
    /// VEIL_SOUND(op, a, b, c): sound streams (src/nt/sound.rs). Ops: 0 open
    /// (rate, frames of room << 32 | bits << 8 | channels, handle out*), 1 write (stream,
    /// SoundWrite*), 2 info (stream, SoundInfo* out), 3 control (stream,
    /// 0 pause / 1 resume / 2 flush / 3 volume / 4 rate, value), 4 device
    /// (SoundDevice* out), 5 event (stream, event, frames between signals), 6
    /// heard (stream, u64* out: bytes played). STATUS_DEVICE_DOES_NOT_EXIST with no sound device.
    pub const VEIL_SOUND: u32 = BASE + 88;
    /// VEIL_CRED(op, a, b, c): the signed-in user's saved credentials and
    /// DPAPI (src/security/credentials.rs). Ops: 0 seal, 1 open (ProtectArgs*), 2
    /// write (CredKey*, record, length), 3 read (CredKey*, CredOut*), 4
    /// delete (CredKey*), 5 list (CredOut*). STATUS_NO_SUCH_LOGON_SESSION
    /// with nobody signed in.
    pub const VEIL_CRED: u32 = BASE + 89;
    /// NtDeviceIoControlFile(file, event, apc, apc_context, iosb*, code,
    /// in*, in_length, out*, out_length): an IRP_MJ_DEVICE_CONTROL to the
    /// Windows driver behind a device handle (src/nt/ntos/io.rs).
    pub const NT_DEVICE_IO_CONTROL_FILE: u32 = BASE + 90;
    /// VEIL_USER_REPLY(token, result): what a window procedure returned for
    /// a message the kernel asked a question with (WM_QUERYENDSESSION,
    /// WM_ENDSESSION). The kernel marks such a message with a token in
    /// MSG's `private` field; DispatchMessage reports the result with it.
    pub const VEIL_USER_REPLY: u32 = BASE + 91;
    /// VEIL_USER_DROP(token, buf: *mut u16, cap, chars_out*): the files of a
    /// drop on one of this process's windows (the desktop posts the token
    /// with its private VEIL_DROP message), as paths each ended by a NUL and
    /// then one more NUL. buf null: just the length, in UTF-16 units; given
    /// a buffer, the drop is copied and forgotten.
    pub const VEIL_USER_DROP: u32 = BASE + 92;
    /// VEIL_CLIP_PUBLISH(items: *const clip::Item, count, to, token_out*):
    /// data in Windows clipboard formats, for everyone. `to` 0: the
    /// clipboard (a new entry, as a copy); 1: a drag this process starts
    /// (DoDragDrop), whose token is written to `token_out`.
    pub const VEIL_CLIP_PUBLISH: u32 = BASE + 93;
    /// VEIL_CLIP_FORMATS(source, out: *mut clip::Format, cap, n_out*): the
    /// formats of `source` (clip::CLIPBOARD, or a drag's token), as many as
    /// fit; `n_out` gets how many there are.
    pub const VEIL_CLIP_FORMATS: u32 = BASE + 94;
    /// VEIL_CLIP_READ(req: *mut clip::Read): one format's data.
    pub const VEIL_CLIP_READ: u32 = BASE + 95;
    /// VEIL_DRAG(req: *mut clip::Drag): a drag between programs and the
    /// desktop (DoDragDrop), step by step (clip::drag).
    pub const VEIL_DRAG: u32 = BASE + 96;
    /// VEIL_D3DKMT(op, args*): gdi32's D3DKMT* calls, `args` being the
    /// Windows structure of that call, layout unchanged (src/nt/dxgk/kmt.rs).
    /// Ops: `kmt::*`.
    pub const VEIL_D3DKMT: u32 = BASE + 97;
    /// VEIL_USER_SECURE(hwnd, on): a password edit in top-level window
    /// `hwnd` (the caller's own) has the keyboard focus (on 1) or lost it
    /// (on 0). While that window is the desktop's focused one, the kernel
    /// keeps the keys from other programs (security/secure_input.rs).
    pub const VEIL_USER_SECURE: u32 = BASE + 98;
    /// VEIL_WINSTA(op, a, b, c, d, e): window stations and desktops
    /// (src/nt/winsta.rs). Ops: `winsta::*`; returns a Win32 error.
    pub const VEIL_WINSTA: u32 = BASE + 99;
    /// NtOpenThread(handle*, access, attributes*, client_id*).
    pub const NT_OPEN_THREAD: u32 = BASE + 100;
    /// NtQuerySection(section, class, info*, length, return_length*).
    pub const NT_QUERY_SECTION: u32 = BASE + 101;
    /// VEIL_PROCESS_INFO(op, handle, out*, size, arg): what's asked about a
    /// process or thread with no NtQuery class of its own here. Ops: `pinfo::*`.
    pub const VEIL_PROCESS_INFO: u32 = BASE + 102;
    /// NtCreateIoCompletion(handle*, access, attributes*, threads).
    pub const NT_CREATE_IO_COMPLETION: u32 = BASE + 103;
    /// NtSetIoCompletion(port, key, context, status, information).
    pub const NT_SET_IO_COMPLETION: u32 = BASE + 104;
    /// NtRemoveIoCompletionEx(port, entries*, count, removed*, timeout*,
    /// alertable). Alertable waits are kernel32's (APCs are kept there).
    pub const NT_REMOVE_IO_COMPLETION_EX: u32 = BASE + 105;
    /// NtCancelIoFile(file, iosb*): the calling thread's requests.
    pub const NT_CANCEL_IO_FILE: u32 = BASE + 106;
    /// NtCancelIoFileEx(file, request iosb* (0: all), iosb*).
    pub const NT_CANCEL_IO_FILE_EX: u32 = BASE + 107;
    /// NtCancelSynchronousIoFile(thread, request iosb*, iosb*).
    pub const NT_CANCEL_SYNCHRONOUS_IO_FILE: u32 = BASE + 108;
    /// NtFsControlFile(file, event, apc, apc_context, iosb*, code, in*,
    /// in_length, out*, out_length).
    pub const NT_FS_CONTROL_FILE: u32 = BASE + 109;
    /// VEIL_IO_DONE(file, event, context, status, information): an operation
    /// a DLL did itself (a socket's, a file lock's) has finished before
    /// returning: the event is set and the file's completion port told, as
    /// for one the kernel did.
    pub const VEIL_IO_DONE: u32 = BASE + 110;
    /// NtOpenProcessToken(process, access, out*) (the kernel's
    /// security/token.rs, with the rest of the token calls below).
    pub const NT_OPEN_PROCESS_TOKEN: u32 = BASE + 111;
    /// NtCompareObjects(first, second): SUCCESS or NOT_SAME_OBJECT.
    pub const NT_COMPARE_OBJECTS: u32 = BASE + 112;
    /// NtFlushVirtualMemory(process, base*, size*, iosb*): what a view changed
    /// goes to its file.
    pub const NT_FLUSH_VIRTUAL_MEMORY: u32 = BASE + 113;
    /// VEIL_USER_LOOK(hwnd, look: *const WindowLook): what the desktop and
    /// other programs should know of the caller's window.
    pub const VEIL_USER_LOOK: u32 = BASE + 114;
    /// VEIL_USER_INFO(hwnd, info: *mut WindowInfo): of any top-level window.
    pub const VEIL_USER_INFO: u32 = BASE + 115;
    /// VEIL_USER_SURFACE(hwnd, surface: *const SurfaceRef): the section the
    /// caller's window's pixels are in.
    pub const VEIL_USER_SURFACE: u32 = BASE + 116;
    /// VEIL_USER_OPEN_SURFACE(hwnd, surface: *mut SurfaceRef): a handle to
    /// it, for the window's program and those it started. `serial` going in
    /// is the one already had (0: none): if it's still that, no handle.
    pub const VEIL_USER_OPEN_SURFACE: u32 = BASE + 117;
    /// VEIL_USER_DRAG(hwnd, hit): the desktop moves (HTCAPTION) or resizes
    /// (HTLEFT to HTBOTTOMRIGHT) the caller's window with the pointer until
    /// the button is let go. 0: is it still? (PENDING, or not SUCCESS.)
    pub const VEIL_USER_DRAG: u32 = BASE + 118;
    /// VEIL_USER_LAYER(hwnd, LAYER_* flags, alpha, colour key pixel): how the
    /// caller's window is blended with what's under it.
    pub const VEIL_USER_LAYER: u32 = BASE + 119;
    /// VEIL_USER_SHAPE(hwnd, rects: *const [i32; 4], count): the parts of the
    /// caller's window's pixels that show and take the mouse (null: all).
    pub const VEIL_USER_SHAPE: u32 = BASE + 120;
    /// VEIL_USER_AT(x, y, hwnd: *mut u64): the program window on top there on
    /// the screen; 0 if none is, or something of the desktop's.
    pub const VEIL_USER_AT: u32 = BASE + 121;
    /// VEIL_USER_CURSOR(id, image: *const cursors::CursorImage): the pointer
    /// over the calling thread's windows: a standard one, `image` if that's
    /// given, or none (0).
    pub const VEIL_USER_CURSOR: u32 = BASE + 122;
    /// VEIL_USER_MOUSE(what, at: *const [i32; 4]): 0 puts the pointer at
    /// at[0], at[1]; 1 keeps it inside the rectangle (null: anywhere): both
    /// for the program in front only. 2 says where it's kept.
    pub const VEIL_USER_MOUSE: u32 = BASE + 123;
    /// VEIL_USER_RAW(device: raw::MOUSE or KEYBOARD, how: raw::OFF, IN_FRONT
    /// or ALWAYS, hwnd): WM_INPUT for the calling process, to `hwnd`, or (0)
    /// to its window in front.
    pub const VEIL_USER_RAW: u32 = BASE + 124;
    /// VEIL_USER_WAIT(count, handles, all, timeout_ms): sleep until one of the
    /// objects (or all of them) is signalled, as NtWaitForMultipleObjects
    /// has it, or there's something in the thread's message queue (count).
    pub const VEIL_USER_WAIT: u32 = BASE + 125;
    /// NtLockFile, NtUnlockFile, NtNotifyChangeDirectoryFile, as on NT.
    pub const NT_LOCK_FILE: u32 = BASE + 126;
    pub const NT_UNLOCK_FILE: u32 = BASE + 127;
    pub const NT_NOTIFY_CHANGE_DIRECTORY_FILE: u32 = BASE + 128;
    /// Job objects, as on NT.
    pub const NT_CREATE_JOB_OBJECT: u32 = BASE + 129;
    pub const NT_OPEN_JOB_OBJECT: u32 = BASE + 130;
    pub const NT_ASSIGN_PROCESS_TO_JOB_OBJECT: u32 = BASE + 131;
    pub const NT_SET_INFORMATION_JOB_OBJECT: u32 = BASE + 132;
    pub const NT_QUERY_INFORMATION_JOB_OBJECT: u32 = BASE + 133;
    pub const NT_TERMINATE_JOB_OBJECT: u32 = BASE + 134;
    pub const NT_IS_PROCESS_IN_JOB: u32 = BASE + 135;
    /// NtSetInformationThread(handle, class (priority::THREAD_*), info*, length).
    pub const NT_SET_INFORMATION_THREAD: u32 = BASE + 136;
    /// NtSetInformationProcess(handle, priority::PROCESS_PRIORITY_CLASS, info*, length).
    pub const NT_SET_INFORMATION_PROCESS: u32 = BASE + 137;
    /// VEIL_USER_SENT(op, a, b, c, [d]): messages between programs' windows
    /// (`sent`).
    pub const VEIL_USER_SENT: u32 = BASE + 138;
    /// NtOpenProcessTokenEx(process, access, attributes, out*).
    pub const NT_OPEN_PROCESS_TOKEN_EX: u32 = BASE + 139;
    /// NtOpenThreadToken(thread, access, as_self, out*).
    pub const NT_OPEN_THREAD_TOKEN: u32 = BASE + 140;
    /// NtOpenThreadTokenEx(thread, access, as_self, attributes, out*).
    pub const NT_OPEN_THREAD_TOKEN_EX: u32 = BASE + 141;
    /// NtDuplicateToken(token, access, attributes*, effective_only, type, out*).
    pub const NT_DUPLICATE_TOKEN: u32 = BASE + 142;
    /// NtFilterToken(token, flags, disable*, delete*, restrict*, out*).
    pub const NT_FILTER_TOKEN: u32 = BASE + 143;
    /// NtQueryInformationToken(token, class, out*, length, needed*).
    pub const NT_QUERY_INFORMATION_TOKEN: u32 = BASE + 144;
    /// NtSetInformationToken(token, class, info*, length).
    pub const NT_SET_INFORMATION_TOKEN: u32 = BASE + 145;
    /// NtAccessCheck(descriptor*, token, wanted, mapping*, privileges*,
    /// length*, granted*, answer*).
    pub const NT_ACCESS_CHECK: u32 = BASE + 146;
    /// NtSuspendThread(thread, previous count*) (the kernel's nt/suspend.rs,
    /// with the four after it).
    pub const NT_SUSPEND_THREAD: u32 = BASE + 147;
    /// NtGetContextThread(thread, context*).
    pub const NT_GET_CONTEXT_THREAD: u32 = BASE + 148;
    /// NtSetContextThread(thread, context*).
    pub const NT_SET_CONTEXT_THREAD: u32 = BASE + 149;
    /// NtSuspendProcess(process).
    pub const NT_SUSPEND_PROCESS: u32 = BASE + 150;
    /// NtResumeProcess(process).
    pub const NT_RESUME_PROCESS: u32 = BASE + 151;
    /// NtOpenFile(out*, access, attributes*, iosb*, share, options).
    pub const NT_OPEN_FILE: u32 = BASE + 152;
    /// NtQueryFullAttributesFile(attributes*, FILE_NETWORK_OPEN_INFORMATION*).
    pub const NT_QUERY_FULL_ATTRIBUTES_FILE: u32 = BASE + 153;
    /// NtCreateLowBoxToken(out*, token, access, attributes*, package_sid,
    /// capability_count, capabilities*, handle_count, handles*).
    pub const NT_CREATE_LOW_BOX_TOKEN: u32 = BASE + 154;
    /// NtQuerySecurityObject(file or token, information, descriptor*, length, needed*).
    pub const NT_QUERY_SECURITY_OBJECT: u32 = BASE + 155;
    /// NtSetSecurityObject(file or token, information, descriptor*).
    pub const NT_SET_SECURITY_OBJECT: u32 = BASE + 156;
    /// NtMapViewOfSectionEx(section, process, base*, offset*, view_size*,
    /// alloc_type, protect, params*, count).
    pub const NT_MAP_VIEW_OF_SECTION_EX: u32 = BASE + 157;
    /// NtUnmapViewOfSectionEx(process, base, flags).
    pub const NT_UNMAP_VIEW_OF_SECTION_EX: u32 = BASE + 158;
    /// VEIL_FILE_PICKER(op, dialog, arg*): Open, Save As and Select Folder
    /// shown as the File Manager (`picker`).
    pub const VEIL_FILE_PICKER: u32 = BASE + 159;
    /// VEIL_AT_RESTART(from: attributes*, to: attributes* or 0, replace): when
    /// the PC next starts, move the file (or delete it, or an empty folder).
    pub const VEIL_AT_RESTART: u32 = BASE + 160;
    /// VEIL_TERMINAL(op, a, b, c): /SYSTEM/cmd.exe and the Terminal
    /// (`terminal`).
    pub const VEIL_TERMINAL: u32 = BASE + 161;
    /// NtSetThreadExecutionState(new, previous*): `awake`.
    pub const NT_SET_THREAD_EXECUTION_STATE: u32 = BASE + 162;
    /// VEIL_POWER_REQUEST(op, a, b): PowerCreateRequest and what's done with
    /// one (`awake`).
    pub const VEIL_POWER_REQUEST: u32 = BASE + 163;
    pub const END: u32 = BASE + 164;
}

/// How a program holds off the idle lock and sleep, as a film does.
pub mod awake {
    // NtSetThreadExecutionState's bits (EXECUTION_STATE).
    pub const SYSTEM: u32 = 1;
    pub const DISPLAY: u32 = 2;
    pub const USER: u32 = 4;
    pub const AWAY_MODE: u32 = 0x40;
    pub const CONTINUOUS: u32 = 0x8000_0000;

    // VEIL_POWER_REQUEST's `op`.
    /// a: the reason (UTF-16, ends with a 0) or 0; b: its handle*.
    pub const CREATE: u64 = 0;
    /// a: the handle; b: the kind. Each SET takes a CLEAR of its own.
    pub const SET: u64 = 1;
    pub const CLEAR: u64 = 2;

    // The kinds (POWER_REQUEST_TYPE).
    pub const KIND_DISPLAY: u32 = 0;
    pub const KIND_SYSTEM: u32 = 1;
    pub const KIND_AWAY_MODE: u32 = 2;
    pub const KIND_EXECUTION: u32 = 3;
    pub const KINDS: usize = 4;
}

/// VEIL_TERMINAL: VEILOS's commands for cmd.exe, and what a line the Terminal
/// had it run leaves behind.
pub mod terminal {
    /// a: the command (UTF-16, ends with a NUL); b: room for what it says
    /// (UTF-8); c: u64*, the room's size, then how much was written.
    /// OBJECT_NAME_NOT_FOUND: there's no such command; ACCESS_DENIED: it's
    /// one only the user gives, in the Terminal's own window.
    pub const RUN: u64 = 0;
    /// a: u32*, the errorlevel the line before left. SUCCESS if the caller
    /// runs one line of the Terminal's.
    pub const LINE: u64 = 1;
    /// That line is over. a: the folder it's in now (UTF-16, ends with a
    /// NUL); b: the environment block, or 0 if it's as it was.
    pub const LEFT: u64 = 2;
}

/// VEIL_FILE_PICKER: a comdlg32 dialog shown as a File Manager window, its
/// face. `dialog` is a window of the caller's.
pub mod picker {
    /// arg: State*. What the face shows. The first one makes it and takes the
    /// dialog off the screen (NOT_SUPPORTED: it can't, the dialog stays).
    pub const SET: u64 = 0;
    /// arg: Action*. What the user did next (NO_MORE_ENTRIES: nothing).
    pub const TAKE: u64 = 1;
    /// arg: 1 while the dialog asks something in a window of its own, else 0.
    pub const BUSY: u64 = 2;

    /// Posted to the dialog when there's something to TAKE.
    pub const MESSAGE: u32 = 0x0400 + 0x5056;

    pub const FOLDERS: u32 = 1;
    pub const MULTI: u32 = 2;
    pub const SAVE: u32 = 4;

    /// Strings end with a NUL. `filters` is `filter_count` pairs of them: what
    /// a filter is called, and its patterns; `filter` counts from 0.
    #[repr(C)]
    #[derive(Clone, Copy)]
    pub struct State {
        pub size: u32,
        pub flags: u32,
        /// The last Action the dialog has taken (0: none).
        pub seq: u32,
        pub filter: u32,
        pub filter_count: u32,
        pub reserved: u32,
        pub title: *const u16,
        pub ok: *const u16,
        pub label: *const u16,
        pub folder: *const u16,
        pub name: *const u16,
        pub filters: *const u16,
    }

    /// `chars`: in, the room at `text`; out, how much of it was used, or is
    /// needed (BUFFER_TOO_SMALL).
    #[repr(C)]
    #[derive(Clone, Copy)]
    pub struct Action {
        pub kind: u32,
        pub seq: u32,
        pub index: u32,
        pub chars: u32,
        pub text: *mut u16,
    }

    /// The folder `text` was gone into.
    pub const FOLDER: u32 = 1;
    /// The filter `index` was chosen.
    pub const TYPE: u32 = 2;
    /// `"one" "two"` were selected (their names are in the name box now).
    pub const SELECT: u32 = 3;
    /// The name box has `text` in it.
    pub const NAME: u32 = 4;
    /// The button that opens or saves, with `text` in the name box.
    pub const OK: u32 = 5;
    pub const CANCEL: u32 = 6;
}

/// VEIL_USER_SENT's ops: SendMessage to another process's window, and the
/// message-only windows others can find. Names are NUL-terminated UTF-16.
pub mod sent {
    /// (hwnd or 0, class*, title*, out: *mut u64): a new message-only window
    /// of the calling thread's (its handle), or the new title of one.
    pub const NAME: u64 = 1;
    /// (hwnd): it's destroyed.
    pub const GONE: u64 = 2;
    /// (after or 0, class* or 0, title* or 0, out: *mut u64): another
    /// process's message-only window.
    pub const FIND: u64 = 3;
    /// (hwnd, out: *mut [u32; 3]): its process, its thread, and whether the
    /// program isn't responding.
    pub const OWNER: u64 = 4;
    /// (hwnd, message: *const Sent, token: *mut u64 or 0 for no answer).
    pub const ASK: u64 = 5;
    /// (token, message: *mut Sent, data*): a VEIL_SENT's message.
    pub const TAKE: u64 = 6;
    /// (token, result): what the window's procedure returned.
    pub const ANSWER: u64 = 7;
    /// (token, result: *mut u64): STATUS_PENDING until it's answered;
    /// INVALID_HANDLE if the program has ended.
    pub const RESULT: u64 = 8;
    /// (token): nobody waits for the answer any more.
    pub const FORGET: u64 = 9;
    /// (hwnd, message: *const Sent, token: *mut u64 or 0, thread): ASK, for a
    /// window of another thread of the caller's. Its `data` isn't looked at.
    pub const ASK_THREAD: u64 = 10;

    /// A private message to user32: another program sends window `hwnd` a
    /// message (wParam: the token, lParam: the length of its data).
    pub const VEIL_SENT: u32 = 0x7FFF_0006;
    /// ... and an answer has come, or won't (wParam: the token).
    pub const VEIL_ANSWERED: u32 = 0x7FFF_0007;

    /// Sent::flags: from another thread of the program, so `lparam` is what was
    /// sent, a pointer included...
    pub const OWN: u32 = 1;
    /// ...and its strings are ANSI ones.
    pub const ANSI: u32 = 2;

    #[repr(C)]
    #[derive(Clone, Copy, Default)]
    pub struct Sent {
        pub message: u32,
        /// Which of these it is: `OWN`, `ANSI`.
        pub flags: u32,
        pub wparam: u64,
        /// WM_COPYDATA: COPYDATASTRUCT's dwData.
        pub lparam: u64,
        /// WM_COPYDATA's data.
        pub data: u64,
        pub len: u64,
    }
}

/// The segment whose limit is `CPU_SEGMENT_LIMIT` plus the number of the CPU
/// that asks (src/arch/gdt.rs), as ring 3 names it.
pub const CPU_SEGMENT: u16 = 7 << 3 | 3;
pub const CPU_SEGMENT_LIMIT: u32 = 0xC5A00;

/// Running a 32-bit program (WIN32_DESIGN.md, "32-bit programs"): the kernel
/// starts wow64.exe in its place, with its image mapped, and everything in
/// that process is below 2 GiB, the 64-bit DLLs and their heaps too.
pub mod wow {
    /// The code segment 32-bit code runs in.
    pub const CODE32: u16 = 8 << 3 | 3;
    /// 64-bit code's, and the data and stack segment of both.
    pub const CODE64: u16 = 4 << 3 | 3;
    pub const DATA: u16 = 3 << 3 | 3;
    /// In the PEB's page: where the program's image is.
    pub const PEB_IMAGE: usize = 0xE00;
    /// In the TEB: the 64-bit stack's pointer while 32-bit code runs. The
    /// kernel puts exceptions there (nt/exception.rs).
    pub const TEB_STACK: usize = 0x17F0;
    /// Nothing the program may have starts at or above this: the shared page
    /// at 0x7FFE0000, then addresses that are negative as an i32.
    pub const END: u64 = 0x7FFE_0000;
    /// Where the 64-bit DLLs go.
    pub const DLLS: u64 = 0x6000_0000;
}

/// Priorities: what NtSetInformationThread and NtSetInformationProcess keep.
pub mod priority {
    /// ThreadBasePriority: an i32, -2 to 2, or 16 and -16 for the ends.
    pub const THREAD_BASE_PRIORITY: u32 = 3;
    /// VEILOS's own: an i32, the level a thread has while it plays sound (0:
    /// none).
    pub const THREAD_MEDIA: u32 = 0x5645_0001;
    /// ProcessPriorityClass, for setting and asking: two bytes, the second
    /// one of the classes below.
    pub const PROCESS_PRIORITY_CLASS: u32 = 18;
    /// ThreadPowerThrottlingState and ProcessPowerThrottlingState: three u32,
    /// a version (1), which of the bits below it says something about, and
    /// those that are on.
    pub const THREAD_POWER_THROTTLING: u32 = 49;
    pub const PROCESS_POWER_THROTTLING: u32 = 77;
    pub const THROTTLING_VERSION: u32 = 1;
    /// Run slowly, to save power ("EcoQoS").
    pub const THROTTLE_SPEED: u32 = 1;
    /// A process's: its requests for a finer timer don't count.
    pub const THROTTLE_TIMER: u32 = 4;
    pub const IDLE: u8 = 1;
    pub const NORMAL: u8 = 2;
    pub const HIGH: u8 = 3;
    pub const REALTIME: u8 = 4;
    pub const BELOW_NORMAL: u8 = 5;
    pub const ABOVE_NORMAL: u8 = 6;
    /// What CreateProcess, GetPriorityClass and SetPriorityClass call them.
    pub const FLAGS: [(u32, u8); 6] =
        [(0x20, NORMAL), (0x40, IDLE), (0x80, HIGH), (0x100, REALTIME), (0x4000, BELOW_NORMAL), (0x8000, ABOVE_NORMAL)];
}

/// ProcessTimes and ThreadTimes, for NtQueryInformationProcess and
/// NtQueryInformationThread: KERNEL_USER_TIMES, in 100 ns.
pub mod times {
    pub const PROCESS_TIMES: u32 = 4;
    pub const THREAD_TIMES: u32 = 1;

    #[repr(C)]
    #[derive(Clone, Copy, Default)]
    pub struct KernelUserTimes {
        /// When it was created, and when it ended (0: it hasn't), since 1601.
        pub created: u64,
        pub exited: u64,
        /// How long it has run. VEILOS counts a thread's time on a CPU as a
        /// whole, system calls included, and doesn't tell the kernel's part
        /// from the program's: all of it is `user`, and `kernel` is 0.
        pub kernel: u64,
        pub user: u64,
    }
}

/// Mitigation policies (PROCESS_MITIGATION_POLICY): NtSetInformationProcess and
/// NtQueryInformationProcess with class `CLASS` take [which, flags].
pub mod mitigation {
    pub const CLASS: u32 = 52;
    pub const DEP: usize = 0;
    pub const ASLR: usize = 1;
    pub const DYNAMIC_CODE: usize = 2;
    pub const STRICT_HANDLES: usize = 3;
    /// Those that are win32k's on Windows.
    pub const SYSTEM_CALLS: usize = 4;
    /// ProcessMitigationOptionsMask: `KEPT`, for programs that ask first.
    pub const OPTIONS_MASK: usize = 5;
    pub const EXTENSION_POINTS: usize = 6;
    pub const CONTROL_FLOW: usize = 7;
    pub const SIGNATURES: usize = 8;
    pub const FONTS: usize = 9;
    pub const IMAGE_LOAD: usize = 10;
    pub const CHILD_PROCESSES: usize = 13;
    pub const BRANCHES: usize = 14;
    pub const SHADOW_STACKS: usize = 15;
    /// VEILOS's own number, for ntdll: end if the heap is damaged.
    pub const HEAP: usize = 31;
    pub const COUNT: usize = 32;

    /// The bits of PROC_THREAD_ATTRIBUTE_MITIGATION_POLICY's two numbers that
    /// mean something here: DEP, and four for each of the others but control
    /// flow guard (40). None of the second number's.
    pub const KEPT: [u64; 2] = [0x3333_3033_3333_3307, 0];

    pub const ASLR_BOTTOM_UP: u32 = 1;
    pub const ASLR_FORCE_RELOCATE: u32 = 2;
    pub const ASLR_HIGH_ENTROPY: u32 = 4;
    pub const ASLR_NO_STRIPPED: u32 = 8;
}

/// Tokens (NtSetInformationThread).
pub mod token {
    /// ThreadImpersonationToken: a token's handle, or 0 to stop.
    pub const THREAD_IMPERSONATION: u32 = 5;
}

/// The one user's SID, as text (the registry's name for their keys).
pub const USER_SID_TEXT: &str = "S-1-5-21-1000-1000-1000-1001";
/// The same in binary: revision 1, five sub-authorities, authority 5.
pub const USER_SID: [u8; 28] = [
    1, 5, 0, 0, 0, 0, 0, 5, 21, 0, 0, 0, 0xE8, 3, 0, 0, 0xE8, 3, 0, 0, 0xE8, 3, 0, 0, 0xE9, 3, 0, 0,
];

/// VEIL_WINSTA's ops. Names are NUL-terminated UTF-16; `inherit` is whether
/// child processes get the handle.
pub mod winsta {
    /// (out*): the calling process's window station.
    pub const PROCESS_STATION: u64 = 1;
    /// (station).
    pub const SET_PROCESS_STATION: u64 = 2;
    /// (name* or 0, only_new, inherit, out*: [handle, existed]).
    pub const CREATE_STATION: u64 = 3;
    /// (name*, inherit, out*).
    pub const OPEN_STATION: u64 = 4;
    /// (station).
    pub const CLOSE_STATION: u64 = 5;
    /// (name*, inherit, out*: [handle, existed]): in the process's station.
    pub const CREATE_DESKTOP: u64 = 6;
    /// (name*, inherit, out*): in the process's station.
    pub const OPEN_DESKTOP: u64 = 7;
    /// (inherit, out*): the one that gets the user's input.
    pub const OPEN_INPUT_DESKTOP: u64 = 8;
    /// (desktop).
    pub const CLOSE_DESKTOP: u64 = 9;
    /// (thread_id, out*).
    pub const THREAD_DESKTOP: u64 = 10;
    /// (desktop): the calling thread's from now on.
    pub const SET_THREAD_DESKTOP: u64 = 11;
    /// (object, UOI_* class, out*, size, needed*).
    pub const INFO: u64 = 12;
    /// (object, out*, size, needed*): the self-relative security descriptor
    /// SET_SECURITY kept; needs 0 bytes if none was.
    pub const GET_SECURITY: u64 = 13;
    /// (object, descriptor*, size): kept, not enforced.
    pub const SET_SECURITY: u64 = 14;
    /// (station or 0, index, out*, units): the name of a station's desktop,
    /// or of a station; ERROR_NO_MORE_ITEMS past the last.
    pub const ENUM: u64 = 15;
    /// (desktop).
    pub const SWITCH_DESKTOP: u64 = 16;
}

/// VEIL_PROCESS_INFO's ops.
pub mod pinfo {
    /// u64: the handles process `handle` has open.
    pub const HANDLE_COUNT: u64 = 1;
    /// u64: the time stamp counter cycles process `handle` has run for.
    pub const PROCESS_CYCLES: u64 = 2;
    /// u64: the same for thread `handle`.
    pub const THREAD_CYCLES: u64 = 3;
    /// UTF-16, NUL-terminated: the file mapped at address `arg` in process
    /// `handle`, as a path in the VEILOS tree.
    pub const MAPPED_FILE: u64 = 4;
    /// [address, attributes] pairs, filled in: PSAPI_WORKING_SET_EX_INFORMATION.
    pub const WORKING_SET: u64 = 5;
    /// [handles, processes, threads], u64 each, over the whole system.
    pub const TOTALS: u64 = 6;
    /// UTF-16, NUL-terminated: process `handle`'s program, as MAPPED_FILE.
    pub const IMAGE_FILE: u64 = 7;
    /// The calling thread's 32-bit TEB is at `handle` (nt_abi::wow): FS starts
    /// there for its 32-bit code.
    pub const SET_FS: u64 = 8;
    /// u64: 1 if process `handle` is a 32-bit program's.
    pub const IS_WOW: u64 = 9;
}

/// VEIL_D3DKMT's ops, each named for the D3DKMT call (and structure) it is.
pub mod kmt {
    pub const ENUM_ADAPTERS2: u64 = 0;
    pub const ENUM_ADAPTERS3: u64 = 1;
    pub const OPEN_ADAPTER_FROM_LUID: u64 = 2;
    pub const CLOSE_ADAPTER: u64 = 3;
    pub const QUERY_ADAPTER_INFO: u64 = 4;
    pub const ESCAPE: u64 = 5;
    pub const OPEN_ADAPTER_FROM_GDI_DISPLAY_NAME: u64 = 6;
    pub const OPEN_ADAPTER_FROM_DEVICE_NAME: u64 = 7;
    pub const CREATE_DEVICE: u64 = 8;
    pub const DESTROY_DEVICE: u64 = 9;
    pub const CREATE_CONTEXT_VIRTUAL: u64 = 10;
    pub const DESTROY_CONTEXT: u64 = 11;
    pub const CREATE_PAGING_QUEUE: u64 = 12;
    pub const DESTROY_PAGING_QUEUE: u64 = 13;
    pub const CREATE_SYNC_OBJECT: u64 = 14;
    pub const CREATE_SYNC_OBJECT2: u64 = 15;
    pub const DESTROY_SYNC_OBJECT: u64 = 16;
    pub const CREATE_ALLOCATION: u64 = 17;
    pub const CREATE_ALLOCATION2: u64 = 18;
    pub const DESTROY_ALLOCATION: u64 = 19;
    pub const MAP_GPU_VA: u64 = 20;
    pub const RESERVE_GPU_VA: u64 = 21;
    pub const FREE_GPU_VA: u64 = 22;
    pub const MAKE_RESIDENT: u64 = 23;
    pub const EVICT: u64 = 24;
    pub const LOCK2: u64 = 25;
    pub const UNLOCK2: u64 = 26;
    pub const SUBMIT_COMMAND: u64 = 27;
    pub const SIGNAL_SYNC_FROM_GPU2: u64 = 28;
    pub const WAIT_SYNC_FROM_CPU: u64 = 29;
    pub const WAIT_SYNC_FROM_GPU: u64 = 30;
    pub const SIGNAL_SYNC_FROM_CPU: u64 = 31;
}

/// The pseudo-handle for "this process" (NtCurrentProcess()).
pub const CURRENT_PROCESS: u64 = u64::MAX;
/// The pseudo-handle for "this thread" (NtCurrentThread()).
pub const CURRENT_THREAD: u64 = u64::MAX - 1;

/// One completion a port hands out: FILE_IO_COMPLETION_INFORMATION, laid
/// out as Win32's OVERLAPPED_ENTRY.
#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct CompletionEntry {
    pub key: u64,
    /// The request's ApcContext (its OVERLAPPED).
    pub context: u64,
    pub status: u64,
    pub information: u64,
}

/// VEIL_SOCKET's overlapped operations (src/nt/sockio.rs).
pub mod socket {
    /// The op: (socket, SocketIo*). STATUS_PENDING: it goes on.
    pub const IO: u64 = 15;

    pub const ACCEPT: u32 = 0;
    pub const CONNECT: u32 = 1;
    pub const RECV: u32 = 2;
    pub const SEND: u32 = 3;

    #[repr(C)]
    #[derive(Clone, Copy, Default)]
    pub struct SocketIo {
        pub kind: u32,
        /// MSG_* flags.
        pub flags: u32,
        /// WSABUFs: for CONNECT what to send once connected; for ACCEPT two
        /// that get its own address and the client's.
        pub buffers: u64,
        pub count: u64,
        /// sockaddr*: where to (CONNECT, SEND; 0: the peer), or what gets
        /// where from (RECV; 0: not wanted), and its length (int*).
        pub address: u64,
        pub address_length: u64,
        /// ACCEPT: the new socket that becomes the connection.
        pub accept: u64,
        pub iosb: u64,
        pub event: u64,
        pub context: u64,
    }
}

/// Named pipes (src/nt/pipe.rs).
pub mod pipe {
    // VEIL_PIPE's operations.
    /// (PipeCreate*, handle out*): a server end.
    pub const CREATE: u64 = 0;
    /// (name*, handle out*, access | options << 32): a client end.
    pub const OPEN: u64 = 1;
    /// (name*, milliseconds; 0: the pipe's own default, u64::MAX: for ever).
    pub const WAIT: u64 = 5;
    /// (server handle, handle out*, access | options << 32): a client end of
    /// that very instance.
    pub const OPEN_CLIENT_OF: u64 = 6;
    /// (handle out*): the NUL device.
    pub const NUL: u64 = 7;
    /// (handle out*, 0: input or 1: output): the process's console.
    pub const CONSOLE: u64 = 8;
    /// (handle, pid out*, 0: the client's or 1: the server's).
    pub const PROCESS_ID: u64 = 10;

    /// What NtCreateNamedPipeFile is given.
    #[repr(C)]
    #[derive(Clone, Copy, Default)]
    pub struct PipeCreate {
        /// "\\\\.\\pipe\\name", NUL-terminated UTF-16; 0: a pipe with no name.
        pub name: u64,
        /// The handle the name was relative to, which must be the pipe
        /// folder's (0: none).
        pub folder: u64,
        /// Its SECURITY_DESCRIPTOR (0: its maker's default).
        pub security: u64,
        pub access: u32,
        /// FILE_SHARE_READ: clients may read; FILE_SHARE_WRITE: they may write.
        pub share: u32,
        pub disposition: u32,
        pub options: u32,
        /// 1: messages; 0: bytes.
        pub message_type: u32,
        /// 1: the server's end reads whole messages.
        pub message_read: u32,
        /// 1: calls don't wait (PIPE_NOWAIT).
        pub no_wait: u32,
        /// u32::MAX: no limit.
        pub max_instances: u32,
        pub in_quota: u32,
        pub out_quota: u32,
        /// WaitNamedPipe's default, in 100 ns units.
        pub timeout: u64,
    }

    // FSCTL_PIPE_*
    pub const FSCTL_DISCONNECT: u32 = 0x11_0004;
    pub const FSCTL_LISTEN: u32 = 0x11_0008;
    pub const FSCTL_WAIT: u32 = 0x11_0018;
    pub const FSCTL_PEEK: u32 = 0x11_400C;
    pub const FSCTL_TRANSCEIVE: u32 = 0x11_C017;
}

/// VEIL_CREATE_THREAD's result.
#[repr(C)]
#[derive(Default)]
pub struct ThreadResult {
    pub handle: u64,
    pub tid: u64,
}

/// In ProcessParams::flags, above Windows' own: the program is to have an
/// administrator's token (ShellExecute's "runas"), or not to start.
pub const AS_ADMINISTRATOR: u64 = 1 << 32;

/// VEIL_CREATE_PROCESS's parameters. Strings are NUL-terminated UTF-16
/// (0: none).
#[repr(C)]
pub struct ProcessParams {
    /// The program, as a DOS path ("C:\dir\x.exe").
    pub image: u64,
    /// The whole command line the program will see.
    pub command_line: u64,
    /// Its current directory (0: the caller's).
    pub current_directory: u64,
    /// Its environment block (0: a copy of the caller's).
    pub environment: u64,
    /// CreateProcess's creation flags (CREATE_SUSPENDED, CREATE_NEW_CONSOLE,
    /// DETACHED_PROCESS).
    pub flags: u64,
    /// If `use_std_handles`, the caller's handles to give the program as its
    /// standard input, output and error (0: none).
    pub std_handles: [u64; 3],
    pub use_std_handles: u64,
    /// bInheritHandles: the program gets a copy of the caller's handles,
    /// with the same values.
    pub inherit_handles: u64,
    /// STARTUPINFO's dwFlags, and its lpReserved2/cbReserved2 (the C
    /// runtime's inherited file descriptors), kept for GetStartupInfo.
    pub startup_flags: u64,
    pub runtime_data: u64,
    pub runtime_size: u64,
    /// A pseudo-console (the caller's handle to it, from CreatePseudoConsole;
    /// 0: none): the program's console, instead of the caller's.
    pub console: u64,
    /// STARTUPINFO's lpDesktop ("station\\desktop"), or 0: the caller's.
    pub desktop: u64,
    /// With `inherit_handles`: just these of them (an array and how many;
    /// 0: all).
    pub handles: u64,
    pub handle_count: u64,
    /// Jobs to start it in, each inside the one before.
    pub jobs: u64,
    pub job_count: u64,
    /// The token it runs with (CreateProcessAsUser; 0: a copy of the
    /// caller's).
    pub token: u64,
    /// Mitigation policies it starts with (PROC_THREAD_ATTRIBUTE_
    /// MITIGATION_POLICY's two numbers), and whether it may start no others.
    pub mitigations: [u64; 2],
    pub no_children: u64,
    /// Its token is an AppContainer's, which isn't to have what's for every
    /// container (PROCESS_CREATION_ALL_APPLICATION_PACKAGES_OPT_OUT).
    pub less_privileged: u64,
}

/// Job objects (NtSetInformationJobObject and friends).
pub mod job {
    // Access rights
    pub const ASSIGN_PROCESS: u32 = 1;
    pub const SET_ATTRIBUTES: u32 = 2;
    pub const QUERY: u32 = 4;
    pub const TERMINATE: u32 = 8;
    // JOBOBJECTINFOCLASS
    pub const BASIC_ACCOUNTING: u32 = 1;
    pub const BASIC_LIMIT: u32 = 2;
    pub const PROCESS_ID_LIST: u32 = 3;
    pub const BASIC_UI: u32 = 4;
    pub const COMPLETION_PORT: u32 = 7;
    pub const EXTENDED_LIMIT: u32 = 9;
    // JOBOBJECT_BASIC_LIMIT_INFORMATION, which the extended one starts with
    pub const LIMIT_FLAGS: usize = 16;
    pub const LIMIT_ACTIVE_PROCESSES: usize = 40;
    pub const BASIC_LIMIT_SIZE: usize = 64;
    pub const LIMIT_PROCESS_MEMORY: usize = 112;
    pub const EXTENDED_LIMIT_SIZE: usize = 144;
    // JOB_OBJECT_LIMIT_*
    pub const ACTIVE_PROCESS: u32 = 0x0008;
    pub const PROCESS_MEMORY: u32 = 0x0100;
    pub const DIE_ON_UNHANDLED_EXCEPTION: u32 = 0x0400;
    pub const BREAKAWAY_OK: u32 = 0x0800;
    pub const SILENT_BREAKAWAY_OK: u32 = 0x1000;
    pub const KILL_ON_JOB_CLOSE: u32 = 0x2000;
    // JOB_OBJECT_UILIMIT_*: other programs' windows, the clipboard, system
    // settings, the display's, global atoms, desktops, ending the session.
    pub const UI_HANDLES: u32 = 0x01;
    pub const UI_READ_CLIPBOARD: u32 = 0x02;
    pub const UI_WRITE_CLIPBOARD: u32 = 0x04;
    pub const UI_DESKTOP: u32 = 0x40;
    pub const UI_ALL: u32 = 0xFF;
    // JOB_OBJECT_MSG_*
    pub const MSG_ACTIVE_PROCESS_LIMIT: u32 = 3;
    pub const MSG_ACTIVE_PROCESS_ZERO: u32 = 4;
    pub const MSG_NEW_PROCESS: u32 = 6;
    pub const MSG_EXIT_PROCESS: u32 = 7;
    pub const MSG_ABNORMAL_EXIT_PROCESS: u32 = 8;
    pub const MSG_PROCESS_MEMORY_LIMIT: u32 = 9;
}

/// VEIL_USER_CREATE_WINDOW's parameters: the window's title, screen
/// position (of its frame) and client size, and `WINDOW_*` flags.
#[repr(C)]
pub struct WindowParams {
    pub title: u64,
    pub x: i32,
    pub y: i32,
    pub client_w: u32,
    pub client_h: u32,
    pub flags: u32,
}

/// Shown when created.
pub const WINDOW_VISIBLE: u32 = 1;
/// No desktop frame (a popup: a menu, a drop-down list): its position is
/// its client area's.
pub const WINDOW_POPUP: u32 = 2;
/// Owned by another window (a dialog): no taskbar button.
pub const WINDOW_OWNED: u32 = 4;

/// The registry's one syscall: a request and what comes back.
pub mod reg {
    pub const OPEN: u32 = 1;
    pub const CREATE: u32 = 2;
    pub const CLOSE: u32 = 3;
    pub const QUERY_VALUE: u32 = 4;
    pub const SET_VALUE: u32 = 5;
    pub const DELETE_VALUE: u32 = 6;
    pub const DELETE_KEY: u32 = 7;
    pub const ENUM_KEY: u32 = 8;
    pub const ENUM_VALUE: u32 = 9;
    pub const INFO: u32 = 10;
    pub const FLUSH: u32 = 11;
    pub const RENAME: u32 = 12;
    /// CREATE's `flags` going in: only the path's last key may be made.
    pub const CREATE_LAST_ONLY: u32 = 2;

    #[repr(C)]
    #[derive(Clone, Copy, Default)]
    pub struct RegCall {
        pub op: u32,
        /// DELETE_KEY: 1 to take what's under it. CREATE returns 1 created, 2 opened.
        pub flags: u32,
        pub key: u64,
        /// A key path or value name, not NUL-terminated.
        pub name: u64,
        pub name_len: u32,
        pub kind: u32,
        /// In or out, with its capacity going in and its size coming back.
        /// RENAME: the new name, in characters.
        pub data: u64,
        pub data_len: u32,
        pub index: u32,
        pub out_key: u64,
        /// ENUM_*: where the name goes (characters, with room for a NUL).
        pub out_name: u64,
        pub out_name_cap: u32,
        pub out_name_len: u32,
        /// INFO: subkeys, longest subkey name, values, longest value name,
        /// largest data.
        pub info: [u32; 6],
    }
}

/// In a WM_CHAR / WM_SYSCHAR the desktop typed (lParam bit 28, reserved on
/// Windows): user32 delivers it only if its key-down was translated, as
/// TranslateMessage would have made it, and clears the bit.
pub const CHAR_TYPED: u64 = 1 << 28;

/// A window's client area: its origin on the screen and its size.
#[repr(C)]
#[derive(Default, Clone, Copy)]
pub struct WindowPlace {
    pub x: i32,
    pub y: i32,
    pub w: u32,
    pub h: u32,
}

/// Styles that say what a window's frame is like (WindowLook::style).
pub const WS_THICKFRAME: u32 = 0x0004_0000;
pub const WS_MINIMIZEBOX: u32 = 0x0002_0000;
pub const WS_MAXIMIZEBOX: u32 = 0x0001_0000;

/// What user32 knows of a top-level window and the kernel doesn't.
#[repr(C)]
#[derive(Default, Clone, Copy, PartialEq)]
pub struct WindowLook {
    /// Its window rectangle around its pixels, and its client area inside
    /// them: left, top, right, bottom.
    pub frame: [i32; 4],
    pub inset: [i32; 4],
    pub owner: u64,
    pub style: u32,
    pub ex_style: u32,
    /// It draws its own title bar and borders: none from the desktop.
    pub bare: u32,
    pub reserved: u32,
}

/// A top-level window, for any program.
#[repr(C)]
#[derive(Default, Clone, Copy)]
pub struct WindowInfo {
    pub look: WindowLook,
    /// Its pixels on the screen.
    pub place: WindowPlace,
    pub pid: u32,
    pub tid: u32,
    /// On the desktop: 0 normal, 1 minimized (or hidden), 2 maximized.
    pub state: u32,
    /// Its place in the desktop's stack: the higher, the nearer the top.
    pub order: i32,
    /// Where they are when it's neither minimized nor maximized.
    pub normal: WindowPlace,
}

/// A window's pixels, 0xAARRGGBB, `stride` to a row, in a section.
#[repr(C)]
#[derive(Default, Clone, Copy)]
pub struct SurfaceRef {
    pub section: u64,
    pub stride: u32,
    pub rows: u32,
    /// Another one each time the window gets a new section.
    pub serial: u32,
    pub reserved: u32,
}

/// VEIL_USER_LAYER's flags, LWA_COLORKEY and LWA_ALPHA's values and one for
/// UpdateLayeredWindow's ULW_ALPHA: pixels with alpha, premultiplied.
pub const LAYER_KEY: u32 = 1;
pub const LAYER_ALPHA: u32 = 2;
pub const LAYER_PIXELS: u32 = 4;

/// MSG, as Windows lays it out.
#[repr(C)]
#[derive(Default, Clone, Copy)]
pub struct Msg {
    pub hwnd: u64,
    pub message: u32,
    pub wparam: u64,
    pub lparam: u64,
    pub time: u32,
    pub pt_x: i32,
    pub pt_y: i32,
    pub private: u32,
}

/// VEIL_CREATE_PROCESS's result.
#[repr(C)]
#[derive(Default)]
pub struct ProcessResult {
    pub process: u64,
    pub thread: u64,
    pub pid: u64,
    pub tid: u64,
}

/// IO_STATUS_BLOCK: the outcome of an I/O call.
#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct IoStatusBlock {
    /// NTSTATUS (a union with a pointer, hence 8 bytes).
    pub status: u64,
    /// Bytes transferred, or a FILE_* disposition result.
    pub information: u64,
}

/// Where VEIL_LOAD_DLL looks: LoadLibraryEx's LOAD_LIBRARY_SEARCH_* flags.
pub mod dll_dirs {
    /// The folder of the DLL being loaded, for what it needs.
    pub const OF_THE_DLL: u32 = 0x100;
    pub const APPLICATION: u32 = 0x200;
    /// Those of AddDllDirectory, which there is none of: no folder.
    pub const USER: u32 = 0x400;
    pub const SYSTEM: u32 = 0x800;
    /// The three above.
    pub const DEFAULT: u32 = 0x1000;
    pub const ALL: u32 = 0x1F00;
}

/// One init call returned by VEIL_LOAD_DLL: `routine(module, DLL_PROCESS_ATTACH, 0)`.
#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct InitCall {
    pub routine: u64,
    pub module: u64,
}

/// UNICODE_STRING (x64).
#[repr(C)]
#[derive(Clone, Copy)]
pub struct UnicodeString {
    /// Bytes, without a terminator.
    pub length: u16,
    pub maximum_length: u16,
    pub buffer: *const u16,
}

/// OBJECT_ATTRIBUTES (x64).
#[repr(C)]
pub struct ObjectAttributes {
    pub length: u32,
    pub root_directory: u64,
    pub object_name: *const UnicodeString,
    pub attributes: u32,
    pub security_descriptor: usize,
    pub security_quality_of_service: usize,
}

/// NtCreateFile values.
pub mod file {
    // CreateDisposition
    pub const SUPERSEDE: u32 = 0;
    pub const OPEN: u32 = 1;
    pub const CREATE: u32 = 2;
    pub const OPEN_IF: u32 = 3;
    pub const OVERWRITE: u32 = 4;
    pub const OVERWRITE_IF: u32 = 5;
    // CreateOptions
    pub const DIRECTORY_FILE: u32 = 0x0001;
    pub const NON_DIRECTORY_FILE: u32 = 0x0040;
    pub const SYNCHRONOUS_IO_ALERT: u32 = 0x0010;
    pub const SYNCHRONOUS_IO_NONALERT: u32 = 0x0020;
    pub const DELETE_ON_CLOSE: u32 = 0x1000;
    // IO_STATUS_BLOCK.Information after a create
    pub const SUPERSEDED: u64 = 0;
    pub const OPENED: u64 = 1;
    pub const CREATED: u64 = 2;
    pub const OVERWRITTEN: u64 = 3;
    // Access rights the kernel looks at
    pub const READ_DATA: u32 = 0x0001;
    pub const WRITE_DATA: u32 = 0x0002;
    pub const APPEND_DATA: u32 = 0x0004;
    pub const GENERIC_READ: u32 = 0x8000_0000;
    pub const GENERIC_WRITE: u32 = 0x4000_0000;
    pub const DELETE: u32 = 0x0001_0000;
    // FILE_ATTRIBUTE_*
    pub const ATTRIBUTE_READONLY: u32 = 0x01;
    pub const ATTRIBUTE_DIRECTORY: u32 = 0x10;
    pub const ATTRIBUTE_ARCHIVE: u32 = 0x20;
    pub const ATTRIBUTE_NORMAL: u32 = 0x80;
    // FILE_INFORMATION_CLASS values served
    pub const DIRECTORY_INFORMATION: u32 = 1;
    pub const FULL_DIRECTORY_INFORMATION: u32 = 2;
    pub const BOTH_DIRECTORY_INFORMATION: u32 = 3;
    pub const ID_BOTH_DIRECTORY_INFORMATION: u32 = 37;
    pub const ID_FULL_DIRECTORY_INFORMATION: u32 = 38;
    pub const BASIC_INFORMATION: u32 = 4;
    pub const STANDARD_INFORMATION: u32 = 5;
    pub const INTERNAL_INFORMATION: u32 = 6;
    pub const NAME_INFORMATION: u32 = 9;
    pub const RENAME_INFORMATION: u32 = 10;
    pub const DISPOSITION_INFORMATION: u32 = 13;
    pub const POSITION_INFORMATION: u32 = 14;
    pub const MODE_INFORMATION: u32 = 16;
    pub const PIPE_INFORMATION: u32 = 23;
    pub const PIPE_LOCAL_INFORMATION: u32 = 24;
    /// { port handle, key }: bind the file to a completion port.
    pub const COMPLETION_INFORMATION: u32 = 30;
    /// SetFileCompletionNotificationModes' flags.
    pub const IO_COMPLETION_NOTIFICATION_INFORMATION: u32 = 41;
    /// The same as 30, but over a binding there is (or off, with port 0).
    pub const REPLACE_COMPLETION_INFORMATION: u32 = 61;
    pub const ALLOCATION_INFORMATION: u32 = 19;
    pub const END_OF_FILE_INFORMATION: u32 = 20;
    /// FILE_DIRECTORY_INFORMATION's fixed part (the name follows at 64).
    pub const DIRECTORY_INFORMATION_SIZE: usize = 64;
}

/// Field offsets in the NT structures the loader fills and the DLLs read.
pub mod layout {
    /// TEB (two pages): ClientId, the PEB pointer, LastErrorValue, TLS slots.
    pub const TEB_SIZE: usize = 0x2000;
    pub const TEB_PROCESS_ID: usize = 0x40;
    pub const TEB_THREAD_ID: usize = 0x48;
    pub const TEB_PEB: usize = 0x60;
    pub const TEB_LAST_ERROR: usize = 0x68;
    pub const TEB_TLS_SLOTS: usize = 0x1480;
    pub const TLS_MINIMUM_AVAILABLE: usize = 64;
    /// PEB: image base, loader data, process parameters, process heap.
    pub const PEB_IMAGE_BASE: usize = 0x10;
    pub const PEB_LDR: usize = 0x18;
    pub const PEB_PROCESS_PARAMETERS: usize = 0x20;
    pub const PEB_PROCESS_HEAP: usize = 0x30;
    /// The first thread's TLS array, past the end of a real PEB: that thread
    /// starts before anything could note it, and a DLL loaded later needs it.
    pub const PEB_MAIN_TLS_ARRAY: usize = 0x7F0;
    /// Slots in every thread's ThreadLocalStoragePointer array. TLS indexes are
    /// never reused, and every crate's proc macro DLL takes one.
    pub const TLS_ARRAY_SLOTS: usize = 256;
    /// RTL_USER_PROCESS_PARAMETERS.
    pub const PARAMS_STD_INPUT: usize = 0x20;
    pub const PARAMS_STD_OUTPUT: usize = 0x28;
    pub const PARAMS_STD_ERROR: usize = 0x30;
    /// CURDIR: UNICODE_STRING DosPath ("C:\dir\", with the trailing
    /// backslash; buffer room for MAX_PATH) then a handle.
    pub const PARAMS_CURRENT_DIRECTORY: usize = 0x38;
    pub const PARAMS_IMAGE_PATH_NAME: usize = 0x60;
    pub const PARAMS_COMMAND_LINE: usize = 0x70;
    /// Pointer to the environment block: "NAME=value\0" UTF-16 strings, then "\0".
    pub const PARAMS_ENVIRONMENT: usize = 0x80;
    pub const PARAMS_WINDOW_FLAGS: usize = 0xA4;
    /// UNICODE_STRING-shaped: STARTUPINFO's cbReserved2/lpReserved2.
    pub const PARAMS_RUNTIME_DATA: usize = 0xE0;
    pub const PARAMS_ENVIRONMENT_SIZE: usize = 0x3F0;
    pub const PARAMS_SIZE: usize = 0x440;
    /// PEB_LDR_DATA: the module list in load order.
    pub const LDR_IN_LOAD_ORDER: usize = 0x10;
    /// LDR_DATA_TABLE_ENTRY: DllBase, FullDllName, BaseDllName (InLoadOrderLinks at 0).
    pub const LDR_ENTRY_DLL_BASE: usize = 0x30;
    pub const LDR_ENTRY_FULL_NAME: usize = 0x48;
    pub const LDR_ENTRY_BASE_NAME: usize = 0x58;
}

/// KUSER_SHARED_DATA (mapped read-only at 0x7FFE0000 in every process):
/// field offsets. The KSYSTEM_TIME fields are (LowPart u32, High1Time i32,
/// High2Time i32); read until High1Time == High2Time.
pub mod kusd {
    pub const ADDRESS: usize = 0x7FFE_0000;
    pub const TICK_COUNT_LOW_DEPRECATED: usize = 0x000;
    /// Fixed 1 << 24 on VEILOS: TICK_COUNT is in milliseconds.
    pub const TICK_COUNT_MULTIPLIER: usize = 0x004;
    /// 100 ns units since boot.
    pub const INTERRUPT_TIME: usize = 0x008;
    /// FILETIME (100 ns since 1601-01-01), UTC.
    pub const SYSTEM_TIME: usize = 0x014;
    pub const TIME_ZONE_BIAS: usize = 0x020;
    /// TIME_ZONE_ID_UNKNOWN (0, no daylight saving), _STANDARD (1) or
    /// _DAYLIGHT (2): which is in force now.
    pub const TIME_ZONE_ID: usize = 0x240;
    pub const NT_BUILD_NUMBER: usize = 0x260;
    pub const NT_PRODUCT_TYPE: usize = 0x264;
    pub const PRODUCT_TYPE_IS_VALID: usize = 0x268;
    pub const NATIVE_PROCESSOR_ARCHITECTURE: usize = 0x26A;
    pub const NT_MAJOR_VERSION: usize = 0x26C;
    pub const NT_MINOR_VERSION: usize = 0x270;
    /// Ticks per second of the performance counter (the TSC on VEILOS).
    pub const QPC_FREQUENCY: usize = 0x300;
    /// Milliseconds since boot.
    pub const TICK_COUNT: usize = 0x320;
    pub const COOKIE: usize = 0x330;
}
