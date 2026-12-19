// VEILOS: programs' allocations (WDDM_DESIGN.md, W5b)
//
// What a user-mode driver's AllocateCb, MapGpuVirtualAddressCb,
// MakeResidentCb and Lock2Cb reach, through gdi32's D3DKMT*:
// - D3DKMTCreateAllocation(2): the driver describes each allocation
//   (DxgkDdiCreateAllocation, with the resource's and each allocation's
//   private data), VidMm places it (vram.rs), then the program's device
//   opens it (DxgkDdiOpenAllocation, which gives the device's own handle
//   for it). A resource groups allocations; the driver has its own handle
//   for it too.
// - D3DKMTDestroyAllocation(2): DxgkDdiCloseAllocation, then
//   DxgkDdiDestroyAllocation (with the resource once it's empty).
// - GPU virtual addresses: D3DKMTReserveGpuVirtualAddress,
//   MapGpuVirtualAddress (into a fresh range, or inside a reserved one) and
//   FreeGpuVirtualAddress take and give ranges of the program's GPU address
//   space (gpuva.rs). The page tables behind them aren't written yet.
// - Residency: every allocation is resident from creation, so
//   MakeResident and Evict have nothing to do (paging fence 0: done).
// - D3DKMTLock2: the allocation in the program's address space (system
//   pages, or a CPU-visible allocation's video memory through the
//   segment's CPU window, write-combining), kept until it's destroyed.
// - DxgkCbGetHandleData, AcquireHandleData / ReleaseHandleData,
//   GetHandleParent and EnumHandleChildren: the driver's handles for the
//   D3DKMT handles it's given.
//
// Layouts (d3dkmthk.h / d3dukmdt.h, checked against the WDK; d3dkmddi.h,
// checked in k1's layout.c):
//   D3DKMT_CREATEALLOCATION (0x48): hDevice 0, hResource 4 (in, or out
//     with CreateResource), hGlobalShare 8, pPrivateRuntimeData 0x10,
//     PrivateRuntimeDataSize 0x18, pPrivateDriverData 0x20 (the
//     resource's), PrivateDriverDataSize 0x28, NumAllocations 0x2C,
//     pAllocationInfo(2) 0x30, Flags 0x38, hPrivateRuntimeResourceHandle
//     0x40.
//   D3DDDI_ALLOCATIONINFO2 (0x60) / D3DDDI_ALLOCATIONINFO (0x28):
//     hAllocation 0 (out), pSystemMem 8, pPrivateDriverData 0x10,
//     PrivateDriverDataSize 0x18, VidPnSourceId 0x1C, Flags 0x20; info2:
//     GpuVirtualAddress 0x28 (out).
//   D3DKMT_DESTROYALLOCATION(2) (0x18): hDevice 0, hResource 4,
//     phAllocationList 8, AllocationCount 0x10.
//   D3DDDI_MAPGPUVIRTUALADDRESS (0x68): hPagingQueue 0, BaseAddress 8,
//     MinimumAddress 0x10, MaximumAddress 0x18, hAllocation 0x20,
//     OffsetInPages 0x28, SizeInPages 0x30, Protection 0x38,
//     DriverProtection 0x40, VirtualAddress 0x58 (out), PagingFenceValue
//     0x60 (out).
//   D3DDDI_RESERVEGPUVIRTUALADDRESS (0x48): hPagingQueue / hAdapter 0,
//     BaseAddress 8, MinimumAddress 0x10, MaximumAddress 0x18, Size 0x20,
//     ReservationType 0x28, DriverProtection 0x30, VirtualAddress 0x38
//     (out), PagingFenceValue 0x40 (out).
//   D3DKMT_FREEGPUVIRTUALADDRESS (0x18): hAdapter 0, BaseAddress 8, Size
//     0x10.
//   D3DDDI_MAKERESIDENT (0x30): hPagingQueue 0, NumAllocations 4,
//     AllocationList 8, PriorityList 0x10, Flags 0x18, PagingFenceValue
//     0x20 (out), NumBytesToTrim 0x28 (out).
//   D3DKMT_EVICT (0x20): hDevice 0, NumAllocations 4, AllocationList 8,
//     Flags 0x10, NumBytesToTrim 0x18 (out).
//   D3DKMT_LOCK2 (0x18): hDevice 0, hAllocation 4, Flags 8, pData 0x10
//     (out). D3DKMT_UNLOCK2 (8): hDevice 0, hAllocation 4.
//   DXGKARG_OPENALLOCATION (0x38): NumAllocations 0, pOpenAllocation 8,
//     pPrivateDriverData 0x10 (the resource's), PrivateDriverSize 0x18,
//     Flags 0x1C (Create 1). DXGK_OPENALLOCATIONINFO (0x20): hAllocation 0
//     (the D3DKMT handle), pPrivateDriverData 8, PrivateDriverDataSize
//     0x10, hDeviceSpecificAllocation 0x18 (out).
//   DXGKARG_CLOSEALLOCATION (0x10): NumAllocations 0, pOpenHandleList 8.
//   DXGKARGCB_GETHANDLEDATA (0xC): hObject 0, Type 4 (allocation 1,
//     resource 2), Flags 8 (DeviceSpecific 1).

