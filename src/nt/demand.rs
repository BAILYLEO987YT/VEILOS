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
use crate::exec::image::{self, index_relocs, Relocs, Sec};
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
/// And: the program was given both writing and running here, and has one of
/// them at a time (`Space::either`). The other's fault swaps them (`swap`).
pub const EITHER: PageTableFlags = PageTableFlags::BIT_11;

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
    /// What each held when it was read: nobody may write to them.
    #[cfg(feature = "autorun")]
    sums: Mutex<BTreeMap<u32, u64>>,
    /// Held while pages are read, so each is read once.
    reading: Mutex<()>,
}

/// Those there are, while any process has them.
static IMAGES: Mutex<Vec<Weak<SharedImage>>> = Mutex::new(Vec::new());

/// Pages read from an image's file at a time: programs run on to the next
/// ones, and one large read takes hardly longer than a small one.
const CLUSTER: u32 = 16;

impl SharedImage {
    fn in_file(&self, rva: u32) -> impl Iterator<Item = (usize, u64, usize)> + '_ {
        image::in_file(self.headers, &self.sections, rva)
    }

    /// The frame with the page at `rva`, read now if it isn't yet, with those
    /// after it. None: memory is out.
    fn frame(&self, rva: u32) -> Option<u64> {
        if let Some(&phys) = self.pages.lock().get(&rva) {
            #[cfg(feature = "autorun")]
            if self.sums.lock().get(&rva).is_some_and(|&s| s != sum(phys)) {
                crate::serial_println!("[CHECK] page {:#x} of {} changed, which every program shares", rva, self.hold.path());
            }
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
                    let Some(next) = rva.checked_add(i * PAGE as u32) else { return false };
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
                image::fill_page(&**file, self.headers, &self.sections, self.delta, &self.relocs, page, bytes);
            } else {
                // The read went on past what's the image's on its last page;
                // and a page can hold two sections' ends.
                let mut parts = self.in_file(page);
                let end = parts.next().map_or(0, |f| f.0 + f.2);
                bytes[end..].fill(0);
                for (at, from, n) in parts {
                    let _ = file.read_at(from, &mut bytes[at..at + n]);
                }
                if self.delta != 0 {
                    image::apply_relocs(&**file, &self.sections, &self.relocs, self.delta, page, bytes);
                }
            }
            let Some(frame) = memory::allocate_frame() else { break };
            let phys = frame.start_address().as_u64();
            frame_bytes(phys).copy_from_slice(bytes);
            #[cfg(feature = "autorun")]
            self.sums.lock().insert(page, sum(phys));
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

#[cfg(feature = "autorun")]
fn sum(phys: u64) -> u64 {
    frame_bytes(phys).chunks_exact(8).fold(0, |s: u64, b| (s ^ u64::from_le_bytes(b.try_into().unwrap())).wrapping_mul(0x9E37_79B9_7F4A_7C15).rotate_left(23))
}

#[allow(clippy::mut_from_ref)]
fn frame_bytes(phys: u64) -> &'static mut [u8] {
    unsafe { core::slice::from_raw_parts_mut((memory::get_phys_mem_offset().as_u64() + phys) as *mut u8, PAGE as usize) }
}

/// What an image is there for.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum ImageUse {
    /// The loader's: it stays until the program ends.
    Module,
    /// A view of its section.
    View,
    /// One that's only to be read (SEC_IMAGE_NO_EXECUTE).
    DataView,
}

