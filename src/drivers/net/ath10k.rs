// =============================================================================
// VEILOS: Qualcomm Atheros QCA9377 Wi-Fi (ath10k), polled
// =============================================================================
//
// The Wi-Fi card in many Dell laptops (168C:0042), one antenna, 2.4 and 5 GHz.
// As with the Intel 7265 (iwlwifi.rs) the card runs its maker's firmware,
// which does the 802.11 work. The layouts and the start-up order follow
// Linux's ath10k (ISC licence), its PCI transport and "TLV" firmware
// interface:
//
//   * copy engines (CE): eight DMA channels, each with a source or a
//     destination ring of 8-byte descriptors in our memory. CE0/CE1 carry
//     the boot loader's messages and later HTC control, CE3/CE2 commands and
//     events (WMI), CE4/CE1 data path messages (HTT), and CE7 reads and
//     writes the card's own memory.
//   * start: cold and warm reset, tell the card about the copy engines
//     (`init_config`), then through its boot loader (BMI) set the clock,
//     write the board's radio settings, run the OTP program (calibration)
//     and load the firmware.
//   * HTC: the framing on the copy engines. Services are connected to
//     endpoints; the WMI endpoint has transmit credits.
//   * WMI: commands and events, made of tagged structures (TLV).
//
//   * HTT: the data path. Frames to send stay in our memory, described by a
//     short message; received ones land in a ring of buffers and a message
//     says which. The firmware chooses rates, encrypts and puts frames back
//     in order.
//
// Scans are passive: the card only listens, so it needs no knowledge of the
// country's rules. A network is joined with 802.11n or ac where it has them
// (ht.rs), up to 80 MHz wide: the firmware then also gathers frames into
// aggregates and answers the access point's requests to. Should that fail, the
// network is joined the old way (802.11a/g, 54 Mb/s at most).
//
// Interrupts are off at the PCI level; everything is polled. The firmware is
// read from /lib/firmware/ath10k (Qualcomm's licence is beside it). QEMU
// emulates none of this: it is tested on real hardware with DMESG WIFI.

use alloc::{collections::VecDeque, format, string::String, vec, vec::Vec};
use core::sync::atomic::{AtomicBool, Ordering};
use spin::Mutex;

use super::bss::{assoc_request, probe_request, security_for, try_again_after, Access, Bss, OTHER_NAME};
use super::ht;
use super::iwlwifi::mac_text;
use super::pmf::{self, Guard};
use super::sae;
use super::signal::Level;
use super::wifi_saved::Saved;
use super::wpa::{Akm, Handshake};
use crate::arch::time::{delay_ms, delay_us, now_ms};

const FW_PATH: &str = "/lib/firmware/ath10k/QCA9377/hw1.0/firmware-6.bin";
const BOARD_PATH: &str = "/lib/firmware/ath10k/QCA9377/hw1.0/board-2.bin";

// ---- registers (BAR0) -------------------------------------------------------
const RTC_SOC: u32 = 0x0800;
const RTC_WMAC: u32 = 0x1000;
const SOC_CORE: u32 = 0x3A000;
const CE_BASE: u32 = 0x34400; // + 0x400 per engine
const PCIE_LOCAL: u32 = 0x80000;

const RTC_STATE: u32 = PCIE_LOCAL;
const SOC_WAKE: u32 = PCIE_LOCAL + 4;
const SOC_GLOBAL_RESET: u32 = PCIE_LOCAL + 8;
const SOC_RESET_CONTROL: u32 = RTC_SOC;
const SOC_LF_TIMER_CONTROL0: u32 = RTC_SOC + 0x50;
const SOC_CHIP_ID: u32 = RTC_SOC + 0xF0;
const CORE_CTRL: u32 = SOC_CORE;
const PCIE_INTR_ENABLE: u32 = SOC_CORE + 0x08;
const PCIE_INTR_CLR: u32 = SOC_CORE + 0x14;
const FW_INDICATOR: u32 = SOC_CORE + 0x28;

const INTR_ALL: u32 = 0x400 | 0x7F800;
const FW_IND_EVENT_PENDING: u32 = 1;
const FW_IND_INITIALIZED: u32 = 2;

// A copy engine's registers.
const CE_SR_BASE: u32 = 0x00;
const CE_SR_SIZE: u32 = 0x04;
const CE_DR_BASE: u32 = 0x08;
const CE_DR_SIZE: u32 = 0x0C;
const CE_CTRL1: u32 = 0x10;
const CE_HOST_IE: u32 = 0x2C;
const CE_MISC_IE: u32 = 0x34;
const CE_SR_WR: u32 = 0x3C;
const CE_DR_WR: u32 = 0x40;
const CE_SRRI: u32 = 0x44;
const CE_DRRI: u32 = 0x48;
const CE_SRC_WM: u32 = 0x4C;
const CE_DST_WM: u32 = 0x50;

const CE_DIAG: usize = 7;
const BUF: usize = 2048;

/// Our side of each engine: (source entries, largest message, destination entries).
const HOST_CE: [(usize, usize, usize); 8] = [
    (16, 256, 0),   // boot loader and HTC control, to the card
    (0, 2048, 512), // the same and HTT, from the card
    (0, 2048, 128), // WMI events
    (32, 2048, 0),  // WMI commands
    (256, 256, 0),  // HTT, to the card
    (0, 0, 0),
    (0, 0, 0),      // the card's own
    (2, 2048, 2),   // reads and writes of the card's memory
];

const PIPE_IN: u32 = 1; // from the card
const PIPE_OUT: u32 = 2;
const PIPE_INOUT: u32 = 3;

/// The card's side: (direction, entries, largest message).
const TARGET_CE: [(u32, u32, u32); 7] = [
    (PIPE_OUT, 32, 256),
    (PIPE_IN, 32, 2048),
    (PIPE_IN, 64, 2048),
    (PIPE_OUT, 32, 2048),
    (PIPE_OUT, 256, 256),
    (PIPE_OUT, 32, 2048),
    (PIPE_INOUT, 32, 4096),
];

const SVC_CTRL: u16 = 0x0001;
const SVC_WMI: u16 = 0x0100;
const SVC_HTT: u16 = 0x0300;

/// Which engine carries each service: (service, direction, engine).
const SERVICE_MAP: [(u32, u32, u32); 17] = [
    (0x104, PIPE_OUT, 3), (0x104, PIPE_IN, 2),
    (0x102, PIPE_OUT, 3), (0x102, PIPE_IN, 2),
    (0x101, PIPE_OUT, 3), (0x101, PIPE_IN, 2),
    (0x103, PIPE_OUT, 3), (0x103, PIPE_IN, 2),
    (SVC_WMI as u32, PIPE_OUT, 3), (SVC_WMI as u32, PIPE_IN, 2),
    (SVC_CTRL as u32, PIPE_OUT, 0), (SVC_CTRL as u32, PIPE_IN, 1),
    (0xFE00, PIPE_OUT, 0), (0xFE00, PIPE_IN, 1),
    (SVC_HTT as u32, PIPE_OUT, 4), (SVC_HTT as u32, PIPE_IN, 1),
    (0, 0, 0),
];

// ---- the card's "host interest" area ----------------------------------------
const HI: u32 = 0x0040_0800;
const HI_APP_HOST_INTEREST: u32 = HI;
const HI_FAILURE_STATE: u32 = HI + 0x04;
const HI_OPTION_FLAG: u32 = HI + 0x10;
const HI_SERIAL_ENABLE: u32 = HI + 0x14;
const HI_BE: u32 = HI + 0x44;
const HI_BOARD_DATA: u32 = HI + 0x54;
const HI_BOARD_DATA_INITIALIZED: u32 = HI + 0x58;
const HI_UART_PWR_MGMT_EXT: u32 = HI + 0xBC;
const HI_OPTION_FLAG2: u32 = HI + 0xCC;
const HI_INTERCONNECT_STATE: u32 = HI + 0xF8;
const HI_EARLY_ALLOC: u32 = HI + 0x100;
const HI_FW_SWAP: u32 = HI + 0x104;

// ---- boot loader messages (BMI) ---------------------------------------------
const BMI_DONE: u32 = 1;
const BMI_READ_MEMORY: u32 = 2;
const BMI_WRITE_MEMORY: u32 = 3;
const BMI_EXECUTE: u32 = 4;
const BMI_READ_SOC: u32 = 6;
const BMI_WRITE_SOC: u32 = 7;
const BMI_GET_TARGET_INFO: u32 = 8;
const BMI_LZ_START: u32 = 13;
const BMI_LZ_DATA: u32 = 14;
const BMI_MAX: usize = 256;
/// Where the OTP program and the firmware are loaded.
const PATCH_LOAD_ADDR: u32 = 0x1234;

// ---- WMI --------------------------------------------------------------------
const fn grp(g: u32) -> u32 {
    g << 12 | 1
}
const CMD_INIT: u32 = 1;
const CMD_START_SCAN: u32 = grp(3);
const CMD_SCAN_CHAN_LIST: u32 = grp(3) + 2;
const CMD_PDEV_SET_PARAM: u32 = grp(4) + 2;
const CMD_VDEV_CREATE: u32 = grp(5);
const CMD_VDEV_DELETE: u32 = grp(5) + 1;
const CMD_VDEV_START: u32 = grp(5) + 2;
const CMD_VDEV_UP: u32 = grp(5) + 4;
const CMD_VDEV_STOP: u32 = grp(5) + 5;
const CMD_VDEV_DOWN: u32 = grp(5) + 6;
const CMD_VDEV_SET_PARAM: u32 = grp(5) + 7;
const CMD_VDEV_INSTALL_KEY: u32 = grp(5) + 8;
const CMD_VDEV_SET_WMM: u32 = grp(5) + 12;
const CMD_PEER_CREATE: u32 = grp(6);
const CMD_PEER_DELETE: u32 = grp(6) + 1;
const CMD_PEER_SET_PARAM: u32 = grp(6) + 3;
const CMD_PEER_ASSOC: u32 = grp(6) + 4;
const CMD_MGMT_TX_SEND: u32 = grp(7) + 7;
const CMD_STA_POWERSAVE: u32 = grp(9);

const EV_SERVICE_READY: u32 = 1;
const EV_READY: u32 = 2;
const EV_SERVICE_AVAILABLE: u32 = 3;
const EV_SCAN: u32 = grp(3);
const EV_CHAN_INFO: u32 = grp(4) + 1;
const EV_VDEV_STARTED: u32 = grp(5);
const EV_VDEV_STOPPED: u32 = grp(5) + 1;
const EV_KEY_INSTALLED: u32 = grp(5) + 2;
const EV_KICKOUT: u32 = grp(6);
const EV_MGMT_RX: u32 = grp(7);
const EV_ROAM: u32 = grp(0xB);

const TAG_ARRAY_U32: u16 = 16;
const TAG_ARRAY_BYTE: u16 = 17;
const TAG_ARRAY_STRUCT: u16 = 18;
const TAG_ARRAY_FIXED: u16 = 19;
const TAG_SERVICE_READY: u16 = 32;
const TAG_REG_CAPS: u16 = 33;
const TAG_READY: u16 = 35;
const TAG_SCAN_EVENT: u16 = 36;
const TAG_MGMT_RX: u16 = 44;
const TAG_INIT: u16 = 74;
const TAG_RESOURCE_CONFIG: u16 = 75;
const TAG_START_SCAN: u16 = 77;
const TAG_SCAN_CHAN_LIST: u16 = 79;
const TAG_CHANNEL: u16 = 80;
const TAG_PDEV_SET_PARAM: u16 = 82;
const TAG_VDEV_CREATE: u16 = 86;
const TAG_VDEV_DELETE: u16 = 87;
const TAG_VDEV_STARTED: u16 = 40;
const TAG_ROAM: u16 = 48;
const TAG_VDEV_START: u16 = 88;
const TAG_VDEV_UP: u16 = 92;
const TAG_VDEV_STOP: u16 = 93;
const TAG_VDEV_DOWN: u16 = 94;
const TAG_VDEV_SET_PARAM: u16 = 95;
const TAG_INSTALL_KEY: u16 = 96;
const TAG_PEER_CREATE: u16 = 97;
const TAG_PEER_DELETE: u16 = 98;
const TAG_PEER_SET_PARAM: u16 = 100;
const TAG_PEER_ASSOC: u16 = 101;
const TAG_VHT_RATES: u16 = 102;
const TAG_STA_POWERSAVE: u16 = 108;
const TAG_VDEV_SET_WMM: u16 = 199;
const TAG_MGMT_TX: u16 = 422;

const VDEV_NSS: u32 = 34;
const VDEV_TX_ENCAP: u32 = 48;
const PEER_AUTHORIZE: u32 = 3;
const CIPHER_CCM: u32 = 4;

const PDEV_TX_CHAIN_MASK: u32 = 1;
const PDEV_RX_CHAIN_MASK: u32 = 2;
/// Narrower frames when part of a wide channel is busy.
const PDEV_DYNAMIC_BW: u32 = 10;

/// How the station and the access point are on a channel (WMI's numbers).
fn phy_mode(plan: Option<&ht::Plan>, mhz: u32) -> u32 {
    match plan {
        None => (mhz < 3000) as u32, // 11a, 11g
        Some(p) if p.vht => match p.width { 80 => 10, 40 => 9, _ => 8 },
        Some(p) if p.width == 40 => 6,
        Some(_) => if mhz < 3000 { 5 } else { 4 },
    }
}

const ABI: [u32; 6] = [1 << 24, 53, 0x5F41_4351, 0x4C4D, 0, 0];
const NUM_VDEVS: u32 = 4;
const NUM_PEERS: u32 = 33;
const SVC_BIT_RX_FULL_REORDER: usize = 65;
const SVC_BIT_MGMT_TX_WMI: usize = 76;
const NOISE_FLOOR: i32 = -95;

const RX_RING: usize = 2048;
const RX_FILL: usize = RX_RING / 2 - 1;
/// What the card writes before a received frame: its descriptor, of which
/// word 1 has the flags and word 59 on the start of the frame as it was sent.
const RX_DESC: usize = 300;
const RX_RAW_HEADER: usize = 59 * 4;
/// The descriptor's word that says (bit 14) if a frame begins here.
const RX_MSDU_END: usize = 14 * 4;
/// Its PPDU start's byte with the signal of all antennas together, in dB over
/// the noise (0x80: not measured).
const RX_RSSI: usize = 21 * 4 + 16;

