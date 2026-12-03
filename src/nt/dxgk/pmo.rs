// The DxgkCb memory callbacks a full WDDM driver allocates its own system
// memory through (WDDM 2.4 and 2.9): NVIDIA's StartDevice wants them for
// the buffers its GPU reads and writes (DxgkCbCreatePhysicalMemoryObject
// on the test PC).
//
//   * Physical memory objects (2.9): memory of one of four kinds (an MDL's
//     fresh pages, a contiguous run, a section, device I/O space), mapped
//     for the CPU (MapPhysicalMemory), opened for an adapter, and described
//     to it page by page (AllocateAdl: an address descriptor list).
//   * Contiguous memory and pages for an MDL (2.4).
//
// No IOMMU here: the device sees physical addresses, so an ADL lists
// physical page numbers. Sections aren't supported (no section objects in
// ntos yet), nor mappings for user mode.

use alloc::collections::BTreeMap;
use alloc::vec::Vec;
use spin::Mutex;

use super::{rd, wr, STATUS_NOT_SUPPORTED};
use crate::nt::ntos::{self, mm, NtStatus, STATUS_INVALID_PARAMETER, STATUS_NO_MEMORY, STATUS_SUCCESS};

const KIND_MDL: u32 = 0;
const KIND_CONTIGUOUS: u32 = 1;
const KIND_SECTION: u32 = 2;
const KIND_IO_SPACE: u32 = 3;

/// A physical memory object.
struct Pmo {
    kind: u32,
    cache: u32,
    /// Its frames, in order (I/O space: the range's).
    pfns: Vec<u64>,
    /// MDL kind: the MDL. Contiguous: its system VA (MmAllocateContiguous).
    mdl: u64,
    va: u64,
    /// Kernel mappings MapPhysicalMemory made: (VA, pages).
    maps: Vec<(u64, u64)>,
}

/// Physical memory objects by handle, and adapter memory objects (handle ->
/// its physical memory object's).
static PMOS: Mutex<BTreeMap<u64, Pmo>> = Mutex::new(BTreeMap::new());
static AMOS: Mutex<BTreeMap<u64, u64>> = Mutex::new(BTreeMap::new());
static NEXT: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(1);

/// Handles: odd-looking, nonzero, never a pointer.
fn new_handle(tag: u64) -> u64 {
    tag << 48 | NEXT.fetch_add(1, core::sync::atomic::Ordering::Relaxed) << 4
}
const PMO_TAG: u64 = 0x504D; // "PM"
const AMO_TAG: u64 = 0x414D; // "AM"
const MEM_TAG: u64 = 0x434D; // "CM": 2.4 contiguous / MDL memory

fn locked<R>(f: impl FnOnce() -> R) -> R {
    x86_64::instructions::interrupts::without_interrupts(f)
}

