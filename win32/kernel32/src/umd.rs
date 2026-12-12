//! What GPU vendors' user-mode drivers import that nothing else needed yet
//! (NVIDIA's nvwgf2umx.dll and nvldumdx.dll, WDDM_DESIGN.md W5): private
//! namespaces, power questions, the classic ETW trace calls (no trace
//! sessions run here), well-known SIDs, error-report memory blocks, and a
//! path helper. advapi32.dll and powrprof.dll forward theirs here.

use crate::util::{alloc, free, wstr};
use crate::{Bool, Handle};

const ERROR_INVALID_PARAMETER: u32 = 87;
const ERROR_INSUFFICIENT_BUFFER: u32 = 122;
const ERROR_INVALID_HANDLE: u32 = 6;

// -----| boundary descriptors and private namespaces |-----
//
// Object names are one flat table here (kernel32's named objects), so a
// private namespace is only its alias: "alias\name" is already a name of
// its own. The handles are small heap blocks, so closing is checked.

const BOUNDARY_TAG: u64 = 0x5944_4e55_4f42_4c56; // "VLBOUNDY"
const NAMESPACE_TAG: u64 = 0x4543_4150_534d_4e56; // "VNMSPACE"

fn tagged(tag: u64) -> Handle {
    let p = alloc(8) as *mut u64;
    if p.is_null() {
        crate::SetLastError(8);
        return 0;
    }
    unsafe { p.write(tag) };
    p as Handle
}

fn untag(h: Handle, tag: u64) -> bool {
    if h == 0 || h % 8 != 0 || unsafe { (h as *const u64).read() } != tag {
        return false;
    }
    unsafe { (h as *mut u64).write(0) };
    free(h as *mut u8);
    true
}

#[no_mangle]
pub extern "system" fn CreateBoundaryDescriptorW(_name: *const u16, _flags: u32) -> Handle {
    tagged(BOUNDARY_TAG)
}

#[no_mangle]
pub extern "system" fn AddSIDToBoundaryDescriptor(boundary: *mut Handle, sid: *const u8) -> Bool {
    if boundary.is_null() || sid.is_null() {
        crate::SetLastError(ERROR_INVALID_PARAMETER);
        return 0;
    }
    1
}

#[no_mangle]
pub extern "system" fn DeleteBoundaryDescriptor(boundary: Handle) {
    untag(boundary, BOUNDARY_TAG);
}

#[no_mangle]
pub extern "system" fn CreatePrivateNamespaceW(_sa: usize, boundary: Handle, _alias: *const u16) -> Handle {
    if boundary == 0 {
        crate::SetLastError(ERROR_INVALID_PARAMETER);
        return 0;
    }
    tagged(NAMESPACE_TAG)
}

#[no_mangle]
pub extern "system" fn OpenPrivateNamespaceW(boundary: Handle, _alias: *const u16) -> Handle {
    CreatePrivateNamespaceW(0, boundary, core::ptr::null())
}

#[no_mangle]
pub extern "system" fn ClosePrivateNamespace(ns: Handle, _flags: u32) -> u8 {
    if untag(ns, NAMESPACE_TAG) {
        1
    } else {
        crate::SetLastError(ERROR_INVALID_HANDLE);
        0
    }
}

// -----| threads, timers, lists |-----

#[no_mangle]
pub unsafe extern "system" fn CreateWaitableTimerA(sa: usize, manual: Bool, name: *const u8) -> Handle {
    if name.is_null() {
        return crate::wait::CreateWaitableTimerW(sa, manual, core::ptr::null());
    }
    let w = unsafe { crate::util::widen(name) };
    crate::wait::CreateWaitableTimerW(sa, manual, w.as_ptr())
}

/// The scheduler picks CPUs itself: the hint is accepted, and the previous
/// one reported as CPU 0.
#[no_mangle]
pub extern "system" fn SetThreadIdealProcessor(_thread: Handle, cpu: u32) -> u32 {
    if cpu != 0xFFFF_FFFF && cpu >= 64 {
        crate::SetLastError(ERROR_INVALID_PARAMETER);
        return 0xFFFF_FFFF;
    }
    0
}

