// VEILOS: VidMm's present engine for a GpuMmu driver (W4, NVIDIA on the
// test PC; WDDM_DESIGN.md)
//
// A WDDM 2 GpuMmu driver runs its paging buffers at GPU virtual addresses
// in the system process's address space, whose page tables VidMm owns.
// What the PC showed (2026-12-02, nv89-nv93):
// - the system context's channel walks the root page table VidMm gives
//   DxgkDdiSetRootPageTable (its instance block's page directory is the
//   root's video memory: segment 2 offsets are video memory addresses);
// - writes through segment 2's CPU host aperture don't reach that memory,
//   so VidMm writes its tables through the PRAMIN window (gpu.rs);
// - the driver fills root entries for the range it reserved itself
//   (DxgkCbReserveGpuVirtualAddressRange, 0x4000000+0x8000000);
// - with the tables in place the copy engine runs the paging buffer and
//   the driver reports its fence (DMA_COMPLETED).
//
// So presents go: the desktop's changed rows into a staging surface in
// system memory, then a VIRTUAL_TRANSFER paging operation (the driver
// builds the copy engine's commands) from it to the primary, submitted on
// the system context with SubmitCommandVirtual.
//
// The address space (one root, two leaf tables of 64 MiB of 4 KiB pages
// each, at VA_BASE):
//   VA_BASE          the paging buffer (system memory)
//   VA_BASE + 16 MiB the first output's staging surface (system memory)
//   VA_BASE + 32 MiB the first output's primary (video memory)
//   VA_BASE + 64 MiB the second output's staging surface
//   VA_BASE + 80 MiB the second output's primary
// Entries (NVIDIA's encoding, from its UPDATE_PAGE_TABLE buffers): a leaf
// entry is (address >> 8) | 1 with the target in the high dword (0 video
// memory, 7 non-coherent system memory); a root entry has its 4 KiB-page
// table's (address >> 8) | 1 in the high dword.
//
// NVIDIA's primary is block-linear (nv94: the copy arrived byte for byte,
// the screen showed the desktop in 16x8-pixel tiles): GOBs of 64 bytes x 8
// rows, in blocks 16 GOBs (128 rows) tall (nv98's one-GOB guess gave 16
// vertical bars); its 0x870000 bytes are 120 GOBs (1920 pixels) x 9 block
// rows x 8 KiB. The primary's pages are mapped with memory kind 0xfe
// (generic block-linear): with it the memory system does the swizzle inside
// a GOB, so a GOB is eight plain 64-byte rows as the copy engine writes it
// (nv100: kind 0 with the Maxwell in-GOB order, and kind 0xfe with it, both
// scrambled pixels; kind 0xfe with plain rows was right). A VIRTUAL_TRANSFER
// copies bytes as they are, so the CPU places the pixels in the staging
// surface where their GOB has them (gob_offset), and the copy engine moves
// the blocks a present touched (8 KiB each, side by side along a block
// row). The staging surface is write-combining memory: uncached, the
// CPU's 16-byte writes went out one bus transaction at a time. The copy
// engine's own pitch-to-block-linear copy (MAXWELL_DMA_COPY_A, nv96/nv97)
// stopped the engine: NVIDIA's fence behind it never ran.
//
// DXGK_BUILDPAGINGBUFFER_TRANSFERVIRTUAL (at 0x28 of DXGKARG_BUILDPAGINGBUFFER;
// k1 layout.c): hAllocation 0, AllocationOffsetInBytes 8,
// TransferSizeInBytes 0x10, SourceVirtualAddress 0x18,
// DestinationVirtualAddress 0x20, SourcePageTable 0x28, TransferDirection
// 0x30 (SYSTEM_TO_LOCAL 1), Flags 0x34, DestinationPageTable 0x38.
// DXGKARG_BUILDPAGINGBUFFER: hSystemContext 0x128,
// DmaBufferGpuVirtualAddress 0x130.

use alloc::{collections::BTreeMap, format, string::String, vec, vec::Vec};
use spin::Mutex;

use super::gpu::{call, engine_fence_done, pramin_read, pramin_write, wait_node_fence, Dma};
use super::{ddi, note, rd, with_adapter, wr, Ddi};
use crate::nt::ntos::{self, NtStatus};

