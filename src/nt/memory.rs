// -----| VEILOS Windows Memory Manager Personality |-----
//
// NT virtual memory on top of the frame allocator and the page tables.
//
//   Each Process owns a VadSpace (Virtual Address Descriptor space): the
//   allocations of its address space, by base address. An allocation is what
//   one VirtualAlloc(MEM_RESERVE), view or image made, and what one
//   VirtualFree(MEM_RELEASE) or unmap takes away.
//
//   Which pages of a private allocation are committed, and each page's
//   protection, are nt/demand.rs's (as runs, nt/commit.rs):
//
//     VirtualAlloc(MEM_RESERVE)   an entry here, and nothing else
//     VirtualAlloc(MEM_COMMIT)    its pages may be touched, and get their
//                                 memory when they are
//     VirtualFree(MEM_DECOMMIT)   they may not, and their memory is freed
//     VirtualFree(MEM_RELEASE)    that for all of it, and the entry goes
//     VirtualProtect              the pages' protection; PAGE_GUARD raises
//                                 STATUS_GUARD_PAGE_VIOLATION once
//
//   Everything here works on the active address space's pages, so a caller
//   acting on another process loads its tables first (address_space::with).
//
//   Views of sections and files, and images, are nt/demand.rs regions; the
//   entry here keeps their range out of VirtualAlloc's way.

#![allow(dead_code)]

use alloc::vec::Vec;
use alloc::sync::Arc;
use alloc::collections::BTreeMap;
use x86_64::structures::paging::PageTableFlags;
use crate::mm::address_space::past_kernel_slot;
use crate::nt::demand;
use crate::nt::objects::{
    SectionObject,
    STATUS_INVALID_PARAMETER, STATUS_NO_MEMORY,
    STATUS_ACCESS_DENIED,
    PAGE_READONLY, PAGE_READWRITE, PAGE_EXECUTE, PAGE_EXECUTE_RW,
};

const STATUS_CONFLICTING_ADDRESSES: u64 = 0xC000_0018;
const STATUS_UNABLE_TO_FREE_VM: u64 = 0xC000_001A;
const STATUS_NOT_COMMITTED: u64 = 0xC000_002D;
const STATUS_SECTION_PROTECTION: u64 = 0xC000_004E;
const STATUS_INVALID_PAGE_PROTECTION: u64 = 0xC000_0045;
const STATUS_PRIVILEGE_NOT_HELD: u64 = 0xC000_0061;
const STATUS_FREE_VM_NOT_AT_BASE: u64 = 0xC000_009F;
const STATUS_MEMORY_NOT_ALLOCATED: u64 = 0xC000_00A0;
const STATUS_COMMITMENT_LIMIT: u64 = 0xC000_012D;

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
/// VirtualAlloc2: room that only VirtualAlloc2 and MapViewOfFile3 can put
/// something in, and doing so.
pub const MEM_RESERVE_PLACEHOLDER: u32 = 0x00040000;
pub const MEM_REPLACE_PLACEHOLDER: u32 = 0x00004000;
/// VirtualFree, with MEM_RELEASE: make one placeholder of several, and leave
/// one where something was (or split one).
const MEM_COALESCE_PLACEHOLDERS: u32 = 1;
pub const MEM_PRESERVE_PLACEHOLDER: u32 = 2;
const MEM_WRITE_WATCH:     u32 = 0x00200000;
const MEM_RESET_UNDO:      u32 = 0x01000000;
const MEM_LARGE_PAGES:     u32 = 0x20000000;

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
    /// Allocation type.
    pub vad_type: VadType,
    /// The protection it was made with (its pages have their own).
    pub alloc_protect: u32,
    /// For Mapped regions: the backing section object.
    pub section: Option<Arc<SectionObject>>,
    /// Offset into the section object's backing buffer.
    pub section_offset: u64,
    /// Private, and nothing yet: a placeholder (MEM_RESERVE_PLACEHOLDER).
    pub placeholder: bool,
}

impl VadEntry {
    pub fn end(&self) -> u64 { self.base + self.size as u64 }

    /// A view of a section, one of an image too. (An image the loader mapped
    /// has no section, and stays.)
    fn is_view(&self) -> bool {
        self.vad_type == VadType::Mapped || self.vad_type == VadType::Image && self.section.is_some()
    }

    pub fn contains(&self, addr: u64) -> bool {
        addr >= self.base && addr < self.end()
    }

    fn new(base: u64, size: usize, vad_type: VadType, protect: u32) -> VadEntry {
        VadEntry { base, size, vad_type, alloc_protect: protect, section: None, section_offset: 0, placeholder: false }
    }
}

// =====================================================================
// -----| VadSpace — the process's virtual address book |-----
// =====================================================================

