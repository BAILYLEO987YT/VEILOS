//! What rustls needs to speak TLS 1.3, from the RustCrypto crates the kernel
//! already has: AES-128-GCM and AES-256-GCM, SHA-256/384, ECDHE over P-256
//! and P-384, and the signatures web certificates are made with (ECDSA over
//! P-256 and P-384, RSA PKCS#1 and PSS from 2048 to 8192 bits).
//!
//! rustls does the protocol, rustls-webpki the certificates. Nothing here
//! decides whether to trust anyone.

use alloc::boxed::Box;
use alloc::sync::Arc;
use alloc::vec;

use aes_gcm::aead::AeadInPlace;
use aes_gcm::{Aes128Gcm, Aes256Gcm, KeyInit, Nonce as GcmNonce, Tag as GcmTag};
use hmac::Mac;
use rustls::crypto::cipher::{
    make_tls13_aad, AeadKey, InboundOpaqueMessage, InboundPlainMessage, Iv, MessageDecrypter, MessageEncrypter, Nonce,
    OutboundOpaqueMessage, OutboundPlainMessage, PrefixedPayload, Tls13AeadAlgorithm, UnsupportedOperationError,
};
use rustls::crypto::tls13::HkdfUsingHmac;
use rustls::crypto::{hash, hmac as tls_hmac};
use rustls::crypto::{ActiveKeyExchange, CryptoProvider, GetRandomFailed, KeyProvider, SecureRandom, SharedSecret, SupportedKxGroup, WebPkiSupportedAlgorithms};
use rustls::pki_types::{alg_id, AlgorithmIdentifier, InvalidSignature, PrivateKeyDer, SignatureVerificationAlgorithm};
use rustls::{CipherSuite, CipherSuiteCommon, ConnectionTrafficSecrets, ContentType, Error, NamedGroup, PeerMisbehaved, ProtocolVersion, SignatureScheme, SupportedCipherSuite, Tls13CipherSuite};
use sha2::{Digest, Sha256, Sha384, Sha512};

const TAG: usize = 16;

pub fn provider() -> Arc<CryptoProvider> {
    Arc::new(CryptoProvider {
        cipher_suites: vec![SupportedCipherSuite::Tls13(&AES_128), SupportedCipherSuite::Tls13(&AES_256)],
        kx_groups: vec![&P256, &P384],
        signature_verification_algorithms: SIGNATURES,
        secure_random: &Random,
        key_provider: &NoKeys,
    })
}

// -----| randomness |-----

/// The kernel's entropy pool (security/entropy.rs).
#[derive(Debug)]
struct Random;

impl SecureRandom for Random {
    fn fill(&self, buf: &mut [u8]) -> Result<(), GetRandomFailed> {
        crate::security::entropy::fill(buf);
        Ok(())
    }
}

struct Rng;

impl rand_core::RngCore for Rng {
    fn next_u32(&mut self) -> u32 {
        rand_core::impls::next_u32_via_fill(self)
    }
    fn next_u64(&mut self) -> u64 {
        rand_core::impls::next_u64_via_fill(self)
    }
    fn fill_bytes(&mut self, dest: &mut [u8]) {
        crate::security::entropy::fill(dest);
    }
    fn try_fill_bytes(&mut self, dest: &mut [u8]) -> Result<(), rand_core::Error> {
        self.fill_bytes(dest);
        Ok(())
    }
}

impl rand_core::CryptoRng for Rng {}

/// Client certificates aren't used.
#[derive(Debug)]
struct NoKeys;

impl KeyProvider for NoKeys {
    fn load_private_key(&self, _: PrivateKeyDer<'static>) -> Result<Arc<dyn rustls::sign::SigningKey>, Error> {
        Err(Error::General("client certificates aren't supported".into()))
    }
}

// -----| hashes |-----

