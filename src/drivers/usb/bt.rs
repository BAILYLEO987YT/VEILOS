// =============================================================================
// VEILOS: Bluetooth adapters on USB (HCI over USB)
// =============================================================================
//
// A USB Bluetooth adapter (class E0, subclass 1, protocol 1; the Intel 7265
// on the test PC is 8087:0a2a) speaks the Host Controller Interface:
//   * commands go to it as class requests on its interface (xhci.rs
//     `hci_command`): opcode (u16: OGF << 10 | OCF), length, parameters;
//   * events come back on its interrupt-IN endpoint, in pieces of at most
//     the endpoint's packet size: code, length, parameters. xhci.rs runs
//     that endpoint like a keyboard's and hands the bytes to `event_bytes`
//     (in its interrupt), which keeps them in a ring until the adapter's
//     thread puts them back together;
//   * ACL data (connections) on its bulk endpoints: not used yet.
//
// The adapter's work runs on a kernel thread of its own, on an AP, whose
// waits sleep: setting up (Intel's Read Version, Reset, the address, the
// event mask, extended inquiry results) when it is found, then scans on
// request (`scan`): a classic inquiry with names (extended inquiry results
// carry them; Remote Name Request for those that don't) and a Bluetooth LE
// scan at the same time, for 10 seconds.
//
// Intel's adapters run from ROM firmware; the patch file Windows and Linux
// load at start-up (ibt-hw-*.bseq) only fixes bugs, and isn't loaded yet.
// Newer Intel adapters that boot into a bootloader needing a full firmware
// download (fw variant 0x06) are reported, not driven.

use alloc::{format, string::String, sync::Arc, vec::Vec};
use core::sync::atomic::{AtomicBool, Ordering};
use spin::Mutex;

use super::xhci::{BtFound, Controller};

// Command opcodes (OGF << 10 | OCF).
const OP_INQUIRY: u16 = 0x0401;
const OP_INQUIRY_CANCEL: u16 = 0x0402;
const OP_REMOTE_NAME: u16 = 0x0419;
const OP_SET_EVENT_MASK: u16 = 0x0C01;
const OP_RESET: u16 = 0x0C03;
const OP_WRITE_INQUIRY_MODE: u16 = 0x0C45;
const OP_READ_LOCAL_VERSION: u16 = 0x1001;
const OP_READ_BD_ADDR: u16 = 0x1009;
const OP_LE_SET_SCAN_PARAMS: u16 = 0x200B;
const OP_LE_SET_SCAN_ENABLE: u16 = 0x200C;
const OP_INTEL_READ_VERSION: u16 = 0xFC05;

// Events.
const EV_INQUIRY_COMPLETE: u8 = 0x01;
const EV_INQUIRY_RESULT: u8 = 0x02;
const EV_REMOTE_NAME: u8 = 0x07;
const EV_COMMAND_COMPLETE: u8 = 0x0E;
const EV_COMMAND_STATUS: u8 = 0x0F;
const EV_INQUIRY_RESULT_RSSI: u8 = 0x22;
const EV_EXTENDED_INQUIRY_RESULT: u8 = 0x2F;
const EV_LE_META: u8 = 0x3E;
const LE_ADVERTISING_REPORT: u8 = 0x02;

/// How long a classic inquiry runs, in 1.28 s units (8: 10.24 s).
const INQUIRY_LENGTH: u8 = 8;

// -----| event bytes from the interrupt |-----

const RX_SIZE: usize = 16384;

struct Rx {
    buf: [u8; RX_SIZE],
    head: usize,
    tail: usize,
    dropped: u64,
}

/// Event bytes, written in xhci's interrupt, read by the adapter's thread
/// (with interrupts off, so the interrupt never finds it locked).
static RX: Mutex<Rx> = Mutex::new(Rx { buf: [0; RX_SIZE], head: 0, tail: 0, dropped: 0 });

/// From xhci.rs, in its interrupt: one transfer's worth of an event.
pub fn event_bytes(_slot: u8, bytes: &[u8]) {
    let mut rx = RX.lock();
    for &b in bytes {
        let next = (rx.head + 1) % RX_SIZE;
        if next == rx.tail {
            rx.dropped += 1;
            return;
        }
        let h = rx.head;
        rx.buf[h] = b;
        rx.head = next;
    }
}

fn rx_take(out: &mut Vec<u8>) {
    x86_64::instructions::interrupts::without_interrupts(|| {
        let mut rx = RX.lock();
        while rx.tail != rx.head {
            let t = rx.tail;
            out.push(rx.buf[t]);
            rx.tail = (t + 1) % RX_SIZE;
        }
    });
}

