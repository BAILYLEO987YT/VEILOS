// -----| Devices that wake the PC from S3 |-----
//
// A device's driver says, in its `suspend`, that it was left able to wake
// the PC (`arm`: a network card listening for a magic packet, a USB
// controller with a keyboard or mouse). Then:
//
//   - `before_sleep`, once every configuration has been read: no device may
//     signal but the armed ones, whatever the firmware left on; PME is
//     enabled in those and the bridges above them, and they go to D3hot;
//   - `arm_events`, just before SLP_EN: every general-purpose event is off
//     and cleared but those the firmware names for the armed devices
//     (`_PRW`, read by sys/acpi.rs), and PCI Express's own wake (PM1, bit
//     14) isn't held off;
//     The lid's too, which has no PCI device (`acpi::lid_wake`);
//   - `woke_by`, the first thing after waking: what the chipset says woke
//     the PC, for the log, and the events as they were;
//   - `awake`, before a device's configuration goes back: D0 and PME off.
//
// Not done: `_DSW`/`_PSW`, which some firmware wants called for a device
// that is to wake the PC, and the power resources in a `_PRW`.

use alloc::{format, string::String, vec::Vec};
use core::sync::atomic::{AtomicBool, Ordering};
use spin::Mutex;
use x86_64::instructions::port::Port;

use super::pci::{PciDevice, PowerState, CAP_ID_POWER_MGMT};

const PM_CSR: u8 = 4;
const PME_ENABLE: u16 = 1 << 8;
const PME_STATUS: u16 = 1 << 15;

/// Something known asked for the last wake: a button, the clock or a device.
static ASKED: AtomicBool = AtomicBool::new(true);

/// Did the PC last wake with nothing known asking for it?
pub fn unasked() -> bool {
    !ASKED.load(Ordering::Relaxed)
}

/// A USB keyboard or mouse asked for the last wake.
static INPUT: AtomicBool = AtomicBool::new(false);

pub fn by_input() -> bool {
    INPUT.load(Ordering::Relaxed)
}

/// Which USB input devices wake the PC (SLEEP INPUT).
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Input {
    Off,
    Keyboards,
    All,
}

/// Those that may wake it from the sleep being entered.
pub fn input_wanted() -> Input {
    if TURNING_OFF.load(Ordering::Relaxed) || crate::sys::sleeptest::round().is_some_and(|a| !a.input) {
        return Input::Off;
    }
    crate::net::mesh_config::wake_input()
}

/// What held a wake event on before the last sleep.
static STUCK: Mutex<String> = Mutex::new(String::new());
/// What `woke_by` said last.
static LAST: Mutex<String> = Mutex::new(String::new());

pub fn last() -> String {
    LAST.lock().clone() + &STUCK.lock()
}

static ARMED: Mutex<Vec<PciDevice>> = Mutex::new(Vec::new());
/// The event enables as they were: each register's port, and its byte.
static BEFORE: Mutex<Vec<(u16, u8)>> = Mutex::new(Vec::new());

/// From a driver's `suspend`: this device is to wake the PC.
pub fn arm(dev: &PciDevice) {
    ARMED.lock().push(dev.clone());
}

/// Is a device going to wake the PC from the sleep being entered?
pub fn armed() -> bool {
    !ARMED.lock().is_empty()
}

/// The bridges above a device, nearest first.
fn above(dev: &PciDevice) -> Vec<PciDevice> {
    let all = super::devices();
    let mut out: Vec<PciDevice> = Vec::new();
    let mut bus = dev.bus;
    while bus != 0 && out.len() < 16 {
        let Some(b) = all.iter().find(|d| d.pci.is_bridge() && d.pci.address().read_u8(0x19) == bus) else { break };
        bus = b.pci.bus;
        out.push(b.pci.clone());
    }
    out
}

/// A device's place as ACPI names it: device and function of each step from
/// bus 0 down to it.
fn path(dev: &PciDevice) -> Vec<(u8, u8)> {
    let mut p: Vec<(u8, u8)> = above(dev).iter().rev().map(|b| (b.device, b.function)).collect();
    p.push((dev.device, dev.function));
    p
}

fn pme(dev: &PciDevice, on: bool) -> Option<u16> {
    let cap = dev.find_capability(CAP_ID_POWER_MGMT)?;
    let a = dev.address();
    let csr = a.read_u16(cap + PM_CSR);
    // Writing its status back as 1 clears it.
    a.write_u16(cap + PM_CSR, if on { csr | PME_ENABLE | PME_STATUS } else { (csr & !PME_ENABLE) | PME_STATUS });
    Some(csr)
}

