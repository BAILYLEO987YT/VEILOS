//! Has a certificate been revoked? OCSP answers stapled to the TLS handshake,
//! OCSP asked for, and CRLs, for secur32.dll (Schannel, crypt32, wintrust)
//! and for a TLS client in the kernel.
//!
//! The three outcomes are kept apart, and "couldn't find out" is never
//! "good": `Verdict::Good` only comes from a current answer about this very
//! certificate, signed by its issuer or a responder the issuer appointed.
//! What to do with `NoSource` and `Offline` is the caller's policy, on
//! Windows the program's (`Policy`).
//!
//! The chain itself (signatures, names, dates, constraints) must have been
//! verified before: this only adds revocation.
//!
//! `Env` is what the caller brings. Fetching is plain HTTP only (http.rs), so
//! it can't come back here through a TLS connection of its own, and it blocks
//! the calling thread, for at most `Limits`: never call it from a thread that
//! must not wait.

#![no_std]
extern crate alloc;

pub mod cache;
mod crl;
pub mod der;
pub mod http;
mod ocsp;
mod x509;

use alloc::vec::Vec;
pub use cache::Cache;
use pki_types::SignatureVerificationAlgorithm;
pub use x509::{Cert, Issuer};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Hash {
    Sha1,
    Sha256,
    Sha384,
    Sha512,
}

/// What the checking needs from where it runs.
pub trait Env {
    fn digest(&self, hash: Hash, data: &[u8]) -> Option<Vec<u8>>;
    /// The signature algorithms accepted: webpki's list, or the caller's own.
    fn algorithms(&self) -> &[&'static dyn SignatureVerificationAlgorithm];
    /// Cryptographic random bytes; false when there are none.
    fn random(&self, out: &mut [u8]) -> bool;
    /// Unix seconds.
    fn now(&self) -> u64;
    /// A clock that only goes forward, in milliseconds.
    fn millis(&self) -> u64;
    /// Connect to `host`, send `request`, and read until `enough` says so or
    /// the server closes: what was read, or Err when that couldn't be done
    /// within `timeout` milliseconds, or gave more than `limit` bytes.
    #[allow(clippy::result_unit_err)]
    fn exchange(&self, host: &str, port: u16, request: &[u8], enough: &dyn Fn(&[u8]) -> bool, limit: usize, timeout: u64) -> Result<Vec<u8>, ()>;
    /// Runs `f` on the cache, holding its lock. Nothing here fetches or
    /// verifies while it does.
    fn cache(&self, f: &mut dyn FnMut(&mut Cache));
}

/// Why an answer that came doesn't count.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Bad {
    Malformed,
    /// OCSP's own error (RFC 6960 OCSPResponseStatus), which isn't signed.
    Refused(u8),
    /// Not signed by the issuer or a responder it appointed.
    Signer,
    Nonce,
    /// Signed, but about another certificate.
    OtherCertificate,
    /// A CRL that doesn't cover this certificate, or not for all reasons.
    Scope,
    NotYetValid,
    Expired,
}

/// Why no answer came.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NoAnswer {
    /// Not an http: address this can ask.
    Address,
    Unreachable,
    /// An HTTP status, or 0 for no HTTP at all.
    Http(u16),
    /// Only the cache was allowed, and it had nothing current.
    NotCached,
    Bad(Bad),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Source {
    Stapled,
    Cache,
    Ocsp,
    Crl,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Verdict {
    /// Not revoked, as of `this_update` (Unix seconds).
    Good { source: Source, this_update: u64 },
    /// `reason` is RFC 5280's CRLReason.
    Revoked { source: Source, at: u64, reason: u8 },
    /// Nobody to ask: the certificate names no source, or the one it names
    /// doesn't know it.
    NoSource,
    /// There is one, but no usable answer came from it.
    Offline(NoAnswer),
}

impl Verdict {
    pub fn is_good(&self) -> bool {
        matches!(self, Verdict::Good { .. })
    }
}

/// What a signed statement said.
enum Found {
    Good { this_update: u64, until: u64 },
    Revoked { at: u64, reason: u8, until: u64 },
    NotKnown,
}

const REASON_HOLD: u8 = 6;
const REASON_REMOVED: u8 = 8;
/// How far ahead the other side's clock may be.
const SKEW: u64 = 300;
/// How long an OCSP answer without a nextUpdate counts: it means newer
/// information is always there.
const NO_NEXT_UPDATE: u64 = 24 * 3600;
const OCSP_MAX: usize = 64 << 10;
/// Public CAs' largest CRLs are a few megabytes.
const CRL_MAX: usize = 10 << 20;
/// Addresses tried for each certificate.
const OCSP_URLS: usize = 2;
const CRL_URLS: usize = 4;

struct Rules {
    now: u64,
    max_age: Option<u64>,
}

impl Rules {
    /// Current? Then until when.
    fn fresh(&self, this: u64, next: Option<u64>) -> Result<u64, Bad> {
        let next = next.unwrap_or(this.saturating_add(NO_NEXT_UPDATE));
        if this > self.now + SKEW {
            return Err(Bad::NotYetValid);
        }
        if next < self.now || self.max_age.is_some_and(|m| self.now.saturating_sub(this) > m) {
            return Err(Bad::Expired);
        }
        Ok(next)
    }
    /// A revocation is for good, so an old statement of one still counts;
    /// except a hold, which may have been lifted since.
    fn revoked(&self, at: u64, reason: u8, this: u64, next: Option<u64>) -> Result<Found, Bad> {
        let fresh = self.fresh(this, next);
        if reason == REASON_REMOVED {
            return Err(Bad::Scope);
        }
        match fresh {
            Err(e) if reason == REASON_HOLD || e == Bad::NotYetValid => Err(e),
            _ => Ok(Found::Revoked { at, reason, until: fresh.unwrap_or(0) }),
        }
    }
}

/// How long to spend. The defaults are the ones Windows is known for: 15
/// seconds for each address, 20 for a whole chain.
#[derive(Clone, Copy, Debug)]
pub struct Limits {
    pub each_ms: u64,
    pub total_ms: u64,
}

impl Default for Limits {
    fn default() -> Self {
        Limits { each_ms: 15_000, total_ms: 20_000 }
    }
}

#[derive(Clone, Copy, Debug, Default)]
pub struct Options {
    /// Never use the network.
    pub cache_only: bool,
    /// No answer older than this many seconds, though it says it's current.
    pub max_age: Option<u64>,
    pub limits: Limits,
}

/// Checks a chain's certificates one after another, sharing the time.
pub struct Checker<'e> {
    env: &'e dyn Env,
    options: Options,
    rules: Rules,
    deadline: u64,
}

