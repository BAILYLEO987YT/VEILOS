//! The native app ABI (NATIVE_ABI_DESIGN.md): the system calls a native
//! VEILOS app makes through `veil.dll`, their numbers, the structures they
//! pass, the status codes, the ability bits and the `.veil` manifest section.
//! The kernel, `veil.dll`, the `veil` SDK crate and `veilpack` all build from
//! this crate, so none of them can drift from the others: `veil.h` and
//! `veil.def` are generated from the call table below.
//!
//! Calling convention (the same as `nt_abi`'s):
//! `mov r10, rcx; mov rax, NUMBER; syscall; ret`, arguments 1-4 in
//! r10/rdx/r8/r9, the rest on the caller's stack from `[rsp + 0x28]` at the
//! `syscall`. The result is a [`Status`] in rax: 0 or more is success (some
//! calls give a count or a flag), less than 0 an error.
//!
//! Rules (NATIVE_ABI_DESIGN.md §1): a number is never reused or changed in
//! meaning; new behaviour gets a new call; a structure passed by pointer
//! starts with its own size (`size: u32`) so it can grow; an app asks
//! [`call::SYS_VERSION`] and [`call::SYS_HAS`] before using anything newer
//! than the version it was built for.

#![cfg_attr(not(test), no_std)]

/// The first number of the native block. Every native call is
/// `VEIL_BASE + n`, with `n` grouped by [`area`]. No Windows process uses
/// this block (checked against `nt_abi::sys::BASE..END`, the unresolved-import
/// block at 0x0100_0000, the console calls 0x4001..0x401F and the anti-cheat
/// ids), so the same `veil.dll` works in a native app and, through the
/// bridge (§8), in a Windows one.
pub const VEIL_BASE: u64 = 0x0300_0000;
/// One past the last number of the block.
pub const VEIL_END: u64 = VEIL_BASE + 0x1_0000;

/// True for a number in the native block.
pub const fn is_veil_call(id: u64) -> bool {
    id >= VEIL_BASE && id < VEIL_END
}

/// The ABI version this crate describes: major in the high 16 bits, minor in
/// the low 16. A minor version adds calls; a major one would remove some,
/// which the rules above rule out, so the major version stays 1.
///
/// 1.0: N1 (process, memory, files, console, version). 1.1: N2 (threads,
/// crews, wait/wake, topology, clock). 1.2: N3 (app windows defined by VSH
/// scripts, their events, canvases; the manifest's `flags`). 1.3: N6 (mesh
/// kernels: submit, wait, read, close, output; `veil_crew_for_each_mesh`).
/// 1.4: N8 (the hardware view: `veil_hw_list`, `veil_hw_place`,
/// `veil_hw_placement`). 1.5: N9 (modes: `veil_mode_get`,
/// `veil_mode_next_event`, `veil_mode_ready`; the MODE window event).
/// 1.6: N9's grants (`veil_ability_drop`, `veil_file_sync`,
/// `veil_file_scratch`, `veil_mem_seal`, `VEIL_MEM_SECRET`,
/// `VEIL_PLACE_RESERVE`). 1.7: perf.rings (`veil_ring_create`,
/// `veil_ring_enter`, `veil_ring_destroy`). 1.8: sec.cells
/// (`veil_cell_start`, `veil_cell_wait`, `veil_cell_close`,
/// `veil_cell_send`, `veil_cell_recv`; `VEIL_GONE`, `VEIL_BROKEN`).
/// 1.9: perf.memory (`veil_mem_stats`, `VEIL_MEM_UP_FRONT`).
/// 1.10: perf.flows and sec.endpoints (the `veil_net_*` calls; the
/// manifest's endpoints, `manifest_flags::ENDPOINTS`; `VEIL_REFUSED`,
/// `VEIL_UNREACHABLE`, `VEIL_IN_USE`, `VEIL_RESET`, `VEIL_NOT_CONNECTED`).
/// 1.11: sec.input (the `field` element's FIELD event,
/// `veil_ui_field_set`). 1.12: sec.vault (`vault:` paths, [`VAULT_PREFIX`];
/// `VEIL_DAMAGED`). 1.13: sec.self_check (`veil_self_check`,
/// `VeilSelfCheck`, `VEIL_SELF_*`). 1.14: `veil_mesh_prepare`. 1.15:
/// `veil_file_list`; `veil_clipboard_get` and `veil_clipboard_set`
/// (ui.clipboard); `VEIL_WINDOW_KEYS`, with the KEY_DOWN and KEY_UP events and
/// the Shift, Ctrl and Alt flags; sound (sound.play: `veil_sound_*`,
/// `veil_voice_*`).
pub const ABI_VERSION: u32 = 1 << 16 | 15;

/// The PE optional header's `Subsystem` value of a native app. Windows uses
/// 0 to 17; this is "VE".
pub const SUBSYSTEM_VEIL: u16 = 0x5645;

/// The name of the PE section that holds the manifest.
pub const SECTION_NAME: [u8; 8] = *b".veil\0\0\0";

/// The one DLL a native app imports (apart from its own DLLs).
pub const DLL_NAME: &str = "veil.dll";

// =====================================================================
// -----| status codes |-----
// =====================================================================

/// A call's result: 0 or more is success, less than 0 one of [`status`].
pub type Status = i64;

pub mod status {
    use super::Status;

    pub const OK: Status = 0;
    /// An argument is out of range or a combination isn't allowed.
    pub const INVALID_ARGUMENT: Status = -1;
    /// A pointer argument doesn't point at memory the app may use.
    pub const BAD_POINTER: Status = -2;
    /// The call is in the ABI but this kernel doesn't do it yet.
    pub const NOT_IMPLEMENTED: Status = -3;
    /// No such call number.
    pub const UNKNOWN_CALL: Status = -4;
    /// The app didn't declare the ability the call needs, or the user (or the
    /// mode it runs in) doesn't allow it.
    pub const DENIED: Status = -5;
    pub const NOT_FOUND: Status = -6;
    pub const NO_MEMORY: Status = -7;
    /// An output buffer is too small; where a call says so, the size needed
    /// has been written to its size argument.
    pub const TOO_SMALL: Status = -8;
    /// The device or filesystem failed.
    pub const IO_ERROR: Status = -9;
    pub const ALREADY_EXISTS: Status = -10;
    /// The handle isn't open, or isn't the kind the call takes.
    pub const BAD_HANDLE: Status = -11;
    /// The path is a folder where a file is needed.
    pub const IS_FOLDER: Status = -12;
    /// The file is in use in a way that rules the call out: a running
    /// program's image can't be written to, resized, emptied or deleted,
    /// and a deleted file's name can't be used again until its last handle
    /// closes.
    pub const BUSY: Status = -13;
    /// The time a wait allowed ran out first.
    pub const TIMEOUT: Status = -14;
    /// `veil_mesh_submit`: no paired node can take the piece now (none
    /// paired, the user's MESH_OFFLOAD_POLICY is disabled or still asking,
    /// or every node is busy). Not a failure: run it here.
    pub const RUN_LOCALLY: Status = -15;
    /// `veil_cell_send` / `veil_cell_recv`: the cell at the other end of
    /// the channel has ended (and, for a receive, every message it sent
    /// before it ended has been read).
    pub const GONE: Status = -16;
    /// `veil_cell_recv`: the other side wrote something impossible into
    /// the channel (an index past the data, a message that runs off the
    /// end). Nothing more is read from it: close the cell.
    pub const BROKEN: Status = -17;
    /// `veil_net_connect`: nothing listens there (the other machine
    /// refused the connection).
    pub const REFUSED: Status = -18;
    /// `veil_net_*`: there is no network (no link or no address yet), or no
    /// way to the address.
    pub const UNREACHABLE: Status = -19;
    /// `veil_net_bind`, `veil_net_listen`: something here already has the
    /// port.
    pub const IN_USE: Status = -20;
    /// `veil_net_send`, `veil_net_recv`: the other side broke the
    /// connection off (or it was lost).
    pub const RESET: Status = -21;
    /// `veil_net_*`: the socket isn't connected (or the side the call needs
    /// was shut down).
    pub const NOT_CONNECTED: Status = -22;
    /// A file in the app's vault (sec.vault) failed its integrity check:
    /// changed, swapped or cut short outside the app, or damaged on the
    /// disk.
    pub const DAMAGED: Status = -23;

    /// The constant's name, for logs and `veil.h`.
    pub const fn name(s: Status) -> &'static str {
        match s {
            OK => "VEIL_OK",
            INVALID_ARGUMENT => "VEIL_INVALID_ARGUMENT",
            BAD_POINTER => "VEIL_BAD_POINTER",
            NOT_IMPLEMENTED => "VEIL_NOT_IMPLEMENTED",
            UNKNOWN_CALL => "VEIL_UNKNOWN_CALL",
            DENIED => "VEIL_DENIED",
            NOT_FOUND => "VEIL_NOT_FOUND",
            NO_MEMORY => "VEIL_NO_MEMORY",
            TOO_SMALL => "VEIL_TOO_SMALL",
            IO_ERROR => "VEIL_IO_ERROR",
            ALREADY_EXISTS => "VEIL_ALREADY_EXISTS",
            BAD_HANDLE => "VEIL_BAD_HANDLE",
            IS_FOLDER => "VEIL_IS_FOLDER",
            BUSY => "VEIL_BUSY",
            TIMEOUT => "VEIL_TIMEOUT",
            RUN_LOCALLY => "VEIL_RUN_LOCALLY",
            GONE => "VEIL_GONE",
            BROKEN => "VEIL_BROKEN",
            REFUSED => "VEIL_REFUSED",
            UNREACHABLE => "VEIL_UNREACHABLE",
            IN_USE => "VEIL_IN_USE",
            RESET => "VEIL_RESET",
            NOT_CONNECTED => "VEIL_NOT_CONNECTED",
            DAMAGED => "VEIL_DAMAGED",
            _ => "VEIL_UNKNOWN_STATUS",
        }
    }

    /// Every status, for `veil.h`.
    pub const ALL: &[Status] = &[
        OK, INVALID_ARGUMENT, BAD_POINTER, NOT_IMPLEMENTED, UNKNOWN_CALL, DENIED,
        NOT_FOUND, NO_MEMORY, TOO_SMALL, IO_ERROR, ALREADY_EXISTS, BAD_HANDLE,
        IS_FOLDER, BUSY, TIMEOUT, RUN_LOCALLY, GONE, BROKEN, REFUSED, UNREACHABLE,
        IN_USE, RESET, NOT_CONNECTED, DAMAGED,
    ];
}

// =====================================================================
// -----| the calls |-----
// =====================================================================

/// What `n` (the number less [`VEIL_BASE`]) starts with, by area.
pub mod area {
    pub const PROCESS: u64 = 0x0100;
    pub const FILE: u64 = 0x0200;
    pub const THREAD: u64 = 0x0300;
    pub const SYNC: u64 = 0x0400;
    pub const UI: u64 = 0x0500;
    pub const MESH: u64 = 0x0600;
    pub const SYSTEM: u64 = 0x0700;
    pub const ABILITY: u64 = 0x0800;
    pub const HW: u64 = 0x0900;
    pub const MODE: u64 = 0x0A00;
    pub const RING: u64 = 0x0B00;
    pub const CELL: u64 = 0x0C00;
    pub const NET: u64 = 0x0D00;
    pub const SOUND: u64 = 0x0E00;
}

/// One call, as `veil.h` and `veil.def` describe it.
#[derive(Clone, Copy, Debug)]
pub struct CallInfo {
    /// The function `veil.dll` exports, which C and Rust apps call.
    pub export: &'static str,
    /// The system call number.
    pub number: u64,
    /// The C return type.
    pub ret: &'static str,
    /// The C parameter list, without parentheses.
    pub params: &'static str,
    /// How many arguments the call takes.
    pub args: u8,
    /// Its documentation, one line per `///` line.
    pub doc: &'static str,
}