/// Buffers for frames being sent: data frames, then a few for management.
const TX_DATA: usize = 256;
const TX_MGMT: usize = 32;
/// Where in a buffer the list of the frame's pieces is.
const TX_PIECES: usize = 2016;

pub const DRIVER: crate::hal::Driver = crate::hal::Driver {
    name: "ath10k",
    class: crate::hal::DeviceClass::Network,
    matches: |d| d.vendor_id == 0x168C && d.device_id == 0x0042,
    probe,
    remove: None,
    suspend: Some(suspend),
    resume: Some(resume),
};

pub static WIFI: Mutex<Option<Ath>> = Mutex::new(None);

macro_rules! wlog {
    ($($arg:tt)*) => { crate::serial_println!("[WIFI] {}", format_args!($($arg)*)) };
}

fn probe(dev: &crate::hal::pci::PciDevice) -> Result<(), String> {
    let bar = dev.bar(0);
    let base = bar.mem_base().filter(|&b| b != 0).ok_or("no memory BAR0")?;
    if bar.size < 0x10_0000 {
        return Err(format!("BAR0 is only {:#x} bytes", bar.size));
    }
    dev.enable_for_driver();
    dev.set_command_bits(1 << 10); // no INTx: polled
    let addr = dev.address();
    // The card drops off the bus when the link sleeps during its reset.
    if let Some(cap) = dev.find_capability(0x10) {
        let ctl = addr.read_u16(cap + 0x10);
        LINK_REST.store(ctl & 3, Ordering::Relaxed);
        addr.write_u16(cap + 0x10, ctl & !3);
    }
    super::iwlwifi::map_mmio(base, bar.size);
    let subsystem = (addr.read_u16(0x2C), addr.read_u16(0x2E));
    wlog!("{:02x}:{:02x}.{} QCA9377 {:04x}:{:04x} sub {:04x}:{:04x} at {:#x}",
        dev.bus, dev.device, dev.function, dev.vendor_id, dev.device_id, subsystem.0, subsystem.1, base);
    let mut ath = Ath::new(base, subsystem)?;
    // A failure leaves the card for WIFI UP to try again.
    if let Err(e) = ath.up() {
        wlog!("not up: {}", e);
    }
    *WIFI.lock() = Some(ath);
    super::wifi::found();
    Ok(())
}

/// How the firmware had the card's link rest (Link Control's ASPM bits).
static LINK_REST: core::sync::atomic::AtomicU16 = core::sync::atomic::AtomicU16::new(0);

/// For CPU WHY: let the card's link rest as the firmware had it, or not.
/// Linux does so from when the card's firmware runs; VEILOS hasn't yet.
/// False: no card that runs, or its link wasn't to rest.
pub fn let_link_rest(on: bool) -> bool {
    let rest = LINK_REST.load(Ordering::Relaxed);
    if rest & 2 == 0 || on && !WIFI.lock().as_ref().is_some_and(|a| a.running) {
        return false;
    }
    let Some(d) = crate::hal::devices().into_iter().find(|d| d.driver == Some(DRIVER.name) && d.state == crate::hal::DeviceState::Bound) else { return false };
    let Some(cap) = d.pci.find_capability(0x10) else { return false };
    let addr = d.pci.address();
    let ctl = addr.read_u16(cap + 0x10);
    addr.write_u16(cap + 0x10, ctl & !3 | if on { rest } else { 0 });
    true
}

/// Before S3: leave the network, which wifi.rs remembers, and quiet the card.
/// The firmware may die with the power.
fn suspend(dev: &crate::hal::pci::PciDevice) {
    let mut guard = WIFI.lock();
    let Some(ath) = guard.as_mut() else { return };
    super::wifi::before_sleep(super::wifi::Card::joined(ath));
    if ath.running {
        ath.disconnect("the PC is going to sleep");
        ath.running = false;
        // Its firmware stopped, so it writes to no memory from here on.
        if let Err(e) = ath.reset() {
            wlog!("before sleeping: {}", e);
        }
    }
    dev.clear_command_bits(1 << 2); // no DMA
    ath.link = None;
    ath.state = String::from("asleep");
    LINK_UP.store(false, Ordering::Release);
}

/// After S3: the card reachable as `probe` left it. Loading its firmware and
/// joining the network take seconds: wifi.rs does that (`after_sleep`).
fn resume(dev: &crate::hal::pci::PciDevice) -> Result<(), String> {
    dev.enable_for_driver();
    dev.set_command_bits(1 << 10);
    if let Some(cap) = dev.find_capability(0x10) {
        let addr = dev.address();
        let ctl = addr.read_u16(cap + 0x10);
        addr.write_u16(cap + 0x10, ctl & !3);
    }
    if let Some(ath) = WIFI.lock().as_mut() {
        ath.state = String::from("starting again after sleep");
    }
    Ok(())
}

/// DMA memory below 4 GiB, kept for the driver's life.
#[derive(Clone, Copy)]
struct Dma {
    phys: u32,
    ptr: *mut u8,
}

impl Dma {
    fn new(bytes: usize) -> Result<Self, String> {
        let (phys, ptr) = crate::mm::memory::DmaRegion::new(bytes).ok_or("out of DMA memory")?.leak();
        Ok(Self { phys: phys as u32, ptr })
    }
    fn w32(&self, off: usize, v: u32) {
        unsafe { (self.ptr.add(off) as *mut u32).write_volatile(v) }
    }
    fn r32(&self, off: usize) -> u32 {
        unsafe { (self.ptr.add(off) as *const u32).read_volatile() }
    }
    fn put(&self, off: usize, data: &[u8]) {
        unsafe { core::ptr::copy_nonoverlapping(data.as_ptr(), self.ptr.add(off), data.len()) }
    }
    fn get(&self, off: usize, len: usize) -> Vec<u8> {
        unsafe { core::slice::from_raw_parts(self.ptr.add(off), len) }.to_vec()
    }
}

/// One ring of a copy engine: `n` descriptors and a 2 KiB buffer for each.
/// For a source ring `sw` is the next to be found sent and `write` the next
/// to use; for a destination ring, the next to arrive and the next to give.
struct Ring {
    n: usize,
    desc: Dma,
    bufs: Dma,
    /// The buffer (offset) in each slot.
    slot: Vec<usize>,
    sw: usize,
    write: usize,
}

impl Ring {
    fn new(n: usize) -> Result<Option<Self>, String> {
        if n == 0 {
            return Ok(None);
        }
        Ok(Some(Ring { n, desc: Dma::new(n * 8)?, bufs: Dma::new(n * BUF)?, slot: (0..n).map(|i| i * BUF).collect(), sw: 0, write: 0 }))
    }
    fn clear(&mut self, sw: u32, write: u32) {
        for i in 0..self.n * 2 {
            self.desc.w32(i * 4, 0);
        }
        self.slot = (0..self.n).map(|i| i * BUF).collect();
        self.sw = sw as usize & (self.n - 1);
        self.write = write as usize & (self.n - 1);
    }
    fn next(&self, i: usize) -> usize {
        (i + 1) & (self.n - 1)
    }
    fn full(&self) -> bool {
        self.next(self.write) == self.sw
    }
}

#[derive(Default)]
struct Pipe {
    src: Option<Ring>,
    dst: Option<Ring>,
}

struct Firmware {
    version: String,
    otp: Vec<u8>,
    image: Vec<u8>,
    board: Vec<u8>,
}

/// The network we are on, or joining.
struct Link {
    bss: Bss,
    aid: u16,
    associated: bool,
    /// Data may flow: an open network associated, or the keys installed.
    authorized: bool,
    /// None: open.
    akm: Option<Akm>,
    keys: Handshake,
    /// WPA3's protected management frames, from when the keys are in, and
    /// the number of the next one we send.
    guard: Guard,
    guard_pn: u64,
    /// How it is joined again.
    again: Saved,
    /// 802.11n or ac; None: joined the old way.
    plan: Option<ht::Plan>,
    /// Data sent and received since the keys were in, and when that was.
    sent: u64,
    heard: u64,
    open_ms: u64,
    /// How strong its frames come in.
    signal: Level,
}

impl Link {
    /// Management frames are protected (WPA3, once the keys are in).
    fn guarded(&self) -> bool {
        self.authorized && self.akm == Some(Akm::Sae)
    }
}

pub struct Ath {
    base: u64,
    subsystem: (u16, u16),
    pipes: Vec<Pipe>,
    diag: Dma,
    fw: Option<Firmware>,
    pub running: bool,
    pub state: String,
    chip_id: u32,
    // HTC
    control: VecDeque<Vec<u8>>,
    wmi_ep: u8,
    htt_ep: u8,
    credits: u32,
    credit_size: u32,
    seq: [u8; 16],
    // WMI
    events: VecDeque<(u32, Vec<u8>)>,
    full_reorder: bool,
    chunks: Vec<(u32, Dma, usize)>,
    pub mac: [u8; 6],
    chains: u32,
    /// The firmware's 802.11n and ac abilities (its own bits for the first).
    ht_caps: u32,
    vht_caps: u32,
    /// Networks (BSSID) that only the old way of joining worked with.
    old_only: Vec<[u8; 6]>,
    // HTT
    htt: VecDeque<Vec<u8>>,
    htt_version: (u8, u8),
    rx_ring: Option<(Dma, Dma, Vec<Dma>)>,
    /// Where the next buffer goes in the receive ring.
    rx_next: usize,
    /// The start, as sent, of the frame that the last piece received was in:
    /// several packets can come in one frame, and only the first has it.
    rx_head: Vec<u8>,
    tx_bufs: Vec<Dma>,
    tx_free: Vec<u16>,
    tx_mgmt_next: usize,
    /// Management frames go as commands rather than on the data path.
    mgmt_by_wmi: bool,
    pub scan_results: Vec<Bss>,
    mgmt_frames: u64,
    // The network
    link: Option<Link>,
    /// The firmware has our station on a channel.
    vdev_started: bool,
    /// The firmware has the access point as a peer.
    peer_mapped: bool,
    /// Why the link is to be given up, noted while taking messages in.
    lost: Option<String>,
    mgmt_rx: VecDeque<Vec<u8>>,
    /// Action frames to send, noted while taking messages in.
    answers: VecDeque<Vec<u8>>,
    eapol_rx: VecDeque<Vec<u8>>,
    eth_rx: VecDeque<Vec<u8>>,
    tx_ok: u64,
    tx_failed: u64,
    rx_data: u64,
    rx_dropped: u64,
}

// The pointers are the driver's own DMA memory.
unsafe impl Send for Ath {}

fn le16(b: &[u8], o: usize) -> u16 {
    b.get(o..o + 2).map_or(0, |v| u16::from_le_bytes([v[0], v[1]]))
}
fn le32(b: &[u8], o: usize) -> u32 {
    b.get(o..o + 4).map_or(0, |v| u32::from_le_bytes([v[0], v[1], v[2], v[3]]))
}
fn words(w: &[u32]) -> Vec<u8> {
    w.iter().flat_map(|v| v.to_le_bytes()).collect()
}

/// The (id, data) elements of a firmware or board file, or of a WMI message
/// (`small`: 16-bit length then tag, not padded).
fn elements(b: &[u8], small: bool) -> Vec<(u32, &[u8])> {
    let mut out = Vec::new();
    let mut o = 0;
    let head = if small { 4 } else { 8 };
    while o + head <= b.len() {
        let (id, len) = if small { (le16(b, o + 2) as u32, le16(b, o) as usize) } else { (le32(b, o), le32(b, o + 4) as usize) };
        o += head;
        let Some(end) = o.checked_add(len).filter(|&e| e <= b.len()) else { break };
        out.push((id, &b[o..end]));
        o = if small { end } else { (end + 3) & !3 };
    }
    out
}

fn tlv(out: &mut Vec<u8>, tag: u16, data: &[u8]) {
    out.extend_from_slice(&(data.len() as u16).to_le_bytes());
    out.extend_from_slice(&tag.to_le_bytes());
    out.extend_from_slice(data);
}

fn find<'a>(e: &[(u32, &'a [u8])], tag: u16) -> Option<&'a [u8]> {
    e.iter().find(|(t, _)| *t == tag as u32).map(|(_, d)| *d)
}

/// A MAC address in a WMI structure: 8 bytes.
fn wmi_mac(m: &[u8; 6]) -> [u8; 8] {
    [m[0], m[1], m[2], m[3], m[4], m[5], 0, 0]
}

/// (MHz, listen only) of every channel to scan.
fn channels() -> Vec<(u32, bool)> {
    let mut v: Vec<(u32, bool)> = (1..=13).map(|c| (2407 + 5 * c, c > 11)).collect();
    v.extend([36u32, 40, 44, 48, 52, 56, 60, 64, 100, 104, 108, 112, 116, 120, 124, 128, 132, 136, 140,
        149, 153, 157, 161, 165].iter().map(|c| (5000 + 5 * c, true)));
    v
}

impl Ath {
    fn new(base: u64, subsystem: (u16, u16)) -> Result<Self, String> {
        let mut pipes = Vec::new();
        for (src, _, dst) in HOST_CE {
            pipes.push(Pipe { src: Ring::new(src)?, dst: Ring::new(dst)? });
        }
        Ok(Ath {
            base, subsystem, pipes, diag: Dma::new(BUF)?, fw: None, running: false, state: String::from("not started"),
            rx_head: Vec::new(), ht_caps: 0, vht_caps: 0, old_only: Vec::new(), chip_id: 0, control: VecDeque::new(), wmi_ep: 0, htt_ep: 0, credits: 0, credit_size: 0, seq: [0; 16],
            events: VecDeque::new(), full_reorder: false, chunks: Vec::new(), mac: [0; 6], chains: 1,
            htt: VecDeque::new(), htt_version: (0, 0), rx_ring: None, rx_next: 0,
            tx_bufs: Vec::new(), tx_free: Vec::new(), tx_mgmt_next: 0, mgmt_by_wmi: false,
            scan_results: Vec::new(), mgmt_frames: 0, link: None, vdev_started: false, peer_mapped: false, lost: None,
            mgmt_rx: VecDeque::new(), answers: VecDeque::new(), eapol_rx: VecDeque::new(), eth_rx: VecDeque::new(),
            tx_ok: 0, tx_failed: 0, rx_data: 0, rx_dropped: 0,
        })
    }

