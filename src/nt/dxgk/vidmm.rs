// VidMm, the little of it W4 needs: the primary surface a full WDDM driver
// scans out (WDDM_DESIGN.md, W4). dxgkrnl asks the driver what a shared
// primary of the mode's size and format is to it (its private data,
// DxgkDdiGetStandardAllocationDriverData), then has it create the
// allocation (DxgkDdiCreateAllocation): the driver says how big, how
// aligned and in which segments it may live. dxgkrnl places it (`place`:
// the primary is the only allocation in a segment so far, so the start of
// the segment the driver prefers), commits the VidPN with it, points the
// source at it (DxgkDdiSetVidPnSourceAddress) and makes the source visible.
// Its contents: what the segment held. Getting the desktop's pixels there,
// through the GPU's copy engine (paging buffers), comes next.
//
// Layouts (d3dkmddi.h / d3dkmdt.h, WDK 10.0.26100, to go in k1's layout.c):
//   DXGKARG_GETSTANDARDALLOCATIONDRIVERDATA (0x30): StandardAllocationType
//     0, pCreateSharedPrimarySurfaceData 8, pAllocationPrivateDriverData
//     0x10, AllocationPrivateDriverDataSize 0x18, pResourcePrivateDriverData
//     0x20, ResourcePrivateDriverDataSize 0x28.
//   D3DKMDT_SHAREDPRIMARYSURFACEDATA (0x18): Width 0, Height 4, Format 8,
//     RefreshRate 0xC (Numerator, Denominator), VidPnSourceId 0x14.
//   DXGKARG_CREATEALLOCATION (0x28): pPrivateDriverData 0,
//     PrivateDriverDataSize 8, NumAllocations 0xC, pAllocationInfo 0x10,
//     hResource 0x18 (the driver's, out, when Flags.Resource), Flags 0x20
//     (Resource 1).
//   DXGK_ALLOCATIONINFO (0x58): pPrivateDriverData 0, PrivateDriverDataSize
//     8, Alignment 0xC, Size 0x10, PitchAlignedSize 0x18, HintedBank 0x20,
//     PreferredSegment 0x24, SupportedReadSegmentSet 0x28,
//     SupportedWriteSegmentSet 0x2C, EvictionSegmentSet 0x30,
//     MaximumRenamingListLength 0x34, hAllocation 0x38, Flags 0x40 (CpuVisible
//     1, ...), pAllocationUsageHint 0x48, AllocationPriority 0x50.
//   DXGKARG_DESTROYALLOCATION (0x20): NumAllocations 0, pAllocationList 8,
//     hResource 0x10, Flags 0x18 (DestroyResource 1).
//   DXGKARG_SETVIDPNSOURCEADDRESS (0x840): VidPnSourceId 0, PrimarySegment
//     4, PrimaryAddress 8, hAllocation 0x10, ContextCount 0x18, Context
//     0x20, Flags 0x228 (ModeChange 1), Duration 0x22C.
//   DXGK_SEGMENTPREFERENCE: SegmentId0 in bits 0-4. A segment set: bit
//     n-1 for segment n.

use alloc::{format, string::String, vec, vec::Vec};

use super::{ddi, note, rd, with_adapter, wr, DDI_CREATE_ALLOCATION, DDI_DESTROY_ALLOCATION, DDI_GET_STANDARD_ALLOCATION_DRIVER_DATA, DDI_SET_VIDPN_SOURCE_ADDRESS, DDI_SET_VIDPN_SOURCE_VISIBILITY};
use crate::nt::ntos::{ke, NtStatus};

const STANDARD_SHARED_PRIMARY: u32 = 1;
/// D3DDDIFMT_X8R8G8B8: the desktop's 32-bit pixels.
pub const FORMAT_X8R8G8B8: u32 = 22;
const ALLOCINFO_SIZE: usize = 0x58;

/// What the driver made of a primary surface.
#[derive(Clone, Copy, Debug)]
pub struct Primary {
    pub h_allocation: u64,
    pub h_resource: u64,
    pub size: u64,
    pub alignment: u32,
    pub preferred_segment: u32,
    pub read_segments: u32,
    pub write_segments: u32,
    pub flags: u32,
}

