// =============================================================================
// VEILOS: D3DKMT for programs (WDDM_DESIGN.md, stage W5a)
// =============================================================================
//
// What gdi32's D3DKMT* functions stand on: VEIL_D3DKMT(op, args*), `args`
// being that call's Windows structure with its layout unchanged, so gdi32
// passes the caller's pointer through. This is how a user-mode display
// driver (NVIDIA's nvldumdx.dll / nvwgf2umx.dll) and the D3D runtime under
// it reach the adapter: enumerate and open adapters, ask what they are and
// which user-mode driver goes with them, and pass driver-private escapes.
//
// Adapter handles are per process (`HANDLES`), dropped when it ends. The
// caller's structure and the private data in it are copied to kernel
// buffers before the driver sees them and copied back afterwards.
//
// W5a was adapter-level calls; W5b adds programs' devices and contexts
// (below). Allocations and submission come next.

use alloc::{format, string::String, vec, vec::Vec};
use spin::Mutex;

use nt_abi::{kmt, status, NtStatus};

use super::{ddi, note, wr, Ddi, ADAPTERS, STATUS_NOT_SUPPORTED};
use crate::nt::file::{out_ok, ptr_ok};
use crate::nt::ntos::ke;
use crate::sched::process::Process;

pub const DDI_ESCAPE: Ddi = Ddi(0, 0x110);

// KMTQUERYADAPTERINFOTYPE (d3dkmthk.h).
const KMTQAITYPE_UMDRIVERPRIVATE: u32 = 0;
const KMTQAITYPE_UMDRIVERNAME: u32 = 1;
const KMTQAITYPE_UMOPENGLINFO: u32 = 2;
const KMTQAITYPE_GETSEGMENTSIZE: u32 = 3;
const KMTQAITYPE_ADAPTERADDRESS: u32 = 6;
const KMTQAITYPE_ADAPTERREGISTRYINFO: u32 = 8;
const KMTQAITYPE_DRIVERVERSION: u32 = 0xD;
const KMTQAITYPE_ADAPTERTYPE: u32 = 0xF;
const KMTQAITYPE_PHYSICALADAPTERCOUNT: u32 = 0x1E;
const KMTQAITYPE_WDDM_2_7_CAPS: u32 = 0x46;
// DXGK_QUERYADAPTERINFOTYPE.
const DXGKQAITYPE_UMDRIVERPRIVATE: u32 = 0;
// D3DKMT_ESCAPETYPE.
const D3DKMT_ESCAPE_DRIVERPRIVATE: u32 = 0;

/// The most private data a call may carry (NVIDIA's are a few KB).
pub(super) const MAX_PRIVATE: usize = 1 << 20;

/// Open adapter handles: (process, handle, adapter id).
static HANDLES: Mutex<Vec<(u32, u32, usize)>> = Mutex::new(Vec::new());
static NEXT: Mutex<u32> = Mutex::new(0);

/// An adapter's LUID, which stays the same while VEILOS runs.
fn luid(id: usize) -> u64 {
    0x0001_0000 | id as u64
}

/// The adapters programs see: started ones, with their LUID and number of
/// sources.
fn adapters() -> Vec<(usize, u32)> {
    ADAPTERS.lock().iter().filter(|a| a.started).map(|a| (a.id, a.sources.max(1))).collect()
}

fn open(pid: u32, id: usize) -> u32 {
    let h = new_handle();
    HANDLES.lock().push((pid, h, id));
    h
}

fn adapter_of(pid: u32, h: u32) -> Option<usize> {
    HANDLES.lock().iter().find(|e| e.0 == pid && e.1 == h).map(|e| e.2)
}

/// A process ended: its adapter handles go.
pub fn process_exited(pid: u32, code: Option<i32>) {
    // Quick for the many programs that never made a device.
    if PROCESSES.lock().iter().any(|p| p.pid == pid) {
        destroy_where(|p, _| p != pid);
    }
    let had_device = {
        let mut list = MADE_DEVICES.lock();
        let had = list.contains(&pid);
        list.retain(|&p| p != pid);
        had
    };
    if had_device {
        match code {
            Some(c) => crate::serial_println!("[D3DKMT] pid {} ended, exit code {:#010x}", pid, c as u32),
            None => crate::serial_println!("[D3DKMT] pid {} ended", pid),
        }
        // What the driver said about the program's device is on disk even
        // if the system goes down before a driver unload saves it. On a
        // thread of its own: the exit path may hold locks the save needs.
        crate::sched::kthread::spawn("D3D device log save", || {
            crate::task::terminal::save_kernel_log_now("after a program that used D3D ended");
            crate::sched::kthread::exit_current();
        });
    }
    HANDLES.lock().retain(|e| e.0 != pid);
}

/// The caller's structure, copied in (`len` bytes at `p`).
pub(super) fn read_args(p: u64, len: usize) -> Option<Vec<u8>> {
    if !ptr_ok(p, len) {
        return None;
    }
    let mut v = vec![0u8; len];
    crate::arch::smp::user_access(|| unsafe { core::ptr::copy_nonoverlapping(p as *const u8, v.as_mut_ptr(), len) });
    Some(v)
}

pub(super) fn write_user(p: u64, data: &[u8]) -> bool {
    if !out_ok(p, data.len()) {
        return false;
    }
    crate::arch::smp::user_access(|| unsafe { core::ptr::copy_nonoverlapping(data.as_ptr(), p as *mut u8, data.len()) });
    true
}

pub(super) fn u32_at(b: &[u8], o: usize) -> u32 {
    u32::from_le_bytes(b[o..o + 4].try_into().unwrap())
}
pub(super) fn u64_at(b: &[u8], o: usize) -> u64 {
    u64::from_le_bytes(b[o..o + 8].try_into().unwrap())
}
pub(super) fn put32(b: &mut [u8], o: usize, v: u32) {
    b[o..o + 4].copy_from_slice(&v.to_le_bytes());
}
pub(super) fn put64(b: &mut [u8], o: usize, v: u64) {
    b[o..o + 8].copy_from_slice(&v.to_le_bytes());
}

/// VEIL_D3DKMT(op, args*): see nt_abi.
pub fn call(proc: &Process, op: u64, args: u64) -> NtStatus {
    let pid = proc.pid as u32;
    // A system call runs with interrupts off; the driver is called at
    // PASSIVE_LEVEL, where Windows has them on. A driver that waits there
    // for its interrupt, a DPC or a timer would otherwise spin on this CPU
    // for good, and the CPUs that need it next would stop with it. (Ring 0
    // is never preempted, so nothing else changes.)
    let was_on = x86_64::instructions::interrupts::are_enabled();
    x86_64::instructions::interrupts::enable();
    // From its first call, the program's run is saved (when it ends too).
    {
        let mut used = MADE_DEVICES.lock();
        if !used.contains(&pid) {
            used.push(pid);
        }
    }
    start_log_saves();
    {
        use core::sync::atomic::Ordering;
        CALL_CPU.store(crate::arch::smp::cpu_index() as u64 + 1, Ordering::Relaxed);
        CALL_OP.store(op, Ordering::Relaxed);
        CALL_SINCE.store(crate::arch::time::now_ms(), Ordering::Release);
    }
    let r = dispatch(pid, op, args);
    CALL_CPU.store(0, core::sync::atomic::Ordering::Release);
    if !was_on {
        x86_64::instructions::interrupts::disable();
    }
    if proc.trace_syscalls.load(core::sync::atomic::Ordering::Relaxed) || r < 0 {
        crate::serial_println!("[D3DKMT] pid {}: op {} -> {:#x}", pid, op, r as u32);
    }
    r
}

