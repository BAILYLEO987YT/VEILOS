//! OCSP (RFC 6960): the question, and whether an answer counts.

use crate::der::{self, Reader, Tlv};
use crate::x509::{extensions, signed_by, Cert, Issuer};
use crate::{Bad, Env, Found, Hash, Rules};
use alloc::vec::Vec;

const BASIC: &[u8] = &[0x2B, 6, 1, 5, 5, 7, 0x30, 1, 1];
const NONCE: &[u8] = &[0x2B, 6, 1, 5, 5, 7, 0x30, 1, 2];
const SHA1: &[u8] = &[0x2B, 0x0E, 3, 2, 26];
const SHA2: &[u8] = &[0x60, 0x86, 0x48, 1, 0x65, 3, 4, 2];

/// Which certificate is asked about: hashes of its issuer's name and key,
/// and its serial number. SHA-1 names the issuer here, as every responder
/// expects; the answer's signature is what's relied on.
pub fn cert_id(cert: &Cert<'_>, issuer: &Issuer, env: &dyn Env) -> Option<Vec<u8>> {
    let mut alg = der::wrap(der::OID, SHA1);
    alg.extend([0x05, 0x00]);
    let mut id = der::wrap(der::SEQ, &alg);
    id.extend(der::wrap(der::OCTETS, &env.digest(Hash::Sha1, &issuer.name)?));
    id.extend(der::wrap(der::OCTETS, &env.digest(Hash::Sha1, issuer.key()?)?));
    id.extend(der::wrap(der::INT, cert.serial));
    Some(der::wrap(der::SEQ, &id))
}

/// An OCSPRequest for one certificate, with a nonce if there is one.
pub fn request(cert_id: &[u8], nonce: Option<&[u8]>) -> Vec<u8> {
    let mut tbs = der::wrap(der::SEQ, &der::wrap(der::SEQ, cert_id));
    if let Some(n) = nonce {
        let mut ext = der::wrap(der::OID, NONCE);
        ext.extend(der::wrap(der::OCTETS, &der::wrap(der::OCTETS, n)));
        tbs.extend(der::wrap(0xA2, &der::wrap(der::SEQ, &der::wrap(der::SEQ, &ext))));
    }
    der::wrap(der::SEQ, &der::wrap(der::SEQ, &tbs))
}

/// Is this CertID the certificate's? In whichever hash the responder used.
fn matches(id: &Tlv<'_>, cert: &Cert<'_>, issuer: &Issuer, env: &dyn Env) -> Option<bool> {
    let mut r = id.inside();
    let alg = r.take(der::SEQ)?.inside().take(der::OID)?.body;
    let (name, key, serial) = (r.take(der::OCTETS)?.body, r.take(der::OCTETS)?.body, r.take(der::INT)?.body);
    r.end()?;
    let hash = match alg {
        SHA1 => Hash::Sha1,
        [p @ .., 1] if p == SHA2 => Hash::Sha256,
        [p @ .., 2] if p == SHA2 => Hash::Sha384,
        [p @ .., 3] if p == SHA2 => Hash::Sha512,
        _ => return Some(false),
    };
    Some(serial == cert.serial && env.digest(hash, &issuer.name)? == name && env.digest(hash, issuer.key()?)? == key)
}

/// What an OCSP response says about `cert`, if it may say it: signed by the
/// issuer or a responder the issuer appointed, about this certificate, and
/// (unless it says "revoked", which doesn't go stale) current. `nonce` is
/// what was asked with: a different one in the answer rules it out; none at
/// all doesn't, since most public responders answer from prepared responses,
/// and the dates then say how old it is.
pub fn read(response: &[u8], cert: &Cert<'_>, issuer: &Issuer, nonce: Option<&[u8]>, rules: &Rules, env: &dyn Env) -> Result<Found, Bad> {
    let mut top = der::only(response, der::SEQ).ok_or(Bad::Malformed)?.inside();
    match top.take(der::ENUM).ok_or(Bad::Malformed)?.body {
        [0] => {}
        [n] => return Err(Bad::Refused(*n)),
        _ => return Err(Bad::Malformed),
    }
    let basic = (|| {
        let mut r = der::only(top.take(0xA0)?.body, der::SEQ)?.inside();
        top.end()?;
        if r.take(der::OID)?.body != BASIC {
            return None;
        }
        let b = r.take(der::OCTETS)?.body;
        r.end()?;
        der::only(b, der::SEQ)
    })()
    .ok_or(Bad::Malformed)?;

    let mut r = basic.inside();
    let (tbs, alg, sig) = (|| Some((r.take(der::SEQ)?, r.take(der::SEQ)?, der::bit_bytes(&r.take(der::BITS)?)?)))().ok_or(Bad::Malformed)?;
    let certs = r.optional(0xA0).ok_or(Bad::Malformed)?;
    r.end().ok_or(Bad::Malformed)?;

    let mut t = tbs.inside();
    let (responder, answers, exts) = (|| {
        if let Some(v) = t.optional(0xA0)? {
            if der::only(v.body, der::INT)?.body != [0] {
                return None;
            }
        }
        let responder = t.next()?;
        der::time(&t.take(der::GENERAL_TIME)?)?;
        let answers = t.take(der::SEQ)?;
        let exts = match t.optional(0xA1)? {
            Some(e) => extensions(&der::only(e.body, der::SEQ)?)?,
            None => Vec::new(),
        };
        t.end()?;
        Some((responder, answers, exts))
    })()
    .ok_or(Bad::Malformed)?;

    signed(&responder, &tbs, &alg, sig, certs, issuer, rules, env)?;

    for e in &exts {
        if e.oid == NONCE {
            if let Some(n) = nonce {
                // Some responders leave out the OCTET STRING around it.
                let inner = der::only(e.value, der::OCTETS).map(|t| t.body);
                if inner != Some(n) && e.value != n {
                    return Err(Bad::Nonce);
                }
            }
        } else if e.critical {
            return Err(Bad::Malformed);
        }
    }

    let mut list = answers.inside();
    let mut worst = Bad::OtherCertificate;
    while !list.is_empty() {
        let one = list.take(der::SEQ).ok_or(Bad::Malformed)?;
        match single(&one, cert, issuer, rules, env) {
            Err(Bad::OtherCertificate) => {}
            Err(e) => worst = e,
            Ok(f) => return Ok(f),
        }
    }
    Err(worst)
}

