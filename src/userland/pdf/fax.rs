//! CCITT fax pictures (ITU-T T.4 and T.6: Group 3, one- and
//! two-dimensional, and Group 4): scans, and old Ghostscript's glyphs.

use alloc::vec::Vec;

use super::limits::{Error, Fuel, Grow, Result};

/// The codes for runs of 0 to 63, then 64, 128 ... 1728; then those both
/// colours have, for 1792 to 2560. As text, a space between.
const WHITE: &str = "00110101 000111 0111 1000 1011 1100 1110 1111 10011 10100 00111 01000 001000 000011 110100 110101 101010 101011 0100111 0001100 \
    0001000 0010111 0000011 0000100 0101000 0101011 0010011 0100100 0011000 00000010 00000011 00011010 00011011 00010010 00010011 00010100 00010101 \
    00010110 00010111 00101000 00101001 00101010 00101011 00101100 00101101 00000100 00000101 00001010 00001011 01010010 01010011 01010100 01010101 \
    00100100 00100101 01011000 01011001 01011010 01011011 01001010 01001011 00110010 00110011 00110100 \
    11011 10010 010111 0110111 00110110 00110111 01100100 01100101 01101000 01100111 011001100 011001101 011010010 011010011 011010100 011010101 \
    011010110 011010111 011011000 011011001 011011010 011011011 010011000 010011001 010011010 011000 010011011";
const BLACK: &str = "0000110111 010 11 10 011 0011 0010 00011 000101 000100 0000100 0000101 0000111 00000100 00000111 000011000 0000010111 0000011000 \
    0000001000 00001100111 00001101000 00001101100 00000110111 00000101000 00000010111 00000011000 000011001010 000011001011 000011001100 000011001101 \
    000001101000 000001101001 000001101010 000001101011 000011010010 000011010011 000011010100 000011010101 000011010110 000011010111 000001101100 \
    000001101101 000011011010 000011011011 000001010100 000001010101 000001010110 000001010111 000001100100 000001100101 000001010010 000001010011 \
    000000100100 000000110111 000000111000 000000100111 000000101000 000001011000 000001011001 000000101011 000000101100 000001011010 000001100110 \
    000001100111 \
    0000001111 000011001000 000011001001 000001011011 000000110011 000000110100 000000110101 0000001101100 0000001101101 0000001001010 0000001001011 \
    0000001001100 0000001001101 0000001110010 0000001110011 0000001110100 0000001110101 0000001110110 0000001110111 0000001010010 0000001010011 \
    0000001010100 0000001010101 0000001011010 0000001011011 0000001100100 0000001100101";
const LONG: &str = "00000001000 00000001100 00000001101 000000010010 000000010011 000000010100 000000010101 000000010110 000000010111 000000011100 \
    000000011101 000000011110 000000011111";

/// Codes are at most this long.
const BITS: u32 = 13;

/// For the next 13 bits: the run, and the code's length (0: no such code).
struct Runs(Vec<(u16, u8)>);

impl Runs {
    fn new(codes: &str) -> Result<Runs> {
        let mut t = super::limits::filled(1 << BITS, (0u16, 0u8))?;
        let run = |i: usize| if i < 64 { i } else { (i - 63) * 64 };
        let all = codes.split_whitespace().enumerate().map(|(i, c)| (run(i), c));
        let long = LONG.split_whitespace().enumerate().map(|(i, c)| (1792 + i * 64, c));
        for (run, code) in all.chain(long) {
            let n = code.len() as u32;
            let first = usize::from_str_radix(code, 2).unwrap_or(0) << (BITS - n);
            for e in &mut t[first..first + (1 << (BITS - n))] {
                *e = (run as u16, n as u8);
            }
        }
        Ok(Runs(t))
    }
}

struct Bits<'a> {
    data: &'a [u8],
    /// In bits.
    pos: usize,
}

impl Bits<'_> {
    /// The next `n` (up to 24) bits; past the end, zeros.
    fn peek(&self, n: u32) -> u32 {
        let mut v = 0u32;
        for i in 0..4 {
            v = v << 8 | self.data.get(self.pos / 8 + i).copied().unwrap_or(0) as u32;
        }
        v << (self.pos % 8) >> (32 - n)
    }

    fn ended(&self) -> bool {
        self.pos >= self.data.len() * 8
    }
}

pub struct Params {
    /// Below 0 Group 4, 0 Group 3, above 0 Group 3 of both kinds.
    pub k: i64,
    pub columns: usize,
    /// 0: until the data ends.
    pub rows: usize,
    pub byte_align: bool,
    pub black_is_1: bool,
}

/// A whole run: long codes, then one below 64.
fn run(b: &mut Bits, t: &Runs) -> Option<usize> {
    let mut sum = 0usize;
    loop {
        let (n, len) = t.0[b.peek(BITS) as usize];
        if len == 0 || b.ended() {
            return None;
        }
        b.pos += len as usize;
        sum += n as usize;
        if n < 64 {
            return Some(sum);
        }
        if sum > 1 << 20 {
            return None;
        }
    }
}

