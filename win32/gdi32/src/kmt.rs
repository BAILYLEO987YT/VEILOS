//! D3DKMT*: the calls a user-mode display driver and the D3D runtime make
//! to the kernel's dxgkrnl (WDDM_DESIGN.md, W5a). Each passes its Windows
//! structure, unchanged, to VEIL_D3DKMT (src/nt/dxgk/kmt.rs); the ones the
//! kernel doesn't do yet say so on the debug log and fail.

use nt_abi::{kmt, NtStatus};

#[link(name = "ntdll", kind = "raw-dylib")]
unsafe extern "system" {
    fn VeilD3dkmt(op: u64, args: u64) -> NtStatus;
    fn VeilDebugPrint(text: *const u8, len: usize) -> NtStatus;
}

const STATUS_NOT_SUPPORTED: NtStatus = 0xC000_00BBu32 as i32;
const STATUS_INVALID_PARAMETER: NtStatus = 0xC000_000Du32 as i32;

macro_rules! kmt_calls {
    ($($name:ident => $op:path;)*) => {$(
        #[no_mangle]
        pub extern "system" fn $name(args: *mut u8) -> NtStatus {
            if args.is_null() {
                return STATUS_INVALID_PARAMETER;
            }
            unsafe { VeilD3dkmt($op, args as u64) }
        }
    )*};
}

kmt_calls! {
    D3DKMTEnumAdapters2 => kmt::ENUM_ADAPTERS2;
    D3DKMTEnumAdapters3 => kmt::ENUM_ADAPTERS3;
    D3DKMTOpenAdapterFromLuid => kmt::OPEN_ADAPTER_FROM_LUID;
    D3DKMTCloseAdapter => kmt::CLOSE_ADAPTER;
    D3DKMTQueryAdapterInfo => kmt::QUERY_ADAPTER_INFO;
    D3DKMTEscape => kmt::ESCAPE;
    D3DKMTOpenAdapterFromGdiDisplayName => kmt::OPEN_ADAPTER_FROM_GDI_DISPLAY_NAME;
    D3DKMTOpenAdapterFromDeviceName => kmt::OPEN_ADAPTER_FROM_DEVICE_NAME;
    D3DKMTCreateDevice => kmt::CREATE_DEVICE;
    D3DKMTDestroyDevice => kmt::DESTROY_DEVICE;
    D3DKMTCreateContextVirtual => kmt::CREATE_CONTEXT_VIRTUAL;
    D3DKMTDestroyContext => kmt::DESTROY_CONTEXT;
    D3DKMTCreatePagingQueue => kmt::CREATE_PAGING_QUEUE;
    D3DKMTDestroyPagingQueue => kmt::DESTROY_PAGING_QUEUE;
    D3DKMTCreateSynchronizationObject => kmt::CREATE_SYNC_OBJECT;
    D3DKMTCreateSynchronizationObject2 => kmt::CREATE_SYNC_OBJECT2;
    D3DKMTDestroySynchronizationObject => kmt::DESTROY_SYNC_OBJECT;
    D3DKMTCreateAllocation => kmt::CREATE_ALLOCATION;
    D3DKMTCreateAllocation2 => kmt::CREATE_ALLOCATION2;
    D3DKMTDestroyAllocation => kmt::DESTROY_ALLOCATION;
    D3DKMTDestroyAllocation2 => kmt::DESTROY_ALLOCATION;
    D3DKMTMapGpuVirtualAddress => kmt::MAP_GPU_VA;
    D3DKMTReserveGpuVirtualAddress => kmt::RESERVE_GPU_VA;
    D3DKMTFreeGpuVirtualAddress => kmt::FREE_GPU_VA;
    D3DKMTMakeResident => kmt::MAKE_RESIDENT;
    D3DKMTEvict => kmt::EVICT;
    D3DKMTLock2 => kmt::LOCK2;
    D3DKMTUnlock2 => kmt::UNLOCK2;
    D3DKMTSubmitCommand => kmt::SUBMIT_COMMAND;
    D3DKMTSignalSynchronizationObjectFromGpu2 => kmt::SIGNAL_SYNC_FROM_GPU2;
    D3DKMTWaitForSynchronizationObjectFromCpu => kmt::WAIT_SYNC_FROM_CPU;
    D3DKMTWaitForSynchronizationObjectFromGpu => kmt::WAIT_SYNC_FROM_GPU;
    D3DKMTSignalSynchronizationObjectFromCpu => kmt::SIGNAL_SYNC_FROM_CPU;
}

/// D3DKMTEnumAdapters (the older call): D3DKMT_ENUMADAPTERS { NumAdapters,
/// Adapters[16] (D3DKMT_ADAPTERINFO, 0x14 bytes each) from 4 }, made from
/// EnumAdapters2.
#[no_mangle]
pub extern "system" fn D3DKMTEnumAdapters(args: *mut u8) -> NtStatus {
    if args.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    let mut list = [0u8; 16 * 0x14];
    let mut e2 = [0u8; 0x10];
    e2[0..4].copy_from_slice(&16u32.to_le_bytes());
    e2[8..16].copy_from_slice(&(list.as_mut_ptr() as u64).to_le_bytes());
    let st = unsafe { VeilD3dkmt(kmt::ENUM_ADAPTERS2, e2.as_mut_ptr() as u64) };
    if st < 0 {
        return st;
    }
    let n = u32::from_le_bytes(e2[0..4].try_into().unwrap()).min(16);
    unsafe {
        (args as *mut u32).write_unaligned(n);
        core::ptr::copy_nonoverlapping(list.as_ptr(), args.add(4), n as usize * 0x14);
    }
    st
}

macro_rules! not_yet {
    ($($name:ident)*) => {$(
        #[no_mangle]
        pub extern "system" fn $name(_args: *mut u8) -> NtStatus {
            let msg = concat!("gdi32: ", stringify!($name), " isn't done yet\n");
            unsafe { VeilDebugPrint(msg.as_ptr(), msg.len()) };
            STATUS_NOT_SUPPORTED
        }
    )*};
}

// What NVIDIA's D3D11 driver looks up (nvwgf2umx.dll), for the next
// slices: submission, synchronization, keyed mutexes.
not_yet! {
    D3DKMTCreateContext
    D3DKMTLock D3DKMTUnlock D3DKMTRender D3DKMTPresent
    D3DKMTGetDeviceState D3DKMTQueryResourceInfo D3DKMTOpenResource D3DKMTOpenResource2
    D3DKMTQueryVideoMemoryInfo D3DKMTQueryClockCalibration D3DKMTSetQueuedLimit
    D3DKMTOpenSynchronizationObject
    D3DKMTSignalSynchronizationObject D3DKMTSignalSynchronizationObject2 D3DKMTSignalSynchronizationObjectFromGpu
    D3DKMTWaitForSynchronizationObject D3DKMTWaitForSynchronizationObject2
    D3DKMTCreateKeyedMutex D3DKMTCreateKeyedMutex2 D3DKMTOpenKeyedMutex D3DKMTOpenKeyedMutex2 D3DKMTDestroyKeyedMutex
    D3DKMTAcquireKeyedMutex D3DKMTAcquireKeyedMutex2 D3DKMTReleaseKeyedMutex D3DKMTReleaseKeyedMutex2
    D3DKMTUpdateGpuVirtualAddress D3DKMTOpenAdapterFromHdc
}
