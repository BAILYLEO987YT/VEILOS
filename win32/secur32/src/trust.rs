//! wintrust.dll's WinVerifyTrust: checking a program's or DLL's Authenticode
//! signature, for WINTRUST_ACTION_GENERIC_VERIFY_V2 on a file.
//!
//! It checks:
//! - that the file's image hash (the PE file minus its checksum, its
//!   certificate-table entry and the certificate table) matches the
//!   signature's SpcIndirectDataContent;
//! - that the signer's messageDigest attribute matches that content, and
//!   that the signer's certificate signed the attributes;
//! - that the certificate chains to a code-signing root, with the
//!   code-signing usage, valid now;
//! - that nothing in it has been revoked, when the program asks
//!   (WTD_REVOKE_WHOLECHAIN or WTD_REVOCATION_CHECK_*; Windows' default is
//!   not to look). Not being able to look is CERT_E_REVOCATION_FAILURE.
//!
//! Not yet: timestamps (a certificate that expired after signing fails),
//! catalog signatures, and secondary signatures (the first one
//! is checked). The roots are the code-signing roots below: two DigiCert
//! roots shipped in roots/, and a few from Mozilla's list (webpki-roots).
//!
//! What it found stays in the CRYPT_PROVIDER_DATA the WTHelper functions walk,
//! until WTD_STATEACTION_CLOSE.

use crate::certs::{self, parse_cert, parse_signed, set_error, Cert, CertStore, Msg};
use crate::der::{self, Flat, Tlv};
use crate::revoke;
use ring::{digest, signature};
use rustls::pki_types::{CertificateDer, TrustAnchor, UnixTime};

pub fn now() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs())
}

pub const TRUST_E_SUBJECT_FORM_UNKNOWN: u32 = 0x800B_0003;
pub const TRUST_E_PROVIDER_UNKNOWN: u32 = 0x800B_0001;
pub const TRUST_E_ACTION_UNKNOWN: u32 = 0x800B_0002;
pub const TRUST_E_NOSIGNATURE: u32 = 0x800B_0100;
pub const TRUST_E_BAD_DIGEST: u32 = 0x8009_6010;
pub const TRUST_E_NO_SIGNER_CERT: u32 = 0x8009_6002;
pub const NTE_BAD_SIGNATURE: u32 = 0x8009_0006;
pub const CERT_E_EXPIRED: u32 = 0x800B_0101;
pub const CERT_E_UNTRUSTEDROOT: u32 = 0x800B_0109;
pub const CERT_E_CHAINING: u32 = 0x800B_010A;
pub const CERT_E_REVOKED: u32 = 0x800B_010C;
pub const CERT_E_REVOCATION_FAILURE: u32 = 0x800B_010E;
pub const CERT_E_WRONG_USAGE: u32 = 0x800B_0110;

// -----| the PE file's signature |-----

pub struct PeSignature<'a> {
    pub pkcs7: &'a [u8],
    /// The byte ranges the image hash covers.
    pub hashed: [(usize, usize); 4],
}

fn u16_at(d: &[u8], at: usize) -> Option<usize> {
    Some(u16::from_le_bytes(d.get(at..at + 2)?.try_into().ok()?) as usize)
}
fn u32_at(d: &[u8], at: usize) -> Option<usize> {
    Some(u32::from_le_bytes(d.get(at..at + 4)?.try_into().ok()?) as usize)
}

