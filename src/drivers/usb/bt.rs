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
//   * ACL data (connections) on its bulk endpoints: L2CAP, SDP, AVDTP and
//     the audio stream (a2dp.rs).
//
// Pairing (classic Secure Simple Pairing) is the adapter's own crypto; the
// host answers its questions. VEILOS says it has a display and yes/no
// (IO capability DisplayYesNo, MITM protection and general bonding), so a
// phone gets numeric comparison: the 6-digit code shows on the phone and in
// a notification, and BT YES / BT NO answers within 30 s. A device with
// neither (headphones) pairs "just works", which VEILOS accepts only when
// the user started the pairing (BT PAIR) or made it visible (BT VISIBLE,
// 2 minutes): nothing pairs without being asked. Settings' Bluetooth page and
// the taskbar's panel (SHELL.VSH) do the same as those commands: `view` is
// what they show, `act` what their buttons do. Link keys are kept in
// /etc/keys/bluetooth.keys and given back when a paired device reconnects
// (page scan stays on, so headphones can). BT PLAY sends the PC's sound to
// paired headphones (A2DP, a2dp.rs); other profiles (HID, phones' own)
// aren't there yet, so a phone finds nothing to talk to and leaves.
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
use core::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use spin::Mutex;

use super::xhci::{BtFound, Controller};

#[path = "a2dp.rs"]
mod a2dp;

// Command opcodes (OGF << 10 | OCF).
const OP_INQUIRY: u16 = 0x0401;
const OP_INQUIRY_CANCEL: u16 = 0x0402;
const OP_CREATE_CONNECTION: u16 = 0x0405;
const OP_DISCONNECT: u16 = 0x0406;
const OP_ACCEPT_CONNECTION: u16 = 0x0409;
const OP_REJECT_CONNECTION: u16 = 0x040A;
const OP_LINK_KEY_REPLY: u16 = 0x040B;
const OP_LINK_KEY_NEGATIVE: u16 = 0x040C;
const OP_AUTH_REQUESTED: u16 = 0x0411;
const OP_SET_ENCRYPTION: u16 = 0x0413;
const OP_REMOTE_NAME: u16 = 0x0419;
const OP_REMOTE_NAME_CANCEL: u16 = 0x041A;
const OP_IO_CAPABILITY_REPLY: u16 = 0x042B;
const OP_USER_CONFIRM_REPLY: u16 = 0x042C;
const OP_USER_CONFIRM_NEGATIVE: u16 = 0x042D;
const OP_WRITE_LOCAL_NAME: u16 = 0x0C13;
const OP_WRITE_SCAN_ENABLE: u16 = 0x0C1A;
const OP_WRITE_CLASS: u16 = 0x0C24;
const OP_WRITE_SSP_MODE: u16 = 0x0C56;
const OP_WRITE_EIR: u16 = 0x0C52;
const OP_WRITE_SC_SUPPORT: u16 = 0x0C7A;
const OP_SET_EVENT_MASK_2: u16 = 0x0C63;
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
const EV_CONNECTION_COMPLETE: u8 = 0x03;
const EV_CONNECTION_REQUEST: u8 = 0x04;
const EV_DISCONNECTION_COMPLETE: u8 = 0x05;
const EV_AUTH_COMPLETE: u8 = 0x06;
const EV_REMOTE_NAME: u8 = 0x07;
const EV_ENCRYPTION_CHANGE: u8 = 0x08;
const EV_LINK_KEY_REQUEST: u8 = 0x17;
const EV_LINK_KEY_NOTIFICATION: u8 = 0x18;
const EV_IO_CAPABILITY_REQUEST: u8 = 0x31;
const EV_IO_CAPABILITY_RESPONSE: u8 = 0x32;
const EV_USER_CONFIRM_REQUEST: u8 = 0x33;
const EV_SIMPLE_PAIRING_COMPLETE: u8 = 0x36;
const EV_NUM_COMPLETED_PACKETS: u8 = 0x13;
const EV_MODE_CHANGE: u8 = 0x14;
const EV_COMMAND_COMPLETE: u8 = 0x0E;
const EV_COMMAND_STATUS: u8 = 0x0F;
const EV_INQUIRY_RESULT_RSSI: u8 = 0x22;
const EV_EXTENDED_INQUIRY_RESULT: u8 = 0x2F;
const EV_LE_META: u8 = 0x3E;
const LE_ADVERTISING_REPORT: u8 = 0x02;

/// How long a classic inquiry runs, in 1.28 s units (8: 10.24 s).
const INQUIRY_LENGTH: u8 = 8;
/// Where only VEILOS and administrators can read them, as Wi-Fi's.
const KEYS_FILE: &str = "/etc/keys/bluetooth.keys";
/// Where they were before 2026-12-30, for any program to read.
const OLD_KEYS_FILE: &str = "/etc/bluetooth.keys";
/// How long a code waits for BT YES / BT NO, and BT VISIBLE lasts.
const CONFIRM_MS: u64 = 60_000;
const VISIBLE_MS: u64 = 120_000;
/// How long Settings and the taskbar say what went wrong.
const TROUBLE_MS: u64 = 60_000;
/// Scan enable: page scan (connectable by paired devices), plus inquiry
/// scan (discoverable) while visible.
const SCAN_PAGE: u8 = 2;
const SCAN_BOTH: u8 = 3;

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

/// ACL data bytes, the same way (a2dp.rs puts packets together).
static ACL_RX: Mutex<Rx> = Mutex::new(Rx { buf: [0; RX_SIZE], head: 0, tail: 0, dropped: 0 });

/// From xhci.rs, in its interrupt: one transfer's worth of an event.
pub fn event_bytes(_slot: u8, bytes: &[u8]) {
    rx_put(&RX, bytes);
}

/// From xhci.rs, in its interrupt: one transfer's worth of ACL data.
pub fn acl_bytes(_slot: u8, bytes: &[u8]) {
    rx_put(&ACL_RX, bytes);
}