impl<'e> Checker<'e> {
    pub fn new(env: &'e dyn Env, options: Options) -> Self {
        let rules = Rules { now: env.now(), max_age: options.max_age };
        Checker { env, options, rules, deadline: env.millis().saturating_add(options.limits.total_ms) }
    }

    /// Has `cert` (DER), issued by `issuer`, been revoked? `stapled` is the
    /// OCSP response the server sent along, if it did.
    ///
    /// The stapled answer first, then the cache, then OCSP, then CRLs; the
    /// first that counts decides.
    pub fn check(&self, cert: &[u8], issuer: &Issuer, stapled: Option<&[u8]>) -> Verdict {
        let Some(c) = Cert::parse(cert) else { return Verdict::Offline(NoAnswer::Bad(Bad::Malformed)) };
        let env = self.env;
        let Some(id) = ocsp::cert_id(&c, issuer, env) else { return Verdict::Offline(NoAnswer::Bad(Bad::Malformed)) };
        let read_ocsp = |d: &[u8], nonce: Option<&[u8]>| ocsp::read(d, &c, issuer, nonce, &self.rules, env);

        let mut why = None;
        let mut unknown = false;
        if let Some(s) = stapled.filter(|s| !s.is_empty()) {
            match read_ocsp(s, None) {
                Ok(f) => {
                    if let Some(v) = verdict(&f, Source::Stapled) {
                        return v;
                    }
                    unknown = true;
                }
                Err(e) => why = Some(NoAnswer::Bad(e)),
            }
        }

        // http.rs turns away anything but http: here, and LDAP is common.
        let ocsp_urls = c.ocsp_urls();
        let points = c.crl_points();
        let crl_urls: Vec<_> = points.iter().flat_map(|p| p.urls().into_iter().map(move |u| (p, u))).take(CRL_URLS).collect();

        if let Some(d) = self.cached(&id) {
            if let Some(v) = read_ocsp(&d, None).ok().and_then(|f| verdict(&f, Source::Cache)) {
                return v;
            }
        }
        for (p, u) in &crl_urls {
            if let Some(d) = self.cached(u.as_bytes()) {
                if let Some(v) = crl::read(&d, &c, issuer, p, &self.rules, env).ok().and_then(|f| verdict(&f, Source::Cache)) {
                    return v;
                }
            }
        }
        if !c.names_a_source() {
            return Verdict::NoSource;
        }
        if self.options.cache_only {
            return Verdict::Offline(NoAnswer::NotCached);
        }

        for u in ocsp_urls.iter().take(OCSP_URLS) {
            let mut nonce = [0u8; 16];
            let nonce = if env.random(&mut nonce) { Some(&nonce[..]) } else { None };
            match self.fetch(u, Some(&ocsp::request(&id, nonce)), OCSP_MAX) {
                Ok(d) => match read_ocsp(&d, nonce) {
                    Ok(f) => {
                        if let Some(v) = verdict(&f, Source::Ocsp) {
                            self.keep(id.clone(), d, &f);
                            return v;
                        }
                        unknown = true;
                    }
                    Err(e) => why = Some(NoAnswer::Bad(e)),
                },
                Err(e) => why = Some(e),
            }
        }
        for (p, u) in &crl_urls {
            match self.fetch(u, None, CRL_MAX) {
                Ok(mut d) => {
                    if d.first() != Some(&der::SEQ) {
                        d = crl::unarmor(&d).unwrap_or(d);
                    }
                    match crl::read(&d, &c, issuer, p, &self.rules, env) {
                        Ok(f) => {
                            if let Some(v) = verdict(&f, Source::Crl) {
                                self.keep(u.as_bytes().to_vec(), d, &f);
                                return v;
                            }
                        }
                        Err(e) => why = Some(NoAnswer::Bad(e)),
                    }
                }
                Err(e) => why = Some(e),
            }
        }
        // A responder that answered "unknown", with no CRL to say more: the
        // source was reached, and can't tell.
        if unknown && crl_urls.is_empty() {
            return Verdict::NoSource;
        }
        Verdict::Offline(why.unwrap_or(NoAnswer::Address))
    }

