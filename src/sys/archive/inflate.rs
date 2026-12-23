//! Inflate (RFC 1951), streaming: the input is read a piece at a time
//! through a closure and the output handed over a piece at a time, with
//! only the 32 KB window kept. The input is untrusted: every code, length
//! and distance is checked, and damage is an error, never a panic.

use alloc::vec;
use alloc::vec::Vec;

/// How far back a match may reach.
const WINDOW: usize = 32 * 1024;
/// Output kept before it's handed over (its last WINDOW bytes stay).
const OUT: usize = 96 * 1024;
/// Codes this long or shorter are found with one look-up.
const FAST: u32 = 10;
const MAX_BITS: usize = 15;

/// Why a stream couldn't be inflated.
pub enum Stop<E> {
    /// The data isn't a deflate stream, or is damaged or cut short.
    Damaged,
    /// It makes more output than it may.
    TooLong,
    /// Reading the input or handing over the output failed.
    Io(E),
}

const LEN_BASE: [u16; 29] = [
    3, 4, 5, 6, 7, 8, 9, 10, 11, 13, 15, 17, 19, 23, 27, 31, 35, 43, 51, 59, 67, 83, 99, 115, 131, 163, 195, 227, 258,
];
const LEN_EXTRA: [u8; 29] = [0, 0, 0, 0, 0, 0, 0, 0, 1, 1, 1, 1, 2, 2, 2, 2, 3, 3, 3, 3, 4, 4, 4, 4, 5, 5, 5, 5, 0];
const DIST_BASE: [u16; 30] = [
    1, 2, 3, 4, 5, 7, 9, 13, 17, 25, 33, 49, 65, 97, 129, 193, 257, 385, 513, 769, 1025, 1537, 2049, 3073, 4097, 6145,
    8193, 12289, 16385, 24577,
];
const DIST_EXTRA: [u8; 30] =
    [0, 0, 0, 0, 1, 1, 2, 2, 3, 3, 4, 4, 5, 5, 6, 6, 7, 7, 8, 8, 9, 9, 10, 10, 11, 11, 12, 12, 13, 13];
/// The order code lengths' own lengths come in.
const CLEN_ORDER: [usize; 19] = [16, 17, 18, 0, 8, 7, 9, 6, 10, 5, 11, 4, 12, 3, 13, 2, 14, 1, 15];

/// A canonical Huffman code to decode.
struct Code {
    /// By the next FAST bits: symbol << 4 | length; 0: a longer code (or
    /// none).
    fast: Vec<u16>,
    /// How many codes have each length, and the symbols in code order.
    count: [u16; MAX_BITS + 1],
    symbols: Vec<u16>,
}

impl Code {
    fn new() -> Code {
        Code { fast: vec![0; 1 << FAST], count: [0; MAX_BITS + 1], symbols: Vec::with_capacity(288) }
    }

    /// The code with these lengths (0: symbol not used). False if they
    /// don't make one: more codes than there's room for, or fewer, which
    /// only a code of at most one symbol may have (RFC 1951, 3.2.7).
    fn set(&mut self, lengths: &[u8]) -> bool {
        self.count = [0; MAX_BITS + 1];
        for &l in lengths {
            self.count[l as usize & MAX_BITS] += 1;
        }
        let used = lengths.len() - self.count[0] as usize;
        self.count[0] = 0;
        let mut left = 1i32;
        for l in 1..=MAX_BITS {
            left = (left << 1) - self.count[l] as i32;
            if left < 0 {
                return false;
            }
        }
        if left > 0 && !(used == 0 || (used == 1 && self.count[1] == 1)) {
            return false;
        }
        // Symbols in code order, and each one's code as it goes.
        let mut at = [0u16; MAX_BITS + 2];
        let mut code = [0u32; MAX_BITS + 2];
        for l in 1..=MAX_BITS {
            at[l + 1] = at[l] + self.count[l];
            code[l + 1] = (code[l] + self.count[l] as u32) << 1;
        }
        self.symbols.clear();
        self.symbols.resize(used, 0);
        self.fast.fill(0);
        for (sym, &l) in lengths.iter().enumerate() {
            let l = l as usize;
            if l == 0 {
                continue;
            }
            self.symbols[at[l] as usize] = sym as u16;
            at[l] += 1;
            let c = code[l];
            code[l] += 1;
            if l as u32 <= FAST {
                // Codes come most significant bit first; the reader's next
                // bit is the lowest.
                let mut k = (c.reverse_bits() >> (32 - l as u32)) as usize;
                while k < self.fast.len() {
                    self.fast[k] = (sym as u16) << 4 | l as u16;
                    k += 1 << l;
                }
            }
        }
        true
    }
}

