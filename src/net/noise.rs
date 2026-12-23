// -----| Noise handshakes for the mesh |-----
//
// The Noise Protocol Framework (revision 34), the two patterns the mesh
// uses, with X25519, ChaCha20-Poly1305 and SHA-256:
//
//   Noise_IK_25519_ChaChaPoly_SHA256   every connection between two paired
//       nodes (mesh_link.rs). The initiator already knows the responder's
//       static key (it's in the paired list) and sends its own, encrypted,
//       in the first message; the responder refuses a key it hasn't paired.
//           <- s
//           ...
//           -> e, es, s, ss
//           <- e, ee, se
//   Noise_XX_25519_ChaChaPoly_SHA256   pairing (mesh_pair.rs): neither side
//       knows the other yet; the user compares a code made from the
//       handshake hash.
//           -> e
//           <- e, ee, s, es
//           -> s, se
//
// No kernel types here: the random bytes come from a function given at
// construction, so this file also builds on its own on a host for testing
// against the published test vectors.

use alloc::vec::Vec;
use hmac::{Hmac, Mac};
use orion::hazardous::aead::chacha20poly1305 as aead;
use orion::hazardous::ecc::x25519;
use sha2::{Digest, Sha256};
use zeroize::Zeroize;

pub const DHLEN: usize = 32;
pub const HASHLEN: usize = 32;
pub const TAGLEN: usize = 16;
/// The largest Noise message (the spec's limit).
pub const MAX_MESSAGE: usize = 65535;
/// The most plaintext one transport message carries.
pub const MAX_PLAINTEXT: usize = MAX_MESSAGE - TAGLEN;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NoiseError {
    /// A message too short or too long for where the handshake is.
    BadLength,
    /// A message that doesn't authenticate (wrong key, altered, replayed
    /// into another session).
    Decrypt,
    /// A key that gives a low-order Diffie-Hellman result.
    BadKey,
    /// write/read called out of turn, or after the handshake ended.
    OutOfTurn,
    /// The nonce ran out (2^64 - 1 messages): the session must end.
    NonceExhausted,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Tok { E, S, EE, ES, SE, SS }

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Pattern { IK, XX }

impl Pattern {
    fn name(self) -> &'static [u8] {
        match self {
            Pattern::IK => b"Noise_IK_25519_ChaChaPoly_SHA256",
            Pattern::XX => b"Noise_XX_25519_ChaChaPoly_SHA256",
        }
    }
    fn messages(self) -> &'static [&'static [Tok]] {
        use Tok::*;
        match self {
            Pattern::IK => &[&[E, ES, S, SS], &[E, EE, SE]],
            Pattern::XX => &[&[E], &[E, EE, S, ES], &[S, SE]],
        }
    }
}

// -----| keys |-----

/// An X25519 key pair. The secret is wiped when it's dropped.
pub struct KeyPair {
    secret: [u8; DHLEN],
    pub public: [u8; DHLEN],
}

impl KeyPair {
    pub fn from_secret(secret: [u8; DHLEN]) -> Result<Self, NoiseError> {
        let sk = x25519::PrivateKey::from(secret);
        let pk = x25519::PublicKey::try_from(&sk).map_err(|_| NoiseError::BadKey)?;
        Ok(Self { secret, public: pk.to_bytes() })
    }
    pub fn generate(rng: fn(&mut [u8])) -> Result<Self, NoiseError> {
        let mut s = [0u8; DHLEN];
        rng(&mut s);
        let kp = Self::from_secret(s);
        s.zeroize();
        kp
    }
    pub fn secret_bytes(&self) -> &[u8; DHLEN] {
        &self.secret
    }
    fn dh(&self, public: &[u8; DHLEN]) -> Result<[u8; DHLEN], NoiseError> {
        let sk = x25519::PrivateKey::from(self.secret);
        let pk = x25519::PublicKey::from(*public);
        let shared = x25519::key_agreement(&sk, &pk).map_err(|_| NoiseError::BadKey)?;
        let mut out = [0u8; DHLEN];
        out.copy_from_slice(shared.unprotected_as_bytes());
        Ok(out)
    }
}

