//! A CA made here signs certificates, OCSP answers and CRLs, right and wrong
//! ones, and a pretend network serves them. (OpenSSL's own answers are used
//! by the QEMU test, win32/tests/revocation.)

use ring::rand::SystemRandom;
use ring::signature::{EcdsaKeyPair, KeyPair, ECDSA_P256_SHA256_ASN1_SIGNING as ALG};
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use veil_revocation::der::{wrap, BITS, BOOL, ENUM, GENERAL_TIME, INT, OCTETS, OID, SEQ, UTC_TIME};
use veil_revocation::*;

const NOW: u64 = 1_800_000_000; // 2027-01-15 08:00:00
const DAY: u64 = 86_400;

fn cat(parts: &[&[u8]]) -> Vec<u8> {
    parts.concat()
}
fn seq(parts: &[&[u8]]) -> Vec<u8> {
    wrap(SEQ, &cat(parts))
}
fn oid(o: &[u8]) -> Vec<u8> {
    wrap(OID, o)
}
fn date(tag: u8, unix: u64) -> Vec<u8> {
    let (days, s) = ((unix / DAY) as i64, unix % DAY);
    let z = days + 719468;
    let era = z / 146097;
    let doe = z - era * 146097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let (d, m) = (doy - (153 * mp + 2) / 5 + 1, if mp < 10 { mp + 3 } else { mp - 9 });
    let y = yoe + era * 400 + (m <= 2) as i64;
    let y = if tag == UTC_TIME { format!("{:02}", y % 100) } else { format!("{y:04}") };
    wrap(tag, format!("{y}{m:02}{d:02}{:02}{:02}{:02}Z", s / 3600, s / 60 % 60, s % 60).as_bytes())
}
const ECDSA_SHA256: &[u8] = &[0x2A, 0x86, 0x48, 0xCE, 0x3D, 4, 3, 2];
fn alg() -> Vec<u8> {
    seq(&[&oid(ECDSA_SHA256)])
}
fn name(cn: &str) -> Vec<u8> {
    seq(&[&wrap(0x31, &seq(&[&oid(&[0x55, 4, 3]), &wrap(0x0C, cn.as_bytes())]))])
}
fn ext(o: &[u8], critical: bool, value: &[u8]) -> Vec<u8> {
    let c = if critical { wrap(BOOL, &[0xFF]) } else { vec![] };
    seq(&[&oid(o), &c, &wrap(OCTETS, value)])
}
fn uri(u: &str) -> Vec<u8> {
    wrap(0x86, u.as_bytes())
}

struct Key(EcdsaKeyPair);
impl Key {
    fn new() -> Self {
        let rng = SystemRandom::new();
        let p = EcdsaKeyPair::generate_pkcs8(&ALG, &rng).unwrap();
        Key(EcdsaKeyPair::from_pkcs8(&ALG, p.as_ref(), &rng).unwrap())
    }
    fn bits(&self) -> &[u8] {
        self.0.public_key().as_ref()
    }
    fn spki(&self) -> Vec<u8> {
        let a = seq(&[&oid(&[0x2A, 0x86, 0x48, 0xCE, 0x3D, 2, 1]), &oid(&[0x2A, 0x86, 0x48, 0xCE, 0x3D, 3, 1, 7])]);
        seq(&[&a, &wrap(BITS, &cat(&[&[0], self.bits()]))])
    }
    fn signed(&self, tbs: Vec<u8>) -> Vec<u8> {
        let s = self.0.sign(&SystemRandom::new(), &tbs).unwrap();
        seq(&[&tbs, &alg(), &wrap(BITS, &cat(&[&[0], s.as_ref()]))])
    }
}

fn cert(by: &Key, issuer: &str, subject: &str, key: &Key, serial: u8, until: u64, exts: &[Vec<u8>]) -> Vec<u8> {
    let e = if exts.is_empty() { vec![] } else { wrap(0xA3, &wrap(SEQ, &exts.concat())) };
    by.signed(seq(&[&wrap(0xA0, &wrap(INT, &[2])), &wrap(INT, &[serial]), &alg(), &name(issuer), &seq(&[&date(UTC_TIME, NOW - 100 * DAY), &date(UTC_TIME, until)]), &name(subject), &key.spki(), &e]))
}

