//! crypt32's certificate chains: CertGetCertificateChain builds one and says
//! what's wrong with each certificate in it, CertVerifyCertificateChainPolicy
//! turns that into one error for a purpose, and CertVerifyRevocation looks up
//! certificates on their own.
//!
//! Issuers come from the store the program gives and from the roots
//! (Mozilla's, C:\system\certs, or a chain engine's own); missing ones aren't
//! fetched. A chain that looks right here is then also put to rustls-webpki,
//! which Schannel uses, so the two agree and name constraints are applied.
//!
//! Revocation (revoke.rs) is looked up only for a chain that ends in a
//! trusted root with every signature right: the addresses to ask come out of
//! the certificates. For other chains the status stays unknown.

use crate::certs::{self, make_store, parse_cert, set_error, Cert, CertContext, CertStore};
use crate::der;
use crate::revoke::{self, Checker, Issuer, Limits, Options, Verdict};
use crate::trust::{self, cert_signed_by};
use rustls::pki_types::{CertificateDer, ServerName, UnixTime};
use std::collections::HashSet;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

const ERROR_FILE_NOT_FOUND: u32 = 2;
const E_INVALIDARG: u32 = 0x8007_0057;

// CERT_TRUST_STATUS's errors.
const NOT_TIME_VALID: u32 = 0x1;
const IS_REVOKED: u32 = 0x4;
const NOT_SIGNATURE_VALID: u32 = 0x8;
const NOT_VALID_FOR_USAGE: u32 = 0x10;
const UNTRUSTED_ROOT: u32 = 0x20;
const REVOCATION_UNKNOWN: u32 = 0x40;
const INVALID_EXTENSION: u32 = 0x100;
const INVALID_BASIC_CONSTRAINTS: u32 = 0x400;
const NOT_SUPPORTED_NAME_CONSTRAINT: u32 = 0x1000;
const NOT_PERMITTED_NAME_CONSTRAINT: u32 = 0x4000;
const PARTIAL_CHAIN: u32 = 0x1_0000;
const WEAK_SIGNATURE: u32 = 0x10_0000;
const OFFLINE_REVOCATION: u32 = 0x100_0000;
const NOT_SUPPORTED_CRITICAL_EXT: u32 = 0x800_0000;
// And its information.
const KEY_MATCH_ISSUER: u32 = 0x2;
const NAME_MATCH_ISSUER: u32 = 0x4;
const SELF_SIGNED: u32 = 0x8;
const PREFERRED_ISSUER: u32 = 0x100;

const EXT_SUBJECT_KEY: &[u8] = &[0x55, 29, 14];
const EXT_KEY_USAGE: &[u8] = &[0x55, 29, 15];
const EXT_BASIC_CONSTRAINTS: &[u8] = &[0x55, 29, 19];
const EXT_NAME_CONSTRAINTS: &[u8] = &[0x55, 29, 30];
const EXT_AUTHORITY_KEY: &[u8] = &[0x55, 29, 35];
const EXT_EKU: &[u8] = &[0x55, 29, 37];
/// Those understood when critical: the above, subjectAltName, certificate
/// policies and their constraints (which need no policy to be there), CRL
/// distribution points, inhibitAnyPolicy.
const KNOWN: &[u8] = &[14, 15, 17, 19, 30, 31, 32, 35, 36, 37, 54];
const ANY_EKU: &[u8] = &[0x55, 29, 37, 0];
const EKU_SERVER: &[u8] = &[0x2B, 6, 1, 5, 5, 7, 3, 1];
const EKU_CLIENT: &[u8] = &[0x2B, 6, 1, 5, 5, 7, 3, 2];

// -----| roots |-----

/// The root certificate with this subject and key (their contents, as a
/// trust anchor has them).
pub fn root_certificate(subject: &[u8], spki: &[u8]) -> Option<Vec<u8>> {
    let is = |d: &[u8]| parse_cert(d).is_some_and(|c| c.subject.body == subject && c.spki.body == spki);
    let known = webpki_root_certs::TLS_SERVER_ROOT_CERTS.iter().find(|d| is(d)).map(|d| d.to_vec());
    known.or_else(|| crate::added_roots().into_iter().find(|d| is(d)))
}

fn system_roots() -> Vec<Vec<u8>> {
    webpki_root_certs::TLS_SERVER_ROOT_CERTS.iter().map(|d| d.to_vec()).chain(crate::added_roots()).collect()
}

// -----| chain engines |-----

const MAGIC: usize = 0x5645_494C_454E_474E;

pub struct Engine {
    magic: usize,
    /// hExclusiveRoot: these roots instead of the system's.
    exclusive: Option<Vec<Vec<u8>>>,
    /// hRestrictedRoot: only the system's that are also here.
    restricted: Option<Vec<Vec<u8>>>,
    more: Vec<Vec<u8>>,
}

unsafe fn get<T: Copy>(p: *const u8, at: usize) -> T {
    unsafe { (p.add(at) as *const T).read_unaligned() }
}

