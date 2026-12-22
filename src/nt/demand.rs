// =============================================================================
// VEILOS: pages on demand (WIN32_DESIGN.md, S1 and "Virtual memory")
// =============================================================================
//
// A program image, a file view or a section view is a `Region` of an address
// space: nothing is read or mapped until a page is first touched. A fault (in ring 3,
// or the kernel touching user memory) reads that page's bytes from the file,
// applies its base relocations if the image moved, and maps it. So a 338 MB
// program costs what it uses, and no file passes through the kernel heap.
//
// Kernel code holding the disk's lock must not fault here, so anything that
// hands a user buffer to the disk has been through `user_ptr_ok`, which brings
// in the pages it checks.
//
// Private memory (VirtualAlloc, stacks) works the same way without a file: which
// pages are committed, and with what protection, is in `Space::private`
// (nt/commit.rs), and a committed page gets a frame of zeros when it's
// touched. A page-table entry that isn't present but isn't empty either is a
// page whose protection allows nothing for now (PAGE_NOACCESS, PAGE_GUARD):
// its contents are kept.
//
// Taking pages away visits only the page tables there are, and every CPU
// running the program forgets them before their frames go to anyone else.
//
// Pages of files are private to each process, even read-only ones: nothing shares them
// yet, so N processes running one program read it N times.

use alloc::collections::BTreeMap;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use spin::Mutex;
use x86_64::structures::paging::{page_table::PageTableEntry, Page, PageTableFlags, PhysFrame, Size4KiB};
use x86_64::VirtAddr;

use crate::mm::address_space;
use crate::mm::memory::{self, GlobalFrameAllocator};
use crate::nt::commit::{self, Runs};
use crate::nt::file::{ImageHold, SharedFile};

const PAGE: u64 = 4096;
const SCN_CNT_CODE: u32 = 0x20;
const SCN_MEM_EXECUTE: u32 = 0x2000_0000;
const SCN_MEM_WRITE: u32 = 0x8000_0000;
const USER: PageTableFlags = PageTableFlags::PRESENT.union(PageTableFlags::USER_ACCESSIBLE);
/// In a page's entry: its frame is the address space's own, to free with it.
/// (The loader's pages are on the process's list, and a shared section's are
/// the section's.)
pub const OWNED: PageTableFlags = PageTableFlags::BIT_9;
/// And: the next touch raises STATUS_GUARD_PAGE_VIOLATION and clears this.
const GUARDED: PageTableFlags = PageTableFlags::BIT_10;

/// A section of an image.
#[derive(Clone, Copy)]
pub struct Sec {
    pub va: u32,
    pub vsize: u32,
    pub raw_ptr: u32,
    pub raw_size: u32,
    pub chars: u32,
}

enum Backing {
    Image {
        hold: ImageHold,
        headers: u32,
        sections: Vec<Sec>,
        /// How far the image moved from its preferred base.
        delta: u64,
        /// Per page RVA: where its relocation entries are in the file, and
        /// how many. Empty if the image didn't move.
        relocs: BTreeMap<u32, (u64, u32)>,
        /// Linked: pages take their sections' protection, not read-write.
        linked: AtomicBool,
    },
    View {
        file: Arc<SharedFile>,
        offset: u64,
        flags: PageTableFlags,
    },
    /// A view of a section (nt/section.rs): `offset` into it. Shared views
    /// map the section's own pages; private ones (copy-on-write) get a copy.
    Section {
        section: Arc<crate::nt::objects::SectionObject>,
        offset: u64,
        flags: PageTableFlags,
        private: bool,
    },
}

struct Region {
    base: u64,
    size: u64,
    backing: Backing,
    /// Unmapped: a page read from the file meanwhile isn't wanted any more.
    gone: AtomicBool,
}

#[derive(Default)]
struct Space {
    /// By base address.
    regions: Mutex<BTreeMap<u64, Arc<Region>>>,
    /// The committed private pages. Its lock is also held by whoever changes
    /// a user page's entry in this space's page tables.
    private: Mutex<Runs>,
    /// Memory comes up front (perf.memory, native/grants.rs): private memory
    /// as it's committed, and the rest at the next fault (`pending`).
    up_front: AtomicBool,
    /// Bring in everything there is at the next fault.
    pending: AtomicBool,
    /// Pages brought in by a fault (a program's touch, or the kernel's on
    /// its behalf), not by bringing everything in.
    faults: AtomicU64,
}

impl Space {
    fn region(&self, addr: u64) -> Option<Arc<Region>> {
        self.regions.lock().range(..=addr).next_back().map(|(_, r)| r).filter(|r| addr < r.base + r.size).cloned()
    }
}

/// Put a region at `base` of the active address space.
fn add(base: u64, size: u64, backing: Backing) {
    let r = Region { base, size, backing, gone: AtomicBool::new(false) };
    let s = space(address_space::active());
    s.regions.lock().insert(base, Arc::new(r));
    if s.up_front.load(Ordering::Acquire) {
        s.pending.store(true, Ordering::Release);
    }
}