const OCSP: &str = "http://ocsp.test/";
const CRL: &str = "http://crl.test:8080/ca.crl";
fn aia(u: &str) -> Vec<u8> {
    ext(&[0x2B, 6, 1, 5, 5, 7, 1, 1], false, &seq(&[&seq(&[&oid(&[0x2B, 6, 1, 5, 5, 7, 0x30, 1]), &uri(u)])]))
}
fn cdp(u: &str) -> Vec<u8> {
    ext(&[0x55, 29, 31], false, &seq(&[&seq(&[&wrap(0xA0, &wrap(0xA0, &uri(u)))])]))
}

/// The world: a CA, an unrelated key, a certificate, what's served where.
struct World {
    ca: Key,
    other: Key,
    leaf: Vec<u8>,
    served: RefCell<HashMap<String, Vec<u8>>>,
    asked: RefCell<Vec<String>>,
    cache: RefCell<Cache>,
    clock: Cell<u64>,
    now: Cell<u64>,
    /// The OCSP answer, made for each request (for its nonce).
    #[allow(clippy::type_complexity)]
    responder: RefCell<Option<Box<dyn Fn(&World, Option<Vec<u8>>) -> Vec<u8>>>>,
}

const SERIAL: u8 = 7;

impl World {
    fn new(exts: &[Vec<u8>]) -> Self {
        let (ca, other) = (Key::new(), Key::new());
        let leaf = cert(&ca, "CA", "leaf", &Key::new(), SERIAL, NOW + DAY, exts);
        World { ca, other, leaf, served: Default::default(), asked: Default::default(), cache: Default::default(), clock: Cell::new(1), now: Cell::new(NOW), responder: RefCell::new(None) }
    }
    fn issuer(&self) -> Issuer {
        // As webpki gives anchors: contents only.
        let (n, k) = (name("CA"), self.ca.spki());
        Issuer::from_anchor(&n[2..], &k[2..])
    }
    fn id(&self, serial: u8) -> Vec<u8> {
        let h = |d: &[u8]| wrap(OCTETS, &self.digest(Hash::Sha256, d).unwrap());
        let a = seq(&[&oid(&[0x60, 0x86, 0x48, 1, 0x65, 3, 4, 2, 1])]);
        seq(&[&a, &h(&name("CA")), &h(self.ca.bits()), &wrap(INT, &[serial])])
    }
    fn check(&self, staple: Option<&[u8]>) -> Verdict {
        self.check_with(staple, Options::default())
    }
    fn check_with(&self, staple: Option<&[u8]>, o: Options) -> Verdict {
        Checker::new(self, o).check(&self.leaf, &self.issuer(), staple)
    }
    fn respond(&self, f: impl Fn(&World, Option<Vec<u8>>) -> Vec<u8> + 'static) {
        *self.responder.borrow_mut() = Some(Box::new(f));
    }
    fn serve(&self, u: &str, d: Vec<u8>) {
        self.served.borrow_mut().insert(u.into(), d);
    }
    fn asked(&self) -> usize {
        self.asked.borrow().len()
    }
}

impl Env for World {
    fn digest(&self, hash: Hash, data: &[u8]) -> Option<Vec<u8>> {
        use ring::digest as d;
        let a = match hash {
            Hash::Sha1 => &d::SHA1_FOR_LEGACY_USE_ONLY,
            Hash::Sha256 => &d::SHA256,
            Hash::Sha384 => &d::SHA384,
            Hash::Sha512 => &d::SHA512,
        };
        Some(d::digest(a, data).as_ref().to_vec())
    }
    fn algorithms(&self) -> &[&'static dyn pki_types::SignatureVerificationAlgorithm] {
        webpki::ALL_VERIFICATION_ALGS
    }
    fn random(&self, out: &mut [u8]) -> bool {
        ring::rand::SecureRandom::fill(&SystemRandom::new(), out).is_ok()
    }
    fn now(&self) -> u64 {
        self.now.get()
    }
    fn millis(&self) -> u64 {
        self.clock.get()
    }
    fn exchange(&self, host: &str, port: u16, request: &[u8], enough: &dyn Fn(&[u8]) -> bool, _limit: usize, timeout: u64) -> Result<Vec<u8>, ()> {
        let head = String::from_utf8_lossy(request).into_owned();
        let path = head.split(' ').nth(1).unwrap().to_string();
        let url = if port == 80 { format!("http://{host}{path}") } else { format!("http://{host}:{port}{path}") };
        self.asked.borrow_mut().push(url.clone());
        if url == OCSP {
            if let Some(f) = &*self.responder.borrow() {
                let at = request.windows(4).position(|w| w == b"\r\n\r\n").unwrap() + 4;
                let nonce_oid = [0x2B, 6, 1, 5, 5, 7, 0x30, 1, 2];
                let body = &request[at..];
                // OCTET STRING { OCTET STRING { 16 bytes } }
                let nonce = body.windows(9).position(|w| w == nonce_oid).map(|i| body[i + 13..i + 29].to_vec());
                return Ok(ok(&f(self, nonce)));
            }
        }
        match self.served.borrow().get(&url) {
            Some(d) => {
                // In pieces, as a network gives it.
                let mut n = 0;
                while n < d.len() {
                    n = (n + 700).min(d.len());
                    if enough(&d[..n]) {
                        break;
                    }
                }
                Ok(d[..n].to_vec())
            }
            None => {
                self.clock.set(self.clock.get() + timeout);
                Err(())
            }
        }
    }
    fn cache(&self, f: &mut dyn FnMut(&mut Cache)) {
        f(&mut self.cache.borrow_mut())
    }
}

