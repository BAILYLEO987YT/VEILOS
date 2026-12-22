// =====================================================================
// -----| Pairing two PCs, and the messages between paired ones |-----
// =====================================================================
//
// The mesh (distributed.rs) lets another PC read shared files and run
// commands, so it must know who is asking. Nothing here touches the network
// or the disk: bytes go in, bytes come out.
//
// Pairing. One PC (the host) shows a code, the user types it on the other
// (the guest). They run SPAKE2 (RFC 9382: P-256, SHA-256, HKDF, HMAC; the
// guest is A, the host B). Someone in between, or pretending to be either,
// gets one guess at the code per try and nothing to test guesses against
// later; a code allows `TRIES` tries and lasts `CODE_MS`. Both ids and names
// are part of the exchange, so they can't be swapped. What comes out is a
// 256-bit key only these two PCs have.
//
//   guest -> host   START    id, pA, name
//   host -> guest   ANSWER   id, pB, name
//   guest -> host   CONFIRM  id, MAC A     (the host checks it, and is paired)
//   host -> guest   DONE     MAC B         (the guest checks it, and is paired)
//
// Messages. ChaCha20-Poly1305, with a key made from the pair's, both ids,
// both PCs' `boot` (random, new at each start) and what it is for. So a
// message is good for one receiver, until that restarts, and in one place;
// its number (`seq`) is accepted once. A recorded message is never good
// again. (The pair's key itself is not replaced: whoever steals it from a
// disk can read recorded traffic.)
//
//   magic u32, channel u8, sender 8, sender's boot 16, seq u64, sealed

use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;
use hmac::{Hmac, Mac};
use orion::hazardous::aead::chacha20poly1305 as chacha;
use p256::elliptic_curve::group::GroupEncoding;
use p256::elliptic_curve::ops::Reduce;
use p256::elliptic_curve::sec1::{FromEncodedPoint, ToEncodedPoint};
use p256::elliptic_curve::{Field, PrimeField};
use p256::{AffinePoint, EncodedPoint, ProjectivePoint, Scalar, U256};
use sha2::{Digest, Sha256};

pub const SEALED_MAGIC: u32 = 0x4553_4C56; // "VLSE"
/// Before the sealed part.
pub const HEADER: usize = 4 + 1 + 8 + 16 + 8;
/// The seal's tag.
pub const TAG: usize = 16;

pub const CODE_DIGITS: usize = 8;
pub const CODE_MS: u64 = 5 * 60 * 1000;
const TRIES: u8 = 3;
const POINT: usize = 65;
const NAME_MAX: usize = 32;

type Id = [u8; 8];
type Boot = [u8; 16];

fn hmac(key: &[u8], parts: &[&[u8]]) -> [u8; 32] {
    let mut m = <Hmac<Sha256> as Mac>::new_from_slice(key).expect("HMAC takes any key length");
    for p in parts {
        m.update(p);
    }
    m.finalize().into_bytes().into()
}

/// HKDF-SHA256 with no salt: 32 bytes for `info`.
fn hkdf(secret: &[u8], info: &[&[u8]]) -> [u8; 32] {
    let prk = hmac(&[0; 32], &[secret]);
    let mut parts = info.to_vec();
    parts.push(&[1]);
    hmac(&prk, &parts)
}

/// Compare without telling, by the time it takes, where they differ.
fn same(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && core::hint::black_box(a.iter().zip(b).fold(0u8, |d, (x, y)| d | (x ^ y))) == 0
}

// ---- SPAKE2 -----------------------------------------------------------------

const M: [u8; 33] = [
    0x02, 0x88, 0x6e, 0x2f, 0x97, 0xac, 0xe4, 0x6e, 0x55, 0xba, 0x9d, 0xd7, 0x24, 0x25, 0x79, 0xf2, 0x99,
    0x3b, 0x64, 0xe1, 0x6e, 0xf3, 0xdc, 0xab, 0x95, 0xaf, 0xd4, 0x97, 0x33, 0x3d, 0x8f, 0xa1, 0x2f,
];
const N: [u8; 33] = [
    0x03, 0xd8, 0xbb, 0xd6, 0xc6, 0x39, 0xc6, 0x29, 0x37, 0xb0, 0x4d, 0x99, 0x7f, 0x38, 0xc3, 0x77, 0x07,
    0x19, 0xc6, 0x29, 0xd7, 0x01, 0x4d, 0x49, 0xa2, 0x4b, 0x4f, 0x98, 0xba, 0xa1, 0x29, 0x2b, 0x49,
];