pub struct VadSpace {
    /// The allocations by base address. They don't overlap.
    entries: BTreeMap<u64, VadEntry>,
    /// The next address the bump allocator will try (grows upward).
    next_alloc: u64,
    /// Where it began (USER_SPACE_START, or above it in Security Mode).
    start: u64,
    /// Everything in it goes below 2 GiB (nt_abi::wow): a 32-bit program's.
    low: bool,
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

/// `base` rounded down and `size` up to whole pages (as a program gave them),
/// if that range is inside the user address space.
fn user_range(base: u64, size: usize) -> Option<(u64, usize)> {
    if base >= USER_SPACE_END || size as u64 > USER_SPACE_END {
        return None;
    }
    let (base, size) = (align_down(base, 0x1000), align_up(size, 0x1000));
    (base + size as u64 <= USER_SPACE_END).then_some((base, size))
}

impl VadSpace {
    pub fn new() -> Self {
        Self { entries: BTreeMap::new(), next_alloc: USER_SPACE_START, start: USER_SPACE_START, low: false, sealed: Vec::new(), secret: Vec::new() }
    }

    /// The address book of a 32-bit program's address space
    /// (address_space::open_low).
    pub fn new_low() -> Self {
        Self { next_alloc: GRANULARITY, start: GRANULARITY, low: true, ..Self::new() }
    }

    /// Is it a 32-bit program's?
    pub fn is_low(&self) -> bool {
        self.low
    }

    /// The lowest address a program may have, and where they end.
    fn lowest(&self) -> u64 {
        if self.low { GRANULARITY } else { USER_SPACE_START }
    }

    fn highest(&self) -> u64 {
        if self.low { nt_abi::wow::END } else { USER_SPACE_END }
    }

    /// If any of `base..base + size` is the kernel's, where to look next.
    fn past_kernel(&self, base: u64, size: u64) -> Option<u64> {
        if self.low && base < nt_abi::wow::END { crate::mm::address_space::past_kernel_piece(base, size) } else { past_kernel_slot(base, size) }
    }