/// The driver's private data for a shared primary of `w`x`h` at `hz` on
/// `source`: (allocation's, resource's).
fn standard_primary_data(id: usize, w: u32, h: u32, format: u32, hz: u32, source: u32) -> Result<(Vec<u8>, Vec<u8>), String> {
    // D3DKMDT_SHAREDPRIMARYSURFACEDATA (0x18): Width, Height, Format,
    // RefreshRate (num, den), VidPnSourceId.
    let mut surface = [0u8; 0x18];
    unsafe {
        let s = surface.as_mut_ptr();
        wr::<u32>(s, 0, w);
        wr::<u32>(s, 4, h);
        wr::<u32>(s, 8, format);
        wr::<u32>(s, 0xC, hz);
        wr::<u32>(s, 0x10, 1);
        wr::<u32>(s, 0x14, source);
    }
    let r = standard_data(id, STANDARD_SHARED_PRIMARY, &mut surface)?;
    note(id, format!("primary {}x{} format {}: the driver's private data {} bytes, resource's {}", w, h, format, r.0.len(), r.1.len()));
    Ok(r)
}

/// DxgkDdiGetStandardAllocationDriverData for a standard allocation of
/// `kind` described by `surface` (its D3DKMDT_*SURFACEDATA, which the
/// driver may fill in, a staging surface's pitch say): (allocation's
/// private data, resource's).
pub fn standard_data(id: usize, kind: u32, surface: &mut [u8]) -> Result<(Vec<u8>, Vec<u8>), String> {
    let (f, ctx) = ddi(id, DDI_GET_STANDARD_ALLOCATION_DRIVER_DATA);
    if f == 0 {
        return Err(String::from("no DxgkDdiGetStandardAllocationDriverData"));
    }
    let f: extern "win64" fn(u64, *mut u8) -> NtStatus = unsafe { core::mem::transmute(f) };
    // The sizes first (no buffers), then the data.
    let mut a = [0u8; 0x30];
    unsafe {
        wr::<u32>(a.as_mut_ptr(), 0, kind);
        wr::<u64>(a.as_mut_ptr(), 8, surface.as_mut_ptr() as u64);
    }
    let st = f(ctx, a.as_mut_ptr());
    ke::set_irql(0);
    if st < 0 {
        return Err(format!("DxgkDdiGetStandardAllocationDriverData (sizes) -> {:#010x}", st as u32));
    }
    let (asize, rsize): (u32, u32) = unsafe { (rd(a.as_ptr(), 0x18), rd(a.as_ptr(), 0x28)) };
    if asize > 0x10000 || rsize > 0x10000 {
        return Err(format!("private data sizes {:#x}/{:#x} too big", asize, rsize));
    }
    let mut adata = vec![0u8; asize as usize];
    let mut rdata = vec![0u8; rsize as usize];
    unsafe {
        wr::<u64>(a.as_mut_ptr(), 0x10, if asize > 0 { adata.as_mut_ptr() as u64 } else { 0 });
        wr::<u64>(a.as_mut_ptr(), 0x20, if rsize > 0 { rdata.as_mut_ptr() as u64 } else { 0 });
    }
    let st = f(ctx, a.as_mut_ptr());
    ke::set_irql(0);
    if st < 0 {
        return Err(format!("DxgkDdiGetStandardAllocationDriverData -> {:#010x}", st as u32));
    }
    Ok((adata, rdata))
}

/// Have the driver create a shared primary of `w`x`h` on `source`.
pub fn create_primary(id: usize, w: u32, h: u32, format: u32, hz: u32, source: u32) -> Result<Primary, String> {
    let (mut adata, rdata) = standard_primary_data(id, w, h, format, hz, source)?;
    create_allocation(id, "primary", &mut adata, &rdata)
}

