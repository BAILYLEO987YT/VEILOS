// The DxgkCb* callbacks dxgkrnl gives a display driver in DXGKRNL_INTERFACE
// (DxgkDdiStartDevice). DeviceHandle is the adapter's id.
//
// W3 fills what display-only drivers use: device information, the POST
// display, PCI config space, mapping memory, DPCs and synchronizing with
// the interrupt, child status, the VidPN and monitor interfaces. The rest
// (allocations, GPU virtual memory, power components: W5 and W7) answer
// STATUS_NOT_SUPPORTED, and each is logged by name the first time.

use alloc::vec::Vec;
use spin::Mutex;

use super::{rd, with_adapter, wr, Display, STATUS_NOT_SUPPORTED, STATUS_UNSUCCESSFUL};
use crate::nt::ntos::{self, ke, mm, pool, NtStatus, STATUS_INVALID_PARAMETER, STATUS_NO_MEMORY, STATUS_SUCCESS};

// DXGKRNL_INTERFACE offsets (checked in k1's layout.c). 0x240 bytes.
pub const INTERFACE_SIZE: usize = 0x240;
const IF_DEVICE_HANDLE: usize = 0x08;

/// The adapter a DeviceHandle (its `Fast` record) is.
fn id_of(h: u64) -> usize {
    super::fast_of(h).map(|f| f.id).unwrap_or(0)
}

/// DXGKRNL_INTERFACE for adapter `id`, in pool.
pub fn make_interface(id: usize) -> *mut u8 {
    let p = pool::alloc_tracked(INTERFACE_SIZE);
    if p.is_null() {
        return p;
    }
    let version = with_adapter(id, |a| u32::from_le_bytes(a.ddi[0..4].try_into().unwrap())).unwrap_or(0);
    let slots: &[(usize, *const ())] = &[
        (0x10, eval_acpi_method as *const ()),
        (0x18, get_device_information as *const ()),
        (0x20, indicate_child_status as *const ()),
        (0x28, map_memory as *const ()),
        (0x30, queue_dpc as *const ()),
        (0x38, query_services as *const ()),
        (0x40, read_device_space as *const ()),
        (0x48, synchronize_execution as *const ()),
        (0x50, unmap_memory as *const ()),
        (0x58, write_device_space as *const ()),
        (0x60, is_device_present as *const ()),
        (0x80, notify_interrupt as *const ()),
        (0x88, notify_dpc as *const ()),
        (0x90, super::vidpn::query_vidpn_interface as *const ()),
        (0x98, super::vidpn::query_monitor_interface as *const ()),
        (0xA8, log_etw_event as *const ()),
        (0xB0, exclude_adapter_access as *const ()),
        (0xC8, power_component as *const ()),
        (0xD0, power_component as *const ()),
        (0xD8, acquire_post_display_ownership as *const ()),
        (0xE8, power_component as *const ()),
        (0xF0, power_component as *const ()),
        (slot_of("DxgkCbAcquirePostDisplayOwnership2"), acquire_post_display_ownership2 as *const ()),
        (slot_of("DxgkCbReportDiagnostic"), report_diagnostic as *const ()),
        (slot_of("DxgkCbIsFeatureEnabled"), is_feature_enabled as *const ()),
        (slot_of("DxgkCbQueryFeatureSupport"), query_feature_support as *const ()),
        // Programs' allocations' handles (allocation.rs).
        (slot_of("DxgkCbGetHandleData"), super::allocation::get_handle_data as *const ()),
        (slot_of("DxgkCbGetHandleParent"), super::allocation::get_handle_parent as *const ()),
        (slot_of("DxgkCbAcquireHandleData"), super::allocation::acquire_handle_data as *const ()),
        (slot_of("DxgkCbReleaseHandleData"), super::allocation::release_handle_data as *const ()),
        (slot_of("DxgkCbEnumHandleChildren"), super::allocation::enum_handle_children as *const ()),
        // Context allocations (ctxalloc.rs).
        (slot_of("DxgkCbCreateContextAllocation"), super::ctxalloc::create_context_allocation as *const ()),
        (slot_of("DxgkCbDestroyContextAllocation"), super::ctxalloc::destroy_context_allocation as *const ()),
        (slot_of("DxgkCbMapContextAllocation"), super::ctxalloc::map_context_allocation as *const ()),
        // GPU virtual address ranges (gpuva.rs).
        (slot_of("DxgkCbReserveGpuVirtualAddressRange"), super::gpuva::reserve_gpu_virtual_address_range as *const ()),
        // System memory for the GPU (pmo.rs).
        (slot_of("DxgkCbCreatePhysicalMemoryObject"), super::pmo::create_physical_memory_object as *const ()),
        (slot_of("DxgkCbDestroyPhysicalMemoryObject"), super::pmo::destroy_physical_memory_object as *const ()),
        (slot_of("DxgkCbMapPhysicalMemory"), super::pmo::map_physical_memory as *const ()),
        (slot_of("DxgkCbUnmapPhysicalMemory"), super::pmo::unmap_physical_memory as *const ()),
        (slot_of("DxgkCbOpenPhysicalMemoryObject"), super::pmo::open_physical_memory_object as *const ()),
        (slot_of("DxgkCbClosePhysicalMemoryObject"), super::pmo::close_physical_memory_object as *const ()),
        (slot_of("DxgkCbAllocateAdl"), super::pmo::allocate_adl as *const ()),
        (slot_of("DxgkCbFreeAdl"), super::pmo::free_adl as *const ()),
        (slot_of("DxgkCbAllocateContiguousMemory"), super::pmo::allocate_contiguous_memory as *const ()),
        (slot_of("DxgkCbFreeContiguousMemory"), super::pmo::free_memory as *const ()),
        (slot_of("DxgkCbAllocatePagesForMdl"), super::pmo::allocate_pages_for_mdl as *const ()),
        (slot_of("DxgkCbFreePagesFromMdl"), super::pmo::free_memory as *const ()),
        (slot_of("DxgkCbMapMdlToIoMmu"), super::pmo::map_mdl_to_iommu as *const ()),
        (slot_of("DxgkCbUnmapMdlFromIoMmu"), super::pmo::unmap_mdl_from_iommu as *const ()),
    ];
    unsafe {
        wr::<u32>(p, 0, INTERFACE_SIZE as u32);
        wr::<u32>(p, 4, version);
        wr::<u64>(p, IF_DEVICE_HANDLE, with_adapter(id, |a| a.fast as u64).unwrap_or(0));
        // Everything not done yet answers STATUS_NOT_SUPPORTED.
        let mut off = 0x10;
        while off < INTERFACE_SIZE {
            wr::<u64>(p, off, not_supported_at(off));
            off += 8;
        }
        for &(off, f) in slots {
            wr::<u64>(p, off, f as u64);
        }
        // While `DRIVER TRACE` is on, the callbacks go through the call
        // tracer too, so a failure dump shows them among the imports (the
        // stubs stay in pool: a few KiB per start, only while tracing).
        if ntos::tracing() {
            let mut off = 0x10;
            while off < INTERFACE_SIZE {
                let name = match slot_name(off) {
                    Some(n) => alloc::string::String::from(n),
                    None => alloc::format!("DxgkCb+{:#x}", off),
                };
                let f = rd::<u64>(p, off);
                if let Some(s) = ntos::calltrace::wrap("dxgkrnl", &name, f) {
                    wr::<u64>(p, off, s);
                }
                off += 8;
            }
        }
    }
    p
}