use alloc::{format, string::String, vec, vec::Vec};
use spin::Mutex;

use nt_abi::{status, NtStatus};

use super::kmt::{new_handle, put32, put64, read_args, u32_at, u64_at, write_user, MAX_PRIVATE};
use super::{ddi, note, rd, vram, with_adapter, wr, Ddi, DDI_CREATE_ALLOCATION, DDI_DESTROY_ALLOCATION, STATUS_NOT_SUPPORTED};
use crate::nt::ntos::ke;

const DDI_OPEN_ALLOCATION: Ddi = Ddi(0, 0x198);
const DDI_CLOSE_ALLOCATION: Ddi = Ddi(0, 0x1A0);
const ALLOCINFO: usize = 0x58;
const OPENINFO: usize = 0x20;
/// The most allocations one call makes.
const MAX_ALLOCATIONS: usize = 64;

// D3DKMT_CREATEALLOCATIONFLAGS.
const CREATE_RESOURCE: u32 = 1;
/// CreateShared, ExistingSysMem, CrossAdapter, OpenCrossAdapter,
/// StandardAllocation, ExistingSection: not done yet.
const NOT_YET: u32 = (1 << 1) | (1 << 5) | (1 << 11) | (1 << 12) | (1 << 16) | (1 << 17);
/// DXGK_ALLOCATIONINFOFLAGS.CpuVisible.
const CPU_VISIBLE: u32 = 1;
/// MEMORY_CACHING_TYPE.
const CACHED: u32 = 1;
const WRITE_COMBINED: u32 = 2;

struct Allocation {
    pid: u32,
    handle: u32,
    /// Its resource's D3DKMT handle (0: none).
    resource: u32,
    device: u32,
    adapter: usize,
    /// The driver's device, and the program's process object (its GPU
    /// address space).
    driver_device: u64,
    process: u64,
    /// The driver's handle from DxgkDdiCreateAllocation, and the device's
    /// from DxgkDdiOpenAllocation.
    driver: u64,
    open: u64,
    segment: u32,
    place: vram::Place,
    size: u64,
    flags: u32,
    /// Where Lock2 mapped it in the program (0: not yet).
    user: u64,
    /// The CPU host aperture pages Lock2 had the driver map it at (first,
    /// count).
    aperture: Option<(u32, u32)>,
    /// GPU virtual ranges taken for it (MapGpuVirtualAddress).
    gpu: Vec<u64>,
}

struct Resource {
    pid: u32,
    handle: u32,
    device: u32,
    adapter: usize,
    driver: u64,
}

static ALLOCATIONS: Mutex<Vec<Allocation>> = Mutex::new(Vec::new());
static RESOURCES: Mutex<Vec<Resource>> = Mutex::new(Vec::new());

/// `len` bytes at `p`, none if `len` is 0.
fn read_private(p: u64, len: usize) -> Option<Vec<u8>> {
    if len == 0 {
        return Some(Vec::new());
    }
    if len > MAX_PRIVATE {
        return None;
    }
    read_args(p, len)
}

fn ptr_or_null(v: &mut [u8]) -> u64 {
    if v.is_empty() { 0 } else { v.as_mut_ptr() as u64 }
}

/// DxgkDdiDestroyAllocation of the driver's `allocations`, and of its
/// resource `resource` with them if not 0.
fn driver_destroy(id: usize, allocations: &[u64], resource: u64) {
    let (f, ctx) = ddi(id, DDI_DESTROY_ALLOCATION);
    if f == 0 {
        return;
    }
    let f: extern "win64" fn(u64, *const u8) -> NtStatus = unsafe { core::mem::transmute(f) };
    let mut a = [0u8; 0x20];
    unsafe {
        let q = a.as_mut_ptr();
        wr::<u32>(q, 0, allocations.len() as u32);
        wr::<u64>(q, 8, if allocations.is_empty() { 0 } else { allocations.as_ptr() as u64 });
        wr::<u64>(q, 0x10, resource);
        wr::<u32>(q, 0x18, (resource != 0) as u32);
    }
    let st = f(ctx, a.as_ptr());
    ke::set_irql(0);
    note(id, format!("DxgkDdiDestroyAllocation ({} allocation(s){}) -> {:#010x}", allocations.len(), if resource != 0 { " and their resource" } else { "" }, st as u32));
}

/// DxgkDdiCloseAllocation of the device's handles `open`.
fn driver_close(id: usize, device: u64, open: &[u64]) {
    let (f, _) = ddi(id, DDI_CLOSE_ALLOCATION);
    if f == 0 || open.is_empty() {
        return;
    }
    let f: extern "win64" fn(u64, *const u8) -> NtStatus = unsafe { core::mem::transmute(f) };
    let mut a = [0u8; 0x10];
    unsafe {
        wr::<u32>(a.as_mut_ptr(), 0, open.len() as u32);
        wr::<u64>(a.as_mut_ptr(), 8, open.as_ptr() as u64);
    }
    let st = f(device, a.as_ptr());
    ke::set_irql(0);
    if st < 0 {
        note(id, format!("DxgkDdiCloseAllocation ({}) -> {:#010x}", open.len(), st as u32));
    }
}

