// =====================================================================
// pci.rs — PCI bus enumeration and device registry
// =====================================================================
//
// The bus is scanned exactly once, by `init()`, early in boot. Every device
// found is decoded (BARs sized, capability list walked) and stored in the
// global `DEVICES` registry. Drivers query the registry with `devices()`,
// `find()` or `find_class()` instead of rescanning the bus themselves.
//
// Why only once: sizing a BAR means writing all-ones to it with decode
// disabled. Doing that on a live device (e.g. the scanout framebuffer, or a
// NIC mid-DMA) would glitch or break it, so it must happen before any driver
// has touched the hardware. The one exception is a device hot-plugged later
// (`hotplug.rs`): no driver has touched it either, so `read_function` sizes
// it and `register` adds it.
//
// Access mechanism: legacy port I/O (0xCF8/0xCFC), which only reaches the
// first 256 bytes of config space. PCIe extended config (ECAM via the ACPI
// MCFG table) is not wired up yet, so extended capabilities (AER, SR-IOV,
// resizable BAR, ...) are not visible.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use spin::Mutex;
use x86_64::instructions::port::Port;
use crate::println;

const CONFIG_ADDRESS: u16 = 0xCF8;
const CONFIG_DATA: u16 = 0xCFC;

// -----| config-space register offsets |-----

const REG_VENDOR_ID:   u8 = 0x00;
const REG_COMMAND:     u8 = 0x04;
const REG_STATUS:      u8 = 0x06;
const REG_CLASS:       u8 = 0x08;
const REG_HEADER_TYPE: u8 = 0x0E;
const REG_BAR0:        u8 = 0x10;
const REG_BUS_NUMBERS: u8 = 0x18; // type-1 (bridge) header only
const REG_CAP_PTR:     u8 = 0x34;
const REG_INTERRUPT:   u8 = 0x3C;

/// Command register bits.
pub const CMD_IO_SPACE:      u16 = 1 << 0;
pub const CMD_MEMORY_SPACE:  u16 = 1 << 1;
pub const CMD_BUS_MASTER:    u16 = 1 << 2;
pub const CMD_INTX_DISABLE:  u16 = 1 << 10;

/// Status register bit 4: the device implements a capability list.
const STATUS_CAP_LIST: u16 = 1 << 4;

/// Standard capability IDs.
pub const CAP_ID_POWER_MGMT: u8 = 0x01;
pub const CAP_ID_MSI:        u8 = 0x05;
pub const CAP_ID_VENDOR:     u8 = 0x09;
pub const CAP_ID_PCIE:       u8 = 0x10;
pub const CAP_ID_MSIX:       u8 = 0x11;

// =====================================================================
// -----| Raw config-space access |-----
// =====================================================================

/// A bus/device/function triple.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct PciAddress {
    pub bus: u8,
    pub device: u8,
    pub function: u8,
}

impl PciAddress {
    pub const fn new(bus: u8, device: u8, function: u8) -> Self {
        Self { bus, device, function }
    }

    fn config_address(&self, offset: u8) -> u32 {
        (1 << 31)
            | ((self.bus as u32) << 16)
            | (((self.device & 0x1F) as u32) << 11)
            | (((self.function & 0x07) as u32) << 8)
            | ((offset as u32) & 0xFC)
    }

    pub fn read_u32(&self, offset: u8) -> u32 {
        let address = self.config_address(offset);
        with_config_lock(|| unsafe {
            Port::<u32>::new(CONFIG_ADDRESS).write(address);
            Port::<u32>::new(CONFIG_DATA).read()
        })
    }

    pub fn write_u32(&self, offset: u8, value: u32) {
        let address = self.config_address(offset);
        with_config_lock(|| unsafe {
            Port::<u32>::new(CONFIG_ADDRESS).write(address);
            Port::<u32>::new(CONFIG_DATA).write(value);
        })
    }

    pub fn read_u16(&self, offset: u8) -> u16 {
        (self.read_u32(offset) >> ((offset & 2) * 8)) as u16
    }

    pub fn read_u8(&self, offset: u8) -> u8 {
        (self.read_u32(offset) >> ((offset & 3) * 8)) as u8
    }

