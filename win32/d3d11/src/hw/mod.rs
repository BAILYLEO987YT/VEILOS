//! The GPU path (WDDM_DESIGN.md W6): a device on the adapter's own D3D11
//! user-mode display driver (NVIDIA's `nvwgf2umx.dll` on the test PC),
//! driven through the D3D11 DDI as Windows' runtime drives it.
//!
//! What it does is what `kmt2.exe` (win32/tests/w42) proved on the GTX 745:
//! the adapter's driver opened with `OpenAdapter10_2`, a kernel device
//! (D3DKMT) and the driver's device on the WDDM 2.0 interface (11.32), and
//! the runtime's callbacks answered through gdi32's D3DKMT calls. The
//! structures are Windows', laid out from the WDK's headers by
//! `ddi/gen.sh` (layout.rs).
//!
//! W6a: resources (buffers and 2D textures), render target views, clears,
//! copies, updates, Map, and the back buffer read back for Present (the GPU
//! draws; the window gets the pixels as GDI does). W6b (pipe.rs): vertex
//! and pixel shaders, input layouts, states, samplers, shader resource and
//! depth-stencil views, and draws.
//!
//! For now a program asks for it: `VEIL_D3D11=gpu` in its environment and
//! a HARDWARE device. Then a device that can't be made on the GPU fails
//! (no quiet fallback to the software renderer). `VEIL_D3D11=gpu trace`
//! logs every callback the driver makes.

use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicU32, Ordering};

use crate::com::*;
use crate::dllrt::Lock;

#[rustfmt::skip]
pub mod layout;
use layout::*;

/// A DDI handle: one pointer (passed by value as an integer).
pub type H = usize;

#[link(name = "gdi32", kind = "raw-dylib")]
unsafe extern "system" {
    fn D3DKMTEnumAdapters2(a: *mut u8) -> i32;
    fn D3DKMTQueryAdapterInfo(a: *mut u8) -> i32;
    fn D3DKMTCreateDevice(a: *mut u8) -> i32;
    fn D3DKMTDestroyDevice(a: *mut u8) -> i32;
    fn D3DKMTCreateContextVirtual(a: *mut u8) -> i32;
    fn D3DKMTDestroyContext(a: *mut u8) -> i32;
    fn D3DKMTCreatePagingQueue(a: *mut u8) -> i32;
    fn D3DKMTDestroyPagingQueue(a: *mut u8) -> i32;
    fn D3DKMTCreateSynchronizationObject(a: *mut u8) -> i32;
    fn D3DKMTCreateSynchronizationObject2(a: *mut u8) -> i32;
    fn D3DKMTDestroySynchronizationObject(a: *mut u8) -> i32;
    fn D3DKMTCreateAllocation2(a: *mut u8) -> i32;
    fn D3DKMTDestroyAllocation2(a: *mut u8) -> i32;
    fn D3DKMTMapGpuVirtualAddress(a: *mut u8) -> i32;
    fn D3DKMTReserveGpuVirtualAddress(a: *mut u8) -> i32;
    fn D3DKMTFreeGpuVirtualAddress(a: *mut u8) -> i32;
    fn D3DKMTMakeResident(a: *mut u8) -> i32;
    fn D3DKMTEvict(a: *mut u8) -> i32;
    fn D3DKMTLock2(a: *mut u8) -> i32;
    fn D3DKMTUnlock2(a: *mut u8) -> i32;
    fn D3DKMTSubmitCommand(a: *mut u8) -> i32;
    fn D3DKMTEscape(a: *mut u8) -> i32;
    fn D3DKMTSignalSynchronizationObjectFromGpu2(a: *mut u8) -> i32;
    fn D3DKMTWaitForSynchronizationObjectFromCpu(a: *mut u8) -> i32;
    fn D3DKMTWaitForSynchronizationObjectFromGpu(a: *mut u8) -> i32;
    fn D3DKMTSignalSynchronizationObjectFromCpu(a: *mut u8) -> i32;
}

#[link(name = "kernel32", kind = "raw-dylib")]
unsafe extern "system" {
    fn LoadLibraryW(name: *const u16) -> usize;
    fn GetProcAddress(module: usize, name: *const u8) -> usize;
    fn GetEnvironmentVariableW(name: *const u16, buf: *mut u16, size: u32) -> u32;
    fn OutputDebugStringA(s: *const u8);
}

const STATUS_PENDING: i32 = 0x103;
const STATUS_NO_MEMORY: i32 = 0xC000_0017u32 as i32;

// -----| bytes |-----

pub(crate) unsafe fn r32(p: *const u8, o: usize) -> u32 {
    unsafe { (p.add(o) as *const u32).read_unaligned() }
}
pub(crate) unsafe fn r64(p: *const u8, o: usize) -> u64 {
    unsafe { (p.add(o) as *const u64).read_unaligned() }
}
pub(crate) unsafe fn w32(p: *mut u8, o: usize, v: u32) {
    unsafe { (p.add(o) as *mut u32).write_unaligned(v) }
}
pub(crate) unsafe fn w64(p: *mut u8, o: usize, v: u64) {
    unsafe { (p.add(o) as *mut u64).write_unaligned(v) }
}

/// Zeroed, 8-byte aligned memory of at least `n` bytes.
fn zeroed(n: usize) -> Vec<u64> {
    vec![0u64; n.div_ceil(8).max(1)]
}

// -----| the log (kernel log, through OutputDebugString) |-----

static TRACE: AtomicU32 = AtomicU32::new(0);
/// Diagnosis options (VEIL_D3D11): `threads` lets the driver make threads
/// of its own (OPT_THREADS), `level0` gives it no pipeline level
/// (OPT_LEVEL0), `nohazard` leaves out read-after-write calls
/// (OPT_NOHAZARD).
pub(crate) static OPTS: AtomicU32 = AtomicU32::new(0);
const OPT_THREADS: u32 = 1;
const OPT_LEVEL0: u32 = 2;
pub(crate) const OPT_NOHAZARD: u32 = 4;

pub fn log(s: String) {
    let mut b = String::from("d3d11 gpu: ");
    b.push_str(&s);
    b.push_str("\n\0");
    unsafe { OutputDebugStringA(b.as_ptr()) };
}

fn trace(s: impl FnOnce() -> String) {
    if TRACE.load(Ordering::Relaxed) != 0 {
        log(s());
    }
}

/// Whether the program asked for the GPU (`VEIL_D3D11=gpu`), and turns on
/// tracing if it asked for that too.
pub fn wanted() -> bool {
    let name: Vec<u16> = "VEIL_D3D11\0".encode_utf16().collect();
    let mut buf = [0u16; 64];
    let n = unsafe { GetEnvironmentVariableW(name.as_ptr(), buf.as_mut_ptr(), buf.len() as u32) } as usize;
    if n == 0 || n >= buf.len() {
        return false;
    }
    let v = String::from_utf16_lossy(&buf[..n]).to_ascii_lowercase();
    if !v.contains("gpu") {
        return false;
    }
    if v.contains("trace") {
        TRACE.store(1, Ordering::Relaxed);
    }
    let opts = (if v.contains("threads") { OPT_THREADS } else { 0 }) | (if v.contains("level0") { OPT_LEVEL0 } else { 0 }) | (if v.contains("nohazard") { OPT_NOHAZARD } else { 0 });
    OPTS.store(opts, Ordering::Relaxed);
    if opts != 0 {
        log(format!("options: {}", v));
    }
    true
}

// -----| the adapter (opened once a process) |-----

struct Adapter {
    /// The driver's adapter handle and its functions (D3D10_2DDI_ADAPTERFUNCS).
    drv: H,
    funcs: &'static [usize; ADAPTERFUNCS_SIZE / 8],
    /// The WDDM 2.0 interface (11.32) as the driver lists it: (interface, build).
    version: (u32, u32),
}