#[no_mangle]
pub unsafe extern "system" fn CertCreateCertificateChainEngine(config: *const u8, out: *mut *mut Engine) -> i32 {
    if config.is_null() || out.is_null() || unsafe { get::<u32>(config, 0) } < 64 {
        set_error(E_INVALIDARG);
        return 0;
    }
    let store = |at: usize| {
        let s: *const CertStore = unsafe { get(config, at) };
        (!s.is_null()).then(|| certs::store_certs(s))
    };
    let mut more = store(24).unwrap_or_default();
    let (n, list): (u32, *const *const CertStore) = unsafe { (get(config, 32), get(config, 40)) };
    if !list.is_null() {
        for i in 0..n as usize {
            more.extend(certs::store_certs(unsafe { *list.add(i) }));
        }
    }
    let exclusive = if unsafe { get::<u32>(config, 0) } >= 72 { store(64) } else { None };
    unsafe { *out = Box::into_raw(Box::new(Engine { magic: MAGIC, exclusive, restricted: store(8), more })) };
    1
}

/// None for NULL and the built-in engines (HCCE_LOCAL_MACHINE 1, HCCE_SERIAL 2).
unsafe fn engine<'a>(e: *const Engine) -> Option<&'a Engine> {
    if (e as usize) < 0x1_0000 {
        return None;
    }
    Some(unsafe { &*e }).filter(|e| e.magic == MAGIC)
}

#[no_mangle]
pub unsafe extern "system" fn CertFreeCertificateChainEngine(e: *mut Engine) {
    if unsafe { engine(e) }.is_some() {
        unsafe {
            (*e).magic = 0;
            drop(Box::from_raw(e));
        }
    }
}

// -----| building |-----

/// A chain as built: certificates from the end up, and whether it ends in a
/// trusted root.
struct Built {
    certs: Vec<Vec<u8>>,
    trusted: bool,
}

const LONGEST: usize = 10;
/// Signature checks before giving up on finding a better chain.
const TRIES: usize = 60;

struct Search<'a> {
    roots: &'a [Vec<u8>],
    others: &'a [Vec<u8>],
    tries: usize,
    best: Option<Built>,
}

impl Search<'_> {
    /// Tries every issuer with the right name and key, roots first, until a
    /// trusted root is reached. True when it was.
    fn climb(&mut self, path: &mut Vec<Vec<u8>>) -> bool {
        let top = path.last().unwrap().clone();
        let Some(cert) = parse_cert(&top) else { return false };
        if self.roots.contains(&top) {
            self.best = Some(Built { certs: path.clone(), trusted: true });
            return true;
        }
        let self_signed = cert.issuer.whole == cert.subject.whole && cert_signed_by(&cert, &cert);
        if !self_signed && path.len() < LONGEST {
            for list in [self.roots, self.others] {
                for d in list {
                    let Some(c) = parse_cert(d) else { continue };
                    if c.subject.whole != cert.issuer.whole || path.contains(d) {
                        continue;
                    }
                    if self.tries == 0 {
                        break;
                    }
                    self.tries -= 1;
                    if cert_signed_by(&cert, &c) {
                        path.push(d.clone());
                        let done = self.climb(path);
                        path.pop();
                        if done {
                            return true;
                        }
                    }
                }
            }
        }
        // Not trusted: keep the longest there was.
        if self.best.as_ref().is_none_or(|b| b.certs.len() < path.len()) {
            self.best = Some(Built { certs: path.clone(), trusted: false });
        }
        false
    }
}

struct Element {
    der: Vec<u8>,
    error: u32,
    info: u32,
    /// When it was looked up, or should have been.
    revocation: Option<Verdict>,
}

struct Chain {
    elements: Vec<Element>,
    /// Errors of the chain and not of one certificate.
    error: u32,
}

/// CERT_USAGE_MATCH: the usages asked for (OID contents), all or any of them.
#[derive(Default)]
struct Usage {
    any: bool,
    oids: Vec<Vec<u8>>,
}

impl Usage {
    /// Does an extended key usage extension (or none) allow it?
    fn allowed(&self, c: &Cert<'_>) -> bool {
        let Some(e) = c.extension(EXT_EKU) else { return true };
        let Some((seq, _)) = der::read(e) else { return false };
        let has: HashSet<&[u8]> = seq.items().map(|o| o.body).collect();
        let ok = |o: &Vec<u8>| has.contains(o.as_slice()) || has.contains(ANY_EKU);
        self.oids.is_empty() || if self.any { self.oids.iter().any(ok) } else { self.oids.iter().all(ok) }
    }
}

struct Question<'a> {
    usage: Usage,
    /// Unix seconds the certificates must be valid at.
    time: u64,
    revocation: Option<(revoke::Scope, Options)>,
    roots: &'a [Vec<u8>],
    others: &'a [Vec<u8>],
    /// The OCSP response the end certificate came with.
    stapled: &'a [u8],
}

/// Path length from a BasicConstraints extension: (a CA?, pathLen).
fn basic_constraints(c: &Cert<'_>) -> (bool, Option<usize>) {
    let Some((seq, _)) = c.extension(EXT_BASIC_CONSTRAINTS).and_then(der::read) else { return (false, None) };
    let mut it = seq.items().peekable();
    let ca = it.next_if(|t| t.tag == der::BOOL).is_some_and(|t| t.body == [0xFF]);
    // A number too long to be one here means no limit worth the name; an
    // unreadable one, none allowed.
    let len = it.next().map(|t| t.body.iter().take(4).fold(0usize, |a, &b| a << 8 | b as usize));
    (ca, len)
}

