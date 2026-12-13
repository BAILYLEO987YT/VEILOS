// VEILOS: VidMm's engine for a full WDDM driver's presents (W4 steps 2-4,
// WDDM_DESIGN.md)
//
// The desktop draws into a copy in system memory (graphics.rs). A full
// WDDM driver's primary can't always be filled byte for byte (NVIDIA's
// isn't linear), so a present is the driver's blit:
//
// 1. at start, a staging surface (a standard allocation the driver
//    describes) in the aperture segment: system pages, an MDL over them,
//    and a MAP_APERTURE_SEGMENT paging operation (BuildPagingBuffer) the
//    driver's GPU runs, submitted with a fence;
// 2. per present, the changed rows copied into the staging surface, a
//    Present (Blt, staging to primary) into the system context's DMA
//    buffer, Patch with the two allocations' places, SubmitCommand with
//    the next fence;
// 3. the driver reports fences from its interrupt routine
//    (DxgkCbNotifyInterrupt, DMA completed: cb.rs keeps the last); a
//    present waits a little for the one before it (the staging surface is
//    reused), else keeps its rectangle for the next.
//
// A WDDM 1.x driver with segments (K4). A GpuMmu driver (NVIDIA) presents
// through gpummu.rs: GPU virtual addresses, page tables, the copy engine.
//
// Layouts (d3dkmddi.h, checked in k1's layout.c):
//   DXGKARG_BUILDPAGINGBUFFER (0x140): pDmaBuffer 0, DmaSize 8,
//     pDmaBufferPrivateData 0x10, DmaBufferPrivateDataSize 0x18, Operation
//     0x1C (MAP_APERTURE_SEGMENT 5, UNMAP 6), MultipassOffset 0x20; at 0x28
//     MapApertureSegment: hDevice 0, hAllocation 8, SegmentId 0x10,
//     OffsetInPages 0x18, NumberOfPages 0x20, pMdl 0x28, Flags 0x30,
//     MdlOffset 0x34.
//   DXGKARG_PRESENT (0xA8): pDmaBuffer 0, DmaSize 8, pDmaBufferPrivateData
//     0x10, DmaBufferPrivateDataSize 0x18, pAllocationList 0x20,
//     pPatchLocationListOut 0x28, PatchLocationListOutSize 0x30,
//     MultipassOffset 0x34, Color 0x38, DstRect 0x3C, SrcRect 0x4C,
//     SubRectCnt 0x5C, pDstSubRects 0x60, FlipInterval 0x68, Flags 0x6C
//     (Blt bit 0), DmaBufferSegmentId 0x70, DmaBufferPhysicalAddress 0x78.
//   DXGK_ALLOCATIONLIST (0x18): hDeviceSpecificAllocation 0, flags 8
//     (WriteOperation bit 0, SegmentId bits 1-5), PhysicalAddress 0x10. A
//     present's: [DXGK_PRESENT_SOURCE_INDEX 1], [_DESTINATION_INDEX 2].
//   DXGKARG_PATCH (0x78): hContext 0, DmaBufferSegmentId 8,
//     DmaBufferPhysicalAddress 0x10, pDmaBuffer 0x18, DmaBufferSize 0x20,
//     Submission start 0x24 / end 0x28, pDmaBufferPrivateData 0x30,
//     DmaBufferPrivateDataSize 0x38, private start 0x3C / end 0x40,
//     pAllocationList 0x48, AllocationListSize 0x50, pPatchLocationList
//     0x58, PatchLocationListSize 0x60, its submission's start 0x64 and
//     length 0x68, SubmissionFenceId 0x6C, Flags 0x70, EngineOrdinal 0x74.
//   DXGKARG_SUBMITCOMMAND (0x60): hContext 0, DmaBufferSegmentId 8,
//     DmaBufferPhysicalAddress 0x10, DmaBufferSize 0x18, start 0x1C / end
//     0x20, pDmaBufferPrivateData 0x28, DmaBufferPrivateDataSize 0x30,
//     private start 0x34 / end 0x38, SubmissionFenceId 0x3C, VidPnSourceId
//     0x40, FlipInterval 0x44, Flags 0x48 (Paging bit 0, Present 1),
//     EngineOrdinal 0x4C, DmaBufferVirtualAddress 0x50, NodeOrdinal 0x58.
//   D3DKMDT_STAGINGSURFACEDATA (0xC): Width, Height, Pitch (out).
//   DRIVER_INITIALIZATION_DATA: DxgkDdiPatch 0xC8, DxgkDdiSubmitCommand
//     0xD0, DxgkDdiBuildPagingBuffer 0xE0, DxgkDdiPresent 0x1B0.

use alloc::{collections::BTreeMap, format, string::String, vec, vec::Vec};
use spin::Mutex;

use super::{ddi, fast_of, note, rd, with_adapter, wr, Ddi};
use crate::nt::ntos::{self, ke, mm, NtStatus};

const DDI_PATCH: Ddi = Ddi(0, 0xC8);
const DDI_SUBMIT_COMMAND: Ddi = Ddi(0, 0xD0);
const DDI_BUILD_PAGING_BUFFER: Ddi = Ddi(0, 0xE0);
const DDI_PRESENT: Ddi = Ddi(0, 0x1B0);

const STANDARD_STAGING: u32 = 3;
const OP_MAP_APERTURE: u32 = 5;
const OP_UNMAP_APERTURE: u32 = 6;
const SUBMIT_PAGING: u32 = 1;
const SUBMIT_PRESENT: u32 = 2;
const STATUS_GRAPHICS_INSUFFICIENT_DMA_BUFFER: NtStatus = 0xC01E_0001u32 as i32;

