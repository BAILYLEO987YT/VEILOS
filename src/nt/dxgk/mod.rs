// =============================================================================
// VEILOS: dxgkrnl, the display port driver (WDDM_DESIGN.md, stage W3)
// =============================================================================
//
// What Windows display drivers register with and are driven by. A driver
// links displib.lib from the WDK, whose DxgkInitialize /
// DxgkInitializeDisplayOnlyDriver load the "DXGKrnl" service (built in
// here), open \Device\DxgKrnl and ask it, with internal IOCTL 0x230047 (full
// WDDM; 0x23003F before Windows 8) or 0x230043 (display-only), for the
// address of dxgkrnl's own initialize routine, which they call with the
// driver's table of DxgkDdi* functions (`dpi_initialize*`).
//
// From then on dxgkrnl owns the driver's PnP: its AddDevice makes the
// adapter's device object and calls DxgkDdiAddDevice; START_DEVICE calls
// DxgkDdiStartDevice with the DXGKRNL_INTERFACE of DxgkCb* callbacks
// (cb.rs), then brings the display up (`bring_up`): child devices and their
// status, the monitor's EDID and modes, a VidPN built and committed through
// the VidPN objects (vidpn.rs), and the source made visible. The desktop
// then presents through DxgkDdiPresentDisplayOnly (`present`).
//
// Everything is per adapter (`Adapter`): several display drivers, of one
// make or several, can each run their own adapters (WDDM_DESIGN.md, Several
// GPUs). Only the POST adapter, the one whose framebuffer VEILOS draws on at
// boot, is handed over (DxgkCbAcquirePostDisplayOwnership).
//
// W3 covers display-only drivers (KMDDOD_INITIALIZATION_DATA). A full WDDM
// driver's table (DRIVER_INITIALIZATION_DATA) is accepted and its adapter
// started, but rendering (VidMm, VidSch) is W5.

pub mod allocation;
pub mod cb;
pub mod ctxalloc;
pub mod device;
pub mod gpu;
pub mod gpummu;
pub mod gpuva;
pub mod kmt;
pub mod pmo;
pub mod vidmm;
pub mod vidpn;
pub mod vram;
pub mod procmmu;
pub mod submit;

use alloc::{boxed::Box, format, string::String, vec, vec::Vec};
use core::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use spin::Mutex;

use crate::nt::ntos::{self, io, ke, pool, NtStatus, STATUS_INVALID_PARAMETER, STATUS_NO_MEMORY, STATUS_SUCCESS};

pub const STATUS_NOT_SUPPORTED: NtStatus = 0xC000_00BBu32 as i32;
pub const STATUS_UNSUCCESSFUL: NtStatus = 0xC000_0001u32 as i32;
pub const STATUS_MONITOR_NO_DESCRIPTOR: NtStatus = 0xC01D_0001u32 as i32;

// Internal IOCTLs displib sends to \Device\DxgKrnl.
const IOCTL_VIDEO_DDI_FUNC_REGISTER: u32 = 0x23_003F;
const IOCTL_VIDEO_DDI_FUNC_REGISTER_WIN8: u32 = 0x23_0047;
const IOCTL_VIDEO_KMDOD_DDI_REGISTER: u32 = 0x23_0043;
const IOCTL_VIDEO_DDI_UNINITIALIZE: u32 = 0x23_004F;

// The driver's table of DxgkDdi* entries: KMDDOD_INITIALIZATION_DATA for a
// display-only driver, DRIVER_INITIALIZATION_DATA for a full WDDM one
// (both checked in k1's layout.c). They share their first entries (to
// QueryAdapterInfo at 0x88) and then differ, so each entry has an offset
// in each (0: not in that kind of table).
#[derive(Clone, Copy)]
pub struct Ddi(pub usize, pub usize);

pub const DDI_VERSION: usize = 0x00;
pub const DDI_ADD_DEVICE: Ddi = Ddi(0x08, 0x08);
pub const DDI_START_DEVICE: Ddi = Ddi(0x10, 0x10);
pub const DDI_STOP_DEVICE: Ddi = Ddi(0x18, 0x18);
pub const DDI_REMOVE_DEVICE: Ddi = Ddi(0x20, 0x20);
pub const DDI_INTERRUPT_ROUTINE: Ddi = Ddi(0x30, 0x30);
pub const DDI_DPC_ROUTINE: Ddi = Ddi(0x38, 0x38);
pub const DDI_QUERY_CHILD_RELATIONS: Ddi = Ddi(0x40, 0x40);
pub const DDI_QUERY_CHILD_STATUS: Ddi = Ddi(0x48, 0x48);
pub const DDI_QUERY_DEVICE_DESCRIPTOR: Ddi = Ddi(0x50, 0x50);
pub const DDI_SET_POWER_STATE: Ddi = Ddi(0x58, 0x58);
pub const DDI_UNLOAD: usize = 0x70;
pub const DDI_QUERY_ADAPTER_INFO: Ddi = Ddi(0x88, 0x88);
pub const DDI_CREATE_ALLOCATION: Ddi = Ddi(0, 0x98);
pub const DDI_DESTROY_ALLOCATION: Ddi = Ddi(0, 0xA0);
pub const DDI_GET_STANDARD_ALLOCATION_DRIVER_DATA: Ddi = Ddi(0, 0xB0);
pub const DDI_IS_SUPPORTED_VIDPN: Ddi = Ddi(0xB8, 0x128);
pub const DDI_ENUM_VIDPN_COFUNC_MODALITY: Ddi = Ddi(0xC8, 0x138);
pub const DDI_SET_VIDPN_SOURCE_ADDRESS: Ddi = Ddi(0, 0x140);
pub const DDI_SET_VIDPN_SOURCE_VISIBILITY: Ddi = Ddi(0xD0, 0x148);
pub const DDI_COMMIT_VIDPN: Ddi = Ddi(0xD8, 0x150);
pub const DDI_RECOMMEND_MONITOR_MODES: Ddi = Ddi(0xE8, 0x160);
pub const DDI_CONTROL_INTERRUPT: Ddi = Ddi(0, 0x180);
pub const DDI_PRESENT_DISPLAY_ONLY: Ddi = Ddi(0x100, 0);
pub const DDI_STOP_AND_RELEASE_POST: Ddi = Ddi(0x108, 0x258);
pub const DDI_SET_TIMINGS_FROM_VIDPN: Ddi = Ddi(0, 0x3B8);
pub const KMDDOD_SIZE: usize = 0x150;
/// How much of a full WDDM driver's table is kept: all of
/// DRIVER_INITIALIZATION_DATA as the WDK 10.0.26100 headers define it
/// (drivers built against older headers have shorter tables; the
/// entries past theirs are what follows in their image, never called,
/// since VEILOS only calls entries a driver of its DDI version has).
const FULL_INIT_KEEP: usize = 0x608;

/// The most outputs shown at once: gpummu's address space has room for
/// two, and so many has the GTX 745's driver sources.
pub const MAX_OUTPUTS: usize = 2;

/// A display adapter a Windows display driver runs.
pub struct Adapter {
    pub id: usize,
    pub display_only: bool,
    /// The driver's DxgkDdi* table (a copy).
    pub ddi: Vec<u8>,
    pub driver_object: usize,
    pub pdo: usize,
    /// dxgkrnl's device object for the adapter, attached above the PDO.
    pub fdo: usize,
    pub lower: usize,
    /// The driver's MiniportDeviceContext.
    pub ctx: u64,
    /// The DXGKRNL_INTERFACE given to DxgkDdiStartDevice (pool).
    pub interface: usize,
    pub sources: u32,
    pub children: Vec<Child>,
    /// The POST display, if the driver acquired it: what VEILOS showed.
    pub post: Option<Display>,
    /// The committed mode of each source shown, and the head of the first
    /// (the POST display's; the others are heads of the driver's own).
    pub modes: Vec<Display>,
    pub head: Option<usize>,
    /// Memory ranges of the device (from its resources): which head is its.
    pub memory: Vec<(u64, u64)>,
    pub presents: u64,
    pub started: bool,
    pub log: Vec<String>,
    /// Its interrupt-time record (`Fast`), the DxgkCb DeviceHandle.
    pub fast: usize,
    /// From DxgkDdiQueryAdapterInfo (full WDDM): DXGK_DRIVERCAPS.WDDMVersion
    /// and the memory segments the driver describes.
    pub wddm_version: u32,
    /// DXGK_DRIVERCAPS.MemoryManagementCaps.PagingNode.
    pub paging_node: u32,
    pub segments: Vec<Segment>,
    /// QUERYSEGMENT's paging buffers: their segment (0: system memory),
    /// size and private data's size.
    pub paging: (u32, u32, u32),
    /// Full WDDM: the primary surface each source scans out, where it was
    /// put.
    pub primaries: Vec<vidmm::Placed>,
    /// dxgkrnl's system device and context on the driver (full WDDM).
    pub system: Option<device::System>,
}

/// A memory segment (DXGK_SEGMENTDESCRIPTOR*): GPU base address, the CPU
/// physical address it is reached at (0: not CPU-visible), size, flags.
#[derive(Clone, Copy, Debug)]
pub struct Segment {
    pub base: u64,
    pub cpu: u64,
    pub size: u64,
    pub flags: u32,
    /// Its CPU host aperture (WDDM 2: video memory the CPU reaches through
    /// pages the driver maps on request): CPU address and 4 KiB pages.
    pub aperture: (u64, u32),
}

unsafe impl Send for Adapter {}

#[derive(Clone, Copy, Debug)]
pub struct Child {
    pub uid: u32,
    pub kind: u32,
    pub connected: bool,
}

/// A display mode as DXGK_DISPLAY_INFORMATION describes one.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Display {
    pub width: u32,
    pub height: u32,
    /// Bytes per row.
    pub pitch: u32,
    /// D3DDDIFORMAT (22: X8R8G8B8).
    pub format: u32,
    pub phys: u64,
    pub target: u32,
}

pub const D3DDDIFMT_A8R8G8B8: u32 = 21;
pub const D3DDDIFMT_X8R8G8B8: u32 = 22;