    /// True if a program may have [base, base + size) mapped, going by the
    /// address alone: in the user address space, and where the kernel has
    /// nothing.
    pub fn may_map(&self, base: u64, size: usize) -> bool {
        user_range(base, size).is_some_and(|(b, s)| (!self.low || b >= self.lowest() && b + s as u64 <= self.highest()) && self.past_kernel(b, s as u64).is_none())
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
        let mapper = unsafe { crate::mm::memory::get_mapper() };
        let mut page = base;
        while page < end {
            match mapper.translate(x86_64::VirtAddr::new(page)) {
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

    /// `[base, end)` lies inside one private allocation, all of it committed,
    /// or an image: what `seal` accepts. In the active tables.
    pub fn can_seal(&self, base: u64, end: u64) -> bool {
        self.find(base).is_some_and(|e| {
            end <= e.end()
                && match e.vad_type {
                    VadType::Private => demand::is_committed(base, end),
                    VadType::Image => true,
                    VadType::Mapped => false,
                }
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
        if self.low {
            return;
        }
        self.start = USER_SPACE_START + align_up_u64(offset, GRANULARITY);
        self.next_alloc = self.next_alloc.max(self.start);
    }

    /// That offset, for a child to take (aslr.rs).
    pub fn bottom_up_offset(&self) -> u64 {
        self.start.saturating_sub(USER_SPACE_START)
    }

    // ----- Lookup -----

    pub fn find(&self, addr: u64) -> Option<&VadEntry> {
        self.entries.range(..=addr).next_back().map(|(_, e)| e).filter(|e| e.contains(addr))
    }

    /// The last allocation with any of [base, end).
    fn last_in(&self, base: u64, end: u64) -> Option<&VadEntry> {
        self.entries.range(..end).next_back().map(|(_, e)| e).filter(|e| e.end() > base)
    }

    /// The first one.
    fn first_in(&self, base: u64, end: u64) -> Option<&VadEntry> {
        self.find(base).or_else(|| self.entries.range(base..end).next().map(|(_, e)| e))
    }

    pub fn is_free(&self, base: u64, size: usize) -> bool {
        self.last_in(base, base.saturating_add(size as u64)).is_none()
    }

    fn insert(&mut self, e: VadEntry) {
        self.entries.insert(e.base, e);
    }

    /// Record an image or loader region mapped outside the VAD (modules.rs)
    /// so VirtualAlloc never hands it out.
    pub fn record_image(&mut self, base: u64, size: usize) {
        self.insert(VadEntry::new(base, align_up(size, 0x1000), VadType::Image, PAGE_EXECUTE_READ));
    }

    /// Committed read-write memory at `base`, whose place the kernel chose: a
    /// thread's stack. False if that's more than there is. Must run in this
    /// address space.
    #[must_use]
    pub fn record_stack(&mut self, base: u64, size: usize) -> bool {
        if !demand::commit(base, base + size as u64, PAGE_READWRITE) {
            return false;
        }
        self.insert(VadEntry::new(base, size, VadType::Private, PAGE_READWRITE));
        true
    }

    /// A free stretch for a file view (nt/demand.rs), kept out of VirtualAlloc's way.
    pub fn reserve_view(&mut self, size: usize) -> Option<u64> {
        let size = align_up(size, 0x1000);
        let base = self.find_free_region(size)?;
        self.record_image(base, size);
        Some(base)
    }

    /// Every range in use, as (start, end).
    pub fn ranges(&self) -> Vec<(u64, u64)> {
        self.entries.values().map(|e| (e.base, e.end())).collect()
    }

    /// Forget the region at `base`, whose pages are already gone.
    pub fn forget(&mut self, base: u64) {
        self.entries.remove(&base);
        self.room_at(base);
    }

    /// There's room at `base` again: look there first next time. Addresses are
    /// used again, lowest first, as Windows does, so a program that keeps
    /// allocating and freeing doesn't need ever more page tables.
    fn room_at(&mut self, base: u64) {
        self.next_alloc = self.next_alloc.min(base).max(self.start);
    }

    /// True if [addr, addr + size), as a program gave it, is in one image or
    /// view, whose pages must be there before their protection can change.
    pub fn is_mapped_range(&self, addr: u64, size: usize) -> bool {
        user_range(addr, size).is_some_and(|(b, s)| self.find(b).is_some_and(|e| e.vad_type != VadType::Private && b + s as u64 <= e.end()))
    }

    // ----- Address selection -----

    /// Room for `size` bytes, from the bottom up, on Windows' 64 KiB allocation
    /// granularity, which programs rely on (memmap2 rounds a view's address
    /// down to it to unmap).
    fn find_free_region(&mut self, size: usize) -> Option<u64> {
        let size = align_up(size, 0x1000) as u64;
        let mut at = align_up_u64(self.next_alloc, GRANULARITY);
        loop {
            if at + size > self.highest() { return None; }
            if let Some(blocker) = self.last_in(at, at + size) {
                at = align_up_u64(blocker.end(), GRANULARITY);
            } else if let Some(next) = self.past_kernel(at, size) {
                at = next;
            } else {
                self.next_alloc = at + size;
                return Some(at);
            }
        }
    }

    /// A free stretch of `size` bytes inside [low, high), starting on a multiple
    /// of `align` (MEM_ADDRESS_REQUIREMENTS). 0s mean no limit and the 64 KiB
    /// granularity. With no lower limit the search starts above the loader's
    /// regions, which grow as DLLs load.
    pub fn find_free_within(&self, low: u64, high: u64, align: u64, size: usize, top_down: bool) -> Option<u64> {
        const ABOVE_LOADER: u64 = 0x7_0000_0000;
        if size as u64 > USER_SPACE_END {
            return None;
        }
        let size = align_up(size, 0x1000) as u64;
        let align = align.max(GRANULARITY);
        if !align.is_power_of_two() {
            return None;
        }
        let lowest = if low == 0 && !self.low { ABOVE_LOADER } else { low.max(self.lowest()) };
        // HighestEndingAddress is inclusive.
        let limit = if high == 0 { self.highest() } else { high.saturating_add(1).min(self.highest()) };
        if limit < size || lowest > limit - size {
            return None;
        }
        let mut at = if top_down { (limit - size) & !(align - 1) } else { align_up_u64(lowest, align) };
        loop {
            if at < lowest || at + size > limit {
                return None;
            }
            if self.is_free(at, size as usize) && self.past_kernel(at, size).is_none() {
                return Some(at);
            }
            if top_down {
                let next = self.first_in(at, at + size).map_or(at, |e| e.base).saturating_sub(size) & !(align - 1);
                at = if next < at { next } else { at.checked_sub(align.max(0x4000_0000))? };
            } else {
                let next = align_up_u64(self.last_in(at, at + size).map_or(at, |e| e.end()), align);
                at = if next > at { next } else { at + align.max(0x4000_0000) };
            }
        }
    }

    // ----- VirtualAlloc -----

    /// VirtualAlloc: where it is and how much, in whole pages.
    pub fn allocate(&mut self, addr: u64, size: usize, alloc_type: u32, protect: u32) -> Result<(u64, u64), u64> {
        if size == 0 || size as u64 > USER_SPACE_END { return Err(STATUS_INVALID_PARAMETER); }
        // MEM_TOP_DOWN is a wish, and MEM_WRITE_WATCH only matters to
        // GetWriteWatch, which isn't there.
        const KNOWN: u32 = MEM_COMMIT | MEM_RESERVE | MEM_RESET | MEM_RESET_UNDO | MEM_TOP_DOWN | MEM_WRITE_WATCH | MEM_LARGE_PAGES;
        let holder = alloc_type & (MEM_RESERVE_PLACEHOLDER | MEM_REPLACE_PLACEHOLDER);
        let alloc_type = alloc_type & !holder;
        if alloc_type & !KNOWN != 0 { return Err(STATUS_INVALID_PARAMETER); }
        match holder {
            0 => {}
            // Room alone: nothing can be committed in it, or touched.
            MEM_RESERVE_PLACEHOLDER if alloc_type & !MEM_TOP_DOWN == MEM_RESERVE && protect == PAGE_NOACCESS => {}
            MEM_REPLACE_PLACEHOLDER if alloc_type & !(MEM_COMMIT | MEM_TOP_DOWN) == MEM_RESERVE => return self.replace(addr, size, alloc_type, protect),
            _ => return Err(STATUS_INVALID_PARAMETER),
        }
        // No program has SeLockMemoryPrivilege.
        if alloc_type & MEM_LARGE_PAGES != 0 { return Err(STATUS_PRIVILEGE_NOT_HELD); }
        if !valid_protection(protect) || matches!(protect & 0xFF, PAGE_WRITECOPY | PAGE_EXECUTE_WRITECOPY) {
            return Err(STATUS_INVALID_PAGE_PROTECTION);
        }

        if alloc_type & (MEM_RESET | MEM_RESET_UNDO) != 0 {
            let (base, end) = self.inside(addr, size)?;
            #[cfg(feature = "autorun")]
            if addr & 0xFFF != 0 || size & 0xFFF != 0 {
                crate::serial_println!("[CHECK] MEM_RESET of part of a page: {:#x}, {:#x} bytes", addr, size);
            }
            if alloc_type & MEM_RESET != 0 {
                if meets(&self.sealed, base, end) { return Err(STATUS_ACCESS_DENIED); }
                // The contents may go; the pages come back as zeros.
                if !demand::discard(base, end) { return Err(STATUS_NOT_COMMITTED); }
            } else if !demand::all_there(base, end) {
                return Err(STATUS_NO_MEMORY); // Too late to have them back.
            }
            return Ok((base, end - base));
        }

        // MEM_COMMIT with no address: Windows reserves and commits wherever
        // there's room.
        if alloc_type & MEM_RESERVE != 0 || (alloc_type & MEM_COMMIT != 0 && addr == 0) {
            let (base, size) = if addr == 0 {
                (self.find_free_region(size).ok_or(STATUS_NO_MEMORY)?, align_up(size, 0x1000))
            } else {
                // There or nowhere, from the 64 KiB boundary before it.
                let base = align_down(addr, GRANULARITY);
                let (base, size) = user_range(base, size.saturating_add((addr - base) as usize)).ok_or(STATUS_INVALID_PARAMETER)?;
                if base < self.lowest() || !self.may_map(base, size) || !self.is_free(base, size) {
                    return Err(STATUS_CONFLICTING_ADDRESSES);
                }
                (base, size)
            };
            if alloc_type & MEM_COMMIT != 0 && !demand::commit(base, base + size as u64, protect) {
                self.room_at(base);
                return Err(STATUS_COMMITMENT_LIMIT);
            }
            self.insert(VadEntry { placeholder: holder != 0, ..VadEntry::new(base, size, VadType::Private, protect) });
            return Ok((base, size as u64));
        }

        if alloc_type & MEM_COMMIT != 0 {
            let (base, end) = self.inside(addr, size)?;
            match self.find(base).filter(|e| !e.placeholder).map(|e| e.vad_type) {
                Some(VadType::Private) => {
                    // Pages already committed would change protection.
                    if meets(&self.sealed, base, end) { return Err(STATUS_ACCESS_DENIED); }
                    if !demand::split(base, end, Some(protect)) { return Err(STATUS_NO_MEMORY); }
                    if !demand::commit(base, end, protect) { return Err(STATUS_COMMITMENT_LIMIT); }
                }
                // A view's pages are committed from the start.
                Some(VadType::Mapped) => {}
                _ => return Err(STATUS_CONFLICTING_ADDRESSES),
            }
            return Ok((base, end - base));
        }

        Err(STATUS_INVALID_PARAMETER)
    }

    // ----- Placeholders (VirtualAlloc2, MapViewOfFile3) -----
    //
    // V8 keeps the address space for a program's compiled code and its heap
    // so: one placeholder, split where something is to go, and put back
    // together when that's gone. At no time can anything else land in between.

    /// The placeholder that is exactly [base, base + size).
    fn placeholder(&self, base: u64, size: usize) -> Result<&VadEntry, u64> {
        self.entries.get(&base).filter(|e| e.placeholder && e.size == size).ok_or(STATUS_CONFLICTING_ADDRESSES)
    }

    /// A private allocation in place of a whole placeholder.
    fn replace(&mut self, base: u64, size: usize, alloc_type: u32, protect: u32) -> Result<(u64, u64), u64> {
        if size & 0xFFF != 0 { return Err(STATUS_INVALID_PARAMETER); }
        self.placeholder(base, size)?;
        if alloc_type & MEM_COMMIT != 0 && !demand::commit(base, base + size as u64, protect) {
            return Err(STATUS_COMMITMENT_LIMIT);
        }
        self.insert(VadEntry::new(base, size, VadType::Private, protect));
        Ok((base, size as u64))
    }

    /// A placeholder where part of one was, which leaves two or three, or
    /// where (part of) an allocation was.
    fn preserve(&mut self, addr: u64, size: usize) -> Result<(u64, u64), u64> {
        if addr & 0xFFF != 0 || size & 0xFFF != 0 { return Err(STATUS_INVALID_PARAMETER); }
        let e = self.find(addr).ok_or(STATUS_MEMORY_NOT_ALLOCATED)?.clone();
        if e.vad_type != VadType::Private { return Err(STATUS_UNABLE_TO_FREE_VM); }
        let (base, end) = if size == 0 {
            if addr != e.base { return Err(STATUS_FREE_VM_NOT_AT_BASE); }
            (e.base, e.end())
        } else {
            self.inside(addr, size)?
        };
        if e.placeholder {
            // As it is already: nothing was split.
            if (base, end) == (e.base, e.end()) { return Err(STATUS_CONFLICTING_ADDRESSES); }
        } else {
            if meets(&self.sealed, base, end) { return Err(STATUS_ACCESS_DENIED); }
            if !demand::split(base, end, None) { return Err(STATUS_NO_MEMORY); }
            self.forget_secret(base, end);
            demand::decommit(base, end);
        }
        // What's before and after stays as it was.
        self.entries.remove(&e.base);
        if e.base < base {
            self.insert(VadEntry { size: (base - e.base) as usize, ..e.clone() });
        }
        if end < e.end() {
            self.insert(VadEntry { base: end, size: (e.end() - end) as usize, ..e.clone() });
        }
        self.insert_placeholder(base, (end - base) as usize);
        Ok((base, end - base))
    }

    fn insert_placeholder(&mut self, base: u64, size: usize) {
        self.insert(VadEntry { placeholder: true, ..VadEntry::new(base, size, VadType::Private, PAGE_NOACCESS) });
    }

    /// One placeholder of those that make up exactly [base, base + size).
    fn coalesce(&mut self, base: u64, size: usize) -> Result<(u64, u64), u64> {
        let end = base.checked_add(size as u64).filter(|_| size != 0).ok_or(STATUS_INVALID_PARAMETER)?;
        let (mut at, mut parts) = (base, 0);
        while at < end {
            let e = self.entries.get(&at).filter(|e| e.placeholder && e.end() <= end).ok_or(STATUS_CONFLICTING_ADDRESSES)?;
            at = e.end();
            parts += 1;
        }
        if parts < 2 { return Err(STATUS_CONFLICTING_ADDRESSES); }
        while let Some((&b, _)) = self.entries.range(base..end).next() {
            self.entries.remove(&b);
        }
        self.insert_placeholder(base, size);
        Ok((base, size as u64))
    }

    /// `allocate`, for callers that know the size.
    pub fn virtual_alloc(&mut self, addr: u64, size: usize, alloc_type: u32, protect: u32) -> Result<u64, u64> {
        self.allocate(addr, size, alloc_type, protect).map(|(base, _)| base)
    }

    /// The whole pages of [addr, addr + size), as a program gave it, which must
    /// be in one allocation: (start, end).
    fn inside(&self, addr: u64, size: usize) -> Result<(u64, u64), u64> {
        let size = size.saturating_add((addr & 0xFFF) as usize);
        let (base, size) = user_range(addr, size).ok_or(STATUS_INVALID_PARAMETER)?;
        let end = base + size as u64;
        match self.find(base) {
            Some(e) if end <= e.end() => Ok((base, end)),
            _ => Err(STATUS_CONFLICTING_ADDRESSES),
        }
    }

    // ----- Native apps' memory (native/process.rs) -----
    //
    // Only private allocations, by the address they were given, so a native
    // app can't free or re-protect what the loader mapped (its image, stack,
    // TEB): those pages belong to the loader's list and would be freed twice.
    // A native app's memory is all there when it gets it: it never finds out
    // later, at a touch, that there was none left.

    /// Commit `size` bytes anywhere with `protect`. Nothing is left behind if
    /// it fails.
    pub fn alloc_private(&mut self, size: usize, protect: u32) -> Result<u64, u64> {
        if size == 0 { return Err(STATUS_INVALID_PARAMETER); }
        let size = align_up(size, 0x1000);
        let base = self.find_free_region(size).ok_or(STATUS_NO_MEMORY)?;
        if demand::commit_now(base, base + size as u64, protect, false).is_none() {
            self.room_at(base);
            return Err(STATUS_NO_MEMORY);
        }
        self.insert(VadEntry::new(base, size, VadType::Private, protect));
        Ok(base)
    }

    /// `alloc_private`, with 2 MiB pages (perf.memory): the allocation starts
    /// on a 2 MiB boundary, and each whole 2 MiB of it is one 2 MiB page
    /// where an aligned run of 512 free frames is there to be had, 4 KiB
    /// pages where not (and for what is left past the last whole 2 MiB).
    /// The base and how many of its bytes are in 2 MiB pages.
    pub fn alloc_private_large(&mut self, size: usize, protect: u32) -> Result<(u64, u64), u64> {
        if size == 0 { return Err(STATUS_INVALID_PARAMETER); }
        let size = align_up(size, 0x1000);
        let base = self.find_free_within(0, 0, crate::mm::memory::LARGE_PAGE, size, false).ok_or(STATUS_NO_MEMORY)?;
        let large = demand::commit_now(base, base + size as u64, protect, true).ok_or(STATUS_NO_MEMORY)?;
        self.insert(VadEntry::new(base, size, VadType::Private, protect));
        Ok((base, large))
    }

    /// Free the private allocation that starts at `base`: its size.
    pub fn free_private(&mut self, base: u64) -> Result<usize, u64> {
        let e = self.entries.get(&base).filter(|e| e.vad_type == VadType::Private).ok_or(STATUS_INVALID_PARAMETER)?;
        let (size, end) = (e.size, e.end());
        if meets(&self.sealed, base, end) {
            return Err(STATUS_ACCESS_DENIED);
        }
        demand::decommit(base, end);
        self.forget_secret(base, end);
        self.forget(base);
        Ok(size)
    }

    /// Give `addr .. addr + size`, which must lie inside one private
    /// allocation and be committed, `protect`.
    pub fn protect_private(&mut self, addr: u64, size: usize, protect: u32) -> Result<(), u64> {
        if size == 0 || addr & 0xFFF != 0 { return Err(STATUS_INVALID_PARAMETER); }
        let end = addr.checked_add(align_up(size, 0x1000) as u64).ok_or(STATUS_INVALID_PARAMETER)?;
        if meets(&self.sealed, addr, end) {
            return Err(STATUS_ACCESS_DENIED);
        }
        self.find(addr).filter(|e| e.vad_type == VadType::Private && end <= e.end()).ok_or(STATUS_INVALID_PARAMETER)?;
        if !demand::split(addr, end, Some(protect)) { return Err(STATUS_NO_MEMORY); }
        demand::protect(addr, end, protect).map(|_| ()).ok_or(STATUS_INVALID_PARAMETER)
    }

    // ----- VirtualFree -----

    /// VirtualFree: where and how much was freed.
    pub fn free(&mut self, addr: u64, size: usize, free_type: u32) -> Result<(u64, u64), u64> {
        const PRESERVE: u32 = MEM_RELEASE | MEM_PRESERVE_PLACEHOLDER;
        const COALESCE: u32 = MEM_RELEASE | MEM_COALESCE_PLACEHOLDERS;
        match free_type {
            MEM_RELEASE | MEM_DECOMMIT => {}
            PRESERVE => return self.preserve(addr, size),
            COALESCE => return self.coalesce(addr, size),
            _ => return Err(STATUS_INVALID_PARAMETER),
        }
        let addr = if size == 0 { align_down(addr, 0x1000) } else { addr };
        let e = self.find(addr).ok_or(STATUS_MEMORY_NOT_ALLOCATED)?;
        if e.vad_type != VadType::Private || e.placeholder && free_type == MEM_DECOMMIT { return Err(STATUS_UNABLE_TO_FREE_VM); }
        let (whole, limit) = (e.base, e.end());
        // No size: all of it, by its base.
        let (base, end) = if size == 0 {
            if addr != whole { return Err(STATUS_FREE_VM_NOT_AT_BASE); }
            (whole, limit)
        } else {
            self.inside(addr, size).map_err(|_| STATUS_UNABLE_TO_FREE_VM)?
        };
        if meets(&self.sealed, base, end) { return Err(STATUS_ACCESS_DENIED); }
        if !demand::split(base, end, None) { return Err(STATUS_NO_MEMORY); }
        self.forget_secret(base, end);
        demand::decommit(base, end);
        if free_type == MEM_RELEASE {
            // What's before and after the part released stays.
            let e = self.entries.remove(&whole).unwrap();
            if base > whole {
                self.insert(VadEntry { size: (base - whole) as usize, ..e.clone() });
            }
            if end < limit {
                self.insert(VadEntry { base: end, size: (limit - end) as usize, ..e });
            }
            self.room_at(base);
        }
        Ok((base, end - base))
    }

    pub fn virtual_free(&mut self, addr: u64, size: usize, free_type: u32) -> Result<(), u64> {
        self.free(addr, size, free_type).map(|_| ())
    }

    /// Process exit: nothing is allocated any more. The pages themselves go
    /// with the address space (demand::release_active).
    pub fn release_all(&mut self) {
        self.sealed.clear();
        self.secret.clear();
        self.entries.clear();
    }

    // ----- VirtualProtect -----

    /// VirtualProtect: the first page's protection until now, and the pages
    /// changed. An image's or view's pages must be there (`is_mapped_range`).
    pub fn protect(&mut self, addr: u64, size: usize, new_protect: u32) -> Result<(u32, u64, u64), u64> {
        if size == 0 { return Err(STATUS_INVALID_PARAMETER); }
        if !valid_protection(new_protect) { return Err(STATUS_INVALID_PAGE_PROTECTION); }
        let (base, end) = self.inside(addr, size)?;
        if meets(&self.sealed, base, end) { return Err(STATUS_ACCESS_DENIED); }
        if !demand::split(base, end, Some(new_protect)) { return Err(STATUS_NO_MEMORY); }
        let e = self.find(base).ok_or(STATUS_CONFLICTING_ADDRESSES)?;
        let old = if e.vad_type == VadType::Private {
            if matches!(new_protect & 0xFF, PAGE_WRITECOPY | PAGE_EXECUTE_WRITECOPY) { return Err(STATUS_INVALID_PAGE_PROTECTION); }
            demand::protect(base, end, new_protect).ok_or(STATUS_NOT_COMMITTED)?
        } else {
            // The first page's own: one entry covers a whole image, whose
            // sections differ (MinGW's pseudo-relocations restore what this
            // returns on .data pages).
            let old = demand::page_protection(base).ok_or(STATUS_NOT_COMMITTED)?;
            // A view can't be made to write to the pages it shares if it
            // wasn't mapped to.
            if e.vad_type == VadType::Mapped && matches!(new_protect & 0xFF, 0x04 | 0x40) && matches!(e.alloc_protect & 0xFF, 0x02 | 0x10 | 0x20) {
                return Err(STATUS_SECTION_PROTECTION);
            }
            // Nor can one of an image that was only to be read be run.
            if e.section.as_ref().is_some_and(|s| s.no_execute) && new_protect & 0xF0 != 0 { return Err(STATUS_SECTION_PROTECTION); }
            if !demand::protect_mapped(base, end, new_protect, e.vad_type != VadType::Mapped) { return Err(STATUS_NO_MEMORY); }
            old
        };
        Ok((old, base, end - base))
    }

    pub fn virtual_protect(&mut self, addr: u64, size: usize, new_protect: u32) -> Result<u32, u64> {
        self.protect(addr, size, new_protect).map(|r| r.0)
    }

    // ----- VirtualQuery -----

    /// The pages from the one holding `addr` on that are alike (as Windows
    /// reports them; MinGW's runtime restores a region's protection after
    /// patching it). None past the end of the user address space.
    pub fn virtual_query(&self, addr: u64) -> Option<MemoryBasicInformation> {
        if addr >= USER_SPACE_END { return None; }
        let page = align_down(addr, 0x1000);
        let region = |end: u64, state, protect| MemoryBasicInformation {
            base_address: page,
            allocation_base: 0,
            allocation_protect: 0,
            region_size: (end - page) as usize,
            state,
            protect,
            region_type: 0,
        };
        let Some(e) = self.find(addr) else {
            // The kernel's slots aren't for programs, which look for free
            // room this way and then ask for it.
            let next = self.entries.range(page..).next().map_or(USER_SPACE_END, |(&b, _)| b);
            let slot = |p: u64| p < self.lowest() || self.low && p >= self.highest() || self.past_kernel(p, 1).is_some();
            let step: u64 = if self.low && page < self.highest() { GRANULARITY } else { 0x4000_0000 };
            let taken = slot(page);
            let mut end = page;
            while end < next && slot(end) == taken {
                end = (end & !(step - 1)) + step;
            }
            let end = end.min(next);
            return Some(if taken {
                MemoryBasicInformation { allocation_base: page & !0x3FFF_FFFF, allocation_protect: PAGE_NOACCESS, region_type: MEM_PRIVATE, ..region(end, MEM_RESERVE, 0) }
            } else {
                region(end, MEM_FREE, PAGE_NOACCESS)
            });
        };
        let info = if e.vad_type == VadType::Private {
            let (end, protect) = demand::private_run(page, e.end());
            region(end, if protect.is_some() { MEM_COMMIT } else { MEM_RESERVE }, protect.unwrap_or(0))
        } else {
            let first = demand::page_protection(page);
            let mut end = page + 0x1000;
            while end < e.end() && demand::page_protection(end) == first {
                end += 0x1000;
            }
            // Between an image's sections there may be nothing.
            region(end, if first.is_some() { MEM_COMMIT } else { MEM_RESERVE }, first.unwrap_or(0))
        };
        Some(MemoryBasicInformation {
            allocation_base: e.base,
            allocation_protect: if e.vad_type == VadType::Image { PAGE_EXECUTE_WRITECOPY } else { e.alloc_protect },
            region_type: match e.vad_type {
                VadType::Private => MEM_PRIVATE,
                VadType::Mapped => MEM_MAPPED,
                VadType::Image => MEM_IMAGE,
            },
            ..info
        })
    }

    // ----- Section views -----
    //
    // Views of sections are nt_demand regions (nt/section.rs); this only
    // keeps their address range out of VirtualAlloc's way.

    /// Room for a view of `section` from `offset` on: at `base` (0: anywhere
    /// there's room, or where `within` says), or in place of the placeholder
    /// that's exactly there.
    pub fn record_view(&mut self, base: u64, size: usize, protect: u32, section: Arc<SectionObject>, offset: u64, within: Option<(u64, u64, u64)>, replace: bool) -> Result<u64, u64> {
        if size as u64 > USER_SPACE_END { return Err(STATUS_NO_MEMORY); }
        let size = align_up(size, 0x1000);
        let base = if replace {
            self.placeholder(base, size)?;
            base
        } else if base != 0 {
            if base & 0xFFF != 0 || !self.may_map(base, size) || !self.is_free(base, size) { return Err(STATUS_CONFLICTING_ADDRESSES); }
            base
        } else if let Some((low, high, align)) = within {
            self.find_free_within(low, high, align, size, false).ok_or(STATUS_NO_MEMORY)?
        } else {
            self.find_free_region(size).ok_or(STATUS_NO_MEMORY)?
        };
        let kind = if section.image.is_some() { VadType::Image } else { VadType::Mapped };
        self.insert(VadEntry { section: Some(section), section_offset: offset, ..VadEntry::new(base, size, kind, protect) });
        Ok(base)
    }

    // ----- UnmapViewOfSection -----

    /// The view at `base`, whose pages nt/section.rs has unmapped, is gone;
    /// with `preserve`, a placeholder is there instead.
    pub fn forget_view(&mut self, base: u64, preserve: bool) {
        let Some(size) = self.entries.get(&base).filter(|e| e.is_view()).map(|e| e.size) else { return };
        if preserve {
            self.insert_placeholder(base, size);
        } else {
            self.forget(base);
        }
    }

    pub fn region_count(&self) -> usize { self.entries.len() }

    /// Iterate all VAD entries (read-only). Used by the memory safety auditor.
    pub fn iter_entries(&self) -> impl Iterator<Item = &VadEntry> {
        self.entries.values()
    }
}

// =====================================================================
// -----| NT protect flags → x86_64 PageTableFlags |-----
// =====================================================================

/// One of the PAGE_* protections, with modifiers that go with it.
fn valid_protection(protect: u32) -> bool {
    // PAGE_TARGETS_INVALID: about control flow guard, which isn't enforced.
    const MODIFIERS: u32 = PAGE_GUARD | PAGE_NOCACHE | PAGE_WRITECOMBINE | 0x4000_0000;
    let kind = protect & 0xFF;
    kind.is_power_of_two() && protect & !(0xFF | MODIFIERS) == 0 && (kind != PAGE_NOACCESS || protect & (PAGE_GUARD | PAGE_NOCACHE | PAGE_WRITECOMBINE) == 0)
}

/// A PAGE_* protection for page-table flags.
pub fn flags_to_protect(flags: PageTableFlags) -> u32 {
    if !flags.contains(PageTableFlags::PRESENT) {
        return PAGE_NOACCESS;
    }
    if flags.contains(crate::nt::demand::EITHER) {
        return PAGE_EXECUTE_RW;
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