fn dispatch(pid: u32, op: u64, args: u64) -> NtStatus {
    match op {
        kmt::ENUM_ADAPTERS2 => enum_adapters(pid, args, 0x10, 0, 8),
        kmt::ENUM_ADAPTERS3 => enum_adapters(pid, args, 0x18, 8, 0x10),
        kmt::OPEN_ADAPTER_FROM_LUID => open_from_luid(pid, args),
        kmt::CLOSE_ADAPTER => close_adapter(pid, args),
        kmt::QUERY_ADAPTER_INFO => query_adapter_info(pid, args),
        kmt::ESCAPE => escape(pid, args),
        kmt::OPEN_ADAPTER_FROM_GDI_DISPLAY_NAME => open_from_display_name(pid, args),
        kmt::OPEN_ADAPTER_FROM_DEVICE_NAME => open_from_device_name(pid, args),
        kmt::CREATE_DEVICE => create_device(pid, args),
        kmt::DESTROY_DEVICE => destroy_device(pid, args),
        kmt::CREATE_CONTEXT_VIRTUAL => create_context_virtual(pid, args),
        kmt::DESTROY_CONTEXT => destroy_context(pid, args),
        kmt::CREATE_PAGING_QUEUE => create_paging_queue(pid, args),
        kmt::DESTROY_PAGING_QUEUE => destroy_paging_queue(pid, args),
        kmt::CREATE_SYNC_OBJECT => create_sync_object(pid, args),
        kmt::CREATE_SYNC_OBJECT2 => create_sync_object2(pid, args),
        kmt::DESTROY_SYNC_OBJECT => destroy_sync_object(pid, args),
        kmt::CREATE_ALLOCATION => super::allocation::create(pid, args, false),
        kmt::CREATE_ALLOCATION2 => super::allocation::create(pid, args, true),
        kmt::DESTROY_ALLOCATION => super::allocation::destroy(pid, args),
        kmt::MAP_GPU_VA => super::allocation::map_gpu_va(pid, args),
        kmt::RESERVE_GPU_VA => super::allocation::reserve_gpu_va(pid, args),
        kmt::FREE_GPU_VA => super::allocation::free_gpu_va(pid, args),
        kmt::MAKE_RESIDENT => super::allocation::make_resident(pid, args),
        kmt::EVICT => super::allocation::evict(pid, args),
        kmt::LOCK2 => super::allocation::lock2(pid, args),
        kmt::UNLOCK2 => super::allocation::unlock2(pid, args),
        kmt::SUBMIT_COMMAND => super::submit::submit_command(pid, args),
        kmt::SIGNAL_SYNC_FROM_GPU2 => signal_from_gpu2(pid, args),
        kmt::WAIT_SYNC_FROM_CPU => wait_from_cpu(pid, args),
        kmt::WAIT_SYNC_FROM_GPU => wait_from_gpu(pid, args),
        kmt::SIGNAL_SYNC_FROM_CPU => signal_from_cpu(pid, args),
        _ => status::INVALID_PARAMETER,
    }
}

/// D3DKMT_ENUMADAPTERS2 / 3: NumAdapters at `num`, pAdapters at `list`
/// (D3DKMT_ADAPTERINFO, 0x14 bytes each: hAdapter, AdapterLuid,
/// NumOfSources, bPrecisePresentRegionsPreferred). No list: just the
/// count. Each adapter listed is opened, as Windows does.
fn enum_adapters(pid: u32, p: u64, size: usize, num: usize, list: usize) -> NtStatus {
    let Some(mut a) = read_args(p, size) else { return status::ACCESS_VIOLATION };
    let found = adapters();
    let room = u32_at(&a, num) as usize;
    let out = u64_at(&a, list);
    put32(&mut a, num, found.len() as u32);
    if out != 0 {
        if room < found.len() {
            write_user(p, &a);
            return status::BUFFER_TOO_SMALL;
        }
        if !out_ok(out, found.len() * 0x14) {
            return status::ACCESS_VIOLATION;
        }
        let mut infos = vec![0u8; found.len() * 0x14];
        for (i, &(id, sources)) in found.iter().enumerate() {
            let e = &mut infos[i * 0x14..];
            put32(e, 0, open(pid, id));
            put64(e, 4, luid(id));
            put32(e, 0xC, sources);
        }
        write_user(out, &infos);
    }
    write_user(p, &a);
    status::SUCCESS
}

/// D3DKMT_OPENADAPTERFROMLUID: AdapterLuid 0, hAdapter (out) 8.
fn open_from_luid(pid: u32, p: u64) -> NtStatus {
    let Some(mut a) = read_args(p, 0xC) else { return status::ACCESS_VIOLATION };
    let want = u64_at(&a, 0);
    let Some(&(id, _)) = adapters().iter().find(|e| luid(e.0) == want) else { return status::INVALID_PARAMETER };
    put32(&mut a, 8, open(pid, id));
    write_user(p, &a);
    status::SUCCESS
}

/// D3DKMT_OPENADAPTERFROMGDIDISPLAYNAME: DeviceName (WCHAR[32]) 0,
/// hAdapter 0x40, AdapterLuid 0x44, VidPnSourceId 0x4C (out). \\.\DISPLAYn
/// is the nth adapter's first source.
fn open_from_display_name(pid: u32, p: u64) -> NtStatus {
    let Some(mut a) = read_args(p, 0x50) else { return status::ACCESS_VIOLATION };
    let name: String = char::decode_utf16((0..32).map(|i| u16::from_le_bytes([a[i * 2], a[i * 2 + 1]])).take_while(|&c| c != 0))
        .map(|c| c.unwrap_or('?'))
        .collect();
    let n = name.to_ascii_uppercase().strip_prefix(r"\\.\DISPLAY").and_then(|d| d.parse::<usize>().ok()).unwrap_or(0);
    let found = adapters();
    let Some(&(id, _)) = n.checked_sub(1).and_then(|i| found.get(i)) else { return status::INVALID_PARAMETER };
    put32(&mut a, 0x40, open(pid, id));
    put64(&mut a, 0x44, luid(id));
    put32(&mut a, 0x4C, 0);
    write_user(p, &a);
    status::SUCCESS
}

/// D3DKMT_OPENADAPTERFROMDEVICENAME: pDeviceName 0, hAdapter 8,
/// AdapterLuid 0xC (out). The name is a device interface path; VEILOS
/// gives the adapter whose PCI IDs it names, else the first.
fn open_from_device_name(pid: u32, p: u64) -> NtStatus {
    let Some(mut a) = read_args(p, 0x14) else { return status::ACCESS_VIOLATION };
    let name = read_wide(u64_at(&a, 0), 512).unwrap_or_default().to_ascii_uppercase();
    let found = adapters();
    let pick = found
        .iter()
        .find(|&&(id, _)| pci_of(id).is_some_and(|(v, d, ..)| name.contains(&format!("VEN_{:04X}&DEV_{:04X}", v, d))))
        .or(found.first());
    let Some(&(id, _)) = pick else { return status::INVALID_PARAMETER };
    put32(&mut a, 8, open(pid, id));
    put64(&mut a, 0xC, luid(id));
    write_user(p, &a);
    status::SUCCESS
}

/// D3DKMT_CLOSEADAPTER: hAdapter 0.
fn close_adapter(pid: u32, p: u64) -> NtStatus {
    let Some(a) = read_args(p, 4) else { return status::ACCESS_VIOLATION };
    let h = u32_at(&a, 0);
    let mut list = HANDLES.lock();
    match list.iter().position(|e| e.0 == pid && e.1 == h) {
        Some(i) => {
            list.remove(i);
            status::SUCCESS
        }
        None => status::INVALID_HANDLE,
    }
}

/// A NUL-terminated UTF-16 string in user memory, up to `max` units.
fn read_wide(p: u64, max: usize) -> Option<String> {
    if p == 0 {
        return None;
    }
    let mut out = String::new();
    for i in 0..max {
        let at = p + 2 * i as u64;
        if !ptr_ok(at, 2) {
            return None;
        }
        let c = crate::arch::smp::user_access(|| unsafe { (at as *const u16).read_unaligned() });
        if c == 0 {
            break;
        }
        out.push(char::from_u32(c as u32).unwrap_or('?'));
    }
    Some(out)
}

/// The adapter's PCI vendor, device, bus, device number, function.
fn pci_of(id: usize) -> Option<(u16, u16, u8, u8, u8)> {
    let pdo = super::with_adapter(id, |a| a.pdo)?;
    crate::nt::ntos::pnp::with_device(pdo as *mut u8, |d| (d.pci.vendor_id, d.pci.device_id, d.pci.bus, d.pci.device, d.pci.function))
}

/// The adapter's driver key (Control\Class\{display}\nnnn), where its
/// .inf put UserModeDriverName and the like.
fn driver_key(id: usize) -> Option<String> {
    let pdo = super::with_adapter(id, |a| a.pdo)?;
    crate::nt::ntos::pnp::with_device(pdo as *mut u8, |d| crate::nt::ntos::pnp::driver_key(d))
}