/// What interrupt-time code needs of an adapter, reachable without the
/// ADAPTERS lock (an interrupt or DPC can arrive while that lock is held
/// on the same CPU). The DeviceHandle in DXGKRNL_INTERFACE points at it.
/// Never freed: one small record per adapter ever added.
pub struct Fast {
    pub id: usize,
    /// The driver's MiniportDeviceContext.
    pub ctx: AtomicU64,
    /// DxgkDdiInterruptRoutine and DxgkDdiDpcRoutine.
    pub isr: u64,
    pub dpc_routine: u64,
    /// The KDPC DxgkCbQueueDpc queues (pool).
    pub dpc: AtomicU64,
    /// The connected interrupt (Kint), 0 if none.
    pub kint: AtomicU64,
    pub interrupts: AtomicU64,
    /// Interrupts the driver's routine said were its own.
    pub claimed: AtomicU64,
    pub dpcs: AtomicU64,
    /// DxgkCbNotifyInterrupt calls, and the last DXGK_INTERRUPT_TYPE.
    pub notifies: AtomicU64,
    /// DxgkCbNotifyInterrupt calls by DXGK_INTERRUPT_TYPE (0-15).
    pub notify_types: [AtomicU64; 16],
    pub last_notify: AtomicU64,
    /// The last DMA buffer's fence the driver reported done
    /// (DXGK_INTERRUPT_DMA_COMPLETED).
    pub fence_done: AtomicU64,
    /// The same per node (DmaCompleted.NodeOrdinal): fences count per node.
    pub node_fence_done: [AtomicU64; 16],
    /// The last DMA_PAGE_FAULTED notification: fence, flags, faulting GPU
    /// address, node | engine << 32, page table level, error code.
    pub last_fault: [AtomicU64; 6],
    /// While tracing: the calls into VEILOS the driver's interrupt routine
    /// made the last time (import numbers, calltrace), and the IRQL it ran at.
    pub isr_calls: [AtomicU64; ISR_CALLS],
    pub isr_calls_n: AtomicU64,
    pub isr_irql: AtomicU64,
    /// While tracing an NVIDIA adapter: BAR0's first page and its display
    /// page (0x610000) mapped, and the distinct interrupt states its
    /// routine was called in (see `isr`).
    pub nv_pmc: AtomicU64,
    pub nv_disp: AtomicU64,
    pub nv_seen: [AtomicU64; NV_SEEN * 3],
    pub nv_seen_n: AtomicU64,
    /// For each distinct state, the first time: what the driver's routine
    /// called (import numbers, as `isr_calls`), and how many plus its
    /// answer (n | claimed << 32).
    pub nv_calls: Box<[AtomicU64]>,
    pub nv_calls_n: [AtomicU64; NV_SEEN],
}

/// Distinct interrupt states kept per adapter: (PMC 0x100 << 32 | display
/// 0x610088), (display 0x6100ac before << 32 | after the driver's
/// routine), and how many times.
pub const NV_SEEN: usize = 24;

pub const ISR_CALLS: usize = 256;

pub fn fast_of(h: u64) -> Option<&'static Fast> {
    if h == 0 {
        None
    } else {
        Some(unsafe { &*(h as *const Fast) })
    }
}

pub static ADAPTERS: Mutex<Vec<Adapter>> = Mutex::new(Vec::new());
/// Drivers registered with dxgkrnl: (DRIVER_OBJECT, display-only, table).
static DRIVERS: Mutex<Vec<(usize, bool, Vec<u8>)>> = Mutex::new(Vec::new());
static DXGK_DEVICE: Mutex<usize> = Mutex::new(0);

pub(crate) unsafe fn rd<T: Copy>(p: *const u8, off: usize) -> T {
    unsafe { (p.add(off) as *const T).read_unaligned() }
}
pub(crate) unsafe fn wr<T>(p: *mut u8, off: usize, v: T) {
    unsafe { (p.add(off) as *mut T).write_unaligned(v) }
}

/// Run `f` on adapter `id`.
pub fn with_adapter<R>(id: usize, f: impl FnOnce(&mut Adapter) -> R) -> Option<R> {
    ADAPTERS.lock().iter_mut().find(|a| a.id == id).map(f)
}

/// A DxgkDdi entry of adapter `id`'s driver (0 if it has none), with the
/// driver's MiniportDeviceContext.
pub fn ddi(id: usize, which: Ddi) -> (u64, u64) {
    with_adapter(id, |a| {
        let off = if a.display_only { which.0 } else { which.1 };
        let f = if off != 0 && off + 8 <= a.ddi.len() { u64::from_le_bytes(a.ddi[off..off + 8].try_into().unwrap()) } else { 0 };
        (f, a.ctx)
    })
    .unwrap_or((0, 0))
}

pub(crate) fn note(id: usize, s: String) {
    crate::serial_println!("[DXGK] adapter {}: {}", id, s);
    with_adapter(id, |a| a.log.push(s));
}

// -----| \Device\DxgKrnl |-----

/// Make \Device\DxgKrnl (at boot, after ntos::init).
pub fn init() {
    // dxgkrnl's settings key, which display drivers read (NVIDIA's
    // DriverEntry opens it).
    let _ = crate::nt::registry::kernel_key(r"HKLM\SYSTEM\CurrentControlSet\Control\GraphicsDrivers", true);
    let drv = pool::alloc_tracked(io::DRV_SIZE);
    let ext = pool::alloc_tracked(0x80);
    if drv.is_null() || ext.is_null() {
        return;
    }
    unsafe {
        wr::<u16>(drv, 0, 4);
        wr::<u16>(drv, 2, io::DRV_SIZE as u16);
        wr(drv, io::DRV_EXTENSION, ext);
        wr(ext, 0, drv);
        for k in 0..=io::IRP_MJ_MAXIMUM_FUNCTION {
            wr::<u64>(drv, io::DRV_MAJOR_FUNCTION + 8 * k, dxgk_dispatch as *const () as u64);
        }
    }
    let name = ntos::image::pool_unicode("\\Device\\DxgKrnl");
    let mut dev: *mut u8 = core::ptr::null_mut();
    if io::IoCreateDevice(drv, 0, name, 0x23 /* FILE_DEVICE_VIDEO */, 0, 0, &mut dev) >= 0 {
        unsafe { wr::<u32>(dev, io::DEV_FLAGS, rd::<u32>(dev, io::DEV_FLAGS) & !io::DO_DEVICE_INITIALIZING) };
        *DXGK_DEVICE.lock() = dev as usize;
    }
}

fn complete(irp: *mut u8, status: NtStatus, info: u64) -> NtStatus {
    unsafe {
        wr(irp, io::IRP_STATUS, status);
        wr(irp, io::IRP_INFORMATION, info);
    }
    io::IofCompleteRequest(irp, 0);
    status
}

/// \Device\DxgKrnl's requests: opens, and the registration IOCTLs.
extern "win64" fn dxgk_dispatch(_dev: *mut u8, irp: *mut u8) -> NtStatus {
    let sl: *mut u8 = unsafe { rd(irp, io::IRP_CURRENT_STACK) };
    let major: u8 = unsafe { rd(sl, 0) };
    match major {
        io::IRP_MJ_CREATE | io::IRP_MJ_CLOSE | io::IRP_MJ_CLEANUP => complete(irp, STATUS_SUCCESS, 0),
        io::IRP_MJ_INTERNAL_DEVICE_CONTROL => {
            let code: u32 = unsafe { rd(sl, io::SL_IOCTL_CODE) };
            let out_len: u32 = unsafe { rd(sl, io::SL_OUTPUT_LENGTH) };
            let out: *mut u64 = unsafe { rd(irp, io::IRP_USER_BUFFER) };
            let f: u64 = match code {
                IOCTL_VIDEO_DDI_FUNC_REGISTER | IOCTL_VIDEO_DDI_FUNC_REGISTER_WIN8 => dpi_initialize as *const () as u64,
                IOCTL_VIDEO_KMDOD_DDI_REGISTER => dpi_initialize_display_only as *const () as u64,
                IOCTL_VIDEO_DDI_UNINITIALIZE => return complete(irp, STATUS_SUCCESS, 0),
                _ => return complete(irp, ntos::STATUS_INVALID_DEVICE_REQUEST, 0),
            };
            if out.is_null() || out_len < 8 {
                return complete(irp, STATUS_INVALID_PARAMETER, 0);
            }
            unsafe { out.write_unaligned(f) };
            complete(irp, STATUS_SUCCESS, 8)
        }
        _ => complete(irp, ntos::STATUS_INVALID_DEVICE_REQUEST, 0),
    }
}

/// Whether `drv` registered with dxgkrnl (pnp.rs: such a driver may take a
/// display adapter from VEILOS).
pub fn is_display_driver(drv: *mut u8) -> bool {
    DRIVERS.lock().iter().any(|d| d.0 == drv as usize)
}

/// dxgkrnl's initialize routine for full WDDM drivers:
/// (DriverObject, RegistryPath, DRIVER_INITIALIZATION_DATA*).
extern "win64" fn dpi_initialize(drv: *mut u8, _reg: *const u8, init: *const u8) -> NtStatus {
    register(drv, init, false)
}

/// ... and for display-only drivers: (DriverObject, RegistryPath,
/// KMDDOD_INITIALIZATION_DATA*).
extern "win64" fn dpi_initialize_display_only(drv: *mut u8, _reg: *const u8, init: *const u8) -> NtStatus {
    register(drv, init, true)
}

fn register(drv: *mut u8, init: *const u8, display_only: bool) -> NtStatus {
    if drv.is_null() || init.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    let len = if display_only { KMDDOD_SIZE } else { FULL_INIT_KEEP };
    let table = unsafe { core::slice::from_raw_parts(init, len) }.to_vec();
    let version = u32::from_le_bytes(table[0..4].try_into().unwrap());
    crate::serial_println!(
        "[DXGK] {} registered: {}, DDI version {:#x}",
        ntos::image::name_of(drv).unwrap_or_default(),
        if display_only { "display-only" } else { "full WDDM" },
        version
    );
    DRIVERS.lock().push((drv as usize, display_only, table));
    // dxgkrnl takes the driver's PnP: its AddDevice, its dispatch routines
    // and its unload.
    unsafe {
        let ext: *mut u8 = rd(drv, io::DRV_EXTENSION);
        wr::<u64>(ext, 8, dpi_add_device as *const () as u64);
        for k in 0..=io::IRP_MJ_MAXIMUM_FUNCTION {
            wr::<u64>(drv, io::DRV_MAJOR_FUNCTION + 8 * k, dpi_dispatch as *const () as u64);
        }
        wr::<u64>(drv, io::DRV_UNLOAD, dpi_unload as *const () as u64);
    }
    STATUS_SUCCESS
}

