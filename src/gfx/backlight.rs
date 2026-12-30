// -----| A laptop screen's backlight |-----
//
// The brightness slider dims the picture where nothing better is known
// (gui/ui.rs). On a laptop whose Intel chipset drives the panel's light with
// a PWM signal, it sets that instead: the light really dims, which saves
// power and keeps black black.
//
// The registers are in the Intel graphics card's BAR 0 (0xC8250..0xC825B:
// control, the period, and how much of it the light is on), in the layout of
// the Cannon Point chipsets (8th to 10th generation Core). They are only
// used if the firmware left the signal on; nothing else of the card is touched.

use core::sync::atomic::{AtomicBool, AtomicI32, AtomicU32, AtomicU64, Ordering};

const CONTROL: u64 = 0xC8250;
const PERIOD: u64 = 0xC8254;
const DUTY: u64 = 0xC8258;
const ENABLED: u32 = 1 << 31;

/// The dimmest the slider goes: a panel can go dark below this.
const LOWEST: i32 = 5;
/// One press of a brightness key.
const KEY_STEP: i32 = 10;

/// The card's registers (mapped), 0 without a backlight VEILOS drives.
static REGISTERS: AtomicU64 = AtomicU64::new(0);
static FULL: AtomicU32 = AtomicU32::new(0);
static SET: AtomicI32 = AtomicI32::new(-1);
static OFF: AtomicBool = AtomicBool::new(false);

fn register(at: u64) -> *mut u32 {
    (REGISTERS.load(Ordering::Acquire) + at) as *mut u32
}

pub fn present() -> bool {
    REGISTERS.load(Ordering::Acquire) != 0
}

/// Is the chipset (its ISA bridge's device id) one with this layout?
fn known_chipset(id: u16) -> bool {
    matches!(id, 0x9D80..=0x9DFF | 0xA300..=0xA37F | 0x0280..=0x02FF | 0x0680..=0x06FF)
}

/// Look for a backlight, and take the brightness the firmware left as the
/// slider's.
pub fn init() {
    let Some(card) = crate::hal::pci::find(|d| d.vendor_id == 0x8086 && d.class == 3 && d.bus == 0 && d.device == 2).into_iter().next() else { return };
    let bridge = crate::hal::pci::find(|d| d.vendor_id == 0x8086 && d.class == 6 && d.subclass == 1 && d.bus == 0).into_iter().next();
    let chipset = bridge.map_or(0, |d| d.device_id);
    if !known_chipset(chipset) {
        crate::serial_println!("[BACKLIGHT] chipset {:04x}: not one VEILOS sets the backlight of", chipset);
        return;
    }
    let a = card.address();
    let low = a.read_u32(0x10);
    if low & 1 != 0 || a.read_u16(4) & 2 == 0 {
        return;
    }
    let base = (low & !0xF) as u64 | if low & 6 == 4 { (a.read_u32(0x14) as u64) << 32 } else { 0 };
    let at = crate::mm::memory::get_phys_mem_offset().as_u64() + base;
    if base == 0 || !crate::mm::memory::is_mapped(at + CONTROL) {
        crate::serial_println!("[BACKLIGHT] the card's registers at {:#x} aren't mapped", base);
        return;
    }
    // SAFETY: the card's registers, mapped; these three only hold the
    // backlight's signal.
    let read = |r: u64| unsafe { core::ptr::read_volatile((at + r) as *const u32) };
    let (control, period, duty) = (read(CONTROL), read(PERIOD), read(DUTY));
    crate::serial_println!("[BACKLIGHT] control {:#x}, on {} of {}", control, duty, period);
    if control == u32::MAX || control & ENABLED == 0 || period == 0 || duty > period {
        crate::serial_println!("[BACKLIGHT] the firmware isn't driving it this way: the picture is dimmed instead");
        return;
    }
    let pct = ((duty as u64 * 100 + period as u64 / 2) / period as u64) as i32;
    FULL.store(period, Ordering::Release);
    SET.store(pct, Ordering::Release);
    crate::gui::desktop::BRIGHTNESS.store(pct, Ordering::Relaxed);
    REGISTERS.store(at, Ordering::Release);
}

/// The register's value for a percentage.
fn level(pct: i32) -> u32 {
    (FULL.load(Ordering::Acquire) as u64 * pct as u64 / 100) as u32
}

fn write(pct: i32) {
    // SAFETY: as in `init`, which found it.
    unsafe { core::ptr::write_volatile(register(DUTY), level(pct)) };
}

/// From the acpi thread, ten times a second: `steps` presses of the
/// brightness keys, then the slider's value to the light.
pub fn tick(steps: i32) {
    use crate::gui::desktop::BRIGHTNESS;
    if steps != 0 {
        let v = BRIGHTNESS.load(Ordering::Relaxed) + steps * KEY_STEP;
        BRIGHTNESS.store(v.clamp(LOWEST, 100), Ordering::Relaxed);
    }
    if !present() {
        return;
    }
    if OFF.load(Ordering::Acquire) {
        // Waking from sleep turns it on, with the lid closed too.
        // SAFETY: as in `init`, which found it.
        if unsafe { core::ptr::read_volatile(register(DUTY)) } != 0 {
            write(0);
        }
        return;
    }
    let want = BRIGHTNESS.load(Ordering::Relaxed).clamp(LOWEST, 100);
    // Read back too: the firmware sets its own after a sleep.
    // SAFETY: as in `init`, which found it.
    let duty = unsafe { core::ptr::read_volatile(register(DUTY)) };
    if SET.swap(want, Ordering::AcqRel) != want || duty != level(want) {
        write(want);
    }
}

/// The light off (the lid closed, or nobody here: sys/idle.rs), or back as it was.
pub fn set_off(off: bool) {
    if !present() || OFF.swap(off, Ordering::AcqRel) == off {
        return;
    }
    if off {
        write(0);
    } else {
        // `tick` sets it again.
        SET.store(-1, Ordering::Release);
    }
}

/// For the crash screen: the light on, whatever turned it off.
pub fn on_for_crash() {
    if present() && OFF.load(Ordering::Acquire) {
        write(crate::gui::desktop::BRIGHTNESS.load(Ordering::Relaxed).clamp(LOWEST, 100));
    }
}

pub fn describe() -> alloc::string::String {
    let pct = crate::gui::desktop::BRIGHTNESS.load(Ordering::Relaxed);
    if present() {
        alloc::format!("Screen: {}% (its backlight)", pct)
    } else {
        alloc::format!("Screen: {}% (no backlight found)", pct)
    }
}