    fn r(&self, reg: u32) -> u32 {
        unsafe { core::ptr::read_volatile((self.base + reg as u64) as *const u32) }
    }
    fn w(&self, reg: u32, v: u32) {
        unsafe { core::ptr::write_volatile((self.base + reg as u64) as *mut u32, v) }
    }

    // ---- reset --------------------------------------------------------------

    /// Keep the card awake for as long as the driver uses it.
    fn wake(&self) -> Result<(), String> {
        self.w(SOC_WAKE, 1);
        for _ in 0..1000 {
            if self.r(RTC_STATE) & 7 == 3 {
                return Ok(());
            }
            delay_us(50);
        }
        Err(format!("the card doesn't wake up (state {:#x})", self.r(RTC_STATE)))
    }

    fn interrupts_off(&self) {
        self.w(PCIE_INTR_ENABLE, 0);
        self.w(PCIE_INTR_CLR, INTR_ALL);
        self.r(PCIE_INTR_ENABLE);
        self.w(CORE_CTRL, self.r(CORE_CTRL) & !0x800);
    }

    /// Wait for the card's boot loader.
    fn wait_init(&self) -> Result<(), String> {
        let end = now_ms() + 3000;
        let v = loop {
            let v = self.r(FW_INDICATOR);
            if v != u32::MAX && v & (FW_IND_EVENT_PENDING | FW_IND_INITIALIZED) != 0 || now_ms() > end {
                break v;
            }
            // Without MSI the card waits for this write, and may miss it
            // while it is still setting itself up. (No interrupt reaches the
            // CPU: they are off in the PCI command register.)
            self.w(PCIE_INTR_ENABLE, INTR_ALL);
            self.r(PCIE_INTR_ENABLE);
            delay_ms(10);
        };
        if v == u32::MAX {
            return Err(String::from("the card is gone from the bus"));
        }
        self.interrupts_off();
        if v & FW_IND_EVENT_PENDING != 0 {
            return Err(format!("the card crashed while starting ({:#x})", v));
        }
        if v & FW_IND_INITIALIZED == 0 {
            return Err(format!("the card's boot loader doesn't answer ({:#x})", v));
        }
        Ok(())
    }

    fn cpu_warm_reset(&self) {
        self.w(FW_INDICATOR, 0);
        self.w(SOC_RESET_CONTROL, self.r(SOC_RESET_CONTROL) | 0x40);
    }

    fn reset(&mut self) -> Result<(), String> {
        let_link_rest(false); // CPU WHY may have it on
        self.wake()?;
        self.interrupts_off();
        // Cold: everything, the PCIe side included.
        let v = self.r(SOC_GLOBAL_RESET);
        self.w(SOC_GLOBAL_RESET, v | 1);
        delay_ms(20);
        self.w(SOC_GLOBAL_RESET, v & !1);
        delay_ms(20);
        self.wake()?;
        self.wait_init().map_err(|e| format!("cold reset: {}", e))?;
        // Then warm: its CPU and the copy engines.
        self.interrupts_off();
        delay_ms(20);
        self.cpu_warm_reset();
        self.init_pipes();
        let _ = self.wait_init();
        self.w(SOC_LF_TIMER_CONTROL0, self.r(SOC_LF_TIMER_CONTROL0) & !4);
        let v = self.r(SOC_RESET_CONTROL);
        self.w(SOC_RESET_CONTROL, v | 1);
        delay_ms(10);
        self.w(SOC_RESET_CONTROL, v & !1);
        self.cpu_warm_reset();
        self.init_pipes();
        self.wait_init().map_err(|e| format!("warm reset: {}", e))
    }

    // ---- copy engines -------------------------------------------------------

    fn init_pipes(&mut self) {
        for id in 0..HOST_CE.len() {
            let ce = CE_BASE + id as u32 * 0x400;
            let max = HOST_CE[id].1 as u32;
            let mut pipe = core::mem::take(&mut self.pipes[id]);
            self.w(ce + CE_HOST_IE, 0);
            self.w(ce + CE_MISC_IE, 0);
            if let Some(r) = pipe.src.as_mut() {
                r.clear(self.r(ce + CE_SRRI), self.r(ce + CE_SR_WR));
                self.w(ce + CE_SR_BASE, r.desc.phys);
                self.w(ce + CE_SR_SIZE, r.n as u32);
                let c = self.r(ce + CE_CTRL1);
                self.w(ce + CE_CTRL1, c & !0x1_FFFF | max);
                self.w(ce + CE_SRC_WM, r.n as u32);
            }
            if let Some(r) = pipe.dst.as_mut() {
                r.clear(self.r(ce + CE_DRRI), self.r(ce + CE_DR_WR));
                self.w(ce + CE_DR_BASE, r.desc.phys);
                self.w(ce + CE_DR_SIZE, r.n as u32);
                let c = self.r(ce + CE_CTRL1);
                self.w(ce + CE_CTRL1, c & !0x2_0000);
                self.w(ce + CE_DST_WM, r.n as u32);
            }
            self.pipes[id] = pipe;
        }
    }

    /// Put a descriptor on a source ring. `id` goes with the message.
    fn ce_push(&mut self, pipe: usize, addr: Option<u32>, data: &[u8], len: usize, id: u16) -> Result<(), String> {
        self.ce_reap(pipe);
        let ce = CE_BASE + pipe as u32 * 0x400;
        let r = self.pipes[pipe].src.as_mut().ok_or("no source ring")?;
        if r.full() {
            return Err(format!("copy engine {} is stuck", pipe));
        }
        let at = r.write;
        if addr.is_none() {
            r.bufs.put(at * BUF, data);
        }
        r.desc.w32(at * 8, addr.unwrap_or(r.bufs.phys + (at * BUF) as u32));
        r.desc.w32(at * 8 + 4, len as u32 | (id as u32) << 18);
        r.write = r.next(at);
        let write = r.write as u32;
        core::sync::atomic::fence(core::sync::atomic::Ordering::SeqCst);
        self.w(ce + CE_SR_WR, write);
        Ok(())
    }

    /// Has the engine that takes frames to send a free entry?
    fn tx_ring_room(&self) -> bool {
        let at = self.r(CE_BASE + 4 * 0x400 + CE_SRRI);
        at == u32::MAX || self.pipes[4].src.as_ref().is_none_or(|r| r.next(r.write) != at as usize & (r.n - 1))
    }

    /// Take back what the card has read; true when nothing is outstanding.
    fn ce_reap(&mut self, pipe: usize) -> bool {
        let at = self.r(CE_BASE + pipe as u32 * 0x400 + CE_SRRI);
        let Some(r) = self.pipes[pipe].src.as_mut() else { return true };
        if at != u32::MAX {
            r.sw = at as usize & (r.n - 1);
        }
        r.sw == r.write
    }

    /// Give the card a buffer to write into (one of the ring's, or `addr`).
    fn ce_give(&mut self, pipe: usize, addr: Option<u32>) -> bool {
        let ce = CE_BASE + pipe as u32 * 0x400;
        let Some(r) = self.pipes[pipe].dst.as_mut() else { return false };
        if r.full() {
            return false;
        }
        let at = r.write;
        r.desc.w32(at * 8, addr.unwrap_or(r.bufs.phys + r.slot[at] as u32));
        r.desc.w32(at * 8 + 4, 0);
        r.write = r.next(at);
        let write = r.write as u32;
        core::sync::atomic::fence(core::sync::atomic::Ordering::SeqCst);
        self.w(ce + CE_DR_WR, write);
        true
    }

    /// The next message to arrive on a destination ring: (length, slot).
    fn ce_arrived(&mut self, pipe: usize) -> Option<(usize, usize)> {
        let r = self.pipes[pipe].dst.as_mut()?;
        if r.sw == r.write {
            return None;
        }
        let at = r.sw;
        let len = (r.desc.r32(at * 8 + 4) & 0xFFFF) as usize;
        if len == 0 {
            return None;
        }
        core::sync::atomic::fence(core::sync::atomic::Ordering::SeqCst);
        r.desc.w32(at * 8 + 4, 0);
        r.sw = r.next(at);
        Some((len, at))
    }

    // ---- the card's memory --------------------------------------------------

    fn ce_address(&self, addr: u32) -> u32 {
        (self.r(CORE_CTRL) & 0x7FF) << 21 | if addr >= 0x10_0000 { 0x10_0000 } else { 0 } | addr & 0xF_FFFF
    }

    fn diag_copy(&mut self, from: u32, to: u32, len: usize) -> Result<(), String> {
        self.ce_give(CE_DIAG, Some(to));
        self.ce_push(CE_DIAG, Some(from), &[], len, 0)?;
        for _ in 0..1000 {
            if self.ce_reap(CE_DIAG) {
                if let Some((n, _)) = self.ce_arrived(CE_DIAG) {
                    return if n == len { Ok(()) } else { Err(format!("copied {} bytes of {}", n, len)) };
                }
            }
            delay_us(50);
        }
        Err(String::from("the card's memory doesn't answer"))
    }

    fn diag_read(&mut self, addr: u32, len: usize) -> Result<Vec<u8>, String> {
        let mut out = Vec::with_capacity(len);
        while out.len() < len {
            let n = (len - out.len()).min(BUF);
            let from = self.ce_address(addr + out.len() as u32);
            self.diag_copy(from, self.diag.phys, n)?;
            out.extend_from_slice(&self.diag.get(0, n));
        }
        Ok(out)
    }

    fn diag_read32(&mut self, addr: u32) -> Result<u32, String> {
        Ok(le32(&self.diag_read(addr, 4)?, 0))
    }

    fn diag_write(&mut self, addr: u32, data: &[u8]) -> Result<(), String> {
        for (i, part) in data.chunks(BUF).enumerate() {
            self.diag.put(0, part);
            let to = self.ce_address(addr + (i * BUF) as u32);
            self.diag_copy(self.diag.phys, to, part.len())?;
        }
        Ok(())
    }

    /// Tell the card's boot loader about the copy engines, then let it go on.
    fn init_config(&mut self) -> Result<(), String> {
        let state = self.diag_read32(HI_INTERCONNECT_STATE)?;
        if state == 0 {
            return Err(String::from("the card has no PCIe state"));
        }
        let pipes = self.diag_read32(state)?;
        let services = self.diag_read32(state + 4)?;
        if pipes == 0 || services == 0 {
            return Err(String::from("the card has no copy engine tables"));
        }
        let mut t = Vec::new();
        for (i, (dir, n, max)) in TARGET_CE.iter().enumerate() {
            t.extend_from_slice(&words(&[i as u32, *dir, *n, *max, 0, 0]));
        }
        self.diag_write(pipes, &t)?;
        let t: Vec<u8> = SERVICE_MAP.iter().flat_map(|(s, d, p)| words(&[*s, *d, *p])).collect();
        self.diag_write(services, &t)?;
        // No link sleep (L1).
        let flags = self.diag_read32(state + 32)?;
        self.diag_write(state + 32, &(flags & !1).to_le_bytes())?;
        // Nine banks of its memory for code.
        let early = self.diag_read32(HI_EARLY_ALLOC)?;
        self.diag_write(HI_EARLY_ALLOC, &(early | 0x6D8A_0000 | 9).to_le_bytes())?;
        let flag2 = self.diag_read32(HI_OPTION_FLAG2)?;
        self.diag_write(HI_OPTION_FLAG2, &(flag2 | 0x10).to_le_bytes())?;
        self.w(CORE_CTRL, self.r(CORE_CTRL) | 0x2000); // interrupt its CPU
        Ok(())
    }

    /// Log where the firmware crashed, if it did.
    fn crash_check(&mut self) -> bool {
        let v = self.r(FW_INDICATOR);
        if v == u32::MAX || v & FW_IND_EVENT_PENDING == 0 {
            return v == u32::MAX;
        }
        self.w(FW_INDICATOR, v & !FW_IND_EVENT_PENDING);
        self.running = false;
        self.state = String::from("the firmware crashed (WIFI UP starts it again)");
        wlog!("the firmware crashed ({:#x})", v);
        if let Ok(at) = self.diag_read32(HI_FAILURE_STATE) {
            if let Ok(regs) = self.diag_read(at, 60 * 4) {
                for (i, r) in regs.chunks(16).enumerate() {
                    wlog!("  [{:02}] {:08x} {:08x} {:08x} {:08x}", i * 4, le32(r, 0), le32(r, 4), le32(r, 8), le32(r, 12));
                }
            }
        }
        true
    }

    // ---- boot loader --------------------------------------------------------

    /// One message to the boot loader, and its answer of up to `want` bytes.
    fn bmi(&mut self, msg: &[u8], want: usize) -> Result<Vec<u8>, String> {
        if want > 0 {
            self.ce_give(1, None);
        }
        self.ce_push(0, None, msg, msg.len(), 0x3FFF)?;
        let end = now_ms() + 3000;
        let mut answer = None;
        loop {
            if want > 0 && answer.is_none() {
                if let Some((n, at)) = self.ce_arrived(1) {
                    let r = self.pipes[1].dst.as_ref().unwrap();
                    answer = Some(r.bufs.get(r.slot[at], n.min(BUF)));
                }
            }
            if self.ce_reap(0) && (want == 0 || answer.is_some()) {
                return Ok(answer.unwrap_or_default());
            }
            if now_ms() > end {
                return Err(format!("the boot loader doesn't answer message {}", le32(msg, 0)));
            }
            delay_us(5);
        }
    }

    fn bmi_words(&mut self, w: &[u32], want: usize) -> Result<u32, String> {
        let a = self.bmi(&words(w), want)?;
        if a.len() < want {
            return Err(format!("short answer to boot loader message {}", w[0]));
        }
        Ok(le32(&a, 0))
    }

    fn bmi_read32(&mut self, addr: u32) -> Result<u32, String> {
        self.bmi_words(&[BMI_READ_MEMORY, addr, 4], 4)
    }