macro_rules! veil_calls {
    ($( $(#[doc = $doc:literal])* $name:ident = $area:ident + $n:literal,
        $export:literal, $ret:literal, ($params:literal, $args:literal); )*) => {
        /// The call numbers.
        pub mod call {
            $( $(#[doc = $doc])* pub const $name: u64 = crate::VEIL_BASE + crate::area::$area + $n; )*
        }
        /// Every call, in number order.
        pub const CALLS: &[CallInfo] = &[
            $( CallInfo {
                export: $export,
                number: call::$name,
                ret: $ret,
                params: $params,
                args: $args,
                doc: concat!($($doc, "\n"),*),
            }, )*
        ];
    };
}

veil_calls! {
    /// Ends the process with `code`. Never returns.
    EXIT = PROCESS + 0x00, "veil_exit", "VeilStatus", ("int32_t code", 1);
    /// Reserves and commits `size` bytes (rounded up to whole pages, zeroed)
    /// with `protect` (VEIL_PROT_*, always including VEIL_PROT_READ) and
    /// writes their address to `*out`. Writable and executable together is
    /// refused (VEIL_DENIED) where the app's mode enforces W^X. With
    /// VEIL_MEM_SECRET (the sec.secret grant; not with VEIL_PROT_EXECUTE) the
    /// memory is secret: no other program can read or write it, even in
    /// Performance Mode, it is left out of logs and crash reports, and it
    /// reads as zero after a switch to Security Mode (keep only what can be
    /// made again). While the perf.memory grant is in force, `size` of 2 MiB
    /// or more is placed on a 2 MiB boundary and each whole 2 MiB of it is
    /// one 2 MiB page, where the memory has free 2 MiB runs left.
    MEM_ALLOC = PROCESS + 0x01, "veil_mem_alloc", "VeilStatus", ("uint64_t size, uint32_t protect, void **out", 3);
    /// Frees a region `veil_mem_alloc` gave, by its address.
    MEM_FREE = PROCESS + 0x02, "veil_mem_free", "VeilStatus", ("void *base", 1);
    /// Changes the protection of the pages covering `base .. base + size`
    /// (`base` page-aligned, the range inside one region `veil_mem_alloc`
    /// gave) to `protect`, as for `veil_mem_alloc`.
    MEM_PROTECT = PROCESS + 0x03, "veil_mem_protect", "VeilStatus", ("void *base, uint64_t size, uint32_t protect", 3);
    /// Seals the pages covering `base .. base + size` (`base` page-aligned,
    /// inside one region `veil_mem_alloc` gave or the app's own image): their
    /// protection can't change again and they can't be freed, until the app
    /// ends, in either mode. Pages writable and executable together can't be
    /// sealed (VEIL_DENIED). Needs the sec.seal grant.
    MEM_SEAL = PROCESS + 0x04, "veil_mem_seal", "VeilStatus", ("void *base, uint64_t size", 2);
    /// Writes what the app's memory is now to `*out` (set `out->size` to
    /// sizeof(VeilMemStats) first): bytes in, bytes of them in 2 MiB pages,
    /// pages brought in by a fault so far, and whether perf.memory is in
    /// force (VEIL_MEM_UP_FRONT). Needs no ability.
    MEM_STATS = PROCESS + 0x05, "veil_mem_stats", "VeilStatus", ("VeilMemStats *out", 1);

    /// Opens the file at `path` (UTF-8, `path_len` bytes, `/`-separated;
    /// relative to the app's own folder unless it starts with `/`) with
    /// `flags` (VEIL_OPEN_*) and writes its handle to `*out`. Reading needs
    /// the files.read ability; writing, creating or emptying files.write
    /// (VEIL_DENIED, logged, without them), in the app's folder too.
    /// `vault:name` names a file in the app's vault (VEIL_VAULT_PREFIX,
    /// sec.vault): it also needs the sec.vault grant in force and a
    /// signed-in user; VEIL_DAMAGED if it fails its integrity check.
    FILE_OPEN = FILE + 0x00, "veil_file_open", "VeilStatus", ("const char *path, uint64_t path_len, uint32_t flags, VeilHandle *out", 4);
    /// Reads up to `len` bytes at byte `offset` of the file into `buf` and
    /// writes how many were read to `*done` (0 at the end of the file;
    /// `done` may be null).
    /// Positional, so a crew's workers can read one file at once.
    FILE_READ = FILE + 0x01, "veil_file_read", "VeilStatus", ("VeilHandle file, uint64_t offset, void *buf, uint64_t len, uint64_t *done", 5);
    /// Writes `len` bytes from `buf` at byte `offset` of the file, growing it
    /// if needed, and writes how many were written to `*done` (may be null).
    FILE_WRITE = FILE + 0x02, "veil_file_write", "VeilStatus", ("VeilHandle file, uint64_t offset, const void *buf, uint64_t len, uint64_t *done", 5);
    /// Closes a handle.
    FILE_CLOSE = FILE + 0x03, "veil_file_close", "VeilStatus", ("VeilHandle file", 1);
    /// Describes the file or folder at `path` (as for `veil_file_open`) in
    /// `*info` (set `info->size` to `sizeof(VeilFileInfo)` first). Needs
    /// files.read (and, for `vault:name`, sec.vault: the length is the
    /// app's bytes, not what the disk holds).
    FILE_STAT = FILE + 0x04, "veil_file_stat", "VeilStatus", ("const char *path, uint64_t path_len, VeilFileInfo *info", 3);
    /// Puts what was written to the file on the disk before returning:
    /// for an app whose files are written back (perf.writeback, or a
    /// scratch folder), the moments it needs them durable.
    FILE_SYNC = FILE + 0x05, "veil_file_sync", "VeilStatus", ("VeilHandle file", 1);
    /// Marks the folder at `path` (inside the app's own folder, not the
    /// folder itself) as scratch until the app ends: files in it hold
    /// what the app can make again (caches, temporary files), so they are
    /// written back, not through, even in Security Mode. Needs files.write.
    FILE_SCRATCH = FILE + 0x06, "veil_file_scratch", "VeilStatus", ("const char *path, uint64_t path_len", 2);
    /// Lists the folder at `path` (as for `veil_file_open`; "." is the app's
    /// own): writes up to `max` of what is in it, from entry number `first`
    /// on, to `out` (an array; set `out[0].size` to sizeof(VeilFileEntry)
    /// first), and returns how many it wrote: 0 when there are no more. The
    /// entries are in the order of their names, capitals or not. Each call
    /// reads the folder again, so a file made or deleted between two calls
    /// can shift the ones after it. Needs files.read. VEIL_NOT_FOUND if
    /// there's no such folder, VEIL_INVALID_ARGUMENT if it's a file. The
    /// app's vault can't be listed.
    FILE_LIST = FILE + 0x07, "veil_file_list", "VeilStatus", ("const char *path, uint64_t path_len, uint64_t first, VeilFileEntry *out, uint64_t max", 5);
    /// Writes `len` bytes of UTF-8 text to the app's console: its terminal
    /// window, or, for an app with none (`console = false`), the kernel log
    /// as `[NATIVE <pid>] text` (DMESG in the terminal shows it).
    CONSOLE_WRITE = FILE + 0x80, "veil_console_write", "VeilStatus", ("const char *text, uint64_t len", 2);

    /// Starts a thread running `entry(arg, 0)` and writes its handle to
    /// `*out`. `cpu` is VEIL_CPU_ANY (the kernel picks the least busy CPU)
    /// or a CPU number, which pins the thread there for its life: that needs
    /// the crew ability, and CPU 0 (the desktop's) also crew.all_cpus. A
    /// thread ends when `entry` returns (with what it returns as its code)
    /// or calls `veil_thread_exit`; the app ends when its last thread does,
    /// or when any thread calls `veil_exit`. Join or detach every handle.
    THREAD_START = THREAD + 0x00, "veil_thread_start", "VeilStatus", ("VeilThreadFn entry, void *arg, uint32_t cpu, VeilHandle *out", 4);
    /// Ends the calling thread with `code`. Never returns.
    THREAD_EXIT = THREAD + 0x01, "veil_thread_exit", "VeilStatus", ("uint32_t code", 1);
    /// Waits up to `timeout_ms` (VEIL_WAIT_FOREVER: no limit) for a thread
    /// to end, writes its code to `*code` (may be null) and closes the
    /// handle. VEIL_TIMEOUT leaves the handle open.
    THREAD_JOIN = THREAD + 0x02, "veil_thread_join", "VeilStatus", ("VeilHandle thread, uint64_t timeout_ms, uint32_t *code", 3);
    /// Closes a thread's handle without waiting; the thread runs on.
    THREAD_DETACH = THREAD + 0x03, "veil_thread_detach", "VeilStatus", ("VeilHandle thread", 1);
    /// The number of the CPU the calling thread runs on (0 or more).
    THREAD_CPU = THREAD + 0x04, "veil_thread_cpu", "VeilStatus", ("void", 0);
    /// Gives the rest of the thread's time slice to another thread on its
    /// CPU, if one is waiting.
    THREAD_YIELD = THREAD + 0x05, "veil_thread_yield", "VeilStatus", ("void", 0);
    /// Starts a crew: one thread pinned to each CPU of `spec->cpus` (0: every
    /// CPU the app may use, as `veil_sys_topology` lists them), lowest CPU
    /// first, each running `spec->entry(spec->arg, worker)` with its worker
    /// number 0, 1, .... Writes the crew's handle to `*out` and returns how
    /// many workers it has (0 when the app may use no CPU but the one
    /// running it). Needs the crew ability; CPU 0 also needs crew.all_cpus.
    /// Most apps use the crew functions below instead, which run one.
    CREW_CREATE = THREAD + 0x10, "veil_crew_create", "VeilStatus", ("const VeilCrewSpec *spec, VeilHandle *out", 2);
    /// Waits for every worker of a crew to return (tell them to first), then
    /// closes its handle.
    CREW_DESTROY = THREAD + 0x11, "veil_crew_destroy", "VeilStatus", ("VeilHandle crew", 1);

    /// If `*addr` still holds `expected`, sleeps until `veil_wake` on the
    /// same address or `timeout_ms` passes (VEIL_WAIT_FOREVER: no limit).
    /// VEIL_OK when woken or when `*addr` had already changed, VEIL_TIMEOUT
    /// when the time ran out. A wake can come for no reason: check again.
    /// `addr` must be 4-byte aligned.
    WAIT = SYNC + 0x00, "veil_wait", "VeilStatus", ("const volatile uint32_t *addr, uint32_t expected, uint64_t timeout_ms", 3);
    /// Wakes up to `count` threads sleeping in `veil_wait` on `addr` and
    /// returns how many it woke.
    WAKE = SYNC + 0x01, "veil_wake", "VeilStatus", ("const volatile uint32_t *addr, uint32_t count", 2);

    /// Opens a window whose content the app's VSH scripts define (its
    /// manifest's `ui` scripts, then the user's override for the app) and
    /// writes its handle to `*out`. `spec->width` and `spec->height` are the
    /// content's size (0: 480 x 360), `spec->title` its title (empty: the
    /// app's name). The scripts' `start` event has run when it returns. Needs
    /// ui.script; the user's override applies only with ui.user_script.
    UI_OPEN = UI + 0x00, "veil_ui_open", "VeilStatus", ("const VeilWindowSpec *spec, VeilHandle *out", 2);
    /// Closes a window and its handle.
    UI_CLOSE = UI + 0x01, "veil_ui_close", "VeilStatus", ("VeilHandle window", 1);
    /// Sets the window's script variable `name` (letters, digits and `_`,
    /// not starting with a digit; not THEME or APP_THEME) to `*value`: live
    /// properties that read it update on their own. Kept across
    /// `veil_ui_reload`.
    UI_SET = UI + 0x02, "veil_ui_set", "VeilStatus", ("VeilHandle window, const char *name, uint64_t name_len, const VeilValue *value", 4);
    /// Waits up to `timeout_ms` (0: don't wait; VEIL_WAIT_FOREVER: no limit)
    /// for the window's next event and writes it to `*event` (set
    /// `event->size` to sizeof(VeilUiEvent) first). VEIL_TIMEOUT when none
    /// came. Events: a script's `emit(name, value)`, the close button, a
    /// canvas's size, a key, a script error, a reload, the pointer on a
    /// canvas.
    UI_NEXT_EVENT = UI + 0x03, "veil_ui_next_event", "VeilStatus", ("VeilHandle window, VeilUiEvent *event, uint64_t timeout_ms", 3);
    /// Loads the window's scripts again from their files (the app's, then
    /// the user's override), keeping the variables `veil_ui_set` set, and
    /// runs `start`. A VEIL_UI_EVENT_RELOADED event follows.
    UI_RELOAD = UI + 0x04, "veil_ui_reload", "VeilStatus", ("VeilHandle window", 1);
    /// Writes the size, in pixels, of the canvas element whose `id` is
    /// `id[0 .. id_len]` to `*info` (set `info->size` to
    /// sizeof(VeilCanvasInfo) first). 0 x 0 while it isn't shown.
    UI_CANVAS_INFO = UI + 0x05, "veil_ui_canvas_info", "VeilStatus", ("VeilHandle window, const char *id, uint64_t id_len, VeilCanvasInfo *info", 4);
    /// Shows `*image` in the canvas element whose `id` is `id[0 .. id_len]`,
    /// its top-left at the canvas's top-left, 1:1 and cut to the canvas. The
    /// pixels are copied: the app may change or free them once this returns.
    UI_CANVAS_PRESENT = UI + 0x06, "veil_ui_canvas_present", "VeilStatus", ("VeilHandle window, const char *id, uint64_t id_len, const VeilImage *image", 4);
    /// Sets the text of the window's `field` element whose `id` is `id`
    /// (UTF-8, one line: control characters are left out, and what is past
    /// its `max_length` is cut), the caret at its end. No FIELD event comes
    /// of it. An empty text clears it (a secure field after its text was
    /// used). VEIL_NOT_FOUND if there's no such field.
    UI_FIELD_SET = UI + 0x07, "veil_ui_field_set", "VeilStatus", ("VeilHandle window, const char *id, uint64_t id_len, const char *text, uint64_t text_len", 5);
    /// Copies the clipboard's text (UTF-8, a newline between lines, no NUL) to
    /// `buf` and its length in bytes to `*len`. VEIL_TOO_SMALL if it is more
    /// than `cap`: `*len` says how much, and nothing is copied (so `cap` 0
    /// asks for the length). VEIL_NOT_FOUND if there's no text on it. Needs
    /// ui.clipboard, and that one of the app's windows is the one the user
    /// is in (has the keyboard): VEIL_DENIED otherwise.
    CLIPBOARD_GET = UI + 0x08, "veil_clipboard_get", "VeilStatus", ("char *buf, uint64_t cap, uint64_t *len", 3);
    /// Puts `len` bytes of text (UTF-8, at most VEIL_CLIPBOARD_MAX) on the
    /// clipboard, for any program to paste; `len` 0 empties it. Needs what
    /// `veil_clipboard_get` does.
    CLIPBOARD_SET = UI + 0x09, "veil_clipboard_set", "VeilStatus", ("const char *text, uint64_t len", 2);

    /// Sends one piece of work, a mesh kernel of the app's own exe, to a
    /// paired node and writes the job's handle to `*out`. The kernel is the
    /// exe's export `job->export` (see VeilMeshKernelFn), run there in a
    /// fresh process with no abilities on `job->input`. Needs the mesh
    /// ability. VEIL_RUN_LOCALLY when no node can take it now: run it here.
    /// Most apps use veil_crew_for_each_mesh, which does all of this.
    MESH_SUBMIT = MESH + 0x00, "veil_mesh_submit", "VeilStatus", ("const VeilMeshJob *job, VeilHandle *out", 2);
    /// Waits up to `timeout_ms` (0: don't wait; VEIL_WAIT_FOREVER: no
    /// limit) for a job to end and describes how in `*result` (set
    /// `result->size` to sizeof(VeilMeshResult) first). VEIL_TIMEOUT while
    /// it runs. A job that FAILED (the node dropped, timed out, refused it,
    /// or the kernel failed there) must be run here.
    MESH_WAIT = MESH + 0x01, "veil_mesh_wait", "VeilStatus", ("VeilHandle job, uint64_t timeout_ms, VeilMeshResult *result", 3);
    /// Copies a DONE job's output (`result.output_len` bytes) to `buf` and
    /// closes the handle. VEIL_TOO_SMALL, leaving it open, if `len` is less.
    MESH_READ = MESH + 0x02, "veil_mesh_read", "VeilStatus", ("VeilHandle job, void *buf, uint64_t len", 3);
    /// Closes a job's handle; a job still running is called off.
    MESH_CLOSE = MESH + 0x03, "veil_mesh_close", "VeilStatus", ("VeilHandle job", 1);
    /// Adds `len` bytes to the output of the mesh kernel this process runs
    /// (on the node it was sent to). Kernels reach it through their
    /// VeilMeshSink, never directly; any other process gets
    /// VEIL_INVALID_ARGUMENT.
    MESH_OUTPUT = MESH + 0x04, "veil_mesh_output", "VeilStatus", ("const void *data, uint64_t len", 2);
    /// Says that work for paired nodes is coming: wakes those asleep that
    /// work may wake, and waits up to `timeout_ms` (0: don't wait;
    /// VEIL_WAIT_FOREVER: until each is up or didn't answer, 45 s) for them.
    /// Writes how many nodes can take work now to `*ready`, which may be
    /// NULL. Waking takes 10 to 20 s, so call it as soon as the app knows,
    /// with 0 if it has something to do meanwhile; work that starts before
    /// they're up still shares what is left with them. VEIL_TIMEOUT, with
    /// `*ready` written, while some are still waking. Needs the mesh
    /// ability. VEIL_RUN_LOCALLY when the user doesn't let the app send
    /// work. Since ABI 1.14.
    MESH_PREPARE = MESH + 0x05, "veil_mesh_prepare", "VeilStatus", ("uint64_t timeout_ms, uint32_t *ready", 2);

    /// Writes the kernel's ABI version (major << 16 | minor) to `*out`.
    SYS_VERSION = SYSTEM + 0x00, "veil_sys_version", "VeilStatus", ("uint32_t *out", 1);
    /// 1 if the kernel does call `number` (a VEIL_CALL_* value), else 0.
    SYS_HAS = SYSTEM + 0x01, "veil_sys_has", "VeilStatus", ("uint64_t number", 1);
    /// Describes the CPUs in `*out` (set `out->size` to
    /// sizeof(VeilTopology) first): how many, which the app may pin threads
    /// to, and which share a core (SMT siblings) or a package.
    SYS_TOPOLOGY = SYSTEM + 0x02, "veil_sys_topology", "VeilStatus", ("VeilTopology *out", 1);
    /// Writes the time since the machine started, in nanoseconds, to `*ns`.
    /// It only goes forward, so differences time things.
    SYS_CLOCK = SYSTEM + 0x03, "veil_sys_clock", "VeilStatus", ("uint64_t *ns", 1);

    /// Describes the devices of `hw_class` (VEIL_HW_CPU) behind the logical
    /// one, one VeilHwDevice each: set `out[0].size` to sizeof(VeilHwDevice)
    /// first, the size of every entry. Writes up to `capacity` entries and
    /// the number there are to `*count`; VEIL_TOO_SMALL when that is more
    /// than `capacity` (the first `capacity` are written). Needs the
    /// hw.inspect ability. VEIL_HW_GPU is VEIL_NOT_IMPLEMENTED until VEILOS
    /// lists GPUs.
    HW_LIST = HW + 0x00, "veil_hw_list", "VeilStatus", ("uint32_t hw_class, VeilHwDevice *out, uint64_t capacity, uint64_t *count", 4);
    /// Asks to run on the devices `*request` describes (an objective,
    /// requirements, preferences, a spread) and writes the set granted to
    /// `*granted` (set `granted->size` first). The user's APP_PLACEMENT
    /// beats the request: the set is chosen inside theirs, with their
    /// objective. VEIL_NOT_FOUND, and nothing changes, when no device meets
    /// the requirements. New threads and crews use the set; threads already
    /// running stay where they are, and a running crew keeps its workers
    /// until veil_crew_shutdown.
    HW_PLACE = HW + 0x01, "veil_hw_place", "VeilStatus", ("const VeilPlaceRequest *request, VeilPlacement *granted", 2);
    /// Writes where the app runs now, for `hw_class`, to `*out` (set
    /// `out->size` first): the set, the objective and who chose it.
    HW_PLACEMENT = HW + 0x02, "veil_hw_placement", "VeilStatus", ("uint32_t hw_class, VeilPlacement *out", 2);

    /// Writes the mode the app runs in to `*out` (set `out->size` to
    /// sizeof(VeilModeInfo) first): its own (VEIL_MODE_SECURITY or
    /// VEIL_MODE_PERFORMANCE), the system's, whether it follows the system
    /// or the user holds it in its mode, the abilities in force, and the
    /// switch under way, if any, with the time left to answer it.
    MODE_GET = MODE + 0x00, "veil_mode_get", "VeilStatus", ("VeilModeInfo *out", 1);
    /// Waits up to `timeout_ms` (0: don't wait; VEIL_WAIT_FOREVER) for the
    /// next mode event and writes it to `*out` (set `out->size` first):
    /// VEIL_MODE_CHANGING (a switch is coming: get ready, then call
    /// veil_mode_ready before `deadline_ms` passes) or VEIL_MODE_CHANGED (the
    /// mode in force now and its abilities). VEIL_TIMEOUT if none came. An
    /// app with windows also gets both as VEIL_UI_EVENT_MODE.
    MODE_NEXT_EVENT = MODE + 0x01, "veil_mode_next_event", "VeilStatus", ("VeilModeEvent *out, uint64_t timeout_ms", 2);
    /// Answers the switch under way: the app is ready, and the new mode
    /// applies now instead of at the deadline. VEIL_NOT_FOUND when no switch
    /// is waiting for an answer (none came, or its deadline passed and it
    /// was applied without one).
    MODE_READY = MODE + 0x02, "veil_mode_ready", "VeilStatus", ("void", 0);

    /// Gives up `abilities` (VEIL_ABILITY_* bits) for good: in both modes,
    /// until the app ends, whatever its manifest says (for example
    /// files.write once its files are loaded). Handles already open lose
    /// what the dropped abilities allowed. Needs the sec.drop grant.
    ABILITY_DROP = ABILITY + 0x00, "veil_ability_drop", "VeilStatus", ("uint64_t abilities", 1);

    /// Asks the kernel whether the app is the package it was installed from
    /// (set `out->size` to sizeof(VeilSelfCheck) first): every file in its
    /// install record hashed again and compared, and every program file
    /// running in the process (its exe and DLLs; not /SYSTEM's) one of them.
    /// The answer is in `out->result` (VEIL_SELF_*). Program files can't be
    /// changed while they run, so VEIL_SELF_INTACT holds for them until
    /// the app ends; its other files can change after the call. Needs the
    /// sec.self_check grant.
    SELF_CHECK = ABILITY + 0x01, "veil_self_check", "VeilStatus", ("VeilSelfCheck *out", 1);

    /// Makes a submission and completion ring shared with the kernel
    /// (`*spec`; set `spec->size` first) and describes it in `*out` (set
    /// `out->size` first): its handle and where its header, entries and
    /// completions are mapped. The app adds VeilRingEntry requests and
    /// moves `sq_tail`; the kernel runs them in order and adds a
    /// VeilRingCompletion for each. With VEIL_RING_POLL a kernel thread on
    /// another CPU takes entries as they come (VEIL_RING_POLLING in
    /// `out->flags`; not on a machine with one CPU). Needs the perf.rings
    /// grant, so only in Performance Mode; at most VEIL_RING_MAX per app.
    RING_CREATE = RING + 0x00, "veil_ring_create", "VeilStatus", ("const VeilRingSpec *spec, VeilRingInfo *out", 2);
    /// Runs the ring's new entries (without a poller; with one, wakes it
    /// if it sleeps), then waits up to `timeout_ms` until at least
    /// `min_complete` completions are there to read. The number of entries
    /// this call ran. VEIL_TIMEOUT if the completions didn't come in time
    /// (the entries were still taken); VEIL_DENIED while perf.rings isn't
    /// in force (the ring is VEIL_RING_SUSPENDED: entries wait); VEIL_BUSY
    /// past the end of the completion ring (read some, then call again);
    /// VEIL_INVALID_ARGUMENT if `sq_tail` or `cq_head` is impossible.
    RING_ENTER = RING + 0x01, "veil_ring_enter", "VeilStatus", ("VeilHandle ring, uint32_t min_complete, uint64_t timeout_ms", 3);
    /// Stops the ring (its poller first), unmaps it and closes the handle.
    /// Entries not taken yet are never run.
    RING_DESTROY = RING + 0x02, "veil_ring_destroy", "VeilStatus", ("VeilHandle ring", 1);

    /// Starts a cell (`*spec`; set `spec->size` first): a process of its
    /// own running the app's export `spec->export_name`, as
    /// `int32_t cell(VeilCellStart *start)`, with only the abilities in
    /// `spec->abilities` (each one the app has in force; never sec.cells),
    /// and a memory limit. Writes its handle, its pid and the app's end of
    /// the channel between them to `*out` (set `out->size` first): talk to
    /// the cell with veil_cell_send and veil_cell_recv. The cell runs as
    /// the same user, in the app's mode, and loses what the app loses
    /// (a switch, a drop). It ends when it returns, when the app closes it,
    /// and when the app ends. Needs the sec.cells grant; at most
    /// VEIL_CELL_MAX at once.
    CELL_START = CELL + 0x00, "veil_cell_start", "VeilStatus", ("const VeilCellSpec *spec, VeilCellInfo *out", 2);
    /// Waits up to `timeout_ms` (0: don't wait; VEIL_WAIT_FOREVER) for the
    /// cell to end, and writes its exit code to `*code`: what its function
    /// returned, or the fault that ended it. VEIL_TIMEOUT if it still runs.
    CELL_WAIT = CELL + 0x01, "veil_cell_wait", "VeilStatus", ("VeilHandle cell, uint64_t timeout_ms, int32_t *code", 3);
    /// Ends the cell if it still runs, unmaps the app's end of the channel
    /// and closes the handle.
    CELL_CLOSE = CELL + 0x02, "veil_cell_close", "VeilStatus", ("VeilHandle cell", 1);

    /// Opens a socket: `kind` VEIL_NET_TCP or VEIL_NET_UDP. Its handle to
    /// `*out`. What it may reach past this machine is the app's: 127.x.x.x
    /// needs nothing; connecting, sending and looking names up need
    /// net.connect, listening needs net.bind, and with sec.endpoints in
    /// force only the endpoints the manifest declares can be reached
    /// (VEIL_DENIED for the rest). At most VEIL_NET_SOCKETS_MAX open.
    NET_OPEN = NET + 0x00, "veil_net_open", "VeilStatus", ("uint32_t kind, VeilHandle *out", 2);
    /// Gives the socket its local address and port (`addr->ip` 0.0.0.0:
    /// every address of this machine; 127.0.0.1: this machine only;
    /// `addr->port` 0: one chosen). A UDP socket bound to a network address
    /// with a port hears from outside: net.bind, the firewall and, with
    /// sec.endpoints, a declared `listen udp` endpoint. VEIL_IN_USE if the
    /// port is taken.
    NET_BIND = NET + 0x01, "veil_net_bind", "VeilStatus", ("VeilHandle sock, const VeilNetAddr *addr", 2);
    /// Connects a TCP socket to `*addr` (a UDP socket: sets where
    /// veil_net_send sends), waiting up to `timeout_ms` (0: start it and
    /// return; VEIL_WAIT_FOREVER: up to the system's limit of 21 s).
    /// VEIL_TIMEOUT while the attempt goes on: call again (with the same
    /// address) to wait for it, or poll for VEIL_NET_WRITE. VEIL_REFUSED,
    /// VEIL_UNREACHABLE; VEIL_DENIED by the app's abilities, its endpoints
    /// or the firewall. With perf.flows in force a connection to a declared
    /// endpoint is approved once here and the firewall's rules are skipped.
    NET_CONNECT = NET + 0x02, "veil_net_connect", "VeilStatus", ("VeilHandle sock, const VeilNetAddr *addr, uint64_t timeout_ms", 3);
    /// Listens for connections on a bound TCP socket (up to `backlog`
    /// waiting, at most VEIL_NET_BACKLOG_MAX). On a network address: as for
    /// veil_net_bind, with a `listen tcp` endpoint.
    NET_LISTEN = NET + 0x03, "veil_net_listen", "VeilStatus", ("VeilHandle sock, uint32_t backlog", 2);
    /// Waits up to `timeout_ms` for a connection to a listening socket:
    /// its new socket's handle to `*out` and the other side's address to
    /// `*peer` (may be NULL). VEIL_TIMEOUT if none came.
    NET_ACCEPT = NET + 0x04, "veil_net_accept", "VeilStatus", ("VeilHandle sock, uint64_t timeout_ms, VeilHandle *out, VeilNetAddr *peer", 4);
    /// Sends `len` bytes on a connected socket. TCP: waits up to
    /// `timeout_ms` for room, and returns how many were sent, all of them
    /// unless the time ran out first (VEIL_TIMEOUT only if none were). UDP:
    /// one datagram to the connected address. VEIL_RESET if the connection
    /// broke.
    NET_SEND = NET + 0x05, "veil_net_send", "VeilStatus", ("VeilHandle sock, const void *data, uint64_t len, uint64_t timeout_ms", 4);
    /// Sends one datagram of `len` bytes from a UDP socket to `*to`, never
    /// waiting, and returns `len`. Checked as veil_net_connect is (each
    /// address once while nothing changes, with perf.flows).
    NET_SEND_TO = NET + 0x06, "veil_net_send_to", "VeilStatus", ("VeilHandle sock, const void *data, uint64_t len, const VeilNetAddr *to", 4);
    /// Waits up to `timeout_ms` for data and returns how much was read, at
    /// most `cap` bytes, and where it came from to `*from` (may be NULL).
    /// TCP: 0 once the other side has finished sending. UDP: one datagram
    /// (the rest of a longer one is lost). VEIL_TIMEOUT if none came.
    NET_RECV = NET + 0x07, "veil_net_recv", "VeilStatus", ("VeilHandle sock, void *buf, uint64_t cap, uint64_t timeout_ms, VeilNetAddr *from", 5);
    /// Stops receiving (VEIL_NET_SHUT_READ), sending (VEIL_NET_SHUT_WRITE:
    /// the other side reads the end of the stream) or both.
    NET_SHUTDOWN = NET + 0x08, "veil_net_shutdown", "VeilStatus", ("VeilHandle sock, uint32_t how", 2);
    /// Closes the socket. A TCP connection's last data still goes out.
    NET_CLOSE = NET + 0x09, "veil_net_close", "VeilStatus", ("VeilHandle sock", 1);
    /// The socket's own address (`which` VEIL_NET_LOCAL) or the other
    /// side's (VEIL_NET_PEER) to `*out`.
    NET_ADDRESS = NET + 0x0A, "veil_net_address", "VeilStatus", ("VeilHandle sock, uint32_t which, VeilNetAddr *out", 3);
    /// Looks up the IPv4 addresses of the host name `name` (`name_len`
    /// bytes, at most VEIL_NET_NAME_MAX) and writes up to `max` of them to
    /// `out` (ports 0). How many it wrote. Needs net.connect; with
    /// sec.endpoints in force only a declared name is looked up, and the
    /// addresses found are the ones that name's endpoints reach. VEIL_NOT_FOUND
    /// if the name has none; VEIL_TIMEOUT if the DNS server didn't answer.
    NET_RESOLVE = NET + 0x0B, "veil_net_resolve", "VeilStatus", ("const char *name, uint64_t name_len, VeilNetAddr *out, uint32_t max", 4);
    /// Waits up to `timeout_ms` until one of the `count` sockets (at most
    /// VEIL_NET_POLL_MAX) is ready for what its `wanted` asks
    /// (VEIL_NET_READ, VEIL_NET_WRITE), and writes to each `got` what it is
    /// ready for (VEIL_NET_ERROR and VEIL_NET_HUP always count). How many
    /// have something; 0 if the time ran out.
    NET_POLL = NET + 0x0C, "veil_net_poll", "VeilStatus", ("VeilNetPoll *list, uint32_t count, uint64_t timeout_ms", 3);
    /// Writes the app's network rules and what they did to `*out` (set
    /// `out->size` to sizeof(VeilNetInfo) first): whether sec.endpoints and
    /// perf.flows are in force, how many endpoints it declared, and how many
    /// operations were approved by a declared endpoint without the firewall,
    /// checked by the firewall, and refused.
    NET_INFO = NET + 0x0D, "veil_net_info", "VeilStatus", ("VeilNetInfo *out", 1);

    /// Opens a stream of sound (`spec`: its rate, channels and bits) and
    /// writes its handle to `*out`. It plays what `veil_sound_write` queues,
    /// mixed with every other sound, until it is closed. Needs the
    /// sound.play ability. VEIL_NOT_FOUND if the computer has nothing to
    /// play on; VEIL_INVALID_ARGUMENT for a format it doesn't take;
    /// VEIL_NO_MEMORY past VEIL_SOUND_STREAMS_MAX at once. For a sound that
    /// is whole in memory, `veil_voice_play` is less work.
    SOUND_OPEN = SOUND + 0x00, "veil_sound_open", "VeilStatus", ("const VeilSoundSpec *spec, VeilHandle *out", 2);
    /// Queues samples: `len` bytes, a whole number of frames (a sample for
    /// each channel). Waits up to `timeout_ms` for room (0: queues what fits
    /// now) and writes how many bytes it queued to `*done` (may be null).
    /// VEIL_TIMEOUT if that isn't all of them.
    SOUND_WRITE = SOUND + 0x01, "veil_sound_write", "VeilStatus", ("VeilHandle stream, const void *data, uint64_t len, uint64_t timeout_ms, uint64_t *done", 5);
    /// Describes the stream now in `*out` (set `out->size` to
    /// sizeof(VeilSoundInfo) first): what is queued, the room left, and how
    /// much has come out of the speakers.
    SOUND_INFO = SOUND + 0x02, "veil_sound_info", "VeilStatus", ("VeilHandle stream, VeilSoundInfo *out", 2);
    /// Changes the stream: VEIL_SOUND_PAUSE, VEIL_SOUND_RESUME,
    /// VEIL_SOUND_FLUSH (what is queued is dropped), VEIL_SOUND_VOLUME
    /// (`value`: left | right << 32, each 0 to VEIL_SOUND_FULL) or
    /// VEIL_SOUND_RATE (`value`: frames a second, 100 to 200000: another
    /// speed and pitch). `value` is 0 for the first three.
    SOUND_CONTROL = SOUND + 0x03, "veil_sound_control", "VeilStatus", ("VeilHandle stream, uint32_t what, uint64_t value", 3);
    /// Closes the stream. What is still queued isn't played.
    SOUND_CLOSE = SOUND + 0x04, "veil_sound_close", "VeilStatus", ("VeilHandle stream", 1);
}

/// A function `veil.dll` exports that does its work in user mode, without a
/// system call (`veil.h` declares them after the calls).
#[derive(Clone, Copy, Debug)]
pub struct LibraryFn {
    pub export: &'static str,
    pub ret: &'static str,
    pub params: &'static str,
    pub doc: &'static str,
}

/// The crew runtime (NATIVE_ABI_DESIGN.md §4) and the voices, in `veil.dll` so
/// C and Rust apps share them. The crew runtime runs one crew per app, started
/// on first use: a worker pinned to each CPU the app may use, each with a deque
/// of pieces of work, taking from its own end and stealing from the others' (a core's SMT
/// sibling first) when it runs out, and sleeping in `veil_wait` when there
/// is nothing to steal.
///
/// A voice (`veil_voice_*`) is a sound that is whole in memory, played by a
/// stream ([`call::SOUND_OPEN`]) `veil.dll` fills. What fits is queued by the
/// caller itself, so a short sound starts at once; a thread of `veil.dll`'s,
/// which sleeps while nothing plays, queues the rest of a long one and closes
/// the voices that are done.
pub const LIBRARY: &[LibraryFn] = &[
    LibraryFn {
        export: "veil_crew_for_each",
        ret: "void",
        params: "uint64_t count, uint64_t grain, VeilRangeFn body, void *ctx",
        doc: " Runs `body(ctx, begin, end)` over pieces of `0 .. count` on the\n app's crew, and returns when every piece is done. A piece has at most\n `grain` items (0: chosen from `count` and the number of workers). Pieces\n run in any order, at the same time on different CPUs. Called from a\n piece, it runs nested work on the same crew.\n",
    },
    LibraryFn {
        export: "veil_crew_spawn",
        ret: "void",
        params: "VeilCrewGroup *group, VeilTaskFn task, void *ctx",
        doc: " Queues `task(ctx)` to run on the crew as part of `group` (zeroed\n before its first use, left where it is until `veil_crew_wait` on it\n returns). A task can spawn more into the same group.\n",
    },
    LibraryFn {
        export: "veil_crew_wait",
        ret: "void",
        params: "VeilCrewGroup *group",
        doc: " Returns once every task spawned into `group` has finished, helping to\n run them meanwhile when called from the crew.\n",
    },
    LibraryFn {
        export: "veil_crew_workers",
        ret: "uint32_t",
        params: "void",
        doc: " How many workers the app's crew has, starting it if it hasn't been. 0\n when the app may not start one (no crew ability, or no CPU it may use\n but the one running it): the crew functions then run everything on the\n calling thread.\n",
    },
    LibraryFn {
        export: "veil_crew_shutdown",
        ret: "VeilStatus",
        params: "void",
        doc: " Stops the app's crew once its work is done and waits for its workers\n to end. The next crew function starts it again. Not from a worker.\n",
    },
    LibraryFn {
        export: "veil_crew_for_each_mesh",
        ret: "VeilStatus",
        params: "const char *export_name, uint64_t export_len, VeilMeshKernelFn kernel, const VeilBytes *pieces, uint64_t count, VeilMeshDoneFn done, void *ctx",
        doc: " Runs the mesh kernel `kernel` (the app's export `export_name`) on every\n piece and calls `done(ctx, index, code, output, len, remote)` once for\n each, from any thread, in any order: `code` is what the kernel returned\n and `remote` is 1 when it ran on a paired node. Pieces run on the crew\n here; with the mesh ability, a paired node and the user's\n MESH_OFFLOAD_POLICY allowing it, some go to other machines too, and one\n a node fails (it dropped, timed out or refused) runs here instead. So a\n kernel must be pure: the same input always gives the same output.\n An output over VEIL_MESH_OUTPUT_MAX, or one memory ran out for, is\n reported with code VEIL_TOO_SMALL or VEIL_NO_MEMORY. Returns once every\n piece is reported: VEIL_OK, or VEIL_INVALID_ARGUMENT.\n",
    },
    LibraryFn {
        export: "veil_cell_send",
        ret: "VeilStatus",
        params: "VeilCellChannel *channel, uint32_t tag, const void *data, uint64_t len, uint64_t timeout_ms",
        doc: " Sends one message (`tag`, any value but VEIL_CELL_TAG_PAD, and `len`\n bytes, at most VEIL_CELL_MESSAGE_MAX(channel->pipe_size)) to the other\n end of a cell's channel: the app's end (VeilCellInfo) or the cell's\n (VeilCellStart). Waits up to `timeout_ms` for room. VEIL_TIMEOUT if\n there was none; VEIL_TOO_SMALL if the message can never fit; VEIL_GONE\n once the cell has ended. One thread at a time sends on a channel's end.\n",
    },
    LibraryFn {
        export: "veil_cell_recv",
        ret: "VeilStatus",
        params: "VeilCellChannel *channel, uint32_t *tag, void *buf, uint64_t cap, uint64_t *len, uint64_t timeout_ms",
        doc: " Takes the next message from the other end of a cell's channel,\n waiting up to `timeout_ms` for one: its tag to `*tag`, its bytes to\n `buf` and their number to `*len`. The bytes are copied out of the\n shared memory before it returns, so the other side can't change them\n afterwards; check them as input from a stranger all the same.\n VEIL_TOO_SMALL (`*len` says how big, the message stays) if `cap` is\n too small; VEIL_TIMEOUT if none came; VEIL_GONE once the cell has ended\n and everything it sent is read; VEIL_BROKEN if the other side wrote\n something impossible. One thread at a time receives on a channel's end.\n",
    },
    LibraryFn {
        export: "veil_voice_play",
        ret: "VeilStatus",
        params: "const VeilSoundClip *clip, uint32_t left, uint32_t right, uint32_t flags",
        doc: " Plays `clip` from its start, beside whatever else plays, and returns\n the voice's number (above 0). `left` and `right` are its volume, 0 to\n VEIL_SOUND_FULL. With VEIL_VOICE_LOOP it starts again at its end until\n it is stopped. The samples aren't copied: keep them as they are until\n the voice is done or `veil_voice_forget` is called. Needs sound.play.\n VEIL_NOT_FOUND if the computer has nothing to play on; VEIL_BUSY while\n VEIL_VOICES_MAX play.\n",
    },
    LibraryFn {
        export: "veil_voice_stop",
        ret: "void",
        params: "uint64_t voice",
        doc: " Stops a voice at once; 0 stops them all. One that is done is no error.\n",
    },
    LibraryFn {
        export: "veil_voice_forget",
        ret: "void",
        params: "const void *samples",
        doc: " Stops every voice that plays the clip whose `samples` these are: when\n it returns, the memory can be freed.\n",
    },
    LibraryFn {
        export: "veil_voice_volume",
        ret: "void",
        params: "uint64_t voice, uint32_t left, uint32_t right",
        doc: " Changes a voice's volume, 0 to VEIL_SOUND_FULL.\n",
    },
    LibraryFn {
        export: "veil_voice_playing",
        ret: "uint32_t",
        params: "uint64_t voice",
        doc: " Whether the voice is still playing: 1 or 0.\n",
    },
];

/// The function `veil.dll` exports for the kernel, not for apps: where every
/// thread after the first starts, as `VeilThreadStart(entry, arg, worker)`.
/// It calls `entry(arg, worker)` and ends the thread with what that returns.
pub const THREAD_START_EXPORT: &str = "VeilThreadStart";

/// The function `veil.dll` exports for mesh kernels run on another node,
/// not for apps: the `write` of the [`MeshSink`] such a kernel is given,
/// `VeilMeshOutput(ctx, data, len)`, which passes the bytes to
/// [`call::MESH_OUTPUT`].
pub const MESH_OUTPUT_EXPORT: &str = "VeilMeshOutput";

/// What `veil.dll` exports besides the calls: support code compilers call
/// on their own, which a native app can't get from a C runtime. `veil.h`
/// doesn't declare them.
///
/// `__chkstk`: the stack probe the compiler calls before a frame of 4 KiB
/// or more, so the stack's guard gap is never jumped over.
pub const RUNTIME_EXPORTS: &[&str] = &["__chkstk"];

/// The call named `export`, if there is one.
pub fn find_call(export: &str) -> Option<&'static CallInfo> {
    CALLS.iter().find(|c| c.export == export)
}

// =====================================================================
// -----| argument values and structures |-----
// =====================================================================

/// An open file, a thread or a crew. 0 is never a handle.
pub type Handle = u64;

/// `cpu` for [`call::THREAD_START`]: any CPU.
pub const CPU_ANY: u32 = u32::MAX;
/// A timeout of no limit (`veil_wait`, `veil_thread_join`).
pub const WAIT_FOREVER: u64 = u64::MAX;
/// The most CPUs [`Topology`] describes.
pub const MAX_CPUS: usize = 64;

/// What [`call::CREW_CREATE`] starts.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CrewSpec {
    /// `size_of::<CrewSpec>()`, set by the caller.
    pub size: u32,
    /// None defined yet: 0.
    pub flags: u32,
    /// Bit n: a worker on CPU n. 0: every CPU the app may use.
    pub cpus: u64,
    /// `uint32_t entry(void *arg, uint32_t worker)`.
    pub entry: u64,
    pub arg: u64,
}

/// `flags` in [`CpuInfo`].
pub mod cpu_flags {
    /// The app may pin threads to it.
    pub const ALLOWED: u16 = 1;
    /// CPU 0, which also runs the desktop.
    pub const BOOT: u16 = 2;
}

/// One CPU, in [`Topology`].
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CpuInfo {
    /// Its local APIC id.
    pub apic_id: u32,
    /// Its package (socket), core within the package, and its number among
    /// the hardware threads of that core (SMT siblings share a core).
    pub package: u16,
    pub core: u16,
    pub thread: u16,
    /// [`cpu_flags`] bits.
    pub flags: u16,
    pub reserved: u32,
}

/// What [`call::SYS_TOPOLOGY`] writes.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Topology {
    /// `size_of::<Topology>()`, set by the caller.
    pub size: u32,
    /// CPUs running: `cpus[0 .. count]` describe them.
    pub count: u32,
    /// Bit n: the app may pin threads to CPU n (crew ability, and CPU 0
    /// only with crew.all_cpus).
    pub allowed: u64,
    pub cpus: [CpuInfo; MAX_CPUS],
}

