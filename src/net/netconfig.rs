// -----| How the network is set up |-----
//
// As Windows' adapter settings: the address from DHCP, or one given
// (address/prefix and gateway); DNS servers from DHCP, or given. Kept in
// /etc/network.cfg; only an administrator changes them (Windows asks for
// one too). network.rs applies them on its next poll (`take_dirty`), and
// tells Windows programs what's in force as Windows keeps it, in the
// registry (`publish`): HKLM\SYSTEM\CurrentControlSet\Services\Tcpip\
// Parameters (NameServer, DhcpNameServer) and its Interfaces key, which
// kernel32's GetNetworkParams reads.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicBool, Ordering};
use smoltcp::wire::{Ipv4Address, Ipv4Cidr};
use spin::Mutex;

const CFG: &str = "/etc/network.cfg";
const PARAMS: &str = r"HKLM\SYSTEM\CurrentControlSet\Services\Tcpip\Parameters";
/// The one interface's key (Windows names them by GUID).
const IFACE: &str = r"HKLM\SYSTEM\CurrentControlSet\Services\Tcpip\Parameters\Interfaces\{5645494C-4F53-0000-0000-000000000001}";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    Dhcp,
    Static { ip: Ipv4Cidr, gateway: Option<Ipv4Address> },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Settings {
    pub mode: Mode,
    /// DNS servers given; none: DHCP's.
    pub dns: Vec<Ipv4Address>,
}

static SETTINGS: Mutex<Settings> = Mutex::new(Settings { mode: Mode::Dhcp, dns: Vec::new() });
/// Changed since network.rs last applied them (at first: to be told to
/// Windows programs once, whatever they are).
static DIRTY: AtomicBool = AtomicBool::new(true);

pub fn settings() -> Settings {
    SETTINGS.lock().clone()
}

/// For network.rs's poll: have they changed (and so to apply)?
pub fn take_dirty() -> bool {
    DIRTY.swap(false, Ordering::AcqRel)
}

/// "192.168.1.20/24" (no prefix: /24).
pub fn parse_cidr(s: &str) -> Option<Ipv4Cidr> {
    let (a, p) = s.split_once('/').unwrap_or((s, "24"));
    let ip: Ipv4Address = a.trim().parse().ok()?;
    let prefix: u8 = p.trim().parse().ok().filter(|&p| (1..=32).contains(&p))?;
    if ip.is_unspecified() || ip.is_broadcast() || ip.is_multicast() {
        return None;
    }
    Some(Ipv4Cidr::new(ip, prefix))
}

pub fn parse_ip(s: &str) -> Option<Ipv4Address> {
    s.trim().parse().ok()
}

/// After the disks mount: the settings kept (applied at the next poll).
pub fn load() {
    let Some(text) = crate::fs::vfs::VFS.read_file(CFG).ok().and_then(|b| String::from_utf8(b).ok()) else {
        return;
    };
    let mut lines = text.lines();
    if lines.next() != Some("VNT1") {
        return;
    }
    let (mut mode_static, mut ip, mut gw, mut dns) = (false, None, None, Vec::new());
    for line in lines {
        match line.split_once('=') {
            Some(("mode", v)) => mode_static = v == "static",
            Some(("ip", v)) => ip = parse_cidr(v),
            Some(("gateway", v)) => gw = parse_ip(v),
            Some(("dns", v)) => dns = v.split(',').filter_map(parse_ip).take(4).collect(),
            _ => {}
        }
    }
    let mode = match (mode_static, ip) {
        (true, Some(ip)) => Mode::Static { ip, gateway: gw },
        _ => Mode::Dhcp,
    };
    *SETTINGS.lock() = Settings { mode, dns };
    DIRTY.store(true, Ordering::Release);
}

fn save(s: &Settings) -> bool {
    let mut text = String::from("VNT1\n");
    match s.mode {
        Mode::Dhcp => text.push_str("mode=dhcp\n"),
        Mode::Static { ip, gateway } => {
            text.push_str(&format!("mode=static\nip={}/{}\n", ip.address(), ip.prefix_len()));
            if let Some(g) = gateway {
                text.push_str(&format!("gateway={}\n", g));
            }
        }
    }
    if !s.dns.is_empty() {
        let list: Vec<String> = s.dns.iter().map(|d| format!("{}", d)).collect();
        text.push_str(&format!("dns={}\n", list.join(",")));
    }
    let _ = crate::fs::vfs::VFS.create_dir("/etc");
    crate::fs::vfs::VFS.write_file(CFG, text.as_bytes()).is_ok()
}