// DXGKARGCB_CREATE_PHYSICAL_MEMORY_OBJECT (0x50): hAdapter 0, Size 8,
// Context 0x10, Type 0x18, CacheType 0x1C, then the kind's: Mdl {Low 0x20,
// High 0x28, Skip 0x30, Flags 0x38}, ContiguousMemory {Lowest 0x20, Highest
// 0x28, Boundary 0x30}, IOSpace {BaseAddress 0x20}; hPhysicalMemoryObject
// 0x40, hAdapterMemoryObject 0x48.
pub extern "win64" fn create_physical_memory_object(a: *mut u8) -> NtStatus {
    if a.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    let (adapter, size, kind, cache): (u64, u64, u32, u32) = unsafe { (rd(a, 0), rd(a, 8), rd(a, 0x18), rd(a, 0x1C)) };
    let (p0, p1, p2): (u64, u64, u64) = unsafe { (rd(a, 0x20), rd(a, 0x28), rd(a, 0x30)) };
    let pages = size.div_ceil(4096).max(1);
    let made = match kind {
        KIND_MDL => {
            let mdl = mm::MmAllocatePagesForMdlEx(p0, p1, p2, (pages * 4096) as usize, cache, 0);
            if mdl.is_null() {
                None
            } else {
                let pfns = mm::mdl_pfns(mdl);
                Some(Pmo { kind, cache, pfns, mdl: mdl as u64, va: 0, maps: Vec::new() })
            }
        }
        KIND_CONTIGUOUS => {
            let va = mm::MmAllocateContiguousMemorySpecifyCache((pages * 4096) as usize, p0, p1, p2, cache);
            if va == 0 {
                None
            } else {
                let first = mm::MmGetPhysicalAddress(va) >> 12;
                let pfns = (0..pages).map(|i| first + i).collect();
                Some(Pmo { kind, cache, pfns, mdl: 0, va, maps: Vec::new() })
            }
        }
        KIND_IO_SPACE => {
            let first = p0 >> 12;
            let pfns = (0..pages).map(|i| first + i).collect();
            Some(Pmo { kind, cache, pfns, mdl: 0, va: 0, maps: Vec::new() })
        }
        KIND_SECTION | _ => {
            ntos::refused(format_args!("DxgkCbCreatePhysicalMemoryObject(type {}, {:#x} bytes): only MDL, contiguous and I/O space", kind, size));
            return STATUS_NOT_SUPPORTED;
        }
    };
    let Some(pmo) = made else {
        ntos::refused(format_args!("DxgkCbCreatePhysicalMemoryObject(type {}, {:#x} bytes, below {:#x}): no memory", kind, size, p1));
        return STATUS_NO_MEMORY;
    };
    let first = pmo.pfns.first().copied().unwrap_or(0);
    let h = new_handle(PMO_TAG);
    locked(|| PMOS.lock().insert(h, pmo));
    let amo = if adapter != 0 { open_amo(h) } else { 0 };
    unsafe {
        wr::<u64>(a, 0x40, h);
        wr::<u64>(a, 0x48, amo);
    }
    ntos::trace_note(format_args!(
        "DxgkCbCreatePhysicalMemoryObject(type {}, {:#x} bytes, cache {}) -> {:#x} (adapter's {:#x}), first page {:#x}",
        kind, size, cache, h, amo, first
    ));
    STATUS_SUCCESS
}

fn open_amo(pmo: u64) -> u64 {
    let h = new_handle(AMO_TAG);
    locked(|| AMOS.lock().insert(h, pmo));
    h
}

// DXGKARGCB_DESTROY_PHYSICAL_MEMORY_OBJECT: hPhysicalMemoryObject 0,
// hAdapterMemoryObject 8.
pub extern "win64" fn destroy_physical_memory_object(a: *const u8) {
    if a.is_null() {
        return;
    }
    let (h, amo): (u64, u64) = unsafe { (rd(a, 0), rd(a, 8)) };
    if amo != 0 {
        locked(|| AMOS.lock().remove(&amo));
    }
    let Some(pmo) = locked(|| {
        AMOS.lock().retain(|_, p| *p != h);
        PMOS.lock().remove(&h)
    }) else {
        return;
    };
    for &(va, pages) in &pmo.maps {
        mm::unmap_frames(va, pages);
    }
    match pmo.kind {
        KIND_MDL => {
            mm::MmFreePagesFromMdl(pmo.mdl as *mut u8);
            ntos::pool::free_tracked(pmo.mdl as *mut u8);
        }
        KIND_CONTIGUOUS => mm::MmFreeContiguousMemory(pmo.va),
        _ => {}
    }
}

// DXGKARGCB_MAP_PHYSICAL_MEMORY: hPhysicalMemoryObject 0, AccessMode 8
// (0 kernel), Offset 0x10, Size 0x18, pMappedAddress 0x20.
pub extern "win64" fn map_physical_memory(a: *mut u8) -> NtStatus {
    if a.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    let (h, mode, off, size): (u64, u32, u64, u64) = unsafe { (rd(a, 0), rd(a, 8), rd(a, 0x10), rd(a, 0x18)) };
    if mode != 0 {
        ntos::refused(format_args!("DxgkCbMapPhysicalMemory({:#x}): user-mode mappings", h));
        return STATUS_NOT_SUPPORTED;
    }
    let got = locked(|| {
        let mut pmos = PMOS.lock();
        let pmo = pmos.get_mut(&h)?;
        if off.checked_add(size)? > pmo.pfns.len() as u64 * 4096 || size == 0 {
            return None;
        }
        let first = (off / 4096) as usize;
        let last = (off + size).div_ceil(4096) as usize;
        let va = mm::map_frames(&pmo.pfns[first..last], pmo.cache)?;
        pmo.maps.push((va, (last - first) as u64));
        Some(va + off % 4096)
    });
    match got {
        Some(va) => {
            unsafe { wr::<u64>(a, 0x20, va) };
            STATUS_SUCCESS
        }
        None => {
            ntos::refused(format_args!("DxgkCbMapPhysicalMemory({:#x}, {:#x}+{:#x})", h, off, size));
            STATUS_INVALID_PARAMETER
        }
    }
}