/// The input, bit by bit.
struct Bits<'a, E> {
    read: &'a mut dyn FnMut(&mut [u8]) -> Result<usize, E>,
    buf: Vec<u8>,
    at: usize,
    end: usize,
    hold: u64,
    have: u32,
}

impl<E> Bits<'_, E> {
    /// The next byte into `hold`; false at the end of the input.
    fn byte(&mut self) -> Result<bool, Stop<E>> {
        if self.at == self.end {
            self.end = (self.read)(&mut self.buf).map_err(Stop::Io)?.min(self.buf.len());
            self.at = 0;
            if self.end == 0 {
                return Ok(false);
            }
        }
        self.hold |= (self.buf[self.at] as u64) << self.have;
        self.at += 1;
        self.have += 8;
        Ok(true)
    }

    /// At least `n` bits held (n <= 32), or the input is cut short.
    fn need(&mut self, n: u32) -> Result<(), Stop<E>> {
        while self.have < n {
            if !self.byte()? {
                return Err(Stop::Damaged);
            }
        }
        Ok(())
    }

    fn drop_bits(&mut self, n: u32) {
        self.hold >>= n;
        self.have -= n;
    }

    fn take(&mut self, n: u32) -> Result<u32, Stop<E>> {
        self.need(n)?;
        let v = (self.hold & ((1u64 << n) - 1)) as u32;
        self.drop_bits(n);
        Ok(v)
    }

    fn symbol(&mut self, code: &Code) -> Result<usize, Stop<E>> {
        // Enough for any code, if there's that much left.
        while self.have < MAX_BITS as u32 && self.byte()? {}
        let f = code.fast[self.hold as usize & ((1 << FAST) - 1)];
        if f != 0 {
            let l = (f & 15) as u32;
            if l > self.have {
                return Err(Stop::Damaged);
            }
            self.drop_bits(l);
            return Ok((f >> 4) as usize);
        }
        // A longer one: length by length.
        let (mut c, mut first, mut index) = (0u32, 0u32, 0u32);
        for l in 1..=MAX_BITS {
            if l as u32 > self.have {
                break;
            }
            c |= (self.hold >> (l - 1)) as u32 & 1;
            let n = code.count[l] as u32;
            if c >= first && c - first < n {
                self.drop_bits(l as u32);
                return Ok(code.symbols[(index + c - first) as usize] as usize);
            }
            index += n;
            first = (first + n) << 1;
            c <<= 1;
        }
        Err(Stop::Damaged)
    }
}

/// The output: the window, and what's not handed over yet.
struct Out<'a, E> {
    write: &'a mut dyn FnMut(&[u8]) -> Result<(), E>,
    buf: Vec<u8>,
    /// Bytes in `buf`, and how many of them were handed over.
    len: usize,
    sent: usize,
    /// How much more there may be.
    room: u64,
}

impl<E> Out<'_, E> {
    fn send(&mut self) -> Result<(), Stop<E>> {
        if self.sent < self.len {
            (self.write)(&self.buf[self.sent..self.len]).map_err(Stop::Io)?;
            self.sent = self.len;
        }
        Ok(())
    }

    /// Room in `buf` for `n` more (n <= 258), handing over what's there if
    /// needed; and count them against `room`.
    fn reserve(&mut self, n: usize) -> Result<(), Stop<E>> {
        if self.room < n as u64 {
            return Err(Stop::TooLong);
        }
        self.room -= n as u64;
        if self.len + n > self.buf.len() {
            self.send()?;
            self.buf.copy_within(self.len - WINDOW..self.len, 0);
            self.len = WINDOW;
            self.sent = WINDOW;
        }
        Ok(())
    }

    fn literal(&mut self, b: u8) -> Result<(), Stop<E>> {
        self.reserve(1)?;
        self.buf[self.len] = b;
        self.len += 1;
        Ok(())
    }

    fn copy(&mut self, dist: usize, n: usize) -> Result<(), Stop<E>> {
        self.reserve(n)?;
        // `buf` starts at the stream's start or holds at least WINDOW bytes
        // before `len`, so further back than `len` is before the start.
        if dist > self.len {
            return Err(Stop::Damaged);
        }
        let from = self.len - dist;
        if dist >= n {
            self.buf.copy_within(from..from + n, self.len);
        } else {
            for k in 0..n {
                self.buf[self.len + k] = self.buf[from + k];
            }
        }
        self.len += n;
        Ok(())
    }
}