/// How long a present waits for the one before it.
const WAIT_MS: u64 = 50;

/// A buffer the GPU reads: kernel address, physical address, size.
pub(super) struct Dma {
    pub va: u64,
    pub phys: u64,
    pub size: usize,
}

/// MEMORY_CACHING_TYPE MmWriteCombined.
const MM_WRITE_COMBINED: u32 = 2;

impl Dma {
    fn new(size: usize) -> Option<Dma> {
        Self::alloc(size, false)
    }

    /// Uncached: a GPU that doesn't snoop the CPU's caches reads what was
    /// written (NVIDIA ran an older copy of a cached paging buffer on the PC).
    pub fn new_uncached(size: usize) -> Option<Dma> {
        Self::alloc(size, true)
    }

    /// Write-combining: like uncached for the GPU (nothing stays in the
    /// CPU's caches once an sfence drains the buffers), but the CPU's writes
    /// go out in bursts. For large surfaces the CPU only writes.
    pub fn new_write_combined(size: usize) -> Option<Dma> {
        Self::alloc_cache(size, MM_WRITE_COMBINED)
    }

    fn alloc(size: usize, uncached: bool) -> Option<Dma> {
        let size = (size.max(4096) + 4095) & !4095;
        let va = if uncached { mm::MmAllocateNonCachedMemory(size) } else { mm::MmAllocateContiguousMemory(size, u64::MAX) };
        Self::zeroed(va, size)
    }

    fn alloc_cache(size: usize, cache: u32) -> Option<Dma> {
        let size = (size.max(4096) + 4095) & !4095;
        Self::zeroed(mm::MmAllocateContiguousMemorySpecifyCache(size, 0, u64::MAX, 0, cache), size)
    }

    fn zeroed(va: u64, size: usize) -> Option<Dma> {
        if va == 0 {
            return None;
        }
        unsafe { core::ptr::write_bytes(va as *mut u8, 0, size) };
        Some(Dma { va, phys: mm::MmGetPhysicalAddress(va), size })
    }
}

impl Drop for Dma {
    fn drop(&mut self) {
        mm::MmFreeContiguousMemory(self.va);
    }
}

struct Staging {
    allocation: super::vidmm::Primary,
    pitch: u32,
    width: u32,
    height: u32,
    memory: Dma,
    mdl: *mut u8,
    segment: u32,
    page: u64,
}

/// One adapter's engine.
struct Engine {
    context: u64,
    device: u64,
    /// The DMA buffer and its private data (system memory: the driver's
    /// DMA buffers are in segment 0, its paging buffers too).
    dma: Dma,
    private: Vec<u8>,
    fence: u32,
    staging: Option<Staging>,
    primary: (u64, u32, u64), // allocation, segment, address
    /// Rectangles waiting for the staging surface (x0, y0, x1, y1).
    pending: Option<(usize, usize, usize, usize)>,
    presents: u64,
    skipped: u64,
}

unsafe impl Send for Engine {}

static ENGINES: Mutex<BTreeMap<usize, Engine>> = Mutex::new(BTreeMap::new());

pub(super) fn fence_done(id: usize) -> u32 {
    with_adapter(id, |a| a.fast).and_then(|f| fast_of(f as u64)).map_or(0, |f| f.fence_done.load(core::sync::atomic::Ordering::Acquire) as u32)
}

/// One submission at a time on an adapter: the present engines' and
/// programs' (submit.rs).
pub(super) static SUBMIT: Mutex<()> = Mutex::new(());

/// The last fence `node` reported done.
pub(super) fn node_fence_done(id: usize, node: u32) -> u32 {
    with_adapter(id, |a| a.fast)
        .and_then(|f| fast_of(f as u64))
        .map_or(0, |f| f.node_fence_done[(node as usize).min(15)].load(core::sync::atomic::Ordering::Acquire) as u32)
}

/// The fence an engine on `node` goes by: its node's, once the driver has
/// reported one there, else the adapter's (as before nodes were counted).
pub(super) fn engine_fence_done(id: usize, node: u32) -> u32 {
    match node_fence_done(id, node) {
        0 => fence_done(id),
        f => f,
    }
}

pub(super) fn wait_node_fence(id: usize, node: u32, fence: u32, ms: u64) -> bool {
    let end = crate::arch::time::now_ms() + ms;
    loop {
        if engine_fence_done(id, node).wrapping_sub(fence) as i32 >= 0 {
            return true;
        }
        if crate::arch::time::now_ms() >= end {
            return false;
        }
        core::hint::spin_loop();
    }
}

pub(super) fn wait_fence(id: usize, fence: u32, ms: u64) -> bool {
    let end = crate::arch::time::now_ms() + ms;
    loop {
        if fence_done(id).wrapping_sub(fence) as i32 >= 0 {
            return true;
        }
        if crate::arch::time::now_ms() >= end {
            return false;
        }
        core::hint::spin_loop();
    }
}

pub(super) fn call(id: usize, which: Ddi, handle: Option<u64>, args: *mut u8) -> Result<NtStatus, String> {
    let (f, ctx) = ddi(id, which);
    if f == 0 {
        return Err(format!("the driver has no DDI at {:#x}", which.1));
    }
    let f: extern "win64" fn(u64, *mut u8) -> NtStatus = unsafe { core::mem::transmute(f) };
    let st = f(handle.unwrap_or(ctx), args);
    ke::set_irql(0);
    Ok(st)
}