/// AddDevice for a display driver: dxgkrnl's device object for the adapter,
/// attached above the PDO, then DxgkDdiAddDevice(PDO, &MiniportDeviceContext).
extern "win64" fn dpi_add_device(drv: *mut u8, pdo: *mut u8) -> NtStatus {
    let Some((display_only, table)) = DRIVERS.lock().iter().find(|d| d.0 == drv as usize).map(|d| (d.1, d.2.clone())) else {
        return STATUS_INVALID_PARAMETER;
    };
    let id = {
        static NEXT: Mutex<usize> = Mutex::new(0);
        let mut n = NEXT.lock();
        *n += 1;
        *n
    };
    let name = ntos::image::pool_unicode(&format!("\\Device\\Video{}", id - 1));
    let mut fdo: *mut u8 = core::ptr::null_mut();
    let st = io::IoCreateDevice(drv, 0, name, 0x23, 0, 0, &mut fdo);
    if st < 0 {
        return st;
    }
    let lower = io::IoAttachDeviceToDeviceStack(fdo, pdo);
    ADAPTERS.lock().push(Adapter {
        id,
        display_only,
        ddi: table,
        driver_object: drv as usize,
        pdo: pdo as usize,
        fdo: fdo as usize,
        lower: lower as usize,
        ctx: 0,
        interface: 0,
        sources: 0,
        children: Vec::new(),
        post: None,
        modes: Vec::new(),
        head: None,
        memory: Vec::new(),
        presents: 0,
        started: false,
        log: Vec::new(),
        fast: 0,
        wddm_version: 0,
        paging_node: 0,
        segments: Vec::new(),
        paging: (0, 0, 0),
        primaries: Vec::new(),
        system: None,
    });
    let (add, _) = ddi(id, DDI_ADD_DEVICE);
    let mut ctx: u64 = 0;
    let st = if add == 0 {
        STATUS_INVALID_PARAMETER
    } else {
        let f: extern "win64" fn(*mut u8, *mut u64) -> NtStatus = unsafe { core::mem::transmute(add) };
        f(pdo, &mut ctx)
    };
    ke::set_irql(0);
    if st < 0 {
        ntos::calltrace::dump(&format!("adapter {}: DxgkDdiAddDevice failed ({:#010x})", id, st as u32), 4096);
        ADAPTERS.lock().retain(|a| a.id != id);
        io::IoDetachDevice(lower);
        io::IoDeleteDevice(fdo);
        return st;
    }
    let (isr, _) = ddi(id, DDI_INTERRUPT_ROUTINE);
    let (dpc_routine, _) = ddi(id, DDI_DPC_ROUTINE);
    let fast = Box::leak(Box::new(Fast {
        id,
        ctx: AtomicU64::new(ctx),
        isr,
        dpc_routine,
        dpc: AtomicU64::new(0),
        kint: AtomicU64::new(0),
        interrupts: AtomicU64::new(0),
        claimed: AtomicU64::new(0),
        dpcs: AtomicU64::new(0),
        notifies: AtomicU64::new(0),
        notify_types: [const { AtomicU64::new(0) }; 16],
        last_notify: AtomicU64::new(0),
        fence_done: AtomicU64::new(0),
        node_fence_done: [const { AtomicU64::new(0) }; 16],
        last_fault: [const { AtomicU64::new(0) }; 6],
        isr_calls: [const { AtomicU64::new(0) }; ISR_CALLS],
        isr_calls_n: AtomicU64::new(0),
        isr_irql: AtomicU64::new(0),
        nv_pmc: AtomicU64::new(0),
        nv_disp: AtomicU64::new(0),
        nv_seen: [const { AtomicU64::new(0) }; NV_SEEN * 3],
        nv_seen_n: AtomicU64::new(0),
        nv_calls: (0..NV_SEEN * ISR_CALLS).map(|_| AtomicU64::new(0)).collect(),
        nv_calls_n: [const { AtomicU64::new(0) }; NV_SEEN],
    }));
    let dpc = pool::alloc_tracked(0x40);
    if !dpc.is_null() {
        ntos::dpc::KeInitializeDpc(dpc, cb::adapter_dpc as *const () as u64, fast as *const Fast as u64);
        fast.dpc.store(dpc as u64, Ordering::Release);
    }
    with_adapter(id, |a| {
        a.ctx = ctx;
        a.fast = fast as *const Fast as usize;
    });
    unsafe { wr::<u32>(fdo, io::DEV_FLAGS, rd::<u32>(fdo, io::DEV_FLAGS) & !io::DO_DEVICE_INITIALIZING) };
    note(id, format!("DxgkDdiAddDevice -> context {:#x}", ctx));
    STATUS_SUCCESS
}

fn adapter_of_fdo(fdo: *mut u8) -> Option<usize> {
    ADAPTERS.lock().iter().find(|a| a.fdo == fdo as usize).map(|a| a.id)
}

/// Pass the request to the PDO below unchanged.
fn pass_down(lower: usize, irp: *mut u8) -> NtStatus {
    unsafe {
        // IoSkipCurrentIrpStackLocation.
        wr::<i8>(irp, io::IRP_CURRENT_LOCATION, rd::<i8>(irp, io::IRP_CURRENT_LOCATION) + 1);
        wr(irp, io::IRP_CURRENT_STACK, rd::<*mut u8>(irp, io::IRP_CURRENT_STACK).add(io::STACK_SIZE));
    }
    io::IofCallDriver(lower as *mut u8, irp)
}

/// The display driver's requests, as dxgkrnl handles them.
extern "win64" fn dpi_dispatch(dev: *mut u8, irp: *mut u8) -> NtStatus {
    let Some(id) = adapter_of_fdo(dev) else {
        // A device the driver made itself (none expected): fail it.
        return complete(irp, ntos::STATUS_INVALID_DEVICE_REQUEST, 0);
    };
    let lower = with_adapter(id, |a| a.lower).unwrap_or(0);
    let sl: *mut u8 = unsafe { rd(irp, io::IRP_CURRENT_STACK) };
    let (major, minor): (u8, u8) = unsafe { (rd(sl, 0), rd(sl, 1)) };
    match major {
        io::IRP_MJ_CREATE | io::IRP_MJ_CLOSE | io::IRP_MJ_CLEANUP => complete(irp, STATUS_SUCCESS, 0),
        ntos::pnp::IRP_MJ_PNP => match minor {
            ntos::pnp::IRP_MN_START_DEVICE => {
                io::IoForwardIrpSynchronously(lower as *mut u8, irp);
                let mut st: NtStatus = unsafe { rd(irp, io::IRP_STATUS) };
                if st >= 0 {
                    let translated: *mut u8 = unsafe { rd(sl, io::SL_PARAMETERS + 8) };
                    st = start(id, translated);
                }
                complete(irp, st, 0)
            }
            ntos::pnp::IRP_MN_REMOVE_DEVICE => {
                stop(id);
                unsafe { wr(irp, io::IRP_STATUS, STATUS_SUCCESS) };
                let st = pass_down(lower, irp);
                remove(id);
                st
            }
            ntos::pnp::IRP_MN_SURPRISE_REMOVAL | ntos::pnp::IRP_MN_STOP_DEVICE | ntos::pnp::IRP_MN_QUERY_REMOVE_DEVICE | 0x03 | 0x05 | 0x06 => {
                unsafe { wr(irp, io::IRP_STATUS, STATUS_SUCCESS) };
                pass_down(lower, irp)
            }
            _ => pass_down(lower, irp),
        },
        ntos::pnp::IRP_MJ_POWER | ntos::pnp::IRP_MJ_SYSTEM_CONTROL => pass_down(lower, irp),
        _ => complete(irp, ntos::STATUS_INVALID_DEVICE_REQUEST, 0),
    }
}

/// The driver unloads: DxgkDdiUnload, then forget its registration.
extern "win64" fn dpi_unload(drv: *mut u8) {
    let table = DRIVERS.lock().iter().find(|d| d.0 == drv as usize).map(|d| d.2.clone());
    if let Some(t) = table {
        let f = u64::from_le_bytes(t[DDI_UNLOAD..DDI_UNLOAD + 8].try_into().unwrap());
        if f != 0 {
            let f: extern "win64" fn() = unsafe { core::mem::transmute(f) };
            f();
            ke::set_irql(0);
        }
    }
    DRIVERS.lock().retain(|d| d.0 != drv as usize);
    crate::serial_println!("[DXGK] {} unloaded", ntos::image::name_of(drv).unwrap_or_default());
}

// -----| starting an adapter |-----

/// DXGK_START_INFO: RequiredDmaQueueEntry 0, AdapterGuid 4, AdapterLuid 0x14.
const START_INFO_SIZE: usize = 0x1C;

fn start(id: usize, translated: *mut u8) -> NtStatus {
    // The device's memory ranges, to find the head it shows.
    let memory = memory_ranges(translated);
    with_adapter(id, |a| a.memory = memory);
    let interface = cb::make_interface(id);
    if interface.is_null() {
        return STATUS_NO_MEMORY;
    }
    with_adapter(id, |a| a.interface = interface as usize);
    let mut info = [0u8; START_INFO_SIZE];
    unsafe {
        // An adapter GUID and LUID of its own.
        let mut g = [0u8; 16];
        crate::security::entropy::fill(&mut g);
        core::ptr::copy_nonoverlapping(g.as_ptr(), info.as_mut_ptr().add(4), 16);
        wr::<u32>(info.as_mut_ptr(), 0x14, 0x1000 + id as u32);
    }
    // A full WDDM driver's interrupt is dxgkrnl's to connect, before the
    // driver starts (it enables the GPU's interrupts in StartDevice).
    let display_only = with_adapter(id, |a| a.display_only).unwrap_or(true);
    if !display_only {
        connect_interrupt(id);
    }
    ntos::calltrace::clear();
    let (f, ctx) = ddi(id, DDI_START_DEVICE);
    let (mut sources, mut children) = (0u32, 0u32);
    let f: extern "win64" fn(u64, *mut u8, *mut u8, *mut u32, *mut u32) -> NtStatus = unsafe { core::mem::transmute(f) };
    let st = f(ctx, info.as_mut_ptr(), interface, &mut sources, &mut children);
    ke::set_irql(0);
    note(id, format!("DxgkDdiStartDevice -> {:#010x}: {} source(s), {} child(ren)", st as u32, sources, children));
    if st < 0 {
        ntos::calltrace::dump(&format!("adapter {}: DxgkDdiStartDevice failed ({:#010x})", id, st as u32), 4096);
        disconnect_interrupt(id);
        return st;
    }
    with_adapter(id, |a| {
        a.sources = sources;
        a.started = true;
    });
    if !display_only {
        adapter_info(id);
    }
    bring_up(id, children);
    STATUS_SUCCESS
}

// -----| a full WDDM adapter's interrupt |-----

fn connect_interrupt(id: usize) {
    let Some((pdo, fast)) = with_adapter(id, |a| (a.pdo, a.fast)) else { return };
    let Some(f) = fast_of(fast as u64) else { return };
    if f.isr == 0 {
        note(id, String::from("the driver has no DxgkDdiInterruptRoutine"));
        return;
    }
    // NVIDIA, while tracing: map the registers the interrupt states are
    // read from (here, not at DIRQL).
    if ntos::tracing() {
        let bar0 = with_adapter(id, |a| a.memory.first().map(|m| m.0)).flatten();
        let nvidia = ntos::pnp::with_device(pdo as *mut u8, |d| d.pci.vendor_id == 0x10DE).unwrap_or(false);
        if let (Some(bar0), true) = (bar0, nvidia) {
            f.nv_pmc.store(ntos::mm::MmMapIoSpace(bar0, 0x1000, 0), Ordering::Release);
            f.nv_disp.store(ntos::mm::MmMapIoSpace(bar0 + 0x610000, 0x1000, 0), Ordering::Release);
        }
    }
    match ntos::intr::connect_device(pdo as u64, isr_message as *const () as u64, isr_line as *const () as u64, fast as u64) {
        Ok((k, msg)) => {
            f.kint.store(k as u64, Ordering::Release);
            note(id, format!("interrupt connected to DxgkDdiInterruptRoutine ({})", if msg { "message-signaled" } else { "line-based" }));
        }
        Err(st) => note(id, format!("no interrupt for the adapter ({:#010x})", st as u32)),
    }
}

