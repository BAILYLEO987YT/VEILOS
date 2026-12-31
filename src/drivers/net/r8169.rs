// =============================================================================
// VEILOS: Realtek RTL8111/8168 gigabit Ethernet (and RTL8169, RTL8101/8136)
// =============================================================================
//
// The NIC on most consumer motherboards that don't have Intel's. Registers
// through the MMIO BAR (BAR2 on PCIe parts, BAR1 on the PCI RTL8169), 512
// receive and 256 transmit descriptors of 2 KiB buffers in one DMA block
// below 4 GiB, polled (interrupts masked), as e1000.rs.
//
// Start-up follows what every RTL8168 revision accepts: reset, unlock the
// config registers, receive/transmit sizes, descriptor rings, enable RX/TX,
// receive and transmit configuration, lock. From the RTL8168G on (XID 0x4C0
// and later, Linux's MAC version 40+) three things differ, and the first
// real test (an RTL8168G, XID 0x4C0) had no link without them:
//   * the PHY's registers are reached through the OCP window (GPHY_OCP,
//     0xB8; standard MII register r at 0xA400 + 2r), not PHYAR;
//   * the PHY's PLL must be powered up (PMCH, 0x6F, bits 7:6), as Linux's
//     rtl_pll_power_up does;
//   * the PHY's link-down power saving (ALDPS) is turned off, as Linux does
//     for these chips, so the PHY keeps looking for a link partner;
//   * the chip's embedded controller may own the port ("out-of-band" mode,
//     which firmware and Windows use for Wake-on-LAN, keeping the PHY in a
//     low-power, slow mode): the driver takes the port back as Linux's
//     rtl_hw_init_8168g does (wait for the FIFOs to drain, RX/TX off,
//     MCU.NOW_IS_OOB cleared, the MAC OCP 0xE8DE handshake), and ungates
//     receive (MISC.RXDV_GATED_EN) once the rings are set up.
// The RTL8106E (XID 0x449, 100 Mb/s, in cheap laptops) is reached like the
// older chips but has the newer ones' power saving, turned off here too: the
// PHY's (ALDPS), the PCIe link's (ASPM, clock request), and Energy Efficient
// Ethernet. The FIFO split and pause thresholds of the 8168G, and the
// receive options of each, are the values Linux gives them.
// Linux also applies per-revision PHY and "EPHY" tweaks and PHY firmware;
// none are here. The PHY is reset to its defaults, every speed advertised,
// and auto-negotiation restarted at every start. The chip revision (XID) and the
// PHY's status are logged and shown by NET STATUS.
//
// Sleep (S3) and Wake-on-LAN: before sleeping, `suspend` stops the chip but
// leaves its PHY powered, listening for a magic packet, on which it raises
// PME (as Linux's __rtl8169_set_wol and rtl_prepare_power_down); `resume`
// starts everything again as at boot, but for waiting for the link.
//
// With no cable in for 75 s the card is turned off (D3hot) until there is one
// (unused.rs, `watch_cables`), as Linux does. Its PCI Express link rests then,
// which it mustn't while the card is on; on two real PCs that saved 1.3 W and
// 0.1 W (`CPU WHY`, 2026-12-31). That it comes back for a cable hasn't been
// tried on a real card.
//
// Under load (found with two real PCs sending each other 8 MiB at once):
//   * a "frames to send" request (TPPOLL) made while the chip finishes the
//     last ones can be lost, so it's made again for as long as frames wait;
//   * the main loop may not look for 10 ms or more, 80 full frames at
//     100 Mb/s, so the receive ring is long; and the chip's events are
//     acknowledged, an overflow above all;
//   * a chip that still stops sending or receiving is started again.
//
// QEMU emulates none of these chips: this is tested on real hardware.

use alloc::{boxed::Box, format, string::String, vec::Vec};
use smoltcp::wire::EthernetAddress;

use crate::drivers::net::unused::{Do, Phase, Watch};
use crate::drivers::net::virtio_net::PacketBuf;

const IDR0: u64 = 0x00; // MAC address, 6 bytes
const TNPDS: u64 = 0x20; // transmit (normal priority) descriptor start, 64-bit
const CHIP_CMD: u64 = 0x37;
const TPPOLL: u64 = 0x38;
const IMR: u64 = 0x3C;
const ISR: u64 = 0x3E;
const TX_CONFIG: u64 = 0x40;
const RX_CONFIG: u64 = 0x44;
const CFG9346: u64 = 0x50;
const PHYAR: u64 = 0x60;
const PHY_STATUS: u64 = 0x6C;
const RX_MAX_SIZE: u64 = 0xDA;
const CPLUS_CMD: u64 = 0xE0;
const RDSAR: u64 = 0xE4; // receive descriptor start, 64-bit
const MAX_TX_PACKET: u64 = 0xEC;
const MAR0: u64 = 0x08; // multicast filter, 8 bytes
const PMCH: u64 = 0x6F; // power management (8168G+: PLL power)
const GPHY_OCP: u64 = 0xB8; // PHY registers through OCP (8168G+)
const OCP_STD_PHY: u32 = 0xA400; // MII register r at OCP_STD_PHY + 2r
const OCP_ALDPS: u32 = 0xA430; // PHY page 0xA43, register 0x10: bit 2 = ALDPS

const MCU: u64 = 0xD3; // 8168G+: embedded controller state
const MCU_NOW_IS_OOB: u8 = 1 << 7;
const MCU_RXTX_EMPTY: u8 = 1 << 5 | 1 << 4;
const MCU_LINK_LIST_RDY: u8 = 1 << 1;
const MISC: u64 = 0xF0;
const MISC_RXDV_GATED_EN: u32 = 1 << 19;
const TXCFG_EMPTY: u32 = 1 << 11;
const ERIDR: u64 = 0x70; // extended registers (8168E-VL+, 8106E): data...
const ERIAR: u64 = 0x74; // ...and address
const CONFIG1: u64 = 0x52; // bit 0: power management (RTL8169)
const CONFIG2: u64 = 0x53; // bit 7: PCIe clock request; bit 5: PME signal
const CONFIG3: u64 = 0x54; // bit 1: ready for PCIe L2/L3; wake on: 4 link up, 5 magic packet
const CONFIG5: u64 = 0x56; // bit 0: ASPM; bit 1: wake; 4-6: on unicast, broadcast, multicast
const DLLPR: u64 = 0xD0; // 8106E: bit 6, a PHY power saving mode
const XID_8106E: u32 = 0x449;
const OCPDR: u64 = 0xB0; // MAC registers through OCP (8168G+)

