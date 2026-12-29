//! The program's threads: a 32-bit stack and a TEB of their own.

use crate::{module, sys};
use alloc::boxed::Box;
use core::sync::atomic::{AtomicU32, Ordering};

/// TEB32 and PEB32 offsets.
pub mod teb {
    pub const EXCEPTIONS: usize = 0;
    pub const STACK_BASE: usize = 1;
    pub const STACK_LIMIT: usize = 2;
    pub const SELF: usize = 6;
    pub const PID: usize = 8;
    pub const TID: usize = 9;
    pub const TLS: usize = 11;
    pub const PEB: usize = 12;
}
/// Static thread-local storage: this many modules may have some.
pub const TLS_MODULES: usize = 256;

static PEB32: AtomicU32 = AtomicU32::new(0);

pub fn alloc(size: usize, protect: u32) -> u32 {
    let at = unsafe { sys::VirtualAlloc(0, size, 0x3000, protect) };
    if at == 0 || at >= nt_abi::wow::END {
        crate::fail("wow64: out of memory");
    }
    at as u32
}

pub fn peb32() -> u32 {
    let at = PEB32.load(Ordering::Acquire);
    if at != 0 {
        return at;
    }
    let at = alloc(0x3000, 4);
    let p = at as *mut u32;
    unsafe {
        *p.add(2) = module::main_base();
        // PEB_LDR_DATA: three empty lists.
        let ldr = at + 0x1000;
        let l = ldr as *mut u32;
        *l = 0x28;
        *l.add(1) = 1;
        for k in [3usize, 5, 7] {
            *l.add(k) = ldr + k as u32 * 4;
            *l.add(k + 1) = ldr + k as u32 * 4;
        }
        *p.add(3) = ldr;
        *p.add(4) = at + 0x2000; // ProcessParameters
        *p.add(6) = sys::GetProcessHeap() as u32;
        let peb64: u64;
        core::arch::asm!("mov {}, gs:[0x60]", out(reg) peb64);
        *p.add(0x64 / 4) = *((peb64 + 0xB8) as *const u32);
        // OSMajorVersion, OSMinorVersion, OSBuildNumber, OSPlatformId.
        *p.add(0xA4 / 4) = *((peb64 + 0x118) as *const u32);
        *p.add(0xA8 / 4) = *((peb64 + 0x11C) as *const u32);
        *p.add(0xAC / 4) = *((peb64 + 0x120) as *const u32);
        *p.add(0xB0 / 4) = 2;
        *p.add(0xB4 / 4) = *((peb64 + 0x128) as *const u32);
    }
    PEB32.store(at, Ordering::Release);
    at
}

pub fn teb32() -> *mut u32 {
    let t: u64;
    unsafe { core::arch::asm!("mov {}, gs:[0x1800]", out(reg) t, options(nostack, readonly)) };
    t as *mut u32
}

/// Make this thread one that can run the program's code.
pub fn enter(stack: usize) {
    let stack = stack.clamp(0x4_0000, 0x400_0000).next_multiple_of(0x1_0000);
    let base = alloc(stack, 4);
    // TEB, then the pointers to each module's thread-local data.
    let teb = alloc(0x2000, 4);
    let t = teb as *mut u32;
    unsafe {
        *t.add(teb::EXCEPTIONS) = u32::MAX;
        *t.add(teb::STACK_BASE) = base + stack as u32;
        *t.add(teb::STACK_LIMIT) = base;
        *t.add(teb::SELF) = teb;
        *t.add(teb::PID) = sys::GetCurrentProcessId();
        *t.add(teb::TID) = sys::GetCurrentThreadId();
        *t.add(teb::TLS) = teb + 0x1000;
        *t.add(teb::PEB) = peb32();
        core::arch::asm!("mov gs:[0x1800], {}", in(reg) teb as u64);
        core::arch::asm!("mov gs:[0x17F8], {}", in(reg) (base as u64 + stack as u64 - 64));
        core::arch::asm!("mov qword ptr gs:[0x17F0], 0");
    }
    if set_fs(teb as u64) < 0 {
        crate::fail("wow64: this thread can't run 32-bit code");
    }
    module::thread_data(t);
}

fn set_fs(teb: u64) -> i32 {
    unsafe { sys::VeilProcessInfo(nt_abi::pinfo::SET_FS, teb, 0, 0, 0) }
}

struct Start {
    f: u32,
    arg: u32,
    stack: usize,
}

unsafe extern "system" fn run(start: u64) -> u32 {
    let s = unsafe { Box::from_raw(start as *mut Start) };
    enter(s.stack);
    module::thread_calls(2);
    let code = crate::gate::call32(s.f, &[s.arg]) as u32;
    leave();
    code
}

/// The thread is about to end.
pub fn leave() {
    module::thread_calls(3);
}

pub fn create(sa: *const u8, stack: u32, f: u32, arg: u32, flags: u32, id: *mut u32) -> u64 {
    let stack = if stack == 0 { module::Headers::at(module::main_base()).stack_reserve() } else { stack as usize };
    let s = Box::into_raw(Box::new(Start { f, arg, stack }));
    let h = unsafe { sys::CreateThread(sa, 0x4_0000, run, s as u64, flags & 4, id) };
    if h == 0 {
        drop(unsafe { Box::from_raw(s) });
    }
    h
}