/// The PKCS #7 signature in a PE file's certificate table, and what the
/// image hash covers.
pub fn pe_signature(d: &[u8]) -> Result<PeSignature<'_>, u32> {
    let bad = TRUST_E_SUBJECT_FORM_UNKNOWN;
    if d.get(..2) != Some(b"MZ") {
        return Err(bad);
    }
    let pe = u32_at(d, 0x3C).ok_or(bad)?;
    if d.get(pe..pe + 4) != Some(b"PE\0\0") {
        return Err(bad);
    }
    let opt = pe + 24;
    let (dirs, count_at) = match u16_at(d, opt).ok_or(bad)? {
        0x10B => (opt + 96, opt + 92),
        0x20B => (opt + 112, opt + 108),
        _ => return Err(bad),
    };
    if u32_at(d, count_at).ok_or(bad)? < 5 {
        return Err(TRUST_E_NOSIGNATURE);
    }
    let checksum = opt + 64;
    let dir = dirs + 4 * 8;
    let (off, size) = (u32_at(d, dir).ok_or(bad)?, u32_at(d, dir + 4).ok_or(bad)?);
    if off == 0 || size < 8 || off.checked_add(size).is_none_or(|e| e > d.len()) || off < dir + 8 {
        return Err(TRUST_E_NOSIGNATURE);
    }
    // WIN_CERTIFICATE: length, revision 2.0, WIN_CERT_TYPE_PKCS_SIGNED_DATA.
    let len = u32_at(d, off).ok_or(bad)?;
    if u16_at(d, off + 6) != Some(2) || len < 8 || len > size {
        return Err(TRUST_E_NOSIGNATURE);
    }
    Ok(PeSignature { pkcs7: &d[off + 8..off + len], hashed: [(0, checksum), (checksum + 4, dir), (dir + 8, off), (off + size, d.len())] })
}

// -----| algorithms |-----

fn hash_alg(oid: &[u8]) -> Option<&'static digest::Algorithm> {
    Some(match oid {
        [0x2B, 0x0E, 3, 2, 26] => &digest::SHA1_FOR_LEGACY_USE_ONLY,
        [0x60, 0x86, 0x48, 1, 0x65, 3, 4, 2, n] => match n {
            1 => &digest::SHA256,
            2 => &digest::SHA384,
            3 => &digest::SHA512,
            _ => return None,
        },
        _ => None?,
    })
}

const RSA: &[u8] = &[0x2A, 0x86, 0x48, 0x86, 0xF7, 0x0D, 1, 1];
const ECDSA_SHA: &[u8] = &[0x2A, 0x86, 0x48, 0xCE, 0x3D, 4, 3];
const EC_KEY: &[u8] = &[0x2A, 0x86, 0x48, 0xCE, 0x3D, 2, 1];

/// The ring algorithm for a signature algorithm OID (or rsaEncryption /
/// ecPublicKey with the digest named separately, as PKCS #7 signers do).
fn sig_alg(oid: &[u8], hash: Option<&'static digest::Algorithm>) -> Option<&'static dyn signature::VerificationAlgorithm> {
    let by_hash = |rsa: bool| -> Option<&'static dyn signature::VerificationAlgorithm> {
        let h = hash?;
        Some(if rsa {
            if h == &digest::SHA1_FOR_LEGACY_USE_ONLY {
                &signature::RSA_PKCS1_2048_8192_SHA1_FOR_LEGACY_USE_ONLY
            } else if h == &digest::SHA256 {
                &signature::RSA_PKCS1_2048_8192_SHA256
            } else if h == &digest::SHA384 {
                &signature::RSA_PKCS1_2048_8192_SHA384
            } else {
                &signature::RSA_PKCS1_2048_8192_SHA512
            }
        } else if h == &digest::SHA256 {
            &signature::ECDSA_P256_SHA256_ASN1
        } else if h == &digest::SHA384 {
            &signature::ECDSA_P384_SHA384_ASN1
        } else {
            return None;
        })
    };
    match oid {
        [p @ .., n] if p == RSA => match n {
            1 => by_hash(true),
            5 => Some(&signature::RSA_PKCS1_2048_8192_SHA1_FOR_LEGACY_USE_ONLY),
            11 => Some(&signature::RSA_PKCS1_2048_8192_SHA256),
            12 => Some(&signature::RSA_PKCS1_2048_8192_SHA384),
            13 => Some(&signature::RSA_PKCS1_2048_8192_SHA512),
            _ => None,
        },
        [p @ .., n] if p == ECDSA_SHA => match n {
            2 => Some(&signature::ECDSA_P256_SHA256_ASN1),
            3 => Some(&signature::ECDSA_P384_SHA384_ASN1),
            _ => None,
        },
        _ if oid == EC_KEY => by_hash(false),
        _ => None,
    }
}