    fn cached(&self, key: &[u8]) -> Option<Vec<u8>> {
        let mut out = None;
        self.env.cache(&mut |c| out = c.get(key));
        out
    }

    fn keep(&self, key: Vec<u8>, data: Vec<u8>, found: &Found) {
        let (Found::Good { until, .. } | Found::Revoked { until, .. }) = *found else { return };
        let mut both = Some((key, data));
        self.env.cache(&mut |c| {
            if let Some((k, d)) = both.take() {
                c.put(k, d, until, self.rules.now);
            }
        });
    }

    fn fetch(&self, url: &str, post: Option<&[u8]>, limit: usize) -> Result<Vec<u8>, NoAnswer> {
        let at = self.env.millis();
        let mut failed = false;
        self.env.cache(&mut |c| failed = c.failed_lately(url, at));
        if failed || at >= self.deadline {
            return Err(NoAnswer::Unreachable);
        }
        let until = self.deadline.min(at.saturating_add(self.options.limits.each_ms));
        let r = http::fetch(url, post, limit, until, self.env);
        if r == Err(NoAnswer::Unreachable) {
            let at = self.env.millis();
            self.env.cache(&mut |c| c.set_failed(url, at));
        }
        r
    }
}

fn verdict(f: &Found, source: Source) -> Option<Verdict> {
    match *f {
        Found::Good { this_update, .. } => Some(Verdict::Good { source, this_update }),
        Found::Revoked { at, reason, .. } => Some(Verdict::Revoked { source, at, reason }),
        Found::NotKnown => None,
    }
}

/// Which certificates of a chain to ask about.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Scope {
    EndCertificate,
    /// All of it. Of the root only if it says where to ask: nobody stands
    /// above a root, and one that names no source is trusted or not by the
    /// list of roots alone.
    Chain,
    ChainExcludeRoot,
}

/// What a caller does when it couldn't find out.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Policy {
    /// Go on when there was nobody to ask (Windows' IGNORE_NO_REVOCATION_CHECK).
    pub ignore_no_source: bool,
    /// Go on when no answer came (IGNORE_REVOCATION_OFFLINE).
    pub ignore_offline: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Refusal {
    Revoked,
    Offline,
    NoSource,
}

impl Policy {
    /// Whether these verdicts let the chain pass: revoked anywhere is worst,
    /// then offline, then nobody to ask.
    pub fn judge(&self, verdicts: &[Verdict]) -> Result<(), Refusal> {
        let any = |f: fn(&Verdict) -> bool| verdicts.iter().any(f);
        if any(|v| matches!(v, Verdict::Revoked { .. })) {
            Err(Refusal::Revoked)
        } else if !self.ignore_offline && any(|v| matches!(v, Verdict::Offline(_))) {
            Err(Refusal::Offline)
        } else if !self.ignore_no_source && any(|v| matches!(v, Verdict::NoSource)) {
            Err(Refusal::NoSource)
        } else {
            Ok(())
        }
    }
}

/// Checks a verified path: `certs` from the server's certificate up, and the
/// `anchor` that issued the last of them. With `root`, the anchor's own
/// certificate, when the caller has it. Stops at the first revoked one.
pub fn check_path(checker: &Checker<'_>, certs: &[&[u8]], anchor: &Issuer, root: Option<&[u8]>, stapled: Option<&[u8]>, scope: Scope) -> Vec<Verdict> {
    let mut out = Vec::new();
    let mut ask = |cert: &[u8], issuer: Option<Issuer>, staple| {
        let v = match issuer {
            Some(i) => checker.check(cert, &i, staple),
            None => Verdict::Offline(NoAnswer::Bad(Bad::Malformed)),
        };
        out.push(v);
        !matches!(v, Verdict::Revoked { .. })
    };
    for (i, cert) in certs.iter().enumerate() {
        if i > 0 && scope == Scope::EndCertificate {
            break;
        }
        let issuer = match certs.get(i + 1) {
            Some(next) => Issuer::from_cert(next),
            None => Some(anchor.clone()),
        };
        if !ask(cert, issuer, stapled.filter(|_| i == 0)) {
            return out;
        }
    }
    if let Some(r) = root.filter(|_| scope == Scope::Chain) {
        if Cert::parse(r).is_some_and(|c| c.names_a_source()) {
            ask(r, Issuer::from_cert(r), None);
        }
    }
    out
}
