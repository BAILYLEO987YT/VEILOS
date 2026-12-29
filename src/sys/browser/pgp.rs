//! OpenPGP signatures (RFC 4880), as much as checking Brave's takes: one
//! detached version 4 RSA signature, in ASCII armour, by a key VEILOS has.
//!
//! The keys are built in (brave_keys.txt, made by tools/browser_keys.py from
//! the page they're published on), so nothing here reads key files or
//! decides whom to trust.

use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

use rsa::BigUint;
use sha2::{Digest, Sha256, Sha512};

/// More than this isn't a signature.
const MAX: usize = 16 * 1024;

pub struct Key {
    fingerprint: [u8; 20],
    /// The modulus. (The exponent is 65537: browser_keys.py takes no other.)
    n: Vec<u8>,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Fault {
    /// It can't be read, or is of a kind not used here.
    Unreadable,
    /// By a key VEILOS doesn't have: its fingerprint.
    UnknownKey(String),
    /// It isn't this key's signature of this text.
    Wrong,
}

fn unhex(s: &str) -> Option<Vec<u8>> {
    if s.len() % 2 != 0 || !s.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    (0..s.len()).step_by(2).map(|i| u8::from_str_radix(&s[i..i + 2], 16).ok()).collect()
}

/// Keys, "FINGERPRINT MODULUS" in hex a line; None if any can't be read.
pub fn keys(text: &str) -> Option<Vec<Key>> {
    text.lines().map(str::trim).filter(|l| !l.is_empty() && !l.starts_with('#')).map(|l| {
        let (f, n) = l.split_once(' ')?;
        let (fingerprint, n) = (unhex(f)?.try_into().ok()?, unhex(n.trim())?);
        // 2048 bits at least.
        (n.len() >= 256 && n[0] != 0).then_some(Key { fingerprint, n })
    }).collect()
}

/// What's in the armour.
fn dearmour(text: &str) -> Option<Vec<u8>> {
    let mut lines = text.lines().map(str::trim_end);
    lines.find(|l| *l == "-----BEGIN PGP SIGNATURE-----")?;
    // Its headers end with an empty line.
    lines.find(|l| l.is_empty())?;
    let (mut out, mut bits, mut have, mut padded) = (Vec::new(), 0u32, 0, false);
    for l in lines {
        // "=" and four characters are a checksum: the signature says more.
        if l.starts_with('=') || l.starts_with("-----END") {
            return Some(out);
        }
        for b in l.bytes() {
            let v = match b {
                b'A'..=b'Z' => b - b'A',
                b'a'..=b'z' => b - b'a' + 26,
                b'0'..=b'9' => b - b'0' + 52,
                b'+' => 62,
                b'/' => 63,
                b'=' => {
                    padded = true;
                    continue;
                }
                _ => return None,
            };
            if padded {
                return None;
            }
            bits = bits << 6 | v as u32;
            have += 6;
            if have >= 8 {
                have -= 8;
                out.push((bits >> have) as u8);
                bits &= (1 << have) - 1;
            }
        }
    }
    None
}

/// The first `n` bytes, taken off the front.
fn take<'a>(from: &mut &'a [u8], n: usize) -> Option<&'a [u8]> {
    let (a, b) = from.split_at_checked(n)?;
    *from = b;
    Some(a)
}

fn number(from: &mut &[u8], bytes: usize) -> Option<usize> {
    Some(take(from, bytes)?.iter().fold(0, |n, &b| n << 8 | b as usize))
}

/// The lengths that packets of the new format and subpackets have.
fn length(from: &mut &[u8]) -> Option<usize> {
    match number(from, 1)? {
        n @ 0..=191 => Some(n),
        n @ 192..=223 => Some(((n - 192) << 8) + number(from, 1)? + 192),
        255 => number(from, 4),
        _ => None,
    }
}

struct Signature<'a> {
    /// All it signs of itself, from its version on.
    signed: &'a [u8],
    sha512: bool,
    issuer: [u8; 20],
    value: &'a [u8],
}

fn parse(mut data: &[u8]) -> Option<Signature<'_>> {
    let tag = number(&mut data, 1)?;
    let (kind, len) = match tag >> 6 {
        2 => (tag >> 2 & 15, match tag & 3 {
            3 => return None,
            size => number(&mut data, 1 << size)?,
        }),
        3 => (tag & 63, length(&mut data)?),
        _ => return None,
    };
    let body = take(&mut data, len)?;
    // A signature, and nothing after it.
    if kind != 2 || !data.is_empty() {
        return None;
    }
    // Version 4, of a file's bytes, RSA.
    if body.get(..3)? != [4, 0, 1] {
        return None;
    }
    let sha512 = match body.get(3)? {
        8 => false,
        10 => true,
        _ => return None,
    };
    let mut rest = &body[4..];
    let hashed = number(&mut rest, 2)?;
    let mut fields = take(&mut rest, hashed)?;
    let mut issuer = None;
    while !fields.is_empty() {
        let n = length(&mut fields)?;
        let (&what, value) = take(&mut fields, n)?.split_first()?;
        match what & 0x7F {
            // Its time; the issuer; who it was; what made it.
            2 | 16 | 28 | 20 => {}
            33 if value.first() == Some(&4) => issuer = Some(value[1..].try_into().ok()?),
            // One that has to be understood, and isn't.
            _ if what & 0x80 != 0 => return None,
            _ => {}
        }
    }
    let unhashed = number(&mut rest, 2)?;
    take(&mut rest, unhashed)?;
    take(&mut rest, 2)?; // the start of the hash, to fail early by
    let bits = number(&mut rest, 2)?;
    let value = take(&mut rest, bits.div_ceil(8))?;
    rest.is_empty().then_some(())?;
    Some(Signature { signed: &body[..6 + hashed], sha512, issuer: issuer?, value })
}

fn check<D: Digest + rsa::pkcs8::AssociatedOid>(data: &[u8], s: &Signature, key: &Key) -> Option<()> {
    let mut h = D::new();
    h.update(data);
    h.update(s.signed);
    h.update([4, 0xFF]);
    h.update((s.signed.len() as u32).to_be_bytes());
    let k = rsa::RsaPublicKey::new_with_max_size(BigUint::from_bytes_be(&key.n), BigUint::from(65537u32), 8192).ok()?;
    // The number, as long as the key.
    let mut value = vec![0; key.n.len().checked_sub(s.value.len())?];
    value.extend_from_slice(s.value);
    k.verify(rsa::Pkcs1v15Sign::new::<D>(), &h.finalize(), &value).ok()
}

/// Is `armoured` a signature of `data` by one of `keys`?
pub fn verify(data: &[u8], armoured: &[u8], keys: &[Key]) -> Result<(), Fault> {
    let text = core::str::from_utf8(armoured).ok().filter(|t| t.len() <= MAX).ok_or(Fault::Unreadable)?;
    let raw = dearmour(text).ok_or(Fault::Unreadable)?;
    let s = parse(&raw).ok_or(Fault::Unreadable)?;
    let Some(key) = keys.iter().find(|k| k.fingerprint == s.issuer) else {
        return Err(Fault::UnknownKey(s.issuer.iter().map(|b| alloc::format!("{:02X}", b)).collect()));
    };
    if s.sha512 { check::<Sha512>(data, &s, key) } else { check::<Sha256>(data, &s, key) }.ok_or(Fault::Wrong)
}