/// The offset of the callback called `name` (in slot_name's list).
fn slot_of(name: &str) -> usize {
    (0x10..INTERFACE_SIZE).step_by(8).find(|&o| slot_name(o) == Some(name)).expect("a DxgkCb callback slot_name knows")
}

/// The DXGKRNL_INTERFACE callback at `off` (d3dkmddi.h order).
fn slot_name(off: usize) -> Option<&'static str> {
    const NAMES: &[&str] = &[
        "DxgkCbEvalAcpiMethod", "DxgkCbGetDeviceInformation", "DxgkCbIndicateChildStatus",
        "DxgkCbMapMemory", "DxgkCbQueueDpc", "DxgkCbQueryServices", "DxgkCbReadDeviceSpace",
        "DxgkCbSynchronizeExecution", "DxgkCbUnmapMemory", "DxgkCbWriteDeviceSpace",
        "DxgkCbIsDevicePresent", "DxgkCbGetHandleData", "DxgkCbGetHandleParent",
        "DxgkCbEnumHandleChildren", "DxgkCbNotifyInterrupt", "DxgkCbNotifyDpc",
        "DxgkCbQueryVidPnInterface", "DxgkCbQueryMonitorInterface", "DxgkCbGetCaptureAddress",
        "DxgkCbLogEtwEvent", "DxgkCbExcludeAdapterAccess", "DxgkCbCreateContextAllocation",
        "DxgkCbDestroyContextAllocation", "DxgkCbSetPowerComponentActive",
        "DxgkCbSetPowerComponentIdle", "DxgkCbAcquirePostDisplayOwnership",
        "DxgkCbPowerRuntimeControlRequest", "DxgkCbSetPowerComponentLatency",
        "DxgkCbSetPowerComponentResidency", "DxgkCbCompleteFStateTransition",
        "DxgkCbCompletePStateTransition", "DxgkCbMapContextAllocation",
        "DxgkCbUpdateContextAllocation", "DxgkCbReserveGpuVirtualAddressRange",
        "DxgkCbAcquireHandleData", "DxgkCbReleaseHandleData",
        "DxgkCbHardwareContentProtectionTeardown", "DxgkCbMultiPlaneOverlayDisabled",
        "DxgkCbMitigatedRangeUpdate", "DxgkCbInvalidateHwContext",
        "DxgkCbIndicateConnectorChange", "DxgkCbUnblockUEFIFrameBufferRanges",
        "DxgkCbAcquirePostDisplayOwnership2", "DxgkCbSetProtectedSessionStatus",
        "DxgkCbAllocateContiguousMemory", "DxgkCbFreeContiguousMemory",
        "DxgkCbAllocatePagesForMdl", "DxgkCbFreePagesFromMdl",
        "DxgkCbPinFrameBufferForSave", "DxgkCbUnpinFrameBufferForSave",
        "DxgkCbMapFrameBufferPointer", "DxgkCbUnmapFrameBufferPointer",
        "DxgkCbMapMdlToIoMmu", "DxgkCbUnmapMdlFromIoMmu", "DxgkCbReportDiagnostic",
        "DxgkCbSignalEvent", "DxgkCbIsFeatureEnabled", "DxgkCbSaveMemoryForHotUpdate",
        "DxgkCbNotifyCursorSupportChange", "DxgkCbQueryFeatureSupport",
        "DxgkCbCreatePhysicalMemoryObject", "DxgkCbDestroyPhysicalMemoryObject",
        "DxgkCbMapPhysicalMemory", "DxgkCbUnmapPhysicalMemory", "DxgkCbAllocateAdl",
        "DxgkCbFreeAdl", "DxgkCbOpenPhysicalMemoryObject", "DxgkCbClosePhysicalMemoryObject",
        "DxgkCbPinFrameBufferForSave2", "DxgkCbDisconnectDoorbell",
    ];
    NAMES.get((off - 0x10) / 8).copied()
}

