// =============================================================================
// VEILOS: pages on demand (WIN32_DESIGN.md, S1 and "Virtual memory")
// =============================================================================
//
// A program image or a section view is a `Region` of an address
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
// An image's pages are read once, for every process that has it at the same
// place (`SharedImage`): those it can't write to are the same frames in all of
// them, and one it can, or that VirtualProtect makes writable, is copied when
// it's touched. A view of a file maps the file's own pages (nt/file.rs).

use alloc::collections::BTreeMap;
use alloc::sync::{Arc, Weak};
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

/// An image at one place in memory, for every process that has it there: its
/// pages as they are before a program changes them, relocated.
struct SharedImage {
    hold: ImageHold,
    headers: u32,
    sections: Vec<Sec>,
    /// How far the image moved from its preferred base.
    delta: u64,
    /// Empty if the image didn't move.
    relocs: Relocs,
    /// Frames by page RVA.
    pages: Mutex<BTreeMap<u32, u64>>,
    /// Held while pages are read, so each is read once.
    reading: Mutex<()>,
}

/// Those there are, while any process has them.
static IMAGES: Mutex<Vec<Weak<SharedImage>>> = Mutex::new(Vec::new());

/// Pages read from an image's file at a time: programs run on to the next
/// ones, and one large read takes hardly longer than a small one.
const CLUSTER: u32 = 16;

impl SharedImage {
    /// The parts of the page at `rva` that are in the file: (where in the
    /// page, where in the file, how many bytes).
    fn in_file(&self, rva: u32) -> impl Iterator<Item = (usize, u64, usize)> + '_ {
        let headers = (rva < self.headers).then(|| (0, rva as u64, self.headers.saturating_sub(rva).min(PAGE as u32) as usize));
        headers.into_iter().chain(self.sections.iter().filter_map(move |s| {
            // Only what's in the file; the rest is zero.
            let raw = if s.vsize != 0 { s.raw_size.min(s.vsize) } else { s.raw_size };
            let start = s.va.max(rva);
            let end = s.va.saturating_add(raw).min(rva + PAGE as u32);
            (start < end).then(|| ((start - rva) as usize, s.raw_ptr as u64 + (start - s.va) as u64, (end - start) as usize))
        }))
    }

    /// The frame with the page at `rva`, read now if it isn't yet, with those
    /// after it. None: memory is out.
    fn frame(&self, rva: u32) -> Option<u64> {
        if let Some(&phys) = self.pages.lock().get(&rva) {
            return Some(phys);
        }
        let _reading = self.reading.lock();
        let run = {
            let pages = self.pages.lock();
            if let Some(&phys) = pages.get(&rva) {
                return Some(phys);
            }
            // Those that follow it in the file and in memory, to the end of
            // the cluster.
            let from = self.in_file(rva).next();
            (1..CLUSTER - rva / PAGE as u32 % CLUSTER)
                .take_while(|i| {
                    let next = rva + i * PAGE as u32;
                    !pages.contains_key(&next) && matches!((from, self.in_file(next).next()), (Some((0, a, 4096)), Some((0, b, _))) if a + *i as u64 * PAGE == b)
                })
                .count() as u32
                + 1
        };
        let mut data = alloc::vec![0u8; (run as u64 * PAGE) as usize];
        let file = self.hold.file();
        if run > 1 {
            let at = self.in_file(rva).next().map_or(0, |f| f.1);
            let _ = file.read_at(at, &mut data);
        }
        let mut first = None;
        for i in 0..run {
            let page = rva + i * PAGE as u32;
            let bytes = &mut data[(i as u64 * PAGE) as usize..][..PAGE as usize];
            if run == 1 {
                for (at, from, n) in self.in_file(page) {
                    let _ = file.read_at(from, &mut bytes[at..at + n]);
                }
            } else {
                // The read went on past what's the image's on its last page;
                // and a page can hold two sections' ends.
                let mut parts = self.in_file(page);
                let end = parts.next().map_or(0, |f| f.0 + f.2);
                bytes[end..].fill(0);
                for (at, from, n) in parts {
                    let _ = file.read_at(from, &mut bytes[at..at + n]);
                }
            }
            if self.delta != 0 {
                apply_relocs(file, &self.sections, &self.relocs, self.delta, page, bytes);
            }
            let Some(frame) = memory::allocate_frame() else { break };
            let phys = frame.start_address().as_u64();
            frame_bytes(phys).copy_from_slice(bytes);
            self.pages.lock().insert(page, phys);
            first.get_or_insert(phys);
        }
        first
    }
}

