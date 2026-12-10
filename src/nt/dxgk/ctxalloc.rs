// VEILOS: context allocations (WDDM_DESIGN.md, W5b)
//
// A WDDM 2 driver gives a context, or a device, memory of its own that no
// program sees (NVIDIA: its program contexts' state): it asks dxgkrnl for
// a "context allocation" while it makes the context
// (DxgkCbCreateContextAllocation), and may map it in the context's GPU
// address space (DxgkCbMapContextAllocation).
//
// VidMm places one in the segment the driver prefers:
// - a memory segment (video memory): first fit, clear of W4's primary
//   and the present engine's page tables;
// - an aperture segment (system memory the GPU reaches through its page
//   tables): contiguous system pages, cleared.
// Mapping takes a range of the owner process's GPU address space (gpuva.rs).
// Not yet: writing that range's page tables (a program's address space has
// none yet), paging the allocation in (DXGK_OPERATION_INIT_CONTEXT_RESOURCE)
// and DxgkCbUpdateContextAllocation.
//
// Layouts (d3dkmddi.h, checked in k1's layout.c):
//   DXGKARGCB_CREATECONTEXTALLOCATION (0x58): ContextAllocationFlags 0
//     (SharedAcrossContexts bit 0), hAdapter 8, hDevice 0x10, hContext
//     0x18, hDriverAllocation 0x20, Size 0x28, Alignment 0x30,
//     SupportedSegmentSet 0x34, EvictionSegmentSet 0x38, PreferredSegment
//     0x3C, HintedBank 0x40, Flags 0x44, hAllocation 0x48 (out),
//     PhysicalAdapterIndex 0x50.
//   DXGKARGCB_MAPCONTEXTALLOCATION (0x40): BaseAddress 0, MinimumAddress 8,
//     MaximumAddress 0x10, hAllocation 0x18, OffsetInPages 0x20,
//     SizeInPages 0x28, Protection 0x30, DriverProtection 0x38. Returns the
//     GPU virtual address (0: failed).
//   DxgkCbDestroyContextAllocation(hAdapter, hAllocation).

use alloc::{format, vec::Vec};
use spin::Mutex;

use super::{note, rd, with_adapter, wr};
use crate::nt::ntos::{NtStatus, STATUS_INVALID_PARAMETER, STATUS_NO_MEMORY, STATUS_SUCCESS};

/// DXGK_SEGMENTFLAGS.Aperture.
const SEGMENT_APERTURE: u32 = 1;

struct Allocation {
    adapter: usize,
    handle: u64,
    /// The process object it belongs to (dxgkrnl's handle).
    process: u64,
    segment: u32,
    /// Its address in the segment (video memory), or its system memory's
    /// kernel address (aperture).
    address: u64,
    size: u64,
    /// GPU virtual ranges it's mapped at.
    mapped: Vec<u64>,
}

static ALLOCATIONS: Mutex<Vec<Allocation>> = Mutex::new(Vec::new());
static NEXT: Mutex<u64> = Mutex::new(0);

fn new_handle() -> u64 {
    let mut n = NEXT.lock();
    *n += 1;
    0x5645_494C_0002_0000 + *n
}

/// The adapter a DXGKRNL_INTERFACE DeviceHandle is.
fn adapter_of(h: u64) -> Option<usize> {
    super::fast_of(h).map(|f| f.id)
}

/// The lowest free `size` bytes of video segment `seg` (1-based), aligned.
fn place_video(id: usize, seg: u32, base: u64, end: u64, size: u64, align: u64) -> Option<u64> {
    // In use: context allocations, the primary, the present engine's tables.
    let mut busy: Vec<(u64, u64)> = ALLOCATIONS.lock().iter().filter(|a| a.adapter == id && a.segment == seg).map(|a| (a.address, a.address + a.size)).collect();
    if let Some(p) = with_adapter(id, |a| a.primary).flatten().filter(|p| p.segment == seg) {
        busy.push((p.address, p.address + p.primary.size));
    }
    if let Some((_, start, stop)) = super::gpummu::video_in_use(id).filter(|u| u.0 == seg) {
        busy.push((start, stop));
    }
    let mut at = base;
    loop {
        at = at.div_ceil(align) * align;
        if at + size > end {
            return None;
        }
        match busy.iter().filter(|&&(s, e)| at < e && s < at + size).map(|&(_, e)| e).max() {
            Some(after) => at = after,
            None => return Some(at),
        }
    }
}

