//! Reading DER, strictly: a length must be the shortest encoding and must fit.

/// One element: its tag, its contents, and the whole encoding.
#[derive(Clone, Copy, Debug)]
pub struct Tlv<'a> {
    pub tag: u8,
    pub body: &'a [u8],
    pub whole: &'a [u8],
}

pub const BOOL: u8 = 0x01;
pub const INT: u8 = 0x02;
pub const BITS: u8 = 0x03;
pub const OCTETS: u8 = 0x04;
pub const OID: u8 = 0x06;
pub const ENUM: u8 = 0x0A;
pub const UTC_TIME: u8 = 0x17;
pub const GENERAL_TIME: u8 = 0x18;
pub const SEQ: u8 = 0x30;

/// Reads elements one after another.
#[derive(Clone, Copy)]
pub struct Reader<'a>(&'a [u8]);

impl<'a> Reader<'a> {
    pub fn new(d: &'a [u8]) -> Self {
        Reader(d)
    }
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
    pub fn peek(&self) -> Option<u8> {
        self.0.first().copied()
    }
    /// The next element. None when there is none, or it isn't DER.
    pub fn next(&mut self) -> Option<Tlv<'a>> {
        let d = self.0;
        let (&tag, &first) = (d.first()?, d.get(1)?);
        if tag & 0x1F == 0x1F {
            return None;
        }
        let (len, head) = if first < 0x80 {
            (first as usize, 2)
        } else {
            let n = (first & 0x7F) as usize;
            if n == 0 || n > 4 {
                return None;
            }
            let bytes = d.get(2..2 + n)?;
            let len = bytes.iter().fold(0usize, |a, &b| a << 8 | b as usize);
            if len < 0x80 || bytes[0] == 0 {
                return None;
            }
            (len, 2 + n)
        };
        let end = head.checked_add(len)?;
        let whole = d.get(..end)?;
        self.0 = &d[end..];
        Some(Tlv { tag, body: &whole[head..], whole })
    }
    /// The next element, which must have this tag.
    pub fn take(&mut self, tag: u8) -> Option<Tlv<'a>> {
        self.next().filter(|t| t.tag == tag)
    }
    /// The next element if it has this tag: Some(None) when it doesn't (and
    /// stays), None when it does and isn't DER.
    pub fn optional(&mut self, tag: u8) -> Option<Option<Tlv<'a>>> {
        if self.peek() == Some(tag) { self.next().map(Some) } else { Some(None) }
    }
    /// Nothing may be left.
    pub fn end(&self) -> Option<()> {
        self.0.is_empty().then_some(())
    }
}

impl<'a> Tlv<'a> {
    pub fn inside(&self) -> Reader<'a> {
        Reader(self.body)
    }
}

/// The one element `d` consists of, which must have this tag.
pub fn only(d: &[u8], tag: u8) -> Option<Tlv<'_>> {
    let mut r = Reader::new(d);
    let t = r.take(tag)?;
    r.end()?;
    Some(t)
}

/// A BIT STRING's bytes, for keys and signatures (no unused bits).
pub fn bit_bytes<'a>(t: &Tlv<'a>) -> Option<&'a [u8]> {
    match t.body.split_first()? {
        (0, rest) => Some(rest),
        _ => None,
    }
}

/// A BOOLEAN: 00 or FF.
pub fn boolean(body: &[u8]) -> Option<bool> {
    match body {
        [0] => Some(false),
        [0xFF] => Some(true),
        _ => None,
    }
}

/// UTCTime or GeneralizedTime as certificates write them (RFC 5280: seconds,
/// "Z", no fractions), in Unix seconds.
pub fn time(t: &Tlv<'_>) -> Option<u64> {
    let digits = match t.tag {
        UTC_TIME if t.body.len() == 13 => &t.body[..12],
        GENERAL_TIME if t.body.len() == 15 => &t.body[..14],
        _ => return None,
    };
    if t.body.last() != Some(&b'Z') || !digits.iter().all(u8::is_ascii_digit) {
        return None;
    }
    let n = |r: core::ops::Range<usize>| digits[r].iter().fold(0i64, |a, &c| a * 10 + (c - b'0') as i64);
    let (year, at) = if t.tag == UTC_TIME {
        let y = n(0..2);
        (if y < 50 { 2000 + y } else { 1900 + y }, 2)
    } else {
        (n(0..4), 4)
    };
    let f = |i: usize| n(at + 2 * i..at + 2 * i + 2);
    let (mo, d, h, mi, s) = (f(0), f(1), f(2), f(3), f(4));
    let leap = year % 4 == 0 && (year % 100 != 0 || year % 400 == 0);
    let days_in = match mo {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 if leap => 29,
        2 => 28,
        _ => return None,
    };
    if d < 1 || d > days_in || h > 23 || mi > 59 || s > 59 {
        return None;
    }
    // Days since 1970-01-01 (Howard Hinnant's days_from_civil).
    let y = if mo <= 2 { year - 1 } else { year };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let doy = (153 * (if mo > 2 { mo - 3 } else { mo + 9 }) + 2) / 5 + d - 1;
    let days = era * 146097 + yoe * 365 + yoe / 4 - yoe / 100 + doy - 719468;
    u64::try_from(days * 86400 + h * 3600 + mi * 60 + s).ok()
}

/// Writing: an element with this tag around `body`.
pub fn wrap(tag: u8, body: &[u8]) -> alloc::vec::Vec<u8> {
    let mut out = alloc::vec![tag];
    let n = body.len();
    if n < 0x80 {
        out.push(n as u8);
    } else {
        let bytes = n.to_be_bytes();
        let skip = bytes.iter().take_while(|&&b| b == 0).count();
        out.push(0x80 | (bytes.len() - skip) as u8);
        out.extend_from_slice(&bytes[skip..]);
    }
    out.extend_from_slice(body);
    out
}
