// -----| AMD processors' temperature |-----
//
// AMD has no register for it that a CPU instruction reads, as Intel has: it
// is in the northbridge's PCI configuration (families 10h to 16h, function
// 18.3), or behind an address and data pair in the root's (15h models 60h to
// 7Fh, and Zen: 17h, 19h, 1Ah). What the numbers mean is in sys/heat.rs.
//
// Firmware's own code (AML) may use that pair too, so it is only touched
// while none runs (acpi::while_idle).

use core::sync::atomic::{AtomicI32, Ordering};

use crate::hal::pci::PciAddress;
use crate::sys::heat::{self, Limits};

const NORTHBRIDGE: PciAddress = PciAddress::new(0, 0x18, 3);
const ROOT: PciAddress = PciAddress::new(0, 0, 0);
const AMD: u32 = 0x1022;

/// Zen's: the hottest that any is made for is 105 (some laptops'), and
/// desktop ones since the 7000s run at 95 by design. So a warning only from
/// 100, and off well before the processor cuts the power itself (about 115).
const ZEN: Limits = Limits { warn: Some(100), off: Some(110) };

#[derive(Clone, Copy)]
enum Where {
    /// Function 18.3, with this offset for the temperature and 0x64 for
    /// where it slows down.
    Northbridge,
    /// Through the root's address and data pair at this offset: the
    /// temperature's address, and the slowing down's (0: none).
    Pair(u8, u32, u32),
}

pub struct Sensor {
    at: Where,
    zen: bool,
    offset: i32,
    pub limits: Limits,
}

/// The last reading (i32::MIN: none).
static LAST: AtomicI32 = AtomicI32::new(i32::MIN);

pub fn last() -> Option<i32> {
    Some(LAST.load(Ordering::Relaxed)).filter(|t| *t != i32::MIN)
}

impl Where {
    fn read(self, slows: bool) -> Option<u32> {
        match self {
            Where::Northbridge => Some(NORTHBRIDGE.read_u32(if slows { 0x64 } else { 0xA4 })),
            Where::Pair(_, _, 0) if slows => None,
            Where::Pair(at, temp, slow) => crate::sys::acpi::while_idle(|| {
                ROOT.write_u32(at, if slows { slow } else { temp });
                ROOT.read_u32(at + 4)
            }),
        }
    }
}

/// This PC's, if it has one VEILOS knows. Not in a VM: its northbridge is
/// another's.
pub fn find() -> Option<Sensor> {
    use core::arch::x86_64::__cpuid;
    if &crate::arch::cpuinfo::vendor() != b"AuthenticAMD" {
        return None;
    }
    let id = __cpuid(1).eax;
    let family = (id >> 8 & 0xF) + (id >> 20 & 0xFF);
    let model = (id >> 4 & 0xF) | (id >> 12 & 0xF0);
    let zen = matches!(family, 0x17 | 0x19 | 0x1A);
    let at = match family {
        _ if zen => Where::Pair(0x60, 0x0005_9800, 0),
        0x15 if (0x60..0x80).contains(&model) => Where::Pair(0xB8, 0xD820_0CA4, 0xD820_0C64),
        0x10 if unreliable(model, id & 0xF) => {
            crate::serial_println!("[HEAT] this AMD processor's sensor isn't reliable (erratum 319): not used");
            return None;
        }
        0x10..=0x16 => Where::Northbridge,
        _ => return None,
    };
    let from = if matches!(at, Where::Northbridge) { NORTHBRIDGE } else { ROOT };
    if from.read_u32(0) & 0xFFFF != AMD {
        return None;
    }
    let name = crate::arch::cpuinfo::brand();
    let offset = heat::amd_offset(family, core::str::from_utf8(&name).unwrap_or(""));
    // Before Zen it says itself where it slows down (function 18.3's
    // capabilities, bit 10, say whether it can).
    let slows = if !zen && NORTHBRIDGE.read_u32(0xE8) & 1 << 10 != 0 { at.read(true).and_then(heat::amd_slows_at) } else { None };
    let limits = if zen { ZEN } else { Limits { warn: slows.or(Some(90)), off: None } };
    Some(Sensor { at, zen, offset, limits })
}

/// Erratum 319: family 10h in sockets F and AM2+.
fn unreliable(model: u32, stepping: u32) -> bool {
    match core::arch::x86_64::__cpuid(0x8000_0001).ebx >> 28 {
        0 => true,
        // AM2+ or AM3: DDR3 is only in the second.
        1 if PciAddress::new(0, 0x18, 2).read_u32(0x94) & 1 << 8 == 0 => model < 4 || (model == 4 && stepping <= 2),
        _ => false,
    }
}

impl Sensor {
    pub fn read(&self) -> Option<i32> {
        // Firmware code running just now: what it was a moment ago.
        let Some(reg) = self.at.read(false) else { return last() };
        let t = heat::amd(reg, self.zen, self.offset);
        LAST.store(t.unwrap_or(i32::MIN), Ordering::Relaxed);
        t
    }
}