const DDI_BUILD_PAGING_BUFFER: Ddi = Ddi(0, 0xE0);
const DDI_SUBMIT_COMMAND_VIRTUAL: Ddi = Ddi(0, 0x2D0);
const DDI_SET_ROOT_PAGE_TABLE: Ddi = Ddi(0, 0x2D8);
const OP_VIRTUAL_TRANSFER: u32 = 8;
const OP_INIT_CONTEXT_RESOURCE: u32 = 10;
const OP_UPDATE_PAGE_TABLE: u32 = 11;
const OP_NOTIFY_RESIDENCY: u32 = 15;
const SYSTEM_TO_LOCAL: u32 = 1;
const SUBMIT_PAGING: u32 = 1;
const STATUS_GRAPHICS_INSUFFICIENT_DMA_BUFFER: NtStatus = 0xC01E_0001u32 as i32;

/// The tables in segment 2: the root (8192 entries, 64 KiB), its leaf
/// tables (128 KiB each) right after.
const ROOT: u64 = 34 << 20;
const ROOT_ENTRIES: u32 = 8192;
const LEAF: u64 = ROOT + ROOT_ENTRIES as u64 * 8;
const LEAF_ENTRIES: usize = 1 << 14;
const LEAVES: usize = 2;

const VA_BASE: u64 = 1 << 32;
const VA_DMA: u64 = VA_BASE;
/// Each output's staging surface and primary.
const VA_OUTPUTS: [(u64, u64); super::MAX_OUTPUTS] = [
    (VA_BASE + (16 << 20), VA_BASE + (32 << 20)),
    (VA_BASE + (64 << 20), VA_BASE + (80 << 20)),
];
/// The most a staging surface or a primary can be.
pub const SURFACE_MAX: usize = 16 << 20;

/// How long a present waits for the one before it.
const WAIT_MS: u64 = 50;

/// Paging buffers in flight: the DMA buffer is cut into this many slots, so
/// the copies of one present go to the GPU back to back.
const SLOTS: usize = 8;

struct Engine {
    context: u64,
    node: u32,
    dma: Dma,
    /// Bytes of each of the SLOTS paging buffers in `dma`, and the fence of
    /// each one's last copy.
    slot: usize,
    slot_fence: [u32; SLOTS],
    private: Vec<u8>,
    outputs: Vec<Output>,
    fence: u32,
    presents: u64,
    skipped: u64,
}

/// One output: its staging surface and primary.
struct Output {
    staging: Dma,
    /// GOBs across a row of blocks, and the primary's bytes.
    gobs: usize,
    size: usize,
    width: usize,
    height: usize,
    primary: u64,
    /// The primary's video memory address.
    vram: u64,
    /// Blocks per paging operation (halved when a DMA buffer is too small).
    chunk: usize,
    pending: Option<(usize, usize, usize, usize)>,
}

unsafe impl Send for Engine {}

static ENGINES: Mutex<BTreeMap<usize, Engine>> = Mutex::new(BTreeMap::new());

/// Memory kind of the primary's pages: generic block-linear.
const KIND_BLOCK_LINEAR: u32 = 0xFE;

/// Leaf entries for `pages` pages from `address`: video memory (target 0,
/// memory kind `kind` in bits 36-43) or non-coherent system memory (7).
fn leaf_entries(leaf: &mut [u8], va: u64, address: u64, pages: u64, video: Option<u32>) {
    let first = ((va - VA_BASE) >> 12) as usize;
    for i in 0..pages as usize {
        let at = (first + i) * 8;
        let lo = (((address + i as u64 * 4096) >> 8) | 1) as u32;
        leaf[at..at + 4].copy_from_slice(&lo.to_le_bytes());
        let hi = match video { Some(kind) => (kind & 0xFF) << 4, None => 7 };
        leaf[at + 4..at + 8].copy_from_slice(&hi.to_le_bytes());
    }
}

/// After the mode set, for a GpuMmu driver: the system process's address
/// space built and given to the system context, and the engine for presents.
/// `shown`: each output's primary and mode.
pub fn start(id: usize, sys: &super::device::System, shown: &[(super::vidmm::Placed, u32, u32)]) {
    match try_start(id, sys, shown) {
        Ok(e) => {
            note(id, format!("GpuMmu present engine: context {:#x} (node {}), {} paging buffers of {:#x} bytes, fence {}", e.context, e.node, SLOTS, e.slot, e.fence));
            for (i, o) in e.outputs.iter().enumerate() {
                note(id, format!("  source {}: primary {}x{} block-linear ({} GOBs across, {:#x} bytes) at video memory {:#x}, staging {:#x}",
                    i, o.width, o.height, o.gobs, o.size, o.vram, o.staging.phys));
            }
            ENGINES.lock().insert(id, e);
        }
        Err(why) => note(id, format!("no GpuMmu present engine: {}", why)),
    }
}