/// Any callback VEILOS doesn't do yet: one stub per slot, so the log names
/// it the first time each one is called (tracing or not).
extern "win64" fn not_supported<const OFF: usize>(_h: u64) -> NtStatus {
    use core::sync::atomic::{AtomicU64, Ordering};
    static SEEN: [AtomicU64; 2] = [AtomicU64::new(0), AtomicU64::new(0)];
    let i = (OFF - 0x10) / 8;
    let bit = 1u64 << (i % 64);
    let name = slot_name(OFF).unwrap_or("an unnamed slot");
    if SEEN[i / 64].fetch_or(bit, Ordering::Relaxed) & bit == 0 {
        crate::serial_println!("[DXGK] {} was called: VEILOS doesn't have it yet (STATUS_NOT_SUPPORTED)", name);
    }
    ntos::refused(format_args!("{}, which VEILOS doesn't have", name));
    STATUS_NOT_SUPPORTED
}

/// `not_supported` for every slot, by offset.
fn not_supported_at(off: usize) -> u64 {
    macro_rules! table {
        ($($i:literal)*) => { [$(not_supported::<{ 0x10 + $i * 8 }> as *const () as u64),*] };
    }
    const SLOTS: usize = (INTERFACE_SIZE - 0x10) / 8;
    let t: [u64; SLOTS] = table!(0 1 2 3 4 5 6 7 8 9 10 11 12 13 14 15 16 17 18 19 20 21 22 23 24 25 26 27 28 29
        30 31 32 33 34 35 36 37 38 39 40 41 42 43 44 45 46 47 48 49 50 51 52 53 54 55 56 57 58 59
        60 61 62 63 64 65 66 67 68 69);
    t[(off - 0x10) / 8]
}

