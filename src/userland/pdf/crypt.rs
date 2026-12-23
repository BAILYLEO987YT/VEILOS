//! The standard security handler: RC4 and AES, revisions 2 to 6. A PDF
//! encrypted only to restrict printing or copying opens with no password;
//! one with a user password opens once it's typed.

use alloc::vec::Vec;

use super::limits::{Error, Fuel, Grow, Result};
use super::object::{Dict, Obj};

// -----| MD5 and RC4 |-----
//
// Broken as ciphers, but they're what these files use. The kernel has no
// other need of them, so they're here.

const MD5_SHIFT: [[u32; 4]; 4] = [[7, 12, 17, 22], [5, 9, 14, 20], [4, 11, 16, 23], [6, 10, 15, 21]];

/// floor(2^32 * |sin(i + 1)|).
const MD5_K: [u32; 64] = [
    0xd76aa478, 0xe8c7b756, 0x242070db, 0xc1bdceee, 0xf57c0faf, 0x4787c62a, 0xa8304613, 0xfd469501, 0x698098d8, 0x8b44f7af, 0xffff5bb1,
    0x895cd7be, 0x6b901122, 0xfd987193, 0xa679438e, 0x49b40821, 0xf61e2562, 0xc040b340, 0x265e5a51, 0xe9b6c7aa, 0xd62f105d, 0x02441453,
    0xd8a1e681, 0xe7d3fbc8, 0x21e1cde6, 0xc33707d6, 0xf4d50d87, 0x455a14ed, 0xa9e3e905, 0xfcefa3f8, 0x676f02d9, 0x8d2a4c8a, 0xfffa3942,
    0x8771f681, 0x6d9d6122, 0xfde5380c, 0xa4beea44, 0x4bdecfa9, 0xf6bb4b60, 0xbebfbc70, 0x289b7ec6, 0xeaa127fa, 0xd4ef3085, 0x04881d05,
    0xd9d4d039, 0xe6db99e5, 0x1fa27cf8, 0xc4ac5665, 0xf4292244, 0x432aff97, 0xab9423a7, 0xfc93a039, 0x655b59c3, 0x8f0ccc92, 0xffeff47d,
    0x85845dd1, 0x6fa87e4f, 0xfe2ce6e0, 0xa3014314, 0x4e0811a1, 0xf7537e82, 0xbd3af235, 0x2ad7d2bb, 0xeb86d391,
];

/// MD5 of `parts`, one after another (short: keys and salts).
pub fn md5(parts: &[&[u8]]) -> [u8; 16] {
    let mut msg: Vec<u8> = parts.concat();
    let bits = msg.len() as u64 * 8;
    msg.push(0x80);
    while msg.len() % 64 != 56 {
        msg.push(0);
    }
    msg.extend_from_slice(&bits.to_le_bytes());
    let mut s = [0x67452301u32, 0xefcdab89, 0x98badcfe, 0x10325476];
    for block in msg.chunks_exact(64) {
        let w = |i: usize| u32::from_le_bytes([block[i * 4], block[i * 4 + 1], block[i * 4 + 2], block[i * 4 + 3]]);
        let [mut a, mut b, mut c, mut d] = s;
        for i in 0..64 {
            let (f, g) = match i / 16 {
                0 => (b & c | !b & d, i),
                1 => (d & b | !d & c, (5 * i + 1) % 16),
                2 => (b ^ c ^ d, (3 * i + 5) % 16),
                _ => (c ^ (b | !d), 7 * i % 16),
            };
            let t = a.wrapping_add(f).wrapping_add(MD5_K[i]).wrapping_add(w(g));
            a = d;
            d = c;
            c = b;
            b = b.wrapping_add(t.rotate_left(MD5_SHIFT[i / 16][i % 4]));
        }
        s = [s[0].wrapping_add(a), s[1].wrapping_add(b), s[2].wrapping_add(c), s[3].wrapping_add(d)];
    }
    let mut out = [0u8; 16];
    for (o, v) in out.chunks_exact_mut(4).zip(s) {
        o.copy_from_slice(&v.to_le_bytes());
    }
    out
}

pub fn rc4(key: &[u8], data: &mut [u8]) {
    if key.is_empty() {
        return;
    }
    let mut s = [0u8; 256];
    for (i, v) in s.iter_mut().enumerate() {
        *v = i as u8;
    }
    let mut j = 0u8;
    for i in 0..256 {
        j = j.wrapping_add(s[i]).wrapping_add(key[i % key.len()]);
        s.swap(i, j as usize);
    }
    let (mut i, mut j) = (0u8, 0u8);
    for b in data {
        i = i.wrapping_add(1);
        j = j.wrapping_add(s[i as usize]);
        s.swap(i as usize, j as usize);
        *b ^= s[s[i as usize].wrapping_add(s[j as usize]) as usize];
    }
}