/// What VEILOS keeps of an allocation goes: its mapping in the program,
/// its GPU ranges, its memory.
/// Where an allocation's pages from `offset` are, for its page tables.
fn target(place: vram::Place, offset: u64) -> super::procmmu::Target {
    match place {
        vram::Place::Video { address, .. } => super::procmmu::Target::Video(address + offset),
        vram::Place::System { phys, cached, .. } => super::procmmu::Target::System { phys: phys + offset, cached },
    }
}

fn release(a: &Allocation) {
    super::procmmu::unmap_owner(a.adapter, a.handle as u64);
    if a.user != 0 {
        crate::nt::ntos::mm::unmap_from_program(a.user);
    }
    if let Some((first, count)) = a.aperture {
        unmap_aperture(a.adapter, a.segment, first, count);
    }
    for va in &a.gpu {
        super::gpuva::release(a.process, *va);
    }
    vram::give(a.adapter, a.segment, a.place);
}

/// Close and destroy `list` (one device's), with their resources once
/// those have no allocations left.
fn teardown(list: Vec<Allocation>) {
    let Some(first) = list.first() else { return };
    let (id, device) = (first.adapter, first.driver_device);
    let open: Vec<u64> = list.iter().filter(|a| a.open != 0).map(|a| a.open).collect();
    driver_close(id, device, &open);
    // One DxgkDdiDestroyAllocation per resource (and one for those without).
    let mut resources: Vec<u32> = list.iter().map(|a| a.resource).collect();
    resources.sort_unstable();
    resources.dedup();
    for r in resources {
        let drivers: Vec<u64> = list.iter().filter(|a| a.resource == r).map(|a| a.driver).collect();
        let empty = r != 0 && !ALLOCATIONS.lock().iter().any(|a| a.resource == r);
        let gone = if empty {
            let mut res = RESOURCES.lock();
            res.iter().position(|x| x.handle == r).map(|i| res.remove(i))
        } else {
            None
        };
        driver_destroy(id, &drivers, gone.map(|g| g.driver).unwrap_or(0));
    }
    for a in &list {
        release(a);
    }
}