/// A string or multi-string value of the driver key: its strings.
fn driver_strings(id: usize, name: &str) -> Vec<String> {
    let Some((kind, data)) = driver_key(id).and_then(|k| crate::nt::registry::kernel_get(&k, name)) else { return Vec::new() };
    if !matches!(kind, 1 | 2 | 7) {
        return Vec::new();
    }
    let units: Vec<u16> = data.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
    units
        .split(|&c| c == 0)
        .filter(|s| !s.is_empty())
        .map(|s| char::decode_utf16(s.iter().copied()).map(|c| c.unwrap_or('?')).collect())
        .collect()
}

fn driver_dword(id: usize, name: &str) -> Option<u32> {
    let (kind, data) = driver_key(id).and_then(|k| crate::nt::registry::kernel_get(&k, name))?;
    (kind == 4 && data.len() >= 4).then(|| u32::from_le_bytes(data[0..4].try_into().unwrap()))
}

/// A path the .inf gave (its package directory being a VEILOS path, as
/// `/tests/x.dll`) as programs name it: C:\tests\x.dll.
fn windows_path(p: &str) -> String {
    let p = p.replace('/', "\\");
    if p.starts_with('\\') && !p.starts_with("\\\\") && !p.starts_with("\\SystemRoot") {
        format!("C:{}", p)
    } else if let Some(rest) = p.strip_prefix("\\SystemRoot") {
        format!("C:\\Windows{}", rest)
    } else {
        p
    }
}

/// `s` as UTF-16 into `out` (NUL-terminated, cut to fit).
fn put_wide(out: &mut [u8], s: &str) {
    let room = out.len() / 2;
    for (i, u) in s.encode_utf16().take(room.saturating_sub(1)).chain(core::iter::once(0)).enumerate() {
        out[i * 2..i * 2 + 2].copy_from_slice(&u.to_le_bytes());
    }
}

/// D3DKMT_QUERYADAPTERINFO: hAdapter 0, Type 4, pPrivateDriverData 8,
/// PrivateDriverDataSize 0x10.
fn query_adapter_info(pid: u32, p: u64) -> NtStatus {
    let Some(a) = read_args(p, 0x18) else { return status::ACCESS_VIOLATION };
    let Some(id) = adapter_of(pid, u32_at(&a, 0)) else { return status::INVALID_HANDLE };
    let (kind, data, size) = (u32_at(&a, 4), u64_at(&a, 8), u32_at(&a, 0x10) as usize);
    if size > MAX_PRIVATE {
        return status::INVALID_PARAMETER;
    }
    let Some(mut buf) = read_args(data, size) else { return status::ACCESS_VIOLATION };
    let need = |n: usize| if size < n { Err(status::INVALID_PARAMETER) } else { Ok(()) };
    let r: Result<(), NtStatus> = (|| match kind {
        KMTQAITYPE_UMDRIVERPRIVATE => {
            // The driver's own data for its user-mode half (caps, sizes):
            // the caller's buffer goes in as the input too.
            let mut input = buf.clone();
            let st = super::query_adapter_info(id, DXGKQAITYPE_UMDRIVERPRIVATE, &mut input, &mut buf);
            note(id, format!("program asked UMDRIVERPRIVATE ({} bytes): {:#x}", size, st as u32));
            if st < 0 { Err(st) } else { Ok(()) }
        }
        KMTQAITYPE_UMDRIVERNAME => {
            // D3DKMT_UMDFILENAMEINFO: Version 0 (KMTUMDVERSION: DX9 0,
            // DX10 1, DX11 2, DX12 3), UmdFileName (WCHAR[260]) 4. The
            // .inf's UserModeDriverName lists one per version.
            need(0x20C)?;
            let names = driver_strings(id, "UserModeDriverName");
            let v = u32_at(&buf, 0) as usize;
            let Some(n) = names.get(v).or(names.last()) else {
                note(id, format!("program asked the user-mode driver (version {}): none in the driver key", v));
                return Err(status::OBJECT_NAME_NOT_FOUND);
            };
            let path = windows_path(n);
            note(id, format!("program asked the user-mode driver (version {}): {}", v, path));
            put_wide(&mut buf[4..0x20C], &path);
            Ok(())
        }
        KMTQAITYPE_UMOPENGLINFO => {
            // D3DKMT_OPENGLINFO: UmdOpenGlIcdFileName (WCHAR[260]) 0,
            // Version 0x208, Flags 0x20C.
            need(0x210)?;
            let Some(n) = driver_strings(id, "OpenGLDriverName").into_iter().next() else { return Err(status::OBJECT_NAME_NOT_FOUND) };
            put_wide(&mut buf[0..0x208], &windows_path(&n));
            put32(&mut buf, 0x208, driver_dword(id, "OpenGLVersion").unwrap_or(0));
            put32(&mut buf, 0x20C, driver_dword(id, "OpenGLFlags").unwrap_or(0));
            Ok(())
        }
        KMTQAITYPE_GETSEGMENTSIZE => {
            // D3DKMT_SEGMENTSIZEINFO: DedicatedVideoMemorySize 0,
            // DedicatedSystemMemorySize 8, SharedSystemMemorySize 0x10.
            need(0x18)?;
            let (video, shared) = super::with_adapter(id, |a| {
                a.segments.iter().fold((0u64, 0u64), |(v, s), g| if g.flags & 1 != 0 { (v, s + g.size) } else { (v + g.size, s) })
            })
            .unwrap_or((0, 0));
            put64(&mut buf, 0, video);
            put64(&mut buf, 8, 0);
            put64(&mut buf, 0x10, shared);
            Ok(())
        }
        KMTQAITYPE_ADAPTERADDRESS => {
            // D3DKMT_ADAPTERADDRESS: BusNumber, DeviceNumber, FunctionNumber.
            need(0xC)?;
            let (_, _, b, d, f) = pci_of(id).ok_or(status::INVALID_PARAMETER)?;
            put32(&mut buf, 0, b as u32);
            put32(&mut buf, 4, d as u32);
            put32(&mut buf, 8, f as u32);
            Ok(())
        }
        KMTQAITYPE_ADAPTERREGISTRYINFO => {
            // D3DKMT_ADAPTERREGISTRYINFO: AdapterString, BiosString,
            // DacType, ChipType (WCHAR[260] each).
            need(0x820)?;
            buf[..0x820].fill(0);
            let desc = driver_strings(id, "DriverDesc").into_iter().next().unwrap_or_default();
            put_wide(&mut buf[0..0x208], &desc);
            put_wide(&mut buf[0x618..0x820], &desc);
            Ok(())
        }
        KMTQAITYPE_DRIVERVERSION => {
            // D3DKMT_DRIVERVERSION: KMT_DRIVERVERSION_WDDM_x_y = x*1000 +
            // y*100, from DRIVERCAPS.WDDMVersion (0xXY00).
            need(4)?;
            let (w, display_only) = super::with_adapter(id, |a| (a.wddm_version, a.display_only)).unwrap_or((0, true));
            let w = if display_only || w == 0 { 0x1200 } else { w };
            put32(&mut buf, 0, (w >> 12) * 1000 + ((w >> 8) & 0xF) * 100 + ((w >> 4) & 0xF) * 10);
            Ok(())
        }
        KMTQAITYPE_ADAPTERTYPE => {
            // D3DKMT_ADAPTERTYPE: RenderSupported 0, DisplaySupported 1,
            // PostDevice 3.
            need(4)?;
            let (render, post) = super::with_adapter(id, |a| (!a.display_only, a.post.is_some())).unwrap_or((false, false));
            put32(&mut buf, 0, render as u32 | 2 | (post as u32) << 3);
            Ok(())
        }
        KMTQAITYPE_PHYSICALADAPTERCOUNT => {
            need(4)?;
            put32(&mut buf, 0, 1);
            Ok(())
        }
        KMTQAITYPE_WDDM_2_7_CAPS => {
            need(4)?;
            put32(&mut buf, 0, 0);
            Ok(())
        }
        _ => {
            note(id, format!("program asked adapter info type {:#x} ({} bytes): not done", kind, size));
            Err(status::INVALID_PARAMETER)
        }
    })();
    if let Err(s) = r {
        return s;
    }
    write_user(data, &buf);
    status::SUCCESS
}

