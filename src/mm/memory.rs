use x86_64::{
    structures::paging::{FrameAllocator, OffsetPageTable, PageTable, PhysFrame, Size4KiB},
    VirtAddr,
};

use core::sync::atomic::{AtomicU64, Ordering};
use spin::Mutex;

/// Virtual base of the bootloader's physical-memory mapping. Set once in
/// `init`; an atomic rather than a lock so ISRs can read it freely.
/// `u64::MAX` = not set yet.
static PHYS_MEM_OFFSET: AtomicU64 = AtomicU64::new(u64::MAX);

pub fn set_phys_mem_offset(offset: VirtAddr) {
    PHYS_MEM_OFFSET.store(offset.as_u64(), Ordering::Release);
}

fn phys_mem_offset() -> Option<VirtAddr> {
    match PHYS_MEM_OFFSET.load(Ordering::Acquire) {
        u64::MAX => None,
        o => Some(VirtAddr::new(o)),
    }
}

pub fn get_phys_mem_offset() -> VirtAddr {
    phys_mem_offset().expect("PHYS_MEM_OFFSET not set")
}

/// Returns a mapper for the active level 4 table.
pub unsafe fn get_mapper() -> OffsetPageTable<'static> {
    let offset = get_phys_mem_offset();
    let level_4_table = unsafe { active_level_4_table(offset) };
    unsafe { OffsetPageTable::new(level_4_table, offset) }
}

/// Bootloader 0.11 identity-maps two pages of its own in the kernel's tables
/// (its GDT and the code that jumps to the kernel). Both are dead once
/// gdt::init has loaded the kernel's GDT, and they sit in the low 512 GiB,
/// where they would make 1 GiB slots look like the kernel's to
/// address_space.rs (one at about 0x7D000000 took KUSER_SHARED_DATA's slot).
/// Nothing else is mapped there at this point: the kernel image and every
/// other bootloader mapping are in the upper half (main.rs's config).
unsafe fn drop_boot_identity_maps(offset: VirtAddr) {
    let l4 = unsafe { active_level_4_table(offset) };
    if !l4[0].is_unused() {
        l4[0].set_unused();
        x86_64::instructions::tlb::flush_all();
        crate::serial_println!("[MEM] dropped the bootloader's identity mappings (PML4 slot 0)");
    }
}

/// Initialize a new OffsetPageTable.
pub unsafe fn init(physical_memory_offset: VirtAddr) -> OffsetPageTable<'static> {
    set_phys_mem_offset(physical_memory_offset);
    unsafe { drop_boot_identity_maps(physical_memory_offset) };
    crate::mm::address_space::init();
    let level_4_table = unsafe { active_level_4_table(physical_memory_offset) };
    unsafe { OffsetPageTable::new(level_4_table, physical_memory_offset) }
}

/// Helper to map a virtual page to a physical frame with given flags.
pub fn map_page(
    page: x86_64::structures::paging::Page<Size4KiB>,
    frame: PhysFrame<Size4KiB>,
    flags: x86_64::structures::paging::PageTableFlags,
    mapper: &mut impl x86_64::structures::paging::Mapper<Size4KiB>,
    frame_allocator: &mut impl FrameAllocator<Size4KiB>,
) {
    // Infallible wrapper kept for call-site compatibility.  It NEVER panics:
    // a collision with an existing mapping used to bring the whole kernel down
    // (e.g. relaunching an EXE before the previous instance was reaped, since
    // both map at the same PE image base).
    if let Err(e) = map_page_checked(page, frame, flags, mapper, frame_allocator) {
        crate::serial_println!(
            "[MEM] map_page({:#X}) failed: {} — continuing",
            page.start_address().as_u64(), e
        );
    }
}

/// Fallible mapping helper.
///
/// If the page is already mapped we do NOT panic.  Instead:
///   • same frame  → just refresh the flags (idempotent remap).
///   • other frame → unmap the old one and map the requested frame in its
///                   place. The old frame is NOT freed: this function can't
///                   know who owns it (MMIO, a kernel page, another process),
///                   and freeing it would hand that memory out again as RAM.
///                   Its owner is responsible for it.
pub fn map_page_checked(
    page: x86_64::structures::paging::Page<Size4KiB>,
    frame: PhysFrame<Size4KiB>,
    flags: x86_64::structures::paging::PageTableFlags,
    mapper: &mut impl x86_64::structures::paging::Mapper<Size4KiB>,
    frame_allocator: &mut impl FrameAllocator<Size4KiB>,
) -> Result<(), &'static str> {

    // A user page in a slot shared with the kernel would appear in the kernel
    // and in every process (see address_space).
    if flags.contains(x86_64::structures::paging::PageTableFlags::USER_ACCESSIBLE)
        && crate::mm::address_space::is_shared(crate::mm::address_space::active(), page.start_address().as_u64())
    {
        crate::serial_println!(
            "[MEM] refusing user mapping at {:#X}: shared kernel slot",
            page.start_address().as_u64()
        );
        return Err("user mapping in a kernel-shared slot");
    }

    // One CPU at a time: map_to makes a missing page table by reading the
    // parent entry, then writing a new table there. Two CPUs mapping in the
    // same new 2 MiB region at once each made one, and the later write
    // dropped the other's mapping (two threads of a program started on two
    // CPUs faulted zeroing their TEBs).
    with_mapping_lock(|| map_locked(page, frame, flags, mapper, frame_allocator))
}

/// Run `f` holding the lock every change to a page-table entry above the
/// last level takes (a new table made for a 4 KiB mapping, a 2 MiB page put
/// in or an empty table taken out): each reads the parent entry and then
/// writes it, so two at once in the same region could lose one's write.
/// Interrupts off while it's held, so an interrupt that maps on this CPU
/// can't wait on it.
fn with_mapping_lock<R>(f: impl FnOnce() -> R) -> R {
    static MAPPING: spin::Mutex<()> = spin::Mutex::new(());
    x86_64::instructions::interrupts::without_interrupts(|| {
        let _one = MAPPING.lock();
        f()
    })
}

