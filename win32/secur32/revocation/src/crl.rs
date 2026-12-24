//! Certificate revocation lists (RFC 5280, section 5).

use crate::der::{self, Tlv};
use crate::x509::{extensions, signed_by, Cert, CrlPoint, Issuer};
use crate::{Bad, Env, Found, Rules};

const CRL_NUMBER: &[u8] = &[0x55, 29, 20];
const REASON: &[u8] = &[0x55, 29, 21];
const INVALIDITY_DATE: &[u8] = &[0x55, 29, 24];
const ISSUING_POINT: &[u8] = &[0x55, 29, 28];
const AUTHORITY_KEY: &[u8] = &[0x55, 29, 35];

/// A CRL's DER: as it is, or out of PEM.
pub fn unarmor(d: &[u8]) -> Option<alloc::vec::Vec<u8>> {
    const BEGIN: &str = "-----BEGIN X509 CRL-----";
    const END: &str = "-----END X509 CRL-----";
    let text = core::str::from_utf8(d).ok()?;
    let body = &text[text.find(BEGIN)? + BEGIN.len()..];
    let body = &body[..body.find(END)?];
    let (mut out, mut acc, mut bits) = (alloc::vec::Vec::new(), 0u32, 0);
    for c in body.bytes() {
        let v = match c {
            b'A'..=b'Z' => c - b'A',
            b'a'..=b'z' => c - b'a' + 26,
            b'0'..=b'9' => c - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            b'=' | b'\r' | b'\n' | b' ' | b'\t' => continue,
            _ => return None,
        } as u32;
        acc = (acc << 6 | v) & 0xFFFF;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((acc >> bits) as u8);
        }
    }
    Some(out)
}

/// What a CRL, fetched for the certificate's distribution point `point`, says
/// about `cert`: signed by the certificate's issuer, covering certificates of
/// its kind for all reasons, and (unless the certificate is on it) current.
pub fn read(crl: &[u8], cert: &Cert<'_>, issuer: &Issuer, point: &CrlPoint<'_>, rules: &Rules, env: &dyn Env) -> Result<Found, Bad> {
    let mut top = der::only(crl, der::SEQ).ok_or(Bad::Malformed)?.inside();
    let (tbs, alg, sig) = (|| {
        let r = (top.take(der::SEQ)?, top.take(der::SEQ)?, der::bit_bytes(&top.take(der::BITS)?)?);
        top.end()?;
        Some(r)
    })()
    .ok_or(Bad::Malformed)?;

    let mut r = tbs.inside();
    let (name, this, next, entries, exts) = (|| {
        if let Some(v) = r.optional(der::INT)? {
            if v.body != [1] {
                return None;
            }
        }
        if r.take(der::SEQ)?.whole != alg.whole {
            return None;
        }
        let name = r.take(der::SEQ)?.whole;
        let this = der::time(&r.next()?)?;
        let next = match r.peek() {
            Some(der::UTC_TIME | der::GENERAL_TIME) => Some(der::time(&r.next()?)?),
            _ => None,
        };
        let entries = r.optional(der::SEQ)?;
        let exts = match r.optional(0xA0)? {
            Some(e) => extensions(&der::only(e.body, der::SEQ)?)?,
            None => alloc::vec::Vec::new(),
        };
        r.end()?;
        Some((name, this, next, entries, exts))
    })()
    .ok_or(Bad::Malformed)?;

    if name != issuer.name.as_slice() || !issuer.may_sign_crls || !signed_by(&issuer.spki, tbs.whole, &alg, sig, env) {
        return Err(Bad::Signer);
    }
    for e in &exts {
        match e.oid {
            ISSUING_POINT => covers(e.value, cert, point)?,
            CRL_NUMBER | AUTHORITY_KEY => {}
            // A delta CRL's indicator is critical, so it ends here too.
            _ if e.critical => return Err(Bad::Scope),
            _ => {}
        }
    }

    // On the list?
    if let Some(list) = entries {
        let mut it = list.inside();
        while !it.is_empty() {
            let e = it.take(der::SEQ).ok_or(Bad::Malformed)?;
            let mut f = e.inside();
            if f.take(der::INT).ok_or(Bad::Malformed)?.body == cert.serial {
                return entry(f, this, next, rules);
            }
        }
    }
    let until = rules.fresh(this, next)?;
    // RFC 5280 requires nextUpdate: without it, nothing says the list still
    // stands.
    if next.is_none() {
        return Err(Bad::Expired);
    }
    Ok(Found::Good { this_update: this, until })
}

fn entry(mut f: der::Reader<'_>, this: u64, next: Option<u64>, rules: &Rules) -> Result<Found, Bad> {
    let at = f.next().and_then(|t| der::time(&t)).ok_or(Bad::Malformed)?;
    let mut reason = 0;
    if let Some(seq) = f.optional(der::SEQ).ok_or(Bad::Malformed)? {
        for e in extensions(&seq).ok_or(Bad::Malformed)? {
            match e.oid {
                REASON => match der::only(e.value, der::ENUM).ok_or(Bad::Malformed)?.body {
                    [n] => reason = *n,
                    _ => return Err(Bad::Malformed),
                },
                INVALIDITY_DATE => {}
                // certificateIssuer: an indirect CRL's entry, for another CA.
                _ if e.critical => return Err(Bad::Scope),
                _ => {}
            }
        }
    }
    rules.revoked(at, reason, this, next)
}

/// IssuingDistributionPoint: does the CRL cover this certificate?
fn covers(value: &[u8], cert: &Cert<'_>, point: &CrlPoint<'_>) -> Result<(), Bad> {
    let mut r = der::only(value, der::SEQ).ok_or(Bad::Malformed)?.inside();
    let flag = |t: Option<Tlv<'_>>| match t {
        Some(t) => der::boolean(t.body).ok_or(Bad::Malformed),
        None => Ok(false),
    };
    let name = r.optional(0xA0).ok_or(Bad::Malformed)?;
    let users_only = flag(r.optional(0x81).ok_or(Bad::Malformed)?)?;
    let cas_only = flag(r.optional(0x82).ok_or(Bad::Malformed)?)?;
    let some_reasons = r.optional(0x83).ok_or(Bad::Malformed)?.is_some();
    let indirect = flag(r.optional(0x84).ok_or(Bad::Malformed)?)?;
    let attributes_only = flag(r.optional(0x85).ok_or(Bad::Malformed)?)?;
    r.end().ok_or(Bad::Malformed)?;
    if some_reasons || indirect || attributes_only || (users_only && cert.is_ca()) || (cas_only && !cert.is_ca()) {
        return Err(Bad::Scope);
    }
    if let Some(n) = name {
        // One of a set of CRLs: it must be the one the certificate names.
        let full = der::only(n.body, 0xA0).ok_or(Bad::Scope)?;
        if !point.overlaps(full.inside()) {
            return Err(Bad::Scope);
        }
    }
    Ok(())
}