impl Default for Topology {
    fn default() -> Self {
        Topology { size: core::mem::size_of::<Topology>() as u32, count: 0, allowed: 0, cpus: [CpuInfo::default(); MAX_CPUS] }
    }
}

/// What [`call::HW_LIST`] lists and placement chooses among.
pub mod hw_class {
    pub const CPU: u32 = 1;
    /// Not listed yet (after WDDM W4, NATIVE_ABI_DESIGN.md §9).
    pub const GPU: u32 = 2;
}

/// How a device trades speed for power ([`HwDevice::power`]); the same
/// numbers as the [`placement`] objectives.
pub mod power_class {
    /// Every device of its class is the same kind (a CPU without
    /// performance and efficiency cores), or the kind isn't known.
    pub const UNIFORM: u8 = 0;
    pub const PERFORMANCE: u8 = 1;
    pub const EFFICIENCY: u8 = 2;
}

/// `flags` in [`HwDevice`].
pub mod hw_flags {
    /// Its power class is the one an admin set with `HW SIMULATE`, not the
    /// hardware's (for trying placement where the CPU has no hybrid cores).
    pub const SIMULATED: u32 = 1;
    /// CPU 0, which also runs the desktop.
    pub const BOOT: u32 = 2;
    /// The app may pin threads to it now (crew ability, and its placement).
    pub const ALLOWED: u32 = 4;
    /// It is in the app's placement.
    pub const PLACED: u32 = 8;
}

/// What a program on a CPU can use ([`HwDevice::features`],
/// [`HwFilter::features`]): the instructions, and for AVX and AVX-512 also
/// that VEILOS saves their registers.
pub mod cpu_feature {
    pub const SSE3: u64 = 1 << 0;
    pub const SSSE3: u64 = 1 << 1;
    pub const SSE4_1: u64 = 1 << 2;
    pub const SSE4_2: u64 = 1 << 3;
    pub const POPCNT: u64 = 1 << 4;
    pub const AES: u64 = 1 << 5;
    pub const PCLMULQDQ: u64 = 1 << 6;
    pub const RDRAND: u64 = 1 << 7;
    pub const AVX: u64 = 1 << 8;
    pub const F16C: u64 = 1 << 9;
    pub const FMA: u64 = 1 << 10;
    pub const AVX2: u64 = 1 << 11;
    pub const BMI1: u64 = 1 << 12;
    pub const BMI2: u64 = 1 << 13;
    pub const ADX: u64 = 1 << 14;
    pub const RDSEED: u64 = 1 << 15;
    pub const SHA: u64 = 1 << 16;
    pub const AVX512F: u64 = 1 << 17;
    pub const AVX512BW: u64 = 1 << 18;
    pub const AVX512VL: u64 = 1 << 19;
    pub const AVX512_VNNI: u64 = 1 << 20;
    pub const AVX_VNNI: u64 = 1 << 21;
    pub const VAES: u64 = 1 << 22;
    pub const GFNI: u64 = 1 << 23;

    pub const NAMES: &[(u64, &str)] = &[
        (SSE3, "sse3"), (SSSE3, "ssse3"), (SSE4_1, "sse4.1"), (SSE4_2, "sse4.2"), (POPCNT, "popcnt"),
        (AES, "aes"), (PCLMULQDQ, "pclmulqdq"), (RDRAND, "rdrand"), (AVX, "avx"), (F16C, "f16c"),
        (FMA, "fma"), (AVX2, "avx2"), (BMI1, "bmi1"), (BMI2, "bmi2"), (ADX, "adx"), (RDSEED, "rdseed"),
        (SHA, "sha"), (AVX512F, "avx512f"), (AVX512BW, "avx512bw"), (AVX512VL, "avx512vl"),
        (AVX512_VNNI, "avx512vnni"), (AVX_VNNI, "avxvnni"), (VAES, "vaes"), (GFNI, "gfni"),
    ];
}

/// One device behind a logical one ([`call::HW_LIST`]).
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HwDevice {
    /// `size_of::<HwDevice>()`, set by the caller in the first entry.
    pub size: u32,
    /// A [`hw_class`] value.
    pub class: u32,
    /// Its number: bit `index` stands for it in a device set (for a CPU,
    /// its CPU number, as in [`Topology`]).
    pub index: u32,
    /// A [`power_class`] value.
    pub power: u32,
    /// [`hw_flags`] bits.
    pub flags: u32,
    pub reserved: u32,
    /// Per class: [`cpu_feature`] bits for a CPU.
    pub features: u64,
    /// Bytes of its own memory (0 for a CPU).
    pub memory: u64,
    /// Its base and highest clock, MHz (0: not known).
    pub base_mhz: u32,
    pub max_mhz: u32,
    /// Its generation: for a CPU the display family and model.
    pub family: u32,
    pub model: u32,
    /// A hybrid CPU's core model (CPUID leaf 0x1A), else 0.
    pub native_model: u32,
    /// CPU: its local APIC id, package, core and hardware thread, as in
    /// [`CpuInfo`].
    pub apic_id: u32,
    pub package: u16,
    pub core: u16,
    pub thread: u16,
    pub reserved2: u16,
    /// CPU: the CPUs sharing its core (SMT), its L2 and its L3 cache, itself
    /// included (0: not known).
    pub smt_siblings: u64,
    pub l2_siblings: u64,
    pub l3_siblings: u64,
    pub l2_kib: u32,
    pub l3_kib: u32,
    /// Its maker and name, UTF-8, NUL-padded ("GenuineIntel").
    pub vendor: [u8; 16],
    pub name: [u8; 48],
}

impl Default for HwDevice {
    fn default() -> Self {
        // SAFETY: all integers and byte arrays: zero is a valid value.
        let mut d: HwDevice = unsafe { core::mem::zeroed() };
        d.size = core::mem::size_of::<HwDevice>() as u32;
        d
    }
}

/// Which devices a placement may use ([`PlaceRequest`]); a field left 0
/// doesn't narrow anything.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct HwFilter {
    /// Bit n: device n only.
    pub devices: u64,
    /// Only devices of this [`power_class`] (PERFORMANCE or EFFICIENCY).
    pub power: u32,
    pub reserved: u32,
    /// Only devices with every one of these features.
    pub features: u64,
}

/// `spread` in [`PlaceRequest`].
pub mod spread {
    /// Every matching device, the work split between them.
    pub const ALL: u32 = 0;
    /// The single best match.
    pub const ONE: u32 = 1;
}

/// The most preferences a [`PlaceRequest`] holds.
pub const PREFER_MAX: usize = 4;

/// What [`call::HW_PLACE`] asks for.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PlaceRequest {
    /// `size_of::<PlaceRequest>()`, set by the caller.
    pub size: u32,
    /// A [`hw_class`] value: CPU (GPU sets come later).
    pub class: u32,
    /// A [`placement`] value.
    pub objective: u32,
    /// A [`spread`] value.
    pub spread: u32,
    /// Met, or the request fails (VEIL_NOT_FOUND).
    pub require: HwFilter,
    /// How many of `prefer` are used.
    pub prefer_count: u32,
    /// [`place_request`] bits.
    pub flags: u32,
    /// Used in order where they leave a device, skipped where they don't.
    pub prefer: [HwFilter; PREFER_MAX],
}

impl Default for PlaceRequest {
    fn default() -> Self {
        PlaceRequest {
            size: core::mem::size_of::<PlaceRequest>() as u32,
            class: hw_class::CPU,
            objective: placement::DEFAULT,
            spread: spread::ALL,
            require: HwFilter::default(),
            prefer_count: 0,
            flags: 0,
            prefer: [HwFilter::default(); PREFER_MAX],
        }
    }
}

/// Who chose an app's placement ([`Placement::source`]).
pub mod place_source {
    /// Nobody: every CPU, as for any program.
    pub const NONE: u32 = 0;
    /// The manifest's `placement`.
    pub const MANIFEST: u32 = 1;
    /// The app, with [`super::call::HW_PLACE`].
    pub const APP: u32 = 2;
    /// The user's APP_PLACEMENT (it beats the app's own choice).
    pub const USER: u32 = 3;
}

/// `flags` in [`PlaceRequest`].
pub mod place_request {
    /// Reserve the CPUs chosen (the perf.cores grant, in Performance Mode):
    /// no other program's thread, kernel work or device interrupt runs on
    /// them while the app holds them. Only CPUs nothing else runs on now
    /// are chosen (VEIL_BUSY if none is), never CPU 0, and at least one
    /// other CPU is left for everything else. With VEIL_SPREAD_ONE one CPU,
    /// else every one that qualifies. A placement without this flag, the
    /// app ending, or a switch to Security Mode gives them back.
    pub const RESERVE: u32 = 1;
}

/// `flags` in [`Placement`].
pub mod place_flags {
    /// The objective asked for a kind of core the CPU doesn't have (it has
    /// no performance and efficiency cores): every core of the set is used.
    pub const NO_SUCH_KIND: u32 = 1;
    /// A preference matched nothing and was skipped.
    pub const PREFERENCE_SKIPPED: u32 = 2;
    /// The cores' kinds are `HW SIMULATE`'s, not the hardware's.
    pub const SIMULATED: u32 = 4;
    /// The CPUs are reserved for the app ([`super::place_request::RESERVE`]).
    pub const RESERVED: u32 = 8;
}

/// Where an app runs ([`call::HW_PLACE`], [`call::HW_PLACEMENT`]).
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Placement {
    /// `size_of::<Placement>()`, set by the caller.
    pub size: u32,
    pub class: u32,
    /// Bit n: device n. New threads start on these; crews are made of them.
    pub devices: u64,
    /// The [`placement`] objective in force (the user's, when they chose).
    pub objective: u32,
    /// A [`place_source`] value.
    pub source: u32,
    /// [`place_flags`] bits.
    pub flags: u32,
    pub reserved: u32,
}

impl Default for Placement {
    fn default() -> Self {
        Placement { size: core::mem::size_of::<Placement>() as u32, class: hw_class::CPU, devices: 0, objective: 0, source: 0, flags: 0, reserved: 0 }
    }
}

/// Security Mode or Performance Mode (§10).
pub mod mode {
    pub const SECURITY: u32 = 0;
    pub const PERFORMANCE: u32 = 1;
    /// [`super::ModeInfo::switching_to`]: no switch under way.
    pub const NONE: u32 = u32::MAX;
}

/// [`ModeInfo::how`]: why the app is in its mode.
pub mod mode_how {
    /// It follows the system's mode.
    pub const FOLLOWS: u32 = 0;
    /// The user holds it in its mode, whatever the system's ("Open in
    /// Security Mode", or "stay" when the system switched).
    pub const HELD: u32 = 1;
}

/// [`ModeEvent::kind`].
pub mod mode_event {
    /// A switch is coming: `to`, and `deadline_ms` to get ready in.
    pub const CHANGING: u32 = 1;
    /// The mode in force now (`to`), with its `abilities`.
    pub const CHANGED: u32 = 2;
}

/// [`ModeEvent::flags`] of a CHANGED event.
pub mod mode_flags {
    /// The app answered (veil_mode_ready) before the deadline.
    pub const ANSWERED: u32 = 1;
    /// The deadline passed first: the new profile was applied anyway, and
    /// the grants of the old one taken away.
    pub const FORCED: u32 = 2;
    /// The switch was called off (the system went back before it applied,
    /// or the user kept the app in its mode): `to` equals `from`.
    pub const CANCELLED: u32 = 4;
}

/// What [`call::MODE_GET`] writes.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ModeInfo {
    /// `size_of::<ModeInfo>()`, set by the caller.
    pub size: u32,
    /// The app's mode (a [`mode`] value), whose profile is in force.
    pub mode: u32,
    /// The system's mode.
    pub system: u32,
    /// A [`mode_how`] value.
    pub how: u32,
    /// The abilities in force ([`ability`] bits).
    pub abilities: u64,
    /// The mode a switch under way goes to, or [`mode::NONE`].
    pub switching_to: u32,
    pub reserved: u32,
    /// Milliseconds left to answer that switch (0 with none).
    pub deadline_ms: u64,
}

impl Default for ModeInfo {
    fn default() -> Self {
        ModeInfo { size: core::mem::size_of::<ModeInfo>() as u32, mode: 0, system: 0, how: 0, abilities: 0, switching_to: mode::NONE, reserved: 0, deadline_ms: 0 }
    }
}

/// What [`call::MODE_NEXT_EVENT`] writes.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ModeEvent {
    /// `size_of::<ModeEvent>()`, set by the caller.
    pub size: u32,
    /// A [`mode_event`] value.
    pub kind: u32,
    /// The mode it comes from and goes to (CHANGED: is now in).
    pub from: u32,
    pub to: u32,
    /// CHANGED: [`mode_flags`] bits.
    pub flags: u32,
    pub reserved: u32,
    /// Numbers the switch: its CHANGING and CHANGED events carry the same.
    pub serial: u64,
    /// CHANGING: the milliseconds it has to answer.
    pub deadline_ms: u64,
    /// CHANGED: the abilities in force now ([`ability`] bits).
    pub abilities: u64,
}

impl Default for ModeEvent {
    fn default() -> Self {
        ModeEvent { size: core::mem::size_of::<ModeEvent>() as u32, kind: 0, from: 0, to: 0, flags: 0, reserved: 0, serial: 0, deadline_ms: 0, abilities: 0 }
    }
}

/// What the crew runtime's `veil_crew_spawn` / `veil_crew_wait` share.
/// Zeroed before its first use.
#[repr(C)]
#[derive(Debug, Default)]
pub struct CrewGroup {
    /// Tasks spawned and not finished (a waiter sleeps on its low half).
    pub pending: core::sync::atomic::AtomicU64,
    pub reserved: [u32; 2],
}

/// `protect` for the memory calls.
pub mod prot {
    pub const READ: u32 = 1;
    pub const WRITE: u32 = 2;
    pub const EXECUTE: u32 = 4;
    /// [`super::call::MEM_ALLOC`] only: secret memory (sec.secret).
    pub const SECRET: u32 = 0x100;
}

/// `flags` for [`call::FILE_OPEN`]. Without CREATE the file must exist.
pub mod open {
    pub const READ: u32 = 1;
    pub const WRITE: u32 = 2;
    /// Create the file if it doesn't exist.
    pub const CREATE: u32 = 4;
    /// Empty the file on opening (needs WRITE).
    pub const TRUNCATE: u32 = 8;
    /// With CREATE: fail with ALREADY_EXISTS if it exists.
    pub const EXCLUSIVE: u32 = 16;
    pub const ALL: u32 = READ | WRITE | CREATE | TRUNCATE | EXCLUSIVE;
}

/// A path for [`call::FILE_OPEN`] or [`call::FILE_STAT`] that starts with
/// this names a file in the app's vault (sec.vault): `vault:notes.txt`. The
/// rest is one name (no `/`, not `.` or `..`, at most
/// [`VAULT_NAME_MAX`] bytes), told apart by case. The vault is one folder,
/// kept encrypted by a key only this app, for the signed-in user, opens.
pub const VAULT_PREFIX: &str = "vault:";
/// The longest name after [`VAULT_PREFIX`], in bytes.
pub const VAULT_NAME_MAX: usize = 255;
/// The largest file a vault holds, in bytes (1 GiB).
pub const VAULT_FILE_MAX: u64 = 1 << 30;

/// `kind` in [`FileInfo`].
pub mod file_kind {
    pub const FILE: u32 = 1;
    pub const FOLDER: u32 = 2;
}

/// What [`call::FILE_STAT`] writes.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct FileInfo {
    /// `size_of::<FileInfo>()`, set by the caller.
    pub size: u32,
    /// A [`file_kind`] value.
    pub kind: u32,
    /// Bytes, for a file.
    pub length: u64,
    /// Last change, in milliseconds since 1970-01-01 UTC (0: unknown).
    pub modified_ms: u64,
}

/// Bytes of a [`FileEntry`]'s `name`: the longest name a disk holds (255
/// UTF-16 units) and a NUL.
pub const FILE_NAME_MAX: usize = 768;

/// One thing in a folder ([`call::FILE_LIST`]).
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FileEntry {
    /// `size_of::<FileEntry>()`, set by the caller in the first of the
    /// array: how far apart they are.
    pub size: u32,
    /// A [`file_kind`] value.
    pub kind: u32,
    /// Bytes, for a file.
    pub length: u64,
    /// Last change, in milliseconds since 1970-01-01 UTC (0: unknown).
    pub modified_ms: u64,
    /// Bytes of `name` before its NUL.
    pub name_len: u32,
    pub reserved: u32,
    /// UTF-8, ended by a NUL: the name alone, without the folder.
    pub name: [u8; FILE_NAME_MAX],
}

impl Default for FileEntry {
    fn default() -> Self {
        FileEntry { size: core::mem::size_of::<FileEntry>() as u32, kind: 0, length: 0, modified_ms: 0, name_len: 0, reserved: 0, name: [0; FILE_NAME_MAX] }
    }
}

/// The most text [`call::CLIPBOARD_SET`] takes, in bytes.
pub const CLIPBOARD_MAX: usize = 4 * 1024 * 1024;

// ----- sound (sound.play) -----

/// What [`call::SOUND_OPEN`] opens.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SoundSpec {
    /// `size_of::<SoundSpec>()`, set by the caller.
    pub size: u32,
    /// None defined yet: 0.
    pub flags: u32,
    /// Frames a second, 1000 to 192000.
    pub rate: u32,
    /// 1 or 2.
    pub channels: u16,
    /// 16 (signed, little-endian) or 8 (unsigned).
    pub bits: u16,
    /// Frames its queue holds: at most two seconds (0: a quarter of one).
    pub room: u32,
    pub reserved: u32,
}

/// What [`call::SOUND_INFO`] writes.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SoundInfo {
    /// `size_of::<SoundInfo>()`, set by the caller.
    pub size: u32,
    /// 1 while it is paused.
    pub paused: u32,
    /// Bytes queued and not yet mixed.
    pub queued: u64,
    /// Bytes the queue has room for.
    pub room: u64,
    /// Bytes that have come out of the speakers since it opened.
    pub played: u64,
}

pub mod sound {
    /// Full volume (a gain of 1).
    pub const FULL: u32 = 0x1_0000;
    /// Streams an app has open at once.
    pub const STREAMS_MAX: usize = 64;
    /// Voices `veil_voice_play` plays at once.
    pub const VOICES_MAX: usize = 32;
}

/// What [`call::SOUND_CONTROL`] changes.
pub mod sound_control {
    pub const PAUSE: u32 = 1;
    pub const RESUME: u32 = 2;
    /// Drops what is queued.
    pub const FLUSH: u32 = 3;
    /// `left | right << 32`, each 0 to [`super::sound::FULL`].
    pub const VOLUME: u32 = 4;
    /// Frames a second, 100 to 200000.
    pub const RATE: u32 = 5;
}

/// A sound that is whole in memory (`veil_voice_play`).
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SoundClip {
    /// `size_of::<SoundClip>()`, set by the caller.
    pub size: u32,
    /// As in [`SoundSpec`].
    pub rate: u32,
    pub channels: u16,
    pub bits: u16,
    pub reserved: u32,
    pub samples: u64,
    /// Bytes of `samples`.
    pub length: u64,
}

/// `flags` of `veil_voice_play`.
pub mod voice_flags {
    /// Start again at the end, until it is stopped.
    pub const LOOP: u32 = 1;
}

// ----- rings (perf.rings, §10) -----

/// The limits of a ring.
pub mod ring {
    /// The most entries a submission ring has.
    pub const ENTRIES_MAX: u32 = 4096;
    /// The most completions.
    pub const COMPLETIONS_MAX: u32 = 8192;
    /// The most rings an app has at once.
    pub const MAX: u32 = 16;
    /// How long a poller looks for entries before it sleeps, if the spec
    /// says 0; and the most it may say.
    pub const POLL_IDLE_DEFAULT_MS: u32 = 2;
    pub const POLL_IDLE_MAX_MS: u32 = 1000;
    /// Where the entries start in the mapping (the header is the first
    /// page); the completions follow them.
    pub const ENTRIES_OFFSET: u64 = 4096;
}

/// [`RingSpec::flags`].
pub mod ring_spec {
    /// A kernel thread polls the ring (§10: no system calls at all).
    pub const POLL: u32 = 1;
}

/// [`RingHeader::flags`] and [`RingInfo::flags`], set by the kernel.
pub mod ring_flags {
    /// A kernel thread polls this ring.
    pub const POLLING: u32 = 1;
    /// The poller found nothing for its idle time and sleeps: after moving
    /// `sq_tail` (and a full fence), call veil_ring_enter or
    /// veil_wake(&header->sq_tail, 1).
    pub const NEED_WAKEUP: u32 = 2;
    /// perf.rings isn't in force (Security Mode, or dropped): entries wait,
    /// veil_ring_enter says VEIL_DENIED.
    pub const SUSPENDED: u32 = 4;
}

/// [`RingEntry::op`]. Each runs as the call it names would, with the same
/// checks; its completion's `result` is what the call would return, or
/// for a read or write the bytes moved.
pub mod ring_op {
    /// Nothing: result 0.
    pub const NOP: u32 = 0;
    /// `handle` (a file), `offset`, `addr` (the buffer), `len`: the bytes read.
    pub const FILE_READ: u32 = 1;
    /// As FILE_READ: the bytes written.
    pub const FILE_WRITE: u32 = 2;
    /// `handle` (a file): veil_file_sync.
    pub const FILE_SYNC: u32 = 3;
    /// `addr`, `len` (the count): veil_wake, the threads woken.
    pub const WAKE: u32 = 4;
    /// `handle` (a window), `addr`/`len` (the name), `arg` (a VeilValue *):
    /// veil_ui_set.
    pub const UI_SET: u32 = 5;
    /// `handle` (a window), `addr`/`len` (the canvas id), `arg` (a
    /// VeilImage *): veil_ui_canvas_present.
    pub const UI_CANVAS_PRESENT: u32 = 6;
}

/// What [`call::RING_CREATE`] makes.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RingSpec {
    /// `size_of::<RingSpec>()`, set by the caller.
    pub size: u32,
    /// Submission entries: a power of two, 1 to [`ring::ENTRIES_MAX`].
    pub entries: u32,
    /// Completions: 0 for twice `entries`, else a power of two at least
    /// `entries`, up to [`ring::COMPLETIONS_MAX`].
    pub completions: u32,
    /// [`ring_spec`] bits.
    pub flags: u32,
    /// POLL: how long the poller looks before it sleeps (0: the default).
    pub poll_idle_ms: u32,
    pub reserved: u32,
}

impl Default for RingSpec {
    fn default() -> Self {
        RingSpec { size: core::mem::size_of::<RingSpec>() as u32, entries: 64, completions: 0, flags: 0, poll_idle_ms: 0, reserved: 0 }
    }
}

/// What [`call::RING_CREATE`] writes.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RingInfo {
    /// `size_of::<RingInfo>()`, set by the caller.
    pub size: u32,
    /// [`ring_flags`] bits at creation.
    pub flags: u32,
    pub handle: Handle,
    /// The [`RingHeader`] (the start of the mapping).
    pub header: u64,
    /// The [`RingEntry`] array (`entries` long) and the [`RingCompletion`]
    /// array (`completions` long).
    pub entries_at: u64,
    pub completions_at: u64,
    pub entries: u32,
    pub completions: u32,
    /// Bytes mapped.
    pub mapped: u64,
    /// The CPU the poller runs on (POLLING), else [`CPU_ANY`].
    pub poll_cpu: u32,
    pub reserved: u32,
}

impl Default for RingInfo {
    fn default() -> Self {
        RingInfo {
            size: core::mem::size_of::<RingInfo>() as u32,
            flags: 0,
            handle: 0,
            header: 0,
            entries_at: 0,
            completions_at: 0,
            entries: 0,
            completions: 0,
            mapped: 0,
            poll_cpu: CPU_ANY,
            reserved: 0,
        }
    }
}

/// The first page of a ring's mapping. Each index has a cache line of its
/// own, so the side moving one doesn't slow the other. Indices only grow
/// (wrapping at 2^32): an entry's slot is its index masked by the count.
/// The kernel never trusts what it reads here: it keeps its own copy of
/// what it writes.
#[repr(C)]
#[derive(Debug)]
pub struct RingHeader {
    /// The next entry the kernel takes (kernel's).
    pub sq_head: core::sync::atomic::AtomicU32,
    /// [`ring_flags`] bits (kernel's).
    pub flags: core::sync::atomic::AtomicU32,
    pub entries: u32,
    pub completions: u32,
    pub pad0: [u32; 12],
    /// One past the last entry the app has written (app's).
    pub sq_tail: core::sync::atomic::AtomicU32,
    pub pad1: [u32; 15],
    /// The next completion the app reads (app's).
    pub cq_head: core::sync::atomic::AtomicU32,
    pub pad2: [u32; 15],
    /// One past the last completion the kernel has written (kernel's).
    /// veil_wait on it sleeps until completions come.
    pub cq_tail: core::sync::atomic::AtomicU32,
    pub pad3: [u32; 15],
}

/// A request (64 bytes). Fields an op doesn't use are ignored.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RingEntry {
    /// A [`ring_op`] value.
    pub op: u32,
    /// 0 (no flags are defined yet).
    pub flags: u32,
    /// Copied to the completion, for the app to know which it is.
    pub user_data: u64,
    pub handle: Handle,
    pub offset: u64,
    pub addr: u64,
    pub len: u64,
    pub arg: u64,
    pub reserved: u64,
}