/// Patch (if `list` has allocations) and submit the DMA buffer's first
/// `dma_used` bytes and its private data's first `private_used`, with the
/// next fence.
fn submit(id: usize, e: &mut Engine, dma_used: u32, private_used: u32, list: &mut [u8], entries: u32, flags: u32) -> Result<u32, String> {
    e.fence = e.fence.wrapping_add(1).max(1);
    let fence = e.fence;
    if entries > 0 {
        let mut p = [0u8; 0x78];
        unsafe {
            let q = p.as_mut_ptr();
            wr::<u64>(q, 0, e.context);
            wr::<u32>(q, 8, 0);
            wr::<u64>(q, 0x10, e.dma.phys);
            wr::<u64>(q, 0x18, e.dma.va);
            wr::<u32>(q, 0x20, e.dma.size as u32);
            wr::<u32>(q, 0x28, dma_used);
            wr::<u64>(q, 0x30, e.private.as_mut_ptr() as u64);
            wr::<u32>(q, 0x38, e.private.len() as u32);
            wr::<u32>(q, 0x40, private_used);
            wr::<u64>(q, 0x48, list.as_mut_ptr() as u64);
            wr::<u32>(q, 0x50, entries);
            wr::<u32>(q, 0x6C, fence);
        }
        let st = call(id, DDI_PATCH, None, p.as_mut_ptr())?;
        if st < 0 {
            return Err(format!("DxgkDdiPatch -> {:#010x}", st as u32));
        }
    }
    let mut s = [0u8; 0x60];
    unsafe {
        let q = s.as_mut_ptr();
        wr::<u64>(q, 0, e.context);
        wr::<u32>(q, 8, 0);
        wr::<u64>(q, 0x10, e.dma.phys);
        wr::<u32>(q, 0x18, e.dma.size as u32);
        wr::<u32>(q, 0x20, dma_used);
        wr::<u64>(q, 0x28, e.private.as_mut_ptr() as u64);
        wr::<u32>(q, 0x30, e.private.len() as u32);
        wr::<u32>(q, 0x38, private_used);
        wr::<u32>(q, 0x3C, fence);
        wr::<u32>(q, 0x48, flags);
    }
    let st = call(id, DDI_SUBMIT_COMMAND, None, s.as_mut_ptr())?;
    if st < 0 {
        return Err(format!("DxgkDdiSubmitCommand -> {:#010x}", st as u32));
    }
    Ok(fence)
}

/// A paging operation (`op`, its arguments written by `fill` at 0x28)
/// built and submitted, and waited for.
fn paging(id: usize, e: &mut Engine, op: u32, fill: impl Fn(*mut u8)) -> Result<(), String> {
    let mut a = vec![0u8; 0x140];
    unsafe {
        let q = a.as_mut_ptr();
        wr::<u64>(q, 0, e.dma.va);
        wr::<u32>(q, 8, e.dma.size as u32);
        wr::<u64>(q, 0x10, e.private.as_mut_ptr() as u64);
        wr::<u32>(q, 0x18, e.private.len() as u32);
        wr::<u32>(q, 0x1C, op);
        fill(q.add(0x28));
    }
    let st = call(id, DDI_BUILD_PAGING_BUFFER, None, a.as_mut_ptr())?;
    if st < 0 {
        return Err(format!("DxgkDdiBuildPagingBuffer (operation {}) -> {:#010x}", op, st as u32));
    }
    let (dma_end, priv_end): (u64, u64) = unsafe { (rd(a.as_ptr(), 0), rd(a.as_ptr(), 0x10)) };
    let dma_used = (dma_end - e.dma.va) as u32;
    let private_used = (priv_end - e.private.as_ptr() as u64) as u32;
    let fence = submit(id, e, dma_used, private_used, &mut [], 0, SUBMIT_PAGING)?;
    if !wait_fence(id, fence, 1000) {
        return Err(format!("paging operation {} (fence {}): not done in 1 s", op, fence));
    }
    Ok(())
}

/// The first segment with the Aperture flag (bit 0), 1-based.
fn aperture_segment(id: usize) -> Option<u32> {
    with_adapter(id, |a| a.segments.iter().position(|s| s.flags & 1 != 0).map(|i| i as u32 + 1)).flatten()
}

fn make_staging(id: usize, e: &mut Engine, w: u32, h: u32) -> Result<Staging, String> {
    let segment = aperture_segment(id).ok_or("no aperture segment")?;
    let mut surface = [0u8; 0xC];
    unsafe {
        wr::<u32>(surface.as_mut_ptr(), 0, w);
        wr::<u32>(surface.as_mut_ptr(), 4, h);
    }
    let (mut adata, rdata) = super::vidmm::standard_data(id, STANDARD_STAGING, &mut surface)?;
    let pitch: u32 = unsafe { rd(surface.as_ptr(), 8) };
    let allocation = super::vidmm::create_allocation(id, "staging", &mut adata, &rdata)?;
    let size = allocation.size.max(pitch as u64 * h as u64) as usize;
    let Some(memory) = Dma::new(size) else {
        super::vidmm::destroy_primary(id, &allocation);
        return Err(format!("no {} bytes of memory for the staging surface", size));
    };
    let mdl = mm::IoAllocateMdl(memory.va, memory.size as u32, 0, 0, core::ptr::null_mut());
    if mdl.is_null() {
        super::vidmm::destroy_primary(id, &allocation);
        return Err(String::from("no MDL for the staging surface"));
    }
    mm::MmBuildMdlForNonPagedPool(mdl);
    // The aperture's first pages (the one aperture allocation so far).
    let page = 0u64;
    let pages = (memory.size / 4096) as u64;
    let h_alloc = allocation.h_allocation;
    let device = e.device;
    let r = paging(id, e, OP_MAP_APERTURE, |m| unsafe {
        wr::<u64>(m, 0, device);
        wr::<u64>(m, 8, h_alloc);
        wr::<u32>(m, 0x10, segment);
        wr::<u64>(m, 0x18, page);
        wr::<u64>(m, 0x20, pages);
        wr::<u64>(m, 0x28, mdl as u64);
    });
    if let Err(why) = r {
        mm::IoFreeMdl(mdl);
        super::vidmm::destroy_primary(id, &allocation);
        return Err(why);
    }
    note(id, format!("staging surface {}x{} pitch {}: {} pages at aperture segment {} page {}", w, h, pitch, pages, segment, page));
    Ok(Staging { allocation, pitch, width: w, height: h, memory, mdl, segment, page })
}