/// D3DKMTCreateAllocation (`v2` false: D3DDDI_ALLOCATIONINFO) and
/// D3DKMTCreateAllocation2.
pub(super) fn create(pid: u32, p: u64, v2: bool) -> NtStatus {
    let Some(mut a) = read_args(p, 0x48) else { return status::ACCESS_VIOLATION };
    let device = u32_at(&a, 0);
    let Some((id, driver_device, process)) = super::kmt::device_info(pid, device) else { return status::INVALID_HANDLE };
    let (resource_in, n, flags) = (u32_at(&a, 4), u32_at(&a, 0x2C) as usize, u32_at(&a, 0x38));
    if flags & NOT_YET != 0 {
        note(id, format!("program allocation with flags {:#x}: not done", flags));
        return STATUS_NOT_SUPPORTED;
    }
    if n == 0 || n > MAX_ALLOCATIONS {
        return status::INVALID_PARAMETER;
    }
    let Some(mut rdata) = read_private(u64_at(&a, 0x20), u32_at(&a, 0x28) as usize) else { return status::ACCESS_VIOLATION };
    let stride = if v2 { 0x60 } else { 0x28 };
    let infos_at = u64_at(&a, 0x30);
    let Some(mut infos) = read_args(infos_at, n * stride) else { return status::ACCESS_VIOLATION };
    let mut adata: Vec<Vec<u8>> = Vec::with_capacity(n);
    for i in 0..n {
        let b = i * stride;
        if u64_at(&infos, b + 8) != 0 {
            note(id, String::from("program allocation of its own memory (pSystemMem): not done"));
            return STATUS_NOT_SUPPORTED;
        }
        let Some(d) = read_private(u64_at(&infos, b + 0x10), u32_at(&infos, b + 0x18) as usize) else { return status::ACCESS_VIOLATION };
        adata.push(d);
    }
    let existing = match resource_in {
        0 => None,
        h => match RESOURCES.lock().iter().find(|r| r.pid == pid && r.handle == h) {
            Some(r) => Some(r.driver),
            None => return status::INVALID_HANDLE,
        },
    };
    let new_resource = flags & CREATE_RESOURCE != 0 && existing.is_none();

    // The driver describes them.
    let (f, ctx) = ddi(id, DDI_CREATE_ALLOCATION);
    if f == 0 {
        return STATUS_NOT_SUPPORTED;
    }
    let f: extern "win64" fn(u64, *mut u8) -> NtStatus = unsafe { core::mem::transmute(f) };
    let mut dinfo = vec![0u8; n * ALLOCINFO];
    let mut args = [0u8; 0x28];
    unsafe {
        for (i, d) in adata.iter_mut().enumerate() {
            let q = dinfo.as_mut_ptr().add(i * ALLOCINFO);
            wr::<u64>(q, 0, ptr_or_null(d));
            wr::<u32>(q, 8, d.len() as u32);
        }
        let q = args.as_mut_ptr();
        wr::<u64>(q, 0, ptr_or_null(&mut rdata));
        wr::<u32>(q, 8, rdata.len() as u32);
        wr::<u32>(q, 0xC, n as u32);
        wr::<u64>(q, 0x10, dinfo.as_mut_ptr() as u64);
        wr::<u64>(q, 0x18, existing.unwrap_or(0));
        wr::<u32>(q, 0x20, (new_resource || existing.is_some()) as u32);
    }
    let st = f(ctx, args.as_mut_ptr());
    ke::set_irql(0);
    if st < 0 {
        note(id, format!("DxgkDdiCreateAllocation ({} for a program) -> {:#010x}", n, st as u32));
        return st;
    }
    let driver_resource: u64 = unsafe { rd(args.as_ptr(), 0x18) };
    let field = |i: usize, o: usize| unsafe { dinfo.as_ptr().add(i * ALLOCINFO + o) };
    // VidMm places them.
    let resource = if new_resource { new_handle() } else { resource_in };
    let mut made: Vec<Allocation> = Vec::with_capacity(n);
    for i in 0..n {
        let (size, align, preferred, writable, driver, aflags): (u64, u32, u32, u32, u64, u32) = unsafe {
            (rd(field(i, 0x10), 0), rd(field(i, 0xC), 0), rd(field(i, 0x24), 0), rd(field(i, 0x2C), 0), rd(field(i, 0x38), 0), rd(field(i, 0x40), 0))
        };
        let size = size.div_ceil(4096) * 4096;
        let seg = vram::choose(preferred, writable);
        let place = if seg != 0 && size != 0 { vram::take(id, seg, size, align as u64) } else { None };
        let Some(place) = place else {
            note(id, format!("program allocation {} of {}: no room for {:#x} bytes (preferred segment {:#x}, writable in {:#x})", i + 1, n, size, preferred, writable));
            for m in &made {
                release(m);
            }
            let drivers: Vec<u64> = (0..n).map(|j| unsafe { rd::<u64>(field(j, 0x38), 0) }).collect();
            driver_destroy(id, &drivers, if new_resource { driver_resource } else { 0 });
            return status::NO_MEMORY;
        };
        made.push(Allocation {
            pid,
            handle: new_handle(),
            resource,
            device,
            adapter: id,
            driver_device,
            process,
            driver,
            open: 0,
            segment: seg,
            place,
            size,
            flags: aflags,
            user: 0,
            aperture: None,
            gpu: Vec::new(),
        });
    }
    if new_resource {
        RESOURCES.lock().push(Resource { pid, handle: resource, device, adapter: id, driver: driver_resource });
    }

    // Cleared, so no program sees what another left in video memory (what
    // VidMm does on Windows; D3D11 programs count on it).
    for m in &made {
        if let vram::Place::Video { address, cpu: 0 } = m.place {
            clear_video(id, m.segment, m.driver, address, m.size);
        }
    }

    // The device opens them: the driver may look their handles up while it
    // does, so they're recorded first.
    let handles: Vec<u32> = made.iter().map(|m| m.handle).collect();
    ALLOCATIONS.lock().extend(made);
    let (f, _) = ddi(id, DDI_OPEN_ALLOCATION);
    let mut oinfo = vec![0u8; n * OPENINFO];
    if f != 0 {
        let f: extern "win64" fn(u64, *mut u8) -> NtStatus = unsafe { core::mem::transmute(f) };
        let mut oa = [0u8; 0x38];
        unsafe {
            for (i, d) in adata.iter_mut().enumerate() {
                let q = oinfo.as_mut_ptr().add(i * OPENINFO);
                wr::<u32>(q, 0, handles[i]);
                wr::<u64>(q, 8, ptr_or_null(d));
                wr::<u32>(q, 0x10, d.len() as u32);
            }
            let q = oa.as_mut_ptr();
            wr::<u32>(q, 0, n as u32);
            wr::<u64>(q, 8, oinfo.as_mut_ptr() as u64);
            wr::<u64>(q, 0x10, ptr_or_null(&mut rdata));
            wr::<u32>(q, 0x18, rdata.len() as u32);
            wr::<u32>(q, 0x1C, 1); // Create
        }
        let st = f(driver_device, oa.as_mut_ptr());
        ke::set_irql(0);
        if st < 0 {
            note(id, format!("DxgkDdiOpenAllocation ({} for a program) -> {:#010x}", n, st as u32));
            let gone: Vec<Allocation> = {
                let mut list = ALLOCATIONS.lock();
                let (out, keep): (Vec<Allocation>, Vec<Allocation>) = core::mem::take(&mut *list).into_iter().partition(|x| handles.contains(&x.handle));
                *list = keep;
                out
            };
            teardown(gone);
            return st;
        }
        let mut list = ALLOCATIONS.lock();
        for (i, h) in handles.iter().enumerate() {
            if let Some(x) = list.iter_mut().find(|x| x.handle == *h) {
                x.open = unsafe { rd(oinfo.as_ptr().add(i * OPENINFO), 0x18) };
            }
        }
    }

    // Back to the program: handles and the drivers' private data.
    for (i, d) in adata.iter().enumerate() {
        let b = i * stride;
        put32(&mut infos, b, handles[i]);
        if v2 {
            put64(&mut infos, b + 0x28, 0);
        }
        if !d.is_empty() {
            write_user(u64_at(&infos, b + 0x10), d);
        }
    }
    if !rdata.is_empty() {
        write_user(u64_at(&a, 0x20), &rdata);
    }
    if new_resource {
        put32(&mut a, 4, resource);
    }
    if !write_user(infos_at, &infos) || !write_user(p, &a) {
        return status::ACCESS_VIOLATION;
    }
    for (i, h) in handles.iter().enumerate() {
        if let Some(x) = ALLOCATIONS.lock().iter().find(|x| x.handle == *h) {
            crate::serial_println!(
                "[D3DKMT] adapter {}: device {:#x} allocation {:#x} (resource {:#x}, {} of {}): {:#x} bytes in segment {} at {}, flags {:#x}, the driver's {:#x}, the device's {:#x}",
                id, device, h, resource, i + 1, n, x.size, x.segment, vram::describe(x.place), x.flags, x.driver, x.open
            );
        }
    }
    status::SUCCESS
}

