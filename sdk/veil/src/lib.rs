//! Native VEILOS apps in Rust (NATIVE_ABI_DESIGN.md).
//!
//! A native app is `#![no_std]` + `alloc`: Rust's `std` for the Windows
//! target calls kernel32, which a native process doesn't have. This crate
//! gives it what it needs instead:
//!
//! - safe wrappers over every function in `veil.dll` ([`console`], [`fs`],
//!   [`mem`], [`process`], [`sys`]);
//! - with the default `runtime` feature, a heap allocator (so `alloc`'s
//!   `Vec`, `String` and `Box` work) and a panic handler that prints the
//!   panic and ends the app;
//! - [`main!`], which defines the app's entry point.
//!
//! ```ignore
//! #![no_std]
//! #![no_main]
//! veil::main!(main);
//! fn main() -> i32 {
//!     veil::println!("hello from a native app");
//!     0
//! }
//! ```
//!
//! Build for `x86_64-pc-windows-msvc` with `-Z build-std=core,alloc`, link
//! with `/ENTRY:veil_start /NODEFAULTLIB`, then run `veilpack pack` on the
//! result to make it a native app. `sdk/README.md` has the details.

#![no_std]

extern crate alloc;

pub use veil_abi as abi;
use veil_abi::{status, Handle, Status};

#[cfg(feature = "runtime")]
mod runtime;

/// The functions `veil.dll` exports (`veil.h` declares the same ones for C).
pub mod ffi {
    use veil_abi::{FileInfo, Handle, Status};

    #[link(name = "veil", kind = "raw-dylib")]
    unsafe extern "C" {
        pub fn veil_exit(code: i32) -> Status;
        pub fn veil_mem_alloc(size: u64, protect: u32, out: *mut *mut u8) -> Status;
        pub fn veil_mem_free(base: *mut u8) -> Status;
        pub fn veil_mem_protect(base: *mut u8, size: u64, protect: u32) -> Status;
        pub fn veil_file_open(path: *const u8, path_len: u64, flags: u32, out: *mut Handle) -> Status;
        pub fn veil_file_read(file: Handle, offset: u64, buf: *mut u8, len: u64, done: *mut u64) -> Status;
        pub fn veil_file_write(file: Handle, offset: u64, buf: *const u8, len: u64, done: *mut u64) -> Status;
        pub fn veil_file_close(file: Handle) -> Status;
        pub fn veil_file_stat(path: *const u8, path_len: u64, info: *mut FileInfo) -> Status;
        pub fn veil_console_write(text: *const u8, len: u64) -> Status;
        pub fn veil_sys_version(out: *mut u32) -> Status;
        pub fn veil_sys_has(number: u64) -> Status;
        /// The stack probe compilers call for frames of 4 KiB or more
        /// (declared so the import is there; never called from Rust code).
        pub fn __chkstk();
    }
}

/// The marker MSVC-style compilers reference when a program uses floating
/// point, normally defined by the C runtime a native app doesn't have.
#[no_mangle]
#[used]
static _fltused: i32 = 0;

// =====================================================================
// -----| errors |-----
// =====================================================================

/// A call's error: one of `veil_abi::status`, always negative.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Error(pub Status);

impl Error {
    /// The status constant's name, e.g. `VEIL_DENIED`.
    pub fn name(&self) -> &'static str {
        status::name(self.0)
    }
}

impl core::fmt::Display for Error {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        write!(f, "{} ({})", self.name(), self.0)
    }
}

pub type Result<T> = core::result::Result<T, Error>;

/// A status as a result: the value itself when 0 or more.
fn check(s: Status) -> Result<u64> {
    if s < 0 { Err(Error(s)) } else { Ok(s as u64) }
}

// =====================================================================
// -----| the app's entry point |-----
// =====================================================================

/// Defines the app's entry point, `veil_start` (link with
/// `/ENTRY:veil_start`): it calls `$main`, a `fn() -> i32`, and ends the app
/// with what it returns.
#[macro_export]
macro_rules! main {
    ($main:path) => {
        #[no_mangle]
        pub extern "C" fn veil_start() -> ! {
            let code: i32 = $main();
            $crate::process::exit(code)
        }
    };
}

// =====================================================================
// -----| the calls |-----
// =====================================================================

pub mod process {
    /// Ends the app with `code`.
    pub fn exit(code: i32) -> ! {
        unsafe { super::ffi::veil_exit(code) };
        // A kernel without the native personality answers instead of ending
        // the process; there is nothing sensible left to run.
        loop {
            core::hint::spin_loop();
        }
    }
}

pub mod sys {
    use super::{check, Result};

    /// The kernel's ABI version: major << 16 | minor.
    pub fn version() -> Result<u32> {
        let mut v = 0u32;
        check(unsafe { super::ffi::veil_sys_version(&mut v) })?;
        Ok(v)
    }