// DXGKARGCB_UNMAP_PHYSICAL_MEMORY: hPhysicalMemoryObject 0, pBaseAddress
// 8, Size 0x10.
pub extern "win64" fn unmap_physical_memory(a: *const u8) {
    if a.is_null() {
        return;
    }
    let (h, base): (u64, u64) = unsafe { (rd(a, 0), rd(a, 8)) };
    let found = locked(|| {
        let mut pmos = PMOS.lock();
        let pmo = pmos.get_mut(&h)?;
        let i = pmo.maps.iter().position(|&(va, _)| va == base & !0xFFF)?;
        Some(pmo.maps.remove(i))
    });
    if let Some((va, pages)) = found {
        mm::unmap_frames(va, pages);
    }
}

// DXGKARGCB_OPEN_PHYSICAL_MEMORY_OBJECT: hPhysicalMemoryObject 0, hAdapter
// 8, hAdapterMemoryObject 0x10 (out). CLOSE: hAdapterMemoryObject 0.
pub extern "win64" fn open_physical_memory_object(a: *mut u8) -> NtStatus {
    if a.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    let h: u64 = unsafe { rd(a, 0) };
    if !locked(|| PMOS.lock().contains_key(&h)) {
        return STATUS_INVALID_PARAMETER;
    }
    let amo = open_amo(h);
    unsafe { wr::<u64>(a, 0x10, amo) };
    ntos::trace_note(format_args!("DxgkCbOpenPhysicalMemoryObject({:#x}) -> {:#x}", h, amo));
    STATUS_SUCCESS
}

pub extern "win64" fn close_physical_memory_object(a: *const u8) {
    if !a.is_null() {
        let amo: u64 = unsafe { rd(a, 0) };
        locked(|| AMOS.lock().remove(&amo));
    }
}

// DXGKARGCB_ALLOCATE_ADL: hAdapterMemoryObject 0, Offset 8, Size 0x10,
// Flags 0x18 (RequireContiguous 1, PreferContiguous 2), pAdl 0x20: out,
// the DXGK_ADL dxgkrnl allocates (PageCount 0, Flags 4 (Contiguous 1),
// BasePageNumber or Pages* 8), freed with FreeAdl. VEILOS's is one pool
// block: the ADL, then its own copy of the page list when the pages
// aren't contiguous. (It was taken for the driver's to fill once: NVIDIA
// passes none, got STATUS_INVALID_PARAMETER, and its start-up ended
// waiting for the buffer's pages.) FREE_ADL: hAdapterMemoryObject 0,
// pAdl 8.
pub extern "win64" fn allocate_adl(a: *mut u8) -> NtStatus {
    if a.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    let (amo, off, size, flags): (u64, u64, u64, u32) = unsafe { (rd(a, 0), rd(a, 8), rd(a, 0x10), rd(a, 0x18)) };
    let got = locked(|| {
        let pmo_h = *AMOS.lock().get(&amo)?;
        let pmos = PMOS.lock();
        let pmo = pmos.get(&pmo_h)?;
        let first = (off / 4096) as usize;
        let last = off.checked_add(size)?.div_ceil(4096) as usize;
        if last > pmo.pfns.len() || first >= last {
            return None;
        }
        Some(pmo.pfns[first..last].to_vec())
    });
    let Some(run) = got else {
        ntos::refused(format_args!("DxgkCbAllocateAdl({:#x}, {:#x}+{:#x})", amo, off, size));
        return STATUS_INVALID_PARAMETER;
    };
    let contiguous = run.windows(2).all(|w| w[1] == w[0] + 1);
    if flags & 1 != 0 && !contiguous {
        ntos::refused(format_args!("DxgkCbAllocateAdl({:#x}): contiguous required, the pages aren't", amo));
        return STATUS_NO_MEMORY;
    }
    let bytes = 0x10 + if contiguous { 0 } else { run.len() * 8 };
    let adl = ntos::pool::alloc_tracked(bytes);
    if adl.is_null() {
        return STATUS_NO_MEMORY;
    }
    unsafe {
        wr::<u32>(adl, 0, run.len() as u32);
        wr::<u32>(adl, 4, contiguous as u32);
        if contiguous {
            wr::<u64>(adl, 8, run[0]);
        } else {
            let list = adl.add(0x10) as *mut u64;
            core::ptr::copy_nonoverlapping(run.as_ptr(), list, run.len());
            wr::<u64>(adl, 8, list as u64);
        }
        wr::<u64>(a, 0x20, adl as u64);
    }
    ntos::trace_note(format_args!(
        "DxgkCbAllocateAdl({:#x}, {:#x}+{:#x}) -> {} page(s){}, first {:#x}",
        amo, off, size, run.len(), if contiguous { ", contiguous" } else { "" }, run[0]
    ));
    STATUS_SUCCESS
}