/// The bytes a block-linear `w`x`h` primary takes: whole GOBs across, whole
/// blocks of BLOCK_ROWS rows down.
pub fn surface_bytes(w: usize, h: usize) -> usize {
    (w * 4).div_ceil(64) * h.div_ceil(BLOCK_ROWS) * BLOCK_BYTES
}

/// An output's staging surface, and what its primary's layout is.
fn make_output(primary: &super::vidmm::Placed, w: usize, h: usize) -> Result<Output, String> {
    if primary.segment != 2 {
        return Err(format!("the primary is in segment {}, not video memory", primary.segment));
    }
    // Block-linear: GOBs across the row, blocks of BLOCK_ROWS rows.
    let size = primary.primary.size as usize;
    let gobs = (w * 4 + 63) / 64;
    let need = surface_bytes(w, h);
    if size < need {
        return Err(format!("the primary's {:#x} bytes are fewer than {}x{} block-linear needs ({:#x})", size, w, h, need));
    }
    let bytes = (size + 4095) & !4095;
    if bytes > SURFACE_MAX {
        return Err(format!("a {}-byte primary doesn't fit its 16 MiB of address space", bytes));
    }
    if primary.address + bytes as u64 > ROOT {
        return Err(format!("the primary at {:#x} reaches the page tables", primary.address));
    }
    let staging = Dma::new_write_combined(bytes).ok_or_else(|| format!("no {} bytes for the staging surface", bytes))?;
    Ok(Output { staging, gobs, size, width: w, height: h, primary: primary.primary.h_allocation, vram: primary.address, chunk: gobs, pending: None })
}

fn try_start(id: usize, sys: &super::device::System, shown: &[(super::vidmm::Placed, u32, u32)]) -> Result<Engine, String> {
    if sys.process == 0 || sys.context == 0 {
        return Err(String::from("no system process or context"));
    }
    if [DDI_BUILD_PAGING_BUFFER, DDI_SUBMIT_COMMAND_VIRTUAL, DDI_SET_ROOT_PAGE_TABLE].iter().any(|&d| ddi(id, d).0 == 0) {
        return Err(String::from("the driver lacks a DDI it needs"));
    }
    let mut outputs = Vec::new();
    for (i, (p, w, h)) in shown.iter().take(super::MAX_OUTPUTS).enumerate() {
        match make_output(p, *w as usize, *h as usize) {
            Ok(o) => outputs.push(o),
            Err(why) if i == 0 => return Err(why),
            Err(why) => {
                note(id, format!("source {} gets no presents: {}", i, why));
                break;
            }
        }
    }
    if outputs.is_empty() {
        return Err(String::from("no output to present to"));
    }
    let paging = with_adapter(id, |a| a.paging).unwrap_or((0, 0, 0));
    let slot = ((paging.1.max(sys.dma_size) as usize).clamp(0x1000, 2 << 20) + 4095) & !4095;
    let dma = Dma::new_uncached(slot * SLOTS).ok_or("no memory for the paging buffers")?;
    // The tables, written through PRAMIN before the context uses them.
    let mut root = vec![0u8; ROOT_ENTRIES as usize * 8];
    let ri = (VA_BASE >> 26) as usize * 8;
    for n in 0..LEAVES {
        let table = LEAF + (n * LEAF_ENTRIES * 8) as u64;
        root[ri + n * 8 + 4..ri + n * 8 + 8].copy_from_slice(&(((table >> 8) | 1) as u32).to_le_bytes());
    }
    let mut leaf = vec![0u8; LEAVES * LEAF_ENTRIES * 8];
    leaf_entries(&mut leaf, VA_DMA, dma.phys, (dma.size / 4096) as u64, None);
    for (o, &(va_staging, va_primary)) in outputs.iter().zip(&VA_OUTPUTS) {
        leaf_entries(&mut leaf, va_staging, o.staging.phys, (o.staging.size / 4096) as u64, None);
        leaf_entries(&mut leaf, va_primary, o.vram, o.size.div_ceil(4096) as u64, Some(KIND_BLOCK_LINEAR));
    }
    pramin_write(id, ROOT, &root);
    pramin_write(id, LEAF, &leaf);
    let mut r = [0u8; 0x20];
    unsafe {
        wr::<u64>(r.as_mut_ptr(), 0, sys.context);
        wr::<u32>(r.as_mut_ptr(), 8, 2);
        wr::<u64>(r.as_mut_ptr(), 0x10, ROOT);
        wr::<u32>(r.as_mut_ptr(), 0x18, ROOT_ENTRIES);
    }
    let (f, ctx) = ddi(id, DDI_SET_ROOT_PAGE_TABLE);
    let set: extern "win64" fn(u64, *const u8) = unsafe { core::mem::transmute(f) };
    ntos::with_kernel_gs(|| set(ctx, r.as_ptr()));
    ntos::ke::set_irql(0);
    if ntos::tracing() {
        super::gpu::log_instance(id, "after SetRootPageTable");
    }
    Ok(Engine {
        context: sys.context,
        node: sys.node,
        dma,
        slot,
        slot_fence: [0; SLOTS],
        private: vec![0u8; (paging.2.max(sys.private_size) as usize).max(0x1000)],
        outputs,
        fence: engine_fence_done(id, sys.node),
        presents: 0,
        skipped: 0,
    })
}