/// Change them (an administrator): kept, and applied at the next poll.
pub fn set(new: Settings) -> Result<(), &'static str> {
    crate::security::users::authorize(crate::security::users::Action::AdminTask)?;
    if let Mode::Static { ip, gateway: Some(g) } = new.mode {
        if !ip.contains_addr(&g) {
            return Err("the gateway isn't on the address's network");
        }
    }
    let what = match new.mode {
        Mode::Dhcp => String::from("the address from DHCP"),
        Mode::Static { ip, .. } => format!("the address {}/{}", ip.address(), ip.prefix_len()),
    };
    let dns = if new.dns.is_empty() {
        String::from("DNS from DHCP")
    } else {
        let l: Vec<String> = new.dns.iter().map(|d| format!("{}", d)).collect();
        format!("DNS {}", l.join(", "))
    };
    *SETTINGS.lock() = new.clone();
    DIRTY.store(true, Ordering::Release);
    crate::security::access::seclog(&format!("set the network to {}, {}", what, dns));
    if save(&new) { Ok(()) } else { Err("set, but couldn't be kept (/etc can't be written)") }
}

fn wide_sz(s: &str) -> Vec<u8> {
    s.encode_utf16().chain(core::iter::once(0)).flat_map(|u| u.to_le_bytes()).collect()
}

/// REG_MULTI_SZ: each string, then an empty one.
fn wide_multi(list: &[String]) -> Vec<u8> {
    let mut out: Vec<u8> = Vec::new();
    for s in list {
        out.extend(wide_sz(s));
    }
    out.extend_from_slice(&[0, 0]);
    out
}

fn mask_of(prefix: u8) -> String {
    let m: u32 = if prefix == 0 { 0 } else { u32::MAX << (32 - prefix as u32) };
    format!("{}.{}.{}.{}", m >> 24, (m >> 16) & 255, (m >> 8) & 255, m & 255)
}

/// What's in force, to the registry: as Windows keeps it, the given values
/// under their own names and DHCP's under Dhcp... names.
pub fn publish(ip: Option<Ipv4Cidr>, gateway: Option<Ipv4Address>, dhcp_dns: &[Ipv4Address]) {
    use crate::nt::registry::{kernel_key, kernel_set};
    let s = settings();
    let _ = kernel_key(IFACE, true);
    let txt = |l: &[Ipv4Address], sep: &str| l.iter().map(|d| format!("{}", d)).collect::<Vec<_>>().join(sep);
    kernel_set(PARAMS, "Hostname", 1, wide_sz("VEILOS"));
    kernel_set(PARAMS, "NameServer", 1, wide_sz(&txt(&s.dns, ",")));
    kernel_set(PARAMS, "DhcpNameServer", 1, wide_sz(&txt(dhcp_dns, " ")));
    let dhcp = matches!(s.mode, Mode::Dhcp);
    kernel_set(IFACE, "EnableDHCP", 4, (dhcp as u32).to_le_bytes().to_vec());
    let (addr, mask) = match ip {
        Some(c) => (format!("{}", c.address()), mask_of(c.prefix_len())),
        None => (String::from("0.0.0.0"), String::from("0.0.0.0")),
    };
    let gw = gateway.map(|g| format!("{}", g)).unwrap_or_default();
    if dhcp {
        kernel_set(IFACE, "DhcpIPAddress", 1, wide_sz(&addr));
        kernel_set(IFACE, "DhcpSubnetMask", 1, wide_sz(&mask));
        kernel_set(IFACE, "DhcpDefaultGateway", 7, wide_multi(&[gw]));
        kernel_set(IFACE, "DhcpNameServer", 1, wide_sz(&txt(dhcp_dns, " ")));
    } else {
        kernel_set(IFACE, "IPAddress", 7, wide_multi(&[addr]));
        kernel_set(IFACE, "SubnetMask", 7, wide_multi(&[mask]));
        kernel_set(IFACE, "DefaultGateway", 7, wide_multi(&[gw]));
    }
    kernel_set(IFACE, "NameServer", 1, wide_sz(&txt(&s.dns, ",")));
}