// -----| AES in CBC mode |-----

enum Aes {
    K128(aes::Aes128),
    K256(alloc::boxed::Box<aes::Aes256>),
}

impl Aes {
    fn new(key: &[u8]) -> Option<Aes> {
        use aes::cipher::KeyInit;
        match key.len() {
            16 => aes::Aes128::new_from_slice(key).ok().map(Aes::K128),
            32 => aes::Aes256::new_from_slice(key).ok().map(|k| Aes::K256(alloc::boxed::Box::new(k))),
            _ => None,
        }
    }

    fn decrypt(&self, block: &mut [u8; 16]) {
        use aes::cipher::BlockDecrypt;
        let b = aes::Block::from_mut_slice(block);
        match self {
            Aes::K128(k) => k.decrypt_block(b),
            Aes::K256(k) => k.decrypt_block(b),
        }
    }

    fn encrypt(&self, block: &mut [u8; 16]) {
        use aes::cipher::BlockEncrypt;
        let b = aes::Block::from_mut_slice(block);
        match self {
            Aes::K128(k) => k.encrypt_block(b),
            Aes::K256(k) => k.encrypt_block(b),
        }
    }
}

/// Decrypt whole blocks in place.
fn cbc_decrypt(aes: &Aes, mut iv: [u8; 16], data: &mut [u8], fuel: &Fuel) -> Result<()> {
    for part in data.chunks_mut(4096) {
        fuel.burn(part.len())?;
        for c in part.chunks_exact_mut(16) {
            let mut b = [0u8; 16];
            b.copy_from_slice(c);
            let this = b;
            aes.decrypt(&mut b);
            for i in 0..16 {
                c[i] = b[i] ^ iv[i];
            }
            iv = this;
        }
    }
    Ok(())
}

/// A string or stream encrypted with AES: an IV, then blocks, padded.
fn aes_open(key: &[u8], data: &[u8], fuel: &Fuel) -> Result<Vec<u8>> {
    let aes = Aes::new(key).ok_or(Error::Encryption)?;
    if data.len() < 32 {
        return Ok(Vec::new());
    }
    let mut iv = [0u8; 16];
    iv.copy_from_slice(&data[..16]);
    let body = &data[16..];
    let mut v = super::limits::room_for(body.len())?;
    v.extend_from_slice(&body[..body.len() / 16 * 16]);
    cbc_decrypt(&aes, iv, &mut v, fuel)?;
    let pad = v.last().copied().unwrap_or(0) as usize;
    if (1..=16).contains(&pad) {
        v.truncate(v.len() - pad);
    }
    Ok(v)
}

// -----| the handler |-----

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Method {
    None,
    Rc4,
    /// AES-128, a key for each object.
    Aes128,
    /// AES-256, one key.
    Aes256,
}

pub struct Crypt {
    key: Vec<u8>,
    strings: Method,
    streams: Method,
    pub encrypt_metadata: bool,
}

const PAD: [u8; 32] = [
    0x28, 0xBF, 0x4E, 0x5E, 0x4E, 0x75, 0x8A, 0x41, 0x64, 0x00, 0x4E, 0x56, 0xFF, 0xFA, 0x01, 0x08, 0x2E, 0x2E, 0x00, 0xB6, 0xD0, 0x68, 0x3E, 0x80,
    0x2F, 0x0C, 0xA9, 0xFE, 0x64, 0x53, 0x69, 0x7A,
];

/// The encryption dictionary's values, resolved by the caller.
struct Params<'a> {
    r: i64,
    /// Key length in bytes.
    n: usize,
    o: &'a [u8],
    u: &'a [u8],
    p: i64,
    id: &'a [u8],
    metadata: bool,
}

/// Revisions 2 to 4: the file's key, for a user password.
fn old_key(p: &Params, password: &[u8]) -> Vec<u8> {
    let mut pw = [0u8; 32];
    let n = password.len().min(32);
    pw[..n].copy_from_slice(&password[..n]);
    pw[n..].copy_from_slice(&PAD[..32 - n]);
    let perms = (p.p as u32).to_le_bytes();
    let mark: &[u8] = if p.r >= 4 && !p.metadata { &[0xFF; 4] } else { &[] };
    let mut h = md5(&[&pw, &p.o[..p.o.len().min(32)], &perms, p.id, mark]);
    if p.r >= 3 {
        for _ in 0..50 {
            h = md5(&[&h[..p.n]]);
        }
    }
    h[..p.n].to_vec()
}

fn old_check(p: &Params, key: &[u8]) -> bool {
    if p.r == 2 {
        let mut v = PAD;
        rc4(key, &mut v);
        return p.u.get(..32) == Some(&v[..]);
    }
    let mut v = md5(&[&PAD, p.id]);
    for i in 0..20u8 {
        let k: Vec<u8> = key.iter().map(|b| b ^ i).collect();
        rc4(&k, &mut v);
    }
    p.u.get(..16) == Some(&v[..])
}

