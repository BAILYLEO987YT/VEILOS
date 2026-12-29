//! Who allocated the heap blocks still in use (`--features heap-trace` only,
//! never in a normal build): `COUNTERS TRACE` starts noting every
//! allocation's call stack, and `COUNTERS SITES n ms` prints, on the serial
//! port, the stacks that own at least n blocks made since then, at least ms
//! milliseconds ago, and not freed. (What is replaced over and over is
//! always there too, but never old.)
//! tools/soak/soak.py --trace does both and names the functions.
//!
//! Needs frame pointers: tools/build.sh turns them on with the feature.

use alloc::vec::Vec;
use core::sync::atomic::{AtomicBool, Ordering};
use spin::Mutex;

const DEPTH: usize = 10;
const WAYS: usize = 8;
const BUCKETS: usize = 1 << 14;
/// Return addresses are kept as offsets from here (.cargo/config.toml).
const IMAGE: u64 = 0xFFFF_FFFF_8000_0000;

#[derive(Clone, Copy)]
struct Entry {
    addr: usize,
    size: usize,
    made: u64,
    stack: [u32; DEPTH],
}

const NONE: Entry = Entry { addr: 0, size: 0, made: 0, stack: [0; DEPTH] };
static TABLE: Mutex<[[Entry; WAYS]; BUCKETS]> = Mutex::new([[NONE; WAYS]; BUCKETS]);
static ON: AtomicBool = AtomicBool::new(false);
static MISSED: core::sync::atomic::AtomicUsize = core::sync::atomic::AtomicUsize::new(0);

fn bucket(addr: usize) -> usize {
    (addr >> 4).wrapping_mul(0x9E37_79B9_7F4A_7C15) >> (64 - BUCKETS.trailing_zeros())
}

/// From the allocator, with interrupts off.
#[inline(always)]
pub fn allocated(addr: *mut u8, size: usize) {
    if addr.is_null() || !ON.load(Ordering::Relaxed) {
        return;
    }
    let mut stack = [0u32; DEPTH];
    let mut rbp: u64;
    unsafe { core::arch::asm!("mov {}, rbp", out(reg) rbp, options(nomem, nostack)) };
    for slot in stack.iter_mut() {
        // A kernel stack is in the upper half, or the heap (the other CPUs'
        // first ones), not all of which has memory behind it; a frame below
        // the last ends it.
        let heap = crate::mm::allocator::HEAP_START as u64;
        let mapped = rbp >= 0xFFFF_8000_0000_0000 || ((heap..heap + (1 << 30) - 16).contains(&rbp) && crate::mm::memory::is_mapped(rbp) && crate::mm::memory::is_mapped(rbp + 8));
        if !mapped || rbp & 7 != 0 {
            break;
        }
        let (next, ret) = unsafe { (*(rbp as *const u64), *((rbp + 8) as *const u64)) };
        if ret < IMAGE {
            break;
        }
        *slot = (ret - IMAGE) as u32;
        if next <= rbp || next - rbp > 0x10_0000 {
            break;
        }
        rbp = next;
    }
    let mut t = TABLE.lock();
    match t[bucket(addr as usize)].iter_mut().find(|e| e.addr == 0) {
        Some(e) => *e = Entry { addr: addr as usize, size, made: crate::arch::interrupts::TICKS.load(Ordering::Relaxed), stack },
        None => { MISSED.fetch_add(1, Ordering::Relaxed); }
    }
}

pub fn freed(addr: *mut u8) {
    if !ON.load(Ordering::Relaxed) {
        return;
    }
    if let Some(e) = TABLE.lock()[bucket(addr as usize)].iter_mut().find(|e| e.addr == addr as usize) {
        e.addr = 0;
    }
}

pub fn start() {
    x86_64::instructions::interrupts::without_interrupts(|| {
        ON.store(false, Ordering::Relaxed);
        for b in TABLE.lock().iter_mut() {
            *b = [NONE; WAYS];
        }
        ON.store(true, Ordering::Relaxed);
    });
}

/// Stop noting, and print the stacks owning `least` blocks or more of at
/// least `age` ms.
pub fn print(least: usize, age: u64) {
    let now = crate::arch::interrupts::TICKS.load(Ordering::Relaxed);
    ON.store(false, Ordering::Relaxed);
    let mut sites: Vec<([u32; DEPTH], usize, usize)> = Vec::new();
    for b in 0..BUCKETS {
        let ways = x86_64::instructions::interrupts::without_interrupts(|| TABLE.lock()[b]);
        for e in ways.iter().filter(|e| e.addr != 0 && e.made + age <= now) {
            match sites.iter_mut().find(|s| s.0 == e.stack) {
                Some(s) => { s.1 += 1; s.2 += e.size }
                None => sites.push((e.stack, 1, e.size)),
            }
        }
    }
    sites.sort_by_key(|s| core::cmp::Reverse(s.1));
    for (stack, n, bytes) in sites.iter().filter(|s| s.1 >= least) {
        crate::serial_println!("[SITE] {} {} {:x?}", n, bytes, stack);
    }
    crate::serial_println!("[SITES] {} stacks, {} blocks not noted", sites.len(), MISSED.load(Ordering::Relaxed));
}
