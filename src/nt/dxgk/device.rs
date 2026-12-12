// VEILOS: dxgkrnl's system device and context for a full WDDM driver
//
// dxgkrnl creates a device of its own on every adapter (the "system
// device") and a context on it per engine; paging, and flips the kernel
// makes, go through those. NVIDIA's DxgkDdiSetVidPnSourceAddress, with no
// context in its arguments, read through a null object (the PC's access
// violation at nvlddmkm+0xda14af): it wants the context the flip is made
// on. W4's copy engine submits on such a context too (WDDM_DESIGN.md).
//
// d3dkmddi.h layouts (checked in k1's layout.c):
//   DRIVER_INITIALIZATION_DATA: DxgkDdiCreateDevice 0x90, DxgkDdiDestroyDevice
//     0x190, DxgkDdiCreateContext 0x1D0, DxgkDdiDestroyContext 0x1D8,
//     DxgkDdiCreateProcess 0x300, DxgkDdiDestroyProcess 0x308.
//   DXGKARG_CREATEPROCESS (0x38): hDxgkProcess 0, hKmdProcess 8 (out),
//     Flags 0x10 (SystemProcess bit 0), NumPasid 0x14, pPasid 0x18,
//     hKmdVmWorkerProcess 0x20, ProcessNameLength 0x28, pProcessName 0x30.
//     A WDDM 2 driver's devices belong to a process it made: NVIDIA's
//     CreateDevice took a lock in a null one (the PC's page fault at 0x18).
//   DXGKARG_CREATEDEVICE (0x20): hDevice 0 (in: dxgkrnl's, out: the
//     driver's), Flags 8 (SystemDevice bit 0; out: pInfo), Pasid 0x10,
//     hKmdProcess 0x18.
//   DXGKARG_CREATECONTEXT (0x48): hContext 0 (in/out as hDevice),
//     NodeOrdinal 8, EngineAffinity 0xC, Flags 0x10 (SystemContext bit 0,
//     GdiContext 1, VirtualAddressing 2), pPrivateDriverData 0x18,
//     PrivateDriverDataSize 0x20, ContextInfo 0x24 (DmaBufferSize,
//     DmaBufferSegmentSet, DmaBufferPrivateDataSize, AllocationListSize,
//     PatchLocationListSize, Reserved, Caps, PagingCompanionNodeId).

use alloc::{format, string::String};

use super::{ddi, note, rd, wr, Ddi, STATUS_NOT_SUPPORTED};
use crate::nt::ntos::{ke, NtStatus};

const DDI_CREATE_DEVICE: Ddi = Ddi(0, 0x90);
const DDI_DESTROY_DEVICE: Ddi = Ddi(0, 0x190);
const DDI_CREATE_CONTEXT: Ddi = Ddi(0, 0x1D0);
const DDI_DESTROY_CONTEXT: Ddi = Ddi(0, 0x1D8);
const DDI_CREATE_PROCESS: Ddi = Ddi(0, 0x300);
const DDI_DESTROY_PROCESS: Ddi = Ddi(0, 0x308);

/// The handles dxgkrnl would give the driver for its device and context:
/// opaque to it, distinct and never 0.
const RUNTIME_DEVICE: u64 = 0x5645_494C_0000_0001;
const RUNTIME_CONTEXT: u64 = 0x5645_494C_0000_0002;
const RUNTIME_PROCESS: u64 = 0x5645_494C_0000_0003;

/// The system process object (dxgkrnl's handle), if `handle` is dxgkrnl's
/// system device or context.
pub fn system_process_of(handle: u64) -> Option<u64> {
    (handle == RUNTIME_DEVICE || handle == RUNTIME_CONTEXT).then_some(RUNTIME_PROCESS)
}

/// The driver's handles for the system device and its context on `node`.
#[derive(Clone, Copy, Debug)]
pub struct System {
    /// The driver's process object (0: a driver before WDDM 2, none).
    pub process: u64,
    pub device: u64,
    pub context: u64,
    pub node: u32,
    /// The context's DMA buffers (DXGK_CONTEXTINFO): their size, the
    /// segments they may be in (0: system memory), their private data's
    /// size, and the allocation and patch lists' lengths.
    pub dma_size: u32,
    pub dma_segments: u32,
    pub private_size: u32,
    pub allocation_list: u32,
    pub patch_list: u32,
}