// MII registers.
const BMCR: u32 = 0;
const BMSR: u32 = 1;
const ANAR: u32 = 4; // what we advertise
const ANLPAR: u32 = 5; // what the other end advertised (0: nobody there)
const GBCR: u32 = 9; // gigabit advertisement
const BMCR_RESET: u16 = 1 << 15;
const BMCR_ANENABLE: u16 = 1 << 12;
const BMCR_PDOWN: u16 = 1 << 11;
const BMCR_ANRESTART: u16 = 1 << 9;

const CMD_RESET: u8 = 1 << 4;
const CMD_RX_ENABLE: u8 = 1 << 3;
const CMD_TX_ENABLE: u8 = 1 << 2;

const DESC_OWN: u32 = 1 << 31;
const DESC_EOR: u32 = 1 << 30; // end of ring
const DESC_FS: u32 = 1 << 29;
const DESC_LS: u32 = 1 << 28;
const RX_RES: u32 = 1 << 21; // receive error summary

const RX_DESC: usize = 512;
const TX_DESC: usize = 256;

/// Events (ISR): no receive descriptor free, the receive FIFO overflowed.
const EV_RX_OVERFLOW: u16 = 1 << 4 | 1 << 6;
/// Frames waiting this long with none going out: the transmitter stopped.
const TX_STALL_MS: u64 = 1_000;
/// Nothing received for this long since an overflow, or for the longer time
/// without one: the receiver stopped (or the network is quiet; starting
/// again then costs a few ms, once until something is received again).
const RX_STALL_MS: u64 = 2_000;
const RX_QUIET_MS: u64 = 20_000;
/// The chip isn't started again more often than this.
const RESTART_GAP_MS: u64 = 5_000;
const BUF: usize = 2048;

const RX_DESCS_AT: usize = 0;
const TX_DESCS_AT: usize = RX_DESC * 16;
const RX_BUFS_AT: usize = TX_DESCS_AT + TX_DESC * 16;
const TX_BUFS_AT: usize = RX_BUFS_AT + RX_DESC * BUF;
const DMA_BYTES: usize = TX_BUFS_AT + TX_DESC * BUF;

/// Realtek NICs (and the D-Link and Linksys ones built on the same chips).
pub const DRIVER: crate::hal::Driver = crate::hal::Driver {
    name: "r8169",
    class: crate::hal::DeviceClass::Network,
    matches: |d| matches!(
        (d.vendor_id, d.device_id),
        (0x10EC, 0x8168) | (0x10EC, 0x8161) | (0x10EC, 0x8169) | (0x10EC, 0x8167) | (0x10EC, 0x8136)
            | (0x1186, 0x4300) | (0x1186, 0x4302) | (0x1737, 0x1032)
    ),
    probe,
    remove: None,
    suspend: Some(|d| {
        with_card(d, Card::turn_on);
        if registers(d).is_some_and(|(_, base)| crate::net::network::suspend_nic(base)) {
            crate::hal::wake::arm(d);
        }
    }),
    resume: Some(|d| {
        link_power_saving_off(d);
        with_card(d, |c| c.watch.turned_on(crate::arch::time::now_ms()));
        crate::net::network::resume_nic(registers(d).map_or(0, |r| r.1))
    }),
};

/// These cards, and when each is off for having no cable (unused.rs).
struct Card {
    dev: crate::hal::pci::PciDevice,
    key: u64,
    watch: Watch,
    /// Its configuration, which it forgets while it's off.
    command: u16,
    bars: [u32; 6],
    /// Looking: its registers can be read again.
    ready: bool,
}

/// Lock order: before NETWORK.
static CARDS: spin::Mutex<Vec<Card>> = spin::Mutex::new(Vec::new());

const PM_CSR: u8 = 4;
const PM_STATE: u16 = 3;
const PM_D3HOT: u16 = 3;
const PM_PME_STATUS: u16 = 1 << 15;
const BUS_MASTER: u16 = 1 << 2;

/// Each second, or more often while one looks for a link.
async fn watch_cables() {
    loop {
        let looking = CARDS.lock().iter().any(|c| c.watch.phase() == Phase::Looking);
        crate::arch::interrupts::SleepFuture::new(if looking { 100 } else { 1_000 }).await;
        let now = crate::arch::time::now_ms();
        let wanted = WANTED.swap(false, core::sync::atomic::Ordering::Relaxed);
        for c in CARDS.lock().iter_mut() {
            if wanted {
                c.watch.wanted();
            }
            c.step(now);
        }
    }
}

/// Someone opened the network panel: a card that is off looks for a cable.
pub fn look_now() {
    WANTED.store(true, core::sync::atomic::Ordering::Relaxed);
}
static WANTED: core::sync::atomic::AtomicBool = core::sync::atomic::AtomicBool::new(false);

/// For CPU WHY: what each card is doing about having no cable.
pub fn about() -> Vec<String> {
    let now = CARDS.lock();
    now.iter().map(|c| {
        let state = c.dev.power_state();
        // SAFETY: the registers `probe` mapped; read only while it's on.
        let cable = || unsafe { ((c.key + PHY_STATUS) as *const u8).read_volatile() } & 0x02 != 0;
        let does = match c.watch.phase() {
            Phase::Off => String::from("off, as it has no cable"),
            Phase::Looking => String::from("on for a moment, to look for a cable"),
            Phase::On if cable() => String::from("on, its cable is in"),
            Phase::On if crate::net::network::nic_unused(c.key) => String::from("on, no cable, off soon"),
            Phase::On => String::from("on, no cable, but counted as in use"),
        };
        format!("Cable card {:02x}:{:02x}.{}: {} (power state {})", c.dev.bus, c.dev.device, c.dev.function, does,
            state.map_or_else(|| String::from("not known"), |s| format!("{:?}", s)))
    }).collect()
}

impl Card {
    fn power(&self) -> Option<(crate::hal::pci::PciAddress, u8)> {
        self.dev.find_capability(crate::hal::pci::CAP_ID_POWER_MGMT).map(|c| (self.dev.address(), c + PM_CSR))
    }