/// After the mode set: the engine for presents, if the driver has the
/// DDIs (BuildPagingBuffer, Patch, SubmitCommand, Present) and isn't GpuMmu.
pub fn start(id: usize, sys: &super::device::System, primary: &super::vidmm::Placed, w: u32, h: u32) {
    let has = [DDI_BUILD_PAGING_BUFFER, DDI_PATCH, DDI_SUBMIT_COMMAND, DDI_PRESENT].iter().all(|&d| ddi(id, d).0 != 0);
    let gpummu = with_adapter(id, |a| a.wddm_version >= super::WDDM_2_0).unwrap_or(false);
    if !has || gpummu {
        note(id, format!("no present engine: {}", if !has { "the driver lacks a DDI it needs" } else { "GpuMmu (GPU virtual addresses) isn't done yet" }));
        return;
    }
    let paging = with_adapter(id, |a| a.paging).unwrap_or((0, 0, 0));
    if sys.dma_segments != 0 || paging.0 != 0 {
        note(id, format!("no present engine: DMA buffers in segments {:#x}, paging buffers in segment {} (only system memory so far)", sys.dma_segments, paging.0));
        return;
    }
    let Some(dma) = Dma::new((sys.dma_size.max(paging.1)) as usize) else {
        note(id, String::from("no present engine: no memory for a DMA buffer"));
        return;
    };
    let mut e = Engine {
        context: sys.context,
        device: sys.device,
        dma,
        private: vec![0u8; sys.private_size.max(paging.2).max(64) as usize],
        fence: fence_done(id),
        staging: None,
        primary: (primary.primary.h_allocation, primary.segment, primary.address),
        pending: None,
        presents: 0,
        skipped: 0,
    };
    match make_staging(id, &mut e, w, h) {
        Ok(s) => e.staging = Some(s),
        Err(why) => {
            note(id, format!("no present engine: {}", why));
            return;
        }
    }
    note(id, format!("present engine: context {:#x}, DMA buffer {} bytes, private data {} bytes", e.context, e.dma.size, e.private.len()));
    ENGINES.lock().insert(id, e);
}

/// Whether adapter `id` presents through its engine.
pub fn running(id: usize) -> bool {
    ENGINES.lock().contains_key(&id)
}

/// The desktop changed [x, x+w) x [y, y+h) of the shadow `src` (pitch
/// `stride` pixels): into the staging surface, and a blit of it.
pub fn present(id: usize, src: u64, stride: usize, x: usize, y: usize, w: usize, h: usize) {
    let Some(mut engines) = ENGINES.try_lock() else { return };
    let Some(e) = engines.get_mut(&id) else { return };
    let Some(st) = e.staging.as_ref() else { return };
    let (sw, sh) = (st.width as usize, st.height as usize);
    // The rectangle, with any left waiting, clipped to the surface.
    let (mut x0, mut y0, mut x1, mut y1) = (x, y, (x + w).min(sw), (y + h).min(sh));
    if let Some((a, b, c, d)) = e.pending.take() {
        (x0, y0, x1, y1) = (x0.min(a), y0.min(b), x1.max(c), y1.max(d));
    }
    if x0 >= x1 || y0 >= y1 {
        return;
    }
    // The staging surface is the last blit's source until it's done.
    if !wait_fence(id, e.fence, WAIT_MS) {
        e.pending = Some((x0, y0, x1, y1));
        e.skipped += 1;
        return;
    }
    let pitch = st.pitch as usize;
    for row in y0..y1 {
        unsafe {
            core::ptr::copy_nonoverlapping(
                (src as *const u32).add(row * stride + x0),
                (st.memory.va as *mut u8).add(row * pitch + x0 * 4) as *mut u32,
                x1 - x0,
            );
        }
    }
    if let Err(why) = blit(id, e, (x0, y0, x1, y1)) {
        if e.presents < 3 || e.skipped < 3 {
            note(id, format!("present: {}", why));
        }
        e.skipped += 1;
        return;
    }
    e.presents += 1;
    if e.presents == 1 || e.presents % 500 == 0 {
        note(id, format!("present {}: ({},{})-({},{}) through the engine (fence {}, done {}), {} waited", e.presents, x0, y0, x1, y1, e.fence, fence_done(id), e.skipped));
    }
}