/// D3DKMTDestroyAllocation and D3DKMTDestroyAllocation2: the listed
/// allocations, or with none listed all of `hResource`'s and the resource.
pub(super) fn destroy(pid: u32, p: u64) -> NtStatus {
    let Some(a) = read_args(p, 0x18) else { return status::ACCESS_VIOLATION };
    let (device, resource, list_at, count) = (u32_at(&a, 0), u32_at(&a, 4), u64_at(&a, 8), u32_at(&a, 0x10) as usize);
    if count > 4096 {
        return status::INVALID_PARAMETER;
    }
    let handles: Vec<u32> = if count == 0 {
        Vec::new()
    } else {
        let Some(l) = read_args(list_at, count * 4) else { return status::ACCESS_VIOLATION };
        (0..count).map(|i| u32_at(&l, i * 4)).collect()
    };
    let gone: Vec<Allocation> = {
        let mut list = ALLOCATIONS.lock();
        let pick = |x: &Allocation| x.pid == pid && x.device == device && if count == 0 { resource != 0 && x.resource == resource } else { handles.contains(&x.handle) };
        if count != 0 && list.iter().filter(|x| pick(x)).count() != count {
            return status::INVALID_HANDLE;
        }
        let (out, keep): (Vec<Allocation>, Vec<Allocation>) = core::mem::take(&mut *list).into_iter().partition(|x| pick(x));
        *list = keep;
        out
    };
    if gone.is_empty() && resource == 0 {
        return status::INVALID_HANDLE;
    }
    teardown(gone);
    status::SUCCESS
}

/// The program's process object for a paging queue (or, for `adapter_ok`,
/// an adapter handle).
fn process_for(pid: u32, h: u32, adapter_ok: bool) -> Option<u64> {
    if let Some(device) = super::kmt::queue_device(pid, h) {
        return super::kmt::device_info(pid, device).map(|d| d.2);
    }
    if adapter_ok {
        return super::kmt::adapter_process(pid, h).map(|a| a.1);
    }
    None
}

/// D3DKMTMapGpuVirtualAddress.
pub(super) fn map_gpu_va(pid: u32, p: u64) -> NtStatus {
    let Some(mut a) = read_args(p, 0x68) else { return status::ACCESS_VIOLATION };
    let (queue, base, min, max, handle, offset, pages) = (u32_at(&a, 0), u64_at(&a, 8), u64_at(&a, 0x10), u64_at(&a, 0x18), u32_at(&a, 0x20), u64_at(&a, 0x28), u64_at(&a, 0x30));
    if process_for(pid, queue, false).is_none() {
        return status::INVALID_HANDLE;
    }
    let mut list = ALLOCATIONS.lock();
    let Some(x) = list.iter_mut().find(|x| x.pid == pid && x.handle == handle) else { return status::INVALID_HANDLE };
    let size = pages.saturating_mul(4096);
    if pages == 0 || offset.saturating_add(pages).saturating_mul(4096) > x.size {
        return status::INVALID_PARAMETER;
    }
    let va = if base != 0 && super::gpuva::within(x.process, base, size) {
        base
    } else {
        let Some(va) = super::gpuva::reserve(x.process, size, 4096, base, min, if max == 0 { u64::MAX } else { max }) else { return status::NO_MEMORY };
        x.gpu.push(va);
        va
    };
    let (id, process, place, driver) = (x.adapter, x.process, x.place, x.driver);
    drop(list);
    let tables = super::procmmu::map(id, process, handle as u64, va, pages, target(place, offset * 4096));
    if let (true, vram::Place::Video { address, .. }) = (tables, place) {
        super::procmmu::use_driver_entries(id, process, va, pages, address + offset * 4096, driver, offset * 4096);
    }
    put64(&mut a, 0x58, va);
    put64(&mut a, 0x60, 0);
    if !write_user(p, &a) {
        return status::ACCESS_VIOLATION;
    }
    crate::serial_println!(
        "[D3DKMT] adapter {}: allocation {:#x} pages {}+{} at GPU {:#x} in process {:#x} ({})",
        id, handle, offset, pages, va, process, if tables { "page tables written" } else { "no page tables" }
    );
    status::SUCCESS
}

