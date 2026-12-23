// -----| One network card's address |-----
//
// Every card in the logical NIC (network.rs) is on a network of its own: a
// cable and Wi-Fi can both be connected, to different ones. So each asks
// DHCP by itself, with its own MAC. The client is smoltcp's, on a small
// interface of its own that sees only the frames meant for it (DHCP
// replies, and ARP replies for a renewal); the shared interface gets
// everything else.

use alloc::vec;
use alloc::vec::Vec;
use smoltcp::iface::{Config, Interface, SocketHandle, SocketSet};
use smoltcp::phy::{Device, DeviceCapabilities, Medium, RxToken, TxToken};
use smoltcp::socket::dhcpv4;
use smoltcp::time::{Duration, Instant};
use smoltcp::wire::{EthernetAddress, HardwareAddress, IpCidr, Ipv4Address, Ipv4Cidr};

#[derive(Default)]
struct Queues {
    rx: Vec<Vec<u8>>,
    tx: Vec<Vec<u8>>,
}

struct Rx(Vec<u8>);
struct Tx<'a>(&'a mut Vec<Vec<u8>>);

impl RxToken for Rx {
    fn consume<R, F: FnOnce(&[u8]) -> R>(self, f: F) -> R {
        f(&self.0)
    }
}

impl TxToken for Tx<'_> {
    fn consume<R, F: FnOnce(&mut [u8]) -> R>(self, len: usize, f: F) -> R {
        let mut b = vec![0u8; len];
        let r = f(&mut b);
        self.0.push(b);
        r
    }
}

impl Device for Queues {
    type RxToken<'a> = Rx;
    type TxToken<'a> = Tx<'a>;

    fn receive(&mut self, _: Instant) -> Option<(Rx, Tx<'_>)> {
        if self.rx.is_empty() {
            return None;
        }
        Some((Rx(self.rx.remove(0)), Tx(&mut self.tx)))
    }

    fn transmit(&mut self, _: Instant) -> Option<Tx<'_>> {
        Some(Tx(&mut self.tx))
    }

    fn capabilities(&self) -> DeviceCapabilities {
        let mut c = DeviceCapabilities::default();
        c.medium = Medium::Ethernet;
        c.max_transmission_unit = 1514;
        c
    }
}

/// What DHCP gave.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Given {
    pub ip: Ipv4Cidr,
    pub gateway: Option<Ipv4Address>,
    pub dns: Vec<Ipv4Address>,
}

pub enum Change {
    Got(Given),
    Lost,
}

pub struct Lease {
    iface: Interface,
    sockets: SocketSet<'static>,
    handle: SocketHandle,
    q: Queues,
    /// When it started asking (ms).
    pub since: u64,
    next: u64,
}

fn at(ms: u64) -> Instant {
    Instant::from_millis(ms as i64)
}

impl Lease {
    pub fn new(mac: EthernetAddress, now: u64) -> Self {
        let mut q = Queues::default();
        let mut config = Config::new(HardwareAddress::Ethernet(mac));
        config.random_seed = u64::from_le_bytes([mac.0[0], mac.0[1], mac.0[2], mac.0[3], mac.0[4], mac.0[5], 0, 0]) ^ now << 16;
        let iface = Interface::new(config, &mut q, at(now));
        let mut socket = dhcpv4::Socket::new();
        // The first request is easily lost on a link that has just come up.
        let mut retry = dhcpv4::RetryConfig::default();
        retry.discover_timeout = Duration::from_secs(2);
        socket.set_retry_config(retry);
        let mut sockets = SocketSet::new(Vec::new());
        let handle = sockets.add(socket);
        Self { iface, sockets, handle, q, since: now, next: 0 }
    }

    /// Nobody has answered for a while: keep asking, less often.
    pub fn slow_down(&mut self) {
        self.sockets.get_mut::<dhcpv4::Socket>(self.handle).set_retry_config(dhcpv4::RetryConfig::default());
    }

    /// Give it a received frame, if it's one for it. True: it's DHCP's, and
    /// nobody else's.
    pub fn offer(&mut self, f: &[u8]) -> bool {
        if is_dhcp_reply(f) {
            self.q.rx.push(f.to_vec());
            self.next = 0;
            return true;
        }
        if f.len() >= 42 && f[12..14] == [8, 6] && f[20..22] == [0, 2] && self.q.rx.len() < 8 {
            self.q.rx.push(f.to_vec());
            self.next = 0;
        }
        false
    }

    /// Run it; frames to send go to `out`.
    pub fn poll(&mut self, now: u64, out: &mut Vec<Vec<u8>>) -> Option<Change> {
        if now < self.next {
            return None;
        }
        self.next = now + 50;
        self.iface.poll(at(now), &mut self.q, &mut self.sockets);
        out.append(&mut self.q.tx);
        match self.sockets.get_mut::<dhcpv4::Socket>(self.handle).poll()? {
            dhcpv4::Event::Configured(c) => {
                let given = Given { ip: c.address, gateway: c.router, dns: c.dns_servers.iter().copied().collect() };
                self.set_address(Some(given.ip));
                Some(Change::Got(given))
            }
            dhcpv4::Event::Deconfigured => {
                self.set_address(None);
                Some(Change::Lost)
            }
        }
    }

    /// Its own address, to renew the lease from.
    fn set_address(&mut self, ip: Option<Ipv4Cidr>) {
        self.iface.update_ip_addrs(|a| {
            a.clear();
            if let Some(ip) = ip {
                a.push(IpCidr::Ipv4(ip)).ok();
            }
        });
    }
}

/// IPv4, UDP, to port 68.
pub fn is_dhcp_reply(f: &[u8]) -> bool {
    if f.len() < 42 || f[12..14] != [8, 0] || f[23] != 17 {
        return false;
    }
    let l4 = 14 + (f[14] & 15) as usize * 4;
    f.len() >= l4 + 4 && f[l4 + 2..l4 + 4] == [0, 68]
}