    /// 16-bit write via a 16-bit access to the data port, so neighbouring
    /// registers are never rewritten. This matters for COMMAND/STATUS: STATUS
    /// error bits are write-1-to-clear, and a 32-bit read-modify-write of
    /// offset 0x04 would clear any that happen to be set.
    pub fn write_u16(&self, offset: u8, value: u16) {
        let address = self.config_address(offset);
        let port = CONFIG_DATA + (offset & 2) as u16;
        with_config_lock(|| unsafe {
            Port::<u32>::new(CONFIG_ADDRESS).write(address);
            Port::<u16>::new(port).write(value);
        })
    }

    pub fn write_u8(&self, offset: u8, value: u8) {
        let address = self.config_address(offset);
        let port = CONFIG_DATA + (offset & 3) as u16;
        with_config_lock(|| unsafe {
            Port::<u32>::new(CONFIG_ADDRESS).write(address);
            Port::<u8>::new(port).write(value);
        })
    }
}

// The address/data port pair is a two-step protocol, so concurrent accesses
// must be serialised or they interleave and hit the wrong register. Interrupts
// are disabled while the lock is held so an ISR that touches config space
// can never spin on a lock its own CPU already holds.
static CONFIG_LOCK: Mutex<()> = Mutex::new(());

fn with_config_lock<R>(f: impl FnOnce() -> R) -> R {
    x86_64::instructions::interrupts::without_interrupts(|| {
        let _guard = CONFIG_LOCK.lock();
        f()
    })
}

// =====================================================================
// -----| BARs |-----
// =====================================================================

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BarKind {
    /// Not implemented by the device (or the upper half of a 64-bit BAR).
    None,
    /// I/O port space.
    Io,
    /// 32-bit memory space.
    Mem32,
    /// 64-bit memory space; occupies this BAR slot and the next one.
    Mem64,
}

/// A decoded Base Address Register.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Bar {
    pub kind: BarKind,
    /// Physical address (memory BARs) or port number (I/O BARs).
    pub base: u64,
    /// Size in bytes as reported by BAR sizing; 0 if not implemented.
    pub size: u64,
    pub prefetchable: bool,
}

impl Bar {
    pub const EMPTY: Bar = Bar { kind: BarKind::None, base: 0, size: 0, prefetchable: false };

    pub fn is_present(&self) -> bool { self.kind != BarKind::None && self.size != 0 }
    pub fn is_io(&self) -> bool { self.kind == BarKind::Io && self.size != 0 }
    pub fn is_mem(&self) -> bool {
        matches!(self.kind, BarKind::Mem32 | BarKind::Mem64) && self.size != 0
    }

    /// I/O port base, if this is an I/O BAR.
    pub fn io_port(&self) -> Option<u16> {
        if self.is_io() { Some(self.base as u16) } else { None }
    }

    /// Physical memory base, if this is a memory BAR.
    pub fn mem_base(&self) -> Option<u64> {
        if self.is_mem() { Some(self.base) } else { None }
    }
}

/// Read and size every BAR of a device.
///
/// Memory and I/O decode are switched off for the duration, otherwise the
/// all-ones value written during sizing could briefly make the device claim
/// an address range that belongs to someone else. Interrupts stay off for the
/// whole probe: while an ISA/LPC bridge has I/O decode disabled, an ISR that
/// touches the PIC, PIT or PS/2 ports would talk to nothing.
///
/// Host bridges keep decode enabled (as Linux does): on some chipsets turning
/// it off cuts the CPU off from RAM or from config space itself.
fn probe_bars(addr: PciAddress, bar_count: usize, keep_decode: bool) -> [Bar; 6] {
    if bar_count == 0 { return [Bar::EMPTY; 6]; }
    x86_64::instructions::interrupts::without_interrupts(|| {
        probe_bars_inner(addr, bar_count, keep_decode)
    })
}