    fn bmi_write(&mut self, addr: u32, data: &[u8]) -> Result<(), String> {
        for (i, part) in data.chunks(BMI_MAX - 12).enumerate() {
            let len = (part.len() + 3) & !3;
            let mut m = words(&[BMI_WRITE_MEMORY, addr + (i * (BMI_MAX - 12)) as u32, len as u32]);
            m.extend_from_slice(part);
            m.resize(12 + len, 0);
            self.bmi(&m, 0)?;
        }
        Ok(())
    }

    fn bmi_write32(&mut self, addr: u32, v: u32) -> Result<(), String> {
        self.bmi_write(addr, &v.to_le_bytes())
    }

    fn soc_update(&mut self, reg: u32, clear: u32, set: u32) -> Result<(), String> {
        let v = self.bmi_words(&[BMI_READ_SOC, reg], 4)?;
        self.bmi_words(&[BMI_WRITE_SOC, reg, v & !clear | set], 0).map(|_| ())
    }

    /// Send a program for the boot loader to unpack.
    fn bmi_download(&mut self, data: &[u8]) -> Result<(), String> {
        self.bmi_words(&[BMI_LZ_START, PATCH_LOAD_ADDR], 0)?;
        for part in data.chunks(BMI_MAX - 8) {
            let len = (part.len() + 3) & !3;
            let mut m = words(&[BMI_LZ_DATA, len as u32]);
            m.extend_from_slice(part);
            m.resize(8 + len, 0);
            self.bmi(&m, 0)?;
        }
        // An empty stream closes this one and flushes the card's caches.
        self.bmi_words(&[BMI_LZ_START, 0], 0).map(|_| ())
    }

    /// The card's PLL, from its crystal: loading is slow without it.
    fn set_clock(&mut self) -> Result<(), String> {
        // (fraction, settle time, divider) per crystal: 48, 19.2, 24, 26,
        // 37.4, 38.4, 40 and 52 MHz.
        const CLOCKS: [(u32, u32, u32); 8] = [
            (0x2AAA8, 2400, 0xE), (0x2AAA8, 960, 0x24), (0x15551, 1200, 0x1D), (0x4EC4, 1300, 0x1B),
            (0x34B49, 1870, 0x12), (0x15551, 1920, 0x12), (0x26665, 2000, 0x12), (0x4EC4, 2600, 0x1B),
        ];
        const PLL_CONTROL: u32 = RTC_WMAC + 0x14;
        let xtal = self.bmi_words(&[BMI_READ_SOC, RTC_SOC + 0x32C], 4)? >> 8 & 7;
        let (frac, settle, div) = CLOCKS[xtal as usize];
        self.soc_update(RTC_SOC + 0x2F4, 0x1F_FFFF, frac | 1 << 18)?;
        self.soc_update(RTC_WMAC + 0x18, 0x7FF, settle & 0x7FF)?;
        self.soc_update(RTC_SOC + 0x114, 7, 1)?;
        self.bmi_write32(0x0040_4028, 1)?;
        self.soc_update(PLL_CONTROL, 0, div | 1 << 18)?;
        self.pll_settled()?;
        self.soc_update(PLL_CONTROL, 1 << 16, 0)?;
        self.pll_settled()?;
        self.soc_update(RTC_SOC + 0x20, 3, 1)?;
        self.soc_update(PLL_CONTROL, 1 << 18, 0)?;
        self.bmi_write32(0x0040_4020, 1)?;
        self.bmi_write32(0x0040_4024, 176_000_000)?;
        wlog!("clock set (crystal {})", xtal);
        Ok(())
    }

    fn pll_settled(&mut self) -> Result<(), String> {
        let end = now_ms() + 1000;
        while self.bmi_words(&[BMI_READ_SOC, RTC_WMAC + 0x244], 4)? & 0x20 != 0 {
            if now_ms() > end {
                return Err(String::from("the card's clock doesn't settle"));
            }
        }
        Ok(())
    }

    fn load_files(&mut self) -> Result<(), String> {
        if self.fw.is_some() {
            return Ok(());
        }
        let read = |path: &str, magic: &[u8]| -> Result<Vec<u8>, String> {
            let b = crate::fs::vfs::VFS.read_file(path).map_err(|_| format!("{} not found", path))?;
            if !b.starts_with(magic) {
                return Err(format!("{} isn't an ath10k file", path));
            }
            // The magic text and its zero, padded to four bytes.
            Ok(b[((magic.len() + 3) & !3).min(b.len())..].to_vec())
        };
        let file = read(FW_PATH, b"QCA-ATH10K\0")?;
        let (mut version, mut otp, mut image) = (String::new(), Vec::new(), Vec::new());
        for (id, d) in elements(&file, false) {
            match id {
                0 => version = String::from_utf8_lossy(d).into_owned(),
                3 => image = d.to_vec(),
                4 => otp = d.to_vec(),
                _ => {}
            }
        }
        if image.is_empty() || otp.is_empty() {
            return Err(format!("{} is incomplete", FW_PATH));
        }
        // The radio settings for this maker's version of the card.
        let want = format!("bus=pci,vendor=168c,device=0042,subsystem-vendor={:04x},subsystem-device={:04x}",
            self.subsystem.0, self.subsystem.1);
        let file = read(BOARD_PATH, b"QCA-ATH10K-BOARD\0")?;
        let mut board = Vec::new();
        for (_, d) in elements(&file, false).into_iter().filter(|(id, _)| *id == 0) {
            let parts = elements(d, false);
            if parts.iter().any(|(id, n)| *id == 0 && *n == want.as_bytes()) {
                board = parts.iter().find(|(id, _)| *id == 1).map_or(Vec::new(), |(_, d)| d.to_vec());
            }
        }
        if board.is_empty() {
            return Err(format!("no radio settings for this card ({})", want));
        }
        wlog!("firmware {}: {} KiB, OTP {} KiB, board {:04x}:{:04x} {} bytes", version, image.len() / 1024,
            otp.len() / 1024, self.subsystem.0, self.subsystem.1, board.len());
        self.fw = Some(Firmware { version, otp, image, board });
        Ok(())
    }

    /// Everything the boot loader does: settings, calibration, firmware.
    fn load(&mut self, fw: &Firmware) -> Result<(), String> {
        let info = self.bmi(&words(&[BMI_GET_TARGET_INFO]), 12)?;
        wlog!("boot loader: version {:#x}, type {}", le32(&info, 4), le32(&info, 8));
        if !matches!(le32(&info, 4), 0x0502_0000 | 0x0502_0001) {
            return Err(format!("unknown card version {:#x}", le32(&info, 4)));
        }
        // Only the second version of the card has this clock to set.
        if le32(&info, 4) == 0x0502_0001 {
            if let Err(e) = self.set_clock() {
                wlog!("clock not set: {}", e);
            }
        }
        self.bmi_write32(HI_APP_HOST_INTEREST, 2)?; // HTC version
        let flag = self.bmi_read32(HI_OPTION_FLAG)?;
        self.bmi_write32(HI_OPTION_FLAG, flag | 1 << 9 | 2 << 12 | 1 << 3)?;
        self.bmi_write32(HI_BE, 0)?;
        self.bmi_write32(HI_FW_SWAP, 0)?;
        self.bmi_write32(HI_UART_PWR_MGMT_EXT, 0x0042)?;

        let at = self.bmi_read32(HI_BOARD_DATA)?;
        self.bmi_write(at, &fw.board)?;
        self.bmi_write32(HI_BOARD_DATA_INITIALIZED, 1)?;
        self.bmi_download(&fw.otp)?;
        // This firmware says to ignore the result.
        let result = self.bmi_words(&[BMI_EXECUTE, PATCH_LOAD_ADDR, 0], 4)?;
        wlog!("calibration program done ({:#x})", result);
        let start = now_ms();
        self.bmi_download(&fw.image)?;
        self.bmi_write32(HI_SERIAL_ENABLE, 0)?;
        wlog!("firmware loaded in {} ms", now_ms() - start);
        self.bmi(&words(&[BMI_DONE]), 0).map(|_| ())
    }

    // ---- HTC ----------------------------------------------------------------

    /// Send `data` on an endpoint.
    fn send(&mut self, pipe: usize, ep: u8, data: &[u8]) -> Result<(), String> {
        let len = data.len() + 8;
        if len > HOST_CE[pipe].1 {
            return Err(format!("message of {} bytes is too long", len));
        }
        let mut flags = 0;
        if ep == self.wmi_ep && ep != 0 {
            let need = (len as u32).div_ceil(self.credit_size.max(1));
            let end = now_ms() + 3000;
            while self.credits < need {
                self.poll();
                if now_ms() > end || self.crash_check() {
                    return Err(String::from("the firmware takes no more commands"));
                }
                delay_us(50);
            }
            self.credits -= need;
            flags = 1; // tell us when the credits are back
        }
        let mut m = Vec::with_capacity(len);
        m.extend_from_slice(&[ep, flags]);
        m.extend_from_slice(&(data.len() as u16).to_le_bytes());
        let seq = &mut self.seq[ep as usize & 15];
        m.extend_from_slice(&[0, *seq, 0, 0]);
        *seq = seq.wrapping_add(1);
        m.extend_from_slice(data);
        self.ce_push(pipe, None, &m, len, ep as u16)
    }

    /// Take in everything the card has sent.
    fn poll(&mut self) {
        for pipe in [1, 2] {
            // A bound, so a babbling card can't hold the caller.
            for _ in 0..256 {
                let Some((len, at)) = self.ce_arrived(pipe) else { break };
                let r = self.pipes[pipe].dst.as_mut().unwrap();
                let buf = r.slot[at];
                let m = r.bufs.get(buf, len.min(BUF));
                let write = r.write;
                r.slot[write] = buf;
                self.ce_give(pipe, None);
                self.received(&m);
            }
        }
    }

    fn received(&mut self, m: &[u8]) {
        if m.len() < 8 {
            return;
        }
        let (ep, flags, len) = (m[0], m[1], le16(m, 2) as usize);
        let Some(mut body) = m.get(8..8 + len) else { return };
        if flags & 2 != 0 {
            let trailer = m[4] as usize;
            if trailer > body.len() {
                return;
            }
            let (data, t) = body.split_at(body.len() - trailer);
            body = data;
            let mut o = 0;
            while o + 4 <= t.len() {
                let (id, l) = (t[o], t[o + 1] as usize);
                let Some(rec) = t.get(o + 4..o + 4 + l) else { break };
                if id == 1 {
                    for c in rec.chunks_exact(4).filter(|c| c[0] == self.wmi_ep) {
                        self.credits += c[1] as u32;
                    }
                }
                o += 4 + l;
            }
        }
        if body.is_empty() {
            return;
        }
        if ep == 0 {
            self.control.push_back(body.to_vec());
        } else if ep == self.wmi_ep {
            self.event(le32(body, 0) & 0xFF_FFFF, &body[4.min(body.len())..]);
        } else if ep == self.htt_ep {
            match body[0] {
                0x03 if body.len() >= 10 => self.peer_mapped |= self.link.as_ref().is_some_and(|l| body[4..10] == l.bss.bssid),
                0x07 => self.sent(body),
                0x12 => self.received_data(body),
                _ if self.htt.len() < 64 => self.htt.push_back(body.to_vec()),
                _ => {}
            }
        }
    }

    fn wait_control(&mut self, id: u16) -> Result<Vec<u8>, String> {
        let end = now_ms() + 3000;
        loop {
            self.poll();
            while let Some(m) = self.control.pop_front() {
                if le16(&m, 0) == id {
                    return Ok(m);
                }
            }
            if self.crash_check() {
                return Err(String::from("the firmware crashed"));
            }
            if now_ms() > end {
                return Err(format!("no control message {} from the firmware", id));
            }
            delay_us(100);
        }
    }

    fn connect_service(&mut self, service: u16, flags: u16) -> Result<u8, String> {
        let mut m = Vec::new();
        for v in [2u16, service, flags, 0] {
            m.extend_from_slice(&v.to_le_bytes());
        }
        self.send(0, 0, &m)?;
        let a = self.wait_control(3)?;
        if a.len() < 8 || a[4] != 0 || le16(&a, 2) != service || a[5] == 0 || a[5] >= 16 {
            return Err(format!("service {:#x} refused: {:02x?}", service, a));
        }
        Ok(a[5])
    }

    // ---- WMI ----------------------------------------------------------------

    fn command(&mut self, id: u32, body: &[u8]) -> Result<(), String> {
        let mut m = id.to_le_bytes().to_vec();
        m.extend_from_slice(body);
        self.send(3, self.wmi_ep, &m)
    }

    fn simple_command(&mut self, id: u32, tag: u16, body: &[u8]) -> Result<(), String> {
        let mut m = Vec::new();
        tlv(&mut m, tag, body);
        self.command(id, &m)
    }

    fn event(&mut self, id: u32, body: &[u8]) {
        match id {
            EV_MGMT_RX => self.management_frame(body),
            EV_CHAN_INFO => {}
            EV_KICKOUT => self.lost = Some(String::from("the access point stopped answering")),
            EV_ROAM => {
                let parts = elements(body, true);
                if find(&parts, TAG_ROAM).is_some_and(|r| le32(r, 4) == 2) {
                    self.lost = Some(String::from("no more beacons from the access point"));
                }
            }
            EV_SERVICE_READY | EV_READY | EV_SERVICE_AVAILABLE | EV_SCAN | EV_VDEV_STARTED | EV_VDEV_STOPPED | EV_KEY_INSTALLED if self.events.len() < 64 => {
                self.events.push_back((id, body.to_vec()))
            }
            _ => {}
        }
    }

    fn wait_event(&mut self, id: u32, ms: u64) -> Result<Vec<u8>, String> {
        let end = now_ms() + ms;
        loop {
            self.poll();
            if let Some(i) = self.events.iter().position(|(e, _)| *e == id) {
                return Ok(self.events.remove(i).unwrap().1);
            }
            if self.crash_check() {
                return Err(String::from("the firmware crashed"));
            }
            if now_ms() > end {
                return Err(format!("no event {:#x} from the firmware", id));
            }
            delay_us(200);
        }
    }