fn rx_put(ring: &Mutex<Rx>, bytes: &[u8]) {
    let mut rx = ring.lock();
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

fn rx_take(ring: &Mutex<Rx>, out: &mut Vec<u8>) {
    x86_64::instructions::interrupts::without_interrupts(|| {
        let mut rx = ring.lock();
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
    /// Paired devices: address, name.
    paired: Vec<([u8; 6], String)>,
    /// Connected now: handle, address, encrypted.
    connections: Vec<(u16, [u8; 6], bool)>,
    /// A code waiting for BT YES / BT NO: the device, the code.
    confirm: Option<([u8; 6], u32)>,
    /// What pairing is doing (or how it ended).
    pairing: Option<String>,
    visible: bool,
    /// What the audio stream is doing (BT PLAY).
    audio: Option<String>,
    /// The device sound plays on.
    playing: Option<[u8; 6]>,
    /// The device being paired or connected (`view`), from when it is asked
    /// for until it has worked or not.
    doing: Option<([u8; 6], Doing)>,
    /// Why the last of those didn't work, for the user ("": it did), and
    /// since when.
    trouble: String,
    trouble_ms: u64,
    /// What the adapter's thread is doing, and since when (to see a stuck
    /// one).
    step: &'static str,
    step_ms: u64,
}

/// What a device is in the middle of.
#[derive(Clone, Copy, PartialEq)]
pub enum Doing {
    Pairing,
    Connecting,
}

/// Why pairing or connecting didn't work, as far as the user can do something
/// about it (the log has the rest).
#[derive(Clone, Copy, PartialEq)]
enum Fault {
    /// It didn't answer.
    Reach,
    /// Its key isn't ours any more.
    Key,
    /// The user said the codes differ, or didn't answer.
    Code,
    /// It doesn't take the sound VEILOS sends.
    Sound,
}

/// What the terminal asks the adapter's thread to do.
enum Req {
    Scan,
    Pair([u8; 6]),
    Answer(bool),
    Visible,
    Disconnect,
    /// Drop one device's connection.
    Drop([u8; 6]),
    Forget([u8; 6]),
    /// A paired device, and the SBC bit pool to aim for.
    Play([u8; 6], u8),
    Stop,
}

static INFO: Mutex<Option<Info>> = Mutex::new(None);
static REQUESTS: Mutex<Vec<Req>> = Mutex::new(Vec::new());
/// Found but not started yet (its thread starts from the hot-plug task).
static PENDING: Mutex<Vec<(Arc<Mutex<Controller>>, BtFound)>> = Mutex::new(Vec::new());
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
        *INFO.lock() = Some(Info {
            name,
            state: String::from("starting"),
            address: None,
            version: String::new(),
            scanning: false,
            found: Vec::new(),
            paired: Vec::new(),
            connections: Vec::new(),
            confirm: None,
            pairing: None,
            visible: false,
            audio: None,
            playing: None,
            doing: None,
            trouble: String::new(),
            trouble_ms: 0,
            step: "starting",
            step_ms: crate::arch::time::now_ms(),
        });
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
        let mut a = Adapter {
            ctrl,
            slot: found.slot,
            generation: found.generation,
            interface: found.interface,
            pending: Vec::new(),
            keys: Vec::new(),
            pairing_with: None,
            confirm_since: 0,
            visible_until: 0,
            remote_io: Vec::new(),
            auth_done: None,
            conn_failed: None,
            inquiry_done: false,
            named: None,
            fault: None,
            encrypted: None,
            acl_out: found.acl_out,
            link: a2dp::Link::new(),
            log_dirty: false,
        };
        a.run();
        RUNNING.store(false, Ordering::Release);
    });
}

fn request(r: Req) -> Result<(), String> {
    if !info(|i| i.state == "ready").unwrap_or(false) {
        return Err(String::from(NOT_READY));
    }
    x86_64::instructions::interrupts::without_interrupts(|| REQUESTS.lock().push(r));
    Ok(())
}

/// Start a scan (the terminal's BT SCAN).
pub fn scan() -> Result<(), String> {
    if info(|i| i.scanning).unwrap_or(false) {
        return Ok(());
    }
    not_busy()?;
    // Shown at once, though the thread may take a moment to start it.
    let ready = info(|i| {
        if i.state == "ready" {
            i.scanning = true;
            i.trouble.clear();
            i.found.clear();
        }
    });
    ready.map_or(Err(String::from(NOT_READY)), |_| request(Req::Scan))
}

const NOT_READY: &str = "No Bluetooth adapter ready";

/// One device at a time is paired or connected.
fn not_busy() -> Result<(), String> {
    match info(|i| i.doing.is_some()) {
        Some(true) => Err(String::from("Bluetooth is busy with a device: try again in a moment")),
        _ => Ok(()),
    }
}

/// Something else waits for the adapter's thread.
fn wanted() -> bool {
    x86_64::instructions::interrupts::without_interrupts(|| !REQUESTS.lock().is_empty())
}

/// A device from the last scan by its number in BT's list, or an address.
fn pick(arg: &str, from_paired: bool) -> Result<[u8; 6], String> {
    if let Ok(n) = arg.parse::<usize>() {
        let list: Vec<[u8; 6]> = if from_paired {
            info(|i| i.paired.iter().map(|p| p.0).collect()).unwrap_or_default()
        } else {
            info(|i| sorted(&i.found, SHOW_ALL.load(Ordering::Relaxed)).iter().map(|d| d.addr).collect()).unwrap_or_default()
        };
        return list.get(n.wrapping_sub(1)).copied().ok_or_else(|| format!("No device {} in the list", n));
    }
    let parts: Vec<u8> = arg.split(':').filter_map(|p| u8::from_str_radix(p, 16).ok()).collect();
    if parts.len() != 6 {
        return Err(format!("{}: a list number or an address like 01:23:45:67:89:AB", arg));
    }
    Ok([parts[5], parts[4], parts[3], parts[2], parts[1], parts[0]])
}

/// BT PAIR <n|address>: pair with a device from the last scan.
pub fn pair(arg: &str) -> Result<(), String> {
    let addr = pick(arg, false)?;
    if info(|i| i.found.iter().any(|d| d.addr == addr && d.le) && !i.found.iter().any(|d| d.addr == addr && !d.le)).unwrap_or(false) {
        return Err(String::from("That's a Bluetooth LE device: VEILOS pairs classic devices only so far"));
    }
    start(Req::Pair(addr), addr, Doing::Pairing)
}

/// Ask for something that takes a while, and show it as being done.
fn start(r: Req, addr: [u8; 6], what: Doing) -> Result<(), String> {
    not_busy()?;
    // (Before it's asked for: `finished` may be quick.)
    let ready = info(|i| {
        if i.state == "ready" {
            i.doing = Some((addr, what));
            i.trouble.clear();
        }
    });
    ready.map_or(Err(String::from(NOT_READY)), |_| request(r))
}

/// BT YES / BT NO: the answer to a pairing code.
pub fn answer(yes: bool) -> Result<(), String> {
    if info(|i| i.confirm.is_none()).unwrap_or(true) {
        return Err(String::from("No pairing code is waiting"));
    }
    request(Req::Answer(yes))
}

/// BT VISIBLE: discoverable as "VEILOS" for 2 minutes.
pub fn visible() -> Result<(), String> {
    request(Req::Visible)
}

/// BT DISCONNECT: drop every connection.
pub fn disconnect() -> Result<(), String> {
    request(Req::Disconnect)
}

/// BT PLAY <n|address>: the PC's sound to paired headphones (n: number in
/// the paired list).
pub fn play(arg: &str, bitpool: &str) -> Result<(), String> {
    let bp = if bitpool.is_empty() { a2dp::DEFAULT_BITPOOL } else { bitpool.parse::<u8>().ok().filter(|b| (2..=53).contains(b)).ok_or("the bit pool is 2 to 53")? };
    let addr = pick(arg, true)?;
    start(Req::Play(addr, bp), addr, Doing::Connecting)
}

/// BT STOP: sound back to the PC.
pub fn stop() -> Result<(), String> {
    request(Req::Stop)
}

/// BT FORGET <n|address>: unpair (n: number in the paired list).
pub fn forget(arg: &str) -> Result<(), String> {
    request(Req::Forget(pick(arg, true)?))
}

// -----| for Settings and the taskbar |-----

/// A paired device, as they show it.
#[derive(Clone, PartialEq)]
pub struct Paired {
    pub addr: String,
    pub name: String,
    pub connected: bool,
    pub playing: bool,
    pub doing: Option<Doing>,
}

/// A device around that isn't paired.
#[derive(Clone, PartialEq)]
pub struct Near {
    pub addr: String,
    /// Its name, or what it is until that's known.
    pub name: String,
    pub kind: &'static str,
    /// Something VEILOS can play sound on, as far as it says.
    pub usable: bool,
    pub doing: Option<Doing>,
}