macro_rules! hash {
    ($name:ident, $context:ident, $mac:ident, $key:ident, $digest:ty, $len:literal, $id:ident) => {
        struct $name;
        struct $context($digest);

        impl hash::Hash for $name {
            fn start(&self) -> Box<dyn hash::Context> {
                Box::new($context(<$digest>::new()))
            }
            fn hash(&self, data: &[u8]) -> hash::Output {
                hash::Output::new(&<$digest>::digest(data))
            }
            fn output_len(&self) -> usize {
                $len
            }
            fn algorithm(&self) -> hash::HashAlgorithm {
                hash::HashAlgorithm::$id
            }
        }

        impl hash::Context for $context {
            fn fork_finish(&self) -> hash::Output {
                hash::Output::new(&self.0.clone().finalize())
            }
            fn fork(&self) -> Box<dyn hash::Context> {
                Box::new($context(self.0.clone()))
            }
            fn finish(self: Box<Self>) -> hash::Output {
                hash::Output::new(&self.0.finalize())
            }
            fn update(&mut self, data: &[u8]) {
                self.0.update(data);
            }
        }

        struct $mac;
        struct $key(hmac::Hmac<$digest>);

        impl tls_hmac::Hmac for $mac {
            fn with_key(&self, key: &[u8]) -> Box<dyn tls_hmac::Key> {
                // An HMAC key can be any length.
                Box::new($key(<hmac::Hmac<$digest> as Mac>::new_from_slice(key).unwrap()))
            }
            fn hash_output_len(&self) -> usize {
                $len
            }
        }

        impl tls_hmac::Key for $key {
            fn sign_concat(&self, first: &[u8], middle: &[&[u8]], last: &[u8]) -> tls_hmac::Tag {
                let mut m = self.0.clone();
                m.update(first);
                for part in middle {
                    m.update(part);
                }
                m.update(last);
                tls_hmac::Tag::new(&m.finalize().into_bytes())
            }
            fn tag_len(&self) -> usize {
                $len
            }
        }
    };
}

hash!(HashSha256, ContextSha256, HmacSha256, KeySha256, Sha256, 32, SHA256);
hash!(HashSha384, ContextSha384, HmacSha384, KeySha384, Sha384, 48, SHA384);

// -----| ciphers |-----

static AES_128: Tls13CipherSuite = Tls13CipherSuite {
    common: CipherSuiteCommon { suite: CipherSuite::TLS13_AES_128_GCM_SHA256, hash_provider: &HashSha256, confidentiality_limit: 1 << 24 },
    hkdf_provider: &HkdfUsingHmac(&HmacSha256),
    aead_alg: &AeadAes128,
    quic: None,
};

static AES_256: Tls13CipherSuite = Tls13CipherSuite {
    common: CipherSuiteCommon { suite: CipherSuite::TLS13_AES_256_GCM_SHA384, hash_provider: &HashSha384, confidentiality_limit: 1 << 24 },
    hkdf_provider: &HkdfUsingHmac(&HmacSha384),
    aead_alg: &AeadAes256,
    quic: None,
};

macro_rules! aead {
    ($alg:ident, $keyed:ident, $cipher:ty, $len:literal, $secrets:ident) => {
        struct $alg;
        struct $keyed($cipher, Iv);

        impl $alg {
            fn keyed(key: AeadKey, iv: Iv) -> $keyed {
                // rustls hands over `key_len` bytes or more, cut to it here.
                $keyed(<$cipher>::new_from_slice(&key.as_ref()[..$len]).unwrap(), iv)
            }
        }

        impl Tls13AeadAlgorithm for $alg {
            fn encrypter(&self, key: AeadKey, iv: Iv) -> Box<dyn MessageEncrypter> {
                Box::new($alg::keyed(key, iv))
            }
            fn decrypter(&self, key: AeadKey, iv: Iv) -> Box<dyn MessageDecrypter> {
                Box::new($alg::keyed(key, iv))
            }
            fn key_len(&self) -> usize {
                $len
            }
            fn extract_keys(&self, key: AeadKey, iv: Iv) -> Result<ConnectionTrafficSecrets, UnsupportedOperationError> {
                Ok(ConnectionTrafficSecrets::$secrets { key, iv })
            }
        }

        impl MessageEncrypter for $keyed {
            fn encrypt(&mut self, msg: OutboundPlainMessage<'_>, seq: u64) -> Result<OutboundOpaqueMessage, Error> {
                let total = self.encrypted_payload_len(msg.payload.len());
                let mut payload = PrefixedPayload::with_capacity(total);
                payload.extend_from_chunks(&msg.payload);
                payload.extend_from_slice(&msg.typ.to_array());
                let nonce = Nonce::new(&self.1, seq).0;
                let tag = self.0
                    .encrypt_in_place_detached(GcmNonce::from_slice(&nonce), &make_tls13_aad(total), payload.as_mut())
                    .map_err(|_| Error::EncryptError)?;
                payload.extend_from_slice(&tag);
                Ok(OutboundOpaqueMessage::new(ContentType::ApplicationData, ProtocolVersion::TLSv1_2, payload))
            }
            fn encrypted_payload_len(&self, len: usize) -> usize {
                len + 1 + TAG
            }
        }

        impl MessageDecrypter for $keyed {
            fn decrypt<'a>(&mut self, mut msg: InboundOpaqueMessage<'a>, seq: u64) -> Result<InboundPlainMessage<'a>, Error> {
                let payload = &mut msg.payload;
                let total = payload.len();
                let len = total.checked_sub(TAG).ok_or(Error::DecryptError)?;
                let nonce = Nonce::new(&self.1, seq).0;
                let (data, tag) = payload.split_at_mut(len);
                self.0
                    .decrypt_in_place_detached(GcmNonce::from_slice(&nonce), &make_tls13_aad(total), data, GcmTag::from_slice(tag))
                    .map_err(|_| Error::DecryptError)?;
                payload.truncate(len);
                msg.into_tls13_unpadded_message()
            }
        }
    };
}