/// The kernel's adapter handle (D3DKMT), for callbacks.
static KMT_ADAPTER: AtomicU32 = AtomicU32::new(0);
static ADAPTER: Lock<Option<Result<Adapter, String>>> = Lock::new(None);

/// The first adapter that renders, isn't software and names a D3D11
/// user-mode driver: (its D3DKMT handle, the driver's file).
fn find_adapter() -> Result<(u32, Vec<u16>), String> {
    let mut list = vec![0u8; 16 * AI_SIZE];
    let mut e = [0u8; EA2_SIZE];
    unsafe {
        w32(e.as_mut_ptr(), EA2_NUM, 16);
        w64(e.as_mut_ptr(), EA2_LIST, list.as_mut_ptr() as u64);
    }
    let st = unsafe { D3DKMTEnumAdapters2(e.as_mut_ptr()) };
    if st < 0 {
        return Err(format!("D3DKMTEnumAdapters2: {:#x}", st));
    }
    let n = unsafe { r32(e.as_ptr(), EA2_NUM) } as usize;
    for i in 0..n.min(16) {
        let h = unsafe { r32(list.as_ptr(), i * AI_SIZE + AI_HANDLE) };
        let mut t = [0u8; 4];
        if query(h, KMTQAITYPE_ADAPTERTYPE, &mut t) < 0 {
            continue;
        }
        let t = u32::from_le_bytes(t);
        if t & ADAPTERTYPE_RENDER == 0 || t & ADAPTERTYPE_SOFTWARE != 0 {
            continue;
        }
        let mut name = vec![0u8; UMDFN_SIZE];
        unsafe { w32(name.as_mut_ptr(), UMDFN_VERSION, KMTUMDVERSION_DX11) };
        if query(h, KMTQAITYPE_UMDRIVERNAME, &mut name) < 0 {
            continue;
        }
        let file: Vec<u16> = name[UMDFN_NAME..].chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).take_while(|&c| c != 0).chain(core::iter::once(0)).collect();
        return Ok((h, file));
    }
    Err(format!("none of {} adapter(s) renders with a D3D11 user-mode driver", n))
}

fn query(adapter: u32, kind: u32, data: &mut [u8]) -> i32 {
    let mut q = [0u8; QAI_SIZE];
    let p = q.as_mut_ptr();
    unsafe {
        w32(p, QAI_ADAPTER, adapter);
        w32(p, QAI_TYPE, kind);
        w64(p, QAI_DATA, data.as_mut_ptr() as u64);
        w32(p, QAI_SIZE_FIELD, data.len() as u32);
        D3DKMTQueryAdapterInfo(p)
    }
}

fn open_adapter() -> Result<Adapter, String> {
    let (kmt, file) = find_adapter()?;
    KMT_ADAPTER.store(kmt, Ordering::Relaxed);
    let name = String::from_utf16_lossy(&file[..file.len() - 1]);
    let umd = unsafe { LoadLibraryW(file.as_ptr()) };
    if umd == 0 {
        return Err(format!("{} doesn't load", name));
    }
    let open = unsafe { GetProcAddress(umd, b"OpenAdapter10_2\0".as_ptr()) };
    if open == 0 {
        return Err(format!("{} has no OpenAdapter10_2", name));
    }
    let callbacks: &'static mut [usize; ADAPTERCALLBACKS_SIZE / 8] = Box::leak(Box::new([0; ADAPTERCALLBACKS_SIZE / 8]));
    callbacks[AD_QUERY_ADAPTER_INFO] = query_adapter_info_cb as *const () as usize;
    callbacks[AD_GET_MULTISAMPLE_METHODS] = multisample_methods_cb as *const () as usize;
    callbacks[AD_QUERY_ADAPTER_INFO2] = query_adapter_info2_cb as *const () as usize;
    let funcs: &'static mut [usize; ADAPTERFUNCS_SIZE / 8] = Box::leak(Box::new([0; ADAPTERFUNCS_SIZE / 8]));
    let mut oa = [0u8; OA_SIZE];
    let p = oa.as_mut_ptr();
    unsafe {
        // The runtime's handle: the driver reads through it (NVIDIA, at
        // +0x60 in CreateDevice), so it's real, zeroed memory.
        w64(p, OA_RTADAPTER, Box::leak(Box::new([0u64; 512])).as_ptr() as u64);
        w32(p, OA_INTERFACE, D3D11_0_DDI_INTERFACE_VERSION);
        w32(p, OA_VERSION, D3D11_0_DDI_BUILD_VERSION);
        w64(p, OA_CALLBACKS, callbacks.as_ptr() as u64);
        w64(p, OA_FUNCS, funcs.as_mut_ptr() as u64);
    }
    let hr = unsafe { core::mem::transmute::<usize, unsafe extern "system" fn(*mut u8) -> i32>(open)(p) };
    let drv = unsafe { r64(p, OA_ADAPTER) } as H;
    if hr < 0 || drv == 0 {
        return Err(format!("{}: OpenAdapter10_2 {:#x}", name, hr));
    }
    // GetSupportedVersions: the WDDM 2.0 interface's entry.
    let gsv = funcs[AF_GET_SUPPORTED_VERSIONS];
    if gsv == 0 {
        return Err(format!("{}: no GetSupportedVersions", name));
    }
    let gsv = unsafe { core::mem::transmute::<usize, unsafe extern "system" fn(H, *mut u32, *mut u64) -> i32>(gsv) };
    let mut n = 0u32;
    if unsafe { gsv(drv, &mut n, core::ptr::null_mut()) } < 0 || n == 0 {
        return Err(format!("{}: GetSupportedVersions lists nothing", name));
    }
    let mut v = vec![0u64; n as usize];
    if unsafe { gsv(drv, &mut n, v.as_mut_ptr()) } < 0 {
        return Err(format!("{}: GetSupportedVersions fails", name));
    }
    let want = (D3D11_DDI_MAJOR_VERSION << 16) | 32;
    let Some(&ver) = v.iter().find(|&&x| (x >> 32) as u32 == want) else {
        return Err(format!("{}: no WDDM 2.0 interface (11.32) among {} version(s)", name, n));
    };
    log(format!("adapter opened: {} ({} DDI versions)", name, n));
    Ok(Adapter { drv, funcs, version: ((ver >> 32) as u32, ver as u32) })
}

// -----| adapter callbacks |-----

unsafe extern "system" fn query_adapter_info_cb(_rt: usize, q: *const u8) -> i32 {
    let data = unsafe { r64(q, CBQ_DATA) } as *mut u8;
    let size = unsafe { r32(q, CBQ_SIZE) } as usize;
    let st = if data.is_null() { -1 } else { query(KMT_ADAPTER.load(Ordering::Relaxed), KMTQAITYPE_UMDRIVERPRIVATE, unsafe { core::slice::from_raw_parts_mut(data, size) }) };
    trace(|| format!("callback QueryAdapterInfo ({} bytes) -> {:#x}", size, st));
    if st >= 0 { S_OK } else { E_FAIL }
}

unsafe extern "system" fn multisample_methods_cb(_rt: usize, _l: *mut u8) -> i32 {
    trace(|| String::from("callback GetMultisampleMethodList: not answered"));
    E_NOTIMPL
}

/// Type 0 is pfnQueryAdapterInfoCb's request; type 2 asks for an
/// application-specific driver blob (none: the buffer back as it came).
unsafe extern "system" fn query_adapter_info2_cb(rt: usize, q: *const u8) -> i32 {
    match unsafe { r32(q, CBQ2_TYPE) } {
        0 => {
            let mut one = [0u8; 16];
            unsafe {
                w64(one.as_mut_ptr(), CBQ_DATA, r64(q, CBQ2_DATA));
                w32(one.as_mut_ptr(), CBQ_SIZE, r32(q, CBQ2_SIZE));
                query_adapter_info_cb(rt, one.as_ptr())
            }
        }
        2 => S_OK,
        t => {
            trace(|| format!("callback QueryAdapterInfo2 type {}: not answered", t));
            E_NOTIMPL
        }
    }
}