impl Drop for KeyPair {
    fn drop(&mut self) {
        self.secret.zeroize();
    }
}

// -----| primitives |-----

fn hash(parts: &[&[u8]]) -> [u8; HASHLEN] {
    let mut h = Sha256::new();
    for p in parts {
        h.update(p);
    }
    h.finalize().into()
}

fn hmac(key: &[u8], parts: &[&[u8]]) -> [u8; HASHLEN] {
    let mut m = <Hmac<Sha256> as Mac>::new_from_slice(key).expect("HMAC takes any key length");
    for p in parts {
        m.update(p);
    }
    m.finalize().into_bytes().into()
}

/// Noise's HKDF with two outputs.
fn hkdf2(ck: &[u8; HASHLEN], ikm: &[u8]) -> ([u8; HASHLEN], [u8; HASHLEN]) {
    let mut temp = hmac(ck, &[ikm]);
    let o1 = hmac(&temp, &[&[1u8]]);
    let o2 = hmac(&temp, &[&o1, &[2u8]]);
    temp.zeroize();
    (o1, o2)
}

fn nonce_of(n: u64) -> aead::Nonce {
    let mut b = [0u8; 12];
    b[4..].copy_from_slice(&n.to_le_bytes());
    aead::Nonce::from(b)
}

/// One direction's key and message counter.
pub struct CipherState {
    k: Option<[u8; 32]>,
    n: u64,
}

impl CipherState {
    const fn empty() -> Self {
        Self { k: None, n: 0 }
    }
    fn with_key(k: [u8; 32]) -> Self {
        Self { k: Some(k), n: 0 }
    }
    fn has_key(&self) -> bool {
        self.k.is_some()
    }

    /// Encrypt `pt` with associated data `ad`, appending to `out`.
    pub fn encrypt(&mut self, ad: &[u8], pt: &[u8], out: &mut Vec<u8>) -> Result<(), NoiseError> {
        let Some(k) = self.k else {
            out.extend_from_slice(pt);
            return Ok(());
        };
        if self.n == u64::MAX {
            return Err(NoiseError::NonceExhausted);
        }
        let key = aead::SecretKey::from_slice(&k).map_err(|_| NoiseError::BadKey)?;
        let at = out.len();
        out.resize(at + pt.len() + TAGLEN, 0);
        aead::seal(&key, &nonce_of(self.n), pt, Some(ad), &mut out[at..]).map_err(|_| NoiseError::BadLength)?;
        self.n += 1;
        Ok(())
    }

    /// Decrypt `ct` (with its tag), appending the plaintext to `out`.
    pub fn decrypt(&mut self, ad: &[u8], ct: &[u8], out: &mut Vec<u8>) -> Result<(), NoiseError> {
        let Some(k) = self.k else {
            out.extend_from_slice(ct);
            return Ok(());
        };
        if self.n == u64::MAX {
            return Err(NoiseError::NonceExhausted);
        }
        if ct.len() < TAGLEN {
            return Err(NoiseError::BadLength);
        }
        let key = aead::SecretKey::from_slice(&k).map_err(|_| NoiseError::BadKey)?;
        let at = out.len();
        out.resize(at + ct.len() - TAGLEN, 0);
        if aead::open(&key, &nonce_of(self.n), ct, Some(ad), &mut out[at..]).is_err() {
            out.truncate(at);
            return Err(NoiseError::Decrypt);
        }
        self.n += 1;
        Ok(())
    }
}

impl Drop for CipherState {
    fn drop(&mut self) {
        if let Some(k) = self.k.as_mut() {
            k.zeroize();
        }
    }
}

struct SymmetricState {
    ck: [u8; HASHLEN],
    h: [u8; HASHLEN],
    c: CipherState,
}