/// D3DKMTReserveGpuVirtualAddress.
pub(super) fn reserve_gpu_va(pid: u32, p: u64) -> NtStatus {
    let Some(mut a) = read_args(p, 0x48) else { return status::ACCESS_VIOLATION };
    let Some(process) = process_for(pid, u32_at(&a, 0), true) else { return status::INVALID_HANDLE };
    let (base, min, max, size) = (u64_at(&a, 8), u64_at(&a, 0x10), u64_at(&a, 0x18), u64_at(&a, 0x20));
    if size == 0 {
        return status::INVALID_PARAMETER;
    }
    let Some(va) = super::gpuva::reserve(process, size, 4096, base, min, if max == 0 { u64::MAX } else { max }) else { return status::NO_MEMORY };
    put64(&mut a, 0x38, va);
    put64(&mut a, 0x40, 0);
    if !write_user(p, &a) {
        super::gpuva::release(process, va);
        return status::ACCESS_VIOLATION;
    }
    crate::serial_println!("[D3DKMT] GPU VA reserved for process {:#x}: {:#x}+{:#x} (type {})", process, va, size, u32_at(&a, 0x28));
    status::SUCCESS
}

/// D3DKMTFreeGpuVirtualAddress.
pub(super) fn free_gpu_va(pid: u32, p: u64) -> NtStatus {
    let Some(a) = read_args(p, 0x18) else { return status::ACCESS_VIOLATION };
    let Some(process) = process_for(pid, u32_at(&a, 0), true) else { return status::INVALID_HANDLE };
    let base = u64_at(&a, 8);
    if let Some(size) = super::gpuva::size_of(process, base) {
        super::procmmu::unmap_range(process, base, size);
    }
    super::gpuva::release(process, base);
    for x in ALLOCATIONS.lock().iter_mut().filter(|x| x.process == process) {
        x.gpu.retain(|&v| v != base);
    }
    status::SUCCESS
}

/// Whether every handle of the `n` at `list` is one of the program's
/// allocations.
fn all_known(pid: u32, list: u64, n: usize) -> Result<(), NtStatus> {
    if n > 4096 {
        return Err(status::INVALID_PARAMETER);
    }
    if n == 0 {
        return Ok(());
    }
    let Some(l) = read_args(list, n * 4) else { return Err(status::ACCESS_VIOLATION) };
    let known = ALLOCATIONS.lock();
    if (0..n).all(|i| known.iter().any(|x| x.pid == pid && x.handle == u32_at(&l, i * 4))) {
        Ok(())
    } else {
        Err(status::INVALID_HANDLE)
    }
}

/// D3DKMTMakeResident: everything is resident already.
pub(super) fn make_resident(pid: u32, p: u64) -> NtStatus {
    let Some(mut a) = read_args(p, 0x30) else { return status::ACCESS_VIOLATION };
    if process_for(pid, u32_at(&a, 0), false).is_none() {
        return status::INVALID_HANDLE;
    }
    if let Err(st) = all_known(pid, u64_at(&a, 8), u32_at(&a, 4) as usize) {
        return st;
    }
    put64(&mut a, 0x20, 0);
    put64(&mut a, 0x28, 0);
    if write_user(p, &a) { status::SUCCESS } else { status::ACCESS_VIOLATION }
}

/// D3DKMTEvict: nothing is evicted yet.
pub(super) fn evict(pid: u32, p: u64) -> NtStatus {
    let Some(mut a) = read_args(p, 0x20) else { return status::ACCESS_VIOLATION };
    if super::kmt::device_info(pid, u32_at(&a, 0)).is_none() {
        return status::INVALID_HANDLE;
    }
    if let Err(st) = all_known(pid, u64_at(&a, 8), u32_at(&a, 4) as usize) {
        return st;
    }
    put64(&mut a, 0x18, 0);
    if write_user(p, &a) { status::SUCCESS } else { status::ACCESS_VIOLATION }
}

/// DxgkDdiMapCpuHostAperture and DxgkDdiUnmapCpuHostAperture.
const DDI_MAP_CPU_HOST_APERTURE: Ddi = Ddi(0, 0x2E8);
const DDI_UNMAP_CPU_HOST_APERTURE: Ddi = Ddi(0, 0x2F0);

/// Have the driver map `pages` pages of video memory at segment address
/// `address` (the driver's allocation `driver`) into the segment's CPU host
/// aperture: the aperture's first page, and the CPU page numbers.
fn map_aperture(id: usize, seg: u32, driver: u64, address: u64, pages: u32, log: bool) -> Option<(u32, Vec<u64>)> {
    let (f, ctx) = ddi(id, DDI_MAP_CPU_HOST_APERTURE);
    if f == 0 {
        note(id, String::from("the driver has no DxgkDdiMapCpuHostAperture"));
        return None;
    }
    let base = with_adapter(id, |a| a.segments.get(seg as usize - 1).map(|s| s.base)).flatten()?;
    let Some((first, cpu)) = vram::aperture_take(id, seg, pages) else {
        note(id, format!("no room for {} pages in segment {}'s CPU host aperture", pages, seg));
        return None;
    };
    let ap: Vec<u32> = (first..first + pages).collect();
    let vid: Vec<u64> = (0..pages as u64).map(|i| (address - base) / 4096 + i).collect();
    let f: extern "win64" fn(u64, *const u8) -> NtStatus = unsafe { core::mem::transmute(f) };
    let mut a = [0u8; 0x28];
    unsafe {
        let q = a.as_mut_ptr();
        wr::<u64>(q, 0, driver);
        wr::<u16>(q, 8, seg as u16);
        wr::<u64>(q, 0x10, pages as u64);
        wr::<u64>(q, 0x18, ap.as_ptr() as u64);
        wr::<u64>(q, 0x20, vid.as_ptr() as u64);
    }
    let st = f(ctx, a.as_ptr());
    ke::set_irql(0);
    if log || st < 0 {
        note(id, format!("DxgkDdiMapCpuHostAperture ({} pages of segment {} at {:#x} to aperture page {}) -> {:#010x}", pages, seg, address, first, st as u32));
    }
    if st < 0 {
        vram::aperture_give(id, seg, first);
        return None;
    }
    Some((first, ap.iter().map(|&p| cpu / 4096 + p as u64).collect()))
}