/// DxgkDdiCreateAllocation of one allocation from its private data
/// (`adata`, `rdata`: the resource's, if any); `what` names it in the log.
pub fn create_allocation(id: usize, what: &str, adata: &mut [u8], rdata: &[u8]) -> Result<Primary, String> {
    let (f, ctx) = ddi(id, DDI_CREATE_ALLOCATION);
    if f == 0 {
        return Err(String::from("no DxgkDdiCreateAllocation"));
    }
    let f: extern "win64" fn(u64, *mut u8) -> NtStatus = unsafe { core::mem::transmute(f) };
    let mut info = [0u8; ALLOCINFO_SIZE];
    let mut a = [0u8; 0x28];
    unsafe {
        let i = info.as_mut_ptr();
        wr::<u64>(i, 0, if adata.is_empty() { 0 } else { adata.as_mut_ptr() as u64 });
        wr::<u32>(i, 8, adata.len() as u32);
        let p = a.as_mut_ptr();
        wr::<u64>(p, 0, if rdata.is_empty() { 0 } else { rdata.as_ptr() as u64 });
        wr::<u32>(p, 8, rdata.len() as u32);
        wr::<u32>(p, 0xC, 1);
        wr::<u64>(p, 0x10, i as u64);
        wr::<u32>(p, 0x20, (!rdata.is_empty()) as u32);
    }
    let st = f(ctx, a.as_mut_ptr());
    ke::set_irql(0);
    if st < 0 {
        return Err(format!("DxgkDdiCreateAllocation -> {:#010x}", st as u32));
    }
    let i = info.as_ptr();
    let p = unsafe {
        Primary {
            h_allocation: rd(i, 0x38),
            h_resource: rd(a.as_ptr(), 0x18),
            size: rd(i, 0x10),
            alignment: rd(i, 0xC),
            preferred_segment: rd(i, 0x24),
            read_segments: rd(i, 0x28),
            write_segments: rd(i, 0x2C),
            flags: rd(i, 0x40),
        }
    };
    note(id, format!(
        "DxgkDdiCreateAllocation ({}) -> {:#010x}: allocation {:#x}, resource {:#x}, {:#x} bytes (pitch-aligned {:#x}) aligned {:#x}, preferred segment {:#x}, segments read {:#x} write {:#x} eviction {:#x}, flags {:#x}",
        what, st as u32, p.h_allocation, p.h_resource, p.size, unsafe { rd::<u64>(i, 0x18) }, p.alignment, p.preferred_segment,
        p.read_segments, p.write_segments, unsafe { rd::<u32>(i, 0x30) }, p.flags
    ));
    Ok(p)
}

/// Have the driver destroy what `create_primary` made.
pub fn destroy_primary(id: usize, p: &Primary) {
    let (f, ctx) = ddi(id, DDI_DESTROY_ALLOCATION);
    if f == 0 {
        return;
    }
    let f: extern "win64" fn(u64, *const u8) -> NtStatus = unsafe { core::mem::transmute(f) };
    let list = [p.h_allocation];
    let mut a = [0u8; 0x20];
    unsafe {
        let q = a.as_mut_ptr();
        wr::<u32>(q, 0, 1);
        wr::<u64>(q, 8, list.as_ptr() as u64);
        wr::<u64>(q, 0x10, p.h_resource);
        wr::<u32>(q, 0x18, (p.h_resource != 0) as u32);
    }
    let st = f(ctx, a.as_ptr());
    ke::set_irql(0);
    note(id, format!("DxgkDdiDestroyAllocation (primary) -> {:#010x}", st as u32));
}

/// A primary surface where dxgkrnl put it.
#[derive(Clone, Copy, Debug)]
pub struct Placed {
    pub primary: Primary,
    /// The segment (1-based) and the address in it the head scans out.
    pub segment: u32,
    pub address: u64,
}