fn disconnect_interrupt(id: usize) {
    let Some(fast) = with_adapter(id, |a| a.fast).and_then(|f| fast_of(f as u64)) else { return };
    let k = fast.kint.swap(0, Ordering::AcqRel);
    if k != 0 {
        ntos::intr::disconnect_device(k as *mut ntos::intr::Kint);
    }
}

extern "win64" fn isr_message(_k: u64, fast: u64, message: u32) -> u8 {
    isr(fast, message)
}

extern "win64" fn isr_line(_k: u64, fast: u64) -> u8 {
    isr(fast, 0)
}

/// Each adapter's interrupt counts, to the log: whether its device's
/// interrupts arrive and what the driver makes of them (DRIVER LOAD logs
/// them with each save of the kernel log, terminal.rs).
pub fn log_interrupt_counts() {
    let fasts: Vec<u64> = match ADAPTERS.try_lock() {
        Some(a) => a.iter().map(|a| a.fast as u64).collect(),
        None => return,
    };
    for h in fasts {
        let Some(f) = fast_of(h) else { continue };
        crate::serial_println!(
            "[DXGK] adapter {}: {} interrupt(s), {} claimed, {} DPC(s), {} DxgkCbNotifyInterrupt (last type {})",
            f.id,
            f.interrupts.load(Ordering::Relaxed),
            f.claimed.load(Ordering::Relaxed),
            f.dpcs.load(Ordering::Relaxed),
            f.notifies.load(Ordering::Relaxed),
            f.last_notify.load(Ordering::Relaxed)
        );
        let n = (f.isr_calls_n.load(Ordering::Relaxed) as usize).min(ISR_CALLS);
        if f.interrupts.load(Ordering::Relaxed) > 0 && ntos::tracing() {
            let calls: Vec<alloc::string::String> = f.isr_calls[..n].iter().map(|w| ntos::calltrace::name_of(w.load(Ordering::Relaxed))).collect();
            crate::serial_println!(
                "[DXGK] adapter {}: its interrupt routine, last time, ran at IRQL {} and called: {}",
                f.id, f.isr_irql.load(Ordering::Relaxed), if calls.is_empty() { alloc::string::String::from("nothing in VEILOS") } else { calls.join(", ") }
            );
        }
    }
    for h in match ADAPTERS.try_lock() { Some(a) => a.iter().map(|a| a.fast as u64).collect::<Vec<u64>>(), None => Vec::new() } {
        let Some(f) = fast_of(h) else { continue };
        let n = (f.nv_seen_n.load(Ordering::Relaxed) as usize).min(NV_SEEN);
        for i in 0..n {
            let (a, b, c) = (f.nv_seen[i * 3].load(Ordering::Relaxed), f.nv_seen[i * 3 + 1].load(Ordering::Relaxed), f.nv_seen[i * 3 + 2].load(Ordering::Relaxed));
            crate::serial_println!(
                "[DXGK] adapter {}: interrupt state {}: PMC {:#010x}, display {:#010x}, supervisor {:#010x} -> {:#010x} after the routine, {} time(s)",
                f.id, i, a >> 32, a as u32, b >> 32, b as u32, c
            );
            let cn = f.nv_calls_n[i].load(Ordering::Relaxed);
            // Without the IRQL and clock queries it makes all the time.
            const NOISE: [&str; 5] = ["KeGetCurrentIrql", "KfRaiseIrql", "KeLowerIrql", "KeGetCurrentProcessorNumberEx", "KeQueryTimeIncrement"];
            let all = (cn as u32 as usize).min(ISR_CALLS);
            let mut names: Vec<alloc::string::String> = (0..all)
                .map(|k| ntos::calltrace::name_of(f.nv_calls[i * ISR_CALLS + k].load(Ordering::Relaxed)))
                .filter(|n| !NOISE.contains(&n.as_str()))
                .collect();
            names.push(alloc::format!("({} calls in all{})", all, if all == ISR_CALLS { ", maybe more" } else { "" }));
            crate::serial_println!(
                "[DXGK] adapter {}:   the first time the routine answered {} and called: {}",
                f.id, if cn >> 32 != 0 { "TRUE" } else { "FALSE" }, if names.is_empty() { alloc::string::String::from("nothing in VEILOS") } else { names.join(", ") }
            );
        }
    }
    crate::serial_println!("[NTOS] {} DPC(s) run so far, all drivers'", ntos::dpc::RUN.load(Ordering::Relaxed));
    if ntos::tracing() {
        ntos::dpc::log_runs();
    }
    log_nvidia_registers();
}

/// While tracing, an NVIDIA adapter's state as its own registers tell it
/// (reads only, from BAR0's first 12 KiB): NVIDIA's start-up on the PC
/// loops on a PFIFO interrupt (0x2100 bit 24, detail in 0x258C) whose
/// cause its binary log doesn't spell out. PMC: BOOT_0 0x0, INTR_0 0x100
/// (stalling) and INTR_1 0x104 (non-stalling: work done), their enables
/// 0x140 and 0x144, ENABLE 0x200; PBUS 0x1700..0x1714 (BAR windows); PFIFO INTR_0 0x2100,
/// INTR_EN_0 0x2140, details 0x252C 0x254C 0x256C 0x258C 0x259C, and the
/// fault records at 0x2800 (16 bytes each).
/// No GPU register reads from the log saves: a driver is stopping, and may
/// be powering its GPU down (a read then can stall the CPU making it).
pub static QUIET: core::sync::atomic::AtomicBool = core::sync::atomic::AtomicBool::new(false);

fn log_nvidia_registers() {
    if !ntos::tracing() || QUIET.load(Ordering::Acquire) {
        return;
    }
    let found: Vec<(usize, u64)> = match ADAPTERS.try_lock() {
        Some(a) => a.iter().filter_map(|a| Some((a.id, a.pdo, a.memory.first()?.0))).filter(|&(_, pdo, _)| {
            ntos::pnp::with_device(pdo as *mut u8, |d| d.pci.vendor_id == 0x10DE).unwrap_or(false)
        }).map(|(id, _, bar0)| (id, bar0)).collect(),
        None => return,
    };
    for (id, bar0) in found {
        let va = ntos::mm::MmMapIoSpace(bar0, 0x3000, 0);
        if va == 0 {
            continue;
        }
        let r = |off: u64| unsafe { core::ptr::read_volatile((va + off) as *const u32) };
        let mut line = alloc::format!(
            "[DXGK] adapter {}: GPU BOOT_0 {:#010x}, PMC intr {:#010x} (nonstall {:#010x}; enabled {:#010x} {:#010x}) enable {:#010x}; BAR windows {:#010x} {:#010x} {:#010x}; PFIFO intr {:#010x} enabled {:#010x}, details {:#010x} {:#010x} {:#010x} {:#010x} {:#010x}",
            id, r(0), r(0x100), r(0x104), r(0x140), r(0x144), r(0x200), r(0x1700), r(0x1704), r(0x1714),
            r(0x2100), r(0x2140), r(0x252C), r(0x254C), r(0x256C), r(0x258C), r(0x259C)
        );
        for u in 0..8u64 {
            let f = 0x2800 + u * 0x10;
            let (a, b, c, d) = (r(f), r(f + 4), r(f + 8), r(f + 0xC));
            if a | b | c | d != 0 {
                line.push_str(&alloc::format!("; fault {}: {:#010x} {:#010x} {:#010x} {:#010x}", u, a, b, c, d));
            }
        }
        ntos::mm::MmUnmapIoSpace(va, 0x3000);
        crate::serial_println!("{}", line);
        dump_nvidia_engines(id, bar0);
    }
}

/// Twice per adapter, at the second and fourth saves of a driver load:
/// raw dumps of the GPU's command fetch and scheduling state, reads only.
/// NVIDIA's start-up on the PC waits forever on a completion word its
/// first work should write: whether the work reached the GPU shows here.
/// PFIFO runlist/scheduling 0x2200..0x2400, PBDMA 0 0x40000..0x40200,
/// PGRAPH status 0x400700..0x400720, the channel table 0x800000 (first 32
/// channels, 8 bytes each), PCCSR.
fn dump_nvidia_engines(id: usize, bar0: u64) {
    static ASKED: AtomicU64 = AtomicU64::new(0);
    // At the second and fourth saves (30 s and 60 s in): what changed between.
    let n = ASKED.fetch_add(1, Ordering::Relaxed);
    if n != 1 && n != 3 {
        return;
    }
    crate::serial_println!("[DXGK] adapter {}: GPU register dump {}", id, if n == 1 { 1 } else { 2 });
    // PFIFO runlist/engine status 0x2200-0x2700, PBDMA0, PGRAPH interrupts
    // and traps 0x400100, PGRAPH status 0x400700, the FECS falcon (the
    // graphics engine's context-switch controller: IRQ state, mailboxes,
    // CPUCTL 0x409100, BOOTVEC, HWCFG, DMACTL) 0x409000, its scratch and
    // status 0x409800, current/next context 0x409b00, GPC0's GPCCS falcon
    // 0x502000, the channel table, and the display engine.
    let ranges: &[(u64, u64)] = &[
        (0x2200, 0x500),
        (0x40000, 0x200),
        (0x400100, 0x40),
        (0x400700, 0x40),
        (0x409000, 0x200),
        (0x409800, 0x80),
        (0x409b00, 0x20),
        (0x502000, 0x200),
        (0x800000, 0x100),
        // The display engine (GF119-style): interrupts and channel errors
        // 0x610000, channel control and push buffer addresses 0x610490
        // (core channel 0, 0x10 each), VGA control 0x619f00, the core
        // channel's PUT/GET 0x640000.
        (0x610000, 0x200),
        (0x610400, 0x100),
        (0x619f00, 0x20),
        (0x640000, 0x20),
    ];
    for &(off, len) in ranges {
        let va = ntos::mm::MmMapIoSpace(bar0 + (off & !0xFFF), 0x1000, 0);
        if va == 0 {
            continue;
        }
        let base = va + (off & 0xFFF);
        for row in (0..len).step_by(0x20) {
            let mut line = alloc::format!("[DXGK] adapter {}: GPU {:#08x}:", id, off + row);
            for k in (0..0x20).step_by(4) {
                if row + k < len {
                    let v = unsafe { core::ptr::read_volatile((base + row + k) as *const u32) };
                    line.push_str(&alloc::format!(" {:08x}", v));
                }
            }
            crate::serial_println!("{}", line);
        }
        ntos::mm::MmUnmapIoSpace(va, 0x1000);
    }
}

