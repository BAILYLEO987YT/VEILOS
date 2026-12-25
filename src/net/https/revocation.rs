//! Certificate revocation for the kernel's HTTPS client: the veil-revocation
//! crate (win32/secur32/revocation, which Schannel uses too) over smoltcp and
//! the RustCrypto signatures in crypto.rs.
//!
//! Checked inside the handshake, on the caller's thread: at most 20 seconds
//! for a chain. The lookups are plain HTTP on connections of their own, never
//! through this client, so they can't lead back here.

use alloc::string::ToString;
use alloc::sync::Arc;
use alloc::vec::Vec;

use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::client::WebPkiServerVerifier;
use rustls::pki_types::{CertificateDer, ServerName, SignatureVerificationAlgorithm, UnixTime};
use rustls::{CertificateError, DigitallySignedStruct, Error, RootCertStore, SignatureScheme};
use sha2::Digest;
use spin::Mutex;
use veil_revocation::{check_path, Cache, Checker, Env, Hash, Issuer, Options, Policy, Refusal, Scope};

static CACHE: Mutex<Cache> = Mutex::new(Cache::new());

struct Kernel;

impl Env for Kernel {
    fn digest(&self, hash: Hash, data: &[u8]) -> Option<Vec<u8>> {
        Some(match hash {
            Hash::Sha1 => sha1::Sha1::digest(data).to_vec(),
            Hash::Sha256 => sha2::Sha256::digest(data).to_vec(),
            Hash::Sha384 => sha2::Sha384::digest(data).to_vec(),
            Hash::Sha512 => sha2::Sha512::digest(data).to_vec(),
        })
    }
    fn algorithms(&self) -> &[&'static dyn SignatureVerificationAlgorithm] {
        super::crypto::SIGNATURES.all
    }
    fn random(&self, out: &mut [u8]) -> bool {
        crate::security::entropy::fill(out);
        true
    }
    fn now(&self) -> u64 {
        // No clock: every answer is from the future, so none counts.
        super::unix_now().unwrap_or(0)
    }
    fn millis(&self) -> u64 {
        super::now()
    }
    fn exchange(&self, host: &str, port: u16, request: &[u8], enough: &dyn Fn(&[u8]) -> bool, limit: usize, timeout: u64) -> Result<Vec<u8>, ()> {
        let end = super::now() + timeout;
        let ip = *super::resolve(host).map_err(drop)?.first().ok_or(())?;
        let tcp = super::Tcp::connect_until(ip, port, end).map_err(drop)?;
        tcp.send(request).map_err(drop)?;
        let mut out = Vec::new();
        while !enough(&out) {
            if tcp.receive(&mut out, &|| super::now() >= end).map_err(drop)? == 0 {
                break;
            }
            if out.len() > limit {
                return Err(());
            }
        }
        Ok(out)
    }
    fn cache(&self, f: &mut dyn FnMut(&mut Cache)) {
        f(&mut CACHE.lock())
    }
}

/// rustls's own checks, then revocation of the whole chain.
#[derive(Debug)]
pub struct Verifier {
    inner: Arc<WebPkiServerVerifier>,
    roots: Arc<RootCertStore>,
    policy: Policy,
}

impl Verifier {
    pub fn new(roots: RootCertStore, policy: Policy) -> Result<Arc<Self>, alloc::string::String> {
        let roots = Arc::new(roots);
        let inner = WebPkiServerVerifier::builder_with_provider(roots.clone(), super::crypto::provider()).build().map_err(|e| e.to_string())?;
        Ok(Arc::new(Verifier { inner, roots, policy }))
    }
}

impl ServerCertVerifier for Verifier {
    fn verify_server_cert(&self, end: &CertificateDer<'_>, between: &[CertificateDer<'_>], name: &ServerName<'_>, ocsp: &[u8], now: UnixTime) -> Result<ServerCertVerified, Error> {
        let ok = self.inner.verify_server_cert(end, between, name, ocsp, now)?;
        // The path rustls found, which it doesn't hand out.
        let broken = |_| Error::InvalidCertificate(CertificateError::BadEncoding);
        let ee = webpki::EndEntityCert::try_from(end).map_err(broken)?;
        let path = ee.verify_for_usage(super::crypto::SIGNATURES.all, &self.roots.roots, between, now, webpki::KeyUsage::server_auth(), None, None).map_err(broken)?;
        let middle: Vec<_> = path.intermediate_certificates().map(|c| c.der()).collect();
        let certs: Vec<&[u8]> = core::iter::once(end.as_ref()).chain(middle.iter().map(|c| c.as_ref())).collect();
        let anchor = Issuer::from_anchor(path.anchor().subject.as_ref(), path.anchor().subject_public_key_info.as_ref());
        let verdicts = check_path(&Checker::new(&Kernel, Options::default()), &certs, &anchor, None, Some(ocsp), Scope::ChainExcludeRoot);
        crate::serial_println!("[HTTPS] revocation: {:?}", verdicts);
        self.policy.judge(&verdicts).map_err(|r| {
            Error::InvalidCertificate(match r {
                Refusal::Revoked => CertificateError::Revoked,
                Refusal::Offline => CertificateError::UnknownRevocationStatus,
                // rustls's word for "your verifier says no"; only this one
                // does (without std it can't carry an error of our own).
                Refusal::NoSource => CertificateError::ApplicationVerificationFailure,
            })
        })?;
        Ok(ok)
    }
    fn verify_tls12_signature(&self, m: &[u8], c: &CertificateDer<'_>, d: &DigitallySignedStruct) -> Result<HandshakeSignatureValid, Error> {
        self.inner.verify_tls12_signature(m, c, d)
    }
    fn verify_tls13_signature(&self, m: &[u8], c: &CertificateDer<'_>, d: &DigitallySignedStruct) -> Result<HandshakeSignatureValid, Error> {
        self.inner.verify_tls13_signature(m, c, d)
    }
    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.inner.supported_verify_schemes()
    }
}