fn alg_oid<'a>(alg: &Tlv<'a>) -> &'a [u8] {
    alg.items().next().map_or(&[][..], |t| t.body)
}

fn verify(alg: &'static dyn signature::VerificationAlgorithm, key: &[u8], msg: &[u8], sig: &[u8]) -> bool {
    signature::UnparsedPublicKey::new(alg, key).verify(msg, sig).is_ok()
}

/// Did `issuer`'s key sign `cert`?
pub fn cert_signed_by(cert: &Cert<'_>, issuer: &Cert<'_>) -> bool {
    // The algorithm is named twice, and only the inner one is signed: RFC
    // 5280 wants them equal.
    if cert.sig_alg.whole != cert.outer_alg.whole {
        return false;
    }
    let (Some(alg), Some(key), Some(sig)) = (sig_alg(alg_oid(&cert.outer_alg), None), issuer.key(), cert.signature.body.get(1..)) else { return false };
    verify(alg, key, cert.tbs.whole, sig)
}

// -----| code-signing roots |-----

/// Roots Windows trusts for code signing that Mozilla's TLS list no longer
/// carries: public certificates, exported from Windows' root store.
const SHIPPED_ROOTS: &[&[u8]] = &[include_bytes!("roots/DigiCertTrustedRootG4.der"), include_bytes!("roots/DigiCertAssuredIDRootCA.der")];

/// Roots from Mozilla's list also trusted for code signing, by name.
const MOZILLA_CODE_SIGNING_ROOTS: &[&str] = &["DigiCert Global Root G2", "USERTrust RSA Certification Authority", "GlobalSign"];

fn anchors() -> Vec<TrustAnchor<'static>> {
    let mut out: Vec<TrustAnchor<'static>> = SHIPPED_ROOTS.iter().filter_map(|d| webpki::anchor_from_trusted_cert(&CertificateDer::from(*d)).ok().map(|a| a.to_owned())).collect();
    out.extend(webpki_roots::TLS_SERVER_ROOTS.iter().filter(|a| {
        // The subject is the Name's contents: wrap it to read it.
        let n = a.subject.len();
        let mut name = vec![der::SEQ];
        match n {
            0..=0x7F => name.push(n as u8),
            0x80..=0xFF => name.extend([0x81, n as u8]),
            _ => name.extend([0x82, (n >> 8) as u8, n as u8]),
        }
        name.extend_from_slice(&a.subject);
        let Some((t, _)) = der::read(&name) else { return false };
        der::name_attrs(&t).iter().any(|(oid, v)| *oid == [0x55, 4, 3] && der::text(v).is_some_and(|cn| MOZILLA_CODE_SIGNING_ROOTS.contains(&cn.as_str())))
    }).cloned());
    out
}

const EKU: &[u8] = &[0x55, 29, 37];
const EKU_CODE_SIGNING: &[u8] = &[0x2B, 6, 1, 5, 5, 7, 3, 3];

// -----| Authenticode |-----

const OID_SPC_INDIRECT_DATA: &[u8] = &[0x2B, 6, 1, 4, 1, 0x82, 0x37, 2, 1, 4];
const OID_MESSAGE_DIGEST: &[u8] = &[0x2A, 0x86, 0x48, 0x86, 0xF7, 0x0D, 1, 9, 4];

/// What checking a file's signature found: the result, and how far it got.
pub struct Checked {
    pub result: u32,
    pub pkcs7: Option<Vec<u8>>,
    /// The signer's certificate, then the ones it chains through.
    pub chain: Vec<Vec<u8>>,
    pub root_trusted: bool,
}

pub fn check_file(data: &[u8], revocation: Option<(revoke::Scope, revoke::Options)>) -> Checked {
    let mut out = Checked { result: 0, pkcs7: None, chain: Vec::new(), root_trusted: false };
    out.result = match check(data, &mut out, revocation) {
        Ok(()) => 0,
        Err(e) => e,
    };
    out
}