/// Where the primary goes: the segment the driver prefers (else the first
/// it can write), at the segment's start, or after the other outputs'
/// (`before`: segment, address, size), rounded up to its alignment.
fn place(id: usize, p: &Primary, before: &[(u32, u64, u64)]) -> Result<(u32, u64), String> {
    let segs = with_adapter(id, |a| a.segments.clone()).unwrap_or_default();
    let preferred = p.preferred_segment & 0x1F;
    let seg = if preferred != 0 && p.write_segments & (1 << (preferred - 1)) != 0 {
        preferred
    } else if p.write_segments != 0 {
        p.write_segments.trailing_zeros() + 1
    } else {
        return Err(String::from("the driver names no segment it can write"));
    };
    let Some(d) = segs.get(seg as usize - 1) else {
        return Err(format!("segment {} wasn't described", seg));
    };
    let align = (p.alignment as u64).max(4096);
    let free = before.iter().filter(|b| b.0 == seg).map(|b| b.1 + b.2).max().unwrap_or(d.base);
    let address = free.div_ceil(align) * align;
    if address + p.size > d.base + d.size {
        return Err(format!("segment {} ({:#x} bytes) is too small", seg, d.size));
    }
    Ok((seg, address))
}

/// DxgkDdiSetVidPnSourceAddress: `source` scans out `address` in `segment`.
fn set_source_address(id: usize, source: u32, segment: u32, address: u64, allocation: u64, mode_change: bool, context: u64) -> Result<(), String> {
    let (f, ctx) = ddi(id, DDI_SET_VIDPN_SOURCE_ADDRESS);
    if f == 0 {
        return Err(String::from("no DxgkDdiSetVidPnSourceAddress"));
    }
    let f: extern "win64" fn(u64, *const u8) -> NtStatus = unsafe { core::mem::transmute(f) };
    let mut a = vec![0u8; 0x840];
    unsafe {
        let q = a.as_mut_ptr();
        wr::<u32>(q, 0, source);
        wr::<u32>(q, 4, segment);
        wr::<u64>(q, 8, address);
        wr::<u64>(q, 0x10, allocation);
        // ContextCount 0x18, Context[] 0x20: the context the flip is made on.
        if context != 0 {
            wr::<u32>(q, 0x18, 1);
            wr::<u64>(q, 0x20, context);
        }
        wr::<u32>(q, 0x228, mode_change as u32);
        // PrimaryData[0] 0x230 (DXGK_PRIMARYDATA, 0x18): hAllocation 0,
        // SegmentId 8, SegmentAddress 0x10: the primary, per context.
        wr::<u64>(q, 0x230, allocation);
        wr::<u16>(q, 0x238, segment as u16);
        wr::<u64>(q, 0x240, address);
    }
    let st = f(ctx, a.as_ptr());
    ke::set_irql(0);
    note(id, format!("DxgkDdiSetVidPnSourceAddress(source {}, segment {}, {:#x}, context {:#x}) -> {:#010x}", source, segment, address, context, st as u32));
    if st < 0 {
        return Err(format!("DxgkDdiSetVidPnSourceAddress -> {:#010x}", st as u32));
    }
    Ok(())
}

/// DRIVER_INITIALIZATION_DATA.DxgkDdiSetVidPnSourceAddressWithMultiPlaneOverlay3.
const DDI_SET_SOURCE_ADDRESS_MPO3: super::Ddi = super::Ddi(0, 0x348);