// -----| a device |-----

pub struct Device {
    /// The kernel device (D3DKMT).
    kmt: u32,
    /// The runtime's handles for the device and its core layer: zeroed
    /// memory (drivers read through them) starting with this Device's
    /// address, which callbacks find it by.
    rt_handle: Box<[u64; 512]>,
    /// The driver's device: its private memory (hDrvDevice).
    mem: Vec<u64>,
    funcs: Box<[usize; DEVICEFUNCS_SIZE / 8]>,
    kt: Box<[usize; KT_SIZE / 8]>,
    core: Box<[usize; CORE_SIZE / 8]>,
    dxgi_cb: Box<[usize; DXGICB_SIZE / 8]>,
    dxgi_funcs: Box<[usize; 64]>,
    retrieve: Box<usize>,
    /// The runtime's resources the driver has allocated for (its handle
    /// for each: the driver names them by ours) and the kernel's.
    resources: Vec<(usize, u32)>,
    /// Errors the driver reported (SetErrorCb): the last one and how many.
    pub error: i32,
    pub errors: u32,
    /// What's set on the driver (pipe.rs), the default states, and how
    /// many draws were left out.
    bound: pipe::Bound,
    defaults: Option<Box<pipe::Defaults>>,
    /// Objects gone from the program the driver still has set: (handle,
    /// destroy slot, memory, a view's resource) until a draw sets something
    /// else, and resources until their views have gone.
    pending: Vec<(H, usize, Vec<u64>, H)>,
    skipped: u32,
}

macro_rules! ddi {
    ($self:ident, $slot:expr, fn($($t:ty),*) -> $r:ty, $($a:expr),*) => {{
        let f = $self.funcs[$slot];
        trace(|| format!("calling slot {}", $slot));
        if f == 0 {
            log(format!("the driver has no function in slot {}", $slot));
            None
        } else {
            Some(unsafe { core::mem::transmute::<usize, unsafe extern "system" fn($($t),*) -> $r>(f)($($a),*) })
        }
    }};
}

impl Device {
    /// A device on the adapter's driver.
    /// `level`: the device's feature level (D3D_FEATURE_LEVEL).
    pub fn open(level: u32) -> Result<Box<Device>, String> {
        let mut a = ADAPTER.lock();
        if a.is_none() {
            *a = Some(open_adapter());
        }
        let ad = match a.as_ref().unwrap() {
            Ok(ad) => ad,
            Err(e) => return Err(e.clone()),
        };
        let mut kd = [0u8; KCD_SIZE];
        unsafe { w32(kd.as_mut_ptr(), KCD_ADAPTER, KMT_ADAPTER.load(Ordering::Relaxed)) };
        let st = unsafe { D3DKMTCreateDevice(kd.as_mut_ptr()) };
        if st < 0 {
            return Err(format!("D3DKMTCreateDevice: {:#x}", st));
        }
        let kmt = unsafe { r32(kd.as_ptr(), KCD_DEVICE) };
        let mut d = Box::new(Device {
            kmt,
            mem: Vec::new(),
            rt_handle: Box::new([0; 512]),
            funcs: Box::new([0; DEVICEFUNCS_SIZE / 8]),
            kt: Box::new([0; KT_SIZE / 8]),
            core: Box::new([0; CORE_SIZE / 8]),
            dxgi_cb: Box::new([0; DXGICB_SIZE / 8]),
            dxgi_funcs: Box::new([0; 64]),
            retrieve: Box::new(0),
            resources: Vec::new(),
            error: 0,
            errors: 0,
            bound: pipe::Bound::default(),
            defaults: None,
            pending: Vec::new(),
            skipped: 0,
        });
        for (i, s) in d.kt.iter_mut().enumerate() {
            *s = KT_STUBS[i] as usize;
        }
        for (i, s) in d.core.iter_mut().enumerate() {
            *s = CORE_STUBS[i] as usize;
        }
        for (i, s) in d.dxgi_cb.iter_mut().enumerate() {
            *s = DXGI_STUBS[i] as usize;
        }
        let kt = &mut d.kt;
        kt[KT_CREATE_CONTEXT_VIRTUAL] = create_context_virtual_cb as *const () as usize;
        kt[KT_DESTROY_CONTEXT] = destroy_context_cb as *const () as usize;
        kt[KT_ESCAPE] = escape_cb as *const () as usize;
        kt[KT_CREATE_PAGING_QUEUE] = create_paging_queue_cb as *const () as usize;
        kt[KT_DESTROY_PAGING_QUEUE] = destroy_paging_queue_cb as *const () as usize;
        kt[KT_CREATE_SYNC] = create_sync_cb as *const () as usize;
        kt[KT_CREATE_SYNC2] = create_sync2_cb as *const () as usize;
        kt[KT_DESTROY_SYNC] = destroy_sync_cb as *const () as usize;
        kt[KT_ALLOCATE] = allocate_cb as *const () as usize;
        kt[KT_DEALLOCATE] = deallocate_cb as *const () as usize;
        kt[KT_DEALLOCATE2] = deallocate2_cb as *const () as usize;
        kt[KT_MAP_GPU_VA] = map_gpu_va_cb as *const () as usize;
        kt[KT_RESERVE_GPU_VA] = reserve_gpu_va_cb as *const () as usize;
        kt[KT_FREE_GPU_VA] = free_gpu_va_cb as *const () as usize;
        kt[KT_MAKE_RESIDENT] = make_resident_cb as *const () as usize;
        kt[KT_EVICT] = evict_cb as *const () as usize;
        kt[KT_LOCK2] = lock2_cb as *const () as usize;
        kt[KT_UNLOCK2] = unlock2_cb as *const () as usize;
        kt[KT_SUBMIT_COMMAND] = submit_command_cb as *const () as usize;
        kt[KT_SET_PRIORITY] = set_priority_cb as *const () as usize;
        kt[KT_SIGNAL_FROM_GPU2] = signal_from_gpu2_cb as *const () as usize;
        kt[KT_WAIT_FROM_CPU] = wait_from_cpu_cb as *const () as usize;
        kt[KT_WAIT_FROM_GPU] = wait_from_gpu_cb as *const () as usize;
        kt[KT_SIGNAL_FROM_CPU] = signal_from_cpu_cb as *const () as usize;
        d.core[CORE_SET_ERROR] = set_error_cb as *const () as usize;
        d.core[CORE_AMORTIZED] = amortized_cb as *const () as usize;

        let calc = ad.funcs[AF_CALC_DEVICE_SIZE];
        let create = ad.funcs[AF_CREATE_DEVICE];
        if calc == 0 || create == 0 {
            return Err(String::from("the driver has no CreateDevice"));
        }
        let mut cs = [0u8; CPDS_SIZE];
        unsafe {
            w32(cs.as_mut_ptr(), CPDS_INTERFACE, ad.version.0);
            w32(cs.as_mut_ptr(), CPDS_VERSION, ad.version.1);
        }
        let size = unsafe { core::mem::transmute::<usize, unsafe extern "system" fn(H, *const u8) -> usize>(calc)(ad.drv, cs.as_ptr()) };
        if size == 0 {
            return Err(String::from("CalcPrivateDeviceSize: 0"));
        }
        d.mem = zeroed(size);
        d.rt_handle[0] = &mut *d as *mut Device as u64;
        let me = d.rt_handle.as_ptr() as u64;
        let mut cd = [0u8; CD_SIZE];
        let p = cd.as_mut_ptr();
        unsafe {
            w64(p, CD_RTDEVICE, me);
            w32(p, CD_INTERFACE, ad.version.0);
            w32(p, CD_VERSION, ad.version.1);
            w64(p, CD_KT_CALLBACKS, d.kt.as_ptr() as u64);
            w64(p, CD_DEVICE_FUNCS, d.funcs.as_mut_ptr() as u64);
            w64(p, CD_DRV_DEVICE, d.mem.as_mut_ptr() as u64);
            w64(p, CD_DXGI_CALLBACKS, d.dxgi_cb.as_ptr() as u64);
            w64(p, CD_DXGI_FUNCS, d.dxgi_funcs.as_mut_ptr() as u64);
            w64(p, CD_RTCORELAYER, me);
            w64(p, CD_CORE_CALLBACKS, d.core.as_ptr() as u64);
            w64(p, CD_RETRIEVE, &mut *d.retrieve as *mut usize as u64);
            // The pipeline the device has (its feature level), and no
            // threads of the driver's own: this DLL calls it from the
            // program's threads only, and answers its callbacks unlocked.
            let pipeline = match level {
                0xA000 => PIPELINE_10_0,
                0xA100 => PIPELINE_10_1,
                _ => PIPELINE_11_0,
            };
            let opts = OPTS.load(Ordering::Relaxed);
            let threads = if opts & OPT_THREADS != 0 { 0 } else { CREATEDEVICE_NO_EXTRA_THREADS };
            let pipeline = if opts & OPT_LEVEL0 != 0 { 0 } else { pipeline << PIPELINE_SHIFT };
            w32(p, CD_FLAGS, threads | pipeline);
            trace(|| format!("CreateDevice flags {:#x}", threads | pipeline));
        }
        let hr = unsafe { core::mem::transmute::<usize, unsafe extern "system" fn(H, *mut u8) -> i32>(create)(ad.drv, p) };
        if hr < 0 {
            let mut dd = [0u8; KDD_SIZE];
            unsafe {
                w32(dd.as_mut_ptr(), KDD_DEVICE, kmt);
                D3DKMTDestroyDevice(dd.as_mut_ptr());
            }
            d.kmt = 0;
            d.mem.clear();
            return Err(format!("CreateDevice: {:#x}", hr));
        }
        log(format!("device made (interface 11.{}, {} bytes for the driver)", ad.version.0 & 0xFFFF, size));
        if TRACE.load(Ordering::Relaxed) != 0 {
            let all: Vec<(usize, usize)> = d.funcs.iter().copied().enumerate().filter(|f| f.1 != 0).collect();
            for part in all.chunks(8) {
                let mut s = String::from("functions:");
                for (i, f) in part {
                    s.push_str(&format!(" {}={:#x}", i, f));
                }
                log(s);
            }
        }
        Ok(d)
    }

