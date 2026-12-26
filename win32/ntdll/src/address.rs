//! RtlIpv4/Ipv6StringToAddressExA: an address and maybe a port, read from
//! text.

use core::net::Ipv6Addr;

use nt_abi::{status, NtStatus};

/// The whole of a NUL-ended text.
unsafe fn text<'a>(s: *const u8) -> &'a [u8] {
    let n = (0..).take_while(|&i| unsafe { *s.add(i) } != 0).count();
    unsafe { core::slice::from_raw_parts(s, n) }
}

/// A number as C writes them: 0x is hexadecimal, a leading 0 octal.
fn number(s: &[u8]) -> Option<u32> {
    let (digits, base) = match s {
        [b'0', b'x' | b'X', rest @ ..] => (rest, 16),
        [b'0', rest @ ..] if !rest.is_empty() => (rest, 8),
        _ => (s, 10),
    };
    // (from_str_radix would take a sign.)
    if !digits.iter().all(|c| c.is_ascii_hexdigit()) {
        return None;
    }
    u32::from_str_radix(core::str::from_utf8(digits).ok()?, base).ok()
}

/// After the colon: 1 to 65535.
fn port(s: &[u8]) -> Option<u16> {
    number(s).and_then(|n| u16::try_from(n).ok()).filter(|&n| n != 0)
}

/// "a.b.c.d", or unless `strict` with fewer parts, the last filling what the
/// others leave; and then maybe ":port".
fn ipv4(s: &[u8], strict: bool) -> Option<([u8; 4], u16)> {
    let (addr, port) = match s.iter().position(|&c| c == b':') {
        Some(i) => (&s[..i], port(&s[i + 1..])?),
        None => (s, 0),
    };
    let mut parts = [0u32; 4];
    let mut n = 0;
    for p in addr.split(|&c| c == b'.') {
        // Strictly, each is decimal.
        if strict && !p.iter().all(|c| c.is_ascii_digit()) || strict && p.len() > 1 && p[0] == b'0' {
            return None;
        }
        *parts.get_mut(n)? = number(p)?;
        n += 1;
    }
    if strict && n != 4 {
        return None;
    }
    let (last, first) = parts[..n].split_last()?;
    if first.iter().any(|&p| p > 255) || *last as u64 >= 1u64 << (8 * (5 - n)) {
        return None;
    }
    let ip = first.iter().enumerate().fold(*last, |ip, (i, p)| ip | p << (24 - 8 * i));
    Some((ip.to_be_bytes(), port))
}

/// "address", "address%scope" or either as "[...]:port".
fn ipv6(s: &[u8]) -> Option<([u8; 16], u32, u16)> {
    let (inner, port) = match s {
        [b'[', rest @ ..] => {
            let end = rest.iter().position(|&c| c == b']')?;
            match &rest[end + 1..] {
                [] => (&rest[..end], 0),
                [b':', p @ ..] => (&rest[..end], port(p)?),
                _ => return None,
            }
        }
        _ => (s, 0),
    };
    let (addr, scope) = match inner.iter().position(|&c| c == b'%') {
        Some(i) if inner[i + 1..].iter().all(|c| c.is_ascii_digit()) => (&inner[..i], core::str::from_utf8(&inner[i + 1..]).ok()?.parse().ok()?),
        Some(_) => return None,
        None => (inner, 0),
    };
    let ip: Ipv6Addr = core::str::from_utf8(addr).ok()?.parse().ok()?;
    Some((ip.octets(), scope, port))
}

/// The port is in network order, as sockets want it.
#[no_mangle]
pub unsafe extern "system" fn RtlIpv4StringToAddressExA(s: *const u8, strict: u8, addr: *mut [u8; 4], port: *mut u16) -> NtStatus {
    if s.is_null() || addr.is_null() || port.is_null() {
        return status::INVALID_PARAMETER;
    }
    let Some((ip, p)) = ipv4(unsafe { text(s) }, strict != 0) else { return status::INVALID_PARAMETER };
    unsafe { (*addr, *port) = (ip, p.to_be()) };
    status::SUCCESS
}

#[no_mangle]
pub unsafe extern "system" fn RtlIpv6StringToAddressExA(s: *const u8, addr: *mut [u8; 16], scope: *mut u32, port: *mut u16) -> NtStatus {
    if s.is_null() || addr.is_null() || scope.is_null() || port.is_null() {
        return status::INVALID_PARAMETER;
    }
    let Some((ip, zone, p)) = ipv6(unsafe { text(s) }) else { return status::INVALID_PARAMETER };
    unsafe { (*addr, *scope, *port) = (ip, zone, p.to_be()) };
    status::SUCCESS
}
