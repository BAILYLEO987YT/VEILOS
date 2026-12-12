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
pub const ABI_VERSION: u32 = 1 << 16;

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
    /// program's image can't be emptied, and a deleted file's name can't be
    /// used again until its last handle closes.
    pub const BUSY: Status = -13;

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
            _ => "VEIL_UNKNOWN_STATUS",
        }
    }

    /// Every status, for `veil.h`.
    pub const ALL: &[Status] = &[
        OK, INVALID_ARGUMENT, BAD_POINTER, NOT_IMPLEMENTED, UNKNOWN_CALL, DENIED,
        NOT_FOUND, NO_MEMORY, TOO_SMALL, IO_ERROR, ALREADY_EXISTS, BAD_HANDLE,
        IS_FOLDER, BUSY,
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
    /// refused (VEIL_DENIED) where the app's mode enforces W^X.
    MEM_ALLOC = PROCESS + 0x01, "veil_mem_alloc", "VeilStatus", ("uint64_t size, uint32_t protect, void **out", 3);
    /// Frees a region `veil_mem_alloc` gave, by its address.
    MEM_FREE = PROCESS + 0x02, "veil_mem_free", "VeilStatus", ("void *base", 1);
    /// Changes the protection of the pages covering `base .. base + size`
    /// (`base` page-aligned, the range inside one region `veil_mem_alloc`
    /// gave) to `protect`, as for `veil_mem_alloc`.
    MEM_PROTECT = PROCESS + 0x03, "veil_mem_protect", "VeilStatus", ("void *base, uint64_t size, uint32_t protect", 3);

    /// Opens the file at `path` (UTF-8, `path_len` bytes, `/`-separated;
    /// relative to the app's own folder unless it starts with `/`) with
    /// `flags` (VEIL_OPEN_*) and writes its handle to `*out`. Reading needs
    /// the files.read ability; writing, creating or emptying files.write
    /// (VEIL_DENIED, logged, without them), in the app's folder too.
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
    /// files.read.
    FILE_STAT = FILE + 0x04, "veil_file_stat", "VeilStatus", ("const char *path, uint64_t path_len, VeilFileInfo *info", 3);
    /// Writes `len` bytes of UTF-8 text to the app's console (its terminal
    /// window, or the log when it has none).
    CONSOLE_WRITE = FILE + 0x80, "veil_console_write", "VeilStatus", ("const char *text, uint64_t len", 2);

    /// Writes the kernel's ABI version (major << 16 | minor) to `*out`.
    SYS_VERSION = SYSTEM + 0x00, "veil_sys_version", "VeilStatus", ("uint32_t *out", 1);
    /// 1 if the kernel does call `number` (a VEIL_CALL_* value), else 0.
    SYS_HAS = SYSTEM + 0x01, "veil_sys_has", "VeilStatus", ("uint64_t number", 1);
}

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

/// An open file (later also other kernel objects). 0 is never a handle.
pub type Handle = u64;

/// `protect` for the memory calls.
pub mod prot {
    pub const READ: u32 = 1;
    pub const WRITE: u32 = 2;
    pub const EXECUTE: u32 = 4;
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

/// `FileInfo` in C, for `veil.h`. The layout is checked against the Rust
/// structure below.
pub const C_TYPES: &str = "\
/* What veil_file_stat writes. Set `size` to sizeof(VeilFileInfo) first. */
typedef struct VeilFileInfo {
    uint32_t size;
    uint32_t kind;        /* VEIL_FILE_KIND_* */
    uint64_t length;      /* bytes, for a file */
    uint64_t modified_ms; /* last change, ms since 1970-01-01 UTC (0: unknown) */
} VeilFileInfo;
";

const _: () = {
    assert!(core::mem::size_of::<FileInfo>() == 24);
    assert!(core::mem::offset_of!(FileInfo, kind) == 4);
    assert!(core::mem::offset_of!(FileInfo, length) == 8);
    assert!(core::mem::offset_of!(FileInfo, modified_ms) == 16);
};

/// Every argument constant by its `veil.h` name.
pub const C_CONSTANTS: &[(&str, u64)] = &[
    ("VEIL_PROT_READ", prot::READ as u64),
    ("VEIL_PROT_WRITE", prot::WRITE as u64),
    ("VEIL_PROT_EXECUTE", prot::EXECUTE as u64),
    ("VEIL_OPEN_READ", open::READ as u64),
    ("VEIL_OPEN_WRITE", open::WRITE as u64),
    ("VEIL_OPEN_CREATE", open::CREATE as u64),
    ("VEIL_OPEN_TRUNCATE", open::TRUNCATE as u64),
    ("VEIL_OPEN_EXCLUSIVE", open::EXCLUSIVE as u64),
    ("VEIL_FILE_KIND_FILE", file_kind::FILE as u64),
    ("VEIL_FILE_KIND_FOLDER", file_kind::FOLDER as u64),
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
    /// 76: 0.
    pub reserved: u32,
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
            reserved: u32_at(b, 76),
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
            (76, self.reserved),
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
    ReservedNotZero,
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
            ManifestError::ReservedNotZero => "a reserved field isn't 0",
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
}

fn string<'a>(b: &'a [u8], off: u32, len: u32, max: usize, what: &'static str) -> Result<&'a str, ManifestError> {
    let (off, len) = (off as usize, len as usize);
    if len == 0 {
        return Ok("");
    }
    if len > max || off < manifest::HEADER_SIZE {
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
        if h.reserved != 0 {
            return Err(ManifestError::ReservedNotZero);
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
        let name = string(b, h.name_off, h.name_len, manifest::NAME_MAX, "name")?;
        let id = string(b, h.id_off, h.id_len, manifest::ID_MAX, "id")?;
        let version = string(b, h.version_off, h.version_len, manifest::VERSION_MAX, "version")?;
        let ui = string(b, h.ui_off, h.ui_len, manifest::UI_MAX, "ui")?;
        if !valid_id(id) {
            return Err(ManifestError::BadId);
        }
        Ok(Manifest { header: h, name, id, version, ui })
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

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> Vec<u8> {
        let strings: [&[u8]; 4] = [b"Hello", b"org.example.hello", b"1.0", b"ui.vsh\0more.vsh"];
        let mut h = ManifestHeader {
            magic: manifest::MAGIC,
            abi_version: ABI_VERSION,
            abilities: ability::FILES_READ,
            security_grants: ability::SEC_DROP,
            performance_grants: ability::PERF_WRITEBACK,
            placement: placement::EFFICIENCY,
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

        assert_eq!(Manifest::parse(&[0u8; 10]).unwrap_err(), ManifestError::TooShort);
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
            assert_eq!(a.params.split(',').count(), a.args as usize, "{}", a.export);
        }
        assert!(!is_veil_call(nt_like_last()));
    }

    /// The last NT number VEILOS's ntdll uses (nt_abi::sys::END is
    /// BASE + 97 = 0x0200_0061); the native block starts well above it.
    fn nt_like_last() -> u64 {
        0x0200_0061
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