/// The mode set below returned (the watcher stops).
static MODE_SET_DONE: AtomicBool = AtomicBool::new(false);

/// On another CPU while a traced NVIDIA mode set runs: at 5, 20 and 60 s,
/// where the load's CPU and the BSP are, the driver's last calls and the
/// interrupt counts, saved to the driver-load log. The PC hung inside the
/// mode set with the BSP (and so its 15 s saves) stuck.
fn watch_mode_set() {
    MODE_SET_DONE.store(false, Ordering::Release);
    let me = crate::arch::smp::cpu_index();
    let online = crate::arch::smp::CPU_ONLINE.load(Ordering::Acquire);
    let Some(cpu) = (1..64usize).rev().find(|&c| c != me && online & (1 << c) != 0) else { return };
    crate::sched::kthread::spawn_on(cpu, "mode-set watch", move || {
        let mut waited = 0i64;
        for at in [5i64, 20, 60] {
            let wait = -(at - waited) * 10_000_000;
            waited = at;
            ntos::ke::KeDelayExecutionThread(0, 0, &wait);
            if MODE_SET_DONE.load(Ordering::Acquire) {
                break;
            }
            crate::serial_println!("[DXGK] the mode set has run {} s", at);
            for c in [me, 0] {
                match crate::sys::watchdog::sample_cpu(c) {
                    Some((rip, irql, flags, frames)) => {
                        let mut line = format!("[DXGK] CPU {} is at ", c);
                        let _ = ntos::seh::write_address(&mut line, rip);
                        line.push_str(&format!(", IRQL {}, interrupts {}; on its stack:", irql, if flags & (1 << 9) != 0 { "on" } else { "off" }));
                        for f in frames {
                            line.push(' ');
                            let _ = ntos::seh::write_address(&mut line, f);
                        }
                        crate::serial_println!("{}", line);
                    }
                    None => crate::serial_println!("[DXGK] CPU {} didn't answer a sample", c),
                }
            }
            ntos::calltrace::dump("during the mode set", 40);
            log_interrupt_counts();
            crate::task::terminal::save_kernel_log_now(if at == 5 { "5 s into the mode set" } else if at == 20 { "20 s into the mode set" } else { "60 s into the mode set" });
        }
        crate::sched::kthread::exit_current()
    });
}

/// An NVIDIA adapter's display engine (GF119-style, nouveau's names), into
/// the adapter's notes (and so the driver-load log): interrupts and the
/// supervisor 0x610000, channel control 0x610400, the heads 0x616000 and
/// 0x616800, the DACs 0x61a000, the SORs (power and sequencer) 0x61c000 +
/// 0x800 each, the VGA control 0x619f00, and the core channel's armed
/// state 0x640000 (SOR control 0x640200, heads 0x640400 + 0x300 each) and
/// assembly state 0x660000. Reads only.
fn is_nvidia(id: usize) -> bool {
    with_adapter(id, |a| a.pdo).map_or(false, |pdo| {
        ntos::pnp::with_device(pdo as *mut u8, |d| d.pci.vendor_id == 0x10DE).unwrap_or(false)
    })
}

fn note_nvidia_display(id: usize, when: &str) {
    let Some(bar0) = with_adapter(id, |a| a.memory.first().map(|m| m.0)).flatten() else { return };
    note(id, format!("display engine {}:", when));
    let ranges: &[(u64, u64)] = &[
        (0x610000, 0x100),
        (0x610400, 0x80),
        (0x616000, 0x400),
        (0x616800, 0x400),
        (0x619f00, 0x20),
        (0x61a000, 0x40),
        (0x61a800, 0x40),
        (0x61c000, 0x140),
        (0x61c800, 0x140),
        (0x61d000, 0x140),
        (0x61d800, 0x140),
        (0x640000, 0x20),
        (0x640200, 0x80),
        (0x640400, 0x300),
        (0x640700, 0x300),
        (0x660200, 0x80),
        (0x660400, 0x300),
    ];
    for &(off, len) in ranges {
        let va = ntos::mm::MmMapIoSpace(bar0 + (off & !0xFFF), 0x1000, 0);
        if va == 0 {
            continue;
        }
        let base = va + (off & 0xFFF);
        for row in (0..len).step_by(0x20) {
            let words: Vec<u32> = (0..0x20u64).step_by(4).filter(|k| row + k < len)
                .map(|k| unsafe { core::ptr::read_volatile((base + row + k) as *const u32) }).collect();
            // Rows of nothing but zeroes or "no such register" stay out.
            if words.iter().all(|&w| w == 0 || w >> 16 == 0xbadf) {
                continue;
            }
            let mut line = format!("  {:#08x}:", off + row);
            for w in words {
                line.push_str(&format!(" {:08x}", w));
            }
            note(id, line);
        }
        ntos::mm::MmUnmapIoSpace(va, 0x1000);
    }
}

/// DxgkDdiInterruptRoutine(MiniportDeviceContext, MessageNumber): TRUE when
/// the interrupt was the adapter's.
fn isr(fast: u64, message: u32) -> u8 {
    let Some(f) = fast_of(fast) else { return 0 };
    f.interrupts.fetch_add(1, Ordering::Relaxed);
    let routine: extern "win64" fn(u64, u32) -> u8 = unsafe { core::mem::transmute(f.isr) };
    let tracing = ntos::tracing();
    let before = if tracing { ntos::calltrace::seq() } else { 0 };
    if tracing {
        f.isr_irql.store(ntos::ke::irql() as u64, Ordering::Relaxed);
    }
    let (pmc, disp) = (f.nv_pmc.load(Ordering::Acquire), f.nv_disp.load(Ordering::Acquire));
    let nv = tracing && pmc != 0 && disp != 0;
    let rd = |va: u64, off: u64| unsafe { core::ptr::read_volatile((va + off) as *const u32) } as u64;
    // Reads only: the top-level and display interrupt status (0x610088
    // bit 20 is a display supervisor stage, 0x6100ac bits 0-2 which one).
    let (top, sup) = if nv { (rd(pmc, 0x100) << 32 | rd(disp, 0x88), rd(disp, 0xAC)) } else { (0, 0) };
    let r = routine(f.ctx.load(Ordering::Relaxed), message);
    if tracing {
        // What it called: numbers only (no lock, no allocation here).
        let after = ntos::calltrace::seq();
        let mut n = 0;
        for k in before..after {
            if n == ISR_CALLS {
                break;
            }
            if let Some(w) = ntos::calltrace::what_at(k) {
                f.isr_calls[n].store(w, Ordering::Relaxed);
                n += 1;
            }
        }
        f.isr_calls_n.store(n as u64, Ordering::Relaxed);
    }
    if nv {
        let key1 = top;
        let key2 = sup << 32 | rd(disp, 0xAC);
        let n = (f.nv_seen_n.load(Ordering::Relaxed) as usize).min(NV_SEEN);
        let mut found = false;
        for i in 0..n {
            if f.nv_seen[i * 3].load(Ordering::Relaxed) == key1 && f.nv_seen[i * 3 + 1].load(Ordering::Relaxed) == key2 {
                f.nv_seen[i * 3 + 2].fetch_add(1, Ordering::Relaxed);
                found = true;
                break;
            }
        }
        if !found && n < NV_SEEN {
            f.nv_seen[n * 3].store(key1, Ordering::Relaxed);
            f.nv_seen[n * 3 + 1].store(key2, Ordering::Relaxed);
            f.nv_seen[n * 3 + 2].store(1, Ordering::Relaxed);
            let calls = (f.isr_calls_n.load(Ordering::Relaxed) as usize).min(ISR_CALLS);
            for k in 0..calls {
                f.nv_calls[n * ISR_CALLS + k].store(f.isr_calls[k].load(Ordering::Relaxed), Ordering::Relaxed);
            }
            f.nv_calls_n[n].store(calls as u64 | ((r != 0) as u64) << 32, Ordering::Relaxed);
            f.nv_seen_n.store(n as u64 + 1, Ordering::Relaxed);
        }
    }
    if r != 0 {
        f.claimed.fetch_add(1, Ordering::Relaxed);
    }
    r
}

// -----| DxgkDdiQueryAdapterInfo (full WDDM) |-----

// DXGKARG_QUERYADAPTERINFO (0x30): Type 0, pInputData 8, InputDataSize
// 0x10, pOutputData 0x18, OutputDataSize 0x20, Flags 0x24,
// hKmdProcessHandle 0x28 (checked in k1's layout.c).
const QAI_SIZE: usize = 0x30;
pub const QAITYPE_DRIVERCAPS: u32 = 1;
pub const QAITYPE_QUERYSEGMENT: u32 = 2;
pub const QAITYPE_QUERYSEGMENT3: u32 = 5;
// DXGK_DRIVERCAPS (0x250): HighestAcceptableAddress 0, MaxPointerWidth
// 0x18, MaxPointerHeight 0x1C, PointerCaps 0x20, InterruptMessageNumber
// 0x24, SchedulingCaps 0x40, MemoryManagementCaps 0x44,
// GpuEngineTopology 0x4C, WDDMVersion 0x150.
const CAPS_SIZE: usize = 0x250;
// DXGK_QUERYSEGMENTIN (0x18, zero: no AGP aperture). DXGK_QUERYSEGMENTOUT
// and ...OUT3 (0x20): NbSegment 0, pSegmentDescriptor 8,
// PagingBufferSegmentId 0x10, PagingBufferSize 0x14,
// PagingBufferPrivateDataSize 0x18. DXGK_SEGMENTDESCRIPTOR (0x38):
// BaseAddress 0, CpuTranslatedAddress 8, Size 0x10, CommitLimit 0x28,
// Flags 0x30. DXGK_SEGMENTDESCRIPTOR3 (0x48): Flags 0, BaseAddress 8,
// CpuTranslatedAddress 0x10, Size 0x18, CommitLimit 0x30.
const SEGIN_SIZE: usize = 0x18;
const SEGOUT_SIZE: usize = 0x20;
const SEGDESC_SIZE: usize = 0x38;
const SEGDESC3_SIZE: usize = 0x48;
/// DXGK_DRIVERCAPS.WDDMVersion from which drivers describe segments with
/// QUERYSEGMENT3 (DXGKDDI_WDDMv2).
const WDDM_2_0: u32 = 0x2000;

pub(crate) fn query_adapter_info(id: usize, kind: u32, input: &mut [u8], output: &mut [u8]) -> NtStatus {
    let (f, ctx) = ddi(id, DDI_QUERY_ADAPTER_INFO);
    if f == 0 {
        return STATUS_NOT_SUPPORTED;
    }
    let mut a = [0u8; QAI_SIZE];
    unsafe {
        let p = a.as_mut_ptr();
        wr::<u32>(p, 0, kind);
        wr::<u64>(p, 8, if input.is_empty() { 0 } else { input.as_mut_ptr() as u64 });
        wr::<u32>(p, 0x10, input.len() as u32);
        wr::<u64>(p, 0x18, output.as_mut_ptr() as u64);
        wr::<u32>(p, 0x20, output.len() as u32);
    }
    let f: extern "win64" fn(u64, *const u8) -> NtStatus = unsafe { core::mem::transmute(f) };
    let st = f(ctx, a.as_ptr());
    ke::set_irql(0);
    st
}

