use core::alloc::{GlobalAlloc, Layout};
use core::sync::atomic::{AtomicUsize, Ordering};
use linked_list_allocator::LockedHeap;
use x86_64::instructions::interrupts::without_interrupts;
use x86_64::{
    structures::paging::{
        mapper::MapToError, FrameAllocator, Mapper, Page, PageTableFlags, Size4KiB,
    },
    VirtAddr,
};

/// The kernel heap. Every alloc/free runs with interrupts off, so an
/// interrupt handler that allocates can never spin on a heap lock held by
/// the code it interrupted (a guaranteed deadlock on that CPU). Other CPUs
/// still contend normally.
///
/// Blocks of up to 2 KiB come from slabs (below); larger ones from the
/// first-fit list allocator. The list allocator walks its free holes from the
/// start on every allocation and free, so small blocks allocated and freed by
/// several CPUs at once used to break it into thousands of holes, and each
/// call then walked them all, holding the heap lock. Measured in QEMU: 80,000
/// 512-byte blocks allocated and freed by a kernel thread on CPU 3 took 64 to
/// 73 s while the desktop ran on CPU 0 (0.5 s on CPU 0 alone; 2 s on CPU 3
/// with the desktop not allocating), and the desktop spent most of that time
/// waiting for the heap lock. Checking a 40 MB package on CPU 3 took 13 to
/// 16 s against 3 to 4 s on CPU 0: the block cache keeps each 512-byte
/// sector in a block of its own. With the slabs: 0.06 s and 3.7 s.
struct IrqSafeHeap(LockedHeap);

unsafe impl GlobalAlloc for IrqSafeHeap {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        without_interrupts(|| {
            let p = match slab::class_of(layout) {
                Some(c) => slab::alloc(c, &self.0),
                None => {
                    let p = unsafe { self.0.alloc(layout) };
                    if !p.is_null() {
                        LARGE[large_class(layout)].fetch_add(1, Ordering::Relaxed);
                    }
                    p
                }
            };
            #[cfg(feature = "heap-trace")]
            crate::mm::heap_trace::allocated(p, layout.size());
            p
        })
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        #[cfg(feature = "heap-trace")]
        without_interrupts(|| crate::mm::heap_trace::freed(ptr));
        without_interrupts(|| match slab::class_of(layout) {
            Some(c) => unsafe { slab::dealloc(c, ptr, &self.0) },
            None => {
                LARGE[large_class(layout)].fetch_sub(1, Ordering::Relaxed);
                unsafe { self.0.dealloc(ptr, layout) }
            }
        })
    }
}

// -----| slabs: blocks of 16 bytes to 2 KiB |-----
//
// A size class holds blocks of one power-of-two size. Its memory comes from
// the list allocator in 64 KiB chunks aligned to 64 KiB, so a block's chunk
// is its address rounded down. A chunk starts with a header (its free
// blocks, linked through themselves, and how many) followed by blocks of the
// class's size, each aligned to that size, which covers any alignment up to
// it. The class keeps the chunks that have a free block in a list (the
// partial ones); a chunk that becomes wholly free goes back to the list
// allocator, unless the class has no other empty chunk (one is kept, so a
// burst at a chunk's boundary doesn't take and return it each time). So
// alloc and free are constant time and take only their class's lock, and
// what bursts of small blocks used is given back once they're freed.
mod slab {
    use core::alloc::Layout;
    use core::ptr::null_mut;
    use linked_list_allocator::LockedHeap;
    use spin::Mutex;

    const MIN_SHIFT: u32 = 4; // 16 bytes
    const MAX_SHIFT: u32 = 11; // 2 KiB
    const CLASSES: usize = (MAX_SHIFT - MIN_SHIFT + 1) as usize;
    const CHUNK: usize = 64 * 1024;

    #[repr(C)]
    struct Chunk {
        /// The class's partial list.
        next: *mut Chunk,
        prev: *mut Chunk,
        /// The first free block, each holding the address of the next (0
        /// ends it).
        free: usize,
        free_count: u32,
        total: u32,
    }

    struct Class {
        /// Chunks with at least one free block.
        partial: *mut Chunk,
        /// A wholly free chunk kept rather than given back.
        spare: *mut Chunk,
        /// Blocks in use, and chunks held (sys/counters.rs).
        live: usize,
        chunks: usize,
    }

    // The pointers are into the heap, used only under the class's lock.
    unsafe impl Send for Class {}

    static CLASS: [Mutex<Class>; CLASSES] =
        [const { Mutex::new(Class { partial: null_mut(), spare: null_mut(), live: 0, chunks: 0 }) }; CLASSES];