fn blit(id: usize, e: &mut Engine, (x0, y0, x1, y1): (usize, usize, usize, usize)) -> Result<(), String> {
    let st = e.staging.as_ref().ok_or("no staging surface")?;
    // The allocation list: [1] the staging surface, [2] the primary.
    let mut list = [0u8; 3 * 0x18];
    unsafe {
        let l = list.as_mut_ptr();
        wr::<u64>(l, 0x18, st.allocation.h_allocation);
        wr::<u32>(l, 0x18 + 8, st.segment << 1);
        wr::<u64>(l, 0x18 + 0x10, st.page * 4096);
        wr::<u64>(l, 0x30, e.primary.0);
        wr::<u32>(l, 0x30 + 8, (e.primary.1 << 1) | 1);
        wr::<u64>(l, 0x30 + 0x10, e.primary.2);
    }
    let mut a = [0u8; 0xA8];
    let rect = |p: *mut u8| unsafe {
        wr::<i32>(p, 0, x0 as i32);
        wr::<i32>(p, 4, y0 as i32);
        wr::<i32>(p, 8, x1 as i32);
        wr::<i32>(p, 12, y1 as i32);
    };
    unsafe {
        let q = a.as_mut_ptr();
        wr::<u64>(q, 0, e.dma.va);
        wr::<u32>(q, 8, e.dma.size as u32);
        wr::<u64>(q, 0x10, e.private.as_mut_ptr() as u64);
        wr::<u32>(q, 0x18, e.private.len() as u32);
        wr::<u64>(q, 0x20, list.as_mut_ptr() as u64);
        rect(q.add(0x3C));
        rect(q.add(0x4C));
        wr::<u32>(q, 0x6C, 1); // Blt
        wr::<u32>(q, 0x70, 0);
        wr::<u64>(q, 0x78, e.dma.phys);
    }
    let r = call(id, DDI_PRESENT, Some(e.context), a.as_mut_ptr())?;
    if r == STATUS_GRAPHICS_INSUFFICIENT_DMA_BUFFER || r < 0 {
        return Err(format!("DxgkDdiPresent -> {:#010x}", r as u32));
    }
    let (dma_end, priv_end): (u64, u64) = unsafe { (rd(a.as_ptr(), 0), rd(a.as_ptr(), 0x10)) };
    let dma_used = (dma_end - e.dma.va) as u32;
    let private_used = (priv_end - e.private.as_ptr() as u64) as u32;
    submit(id, e, dma_used, private_used, &mut list, 3, SUBMIT_PRESENT)?;
    Ok(())
}

/// Before the driver stops: the last present waited for, the staging
/// surface unmapped from the aperture and destroyed.
pub fn stop(id: usize) {
    let Some(mut e) = ENGINES.lock().remove(&id) else { return };
    wait_fence(id, e.fence, 1000);
    if let Some(st) = e.staging.take() {
        let (segment, page, pages, h_alloc, device) = (st.segment, st.page, (st.memory.size / 4096) as u64, st.allocation.h_allocation, e.device);
        if let Err(why) = paging(id, &mut e, OP_UNMAP_APERTURE, |m| unsafe {
            wr::<u64>(m, 0, device);
            wr::<u64>(m, 8, h_alloc);
            wr::<u32>(m, 0x10, segment);
            wr::<u64>(m, 0x18, page);
            wr::<u64>(m, 0x20, pages);
        }) {
            note(id, format!("staging surface: {}", why));
        }
        mm::IoFreeMdl(st.mdl);
        super::vidmm::destroy_primary(id, &st.allocation);
    }
    note(id, format!("present engine stopped: {} present(s), {} waited, fence {} done {}", e.presents, e.skipped, e.fence, fence_done(id)));
}

// -----| GpuMmu diagnostics (gpummu.rs is the engine) |-----

/// Video memory at `addr` written through the PRAMIN window (0x1700 =
/// address >> 16, then 0x700000 + the low 16 bits), NVIDIA's value of
/// 0x1700 put back after.
pub(super) fn pramin_write(id: usize, addr: u64, data: &[u8]) {
    let Some(bar0) = with_adapter(id, |a| a.memory.first().map(|m| m.0)).flatten() else { return };
    let v = ntos::mm::MmMapIoSpace(bar0, 0x80_0000, 0);
    if v == 0 {
        return;
    }
    let saved = unsafe { core::ptr::read_volatile((v + 0x1700) as *const u32) };
    let mut window = u64::MAX;
    for (i, c) in data.chunks(4).enumerate() {
        let at = addr + i as u64 * 4;
        if at >> 16 != window {
            window = at >> 16;
            unsafe { core::ptr::write_volatile((v + 0x1700) as *mut u32, window as u32) };
        }
        let mut d = [0u8; 4];
        d[..c.len()].copy_from_slice(c);
        unsafe { core::ptr::write_volatile((v + 0x700000 + (at & 0xFFFF)) as *mut u32, u32::from_le_bytes(d)) };
    }
    unsafe { core::ptr::write_volatile((v + 0x1700) as *mut u32, saved) };
    ntos::mm::MmUnmapIoSpace(v, 0x80_0000);
}