    pub fn drv(&self) -> H {
        self.mem.as_ptr() as H
    }

    /// Run `f` and say whether the driver reported an error during it.
    fn checked<T>(&mut self, what: &str, f: impl FnOnce(&mut Self) -> T) -> Result<T, i32> {
        let before = self.errors;
        let r = f(self);
        if self.errors != before {
            log(format!("{}: the driver reported {:#x}", what, self.error));
            return Err(self.error);
        }
        Ok(r)
    }

    pub fn flush(&mut self) {
        let drv = self.drv();
        ddi!(self, DF_FLUSH, fn(H, u32, u32) -> i32, drv, CONTEXTTYPE_ALL, 0);
    }
}

impl Drop for Device {
    fn drop(&mut self) {
        if !self.mem.is_empty() {
            // Everything left goes, set or not: the device goes next.
            self.bound = pipe::Bound::default();
            self.defaults = None;
            self.reap(true);
        }
        if !self.mem.is_empty() {
            let drv = self.drv();
            ddi!(self, DF_DESTROY_DEVICE, fn(H) -> (), drv);
        }
        if self.kmt != 0 {
            let mut dd = [0u8; KDD_SIZE];
            unsafe {
                w32(dd.as_mut_ptr(), KDD_DEVICE, self.kmt);
                D3DKMTDestroyDevice(dd.as_mut_ptr());
            }
        }
    }
}

/// The Device a runtime handle (rt_handle) stands for.
fn dev<'a>(rt: usize) -> &'a mut Device {
    unsafe { &mut *(*(rt as *const u64) as *mut Device) }
}

// -----| callbacks the driver doesn't get answers to |-----

static UNANSWERED: Lock<Vec<(usize, usize)>> = Lock::new(Vec::new());

unsafe extern "system" fn stub<const T: usize, const I: usize>(_a: usize, _b: usize) -> i32 {
    let mut seen = UNANSWERED.lock();
    if !seen.contains(&(T, I)) {
        seen.push((T, I));
        let table = ["D3DDDI_DEVICECALLBACKS", "the core layer's callbacks", "DXGI_DDI_BASE_CALLBACKS"][T];
        log(format!("callback {} slot {} not answered", table, I));
    }
    E_NOTIMPL
}

type Stub = unsafe extern "system" fn(usize, usize) -> i32;

macro_rules! stubs {
    ($t:literal; $($i:literal)*) => { [$(stub::<$t, $i> as Stub),*] };
}

static KT_STUBS: [Stub; 72] = stubs!(0; 0 1 2 3 4 5 6 7 8 9 10 11 12 13 14 15 16 17 18 19 20 21 22 23 24 25 26 27 28 29 30 31 32 33 34 35
    36 37 38 39 40 41 42 43 44 45 46 47 48 49 50 51 52 53 54 55 56 57 58 59 60 61 62 63 64 65 66 67 68 69 70 71);
static CORE_STUBS: [Stub; 56] = stubs!(1; 0 1 2 3 4 5 6 7 8 9 10 11 12 13 14 15 16 17 18 19 20 21 22 23 24 25 26 27
    28 29 30 31 32 33 34 35 36 37 38 39 40 41 42 43 44 45 46 47 48 49 50 51 52 53 54 55);
static DXGI_STUBS: [Stub; 8] = stubs!(2; 0 1 2 3 4 5 6 7);

const _: () = assert!(KT_SIZE / 8 <= 72 && CORE_SIZE / 8 <= 56 && DXGICB_SIZE / 8 <= 8 && DXGIFUNCS_SIZE / 8 <= 64);

// -----| the runtime's callbacks, through D3DKMT |-----

fn ok(st: i32, fail: i32) -> i32 {
    if st >= 0 { S_OK } else { fail }
}

unsafe extern "system" fn create_context_virtual_cb(rt: usize, c: *mut u8) -> i32 {
    let d = dev(rt);
    let mut k = [0u8; KCCV_SIZE];
    let p = k.as_mut_ptr();
    let st = unsafe {
        w32(p, KCCV_DEVICE, d.kmt);
        w32(p, KCCV_NODE, r32(c, CBCCV_NODE));
        w32(p, KCCV_ENGINES, r32(c, CBCCV_ENGINES));
        w32(p, KCCV_FLAGS, r32(c, CBCCV_FLAGS));
        w64(p, KCCV_DATA, r64(c, CBCCV_DATA));
        w32(p, KCCV_DATA_SIZE, r32(c, CBCCV_DATA_SIZE));
        w32(p, KCCV_HINT, KMT_CLIENTHINT_DX11);
        D3DKMTCreateContextVirtual(p)
    };
    let node = unsafe { r32(c, CBCCV_NODE) };
    if st < 0 {
        log(format!("callback CreateContextVirtual (node {}) -> {:#x}", node, st));
        return E_FAIL;
    }
    trace(|| format!("callback CreateContextVirtual (node {}) -> context made", node));
    unsafe { w64(c, CBCCV_CONTEXT, r32(p, KCCV_CONTEXT) as u64) };
    S_OK
}

