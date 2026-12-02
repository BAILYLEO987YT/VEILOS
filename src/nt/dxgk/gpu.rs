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
// A WDDM 1.x driver with segments (K4) so far. NVIDIA's GpuMmu needs GPU
// virtual addresses for its DMA buffers and allocations (SubmitCommandVirtual,
// page tables): next, on the test PC.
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
struct Dma {
    va: u64,
    phys: u64,
    size: usize,
}

impl Dma {
    fn new(size: usize) -> Option<Dma> {
        Self::alloc(size, false)
    }

    /// Uncached: a GPU that doesn't snoop the CPU's caches reads what was
    /// written (NVIDIA ran an older copy of a cached paging buffer on the PC).
    fn new_uncached(size: usize) -> Option<Dma> {
        Self::alloc(size, true)
    }

    fn alloc(size: usize, uncached: bool) -> Option<Dma> {
        let size = (size.max(4096) + 4095) & !4095;
        let va = if uncached { mm::MmAllocateNonCachedMemory(size) } else { mm::MmAllocateContiguousMemory(size, u64::MAX) };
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

fn fence_done(id: usize) -> u32 {
    with_adapter(id, |a| a.fast).and_then(|f| fast_of(f as u64)).map_or(0, |f| f.fence_done.load(core::sync::atomic::Ordering::Acquire) as u32)
}

fn wait_fence(id: usize, fence: u32, ms: u64) -> bool {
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

fn call(id: usize, which: Ddi, handle: Option<u64>, args: *mut u8) -> Result<NtStatus, String> {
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

// -----| GpuMmu: the first work (W4, NVIDIA on the test PC) |-----
//
// NVIDIA (WDDM 3.2) is a GpuMmu driver: page table update mode 2 (the GPU
// writes page table entries from paging buffers, at physical addresses),
// 40-bit GPU virtual addresses, two levels (leaf 0: 128 KiB, 4 KiB pages;
// root 1: resizable, GetRootPageTableSize), both in segment 2 (video
// memory). Segment 1, its aperture, is the size of system memory: assumed
// to be system memory at its physical addresses.
//
// While tracing, once (an experiment, W4): the system process's address
// space made by hand and a paging buffer submitted in it.
// 1. The driver encodes page table entries (BuildPagingBuffer
//    UPDATE_PAGE_TABLE starts its paging buffer with them, 8 bytes each:
//    a leaf entry is (address >> 8) | valid, target bits above 32; a root
//    entry has the 4 KiB-page table's (address >> 8) | 1 in its upper
//    half, the 64 KiB one's in its lower).
// 2. Writing them needs the GPU: segment 2's "CPU address" is one page
//    mirrored at every offset over memory NVIDIA uses (markers written
//    through it reached the screen). So the tables at ROOT and LEAF are
//    only named, not written, so far.
// 3. SetRootPageTable on the system context, then an UPDATE_PAGE_TABLE
//    writing four entries into a system memory page, submitted with
//    SubmitCommandVirtual. On the PC (2026-12-02): with the context on node
//    0 nothing reached the GPU; on the paging node (5) the runlist is
//    resubmitted and PBDMA 1 fetches, but the paging buffer doesn't run
//    (the page is unchanged) and no DMA completion is reported.
//
// DXGK_BUILDPAGINGBUFFER_UPDATEPAGETABLE (at 0x28; 0x68): PageTableLevel 0,
// hAllocation 8, PageTableAddress 0x10 (D3DGPU_PHYSICAL_ADDRESS: SegmentId,
// pad, SegmentOffset), pPageTableEntries 0x20, StartIndex 0x28,
// NumPageTableEntries 0x2C, Flags 0x34, DriverProtection 0x38,
// AllocationOffsetInBytes 0x40, hProcess 0x48, UpdateMode 0x50,
// pPageTableEntries64KB 0x58, FirstPteVirtualAddress 0x60.
// DXGKARG_BUILDPAGINGBUFFER: hSystemContext 0x128, DmaBufferGpuVirtualAddress
// 0x130, DmaBufferWriteOffset 0x138. DXGK_PTE (0x10): flags (Valid 0, Zero
// 1, CacheCoherent 2, ReadOnly 3, NoExecute 4, Segment 5-9, LargePage 10),
// PageAddress (>> 12). DXGKARG_SUBMITCOMMANDVIRTUAL (0x40): hContext 0,
// DmaBufferVirtualAddress 8, DmaBufferSize 0x10, pDmaBufferPrivateData 0x18,
// DmaBufferPrivateDataSize 0x20, DmaBufferUmdPrivateDataSize 0x24,
// SubmissionFenceId 0x28, VidPnSourceId 0x2C, FlipInterval 0x30, Flags
// 0x34, EngineOrdinal 0x38, NodeOrdinal 0x3C.

const OP_UPDATE_PAGE_TABLE: u32 = 11;
const DDI_SUBMIT_COMMAND_VIRTUAL: Ddi = Ddi(0, 0x2D0);
const TARGET: u64 = 32 << 20;

fn hex(p: *const u8, n: usize) -> String {
    let mut s = String::new();
    for i in 0..n {
        s.push_str(&format!("{:02x}", unsafe { core::ptr::read_volatile(p.add(i)) }));
        if i % 4 == 3 {
            s.push(' ');
        }
    }
    s
}

/// DXGK_PTE flags: Valid 0, CacheCoherent 2, Segment 5-9,
/// PageTablePageSize 17-18 (4 KiB 0).
fn pte(segment: u32, page: u64, coherent: bool) -> [u8; 0x10] {
    let flags: u64 = 1 | ((coherent as u64) << 2) | ((segment as u64 & 0x1F) << 5);
    let mut e = [0u8; 0x10];
    e[0..8].copy_from_slice(&flags.to_le_bytes());
    e[8..16].copy_from_slice(&page.to_le_bytes());
    e
}

/// A paging buffer the driver builds for an UPDATE_PAGE_TABLE of `entries`
/// at `level`, written at segment 2 `table` from index `start`; the buffer
/// at GPU virtual address `va`. (status, DMA bytes, private bytes).
fn build_update(id: usize, sys: &super::device::System, dma: &Dma, private: &mut [u8], level: u32, (segment, table): (u32, u64), start: u32, entries: &mut [u8], va: u64) -> Result<(NtStatus, u64, u64), String> {
    let n = (entries.len() / 0x10) as u32;
    // The 64 KiB-page entries beside them (a dual page table): none valid.
    // NVIDIA reads them for a root entry (a null list faulted on the PC).
    let mut big = vec![0u8; entries.len()];
    let mut a = vec![0u8; 0x140];
    unsafe {
        let q = a.as_mut_ptr();
        wr::<u64>(q, 0, dma.va);
        wr::<u32>(q, 8, dma.size as u32);
        wr::<u64>(q, 0x10, private.as_mut_ptr() as u64);
        wr::<u32>(q, 0x18, private.len() as u32);
        wr::<u32>(q, 0x1C, OP_UPDATE_PAGE_TABLE);
        let u = q.add(0x28);
        wr::<u32>(u, 0, level);
        wr::<u32>(u, 0x10, segment);
        wr::<u64>(u, 0x18, table);
        wr::<u64>(u, 0x20, entries.as_mut_ptr() as u64);
        wr::<u32>(u, 0x28, start);
        wr::<u32>(u, 0x2C, n);
        // The process whose page table it is: NVIDIA reads it (a null one
        // faulted on the PC).
        wr::<u64>(u, 0x48, sys.process);
        wr::<u32>(u, 0x50, 2); // DXGK_PAGETABLEUPDATE_GPU_PHYSICAL
        wr::<u64>(u, 0x58, big.as_mut_ptr() as u64);
        wr::<u64>(q, 0x128, sys.context);
        wr::<u64>(q, 0x130, va);
    }
    let st = call(id, DDI_BUILD_PAGING_BUFFER, None, a.as_mut_ptr())?;
    let (dma_end, priv_end): (u64, u64) = unsafe { (rd(a.as_ptr(), 0), rd(a.as_ptr(), 0x10)) };
    Ok((st, dma_end.wrapping_sub(dma.va), priv_end.wrapping_sub(private.as_ptr() as u64)))
}

/// The driver's own encoding of `entries` at `level`: NVIDIA's paging
/// buffer for an update starts with the entries as it writes them, 8 bytes
/// each (seen on the PC: (address >> 8) | valid). Built, not submitted.
fn encode(id: usize, sys: &super::device::System, dma: &Dma, private: &mut [u8], level: u32, entries: &mut [u8]) -> Option<Vec<u8>> {
    let n = entries.len() / 0x10;
    unsafe { core::ptr::write_bytes(dma.va as *mut u8, 0, n * 8) };
    match build_update(id, sys, dma, private, level, (2, TARGET), 0, entries, VA_BASE) {
        Ok((st, used, _)) if st >= 0 && used as usize >= n * 8 => {
            Some(unsafe { core::slice::from_raw_parts(dma.va as *const u8, n * 8) }.to_vec())
        }
        Ok((st, used, _)) => {
            note(id, format!("GpuMmu: encoding level {} -> {:#010x}, {} bytes", level, st as u32, used));
            None
        }
        Err(why) => {
            note(id, format!("GpuMmu: encoding level {}: {}", level, why));
            None
        }
    }
}

/// The system process's GPU address space: its root table (8192 entries)
/// and one leaf table (64 MiB of 4 KiB pages) in system memory, mapping
/// VA_BASE.. to the DMA buffer's pages.
const VA_BASE: u64 = 1 << 32;
const ROOT_ENTRIES: u32 = 8192;
const DDI_SET_ROOT_PAGE_TABLE: Ddi = Ddi(0, 0x2D8);
/// DxgkDdiMapCpuHostAperture; DXGKARG_MAPCPUHOSTAPERTURE (0x28): hAllocation 0,
/// SegmentId (u16) 8, PhysicalAdapterIndex (u16) 0xA, NumberOfPages 0x10,
/// pCpuHostAperturePages (u32s) 0x18, pMemorySegmentPages (u64s) 0x20.
const DDI_MAP_CPU_HOST_APERTURE: Ddi = Ddi(0, 0x2E8);

pub fn first_gpu_work(id: usize, sys: &super::device::System) {
    let Some(seg2) = with_adapter(id, |a| a.segments.get(1).copied()).flatten() else { return };
    let paging = with_adapter(id, |a| a.paging).unwrap_or((0, 0, 0));
    let Some(dma) = Dma::new_uncached(paging.1.max(sys.dma_size).max(0x10000) as usize) else { return };
    let mut private = vec![0u8; paging.2.max(sys.private_size).max(0x1000) as usize];
    if seg2.cpu == 0 {
        note(id, String::from("GpuMmu work: segment 2 has no CPU window"));
        return;
    }
    // No writes through segment 2's "CPU window": it's one page mirrored
    // at every offset, over memory NVIDIA uses (its markers reached the
    // screen, and NVIDIA's interrupt handler logged errors after them).
    let _ = seg2;
    // The encodings: the DMA buffer's pages (system memory, segment 1) as
    // leaf entries, the leaf table (segment 2) as a root entry.
    let pages = (dma.size / 4096) as u64;
    // Not cache coherent: the buffer is uncached.
    let mut leaf_in: Vec<u8> = (0..pages).flat_map(|i| pte(1, (dma.phys >> 12) + i, false)).collect();
    let Some(leaf_out) = encode(id, sys, &dma, &mut private, 0, &mut leaf_in) else { return };
    // Both tables in video memory, where GPUMMUCAPS puts every level
    // (segment 2), written through segment 2's CPU host aperture: pages of
    // it mapped onto theirs with DxgkDdiMapCpuHostAperture. The root's 16
    // pages at ROOT (NVIDIA refuses a context whose root is elsewhere), the
    // leaf's 32 right after it.
    const ROOT: u64 = 34 << 20;
    let root_pages = (ROOT_ENTRIES as u64 * 8 / 4096) as u32;
    let leaf_at = ROOT + root_pages as u64 * 4096;
    let table_pages = root_pages + (128 << 10) / 4096;
    let mut root_in = pte(2, leaf_at >> 12, false).to_vec();
    let Some(root_out) = encode(id, sys, &dma, &mut private, 1, &mut root_in) else { return };
    note(id, format!("GpuMmu work: page {:#x} as a leaf entry: {}; the leaf table (segment 2 {:#x}) as a root entry: {}",
        dma.phys, hex(leaf_out.as_ptr(), 8), leaf_at, hex(root_out.as_ptr(), 8)));
    let mut aperture: Vec<u32> = (0..table_pages).collect();
    let mut segment: Vec<u64> = (0..table_pages as u64).map(|i| (ROOT >> 12) + i).collect();
    let mut m = [0u8; 0x28];
    unsafe {
        wr::<u16>(m.as_mut_ptr(), 8, 2);
        wr::<u64>(m.as_mut_ptr(), 0x10, table_pages as u64);
        wr::<u64>(m.as_mut_ptr(), 0x18, aperture.as_mut_ptr() as u64);
        wr::<u64>(m.as_mut_ptr(), 0x20, segment.as_mut_ptr() as u64);
    }
    let st = call(id, DDI_MAP_CPU_HOST_APERTURE, None, m.as_mut_ptr()).unwrap_or(-1);
    note(id, format!("GpuMmu work: DxgkDdiMapCpuHostAperture({} pages: aperture 0.. onto segment 2 {:#x}) -> {:#010x}", table_pages, ROOT, st as u32));
    if st < 0 {
        return;
    }
    let tables = ntos::mm::MmMapIoSpace(seg2.cpu, table_pages as usize * 4096, 0);
    if tables == 0 {
        return;
    }
    let ri = (VA_BASE >> 26) as usize;
    let li = ((VA_BASE >> 12) & 0x3FFF) as usize;
    let leaf_cpu = tables + root_pages as u64 * 4096;
    unsafe {
        core::ptr::write_bytes(tables as *mut u8, 0, table_pages as usize * 4096);
        core::ptr::copy_nonoverlapping(root_out.as_ptr(), (tables as *mut u8).add(ri * 8), 8);
        core::ptr::copy_nonoverlapping(leaf_out.as_ptr(), (leaf_cpu as *mut u8).add(li * 8), leaf_out.len());
    }
    // The root's first entries (NVIDIA reserved 0x4000000+0x8000000 in
    // this process, root entries 1 and 2: whether it fills them in ours)
    // and ours, read back through the aperture.
    let roots = |when: &str| {
        note(id, format!("GpuMmu work: root entries {}: 0-3 {}, {} {}; leaf entry {} {}",
            when, hex(tables as *const u8, 32), ri, hex((tables + ri as u64 * 8) as *const u8, 8), li, hex((leaf_cpu + li as u64 * 8) as *const u8, 8)));
    };
    roots("as written");
    // nv91: the channel's page directory IS ROOT, but read through PRAMIN
    // it held none of the above (entry 64 0xffffffff, NVIDIA's entry 1
    // there): the aperture's pages land elsewhere. What MapCpuHostAperture
    // left in its page arrays, then the tables written through PRAMIN.
    note(id, format!("GpuMmu work: after MapCpuHostAperture, aperture pages {:?}.., segment pages {:#x?}..", &aperture[..4], &segment[..4]));
    let mut root_img = vec![0u8; root_pages as usize * 4096];
    root_img[ri * 8..ri * 8 + 8].copy_from_slice(&root_out[..8]);
    let mut leaf_img = vec![0u8; 128 << 10];
    leaf_img[li * 8..li * 8 + leaf_out.len()].copy_from_slice(&leaf_out);
    pramin_write(id, ROOT, &root_img);
    pramin_write(id, leaf_at, &leaf_img);
    log_fifo(id, "before the submission");
    // The context uses them.
    let mut r = [0u8; 0x20];
    unsafe {
        wr::<u64>(r.as_mut_ptr(), 0, sys.context);
        wr::<u32>(r.as_mut_ptr(), 8, 2);
        wr::<u64>(r.as_mut_ptr(), 0x10, ROOT);
        wr::<u32>(r.as_mut_ptr(), 0x18, ROOT_ENTRIES);
    }
    let (f, ctx) = ddi(id, DDI_SET_ROOT_PAGE_TABLE);
    if f == 0 {
        note(id, String::from("GpuMmu work: no DxgkDdiSetRootPageTable"));
        return;
    }
    let set: extern "win64" fn(u64, *const u8) = unsafe { core::mem::transmute(f) };
    let calls_before = ntos::calltrace::seq();
    set(ctx, r.as_ptr());
    log_calls(id, calls_before, "DxgkDdiSetRootPageTable");
    log_channels(id, "after SetRootPageTable");
    ke::set_irql(0);
    roots("after SetRootPageTable");
    log_instance(id, "after SetRootPageTable");
    note(id, format!("GpuMmu work: DxgkDdiSetRootPageTable(context {:#x}, segment 2 {:#x}, {} entries) done; VA {:#x} maps the DMA buffer", sys.context, ROOT, ROOT_ENTRIES, VA_BASE));
    // The work: four entries written at the target, by the GPU.
    let mut ptes: Vec<u8> = (0..4u64).flat_map(|i| pte(2, 0x3000 + i, false)).collect();
    // The target in video memory, after the tables: NVIDIA writes page
    // tables in video memory whatever segment it's told (nv92: segment 1
    // came out as a copy to video memory at the system address). Read
    // back through PRAMIN.
    let sink = leaf_at + (128 << 10);
    pramin_write(id, sink, &[0xA5u8; 64]);
    note(id, format!("GpuMmu work: the target: segment 2 {:#x}, before: {}", sink, hex(pramin_read(id, sink, 32).as_ptr(), 32)));
    let (st, used, pused) = match build_update(id, sys, &dma, &mut private, 0, (2, sink), 0, &mut ptes, VA_BASE) {
        Ok(r) => r,
        Err(why) => {
            note(id, format!("GpuMmu work: {}", why));
            return;
        }
    };
    note(id, format!("GpuMmu work: the update -> {:#010x}: {} DMA bytes; {}", st as u32, used, hex(dma.va as *const u8, (used as usize).min(96))));
    if st < 0 || used == 0 || used > dma.size as u64 {
        return;
    }
    let fence = fence_done(id).wrapping_add(1).max(1);
    let mut v = [0u8; 0x40];
    unsafe {
        let q = v.as_mut_ptr();
        wr::<u64>(q, 0, sys.context);
        wr::<u64>(q, 8, VA_BASE);
        wr::<u32>(q, 0x10, used as u32);
        wr::<u64>(q, 0x18, private.as_mut_ptr() as u64);
        wr::<u32>(q, 0x20, pused as u32);
        wr::<u32>(q, 0x28, fence);
        wr::<u32>(q, 0x34, SUBMIT_PAGING);
        wr::<u32>(q, 0x3C, sys.node);
    }
    let calls_before = ntos::calltrace::seq();
    let st = call(id, DDI_SUBMIT_COMMAND_VIRTUAL, None, v.as_mut_ptr()).unwrap_or(-1);
    log_calls(id, calls_before, "DxgkDdiSubmitCommandVirtual");
    // Its timer (KeSetTimerEx(timer, due, period, dpc); the KDPC's
    // DeferredRoutine at 0x18): what it is and whether it fires.
    let mut timer = 0u64;
    for n in calls_before..ntos::calltrace::seq() {
        if ntos::calltrace::what_at(n).map(ntos::calltrace::name_of).as_deref() == Some("KeSetTimerEx") {
            if let Some([t, due, period]) = ntos::calltrace::args_at(n) {
                timer = t;
                let dpc = unsafe { core::ptr::read_volatile((t + 0x30) as *const u64) };
                let routine = if dpc != 0 && crate::mm::memory::is_mapped(dpc + 0x18) { unsafe { core::ptr::read_volatile((dpc + 0x18) as *const u64) } } else { 0 };
                let mut at = String::new();
                let _ = ntos::seh::write_address(&mut at, routine);
                note(id, format!("GpuMmu work: the submit's timer {:#x}: due {} (100 ns, negative: relative), period {}, DPC {:#x} running {}", t, due as i64, period as i32, dpc, at));
            }
        }
    }
    log_channels(id, "right after the submit");
    // (DxgkDdiResumeContext, 0x448, here never returned on the PC: it
    // waits, without a timeout, on an event in the context NVIDIA's
    // parked channel never sets.)
    let after_submit = ntos::calltrace::seq();
    let wait: i64 = -500_000; // 50 ms
    ke::KeDelayExecutionThread(0, 0, &wait);
    log_channels(id, "50 ms after the submit");
    if timer != 0 {
        note(id, format!("GpuMmu work: the submit's timer is {}", if ntos::dpc::timer_pending(timer) { "still waiting" } else { "no longer waiting (fired or cancelled)" }));
    }
    log_calls(id, after_submit, "the driver, in the 50 ms after the submit,");
    roots("50 ms after the submit");
    log_instance(id, "50 ms after the submit");
    log_pri_timeout(id);
    note(id, format!("GpuMmu work: DxgkDdiSubmitCommandVirtual(paging, VA {:#x}, {} bytes, fence {}) -> {:#010x}", VA_BASE, used, fence, st as u32));
    if st >= 0 {
        // The experiment: the channel NVIDIA left disabled, enabled again
        // (PCCSR ENABLE_SET, bit 10, as nouveau does), and whether PBDMA 1
        // then fetches our commands. The log saved first: it may hang.
        crate::task::terminal::save_kernel_log_now("before the channel enable test");
        enable_parked_channel(id);
        let wait: i64 = -1_000_000; // 100 ms
        ke::KeDelayExecutionThread(0, 0, &wait);
        log_channels(id, "100 ms after ENABLE_SET");
        note(id, format!("GpuMmu work: the target 100 ms after ENABLE_SET: {}", hex(pramin_read(id, sink, 32).as_ptr(), 32)));
        roots("after ENABLE_SET");
        let done = wait_fence(id, fence, 2000);
        log_fifo(id, "2 s after the submission");
        note(id, format!("GpuMmu work: the target after: {}", hex(pramin_read(id, sink, 32).as_ptr(), 32)));
        if let Some(f) = with_adapter(id, |a| a.fast).and_then(|f| fast_of(f as u64)) {
            let types: Vec<String> = (0..16).filter_map(|t| {
                let n = f.notify_types[t].load(core::sync::atomic::Ordering::Relaxed);
                (n > 0).then(|| format!("type {}: {}", t, n))
            }).collect();
            note(id, format!("GpuMmu work: DxgkCbNotifyInterrupt calls so far: {}", types.join(", ")));
        }
        note(id, format!("GpuMmu work: fence {} {} (last reported {})", fence, if done { "done" } else { "NOT done in 2 s" }, fence_done(id)));
    }
    // The buffers stay: the GPU may still use them.
    core::mem::forget(dma);
    ntos::mm::MmUnmapIoSpace(tables, table_pages as usize * 4096);
}

/// Video memory at `addr` written through the PRAMIN window (0x1700 =
/// address >> 16, then 0x700000 + the low 16 bits), NVIDIA's value of
/// 0x1700 put back after.
fn pramin_write(id: usize, addr: u64, data: &[u8]) {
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
fn pramin_read(id: usize, addr: u64, n: usize) -> Vec<u8> {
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
fn log_instance(id: usize, when: &str) {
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

/// PTIMER's PRI timeout record (0x9080 control, 0x9084/0x9088 the saved
/// address and data, 0x908c FECS's error code): NVIDIA logs a PRI timeout
/// (ETW event 10, code 0x8d) while it submits.
fn log_pri_timeout(id: usize) {
    let Some(bar0) = with_adapter(id, |a| a.memory.first().map(|m| m.0)).flatten() else { return };
    let v = ntos::mm::MmMapIoSpace(bar0 + 0x9000, 0x1000, 0);
    if v == 0 {
        return;
    }
    let r = |off: u64| unsafe { core::ptr::read_volatile((v + off) as *const u32) };
    note(id, format!("GpuMmu work: PRI timeout record: {:08x} {:08x} {:08x} {:08x}", r(0x80), r(0x84), r(0x88), r(0x8C)));
    ntos::mm::MmUnmapIoSpace(v, 0x1000);
}

/// PCCSR ENABLE_SET (bit 10 of 0x800004 + channel * 8) for the channel on
/// PBDMA 1 (its CHANNEL register, 0x42120), if NVIDIA left it disabled.
fn enable_parked_channel(id: usize) {
    let Some(bar0) = with_adapter(id, |a| a.memory.first().map(|m| m.0)).flatten() else { return };
    let pb = ntos::mm::MmMapIoSpace(bar0 + 0x42000, 0x1000, 0);
    let cc = ntos::mm::MmMapIoSpace(bar0 + 0x800000, 0x1000, 0);
    if pb != 0 && cc != 0 {
        let ch = unsafe { core::ptr::read_volatile((pb + 0x120) as *const u32) } & 0xFFF;
        if ch < 0x200 {
            let reg = (cc + 4 + ch as u64 * 8) as *mut u32;
            let before = unsafe { core::ptr::read_volatile(reg) };
            if before & 1 == 0 {
                unsafe { core::ptr::write_volatile(reg, before | 0x400) };
                let after = unsafe { core::ptr::read_volatile(reg) };
                note(id, format!("GpuMmu work: channel {} PCCSR {:08x} -> ENABLE_SET -> {:08x}", ch, before, after));
            } else {
                note(id, format!("GpuMmu work: channel {} PCCSR {:08x}: already enabled", ch, before));
            }
        }
    }
    if pb != 0 {
        ntos::mm::MmUnmapIoSpace(pb, 0x1000);
    }
    if cc != 0 {
        ntos::mm::MmUnmapIoSpace(cc, 0x1000);
    }
}

/// NVIDIA's command fetch (GM107, nouveau's names; reads only): PFIFO's
/// interrupt 0x2100, the runlist 0x2270-0x2284, the channel table's first
/// entries 0x800000, and PBDMA 0's GPFIFO get/put and push buffer state
/// 0x40000-0x40100: whether a submission reached the GPU.
fn log_fifo(id: usize, when: &str) {
    let Some(bar0) = with_adapter(id, |a| a.memory.first().map(|m| m.0)).flatten() else { return };
    note(id, format!("GpuMmu work: command fetch {}:", when));
    // Only registers that exist: reading one that doesn't raises a bus
    // (MMIO fault) interrupt NVIDIA logs as an error.
    for &(off, len) in &[(0x2100u64, 0x4u64), (0x2270, 0x8), (0x2280, 0x28), (0x2640, 0x40), (0x40000, 0x4), (0x40008, 0x5c), (0x42000, 0x4), (0x42008, 0x5c), (0x42084, 0x1c), (0x420a0, 0x4), (0x420ac, 0x8), (0x420c0, 0x20), (0x420e0, 0x1c), (0x42100, 0x30), (0x800000, 0x100)] {
        let va = ntos::mm::MmMapIoSpace(bar0 + (off & !0xFFF), 0x1000, 0);
        if va == 0 {
            continue;
        }
        let base = va + (off & 0xFFF);
        for row in (0..len).step_by(0x20) {
            let mut line = format!("  {:#08x}:", off + row);
            for k in (0..0x20u64).step_by(4).filter(|k| row + k < len) {
                line.push_str(&format!(" {:08x}", unsafe { core::ptr::read_volatile((base + row + k) as *const u32) }));
            }
            note(id, line);
        }
        ntos::mm::MmUnmapIoSpace(va, 0x1000);
    }
}

/// The driver's calls into VEILOS since `from` (calltrace's numbering),
/// while tracing: what a DDI did.
fn log_calls(id: usize, from: u64, what: &str) {
    let to = ntos::calltrace::seq();
    let mut names: Vec<String> = Vec::new();
    for n in from..to.min(from + 64) {
        if let Some(w) = ntos::calltrace::what_at(n) {
            names.push(ntos::calltrace::name_of(w));
        }
    }
    note(id, format!("GpuMmu work: {} made {} call(s) into VEILOS: {}", what, to - from, names.join(", ")));
}

/// Channels 16-19's control words (PCCSR 0x800080+: instance, then bit 0
/// enable, 22 PBDMA faulted, 23 engine faulted, 24-27 status, 28 busy) and
/// PBDMA 1's status, while tracing.
fn log_channels(id: usize, when: &str) {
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
