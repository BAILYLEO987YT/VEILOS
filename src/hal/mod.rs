// =============================================================================
// VEILOS: hardware abstraction layer, device model
// =============================================================================
//
// Every PCI device gets one `Device` record. Drivers are listed in `DRIVERS`;
// `bind(class)` hands each device of that class to the first driver whose
// `matches` accepts it, calls the driver's `probe`, and records the outcome.
// Drivers no longer search the PCI list themselves, so a second AHCI
// controller or NIC needs no driver changes, and `devices()` shows what is
// driven and what isn't (the terminal's DEVICES command).
//
// Binding runs one class at a time, at the point in boot where that class
// used to be initialised (storage and network early, display once the
// executor is about to start), so the boot order is unchanged. Devices
// hot-plugged later (`hotplug.rs`) are added with `add` and bound on the
// spot; `remove` asks the driver to let go before the slot is powered off.
//
// Logical devices (the one GPU / display / NIC software sees, backed by
// however many physical devices are bound here) build on this: see
// HAL_DESIGN.md.

// -----| submodules |-----

pub mod hotplug;
pub mod pci;
pub mod vtd;
pub mod wake;

use alloc::{format, string::String, vec::Vec};
use spin::Mutex;

use crate::hal::pci::PciDevice;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum DeviceClass {
    Storage,
    Network,
    Display,
    Multimedia,
    Bridge,
    SerialBus,
    Other,
}