unsafe extern "system" fn destroy_context_cb(_rt: usize, c: *const u8) -> i32 {
    let mut k = [0u8; KDC_SIZE];
    let st = unsafe {
        w32(k.as_mut_ptr(), KDC_CONTEXT, r64(c, CBDC_CONTEXT) as u32);
        D3DKMTDestroyContext(k.as_mut_ptr())
    };
    trace(|| format!("callback DestroyContext -> {:#x}", st));
    ok(st, E_FAIL)
}

unsafe extern "system" fn create_paging_queue_cb(rt: usize, q: *mut u8) -> i32 {
    let d = dev(rt);
    let mut k = [0u8; KCPQ_SIZE];
    let p = k.as_mut_ptr();
    let st = unsafe {
        w32(p, KCPQ_DEVICE, d.kmt);
        w32(p, KCPQ_PRIORITY, r32(q, CBCPQ_PRIORITY));
        w32(p, KCPQ_ADAPTER_INDEX, r32(q, CBCPQ_ADAPTER_INDEX));
        D3DKMTCreatePagingQueue(p)
    };
    trace(|| format!("callback CreatePagingQueue -> {:#x}", st));
    if st < 0 {
        log(format!("callback CreatePagingQueue -> {:#x}", st));
        return E_FAIL;
    }
    unsafe {
        w32(q, CBCPQ_QUEUE, r32(p, KCPQ_QUEUE));
        w32(q, CBCPQ_SYNC, r32(p, KCPQ_SYNC));
        w64(q, CBCPQ_FENCE_CPU, r64(p, KCPQ_FENCE_CPU));
    }
    S_OK
}

/// D3DDDI_DESTROYPAGINGQUEUE is the same structure on both sides.
unsafe extern "system" fn destroy_paging_queue_cb(_rt: usize, q: *mut u8) -> i32 {
    let st = unsafe { D3DKMTDestroyPagingQueue(q) };
    trace(|| format!("callback DestroyPagingQueue -> {:#x}", st));
    ok(st, E_FAIL)
}

unsafe extern "system" fn create_sync_cb(rt: usize, c: *mut u8) -> i32 {
    let d = dev(rt);
    let mut k = [0u8; KCSO_SIZE];
    let p = k.as_mut_ptr();
    let st = unsafe {
        w32(p, KCSO_DEVICE, d.kmt);
        core::ptr::copy_nonoverlapping(c.add(CBCSO_INFO), p.add(KCSO_INFO), SYNCINFO_SIZE);
        D3DKMTCreateSynchronizationObject(p)
    };
    trace(|| format!("callback CreateSynchronizationObject -> {:#x}", st));
    if st < 0 {
        log(format!("callback CreateSynchronizationObject -> {:#x}", st));
        return E_FAIL;
    }
    unsafe { w32(c, CBCSO_HANDLE, r32(p, KCSO_HANDLE)) };
    S_OK
}

unsafe extern "system" fn create_sync2_cb(rt: usize, c: *mut u8) -> i32 {
    let d = dev(rt);
    let mut k = [0u8; KCSO2_SIZE];
    let p = k.as_mut_ptr();
    let st = unsafe {
        w32(p, KCSO2_DEVICE, d.kmt);
        core::ptr::copy_nonoverlapping(c.add(CBCSO2_INFO), p.add(KCSO2_INFO), SYNCINFO2_SIZE);
        D3DKMTCreateSynchronizationObject2(p)
    };
    trace(|| format!("callback CreateSynchronizationObject2 -> {:#x}", st));
    if st < 0 {
        log(format!("callback CreateSynchronizationObject2 -> {:#x}", st));
        return E_FAIL;
    }
    unsafe {
        core::ptr::copy_nonoverlapping(p.add(KCSO2_INFO), c.add(CBCSO2_INFO), SYNCINFO2_SIZE);
        w32(c, CBCSO2_HANDLE, r32(p, KCSO2_HANDLE));
    }
    S_OK
}

unsafe extern "system" fn destroy_sync_cb(_rt: usize, c: *const u8) -> i32 {
    let mut k = [0u8; KDSO_SIZE];
    let st = unsafe {
        w32(k.as_mut_ptr(), KDSO_HANDLE, r32(c, CBDSO_HANDLE));
        D3DKMTDestroySynchronizationObject(k.as_mut_ptr())
    };
    trace(|| format!("callback DestroySynchronizationObject -> {:#x}", st));
    ok(st, E_FAIL)
}

impl Device {
    fn km_resource(&self, rt: usize) -> u32 {
        if rt == 0 {
            return 0;
        }
        self.resources.iter().find(|r| r.0 == rt).map_or(0, |r| r.1)
    }
}

unsafe extern "system" fn allocate_cb(rt: usize, a: *mut u8) -> i32 {
    let d = dev(rt);
    let res = unsafe { r64(a, CBA_RESOURCE) } as usize;
    let km = d.km_resource(res);
    let create = res != 0 && km == 0;
    let mut k = [0u8; KCA_SIZE];
    let p = k.as_mut_ptr();
    let n = unsafe { r32(a, CBA_NUM) };
    let st = unsafe {
        w32(p, KCA_DEVICE, d.kmt);
        w32(p, KCA_RESOURCE, km);
        w64(p, KCA_DATA, r64(a, CBA_DATA));
        w32(p, KCA_DATA_SIZE, r32(a, CBA_DATA_SIZE));
        w32(p, KCA_NUM, n);
        w64(p, KCA_INFO2, r64(a, CBA_INFO2));
        w32(p, KCA_FLAGS, if create { KCA_FLAG_CREATE_RESOURCE } else { 0 });
        D3DKMTCreateAllocation2(p)
    };
    trace(|| format!("callback Allocate ({} allocation(s), resource {}) -> {:#x}", n, if res == 0 { "none" } else if create { "new" } else { "existing" }, st));
    if st < 0 {
        log(format!("callback Allocate ({} allocation(s)) -> {:#x}", n, st));
        return if st == STATUS_NO_MEMORY { E_OUTOFMEMORY } else { E_INVALIDARG };
    }
    let kr = unsafe { r32(p, KCA_RESOURCE) };
    if create {
        d.resources.push((res, kr));
    }
    unsafe { w32(a, CBA_KMRESOURCE, kr) };
    S_OK
}

fn deallocate(rt: usize, resource: usize, n: u32, list: u64) -> i32 {
    let d = dev(rt);
    let km = d.km_resource(resource);
    let mut k = [0u8; KDA2_SIZE];
    let p = k.as_mut_ptr();
    let st = unsafe {
        w32(p, KDA2_DEVICE, d.kmt);
        w32(p, KDA2_RESOURCE, km);
        w64(p, KDA2_LIST, if resource != 0 { 0 } else { list });
        w32(p, KDA2_COUNT, if resource != 0 { 0 } else { n });
        D3DKMTDestroyAllocation2(p)
    };
    trace(|| format!("callback Deallocate ({}) -> {:#x}", if resource != 0 { "a resource" } else { "allocations" }, st));
    if resource != 0 && st >= 0 {
        d.resources.retain(|r| r.0 != resource);
    }
    ok(st, E_INVALIDARG)
}

unsafe extern "system" fn deallocate_cb(rt: usize, c: *const u8) -> i32 {
    unsafe { deallocate(rt, r64(c, CBD_RESOURCE) as usize, r32(c, CBD_NUM), r64(c, CBD_LIST)) }
}

unsafe extern "system" fn deallocate2_cb(rt: usize, c: *const u8) -> i32 {
    unsafe { deallocate(rt, r64(c, CBD2_RESOURCE) as usize, r32(c, CBD2_NUM), r64(c, CBD2_LIST)) }
}