fn may_sign_certs(c: &Cert<'_>) -> bool {
    c.extension(EXT_KEY_USAGE).is_none_or(|e| der::read(e).is_some_and(|(t, _)| t.body.get(1).is_some_and(|b| b & 0x04 != 0)))
}

/// Signed with an algorithm webpki accepts (not SHA-1)?
fn strongly_signed(c: &Cert<'_>, issuer: &Cert<'_>) -> bool {
    let mut spki = issuer.spki.items();
    let (Some(alg), Some(key), Some(sig)) = (spki.next(), issuer.key(), c.signature.body.get(1..)) else { return false };
    webpki::ALL_VERIFICATION_ALGS.iter().any(|a| a.public_key_alg_id().as_ref() == alg.body && a.signature_alg_id().as_ref() == c.outer_alg.body && a.verify_signature(key, c.tbs.whole, sig).is_ok())
}

fn build(leaf: &[u8], q: &Question<'_>) -> Chain {
    let mut s = Search { roots: q.roots, others: q.others, tries: TRIES, best: None };
    s.climb(&mut vec![leaf.to_vec()]);
    let built = s.best.unwrap_or(Built { certs: vec![leaf.to_vec()], trusted: false });
    let parsed: Vec<Option<Cert>> = built.certs.iter().map(|d| parse_cert(d)).collect();
    let mut error = 0;
    let mut elements = Vec::new();
    let last = parsed.len() - 1;
    for (i, c) in parsed.iter().enumerate() {
        let mut e = Element { der: built.certs[i].clone(), error: 0, info: PREFERRED_ISSUER, revocation: None };
        let Some(c) = c else {
            e.error |= INVALID_EXTENSION;
            elements.push(e);
            continue;
        };
        let root = i == last && built.trusted;
        if !c.valid_at(q.time) {
            e.error |= NOT_TIME_VALID;
        }
        let own = c.issuer.whole == c.subject.whole;
        if i < last {
            if let Some(up) = &parsed[i + 1] {
                if !strongly_signed(c, up) {
                    e.error |= WEAK_SIGNATURE | NOT_SIGNATURE_VALID;
                }
                // The key identifiers are [0] in one and an OCTET STRING in
                // the other.
                let aki = c.extension(EXT_AUTHORITY_KEY).and_then(der::read).and_then(|(s, _)| s.items().find(|t| t.tag == 0x80));
                let ski = up.extension(EXT_SUBJECT_KEY).and_then(der::read);
                e.info |= if matches!((aki, ski), (Some(a), Some((s, _))) if a.body == s.body) { KEY_MATCH_ISSUER } else { NAME_MATCH_ISSUER };
            }
        } else if own {
            e.info |= SELF_SIGNED;
            if !cert_signed_by(c, c) {
                e.error |= NOT_SIGNATURE_VALID;
            }
            if !root {
                e.error |= UNTRUSTED_ROOT;
            }
        } else if !root {
            error |= PARTIAL_CHAIN;
        }
        if i > 0 {
            let (ca, max) = basic_constraints(c);
            // Old roots have no extensions at all: trusted as they are.
            let old_root = root && c.extensions.is_empty();
            // The certificates between this one and the end.
            if !old_root && (!ca || !may_sign_certs(c) || max.is_some_and(|m| i - 1 > m)) {
                e.error |= INVALID_BASIC_CONSTRAINTS;
            }
        }
        // A root is trusted for what the list says, not what it says.
        if !root && !q.usage.allowed(c) {
            e.error |= NOT_VALID_FOR_USAGE;
        }
        for x in &c.extensions {
            let mut it = x.items();
            let (oid, critical) = (it.next(), it.next());
            let known = oid.is_some_and(|o| matches!(o.body, [0x55, 29, n] if KNOWN.contains(n)));
            if critical.is_some_and(|b| b.tag == der::BOOL && b.body != [0]) && !known {
                e.error |= NOT_SUPPORTED_CRITICAL_EXT | INVALID_EXTENSION;
            }
        }
        elements.push(e);
    }

    if error == 0 && elements.iter().all(|e| e.error == 0) && last > 0 {
        elements[0].error |= second_opinion(&built.certs, &parsed, q);
    }
    let sound = built.trusted && elements.iter().all(|e| e.error & (NOT_SIGNATURE_VALID | INVALID_EXTENSION) == 0);
    if let Some((scope, options)) = q.revocation {
        look_up(&mut elements, scope, options, sound, built.trusted, q.stapled);
    }
    Chain { elements, error }
}