fn constant(p: &[u8; 33]) -> ProjectivePoint {
    ProjectivePoint::from_bytes(p.into()).expect("a point of the standard")
}

fn encode(p: &ProjectivePoint) -> [u8; POINT] {
    let mut out = [0u8; POINT];
    let e = p.to_affine().to_encoded_point(false);
    // (The point at infinity is one byte: it stays zeros, which `decode`
    // refuses.)
    if e.as_bytes().len() == POINT {
        out.copy_from_slice(e.as_bytes());
    }
    out
}

/// A point from the other side: on the curve, and not infinity.
fn decode(b: &[u8]) -> Option<ProjectivePoint> {
    if b.len() != POINT || b[0] != 4 {
        return None;
    }
    let e = EncodedPoint::from_bytes(b).ok()?;
    let p: Option<AffinePoint> = AffinePoint::from_encoded_point(&e).into();
    p.map(ProjectivePoint::from)
}

/// What both sides of an exchange get out of it.
struct Agreed {
    /// The shared secret (Ke).
    ke: [u8; 16],
    mac_a: [u8; 32],
    mac_b: [u8; 32],
}

fn agree(a: &[u8], b: &[u8], pa: &[u8], pb: &[u8], k: &ProjectivePoint, w: &Scalar) -> Agreed {
    let mut tt = Vec::new();
    for part in [a, b, pa, pb, &encode(k)[..], &w.to_repr()[..]] {
        tt.extend_from_slice(&(part.len() as u64).to_le_bytes());
        tt.extend_from_slice(part);
    }
    let h: [u8; 32] = Sha256::digest(&tt).into();
    let kc = hkdf(&h[16..], &[b"ConfirmationKeys"]);
    let mut ke = [0u8; 16];
    ke.copy_from_slice(&h[..16]);
    Agreed { ke, mac_a: hmac(&kc[..16], &[&tt]), mac_b: hmac(&kc[16..], &[&tt]) }
}

fn scalar(bytes: &[u8; 32]) -> Scalar {
    <Scalar as Reduce<U256>>::reduce_bytes(&(*bytes).into())
}

/// The code as SPAKE2's w.
fn stretch(code: &str) -> Scalar {
    let mut w = [0u8; 32];
    pbkdf2::pbkdf2_hmac::<Sha256>(code.as_bytes(), b"VEILOS mesh pairing", 2000, &mut w);
    scalar(&w)
}

fn random_scalar(random: &mut dyn FnMut(&mut [u8])) -> Scalar {
    loop {
        let mut b = [0u8; 32];
        random(&mut b);
        let s = scalar(&b);
        if !bool::from(s.is_zero()) {
            return s;
        }
    }
}

/// The guest's message, and its secret.
fn blind(w: &Scalar, x: &Scalar, constant: ProjectivePoint) -> [u8; POINT] {
    encode(&(ProjectivePoint::GENERATOR * x + constant * w))
}

/// K from the other side's message.
fn unblind(w: &Scalar, x: &Scalar, theirs: &[u8], constant: ProjectivePoint) -> Option<ProjectivePoint> {
    let k = (decode(theirs)? - constant * w) * x;
    if k == ProjectivePoint::IDENTITY { None } else { Some(k) }
}

fn pair_key(ke: &[u8; 16]) -> [u8; 32] {
    hkdf(ke, &[b"VEILOS mesh pair"])
}

// ---- pairing ----------------------------------------------------------------

/// A new code: digits, each as likely as the others.
pub fn new_code(random: &mut dyn FnMut(&mut [u8])) -> String {
    let mut code = String::new();
    while code.len() < CODE_DIGITS {
        let mut b = [0u8; 1];
        random(&mut b);
        if b[0] < 250 {
            code.push((b'0' + b[0] % 10) as char);
        }
    }
    code
}

