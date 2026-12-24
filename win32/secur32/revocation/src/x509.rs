//! What revocation needs of a certificate: who issued it, its serial number,
//! and where its issuer says to ask.

use crate::der::{self, Reader, Tlv};
use crate::Env;
use alloc::vec::Vec;

const AIA: &[u8] = &[0x2B, 6, 1, 5, 5, 7, 1, 1];
const AIA_OCSP: &[u8] = &[0x2B, 6, 1, 5, 5, 7, 0x30, 1];
const KEY_USAGE: &[u8] = &[0x55, 29, 15];
const BASIC_CONSTRAINTS: &[u8] = &[0x55, 29, 19];
const CRL_POINTS: &[u8] = &[0x55, 29, 31];
const EXT_KEY_USAGE: &[u8] = &[0x55, 29, 37];
const EKU_OCSP_SIGNING: &[u8] = &[0x2B, 6, 1, 5, 5, 7, 3, 9];
const OCSP_NOCHECK: &[u8] = &[0x2B, 6, 1, 5, 5, 7, 0x30, 1, 5];

pub struct Extension<'a> {
    pub oid: &'a [u8],
    pub critical: bool,
    pub value: &'a [u8],
}

/// An Extensions SEQUENCE. None when it isn't one, or names one twice.
pub fn extensions<'a>(seq: &Tlv<'a>) -> Option<Vec<Extension<'a>>> {
    let mut out: Vec<Extension> = Vec::new();
    let mut r = seq.inside();
    while !r.is_empty() {
        let mut e = r.take(der::SEQ)?.inside();
        let oid = e.take(der::OID)?.body;
        let critical = match e.optional(der::BOOL)? {
            Some(b) => der::boolean(b.body)?,
            None => false,
        };
        let value = e.take(der::OCTETS)?.body;
        e.end()?;
        if out.iter().any(|x| x.oid == oid) {
            return None;
        }
        out.push(Extension { oid, critical, value });
    }
    Some(out)
}

pub struct Cert<'a> {
    pub tbs: Tlv<'a>,
    /// The serial number's INTEGER contents.
    pub serial: &'a [u8],
    /// Names and the key, as whole DER elements.
    pub issuer: &'a [u8],
    pub subject: &'a [u8],
    pub spki: &'a [u8],
    pub not_before: u64,
    pub not_after: u64,
    pub extensions: Vec<Extension<'a>>,
    pub sig_alg: Tlv<'a>,
    pub signature: &'a [u8],
}

impl<'a> Cert<'a> {
    pub fn parse(d: &'a [u8]) -> Option<Self> {
        let mut top = der::only(d, der::SEQ)?.inside();
        let tbs = top.take(der::SEQ)?;
        let sig_alg = top.take(der::SEQ)?;
        let signature = der::bit_bytes(&top.take(der::BITS)?)?;
        top.end()?;
        let mut r = tbs.inside();
        r.optional(0xA0)?;
        let serial = r.take(der::INT)?.body;
        // The algorithm is named twice, and only this one is signed.
        if r.take(der::SEQ)?.whole != sig_alg.whole {
            return None;
        }
        let issuer = r.take(der::SEQ)?.whole;
        let mut dates = r.take(der::SEQ)?.inside();
        let (not_before, not_after) = (der::time(&dates.next()?)?, der::time(&dates.next()?)?);
        dates.end()?;
        let subject = r.take(der::SEQ)?.whole;
        let spki = r.take(der::SEQ)?.whole;
        r.optional(0x81)?;
        r.optional(0x82)?;
        let extensions = match r.optional(0xA3)? {
            Some(e) => extensions(&der::only(e.body, der::SEQ)?)?,
            None => Vec::new(),
        };
        r.end()?;
        Some(Cert { tbs, serial, issuer, subject, spki, not_before, not_after, extensions, sig_alg, signature })
    }