/// What dxgkrnl asks a full WDDM driver after it starts: its capabilities
/// and its memory segments.
fn adapter_info(id: usize) {
    let mut caps = vec![0u8; CAPS_SIZE];
    let st = query_adapter_info(id, QAITYPE_DRIVERCAPS, &mut [], &mut caps);
    let u = |o: usize| u32::from_le_bytes(caps[o..o + 4].try_into().unwrap());
    let version = if st >= 0 { u(0x150) } else { 0 };
    note(id, format!(
        "DRIVERCAPS -> {:#010x}: WDDM {:#x}, highest address {:#x}, pointer {}x{} caps {:#x}, interrupt message {}, scheduling {:#x}, memory {:#x} (paging node {}), {} engine node(s)",
        st as u32, version, u64::from_le_bytes(caps[0..8].try_into().unwrap()), u(0x18), u(0x1C), u(0x20), u(0x24), u(0x40), u(0x44), u(0x48), u(0x4C)
    ));
    // DXGK_VIDMMCAPS.PagingNode (0x48): the node paging buffers run on;
    // the system context goes there.
    let paging_node = if st >= 0 && u(0x48) < u(0x4C).max(1) { u(0x48) } else { 0 };
    with_adapter(id, |a| {
        a.wddm_version = version;
        a.paging_node = paging_node;
    });

    // Segments: the count first, then the descriptors.
    let (kind, dsize) = if version >= WDDM_2_0 { (QAITYPE_QUERYSEGMENT3, SEGDESC3_SIZE) } else { (QAITYPE_QUERYSEGMENT, SEGDESC_SIZE) };
    let mut input = vec![0u8; SEGIN_SIZE];
    let mut out = vec![0u8; SEGOUT_SIZE];
    let st = query_adapter_info(id, kind, &mut input, &mut out);
    let n = u32::from_le_bytes(out[0..4].try_into().unwrap()) as usize;
    if st < 0 || n == 0 || n > 64 {
        note(id, format!("QUERYSEGMENT{} -> {:#010x}, {} segment(s)", if kind == QAITYPE_QUERYSEGMENT3 { "3" } else { "" }, st as u32, n));
        return;
    }
    let mut descs = vec![0u8; n * dsize];
    out.fill(0);
    unsafe {
        wr::<u32>(out.as_mut_ptr(), 0, n as u32);
        wr::<u64>(out.as_mut_ptr(), 8, descs.as_mut_ptr() as u64);
    }
    let st = query_adapter_info(id, kind, &mut input, &mut out);
    let q = |b: &[u8], o: usize| u64::from_le_bytes(b[o..o + 8].try_into().unwrap());
    let mut segs = Vec::new();
    for d in descs.chunks_exact(dsize) {
        segs.push(if kind == QAITYPE_QUERYSEGMENT3 {
            Segment { flags: u32::from_le_bytes(d[0..4].try_into().unwrap()), base: q(d, 8), cpu: q(d, 0x10), size: q(d, 0x18), aperture: (0, 0) }
        } else {
            Segment { base: q(d, 0), cpu: q(d, 8), size: q(d, 0x10), flags: u32::from_le_bytes(d[0x30..0x34].try_into().unwrap()), aperture: (0, 0) }
        });
    }
    if version >= WDDM_2_0 {
        host_apertures(id, &mut segs);
    }
    let rd32 = |o: usize| u32::from_le_bytes(out[o..o + 4].try_into().unwrap());
    let paging = (rd32(0x10), rd32(0x14), rd32(0x18));
    note(id, format!("segments -> {:#010x}: {}, paging buffers in segment {} ({} bytes)", st as u32, segs.len(), paging.0, paging.1));
    for (i, sg) in segs.iter().enumerate() {
        note(id, format!("  segment {}: {} MiB at GPU {:#x}, CPU {:#x}, flags {:#x}", i + 1, sg.size >> 20, sg.base, sg.cpu, sg.flags));
    }
    with_adapter(id, |a| {
        a.segments = segs;
        a.paging = paging;
    });
    if version >= WDDM_2_0 && ntos::tracing() {
        probe_gpummu(id);
    }
}

/// DXGK_SEGMENTFLAGS.SupportsCpuHostAperture.
const SEGMENT_HOST_APERTURE: u32 = 1 << 13;

/// Each segment's CPU host aperture, from QUERYSEGMENT4
/// (DXGK_SEGMENTDESCRIPTOR4: flags 0, CpuHostAperture at 0x28, its pages
/// at 0x30).
fn host_apertures(id: usize, segs: &mut [Segment]) {
    let mut input = [0u8; 4];
    let mut out = [0u8; 0x28];
    let n = segs.len();
    let stride = 0x60;
    let mut descs = vec![0u8; n * stride];
    out[0..4].copy_from_slice(&(n as u32).to_le_bytes());
    out[8..16].copy_from_slice(&(descs.as_mut_ptr() as u64).to_le_bytes());
    out[0x20..0x28].copy_from_slice(&(stride as u64).to_le_bytes());
    if query_adapter_info(id, 11, &mut input, &mut out) < 0 {
        return;
    }
    for (sg, d) in segs.iter_mut().zip(descs.chunks_exact(stride)) {
        let flags = u32::from_le_bytes(d[0..4].try_into().unwrap());
        if flags & SEGMENT_HOST_APERTURE != 0 {
            sg.aperture = (u64::from_le_bytes(d[0x28..0x30].try_into().unwrap()), u32::from_le_bytes(d[0x30..0x34].try_into().unwrap()));
            note(id, format!("  a CPU host aperture: {} pages at CPU {:#x}", sg.aperture.1, sg.aperture.0));
        }
    }
}

/// While tracing, a WDDM 2 driver's answers for a GpuMmu VidMm (reads
/// only; W4: NVIDIA's DMA buffers and allocations are at GPU virtual
/// addresses). DXGK_GPUMMUCAPS (QAI 13, in: PhysicalAdapterIndex; 0x18):
/// flags 0, PageTableUpdateMode 4 (CPU virtual 0, GPU virtual 1, GPU
/// physical 2), VirtualAddressBitCount 8, LeafPageTableSizeFor64KPages 0xC,
/// PageTableLevelCount 0x10, LegacyBehaviors 0x14. DXGK_PAGE_TABLE_LEVEL_DESC
/// (QAI 14, in: LevelIndex, PhysicalAdapterIndex as u16s; 0x14):
/// PageTableIndexBitCount, PageTableSegmentId, PagingProcessPageTableSegmentId,
/// PageTableSizeInBytes, PageTableAlignmentInBytes. DxgkDdiGetRootPageTableSize
/// (0x2E0; DXGKARG_GETROOTPAGETABLESIZE: NumberOfPte in/out,
/// PhysicalAdapterIndex; returns the size). QUERYSEGMENT4 (QAI 11; out 0x28:
/// NbSegment 0, pSegmentDescriptor 8, paging buffers 0x10..0x18, stride
/// 0x20; DXGK_SEGMENTDESCRIPTOR4 0x60: Flags 0, BaseAddress 8, Size 0x10,
/// CommitLimit 0x18, CpuTranslatedAddress 0x28, NumInvalidMemoryRanges 0x38,
/// NumUEFIFrameBufferRanges 0x5C).
fn probe_gpummu(id: usize) {
    let mut input = [0u8; 4];
    let mut caps = [0u8; 0x18];
    let st = query_adapter_info(id, 13, &mut input, &mut caps);
    let c = |o: usize| u32::from_le_bytes(caps[o..o + 4].try_into().unwrap());
    note(id, format!("GPUMMUCAPS -> {:#010x}: flags {:#x}, page table update mode {}, {} address bits, 64K leaf page table {} bytes, {} level(s), legacy {:#x}",
        st as u32, c(0), c(4), c(8), c(0xC), c(0x10), c(0x14)));
    for level in 0..c(0x10).min(8) {
        let mut input = [0u8; 4];
        input[0..2].copy_from_slice(&(level as u16).to_le_bytes());
        let mut d = [0u8; 0x14];
        let st = query_adapter_info(id, 14, &mut input, &mut d);
        let v = |o: usize| u32::from_le_bytes(d[o..o + 4].try_into().unwrap());
        note(id, format!("  page table level {} -> {:#010x}: {} index bits, in segment {} (paging process: {}), {} bytes, aligned {}",
            level, st as u32, v(0), v(4), v(8), v(0xC), v(0x10)));
    }
    let (f, ctx) = ddi(id, Ddi(0, 0x2E0));
    if f != 0 {
        for want in [0u32, 512] {
            let mut a = [0u8; 8];
            a[0..4].copy_from_slice(&want.to_le_bytes());
            let g: extern "win64" fn(u64, *mut u8) -> u64 = unsafe { core::mem::transmute(f) };
            let size = g(ctx, a.as_mut_ptr());
            ke::set_irql(0);
            note(id, format!("  DxgkDdiGetRootPageTableSize({} PTEs asked) -> {} bytes, {} PTEs", want, size, u32::from_le_bytes(a[0..4].try_into().unwrap())));
        }
    }
    // DXGK_PHYSICALADAPTERCAPS (QAI 15, in: PhysicalAdapterIndex; 0x20):
    // NumExecutionNodes (u16) 0, PagingNodeIndex (u16) 2,
    // DxgkPhysicalAdapterHandle 8, Flags 0x10, VPRPagingNode 0x14,
    // VirtualCopyNodeIndex 0x18.
    let mut input = [0u8; 4];
    let mut pa = [0u8; 0x20];
    let st = query_adapter_info(id, 15, &mut input, &mut pa);
    let w16 = |o: usize| u16::from_le_bytes(pa[o..o + 2].try_into().unwrap());
    let w32 = |o: usize| u32::from_le_bytes(pa[o..o + 4].try_into().unwrap());
    note(id, format!("  PHYSICALADAPTERCAPS -> {:#010x}: {} execution node(s), paging node {}, flags {:#x}, VPR paging node {}, virtual copy node {}",
        st as u32, w16(0), w16(2), w32(0x10), w32(0x14), w32(0x18)));
    let has = |off: usize| if ddi(id, Ddi(0, off)).0 != 0 { "yes" } else { "no" };
    note(id, format!("  DDIs: SubmitCommandVirtual {}, SetRootPageTable {}, GetRootPageTableSize {}, BuildPagingBuffer {}, Patch {}, SubmitCommand {}, Present {}, OpenAllocation {}",
        has(0x2D0), has(0x2D8), has(0x2E0), has(0xE0), has(0xC8), has(0xD0), has(0x1B0), has(0x198)));
    // QUERYSEGMENT4: the count, then the descriptors.
    let mut input = [0u8; 4];
    let mut out = [0u8; 0x28];
    let st = query_adapter_info(id, 11, &mut input, &mut out);
    let n = u32::from_le_bytes(out[0..4].try_into().unwrap()).min(16) as usize;
    let stride = (u64::from_le_bytes(out[0x20..0x28].try_into().unwrap()) as usize).max(0x60);
    let mut descs = vec![0u8; n * stride];
    out.fill(0);
    out[0..4].copy_from_slice(&(n as u32).to_le_bytes());
    out[8..16].copy_from_slice(&(descs.as_mut_ptr() as u64).to_le_bytes());
    out[0x20..0x28].copy_from_slice(&(stride as u64).to_le_bytes());
    let st2 = query_adapter_info(id, 11, &mut input, &mut out);
    note(id, format!("  QUERYSEGMENT4 -> {:#010x} / {:#010x}: {} segment(s), stride {:#x}", st as u32, st2 as u32, n, stride));
    for (i, d) in descs.chunks_exact(stride).enumerate() {
        let q = |o: usize| u64::from_le_bytes(d[o..o + 8].try_into().unwrap());
        let w = |o: usize| u32::from_le_bytes(d[o..o + 4].try_into().unwrap());
        note(id, format!("    segment {}: flags {:#x}, base {:#x}, {:#x} bytes, commit limit {:#x}, CPU {:#x} ({} host aperture pages), {} invalid range(s), {} UEFI framebuffer range(s)",
            i + 1, w(0), q(8), q(0x10), q(0x18), q(0x28), w(0x30), w(0x38), w(0x5C)));
    }
}