/// What was typed, as a code: spaces and dashes don't count.
pub fn typed_code(s: &str) -> Option<String> {
    let c: String = s.chars().filter(|c| !matches!(c, ' ' | '-')).collect();
    if c.len() == CODE_DIGITS && c.bytes().all(|b| b.is_ascii_digit()) { Some(c) } else { None }
}

/// A name safe to show and to keep in a line of text.
fn clean(name: &[u8]) -> String {
    let s: String = name.iter().take(NAME_MAX).map(|&c| if (0x20..0x7F).contains(&c) { c as char } else { '?' }).collect();
    let s = s.trim();
    String::from(if s.is_empty() { "?" } else { s })
}

/// Another PC we are paired with.
#[derive(Clone)]
pub struct Pair {
    pub id: Id,
    pub name: String,
    pub key: [u8; 32],
    /// Its boot, from its last beacon or message.
    pub boot: Boot,
    /// The numbers taken: (its boot, channel, highest, which of the 64 up
    /// to it).
    taken: Vec<(Boot, u8, u64, u64)>,
}

impl Pair {
    pub fn new(id: Id, name: &str, key: [u8; 32]) -> Self {
        Pair { id, name: clean(name.as_bytes()), key, boot: [0; 16], taken: Vec::new() }
    }

    /// Take `seq` if it wasn't yet. Too old to tell counts as taken.
    fn take(&mut self, boot: &Boot, channel: u8, seq: u64) -> bool {
        let Some((.., top, seen)) = self.taken.iter_mut().find(|t| t.0 == *boot && t.1 == channel) else {
            self.taken.push((*boot, channel, seq, 1));
            return true;
        };
        if seq > *top {
            let by = seq - *top;
            *seen = if by < 64 { *seen << by | 1 } else { 1 };
            *top = seq;
            return true;
        }
        let back = *top - seq;
        if back >= 64 || *seen >> back & 1 != 0 {
            return false;
        }
        *seen |= 1 << back;
        true
    }
}

fn hello(id: &Id, point: &[u8; POINT], name: &str) -> Vec<u8> {
    let mut m = id.to_vec();
    m.extend_from_slice(point);
    m.extend_from_slice(clean(name.as_bytes()).as_bytes());
    m
}

/// (id, point, name)
fn parse_hello(m: &[u8]) -> Option<(Id, &[u8], &[u8])> {
    if m.len() < 8 + POINT || m.len() > 8 + POINT + NAME_MAX {
        return None;
    }
    Some((m[..8].try_into().ok()?, &m[8..8 + POINT], &m[8 + POINT..]))
}

/// A PC as SPAKE2 names it: its id and name.
fn identity(id: &Id, name: &[u8]) -> Vec<u8> {
    [&id[..], name].concat()
}

/// The PC showing a code.
pub struct Host {
    pub code: String,
    pub until: u64,
    tries: u8,
    w: Scalar,
    /// The guest that has started, and what it must send next.
    waiting: Option<(Pair, Agreed)>,
}

impl Host {
    pub fn new(code: String, now: u64) -> Self {
        Host { w: stretch(&code), code, until: now + CODE_MS, tries: TRIES, waiting: None }
    }

    /// The code is no longer good.
    pub fn over(&self, now: u64) -> bool {
        now >= self.until || (self.tries == 0 && self.waiting.is_none())
    }

    /// START: the ANSWER, or None to refuse. Uses up one of the code's tries.
    pub fn start(&mut self, me: &Id, my_name: &str, m: &[u8], now: u64, random: &mut dyn FnMut(&mut [u8])) -> Option<Vec<u8>> {
        self.waiting = None;
        if now >= self.until || self.tries == 0 {
            return None;
        }
        self.tries -= 1;
        let (id, pa, name) = parse_hello(m)?;
        if id == *me {
            return None;
        }
        let y = random_scalar(random);
        let pb = blind(&self.w, &y, constant(&N));
        let k = unblind(&self.w, &y, pa, constant(&M))?;
        let my_name = clean(my_name.as_bytes());
        let agreed = agree(&identity(&id, name), &identity(me, my_name.as_bytes()), pa, &pb, &k, &self.w);
        let pair = Pair::new(id, &clean(name), pair_key(&agreed.ke));
        self.waiting = Some((pair, agreed));
        Some(hello(me, &pb, &my_name))
    }