/// What webpki says of a chain found right here: 0, or the error to report.
fn second_opinion(ders: &[Vec<u8>], parsed: &[Option<Cert<'_>>], q: &Question<'_>) -> u32 {
    let constrained = parsed.iter().flatten().any(|c| c.extension(EXT_NAME_CONSTRAINTS).is_some());
    let unsure = if constrained { NOT_SUPPORTED_NAME_CONSTRAINT } else { 0 };
    // webpki doesn't take a CA's certificate as the end of a chain.
    if parsed[0].as_ref().is_some_and(|c| basic_constraints(c).0) {
        return unsure;
    }
    let all: Vec<CertificateDer> = ders.iter().map(|d| CertificateDer::from(d.as_slice())).collect();
    let (Ok(end), Ok(root)) = (webpki::EndEntityCert::try_from(&all[0]), webpki::anchor_from_trusted_cert(&all[all.len() - 1])) else { return INVALID_EXTENSION };
    let usage: &[u8] = match q.usage.oids.first() {
        Some(o) if q.usage.oids.len() == 1 => o,
        // The usages were checked; webpki wants one, and without the
        // extension takes any.
        _ => {
            let own = parsed[0].as_ref().and_then(|c| c.extension(EXT_EKU)).and_then(der::read).and_then(|(s, _)| s.items().next());
            own.map_or(EKU_SERVER, |o| o.body)
        }
    };
    let time = UnixTime::since_unix_epoch(Duration::from_secs(q.time));
    // The verifier wants the usage to live as long as the program.
    let usage = webpki::KeyUsage::required_if_present(interned(usage));
    match end.verify_for_usage(webpki::ALL_VERIFICATION_ALGS, &[root], &all[1..all.len() - 1], time, usage, None, None) {
        Ok(_) => 0,
        Err(webpki::Error::NameConstraintViolation) => NOT_PERMITTED_NAME_CONSTRAINT,
        Err(webpki::Error::RequiredEkuNotFoundContext(_)) => NOT_VALID_FOR_USAGE,
        Err(_) => INVALID_EXTENSION | unsure,
    }
}

/// A usage's OID kept for good; there are few.
fn interned(oid: &[u8]) -> &'static [u8] {
    static KEPT: std::sync::Mutex<Vec<&'static [u8]>> = std::sync::Mutex::new(Vec::new());
    let mut kept = KEPT.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(k) = kept.iter().find(|k| **k == oid) {
        return k;
    }
    let new: &'static [u8] = Box::leak(oid.to_vec().into_boxed_slice());
    kept.push(new);
    new
}

fn look_up(elements: &mut [Element], scope: revoke::Scope, options: Options, sound: bool, trusted: bool, stapled: &[u8]) {
    let checker = Checker::new(&revoke::Windows, options);
    let last = elements.len() - 1;
    let ders: Vec<Vec<u8>> = elements.iter().map(|e| e.der.clone()).collect();
    for i in 0..elements.len() {
        let root = trusted && i == last;
        // Nobody stands above a root: only one that says where to ask is
        // looked up, and only when the program wants the whole chain. The
        // end certificate itself is always wanted.
        let wanted = match scope {
            _ if root && i > 0 => scope == revoke::Scope::Chain && veil_revocation::Cert::parse(&ders[i]).is_some_and(|c| c.names_a_source()),
            revoke::Scope::EndCertificate => i == 0,
            _ => true,
        };
        if !wanted {
            continue;
        }
        let v = match Issuer::from_cert(&ders[(i + 1).min(last)]) {
            Some(issuer) if sound => checker.check(&ders[i], &issuer, Some(stapled).filter(|_| i == 0)),
            _ => Verdict::Offline(veil_revocation::NoAnswer::NotCached),
        };
        elements[i].error |= match v {
            Verdict::Good { .. } => 0,
            Verdict::Revoked { .. } => IS_REVOKED,
            // Windows sets both for either; the exact error is in the
            // element's CERT_REVOCATION_INFO.
            Verdict::NoSource | Verdict::Offline(_) => REVOCATION_UNKNOWN | OFFLINE_REVOCATION,
        };
        elements[i].revocation = Some(v);
    }
}

// -----| CERT_CHAIN_CONTEXT |-----

#[repr(C)]
struct TrustStatus {
    error: u32,
    info: u32,
}

#[repr(C)]
struct RevocationInfo {
    size: u32,
    result: u32,
    oid: *const u8,
    specific: usize,
    has_freshness: i32,
    freshness: u32,
    crl_info: usize,
}

#[repr(C)]
struct ChainElement {
    size: u32,
    cert: *const CertContext,
    trust: TrustStatus,
    revocation: *const RevocationInfo,
    issuance_usage: usize,
    application_usage: usize,
    extended_error: usize,
}

#[repr(C)]
struct SimpleChain {
    size: u32,
    trust: TrustStatus,
    count: u32,
    elements: *const *const ChainElement,
    trust_list: usize,
    has_freshness: i32,
    freshness: u32,
}

/// CERT_CHAIN_CONTEXT, then what this file keeps behind it.
#[repr(C)]
pub struct ChainContext {
    size: u32,
    trust: TrustStatus,
    count: u32,
    chains: *const *const SimpleChain,
    lower_count: u32,
    lower: usize,
    has_freshness: i32,
    freshness: u32,
    flags: u32,
    id: [u32; 4],
    // Ours.
    refs: AtomicUsize,
    store: *mut CertStore,
    simple: Box<SimpleChain>,
    simple_list: Box<[*const SimpleChain]>,
    elements: Box<[ChainElement]>,
    element_list: Box<[*const ChainElement]>,
    infos: Box<[RevocationInfo]>,
}

const SIZE_CONTEXT: u32 = 72;