/// `n` bytes of video memory at `addr`, through the PRAMIN window.
pub(super) fn pramin_read(id: usize, addr: u64, n: usize) -> Vec<u8> {
    let mut out = vec![0u8; n];
    let Some(bar0) = with_adapter(id, |a| a.memory.first().map(|m| m.0)).flatten() else { return out };
    let v = ntos::mm::MmMapIoSpace(bar0, 0x80_0000, 0);
    if v == 0 {
        return out;
    }
    let saved = unsafe { core::ptr::read_volatile((v + 0x1700) as *const u32) };
    for (i, c) in out.chunks_mut(4).enumerate() {
        let at = addr + i as u64 * 4;
        unsafe { core::ptr::write_volatile((v + 0x1700) as *mut u32, (at >> 16) as u32) };
        let d = unsafe { core::ptr::read_volatile((v + 0x700000 + (at & 0xFFFF)) as *const u32) }.to_le_bytes();
        c.copy_from_slice(&d[..c.len()]);
    }
    unsafe { core::ptr::write_volatile((v + 0x1700) as *mut u32, saved) };
    ntos::mm::MmUnmapIoSpace(v, 0x80_0000);
    out
}

/// The channel on PBDMA 1: its instance block (PCCSR's INST, 0x800000 +
/// channel * 8: bits 27:0 the block's address >> 12, 29:28 its target, 0
/// video memory) and in it the page directory the GPU walks (RAMIN 0x200
/// address and target, 0x204 the high bits, 0x208/0x20c the limit); then
/// that directory's entries 0-3 (NVIDIA's command ring, VA 0x43c8000, is
/// under entry 1) and 64 (ours). Video memory read through the PRAMIN
/// window (0x1700 = address >> 16, then 0x700000 + the low 16 bits),
/// which NVIDIA also uses: its value put back after.
pub(super) fn log_instance(id: usize, when: &str) {
    let Some(bar0) = with_adapter(id, |a| a.memory.first().map(|m| m.0)).flatten() else { return };
    let v = ntos::mm::MmMapIoSpace(bar0, 0x80_0000 + 0x1000, 0);
    if v == 0 {
        return;
    }
    let r = |off: u64| unsafe { core::ptr::read_volatile((v + off) as *const u32) };
    let w = |off: u64, x: u32| unsafe { core::ptr::write_volatile((v + off) as *mut u32, x) };
    let ch = (r(0x42120) & 0xFFF) as u64;
    let inst = r(0x800000 + ch * 8);
    let mut s = format!("GpuMmu work: channel {} instance {:08x} {}", ch, inst, when);
    if inst >> 28 & 3 == 0 && ch < 0x200 {
        let block = (inst as u64 & 0x0FFF_FFFF) << 12;
        let saved = r(0x1700);
        let read = |addr: u64| {
            w(0x1700, (addr >> 16) as u32);
            r(0x700000 + (addr & 0xFFFF))
        };
        let pd: Vec<u32> = (0..4).map(|i| read(block + 0x200 + i * 4)).collect();
        s.push_str(&format!(": page directory {:08x} {:08x}, limit {:08x} {:08x}", pd[0], pd[1], pd[2], pd[3]));
        let dir = ((pd[1] as u64) << 32 | pd[0] as u64) & !0xFFF;
        if pd[0] & 3 == 0 {
            let e: Vec<String> = [0u64, 1, 2, 3, 64].iter().map(|&i| format!("{}: {:08x} {:08x}", i, read(dir + i * 8), read(dir + i * 8 + 4))).collect();
            s.push_str(&format!("; at {:#x} entries {}", dir, e.join(", ")));
            // Entry 64's 4 KiB-page table (high dword: address >> 8, low
            // bits its target, 1 video memory) and its first entries.
            let small = read(dir + 64 * 8 + 4);
            if small & 0xF == 1 {
                let t = ((small & !0xFF) as u64) << 8;
                s.push_str(&format!("; its leaf at {:#x}: {:08x} {:08x} {:08x} {:08x}", t, read(t), read(t + 4), read(t + 8), read(t + 12)));
            }
        } else {
            s.push_str(&format!("; directory {:#x} not in video memory", dir));
        }
        w(0x1700, saved);
    }
    note(id, s);
    ntos::mm::MmUnmapIoSpace(v, 0x80_0000 + 0x1000);
}