/// D3DKMT_ESCAPE: hAdapter 0, hDevice 4, Type 8, Flags 0xC,
/// pPrivateDriverData 0x10, PrivateDriverDataSize 0x18, hContext 0x1C.
/// Driver-private escapes go to DxgkDdiEscape (DXGKARG_ESCAPE: hDevice 0,
/// Flags 8, pPrivateDriverData 0x10, PrivateDriverDataSize 0x18, hContext
/// 0x20), with the data in a kernel buffer.
fn escape(pid: u32, p: u64) -> NtStatus {
    let Some(a) = read_args(p, 0x20) else { return status::ACCESS_VIOLATION };
    let Some(id) = adapter_of(pid, u32_at(&a, 0)) else { return status::INVALID_HANDLE };
    let (device, kind, flags, data, size, context) = (u32_at(&a, 4), u32_at(&a, 8), u32_at(&a, 0xC), u64_at(&a, 0x10), u32_at(&a, 0x18) as usize, u32_at(&a, 0x1C));
    if kind != D3DKMT_ESCAPE_DRIVERPRIVATE {
        note(id, format!("program escape type {} device {:#x} context {:#x}: not done", kind, device, context));
        return STATUS_NOT_SUPPORTED;
    }
    // The driver's own device and context, if the escape names them.
    let driver_device = match device {
        0 => 0,
        h => match DEVICES.lock().iter().find(|d| d.pid == pid && d.handle == h && d.adapter == id) {
            Some(d) => d.driver,
            None => return status::INVALID_HANDLE,
        },
    };
    let driver_context = match context {
        0 => 0,
        h => match CONTEXTS.lock().iter().find(|c| c.pid == pid && c.handle == h && c.adapter == id) {
            Some(c) => c.driver,
            None => return status::INVALID_HANDLE,
        },
    };
    if size > MAX_PRIVATE {
        return status::INVALID_PARAMETER;
    }
    let Some(mut buf) = read_args(data, size) else { return status::ACCESS_VIOLATION };
    let (f, ctx) = ddi(id, DDI_ESCAPE);
    if f == 0 {
        return STATUS_NOT_SUPPORTED;
    }
    let mut args = [0u8; 0x30];
    unsafe {
        let q = args.as_mut_ptr();
        wr::<u64>(q, 0, driver_device);
        wr::<u32>(q, 8, flags);
        wr::<u64>(q, 0x10, if size == 0 { 0 } else { buf.as_mut_ptr() as u64 });
        wr::<u32>(q, 0x18, size as u32);
        wr::<u64>(q, 0x20, driver_context);
    }
    let f: extern "win64" fn(u64, *const u8) -> NtStatus = unsafe { core::mem::transmute(f) };
    let st = f(ctx, args.as_ptr());
    ke::set_irql(0);
    crate::serial_println!("[D3DKMT] adapter {}: escape ({} bytes, flags {:#x}, device {:#x}, context {:#x}) -> {:#x}", id, size, flags, device, context, st as u32);
    if st >= 0 {
        write_user(data, &buf);
    }
    st
}

// -----| Devices and contexts (W5b) |-----
//
// A program's device belongs to its process's object in the driver
// (DxgkDdiCreateProcess, WDDM 2), made with its first device on that
// adapter and destroyed with its last. Contexts belong to a device. All go
// when the program ends or the adapter stops, contexts first.
//
// Layouts (d3dkmthk.h, checked against the WDK):
//   D3DKMT_CREATEDEVICE (0x40): hAdapter 0, Flags 8, hDevice 0xC (out), then
//     the WDDM 1 command buffer and lists (out, none for WDDM 2): pointers
//     at 0x10, 0x20, 0x30 and sizes at 0x18, 0x28, 0x38.
//   D3DKMT_DESTROYDEVICE / D3DKMT_DESTROYCONTEXT (4): the handle.
//   D3DKMT_CREATECONTEXTVIRTUAL (0x28): hDevice 0, NodeOrdinal 4,
//     EngineAffinity 8, Flags 0xC (D3DDDI_CREATECONTEXTFLAGS),
//     pPrivateDriverData 0x10, PrivateDriverDataSize 0x18, ClientHint 0x1C,
//     hContext 0x20 (out).

/// A program's process object in a driver.
struct DriverProcess {
    pid: u32,
    adapter: usize,
    /// dxgkrnl's handle for it, as the driver sees it.
    dxgk: u64,
    /// The driver's (0: a driver without DxgkDdiCreateProcess).
    kmd: u64,
}

struct Device {
    pid: u32,
    handle: u32,
    adapter: usize,
    /// dxgkrnl's handle for it (the driver's callbacks name it) and its
    /// process object's.
    dxgk: u64,
    process: u64,
    driver: u64,
}

struct Context {
    pid: u32,
    handle: u32,
    device: u32,
    adapter: usize,
    dxgk: u64,
    driver: u64,
    /// Its node, and the private data size its DMA buffers carry
    /// (DxgkDdiCreateContext).
    node: u32,
    private: u32,
}

/// The process object (dxgkrnl's handle) of a program's context.
pub(super) fn context_process(pid: u32, handle: u32) -> Option<u64> {
    let device = CONTEXTS.lock().iter().find(|c| c.pid == pid && c.handle == handle).map(|c| c.device)?;
    DEVICES.lock().iter().find(|d| d.pid == pid && d.handle == device).map(|d| d.process)
}

/// A program's context: (adapter, the driver's context, node, private data
/// size).
/// dxgkrnl's handles for a program's context and its device.
pub(super) fn context_handles(pid: u32, handle: u32) -> Option<(u64, u64)> {
    let (dxgk, device) = CONTEXTS.lock().iter().find(|c| c.pid == pid && c.handle == handle).map(|c| (c.dxgk, c.device))?;
    let device = DEVICES.lock().iter().find(|d| d.pid == pid && d.handle == device).map(|d| d.dxgk)?;
    Some((dxgk, device))
}

pub(super) fn context_info(pid: u32, handle: u32) -> Option<(usize, u64, u32, u32)> {
    CONTEXTS.lock().iter().find(|c| c.pid == pid && c.handle == handle).map(|c| (c.adapter, c.driver, c.node, c.private))
}

static PROCESSES: Mutex<Vec<DriverProcess>> = Mutex::new(Vec::new());

/// The driver's process object (DxgkDdiCreateProcess's) for dxgkrnl's
/// process handle `dxgk` on adapter `id`: what the driver's own calls
/// (BuildPagingBuffer's hProcess) name. None: no such process, or a
/// driver without process objects.
pub(super) fn kmd_process(id: usize, dxgk: u64) -> Option<u64> {
    PROCESSES.lock().iter().find(|p| p.adapter == id && p.dxgk == dxgk && p.kmd != 0).map(|p| p.kmd)
}
static DEVICES: Mutex<Vec<Device>> = Mutex::new(Vec::new());
static CONTEXTS: Mutex<Vec<Context>> = Mutex::new(Vec::new());
/// The driver's handles for dxgkrnl's objects: distinct, never 0.
static NEXT_DXGK: Mutex<u64> = Mutex::new(0);
/// dxgkrnl's device and context handles -> their process object's handle,
/// recorded before the driver is asked to make them (it may call back
/// about them while it does).
static OWNERS: Mutex<Vec<(u64, u64)>> = Mutex::new(Vec::new());
/// Programs that have called D3DKMT (the log is saved when they end).
static MADE_DEVICES: Mutex<Vec<u32>> = Mutex::new(Vec::new());
/// The log-saving thread is running.
static SAVING: core::sync::atomic::AtomicBool = core::sync::atomic::AtomicBool::new(false);
/// The D3DKMT call in progress: its CPU + 1 (0: none), op and start (ms).
static CALL_CPU: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);
static CALL_OP: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);
static CALL_SINCE: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);
/// A call this long is stuck: where its CPU is gets sampled and logged.
const STUCK_MS: u64 = 8_000;

/// The saver, on a CPU of its own: a D3DKMT call stuck past STUCK_MS is
/// sampled (the watchdog's NMI: where the driver is, at what IRQL, its
/// functions on the stack), every save.
fn sample_stuck_call() {
    use core::sync::atomic::Ordering;
    let cpu = CALL_CPU.load(Ordering::Acquire);
    if cpu == 0 {
        return;
    }
    let ms = crate::arch::time::now_ms().saturating_sub(CALL_SINCE.load(Ordering::Acquire));
    if ms < STUCK_MS {
        return;
    }
    let cpu = (cpu - 1) as usize;
    let op = CALL_OP.load(Ordering::Relaxed);
    match crate::sys::watchdog::sample_cpu(cpu) {
        Some((rip, irql, flags, frames)) => {
            let mut at = String::new();
            let _ = crate::nt::ntos::seh::write_address(&mut at, rip);
            let mut on = String::new();
            for f in frames {
                on.push(' ');
                let _ = crate::nt::ntos::seh::write_address(&mut on, f);
            }
            crate::serial_println!(
                "[D3DKMT] op {} has run {} s on CPU {}: at {}, IRQL {}, interrupts {}; on its stack:{}",
                op, ms / 1000, cpu, at, irql, if flags & (1 << 9) != 0 { "on" } else { "off" }, on
            );
            let (rsp, words) = crate::sys::watchdog::sampled_stack();
            let mut w = String::new();
            for v in words.iter().take(48) {
                let _ = core::fmt::Write::write_fmt(&mut w, format_args!(" {:x}", v));
            }
            crate::serial_println!("[D3DKMT]   its stack from {:#x}:{}", rsp, w);
        }
        None => crate::serial_println!("[D3DKMT] op {} has run {} s on CPU {}: it didn't answer a sample", op, ms / 1000, cpu),
    }
}