fn probe_bars_inner(addr: PciAddress, bar_count: usize, keep_decode: bool) -> [Bar; 6] {
    let mut bars = [Bar::EMPTY; 6];

    let command = addr.read_u16(REG_COMMAND);
    if !keep_decode {
        addr.write_u16(REG_COMMAND, command & !(CMD_IO_SPACE | CMD_MEMORY_SPACE));
    }

    let mut i = 0;
    while i < bar_count {
        let offset = REG_BAR0 + (i as u8) * 4;
        let original = addr.read_u32(offset);

        addr.write_u32(offset, 0xFFFF_FFFF);
        let mask = addr.read_u32(offset);
        addr.write_u32(offset, original);

        if mask == 0 || mask == 0xFFFF_FFFF {
            // Unimplemented BAR (reads back all zeros), or no device answered.
            i += 1;
            continue;
        }

        if original & 1 == 1 {
            // I/O BAR: bits 31:2 are the address. Upper 16 bits may read back
            // as zero on devices that only decode 16-bit port addresses.
            let size_mask = (mask & !0x3) | 0xFFFF_0000;
            bars[i] = Bar {
                kind: BarKind::Io,
                base: (original & !0x3) as u64,
                size: (!size_mask).wrapping_add(1) as u64,
                prefetchable: false,
            };
            i += 1;
            continue;
        }

        let prefetchable = original & 0x8 != 0;
        let is_64 = (original >> 1) & 0x3 == 0x2;

        if is_64 && i + 1 < bar_count {
            let hi_offset = offset + 4;
            let original_hi = addr.read_u32(hi_offset);
            addr.write_u32(hi_offset, 0xFFFF_FFFF);
            let mask_hi = addr.read_u32(hi_offset);
            addr.write_u32(hi_offset, original_hi);

            let full_mask = ((mask_hi as u64) << 32) | (mask & !0xF) as u64;
            bars[i] = Bar {
                kind: BarKind::Mem64,
                base: ((original_hi as u64) << 32) | (original & !0xF) as u64,
                size: (!full_mask).wrapping_add(1),
                prefetchable,
            };
            // bars[i + 1] stays EMPTY: it holds the upper half of this BAR.
            i += 2;
        } else {
            bars[i] = Bar {
                kind: BarKind::Mem32,
                base: (original & !0xF) as u64,
                size: (!(mask & !0xF)).wrapping_add(1) as u64,
                prefetchable,
            };
            i += 1;
        }
    }

    if !keep_decode {
        addr.write_u16(REG_COMMAND, command);
    }
    bars
}

// =====================================================================
// -----| Capabilities |-----
// =====================================================================

/// One entry in a device's capability list.
/// PCI power management device states (PMCSR bits 1:0).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PowerState {
    D0 = 0,
    D1 = 1,
    D2 = 2,
    D3hot = 3,
}

impl PowerState {
    fn from_bits(csr: u16) -> Self {
        match csr & PM_CSR_STATE {
            0 => PowerState::D0,
            1 => PowerState::D1,
            2 => PowerState::D2,
            _ => PowerState::D3hot,
        }
    }
}

/// Power management capability: control/status register and its fields.
const PM_CSR: u8 = 0x04;
const PM_CSR_STATE: u16 = 0x3;
const PM_CSR_PME_STATUS: u16 = 1 << 15;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Capability {
    pub id: u8,
    /// Config-space offset of the capability header.
    pub offset: u8,
}

/// Decoded MSI capability.
#[derive(Debug, Clone, Copy)]
pub struct MsiInfo {
    pub offset: u8,
    pub is_64bit: bool,
    pub per_vector_masking: bool,
    /// Number of vectors the device can request (1, 2, 4, ... 32).
    pub max_vectors: u8,
}

/// Decoded MSI-X capability.
#[derive(Debug, Clone, Copy)]
pub struct MsixInfo {
    pub offset: u8,
    pub table_size: u16,
    /// BAR index and byte offset of the vector table.
    pub table_bar: u8,
    pub table_offset: u32,
    /// BAR index and byte offset of the pending-bit array.
    pub pba_bar: u8,
    pub pba_offset: u32,
}

/// How many bytes capability `id` has, given the word after its header (MSI
/// is longer with a 64-bit address, and with per-vector masks).
fn capability_len(id: u8, control: u16) -> usize {
    match id {
        CAP_ID_POWER_MGMT => 8,
        CAP_ID_MSI => 10 + if control & 1 << 7 != 0 { 4 } else { 0 } + if control & 1 << 8 != 0 { 10 } else { 0 },
        CAP_ID_MSIX => 12,
        CAP_ID_PCIE => 20,
        _ => 2,
    }
}