/// SYSTEM_LOGICAL_PROCESSOR_INFORMATION (32 bytes: ProcessorMask,
/// Relationship at 8, a 16-byte union at 16): each CPU a core of its own,
/// one package, one NUMA node, as GetLogicalProcessorInformationEx says.
#[no_mangle]
pub unsafe extern "system" fn GetLogicalProcessorInformation(out: *mut u8, length: *mut u32) -> Bool {
    if length.is_null() {
        crate::SetLastError(ERROR_INVALID_PARAMETER);
        return 0;
    }
    let mut info = [0u8; 48];
    unsafe { crate::mem::GetSystemInfo(info.as_mut_ptr()) };
    let cpus = u32::from_le_bytes(info[32..36].try_into().unwrap()).clamp(1, 64) as usize;
    let all = if cpus == 64 { u64::MAX } else { (1u64 << cpus) - 1 };
    let need = (cpus + 2) * 32;
    let room = unsafe { *length } as usize;
    unsafe { *length = need as u32 };
    if out.is_null() || room < need {
        crate::SetLastError(ERROR_INSUFFICIENT_BUFFER);
        return 0;
    }
    unsafe { core::ptr::write_bytes(out, 0, need) };
    let entry = |i: usize, mask: u64, kind: u32| unsafe {
        (out.add(i * 32) as *mut u64).write_unaligned(mask);
        (out.add(i * 32 + 8) as *mut u32).write_unaligned(kind);
    };
    for i in 0..cpus {
        entry(i, 1u64 << i, 0); // RelationProcessorCore
    }
    entry(cpus, all, 1); // RelationNumaNode (node 0)
    entry(cpus + 1, all, 3); // RelationProcessorPackage
    1
}

/// Large pages aren't offered: 0 says so.
#[no_mangle]
pub extern "system" fn GetLargePageMinimum() -> usize {
    0
}

// -----| power |-----

/// SYSTEM_POWER_STATUS: on mains power, no battery.
#[no_mangle]
pub unsafe extern "system" fn GetSystemPowerStatus(out: *mut u8) -> Bool {
    if out.is_null() {
        crate::SetLastError(ERROR_INVALID_PARAMETER);
        return 0;
    }
    unsafe {
        *out = 1; // ACLineStatus: online
        *out.add(1) = 128; // BatteryFlag: no system battery
        *out.add(2) = 255; // BatteryLifePercent: unknown
        *out.add(3) = 0; // SystemStatusFlag: battery saver off
        (out.add(4) as *mut u32).write_unaligned(u32::MAX); // BatteryLifeTime
        (out.add(8) as *mut u32).write_unaligned(u32::MAX); // BatteryFullLifeTime
    }
    1
}

/// SYSTEM_POWER_CAPABILITIES (0x4C bytes): a desktop with a power button
/// that sleeps to RAM (VEILOS's S3), no battery, no lid.
#[no_mangle]
pub unsafe extern "system" fn GetPwrCapabilities(out: *mut u8) -> u8 {
    if out.is_null() {
        crate::SetLastError(ERROR_INVALID_PARAMETER);
        return 0;
    }
    unsafe {
        core::ptr::write_bytes(out, 0, 0x4C);
        *out = 1; // PowerButtonPresent
        *out.add(6) = 1; // SystemS3
    }
    1
}

/// POWER_PLATFORM_ROLE: PlatformRoleDesktop.
#[no_mangle]
pub extern "system" fn PowerDeterminePlatformRole() -> u32 {
    1
}

// -----| error reporting, heaps, modules |-----

/// Memory blocks for crash reports: there are no reports to put them in.
#[no_mangle]
pub extern "system" fn WerRegisterMemoryBlock(_p: *const u8, _size: u32) -> i32 {
    0
}

#[no_mangle]
pub extern "system" fn WerUnregisterMemoryBlock(_p: *const u8) -> i32 {
    0
}

/// Walking a heap's blocks isn't offered: the walk ends at once.
#[no_mangle]
pub extern "system" fn HeapWalk(_heap: Handle, _entry: *mut u8) -> Bool {
    crate::SetLastError(259); // ERROR_NO_MORE_ITEMS
    0
}

// -----| the classic ETW trace calls: no sessions enable a provider |-----

#[no_mangle]
pub unsafe extern "system" fn RegisterTraceGuidsW(_cb: usize, _ctx: usize, _guid: *const u8, _count: u32, _regs: *mut u8, _mof: *const u16, _res: *const u16, handle: *mut u64) -> u32 {
    if !handle.is_null() {
        unsafe { *handle = 1 };
    }
    0
}

#[no_mangle]
pub extern "system" fn UnregisterTraceGuids(_handle: u64) -> u32 {
    0
}

#[no_mangle]
pub extern "system" fn GetTraceLoggerHandle(_buffer: *const u8) -> u64 {
    crate::SetLastError(ERROR_INVALID_HANDLE);
    u64::MAX
}

#[no_mangle]
pub extern "system" fn GetTraceEnableFlags(_logger: u64) -> u32 {
    0
}

#[no_mangle]
pub extern "system" fn GetTraceEnableLevel(_logger: u64) -> u8 {
    0
}

#[no_mangle]
pub extern "system" fn TraceEvent(_logger: u64, _header: *const u8) -> u32 {
    ERROR_INVALID_HANDLE
}

// -----| well-known SIDs |-----

