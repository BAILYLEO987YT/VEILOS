// -----| VEILOS Network Stack |-----
//
// Phase 13 roadmap items implemented here:
//
//   [x] TCP/IP Stack
//         IPv4 + IPv6, TCP, UDP, ICMP — via smoltcp 0.13 (no_std/alloc).
//
//   [x] VirtIO-net driver
//         PCI vendor 0x1AF4 / device 0x1000. Discovered during the existing
//         PCI scan and registered automatically. Implements smoltcp's Device
//         trait so the stack drives it directly.
//         Works out of the box with QEMU -device virtio-net-pci.
//
//   [x] Socket API  (capability-gated)
//         open_tcp()  — requires NetConnect or NetBind
//         open_udp()  — requires NetConnect
//         send_tcp(), recv_tcp(), close_socket()
//         In Security Mode every call is capability-checked.
//         In Performance Mode checks are bypassed (consistent with the rest
//         of the capability system).
//
//   [x] DHCP client
//         One per NIC (lease.rs). The main network's address is in
//         NETWORK_CONFIG, all of them in local_nets().
//
//   [x] DNS resolver
//         Drives smoltcp's DnsSocket to resolve A/AAAA records.
//         Default server: 10.0.2.3 (QEMU's built-in DNS forwarder).
//
//   [x] NTP client  (UDP stub)
//         send_ntp_query() fires a standard NTPv3 request to pool.ntp.org's
//         IP and updates NET_CLOCK_OFFSET when the response arrives.
//         Full async follow-up is a one-liner once DNS resolves the server.
//
//   [x] Firewall subsystem
//         Per-process firewall rules: allow/deny by (pid, direction,
//         protocol, port). Rules are installed by capability-holding processes
//         and evaluated before every socket open / packet send.
//
// Architecture
// ------------
//   VirtioNet  (implements smoltcp::phy::Device)
//     Sits directly on the PCI MMIO/IO region. Maintains two virtqueues:
//     receiveq (index 0) and transmitq (index 1). Buffers are carved out of
//     a statically-allocated [u8; NET_BUF_SIZE] pool.
//
//   NetworkStack  (owns smoltcp Interface + SocketSet)
//     Wraps the smoltcp Interface and a SocketSet. net_poll() must be called
//     periodically (from the timer ISR background task or a dedicated async
//     task) to drive the stack forward.
//
//   SocketTable  (process-level socket tracking)
//     Maps SocketHandle → SocketMeta (pid, protocol, state). The capability
//     checker consults this on every send/recv.
//
//   Firewall
//     Vec<FirewallRule>. Evaluated in order; first match wins. Default policy
//     is DENY for inbound, ALLOW for outbound in Security Mode; all ALLOW in
//     Performance Mode.

#![allow(dead_code)]

extern crate alloc;

use alloc::vec::Vec;
use alloc::vec;
use alloc::collections::BTreeMap;
use spin::Mutex;
use lazy_static::lazy_static;
use core::sync::atomic::{AtomicBool, AtomicI64, AtomicU64, Ordering};

use smoltcp::iface::{Config, Interface, SocketSet, SocketHandle};
use smoltcp::phy::{Device, DeviceCapabilities, Medium, RxToken, TxToken};
use smoltcp::socket::{tcp, udp, dns};
use smoltcp::time::Instant;
use smoltcp::wire::{
    IpAddress, IpCidr,
    Ipv4Address, Ipv4Cidr,
    IpEndpoint, IpListenEndpoint,
};

use crate::println;
use crate::security::capability::{Capability, CapabilityChecker};

// =====================================================================
// -----| Part 1 — Constants & Global State |-----
// =====================================================================

/// Size of the packet ring buffer pools.
const NET_BUF_SIZE:  usize = 64 * 1024; // 64 KiB total receive pool
const MTU:           usize = 1514;       // Standard Ethernet MTU

/// VirtIO-net PCI identifiers.
pub const VIRTIO_VENDOR:  u16 = 0x1AF4;
pub const VIRTIO_NET_DEV: u16 = 0x1000;

/// QEMU user-mode network defaults.
pub const QEMU_GATEWAY:    Ipv4Address = Ipv4Address::new(10, 0, 2, 2);
pub const QEMU_DNS:        Ipv4Address = Ipv4Address::new(10, 0, 2, 3);
pub const NTP_SERVER_IP:   Ipv4Address = Ipv4Address::new(193, 0, 0, 229); // pool.ntp.org

/// Offset between NTP epoch (1900) and Unix epoch (1970) in seconds.
const NTP_UNIX_OFFSET: u64 = 2_208_988_800;

/// Clock offset in milliseconds from NTP (updated on each NTP response).
static NET_CLOCK_OFFSET: AtomicI64 = AtomicI64::new(0);

/// True once the NIC has been found and the stack is live.
static NETWORK_READY: AtomicBool = AtomicBool::new(false);
/// No DHCP answer: the address is the fallback one (DHCP keeps trying).
static DHCP_FALLBACK: AtomicBool = AtomicBool::new(false);

pub fn on_fallback_address() -> bool { DHCP_FALLBACK.load(Ordering::Acquire) }

/// Where the DNS servers in use come from, for showing them: " (set)",
/// " (from DHCP)", or, with a static address and none given, QEMU's
/// " (default)".
pub fn dns_origin(set: &crate::net::netconfig::Settings) -> &'static str {
    if !set.dns.is_empty() {
        " (set)"
    } else if matches!(set.mode, crate::net::netconfig::Mode::Dhcp) || local_nets().iter().any(|n| !n.dns.is_empty()) {
        " (from DHCP)"
    } else {
        " (default; none set)"
    }
}

pub fn is_ready() -> bool { NETWORK_READY.load(Ordering::Acquire) }

/// Current network configuration (filled in by DHCP).
#[derive(Debug, Clone)]
pub struct NetworkConfig {
    pub ip:      Ipv4Cidr,
    pub gateway: Option<Ipv4Address>,
    /// The DNS servers in use (given ones, else DHCP's, else QEMU's).
    pub dns:     Vec<Ipv4Address>,
    pub lease_ms: u32,
    /// Where the address came from.
    pub source:  AddrSource,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AddrSource {
    /// None yet.
    None,
    Dhcp,
    /// No DHCP answer: a link-local one, from the MAC (DHCP keeps asking).
    Fallback,
    /// Given (netconfig).
    Static,
}

impl AddrSource {
    pub fn name(self) -> &'static str {
        match self {
            AddrSource::None => "none yet",
            AddrSource::Dhcp => "DHCP",
            AddrSource::Fallback => "no DHCP answer (fallback)",
            AddrSource::Static => "static",
        }
    }
}

impl NetworkConfig {
    const fn default() -> Self {
        Self {
            ip:      Ipv4Cidr::new(Ipv4Address::UNSPECIFIED, 0),
            gateway: None,
            dns:     Vec::new(),
            lease_ms: 0,
            source:  AddrSource::None,
        }
    }
}

lazy_static! {
    pub static ref NETWORK_CONFIG: Mutex<NetworkConfig> =
        Mutex::new(NetworkConfig::default());
}

// =====================================================================
// -----| Part 2 — VirtIO-net Packet Buffers |-----
// =====================================================================

use crate::drivers::net::virtio_net::*;

// =====================================================================
// -----| Part 3 — VirtIO-net PCI Driver |-----
// =====================================================================
//
// VirtIO-net uses a legacy PCI interface (vendor 0x1AF4, device 0x1000).
// The BAR0 I/O region is used to control the device.
//
// Simplified register map (legacy, I/O-port mapped):
//   +0x00  DeviceFeatures  u32 RO
//   +0x04  GuestFeatures   u32 RW
//   +0x08  QueueAddress    u32 RW (page number of queue, 4K pages)
//   +0x0C  QueueSize       u16 RO
//   +0x0E  QueueSelect     u16 RW
//   +0x10  QueueNotify     u16 WO
//   +0x12  DeviceStatus    u8  RW
//   +0x13  ISRStatus       u8  RO
//   +0x14  MAC[6]          u8[6]
//   +0x1A  Status          u16 RO
//
// For QEMU testing we use a simple loopback model: packets written to
// the TX queue appear in the RX queue of the same device (QEMU's
// user-mode networking translates them to host TCP/IP automatically).
//
// We implement smoltcp's Device trait with a software FIFO of PacketBufs
// so the stack can drive the NIC without needing actual DMA ring setup in
// this initial implementation.

// ---- smoltcp Device impl --------------------------------------------

// ---- Logical NIC (HAL step 7E) ----------------------------------------
//
// The network stack sees one NIC however many are bound, and each is on a
// network of its own: `LogicalNic` gives every member with a link its own
// address (lease.rs), so a cable and Wi-Fi work at the same time. The shared
// interface holds all the addresses; a frame leaves through the member whose
// address it comes from, with that member's MAC (a Wi-Fi card can't send
// with another's), and one that arrives is given the interface's.
//
// The first in order is the main one: cables before Wi-Fi, and any network
// with a way out (a gateway) before one without. The default route, the DNS
// servers and the address shown are its. A member on the same network as an
// earlier one (cable and Wi-Fi to one router) stands by: its lease is kept,
// for when the other's link drops, and its frames are left alone.
//
// A cable straight between two PCs has no DHCP server: each end takes a
// link-local address (169.254/16, as Windows does), and they can talk.