    /// CONFIRM: the guest knows the code. The DONE to send and the pair, or
    /// None to refuse.
    pub fn confirm(&mut self, m: &[u8], now: u64) -> Option<(Vec<u8>, Pair)> {
        let (pair, agreed) = self.waiting.take()?;
        if now >= self.until || m.len() != 40 || m[..8] != pair.id || !same(&m[8..], &agreed.mac_a) {
            return None;
        }
        self.tries = 0; // a code pairs one PC
        Some((agreed.mac_b.to_vec(), pair))
    }
}

/// The PC the code was typed on.
pub struct Guest {
    me: Id,
    name: String,
    w: Scalar,
    x: Scalar,
    pa: [u8; POINT],
}

impl Guest {
    /// The guest, and START.
    pub fn new(me: Id, name: &str, code: &str, random: &mut dyn FnMut(&mut [u8])) -> (Self, Vec<u8>) {
        let (w, x) = (stretch(code), random_scalar(random));
        let pa = blind(&w, &x, constant(&M));
        let name = clean(name.as_bytes());
        let start = hello(&me, &pa, &name);
        (Guest { me, name, w, x, pa }, start)
    }

    /// ANSWER: CONFIRM, the pair and the DONE to expect. The pair is good
    /// only once that has come (`done`).
    pub fn answer(self, m: &[u8]) -> Option<(Vec<u8>, Pair, [u8; 32])> {
        let (id, pb, name) = parse_hello(m)?;
        if id == self.me {
            return None;
        }
        let k = unblind(&self.w, &self.x, pb, constant(&N))?;
        let agreed = agree(&identity(&self.me, self.name.as_bytes()), &identity(&id, name), &self.pa, pb, &k, &self.w);
        let mut confirm = self.me.to_vec();
        confirm.extend_from_slice(&agreed.mac_a);
        Some((confirm, Pair::new(id, &clean(name), pair_key(&agreed.ke)), agreed.mac_b))
    }
}

/// DONE shows the host knows the code too.
pub fn done(m: &[u8], expected: &[u8; 32]) -> bool {
    same(m, expected)
}

// ---- sealed messages ----------------------------------------------------------

/// What a message is for. One made for one is no good as another.
pub const DATAGRAM: u8 = 1;
pub const REQUEST: u8 = 2;
pub const RESPONSE: u8 = 3;

/// This PC, as other PCs know it.
#[derive(Clone, Copy)]
pub struct Me {
    pub id: Id,
    pub boot: Boot,
}

fn message_key(key: &[u8; 32], channel: u8, from: (&Id, &Boot), to: (&Id, &Boot)) -> chacha::SecretKey {
    let k = hkdf(key, &[b"VEILOS mesh message", &[channel], from.0, from.1, to.0, to.1]);
    chacha::SecretKey::from_slice(&k).expect("32 bytes")
}

fn nonce(seq: u64) -> chacha::Nonce {
    let mut n = [0u8; 12];
    n[4..].copy_from_slice(&seq.to_le_bytes());
    chacha::Nonce::from_slice(&n).expect("12 bytes")
}

/// Seal `plain` for `pair`. `seq` must never be used twice in one boot.
pub fn seal(me: &Me, pair: &Pair, channel: u8, seq: u64, plain: &[u8]) -> Option<Vec<u8>> {
    let mut m = Vec::with_capacity(HEADER + plain.len() + TAG);
    m.extend_from_slice(&SEALED_MAGIC.to_le_bytes());
    m.push(channel);
    m.extend_from_slice(&me.id);
    m.extend_from_slice(&me.boot);
    m.extend_from_slice(&seq.to_le_bytes());
    let key = message_key(&pair.key, channel, (&me.id, &me.boot), (&pair.id, &pair.boot));
    let mut sealed = vec![0u8; plain.len() + TAG];
    chacha::seal(&key, &nonce(seq), plain, Some(&m), &mut sealed).ok()?;
    m.extend_from_slice(&sealed);
    Some(m)
}