    /// What the firmware can do, and the memory it wants from us.
    fn service_ready(&mut self) -> Result<(), String> {
        let ev = self.wait_event(EV_SERVICE_READY, 5000)?;
        let parts = elements(&ev, true);
        let s = find(&parts, TAG_SERVICE_READY).filter(|s| s.len() >= 80).ok_or("odd service message")?;
        let abi: Vec<u32> = (0..6).map(|i| le32(s, 4 + i * 4)).collect();
        if abi[0] != ABI[0] || abi[2..] != ABI[2..] {
            return Err(format!("unknown firmware interface {:x?}", abi));
        }
        self.chains = (1 << le32(s, 36).clamp(1, 4)) - 1;
        (self.ht_caps, self.vht_caps) = (le32(s, 40), le32(s, 44));
        wlog!("802.11n {:#x}, ac {:#x}", self.ht_caps, self.vht_caps);
        // Four services to a word.
        let map = find(&parts, TAG_ARRAY_U32).unwrap_or(&[]);
        let bit = |n: usize| le32(map, n / 4 * 4) >> (n % 4) & 1 != 0;
        self.full_reorder = bit(SVC_BIT_RX_FULL_REORDER);
        self.mgmt_by_wmi = bit(SVC_BIT_MGMT_TX_WMI);
        let reg = find(&parts, TAG_REG_CAPS).unwrap_or(&[]);
        wlog!("firmware build {:#x}, {} antenna(s), PHY {:#x}, system {:#x}, region {:#x}, 2.4 GHz {}-{}, 5 GHz {}-{} MHz, reorder {}, management by {}",
            le32(s, 0), le32(s, 36), le32(s, 28), le32(s, 60), le32(reg, 0),
            le32(reg, 20), le32(reg, 24), le32(reg, 28), le32(reg, 32), self.full_reorder, if self.mgmt_by_wmi { "command" } else { "data path" });
        let wanted = find(&parts, TAG_ARRAY_STRUCT).unwrap_or(&[]);
        let old = core::mem::take(&mut self.chunks);
        for (_, q) in elements(wanted, true).iter().take(le32(s, 72) as usize).filter(|(_, q)| q.len() >= 16) {
            let (id, unit, info, count) = (le32(q, 0), le32(q, 4), le32(q, 8), le32(q, 12));
            let n = if info & 6 != 0 { NUM_PEERS + 1 } else if info & 1 != 0 { NUM_VDEVS + 1 } else { count };
            let size = n as usize * ((unit as usize + 3) & !3);
            if size == 0 || size > 8 << 20 {
                return Err(format!("the firmware asks for {} bytes", size));
            }
            // Started before: the same memory does again.
            let mem = match old.iter().find(|c| c.0 == id && c.2 == size) {
                Some(c) => c.1,
                None => Dma::new(size)?,
            };
            wlog!("memory for the firmware: {} KiB (request {})", size / 1024, id);
            self.chunks.push((id, mem, size));
        }
        Ok(())
    }

    fn init_command(&mut self) -> Result<(), String> {
        let offload = if self.full_reorder { NUM_VDEVS } else { 0 };
        let config = [
            NUM_VDEVS, NUM_PEERS, offload, offload, 2, NUM_PEERS * 2,
            0x10,             // address table search limit
            7, 7,             // antennas
            100, 100, 100, 40, // receive time-outs (ms) per class
            1,                // received frames in 802.11 form
            4,                // scans waiting
            NUM_VDEVS, NUM_VDEVS, 8,
            0, 0, 0,          // multicast groups
            0x400,            // transmit log
            0x20,             // address table entries
            0, 0, 0, 0,
            2,                // group key offload
            1024 + 32,        // frames being sent
            2,                // pieces per frame
            1, 0x20,          // direct links
            2, 5,
            22, 6, 0,         // wake patterns, keep-alives
            1, 1, 0, 0, 0, 0,
            1 << 9,
        ];
        let mut m = Vec::new();
        let mut head = ABI.to_vec();
        head.push(self.chunks.len() as u32);
        tlv(&mut m, TAG_INIT, &words(&head));
        tlv(&mut m, TAG_RESOURCE_CONFIG, &words(&config));
        let mut chunks = Vec::new();
        for (id, mem, size) in &self.chunks {
            tlv(&mut chunks, 76, &words(&[*id, mem.phys, *size as u32, 0]));
        }
        tlv(&mut m, TAG_ARRAY_STRUCT, &chunks);
        self.command(CMD_INIT, &m)
    }

    fn create_vdev(&mut self) -> Result<(), String> {
        let mut b = words(&[0, 2, 0]); // number 0, a station
        b.extend_from_slice(&wmi_mac(&self.mac));
        self.simple_command(CMD_VDEV_CREATE, TAG_VDEV_CREATE, &b)
    }

    fn set_param(&mut self, param: u32, value: u32) -> Result<(), String> {
        self.simple_command(CMD_PDEV_SET_PARAM, TAG_PDEV_SET_PARAM, &words(&[0, param, value]))
    }

    fn send_channels(&mut self) -> Result<(), String> {
        let list = channels();
        let mut m = Vec::new();
        tlv(&mut m, TAG_SCAN_CHAN_LIST, &words(&[list.len() as u32]));
        let mut chans = Vec::new();
        for (mhz, passive) in &list {
            // 11g or 11a mode, HT and VHT allowed; 20 dBm in half dBs.
            let mode = if *mhz < 3000 { 1 } else { 0 };
            let flags = mode | if *passive { 1 << 7 } else { 0 } | 1 << 11 | 1 << 12;
            tlv(&mut chans, TAG_CHANNEL, &words(&[*mhz, *mhz, 0, flags, 40 << 8 | 40 << 16, 40 << 8]));
        }
        tlv(&mut m, TAG_ARRAY_STRUCT, &chans);
        self.command(CMD_SCAN_CHAN_LIST, &m)
    }

    // ---- HTT ----------------------------------------------------------------

    /// The data path: its version, the receive ring and frame limits.
    fn start_htt(&mut self) -> Result<(), String> {
        if self.rx_ring.is_none() {
            let mut bufs = Vec::new();
            for _ in 0..(RX_FILL + 1) / 32 {
                bufs.push(Dma::new(32 * BUF)?);
            }
            self.rx_ring = Some((Dma::new(RX_RING * 4)?, Dma::new(4)?, bufs));
        }
        let (ring, index, bufs) = self.rx_ring.as_ref().unwrap();
        for i in 0..RX_FILL {
            let b = bufs[i / 32];
            b.w32(i % 32 * BUF + 4, 0); // the "done" word of its descriptor
            ring.w32(i * 4, b.phys + (i % 32 * BUF) as u32);
        }
        core::sync::atomic::fence(core::sync::atomic::Ordering::SeqCst);
        index.w32(0, RX_FILL as u32);
        self.rx_next = RX_FILL;
        let (ring, index) = (ring.phys, index.phys);

        while self.tx_bufs.len() < (TX_DATA + TX_MGMT) / 32 {
            self.tx_bufs.push(Dma::new(32 * BUF)?);
        }
        self.tx_free = (0..TX_DATA as u16).collect();
        self.htt.clear();
        self.send(4, self.htt_ep, &[0, 0, 0, 0])?;
        let end = now_ms() + 3000;
        self.htt_version = loop {
            self.poll();
            if let Some(m) = self.htt.pop_front() {
                if m[0] == 0 && m.len() >= 3 {
                    break (m[2], m[1]);
                }
                continue;
            }
            if self.crash_check() || now_ms() > end {
                return Err(String::from("the data path doesn't answer"));
            }
            delay_us(200);
        };

        let mut m = vec![2u8, 1, 0, 0];
        m.extend_from_slice(&words(&[index, ring]));
        // Entries, buffer size, "everything", the index now, then where each
        // part of a received buffer goes (in words): 802.11 header, payload,
        // PPDU start and end, MPDU start and end, MSDU start and end,
        // attention, fragment info.
        for v in [RX_RING as u16, BUF as u16, 0xFFFF, RX_FILL as u16, 59, 75, 21, 31, 3, 20, 6, 10, 1, 2] {
            m.extend_from_slice(&v.to_le_bytes());
        }
        self.send(4, self.htt_ep, &m)?;
        self.send(4, self.htt_ep, &[5, 64, 3, 0])
    }

    // ---- start --------------------------------------------------------------

    pub fn up(&mut self) -> Result<(), String> {
        self.running = false;
        self.link = None;
        (self.vdev_started, self.peer_mapped) = (false, false);
        let r = self.start();
        match &r {
            Ok(()) => {
                self.running = true;
                self.state = String::from("ready");
            }
            Err(e) => {
                self.crash_check();
                self.state = format!("not started: {}", e);
            }
        }
        r
    }

    fn start(&mut self) -> Result<(), String> {
        let begun = now_ms();
        self.load_files()?;
        (self.wmi_ep, self.htt_ep, self.credits, self.seq) = (0, 0, 0, [0; 16]);
        self.control.clear();
        self.events.clear();
        self.htt.clear();
        self.reset()?;
        self.chip_id = self.r(SOC_CHIP_ID);
        wlog!("reset done, chip {:#x}", self.chip_id);
        self.init_pipes();
        self.init_config().map_err(|e| format!("set-up: {}", e))?;
        let fw = self.fw.take().unwrap();
        let loaded = self.load(&fw);
        self.fw = Some(fw);
        loaded?;

        for pipe in [1, 2] {
            while self.ce_give(pipe, None) {}
        }
        let ready = self.wait_control(1)?;
        let total = le16(&ready, 2) as u32;
        self.credit_size = le16(&ready, 4) as u32;
        if total == 0 || self.credit_size == 0 {
            return Err(String::from("the firmware gives no credits"));
        }
        self.htt_ep = self.connect_service(SVC_HTT, 1 << 3)?;
        let wmi_ep = self.connect_service(SVC_WMI, (total.min(255) as u16) << 8)?;
        (self.wmi_ep, self.credits) = (wmi_ep, total.min(255));
        wlog!("firmware running: {} credits of {} bytes, endpoints {} and {}", total, self.credit_size, wmi_ep, self.htt_ep);
        let mut done = vec![0u8; 12];
        done[0] = 5; // set-up complete
        self.send(0, 0, &done)?;

        self.service_ready()?;
        self.init_command()?;
        let ev = self.wait_event(EV_READY, 5000)?;
        let parts = elements(&ev, true);
        let r = find(&parts, TAG_READY).filter(|r| r.len() >= 36).ok_or("odd ready message")?;
        if le32(r, 32) != 0 {
            return Err(format!("the firmware reports status {}", le32(r, 32)));
        }
        self.mac.copy_from_slice(&r[24..30]);
        // Creating and deleting a station sets the receive filter, which
        // this firmware otherwise leaves open to everything.
        self.create_vdev()?;
        self.simple_command(CMD_VDEV_DELETE, TAG_VDEV_DELETE, &words(&[0]))?;
        let end = now_ms() + 100;
        while now_ms() < end {
            self.poll();
            delay_us(500);
        }
        self.start_htt()?;
        self.set_param(PDEV_TX_CHAIN_MASK, self.chains)?;
        self.set_param(PDEV_RX_CHAIN_MASK, self.chains)?;
        self.set_param(PDEV_DYNAMIC_BW, 1)?;
        self.send_channels()?;
        self.create_vdev()?;
        self.vdev_param(VDEV_TX_ENCAP, 1)?; // we send frames in 802.11 form
        self.vdev_param(VDEV_NSS, self.chains.count_ones())?;
        // Contention per class: best effort, background, video, voice.
        let mut b = words(&[0]);
        for (min, max, gap, burst) in [(15, 1023, 3, 0), (15, 1023, 7, 0), (7, 15, 2, 3008), (3, 7, 2, 1504)] {
            b.extend_from_slice(&words(&[0, min, max, gap, burst, 0, 0]));
        }
        self.simple_command(CMD_VDEV_SET_WMM, TAG_VDEV_SET_WMM, &b)?;
        delay_ms(20);
        self.poll();
        if self.crash_check() {
            return Err(String::from("the firmware crashed"));
        }
        wlog!("up in {} ms: MAC {}, data path version {}.{}", now_ms() - begun, mac_text(&self.mac),
            self.htt_version.0, self.htt_version.1);
        Ok(())
    }

    // ---- scanning -----------------------------------------------------------

    fn management_frame(&mut self, body: &[u8]) {
        let parts = elements(body, true);
        let (Some(h), Some(frame)) = (find(&parts, TAG_MGMT_RX), find(&parts, TAG_ARRAY_BYTE)) else { return };
        self.mgmt_frames += 1;
        let frame = &frame[..frame.len().min(le32(h, 16) as usize)];
        // Failed its checksum, or couldn't be decrypted.
        if le32(h, 20) & 0x29 != 0 || frame.len() < 26 {
            return;
        }
        let (ty, sub) = (frame[0] >> 2 & 3, frame[0] >> 4);
        if ty == 0 && (sub == 8 || sub == 5) && frame.len() >= 36 {
            let signal = (NOISE_FLOOR + le32(h, 4) as i32).clamp(-128, 0) as i8;
            super::iwlwifi::note_bss(&mut self.scan_results, Bss::from_frame(frame, signal, le32(h, 0) as u8));
        } else if ty == 0 && (frame[4..10] == self.mac || frame[4] & 1 != 0 && self.link.as_ref().is_some_and(|l| l.guarded())) && self.link.as_ref().is_some_and(|l| frame[10..16] == l.bss.bssid) {
            if sub == 10 || sub == 12 {
                // The firmware has decrypted it, and its MIC was right.
                let decrypted = frame[1] & 0x40 != 0;
                if let Some(l) = self.link.as_mut().filter(|l| l.guarded()) {
                    if !l.guard.believe(frame, decrypted, now_ms()) {
                        wlog!("sent off the network by someone who may not be the access point: asking it");
                        return;
                    }
                }
                let reason = le16(pmf::body(frame, decrypted), 0);
                self.lost = Some(format!("the access point ended it (reason {}{})", reason,
                    if matches!(reason, 2 | 15) { ": wrong password?" } else { "" }));
            } else if sub == 13 {
                let decrypted = frame[1] & 0x40 != 0;
                let answer = self.link.as_mut().filter(|l| l.guarded())
                    .and_then(|l| l.guard.action(pmf::body(frame, decrypted), decrypted));
                if let Some(a) = answer {
                    self.answers.push_back(a);
                }
            } else if matches!(sub, 1 | 11) && self.mgmt_rx.len() < 16 {
                self.mgmt_rx.push_back(frame.to_vec());
            }
        }
    }

