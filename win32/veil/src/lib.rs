//! VEILOS `veil.dll`: the functions a native app calls (NATIVE_ABI_DESIGN.md
//! §1). Each is a system call stub for one entry of `veil_abi::CALLS`, with
//! the same name. `veilpack check-dll` compares this DLL's exports with that
//! table, so a call can't be added to one and not the other.
//!
//! Calling convention: the Windows x64 one apps already use (`extern "C"` on
//! the msvc target), so the stub only moves rcx to r10 as `nt_abi`'s
//! convention wants; arguments 5 and up stay where the caller put them, at
//! `[rsp + 0x28]` when the `syscall` runs, which is where the kernel reads
//! them (`interrupts::syscall_stack_arg`).
//!
//! The crew scheduler, event rings and anything else that does real work in
//! user mode will live here too, so C and Rust apps share it (§1).

#![no_std]

use core::arch::naked_asm;
use veil_abi::call;

/// Export `$export` as the stub for `veil_abi::call::$num`, and list them all
/// in `EXPORTS`.
macro_rules! veil_stubs {
    ($($export:ident => $num:ident;)*) => {
        $(
            #[unsafe(naked)]
            #[no_mangle]
            pub unsafe extern "C" fn $export() {
                naked_asm!("mov r10, rcx", "mov eax, {id}", "syscall", "ret", id = const call::$num)
            }
        )*
        /// What this DLL exports, by name and number.
        pub const EXPORTS: &[(&str, u64)] = &[$((stringify!($export), call::$num)),*];
    };
}

veil_stubs! {
    veil_exit => EXIT;
    veil_mem_alloc => MEM_ALLOC;
    veil_mem_free => MEM_FREE;
    veil_mem_protect => MEM_PROTECT;
    veil_file_open => FILE_OPEN;
    veil_file_read => FILE_READ;
    veil_file_write => FILE_WRITE;
    veil_file_close => FILE_CLOSE;
    veil_file_stat => FILE_STAT;
    veil_console_write => CONSOLE_WRITE;
    veil_sys_version => SYS_VERSION;
    veil_sys_has => SYS_HAS;
}

// Every entry of the call table has a stub here with the same number, and
// nothing else is exported: checked when the DLL is compiled.
const _: () = {
    let calls = veil_abi::CALLS;
    assert!(EXPORTS.len() == calls.len(), "veil.dll's stubs and veil_abi::CALLS differ in length");
    let mut i = 0;
    while i < calls.len() {
        assert!(EXPORTS[i].1 == calls[i].number, "a veil.dll stub has another number than veil_abi::CALLS");
        assert!(str_eq(EXPORTS[i].0, calls[i].export), "a veil.dll stub is named differently from veil_abi::CALLS");
        i += 1;
    }
};

const fn str_eq(a: &str, b: &str) -> bool {
    let (a, b) = (a.as_bytes(), b.as_bytes());
    if a.len() != b.len() {
        return false;
    }
    let mut i = 0;
    while i < a.len() {
        if a[i] != b[i] {
            return false;
        }
        i += 1;
    }
    true
}

/// The stack probe (`veil_abi::RUNTIME_EXPORTS`), normally from the MSVC C
/// runtime, which a native app doesn't have: touches each page of a frame of
/// `rax` bytes from the caller's stack pointer down, so the guard gap below
/// the stack is never skipped. Apps reach it through an import thunk (a
/// `jmp`), which leaves the stack as the caller's `call` made it. Uses only
/// r10 and r11, which the convention lets it change.
#[unsafe(naked)]
#[no_mangle]
pub unsafe extern "C" fn __chkstk() {
    naked_asm!(
        "mov r10, rax",
        "lea r11, [rsp + 8]",
        "2:",
        "cmp r10, 0x1000",
        "jb 3f",
        "sub r11, 0x1000",
        "test [r11], r11",
        "sub r10, 0x1000",
        "jmp 2b",
        "3:",
        "sub r11, r10",
        "test [r11], r11",
        "ret",
    )
}

/// The DLL's entry point: nothing to set up yet.
#[no_mangle]
pub extern "system" fn VeilDllMain(_module: usize, _reason: u32, _reserved: usize) -> i32 {
    1
}

/// Normally from the MSVC C runtime: marks that floating point is used.
#[no_mangle]
static _fltused: i32 = 0;

/// Nothing in the stubs can panic; if anything here ever does, end the
/// process rather than return into a broken state.
#[panic_handler]
fn panic(_: &core::panic::PanicInfo) -> ! {
    unsafe {
        core::arch::asm!("mov r10, {code}", "mov eax, {id}", "syscall",
            code = in(reg) 0xDEADu64, id = const call::EXIT, options(noreturn));
    }
}