#[derive(Clone, PartialEq)]
pub struct View {
    pub ready: bool,
    /// Not ready: why, in words.
    pub state: String,
    pub searching: bool,
    /// Pairing or connecting: nothing else can be started.
    pub busy: bool,
    /// Why the last thing asked for didn't work, or "".
    pub trouble: String,
    /// A code to compare: whose, and its six digits.
    pub code: Option<(String, String)>,
    pub paired: Vec<Paired>,
    pub near: Vec<Near>,
}

/// What there is to show; None with no adapter.
pub fn view() -> Option<View> {
    info(|i| {
        let doing = |a: &[u8; 6]| i.doing.filter(|d| d.0 == *a).map(|d| d.1);
        let called = |a: &[u8; 6]| {
            let known = i.paired.iter().find(|p| p.0 == *a).map(|p| p.1.clone()).filter(|n| !n.is_empty());
            known.or_else(|| i.found.iter().find(|d| d.addr == *a && !d.le).and_then(|d| d.name.clone())).unwrap_or_else(|| fmt_addr(a))
        };
        let mut near: Vec<Found> = i.found.iter().filter(|d| !d.le && !i.paired.iter().any(|p| p.0 == d.addr)).cloned().collect();
        // Those that can be used first; otherwise as they were found, so
        // that none moves away from under the pointer.
        near.sort_by_key(|d| !usable(d.class));
        View {
            ready: i.state == "ready",
            state: match i.state.as_str() {
                "ready" => String::new(),
                "starting" => String::from("Bluetooth is starting"),
                why => format!("VEILOS can't use this Bluetooth adapter ({})", why.trim_start_matches("not working: ")),
            },
            searching: i.scanning,
            busy: i.doing.is_some(),
            trouble: i.trouble.clone(),
            code: i.confirm.map(|(a, code)| (called(&a), format!("{:06}", code))),
            paired: i.paired.iter().map(|(a, _)| Paired {
                addr: fmt_addr(a),
                name: called(a),
                connected: i.connections.iter().any(|c| c.1 == *a),
                playing: i.playing == Some(*a),
                doing: doing(a),
            }).collect(),
            near: near.iter().map(|d| Near {
                addr: fmt_addr(&d.addr),
                name: d.name.clone().filter(|n| !n.is_empty()).unwrap_or_else(|| String::from(kind_name(d.class))),
                kind: if d.name.is_some() { kind_name(d.class) } else if i.scanning { "Asking its name" } else { "It gives no name" },
                usable: usable(d.class),
                doing: doing(&d.addr),
            }).collect(),
        }
    })
}

/// When Settings' page or the taskbar's panel was last seen to show.
static WATCHED: AtomicU64 = AtomicU64::new(0);
const WATCHED_MS: u64 = 1500;

/// They show `view` just now (called as long as they do).
pub fn watched() {
    WATCHED.store(crate::arch::time::now_ms(), Ordering::Relaxed);
}

/// A notification, unless the user sees it happen there.
fn tell(good: bool, title: &str, text: &str) {
    use crate::gui::desktop::{notify, NotifCategory};
    if crate::arch::time::now_ms() > WATCHED.load(Ordering::Relaxed) + WATCHED_MS {
        notify(if good { NotifCategory::Success } else { NotifCategory::Warning }, title, text);
    }
}

/// The name of what Bluetooth plays sound on, while it does.
pub fn playing_on() -> Option<String> {
    let addr = info(|i| i.playing).flatten()?;
    view()?.paired.into_iter().find(|p| p.addr == fmt_addr(&addr)).map(|p| p.name)
}

/// What a button of theirs does, to the device at `addr` ("" for those that
/// need none).
pub fn act(what: &str, addr: &str) -> Result<(), String> {
    match what {
        "search" => scan(),
        "pair" => pair(addr),
        "connect" => play(addr, ""),
        "disconnect" => request(Req::Drop(pick(addr, true)?)),
        "forget" => forget(addr),
        "yes" => answer(true),
        "no" => answer(false),
        _ => Err(format!("Bluetooth does nothing called \"{}\"", what)),
    }
}

/// Is a device of this class one to play sound on? Audio/video, or one that
/// doesn't say what it is.
fn usable(class: u32) -> bool {
    matches!((class >> 8) & 0x1F, 0 | 4 | 0x1F)
}

/// What a classic device is, in words (Class of Device: major class, and for
/// audio/video the minor one, bits 7:2).
fn kind_name(class: u32) -> &'static str {
    match (class >> 8) & 0x1F {
        1 => "Computer",
        2 => "Phone",
        3 => "Network access point",
        4 => match (class >> 2) & 0x3F {
            1 | 2 => "Headset",
            5 => "Speaker",
            6 => "Headphones",
            8 => "Car stereo",
            _ => "Sound or video device",
        },
        5 => "Keyboard or mouse",
        6 => "Printer or camera",
        7 => "Watch or other wearable",
        8 => "Toy",
        9 => "Health device",
        _ => "Bluetooth device",
    }
}

/// Whether the last BT listing included LE devices with no name (BT ALL),
/// so BT PAIR <n> counts in the list the user saw.
static SHOW_ALL: AtomicBool = AtomicBool::new(false);

/// Nameless LE devices: phones, watches, earbuds and trackers advertising
/// with random addresses. Crowded places have dozens; none can be paired
/// here yet, so BT leaves them out unless asked (BT ALL).
fn noise(d: &Found) -> bool {
    d.le && d.name.is_none()
}

/// The found list as BT shows it: classic devices (what BT PAIR can pair)
/// first, then named ones, strongest signal first within each.
fn sorted(found: &[Found], all: bool) -> Vec<Found> {
    let mut list: Vec<Found> = found.iter().filter(|d| all || !noise(d)).cloned().collect();
    list.sort_by_key(|d| (d.le, d.name.is_none(), core::cmp::Reverse(d.rssi.unwrap_or(-127))));
    list
}

/// The terminal's BT: the adapter, and what the last scan found (all of
/// it with `all`).
pub fn describe(all: bool) -> Vec<String> {
    SHOW_ALL.store(all, Ordering::Relaxed);
    let mut out = Vec::new();
    let Some(()) = info(|i| {
        out.push(format!("Bluetooth: {} ({})", i.name, i.state));
        if !i.version.is_empty() {
            out.push(format!("  {}", i.version));
        }
        if let Some(a) = i.address {
            out.push(format!("  address {}", fmt_addr(&a)));
        }
        if i.visible {
            out.push(String::from("  visible as VEILOS"));
        }
        if let Some((addr, code)) = i.confirm {
            out.push(format!("  PAIRING CODE {:06} for {}: type BT YES if the other device shows it, else BT NO", code, fmt_addr(&addr)));
        }
        if let Some(p) = &i.pairing {
            out.push(format!("  pairing: {}", p));
        }
        if let Some(a) = &i.audio {
            out.push(format!("  audio: {}", a));
        }
        let busy = crate::arch::time::now_ms().saturating_sub(i.step_ms);
        if busy > 3000 {
            out.push(format!("  (adapter thread: {} for {} s)", i.step, busy / 1000));
        }
        for (_, addr, enc) in &i.connections {
            let name = i.paired.iter().find(|p| p.0 == *addr).map(|p| p.1.clone()).unwrap_or_default();
            out.push(format!("  connected: {} {}{}", fmt_addr(addr), name, if *enc { " (encrypted)" } else { "" }));
        }
        if !i.paired.is_empty() {
            out.push(format!("  {} paired:", i.paired.len()));
            for (n, (addr, name)) in i.paired.iter().enumerate() {
                out.push(format!("  {:>2}. {} {}", n + 1, fmt_addr(addr), name));
            }
        }
        if i.scanning {
            out.push(String::from("  scanning (10 s)..."));
        }
        let hidden = if all { 0 } else { i.found.iter().filter(|d| noise(d)).count() };
        if !i.found.is_empty() {
            out.push(format!("  {} device(s) found (BT PAIR <number> to pair):", i.found.len() - hidden));
            for (n, d) in sorted(&i.found, all).into_iter().enumerate() {
                out.push(format!(
                    "  {:>2}. {} {} {:<24} {}{}",
                    n + 1,
                    fmt_addr(&d.addr),
                    if d.le { "LE     " } else { "classic" },
                    d.name.as_deref().unwrap_or("(no name)"),
                    if d.le { String::new() } else { class_name(d.class) },
                    d.rssi.map(|r| format!(", {} dBm", r)).unwrap_or_default()
                ));
            }
        }
        if hidden > 0 {
            out.push(format!("  ({} LE device(s) with no name not shown: BT ALL lists them)", hidden));
        }
    }) else {
        out.push(String::from("Bluetooth: no adapter"));
        return out;
    };
    // Into the log too, so a saved log shows what BT showed.
    for l in &out {
        crate::serial_println!("[BT] > {}", l);
    }
    out
}