    /// The class for `layout`, if it's small enough: the smallest power of
    /// two at least its size and its alignment.
    pub fn class_of(layout: Layout) -> Option<usize> {
        let need = layout.size().max(layout.align()).max(1 << MIN_SHIFT);
        if need > 1 << MAX_SHIFT {
            return None;
        }
        Some((need.next_power_of_two().trailing_zeros() - MIN_SHIFT) as usize)
    }

    fn block_size(class: usize) -> usize {
        1 << (class as u32 + MIN_SHIFT)
    }

    /// Where a chunk's blocks start: after its header, at a multiple of the
    /// block size.
    fn first_block(class: usize) -> usize {
        core::mem::size_of::<Chunk>().next_multiple_of(block_size(class))
    }

    unsafe fn unlink(c: &mut Class, ch: *mut Chunk) {
        unsafe {
            let (next, prev) = ((*ch).next, (*ch).prev);
            if prev.is_null() { c.partial = next } else { (*prev).next = next }
            if !next.is_null() { (*next).prev = prev }
            (*ch).next = null_mut();
            (*ch).prev = null_mut();
        }
    }

    unsafe fn push_partial(c: &mut Class, ch: *mut Chunk) {
        unsafe {
            (*ch).prev = null_mut();
            (*ch).next = c.partial;
            if !c.partial.is_null() { (*c.partial).prev = ch }
            c.partial = ch;
        }
    }

    /// A new chunk for `class`, every block free; null if the heap is full.
    unsafe fn new_chunk(class: usize, heap: &LockedHeap) -> *mut Chunk {
        let base = match heap.lock().allocate_first_fit(Layout::from_size_align(CHUNK, CHUNK).unwrap()) {
            Ok(p) => p.as_ptr() as usize,
            Err(()) => return null_mut(),
        };
        let size = block_size(class);
        let first = base + first_block(class);
        let n = (base + CHUNK - first) / size;
        // Free list in address order.
        for i in 0..n {
            let b = first + i * size;
            let next = if i + 1 < n { b + size } else { 0 };
            unsafe { (b as *mut usize).write(next) };
        }
        let ch = base as *mut Chunk;
        unsafe {
            ch.write(Chunk { next: null_mut(), prev: null_mut(), free: first, free_count: n as u32, total: n as u32 });
        }
        ch
    }

    pub fn alloc(class: usize, heap: &LockedHeap) -> *mut u8 {
        let mut c = CLASS[class].lock();
        unsafe {
            if c.partial.is_null() {
                let ch = if !c.spare.is_null() {
                    core::mem::replace(&mut c.spare, null_mut())
                } else {
                    let ch = new_chunk(class, heap);
                    c.chunks += !ch.is_null() as usize;
                    ch
                };
                if ch.is_null() {
                    return null_mut();
                }
                push_partial(&mut c, ch);
            }
            let ch = c.partial;
            let b = (*ch).free;
            (*ch).free = (b as *const usize).read();
            (*ch).free_count -= 1;
            c.live += 1;
            if (*ch).free_count == 0 {
                unlink(&mut c, ch);
            }
            b as *mut u8
        }
    }

    /// # Safety
    /// `ptr` came from `alloc(class)` and isn't freed already.
    pub unsafe fn dealloc(class: usize, ptr: *mut u8, heap: &LockedHeap) {
        let ch = (ptr as usize & !(CHUNK - 1)) as *mut Chunk;
        let mut c = CLASS[class].lock();
        unsafe {
            (ptr as *mut usize).write((*ch).free);
            (*ch).free = ptr as usize;
            (*ch).free_count += 1;
            c.live -= 1;
            if (*ch).free_count == 1 {
                // It was full: it has a free block again.
                push_partial(&mut c, ch);
            }
            if (*ch).free_count == (*ch).total {
                unlink(&mut c, ch);
                if c.spare.is_null() {
                    c.spare = ch;
                } else {
                    c.chunks -= 1;
                    drop(c);
                    heap.lock().deallocate(core::ptr::NonNull::new_unchecked(ch as *mut u8), Layout::from_size_align(CHUNK, CHUNK).unwrap());
                }
            }
        }
    }

    /// For each class: block size, blocks in use, chunks held.
    pub fn counts() -> [(usize, usize, usize); CLASSES] {
        core::array::from_fn(|i| {
            let c = CLASS[i].lock();
            (block_size(i), c.live, c.chunks)
        })
    }
    pub const CHUNK_BYTES: usize = CHUNK;
}