/// Revisions 2 to 4: the user password, from the owner's.
fn user_from_owner(p: &Params, password: &[u8]) -> Vec<u8> {
    let mut pw = [0u8; 32];
    let n = password.len().min(32);
    pw[..n].copy_from_slice(&password[..n]);
    pw[n..].copy_from_slice(&PAD[..32 - n]);
    let mut h = md5(&[&pw]);
    if p.r >= 3 {
        for _ in 0..50 {
            h = md5(&[&h]);
        }
    }
    let mut v = p.o[..p.o.len().min(32)].to_vec();
    if p.r == 2 {
        rc4(&h[..p.n], &mut v);
    } else {
        for i in (0..20u8).rev() {
            let k: Vec<u8> = h[..p.n].iter().map(|b| b ^ i).collect();
            rc4(&k, &mut v);
        }
    }
    v
}

/// Revisions 5 and 6: the hash of a password and salt.
fn new_hash(r: i64, password: &[u8], salt: &[u8], user: &[u8], fuel: &Fuel) -> Result<[u8; 32]> {
    use sha2::{Digest, Sha256, Sha384, Sha512};
    let mut first = Sha256::new();
    first.update(password);
    first.update(salt);
    first.update(user);
    let mut k: Vec<u8> = first.finalize().to_vec();
    if r >= 6 {
        let mut round = 0u32;
        loop {
            fuel.burn(5000)?;
            let mut e: Vec<u8> = Vec::new();
            for _ in 0..64 {
                e.extend_from_slice(password);
                e.extend_from_slice(&k);
                e.extend_from_slice(user);
            }
            // AES-128-CBC, encrypting; its length is a multiple of 64.
            let aes = Aes::new(&k[..16]).ok_or(Error::Encryption)?;
            let mut iv = [0u8; 16];
            iv.copy_from_slice(&k[16..32]);
            for c in e.chunks_exact_mut(16) {
                let mut b = [0u8; 16];
                for i in 0..16 {
                    b[i] = c[i] ^ iv[i];
                }
                aes.encrypt(&mut b);
                c.copy_from_slice(&b);
                iv = b;
            }
            let rem = e[..16].iter().map(|&b| b as u32).sum::<u32>() % 3;
            k = match rem {
                0 => Sha256::digest(&e).to_vec(),
                1 => Sha384::digest(&e).to_vec(),
                _ => Sha512::digest(&e).to_vec(),
            };
            round += 1;
            if round >= 64 && e.last().copied().unwrap_or(0) as u32 <= round - 32 {
                break;
            }
        }
    }
    let mut out = [0u8; 32];
    out.copy_from_slice(&k[..32]);
    Ok(out)
}

/// Revisions 5 and 6: the file's key, if `password` is right.
fn new_key(p: &Params, enc: &Dict, password: &[u8], fuel: &Fuel) -> Result<Option<Vec<u8>>> {
    let password = &password[..password.len().min(127)];
    let (Some(u), Some(o)) = (p.u.get(..48), p.o.get(..48)) else { return Err(Error::Encryption) };
    let (Some(ue), Some(oe)) = (enc.get(b"UE").string(), enc.get(b"OE").string()) else { return Err(Error::Encryption) };
    let (salt, wrapped, user): (&[u8], &[u8], &[u8]) = if new_hash(p.r, password, &u[32..40], &[], fuel)? == u[..32] {
        (&u[40..48], ue, &[])
    } else if new_hash(p.r, password, &o[32..40], u, fuel)? == o[..32] {
        (&o[40..48], oe, u)
    } else {
        return Ok(None);
    };
    let k = new_hash(p.r, password, salt, user, fuel)?;
    let mut key = wrapped.get(..32).ok_or(Error::Encryption)?.to_vec();
    cbc_decrypt(&Aes::new(&k).ok_or(Error::Encryption)?, [0; 16], &mut key, fuel)?;
    Ok(Some(key))
}