/// DxgkDdiSetVidPnSourceAddressWithMultiPlaneOverlay3: one plane, the
/// primary, full screen, opaque, flipped immediately, on `context`.
/// Layouts (checked in k1's layout.c):
///   DXGKARG_SETVIDPNSOURCEADDRESSWITHMULTIPLANEOVERLAY3 (0x38): VidPnSourceId
///     0, InputFlags 4, OutputFlags 8, PlaneCount 0xC, ppPlanes 0x10,
///     pPostComposition 0x18, Duration 0x20, pHDRMetaData 0x28,
///     TargetFlipTime 0x30.
///   DXGK_MULTIPLANE_OVERLAY_PLANE3 (0x90): LayerIndex 0, PresentId 8,
///     InputFlags 0x10 (Enabled 1, FlipImmediate 2, FlipOnNextVSync 4),
///     OutputFlags 0x14, MaxImmediateFlipLine 0x18, ContextCount 0x1C,
///     ppContextData 0x20, DriverPrivateDataSize 0x28, pDriverPrivateData
///     0x30, PlaneAttributes 0x38.
///   DXGK_MULTIPLANE_OVERLAY_ATTRIBUTES3 (0x58, at 0x38): Flags 0, SrcRect 4,
///     DstRect 0x14, ClipRect 0x24 (RECTs: left, top, right, bottom),
///     Rotation 0x34 (IDENTITY 1), Blend 0x38 (OPAQUE 0), ColorSpaceType 0x3C
///     (RGB full G22 P709 0), StretchQuality 0x40 (BILINEAR 1),
///     SDRWhiteLevel 0x44 (1000: 80 nits), DirtyRectCnt 0x48, pDirtyRects
///     0x50.
///   DXGK_PRIMARYCONTEXTDATA (0x20): hContext 0, hAllocation 8, SegmentId
///     0x10, SegmentAddress 0x18.
///   DXGK_MULTIPLANE_OVERLAY_POST_COMPOSITION (0x28): Flags 0, SrcRect 4,
///     DstRect 0x14, Rotation 0x24.
fn set_source_address_mpo3(id: usize, source: u32, (w, h): (u32, u32), segment: u32, address: u64, allocation: u64, context: u64) -> Result<(), String> {
    let (f, ctx) = ddi(id, DDI_SET_SOURCE_ADDRESS_MPO3);
    if f == 0 {
        return Err(String::from("no DxgkDdiSetVidPnSourceAddressWithMultiPlaneOverlay3"));
    }
    let f: extern "win64" fn(u64, *mut u8) -> NtStatus = unsafe { core::mem::transmute(f) };
    let rect = |p: *mut u8, off: usize| unsafe {
        wr::<i32>(p, off, 0);
        wr::<i32>(p, off + 4, 0);
        wr::<i32>(p, off + 8, w as i32);
        wr::<i32>(p, off + 12, h as i32);
    };
    let mut cd = [0u8; 0x20];
    let mut plane = [0u8; 0x90];
    let mut post = [0u8; 0x28];
    let mut a = [0u8; 0x38];
    unsafe {
        let c = cd.as_mut_ptr();
        wr::<u64>(c, 0, context);
        wr::<u64>(c, 8, allocation);
        wr::<u16>(c, 0x10, segment as u16);
        wr::<u64>(c, 0x18, address);
    }
    let cd_list = [cd.as_mut_ptr() as u64];
    unsafe {
        let p = plane.as_mut_ptr();
        wr::<u32>(p, 0, 0); // LayerIndex
        wr::<u64>(p, 8, 1); // PresentId
        wr::<u32>(p, 0x10, 1 | 2); // Enabled, FlipImmediate
        wr::<u32>(p, 0x1C, 1); // ContextCount
        wr::<u64>(p, 0x20, cd_list.as_ptr() as u64);
        let at = p.add(0x38);
        rect(at, 4);
        rect(at, 0x14);
        rect(at, 0x24);
        wr::<u32>(at, 0x34, 1); // D3DDDI_ROTATION_IDENTITY
        wr::<u32>(at, 0x40, 1); // bilinear
        wr::<u32>(at, 0x44, 1000); // SDR white: 80 nits
    }
    let planes = [plane.as_mut_ptr() as u64];
    unsafe {
        let q = post.as_mut_ptr();
        rect(q, 4);
        rect(q, 0x14);
        wr::<u32>(q, 0x24, 1);
        let p = a.as_mut_ptr();
        wr::<u32>(p, 0, source);
        wr::<u32>(p, 0xC, 1); // PlaneCount
        wr::<u64>(p, 0x10, planes.as_ptr() as u64);
        wr::<u64>(p, 0x18, q as u64);
    }
    let st = f(ctx, a.as_mut_ptr());
    ke::set_irql(0);
    let (out, plane_out): (u32, u32) = unsafe { (rd(a.as_ptr(), 8), rd(plane.as_ptr(), 0x14)) };
    note(id, format!(
        "DxgkDdiSetVidPnSourceAddressWithMultiPlaneOverlay3(source {}, {}x{}, segment {} {:#x}, context {:#x}) -> {:#010x}: output flags {:#x}, the plane's {:#x}",
        source, w, h, segment, address, context, st as u32, out, plane_out
    ));
    if st < 0 {
        return Err(format!("DxgkDdiSetVidPnSourceAddressWithMultiPlaneOverlay3 -> {:#010x}", st as u32));
    }
    Ok(())
}