fn check(data: &[u8], out: &mut Checked, revocation: Option<(revoke::Scope, revoke::Options)>) -> Result<(), u32> {
    let pe = pe_signature(data)?;
    out.pkcs7 = Some(pe.pkcs7.to_vec());
    let s = parse_signed(pe.pkcs7).ok_or(TRUST_E_NOSIGNATURE)?;
    // SpcIndirectDataContent: { data, DigestInfo { algorithm, digest } }.
    let content = s.content.filter(|_| s.content_type.body == OID_SPC_INDIRECT_DATA).ok_or(TRUST_E_NOSIGNATURE)?;
    let digest_info = content.items().nth(1).ok_or(TRUST_E_NOSIGNATURE)?;
    let mut di = digest_info.items();
    let (alg, want) = (di.next().ok_or(TRUST_E_NOSIGNATURE)?, di.next().ok_or(TRUST_E_NOSIGNATURE)?);
    let h = hash_alg(alg_oid(&alg)).ok_or(TRUST_E_BAD_DIGEST)?;
    let mut ctx = digest::Context::new(h);
    for (a, b) in pe.hashed {
        if a < b {
            ctx.update(&data[a..b]);
        }
    }
    if ctx.finish().as_ref() != want.body {
        return Err(TRUST_E_BAD_DIGEST);
    }

    // The signer: its messageDigest is the content's hash, and its
    // certificate signed the attributes (as a SET).
    let signer = s.signers.first().ok_or(TRUST_E_NOSIGNATURE)?;
    let sh = hash_alg(alg_oid(&signer.digest_alg)).ok_or(TRUST_E_BAD_DIGEST)?;
    let auth = signer.auth.ok_or(TRUST_E_BAD_DIGEST)?;
    let md = auth
        .items()
        .find_map(|a| {
            let mut it = a.items();
            (it.next()?.body == OID_MESSAGE_DIGEST).then(|| it.next()?.items().next())?
        })
        .ok_or(TRUST_E_BAD_DIGEST)?;
    if digest::digest(sh, content.body).as_ref() != md.body {
        return Err(TRUST_E_BAD_DIGEST);
    }
    let certs: Vec<(Tlv, Cert)> = s.certs.iter().filter_map(|t| Some((*t, parse_cert(t.whole)?))).collect();
    let serial = signer.serial.body;
    let (signer_der, signer_cert) = certs.iter().find(|(_, c)| c.issuer.whole == signer.issuer.whole && c.serial.body == serial).ok_or(TRUST_E_NO_SIGNER_CERT)?;
    out.chain.push(signer_der.whole.to_vec());
    let mut signed = auth.whole.to_vec();
    signed[0] = der::SET;
    let alg = sig_alg(alg_oid(&signer.enc_alg), Some(sh)).ok_or(NTE_BAD_SIGNATURE)?;
    if !verify(alg, signer_cert.key().ok_or(NTE_BAD_SIGNATURE)?, &signed, signer.enc_digest.body) {
        return Err(NTE_BAD_SIGNATURE);
    }

    // The chain, to a code-signing root, for code signing.
    let eku_ok = signer_cert.extension(EKU).and_then(|e| der::read(e)).is_some_and(|(seq, _)| seq.items().any(|o| o.body == EKU_CODE_SIGNING));
    let ee_der = CertificateDer::from(signer_der.whole);
    let ee = webpki::EndEntityCert::try_from(&ee_der).map_err(|_| CERT_E_CHAINING)?;
    let others: Vec<CertificateDer> = certs.iter().filter(|(t, _)| t.whole != signer_der.whole).map(|(t, _)| CertificateDer::from(t.whole)).collect();
    let roots = anchors();
    let time = UnixTime::since_unix_epoch(std::time::Duration::from_secs(now()));
    let path = ee
        .verify_for_usage(webpki::ALL_VERIFICATION_ALGS, &roots, &others, time, webpki::KeyUsage::required_if_present(EKU_CODE_SIGNING), None, None)
        .map_err(|e| match e {
            webpki::Error::CertExpired { .. } | webpki::Error::CertNotValidYet { .. } => CERT_E_EXPIRED,
            webpki::Error::UnknownIssuer => CERT_E_UNTRUSTEDROOT,
            webpki::Error::RequiredEkuNotFoundContext(_) => CERT_E_WRONG_USAGE,
            _ => CERT_E_CHAINING,
        })?;
    for c in path.intermediate_certificates() {
        out.chain.push(c.der().to_vec());
    }
    // The root itself, when it's one shipped here or the signature carries it.
    let anchor_subject = path.anchor().subject.as_ref().to_vec();
    let root = SHIPPED_ROOTS.iter().copied().chain(certs.iter().map(|(t, _)| t.whole)).find(|d| parse_cert(d).is_some_and(|c| c.subject.body == anchor_subject.as_slice() && c.issuer.whole == c.subject.whole));
    if let Some(r) = root {
        out.chain.push(r.to_vec());
        out.root_trusted = true;
    }
    if !eku_ok {
        return Err(CERT_E_WRONG_USAGE);
    }
    if let Some((scope, options)) = revocation {
        let between = out.chain.len() - out.root_trusted as usize;
        let path_certs: Vec<&[u8]> = out.chain[..between].iter().map(|c| c.as_slice()).collect();
        let anchor = revoke::Issuer::from_anchor(path.anchor().subject.as_ref(), path.anchor().subject_public_key_info.as_ref());
        let verdicts = revoke::check_path(&revoke::Checker::new(&revoke::Windows, options), &path_certs, &anchor, root, None, scope);
        revoke::Policy::default().judge(&verdicts).map_err(|e| match e {
            revoke::Refusal::Revoked => CERT_E_REVOKED,
            _ => CERT_E_REVOCATION_FAILURE,
        })?;
    }
    Ok(())
}