impl Crypt {
    /// `enc`: the Encrypt dictionary, its values resolved. `id`: the first
    /// part of the file's ID.
    pub fn open(enc: &Dict, id: &[u8], password: &[u8], fuel: &Fuel) -> Result<Crypt> {
        if !enc.get(b"Filter").is_name(b"Standard") {
            return Err(Error::Encryption);
        }
        let v = enc.get(b"V").int().unwrap_or(0);
        let r = enc.get(b"R").int().unwrap_or(0);
        let metadata = !matches!(enc.get(b"EncryptMetadata"), Obj::Bool(false));
        let mut n = (enc.get(b"Length").int().unwrap_or(40) / 8).clamp(5, 16) as usize;
        let (strings, streams) = match v {
            1 => {
                n = 5;
                (Method::Rc4, Method::Rc4)
            }
            2 | 3 => (Method::Rc4, Method::Rc4),
            4 | 5 => {
                let method = |which: &[u8]| -> Result<Method> {
                    let name = enc.get(which).name().unwrap_or(b"Identity");
                    if name == b"Identity" {
                        return Ok(Method::None);
                    }
                    let filter = enc.get(b"CF").dict().and_then(|cf| cf.get(name).dict().cloned()).ok_or(Error::Encryption)?;
                    match filter.get(b"CFM").name() {
                        Some(b"V2") => Ok(Method::Rc4),
                        Some(b"AESV2") => Ok(Method::Aes128),
                        Some(b"AESV3") => Ok(Method::Aes256),
                        Some(b"None") => Ok(Method::None),
                        _ => Err(Error::Encryption),
                    }
                };
                n = if v == 5 { 32 } else { 16 };
                (method(b"StrF")?, method(b"StmF")?)
            }
            _ => return Err(Error::Encryption),
        };
        let o = enc.get(b"O").string().ok_or(Error::Encryption)?;
        let u = enc.get(b"U").string().ok_or(Error::Encryption)?;
        let p = Params { r, n, o, u, p: enc.get(b"P").int().unwrap_or(0), id, metadata };
        let key = match r {
            2..=4 => {
                let n = if r == 2 { 5 } else { n.min(16) };
                let p = Params { n, ..p };
                let key = old_key(&p, password);
                if old_check(&p, &key) {
                    key
                } else {
                    let user = user_from_owner(&p, password);
                    let key = old_key(&p, &user);
                    if !old_check(&p, &key) {
                        return Err(Error::Password);
                    }
                    key
                }
            }
            5 | 6 => new_key(&p, enc, password, fuel)?.ok_or(Error::Password)?,
            _ => return Err(Error::Encryption),
        };
        Ok(Crypt { key, strings, streams, encrypt_metadata: metadata })
    }

    fn object_key(&self, m: Method, num: u32, gen_: u16) -> Vec<u8> {
        if m == Method::Aes256 {
            return self.key.clone();
        }
        let n = num.to_le_bytes();
        let g = gen_.to_le_bytes();
        let salt: &[u8] = if m == Method::Aes128 { b"sAlT" } else { b"" };
        let h = md5(&[&self.key, &n[..3], &g, salt]);
        h[..(self.key.len() + 5).min(16)].to_vec()
    }

    fn open_data(&self, m: Method, num: u32, gen_: u16, data: &[u8], fuel: &Fuel) -> Result<Vec<u8>> {
        let key = self.object_key(m, num, gen_);
        match m {
            Method::Aes128 | Method::Aes256 => aes_open(&key, data, fuel),
            _ => {
                fuel.burn(data.len() / 4)?;
                let mut v = Vec::new();
                v.add_all(data)?;
                if m == Method::Rc4 {
                    rc4(&key, &mut v);
                }
                Ok(v)
            }
        }
    }

    /// Are streams encrypted at all?
    pub fn has_streams(&self) -> bool {
        self.streams != Method::None
    }

    pub fn stream(&self, num: u32, gen_: u16, data: &[u8], fuel: &Fuel) -> Result<Vec<u8>> {
        self.open_data(self.streams, num, gen_, data, fuel)
    }

    /// `o` with its strings decrypted.
    pub fn object(&self, o: Obj, num: u32, gen_: u16, fuel: &Fuel) -> Result<Obj> {
        use alloc::sync::Arc;
        if self.strings == Method::None {
            return Ok(o);
        }
        Ok(match o {
            Obj::Str(s) => Obj::Str(Arc::from(self.open_data(self.strings, num, gen_, &s, fuel)?)),
            Obj::Array(a) => {
                let mut v = Vec::new();
                for x in a.iter() {
                    v.add(self.object(x.clone(), num, gen_, fuel)?)?;
                }
                Obj::Array(Arc::new(v))
            }
            Obj::Dict(d) => Obj::Dict(Arc::new(self.dict(&d, num, gen_, fuel)?)),
            Obj::Stream(s) => {
                let mut t = (*s).clone();
                t.dict = Arc::new(self.dict(&s.dict, num, gen_, fuel)?);
                Obj::Stream(Arc::new(t))
            }
            o => o,
        })
    }

    fn dict(&self, d: &Dict, num: u32, gen_: u16, fuel: &Fuel) -> Result<Dict> {
        let mut v = Vec::new();
        for (k, x) in d.iter() {
            v.add((alloc::sync::Arc::from(k), self.object(x.clone(), num, gen_, fuel)?))?;
        }
        Ok(Dict::new(v))
    }
}