/// Blocks of more than 2 KiB in use, by size: [0] up to 4 KiB, [1] up to
/// 8 KiB, and so on (sys/counters.rs).
static LARGE: [AtomicUsize; 24] = [const { AtomicUsize::new(0) }; 24];

fn large_class(layout: Layout) -> usize {
    (layout.size().next_power_of_two().trailing_zeros() as usize).saturating_sub(12).min(LARGE.len() - 1)
}

/// The heap's blocks in use, by size.
pub struct HeapBlocks {
    /// (block size, blocks in use, 64 KiB chunks held)
    small: [(usize, usize, usize); 8],
    large: [usize; 24],
    /// Bytes the list allocator has given out: large blocks and chunks.
    pub list_used: usize,
}

impl HeapBlocks {
    pub fn live_bytes(&self) -> usize {
        let chunks: usize = self.small.iter().map(|s| s.2 * slab::CHUNK_BYTES).sum();
        self.list_used.saturating_sub(chunks) + self.small.iter().map(|s| s.0 * s.1).sum::<usize>()
    }
    pub fn live_blocks(&self) -> usize {
        self.small.iter().map(|s| s.1).sum::<usize>() + self.large.iter().sum::<usize>()
    }
    /// (at most this many bytes, blocks in use)
    pub fn by_size(&self) -> impl Iterator<Item = (usize, usize)> + '_ {
        self.small.iter().map(|s| (s.0, s.1)).chain(self.large.iter().enumerate().map(|(i, &n)| (4096usize << i, n)))
    }
}

pub fn heap_blocks() -> HeapBlocks {
    // One lock at a time: other CPUs may allocate between them, so the
    // numbers can disagree by what they did meanwhile.
    without_interrupts(|| HeapBlocks {
        small: slab::counts(),
        large: core::array::from_fn(|i| LARGE[i].load(Ordering::Relaxed)),
        list_used: ALLOCATOR.0.lock().used(),
    })
}

#[global_allocator]
static ALLOCATOR: IrqSafeHeap = IrqSafeHeap(LockedHeap::empty());

// We pick an arbitrary unused virtual address for our heap to start at.
pub const HEAP_START: usize = 0x4444_4444_0000;
/// The heap is an eighth of RAM within these bounds. Every user thread's kernel
/// stack comes from it, so what fits here limits how many threads can run.
const MIN_HEAP_SIZE: usize = 64 * 1024 * 1024;
const MAX_HEAP_SIZE: usize = 512 * 1024 * 1024;

/// The kernel heap's size, in bytes.
pub fn heap_size() -> usize {
    chosen_heap_size()
}

fn chosen_heap_size() -> usize {
    (crate::mm::memory::total_frame_count() * 4096 / 8).clamp(MIN_HEAP_SIZE, MAX_HEAP_SIZE)
}

pub fn init_heap(
    mapper: &mut impl Mapper<Size4KiB>,
    frame_allocator: &mut impl FrameAllocator<Size4KiB>,
) -> Result<(), MapToError<Size4KiB>> {
    let heap_size = chosen_heap_size();
    // Determine the range of memory pages our heap will use
    let page_range = {
        let heap_start = VirtAddr::new(HEAP_START as u64);
        let heap_end = heap_start + heap_size as u64 - 1u64;
        let heap_start_page = Page::containing_address(heap_start);
        let heap_end_page = Page::containing_address(heap_end);
        Page::range_inclusive(heap_start_page, heap_end_page)
    };

    // Map each virtual page in that range to a physical frame
    for page in page_range {
        let frame = frame_allocator
            .allocate_frame()
            .ok_or(MapToError::FrameAllocationFailed)?;
            
        let flags = PageTableFlags::PRESENT | PageTableFlags::WRITABLE;
        
        // This is unsafe because the caller must guarantee that the frame isn't already mapped
        unsafe {
            mapper.map_to(page, frame, flags, frame_allocator)?.flush()
        };
    }

    // Now that the virtual memory is securely mapped to physical RAM, initialize the Allocator!
    unsafe {
        without_interrupts(|| ALLOCATOR.0.lock().init(HEAP_START as *mut u8, heap_size));
    }

    Ok(())
}

/// (bytes in use, heap size). Like every heap access, runs with interrupts
/// off (see `IrqSafeHeap`).
pub fn heap_usage() -> (usize, usize) {
    without_interrupts(|| {
        let heap = ALLOCATOR.0.lock();
        (heap.used(), heap.size())
    })
}