/// Have the driver make the system device and a system context on `node`.
pub fn create_system(id: usize, node: u32) -> Result<System, String> {
    let process = create_process(id, RUNTIME_PROCESS, true).map_err(|st| format!("DxgkDdiCreateProcess -> {:#010x}", st as u32))?;
    let device = match create_device(id, RUNTIME_DEVICE, 1, process) {
        Ok(d) => d,
        Err(st) => {
            destroy_process(id, RUNTIME_PROCESS, process);
            return Err(format!("DxgkDdiCreateDevice -> {:#010x}", st as u32));
        }
    };
    // SystemContext on `node`; failing that VirtualAddressing too (a GpuMmu
    // driver's contexts address the GPU virtually), then the other nodes:
    // the first that takes one. (EngineAffinity 0 failed them all.)
    let mut tries = alloc::vec![(node, 1u32), (node, 1 | 4)];
    tries.extend((0..13u32).filter(|&n| n != node).map(|n| (n, 1 | 4)));
    let mut last = String::new();
    for (n, flags) in tries {
        match create_context(id, device, RUNTIME_CONTEXT, n, 1, flags, &mut []) {
            Ok((context, info)) => {
                return Ok(System {
                    process,
                    device,
                    context,
                    node: n,
                    dma_size: info[0],
                    dma_segments: info[1],
                    private_size: info[2],
                    allocation_list: info[3],
                    patch_list: info[4],
                })
            }
            Err(st) => last = format!("DxgkDdiCreateContext -> {:#010x}", st as u32),
        }
    }
    destroy_device(id, device);
    destroy_process(id, RUNTIME_PROCESS, process);
    Err(last)
}

/// A process's object in the driver (WDDM 2), for dxgkrnl's handle
/// `dxgk`: 0 if the driver has no DxgkDdiCreateProcess. `system`: the
/// system process's, else a program's.
pub fn create_process(id: usize, dxgk: u64, system: bool) -> Result<u64, NtStatus> {
    let (f, ctx) = ddi(id, DDI_CREATE_PROCESS);
    if f == 0 {
        return Ok(0);
    }
    let f: extern "win64" fn(u64, *mut u8) -> NtStatus = unsafe { core::mem::transmute(f) };
    let mut a = [0u8; 0x38];
    unsafe {
        wr::<u64>(a.as_mut_ptr(), 0, dxgk);
        wr::<u32>(a.as_mut_ptr(), 0x10, system as u32); // SystemProcess
        // No name: NVIDIA asserts a name is only given a virtual machine's.
    }
    let st = f(ctx, a.as_mut_ptr());
    ke::set_irql(0);
    let process: u64 = unsafe { rd(a.as_ptr(), 8) };
    let whose = if system { "system" } else { "a program's" };
    note(id, format!("DxgkDdiCreateProcess ({}) -> {:#010x}: process {:#x}", whose, st as u32, process));
    if st < 0 {
        super::gpuva::forget_process(dxgk);
        return Err(st);
    }
    Ok(process)
}

pub fn destroy_process(id: usize, dxgk: u64, process: u64) {
    super::gpuva::forget_process(dxgk);
    super::procmmu::process_gone(id, Some(dxgk));
    let (f, ctx) = ddi(id, DDI_DESTROY_PROCESS);
    if f != 0 && process != 0 {
        let f: extern "win64" fn(u64, u64) -> NtStatus = unsafe { core::mem::transmute(f) };
        let st = f(ctx, process);
        ke::set_irql(0);
        note(id, format!("DxgkDdiDestroyProcess -> {:#010x}", st as u32));
    }
}

