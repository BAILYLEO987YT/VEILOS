// -----| VEILOS Windows Memory Manager Personality |-----
//
// Implements NT Virtual Memory semantics on top of the VEILOS physical frame
// allocator and page table mapper. This module answers Phase 5:
//
//   [x] VirtualAlloc, VirtualFree, VirtualProtect semantics
//   [x] Section objects + memory-mapped files
//   [x] Shared memory regions between processes
//   [x] Guard pages, copy-on-write, and page protections matching NT
//
// Design
// ------
//   Each Process owns a VadSpace (Virtual Address Descriptor space) — a
//   sorted list of VadEntry records that together describe the entire used
//   virtual address range of the process. This mirrors the NT VAD tree but
//   uses a flat Vec sorted by base address; a proper AVL tree can be
//   substituted later without changing the public API.
//
//   The NT alloc/free/protect lifecycle maps to physical paging like this:
//
//     VirtualAlloc(MEM_RESERVE)   — inserts a RESERVED VAD, no physical frames
//     VirtualAlloc(MEM_COMMIT)    — maps physical frames for the committed region
//     VirtualFree(MEM_DECOMMIT)   — unmaps physical frames, VAD stays RESERVED
//     VirtualFree(MEM_RELEASE)    — removes the VAD entirely
//     VirtualProtect              — flips page-table flags on committed pages
//
//   Guard Pages
//     PAGE_GUARD causes the first access to that page to raise
//     STATUS_GUARD_PAGE_VIOLATION. The kernel then strips the guard flag so
//     subsequent accesses succeed. Used by the Win32 thread stack for growth.
//
//   Copy-on-Write
//     Shared pages from section objects are mapped read-only. On a write fault
//     the kernel allocates a fresh private frame, copies the shared content,
//     and re-maps the page as writable. The original shared frame is unaffected.
//
//   Section Mapping
//     NtMapViewOfSection maps a range from a SectionObject's backing buffer
//     into the caller's address space. All co-mapped views share the same
//     backing bytes (the SectionObject's internal Vec) via CoW-on-write.

#![allow(dead_code)]

use alloc::vec::Vec;
use alloc::sync::Arc;
use x86_64::{
    VirtAddr,
    structures::paging::{Page, PageTableFlags, PhysFrame, Size4KiB, Mapper},
};
use crate::mm::memory::{self, GlobalFrameAllocator};
use crate::nt::objects::{
    SectionObject,
    STATUS_SUCCESS, STATUS_INVALID_PARAMETER, STATUS_NO_MEMORY,
    STATUS_ACCESS_DENIED, STATUS_INVALID_HANDLE,
    PAGE_READONLY, PAGE_READWRITE, PAGE_EXECUTE, PAGE_EXECUTE_RW,
};
use crate::println;

// =====================================================================
// -----| NT Page Protection Constants |-----
// =====================================================================

pub const PAGE_NOACCESS:          u32 = 0x01;
// PAGE_READONLY / PAGE_READWRITE / PAGE_EXECUTE / PAGE_EXECUTE_RW come from nt_objects
pub const PAGE_EXECUTE_READ:      u32 = 0x20;
pub const PAGE_EXECUTE_WRITECOPY: u32 = 0x80;
pub const PAGE_GUARD:             u32 = 0x100;  // Modifier: first-access trap
pub const PAGE_NOCACHE:           u32 = 0x200;  // Modifier: disable cache
pub const PAGE_WRITECOMBINE:      u32 = 0x400;  // Modifier: write-combining
pub const PAGE_WRITECOPY:         u32 = 0x08;   // CoW on write

// =====================================================================
// -----| NT VirtualAlloc / VirtualFree Type Flags |-----
// =====================================================================

pub const MEM_COMMIT:      u32 = 0x00001000;
pub const MEM_RESERVE:     u32 = 0x00002000;
pub const MEM_DECOMMIT:    u32 = 0x00004000;
pub const MEM_RELEASE:     u32 = 0x00008000;
pub const MEM_RESET:       u32 = 0x00080000;
pub const MEM_TOP_DOWN:    u32 = 0x00100000;

// =====================================================================
// -----| MEMORY_BASIC_INFORMATION |-----
// =====================================================================

#[derive(Debug, Clone, Copy)]
pub struct MemoryBasicInformation {
    pub base_address:        u64,
    pub allocation_base:     u64,
    pub allocation_protect:  u32,
    pub region_size:         usize,
    pub state:               u32,  // MEM_COMMIT | MEM_RESERVE | MEM_FREE
    pub protect:             u32,
    pub region_type:         u32,  // MEM_PRIVATE | MEM_MAPPED | MEM_IMAGE
}

pub const MEM_PRIVATE: u32 = 0x00020000;
pub const MEM_MAPPED:  u32 = 0x00040000;
pub const MEM_IMAGE:   u32 = 0x01000000;
pub const MEM_FREE:    u32 = 0x00010000;

