//! iphlpapi's GetAdaptersAddresses: the loopback interface (1) and the
//! network adapter (2), IPv4 alone.

use alloc::vec::Vec;

use nt_abi::net::Adapter;

const ERROR_INVALID_PARAMETER: u32 = 87;
const ERROR_BUFFER_OVERFLOW: u32 = 111;
const ERROR_NO_DATA: u32 = 232;

const SKIP_UNICAST: u32 = 1;
const SKIP_DNS_SERVER: u32 = 8;
const INCLUDE_PREFIX: u32 = 0x10;
const SKIP_FRIENDLY_NAME: u32 = 0x20;
const INCLUDE_GATEWAYS: u32 = 0x80;

const AF_INET: u16 = 2;

/// The answer as it's put together: structures pointing at each other by
/// where they are in it, until it's copied out.
#[derive(Default)]
struct Out {
    data: Vec<u8>,
    pointers: Vec<(usize, usize)>,
}

impl Out {
    /// Room for `size` bytes of zeros, as pointers are aligned.
    fn room(&mut self, size: usize) -> usize {
        let at = self.data.len().next_multiple_of(8);
        self.data.resize(at + size, 0);
        at
    }
    fn put(&mut self, at: usize, bytes: &[u8]) {
        self.data[at..at + bytes.len()].copy_from_slice(bytes);
    }
    fn put32(&mut self, at: usize, v: u32) {
        self.put(at, &v.to_le_bytes());
    }
    fn text(&mut self, link: usize, s: &str) {
        let units: Vec<u8> = s.encode_utf16().chain([0]).flat_map(u16::to_le_bytes).collect();
        let at = self.room(units.len());
        self.put(at, &units);
        self.pointers.push((link, at));
    }
    /// One of the lists' entries (Length, a reserved word, Next, a
    /// SOCKET_ADDRESS at 16), linked from `link`; its Next is the next link.
    fn address(&mut self, link: &mut usize, size: usize, ip: [u8; 4]) -> usize {
        let at = self.room(size);
        self.put32(at, size as u32);
        self.pointers.push((*link, at));
        *link = at + 8;
        let to = self.room(16); // sockaddr_in
        self.put(to, &AF_INET.to_le_bytes());
        self.put(to + 4, &ip);
        self.pointers.push((at + 16, to));
        self.put32(at + 24, 16);
        at
    }
}

/// An interface to describe.
struct Interface<'a> {
    index: u32,
    kind: u32,
    guid: &'a [u8],
    name: &'a str,
    description: &'a str,
    up: bool,
    adapter: Adapter,
}

