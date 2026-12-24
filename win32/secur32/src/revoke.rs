//! Revocation for Schannel, crypt32 and wintrust: the revocation crate
//! (revocation/) over ring, Winsock and one cache for the process.
//!
//! Which certificates are looked up, and what happens when that can't be
//! done, is the program's choice, as on Windows: nothing unless it asks, and
//! once it asks, "couldn't check" is an error (CRYPT_E_NO_REVOCATION_CHECK
//! when there's nobody to ask, CRYPT_E_REVOCATION_OFFLINE when they didn't
//! answer) unless it also said to ignore that.

use std::io::{Read, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

pub use veil_revocation::{check_path, Cache, Checker, Env, Hash, Issuer, Limits, Options, Policy, Refusal, Scope, Verdict};

use rustls::pki_types::SignatureVerificationAlgorithm;

pub const CRYPT_E_REVOKED: u32 = 0x8009_2010;
pub const CRYPT_E_NO_REVOCATION_CHECK: u32 = 0x8009_2012;
pub const CRYPT_E_REVOCATION_OFFLINE: u32 = 0x8009_2013;

/// Never held while fetching or verifying.
static CACHE: Mutex<Cache> = Mutex::new(Cache::new());

pub struct Windows;

impl Env for Windows {
    fn digest(&self, hash: Hash, data: &[u8]) -> Option<Vec<u8>> {
        use ring::digest::{digest, SHA1_FOR_LEGACY_USE_ONLY, SHA256, SHA384, SHA512};
        let a = match hash {
            Hash::Sha1 => &SHA1_FOR_LEGACY_USE_ONLY,
            Hash::Sha256 => &SHA256,
            Hash::Sha384 => &SHA384,
            Hash::Sha512 => &SHA512,
        };
        Some(digest(a, data).as_ref().to_vec())
    }
    fn algorithms(&self) -> &[&'static dyn SignatureVerificationAlgorithm] {
        webpki::ALL_VERIFICATION_ALGS
    }
    fn random(&self, out: &mut [u8]) -> bool {
        ring::rand::SecureRandom::fill(&ring::rand::SystemRandom::new(), out).is_ok()
    }
    fn now(&self) -> u64 {
        crate::trust::now()
    }
    fn millis(&self) -> u64 {
        static START: OnceLock<Instant> = OnceLock::new();
        START.get_or_init(Instant::now).elapsed().as_millis() as u64
    }
    fn exchange(&self, host: &str, port: u16, request: &[u8], enough: &dyn Fn(&[u8]) -> bool, limit: usize, timeout: u64) -> Result<Vec<u8>, ()> {
        let end = Instant::now() + Duration::from_millis(timeout);
        // Zero would mean "no timeout" to the socket.
        let left = || end.checked_duration_since(Instant::now()).filter(|d| d.as_millis() > 0).ok_or(());
        // The name lookup has the system's own limit (10 seconds).
        let addrs = (host, port).to_socket_addrs().map_err(drop)?;
        let mut sock = None;
        for a in addrs {
            if let Ok(s) = TcpStream::connect_timeout(&a, left()?) {
                sock = Some(s);
                break;
            }
        }
        let mut sock = sock.ok_or(())?;
        sock.set_write_timeout(Some(left()?)).map_err(drop)?;
        sock.write_all(request).map_err(drop)?;
        let mut out = Vec::new();
        let mut chunk = vec![0u8; 16384];
        while !enough(&out) {
            sock.set_read_timeout(Some(left()?)).map_err(drop)?;
            match sock.read(&mut chunk).map_err(drop)? {
                0 => break,
                n => out.extend_from_slice(&chunk[..n]),
            }
            if out.len() > limit {
                return Err(());
            }
        }
        Ok(out)
    }
    fn cache(&self, f: &mut dyn FnMut(&mut Cache)) {
        f(&mut CACHE.lock().unwrap_or_else(|e| e.into_inner()))
    }
}

/// The error crypt32 gives for one certificate's outcome (0: not revoked).
pub fn error_of(v: &Verdict) -> u32 {
    match v {
        Verdict::Good { .. } => 0,
        Verdict::Revoked { .. } => CRYPT_E_REVOKED,
        Verdict::NoSource => CRYPT_E_NO_REVOCATION_CHECK,
        Verdict::Offline(_) => CRYPT_E_REVOCATION_OFFLINE,
    }
}