// =====================================================================
// -----| VAD (Virtual Address Descriptor) Entry |-----
// =====================================================================

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VadState {
    /// Pages are reserved in the VAD but no physical frames are mapped.
    Reserved,
    /// Physical frames are mapped and the pages are accessible.
    Committed,
    /// Partially committed — tracks page-granularity commit state.
    /// For simplicity we treat this like Committed (whole region mapped).
    Partial,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VadType {
    Private,  // Anonymous private allocation
    Mapped,   // Mapped from a SectionObject (shared memory / file)
    Image,    // PE image mapped by the loader
}

#[derive(Clone)]
pub struct VadEntry {
    /// Base virtual address (always page-aligned, 4 KiB granularity).
    pub base: u64,
    /// Region size in bytes (always a multiple of 4 KiB).
    pub size: usize,
    /// Commit state.
    pub state: VadState,
    /// Allocation type.
    pub vad_type: VadType,
    /// Page protection (PAGE_* flags, may include PAGE_GUARD modifier).
    pub protect: u32,
    /// Original protection at VirtualAlloc time.
    pub alloc_protect: u32,
    /// For Mapped regions: the backing section object.
    pub section: Option<Arc<SectionObject>>,
    /// Offset into the section object's backing buffer.
    pub section_offset: u64,
}

impl VadEntry {
    pub fn end(&self) -> u64 { self.base + self.size as u64 }

    pub fn contains(&self, addr: u64) -> bool {
        addr >= self.base && addr < self.end()
    }

    pub fn overlaps(&self, other_base: u64, other_size: usize) -> bool {
        self.base < other_base + other_size as u64 && self.end() > other_base
    }

    pub fn has_guard(&self) -> bool { self.protect & PAGE_GUARD != 0 }
    pub fn is_cow(&self)   -> bool { self.protect & PAGE_WRITECOPY != 0 }
    pub fn is_writable(&self) -> bool {
        matches!(self.protect & 0xFF, PAGE_READWRITE | PAGE_EXECUTE_RW | PAGE_WRITECOPY)
    }
}

// =====================================================================
// -----| Changes other CPUs haven't seen yet |-----
// =====================================================================
//
// A process's threads run on several CPUs (nt/process.rs start_thread), and
// each CPU caches translations in its own TLB: the invlpg that follows a
// page-table change only reaches the CPU that made it. Until the others have
// flushed (smp::tlb_shootdown), a page that was unmapped is still readable
// and writable there, and a permission taken away still holds there. So a
// frame unmapped from a live address space is freed only after the
// shootdown, or another CPU could write into it once it belongs to someone
// else.

/// What a change to a user address space leaves for `finish`: the range
/// other CPUs must flush, the frames that come free once they have, and the
/// sections whose views were taken away (the last reference to a section
/// frees its pages, `SectionObject::drop`).
///
/// `finish` waits for the other CPUs, so it is called holding no spinlock
/// another CPU could be spinning on with interrupts off (see
/// `smp::tlb_shootdown`). In particular not a VAD lock or nt_demand's: a
/// thread of the process that faults on another CPU takes those in its page
/// fault handler, with interrupts off. Dropped without `finish`, its frames
/// are never freed (leaked, never reused while still reachable).
#[must_use = "other CPUs are flushed, and the frames freed, only by `finish`"]
pub struct StaleTlb {
    start: u64,
    end: u64,
    frames: Vec<PhysFrame>,
    sections: Vec<Arc<SectionObject>>,
}

impl StaleTlb {
    pub const fn new() -> Self {
        Self { start: u64::MAX, end: 0, frames: Vec::new(), sections: Vec::new() }
    }

    /// The translations of `start .. end` changed.
    pub fn range(&mut self, start: u64, end: u64) {
        if start < end {
            self.start = self.start.min(start);
            self.end = self.end.max(end);
        }
    }

    /// The page at `addr` was unmapped; `frame` (if it's the page's own, to
    /// free) comes free once the other CPUs have forgotten it.
    pub fn page(&mut self, addr: u64, frame: Option<PhysFrame>) {
        self.range(addr, addr + 0x1000);
        self.frames.extend(frame);
    }

    /// Keep `section` until the other CPUs have forgotten its pages.
    pub fn keep(&mut self, section: Arc<SectionObject>) {
        self.sections.push(section);
    }

    /// Have every CPU forget the changed translations of the address space
    /// at `cr3`, then free the frames. Holding no spinlock (see above).
    pub fn finish(self, cr3: u64) {
        if self.start < self.end {
            crate::arch::smp::tlb_shootdown(cr3, self.start, self.end);
        }
        self.free();
    }

    /// Free the frames without a shootdown: only where no other CPU can have
    /// the pages in its TLB. Either no thread was ever told their address (an
    /// allocation undone before it returned), or no thread of the process is
    /// left (its teardown, after the last one is out: a CPU that ran one
    /// loaded another CR3 since, which flushed its pages, as there are no
    /// PCIDs and user pages aren't global). This CPU flushed them as they
    /// were unmapped.
    pub fn finish_local(self) {
        self.free();
    }

    fn free(self) {
        for f in self.frames {
            memory::deallocate_frame(f);
        }
        drop(self.sections);
    }
}

/// Unmap `page` from the active tables and return its frame, flushing this
/// CPU's TLB (other CPUs: `StaleTlb`). A PAGE_NOACCESS page counts: its
/// entry keeps the frame with PRESENT clear, which the x86_64 crate's
/// `unmap` turns down as "not mapped" (it would stay in the page table, its
/// frame lost). None if nothing is mapped there.
pub(crate) fn take_page(mapper: &mut impl Mapper<Size4KiB>, page: Page<Size4KiB>) -> Option<PhysFrame> {
    // A used entry, present or not.
    let frame = mapper.translate_page(page).ok()?;
    match mapper.unmap(page) {
        Ok((f, flush)) => {
            flush.flush();
            Some(f)
        }
        Err(_) => {
            // Not present: give it PRESENT for `unmap`'s sake, kernel-only
            // and read-only, so no program can use it in between.
            let kernel_ro = PageTableFlags::PRESENT | PageTableFlags::NO_EXECUTE;
            unsafe { mapper.update_flags(page, kernel_ro).ok()?.ignore() };
            let (f, flush) = mapper.unmap(page).ok()?;
            flush.flush();
            debug_assert_eq!(f, frame);
            Some(f)
        }
    }
}

/// Bytes in a 2 MiB page (perf.memory: `VadSpace::alloc_private_large`).
const LARGE: u64 = memory::LARGE_PAGE;

/// Unmap whatever is mapped in `base .. base + size` (active tables) into
/// `stale`: 4 KiB pages one by one, a 2 MiB page whole when it lies inside
/// the range. One only partly inside is split first; callers that can fail
/// split the range's edges beforehand (`split_edges`), so this happens only
/// where they couldn't, and if no frame is free for the split, that page
/// stays mapped (said in the log) rather than freed in part.
fn take_range(base: u64, size: u64, stale: &mut StaleTlb) {
    let mut mapper = unsafe { memory::get_mapper() };
    let end = base + size;
    let mut p = base;
    while p < end {
        if let Some((start, _)) = memory::large_page_at(p) {
            if start >= base && start + LARGE <= end {
                if let Some(phys) = memory::unmap_large(start) {
                    stale.range(start, start + LARGE);
                    for i in 0..LARGE / 0x1000 {
                        stale.frames.push(PhysFrame::containing_address(x86_64::PhysAddr::new(phys + i * 0x1000)));
                    }
                }
                p = start + LARGE;
                continue;
            }
            if memory::split_large(p).is_err() {
                crate::serial_println!("[VAD] no frame to split the 2 MiB page at {:#x}: it stays mapped", start);
                p = start + LARGE;
                continue;
            }
        }
        let page = Page::<Size4KiB>::containing_address(VirtAddr::new(p));
        if let Some(frame) = take_page(&mut mapper, page) {
            stale.page(p, Some(frame));
        }
        p += 0x1000;
    }
}

/// Split the 2 MiB pages that lie only partly inside `base .. end`, so a
/// change to the range can go page by page: STATUS_NO_MEMORY if no frame
/// was free for a page table (what was split stays split, which changes
/// nothing a program sees).
fn split_edges(base: u64, end: u64) -> Result<(), u64> {
    for at in [base, end.saturating_sub(0x1000)] {
        if let Some((start, _)) = memory::large_page_at(at) {
            if start < base || start + LARGE > end {
                memory::split_large(at).map_err(|_| STATUS_NO_MEMORY)?;
            }
        }
    }
    Ok(())
}

/// Split what a change of `base .. end` to `flags` needs split before it
/// starts, so the change itself can't fail half-way: the 2 MiB pages at the
/// edges, and, for flags without PRESENT (PAGE_NOACCESS), every one in the
/// range, since a 2 MiB entry is never left not present
/// (`memory::protect_large`). STATUS_NO_MEMORY if no frame was free for a
/// page table; nothing a program sees has changed then.
fn split_for(base: u64, end: u64, flags: PageTableFlags) -> Result<(), u64> {
    split_edges(base, end)?;
    if !flags.contains(PageTableFlags::PRESENT) {
        let mut p = base;
        while p < end {
            match memory::large_page_at(p) {
                Some((start, _)) => {
                    memory::split_large(p).map_err(|_| STATUS_NO_MEMORY)?;
                    p = start + LARGE;
                }
                None => p += 0x1000,
            }
        }
    }
    Ok(())
}

/// Give the mapped pages of `base .. base + size` (active tables) `flags`;
/// a 2 MiB page whole. The caller has split what needs it (`split_for`).
/// Each page changed goes into `stale`, if given.
fn protect_range(base: u64, size: u64, flags: PageTableFlags, mut stale: Option<&mut StaleTlb>) {
    let mut mapper = unsafe { memory::get_mapper() };
    let end = base + size;
    let mut p = base;
    while p < end {
        if let Some((start, _)) = memory::large_page_at(p) {
            if memory::protect_large(start, flags) {
                if let Some(s) = stale.as_deref_mut() {
                    s.range(start, start + LARGE);
                }
            }
            p = start + LARGE;
            continue;
        }
        let page = Page::<Size4KiB>::containing_address(VirtAddr::new(p));
        // The flags are rewritten in place, frame kept. Fails only where
        // nothing is mapped (a page never committed), which stays so.
        if let Ok(flush) = unsafe { mapper.update_flags(page, flags) } {
            flush.flush();
            if let Some(s) = stale.as_deref_mut() {
                s.page(p, None);
            }
        }
        p += 0x1000;
    }
}

// =====================================================================
// -----| VadSpace — the process's virtual address book |-----
// =====================================================================

pub struct VadSpace {
    /// All VAD entries, sorted ascending by base address.
    entries: Vec<VadEntry>,
    /// The next address the bump allocator will try (grows upward).
    next_alloc: u64,
    /// Where it began (USER_SPACE_START, or above it in Security Mode).
    start: u64,
    /// Ranges [start, end) the program sealed (veil_mem_seal, sec.seal):
    /// their protection can't change and they can't be freed or unmapped
    /// until it ends, in either mode.
    sealed: Vec<(u64, u64)>,
    /// Ranges of secret memory (VEIL_MEM_SECRET, sec.secret): no other
    /// program reads or writes them (nt/process.rs, nt/section.rs), logs
    /// leave them out, and a switch to Security Mode wipes them
    /// (native/grants.rs).
    secret: Vec<(u64, u64)>,
}

/// `[a, b)` meets one of `list`'s ranges.
fn meets(list: &[(u64, u64)], a: u64, b: u64) -> bool {
    list.iter().any(|&(s, e)| a < e && b > s)
}

// Starts at 4 GiB: the low 4 GiB holds the kernel image (GiB 0) and
// identity-mapped MMIO (GiB 3), which every address space shares (see
// address_space). KUSER_SHARED_DATA (0x7FFE0000) is mapped by the loader.
const USER_SPACE_START: u64 = 0x0001_0000_0000;
const GRANULARITY: u64 = 0x1_0000;
const USER_SPACE_END:   u64 = 0x0000_7FFF_FFFF_F000; // Top of user address space

impl VadSpace {
    pub fn new() -> Self {
        Self { entries: Vec::new(), next_alloc: USER_SPACE_START, start: USER_SPACE_START, sealed: Vec::new(), secret: Vec::new() }
    }

    // ----- Sealed and secret memory (NATIVE_ABI_DESIGN.md §10) -----

    /// Some page of `[base, base + size)` is sealed.
    pub fn is_sealed(&self, base: u64, size: u64) -> bool {
        meets(&self.sealed, base, base.saturating_add(size))
    }

    /// Seal `[base, base + size)` (page-aligned, inside one committed
    /// private allocation or image, every page mapped and none writable
    /// and executable). In the active tables.
    pub fn seal(&mut self, base: u64, size: u64) -> Result<(), u64> {
        use x86_64::structures::paging::mapper::TranslateResult;
        use x86_64::structures::paging::Translate;
        if size == 0 || base & 0xFFF != 0 {
            return Err(STATUS_INVALID_PARAMETER);
        }
        let end = base.checked_add(align_up_u64(size, 0x1000)).ok_or(STATUS_INVALID_PARAMETER)?;
        if !self.can_seal(base, end) {
            return Err(STATUS_INVALID_PARAMETER);
        }
        let mapper = unsafe { memory::get_mapper() };
        let mut page = base;
        while page < end {
            match mapper.translate(VirtAddr::new(page)) {
                TranslateResult::Mapped { flags, .. } => {
                    if flags.contains(PageTableFlags::WRITABLE) && !flags.contains(PageTableFlags::NO_EXECUTE) {
                        return Err(STATUS_ACCESS_DENIED);
                    }
                }
                _ => return Err(STATUS_INVALID_PARAMETER),
            }
            page += 0x1000;
        }
        self.sealed.push((base, end));
        Ok(())
    }

    /// `[base, end)` lies inside one committed private allocation or image:
    /// what `seal` accepts.
    pub fn can_seal(&self, base: u64, end: u64) -> bool {
        self.entries.iter().any(|e| {
            matches!(e.vad_type, VadType::Private | VadType::Image) && e.state == VadState::Committed && e.base <= base && end <= e.end()
        })
    }

    /// The region holding `addr` has a sealed page (it can't be unmapped).
    pub fn sealed_region_at(&self, addr: u64) -> bool {
        self.find(addr).is_some_and(|e| meets(&self.sealed, e.base, e.end()))
    }

    /// Note `[base, base + size)` (a private allocation just made) as secret.
    pub fn mark_secret(&mut self, base: u64, size: u64) {
        self.secret.push((base, base + align_up_u64(size, 0x1000)));
    }

    /// Some byte of `[addr, addr + len)` is secret.
    pub fn is_secret(&self, addr: u64, len: u64) -> bool {
        meets(&self.secret, addr, addr.saturating_add(len.max(1)))
    }

    /// The program has secret memory at all.
    pub fn has_secret(&self) -> bool {
        !self.secret.is_empty()
    }

    /// Its secret ranges.
    pub fn secret_ranges(&self) -> Vec<(u64, u64)> {
        self.secret.clone()
    }

    /// `[a, b)` was freed: none of it is secret any more.
    fn forget_secret(&mut self, a: u64, b: u64) {
        let mut kept = Vec::new();
        for &(s, e) in &self.secret {
            if b <= s || a >= e {
                kept.push((s, e));
            } else {
                if s < a { kept.push((s, a)); }
                if e > b { kept.push((b, e)); }
            }
        }
        self.secret = kept;
    }

    /// Where bottom-up allocations (heaps, VirtualAlloc with no address)
    /// begin: the lowest user address plus `offset` (aslr.rs). Set once,
    /// when the process is built.
    pub fn set_bottom_up(&mut self, offset: u64) {
        self.start = USER_SPACE_START + align_up_u64(offset, GRANULARITY);
        self.next_alloc = self.next_alloc.max(self.start);
    }

    /// That offset, for a child to take (aslr.rs).
    pub fn bottom_up_offset(&self) -> u64 {
        self.start - USER_SPACE_START
    }

    // ----- Lookup -----

    pub fn find(&self, addr: u64) -> Option<&VadEntry> {
        self.entries.iter().find(|e| e.contains(addr))
    }

    pub fn find_mut(&mut self, addr: u64) -> Option<&mut VadEntry> {
        self.entries.iter_mut().find(|e| e.contains(addr))
    }

    pub fn is_free(&self, base: u64, size: usize) -> bool {
        !self.entries.iter().any(|e| e.overlaps(base, size))
    }

    /// Record an image or loader region mapped outside the VAD (modules.rs)
    /// so VirtualAlloc never hands it out.
    pub fn record_image(&mut self, base: u64, size: usize) {
        self.entries.push(VadEntry {
            base, size: align_up(size, 0x1000), state: VadState::Committed,
            vad_type: VadType::Image,
            protect: PAGE_EXECUTE_READ, alloc_protect: PAGE_EXECUTE_READ,
            section: None, section_offset: 0,
        });
        self.entries.sort_by_key(|e| e.base);
    }

    /// A free stretch for a file view (nt/demand.rs), kept out of VirtualAlloc's way.
    pub fn reserve_view(&mut self, size: usize) -> Option<u64> {
        let size = align_up(size, 0x1000);
        let base = self.find_free_region(0, size)?;
        self.record_image(base, size);
        Some(base)
    }

    /// Every range in use, as (start, end).
    pub fn ranges(&self) -> Vec<(u64, u64)> {
        self.entries.iter().map(|e| (e.base, e.end())).collect()
    }

    /// Forget the region at `base`, whose pages are already gone.
    pub fn forget(&mut self, base: u64) {
        self.entries.retain(|e| e.base != base);
    }

    // ----- Address selection -----

    /// Find a free region of at least `size` bytes.
    /// Honours a hint if supplied; otherwise bump-allocates from `next_alloc`.
    fn find_free_region(&mut self, hint: u64, size: usize) -> Option<u64> {
        let size_aligned = align_up(size, 0x1000);

        // Try the hint first (must be page-aligned and free).
        let hint_aligned = align_down(hint, 0x1000);
        if hint_aligned >= USER_SPACE_START
            && hint_aligned + size_aligned as u64 <= USER_SPACE_END
            && self.is_free(hint_aligned, size_aligned)
            && crate::mm::address_space::past_kernel_slot(hint_aligned, size_aligned as u64).is_none()
        {
            return Some(hint_aligned);
        }

        // Fall back to bump allocator, scanning past any conflicts. Regions
        // start on Windows' 64 KiB allocation granularity, which programs
        // rely on (memmap2 rounds a view's address down to it to unmap).
        let mut candidate = align_up_u64(self.next_alloc, GRANULARITY);
        loop {
            if candidate + size_aligned as u64 > USER_SPACE_END { return None; }
            if let Some(next) = crate::mm::address_space::past_kernel_slot(candidate, size_aligned as u64) {
                candidate = next;
                continue;
            }
            if self.is_free(candidate, size_aligned) {
                self.next_alloc = candidate + size_aligned as u64;
                return Some(candidate);
            }
            // Step over the conflicting entry.
            if let Some(blocker) = self.entries.iter().find(|e| e.overlaps(candidate, size_aligned)) {
                candidate = align_up_u64(blocker.end(), GRANULARITY);
            } else {
                candidate += GRANULARITY;
            }
        }
    }

    /// A free stretch of `size` bytes inside [low, high), starting on a multiple
    /// of `align` (MEM_ADDRESS_REQUIREMENTS). 0s mean no limit and the 64 KiB
    /// granularity. With no lower limit the search starts above the loader's
    /// regions, which grow as DLLs load.
    pub fn find_free_within(&self, low: u64, high: u64, align: u64, size: usize, top_down: bool) -> Option<u64> {
        const ABOVE_LOADER: u64 = 0x7_0000_0000;
        let size = align_up(size, 0x1000) as u64;
        let align = align.max(GRANULARITY);
        if !align.is_power_of_two() {
            return None;
        }
        let lowest = if low == 0 { ABOVE_LOADER } else { low.max(USER_SPACE_START) };
        // HighestEndingAddress is inclusive.
        let limit = if high == 0 { USER_SPACE_END } else { high.saturating_add(1).min(USER_SPACE_END) };
        if limit < size {
            return None;
        }
        let kernel = |base: u64| crate::mm::address_space::past_kernel_slot(base, size).is_some();
        let mut at = if top_down { (limit - size) & !(align - 1) } else { align_up_u64(lowest, align) };
        loop {
            if at < lowest || at + size > limit {
                return None;
            }
            if self.is_free(at, size as usize) && !kernel(at) {
                return Some(at);
            }
            let blockers = self.entries.iter().filter(|e| e.overlaps(at, size as usize));
            if top_down {
                let next = blockers.map(|e| e.base).min().unwrap_or(at).saturating_sub(size) & !(align - 1);
                at = if next < at { next } else { at.checked_sub(align.max(0x4000_0000))? };
            } else {
                let next = align_up_u64(blockers.map(|e| e.end()).max().unwrap_or(at), align);
                at = if next > at { next } else { at + align.max(0x4000_0000) };
            }
        }
    }

    // ----- VirtualAlloc -----

    pub fn virtual_alloc(
        &mut self,
        addr_hint: u64,
        size: usize,
        alloc_type: u32,
        protect: u32,
    ) -> Result<u64, u64> {
        if size == 0 { return Err(STATUS_INVALID_PARAMETER); }
        // MEM_RESET / MEM_RESET_UNDO: the contents may be dropped, or are
        // wanted again. Nothing is ever swapped, so keeping them does for both.
        const MEM_RESET_UNDO: u32 = 0x0100_0000;
        if alloc_type & (MEM_RESET | MEM_RESET_UNDO) != 0 {
            return Ok(addr_hint);
        }
        let size = align_up(size, 0x1000);

        // ---- MEM_RESERVE (or MEM_COMMIT with no address: Windows reserves
        // and commits wherever there's room) ----
        if alloc_type & MEM_RESERVE != 0 || (alloc_type & MEM_COMMIT != 0 && addr_hint == 0) {
            let base = self.find_free_region(addr_hint, size)
                .ok_or(STATUS_NO_MEMORY)?;

            self.entries.push(VadEntry {
                base, size, state: VadState::Reserved,
                vad_type: VadType::Private,
                protect, alloc_protect: protect,
                section: None, section_offset: 0,
            });
            self.entries.sort_by_key(|e| e.base);

            // If MEM_COMMIT is also set, commit immediately.
            if alloc_type & MEM_COMMIT != 0 {
                self.commit_range(base, size, protect)?;
            }
            return Ok(base);
        }

        // ---- MEM_COMMIT only (must target an existing RESERVED range) ----
        if alloc_type & MEM_COMMIT != 0 {
            let addr = align_down(addr_hint, 0x1000);

            // If the address is completely free, auto-reserve + commit (Win32 behaviour).
            if self.is_free(addr, size) {
                let vad = VadEntry {
                    base: addr, size, state: VadState::Reserved,
                    vad_type: VadType::Private,
                    protect, alloc_protect: protect,
                    section: None, section_offset: 0,
                };
                self.entries.push(vad);
                self.entries.sort_by_key(|e| e.base);
            }

            self.commit_range(addr, size, protect)?;
            return Ok(addr);
        }

        Err(STATUS_INVALID_PARAMETER)
    }

    // ----- Native apps' memory (native/process.rs) -----
    //
    // Only private allocations, by the address they were given, so a native
    // app can't free or re-protect what the loader mapped (its image, stack,
    // TEB): those pages belong to the loader's list and would be freed twice.
    // The page flags come from the caller, who sets NX itself
    // (`nt_protect_to_page_flags` leaves every protection executable).

    /// Reserve and commit `size` bytes anywhere, mapped with `flags`; the VAD
    /// records `protect` (a PAGE_* value) for queries. Nothing is left behind
    /// if it fails.
    pub fn alloc_private(&mut self, size: usize, protect: u32, flags: PageTableFlags) -> Result<u64, u64> {
        if size == 0 { return Err(STATUS_INVALID_PARAMETER); }
        let size = align_up(size, 0x1000);
        let base = self.find_free_region(0, size).ok_or(STATUS_NO_MEMORY)?;
        self.entries.push(VadEntry {
            base, size, state: VadState::Reserved,
            vad_type: VadType::Private,
            protect, alloc_protect: protect,
            section: None, section_offset: 0,
        });
        self.entries.sort_by_key(|e| e.base);
        if let Err(e) = self.commit_range_flags(base, size, protect, flags) {
            // Out of frames part-way: give back what was mapped, and the range.
            // Its address was never returned, so no other thread has used it.
            self.decommit_range(base, size).finish_local();
            self.entries.retain(|e| e.base != base);
            return Err(e);
        }
        Ok(base)
    }

    /// `alloc_private`, with 2 MiB pages (perf.memory): the allocation starts
    /// on a 2 MiB boundary, and each whole 2 MiB of it is one 2 MiB page
    /// where an aligned run of 512 free frames is there to be had, 4 KiB
    /// pages where not (and for what is left past the last whole 2 MiB).
    /// The base and how many of its bytes are in 2 MiB pages.
    ///
    /// A page table left empty in the range by memory freed before is taken
    /// out for a 2 MiB page, into `stale`: the caller frees it with
    /// `stale.finish`, with this VAD's lock released, whatever the result.
    pub fn alloc_private_large(&mut self, size: usize, protect: u32, flags: PageTableFlags, stale: &mut StaleTlb) -> Result<(u64, u64), u64> {
        if size == 0 { return Err(STATUS_INVALID_PARAMETER); }
        let size = align_up(size, 0x1000);
        if (size as u64) < LARGE {
            return self.alloc_private(size, protect, flags).map(|b| (b, 0));
        }
        let base = self.find_free_within(0, 0, LARGE, size, false).ok_or(STATUS_NO_MEMORY)?;
        self.entries.push(VadEntry {
            base, size, state: VadState::Reserved,
            vad_type: VadType::Private,
            protect, alloc_protect: protect,
            section: None, section_offset: 0,
        });
        self.entries.sort_by_key(|e| e.base);
        let offset = memory::get_phys_mem_offset().as_u64();
        let whole = size as u64 / LARGE;
        let mut large = 0u64;
        let mut result = Ok(());
        for i in 0..whole {
            let at = base + i * LARGE;
            let made = memory::allocate_large_frames().and_then(|phys| {
                // Frames never used since boot hold what was there then.
                unsafe { core::ptr::write_bytes((offset + phys) as *mut u8, 0, LARGE as usize) };
                if let Some(table) = memory::take_empty_table(at) {
                    stale.range(at, at + LARGE);
                    stale.frames.push(table);
                }
                match memory::map_large(at, phys, flags) {
                    Ok(()) => Some(()),
                    Err(_) => {
                        let run = PhysFrame::containing_address(x86_64::PhysAddr::new(phys));
                        memory::deallocate_contiguous(run, (LARGE / 0x1000) as usize);
                        None
                    }
                }
            });
            if made.is_some() {
                large += LARGE;
            } else if let Err(e) = self.commit_range_flags(at, LARGE as usize, protect, flags) {
                result = Err(e);
                break;
            }
        }
        let tail = size as u64 - whole * LARGE;
        if result.is_ok() && tail != 0 {
            result = self.commit_range_flags(base + whole * LARGE, tail as usize, protect, flags);
        }
        if let Err(e) = result {
            // Out of frames part-way: give back what was mapped, and the
            // range. Its address was never returned, so no other thread has
            // used it.
            self.decommit_range(base, size).finish_local();
            self.entries.retain(|e| e.base != base);
            return Err(e);
        }
        if let Some(vad) = self.find_mut(base) {
            vad.state = VadState::Committed;
            vad.protect = protect;
        }
        Ok((base, large))
    }

    /// Unmap the private allocation that starts at `base` and forget it,
    /// returning its size and its frames, which are NOT freed yet: other
    /// CPUs may still have the pages in their TLBs. The caller frees them
    /// (memory::deallocate_frame) after a TLB shootdown, with this VAD's
    /// lock released (smp::tlb_shootdown can't wait holding it).
    pub fn free_private(&mut self, base: u64) -> Result<(usize, Vec<PhysFrame>), u64> {
        let idx = self.entries.iter()
            .position(|e| e.base == base && e.vad_type == VadType::Private)
            .ok_or(STATUS_INVALID_PARAMETER)?;
        if meets(&self.sealed, base, self.entries[idx].end()) {
            return Err(STATUS_ACCESS_DENIED);
        }
        let vad = self.entries.remove(idx);
        self.forget_secret(vad.base, vad.end());
        let mut stale = StaleTlb::new();
        take_range(vad.base, vad.size as u64, &mut stale);
        Ok((vad.size, stale.frames))
    }

    /// Map the pages of `addr .. addr + size` with `flags` (`protect` as a
    /// PAGE_* value). The range must lie inside one committed private
    /// allocation. The allocation's recorded protection becomes `protect`
    /// when the whole of it changes.
    pub fn protect_private(&mut self, addr: u64, size: usize, protect: u32, flags: PageTableFlags) -> Result<(), u64> {
        if size == 0 || addr & 0xFFF != 0 { return Err(STATUS_INVALID_PARAMETER); }
        let size = align_up(size, 0x1000);
        let end = addr.checked_add(size as u64).ok_or(STATUS_INVALID_PARAMETER)?;
        if meets(&self.sealed, addr, end) {
            return Err(STATUS_ACCESS_DENIED);
        }
        let vad = self.entries.iter_mut()
            .find(|e| e.vad_type == VadType::Private && e.base <= addr && end <= e.end())
            .ok_or(STATUS_INVALID_PARAMETER)?;
        if vad.state != VadState::Committed { return Err(STATUS_INVALID_PARAMETER); }
        let whole = vad.base == addr && vad.size == size;
        // Committed private memory is always mapped (commit_range_flags,
        // alloc_private_large); a 2 MiB page only partly changed is split.
        split_for(addr, end, flags)?;
        if let Some(vad) = self.find_mut(addr).filter(|_| whole) {
            vad.protect = protect;
        }
        protect_range(addr, size as u64, flags, None);
        Ok(())
    }

    /// Every committed private page that is writable and executable loses
    /// write access (it stays executable): what a native app keeps of
    /// Performance Mode's writable code when it is switched to Security
    /// Mode (native::mode). In the active tables: the caller switches to the
    /// process's address space and flushes the other CPUs' TLBs. The ranges
    /// changed, page by page merged into runs.
    pub fn revoke_writable_code(&mut self) -> Vec<(u64, u64)> {
        use x86_64::structures::paging::mapper::TranslateResult;
        use x86_64::structures::paging::Translate;
        const PAGE_EXECUTE_READ: u32 = 0x20;
        const PAGE_EXECUTE_READWRITE: u32 = 0x40;
        let mapper = unsafe { memory::get_mapper() };
        let mut changed: Vec<(u64, u64)> = Vec::new();
        for vad in self.entries.iter_mut() {
            if vad.vad_type != VadType::Private || vad.state != VadState::Committed {
                continue;
            }
            let mut addr = vad.base;
            while addr < vad.end() {
                // A 2 MiB page (perf.memory) loses write access whole.
                if let Some((start, flags)) = memory::large_page_at(addr) {
                    if flags.contains(PageTableFlags::WRITABLE) && !flags.contains(PageTableFlags::NO_EXECUTE) {
                        memory::protect_large(start, flags - PageTableFlags::WRITABLE - PageTableFlags::HUGE_PAGE);
                        match changed.last_mut() {
                            Some(last) if last.1 == start => last.1 = start + LARGE,
                            _ => changed.push((start, start + LARGE)),
                        }
                    }
                    addr = start + LARGE;
                    continue;
                }
                let at = addr;
                addr += 0x1000;
                let page = Page::<Size4KiB>::containing_address(VirtAddr::new(at));
                let flags = match mapper.translate(VirtAddr::new(at)) {
                    TranslateResult::Mapped { flags, .. } => flags,
                    _ => continue,
                };
                if !flags.contains(PageTableFlags::WRITABLE) || flags.contains(PageTableFlags::NO_EXECUTE) {
                    continue;
                }
                let mut m = unsafe { memory::get_mapper() };
                unsafe {
                    if let Ok(flush) = m.update_flags(page, flags - PageTableFlags::WRITABLE) {
                        flush.flush();
                    }
                }
                match changed.last_mut() {
                    Some(last) if last.1 == at => last.1 = at + 0x1000,
                    _ => changed.push((at, at + 0x1000)),
                }
            }
            if vad.protect & 0xFF == PAGE_EXECUTE_READWRITE {
                vad.protect = (vad.protect & !0xFF) | PAGE_EXECUTE_READ;
            }
        }
        changed
    }

    // ----- Commit (map physical frames) -----

    fn commit_range(&mut self, base: u64, size: usize, protect: u32) -> Result<(), u64> {
        self.commit_range_flags(base, size, protect, nt_protect_to_page_flags(protect))
    }

    fn commit_range_flags(&mut self, base: u64, size: usize, protect: u32, flags: PageTableFlags) -> Result<(), u64> {
        use x86_64::structures::paging::Translate;
        let mut mapper = unsafe { memory::get_mapper() };
        let num_pages = size / 0x1000;
        let phys_offset = memory::get_phys_mem_offset().as_u64();

        for i in 0..num_pages {
            let vaddr = VirtAddr::new(base + (i as u64 * 0x1000));
            // Already committed: leave its contents alone.
            if mapper.translate_addr(vaddr).is_some() {
                continue;
            }
            let page  = Page::<Size4KiB>::containing_address(vaddr);
            let frame = memory::allocate_frame().ok_or(STATUS_NO_MEMORY)?;
            // Committed memory reads as zero; cleared through the physical
            // map, since the page itself may be read-only.
            unsafe { core::ptr::write_bytes((phys_offset + frame.start_address().as_u64()) as *mut u8, 0, 4096) };
            memory::map_page(page, frame, flags, &mut mapper, &mut GlobalFrameAllocator);
        }

        // Update VAD state.
        if let Some(vad) = self.find_mut(base) {
            vad.state   = VadState::Committed;
            vad.protect = protect;
        }
        Ok(())
    }

    // ----- VirtualFree -----

    /// Unmap (in the active tables) what `addr`/`size`/`free_type` frees.
    /// The frames are not freed yet: other CPUs running the process's
    /// threads may still have the pages in their TLBs. The caller drops this
    /// VAD's lock, then calls `finish` on what this returns.
    pub fn virtual_free(
        &mut self,
        addr: u64,
        size: usize,
        free_type: u32,
    ) -> Result<StaleTlb, u64> {
        let addr = align_down(addr, 0x1000);

        if free_type & MEM_RELEASE != 0 {
            // Full release — decommit and remove the VAD.
            if size != 0 { return Err(STATUS_INVALID_PARAMETER); } // NT requires size=0 for RELEASE
            let idx = self.entries.iter().position(|e| e.base == addr)
                .ok_or(STATUS_INVALID_PARAMETER)?;
            if meets(&self.sealed, addr, self.entries[idx].end()) {
                return Err(STATUS_ACCESS_DENIED);
            }
            let vad = self.entries.remove(idx);
            self.forget_secret(vad.base, vad.end());
            if vad.state == VadState::Committed {
                return Ok(self.decommit_range(vad.base, vad.size));
            }
            return Ok(StaleTlb::new());
        }

        if free_type & MEM_DECOMMIT != 0 {
            let size = align_up(size, 0x1000);
            if meets(&self.sealed, addr, addr + size as u64) {
                return Err(STATUS_ACCESS_DENIED);
            }
            // Part of a 2 MiB page goes: split it first.
            split_edges(addr, addr + size as u64)?;
            self.forget_secret(addr, addr + size as u64);
            let stale = self.decommit_range(addr, size);
            if let Some(vad) = self.find_mut(addr) {
                vad.state = VadState::Reserved;
            }
            return Ok(stale);
        }

        Err(STATUS_INVALID_PARAMETER)
    }

    /// Unmap the pages of `base .. base + size` that are mapped (pages never
    /// committed are skipped), in the active tables. Their frames come back
    /// in the `StaleTlb`, to free once other CPUs have forgotten them.
    fn decommit_range(&self, base: u64, size: usize) -> StaleTlb {
        let mut stale = StaleTlb::new();
        take_range(base, size as u64, &mut stale);
        stale
    }

    /// Process exit: free every private allocation's memory. (Image and
    /// loader regions belong to the loader's page list.) Runs once the last
    /// thread is out (nt/process.rs thread_stopped), so no shootdown.
    pub fn release_all(&mut self) {
        self.sealed.clear();
        self.secret.clear();
        for e in core::mem::take(&mut self.entries) {
            if e.vad_type == VadType::Private && e.state == VadState::Committed {
                self.decommit_range(e.base, e.size).finish_local();
            }
        }
    }

    // ----- VirtualProtect -----

    /// Change the protection of the committed pages of `addr .. addr +
    /// size` (in the active tables), returning the old protection and the
    /// range other CPUs must flush: until they have, the old permissions
    /// still hold there. That matters both ways: a permission taken away
    /// still allows the access, and one given still faults (the page fault
    /// handler doesn't take a protection fault on a page that now allows it
    /// as spurious: the program gets an access violation). The caller drops
    /// this VAD's lock, then calls `finish` on it.
    pub fn virtual_protect(
        &mut self,
        addr: u64,
        size: usize,
        new_protect: u32,
    ) -> Result<(u32, StaleTlb), u64> {
        let addr = align_down(addr, 0x1000);
        let size = align_up(size, 0x1000);
        if meets(&self.sealed, addr, addr + size as u64) {
            return Err(STATUS_ACCESS_DENIED);
        }

        let vad = self.find(addr).ok_or(STATUS_INVALID_PARAMETER)?;
        if vad.state != VadState::Committed { return Err(STATUS_INVALID_PARAMETER); }
        // Part of a 2 MiB page changes, or one goes PAGE_NOACCESS: split
        // first, so nothing fails half-way.
        let new_flags = nt_protect_to_page_flags(new_protect);
        split_for(addr, addr + size as u64, new_flags)?;
        let vad = self.find_mut(addr).ok_or(STATUS_INVALID_PARAMETER)?;

        // The old protection is the first page's own: one VAD entry covers a
        // whole image, whose sections differ (MinGW's pseudo-relocations
        // restore what this returns on .data pages).
        let old_protect = crate::nt::demand::page_flags(addr).map_or(vad.protect, flags_to_protect);
        vad.protect = new_protect;

        let mut stale = StaleTlb::new();
        // The flags are rewritten in place, frame kept: unmapping and
        // mapping again would leave the page absent for a moment, and a
        // thread on another CPU touching it then would take an access
        // violation. A PAGE_NOACCESS page's entry keeps its frame, so it
        // comes back here too.
        protect_range(addr, size as u64, new_flags, Some(&mut stale));

        Ok((old_protect, stale))
    }

    // ----- VirtualQuery -----

    /// For a committed image or view: the run of pages around `addr` with the
    /// same protection (Windows reports regions that way; MinGW's runtime
    /// restores a region's protection after patching it). Must run in the
    /// address space this VAD describes.
    fn protection_run(vad: &VadEntry, addr: u64) -> Option<(u64, u64, u32)> {
        let page = align_down(addr, 0x1000);
        let flags = crate::nt::demand::page_flags(page)?;
        let same = |p: u64| crate::nt::demand::page_flags(p).map(|f| f & PROT_BITS) == Some(flags & PROT_BITS);
        let (mut lo, mut hi) = (page, page + 0x1000);
        while lo > vad.base && same(lo - 0x1000) {
            lo -= 0x1000;
        }
        while hi < vad.end() && same(hi) {
            hi += 0x1000;
        }
        Some((lo, hi - lo, flags_to_protect(flags)))
    }

    pub fn virtual_query(&self, addr: u64) -> MemoryBasicInformation {
        if let Some(vad) = self.find(addr) {
            if vad.state == VadState::Committed && vad.vad_type != VadType::Private {
                if let Some((base, size, protect)) = Self::protection_run(vad, addr) {
                    return MemoryBasicInformation {
                        base_address: base,
                        allocation_base: vad.base,
                        allocation_protect: if vad.vad_type == VadType::Image { PAGE_EXECUTE_WRITECOPY } else { vad.alloc_protect },
                        region_size: size as usize,
                        state: MEM_COMMIT,
                        protect,
                        region_type: if vad.vad_type == VadType::Image { MEM_IMAGE } else { MEM_MAPPED },
                    };
                }
            }
            MemoryBasicInformation {
                base_address:       vad.base,
                allocation_base:    vad.base,
                allocation_protect: vad.alloc_protect,
                region_size:        vad.size,
                state:  match vad.state {
                    VadState::Reserved => MEM_RESERVE,
                    _                  => MEM_COMMIT,
                },
                protect: vad.protect,
                region_type: match vad.vad_type {
                    VadType::Private => MEM_PRIVATE,
                    VadType::Mapped  => MEM_MAPPED,
                    VadType::Image   => MEM_IMAGE,
                },
            }
        } else {
            // Unmapped: return a free region descriptor.
            MemoryBasicInformation {
                base_address:       align_down(addr, 0x1000),
                allocation_base:    0,
                allocation_protect: 0,
                region_size:        0x1000,
                state:              MEM_FREE,
                protect:            PAGE_NOACCESS,
                region_type:        MEM_FREE,
            }
        }
    }

    // ----- Section views -----
    //
    // Views of sections are nt_demand regions (nt/section.rs); this only
    // keeps their address range out of VirtualAlloc's way.

    /// Record a section view at `base` (which must be free) or anywhere.
    pub fn record_view(&mut self, base: u64, size: usize, protect: u32, section: Arc<SectionObject>, offset: u64) -> Result<u64, u64> {
        let size = align_up(size, 0x1000);
        let base = if base != 0 {
            if base & 0xFFF != 0 || !self.is_free(base, size) { return Err(0xC000_0018); } // STATUS_CONFLICTING_ADDRESSES
            base
        } else {
            self.find_free_region(0, size).ok_or(STATUS_NO_MEMORY)?
        };
        self.entries.push(VadEntry {
            base, size, state: VadState::Committed, vad_type: VadType::Mapped,
            protect, alloc_protect: protect, section: Some(section), section_offset: offset,
        });
        self.entries.sort_by_key(|e| e.base);
        Ok(base)
    }

    // ----- UnmapViewOfSection -----

    pub fn unmap_view_of_section(&mut self, addr: u64) -> Result<(), u64> {
        let addr  = align_down(addr, 0x1000);
        let idx   = self.entries.iter().position(|e| e.base == addr && e.vad_type == VadType::Mapped)
            .ok_or(STATUS_INVALID_PARAMETER)?;
        // Its pages belong to the section; nt_section unmaps them.
        self.entries.remove(idx);
        Ok(())
    }

    // ----- Copy-on-Write fault handler -----
    //
    // Call from the page-fault handler when a write hits a PAGE_WRITECOPY page.
    // Returns Ok(new_frame_addr) if handled, Err(addr) if not a CoW fault.

    pub fn handle_cow_fault(&mut self, fault_addr: u64) -> Result<(), u64> {
        let page_base = align_down(fault_addr, 0x1000);
        let vad = self.find(page_base).ok_or(fault_addr)?;

        if !vad.is_cow() { return Err(fault_addr); }

        // Allocate a private frame and copy contents.
        let vaddr = VirtAddr::new(page_base);
        let page  = Page::<Size4KiB>::containing_address(vaddr);
        let frame = memory::allocate_frame().ok_or(STATUS_NO_MEMORY)?;

        let mut mapper = unsafe { memory::get_mapper() };

        // Read current contents before unmapping.
        let mut buf = [0u8; 4096];
        unsafe { core::ptr::copy_nonoverlapping(vaddr.as_ptr::<u8>(), buf.as_mut_ptr(), 4096); }

        // Remap as private writable; executable only if the shared page was
        // (PAGE_EXECUTE_WRITECOPY), so a PAGE_WRITECOPY page stays NX.
        let exec = crate::nt::demand::page_flags(page_base)
            .is_some_and(|f| !f.contains(PageTableFlags::NO_EXECUTE));
        let mut flags = PageTableFlags::PRESENT | PageTableFlags::WRITABLE | PageTableFlags::USER_ACCESSIBLE;
        if !exec {
            flags |= PageTableFlags::NO_EXECUTE;
        }
        if let Ok((_f, flush)) = mapper.unmap(page) { flush.flush(); }
        memory::map_page(page, frame, flags, &mut mapper, &mut GlobalFrameAllocator);

        // Restore contents into the new private frame.
        unsafe { core::ptr::copy_nonoverlapping(buf.as_ptr(), vaddr.as_mut_ptr::<u8>(), 4096); }

        // Upgrade protection on the VAD.
        if let Some(vad_mut) = self.find_mut(page_base) {
            vad_mut.vad_type  = VadType::Private;
            vad_mut.protect   = if exec { PAGE_EXECUTE_RW } else { PAGE_READWRITE };
        }
        println!("[NTMEM] CoW fault handled at {:#X}", fault_addr);
        Ok(())
    }

    // ----- Guard page fault handler -----
    //
    // On first access to a guard page: strips the guard, returns the old
    // protection. The kernel then delivers STATUS_GUARD_PAGE_VIOLATION to
    // the process (or silently continues for stack growth).

    pub fn handle_guard_fault(&mut self, fault_addr: u64) -> Option<u32> {
        let page_base = align_down(fault_addr, 0x1000);
        let vad = self.find_mut(page_base)?;
        if !vad.has_guard() { return None; }

        let old_protect = vad.protect;
        let new_protect = old_protect & !PAGE_GUARD;
        vad.protect = new_protect;

        // Re-map the page without the guard (PAGE_GUARD doesn't exist in the
        // hardware — it's a software convention enforced by the PF handler).
        let flags = nt_protect_to_page_flags(new_protect);
        let vaddr  = VirtAddr::new(page_base);
        let page   = Page::<Size4KiB>::containing_address(vaddr);
        let mut mapper = unsafe { memory::get_mapper() };

        if let Ok((frame, flush)) = mapper.unmap(page) {
            flush.flush();
            memory::map_page(page, frame, flags, &mut mapper, &mut GlobalFrameAllocator);
        }
        println!("[NTMEM] Guard page stripped at {:#X}", fault_addr);
        Some(old_protect)
    }

    pub fn region_count(&self) -> usize { self.entries.len() }

    /// Iterate all VAD entries (read-only). Used by the memory safety auditor.
    pub fn iter_entries(&self) -> impl Iterator<Item = &VadEntry> {
        self.entries.iter()
    }
}

// =====================================================================
// -----| NT protect flags → x86_64 PageTableFlags |-----
// =====================================================================

/// The page-table bits that make a protection.
const PROT_BITS: PageTableFlags = PageTableFlags::PRESENT
    .union(PageTableFlags::WRITABLE)
    .union(PageTableFlags::NO_EXECUTE);

/// A PAGE_* protection for page-table flags.
pub fn flags_to_protect(flags: PageTableFlags) -> u32 {
    if !flags.contains(PageTableFlags::PRESENT) {
        return PAGE_NOACCESS;
    }
    let w = flags.contains(PageTableFlags::WRITABLE);
    let x = !flags.contains(PageTableFlags::NO_EXECUTE);
    match (w, x) {
        (true, true) => PAGE_EXECUTE_RW,
        (true, false) => PAGE_READWRITE,
        (false, true) => PAGE_EXECUTE_READ,
        (false, false) => PAGE_READONLY,
    }
}

pub fn nt_protect_to_page_flags(protect: u32) -> PageTableFlags {
    let core_protect = protect & 0xFF; // Strip modifier flags
    let mut flags    = PageTableFlags::PRESENT | PageTableFlags::USER_ACCESSIBLE;

    // DEP: only the PAGE_EXECUTE_* protections leave NX clear (EFER.NXE is
    // on, so the bit is honoured). A program that writes code into data
    // memory must VirtualProtect it to PAGE_EXECUTE_* first, as on Windows.
    match core_protect {
        PAGE_NOACCESS => {
            flags.remove(PageTableFlags::PRESENT);
            flags |= PageTableFlags::NO_EXECUTE;
        }
        PAGE_READONLY | PAGE_WRITECOPY => {
            // Read-only; CoW pages start read-only and get a private writable copy on fault.
            flags |= PageTableFlags::NO_EXECUTE;
        }
        PAGE_READWRITE => {
            flags |= PageTableFlags::WRITABLE | PageTableFlags::NO_EXECUTE;
        }
        PAGE_EXECUTE | PAGE_EXECUTE_READ => {
            // Executable: NX stays clear.
        }
        PAGE_EXECUTE_RW | PAGE_EXECUTE_WRITECOPY => {
            flags |= PageTableFlags::WRITABLE;
        }
        _ => {
            // Unknown (Windows rejects these): readable, not executable.
            flags |= PageTableFlags::NO_EXECUTE;
        }
    }

    // PAGE_NOCACHE modifier
    if protect & PAGE_NOCACHE != 0 {
        flags |= PageTableFlags::NO_CACHE;
    }

    // PAGE_WRITECOMBINE: PWT alone selects PAT entry 1, which smp::init_pat
    // programs as write-combining.
    if protect & PAGE_WRITECOMBINE != 0 {
        flags |= PageTableFlags::WRITE_THROUGH;
    }

    flags
}

// =====================================================================
// -----| NT Syscall Dispatcher |-----
// =====================================================================

pub fn dispatch_nt_memory_syscall(syscall_id: u64, arg0: u64, arg1: u64, arg2: u64, arg3: u64) -> u64 {
    use crate::sched::process::PROCESSOR;

    let process = match PROCESSOR.lock().get_active() {
        Some(p) => p,
        None    => { println!("[NTMEM] Memory syscall {:#x} with no active process!", syscall_id); return STATUS_ACCESS_DENIED; }
    };

    match syscall_id {

        // NtAllocateVirtualMemory (0x18)
        // arg0=addr_hint, arg1=size, arg2=alloc_type, arg3=protect
        0x0018 => {
            let hint    = arg0;
            let size    = arg1 as usize;
            let atype   = arg2 as u32;
            let protect = arg3 as u32;

            match process.vad.lock().virtual_alloc(hint, size, atype, protect) {
                Ok(addr) => {
                    println!("[NTMEM] NtAllocateVirtualMemory: {:#X} ({} bytes)", addr, size);
                    addr
                }
                Err(e) => { println!("[NTMEM] NtAllocateVirtualMemory failed: {:#X}", e); e }
            }
        }

        // NtFreeVirtualMemory (0x1E)
        // arg0=addr, arg1=size, arg2=free_type
        0x001E => {
            let addr      = arg0;
            let size      = arg1 as usize;
            let free_type = arg2 as u32;
            // The VAD's lock is dropped at the end of this statement, before
            // the shootdown. The pages were unmapped from the active tables.
            let freed = process.vad.lock().virtual_free(addr, size, free_type);
            match freed {
                Ok(stale) => {
                    stale.finish(crate::mm::address_space::active());
                    println!("[NTMEM] NtFreeVirtualMemory: {:#X}", addr);
                    STATUS_SUCCESS
                }
                Err(e) => { println!("[NTMEM] NtFreeVirtualMemory failed: {:#X}", e); e }
            }
        }

        // NtProtectVirtualMemory (0x50)
        // arg0=addr, arg1=size, arg2=new_protect
        0x0050 => {
            let addr        = arg0;
            let size        = arg1 as usize;
            let new_protect = arg2 as u32;
            let changed = process.vad.lock().virtual_protect(addr, size, new_protect);
            match changed {
                Ok((old, stale)) => {
                    stale.finish(crate::mm::address_space::active());
                    println!("[NTMEM] NtProtectVirtualMemory: {:#X} protect {:#x}->{:#x}", addr, old, new_protect);
                    STATUS_SUCCESS
                }
                Err(e) => { println!("[NTMEM] NtProtectVirtualMemory failed: {:#X}", e); e }
            }
        }

        // NtQueryVirtualMemory (0x23)
        // arg0=addr  (returns MemoryBasicInformation conceptually; we log it)
        0x0023 => {
            let addr = arg0;
            let mbi  = process.vad.lock().virtual_query(addr);
            println!("[NTMEM] NtQueryVirtualMemory {:#X}: state={:#x} protect={:#x} size={}",
                addr, mbi.state, mbi.protect, mbi.region_size);
            STATUS_SUCCESS
        }

        // NtMapViewOfSection (0x28): the NT call is nt/section.rs now.
        0x0028 => crate::nt::objects::STATUS_NOT_IMPLEMENTED,

        // NtUnmapViewOfSection (0x2A)
        // arg0=addr
        0x002A => {
            let addr = arg0;
            match process.vad.lock().unmap_view_of_section(addr) {
                Ok(_)  => STATUS_SUCCESS,
                Err(e) => e,
            }
        }

        _ => crate::nt::objects::STATUS_NOT_IMPLEMENTED,
    }
}

// =====================================================================
// -----| Alignment helpers |-----
// =====================================================================

#[inline(always)]
fn align_up(n: usize, align: usize) -> usize {
    (n + align - 1) & !(align - 1)
}

#[inline(always)]
fn align_up_u64(n: u64, align: u64) -> u64 {
    (n + align - 1) & !(align - 1)
}

#[inline(always)]
fn align_down(n: u64, align: u64) -> u64 {
    n & !(align - 1)
}