// -----| WinVerifyTrust |-----

/// WINTRUST_ACTION_GENERIC_VERIFY_V2 {00AAC56B-CD44-11d0-8CC2-00C04FC295EE}.
const GENERIC_VERIFY_V2: [u8; 16] = [0x6B, 0xC5, 0xAA, 0x00, 0x44, 0xCD, 0xD0, 0x11, 0x8C, 0xC2, 0x00, 0xC0, 0x4F, 0xC2, 0x95, 0xEE];

const WTD_CHOICE_FILE: u32 = 1;
const WTD_STATEACTION_IGNORE: u32 = 0;
const WTD_STATEACTION_VERIFY: u32 = 1;
const WTD_STATEACTION_CLOSE: u32 = 2;

/// CRYPT_PROVIDER_DATA (0xF0 bytes) first, so its address is the state's;
/// the rest is what it points at.
#[repr(C)]
struct State {
    data: [u64; 0xF0 / 8],
    sgnr: [u64; 0x40 / 8],
    certs: Vec<[u64; 0x58 / 8]>,
    signer_info: Box<[u64]>,
    store: *mut CertStore,
    stores: [*mut CertStore; 1],
    msg: *mut Msg,
}

fn put32(words: &mut [u64], at: usize, v: u32) {
    let b = unsafe { std::slice::from_raw_parts_mut(words.as_mut_ptr() as *mut u8, words.len() * 8) };
    b[at..at + 4].copy_from_slice(&v.to_le_bytes());
}
fn put64(words: &mut [u64], at: usize, v: u64) {
    words[at / 8] = v;
}

