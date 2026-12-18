//! Reading DER (the certificates, PKCS #7 messages and Authenticode
//! structures crypt32 and wintrust take apart), and laying out the flat
//! structures crypt32 hands back: one buffer holding a structure and what its
//! pointers point at.

/// One DER element: its tag, its contents, and the whole encoding.
#[derive(Clone, Copy)]
pub struct Tlv<'a> {
    pub tag: u8,
    pub body: &'a [u8],
    pub whole: &'a [u8],
}

pub const SEQ: u8 = 0x30;
pub const SET: u8 = 0x31;
pub const INT: u8 = 0x02;
pub const OID: u8 = 0x06;
pub const OCTETS: u8 = 0x04;
pub const BITS: u8 = 0x03;
pub const BOOL: u8 = 0x01;

/// The element at the start of `d` and what follows it.
pub fn read(d: &[u8]) -> Option<(Tlv<'_>, &[u8])> {
    let (&tag, rest) = d.split_first()?;
    if tag & 0x1F == 0x1F {
        return None;
    }
    let (&first, rest) = rest.split_first()?;
    let (len, rest) = if first < 0x80 {
        (first as usize, rest)
    } else {
        let n = (first & 0x7F) as usize;
        if n == 0 || n > 4 || rest.len() < n {
            return None;
        }
        let len = rest[..n].iter().fold(0usize, |a, &b| a << 8 | b as usize);
        (len, &rest[n..])
    };
    if rest.len() < len {
        return None;
    }
    let head = d.len() - rest.len();
    Some((Tlv { tag, body: &rest[..len], whole: &d[..head + len] }, &rest[len..]))
}

/// Walks the elements inside a SEQUENCE or SET.
pub struct Iter<'a>(pub &'a [u8]);

impl<'a> Iterator for Iter<'a> {
    type Item = Tlv<'a>;
    fn next(&mut self) -> Option<Tlv<'a>> {
        let (t, rest) = read(self.0)?;
        self.0 = rest;
        Some(t)
    }
}

impl<'a> Tlv<'a> {
    pub fn items(&self) -> Iter<'a> {
        Iter(self.body)
    }
    /// The element itself when its tag is `tag`.
    pub fn expect(self, tag: u8) -> Option<Self> {
        (self.tag == tag).then_some(self)
    }
}

/// A dotted OID ("1.2.840.113549.1.7.2") from its DER contents.
pub fn oid_string(body: &[u8]) -> String {
    let mut parts: Vec<u64> = Vec::new();
    let mut v = 0u64;
    for (i, &b) in body.iter().enumerate() {
        v = v << 7 | (b & 0x7F) as u64;
        if b & 0x80 == 0 {
            if parts.is_empty() {
                let (a, b) = if v < 40 { (0, v) } else if v < 80 { (1, v - 40) } else { (2, v - 80) };
                parts.push(a);
                parts.push(b);
            } else {
                parts.push(v);
            }
            v = 0;
        }
        let _ = i;
    }
    parts.iter().map(|p| p.to_string()).collect::<Vec<_>>().join(".")
}

/// The DER contents of a dotted OID.
pub fn oid_bytes(s: &str) -> Option<Vec<u8>> {
    let parts: Vec<u64> = s.split('.').map(|p| p.parse().ok()).collect::<Option<_>>()?;
    if parts.len() < 2 {
        return None;
    }
    let mut out = Vec::new();
    let mut put = |mut v: u64| {
        let mut tmp = vec![(v & 0x7F) as u8];
        v >>= 7;
        while v > 0 {
            tmp.push((v & 0x7F) as u8 | 0x80);
            v >>= 7;
        }
        out.extend(tmp.iter().rev());
    };
    put(parts[0] * 40 + parts[1]);
    for &p in &parts[2..] {
        put(p);
    }
    Some(out)
}