/// By page-table root.
static SPACES: Mutex<BTreeMap<u64, Arc<Space>>> = Mutex::new(BTreeMap::new());

fn space(cr3: u64) -> Arc<Space> {
    SPACES.lock().entry(cr3).or_default().clone()
}

fn current() -> Option<Arc<Space>> {
    SPACES.lock().get(&address_space::active()).cloned()
}

/// Memory comes up front in the address space at `cr3`, or no longer
/// does (perf.memory, native/grants.rs). Turned on, everything not in yet
/// comes in at its next fault, in one go, and private memory committed later
/// (a stack, say) comes in then. Turned off, what is in stays.
pub fn set_up_front(cr3: u64, on: bool) {
    let s = space(cr3);
    if s.up_front.swap(on, Ordering::AcqRel) != on {
        s.pending.store(on, Ordering::Release);
    }
}

/// Memory comes up front in the address space at `cr3`.
pub fn up_front(cr3: u64) -> bool {
    SPACES.lock().get(&cr3).is_some_and(|s| s.up_front.load(Ordering::Acquire))
}

/// Pages brought in by a fault in the address space at `cr3` so far.
pub fn faults(cr3: u64) -> u64 {
    SPACES.lock().get(&cr3).map_or(0, |s| s.faults.load(Ordering::Relaxed))
}

/// Frames to leave free when bringing a program's memory in up front: below
/// this the rest stays on demand, so one program can't take the last of it.
fn reserve_frames() -> usize {
    (memory::total_frame_count() / 32).max(4096)
}

/// Bring in every page of `s`, the active address space, that isn't in yet
/// (`pending`).
fn bring_in_all(s: &Space) {
    let mut ranges: Vec<(u64, u64)> = s.regions.lock().values().map(|r| (r.base, r.base + r.size)).collect();
    ranges.extend(s.private.lock().within(0, memory::USER_HALF_END).iter().map(|&(a, b, _)| (a, b)));
    let mut pages = 0u64;
    for (start, end) in ranges {
        let (n, all) = bring_in_range(s, start, end);
        pages += n;
        if !all {
            crate::serial_println!("[DEMAND] memory is short: the rest of this program's comes in on demand");
            break;
        }
    }
    crate::trace_println!("[DEMAND] brought in up front: {} pages", pages);
}

/// Bring in [start, end) of `s`: how many pages came in, and false if it
/// stopped because memory is short.
fn bring_in_range(s: &Space, start: u64, end: u64) -> (u64, bool) {
    let mut pages = 0;
    let mut p = start;
    while p < end {
        if memory::free_frame_count() < reserve_frames() {
            return (pages, false);
        }
        pages += (bring_in(s, p, false).1) as u64;
        p += PAGE;
    }
    (pages, true)
}

/// The files code runs from in the address space at `cr3`: its images (the
/// exe and DLLs) and file views mapped executable. One entry per file.
pub fn code_files(cr3: u64) -> Vec<Arc<SharedFile>> {
    let Some(s) = SPACES.lock().get(&cr3).cloned() else { return Vec::new() };
    let mut out: Vec<Arc<SharedFile>> = Vec::new();
    for r in s.regions.lock().values() {
        let file = match &r.backing {
            Backing::Image { hold, .. } => hold.file(),
            Backing::View { file, flags, .. } if !flags.contains(PageTableFlags::NO_EXECUTE) => file,
            _ => continue,
        };
        if !out.iter().any(|f| Arc::ptr_eq(f, file)) {
            out.push(file.clone());
        }
    }
    out
}
/// Add an image at `base` to the active address space.
pub fn add_image(base: u64, size: u64, file: Arc<SharedFile>, headers: u32, sections: Vec<Sec>, delta: u64, reloc_dir: Option<(u32, u32)>) {
    let relocs = if delta != 0 { index_relocs(&file, &sections, reloc_dir) } else { BTreeMap::new() };
    let hold = ImageHold::new(file);
    let backing = Backing::Image { hold, headers, sections, delta, relocs, linked: AtomicBool::new(false) };
    add(base, size, backing);
}

/// All images linked: from now on their pages take their real protection.
pub fn images_linked() {
    let Some(s) = current() else { return };
    for r in s.regions.lock().values() {
        if let Backing::Image { linked, .. } = &r.backing {
            linked.store(true, Ordering::Release);
        }
    }
}

/// A view of `file` from `offset` at `base`; what's past its end reads as zero.
pub fn add_view(base: u64, size: u64, file: Arc<SharedFile>, offset: u64, writable: bool, executable: bool) {
    let mut flags = USER;
    if writable {
        flags |= PageTableFlags::WRITABLE;
    }
    if !executable {
        flags |= PageTableFlags::NO_EXECUTE;
    }
    add(base, size, Backing::View { file, offset, flags });
}

