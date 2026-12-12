//! The `runtime` feature: the heap and the panic handler a `no_std` native
//! app needs.
//!
//! The heap. Small blocks (up to 2 KiB) come from eight size classes, powers
//! of two from 16 bytes, each carved from 64 KiB chunks the kernel gives
//! (`veil_mem_alloc`) and kept on a free list per class when freed. A block
//! of a class is aligned to its size, since chunks are page-aligned and
//! classes are powers of two, so an alignment up to 2 KiB is met by picking a
//! class at least that big. Anything bigger gets its own pages from the
//! kernel and goes straight back when freed. One spin lock guards the lists;
//! a crew (N2) will want per-worker caches in front of it.

use core::alloc::{GlobalAlloc, Layout};
use core::cell::UnsafeCell;
use core::sync::atomic::{AtomicBool, Ordering};

use veil_abi::prot;

const MIN_SHIFT: u32 = 4; // 16 bytes
const CLASSES: usize = 8; // 16 .. 2048
const MAX_SMALL: usize = 1 << (MIN_SHIFT as usize + CLASSES - 1);
const CHUNK: usize = 64 * 1024;
const PAGE: usize = 4096;

struct Lists {
    /// Head of each class's free list (0: empty). A free block holds the
    /// address of the next one.
    free: [usize; CLASSES],
    /// The unused end of each class's current chunk.
    next: [usize; CLASSES],
    end: [usize; CLASSES],
}

struct Heap {
    lock: AtomicBool,
    lists: UnsafeCell<Lists>,
}

// The lists are only touched with `lock` held.
unsafe impl Sync for Heap {}

#[global_allocator]
static HEAP: Heap = Heap {
    lock: AtomicBool::new(false),
    lists: UnsafeCell::new(Lists { free: [0; CLASSES], next: [0; CLASSES], end: [0; CLASSES] }),
};

/// The size class for `layout`, or None for a big block.
fn class(layout: Layout) -> Option<usize> {
    let size = layout.size().max(layout.align()).max(1 << MIN_SHIFT);
    if size > MAX_SMALL {
        return None;
    }
    let shift = size.next_power_of_two().trailing_zeros();
    Some((shift - MIN_SHIFT) as usize)
}

fn pages(size: usize) -> usize {
    size.div_ceil(PAGE) * PAGE
}

impl Heap {
    fn with<R>(&self, f: impl FnOnce(&mut Lists) -> R) -> R {
        while self.lock.compare_exchange_weak(false, true, Ordering::Acquire, Ordering::Relaxed).is_err() {
            core::hint::spin_loop();
        }
        let r = f(unsafe { &mut *self.lists.get() });
        self.lock.store(false, Ordering::Release);
        r
    }
}

unsafe impl GlobalAlloc for Heap {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let Some(c) = class(layout) else {
            // Pages are 4 KiB-aligned; a bigger alignment isn't offered.
            if layout.align() > PAGE {
                return core::ptr::null_mut();
            }
            return crate::mem::alloc(pages(layout.size()), prot::READ | prot::WRITE).unwrap_or(core::ptr::null_mut());
        };
        let block = 1usize << (c as u32 + MIN_SHIFT);
        self.with(|l| {
            if l.free[c] != 0 {
                let p = l.free[c];
                l.free[c] = unsafe { *(p as *const usize) };
                return p as *mut u8;
            }
            if l.next[c] + block > l.end[c] {
                match crate::mem::alloc(CHUNK, prot::READ | prot::WRITE) {
                    Ok(p) => {
                        l.next[c] = p as usize;
                        l.end[c] = p as usize + CHUNK;
                    }
                    Err(_) => return core::ptr::null_mut(),
                }
            }
            let p = l.next[c];
            l.next[c] += block;
            p as *mut u8
        })
    }

    unsafe fn dealloc(&self, p: *mut u8, layout: Layout) {
        let Some(c) = class(layout) else {
            let _ = unsafe { crate::mem::free(p) };
            return;
        };
        self.with(|l| {
            unsafe { *(p as *mut usize) = l.free[c] };
            l.free[c] = p as usize;
        });
    }
}

/// Prints the panic to the console and ends the app with code 101 (as Rust's
/// `std` does).
#[panic_handler]
fn panic(info: &core::panic::PanicInfo) -> ! {
    crate::println!("panic: {}", info);
    crate::process::exit(101)
}
