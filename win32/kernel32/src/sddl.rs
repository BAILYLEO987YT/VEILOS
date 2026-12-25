//! Security descriptors and SIDs from their text forms (SDDL), as
//! "D:P(A;;GA;;;SY)(A;OICI;GRGX;;;BU)S:(ML;;NW;;;LW)" (advapi32 forwards here).
//!
//! Object, callback, attribute and trust entries aren't read, nor the names
//! for a domain's accounts (DA, DU, ...): there's no domain. Those fail.

use alloc::vec::Vec;

use crate::util::wstr;
use crate::Bool;

const ERROR_NOT_ENOUGH_MEMORY: u32 = 8;
const ERROR_INVALID_PARAMETER: u32 = 87;
const ERROR_UNKNOWN_REVISION: u32 = 1305;
const ERROR_NONE_MAPPED: u32 = 1332;
const ERROR_INVALID_ACL: u32 = 1336;
const ERROR_INVALID_SID: u32 = 1337;

fn error(e: u32) -> Bool {
    crate::SetLastError(e);
    0
}

/// A number as SDDL writes them: 0x hexadecimal or decimal.
fn number(s: &[u8]) -> Option<u64> {
    let (digits, radix) = match s {
        [b'0', b'x' | b'X', rest @ ..] => (rest, 16),
        _ => (s, 10),
    };
    if digits.first().is_none_or(|&b| b == b'+') {
        return None;
    }
    u64::from_str_radix(core::str::from_utf8(digits).ok()?, radix).ok()
}

/// (name, authority, sub-authorities)
const SIDS: &[(&[u8; 2], u8, &[u32])] = &[
    (b"WD", 1, &[0]), (b"CO", 3, &[0]), (b"CG", 3, &[1]), (b"OW", 3, &[4]),
    (b"NU", 5, &[2]), (b"IU", 5, &[4]), (b"SU", 5, &[6]), (b"AN", 5, &[7]), (b"ED", 5, &[9]), (b"PS", 5, &[10]),
    (b"AU", 5, &[11]), (b"RC", 5, &[12]), (b"SY", 5, &[18]), (b"LS", 5, &[19]), (b"NS", 5, &[20]), (b"WR", 5, &[33]),
    (b"BA", 5, &[32, 544]), (b"BU", 5, &[32, 545]), (b"BG", 5, &[32, 546]), (b"PU", 5, &[32, 547]),
    (b"AO", 5, &[32, 548]), (b"SO", 5, &[32, 549]), (b"PO", 5, &[32, 550]), (b"BO", 5, &[32, 551]),
    (b"RE", 5, &[32, 552]), (b"RU", 5, &[32, 554]), (b"RD", 5, &[32, 555]), (b"NO", 5, &[32, 556]),
    (b"MU", 5, &[32, 558]), (b"LU", 5, &[32, 559]), (b"IS", 5, &[32, 568]), (b"CY", 5, &[32, 569]),
    (b"ER", 5, &[32, 573]), (b"HA", 5, &[32, 578]), (b"RM", 5, &[32, 580]), (b"UD", 5, &[84, 0, 0, 0, 0, 0]),
    (b"AC", 15, &[2, 1]),
    (b"LW", 16, &[4096]), (b"ME", 16, &[8192]), (b"MP", 16, &[8448]), (b"HI", 16, &[12288]), (b"SI", 16, &[16384]),
];

fn make_sid(authority: u64, subs: &[u32]) -> Vec<u8> {
    let mut sid = alloc::vec![1u8, subs.len() as u8];
    sid.extend_from_slice(&authority.to_be_bytes()[2..]);
    for s in subs {
        sid.extend_from_slice(&s.to_le_bytes());
    }
    sid
}