/// Who a sealed message says it is from (not proven until `open`).
pub fn sender(m: &[u8]) -> Option<Id> {
    if m.len() < 13 || m[..4] != SEALED_MAGIC.to_le_bytes() {
        return None;
    }
    m[5..13].try_into().ok()
}

/// Open a message sealed for us on `channel`: whose it is (an index in
/// `pairs`), its number and what it says. None if it isn't from a paired PC,
/// was changed on the way, or was seen before.
pub fn open(me: &Me, pairs: &mut [Pair], channel: u8, m: &[u8]) -> Option<(usize, u64, Vec<u8>)> {
    let id = sender(m)?;
    if m.len() < HEADER + TAG || m[4] != channel {
        return None;
    }
    let boot: Boot = m[13..29].try_into().ok()?;
    let seq = u64::from_le_bytes(m[29..37].try_into().ok()?);
    let at = pairs.iter().position(|p| p.id == id)?;
    let pair = &mut pairs[at];
    let key = message_key(&pair.key, channel, (&id, &boot), (&me.id, &me.boot));
    let mut plain = vec![0u8; m.len() - HEADER - TAG];
    // (orion refuses an empty message: there is always a message type.)
    chacha::open(&key, &nonce(seq), &m[HEADER..], Some(&m[..HEADER]), &mut plain).ok()?;
    if !pair.take(&boot, channel, seq) {
        return None;
    }
    pair.boot = boot;
    Some((at, seq, plain))
}

// ---- the list of pairs, as kept on disk ---------------------------------------

/// A line a pair: id, key, name.
pub fn save(pairs: &[Pair]) -> String {
    let mut out = String::from("VMP1\n");
    for p in pairs {
        for b in p.id.iter().chain(&p.key) {
            out.push_str(&alloc::format!("{:02x}", b));
        }
        out.push_str(&alloc::format!(" {}\n", p.name));
    }
    out
}

pub fn load(text: &str) -> Vec<Pair> {
    let mut lines = text.lines();
    if lines.next() != Some("VMP1") {
        return Vec::new();
    }
    lines.filter_map(|l| {
        let (hex, name) = l.split_once(' ')?;
        if hex.len() != 80 || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
            return None;
        }
        let b: Vec<u8> = (0..40).filter_map(|i| u8::from_str_radix(&hex[i * 2..i * 2 + 2], 16).ok()).collect();
        Some(Pair::new(b[..8].try_into().ok()?, name, b[8..].try_into().ok()?))
    }).collect()
}

/// The first test vector of RFC 9382, appendix B: true if we agree with it.
pub fn self_test() -> bool {
    let hex = |s: &str| -> [u8; 32] { core::array::from_fn(|i| u8::from_str_radix(&s[i * 2..i * 2 + 2], 16).unwrap_or(0)) };
    vector(b"server", b"client",
        &hex("2ee57912099d31560b3a44b1184b9b4866e904c49d12ac5042c97dca461b1a5f"),
        &hex("43dd0fd7215bdcb482879fca3220c6a968e66d70b1356cac18bb26c84a78d729"),
        &hex("dcb60106f276b02606d8ef0a328c02e4b629f84f89786af5befb0bc75b6e66be"))
        .is_some_and(|v| v.0 == hex("58ad4aa88e0b60d5061eb6b5dd93e80d9c4f00d127c65b3b35b1b5281fee38f0")
            && v.1 == hex("d3e2e547f1ae04f2dbdbf0fc4b79f8ecff2dff314b5d32fe9fcef2fb26dc459b"))
}

/// Both sides of an exchange with the numbers given: (MAC A, MAC B, Ke).
pub fn vector(a: &[u8], b: &[u8], w: &[u8; 32], x: &[u8; 32], y: &[u8; 32]) -> Option<([u8; 32], [u8; 32], [u8; 16])> {
    let (w, x, y) = (scalar(w), scalar(x), scalar(y));
    let (pa, pb) = (blind(&w, &x, constant(&M)), blind(&w, &y, constant(&N)));
    let ka = unblind(&w, &x, &pb, constant(&N))?;
    let kb = unblind(&w, &y, &pa, constant(&M))?;
    if ka != kb {
        return None;
    }
    let r = agree(a, b, &pa, &pb, &ka, &w);
    Some((r.mac_a, r.mac_b, r.ke))
}