pub fn running(id: usize) -> bool {
    ENGINES.lock().contains_key(&id)
}

/// How many outputs the engine presents to.
pub fn outputs(id: usize) -> usize {
    ENGINES.lock().get(&id).map_or(0, |e| e.outputs.len())
}

/// The video memory the engine's page tables take while it runs: (segment,
/// start, end).
pub fn video_in_use(id: usize) -> Option<(u32, u64, u64)> {
    running(id).then_some((2, ROOT, LEAF + (LEAVES * LEAF_ENTRIES) as u64 * 8))
}

/// The desktop changed [x, x+w) x [y, y+h) of output `source`'s shadow `src`
/// (pitch `stride` pixels): into the staging surface, and the copy engine moves
/// those blocks to the primary.
pub fn present(id: usize, source: usize, src: u64, stride: usize, x: usize, y: usize, w: usize, h: usize) {
    let Some(mut engines) = ENGINES.try_lock() else { return };
    let Some(e) = engines.get_mut(&id) else { return };
    let Some(o) = e.outputs.get_mut(source) else { return };
    let (mut x0, mut y0, mut x1, mut y1) = (x, y, (x + w).min(o.width), (y + h).min(o.height));
    if let Some((a, b, c, d)) = o.pending.take() {
        (x0, y0, x1, y1) = (x0.min(a), y0.min(b), x1.max(c), y1.max(d));
    }
    if x0 >= x1 || y0 >= y1 {
        return;
    }
    // No wait for the copies still under way: one reading the staging
    // surface as it changes picks up some newer pixels, and the copy this
    // present submits brings the rest.
    // Whole GOB rows: 16 pixels, 64 bytes, one write-combined burst each.
    // (The rows themselves needn't be whole GOBs: the staging surface keeps
    // the rest.)
    let (x0, x1) = (x0 & !15, ((x1 + 15) & !15).min(o.width));
    for row in y0..y1 {
        let mut px = x0;
        while px < x1 {
            let n = (x1 - px).min(16);
            unsafe {
                core::ptr::copy_nonoverlapping(
                    (src as *const u32).add(row * stride + px) as *const u8,
                    (o.staging.va as *mut u8).add(gob_offset(px * 4, row, o.gobs)),
                    n * 4,
                );
            }
            px += n;
        }
    }
    // Out of the write-combining buffers before the GPU reads.
    unsafe { core::arch::x86_64::_mm_sfence() };
    // The blocks touched, block row by block row: those of one block row
    // are side by side, a chunk of them a copy.
    let (b0, b1) = (y0 / BLOCK_ROWS, (y1 + BLOCK_ROWS - 1) / BLOCK_ROWS);
    let (c0, c1) = (x0 / 16, (x1 + 15) / 16);
    let (gobs, size) = (o.gobs, o.size);
    let (mut b, mut c) = (b0, c0);
    while b < b1 {
        let n = e.outputs[source].chunk.min(c1 - c);
        let offset = (b * gobs + c) * BLOCK_BYTES;
        let len = (n * BLOCK_BYTES).min(size - offset);
        // The next slot, once the copy it last held is done (with SLOTS of
        // them, normally long since).
        let k = slot_of(e.fence.wrapping_add(1).max(1));
        if !wait_node_fence(id, e.node, e.slot_fence[k], WAIT_MS) {
            e.outputs[source].pending = Some((x0, (b * BLOCK_ROWS).max(y0), x1, y1));
            e.skipped += 1;
            break;
        }
        match transfer(id, e, source, k, offset as u64, len as u64) {
            Ok(fence) => {
                e.slot_fence[k] = fence;
                c += n;
                if c >= c1 {
                    (b, c) = (b + 1, c0);
                }
            }
            Err(Some(why)) => {
                if e.presents < 3 || e.skipped < 3 {
                    note(id, format!("GpuMmu present: {}", why));
                }
                e.skipped += 1;
                return;
            }
            // The DMA buffer was too small: fewer blocks at a time.
            Err(None) if e.outputs[source].chunk > 1 => e.outputs[source].chunk /= 2,
            Err(None) => return,
        }
    }
    e.presents += 1;
    let o = &e.outputs[source];
    if e.presents == 1 || e.presents % 500 == 0 {
        note(id, format!("GpuMmu present {} (source {}): ({},{})-({},{}) by the copy engine (fence {}, done {}), {} waited, up to {} block(s) a copy",
            e.presents, source, x0, y0, x1, y1, e.fence, engine_fence_done(id, e.node), e.skipped, o.chunk));
        if e.presents == 1 && ntos::tracing() {
            // Whether the copy arrived: the primary's first changed GOB,
            // read back through PRAMIN, beside the staging surface's.
            let done = wait_node_fence(id, e.node, e.fence, 500);
            let at = gob_offset(x0 * 4, y0, o.gobs) as u64;
            let vram = pramin_read(id, o.vram + at, 16);
            let sys = unsafe { core::slice::from_raw_parts((o.staging.va + at) as *const u8, 16) };
            note(id, format!("GpuMmu present 1: fence {}; the primary's GOB at row {} reads {:02x?}, the staging surface {:02x?}",
                if done { "done" } else { "NOT done in 500 ms" }, y0, vram, sys));
            super::gpu::log_channels(id, "after the first present");
        }
    }
}