pub extern "win64" fn free_adl(a: *const u8) {
    if !a.is_null() {
        let adl: u64 = unsafe { rd(a, 8) };
        if adl != 0 {
            ntos::pool::free_tracked(adl as *mut u8);
        }
    }
}

// -----| WDDM 2.4: (hAdapter, arguments) |-----

/// Memory DxgkCbAllocateContiguousMemory / AllocatePagesForMdl gave, by
/// handle: (contiguous VA, or the MDL; is it an MDL).
static MEMORY: Mutex<BTreeMap<u64, (u64, bool)>> = Mutex::new(BTreeMap::new());

// DXGKARGCB_ALLOCATECONTIGUOUSMEMORY: NumberOfBytes 0, Lowest 8, Highest
// 0x10, Boundary 0x18, CacheType 0x20, hMemoryHandle 0x28, pMemory 0x30.
pub extern "win64" fn allocate_contiguous_memory(_adapter: u64, a: *mut u8) -> NtStatus {
    if a.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    let (bytes, low, high, boundary, cache): (u64, u64, u64, u64, u32) = unsafe { (rd(a, 0), rd(a, 8), rd(a, 0x10), rd(a, 0x18), rd(a, 0x20)) };
    let va = mm::MmAllocateContiguousMemorySpecifyCache(bytes as usize, low, high, boundary, cache);
    if va == 0 {
        return STATUS_NO_MEMORY;
    }
    let h = new_handle(MEM_TAG);
    locked(|| MEMORY.lock().insert(h, (va, false)));
    unsafe {
        wr::<u64>(a, 0x28, h);
        wr::<u64>(a, 0x30, va);
    }
    ntos::trace_note(format_args!("DxgkCbAllocateContiguousMemory({:#x} bytes, cache {}) -> {:#x}", bytes, cache, va));
    STATUS_SUCCESS
}

// DXGKARGCB_ALLOCATEPAGESFORMDL: Low 0, High 8, Skip 0x10, TotalBytes
// 0x18, CacheType 0x20, Flags 0x24, hMemoryHandle 0x28, pMdl 0x30.
pub extern "win64" fn allocate_pages_for_mdl(_adapter: u64, a: *mut u8) -> NtStatus {
    if a.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    let (low, high, skip, total, cache, flags): (u64, u64, u64, u64, u32, u32) =
        unsafe { (rd(a, 0), rd(a, 8), rd(a, 0x10), rd(a, 0x18), rd(a, 0x20), rd(a, 0x24)) };
    let mdl = mm::MmAllocatePagesForMdlEx(low, high, skip, total as usize, cache, flags);
    if mdl.is_null() {
        return STATUS_NO_MEMORY;
    }
    let h = new_handle(MEM_TAG);
    locked(|| MEMORY.lock().insert(h, (mdl as u64, true)));
    unsafe {
        wr::<u64>(a, 0x28, h);
        wr::<u64>(a, 0x30, mdl as u64);
    }
    ntos::trace_note(format_args!("DxgkCbAllocatePagesForMdl({:#x} bytes, cache {}) -> MDL {:#x}", total, cache, mdl as u64));
    STATUS_SUCCESS
}