    fn step(&mut self, now: u64) {
        let Some((a, csr)) = self.power() else { return };
        let sign = match self.watch.phase() {
            Phase::On => !crate::net::network::nic_unused(self.key),
            Phase::Off => {
                let v = a.read_u16(csr);
                if v == u16::MAX {
                    return; // it isn't there
                }
                v & PM_PME_STATUS != 0
            }
            Phase::Looking => {
                if !self.ready {
                    // The 10 ms it needs after being turned on have passed.
                    self.restore();
                    self.ready = true;
                    crate::net::network::seek_cable(self.key);
                }
                // SAFETY: the registers `probe` mapped.
                let s = unsafe { ((self.key + PHY_STATUS) as *const u8).read_volatile() };
                s != 0xFF && s & 0x02 != 0
            }
        };
        let first = self.watch.phase() == Phase::On;
        match self.watch.step(now, sign) {
            Do::Nothing => {}
            Do::TurnOff => {
                if !crate::net::network::rest_nic(self.key) {
                    self.watch.turned_on(now);
                    return;
                }
                if first {
                    self.command = a.read_u16(0x04);
                    self.bars = core::array::from_fn(|i| a.read_u32(0x10 + 4 * i as u8));
                    crate::serial_println!("[RTL] {:02x}:{:02x}.{} no cable: off until there is one", a.bus, a.device, a.function);
                }
                self.power_off(a, csr);
            }
            Do::Look => {
                a.write_u16(csr, a.read_u16(csr) & !PM_STATE | PM_PME_STATUS);
                self.ready = false;
            }
            Do::Use => {
                crate::serial_println!("[RTL] {:02x}:{:02x}.{} a cable{}: on again", a.bus, a.device, a.function,
                    if self.watch.said() { ", the card says" } else { ", found by looking" });
                a.write_u16(0x04, self.command);
                if let Err(e) = crate::net::network::resume_nic(self.key) {
                    // Off again, or it would stay as it is: it counts as
                    // asleep, not as without a cable.
                    crate::serial_println!("[RTL] {}: tried again in a minute", e);
                    self.power_off(a, csr);
                    self.watch.failed(now);
                }
            }
        }
    }

    fn power_off(&self, a: crate::hal::pci::PciAddress, csr: u8) {
        a.write_u16(0x04, self.command & !BUS_MASTER);
        // (Clears what it said about a link before.)
        a.write_u16(csr, a.read_u16(csr) & !PM_STATE | PM_D3HOT | PM_PME_STATUS);
    }

    fn restore(&self) {
        let a = self.dev.address();
        for (i, &v) in self.bars.iter().enumerate() {
            let at = 0x10 + 4 * i as u8;
            if a.read_u32(at) != v {
                a.write_u32(at, v);
            }
        }
        a.write_u16(0x04, self.command & !BUS_MASTER);
        link_power_saving_off(&self.dev);
    }

    /// Before S3 or turning the PC off: on again, for what is done then.
    fn turn_on(&mut self) {
        if self.watch.phase() != Phase::On {
            self.dev.set_power_state(crate::hal::pci::PowerState::D0);
            crate::arch::time::delay_ms(10);
            self.restore();
            self.dev.address().write_u16(0x04, self.command);
            if let Err(e) = crate::net::network::resume_nic(self.key) {
                crate::serial_println!("[RTL] {}", e);
            }
        }
        self.watch.turned_on(crate::arch::time::now_ms());
    }
}

/// `f` with the card `d` is, if it's one of these.
fn with_card(d: &crate::hal::pci::PciDevice, f: impl FnOnce(&mut Card)) {
    let mut cards = CARDS.lock();
    if let Some(c) = cards.iter_mut().find(|c| (c.dev.bus, c.dev.device, c.dev.function) == (d.bus, d.device, d.function)) {
        f(c);
    }
}

/// The register block: the memory BAR (BAR2 on PCIe chips, BAR1 on the PCI
/// RTL8169); BAR0 is the same registers in I/O space.
fn registers(dev: &crate::hal::pci::PciDevice) -> Option<(usize, u64)> {
    [2usize, 1].iter().find_map(|&i| dev.bar(i).mem_base().filter(|&b| b != 0).map(|b| (i, b)))
}

/// No PCIe link power saving (ASPM L0s/L1, clock request): these chips are
/// known to stall with it. (PCI Express capability, Link Control.)
fn link_power_saving_off(dev: &crate::hal::pci::PciDevice) {
    if let Some(cap) = dev.find_capability(0x10) {
        let a = dev.address();
        let link = a.read_u16(cap + 0x10);
        if link & 0x103 != 0 {
            a.write_u16(cap + 0x10, link & !0x103);
            crate::serial_println!("[RTL] PCIe link power saving off (Link Control was {:#06x})", link);
        }
    }
}

fn probe(dev: &crate::hal::pci::PciDevice) -> Result<(), String> {
    let (bar, base) = registers(dev).ok_or("no memory BAR")?;
    dev.enable_for_driver();
    link_power_saving_off(dev);
    map_mmio(base, (dev.bar(bar).size as u64).max(0x1000));
    crate::serial_println!("[RTL] {:02x}:{:02x}.{} {:04x}:{:04x} registers at {:#x} (BAR{})",
        dev.bus, dev.device, dev.function, dev.vendor_id, dev.device_id, base, bar);
    let nic = Rtl::new(base)?;
    crate::net::network::attach_nic(Box::new(nic));
    let mut cards = CARDS.lock();
    if cards.is_empty() {
        crate::task::PENDING_SPAWNS.lock().push(crate::task::Task::new(watch_cables()));
    }
    cards.push(Card { dev: dev.clone(), key: base, watch: Watch::new(crate::arch::time::now_ms()), command: 0, bars: [0; 6], ready: false });
    Ok(())
}

fn map_mmio(phys: u64, size: u64) {
    use x86_64::structures::paging::{Mapper, Page, PageTableFlags, PhysFrame, Size4KiB};
    let mut mapper = unsafe { crate::mm::memory::get_mapper() };
    let mut frames = crate::mm::memory::GlobalFrameAllocator;
    let flags = PageTableFlags::PRESENT | PageTableFlags::WRITABLE | PageTableFlags::NO_CACHE;
    for off in (0..size).step_by(4096) {
        let page = Page::<Size4KiB>::containing_address(x86_64::VirtAddr::new(phys + off));
        let frame = PhysFrame::<Size4KiB>::containing_address(x86_64::PhysAddr::new(phys + off));
        if let Ok(f) = unsafe { mapper.map_to(page, frame, flags, &mut frames) } {
            f.flush();
        }
    }
}