/// Intel PCH root ports: which of a port's signals reach the chipset's
/// events (MPC): bit 31 wake requests, bit 30 hot-plug.
const PCH_MPC: u8 = 0xD8;
/// An Intel CPU's own ports (6th to 9th generation, a graphics card's slot):
/// bit 0 lets a card raise the event itself, bit 2 its wake requests.
const PEG_GPE: u8 = 0xEC;

fn is_pch_port(b: &PciDevice) -> bool {
    b.vendor_id == 0x8086 && b.bus == 0 && matches!(b.device, 0x1B..=0x1D)
}

fn is_peg_port(b: &PciDevice) -> bool {
    b.vendor_id == 0x8086 && b.bus == 0 && b.device == 1 && matches!(b.device_id, 0x1901 | 0x1905 | 0x1909)
}

/// No wake signal from any device but the armed ones and the bridges above
/// them. Nothing here uses PME while the PC is on, so it isn't put back.
fn quiet_others(armed: &[PciDevice]) {
    let at = |d: &PciDevice| (d.bus, d.device, d.function);
    let mut keep: Vec<_> = armed.iter().map(at).collect();
    keep.extend(armed.iter().flat_map(above).map(|b| at(&b)));
    let mut said = Vec::new();
    for d in super::devices().iter().filter(|d| !keep.contains(&at(&d.pci))) {
        let d = &d.pci;
        let mut was = String::new();
        if let Some(cap) = d.find_capability(CAP_ID_POWER_MGMT) {
            let csr = d.address().read_u16(cap + PM_CSR);
            if csr != 0xFFFF && csr & (PME_ENABLE | PME_STATUS) != 0 {
                pme(d, false);
                was += &format!(" PME {:#06x}", csr);
            }
        }
        if d.is_bridge() {
            let port = if is_pch_port(d) { Some((PCH_MPC, 1 << 31 | 1 << 30)) } else if is_peg_port(d) { Some((PEG_GPE, 1 << 2 | 1 << 0)) } else { None };
            if let Some((reg, bits)) = port {
                let v = d.address().read_u32(reg);
                if v & bits != 0 {
                    d.address().write_u32(reg, v & !bits);
                    was += &format!(" events {:#x} of {:#010x}", v & bits, v);
                }
            }
        }
        if !was.is_empty() {
            said.push(format!("{:02x}:{:02x}.{}{}", d.bus, d.device, d.function, was));
        }
    }
    if !said.is_empty() {
        crate::serial_println!("[WAKE] kept from waking the PC: {}", said.join(", "));
    }
}

/// Intel PCH root ports: SMI/SCI Status, whose bit 31 is the port's own "a
/// wake request came" for the chipset's event (100 series: event 0x69).
const PCH_SMSCS: u8 = 0xDC;

/// A root port keeps the last wake request it passed on until told it was
/// seen: in Root Status (PME Status) and, in Intel's chipsets, in SMSCS too
/// (what `_L69` clears in the firmware's own code). While either is on, the
/// event is stuck, and the next sleep ends at once. What was on, for the log.
fn request_seen(bridge: &PciDevice) -> Option<String> {
    let cap = bridge.find_capability(super::pci::CAP_ID_PCIE)?;
    let a = bridge.address();
    if (a.read_u16(cap + 2) >> 4) & 0xF != 4 {
        return None;
    }
    let root = a.read_u32(cap + 0x20) & 1 << 16 != 0;
    if root {
        // Cleared by writing 1; the rest is read-only.
        a.write_u32(cap + 0x20, 1 << 16);
    }
    // The chipset's ports only: a CPU's own have other registers there.
    let pch = is_pch_port(bridge);
    let smscs = pch && a.read_u32(PCH_SMSCS) & 1 << 31 != 0;
    if smscs {
        // Every status there is cleared by writing 1: this one alone. The
        // firmware tries up to 200 times too.
        for _ in 0..200 {
            a.write_u32(PCH_SMSCS, 1 << 31);
            if a.read_u32(PCH_SMSCS) & 1 << 31 == 0 {
                break;
            }
        }
    }
    if !root && !smscs {
        return None;
    }
    let left = a.read_u32(cap + 0x20) & 1 << 16 != 0 || pch && a.read_u32(PCH_SMSCS) & 1 << 31 != 0;
    Some(format!(
        "{:02x}:{:02x}.{}{}{}{}",
        bridge.bus, bridge.device, bridge.function,
        if root { " root status" } else { "" },
        if smscs { " SMSCS" } else { "" },
        if left { " (still on)" } else { "" }
    ))
}

/// The same for every root port: they share the chipset's event.
fn requests_seen() {
    let on: Vec<String> = super::devices().iter().filter(|d| d.pci.is_bridge()).filter_map(|d| request_seen(&d.pci)).collect();
    if !on.is_empty() {
        crate::serial_println!("[WAKE] wake request cleared: {}", on.join(", "));
    }
}

