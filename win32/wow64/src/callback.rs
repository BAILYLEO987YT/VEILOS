//! 64-bit code calling the program's functions: window procedures, and what
//! it hands to the "Enum" functions and the like.
//!
//! Each has a trampoline (gate.rs) that stays its own: a window class or hook
//! may keep it for as long as the program runs.

use crate::gate::{call32, trampoline, trampoline_at, TRAMPOLINES};
use crate::layout::{narrow, widen, Room};
use crate::rt::Lock;

struct Table {
    /// (the program's function, its kind), in the order they came.
    procs: [(u32, u8); TRAMPOLINES],
    len: usize,
}

static TABLE: Lock<Table> = Lock::new(Table { procs: [(0, 0); TRAMPOLINES], len: 0 });

/// Where 64-bit code is, wow64.exe's own first. The program and its DLLs are
/// never here.
const NATIVE: core::ops::Range<u32> = 0x5E00_0000..0x7FFE_0000;

/// The 64-bit function that calls the program's `f`. Kinds: `w` and `a` a
/// window procedure of a class or window that's Unicode or ANSI, `t` other
/// procedures given a message, `g` a WH_GETMESSAGE hook, a digit that many
/// plain arguments.
pub fn wrap(f: u32, kind: u8) -> u64 {
    if f < 0x1_0000 || is_native(f) {
        return f as u64;
    }
    let mut t = TABLE.lock();
    let n = t.len;
    if let Some(i) = t.procs[..n].iter().position(|p| *p == (f, kind)) {
        return trampoline(i);
    }
    if n == TRAMPOLINES {
        drop(t);
        crate::fail("wow64: too many callbacks");
    }
    t.procs[n] = (f, kind);
    t.len = n + 1;
    trampoline(n)
}

/// Native code that the program has the address of (a window procedure it
/// replaced)?
pub fn is_native(f: u32) -> bool {
    NATIVE.contains(&f) && !crate::module::holds(f)
}

/// The program's function behind a trampoline; else the address itself.
pub fn unwrap(f: u64) -> u32 {
    match trampoline_at(f) {
        Some(i) => TABLE.lock().procs[i].0,
        None => crate::layout::low(f),
    }
}

/// A trampoline was called (gate.rs).
pub unsafe extern "C" fn callback(i: u32, args: *const u64) -> u64 {
    let (f, kind) = TABLE.lock().procs[i as usize];
    let arg = |n: usize| unsafe { *args.add(n) };
    match kind {
        b'w' | b'a' | b't' => {
            let mut result = 0;
            let (hwnd, message) = (arg(0) as u32, arg(1) as u32);
            crate::message::to_program(arg(0), message, arg(2), arg(3), |wp, lp| {
                result = call32(f, &[hwnd, message, wp, lp]) as i32 as i64 as u64;
                result
            });
            result
        }
        // A WH_GETMESSAGE hook.
        b'g' => {
            let mut m = [0u32; 7];
            narrow("MSG", arg(2) as *mut u8, m.as_mut_ptr() as u32);
            let r = call32(f, &[arg(0) as u32, arg(1) as u32, m.as_ptr() as u32]);
            let mut room: Room = [0; 128];
            widen("MSG", m.as_ptr() as u32, room.as_mut_ptr() as *mut u8);
            unsafe { core::ptr::copy_nonoverlapping(room.as_ptr() as *const u8, arg(2) as *mut u8, 48) };
            r as i32 as i64 as u64
        }
        digit => {
            let n = ((digit - b'0') as usize).min(8);
            let mut a = [0u32; 8];
            for (k, a) in a.iter_mut().enumerate().take(n) {
                *a = arg(k) as u32;
            }
            call32(f, &a[..n]) as i32 as i64 as u64
        }
    }
}