/// One physical NIC, as the logical NIC drives it: virtio-net, or Intel
/// e1000/e1000e (e1000.rs).
pub trait Nic: Send {
    fn mac(&self) -> smoltcp::wire::EthernetAddress;
    fn link_up(&self) -> bool;
    /// Wi-Fi: used when no cable will do.
    fn wireless(&self) -> bool {
        false
    }
    /// Move the frames received since the last call into `out`.
    fn poll_rx(&mut self, out: &mut Vec<PacketBuf>);
    fn transmit(&mut self, frame: &[u8]);
    /// Can it take another frame now? One given to it without room is lost.
    fn room(&self) -> bool {
        true
    }
    /// Frames received and sent so far.
    fn counts(&self) -> (u64, u64);
    /// What identifies the device for hot-removal (its BAR0).
    fn key(&self) -> u64;
    fn kind(&self) -> &'static str;
    /// Could a magic packet for its MAC wake the PC from S3?
    fn can_wake(&self) -> bool {
        false
    }
    /// Before S3: stop sending, receiving and DMA. `wake`: stay powered
    /// enough to hear a magic packet for its MAC. True: it will.
    fn suspend(&mut self, _wake: bool) -> bool {
        false
    }
    /// With no cable in: stop, but listen for one, to be turned off (D3hot).
    /// `resume` starts it again. False: it can't.
    fn rest(&mut self) -> bool {
        false
    }
    /// After S3 took its power: set it up again, without waiting for a link.
    fn resume(&mut self) -> Result<(), alloc::string::String> {
        Err(alloc::string::String::from("can't be woken yet; unusable until restart"))
    }
    /// More about its state, for NET STATUS (chip revision, PHY...).
    fn detail(&self) -> alloc::string::String {
        alloc::string::String::new()
    }
}

impl Nic for VirtioNet {
    fn mac(&self) -> smoltcp::wire::EthernetAddress {
        self.mac
    }
    fn link_up(&self) -> bool {
        VirtioNet::link_up(self)
    }
    fn poll_rx(&mut self, out: &mut Vec<PacketBuf>) {
        VirtioNet::poll_rx(self);
        out.append(&mut self.rx_queue);
    }
    fn transmit(&mut self, frame: &[u8]) {
        self.hw_transmit(frame);
    }
    fn room(&self) -> bool {
        self.tx_room()
    }
    fn counts(&self) -> (u64, u64) {
        (self.rx_count, self.tx_count)
    }
    fn key(&self) -> u64 {
        self.io_base as u64
    }
    fn kind(&self) -> &'static str {
        "virtio-net"
    }
    fn suspend(&mut self, _wake: bool) -> bool {
        self.stop();
        false
    }
    fn resume(&mut self) -> Result<(), alloc::string::String> {
        self.start_again().map_err(alloc::string::String::from)
    }
}

/// How long to wait for a DHCP server before making an address up.
const FALLBACK_MS: u64 = 5_000;

/// A network this PC is on through one of its NICs.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Net {
    pub ip: Ipv4Cidr,
    pub gateway: Option<Ipv4Address>,
    pub dns: Vec<Ipv4Address>,
    pub source: AddrSource,
    pub wired: bool,
}

/// The networks in use, the main one first (`local_nets`).
static LOCAL_NETS: Mutex<Vec<Net>> = Mutex::new(Vec::new());

/// The networks this PC is on, the main one first.
pub fn local_nets() -> Vec<Net> {
    LOCAL_NETS.lock().clone()
}

struct Member {
    nic: alloc::boxed::Box<dyn Nic>,
    mac: smoltcp::wire::EthernetAddress,
    /// Asking DHCP: while its link is up, unless it has the given address.
    lease: Option<crate::net::lease::Lease>,
    net: Option<Net>,
    /// Its address is one of the interface's (not standing by).
    in_use: bool,
    up: bool,
    /// Between `suspend_nic` and `resume_nic`: its registers aren't touched.
    asleep: bool,
    /// It is so for having no cable (`rest_nic`).
    unused: bool,
    /// The address it made up (link-local) before sleeping or losing its
    /// link: used again as soon as the link is back, while DHCP is asked.
    before: Option<Net>,
    /// Frames it had no room for yet.
    waiting: SendQueue,
}

impl Member {
    fn send(&mut self, frame: &[u8]) {
        self.waiting.push(frame);
        self.drain();
    }

    /// Give the card what waits, as far as it has room.
    fn drain(&mut self) {
        while self.waiting.len > 0 && self.nic.room() {
            let Some(f) = self.waiting.pop() else { break };
            self.nic.transmit(&f);
        }
    }
}

/// How many connections get a queue of their own (more share them).
const SEND_FLOWS: usize = 64;
/// Frames that may wait for a card; past that, new ones are dropped.
const SEND_WAITING: usize = 4096;

/// Frames waiting for room in a card's ring. TCP hands over all it may send at
/// once, a few hundred frames, which is more than a Wi-Fi card's ring holds;
/// what didn't fit used to be dropped, and each loss made TCP send everything
/// since again. Each connection has a queue, and they take turns: an upload
/// doesn't hold up the acknowledgements of a download, or a name lookup.
struct SendQueue {
    flows: Vec<alloc::collections::VecDeque<Vec<u8>>>,
    /// The flows with something in them, the next one first.
    turns: alloc::collections::VecDeque<u8>,
    len: usize,
    dropped: u64,
}

impl SendQueue {
    fn new() -> Self {
        Self { flows: Vec::new(), turns: alloc::collections::VecDeque::new(), len: 0, dropped: 0 }
    }

    /// The queue for `frame`: by address and ports (IPv4 TCP and UDP).
    fn flow(frame: &[u8]) -> usize {
        if frame.len() < 38 || frame[12..14] != [8, 0] {
            return 0;
        }
        let ports = 14 + (frame[14] & 0xF) as usize * 4;
        let mut h = 0u32;
        for &b in frame[30..34].iter().chain(frame.get(ports..ports + 4).unwrap_or(&[])) {
            h = (h ^ b as u32).wrapping_mul(0x0100_0193);
        }
        (h ^ h >> 16) as usize % SEND_FLOWS
    }

    fn push(&mut self, frame: &[u8]) {
        if self.len >= SEND_WAITING {
            self.dropped += 1;
            return;
        }
        if self.flows.is_empty() {
            self.flows.resize_with(SEND_FLOWS, alloc::collections::VecDeque::new);
        }
        let i = Self::flow(frame);
        if self.flows[i].is_empty() {
            self.turns.push_back(i as u8);
        }
        self.flows[i].push_back(frame.to_vec());
        self.len += 1;
    }

    fn pop(&mut self) -> Option<Vec<u8>> {
        let i = self.turns.pop_front()?;
        let f = self.flows[i as usize].pop_front();
        if !self.flows[i as usize].is_empty() {
            self.turns.push_back(i);
        }
        self.len -= f.is_some() as usize;
        f
    }

    fn clear(&mut self) {
        *self = Self { dropped: self.dropped, ..Self::new() };
    }
}

pub struct LogicalNic {
    members: Vec<Member>,
    /// The main member, for frames with no address of ours in them.
    main: usize,
    /// The interface's MAC: the first member's, for good.
    pub mac: smoltcp::wire::EthernetAddress,
    /// The members' networks changed: the stack takes the new addresses.
    pub changed: bool,
    /// Frames received on any member, oldest first, for smoltcp.
    pub rx_queue: alloc::collections::VecDeque<PacketBuf>,
    scratch: Vec<PacketBuf>,
    pub rx_count: u64,
}

impl LogicalNic {
    fn new(first: alloc::boxed::Box<dyn Nic>) -> Self {
        let mac = first.mac();
        let mut l = Self { members: Vec::new(), main: 0, mac, changed: false, rx_queue: alloc::collections::VecDeque::new(), scratch: Vec::new(), rx_count: 0 };
        l.push(first);
        l
    }

    fn push(&mut self, nic: alloc::boxed::Box<dyn Nic>) {
        let mac = nic.mac();
        self.members.push(Member { nic, mac, lease: None, net: None, in_use: false, up: false, asleep: false, unused: false, before: None, waiting: SendQueue::new() });
    }

    /// Add another NIC, with a network of its own.
    pub fn add_member(&mut self, nic: alloc::boxed::Box<dyn Nic>) {
        crate::serial_println!("[NET] logical NIC: member {} added ({}, MAC {})", self.members.len(), nic.kind(), nic.mac());
        self.push(nic);
    }

    /// Drop the member whose BAR0 is `key` (hot-removal), and its network.
    pub fn remove_member(&mut self, key: u64) -> bool {
        let Some(i) = self.members.iter().position(|m| m.nic.key() == key) else { return false };
        self.members.remove(i);
        self.main = 0;
        self.changed = true;
        crate::serial_println!("[NET] logical NIC: member {} removed, {} left", i, self.members.len());
        true
    }

    /// Send a magic packet (Wake-on-LAN) for `mac` on every network: six
    /// 0xFF, then the MAC 16 times, in a broadcast frame.
    fn send_magic(&mut self, mac: &[u8; 6]) {
        for m in self.members.iter_mut().filter(|m| m.up && !m.asleep) {
            let mut f = [0u8; 14 + 6 + 96];
            f[..6].fill(0xFF);
            f[6..12].copy_from_slice(&m.mac.0);
            f[12..14].copy_from_slice(&[0x08, 0x42]);
            f[14..20].fill(0xFF);
            for c in f[20..].chunks_exact_mut(6) {
                c.copy_from_slice(mac);
            }
            m.send(&f);
        }
    }

    /// Before S3: stop the member with BAR0 `key`. True: a magic packet
    /// for its MAC will wake the PC.
    fn suspend_member(&mut self, key: u64) -> bool {
        let Some(m) = self.members.iter_mut().find(|m| m.nic.key() == key) else { return false };
        // With no cable in, nothing can reach it: no need to keep it powered.
        let wanted = crate::hal::wake::wanted();
        let wake = m.nic.suspend(wanted && m.nic.link_up());
        m.asleep = true;
        wake
    }