// DXGKARGCB_ISFEATUREENABLED: DeviceHandle 0, FeatureId 8, Enabled 0xC.
/// DxgkCbIsFeatureEnabled: no optional OS feature is on here.
extern "win64" fn is_feature_enabled(args: *mut u8) -> NtStatus {
    if args.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    let id: u32 = unsafe { rd(args, 8) };
    unsafe { wr::<u8>(args, 0xC, 0) };
    ntos::trace_note(format_args!("DxgkCbIsFeatureEnabled(feature {}): no", id));
    STATUS_SUCCESS
}

// DXGKARGCB_QUERYFEATURESUPPORT: DeviceHandle 0, FeatureId 8,
// DriverSupportState 0xC (0 always off, 1 experimental, 2 stable, 3
// always on), Enabled 0x10.
/// DxgkCbQueryFeatureSupport: only what the driver always has on.
extern "win64" fn query_feature_support(args: *mut u8) -> NtStatus {
    if args.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    let (id, state): (u32, u32) = unsafe { (rd(args, 8), rd(args, 0xC)) };
    let on = state == 3;
    unsafe { wr::<u8>(args, 0x10, on as u8) };
    ntos::trace_note(format_args!("DxgkCbQueryFeatureSupport(feature {}, driver state {}): {}", id, state, if on { "on" } else { "off" }));
    STATUS_SUCCESS
}

/// DxgkCbReportDiagnostic(DeviceHandle, DXGK_DIAGNOSTIC_HEADER*): taken
/// and dropped.
extern "win64" fn report_diagnostic(_h: u64, _diag: *const u8) -> NtStatus {
    STATUS_SUCCESS
}

/// DxgkCbAcquirePostDisplayOwnership2(DeviceHandle, DisplayInfo*,
/// DXGK_DISPLAY_OWNERSHIP_FLAGS*): the first version's answer, with no
/// flags (framebuffer state unknown).
extern "win64" fn acquire_post_display_ownership2(h: u64, info: *mut u8, flags: *mut u32) -> NtStatus {
    if !flags.is_null() {
        unsafe { flags.write(0) };
    }
    acquire_post_display_ownership(h, info)
}

extern "win64" fn eval_acpi_method(_h: u64, uid: u32, input: *const u8, _in_len: u32, _out: *mut u8, _out_len: u32) -> NtStatus {
    // ACPI_EVAL_INPUT_BUFFER: Signature 0, MethodName (4 chars) 4.
    let method = if input.is_null() { [0u8; 4] } else { unsafe { rd::<[u8; 4]>(input, 4) } };
    ntos::refused(format_args!("DxgkCbEvalAcpiMethod({}, child {:#x}): no ACPI methods", core::str::from_utf8(&method).unwrap_or("?"), uid));
    STATUS_NOT_SUPPORTED
}

// DXGK_DEVICE_INFO (0x50): MiniportDeviceContext 0, PhysicalDeviceObject 8,
// DeviceRegistryPath 0x10, TranslatedResourceList 0x20, SystemMemorySize
// 0x28, HighestPhysicalAddress 0x30, AgpApertureBase 0x38, AgpApertureSize
// 0x40, DockingState 0x48.
extern "win64" fn get_device_information(h: u64, info: *mut u8) -> NtStatus {
    let Some((ctx, pdo)) = with_adapter(id_of(h), |a| (a.ctx, a.pdo)) else { return STATUS_INVALID_PARAMETER };
    let translated = ntos::pnp::with_device(pdo as *mut u8, |d| d.translated).unwrap_or(0);
    let key = ntos::pnp::registry_key_of(pdo as *mut u8, 2).unwrap_or_default();
    let nt_key = alloc::format!("\\Registry\\Machine{}", key.trim_start_matches("HKLM"));
    let us = ntos::image::pool_unicode(&nt_key);
    let total = crate::mm::memory::total_frame_count() as u64 * 4096;
    unsafe {
        core::ptr::write_bytes(info, 0, 0x50);
        wr::<u64>(info, 0, ctx);
        wr::<u64>(info, 8, pdo as u64);
        core::ptr::copy_nonoverlapping(us, info.add(0x10), 16);
        wr::<u64>(info, 0x20, translated as u64);
        wr::<u64>(info, 0x28, total);
        wr::<u64>(info, 0x30, total.saturating_sub(1));
    }
    STATUS_SUCCESS
}