/// Channels 16-19's control words (PCCSR 0x800080+: instance, then bit 0
/// enable, 22 PBDMA faulted, 23 engine faulted, 24-27 status, 28 busy) and
/// PBDMA 1's status, while tracing.
/// Where NVIDIA's engines are (Maxwell registers, from nouveau's public
/// documentation): FIFO engine status (0x2640 + 8i: bits 0-11 the current
/// channel, 13-15 context-switch state, 16-27 the next, 31 busy), each
/// PBDMA's status, channel, GP get/put and last method/data (0x40000 +
/// 0x2000i: +0x100, +0x120, +0x14/+0, +0xC0/+0xC4), PGRAPH's status and
/// interrupts (0x400700, 0x400100), FECS's current and next context
/// (0x409B00, 0x409B04) and mailbox (0x409800), and the enabled channels
/// (0x800000 + 8n: instance, state).
pub(super) fn log_engines(id: usize, when: &str) {
    let Some(bar0) = with_adapter(id, |a| a.memory.first().map(|m| m.0)).flatten() else { return };
    let read = |off: u64| -> u32 {
        let page = off & !0xFFF;
        let va = ntos::mm::MmMapIoSpace(bar0 + page, 0x1000, 0);
        if va == 0 {
            return 0xDEAD_DEAD;
        }
        let v = unsafe { core::ptr::read_volatile((va + (off & 0xFFF)) as *const u32) };
        ntos::mm::MmUnmapIoSpace(va, 0x1000);
        v
    };
    let engines: Vec<String> = (0..4u64).map(|i| format!("{:08x}", read(0x2640 + 8 * i))).collect();
    let pbdmas: Vec<String> = (0..3u64).map(|i| {
        let b = 0x40000 + 0x2000 * i;
        format!("{}: status {:08x} channel {:08x} GP {:#x}/{:#x} method {:08x} data {:08x}",
            i, read(b + 0x100), read(b + 0x120), read(b + 0x14), read(b), read(b + 0xC0), read(b + 0xC4))
    }).collect();
    note(id, format!("engines {}: FIFO engine status {}; PBDMA {}; PGRAPH status {:08x} interrupts {:08x}; FECS context {:08x} next {:08x} mailbox {:08x}",
        when, engines.join(" "), pbdmas.join("; "), read(0x400700), read(0x400100), read(0x409B00), read(0x409B04), read(0x409800)));
    // Raw, for reading against nouveau's register documentation: PBDMA 0
    // (0x40000-0x401FF), PFIFO's interrupts, runlist and scheduler
    // registers, PGRAPH's access, exceptions and status words, and FECS's
    // control, status and mailboxes.
    let dump = |from: u64, n: u64| -> String {
        (0..n).map(|i| format!("{:08x}", read(from + 4 * i))).collect::<Vec<_>>().join(" ")
    };
    log_pbdma_position(id, 0, &read);
    for i in 0..2u64 {
        log_instance_block(id, (read(0x40000 + 0x2000 * i + 0x120) & 0xFFF) as u64, &read);
    }
    note(id, format!("  FIFO engine status and debug 0x2640: {}; PGRAPH 0x400380: {}; 0x404000: {}; 0x404490: {}; 0x400088: {}; FECS 0x409400: {}; 0x409c00: {}",
        dump(0x2640, 8), dump(0x400380, 8), dump(0x404000, 8), dump(0x404490, 4), dump(0x400088, 2), dump(0x409400, 8), dump(0x409c00, 8)));
    note(id, format!("  PBDMA 0 registers 0x40000: {}", dump(0x40000, 64)));
    note(id, format!("  PBDMA 0 registers 0x40100: {}", dump(0x40100, 64)));
    note(id, format!("  PFIFO 0x2100: {}; 0x2250: {}; 0x2620: {}; 0x2a30: {}",
        dump(0x2100, 4), dump(0x2250, 12), dump(0x2620, 8), dump(0x2a30, 2)));
    note(id, format!("  PGRAPH 0x400100: {}; 0x400500: {}; 0x400700: {}; FECS 0x409100: {}; 0x409800: {}; 0x409b00: {}; 0x409c18: {}",
        dump(0x400100, 4), dump(0x400500, 2), dump(0x400700, 8), dump(0x409100, 2), dump(0x409800, 8), dump(0x409b00, 4), dump(0x409c18, 2)));
    // The enabled channels (one page of the channel table at a time).
    let mut on = Vec::new();
    for page in 0..4u64 {
        let va = ntos::mm::MmMapIoSpace(bar0 + 0x800000 + page * 0x1000, 0x1000, 0);
        if va == 0 {
            break;
        }
        for n in 0..512u64 {
            let (inst, state) = unsafe {
                (core::ptr::read_volatile((va + n * 8) as *const u32), core::ptr::read_volatile((va + n * 8 + 4) as *const u32))
            };
            if state & 1 != 0 && on.len() < 24 {
                on.push(format!("{} {:08x} {:08x}", page * 512 + n, inst, state));
            }
        }
        ntos::mm::MmUnmapIoSpace(va, 0x1000);
    }
    note(id, format!("  enabled channels: {}", if on.is_empty() { String::from("none") } else { on.join(", ") }));
}

/// `n` bytes at GPU address `va` in the address space whose root page
/// table is at video memory `dir`, as the GPU would read them: the root
/// (64 MiB an entry; high dword (leaf >> 8) | 1 for a 4 KiB-page table in
/// video memory) and the leaf (low dword (address >> 8) | 1, high dword's
/// low bits 0 for video memory, else system memory) walked through PRAMIN,
/// as procmmu.rs writes them. Err: where the walk stopped.
pub(super) fn gpu_read(id: usize, dir: u64, va: u64, n: usize) -> Result<Vec<u8>, String> {
    let word = |a: u64| {
        let b = pramin_read(id, a, 4);
        u32::from_le_bytes([b[0], b[1], b[2], b[3]])
    };
    let mut out = Vec::with_capacity(n);
    let mut at = va;
    while out.len() < n {
        let ri = at >> 26;
        let (rlo, rhi) = (word(dir + ri * 8), word(dir + ri * 8 + 4));
        if rhi & 0xF != 1 {
            return Err(format!("root entry {} (for {:#x}) is {:08x} {:08x}", ri, at, rlo, rhi));
        }
        let leaf = ((rhi & !0xF) as u64) << 8;
        let li = (at >> 12) & 0x3FFF;
        let (lo, hi) = (word(leaf + li * 8), word(leaf + li * 8 + 4));
        if lo & 1 == 0 {
            return Err(format!("the page entry for {:#x} (table at {:#x}) is {:08x} {:08x}", at, leaf, lo, hi));
        }
        let page = ((lo & !0xF) as u64) << 8;
        let off = at & 0xFFF;
        let take = ((4096 - off) as usize).min(n - out.len());
        if hi & 7 == 0 {
            out.extend(pramin_read(id, page + off, take));
        } else {
            let p = (crate::mm::memory::get_phys_mem_offset().as_u64() + page + off) as *const u8;
            out.extend_from_slice(unsafe { core::slice::from_raw_parts(p, take) });
        }
        at += take as u64;
    }
    Ok(out)
}

