//! LZX as cabinets have it: 32 KB frames over a window of up to 2 MB.

use alloc::vec;
use alloc::vec::Vec;

use super::huffman::{Code, Damaged};

pub const FRAME: usize = 32768;

/// 16-bit little-endian words, the highest bit first.
struct Bits<'a> {
    from: &'a [u8],
    at: usize,
    held: u32,
    count: u32,
}

impl Bits<'_> {
    /// At least 16 bits, zeros after the end (taking those is damage).
    fn fill(&mut self) {
        while self.count <= 16 {
            let b = |i: usize| self.from.get(i).copied().unwrap_or(0) as u32;
            self.held |= (b(self.at) | b(self.at + 1) << 8) << (16 - self.count);
            self.at += 2;
            self.count += 16;
        }
    }
    fn drop(&mut self, n: u32) -> Result<(), Damaged> {
        self.held = self.held.checked_shl(n).unwrap_or(0);
        self.count -= n;
        if self.at.saturating_sub(self.from.len() + 1) * 8 > self.count as usize { Err(Damaged) } else { Ok(()) }
    }
    /// Up to 17 bits.
    fn take(&mut self, n: u32) -> Result<usize, Damaged> {
        if n == 0 {
            return Ok(0);
        }
        if n > 16 {
            let high = self.take(n - 16)?;
            return Ok(high << 16 | self.take(16)?);
        }
        self.fill();
        let v = (self.held >> (32 - n)) as usize;
        self.drop(n)?;
        Ok(v)
    }
    fn symbol(&mut self, code: &Code) -> Result<usize, Damaged> {
        self.fill();
        let (s, n) = code.find((self.held >> 16) as u16)?;
        self.drop(n)?;
        Ok(s)
    }
    /// To the next whole word; one that's just begun is passed over.
    fn align(&mut self) {
        self.fill();
        let odd = if self.count % 16 == 0 { 16 } else { self.count % 16 };
        self.count -= odd;
        // What's left is whole words not looked at yet.
        self.at -= self.count as usize / 8;
        (self.held, self.count) = (0, 0);
    }
    fn bytes(&mut self, n: usize) -> Result<&[u8], Damaged> {
        let b = self.from.get(self.at..self.at + n).ok_or(Damaged)?;
        self.at += n;
        Ok(b)
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Verbatim,
    Aligned,
    Plain,
}

pub struct Lzx {
    window: Vec<u8>,
    at: usize,
    /// How much was ever written to the window.
    total: usize,
    /// Each position slot's first distance (+2).
    bases: Vec<usize>,
    recent: [usize; 3],
    main_lengths: Vec<u8>,
    length_lengths: Vec<u8>,
    main: Code,
    lengths: Code,
    aligned: Code,
    kind: Kind,
    left: usize,
    /// A block of plain bytes with an odd number of them has one more after.
    odd: bool,
    begun: bool,
    /// What x86 call addresses were made relative to (0: they weren't).
    translate: i32,
    frame: usize,
    done: i32,
}

fn extra(slot: usize) -> u32 {
    if slot < 4 { 0 } else { (slot as u32 / 2 - 1).min(17) }
}

impl Lzx {
    /// `bits`: the window's size, 2^15 to 2^21 bytes.
    pub fn new(bits: u32) -> Result<Lzx, Damaged> {
        if !(15..=21).contains(&bits) {
            return Err(Damaged);
        }
        let slots = match bits { 20 => 42, 21 => 50, b => b as usize * 2 };
        let bases = (0..slots).scan(0, |at, s| { let v = *at; *at += 1usize << extra(s); Some(v) }).collect();
        let none = || Code::new(&[]).unwrap_or_else(|_| unreachable!());
        Ok(Lzx {
            window: vec![0; 1 << bits], at: 0, total: 0, bases, recent: [1; 3],
            main_lengths: vec![0; 256 + 8 * slots], length_lengths: vec![0; 249],
            main: none(), lengths: none(), aligned: none(),
            kind: Kind::Verbatim, left: 0, odd: false, begun: false, translate: 0, frame: 0, done: 0,
        })
    }

    /// New lengths, told as differences from those before.
    fn read_lengths(b: &mut Bits, l: &mut [u8]) -> Result<(), Damaged> {
        let mut pre = [0u8; 20];
        for p in &mut pre {
            *p = b.take(4)? as u8;
        }
        let code = Code::new(&pre)?;
        let less = |old: u8, by: usize| ((old as usize + 17 - by) % 17) as u8;
        let mut i = 0;
        while i < l.len() {
            let (n, v) = match b.symbol(&code)? {
                17 => (b.take(4)? + 4, 0),
                18 => (b.take(5)? + 20, 0),
                19 => {
                    let n = b.take(1)? + 4;
                    let by = b.symbol(&code)?;
                    if by > 16 {
                        return Err(Damaged);
                    }
                    (n, less(l[i], by))
                }
                by => (1, less(l[i], by)),
            };
            l.get_mut(i..i + n).ok_or(Damaged)?.fill(v);
            i += n;
        }
        Ok(())
    }