/// A view of `section` at `base` (in the active address space).
pub fn add_section_view(base: u64, size: u64, section: Arc<crate::nt::objects::SectionObject>, offset: u64, flags: PageTableFlags, private: bool) {
    add(base, size, Backing::Section { section, offset, flags, private });
}

/// Take away the section view at `base`: its pages are unmapped (a private
/// copy freed, the section's own left to it). Its size.
pub fn remove_section_view(base: u64) -> Option<u64> {
    remove(base, |r| r.base == base && matches!(r.backing, Backing::Section { .. })).map(|r| r.1)
}

/// Take away the view holding `addr`, and free its pages. Its (base, size).
pub fn remove_view(addr: u64) -> Option<(u64, u64)> {
    remove(addr, |r| matches!(r.backing, Backing::View { .. }))
}

fn remove(addr: u64, wanted: impl Fn(&Region) -> bool) -> Option<(u64, u64)> {
    let s = current()?;
    let r = s.region(addr).filter(|r| wanted(r))?;
    s.regions.lock().remove(&r.base)?;
    let _entries = s.private.lock();
    r.gone.store(true, Ordering::Release);
    take_pages(address_space::active(), r.base, r.base + r.size, false);
    Some((r.base, r.size))
}

/// The active address space is going, and nothing runs in it any more: free
/// every page brought in.
pub fn release_active() {
    let cr3 = address_space::active();
    let Some(s) = SPACES.lock().remove(&cr3) else { return };
    let mut runs = s.private.lock();
    commit::uncharge(runs.clear(0, memory::USER_HALF_END));
    take_pages(cr3, 0, memory::USER_HALF_END, true);
}

/// Clear the page-table entries in [start, end) (only those of the address
/// space's own pages, if `owned_only`) and free those pages. The caller holds
/// the space's `private` lock, or nothing else can use the space.
fn take_pages(cr3: u64, start: u64, end: u64, owned_only: bool) {
    // A batch at a time: no page may go to anyone else while a CPU remembers
    // it, and asking them all once a page would take for ever.
    const BATCH: usize = 512;
    // The 2 MiB pages first (perf.memory). `split` has split any that's only
    // partly in the range.
    let mut large: Vec<u64> = Vec::new();
    address_space::for_each_large(cr3, start, end, |at, e| {
        if at >= start && at + memory::LARGE_PAGE <= end && e.flags().contains(OWNED) {
            large.push(e.addr().as_u64());
            e.set_unused();
        }
    });
    if !large.is_empty() && address_space::flush_everywhere(cr3) {
        for phys in large {
            memory::deallocate_contiguous(PhysFrame::containing_address(x86_64::PhysAddr::new(phys)), (memory::LARGE_PAGE / PAGE) as usize);
        }
    }
    let mut frames: Vec<PhysFrame<Size4KiB>> = Vec::new();
    let mut from = Some(start);
    while let Some(at) = from {
        let mut cleared = false;
        from = address_space::for_each_entry(cr3, at, end, |_, e| {
            if frames.len() == BATCH {
                return false;
            }
            let owned = e.flags().contains(OWNED);
            if owned {
                frames.push(PhysFrame::containing_address(e.addr()));
            }
            if owned || !owned_only {
                e.set_unused();
                cleared = true;
            }
            true
        });
        if cleared && !address_space::flush_everywhere(cr3) {
            frames.clear(); // Lost, rather than shared with whoever is next.
        }
        for f in frames.drain(..) {
            memory::deallocate_frame(f);
        }
    }
}

// -----| private memory |-----
//
// In the active address space. The VAD (nt/memory.rs) has checked that the
// range is whole pages inside one private allocation.

/// The entry flags for a page with `protect`. A page that can't be touched
/// for now keeps its place in the tables, without PRESENT.
fn entry_flags(protect: u32) -> PageTableFlags {
    let flags = crate::nt::memory::nt_protect_to_page_flags(protect);
    if protect & crate::nt::memory::PAGE_GUARD != 0 {
        return (flags - PageTableFlags::PRESENT) | GUARDED;
    }
    flags
}

/// Give the pages already in [start, end) the protection `protect`, on every
/// CPU. The caller holds the space's `private` lock.
fn set_entries(cr3: u64, start: u64, end: u64, protect: u32) {
    let flags = entry_flags(protect);
    let mut changed = false;
    address_space::for_each_large(cr3, start, end, |_, e| {
        // Only one wholly in the range, and never without PRESENT (`split`).
        e.set_flags(flags | OWNED | PageTableFlags::HUGE_PAGE);
        changed = true;
    });
    address_space::for_each_entry(cr3, start, end, |_, e| {
        let new = flags | (e.flags() & OWNED);
        if e.flags() - PageTableFlags::ACCESSED - PageTableFlags::DIRTY != new {
            changed |= e.flags().contains(PageTableFlags::PRESENT);
            e.set_flags(new);
        }
        true
    });
    if changed {
        let _ = address_space::flush_everywhere(cr3);
    }
}