fn ok(body: &[u8]) -> Vec<u8> {
    cat(&[format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n", body.len()).as_bytes(), body])
}

// -----| OCSP answers |-----

fn good() -> Vec<u8> {
    vec![0x80, 0]
}
fn unknown() -> Vec<u8> {
    vec![0x82, 0]
}
fn revoked(reason: u8) -> Vec<u8> {
    wrap(0xA1, &cat(&[&date(GENERAL_TIME, NOW - 5 * DAY), &wrap(0xA0, &wrap(ENUM, &[reason]))]))
}
struct Answer<'a> {
    serial: u8,
    status: Vec<u8>,
    this: u64,
    next: Option<u64>,
    signer: &'a Key,
    by_name: Option<&'a str>,
    certs: Vec<Vec<u8>>,
    nonce: Option<Vec<u8>>,
}
impl<'a> Answer<'a> {
    fn new(w: &'a World, status: Vec<u8>) -> Self {
        Answer { serial: SERIAL, status, this: NOW - DAY, next: Some(NOW + DAY), signer: &w.ca, by_name: None, certs: vec![], nonce: None }
    }
    fn make(&self, w: &World) -> Vec<u8> {
        let next = self.next.map(|n| wrap(0xA0, &date(GENERAL_TIME, n))).unwrap_or_default();
        let single = seq(&[&w.id(self.serial), &self.status, &date(GENERAL_TIME, self.this), &next]);
        let who = match self.by_name {
            Some(n) => wrap(0xA1, &name(n)),
            None => wrap(0xA2, &wrap(OCTETS, &w.digest(Hash::Sha1, self.signer.bits()).unwrap())),
        };
        let exts = self.nonce.as_ref().map(|n| wrap(0xA1, &seq(&[&ext(&[0x2B, 6, 1, 5, 5, 7, 0x30, 1, 2], false, &wrap(OCTETS, n))]))).unwrap_or_default();
        let tbs = seq(&[&who, &date(GENERAL_TIME, self.this), &seq(&[&single]), &exts]);
        let s = self.signer.0.sign(&SystemRandom::new(), &tbs).unwrap();
        let certs = if self.certs.is_empty() { vec![] } else { wrap(0xA0, &wrap(SEQ, &self.certs.concat())) };
        let basic = seq(&[&tbs, &alg(), &wrap(BITS, &cat(&[&[0], s.as_ref()])), &certs]);
        seq(&[&wrap(ENUM, &[0]), &wrap(0xA0, &seq(&[&oid(&[0x2B, 6, 1, 5, 5, 7, 0x30, 1, 1]), &wrap(OCTETS, &basic)]))])
    }
}

fn is_good(v: Verdict, s: Source) -> bool {
    matches!(v, Verdict::Good { source, .. } if source == s)
}
fn is_revoked(v: Verdict, s: Source) -> bool {
    matches!(v, Verdict::Revoked { source, .. } if source == s)
}
fn bad(b: Bad) -> Verdict {
    Verdict::Offline(NoAnswer::Bad(b))
}

#[test]
fn stapled() {
    let w = World::new(&[aia(OCSP)]);
    assert!(is_good(w.check(Some(&Answer::new(&w, good()).make(&w))), Source::Stapled));
    let v = w.check(Some(&Answer::new(&w, revoked(1)).make(&w)));
    assert_eq!(v, Verdict::Revoked { source: Source::Stapled, at: NOW - 5 * DAY, reason: 1 });
    assert_eq!(w.asked(), 0, "a staple that counts needs no network");
}

#[test]
fn a_staple_that_does_not_count_is_not_good() {
    let w = World::new(&[aia(OCSP)]);
    let a = || Answer::new(&w, good());
    let try_it = |a: Answer| w.check_with(Some(&a.make(&w)), Options { cache_only: true, ..Default::default() });
    let no = Verdict::Offline(NoAnswer::NotCached);
    assert_eq!(try_it(Answer { next: Some(NOW - 1), ..a() }), no);
    assert_eq!(try_it(Answer { this: NOW + 3600, ..a() }), no);
    assert_eq!(try_it(Answer { signer: &w.other, ..a() }), no);
    // The CA's name, another key.
    assert_eq!(try_it(Answer { signer: &w.other, by_name: Some("CA"), ..a() }), no);
    assert_eq!(try_it(Answer { serial: 8, ..a() }), no);
    assert_eq!(try_it(Answer { status: unknown(), ..a() }), no);
    // Old, with no word of when the next is due.
    assert_eq!(try_it(Answer { next: None, this: NOW - 2 * DAY, ..a() }), no);
    assert!(is_good(try_it(Answer { next: None, this: NOW - 3600, ..a() }), Source::Stapled));
    // Every byte counts.
    let whole = a().make(&w);
    let mut passed = 0;
    for i in 0..whole.len() {
        let mut d = whole.clone();
        d[i] ^= 1;
        passed += w.check_with(Some(&d), Options { cache_only: true, ..Default::default() }).is_good() as usize;
        assert!(!w.check_with(Some(&whole[..i]), Options { cache_only: true, ..Default::default() }).is_good());
    }
    assert_eq!(passed, 0);
}

#[test]
fn an_expired_revocation_still_counts_but_not_a_hold() {
    let w = World::new(&[aia(OCSP)]);
    let old = |r| Answer { this: NOW - 9 * DAY, next: Some(NOW - DAY), ..Answer::new(&w, revoked(r)) }.make(&w);
    assert!(is_revoked(w.check(Some(&old(1))), Source::Stapled));
    assert!(matches!(w.check(Some(&old(6))), Verdict::Offline(_)));
}

#[test]
fn asked_for() {
    let w = World::new(&[aia(OCSP)]);
    w.respond(|w, n| Answer { nonce: n, ..Answer::new(w, good()) }.make(w));
    assert!(is_good(w.check(None), Source::Ocsp));
    assert!(is_good(w.check(None), Source::Cache));
    assert_eq!(w.asked(), 1);
    // The cached answer runs out; the next says revoked.
    w.now.set(NOW + 2 * DAY);
    w.respond(|w, n| Answer { nonce: n, this: NOW + DAY, next: Some(NOW + 9 * DAY), ..Answer::new(w, revoked(4)) }.make(w));
    assert!(is_revoked(w.check(None), Source::Ocsp));
    assert_eq!(w.asked(), 2);
}

#[test]
fn nonce() {
    let w = World::new(&[aia(OCSP)]);
    w.respond(|w, n| {
        assert_eq!(n.unwrap().len(), 16);
        Answer { nonce: Some(vec![1; 16]), ..Answer::new(w, good()) }.make(w)
    });
    assert_eq!(w.check(None), bad(Bad::Nonce));
    // None at all: a prepared answer, taken on its dates.
    w.respond(|w, _| Answer::new(w, good()).make(w));
    assert!(is_good(w.check(None), Source::Ocsp));
}

#[test]
fn wrong_answers_from_the_responder() {
    let w = World::new(&[aia(OCSP)]);
    w.respond(|w, _| Answer { signer: &w.other, ..Answer::new(w, good()) }.make(w));
    assert_eq!(w.check(None), bad(Bad::Signer));
    w.respond(|w, _| Answer { next: Some(NOW - 60), ..Answer::new(w, good()) }.make(w));
    assert_eq!(w.check(None), bad(Bad::Expired));
    w.respond(|w, _| Answer { serial: 99, ..Answer::new(w, good()) }.make(w));
    assert_eq!(w.check(None), bad(Bad::OtherCertificate));
    w.respond(|_, _| seq(&[&wrap(ENUM, &[3])]));
    assert_eq!(w.check(None), bad(Bad::Refused(3)));
    w.respond(|w, _| Answer::new(w, unknown()).make(w));
    assert_eq!(w.check(None), Verdict::NoSource);
    assert!(w.cache.borrow().is_empty(), "nothing of that is kept");
}

#[test]
fn appointed_responders() {
    let eku = ext(&[0x55, 29, 37], false, &seq(&[&oid(&[0x2B, 6, 1, 5, 5, 7, 3, 9])]));
    let server = ext(&[0x55, 29, 37], false, &seq(&[&oid(&[0x2B, 6, 1, 5, 5, 7, 3, 1])]));
    let nocheck = ext(&[0x2B, 6, 1, 5, 5, 7, 0x30, 1, 5], false, &[5, 0]);
    let w = World::new(&[aia(OCSP)]);
    let r = Key::new();
    let try_it = |c: Vec<u8>| w.check_with(Some(&Answer { signer: &r, certs: vec![c], ..Answer::new(&w, good()) }.make(&w)), Options { cache_only: true, ..Default::default() }).is_good();
    let make = |by: &Key, issuer: &str, until: u64, e: &[Vec<u8>]| cert(by, issuer, "responder", &r, 50, until, e);
    assert!(try_it(make(&w.ca, "CA", NOW + DAY, &[eku.clone(), nocheck.clone()])));
    assert!(!try_it(make(&w.ca, "CA", NOW + DAY, &[server, nocheck.clone()])), "not for OCSP");
    assert!(!try_it(make(&w.ca, "CA", NOW + DAY, &[nocheck.clone()])), "no usage at all");
    assert!(!try_it(make(&w.ca, "CA", NOW + DAY, &[eku.clone()])), "its own revocation unchecked");
    assert!(!try_it(make(&w.ca, "CA", NOW - DAY, &[eku.clone(), nocheck.clone()])), "expired");
    assert!(!try_it(make(&w.other, "CA", NOW + DAY, &[eku.clone(), nocheck.clone()])), "appointed by another");
    assert!(!try_it(make(&r, "responder", NOW + DAY, &[eku, nocheck])), "appointed by itself");
}

// -----| CRLs |-----

struct List {
    serials: Vec<(u8, u8)>,
    this: u64,
    next: Option<u64>,
    exts: Vec<Vec<u8>>,
    issuer: &'static str,
}
impl List {
    fn new(serials: &[(u8, u8)]) -> Self {
        List { serials: serials.to_vec(), this: NOW - DAY, next: Some(NOW + DAY), exts: vec![], issuer: "CA" }
    }
    fn make(&self, by: &Key) -> Vec<u8> {
        let e: Vec<u8> = self.serials.iter().flat_map(|&(s, r)| seq(&[&wrap(INT, &[s]), &date(UTC_TIME, NOW - 3 * DAY), &seq(&[&ext(&[0x55, 29, 21], false, &wrap(ENUM, &[r]))])])).collect();
        let e = if e.is_empty() { e } else { wrap(SEQ, &e) };
        let x = if self.exts.is_empty() { vec![] } else { wrap(0xA0, &wrap(SEQ, &self.exts.concat())) };
        let next = self.next.map(|n| date(UTC_TIME, n)).unwrap_or_default();
        by.signed(seq(&[&wrap(INT, &[1]), &alg(), &name(self.issuer), &date(UTC_TIME, self.this), &next, &e, &x]))
    }
}

fn with_crl(f: impl Fn(&World) -> Vec<u8>) -> Verdict {
    let w = World::new(&[cdp(CRL)]);
    w.serve(CRL, ok(&f(&w)));
    w.check(None)
}

#[test]
fn crls() {
    assert!(is_good(with_crl(|w| List::new(&[]).make(&w.ca)), Source::Crl));
    assert!(is_good(with_crl(|w| List::new(&[(1, 0), (77, 0)]).make(&w.ca)), Source::Crl));
    assert!(is_revoked(with_crl(|w| List::new(&[(1, 0), (SERIAL, 1), (9, 0)]).make(&w.ca)), Source::Crl));
    assert_eq!(with_crl(|w| List::new(&[]).make(&w.other)), bad(Bad::Signer));
    assert_eq!(with_crl(|w| List { issuer: "Other", ..List::new(&[]) }.make(&w.ca)), bad(Bad::Signer));
    assert_eq!(with_crl(|w| List { next: Some(NOW - 9), ..List::new(&[]) }.make(&w.ca)), bad(Bad::Expired));
    assert_eq!(with_crl(|w| List { next: None, ..List::new(&[]) }.make(&w.ca)), bad(Bad::Expired));
    assert_eq!(with_crl(|w| List { this: NOW + 9999, ..List::new(&[]) }.make(&w.ca)), bad(Bad::NotYetValid));
    assert_eq!(with_crl(|_| b"<html>not here</html>".to_vec()), bad(Bad::Malformed));
}

#[test]
fn crls_for_something_else() {
    let idp = |v: Vec<u8>| vec![ext(&[0x55, 29, 28], true, &wrap(SEQ, &v))];
    let point = |u: &str| wrap(0xA0, &wrap(0xA0, &uri(u)));
    let with = |e: Vec<Vec<u8>>| with_crl(move |w| List { exts: e.clone(), ..List::new(&[]) }.make(&w.ca));
    assert!(with(idp(point(CRL))).is_good());
    assert!(with(idp(vec![0x81, 1, 0xFF])).is_good(), "users only, and it's one");
    for (what, e) in [
        ("another point", idp(point("http://crl.test:8080/other.crl"))),
        ("CAs only", idp(vec![0x82, 1, 0xFF])),
        ("some reasons", idp(vec![0x83, 2, 6, 0x40])),
        ("indirect", idp(vec![0x84, 1, 0xFF])),
        ("a delta", vec![ext(&[0x55, 29, 27], true, &wrap(INT, &[1]))]),
        ("unheard of", vec![ext(&[0x55, 29, 99], true, &[5, 0])]),
    ] {
        assert_eq!(with(e), bad(Bad::Scope), "{what}");
    }
}

#[test]
fn crl_when_ocsp_fails() {
    let w = World::new(&[aia(OCSP), cdp(CRL)]);
    w.serve(CRL, ok(&List::new(&[(SERIAL, 0)]).make(&w.ca)));
    assert!(is_revoked(w.check(None), Source::Crl), "the responder can't be reached");
    let w = World::new(&[aia(OCSP), cdp(CRL)]);
    w.respond(|w, _| Answer::new(w, unknown()).make(w));
    w.serve(CRL, ok(&List::new(&[]).make(&w.ca)));
    assert!(is_good(w.check(None), Source::Crl), "or doesn't know");
}

#[test]
fn nothing_to_ask_and_nobody_there() {
    assert_eq!(World::new(&[]).check(None), Verdict::NoSource);
    let w = World::new(&[aia(OCSP)]);
    assert_eq!(w.check(None), Verdict::Offline(NoAnswer::Unreachable));
    assert_eq!(w.clock.get(), 15_001, "one address, 15 seconds");
    assert_eq!(w.check(None), Verdict::Offline(NoAnswer::Unreachable), "still not good");
    assert_eq!((w.asked(), w.clock.get()), (1, 15_001), "and not waited for again");
    w.clock.set(80_000);
    w.check(None);
    assert_eq!(w.asked(), 2);
    // Two addresses share 20 seconds.
    let w = World::new(&[aia(OCSP), cdp(CRL)]);
    w.check(None);
    assert_eq!(w.clock.get(), 20_001);
}

#[test]
fn addresses() {
    for u in ["https://crl.test/a", "ldap://crl.test/a", "file:///etc/x", "http://a b/", "http://crl.test/a\r\nX: y", "http://u@crl.test/", "http:///a", "http://h:99999/", "http://[::1]/"] {
        let w = World::new(&[cdp(u)]);
        assert_eq!(w.check(None), Verdict::Offline(NoAnswer::Address), "{u}");
        assert_eq!(w.asked(), 0);
    }
}

#[test]
fn http_answers() {
    let serve = |f: &dyn Fn(Vec<u8>) -> Vec<u8>| {
        let w = World::new(&[cdp(CRL)]);
        let d = List::new(&[(3, 0); 120]).make(&w.ca);
        w.serve("http://two.test/x", ok(&d));
        w.serve(CRL, f(d));
        w.check(None)
    };
    let chunked = |d: Vec<u8>| {
        let (a, b) = d.split_at(1000);
        cat(&[b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n3E8\r\n", a, b"\r\n", format!("{:x};x=y\r\n", b.len()).as_bytes(), b, b"\r\n0\r\n\r\n"])
    };
    assert!(serve(&chunked).is_good());
    assert!(serve(&|d| cat(&[b"HTTP/1.0 200 OK\r\n\r\n", &d])).is_good());
    assert!(serve(&|_| b"HTTP/1.1 302 Found\r\nLocation: http://two.test/x\r\n\r\n".to_vec()).is_good());
    assert_eq!(serve(&|_| b"HTTP/1.1 302 Found\r\nLocation: https://two.test/x\r\n\r\n".to_vec()), Verdict::Offline(NoAnswer::Address));
    assert_eq!(serve(&|_| format!("HTTP/1.1 302 Found\r\nLocation: {CRL}\r\n\r\n").into_bytes()), Verdict::Offline(NoAnswer::Http(302)));
    assert_eq!(serve(&|d| cat(&[b"HTTP/1.1 404 Not Found\r\n\r\n", &d])), Verdict::Offline(NoAnswer::Http(404)));
    assert_eq!(serve(&|d| cat(&[format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n", d.len() + 1).as_bytes(), &d])), Verdict::Offline(NoAnswer::Http(200)), "cut short");
}

#[test]
fn a_cache_with_an_end() {
    let mut c = Cache::new();
    for i in 0..200u32 {
        c.put(i.to_le_bytes().to_vec(), vec![0; 100], 10, 5);
    }
    assert_eq!(c.len(), cache::ENTRIES);
    assert!(c.get(&199u32.to_le_bytes()).is_some() && c.get(&0u32.to_le_bytes()).is_none());
    for i in 0..5u32 {
        c.put(i.to_le_bytes().to_vec(), vec![0; 6 << 20], 10, 5);
    }
    assert!(c.len() <= 2);
    c.put(vec![1], vec![2], 30, 20);
    assert_eq!(c.len(), 1, "what ran out goes");
}

#[test]
fn policy_and_paths() {
    let g = Verdict::Good { source: Source::Crl, this_update: 0 };
    let r = Verdict::Revoked { source: Source::Crl, at: 0, reason: 0 };
    let o = Verdict::Offline(NoAnswer::Unreachable);
    let n = Verdict::NoSource;
    let hard = Policy::default();
    let soft = Policy { ignore_no_source: true, ignore_offline: true };
    assert_eq!(hard.judge(&[g, g]), Ok(()));
    assert_eq!(hard.judge(&[g, n]), Err(Refusal::NoSource));
    assert_eq!(hard.judge(&[n, o]), Err(Refusal::Offline));
    assert_eq!(soft.judge(&[n, o]), Ok(()));
    assert_eq!(soft.judge(&[n, o, r]), Err(Refusal::Revoked));
    assert_eq!(Policy { ignore_no_source: true, ..hard }.judge(&[o]), Err(Refusal::Offline));

    // leaf <- intermediate <- CA; the CA's CRL revokes the intermediate.
    let mut w = World::new(&[]);
    let mid = Key::new();
    let ca = ext(&[0x55, 29, 19], true, &seq(&[&wrap(BOOL, &[0xFF])]));
    let inter = cert(&w.ca, "CA", "Mid", &mid, 20, NOW + DAY, &[ca, cdp(CRL)]);
    w.leaf = cert(&mid, "Mid", "leaf", &Key::new(), 21, NOW + DAY, &[cdp("http://mid.test/m.crl")]);
    w.serve("http://mid.test/m.crl", ok(&List { issuer: "Mid", ..List::new(&[]) }.make(&mid)));
    w.serve(CRL, ok(&List::new(&[(20, 2)]).make(&w.ca)));
    let run = |s| check_path(&Checker::new(&w, Options::default()), &[&w.leaf, &inter], &w.issuer(), None, None, s);
    let end = run(Scope::EndCertificate);
    assert!(end.len() == 1 && end[0].is_good());
    let all = run(Scope::Chain);
    assert!(all.len() == 2 && all[0].is_good() && is_revoked(all[1], Source::Crl));
}