// DXGK_CHILD_STATUS: Type 0, ChildUid 4, HotPlug.Connected 8.
extern "win64" fn indicate_child_status(h: u64, status: *const u8) -> NtStatus {
    let (kind, uid, connected): (u32, u32, u8) = unsafe { (rd(status, 0), rd(status, 4), rd(status, 8)) };
    if kind == 1 {
        with_adapter(id_of(h), |a| {
            if let Some(c) = a.children.iter_mut().find(|c| c.uid == uid) {
                c.connected = connected != 0;
            }
        });
        crate::serial_println!("[DXGK] adapter {}: child {} {}", h, uid, if connected != 0 { "connected" } else { "disconnected" });
    }
    STATUS_SUCCESS
}

/// Mappings DxgkCbMapMemory made: (virtual address, length).
static MAPS: Mutex<Vec<(u64, u64)>> = Mutex::new(Vec::new());

/// DxgkCbMapMemory(DeviceHandle, TranslatedAddress, Length, InIoSpace,
/// MapToUserMode, CacheType, VirtualAddress*): device memory into system
/// space (I/O ports and user-mode mappings aren't supported).
extern "win64" fn map_memory(_h: u64, phys: u64, len: u32, io_space: u8, user: u8, cache: u32, out: *mut u64) -> NtStatus {
    if io_space != 0 || user != 0 || out.is_null() {
        ntos::refused(format_args!("DxgkCbMapMemory({:#x}, {:#x}): I/O space {} user {}", phys, len, io_space, user));
        return STATUS_INVALID_PARAMETER;
    }
    let va = mm::MmMapIoSpace(phys, len as usize, cache);
    if va == 0 {
        return STATUS_NO_MEMORY;
    }
    MAPS.lock().push((va, len as u64));
    unsafe { out.write(va) };
    STATUS_SUCCESS
}

extern "win64" fn unmap_memory(_h: u64, va: u64) -> NtStatus {
    let len = {
        let mut m = MAPS.lock();
        let at = m.iter().position(|x| x.0 == va);
        at.map(|i| m.remove(i).1)
    };
    match len {
        Some(l) => {
            mm::MmUnmapIoSpace(va, l as usize);
            STATUS_SUCCESS
        }
        None => STATUS_INVALID_PARAMETER,
    }
}

/// DxgkCbQueueDpc: the driver's DxgkDdiDpcRoutine, as a DPC. Called from
/// the driver's interrupt routine, so it touches only the adapter's `Fast`.
extern "win64" fn queue_dpc(h: u64) -> u8 {
    let Some(f) = super::fast_of(h) else { return 0 };
    let dpc = f.dpc.load(core::sync::atomic::Ordering::Acquire);
    if dpc == 0 {
        return 0;
    }
    ntos::dpc::KeInsertQueueDpc(dpc as *mut u8, 0, 0)
}

/// The KDPC's routine: DxgkDdiDpcRoutine(MiniportDeviceContext).
pub extern "win64" fn adapter_dpc(_dpc: *mut u8, fast: u64, _a: u64, _b: u64) {
    let Some(f) = super::fast_of(fast) else { return };
    f.dpcs.fetch_add(1, core::sync::atomic::Ordering::Relaxed);
    if f.dpc_routine != 0 {
        let r: extern "win64" fn(u64) = unsafe { core::mem::transmute(f.dpc_routine) };
        r(f.ctx.load(core::sync::atomic::Ordering::Relaxed));
    }
}

/// DxgkCbNotifyInterrupt(DeviceHandle, DXGKARGCB_NOTIFY_INTERRUPT_DATA*):
/// from the interrupt routine, what the GPU finished (fences, flips,
/// vsync). Counted; acting on it is the scheduler's (W5).
extern "win64" fn notify_interrupt(h: u64, data: *const u8) {
    let Some(f) = super::fast_of(h) else { return };
    f.notifies.fetch_add(1, core::sync::atomic::Ordering::Relaxed);
    if !data.is_null() {
        let kind = unsafe { rd::<u32>(data, 0) };
        f.last_notify.store(kind as u64, core::sync::atomic::Ordering::Relaxed);
        f.notify_types[(kind as usize).min(15)].fetch_add(1, core::sync::atomic::Ordering::Relaxed);
        // DXGK_INTERRUPT_DMA_COMPLETED (1): DmaCompleted.SubmissionFenceId
        // at 8 (the union is 8-aligned).
        if kind == 1 {
            let fence = unsafe { rd::<u32>(data, 8) } as u64;
            f.fence_done.fetch_max(fence, core::sync::atomic::Ordering::AcqRel);
            let node = unsafe { rd::<u32>(data, 0xC) } as usize;
            if node < 16 {
                f.node_fence_done[node].fetch_max(fence, core::sync::atomic::Ordering::AcqRel);
            }
        }
        // DXGK_INTERRUPT_DMA_PAGE_FAULTED (9), offsets checked with MSVC
        // against the WDK: FaultedFenceId 8, PageFaultFlags 0x20,
        // FaultedVirtualAddress 0x28, NodeOrdinal 0x30, EngineOrdinal 0x34,
        // PageTableLevel 0x38, FaultErrorCode 0x3C. Kept for submit.rs to
        // report (this runs at interrupt level).
        if kind == 9 {
            let v = unsafe {
                [
                    rd::<u32>(data, 8) as u64,
                    rd::<u32>(data, 0x20) as u64,
                    rd::<u64>(data, 0x28),
                    rd::<u32>(data, 0x30) as u64 | (rd::<u32>(data, 0x34) as u64) << 32,
                    rd::<u32>(data, 0x38) as u64,
                    rd::<u32>(data, 0x3C) as u64,
                ]
            };
            for (slot, x) in f.last_fault.iter().zip(v) {
                slot.store(x, core::sync::atomic::Ordering::Relaxed);
            }
        }
    }
}