fn set_visible(id: usize, source: u32, visible: bool) {
    let (f, ctx) = ddi(id, DDI_SET_VIDPN_SOURCE_VISIBILITY);
    if f == 0 {
        return;
    }
    // DXGKARG_SETVIDPNSOURCEVISIBILITY: VidPnSourceId 0, Visible 4.
    let mut v = [0u8; 8];
    unsafe { wr::<u32>(v.as_mut_ptr(), 0, source) };
    v[4] = visible as u8;
    let f: extern "win64" fn(u64, *const u8) -> NtStatus = unsafe { core::mem::transmute(f) };
    let st = f(ctx, v.as_ptr());
    ke::set_irql(0);
    note(id, format!("DxgkDdiSetVidPnSourceVisibility({}, {}) -> {:#010x}", source, visible, st as u32));
}

/// A full WDDM driver's mode set: the VidPN (a source for each of `wants`)
/// pinned, each source's primary created in its pinned mode's size and
/// format and placed, the VidPN committed with them, each source pointed at
/// its own and made visible. The first output must work, else all the
/// primaries are destroyed; one after it that can't be shown is left off.
pub fn show_primaries(id: usize, wants: &[super::vidpn::Want], hz: u32, context: u64) -> Result<Vec<Placed>, String> {
    let mut made: Vec<(Placed, (u32, u32))> = Vec::new();
    let committed = super::vidpn::commit(id, wants, &mut |source, sw, sh, format| {
        let primary = create_primary(id, sw, sh, format, hz, source)?;
        let before: Vec<_> = made.iter().map(|(p, _)| (p.segment, p.address, p.primary.size)).collect();
        match place(id, &primary, &before) {
            Ok((segment, address)) => {
                note(id, format!("source {}'s primary placed in segment {} at {:#x}", source, segment, address));
                made.push((Placed { primary, segment, address }, (sw, sh)));
                Ok(primary.h_allocation)
            }
            Err(why) => {
                destroy_primary(id, &primary);
                Err(why)
            }
        }
    });
    let shown = committed.and_then(|()| {
        if context == 0 {
            // NVIDIA reads the flip's context without checking: none, no call.
            return Err(String::from("no system context: the scan-out address isn't set"));
        }
        let mut shown = 0;
        for (source, (p, dims)) in made.iter().enumerate() {
            let (source, h) = (source as u32, p.primary.h_allocation);
            // A WDDM 2.3+ driver with the MPO3 DDI gets its flips through it
            // (NVIDIA's SetVidPnSourceAddress read through an unregistered
            // per-head object on the PC); SetVidPnSourceAddress otherwise.
            let r = if ddi(id, DDI_SET_SOURCE_ADDRESS_MPO3).0 != 0 {
                set_source_address_mpo3(id, source, *dims, p.segment, p.address, h, context)
            } else {
                set_source_address(id, source, p.segment, p.address, h, true, context)
            };
            match r {
                Ok(()) => set_visible(id, source, true),
                Err(why) if source == 0 => return Err(why),
                Err(why) => {
                    note(id, format!("source {} left off: {}", source, why));
                    set_visible(id, source, false);
                    break;
                }
            }
            shown += 1;
        }
        Ok(shown)
    });
    let keep = *shown.as_ref().unwrap_or(&0);
    for (p, _) in made.drain(keep..) {
        destroy_primary(id, &p.primary);
    }
    with_adapter(id, |a| a.modes.truncate(keep));
    shown?;
    if made.is_empty() {
        return Err(String::from("no primary was made"));
    }
    Ok(made.into_iter().map(|(p, _)| p).collect())
}