/// What a failed pairing's status means (Bluetooth Core, Vol 1 Part F).
fn hci_status(st: u8) -> &'static str {
    match st {
        0x04 => "page timeout",
        0x05 => "authentication failure",
        0x06 => "PIN or key missing",
        0x08 => "connection timeout",
        0x13 => "the other side ended it",
        0x16 => "ended here",
        0x18 => "pairing not allowed",
        0x22 | 0x3C => "LMP response timeout",
        0x25 => "encryption mode not acceptable",
        0x29 => "pairing with unit key not supported",
        0x2F => "insufficient security",
        0x37 => "simple pairing not supported by host",
        _ => "",
    }
}

/// 32 hex digits: a link key.
fn hex16(s: &str) -> Option<[u8; 16]> {
    if s.len() != 32 {
        return None;
    }
    let mut k = [0u8; 16];
    for (i, b) in k.iter_mut().enumerate() {
        *b = u8::from_str_radix(s.get(2 * i..2 * i + 2)?, 16).ok()?;
    }
    Some(k)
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
    /// Paired devices: address, link key, key type, name.
    keys: Vec<([u8; 6], [u8; 16], u8, String)>,
    /// The device BT PAIR is pairing with.
    pairing_with: Option<[u8; 6]>,
    /// When the code now waiting was shown.
    confirm_since: u64,
    /// BT VISIBLE ends then (0: not visible).
    visible_until: u64,
    /// What each device said it can do (IO capability: 3 = no input or
    /// output, "just works").
    remote_io: Vec<([u8; 6], u8)>,
    /// The last Authentication Complete: handle, status.
    auth_done: Option<(u16, u8)>,
    /// A connection attempt that failed: address, status.
    conn_failed: Option<([u8; 6], u8)>,
    /// The inquiry a scan started has ended.
    inquiry_done: bool,
    /// The last device to answer a Remote Name Request, or fail to.
    named: Option<[u8; 6]>,
    /// Why what's being done failed, once that's known.
    fault: Option<Fault>,
    /// The last Encryption Change: handle, status.
    encrypted: Option<(u16, u8)>,
    /// The bulk-OUT endpoint for ACL data.
    acl_out: Option<u8>,
    /// L2CAP channels and the audio stream (a2dp.rs).
    link: a2dp::Link,
    /// Something happened since the log was last saved to /bt.txt.
    log_dirty: bool,
}

impl Adapter {
    fn alive(&self) -> bool {
        self.ctrl.lock().slot_alive(self.slot, self.generation)
    }