/// A context allocation's first contents: the driver's INIT_CONTEXT_RESOURCE
/// paging buffer for it (at `address` in segment `segment`, mapped at GPU
/// `va` in its process's space), run on the paging engine and waited for.
/// Ok: its fence.
///
/// DXGK_BUILDPAGINGBUFFER_INITCONTEXTRESOURCE (at 0x28, checked with MSVC
/// against the WDK): hAllocation 0x28, Destination.SegmentId 0x30,
/// SegmentAddress 0x38, VirtualAddress 0x40 (no CPU mapping: 0),
/// GpuVirtualAddress 0x48.
pub fn init_context_resource(id: usize, driver: u64, segment: u32, address: u64, va: u64) -> Result<u32, String> {
    paging_op(id, OP_INIT_CONTEXT_RESOURCE, "init context resource", &|q| unsafe {
        wr::<u64>(q, 0x28, driver);
        wr::<u32>(q, 0x30, segment);
        wr::<u64>(q, 0x38, address);
        wr::<u64>(q, 0x48, va);
    })
}

/// Tell the driver an allocation it asked to hear about
/// (ExplicitResidencyNotification) is resident at `address` in segment
/// `segment`, or no longer is: NOTIFY_RESIDENCY, whose paging buffer (if
/// any) is run and waited for. NVIDIA learns its graphics context's
/// physical address this way, and hands it to its resource manager to
/// initialize the context there.
///
/// DXGK_BUILDPAGINGBUFFER_NOTIFYRESIDENCY (MSVC-checked): hAllocation 0x28,
/// PhysicalAddress.SegmentId 0x30, .SegmentOffset 0x38, Resident bit 0 of 0x40.
pub fn notify_residency(id: usize, driver: u64, segment: u32, address: u64, resident: bool) -> Result<u32, String> {
    paging_op(id, OP_NOTIFY_RESIDENCY, "notify residency", &|q| unsafe {
        wr::<u64>(q, 0x28, driver);
        wr::<u32>(q, 0x30, segment);
        wr::<u64>(q, 0x38, address);
        wr::<u32>(q, 0x40, resident as u32);
    })
}