pub struct Rtl {
    base: u64,
    mac: EthernetAddress,
    /// Chip revision: TxConfig bits 31:20, masked as Linux's XID.
    xid: u32,
    dma_phys: u64,
    dma: *mut u8,
    rx_next: usize,
    tx_next: usize,
    rx_count: u64,
    tx_count: u64,
    rx_errors: u64,
    link_was_up: bool,
    said_rx: bool,
    /// TxConfig as it was found.
    txc: u32,
    /// The oldest frame not known to be sent, and when one last was (or the
    /// ring was last empty).
    tx_done: usize,
    tx_moved: u64,
    /// The ring was full and didn't move: drop frames without waiting.
    tx_jammed: bool,
    tx_dropped: u64,
    /// The receiver overflowed since the chip was started. Frames already
    /// in the chip may still come after it stopped, so a frame doesn't
    /// clear this.
    overflowed: bool,
    /// Something was received since the chip was started, and when last.
    heard: bool,
    last_rx: u64,
    overflows: u64,
    restarts: u64,
    restarted: u64,
}

// MMIO and DMA memory owned by this NIC, used under the network lock.
unsafe impl Send for Rtl {}

/// Chips whose magic-packet switch is ERI 0xDC bit 16 (Linux's
/// rtl_is_8168evl_up), not Config3 bit 5: the 8168E-VL, 8168F, 8402 and
/// everything from the 8168G on.
fn magic_in_eri(xid: u32) -> bool {
    is_8168g_or_later(xid) || matches!(xid & 0x7C8, 0x2C8 | 0x480 | 0x488 | 0x440)
}

/// RTL8168G and later (Linux's MAC version 40 on): PHY through OCP, PLL
/// power in PMCH. The older chips' XIDs are all below 0x4C0.
fn is_8168g_or_later(xid: u32) -> bool {
    xid & 0x7CF >= 0x4C0
}

impl Rtl {
    fn r8(&self, reg: u64) -> u8 {
        unsafe { ((self.base + reg) as *const u8).read_volatile() }
    }
    fn w8(&self, reg: u64, v: u8) {
        unsafe { ((self.base + reg) as *mut u8).write_volatile(v) }
    }
    fn w16(&self, reg: u64, v: u16) {
        unsafe { ((self.base + reg) as *mut u16).write_volatile(v) }
    }
    fn r16(&self, reg: u64) -> u16 {
        unsafe { ((self.base + reg) as *const u16).read_volatile() }
    }
    fn r32(&self, reg: u64) -> u32 {
        unsafe { ((self.base + reg) as *const u32).read_volatile() }
    }
    fn w32(&self, reg: u64, v: u32) {
        unsafe { ((self.base + reg) as *mut u32).write_volatile(v) }
    }
    fn desc(&self, at: usize, i: usize) -> *mut u32 {
        unsafe { self.dma.add(at + i * 16) as *mut u32 }
    }

    fn new(base: u64) -> Result<Self, String> {
        let (dma_phys, dma) = crate::mm::memory::DmaRegion::new(DMA_BYTES).ok_or("no DMA memory")?.leak();
        let mut nic = Self {
            base, mac: EthernetAddress([0; 6]), xid: 0, dma_phys, dma,
            rx_next: 0, tx_next: 0, rx_count: 0, tx_count: 0, rx_errors: 0, link_was_up: false, said_rx: false,
            txc: 0, tx_done: 0, tx_moved: 0, tx_jammed: false, tx_dropped: 0,
            overflowed: false, heard: false, last_rx: 0, overflows: 0, restarts: 0, restarted: 0,
        };
        let txc = nic.r32(TX_CONFIG);
        nic.txc = txc;
        nic.xid = (txc >> 20) & 0xFCF;
        let mac: [u8; 6] = core::array::from_fn(|i| nic.r8(IDR0 + i as u64));
        if mac == [0; 6] || mac == [0xFF; 6] {
            return Err(format!("no MAC address (chip XID {:#x})", nic.xid));
        }
        nic.mac = EthernetAddress(mac);
        nic.bring_up()?;
        // Auto-negotiation takes up to about 3 s at gigabit; allow more.
        let up = crate::arch::time::spin_until(8_000_000, || nic.r8(PHY_STATUS) & 0x02 != 0);
        nic.link_was_up = up;
        let _ = nic.phy_read(BMSR); // link status latches low: read twice
        crate::serial_println!(
            "[RTL] MAC {}, link {} (PHY status {:#04x}, BMSR {:04x?}, ANAR {:04x?}, partner ANLPAR {:04x?})",
            nic.mac, nic.link_text(), nic.r8(PHY_STATUS), nic.phy_read(BMSR), nic.phy_read(ANAR), nic.phy_read(ANLPAR)
        );
        Ok(nic)
    }