    /// After S3: the member with BAR0 `key` again. Its link counts as down
    /// until it is seen up, and it asks for its address again: hours may
    /// have gone by.
    fn resume_member(&mut self, key: u64) -> Result<(), alloc::string::String> {
        let Some(m) = self.members.iter_mut().find(|m| m.nic.key() == key) else {
            return Err(alloc::string::String::from("not one of the network's cards"));
        };
        m.up = false;
        m.lease = None;
        let was = m.net.take();
        self.changed |= was.is_some();
        if let Some(n) = was.filter(|n| n.source == AddrSource::Fallback) {
            m.before = Some(n);
        }
        m.unused = false;
        m.nic.resume()?;
        m.asleep = false;
        Ok(())
    }

    /// Follow each member's link, and get it an address: `given` (one set
    /// by hand) for the first cable with a link, or Wi-Fi without one;
    /// DHCP's for the rest.
    fn drive_members(&mut self, now: u64, given: Option<(Ipv4Cidr, Option<Ipv4Address>)>) {
        for (i, m) in self.members.iter_mut().enumerate() {
            let up = !m.asleep && m.nic.link_up();
            if up != m.up {
                m.up = up;
                m.lease = None;
                m.waiting.clear();
                let was = m.net.take();
                self.changed |= was.is_some();
                // A link that comes back (the PC at the other end went to
                // sleep or woke) goes on with the address it had made up,
                // while DHCP is asked again, rather than after waiting.
                if let Some(n) = was.filter(|n| n.source == AddrSource::Fallback) {
                    m.before = Some(n);
                }
                crate::serial_println!("[NET] logical NIC: member {} ({}) link {}", i, m.nic.kind(), if up { "up" } else { "down" });
            }
        }
        let by_hand = given.and_then(|_| {
            let first = |wired: bool| self.members.iter().position(|m| m.up && m.nic.wireless() != wired);
            first(true).or_else(|| first(false))
        });
        let mut out = Vec::new();
        for (i, m) in self.members.iter_mut().enumerate().filter(|(_, m)| m.up) {
            let wired = !m.nic.wireless();
            if let (true, Some((ip, gateway))) = (by_hand == Some(i), given) {
                m.lease = None;
                let net = Net { ip, gateway, dns: Vec::new(), source: AddrSource::Static, wired };
                if m.net.as_ref() != Some(&net) {
                    m.net = Some(net);
                    self.changed = true;
                }
                continue;
            }
            if m.lease.is_none() {
                m.lease = Some(crate::net::lease::Lease::new(m.mac, now));
                let before = m.before.take();
                self.changed |= m.net.is_some() || before.is_some();
                m.net = before;
            }
            let lease = m.lease.as_mut().unwrap();
            match lease.poll(now, &mut out) {
                Some(crate::net::lease::Change::Got(g)) => {
                    crate::serial_println!("[NET] DHCP configured: {}/{} on member {} ({})", g.ip.address(), g.ip.prefix_len(), i, m.nic.kind());
                    m.net = Some(Net { ip: g.ip, gateway: g.gateway, dns: g.dns, source: AddrSource::Dhcp, wired });
                    self.changed = true;
                }
                Some(crate::net::lease::Change::Lost) if m.net.as_ref().is_some_and(|n| n.source == AddrSource::Dhcp) => {
                    crate::serial_println!("[NET] DHCP lease lost on member {} ({})", i, m.nic.kind());
                    m.net = None;
                    lease.since = now;
                    self.changed = true;
                }
                _ => {}
            }
            if m.net.is_none() && now.saturating_sub(lease.since) > FALLBACK_MS {
                // 169.254.1.0 to 169.254.254.255, by the MAC's last bytes.
                let ip = Ipv4Address::new(169, 254, 1 + m.mac.0[4] % 254, m.mac.0[5]);
                crate::serial_println!("[NET] no DHCP answer on member {} ({}): using {}", i, m.nic.kind(), ip);
                lease.slow_down();
                m.net = Some(Net { ip: Ipv4Cidr::new(ip, 16), gateway: None, dns: Vec::new(), source: AddrSource::Fallback, wired });
                self.changed = true;
            }
            for f in out.drain(..) {
                m.send(&f);
            }
        }
    }

    /// Which members' networks to use, the main one first; the others
    /// stand by.
    fn choose(&mut self) -> Vec<Net> {
        let mut order: Vec<usize> = (0..self.members.len()).filter(|&i| self.members[i].net.is_some()).collect();
        order.sort_by_key(|&i| {
            let n = self.members[i].net.as_ref().unwrap();
            (n.gateway.is_none(), n.source == AddrSource::Fallback, !n.wired, i)
        });
        let mut nets: Vec<Net> = Vec::new();
        self.main = order.first().copied().unwrap_or(0);
        for m in self.members.iter_mut() {
            m.in_use = false;
        }
        for i in order {
            let m = &mut self.members[i];
            let n = m.net.clone().unwrap();
            let overlaps = nets.iter().any(|o| o.ip.contains_addr(&n.ip.address()) || n.ip.contains_addr(&o.ip.address()));
            if !overlaps && nets.len() < smoltcp::config::IFACE_MAX_ADDR_COUNT {
                m.in_use = true;
                nets.push(n);
            }
        }
        nets
    }

    /// Poll every member and gather what they received.
    pub fn poll_rx(&mut self) {
        for m in self.members.iter_mut().filter(|m| !m.asleep) {
            m.nic.poll_rx(&mut self.scratch);
            m.drain();
            for mut p in self.scratch.drain(..) {
                let f = &mut p.data[..p.len];
                if f.len() < 14 {
                    continue;
                }
                let dhcps = match m.lease.as_mut() {
                    Some(l) => l.offer(f),
                    None => crate::net::lease::is_dhcp_reply(f),
                };
                if dhcps || !m.in_use {
                    continue;
                }
                // ARP about another member's address is its network's
                // business, not this one's.
                if f[12..14] == [8, 6] {
                    let ours = m.net.as_ref().map(|n| n.ip.address().octets());
                    if f.len() < 42 || ours.map_or(true, |o| f[38..42] != o) {
                        continue;
                    }
                }
                if f[..6] == m.mac.0 {
                    crate::gui::pace::traffic();
                    f[..6].copy_from_slice(&self.mac.0);
                }
                self.rx_queue.push_back(p);
            }
        }
    }

    fn transmit(&mut self, frame: &mut [u8]) {
        if frame.len() < 14 {
            return;
        }
        // To one PC, not to all: its answer is to be seen at once.
        if frame[0] & 1 == 0 {
            crate::gui::pace::traffic();
        }
        let arp = frame[12..14] == [8, 6] && frame.len() >= 42;
        let from = if arp {
            Some(&frame[28..32])
        } else if frame[12..14] == [8, 0] && frame.len() >= 34 {
            Some(&frame[26..30])
        } else {
            None
        };
        let i = from
            .and_then(|a| self.members.iter().position(|m| m.in_use && m.net.as_ref().is_some_and(|n| n.ip.address().octets() == a)))
            .unwrap_or(self.main);
        // No member: the frame is dropped, as on a cable pulled out.
        if let Some(m) = self.members.get_mut(i).filter(|m| !m.asleep) {
            frame[6..12].copy_from_slice(&m.mac.0);
            if arp {
                frame[22..28].copy_from_slice(&m.mac.0);
            }
            m.send(frame);
        }
    }

    /// One line per member, for `NET STATUS`.
    pub fn describe(&self) -> Vec<alloc::string::String> {
        let mut out = Vec::new();
        for (i, m) in self.members.iter().enumerate() {
            let (rx, tx) = m.nic.counts();
            out.push(alloc::format!(
                "  NIC {}: {} {} link {} rx {} tx {}{}",
                i, m.nic.kind(), m.nic.mac(), if m.up { "up" } else { "DOWN" }, rx, tx,
                if i == self.main && m.in_use { "  (active)" } else { "" }
            ));
            if let Some(n) = &m.net {
                out.push(alloc::format!("         {} {}/{} ({}){}", if n.wired { "cable" } else { "Wi-Fi" },
                    n.ip.address(), n.ip.prefix_len(), n.source.name(),
                    if m.in_use { "" } else { ", standing by" }));
            }
            if m.waiting.len > 0 || m.waiting.dropped > 0 {
                out.push(alloc::format!("         {} frame(s) waiting to be sent, {} dropped", m.waiting.len, m.waiting.dropped));
            }
            let detail = if m.unused {
                alloc::string::String::from("off to save power, until a cable is plugged in")
            } else if m.asleep { alloc::string::String::from("didn't come back from sleep") } else { m.nic.detail() };
            if !detail.is_empty() {
                out.push(alloc::format!("         {}", detail));
            }
        }
        out
    }
}

pub struct VirtioRxToken(Vec<u8>);
pub struct VirtioTxToken(*mut LogicalNic);

impl RxToken for VirtioRxToken {
    fn consume<R, F: FnOnce(&[u8]) -> R>(self, f: F) -> R {
        f(&self.0)
    }
}

impl TxToken for VirtioTxToken {
    fn consume<R, F: FnOnce(&mut [u8]) -> R>(self, len: usize, f: F) -> R {
        let mut buf = vec![0u8; len];
        let result = f(&mut buf);
        // SAFETY: token is valid only as long as the LogicalNic is alive;
        // enforced by the borrow structure of smoltcp's poll().
        unsafe { (*self.0).transmit(&mut buf); }
        result
    }
}

impl Device for LogicalNic {
    type RxToken<'a> = VirtioRxToken where Self: 'a;
    type TxToken<'a> = VirtioTxToken where Self: 'a;

    fn receive(&mut self, _timestamp: Instant)
        -> Option<(Self::RxToken<'_>, Self::TxToken<'_>)>
    {
        // Pop one packet from the software RX FIFO.
        let pkt = self.rx_queue.pop_front()?;
        self.rx_count += 1;
        let rx = VirtioRxToken(pkt.data[..pkt.len].to_vec());
        let tx = VirtioTxToken(self as *mut _);
        Some((rx, tx))
    }