/// Memory resources (CmResourceTypeMemory) of a translated resource list.
fn memory_ranges(list: *const u8) -> Vec<(u64, u64)> {
    let mut out = Vec::new();
    if list.is_null() {
        return out;
    }
    unsafe {
        let n: u32 = rd(list, 0x10);
        for i in 0..n as usize {
            let d = list.add(0x14 + i * 0x14);
            if rd::<u8>(d, 0) == 3 {
                out.push((rd::<u64>(d, 4), rd::<u32>(d, 0xC) as u64));
            }
        }
    }
    out
}

// DXGK_CHILD_DESCRIPTOR (0x1C): ChildDeviceType 0, ChildCapabilities 4
// (HpdAwareness 0x10), AcpiUid 0x14, ChildUid 0x18.
const CHILD_SIZE: usize = 0x1C;
// DXGK_CHILD_STATUS (0x10): Type 0, ChildUid 4, HotPlug.Connected 8.
const STATUS_CONNECTION: u32 = 1;

/// After DxgkDdiStartDevice: children, monitors, a committed VidPN, and the
/// desktop on it.
fn bring_up(id: usize, children: u32) {
    // Children: the outputs and what is plugged into them.
    let n = children.max(1) as usize + 1;
    let mut buf = vec![0u8; n * CHILD_SIZE];
    let (f, ctx) = ddi(id, DDI_QUERY_CHILD_RELATIONS);
    let mut found = Vec::new();
    if f != 0 {
        let f: extern "win64" fn(u64, *mut u8, u32) -> NtStatus = unsafe { core::mem::transmute(f) };
        let st = f(ctx, buf.as_mut_ptr(), buf.len() as u32);
        ke::set_irql(0);
        if st >= 0 {
            for c in buf.chunks_exact(CHILD_SIZE) {
                let kind = u32::from_le_bytes(c[0..4].try_into().unwrap());
                if kind == 0 {
                    break;
                }
                found.push(Child { uid: u32::from_le_bytes(c[0x18..0x1C].try_into().unwrap()), kind, connected: false });
            }
        }
        note(id, format!("DxgkDdiQueryChildRelations -> {:#010x}: {} child(ren)", st as u32, found.len()));
    }
    let (f, ctx) = ddi(id, DDI_QUERY_CHILD_STATUS);
    for c in found.iter_mut() {
        if f == 0 {
            break;
        }
        let mut s = [0u8; 0x10];
        unsafe {
            wr::<u32>(s.as_mut_ptr(), 0, STATUS_CONNECTION);
            wr::<u32>(s.as_mut_ptr(), 4, c.uid);
        }
        let f: extern "win64" fn(u64, *mut u8, u8) -> NtStatus = unsafe { core::mem::transmute(f) };
        let st = f(ctx, s.as_mut_ptr(), 0);
        ke::set_irql(0);
        c.connected = st >= 0 && s[8] != 0;
    }
    with_adapter(id, |a| a.children = found.clone());
    // The monitors: each one's EDID's preferred mode, if the driver has one.
    let mut monitors: Vec<(u32, Option<(u32, u32)>)> =
        found.iter().filter(|c| c.kind == 1 && c.connected).map(|c| (c.uid, vidpn::query_edid(id, c.uid))).collect();
    if monitors.is_empty() {
        note(id, String::from("no connected video output: nothing to show"));
        return;
    }
    // The first shows the POST display's mode, if the driver took it over
    // (that head's size can't change), else its EDID's: the monitor whose
    // own mode that is goes first, as the firmware showed it there.
    let post = with_adapter(id, |a| a.post).flatten();
    let post_size = post.map(|p| (p.width, p.height));
    if let Some(at) = monitors.iter().position(|m| post_size.is_some() && m.1 == post_size) {
        monitors[..=at].rotate_right(1);
    }
    let (display_only, wddm, sources) = with_adapter(id, |a| (a.display_only, a.wddm_version, a.sources)).unwrap_or_default();
    // The WDDM 1 present path (gpu.rs) has one output.
    let most = if display_only || wddm >= WDDM_2_0 { (sources.max(1) as usize).min(MAX_OUTPUTS) } else { 1 };
    let mut wants: Vec<vidpn::Want> = Vec::new();
    for (i, &(target, edid)) in monitors.iter().enumerate() {
        let want = if i == 0 { post_size.or(edid) } else { edid.map(second_mode) };
        let shown = want.is_some() && wants.len() < most;
        note(id, format!("monitor on target {}: EDID {}, {}", target,
            match edid { Some((w, h)) => format!("prefers {}x{}", w, h), None => String::from("none") },
            match want { Some((w, h)) if shown => format!("showing {}x{}", w, h), _ => String::from("not shown") }));
        if let (Some((w, h)), true) = (want, shown) {
            wants.push(vidpn::Want { target, w, h });
        }
        if i == 0 && wants.is_empty() {
            note(id, String::from("no mode to show"));
            return;
        }
    }
    if !display_only {
        // The POST framebuffer is the driver's once it has started (its
        // mode set may remap the memory behind it): the desktop draws into
        // a copy in system memory from here on. Nothing reaches the screen
        // until presents go through the GPU (W4's copy engine).
        take_head(id);
        // dxgkrnl powers a monitor's output up before it sets a mode on it:
        // DxgkDdiSetPowerState(context, child's uid, PowerDeviceD0 1,
        // PowerActionNone 0). NVIDIA detaches the output of a target that
        // wasn't (its SOR left with no head: no signal).
        let (f, ctx) = ddi(id, DDI_SET_POWER_STATE);
        if f != 0 {
            let f: extern "win64" fn(u64, u32, u32, u32) -> NtStatus = unsafe { core::mem::transmute(f) };
            for t in &wants {
                let st = f(ctx, t.target, 1, 0);
                ke::set_irql(0);
                note(id, format!("DxgkDdiSetPowerState(target {}, D0) -> {:#010x}", t.target, st as u32));
            }
        }
        // A full WDDM driver scans out an allocation VidMm placed. So far
        // dxgkrnl only has the driver describe the primary surface (and
        // destroys it again): placing it, committing the VidPN with it and
        // the scan-out address come next (W4: WDDM_DESIGN.md).
        let nvidia = ntos::tracing() && with_adapter(id, |a| a.pdo).map_or(false, |pdo| {
            ntos::pnp::with_device(pdo as *mut u8, |d| d.pci.vendor_id == 0x10DE).unwrap_or(false)
        });
        if nvidia {
            note_nvidia_display(id, "before the mode set");
        }
        if nvidia {
            crate::task::terminal::save_kernel_log_now("before the mode set");
            watch_mode_set();
        }
        // The system device and a context on node 0: flips are made on a
        // context (NVIDIA's scan-out call read through a null one).
        let paging_node = with_adapter(id, |a| a.paging_node).unwrap_or(0);
        let context = match device::create_system(id, paging_node) {
            Ok(sys) => {
                with_adapter(id, |a| a.system = Some(sys));
                sys.context
            }
            Err(why) => {
                note(id, format!("no system device: {}", why));
                0
            }
        };
        let mut shown = vidmm::show_primaries(id, &wants, 60, context);
        if let (Err(why), true) = (&shown, wants.len() > 1) {
            note(id, format!("full WDDM: {} outputs together: {}; the first alone", wants.len(), why));
            shown = vidmm::show_primaries(id, &wants[..1], 60, context);
        }
        MODE_SET_DONE.store(true, Ordering::Release);
        if nvidia {
            crate::task::terminal::save_kernel_log_now("after the mode set");
            // Let the mode change's three supervisor stages run out.
            let wait: i64 = -20_000_000; // 2 s, relative
            ntos::ke::KeDelayExecutionThread(0, 0, &wait);
            note_nvidia_display(id, "2 s after the mode set");
            crate::task::terminal::save_kernel_log_now("2 s after the mode set");
        }
        match shown {
            Ok(placed) => {
                let modes = with_adapter(id, |a| a.modes.clone()).unwrap_or_default();
                let outputs: Vec<_> = placed.iter().zip(&modes).map(|(p, m)| (*p, m.width, m.height)).collect();
                for (i, (p, w, h)) in outputs.iter().enumerate() {
                    note(id, format!(
                        "full WDDM: source {}: {}x{} committed, scanning out the primary at segment {} address {:#x} ({:#x} bytes)",
                        i, w, h, p.segment, p.address, p.primary.size
                    ));
                }
                with_adapter(id, |a| a.primaries = placed);
                // Presents through the driver's engine, if it can (gpu.rs).
                if let Some(sys) = with_adapter(id, |a| a.system).flatten() {
                    if wddm >= WDDM_2_0 {
                        gpummu::start(id, &sys, &outputs);
                    } else if let Some((p, w, h)) = outputs.first() {
                        gpu::start(id, &sys, p, *w, *h);
                    }
                }
                if gpu::running(id) || gpummu::running(id) {
                    present_all(id, 0);
                }
                // The monitor's sound, if it takes any (HDMI, DisplayPort).
                crate::drivers::audio::gpu_display_started();
                if gpummu::outputs(id) > 1 {
                    add_head(id, 1);
                }
            }
            Err(why) => note(id, format!("full WDDM: no mode committed: {}", why)),
        }
        return;
    }
    let mut committed = vidpn::commit(id, &wants, &mut |_, _, _, _| Ok(0));
    if let (Err(why), true) = (&committed, wants.len() > 1) {
        note(id, format!("{} outputs together: {}; the first alone", wants.len(), why));
        wants.truncate(1);
        committed = vidpn::commit(id, &wants, &mut |_, _, _, _| Ok(0));
    }
    if let Err(why) = committed {
        note(id, format!("VidPN not committed: {}", why));
        return;
    }
    // The sources visible.
    let (f, ctx) = ddi(id, DDI_SET_VIDPN_SOURCE_VISIBILITY);
    if f != 0 {
        let f: extern "win64" fn(u64, *const u8) -> NtStatus = unsafe { core::mem::transmute(f) };
        for source in 0..wants.len() {
            let mut v = [0u8; 8];
            v[0] = source as u8;
            v[4] = 1;
            let st = f(ctx, v.as_ptr());
            ke::set_irql(0);
            note(id, format!("DxgkDdiSetVidPnSourceVisibility({}, visible) -> {:#010x}", source, st as u32));
        }
    }
    // The desktop now presents through the driver.
    take_head(id);
    present_all(id, 0);
    if wants.len() > 1 {
        add_head(id, 1);
    }
}