enum Backing {
    Image {
        image: Arc<SharedImage>,
        /// Linked: pages take their sections' protection, not read-write.
        linked: AtomicBool,
        what: ImageUse,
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
    /// The most that may be committed here (its job's limit, nt/job.rs);
    /// 0: no limit of its own.
    most: AtomicU64,
    /// Memory comes up front (perf.memory, native/grants.rs): private memory
    /// as it's committed, and the rest at the next fault (`pending`).
    up_front: AtomicBool,
    /// Bring in everything there is at the next fault.
    pending: AtomicBool,
    /// Memory asked for as writable and executable is only ever one of them
    /// at a time (W^X, security/mode.rs).
    either: AtomicBool,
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
    // Not a program's to touch. Nor has the last page an end to look up to.
    if addr >= memory::USER_HALF_END {
        crate::serial_println!("[DEMAND] {:#x}: not in a program's half", addr);
        return;
    }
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

/// Address spaces with regions here (sys/counters.rs).
pub fn space_count() -> usize { SPACES.lock().len() }

fn space(cr3: u64) -> Arc<Space> {
    SPACES.lock().entry(cr3).or_default().clone()
}

fn current() -> Option<Arc<Space>> {
    SPACES.lock().get(&address_space::active()).cloned()
}

/// From now on, memory of the address space at `cr3` that's to be writable and
/// executable is one of them at a time, whichever it's used for.
pub fn set_either(cr3: u64) {
    space(cr3).either.store(true, Ordering::Release);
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
    (memory::total_frame_count() / 32).max(4096) + memory::left_for_heap()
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
        if memory::available_frame_count() < reserve_frames() {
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
            Backing::Image { what: ImageUse::DataView, .. } => continue,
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
/// An image to be `delta` from where it was made to be, and its size. What's
/// needed to relocate it is read from the file here.
pub struct ReadyImage {
    image: Arc<SharedImage>,
    size: u64,
}

impl ReadyImage {
    pub fn size(&self) -> u64 {
        self.size
    }
}

pub fn ready_image(size: u64, file: Arc<SharedFile>, headers: u32, sections: Vec<Sec>, delta: u64, reloc_dir: Option<(u32, u32)>) -> ReadyImage {
    let there = |images: &Vec<Weak<SharedImage>>| images.iter().filter_map(Weak::upgrade).find(|i| i.delta == delta && Arc::ptr_eq(i.hold.file(), &file));
    let known = there(&IMAGES.lock());
    let image = known.unwrap_or_else(|| {
        let relocs = if delta != 0 { index_relocs(&*file, &sections, reloc_dir) } else { Relocs::default() };
        let new = Arc::new(SharedImage {
            hold: ImageHold::new(file.clone()),
            headers,
            sections,
            delta,
            relocs,
            pages: Mutex::new(BTreeMap::new()),
            #[cfg(feature = "autorun")]
            sums: Mutex::new(BTreeMap::new()),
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
    ReadyImage { image, size }
}

/// Put an image at `base` of the active address space, for which it was made
/// ready.
pub fn add_ready_image(what: ImageUse, base: u64, ready: ReadyImage) {
    // (Nobody links a view.)
    add(base, ready.size, Backing::Image { image: ready.image, linked: AtomicBool::new(what != ImageUse::Module), what });
}

impl image::ImageFile for SharedFile {
    fn read_at(&self, off: u64, buf: &mut [u8]) -> Option<usize> {
        SharedFile::read_at(self, off, buf).ok()
    }
    fn turn(&self) {
        crate::sched::kthread::turn();
    }
}

/// All images linked: their pages take their real protection, those that are
/// in now (the rest of a large image isn't looked at, page by page), the
/// others when they come in. (Images linked before are the program's by now:
/// what VirtualProtect did to them stays.)
pub fn images_linked() {
    let Some(s) = current() else { return };
    let cr3 = address_space::active();
    let regions: Vec<Arc<Region>> = s.regions.lock().values().cloned().collect();
    let mut changed = false;
    for r in regions {
        let Backing::Image { image, linked, what } = &r.backing else { continue };
        let _entries = s.private.lock();
        if linked.swap(true, Ordering::AcqRel) {
            continue;
        }
        address_space::for_each_entry(cr3, r.base, r.base + r.size, |at, e| {
            // Whose the page is stays as it was.
            let owned = e.flags() & OWNED;
            e.set_flags(image_flags(&image.sections, (at - r.base) as u32, true, *what) | owned);
            changed = true;
            true
        });
    }
    if changed {
        let _ = address_space::flush_everywhere(cr3);
    }
}

/// A view of `section` at `base` (in the active address space).
pub fn add_section_view(base: u64, size: u64, section: Arc<crate::nt::objects::SectionObject>, offset: u64, flags: PageTableFlags, private: bool) {
    add(base, size, Backing::Section { section, offset, flags, private });
}

/// Take away the section view at `base`, an image's too: its pages are unmapped
/// (a private copy freed, the section's own left to it). Its size.
pub fn remove_section_view(base: u64) -> Option<u64> {
    remove(base, |r| r.base == base && !matches!(r.backing, Backing::Image { what: ImageUse::Module, .. })).map(|r| r.1)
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
/// every page brought in. A large program has many: others have their turns
/// meanwhile, so the caller holds no spinlock.
pub fn release_active() {
    let cr3 = address_space::active();
    let Some(s) = SPACES.lock().remove(&cr3) else { return };
    let turn = crate::sched::kthread::turn;
    let large = {
        let mut runs = s.private.lock();
        commit::uncharge(runs.clear(0, memory::USER_HALF_END));
        take_large(cr3, 0, memory::USER_HALF_END)
    };
    for phys in large {
        free_large(phys);
        turn();
    }
    let mut from = Some(0);
    while let Some(at) = from {
        let entries = s.private.lock();
        from = take_batch(cr3, at, memory::USER_HALF_END, true);
        drop(entries);
        turn();
    }
    let regions = core::mem::take(&mut *s.regions.lock());
    for r in regions.into_values() {
        let_go(r);
        turn();
    }
}

/// Drop `r`, and what's kept of its image if no other process has it: many
/// pages, so with turns (which `SharedImage`'s own drop can't give, as that
/// may be under a lock).
fn let_go(r: Arc<Region>) {
    let Some(Backing::Image { image, .. }) = Arc::into_inner(r).map(|r| r.backing) else { return };
    let Some(mut image) = Arc::into_inner(image) else { return };
    for (i, phys) in core::mem::take(image.pages.get_mut()).into_values().enumerate() {
        // More often than for others: freeing a page whose code has run can
        // take up to 1 ms in QEMU (TCG).
        if i % 16 == 0 {
            crate::sched::kthread::turn();
        }
        memory::deallocate_frame(PhysFrame::containing_address(x86_64::PhysAddr::new(phys)));
    }
}

/// Pages are taken away a batch at a time: none may go to anyone else while a
/// CPU remembers it, and asking them all once a page would take for ever.
const BATCH: usize = 512;

/// Clear the page-table entries in [start, end) (only those of the address
/// space's own pages, if `owned_only`) and free those pages. The caller holds
/// the space's `private` lock, or nothing else can use the space.
fn take_pages(cr3: u64, start: u64, end: u64, owned_only: bool) {
    take_large(cr3, start, end).into_iter().for_each(free_large);
    let mut from = Some(start);
    while let Some(at) = from {
        from = take_batch(cr3, at, end, owned_only);
    }
}

/// `take_pages` for the 2 MiB pages (perf.memory), which come first: those to
/// free now (`free_large`). `split` has split any that's only partly in the
/// range.
fn take_large(cr3: u64, start: u64, end: u64) -> Vec<u64> {
    let mut large: Vec<u64> = Vec::new();
    address_space::for_each_large(cr3, start, end, |at, e| {
        if at >= start && at + memory::LARGE_PAGE <= end && e.flags().contains(OWNED) {
            large.push(e.addr().as_u64());
            e.set_unused();
        }
    });
    if !large.is_empty() && !address_space::flush_everywhere(cr3) {
        large.clear(); // Lost, rather than shared with whoever is next.
    }
    large
}

fn free_large(phys: u64) {
    memory::deallocate_contiguous(PhysFrame::containing_address(x86_64::PhysAddr::new(phys)), (memory::LARGE_PAGE / PAGE) as usize);
}

/// `take_pages` for the next batch of 4 KiB pages: where it goes on, if it
/// isn't done.
fn take_batch(cr3: u64, start: u64, end: u64, owned_only: bool) -> Option<u64> {
    let mut frames: Vec<PhysFrame<Size4KiB>> = Vec::new();
    let mut cleared = false;
    let next = address_space::for_each_entry(cr3, start, end, |_, e| {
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
    for f in frames {
        memory::deallocate_frame(f);
    }
    next
}

// -----| private memory |-----
//
// In the active address space. The VAD (nt/memory.rs) has checked that the
// range is whole pages inside one private allocation.

/// The entry flags for a page with `protect`. A page that can't be touched
/// for now keeps its place in the tables, without PRESENT. One of `s` that may
/// be written to and run starts out writable: code is written before it's run.
fn entry_flags(s: &Space, protect: u32) -> PageTableFlags {
    let mut flags = crate::nt::memory::nt_protect_to_page_flags(protect);
    if flags.contains(PageTableFlags::WRITABLE) && !flags.contains(PageTableFlags::NO_EXECUTE) && s.either.load(Ordering::Acquire) {
        flags |= PageTableFlags::NO_EXECUTE | EITHER;
    }
    if protect & crate::nt::memory::PAGE_GUARD != 0 {
        return (flags - PageTableFlags::PRESENT) | GUARDED;
    }
    flags
}

/// Give the pages already in [start, end) the protection `protect`, on every
/// CPU. The caller holds the space's `private` lock.
fn set_entries(s: &Space, cr3: u64, start: u64, end: u64, protect: u32) {
    let flags = entry_flags(s, protect);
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

/// Would `more` bytes take `s` past its limit? (Its job is told.)
fn over(s: &Space, runs: &Runs, more: u64) -> bool {
    let most = s.most.load(Ordering::Acquire);
    let over = most != 0 && more != 0 && runs.total().saturating_add(more) > most;
    if over {
        crate::nt::job::over_memory();
    }
    over
}

/// Let the address space at `cr3` commit no more than `most` bytes (0: as
/// many as there are). What it has already, it keeps.
pub fn set_most(cr3: u64, most: u64) {
    space(cr3).most.store(most, Ordering::Release);
}

/// Commit [start, end) with `protect`. Pages already committed keep their
/// contents and take the protection. False if that's more memory than there is.
pub fn commit(start: u64, end: u64, protect: u32) -> bool {
    let cr3 = address_space::active();
    let s = space(cr3);
    let mut runs = s.private.lock();
    let more = end - start - runs.committed_in(start, end);
    if over(&s, &runs, more) {
        return false;
    }
    if !commit::charge(more) {
        crate::serial_println!("[DEMAND] commit refused {:#x}..{:#x}: {} MiB of {}", start, end, commit::committed() >> 20, commit::limit() >> 20);
        return false;
    }
    note(&s, 'C', start, end, protect);
    runs.set(start, end, protect);
    set_entries(&s, cr3, start, end, protect);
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
        let more = end - start - runs.committed_in(start, end);
        if over(&s, &runs, more) || !commit::charge(more) {
            return None;
        }
        runs.set(start, end, protect);
        let flags = entry_flags(&s, protect) | OWNED;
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
    let Some(s) = current() else { return true };
    let all = protect.is_some_and(|p| !entry_flags(&s, p).contains(PageTableFlags::PRESENT));
    let mut which: Vec<u64> = Vec::new();
    address_space::for_each_large(address_space::active(), start, end, |at, _| {
        if all || at < start || at + memory::LARGE_PAGE > end {
            which.push(at);
        }
    });
    if which.is_empty() {
        return true;
    }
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
            set_entries(&s, address_space::active(), start, end, new);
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
    set_entries(&s, address_space::active(), start, end, new);
    Some(old)
}

/// The contents of [start, end) aren't wanted any more: they read as zeros,
/// and take no memory, until written again. What isn't committed has none and
/// stays so: V8 discards the whole of a reserved region at once, and ends the
/// program if that's refused. False without a process.
pub fn discard(start: u64, end: u64) -> bool {
    let Some(s) = current() else { return false };
    let whole = split(start, end, None);
    let _runs = s.private.lock();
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
    set_entries(&s, cr3, start, end, new);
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

/// A page that may be written to and run, one at a time, was used the other
/// way (`run`: an instruction was fetched from it; else it was written to), by
/// the instruction at `rip`: make it that way, on every CPU. True: go on.
/// False: it's not such a page, or the instruction writes to the page it's on,
/// which needs both at once.
pub fn swap(addr: u64, run: bool, rip: u64) -> bool {
    /// No instruction is longer.
    const LONGEST: u64 = 15;
    if addr >= memory::USER_HALF_END {
        return false;
    }
    let page = addr & !(PAGE - 1);
    if !run && rip < page + PAGE && rip.saturating_add(LONGEST) > page {
        return false;
    }
    let Some(s) = current() else { return false };
    let cr3 = address_space::active();
    let _entries = s.private.lock();
    let swapped = |flags: PageTableFlags| {
        flags.contains(PageTableFlags::PRESENT | EITHER).then(|| {
            if run { flags - PageTableFlags::WRITABLE - PageTableFlags::NO_EXECUTE } else { flags | PageTableFlags::WRITABLE | PageTableFlags::NO_EXECUTE }
        })
    };
    let mut done = false;
    let mut turn = |e: &mut PageTableEntry| {
        if let Some(new) = swapped(e.flags()) {
            e.set_flags(new);
            done = true;
        }
    };
    address_space::for_each_large(cr3, page, page + PAGE, |_, e| turn(e));
    address_space::for_each_entry(cr3, page, page + PAGE, |_, e| {
        turn(e);
        true
    });
    if done {
        let _ = address_space::flush_everywhere(cr3);
    }
    done
}

/// Instructions writing to the page they're on, which can't be run and written
/// to at different times: the thread, the page, and whether the program was
/// single-stepping itself. The page is both for that instruction only.
static STEPS: Mutex<Vec<(u32, u64, bool)>> = Mutex::new(Vec::new());
static STEPPING: AtomicU64 = AtomicU64::new(0);
const TRAP: u64 = 0x100;

/// The other case `swap` answers false for: the instruction at `rip` writes to
/// `addr` on its own page. It's let do so, and stops after (`stepped`).
pub fn step(addr: u64, rip: u64, rflags: &mut u64) -> bool {
    let page = addr & !(PAGE - 1);
    if addr >= memory::USER_HALF_END || rip >= page + PAGE || rip.saturating_add(15) <= page {
        return false;
    }
    let Some(s) = current() else { return false };
    let cr3 = address_space::active();
    let tid = unsafe { (*crate::sched::kthread::current_user()).tid };
    let _entries = s.private.lock();
    let mut done = false;
    let mut turn = |e: &mut PageTableEntry| {
        if e.flags().contains(PageTableFlags::PRESENT | EITHER) {
            e.set_flags((e.flags() | PageTableFlags::WRITABLE) - PageTableFlags::NO_EXECUTE);
            done = true;
        }
    };
    address_space::for_each_large(cr3, page, page + PAGE, |_, e| turn(e));
    address_space::for_each_entry(cr3, page, page + PAGE, |_, e| {
        turn(e);
        true
    });
    if !done {
        return false;
    }
    let _ = address_space::flush_everywhere(cr3);
    let mut steps = STEPS.lock();
    // (Its write may go over into the next page, which it's on too.)
    if !steps.iter().any(|&(t, p, _)| (t, p) == (tid, page)) {
        let own = steps.iter().find(|s| s.0 == tid).map_or(*rflags & TRAP != 0, |s| s.2);
        steps.push((tid, page, own));
        STEPPING.store(steps.len() as u64, Ordering::Release);
    }
    *rflags |= TRAP;
    true
}

/// The running thread stopped after an instruction, or before it was done
/// (another fault of its). True: only `step` had it stop.
pub fn stepped(rflags: &mut u64) -> bool {
    if STEPPING.load(Ordering::Acquire) == 0 {
        return false;
    }
    let tid = unsafe { (*crate::sched::kthread::current_user()).tid };
    let mut own = None;
    loop {
        let page = {
            let mut steps = STEPS.lock();
            let Some(i) = steps.iter().position(|s| s.0 == tid) else { break };
            let (_, page, was) = steps.swap_remove(i);
            STEPPING.store(steps.len() as u64, Ordering::Release);
            own = Some(was);
            page
        };
        swap(page, true, 0);
    }
    let Some(own) = own else { return false };
    if !own {
        *rflags &= !TRAP;
    }
    !own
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
            let flags = entry_flags(s, protect);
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
    if let Backing::Image { image, linked, what } = &r.backing {
        let rva = (page - r.base) as u32;
        let flags = image_flags(&image.sections, rva, linked.load(Ordering::Acquire), *what);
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
        Backing::Image { image, linked, what } => {
            let rva = (page - r.base) as u32;
            // (Zeros need no copy.)
            if image.in_file(rva).next().is_some() {
                bytes.copy_from_slice(frame_bytes(image.frame(rva)?));
            }
            Some(image_flags(&image.sections, rva, linked.load(Ordering::Acquire), *what))
        }
    }
}

/// An image page's protection, from the sections it holds (read-write
/// until the image is linked).
fn image_flags(sections: &[Sec], rva: u32, linked: bool, what: ImageUse) -> PageTableFlags {
    if !linked {
        return USER | PageTableFlags::WRITABLE;
    }
    let (mut w, mut x) = (false, false);
    for s in sections {
        if !s.on_page(rva) {
            continue;
        }
        w |= s.chars & SCN_MEM_WRITE != 0;
        x |= s.chars & (SCN_MEM_EXECUTE | SCN_CNT_CODE) != 0;
    }
    let mut flags = USER;
    if w {
        flags |= PageTableFlags::WRITABLE;
    }
    if !x || what == ImageUse::DataView {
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
        Backing::Image { image, linked, what } => image_flags(&image.sections, (page - r.base) as u32, linked.load(Ordering::Acquire), *what),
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

/// Where to write to the page at `addr` of the active address space for
/// NtWriteVirtualMemory, which writes past a page's protection: its physical
/// address. One of an image's pages that every program has becomes this one's
/// own first; a shared view's takes it only if the view can write. (The page
/// has been brought in.)
pub fn for_writing(addr: u64) -> Option<u64> {
    let page = addr & !(PAGE - 1);
    let s = current()?;
    let cr3 = address_space::active();
    let region = s.region(page);
    let _entries = s.private.lock();
    if memory::large_page_at(page).is_some() {
        // (Always this program's own.)
        use x86_64::structures::paging::Translate;
        return unsafe { memory::get_mapper() }.translate_addr(VirtAddr::new(addr)).map(|p| p.as_u64());
    }
    let e = entry(cr3, page).filter(|e| e.flags().contains(USER))?;
    if !e.flags().contains(OWNED) {
        match region.as_ref().map(|r| &r.backing) {
            Some(Backing::Section { .. }) if !e.flags().contains(PageTableFlags::WRITABLE) => return None,
            Some(Backing::Section { .. }) => {}
            _ => {
                let copy = memory::allocate_frame()?;
                frame_bytes(copy.start_address().as_u64()).copy_from_slice(frame_bytes(e.addr().as_u64()));
                let flags = e.flags() | OWNED;
                e.set_addr(copy.start_address(), flags);
                let _ = address_space::flush_everywhere(cr3);
            }
        }
    }
    Some(e.addr().as_u64() + (addr - page))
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