/// "S-1-5-32-544" or a two-letter name.
pub fn sid(s: &[u8]) -> Result<Vec<u8>, u32> {
    if let [a, b] = s {
        let name = [a.to_ascii_uppercase(), b.to_ascii_uppercase()];
        return SIDS.iter().find(|e| *e.0 == name).map(|e| make_sid(e.1 as u64, e.2)).ok_or(ERROR_NONE_MAPPED);
    }
    let mut parts = s.split(|&b| b == b'-');
    let bad = ERROR_INVALID_SID;
    if !parts.next().is_some_and(|p| p.eq_ignore_ascii_case(b"S")) || parts.next().and_then(number) != Some(1) {
        return Err(bad);
    }
    let authority = parts.next().and_then(number).filter(|&a| a < 1 << 48).ok_or(bad)?;
    let subs: Vec<u32> = parts.map(|p| number(p).and_then(|n| u32::try_from(n).ok())).collect::<Option<_>>().ok_or(bad)?;
    if subs.is_empty() || subs.len() > 15 {
        return Err(bad);
    }
    Ok(make_sid(authority, &subs))
}

const RIGHTS: &[(&[u8; 2], u32)] = &[
    (b"GA", 0x1000_0000), (b"GR", 0x8000_0000), (b"GW", 0x4000_0000), (b"GX", 0x2000_0000),
    (b"RC", 0x2_0000), (b"SD", 0x1_0000), (b"WD", 0x4_0000), (b"WO", 0x8_0000),
    (b"CC", 0x1), (b"DC", 0x2), (b"LC", 0x4), (b"SW", 0x8), (b"RP", 0x10), (b"WP", 0x20), (b"DT", 0x40), (b"LO", 0x80), (b"CR", 0x100),
    (b"FA", 0x1F_01FF), (b"FR", 0x12_0089), (b"FW", 0x12_0116), (b"FX", 0x12_00A0),
    (b"KA", 0xF_003F), (b"KR", 0x2_0019), (b"KW", 0x2_0006), (b"KX", 0x2_0019),
];
/// A mandatory label's: what lower integrity levels may not do.
const LABEL_RIGHTS: &[(&[u8; 2], u32)] = &[(b"NW", 1), (b"NR", 2), (b"NX", 4)];
const ACE_FLAGS: &[(&[u8; 2], u32)] =
    &[(b"OI", 1), (b"CI", 2), (b"NP", 4), (b"IO", 8), (b"ID", 0x10), (b"CR", 0x20), (b"SA", 0x40), (b"FA", 0x80)];

/// Two-letter names run together, each a bit or more.
fn names(s: &[u8], table: &[(&[u8; 2], u32)]) -> Option<u32> {
    let mut bits = 0;
    for pair in s.chunks(2) {
        bits |= table.iter().find(|e| pair.eq_ignore_ascii_case(e.0))?.1;
    }
    Some(bits)
}

fn trim(mut s: &[u8]) -> &[u8] {
    while let [b' ', rest @ ..] | [rest @ .., b' '] = s {
        s = rest;
    }
    s
}

/// One entry, without its brackets: type;flags;rights;object;inherited object;SID
fn ace(s: &[u8], system: bool) -> Result<Vec<u8>, u32> {
    let f: Vec<&[u8]> = s.split(|&b| b == b';').map(trim).collect();
    let [kind, flags, rights, object, inherited, who] = f[..] else { return Err(ERROR_INVALID_ACL) };
    let kind = match &kind.to_ascii_uppercase()[..] {
        b"A" if !system => 0u8,
        b"D" if !system => 1,
        b"AU" if system => 2,
        b"ML" if system => 0x11,
        _ => return Err(ERROR_INVALID_ACL),
    };
    if !object.is_empty() || !inherited.is_empty() {
        return Err(ERROR_INVALID_ACL);
    }
    let flags = names(flags, ACE_FLAGS).ok_or(ERROR_INVALID_ACL)?;
    let mask = match number(rights) {
        Some(n) => u32::try_from(n).ok(),
        None => names(rights, if kind == 0x11 { LABEL_RIGHTS } else { RIGHTS }),
    };
    let mask = mask.ok_or(ERROR_INVALID_ACL)?;
    let sid = sid(who)?;
    let mut a = alloc::vec![kind, flags as u8];
    a.extend_from_slice(&(8 + sid.len() as u16).to_le_bytes());
    a.extend_from_slice(&mask.to_le_bytes());
    a.extend(sid);
    Ok(a)
}