    /// Whether the kernel does call `number` (a `veil::abi::call` value).
    pub fn has(number: u64) -> bool {
        matches!(check(unsafe { super::ffi::veil_sys_has(number) }), Ok(1))
    }
}

pub mod console {
    use super::{check, Result};

    /// Writes text to the app's console.
    pub fn write(text: &str) -> Result<()> {
        check(unsafe { super::ffi::veil_console_write(text.as_ptr(), text.len() as u64) }).map(|_| ())
    }

    /// `core::fmt` output to the console, for [`print!`](crate::print).
    pub struct Console;

    impl core::fmt::Write for Console {
        fn write_str(&mut self, s: &str) -> core::fmt::Result {
            write(s).map_err(|_| core::fmt::Error)
        }
    }
}

/// Prints to the app's console.
#[macro_export]
macro_rules! print {
    ($($arg:tt)*) => {{
        use core::fmt::Write as _;
        let _ = write!($crate::console::Console, $($arg)*);
    }};
}

/// Prints to the app's console, with a newline.
#[macro_export]
macro_rules! println {
    () => { $crate::print!("\n") };
    ($($arg:tt)*) => {{
        use core::fmt::Write as _;
        let _ = writeln!($crate::console::Console, $($arg)*);
    }};
}

pub mod mem {
    use super::{check, Result};
    pub use veil_abi::prot;

    /// Reserves and commits whole pages: at least `size` bytes with
    /// `protect` (`prot::*`).
    pub fn alloc(size: usize, protect: u32) -> Result<*mut u8> {
        let mut p = core::ptr::null_mut();
        check(unsafe { super::ffi::veil_mem_alloc(size as u64, protect, &mut p) })?;
        Ok(p)
    }

    /// Frees a region [`alloc`] gave.
    ///
    /// # Safety
    /// Nothing may use the region afterwards.
    pub unsafe fn free(base: *mut u8) -> Result<()> {
        check(unsafe { super::ffi::veil_mem_free(base) }).map(|_| ())
    }

    /// Changes the protection of the pages covering `base .. base + size`.
    ///
    /// # Safety
    /// Code relying on the old protection (e.g. writing to now read-only
    /// pages) faults.
    pub unsafe fn protect(base: *mut u8, size: usize, protect: u32) -> Result<()> {
        check(unsafe { super::ffi::veil_mem_protect(base, size as u64, protect) }).map(|_| ())
    }
}

pub mod fs {
    use super::{check, Error, Handle, Result};
    pub use veil_abi::{file_kind, open, FileInfo};

    /// An open file, closed when dropped.
    #[derive(Debug)]
    pub struct File(Handle);

    impl File {
        /// Opens `path` (`/`-separated) with `flags` (`open::*`).
        pub fn open(path: &str, flags: u32) -> Result<File> {
            let mut h: Handle = 0;
            check(unsafe { super::ffi::veil_file_open(path.as_ptr(), path.len() as u64, flags, &mut h) })?;
            Ok(File(h))
        }

        /// Reads at byte `offset` into `buf`; returns how many bytes were
        /// read, 0 at the end of the file.
        pub fn read_at(&self, offset: u64, buf: &mut [u8]) -> Result<usize> {
            let mut done = 0u64;
            check(unsafe { super::ffi::veil_file_read(self.0, offset, buf.as_mut_ptr(), buf.len() as u64, &mut done) })?;
            Ok(done as usize)
        }

        /// Writes `buf` at byte `offset`; returns how many bytes were written.
        pub fn write_at(&self, offset: u64, buf: &[u8]) -> Result<usize> {
            let mut done = 0u64;
            check(unsafe { super::ffi::veil_file_write(self.0, offset, buf.as_ptr(), buf.len() as u64, &mut done) })?;
            Ok(done as usize)
        }

        /// Reads the whole file.
        pub fn read_all(&self) -> Result<alloc::vec::Vec<u8>> {
            let mut out = alloc::vec::Vec::new();
            let mut chunk = [0u8; 4096];
            loop {
                let n = self.read_at(out.len() as u64, &mut chunk)?;
                if n == 0 {
                    return Ok(out);
                }
                out.extend_from_slice(&chunk[..n]);
            }
        }

        /// The kernel's handle.
        pub fn handle(&self) -> Handle {
            self.0
        }
    }

    impl Drop for File {
        fn drop(&mut self) {
            unsafe { super::ffi::veil_file_close(self.0) };
        }
    }

    /// Describes the file or folder at `path`.
    pub fn stat(path: &str) -> Result<FileInfo> {
        let mut info = FileInfo { size: core::mem::size_of::<FileInfo>() as u32, ..Default::default() };
        check(unsafe { super::ffi::veil_file_stat(path.as_ptr(), path.len() as u64, &mut info) })?;
        Ok(info)
    }

    /// Whether `e` means the file isn't there.
    pub fn is_not_found(e: &Error) -> bool {
        e.0 == veil_abi::status::NOT_FOUND
    }
}