pub fn decode(data: &[u8], p: &Params, max: usize, fuel: &Fuel) -> Result<Vec<u8>> {
    let w = p.columns;
    if w == 0 || w > 65535 {
        return Err(Error::Damaged);
    }
    let (white, black) = (Runs::new(WHITE)?, Runs::new(BLACK)?);
    let mut b = Bits { data, pos: 0 };
    let mut out = Vec::new();
    // Where the colour changes along the row above, and this one.
    let mut above: Vec<usize> = Vec::new();
    let mut row: Vec<usize> = Vec::new();
    let bytes = w.div_ceil(8);
    let mut count = 0;
    while (p.rows == 0 || count < p.rows) && !b.ended() {
        if out.len() + bytes > max {
            return Err(Error::Memory);
        }
        fuel.burn(4 + bytes / 4)?;
        // Ends of lines (with any zeros before them).
        let mut two = p.k < 0;
        let mut marks = 0;
        if p.k >= 0 {
            loop {
                let mut z = b.pos;
                while z < data.len() * 8 && data[z / 8] >> (7 - z % 8) & 1 == 0 {
                    z += 1;
                }
                if z - b.pos < 11 || z >= data.len() * 8 {
                    break;
                }
                fuel.burn((z - b.pos) / 32)?;
                b.pos = z + 1;
                marks += 1;
                if p.k > 0 {
                    // Which kind the next line is.
                    two = b.peek(1) == 0;
                    b.pos += 1;
                }
            }
            // Several together: the end.
            if marks > 1 && count > 0 || b.ended() {
                break;
            }
        }
        if p.byte_align && marks == 0 {
            b.pos = b.pos.next_multiple_of(8);
        }
        if p.k < 0 && b.peek(24) == 0x00_1001 {
            break;
        }
        row.clear();
        let mut at = 0usize;
        let mut dark = false;
        let mut good = true;
        if two {
            // Where in `above` to look from.
            let mut i = 0usize;
            while at < w {
                fuel.burn(1)?;
                // The first change above, right of here, to the other
                // colour than this.
                while i > 0 && above.get(i - 1).is_some_and(|&x| x > at) {
                    i -= 1;
                }
                while above.get(i).is_some_and(|&x| x < at || x == at && (at > 0 || !row.is_empty())) || i < above.len() && (i % 2 == 1) != dark {
                    i += 1;
                }
                let b1 = above.get(i).copied().unwrap_or(w);
                let b2 = above.get(i + 1).copied().unwrap_or(w);
                let v = b.peek(7);
                let (len, to) = match v {
                    _ if v >> 6 == 1 => (1, Some(b1)),
                    _ if v >> 4 == 0b011 => (3, Some(b1 + 1)),
                    _ if v >> 4 == 0b010 => (3, b1.checked_sub(1)),
                    _ if v >> 1 == 0b000011 => (6, Some(b1 + 2)),
                    _ if v >> 1 == 0b000010 => (6, b1.checked_sub(2)),
                    0b0000011 => (7, Some(b1 + 3)),
                    0b0000010 => (7, b1.checked_sub(3)),
                    _ if v >> 3 == 0b0001 => {
                        // Pass: as it was, to below b2.
                        b.pos += 4;
                        at = b2;
                        continue;
                    }
                    _ if v >> 4 == 0b001 => {
                        b.pos += 3;
                        let (x, y) = if dark { (&black, &white) } else { (&white, &black) };
                        let (Some(m), Some(n)) = (run(&mut b, x), run(&mut b, y)) else {
                            good = false;
                            break;
                        };
                        let first = (at + m).min(w);
                        at = (first + n).min(w);
                        row.add(first)?;
                        row.add(at)?;
                        continue;
                    }
                    _ => (0, None),
                };
                let Some(to) = to.filter(|&t| len > 0 && t >= at && !b.ended()) else {
                    good = false;
                    break;
                };
                b.pos += len;
                at = to.min(w);
                row.add(at)?;
                dark = !dark;
            }
        } else {
            while at < w {
                fuel.burn(1)?;
                let Some(n) = run(&mut b, if dark { &black } else { &white }) else {
                    good = false;
                    break;
                };
                at = (at + n).min(w);
                row.add(at)?;
                dark = !dark;
            }
        }
        if !good {
            if p.k < 0 || b.ended() {
                // Nothing to find the next line by.
                break;
            }
            // Group 3 goes on at the next end of line; this line is as the
            // one above.
            while !b.ended() && b.peek(12) != 1 {
                b.pos += 1;
                if b.pos % 256 == 0 {
                    fuel.burn(64)?;
                }
            }
            row.clear();
            row.add_all(&above)?;
        }
        // The runs as bits, 1 for white.
        let start = out.len();
        out.more_room(bytes)?;
        out.resize(start + bytes, 0xFF);
        let line = &mut out[start..];
        for r in row.chunks(2) {
            let (from, to) = (r[0].min(w), r.get(1).copied().unwrap_or(w).min(w));
            let mut x = from;
            while x < to {
                if x % 8 == 0 && to - x >= 8 {
                    line[x / 8] = 0;
                    x += 8;
                } else {
                    line[x / 8] &= !(0x80 >> (x % 8));
                    x += 1;
                }
            }
        }
        core::mem::swap(&mut above, &mut row);
        count += 1;
    }
    if out.is_empty() {
        return Err(Error::Damaged);
    }
    // Rows that are missing are white.
    if p.rows > count {
        let need = p.rows.saturating_mul(bytes).min(max);
        if need > out.len() {
            out.more_room(need - out.len())?;
            out.resize(need, 0xFF);
        }
    }
    if p.black_is_1 {
        out.iter_mut().for_each(|b| *b = !*b);
    }
    Ok(out)
}