aead!(AeadAes128, KeyedAes128, Aes128Gcm, 16, Aes128Gcm);
aead!(AeadAes256, KeyedAes256, Aes256Gcm, 32, Aes256Gcm);

// -----| key exchange |-----

macro_rules! ecdh {
    ($group:ident, $exchange:ident, $curve:ident, $name:ident) => {
        #[derive(Debug)]
        struct $group;
        struct $exchange($curve::ecdh::EphemeralSecret, $curve::EncodedPoint);

        impl SupportedKxGroup for $group {
            fn start(&self) -> Result<Box<dyn ActiveKeyExchange>, Error> {
                let secret = $curve::ecdh::EphemeralSecret::random(&mut Rng);
                let public = $curve::EncodedPoint::from(secret.public_key());
                Ok(Box::new($exchange(secret, public)))
            }
            fn name(&self) -> NamedGroup {
                NamedGroup::$name
            }
        }

        impl ActiveKeyExchange for $exchange {
            fn complete(self: Box<Self>, peer: &[u8]) -> Result<SharedSecret, Error> {
                // Uncompressed points only (RFC 8446 4.2.8.2); from_sec1_bytes
                // checks that the point is on the curve and isn't its zero.
                if peer.first() != Some(&4) {
                    return Err(PeerMisbehaved::InvalidKeyShare.into());
                }
                let peer = $curve::PublicKey::from_sec1_bytes(peer).map_err(|_| Error::from(PeerMisbehaved::InvalidKeyShare))?;
                Ok(SharedSecret::from(self.0.diffie_hellman(&peer).raw_secret_bytes().as_slice()))
            }
            fn pub_key(&self) -> &[u8] {
                self.1.as_bytes()
            }
            fn group(&self) -> NamedGroup {
                NamedGroup::$name
            }
        }
    };
}

ecdh!(P256, ExchangeP256, p256, secp256r1);
ecdh!(P384, ExchangeP384, p384, secp384r1);

// -----| signatures |-----

/// A key's kind, the signature's kind, and the check.
struct Signature {
    name: &'static str,
    key: AlgorithmIdentifier,
    signature: AlgorithmIdentifier,
    check: fn(&[u8], &[u8], &[u8]) -> Option<()>,
}

impl core::fmt::Debug for Signature {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str(self.name)
    }
}

impl SignatureVerificationAlgorithm for Signature {
    fn verify_signature(&self, public_key: &[u8], message: &[u8], signature: &[u8]) -> Result<(), InvalidSignature> {
        (self.check)(public_key, message, signature).ok_or(InvalidSignature)
    }
    fn public_key_alg_id(&self) -> AlgorithmIdentifier {
        self.key
    }
    fn signature_alg_id(&self) -> AlgorithmIdentifier {
        self.signature
    }
}

macro_rules! ecdsa {
    ($name:ident, $curve:ident, $digest:ty, $key:ident, $sig:ident) => {
        static $name: Signature = Signature {
            name: stringify!($name),
            key: alg_id::$key,
            signature: alg_id::$sig,
            check: |key, message, signature| {
                use $curve::ecdsa::signature::hazmat::PrehashVerifier;
                let key = $curve::ecdsa::VerifyingKey::from_sec1_bytes(key).ok()?;
                let signature = $curve::ecdsa::Signature::from_der(signature).ok()?;
                key.verify_prehash(&<$digest>::digest(message), &signature).ok()
            },
        };
    };
}

