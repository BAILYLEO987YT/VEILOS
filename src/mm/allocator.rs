use core::alloc::{GlobalAlloc, Layout};
use core::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use spin::Mutex;
use x86_64::instructions::interrupts::without_interrupts;
use x86_64::structures::paging::page_table::PageTableEntry;
use x86_64::structures::paging::{PageTable, PageTableFlags, PhysFrame};
use x86_64::{PhysAddr, VirtAddr};

use crate::mm::heap_pages::Pages;
use crate::mm::memory;

/// The kernel heap. Every alloc/free runs with interrupts off, so an
/// interrupt handler that allocates can never spin on a heap lock held by
/// the code it interrupted (a guaranteed deadlock on that CPU). Other CPUs
/// still contend normally.
///
/// Blocks of up to 2 KiB come from slabs (below), larger ones are whole
/// pages of the heap's address range (`Backing`). A page has memory behind it
/// only from when it's first given out until nobody has wanted it for a few
/// seconds (`tick`), so the heap takes what the kernel uses, not what it
/// might. (It used to take an eighth of the PC's memory at start, up to
/// 512 MB, for good, with about 33 MB of it in use.)
///
/// Both are quick however many blocks there are. A list of free holes, walked
/// from the start on every allocation and free, was what the heap was once:
/// small blocks allocated and freed by several CPUs at once broke it into
/// thousands. Measured in QEMU: 80,000 512-byte blocks allocated and freed by
/// a kernel thread on CPU 3 took 64 to 73 s while the desktop ran on CPU 0,
/// and 0.06 s with the slabs.
struct IrqSafeHeap;

/// Pages for a layout too large for the slabs, and their alignment in pages.
fn pages_of(layout: Layout) -> (usize, usize) {
    (layout.size().div_ceil(PAGE), layout.align().div_ceil(PAGE))
}

unsafe impl GlobalAlloc for IrqSafeHeap {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        without_interrupts(|| {
            let p = match slab::class_of(layout) {
                Some(c) => slab::alloc(c),
                None => {
                    let (count, align) = pages_of(layout);
                    let p = HEAP.lock().take(count, align);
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
            Some(c) => unsafe { slab::dealloc(c, ptr) },
            None => {
                LARGE[large_class(layout)].fetch_sub(1, Ordering::Relaxed);
                HEAP.lock().give(ptr, pages_of(layout).0);
            }
        })
    }

    /// In place where the block has the room, or the pages after it are free.
    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        // The caller promises that `new_size` is a valid size for a layout.
        let new = unsafe { Layout::from_size_align_unchecked(new_size, layout.align()) };
        let stays = match (slab::class_of(layout), slab::class_of(new)) {
            (Some(a), Some(b)) => a == b,
            (None, None) => without_interrupts(|| {
                let stays = HEAP.lock().resize(ptr, pages_of(layout).0, pages_of(new).0);
                if stays {
                    LARGE[large_class(layout)].fetch_sub(1, Ordering::Relaxed);
                    LARGE[large_class(new)].fetch_add(1, Ordering::Relaxed);
                }
                stays
            }),
            _ => false,
        };
        if stays {
            #[cfg(feature = "heap-trace")]
            without_interrupts(|| {
                crate::mm::heap_trace::freed(ptr);
                crate::mm::heap_trace::allocated(ptr, new_size);
            });
            return ptr;
        }
        unsafe {
            let p = self.alloc(new);
            if !p.is_null() {
                core::ptr::copy_nonoverlapping(ptr, p, layout.size().min(new_size));
                self.dealloc(ptr, layout);
            }
            p
        }
    }
}

// -----| slabs: blocks of 16 bytes to 2 KiB |-----
//
// A size class holds blocks of one power-of-two size. Its memory comes from
// the heap's pages in 64 KiB chunks aligned to 64 KiB, so a block's chunk
// is its address rounded down. A chunk starts with a header (its free
// blocks, linked through themselves, and how many) followed by blocks of the
// class's size, each aligned to that size, which covers any alignment up to
// it. The class keeps the chunks that have a free block in a list (the
// partial ones); a chunk that becomes wholly free goes back to the
// heap, unless the class has no other empty chunk (one is kept, so a
// burst at a chunk's boundary doesn't take and return it each time). So
// alloc and free are constant time and take only their class's lock, and
// what bursts of small blocks used is given back once they're freed.
mod slab {
    use core::alloc::Layout;
    use core::ptr::null_mut;
    use spin::Mutex;

