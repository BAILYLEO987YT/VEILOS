// Intel VT-d (the IOMMU), read only: whether the firmware left DMA
// remapping or protected memory switched on. VEILOS doesn't set the IOMMU
// up, so with either on, a device's DMA goes through tables VEILOS never
// built, or is refused in the protected regions: the GTX 745 on the test
// PC fetched its commands but its completion writes never reached memory.
//
// ACPI DMAR: header (36 bytes), HostAddressWidth (u8) 36, Flags 37, then
// remapping structures from 48: Type (u16) 0, Length (u16) 2; a DRHD
// (type 0) has Flags 4, Segment (u16) 6, RegisterBaseAddress (u64) 8.
// A unit's registers: VER 0x0, CAP 0x8, ECAP 0x10, GSTS 0x1C (bit 31
// translation enabled, 30 root table set, 25 interrupt remapping
// enabled), PMEN 0x64 (bit 31 enable protected memory, bit 0 protected
// region status), PLMBASE 0x68, PLMLIMIT 0x6C, PHMBASE 0x70, PHMLIMIT 0x78.

use alloc::string::String;
use alloc::vec::Vec;

/// One line per remapping unit (or why there is none), for the log.
pub fn report() -> Vec<String> {
    let mut out = Vec::new();
    let Some(dmar) = crate::arch::smp::acpi_table(b"DMAR") else {
        out.push(String::from("[VT-d] no DMAR table: no IOMMU described"));
        return out;
    };
    let off = crate::mm::memory::get_phys_mem_offset().as_u64();
    let rd = |pa: u64, len: usize| -> Vec<u8> { unsafe { core::slice::from_raw_parts((off + pa) as *const u8, len).to_vec() } };
    let head = rd(dmar, 48);
    let len = u32::from_le_bytes(head[4..8].try_into().unwrap()) as usize;
    let all = rd(dmar, len.min(4096));
    out.push(alloc::format!("[VT-d] DMAR at {:#x}: host address width {}, flags {:#x}", dmar, all[36] as u32 + 1, all[37]));
    let mut at = 48;
    while at + 4 <= all.len() {
        let kind = u16::from_le_bytes([all[at], all[at + 1]]);
        let slen = u16::from_le_bytes([all[at + 2], all[at + 3]]) as usize;
        if slen < 4 || at + slen > all.len() {
            break;
        }
        if kind == 0 && slen >= 16 {
            let flags = all[at + 4];
            let base = u64::from_le_bytes(all[at + 8..at + 16].try_into().unwrap());
            let va = crate::nt::ntos::mm::MmMapIoSpace(base, 0x1000, 0);
            if va == 0 {
                out.push(alloc::format!("[VT-d] unit at {:#x}: couldn't map its registers", base));
            } else {
                let r32 = |o: u64| unsafe { core::ptr::read_volatile((va + o) as *const u32) };
                let r64 = |o: u64| unsafe { core::ptr::read_volatile((va + o) as *const u64) };
                let gsts = r32(0x1C);
                let pmen = r32(0x64);
                out.push(alloc::format!(
                    "[VT-d] unit at {:#x}{}: version {:#x}, translation {}, root table {}, interrupt remapping {}, protected memory {} (status {}; low {:#x}-{:#x}, high {:#x}-{:#x}); cap {:#x} ecap {:#x}",
                    base, if flags & 1 != 0 { " (all other devices)" } else { "" }, r32(0),
                    if gsts & (1 << 31) != 0 { "ON" } else { "off" },
                    if gsts & (1 << 30) != 0 { "set" } else { "unset" },
                    if gsts & (1 << 25) != 0 { "ON" } else { "off" },
                    if pmen & (1 << 31) != 0 { "ON" } else { "off" }, pmen & 1,
                    r32(0x68), r32(0x6C), r64(0x70), r64(0x78), r64(0x8), r64(0x10)
                ));
                crate::nt::ntos::mm::MmUnmapIoSpace(va, 0x1000);
            }
        }
        at += slen;
    }
    out
}