/// The state WinVerifyTrust keeps: what the WTHelper functions walk.
fn make_state(wvt: *const u8, action: *const u8, c: &Checked) -> *mut State {
    let pkcs7 = c.pkcs7.clone().unwrap_or_default();
    let signed = parse_signed(&pkcs7);
    let signer_info = signed.as_ref().and_then(|s| s.signers.first()).map(|sg| certs::signer_info(sg).boxed());
    let store = certs::make_store(&c.chain, 1);
    let st = Box::into_raw(Box::new(State {
        data: [0; 0xF0 / 8],
        sgnr: [0; 0x40 / 8],
        certs: vec![[0; 0x58 / 8]; c.chain.len()],
        signer_info: signer_info.unwrap_or_else(|| Flat::new(0x88).boxed()),
        store,
        stores: [store],
        msg: if signed.is_some() { Box::into_raw(Box::new(Msg { der: pkcs7.clone() })) } else { std::ptr::null_mut() },
    }));
    let s = unsafe { &mut *st };
    let has_signer = signed.as_ref().is_some_and(|s| !s.signers.is_empty());
    let contexts = unsafe { &(*store).contexts };
    let n = s.certs.len();
    for (i, pc) in s.certs.iter_mut().enumerate() {
        put32(pc, 0, 0x58);
        put64(pc, 8, contexts[i] as u64);
        put32(pc, 0x10, 1);
        put32(pc, 0x14, (c.root_trusted && i + 1 == n) as u32);
        put32(pc, 0x18, (c.root_trusted && i + 1 == n) as u32);
        put32(pc, 0x28, if i == 0 { c.result } else { 0 });
    }
    put32(&mut s.sgnr, 0, 0x40);
    put32(&mut s.sgnr, 0x0C, n as u32);
    put64(&mut s.sgnr, 0x10, s.certs.as_ptr() as u64);
    put64(&mut s.sgnr, 0x20, s.signer_info.as_ptr() as u64);
    put32(&mut s.sgnr, 0x28, c.result);
    put32(&mut s.data, 0, 0xF0);
    put64(&mut s.data, 8, wvt as u64);
    put64(&mut s.data, 0x20, action as u64);
    put32(&mut s.data, 0x58, 1);
    put64(&mut s.data, 0x60, s.stores.as_ptr() as u64);
    put32(&mut s.data, 0x68, 0x0001_0001);
    put64(&mut s.data, 0x70, s.msg as u64);
    if has_signer {
        put32(&mut s.data, 0x78, 1);
        put64(&mut s.data, 0x80, s.sgnr.as_ptr() as u64);
    }
    put32(&mut s.data, 0x98, WTD_CHOICE_FILE);
    put32(&mut s.data, 0xCC, c.result);
    st
}

fn free_state(st: *mut State) {
    if st.is_null() {
        return;
    }
    let s = unsafe { Box::from_raw(st) };
    unsafe {
        certs::CertCloseStore(s.store, 0);
        certs::CryptMsgClose(s.msg);
    }
}

const WTD_REVOKE_WHOLECHAIN: u32 = 1;
const WTD_REVOCATION_CHECK_NONE: u32 = 0x10;
const WTD_REVOCATION_CHECK_END_CERT: u32 = 0x20;
const WTD_REVOCATION_CHECK_CHAIN: u32 = 0x40;
const WTD_REVOCATION_CHECK_CHAIN_EXCLUDE_ROOT: u32 = 0x80;
const WTD_CACHE_ONLY_URL_RETRIEVAL: u32 = 0x1000;

/// What WINTRUST_DATA asks about revocation.
unsafe fn revocation_asked(wvt: *const u8) -> Option<(revoke::Scope, revoke::Options)> {
    let (whole, flags) = unsafe { (*(wvt.add(0x1C) as *const u32) == WTD_REVOKE_WHOLECHAIN, *(wvt.add(0x48) as *const u32)) };
    let scope = if flags & WTD_REVOCATION_CHECK_NONE != 0 {
        return None;
    } else if flags & WTD_REVOCATION_CHECK_CHAIN != 0 {
        revoke::Scope::Chain
    } else if flags & WTD_REVOCATION_CHECK_CHAIN_EXCLUDE_ROOT != 0 {
        revoke::Scope::ChainExcludeRoot
    } else if flags & WTD_REVOCATION_CHECK_END_CERT != 0 {
        revoke::Scope::EndCertificate
    } else if whole {
        revoke::Scope::Chain
    } else {
        return None;
    };
    Some((scope, revoke::Options { cache_only: flags & WTD_CACHE_ONLY_URL_RETRIEVAL != 0, ..Default::default() }))
}

