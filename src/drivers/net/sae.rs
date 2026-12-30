//! WPA3's password handshake, "simultaneous authentication of equals" (IEEE
//! 802.11 12.4), on the NIST P-256 curve, the one every WPA3 network has to
//! offer.
//!
//! Both sides turn the password into a point of the curve, then prove to each
//! other that they had the same one, in two authentication frames each
//! ("commit" and "confirm"). Who listens, or tries a password, learns no
//! more than whether that one password was right. What comes out is the key
//! that the 4-way handshake (wpa.rs) starts from.
//!
//! There are two ways to the point: "hunting and pecking", which every WPA3
//! access point knows, and the newer "hash to element", used with those that
//! say they can. The first always takes its 40 rounds, and works with the
//! same steps in each, so that time tells nothing about the password.

use alloc::{format, string::String, vec::Vec};
use hmac::{Hmac, Mac};
use p256::elliptic_curve::ff::PrimeField;
use p256::elliptic_curve::generic_array::GenericArray;
use p256::elliptic_curve::group::Group;
use p256::elliptic_curve::hash2curve::{FromOkm, MapToCurve};
use p256::elliptic_curve::point::DecompressPoint;
use p256::elliptic_curve::sec1::{FromEncodedPoint, ToEncodedPoint};
use p256::elliptic_curve::subtle::{Choice, ConditionallySelectable, ConstantTimeEq};
use p256::{AffinePoint, EncodedPoint, FieldElement, ProjectivePoint, Scalar};
use sha2::Sha256;

use super::wpa::kdf;

/// P-256's number.
const GROUP: u16 = 19;
/// Rounds of hunting and pecking.
const ROUNDS: u8 = 40;
/// The authentication algorithm.
const SAE: u16 = 3;
/// Status codes: come back with this token, group refused, hash to element.
const TOKEN: u16 = 76;
const NO_GROUP: u16 = 77;
const H2E: u16 = 126;

fn hmac(key: &[u8], parts: &[&[u8]]) -> [u8; 32] {
    let mut m = <Hmac<Sha256> as Mac>::new_from_slice(key).expect("HMAC takes any key length");
    for p in parts {
        m.update(p);
    }
    m.finalize().into_bytes().into()
}

/// The two addresses, the higher first.
fn addresses(a: &[u8; 6], b: &[u8; 6]) -> [u8; 12] {
    let (hi, lo) = if a > b { (a, b) } else { (b, a) };
    let mut out = [0; 12];
    out[..6].copy_from_slice(hi);
    out[6..].copy_from_slice(lo);
    out
}

/// The point for a password between two addresses, by hunting and pecking.
pub fn hunt(password: &[u8], us: &[u8; 6], ap: &[u8; 6]) -> Option<ProjectivePoint> {
    let who = addresses(us, ap);
    const P: [u8; 32] = [
        0xFF, 0xFF, 0xFF, 0xFF, 0, 0, 0, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF,
    ];
    let (mut found, mut point) = (Choice::from(0), AffinePoint::IDENTITY);
    for i in 1..=ROUNDS {
        let seed = hmac(&who, &[password, &[i]]);
        let x = kdf(&seed, b"SAE Hunting and Pecking", &P, 32);
        // None if it isn't a field element, or no point has that x.
        let p = AffinePoint::decompress(GenericArray::from_slice(&x), Choice::from(seed[31] & 1));
        let here = p.is_some();
        let p = p.unwrap_or(AffinePoint::IDENTITY);
        point = AffinePoint::conditional_select(&point, &p, here & !found);
        found |= here;
    }
    bool::from(found).then(|| point.into())
}

/// The point for a password and a network's name, by hash to element. One
/// for two addresses comes from it (`for_addresses`).
pub fn hash_to_element(password: &[u8], ssid: &[u8]) -> ProjectivePoint {
    // HKDF: extract, then 48 bytes for each of the two points.
    let seed = hmac(ssid, &[password]);
    let half = |info: &[u8]| {
        let one = hmac(&seed, &[info, &[1]]);
        let two = hmac(&seed, &[&one, info, &[2]]);
        let mut okm = [0; 48];
        okm[..32].copy_from_slice(&one);
        okm[32..].copy_from_slice(&two[..16]);
        FieldElement::from_okm(GenericArray::from_slice(&okm)).map_to_curve()
    };
    half(b"SAE Hash to Element u1 P1") + half(b"SAE Hash to Element u2 P2")
}

