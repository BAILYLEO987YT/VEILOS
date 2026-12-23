//! Reading bits: most significant first (MP3, FLAC) and least significant
//! first (Vorbis). Past the end both give zeros, and `overrun` says so.

pub struct Msb<'a> {
    data: &'a [u8],
    /// In bits. Never far past the end: `skip` stops there.
    pub pos: usize,
}

impl<'a> Msb<'a> {
    pub fn new(data: &'a [u8]) -> Self {
        Msb { data, pos: 0 }
    }

    /// The bits from `pos` on, at the top of a u64: at least 57 of them.
    #[inline]
    pub fn peek(&self) -> u64 {
        let at = self.pos >> 3;
        let word = match self.data.get(at..at + 8) {
            Some(b) => u64::from_be_bytes([b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7]]),
            None => {
                let mut w = 0u64;
                for i in 0..8 {
                    w = w << 8 | self.data.get(at + i).copied().unwrap_or(0) as u64;
                }
                w
            }
        };
        word << (self.pos & 7)
    }

    #[inline]
    pub fn skip(&mut self, n: usize) {
        self.pos = (self.pos + n).min(self.data.len() * 8 + 64);
    }

    /// Up to 32 bits.
    #[inline]
    pub fn get(&mut self, n: u32) -> u32 {
        if n == 0 {
            return 0;
        }
        let v = (self.peek() >> (64 - n)) as u32;
        self.skip(n as usize);
        v
    }

    /// Up to 32 bits, two's complement.
    #[inline]
    pub fn get_signed(&mut self, n: u32) -> i32 {
        if n == 0 {
            return 0;
        }
        let v = (self.peek() as i64) >> (64 - n);
        self.skip(n as usize);
        v as i32
    }

    /// How many 0 bits come before the next 1, which is taken too. None
    /// past the end.
    #[inline]
    pub fn unary(&mut self) -> Option<u32> {
        let mut n = 0;
        loop {
            let z = self.peek().leading_zeros();
            if z < 57 {
                self.skip(z as usize + 1);
                return Some(n + z);
            }
            self.skip(57);
            n += 57;
            if self.overrun() {
                return None;
            }
        }
    }

    pub fn align(&mut self) {
        self.pos = (self.pos + 7) & !7;
    }

    #[inline]
    pub fn overrun(&self) -> bool {
        self.pos > self.data.len() * 8
    }
}

pub struct Lsb<'a> {
    data: &'a [u8],
    pos: usize,
}

impl<'a> Lsb<'a> {
    pub fn new(data: &'a [u8]) -> Self {
        Lsb { data, pos: 0 }
    }

    /// The next 32 bits, the first of them lowest.
    #[inline]
    pub fn peek(&self) -> u32 {
        let at = self.pos >> 3;
        let word = match self.data.get(at..at + 8) {
            Some(b) => u64::from_le_bytes([b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7]]),
            None => {
                let mut w = 0u64;
                for i in 0..5 {
                    w |= (self.data.get(at + i).copied().unwrap_or(0) as u64) << (8 * i);
                }
                w
            }
        };
        (word >> (self.pos & 7)) as u32
    }

    #[inline]
    pub fn skip(&mut self, n: u32) {
        self.pos = (self.pos + n as usize).min(self.data.len() * 8 + 64);
    }

    /// Up to 32 bits.
    #[inline]
    pub fn get(&mut self, n: u32) -> u32 {
        let v = self.peek();
        self.skip(n);
        if n >= 32 { v } else { v & ((1 << n) - 1) }
    }

    pub fn flag(&mut self) -> bool {
        self.get(1) != 0
    }

    #[inline]
    pub fn overrun(&self) -> bool {
        self.pos > self.data.len() * 8
    }
}

/// CRCs, most significant bit first from 0: FLAC's header (8 bits, 0x07) and
/// frame (16, 0x8005), and Ogg's pages (32, 0x04C11DB7).
pub const fn crc_table(bits: u32, poly: u32) -> [u32; 256] {
    let mut t = [0u32; 256];
    let mut i = 0;
    while i < 256 {
        // Kept at the top of the word, whatever its width.
        let mut c = (i as u32) << 24;
        let mut k = 0;
        while k < 8 {
            c = if c & 0x8000_0000 != 0 { c << 1 ^ (poly << (32 - bits)) } else { c << 1 };
            k += 1;
        }
        t[i] = c;
        i += 1;
    }
    t
}

/// Add `data` to `crc`, which is kept at the top of the word.
pub fn crc(table: &[u32; 256], crc: u32, data: &[u8]) -> u32 {
    data.iter().fold(crc, |c, &b| c << 8 ^ table[(c >> 24) as usize ^ b as usize])
}