fn walk_capabilities(addr: PciAddress) -> Vec<Capability> {
    let mut caps = Vec::new();
    if addr.read_u16(REG_STATUS) & STATUS_CAP_LIST == 0 {
        return caps;
    }

    let mut ptr = addr.read_u8(REG_CAP_PTR) & 0xFC;
    // 48 entries is the most that fit in 0x40..0xFF; the bound also stops a
    // malformed (looping) list from hanging boot.
    for _ in 0..48 {
        if ptr < 0x40 { break; }
        let first = addr.read_u32(ptr);
        let header = first as u16;
        // One whose registers would run past the 256 bytes there are isn't
        // one: what reads them adds their offsets to this.
        if ptr as usize + capability_len(header as u8, (first >> 16) as u16) > 256 { break; }
        caps.push(Capability { id: header as u8, offset: ptr });
        ptr = ((header >> 8) as u8) & 0xFC;
    }
    caps
}

// =====================================================================
// -----| Device |-----
// =====================================================================

#[derive(Debug, Clone)]
pub struct PciDevice {
    pub bus: u8,
    pub device: u8,
    pub function: u8,
    pub vendor_id: u16,
    pub device_id: u16,
    pub class: u8,
    pub subclass: u8,
    pub prog_if: u8,
    pub revision: u8,
    /// Header layout (bit 7 = multi-function flag stripped): 0 = endpoint,
    /// 1 = PCI-to-PCI bridge, 2 = CardBus bridge.
    pub header_type: u8,
    /// Legacy INTx routing as programmed by firmware (0xFF = none).
    pub interrupt_line: u8,
    /// INTx pin: 0 = none, 1..4 = INTA#..INTD#.
    pub interrupt_pin: u8,
    pub bars: [Bar; 6],
    pub capabilities: Vec<Capability>,
}

impl PciDevice {
    pub fn address(&self) -> PciAddress {
        PciAddress::new(self.bus, self.device, self.function)
    }

    pub fn bar(&self, index: usize) -> Bar {
        self.bars.get(index).copied().unwrap_or(Bar::EMPTY)
    }

    pub fn is_bridge(&self) -> bool { self.header_type == 1 }

    pub fn find_capability(&self, id: u8) -> Option<u8> {
        self.capabilities.iter().find(|c| c.id == id).map(|c| c.offset)
    }

    /// Current power state, if the device has the power management capability.
    pub fn power_state(&self) -> Option<PowerState> {
        let cap = self.find_capability(CAP_ID_POWER_MGMT)?;
        Some(PowerState::from_bits(self.address().read_u16(cap + PM_CSR)))
    }

    /// Move to `state` (D0 or D3hot). False if the device has no power
    /// management capability. Leaving D3hot resets most of a device's state,
    /// so this is for devices no driver is using: D0 before a probe, D3hot
    /// for one nobody drives.
    pub fn set_power_state(&self, state: PowerState) -> bool {
        let Some(cap) = self.find_capability(CAP_ID_POWER_MGMT) else { return false };
        let addr = self.address();
        let csr = addr.read_u16(cap + PM_CSR);
        if PowerState::from_bits(csr) == state {
            return true;
        }
        // PME_Status (bit 15) is write-1-to-clear: write it back as 0.
        addr.write_u16(cap + PM_CSR, (csr & !(PM_CSR_STATE | PM_CSR_PME_STATUS)) | state as u16);
        // Transitions to or from D3hot need 10 ms before the device is
        // accessed again (PCI PM 1.2, 5.6.1).
        crate::arch::time::delay_ms(10);
        true
    }

    pub fn msi(&self) -> Option<MsiInfo> {
        let offset = self.find_capability(CAP_ID_MSI)?;
        let control = self.address().read_u16(offset + 2);
        Some(MsiInfo {
            offset,
            is_64bit: control & (1 << 7) != 0,
            per_vector_masking: control & (1 << 8) != 0,
            max_vectors: 1 << ((control >> 1) & 0x7).min(5),
        })
    }

    pub fn msix(&self) -> Option<MsixInfo> {
        let offset = self.find_capability(CAP_ID_MSIX)?;
        let a = self.address();
        let control = a.read_u16(offset + 2);
        let table = a.read_u32(offset + 4);
        let pba = a.read_u32(offset + 8);
        Some(MsixInfo {
            offset,
            table_size: (control & 0x7FF) + 1,
            table_bar: (table & 0x7) as u8,
            table_offset: table & !0x7,
            pba_bar: (pba & 0x7) as u8,
            pba_offset: pba & !0x7,
        })
    }