/// D3DDDI_MAPGPUVIRTUALADDRESS is the same structure on both sides.
unsafe extern "system" fn map_gpu_va_cb(_rt: usize, m: *mut u8) -> i32 {
    let st = unsafe { D3DKMTMapGpuVirtualAddress(m) };
    trace(|| format!("callback MapGpuVirtualAddress -> {:#x}", st));
    if st < 0 {
        log(format!("callback MapGpuVirtualAddress -> {:#x}", st));
    }
    ok(st, E_INVALIDARG)
}

unsafe extern "system" fn reserve_gpu_va_cb(_rt: usize, r: *mut u8) -> i32 {
    unsafe {
        if r64(r, RGVA_QUEUE) as u32 == 0 {
            w32(r, RGVA_ADAPTER, KMT_ADAPTER.load(Ordering::Relaxed));
        }
    }
    let st = unsafe { D3DKMTReserveGpuVirtualAddress(r) };
    trace(|| format!("callback ReserveGpuVirtualAddress -> {:#x}", st));
    ok(st, E_OUTOFMEMORY)
}

unsafe extern "system" fn free_gpu_va_cb(_rt: usize, f: *const u8) -> i32 {
    let mut k = [0u8; KFGVA_SIZE];
    let p = k.as_mut_ptr();
    let st = unsafe {
        w32(p, KFGVA_ADAPTER, KMT_ADAPTER.load(Ordering::Relaxed));
        w64(p, KFGVA_BASE, r64(f, CBFGVA_BASE));
        w64(p, KFGVA_SIZE_FIELD, r64(f, CBFGVA_SIZE));
        D3DKMTFreeGpuVirtualAddress(p)
    };
    trace(|| format!("callback FreeGpuVirtualAddress -> {:#x}", st));
    ok(st, E_INVALIDARG)
}

/// D3DDDI_MAKERESIDENT is the same structure on both sides.
unsafe extern "system" fn make_resident_cb(_rt: usize, m: *mut u8) -> i32 {
    let st = unsafe { D3DKMTMakeResident(m) };
    trace(|| format!("callback MakeResident -> {:#x}", st));
    if st < 0 {
        log(format!("callback MakeResident -> {:#x}", st));
        return E_OUTOFMEMORY;
    }
    if st == STATUS_PENDING { S_FALSE } else { S_OK }
}

unsafe extern "system" fn evict_cb(rt: usize, e: *mut u8) -> i32 {
    let d = dev(rt);
    let mut k = [0u8; KEV_SIZE];
    let p = k.as_mut_ptr();
    let st = unsafe {
        w32(p, KEV_DEVICE, d.kmt);
        w32(p, KEV_NUM, r32(e, CBEV_NUM));
        w64(p, KEV_LIST, r64(e, CBEV_LIST));
        w32(p, KEV_FLAGS, r32(e, CBEV_FLAGS));
        let st = D3DKMTEvict(p);
        w64(e, CBEV_TRIM, r64(p, KEV_TRIM));
        st
    };
    trace(|| format!("callback Evict -> {:#x}", st));
    ok(st, E_INVALIDARG)
}

unsafe extern "system" fn lock2_cb(rt: usize, l: *mut u8) -> i32 {
    let d = dev(rt);
    let mut k = [0u8; KL2_SIZE];
    let p = k.as_mut_ptr();
    let st = unsafe {
        w32(p, KL2_DEVICE, d.kmt);
        w32(p, KL2_ALLOCATION, r32(l, CBL2_ALLOCATION));
        w32(p, KL2_FLAGS, r32(l, CBL2_FLAGS));
        D3DKMTLock2(p)
    };
    trace(|| format!("callback Lock2 -> {:#x}", st));
    if st < 0 {
        log(format!("callback Lock2 -> {:#x}", st));
        return E_INVALIDARG;
    }
    unsafe { w64(l, CBL2_DATA, r64(p, KL2_DATA)) };
    S_OK
}

unsafe extern "system" fn unlock2_cb(rt: usize, u: *const u8) -> i32 {
    let d = dev(rt);
    let mut k = [0u8; KU2_SIZE];
    let p = k.as_mut_ptr();
    let st = unsafe {
        w32(p, KU2_DEVICE, d.kmt);
        w32(p, KU2_ALLOCATION, r32(u, CBU2_ALLOCATION));
        D3DKMTUnlock2(p)
    };
    trace(|| format!("callback Unlock2 -> {:#x}", st));
    ok(st, E_INVALIDARG)
}

unsafe extern "system" fn submit_command_cb(_rt: usize, c: *const u8) -> i32 {
    let count = unsafe { r32(c, CBSC_BCOUNT) };
    if count > MAX_BROADCAST_CONTEXT {
        return E_INVALIDARG;
    }
    let mut k = [0u8; KSC_SIZE];
    let p = k.as_mut_ptr();
    let primaries = unsafe { r32(c, CBSC_NPRIMARIES) };
    let st = unsafe {
        w64(p, KSC_COMMANDS, r64(c, CBSC_COMMANDS));
        w32(p, KSC_LENGTH, r32(c, CBSC_LENGTH));
        w32(p, KSC_FLAGS, if r32(c, CBSC_FLAGS) & CBSC_FLAG_NULL_RENDERING != 0 { KSC_FLAG_NULL_RENDERING } else { 0 });
        w32(p, KSC_BCOUNT, count);
        for i in 0..count as usize {
            w32(p, KSC_BCONTEXT + i * 4, r64(c, CBSC_BCONTEXT + i * 8) as u32);
        }
        w64(p, KSC_DATA, r64(c, CBSC_DATA));
        w32(p, KSC_DATA_SIZE, r32(c, CBSC_DATA_SIZE));
        w32(p, KSC_NPRIMARIES, primaries);
        for i in 0..primaries.min(MAX_WRITTEN_PRIMARIES) as usize {
            w32(p, KSC_PRIMARIES + i * 4, r32(c, CBSC_PRIMARIES + i * 4));
        }
        D3DKMTSubmitCommand(p)
    };
    let len = unsafe { r32(c, CBSC_LENGTH) };
    trace(|| format!("callback SubmitCommand ({} bytes, {} context(s)) -> {:#x}", len, count, st));
    if st < 0 {
        log(format!("callback SubmitCommand ({} bytes) -> {:#x}", len, st));
    }
    ok(st, E_FAIL)
}

/// Escape's handle is the runtime's adapter (PFND3DDDI_ESCAPECB), not a
/// device; the device, if any, is the structure's hDevice (the runtime's).
unsafe extern "system" fn escape_cb(_adapter: usize, e: *const u8) -> i32 {
    let rt = unsafe { r64(e, CBESC_DEVICE) } as usize;
    let mut k = [0u8; KESC_SIZE];
    let p = k.as_mut_ptr();
    let st = unsafe {
        w32(p, KESC_ADAPTER, KMT_ADAPTER.load(Ordering::Relaxed));
        w32(p, KESC_DEVICE, if rt != 0 { dev(rt).kmt } else { 0 });
        w32(p, KESC_TYPE, KMT_ESCAPE_DRIVERPRIVATE);
        w32(p, KESC_FLAGS, r32(e, CBESC_FLAGS));
        w64(p, KESC_DATA, r64(e, CBESC_DATA));
        w32(p, KESC_DATA_SIZE, r32(e, CBESC_DATA_SIZE));
        w32(p, KESC_CONTEXT, r64(e, CBESC_CONTEXT) as u32);
        D3DKMTEscape(p)
    };
    trace(|| format!("callback Escape -> {:#x}", st));
    if st < 0 {
        log(format!("callback Escape -> {:#x}", st));
    }
    ok(st, E_FAIL)
}