/// DxgkCbQueryServices(DeviceHandle, ServicesType, Interface): the
/// timed-operation service (DxgkServicesTimedOperation, 2), which NVIDIA's
/// StartDevice can't do without. The others answer STATUS_NOT_SUPPORTED.
extern "win64" fn query_services(_h: u64, kind: u32, iface: *mut u8) -> NtStatus {
    const TIMED_OPERATION: u32 = 2;
    if kind != TIMED_OPERATION {
        ntos::refused(format_args!("DxgkCbQueryServices(type {}): no services", kind));
        return STATUS_NOT_SUPPORTED;
    }
    // DXGK_TIMED_OPERATION_INTERFACE (0x38): Size 0, Version 2, Context 8,
    // InterfaceReference 0x10, InterfaceDereference 0x18,
    // TimedOperationStart 0x20, TimedOperationDelay 0x28,
    // TimedOperationWaitForSingleObject 0x30. The caller sets Size and
    // Version.
    if iface.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    let (size, version) = unsafe { (rd::<u16>(iface, 0), rd::<u16>(iface, 2)) };
    if (size as usize) < 0x38 || version != 1 {
        ntos::refused(format_args!("DxgkCbQueryServices(timed operation): size {:#x}, version {}", size, version));
        return STATUS_NOT_SUPPORTED;
    }
    unsafe {
        wr::<u64>(iface, 8, 0);
        wr::<u64>(iface, 0x10, interface_reference as *const () as u64);
        wr::<u64>(iface, 0x18, interface_reference as *const () as u64);
        wr::<u64>(iface, 0x20, timed_start as *const () as u64);
        wr::<u64>(iface, 0x28, timed_delay as *const () as u64);
        wr::<u64>(iface, 0x30, timed_wait as *const () as u64);
    }
    STATUS_SUCCESS
}

extern "win64" fn interface_reference(_context: u64) {}

// DXGK_TIMED_OPERATION (0x28): Size 0, OwnerTag 8, OsHandled 0x10,
// TimeoutTriggered 0x11, Timeout 0x18, StartTick 0x20. Timeout is kept as
// a duration and StartTick as interrupt time, both in 100 ns units.
const TIMED_MAX: i64 = 5 * 10_000_000; // DXGK_TIMED_OPERATION_TIMEOUT_MAX_SECONDS

/// TimedOperationStart(Op, Timeout*, OsHandled): a deadline for what the
/// driver does next (up to 5 seconds; relative, as Windows takes it).
extern "win64" fn timed_start(op: *mut u8, timeout: *const i64, os_handled: u8) -> NtStatus {
    if op.is_null() || timeout.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    let t = unsafe { timeout.read() };
    let dur = t.unsigned_abs().min(TIMED_MAX as u64) as i64;
    unsafe {
        wr::<u16>(op, 0, 0x28);
        wr::<u8>(op, 0x10, os_handled);
        wr::<u8>(op, 0x11, 0);
        wr::<i64>(op, 0x18, dur);
        wr::<u64>(op, 0x20, ke::KeQueryInterruptTime());
    }
    STATUS_SUCCESS
}

/// What is left of an operation's time, in 100 ns units (0 once it ran
/// out, which is then noted in TimeoutTriggered).
fn timed_left(op: *mut u8) -> i64 {
    let (dur, start): (i64, u64) = unsafe { (rd(op, 0x18), rd(op, 0x20)) };
    let left = dur - ke::KeQueryInterruptTime().saturating_sub(start) as i64;
    if left <= 0 {
        unsafe { wr::<u8>(op, 0x11, 1) };
        return 0;
    }
    left
}