    /// Send the device's interrupt as MSI: one vector, `vector`, fixed
    /// delivery to the CPU with (xAPIC) id `apic_id`, edge-triggered. INTx is
    /// turned off. False if the device has no MSI capability.
    pub fn enable_msi(&self, vector: u8, apic_id: u8) -> bool {
        let Some(m) = self.msi() else { return false };
        let a = self.address();
        let o = m.offset;
        a.write_u32(o + 4, 0xFEE0_0000 | (apic_id as u32) << 12);
        if m.is_64bit {
            a.write_u32(o + 8, 0);
            a.write_u16(o + 0xC, vector as u16);
        } else {
            a.write_u16(o + 8, vector as u16);
        }
        // Multiple Message Enable (bits 6:4) = 0: one vector; then MSI Enable.
        let control = a.read_u16(o + 2);
        a.write_u16(o + 2, (control & !(0x7 << 4)) | 1);
        self.set_command_bits(CMD_INTX_DISABLE);
        true
    }

    /// Send the device's interrupt as MSI-X entry 0, as `enable_msi` does;
    /// the other entries stay masked. `table` is where the vector table is
    /// mapped (the BAR `msix().table_bar` plus `table_offset`).
    pub fn enable_msix(&self, table: u64, vector: u8, apic_id: u8) -> bool {
        let Some(m) = self.msix() else { return false };
        let a = self.address();
        let control = a.read_u16(m.offset + 2);
        // Enable with the function masked while the entry is written.
        a.write_u16(m.offset + 2, control | 1 << 15 | 1 << 14);
        unsafe {
            let e = table as *mut u32;
            e.add(0).write_volatile(0xFEE0_0000 | (apic_id as u32) << 12);
            e.add(1).write_volatile(0);
            e.add(2).write_volatile(vector as u32);
            e.add(3).write_volatile(0); // unmasked
        }
        a.write_u16(m.offset + 2, (control | 1 << 15) & !(1 << 14));
        self.set_command_bits(CMD_INTX_DISABLE);
        true
    }

    pub fn command(&self) -> u16 {
        self.address().read_u16(REG_COMMAND)
    }

    /// Set bits in the command register (other bits are preserved).
    pub fn set_command_bits(&self, bits: u16) {
        let a = self.address();
        let cmd = a.read_u16(REG_COMMAND);
        if cmd & bits != bits {
            a.write_u16(REG_COMMAND, cmd | bits);
        }
    }

    /// Clear bits in the command register (other bits are preserved).
    pub fn clear_command_bits(&self, bits: u16) {
        let a = self.address();
        let cmd = a.read_u16(REG_COMMAND);
        if cmd & bits != 0 {
            a.write_u16(REG_COMMAND, cmd & !bits);
        }
    }

    /// Enable whichever address spaces the device's BARs actually use.
    /// Firmware usually does this already, but is not required to.
    pub fn enable_decode(&self) {
        let mut bits = 0;
        if self.bars.iter().any(|b| b.is_mem()) { bits |= CMD_MEMORY_SPACE; }
        if self.bars.iter().any(|b| b.is_io())  { bits |= CMD_IO_SPACE; }
        self.set_command_bits(bits);
    }

    /// Allow the device to master the bus (required for any DMA).
    pub fn enable_bus_master(&self) {
        self.set_command_bits(CMD_BUS_MASTER);
    }

    /// Convenience for DMA-capable drivers: decode + bus mastering.
    pub fn enable_for_driver(&self) {
        self.enable_decode();
        self.enable_bus_master();
    }
}

// =====================================================================
// -----| Enumeration |-----
// =====================================================================

/// Every PCI function found at boot, in discovery order.
static DEVICES: Mutex<Vec<PciDevice>> = Mutex::new(Vec::new());