/// While any program has a D3D device, save the kernel log every 3 s
/// when it has grown: a driver call that never comes back (or takes the
/// system down) still leaves what led up to it on disk.
fn start_log_saves() {
    use core::sync::atomic::Ordering;
    if SAVING.swap(true, Ordering::AcqRel) {
        return;
    }
    // Not on the program's CPU (a call stuck there would starve it: ring 0
    // isn't preempted), nor the last one, where drivers load and their
    // interrupts and DPCs run, nor the desktop's.
    let here = crate::arch::smp::cpu_index();
    let online = crate::arch::smp::CPU_ONLINE.load(Ordering::Acquire);
    let last = 63 - online.leading_zeros() as usize;
    let cpu = (1..last).find(|&c| c != here && online & (1 << c) != 0).unwrap_or(0);
    crate::sched::kthread::spawn_on(cpu, "D3D log saves", || {
        let mut saved = 0usize;
        loop {
            let wait = -30_000_000i64; // 3 s, in 100 ns units
            let _ = crate::nt::ntos::ke::wait_for(|| MADE_DEVICES.lock().is_empty(), &wait);
            if MADE_DEVICES.lock().is_empty() {
                break;
            }
            sample_stuck_call();
            if crate::sys::klog::text().len() != saved {
                crate::task::terminal::save_kernel_log_now("while a program has a D3D device");
                saved = crate::sys::klog::text().len();
            }
        }
        SAVING.store(false, Ordering::Release);
        crate::sched::kthread::exit_current()
    });
}

/// The process object (dxgkrnl's handle) a device or context of dxgkrnl's
/// belongs to: a program's, or the system process's.
pub fn process_of(handle: u64) -> Option<u64> {
    if let Some(p) = super::device::system_process_of(handle) {
        return Some(p);
    }
    OWNERS.lock().iter().find(|o| o.0 == handle).map(|o| o.1)
}

fn disown(handle: u64) {
    OWNERS.lock().retain(|o| o.0 != handle);
}

fn dxgk_handle() -> u64 {
    let mut n = NEXT_DXGK.lock();
    *n += 1;
    0x5645_494C_0001_0000 + *n
}

/// A new D3DKMT handle (every kind shares adapters' numbering).
pub(super) fn new_handle() -> u32 {
    let mut n = NEXT.lock();
    *n += 1;
    0x4000_0000 | (*n << 6)
}

/// The program's process object in the adapter's driver, made if needed.
fn driver_process(pid: u32, id: usize) -> Result<(u64, u64), NtStatus> {
    if let Some(p) = PROCESSES.lock().iter().find(|p| p.pid == pid && p.adapter == id) {
        return Ok((p.dxgk, p.kmd));
    }
    let dxgk = dxgk_handle();
    let kmd = super::device::create_process(id, dxgk, false)?;
    let mut list = PROCESSES.lock();
    // Another thread of the program made one meanwhile: that one is kept.
    if let Some(p) = list.iter().find(|p| p.pid == pid && p.adapter == id) {
        let theirs = (p.dxgk, p.kmd);
        drop(list);
        super::device::destroy_process(id, dxgk, kmd);
        return Ok(theirs);
    }
    list.push(DriverProcess { pid, adapter: id, dxgk, kmd });
    Ok((dxgk, kmd))
}

/// The program's process object goes if it has no devices left there.
fn release_process(pid: u32, id: usize) {
    if DEVICES.lock().iter().any(|d| d.pid == pid && d.adapter == id) {
        return;
    }
    let gone = {
        let mut list = PROCESSES.lock();
        list.iter().position(|p| p.pid == pid && p.adapter == id).map(|i| list.remove(i))
    };
    if let Some(p) = gone {
        super::device::destroy_process(id, p.dxgk, p.kmd);
    }
}

fn create_device(pid: u32, p: u64) -> NtStatus {
    let Some(mut a) = read_args(p, 0x40) else { return status::ACCESS_VIOLATION };
    let Some(id) = adapter_of(pid, u32_at(&a, 0)) else { return status::INVALID_HANDLE };
    let (process, kmd) = match driver_process(pid, id) {
        Ok(v) => v,
        Err(st) => return st,
    };
    let dxgk = dxgk_handle();
    OWNERS.lock().push((dxgk, process));
    let driver = match super::device::create_device(id, dxgk, 0, kmd) {
        Ok(d) => d,
        Err(st) => {
            disown(dxgk);
            release_process(pid, id);
            return st;
        }
    };
    let handle = new_handle();
    DEVICES.lock().push(Device { pid, handle, adapter: id, dxgk, process, driver });
    {
        let mut made = MADE_DEVICES.lock();
        if !made.contains(&pid) {
            made.push(pid);
        }
    }
    start_log_saves();
    put32(&mut a, 0xC, handle);
    for o in (0x10..0x40).step_by(8) {
        put64(&mut a, o, 0);
    }
    if !write_user(p, &a) {
        destroy_device_handle(pid, handle);
        return status::ACCESS_VIOLATION;
    }
    crate::serial_println!("[D3DKMT] adapter {}: process {} has device {:#x} (flags {:#x})", id, pid, handle, u32_at(&a, 8));
    status::SUCCESS
}

/// Destroy a device and its contexts; its process object too if it was
/// the program's last there.
fn destroy_device_handle(pid: u32, handle: u32) -> NtStatus {
    let gone = {
        let mut list = DEVICES.lock();
        list.iter().position(|d| d.pid == pid && d.handle == handle).map(|i| list.remove(i))
    };
    let Some(d) = gone else { return status::INVALID_HANDLE };
    super::allocation::destroy_where(|p, dev, _| !(p == pid && dev == handle));
    drop_queues_and_fences(|p, dev, _| p == pid && dev == handle);
    let contexts: Vec<Context> = {
        let mut list = CONTEXTS.lock();
        let (theirs, rest): (Vec<Context>, Vec<Context>) = core::mem::take(&mut *list).into_iter().partition(|c| c.pid == pid && c.device == handle);
        *list = rest;
        theirs
    };
    for c in contexts {
        super::device::destroy_context(c.adapter, c.driver);
        disown(c.dxgk);
    }
    super::device::destroy_device(d.adapter, d.driver);
    disown(d.dxgk);
    release_process(pid, d.adapter);
    status::SUCCESS
}

fn destroy_device(pid: u32, p: u64) -> NtStatus {
    let Some(a) = read_args(p, 4) else { return status::ACCESS_VIOLATION };
    destroy_device_handle(pid, u32_at(&a, 0))
}

fn create_context_virtual(pid: u32, p: u64) -> NtStatus {
    let Some(mut a) = read_args(p, 0x28) else { return status::ACCESS_VIOLATION };
    let device = u32_at(&a, 0);
    let Some((id, driver_device, process)) = DEVICES.lock().iter().find(|d| d.pid == pid && d.handle == device).map(|d| (d.adapter, d.driver, d.process)) else {
        return status::INVALID_HANDLE;
    };
    let (node, affinity, flags, data, size, hint) = (u32_at(&a, 4), u32_at(&a, 8), u32_at(&a, 0xC), u64_at(&a, 0x10), u32_at(&a, 0x18) as usize, u32_at(&a, 0x1C));
    if size > MAX_PRIVATE {
        return status::INVALID_PARAMETER;
    }
    let Some(mut private) = read_args(data, size) else { return status::ACCESS_VIOLATION };
    // DXGK_CREATECONTEXTFLAGS: VirtualAddressing, and HwQueueSupported
    // (bit 4 in both) if the program asks.
    let dxgk_flags = 4 | (flags & 0x10);
    let dxgk = dxgk_handle();
    OWNERS.lock().push((dxgk, process));
    let (driver, info) = match super::device::create_context(id, driver_device, dxgk, node, affinity, dxgk_flags, &mut private) {
        Ok(v) => v,
        Err(st) => {
            disown(dxgk);
            return st;
        }
    };
    // Its process's page tables, before it runs anything.
    super::procmmu::context_made(id, process, driver);
    let handle = new_handle();
    CONTEXTS.lock().push(Context { pid, handle, device, adapter: id, dxgk, driver, node, private: info[2] });
    if size != 0 {
        write_user(data, &private);
    }
    put32(&mut a, 0x20, handle);
    if !write_user(p, &a) {
        destroy_context_handle(pid, handle);
        return status::ACCESS_VIOLATION;
    }
    crate::serial_println!("[D3DKMT] adapter {}: device {:#x} has context {:#x} (node {}, engines {:#x}, flags {:#x}, client {}, {} bytes private)", id, device, handle, node, affinity, flags, hint, size);
    status::SUCCESS
}

