//! The networks kept (wifi.rs), as their file has them: a line for each,
//!
//!   net=<name in hex> <the 32-byte WPA2 key in hex, or "open">
//!
//! or, for a WPA3 network,
//!
//!   sae=<name in hex> <its password in hex>
//!
//! as WPA3 makes a new key from the password each time. The last joined comes
//! first. Then a line for each of them that doesn't say its name, and one for
//! each network with a band chosen:
//!
//!   hidden=<name in hex>
//!   band=<name in hex> <2.4 or 5>
//!
//! A VEILOS from before one of these leaves its lines out. Names are any
//! bytes, so they are in hex.

use alloc::{string::String, vec::Vec};

const FIRST_LINE: &str = "VWIFI1";
/// The most kept.
pub const MAX: usize = 32;

/// What is known of how a network is secured.
#[derive(Clone, PartialEq, Eq)]
pub enum Secret {
    Open,
    /// WPA2's key, made from its password.
    Key([u8; 32]),
    /// The password of a WPA3 network, for no other kind.
    Wpa3(Vec<u8>),
    /// A password as typed, for whichever kind it is. Never kept as such.
    Password(Vec<u8>),
}

/// Not the secret itself: logs must not have it.
impl core::fmt::Debug for Secret {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str(match self {
            Secret::Open => "Open",
            Secret::Key(_) => "Key",
            Secret::Wpa3(_) => "Wpa3",
            Secret::Password(_) => "Password",
        })
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Saved {
    pub ssid: Vec<u8>,
    pub secret: Secret,
    /// It doesn't say its name: access points are asked if they are it.
    pub hidden: bool,
}

/// Which of a network's bands to join it on.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Band {
    /// The one that is likely faster.
    #[default]
    Any,
    /// 2.4 GHz.
    Low,
    /// 5 GHz.
    High,
}

impl Band {
    pub fn of(channel: u8) -> Self {
        if channel <= 14 { Band::Low } else { Band::High }
    }

    pub fn name(self) -> &'static str {
        match self {
            Band::Any => "Automatic",
            Band::Low => "2.4 GHz",
            Band::High => "5 GHz",
        }
    }
}

pub fn bands_text(bands: &[(Vec<u8>, Band)]) -> String {
    let mut out = String::new();
    for (ssid, band) in bands {
        let band = match band {
            Band::Any => continue,
            Band::Low => "2.4",
            Band::High => "5",
        };
        out.push_str("band=");
        out.push_str(&hex(ssid));
        out.push(' ');
        out.push_str(band);
        out.push('\n');
    }
    out
}

pub fn parse_bands(file: &[u8]) -> Vec<(Vec<u8>, Band)> {
    let Ok(file) = core::str::from_utf8(file) else { return Vec::new() };
    if file.lines().next() != Some(FIRST_LINE) {
        return Vec::new();
    }
    file.lines().filter_map(|l| {
        let (ssid, band) = l.strip_prefix("band=")?.split_once(' ')?;
        let ssid = unhex(ssid.as_bytes()).filter(|s| (1..=32).contains(&s.len()))?;
        let band = match band {
            "2.4" => Band::Low,
            "5" => Band::High,
            _ => return None,
        };
        Some((ssid, band))
    }).take(MAX).collect()
}

pub fn hex(b: &[u8]) -> String {
    const DIGITS: &[u8; 16] = b"0123456789abcdef";
    b.iter().flat_map(|&c| [DIGITS[c as usize >> 4] as char, DIGITS[c as usize & 15] as char]).collect()
}

fn unhex(s: &[u8]) -> Option<Vec<u8>> {
    if s.len() % 2 != 0 {
        return None;
    }
    let digit = |c: u8| (c as char).to_digit(16).map(|d| d as u8);
    s.chunks(2).map(|p| Some(digit(p[0])? << 4 | digit(p[1])?)).collect()
}

/// A key written as 64 hex digits.
pub fn unhex_key(s: &[u8]) -> Option<[u8; 32]> {
    unhex(s)?.try_into().ok()
}

pub fn text(saved: &[Saved]) -> String {
    let mut out = String::from(FIRST_LINE);
    out.push('\n');
    for s in saved {
        let (kind, secret) = match &s.secret {
            Secret::Key(k) => ("net=", hex(k)),
            Secret::Open => ("net=", String::from("open")),
            Secret::Wpa3(p) => ("sae=", hex(p)),
            Secret::Password(_) => continue,
        };
        for part in [kind, &hex(&s.ssid), " ", &secret, "\n"] {
            out.push_str(part);
        }
    }
    for s in saved.iter().filter(|s| s.hidden) {
        for part in ["hidden=", &hex(&s.ssid), "\n"] {
            out.push_str(part);
        }
    }
    out
}

/// Lines that aren't whole are left out: a damaged key must not become an
/// open network.
pub fn parse(file: &[u8]) -> Vec<Saved> {
    // A password can be of any length: only its line's end says it is whole.
    let file = &file[..file.iter().rposition(|&c| c == b'\n').map_or(0, |i| i + 1)];
    let Ok(file) = core::str::from_utf8(file) else { return Vec::new() };
    if file.lines().next() != Some(FIRST_LINE) {
        return Vec::new();
    }
    let name = |s: &str| unhex(s.as_bytes()).filter(|s| (1..=32).contains(&s.len()));
    let mut out: Vec<Saved> = file.lines().filter_map(|l| {
        let (kind, rest) = l.split_once('=')?;
        let (ssid, secret) = rest.split_once(' ')?;
        let secret = match (kind, secret) {
            ("net", "open") => Secret::Open,
            ("net", k) => Secret::Key(unhex_key(k.as_bytes())?),
            ("sae", p) => Secret::Wpa3(unhex(p.as_bytes()).filter(|p| !p.is_empty())?),
            _ => return None,
        };
        Some(Saved { ssid: name(ssid)?, secret, hidden: false })
    }).take(MAX).collect();
    for ssid in file.lines().filter_map(|l| name(l.strip_prefix("hidden=")?)) {
        for s in out.iter_mut().filter(|s| s.ssid == ssid) {
            s.hidden = true;
        }
    }
    out
}