impl Drop for SharedImage {
    fn drop(&mut self) {
        for &phys in self.pages.lock().values() {
            memory::deallocate_frame(PhysFrame::containing_address(x86_64::PhysAddr::new(phys)));
        }
    }
}

#[allow(clippy::mut_from_ref)]
fn frame_bytes(phys: u64) -> &'static mut [u8] {
    unsafe { core::slice::from_raw_parts_mut((memory::get_phys_mem_offset().as_u64() + phys) as *mut u8, PAGE as usize) }
}

enum Backing {
    Image {
        image: Arc<SharedImage>,
        /// Linked: pages take their sections' protection, not read-write.
        linked: AtomicBool,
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
    /// What was last done to private memory, for `tell`: (what, start, end,
    /// protection, when, thread). Kept in the test rig's builds only.
    #[cfg(feature = "autorun")]
    history: Mutex<alloc::collections::VecDeque<(char, u64, u64, u32, u64, u32)>>,
}

/// Remember that [start, end) of `s` was committed (C), decommitted (D),
/// discarded (R) or given another protection (P).
#[cfg(not(feature = "autorun"))]
fn note(_: &Space, _: char, _: u64, _: u64, _: u32) {}
#[cfg(feature = "autorun")]
fn note(s: &Space, kind: char, start: u64, end: u64, protect: u32) {
    let mut h = s.history.lock();
    if h.len() == 8192 { h.pop_front(); }
    h.push_back((kind, start, end, protect, crate::arch::time::now_ms(), crate::nt::user::current_tid()));
}

/// Log what's at `addr`, which a program couldn't touch, and what was last
/// done to it.
#[cfg(feature = "autorun")]
pub fn tell(addr: u64) {
    let Some(s) = current() else { return };
    let page = addr & !(PAGE - 1);
    let run = s.private.lock().get(page);
    let e = entry(address_space::active(), page).map(|e| (e.addr().as_u64(), e.flags().bits()));
    crate::serial_println!("[DEMAND] {:#x}: run {:x?} entry {:x?} now {} tid {} committed {} MiB of {}", addr, run, e, crate::arch::time::now_ms(), crate::nt::user::current_tid(), commit::committed() >> 20, commit::limit() >> 20);
    let h: Vec<_> = s.history.lock().iter().rev().filter(|h| h.1 <= page && page < h.2).take(12).copied().collect();
    for (k, a, b, p, ms, tid) in h {
        crate::serial_println!("[DEMAND]   {} {:#x}..{:#x} protect {:#x} at {} by {}", k, a, b, p, ms, tid);
    }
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
            Backing::Image { image, .. } => image.hold.file(),
            Backing::Section { section, flags, .. } if !flags.contains(PageTableFlags::NO_EXECUTE) => match &section.file {
                Some(f) => f.file(),
                None => continue,
            },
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
    let there = |images: &Vec<Weak<SharedImage>>| images.iter().filter_map(Weak::upgrade).find(|i| i.delta == delta && Arc::ptr_eq(i.hold.file(), &file));
    let known = there(&IMAGES.lock());
    let image = known.unwrap_or_else(|| {
        let relocs = if delta != 0 { Relocs::read(&file, &sections, reloc_dir) } else { Relocs::default() };
        let new = Arc::new(SharedImage {
            hold: ImageHold::new(file.clone()),
            headers,
            sections,
            delta,
            relocs,
            pages: Mutex::new(BTreeMap::new()),
            reading: Mutex::new(()),
        });
        let mut images = IMAGES.lock();
        // (Unless another process got here first meanwhile.)
        there(&images).unwrap_or_else(|| {
            images.retain(|i| i.strong_count() != 0);
            images.push(Arc::downgrade(&new));
            new
        })
    });
    add(base, size, Backing::Image { image, linked: AtomicBool::new(false) });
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

/// A view of `section` at `base` (in the active address space).
pub fn add_section_view(base: u64, size: u64, section: Arc<crate::nt::objects::SectionObject>, offset: u64, flags: PageTableFlags, private: bool) {
    add(base, size, Backing::Section { section, offset, flags, private });
}

/// Take away the section view at `base`: its pages are unmapped (a private
/// copy freed, the section's own left to it). Its size.
pub fn remove_section_view(base: u64) -> Option<u64> {
    remove(base, |r| r.base == base && matches!(r.backing, Backing::Section { .. })).map(|r| r.1)
}

/// The section view holding `addr` in the active address space: its section,
/// and where in that `addr` is, and the view's end.
pub fn section_at(addr: u64) -> Option<(Arc<crate::nt::objects::SectionObject>, u64, u64)> {
    let r = current()?.region(addr)?;
    match &r.backing {
        Backing::Section { section, offset, .. } => Some((section.clone(), offset + (addr - r.base), offset + r.size)),
        _ => None,
    }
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
        crate::serial_println!("[DEMAND] commit refused {:#x}..{:#x}: {} MiB of {}", start, end, commit::committed() >> 20, commit::limit() >> 20);
        return false;
    }
    note(&s, 'C', start, end, protect);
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
    note(&s, 'D', start, end, 0);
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
    note(&s, 'P', start, end, new);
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
    note(&s, 'R', start, end, 0);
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
/// have been brought in. False, and no change, if memory for copies is out.
#[must_use]
pub fn protect_mapped(start: u64, end: u64, new: u32, image: bool) -> bool {
    use crate::nt::memory::{PAGE_EXECUTE_WRITECOPY, PAGE_WRITECOPY};
    let Some(s) = current() else { return false };
    let cr3 = address_space::active();
    let _entries = s.private.lock();
    let mut enough = true;
    let write_copy = matches!(new & 0xFF, PAGE_WRITECOPY | PAGE_EXECUTE_WRITECOPY);
    let writes = write_copy || matches!(new & 0xFF, 0x04 | 0x40);
    if write_copy || image && writes {
        // Writes to a section's own pages, or an image's, would reach
        // everyone who has it.
        address_space::for_each_entry(cr3, start, end, |_, e| {
            if !e.flags().contains(OWNED) {
                let Some(copy) = memory::allocate_frame() else {
                    enough = false;
                    return false;
                };
                frame_bytes(copy.start_address().as_u64()).copy_from_slice(frame_bytes(e.addr().as_u64()));
                let flags = e.flags() | OWNED;
                e.set_addr(copy.start_address(), flags);
            }
            true
        });
        let _ = address_space::flush_everywhere(cr3);
    }
    if !enough {
        return false;
    }
    // The page is this process's own already, so copying on write is writing.
    let new = match new & 0xFF {
        PAGE_WRITECOPY => new & !0xFF | 0x04,
        PAGE_EXECUTE_WRITECOPY => new & !0xFF | 0x40,
        _ => new,
    };
    set_entries(cr3, start, end, new);
    true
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
    // A page of an image that can't be written to is everyone's.
    if let Backing::Image { image, linked } = &r.backing {
        let rva = (page - r.base) as u32;
        let flags = image_flags(&image.sections, rva, linked.load(Ordering::Acquire));
        if !flags.contains(PageTableFlags::WRITABLE) {
            let Some(phys) = image.frame(rva) else { return REFUSED };
            let _entries = s.private.lock();
            if let Some(e) = entry(cr3, page) {
                return (held(e, false), false);
            }
            if r.gone.load(Ordering::Acquire) || !map(PhysFrame::containing_address(x86_64::PhysAddr::new(phys)), flags) {
                return REFUSED;
            }
            return (Touch::Mapped, true);
        }
    }
    let Some(frame) = zeroed_frame(page) else { return REFUSED };
    let bytes = frame_bytes(frame.start_address().as_u64());
    let Some(flags) = fill(&r, page, bytes) else {
        memory::deallocate_frame(frame);
        return REFUSED;
    };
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

/// This process's own copy of `page` into `bytes`; the protection it should
/// have. None: memory is out.
fn fill(r: &Region, page: u64, bytes: &mut [u8]) -> Option<PageTableFlags> {
    match &r.backing {
        Backing::Section { section, offset, flags, .. } => {
            let phys = section.frame(((offset + (page - r.base)) / PAGE) as usize)?;
            bytes.copy_from_slice(frame_bytes(phys));
            Some(*flags)
        }
        Backing::Image { image, linked } => {
            let rva = (page - r.base) as u32;
            // (Zeros need no copy.)
            if image.in_file(rva).next().is_some() {
                bytes.copy_from_slice(frame_bytes(image.frame(rva)?));
            }
            Some(image_flags(&image.sections, rva, linked.load(Ordering::Acquire)))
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
        Backing::Section { flags, .. } => *flags,
        Backing::Image { image, linked } => image_flags(&image.sections, (page - r.base) as u32, linked.load(Ordering::Acquire)),
    }))
}

/// The file whose pages are at `addr` in the active address space, if any.
pub fn mapped_file(addr: u64) -> Option<alloc::string::String> {
    let r = current()?.region(addr)?;
    match &r.backing {
        Backing::Image { image, .. } => Some(image.hold.path()),
        Backing::Section { section, .. } => section.file.as_ref().map(|f| f.file().path()),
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
    // A section's pages and an image's, but for the copies.
    let shared = !flags.contains(OWNED) && current().and_then(|s| s.region(page)).is_some();
    1 | 1 << 1 | (crate::nt::memory::flags_to_protect(flags) as u64 & 0x7FF) << 4 | (shared as u64) << 15
}

fn rva_to_file(sections: &[Sec], rva: u32) -> Option<u64> {
    sections.iter().find(|s| rva >= s.va && rva < s.va + s.raw_size).map(|s| s.raw_ptr as u64 + (rva - s.va) as u64)
}

/// An image's relocation table, kept while the image is: every page brought
/// in needs its own entries and those of the page before it, and reading them
/// from the file each time made thousands of small reads of a large image.
#[derive(Default)]
struct Relocs {
    table: Vec<u8>,
    /// Per page RVA: where its entries start in the table, and how many bytes.
    index: BTreeMap<u32, (usize, usize)>,
}

impl Relocs {
    fn read(file: &SharedFile, sections: &[Sec], dir: Option<(u32, u32)>) -> Relocs {
        let mut r = Relocs::default();
        let Some((rva, size)) = dir else { return r };
        let Some(start) = rva_to_file(sections, rva) else { return r };
        // The header can claim any size: no more than the file has.
        let size = (size as u64).min(file.len().saturating_sub(start)) as usize;
        if r.table.try_reserve_exact(size).is_err() {
            crate::serial_println!("[DEMAND] no memory for a relocation table of {} KiB", size / 1024);
            return r;
        }
        r.table.resize(size, 0);
        let got = file.read_at(start, &mut r.table).unwrap_or(0);
        r.table.truncate(got);
        let mut off = 0;
        while let Some(h) = r.table.get(off..off + 8) {
            let page = u32::from_le_bytes(h[0..4].try_into().unwrap());
            let block = u32::from_le_bytes(h[4..8].try_into().unwrap()) as usize;
            if block < 8 {
                break;
            }
            let end = (off + block).min(r.table.len());
            r.index.insert(page, (off + 8, (end - off - 8) & !1));
            off += block;
        }
        r
    }

    /// The entries of the page at `rva`: type << 12 | offset in the page.
    fn of(&self, rva: u32) -> impl Iterator<Item = u16> + '_ {
        let (at, n) = self.index.get(&rva).copied().unwrap_or((0, 0));
        self.table[at..at + n].chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]]))
    }
}

fn apply_relocs(file: &SharedFile, sections: &[Sec], relocs: &Relocs, delta: u64, rva: u32, bytes: &mut [u8]) {
    const HIGHLOW: u16 = 3;
    const DIR64: u16 = 10;
    for e in relocs.of(rva) {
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
    // Started on the page before and ends on this one: this page's part.
    let Some(before) = rva.checked_sub(PAGE as u32) else { return };
    for e in relocs.of(before) {
        let off = (e & 0xFFF) as usize;
        if e >> 12 == DIR64 && off + 8 > PAGE as usize {
            if let Some(v) = moved_value(file, sections, before + off as u32, delta) {
                let n = off + 8 - PAGE as usize;
                bytes[..n].copy_from_slice(&v.to_le_bytes()[8 - n..]);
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