/// WELL_KNOWN_SID_TYPE -> (identifier authority, sub-authorities).
fn well_known(kind: u32) -> Option<(u8, &'static [u32])> {
    Some(match kind {
        0 => (0, &[0]),          // WinNullSid S-1-0-0
        1 => (1, &[0]),          // WinWorldSid S-1-1-0
        2 => (2, &[0]),          // WinLocalSid S-1-2-0
        3 => (3, &[0]),          // WinCreatorOwnerSid S-1-3-0
        4 => (3, &[1]),          // WinCreatorGroupSid S-1-3-1
        11 => (5, &[4]),         // WinInteractiveSid
        13 => (5, &[7]),         // WinAnonymousSid
        17 => (5, &[11]),        // WinAuthenticatedUserSid
        22 => (5, &[18]),        // WinLocalSystemSid
        23 => (5, &[19]),        // WinLocalServiceSid
        24 => (5, &[20]),        // WinNetworkServiceSid
        26 => (5, &[32, 544]),   // WinBuiltinAdministratorsSid
        27 => (5, &[32, 545]),   // WinBuiltinUsersSid
        28 => (5, &[32, 546]),   // WinBuiltinGuestsSid
        65 => (16, &[0]),        // WinUntrustedLabelSid
        66 => (16, &[0x1000]),   // WinLowLabelSid
        67 => (16, &[0x2000]),   // WinMediumLabelSid
        68 => (16, &[0x3000]),   // WinHighLabelSid
        69 => (16, &[0x4000]),   // WinSystemLabelSid
        84 => (15, &[2, 1]),     // WinBuiltinAnyPackageSid S-1-15-2-1
        _ => return None,
    })
}

#[no_mangle]
pub unsafe extern "system" fn CreateWellKnownSid(kind: u32, _domain: *const u8, sid: *mut u8, size: *mut u32) -> Bool {
    let Some((authority, subs)) = well_known(kind) else {
        crate::SetLastError(ERROR_INVALID_PARAMETER);
        return 0;
    };
    if size.is_null() {
        crate::SetLastError(ERROR_INVALID_PARAMETER);
        return 0;
    }
    let need = 8 + 4 * subs.len();
    let room = unsafe { *size } as usize;
    unsafe { *size = need as u32 };
    if sid.is_null() || room < need {
        crate::SetLastError(ERROR_INSUFFICIENT_BUFFER);
        return 0;
    }
    unsafe {
        *sid = 1; // revision
        *sid.add(1) = subs.len() as u8;
        core::ptr::write_bytes(sid.add(2), 0, 5);
        *sid.add(7) = authority;
        for (i, s) in subs.iter().enumerate() {
            (sid.add(8 + 4 * i) as *mut u32).write_unaligned(*s);
        }
    }
    1
}

// -----| paths |-----

/// PathCchRemoveFileSpec: drop the last part of the path, keeping a root
/// (C:\, \, \\server\share). S_FALSE when there was nothing to drop.
#[no_mangle]
pub unsafe extern "system" fn PathCchRemoveFileSpec(path: *mut u16, cap: usize) -> i32 {
    const S_OK: i32 = 0;
    const S_FALSE: i32 = 1;
    const E_INVALIDARG: i32 = 0x8007_0057u32 as i32;
    if path.is_null() || cap == 0 {
        return E_INVALIDARG;
    }
    let s = unsafe { wstr(path) };
    let bs = b'\\' as u16;
    // Where the root ends (the part that stays).
    let root = if s.len() >= 2 && s[1] == b':' as u16 {
        if s.len() >= 3 && s[2] == bs { 3 } else { 2 }
    } else if s.len() >= 2 && s[0] == bs && s[1] == bs {
        // \\server\share\: the share stays.
        let mut parts = 0;
        let mut end = s.len();
        for (i, &c) in s.iter().enumerate().skip(2) {
            if c == bs {
                parts += 1;
                if parts == 2 {
                    end = i + 1;
                    break;
                }
            }
        }
        end
    } else if s.first() == Some(&bs) {
        1
    } else {
        0
    };
    if s.len() <= root {
        return S_FALSE;
    }
    let cut = match s[root..].iter().rposition(|&c| c == bs) {
        Some(i) => root + i,
        None => root,
    };
    unsafe { *path.add(cut) = 0 };
    S_OK
}

// -----| app packages |-----
//
// No program runs from an app package: the package questions answer
// APPMODEL_ERROR_NO_PACKAGE, as for any unpackaged program on Windows.

const APPMODEL_ERROR_NO_PACKAGE: u32 = 15700;

#[no_mangle]
pub extern "system" fn GetCurrentPackageId(_len: *mut u32, _buf: *mut u8) -> u32 {
    APPMODEL_ERROR_NO_PACKAGE
}

#[no_mangle]
pub extern "system" fn GetCurrentPackageFamilyName(_len: *mut u32, _name: *mut u16) -> u32 {
    APPMODEL_ERROR_NO_PACKAGE
}

#[no_mangle]
pub extern "system" fn GetCurrentPackageFullName(_len: *mut u32, _name: *mut u16) -> u32 {
    APPMODEL_ERROR_NO_PACKAGE
}