/// A result (16 bytes).
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RingCompletion {
    pub user_data: u64,
    /// What the op's call would return (a [`Status`]), or the bytes moved.
    pub result: Status,
}

// ----- app windows (N3) -----

/// What [`call::UI_OPEN`] opens.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct WindowSpec {
    /// `size_of::<WindowSpec>()`, set by the caller.
    pub size: u32,
    /// [`window_flags`] bits.
    pub flags: u32,
    /// The content's size in pixels (0: [`ui::DEFAULT_WIDTH`] x
    /// [`ui::DEFAULT_HEIGHT`]).
    pub width: u32,
    pub height: u32,
    /// UTF-8, `title_len` bytes (at most [`ui::TITLE_MAX`]; 0: the app's
    /// name).
    pub title: u64,
    pub title_len: u64,
}

/// `kind` of a [`Value`] and `value_kind` of a [`UiEvent`].
pub mod value_kind {
    pub const NONE: u32 = 0;
    pub const BOOL: u32 = 1;
    pub const INT: u32 = 2;
    pub const FLOAT: u32 = 3;
    pub const STRING: u32 = 4;
}

/// A script value, for [`call::UI_SET`].
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Value {
    /// A [`value_kind`].
    pub kind: u32,
    pub reserved: u32,
    /// BOOL (0 or 1) and INT.
    pub int_value: i64,
    /// FLOAT.
    pub float_value: f64,
    /// STRING: UTF-8, `str_len` bytes (at most [`ui::STRING_MAX`]).
    pub str: u64,
    pub str_len: u64,
}

/// `kind` of a [`UiEvent`].
pub mod event_kind {
    /// A script called `emit(name, value)`: `name`, and the value in
    /// `value_kind` and `int_value`, `float_value` or `text`.
    pub const EMIT: u32 = 1;
    /// The user pressed the window's close button. The window stays until
    /// the app closes it (or ends); pressed again while this event is still
    /// waiting to be read, the app is ended.
    pub const CLOSE: u32 = 2;
    /// A canvas element got a new size (and when it is first shown):
    /// `name` is its `id`, `width` and `height` its size. Present a new image.
    pub const CANVAS: u32 = 3;
    /// A key pressed while the window has the keyboard and no element took
    /// it. A character: `int_value` is its Unicode code point, `text` its
    /// UTF-8. A key without one: `int_value` 0 and `name` the key ("left",
    /// "right", "up", "down", "home", "end", "page_up", "page_down",
    /// "insert", "delete", "f1" .. "f12").
    pub const KEY: u32 = 4;
    /// A script failed (`text` says how); the window goes on.
    pub const ERROR: u32 = 5;
    /// The scripts were loaded again (`veil_ui_reload`, or the user's
    /// `APPUI RELOAD`).
    pub const RELOADED: u32 = 6;
    /// The pointer on a canvas: `name` is its `id`, `int_value` a
    /// [`super::pointer_action`], `x` and `y` where, from the canvas's
    /// top-left (a drag or release can be outside it).
    pub const POINTER: u32 = 7;
    /// A mode switch (§10, as [`super::call::MODE_NEXT_EVENT`] also gives
    /// it): `name` is "changing" or "changed", `int_value` the mode it goes
    /// to or is now in (a [`super::mode`] value), `x` the mode it comes
    /// from. "changing": `width` is the milliseconds it has to call
    /// veil_mode_ready. "changed": `height` holds [`super::mode_flags`].
    pub const MODE: u32 = 8;
    /// A `field` element's text: `name` is its `id`, `int_value` a
    /// [`super::field_change`], `text` the whole text (UTF-8; it always
    /// fits: a field takes 256 characters at most). A secure field's text
    /// reaches only the app: no script can read it.
    pub const FIELD: u32 = 9;
    /// A key went down, in a window opened with
    /// [`super::window_flags::KEYS`]: `name` is the key, by what it types
    /// without Shift in the user's keyboard layout ("a", "7", "-"), or
    /// "space", "enter", "escape", "backspace", "tab", "shift", "ctrl",
    /// "alt", "altgr", "win", "menu", "caps_lock", "num_lock",
    /// "scroll_lock", "print_screen", "pause", a KEY event's name ("left",
    /// "f5") or a number pad's ("pad_0" .. "pad_9", "pad_add",
    /// "pad_subtract", "pad_multiply", "pad_divide", "pad_point"). Held
    /// down, it comes again, with [`super::event_flags::REPEAT`]. The KEY
    /// event for what it types follows, if there is one (Ctrl with a letter
    /// has none). Not sent while a `field` has the keyboard, nor for keys
    /// the desktop takes (Tab, a Windows-key shortcut).
    pub const KEY_DOWN: u32 = 10;
    /// A key that went down was let go, or can no longer be followed (the
    /// keyboard went to another window or a field): `name` as for KEY_DOWN.
    pub const KEY_UP: u32 = 11;
}

/// `int_value` of a FIELD [`UiEvent`].
pub mod field_change {
    /// The user changed the text (typed, deleted or pasted); the latest
    /// text, once a frame at most.
    pub const CHANGED: i64 = 1;
    /// The user pressed Enter in the field.
    pub const SUBMITTED: i64 = 2;
}

/// `int_value` of a POINTER [`UiEvent`].
pub mod pointer_action {
    /// The left button went down on the canvas.
    pub const PRESS: i64 = 1;
    /// It went up, after a press on the canvas.
    pub const RELEASE: i64 = 2;
    /// The pointer moved with the button held, after a press on the canvas.
    pub const DRAG: i64 = 3;
}

/// `flags` of a [`UiEvent`].
pub mod event_flags {
    /// `name` or `text` was cut to fit.
    pub const TRUNCATED: u32 = 1;
    /// The queue was full and events were dropped before this one.
    pub const LOST: u32 = 2;
    /// KEY_DOWN: the key was down already (it repeats while held).
    pub const REPEAT: u32 = 4;
    /// KEY, KEY_DOWN, KEY_UP and POINTER, in a window opened with
    /// [`super::window_flags::KEYS`]: held at that moment.
    pub const SHIFT: u32 = 8;
    pub const CTRL: u32 = 16;
    pub const ALT: u32 = 32;
}

/// What [`call::UI_NEXT_EVENT`] writes.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct UiEvent {
    /// `size_of::<UiEvent>()`, set by the caller.
    pub size: u32,
    /// An [`event_kind`].
    pub kind: u32,
    /// [`event_flags`] bits.
    pub flags: u32,
    /// EMIT: a [`value_kind`].
    pub value_kind: u32,
    pub int_value: i64,
    pub float_value: f64,
    /// CANVAS: its size in pixels.
    pub width: u32,
    pub height: u32,
    /// POINTER: where, from the canvas's top-left.
    pub x: i32,
    pub y: i32,
    /// Bytes used of `name` and `text` (neither ends with a NUL).
    pub name_len: u32,
    pub text_len: u32,
    pub name: [u8; ui::NAME_MAX],
    pub text: [u8; ui::TEXT_MAX],
}

impl Default for UiEvent {
    fn default() -> Self {
        UiEvent {
            size: core::mem::size_of::<UiEvent>() as u32,
            kind: 0,
            flags: 0,
            value_kind: 0,
            int_value: 0,
            float_value: 0.0,
            width: 0,
            height: 0,
            x: 0,
            y: 0,
            name_len: 0,
            text_len: 0,
            name: [0; ui::NAME_MAX],
            text: [0; ui::TEXT_MAX],
        }
    }
}

/// `flags` of a [`WindowSpec`].
pub mod window_flags {
    /// The window also gets KEY_DOWN and KEY_UP events, for every key; its
    /// key and pointer events say which of Shift, Ctrl and Alt are held
    /// ([`event_flags`]).
    pub const KEYS: u32 = 1;
    pub const ALL: u32 = KEYS;
}

/// What [`call::UI_CANVAS_INFO`] writes.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CanvasInfo {
    /// `size_of::<CanvasInfo>()`, set by the caller.
    pub size: u32,
    pub width: u32,
    pub height: u32,
    pub reserved: u32,
}

/// `format` of an [`Image`].
pub mod pixel_format {
    /// 4 bytes a pixel, B, G, R, A in memory (a little-endian 0xAARRGGBB),
    /// alpha not premultiplied: 255 opaque, 0 the canvas's background.
    pub const BGRA8: u32 = 1;
}

/// What [`call::UI_CANVAS_PRESENT`] shows.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Image {
    /// `size_of::<Image>()`, set by the caller.
    pub size: u32,
    /// A [`pixel_format`].
    pub format: u32,
    /// At most [`ui::CANVAS_MAX`] each.
    pub width: u32,
    pub height: u32,
    /// Bytes from one row to the next (at least `width * 4`).
    pub stride: u64,
    pub pixels: u64,
}

/// A piece of work for [`call::MESH_SUBMIT`].
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct MeshJob {
    /// `size_of::<MeshJob>()`, set by the caller.
    pub size: u32,
    /// None defined yet: 0.
    pub flags: u32,
    /// The kernel's export name (UTF-8, at most [`mesh::EXPORT_MAX`] bytes).
    pub export: u64,
    pub export_len: u64,
    /// Its input (at most [`mesh::INPUT_MAX`] bytes; copied by the call).
    pub input: u64,
    pub input_len: u64,
    /// How long it may run on the node, in ms (0: [`mesh::TIMEOUT_DEFAULT`];
    /// at most [`mesh::TIMEOUT_MAX`]).
    pub timeout_ms: u64,
    /// How long this PC takes one piece with all its CPUs at work, in ns (a
    /// piece's time over the CPUs), or 0 if not known. Where the user asks
    /// for a least gain, a piece goes to a node only if that is met.
    pub here_ns: u64,
    /// How many pieces the whole job has, those done here included, or 0 if
    /// not known. A short job gains less from a node than a long one.
    pub pieces: u64,
}

/// `state` of a [`MeshResult`].
pub mod mesh_state {
    /// It ran there and the kernel returned 0: read the output.
    pub const DONE: u32 = 1;
    /// Run it here instead; `reason` says why.
    pub const FAILED: u32 = 2;
}

/// `reason` of a FAILED [`MeshResult`].
pub mod mesh_fail {
    /// The node dropped, or couldn't be reached.
    pub const NETWORK: u32 = 1;
    /// It ran out of its time on the node.
    pub const TIMED_OUT: u32 = 2;
    /// The node refused it (it no longer pairs with this one, or doesn't
    /// take work in its mesh role).
    pub const REFUSED: u32 = 3;
    /// The node had no room for it.
    pub const BUSY: u32 = 4;
    /// The kernel returned `code` (not 0), or ended another way (a fault,
    /// its memory limit), there.
    pub const KERNEL: u32 = 5;
    /// The node couldn't load the module or find the export.
    pub const MODULE: u32 = 6;
    /// The output was bigger than [`super::mesh::OUTPUT_MAX`].
    pub const TOO_BIG: u32 = 7;
}

/// What [`call::MESH_WAIT`] writes.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct MeshResult {
    /// `size_of::<MeshResult>()`, set by the caller.
    pub size: u32,
    /// A [`mesh_state`].
    pub state: u32,
    /// DONE: the output's length.
    pub output_len: u64,
    /// FAILED with [`mesh_fail::KERNEL`]: what the kernel returned, or the
    /// process's exit code.
    pub code: i32,
    /// FAILED: a [`mesh_fail`].
    pub reason: u32,
    /// The node it was sent to (its mesh node id).
    pub node: [u8; 8],
}

/// Where a mesh kernel writes its output: `write(ctx, data, len)`, as many
/// times as it likes (the pieces are joined).
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct MeshSink {
    pub write: u64,
    pub ctx: u64,
}

/// A run of bytes (a piece's input).
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Bytes {
    pub data: u64,
    pub len: u64,
}

/// Limits of the mesh calls.
pub mod mesh {
    /// Bytes of a kernel's export name.
    pub const EXPORT_MAX: usize = 128;
    /// Bytes of a piece's input.
    pub const INPUT_MAX: usize = 8 * 1024 * 1024;
    /// Bytes of a piece's output.
    pub const OUTPUT_MAX: usize = 8 * 1024 * 1024;
    /// Bytes of the module (the app's exe) a node accepts.
    pub const MODULE_MAX: usize = 8 * 1024 * 1024;
    /// A job's time on the node when it doesn't say, in ms.
    pub const TIMEOUT_DEFAULT: u64 = 60_000;
    /// The most time a job may ask for, in ms.
    pub const TIMEOUT_MAX: u64 = 600_000;
    /// The memory a kernel's process may allocate on the node.
    pub const MEMORY_MAX: u64 = 256 * 1024 * 1024;
}

// ----- cells (sec.cells) -----

/// Limits and the layout of a cell's channel.
pub mod cell {
    /// The most cells an app has at once.
    pub const MAX: u32 = 16;
    /// Bytes of a cell's export name.
    pub const EXPORT_MAX: usize = 128;
    /// Each pipe's data: a power of two from PIPE_MIN to PIPE_MAX bytes,
    /// PIPE_DEFAULT if the spec says 0.
    pub const PIPE_MIN: u32 = 4096;
    pub const PIPE_MAX: u32 = 4 * 1024 * 1024;
    pub const PIPE_DEFAULT: u32 = 64 * 1024;
    /// The memory a cell may use (image, stacks, allocations) if the spec
    /// says 0, and the most it may say.
    pub const MEMORY_DEFAULT: u64 = 256 * 1024 * 1024;
    pub const MEMORY_MAX: u64 = 1024 * 1024 * 1024;
    /// Where the pipes' data starts in the channel (the header is the
    /// first page): the app-to-cell pipe, then the cell-to-app pipe.
    pub const DATA_OFFSET: u64 = 4096;
    /// A message in a pipe: an 8-byte frame (`len` and `tag`, u32 each),
    /// then its bytes, padded to 8. A frame never wraps: where the next one
    /// wouldn't fit before the end, a frame with [`TAG_PAD`] fills the rest.
    pub const FRAME: u64 = 8;
    /// The tag of the filler frame; no message has it.
    pub const TAG_PAD: u32 = u32::MAX;
    /// The largest message a pipe of `pipe` bytes takes: half of it, less
    /// a frame, so it always fits once the pipe has drained.
    pub const fn message_max(pipe: u32) -> u64 {
        pipe as u64 / 2 - FRAME
    }
    /// Byte offsets in the channel header (each index on a cache line of
    /// its own): the state word, then per pipe its head (moved by the
    /// receiver) with the receiver's waiting flag, and its tail (moved by
    /// the sender) with the sender's waiting flag.
    pub const STATE: u64 = 0;
    pub const TO_CELL_HEAD: u64 = 64;
    pub const TO_CELL_RECV_WAITS: u64 = 68;
    pub const TO_CELL_TAIL: u64 = 128;
    pub const TO_CELL_SEND_WAITS: u64 = 132;
    pub const TO_APP_HEAD: u64 = 192;
    pub const TO_APP_RECV_WAITS: u64 = 196;
    pub const TO_APP_TAIL: u64 = 256;
    pub const TO_APP_SEND_WAITS: u64 = 260;
}

/// [`CellChannel::side`].
pub mod cell_side {
    /// The app's end: sends on the app-to-cell pipe, receives on the other.
    pub const APP: u32 = 0;
    /// The cell's end.
    pub const CELL: u32 = 1;
}

/// The channel header's state word ([`cell::STATE`]), written by the kernel.
pub mod cell_state {
    /// The cell has ended.
    pub const GONE: u32 = 1;
}

/// What [`call::CELL_START`] starts.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CellSpec {
    /// `size_of::<CellSpec>()`, set by the caller.
    pub size: u32,
    /// 0 (no flags are defined yet).
    pub flags: u32,
    /// The cell's function: an export of the app's exe, UTF-8.
    pub export: u64,
    pub export_len: u64,
    /// The abilities it gets (VEIL_ABILITY_* bits): each must be in force
    /// for the app; 0 for none at all.
    pub abilities: u64,
    /// Passed to the cell in [`CellStart::arg`].
    pub arg: u64,
    /// Bytes of each pipe (0: [`cell::PIPE_DEFAULT`]).
    pub pipe_size: u32,
    pub reserved: u32,
    /// Its memory limit (0: [`cell::MEMORY_DEFAULT`]).
    pub memory_max: u64,
}

impl Default for CellSpec {
    fn default() -> Self {
        CellSpec { size: core::mem::size_of::<CellSpec>() as u32, flags: 0, export: 0, export_len: 0, abilities: 0, arg: 0, pipe_size: 0, reserved: 0, memory_max: 0 }
    }
}

/// One end of a cell's channel, in the memory of the process that uses it
/// (never in the shared pages, which the other side can write): where the
/// channel is, and where this end has got to. veil_cell_send and
/// veil_cell_recv keep it.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CellChannel {
    /// The channel's header in this process.
    pub base: u64,
    pub pipe_size: u32,
    /// A [`cell_side`] value.
    pub side: u32,
    /// This end's own copy of the tail of the pipe it sends on, and of the
    /// head of the one it receives on.
    pub sent: u32,
    pub taken: u32,
    pub reserved: u64,
}

/// What [`call::CELL_START`] writes.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CellInfo {
    /// `size_of::<CellInfo>()`, set by the caller.
    pub size: u32,
    /// The cell's process.
    pub pid: u32,
    pub handle: Handle,
    /// Bytes of the channel mapped.
    pub mapped: u64,
    /// The app's end.
    pub channel: CellChannel,
}

/// What [`call::MEM_STATS`] writes.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct MemStats {
    /// `size_of::<MemStats>()`, set by the caller.
    pub size: u32,
    /// [`mem_stats::UP_FRONT`].
    pub flags: u32,
    /// Bytes of the app's memory in (mapped), all kinds.
    pub resident: u64,
    /// Bytes of them in 2 MiB (or larger) pages.
    pub large: u64,
    /// Pages brought in by a fault so far: touched while not in yet.
    pub faults: u64,
    pub reserved: u64,
}

/// What [`call::SELF_CHECK`] writes.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SelfCheck {
    /// `size_of::<SelfCheck>()`, set by the caller.
    pub size: u32,
    /// [`self_check::INTACT`], [`self_check::CHANGED`] or
    /// [`self_check::NOT_INSTALLED`].
    pub result: u32,
    /// Files in the install record.
    pub files: u32,
    /// Of them, and of the program files running, how many didn't match:
    /// changed, missing, or running from outside the package.
    pub changed: u32,
    /// Bytes read and hashed.
    pub bytes: u64,
    /// The first 16 bytes of the BLAKE3 hash of the developer key the
    /// package was signed with (what `PKG INFO` shows). Zero unless
    /// installed.
    pub fingerprint: [u8; 16],
    pub reserved: u64,
}

/// [`SelfCheck::result`].
pub mod self_check {
    /// Every file is as the signed package installed it.
    pub const INTACT: u32 = 0;
    /// At least one isn't: the kernel's activity log names them.
    pub const CHANGED: u32 = 1;
    /// The app isn't running as an installed package: its exe isn't the
    /// entry program of an app installed (with this ID) in the apps folder
    /// it is in.
    pub const NOT_INSTALLED: u32 = 2;
}

/// [`MemStats::flags`].
pub mod mem_stats {
    /// perf.memory is in force: memory comes in up front, and big
    /// allocations in 2 MiB pages.
    pub const UP_FRONT: u32 = 1;
}

// ----- the network (veil_net_*, perf.flows, sec.endpoints) -----

/// An IPv4 address and port, as the `veil_net_*` calls take them.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct NetAddr {
    pub ip: [u8; 4],
    pub port: u16,
    pub reserved: u16,
}

/// One socket for [`call::NET_POLL`].
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct NetPoll {
    pub socket: Handle,
    /// [`net::READ`], [`net::WRITE`].
    pub wanted: u32,
    /// Written: what it is ready for ([`net::ERROR`] and [`net::HUP`] too).
    pub got: u32,
}

/// What [`call::NET_INFO`] writes.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct NetInfo {
    /// `size_of::<NetInfo>()`, set by the caller.
    pub size: u32,
    /// [`net::RESTRICTED`], [`net::FLOWS`].
    pub flags: u32,
    /// How many endpoints the manifest declares.
    pub endpoints: u32,
    pub reserved: u32,
    /// Operations reaching past this machine approved by a declared
    /// endpoint with perf.flows in force, without the firewall.
    pub fast: u64,
    /// Operations the firewall checked.
    pub checked: u64,
    /// Operations refused (abilities, endpoints or firewall).
    pub refused: u64,
}

/// Values of the `veil_net_*` calls.
pub mod net {
    /// `kind` for [`super::call::NET_OPEN`].
    pub const TCP: u32 = 1;
    pub const UDP: u32 = 2;
    /// [`super::NetPoll`] bits.
    pub const READ: u32 = 1;
    pub const WRITE: u32 = 2;
    pub const ERROR: u32 = 4;
    pub const HUP: u32 = 8;
    /// `how` for [`super::call::NET_SHUTDOWN`].
    pub const SHUT_READ: u32 = 0;
    pub const SHUT_WRITE: u32 = 1;
    pub const SHUT_BOTH: u32 = 2;
    /// `which` for [`super::call::NET_ADDRESS`].
    pub const LOCAL: u32 = 0;
    pub const PEER: u32 = 1;
    /// [`super::NetInfo::flags`]: sec.endpoints is in force (only declared
    /// endpoints can be reached).
    pub const RESTRICTED: u32 = 1;
    /// perf.flows is in force (declared endpoints skip the firewall).
    pub const FLOWS: u32 = 2;
    /// Limits.
    pub const SOCKETS_MAX: u32 = 256;
    pub const BACKLOG_MAX: u32 = 8;
    pub const POLL_MAX: u32 = 256;
    pub const NAME_MAX: u32 = 253;
}

/// The network endpoints an app declares (`endpoints` in `veil.toml`), one
/// per line of the manifest's endpoint text, which perf.flows and
/// sec.endpoints use. A line is one of
///
/// ```text
/// tcp|udp|any <host>:<port>     connecting out (and sending, for UDP)
/// listen tcp|udp|any <port>     listening (a UDP socket bound to a port)
/// ```
///
/// where `<host>` is an IPv4 address, a network `a.b.c.d/n`, a host name
/// (`example.com`: that name, as `veil_net_resolve` or Winsock look it up),
/// `*.name` (any name under it, not the name itself) or `*` (anywhere), and
/// `<port>` is 1-65535 or `any`. Names are lowercase, without a final dot.
pub mod endpoint {
    /// The most endpoints a manifest declares.
    pub const MAX: usize = 32;
    /// Bytes of the endpoint text (lines joined with NULs).
    pub const TEXT_MAX: usize = 2048;

    /// The protocols an endpoint covers (bits).
    pub const TCP: u8 = 1;
    pub const UDP: u8 = 2;
    pub const ANY: u8 = TCP | UDP;

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum Host<'a> {
        /// `*`.
        Any,
        /// An address (`prefix` 32) or a network.
        Net { ip: [u8; 4], prefix: u8 },
        /// A host name.
        Name(&'a str),
        /// `*.name`: names under `name` (held without the `*.`).
        Under(&'a str),
    }

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub struct Endpoint<'a> {
        /// A `listen` line: where the app may be reached, not what it
        /// reaches. Its host is [`Host::Any`].
        pub listen: bool,
        /// [`TCP`], [`UDP`] or both.
        pub protos: u8,
        pub host: Host<'a>,
        /// None: any port.
        pub port: Option<u16>,
    }

    /// Why a line isn't an endpoint.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum EndpointError {
        /// Not `<proto> <host>:<port>` or `listen <proto> <port>`.
        Form,
        /// Not tcp, udp or any.
        Proto,
        /// Not an address, network, name, `*.name` or `*`.
        Host,
        /// Not 1-65535 or `any`.
        Port,
        /// A network whose address has bits past its prefix.
        HostBits,
    }

    impl EndpointError {
        pub fn describe(&self) -> &'static str {
            match self {
                EndpointError::Form => "write `tcp|udp|any <host>:<port>` or `listen tcp|udp|any <port>`",
                EndpointError::Proto => "the protocol must be tcp, udp or any",
                EndpointError::Host => "the host must be an IPv4 address, a.b.c.d/n, a lowercase host name, *.name or *",
                EndpointError::Port => "the port must be 1-65535 or any",
                EndpointError::HostBits => "the network's address has bits set past its prefix (write the network's first address)",
            }
        }
    }

    fn proto(w: &str) -> Result<u8, EndpointError> {
        match w {
            "tcp" => Ok(TCP),
            "udp" => Ok(UDP),
            "any" => Ok(ANY),
            _ => Err(EndpointError::Proto),
        }
    }

    fn port(w: &str) -> Result<Option<u16>, EndpointError> {
        if w == "any" {
            return Ok(None);
        }
        if w.is_empty() || w.len() > 5 || !w.bytes().all(|c| c.is_ascii_digit()) {
            return Err(EndpointError::Port);
        }
        match w.parse::<u32>() {
            Ok(p @ 1..=65535) => Ok(Some(p as u16)),
            _ => Err(EndpointError::Port),
        }
    }

    /// A dotted IPv4 address: four decimal numbers 0-255, no leading zeros.
    pub fn parse_ipv4(s: &str) -> Option<[u8; 4]> {
        let mut out = [0u8; 4];
        let mut parts = s.split('.');
        for o in out.iter_mut() {
            let p = parts.next()?;
            if p.is_empty() || p.len() > 3 || !p.bytes().all(|c| c.is_ascii_digit()) || (p.len() > 1 && p.starts_with('0')) {
                return None;
            }
            *o = u8::try_from(p.parse::<u32>().ok()?).ok()?;
        }
        parts.next().is_none().then_some(out)
    }

    /// A host name: labels of `a-z 0-9 -` (and `_`), 1-63 bytes each, not
    /// starting or ending with `-`, at most 253 bytes in all, not all
    /// digits and dots (that is an address).
    pub fn valid_name(s: &str) -> bool {
        !s.is_empty()
            && s.len() <= super::net::NAME_MAX as usize
            && !s.bytes().all(|c| c.is_ascii_digit() || c == b'.')
            && s.split('.').all(|l| {
                !l.is_empty()
                    && l.len() <= 63
                    && !l.starts_with('-')
                    && !l.ends_with('-')
                    && l.bytes().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'-' || c == b'_')
            })
    }

    fn host(w: &str) -> Result<Host<'_>, EndpointError> {
        if w == "*" {
            return Ok(Host::Any);
        }
        if let Some(rest) = w.strip_prefix("*.") {
            return if valid_name(rest) { Ok(Host::Under(rest)) } else { Err(EndpointError::Host) };
        }
        if let Some((a, n)) = w.split_once('/') {
            let ip = parse_ipv4(a).ok_or(EndpointError::Host)?;
            if n.is_empty() || n.len() > 2 || !n.bytes().all(|c| c.is_ascii_digit()) {
                return Err(EndpointError::Host);
            }
            let prefix: u8 = n.parse().map_err(|_| EndpointError::Host)?;
            if prefix > 32 {
                return Err(EndpointError::Host);
            }
            if u32::from_be_bytes(ip) & !mask(prefix) != 0 {
                return Err(EndpointError::HostBits);
            }
            return Ok(Host::Net { ip, prefix });
        }
        if let Some(ip) = parse_ipv4(w) {
            return Ok(Host::Net { ip, prefix: 32 });
        }
        if valid_name(w) { Ok(Host::Name(w)) } else { Err(EndpointError::Host) }
    }

    fn mask(prefix: u8) -> u32 {
        if prefix == 0 { 0 } else { u32::MAX << (32 - prefix as u32) }
    }

    /// Reads one line.
    pub fn parse(line: &str) -> Result<Endpoint<'_>, EndpointError> {
        let mut words = line.split_ascii_whitespace();
        let first = words.next().ok_or(EndpointError::Form)?;
        let e = if first == "listen" {
            let protos = proto(words.next().ok_or(EndpointError::Form)?)?;
            let port = port(words.next().ok_or(EndpointError::Form)?)?;
            Endpoint { listen: true, protos, host: Host::Any, port }
        } else {
            let protos = proto(first)?;
            let target = words.next().ok_or(EndpointError::Form)?;
            let (h, p) = target.rsplit_once(':').ok_or(EndpointError::Form)?;
            Endpoint { listen: false, protos, host: host(h)?, port: port(p)? }
        };
        if words.next().is_some() {
            return Err(EndpointError::Form);
        }
        Ok(e)
    }

    /// `name` (any case, a final dot allowed) is `want`, or under it.
    fn name_is(name: &str, want: &str) -> bool {
        let name = name.strip_suffix('.').unwrap_or(name);
        name.eq_ignore_ascii_case(want)
    }

    fn name_under(name: &str, parent: &str) -> bool {
        let name = name.strip_suffix('.').unwrap_or(name);
        name.len() > parent.len() + 1
            && name.as_bytes()[name.len() - parent.len() - 1] == b'.'
            && name[name.len() - parent.len()..].eq_ignore_ascii_case(parent)
    }

    impl Endpoint<'_> {
        /// Is it for `udp` (else TCP) and `port`?
        pub fn covers(&self, udp: bool, port: u16) -> bool {
            self.protos & if udp { UDP } else { TCP } != 0 && self.port.map_or(true, |p| p == port)
        }

        /// Does it let the app listen on `port` (a UDP socket bound there,
        /// for `udp`)?
        pub fn allows_listen(&self, udp: bool, port: u16) -> bool {
            self.listen && self.covers(udp, port)
        }

        /// Does it let the app reach `ip:port` by its address? (A name
        /// endpoint reaches the addresses its name was looked up as: see
        /// [`Endpoint::names`] and [`Endpoint::allows_named`].)
        pub fn allows_addr(&self, udp: bool, ip: [u8; 4], port: u16) -> bool {
            !self.listen
                && self.covers(udp, port)
                && match self.host {
                    Host::Any => true,
                    Host::Net { ip: net, prefix } => u32::from_be_bytes(ip) & mask(prefix) == u32::from_be_bytes(net),
                    Host::Name(_) | Host::Under(_) => false,
                }
        }

        /// Does it name the host `name` (so the app may look it up)? `*`
        /// names every host.
        pub fn names(&self, name: &str) -> bool {
            !self.listen
                && match self.host {
                    Host::Any => true,
                    Host::Name(n) => name_is(name, n),
                    Host::Under(n) => name_under(name, n),
                    Host::Net { .. } => false,
                }
        }

        /// Does it let the app reach `port` at an address `name` was looked
        /// up as?
        pub fn allows_named(&self, udp: bool, name: &str, port: u16) -> bool {
            self.names(name) && self.covers(udp, port)
        }
    }

    /// The lines of an endpoint text (NUL-separated), empty ones skipped.
    pub fn lines(text: &str) -> impl Iterator<Item = &str> {
        text.split('\0').filter(|l| !l.trim().is_empty())
    }
}