pub fn for_addresses(pt: &ProjectivePoint, us: &[u8; 6], ap: &[u8; 6]) -> ProjectivePoint {
    let v = hmac(&[0; 32], &[&addresses(us, ap)]);
    // v modulo (the order - 1), plus 1: never 0. As v is under twice the
    // order, that is v or v less the order, plus 1.
    let order_less_1 = (-Scalar::ONE).to_repr();
    let mut n = v;
    if v[..] >= order_less_1[..] {
        let mut borrow = 0;
        for i in (0..32).rev() {
            let d = v[i] as i32 - order_less_1[i] as i32 - borrow;
            n[i] = d as u8;
            borrow = (d < 0) as i32;
        }
    }
    let n: Option<Scalar> = Scalar::from_repr(n.into()).into();
    *pt * (n.unwrap_or(Scalar::ZERO) + Scalar::ONE)
}

/// Our side with one access point.
pub struct Sae {
    pwe: ProjectivePoint,
    h2e: bool,
    rand: Scalar,
    scalar: Scalar,
    element: [u8; 64],
    keys: Option<Keys>,
    /// Counts our confirms.
    sent: u16,
}

struct Keys {
    kck: [u8; 32],
    pmk: [u8; 32],
    scalar: [u8; 32],
    element: [u8; 64],
}

/// A scalar from 2 up.
fn random_scalar(random: &mut dyn FnMut(&mut [u8])) -> Scalar {
    loop {
        let mut b = [0; 32];
        random(&mut b);
        let s: Option<Scalar> = Scalar::from_repr(b.into()).into();
        if let Some(s) = s.filter(|s| *s != Scalar::ZERO && *s != Scalar::ONE) {
            return s;
        }
    }
}

/// x and y; None for the point at infinity.
fn xy(p: &ProjectivePoint) -> Option<[u8; 64]> {
    p.to_affine().to_encoded_point(false).as_bytes().get(1..65)?.try_into().ok()
}

impl Sae {
    pub fn new(pwe: ProjectivePoint, h2e: bool, random: &mut dyn FnMut(&mut [u8])) -> Self {
        loop {
            let (rand, mask) = (random_scalar(random), random_scalar(random));
            let scalar = rand + mask;
            if scalar == Scalar::ZERO || scalar == Scalar::ONE {
                continue;
            }
            let Some(element) = xy(&-(pwe * mask)) else { continue };
            return Sae { pwe, h2e, rand, scalar, element, keys: None, sent: 0 };
        }
    }

    /// Our commit, as the body of an authentication frame.
    pub fn commit(&self, token: Option<&[u8]>) -> Vec<u8> {
        let mut b = Vec::with_capacity(104);
        for v in [SAE, 1, if self.h2e { H2E } else { 0 }, GROUP] {
            b.extend_from_slice(&v.to_le_bytes());
        }
        if let Some(t) = token.filter(|_| !self.h2e) {
            b.extend_from_slice(t);
        }
        b.extend_from_slice(&self.scalar.to_repr());
        b.extend_from_slice(&self.element);
        if let Some(t) = token.filter(|_| self.h2e) {
            b.extend_from_slice(&[255, t.len() as u8 + 1, 93]);
            b.extend_from_slice(t);
        }
        b
    }

    /// Theirs, from after the status: the keys, or None if it isn't sound.
    pub fn take_commit(&mut self, d: &[u8]) -> Option<()> {
        if d.len() < 98 || u16::from_le_bytes([d[0], d[1]]) != GROUP {
            return None;
        }
        let (scalar, element): ([u8; 32], [u8; 64]) = (d[2..34].try_into().ok()?, d[34..98].try_into().ok()?);
        let s: Option<Scalar> = Scalar::from_repr(scalar.into()).into();
        let s = s.filter(|s| *s != Scalar::ZERO && *s != Scalar::ONE)?;
        // Ours sent back to us?
        if scalar[..] == self.scalar.to_repr()[..] || element == self.element {
            return None;
        }
        let e: Option<AffinePoint> = AffinePoint::from_encoded_point(&EncodedPoint::from_untagged_bytes(GenericArray::from_slice(&element))).into();
        let k = (self.pwe * s + ProjectivePoint::from(e?)) * self.rand;
        if bool::from(k.is_identity()) {
            return None;
        }
        let k = xy(&k)?;
        let seed = hmac(&[0; 32], &[&k[..32]]);
        let both = (self.scalar + s).to_repr();
        let keys = kdf(&seed, b"SAE KCK and PMK", &both, 64);
        self.keys = Some(Keys { kck: keys[..32].try_into().ok()?, pmk: keys[32..].try_into().ok()?, scalar, element });
        Some(())
    }