/// The driver's own leaf entries for `pages` video memory pages of its
/// allocation `driver` (from `offset` bytes in it, at `address`), as
/// written at index `start` of the leaf at video memory `leaf`: an
/// UPDATE_PAGE_TABLE paging buffer is built, not submitted, and NVIDIA's
/// starts with the entries it would write, 8 bytes each. That's how the
/// allocation's memory kind (block-linear layouts) reaches the tables.
///
/// DXGK_BUILDPAGINGBUFFER_UPDATEPAGETABLE (at 0x28): PageTableLevel 0,
/// hAllocation 8, PageTableAddress 0x10 (SegmentId, then SegmentOffset at
/// 0x18), pPageTableEntries 0x20, StartIndex 0x28, NumPageTableEntries
/// 0x2C, Flags 0x34, DriverProtection 0x38, AllocationOffsetInBytes 0x40,
/// hProcess 0x48, UpdateMode 0x50, pPageTableEntries64KB 0x58,
/// FirstPteVirtualAddress 0x60. DXGK_PTE (0x10): flags (Valid 0, Segment
/// 5-9), then PageAddress (>> 12).
pub fn encode_video_entries(id: usize, driver: u64, process: u64, offset: u64, address: u64, pages: u32, leaf: u64, start: u32, va: u64) -> Result<Vec<u64>, String> {
    const SEGMENT: u64 = 2;
    let mut engines = ENGINES.lock();
    let e = engines.get_mut(&id).ok_or_else(|| String::from("no paging engine running"))?;
    let k = slot_of(e.fence.wrapping_add(1).max(1));
    if !wait_node_fence(id, e.node, e.slot_fence[k], 500) {
        return Err(format!("the paging buffer slot's last copy (fence {}) isn't done", e.slot_fence[k]));
    }
    if pages as usize * 8 > e.slot {
        return Err(format!("{} entries don't fit a paging buffer slot", pages));
    }
    let base = e.dma.va + (k * e.slot) as u64;
    unsafe { core::ptr::write_bytes(base as *mut u8, 0, pages as usize * 8) };
    let mut ptes = vec![0u8; pages as usize * 0x10];
    for i in 0..pages as usize {
        let flags: u64 = 1 | (SEGMENT << 5);
        ptes[i * 0x10..i * 0x10 + 8].copy_from_slice(&flags.to_le_bytes());
        ptes[i * 0x10 + 8..i * 0x10 + 16].copy_from_slice(&((address >> 12) + i as u64).to_le_bytes());
    }
    // The 64 KiB-page entries beside them: none valid (NVIDIA reads them).
    let mut big = vec![0u8; ptes.len()];
    let mut a = vec![0u8; 0x140];
    unsafe {
        let q = a.as_mut_ptr();
        wr::<u64>(q, 0, base);
        wr::<u32>(q, 8, e.slot as u32);
        wr::<u64>(q, 0x10, e.private.as_mut_ptr() as u64);
        wr::<u32>(q, 0x18, e.private.len() as u32);
        wr::<u32>(q, 0x1C, OP_UPDATE_PAGE_TABLE);
        let u = q.add(0x28);
        wr::<u32>(u, 0, 0);
        wr::<u64>(u, 8, driver);
        wr::<u32>(u, 0x10, SEGMENT as u32);
        wr::<u64>(u, 0x18, leaf);
        wr::<u64>(u, 0x20, ptes.as_mut_ptr() as u64);
        wr::<u32>(u, 0x28, start);
        wr::<u32>(u, 0x2C, pages);
        wr::<u64>(u, 0x40, offset);
        wr::<u64>(u, 0x48, process);
        wr::<u32>(u, 0x50, 2); // DXGK_PAGETABLEUPDATE_GPU_PHYSICAL
        wr::<u64>(u, 0x58, big.as_mut_ptr() as u64);
        wr::<u64>(u, 0x60, va);
        wr::<u64>(q, 0x128, e.context);
        wr::<u64>(q, 0x130, VA_DMA + (k * e.slot) as u64);
    }
    let st = ntos::with_kernel_gs(|| call(id, DDI_BUILD_PAGING_BUFFER, None, a.as_mut_ptr()))?;
    if st < 0 {
        return Err(format!("DxgkDdiBuildPagingBuffer (update page table) -> {:#010x}", st as u32));
    }
    let used = unsafe { rd::<u64>(a.as_ptr(), 0) }.wrapping_sub(base);
    if used < pages as u64 * 8 {
        return Err(format!("its paging buffer is {} bytes, short of {} entries", used, pages));
    }
    Ok((0..pages as u64).map(|i| unsafe { core::ptr::read_volatile((base + i * 8) as *const u64) }).collect())
}

