//! MSZIP: a cabinet's blocks of deflate (RFC 1951), each up to 32 KB, which
//! may repeat what the block before it held.

use alloc::vec::Vec;

use super::huffman::{Code, Damaged};

const LEN_BASE: [u16; 29] = [3, 4, 5, 6, 7, 8, 9, 10, 11, 13, 15, 17, 19, 23, 27, 31, 35, 43, 51, 59, 67, 83, 99, 115, 131, 163, 195, 227, 258];
const LEN_EXTRA: [u8; 29] = [0, 0, 0, 0, 0, 0, 0, 0, 1, 1, 1, 1, 2, 2, 2, 2, 3, 3, 3, 3, 4, 4, 4, 4, 5, 5, 5, 5, 0];
const DIST_BASE: [u16; 30] = [
    1, 2, 3, 4, 5, 7, 9, 13, 17, 25, 33, 49, 65, 97, 129, 193, 257, 385, 513, 769, 1025, 1537, 2049, 3073, 4097, 6145, 8193, 12289, 16385, 24577,
];
/// The order code lengths' own lengths come in.
const ORDER: [usize; 19] = [16, 17, 18, 0, 8, 7, 9, 6, 10, 5, 11, 4, 12, 3, 13, 2, 14, 1, 15];

struct Bits<'a> {
    from: &'a [u8],
    at: usize,
    held: u64,
    count: u32,
}

impl Bits<'_> {
    /// At least 32 bits, zeros after the end (taking those is damage).
    fn fill(&mut self) {
        while self.count <= 48 {
            self.held |= (self.from.get(self.at).copied().unwrap_or(0) as u64) << self.count;
            self.at += 1;
            self.count += 8;
        }
    }
    fn drop(&mut self, n: u32) -> Result<(), Damaged> {
        self.held >>= n;
        self.count -= n;
        // What's held that isn't from past the end.
        if self.at.saturating_sub(self.from.len()) * 8 > self.count as usize { Err(Damaged) } else { Ok(()) }
    }
    fn take(&mut self, n: u32) -> Result<usize, Damaged> {
        self.fill();
        let v = self.held as usize & ((1 << n) - 1);
        self.drop(n)?;
        Ok(v)
    }
    fn symbol(&mut self, code: &Code) -> Result<usize, Damaged> {
        self.fill();
        let (s, n) = code.find((self.held as u16).reverse_bits())?;
        self.drop(n)?;
        Ok(s)
    }
}

/// Unpack one block onto the end of `out`, which holds what came before it
/// (32 KB of it matter). It must come to `size` bytes.
pub fn block(data: &[u8], out: &mut Vec<u8>, size: usize) -> Result<(), Damaged> {
    let data = data.strip_prefix(b"CK").ok_or(Damaged)?;
    let end = out.len() + size;
    let mut b = Bits { from: data, at: 0, held: 0, count: 0 };
    loop {
        let last = b.take(1)?;
        let (literals, distances) = match b.take(2)? {
            0 => {
                b.drop(b.count % 8)?;
                let (n, not) = (b.take(16)?, b.take(16)?);
                if n != !not & 0xFFFF || out.len() + n > end {
                    return Err(Damaged);
                }
                for _ in 0..n {
                    let v = b.take(8)? as u8;
                    out.push(v);
                }
                if last == 1 {
                    break;
                }
                continue;
            }
            1 => {
                let mut l = [8u8; 288];
                l[144..256].fill(9);
                l[256..280].fill(7);
                (Code::new(&l)?, Code::new(&[5; 30])?)
            }
            2 => {
                let (nl, nd, nc) = (b.take(5)? + 257, b.take(5)? + 1, b.take(4)? + 4);
                let mut l = [0u8; 19];
                for &i in &ORDER[..nc] {
                    l[i] = b.take(3)? as u8;
                }
                let code = Code::new(&l)?;
                let mut l = Vec::with_capacity(nl + nd);
                while l.len() < nl + nd {
                    let (v, n) = match b.symbol(&code)? {
                        16 => (*l.last().ok_or(Damaged)?, 3 + b.take(2)?),
                        17 => (0, 3 + b.take(3)?),
                        18 => (0, 11 + b.take(7)?),
                        s => (s as u8, 1),
                    };
                    l.resize(l.len() + n, v);
                }
                if l.len() != nl + nd || nl > 286 || nd > 30 {
                    return Err(Damaged);
                }
                (Code::new(&l[..nl])?, Code::new(&l[nl..])?)
            }
            _ => return Err(Damaged),
        };
        loop {
            match b.symbol(&literals)? {
                s @ 0..=255 if out.len() < end => out.push(s as u8),
                256 => break,
                s @ 257..=285 => {
                    let len = LEN_BASE[s - 257] as usize + b.take(LEN_EXTRA[s - 257] as u32)?;
                    let d = b.symbol(&distances)?;
                    let back = *DIST_BASE.get(d).ok_or(Damaged)? as usize + b.take((d as u32 / 2).saturating_sub(1))?;
                    if back > out.len() || out.len() + len > end {
                        return Err(Damaged);
                    }
                    for _ in 0..len {
                        out.push(out[out.len() - back]);
                    }
                }
                _ => return Err(Damaged),
            }
        }
        if last == 1 {
            break;
        }
    }
    if out.len() == end { Ok(()) } else { Err(Damaged) }
}
