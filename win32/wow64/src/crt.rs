//! The C runtime (ucrtbase) as a 32-bit program built with it calls it: how it
//! starts and ends, and printf. The rest goes by the table. All take their
//! arguments with the caller's help (cdecl), so none are popped.

use crate::api::{call64, Call};
use crate::gate::call32;
use crate::rt::Lock;
use crate::special::{variable, with, Special};
use crate::thread;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicU32, Ordering};

/// Functions to be called at the end, by the table they were put in: 0 is the
/// program's, others a DLL's (_onexit_table_t, by its address).
static AT_EXIT: Lock<Vec<(u32, u32)>> = Lock::new(Vec::new());

/// Call those of `table`, the last put in first.
fn run(table: u32) {
    loop {
        let f = {
            let mut all = AT_EXIT.lock();
            let Some(i) = all.iter().rposition(|e| e.0 == table) else { return };
            all.remove(i).1
        };
        if f != 0 {
            call32(f, &[]);
        }
    }
}

/// The functions between two addresses, as compilers make lists of them.
fn between(c: &Call) -> impl Iterator<Item = u32> {
    (c.arg(0)..c.arg(1)).step_by(4).map(|at| unsafe { *(at as *const u32) }).filter(|f| *f != 0)
}

/// A list of pointers with 0 at its end, as 32-bit code has it.
fn narrow_list(place: &AtomicU32, from: u64) -> u32 {
    if place.load(Ordering::Acquire) == 0 && from != 0 {
        let list = from as *const u64;
        let n = (0..).take_while(|i| unsafe { *list.add(*i) } != 0).count();
        let at = thread::alloc((n + 1) * 4, 4);
        for i in 0..=n {
            unsafe { *(at as *mut u32).add(i) = crate::layout::low(*list.add(i)) };
        }
        let _ = place.compare_exchange(0, at, Ordering::AcqRel, Ordering::Relaxed);
    }
    place.load(Ordering::Acquire)
}

/// Where a list is, for __p___argv and the like.
fn place(list: &'static AtomicU32, c: &Call) -> u64 {
    let native = call64(c.native, &with(&[]), 0) as *const u64;
    narrow_list(list, unsafe { *native });
    // (The program's addresses are all below 2 GiB, this one too.)
    list.as_ptr() as u64
}

/// printf's family: `before` are its arguments up to the format, which is
/// followed by a locale and a va_list. The first is 64 bits of options.
fn print(c: &mut Call, before: usize, wide: bool) -> u64 {
    let mut a = [0u64; 8];
    a[0] = c.arg(0) as u64 | (c.arg(1) as u64) << 32;
    for i in 1..=before {
        a[i] = c.wide(i + 1);
    }
    let fmt = c.arg(before + 1);
    let args = c.arg(before + 3) as *const u32;
    let list = if wide {
        let f = fmt as *const u16;
        variable((0..).map(|i| unsafe { *f.add(i) }).take_while(|c| *c != 0), args)
    } else {
        variable(unsafe { core::ffi::CStr::from_ptr(fmt as *const i8) }.to_bytes().iter().map(|c| *c as u16), args)
    };
    a[before + 1] = 0;
    a[before + 2] = list.as_ptr() as u64;
    call64(c.native, &with(&a), before + 3)
}

pub fn find(name: &str) -> Option<Special> {
    static ARGV: AtomicU32 = AtomicU32::new(0);
    static WARGV: AtomicU32 = AtomicU32::new(0);
    static ENVIRON: AtomicU32 = AtomicU32::new(0);
    static WENVIRON: AtomicU32 = AtomicU32::new(0);
    Some(match name {
        "_initterm" => |c| {
            between(c).for_each(|f| {
                call32(f, &[]);
            });
            0
        },
        "_initterm_e" => |c| between(c).map(|f| call32(f, &[]) as u32).find(|r| *r != 0).unwrap_or(0) as u64,
        // The table is the program's, but what's in it is kept here.
        "_initialize_onexit_table" => |c| {
            unsafe { *(c.arg(0) as *mut [u32; 3]) = [0; 3] };
            0
        },
        "_register_onexit_function" => |c| {
            AT_EXIT.lock().push((c.arg(0), c.arg(1)));
            0
        },
        "_execute_onexit_table" => |c| {
            run(c.arg(0));
            0
        },
        "_crt_atexit" | "atexit" => |c| {
            AT_EXIT.lock().push((0, c.arg(0)));
            0
        },
        "_cexit" => |_| {
            run(0);
            0
        },
        "exit" => |c| {
            run(0);
            call64(c.native, &with(&[c.wide(0)]), 1)
        },
        "__p___argv" => |c| place(&ARGV, c),
        "__p___wargv" => |c| place(&WARGV, c),
        "_get_initial_narrow_environment" => |c| narrow_list(&ENVIRON, call64(c.native, &with(&[]), 0)) as u64,
        "_get_initial_wide_environment" => |c| narrow_list(&WENVIRON, call64(c.native, &with(&[]), 0)) as u64,
        // (options, buffer, count, format, locale, arguments)
        "__stdio_common_vsprintf" | "__stdio_common_vsprintf_s" => |c| print(c, 3, false),
        "__stdio_common_vswprintf" | "__stdio_common_vswprintf_s" => |c| print(c, 3, true),
        // (options, buffer, size, count, ...)
        "__stdio_common_vsnprintf_s" => |c| print(c, 4, false),
        "__stdio_common_vsnwprintf_s" => |c| print(c, 4, true),
        // (options, stream, ...)
        "__stdio_common_vfprintf" | "__stdio_common_vfprintf_s" => |c| print(c, 2, false),
        "__stdio_common_vfwprintf" | "__stdio_common_vfwprintf_s" => |c| print(c, 2, true),
        _ => return None,
    })
}
