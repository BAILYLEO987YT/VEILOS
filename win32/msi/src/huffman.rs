//! Canonical Huffman codes, as deflate and LZX have them.

use alloc::vec;
use alloc::vec::Vec;

/// Codes this long or shorter are found with one look-up.
const FAST: usize = 10;
const MAX: usize = 16;

/// What was read isn't what its kind should be.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Damaged;

pub struct Code {
    /// symbol << 5 | length, by the next FAST bits; 0: a longer code or none.
    fast: Vec<u16>,
    first: [u32; MAX + 1],
    count: [u32; MAX + 1],
    start: [u32; MAX + 1],
    symbols: Vec<u16>,
}

impl Code {
    /// From each symbol's length (0: it has no code).
    pub fn new(lengths: &[u8]) -> Result<Code, Damaged> {
        let mut c = Code { fast: vec![0; 1 << FAST], first: [0; MAX + 1], count: [0; MAX + 1], start: [0; MAX + 1], symbols: Vec::new() };
        for &l in lengths {
            if l as usize > MAX {
                return Err(Damaged);
            }
            c.count[l as usize] += 1;
        }
        c.count[0] = 0;
        let (mut code, mut at) = (0u32, 0u32);
        for l in 1..=MAX {
            code = (code + c.count[l - 1]) << 1;
            c.first[l] = code;
            c.start[l] = at;
            at += c.count[l];
            if code + c.count[l] > 1 << l {
                return Err(Damaged);
            }
        }
        c.symbols = vec![0; at as usize];
        let mut next = c.start;
        for (s, &l) in lengths.iter().enumerate().filter(|(_, l)| **l != 0) {
            let l = l as usize;
            c.symbols[next[l] as usize] = s as u16;
            if l <= FAST {
                let code = c.first[l] + next[l] - c.start[l];
                let from = (code as usize) << (FAST - l);
                c.fast[from..from + (1 << (FAST - l))].fill((s as u16) << 5 | l as u16);
            }
            next[l] += 1;
        }
        Ok(c)
    }

    /// The symbol whose code the next 16 bits (the first is the highest)
    /// start with, and how long that code is.
    #[inline]
    pub fn find(&self, bits: u16) -> Result<(usize, u32), Damaged> {
        let f = self.fast[bits as usize >> (16 - FAST)];
        if f != 0 {
            return Ok((f as usize >> 5, f as u32 & 31));
        }
        for l in FAST + 1..=MAX {
            let i = (bits as u32 >> (16 - l)).wrapping_sub(self.first[l]);
            if i < self.count[l] {
                return Ok((self.symbols[(self.start[l] + i) as usize] as usize, l as u32));
            }
        }
        Err(Damaged)
    }
}