/// The control bits for a list's flags (the DACL's; the SACL's are each twice
/// that), and the list: None for "everyone may do anything".
fn acl(s: &[u8], system: bool) -> Result<(u16, Option<Vec<u8>>), u32> {
    let open = s.iter().position(|&b| b == b'(').unwrap_or(s.len());
    let (mut flags, mut entries) = (trim(&s[..open]), &s[open..]);
    let mut control = 0;
    if !system && flags.eq_ignore_ascii_case(b"NO_ACCESS_CONTROL") {
        return if entries.is_empty() { Ok((0, None)) } else { Err(ERROR_INVALID_ACL) };
    }
    while !flags.is_empty() {
        let (bit, n) = match flags.to_ascii_uppercase()[..] {
            [b'P', ..] => (0x1000, 1),
            [b'A', b'R', ..] => (0x100, 2),
            [b'A', b'I', ..] => (0x400, 2),
            _ => return Err(ERROR_INVALID_ACL),
        };
        control |= bit;
        flags = &flags[n..];
    }
    let mut list = alloc::vec![2u8, 0, 0, 0, 0, 0, 0, 0];
    let mut count = 0u16;
    loop {
        entries = trim(entries);
        let Some((&first, rest)) = entries.split_first() else { break };
        let end = rest.iter().position(|&b| b == b')').filter(|_| first == b'(').ok_or(ERROR_INVALID_ACL)?;
        list.extend(ace(&rest[..end], system)?);
        count += 1;
        entries = &rest[end + 1..];
    }
    let size = u16::try_from(list.len()).map_err(|_| ERROR_INVALID_ACL)?;
    list[2..4].copy_from_slice(&size.to_le_bytes());
    list[4..6].copy_from_slice(&count.to_le_bytes());
    Ok((control, Some(list)))
}

/// The self-relative descriptor for `text`.
fn descriptor(text: &[u8]) -> Result<Vec<u8>, u32> {
    // Where each part starts: a letter and a colon, outside brackets.
    let mut starts: Vec<usize> = Vec::new();
    let mut inside = false;
    for (i, &b) in text.iter().enumerate() {
        match b {
            b'(' => inside = true,
            b')' => inside = false,
            b':' if !inside && i > 0 => starts.push(i - 1),
            _ => {}
        }
    }
    if starts.first().map_or(!trim(text).is_empty(), |&s| !trim(&text[..s]).is_empty()) {
        return Err(ERROR_INVALID_PARAMETER);
    }
    // SE_SELF_RELATIVE; then what's at each of the header's offsets:
    // owner, group, SACL, DACL.
    let mut control = 0x8000u16;
    let mut parts: [Option<Vec<u8>>; 4] = [None, None, None, None];
    let mut seen = [false; 4];
    for (i, &at) in starts.iter().enumerate() {
        let body = trim(&text[at + 2..*starts.get(i + 1).unwrap_or(&text.len())]);
        let which = match text[at].to_ascii_uppercase() {
            b'O' => 0,
            b'G' => 1,
            b'S' => 2,
            b'D' => 3,
            _ => return Err(ERROR_INVALID_PARAMETER),
        };
        if core::mem::replace(&mut seen[which], true) {
            return Err(ERROR_INVALID_PARAMETER);
        }
        if which < 2 {
            parts[which] = Some(sid(body)?);
        } else {
            let (bits, list) = acl(body, which == 2)?;
            control |= if which == 2 { 0x10 | bits << 1 } else { 0x4 | bits };
            parts[which] = list;
        }
    }
    let mut sd = alloc::vec![0u8; 20];
    sd[0] = 1;
    sd[2..4].copy_from_slice(&control.to_le_bytes());
    for (i, part) in parts.iter().enumerate() {
        if let Some(p) = part {
            let at = sd.len() as u32;
            sd[4 + 4 * i..8 + 4 * i].copy_from_slice(&at.to_le_bytes());
            sd.extend_from_slice(p);
        }
    }
    Ok(sd)
}