    use super::{HEAP, PAGE};

    const MIN_SHIFT: u32 = 4; // 16 bytes
    const MAX_SHIFT: u32 = 11; // 2 KiB
    const CLASSES: usize = (MAX_SHIFT - MIN_SHIFT + 1) as usize;
    const CHUNK: usize = 64 * 1024;
    const CHUNK_PAGES: usize = CHUNK / PAGE;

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
    unsafe fn new_chunk(class: usize) -> *mut Chunk {
        let base = HEAP.lock().take(CHUNK_PAGES, CHUNK_PAGES) as usize;
        if base == 0 {
            return null_mut();
        }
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

    pub fn alloc(class: usize) -> *mut u8 {
        let mut c = CLASS[class].lock();
        unsafe {
            if c.partial.is_null() {
                let ch = if !c.spare.is_null() {
                    core::mem::replace(&mut c.spare, null_mut())
                } else {
                    let ch = new_chunk(class);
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
    pub unsafe fn dealloc(class: usize, ptr: *mut u8) {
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
                    HEAP.lock().give(ch as *mut u8, CHUNK_PAGES);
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
    /// Bytes of the pages given out: large blocks and chunks.
    pub pages_used: usize,
    /// Bytes of memory the heap has: those, and pages kept for the next who
    /// wants some.
    pub memory: usize,
}

impl HeapBlocks {
    pub fn live_bytes(&self) -> usize {
        let chunks: usize = self.small.iter().map(|s| s.2 * slab::CHUNK_BYTES).sum();
        self.pages_used.saturating_sub(chunks) + self.small.iter().map(|s| s.0 * s.1).sum::<usize>()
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
    without_interrupts(|| {
        let small = slab::counts();
        let heap = HEAP.lock();
        HeapBlocks {
            small,
            large: core::array::from_fn(|i| LARGE[i].load(Ordering::Relaxed)),
            pages_used: heap.pages.in_use() * PAGE,
            memory: heap.pages.backed() * PAGE,
        }
    })
}

#[global_allocator]
static ALLOCATOR: IrqSafeHeap = IrqSafeHeap;

// -----| the heap's pages |-----

/// An arbitrary unused address, the start of a 1 GiB slot: one level-2 table
/// covers the whole range.
pub const HEAP_START: usize = 0x4444_4000_0000;
const PAGE: usize = 4096;
/// Pages a level-2 table covers.
const SLOT_PAGES: usize = 512 * 512;

/// The kernel may use an eighth of RAM for its heap, within these bounds.
const MIN_HEAP_SIZE: usize = 64 * 1024 * 1024;
const MAX_HEAP_SIZE: usize = 512 * 1024 * 1024;

/// Spare pages `tick` leaves: 1 MiB.
const KEEP_SPARE: usize = 256;
/// It doesn't stop the other CPUs for fewer than this.
const WORTH_IT: usize = 256;
/// Pages it takes back at a time, holding the heap's lock for that long.
const BATCH: usize = 512;
/// How long a page is spare before it's given back, at least (ms).
const SPARE_MS: u64 = 4000;

/// The pages of the heap's address range, and the page tables that put
/// memory behind them. Only this file maps anything in the range, under its
/// lock: not memory.rs' mapping lock, whose holders may free heap blocks
/// (`allocate_frame` has files' pages given back).
struct Backing {
    pages: Pages<{ SLOT_PAGES / 64 }>,
    /// The level-2 table (through the physical-memory mapping; 0 before
    /// `init_heap`).
    l2: usize,
}

static HEAP: Mutex<Backing> = Mutex::new(Backing { pages: Pages::new(), l2: 0 });

/// `Pages::backed`, for memory.rs, which can't wait for the lock: the heap
/// asks it for frames with the lock held.
static BACKED: AtomicUsize = AtomicUsize::new(0);

fn address(page: usize) -> usize {
    HEAP_START + page * PAGE
}

fn table(phys: PhysAddr) -> *mut PageTable {
    (memory::get_phys_mem_offset() + phys.as_u64()).as_mut_ptr()
}

impl Backing {
    /// The last-level entry for `page`, its table made if there's none yet.
    fn entry(&mut self, page: usize) -> Option<&'static mut PageTableEntry> {
        let l2 = unsafe { &mut *(self.l2 as *mut PageTable) };
        let slot = &mut l2[page / 512];
        if slot.is_unused() {
            let frame = memory::frame_for_heap()?;
            let t = table(frame.start_address());
            unsafe { t.write_bytes(0, 1) };
            slot.set_addr(frame.start_address(), PageTableFlags::PRESENT | PageTableFlags::WRITABLE);
        }
        Some(unsafe { &mut (&mut *table(slot.addr()))[page % 512] })
    }

    /// Memory behind each of [start, end). False if it ran out: those that
    /// have some keep it.
    fn back(&mut self, start: usize, end: usize) -> bool {
        let mut at = start;
        while let Some(page) = self.pages.next_empty(at, end) {
            let Some(entry) = self.entry(page) else { return false };
            let Some(frame) = memory::frame_for_heap() else { return false };
            // Nothing was mapped here that a CPU could remember: `tick` has
            // every one forget a page before it's given out again.
            entry.set_addr(frame.start_address(), PageTableFlags::PRESENT | PageTableFlags::WRITABLE);
            self.pages.back(page);
            at = page + 1;
        }
        true
    }

    fn give_pages(&mut self, start: usize, end: usize) {
        self.pages.give(start, end);
        BACKED.store(self.pages.backed(), Ordering::Relaxed);
    }

    /// `count` pages in a row, the first at a multiple of `align` pages.
    /// Null if there's no room or no memory for them.
    fn take(&mut self, count: usize, align: usize) -> *mut u8 {
        let Some(start) = self.pages.take(count, align) else { return core::ptr::null_mut() };
        let backed = self.back(start, start + count);
        if !backed {
            self.give_pages(start, start + count);
            return core::ptr::null_mut();
        }
        BACKED.store(self.pages.backed(), Ordering::Relaxed);
        address(start) as *mut u8
    }

    fn give(&mut self, ptr: *mut u8, count: usize) {
        let start = (ptr as usize - HEAP_START) / PAGE;
        self.give_pages(start, start + count);
    }

    /// The block of `old` pages at `ptr` has `new` now. False, nothing
    /// changed, if those after it aren't to be had.
    fn resize(&mut self, ptr: *mut u8, old: usize, new: usize) -> bool {
        let start = (ptr as usize - HEAP_START) / PAGE;
        if new <= old {
            self.give_pages(start + new, start + old);
            return true;
        }
        if !self.pages.extend(start, old, new) {
            return false;
        }
        let backed = self.back(start + old, start + new);
        if !backed {
            self.give_pages(start + old, start + new);
        }
        BACKED.store(self.pages.backed(), Ordering::Relaxed);
        backed
    }
}

/// The most the kernel's heap may use, in bytes.
pub fn heap_size() -> usize {
    (memory::total_frame_count() * PAGE / 8).clamp(MIN_HEAP_SIZE, MAX_HEAP_SIZE)
}

/// Frames the heap may still ask for, for memory.rs to leave some of.
pub fn may_grow_by() -> usize {
    match BACKED.load(Ordering::Relaxed) {
        0 => 0, // not up yet
        n => (heap_size() / PAGE).saturating_sub(n),
    }
}

/// Once, before any address space is made: they share the tables made here.
pub fn init_heap() -> Result<(), &'static str> {
    let at = VirtAddr::new(HEAP_START as u64);
    let mut t = table(PhysAddr::new(crate::mm::address_space::kernel_cr3()));
    for index in [at.p4_index(), at.p3_index()] {
        let entry = unsafe { &mut (&mut *t)[index] };
        if !entry.is_unused() {
            return Err("something is mapped where the heap goes");
        }
        let frame = memory::allocate_frame().ok_or("no memory for the heap's tables")?;
        t = table(frame.start_address());
        unsafe { t.write_bytes(0, 1) };
        entry.set_addr(frame.start_address(), PageTableFlags::PRESENT | PageTableFlags::WRITABLE);
    }
    without_interrupts(|| {
        let mut heap = HEAP.lock();
        heap.l2 = t as usize;
        // Twice the addresses it may use, so that a large block still finds
        // room between others.
        heap.pages.init((heap_size() / PAGE * 2).min(SLOT_PAGES), heap_size() / PAGE);
    });
    Ok(())
}

/// (bytes in use, the most there may be: what is in use and what can still
/// be had).
pub fn heap_usage() -> (usize, usize) {
    let (used, spare) = without_interrupts(|| {
        let heap = HEAP.lock();
        (heap.pages.in_use(), heap.pages.backed() - heap.pages.in_use())
    });
    let more = (heap_size() / PAGE).saturating_sub(used).min(spare + memory::free_frame_count());
    (used * PAGE, (used + more) * PAGE)
}

/// From the main loop, with no lock held: every `SPARE_MS`, give back the
/// memory of pages nobody has wanted since the last time.
pub fn tick(now_ms: u64) {
    static LAST: AtomicU64 = AtomicU64::new(0);
    let last = LAST.load(Ordering::Relaxed);
    if now_ms.wrapping_sub(last) < SPARE_MS || LAST.compare_exchange(last, now_ms, Ordering::Relaxed, Ordering::Relaxed).is_err() {
        return;
    }
    let mut left = without_interrupts(|| HEAP.lock().pages.unneeded(KEEP_SPARE));
    let mut end = SLOT_PAGES;
    while left >= WORTH_IT && end != 0 {
        let (n, from) = give_back(left.min(BATCH), end);
        if n == 0 {
            break;
        }
        left -= n;
        end = from;
    }
}

/// Marks an entry `give_back` is emptying: one of those the CPU ignores.
const LEAVING: PageTableFlags = PageTableFlags::BIT_9;

/// Take the memory from up to `most` spare pages below `end`, from the top
/// down: how many, and where to go on.
fn give_back(most: usize, end: usize) -> (usize, usize) {
    let (mut n, mut highest) = (0, 0);
    // Not present any more, but the frame's address stays in the entry until
    // no CPU can reach it.
    let from = without_interrupts(|| {
        let mut heap = HEAP.lock();
        let l2 = heap.l2 as *const PageTable;
        let from = heap.pages.evict(most, end, |page| {
            let entry = unsafe { &mut (&mut *table((&*l2)[page / 512].addr()))[page % 512] };
            entry.set_flags(LEAVING);
            highest = highest.max(page);
            n += 1;
        });
        BACKED.store(heap.pages.backed(), Ordering::Relaxed);
        from
    });
    if n == 0 {
        return (0, 0);
    }
    let forgotten = crate::mm::address_space::flush_kernel_everywhere();
    let mut at = from;
    while at <= highest {
        // A few at a time under the lock; the frames are zeroed as they're
        // freed, without it.
        let mut frames: [Option<PhysFrame>; 64] = [None; 64];
        without_interrupts(|| {
            let mut heap = HEAP.lock();
            for slot in frames.iter_mut() {
                if at > highest {
                    break;
                }
                let page = at;
                at += 1;
                let l2 = unsafe { &*(heap.l2 as *const PageTable) };
                if l2[page / 512].is_unused() {
                    continue;
                }
                let entry = unsafe { &mut (&mut *table(l2[page / 512].addr()))[page % 512] };
                if !entry.flags().contains(LEAVING) {
                    continue;
                }
                if forgotten {
                    *slot = Some(PhysFrame::containing_address(entry.addr()));
                    entry.set_unused();
                } else {
                    entry.set_flags(PageTableFlags::PRESENT | PageTableFlags::WRITABLE);
                }
                heap.pages.emptied(page, !forgotten);
            }
            BACKED.store(heap.pages.backed(), Ordering::Relaxed);
        });
        for f in frames.into_iter().flatten() {
            memory::deallocate_frame(f);
        }
    }
    (n, if forgotten { from } else { 0 })
}