/// One of the driver's paging operations: the arguments (`set` fills in
/// the operation's own fields), its paging buffer built in an engine slot,
/// submitted and waited for (a second at most). Ok(0): the driver did it
/// without the GPU.
fn paging_op(id: usize, op: u32, what: &str, set: &dyn Fn(*mut u8)) -> Result<u32, String> {
    let mut engines = ENGINES.lock();
    let e = engines.get_mut(&id).ok_or_else(|| String::from("no paging engine running"))?;
    let k = slot_of(e.fence.wrapping_add(1).max(1));
    if !wait_node_fence(id, e.node, e.slot_fence[k], 500) {
        return Err(format!("the paging buffer slot's last copy (fence {}) isn't done", e.slot_fence[k]));
    }
    let base = e.dma.va + (k * e.slot) as u64;
    let mut a = vec![0u8; 0x140];
    unsafe {
        let q = a.as_mut_ptr();
        wr::<u64>(q, 0, base);
        wr::<u32>(q, 8, e.slot as u32);
        wr::<u64>(q, 0x10, e.private.as_mut_ptr() as u64);
        wr::<u32>(q, 0x18, e.private.len() as u32);
        wr::<u32>(q, 0x1C, op);
        set(q);
        wr::<u64>(q, 0x128, e.context);
        wr::<u64>(q, 0x130, VA_DMA + (k * e.slot) as u64);
    }
    let st = ntos::with_kernel_gs(|| call(id, DDI_BUILD_PAGING_BUFFER, None, a.as_mut_ptr()))?;
    if st < 0 {
        return Err(format!("DxgkDdiBuildPagingBuffer ({}) -> {:#010x}", what, st as u32));
    }
    let (dma_end, priv_end): (u64, u64) = unsafe { (rd(a.as_ptr(), 0), rd(a.as_ptr(), 0x10)) };
    let used = dma_end.wrapping_sub(base);
    let pused = priv_end.wrapping_sub(e.private.as_ptr() as u64);
    if used == 0 {
        // Nothing for the GPU to do: the driver did it itself.
        return Ok(0);
    }
    if used > e.slot as u64 {
        return Err(format!("its paging buffer is {} bytes", used));
    }
    // While this is new: what the driver asked the GPU to do for it.
    let words: Vec<String> = (0..(used / 4).min(48))
        .map(|i| format!("{:08x}", unsafe { core::ptr::read_volatile((base + i * 4) as *const u32) }))
        .collect();
    super::note(id, format!("  {} paging buffer ({} bytes, {} private): {}", what, used, pused, words.join(" ")));
    let fence = submit(id, e, k, used, pused)?;
    e.slot_fence[k] = fence;
    let start = crate::arch::time::now_ms();
    loop {
        if super::gpu::node_fence_done(id, e.node).wrapping_sub(fence) as i32 >= 0 {
            return Ok(fence);
        }
        if crate::arch::time::now_ms() - start > 1000 {
            return Err(format!("its paging buffer ({} bytes, fence {}) wasn't done in a second", used, fence));
        }
        core::hint::spin_loop();
    }
}

/// Bytes [offset, offset + size) from the staging surface to the primary:
/// the driver's VIRTUAL_TRANSFER paging buffer, submitted. Err(None): the
/// DMA buffer is too small for it.
fn transfer(id: usize, e: &mut Engine, source: usize, k: usize, offset: u64, size: u64) -> Result<u32, Option<String>> {
    let (used, pused) = build_transfer(id, e, source, k, offset, size)?;
    submit(id, e, k, used, pused).map_err(Some)
}

/// The paging buffer slot the copy with fence `fence` uses.
fn slot_of(fence: u32) -> usize {
    fence as usize % SLOTS
}