// DXGKARGCB_FREECONTIGUOUSMEMORY / FREEPAGESFROMMDL: hMemoryHandle 0.
pub extern "win64" fn free_memory(_adapter: u64, a: *const u8) {
    if a.is_null() {
        return;
    }
    let h: u64 = unsafe { rd(a, 0) };
    match locked(|| MEMORY.lock().remove(&h)) {
        Some((mdl, true)) => {
            mm::MmFreePagesFromMdl(mdl as *mut u8);
            ntos::pool::free_tracked(mdl as *mut u8);
        }
        Some((va, false)) => mm::MmFreeContiguousMemory(va),
        None => {}
    }
}

// DXGKARGCB_MAPMDLTOIOMMU: pMdl 0, hMemoryHandle 8 (out). The IOMMU maps
// one to one (hal/vtd.rs): the device sees the MDL's physical pages as
// they are, once granted.
pub extern "win64" fn map_mdl_to_iommu(_adapter: u64, a: *mut u8) -> NtStatus {
    if a.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    let mdl: u64 = unsafe { rd(a, 0) };
    if mdl != 0 {
        crate::hal::vtd::grant_frames(&mm::mdl_pfns(mdl as *mut u8));
    }
    unsafe { wr::<u64>(a, 8, mdl) };
    STATUS_SUCCESS
}

pub extern "win64" fn unmap_mdl_from_iommu(_adapter: u64, _a: *const u8) {}

/// Every physical memory object's pages, as they are now, for a driver
/// load's log (what the driver has put in memory its GPU reads: command
/// lists, page tables, fences). Read through the physical-memory map and
/// flushed from the cache again after, so no cached copy outlives the read
/// in front of a device that writes without snooping. Device I/O space
/// isn't read. Format, little-endian: "VPMO", u32 count, then for each:
/// handle u64, kind u32, cache u32, pages u32, 0 u32, the frame numbers
/// (u64 each), then the pages' bytes (none for I/O space). At most `cap`
/// bytes of pages in all; past it, objects get their header only.
pub fn snapshot(cap: usize) -> Vec<u8> {
    let list: Vec<(u64, u32, u32, Vec<u64>)> =
        locked(|| PMOS.lock().iter().map(|(h, p)| (*h, p.kind, p.cache, p.pfns.clone())).collect());
    let off = crate::mm::memory::get_phys_mem_offset().as_u64();
    let mut out = Vec::new();
    out.extend_from_slice(b"VPMO");
    out.extend_from_slice(&(list.len() as u32).to_le_bytes());
    let mut budget = cap;
    for (h, kind, cache, pfns) in list {
        let read = kind != KIND_IO_SPACE && pfns.len() * 4096 <= budget;
        out.extend_from_slice(&h.to_le_bytes());
        out.extend_from_slice(&kind.to_le_bytes());
        out.extend_from_slice(&cache.to_le_bytes());
        out.extend_from_slice(&(pfns.len() as u32).to_le_bytes());
        out.extend_from_slice(&(read as u32).to_le_bytes());
        for f in &pfns {
            out.extend_from_slice(&f.to_le_bytes());
        }
        if !read {
            continue;
        }
        budget -= pfns.len() * 4096;
        for f in &pfns {
            let va = off + f * 4096;
            let page = unsafe { core::slice::from_raw_parts(va as *const u8, 4096) };
            out.extend_from_slice(page);
            let mut p = va;
            while p < va + 4096 {
                unsafe { core::arch::x86_64::_mm_clflush(p as *const u8) };
                p += 64;
            }
        }
    }
    unsafe { core::arch::x86_64::_mm_mfence() };
    out
}