fn destroy_context_handle(pid: u32, handle: u32) -> NtStatus {
    let gone = {
        let mut list = CONTEXTS.lock();
        list.iter().position(|c| c.pid == pid && c.handle == handle).map(|i| list.remove(i))
    };
    let Some(c) = gone else { return status::INVALID_HANDLE };
    super::device::destroy_context(c.adapter, c.driver);
    disown(c.dxgk);
    status::SUCCESS
}

fn destroy_context(pid: u32, p: u64) -> NtStatus {
    let Some(a) = read_args(p, 4) else { return status::ACCESS_VIOLATION };
    destroy_context_handle(pid, u32_at(&a, 0))
}

/// Destroy what `keep` rejects: paging queues and fences, contexts, then
/// devices, then process objects, each through its driver.
fn destroy_where(keep: impl Fn(u32, usize) -> bool) {
    super::allocation::destroy_where(|p, _, a| keep(p, a));
    drop_queues_and_fences(|p, _, a| !keep(p, a));
    let contexts: Vec<Context> = {
        let mut list = CONTEXTS.lock();
        let (gone, rest): (Vec<Context>, Vec<Context>) = core::mem::take(&mut *list).into_iter().partition(|c| !keep(c.pid, c.adapter));
        *list = rest;
        gone
    };
    for c in contexts {
        super::device::destroy_context(c.adapter, c.driver);
        disown(c.dxgk);
    }
    let devices: Vec<Device> = {
        let mut list = DEVICES.lock();
        let (gone, rest): (Vec<Device>, Vec<Device>) = core::mem::take(&mut *list).into_iter().partition(|d| !keep(d.pid, d.adapter));
        *list = rest;
        gone
    };
    for d in devices {
        super::device::destroy_device(d.adapter, d.driver);
        disown(d.dxgk);
    }
    let processes: Vec<DriverProcess> = {
        let mut list = PROCESSES.lock();
        let (gone, rest): (Vec<DriverProcess>, Vec<DriverProcess>) = core::mem::take(&mut *list).into_iter().partition(|p| !keep(p.pid, p.adapter));
        *list = rest;
        gone
    };
    for p in processes {
        super::device::destroy_process(p.adapter, p.dxgk, p.kmd);
    }
}

/// The adapter is stopping: programs' contexts, devices and process
/// objects on it go first, while the driver still runs.
pub fn adapter_stopping(id: usize) {
    destroy_where(|_, a| a != id);
}

// -----| Paging queues and their monitored fences (W5b) |-----
//
// A WDDM 2 user-mode driver makes a paging queue as it makes its device: a
// queue for the paging work its residency requests cause, and the
// monitored fence that work signals. The fence's value is a page of the
// kernel's, mapped read-only in the program (FenceValueCPUVirtualAddress).
// VEILOS doesn't page yet, so nothing is queued and the value stays 0.
//
// D3DKMT_CREATEPAGINGQUEUE (0x20, checked against the WDK): hDevice 0,
// Priority 4, hPagingQueue 8 (out), hSyncObject 0xC (out),
// FenceValueCPUVirtualAddress 0x10 (out), PhysicalAdapterIndex 0x18.
// D3DDDI_DESTROYPAGINGQUEUE (4): hPagingQueue.

/// A monitored fence: its value lives at `kernel`, the program sees it at
/// `user`.
struct Fence {
    pid: u32,
    handle: u32,
    device: u32,
    adapter: usize,
    kernel: u64,
    user: u64,
    /// A monitored fence's GPU address (0: none) in `process`'s space.
    gpu: u64,
    process: u64,
}

struct PagingQueue {
    pid: u32,
    handle: u32,
    device: u32,
    adapter: usize,
    fence: u32,
}

static FENCES: Mutex<Vec<Fence>> = Mutex::new(Vec::new());
static QUEUES: Mutex<Vec<PagingQueue>> = Mutex::new(Vec::new());

/// MEMORY_CACHING_TYPE MmCached.
const CACHED: u32 = 1;

/// A new monitored fence for the program's device, starting at 0.
fn new_fence(pid: u32, device: u32, adapter: usize) -> Option<u32> {
    let kernel = crate::nt::ntos::mm::MmAllocateContiguousMemorySpecifyCache(4096, 0, u64::MAX, 0, CACHED);
    if kernel == 0 {
        return None;
    }
    unsafe { core::ptr::write_bytes(kernel as *mut u8, 0, 4096) };
    let pfn = crate::nt::ntos::mm::phys_of(kernel)? >> 12;
    let Some(user) = crate::nt::ntos::mm::map_pfns_into_program(&[pfn], false, CACHED) else {
        crate::nt::ntos::mm::MmFreeContiguousMemory(kernel);
        return None;
    };
    let handle = new_handle();
    let process = device_of(pid, device).map(|d| d.1).unwrap_or(0);
    FENCES.lock().push(Fence { pid, handle, device, adapter, kernel, user, gpu: 0, process });
    Some(handle)
}

/// A program's monitored fences with GPU addresses: (GPU address, value).
pub(super) fn fence_values(pid: u32) -> Vec<(u64, u64)> {
    FENCES.lock().iter().filter(|f| f.pid == pid && f.gpu != 0)
        .map(|f| (f.gpu, unsafe { (f.kernel as *const u64).read_volatile() })).collect()
}

fn free_fence(f: Fence) {
    if f.gpu != 0 {
        super::procmmu::unmap_owner(f.adapter, f.kernel);
        super::gpuva::release(f.process, f.gpu);
    }
    crate::nt::ntos::mm::unmap_from_program(f.user);
    crate::nt::ntos::mm::MmFreeContiguousMemory(f.kernel);
}

fn create_paging_queue(pid: u32, p: u64) -> NtStatus {
    let Some(mut a) = read_args(p, 0x20) else { return status::ACCESS_VIOLATION };
    let device = u32_at(&a, 0);
    let Some(id) = DEVICES.lock().iter().find(|d| d.pid == pid && d.handle == device).map(|d| d.adapter) else {
        return status::INVALID_HANDLE;
    };
    let Some(fence) = new_fence(pid, device, id) else { return status::NO_MEMORY };
    let user = FENCES.lock().iter().find(|f| f.handle == fence).map(|f| f.user).unwrap_or(0);
    let handle = new_handle();
    QUEUES.lock().push(PagingQueue { pid, handle, device, adapter: id, fence });
    put32(&mut a, 8, handle);
    put32(&mut a, 0xC, fence);
    put64(&mut a, 0x10, user);
    if !write_user(p, &a) {
        destroy_paging_queue_handle(pid, handle);
        return status::ACCESS_VIOLATION;
    }
    crate::serial_println!("[D3DKMT] adapter {}: device {:#x} has paging queue {:#x} (priority {}, adapter {}), fence {:#x} at {:#x}", id, device, handle, u32_at(&a, 4) as i32, u32_at(&a, 0x18), fence, user);
    status::SUCCESS
}

fn destroy_paging_queue_handle(pid: u32, handle: u32) -> NtStatus {
    let gone = {
        let mut list = QUEUES.lock();
        list.iter().position(|q| q.pid == pid && q.handle == handle).map(|i| list.remove(i))
    };
    let Some(q) = gone else { return status::INVALID_HANDLE };
    let fence = {
        let mut list = FENCES.lock();
        list.iter().position(|f| f.handle == q.fence).map(|i| list.remove(i))
    };
    if let Some(f) = fence {
        free_fence(f);
    }
    status::SUCCESS
}