/// Commit [start, end) with `protect`. Pages already committed keep their
/// contents and take the protection. False if that's more memory than there is.
pub fn commit(start: u64, end: u64, protect: u32) -> bool {
    let cr3 = address_space::active();
    let s = space(cr3);
    let mut runs = s.private.lock();
    if !commit::charge(end - start - runs.committed_in(start, end)) {
        return false;
    }
    runs.set(start, end, protect);
    set_entries(cr3, start, end, protect);
    drop(runs);
    if s.up_front.load(Ordering::Acquire) {
        bring_in_range(&s, start, end); // What doesn't fit comes in on demand.
    }
    true
}

/// `commit` for fresh pages, all of them in memory before it returns, in
/// 2 MiB pages where `large` and there are frames for them: how many bytes are
/// in those. None, and nothing committed, if there isn't the memory.
pub fn commit_now(start: u64, end: u64, protect: u32, large: bool) -> Option<u64> {
    const LARGE: u64 = memory::LARGE_PAGE;
    let cr3 = address_space::active();
    let s = space(cr3);
    let mut in_large = 0;
    {
        let mut runs = s.private.lock();
        if !commit::charge(end - start - runs.committed_in(start, end)) {
            return None;
        }
        runs.set(start, end, protect);
        let flags = entry_flags(protect) | OWNED;
        let mut at = start.next_multiple_of(LARGE);
        while large && at + LARGE <= end {
            let Some(phys) = memory::allocate_large_frames() else { break };
            unsafe { core::ptr::write_bytes((memory::get_phys_mem_offset().as_u64() + phys) as *mut u8, 0, LARGE as usize) };
            // A page table left empty by memory freed before is in the way.
            if let Some(table) = memory::take_empty_table(at) {
                if address_space::flush_everywhere(cr3) {
                    memory::deallocate_frame(table);
                }
            }
            if memory::map_large(at, phys, flags).is_ok() {
                in_large += LARGE;
            } else {
                memory::deallocate_contiguous(PhysFrame::containing_address(x86_64::PhysAddr::new(phys)), (LARGE / PAGE) as usize);
            }
            at += LARGE;
        }
    }
    let mut p = start;
    while p < end {
        if memory::large_page_at(p).is_some() {
            p = (p | (LARGE - 1)) + 1;
            continue;
        }
        if bring_in(&s, p, false).0 != Touch::Mapped {
            decommit(start, end);
            return None;
        }
        p += PAGE;
    }
    Some(in_large)
}

/// Before the pages of [start, end) change to `protect` (None: go): split the
/// 2 MiB pages only partly in it, and, if `protect` allows no access, all of
/// them (an entry for 2 MiB is always PRESENT). False if there was no frame
/// for a page table; nothing a program sees has changed then.
#[must_use]
pub fn split(start: u64, end: u64, protect: Option<u32>) -> bool {
    let all = protect.is_some_and(|p| !entry_flags(p).contains(PageTableFlags::PRESENT));
    let mut which: Vec<u64> = Vec::new();
    address_space::for_each_large(address_space::active(), start, end, |at, _| {
        if all || at < start || at + memory::LARGE_PAGE > end {
            which.push(at);
        }
    });
    if which.is_empty() {
        return true;
    }
    let Some(s) = current() else { return false };
    let _entries = s.private.lock();
    which.iter().all(|&at| memory::split_large(at).is_ok())
}

/// Every page of [start, end) is committed private memory.
pub fn is_committed(start: u64, end: u64) -> bool {
    current().is_some_and(|s| s.private.lock().committed_in(start, end) == end - start)
}

/// All private memory that's writable and executable loses write access, on
/// every CPU: the ranges changed.
pub fn revoke_writable_code() -> Vec<(u64, u64)> {
    let Some(s) = current() else { return Vec::new() };
    let mut runs = s.private.lock();
    let mut changed = Vec::new();
    for (start, end, protect) in runs.within(0, memory::USER_HALF_END) {
        if protect & 0xFF == crate::nt::objects::PAGE_EXECUTE_RW {
            let new = protect & !0xFF | crate::nt::memory::PAGE_EXECUTE_READ;
            runs.set(start, end, new);
            set_entries(address_space::active(), start, end, new);
            changed.push((start, end));
        }
    }
    changed
}

/// [start, end) is only reserved from now on; its contents are gone.
pub fn decommit(start: u64, end: u64) {
    let cr3 = address_space::active();
    let Some(s) = current() else { return };
    let mut runs = s.private.lock();
    commit::uncharge(runs.clear(start, end));
    take_pages(cr3, start, end, false);
}