/// What a cell's function is given (in the cell's own memory).
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CellStart {
    pub size: u32,
    pub flags: u32,
    /// The app's [`CellSpec::arg`].
    pub arg: u64,
    /// The abilities it was given.
    pub abilities: u64,
    /// The cell's end.
    pub channel: CellChannel,
}

/// Limits of the app-window calls.
pub mod ui {
    /// The content's size when [`super::WindowSpec`] gives 0.
    pub const DEFAULT_WIDTH: u32 = 480;
    pub const DEFAULT_HEIGHT: u32 = 360;
    /// The biggest content [`super::WindowSpec`] may ask for.
    pub const MAX_SIDE: u32 = 4096;
    /// Bytes of a [`super::UiEvent`]'s `name` and of a variable's name.
    pub const NAME_MAX: usize = 64;
    /// Bytes of a [`super::UiEvent`]'s `text`.
    pub const TEXT_MAX: usize = 1024;
    /// Bytes of a string [`super::Value`].
    pub const STRING_MAX: usize = 64 * 1024;
    /// Bytes of a window's title.
    pub const TITLE_MAX: usize = 256;
    /// Pixels on a side of an [`super::Image`].
    pub const CANVAS_MAX: u32 = 4096;
    /// Events a window keeps unread; past that the newest are dropped (the
    /// next one read has `event_flags::LOST`).
    pub const EVENTS_MAX: usize = 256;
    /// Windows an app has open at once.
    pub const WINDOWS_MAX: usize = 16;
}

/// The structures and function types in C, for `veil.h`. The layouts are
/// checked against the Rust structures below.
pub const C_TYPES: &str = "\
/* What veil_file_stat writes. Set `size` to sizeof(VeilFileInfo) first. */
typedef struct VeilFileInfo {
    uint32_t size;
    uint32_t kind;        /* VEIL_FILE_KIND_* */
    uint64_t length;      /* bytes, for a file */
    uint64_t modified_ms; /* last change, ms since 1970-01-01 UTC (0: unknown) */
} VeilFileInfo;

/* One thing in a folder (veil_file_list). Set `size` of the first of the
 * array to sizeof(VeilFileEntry). */
typedef struct VeilFileEntry {
    uint32_t size;
    uint32_t kind;        /* VEIL_FILE_KIND_* */
    uint64_t length;      /* bytes, for a file */
    uint64_t modified_ms; /* last change, ms since 1970-01-01 UTC (0: unknown) */
    uint32_t name_len;
    uint32_t reserved;
    char name[VEIL_FILE_NAME_MAX]; /* UTF-8, without the folder, NUL-terminated */
} VeilFileEntry;

/* What veil_sound_open opens. Set `size` to sizeof(VeilSoundSpec). */
typedef struct VeilSoundSpec {
    uint32_t size;
    uint32_t flags;      /* 0 */
    uint32_t rate;       /* frames a second, 1000 to 192000 */
    uint16_t channels;   /* 1 or 2 */
    uint16_t bits;       /* 16 (signed) or 8 (unsigned) */
    uint32_t room;       /* frames its queue holds, two seconds at most; 0: a quarter second */
    uint32_t reserved;   /* 0 */
} VeilSoundSpec;

/* What veil_sound_info writes. Set `size` to sizeof(VeilSoundInfo) first. */
typedef struct VeilSoundInfo {
    uint32_t size;
    uint32_t paused;     /* 0 or 1 */
    uint64_t queued;     /* bytes not yet mixed */
    uint64_t room;       /* bytes the queue has room for */
    uint64_t played;     /* bytes that have come out of the speakers */
} VeilSoundInfo;

/* A sound that is whole in memory (veil_voice_play). Set `size` to
 * sizeof(VeilSoundClip). */
typedef struct VeilSoundClip {
    uint32_t size;
    uint32_t rate;       /* as in VeilSoundSpec */
    uint16_t channels;
    uint16_t bits;
    uint32_t reserved;   /* 0 */
    const void *samples;
    uint64_t length;     /* bytes of `samples` */
} VeilSoundClip;

/* A thread's code: `worker` is its number in a crew, 0 for a thread. What it
 * returns is the thread's exit code. */
typedef uint32_t (*VeilThreadFn)(void *arg, uint32_t worker);

/* What veil_crew_create starts. Set `size` to sizeof(VeilCrewSpec). */
typedef struct VeilCrewSpec {
    uint32_t size;
    uint32_t flags;      /* 0 */
    uint64_t cpus;       /* bit n: a worker on CPU n; 0: every CPU the app may use */
    VeilThreadFn entry;
    void *arg;
} VeilCrewSpec;

/* One CPU in VeilTopology. */
typedef struct VeilCpuInfo {
    uint32_t apic_id;
    uint16_t package;    /* socket */
    uint16_t core;       /* core within the package */
    uint16_t thread;     /* number among the core's hardware threads (SMT) */
    uint16_t flags;      /* VEIL_CPU_ALLOWED, VEIL_CPU_BOOT */
    uint32_t reserved;
} VeilCpuInfo;

/* What veil_sys_topology writes. Set `size` to sizeof(VeilTopology) first. */
typedef struct VeilTopology {
    uint32_t size;
    uint32_t count;      /* CPUs running: cpus[0 .. count] */
    uint64_t allowed;    /* bit n: the app may pin threads to CPU n */
    VeilCpuInfo cpus[VEIL_MAX_CPUS];
} VeilTopology;

/* One device behind a logical one (veil_hw_list). Set `size` in the first
 * entry to sizeof(VeilHwDevice). */
typedef struct VeilHwDevice {
    uint32_t size;
    uint32_t hw_class;     /* VEIL_HW_* */
    uint32_t index;        /* bit `index` stands for it in a device set (a CPU: its number) */
    uint32_t power;        /* VEIL_POWER_* */
    uint32_t flags;        /* VEIL_HW_SIMULATED, VEIL_HW_BOOT, VEIL_HW_ALLOWED, VEIL_HW_PLACED */
    uint32_t reserved;
    uint64_t features;     /* a CPU: VEIL_CPU_FEATURE_* */
    uint64_t memory;       /* bytes of its own memory (0 for a CPU) */
    uint32_t base_mhz;     /* 0: not known */
    uint32_t max_mhz;
    uint32_t family;       /* its generation: a CPU's display family and model */
    uint32_t model;
    uint32_t native_model; /* a hybrid CPU's core model (CPUID 0x1A), else 0 */
    uint32_t apic_id;
    uint16_t package;
    uint16_t core;
    uint16_t thread;
    uint16_t reserved2;
    uint64_t smt_siblings; /* CPUs sharing its core, its L2, its L3 (itself included) */
    uint64_t l2_siblings;
    uint64_t l3_siblings;
    uint32_t l2_kib;
    uint32_t l3_kib;
    char vendor[16];       /* UTF-8, NUL-padded */
    char name[48];
} VeilHwDevice;

/* Which devices a placement may use; a field left 0 doesn't narrow. */
typedef struct VeilHwFilter {
    uint64_t devices;      /* bit n: device n only */
    uint32_t power;        /* VEIL_POWER_PERFORMANCE or VEIL_POWER_EFFICIENCY */
    uint32_t reserved;
    uint64_t features;     /* every one of these */
} VeilHwFilter;

/* What veil_hw_place asks for. Set `size` to sizeof(VeilPlaceRequest). */
typedef struct VeilPlaceRequest {
    uint32_t size;
    uint32_t hw_class;     /* VEIL_HW_CPU */
    uint32_t objective;    /* VEIL_PLACEMENT_* */
    uint32_t spread;       /* VEIL_SPREAD_ALL, VEIL_SPREAD_ONE */
    VeilHwFilter require;  /* met, or VEIL_NOT_FOUND */
    uint32_t prefer_count; /* at most VEIL_PREFER_MAX */
    uint32_t flags;        /* VEIL_PLACE_RESERVE */
    VeilHwFilter prefer[VEIL_PREFER_MAX]; /* in order, each skipped if it leaves nothing */
} VeilPlaceRequest;

/* Where the app runs (veil_hw_place, veil_hw_placement). Set `size` first. */
typedef struct VeilPlacement {
    uint32_t size;
    uint32_t hw_class;
    uint64_t devices;      /* bit n: device n */
    uint32_t objective;    /* VEIL_PLACEMENT_* in force */
    uint32_t source;       /* VEIL_PLACED_BY_* */
    uint32_t flags;        /* VEIL_PLACE_NO_SUCH_KIND, VEIL_PLACE_PREFERENCE_SKIPPED, VEIL_PLACE_SIMULATED, VEIL_PLACE_RESERVED */
    uint32_t reserved;
} VeilPlacement;

/* The app's mode (veil_mode_get). Set `size` first. */
typedef struct VeilModeInfo {
    uint32_t size;
    uint32_t mode;         /* VEIL_MODE_SECURITY, VEIL_MODE_PERFORMANCE: its own */
    uint32_t system;       /* the system's */
    uint32_t how;          /* VEIL_MODE_FOLLOWS, VEIL_MODE_HELD */
    uint64_t abilities;    /* VEIL_ABILITY_* in force */
    uint32_t switching_to; /* a switch under way, or VEIL_MODE_NONE */
    uint32_t reserved;
    uint64_t deadline_ms;  /* left to answer it with veil_mode_ready */
} VeilModeInfo;

/* A mode switch (veil_mode_next_event). Set `size` first. */
typedef struct VeilModeEvent {
    uint32_t size;
    uint32_t kind;         /* VEIL_MODE_CHANGING, VEIL_MODE_CHANGED */
    uint32_t from;
    uint32_t to;           /* CHANGED: the mode in force now */
    uint32_t flags;        /* CHANGED: VEIL_MODE_ANSWERED, VEIL_MODE_FORCED, VEIL_MODE_CANCELLED */
    uint32_t reserved;
    uint64_t serial;       /* the same in a switch's two events */
    uint64_t deadline_ms;  /* CHANGING: time to answer */
    uint64_t abilities;    /* CHANGED: VEIL_ABILITY_* in force */
} VeilModeEvent;

/* A ring (veil_ring_create). Set `size` first. */
typedef struct VeilRingSpec {
    uint32_t size;
    uint32_t entries;      /* a power of two, 1 to VEIL_RING_ENTRIES_MAX */
    uint32_t completions;  /* 0: twice `entries` */
    uint32_t flags;        /* VEIL_RING_POLL */
    uint32_t poll_idle_ms; /* 0: VEIL_RING_POLL_IDLE_DEFAULT_MS */
    uint32_t reserved;
} VeilRingSpec;

/* Where a ring is (veil_ring_create). Set `size` first. */
typedef struct VeilRingInfo {
    uint32_t size;
    uint32_t flags;        /* VEIL_RING_POLLING */
    VeilHandle handle;
    uint64_t header;       /* VeilRingHeader * */
    uint64_t entries_at;   /* VeilRingEntry[entries] */
    uint64_t completions_at; /* VeilRingCompletion[completions] */
    uint32_t entries;
    uint32_t completions;
    uint64_t mapped;
    uint32_t poll_cpu;     /* VEIL_CPU_ANY without a poller */
    uint32_t reserved;
} VeilRingInfo;

/* A ring's first page. Indices only grow (wrapping); a slot is the index
   masked by the count. The app writes sq_tail and cq_head, the kernel the
   rest. */
typedef struct VeilRingHeader {
    volatile uint32_t sq_head;
    volatile uint32_t flags;  /* VEIL_RING_POLLING, VEIL_RING_NEED_WAKEUP, VEIL_RING_SUSPENDED */
    uint32_t entries;
    uint32_t completions;
    uint32_t pad0[12];
    volatile uint32_t sq_tail;
    uint32_t pad1[15];
    volatile uint32_t cq_head;
    uint32_t pad2[15];
    volatile uint32_t cq_tail; /* veil_wait on it for completions */
    uint32_t pad3[15];
} VeilRingHeader;

/* A request: `op` is a VEIL_RING_OP_*. */
typedef struct VeilRingEntry {
    uint32_t op;
    uint32_t flags;        /* 0 */
    uint64_t user_data;    /* copied to its completion */
    VeilHandle handle;
    uint64_t offset;
    uint64_t addr;
    uint64_t len;
    uint64_t arg;
    uint64_t reserved;
} VeilRingEntry;

/* A result: what the op's call returns, or the bytes moved. */
typedef struct VeilRingCompletion {
    uint64_t user_data;
    VeilStatus result;
} VeilRingCompletion;

/* A cell (veil_cell_start). Set `size` first. */
typedef struct VeilCellSpec {
    uint32_t size;
    uint32_t flags;          /* 0 */
    const char *export_name; /* the cell's function, an export of the app's exe */
    uint64_t export_len;     /* at most VEIL_CELL_EXPORT_MAX */
    uint64_t abilities;      /* VEIL_ABILITY_* it gets, each in force for the app */
    uint64_t arg;            /* VeilCellStart.arg */
    uint32_t pipe_size;      /* 0: VEIL_CELL_PIPE_DEFAULT */
    uint32_t reserved;
    uint64_t memory_max;     /* 0: VEIL_CELL_MEMORY_DEFAULT */
} VeilCellSpec;

/* One end of a cell's channel, kept by veil_cell_send and veil_cell_recv.
   It lives in this process's own memory: don't change it. */
typedef struct VeilCellChannel {
    uint64_t base;           /* the shared channel, in this process */
    uint32_t pipe_size;
    uint32_t side;           /* VEIL_CELL_SIDE_APP, VEIL_CELL_SIDE_CELL */
    uint32_t sent;
    uint32_t taken;
    uint64_t reserved;
} VeilCellChannel;

/* What veil_cell_start writes. Set `size` first. */
typedef struct VeilCellInfo {
    uint32_t size;
    uint32_t pid;
    VeilHandle handle;
    uint64_t mapped;
    VeilCellChannel channel; /* the app's end */
} VeilCellInfo;

/* What veil_mem_stats writes. Set `size` to sizeof(VeilMemStats) first. */
typedef struct VeilMemStats {
    uint32_t size;
    uint32_t flags;          /* VEIL_MEM_UP_FRONT */
    uint64_t resident;       /* bytes in */
    uint64_t large;          /* bytes of them in 2 MiB pages */
    uint64_t faults;         /* pages brought in by a fault so far */
    uint64_t reserved;
} VeilMemStats;

/* What veil_self_check writes. Set `size` to sizeof(VeilSelfCheck) first. */
typedef struct VeilSelfCheck {
    uint32_t size;
    uint32_t result;         /* VEIL_SELF_INTACT, _CHANGED or _NOT_INSTALLED */
    uint32_t files;          /* files in the install record */
    uint32_t changed;        /* files that didn't match (or ran from outside it) */
    uint64_t bytes;          /* bytes hashed */
    uint8_t fingerprint[16]; /* the signing key's, as PKG INFO shows it */
    uint64_t reserved;
} VeilSelfCheck;

/* An IPv4 address and port for the veil_net_* calls. */
typedef struct VeilNetAddr {
    uint8_t ip[4];
    uint16_t port;
    uint16_t reserved;
} VeilNetAddr;

/* One socket for veil_net_poll. */
typedef struct VeilNetPoll {
    VeilHandle socket;
    uint32_t wanted;         /* VEIL_NET_READ, VEIL_NET_WRITE */
    uint32_t got;            /* written: those, VEIL_NET_ERROR, VEIL_NET_HUP */
} VeilNetPoll;

/* What veil_net_info writes. Set `size` to sizeof(VeilNetInfo) first. */
typedef struct VeilNetInfo {
    uint32_t size;
    uint32_t flags;          /* VEIL_NET_RESTRICTED, VEIL_NET_FLOWS */
    uint32_t endpoints;      /* how many the manifest declares */
    uint32_t reserved;
    uint64_t fast;           /* approved by a declared endpoint (perf.flows) */
    uint64_t checked;        /* checked by the firewall */
    uint64_t refused;        /* refused */
} VeilNetInfo;

/* What a cell's function is given: int32_t cell(VeilCellStart *start). */
typedef struct VeilCellStart {
    uint32_t size;
    uint32_t flags;
    uint64_t arg;
    uint64_t abilities;      /* VEIL_ABILITY_* it was given */
    VeilCellChannel channel; /* the cell's end */
} VeilCellStart;

/* A cell's function: an export of the app's exe. What it returns ends it. */
typedef int32_t (*VeilCellFn)(VeilCellStart *start);

/* The largest message a pipe of `pipe` bytes takes. */
#define VEIL_CELL_MESSAGE_MAX(pipe) ((uint64_t)(pipe) / 2 - VEIL_CELL_FRAME)

/* The crew runtime's work: a range of items, and a task. */
typedef void (*VeilRangeFn)(void *ctx, uint64_t begin, uint64_t end);
typedef void (*VeilTaskFn)(void *ctx);

/* Tasks spawned together (veil_crew_spawn). Zero it before first use. */
typedef struct VeilCrewGroup {
    uint64_t pending;
    uint32_t reserved[2];
} VeilCrewGroup;

/* What veil_ui_open opens. Set `size` to sizeof(VeilWindowSpec). */
typedef struct VeilWindowSpec {
    uint32_t size;
    uint32_t flags;      /* 0, or VEIL_WINDOW_KEYS */
    uint32_t width;      /* content size in pixels; 0: 480 x 360 */
    uint32_t height;
    const char *title;   /* UTF-8, at most VEIL_UI_TITLE_MAX bytes; title_len 0: the app's name */
    uint64_t title_len;
} VeilWindowSpec;

/* A script value (veil_ui_set). */
typedef struct VeilValue {
    uint32_t kind;       /* VEIL_VALUE_* */
    uint32_t reserved;   /* 0 */
    int64_t int_value;   /* BOOL (0 or 1), INT */
    double float_value;  /* FLOAT */
    const char *str;     /* STRING: UTF-8, str_len bytes */
    uint64_t str_len;
} VeilValue;

/* What veil_ui_next_event writes. Set `size` to sizeof(VeilUiEvent) first.
 * `name` and `text` hold name_len and text_len bytes, with no NUL. */
typedef struct VeilUiEvent {
    uint32_t size;
    uint32_t kind;        /* VEIL_UI_EVENT_* */
    uint32_t flags;       /* VEIL_UI_EVENT_TRUNCATED, _LOST, _REPEAT, _SHIFT, _CTRL, _ALT */
    uint32_t value_kind;  /* EMIT: VEIL_VALUE_* */
    int64_t int_value;    /* EMIT: BOOL, INT; KEY: the code point; POINTER: VEIL_POINTER_* */
    double float_value;   /* EMIT: FLOAT */
    uint32_t width;       /* CANVAS: its size */
    uint32_t height;
    int32_t x;            /* POINTER: where, from the canvas's top-left */
    int32_t y;
    uint32_t name_len;
    uint32_t text_len;
    char name[VEIL_UI_NAME_MAX];  /* EMIT: the event; CANVAS, POINTER: the canvas's id; KEY: a key's name */
    char text[VEIL_UI_TEXT_MAX];  /* EMIT: a STRING value; KEY: the key; ERROR: the message */
} VeilUiEvent;

/* What veil_ui_canvas_info writes. Set `size` to sizeof(VeilCanvasInfo). */
typedef struct VeilCanvasInfo {
    uint32_t size;
    uint32_t width;
    uint32_t height;
    uint32_t reserved;
} VeilCanvasInfo;

/* What veil_ui_canvas_present shows. Set `size` to sizeof(VeilImage). */
typedef struct VeilImage {
    uint32_t size;
    uint32_t format;      /* VEIL_PIXEL_BGRA8 */
    uint32_t width;       /* at most VEIL_UI_CANVAS_MAX each */
    uint32_t height;
    uint64_t stride;      /* bytes from one row to the next */
    const void *pixels;
} VeilImage;

/* Where a mesh kernel writes its output: call write(ctx, data, len) as
 * often as needed (the pieces are joined). */
typedef struct VeilMeshSink {
    VeilStatus (*write)(void *ctx, const void *data, uint64_t len);
    void *ctx;
} VeilMeshSink;

/* A mesh kernel: an export of the app's exe, pure (the same input always
 * gives the same output), returning 0 when it worked. It may run here or on
 * a paired node, in a process with no abilities: memory and its sink only. */
typedef int32_t (*VeilMeshKernelFn)(const uint8_t *input, uint64_t len, VeilMeshSink *sink);

/* A run of bytes. */
typedef struct VeilBytes {
    const void *data;
    uint64_t len;
} VeilBytes;

/* veil_crew_for_each_mesh's report of one piece. */
typedef void (*VeilMeshDoneFn)(void *ctx, uint64_t index, int32_t code, const uint8_t *output, uint64_t len, uint32_t remote);

/* What veil_mesh_submit sends. Set `size` to sizeof(VeilMeshJob). */
typedef struct VeilMeshJob {
    uint32_t size;
    uint32_t flags;       /* 0 */
    const char *export_name; /* the kernel's export, UTF-8 */
    uint64_t export_len;  /* at most VEIL_MESH_EXPORT_MAX */
    const void *input;
    uint64_t input_len;   /* at most VEIL_MESH_INPUT_MAX */
    uint64_t timeout_ms;  /* 0: VEIL_MESH_TIMEOUT_DEFAULT */
    uint64_t here_ns;     /* one piece here, all CPUs working; 0: not known */
    uint64_t pieces;      /* in the whole job, those done here too; 0: not known */
} VeilMeshJob;

/* What veil_mesh_wait writes. Set `size` to sizeof(VeilMeshResult) first. */
typedef struct VeilMeshResult {
    uint32_t size;
    uint32_t state;       /* VEIL_MESH_DONE, VEIL_MESH_FAILED */
    uint64_t output_len;  /* DONE */
    int32_t code;         /* FAILED with VEIL_MESH_FAIL_KERNEL */
    uint32_t reason;      /* FAILED: VEIL_MESH_FAIL_* */
    uint8_t node[8];      /* the node's id */
} VeilMeshResult;
";