/// The driver's device for dxgkrnl's handle `dxgk`, in the driver's process
/// `process`. `flags`: DXGK_CREATEDEVICEFLAGS (SystemDevice 1).
pub fn create_device(id: usize, dxgk: u64, flags: u32, process: u64) -> Result<u64, NtStatus> {
    let (f, ctx) = ddi(id, DDI_CREATE_DEVICE);
    if f == 0 {
        return Err(STATUS_NOT_SUPPORTED);
    }
    let f: extern "win64" fn(u64, *mut u8) -> NtStatus = unsafe { core::mem::transmute(f) };
    let mut a = [0u8; 0x20];
    unsafe {
        wr::<u64>(a.as_mut_ptr(), 0, dxgk);
        wr::<u32>(a.as_mut_ptr(), 8, flags);
        wr::<u64>(a.as_mut_ptr(), 0x18, process); // hKmdProcess
    }
    let st = f(ctx, a.as_mut_ptr());
    ke::set_irql(0);
    let device: u64 = unsafe { rd(a.as_ptr(), 0) };
    let whose = if flags & 1 != 0 { "system" } else { "a program's" };
    note(id, format!("DxgkDdiCreateDevice ({}) -> {:#010x}: device {:#x}", whose, st as u32, device));
    if st < 0 {
        return Err(st);
    }
    Ok(device)
}

/// The driver's context on its `device` for dxgkrnl's handle `dxgk`, on
/// `node` and engines `affinity`. `flags`: DXGK_CREATECONTEXTFLAGS
/// (SystemContext 1, VirtualAddressing 4); `private`: the driver's data.
/// Gives the context and DXGK_CONTEXTINFO.
pub fn create_context(id: usize, device: u64, dxgk: u64, node: u32, affinity: u32, flags: u32, private: &mut [u8]) -> Result<(u64, [u32; 8]), NtStatus> {
    let (f, _) = ddi(id, DDI_CREATE_CONTEXT);
    if f == 0 {
        return Err(STATUS_NOT_SUPPORTED);
    }
    let f: extern "win64" fn(u64, *mut u8) -> NtStatus = unsafe { core::mem::transmute(f) };
    let mut a = [0u8; 0x48];
    unsafe {
        wr::<u64>(a.as_mut_ptr(), 0, dxgk);
        wr::<u32>(a.as_mut_ptr(), 8, node);
        // EngineAffinity: the node's engines the context runs on (NVIDIA
        // rejects 0: it looks for the set bit).
        wr::<u32>(a.as_mut_ptr(), 0xC, affinity.max(1));
        wr::<u32>(a.as_mut_ptr(), 0x10, flags);
        if !private.is_empty() {
            wr::<u64>(a.as_mut_ptr(), 0x18, private.as_mut_ptr() as u64);
            wr::<u32>(a.as_mut_ptr(), 0x20, private.len() as u32);
        }
    }
    let st = f(device, a.as_mut_ptr());
    ke::set_irql(0);
    let (context, info): (u64, [u32; 8]) = unsafe {
        (rd(a.as_ptr(), 0), core::array::from_fn(|i| rd(a.as_ptr(), 0x24 + i * 4)))
    };
    note(id, format!(
        "DxgkDdiCreateContext (node {}, flags {:#x}) -> {:#010x}: context {:#x}; DMA buffer {:#x} bytes in segments {:#x}, private data {:#x}, allocation list {}, patch list {}, caps {:#x}, paging companion node {}",
        node, flags, st as u32, context, info[0], info[1], info[2], info[3], info[4], info[6], info[7]
    ));
    if st < 0 {
        return Err(st);
    }
    Ok((context, info))
}

pub fn destroy_context(id: usize, context: u64) {
    let (f, _) = ddi(id, DDI_DESTROY_CONTEXT);
    if f != 0 {
        let f: extern "win64" fn(u64) -> NtStatus = unsafe { core::mem::transmute(f) };
        let st = f(context);
        ke::set_irql(0);
        note(id, format!("DxgkDdiDestroyContext -> {:#010x}", st as u32));
    }
}

pub fn destroy_device(id: usize, device: u64) {
    let (f, _) = ddi(id, DDI_DESTROY_DEVICE);
    if f != 0 {
        let f: extern "win64" fn(u64) -> NtStatus = unsafe { core::mem::transmute(f) };
        let st = f(device);
        ke::set_irql(0);
        note(id, format!("DxgkDdiDestroyDevice -> {:#010x}", st as u32));
    }
}

/// Undo `create_system`: the context, the device, the process.
pub fn destroy_system(id: usize, s: &System) {
    destroy_context(id, s.context);
    destroy_device(id, s.device);
    destroy_process(id, RUNTIME_PROCESS, s.process);
}