/// The response's signature, by the issuer or its appointed responder.
#[allow(clippy::too_many_arguments)]
fn signed(responder: &Tlv<'_>, tbs: &Tlv<'_>, alg: &Tlv<'_>, sig: &[u8], certs: Option<Tlv<'_>>, issuer: &Issuer, rules: &Rules, env: &dyn Env) -> Result<(), Bad> {
    let named = |name: &[u8], spki: &[u8]| -> Option<bool> {
        Some(match responder.tag {
            0xA1 => responder.body == name,
            0xA2 => der::only(responder.body, der::OCTETS)?.body == env.digest(Hash::Sha1, crate::x509::spki_key(spki)?)?,
            _ => return None,
        })
    };
    if named(&issuer.name, &issuer.spki).ok_or(Bad::Malformed)? && signed_by(&issuer.spki, tbs.whole, alg, sig, env) {
        return Ok(());
    }
    let mut list = match certs {
        Some(c) => der::only(c.body, der::SEQ).ok_or(Bad::Malformed)?.inside(),
        None => Reader::new(&[]),
    };
    while let Some(c) = list.next() {
        let Some(c) = Cert::parse(c.whole) else { continue };
        if named(c.subject, c.spki) == Some(true) && c.is_responder_for(issuer, rules.now, env) && signed_by(c.spki, tbs.whole, alg, sig, env) {
            return Ok(());
        }
    }
    Err(Bad::Signer)
}

fn single(one: &Tlv<'_>, cert: &Cert<'_>, issuer: &Issuer, rules: &Rules, env: &dyn Env) -> Result<Found, Bad> {
    let mut r = one.inside();
    let id = r.take(der::SEQ).ok_or(Bad::Malformed)?;
    if !matches(&id, cert, issuer, env).ok_or(Bad::Malformed)? {
        return Err(Bad::OtherCertificate);
    }
    let (status, this, next, exts) = (|| {
        let status = r.next()?;
        let this = der::time(&r.take(der::GENERAL_TIME)?)?;
        let next = match r.optional(0xA0)? {
            Some(n) => Some(der::time(&der::only(n.body, der::GENERAL_TIME)?)?),
            None => None,
        };
        let exts = match r.optional(0xA1)? {
            Some(e) => extensions(&der::only(e.body, der::SEQ)?)?,
            None => Vec::new(),
        };
        r.end()?;
        Some((status, this, next, exts))
    })()
    .ok_or(Bad::Malformed)?;
    if exts.iter().any(|e| e.critical) {
        return Err(Bad::Malformed);
    }
    match status.tag {
        0x80 | 0x82 if !status.body.is_empty() => Err(Bad::Malformed),
        0x80 => rules.fresh(this, next).map(|until| Found::Good { this_update: this, until }),
        0x82 => rules.fresh(this, next).map(|_| Found::NotKnown),
        0xA1 => {
            let mut v = status.inside();
            let at = v.take(der::GENERAL_TIME).and_then(|t| der::time(&t)).ok_or(Bad::Malformed)?;
            let reason = match v.optional(0xA0).ok_or(Bad::Malformed)? {
                Some(e) => match der::only(e.body, der::ENUM).ok_or(Bad::Malformed)?.body {
                    [n] => *n,
                    _ => return Err(Bad::Malformed),
                },
                None => 0,
            };
            rules.revoked(at, reason, this, next)
        }
        _ => Err(Bad::Malformed),
    }
}