fn map_locked(
    page: x86_64::structures::paging::Page<Size4KiB>,
    frame: PhysFrame<Size4KiB>,
    flags: x86_64::structures::paging::PageTableFlags,
    mapper: &mut impl x86_64::structures::paging::Mapper<Size4KiB>,
    frame_allocator: &mut impl FrameAllocator<Size4KiB>,
) -> Result<(), &'static str> {
    use x86_64::structures::paging::mapper::MapToError;
    let res = unsafe { mapper.map_to_with_table_flags(page, frame, flags, table_flags(flags), frame_allocator) };
    match res {
        Ok(flush) => { flush.flush(); Ok(()) }
        Err(MapToError::PageAlreadyMapped(existing)) => {
            if existing == frame {
                unsafe {
                    let _ = mapper.update_flags(page, flags).map(|f| f.flush());
                }
                Ok(())
            } else {
                if let Ok((old, flush)) = mapper.unmap(page) {
                    flush.flush();
                    crate::serial_println!(
                        "[MEM] WARN: {:#X} was mapped to frame {:#X}; replacing with {:#X} (old frame not freed)",
                        page.start_address().as_u64(), old.start_address().as_u64(),
                        frame.start_address().as_u64()
                    );
                }
                let retry = unsafe { mapper.map_to_with_table_flags(page, frame, flags, table_flags(flags), frame_allocator) };
                match retry {
                    Ok(flush) => { flush.flush(); Ok(()) }
                    Err(_)    => Err("remap after unmap failed"),
                }
            }
        }
        Err(MapToError::FrameAllocationFailed) => Err("out of frames for page tables"),
        Err(MapToError::ParentEntryHugePage)   => Err("parent entry is a huge page"),
    }
}

/// Helper to unmap a virtual page.  Does NOT release the backing frame —
/// use `unmap_and_free_page` for that.
pub fn unmap_page(
    page: x86_64::structures::paging::Page<Size4KiB>,
    mapper: &mut impl x86_64::structures::paging::Mapper<Size4KiB>,
) -> Result<(), &'static str> {
    if let Ok((_frame, flush)) = mapper.unmap(page) {
        flush.flush();
        Ok(())
    } else {
        Err("Page not mapped")
    }
}

/// Unmap a page AND return its physical frame to the free list.
///
/// This is the call that process teardown must use.  The old code only
/// unmapped, so every EXE launch permanently consumed physical RAM until
/// the bump allocator ran dry ("No frames left for PE loading").
pub fn unmap_and_free_page(
    page: x86_64::structures::paging::Page<Size4KiB>,
    mapper: &mut impl x86_64::structures::paging::Mapper<Size4KiB>,
) -> Result<(), &'static str> {
    match mapper.unmap(page) {
        Ok((frame, flush)) => {
            flush.flush();
            deallocate_frame(frame);
            Ok(())
        }
        Err(_) => Err("Page not mapped"),
    }
}

/// True if `page` currently has a present mapping in the active tables.
pub fn is_mapped(addr: u64) -> bool {
    use x86_64::structures::paging::Translate;
    let offset = match phys_mem_offset() { Some(o) => o, None => return false };
    let l4 = unsafe { active_level_4_table(offset) };
    let mapper = unsafe { OffsetPageTable::new(l4, offset) };
    // `addr` can be anything a program or driver had in a register.
    VirtAddr::try_new(addr).is_ok_and(|va| mapper.translate_addr(va).is_some())
}

/// Where `addr` is mapped in the active tables: its physical address and
/// the flags of the entry that maps it (None if it isn't).
pub fn translate_with_flags(addr: u64) -> Option<(u64, x86_64::structures::paging::PageTableFlags)> {
    use x86_64::structures::paging::{mapper::TranslateResult, Translate};
    let offset = phys_mem_offset()?;
    let l4 = unsafe { active_level_4_table(offset) };
    let mapper = unsafe { OffsetPageTable::new(l4, offset) };
    match mapper.translate(VirtAddr::try_new(addr).ok()?) {
        TranslateResult::Mapped { frame, offset, flags } => Some((frame.start_address().as_u64() + offset, flags)),
        _ => None,
    }
}

/// One past the last canonical address of the lower (user) half.
pub const USER_HALF_END: u64 = 0x0000_8000_0000_0000;

/// Validate a user-mode buffer before the kernel dereferences it.
///
/// Every page spanned by `[ptr, ptr+len)` must be present AND marked
/// USER_ACCESSIBLE.  This is what stops a bad pointer from a Win32 app
/// turning into a kernel page fault — which, because the fault handler
/// long-jumps out of the syscall, would leak every spinlock the handler
/// was holding (WINDOWS, PROCESSOR, the heap, ...) and wedge the desktop.
pub fn user_ptr_ok(ptr: u64, len: usize) -> bool {
    if ptr == 0 || len == 0 { return false; }
    if ptr < 0x1000 { return false; }                      // null page
    let end = match ptr.checked_add(len as u64) { Some(e) => e, None => return false };
    // User memory is the lower half. Above it are the non-canonical addresses,
    // which `VirtAddr::new` panics on, then the kernel's half.
    if end > USER_HALF_END { return false; }

    let offset = match phys_mem_offset() { Some(o) => o, None => return false };

    let mut addr = ptr & !0xFFF;
    while addr < end {
        // Not there yet may mean not read from its file yet.
        if !page_is_user_accessible(addr, offset) && !crate::nt::demand::fault_in(addr) { return false; }
        addr += 4096;
    }
    true
}