impl SymmetricState {
    fn new(name: &[u8]) -> Self {
        let mut h = [0u8; HASHLEN];
        if name.len() <= HASHLEN {
            h[..name.len()].copy_from_slice(name);
        } else {
            h = hash(&[name]);
        }
        Self { ck: h, h, c: CipherState::empty() }
    }
    fn mix_key(&mut self, ikm: &[u8]) {
        let (ck, k) = hkdf2(&self.ck, ikm);
        self.ck = ck;
        self.c = CipherState::with_key(k);
    }
    fn mix_hash(&mut self, data: &[u8]) {
        self.h = hash(&[&self.h, data]);
    }
    fn encrypt_and_hash(&mut self, pt: &[u8], out: &mut Vec<u8>) -> Result<(), NoiseError> {
        let at = out.len();
        let h = self.h;
        self.c.encrypt(&h, pt, out)?;
        let ct = out[at..].to_vec();
        self.mix_hash(&ct);
        Ok(())
    }
    fn decrypt_and_hash(&mut self, ct: &[u8], out: &mut Vec<u8>) -> Result<(), NoiseError> {
        let h = self.h;
        self.c.decrypt(&h, ct, out)?;
        self.mix_hash(ct);
        Ok(())
    }
    fn split(&self) -> (CipherState, CipherState) {
        let (k1, k2) = hkdf2(&self.ck, &[]);
        (CipherState::with_key(k1), CipherState::with_key(k2))
    }
}

impl Drop for SymmetricState {
    fn drop(&mut self) {
        self.ck.zeroize();
    }
}

/// The keys a finished handshake leaves: one to send with, one to receive
/// with, the handshake hash (unique to this session; pairing makes its code
/// from it) and the other side's static key.
pub struct Transport {
    pub send: CipherState,
    pub recv: CipherState,
    pub hash: [u8; HASHLEN],
    pub remote_static: [u8; DHLEN],
}

pub struct Handshake {
    pattern: Pattern,
    initiator: bool,
    st: SymmetricState,
    s: KeyPair,
    e: Option<KeyPair>,
    rs: Option<[u8; DHLEN]>,
    re: Option<[u8; DHLEN]>,
    step: usize,
    rng: fn(&mut [u8]),
}

impl Handshake {
    /// `remote_static`: the responder's key, for IK's initiator (required)
    /// and for IK's responder (None: it uses its own).
    pub fn new(
        pattern: Pattern,
        initiator: bool,
        prologue: &[u8],
        s: KeyPair,
        remote_static: Option<[u8; DHLEN]>,
        rng: fn(&mut [u8]),
    ) -> Result<Self, NoiseError> {
        let mut st = SymmetricState::new(pattern.name());
        st.mix_hash(prologue);
        let mut rs = None;
        if pattern == Pattern::IK {
            // Pre-message "<- s": the responder's static key.
            if initiator {
                let k = remote_static.ok_or(NoiseError::BadKey)?;
                st.mix_hash(&k);
                rs = Some(k);
            } else {
                let mine = s.public;
                st.mix_hash(&mine);
            }
        }
        Ok(Self { pattern, initiator, st, s, e: None, rs, re: None, step: 0, rng })
    }

    /// For tests: use this ephemeral key instead of a random one.
    #[allow(dead_code)]
    pub fn set_ephemeral(&mut self, e: KeyPair) {
        self.e = Some(e);
    }

    pub fn is_my_turn(&self) -> bool {
        self.step < self.pattern.messages().len() && (self.step % 2 == 0) == self.initiator
    }

    pub fn finished(&self) -> bool {
        self.step >= self.pattern.messages().len()
    }

    /// The handshake hash so far.
    pub fn hash(&self) -> [u8; HASHLEN] {
        self.st.h
    }

    /// The other side's static key, once a message has carried it (or, for
    /// IK's initiator, from the start).
    pub fn remote_static(&self) -> Option<[u8; DHLEN]> {
        self.rs
    }