/// Before S3, the configurations saved: the armed devices may signal, and
/// need little power.
pub fn before_sleep() {
    quiet_others(&ARMED.lock());
    for d in ARMED.lock().iter() {
        for b in above(d) {
            pme(&b, true);
        }
        let from_cold = d.find_capability(CAP_ID_POWER_MGMT).map(|c| d.address().read_u16(c + 2) & 1 << 15 != 0);
        pme(d, true);
        d.set_power_state(PowerState::D3hot);
        crate::serial_println!(
            "[WAKE] {:02x}:{:02x}.{} may wake the PC{}",
            d.bus, d.device, d.function,
            match from_cold {
                Some(true) => "",
                Some(false) => " (it says it can't once its main power is off)",
                None => " (it has no power management capability)",
            }
        );
    }
    requests_seen();
}

/// Wait for an armed event to stay cleared: a device sends its request again
/// within 0.1 s if it wasn't seen. False: something holds it on.
fn settle(gpes: &crate::sys::acpi::Gpes, n: u32) -> bool {
    for _ in 0..25 {
        gpes.clear(n);
        if !gpes.is_set(n) {
            return true;
        }
        requests_seen();
        crate::arch::time::delay_ms(10);
    }
    false
}

/// What could hold an event on, for the log and SLEEP TEST.
fn say_ports() -> String {
    let mut out = String::new();
    for d in super::devices().iter().filter(|d| d.pci.is_bridge()) {
        let (d, a) = (&d.pci, d.pci.address());
        let Some(cap) = d.find_capability(super::pci::CAP_ID_PCIE) else { continue };
        let csr = d.find_capability(CAP_ID_POWER_MGMT).map_or(0, |c| a.read_u16(c + PM_CSR));
        let line = format!(
            "port {:02x}:{:02x}.{} ({:04x}:{:04x}): root {:#x}/{:#x}, slot {:#x}, PM {:#x}, d8 {:#x} dc {:#x} ec {:#x}",
            d.bus, d.device, d.function, d.vendor_id, d.device_id,
            a.read_u16(cap + 0x1C), a.read_u32(cap + 0x20), a.read_u32(cap + 0x18), csr,
            a.read_u32(0xD8), a.read_u32(0xDC), a.read_u32(0xEC)
        );
        crate::serial_println!("[WAKE] {}", line);
        out += "\n";
        out += &line;
    }
    out
}

/// Just before SLP_EN, interrupts off: only the events that carry the armed
/// devices' signal stay on. Says which.
pub fn arm_events() -> String {
    STUCK.lock().clear();
    let gpes = crate::sys::acpi::gpes();
    let (on, set) = (gpes.enabled(), gpes.set());
    crate::serial_println!("[WAKE] events on before sleep: {:x?}; set: {:x?}", on, set);
    {
        let mut before = BEFORE.lock();
        before.clear();
        for port in gpes.enable_ports() {
            // SAFETY: the event enable registers the FADT names.
            unsafe {
                let mut p = Port::<u8>::new(port);
                before.push((port, p.read()));
                p.write(0);
            }
        }
    }
    for &n in &set {
        gpes.clear(n);
    }
    let list = ARMED.lock();
    let lid = crate::sys::acpi::lid_wake();
    if list.is_empty() && lid.is_none() {
        crate::sys::power::pcie_wake(false);
        return String::from("only the power button");
    }
    // SLEEP TEST lets only some of it through.
    let allow = crate::sys::sleeptest::round();
    let mut done: Vec<u32> = Vec::new();
    let mut said = Vec::new();
    let events = list.iter().filter(|_| allow.map_or(true, |a| a.event)).map(|d| crate::sys::acpi::wake_events(&path(d)));
    for events in events.chain(lid.map(|n| alloc::vec![n])) {
        for n in events {
            if done.contains(&n) {
                continue;
            }
            done.push(n);
            if !settle(&gpes, n) {
                // It would wake the PC at once.
                said.push(format!("event {:#x} is stuck on: left out", n));
                *STUCK.lock() = format!("\nevent {:#x} was on before sleeping:{}", n, say_ports());
                continue;
            }
            if let Some((mut p, bit)) = gpes.enable_port(n) {
                // SAFETY: an enable register the FADT names.
                unsafe {
                    let v = p.read();
                    p.write(v | bit);
                }
                said.push(format!("event {:#x}", n));
            }
        }
    }
    if let Some(n) = lid.filter(|n| said.contains(&format!("event {:#x}", n))) {
        said.push(format!("the lid (event {:#x})", n));
    }
    let line = !list.is_empty() && allow.map_or(true, |a| a.line);
    if crate::sys::power::pcie_wake(line) && line {
        said.push(String::from("PCI Express wake"));
    }
    if allow.is_some_and(|a| !a.event && !a.line) {
        return String::from("nothing (a test)");
    }
    if said.is_empty() {
        return String::from("the firmware names no wake event for the armed devices");
    }
    said.join(", ")
}