const _: () = {
    use core::mem::{offset_of, size_of};
    assert!(size_of::<FileInfo>() == 24);
    assert!(offset_of!(FileInfo, kind) == 4);
    assert!(offset_of!(FileInfo, length) == 8);
    assert!(offset_of!(FileInfo, modified_ms) == 16);
    assert!(size_of::<CrewSpec>() == 32);
    assert!(offset_of!(CrewSpec, cpus) == 8);
    assert!(offset_of!(CrewSpec, entry) == 16);
    assert!(offset_of!(CrewSpec, arg) == 24);
    assert!(size_of::<CpuInfo>() == 16);
    assert!(offset_of!(CpuInfo, package) == 4);
    assert!(offset_of!(CpuInfo, core) == 6);
    assert!(offset_of!(CpuInfo, thread) == 8);
    assert!(offset_of!(CpuInfo, flags) == 10);
    assert!(size_of::<Topology>() == 16 + 16 * MAX_CPUS);
    assert!(offset_of!(Topology, allowed) == 8);
    assert!(offset_of!(Topology, cpus) == 16);
    assert!(size_of::<CrewGroup>() == 16);
    assert!(offset_of!(CrewGroup, reserved) == 8);
    assert!(size_of::<WindowSpec>() == 32);
    assert!(offset_of!(WindowSpec, width) == 8);
    assert!(offset_of!(WindowSpec, title) == 16);
    assert!(offset_of!(WindowSpec, title_len) == 24);
    assert!(size_of::<Value>() == 40);
    assert!(offset_of!(Value, int_value) == 8);
    assert!(offset_of!(Value, float_value) == 16);
    assert!(offset_of!(Value, str) == 24);
    assert!(offset_of!(Value, str_len) == 32);
    assert!(size_of::<UiEvent>() == 56 + ui::NAME_MAX + ui::TEXT_MAX);
    assert!(offset_of!(UiEvent, int_value) == 16);
    assert!(offset_of!(UiEvent, float_value) == 24);
    assert!(offset_of!(UiEvent, width) == 32);
    assert!(offset_of!(UiEvent, x) == 40);
    assert!(offset_of!(UiEvent, name_len) == 48);
    assert!(offset_of!(UiEvent, name) == 56);
    assert!(offset_of!(UiEvent, text) == 56 + ui::NAME_MAX);
    assert!(size_of::<CanvasInfo>() == 16);
    assert!(size_of::<FileEntry>() == 32 + FILE_NAME_MAX);
    assert!(offset_of!(FileEntry, length) == 8);
    assert!(offset_of!(FileEntry, name_len) == 24);
    assert!(offset_of!(FileEntry, name) == 32);
    assert!(size_of::<SoundSpec>() == 24);
    assert!(offset_of!(SoundSpec, channels) == 12);
    assert!(offset_of!(SoundSpec, room) == 16);
    assert!(size_of::<SoundInfo>() == 32);
    assert!(offset_of!(SoundInfo, queued) == 8);
    assert!(size_of::<SoundClip>() == 32);
    assert!(offset_of!(SoundClip, channels) == 8);
    assert!(offset_of!(SoundClip, samples) == 16);
    assert!(size_of::<Image>() == 32);
    assert!(offset_of!(Image, stride) == 16);
    assert!(offset_of!(Image, pixels) == 24);
    assert!(size_of::<MeshJob>() == 64);
    assert!(offset_of!(MeshJob, export) == 8);
    assert!(offset_of!(MeshJob, export_len) == 16);
    assert!(offset_of!(MeshJob, input) == 24);
    assert!(offset_of!(MeshJob, input_len) == 32);
    assert!(offset_of!(MeshJob, timeout_ms) == 40);
    assert!(size_of::<MeshResult>() == 32);
    assert!(offset_of!(MeshResult, output_len) == 8);
    assert!(offset_of!(MeshResult, code) == 16);
    assert!(offset_of!(MeshResult, reason) == 20);
    assert!(offset_of!(MeshResult, node) == 24);
    assert!(size_of::<MeshSink>() == 16);
    assert!(size_of::<HwDevice>() == 168);
    assert!(offset_of!(HwDevice, features) == 24);
    assert!(offset_of!(HwDevice, memory) == 32);
    assert!(offset_of!(HwDevice, base_mhz) == 40);
    assert!(offset_of!(HwDevice, native_model) == 56);
    assert!(offset_of!(HwDevice, apic_id) == 60);
    assert!(offset_of!(HwDevice, package) == 64);
    assert!(offset_of!(HwDevice, reserved2) == 70);
    assert!(offset_of!(HwDevice, smt_siblings) == 72);
    assert!(offset_of!(HwDevice, l3_siblings) == 88);
    assert!(offset_of!(HwDevice, l2_kib) == 96);
    assert!(offset_of!(HwDevice, vendor) == 104);
    assert!(offset_of!(HwDevice, name) == 120);
    assert!(size_of::<HwFilter>() == 24);
    assert!(offset_of!(HwFilter, power) == 8);
    assert!(offset_of!(HwFilter, features) == 16);
    assert!(size_of::<PlaceRequest>() == 48 + 24 * PREFER_MAX);
    assert!(offset_of!(PlaceRequest, require) == 16);
    assert!(offset_of!(PlaceRequest, prefer_count) == 40);
    assert!(offset_of!(PlaceRequest, prefer) == 48);
    assert!(size_of::<Placement>() == 32);
    assert!(offset_of!(Placement, devices) == 8);
    assert!(offset_of!(Placement, objective) == 16);
    assert!(offset_of!(Placement, flags) == 24);
    assert!(size_of::<ModeInfo>() == 40);
    assert!(offset_of!(ModeInfo, abilities) == 16);
    assert!(offset_of!(ModeInfo, switching_to) == 24);
    assert!(offset_of!(ModeInfo, deadline_ms) == 32);
    assert!(size_of::<ModeEvent>() == 48);
    assert!(offset_of!(ModeEvent, flags) == 16);
    assert!(offset_of!(ModeEvent, serial) == 24);
    assert!(offset_of!(ModeEvent, deadline_ms) == 32);
    assert!(offset_of!(ModeEvent, abilities) == 40);
    assert!(size_of::<Bytes>() == 16);
    assert!(size_of::<RingSpec>() == 24);
    assert!(size_of::<RingInfo>() == 64);
    assert!(offset_of!(RingInfo, handle) == 8);
    assert!(offset_of!(RingInfo, entries) == 40);
    assert!(offset_of!(RingInfo, mapped) == 48);
    assert!(offset_of!(RingInfo, poll_cpu) == 56);
    assert!(size_of::<RingHeader>() == 256);
    assert!(offset_of!(RingHeader, sq_tail) == 64);
    assert!(offset_of!(RingHeader, cq_head) == 128);
    assert!(offset_of!(RingHeader, cq_tail) == 192);
    assert!(size_of::<RingEntry>() == 64);
    assert!(size_of::<RingCompletion>() == 16);
    assert!(size_of::<CellSpec>() == 56);
    assert!(offset_of!(CellSpec, export) == 8);
    assert!(offset_of!(CellSpec, abilities) == 24);
    assert!(offset_of!(CellSpec, arg) == 32);
    assert!(offset_of!(CellSpec, pipe_size) == 40);
    assert!(offset_of!(CellSpec, memory_max) == 48);
    assert!(size_of::<CellChannel>() == 32);
    assert!(offset_of!(CellChannel, side) == 12);
    assert!(offset_of!(CellChannel, sent) == 16);
    assert!(offset_of!(CellChannel, taken) == 20);
    assert!(size_of::<CellInfo>() == 56);
    assert!(offset_of!(CellInfo, handle) == 8);
    assert!(offset_of!(CellInfo, mapped) == 16);
    assert!(offset_of!(CellInfo, channel) == 24);
    assert!(size_of::<CellStart>() == 56);
    assert!(offset_of!(CellStart, arg) == 8);
    assert!(offset_of!(CellStart, abilities) == 16);
    assert!(offset_of!(CellStart, channel) == 24);
    assert!(cell::TO_APP_SEND_WAITS + 4 <= cell::DATA_OFFSET);
    assert!(size_of::<MemStats>() == 40);
    assert!(offset_of!(MemStats, resident) == 8);
    assert!(offset_of!(MemStats, large) == 16);
    assert!(offset_of!(MemStats, faults) == 24);
    assert!(size_of::<SelfCheck>() == 48);
    assert!(offset_of!(SelfCheck, files) == 8);
    assert!(offset_of!(SelfCheck, bytes) == 16);
    assert!(offset_of!(SelfCheck, fingerprint) == 24);
    assert!(offset_of!(SelfCheck, reserved) == 40);
    assert!(size_of::<NetAddr>() == 8);
    assert!(offset_of!(NetAddr, port) == 4);
    assert!(offset_of!(NetAddr, reserved) == 6);
    assert!(size_of::<NetPoll>() == 16);
    assert!(offset_of!(NetPoll, wanted) == 8);
    assert!(offset_of!(NetPoll, got) == 12);
    assert!(size_of::<NetInfo>() == 40);
    assert!(offset_of!(NetInfo, endpoints) == 8);
    assert!(offset_of!(NetInfo, fast) == 16);
    assert!(offset_of!(NetInfo, checked) == 24);
    assert!(offset_of!(NetInfo, refused) == 32);
};

/// Every argument constant by its `veil.h` name.
pub const C_CONSTANTS: &[(&str, u64)] = &[
    ("VEIL_PROT_READ", prot::READ as u64),
    ("VEIL_PROT_WRITE", prot::WRITE as u64),
    ("VEIL_PROT_EXECUTE", prot::EXECUTE as u64),
    ("VEIL_MEM_SECRET", prot::SECRET as u64),
    ("VEIL_MEM_UP_FRONT", mem_stats::UP_FRONT as u64),
    ("VEIL_SELF_INTACT", self_check::INTACT as u64),
    ("VEIL_SELF_CHANGED", self_check::CHANGED as u64),
    ("VEIL_SELF_NOT_INSTALLED", self_check::NOT_INSTALLED as u64),
    ("VEIL_OPEN_READ", open::READ as u64),
    ("VEIL_OPEN_WRITE", open::WRITE as u64),
    ("VEIL_OPEN_CREATE", open::CREATE as u64),
    ("VEIL_OPEN_TRUNCATE", open::TRUNCATE as u64),
    ("VEIL_OPEN_EXCLUSIVE", open::EXCLUSIVE as u64),
    ("VEIL_FILE_KIND_FILE", file_kind::FILE as u64),
    ("VEIL_FILE_KIND_FOLDER", file_kind::FOLDER as u64),
    ("VEIL_FILE_NAME_MAX", FILE_NAME_MAX as u64),
    ("VEIL_VAULT_NAME_MAX", VAULT_NAME_MAX as u64),
    ("VEIL_VAULT_FILE_MAX", VAULT_FILE_MAX),
    ("VEIL_CPU_ANY", CPU_ANY as u64),
    ("VEIL_WAIT_FOREVER", WAIT_FOREVER),
    ("VEIL_MAX_CPUS", MAX_CPUS as u64),
    ("VEIL_CPU_ALLOWED", cpu_flags::ALLOWED as u64),
    ("VEIL_CPU_BOOT", cpu_flags::BOOT as u64),
    ("VEIL_VALUE_NONE", value_kind::NONE as u64),
    ("VEIL_VALUE_BOOL", value_kind::BOOL as u64),
    ("VEIL_VALUE_INT", value_kind::INT as u64),
    ("VEIL_VALUE_FLOAT", value_kind::FLOAT as u64),
    ("VEIL_VALUE_STRING", value_kind::STRING as u64),
    ("VEIL_UI_EVENT_EMIT", event_kind::EMIT as u64),
    ("VEIL_UI_EVENT_CLOSE", event_kind::CLOSE as u64),
    ("VEIL_UI_EVENT_CANVAS", event_kind::CANVAS as u64),
    ("VEIL_UI_EVENT_KEY", event_kind::KEY as u64),
    ("VEIL_UI_EVENT_ERROR", event_kind::ERROR as u64),
    ("VEIL_UI_EVENT_RELOADED", event_kind::RELOADED as u64),
    ("VEIL_UI_EVENT_POINTER", event_kind::POINTER as u64),
    ("VEIL_UI_EVENT_MODE", event_kind::MODE as u64),
    ("VEIL_UI_EVENT_FIELD", event_kind::FIELD as u64),
    ("VEIL_UI_EVENT_KEY_DOWN", event_kind::KEY_DOWN as u64),
    ("VEIL_UI_EVENT_KEY_UP", event_kind::KEY_UP as u64),
    ("VEIL_WINDOW_KEYS", window_flags::KEYS as u64),
    ("VEIL_FIELD_CHANGED", field_change::CHANGED as u64),
    ("VEIL_FIELD_SUBMITTED", field_change::SUBMITTED as u64),
    ("VEIL_POINTER_PRESS", pointer_action::PRESS as u64),
    ("VEIL_POINTER_RELEASE", pointer_action::RELEASE as u64),
    ("VEIL_POINTER_DRAG", pointer_action::DRAG as u64),
    ("VEIL_UI_EVENT_TRUNCATED", event_flags::TRUNCATED as u64),
    ("VEIL_UI_EVENT_LOST", event_flags::LOST as u64),
    ("VEIL_UI_EVENT_REPEAT", event_flags::REPEAT as u64),
    ("VEIL_UI_EVENT_SHIFT", event_flags::SHIFT as u64),
    ("VEIL_UI_EVENT_CTRL", event_flags::CTRL as u64),
    ("VEIL_UI_EVENT_ALT", event_flags::ALT as u64),
    ("VEIL_CLIPBOARD_MAX", CLIPBOARD_MAX as u64),
    ("VEIL_SOUND_FULL", sound::FULL as u64),
    ("VEIL_SOUND_STREAMS_MAX", sound::STREAMS_MAX as u64),
    ("VEIL_VOICES_MAX", sound::VOICES_MAX as u64),
    ("VEIL_SOUND_PAUSE", sound_control::PAUSE as u64),
    ("VEIL_SOUND_RESUME", sound_control::RESUME as u64),
    ("VEIL_SOUND_FLUSH", sound_control::FLUSH as u64),
    ("VEIL_SOUND_VOLUME", sound_control::VOLUME as u64),
    ("VEIL_SOUND_RATE", sound_control::RATE as u64),
    ("VEIL_VOICE_LOOP", voice_flags::LOOP as u64),
    ("VEIL_PIXEL_BGRA8", pixel_format::BGRA8 as u64),
    ("VEIL_UI_NAME_MAX", ui::NAME_MAX as u64),
    ("VEIL_UI_TEXT_MAX", ui::TEXT_MAX as u64),
    ("VEIL_UI_STRING_MAX", ui::STRING_MAX as u64),
    ("VEIL_UI_TITLE_MAX", ui::TITLE_MAX as u64),
    ("VEIL_UI_CANVAS_MAX", ui::CANVAS_MAX as u64),
    ("VEIL_UI_MAX_SIDE", ui::MAX_SIDE as u64),
    ("VEIL_MESH_DONE", mesh_state::DONE as u64),
    ("VEIL_MESH_FAILED", mesh_state::FAILED as u64),
    ("VEIL_MESH_FAIL_NETWORK", mesh_fail::NETWORK as u64),
    ("VEIL_MESH_FAIL_TIMED_OUT", mesh_fail::TIMED_OUT as u64),
    ("VEIL_MESH_FAIL_REFUSED", mesh_fail::REFUSED as u64),
    ("VEIL_MESH_FAIL_BUSY", mesh_fail::BUSY as u64),
    ("VEIL_MESH_FAIL_KERNEL", mesh_fail::KERNEL as u64),
    ("VEIL_MESH_FAIL_MODULE", mesh_fail::MODULE as u64),
    ("VEIL_MESH_FAIL_TOO_BIG", mesh_fail::TOO_BIG as u64),
    ("VEIL_MESH_EXPORT_MAX", mesh::EXPORT_MAX as u64),
    ("VEIL_MESH_INPUT_MAX", mesh::INPUT_MAX as u64),
    ("VEIL_MESH_OUTPUT_MAX", mesh::OUTPUT_MAX as u64),
    ("VEIL_MESH_TIMEOUT_DEFAULT", mesh::TIMEOUT_DEFAULT),
    ("VEIL_MESH_TIMEOUT_MAX", mesh::TIMEOUT_MAX),
    ("VEIL_HW_CPU", hw_class::CPU as u64),
    ("VEIL_HW_GPU", hw_class::GPU as u64),
    ("VEIL_POWER_UNIFORM", power_class::UNIFORM as u64),
    ("VEIL_POWER_PERFORMANCE", power_class::PERFORMANCE as u64),
    ("VEIL_POWER_EFFICIENCY", power_class::EFFICIENCY as u64),
    ("VEIL_MODE_SECURITY", mode::SECURITY as u64),
    ("VEIL_MODE_PERFORMANCE", mode::PERFORMANCE as u64),
    ("VEIL_MODE_NONE", mode::NONE as u64),
    ("VEIL_MODE_FOLLOWS", mode_how::FOLLOWS as u64),
    ("VEIL_MODE_HELD", mode_how::HELD as u64),
    ("VEIL_MODE_CHANGING", mode_event::CHANGING as u64),
    ("VEIL_MODE_CHANGED", mode_event::CHANGED as u64),
    ("VEIL_MODE_ANSWERED", mode_flags::ANSWERED as u64),
    ("VEIL_MODE_FORCED", mode_flags::FORCED as u64),
    ("VEIL_MODE_CANCELLED", mode_flags::CANCELLED as u64),
    ("VEIL_HW_SIMULATED", hw_flags::SIMULATED as u64),
    ("VEIL_HW_BOOT", hw_flags::BOOT as u64),
    ("VEIL_HW_ALLOWED", hw_flags::ALLOWED as u64),
    ("VEIL_HW_PLACED", hw_flags::PLACED as u64),
    ("VEIL_PLACEMENT_DEFAULT", placement::DEFAULT as u64),
    ("VEIL_PLACEMENT_PERFORMANCE", placement::PERFORMANCE as u64),
    ("VEIL_PLACEMENT_EFFICIENCY", placement::EFFICIENCY as u64),
    ("VEIL_PLACEMENT_BALANCED", placement::BALANCED as u64),
    ("VEIL_SPREAD_ALL", spread::ALL as u64),
    ("VEIL_SPREAD_ONE", spread::ONE as u64),
    ("VEIL_PREFER_MAX", PREFER_MAX as u64),
    ("VEIL_PLACED_BY_NONE", place_source::NONE as u64),
    ("VEIL_PLACED_BY_MANIFEST", place_source::MANIFEST as u64),
    ("VEIL_PLACED_BY_APP", place_source::APP as u64),
    ("VEIL_PLACED_BY_USER", place_source::USER as u64),
    ("VEIL_PLACE_NO_SUCH_KIND", place_flags::NO_SUCH_KIND as u64),
    ("VEIL_PLACE_PREFERENCE_SKIPPED", place_flags::PREFERENCE_SKIPPED as u64),
    ("VEIL_PLACE_SIMULATED", place_flags::SIMULATED as u64),
    ("VEIL_PLACE_RESERVED", place_flags::RESERVED as u64),
    ("VEIL_PLACE_RESERVE", place_request::RESERVE as u64),
    ("VEIL_RING_ENTRIES_MAX", ring::ENTRIES_MAX as u64),
    ("VEIL_RING_COMPLETIONS_MAX", ring::COMPLETIONS_MAX as u64),
    ("VEIL_RING_MAX", ring::MAX as u64),
    ("VEIL_RING_POLL_IDLE_DEFAULT_MS", ring::POLL_IDLE_DEFAULT_MS as u64),
    ("VEIL_RING_POLL_IDLE_MAX_MS", ring::POLL_IDLE_MAX_MS as u64),
    ("VEIL_RING_POLL", ring_spec::POLL as u64),
    ("VEIL_RING_POLLING", ring_flags::POLLING as u64),
    ("VEIL_RING_NEED_WAKEUP", ring_flags::NEED_WAKEUP as u64),
    ("VEIL_RING_SUSPENDED", ring_flags::SUSPENDED as u64),
    ("VEIL_RING_OP_NOP", ring_op::NOP as u64),
    ("VEIL_RING_OP_FILE_READ", ring_op::FILE_READ as u64),
    ("VEIL_RING_OP_FILE_WRITE", ring_op::FILE_WRITE as u64),
    ("VEIL_RING_OP_FILE_SYNC", ring_op::FILE_SYNC as u64),
    ("VEIL_RING_OP_WAKE", ring_op::WAKE as u64),
    ("VEIL_RING_OP_UI_SET", ring_op::UI_SET as u64),
    ("VEIL_RING_OP_UI_CANVAS_PRESENT", ring_op::UI_CANVAS_PRESENT as u64),
    ("VEIL_CELL_MAX", cell::MAX as u64),
    ("VEIL_CELL_EXPORT_MAX", cell::EXPORT_MAX as u64),
    ("VEIL_CELL_PIPE_MIN", cell::PIPE_MIN as u64),
    ("VEIL_CELL_PIPE_MAX", cell::PIPE_MAX as u64),
    ("VEIL_CELL_PIPE_DEFAULT", cell::PIPE_DEFAULT as u64),
    ("VEIL_CELL_MEMORY_DEFAULT", cell::MEMORY_DEFAULT),
    ("VEIL_CELL_MEMORY_MAX", cell::MEMORY_MAX),
    ("VEIL_CELL_DATA_OFFSET", cell::DATA_OFFSET),
    ("VEIL_CELL_FRAME", cell::FRAME),
    ("VEIL_CELL_TAG_PAD", cell::TAG_PAD as u64),
    ("VEIL_CELL_SIDE_APP", cell_side::APP as u64),
    ("VEIL_CELL_SIDE_CELL", cell_side::CELL as u64),
    ("VEIL_CELL_GONE", cell_state::GONE as u64),
    ("VEIL_NET_TCP", net::TCP as u64),
    ("VEIL_NET_UDP", net::UDP as u64),
    ("VEIL_NET_READ", net::READ as u64),
    ("VEIL_NET_WRITE", net::WRITE as u64),
    ("VEIL_NET_ERROR", net::ERROR as u64),
    ("VEIL_NET_HUP", net::HUP as u64),
    ("VEIL_NET_SHUT_READ", net::SHUT_READ as u64),
    ("VEIL_NET_SHUT_WRITE", net::SHUT_WRITE as u64),
    ("VEIL_NET_SHUT_BOTH", net::SHUT_BOTH as u64),
    ("VEIL_NET_LOCAL", net::LOCAL as u64),
    ("VEIL_NET_PEER", net::PEER as u64),
    ("VEIL_NET_RESTRICTED", net::RESTRICTED as u64),
    ("VEIL_NET_FLOWS", net::FLOWS as u64),
    ("VEIL_NET_SOCKETS_MAX", net::SOCKETS_MAX as u64),
    ("VEIL_NET_BACKLOG_MAX", net::BACKLOG_MAX as u64),
    ("VEIL_NET_POLL_MAX", net::POLL_MAX as u64),
    ("VEIL_NET_NAME_MAX", net::NAME_MAX as u64),
    ("VEIL_NET_ENDPOINTS_MAX", endpoint::MAX as u64),
    ("VEIL_CPU_FEATURE_SSE3", cpu_feature::SSE3),
    ("VEIL_CPU_FEATURE_SSSE3", cpu_feature::SSSE3),
    ("VEIL_CPU_FEATURE_SSE4_1", cpu_feature::SSE4_1),
    ("VEIL_CPU_FEATURE_SSE4_2", cpu_feature::SSE4_2),
    ("VEIL_CPU_FEATURE_POPCNT", cpu_feature::POPCNT),
    ("VEIL_CPU_FEATURE_AES", cpu_feature::AES),
    ("VEIL_CPU_FEATURE_PCLMULQDQ", cpu_feature::PCLMULQDQ),
    ("VEIL_CPU_FEATURE_RDRAND", cpu_feature::RDRAND),
    ("VEIL_CPU_FEATURE_AVX", cpu_feature::AVX),
    ("VEIL_CPU_FEATURE_F16C", cpu_feature::F16C),
    ("VEIL_CPU_FEATURE_FMA", cpu_feature::FMA),
    ("VEIL_CPU_FEATURE_AVX2", cpu_feature::AVX2),
    ("VEIL_CPU_FEATURE_BMI1", cpu_feature::BMI1),
    ("VEIL_CPU_FEATURE_BMI2", cpu_feature::BMI2),
    ("VEIL_CPU_FEATURE_ADX", cpu_feature::ADX),
    ("VEIL_CPU_FEATURE_RDSEED", cpu_feature::RDSEED),
    ("VEIL_CPU_FEATURE_SHA", cpu_feature::SHA),
    ("VEIL_CPU_FEATURE_AVX512F", cpu_feature::AVX512F),
    ("VEIL_CPU_FEATURE_AVX512BW", cpu_feature::AVX512BW),
    ("VEIL_CPU_FEATURE_AVX512VL", cpu_feature::AVX512VL),
    ("VEIL_CPU_FEATURE_AVX512_VNNI", cpu_feature::AVX512_VNNI),
    ("VEIL_CPU_FEATURE_AVX_VNNI", cpu_feature::AVX_VNNI),
    ("VEIL_CPU_FEATURE_VAES", cpu_feature::VAES),
    ("VEIL_CPU_FEATURE_GFNI", cpu_feature::GFNI),
];

// =====================================================================
// -----| abilities |-----
// =====================================================================

/// The abilities and grants an app can declare (NATIVE_ABI_DESIGN.md §7,
/// §10), one bit each. Bits are never reused.
pub mod ability {
    // ----- abilities (§7) -----
    pub const FILES_READ: u64 = 1 << 0;
    pub const FILES_WRITE: u64 = 1 << 1;
    pub const NET_CONNECT: u64 = 1 << 2;
    pub const NET_BIND: u64 = 1 << 3;
    pub const PROC_START: u64 = 1 << 4;
    pub const CREW: u64 = 1 << 5;
    pub const CREW_ALL_CPUS: u64 = 1 << 6;
    pub const MESH: u64 = 1 << 7;
    pub const UI_SCRIPT: u64 = 1 << 8;
    pub const UI_USER_SCRIPT: u64 = 1 << 9;
    pub const UI_NOTIFY: u64 = 1 << 10;
    pub const UI_LAUNCH: u64 = 1 << 11;
    pub const UI_CLIPBOARD: u64 = 1 << 12;
    pub const HW_INSPECT: u64 = 1 << 13;
    pub const SOUND_PLAY: u64 = 1 << 14;
    // ----- Performance grants (§10) -----
    pub const PERF_RINGS: u64 = 1 << 32;
    pub const PERF_CORES: u64 = 1 << 33;
    pub const PERF_SLICE: u64 = 1 << 34;
    pub const PERF_MEMORY: u64 = 1 << 35;
    pub const PERF_WRITEBACK: u64 = 1 << 36;
    pub const PERF_FLOWS: u64 = 1 << 37;
    pub const PERF_GPU: u64 = 1 << 38;
    pub const PERF_PREFETCH: u64 = 1 << 39;
    // ----- security grants (§10) -----
    pub const SEC_DROP: u64 = 1 << 48;
    pub const SEC_CELLS: u64 = 1 << 49;
    pub const SEC_SECRET: u64 = 1 << 50;
    pub const SEC_SEAL: u64 = 1 << 51;
    pub const SEC_VAULT: u64 = 1 << 52;
    pub const SEC_ENDPOINTS: u64 = 1 << 53;
    pub const SEC_INPUT: u64 = 1 << 54;
    pub const SEC_SELF_CHECK: u64 = 1 << 55;

    /// Every bit with the name `veil.toml` and the activity log use.
    pub const NAMES: &[(u64, &str)] = &[
        (FILES_READ, "files.read"),
        (FILES_WRITE, "files.write"),
        (NET_CONNECT, "net.connect"),
        (NET_BIND, "net.bind"),
        (PROC_START, "proc.start"),
        (CREW, "crew"),
        (CREW_ALL_CPUS, "crew.all_cpus"),
        (MESH, "mesh"),
        (UI_SCRIPT, "ui.script"),
        (UI_USER_SCRIPT, "ui.user_script"),
        (UI_NOTIFY, "ui.notify"),
        (UI_LAUNCH, "ui.launch"),
        (UI_CLIPBOARD, "ui.clipboard"),
        (HW_INSPECT, "hw.inspect"),
        (SOUND_PLAY, "sound.play"),
        (PERF_RINGS, "perf.rings"),
        (PERF_CORES, "perf.cores"),
        (PERF_SLICE, "perf.slice"),
        (PERF_MEMORY, "perf.memory"),
        (PERF_WRITEBACK, "perf.writeback"),
        (PERF_FLOWS, "perf.flows"),
        (PERF_GPU, "perf.gpu"),
        (PERF_PREFETCH, "perf.prefetch"),
        (SEC_DROP, "sec.drop"),
        (SEC_CELLS, "sec.cells"),
        (SEC_SECRET, "sec.secret"),
        (SEC_SEAL, "sec.seal"),
        (SEC_VAULT, "sec.vault"),
        (SEC_ENDPOINTS, "sec.endpoints"),
        (SEC_INPUT, "sec.input"),
        (SEC_SELF_CHECK, "sec.self_check"),
    ];

    /// Every defined bit.
    pub const ALL: u64 = {
        let mut all = 0;
        let mut i = 0;
        while i < NAMES.len() {
            all |= NAMES[i].0;
            i += 1;
        }
        all
    };

    /// The Performance grants: only in an app's Performance profile.
    pub const PERF_GRANTS: u64 = 0xFF << 32;

    pub fn by_name(name: &str) -> Option<u64> {
        NAMES.iter().find(|(_, n)| *n == name).map(|(b, _)| *b)
    }