    /// Listen on every channel. Returns how many networks were heard.
    pub fn scan(&mut self) -> Result<usize, String> {
        if !self.running {
            return Err(format!("the card is {}", self.state));
        }
        self.scan_results.clear();
        self.events.clear();
        self.mgmt_frames = 0;
        let list: Vec<u32> = channels().iter().map(|c| c.0).collect();
        let mut b = words(&[
            0xA000, 0xA001, 0, 1, // scan, requester, station, low priority
            0x11F,    // events: started, completed, each channel, dequeued
            50, 150,  // ms per channel, active and passive
            50, 500, 0, 0, 0,
            20000, 5,
            0x31,     // passive, channel statistics, no probe requests
            0,
            list.len() as u32, 1, 0, 0, 3,
        ]);
        b.extend_from_slice(&[0; 16]); // no made-up MAC address
        let mut m = Vec::new();
        tlv(&mut m, TAG_START_SCAN, &b);
        tlv(&mut m, TAG_ARRAY_U32, &words(&list));
        tlv(&mut m, TAG_ARRAY_FIXED, &[]);
        tlv(&mut m, TAG_ARRAY_FIXED, &wmi_mac(&[0xFF; 6]));
        tlv(&mut m, TAG_ARRAY_BYTE, &[]);
        self.command(CMD_START_SCAN, &m)?;
        let (begun, mut visited) = (now_ms(), 0);
        loop {
            let left = (begun + 21000).saturating_sub(now_ms());
            let ev = self.wait_event(EV_SCAN, left).map_err(|e| {
                wlog!("scan: {} after {} channels, {} frames", e, visited, self.mgmt_frames);
                e
            })?;
            let parts = elements(&ev, true);
            let Some(s) = find(&parts, TAG_SCAN_EVENT) else { continue };
            match le32(s, 0) {
                0x08 => visited += 1,
                0x02 | 0x10 => {
                    wlog!("scan done in {} ms: {} channels, {} frames, {} networks (reason {})",
                        now_ms() - begun, visited, self.mgmt_frames, self.scan_results.len(), le32(s, 4));
                    break;
                }
                0x40 => return Err(String::from("the firmware wouldn't start the scan")),
                _ => {}
            }
        }
        self.scan_results.sort_by_key(|b| core::cmp::Reverse(b.signal));
        Ok(self.scan_results.len())
    }

    // ---- frames -------------------------------------------------------------

    /// Send an 802.11 frame: a management frame, or a data frame in the
    /// card's plain form (24-byte header, then LLC). The firmware adds the
    /// sequence number, the encryption and the rate.
    fn tx_frame(&mut self, frame: &[u8], mgmt: bool, encrypt: bool) -> Result<(), String> {
        if frame.len() > TX_PIECES {
            return Err(String::from("frame too long"));
        }
        let id = if mgmt {
            self.tx_mgmt_next = (self.tx_mgmt_next + 1) % TX_MGMT;
            TX_DATA + self.tx_mgmt_next
        } else {
            self.tx_free.pop().ok_or("too many frames waiting")? as usize
        };
        let (mem, at) = (self.tx_bufs[id / 32], id % 32 * BUF);
        let phys = mem.phys + at as u32;
        mem.put(at, frame);
        if mgmt && self.mgmt_by_wmi {
            // The command holds the start of it; the card reads the rest.
            let mut body = frame[..frame.len().min(64)].to_vec();
            body.resize(body.len().next_multiple_of(4), 0);
            let mut m = Vec::new();
            tlv(&mut m, TAG_MGMT_TX, &words(&[0, id as u32, 0, phys, 0, frame.len() as u32, body.len() as u32]));
            tlv(&mut m, TAG_ARRAY_BYTE, &body);
            return self.command(CMD_MGMT_TX_SEND, &m);
        }
        for (i, w) in [phys, frame.len() as u32, 0, 0].iter().enumerate() {
            mem.w32(at + TX_PIECES + i * 4, *w);
        }
        // The frame's kind (3 management, 1 plain 802.11), with its header.
        let flags0 = 1 | if mgmt { 3 << 5 } else { 1 << 5 } | if mgmt || encrypt { 0 } else { 1 << 2 };
        // The class: best effort, or voice for the keys (frames in a class are
        // what the firmware can aggregate); 16 is none, 17 management.
        let class = match &self.link {
            _ if mgmt => 17,
            Some(l) if l.plan.is_some() => if frame.get(30..32) == Some(&[0x88, 0x8E]) { 7 } else { 0 },
            _ => 16,
        };
        let flags1: u16 = class << 6 | 1 << 11;
        let mut m = vec![1u8, flags0];
        m.extend_from_slice(&flags1.to_le_bytes());
        m.extend_from_slice(&(frame.len() as u16).to_le_bytes());
        m.extend_from_slice(&(id as u16).to_le_bytes());
        m.extend_from_slice(&if mgmt { phys } else { phys + TX_PIECES as u32 }.to_le_bytes());
        m.extend_from_slice(&0x0000_FFFFu32.to_le_bytes()); // no peer named, this channel
        // The start of the frame, for the firmware to sort it by.
        m.extend_from_slice(&frame[..frame.len().min(52)]);
        m.resize(m.len().next_multiple_of(4), 0);
        let r = self.send(4, self.htt_ep, &m);
        if r.is_err() && !mgmt {
            self.tx_free.push(id as u16);
        }
        r
    }

    /// The firmware is done with some frames.
    fn sent(&mut self, m: &[u8]) {
        if m.len() < 4 {
            return;
        }
        for i in 0..m[2] as usize {
            if m.len() < 6 + i * 2 {
                break;
            }
            let id = le16(m, 4 + i * 2);
            if m[1] & 7 == 0 {
                self.tx_ok += 1;
            } else {
                self.tx_failed += 1;
            }
            if (id as usize) < TX_DATA && !self.tx_free.contains(&id) {
                self.tx_free.push(id);
            }
        }
    }

    /// The firmware says which receive buffers hold frames, in order.
    fn received_data(&mut self, m: &[u8]) {
        let offload = m.get(1).is_some_and(|i| i & 0x20 != 0);
        for d in m.get(8..).unwrap_or(&[]).chunks_exact(8).take(le16(m, 6) as usize) {
            let (phys, len) = (le32(d, 0), le16(d, 4) as usize);
            let Some((ring, index, bufs)) = self.rx_ring.as_ref() else { return };
            let Some(buf) = bufs.iter().find(|b| (b.phys..b.phys + (32 * BUF) as u32).contains(&phys)) else {
                self.rx_dropped += 1;
                continue;
            };
            let (ring, index, buf, at) = (*ring, *index, *buf, (phys - buf.phys) as usize);
            if at % BUF != 0 {
                self.rx_dropped += 1;
                continue;
            }
            // Bit 31: the card has written all of it.
            let mut flags = buf.r32(at + 4);
            for _ in 0..100 {
                if flags & 1 << 31 != 0 {
                    break;
                }
                delay_us(1);
                flags = buf.r32(at + 4);
            }
            // Too long, or failed its length, MIC, decryption or checksum.
            let good = !offload && flags & 1 << 31 != 0 && flags & (1 << 17 | 7 << 27 | 1 << 30) == 0 && len <= BUF - RX_DESC;
            let frame = if good { Some(buf.get(at + RX_DESC, len)) } else { None };
            // The first packet of a frame has the frame's own start.
            if buf.r32(at + RX_MSDU_END) & 1 << 14 != 0 {
                self.rx_head = buf.get(at + RX_RAW_HEADER, 24);
            }
            // The signal is there with the first frame of a transmission.
            let rssi = if flags & 1 != 0 { buf.r32(at + RX_RSSI) as i32 & 0xFF } else { 0x80 };
            // The buffer goes back to the card.
            buf.w32(at + 4, 0);
            ring.w32(self.rx_next * 4, phys);
            self.rx_next = (self.rx_next + 1) % RX_RING;
            core::sync::atomic::fence(core::sync::atomic::Ordering::SeqCst);
            index.w32(0, self.rx_next as u32);
            match frame {
                Some(f) if self.rx_head.len() == 24 => {
                    let head = core::mem::take(&mut self.rx_head);
                    if let Some(l) = self.link.as_mut().filter(|l| rssi != 0x80 && head[10..16] == l.bss.bssid) {
                        l.signal.hear(NOISE_FLOOR + rssi);
                    }
                    self.data_frame(&head, &f);
                    self.rx_head = head;
                }
                _ => self.rx_dropped += 1,
            }
        }
    }

    /// A data frame: `raw` is the start of it as it was sent, `f` what the
    /// firmware made of it (decrypted, no QoS field, header padded to 4).
    fn data_frame(&mut self, raw: &[u8], f: &[u8]) {
        let Some(link) = self.link.as_ref() else { return };
        let fc = le16(f, 0);
        let hdr = if fc & 0x300 == 0x300 { 32 } else { 24 };
        if raw[10..16] != link.bss.bssid || f.len() < hdr + 8 || f[hdr..hdr + 6] != [0xAA, 0xAA, 3, 0, 0, 0] {
            self.rx_dropped += 1;
            return;
        }
        let (to, from) = match fc >> 8 & 3 {
            0 => (4, 10),
            1 => (16, 10),
            2 => (4, 16),
            _ => (16, 24),
        };
        let payload = &f[hdr + 8..];
        if f[hdr + 6..hdr + 8] == [0x88, 0x8E] {
            if self.eapol_rx.len() < 8 {
                self.eapol_rx.push_back(payload.to_vec());
            }
            return;
        }
        // Until the keys are in, only the handshake; after, nothing that was
        // sent unencrypted.
        if !link.authorized || (link.akm.is_some() && raw[1] & 0x40 == 0) {
            self.rx_dropped += 1;
            return;
        }
        if f[from..from + 6] == self.mac {
            return; // our own broadcast, relayed back
        }
        if let Some(l) = self.link.as_mut().filter(|_| f[to..to + 6] == self.mac) {
            l.heard += 1;
        }
        let mut eth = Vec::with_capacity(payload.len() + 14);
        eth.extend_from_slice(&f[to..to + 6]);
        eth.extend_from_slice(&f[from..from + 6]);
        eth.extend_from_slice(&f[hdr + 6..]);
        self.rx_data += 1;
        if self.eth_rx.len() >= RX_FILL {
            self.eth_rx.pop_front();
        }
        self.eth_rx.push_back(eth);
    }

    fn send_data(&mut self, dst: &[u8; 6], ethertype: [u8; 2], payload: &[u8], encrypt: bool) -> Result<(), String> {
        let bssid = self.link.as_ref().ok_or("no link")?.bss.bssid;
        let mut f = Vec::with_capacity(payload.len() + 32);
        f.extend_from_slice(&[0x08, 0x01 | if encrypt { 0x40 } else { 0 }, 0, 0]); // data, to the access point
        f.extend_from_slice(&bssid);
        f.extend_from_slice(&self.mac);
        f.extend_from_slice(dst);
        f.extend_from_slice(&[0, 0, 0xAA, 0xAA, 3, 0, 0, 0]);
        f.extend_from_slice(&ethertype);
        f.extend_from_slice(payload);
        self.tx_frame(&f, false, encrypt)
    }

    // ---- joining ------------------------------------------------------------

    fn vdev_param(&mut self, param: u32, value: u32) -> Result<(), String> {
        self.simple_command(CMD_VDEV_SET_PARAM, TAG_VDEV_SET_PARAM, &words(&[0, param, value]))
    }

    /// A command body that starts with our station and the access point.
    fn peer_command(&mut self, id: u32, tag: u16, bssid: &[u8; 6], rest: &[u32]) -> Result<(), String> {
        let mut b = words(&[0]);
        b.extend_from_slice(&wmi_mac(bssid));
        b.extend_from_slice(&words(rest));
        self.simple_command(id, tag, &b)
    }

    /// Join the network of the access point `bss`, or if it doesn't say its
    /// name and has another than `to`'s, fail with `OTHER_NAME`. Returns when
    /// data can flow, or with why it can't.
    fn connect_to(&mut self, mut bss: Bss, to: &Saved) -> Result<(), String> {
        let ask_name = bss.hidden();
        if ask_name {
            bss.ssid = to.ssid.clone();
        }
        let access = security_for(&bss, &to.secret)?;
        let mut snonce = [0u8; 32];
        crate::security::entropy::fill(&mut snonce);
        wlog!("joining '{}' ch {} {} dBm, {}", bss.ssid_text(), bss.channel, bss.signal, access.akm.map_or("open", Akm::name));
        self.state = format!("joining {}", bss.ssid_text());
        let begun = now_ms();
        let wanted = ht::plan(&bss.newer, bss.channel, &self.ours());
        // Aggregates arrive out of order; the firmware puts that right.
        let mut plan = wanted.filter(|_| self.full_reorder && !self.old_only.contains(&bss.bssid));
        let r = loop {
            (self.lost, self.peer_mapped) = (None, false);
            self.mgmt_rx.clear();
            self.eapol_rx.clear();
            self.eth_rx.clear();
            self.events.clear();
            self.answers.clear();
            self.link = Some(Link {
                keys: Handshake::new(access.akm.unwrap_or(Akm::Psk), access.pmk, bss.bssid, self.mac, snonce, access.ours.clone(), access.theirs.clone()),
                akm: access.akm, guard: Guard::default(), guard_pn: 1,
                again: Saved { ssid: bss.ssid.clone(), secret: access.keep.clone(), hidden: to.hidden },
                signal: Level::new(bss.signal),
                bss: bss.clone(), aid: 0, associated: false, authorized: false, plan, sent: 0, heard: 0, open_ms: 0,
            });
            wlog!("joining as {}", ht::name(plan.as_ref()));
            let r = self.join(&bss, &access, ask_name, plan.as_ref());
            let Err(e) = &r else {
                if plan.is_none() && wanted.is_some() && !self.old_only.contains(&bss.bssid) {
                    self.old_only.push(bss.bssid);
                }
                break r;
            };
            // Once the access point sends its keys, or WPA3 has come to the
            // password, frames pass both ways: what went wrong then isn't the
            // mode, unless the card crashed.
            let crashed = self.crash_check();
            if plan.is_none() || !crashed && (e == OTHER_NAME || e.contains("password") || self.link.as_ref().is_some_and(|l| l.keys.begun())) {
                break r;
            }
            wlog!("join failed: {}; trying the old way", e);
            if crashed {
                self.up()?;
            } else {
                self.disconnect("joining the old way");
            }
            self.state = format!("joining {}", bss.ssid_text());
            plan = None;
        };
        match &r {
            Ok(()) => {
                self.state = format!("connected to {}", bss.ssid_text());
                wlog!("connected to '{}' in {} ms", bss.ssid_text(), now_ms() - begun);
            }
            Err(e) => {
                wlog!("join failed: {} (sent {} failed {}, received {} dropped {})", e, self.tx_ok, self.tx_failed, self.rx_data, self.rx_dropped);
                self.disconnect("join failed");
            }
        }
        r
    }

