//! hello_native (Rust): step N1's test app (NATIVE_ABI_DESIGN.md). The same
//! checks, in the same order and with the same lines, as `hello_native.c`,
//! so the two outputs can be compared. Bad-pointer checks call `veil::ffi`
//! directly: the safe wrappers can't be handed a bad pointer.
//!
//! It declares files.read only (veil.toml), so writing a file must be
//! refused and logged (`APPLOG hello_native_rs`). The exit code is the
//! number of failures.
#![no_std]
#![no_main]

use veil::abi::{call, file_kind, open, prot, status, FileInfo, Status, ABI_VERSION};
use veil::ffi;

veil::main!(main);

static mut FAILURES: i32 = 0;

fn fail() {
    unsafe { FAILURES += 1 };
}

fn expect(what: &str, got: Status, want: Status) {
    if got == want {
        veil::println!("ok: {}", what);
    } else {
        fail();
        veil::println!("FAIL: {} (got {}, wanted {})", what, status::name(got), status::name(want));
    }
}

fn check(what: &str, good: bool) {
    if !good {
        fail();
    }
    veil::println!("{}{}", if good { "ok: " } else { "FAIL: " }, what);
}

fn info_new() -> FileInfo {
    FileInfo { size: core::mem::size_of::<FileInfo>() as u32, ..Default::default() }
}

fn main() -> i32 {
    veil::println!("hello_native (Rust): hello from a native VEILOS app");
    unsafe { run() };
    let failures = unsafe { FAILURES };
    if failures == 0 {
        veil::println!("hello_native (Rust): all checks passed");
    } else {
        veil::println!("hello_native (Rust): some checks FAILED");
    }
    failures
}

unsafe fn run() {
    // --- the system ---
    let mut abi = 0u32;
    expect("veil_sys_version", ffi::veil_sys_version(&mut abi), status::OK);
    // The loader's rule: the same major version, and a minor no older than
    // the one this app was built for.
    check("the kernel's ABI runs this app's", abi >> 16 == ABI_VERSION >> 16 && abi & 0xFFFF >= ABI_VERSION & 0xFFFF);
    expect("veil_sys_has(FILE_STAT) is 1", ffi::veil_sys_has(call::FILE_STAT), 1);
    expect("veil_sys_has(an unknown number) is 0", ffi::veil_sys_has(call::FILE_STAT + 0x7000), 0);

    // --- bad pointers come back as errors, the kernel doesn't fault ---
    expect("console write from the null page", ffi::veil_console_write(0x10 as *const u8, 5), status::BAD_POINTER);
    expect("version into kernel memory", ffi::veil_sys_version(0xFFFF_8000_0000_1000u64 as *mut u32), status::BAD_POINTER);
    expect("version into an unmapped page", ffi::veil_sys_version(0x0000_7FFF_FFFF_0000u64 as *mut u32), status::BAD_POINTER);

    // --- memory ---
    let mut page: *mut u8 = core::ptr::null_mut();
    expect("alloc 8 KiB read-write", ffi::veil_mem_alloc(8192, prot::READ | prot::WRITE, &mut page), status::OK);
    if !page.is_null() {
        let b = page;
        check("new memory reads as zero", b.read_volatile() == 0 && b.add(8191).read_volatile() == 0);
        b.write_volatile(42);
        b.add(8191).write_volatile(7);
        check("and keeps what is written", b.read_volatile() == 42 && b.add(8191).read_volatile() == 7);
        expect("protect it read-only", ffi::veil_mem_protect(page, 8192, prot::READ), status::OK);
        expect("the kernel won't write into read-only memory", ffi::veil_sys_version(page as *mut u32), status::BAD_POINTER);
        check("read-only memory still reads", b.read_volatile() == 42);
        expect("protect from inside the region", ffi::veil_mem_protect(page.add(1), 10, prot::READ), status::INVALID_ARGUMENT);
        expect("free it", ffi::veil_mem_free(page), status::OK);
        expect("free it again", ffi::veil_mem_free(page), status::INVALID_ARGUMENT);
    }
    expect("alloc without READ", ffi::veil_mem_alloc(4096, prot::WRITE, &mut page), status::INVALID_ARGUMENT);
    expect("alloc 0 bytes", ffi::veil_mem_alloc(0, prot::READ, &mut page), status::INVALID_ARGUMENT);
    expect("free the exe's own image", ffi::veil_mem_free(main as *const () as *mut u8), status::INVALID_ARGUMENT);
    {
        // W^X: refused when the app runs in Security Mode, allowed in
        // Performance Mode. Either is right; say which.
        let mut rwx: *mut u8 = core::ptr::null_mut();
        let s = ffi::veil_mem_alloc(4096, prot::READ | prot::WRITE | prot::EXECUTE, &mut rwx);
        check(
            "writable+executable memory: refused (Security Mode) or given (Performance Mode)",
            s == status::DENIED || (s == status::OK && ffi::veil_mem_free(rwx) == status::OK),
        );
        veil::println!("{}", if s == status::DENIED { "  (refused: Security Mode)" } else { "  (given: Performance Mode)" });
    }

    // --- files: its own folder, by relative path ---
    let me = "hello_native_rs.exe";
    let mut info = info_new();
    expect("stat its own exe", ffi::veil_file_stat(me.as_ptr(), me.len() as u64, &mut info), status::OK);
    check("it is a file with a length", info.kind == file_kind::FILE && info.length > 1024);
    let mut small = FileInfo { size: 8, ..Default::default() };
    expect("stat with a too-small info", ffi::veil_file_stat(me.as_ptr(), me.len() as u64, &mut small), status::TOO_SMALL);
    let none = "no-such-file";
    expect("stat what isn't there", ffi::veil_file_stat(none.as_ptr(), none.len() as u64, &mut info), status::NOT_FOUND);
    let slash = "a\\b";
    expect("stat a path with a backslash", ffi::veil_file_stat(slash.as_ptr(), slash.len() as u64, &mut info), status::INVALID_ARGUMENT);

    let mut f = 0u64;
    expect("open its own exe to read", ffi::veil_file_open(me.as_ptr(), me.len() as u64, open::READ, &mut f), status::OK);
    if f != 0 {
        let mut mz = [0u8; 2];
        let mut done = 0u64;
        expect("read its first bytes", ffi::veil_file_read(f, 0, mz.as_mut_ptr(), 2, &mut done), status::OK);
        check("they are MZ", done == 2 && mz == *b"MZ");
        expect("read past the end", ffi::veil_file_read(f, 1 << 40, mz.as_mut_ptr(), 2, &mut done), status::OK);
        check("reads nothing", done == 0);
        expect("read into a bad buffer", ffi::veil_file_read(f, 0, 0x20 as *mut u8, 2, &mut done), status::BAD_POINTER);
        expect("write through a read-only handle", ffi::veil_file_write(f, 0, mz.as_ptr(), 2, core::ptr::null_mut()), status::DENIED);
        expect("close it", ffi::veil_file_close(f), status::OK);
        expect("close it again", ffi::veil_file_close(f), status::BAD_HANDLE);
    }
    expect(
        "read from a handle never opened",
        ffi::veil_file_read(12345, 0, &mut info as *mut FileInfo as *mut u8, 1, core::ptr::null_mut()),
        status::BAD_HANDLE,
    );

    // --- an ability it didn't declare: refused and logged ---
    let out = "hello_native_rs.out";
    expect(
        "create a file without files.write",
        ffi::veil_file_open(out.as_ptr(), out.len() as u64, open::WRITE | open::CREATE, &mut f),
        status::DENIED,
    );
}