/// A certificate time (UTCTime or GeneralizedTime) as a FILETIME.
pub fn filetime(t: &Tlv<'_>) -> Option<u64> {
    let s = std::str::from_utf8(t.body).ok()?;
    let (year, rest) = match t.tag {
        0x17 => {
            let y: i64 = s.get(..2)?.parse().ok()?;
            (if y < 50 { 2000 + y } else { 1900 + y }, s.get(2..)?)
        }
        0x18 => (s.get(..4)?.parse().ok()?, s.get(4..)?),
        _ => return None,
    };
    let n = |i: usize| -> Option<i64> { rest.get(i..i + 2)?.parse().ok() };
    let (mo, d, h, mi) = (n(0)?, n(2)?, n(4)?, n(6)?);
    let sec = n(8).unwrap_or(0);
    // Days since 1970-01-01 (Howard Hinnant's days_from_civil).
    let y = if mo <= 2 { year - 1 } else { year };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let doy = (153 * (if mo > 2 { mo - 3 } else { mo + 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146097 + doe - 719468;
    let unix = days * 86400 + h * 3600 + mi * 60 + sec;
    Some(((unix + 11_644_473_600) * 10_000_000) as u64)
}

/// A name attribute's text (PrintableString, UTF8String, IA5String,
/// TeletexString, BMPString).
pub fn text(t: &Tlv<'_>) -> Option<String> {
    match t.tag {
        0x0C | 0x13 | 0x16 | 0x1A => Some(String::from_utf8_lossy(t.body).into_owned()),
        0x14 => Some(t.body.iter().map(|&b| b as char).collect()),
        0x1E => Some(String::from_utf16_lossy(&t.body.chunks(2).map(|c| u16::from_be_bytes([c[0], *c.get(1).unwrap_or(&0)])).collect::<Vec<_>>())),
        _ => None,
    }
}

/// A Name's attributes in order: (OID contents, value element).
pub fn name_attrs<'a>(name: &Tlv<'a>) -> Vec<(&'a [u8], Tlv<'a>)> {
    let mut out = Vec::new();
    for rdn in name.items() {
        for atv in rdn.items() {
            let mut it = atv.items();
            if let (Some(oid), Some(v)) = (it.next(), it.next()) {
                out.push((oid.body, v));
            }
        }
    }
    out
}

/// A flat crypt32 structure: bytes plus the places that hold pointers into
/// the same buffer, filled in once its address is known.
#[derive(Default)]
pub struct Flat {
    pub buf: Vec<u8>,
    fixups: Vec<(usize, usize)>,
}

impl Flat {
    pub fn new(size: usize) -> Self {
        Flat { buf: vec![0; size], fixups: Vec::new() }
    }
    pub fn len(&self) -> usize {
        self.buf.len()
    }
    fn align(&mut self) {
        while self.buf.len() % 8 != 0 {
            self.buf.push(0);
        }
    }
    /// Room for `size` zero bytes at the end; its offset.
    pub fn reserve(&mut self, size: usize) -> usize {
        self.align();
        let at = self.buf.len();
        self.buf.resize(at + size, 0);
        at
    }
    /// `data` at the end; its offset.
    pub fn bytes(&mut self, data: &[u8]) -> usize {
        self.align();
        let at = self.buf.len();
        self.buf.extend_from_slice(data);
        at
    }
    pub fn u32(&mut self, at: usize, v: u32) {
        self.buf[at..at + 4].copy_from_slice(&v.to_le_bytes());
    }
    pub fn u64(&mut self, at: usize, v: u64) {
        self.buf[at..at + 8].copy_from_slice(&v.to_le_bytes());
    }
    /// The pointer at `at` points at offset `target`.
    pub fn ptr(&mut self, at: usize, target: usize) {
        self.fixups.push((at, target));
    }
    /// A blob ({cbData, pbData}) at `at` holding `data`.
    pub fn blob(&mut self, at: usize, data: &[u8]) {
        self.u32(at, data.len() as u32);
        if !data.is_empty() {
            let d = self.bytes(data);
            self.ptr(at + 8, d);
        }
    }
    /// A NUL-terminated ANSI string; its offset.
    pub fn cstr(&mut self, s: &str) -> usize {
        let at = self.bytes(s.as_bytes());
        self.buf.push(0);
        at
    }
    /// A CRYPT_ALGORITHM_IDENTIFIER at `at` from an AlgorithmIdentifier.
    pub fn algorithm(&mut self, at: usize, alg: &Tlv<'_>) {
        let mut it = alg.items();
        if let Some(oid) = it.next() {
            let s = self.cstr(&oid_string(oid.body));
            self.ptr(at, s);
        }
        if let Some(p) = it.next() {
            self.blob(at + 8, p.whole);
        }
    }
    /// Copies the structure to `base` (`len()` bytes) with its pointers set.
    ///
    /// # Safety
    /// `base` must have room for `len()` bytes.
    pub unsafe fn write_to(&self, base: *mut u8) {
        unsafe { std::ptr::copy_nonoverlapping(self.buf.as_ptr(), base, self.buf.len()) };
        for &(at, target) in &self.fixups {
            unsafe { (base.add(at) as *mut u64).write_unaligned(base as u64 + target as u64) };
        }
    }
    /// An owned copy whose pointers point into itself (8-byte aligned).
    pub fn boxed(&self) -> Box<[u64]> {
        let mut b = vec![0u64; self.buf.len().div_ceil(8)].into_boxed_slice();
        unsafe { self.write_to(b.as_mut_ptr() as *mut u8) };
        b
    }
}

/// An INTEGER's contents as crypt32 keeps them: least significant byte first.
pub fn le_integer(body: &[u8]) -> Vec<u8> {
    body.iter().rev().copied().collect()
}