/// Channel `ch`'s instance block, for comparing a stuck channel with one
/// that runs: RAMFC (its first 0x100 bytes, what the PBDMA is loaded
/// from) and 0x200-0x27F (page directory, then the engine context
/// pointers; graphics at 0x210/0x214, nouveau's gk104 layout), and the
/// first words at the graphics context pointer, read through the
/// channel's own page tables.
fn log_instance_block(id: usize, ch: u64, read: &dyn Fn(u64) -> u32) {
    let inst = read(0x800000 + ch * 8);
    if inst >> 28 & 3 != 0 || ch >= 0x1000 {
        note(id, format!("  channel {}'s instance {:08x} isn't in video memory", ch, inst));
        return;
    }
    let block = (inst as u64 & 0x0FFF_FFFF) << 12;
    let hex = |v: &[u8]| v.chunks(4).map(|c| format!("{:08x}", u32::from_le_bytes([c[0], c[1], c[2], c[3]]))).collect::<Vec<_>>().join(" ");
    let low = pramin_read(id, block, 0x100);
    let high = pramin_read(id, block + 0x200, 0x80);
    let w = |v: &[u8], i: usize| u32::from_le_bytes([v[i], v[i + 1], v[i + 2], v[i + 3]]);
    let dir = ((w(&high, 4) as u64) << 32 | w(&high, 0) as u64) & !0xFFF;
    let gr = (w(&high, 0x14) as u64) << 32 | (w(&high, 0x10) & !0xFFF) as u64;
    let ctx = if gr == 0 {
        String::from("no pointer")
    } else {
        match gpu_read(id, dir, gr, 0x80) {
            Ok(v) => hex(&v),
            Err(why) => why,
        }
    };
    note(id, format!(
        "  channel {} instance at {:#x}: RAMFC {}; 0x200: {}; graphics context at GPU {:#x}: {}",
        ch, block, hex(&low), hex(&high), gr, ctx
    ));
}

/// The commands PBDMA `i`'s channel is at: its page directory (from its
/// instance block), the GP entries around GP_GET (GP base 0x48/0x4C) and
/// the push buffer at GET (0x18/0x1C), read through its page tables.
fn log_pbdma_position(id: usize, i: u64, read: &dyn Fn(u64) -> u32) {
    let b = 0x40000 + 0x2000 * i;
    let ch = (read(b + 0x120) & 0xFFF) as u64;
    let inst = read(0x800000 + ch * 8);
    if inst >> 28 & 3 != 0 {
        note(id, format!("  PBDMA {}'s channel {}: instance {:08x} isn't in video memory", i, ch, inst));
        return;
    }
    let block = (inst as u64 & 0x0FFF_FFFF) << 12;
    let w = |a: u64| {
        let v = pramin_read(id, a, 4);
        u32::from_le_bytes([v[0], v[1], v[2], v[3]])
    };
    let dir = ((w(block + 0x204) as u64) << 32 | w(block + 0x200) as u64) & !0xFFF;
    let hex = |v: &[u8]| v.chunks(4).map(|c| format!("{:08x}", u32::from_le_bytes([c[0], c[1], c[2], c[3]]))).collect::<Vec<_>>().join(" ");
    let gp_base = ((read(b + 0x4C) & 0xFF) as u64) << 32 | (read(b + 0x48) & !7) as u64;
    let gp_get = read(b + 0x14) as u64;
    let gp = match gpu_read(id, dir, gp_base + gp_get.saturating_sub(1) * 8, 24) {
        Ok(v) => hex(&v),
        Err(why) => why,
    };
    let get = ((read(b + 0x1C) & 0xFF) as u64) << 32 | read(b + 0x18) as u64;
    let pb = match gpu_read(id, dir, get, 0x80) {
        Ok(v) => hex(&v),
        Err(why) => why,
    };
    note(id, format!(
        "  PBDMA {}'s channel {}: instance at {:#x}, page directory {:#x}; GP base {:#x}, entries {}-{}: {}; push buffer at GET {:#x}: {}",
        i, ch, block, dir, gp_base, gp_get.saturating_sub(1), gp_get + 1, gp, get, pb
    ));
}

pub(super) fn log_channels(id: usize, when: &str) {
    let Some(bar0) = with_adapter(id, |a| a.memory.first().map(|m| m.0)).flatten() else { return };
    let va = ntos::mm::MmMapIoSpace(bar0 + 0x800000, 0x1000, 0);
    let vb = ntos::mm::MmMapIoSpace(bar0 + 0x42000, 0x1000, 0);
    if va == 0 || vb == 0 {
        return;
    }
    let r = |base: u64, off: u64| unsafe { core::ptr::read_volatile((base + off) as *const u32) };
    note(id, format!("GpuMmu work: channels {}: 16 {:08x} {:08x}, 17 {:08x} {:08x}, 18 {:08x} {:08x}, 19 {:08x} {:08x}; PBDMA 1 status {:08x}, channel {:#x}, GP get/put {:#x}/{:#x}",
        when, r(va, 0x80), r(va, 0x84), r(va, 0x88), r(va, 0x8C), r(va, 0x90), r(va, 0x94), r(va, 0x98), r(va, 0x9C),
        r(vb, 0x100), r(vb, 0x120), r(vb, 0x14), r(vb, 0)));
    ntos::mm::MmUnmapIoSpace(va, 0x1000);
    ntos::mm::MmUnmapIoSpace(vb, 0x1000);
}