    fn dh_tok(&self, t: Tok) -> Result<[u8; DHLEN], NoiseError> {
        let e = self.e.as_ref().ok_or(NoiseError::OutOfTurn);
        let re = self.re.as_ref().ok_or(NoiseError::OutOfTurn);
        let rs = self.rs.as_ref().ok_or(NoiseError::OutOfTurn);
        // "es" is always the initiator's e with the responder's s; "se" the
        // other way round. Each side picks the half it holds.
        match (t, self.initiator) {
            (Tok::EE, _) => e?.dh(re?),
            (Tok::ES, true) => e?.dh(rs?),
            (Tok::ES, false) => self.s.dh(re?),
            (Tok::SE, true) => self.s.dh(re?),
            (Tok::SE, false) => e?.dh(rs?),
            (Tok::SS, _) => self.s.dh(rs?),
            _ => Err(NoiseError::OutOfTurn),
        }
    }

    /// Write the next handshake message, carrying `payload`.
    pub fn write_message(&mut self, payload: &[u8]) -> Result<Vec<u8>, NoiseError> {
        if !self.is_my_turn() {
            return Err(NoiseError::OutOfTurn);
        }
        let mut out = Vec::new();
        for &t in self.pattern.messages()[self.step] {
            match t {
                Tok::E => {
                    if self.e.is_none() {
                        self.e = Some(KeyPair::generate(self.rng)?);
                    }
                    let pubk = self.e.as_ref().unwrap().public;
                    out.extend_from_slice(&pubk);
                    self.st.mix_hash(&pubk);
                }
                Tok::S => {
                    let pubk = self.s.public;
                    self.st.encrypt_and_hash(&pubk, &mut out)?;
                }
                _ => {
                    let mut k = self.dh_tok(t)?;
                    self.st.mix_key(&k);
                    k.zeroize();
                }
            }
        }
        self.st.encrypt_and_hash(payload, &mut out)?;
        if out.len() > MAX_MESSAGE {
            return Err(NoiseError::BadLength);
        }
        self.step += 1;
        Ok(out)
    }

    /// Read the other side's next handshake message; returns its payload.
    pub fn read_message(&mut self, msg: &[u8]) -> Result<Vec<u8>, NoiseError> {
        if self.is_my_turn() || self.finished() {
            return Err(NoiseError::OutOfTurn);
        }
        if msg.len() > MAX_MESSAGE {
            return Err(NoiseError::BadLength);
        }
        let mut at = 0;
        for &t in self.pattern.messages()[self.step] {
            match t {
                Tok::E => {
                    let b = msg.get(at..at + DHLEN).ok_or(NoiseError::BadLength)?;
                    let mut re = [0u8; DHLEN];
                    re.copy_from_slice(b);
                    at += DHLEN;
                    self.st.mix_hash(&re);
                    self.re = Some(re);
                }
                Tok::S => {
                    let n = if self.st.c.has_key() { DHLEN + TAGLEN } else { DHLEN };
                    let b = msg.get(at..at + n).ok_or(NoiseError::BadLength)?;
                    at += n;
                    let mut pt = Vec::with_capacity(DHLEN);
                    self.st.decrypt_and_hash(b, &mut pt)?;
                    let mut rs = [0u8; DHLEN];
                    rs.copy_from_slice(&pt);
                    self.rs = Some(rs);
                }
                _ => {
                    let mut k = self.dh_tok(t)?;
                    self.st.mix_key(&k);
                    k.zeroize();
                }
            }
        }
        let mut payload = Vec::new();
        self.st.decrypt_and_hash(&msg[at..], &mut payload)?;
        self.step += 1;
        Ok(payload)
    }

    /// After the last message: the transport keys.
    pub fn into_transport(self) -> Result<Transport, NoiseError> {
        if !self.finished() {
            return Err(NoiseError::OutOfTurn);
        }
        let (c1, c2) = self.st.split();
        let (send, recv) = if self.initiator { (c1, c2) } else { (c2, c1) };
        Ok(Transport { send, recv, hash: self.st.h, remote_static: self.rs.ok_or(NoiseError::OutOfTurn)? })
    }
}