fn make_context(c: &Chain, flags: u32) -> *const ChainContext {
    let now = trust::now();
    let store = make_store(&c.elements.iter().map(|e| &e.der[..]).collect::<Vec<_>>(), 1);
    let certs = unsafe { &(*store).contexts };
    let age = |v: &Verdict| match v {
        Verdict::Good { this_update, .. } => Some(now.saturating_sub(*this_update).min(u32::MAX as u64) as u32),
        _ => None,
    };
    let infos: Box<[RevocationInfo]> = c
        .elements
        .iter()
        .map(|e| {
            let age = e.revocation.as_ref().and_then(age);
            RevocationInfo { size: 40, result: e.revocation.as_ref().map_or(0, revoke::error_of), oid: std::ptr::null(), specific: 0, has_freshness: age.is_some() as i32, freshness: age.unwrap_or(0), crl_info: 0 }
        })
        .collect();
    let elements: Box<[ChainElement]> = c
        .elements
        .iter()
        .enumerate()
        .map(|(i, e)| ChainElement {
            size: 56,
            cert: certs[i],
            trust: TrustStatus { error: e.error, info: e.info },
            revocation: if e.revocation.is_some() { &infos[i] } else { std::ptr::null() },
            issuance_usage: 0,
            application_usage: 0,
            extended_error: 0,
        })
        .collect();
    let element_list: Box<[*const ChainElement]> = elements.iter().map(|e| e as *const _).collect();
    let trust = || TrustStatus { error: c.elements.iter().fold(c.error, |a, e| a | e.error), info: PREFERRED_ISSUER };
    // The oldest answer, when every one looked up is good.
    let asked: Vec<Option<u32>> = c.elements.iter().filter_map(|e| e.revocation.as_ref()).map(age).collect();
    let oldest = asked.iter().copied().collect::<Option<Vec<u32>>>().and_then(|v| v.into_iter().max());
    let (has_freshness, freshness) = (oldest.is_some() as i32, oldest.unwrap_or(0));
    let simple = Box::new(SimpleChain { size: 40, trust: trust(), count: elements.len() as u32, elements: element_list.as_ptr(), trust_list: 0, has_freshness, freshness });
    let simple_list: Box<[*const SimpleChain]> = Box::new([&*simple as *const _]);
    Box::into_raw(Box::new(ChainContext {
        size: SIZE_CONTEXT,
        trust: trust(),
        count: 1,
        chains: simple_list.as_ptr(),
        lower_count: 0,
        lower: 0,
        has_freshness,
        freshness,
        flags,
        id: [0; 4],
        refs: AtomicUsize::new(1),
        store,
        simple,
        simple_list,
        elements,
        element_list,
        infos,
    }))
}

#[no_mangle]
pub unsafe extern "system" fn CertDuplicateCertificateChain(c: *const ChainContext) -> *const ChainContext {
    if let Some(c) = unsafe { c.as_ref() } {
        c.refs.fetch_add(1, Ordering::Relaxed);
    }
    c
}

#[no_mangle]
pub unsafe extern "system" fn CertFreeCertificateChain(c: *const ChainContext) {
    if !c.is_null() && unsafe { (*c).refs.fetch_sub(1, Ordering::AcqRel) } == 1 {
        let c = unsafe { Box::from_raw(c as *mut ChainContext) };
        unsafe { certs::CertCloseStore(c.store, 0) };
        // The lists go before what they point into.
        let ChainContext { simple, simple_list, elements, element_list, infos, .. } = *c;
        drop((simple_list, simple, element_list, elements, infos));
    }
}

// -----| CertGetCertificateChain |-----

const CHAIN_CACHE_ONLY_URL_RETRIEVAL: u32 = 0x4;
const CHAIN_REVOCATION_CHECK_END_CERT: u32 = 0x1000_0000;
const CHAIN_REVOCATION_CHECK_CHAIN: u32 = 0x2000_0000;
const CHAIN_REVOCATION_CHECK_CHAIN_EXCLUDE_ROOT: u32 = 0x4000_0000;
const CHAIN_REVOCATION_CHECK_CACHE_ONLY: u32 = 0x8000_0000;
const CHAIN_REVOCATION_ACCUMULATIVE_TIMEOUT: u32 = 0x0800_0000;

fn unix_of(filetime: u64) -> u64 {
    (filetime / 10_000_000).saturating_sub(11_644_473_600)
}

/// A timeout the program gave (0: the default). For each address, or with
/// `total` for everything together.
fn limits(ms: u32, total: bool) -> Limits {
    let d = Limits::default();
    match (ms, total) {
        (0, _) => d,
        (ms, true) => Limits { each_ms: ms as u64, total_ms: ms as u64 },
        (ms, false) => Limits { each_ms: ms as u64, total_ms: d.total_ms.max(ms as u64) },
    }
}

unsafe fn usage_match(p: *const u8) -> Option<Usage> {
    let (kind, n, list): (u32, u32, *const *const u8) = unsafe { (get(p, 0), get(p, 8), get(p, 16)) };
    let mut u = Usage { any: kind == 1, oids: Vec::new() };
    if n > 0 && list.is_null() {
        return None;
    }
    for i in 0..n as usize {
        u.oids.push(der::oid_bytes(&unsafe { certs::ansi(*list.add(i)) })?);
    }
    Some(u)
}

