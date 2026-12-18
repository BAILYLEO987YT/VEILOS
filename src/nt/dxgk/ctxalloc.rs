// VEILOS: context allocations (WDDM_DESIGN.md, W5b)
//
// A WDDM 2 driver gives a context, or a device, memory of its own that no
// program sees (NVIDIA: its program contexts' state): it asks dxgkrnl for
// a "context allocation" while it makes the context
// (DxgkCbCreateContextAllocation), and may map it in the context's GPU
// address space (DxgkCbMapContextAllocation).
//
// VidMm places one in the segment the driver prefers (vram.rs).
// Mapping takes a range of the owner process's GPU address space (gpuva.rs).
// One asked for with MapGpuVirtualAddress (flags bit 1) is dxgkrnl's to map:
// before its context's first submission (init_for_context) it gets a range
// of the process's GPU space, its page tables, and the driver's
// INIT_CONTEXT_RESOURCE paging buffer with that address, run on the paging
// engine (gpummu.rs). NVIDIA's graphics contexts have three such; without
// them the graphics engine wrote to GPU address 0 and stopped.
// Not yet: DxgkCbUpdateContextAllocation.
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

use super::{note, rd, vram, wr};
use crate::nt::ntos::{NtStatus, STATUS_INVALID_PARAMETER, STATUS_NO_MEMORY, STATUS_SUCCESS};

struct Allocation {
    adapter: usize,
    handle: u64,
    /// The process object it belongs to (dxgkrnl's handle).
    process: u64,
    segment: u32,
    place: vram::Place,
    size: u64,
    /// GPU virtual ranges it's mapped at.
    mapped: Vec<u64>,
    /// The driver's handle, the context (or for one shared across a
    /// device's contexts, 0) and device (dxgkrnl's handles), the flags,
    /// and the GPU address dxgkrnl mapped and initialized it at.
    driver: u64,
    context: u64,
    device: u64,
    flags: u32,
    /// DXGK_ALLOCATIONINFOFLAGS the driver gave it.
    aflags: u32,
    init: Option<u64>,
}

/// MapGpuVirtualAddress (DXGK_CREATECONTEXTALLOCATIONFLAGS bit 1).
const MAP_GPU_VA: u32 = 2;
/// ExplicitResidencyNotification (DXGK_ALLOCATIONINFOFLAGS_WDDM2_0, MSVC-checked).
const EXPLICIT_RESIDENCY: u32 = 0x1_0000;

/// Before `context`'s first submission (dxgkrnl's handles for it and its
/// device): its allocations that dxgkrnl maps, and its device's shared
/// ones, mapped and initialized by the driver's paging buffer.
pub fn init_for_context(id: usize, device: u64, context: u64) {
    let todo: Vec<(u64, u64, u32, vram::Place, u64, u64, u32)> = ALLOCATIONS.lock().iter()
        .filter(|a| a.adapter == id && a.flags & MAP_GPU_VA != 0 && a.init.is_none()
            && (a.context == context || (a.flags & 1 != 0 && a.device == device)))
        .map(|a| (a.handle, a.driver, a.segment, a.place, a.size, a.process, a.aflags))
        .collect();
    for (handle, driver, segment, place, size, process, aflags) in todo {
        let Some(va) = super::gpuva::reserve(process, size, 64 << 10, 0, 0, u64::MAX) else {
            note(id, format!("context allocation {:#x}: no GPU address range for {:#x} bytes", handle, size));
            continue;
        };
        let (target, address) = match place {
            vram::Place::Video { address, .. } => (super::procmmu::Target::Video(address), address),
            vram::Place::System { phys, cached, .. } => (super::procmmu::Target::System { phys, cached }, phys),
        };
        let tables = super::procmmu::map(id, process, handle, va, size / 4096, target);
        // Resident now: a driver that asked to be told (NVIDIA's graphics
        // context) learns where it is before initializing it.
        if aflags & EXPLICIT_RESIDENCY != 0 {
            let r = super::gpummu::notify_residency(id, driver, segment, address, true);
            note(id, format!("context allocation {:#x}: residency notified ({} {:#x}): {}", handle, segment, address,
                match &r { Ok(f) => format!("done (paging fence {})", f), Err(why) => why.clone() }));
        }
        let init = super::gpummu::init_context_resource(id, driver, segment, address, va);
        note(id, format!(
            "context allocation {:#x} for context {:#x}: mapped at GPU {:#x} ({}); InitContextResource: {}",
            handle, context, va, if tables { "page tables written" } else { "no page tables" },
            match &init { Ok(f) => format!("done (paging fence {})", f), Err(why) => why.clone() }
        ));
        if let Some(a) = ALLOCATIONS.lock().iter_mut().find(|a| a.handle == handle) {
            a.mapped.push(va);
            a.init = Some(va);
        }
    }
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
    let seg = vram::choose(preferred, supported);
    if seg == 0 {
        note(id, format!("DxgkCbCreateContextAllocation: no segment for it (supported {:#x}, preferred {:#x})", supported, preferred));
        return STATUS_INVALID_PARAMETER;
    }
    let size = size.div_ceil(4096) * 4096;
    let Some(place) = vram::take(id, seg, size, align as u64) else {
        note(id, format!("DxgkCbCreateContextAllocation: no room for {:#x} bytes in segment {}", size, seg));
        return STATUS_NO_MEMORY;
    };
    let handle = new_handle();
    ALLOCATIONS.lock().push(Allocation { adapter: id, handle, process, segment: seg, place, size, mapped: Vec::new(), driver, context, device, flags, aflags, init: None });
    unsafe { wr::<u64>(a, 0x48, handle) };
    let at = vram::describe(place);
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
    super::procmmu::unmap_owner(a.adapter, a.handle);
    for va in &a.mapped {
        super::gpuva::release(a.process, *va);
    }
    vram::give(a.adapter, a.segment, a.place);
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
    let target = match al.place {
        vram::Place::Video { address, .. } => super::procmmu::Target::Video(address + offset * 4096),
        vram::Place::System { phys, cached, .. } => super::procmmu::Target::System { phys: phys + offset * 4096, cached },
    };
    let (process, mapped_by) = (al.process, al.handle);
    drop(list);
    let tables = super::procmmu::map(id, process, mapped_by, va, size / 4096, target);
    note(id, format!(
        "context allocation {:#x} pages {}+{} mapped at GPU {:#x} in process {:#x} (protection {:#x}; {})",
        handle, offset, size / 4096, va, process, protection, if tables { "page tables written" } else { "no page tables" }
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