impl DeviceClass {
    fn of(dev: &PciDevice) -> Self {
        match dev.class {
            0x01 => Self::Storage,
            0x02 => Self::Network,
            0x03 => Self::Display,
            0x04 => Self::Multimedia,
            0x06 => Self::Bridge,
            0x0C => Self::SerialBus,
            _ => Self::Other,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DeviceState {
    /// No driver matches (or its class hasn't been bound yet).
    Unbound,
    /// A driver is running it.
    Bound,
    /// A driver matched but declined or failed; the reason is kept.
    Failed(String),
    /// Hot-removed. The record stays so device ids don't change.
    Removed,
}

#[derive(Clone)]
pub struct Device {
    pub id: usize,
    pub class: DeviceClass,
    pub pci: PciDevice,
    pub driver: Option<&'static str>,
    pub state: DeviceState,
}

impl Device {
    pub fn location(&self) -> String {
        format!("{:02x}:{:02x}.{}", self.pci.bus, self.pci.device, self.pci.function)
    }
}

pub struct Driver {
    pub name: &'static str,
    pub class: DeviceClass,
    pub matches: fn(&PciDevice) -> bool,
    /// Take ownership of the device. `Err` explains why it wasn't driven.
    pub probe: fn(&PciDevice) -> Result<(), String>,
    /// Let go of the device (stop DMA, drop it from the logical device) so it
    /// can be removed. None: the driver can't, and hot-removal is refused.
    pub remove: Option<fn(&PciDevice) -> Result<(), String>>,
    /// Before S3 (sleep.rs): stop DMA and anything that would touch the
    /// device while it is off. None: nothing to do.
    pub suspend: Option<fn(&PciDevice)>,
    /// After S3: the device lost power; its PCI configuration is already
    /// back. Set it up again so what used it carries on. None: it is left
    /// as the firmware leaves it (unusable until the next boot).
    pub resume: Option<fn(&PciDevice) -> Result<(), String>>,
}

/// Every driver the kernel has, in match priority order.
static DRIVERS: &[Driver] = &[
    crate::drivers::storage::ahci::DRIVER,
    crate::drivers::storage::nvme::DRIVER,
    crate::net::network::VIRTIO_NET_DRIVER,
    crate::drivers::net::e1000::DRIVER,
    crate::drivers::net::r8169::DRIVER,
    crate::drivers::net::iwlwifi::DRIVER,
    crate::drivers::net::ath10k::DRIVER,
    crate::gfx::graphics::LFB_DISPLAY_DRIVER,
    crate::drivers::audio::DRIVER,
    crate::drivers::usb::XHCI_DRIVER,
];

static DEVICES: Mutex<Vec<Device>> = Mutex::new(Vec::new());

/// Build the device list from the PCI registry. Call once, after `pci::init`.
pub fn init() {
    let devices: Vec<Device> = crate::hal::pci::devices()
        .into_iter()
        .enumerate()
        .map(|(id, pci)| Device { id, class: DeviceClass::of(&pci), pci, driver: None, state: DeviceState::Unbound })
        .collect();
    crate::serial_println!("[HAL] {} device(s), {} driver(s)", devices.len(), DRIVERS.len());
    *DEVICES.lock() = devices;
}

/// The drivers that match a device this PC has, each once.
pub fn drivers_here() -> Vec<(&'static str, DeviceClass)> {
    let devices = DEVICES.lock();
    DRIVERS.iter()
        .filter(|drv| devices.iter().any(|d| d.class == drv.class && d.state != DeviceState::Removed && (drv.matches)(&d.pci)))
        .map(|drv| (drv.name, drv.class))
        .collect()
}

/// Offer every device of `class` to the drivers.
pub fn bind(class: DeviceClass) {
    let candidates: Vec<(usize, PciDevice)> = DEVICES
        .lock()
        .iter()
        .filter(|d| d.class == class && d.state == DeviceState::Unbound)
        .map(|d| (d.id, d.pci.clone()))
        .collect();

    for (id, pci) in candidates {
        bind_one(id, &pci);
    }
    // No driver for any display adapter: the framebuffer the firmware set
    // up still works, at the mode it chose, on any GPU.
    if class == DeviceClass::Display && crate::gfx::graphics::HEADS.lock().is_empty() {
        crate::gfx::graphics::bind_firmware_framebuffer();
    }
}

fn bind_one(id: usize, pci: &PciDevice) {
    let class = DeviceClass::of(pci);
    let Some(driver) = DRIVERS.iter().find(|drv| drv.class == class && (drv.matches)(pci)) else {
        return;
    };
    // Safe mode, or turned off in recovery: left alone.
    if let Some(why) = crate::sys::recovery::refuse_driver(driver.name, class) {
        crate::serial_println!("[HAL] {:02x}:{:02x}.{} {:?}: {} {}", pci.bus, pci.device, pci.function, class, driver.name, why);
        let mut devices = DEVICES.lock();
        devices[id].driver = Some(driver.name);
        devices[id].state = DeviceState::Failed(why);
        return;
    }
    // Firmware or a previous OS may have left it asleep.
    if pci.power_state().is_some_and(|s| s != crate::hal::pci::PowerState::D0) {
        pci.set_power_state(crate::hal::pci::PowerState::D0);
        crate::serial_println!("[HAL] {:02x}:{:02x}.{} woken to D0 for its driver", pci.bus, pci.device, pci.function);
    }
    // The device list is not locked during probe: drivers may take a
    // while (disk spin-up, DHCP start) and may call back into the HAL.
    let result = (driver.probe)(pci);
    let mut devices = DEVICES.lock();
    let dev = &mut devices[id];
    dev.driver = Some(driver.name);
    dev.state = match result {
        Ok(()) => DeviceState::Bound,
        Err(why) => DeviceState::Failed(why),
    };
    crate::serial_println!("[HAL] {} {:?} -> {} ({:?})", dev.location(), class, driver.name, dev.state);
}

/// A device that appeared after boot: record it and offer it to the drivers.
pub fn add(pci: PciDevice) {
    let id = {
        let mut devices = DEVICES.lock();
        let id = devices.len();
        devices.push(Device { id, class: DeviceClass::of(&pci), pci: pci.clone(), driver: None, state: DeviceState::Unbound });
        id
    };
    crate::serial_println!("[HAL] {:02x}:{:02x}.{} added", pci.bus, pci.device, pci.function);
    bind_one(id, &pci);
}

/// Prepare every device on `bus` for removal. Fails, changing nothing, if
/// any of them has a driver that can't let go.
pub fn remove_bus(bus: u8) -> Result<(), String> {
    let on_bus: Vec<Device> = DEVICES.lock().iter().filter(|d| d.pci.bus == bus && d.state != DeviceState::Removed).cloned().collect();
    let driver_of = |d: &Device| DRIVERS.iter().find(|drv| Some(drv.name) == d.driver);
    if let Some(d) = on_bus.iter().find(|d| d.state == DeviceState::Bound && driver_of(d).is_some_and(|drv| drv.remove.is_none())) {
        return Err(format!("{} ({}) can't be released", d.location(), d.driver.unwrap_or("?")));
    }
    for d in &on_bus {
        if d.state == DeviceState::Bound {
            if let Some(remove) = driver_of(d).and_then(|drv| drv.remove) {
                if let Err(why) = remove(&d.pci) {
                    crate::serial_println!("[HAL] {}: driver release reported: {}", d.location(), why);
                }
            }
        }
        mark_removed(d.id);
    }
    Ok(())
}

/// Record that the device is gone (after `remove_bus`, or a surprise removal,
/// where the driver finds out from the hardware no longer answering).
fn mark_removed(id: usize) {
    let mut devices = DEVICES.lock();
    let d = &mut devices[id];
    d.state = DeviceState::Removed;
    crate::hal::pci::unregister(d.pci.bus, d.pci.device, d.pci.function);
    crate::serial_println!("[HAL] {} removed", d.location());
}

/// Surprise removal of everything on `bus`: drivers are told (best effort),
/// the records are marked removed.
pub fn gone_bus(bus: u8) {
    let on_bus: Vec<Device> = DEVICES.lock().iter().filter(|d| d.pci.bus == bus && d.state != DeviceState::Removed).cloned().collect();
    for d in &on_bus {
        if d.state == DeviceState::Bound {
            if let Some(remove) = DRIVERS.iter().find(|drv| Some(drv.name) == d.driver).and_then(|drv| drv.remove) {
                let _ = remove(&d.pci);
            }
        }
        mark_removed(d.id);
    }
}

/// Put devices nobody drives into D3hot (call once every class is bound).
/// Bridges keep forwarding for the devices behind them, display adapters may
/// still show firmware's console, and USB controllers may be running the
/// firmware's legacy keyboard emulation, so those stay on.
pub fn power_down_idle() {
    let idle: Vec<Device> = DEVICES.lock().iter()
        .filter(|d| d.state != DeviceState::Bound && d.state != DeviceState::Removed)
        .filter(|d| !matches!(d.class, DeviceClass::Bridge | DeviceClass::Display | DeviceClass::SerialBus))
        .filter(|d| d.pci.header_type == 0)
        .cloned()
        .collect();
    for d in idle {
        if d.pci.set_power_state(crate::hal::pci::PowerState::D3hot) {
            crate::serial_println!("[HAL] {} {:04x}:{:04x} not driven: now in D3hot", d.location(), d.pci.vendor_id, d.pci.device_id);
        }
    }
}

/// A Windows driver (nt/ntos/pnp.rs), or one found by the firmware's tables
/// (drivers/touchpad), takes device `id`: only if no VEILOS
/// driver has it. Woken to D0 first, as `bind_one` does.
pub fn claim(id: usize, driver: &'static str) -> bool {
    let mut devices = DEVICES.lock();
    let Some(d) = devices.get_mut(id) else { return false };
    if !matches!(d.state, DeviceState::Unbound | DeviceState::Failed(_)) || (d.driver.is_some() && d.state != DeviceState::Unbound && d.driver != Some(driver)) {
        return false;
    }
    if d.pci.power_state().is_some_and(|s| s != crate::hal::pci::PowerState::D0) {
        d.pci.set_power_state(crate::hal::pci::PowerState::D0);
    }
    d.driver = Some(driver);
    d.state = DeviceState::Bound;
    crate::serial_println!("[HAL] {} {:?} -> {}", d.location(), d.class, driver);
    true
}

/// Display adapters a Windows display driver took from VEILOS's own display
/// driver: device id and that driver's name, for when it's given back.
static TAKEN: Mutex<Vec<(usize, &'static str)>> = Mutex::new(Vec::new());

/// A Windows display driver (nt/dxgk) takes display adapter `id` even if
/// VEILOS's own display driver runs it: the desktop's head on it is handed
/// over when the driver takes the POST display.
pub fn claim_display(id: usize, driver: &'static str) -> bool {
    let mut devices = DEVICES.lock();
    let Some(d) = devices.get_mut(id) else { return false };
    if d.class != DeviceClass::Display || d.state != DeviceState::Bound {
        return false;
    }
    let Some(native) = d.driver.filter(|n| DRIVERS.iter().any(|drv| drv.name == *n)) else { return false };
    TAKEN.lock().push((id, native));
    d.driver = Some(driver);
    crate::serial_println!("[HAL] {} {:?}: {} -> {} (Windows display driver)", d.location(), d.class, native, driver);
    true
}

/// The Windows driver let device `id` go (or failed to start it: `why`).
pub fn release(id: usize, why: Option<String>) {
    let native = {
        let mut t = TAKEN.lock();
        let at = t.iter().position(|x| x.0 == id);
        at.map(|i| t.remove(i).1)
    };
    let mut devices = DEVICES.lock();
    if let (Some(n), Some(d)) = (native, devices.get_mut(id)) {
        // Back to VEILOS's own display driver, which never let it go.
        d.driver = Some(n);
        d.state = DeviceState::Bound;
        return;
    }
    if let Some(d) = devices.get_mut(id) {
        if d.state == DeviceState::Removed {
            return;
        }
        d.state = match why {
            Some(w) => DeviceState::Failed(w),
            None => DeviceState::Unbound,
        };
        if d.state == DeviceState::Unbound {
            d.driver = None;
        }
    }
}

/// A snapshot of every device.
pub fn devices() -> Vec<Device> {
    DEVICES.lock().clone()
}

/// Devices of `class` that a driver is running.
pub fn bound(class: DeviceClass) -> Vec<Device> {
    DEVICES.lock().iter().filter(|d| d.class == class && d.state == DeviceState::Bound).cloned().collect()
}

/// One line per device, for the terminal's DEVICES command.
pub fn describe() -> Vec<String> {
    devices()
        .iter()
        .map(|d| {
            let state = match &d.state {
                DeviceState::Unbound => String::from("no driver"),
                DeviceState::Bound => format!("{}", d.driver.unwrap_or("?")),
                DeviceState::Failed(why) => format!("{}: {}", d.driver.unwrap_or("?"), why),
                DeviceState::Removed => String::from("removed"),
            };
            let power = match d.pci.power_state() {
                Some(p) if d.state != DeviceState::Removed => format!(" [{:?}]", p),
                _ => String::new(),
            };
            format!(
                "{} {:04x}:{:04x} {:?} - {}{}",
                d.location(), d.pci.vendor_id, d.pci.device_id, d.class, state, power
            )
        })
        .collect()
}

// -----| S3 sleep (sys/sleep.rs) |-----

/// A device's PCI configuration, kept over S3: everything a device loses
/// that firmware doesn't put back (BARs, command, bridge windows, MSI).
pub struct SavedConfig {
    pci: PciDevice,
    header: [u32; 16],
    msi: Option<(u8, [u32; 6])>,
    msix: Option<(u8, u16)>,
    pcie: Option<(u8, u16, u16)>,
}

/// The host and ISA/LPC bridges' chipset registers (config 0x40-0xFF: on
/// Intel the ACPI I/O base and enable, RCBA, interrupt routing). Firmware
/// normally sets them again on wake from S3; QEMU's doesn't, and without
/// them the ACPI power registers vanish.
pub struct ChipsetConfig {
    regs: Vec<(PciDevice, [u32; 48])>,
}

pub fn save_chipset() -> ChipsetConfig {
    let regs = DEVICES
        .lock()
        .iter()
        .filter(|d| d.state != DeviceState::Removed && d.pci.class == 0x06 && d.pci.subclass <= 0x01)
        .map(|d| {
            let a = d.pci.address();
            let mut v = [0u32; 48];
            for (i, x) in v.iter_mut().enumerate() {
                *x = a.read_u32(0x40 + 4 * i as u8);
            }
            (d.pci.clone(), v)
        })
        .collect();
    ChipsetConfig { regs }
}

/// Write back the dwords that changed, in order (the I/O base before its
/// enable bit). Returns how many.
pub fn restore_chipset(c: &ChipsetConfig) -> usize {
    let mut n = 0;
    for (pci, v) in &c.regs {
        let a = pci.address();
        for (i, &x) in v.iter().enumerate() {
            let off = 0x40 + 4 * i as u8;
            if a.read_u32(off) != x {
                a.write_u32(off, x);
                n += 1;
            }
        }
    }
    n
}

fn driver_of(d: &Device) -> Option<&'static Driver> {
    DRIVERS.iter().find(|drv| Some(drv.name) == d.driver)
}

/// Before S3: bound devices' drivers stop them (last bound first), then
/// every device's configuration is read.
pub fn suspend_devices() -> Vec<SavedConfig> {
    let devices: Vec<Device> = DEVICES.lock().clone();
    for d in devices.iter().rev().filter(|d| d.state == DeviceState::Bound) {
        if let Some(f) = driver_of(d).and_then(|drv| drv.suspend) {
            crate::serial_println!("[HAL] suspend {} ({})", d.location(), d.driver.unwrap_or("?"));
            f(&d.pci);
        }
    }
    let saved = devices
        .iter()
        .filter(|d| d.state != DeviceState::Removed)
        .map(|d| {
            let a = d.pci.address();
            let mut header = [0u32; 16];
            for (i, h) in header.iter_mut().enumerate() {
                *h = a.read_u32(i as u8 * 4);
            }
            let msi = d.pci.find_capability(crate::hal::pci::CAP_ID_MSI).map(|o| {
                let mut v = [0u32; 6];
                // The longest MSI capability; a short one may be the last
                // thing in the 256 bytes.
                for (i, x) in v.iter_mut().enumerate() {
                    *x = o.checked_add(4 * i as u8).map_or(0, |at| a.read_u32(at));
                }
                (o, v)
            });
            let msix = d.pci.find_capability(crate::hal::pci::CAP_ID_MSIX).map(|o| (o, a.read_u16(o + 2)));
            let pcie = d.pci.find_capability(crate::hal::pci::CAP_ID_PCIE).map(|o| (o, a.read_u16(o + 8), a.read_u16(o + 0x10)));
            SavedConfig { pci: d.pci.clone(), header, msi, msix, pcie }
        })
        .collect();
    wake::before_sleep();
    saved
}

/// After S3: configurations back (in bus order, so bridges come before
/// what's behind them; the command register last), then each bound
/// driver's `resume`. Lines for the log.
pub fn resume_devices(saved: &[SavedConfig]) -> Vec<String> {
    for c in saved {
        let a = c.pci.address();
        // Behind a bridge that was only just set up, it may take a moment.
        if c.pci.bus != 0 {
            crate::arch::time::spin_until(1_000_000, || a.read_u32(0) == c.header[0]);
        }
        if a.read_u32(0) != c.header[0] {
            crate::serial_println!("[HAL] {:02x}:{:02x}.{}: gone after waking", c.pci.bus, c.pci.device, c.pci.function);
            continue;
        }
        wake::awake(&c.pci);
        let put = |off: u8, v: u32| {
            if a.read_u32(off) != v {
                a.write_u32(off, v);
            }
        };
        a.write_u8(0x0C, c.header[3] as u8);
        a.write_u8(0x0D, (c.header[3] >> 8) as u8);
        if c.pci.header_type & 0x7F == 1 {
            put(0x18, c.header[6]); // bus numbers first: they reach what's behind
            put(0x10, c.header[4]);
            put(0x14, c.header[5]);
            a.write_u16(0x1C, c.header[7] as u16); // I/O window (status above is RW1C)
            for i in 8..=12 {
                put(i * 4, c.header[i as usize]);
            }
            put(0x38, c.header[14]);
            a.write_u8(0x3C, c.header[15] as u8);
            a.write_u16(0x3E, (c.header[15] >> 16) as u16);
        } else {
            for i in 4..=9 {
                put(i * 4, c.header[i as usize]);
            }
            put(0x30, c.header[12]);
            a.write_u8(0x3C, c.header[15] as u8);
        }
        if let Some((o, devctl, lnkctl)) = c.pcie {
            a.write_u16(o + 8, devctl);
            a.write_u16(o + 0x10, lnkctl & !(1 << 5)); // not Retrain Link
        }
        if let Some((o, v)) = c.msi {
            for i in 1..6u8 {
                if let Some(at) = o.checked_add(4 * i) {
                    a.write_u32(at, v[i as usize]);
                }
            }
            a.write_u16(o + 2, (v[0] >> 16) as u16);
        }
        if let Some((o, ctl)) = c.msix {
            a.write_u16(o + 2, ctl);
        }
        a.write_u16(0x04, c.header[1] as u16);
    }
    let devices: Vec<Device> = DEVICES.lock().clone();
    let mut lines = Vec::new();
    for d in devices.iter().filter(|d| d.state == DeviceState::Bound) {
        let name = d.driver.unwrap_or("?");
        crate::sys::sleep::mark_device(d.pci.bus, d.pci.device, d.pci.function);
        let line = match driver_of(d).and_then(|drv| drv.resume) {
            Some(f) => match f(&d.pci) {
                Ok(()) => format!("{} ({}): back", d.location(), name),
                Err(e) => format!("{} ({}): {}", d.location(), name, e),
            },
            None if driver_of(d).is_none() => format!("{} ({}): not VEILOS's own driver, left alone", d.location(), name),
            None => format!("{} ({}): can't be woken yet; unusable until restart", d.location(), name),
        };
        crate::serial_println!("[HAL] resume {}", line);
        lines.push(line);
    }
    lines
}

/// Whether `d`'s driver can set it up again after S3.
pub fn can_resume(d: &Device) -> bool {
    driver_of(d).is_some_and(|drv| drv.resume.is_some())
}