    /// The chip and its PHY from whatever state they're in; auto-negotiation
    /// is left running.
    fn bring_up(&mut self) -> Result<(), String> {
        let nic = self;
        let newer = is_8168g_or_later(nic.xid);
        let is_8106e = nic.xid & 0x7CF == XID_8106E;
        if newer {
            // The PHY's PLL on (Linux: rtl_pll_power_up for MAC version 40+).
            nic.w8(PMCH, nic.r8(PMCH) | 0xC0);
            crate::arch::time::delay_ms(10);
            nic.leave_oob();
        }

        nic.start()?;

        // The PHY: who it is (proves the register path works), as it was
        // left (what it advertised), then reset to its defaults with ALDPS
        // off, every speed advertised, powered up, auto-negotiation restarted.
        let id = (nic.phy_read(2), nic.phy_read(3));
        crate::serial_println!(
            "[RTL] chip XID {:#x} ({}), PMCH {:#04x}, MCU {:#04x}, MISC {:#010x}, PHY id {:04x?}/{:04x?}, \
             was: BMCR {:04x?} ANAR {:04x?} GBCR {:04x?}",
            nic.xid, if newer { "8168G or later: PHY via OCP" } else { "PHY via PHYAR" },
            nic.r8(PMCH), nic.r8(MCU), nic.r32(MISC), id.0, id.1,
            nic.phy_read(BMCR), nic.phy_read(ANAR), nic.phy_read(GBCR)
        );
        nic.phy_write(BMCR, BMCR_RESET);
        crate::arch::time::spin_until(500_000, || nic.phy_read(BMCR).is_some_and(|v| v & BMCR_RESET == 0));
        if newer {
            if let Some(v) = nic.ocp_read(OCP_ALDPS) {
                nic.ocp_write(OCP_ALDPS, v & !(1 << 2));
            }
        } else if is_8106e {
            nic.phy_write(0x18, 0x0310); // ALDPS off
            crate::arch::time::delay_ms(100);
        }
        // 10/100 half and full, symmetric and asymmetric pause; 1000 half and full.
        nic.phy_write(ANAR, 0x0DE1);
        // (Not on a 100 Mb/s chip: its BMSR says it has no gigabit register.)
        if nic.phy_read(BMSR).is_some_and(|v| v & 1 << 8 != 0) {
            nic.phy_write(GBCR, 0x0300);
        }
        let bmcr = nic.phy_read(BMCR).unwrap_or(0);
        nic.phy_write(BMCR, (bmcr & !BMCR_PDOWN) | BMCR_ANENABLE | BMCR_ANRESTART);
        Ok(())
    }

    /// What the chip signals (PME): a magic packet, a link, or nothing.
    fn set_wake(&self, magic: bool, link: bool) {
        let on = magic || link;
        self.w8(CFG9346, 0xC0); // unlock the config registers
        let set = |reg: u64, bit: u8, on: bool| self.w8(reg, if on { self.r8(reg) | bit } else { self.r8(reg) & !bit });
        if magic_in_eri(self.xid) {
            let v = self.eri_read(0xDC);
            self.eri_write(0xDC, 0xF, if magic { v | 1 << 16 } else { v & !(1 << 16) });
        } else {
            set(CONFIG3, 1 << 5, magic);
        }
        // Not on ordinary frames.
        set(CONFIG3, 1 << 4, link);
        self.w8(CONFIG5, self.r8(CONFIG5) & !(7 << 4));
        set(CONFIG5, 1 << 1, on);
        let x = self.xid & 0x7C8;
        if is_8168g_or_later(self.xid) || matches!(x, 0x2C8 | 0x440 | 0x448) {
            set(CONFIG2, 1 << 5, on);
        } else if self.xid & 0xFC8 <= 0x180 || self.xid & 0xFC8 == 0x980 {
            set(CONFIG1, 1, on);
        }
        self.w8(CFG9346, 0x00); // lock
    }

    /// Nothing more in, what's inside drained, then stopped by a reset.
    fn stop(&self) {
        self.w16(IMR, 0);
        self.w16(ISR, 0xFFFF);
        if is_8168g_or_later(self.xid) {
            self.w32(MISC, self.r32(MISC) | MISC_RXDV_GATED_EN);
            crate::arch::time::delay_ms(2);
            crate::arch::time::spin_until(4_000, || self.r8(MCU) & MCU_RXTX_EMPTY == MCU_RXTX_EMPTY);
        } else {
            crate::arch::time::delay_ms(1);
        }
        self.w8(CHIP_CMD, CMD_RESET);
        crate::arch::time::spin_until(100_000, || self.r8(CHIP_CMD) & CMD_RESET == 0);
    }

    /// Reset the chip and start it with empty rings. The PHY, and so the
    /// link, is left alone.
    fn start(&mut self) -> Result<(), String> {
        let newer = is_8168g_or_later(self.xid);
        // Interrupts off; reset.
        self.w16(IMR, 0);
        self.w16(ISR, 0xFFFF);
        self.w8(CHIP_CMD, CMD_RESET);
        if !crate::arch::time::spin_until(100_000, || self.r8(CHIP_CMD) & CMD_RESET == 0) {
            return Err(format!("reset didn't finish (chip XID {:#x})", self.xid));
        }

        // Its address, if it lost it with the power.
        if (0..6).any(|i| self.r8(IDR0 + i as u64) != self.mac.0[i]) {
            let m = self.mac.0;
            self.w8(CFG9346, 0xC0);
            self.w32(IDR0 + 4, u16::from_le_bytes([m[4], m[5]]) as u32);
            self.w32(IDR0, u32::from_le_bytes([m[0], m[1], m[2], m[3]]));
            self.w8(CFG9346, 0x00);
        }

        // Whatever was in the rings is gone.
        self.rx_next = 0;
        self.tx_next = 0;
        self.tx_done = 0;
        self.tx_moved = crate::arch::time::now_ms();
        self.tx_jammed = false;
        self.overflowed = false;
        self.heard = false;
        self.last_rx = self.tx_moved;
        // The rings: every receive descriptor the NIC's, with its buffer.
        for i in 0..RX_DESC {
            self.give_rx(i);
        }
        for i in 0..TX_DESC {
            let d = self.desc(TX_DESCS_AT, i);
            unsafe {
                d.write_volatile(if i == TX_DESC - 1 { DESC_EOR } else { 0 });
                d.add(1).write_volatile(0);
                (d.add(2) as *mut u64).write_volatile(0);
            }
        }

        self.w8(CFG9346, 0xC0); // unlock the config registers
        self.w16(CPLUS_CMD, self.r16(CPLUS_CMD) & !(1 << 6)); // no VLAN tag stripping
        self.w16(RX_MAX_SIZE, BUF as u16);
        self.w8(MAX_TX_PACKET, if newer { 0x27 } else { 0x3F });
        let is_8106e = self.xid & 0x7CF == XID_8106E;
        if newer || is_8106e {
            self.w8(CONFIG5, self.r8(CONFIG5) & !1);
            self.w8(CONFIG2, self.r8(CONFIG2) & !(1 << 7));
            self.w8(CONFIG3, self.r8(CONFIG3) & !(1 << 1));
        }
        if newer {
            // FIFO split (fixed, then dynamic), pause thresholds, and the
            // packet filter off and on again.
            self.eri_write(0xC8, 0xF, 0x0008_0002);
            self.eri_write(0xE8, 0xF, 0x0010_0006);
            self.eri_write(0xCC, 0x1, 0x38);
            self.eri_write(0xD0, 0x1, 0x48);
            let filter = self.eri_read(0xDC);
            self.eri_write(0xDC, 0xF, filter & !1);
            self.eri_write(0xDC, 0xF, filter | 1);
            self.eri_write(0x2F8, 0x3, 0x1D8F);
            self.eri_write(0xC0, 0x3, 0);
            self.eri_write(0xB8, 0x3, 0);
        } else if is_8106e {
            // Out of the link's power saving while there's work; no EEE.
            self.w32(MISC, (self.r32(MISC) | 0x0080_2800) & !(1 << 16));
            self.w8(MCU, self.r8(MCU) | 0x0C);
            self.w8(DLLPR, self.r8(DLLPR) & !(1 << 6));
            self.eri_write(0x1D0, 0x3, 0);
            self.eri_write(0x1B0, 0x3, 0);
        }
        let tx = self.dma_phys + TX_DESCS_AT as u64;
        let rx = self.dma_phys + RX_DESCS_AT as u64;
        self.w32(TNPDS, tx as u32);
        self.w32(TNPDS + 4, (tx >> 32) as u32);
        self.w32(RDSAR, rx as u32);
        self.w32(RDSAR + 4, (rx >> 32) as u32);
        self.w8(CHIP_CMD, CMD_RX_ENABLE | CMD_TX_ENABLE);
        // Receive: unlimited DMA burst; broadcast, multicast (every group: the
        // filter all ones) and our own address. The top bits differ by
        // generation: a FIFO threshold before the 8168G, then 128-descriptor
        // interrupts, multiple-descriptor fetch and early-receive off (as
        // Linux's rtl_init_rxcfg). Transmit: standard gap, unlimited burst.
        let accept = 1 << 3 | 1 << 2 | 1 << 1;
        let rxcfg = if newer {
            1 << 15 | 1 << 14 | 1 << 11 | 7 << 8
        } else if is_8106e {
            1 << 15 | 7 << 8
        } else {
            7 << 13 | 7 << 8
        };
        self.w32(RX_CONFIG, rxcfg | accept);
        for i in 0..8 {
            self.w8(MAR0 + i, 0xFF);
        }
        // (Bit 7: the FIFO split managed by the chip, 8168E-VL and later.)
        let auto_fifo = if newer { 1 << 7 } else { 0 };
        self.w32(TX_CONFIG, (self.txc & !0x0300_0700) | 3 << 24 | 7 << 8 | auto_fifo);
        self.w8(CFG9346, 0x00); // lock
        if newer {
            // Frames may reach the rings now (Linux: rtl_disable_rxdvgate).
            self.w32(MISC, self.r32(MISC) & !MISC_RXDV_GATED_EN);
        }
        Ok(())
    }