/// First thing after waking (or not sleeping after all): which of the
/// chipset's events are on, and the enables as they were.
pub fn woke_by() -> String {
    let pm1 = crate::sys::power::pm1_status();
    let gpes = crate::sys::acpi::gpes();
    let mut v: Vec<String> = Vec::new();
    // The power button, the sleep button or the clock.
    ASKED.store(pm1 & (1 << 8 | 1 << 9 | 1 << 10) != 0, Ordering::Relaxed);
    INPUT.store(false, Ordering::Relaxed);
    for (bit, name) in [(8, "the power button"), (9, "the sleep button"), (10, "the clock"), (14, "PCI Express")] {
        if pm1 & 1 << bit != 0 {
            v.push(String::from(name));
        }
    }
    // Every event set, enabled here or not: the firmware has its own ideas.
    let (on, set) = (gpes.enabled(), gpes.set());
    for &n in &set {
        v.push(format!("event {:#x}{}", n, if on.contains(&n) { "" } else { " (off)" }));
        gpes.clear(n);
    }
    for (port, old) in BEFORE.lock().drain(..) {
        // SAFETY: an enable register arm_events changed.
        unsafe { Port::<u8>::new(port).write(old) };
    }
    crate::sys::power::pcie_wake(false);
    // Bus 0 only: the bridges aren't set up again yet.
    let asking: Vec<String> = super::devices()
        .iter()
        .filter(|d| d.pci.bus == 0)
        .filter_map(|d| {
            let d = &d.pci;
            let csr = d.address().read_u16(d.find_capability(CAP_ID_POWER_MGMT)? + PM_CSR);
            (csr != 0xFFFF && csr & PME_STATUS != 0).then(|| format!("{:02x}:{:02x}.{}", d.bus, d.device, d.function))
        })
        .collect();
    let said = format!(
        "{} (PM1 status {:#06x}; events on {:x?}{}{})",
        if v.is_empty() { String::from("nothing it names") } else { v.join(", ") },
        pm1, on,
        if asking.is_empty() { "" } else { "; asking: " }, asking.join(" ")
    );
    *LAST.lock() = said.clone();
    said
}

/// The PC is being turned off, not put to sleep.
static TURNING_OFF: AtomicBool = AtomicBool::new(false);

/// May a network card be left able to wake the PC? Not when it's being turned
/// off, nor in the parts of SLEEP TEST without.
pub fn wanted() -> bool {
    !TURNING_OFF.load(Ordering::Relaxed) && crate::sys::sleeptest::round().map_or(true, |a| a.card)
}

/// Stop the devices before the power goes for good, everything saved: a
/// network card left as it was could turn the PC on again. Only its button
/// does then (and what the firmware sets up itself). What to give
/// `still_on` if the power didn't go.
pub fn before_power_off() -> Vec<super::SavedConfig> {
    TURNING_OFF.store(true, Ordering::Relaxed);
    let saved = super::suspend_devices();
    let _ = arm_events();
    saved
}

/// The PC didn't turn off: the devices again.
pub fn still_on(saved: &[super::SavedConfig]) {
    let _ = woke_by();
    TURNING_OFF.store(false, Ordering::Relaxed);
    super::resume_devices(saved);
}

/// Before a device's configuration goes back: it and its bridges in D0,
/// signalling nothing. Says if it was the one that woke the PC.
pub fn awake(dev: &PciDevice) {
    let mut list = ARMED.lock();
    let Some(i) = list.iter().position(|d| (d.bus, d.device, d.function) == (dev.bus, dev.device, dev.function)) else { return };
    list.remove(i);
    let csr = pme(dev, false);
    dev.set_power_state(PowerState::D0);
    if csr.is_some_and(|c| c & PME_STATUS != 0) {
        ASKED.store(true, Ordering::Relaxed);
        // Serial bus, USB.
        INPUT.fetch_or(dev.class == 0x0C && dev.subclass == 0x03, Ordering::Relaxed);
    }
    crate::serial_println!(
        "[WAKE] {:02x}:{:02x}.{} {} (power state register {:#06x})",
        dev.bus, dev.device, dev.function,
        if csr.is_some_and(|c| c & PME_STATUS != 0) { "asked the PC to wake" } else { "made no wake request it still shows" },
        csr.unwrap_or(0)
    );
    for b in above(dev) {
        pme(&b, false);
    }
    requests_seen();
}