/// Scan the bus once and populate the registry. Call before any driver
/// initialises (see the module comment for why rescans are not allowed).
pub fn init() {
    let mut found = Vec::new();
    let mut visited = [false; 256];

    let host_header = PciAddress::new(0, 0, 0).read_u8(REG_HEADER_TYPE);
    if host_header & 0x80 == 0 {
        // Single PCI host controller.
        scan_bus(0, &mut found, &mut visited);
    } else {
        // Multiple host controllers: function N of 0:0 is responsible for bus N.
        for function in 0..8 {
            if PciAddress::new(0, 0, function).read_u16(REG_VENDOR_ID) != 0xFFFF {
                scan_bus(function, &mut found, &mut visited);
            }
        }
    }

    for dev in &found {
        log_device(dev);
    }
    println!("[PCI] {} device(s) registered.", found.len());

    *DEVICES.lock() = found;
}

fn scan_bus(bus: u8, out: &mut Vec<PciDevice>, visited: &mut [bool; 256]) {
    // A misconfigured bridge can point back at an earlier bus; without this
    // guard the recursion never terminates.
    if visited[bus as usize] { return; }
    visited[bus as usize] = true;

    for device in 0..32 {
        let addr = PciAddress::new(bus, device, 0);
        if addr.read_u16(REG_VENDOR_ID) == 0xFFFF { continue; }

        scan_function(addr, out, visited);

        if addr.read_u8(REG_HEADER_TYPE) & 0x80 != 0 {
            for function in 1..8 {
                let f = PciAddress::new(bus, device, function);
                if f.read_u16(REG_VENDOR_ID) != 0xFFFF {
                    scan_function(f, out, visited);
                }
            }
        }
    }
}

fn scan_function(addr: PciAddress, out: &mut Vec<PciDevice>, visited: &mut [bool; 256]) {
    let dev = read_function(addr);

    // A PCI-to-PCI bridge hides a whole secondary bus behind it.
    let secondary_bus = if dev.is_bridge() {
        Some((addr.read_u32(REG_BUS_NUMBERS) >> 8) as u8)
    } else {
        None
    };

    out.push(dev);

    if let Some(bus) = secondary_bus {
        if bus != 0 { scan_bus(bus, out, visited); }
    }
}

/// Give memory BAR `index` of a device on bus 0 an address, if the firmware
/// left it without one (some laptops do, for the system to do it). Its
/// address then.
///
/// It's put in a megabyte where another device of bus 0 has its registers:
/// what's behind a bridge has whole megabytes, so this one isn't a bridge's,
/// and the chipset passes it on to bus 0. The page must be nobody's there,
/// `nobody` say that nothing answers when it's read.
pub fn give_address(dev: &PciDevice, index: usize, nobody: impl Fn(u64) -> bool) -> Result<u64, String> {
    let bar = dev.bar(index);
    if dev.bus != 0 || !bar.is_mem() || bar.size > 0x1000 {
        return Err(format!("BAR{} isn't one that can be given an address: {:?}", index, bar));
    }
    if bar.base != 0 {
        return Ok(bar.base);
    }
    let taken: Vec<(u64, u64)> = devices().iter().filter(|d| d.bus == 0)
        .flat_map(|d| d.bars.iter().filter_map(|b| b.mem_base().map(|m| (m, m + b.size))).collect::<Vec<_>>())
        .filter(|b| b.0 != 0).collect();
    let at = free_page(&taken).ok_or("no free page beside the other devices' registers")?;
    if !nobody(at) {
        return Err(format!("something answers at {:#x}", at));
    }
    let a = dev.address();
    let reg = REG_BAR0 + 4 * index as u8;
    dev.clear_command_bits(CMD_MEMORY_SPACE);
    a.write_u32(reg, at as u32);
    if bar.kind == BarKind::Mem64 {
        a.write_u32(reg + 4, 0);
    }
    if a.read_u32(reg) & !0xF != at as u32 {
        return Err(format!("BAR{} doesn't keep its address", index));
    }
    if let Some(d) = DEVICES.lock().iter_mut().find(|d| (d.bus, d.device, d.function) == (dev.bus, dev.device, dev.function)) {
        d.bars[index].base = at;
    }
    println!("[PCI] {:02x}:{:02x}.{} BAR{}: given {:#x}", dev.bus, dev.device, dev.function, index, at);
    Ok(at)
}