    /// Start a chip that has stopped sending or receiving again.
    fn restart(&mut self, why: &str) {
        let now = crate::arch::time::now_ms();
        if self.restarts != 0 && now - self.restarted < RESTART_GAP_MS {
            return;
        }
        self.restarted = now;
        self.restarts += 1;
        if self.restarts.is_power_of_two() {
            crate::serial_println!(
                "[RTL] {}: starting the chip again (time {}; events {:#06x}, command {:#04x}, {} overflow(s))",
                why, self.restarts, self.r16(ISR), self.r8(CHIP_CMD), self.overflows
            );
        }
        if is_8168g_or_later(self.xid) {
            // Nothing more in, and the FIFOs drained (Linux: rtl_hw_reset).
            self.w32(MISC, self.r32(MISC) | MISC_RXDV_GATED_EN);
            crate::arch::time::delay_us(2_000);
            crate::arch::time::spin_until(4_000, || self.r8(MCU) & MCU_RXTX_EMPTY == MCU_RXTX_EMPTY);
        }
        if let Err(e) = self.start() {
            crate::serial_println!("[RTL] {}", e);
        }
    }

    /// See which frames have gone out, and ask again for the rest: a request
    /// made while the chip was finishing a frame may have been lost.
    fn push_tx(&mut self) {
        let from = self.tx_done;
        while self.tx_done != self.tx_next
            && unsafe { self.desc(TX_DESCS_AT, self.tx_done).read_volatile() } & DESC_OWN == 0
        {
            self.tx_done = (self.tx_done + 1) % TX_DESC;
        }
        if self.tx_done != from || self.tx_done == self.tx_next {
            self.tx_moved = crate::arch::time::now_ms();
            self.tx_jammed = false;
        }
        if self.tx_done != self.tx_next {
            self.w8(TPPOLL, 0x40);
        }
    }

    fn link_text(&self) -> String {
        let s = self.r8(PHY_STATUS);
        if s & 0x02 == 0 {
            return String::from("down");
        }
        let speed = if s & 0x10 != 0 { 1000 } else if s & 0x08 != 0 { 100 } else { 10 };
        format!("up at {} Mb/s{}", speed, if s & 0x01 != 0 { " full duplex" } else { "" })
    }

    /// Hand receive descriptor `i` back to the NIC, empty.
    fn give_rx(&self, i: usize) {
        let d = self.desc(RX_DESCS_AT, i);
        let eor = if i == RX_DESC - 1 { DESC_EOR } else { 0 };
        unsafe {
            (d.add(2) as *mut u64).write_volatile(self.dma_phys + (RX_BUFS_AT + i * BUF) as u64);
            d.add(1).write_volatile(0);
            core::sync::atomic::fence(core::sync::atomic::Ordering::SeqCst);
            d.write_volatile(DESC_OWN | eor | BUF as u32);
        }
    }

    /// An extended (ERI) register; `bytes` says which of its four to write.
    fn eri_write(&self, reg: u32, bytes: u32, value: u32) {
        self.w32(ERIDR, value);
        self.w32(ERIAR, 1 << 31 | bytes << 12 | reg);
        crate::arch::time::spin_until(10_000, || self.r32(ERIAR) & (1 << 31) == 0);
    }

    fn eri_read(&self, reg: u32) -> u32 {
        self.w32(ERIAR, 0xF << 12 | reg);
        crate::arch::time::spin_until(10_000, || self.r32(ERIAR) & (1 << 31) != 0);
        self.r32(ERIDR)
    }

    /// A MAC register through OCP (8168G and later; Linux's r8168_mac_ocp_*).
    fn mac_ocp_read(&self, reg: u32) -> u16 {
        self.w32(OCPDR, reg << 15);
        self.r32(OCPDR) as u16
    }