    fn transmit(&mut self, _timestamp: Instant) -> Option<Self::TxToken<'_>> {
        Some(VirtioTxToken(self as *mut _))
    }

    fn capabilities(&self) -> DeviceCapabilities {
        let mut caps = DeviceCapabilities::default();
        caps.medium = Medium::Ethernet;
        caps.max_transmission_unit = MTU;
        caps
    }
}

// =====================================================================
// -----| Part 4 — smoltcp Interface & Socket Management |-----
// =====================================================================

/// Per-socket metadata tracked outside smoltcp.
#[derive(Debug, Clone)]
pub struct SocketMeta {
    pub pid:      u32,
    pub proto:    SocketProto,
    pub state:    SocketState,
    /// The port this socket is actually bound/listening/connected on.
    /// Populated once known (at listen/connect/bind time) — 0 until then.
    pub port:     u16,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SocketProto { Tcp, Udp }

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SocketState { Open, Connected, Listening, Closed }

/// The live network stack. Wraps smoltcp's Interface and SocketSet.
/// Must be driven by periodic net_poll() calls.
pub struct NetworkStack {
    pub iface:   Interface,
    pub sockets: SocketSet<'static>,
    pub device:  LogicalNic,
    pub socket_meta: BTreeMap<SocketHandle, SocketMeta>,
    /// Handle to the DNS socket.
    dns_handle:  Option<SocketHandle>,
    /// Active DNS query handle (returned by start_query).
    dns_query:   Option<dns::QueryHandle>,
    /// The DNS servers DHCP gave (used unless netconfig gives some).
    dhcp_dns:        Vec<Ipv4Address>,
    /// Next port `udp_bind(.., 0)` tries (IANA ephemeral range).
    next_ephemeral: u16,
    /// UDP sockets closed while datagrams were still queued: removed once
    /// those have been sent, or at the deadline (TICKS).
    closing: Vec<(SocketHandle, u64)>,
    /// TCP connections closed by their programs: kept until the FIN exchange
    /// is done (or the deadline, TICKS), so the last data isn't thrown away.
    tcp_closing: Vec<(SocketHandle, u64)>,
}

/// IANA dynamic/ephemeral port range.
const EPHEMERAL_PORTS: core::ops::RangeInclusive<u16> = 49152..=65535;

/// A port of that range to count on from. Another at every start: where the
/// last one's connections went may still have them open, and takes a new one
/// from the same port for part of the old.
pub fn some_ephemeral_port() -> u16 {
    let mut r = [0u8; 2];
    crate::security::entropy::fill(&mut r);
    EPHEMERAL_PORTS.start() + u16::from_le_bytes(r) % (EPHEMERAL_PORTS.end() - EPHEMERAL_PORTS.start())
}

/// How long a closed UDP socket may keep its queued datagrams (ms).
const UDP_CLOSE_LINGER_MS: u64 = 2000;
/// How long a closed TCP connection of the kernel's may take to end.
const TCP_CLOSE_LINGER_MS: u64 = 2000;

impl NetworkStack {
    fn new(device: LogicalNic) -> Self {
        let mac = device.mac;
        let mut config = Config::new(smoltcp::wire::HardwareAddress::Ethernet(mac));
        // Where TCP's sequence numbers come from: not to be guessed, nor the
        // same at every start (`some_ephemeral_port`).
        let mut seed = [0u8; 8];
        crate::security::entropy::fill(&mut seed);
        config.random_seed = u64::from_le_bytes(seed);

        let now = Instant::from_millis(
            crate::arch::interrupts::TICKS.load(Ordering::Relaxed) as i64
        );

        let mut device_mut = device;
        let iface = Interface::new(config, &mut device_mut, now);

        let sockets: SocketSet<'static> = SocketSet::new(Vec::new());

        Self {
            iface,
            sockets,
            device:      device_mut,
            socket_meta: BTreeMap::new(),
            dns_handle:  None,
            dns_query:       None,
            dhcp_dns:        Vec::new(),
            next_ephemeral: some_ephemeral_port(),
            closing: Vec::new(),
            tcp_closing: Vec::new(),
        }
    }

    /// Drive the smoltcp stack forward. Call this every ~10 ms.
    pub fn poll(&mut self) {
        let now = Instant::from_millis(
            crate::arch::interrupts::TICKS.load(Ordering::Relaxed) as i64
        );
        POLLED.store(now.total_millis() as u64, Ordering::Relaxed);
        self.device.poll_rx();
        // Settings changed (or read at boot): DHCP or a given address, DNS.
        let mut told = crate::net::netconfig::take_dirty();
        let given = match crate::net::netconfig::settings().mode {
            crate::net::netconfig::Mode::Static { ip, gateway } => Some((ip, gateway)),
            crate::net::netconfig::Mode::Dhcp => None,
        };
        self.device.drive_members(now.total_millis() as u64, given);
        if core::mem::take(&mut self.device.changed) {
            self.take_addresses();
            told = false;
        }
        if told {
            self.refresh_dns();
        }
        let _ = self.iface.poll(now, &mut self.device, &mut self.sockets);
        self.process_dns();
        self.reap_closing(crate::arch::interrupts::TICKS.load(Ordering::Relaxed));
        self.reap_tcp_closing(crate::arch::interrupts::TICKS.load(Ordering::Relaxed));
    }

    /// Close a TCP socket the way a program's closesocket does: what's queued
    /// still goes out, then FIN; the socket goes once that's done.
    pub fn close_tcp_gracefully(&mut self, handle: SocketHandle, deadline: u64) {
        self.sockets.get_mut::<tcp::Socket>(handle).close();
        self.tcp_closing.push((handle, deadline));
    }

    fn reap_tcp_closing(&mut self, now: u64) {
        let mut i = 0;
        while i < self.tcp_closing.len() {
            let (handle, deadline) = self.tcp_closing[i];
            let state = self.sockets.get::<tcp::Socket>(handle).state();
            if matches!(state, tcp::State::Closed | tcp::State::TimeWait) || now >= deadline {
                self.sockets.get_mut::<tcp::Socket>(handle).abort();
                self.sockets.remove(handle);
                self.tcp_closing.swap_remove(i);
            } else {
                i += 1;
            }
        }
    }

    /// The DNS servers to use: those given (netconfig), else DHCP's, else
    /// QEMU's.
    fn dns_servers(&self) -> Vec<Ipv4Address> {
        let given = crate::net::netconfig::settings().dns;
        if !given.is_empty() {
            given
        } else if !self.dhcp_dns.is_empty() {
            self.dhcp_dns.clone()
        } else {
            vec![QEMU_DNS]
        }
    }

    /// The servers changed (DHCP, or the settings): the resolver asks the
    /// new ones (it used to keep the first it was made with), and Windows
    /// programs are told (the registry).
    fn refresh_dns(&mut self) {
        let servers = self.dns_servers();
        if let Some(h) = self.dns_handle {
            let list: Vec<IpAddress> = servers.iter().map(|&a| IpAddress::Ipv4(a)).collect();
            self.sockets.get_mut::<dns::Socket>(h).update_servers(&list);
        }
        let (ip, gw) = {
            let mut cfg = NETWORK_CONFIG.lock();
            cfg.dns = servers;
            (if cfg.source == AddrSource::None { None } else { Some(cfg.ip) }, cfg.gateway)
        };
        crate::net::netconfig::publish(ip, gw, &self.dhcp_dns);
    }

    /// The members' networks changed: the interface's addresses, the default
    /// route and the DNS servers.
    fn take_addresses(&mut self) {
        let nets = self.device.choose();
        self.iface.update_ip_addrs(|addrs| {
            addrs.clear();
            for n in &nets {
                addrs.push(IpCidr::Ipv4(n.ip)).ok();
            }
        });
        self.iface.routes_mut().remove_default_ipv4_route();
        for (i, n) in nets.iter().enumerate() {
            crate::serial_println!("[NET] {} address {}/{} ({}), gateway {:?}{}", if n.wired { "cable" } else { "Wi-Fi" },
                n.ip.address(), n.ip.prefix_len(), n.source.name(), n.gateway, if i == 0 { ", the main one" } else { "" });
        }
        let main = nets.first();
        if let Some(g) = main.and_then(|n| n.gateway) {
            self.iface.routes_mut().add_default_ipv4_route(g).ok();
        }
        self.dhcp_dns = nets.iter().map(|n| &n.dns).find(|d| !d.is_empty()).cloned().unwrap_or_default();
        *NETWORK_CONFIG.lock() = match main {
            Some(n) => NetworkConfig { ip: n.ip, gateway: n.gateway, dns: Vec::new(), lease_ms: 0, source: n.source },
            None => NetworkConfig::default(),
        };
        DHCP_FALLBACK.store(main.is_some_and(|n| n.source == AddrSource::Fallback), Ordering::Release);
        NETWORK_READY.store(main.is_some(), Ordering::Release);
        *LOCAL_NETS.lock() = nets;
        self.refresh_dns();
    }

    /// The resolver's socket, made on first use (with the servers in use).
    pub fn dns_socket(&mut self) -> SocketHandle {
        if let Some(h) = self.dns_handle {
            return h;
        }
        let servers: Vec<IpAddress> = self.dns_servers().into_iter().map(IpAddress::Ipv4).collect();
        let h = self.sockets.add(dns::Socket::new(&servers, Vec::new()));
        self.dns_handle = Some(h);
        h
    }

    // ---- DNS --------------------------------------------------------

    /// Asynchronously resolve a hostname. Returns a query handle.
    /// Call check_dns(handle) on subsequent poll() ticks to get the result.
    pub fn resolve_dns(&mut self, hostname: &str) -> Option<SocketHandle> {
        // Ensure we have a DNS socket.
        let dns_handle = self.dns_socket();

        let _now = Instant::from_millis(
            crate::arch::interrupts::TICKS.load(Ordering::Relaxed) as i64
        );

        match self.sockets.get_mut::<dns::Socket>(dns_handle)
            .start_query(
                self.iface.context(),
                hostname,
                smoltcp::wire::DnsQueryType::A,
            )
        {
            Ok(query_handle) => {
                self.dns_query = Some(query_handle);
                println!("[NET] DNS query for '{}'", hostname);
                Some(dns_handle)
            }
            Err(e) => {
                println!("[NET] DNS query error: {:?}", e);
                None
            }
        }
    }