/// Inflate the stream `read` gives (0 at its end), handing the output to
/// `write` in order: at most `limit` bytes of it.
pub fn inflate<E>(
    read: &mut dyn FnMut(&mut [u8]) -> Result<usize, E>,
    write: &mut dyn FnMut(&[u8]) -> Result<(), E>,
    limit: u64,
) -> Result<(), Stop<E>> {
    let mut b = Bits { read, buf: vec![0; 64 * 1024], at: 0, end: 0, hold: 0, have: 0 };
    let mut out = Out { write, buf: vec![0; OUT], len: 0, sent: 0, room: limit };
    let (mut lits, mut dists) = (Code::new(), Code::new());
    loop {
        let last = b.take(1)? == 1;
        match b.take(2)? {
            0 => stored(&mut b, &mut out)?,
            1 => {
                let mut l = [8u8; 288];
                l[144..256].fill(9);
                l[256..280].fill(7);
                // 30 and 31 are never used, but have codes.
                if !lits.set(&l) || !dists.set(&[5; 32]) {
                    return Err(Stop::Damaged);
                }
                block(&mut b, &mut out, &lits, &dists)?;
            }
            2 => {
                dynamic(&mut b, &mut lits, &mut dists)?;
                block(&mut b, &mut out, &lits, &dists)?;
            }
            _ => return Err(Stop::Damaged),
        }
        if last {
            return out.send();
        }
    }
}

fn stored<E>(b: &mut Bits<E>, out: &mut Out<E>) -> Result<(), Stop<E>> {
    b.drop_bits(b.have % 8);
    let n = b.take(16)?;
    if b.take(16)? != !n & 0xFFFF {
        return Err(Stop::Damaged);
    }
    for _ in 0..n {
        let v = b.take(8)? as u8;
        out.literal(v)?;
    }
    Ok(())
}

/// A dynamic block's two codes.
fn dynamic<E>(b: &mut Bits<E>, lits: &mut Code, dists: &mut Code) -> Result<(), Stop<E>> {
    let nlit = b.take(5)? as usize + 257;
    let ndist = b.take(5)? as usize + 1;
    let nclen = b.take(4)? as usize + 4;
    if nlit > 286 || ndist > 30 {
        return Err(Stop::Damaged);
    }
    let mut clen = [0u8; 19];
    for &k in &CLEN_ORDER[..nclen] {
        clen[k] = b.take(3)? as u8;
    }
    // Borrow `lits` for the lengths' own code.
    if !lits.set(&clen) {
        return Err(Stop::Damaged);
    }
    let mut lengths = [0u8; 286 + 30];
    let total = nlit + ndist;
    let mut i = 0;
    while i < total {
        let (value, n) = match b.symbol(lits)? {
            s @ 0..=15 => (s as u8, 1),
            16 if i > 0 => (lengths[i - 1], 3 + b.take(2)? as usize),
            17 => (0, 3 + b.take(3)? as usize),
            18 => (0, 11 + b.take(7)? as usize),
            _ => return Err(Stop::Damaged),
        };
        if i + n > total {
            return Err(Stop::Damaged);
        }
        lengths[i..i + n].fill(value);
        i += n;
    }
    // Without an end-of-block code it would never end.
    if lengths[256] == 0 || !lits.set(&lengths[..nlit]) || !dists.set(&lengths[nlit..total]) {
        return Err(Stop::Damaged);
    }
    Ok(())
}

fn block<E>(b: &mut Bits<E>, out: &mut Out<E>, lits: &Code, dists: &Code) -> Result<(), Stop<E>> {
    loop {
        let s = b.symbol(lits)?;
        if s < 256 {
            out.literal(s as u8)?;
            continue;
        }
        if s == 256 {
            return Ok(());
        }
        let k = s - 257;
        if k >= LEN_BASE.len() {
            return Err(Stop::Damaged);
        }
        let n = LEN_BASE[k] as usize + b.take(LEN_EXTRA[k] as u32)? as usize;
        let d = b.symbol(dists)?;
        if d >= DIST_BASE.len() {
            return Err(Stop::Damaged);
        }
        let dist = DIST_BASE[d] as usize + b.take(DIST_EXTRA[d] as u32)? as usize;
        out.copy(dist, n)?;
    }
}