ecdsa!(ECDSA_P256_SHA256, p256, Sha256, ECDSA_P256, ECDSA_SHA256);
ecdsa!(ECDSA_P256_SHA384, p256, Sha384, ECDSA_P256, ECDSA_SHA384);
ecdsa!(ECDSA_P384_SHA256, p384, Sha256, ECDSA_P384, ECDSA_SHA256);
ecdsa!(ECDSA_P384_SHA384, p384, Sha384, ECDSA_P384, ECDSA_SHA384);

/// The key, if it is one of 2048 to 8192 bits.
fn rsa_key(der: &[u8]) -> Option<rsa::RsaPublicKey> {
    use rsa::traits::PublicKeyParts;
    // The number pair itself: RsaPublicKey's own decoder stops at 4096 bits.
    let k = rsa::pkcs1::RsaPublicKey::try_from(der).ok()?;
    let n = rsa::BigUint::from_bytes_be(k.modulus.as_bytes());
    let e = rsa::BigUint::from_bytes_be(k.public_exponent.as_bytes());
    let key = rsa::RsaPublicKey::new_with_max_size(n, e, 8192).ok()?;
    (key.n().bits() >= 2048).then_some(key)
}

macro_rules! rsa_sig {
    ($name:ident, $digest:ty, $sig:ident, $padding:expr) => {
        static $name: Signature = Signature {
            name: stringify!($name),
            key: alg_id::RSA_ENCRYPTION,
            signature: alg_id::$sig,
            check: |key, message, signature| rsa_key(key)?.verify($padding, &<$digest>::digest(message), signature).ok(),
        };
    };
}

rsa_sig!(RSA_PKCS1_SHA256, Sha256, RSA_PKCS1_SHA256, rsa::Pkcs1v15Sign::new::<Sha256>());
rsa_sig!(RSA_PKCS1_SHA384, Sha384, RSA_PKCS1_SHA384, rsa::Pkcs1v15Sign::new::<Sha384>());
rsa_sig!(RSA_PKCS1_SHA512, Sha512, RSA_PKCS1_SHA512, rsa::Pkcs1v15Sign::new::<Sha512>());
rsa_sig!(RSA_PSS_SHA256, Sha256, RSA_PSS_SHA256, rsa::Pss::new::<Sha256>());
rsa_sig!(RSA_PSS_SHA384, Sha384, RSA_PSS_SHA384, rsa::Pss::new::<Sha384>());
rsa_sig!(RSA_PSS_SHA512, Sha512, RSA_PSS_SHA512, rsa::Pss::new::<Sha512>());

pub(super) static SIGNATURES: WebPkiSupportedAlgorithms = WebPkiSupportedAlgorithms {
    all: &[
        &ECDSA_P256_SHA256, &ECDSA_P256_SHA384, &ECDSA_P384_SHA256, &ECDSA_P384_SHA384,
        &RSA_PSS_SHA256, &RSA_PSS_SHA384, &RSA_PSS_SHA512,
        &RSA_PKCS1_SHA256, &RSA_PKCS1_SHA384, &RSA_PKCS1_SHA512,
    ],
    // What a TLS 1.3 handshake may be signed with (PKCS#1 only signs
    // certificates there; rustls doesn't take it for the handshake).
    mapping: &[
        (SignatureScheme::ECDSA_NISTP256_SHA256, &[&ECDSA_P256_SHA256]),
        (SignatureScheme::ECDSA_NISTP384_SHA384, &[&ECDSA_P384_SHA384]),
        (SignatureScheme::RSA_PSS_SHA256, &[&RSA_PSS_SHA256]),
        (SignatureScheme::RSA_PSS_SHA384, &[&RSA_PSS_SHA384]),
        (SignatureScheme::RSA_PSS_SHA512, &[&RSA_PSS_SHA512]),
        (SignatureScheme::RSA_PKCS1_SHA256, &[&RSA_PKCS1_SHA256]),
        (SignatureScheme::RSA_PKCS1_SHA384, &[&RSA_PKCS1_SHA384]),
        (SignatureScheme::RSA_PKCS1_SHA512, &[&RSA_PKCS1_SHA512]),
    ],
};