/// Pages cleared through the CPU host aperture at a time.
const CLEAR_PAGES: u64 = 512;

/// Zero `size` bytes of video memory at segment address `address` (the
/// driver's allocation `driver`) through the segment's CPU host aperture,
/// if it has one.
fn clear_video(id: usize, seg: u32, driver: u64, address: u64, size: u64) {
    let has = with_adapter(id, |a| a.segments.get(seg as usize - 1).map(|s| s.aperture.1 != 0)).flatten().unwrap_or(false);
    if !has {
        return;
    }
    let pages = size / 4096;
    let mut done = 0;
    while done < pages {
        let n = (pages - done).min(CLEAR_PAGES) as u32;
        let Some((first, pfns)) = map_aperture(id, seg, driver, address + done * 4096, n, false) else {
            note(id, format!("video memory at {:#x} ({:#x} bytes) not cleared", address, size));
            return;
        };
        let bytes = n as usize * 4096;
        let va = crate::nt::ntos::mm::MmMapIoSpace(pfns[0] * 4096, bytes, WRITE_COMBINED);
        if va != 0 {
            unsafe { core::ptr::write_bytes(va as *mut u8, 0, bytes) };
            crate::nt::ntos::mm::MmUnmapIoSpace(va, bytes);
        }
        unmap_aperture(id, seg, first, n);
        done += n as u64;
    }
}

fn unmap_aperture(id: usize, seg: u32, first: u32, pages: u32) {
    let (f, ctx) = ddi(id, DDI_UNMAP_CPU_HOST_APERTURE);
    if f != 0 {
        let ap: Vec<u32> = (first..first + pages).collect();
        let f: extern "win64" fn(u64, *const u8) -> NtStatus = unsafe { core::mem::transmute(f) };
        let mut a = [0u8; 0x18];
        unsafe {
            let q = a.as_mut_ptr();
            wr::<u64>(q, 0, pages as u64);
            wr::<u64>(q, 8, ap.as_ptr() as u64);
            wr::<u16>(q, 0x10, seg as u16);
        }
        let st = f(ctx, a.as_ptr());
        ke::set_irql(0);
        if st < 0 {
            note(id, format!("DxgkDdiUnmapCpuHostAperture ({} pages at {}) -> {:#010x}", pages, first, st as u32));
        }
    }
    vram::aperture_give(id, seg, first);
}

/// D3DKMTLock2: the allocation's memory in the program.
pub(super) fn lock2(pid: u32, p: u64) -> NtStatus {
    let Some(mut a) = read_args(p, 0x18) else { return status::ACCESS_VIOLATION };
    let (device, handle) = (u32_at(&a, 0), u32_at(&a, 4));
    let mut list = ALLOCATIONS.lock();
    let Some(x) = list.iter_mut().find(|x| x.pid == pid && x.device == device && x.handle == handle) else { return status::INVALID_HANDLE };
    if x.user == 0 {
        let pages = x.size / 4096;
        let (first, cache) = match x.place {
            vram::Place::System { phys, cached, .. } => (phys / 4096, if cached { CACHED } else { WRITE_COMBINED }),
            vram::Place::Video { cpu, .. } if cpu != 0 && x.flags & CPU_VISIBLE != 0 => (cpu / 4096, WRITE_COMBINED),
            // Video memory the CPU reaches through the segment's host
            // aperture, once the driver maps it there (outside the lock:
            // the driver may call back).
            vram::Place::Video { address, .. } if x.flags & CPU_VISIBLE != 0 && x.aperture.is_none() => {
                let (id, seg, driver) = (x.adapter, x.segment, x.driver);
                drop(list);
                let Some((at, pfns)) = map_aperture(id, seg, driver, address, pages as u32, true) else {
                    note(id, format!("Lock2 of allocation {:#x}: video memory the CPU can't reach (flags {:#x})", handle, CPU_VISIBLE));
                    return status::INVALID_PARAMETER;
                };
                let user = crate::nt::ntos::mm::map_pfns_into_program(&pfns, true, WRITE_COMBINED);
                let mut list = ALLOCATIONS.lock();
                let Some(x) = list.iter_mut().find(|x| x.pid == pid && x.device == device && x.handle == handle) else {
                    drop(list);
                    if let Some(u) = user {
                        crate::nt::ntos::mm::unmap_from_program(u);
                    }
                    unmap_aperture(id, seg, at, pages as u32);
                    return status::INVALID_HANDLE;
                };
                x.aperture = Some((at, pages as u32));
                let Some(user) = user else { return status::NO_MEMORY };
                x.user = user;
                put64(&mut a, 0x10, user);
                drop(list);
                return if write_user(p, &a) { status::SUCCESS } else { status::ACCESS_VIOLATION };
            }
            vram::Place::Video { .. } => {
                note(x.adapter, format!("Lock2 of allocation {:#x}: video memory the CPU can't reach (flags {:#x})", handle, x.flags));
                return status::INVALID_PARAMETER;
            }
        };
        let pfns: Vec<u64> = (first..first + pages).collect();
        let Some(user) = crate::nt::ntos::mm::map_pfns_into_program(&pfns, true, cache) else { return status::NO_MEMORY };
        x.user = user;
    }
    put64(&mut a, 0x10, x.user);
    drop(list);
    if write_user(p, &a) { status::SUCCESS } else { status::ACCESS_VIOLATION }
}