/// TimedOperationDelay(Op, WaitMode, Alertable, Interval*): sleep, but no
/// longer than the operation has left.
extern "win64" fn timed_delay(op: *mut u8, mode: u8, alertable: u8, interval: *const i64) -> NtStatus {
    if op.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    let left = timed_left(op);
    if left == 0 {
        return ntos::STATUS_TIMEOUT;
    }
    let want = if interval.is_null() { left } else { unsafe { interval.read() }.unsigned_abs().min(i64::MAX as u64) as i64 };
    let rel = -want.min(left);
    ke::KeDelayExecutionThread(mode, alertable, &rel);
    if timed_left(op) == 0 && want >= left {
        return ntos::STATUS_TIMEOUT;
    }
    STATUS_SUCCESS
}

/// TimedOperationWaitForSingleObject(Op, Object, WaitReason, WaitMode,
/// Alertable, Timeout*): wait, but no longer than the operation has left.
extern "win64" fn timed_wait(op: *mut u8, object: *mut u8, reason: u32, mode: u8, alertable: u8, timeout: *const i64) -> NtStatus {
    if op.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    let left = timed_left(op);
    if left == 0 {
        return ntos::STATUS_TIMEOUT;
    }
    let want = if timeout.is_null() { left } else { unsafe { timeout.read() }.unsigned_abs().min(i64::MAX as u64) as i64 };
    let rel = -want.min(left);
    let st = ke::KeWaitForSingleObject(object, reason, mode, alertable, &rel);
    if st == ntos::STATUS_TIMEOUT {
        timed_left(op);
    }
    st
}

/// DxgkCbReadDeviceSpace(DeviceHandle, DataType, Buffer, Offset, Length,
/// BytesRead*): PCI configuration space (DXGK_WHICHSPACE_CONFIG, 0).
extern "win64" fn read_device_space(h: u64, kind: u32, buf: *mut u8, off: u32, len: u32, done: *mut u32) -> NtStatus {
    device_space(h, kind, buf, off, len, done, false)
}

extern "win64" fn write_device_space(h: u64, kind: u32, buf: *mut u8, off: u32, len: u32, done: *mut u32) -> NtStatus {
    device_space(h, kind, buf, off, len, done, true)
}

fn device_space(h: u64, kind: u32, buf: *mut u8, off: u32, len: u32, done: *mut u32, write: bool) -> NtStatus {
    if kind != 0 {
        ntos::refused(format_args!("DxgkCb{}DeviceSpace(space {}): only PCI config space", if write { "Write" } else { "Read" }, kind));
        return STATUS_NOT_SUPPORTED;
    }
    let Some(pdo) = with_adapter(id_of(h), |a| a.pdo) else { return STATUS_INVALID_PARAMETER };
    let Some(pci) = ntos::pnp::with_device(pdo as *mut u8, |d| d.pci.clone()) else { return STATUS_INVALID_PARAMETER };
    let a = pci.address();
    let n = len.min(256u32.saturating_sub(off));
    for i in 0..n {
        let at = (off + i) as u8;
        unsafe {
            if write {
                a.write_u8(at, buf.add(i as usize).read());
            } else {
                buf.add(i as usize).write(a.read_u8(at));
            }
        }
    }
    if !done.is_null() {
        unsafe { done.write(n) };
    }
    STATUS_SUCCESS
}

/// DxgkCbSynchronizeExecution(DeviceHandle, SynchronizeRoutine, Context,
/// MessageNumber, ReturnValue*): the routine with the device's interrupt
/// held off. Display-only drivers have no interrupt connected through
/// dxgkrnl, so this runs it at the highest driver IRQL.
extern "win64" fn synchronize_execution(h: u64, routine: u64, context: u64, _message: u32, ret: *mut u8) -> NtStatus {
    if routine == 0 {
        return STATUS_INVALID_PARAMETER;
    }
    // A full WDDM adapter's interrupt is connected: under its lock.
    let kint = super::fast_of(h).map(|f| f.kint.load(core::sync::atomic::Ordering::Acquire)).unwrap_or(0);
    if kint != 0 {
        let r = ntos::intr::KeSynchronizeExecution(kint as *mut ntos::intr::Kint, routine, context);
        if !ret.is_null() {
            unsafe { ret.write(r) };
        }
        return STATUS_SUCCESS;
    }
    let old = ke::KfRaiseIrql(0x8);
    let f: extern "win64" fn(u64) -> u8 = unsafe { core::mem::transmute(routine) };
    let r = x86_64::instructions::interrupts::without_interrupts(|| f(context));
    ke::KeLowerIrql(old);
    if !ret.is_null() {
        unsafe { ret.write(r) };
    }
    STATUS_SUCCESS
}