    fn header(&mut self, b: &mut Bits) -> Result<(), Damaged> {
        let kind = b.take(3)?;
        self.left = b.take(16)? << 8 | b.take(8)?;
        self.kind = match kind {
            1 => Kind::Verbatim,
            2 => Kind::Aligned,
            3 => Kind::Plain,
            _ => return Err(Damaged),
        };
        if self.kind == Kind::Plain {
            b.align();
            for r in &mut self.recent {
                let v = b.bytes(4)?;
                *r = u32::from_le_bytes([v[0], v[1], v[2], v[3]]) as usize;
            }
            self.odd = self.left % 2 == 1;
            return Ok(());
        }
        if self.kind == Kind::Aligned {
            let mut l = [0u8; 8];
            for v in &mut l {
                *v = b.take(3)? as u8;
            }
            self.aligned = Code::new(&l)?;
        }
        let (literals, matches) = self.main_lengths.split_at_mut(256);
        Self::read_lengths(b, literals)?;
        Self::read_lengths(b, matches)?;
        Self::read_lengths(b, &mut self.length_lengths)?;
        self.main = Code::new(&self.main_lengths)?;
        self.lengths = Code::new(&self.length_lengths)?;
        Ok(())
    }

    fn put(&mut self, v: u8) {
        self.window[self.at] = v;
        self.at = (self.at + 1) & (self.window.len() - 1);
        self.total += 1;
    }

    /// Unpack one frame, `size` bytes, onto the end of `out`.
    pub fn frame(&mut self, data: &[u8], out: &mut Vec<u8>, size: usize) -> Result<(), Damaged> {
        if size > FRAME {
            return Err(Damaged);
        }
        let mut b = Bits { from: data, at: 0, held: 0, count: 0 };
        if !self.begun {
            self.begun = true;
            if b.take(1)? == 1 {
                self.translate = (b.take(16)? << 16 | b.take(16)?) as i32;
            }
        }
        let from = self.at;
        let mut need = size;
        while need > 0 {
            if self.left == 0 {
                if self.odd {
                    self.odd = false;
                    b.bytes(1)?;
                }
                self.header(&mut b)?;
                continue;
            }
            if self.kind == Kind::Plain {
                let n = need.min(self.left);
                for &v in b.bytes(n)? {
                    self.put(v);
                }
                need -= n;
                self.left -= n;
                continue;
            }
            let s = b.symbol(&self.main)?;
            if s < 256 {
                self.put(s as u8);
                need -= 1;
                self.left -= 1;
                continue;
            }
            let (slot, mut len) = ((s - 256) / 8, (s - 256) % 8);
            if len == 7 {
                len += b.symbol(&self.lengths)?;
            }
            len += 2;
            match slot {
                0 => {}
                1 | 2 => self.recent.swap(0, slot),
                _ => {
                    let n = extra(slot);
                    let base = *self.bases.get(slot).ok_or(Damaged)?;
                    let low = if self.kind == Kind::Aligned && n >= 3 {
                        let high = b.take(n - 3)? << 3;
                        high + b.symbol(&self.aligned)?
                    } else {
                        b.take(n)?
                    };
                    self.recent = [base - 2 + low, self.recent[0], self.recent[1]];
                }
            }
            let back = self.recent[0];
            // (None reaches past the end of its frame or its block.)
            if back == 0 || back > self.total.min(self.window.len()) || len > need || len > self.left {
                return Err(Damaged);
            }
            for _ in 0..len {
                let v = self.window[self.at.wrapping_sub(back) & (self.window.len() - 1)];
                self.put(v);
            }
            need -= len;
            self.left -= len;
        }
        let start = out.len();
        out.extend((0..size).map(|i| self.window[(from + i) & (self.window.len() - 1)]));
        self.addresses(&mut out[start..]);
        Ok(())
    }

    /// Put x86 calls' addresses back as they were.
    fn addresses(&mut self, frame: &mut [u8]) {
        if self.translate != 0 && self.frame < 32768 && frame.len() > 10 {
            let mut i = 0;
            while i < frame.len() - 10 {
                if frame[i] != 0xE8 {
                    i += 1;
                    continue;
                }
                let here = self.done.wrapping_add(i as i32);
                let v = i32::from_le_bytes([frame[i + 1], frame[i + 2], frame[i + 3], frame[i + 4]]);
                if v >= here.wrapping_neg() && v < self.translate {
                    let v = if v >= 0 { v.wrapping_sub(here) } else { v.wrapping_add(self.translate) };
                    frame[i + 1..i + 5].copy_from_slice(&v.to_le_bytes());
                }
                i += 5;
            }
        }
        self.frame += 1;
        self.done = self.done.wrapping_add(frame.len() as i32);
    }
}