    /// What the card can do, for the access point. No beamforming: that takes
    /// more setting up.
    fn ours(&self) -> ht::Ours {
        let (ht, vht) = (self.ht_caps, self.vht_caps);
        let bit = |from: u32, to: u16| if ht & from != 0 { to } else { 0 };
        let streams = self.chains.count_ones() as u8;
        let mut ht_cap = ht::HT_WIDTH_40 | 1 << 12 | 3 << 2; // no power saving by antenna
        ht_cap |= bit(1 << 1, ht::HT_SGI_20) | bit(1 << 11, ht::HT_SGI_40);
        ht_cap |= ((ht >> 4 & 3) as u16) << 8; // STBC received
        if streams > 1 {
            ht_cap |= bit(1 << 3, 1 << 7);
        }
        if ht & 1 << 6 != 0 || ht & 3 << 12 == 3 << 12 {
            ht_cap |= 1; // LDPC
        }
        if vht & 3 != 0 {
            ht_cap |= 1 << 11; // long A-MSDUs
        }
        let beamforming = 3 << 11 | 7 << 13 | 7 << 16 | 3 << 19;
        let wider = 3 << 2 | 1 << 6;
        let mut vht_cap = vht & !(beamforming | wider);
        if streams < 2 {
            vht_cap &= !(1 << 7);
        }
        ht::Ours { ht_cap, ampdu: (3, 6), streams, vht_cap: (vht != 0).then_some(vht_cap) }
    }

    fn management(&self, subtype: u8, bssid: &[u8; 6], body: &[u8]) -> Vec<u8> {
        let mut f = vec![subtype << 4, 0, 0, 0];
        f.extend_from_slice(bssid);
        f.extend_from_slice(&self.mac);
        f.extend_from_slice(bssid);
        f.extend_from_slice(&[0, 0]);
        f.extend_from_slice(body);
        f
    }

    /// Send a management frame until the access point answers with `reply`.
    fn ask(&mut self, frame: &[u8], reply: u8) -> Result<Vec<u8>, String> {
        for attempt in 1..=4 {
            self.tx_frame(frame, true, false)?;
            let end = now_ms() + 400;
            while now_ms() < end {
                self.poll();
                while let Some(f) = self.mgmt_rx.pop_front() {
                    if f[0] >> 4 == reply && f.len() >= 30 {
                        return Ok(f);
                    }
                }
                if let Some(why) = self.lost.take() {
                    return Err(why);
                }
                delay_us(200);
            }
            wlog!("no answer (try {}; sent {} failed {})", attempt, self.tx_ok, self.tx_failed);
            if self.crash_check() {
                return Err(String::from("the firmware crashed"));
            }
        }
        Err(String::from("the access point doesn't answer"))
    }

    fn join(&mut self, bss: &Bss, access: &Access, ask_name: bool, plan: Option<&ht::Plan>) -> Result<(), String> {
        let mhz = ht::mhz_of(bss.channel);
        let mode = phy_mode(plan, mhz);
        // Our station on the network's channel, and the access point as its
        // peer.
        let mut start = words(&[0, 0, bss.beacon_int as u32, 1, 0]);
        start.extend_from_slice(&[0; 36]); // a network name, for access points
        start.extend_from_slice(&words(&[0, 0, 0, 0]));
        let mut m = Vec::new();
        tlv(&mut m, TAG_VDEV_START, &start);
        tlv(&mut m, TAG_CHANNEL, &words(&[mhz, plan.map_or(mhz, |p| p.center), 0, mode, 40 << 8 | 40 << 16, 40 << 8]));
        tlv(&mut m, TAG_ARRAY_STRUCT, &[]);
        self.command(CMD_VDEV_START, &m)?;
        let ev = self.wait_event(EV_VDEV_STARTED, 5000)?;
        let status = find(&elements(&ev, true), TAG_VDEV_STARTED).map_or(u32::MAX, |r| le32(r, 12));
        if status != 0 {
            return Err(format!("the firmware refused channel {} (status {})", bss.channel, status));
        }
        self.vdev_started = true;
        self.peer_command(CMD_PEER_CREATE, TAG_PEER_CREATE, &bss.bssid, &[0])?;
        let end = now_ms() + 3000;
        while !self.peer_mapped {
            self.poll();
            if self.crash_check() || now_ms() > end {
                return Err(String::from("the firmware didn't take the access point"));
            }
            delay_us(200);
        }
        self.simple_command(CMD_STA_POWERSAVE, TAG_STA_POWERSAVE, &words(&[0, 0]))?; // stay awake

        if ask_name {
            self.check_name(bss)?;
        }
        // Authentication, then association.
        if access.akm == Some(Akm::Sae) {
            let pwe = if access.h2e {
                sae::for_addresses(&sae::hash_to_element(&access.password, &bss.ssid), &self.mac, &bss.bssid)
            } else {
                sae::hunt(&access.password, &self.mac, &bss.bssid).ok_or("no point for this password")?
            };
            let pmk = sae::authenticate(&mut Authentication { ath: self, bssid: bss.bssid }, pwe, access.h2e, &mut crate::security::entropy::fill)?;
            if let Some(l) = self.link.as_mut() {
                l.keys.set_pmk(pmk);
            }
        } else {
            let f = self.management(11, &bss.bssid, &[0, 0, 1, 0, 0, 0]);
            let a = self.ask(&f, 11).map_err(|e| format!("authentication: {}", e))?;
            if le16(&a, 28) != 0 {
                return Err(format!("authentication refused (status {})", le16(&a, 28)));
            }
        }
        wlog!("authenticated");
        let mut ask = assoc_request(bss, &access.ours);
        let ours = self.ours();
        if let Some(p) = plan {
            ask.extend_from_slice(&ht::request(&ours, p));
        }
        let f = self.management(0, &bss.bssid, &ask);
        let mut a = self.ask(&f, 1).map_err(|e| format!("association: {}", e))?;
        for _ in 0..3 {
            if le16(&a, 26) != 30 {
                break;
            }
            let ms = try_again_after(&a[30..]);
            wlog!("asked to come back in {} ms", ms);
            let until = now_ms() + ms;
            while now_ms() < until {
                self.poll();
                delay_us(200);
            }
            a = self.ask(&f, 1).map_err(|e| format!("association: {}", e))?;
        }
        if le16(&a, 26) != 0 {
            return Err(format!("association refused (status {})", le16(&a, 26)));
        }
        let (capability, aid) = (le16(&a, 24), le16(&a, 28) & 0x3FFF);
        wlog!("associated, AID {}", aid);
        let peer = match plan {
            Some(p) => {
                let peer = ht::peer(&ht::Elements::of(&a[30..]), &ours, p).ok_or("the access point left 802.11n out")?;
                wlog!("the access point: {:?}", peer);
                if p.vht && peer.vht.is_none() {
                    return Err(String::from("the access point left 802.11ac out"));
                }
                Some((p, peer))
            }
            None => None,
        };

        // Rates in 500 kb/s; the old 2.4 GHz ones are marked with bit 7.
        let mut rates: Vec<u8> = bss.rates.iter().map(|r| r & 0x7F).filter_map(|r| match r {
            2 | 4 | 11 | 22 => Some(r | 0x80),
            12 | 18 | 24 | 36 | 48 | 72 | 96 | 108 => Some(r),
            _ => None,
        }).collect();
        rates.sort();
        rates.dedup();
        if rates.is_empty() {
            rates = vec![12, 24, 48];
        }
        let wpa = access.akm.is_some();
        // May send; the handshake comes first.
        let mut flags = 1 | if wpa { 4 } else { 0 };
        let (mut ht_cap, mut longest, mut spacing, mut abilities, mut streams, mut vht_cap) = (0u32, 0u32, 0, 0, 1, 0);
        let (mut ht_rates, mut vht_rates) = (Vec::new(), [0u32; 4]);
        if let Some((p, peer)) = &peer {
            flags |= 1 << 1 | 1 << 12; // classes, 802.11n
            ht_cap = peer.ht_cap as u32;
            longest = (1 << (13 + peer.ampdu.0)) - 1;
            spacing = [0, 1, 1, 1, 2, 4, 8, 16][peer.ampdu.1 as usize];
            abilities = 1 << 3;
            streams = peer.streams as u32;
            if ht_cap & 1 != 0 {
                flags |= 1 << 16; // LDPC
            }
            if p.width >= 40 {
                flags |= 1 << 13;
                abilities |= 1 << 1;
            }
            if peer.ht_cap & (ht::HT_SGI_20 | ht::HT_SGI_40) != 0 {
                abilities |= 1 << 2;
            }
            if ht_cap & 1 << 7 != 0 {
                flags |= 1 << 15; // STBC
                abilities |= 1 << 5;
            }
            if ht_cap >> 8 & 3 != 0 {
                flags |= 1 << 15;
                abilities |= (ht_cap >> 8 & 3) << 6;
            }
            if peer.ht_rates.iter().any(|&r| r >= 8) {
                abilities |= 1; // two streams
            }
            ht_rates = peer.ht_rates.clone();
            if let Some(v) = &peer.vht {
                flags |= 1 << 25;
                if p.width == 80 {
                    flags |= 1 << 26;
                }
                vht_cap = v.cap;
                longest = longest.max((1 << (13 + (v.cap >> 23 & 7))) - 1);
                vht_rates = [v.rx.1 as u32, v.rx.0 as u32, v.tx.1 as u32, v.tx.0 as u32];
            }
        }
        let mut b = wmi_mac(&bss.bssid).to_vec();
        b.extend_from_slice(&words(&[
            0, 1, aid as u32, flags, capability as u32, 1, ht_cap, longest, spacing, abilities, streams, vht_cap,
            mode, 0, 0, rates.len() as u32, ht_rates.len() as u32,
        ]));
        ht_rates.resize(ht_rates.len().next_multiple_of(4), 0);
        rates.resize(rates.len().next_multiple_of(4), 0);
        let mut m = Vec::new();
        tlv(&mut m, TAG_PEER_ASSOC, &b);
        tlv(&mut m, TAG_ARRAY_BYTE, &rates);
        tlv(&mut m, TAG_ARRAY_BYTE, &ht_rates);
        tlv(&mut m, TAG_VHT_RATES, &words(&vht_rates));
        self.command(CMD_PEER_ASSOC, &m)?;
        let mut b = words(&[0, aid as u32]);
        b.extend_from_slice(&wmi_mac(&bss.bssid));
        self.simple_command(CMD_VDEV_UP, TAG_VDEV_UP, &b)?;
        if let Some(l) = self.link.as_mut() {
            (l.aid, l.associated, l.authorized) = (aid, true, !wpa);
        }

        // The 4-way handshake: the access point starts it.
        let end = now_ms() + 8000;
        while !self.link.as_ref().is_some_and(|l| l.authorized) {
            self.poll();
            self.handshake()?;
            if let Some(why) = self.lost.take() {
                return Err(why);
            }
            if self.crash_check() {
                return Err(String::from("the firmware crashed"));
            }
            if now_ms() > end {
                return Err(String::from(if self.link.as_ref().is_some_and(|l| l.keys.begun()) && access.akm == Some(Akm::Psk) {
                    "the handshake didn't finish (wrong password?)"
                } else {
                    "no key handshake from the access point, or it wasn't finished"
                }));
            }
            delay_us(200);
        }
        Ok(())
    }

    /// Answer the access point's key messages and install its keys.
    fn handshake(&mut self) -> Result<(), String> {
        while let Some(e) = self.eapol_rx.pop_front() {
            let Some(link) = self.link.as_mut() else { return Ok(()) };
            let bssid = link.bss.bssid;
            let Some(step) = link.keys.handle(&e) else { continue };
            wlog!("{}: {}", link.akm.map_or("", Akm::name), step.what);
            if let Some(reply) = &step.reply {
                let before = self.tx_ok + self.tx_failed;
                self.send_data(&bssid, [0x88, 0x8E], reply, step.encrypt)?;
                // Let it leave before a new key would encrypt it.
                let end = now_ms() + 50;
                while step.tk.is_some() && self.tx_ok + self.tx_failed == before && now_ms() < end {
                    self.poll();
                    delay_us(100);
                }
            }
            if let Some(tk) = step.tk {
                self.install_key(&bssid, 0, &tk, false)?;
                self.peer_command(CMD_PEER_SET_PARAM, TAG_PEER_SET_PARAM, &bssid, &[PEER_AUTHORIZE, 1])?;
            }
            if let Some((id, key)) = step.gtk {
                self.install_key(&bssid, id, &key, true)?;
                // Before the first signed frame can come: it is checked here.
                if let (Some(k), Some(l)) = (step.igtk, self.link.as_mut()) {
                    l.guard.set(k);
                }
                if let Some(l) = self.link.as_mut() {
                    l.authorized = true;
                }
            } else if let (Some(k), Some(l)) = (step.igtk, self.link.as_mut()) {
                l.guard.set(k);
            }
        }
        Ok(())
    }

    /// Ask an access point that hides its name if it is the one we want: it
    /// answers only then.
    fn check_name(&mut self, bss: &Bss) -> Result<(), String> {
        let f = self.management(4, &bss.bssid, &probe_request(&bss.ssid, bss.channel));
        for _ in 0..3 {
            self.tx_frame(&f, true, false)?;
            let end = now_ms() + 100;
            while now_ms() < end {
                self.poll();
                if self.scan_results.iter().any(|b| b.bssid == bss.bssid && b.ssid == bss.ssid) {
                    return Ok(());
                }
                delay_us(200);
            }
        }
        Err(String::from(OTHER_NAME))
    }