    fn mac_ocp_write(&self, reg: u32, value: u16) {
        self.w32(OCPDR, 1 << 31 | reg << 15 | value as u32);
    }

    /// Take the port back from the chip's embedded controller (Linux's
    /// rtl_hw_init_8168g): receive gated off, FIFOs drained, RX/TX off,
    /// out-of-band mode left, and the controller's link-list handshake.
    fn leave_oob(&self) {
        self.w32(MISC, self.r32(MISC) | MISC_RXDV_GATED_EN);
        crate::arch::time::delay_ms(2);
        let tx_empty = crate::arch::time::spin_until(100_000, || self.r32(TX_CONFIG) & TXCFG_EMPTY != 0);
        let rx_empty = crate::arch::time::spin_until(100_000, || self.r8(MCU) & MCU_RXTX_EMPTY == MCU_RXTX_EMPTY);
        self.w8(CHIP_CMD, self.r8(CHIP_CMD) & !0x0C);
        crate::arch::time::delay_ms(1);
        let mcu = self.r8(MCU);
        self.w8(MCU, mcu & !MCU_NOW_IS_OOB);
        let v = self.mac_ocp_read(0xE8DE);
        self.mac_ocp_write(0xE8DE, v & !(1 << 14));
        let ready1 = crate::arch::time::spin_until(100_000, || self.r8(MCU) & MCU_LINK_LIST_RDY != 0);
        let v = self.mac_ocp_read(0xE8DE);
        self.mac_ocp_write(0xE8DE, v | 1 << 15);
        let ready2 = crate::arch::time::spin_until(100_000, || self.r8(MCU) & MCU_LINK_LIST_RDY != 0);
        crate::serial_println!(
            "[RTL] out-of-band: MCU was {:#04x} ({}), FIFOs empty tx {} rx {}, link list ready {}/{}, MCU now {:#04x}, E8DE {:#06x}",
            mcu, if mcu & MCU_NOW_IS_OOB != 0 { "OOB: taking the port back" } else { "not OOB" },
            tx_empty, rx_empty, ready1, ready2, self.r8(MCU), self.mac_ocp_read(0xE8DE)
        );
    }

    /// A PHY register through OCP (8168G and later).
    fn ocp_read(&self, addr: u32) -> Option<u16> {
        self.w32(GPHY_OCP, addr << 15);
        let mut v = 0;
        crate::arch::time::spin_until(10_000, || {
            v = self.r32(GPHY_OCP);
            v & (1 << 31) != 0
        })
        .then_some(v as u16)
    }

    fn ocp_write(&self, addr: u32, value: u16) {
        self.w32(GPHY_OCP, 1 << 31 | addr << 15 | value as u32);
        crate::arch::time::spin_until(10_000, || self.r32(GPHY_OCP) & (1 << 31) == 0);
    }

    /// A standard MII register of the PHY, whichever way this chip reaches it.
    fn phy_read(&self, reg: u32) -> Option<u16> {
        if is_8168g_or_later(self.xid) {
            return self.ocp_read(OCP_STD_PHY + reg * 2);
        }
        self.w32(PHYAR, (reg & 0x1F) << 16);
        let mut v = 0;
        crate::arch::time::spin_until(10_000, || {
            v = self.r32(PHYAR);
            v & (1 << 31) != 0
        })
        .then_some(v as u16)
    }

    fn phy_write(&self, reg: u32, value: u16) {
        if is_8168g_or_later(self.xid) {
            return self.ocp_write(OCP_STD_PHY + reg * 2, value);
        }
        self.w32(PHYAR, 1 << 31 | (reg & 0x1F) << 16 | value as u32);
        crate::arch::time::spin_until(10_000, || self.r32(PHYAR) & (1 << 31) == 0);
    }
}

impl crate::net::network::Nic for Rtl {
    fn mac(&self) -> EthernetAddress {
        self.mac
    }

    fn link_up(&self) -> bool {
        self.r8(PHY_STATUS) & 0x02 != 0
    }

    fn poll_rx(&mut self, out: &mut Vec<PacketBuf>) {
        let up = self.link_up();
        if up != self.link_was_up {
            self.link_was_up = up;
            crate::serial_println!("[RTL] link {}", self.link_text());
        }
        // Acknowledge what the chip reports, before looking: what comes
        // after is reported again. (All ones: it isn't there.)
        let events = self.r16(ISR);
        if events != 0 && events != 0xFFFF {
            self.w16(ISR, events);
        }
        let before = self.rx_count;
        loop {
            let d = self.desc(RX_DESCS_AT, self.rx_next);
            let status = unsafe { d.read_volatile() };
            if status & DESC_OWN != 0 {
                break; // still the NIC's
            }
            // A whole frame in one buffer, no errors. The length counts the CRC.
            let len = (status & 0x3FFF) as usize;
            if status & RX_RES == 0 && status & (DESC_FS | DESC_LS) == DESC_FS | DESC_LS && len > 4 {
                let n = (len - 4).min(crate::drivers::net::virtio_net::MTU);
                let mut pkt = PacketBuf::new();
                unsafe { core::ptr::copy_nonoverlapping(self.dma.add(RX_BUFS_AT + self.rx_next * BUF), pkt.data.as_mut_ptr(), n) };
                pkt.len = n;
                out.push(pkt);
                self.rx_count += 1;
                if !self.said_rx {
                    self.said_rx = true;
                    crate::serial_println!("[RTL] first frame received ({} bytes)", n);
                }
            } else {
                self.rx_errors += 1;
                if self.rx_errors.is_power_of_two() {
                    crate::serial_println!("[RTL] {} bad frame(s) received, the last {:#010x}", self.rx_errors, status);
                }
            }
            self.give_rx(self.rx_next);
            self.rx_next = (self.rx_next + 1) % RX_DESC;
        }
        self.push_tx();

        let now = crate::arch::time::now_ms();
        if events != 0xFFFF && events & EV_RX_OVERFLOW != 0 {
            self.overflows += 1;
            if self.overflows.is_power_of_two() {
                crate::serial_println!("[RTL] {} receive overflow(s), events {:#06x}", self.overflows, events);
            }
            self.overflowed = true;
        }
        if self.rx_count != before {
            self.heard = true;
            self.last_rx = now;
        }
        let quiet = now - self.last_rx;
        if !up {
            // Nothing moves without a link; count from when it's back.
            self.tx_moved = now;
            self.last_rx = now;
        } else if self.tx_done != self.tx_next && now - self.tx_moved > TX_STALL_MS {
            self.restart("nothing is being sent");
        } else if self.overflowed && quiet > RX_STALL_MS {
            self.restart("nothing received since an overflow");
        } else if self.heard && quiet > RX_QUIET_MS {
            self.restart("nothing received for a while");
        }
    }