/// Change the protection of [start, end): what its first page had, or None
/// (and no change) if any of it isn't committed.
pub fn protect(start: u64, end: u64, new: u32) -> Option<u32> {
    let s = current()?;
    let mut runs = s.private.lock();
    let (_, _, old) = runs.get(start)?;
    if runs.committed_in(start, end) != end - start {
        return None;
    }
    runs.set(start, end, new);
    set_entries(address_space::active(), start, end, new);
    Some(old)
}

/// The contents of [start, end) aren't wanted any more: they read as zeros,
/// and take no memory, until written again. False if any of it isn't
/// committed.
pub fn discard(start: u64, end: u64) -> bool {
    let Some(s) = current() else { return false };
    let whole = split(start, end, None);
    let runs = s.private.lock();
    if runs.committed_in(start, end) != end - start {
        return false;
    }
    if !whole {
        return true; // They may go; they needn't.
    }
    take_pages(address_space::active(), start, end, false);
    true
}

/// Whether every page of [start, end) is in memory (none was discarded, or
/// never touched).
pub fn all_there(start: u64, end: u64) -> bool {
    let Some(s) = current() else { return false };
    let _entries = s.private.lock();
    let mut n = 0;
    address_space::for_each_entry(address_space::active(), start, end, |_, _| {
        n += 0x1000;
        true
    });
    address_space::for_each_large(address_space::active(), start, end, |at, _| {
        n += (at + memory::LARGE_PAGE).min(end) - at.max(start);
    });
    n == end - start
}

/// What's at `addr` of a private allocation that ends at `limit`: how far it
/// goes the same way, and its protection if it's committed.
pub fn private_run(addr: u64, limit: u64) -> (u64, Option<u32>) {
    let Some(s) = current() else { return (limit, None) };
    let runs = s.private.lock();
    match runs.get(addr) {
        Some((_, end, protect)) => (end.min(limit), Some(protect)),
        None => (runs.next_after(addr).unwrap_or(limit).min(limit), None),
    }
}

/// The committed runs in [start, end) of the address space at `cr3`:
/// (start, end, protection).
pub fn runs_in(cr3: u64, start: u64, end: u64) -> Vec<(u64, u64, u32)> {
    let Some(s) = SPACES.lock().get(&cr3).cloned() else { return Vec::new() };
    let runs = s.private.lock();
    runs.within(start, end)
}

/// Bytes of private memory committed in the address space at `cr3`.
pub fn committed_bytes(cr3: u64) -> u64 {
    let s = SPACES.lock().get(&cr3).cloned();
    s.map_or(0, |s| s.private.lock().total())
}

/// Change the protection of [start, end) of an image or a view, whose pages
/// have been brought in.
pub fn protect_mapped(start: u64, end: u64, new: u32, copy_shared: bool) {
    use crate::nt::memory::{PAGE_EXECUTE_WRITECOPY, PAGE_WRITECOPY};
    let Some(s) = current() else { return };
    let cr3 = address_space::active();
    let _entries = s.private.lock();
    let write_copy = matches!(new & 0xFF, PAGE_WRITECOPY | PAGE_EXECUTE_WRITECOPY);
    if write_copy && copy_shared {
        // Writes to the section's own pages would reach everyone who maps it.
        address_space::for_each_entry(cr3, start, end, |_, e| {
            if !e.flags().contains(OWNED) {
                if let Some(copy) = memory::allocate_frame() {
                    let phys = memory::get_phys_mem_offset().as_u64();
                    unsafe { core::ptr::copy_nonoverlapping((phys + e.addr().as_u64()) as *const u8, (phys + copy.start_address().as_u64()) as *mut u8, PAGE as usize) };
                    let flags = e.flags() | OWNED;
                    e.set_addr(copy.start_address(), flags);
                }
            }
            true
        });
        let _ = address_space::flush_everywhere(cr3);
    }
    // The page is this process's own already, so copying on write is writing.
    let new = match new & 0xFF {
        PAGE_WRITECOPY => new & !0xFF | 0x04,
        PAGE_EXECUTE_WRITECOPY => new & !0xFF | 0x40,
        _ => new,
    };
    set_entries(cr3, start, end, new);
}

// -----| faults |-----

/// Bring in every page of a range that has a region behind it.
pub fn fault_range(base: u64, size: u64) {
    let mut p = base & !(PAGE - 1);
    let end = base.saturating_add(size);
    while p < end {
        fault_in(p);
        p += PAGE;
    }
}

/// What came of a touch of a page that wasn't there.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Touch {
    /// It's mapped now, by this call or another thread's: go on.
    Mapped,
    /// It was a guard page, and isn't any more.
    Guard,
    /// Nothing is there, or nothing may be done with it.
    Refused,
}

