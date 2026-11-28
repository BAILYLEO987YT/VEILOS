// VidMm, the little of it W4 needs: the primary surface a full WDDM driver
// scans out (WDDM_DESIGN.md, W4). dxgkrnl asks the driver what a shared
// primary of the mode's size and format is to it (its private data,
// DxgkDdiGetStandardAllocationDriverData), then has it create the
// allocation (DxgkDdiCreateAllocation): the driver says how big, how
// aligned and in which segments it may live. Placing it in a segment,
// committing the VidPN with it and DxgkDdiSetVidPnSourceAddress come next.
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

use alloc::{format, string::String, vec, vec::Vec};

use super::{ddi, note, rd, wr, DDI_CREATE_ALLOCATION, DDI_DESTROY_ALLOCATION, DDI_GET_STANDARD_ALLOCATION_DRIVER_DATA};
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
fn standard_primary_data(id: usize, w: u32, h: u32, hz: u32, source: u32) -> Result<(Vec<u8>, Vec<u8>), String> {
    let (f, ctx) = ddi(id, DDI_GET_STANDARD_ALLOCATION_DRIVER_DATA);
    if f == 0 {
        return Err(String::from("no DxgkDdiGetStandardAllocationDriverData"));
    }
    let f: extern "win64" fn(u64, *mut u8) -> NtStatus = unsafe { core::mem::transmute(f) };
    let mut surface = [0u8; 0x18];
    unsafe {
        let s = surface.as_mut_ptr();
        wr::<u32>(s, 0, w);
        wr::<u32>(s, 4, h);
        wr::<u32>(s, 8, FORMAT_X8R8G8B8);
        wr::<u32>(s, 0xC, hz);
        wr::<u32>(s, 0x10, 1);
        wr::<u32>(s, 0x14, source);
    }
    // The sizes first (no buffers), then the data.
    let mut a = [0u8; 0x30];
    unsafe {
        wr::<u32>(a.as_mut_ptr(), 0, STANDARD_SHARED_PRIMARY);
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
    note(id, format!("primary {}x{}: the driver's private data {} bytes, resource's {}", w, h, asize, rsize));
    Ok((adata, rdata))
}

/// Have the driver create a shared primary of `w`x`h` on `source`.
pub fn create_primary(id: usize, w: u32, h: u32, hz: u32, source: u32) -> Result<Primary, String> {
    let (mut adata, rdata) = standard_primary_data(id, w, h, hz, source)?;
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
        "DxgkDdiCreateAllocation (primary) -> {:#010x}: allocation {:#x}, resource {:#x}, {:#x} bytes (pitch-aligned {:#x}) aligned {:#x}, preferred segment {:#x}, segments read {:#x} write {:#x} eviction {:#x}, flags {:#x}",
        st as u32, p.h_allocation, p.h_resource, p.size, unsafe { rd::<u64>(i, 0x18) }, p.alignment, p.preferred_segment,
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