    fn transmit(&mut self, frame: &[u8]) {
        if frame.is_empty() || frame.len() > BUF {
            return;
        }
        let i = self.tx_next;
        let d = self.desc(TX_DESCS_AT, i);
        // Full (one is kept free, so that full and empty differ): wait
        // briefly, asking again.
        let next = (i + 1) % TX_DESC;
        if next == self.tx_done {
            self.push_tx();
        }
        if next == self.tx_done {
            let waited = !self.tx_jammed && crate::arch::time::spin_until(10_000, || {
                self.push_tx();
                crate::arch::time::delay_us(20);
                next != self.tx_done
            });
            if !waited {
                // Not again for each frame until something goes out.
                self.tx_jammed = true;
                self.tx_dropped += 1;
                if self.tx_dropped.is_power_of_two() {
                    crate::serial_println!("[RTL] transmit ring full; {} frame(s) dropped", self.tx_dropped);
                }
                return;
            }
        }
        // Short frames padded to the Ethernet minimum (the chip doesn't).
        let len = frame.len().max(60);
        let eor = if i == TX_DESC - 1 { DESC_EOR } else { 0 };
        unsafe {
            let buf = self.dma.add(TX_BUFS_AT + i * BUF);
            core::ptr::copy_nonoverlapping(frame.as_ptr(), buf, frame.len());
            core::ptr::write_bytes(buf.add(frame.len()), 0, len - frame.len());
            (d.add(2) as *mut u64).write_volatile(self.dma_phys + (TX_BUFS_AT + i * BUF) as u64);
            d.add(1).write_volatile(0);
            core::sync::atomic::fence(core::sync::atomic::Ordering::SeqCst);
            d.write_volatile(DESC_OWN | eor | DESC_FS | DESC_LS | len as u32);
        }
        self.w8(TPPOLL, 0x40); // normal-priority queue: go
        if self.tx_done == i {
            self.tx_moved = crate::arch::time::now_ms();
        }
        self.tx_next = next;
        self.tx_count += 1;
    }

    fn room(&self) -> bool {
        // (`poll_rx` moves `tx_done` on, by `push_tx`.) One stays free.
        (self.tx_next + 1) % TX_DESC != self.tx_done
    }

    fn counts(&self) -> (u64, u64) {
        (self.rx_count, self.tx_count)
    }

    fn key(&self) -> u64 {
        self.base
    }

    fn kind(&self) -> &'static str {
        "rtl8168"
    }

    fn can_wake(&self) -> bool {
        true
    }

    fn suspend(&mut self, wake: bool) -> bool {
        let newer = is_8168g_or_later(self.xid);
        self.stop();
        self.set_wake(wake, false);
        if wake {
            // The PHY's PLL stays on, and frames reach the wake filter.
            self.w8(PMCH, self.r8(PMCH) | 0xC0);
            // Gigabit takes more power than a sleeping PC may give: 100 Mb/s
            // (the link drops for a second or two).
            if self.r8(PHY_STATUS) & 0x10 != 0 {
                self.phy_write(GBCR, 0);
                self.phy_write(BMCR, BMCR_ANENABLE | BMCR_ANRESTART);
            }
            self.w32(RX_CONFIG, self.r32(RX_CONFIG) | 1 << 3 | 1 << 2 | 1 << 1);
            if newer {
                self.w32(MISC, self.r32(MISC) & !MISC_RXDV_GATED_EN);
            }
        }
        crate::serial_println!(
            "[RTL] stopped for sleep, {} (Config2/3/5 {:#04x}/{:#04x}/{:#04x}, PMCH {:#04x}, link {})",
            if wake { "a magic packet wakes it" } else { "it won't wake the PC" },
            self.r8(CONFIG2), self.r8(CONFIG3), self.r8(CONFIG5), self.r8(PMCH), self.link_text()
        );
        wake
    }

    /// Stopped, but its PHY powered (its PLL stays on) and looking for a
    /// link, on which it signals: as Linux with WAKE_PHY.
    fn rest(&mut self) -> bool {
        self.stop();
        self.set_wake(false, true);
        self.w8(PMCH, self.r8(PMCH) | 0xC0);
        true
    }

    /// Being turned on again may have reset the PHY, or its PLL's setting.
    fn seek_cable(&mut self) {
        if self.link_up() || self.r32(TX_CONFIG) == u32::MAX {
            return;
        }
        let pll = self.r8(PMCH);
        if pll & 0xC0 != 0xC0 {
            self.w8(PMCH, pll | 0xC0);
            crate::arch::time::delay_ms(10);
        }
        let bmcr = self.phy_read(BMCR).unwrap_or(0);
        if pll & 0xC0 != 0xC0 || bmcr & BMCR_PDOWN != 0 || bmcr & BMCR_ANENABLE == 0 {
            crate::serial_println!("[RTL] looking for a cable: its PHY was off (PMCH {:#04x}, BMCR {:#06x})", pll, bmcr);
            self.phy_write(BMCR, bmcr & !BMCR_PDOWN | BMCR_ANENABLE | BMCR_ANRESTART);
        }
    }

    fn resume(&mut self) -> Result<(), String> {
        if self.r32(TX_CONFIG) == u32::MAX {
            return Err(String::from("its registers don't answer after waking"));
        }
        self.set_wake(false, false);
        self.link_was_up = false;
        self.said_rx = false;
        self.bring_up()
    }

    fn detail(&self) -> String {
        format!("chip XID {:#x}, {}, PHY status {:#04x}, BMSR {:04x?}, partner {:04x?}, MCU {:#04x}, rx errors {}, overflows {}, tx dropped {}, restarts {}",
            self.xid, self.link_text(), self.r8(PHY_STATUS), self.phy_read(BMSR), self.phy_read(ANLPAR),
            self.r8(MCU), self.rx_errors, self.overflows, self.tx_dropped, self.restarts)
    }
}
