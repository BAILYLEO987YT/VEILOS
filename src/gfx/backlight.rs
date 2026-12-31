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
//
// The firmware turns the light to its own level at every start, so the one
// chosen is kept (/etc/brightness.cfg, one for the PC) and set again as soon
// as the volume can be read, before VEILOS draws a picture.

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

const CFG: &str = "/etc/brightness.cfg";
const FIRST_LINE: &str = "VBR1";
/// Kept this long after it last changed: a slider being dragged is one change.
const SETTLED_MS: u64 = 1000;
/// The brightness kept, or what the PC started with if none is.
static KEPT: AtomicI32 = AtomicI32::new(100);

fn register(at: u64) -> *mut u32 {
    REGISTERS.load(Ordering::Acquire).wrapping_add(at) as *mut u32
}

pub fn present() -> bool {
    REGISTERS.load(Ordering::Acquire) != 0
}

/// Is the chipset (its ISA bridge's device id) one with this layout?
#[cfg(not(feature = "power-test"))]
fn known_chipset(id: u16) -> bool {
    matches!(id, 0x9D80..=0x9DFF | 0xA300..=0xA37F | 0x0280..=0x02FF | 0x0680..=0x06FF)
}

/// The brightness as it's shown, whatever set it.
fn chosen() -> i32 {
    crate::gui::desktop::BRIGHTNESS.load(Ordering::Relaxed).clamp(LOWEST, 100)
}

fn read_kept() -> Option<i32> {
    let text = crate::fs::vfs::VFS.read_file(CFG).ok().and_then(|b| alloc::string::String::from_utf8(b).ok())?;
    let mut lines = text.lines();
    if lines.next() != Some(FIRST_LINE) {
        return None;
    }
    lines.find_map(|l| l.strip_prefix("level=")).and_then(|v| v.parse::<i32>().ok()).map(|v| v.clamp(LOWEST, 100))
}

/// Once the VEILOS volume can be read, before the first picture: find the
/// backlight, and set the brightness kept. Not in safe mode, whose screen is
/// as the firmware left it.
pub fn start() {
    if !crate::sys::recovery::safe_mode() {
        find();
        if let Some(pct) = read_kept() {
            crate::gui::desktop::BRIGHTNESS.store(pct, Ordering::Relaxed);
            if present() {
                SET.store(pct, Ordering::Release);
                write(pct);
            }
            crate::serial_println!("[BACKLIGHT] {}% as kept", pct);
        }
    }
    KEPT.store(chosen(), Ordering::Relaxed);
}

/// From the desktop's loop: keep the brightness once it has settled.
pub fn poll(now_ms: u64) {
    static LAST: AtomicI32 = AtomicI32::new(-1);
    static SINCE: AtomicU64 = AtomicU64::new(0);
    let now = chosen();
    if now == KEPT.load(Ordering::Relaxed) {
        return;
    }
    if LAST.swap(now, Ordering::Relaxed) != now {
        SINCE.store(now_ms, Ordering::Relaxed);
    } else if now_ms.saturating_sub(SINCE.load(Ordering::Relaxed)) >= SETTLED_MS {
        keep();
    }
}

/// Keep the brightness if it changed: also right before a power-off, restart
/// or sleep.
pub fn keep() {
    let now = chosen();
    // Also when it can't be written: tried again at the next change, not at
    // every pass of the loop.
    if KEPT.swap(now, Ordering::Relaxed) == now {
        return;
    }
    let _ = crate::fs::vfs::VFS.create_dir("/etc");
    match crate::fs::vfs::VFS.write_file(CFG, alloc::format!("{}\nlevel={}\n", FIRST_LINE, now).as_bytes()) {
        Ok(()) => crate::serial_println!("[BACKLIGHT] {}% kept", now),
        Err(e) => crate::serial_println!("[BACKLIGHT] {}% couldn't be kept: {:?}", now, e),
    }
}

/// The test's registers (Cargo.toml, power-test): lit fully, as firmware
/// leaves them. Control, period, duty.
#[cfg(feature = "power-test")]
static MADE_UP: [AtomicU32; 3] = [AtomicU32::new(ENABLED), AtomicU32::new(1000), AtomicU32::new(1000)];

#[cfg(feature = "power-test")]
fn find() {
    take((MADE_UP.as_ptr() as u64).wrapping_sub(CONTROL));
}

/// Look for a backlight VEILOS can drive.
#[cfg(not(feature = "power-test"))]
fn find() {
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
    take(at);
}

/// Drive the light of the registers at `at`, if the firmware left it on, and
/// take its brightness as the slider's.
fn take(at: u64) {
    // SAFETY: the card's registers, mapped; these three only hold the
    // backlight's signal.
    let read = |r: u64| unsafe { core::ptr::read_volatile(at.wrapping_add(r) as *const u32) };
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
    #[cfg(feature = "power-test")]
    crate::serial_println!("[LIGHT] {} of {}", level(pct), FULL.load(Ordering::Acquire));
    // SAFETY: as in `take`, which found it.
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
        // SAFETY: as in `take`, which found it.
        if unsafe { core::ptr::read_volatile(register(DUTY)) } != 0 {
            write(0);
        }
        return;
    }
    let want = BRIGHTNESS.load(Ordering::Relaxed).clamp(LOWEST, 100);
    // Read back too: the firmware sets its own after a sleep.
    // SAFETY: as in `take`, which found it.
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