/// The driver signals its monitored fences after its work. Its values may
/// be one value in place of an array (NVIDIA: 0): passed on as given.
unsafe extern "system" fn signal_from_gpu2_cb(_rt: usize, c: *const u8) -> i32 {
    let count = unsafe { r32(c, CBSG2_BCOUNT) };
    if count > MAX_BROADCAST_CONTEXT {
        return E_INVALIDARG;
    }
    let ctx: Vec<u32> = (0..count as usize).map(|i| unsafe { r64(r64(c, CBSG2_BCONTEXTS) as *const u8, i * 8) as u32 }).collect();
    let mut k = [0u8; KSG2_SIZE];
    let p = k.as_mut_ptr();
    let st = unsafe {
        w32(p, KSG2_COUNT, r32(c, CBSG2_COUNT));
        w64(p, KSG2_HANDLES, r64(c, CBSG2_HANDLES));
        w32(p, KSG2_FLAGS, r32(c, CBSG2_FLAGS));
        w32(p, KSG2_BCOUNT, count);
        w64(p, KSG2_BCONTEXTS, ctx.as_ptr() as u64);
        w64(p, KSG2_VALUES, r64(c, CBSG2_VALUES));
        D3DKMTSignalSynchronizationObjectFromGpu2(p)
    };
    trace(|| format!("callback SignalSynchronizationObjectFromGpu2 -> {:#x}", st));
    if st < 0 {
        log(format!("callback SignalSynchronizationObjectFromGpu2 -> {:#x}", st));
    }
    ok(st, E_FAIL)
}

unsafe extern "system" fn wait_from_cpu_cb(rt: usize, c: *const u8) -> i32 {
    let d = dev(rt);
    let mut k = [0u8; KWC_SIZE];
    let p = k.as_mut_ptr();
    let st = unsafe {
        w32(p, KWC_DEVICE, d.kmt);
        w32(p, KWC_COUNT, r32(c, CBWC_COUNT));
        w64(p, KWC_HANDLES, r64(c, CBWC_HANDLES));
        w64(p, KWC_VALUES, r64(c, CBWC_VALUES));
        w64(p, KWC_EVENT, r64(c, CBWC_EVENT));
        w32(p, KWC_FLAGS, r32(c, CBWC_FLAGS));
        D3DKMTWaitForSynchronizationObjectFromCpu(p)
    };
    trace(|| format!("callback WaitForSynchronizationObjectFromCpu -> {:#x}", st));
    if st != 0 {
        log(format!("callback WaitForSynchronizationObjectFromCpu -> {:#x}", st));
    }
    if st == 0 { S_OK } else { E_FAIL }
}

unsafe extern "system" fn wait_from_gpu_cb(_rt: usize, c: *const u8) -> i32 {
    let mut k = [0u8; KWG_SIZE];
    let p = k.as_mut_ptr();
    let st = unsafe {
        w32(p, KWG_CONTEXT, r64(c, CBWG_CONTEXT) as u32);
        w32(p, KWG_COUNT, r32(c, CBWG_COUNT));
        w64(p, KWG_HANDLES, r64(c, CBWG_HANDLES));
        w64(p, KWG_VALUES, r64(c, CBWG_VALUES));
        D3DKMTWaitForSynchronizationObjectFromGpu(p)
    };
    trace(|| format!("callback WaitForSynchronizationObjectFromGpu -> {:#x}", st));
    if st == 0 { S_OK } else { E_FAIL }
}

unsafe extern "system" fn signal_from_cpu_cb(rt: usize, c: *const u8) -> i32 {
    let d = dev(rt);
    let mut k = [0u8; KSC2_SIZE];
    let p = k.as_mut_ptr();
    let st = unsafe {
        w32(p, KSC2_DEVICE, d.kmt);
        w32(p, KSC2_COUNT, r32(c, CBSC2_COUNT));
        w64(p, KSC2_HANDLES, r64(c, CBSC2_HANDLES));
        w64(p, KSC2_VALUES, r64(c, CBSC2_VALUES));
        D3DKMTSignalSynchronizationObjectFromCpu(p)
    };
    trace(|| format!("callback SignalSynchronizationObjectFromCpu -> {:#x}", st));
    ok(st, E_FAIL)
}

/// Allocation priorities: a hint for eviction, which nothing does yet.
unsafe extern "system" fn set_priority_cb(_rt: usize, _p: *const u8) -> i32 {
    S_OK
}

/// An error on a call that returns nothing: kept for the caller to see.
unsafe extern "system" fn set_error_cb(rt: usize, hr: i32) {
    let d = dev(rt);
    d.error = hr;
    d.errors += 1;
    // A query not ready yet isn't worth a line.
    if d.errors <= 20 && hr as u32 != ERR_WAS_STILL_DRAWING {
        log(format!("the driver reports {:#x}", hr));
    }
}

/// The runtime's chance to do deferred work: none here.
unsafe extern "system" fn amortized_cb(_rt: usize) {}

// -----| resources |-----

/// A resource on the driver: its private memory (the handle) and device.
pub struct Res {
    dev: *mut Device,
    mem: Vec<u64>,
    /// Its usage and DDI bind flags: which Map function is its.
    usage: u32,
    bind: u32,
    /// The driver made it (so it's destroyed with it).
    made: bool,
    /// A cube texture (its views are of the cube kind on the driver).
    pub(crate) cube: bool,
    /// The Unmap function of the Map in effect.
    unmap: core::cell::Cell<usize>,
    /// For reading back (Present): a staging copy of subresource 0.
    readback: Option<Box<Res>>,
}

/// What a resource is, in Direct3D 11's terms (the API's flags).
pub struct Desc {
    pub dim: u32,
    pub format: u32,
    pub w: u32,
    pub h: u32,
    /// 3D depth (1 otherwise).
    pub depth: u32,
    pub array: u32,
    pub mips: u32,
    pub samples: [u32; 2],
    pub usage: u32,
    pub bind: u32,
    pub cpu: u32,
    pub misc: u32,
    pub stride: u32,
}

/// D3D11_BIND_* to the DDI's: the same up to depth-stencil, unordered
/// access moved.
fn ddi_bind(b: u32) -> u32 {
    (b & 0x7F) | if b & 0x80 != 0 { DDI_BIND_UNORDERED_ACCESS } else { 0 }
}

fn ddi_cpu(c: u32) -> u32 {
    (if c & 0x10000 != 0 { DDI_CPU_ACCESS_WRITE } else { 0 }) | (if c & 0x20000 != 0 { DDI_CPU_ACCESS_READ } else { 0 })
}

impl Res {
    pub fn h(&self) -> H {
        self.mem.as_ptr() as H
    }

    fn device(&self) -> &mut Device {
        unsafe { &mut *self.dev }
    }

