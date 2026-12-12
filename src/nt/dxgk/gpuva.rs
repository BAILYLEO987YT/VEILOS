// VEILOS: GPU virtual address ranges (VidMm's, for a WDDM 2 GpuMmu driver)
//
// With GpuMmu each process has a GPU virtual address space VidMm manages;
// a driver reserves ranges in it with DxgkCbReserveGpuVirtualAddressRange
// (NVIDIA does, making a process: without it DxgkDdiCreateProcess failed
// with STATUS_NO_MEMORY on the PC). Only the bookkeeping so far: which
// ranges are taken. Mapping them (page tables, UpdatePageTable) comes with
// the copy engine (WDDM_DESIGN.md).
//
// DXGKARGCB_RESERVEGPUVIRTUALADDRESSRANGE (0x30, checked in k1's
// layout.c): hDxgkProcess 0, SizeInBytes 8, Alignment 0x10,
// StartVirtualAddress 0x18 (out), BaseAddress 0x20 (0: anywhere), Flags
// 0x28 (AllowUserModeMapping bit 0).

use alloc::vec::Vec;
use spin::Mutex;

use super::{rd, wr};
use crate::nt::ntos::{NtStatus, STATUS_INVALID_PARAMETER, STATUS_NO_MEMORY, STATUS_SUCCESS};

const STATUS_CONFLICTING_ADDRESSES: NtStatus = 0xC000_0018u32 as i32;

/// Where ranges VEILOS picks start (the low 4 GiB left to fixed ones),
/// and the address space's end (GM107's GPU virtual addresses are 40 bits).
const FLOOR: u64 = 1 << 32;
const END: u64 = 1 << 40;
/// The least alignment: the leaf page table coverage of 64 KiB pages.
const MIN_ALIGN: u64 = 64 << 10;

/// Reserved ranges: (dxgkrnl's process handle, start, size).
static RANGES: Mutex<Vec<(u64, u64, u64)>> = Mutex::new(Vec::new());

fn overlaps(list: &[(u64, u64, u64)], process: u64, start: u64, size: u64) -> bool {
    list.iter().any(|&(p, s, n)| p == process && start < s + n && s < start + size)
}

/// DxgkCbReserveGpuVirtualAddressRange(hAdapter, pArgs).
pub extern "win64" fn reserve_gpu_virtual_address_range(_adapter: u64, a: *mut u8) -> NtStatus {
    if a.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    let (process, size, align, base): (u64, u64, u32, u64) = unsafe { (rd(a, 0), rd(a, 8), rd(a, 0x10), rd(a, 0x20)) };
    if size == 0 || (align != 0 && !align.is_power_of_two()) {
        return STATUS_INVALID_PARAMETER;
    }
    let Some(start) = reserve(process, size, align as u64, base, FLOOR, END) else {
        if base != 0 {
            crate::serial_println!("[DXGK] GPU VA {:#x}+{:#x} for process {:#x}: taken", base, size, process);
            return STATUS_CONFLICTING_ADDRESSES;
        }
        return STATUS_NO_MEMORY;
    };
    unsafe { wr::<u64>(a, 0x18, start) };
    crate::serial_println!("[DXGK] GPU VA reserved for process {:#x}: {:#x}+{:#x} (base asked {:#x}, alignment {:#x})", process, start, size, base, align);
    STATUS_SUCCESS
}

/// Take `size` bytes of `process`'s GPU address space: at `base` if not 0,
/// else the lowest free place in [`min`, `max`). None if it's taken or full.
pub fn reserve(process: u64, size: u64, align: u64, base: u64, min: u64, max: u64) -> Option<u64> {
    let align = align.max(MIN_ALIGN);
    let mut list = RANGES.lock();
    let start = if base != 0 {
        if overlaps(&list, process, base, size) {
            return None;
        }
        base
    } else {
        // The lowest free place at or above `min`.
        let mut at = min.max(FLOOR);
        loop {
            at = (at + align - 1) & !(align - 1);
            if at + size > max.min(END) {
                return None;
            }
            match list.iter().filter(|&&(p, s, n)| p == process && at < s + n && s < at + size).map(|&(_, s, n)| s + n).max() {
                Some(after) => at = after,
                None => break at,
            }
        }
    };
    list.push((process, start, size));
    Some(start)
}

/// Whether [`start`, `start + size`) lies inside one range `process` has.
pub fn within(process: u64, start: u64, size: u64) -> bool {
    RANGES.lock().iter().any(|&(p, s, n)| p == process && s <= start && start + size <= s + n)
}

/// The size of `process`'s range starting at `start`.
pub fn size_of(process: u64, start: u64) -> Option<u64> {
    RANGES.lock().iter().find(|&&(p, s, _)| p == process && s == start).map(|r| r.2)
}

/// Give back the range of `process`'s that starts at `start`.
pub fn release(process: u64, start: u64) {
    RANGES.lock().retain(|&(p, s, _)| !(p == process && s == start));
}

/// A process went: its ranges with it.
pub fn forget_process(process: u64) {
    RANGES.lock().retain(|&(p, _, _)| p != process);
}