#[no_mangle]
pub unsafe extern "system" fn CertGetCertificateChain(engine_handle: *const Engine, cert: *const CertContext, time: *const u64, additional: *const CertStore, para: *const u8, flags: u32, _reserved: usize, out: *mut *const ChainContext) -> i32 {
    let Some(cert) = (unsafe { cert.as_ref() }).filter(|_| !out.is_null()) else {
        set_error(E_INVALIDARG);
        return 0;
    };
    let e = unsafe { engine(engine_handle) };
    let mut roots = match e.and_then(|e| e.exclusive.as_ref()) {
        // Only self-signed ones count as roots.
        Some(x) => x.iter().filter(|d| parse_cert(d).is_some_and(|c| c.issuer.whole == c.subject.whole)).cloned().collect(),
        None => system_roots(),
    };
    let mut others = certs::store_certs(additional);
    if let Some(e) = e {
        others.extend(e.more.iter().cloned());
        if let Some(r) = &e.restricted {
            roots.retain(|d| r.contains(d));
        }
    }
    let size = if para.is_null() { 0 } else { unsafe { get::<u32>(para, 0) } };
    let usage = if size >= 32 { unsafe { usage_match(para.add(8)) } } else { Some(Usage::default()) };
    let Some(usage) = usage else {
        set_error(E_INVALIDARG);
        return 0;
    };
    let (timeout, max_age) = if size >= 72 {
        let (t, check, age): (u32, i32, u32) = unsafe { (get(para, 56), get(para, 60), get(para, 64)) };
        (t, (check != 0).then_some(age as u64))
    } else {
        (0, None)
    };
    let scope = if flags & CHAIN_REVOCATION_CHECK_CHAIN != 0 {
        Some(revoke::Scope::Chain)
    } else if flags & CHAIN_REVOCATION_CHECK_CHAIN_EXCLUDE_ROOT != 0 {
        Some(revoke::Scope::ChainExcludeRoot)
    } else if flags & CHAIN_REVOCATION_CHECK_END_CERT != 0 {
        Some(revoke::Scope::EndCertificate)
    } else {
        None
    };
    let options = Options {
        cache_only: flags & (CHAIN_REVOCATION_CHECK_CACHE_ONLY | CHAIN_CACHE_ONLY_URL_RETRIEVAL) != 0,
        max_age,
        limits: limits(timeout, flags & CHAIN_REVOCATION_ACCUMULATIVE_TIMEOUT != 0),
    };
    let q = Question {
        usage,
        // Only the certificates' own dates: revocation is always as of now.
        time: if time.is_null() { trust::now() } else { unix_of(unsafe { time.read_unaligned() }) },
        revocation: scope.map(|s| (s, options)),
        roots: &roots,
        others: &others,
        stapled: &cert.stapled,
    };
    unsafe { *out = make_context(&build(cert.bytes(), &q), flags) };
    1
}

// -----| CertVerifyCertificateChainPolicy |-----

const POLICY_BASE: usize = 1;
const POLICY_SSL: usize = 4;

const IGNORE_NOT_TIME_VALID: u32 = 0x1;
const IGNORE_INVALID_BASIC_CONSTRAINTS: u32 = 0x8;
const ALLOW_UNKNOWN_CA: u32 = 0x10;
const IGNORE_WRONG_USAGE: u32 = 0x20;
const IGNORE_INVALID_NAME: u32 = 0x40;
const IGNORE_END_REV_UNKNOWN: u32 = 0x100;
const IGNORE_CA_REV_UNKNOWN: u32 = 0x400;
const IGNORE_ROOT_REV_UNKNOWN: u32 = 0x800;
const IGNORE_NOT_SUPPORTED_CRITICAL_EXT: u32 = 0x2000;

const SSL_IGNORE_REVOCATION: u32 = 0x80;
const SSL_IGNORE_UNKNOWN_CA: u32 = 0x100;
const SSL_IGNORE_WRONG_USAGE: u32 = 0x200;
const SSL_IGNORE_CN_INVALID: u32 = 0x1000;
const SSL_IGNORE_DATE_INVALID: u32 = 0x2000;
const AUTHTYPE_CLIENT: u32 = 1;
const AUTHTYPE_SERVER: u32 = 2;

const TRUST_E_CERT_SIGNATURE: u32 = 0x8009_6004;
const TRUST_E_BASIC_CONSTRAINTS: u32 = 0x8009_6019;
const CERT_E_CRITICAL: u32 = 0x800B_0105;
const CERT_E_CN_NO_MATCH: u32 = 0x800B_010F;
const CERT_E_INVALID_NAME: u32 = 0x800B_0114;