/// `user_ptr_ok`, and every page also writable: for a buffer the kernel will
/// write into. A write to a read-only user page from a system call faults
/// (CR0.WP, `smp::enable_write_protect`), which ends the process instead of
/// answering it with an error. (A page that's copied before it's written to
/// has its copy by the time it's mapped: see nt/demand.rs.)
pub fn user_ptr_writable(ptr: u64, len: usize) -> bool {
    if !user_ptr_ok(ptr, len) {
        return false;
    }
    let Some(offset) = phys_mem_offset() else { return false };
    let end = ptr + len as u64; // user_ptr_ok checked it doesn't overflow
    let mut addr = ptr & !0xFFF;
    while addr < end {
        use x86_64::structures::paging::PageTableFlags as F;
        // (One that's being run, and may be written to instead, turns.)
        if !page_has(addr, offset, F::USER_ACCESSIBLE | F::WRITABLE) && !crate::nt::demand::swap(addr, false, 0) {
            return false;
        }
        addr += 4096;
    }
    true
}

/// Convenience: validate a NUL-terminated user string of at most `max` bytes.
/// Returns the number of readable bytes up to (not including) the NUL, or None.
pub fn user_cstr_len(ptr: u64, max: usize) -> Option<usize> {
    if !user_ptr_ok(ptr, 1) { return None; }
    let mut i = 0usize;
    while i < max {
        // Re-validate whenever we cross into a new page.
        if (ptr + i as u64) % 4096 == 0 && !user_ptr_ok(ptr + i as u64, 1) { return None; }
        let b = unsafe { core::ptr::read_volatile((ptr + i as u64) as *const u8) };
        if b == 0 { return Some(i); }
        i += 1;
    }
    Some(max)
}

/// Walk the 4-level tables by hand so we can check USER_ACCESSIBLE at every
/// level (the `Translate` trait only tells us whether a mapping exists).
fn page_is_user_accessible(addr: u64, phys_offset: VirtAddr) -> bool {
    page_has(addr, phys_offset, x86_64::structures::paging::PageTableFlags::USER_ACCESSIBLE)
}

/// The page at `addr` is present with every flag in `want` at every level
/// of the walk (a page is writable only if each level allows writing).
fn page_has(addr: u64, phys_offset: VirtAddr, want: x86_64::structures::paging::PageTableFlags) -> bool {
    use x86_64::registers::control::Cr3;
    use x86_64::structures::paging::PageTableFlags as F;

    let (l4_frame, _) = Cr3::read();
    let mut table_phys = l4_frame.start_address().as_u64();
    let va = VirtAddr::new(addr);
    let indices = [va.p4_index(), va.p3_index(), va.p2_index(), va.p1_index()];

    for (level, idx) in indices.iter().enumerate() {
        let table_virt = phys_offset + table_phys;
        let table: &PageTable = unsafe { &*table_virt.as_ptr() };
        let entry = &table[*idx];
        let flags = entry.flags();
        if !flags.contains(F::PRESENT) { return false; }
        if !flags.contains(want) { return false; }
        // Huge page terminates the walk early (levels 3 and 2 only).
        if flags.contains(F::HUGE_PAGE) && level >= 1 { return true; }
        table_phys = entry.addr().as_u64();
    }
    true
}

/// Returns a mutable reference to the active level 4 table.
unsafe fn active_level_4_table(physical_memory_offset: VirtAddr) -> &'static mut PageTable {
    use x86_64::registers::control::Cr3;

    let (level_4_table_frame, _) = Cr3::read();

    let phys = level_4_table_frame.start_address();
    let virt = physical_memory_offset + phys.as_u64();
    let page_table_ptr: *mut PageTable = virt.as_mut_ptr();

    unsafe { &mut *page_table_ptr }
}

// -----| 2 MiB user pages (perf.memory) |-----
//
// A program's large allocations may be mapped with 2 MiB pages
// (nt/memory.rs `alloc_private_large`): one level-2 entry instead of a page
// table of 512. Its frames are an aligned run of 512 ordinary 4 KiB frames,
// so they are freed one by one like any other. Whatever needs 4 KiB
// granularity on part of one (a protection change, a partial free) splits it
// first into a page table of the same frames and flags.

/// The flags of the page-table entries above a page mapped with `flags`:
/// present and writable, and user-accessible for a user page. What the page
/// allows is said by its own entry alone. (`map_to` gives a new table's
/// entry the page's own writable bit, so a page mapped read-only in a fresh
/// table and later made writable faulted on every write: the entry above
/// it still said read-only, and `update_flags` changes only the page's.)
fn table_flags(flags: x86_64::structures::paging::PageTableFlags) -> x86_64::structures::paging::PageTableFlags {
    use x86_64::structures::paging::PageTableFlags as F;
    F::PRESENT | F::WRITABLE | (flags & F::USER_ACCESSIBLE)
}

/// Bytes in a 2 MiB page.
pub const LARGE_PAGE: u64 = 0x20_0000;
/// 4 KiB frames in one.
const LARGE_FRAMES: usize = (LARGE_PAGE / 4096) as usize;

/// The frames of one 2 MiB page: 512 free frames on a 2 MiB boundary,
/// taken (freed one by one, like any). Above 4 GiB where there is RAM
/// there, so devices limited to 32-bit addresses keep what is below
/// (`DMA_LIMIT`); below it where not.
pub fn allocate_large_frames() -> Option<u64> {
    let high = (DMA_LIMIT / 4096) as usize;
    let need = LARGE_FRAMES + left_for_heap();
    or_from_files(usize::MAX, || with_frames(|b| if b.free >= need { b.alloc_large_run(high, usize::MAX).or_else(|| b.alloc_large_run(0, high)) } else { None }).flatten())
        .map(|f| f as u64 * 4096)
}