    /// Our confirm, a new one each time.
    pub fn confirm(&mut self) -> Option<Vec<u8>> {
        let k = self.keys.as_ref()?;
        self.sent += 1;
        let n = self.sent.to_le_bytes();
        let mut b = Vec::with_capacity(40);
        for v in [SAE, 2, 0] {
            b.extend_from_slice(&v.to_le_bytes());
        }
        b.extend_from_slice(&n);
        b.extend_from_slice(&hmac(&k.kck, &[&n, &self.scalar.to_repr(), &self.element, &k.scalar, &k.element]));
        Some(b)
    }

    /// Theirs, from after the status: the key both have now, if it's right.
    pub fn take_confirm(&self, d: &[u8]) -> Option<[u8; 32]> {
        let k = self.keys.as_ref()?;
        let (n, theirs) = (d.get(..2)?, d.get(2..34)?);
        let right = hmac(&k.kck, &[n, &k.scalar, &k.element, &self.scalar.to_repr(), &self.element]);
        bool::from(right.ct_eq(theirs)).then_some(k.pmk)
    }
}

/// How authentication frames get to the access point and back.
pub trait Air {
    /// Send one with this body.
    fn send(&mut self, body: &[u8]) -> Result<(), String>;
    /// The body of the next from it, if one comes within `ms`.
    fn next(&mut self, ms: u64) -> Result<Option<Vec<u8>>, String>;
}

/// Authenticate: the key for the 4-way handshake.
pub fn authenticate(air: &mut dyn Air, pwe: ProjectivePoint, h2e: bool, random: &mut dyn FnMut(&mut [u8])) -> Result<[u8; 32], String> {
    let mut sae = Sae::new(pwe, h2e, random);
    let mut token: Option<Vec<u8>> = None;
    let mut tries = 0;
    // A slow access point takes a while over its sums.
    'commit: loop {
        if tries == 5 {
            return Err(String::from("the access point didn't answer (WPA3)"));
        }
        tries += 1;
        air.send(&sae.commit(token.as_deref()))?;
        for _ in 0..8 {
            let Some(b) = air.next(800)? else { continue 'commit };
            let Some((status, rest)) = answer(&b, 1)? else { continue };
            match status {
                0 | H2E if (status == H2E) == h2e => {
                    sae.take_commit(rest).ok_or("the access point's WPA3 answer isn't sound")?;
                    break 'commit;
                }
                TOKEN if rest.len() > 2 => {
                    // It is busy, and wants to see that we're really here.
                    let t = &rest[2..];
                    token = Some(match t {
                        [255, n, 93, t @ ..] if h2e => t.get(..(*n as usize).saturating_sub(1)).unwrap_or(t).to_vec(),
                        _ => t.to_vec(),
                    });
                    continue 'commit;
                }
                NO_GROUP => return Err(String::from("the access point doesn't take WPA3's usual curve (P-256)")),
                s => return Err(format!("the access point refused WPA3 (status {})", s)),
            }
        }
    }
    for _ in 0..4 {
        air.send(&sae.confirm().ok_or("no keys")?)?;
        for _ in 0..8 {
            let Some(b) = air.next(800)? else { break };
            // Its commit again: it hasn't had our confirm.
            if b.get(2..4) == Some(&[1, 0]) {
                break;
            }
            match answer(&b, 2)? {
                Some((0, rest)) => return sae.take_confirm(rest).ok_or_else(|| String::from("the access point has another password (wrong password?)")),
                Some((s, _)) => return Err(format!("the access point refused ours (status {}: wrong password?)", s)),
                None => {}
            }
        }
    }
    Err(String::from("WPA3 authentication not finished (wrong password?)"))
}

/// An authentication frame's status and what follows, if it is number `seq`.
fn answer(b: &[u8], seq: u16) -> Result<Option<(u16, &[u8])>, String> {
    if b.len() < 6 {
        return Ok(None);
    }
    let v = |o: usize| u16::from_le_bytes([b[o], b[o + 1]]);
    if v(0) != SAE {
        return Err(format!("the access point doesn't do WPA3 after all (algorithm {}, status {})", v(0), v(4)));
    }
    // A refusal can come with either number.
    Ok((v(2) == seq || v(4) != 0 && v(4) != H2E).then(|| (v(4), &b[6..])))
}