/// The error a policy gives a chain: (error, element or -1).
fn judge(c: &ChainContext, flags: u32, ssl: Option<(u32, u32, Option<String>)>) -> (u32, i32) {
    let has = |bit: u32| c.elements.iter().position(|e| e.trust.error & bit != 0).map(|i| i as i32);
    let checks = ssl.as_ref().map_or(0, |s| s.1);
    let last = c.elements.len() - 1;

    if let Some(i) = has(NOT_SIGNATURE_VALID) {
        return (TRUST_E_CERT_SIGNATURE, i);
    }
    if flags & ALLOW_UNKNOWN_CA == 0 && checks & SSL_IGNORE_UNKNOWN_CA == 0 {
        if let Some(i) = has(UNTRUSTED_ROOT) {
            return (trust::CERT_E_UNTRUSTEDROOT, i);
        }
        if c.trust.error & PARTIAL_CHAIN != 0 {
            return (trust::CERT_E_CHAINING, -1);
        }
    }
    // Revoked is certain, so it comes before what a program may shrug off;
    // not having been able to check comes last.
    if checks & SSL_IGNORE_REVOCATION == 0 {
        if let Some(i) = has(IS_REVOKED) {
            return (revoke::CRYPT_E_REVOKED, i);
        }
    }
    if flags & IGNORE_NOT_TIME_VALID == 0 && checks & SSL_IGNORE_DATE_INVALID == 0 {
        if let Some(i) = has(NOT_TIME_VALID) {
            return (trust::CERT_E_EXPIRED, i);
        }
    }
    if flags & IGNORE_INVALID_BASIC_CONSTRAINTS == 0 {
        if let Some(i) = has(INVALID_BASIC_CONSTRAINTS) {
            return (TRUST_E_BASIC_CONSTRAINTS, i);
        }
    }
    if flags & IGNORE_INVALID_NAME == 0 {
        if let Some(i) = has(NOT_PERMITTED_NAME_CONSTRAINT | NOT_SUPPORTED_NAME_CONSTRAINT) {
            return (CERT_E_INVALID_NAME, i);
        }
    }
    if flags & IGNORE_NOT_SUPPORTED_CRITICAL_EXT == 0 {
        if let Some(i) = has(NOT_SUPPORTED_CRITICAL_EXT | INVALID_EXTENSION) {
            return (CERT_E_CRITICAL, i);
        }
    }
    if flags & IGNORE_WRONG_USAGE == 0 && checks & SSL_IGNORE_WRONG_USAGE == 0 {
        if let Some(i) = has(NOT_VALID_FOR_USAGE) {
            return (trust::CERT_E_WRONG_USAGE, i);
        }
        let oid = match ssl.as_ref().map(|s| s.0) {
            Some(AUTHTYPE_SERVER) => Some(EKU_SERVER),
            Some(AUTHTYPE_CLIENT) => Some(EKU_CLIENT),
            _ => None,
        };
        if let Some(oid) = oid {
            let u = Usage { any: false, oids: vec![oid.to_vec()] };
            // Not the root's own: it's trusted for what the list says.
            let trusted_root = c.trust.error & (UNTRUSTED_ROOT | PARTIAL_CHAIN) == 0 && last > 0;
            let count = if trusted_root { last } else { last + 1 };
            if let Some(i) = c.elements[..count].iter().position(|e| !parse_cert(unsafe { (*e.cert).bytes() }).is_some_and(|p| u.allowed(&p))) {
                return (trust::CERT_E_WRONG_USAGE, i as i32);
            }
        }
    }
    if checks & SSL_IGNORE_CN_INVALID == 0 {
        if let Some(name) = ssl.and_then(|s| s.2) {
            let der = CertificateDer::from(unsafe { (*c.elements[0].cert).bytes() });
            // subjectAltName only, as Schannel here and every browser; not
            // the subject's common name.
            let ok = ServerName::try_from(name.as_str()).is_ok_and(|n| webpki::EndEntityCert::try_from(&der).is_ok_and(|e| e.verify_is_valid_for_subject_name(&n).is_ok()));
            if !ok {
                return (CERT_E_CN_NO_MATCH, 0);
            }
        }
    }
    if checks & SSL_IGNORE_REVOCATION == 0 {
        let mut worst = (0, -1);
        for (i, e) in c.elements.iter().enumerate() {
            let ignored = if i == 0 {
                IGNORE_END_REV_UNKNOWN
            } else if i == last {
                IGNORE_ROOT_REV_UNKNOWN
            } else {
                IGNORE_CA_REV_UNKNOWN
            };
            if e.trust.error & REVOCATION_UNKNOWN == 0 || flags & ignored != 0 {
                continue;
            }
            // Offline before "nobody to ask".
            let result = c.infos[i].result;
            if worst.0 == 0 || (worst.0 != revoke::CRYPT_E_REVOCATION_OFFLINE && result == revoke::CRYPT_E_REVOCATION_OFFLINE) {
                worst = (result, i as i32);
            }
        }
        return worst;
    }
    (0, -1)
}