/// The level-2 entry of the active tables that maps `addr` with a 2 MiB
/// page, if one does.
fn large_entry(addr: u64) -> Option<&'static mut x86_64::structures::paging::page_table::PageTableEntry> {
    use x86_64::structures::paging::PageTableFlags as F;
    let offset = phys_mem_offset()?;
    let va = VirtAddr::new(addr);
    let l4 = unsafe { active_level_4_table(offset) };
    let e4 = &l4[va.p4_index()];
    if !e4.flags().contains(F::PRESENT) {
        return None;
    }
    let l3: &mut PageTable = unsafe { &mut *(offset + e4.addr().as_u64()).as_mut_ptr() };
    let e3 = &l3[va.p3_index()];
    if !e3.flags().contains(F::PRESENT) || e3.flags().contains(F::HUGE_PAGE) {
        return None;
    }
    let l2: &mut PageTable = unsafe { &mut *(offset + e3.addr().as_u64()).as_mut_ptr() };
    let e2 = &mut l2[va.p2_index()];
    (e2.flags().contains(F::PRESENT | F::HUGE_PAGE)).then_some(e2)
}

/// `addr` is in a 2 MiB page of the active tables: (its start, its flags).
pub fn large_page_at(addr: u64) -> Option<(u64, x86_64::structures::paging::PageTableFlags)> {
    large_entry(addr).map(|e| (addr & !(LARGE_PAGE - 1), e.flags()))
}

/// Map the 2 MiB page at `addr` (aligned, in the active tables) to the
/// frames from `phys` (aligned) with `flags` (HUGE_PAGE is added). Fails,
/// changing nothing, where anything is mapped there or a page table exists
/// for the range, or it is in a slot shared with the kernel.
pub fn map_large(addr: u64, phys: u64, flags: x86_64::structures::paging::PageTableFlags) -> Result<(), &'static str> {
    use x86_64::structures::paging::{Mapper, Page, Size2MiB};
    if addr & (LARGE_PAGE - 1) != 0 || phys & (LARGE_PAGE - 1) != 0 {
        return Err("not 2 MiB aligned");
    }
    if crate::mm::address_space::is_shared(crate::mm::address_space::active(), addr) {
        return Err("user mapping in a kernel-shared slot");
    }
    let mut mapper = unsafe { get_mapper() };
    let page = Page::<Size2MiB>::containing_address(VirtAddr::new(addr));
    let frame = PhysFrame::<Size2MiB>::containing_address(x86_64::PhysAddr::new(phys));
    // Under the mapping lock: a 4 KiB mapping made in the range at the same
    // time could otherwise put a page table where this puts the 2 MiB page.
    with_mapping_lock(|| {
        match unsafe { mapper.map_to_with_table_flags(page, frame, flags, table_flags(flags), &mut GlobalFrameAllocator) } {
            Ok(flush) => {
                flush.flush();
                Ok(())
            }
            Err(_) => Err("something is mapped there"),
        }
    })
}

/// The page table for the 2 MiB at `addr` (active tables), if it maps
/// nothing at all (what was in it was freed): taken out, the entry above it
/// left unused, so a 2 MiB page can go there. Its frame is returned, for
/// the caller to free once every CPU has forgotten the range (a CPU may
/// still hold the entry in its paging-structure caches; INVLPG of any
/// address clears those).
pub fn take_empty_table(addr: u64) -> Option<PhysFrame> {
    // Under the mapping lock: a 4 KiB mapping made in the table between the
    // check that it is empty and taking it out would be lost with it.
    with_mapping_lock(|| take_empty_table_locked(addr))
}

fn take_empty_table_locked(addr: u64) -> Option<PhysFrame> {
    use x86_64::structures::paging::PageTableFlags as F;
    let offset = phys_mem_offset()?;
    let va = VirtAddr::new(addr);
    let l4 = unsafe { active_level_4_table(offset) };
    let e4 = &l4[va.p4_index()];
    if !e4.flags().contains(F::PRESENT) {
        return None;
    }
    let l3: &mut PageTable = unsafe { &mut *(offset + e4.addr().as_u64()).as_mut_ptr() };
    let e3 = &l3[va.p3_index()];
    if !e3.flags().contains(F::PRESENT) || e3.flags().contains(F::HUGE_PAGE) {
        return None;
    }
    let l2: &mut PageTable = unsafe { &mut *(offset + e3.addr().as_u64()).as_mut_ptr() };
    let e2 = &mut l2[va.p2_index()];
    if !e2.flags().contains(F::PRESENT) || e2.flags().contains(F::HUGE_PAGE) {
        return None;
    }
    let table = e2.addr();
    let pt: &PageTable = unsafe { &*(offset + table.as_u64()).as_ptr() };
    // A used entry is one with a frame, present or not (PAGE_NOACCESS).
    if pt.iter().any(|e| !e.is_unused()) {
        return None;
    }
    e2.set_unused();
    x86_64::instructions::tlb::flush(VirtAddr::new(addr & !(LARGE_PAGE - 1)));
    Some(PhysFrame::containing_address(table))
}

/// Unmap the 2 MiB page at `addr` (its start) from the active tables; the
/// physical address of its frames. The caller frees them after a
/// shootdown.
pub fn unmap_large(addr: u64) -> Option<u64> {
    let e = large_entry(addr)?;
    let phys = e.addr().as_u64();
    e.set_unused();
    x86_64::instructions::tlb::flush(VirtAddr::new(addr & !(LARGE_PAGE - 1)));
    Some(phys)
}