    /// Send a management frame, protected if the network protects them.
    fn send_mgmt(&mut self, f: &[u8]) -> Result<(), String> {
        let Some(l) = self.link.as_mut().filter(|l| l.guarded()) else { return self.tx_frame(f, true, false) };
        let n = l.guard_pn;
        l.guard_pn += 1;
        let mut f = pmf::protect(f, n);
        f.extend_from_slice(&[0; 8]); // the MIC's place
        self.tx_frame(&f, true, true)
    }

    fn install_key(&mut self, bssid: &[u8; 6], id: u8, key: &[u8], group: bool) -> Result<(), String> {
        let mut b = words(&[0]);
        b.extend_from_slice(&wmi_mac(bssid));
        b.extend_from_slice(&words(&[id as u32, group as u32, CIPHER_CCM]));
        b.extend_from_slice(&[0; 56]); // packet numbers start at 0
        b.extend_from_slice(&words(&[key.len() as u32, 0, 0]));
        let mut m = Vec::new();
        tlv(&mut m, TAG_INSTALL_KEY, &b);
        tlv(&mut m, TAG_ARRAY_BYTE, key);
        self.command(CMD_VDEV_INSTALL_KEY, &m)?;
        self.wait_event(EV_KEY_INSTALLED, 3000).map(|_| ()).map_err(|e| format!("{} key: {}", if group { "group" } else { "pairwise" }, e))
    }

    /// Leave the network, if on one.
    pub fn disconnect(&mut self, why: &str) {
        let Some(link) = self.link.as_ref() else { return };
        let (bssid, associated) = (link.bss.bssid, link.associated);
        wlog!("leaving the network ({})", why);
        if self.running {
            if associated {
                let f = self.management(12, &bssid, &3u16.to_le_bytes());
                let _ = self.send_mgmt(&f);
                delay_ms(20);
                let _ = self.simple_command(CMD_VDEV_DOWN, TAG_VDEV_DOWN, &words(&[0]));
            }
            // Only what was set up: the firmware crashes on anything else.
            if self.peer_mapped {
                let _ = self.peer_command(CMD_PEER_DELETE, TAG_PEER_DELETE, &bssid, &[]);
            }
            if self.vdev_started {
                let _ = self.simple_command(CMD_VDEV_STOP, TAG_VDEV_STOP, &words(&[0]));
                if let Err(e) = self.wait_event(EV_VDEV_STOPPED, 1000) {
                    wlog!("leaving: {}", e);
                }
            }
        }
        self.link = None;
        self.lost = None;
        (self.vdev_started, self.peer_mapped) = (false, false);
        self.eth_rx.clear();
        self.eapol_rx.clear();
        if self.running {
            self.state = String::from("ready (not connected)");
        }
    }

    /// Keep things moving (called from the network poll).
    fn service(&mut self) {
        if !self.running {
            return;
        }
        self.poll();
        if self.crash_check() {
            self.running = false;
            self.go_old("the card's firmware crashed");
            self.link = None;
            return;
        }
        if let Some(l) = self.link.as_mut().filter(|l| l.authorized) {
            if l.open_ms == 0 {
                l.open_ms = now_ms();
            }
            if l.heard == 0 && l.sent >= 3 && now_ms() - l.open_ms > 8000 {
                self.go_old("no answers arrive");
            }
        }
        if let Err(e) = self.handshake() {
            wlog!("keys: {}", e);
        }
        match self.link.as_mut().filter(|l| l.guarded()).map(|l| l.guard.tick(now_ms())) {
            Some(pmf::Do::Send(a)) => self.answers.push_back(a),
            Some(pmf::Do::Leave) => {
                self.disconnect("the access point doesn't know us any more");
                self.state = String::from("disconnected: the access point started again");
                super::wifi::rejoin();
            }
            _ => {}
        }
        while let Some(a) = self.answers.pop_front() {
            let Some(bssid) = self.link.as_ref().map(|l| l.bss.bssid) else { break };
            let f = self.management(13, &bssid, &a);
            if let Err(e) = self.send_mgmt(&f) {
                wlog!("SA Query: {}", e);
            }
        }
        if let Some(why) = self.lost.take() {
            if self.link.is_some() {
                self.disconnect(&why);
                self.state = format!("disconnected: {}", why);
            }
        }
    }

    /// The network doesn't work in the newer modes, if it was joined in one:
    /// join it the old way (on wifi.rs's thread, if it is one the PC joins by
    /// itself).
    fn go_old(&mut self, why: &str) {
        let Some(bssid) = self.link.as_ref().filter(|l| l.plan.is_some()).map(|l| l.bss.bssid) else { return };
        wlog!("{}: joining the old way", why);
        if !self.old_only.contains(&bssid) {
            self.old_only.push(bssid);
        }
        if self.running {
            self.disconnect(why);
        }
        super::wifi::rejoin();
    }

    fn transmit_eth(&mut self, eth: &[u8]) {
        let Some(link) = self.link.as_ref().filter(|l| l.authorized && self.running) else { return };
        if eth.len() < 14 {
            return;
        }
        let (wpa, dst) = (link.akm.is_some(), eth[..6].try_into().unwrap());
        match self.send_data(&dst, [eth[12], eth[13]], &eth[14..], wpa) {
            Ok(()) => if let Some(l) = self.link.as_mut() { l.sent += 1 },
            Err(_) => self.tx_failed += 1,
        }
    }

    fn link_up(&self) -> bool {
        self.running && self.link.as_ref().is_some_and(|l| l.authorized)
    }

    fn status_lines(&self) -> Vec<String> {
        let mut v = vec![format!("  Qualcomm QCA9377 (sub {:04x}:{:04x}), chip {:#x}", self.subsystem.0, self.subsystem.1, self.chip_id)];
        v.push(format!("  state: {}", self.state));
        if let Some(fw) = &self.fw {
            v.push(format!("  firmware: {}", fw.version));
        }
        if self.mac != [0; 6] {
            v.push(format!("  MAC {}, data path version {}.{}", mac_text(&self.mac), self.htt_version.0, self.htt_version.1));
        }
        if let Some(l) = &self.link {
            v.push(format!("  network '{}' ch {} {} dBm, {}, {}, AID {}, {}", l.bss.ssid_text(), l.bss.channel, l.bss.signal, ht::name(l.plan.as_ref()),
                l.akm.map_or("open", Akm::name), l.aid, if l.authorized { "link UP" } else { "joining" }));
        }
        v.push(format!("  frames: sent {} failed {}, received {} dropped {}", self.tx_ok, self.tx_failed, self.rx_data, self.rx_dropped));
        v
    }
}

/// Authentication frames of the network being joined (WPA3).
struct Authentication<'a> {
    ath: &'a mut Ath,
    bssid: [u8; 6],
}

impl sae::Air for Authentication<'_> {
    fn send(&mut self, body: &[u8]) -> Result<(), String> {
        let f = self.ath.management(11, &self.bssid, body);
        self.ath.tx_frame(&f, true, false)
    }

    fn next(&mut self, ms: u64) -> Result<Option<Vec<u8>>, String> {
        let end = now_ms() + ms;
        while now_ms() < end {
            self.ath.poll();
            while let Some(f) = self.ath.mgmt_rx.pop_front() {
                if f[0] >> 4 == 11 {
                    return Ok(Some(f[24..].to_vec()));
                }
            }
            if let Some(why) = self.ath.lost.take() {
                return Err(why);
            }
            delay_us(200);
        }
        if self.ath.crash_check() {
            return Err(String::from("the firmware crashed"));
        }
        Ok(None)
    }
}

impl super::wifi::Card for Ath {
    fn running(&self) -> bool {
        self.running
    }
    fn up(&mut self) -> Result<(), String> {
        Ath::up(self)
    }
    fn scan(&mut self) -> Result<usize, String> {
        Ath::scan(self)
    }
    fn heard(&self) -> &[Bss] {
        &self.scan_results
    }
    fn on(&self) -> Option<Vec<u8>> {
        self.link.as_ref().filter(|_| self.link_up()).map(|l| l.bss.ssid.clone())
    }
    fn channel(&self) -> Option<u8> {
        self.link.as_ref().map(|l| l.bss.channel)
    }

    fn signal(&self) -> Option<i8> {
        self.link.as_ref().filter(|_| self.link_up()).map(|l| l.signal.dbm())
    }
    fn old_only(&self) -> &[[u8; 6]] {
        &self.old_only
    }
    fn try_one(&mut self, bss: Bss, to: &Saved) -> Result<(), String> {
        self.connect_to(bss, to)
    }
    fn joined(&self) -> Option<Saved> {
        self.link.as_ref().filter(|_| self.link_up()).map(|l| l.again.clone())
    }
    fn disconnect(&mut self, why: &str) {
        Ath::disconnect(self, why)
    }
    fn forget_heard(&mut self) {
        self.scan_results.clear();
    }
    fn identity(&self) -> ([u8; 6], u64) {
        (self.mac, self.base)
    }
}

/// The terminal's WIFI command on a PC with this card; None without one.
pub fn command(args: &[&str]) -> Option<Vec<String>> {
    // Held for seconds while the card starts and joins after sleep: say so
    // rather than hold up the desktop.
    let until = now_ms() + 300;
    let mut guard = loop {
        match WIFI.try_lock() {
            Some(g) => break g,
            None if now_ms() > until => return Some(vec![String::from("  Wi-Fi is busy (starting or joining a network); try again in a few seconds.")]),
            None => core::hint::spin_loop(),
        }
    };
    let ath = guard.as_mut()?;
    let sub = args.first().map(|s| s.to_ascii_uppercase()).unwrap_or_else(|| String::from("STATUS"));
    let mut out = Vec::new();
    match sub.as_str() {
        "STATUS" => out.extend(ath.status_lines()),
        "UP" => match ath.up() {
            Ok(()) => out.push(format!("  Wi-Fi up, MAC {}", mac_text(&ath.mac))),
            Err(e) => out.push(format!("  Wi-Fi start failed: {}", e)),
        },
        "SCAN" => match ath.scan() {
            Ok(_) => super::iwlwifi::list_networks(&ath.scan_results, &mut out),
            Err(e) => out.push(format!("  Scan failed: {}", e)),
        },
        "CONNECT" | "HIDDEN" => {
            let (lines, joined) = super::wifi::from_terminal(ath, sub == "HIDDEN", &args[1..]);
            out.extend(lines);
            if let Some((mac, base)) = joined {
                drop(guard);
                attach_to_network(mac, base);
            }
        }
        "DISCONNECT" => {
            super::wifi::leave_now(ath);
            out.push(String::from("  Disconnected."));
        }
        _ => out.push(String::from("Usage: WIFI [STATUS|UP|SCAN|CONNECT <ssid> [password]|HIDDEN <ssid> [password]|DISCONNECT]")),
    }
    Some(out)
}

// ---- the network stack's view ---------------------------------------------------

static ATTACHED: AtomicBool = AtomicBool::new(false);
/// The link as last seen, for when the driver is busy.
static LINK_UP: AtomicBool = AtomicBool::new(false);

/// The first time a network is joined, the card joins the network stack.
pub(super) fn attach_to_network(mac: [u8; 6], base: u64) {
    LINK_UP.store(true, Ordering::Release);
    if !ATTACHED.swap(true, Ordering::AcqRel) {
        crate::net::network::attach_nic(alloc::boxed::Box::new(AthNic { mac, base, rx: 0, tx: 0 }));
    }
}

/// The card as a `network::Nic`. If the driver is busy (a scan or a join in
/// the terminal), a poll skips it.
struct AthNic {
    mac: [u8; 6],
    base: u64,
    rx: u64,
    tx: u64,
}

impl crate::net::network::Nic for AthNic {
    fn wireless(&self) -> bool {
        true
    }

    fn mac(&self) -> smoltcp::wire::EthernetAddress {
        smoltcp::wire::EthernetAddress(self.mac)
    }

    fn link_up(&self) -> bool {
        WIFI.try_lock().map_or(LINK_UP.load(Ordering::Acquire), |w| w.as_ref().is_some_and(|a| a.link_up()))
    }

    fn poll_rx(&mut self, out: &mut Vec<crate::drivers::net::virtio_net::PacketBuf>) {
        let Some(mut guard) = WIFI.try_lock() else { return };
        let Some(ath) = guard.as_mut() else { return };
        ath.service();
        LINK_UP.store(ath.link_up(), Ordering::Release);
        while let Some(f) = ath.eth_rx.pop_front() {
            let mut pkt = crate::drivers::net::virtio_net::PacketBuf::new();
            let n = f.len().min(crate::drivers::net::virtio_net::MTU);
            pkt.data[..n].copy_from_slice(&f[..n]);
            pkt.len = n;
            out.push(pkt);
            self.rx += 1;
        }
    }

    fn transmit(&mut self, frame: &[u8]) {
        // Busy starting or joining, for seconds: no link to send on.
        let Some(mut guard) = WIFI.try_lock() else { return };
        if let Some(ath) = guard.as_mut() {
            ath.transmit_eth(frame);
            self.tx += 1;
        }
    }

    fn room(&self) -> bool {
        // Busy starting or joining: later. Not connected: it's dropped there.
        let Some(guard) = WIFI.try_lock() else { return false };
        guard.as_ref().is_none_or(|a| !a.link_up() || (!a.tx_free.is_empty() && a.tx_ring_room()))
    }

    fn counts(&self) -> (u64, u64) {
        (self.rx, self.tx)
    }

    fn key(&self) -> u64 {
        self.base
    }

    fn kind(&self) -> &'static str {
        "ath10k"
    }

    fn detail(&self) -> String {
        let Some(guard) = WIFI.try_lock() else { return String::from("Wi-Fi (busy)") };
        let Some(ath) = guard.as_ref() else { return String::new() };
        match &ath.link {
            Some(l) => format!("Wi-Fi '{}' ch {} {} dBm, {}, sent {} failed {}, received {} dropped {}", l.bss.ssid_text(),
                l.bss.channel, l.bss.signal, ht::name(l.plan.as_ref()), ath.tx_ok, ath.tx_failed, ath.rx_data, ath.rx_dropped),
            None => format!("Wi-Fi not connected ({})", ath.state),
        }
    }
}