    fn process_dns(&mut self) {
        let handle = match self.dns_handle { Some(h) => h, None => return };
        let query  = match self.dns_query  { Some(q) => q, None => return };
        let sock   = self.sockets.get_mut::<dns::Socket>(handle);
        match sock.get_query_result(query) {
            Ok(addrs) => {
                for addr in addrs.iter() {
                    println!("[NET] DNS resolved: {}", addr);
                }
                self.dns_query = None; // Query complete.
            }
            Err(dns::GetQueryResultError::Pending) => {}
            Err(e) => {
                println!("[NET] DNS error: {:?}", e);
                self.dns_query = None;
            }
        }
    }

    // ---- Guest frame injection (VirtNic / hypervisor path) ----------

    /// Accept a raw Ethernet frame from a guest NIC (VirtNic) and push it
    /// into the VirtioNet driver's software RX FIFO so that smoltcp will
    /// process it on the next poll() call.
    ///
    /// This is the missing link between the hypervisor's VirtNic io_write
    /// handler and the host network stack: previously frames written by
    /// guests were silently dropped.
    pub fn inject_guest_frame(&mut self, frame: Vec<u8>) {
        if frame.len() < 14 || frame.len() > MTU {
            println!("[NET] inject_guest_frame: dropped frame of {} bytes (out of range)", frame.len());
            return;
        }
        let mut pkt = PacketBuf::new();
        let copy_len = frame.len().min(pkt.data.len());
        pkt.data[..copy_len].copy_from_slice(&frame[..copy_len]);
        pkt.len = copy_len;
        self.device.rx_queue.push_back(pkt);
        self.device.rx_count += 1;
    }

    // ---- TCP socket API --------------------------------------------

    /// Open a TCP socket bound for `pid`. Returns the SocketHandle.
    pub fn open_tcp(&mut self, pid: u32) -> NetResult<SocketHandle> {
        check_net_cap(pid, Capability::NetConnect)?;

        // The kernel's own (the mesh) are emptied and filled only once per
        // turn of the main loop, so the buffer is what limits their speed.
        // About 45 frames each: shared work has eight connections busy at
        // once, so a NIC's receive ring needs room for several (r8169.rs).
        let size = if pid == 0 { 65535 } else { 8192 };
        let rx_buf = tcp::SocketBuffer::new(vec![0u8; size]);
        let tx_buf = tcp::SocketBuffer::new(vec![0u8; size]);
        let sock   = tcp::Socket::new(rx_buf, tx_buf);
        let handle = self.sockets.add(sock);

        self.socket_meta.insert(handle, SocketMeta {
            pid, proto: SocketProto::Tcp, state: SocketState::Open, port: 0,
        });
        Ok(handle)
    }

    /// Connect a TCP socket to a remote endpoint.
    pub fn tcp_connect(
        &mut self, handle: SocketHandle,
        remote: IpEndpoint, local_port: u16,
    ) -> NetResult<()> {
        let sock = self.sockets.get_mut::<tcp::Socket>(handle);
        sock.connect(self.iface.context(), remote, local_port)
            .map_err(|_| NetError::ConnectFailed)?;
        if let Some(m) = self.socket_meta.get_mut(&handle) {
            m.state = SocketState::Connected;
            m.port  = local_port;
        }
        Ok(())
    }

    /// Listen for an incoming TCP connection on `port`.
    pub fn tcp_listen(
        &mut self, handle: SocketHandle, port: u16,
    ) -> NetResult<()> {
        let pid = self.socket_meta.get(&handle)
            .map(|m| m.pid).unwrap_or(0);
        check_net_cap(pid, Capability::NetBind)?;

        let endpoint = IpListenEndpoint { addr: None, port };
        self.sockets.get_mut::<tcp::Socket>(handle)
            .listen(endpoint)
            .map_err(|_| NetError::BindFailed)?;
        if let Some(m) = self.socket_meta.get_mut(&handle) {
            m.state = SocketState::Listening;
            m.port  = port;
        }
        println!("[NET] TCP listening on port {}", port);
        Ok(())
    }

    /// Send data over a TCP socket.
    pub fn tcp_send(&mut self, handle: SocketHandle, data: &[u8]) -> NetResult<usize> {
        let (pid, port) = self.socket_meta.get(&handle).map(|m| (m.pid, m.port)).unwrap_or((0, 0));
        check_firewall(pid, Direction::Outbound, SocketProto::Tcp, port)?;

        let sock   = self.sockets.get_mut::<tcp::Socket>(handle);
        let sent   = sock.send_slice(data).map_err(|_| NetError::SendFailed)?;
        Ok(sent)
    }

    /// Receive data from a TCP socket.
    pub fn tcp_recv(&mut self, handle: SocketHandle, buf: &mut [u8]) -> NetResult<usize> {
        let (pid, port) = self.socket_meta.get(&handle).map(|m| (m.pid, m.port)).unwrap_or((0, 0));
        check_firewall(pid, Direction::Inbound, SocketProto::Tcp, port)?;

        let sock = self.sockets.get_mut::<tcp::Socket>(handle);
        let n    = sock.recv_slice(buf).map_err(|_| NetError::RecvFailed)?;
        Ok(n)
    }

    /// Non-blocking check: does this TCP socket currently have data buffered
    /// and ready to read? Used by simple request/response servers (DFS,
    /// exec) that poll a listening socket each tick rather than blocking.
    pub fn tcp_can_recv(&mut self, handle: SocketHandle) -> bool {
        self.sockets.get_mut::<tcp::Socket>(handle).can_recv()
    }

    /// True once the connection has actually completed its handshake and
    /// data can be sent. tcp_connect() only *initiates* the handshake —
    /// completing it needs repeated poll() calls, so callers that connect
    /// and immediately try to send must wait for this first.
    pub fn tcp_may_send(&mut self, handle: SocketHandle) -> bool {
        self.sockets.get_mut::<tcp::Socket>(handle).may_send()
    }

    /// Abort the connection when what it sent goes unacknowledged for
    /// `ms` (the other end is gone: no reset will come from a machine that
    /// was switched off).
    pub fn tcp_set_timeout(&mut self, handle: SocketHandle, ms: u64) {
        self.sockets.get_mut::<tcp::Socket>(handle).set_timeout(Some(smoltcp::time::Duration::from_millis(ms)));
    }

    /// False once the socket has closed or failed (e.g. connection refused,
    /// reset, or timed out) — used to bail out of a wait loop early instead
    /// of spinning until an outer timeout.
    pub fn tcp_is_active(&mut self, handle: SocketHandle) -> bool {
        self.sockets.get_mut::<tcp::Socket>(handle).is_active()
    }

    /// Nothing more to send: FIN, once what's queued has gone. It can still
    /// receive.
    pub fn tcp_finish(&mut self, handle: SocketHandle) {
        self.sockets.get_mut::<tcp::Socket>(handle).close();
    }

    /// Raw TCP state (Listen, SynReceived, Established, etc.) — for
    /// diagnosing exactly where a connection attempt is getting stuck.
    pub fn tcp_state(&mut self, handle: SocketHandle) -> tcp::State {
        self.sockets.get_mut::<tcp::Socket>(handle).state()
    }

    /// The remote endpoint this socket is/was connected to, if any —
    /// lets us directly identify who a listener actually accepted a
    /// connection from, rather than inferring it from timing alone.
    pub fn tcp_remote_endpoint(&mut self, handle: SocketHandle) -> Option<IpEndpoint> {
        self.sockets.get_mut::<tcp::Socket>(handle).remote_endpoint()
    }

    /// Bytes still sitting in the send buffer, not yet transmitted. Needed
    /// because close_socket() destroys the socket immediately — calling it
    /// right after tcp_send() (which only queues data) throws away
    /// anything that hasn't actually made it onto the wire yet. Callers
    /// should wait for this to reach 0 before closing.
    pub fn tcp_send_queue_len(&mut self, handle: SocketHandle) -> usize {
        self.sockets.get_mut::<tcp::Socket>(handle).send_queue()
    }

    /// Close a socket and remove it from the tracking table.
    pub fn close_socket(&mut self, handle: SocketHandle) {
        // A UDP send only queues the datagram; it goes out on a later poll
        // (after ARP, the first time). Removing the socket now would drop it,
        // which is why one-shot senders (PING, NTP, mesh broadcasts) never
        // got anything out. Let it drain first.
        let is_udp = matches!(self.socket_meta.get(&handle), Some(m) if m.proto == SocketProto::Udp);
        if is_udp && self.sockets.get::<udp::Socket>(handle).send_queue() > 0 {
            self.socket_meta.remove(&handle);
            let deadline = crate::arch::interrupts::TICKS.load(Ordering::Relaxed) + UDP_CLOSE_LINGER_MS;
            self.closing.push((handle, deadline));
            return;
        }
        if let Some(m) = self.socket_meta.get(&handle) {
            match m.proto {
                SocketProto::Tcp => {
                    // Say goodbye first (FIN): the other end, and any PC
                    // passing the connection along, frees its side at once.
                    self.socket_meta.remove(&handle);
                    let deadline = crate::arch::interrupts::TICKS.load(Ordering::Relaxed) + TCP_CLOSE_LINGER_MS;
                    self.close_tcp_gracefully(handle, deadline);
                    return;
                }
                SocketProto::Udp => {
                    self.sockets.get_mut::<udp::Socket>(handle).close();
                }
            }
        }
        self.socket_meta.remove(&handle);
        self.sockets.remove(handle);
    }

    // ---- UDP socket API --------------------------------------------