/// Give the 2 MiB page holding `addr` new `flags` (HUGE_PAGE kept). Never
/// one without PRESENT (PAGE_NOACCESS): a 2 MiB entry not present would be
/// lost to `large_page_at`, and its frames with it. Split it instead.
pub fn protect_large(addr: u64, flags: x86_64::structures::paging::PageTableFlags) -> bool {
    use x86_64::structures::paging::PageTableFlags as F;
    if !flags.contains(F::PRESENT) {
        return false;
    }
    let Some(e) = large_entry(addr) else { return false };
    let phys = e.addr();
    e.set_addr(phys, flags | F::HUGE_PAGE);
    x86_64::instructions::tlb::flush(VirtAddr::new(addr & !(LARGE_PAGE - 1)));
    true
}

/// Split the 2 MiB page holding `addr`, if one does, into a page table of
/// 512 4 KiB pages: the same frames, the same flags. Ok(true) if it split;
/// Err if no frame was free for the table (nothing changed).
///
/// Other CPUs may keep the 2 MiB translation until they flush; it maps the
/// same frames with the same flags, so either is right meanwhile, and the
/// caller, which splits to change part of the range, shoots that part down.
pub fn split_large(addr: u64) -> Result<bool, ()> {
    use x86_64::structures::paging::PageTableFlags as F;
    let Some(e) = large_entry(addr) else { return Ok(false) };
    let table = allocate_frame().ok_or(())?;
    let offset = get_phys_mem_offset();
    let pt: &mut PageTable = unsafe { &mut *(offset + table.start_address().as_u64()).as_mut_ptr() };
    let base = e.addr().as_u64();
    // HUGE_PAGE's bit is PAT in a 4 KiB entry: never set here.
    let leaf = e.flags() - F::HUGE_PAGE;
    for (i, pte) in pt.iter_mut().enumerate() {
        pte.set_addr(x86_64::PhysAddr::new(base + i as u64 * 4096), leaf);
    }
    // The table's own entry allows everything; the leaves decide.
    e.set_addr(table.start_address(), F::PRESENT | F::WRITABLE | F::USER_ACCESSIBLE);
    x86_64::instructions::tlb::flush(VirtAddr::new(addr & !(LARGE_PAGE - 1)));
    Ok(true)
}

// -----| physical frame allocator |-----
//
// One bit per 4 KiB frame (1 = free), covering every frame up to the end of
// the highest usable region. The bitmap lives in usable RAM, reserved at init
// and reached through the physical-memory mapping, so the allocator never
// touches the heap. It replaced a bump allocator plus a heap-backed free list,
// which could not hand out contiguous runs, needed the heap to free a frame,
// and accepted any address as "freed RAM".
//
// The lock is only ever taken with interrupts off, so a frame freed from an
// interrupt handler can't deadlock against the code it interrupted.

/// Frames below 1 MiB are never handed out: the AP trampoline (0x8000) and
/// firmware structures live there.
const LOW_MEMORY_END: u64 = 0x10_0000;

/// Usable RAM ranges from the memory map. `deallocate_frame` refuses anything
/// outside them, so MMIO or a kernel image page can never become "free RAM".
const MAX_USABLE_RANGES: usize = 64;

struct FrameBitmap {
    words:  &'static mut [u64],
    frames: usize,
    free:   usize,
    /// Word index where single-frame searches start.
    hint:   usize,
    usable: [(u64, u64); MAX_USABLE_RANGES], // [start, end) physical
    usable_count: usize,
}

static FRAMES: Mutex<Option<FrameBitmap>> = Mutex::new(None);

impl FrameBitmap {
    #[inline]
    fn is_free(&self, frame: usize) -> bool {
        self.words[frame / 64] & (1 << (frame % 64)) != 0
    }

    #[inline]
    fn set_free(&mut self, frame: usize, free: bool) {
        let bit = 1u64 << (frame % 64);
        if free { self.words[frame / 64] |= bit; } else { self.words[frame / 64] &= !bit; }
    }

    fn is_usable_ram(&self, phys: u64) -> bool {
        phys >= LOW_MEMORY_END
            && self.usable[..self.usable_count].iter().any(|&(s, e)| phys >= s && phys + 4096 <= e)
    }

    fn alloc_one(&mut self) -> Option<usize> {
        let n = self.words.len();
        for k in 0..n {
            let w = (self.hint + k) % n;
            if self.words[w] != 0 {
                let frame = w * 64 + self.words[w].trailing_zeros() as usize;
                self.set_free(frame, false);
                self.free -= 1;
                self.hint = w;
                return Some(frame);
            }
        }
        None
    }

    /// The first frame in `from .. to` that is free, or (`free` false) taken;
    /// `to` if none is. Whole bitmap words at a time.
    fn first(&self, free: bool, from: usize, to: usize) -> usize {
        let mut at = from;
        while at < to {
            let word = if free { self.words[at / 64] } else { !self.words[at / 64] };
            let rest = word >> (at % 64);
            if rest != 0 {
                return (at + rest.trailing_zeros() as usize).min(to);
            }
            at = (at / 64 + 1) * 64;
        }
        to
    }

    /// First run of `count` free frames that starts on an `align`-frame
    /// boundary and ends below `limit` (exclusive physical address). The
    /// lock is held meanwhile, and all of what's in use may lie before it.
    fn alloc_run(&mut self, count: usize, align: usize, limit: u64) -> Option<usize> {
        let max_frame = ((limit / 4096) as usize).min(self.frames);
        let mut start = 0;
        loop {
            start = self.first(true, start, max_frame).next_multiple_of(align);
            let end = start.checked_add(count).filter(|&e| e <= max_frame)?;
            let used = self.first(false, start, end);
            if used == end {
                for f in start..end { self.set_free(f, false); }
                self.free -= count;
                return Some(start);
            }
            start = used + 1;
        }
    }

