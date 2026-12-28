//! The few C functions programs take from ntdll, as Windows' has them: those
//! that must work before any C runtime is loaded. (Chromium's sandbox does its
//! work in a new process with them, and calls them without looking.)
//!
//! They're exported under their own names (build.rs). None may be written so
//! that the compiler makes it a call of itself.

use core::arch::asm;

#[no_mangle]
unsafe extern "system" fn ntdll_memcpy(to: *mut u8, from: *const u8, n: usize) -> *mut u8 {
    unsafe { asm!("rep movsb", inout("rcx") n => _, inout("rdi") to => _, inout("rsi") from => _, options(nostack, preserves_flags)) };
    to
}

#[no_mangle]
unsafe extern "system" fn ntdll_memmove(to: *mut u8, from: *const u8, n: usize) -> *mut u8 {
    if (to as usize).wrapping_sub(from as usize) >= n {
        return unsafe { ntdll_memcpy(to, from, n) };
    }
    // `to` is inside what's copied: from its end.
    unsafe {
        asm!("std", "rep movsb", "cld", inout("rcx") n => _, inout("rdi") to.wrapping_add(n).wrapping_sub(1) => _,
             inout("rsi") from.wrapping_add(n).wrapping_sub(1) => _, options(nostack));
    }
    to
}

#[no_mangle]
unsafe extern "system" fn ntdll_memset(to: *mut u8, byte: i32, n: usize) -> *mut u8 {
    unsafe { asm!("rep stosb", inout("rcx") n => _, inout("rdi") to => _, in("al") byte as u8, options(nostack, preserves_flags)) };
    to
}

/// A byte, which the compiler doesn't take for part of a loop it knows.
unsafe fn byte(p: *const u8, i: usize) -> u8 {
    unsafe { p.add(i).read_volatile() }
}

#[no_mangle]
unsafe extern "system" fn ntdll_memcmp(a: *const u8, b: *const u8, n: usize) -> i32 {
    (0..n).map(|i| unsafe { byte(a, i) as i32 - byte(b, i) as i32 }).find(|&d| d != 0).unwrap_or(0)
}

#[no_mangle]
unsafe extern "system" fn ntdll_strlen(s: *const u8) -> usize {
    (0..).find(|&i| unsafe { byte(s, i) } == 0).unwrap_or(0)
}

#[no_mangle]
unsafe extern "system" fn ntdll_wcslen(s: *const u16) -> usize {
    (0..).find(|&i| unsafe { s.add(i).read_volatile() } == 0).unwrap_or(0)
}

/// At most `n` characters, A to Z as a to z.
#[no_mangle]
unsafe extern "system" fn ntdll__strnicmp(a: *const u8, b: *const u8, n: usize) -> i32 {
    for i in 0..n {
        let (x, y) = unsafe { (byte(a, i).to_ascii_lowercase(), byte(b, i).to_ascii_lowercase()) };
        if x != y || x == 0 {
            return x as i32 - y as i32;
        }
    }
    0
}