/// Bring in the page holding `addr`: true if it's now mapped, false if there's
/// none (so the fault is a real one). Leaves guard pages alone.
pub fn fault_in(addr: u64) -> bool {
    touch(addr, false) == Touch::Mapped
}

/// The entry of the page at `addr`, if it holds something.
fn entry(cr3: u64, page: u64) -> Option<&'static mut PageTableEntry> {
    let mut found = None;
    address_space::for_each_entry(cr3, page, page + PAGE, |_, e| {
        found = Some(e as *mut PageTableEntry);
        false
    });
    found.map(|e| unsafe { &mut *e })
}

/// What an entry that holds something means for a touch.
fn held(e: &mut PageTableEntry, take_guard: bool) -> Touch {
    let flags = e.flags();
    if flags.contains(PageTableFlags::PRESENT) {
        Touch::Mapped // Another thread got here first; callers only ask about pages that weren't there.
    } else if take_guard && flags.contains(GUARDED) {
        e.set_flags((flags - GUARDED) | PageTableFlags::PRESENT);
        Touch::Guard
    } else {
        Touch::Refused
    }
}

/// A thread (or the kernel for it) touched `addr`, which wasn't there.
/// `take_guard`: a guard page there has done its work.
pub fn touch(addr: u64, take_guard: bool) -> Touch {
    if addr >= memory::USER_HALF_END {
        return Touch::Refused;
    }
    let Some(s) = current() else { return Touch::Refused };
    let (t, new) = bring_in(&s, addr & !(PAGE - 1), take_guard);
    if new {
        s.faults.fetch_add(1, Ordering::Relaxed);
    }
    // Memory came up front since (perf.memory): the rest comes in now, once.
    if t == Touch::Mapped && s.pending.swap(false, Ordering::AcqRel) {
        bring_in_all(&s);
    }
    t
}

/// `touch` for the page at `page` of `s`, the active address space; and
/// whether this call is what brought it in.
fn bring_in(s: &Space, page: u64, take_guard: bool) -> (Touch, bool) {
    const REFUSED: (Touch, bool) = (Touch::Refused, false);
    let cr3 = address_space::active();
    let mut mapper = unsafe { memory::get_mapper() };
    let mut map = |frame, flags| memory::map_page_checked(Page::<Size4KiB>::containing_address(VirtAddr::new(page)), frame, flags, &mut mapper, &mut GlobalFrameAllocator).is_ok();
    {
        let mut runs = s.private.lock();
        if memory::large_page_at(page).is_some() {
            return (Touch::Mapped, false);
        }
        if let Some(e) = entry(cr3, page) {
            let t = held(e, take_guard);
            if t == Touch::Guard {
                if let Some((_, _, protect)) = runs.get(page) {
                    runs.set(page, page + PAGE, protect & !crate::nt::memory::PAGE_GUARD);
                }
            }
            return (t, false);
        }
        if let Some((_, _, protect)) = runs.get(page) {
            if protect & crate::nt::memory::PAGE_GUARD != 0 {
                if !take_guard {
                    return REFUSED;
                }
                runs.set(page, page + PAGE, protect & !crate::nt::memory::PAGE_GUARD);
                return (Touch::Guard, false);
            }
            let flags = entry_flags(protect);
            if !flags.contains(PageTableFlags::PRESENT) {
                return REFUSED;
            }
            let Some(frame) = zeroed_frame(page) else { return REFUSED };
            if !map(frame, flags | OWNED) {
                memory::deallocate_frame(frame);
                return REFUSED;
            }
            return (Touch::Mapped, true);
        }
    }
    let Some(r) = s.region(page) else { return REFUSED };
    if let Backing::Section { section, offset, flags, private: false } = &r.backing {
        let index = ((offset + (page - r.base)) / PAGE) as usize;
        let Some(phys) = section.frame(index) else { return REFUSED };
        let _entries = s.private.lock(); // one thread maps it
        if let Some(e) = entry(cr3, page) {
            return (held(e, false), false);
        }
        if r.gone.load(Ordering::Acquire) || !map(PhysFrame::containing_address(x86_64::PhysAddr::new(phys)), *flags) {
            return REFUSED;
        }
        return (Touch::Mapped, true);
    }
    let Some(frame) = zeroed_frame(page) else { return REFUSED };
    let phys = memory::get_phys_mem_offset().as_u64() + frame.start_address().as_u64();
    let bytes = unsafe { core::slice::from_raw_parts_mut(phys as *mut u8, PAGE as usize) };
    let flags = fill(&r, page, bytes);
    // Another thread may have got here while the disk was read.
    let _entries = s.private.lock();
    if let Some(e) = entry(cr3, page) {
        memory::deallocate_frame(frame);
        return (held(e, false), false);
    }
    if r.gone.load(Ordering::Acquire) || !map(frame, flags | OWNED) {
        memory::deallocate_frame(frame);
        return REFUSED;
    }
    (Touch::Mapped, true)
}