    pub fn name(bit: u64) -> Option<&'static str> {
        NAMES.iter().find(|(b, _)| *b == bit).map(|(_, n)| *n)
    }
}

/// Where an app asks to run by default (§9, `placement` in `veil.toml`).
pub mod placement {
    pub const DEFAULT: u32 = 0;
    pub const PERFORMANCE: u32 = 1;
    pub const EFFICIENCY: u32 = 2;
    pub const BALANCED: u32 = 3;

    pub const NAMES: &[(u32, &str)] =
        &[(DEFAULT, "default"), (PERFORMANCE, "performance"), (EFFICIENCY, "efficiency"), (BALANCED, "balanced")];
}

// =====================================================================
// -----| the manifest (.veil section) |-----
// =====================================================================

/// The `.veil` section of a native app (or of a Windows program that uses
/// the bridge): a [`ManifestHeader`] then its strings. All little-endian.
/// `veilpack` writes it from `veil.toml`; the kernel reads it with
/// [`Manifest::parse`] when the program starts.
pub mod manifest {
    pub const MAGIC: [u8; 8] = *b"VEILAPP\x01";
    /// Bytes of [`super::ManifestHeader`].
    pub const HEADER_SIZE: usize = 80;
    pub const NAME_MAX: usize = 64;
    pub const ID_MAX: usize = 128;
    pub const VERSION_MAX: usize = 32;
    /// The UI scripts, joined with NULs.
    pub const UI_MAX: usize = 1024;
    /// The most a manifest can hold.
    pub const MAX_SIZE: usize = 4096;
    /// With [`super::manifest_flags::ENDPOINTS`] the header goes on for
    /// [`super::ManifestExtension`]'s 8 bytes, and the strings start after
    /// it.
    pub const EXTENDED_SIZE: usize = HEADER_SIZE + 8;
}

/// The fixed part of the manifest, at the start of the section. Strings are
/// `(offset, length)` pairs counted from the start of the manifest, in bytes
/// of UTF-8. Byte offsets are in the comments.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ManifestHeader {
    /// 0: [`manifest::MAGIC`].
    pub magic: [u8; 8],
    /// 8: bytes of the whole manifest (header and strings).
    pub total_size: u32,
    /// 12: the oldest kernel ABI version the app runs on.
    pub abi_version: u32,
    /// 16: abilities and grants in both modes.
    pub abilities: u64,
    /// 24: extra grants while the app runs in Security Mode.
    pub security_grants: u64,
    /// 32: extra grants while it runs in Performance Mode.
    pub performance_grants: u64,
    /// 40: a [`placement`] value.
    pub placement: u32,
    /// 44, 48: the app's name, as the user sees it.
    pub name_off: u32,
    pub name_len: u32,
    /// 52, 56: reverse-domain identifier, e.g. `org.example.hello`: names the
    /// app's folders, its activity log entries and the user's VSH override.
    pub id_off: u32,
    pub id_len: u32,
    /// 60, 64: the app's version, free text.
    pub version_off: u32,
    pub version_len: u32,
    /// 68, 72: the app's VSH UI scripts (paths inside its package),
    /// NUL-separated.
    pub ui_off: u32,
    pub ui_len: u32,
    /// 76: [`manifest_flags`] bits (0 before ABI 1.2).
    pub flags: u32,
}

/// `flags` in the manifest.
pub mod manifest_flags {
    /// The app has no console: it isn't given a terminal window when it
    /// starts, and `veil_console_write` goes to the kernel's log. For apps
    /// whose windows are all they show (`console = false` in `veil.toml`).
    pub const NO_CONSOLE: u32 = 1;
    /// The header goes on with a [`super::ManifestExtension`]: where the
    /// app's network endpoints ([`super::endpoint`]) are (ABI 1.10). A
    /// kernel older than that refuses the manifest (an unknown flag), so it
    /// never runs the app without the limits it declared.
    pub const ENDPOINTS: u32 = 2;
    pub const ALL: u32 = NO_CONSOLE | ENDPOINTS;
}

/// What follows the [`ManifestHeader`] when [`manifest_flags::ENDPOINTS`] is
/// set, at byte 80.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ManifestExtension {
    /// 80, 84: the endpoint lines ([`endpoint`]), NUL-separated.
    pub endpoints_off: u32,
    pub endpoints_len: u32,
}

impl ManifestExtension {
    pub fn read(b: &[u8]) -> Option<ManifestExtension> {
        if b.len() < manifest::EXTENDED_SIZE {
            return None;
        }
        Some(ManifestExtension { endpoints_off: u32_at(b, 80), endpoints_len: u32_at(b, 84) })
    }

    pub fn to_bytes(&self) -> [u8; 8] {
        let mut b = [0u8; 8];
        b[0..4].copy_from_slice(&self.endpoints_off.to_le_bytes());
        b[4..8].copy_from_slice(&self.endpoints_len.to_le_bytes());
        b
    }
}

const _: () = assert!(core::mem::size_of::<ManifestHeader>() == manifest::HEADER_SIZE);

fn u32_at(b: &[u8], o: usize) -> u32 {
    u32::from_le_bytes([b[o], b[o + 1], b[o + 2], b[o + 3]])
}

fn u64_at(b: &[u8], o: usize) -> u64 {
    let mut x = [0u8; 8];
    x.copy_from_slice(&b[o..o + 8]);
    u64::from_le_bytes(x)
}

impl ManifestHeader {
    /// Reads a header from the start of `b`.
    pub fn read(b: &[u8]) -> Option<ManifestHeader> {
        if b.len() < manifest::HEADER_SIZE {
            return None;
        }
        let mut magic = [0u8; 8];
        magic.copy_from_slice(&b[0..8]);
        Some(ManifestHeader {
            magic,
            total_size: u32_at(b, 8),
            abi_version: u32_at(b, 12),
            abilities: u64_at(b, 16),
            security_grants: u64_at(b, 24),
            performance_grants: u64_at(b, 32),
            placement: u32_at(b, 40),
            name_off: u32_at(b, 44),
            name_len: u32_at(b, 48),
            id_off: u32_at(b, 52),
            id_len: u32_at(b, 56),
            version_off: u32_at(b, 60),
            version_len: u32_at(b, 64),
            ui_off: u32_at(b, 68),
            ui_len: u32_at(b, 72),
            flags: u32_at(b, 76),
        })
    }

    /// The header's bytes, as [`ManifestHeader::read`] reads them.
    pub fn to_bytes(&self) -> [u8; manifest::HEADER_SIZE] {
        let mut b = [0u8; manifest::HEADER_SIZE];
        b[0..8].copy_from_slice(&self.magic);
        let words32: [(usize, u32); 12] = [
            (8, self.total_size),
            (12, self.abi_version),
            (40, self.placement),
            (44, self.name_off),
            (48, self.name_len),
            (52, self.id_off),
            (56, self.id_len),
            (60, self.version_off),
            (64, self.version_len),
            (68, self.ui_off),
            (72, self.ui_len),
            (76, self.flags),
        ];
        for (o, v) in words32 {
            b[o..o + 4].copy_from_slice(&v.to_le_bytes());
        }
        for (o, v) in [(16, self.abilities), (24, self.security_grants), (32, self.performance_grants)] {
            b[o..o + 8].copy_from_slice(&v.to_le_bytes());
        }
        b
    }
}

/// Why a manifest was refused.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ManifestError {
    TooShort,
    BadMagic,
    /// `total_size` is smaller than the header, bigger than the bytes given
    /// or than [`manifest::MAX_SIZE`].
    BadSize,
    /// A string's range is outside the manifest, too long, or not UTF-8.
    BadString(&'static str),
    /// A bit no [`ability`] has.
    UnknownAbility(u64),
    /// A Performance grant in the both-modes or Security set.
    PerformanceGrantOutsidePerformance(u64),
    BadPlacement(u32),
    /// The id is empty, or has a character other than `a-z 0-9 . - _`.
    BadId,
    /// A [`manifest_flags`] bit this ABI doesn't have.
    UnknownFlags(u32),
    /// Endpoint line `n` (from 0) isn't one ([`endpoint`]).
    BadEndpoint(usize, endpoint::EndpointError),
    /// More than [`endpoint::MAX`] endpoints.
    TooManyEndpoints,
}

impl ManifestError {
    pub fn describe(&self) -> &'static str {
        match self {
            ManifestError::TooShort => "the manifest is shorter than its header",
            ManifestError::BadMagic => "not a VEILOS manifest (bad magic)",
            ManifestError::BadSize => "the manifest's size field is wrong",
            ManifestError::BadString(_) => "a string in the manifest is out of range, too long or not UTF-8",
            ManifestError::UnknownAbility(_) => "the manifest declares an ability this ABI doesn't have",
            ManifestError::PerformanceGrantOutsidePerformance(_) => "a perf.* grant is declared outside the Performance profile",
            ManifestError::BadPlacement(_) => "unknown placement value",
            ManifestError::BadId => "the app id must be non-empty and use only a-z 0-9 . - _",
            ManifestError::UnknownFlags(_) => "the manifest sets a flag this ABI doesn't have",
            ManifestError::BadEndpoint(_, e) => e.describe(),
            ManifestError::TooManyEndpoints => "the manifest declares more endpoints than VEIL_NET_ENDPOINTS_MAX",
        }
    }
}

/// A checked manifest, borrowing the section's bytes.
#[derive(Clone, Copy, Debug)]
pub struct Manifest<'a> {
    pub header: ManifestHeader,
    pub name: &'a str,
    pub id: &'a str,
    pub version: &'a str,
    /// NUL-separated paths (see [`Manifest::ui_scripts`]).
    pub ui: &'a str,
    /// NUL-separated endpoint lines, each checked (see
    /// [`Manifest::endpoints`]); empty without [`manifest_flags::ENDPOINTS`].
    pub endpoints: &'a str,
}

fn string<'a>(b: &'a [u8], start: usize, off: u32, len: u32, max: usize, what: &'static str) -> Result<&'a str, ManifestError> {
    let (off, len) = (off as usize, len as usize);
    if len == 0 {
        return Ok("");
    }
    if len > max || off < start {
        return Err(ManifestError::BadString(what));
    }
    let end = off.checked_add(len).ok_or(ManifestError::BadString(what))?;
    let bytes = b.get(off..end).ok_or(ManifestError::BadString(what))?;
    core::str::from_utf8(bytes).map_err(|_| ManifestError::BadString(what))
}

impl<'a> Manifest<'a> {
    /// Checks and reads the manifest at the start of `b` (the section's
    /// bytes; anything after `total_size` is padding and ignored).
    pub fn parse(b: &'a [u8]) -> Result<Manifest<'a>, ManifestError> {
        let h = ManifestHeader::read(b).ok_or(ManifestError::TooShort)?;
        if h.magic != manifest::MAGIC {
            return Err(ManifestError::BadMagic);
        }
        let total = h.total_size as usize;
        if total < manifest::HEADER_SIZE || total > b.len() || total > manifest::MAX_SIZE {
            return Err(ManifestError::BadSize);
        }
        if h.flags & !manifest_flags::ALL != 0 {
            return Err(ManifestError::UnknownFlags(h.flags & !manifest_flags::ALL));
        }
        let b = &b[..total];
        for set in [h.abilities, h.security_grants, h.performance_grants] {
            if set & !ability::ALL != 0 {
                return Err(ManifestError::UnknownAbility(set & !ability::ALL));
            }
        }
        let misplaced = (h.abilities | h.security_grants) & ability::PERF_GRANTS;
        if misplaced != 0 {
            return Err(ManifestError::PerformanceGrantOutsidePerformance(misplaced));
        }
        if !placement::NAMES.iter().any(|(p, _)| *p == h.placement) {
            return Err(ManifestError::BadPlacement(h.placement));
        }
        // Strings start after the header and its extension.
        let (start, ext) = if h.flags & manifest_flags::ENDPOINTS != 0 {
            if total < manifest::EXTENDED_SIZE {
                return Err(ManifestError::BadSize);
            }
            (manifest::EXTENDED_SIZE, ManifestExtension::read(b))
        } else {
            (manifest::HEADER_SIZE, None)
        };
        let name = string(b, start, h.name_off, h.name_len, manifest::NAME_MAX, "name")?;
        let id = string(b, start, h.id_off, h.id_len, manifest::ID_MAX, "id")?;
        let version = string(b, start, h.version_off, h.version_len, manifest::VERSION_MAX, "version")?;
        let ui = string(b, start, h.ui_off, h.ui_len, manifest::UI_MAX, "ui")?;
        if !valid_id(id) {
            return Err(ManifestError::BadId);
        }
        let endpoints = match ext {
            Some(x) => string(b, start, x.endpoints_off, x.endpoints_len, endpoint::TEXT_MAX, "endpoints")?,
            None => "",
        };
        let mut count = 0;
        for (i, line) in endpoint::lines(endpoints).enumerate() {
            endpoint::parse(line).map_err(|e| ManifestError::BadEndpoint(i, e))?;
            count += 1;
        }
        if count > endpoint::MAX {
            return Err(ManifestError::TooManyEndpoints);
        }
        Ok(Manifest { header: h, name, id, version, ui, endpoints })
    }

    /// The app's network endpoints, in the order declared (each already
    /// checked by [`Manifest::parse`]).
    pub fn endpoints(&self) -> impl Iterator<Item = endpoint::Endpoint<'a>> {
        endpoint::lines(self.endpoints).filter_map(|l| endpoint::parse(l).ok())
    }

    /// The app's UI scripts, in load order.
    pub fn ui_scripts(&self) -> impl Iterator<Item = &'a str> {
        self.ui.split('\0').filter(|s| !s.is_empty())
    }

    /// Abilities and grants in force while the app runs in Performance Mode
    /// (`true`) or Security Mode (`false`).
    pub fn abilities_in(&self, performance: bool) -> u64 {
        self.header.abilities
            | if performance { self.header.performance_grants } else { self.header.security_grants }
    }
}

/// An app id: non-empty, at most [`manifest::ID_MAX`] bytes of `a-z 0-9 . - _`.
pub fn valid_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= manifest::ID_MAX
        && id.bytes().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, b'.' | b'-' | b'_'))
}


/// The native package format (`.vpk`, NATIVE_ABI_DESIGN.md §11): what the
/// kernel's installer and `veilpack` both read. Only the layout and its
/// checks are here; the signature (Ed25519) and the file hashes (BLAKE3)
/// are checked by whoever has the crypto.
///
/// Layout, little-endian:
///
/// | offset | size | field |
/// |---|---|---|
/// | 0 | 8 | [`package::MAGIC`] |
/// | 8 | 4 | header size: where the first file's bytes start |
/// | 12 | 4 | [`package::FORMAT`] |
/// | 16 | 32 | the developer's Ed25519 public key |
/// | 48 | 4 | file count |
/// | 52 | 4 | bytes of paths |
/// | 56 | 64 each | index entries ([`PackageEntry`]) |
/// | | | the paths, UTF-8, then zeros to a multiple of 8 |
/// | header size − 64 | 64 | Ed25519 signature of bytes 0 .. header size − 64 |
///
/// Format 2 is format 1 with key handovers ([`Handover`]): the fixed part
/// grows to 64 bytes, with the handover count at 56 and 4 bytes of zeros at
/// 60, and the handovers (128 bytes each) come between the index entries
/// and the paths. A package with no handover is written as format 1, so
/// older readers still take it.
///
/// The files' bytes follow in index order, with no gaps, to the end of the
/// package. Each index entry holds its file's hash, so the signature
/// covers every byte.
pub mod package {
    pub const MAGIC: [u8; 8] = *b"VPK1\0\0\0\0";
    /// Format 1: no handovers.
    pub const FORMAT: u32 = 1;
    /// Format 2: key handovers.
    pub const FORMAT_HANDOVER: u32 = 2;
    /// Bytes before the index (format 1).
    pub const FIXED_SIZE: usize = 56;
    /// Bytes before the index (format 2).
    pub const FIXED_SIZE_2: usize = 64;
    /// One handover: the old key, the new key, the old key's signature.
    pub const HANDOVER_SIZE: usize = 128;
    /// The most handovers a package carries (a key changed that many times).
    pub const MAX_HANDOVERS: usize = 16;
    /// What every handover's signed message starts with.
    pub const HANDOVER_DOMAIN: &[u8; 24] = b"VEILOS key handover 1\0\0\0";
    /// The longest handover message ([`handover_message`]).
    pub const HANDOVER_MESSAGE_MAX: usize = 24 + 1 + crate::manifest::ID_MAX + 64;
    pub const ENTRY_SIZE: usize = 64;
    pub const SIGNATURE_SIZE: usize = 64;
    /// The largest header, index and signature together.
    pub const MAX_HEADER: usize = 1 << 20;
    pub const MAX_FILES: usize = 1024;
    pub const MAX_PATH: usize = 200;
    /// The largest file in a package, and the largest package.
    pub const MAX_FILE: u64 = 1 << 30;
    pub const MAX_TOTAL: u64 = 4 << 30;
    /// An entry's `encoding`: stored as it is (the only one in format 1).
    pub const STORED: u32 = 0;
    /// An entry's `flags`: the program that runs (exactly one, a `.exe`
    /// at the top of the package).
    pub const ENTRY: u32 = 1;
    /// The file extension, lower case, without the dot.
    pub const EXTENSION: &str = "vpk";
}

/// One file in a package's index.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PackageEntry<'a> {
    /// 0: where its bytes start in the package.
    pub offset: u64,
    /// 8: how many there are.
    pub size: u64,
    /// 16, 20: its path in the package (an offset into the paths, a length).
    pub path: &'a str,
    /// 24: [`package::STORED`].
    pub encoding: u32,
    /// 28: [`package::ENTRY`] or 0.
    pub flags: u32,
    /// 32: BLAKE3 of its bytes.
    pub hash: [u8; 32],
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PackageError {
    TooShort,
    BadMagic,
    /// A format this code doesn't read.
    BadFormat(u32),
    /// The header size doesn't match the index, or is over the limit.
    BadHeaderSize,
    TooManyFiles,
    /// File `n`'s path is out of range, not UTF-8 or not allowed
    /// ([`valid_package_path`]).
    BadPath(usize),
    /// Files `a` and `b` have the same path (case aside), or one is inside
    /// the other.
    PathClash(usize, usize),
    /// File `n` isn't where it should be (right after the one before), or
    /// is too big.
    BadOffset(usize),
    /// The files don't end where the package does, or add up to too much.
    BadLength,
    UnknownEncoding(usize),
    UnknownFlags(usize),
    /// No entry program, more than one, or not a `.exe` at the top.
    BadEntry,
    /// The padding after the paths isn't zeros.
    BadPadding,
    /// Format 2 with no handover or too many, a reserved field that isn't
    /// zero, or handovers that don't make one chain ending at the package's
    /// key ([`Package::handovers`]).
    BadHandovers,
}

impl PackageError {
    pub fn describe(&self) -> &'static str {
        match self {
            PackageError::TooShort => "the file is too short to be a package",
            PackageError::BadMagic => "not a VEILOS package (bad magic)",
            PackageError::BadFormat(_) => "a package format this VEILOS doesn't read",
            PackageError::BadHeaderSize => "the package's header size is wrong",
            PackageError::TooManyFiles => "the package has too many files",
            PackageError::BadPath(_) => "a path in the package isn't allowed",
            PackageError::PathClash(_, _) => "two files in the package have the same path",
            PackageError::BadOffset(_) => "a file in the package isn't where its index says",
            PackageError::BadLength => "the package's length doesn't match its files",
            PackageError::UnknownEncoding(_) => "a file in the package is stored in a way this VEILOS doesn't read",
            PackageError::UnknownFlags(_) => "a file in the package has flags this VEILOS doesn't know",
            PackageError::BadEntry => "the package needs exactly one program to run, a .exe at its top",
            PackageError::BadPadding => "the package's header has bytes where zeros belong",
            PackageError::BadHandovers => "the package's key handovers don't lead from one key to the next and on to the key that signed it",
        }
    }
}

/// A path inside a package: relative, `/`-separated, at most
/// [`package::MAX_PATH`] bytes; each part non-empty, not `.` or `..`, with
/// no control character or any of `\ : * ? " < > |`, and not ending in a
/// dot or a space (which FAT drops).
pub fn valid_package_path(p: &str) -> bool {
    if p.is_empty() || p.len() > package::MAX_PATH {
        return false;
    }
    p.split('/').all(|part| {
        !part.is_empty()
            && part != "."
            && part != ".."
            && !part.ends_with('.')
            && !part.ends_with(' ')
            && part.bytes().all(|c| c >= 0x20 && c != 0x7F && !matches!(c, b'\\' | b':' | b'*' | b'?' | b'"' | b'<' | b'>' | b'|'))
    })
}

/// The header size for `files` files with `paths_len` bytes of paths
/// (format 1).
pub const fn package_header_size(files: usize, paths_len: usize) -> usize {
    package_header_size_with(files, 0, paths_len)
}

/// The header size for `files` files, `handovers` handovers and
/// `paths_len` bytes of paths: format 1 with no handover, else format 2.
pub const fn package_header_size_with(files: usize, handovers: usize, paths_len: usize) -> usize {
    let index_end = if handovers == 0 {
        package::FIXED_SIZE + files * package::ENTRY_SIZE + paths_len
    } else {
        package::FIXED_SIZE_2 + files * package::ENTRY_SIZE + handovers * package::HANDOVER_SIZE + paths_len
    };
    ((index_end + 7) & !7) + package::SIGNATURE_SIZE
}

/// A key handing an app over to another key: `old` signs
/// [`handover_message`] for the app's ID, `old` and `new`. A package signed
/// by `new` carries it, so a machine that pinned `old` to the app takes
/// `new` from then on. Bound to one app ID: a developer moving several apps
/// signs one for each, and can give a single app to someone else.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Handover<'a> {
    pub old: &'a [u8; 32],
    pub new: &'a [u8; 32],
    pub signature: &'a [u8; 64],
}

/// What the old key signs: [`package::HANDOVER_DOMAIN`], the ID's length
/// (one byte), the ID, the old key, the new key. Written into `out`; its
/// length, or `None` for an ID that isn't valid ([`valid_id`]).
pub fn handover_message(id: &str, old: &[u8; 32], new: &[u8; 32], out: &mut [u8; package::HANDOVER_MESSAGE_MAX]) -> Option<usize> {
    if !valid_id(id) {
        return None;
    }
    let mut n = 0;
    for part in [&package::HANDOVER_DOMAIN[..], &[id.len() as u8], id.as_bytes(), old, new] {
        out[n..n + part.len()].copy_from_slice(part);
        n += part.len();
    }
    Some(n)
}

/// A package's header, checked: everything but the signature and the
/// files' hashes.
#[derive(Clone, Copy, Debug)]
pub struct Package<'a> {
    header: &'a [u8],
    format: u32,
    /// Where the index starts.
    fixed: usize,
    count: usize,
    handovers: usize,
    paths: &'a [u8],
}

impl<'a> Package<'a> {
    /// The header size a package says it has, from its first 12 bytes (to
    /// know how much to read before [`Package::parse`]).
    pub fn header_size(start: &[u8]) -> Result<usize, PackageError> {
        if start.len() < 12 {
            return Err(PackageError::TooShort);
        }
        if start[0..8] != package::MAGIC {
            return Err(PackageError::BadMagic);
        }
        let n = u32_at(start, 8) as usize;
        if n < package_header_size(0, 0) || n > package::MAX_HEADER {
            return Err(PackageError::BadHeaderSize);
        }
        Ok(n)
    }

    /// Check `header` (exactly the header's bytes) for a package of
    /// `total` bytes.
    pub fn parse(header: &'a [u8], total: u64) -> Result<Package<'a>, PackageError> {
        let size = Package::header_size(header)?;
        if header.len() != size || (total as u128) < size as u128 {
            return Err(PackageError::BadHeaderSize);
        }
        let format = u32_at(header, 12);
        let fixed = match format {
            package::FORMAT => package::FIXED_SIZE,
            package::FORMAT_HANDOVER => package::FIXED_SIZE_2,
            _ => return Err(PackageError::BadFormat(format)),
        };
        if header.len() < fixed + package::SIGNATURE_SIZE {
            return Err(PackageError::BadHeaderSize);
        }
        let count = u32_at(header, 48) as usize;
        let paths_len = u32_at(header, 52) as usize;
        let handovers = if format == package::FORMAT_HANDOVER {
            if u32_at(header, 60) != 0 {
                return Err(PackageError::BadHandovers);
            }
            match u32_at(header, 56) as usize {
                n @ 1..=package::MAX_HANDOVERS => n,
                _ => return Err(PackageError::BadHandovers),
            }
        } else {
            0
        };
        if count > package::MAX_FILES {
            return Err(PackageError::TooManyFiles);
        }
        if paths_len > package::MAX_HEADER || package_header_size_with(count, handovers, paths_len) != size {
            return Err(PackageError::BadHeaderSize);
        }
        let paths_at = fixed + count * package::ENTRY_SIZE + handovers * package::HANDOVER_SIZE;
        let paths = &header[paths_at..paths_at + paths_len];
        if header[paths_at + paths_len..size - package::SIGNATURE_SIZE].iter().any(|&b| b != 0) {
            return Err(PackageError::BadPadding);
        }
        let pkg = Package { header, format, fixed, count, handovers, paths };

        // The handovers make one chain, each key handing over to the next,
        // the last to the key that signed the package, and no key twice
        // (so the chain has one place to start from any key in it).
        for i in 0..handovers {
            let h = pkg.handover(i);
            let next = if i + 1 < handovers { pkg.handover(i + 1).old } else { pkg.key() };
            if h.new != next || (0..i).any(|j| pkg.handover(j).old == h.old) || h.old == pkg.key() {
                return Err(PackageError::BadHandovers);
            }
        }

        let mut next = size as u64;
        let mut entries = 0;
        for i in 0..count {
            let e = pkg.raw(i)?;
            if !valid_package_path(e.path) {
                return Err(PackageError::BadPath(i));
            }
            if e.offset != next || e.size > package::MAX_FILE {
                return Err(PackageError::BadOffset(i));
            }
            next = next.checked_add(e.size).ok_or(PackageError::BadLength)?;
            if e.encoding != package::STORED {
                return Err(PackageError::UnknownEncoding(i));
            }
            if e.flags & !package::ENTRY != 0 {
                return Err(PackageError::UnknownFlags(i));
            }
            if e.flags & package::ENTRY != 0 {
                let exe = e.path.len() > 4 && e.path[e.path.len() - 4..].eq_ignore_ascii_case(".exe");
                if !exe || e.path.contains('/') {
                    return Err(PackageError::BadEntry);
                }
                entries += 1;
            }
            for j in 0..i {
                let other = pkg.raw(j)?.path;
                if clash(e.path, other) {
                    return Err(PackageError::PathClash(j, i));
                }
            }
        }
        if entries != 1 {
            return Err(PackageError::BadEntry);
        }
        if next != total || next > package::MAX_TOTAL {
            return Err(PackageError::BadLength);
        }
        Ok(pkg)
    }

    fn raw(&self, i: usize) -> Result<PackageEntry<'a>, PackageError> {
        let b = &self.header[self.fixed + i * package::ENTRY_SIZE..][..package::ENTRY_SIZE];
        let off = u32_at(b, 16) as usize;
        let len = u32_at(b, 20) as usize;
        let bytes = off.checked_add(len).and_then(|end| self.paths.get(off..end)).ok_or(PackageError::BadPath(i))?;
        let path = core::str::from_utf8(bytes).map_err(|_| PackageError::BadPath(i))?;
        let mut hash = [0u8; 32];
        hash.copy_from_slice(&b[32..64]);
        Ok(PackageEntry { offset: u64_at(b, 0), size: u64_at(b, 8), path, encoding: u32_at(b, 24), flags: u32_at(b, 28), hash })
    }