unsafe fn file_path(wvt: *const u8) -> Option<String> {
    if unsafe { *(wvt.add(0x20) as *const u32) } != WTD_CHOICE_FILE {
        return None;
    }
    let file = unsafe { *(wvt.add(0x28) as *const *const u8) };
    if file.is_null() {
        return None;
    }
    let p = unsafe { *(file.add(8) as *const *const u16) };
    if p.is_null() {
        return None;
    }
    let mut n = 0;
    while unsafe { *p.add(n) } != 0 {
        n += 1;
    }
    Some(String::from_utf16_lossy(unsafe { std::slice::from_raw_parts(p, n) }))
}

#[no_mangle]
pub unsafe extern "system" fn WinVerifyTrust(_hwnd: usize, action: *const u8, wvt: *mut u8) -> i32 {
    if action.is_null() || wvt.is_null() {
        return TRUST_E_PROVIDER_UNKNOWN as i32;
    }
    if unsafe { std::slice::from_raw_parts(action, 16) } != GENERIC_VERIFY_V2 {
        return TRUST_E_PROVIDER_UNKNOWN as i32;
    }
    let state_at = unsafe { wvt.add(0x38) as *mut *mut State };
    let state_action = unsafe { *(wvt.add(0x30) as *const u32) };
    if state_action == WTD_STATEACTION_CLOSE {
        free_state(unsafe { *state_at });
        unsafe { *state_at = std::ptr::null_mut() };
        return 0;
    }
    if state_action != WTD_STATEACTION_IGNORE && state_action != WTD_STATEACTION_VERIFY {
        return TRUST_E_ACTION_UNKNOWN as i32;
    }
    let Some(path) = (unsafe { file_path(wvt) }) else { return TRUST_E_SUBJECT_FORM_UNKNOWN as i32 };
    let checked = match std::fs::read(&path) {
        Ok(d) => check_file(&d, unsafe { revocation_asked(wvt) }),
        Err(_) => Checked { result: certs::CRYPT_E_FILE_ERROR, pkcs7: None, chain: Vec::new(), root_trusted: false },
    };
    if state_action == WTD_STATEACTION_VERIFY {
        unsafe { *state_at = make_state(wvt, action, &checked) };
    }
    if checked.result != 0 {
        set_error(checked.result);
    }
    checked.result as i32
}

#[no_mangle]
pub unsafe extern "system" fn WinVerifyTrustEx(hwnd: usize, action: *const u8, wvt: *mut u8) -> i32 {
    unsafe { WinVerifyTrust(hwnd, action, wvt) }
}

#[no_mangle]
pub unsafe extern "system" fn WTHelperProvDataFromStateData(state: *mut u8) -> *mut u8 {
    state
}

#[no_mangle]
pub unsafe extern "system" fn WTHelperGetProvSignerFromChain(data: *const u8, signer: u32, counter: i32, _counter_index: u32) -> *const u8 {
    if data.is_null() || counter != 0 {
        return std::ptr::null();
    }
    let (n, list) = unsafe { (*(data.add(0x78) as *const u32), *(data.add(0x80) as *const *const u8)) };
    if signer >= n || list.is_null() {
        return std::ptr::null();
    }
    unsafe { list.add(0x40 * signer as usize) }
}

#[no_mangle]
pub unsafe extern "system" fn WTHelperGetProvCertFromChain(sgnr: *const u8, index: u32) -> *const u8 {
    if sgnr.is_null() {
        return std::ptr::null();
    }
    let (n, list) = unsafe { (*(sgnr.add(0x0C) as *const u32), *(sgnr.add(0x10) as *const *const u8)) };
    if index >= n || list.is_null() {
        return std::ptr::null();
    }
    unsafe { list.add(0x58 * index as usize) }
}