extern "win64" fn is_device_present(_h: u64, _params: *const u8, present: *mut u8) -> NtStatus {
    if !present.is_null() {
        unsafe { present.write(0) };
    }
    STATUS_SUCCESS
}

extern "win64" fn notify_dpc(_h: u64) {}

extern "win64" fn log_etw_event(_guid: *const u8, _kind: u8, _size: u16, _data: *const u8) {}

/// DxgkCbExcludeAdapterAccess(DeviceHandle, Attributes, Callback, Context):
/// nothing else touches the adapter here, so the callback just runs.
extern "win64" fn exclude_adapter_access(_h: u64, _attrs: u32, callback: u64, context: u64) -> NtStatus {
    if callback == 0 {
        return STATUS_INVALID_PARAMETER;
    }
    let f: extern "win64" fn(u64) = unsafe { core::mem::transmute(callback) };
    f(context);
    STATUS_SUCCESS
}

/// Power components (runtime power, W7): accepted.
extern "win64" fn power_component(_h: u64, _component: u32) -> NtStatus {
    STATUS_SUCCESS
}

// DXGK_DISPLAY_INFORMATION (0x20): Width 0, Height 4, Pitch 8, ColorFormat
// 0xC, PhysicAddress 0x10, TargetId 0x18, AcpiId 0x1C.

pub fn display_from(b: &[u8]) -> Display {
    let u = |o: usize| u32::from_le_bytes(b[o..o + 4].try_into().unwrap());
    Display { width: u(0), height: u(4), pitch: u(8), format: u(0xC), phys: u64::from_le_bytes(b[0x10..0x18].try_into().unwrap()), target: u(0x18) }
}

/// DxgkCbAcquirePostDisplayOwnership(DeviceHandle, DisplayInfo*): the mode
/// and framebuffer VEILOS shows on this adapter, if it is the POST adapter
/// (the firmware's, or one VEILOS's own display driver set up). Width 0
/// when it isn't, as Windows answers.
extern "win64" fn acquire_post_display_ownership(h: u64, info: *mut u8) -> NtStatus {
    let id = id_of(h);
    if info.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    unsafe { core::ptr::write_bytes(info, 0, 0x20) };
    let Some(ranges) = with_adapter(id, |a| a.memory.clone()) else { return STATUS_UNSUCCESSFUL };
    let Some(fb) = crate::gfx::graphics::head_framebuffer(&ranges) else {
        crate::serial_println!("[DXGK] adapter {}: not the POST adapter (no VEILOS head on its memory)", id);
        return STATUS_SUCCESS;
    };
    let d = Display {
        width: fb.width as u32,
        height: fb.height as u32,
        pitch: (fb.stride * 4) as u32,
        format: super::D3DDDIFMT_X8R8G8B8,
        phys: fb.base_addr,
        target: 0,
    };
    unsafe {
        wr::<u32>(info, 0, d.width);
        wr::<u32>(info, 4, d.height);
        wr::<u32>(info, 8, d.pitch);
        wr::<u32>(info, 0xC, d.format);
        wr::<u64>(info, 0x10, d.phys);
    }
    let display_only = with_adapter(id, |a| {
        a.post = Some(d);
        a.display_only
    })
    .unwrap_or(true);
    crate::serial_println!("[DXGK] adapter {}: POST display {}x{} pitch {} at {:#x} handed to the driver", id, d.width, d.height, d.pitch, d.phys);
    // The framebuffer is the driver's from here, as on Windows: a full
    // WDDM driver rebuilds the BAR1 mappings it sits behind, and the
    // desktop's writes there then fault the GPU (NVIDIA's GTX 745 on the PC
    // faulted on every frame: a host write to BAR1 offset 0, read-only now,
    // and its driver took each fault for a hung channel). The desktop draws
    // into a copy from now on. (A display-only driver presents that copy
    // only once it's started, so its head is taken then, as before.)
    if !display_only {
        super::take_head(id);
    }
    STATUS_SUCCESS
}