fn destroy_paging_queue(pid: u32, p: u64) -> NtStatus {
    let Some(a) = read_args(p, 4) else { return status::ACCESS_VIOLATION };
    destroy_paging_queue_handle(pid, u32_at(&a, 0))
}

/// Paging queues and fences `gone` picks (pid, device, adapter) go.
fn drop_queues_and_fences(gone: impl Fn(u32, u32, usize) -> bool) {
    QUEUES.lock().retain(|q| !gone(q.pid, q.device, q.adapter));
    SYNC_OBJECTS.lock().retain(|o| !gone(o.pid, o.device, o.adapter));
    let fences: Vec<Fence> = {
        let mut list = FENCES.lock();
        let (out, keep): (Vec<Fence>, Vec<Fence>) = core::mem::take(&mut *list).into_iter().partition(|f| gone(f.pid, f.device, f.adapter));
        *list = keep;
        out
    };
    for f in fences {
        free_fence(f);
    }
}

// -----| Synchronization objects (W5b) |-----
//
// A monitored fence is a fence page like a paging queue's: its value at a
// CPU address the program reads (read-only), starting at the value asked.
// Its GPU address is taken from the program's GPU address space and the
// page mapped there (procmmu), so the GPU can signal it.
// The other kinds (mutex, semaphore, fence, CPU notification) are recorded
// only: waiting and signalling come with submission.
//
// Layouts (d3dkmthk.h / d3dukmdt.h, checked against the WDK):
//   D3DKMT_CREATESYNCHRONIZATIONOBJECT2 (0x60): hDevice 0, Info 8
//     (D3DDDI_SYNCHRONIZATIONOBJECTINFO2, 0x50: Type 0, Flags 4, then per
//     type from 8; MonitoredFence: InitialFenceValue 8,
//     FenceValueCPUVirtualAddress 0x10 (out), FenceValueGPUVirtualAddress
//     0x18 (out), EngineAffinity 0x20; SharedHandle 0x48), hSyncObject 0x58.
//   D3DKMT_CREATESYNCHRONIZATIONOBJECT (0x4C): hDevice 0, Info 4 (Type 4,
//     then per type from 8), hSyncObject 0x48.
//   D3DKMT_DESTROYSYNCHRONIZATIONOBJECT (4): hSyncObject.

// D3DDDI_SYNCHRONIZATIONOBJECT_TYPE.
const SYNC_MONITORED_FENCE: u32 = 5;
const SYNC_PERIODIC_MONITORED_FENCE: u32 = 6;

/// A synchronization object that isn't a monitored fence.
struct SyncObject {
    pid: u32,
    handle: u32,
    device: u32,
    adapter: usize,
}

static SYNC_OBJECTS: Mutex<Vec<SyncObject>> = Mutex::new(Vec::new());

fn sync_kind(t: u32) -> &'static str {
    match t {
        1 => "mutex",
        2 => "semaphore",
        3 => "fence",
        4 => "CPU notification",
        5 => "monitored fence",
        6 => "periodic monitored fence",
        _ => "unknown kind",
    }
}

/// The program's device: (adapter, its process object).
fn device_of(pid: u32, device: u32) -> Option<(usize, u64)> {
    DEVICES.lock().iter().find(|d| d.pid == pid && d.handle == device).map(|d| (d.adapter, d.process))
}

/// The program's device: (adapter, the driver's device, its process
/// object).
pub(super) fn device_info(pid: u32, device: u32) -> Option<(usize, u64, u64)> {
    DEVICES.lock().iter().find(|d| d.pid == pid && d.handle == device).map(|d| (d.adapter, d.driver, d.process))
}

/// The device a program's paging queue is for.
pub(super) fn queue_device(pid: u32, queue: u32) -> Option<u32> {
    QUEUES.lock().iter().find(|q| q.pid == pid && q.handle == queue).map(|q| q.device)
}

/// A program's adapter handle: (adapter, the program's process object on
/// it, if it has made a device there).
pub(super) fn adapter_process(pid: u32, adapter: u32) -> Option<(usize, u64)> {
    let id = adapter_of(pid, adapter)?;
    let process = PROCESSES.lock().iter().find(|p| p.pid == pid && p.adapter == id).map(|p| p.dxgk)?;
    Some((id, process))
}

/// D3DKMTCreateSynchronizationObject2.
fn create_sync_object2(pid: u32, p: u64) -> NtStatus {
    let Some(mut a) = read_args(p, 0x60) else { return status::ACCESS_VIOLATION };
    let device = u32_at(&a, 0);
    let Some((id, process)) = device_of(pid, device) else { return status::INVALID_HANDLE };
    let (kind, flags) = (u32_at(&a, 8), u32_at(&a, 0xC));
    let handle = match kind {
        SYNC_MONITORED_FENCE => {
            let initial = u64_at(&a, 0x10);
            let Some(handle) = new_fence(pid, device, id) else { return status::NO_MEMORY };
            let (kernel, user) = FENCES.lock().iter().find(|f| f.handle == handle).map(|f| (f.kernel, f.user)).unwrap_or((0, 0));
            unsafe { (kernel as *mut u64).write_volatile(initial) };
            let gpu = super::gpuva::reserve(process, 4096, 4096, 0, 0, u64::MAX).unwrap_or(0);
            FENCES.lock().iter_mut().filter(|f| f.handle == handle).for_each(|f| f.gpu = gpu);
            // The GPU writes the value there when the program's commands
            // signal it: the fence page in the program's GPU space,
            // cache-coherent (the CPU reads it at `user`).
            let mapped = gpu != 0 && match crate::nt::ntos::mm::phys_of(kernel) {
                Some(phys) => super::procmmu::map(id, process, kernel, gpu, 1, super::procmmu::Target::System { phys, cached: true }),
                None => false,
            };
            put64(&mut a, 0x18, user);
            put64(&mut a, 0x20, gpu);
            crate::serial_println!(
                "[D3DKMT] adapter {}: device {:#x} has monitored fence {:#x} (flags {:#x}, from {}, engines {:#x}) at {:#x}, GPU {:#x} ({})",
                id, device, handle, flags, initial, u32_at(&a, 0x28), user, gpu,
                if mapped { "mapped for the GPU" } else { "not mapped for the GPU: no page tables" }
            );
            handle
        }
        SYNC_PERIODIC_MONITORED_FENCE | 0 | 7.. => {
            note(id, format!("program synchronization object type {} ({}): not done", kind, sync_kind(kind)));
            return STATUS_NOT_SUPPORTED;
        }
        _ => {
            let handle = new_handle();
            SYNC_OBJECTS.lock().push(SyncObject { pid, handle, device, adapter: id });
            crate::serial_println!("[D3DKMT] adapter {}: device {:#x} has a {} {:#x} (flags {:#x}; recorded only)", id, device, sync_kind(kind), handle, flags);
            handle
        }
    };
    put32(&mut a, 0x58, handle);
    if !write_user(p, &a) {
        destroy_sync_handle(pid, handle);
        return status::ACCESS_VIOLATION;
    }
    status::SUCCESS
}

/// D3DKMTCreateSynchronizationObject (the first version: mutexes and
/// semaphores).
fn create_sync_object(pid: u32, p: u64) -> NtStatus {
    let Some(mut a) = read_args(p, 0x4C) else { return status::ACCESS_VIOLATION };
    let device = u32_at(&a, 0);
    let Some((id, _)) = device_of(pid, device) else { return status::INVALID_HANDLE };
    let kind = u32_at(&a, 4);
    if !(1..=4).contains(&kind) {
        note(id, format!("program synchronization object (first version) type {} ({}): not done", kind, sync_kind(kind)));
        return STATUS_NOT_SUPPORTED;
    }
    let handle = new_handle();
    SYNC_OBJECTS.lock().push(SyncObject { pid, handle, device, adapter: id });
    crate::serial_println!("[D3DKMT] adapter {}: device {:#x} has a {} {:#x} (recorded only)", id, device, sync_kind(kind), handle);
    put32(&mut a, 0x48, handle);
    if !write_user(p, &a) {
        destroy_sync_handle(pid, handle);
        return status::ACCESS_VIOLATION;
    }
    status::SUCCESS
}