/// The first page nobody has after the registers of a device in the same
/// megabyte. Not above 0xE0000000, where the chipset has things of its own.
pub fn free_page(taken: &[(u64, u64)]) -> Option<u64> {
    let mut ends: Vec<u64> = taken.iter().filter(|t| t.1 > t.0 && t.0 >= 0x1000_0000 && t.1 <= 0xE000_0000).map(|t| (t.1 + 0xFFF) & !0xFFF).collect();
    ends.sort_unstable();
    ends.into_iter().find(|&at| {
        // (Its last byte before is in this megabyte.)
        at & 0xF_FFFF != 0 && taken.iter().all(|t| t.1 <= at || t.0 >= at + 0x1000)
    })
}

/// Decode one function: IDs, class, BARs (sized), capabilities. Only for a
/// function no driver is using (see the module comment).
pub fn read_function(addr: PciAddress) -> PciDevice {
    let id = addr.read_u32(REG_VENDOR_ID);
    let class_reg = addr.read_u32(REG_CLASS);
    let header_type = addr.read_u8(REG_HEADER_TYPE) & 0x7F;
    let interrupt = addr.read_u16(REG_INTERRUPT);

    let bar_count = match header_type {
        0 => 6,
        1 => 2,
        _ => 0, // CardBus: not supported
    };

    let class = (class_reg >> 24) as u8;
    let subclass = (class_reg >> 16) as u8;
    let is_host_bridge = class == 0x06 && subclass == 0x00;

    let dev = PciDevice {
        bus: addr.bus,
        device: addr.device,
        function: addr.function,
        vendor_id: id as u16,
        device_id: (id >> 16) as u16,
        class,
        subclass,
        prog_if: (class_reg >> 8) as u8,
        revision: class_reg as u8,
        header_type,
        interrupt_line: interrupt as u8,
        interrupt_pin: (interrupt >> 8) as u8,
        bars: probe_bars(addr, bar_count, is_host_bridge),
        capabilities: walk_capabilities(addr),
    };
    dev
}

/// Add a hot-plugged function to the registry.
pub fn register(dev: PciDevice) {
    log_device(&dev);
    DEVICES.lock().push(dev);
}

/// Drop a function that has been removed from the registry.
pub fn unregister(bus: u8, device: u8, function: u8) {
    DEVICES.lock().retain(|d| (d.bus, d.device, d.function) != (bus, device, function));
}

fn log_device(dev: &PciDevice) {
    println!(
        "PCI | {:02X}:{:02X}.{} | {:04X}:{:04X} | {}",
        dev.bus, dev.device, dev.function, dev.vendor_id, dev.device_id,
        get_class_name(dev.class, dev.subclass)
    );
    for (i, bar) in dev.bars.iter().enumerate() {
        if !bar.is_present() { continue; }
        crate::serial_println!(
            "[PCI]   BAR{} {:?} base={:#X} size={:#X}{}",
            i, bar.kind, bar.base, bar.size,
            if bar.prefetchable { " prefetch" } else { "" }
        );
    }
    if !dev.capabilities.is_empty() {
        crate::serial_println!(
            "[PCI]   caps: {:?}  irq line={} pin={}",
            dev.capabilities.iter().map(|c| c.id).collect::<Vec<_>>(),
            dev.interrupt_line, dev.interrupt_pin
        );
    }
}

// =====================================================================
// -----| Registry queries |-----
// =====================================================================

/// The bridges between bus `bus` and the root, nearest first: each one's
/// secondary..subordinate range (config 0x19, 0x1A) holds the bus below.
pub fn bridges_above(bus: u8) -> Vec<PciDevice> {
    let all = devices();
    let mut out = Vec::new();
    let mut bus = bus;
    while bus != 0 {
        let up = all.iter().filter(|d| d.is_bridge()).find(|d| {
            let n = d.address().read_u32(REG_BUS_NUMBERS);
            let (secondary, subordinate) = ((n >> 8) as u8, (n >> 16) as u8);
            secondary == bus || (secondary < bus && bus <= subordinate && secondary != 0)
        });
        let Some(b) = up else { break };
        bus = b.bus;
        out.push(b.clone());
        if out.len() > 16 {
            break;
        }
    }
    out
}