// -----| the adapter |-----

/// A device a scan found.
#[derive(Clone)]
pub struct Found {
    pub addr: [u8; 6],
    pub le: bool,
    pub name: Option<String>,
    pub class: u32,
    pub rssi: Option<i8>,
}

/// What `describe` shows.
struct Info {
    name: String,
    state: String,
    address: Option<[u8; 6]>,
    version: String,
    scanning: bool,
    found: Vec<Found>,
}

static INFO: Mutex<Option<Info>> = Mutex::new(None);
/// Found but not started yet (its thread starts from the hot-plug task).
static PENDING: Mutex<Vec<(Arc<Mutex<Controller>>, BtFound)>> = Mutex::new(Vec::new());
/// The running adapter's thread should scan.
static SCAN: AtomicBool = AtomicBool::new(false);
static RUNNING: AtomicBool = AtomicBool::new(false);

fn info<R>(f: impl FnOnce(&mut Info) -> R) -> Option<R> {
    x86_64::instructions::interrupts::without_interrupts(|| INFO.lock().as_mut().map(f))
}

/// From xhci.rs: an adapter was set up. Its thread starts from the
/// hot-plug task (`start_pending`), once the APs are up.
pub fn attach(ctrl: Arc<Mutex<Controller>>, found: BtFound) {
    crate::serial_println!("[BT] adapter {:04x}:{:04x} on slot {}, interface {}", found.vendor, found.product, found.slot, found.interface);
    let name = if found.vendor == 0x8087 { format!("Intel {:04x}:{:04x}", found.vendor, found.product) } else { format!("{:04x}:{:04x}", found.vendor, found.product) };
    x86_64::instructions::interrupts::without_interrupts(|| {
        *INFO.lock() = Some(Info { name, state: String::from("starting"), address: None, version: String::new(), scanning: false, found: Vec::new() });
    });
    PENDING.lock().push((ctrl, found));
}

/// From the USB hot-plug task: start the thread of an adapter found since.
pub fn start_pending() {
    if PENDING.lock().is_empty() || RUNNING.load(Ordering::Acquire) {
        return;
    }
    // On an AP if there is one: the thread mostly sleeps, but setting up
    // waits on the adapter.
    let online = crate::arch::smp::CPU_ONLINE.load(Ordering::Acquire);
    let cpu = if online & !1 != 0 { 63 - (online & !1).leading_zeros() as usize } else { 0 };
    let Some((ctrl, found)) = PENDING.lock().pop() else { return };
    RUNNING.store(true, Ordering::Release);
    crate::sched::kthread::spawn_on(cpu, "bluetooth", move || {
        let mut a = Adapter { ctrl, slot: found.slot, generation: found.generation, interface: found.interface, pending: Vec::new() };
        a.run();
        RUNNING.store(false, Ordering::Release);
    });
}

/// Start a scan (the terminal's BT SCAN). False if there is no adapter
/// ready.
pub fn scan() -> bool {
    let ready = info(|i| i.state == "ready").unwrap_or(false);
    if ready {
        SCAN.store(true, Ordering::Release);
    }
    ready
}

/// The terminal's BT: the adapter, and what the last scan found.
pub fn describe() -> Vec<String> {
    let mut out = Vec::new();
    let Some(()) = info(|i| {
        out.push(format!("Bluetooth: {} ({})", i.name, i.state));
        if !i.version.is_empty() {
            out.push(format!("  {}", i.version));
        }
        if let Some(a) = i.address {
            out.push(format!("  address {}", fmt_addr(&a)));
        }
        if i.scanning {
            out.push(String::from("  scanning (10 s)..."));
        }
        if !i.found.is_empty() {
            out.push(format!("  {} device(s) found:", i.found.len()));
            let mut list = i.found.clone();
            list.sort_by_key(|d| core::cmp::Reverse(d.rssi.unwrap_or(-127)));
            for d in list {
                out.push(format!(
                    "  {} {} {:<24} {}{}",
                    fmt_addr(&d.addr),
                    if d.le { "LE     " } else { "classic" },
                    d.name.as_deref().unwrap_or("(no name)"),
                    if d.le { String::new() } else { class_name(d.class) },
                    d.rssi.map(|r| format!(", {} dBm", r)).unwrap_or_default()
                ));
            }
        }
    }) else {
        out.push(String::from("Bluetooth: no adapter"));
        return out;
    };
    out
}

/// Addresses are sent least significant byte first; shown the usual way.
fn fmt_addr(a: &[u8; 6]) -> String {
    format!("{:02X}:{:02X}:{:02X}:{:02X}:{:02X}:{:02X}", a[5], a[4], a[3], a[2], a[1], a[0])
}