/// A copy the caller frees with LocalFree.
pub fn local(data: &[u8]) -> Option<*mut u8> {
    let p = crate::mem::LocalAlloc(0, data.len());
    if p.is_null() {
        return None;
    }
    unsafe { core::ptr::copy_nonoverlapping(data.as_ptr(), p, data.len()) };
    Some(p)
}

fn give(made: Result<Vec<u8>, u32>, out: *mut *mut u8, size: *mut u32) -> Bool {
    match made.and_then(|d| local(&d).map(|p| (p, d.len() as u32)).ok_or(ERROR_NOT_ENOUGH_MEMORY)) {
        Ok((p, n)) => unsafe {
            *out = p;
            if !size.is_null() {
                *size = n;
            }
            1
        },
        Err(e) => error(e),
    }
}

/// The text's bytes; what isn't ASCII can't be right anywhere in it.
fn ascii(s: &[u16]) -> Vec<u8> {
    s.iter().map(|&u| if u < 0x80 { u as u8 } else { 0xFF }).collect()
}

#[no_mangle]
pub unsafe extern "system" fn ConvertStringSecurityDescriptorToSecurityDescriptorW(text: *const u16, revision: u32, out: *mut *mut u8, size: *mut u32) -> Bool {
    if text.is_null() || out.is_null() {
        return error(ERROR_INVALID_PARAMETER);
    }
    if revision != 1 {
        return error(ERROR_UNKNOWN_REVISION);
    }
    give(descriptor(&ascii(unsafe { wstr(text) })), out, size)
}

#[no_mangle]
pub unsafe extern "system" fn ConvertStringSecurityDescriptorToSecurityDescriptorA(text: *const u8, revision: u32, out: *mut *mut u8, size: *mut u32) -> Bool {
    if text.is_null() || out.is_null() {
        return error(ERROR_INVALID_PARAMETER);
    }
    if revision != 1 {
        return error(ERROR_UNKNOWN_REVISION);
    }
    give(descriptor(unsafe { core::slice::from_raw_parts(text, crate::util::alen(text)) }), out, size)
}

#[no_mangle]
pub unsafe extern "system" fn ConvertStringSidToSidW(text: *const u16, out: *mut *mut u8) -> Bool {
    if text.is_null() || out.is_null() {
        return error(ERROR_INVALID_PARAMETER);
    }
    // Any name it doesn't have is as wrong as any other text.
    give(sid(&ascii(unsafe { wstr(text) })).map_err(|_| ERROR_INVALID_SID), out, core::ptr::null_mut())
}

#[no_mangle]
pub unsafe extern "system" fn GetSecurityDescriptorLength(sd: *const u8) -> u32 {
    unsafe {
        let control = core::ptr::read_unaligned(sd.add(2) as *const u16);
        let relative = control & 0x8000 != 0;
        // Offsets of 32 bits in a self-relative one, else pointers.
        let field = |i: usize| -> *const u8 {
            if relative {
                match core::ptr::read_unaligned(sd.add(4 + 4 * i) as *const u32) {
                    0 => core::ptr::null(),
                    at => sd.add(at as usize),
                }
            } else {
                core::ptr::read_unaligned(sd.add(8 + 8 * i) as *const *const u8)
            }
        };
        let mut n = if relative { 20 } else { 40 };
        for i in 0..4 {
            let p = field(i);
            // A list whose "present" bit is off isn't part of it.
            if p.is_null() || (i == 2 && control & 0x10 == 0) || (i == 3 && control & 4 == 0) {
                continue;
            }
            n += if i < 2 { crate::support::sid_len(p) } else { core::ptr::read_unaligned(p.add(2) as *const u16) as usize + 3 & !3 };
        }
        n as u32
    }
}