/// A frame of zeros for the page at `page`.
fn zeroed_frame(page: u64) -> Option<PhysFrame<Size4KiB>> {
    let Some(frame) = memory::allocate_frame() else {
        crate::serial_println!("[DEMAND] out of memory bringing in {:#x}", page);
        return None;
    };
    let phys = memory::get_phys_mem_offset().as_u64() + frame.start_address().as_u64();
    unsafe { core::ptr::write_bytes(phys as *mut u8, 0, PAGE as usize) };
    Some(frame)
}

/// The contents of `page` into `bytes`; the protection it should have.
fn fill(r: &Region, page: u64, bytes: &mut [u8]) -> PageTableFlags {
    match &r.backing {
        Backing::Section { section, offset, flags, .. } => {
            if let Some(phys) = section.frame(((offset + (page - r.base)) / PAGE) as usize) {
                let src = unsafe { core::slice::from_raw_parts((memory::get_phys_mem_offset().as_u64() + phys) as *const u8, PAGE as usize) };
                bytes.copy_from_slice(src);
            }
            *flags
        }
        Backing::View { file, offset, flags } => {
            let _ = file.read_at(offset + (page - r.base), bytes);
            *flags
        }
        Backing::Image { hold, headers, sections, delta, relocs, linked } => {
            let file = hold.file();
            let rva = (page - r.base) as u32;
            let flags = image_flags(sections, rva, linked.load(Ordering::Acquire));
            if rva < *headers {
                let n = (*headers - rva).min(PAGE as u32) as usize;
                let _ = file.read_at(rva as u64, &mut bytes[..n]);
            }
            for s in sections {
                let span = s.vsize.max(s.raw_size);
                let (lo, hi) = (s.va, s.va.saturating_add(span));
                if rva + PAGE as u32 <= lo || rva >= (hi as u64).next_multiple_of(PAGE) as u32 {
                    continue;
                }
                // Only what's in the file; the rest stays zero.
                let raw = if s.vsize != 0 { s.raw_size.min(s.vsize) } else { s.raw_size };
                let start = lo.max(rva);
                let end = (lo + raw).min(rva + PAGE as u32);
                if start < end {
                    let at = (start - rva) as usize;
                    let from = s.raw_ptr as u64 + (start - lo) as u64;
                    let _ = file.read_at(from, &mut bytes[at..at + (end - start) as usize]);
                }
            }
            if *delta != 0 {
                apply_relocs(file, sections, relocs, *delta, rva, bytes);
            }
            flags
        }
    }
}

/// An image page's protection, from the sections it holds (read-write
/// until the image is linked).
fn image_flags(sections: &[Sec], rva: u32, linked: bool) -> PageTableFlags {
    if !linked {
        return USER | PageTableFlags::WRITABLE;
    }
    let (mut w, mut x) = (false, false);
    for s in sections {
        let span = s.vsize.max(s.raw_size);
        let (lo, hi) = (s.va, s.va.saturating_add(span));
        if rva + PAGE as u32 <= lo || rva >= (hi as u64).next_multiple_of(PAGE) as u32 {
            continue;
        }
        w |= s.chars & SCN_MEM_WRITE != 0;
        x |= s.chars & (SCN_MEM_EXECUTE | SCN_CNT_CODE) != 0;
    }
    let mut flags = USER;
    if w {
        flags |= PageTableFlags::WRITABLE;
    }
    if !x {
        flags |= PageTableFlags::NO_EXECUTE;
    }
    flags
}

/// The PAGE_* protection the page of an image or view at `addr` has (in the
/// active address space), or will have when it's brought in. None: nothing
/// is there.
pub fn page_protection(addr: u64) -> Option<u32> {
    use crate::nt::memory::{flags_to_protect, PAGE_GUARD};
    let page = addr & !(PAGE - 1);
    if let Some(e) = entry(address_space::active(), page) {
        let flags = e.flags();
        if flags.contains(GUARDED) {
            return Some(flags_to_protect(flags | PageTableFlags::PRESENT) | PAGE_GUARD);
        }
        return Some(flags_to_protect(flags));
    }
    let r = current()?.region(page)?;
    Some(flags_to_protect(match &r.backing {
        Backing::View { flags, .. } | Backing::Section { flags, .. } => *flags,
        Backing::Image { sections, linked, .. } => image_flags(sections, (page - r.base) as u32, linked.load(Ordering::Acquire)),
    }))
}

/// The file whose pages are at `addr` in the active address space, if any.
pub fn mapped_file(addr: u64) -> Option<alloc::string::String> {
    let r = current()?.region(addr)?;
    match &r.backing {
        Backing::Image { hold, .. } => Some(hold.path()),
        Backing::View { file, .. } => Some(file.path()),
        Backing::Section { section, .. } => section.file.as_ref().map(|f| f.path()),
    }
}