    /// Open a UDP socket for `pid`.
    pub fn open_udp(&mut self, pid: u32) -> NetResult<SocketHandle> {
        check_net_cap(pid, Capability::NetConnect)?;

        let rx_meta = udp::PacketMetadata::EMPTY;
        let tx_meta = udp::PacketMetadata::EMPTY;
        // 32 packet slots (was 16) — cheap insurance against buffer
        // exhaustion; the real fix was removing the code that used to blast
        // ~20 sends per call into this socket (see send_lan_announcement).
        let rx_buf  = udp::PacketBuffer::new(vec![rx_meta; 32], vec![0u8; 8192]);
        let tx_buf  = udp::PacketBuffer::new(vec![tx_meta; 32], vec![0u8; 8192]);
        let sock    = udp::Socket::new(rx_buf, tx_buf);
        let handle  = self.sockets.add(sock);

        self.socket_meta.insert(handle, SocketMeta {
            pid, proto: SocketProto::Udp, state: SocketState::Open, port: 0,
        });
        Ok(handle)
    }

    /// Bind a UDP socket to a local port.
    /// Bind a UDP socket. Port 0 means "any free port": smoltcp itself treats
    /// 0 as unbound and refuses to send, so an ephemeral port is picked here.
    pub fn udp_bind(&mut self, handle: SocketHandle, port: u16) -> NetResult<()> {
        let pid = self.socket_meta.get(&handle).map(|m| m.pid).unwrap_or(0);
        check_net_cap(pid, Capability::NetBind)?;
        let port = if port == 0 { self.free_ephemeral_port().ok_or(NetError::BindFailed)? } else { port };
        self.sockets.get_mut::<udp::Socket>(handle)
            .bind(port)
            .map_err(|_| NetError::BindFailed)
    }

    /// A UDP port in the ephemeral range no socket is bound to.
    fn free_ephemeral_port(&mut self) -> Option<u16> {
        let span = (EPHEMERAL_PORTS.end() - EPHEMERAL_PORTS.start()) as u32 + 1;
        for _ in 0..span {
            let port = self.next_ephemeral;
            self.next_ephemeral = if port == *EPHEMERAL_PORTS.end() { *EPHEMERAL_PORTS.start() } else { port + 1 };
            let in_use = self.sockets.iter().any(|(_, s)| matches!(s,
                smoltcp::socket::Socket::Udp(u) if u.endpoint().port == port));
            if !in_use {
                return Some(port);
            }
        }
        None
    }

    /// Remove closed UDP sockets whose queued datagrams have gone out (or
    /// whose linger time is up).
    fn reap_closing(&mut self, now: u64) {
        let mut i = 0;
        while i < self.closing.len() {
            let (handle, deadline) = self.closing[i];
            if self.sockets.get::<udp::Socket>(handle).send_queue() == 0 || now >= deadline {
                self.sockets.get_mut::<udp::Socket>(handle).close();
                self.sockets.remove(handle);
                self.closing.swap_remove(i);
            } else {
                i += 1;
            }
        }
    }

    /// Send a UDP datagram.
    pub fn udp_send(
        &mut self, handle: SocketHandle,
        data: &[u8], remote: IpEndpoint,
    ) -> NetResult<()> {
        let pid = self.socket_meta.get(&handle).map(|m| m.pid).unwrap_or(0);
        check_firewall(pid, Direction::Outbound, SocketProto::Udp, remote.port)?;

        self.sockets.get_mut::<udp::Socket>(handle)
            .send_slice(data, remote)
            .map_err(|_| NetError::SendFailed)
    }

    /// Send a UDP datagram from one of this PC's addresses (`from`), so out
    /// through that network.
    pub fn udp_send_from(&mut self, handle: SocketHandle, data: &[u8], remote: IpEndpoint, from: Ipv4Address) -> NetResult<()> {
        let mut meta = udp::UdpMetadata::from(remote);
        meta.local_address = Some(IpAddress::Ipv4(from));
        self.sockets.get_mut::<udp::Socket>(handle).send_slice(data, meta).map_err(|_| NetError::SendFailed)
    }

    /// Bytes given to a UDP socket and not sent yet.
    pub fn udp_unsent(&mut self, handle: SocketHandle) -> usize {
        self.sockets.get_mut::<udp::Socket>(handle).send_queue()
    }

    /// Drop everything waiting in a UDP socket and bind it to `port` again.
    pub fn udp_reset(&mut self, handle: SocketHandle, port: u16) {
        let sock = self.sockets.get_mut::<udp::Socket>(handle);
        sock.close();
        let _ = sock.bind(port);
    }

    /// Receive a UDP datagram.
    pub fn udp_recv(
        &mut self, handle: SocketHandle,
        buf: &mut [u8],
    ) -> NetResult<(usize, IpEndpoint)> {
        let sock = self.sockets.get_mut::<udp::Socket>(handle);
        sock.recv_slice(buf)
            .map(|(len, meta)| (len, meta.endpoint))
            .map_err(|_| NetError::RecvFailed)
    }
}

// =====================================================================
// -----| Part 5 — NTP Client |-----
// =====================================================================
//
// NTPv3 client: fires a 48-byte NTP request to NTP_SERVER_IP:123 and
// parses the transmit timestamp from the response.

const NTP_PORT: u16 = 123;
/// NTPv3 request packet (48 bytes): LI=0, VN=3, Mode=3 (client)
const NTP_REQUEST: [u8; 48] = {
    let mut pkt = [0u8; 48];
    pkt[0] = 0x1B; // LI=0, VN=3, Mode=3
    pkt
};

/// Send an NTP query using an existing UDP socket handle.
/// On the next net_poll() after the response arrives, parse_ntp_response()
/// should be called with the received bytes.
pub fn send_ntp_query(stack: &mut NetworkStack, udp_handle: SocketHandle) -> NetResult<()> {
    stack.udp_bind(udp_handle, 0)?; // ephemeral port
    let remote = IpEndpoint::new(IpAddress::Ipv4(NTP_SERVER_IP), NTP_PORT);
    stack.udp_send(udp_handle, &NTP_REQUEST, remote)?;
    println!("[NET] NTP request sent to {}", NTP_SERVER_IP);
    Ok(())
}

/// Parse an NTP response and update NET_CLOCK_OFFSET.
pub fn parse_ntp_response(pkt: &[u8]) -> Option<i64> {
    if pkt.len() < 48 { return None; }
    // Transmit timestamp is at bytes 40-47 (NTP seconds + fraction).
    let ntp_secs = u32::from_be_bytes(pkt[40..44].try_into().ok()?) as u64;
    let unix_secs = ntp_secs.saturating_sub(NTP_UNIX_OFFSET) as i64;
    let offset_ms = unix_secs * 1000;
    NET_CLOCK_OFFSET.store(offset_ms, Ordering::Release);
    println!("[NET] NTP sync: unix time = {}s", unix_secs);
    Some(offset_ms)
}

/// Wall-clock time in microseconds since the Unix epoch, from the TSC
/// rather than the 1 ms tick count (which lags when ticks arrive late), for
/// callers that measure short intervals with it.
pub fn wall_clock_us() -> i64 {
    NET_CLOCK_OFFSET.load(Ordering::Acquire) * 1000 + crate::arch::time::now_us() as i64
}

/// Current wall-clock time in milliseconds since Unix epoch (best estimate).
pub fn wall_clock_ms() -> i64 {
    let ticks = crate::arch::interrupts::TICKS.load(Ordering::Relaxed) as i64;
    NET_CLOCK_OFFSET.load(Ordering::Acquire) + ticks
}

// =====================================================================
// -----| Part 6 — Firewall |-----
// =====================================================================

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Direction { Inbound, Outbound, Both }

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FirewallAction { Allow, Deny }

/// A single firewall rule.
#[derive(Debug, Clone)]
pub struct FirewallRule {
    /// PID this rule applies to. None = all processes.
    pub pid:       Option<u32>,
    /// The program it applies to, by file name ("server.exe", any case).
    /// None = all programs. (The user's rules name programs: pids change
    /// every run.)
    pub program:   Option<alloc::string::String>,
    pub direction: Direction,
    pub proto:     Option<SocketProto>,
    /// Port 0 = any. Inbound: the local port listened on; outbound: the
    /// remote port reached.
    pub port:      u16,
    pub action:    FirewallAction,
    /// The user's (FIREWALL, /etc/firewall.txt), not the kernel's own.
    pub user:      bool,
}

impl FirewallRule {
    pub fn allow_all(pid: u32) -> Self {
        Self { pid: Some(pid), program: None, direction: Direction::Both, proto: None, port: 0, action: FirewallAction::Allow, user: false }
    }
    pub fn deny_all(pid: u32) -> Self {
        Self { pid: Some(pid), program: None, direction: Direction::Both, proto: None, port: 0, action: FirewallAction::Deny, user: false }
    }
    pub fn allow_port(pid: u32, dir: Direction, proto: SocketProto, port: u16) -> Self {
        Self { pid: Some(pid), program: None, direction: dir, proto: Some(proto), port, action: FirewallAction::Allow, user: false }
    }
    pub fn deny_port(pid: u32, dir: Direction, proto: SocketProto, port: u16) -> Self {
        Self { pid: Some(pid), program: None, direction: dir, proto: Some(proto), port, action: FirewallAction::Deny, user: false }
    }

    /// The rule as /etc/firewall.txt and FIREWALL write it:
    /// `allow in tcp 8080 server.exe` (`any` for any protocol or port; no
    /// program: every program).
    pub fn to_line(&self) -> alloc::string::String {
        alloc::format!(
            "{} {} {} {}{}",
            if self.action == FirewallAction::Allow { "allow" } else { "deny" },
            match self.direction { Direction::Inbound => "in", Direction::Outbound => "out", Direction::Both => "both" },
            match self.proto { Some(SocketProto::Tcp) => "tcp", Some(SocketProto::Udp) => "udp", None => "any" },
            if self.port == 0 { alloc::string::String::from("any") } else { alloc::format!("{}", self.port) },
            self.program.as_ref().map(|p| alloc::format!(" {}", p)).unwrap_or_default(),
        )
    }