/// The base and SSL policies. Others fail, as on Windows for an unknown one.
#[no_mangle]
pub unsafe extern "system" fn CertVerifyCertificateChainPolicy(policy: usize, chain: *const ChainContext, para: *const u8, status: *mut u8) -> i32 {
    let Some(c) = (unsafe { chain.as_ref() }).filter(|_| !status.is_null()) else {
        set_error(E_INVALIDARG);
        return 0;
    };
    if policy != POLICY_BASE && policy != POLICY_SSL {
        set_error(ERROR_FILE_NOT_FOUND);
        return 0;
    }
    let (flags, extra): (u32, *const u8) = if para.is_null() { (0, std::ptr::null()) } else { unsafe { (get(para, 4), get(para, 8)) } };
    let ssl = (policy == POLICY_SSL && !extra.is_null()).then(|| unsafe {
        let name: *const u16 = get(extra, 16);
        let name = (!name.is_null()).then(|| certs::wide(name));
        (get::<u32>(extra, 4), get::<u32>(extra, 8), name)
    });
    let (error, element) = judge(c, flags, ssl);
    unsafe {
        (status.add(4) as *mut u32).write_unaligned(error);
        (status.add(8) as *mut i32).write_unaligned(if error == 0 { -1 } else { 0 });
        (status.add(12) as *mut i32).write_unaligned(element);
    }
    1
}

// -----| CertVerifyRevocation |-----

const CONTEXT_REVOCATION_TYPE: u32 = 1;
const REV_CHAIN_FLAG: u32 = 0x1;
const REV_CACHE_ONLY: u32 = 0x2;
const REV_ACCUMULATIVE_TIMEOUT: u32 = 0x4;

/// Looks certificates up, in order, up to the first that isn't good: its
/// place, and why, in the CERT_REVOCATION_STATUS. The issuer is the next one
/// (CERT_VERIFY_REV_CHAIN_FLAG), pIssuerCert, or in rgCertStore; without one
/// nothing can be checked.
#[no_mangle]
pub unsafe extern "system" fn CertVerifyRevocation(_encoding: u32, kind: u32, count: u32, list: *const *const CertContext, flags: u32, para: *const u8, status: *mut u8) -> i32 {
    if kind != CONTEXT_REVOCATION_TYPE || list.is_null() || count == 0 || status.is_null() || unsafe { get::<u32>(status, 0) } < 16 {
        set_error(E_INVALIDARG);
        return 0;
    }
    let list = unsafe { std::slice::from_raw_parts(list, count as usize) };
    let ders: Vec<&[u8]> = list.iter().filter_map(|c| unsafe { c.as_ref() }.map(|c| c.bytes())).collect();
    if ders.len() != list.len() {
        set_error(E_INVALIDARG);
        return 0;
    }
    let size = if para.is_null() { 0 } else { unsafe { get::<u32>(para, 0) } };
    let mut issuers: Vec<Vec<u8>> = Vec::new();
    if size >= 32 {
        let (one, n, stores): (*const CertContext, u32, *const *const CertStore) = unsafe { (get(para, 8), get(para, 16), get(para, 24)) };
        issuers.extend(unsafe { one.as_ref() }.map(|c| c.bytes().to_vec()));
        for i in 0..if stores.is_null() { 0 } else { n as usize } {
            issuers.extend(certs::store_certs(unsafe { *stores.add(i) }));
        }
    }
    let timeout = if size >= 56 { unsafe { get(para, 48) } } else { 0 };
    let options = Options { cache_only: flags & REV_CACHE_ONLY != 0, max_age: None, limits: limits(timeout, flags & REV_ACCUMULATIVE_TIMEOUT != 0) };
    let checker = Checker::new(&revoke::Windows, options);
    let mut out = (0u32, 0u32, 0u32);
    let mut oldest = None;
    for (i, d) in ders.iter().enumerate() {
        let next = ders.get(i + 1).filter(|_| flags & REV_CHAIN_FLAG != 0).map(|d| d.to_vec());
        let signed = |by: &Vec<u8>| matches!((parse_cert(d), parse_cert(by)), (Some(c), Some(p)) if c.issuer.whole == p.subject.whole && cert_signed_by(&c, &p));
        let itself = d.to_vec();
        let issuer = next.iter().chain(&issuers).chain([&itself]).find(|x| signed(x));
        let v = match issuer.and_then(|x| Issuer::from_cert(x)) {
            Some(by) => checker.check(d, &by, unsafe { list[i].as_ref() }.map(|c| c.stapled.as_slice())),
            None => Verdict::NoSource,
        };
        match v {
            Verdict::Good { this_update, .. } => oldest = Some(oldest.map_or(this_update, |o: u64| o.min(this_update))),
            v => {
                let reason = if let Verdict::Revoked { reason, .. } = v { reason as u32 } else { 0 };
                out = (i as u32, revoke::error_of(&v), reason);
                break;
            }
        }
    }
    unsafe {
        for (at, v) in [(4, out.0), (8, out.1), (12, out.2)] {
            (status.add(at) as *mut u32).write_unaligned(v);
        }
        if get::<u32>(status, 0) >= 24 {
            let age = if out.1 == 0 { oldest.map(|o| trust::now().saturating_sub(o) as u32) } else { None };
            (status.add(16) as *mut u32).write_unaligned(age.is_some() as u32);
            (status.add(20) as *mut u32).write_unaligned(age.unwrap_or(0));
        }
    }
    if out.1 != 0 {
        set_error(out.1);
        return 0;
    }
    1
}

const _: () = {
    assert!(std::mem::offset_of!(ChainContext, refs) == SIZE_CONTEXT as usize);
    assert!(std::mem::size_of::<SimpleChain>() == 40);
    assert!(std::mem::size_of::<ChainElement>() == 56);
    assert!(std::mem::size_of::<RevocationInfo>() == 40);
};
