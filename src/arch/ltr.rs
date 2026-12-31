// -----| How soon the chipset's parts want memory back (LTR) |-----
//
// Each part of an Intel chipset (USB, SATA, sound, the ports of PCI Express)
// tells the processor how long it can wait for memory (Latency Tolerance
// Reporting). The processor only goes to a deeper sleep of the whole package
// if waking from it takes less than the shortest of these: one part that asks
// for very little holds it at C2.
//
// The power controller shows them all. Its place and registers are known here
// for the chipsets in one package with 8th to 10th generation Core processors
// for laptops, as Linux has them (drivers/platform/x86/intel/pmc/cnp.c).
// Reads only.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

const BASE: u64 = 0xFE00_0000;
const PARTS: [(u64, &str); 19] = [
    (0x1B60, "PCI Express ports A"),
    (0x1B64, "PCI Express ports B"),
    (0x1B68, "SATA"),
    (0x1B6C, "Ethernet"),
    (0x1B70, "USB"),
    (0x1B78, "management engine"),
    (0x1B7C, "EVA"),
    (0x1B80, "PCI Express ports C"),
    (0x1B84, "sound"),
    (0x1BF0, "built-in Wi-Fi"),
    (0x1B8C, "serial buses"),
    (0x1B94, "PCI Express ports D"),
    (0x1B98, "PCI Express ports E"),
    (0x1B90, "camera"),
    (0x1B9C, "eSPI"),
    (0x1BA0, "SD card"),
    (0x1BA4, "sensors"),
    (0x1BF8, "UFS"),
    (0x1BF4, "eMMC"),
];

/// The shorter of the two waits in a register, in ns, of those asked for.
fn wait(v: u32) -> Option<u64> {
    let one = |h: u32| {
        let scale = h >> 10 & 7;
        (h & 1 << 15 != 0 && scale <= 5).then(|| ((h & 0x3FF) as u64) << (5 * scale))
    };
    [one(v & 0xFFFF), one(v >> 16)].into_iter().flatten().min()
}

/// The parts that ask for the shortest waits, for CPU WHY.
pub fn report() -> Vec<String> {
    // The laptop chipsets before (Sunrise Point: its controller is a PCI
    // device, 9d21) have them elsewhere, and desktops' aren't known here.
    if !matches!(super::meter::intel_model(), 0x8E | 0xA6)
        || !crate::hal::pci::find(|d| (d.vendor_id, d.device_id) == (0x8086, 0x9D21)).is_empty()
    {
        return Vec::new();
    }
    let base = crate::mm::memory::get_phys_mem_offset().as_u64() + BASE;
    if !crate::mm::memory::is_mapped(base + 0x1000) {
        return alloc::vec![String::from("Chipset: what its parts ask for can't be read (not mapped)")];
    }
    // SAFETY: mapped, and reading these changes nothing.
    let read = |at: u64| unsafe { ((base + at) as *const u32).read_volatile() };
    let mut asks: Vec<(u64, &str)> = Vec::new();
    for (at, name) in PARTS {
        let v = read(at);
        if v == u32::MAX {
            return alloc::vec![String::from("Chipset: what its parts ask for can't be read")];
        }
        asks.extend(wait(v).map(|ns| (ns, name)));
    }
    asks.sort();
    if asks.is_empty() {
        return alloc::vec![String::from("Chipset: no part asks for memory within a time")];
    }
    let mut out = alloc::vec![String::from("How long the chipset's parts can wait for memory, the shortest first:")];
    out.extend(asks.iter().take(5).map(|(ns, name)| format!("  {}.{} us  {}", ns / 1000, ns % 1000 / 100, name)));
    out
}