    /// An aligned run of `LARGE_FRAMES` free frames (a 2 MiB page's) in
    /// frames `from .. to`, taken: whole bitmap words at a time, so a
    /// search of all of RAM is a few thousand compares.
    fn alloc_large_run(&mut self, from: usize, to: usize) -> Option<usize> {
        const WORDS: usize = LARGE_FRAMES / 64;
        let to = to.min(self.frames);
        let mut start = from.next_multiple_of(LARGE_FRAMES);
        while start + LARGE_FRAMES <= to {
            let w = start / 64;
            if self.words[w..w + WORDS].iter().all(|&x| x == u64::MAX) {
                self.words[w..w + WORDS].fill(0);
                self.free -= LARGE_FRAMES;
                return Some(start);
            }
            start += LARGE_FRAMES;
        }
        None
    }
}

/// Did UEFI firmware start this PC? (Its memory map has kinds of region only
/// UEFI names.) Known from boot, whatever is written below 1 MiB later.
pub fn uefi_boot() -> bool {
    UEFI_BOOT.load(Ordering::Relaxed)
}
static UEFI_BOOT: core::sync::atomic::AtomicBool = core::sync::atomic::AtomicBool::new(false);

/// Build the frame bitmap from the bootloader memory map. Call once, after
/// `init` (the bitmap is reached through the physical-memory mapping) and
/// before anything allocates a frame.
pub fn init_frame_allocator(memory_map: &'static [bootloader_api::info::MemoryRegion]) {
    use bootloader_api::info::MemoryRegionKind;
    let offset = get_phys_mem_offset();
    UEFI_BOOT.store(memory_map.iter().any(|r| matches!(r.kind, MemoryRegionKind::UnknownUefi(_))), Ordering::Relaxed);

    // Page-aligned usable ranges.
    let mut usable = [(0u64, 0u64); MAX_USABLE_RANGES];
    let mut usable_count = 0;
    for r in memory_map.iter().filter(|r| r.kind == MemoryRegionKind::Usable) {
        let start = (r.start + 4095) & !4095;
        let end = r.end & !4095;
        if end <= start { continue; }
        // One after another is one range. UEFI firmware describes memory in
        // many small pieces: an 8 GB PC's filled the table before the 6 GB
        // above 4 GiB came up, and they were never used.
        if let Some(last) = usable[..usable_count].last_mut().filter(|l| l.1 == start) {
            last.1 = end;
            continue;
        }
        if usable_count == MAX_USABLE_RANGES {
            // Go without the smallest.
            let least = (0..MAX_USABLE_RANGES).min_by_key(|&i| usable[i].1 - usable[i].0).unwrap_or(0);
            let mut out = (start, end);
            if usable[least].1 - usable[least].0 < end - start {
                core::mem::swap(&mut usable[least], &mut out);
            }
            crate::serial_println!("[MEM] WARN: more than {} usable regions; ignoring {:#X}..{:#X}",
                MAX_USABLE_RANGES, out.0, out.1);
            continue;
        }
        usable[usable_count] = (start, end);
        usable_count += 1;
    }
    let max_phys = usable[..usable_count].iter().map(|&(_, e)| e).max().unwrap_or(0);
    MAX_PHYS.store(max_phys, Ordering::Relaxed);
    let frames = (max_phys / 4096) as usize;
    let words_len = (frames + 63) / 64;
    let bitmap_bytes = ((words_len * 8 + 4095) & !4095) as u64;

    // Put the bitmap in the first usable range above 1 MiB that fits it.
    let bitmap_phys = usable[..usable_count].iter()
        .map(|&(s, e)| (s.max(LOW_MEMORY_END), e))
        .find(|&(s, e)| e > s && e - s >= bitmap_bytes)
        .map(|(s, _)| s)
        .expect("[MEM] no usable region can hold the frame bitmap");

    let words = unsafe {
        core::slice::from_raw_parts_mut((offset + bitmap_phys).as_mut_ptr::<u64>(), words_len)
    };
    words.fill(0);

    let mut bitmap = FrameBitmap { words, frames, free: 0, hint: 0, usable, usable_count };
    for &(s, e) in &usable[..usable_count] {
        for phys in (s.max(LOW_MEMORY_END)..e).step_by(4096) {
            if phys >= bitmap_phys && phys < bitmap_phys + bitmap_bytes { continue; }
            bitmap.set_free((phys / 4096) as usize, true);
            bitmap.free += 1;
        }
    }
    bitmap.hint = (LOW_MEMORY_END / 4096 / 64) as usize;

    crate::serial_println!(
        "[MEM] Frame bitmap: {} frames tracked, {} free ({} MiB), bitmap {} KiB at {:#X}",
        frames, bitmap.free, bitmap.free / 256, bitmap_bytes / 1024, bitmap_phys
    );
    x86_64::instructions::interrupts::without_interrupts(|| *FRAMES.lock() = Some(bitmap));
    TOTAL_FRAMES.store(free_frame_count(), core::sync::atomic::Ordering::Relaxed);
}

fn with_frames<R>(f: impl FnOnce(&mut FrameBitmap) -> R) -> Option<R> {
    x86_64::instructions::interrupts::without_interrupts(|| FRAMES.lock().as_mut().map(f))
}

/// The top of RAM (one past its last byte).
static MAX_PHYS: AtomicU64 = AtomicU64::new(0);

/// Bytes of memory an address space's user half has in it (the Task
/// Manager's "memory", as Windows' working set): its user pages present
/// (2 MiB and 1 GiB pages counted whole). `cr3` is its top table. Another
/// process's tables can be in the middle of being freed: a table pointer
/// outside RAM isn't followed, so the worst that happens is a wrong count.
pub fn resident_user_bytes(cr3: u64) -> u64 {
    user_page_bytes(cr3).0
}