    /// Note what the thread is doing (BT shows it if it stays long).
    fn step(&self, s: &'static str) {
        let now = crate::arch::time::now_ms();
        info(|i| {
            if i.step != s {
                i.step = s;
                i.step_ms = now;
            } else if s == "idle" {
                i.step_ms = now;
            }
        });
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
        let mut beat = 0u64;
        let mut saved = 0u64;
        loop {
            let now = crate::arch::time::now_ms();
            // The kernel log to /bt.txt after anything happened (not while
            // streaming: the stick shares the USB controller), so a test's
            // log is there without saving it by hand.
            if self.log_dirty && !self.link.streaming() && now >= saved + 15_000 {
                saved = now;
                self.log_dirty = false;
                self.step("saving /bt.txt");
                let text = crate::sys::klog::text();
                if let Err(e) = crate::fs::vfs::VFS.write_file("/bt.txt", text.as_bytes()) {
                    crate::serial_println!("[BT] couldn't save /bt.txt: {:?}", e);
                }
            }
            if now >= beat {
                beat = now + 10_000;
                let (step, since) = info(|i| (i.step, i.step_ms)).unwrap_or(("?", now));
                crate::serial_println!(
                    "[BT] alive: {} ({} ms), requests {}, {}, bytes lost: events {} ACL {}",
                    step,
                    now.saturating_sub(since),
                    x86_64::instructions::interrupts::without_interrupts(|| REQUESTS.lock().len()),
                    self.link.counters(),
                    x86_64::instructions::interrupts::without_interrupts(|| RX.lock().dropped),
                    x86_64::instructions::interrupts::without_interrupts(|| ACL_RX.lock().dropped)
                );
            }
            self.step("checking the adapter");
            if !self.alive() {
                crate::serial_println!("[BT] adapter gone");
                // Sound back to the speakers; the adapter's details go,
                // unless it is already back (after sleep) and waits to start.
                crate::drivers::audio::set_bluetooth(false);
                if PENDING.lock().is_empty() {
                    x86_64::instructions::interrupts::without_interrupts(|| *INFO.lock() = None);
                }
                return;
            }
            let reqs: Vec<Req> = x86_64::instructions::interrupts::without_interrupts(|| core::mem::take(&mut *REQUESTS.lock()));
            for r in reqs {
                self.log_dirty = true;
                match r {
                    Req::Scan => {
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
                    Req::Pair(addr) => {
                        self.step("BT PAIR");
                        self.fault = None;
                        let paired = self.pair(addr);
                        // Headphones are paired to be listened to.
                        let class = info(|i| i.found.iter().find(|d| d.addr == addr && !d.le).map(|d| d.class)).flatten();
                        if paired && class.is_some_and(usable) {
                            info(|i| i.doing = Some((addr, Doing::Connecting)));
                            // Some set the stream up themselves: let them.
                            let plays = |_: &Self| info(|i| i.playing == Some(addr)).unwrap_or(false);
                            if !self.wait_until(2_000, plays) {
                                self.play(addr, a2dp::DEFAULT_BITPOOL);
                            }
                        }
                        self.finished(addr, paired);
                        self.step("BT PAIR done");
                    }
                    Req::Answer(yes) => self.answer(yes),
                    Req::Visible => {
                        if self.command(OP_WRITE_SCAN_ENABLE, &[SCAN_BOTH]).is_ok() {
                            self.visible_until = crate::arch::time::now_ms() + VISIBLE_MS;
                            info(|i| i.visible = true);
                        }
                    }
                    Req::Disconnect => {
                        let handles: Vec<u16> = info(|i| i.connections.iter().map(|c| c.0).collect()).unwrap_or_default();
                        for h in handles {
                            // Reason: remote user terminated connection.
                            let _ = self.command(OP_DISCONNECT, &[h as u8, (h >> 8) as u8, 0x13]);
                        }
                    }
                    Req::Drop(addr) => self.drop_device(addr),
                    Req::Forget(addr) => {
                        self.drop_device(addr);
                        crate::serial_println!("[BT] forgot {}", self.name_of(&addr));
                        self.keys.retain(|k| k.0 != addr);
                        self.save_keys();
                    }
                    Req::Play(addr, bitpool) => {
                        self.step("BT PLAY");
                        self.fault = None;
                        self.play(addr, bitpool);
                        self.finished(addr, true);
                    }
                    Req::Stop => self.stop_audio(),
                }
            }
            self.step("time-outs");
            self.tick();
            // Events nobody asked for (a device's name late, a connection).
            self.step("events");
            while let Some(ev) = self.next_event(0) {
                self.note(&ev);
            }
            self.step("idle");
            self.pump_acl();
            self.stream_tick();
            self.step("idle");
            // Media is due every few ms while streaming.
            sleep_ms(if self.link.streaming() { 2 } else { 20 });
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
        // Secure Simple Pairing; "VEILOS", a desktop computer (major class
        // 1, minor 1); connectable by paired devices, not discoverable.
        self.command(OP_WRITE_SSP_MODE, &[1])?;
        // Secure Connections (P-256 pairing, AES-CCM): phones expect it,
        // and some refuse the older P-192 pairing. Bluetooth 4.1 and later.
        let sc = self.command(OP_WRITE_SC_SUPPORT, &[1]).map_or(false, |r| r.first() == Some(&0));
        crate::serial_println!("[BT] secure connections {}", if sc { "on" } else { "not supported" });
        if sc {
            // Page 2: Authenticated Payload Timeout Expired (bit 23).
            let _ = self.command(OP_SET_EVENT_MASK_2, &(1u64 << 23).to_le_bytes());
        }
        let mut name = [0u8; 248];
        name[..6].copy_from_slice(b"VEILOS");
        self.command(OP_WRITE_LOCAL_NAME, &name)?;
        // The name in the inquiry reply too (AD type 0x09), so a device
        // scanning sees "VEILOS" without asking for it separately.
        let mut eir = [0u8; 241];
        eir[1..4].copy_from_slice(&[7, 0x09, 0]);
        eir[3..9].copy_from_slice(b"VEILOS");
        if self.command(OP_WRITE_EIR, &eir).map_or(true, |r| r.first() != Some(&0)) {
            crate::serial_println!("[BT] extended inquiry response not taken");
        }
        self.command(OP_WRITE_CLASS, &[0x04, 0x01, 0x00])?;
        self.command(OP_WRITE_SCAN_ENABLE, &[SCAN_PAGE])?;
        self.acl_setup();
        self.load_keys();
        Ok(())
    }

    // -----| pairing |-----

    fn load_keys(&mut self) {
        let vfs = &crate::fs::vfs::VFS;
        let old = vfs.read_file(OLD_KEYS_FILE).ok();
        let Some(text) = vfs.read_file(KEYS_FILE).ok().or_else(|| old.clone()) else { return };
        // One line per device: address, key (32 hex digits), key type, name.
        for line in String::from_utf8_lossy(&text).lines() {
            let mut f = line.splitn(4, ' ');
            let (Some(a), Some(k), Some(t)) = (f.next(), f.next(), f.next()) else { continue };
            let (Ok(addr), Some(key), Ok(kind)) = (pick(a, false), hex16(k), t.parse::<u8>()) else { continue };
            self.keys.push((addr, key, kind, String::from(f.next().unwrap_or(""))));
        }
        crate::serial_println!("[BT] {} paired device(s)", self.keys.len());
        if old.is_none() {
            self.publish_paired();
        } else if self.save_keys() {
            let _ = vfs.delete_file(OLD_KEYS_FILE);
        }
    }

    /// False if they couldn't be written.
    fn save_keys(&mut self) -> bool {
        let mut text = String::new();
        for (addr, key, kind, name) in &self.keys {
            let hex: String = key.iter().map(|b| format!("{:02x}", b)).collect();
            text += &format!("{} {} {} {}\n", fmt_addr(addr), hex, kind, name);
        }
        let vfs = &crate::fs::vfs::VFS;
        let _ = vfs.create_dir("/etc/keys");
        let saved = vfs.write_file(KEYS_FILE, text.as_bytes());
        if let Err(e) = &saved {
            crate::serial_println!("[BT] couldn't save {}: {:?}", KEYS_FILE, e);
        }
        self.publish_paired();
        saved.is_ok()
    }

    fn publish_paired(&self) {
        let list: Vec<([u8; 6], String)> = self.keys.iter().map(|k| (k.0, k.3.clone())).collect();
        info(|i| i.paired = list);
    }

    fn set_pairing(&self, s: &str) {
        crate::serial_println!("[BT] pairing: {}", s);
        info(|i| i.pairing = Some(String::from(s)));
    }

    fn name_of(&self, addr: &[u8; 6]) -> String {
        info(|i| i.found.iter().find(|d| d.addr == *addr && !d.le).and_then(|d| d.name.clone()))
            .flatten()
            .or_else(|| self.keys.iter().find(|k| k.0 == *addr).map(|k| k.3.clone()).filter(|n| !n.is_empty()))
            .unwrap_or_else(|| fmt_addr(addr))
    }

    /// Wait up to `ms` for `done`, noting events (which answer the
    /// adapter's pairing questions) and BT YES / BT NO meanwhile.
    fn wait_until(&mut self, ms: u64, done: impl Fn(&Self) -> bool) -> bool {
        let end = crate::arch::time::now_ms() + ms;
        while crate::arch::time::now_ms() < end {
            if done(self) {
                return true;
            }
            let answers: Vec<bool> = x86_64::instructions::interrupts::without_interrupts(|| {
                let mut q = REQUESTS.lock();
                let a = q.iter().filter_map(|r| if let Req::Answer(y) = r { Some(*y) } else { None }).collect();
                q.retain(|r| !matches!(r, Req::Answer(_)));
                a
            });
            for a in answers {
                self.answer(a);
            }
            self.tick();
            if !self.alive() {
                return false;
            }
            self.pump_acl();
            self.stream_tick();
            if let Some(ev) = self.next_event(if self.link.streaming() { 2 } else { 50 }) {
                self.note(&ev);
            }
        }
        done(self)
    }

    /// Time-outs: an unanswered code, the end of BT VISIBLE, old news.
    fn tick(&mut self) {
        let now = crate::arch::time::now_ms();
        info(|i| {
            if !i.trouble.is_empty() && now > i.trouble_ms + TROUBLE_MS {
                i.trouble.clear();
            }
        });
        if self.confirm_since != 0 && now > self.confirm_since + CONFIRM_MS {
            self.answer(false);
        }
        if self.visible_until != 0 && now > self.visible_until {
            self.visible_until = 0;
            let _ = self.command(OP_WRITE_SCAN_ENABLE, &[SCAN_PAGE]);
            info(|i| i.visible = false);
        }
    }

    fn answer(&mut self, yes: bool) {
        let Some((addr, _)) = info(|i| i.confirm.take()).flatten() else { return };
        self.confirm_since = 0;
        let r = self.command(if yes { OP_USER_CONFIRM_REPLY } else { OP_USER_CONFIRM_NEGATIVE }, &addr);
        crate::serial_println!("[BT] answered the code: {} ({:?})", if yes { "yes" } else { "no" }, r.as_ref().map(|r| r.first().copied()));
        if !yes {
            self.fault = Some(Fault::Code);
            self.set_pairing("refused");
        }
    }

    fn handle_of(addr: &[u8; 6]) -> Option<u16> {
        info(|i| i.connections.iter().find(|c| c.1 == *addr).map(|c| c.0)).flatten()
    }

    /// Pairing or connecting is over: say why if it didn't work. `paired`:
    /// it got as far as being paired.
    fn finished(&mut self, addr: [u8; 6], paired: bool) {
        let name = self.name_of(&addr);
        let trouble = match self.fault.take() {
            None if paired => String::new(),
            None => format!("{} couldn't be paired. Put it in pairing mode again, then try once more.", name),
            Some(Fault::Reach) if paired => format!("{} didn't answer. Is it on, near this PC, and not connected to a phone?", name),
            Some(Fault::Reach) => format!("{} didn't answer. Is it in pairing mode, and near this PC?", name),
            Some(Fault::Key) => format!("{} no longer knows this PC. Forget it here, then pair it again.", name),
            Some(Fault::Code) => format!("{} wasn't paired: nobody said that the codes match.", name),
            Some(Fault::Sound) => format!("{} is paired, but it didn't take sound from VEILOS.", name),
        };
        if !trouble.is_empty() {
            crate::serial_println!("[BT] said: {}", trouble);
            tell(false, "Bluetooth", &trouble);
        }
        info(|i| {
            i.doing = None;
            i.trouble = trouble;
            i.trouble_ms = crate::arch::time::now_ms();
        });
    }

    /// End one device's connection, its sound first.
    fn drop_device(&mut self, addr: [u8; 6]) {
        let Some(h) = Self::handle_of(&addr) else { return };
        if !self.stop_audio_on(h) {
            // Reason: remote user terminated connection.
            let _ = self.command(OP_DISCONNECT, &[h as u8, (h >> 8) as u8, 0x13]);
        }
        self.wait_until(2_000, |_| Self::handle_of(&addr).is_none());
    }

    /// A connection to `addr` (the one there is, or a new one): its handle.
    /// Three tries: a device busy with another (its own reconnect to us, a
    /// phone) often answers the next page.
    fn connect(&mut self, addr: [u8; 6], name: &str) -> Result<u16, String> {
        let mut why = String::new();
        for attempt in 1..=3 {
            if let Some(h) = Self::handle_of(&addr) {
                return Ok(h);
            }
            self.step("connecting");
            self.conn_failed = None;
            // Packet types DM/DH 1, 3, 5; page scan R1; any clock offset;
            // role switch allowed.
            let mut p = Vec::from(addr);
            p.extend_from_slice(&[0x18, 0xCC, 0x01, 0x00, 0x00, 0x00, 0x01]);
            match self.command(OP_CREATE_CONNECTION, &p) {
                Ok(_) => {
                    self.wait_until(20_000, |s| Self::handle_of(&addr).is_some() || s.conn_failed.is_some_and(|f| f.0 == addr));
                    if let Some(h) = Self::handle_of(&addr) {
                        return Ok(h);
                    }
                    why = self.conn_failed.map(|f| format!("status {:#04x} {}", f.1, hci_status(f.1))).unwrap_or_else(|| String::from("no answer"));
                    if self.conn_failed.is_none() {
                        // Still paging: stop it before trying again.
                        let _ = self.command(0x0408, &addr);
                        self.wait_until(2_000, |s| Self::handle_of(&addr).is_some() || s.conn_failed.is_some());
                    }
                }
                Err(e) => why = e,
            }
            crate::serial_println!("[BT] connect to {}, try {}: {}", name, attempt, why);
            self.set_pairing(&format!("connecting to {} (try {} failed: {})", name, attempt, why));
            self.wait_until(1_000, |_| Self::handle_of(&addr).is_some());
        }
        let handle = Self::handle_of(&addr);
        if handle.is_none() {
            self.fault = Some(Fault::Reach);
        }
        handle.ok_or_else(|| format!("couldn't connect to {} ({})", name, why))
    }

    /// A connection to a paired device, authenticated (with its key) and
    /// encrypted: its handle.
    fn secure_link(&mut self, addr: [u8; 6], name: &str) -> Result<u16, String> {
        let handle = self.connect(addr, name).map_err(|why| format!("{}: is it on, and not connected to a phone?", why))?;
        if info(|i| i.connections.iter().any(|c| c.0 == handle && c.2)).unwrap_or(false) {
            return Ok(handle); // already encrypted (it connected to us)
        }
        self.auth_done = None;
        self.command(OP_AUTH_REQUESTED, &handle.to_le_bytes())?;
        self.wait_until(CONFIRM_MS, |s| s.auth_done.is_some_and(|a| a.0 == handle) || Self::handle_of(&addr).is_none());
        match self.auth_done {
            Some((h, 0)) if h == handle => {}
            Some((_, st)) => {
                // 0x05, 0x06: it refused the key, or has none.
                self.fault = Some(if matches!(st, 0x05 | 0x06) { Fault::Key } else { Fault::Reach });
                return Err(format!("authentication failed (status {:#04x} {}): pair it again?", st, hci_status(st)));
            }
            None => {
                self.fault = Some(Fault::Reach);
                return Err(String::from("authentication: no answer"));
            }
        }
        self.encrypted = None;
        let mut p = Vec::from(handle.to_le_bytes());
        p.push(1);
        self.command(OP_SET_ENCRYPTION, &p)?;
        self.wait_until(5_000, |s| s.encrypted.is_some_and(|e| e.0 == handle));
        Ok(handle)
    }

    /// BT PAIR: connect, authenticate (pairing if there's no key), encrypt.
    /// True if it's paired then.
    fn pair(&mut self, addr: [u8; 6]) -> bool {
        let name = self.name_of(&addr);
        self.pairing_with = Some(addr);
        self.set_pairing(&format!("connecting to {}", name));
        if let Err(why) = self.connect(addr, &name) {
            self.set_pairing(&format!("{}: is it in pairing mode (and not connected to a phone)?", why));
            self.pairing_with = None;
            return false;
        }
        let Some(handle) = Self::handle_of(&addr) else {
            self.set_pairing(&format!("{} disconnected", name));
            self.pairing_with = None;
            return false;
        };
        // Found by a search that ended before it was asked its name.
        let mut name = name;
        if info(|i| i.found.iter().any(|d| d.addr == addr && !d.le && d.name.is_none())).unwrap_or(false) {
            self.ask_name(addr, |_| false);
            name = self.name_of(&addr);
        }
        self.set_pairing(&format!("pairing with {}", name));
        self.auth_done = None;
        if let Err(why) = self.command(OP_AUTH_REQUESTED, &handle.to_le_bytes()) {
            self.set_pairing(&format!("{}: {}", name, why));
            self.pairing_with = None;
            return false;
        }
        // Long enough for a code to be read and answered.
        self.wait_until(CONFIRM_MS + 15_000, |s| s.auth_done.is_some_and(|a| a.0 == handle) || Self::handle_of(&addr).is_none());
        match self.auth_done {
            Some((h, 0)) if h == handle => {
                self.encrypted = None;
                let mut p = Vec::from(handle.to_le_bytes());
                p.push(1);
                if self.command(OP_SET_ENCRYPTION, &p).is_ok() {
                    self.wait_until(5_000, |s| s.encrypted.is_some_and(|e| e.0 == handle));
                }
                self.set_pairing(&format!("paired with {}", name));
                self.step("BT PAIR: notification");
                tell(true, "Bluetooth", &format!("Paired with {}", name));
                self.step("BT PAIR: finishing");
            }
            Some((h, st)) if h == handle => self.set_pairing(&format!("{} failed (status {:#04x}: {})", name, st, hci_status(st))),
            _ => self.set_pairing(&format!("{}: no answer (disconnected or timed out)", name)),
        }
        let paired = matches!(self.auth_done, Some((h, 0)) if h == handle);
        if !paired {
            // Start the next try from nothing: drop the link and what this
            // attempt left behind.
            info(|i| i.confirm = None);
            self.confirm_since = 0;
            self.remote_io.retain(|r| r.0 != addr);
            if Self::handle_of(&addr).is_some() {
                let _ = self.command(OP_DISCONNECT, &[handle as u8, (handle >> 8) as u8, 0x13]);
            }
        }
        self.pairing_with = None;
        paired
    }

    fn scan(&mut self) -> Result<(), String> {
        // LE: active (asking for scan responses, where names often are),
        // every 60 ms for 30 ms, duplicates filtered.
        let le = self.command(OP_LE_SET_SCAN_PARAMS, &[1, 0x60, 0x00, 0x30, 0x00, 0, 0]).is_ok_and(|r| r.first() == Some(&0))
            && self.command(OP_LE_SET_SCAN_ENABLE, &[1, 1]).is_ok_and(|r| r.first() == Some(&0));
        if !le {
            crate::serial_println!("[BT] no LE scan");
        }
        // Classic: the general inquiry access code, 10.24 s, no limit. What's
        // asked for meanwhile (pairing with one just found) ends it early,
        // and sound goes on playing.
        self.inquiry_done = false;
        self.command(OP_INQUIRY, &[0x33, 0x8B, 0x9E, INQUIRY_LENGTH, 0])?;
        self.wait_until(INQUIRY_LENGTH as u64 * 1280 + 3000, |s| s.inquiry_done || wanted());
        if !self.inquiry_done {
            let _ = self.command(OP_INQUIRY_CANCEL, &[]);
        }
        if le {
            let _ = self.command(OP_LE_SET_SCAN_ENABLE, &[0, 0]);
        }
        // Classic devices that didn't say their name: ask (one at a time,
        // up to 5 s each).
        let nameless: Vec<[u8; 6]> = info(|i| i.found.iter().filter(|d| !d.le && d.name.is_none()).map(|d| d.addr).collect()).unwrap_or_default();
        for addr in nameless {
            if wanted() {
                break;
            }
            self.ask_name(addr, |_| wanted());
        }
        Ok(())
    }

    /// Ask a device its name (`note` keeps it), for 5 s or until `stop`.
    fn ask_name(&mut self, addr: [u8; 6], stop: impl Fn(&Self) -> bool) {
        let mut p = Vec::from(addr);
        p.extend_from_slice(&[1, 0, 0, 0]); // page scan R1, reserved, no clock offset
        self.named = None;
        if self.command(OP_REMOTE_NAME, &p).is_err() {
            return;
        }
        self.wait_until(5000, |s| s.named == Some(addr) || stop(s));
        if self.named != Some(addr) {
            // The adapter looks for one device at a time: a connection can't
            // be made while it still asks this one.
            let _ = self.command(OP_REMOTE_NAME_CANCEL, &addr);
        }
    }

    /// Record what an event says about devices around.
    fn note(&mut self, ev: &[u8]) {
        let p = &ev[2..];
        if !matches!(ev[0], EV_INQUIRY_RESULT | EV_INQUIRY_RESULT_RSSI | EV_EXTENDED_INQUIRY_RESULT | EV_LE_META | EV_NUM_COMPLETED_PACKETS | EV_REMOTE_NAME) {
            self.log_dirty = true;
        }
        if ev[0] == EV_REMOTE_NAME && p.len() >= 7 {
            self.named = p[1..7].try_into().ok();
        }
        match ev[0] {
            EV_INQUIRY_COMPLETE => self.inquiry_done = true,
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
                let name: String = String::from_utf8_lossy(&raw[..end]).into();
                info(|i| {
                    if let Some(d) = i.found.iter_mut().find(|d| d.addr == addr && !d.le) {
                        d.name = Some(name.clone());
                    }
                });
                // A paired device that had no name yet (one that paired
                // with us, not found by a scan).
                if let Some(k) = self.keys.iter_mut().find(|k| k.0 == addr && k.3.is_empty()) {
                    k.3 = name;
                    self.save_keys();
                }
            }
            // -----| connections and pairing |-----
            // Connection Request: address 6, class 3, link type 1 (1 ACL).
            EV_CONNECTION_REQUEST if p.len() >= 10 => {
                let addr: [u8; 6] = p[0..6].try_into().unwrap();
                let known = self.keys.iter().any(|k| k.0 == addr) || self.pairing_with == Some(addr) || self.visible_until != 0;
                if p[9] == 1 && known {
                    // Accept; it stays the central (we don't take the role).
                    let mut r = Vec::from(addr);
                    r.push(0x01);
                    let _ = self.command(OP_ACCEPT_CONNECTION, &r);
                } else {
                    // Reason 0x0F: unacceptable address (unknown, or audio
                    // links, which nothing here uses yet).
                    let mut r = Vec::from(addr);
                    r.push(0x0F);
                    let _ = self.command(OP_REJECT_CONNECTION, &r);
                    crate::serial_println!("[BT] connection from {} refused (not paired, not visible)", fmt_addr(&addr));
                }
            }
            // Connection Complete: status, handle 2, address 6, link type, encryption.
            EV_CONNECTION_COMPLETE if p.len() >= 11 => {
                let addr: [u8; 6] = p[3..9].try_into().unwrap();
                let handle = u16::from_le_bytes([p[1], p[2]]) & 0x0FFF;
                if p[0] == 0 {
                    crate::serial_println!("[BT] connected to {} (handle {:#x})", fmt_addr(&addr), handle);
                    info(|i| {
                        i.connections.retain(|c| c.1 != addr);
                        i.connections.push((handle, addr, p[10] != 0));
                    });
                } else {
                    crate::serial_println!("[BT] connection to {} failed: status {:#04x}", fmt_addr(&addr), p[0]);
                    self.conn_failed = Some((addr, p[0]));
                }
            }
            // Disconnection Complete: status, handle 2, reason.
            EV_NUM_COMPLETED_PACKETS => self.acl_completed(p),
            EV_DISCONNECTION_COMPLETE if p.len() >= 4 && p[0] == 0 => {
                let handle = u16::from_le_bytes([p[1], p[2]]) & 0x0FFF;
                crate::serial_println!("[BT] handle {:#x} disconnected (reason {:#04x} {})", handle, p[3], hci_status(p[3]));
                info(|i| i.connections.retain(|c| c.0 != handle));
                self.link_down(handle);
            }
            // Link Key Request: address. The key we keep for it, if any.
            EV_LINK_KEY_REQUEST if p.len() >= 6 => {
                let addr: [u8; 6] = p[0..6].try_into().unwrap();
                crate::serial_println!("[BT] link key asked for {}: {}", fmt_addr(&addr), if self.keys.iter().any(|k| k.0 == addr) { "have one" } else { "none" });
                match self.keys.iter().find(|k| k.0 == addr).map(|k| k.1) {
                    Some(key) => {
                        let mut r = Vec::from(addr);
                        r.extend_from_slice(&key);
                        let _ = self.command(OP_LINK_KEY_REPLY, &r);
                    }
                    None => {
                        let _ = self.command(OP_LINK_KEY_NEGATIVE, &addr);
                    }
                }
            }
            // IO Capability Request: address. Display and yes/no, no
            // out-of-band data, MITM protection with general bonding.
            EV_IO_CAPABILITY_REQUEST if p.len() >= 6 => {
                crate::serial_println!("[BT] IO capability asked; answering display yes/no, MITM + general bonding");
                let mut r = Vec::from(&p[0..6]);
                r.extend_from_slice(&[0x01, 0x00, 0x05]);
                let _ = self.command(OP_IO_CAPABILITY_REPLY, &r);
            }
            // IO Capability Response: address, capability, OOB, auth.
            EV_IO_CAPABILITY_RESPONSE if p.len() >= 9 => {
                let addr: [u8; 6] = p[0..6].try_into().unwrap();
                crate::serial_println!("[BT] remote IO capability {}, OOB {}, auth {:#04x}", p[6], p[7], p[8]);
                self.remote_io.retain(|r| r.0 != addr);
                self.remote_io.push((addr, p[6]));
            }
            // User Confirmation Request: address, the 6-digit value.
            EV_USER_CONFIRM_REQUEST if p.len() >= 10 => {
                let addr: [u8; 6] = p[0..6].try_into().unwrap();
                let code = u32::from_le_bytes([p[6], p[7], p[8], p[9]]);
                let just_works = self.remote_io.iter().any(|r| r.0 == addr && r.1 == 3);
                crate::serial_println!("[BT] confirmation asked ({})", if just_works { "just works" } else { "compare codes" });
                let asked = self.pairing_with == Some(addr) || self.visible_until != 0;
                let name = self.name_of(&addr);
                if just_works {
                    // Nothing to compare: fine if the user started this.
                    let op = if asked { OP_USER_CONFIRM_REPLY } else { OP_USER_CONFIRM_NEGATIVE };
                    let _ = self.command(op, &addr);
                    if !asked {
                        crate::serial_println!("[BT] pairing from {} refused: not asked for", name);
                    }
                } else {
                    info(|i| i.confirm = Some((addr, code)));
                    self.confirm_since = crate::arch::time::now_ms();
                    self.set_pairing(&format!("code {:06} for {}: BT YES or BT NO", code, name));
                    // The shell asks (SHELL.VSH), if its script can.
                    if !crate::vsh::shell::asks_bluetooth() {
                        crate::gui::desktop::notify(
                            crate::gui::desktop::NotifCategory::Info,
                            "Bluetooth pairing",
                            &format!("Does {} show {:06}? Type BT YES in a terminal to pair, BT NO if not.", name, code),
                        );
                    }
                }
            }
            // Simple Pairing Complete: status, address.
            EV_SIMPLE_PAIRING_COMPLETE if p.len() >= 7 => {
                let addr: [u8; 6] = p[1..7].try_into().unwrap();
                crate::serial_println!("[BT] simple pairing with {}: status {:#04x} {}", fmt_addr(&addr), p[0], hci_status(p[0]));
                if p[0] != 0 {
                    self.set_pairing(&format!("{} failed (status {:#04x})", self.name_of(&addr), p[0]));
                }
            }
            // Link Key Notification: address, key 16, key type. Kept.
            EV_LINK_KEY_NOTIFICATION if p.len() >= 23 => {
                let addr: [u8; 6] = p[0..6].try_into().unwrap();
                let key: [u8; 16] = p[6..22].try_into().unwrap();
                let name = info(|i| i.found.iter().find(|d| d.addr == addr && !d.le).and_then(|d| d.name.clone())).flatten();
                self.keys.retain(|k| k.0 != addr);
                self.keys.push((addr, key, p[22], name.clone().unwrap_or_default()));
                self.save_keys();
                crate::serial_println!("[BT] paired with {} (key type {})", fmt_addr(&addr), p[22]);
                if name.is_none() {
                    let mut r = Vec::from(addr);
                    r.extend_from_slice(&[1, 0, 0, 0]);
                    let _ = self.command(OP_REMOTE_NAME, &r);
                }
                if self.pairing_with != Some(addr) {
                    // It paired with us (BT VISIBLE).
                    let n = self.name_of(&addr);
                    tell(true, "Bluetooth", &format!("Paired with {}", n));
                    self.set_pairing(&format!("paired with {}", n));
                }
            }
            // Authentication Complete: status, handle 2.
            EV_AUTH_COMPLETE if p.len() >= 3 => {
                crate::serial_println!("[BT] authentication complete: status {:#04x}", p[0]);
                self.auth_done = Some((u16::from_le_bytes([p[1], p[2]]) & 0x0FFF, p[0]));
            }
            // Encryption Change: status, handle 2, on.
            EV_ENCRYPTION_CHANGE if p.len() >= 4 => {
                let handle = u16::from_le_bytes([p[1], p[2]]) & 0x0FFF;
                crate::serial_println!("[BT] encryption change: status {:#04x}, mode {}", p[0], p[3]);
                self.encrypted = Some((handle, p[0]));
                if p[0] == 0 {
                    info(|i| {
                        if let Some(c) = i.connections.iter_mut().find(|c| c.0 == handle) {
                            c.2 = p[3] != 0;
                        }
                    });
                }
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
            // Mode Change: status, handle 2, mode (0 active, 2 sniff),
            // interval 2.
            EV_MODE_CHANGE if p.len() >= 6 => {
                let handle = u16::from_le_bytes([p[1], p[2]]) & 0x0FFF;
                crate::serial_println!("[BT] handle {:#x}: mode {} (status {:#04x}, interval {} slots)", handle, p[3], p[0], u16::from_le_bytes([p[4], p[5]]));
                if p[0] == 0 {
                    self.link_mode(handle, p[3]);
                }
            }
            // Anything else worth knowing (not inquiry or LE results).
            // Flush Occurred: media the sink didn't take in time, dropped.
            0x11 => self.link_flushed(),
            // Read Remote Supported Features complete: status, handle, 8.
            0x0B if p.len() >= 11 => crate::serial_println!("[BT] remote features {:02x?} (EDR 2/3 Mb/s: {}/{})", &p[3..11], p[6] & 2 != 0, p[6] & 4 != 0),
            0x10 | 0x12 | 0x14..=0x16 | 0x1A..=0x1E | 0x20 | 0x21 | 0x24 | 0x27 | 0x30 => {
                crate::serial_println!("[BT] event {:#04x}: {:02x?}", ev[0], p);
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
            None if i.found.len() < 128 => i.found.push(d),
            None if !noise(&d) => {
                // Full (a crowded place): drop the weakest nameless LE one.
                if let Some(k) = (0..i.found.len()).filter(|&k| noise(&i.found[k])).min_by_key(|&k| i.found[k].rssi.unwrap_or(-127)) {
                    i.found[k] = d;
                }
            }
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
            rx_take(&RX, &mut self.pending);
            let mut acl = Vec::new();
            rx_take(&ACL_RX, &mut acl);
            if !acl.is_empty() {
                a2dp::split_acl(&mut self.link, &acl);
            }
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
    // Blocked, so that its CPU can stop its tick and sleep deeply meanwhile.
    if crate::sched::kthread::current_id() != 0 {
        crate::sched::kthread::sleep_for(ms);
        return;
    }
    let end = crate::arch::time::now_ms() + ms;
    while crate::arch::time::now_ms() < end {
        if !crate::sched::kthread::idle_yield() {
            // Idle time, for the Task Manager's CPU.
            let t0 = unsafe { core::arch::x86_64::_rdtsc() };
            x86_64::instructions::interrupts::enable_and_hlt();
            crate::sched::kthread::woke();
            crate::sched::kthread::note_idle(unsafe { core::arch::x86_64::_rdtsc() }.wrapping_sub(t0));
        }
    }
}