/// DxgkCbCreateContextAllocation(pArgs).
pub extern "win64" fn create_context_allocation(a: *mut u8) -> NtStatus {
    if a.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    let (flags, adapter, device, context, driver, size, align, supported, preferred, aflags): (u32, u64, u64, u64, u64, u64, u32, u32, u32, u32) = unsafe {
        (rd(a, 0), rd(a, 8), rd(a, 0x10), rd(a, 0x18), rd(a, 0x20), rd(a, 0x28), rd(a, 0x30), rd(a, 0x34), rd(a, 0x3C), rd(a, 0x44))
    };
    let Some(id) = adapter_of(adapter) else { return STATUS_INVALID_PARAMETER };
    if size == 0 {
        return STATUS_INVALID_PARAMETER;
    }
    // Its owner: the context's process, else the device's.
    let owner = if context != 0 { context } else { device };
    let Some(process) = super::kmt::process_of(owner) else {
        note(id, format!("DxgkCbCreateContextAllocation: device {:#x} / context {:#x} isn't dxgkrnl's", device, context));
        return STATUS_INVALID_PARAMETER;
    };
    let segs = with_adapter(id, |a| a.segments.clone()).unwrap_or_default();
    // The preferred segment if it may hold it, else the first that may.
    let first = preferred & 0x1F;
    let seg = if first != 0 && supported & (1 << (first - 1)) != 0 { first } else if supported != 0 { supported.trailing_zeros() + 1 } else { 0 };
    let Some(d) = (seg != 0).then(|| segs.get(seg as usize - 1)).flatten() else {
        note(id, format!("DxgkCbCreateContextAllocation: no segment for it (supported {:#x}, preferred {:#x})", supported, preferred));
        return STATUS_INVALID_PARAMETER;
    };
    let align = (align as u64).max(4096);
    let size = size.div_ceil(4096) * 4096;
    let aperture = d.flags & SEGMENT_APERTURE != 0;
    let address = if aperture {
        let va = crate::nt::ntos::mm::MmAllocateContiguousMemorySpecifyCache(size as usize, 0, u64::MAX, 0, 1);
        if va != 0 {
            unsafe { core::ptr::write_bytes(va as *mut u8, 0, size as usize) };
        }
        va
    } else {
        place_video(id, seg, d.base, d.base + d.size, size, align).unwrap_or(0)
    };
    if address == 0 {
        note(id, format!("DxgkCbCreateContextAllocation: no room for {:#x} bytes in segment {}", size, seg));
        return STATUS_NO_MEMORY;
    }
    let handle = new_handle();
    ALLOCATIONS.lock().push(Allocation { adapter: id, handle, process, segment: seg, address, size, mapped: Vec::new() });
    unsafe { wr::<u64>(a, 0x48, handle) };
    let at = if aperture {
        format!("system memory {:#x}", crate::nt::ntos::mm::phys_of(address).unwrap_or(0))
    } else {
        format!("{:#x}", address)
    };
    note(id, format!(
        "context allocation {:#x} (driver's {:#x}, flags {:#x}, allocation flags {:#x}) for {} {:#x}: {:#x} bytes in segment {} at {}",
        handle, driver, flags, aflags, if context != 0 { "context" } else { "device" }, owner, size, seg, at
    ));
    STATUS_SUCCESS
}

/// DxgkCbDestroyContextAllocation(hAdapter, hAllocation).
pub extern "win64" fn destroy_context_allocation(adapter: u64, handle: u64) -> NtStatus {
    let gone = {
        let mut list = ALLOCATIONS.lock();
        list.iter().position(|a| a.handle == handle).map(|i| list.remove(i))
    };
    let Some(a) = gone else { return STATUS_INVALID_PARAMETER };
    if let Some(id) = adapter_of(adapter) {
        note(id, format!("context allocation {:#x} destroyed", handle));
    }
    free(a);
    STATUS_SUCCESS
}

fn free(a: Allocation) {
    for va in &a.mapped {
        super::gpuva::release(a.process, *va);
    }
    let aperture = with_adapter(a.adapter, |ad| ad.segments.get(a.segment as usize - 1).map(|s| s.flags & SEGMENT_APERTURE != 0)).flatten().unwrap_or(false);
    if aperture {
        crate::nt::ntos::mm::MmFreeContiguousMemory(a.address);
    }
}

/// DxgkCbMapContextAllocation(hAdapter, pArgs): the GPU virtual address, 0
/// if it can't be mapped.
pub extern "win64" fn map_context_allocation(adapter: u64, a: *const u8) -> u64 {
    if a.is_null() {
        return 0;
    }
    let Some(id) = adapter_of(adapter) else { return 0 };
    let (base, min, max, handle, offset, pages, protection): (u64, u64, u64, u64, u64, u64, u32) = unsafe {
        (rd(a, 0), rd(a, 8), rd(a, 0x10), rd(a, 0x18), rd(a, 0x20), rd(a, 0x28), rd(a, 0x30))
    };
    let mut list = ALLOCATIONS.lock();
    let Some(al) = list.iter_mut().find(|x| x.handle == handle) else {
        note(id, format!("DxgkCbMapContextAllocation: no allocation {:#x}", handle));
        return 0;
    };
    let size = if pages == 0 { al.size.saturating_sub(offset * 4096) } else { pages * 4096 };
    if size == 0 || offset * 4096 + size > al.size {
        note(id, format!("DxgkCbMapContextAllocation: pages {}+{} outside allocation {:#x} ({:#x} bytes)", offset, pages, handle, al.size));
        return 0;
    }
    let max = if max == 0 { u64::MAX } else { max };
    let Some(va) = super::gpuva::reserve(al.process, size, 4096, base, min, max) else {
        note(id, format!("DxgkCbMapContextAllocation: no GPU address range for {:#x} bytes (base {:#x}, {:#x}-{:#x})", size, base, min, max));
        return 0;
    };
    al.mapped.push(va);
    note(id, format!(
        "context allocation {:#x} pages {}+{} mapped at GPU {:#x} in process {:#x} (protection {:#x}; page tables not written yet)",
        handle, offset, size / 4096, va, al.process, protection
    ));
    va
}

/// The adapter stopped: what its driver left goes.
pub fn adapter_stopped(id: usize) {
    let gone: Vec<Allocation> = {
        let mut list = ALLOCATIONS.lock();
        let (out, keep): (Vec<Allocation>, Vec<Allocation>) = core::mem::take(&mut *list).into_iter().partition(|a| a.adapter == id);
        *list = keep;
        out
    };
    if !gone.is_empty() {
        note(id, format!("{} context allocation(s) the driver left freed", gone.len()));
    }
    for a in gone {
        free(a);
    }
}
