//! The networks kept (wifi.rs), as their file has them: a line for each,
//!
//!   net=<name in hex> <the 32-byte WPA2 key in hex, or "open">
//!
//! the last joined first. Names are any bytes, so they are in hex.

use alloc::{string::String, vec::Vec};

const FIRST_LINE: &str = "VWIFI1";
/// The most kept.
pub const MAX: usize = 32;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Saved {
    pub ssid: Vec<u8>,
    /// None: an open network.
    pub key: Option<[u8; 32]>,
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
        out.push_str("net=");
        out.push_str(&hex(&s.ssid));
        out.push(' ');
        match &s.key {
            Some(k) => out.push_str(&hex(k)),
            None => out.push_str("open"),
        }
        out.push('\n');
    }
    out
}

/// Lines that aren't whole are left out: a damaged key must not become an
/// open network.
pub fn parse(file: &[u8]) -> Vec<Saved> {
    let Ok(file) = core::str::from_utf8(file) else { return Vec::new() };
    let mut lines = file.lines();
    if lines.next() != Some(FIRST_LINE) {
        return Vec::new();
    }
    lines.filter_map(|l| {
        let (ssid, key) = l.strip_prefix("net=")?.split_once(' ')?;
        let ssid = unhex(ssid.as_bytes()).filter(|s| (1..=32).contains(&s.len()))?;
        let key = if key == "open" { None } else { Some(unhex_key(key.as_bytes())?) };
        Some(Saved { ssid, key })
    }).take(MAX).collect()
}