/// The mode a second monitor shows: the one its EDID prefers, or 1920x1080
/// if that's more than a present surface holds (a 4K TV, which takes it).
fn second_mode((w, h): (u32, u32)) -> (u32, u32) {
    if gpummu::surface_bytes(w as usize, h as usize) > gpummu::SURFACE_MAX { (1920, 1080) } else { (w, h) }
}

/// Source `source` (not the first) becomes a display of the desktop's.
fn add_head(id: usize, source: usize) {
    let Some(m) = with_adapter(id, |a| a.modes.get(source).copied()).flatten() else { return };
    crate::gfx::graphics::add_driver_head(id, source, m.width as usize, m.height as usize);
    // All of it once: what the driver's surface holds isn't the desktop's.
    present_all(id, source);
    note(id, format!("source {} ({}x{}) is a display of the desktop", source, m.width, m.height));
}

/// Make the head this adapter shows present through the driver. From
/// then on the desktop draws into a copy in system memory, never the
/// framebuffer the head showed.
pub(crate) fn take_head(id: usize) {
    if with_adapter(id, |a| a.head.is_some()).unwrap_or(true) {
        return;
    }
    let ranges = with_adapter(id, |a| a.memory.clone()).unwrap_or_default();
    let post = with_adapter(id, |a| a.post).flatten();
    match crate::gfx::graphics::hand_over(id, &ranges, post.map(|p| p.phys)) {
        Some((head, _)) => {
            with_adapter(id, |a| a.head = Some(head));
            note(id, format!("the desktop's head {} now presents through the driver", head));
        }
        None => note(id, String::from("no VEILOS head shows this adapter's memory")),
    }
}

/// Present the whole of the head `source` shows (after taking it over).
fn present_all(id: usize, source: usize) {
    if let Some(m) = with_adapter(id, |a| a.modes.get(source).copied()).flatten() {
        present(id, source, 0, 0, m.width as usize, m.height as usize);
    }
}

// DXGKARG_PRESENT_DISPLAYONLY (0x40): VidPnSourceId 0, pSource 8,
// BytesPerPixel 0x10, Pitch 0x14, Flags 0x18, NumMoves 0x1C, pMoves 0x20,
// NumDirtyRects 0x28, pDirtyRect 0x30.

/// The desktop changed [x, x+w) x [y, y+h) of the head adapter `id`'s
/// `source` shows (head coordinates): DxgkDdiPresentDisplayOnly from its system-memory
/// copy. Called with the heads locked (graphics.rs), so this mustn't lock
/// them.
pub fn present(id: usize, source: usize, x: usize, y: usize, w: usize, h: usize) {
    let Some((src, stride)) = crate::gfx::graphics::shadow_of(id, source) else { return };
    if gpu::running(id) && source == 0 {
        gpu::present(id, src, stride, x, y, w, h);
        return;
    }
    if gpummu::running(id) {
        gpummu::present(id, source, src, stride, x, y, w, h);
        return;
    }
    let (f, ctx) = ddi(id, DDI_PRESENT_DISPLAY_ONLY);
    if f == 0 || w == 0 || h == 0 {
        return;
    }
    let rect: [i32; 4] = [x as i32, y as i32, (x + w) as i32, (y + h) as i32];
    let mut args = [0u8; 0x40];
    unsafe {
        let p = args.as_mut_ptr();
        wr::<u32>(p, 0, source as u32);
        wr::<u64>(p, 8, src);
        wr::<u32>(p, 0x10, 4);
        wr::<u32>(p, 0x14, (stride * 4) as u32);
        wr::<u32>(p, 0x28, 1);
        wr::<u64>(p, 0x30, rect.as_ptr() as u64);
    }
    let f: extern "win64" fn(u64, *const u8) -> NtStatus = unsafe { core::mem::transmute(f) };
    let irql = ke::irql();
    let _ = ntos::with_kernel_gs(|| f(ctx, args.as_ptr()));
    ke::set_irql(irql);
    if let Some(mut list) = ADAPTERS.try_lock() {
        if let Some(a) = list.iter_mut().find(|a| a.id == id) {
            a.presents += 1;
        }
    }
}

// -----| stopping |-----

fn stop(id: usize) {
    let (display_only, started) = with_adapter(id, |a| (a.display_only, a.started)).unwrap_or((false, false));
    if !started {
        return;
    }
    {
        // The present engine first (its staging surface), then the primary
        // surface: the driver shows its own POST display again once it's
        // released.
        note(id, String::from("stopping: the present engine first"));
        crate::gfx::graphics::remove_driver_heads(id);
        if !display_only {
            crate::drivers::audio::gpu_display_stopping();
        }
        gpu::stop(id);
        gpummu::stop(id);
        kmt::adapter_stopping(id);
        for p in with_adapter(id, |a| core::mem::take(&mut a.primaries)).unwrap_or_default() {
            vidmm::destroy_primary(id, &p.primary);
        }
        if let Some(sys) = with_adapter(id, |a| a.system.take()).flatten() {
            device::destroy_system(id, &sys);
        }
        ctxalloc::adapter_stopped(id);
        procmmu::process_gone(id, None);
        // The driver hands the display back: what it shows now. A full WDDM
        // driver (WDDM 1.2 and later) has the same entry, and is stopped
        // after it.
        let (f, ctx) = ddi(id, DDI_STOP_AND_RELEASE_POST);
        let mut back: Option<Display> = None;
        if f != 0 {
            // Saved first: a driver that hangs here takes the screen with it.
            note(id, String::from("calling DxgkDdiStopDeviceAndReleasePostDisplayOwnership"));
            if is_nvidia(id) && ntos::tracing() {
                note_nvidia_display(id, "before the display is handed back");
            }
            crate::task::terminal::save_kernel_log_now("before the display is handed back");
            let mut info = [0u8; 0x20];
            let f: extern "win64" fn(u64, u32, *mut u8) -> NtStatus = unsafe { core::mem::transmute(f) };
            let st = f(ctx, 0, info.as_mut_ptr());
            ke::set_irql(0);
            if st >= 0 {
                back = Some(cb::display_from(&info));
            }
            note(id, format!("DxgkDdiStopDeviceAndReleasePostDisplayOwnership -> {:#010x}, {:?}", st as u32, back));
        }
        crate::gfx::graphics::give_back(id, back.filter(|d| d.width != 0));
    }
    if !display_only {
        let (f, ctx) = ddi(id, DDI_STOP_DEVICE);
        if f != 0 {
            note(id, String::from("calling DxgkDdiStopDevice"));
            crate::task::terminal::save_kernel_log_now("before DxgkDdiStopDevice");
            let f: extern "win64" fn(u64) -> NtStatus = unsafe { core::mem::transmute(f) };
            let st = f(ctx);
            ke::set_irql(0);
            note(id, format!("DxgkDdiStopDevice -> {:#010x}", st as u32));
        }
        disconnect_interrupt(id);
    }
    with_adapter(id, |a| {
        a.started = false;
        a.head = None;
        a.modes.clear();
    });
}

fn remove(id: usize) {
    let (f, ctx) = ddi(id, DDI_REMOVE_DEVICE);
    if f != 0 {
        note(id, String::from("calling DxgkDdiRemoveDevice"));
        let f: extern "win64" fn(u64) -> NtStatus = unsafe { core::mem::transmute(f) };
        let st = f(ctx);
        ke::set_irql(0);
        note(id, format!("DxgkDdiRemoveDevice -> {:#010x}", st as u32));
    }
    let a = {
        let mut list = ADAPTERS.lock();
        let at = list.iter().position(|a| a.id == id);
        at.map(|i| list.remove(i))
    };
    if let Some(a) = a {
        pool::free_tracked(a.interface as *mut u8);
        io::IoDetachDevice(a.lower as *mut u8);
        io::IoDeleteDevice(a.fdo as *mut u8);
        crate::serial_println!("[DXGK] adapter {} removed after {} present(s)", id, a.presents);
    }
}

/// One line per adapter (the terminal's DRIVER command).
pub fn describe() -> Vec<String> {
    let mut out = Vec::new();
    for a in ADAPTERS.lock().iter() {
        out.push(format!(
            "  adapter {} ({}): {}, mode {}, {} present(s)",
            a.id,
            ntos::image::name_of(a.driver_object as *mut u8).unwrap_or_default(),
            if a.display_only { String::from("display-only") } else { format!("full WDDM {:#x}", a.wddm_version) },
            match a.modes.is_empty() {
                true => String::from("none"),
                false => a.modes.iter().map(|m| format!("{}x{}", m.width, m.height)).collect::<Vec<_>>().join(" and "),
            },
            a.presents
        ));
        if let Some(f) = fast_of(a.fast as u64).filter(|f| f.kint.load(Ordering::Relaxed) != 0) {
            out.push(format!(
                "    interrupts {} ({} the GPU's), DPCs {}, notifications {} (last type {})",
                f.interrupts.load(Ordering::Relaxed),
                f.claimed.load(Ordering::Relaxed),
                f.dpcs.load(Ordering::Relaxed),
                f.notifies.load(Ordering::Relaxed),
                f.last_notify.load(Ordering::Relaxed)
            ));
        }
        for (i, sg) in a.segments.iter().enumerate() {
            out.push(format!("    segment {}: {} MiB, CPU {:#x}, flags {:#x}", i + 1, sg.size >> 20, sg.cpu, sg.flags));
        }
    }
    out
}

/// A Windows display driver has an adapter (S3 can't put it to sleep yet).
pub fn adapters_running() -> bool {
    ADAPTERS.try_lock().map_or(true, |a| !a.is_empty())
}