    fn extension(&self, oid: &[u8]) -> Option<&'a [u8]> {
        self.extensions.iter().find(|e| e.oid == oid).map(|e| e.value)
    }

    pub fn is_ca(&self) -> bool {
        let read = || der::boolean(der::only(self.extension(BASIC_CONSTRAINTS)?, der::SEQ)?.inside().take(der::BOOL)?.body);
        read().unwrap_or(false)
    }

    /// Key usage bit `n` (digitalSignature 0, keyCertSign 5, cRLSign 6); true
    /// when the certificate doesn't limit its key's use.
    pub fn may(&self, n: usize) -> bool {
        let Some(e) = self.extension(KEY_USAGE) else { return true };
        der::only(e, der::BITS).and_then(|b| b.body.get(1 + n / 8).copied()).is_some_and(|b| b & (0x80 >> (n % 8)) != 0)
    }

    /// Where the issuer answers OCSP, in the certificate's order.
    pub fn ocsp_urls(&self) -> Vec<&'a str> {
        let mut out = Vec::new();
        let Some(list) = self.extension(AIA).and_then(|e| der::only(e, der::SEQ)) else { return out };
        let mut r = list.inside();
        while let Some(d) = r.next() {
            let mut it = d.inside();
            let (method, at) = (it.next(), it.next());
            if let (Some(m), Some(a)) = (method, at) {
                if m.body == AIA_OCSP && a.tag == 0x86 {
                    out.extend(core::str::from_utf8(a.body).ok());
                }
            }
        }
        out
    }

    /// Where its CRLs are: each distribution point that covers all reasons
    /// and is signed by the certificate's own issuer (others, RFC 5280's
    /// indirect and partitioned-by-reason CRLs, aren't handled).
    pub fn crl_points(&self) -> Vec<CrlPoint<'a>> {
        let mut out = Vec::new();
        let Some(list) = self.extension(CRL_POINTS).and_then(|e| der::only(e, der::SEQ)) else { return out };
        let mut r = list.inside();
        while let Some(p) = r.next() {
            let mut f = p.inside();
            let name = f.optional(0xA0).flatten();
            if !f.is_empty() {
                continue;
            }
            // DistributionPointName: fullName [0] GeneralNames.
            let Some(full) = name.and_then(|n| der::only(n.body, 0xA0)) else { continue };
            out.push(CrlPoint { names: full.inside() });
        }
        out
    }

    /// Whether the certificate says anything about where to ask, including in
    /// ways not handled here.
    pub fn names_a_source(&self) -> bool {
        self.extension(CRL_POINTS).is_some() || !self.ocsp_urls().is_empty()
    }

    fn may_sign_ocsp(&self) -> bool {
        let mut listed = false;
        if let Some(l) = self.extension(EXT_KEY_USAGE).and_then(|e| der::only(e, der::SEQ)) {
            let mut r = l.inside();
            while let Some(o) = r.next() {
                listed |= o.body == EKU_OCSP_SIGNING;
            }
        }
        listed && self.may(0)
    }

    /// Whether this certificate, found in an OCSP response, makes its key one
    /// that `issuer` lets answer for it: issued by `issuer` itself, for OCSP
    /// signing, in date. It must also carry id-pkix-ocsp-nocheck: without
    /// that, its own revocation would have to be looked up, and an answer
    /// resting on something unchecked isn't an answer (CAs in the public
    /// programmes must include it).
    pub fn is_responder_for(&self, issuer: &Issuer, now: u64, env: &dyn Env) -> bool {
        self.issuer == issuer.name.as_slice()
            && self.may_sign_ocsp()
            && self.extension(OCSP_NOCHECK).is_some()
            && self.not_before <= now
            && now <= self.not_after
            && signed_by(&issuer.spki, self.tbs.whole, &self.sig_alg, self.signature, env)
    }
}

#[derive(Clone, Copy)]
pub struct CrlPoint<'a> {
    names: Reader<'a>,
}

impl<'a> CrlPoint<'a> {
    pub fn urls(&self) -> Vec<&'a str> {
        let mut out = Vec::new();
        let mut r = self.names;
        while let Some(n) = r.next() {
            if n.tag == 0x86 {
                out.extend(core::str::from_utf8(n.body).ok());
            }
        }
        out
    }
    /// Shares a name with `other` (GeneralNames contents)?
    pub fn overlaps(&self, other: Reader<'_>) -> bool {
        let mut a = self.names;
        while let Some(x) = a.next() {
            let mut b = other;
            while let Some(y) = b.next() {
                if x.whole == y.whole {
                    return true;
                }
            }
        }
        false
    }
}

/// The key that issued a certificate.
#[derive(Clone)]
pub struct Issuer {
    /// Whole DER elements.
    pub(crate) name: Vec<u8>,
    pub(crate) spki: Vec<u8>,
    pub(crate) may_sign_crls: bool,
}

impl Issuer {
    /// From the issuer's own certificate.
    pub fn from_cert(der: &[u8]) -> Option<Self> {
        let c = Cert::parse(der)?;
        Some(Issuer { name: c.subject.to_vec(), spki: c.spki.to_vec(), may_sign_crls: c.may(6) })
    }
    /// From a trust anchor as rustls-webpki keeps them: the contents of its
    /// subject and SubjectPublicKeyInfo, without their SEQUENCE headers.
    pub fn from_anchor(subject: &[u8], spki: &[u8]) -> Self {
        Issuer { name: der::wrap(der::SEQ, subject), spki: der::wrap(der::SEQ, spki), may_sign_crls: true }
    }
    /// The subjectPublicKey's bytes, which key hashes cover.
    pub(crate) fn key(&self) -> Option<&[u8]> {
        spki_key(&self.spki)
    }
}

pub(crate) fn spki_key(spki: &[u8]) -> Option<&[u8]> {
    let mut r = der::only(spki, der::SEQ)?.inside();
    r.take(der::SEQ)?;
    let key = der::bit_bytes(&r.take(der::BITS)?)?;
    r.end()?;
    Some(key)
}

/// Did the key in `spki` sign `message`? Only with the algorithms the caller
/// brought (webpki's: no SHA-1, no MD5, no RSA under 2048 bits).
pub fn signed_by(spki: &[u8], message: &[u8], alg: &Tlv<'_>, signature: &[u8], env: &dyn Env) -> bool {
    let Some(key_alg) = der::only(spki, der::SEQ).and_then(|s| s.inside().take(der::SEQ)) else { return false };
    let Some(key) = spki_key(spki) else { return false };
    env.algorithms()
        .iter()
        .any(|a| a.public_key_alg_id().as_ref() == key_alg.body && a.signature_alg_id().as_ref() == alg.body && a.verify_signature(key, message, signature).is_ok())
}