    /// A line in that form, as a user rule.
    pub fn parse_line(line: &str) -> Result<Self, &'static str> {
        let w: Vec<&str> = line.split_whitespace().collect();
        if w.len() < 4 || w.len() > 5 {
            return Err("expected: allow|deny in|out|both tcp|udp|any <port>|any [program.exe]");
        }
        let action = match w[0].to_ascii_lowercase().as_str() {
            "allow" => FirewallAction::Allow,
            "deny" => FirewallAction::Deny,
            _ => return Err("the first word is allow or deny"),
        };
        let direction = match w[1].to_ascii_lowercase().as_str() {
            "in" => Direction::Inbound,
            "out" => Direction::Outbound,
            "both" => Direction::Both,
            _ => return Err("the direction is in, out or both"),
        };
        let proto = match w[2].to_ascii_lowercase().as_str() {
            "tcp" => Some(SocketProto::Tcp),
            "udp" => Some(SocketProto::Udp),
            "any" => None,
            _ => return Err("the protocol is tcp, udp or any"),
        };
        let port = match w[3] {
            p if p.eq_ignore_ascii_case("any") => 0,
            p => match p.parse::<u16>() {
                Ok(n) if n != 0 => n,
                _ => return Err("the port is 1 to 65535, or any"),
            },
        };
        let program = w.get(4).map(|p| p.to_ascii_lowercase());
        Ok(Self { pid: None, program, direction, proto, port, action, user: true })
    }
}

pub struct Firewall {
    pub rules: Vec<FirewallRule>,
    /// Default inbound policy (Security Mode: Deny; Perf Mode: Allow).
    pub default_inbound: FirewallAction,
    /// Default outbound policy (always Allow).
    pub default_outbound: FirewallAction,
}

impl Firewall {
    pub const fn new() -> Self {
        Self {
            rules:            Vec::new(),
            default_inbound:  FirewallAction::Deny,
            default_outbound: FirewallAction::Allow,
        }
    }

    /// Install a new rule (higher priority = later in Vec = wins).
    pub fn add_rule(&mut self, rule: FirewallRule) {
        self.rules.push(rule);
    }

    /// Evaluate rules for (pid, direction, proto, port).
    /// Returns the action of the first matching rule, or the default.
    pub fn evaluate(
        &self, pid: u32, dir: Direction, proto: SocketProto, port: u16,
    ) -> FirewallAction {
        self.evaluate_for(pid, "", dir, proto, port)
    }

    /// `evaluate` for program `program` (its file name; "" for the kernel's
    /// own connections).
    pub fn evaluate_for(
        &self, pid: u32, program: &str, dir: Direction, proto: SocketProto, port: u16,
    ) -> FirewallAction {
        // Performance Mode, the program's own (NATIVE_ABI_DESIGN.md §10):
        // bypass the firewall. A program held in Security Mode on a
        // Performance system is checked.
        if crate::security::policy::performance_of(pid) {
            return FirewallAction::Allow;
        }
        self.evaluate_rules(pid, program, dir, proto, port)
    }

    /// The rules alone, whatever mode the program runs in.
    pub fn evaluate_rules(
        &self, pid: u32, program: &str, dir: Direction, proto: SocketProto, port: u16,
    ) -> FirewallAction {
        self.rule_for(pid, program, dir, proto, port).unwrap_or(match dir {
            Direction::Inbound  => self.default_inbound,
            Direction::Outbound => self.default_outbound,
            Direction::Both     => self.default_inbound,
        })
    }

    /// What a rule says, if one speaks of it.
    pub fn rule_for(
        &self, pid: u32, program: &str, dir: Direction, proto: SocketProto, port: u16,
    ) -> Option<FirewallAction> {
        // Walk rules in reverse so last-added wins.
        for rule in self.rules.iter().rev() {
            if let Some(rpid) = rule.pid {
                if rpid != pid { continue; }
            }
            if let Some(p) = &rule.program {
                if !p.eq_ignore_ascii_case(program) { continue; }
            }
            let dir_match = matches!(
                (rule.direction, dir),
                (Direction::Both, _) | (Direction::Inbound, Direction::Inbound)
                    | (Direction::Outbound, Direction::Outbound)
            );
            if !dir_match { continue; }
            if let Some(rp) = rule.proto { if rp != proto { continue; } }
            if rule.port != 0 && rule.port != port { continue; }
            return Some(rule.action);
        }
        None
    }
}

lazy_static! {
    pub static ref FIREWALL: Mutex<Firewall> = Mutex::new(Firewall::new());
}

/// Capability check helper (bypassed in Performance Mode).
fn check_net_cap(pid: u32, cap: Capability) -> NetResult<()> {
    CapabilityChecker::gate(pid, cap).map_err(|_| NetError::PermissionDenied)
}

// -----| Windows programs' connections (nt/socket.rs) |-----
//
// A program's own sockets go to smoltcp directly, so the firewall is asked
// here, once per operation that reaches past this machine, not per packet:
// connecting and sending out (outbound, the remote port), listening on the
// network and binding a UDP socket to a fixed port there (inbound, the local
// port; a UDP bind to port 0 is a client's, answered by whoever it sends to).
// Loopback is never asked. In Security Mode, unless a rule (FIREWALL,
// /etc/firewall.txt) says otherwise, a program goes out if its user lets it,
// who is asked the first time (net/online.rs), and in is denied; in
// Performance Mode (the program's own) nothing is checked.

/// The user's rules: read from /etc/firewall.txt once, before the first
/// check or FIREWALL command that needs them.
const RULES_PATH: &str = "/etc/firewall.txt";
static USER_RULES_LOADED: AtomicBool = AtomicBool::new(false);

fn load_user_rules() {
    if USER_RULES_LOADED.swap(true, Ordering::AcqRel) {
        return;
    }
    // Read with no lock held: FIREWALL is taken on the network's paths.
    let text = crate::fs::vfs::VFS.read_file(RULES_PATH).unwrap_or_default();
    let mut rules = Vec::new();
    for (n, line) in core::str::from_utf8(&text).unwrap_or("").lines().enumerate() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        match FirewallRule::parse_line(line) {
            Ok(r) => rules.push(r),
            Err(e) => crate::serial_println!("[FIREWALL] {} line {}: {}", RULES_PATH, n + 1, e),
        }
    }
    if !rules.is_empty() {
        crate::serial_println!("[FIREWALL] {} rule(s) from {}", rules.len(), RULES_PATH);
    }
    FIREWALL.lock().rules.extend(rules);
}

/// The user's rules, in order (later ones win).
pub fn user_rules() -> Vec<FirewallRule> {
    load_user_rules();
    FIREWALL.lock().rules.iter().filter(|r| r.user).cloned().collect()
}

/// Replace the user's rules with `rules` and save them. Err if they
/// couldn't be saved (they are in force anyway).
pub fn set_user_rules(rules: Vec<FirewallRule>) -> Result<(), &'static str> {
    load_user_rules();
    let mut text = alloc::string::String::from(
        "# The firewall's rules (FIREWALL in the terminal). In Security Mode a\n\
         # program's user is asked before it goes out, and listening on the\n\
         # network is denied, unless a rule here says otherwise; later rules win.\n");
    for r in &rules {
        text.push_str(&r.to_line());
        text.push('\n');
    }
    {
        let mut fw = FIREWALL.lock();
        fw.rules.retain(|r| !r.user);
        fw.rules.extend(rules);
    }
    let _ = crate::fs::vfs::VFS.create_dir("/etc");
    crate::fs::vfs::VFS.write_file(RULES_PATH, text.as_bytes()).map_err(|_| "couldn't write /etc/firewall.txt")
}

/// May program `pid` (`program`, its file name) do this? A refusal is
/// logged, audited and shown once per program, direction and port.
pub fn program_allowed(pid: u32, program: &str, dir: Direction, proto: SocketProto, port: u16) -> bool {
    program_allowed_by_rules(pid, program, dir, proto, port, crate::security::policy::performance_of(pid))
}

