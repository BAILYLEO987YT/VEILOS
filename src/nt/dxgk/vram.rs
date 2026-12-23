// VEILOS: where VidMm puts allocations (WDDM_DESIGN.md, W5b)
//
// Every allocation is resident from creation to destruction: nothing is
// evicted or moved yet. One place decides where each goes, for the
// context allocations (ctxalloc.rs) and programs' allocations (allocation.rs):
// - a memory segment (video memory): first fit, clear of W4's primary and
//   the present engine's page tables (gpummu.rs);
// - an aperture segment (system memory the GPU reaches through its page
//   tables): cleared contiguous system pages.

use alloc::vec::Vec;
use spin::Mutex;

use super::with_adapter;

/// DXGK_SEGMENTFLAGS.Aperture, CpuVisible and CacheCoherent.
const SEGMENT_APERTURE: u32 = 1;
const SEGMENT_CPU_VISIBLE: u32 = 1 << 2;
const SEGMENT_CACHE_COHERENT: u32 = 1 << 4;
/// MEMORY_CACHING_TYPE.MmWriteCombined.
const WRITE_COMBINED: u32 = 2;

/// Video memory taken: (adapter, segment, start, end).
static TAKEN: Mutex<Vec<(usize, u32, u64, u64)>> = Mutex::new(Vec::new());

/// Where an allocation is.
#[derive(Clone, Copy, Debug)]
pub enum Place {
    /// At this address in a memory segment (`cpu`: the CPU's physical
    /// address for it, 0 unless the driver says the CPU reaches the
    /// segment).
    Video { address: u64, cpu: u64 },
    /// In system memory: its kernel address and physical address.
    System { kernel: u64, phys: u64, cached: bool },
}

/// The segment for an allocation: the preferred one if `allowed` has it,
/// else the first `allowed` names. 0 if none.
pub fn choose(preferred: u32, allowed: u32) -> u32 {
    let first = preferred & 0x1F;
    if first != 0 && allowed & (1 << (first - 1)) != 0 {
        first
    } else if allowed != 0 {
        allowed.trailing_zeros() + 1
    } else {
        0
    }
}

/// `size` bytes (a multiple of 4 KiB) aligned to `align` in segment `seg`
/// (1-based) of adapter `id`.
pub fn take(id: usize, seg: u32, size: u64, align: u64) -> Option<Place> {
    let d = with_adapter(id, |a| a.segments.get(seg as usize - 1).copied()).flatten()?;
    if d.flags & SEGMENT_APERTURE != 0 {
        let kernel = crate::nt::ntos::mm::MmAllocateContiguousMemorySpecifyCache(size as usize, 0, u64::MAX, 0, 1);
        if kernel == 0 {
            return None;
        }
        unsafe { core::ptr::write_bytes(kernel as *mut u8, 0, size as usize) };
        let phys = crate::nt::ntos::mm::phys_of(kernel)?;
        return Some(Place::System { kernel, phys, cached: d.flags & SEGMENT_CACHE_COHERENT != 0 });
    }
    // In use: allocations, the primary, the present engine's tables.
    let mut list = TAKEN.lock();
    let mut busy: Vec<(u64, u64)> = list.iter().filter(|t| t.0 == id && t.1 == seg).map(|t| (t.2, t.3)).collect();
    let primaries = with_adapter(id, |a| a.primaries.clone()).unwrap_or_default();
    busy.extend(primaries.iter().filter(|p| p.segment == seg).map(|p| (p.address, p.address + p.primary.size)));
    if let Some((_, start, stop)) = super::gpummu::video_in_use(id).filter(|u| u.0 == seg) {
        busy.push((start, stop));
    }
    let align = align.max(4096);
    let end = d.base + d.size;
    let mut at = d.base;
    let address = loop {
        at = at.div_ceil(align) * align;
        if at + size > end {
            return None;
        }
        match busy.iter().filter(|&&(s, e)| at < e && s < at + size).map(|&(_, e)| e).max() {
            Some(after) => at = after,
            None => break at,
        }
    };
    list.push((id, seg, address, address + size));
    drop(list);
    let cpu = if d.flags & SEGMENT_CPU_VISIBLE != 0 && d.cpu != 0 { d.cpu + (address - d.base) } else { 0 };
    // Cleared, so no program sees what the last one left there. Video
    // memory reached only through a CPU host aperture is cleared once the
    // driver has made the allocation (allocation.rs, programs' ones; not yet
    // the context allocations).
    if cpu != 0 {
        let va = crate::nt::ntos::mm::MmMapIoSpace(cpu, size as usize, WRITE_COMBINED);
        if va != 0 {
            unsafe { core::ptr::write_bytes(va as *mut u8, 0, size as usize) };
            crate::nt::ntos::mm::MmUnmapIoSpace(va, size as usize);
        }
    }
    Some(Place::Video { address, cpu })
}

/// CPU host aperture pages taken: (adapter, segment, first, count).
static APERTURE: Mutex<Vec<(usize, u32, u32, u32)>> = Mutex::new(Vec::new());

/// `pages` pages of segment `seg`'s CPU host aperture: the first, and the
/// CPU address of page 0 of the aperture.
pub fn aperture_take(id: usize, seg: u32, pages: u32) -> Option<(u32, u64)> {
    let (cpu, total) = with_adapter(id, |a| a.segments.get(seg as usize - 1).map(|s| s.aperture)).flatten()?;
    if cpu == 0 || pages == 0 || pages > total {
        return None;
    }
    let mut list = APERTURE.lock();
    let busy: Vec<(u32, u32)> = list.iter().filter(|t| t.0 == id && t.1 == seg).map(|t| (t.2, t.2 + t.3)).collect();
    let mut at = 0;
    loop {
        if at + pages > total {
            return None;
        }
        match busy.iter().filter(|&&(s, e)| at < e && s < at + pages).map(|&(_, e)| e).max() {
            Some(after) => at = after,
            None => break,
        }
    }
    list.push((id, seg, at, pages));
    Some((at, cpu))
}

pub fn aperture_give(id: usize, seg: u32, first: u32) {
    APERTURE.lock().retain(|t| !(t.0 == id && t.1 == seg && t.2 == first));
}

/// Give back what `take` gave.
pub fn give(id: usize, seg: u32, place: Place) {
    match place {
        Place::Video { address, .. } => TAKEN.lock().retain(|t| !(t.0 == id && t.1 == seg && t.2 == address)),
        Place::System { kernel, .. } => crate::nt::ntos::mm::MmFreeContiguousMemory(kernel),
    }
}

/// How the log shows a place.
pub fn describe(place: Place) -> alloc::string::String {
    match place {
        Place::Video { address, .. } => alloc::format!("{:#x}", address),
        Place::System { phys, .. } => alloc::format!("system memory {:#x}", phys),
    }
}