/// PSAPI_WORKING_SET_EX_BLOCK for the page at `addr` in the active address
/// space: valid (bit 0) if it's in memory now, how many share it (1-3), its
/// protection (4-14), and whether it's shareable (15). 0 if it isn't there.
pub fn working_set_page(addr: u64) -> u64 {
    if addr >= memory::USER_HALF_END {
        return 0;
    }
    let page = addr & !(PAGE - 1);
    let flags = match (entry(address_space::active(), page), memory::large_page_at(page)) {
        (Some(e), _) => e.flags(),
        (None, Some((_, flags))) => flags,
        (None, None) => return 0,
    };
    if !flags.contains(USER) {
        return 0;
    }
    // Images and file views are copied into each process; only a section's
    // pages are the same ones everywhere.
    let shared = !flags.contains(OWNED)
        && current().and_then(|s| s.region(page)).is_some_and(|r| matches!(r.backing, Backing::Section { .. }));
    1 | 1 << 1 | (crate::nt::memory::flags_to_protect(flags) as u64 & 0x7FF) << 4 | (shared as u64) << 15
}

fn rva_to_file(sections: &[Sec], rva: u32) -> Option<u64> {
    sections.iter().find(|s| rva >= s.va && rva < s.va + s.raw_size).map(|s| s.raw_ptr as u64 + (rva - s.va) as u64)
}

/// Walk the relocation table once for where each page's entries are.
fn index_relocs(file: &SharedFile, sections: &[Sec], dir: Option<(u32, u32)>) -> BTreeMap<u32, (u64, u32)> {
    let mut index = BTreeMap::new();
    let Some((rva, size)) = dir else { return index };
    let Some(start) = rva_to_file(sections, rva) else { return index };
    let mut off = 0u64;
    while off + 8 <= size as u64 {
        let mut h = [0u8; 8];
        if !matches!(file.read_at(start + off, &mut h), Ok(8)) {
            break;
        }
        let page = u32::from_le_bytes(h[0..4].try_into().unwrap());
        let block = u32::from_le_bytes(h[4..8].try_into().unwrap());
        if block < 8 {
            break;
        }
        index.insert(page, (start + off + 8, (block - 8) / 2));
        off += block as u64;
    }
    index
}

fn apply_relocs(file: &SharedFile, sections: &[Sec], relocs: &BTreeMap<u32, (u64, u32)>, delta: u64, rva: u32, bytes: &mut [u8]) {
    const HIGHLOW: u16 = 3;
    const DIR64: u16 = 10;
    if let Some(&(at, n)) = relocs.get(&rva) {
        for e in entries(file, at, n) {
            let off = (e & 0xFFF) as usize;
            match e >> 12 {
                DIR64 if off + 8 <= bytes.len() => {
                    let v = u64::from_le_bytes(bytes[off..off + 8].try_into().unwrap()).wrapping_add(delta);
                    bytes[off..off + 8].copy_from_slice(&v.to_le_bytes());
                }
                // Starts here and ends on the next page: this page's part.
                DIR64 => {
                    if let Some(v) = moved_value(file, sections, rva + off as u32, delta) {
                        let n = bytes.len() - off;
                        bytes[off..].copy_from_slice(&v.to_le_bytes()[..n]);
                    }
                }
                HIGHLOW if off + 4 <= bytes.len() => {
                    let v = u32::from_le_bytes(bytes[off..off + 4].try_into().unwrap()).wrapping_add(delta as u32);
                    bytes[off..off + 4].copy_from_slice(&v.to_le_bytes());
                }
                _ => {}
            }
        }
    }
    // Started on the page before and ends on this one: this page's part.
    if rva >= PAGE as u32 {
        if let Some(&(at, n)) = relocs.get(&(rva - PAGE as u32)) {
            for e in entries(file, at, n) {
                let off = (e & 0xFFF) as usize;
                if e >> 12 == DIR64 && off + 8 > PAGE as usize {
                    if let Some(v) = moved_value(file, sections, rva - PAGE as u32 + off as u32, delta) {
                        let n = off + 8 - PAGE as usize;
                        bytes[..n].copy_from_slice(&v.to_le_bytes()[8 - n..]);
                    }
                }
            }
        }
    }
}

/// A value that crosses a page, read whole from the file and moved.
fn moved_value(file: &SharedFile, sections: &[Sec], rva: u32, delta: u64) -> Option<u64> {
    let mut b = [0u8; 8];
    let from = rva_to_file(sections, rva)?;
    matches!(file.read_at(from, &mut b), Ok(8)).then(|| u64::from_le_bytes(b).wrapping_add(delta))
}

fn entries(file: &SharedFile, at: u64, n: u32) -> Vec<u16> {
    let mut raw = alloc::vec![0u8; n as usize * 2];
    let _ = file.read_at(at, &mut raw);
    raw.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect()
}