/// A classic device's major class (Class of Device bits 12:8).
fn class_name(class: u32) -> String {
    String::from(match (class >> 8) & 0x1F {
        1 => "computer",
        2 => "phone",
        3 => "network",
        4 => "audio/video",
        5 => "keyboard/mouse",
        6 => "imaging",
        7 => "wearable",
        8 => "toy",
        9 => "health",
        _ => "",
    })
}

/// A name from advertising / extended inquiry data: AD structures of
/// length, type, data; 0x09 complete name, 0x08 shortened.
fn name_in(data: &[u8]) -> Option<String> {
    let mut at = 0;
    let mut short = None;
    while at < data.len() {
        let len = data[at] as usize;
        if len == 0 || at + 1 + len > data.len() {
            break;
        }
        let (kind, value) = (data[at + 1], &data[at + 2..at + 1 + len]);
        let text = || String::from_utf8_lossy(value).trim_end_matches('\0').into();
        match kind {
            0x09 => return Some(text()),
            0x08 => short = Some(text()),
            _ => {}
        }
        at += 1 + len;
    }
    short
}

struct Adapter {
    ctrl: Arc<Mutex<Controller>>,
    slot: u8,
    generation: u32,
    interface: u8,
    /// Event bytes not yet a whole event.
    pending: Vec<u8>,
}

impl Adapter {
    fn alive(&self) -> bool {
        self.ctrl.lock().slot_alive(self.slot, self.generation)
    }

    fn set_state(&self, s: &str) {
        info(|i| i.state = String::from(s));
    }

    fn run(&mut self) {
        match self.setup() {
            Ok(()) => self.set_state("ready"),
            Err(why) => {
                crate::serial_println!("[BT] setup failed: {}", why);
                self.set_state(&format!("not working: {}", why));
                return;
            }
        }
        loop {
            if !self.alive() {
                crate::serial_println!("[BT] adapter gone");
                x86_64::instructions::interrupts::without_interrupts(|| *INFO.lock() = None);
                return;
            }
            if SCAN.swap(false, Ordering::AcqRel) {
                info(|i| {
                    i.scanning = true;
                    i.found.clear();
                });
                if let Err(why) = self.scan() {
                    crate::serial_println!("[BT] scan: {}", why);
                }
                let n = info(|i| {
                    i.scanning = false;
                    i.found.len()
                })
                .unwrap_or(0);
                crate::serial_println!("[BT] scan done: {} device(s)", n);
            }
            // Events nobody asked for (a device's name late, say).
            while let Some(ev) = self.next_event(0) {
                self.note(&ev);
            }
            sleep_ms(200);
        }
    }

    fn setup(&mut self) -> Result<(), String> {
        // Whatever the adapter said before we listened.
        while self.next_event(50).is_some() {}
        let v = self.command(OP_INTEL_READ_VERSION, &[])?;
        // status, hw platform, variant, revision, fw variant, revision,
        // build number, week, year, patch number.
        if v.len() >= 10 && v[0] == 0 {
            let s = format!(
                "Intel hardware {:#04x}/{:#04x} rev {:#04x}, firmware variant {:#04x} rev {:#04x}, build {} week {} 20{:02}, patch {}",
                v[1], v[2], v[3], v[4], v[5], v[6], v[7], v[8], v[9]
            );
            crate::serial_println!("[BT] {}", s);
            info(|i| i.version = s);
            if v[4] == 0x06 {
                return Err(String::from("in its bootloader: needs a firmware download VEILOS can't do yet"));
            }
        } else {
            crate::serial_println!("[BT] not an Intel adapter, or Read Version refused ({:02x?})", &v[..v.len().min(4)]);
        }
        self.command(OP_RESET, &[])?;
        let lv = self.command(OP_READ_LOCAL_VERSION, &[])?;
        if lv.len() >= 9 && lv[0] == 0 {
            let hci = match lv[1] {
                6 => "4.0",
                7 => "4.1",
                8 => "4.2",
                9 => "5.0",
                10 => "5.1",
                11 => "5.2",
                12 => "5.3",
                13 => "5.4",
                _ => "?",
            };
            let mfr = u16::from_le_bytes([lv[4], lv[5]]);
            crate::serial_println!("[BT] Bluetooth {} (HCI version {}), manufacturer {:#06x}", hci, lv[1], mfr);
            info(|i| {
                if i.version.is_empty() {
                    i.version = format!("Bluetooth {}", hci);
                } else {
                    i.version = format!("Bluetooth {}; {}", hci, i.version);
                }
            });
        }
        let a = self.command(OP_READ_BD_ADDR, &[])?;
        if a.len() >= 7 && a[0] == 0 {
            let addr: [u8; 6] = a[1..7].try_into().unwrap();
            crate::serial_println!("[BT] address {}", fmt_addr(&addr));
            info(|i| i.address = Some(addr));
        }
        // Every event a Bluetooth 4 adapter has, LE meta included.
        self.command(OP_SET_EVENT_MASK, &0x3DBF_F807_FFFB_FFFFu64.to_le_bytes())?;
        // Inquiry results with RSSI and the device's own data (its name).
        self.command(OP_WRITE_INQUIRY_MODE, &[2])?;
        Ok(())
    }