/// D3DKMTUnlock2: the mapping stays until the allocation goes.
pub(super) fn unlock2(pid: u32, p: u64) -> NtStatus {
    let Some(a) = read_args(p, 8) else { return status::ACCESS_VIOLATION };
    let (device, handle) = (u32_at(&a, 0), u32_at(&a, 4));
    if ALLOCATIONS.lock().iter().any(|x| x.pid == pid && x.device == device && x.handle == handle) { status::SUCCESS } else { status::INVALID_HANDLE }
}

/// Destroy what `keep` (pid, device, adapter) rejects, device by device,
/// and resources left with no allocations.
pub(super) fn destroy_where(keep: impl Fn(u32, u32, usize) -> bool) {
    let gone: Vec<Allocation> = {
        let mut list = ALLOCATIONS.lock();
        let (out, rest): (Vec<Allocation>, Vec<Allocation>) = core::mem::take(&mut *list).into_iter().partition(|x| !keep(x.pid, x.device, x.adapter));
        *list = rest;
        out
    };
    let mut devices: Vec<(u32, u32)> = gone.iter().map(|x| (x.pid, x.device)).collect();
    devices.sort_unstable();
    devices.dedup();
    let mut gone = gone;
    for (pid, device) in devices {
        let (these, rest): (Vec<Allocation>, Vec<Allocation>) = gone.into_iter().partition(|x| x.pid == pid && x.device == device);
        gone = rest;
        teardown(these);
    }
    // Resources made with no allocation left.
    let empty: Vec<Resource> = {
        let mut res = RESOURCES.lock();
        let (out, rest): (Vec<Resource>, Vec<Resource>) = core::mem::take(&mut *res).into_iter().partition(|r| !keep(r.pid, r.device, r.adapter));
        *res = rest;
        out
    };
    for r in empty {
        driver_destroy(r.adapter, &[], r.driver);
    }
}

/// DxgkCbGetHandleData(pArgs): the driver's handle for a D3DKMT handle.
pub extern "win64" fn get_handle_data(a: *const u8) -> u64 {
    if a.is_null() {
        return 0;
    }
    let (h, kind, flags): (u32, u32, u32) = unsafe { (rd(a, 0), rd(a, 4), rd(a, 8)) };
    match kind {
        1 => ALLOCATIONS.lock().iter().find(|x| x.handle == h).map(|x| if flags & 1 != 0 { x.open } else { x.driver }).unwrap_or(0),
        2 => RESOURCES.lock().iter().find(|r| r.handle == h).map(|r| r.driver).unwrap_or(0),
        _ => 0,
    }
}

/// DxgkCbAcquireHandleData(pArgs, pReleaseHandle): GetHandleData, with a
/// token the driver gives back to DxgkCbReleaseHandleData when it's done
/// with the data. VEILOS frees nothing while a program's allocation exists,
/// so the token is only the handle and its type.
pub extern "win64" fn acquire_handle_data(a: *const u8, release: *mut u64) -> u64 {
    let data = get_handle_data(a);
    if !release.is_null() {
        let token = if a.is_null() || data == 0 { 0 } else { unsafe { (rd::<u32>(a, 4) as u64) << 32 | rd::<u32>(a, 0) as u64 } };
        unsafe { *release = token };
    }
    data
}

/// DxgkCbReleaseHandleData(ReleaseData): the 16-byte DXGKARGCB_RELEASEHANDLEDATA
/// (ReleaseHandle, Type) comes by reference; nothing to release.
pub extern "win64" fn release_handle_data(_a: *const u8) {}

/// DxgkCbGetHandleParent(hAllocation): its resource's D3DKMT handle.
pub extern "win64" fn get_handle_parent(h: u32) -> u32 {
    ALLOCATIONS.lock().iter().find(|x| x.handle == h).map(|x| x.resource).unwrap_or(0)
}

/// DxgkCbEnumHandleChildren(pArgs: hObject 0, Index 4): a resource's
/// allocation, by index.
pub extern "win64" fn enum_handle_children(a: *const u8) -> u32 {
    if a.is_null() {
        return 0;
    }
    let (r, i): (u32, u32) = unsafe { (rd(a, 0), rd(a, 4)) };
    ALLOCATIONS.lock().iter().filter(|x| x.resource == r && r != 0).nth(i as usize).map(|x| x.handle).unwrap_or(0)
}