/// `program_allowed`, with the Performance Mode bypass only if `bypass`. A
/// native app (or bridged Windows program) that declares perf.flows has no
/// blanket bypass: its declared endpoints skip the firewall instead
/// (native/net.rs), and everything else it does is checked here.
pub fn program_allowed_by_rules(pid: u32, program: &str, dir: Direction, proto: SocketProto, port: u16, bypass: bool) -> bool {
    ruling(pid, program, dir, proto, port, bypass) != Ruling::Deny
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Ruling {
    Allow,
    /// (Logged, audited and shown.)
    Deny,
    /// No rule speaks of it, and it goes out: its user says (net/online.rs).
    Open,
}

/// Is there a rule of the user's by which `program` may go out somewhere?
pub fn may_go_out_somewhere(program: &str) -> bool {
    load_user_rules();
    FIREWALL.lock().rules.iter().any(|r| r.user && r.action == FirewallAction::Allow && r.direction != Direction::Inbound
        && r.program.as_ref().is_none_or(|p| p.eq_ignore_ascii_case(program)))
}

/// `program_allowed_by_rules`, and whether a rule said so.
pub fn ruling(pid: u32, program: &str, dir: Direction, proto: SocketProto, port: u16, bypass: bool) -> Ruling {
    if bypass {
        return Ruling::Allow;
    }
    load_user_rules();
    {
        let fw = FIREWALL.lock();
        match fw.rule_for(pid, program, dir, proto, port) {
            Some(FirewallAction::Allow) => return Ruling::Allow,
            None if fw.evaluate_rules(pid, program, dir, proto, port) == FirewallAction::Allow => return Ruling::Open,
            _ => {}
        }
    }
    static SHOWN: Mutex<alloc::collections::BTreeSet<(u32, bool, u16)>> = Mutex::new(alloc::collections::BTreeSet::new());
    let inbound = dir == Direction::Inbound;
    let first = {
        let mut s = SHOWN.lock();
        if s.len() > 1024 {
            s.clear();
        }
        s.insert((pid, inbound, port))
    };
    let p = if proto == SocketProto::Tcp { "TCP" } else { "UDP" };
    let what = if inbound {
        alloc::format!("listening on the network ({} port {})", p, port)
    } else {
        alloc::format!("connecting out ({} port {})", p, port)
    };
    crate::security::mode::audit(pid, &alloc::format!("firewall denied {}", what));
    if first {
        crate::serial_println!("[FIREWALL] pid {} ({}): {} denied", pid, program, what);
        crate::gui::desktop::notify(
            crate::gui::desktop::NotifCategory::Warning,
            "Firewall",
            &alloc::format!("{} was denied {}. FIREWALL in the terminal can allow it", program, what),
        );
    }
    Ruling::Deny
}

/// Firewall check helper.
fn check_firewall(
    pid: u32, dir: Direction, proto: SocketProto, port: u16,
) -> NetResult<()> {
    match FIREWALL.lock().evaluate(pid, dir, proto, port) {
        FirewallAction::Allow => Ok(()),
        FirewallAction::Deny  => Err(NetError::FirewallDenied),
    }
}

// =====================================================================
// -----| Part 7 — Error type |-----
// =====================================================================

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NetError {
    PermissionDenied,
    FirewallDenied,
    NotReady,
    ConnectFailed,
    BindFailed,
    SendFailed,
    RecvFailed,
    NicNotFound,
    DnsError,
}

pub type NetResult<T> = Result<T, NetError>;

// =====================================================================
// -----| Part 8 — Global Stack & PCI Probe |-----
// =====================================================================

lazy_static! {
    pub static ref NETWORK: Mutex<Option<NetworkStack>> = Mutex::new(None);
}

/// Legacy virtio-net NICs. Bound by `hal::bind`.
pub const VIRTIO_NET_DRIVER: crate::hal::Driver = crate::hal::Driver {
    name: "virtio-net",
    class: crate::hal::DeviceClass::Network,
    matches: is_virtio_net,
    probe: probe_virtio_net,
    remove: Some(remove_virtio_net),
    suspend: Some(|d| {
        if let Some(io) = d.bar(0).io_port() {
            suspend_nic(io as u64);
        }
    }),
    resume: Some(|d| resume_nic(d.bar(0).io_port().map_or(0, |io| io as u64))),
};

/// Hot-removal: the NIC leaves the logical NIC (dropping it resets the
/// device and frees its DMA memory).
fn remove_virtio_net(dev: &crate::hal::pci::PciDevice) -> Result<(), alloc::string::String> {
    let io_base = dev.bar(0).io_port().ok_or_else(|| alloc::string::String::from("BAR0 is not an I/O BAR"))?;
    let removed = NETWORK.lock().as_mut().is_some_and(|stack| stack.device.remove_member(io_base as u64));
    if removed { Ok(()) } else { Err(alloc::format!("no member at I/O {:#x}", io_base)) }
}

fn is_virtio_net(d: &crate::hal::pci::PciDevice) -> bool {
    d.vendor_id == VIRTIO_VENDOR && d.device_id == VIRTIO_NET_DEV
}

/// Initialise the NIC, build the smoltcp stack on it and start DHCP.
fn probe_virtio_net(dev: &crate::hal::pci::PciDevice) -> Result<(), alloc::string::String> {
    use alloc::string::String;
    // Legacy virtio-net exposes its registers through an I/O BAR0.
    let io_base = dev.bar(0).io_port().ok_or_else(|| String::from("BAR0 is not an I/O BAR"))?;
    // The virtqueues are DMA'd by the device: bus mastering is required.
    dev.enable_for_driver();
    println!("[NET] VirtIO-net found at PCI {:02x}:{:02x} BAR0=0x{:04x}", dev.bus, dev.device, io_base);
    crate::serial_println!("[NET] VirtIO-net found at PCI {:02x}:{:02x} BAR0=0x{:04x}", dev.bus, dev.device, io_base);
    let nic = VirtioNet::new(io_base).map_err(String::from)?;
    attach_nic(alloc::boxed::Box::new(nic));
    Ok(())
}

/// A NIC driver has a working device: it joins the logical NIC, or, the
/// first time, the network stack is built on it and DHCP starts.
pub fn attach_nic(nic: alloc::boxed::Box<dyn Nic>) {
    // Every NIC after the first joins the one logical NIC the stack uses.
    if let Some(stack) = NETWORK.lock().as_mut() {
        stack.device.add_member(nic);
        return;
    }

    let stack = NetworkStack::new(LogicalNic::new(nic));

    // Set the V-Mesh NodeId from the real NIC MAC right now. The MAC is
    // already known at this point (it's read off the device before this
    // function even starts DHCP) so there's no need to wait for
    // is_ready()/DHCP — doing it here instead of lazily in tick() removes
    // a race where two instances could still be advertising the shared
    // placeholder NodeId if their timing happened to overlap.
    {
        let mac = stack.device.mac.0;
        crate::net::distributed::NODE_MESH.lock().update_mac(&mac);
    }

    *NETWORK.lock() = Some(stack);
    println!("[NET] Network stack online. Awaiting DHCP...");
    crate::serial_println!("[NET] Network stack online. Awaiting DHCP...");
    println!("[NET]   IPv4 + IPv6, TCP, UDP, ICMP via smoltcp 0.13");
    println!("[NET]   DHCP client, DNS resolver, NTP client, Firewall");
}

/// The MACs a magic packet could wake this PC by, if it slept now.
pub fn wake_macs() -> Vec<[u8; 6]> {
    NETWORK.lock().as_ref().map_or(Vec::new(), |s| {
        s.device.members.iter().filter(|m| m.up && !m.asleep && m.nic.can_wake()).map(|m| m.mac.0).collect()
    })
}

/// Send a magic packet for `mac` on every network this PC is on.
pub fn send_magic(mac: &[u8; 6]) {
    if let Some(s) = NETWORK.lock().as_mut() {
        s.device.send_magic(mac);
    }
}

/// A NIC driver's `suspend`: stop the card whose BAR0 is `key`. True: it
/// stays awake enough for a magic packet to wake the PC.
pub fn suspend_nic(key: u64) -> bool {
    NETWORK.lock().as_mut().is_some_and(|s| s.device.suspend_member(key))
}

/// Has the card whose BAR0 is `key` no cable, or nothing at its other end?
pub fn nic_unused(key: u64) -> bool {
    NETWORK.lock().as_ref().is_some_and(|s| s.device.members.iter().any(|m| m.nic.key() == key && !m.asleep && !m.up && !m.nic.link_up()))
}

/// Stop such a card so that it can be turned off (`Nic::rest`); `resume_nic`
/// starts it again. False: it can't rest.
pub fn rest_nic(key: u64) -> bool {
    NETWORK.lock().as_mut().is_some_and(|s| {
        let Some(m) = s.device.members.iter_mut().find(|m| m.nic.key() == key) else { return false };
        if !m.nic.rest() {
            return false;
        }
        (m.asleep, m.unused) = (true, true);
        true
    })
}

/// A NIC driver's `resume`: the card set up again, and its address asked for.
pub fn resume_nic(key: u64) -> Result<(), alloc::string::String> {
    match NETWORK.lock().as_mut() {
        Some(s) => s.device.resume_member(key),
        None => Err(alloc::string::String::from("no network stack")),
    }
}

/// Drive the network stack forward. Call this from a background async task
/// or periodically from the timer-driven executor.
///
/// Suggested use:
///   // In kernel_main's async block, or a spawned fiber:
///   loop {
///       crate::net::network::poll();
///       crate::task::yield_now().await;
///   }
pub fn poll() {
    if let Some(ref mut stack) = *NETWORK.lock() {
        stack.poll();
    }
}

/// When (TICKS) the stack last moved.
static POLLED: AtomicU64 = AtomicU64::new(u64::MAX);

/// Let the stack move, unless it has in this very millisecond: for those who
/// only look at how a socket is, many at a time and every tick.
pub fn poll_to_look(stack: &mut NetworkStack) {
    if POLLED.load(Ordering::Relaxed) != crate::arch::interrupts::TICKS.load(Ordering::Relaxed) {
        stack.poll();
    }
}

/// What Windows programs are told of the logical NIC (GetAdaptersAddresses):
/// its main member.
pub fn adapter() -> nt_abi::net::Adapter {
    let mut a = nt_abi::net::Adapter { mtu: MTU as u32 - 14, ..Default::default() };
    {
        let net = NETWORK.lock();
        let Some(nic) = net.as_ref().map(|s| &s.device) else { return a };
        // The one whose address NETWORK_CONFIG has.
        let Some(main) = nic.members.get(nic.main) else { return a };
        a.present = 1;
        a.up = (!main.asleep && main.nic.link_up()) as u8;
        a.wifi = main.nic.wireless() as u8;
        a.mac.copy_from_slice(main.mac.as_bytes());
    }
    let cfg = NETWORK_CONFIG.lock();
    a.dhcp = (cfg.source != AddrSource::Static) as u8;
    if cfg.source != AddrSource::None {
        a.address = cfg.ip.address().octets();
        a.prefix = cfg.ip.prefix_len();
        a.gateway = cfg.gateway.map_or([0; 4], |g| g.octets());
    }
    for (to, from) in a.dns.iter_mut().zip(&cfg.dns) {
        *to = from.octets();
        a.dns_count += 1;
    }
    a
}

/// The logical NIC's members, one line each (terminal `NET STATUS`).
pub fn nic_status() -> Vec<alloc::string::String> {
    NETWORK.lock().as_ref().map(|s| s.device.describe()).unwrap_or_default()
}