    fn scan(&mut self) -> Result<(), String> {
        // LE: active (asking for scan responses, where names often are),
        // every 60 ms for 30 ms, duplicates filtered.
        let le = self.command(OP_LE_SET_SCAN_PARAMS, &[1, 0x60, 0x00, 0x30, 0x00, 0, 0]).is_ok_and(|r| r.first() == Some(&0))
            && self.command(OP_LE_SET_SCAN_ENABLE, &[1, 1]).is_ok_and(|r| r.first() == Some(&0));
        if !le {
            crate::serial_println!("[BT] no LE scan");
        }
        // Classic: the general inquiry access code, 10.24 s, no limit.
        self.command(OP_INQUIRY, &[0x33, 0x8B, 0x9E, INQUIRY_LENGTH, 0])?;
        let end = crate::arch::time::now_ms() + INQUIRY_LENGTH as u64 * 1280 + 3000;
        loop {
            match self.next_event(100) {
                Some(ev) if ev[0] == EV_INQUIRY_COMPLETE => break,
                Some(ev) => self.note(&ev),
                None => {}
            }
            if crate::arch::time::now_ms() > end || !self.alive() {
                let _ = self.command(OP_INQUIRY_CANCEL, &[]);
                break;
            }
        }
        if le {
            let _ = self.command(OP_LE_SET_SCAN_ENABLE, &[0, 0]);
        }
        // Classic devices that didn't say their name: ask (one at a time,
        // up to 5 s each).
        let nameless: Vec<[u8; 6]> = info(|i| i.found.iter().filter(|d| !d.le && d.name.is_none()).map(|d| d.addr).collect()).unwrap_or_default();
        for addr in nameless {
            let mut p = Vec::from(addr);
            p.extend_from_slice(&[1, 0, 0, 0]); // page scan R1, reserved, no clock offset
            if self.command(OP_REMOTE_NAME, &p).is_err() {
                continue;
            }
            let end = crate::arch::time::now_ms() + 5000;
            while crate::arch::time::now_ms() < end {
                match self.next_event(100) {
                    Some(ev) if ev[0] == EV_REMOTE_NAME && ev.len() >= 9 && ev[3..9] == addr => {
                        self.note(&ev);
                        break;
                    }
                    Some(ev) => self.note(&ev),
                    None => {}
                }
            }
        }
        Ok(())
    }

    /// Record what an event says about devices around.
    fn note(&mut self, ev: &[u8]) {
        let p = &ev[2..];
        match ev[0] {
            EV_INQUIRY_RESULT | EV_INQUIRY_RESULT_RSSI | EV_EXTENDED_INQUIRY_RESULT => {
                let n = *p.first().unwrap_or(&0) as usize;
                // n devices of 14 bytes each, one after another (as
                // controllers send them): Inquiry Result: addr 6, page scan
                // modes 3, class 3, clock offset 2. With RSSI and extended:
                // addr 6, modes 2, class 3, clock offset 2, RSSI 1; an
                // extended result is one device, then 240 bytes of its data.
                for k in 0..n {
                    let at = 1 + k * 14;
                    let Some(r) = p.get(at..at + 14) else { continue };
                    let (addr, class, rssi) = if ev[0] == EV_INQUIRY_RESULT {
                        (&r[0..6], &r[9..12], None)
                    } else {
                        (&r[0..6], &r[8..11], Some(r[13] as i8))
                    };
                    let addr: [u8; 6] = addr.try_into().unwrap();
                    let class = class[0] as u32 | (class[1] as u32) << 8 | (class[2] as u32) << 16;
                    let name = if ev[0] == EV_EXTENDED_INQUIRY_RESULT { p.get(15..).and_then(name_in) } else { None };
                    self.found(Found { addr, le: false, name, class, rssi });
                }
            }
            EV_REMOTE_NAME if p.len() >= 7 && p[0] == 0 => {
                let addr: [u8; 6] = p[1..7].try_into().unwrap();
                let raw = &p[7..];
                let end = raw.iter().position(|&b| b == 0).unwrap_or(raw.len());
                let name = String::from_utf8_lossy(&raw[..end]).into();
                info(|i| {
                    if let Some(d) = i.found.iter_mut().find(|d| d.addr == addr && !d.le) {
                        d.name = Some(name);
                    }
                });
            }
            EV_LE_META if p.first() == Some(&LE_ADVERTISING_REPORT) => {
                // n x (event type 1, address type 1, address 6, data
                // length 1, data, RSSI 1), one after another.
                let n = *p.get(1).unwrap_or(&0) as usize;
                let mut at = 2;
                for _ in 0..n {
                    let Some(h) = p.get(at..at + 9) else { break };
                    let addr: [u8; 6] = h[2..8].try_into().unwrap();
                    let len = h[8] as usize;
                    let Some(data) = p.get(at + 9..at + 9 + len) else { break };
                    let rssi = p.get(at + 9 + len).map(|&r| r as i8);
                    self.found(Found { addr, le: true, name: name_in(data), class: 0, rssi });
                    at += 10 + len;
                }
            }
            _ => {}
        }
    }