/// A process's user pages present, and how many of those bytes are in
/// 2 MiB or 1 GiB pages (see `resident_user_bytes`).
pub fn user_page_bytes(cr3: u64) -> (u64, u64) {
    use x86_64::structures::paging::PageTableFlags as F;
    let Some(offset) = phys_mem_offset() else { return (0, 0) };
    let top = MAX_PHYS.load(Ordering::Relaxed);
    let table = |phys: u64| -> Option<&'static PageTable> {
        let phys = phys & 0x000F_FFFF_FFFF_F000;
        if phys == 0 || phys + 4096 > top {
            return None;
        }
        Some(unsafe { &*(offset + phys).as_ptr::<PageTable>() })
    };
    let user = |f: F| f.contains(F::PRESENT | F::USER_ACCESSIBLE);
    let mut bytes = 0u64;
    let mut large = 0u64;
    let Some(l4) = table(cr3) else { return (0, 0) };
    // The user half only (the kernel's is shared by every process).
    for e4 in l4.iter().take(256).filter(|e| user(e.flags())) {
        let Some(l3) = table(e4.addr().as_u64()) else { continue };
        for e3 in l3.iter().filter(|e| user(e.flags())) {
            if e3.flags().contains(F::HUGE_PAGE) {
                bytes += 1 << 30;
                large += 1 << 30;
                continue;
            }
            let Some(l2) = table(e3.addr().as_u64()) else { continue };
            for e2 in l2.iter().filter(|e| user(e.flags())) {
                if e2.flags().contains(F::HUGE_PAGE) {
                    bytes += 2 << 20;
                    large += 2 << 20;
                    continue;
                }
                let Some(l1) = table(e2.addr().as_u64()) else { continue };
                bytes += l1.iter().filter(|e| user(e.flags())).count() as u64 * 4096;
            }
        }
    }
    (bytes, large)
}

/// Number of free frames (diagnostics).
/// Frames there were to start with (0 before the allocator is up).
/// Whether all of [start, end) is usable RAM in the boot memory map, below
/// 1 MiB included (those frames are never handed out, but the map still
/// says whether the firmware or the bootloader keeps something there).
pub fn is_usable_ram_range(start: u64, end: u64) -> bool {
    with_frames(|f| f.usable[..f.usable_count].iter().any(|&(s, e)| start >= s && end <= e)).unwrap_or(false)
}

pub fn total_frame_count() -> usize {
    TOTAL_FRAMES.load(core::sync::atomic::Ordering::Relaxed)
}

static TOTAL_FRAMES: core::sync::atomic::AtomicUsize = core::sync::atomic::AtomicUsize::new(0);

/// The end of the highest usable RAM (0 before the allocator is up).
pub fn top_of_ram() -> u64 {
    with_frames(|b| b.frames as u64 * 4096).unwrap_or(0)
}

pub fn free_frame_count() -> usize {
    with_frames(|b| b.free).unwrap_or(0)
}

/// Frames left for the kernel's heap (allocator.rs) when everyone else is told
/// there are none: a thirty-second of memory, 64 to 128 MiB, or what the heap
/// may still grow by if that's less (so with 512 MB, all it may ever have). A
/// program that runs out of memory gets an error; the kernel can't go on
/// without. Opening two windows takes 20 MiB.
pub fn left_for_heap() -> usize {
    (total_frame_count() / 32).clamp(16_384, 32_768).min(crate::mm::allocator::may_grow_by())
}

/// A frame for the kernel's heap, also of those left for it. Asked with the
/// heap's lock held, so files' pages aren't given back for it: that frees
/// heap blocks.
pub fn frame_for_heap() -> Option<PhysFrame> {
    let f = with_frames(|b| b.alloc_one()).flatten()?;
    #[cfg(feature = "autorun")]
    freed::check(f as u64);
    Some(PhysFrame::containing_address(x86_64::PhysAddr::new(f as u64 * 4096)))
}

/// Frames a program can have: those free, and those fs/file_cache.rs has
/// until someone needs them.
pub fn available_frame_count() -> usize {
    free_frame_count() + crate::fs::file_cache::kept()
}

/// `take`, and if there wasn't the memory for it, once more without the
/// `most` files' pages kept in memory (fs/file_cache.rs) used least recently.
fn or_from_files<T>(most: usize, take: impl Fn() -> Option<T>) -> Option<T> {
    take().or_else(|| crate::fs::file_cache::give_back(most).then(&take).flatten())
}

/// A frame for fs/file_cache.rs, freed on drop.
pub struct SpareFrame(PhysFrame);

impl SpareFrame {
    /// None if fewer than `leave` would be free after, or fewer than are
    /// left for the kernel's heap.
    pub fn new(leave: usize) -> Option<Self> {
        let leave = leave.max(left_for_heap());
        let f = with_frames(|b| if b.free > leave { b.alloc_one() } else { None }).flatten()?;
        #[cfg(feature = "autorun")]
        freed::check(f as u64);
        Some(Self(PhysFrame::containing_address(x86_64::PhysAddr::new(f as u64 * 4096))))
    }

    pub fn bytes(&mut self) -> &mut [u8] {
        let at = get_phys_mem_offset() + self.0.start_address().as_u64();
        unsafe { core::slice::from_raw_parts_mut(at.as_mut_ptr(), 4096) }
    }
}

impl Drop for SpareFrame {
    fn drop(&mut self) {
        deallocate_frame(self.0);
    }
}

/// Allocate one 4 KiB frame. Frames freed through `deallocate_frame` come
/// back zeroed; never-used frames hold whatever was there at boot.
pub fn allocate_frame() -> Option<PhysFrame> {
    let leave = left_for_heap();
    let take = || with_frames(|b| if b.free > leave { b.alloc_one() } else { None }).flatten();
    let f = take().or_else(|| or_from_files(256 + leave.saturating_sub(free_frame_count()), take))?;
    #[cfg(feature = "autorun")]
    freed::check(f as u64);
    Some(PhysFrame::containing_address(x86_64::PhysAddr::new(f as u64 * 4096)))
}