/// Let a device reach memory and be reached: memory decode and bus
/// mastering on every bridge above it, as Windows' PCI bus driver sets them
/// when it starts a device (a bridge without bus mastering stops the
/// device's DMA on its way up). Each bridge's command register before, for
/// the log: (bridge, old value).
pub fn open_path_to(dev: &PciDevice) -> Vec<(PciDevice, u16)> {
    let mut changed = Vec::new();
    for b in bridges_above(dev.bus) {
        let old = b.command();
        if old & (CMD_MEMORY_SPACE | CMD_BUS_MASTER) != (CMD_MEMORY_SPACE | CMD_BUS_MASTER) {
            b.set_command_bits(CMD_MEMORY_SPACE | CMD_BUS_MASTER);
        }
        changed.push((b, old));
    }
    changed
}

/// Snapshot of every registered device.
pub fn devices() -> Vec<PciDevice> {
    DEVICES.lock().clone()
}

pub fn device_count() -> usize {
    DEVICES.lock().len()
}

/// All devices matching a predicate.
pub fn find(pred: impl Fn(&PciDevice) -> bool) -> Vec<PciDevice> {
    DEVICES.lock().iter().filter(|d| pred(d)).cloned().collect()
}

/// A PCI Express link, as the device at one of its ends has it.
pub struct Link {
    pub location: String,
    pub name: &'static str,
    /// Something is at the other end.
    pub up: bool,
    /// It may go to L1 by itself when nothing goes over it (ASPM), and
    /// whether the device can.
    pub rests: bool,
    /// The device is off (D3hot), so its link rests whatever that says.
    pub off: bool,
    pub could: bool,
}

/// Every PCI Express link's settings. Reads only.
pub fn links() -> Vec<Link> {
    const CAP_ID_EXPRESS: u8 = 0x10;
    find(|_| true).into_iter().filter_map(|d| {
        let cap = d.find_capability(CAP_ID_EXPRESS)?;
        let a = d.address();
        // An integrated endpoint or event collector has no link.
        if matches!(a.read_u16(cap + 2) >> 4 & 0xF, 9 | 10) {
            return None;
        }
        let can = a.read_u32(cap + 0x0C);
        let (control, status) = (a.read_u16(cap + 0x10), a.read_u16(cap + 0x12));
        if can == u32::MAX || can == 0 {
            return None;
        }
        Some(Link {
            location: format!("{:02x}:{:02x}.{}", d.bus, d.device, d.function),
            name: match d.class {
                0x01 => "storage",
                0x02 => "network",
                0x03 => "graphics",
                0x04 => "sound",
                0x06 => "PCI Express port",
                0x0C => "USB or the like",
                _ => "device",
            },
            up: status >> 4 & 0x3F != 0,
            rests: control & 2 != 0,
            off: d.power_state() == Some(PowerState::D3hot),
            could: can >> 10 & 2 != 0,
        })
    }).collect()
}

/// All devices of a class, optionally narrowed to one subclass.
pub fn find_class(class: u8, subclass: Option<u8>) -> Vec<PciDevice> {
    find(|d| d.class == class && subclass.map_or(true, |s| d.subclass == s))
}

/// Re-read the vendor/device ID of every registered device and count how
/// many no longer answer with the same identity. Safe to call at runtime:
/// unlike a rescan it never touches BARs or the command register.
pub fn verify_present() -> (usize, usize) {
    let devs = DEVICES.lock();
    let missing = devs.iter()
        .filter(|d| {
            let id = d.address().read_u32(REG_VENDOR_ID);
            id as u16 != d.vendor_id || (id >> 16) as u16 != d.device_id
        })
        .count();
    (devs.len(), missing)
}

/// Translates raw numeric hardware classifications into human-readable strings.
pub fn get_class_name(class: u8, subclass: u8) -> &'static str {
    match class {
        0x01 => match subclass {
            0x01 => "IDE Storage Controller",
            0x06 => "SATA Storage Controller",
            0x08 => "NVMe Storage Controller",
            _ => "Mass Storage Controller",
        },
        0x02 => match subclass {
            0x00 => "Ethernet Controller",
            0x80 => "Network Controller",
            _ => "Network Device",
        },
        0x03 => "Display Controller (VGA/GPU)",
        0x04 => "Multimedia Audio Controller",
        0x06 => match subclass {
            0x00 => "Host Bridge",
            0x01 => "ISA Bridge",
            0x04 => "PCI-to-PCI Bridge",
            _ => "Bridge Device",
        },
        0x0C => match subclass {
            0x03 => "USB Controller",
            _ => "Serial Bus Controller",
        },
        _ => "Unknown Hardware Device",
    }
}