    /// Add a device, or update one already seen (a name or RSSI it didn't
    /// have).
    fn found(&self, d: Found) {
        info(|i| match i.found.iter().position(|f| f.addr == d.addr && f.le == d.le) {
            Some(k) => {
                let f = &mut i.found[k];
                if d.name.is_some() {
                    f.name = d.name;
                }
                if d.rssi.is_some() {
                    f.rssi = d.rssi;
                }
                if d.class != 0 {
                    f.class = d.class;
                }
            }
            None if i.found.len() < 64 => i.found.push(d),
            None => {}
        });
    }

    /// Send a command and wait (up to 2 s) for it to complete: Command
    /// Complete's return parameters (status first), or an empty Vec for a
    /// command acknowledged by Command Status (it completes with an event of
    /// its own). Other events meanwhile are noted.
    fn command(&mut self, op: u16, params: &[u8]) -> Result<Vec<u8>, String> {
        let mut pkt = Vec::with_capacity(3 + params.len());
        pkt.extend_from_slice(&op.to_le_bytes());
        pkt.push(params.len() as u8);
        pkt.extend_from_slice(params);
        self.ctrl.lock().hci_command(self.slot, self.interface, &pkt).map_err(|e| format!("command {:#06x}: {}", op, e))?;
        let end = crate::arch::time::now_ms() + 2000;
        while crate::arch::time::now_ms() < end {
            let Some(ev) = self.next_event(50) else { continue };
            match ev[0] {
                // Command Complete: commands allowed 1, opcode 2, return parameters.
                EV_COMMAND_COMPLETE if ev.len() >= 5 && u16::from_le_bytes([ev[3], ev[4]]) == op => return Ok(ev[5..].to_vec()),
                // Command Status: status 1, commands allowed 1, opcode 2.
                EV_COMMAND_STATUS if ev.len() >= 6 && u16::from_le_bytes([ev[4], ev[5]]) == op => {
                    return if ev[2] == 0 { Ok(Vec::new()) } else { Err(format!("command {:#06x} refused: status {:#04x}", op, ev[2])) };
                }
                _ => self.note(&ev),
            }
        }
        Err(format!("command {:#06x}: no answer", op))
    }

    /// The next whole event (code, length, parameters), waiting up to
    /// `ms`.
    fn next_event(&mut self, ms: u64) -> Option<Vec<u8>> {
        let end = crate::arch::time::now_ms() + ms;
        loop {
            // In case the controller's interrupt was missed.
            if let Some(mut c) = self.ctrl.try_lock() {
                c.process_events();
            }
            rx_take(&mut self.pending);
            if self.pending.len() >= 2 {
                let len = 2 + self.pending[1] as usize;
                if self.pending.len() >= len {
                    let ev: Vec<u8> = self.pending.drain(..len).collect();
                    return Some(ev);
                }
            }
            if crate::arch::time::now_ms() >= end {
                return None;
            }
            sleep_ms(1);
        }
    }
}

/// Give the CPU up for about `ms` (sleeping when nothing else wants it).
fn sleep_ms(ms: u64) {
    let end = crate::arch::time::now_ms() + ms;
    while crate::arch::time::now_ms() < end {
        if !crate::sched::kthread::idle_yield() {
            x86_64::instructions::interrupts::enable_and_hlt();
            crate::sched::kthread::woke();
        }
    }
}