    /// A resource on `d`'s driver. `init`: D3D11_SUBRESOURCE_DATA for each
    /// subresource (the DDI's D3D10_DDIARG_SUBRESOURCE_UP: the same layout).
    pub fn new(d: &mut Device, desc: &Desc, init: *const u8) -> Result<Res, i32> {
        use crate::res::{DIM_BUFFER, DIM_TEXTURE1D, DIM_TEXTURE3D};
        // A cube texture is its own kind of resource on the driver, its
        // array size counting faces (6 a cube), as Direct3D's does.
        let cube = desc.misc & 4 != 0;
        let dim = match desc.dim {
            _ if cube => RES_TEXTURECUBE,
            DIM_BUFFER => RES_BUFFER,
            DIM_TEXTURE1D => RES_TEXTURE1D,
            DIM_TEXTURE3D => RES_TEXTURE3D,
            _ => RES_TEXTURE2D,
        };
        let bc = crate::format::is_bc(desc.format);
        let mut mips = vec![0u8; desc.mips.max(1) as usize * MIPINFO_SIZE];
        for l in 0..desc.mips.max(1) {
            let (w, h, z) = ((desc.w >> l).max(1), (desc.h >> l).max(1), (desc.depth >> l).max(1));
            let (pw, ph) = if bc { ((w + 3) & !3, (h + 3) & !3) } else { (w, h) };
            let m = unsafe { mips.as_mut_ptr().add(l as usize * MIPINFO_SIZE) } as *mut u32;
            for (i, v) in [w, h, z, pw, ph, z].into_iter().enumerate() {
                unsafe { m.add(i).write_unaligned(v) };
            }
        }
        let mut cr = [0u8; CR_SIZE];
        let p = cr.as_mut_ptr();
        unsafe {
            w64(p, CR_MIPS, mips.as_ptr() as u64);
            w64(p, CR_INIT, init as u64);
            w32(p, CR_DIM, dim);
            w32(p, CR_USAGE, desc.usage);
            w32(p, CR_BIND, ddi_bind(desc.bind));
            w32(p, CR_MAP, ddi_cpu(desc.cpu));
            w32(p, CR_MISC, desc.misc & 0xFB);
            w32(p, CR_FORMAT, desc.format);
            w32(p, CR_SAMPLES, desc.samples[0].max(1));
            w32(p, CR_SAMPLES + 4, desc.samples[1]);
            w32(p, CR_MIP_LEVELS, desc.mips.max(1));
            w32(p, CR_ARRAY, desc.array.max(1));
            w32(p, CR_STRIDE, desc.stride);
        }
        let drv = d.drv();
        let size = ddi!(d, DF_CALC_RESOURCE_SIZE, fn(H, *const u8) -> usize, drv, p).ok_or(E_NOTIMPL)?;
        let mut r = Res { dev: d, mem: zeroed(size), usage: desc.usage, bind: ddi_bind(desc.bind), made: false, cube, unmap: core::cell::Cell::new(0), readback: None };
        let h = r.h();
        let what = format!("CreateResource ({}x{} format {} usage {} bind {:#x})", desc.w, desc.h, desc.format, desc.usage, desc.bind);
        d.checked(&what, |d| ddi!(d, DF_CREATE_RESOURCE, fn(H, *const u8, H, H) -> (), drv, p, h, h))?.ok_or(E_NOTIMPL)?;
        r.made = true;
        trace(|| what.clone());
        Ok(r)
    }

    pub fn clear_rtv(view: &View, color: &[f32; 4]) {
        let d = unsafe { &mut *view.dev };
        let drv = d.drv();
        ddi!(d, DF_CLEAR_RTV, fn(H, H, *const f32) -> (), drv, view.h(), color.as_ptr());
    }

    pub fn copy(dst: &Res, src: &Res) {
        let d = dst.device();
        let drv = d.drv();
        ddi!(d, DF_RESOURCE_COPY, fn(H, H, H) -> (), drv, dst.h(), src.h());
    }

    pub fn copy_region(dst: &Res, ds: u32, at: [u32; 3], src: &Res, ss: u32, b: *const u8) {
        let d = dst.device();
        let drv = d.drv();
        ddi!(d, DF_RESOURCE_COPY_REGION, fn(H, H, u32, u32, u32, u32, H, u32, *const u8, u32) -> (), drv, dst.h(), ds, at[0], at[1], at[2], src.h(), ss, b, 0);
    }

    pub fn update(&self, sub: u32, b: *const u8, data: *const u8, pitch: u32, depth_pitch: u32) {
        let d = self.device();
        let drv = d.drv();
        ddi!(d, DF_UPDATE_SUBRESOURCE_UP, fn(H, H, u32, *const u8, *const u8, u32, u32, u32) -> (), drv, self.h(), sub, b, data, pitch, depth_pitch, 0);
    }

    /// The driver's Map and Unmap for this resource and kind of map, as
    /// the runtime picks them: staging, dynamic vertex/index buffers,
    /// dynamic constant buffers, other dynamic resources, or the rest.
    fn map_functions(&self, kind: u32) -> (usize, usize) {
        let ia = self.bind & (DDI_BIND_VERTEX_BUFFER | DDI_BIND_INDEX_BUFFER) != 0;
        match (self.usage, kind) {
            (DDI_USAGE_STAGING, _) => (DF_STAGING_MAP, DF_STAGING_UNMAP),
            (DDI_USAGE_DYNAMIC, DDI_MAP_WRITE_DISCARD) if ia => (DF_DYNAMIC_IA_MAP_DISCARD, DF_DYNAMIC_IA_UNMAP),
            (DDI_USAGE_DYNAMIC, DDI_MAP_WRITE_NOOVERWRITE) if ia => (DF_DYNAMIC_IA_MAP_NO_OVERWRITE, DF_DYNAMIC_IA_UNMAP),
            (DDI_USAGE_DYNAMIC, DDI_MAP_WRITE_DISCARD) if self.bind & DDI_BIND_CONSTANT_BUFFER != 0 => (DF_DYNAMIC_CB_MAP_DISCARD, DF_DYNAMIC_CB_UNMAP),
            (DDI_USAGE_DYNAMIC, DDI_MAP_WRITE_DISCARD) => (DF_DYNAMIC_RESOURCE_MAP_DISCARD, DF_DYNAMIC_RESOURCE_UNMAP),
            _ => (DF_RESOURCE_MAP, DF_RESOURCE_UNMAP),
        }
    }

    /// Map: (data, row pitch, depth pitch), or the error the driver gave.
    pub fn map(&self, sub: u32, kind: u32, flags: u32) -> Result<(*mut u8, u32, u32), i32> {
        let d = self.device();
        let drv = d.drv();
        let mut m = [0u8; MS_SIZE];
        let mp = m.as_mut_ptr();
        let (slot, unmap) = self.map_functions(kind);
        let h = self.h();
        d.checked("Map", |d| ddi!(d, slot, fn(H, H, u32, u32, u32, *mut u8) -> (), drv, h, sub, kind, flags, mp))?.ok_or(E_NOTIMPL)?;
        let data = unsafe { r64(mp, MS_DATA) } as *mut u8;
        if data.is_null() {
            return Err(E_FAIL);
        }
        self.unmap.set(unmap);
        Ok(unsafe { (data, r32(mp, MS_ROW), r32(mp, MS_DEPTH)) })
    }

    pub fn unmap(&self, sub: u32) {
        let d = self.device();
        let drv = d.drv();
        let slot = self.unmap.replace(0);
        if slot != 0 {
            ddi!(d, slot, fn(H, H, u32) -> (), drv, self.h(), sub);
        }
    }

    /// Subresource 0 as 0xAARRGGBB texels (the GPU's copy into a staging
    /// texture, read by the CPU), for Present.
    pub fn read_argb(&mut self, format: u32, w: u32, h: u32) -> Option<Vec<u32>> {
        if self.readback.is_none() {
            let desc = Desc {
                dim: crate::res::DIM_TEXTURE2D,
                format,
                w,
                h,
                depth: 1,
                array: 1,
                mips: 1,
                samples: [1, 0],
                usage: DDI_USAGE_STAGING,
                bind: 0,
                cpu: 0x20000,
                misc: 0,
                stride: 0,
            };
            self.readback = Some(Box::new(Res::new(self.device(), &desc, core::ptr::null()).ok()?));
        }
        let rb = self.readback.as_ref().unwrap();
        Res::copy_region(rb, 0, [0, 0, 0], self, 0, core::ptr::null());
        self.device().flush();
        let (data, pitch, _) = rb.map(0, DDI_MAP_READ, 0).ok()?;
        let rows = crate::format::rows(format, h) as usize;
        let src = unsafe { core::slice::from_raw_parts(data, pitch as usize * rows) };
        let px = crate::format::decode(format, w, h, src, pitch);
        rb.unmap(0);
        Some(px)
    }
}

impl Drop for Res {
    fn drop(&mut self) {
        self.readback = None;
        if !self.made {
            return;
        }
        let h = self.h();
        let mem = core::mem::take(&mut self.mem);
        let d = unsafe { &mut *self.dev };
        d.retire(h, DF_DESTROY_RESOURCE, mem, 0);
    }
}

mod pipe;
pub use pipe::*;
