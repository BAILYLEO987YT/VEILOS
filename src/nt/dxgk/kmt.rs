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
// Slice 1 is adapter-level calls; devices, allocations, contexts and
// submission (D3DKMTCreateDevice onwards) are the next slice.

use alloc::{format, string::String, vec, vec::Vec};
use spin::Mutex;

use nt_abi::{kmt, status, NtStatus};

use super::{ddi, note, wr, Ddi, ADAPTERS, STATUS_NOT_SUPPORTED};
use crate::nt::file::ptr_ok;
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
const MAX_PRIVATE: usize = 1 << 20;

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
    let mut n = NEXT.lock();
    *n += 1;
    let h = 0x4000_0000 | (*n << 6);
    HANDLES.lock().push((pid, h, id));
    h
}

fn adapter_of(pid: u32, h: u32) -> Option<usize> {
    HANDLES.lock().iter().find(|e| e.0 == pid && e.1 == h).map(|e| e.2)
}

/// A process ended: its adapter handles go.
pub fn process_exited(pid: u32) {
    HANDLES.lock().retain(|e| e.0 != pid);
}

/// The caller's structure, copied in (`len` bytes at `p`).
fn read_args(p: u64, len: usize) -> Option<Vec<u8>> {
    if !ptr_ok(p, len) {
        return None;
    }
    let mut v = vec![0u8; len];
    crate::arch::smp::user_access(|| unsafe { core::ptr::copy_nonoverlapping(p as *const u8, v.as_mut_ptr(), len) });
    Some(v)
}

fn write_user(p: u64, data: &[u8]) -> bool {
    if !ptr_ok(p, data.len()) {
        return false;
    }
    crate::arch::smp::user_access(|| unsafe { core::ptr::copy_nonoverlapping(data.as_ptr(), p as *mut u8, data.len()) });
    true
}

fn u32_at(b: &[u8], o: usize) -> u32 {
    u32::from_le_bytes(b[o..o + 4].try_into().unwrap())
}
fn u64_at(b: &[u8], o: usize) -> u64 {
    u64::from_le_bytes(b[o..o + 8].try_into().unwrap())
}
fn put32(b: &mut [u8], o: usize, v: u32) {
    b[o..o + 4].copy_from_slice(&v.to_le_bytes());
}
fn put64(b: &mut [u8], o: usize, v: u64) {
    b[o..o + 8].copy_from_slice(&v.to_le_bytes());
}

/// VEIL_D3DKMT(op, args*): see nt_abi.
pub fn call(proc: &Process, op: u64, args: u64) -> NtStatus {
    let pid = proc.pid as u32;
    let r = match op {
        kmt::ENUM_ADAPTERS2 => enum_adapters(pid, args, 0x10, 0, 8),
        kmt::ENUM_ADAPTERS3 => enum_adapters(pid, args, 0x18, 8, 0x10),
        kmt::OPEN_ADAPTER_FROM_LUID => open_from_luid(pid, args),
        kmt::CLOSE_ADAPTER => close_adapter(pid, args),
        kmt::QUERY_ADAPTER_INFO => query_adapter_info(pid, args),
        kmt::ESCAPE => escape(pid, args),
        kmt::OPEN_ADAPTER_FROM_GDI_DISPLAY_NAME => open_from_display_name(pid, args),
        kmt::OPEN_ADAPTER_FROM_DEVICE_NAME => open_from_device_name(pid, args),
        _ => status::INVALID_PARAMETER,
    };
    if proc.trace_syscalls.load(core::sync::atomic::Ordering::Relaxed) || r < 0 {
        crate::serial_println!("[D3DKMT] pid {}: op {} -> {:#x}", pid, op, r as u32);
    }
    r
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
        if !ptr_ok(out, found.len() * 0x14) {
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
    if kind != D3DKMT_ESCAPE_DRIVERPRIVATE || device != 0 || context != 0 {
        note(id, format!("program escape type {} device {:#x} context {:#x}: not done", kind, device, context));
        return STATUS_NOT_SUPPORTED;
    }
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
        wr::<u64>(q, 0, 0);
        wr::<u32>(q, 8, flags);
        wr::<u64>(q, 0x10, if size == 0 { 0 } else { buf.as_mut_ptr() as u64 });
        wr::<u32>(q, 0x18, size as u32);
        wr::<u64>(q, 0x20, 0);
    }
    let f: extern "win64" fn(u64, *const u8) -> NtStatus = unsafe { core::mem::transmute(f) };
    let st = f(ctx, args.as_ptr());
    ke::set_irql(0);
    crate::serial_println!("[D3DKMT] adapter {}: escape ({} bytes, flags {:#x}) -> {:#x}", id, size, flags, st as u32);
    if st >= 0 {
        write_user(data, &buf);
    }
    st
}