fn describe(out: &mut Out, link: usize, i: &Interface, flags: u32) -> usize {
    const SIZE: usize = 448; // IP_ADAPTER_ADDRESSES_LH
    let a = &i.adapter;
    let at = out.room(SIZE);
    if link != usize::MAX {
        out.pointers.push((link, at));
    }
    out.put32(at, SIZE as u32);
    out.put32(at + 4, i.index);
    let guid = out.room(i.guid.len() + 1);
    out.put(guid, i.guid);
    out.pointers.push((at + 16, guid));

    if flags & SKIP_UNICAST == 0 && a.address != [0; 4] {
        let u = out.address(&mut (at + 24), 64, a.address);
        // Where the network's part and the rest came from: given (1), always
        // so (2), or DHCP (3).
        let origin = if i.index == 1 { 2 } else if a.dhcp != 0 { 3 } else { 1 };
        out.put32(u + 32, origin);
        out.put32(u + 36, origin);
        out.put32(u + 40, 4); // Preferred, and for good.
        for lifetime in [44, 48, 52] {
            out.put32(u + lifetime, u32::MAX);
        }
        out.put(u + 56, &[a.prefix]);
    }
    if flags & SKIP_DNS_SERVER == 0 {
        let mut link = at + 48;
        for ip in &a.dns[..a.dns_count as usize] {
            out.address(&mut link, 32, *ip);
        }
    }
    out.text(at + 56, ""); // DNS suffix
    out.text(at + 64, i.description);
    if flags & SKIP_FRIENDLY_NAME == 0 {
        out.text(at + 72, i.name);
    }
    if a.mac != [0; 6] {
        out.put(at + 80, &a.mac);
        out.put32(at + 88, 6);
    }
    // IPv4 (0x80); by DHCP (4).
    out.put32(at + 92, 0x80 | if a.dhcp != 0 { 4 } else { 0 });
    out.put32(at + 96, a.mtu);
    out.put32(at + 100, i.kind);
    out.put32(at + 104, if i.up { 1 } else { 2 });
    if flags & INCLUDE_PREFIX != 0 && a.address != [0; 4] {
        // The network, this address, and the broadcast one.
        let ip = u32::from_be_bytes(a.address);
        let mask = u32::MAX.checked_shl(32 - a.prefix as u32).unwrap_or(0);
        let mut link = at + 176;
        for (ip, prefix) in [(ip & mask, a.prefix as u32), (ip, 32), (ip | !mask, 32)] {
            let p = out.address(&mut link, 40, ip.to_be_bytes());
            out.put32(p + 32, prefix);
        }
    }
    out.put(at + 184, &[0xFF; 16]); // Speeds: not known.
    if flags & INCLUDE_GATEWAYS != 0 && a.gateway != [0; 4] {
        out.address(&mut (at + 208), 32, a.gateway);
    }
    out.put32(at + 216, if i.index == 1 { 75 } else { 25 }); // IPv4 metric
    out.put(at + 224, &((i.kind as u64) << 48 | (i.index as u64) << 24).to_le_bytes()); // LUID
    out.put32(at + 248, 1); // Compartment
    out.put32(at + 268, 1); // Dedicated
    at + 8
}

#[no_mangle]
pub unsafe extern "system" fn GetAdaptersAddresses(family: u32, flags: u32, _reserved: usize, info: *mut u8, size: *mut u32) -> u32 {
    if size.is_null() || !matches!(family, 0 | 2 | 23) {
        return ERROR_INVALID_PARAMETER;
    }
    if family == 23 {
        return ERROR_NO_DATA; // No IPv6.
    }
    let mut a = Adapter::default();
    let s = unsafe { crate::VeilSysInfo(5, &raw mut a as u64, core::mem::size_of::<Adapter>() as u64) };
    if s != 0 {
        return crate::RtlNtStatusToDosError(s);
    }
    let mut out = Out::default();
    let mut link = usize::MAX;
    if a.present != 0 {
        let (kind, name, description) = if a.wifi != 0 { (71, "Wi-Fi", "VEILOS Wi-Fi Adapter") } else { (6, "Ethernet", "VEILOS Ethernet Adapter") };
        // Named as its key is in the registry (Tcpip\Parameters\Interfaces).
        let i = Interface { index: 2, kind, guid: b"{5645494C-4F53-0000-0000-000000000001}", name, description, up: a.up != 0, adapter: a };
        link = describe(&mut out, link, &i, flags);
    }
    let own = Adapter { address: [127, 0, 0, 1], prefix: 8, mtu: u32::MAX, ..Default::default() };
    let i = Interface {
        index: 1, kind: 24, guid: b"{5645494C-4F53-0000-0000-000000000000}", name: "Loopback Pseudo-Interface 1",
        description: "Software Loopback Interface 1", up: true, adapter: own,
    };
    describe(&mut out, link, &i, flags);

    let room = unsafe { core::mem::replace(&mut *size, out.data.len() as u32) };
    if info.is_null() || (room as usize) < out.data.len() {
        return ERROR_BUFFER_OVERFLOW;
    }
    unsafe {
        core::ptr::copy_nonoverlapping(out.data.as_ptr(), info, out.data.len());
        for (from, to) in out.pointers {
            core::ptr::write_unaligned(info.add(from) as *mut u64, info.add(to) as u64);
        }
    }
    0
}