/// In the test rig's builds: a freed frame is zeros until it's handed out
/// again, or something wrote to memory that wasn't its own any more (a CPU
/// that still remembered the page, or a device).
#[cfg(feature = "autorun")]
mod freed {
    use core::sync::atomic::{AtomicU64, Ordering};
    /// The frames freed since the start, a bit each, up to 16 GiB.
    static FREED: [AtomicU64; 1 << 16] = [const { AtomicU64::new(0) }; 1 << 16];

    pub fn note(frame: u64) {
        if let Some(w) = FREED.get(frame as usize / 64) {
            w.fetch_or(1 << (frame % 64), Ordering::Release);
        }
    }

    pub fn check(frame: u64) {
        let Some(w) = FREED.get(frame as usize / 64) else { return };
        if w.fetch_and(!(1 << (frame % 64)), Ordering::AcqRel) & 1 << (frame % 64) == 0 {
            return;
        }
        let Some(offset) = super::phys_mem_offset() else { return };
        let words = unsafe { core::slice::from_raw_parts((offset + frame * 4096).as_ptr::<u64>(), 512) };
        if let Some(i) = words.iter().position(|&w| w != 0) {
            let n = words.iter().filter(|&&w| w != 0).count();
            crate::serial_println!("[CHECK] frame {:#x} was written to after it was freed: {} words, the first at {:#x}: {:x?}", frame * 4096, n, i * 8, &words[i..(i + 8).min(512)]);
        }
    }
}

/// Return a frame to the allocator. It is zeroed first, so one process's data
/// never reaches the next owner. Frames that aren't usable RAM (MMIO, the
/// kernel image, low memory) and double frees are refused and logged.
pub fn deallocate_frame(frame: PhysFrame<Size4KiB>) {
    let addr = frame.start_address().as_u64();
    let checked = with_frames(|b| {
        if !b.is_usable_ram(addr) { return Err("not usable RAM"); }
        if b.is_free((addr / 4096) as usize) { return Err("double free"); }
        Ok(())
    });
    match checked {
        Some(Ok(())) => {}
        Some(Err(why)) => {
            crate::serial_println!("[MEM] deallocate_frame({:#X}) refused: {}", addr, why);
            return;
        }
        None => return,
    }
    // Zero outside the lock; the frame is still marked used, so it can't be
    // handed out meanwhile.
    if let Some(offset) = phys_mem_offset() {
        unsafe { core::ptr::write_bytes((offset + addr).as_mut_ptr::<u8>(), 0, 4096); }
        #[cfg(feature = "autorun")]
        freed::note(addr / 4096);
    }
    with_frames(|b| {
        b.set_free((addr / 4096) as usize, true);
        b.free += 1;
    });
}

/// Allocate `count` physically contiguous frames, the first aligned to
/// `align_frames` frames, all below `limit`. For device DMA; prefer `DmaRegion`.
pub fn allocate_contiguous(count: usize, align_frames: usize, limit: u64) -> Option<PhysFrame> {
    if count == 0 { return None; }
    let need = count.saturating_add(left_for_heap());
    or_from_files(usize::MAX, || with_frames(|b| if b.free >= need { b.alloc_run(count, align_frames.max(1), limit) } else { None }).flatten())
        .map(|f| PhysFrame::containing_address(x86_64::PhysAddr::new(f as u64 * 4096)))
}

/// Free `count` frames starting at `start`.
pub fn deallocate_contiguous(start: PhysFrame<Size4KiB>, count: usize) {
    for i in 0..count as u64 {
        deallocate_frame(start + i);
    }
}

/// Highest address a `DmaRegion` may use: 32-bit-only devices (and AHCI HBAs
/// without S64A) can't reach above 4 GiB.
pub const DMA_LIMIT: u64 = 0x1_0000_0000;

/// Zeroed, physically contiguous memory for a device to DMA into, below
/// `DMA_LIMIT`. The CPU reaches it through the physical-memory mapping.
/// Freed on drop.
pub struct DmaRegion {
    phys:   u64,
    frames: usize,
}

impl DmaRegion {
    pub fn new(bytes: usize) -> Option<Self> {
        let frames = (bytes.max(1) + 4095) / 4096;
        let start = allocate_contiguous(frames, 1, DMA_LIMIT)?;
        let region = Self { phys: start.start_address().as_u64(), frames };
        unsafe { core::ptr::write_bytes(region.as_mut_ptr::<u8>(), 0, frames * 4096); }
        Some(region)
    }

    pub fn phys(&self) -> u64 { self.phys }

    pub fn len(&self) -> usize { self.frames * 4096 }

    pub fn as_mut_ptr<T>(&self) -> *mut T {
        (get_phys_mem_offset() + self.phys).as_mut_ptr::<T>()
    }

    /// Keep the memory for the rest of the kernel's life (drivers that never
    /// unload). Returns (physical address, CPU pointer).
    pub fn leak(self) -> (u64, *mut u8) {
        let out = (self.phys, self.as_mut_ptr::<u8>());
        core::mem::forget(self);
        out
    }
}

impl Drop for DmaRegion {
    fn drop(&mut self) {
        deallocate_contiguous(PhysFrame::containing_address(x86_64::PhysAddr::new(self.phys)), self.frames);
    }
}

// Implement the trait for the global allocator
pub struct GlobalFrameAllocator;

unsafe impl FrameAllocator<Size4KiB> for GlobalFrameAllocator {
    fn allocate_frame(&mut self) -> Option<PhysFrame> {
        allocate_frame()
    }
}