    pub fn len(&self) -> usize {
        self.count
    }

    pub fn is_empty(&self) -> bool {
        self.count == 0
    }

    /// File `i` (checked by `parse`).
    pub fn entry(&self, i: usize) -> PackageEntry<'a> {
        self.raw(i).expect("checked by parse")
    }

    pub fn entries(&self) -> impl Iterator<Item = PackageEntry<'a>> + '_ {
        (0..self.count).map(move |i| self.entry(i))
    }

    /// The program that runs.
    pub fn entry_program(&self) -> PackageEntry<'a> {
        self.entries().find(|e| e.flags & package::ENTRY != 0).expect("checked by parse")
    }

    pub fn key(&self) -> &'a [u8; 32] {
        self.header[16..48].try_into().expect("32 bytes")
    }

    /// [`package::FORMAT`] or [`package::FORMAT_HANDOVER`].
    pub fn format(&self) -> u32 {
        self.format
    }

    /// Handover `i`, oldest first. Checked by `parse` to make one chain
    /// ending at [`Package::key`]; their signatures are the reader's to
    /// check, with [`handover_message`] and the app's ID.
    pub fn handover(&self, i: usize) -> Handover<'a> {
        let b = &self.header[self.fixed + self.count * package::ENTRY_SIZE + i * package::HANDOVER_SIZE..][..package::HANDOVER_SIZE];
        Handover {
            old: b[0..32].try_into().expect("32 bytes"),
            new: b[32..64].try_into().expect("32 bytes"),
            signature: b[64..128].try_into().expect("64 bytes"),
        }
    }

    pub fn handovers(&self) -> impl Iterator<Item = Handover<'a>> + '_ {
        (0..self.handovers).map(move |i| self.handover(i))
    }

    /// The handovers from `pinned` on to the package's key: those to check
    /// on a machine where `pinned` is the app's key. `None` if `pinned`
    /// isn't in the chain (or is the package's own key: nothing to follow).
    pub fn handovers_from(&self, pinned: &[u8; 32]) -> Option<core::ops::Range<usize>> {
        (0..self.handovers).find(|&i| self.handover(i).old == pinned).map(|i| i..self.handovers)
    }

    /// What the signature signs.
    pub fn signed(&self) -> &'a [u8] {
        &self.header[..self.header.len() - package::SIGNATURE_SIZE]
    }

    pub fn signature(&self) -> &'a [u8; 64] {
        self.header[self.header.len() - package::SIGNATURE_SIZE..].try_into().expect("64 bytes")
    }

    /// The sum of the files' sizes.
    pub fn content_size(&self) -> u64 {
        self.entries().map(|e| e.size).sum()
    }
}

/// Same path, case aside, or one a folder the other is in.
fn clash(a: &str, b: &str) -> bool {
    let (short, long) = if a.len() <= b.len() { (a, b) } else { (b, a) };
    long.len() >= short.len()
        && long.as_bytes()[..short.len()].eq_ignore_ascii_case(short.as_bytes())
        && (long.len() == short.len() || long.as_bytes()[short.len()] == b'/')
}

/// A key's fingerprint as people read it: `fp` (the first 16 bytes of the
/// key's BLAKE3 hash) as eight groups of four hex digits.
pub fn format_fingerprint(fp: &[u8; 16]) -> [u8; 39] {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = [b' '; 39];
    for (i, pair) in fp.chunks(2).enumerate() {
        let at = i * 5;
        out[at] = HEX[(pair[0] >> 4) as usize];
        out[at + 1] = HEX[(pair[0] & 15) as usize];
        out[at + 2] = HEX[(pair[1] >> 4) as usize];
        out[at + 3] = HEX[(pair[1] & 15) as usize];
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A package of `files` (path, bytes, flags): header and data.
    fn vpk(files: &[(&str, &[u8], u32)]) -> Vec<u8> {
        let paths: Vec<u8> = files.iter().flat_map(|f| f.0.bytes()).collect();
        let size = package_header_size(files.len(), paths.len());
        let mut h = vec![0u8; size];
        h[0..8].copy_from_slice(&package::MAGIC);
        h[8..12].copy_from_slice(&(size as u32).to_le_bytes());
        h[12..16].copy_from_slice(&package::FORMAT.to_le_bytes());
        h[16..48].copy_from_slice(&[7u8; 32]);
        h[48..52].copy_from_slice(&(files.len() as u32).to_le_bytes());
        h[52..56].copy_from_slice(&(paths.len() as u32).to_le_bytes());
        let (mut off, mut path_off) = (size as u64, 0u32);
        for (i, (path, data, flags)) in files.iter().enumerate() {
            let e = &mut h[package::FIXED_SIZE + i * package::ENTRY_SIZE..][..package::ENTRY_SIZE];
            e[0..8].copy_from_slice(&off.to_le_bytes());
            e[8..16].copy_from_slice(&(data.len() as u64).to_le_bytes());
            e[16..20].copy_from_slice(&path_off.to_le_bytes());
            e[20..24].copy_from_slice(&(path.len() as u32).to_le_bytes());
            e[28..32].copy_from_slice(&flags.to_le_bytes());
            e[32..64].copy_from_slice(&[i as u8; 32]);
            off += data.len() as u64;
            path_off += path.len() as u32;
        }
        let at = package::FIXED_SIZE + files.len() * package::ENTRY_SIZE;
        h[at..at + paths.len()].copy_from_slice(&paths);
        h[size - 64..].copy_from_slice(&[9u8; 64]);
        for f in files {
            h.extend_from_slice(f.1);
        }
        h
    }

    fn parse_vpk(b: &[u8]) -> Result<(), PackageError> {
        let n = Package::header_size(b)?;
        Package::parse(&b[..n], b.len() as u64).map(|_| ())
    }

    #[test]
    fn package_reads_back() {
        let b = vpk(&[("app.exe", b"MZ program", package::ENTRY), ("ui/main.vsh", b"window {}", 0), ("empty", b"", 0)]);
        let n = Package::header_size(&b).unwrap();
        assert_eq!(n % 8, 0);
        let p = Package::parse(&b[..n], b.len() as u64).unwrap();
        assert_eq!(p.len(), 3);
        assert_eq!(p.entry_program().path, "app.exe");
        let ui = p.entry(1);
        assert_eq!((ui.path, ui.size, ui.hash), ("ui/main.vsh", 9, [1u8; 32]));
        assert_eq!(&b[ui.offset as usize..][..9], b"window {}");
        assert_eq!(p.key(), &[7u8; 32]);
        assert_eq!(p.signature(), &[9u8; 64]);
        assert_eq!(p.signed().len(), n - 64);
        assert_eq!(p.content_size(), 19);
    }

    #[test]
    fn package_structure_is_checked() {
        let good = vpk(&[("app.exe", b"MZ", package::ENTRY)]);
        let mut b = good.clone();
        b[0] = b'X';
        assert_eq!(parse_vpk(&b), Err(PackageError::BadMagic));
        let mut b = good.clone();
        b[12] = 3;
        assert_eq!(parse_vpk(&b), Err(PackageError::BadFormat(3)));
        // A byte more or less than the files.
        let mut b = good.clone();
        b.push(0);
        assert_eq!(parse_vpk(&b), Err(PackageError::BadLength));
        assert_eq!(parse_vpk(&good[..good.len() - 1]), Err(PackageError::BadLength));
        // The header size not matching the index.
        let mut b = good.clone();
        b[48] = 2;
        assert_eq!(parse_vpk(&b), Err(PackageError::BadHeaderSize));
        // Padding that isn't zeros ("app.exe" is 7 bytes: one of padding).
        let mut b = good.clone();
        let pad = package::FIXED_SIZE + package::ENTRY_SIZE + 7;
        b[pad] = 1;
        assert_eq!(parse_vpk(&b), Err(PackageError::BadPadding));
        // A gap between files.
        let mut b = vpk(&[("app.exe", b"MZ", package::ENTRY), ("b", b"x", 0)]);
        let e1 = package::FIXED_SIZE + package::ENTRY_SIZE;
        b[e1] += 1;
        assert_eq!(parse_vpk(&b), Err(PackageError::BadOffset(1)));
        let mut b = good.clone();
        b[package::FIXED_SIZE + 24] = 1;
        assert_eq!(parse_vpk(&b), Err(PackageError::UnknownEncoding(0)));
        let mut b = good.clone();
        b[package::FIXED_SIZE + 28] = 3;
        assert_eq!(parse_vpk(&b), Err(PackageError::UnknownFlags(0)));
    }

    #[test]
    fn package_paths_and_entry() {
        for bad in ["", "/abs", "a//b", "../x", "a/./b", "dir/", "a\\b", "c:x", "dot.", "sp ", "a\u{1}b"] {
            assert!(!valid_package_path(bad), "{bad:?}");
        }
        assert!(valid_package_path("ui/main.vsh"));
        assert!(valid_package_path(".config/x"));
        assert!(!valid_package_path(&"a".repeat(package::MAX_PATH + 1)));
        let e = package::ENTRY;
        assert_eq!(parse_vpk(&vpk(&[("app.exe", b"", e), ("../x", b"", 0)])), Err(PackageError::BadPath(1)));
        assert_eq!(parse_vpk(&vpk(&[("app.exe", b"", e), ("App.EXE", b"", 0)])), Err(PackageError::PathClash(0, 1)));
        assert_eq!(parse_vpk(&vpk(&[("app.exe", b"", e), ("d", b"", 0), ("D/f", b"", 0)])), Err(PackageError::PathClash(1, 2)));
        assert!(parse_vpk(&vpk(&[("app.exe", b"", e), ("d", b"", 0), ("db", b"", 0)])).is_ok());
        assert_eq!(parse_vpk(&vpk(&[("lib.dll", b"", 0)])), Err(PackageError::BadEntry));
        assert_eq!(parse_vpk(&vpk(&[("a.exe", b"", e), ("b.exe", b"", e)])), Err(PackageError::BadEntry));
        assert_eq!(parse_vpk(&vpk(&[("bin/a.exe", b"", e)])), Err(PackageError::BadEntry));
        assert_eq!(parse_vpk(&vpk(&[("a.txt", b"", e)])), Err(PackageError::BadEntry));
    }

    /// A format 2 package of one program, signed (in the header) by `key`,
    /// carrying `chain` as (old, new) pairs.
    fn vpk2(key: [u8; 32], chain: &[([u8; 32], [u8; 32])]) -> Vec<u8> {
        let path = b"app.exe";
        let size = package_header_size_with(1, chain.len(), path.len());
        let mut h = vec![0u8; size];
        h[0..8].copy_from_slice(&package::MAGIC);
        h[8..12].copy_from_slice(&(size as u32).to_le_bytes());
        h[12..16].copy_from_slice(&package::FORMAT_HANDOVER.to_le_bytes());
        h[16..48].copy_from_slice(&key);
        h[48..52].copy_from_slice(&1u32.to_le_bytes());
        h[52..56].copy_from_slice(&(path.len() as u32).to_le_bytes());
        h[56..60].copy_from_slice(&(chain.len() as u32).to_le_bytes());
        let e = &mut h[package::FIXED_SIZE_2..][..package::ENTRY_SIZE];
        e[0..8].copy_from_slice(&(size as u64 + 0).to_le_bytes());
        e[8..16].copy_from_slice(&2u64.to_le_bytes());
        e[20..24].copy_from_slice(&(path.len() as u32).to_le_bytes());
        e[28..32].copy_from_slice(&package::ENTRY.to_le_bytes());
        let mut at = package::FIXED_SIZE_2 + package::ENTRY_SIZE;
        for (i, (old, new)) in chain.iter().enumerate() {
            h[at..at + 32].copy_from_slice(old);
            h[at + 32..at + 64].copy_from_slice(new);
            h[at + 64..at + 128].copy_from_slice(&[i as u8 + 1; 64]);
            at += package::HANDOVER_SIZE;
        }
        h[at..at + path.len()].copy_from_slice(path);
        h.extend_from_slice(b"MZ");
        h
    }

    #[test]
    fn handover_chain() {
        let (a, b, c) = ([1u8; 32], [2u8; 32], [3u8; 32]);
        let bytes = vpk2(c, &[(a, b), (b, c)]);
        let n = Package::header_size(&bytes).unwrap();
        let p = Package::parse(&bytes[..n], bytes.len() as u64).unwrap();
        assert_eq!(p.format(), package::FORMAT_HANDOVER);
        assert_eq!(p.entry_program().path, "app.exe");
        let hs: Vec<_> = p.handovers().collect();
        assert_eq!((hs[0].old, hs[0].new, hs[1].old, hs[1].new), (&a, &b, &b, &c));
        assert_eq!(hs[1].signature, &[2u8; 64]);
        assert_eq!(p.handovers_from(&a), Some(0..2));
        assert_eq!(p.handovers_from(&b), Some(1..2));
        assert_eq!(p.handovers_from(&c), None);
        assert_eq!(p.handovers_from(&[9u8; 32]), None);
        // The signature covers the handovers.
        assert!(p.signed().len() > package::FIXED_SIZE_2 + package::ENTRY_SIZE + 2 * package::HANDOVER_SIZE);

        // Not a chain: a gap, not ending at the package's key, a loop.
        assert_eq!(parse_vpk(&vpk2(c, &[(a, b), (a, c)])), Err(PackageError::BadHandovers));
        assert_eq!(parse_vpk(&vpk2(c, &[(a, b)])), Err(PackageError::BadHandovers));
        assert_eq!(parse_vpk(&vpk2(c, &[(c, a), (a, c)])), Err(PackageError::BadHandovers));
        assert_eq!(parse_vpk(&vpk2(c, &[(a, b), (b, a), (a, c)])), Err(PackageError::BadHandovers));
        // Format 2 with none, too many, or the reserved field set.
        assert_eq!(parse_vpk(&vpk2(c, &[])), Err(PackageError::BadHandovers));
        let mut keys: Vec<[u8; 32]> = (0..=package::MAX_HANDOVERS as u8).map(|i| [100 + i; 32]).collect();
        keys.push(c);
        let long: Vec<_> = keys.windows(2).map(|w| (w[0], w[1])).collect();
        assert_eq!(parse_vpk(&vpk2(c, &long)), Err(PackageError::BadHandovers));
        assert!(parse_vpk(&vpk2(c, &long[1..])).is_ok());
        let mut t = vpk2(c, &[(a, c)]);
        t[60] = 1;
        assert_eq!(parse_vpk(&t), Err(PackageError::BadHandovers));
        // Format 1 has none.
        let one = vpk(&[("app.exe", b"MZ", package::ENTRY)]);
        let n = Package::header_size(&one).unwrap();
        let p = Package::parse(&one[..n], one.len() as u64).unwrap();
        assert_eq!((p.format(), p.handovers().count(), p.handovers_from(&a)), (package::FORMAT, 0, None));
    }

    #[test]
    fn handover_message_layout() {
        let mut m = [0u8; package::HANDOVER_MESSAGE_MAX];
        let n = handover_message("org.example.app", &[1; 32], &[2; 32], &mut m).unwrap();
        assert_eq!(n, 24 + 1 + 15 + 64);
        assert_eq!(&m[..24], package::HANDOVER_DOMAIN);
        assert_eq!(m[24], 15);
        assert_eq!(&m[25..40], b"org.example.app");
        assert_eq!((&m[40..72], &m[72..104]), (&[1u8; 32][..], &[2u8; 32][..]));
        assert_eq!(handover_message("Bad.ID", &[1; 32], &[2; 32], &mut m), None);
        let long = "a".repeat(manifest::ID_MAX);
        assert_eq!(handover_message(&long, &[1; 32], &[2; 32], &mut m), Some(package::HANDOVER_MESSAGE_MAX));
    }

    #[test]
    fn fingerprint_groups() {
        let fp: [u8; 16] = core::array::from_fn(|i| (i * 17) as u8);
        assert_eq!(&format_fingerprint(&fp), b"0011 2233 4455 6677 8899 aabb ccdd eeff");
    }

    fn sample() -> Vec<u8> {
        let strings: [&[u8]; 4] = [b"Hello", b"org.example.hello", b"1.0", b"ui.vsh\0more.vsh"];
        let mut h = ManifestHeader {
            magic: manifest::MAGIC,
            abi_version: ABI_VERSION,
            abilities: ability::FILES_READ,
            security_grants: ability::SEC_DROP,
            performance_grants: ability::PERF_WRITEBACK,
            placement: placement::EFFICIENCY,
            flags: manifest_flags::NO_CONSOLE,
            ..Default::default()
        };
        let mut body = Vec::new();
        let mut off = manifest::HEADER_SIZE as u32;
        let mut spans = [(0u32, 0u32); 4];
        for (i, s) in strings.iter().enumerate() {
            spans[i] = (off, s.len() as u32);
            body.extend_from_slice(s);
            off += s.len() as u32;
        }
        (h.name_off, h.name_len) = spans[0];
        (h.id_off, h.id_len) = spans[1];
        (h.version_off, h.version_len) = spans[2];
        (h.ui_off, h.ui_len) = spans[3];
        h.total_size = off;
        let mut out = h.to_bytes().to_vec();
        out.extend_from_slice(&body);
        out.resize(512, 0); // section padding
        out
    }

    #[test]
    fn round_trip() {
        let b = sample();
        let m = Manifest::parse(&b).unwrap();
        assert_eq!(m.name, "Hello");
        assert_eq!(m.id, "org.example.hello");
        assert_eq!(m.version, "1.0");
        assert_eq!(m.header.flags, manifest_flags::NO_CONSOLE);
        assert_eq!(m.ui_scripts().collect::<Vec<_>>(), ["ui.vsh", "more.vsh"]);
        assert_eq!(m.abilities_in(true), ability::FILES_READ | ability::PERF_WRITEBACK);
        assert_eq!(m.abilities_in(false), ability::FILES_READ | ability::SEC_DROP);
        assert_eq!(ManifestHeader::read(&m.header.to_bytes()), Some(m.header));
    }

    #[test]
    fn refusals() {
        let mut b = sample();
        b[0] = b'X';
        assert_eq!(Manifest::parse(&b).unwrap_err(), ManifestError::BadMagic);

        let mut b = sample();
        b[16..24].copy_from_slice(&ability::PERF_CORES.to_le_bytes());
        assert!(matches!(Manifest::parse(&b), Err(ManifestError::PerformanceGrantOutsidePerformance(_))));

        let mut b = sample();
        b[16..24].copy_from_slice(&(1u64 << 30).to_le_bytes());
        assert!(matches!(Manifest::parse(&b), Err(ManifestError::UnknownAbility(_))));

        let mut b = sample();
        b[8..12].copy_from_slice(&10_000u32.to_le_bytes());
        assert_eq!(Manifest::parse(&b).unwrap_err(), ManifestError::BadSize);

        let mut b = sample();
        b[56..60].copy_from_slice(&5_000u32.to_le_bytes()); // id_len past the end
        assert!(matches!(Manifest::parse(&b), Err(ManifestError::BadString("id"))));

        let mut b = sample();
        b[76..80].copy_from_slice(&4u32.to_le_bytes());
        assert_eq!(Manifest::parse(&b).unwrap_err(), ManifestError::UnknownFlags(4));

        // ENDPOINTS set on a manifest whose strings start at 80: the
        // extension would overlap them.
        let mut b = sample();
        b[76..80].copy_from_slice(&(manifest_flags::NO_CONSOLE | manifest_flags::ENDPOINTS).to_le_bytes());
        assert!(matches!(Manifest::parse(&b), Err(ManifestError::BadString(_))));

        assert_eq!(Manifest::parse(&[0u8; 10]).unwrap_err(), ManifestError::TooShort);
    }

    fn with_endpoints(lines: &[&str]) -> Vec<u8> {
        let text = lines.join("\0");
        let strings: [&[u8]; 3] = [b"Net", b"org.example.net", text.as_bytes()];
        let mut h = ManifestHeader {
            magic: manifest::MAGIC,
            abi_version: ABI_VERSION,
            performance_grants: ability::PERF_FLOWS,
            security_grants: ability::SEC_ENDPOINTS,
            flags: manifest_flags::ENDPOINTS,
            ..Default::default()
        };
        let mut off = manifest::EXTENDED_SIZE as u32;
        let mut spans = [(0u32, 0u32); 3];
        let mut body = Vec::new();
        for (i, s) in strings.iter().enumerate() {
            spans[i] = (off, s.len() as u32);
            body.extend_from_slice(s);
            off += s.len() as u32;
        }
        (h.name_off, h.name_len) = spans[0];
        (h.id_off, h.id_len) = spans[1];
        h.total_size = off;
        let x = ManifestExtension { endpoints_off: spans[2].0, endpoints_len: spans[2].1 };
        let mut out = h.to_bytes().to_vec();
        out.extend_from_slice(&x.to_bytes());
        out.extend_from_slice(&body);
        out
    }

    #[test]
    fn endpoints_in_the_manifest() {
        let b = with_endpoints(&["tcp example.com:443", "udp 10.0.2.0/24:any", "listen tcp 8080"]);
        let m = Manifest::parse(&b).unwrap();
        let e: Vec<_> = m.endpoints().collect();
        assert_eq!(e.len(), 3);
        assert_eq!(e[0].host, endpoint::Host::Name("example.com"));
        assert_eq!(e[1].host, endpoint::Host::Net { ip: [10, 0, 2, 0], prefix: 24 });
        assert!(e[2].listen);

        let b = with_endpoints(&["tcp example.com:443", "tcp example.com:0"]);
        assert_eq!(Manifest::parse(&b).unwrap_err(), ManifestError::BadEndpoint(1, endpoint::EndpointError::Port));

        let many: Vec<String> = (1..=33).map(|p| format!("tcp 10.0.0.1:{p}")).collect();
        let refs: Vec<&str> = many.iter().map(|s| s.as_str()).collect();
        assert_eq!(Manifest::parse(&with_endpoints(&refs)).unwrap_err(), ManifestError::TooManyEndpoints);

        // A string reaching back into the extension is refused.
        let mut b = with_endpoints(&["tcp *:80"]);
        b[44..48].copy_from_slice(&84u32.to_le_bytes());
        assert!(matches!(Manifest::parse(&b), Err(ManifestError::BadString("name"))));
    }

    #[test]
    fn endpoint_lines() {
        use endpoint::{parse, EndpointError as E, Host};
        let e = parse("tcp 192.168.1.10:443").unwrap();
        assert!(e.allows_addr(false, [192, 168, 1, 10], 443));
        assert!(!e.allows_addr(true, [192, 168, 1, 10], 443));
        assert!(!e.allows_addr(false, [192, 168, 1, 10], 444));
        assert!(!e.allows_addr(false, [192, 168, 1, 11], 443));
        assert!(!e.allows_listen(false, 443));

        let e = parse("any 10.0.0.0/8:any").unwrap();
        assert!(e.allows_addr(true, [10, 200, 3, 4], 53));
        assert!(e.allows_addr(false, [10, 0, 0, 1], 1));
        assert!(!e.allows_addr(false, [11, 0, 0, 1], 1));
        let e = parse("udp 0.0.0.0/0:53").unwrap();
        assert!(e.allows_addr(true, [8, 8, 8, 8], 53));

        let e = parse("tcp *.example.com:443").unwrap();
        assert!(e.names("api.example.com"));
        assert!(e.names("A.B.Example.COM."));
        assert!(!e.names("example.com"));
        assert!(!e.names("badexample.com"));
        assert!(e.allows_named(false, "api.example.com", 443));
        assert!(!e.allows_named(false, "api.example.com", 80));
        assert!(!e.allows_addr(false, [1, 2, 3, 4], 443));

        let e = parse("tcp example.com:any").unwrap();
        assert!(e.names("example.com") && e.names("EXAMPLE.com.") && !e.names("www.example.com"));

        let e = parse("  listen   udp   any ").unwrap();
        assert!(e.allows_listen(true, 5000) && !e.allows_listen(false, 5000));
        assert!(!e.allows_addr(true, [1, 1, 1, 1], 5000));
        assert!(!e.names("anything"));

        let e = parse("tcp *:any").unwrap();
        assert_eq!(e.host, Host::Any);
        assert!(e.names("x.org") && e.allows_addr(false, [1, 1, 1, 1], 9));

        assert_eq!(parse(""), Err(E::Form));
        assert_eq!(parse("tcp"), Err(E::Form));
        assert_eq!(parse("tcp example.com"), Err(E::Form));
        assert_eq!(parse("tcp example.com:443 extra"), Err(E::Form));
        assert_eq!(parse("listen tcp"), Err(E::Form));
        assert_eq!(parse("icmp 1.2.3.4:1"), Err(E::Proto));
        assert_eq!(parse("TCP 1.2.3.4:1"), Err(E::Proto));
        assert_eq!(parse("tcp Example.com:1"), Err(E::Host));
        assert_eq!(parse("tcp 1.2.3:1"), Err(E::Host));
        assert_eq!(parse("tcp 256.1.1.1:1"), Err(E::Host));
        assert_eq!(parse("tcp 01.1.1.1:1"), Err(E::Host));
        assert_eq!(parse("tcp 10.0.0.1/8:1"), Err(E::HostBits));
        assert_eq!(parse("tcp 10.0.0.0/33:1"), Err(E::Host));
        assert_eq!(parse("tcp -a.com:1"), Err(E::Host));
        assert_eq!(parse("tcp a..com:1"), Err(E::Host));
        assert_eq!(parse("tcp *.*.com:1"), Err(E::Host));
        assert_eq!(parse("tcp a.com:65536"), Err(E::Port));
        assert_eq!(parse("tcp a.com:+1"), Err(E::Port));
        assert_eq!(parse("listen tcp 0"), Err(E::Port));
    }

    #[test]
    fn calls_are_unique_and_in_the_block() {
        for (i, a) in CALLS.iter().enumerate() {
            assert!(is_veil_call(a.number), "{}", a.export);
            assert!(a.export.starts_with("veil_"));
            for b in &CALLS[i + 1..] {
                assert_ne!(a.number, b.number, "{} and {}", a.export, b.export);
                assert_ne!(a.export, b.export);
            }
            // The argument count matches the C parameter list.
            let params = if a.params == "void" { 0 } else { a.params.split(',').count() };
            assert_eq!(params, a.args as usize, "{}", a.export);
        }
        assert!(!is_veil_call(nt_like_last()));
    }

    /// The last NT number VEILOS's ntdll uses (BASE + 98 = 0x0200_0062,
    /// nt_abi::sys::END being BASE + 99); the native block starts well
    /// above it.
    fn nt_like_last() -> u64 {
        0x0200_0062
    }

    #[test]
    fn library_functions_are_unique_and_not_calls() {
        for (i, f) in LIBRARY.iter().enumerate() {
            assert!(f.export.starts_with("veil_"), "{}", f.export);
            assert!(find_call(f.export).is_none(), "{}", f.export);
            assert!(LIBRARY[i + 1..].iter().all(|g| g.export != f.export));
        }
    }

    #[test]
    fn ability_names_are_unique() {
        for (i, (b, n)) in ability::NAMES.iter().enumerate() {
            assert_eq!(b.count_ones(), 1, "{n}");
            assert_eq!(ability::by_name(n), Some(*b));
            for (b2, n2) in &ability::NAMES[i + 1..] {
                assert_ne!(b, b2);
                assert_ne!(n, n2);
            }
        }
    }
}