/// NVIDIA's VIRTUAL_TRANSFER paging buffer for bytes [offset, offset +
/// size), built in slot `k`: (DMA bytes, private bytes).
fn build_transfer(id: usize, e: &mut Engine, source: usize, k: usize, offset: u64, size: u64) -> Result<(u64, u64), Option<String>> {
    let base = e.dma.va + (k * e.slot) as u64;
    let (va_staging, va_primary) = VA_OUTPUTS[source];
    let mut a = vec![0u8; 0x140];
    unsafe {
        let q = a.as_mut_ptr();
        wr::<u64>(q, 0, base);
        wr::<u32>(q, 8, e.slot as u32);
        wr::<u64>(q, 0x10, e.private.as_mut_ptr() as u64);
        wr::<u32>(q, 0x18, e.private.len() as u32);
        wr::<u32>(q, 0x1C, OP_VIRTUAL_TRANSFER);
        let t = q.add(0x28);
        wr::<u64>(t, 0, e.outputs[source].primary);
        wr::<u64>(t, 8, offset);
        wr::<u64>(t, 0x10, size);
        wr::<u64>(t, 0x18, va_staging + offset);
        wr::<u64>(t, 0x20, va_primary + offset);
        wr::<u32>(t, 0x30, SYSTEM_TO_LOCAL);
        wr::<u64>(q, 0x128, e.context);
        wr::<u64>(q, 0x130, VA_DMA + (k * e.slot) as u64);
    }
    let st = ntos::with_kernel_gs(|| call(id, DDI_BUILD_PAGING_BUFFER, None, a.as_mut_ptr())).map_err(Some)?;
    if st == STATUS_GRAPHICS_INSUFFICIENT_DMA_BUFFER {
        return Err(None);
    }
    if st < 0 {
        return Err(Some(format!("DxgkDdiBuildPagingBuffer (virtual transfer, {} bytes) -> {:#010x}", size, st as u32)));
    }
    let (dma_end, priv_end): (u64, u64) = unsafe { (rd(a.as_ptr(), 0), rd(a.as_ptr(), 0x10)) };
    let used = dma_end.wrapping_sub(base);
    let pused = priv_end.wrapping_sub(e.private.as_ptr() as u64);
    if used == 0 || used > e.slot as u64 {
        return Err(Some(format!("the virtual transfer's paging buffer is {} bytes", used)));
    }
    Ok((used, pused))
}

/// Slot `k`'s paging buffer, its first `used` bytes (private data `pused`),
/// submitted on the system context with the next fence. The private data
/// has one buffer (NVIDIA's transfers use none): when there is some, the
/// copy is waited for before it's reused.
fn submit(id: usize, e: &mut Engine, k: usize, used: u64, pused: u64) -> Result<u32, String> {
    // From the node's one sequence, taken and submitted under one lock:
    // programs' contexts can be on this node too (submit.rs).
    let one = super::gpu::SUBMIT.lock();
    let fence = super::submit::next_fence(id, e.node);
    let mut v = [0u8; 0x40];
    unsafe {
        let q = v.as_mut_ptr();
        wr::<u64>(q, 0, e.context);
        wr::<u64>(q, 8, VA_DMA + (k * e.slot) as u64);
        wr::<u32>(q, 0x10, used as u32);
        wr::<u64>(q, 0x18, e.private.as_mut_ptr() as u64);
        wr::<u32>(q, 0x20, pused as u32);
        wr::<u32>(q, 0x28, fence);
        wr::<u32>(q, 0x34, SUBMIT_PAGING);
        wr::<u32>(q, 0x3C, e.node);
    }
    let st = ntos::with_kernel_gs(|| call(id, DDI_SUBMIT_COMMAND_VIRTUAL, None, v.as_mut_ptr()));
    drop(one);
    let st = st?;
    if st < 0 {
        return Err(format!("DxgkDdiSubmitCommandVirtual -> {:#010x}", st as u32));
    }
    e.fence = fence;
    if pused > 0 {
        wait_node_fence(id, e.node, fence, WAIT_MS);
    }
    Ok(fence)
}

/// Block-linear blocks: one GOB wide, 16 GOBs (128 rows) tall.
const BLOCK_ROWS: usize = 128;
const BLOCK_BYTES: usize = 16 * 512;

/// Where byte `xb` of row `y` is in the block-linear primary `gobs` GOBs
/// wide, as seen through kind 0xfe pages: blocks of 16 GOBs stacked
/// (8 KiB), row after row of them; GOBs of eight 64-byte rows (512 bytes).
fn gob_offset(xb: usize, y: usize, gobs: usize) -> usize {
    let block = (y / BLOCK_ROWS) * gobs + xb / 64;
    block * BLOCK_BYTES + ((y % BLOCK_ROWS) / 8) * 512 + (y % 8) * 64 + xb % 64
}

/// Before the driver stops: the last copy waited for. (The tables stay:
/// the system context goes with the device.)
pub fn stop(id: usize) {
    let Some(e) = ENGINES.lock().remove(&id) else { return };
    let done = wait_node_fence(id, e.node, e.fence, 1000);
    note(id, format!("GpuMmu present engine stopped: {} present(s), {} waited, fence {} {}", e.presents, e.skipped, e.fence, if done { "done" } else { "NOT done" }));
    if !done {
        // The GPU may still read them.
        core::mem::forget(e);
    }
}