fn destroy_sync_handle(pid: u32, handle: u32) -> NtStatus {
    // A paging queue's fence goes with its queue.
    if QUEUES.lock().iter().any(|q| q.pid == pid && q.fence == handle) {
        return status::INVALID_HANDLE;
    }
    let fence = {
        let mut list = FENCES.lock();
        list.iter().position(|f| f.pid == pid && f.handle == handle).map(|i| list.remove(i))
    };
    if let Some(f) = fence {
        free_fence(f);
        return status::SUCCESS;
    }
    let mut list = SYNC_OBJECTS.lock();
    match list.iter().position(|o| o.pid == pid && o.handle == handle) {
        Some(i) => {
            list.remove(i);
            status::SUCCESS
        }
        None => status::INVALID_HANDLE,
    }
}

fn destroy_sync_object(pid: u32, p: u64) -> NtStatus {
    let Some(a) = read_args(p, 4) else { return status::ACCESS_VIOLATION };
    destroy_sync_handle(pid, u32_at(&a, 0))
}

// -----| Monitored fences signalled and waited for (W5b) |-----
//
// A program's command buffers run to completion while SubmitCommand waits
// (submit.rs), so by the time a driver asks for a fence to be signalled
// "from the GPU" after its work, that work is done: the value is written
// then. Waits look at the values (and give the CPU up while they aren't
// there yet). Offsets checked with MSVC against the WDK:
//
// D3DKMT_SIGNALSYNCHRONIZATIONOBJECTFROMGPU2 (0x60): ObjectCount 0,
//   ObjectHandleArray 8, Flags 0x10, BroadcastContextCount 0x14,
//   BroadcastContextArray 0x18, FenceValue / MonitoredFenceValueArray 0x20.
// D3DKMT_WAITFORSYNCHRONIZATIONOBJECTFROMCPU (0x28): hDevice 0,
//   ObjectCount 4, ObjectHandleArray 8, FenceValueArray 0x10,
//   hAsyncEvent 0x18, Flags 0x20.
// D3DKMT_WAITFORSYNCHRONIZATIONOBJECTFROMGPU (0x50): hContext 0,
//   ObjectCount 4, ObjectHandleArray 8, MonitoredFenceValueArray 0x10.
// D3DKMT_SIGNALSYNCHRONIZATIONOBJECTFROMCPU (0x20): hDevice 0,
//   ObjectCount 4, ObjectHandleArray 8, FenceValueArray 0x10, Flags 0x18.

/// `n` handles and `n` 64-bit values from the program.
fn handles_values(handles: u64, values: u64, n: u32) -> Option<Vec<(u32, u64)>> {
    if n == 0 || n > 64 {
        return None;
    }
    let h = read_args(handles, n as usize * 4)?;
    let v = read_args(values, n as usize * 8)?;
    Some((0..n as usize).map(|i| (u32_at(&h, i * 4), u64_at(&v, i * 8))).collect())
}

/// The program's monitored fence `handle`'s value, None if it isn't one.
fn fence_value(pid: u32, handle: u32) -> Option<u64> {
    FENCES.lock().iter().find(|f| f.pid == pid && f.handle == handle).map(|f| unsafe { (f.kernel as *const u64).read_volatile() })
}

/// Set the program's monitored fences to these values (a fence only moves
/// forward). Its other synchronization objects (mutexes, semaphores; only
/// recorded) are signalled after work that is already done, so there's
/// nothing to do for them: NVIDIA releases a mutex this way after a flush,
/// and takes a failure as its device being removed. False: one isn't the
/// program's.
fn set_fences(pid: u32, list: &[(u32, u64)]) -> bool {
    let fences = FENCES.lock();
    let others = SYNC_OBJECTS.lock();
    for &(h, _) in list {
        if !fences.iter().any(|f| f.pid == pid && f.handle == h) && !others.iter().any(|o| o.pid == pid && o.handle == h) {
            return false;
        }
    }
    drop(others);
    for &(h, v) in list {
        if let Some(f) = fences.iter().find(|f| f.pid == pid && f.handle == h) {
            let p = f.kernel as *mut u64;
            unsafe {
                if p.read_volatile() < v {
                    p.write_volatile(v);
                }
            }
        }
    }
    true
}

/// Wait (giving the CPU up) until each fence has reached its value, for at
/// most `ms`. False: one hadn't.
fn wait_fences(pid: u32, list: &[(u32, u64)], ms: u64) -> bool {
    let start = crate::arch::time::now_ms();
    loop {
        if list.iter().all(|&(h, v)| fence_value(pid, h).is_some_and(|x| x >= v)) {
            return true;
        }
        if crate::arch::time::now_ms() - start > ms {
            return false;
        }
        crate::sched::kthread::yield_now();
    }
}

fn signal_from_gpu2(pid: u32, p: u64) -> NtStatus {
    let Some(a) = read_args(p, 0x60) else { return status::ACCESS_VIOLATION };
    let (n, values) = (u32_at(&a, 0), u64_at(&a, 0x20));
    // NVIDIA's driver has given its monitored fences a FenceValue (0) in
    // the union rather than an array: a value that isn't one is one value
    // for every object.
    let list = match handles_values(u64_at(&a, 8), values, n) {
        Some(l) => l,
        None => match (n, read_args(u64_at(&a, 8), n as usize * 4)) {
            (1..=64, Some(h)) => (0..n as usize).map(|i| (u32_at(&h, i * 4), values)).collect(),
            _ => {
                crate::serial_println!("[D3DKMT] SignalSynchronizationObjectFromGpu2: {} object(s), flags {:#x}: not done", n, u32_at(&a, 0x10));
                return status::INVALID_PARAMETER;
            }
        },
    };
    if !set_fences(pid, &list) {
        crate::serial_println!("[D3DKMT] SignalSynchronizationObjectFromGpu2: {:x?}: not the program's synchronization objects", list);
        return STATUS_NOT_SUPPORTED;
    }
    crate::serial_println!("[D3DKMT] SignalSynchronizationObjectFromGpu2 (flags {:#x}): {:x?}", u32_at(&a, 0x10), list);
    status::SUCCESS
}

fn signal_from_cpu(pid: u32, p: u64) -> NtStatus {
    let Some(a) = read_args(p, 0x20) else { return status::ACCESS_VIOLATION };
    let Some(list) = handles_values(u64_at(&a, 8), u64_at(&a, 0x10), u32_at(&a, 4)) else { return status::INVALID_PARAMETER };
    if !set_fences(pid, &list) {
        return STATUS_NOT_SUPPORTED;
    }
    status::SUCCESS
}

fn wait_from_cpu(pid: u32, p: u64) -> NtStatus {
    let Some(a) = read_args(p, 0x28) else { return status::ACCESS_VIOLATION };
    let Some(list) = handles_values(u64_at(&a, 8), u64_at(&a, 0x10), u32_at(&a, 4)) else { return status::INVALID_PARAMETER };
    if list.iter().any(|&(h, _)| fence_value(pid, h).is_none()) {
        crate::serial_println!("[D3DKMT] WaitForSynchronizationObjectFromCpu: only monitored fences are done");
        return STATUS_NOT_SUPPORTED;
    }
    let reached = wait_fences(pid, &list, 5000);
    let event = u64_at(&a, 0x18);
    if event != 0 {
        // Asynchronous: the event says when. Waited for already here.
        let proc = crate::sched::process::PROCESSOR.lock().get_active();
        if let Some(proc) = proc {
            if let Some(crate::nt::objects::KernelObjectRef::Event(e)) = crate::nt::process::object(&proc, event) {
                if reached {
                    e.set();
                }
            }
        }
    }
    if !reached {
        crate::serial_println!("[D3DKMT] WaitForSynchronizationObjectFromCpu: {:x?} not reached in 5 s", list);
        return status::TIMEOUT;
    }
    status::SUCCESS
}

fn wait_from_gpu(pid: u32, p: u64) -> NtStatus {
    let Some(a) = read_args(p, 0x50) else { return status::ACCESS_VIOLATION };
    let Some(list) = handles_values(u64_at(&a, 8), u64_at(&a, 0x10), u32_at(&a, 4)) else { return status::INVALID_PARAMETER };
    if list.iter().any(|&(h, _)| fence_value(pid, h).is_none()) {
        return STATUS_NOT_SUPPORTED;
    }
    // The context's later work would wait on the GPU; here the values have
    // to be there before it's submitted.
    if !wait_fences(pid, &list, 5000) {
        crate::serial_println!("[D3DKMT] WaitForSynchronizationObjectFromGpu: {:x?} not reached in 5 s", list);
        return status::TIMEOUT;
    }
    status::SUCCESS
}
