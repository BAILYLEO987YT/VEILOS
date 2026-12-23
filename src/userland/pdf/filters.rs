//! Stream filters: Flate, LZW, ASCII85, ASCIIHex and RunLength, the PNG and
//! TIFF predictors, and baseline and progressive JPEG (through zune-jpeg).
//!
//! Output is limited in size, and what was decoded before damaged data is
//! kept: a truncated stream still shows what it has.

use alloc::vec::Vec;

use super::limits::{Error, Fuel, Grow, Result};
use super::object::{hex_digit, is_space};

/// Where decoded bytes go: no more than `max` of them.
struct Out<'a> {
    v: Vec<u8>,
    max: usize,
    fuel: &'a Fuel,
}

impl Out<'_> {
    fn put(&mut self, b: u8) -> Result<()> {
        if self.v.len() >= self.max {
            return Err(Error::Memory);
        }
        if self.v.len() & 1023 == 0 {
            self.fuel.burn(64)?;
        }
        self.v.add(b)
    }

    /// `len` bytes from `dist` back, which may overlap what they make.
    fn copy(&mut self, dist: usize, len: usize) -> Result<bool> {
        if dist == 0 || dist > self.v.len() {
            return Ok(false);
        }
        if self.v.len() + len > self.max {
            return Err(Error::Memory);
        }
        self.fuel.burn(1 + len / 16)?;
        if self.v.capacity() - self.v.len() < len {
            self.v.more_room(len)?;
        }
        let from = self.v.len() - dist;
        for i in 0..len {
            let b = self.v[from + i];
            self.v.push(b);
        }
        Ok(true)
    }

    /// What was made, unless work had to stop.
    fn end(self, r: Result<()>) -> Result<Vec<u8>> {
        match r {
            Err(e) if e != Error::Damaged => Err(e),
            Err(_) if self.v.is_empty() => Err(Error::Damaged),
            _ => Ok(self.v),
        }
    }
}

// -----| Flate |-----

struct Bits<'a> {
    data: &'a [u8],
    pos: usize,
    hold: u64,
    n: u32,
}

impl Bits<'_> {
    fn fill(&mut self) {
        while self.n <= 56 {
            let Some(&b) = self.data.get(self.pos) else { return };
            self.hold |= (b as u64) << self.n;
            self.n += 8;
            self.pos += 1;
        }
    }

    fn take(&mut self, n: u32) -> Result<u32> {
        if self.n < n {
            self.fill();
            if self.n < n {
                return Err(Error::Damaged);
            }
        }
        let v = (self.hold & ((1u64 << n) - 1)) as u32;
        self.hold >>= n;
        self.n -= n;
        Ok(v)
    }
}

/// A Huffman code: `FAST` bits look a symbol up at once, longer codes are
/// counted down (canonical order).
struct Huffman {
    fast: [u16; 1 << FAST],
    count: [u16; 16],
    symbol: [u16; 288],
}

const FAST: u32 = 9;

impl Huffman {
    fn empty() -> Huffman {
        Huffman { fast: [0; 1 << FAST], count: [0; 16], symbol: [0; 288] }
    }

    fn build(&mut self, lengths: &[u8]) -> Result<()> {
        self.fast = [0; 1 << FAST];
        self.count = [0; 16];
        for &l in lengths {
            self.count[l as usize & 15] += 1;
        }
        self.count[0] = 0;
        let mut left = 1i32;
        for l in 1..16 {
            left = left * 2 - self.count[l] as i32;
            if left < 0 {
                return Err(Error::Damaged);
            }
        }
        let mut offs = [0u16; 16];
        for l in 1..15 {
            offs[l + 1] = offs[l] + self.count[l];
        }
        let mut code = [0u32; 16];
        for l in 1..15 {
            code[l + 1] = (code[l] + self.count[l] as u32) << 1;
        }
        for (sym, &l) in lengths.iter().enumerate() {
            let l = l as usize & 15;
            if l == 0 {
                continue;
            }
            self.symbol[offs[l] as usize] = sym as u16;
            offs[l] += 1;
            let c = code[l];
            code[l] += 1;
            if l as u32 <= FAST {
                let mut r = (c.reverse_bits() >> (32 - l)) as usize;
                while r < 1 << FAST {
                    self.fast[r] = (sym as u16) << 4 | l as u16;
                    r += 1 << l;
                }
            }
        }
        Ok(())
    }

    #[inline]
    fn decode(&self, b: &mut Bits) -> Result<usize> {
        if b.n < 15 {
            b.fill();
        }
        let f = self.fast[(b.hold & ((1 << FAST) - 1)) as usize];
        let l = (f & 15) as u32;
        if l != 0 && l <= b.n {
            b.hold >>= l;
            b.n -= l;
            return Ok((f >> 4) as usize);
        }
        let (mut code, mut first, mut index) = (0i32, 0i32, 0i32);
        for l in 1..16u32 {
            if l > b.n {
                break;
            }
            code |= (b.hold >> (l - 1) & 1) as i32;
            let count = self.count[l as usize] as i32;
            if code - count < first {
                b.hold >>= l;
                b.n -= l;
                return Ok(self.symbol[(index + code - first) as usize % 288] as usize);
            }
            index += count;
            first = (first + count) << 1;
            code <<= 1;
        }
        Err(Error::Damaged)
    }
}

const LEN_BASE: [u16; 29] = [3, 4, 5, 6, 7, 8, 9, 10, 11, 13, 15, 17, 19, 23, 27, 31, 35, 43, 51, 59, 67, 83, 99, 115, 131, 163, 195, 227, 258];
const LEN_EXTRA: [u8; 29] = [0, 0, 0, 0, 0, 0, 0, 0, 1, 1, 1, 1, 2, 2, 2, 2, 3, 3, 3, 3, 4, 4, 4, 4, 5, 5, 5, 5, 0];
const DIST_BASE: [u16; 30] = [
    1, 2, 3, 4, 5, 7, 9, 13, 17, 25, 33, 49, 65, 97, 129, 193, 257, 385, 513, 769, 1025, 1537, 2049, 3073, 4097, 6145, 8193, 12289, 16385, 24577,
];
const CODE_ORDER: [usize; 19] = [16, 17, 18, 0, 8, 7, 9, 6, 10, 5, 11, 4, 12, 3, 13, 2, 14, 1, 15];

fn inflate(b: &mut Bits, out: &mut Out) -> Result<()> {
    // On the heap: the kernel's stacks are small.
    let mut lit = alloc::boxed::Box::new(Huffman::empty());
    let mut dist = alloc::boxed::Box::new(Huffman::empty());
    loop {
        out.fuel.burn(100)?;
        let last = b.take(1)? == 1;
        match b.take(2)? {
            0 => {
                let drop = b.n % 8;
                b.take(drop)?;
                let len = b.take(16)?;
                let _check = b.take(16)?;
                for _ in 0..len {
                    let v = b.take(8)? as u8;
                    out.put(v)?;
                }
            }
            kind @ (1 | 2) => {
                let mut lengths = [0u8; 320];
                if kind == 1 {
                    for (i, l) in lengths[..288].iter_mut().enumerate() {
                        *l = match i {
                            0..=143 => 8,
                            144..=255 => 9,
                            256..=279 => 7,
                            _ => 8,
                        };
                    }
                    lit.build(&lengths[..288])?;
                    dist.build(&[5u8; 30])?;
                } else {
                    let nlen = b.take(5)? as usize + 257;
                    let ndist = b.take(5)? as usize + 1;
                    let ncode = b.take(4)? as usize + 4;
                    if nlen > 286 {
                        return Err(Error::Damaged);
                    }
                    for &i in &CODE_ORDER[..ncode] {
                        lengths[i] = b.take(3)? as u8;
                    }
                    lit.build(&lengths[..19])?;
                    lengths = [0; 320];
                    let mut i = 0;
                    while i < nlen + ndist {
                        let sym = lit.decode(b)?;
                        let (value, n) = match sym {
                            0..=15 => (sym as u8, 1),
                            16 if i > 0 => (lengths[i - 1], 3 + b.take(2)? as usize),
                            17 => (0, 3 + b.take(3)? as usize),
                            18 => (0, 11 + b.take(7)? as usize),
                            _ => return Err(Error::Damaged),
                        };
                        if i + n > nlen + ndist {
                            return Err(Error::Damaged);
                        }
                        lengths[i..i + n].fill(value);
                        i += n;
                    }
                    lit.build(&lengths[..nlen])?;
                    dist.build(&lengths[nlen..nlen + ndist])?;
                }
                loop {
                    let sym = lit.decode(b)?;
                    match sym {
                        0..=255 => out.put(sym as u8)?,
                        256 => break,
                        _ => {
                            let i = sym - 257;
                            if i >= 29 {
                                return Err(Error::Damaged);
                            }
                            let len = LEN_BASE[i] as usize + b.take(LEN_EXTRA[i] as u32)? as usize;
                            let d = dist.decode(b)?;
                            if d >= 30 {
                                return Err(Error::Damaged);
                            }
                            let extra = if d < 4 { 0 } else { d as u32 / 2 - 1 };
                            let back = DIST_BASE[d] as usize + b.take(extra)? as usize;
                            if !out.copy(back, len)? {
                                return Err(Error::Damaged);
                            }
                        }
                    }
                }
            }
            _ => return Err(Error::Damaged),
        }
        if last {
            return Ok(());
        }
    }
}

pub fn flate(data: &[u8], max: usize, fuel: &Fuel) -> Result<Vec<u8>> {
    // A zlib header (some writers leave white space before it, or none).
    let mut at = 0;
    while at < data.len() && at < 4 && matches!(data[at], b'\r' | b'\n') {
        at += 1;
    }
    let zlib = data.len() >= at + 2
        && data[at] & 15 == 8
        && (data[at] as u32 * 256 + data[at + 1] as u32) % 31 == 0
        && data[at + 1] & 32 == 0;
    let start = if zlib { at + 2 } else { 0 };
    let mut out = Out { v: Vec::new(), max, fuel };
    let r = inflate(&mut Bits { data, pos: start, hold: 0, n: 0 }, &mut out);
    if out.v.is_empty() && r == Err(Error::Damaged) && !zlib && data.len() > 2 {
        // A header that fails its own check, with good data after it.
        let mut out = Out { v: Vec::new(), max, fuel };
        let r = inflate(&mut Bits { data, pos: 2, hold: 0, n: 0 }, &mut out);
        return out.end(r);
    }
    out.end(r)
}

// -----| LZW |-----

pub fn lzw(data: &[u8], early: bool, max: usize, fuel: &Fuel) -> Result<Vec<u8>> {
    let mut out = Out { v: Vec::new(), max, fuel };
    // An entry is where in the output its string is: (start, length).
    let mut table: Vec<(u32, u32)> = super::limits::filled(4096, (0u32, 0u32))?;
    let mut next = 258usize;
    let mut bits = 9u32;
    let (mut hold, mut n) = (0u32, 0u32);
    let mut prev: Option<(usize, usize)> = None;
    let r = (|| {
        for &b in data {
            hold = hold << 8 | b as u32;
            n += 8;
            if n < bits {
                continue;
            }
            n -= bits;
            let code = (hold >> n) as usize & ((1 << bits) - 1);
            fuel.burn(1)?;
            let at = out.v.len();
            let len = match code {
                256 => {
                    next = 258;
                    bits = 9;
                    prev = None;
                    continue;
                }
                257 => return Ok(()),
                0..=255 => {
                    out.put(code as u8)?;
                    1
                }
                _ if code < next => {
                    let (s, l) = table[code];
                    if !out.copy(at - s as usize, l as usize)? {
                        return Err(Error::Damaged);
                    }
                    l as usize
                }
                // The string this very code is about to define.
                _ if code == next && prev.is_some() => {
                    let (s, l) = prev.unwrap_or((0, 0));
                    if !out.copy(at - s, l)? {
                        return Err(Error::Damaged);
                    }
                    let first = out.v[s];
                    out.put(first)?;
                    l + 1
                }
                _ => return Err(Error::Damaged),
            };
            if let Some((s, l)) = prev {
                if next < 4096 {
                    // The previous string and the byte after it, which are
                    // next to each other in the output.
                    table[next] = (s as u32, l as u32 + 1);
                    next += 1;
                }
            }
            prev = Some((at, len));
            bits = match next + early as usize {
                0..=511 => 9,
                512..=1023 => 10,
                1024..=2047 => 11,
                _ => 12,
            };
        }
        Ok(())
    })();
    out.end(r)
}

// -----| the simple ones |-----

pub fn ascii_hex(data: &[u8], max: usize, fuel: &Fuel) -> Result<Vec<u8>> {
    let mut out = Out { v: Vec::new(), max, fuel };
    let mut high = None;
    let r = (|| {
        for &b in data {
            if b == b'>' {
                break;
            }
            let Some(d) = hex_digit(b) else {
                if is_space(b) {
                    continue;
                }
                return Err(Error::Damaged);
            };
            match high.take() {
                None => high = Some(d),
                Some(h) => out.put(h << 4 | d)?,
            }
        }
        match high.take() {
            Some(h) => out.put(h << 4),
            None => Ok(()),
        }
    })();
    out.end(r)
}

pub fn ascii85(data: &[u8], max: usize, fuel: &Fuel) -> Result<Vec<u8>> {
    let mut out = Out { v: Vec::new(), max, fuel };
    let data = data.strip_prefix(b"<~").unwrap_or(data);
    let (mut acc, mut n) = (0u32, 0usize);
    let r = (|| {
        for &b in data {
            match b {
                b'~' => break,
                b'z' if n == 0 => {
                    for _ in 0..4 {
                        out.put(0)?;
                    }
                }
                b'!'..=b'u' => {
                    acc = acc.wrapping_mul(85).wrapping_add((b - b'!') as u32);
                    n += 1;
                    if n == 5 {
                        for v in acc.to_be_bytes() {
                            out.put(v)?;
                        }
                        (acc, n) = (0, 0);
                    }
                }
                b if is_space(b) => {}
                _ => return Err(Error::Damaged),
            }
        }
        if n > 1 {
            for _ in n..5 {
                acc = acc.wrapping_mul(85).wrapping_add(84);
            }
            for &v in &acc.to_be_bytes()[..n - 1] {
                out.put(v)?;
            }
        }
        Ok(())
    })();
    out.end(r)
}

pub fn run_length(data: &[u8], max: usize, fuel: &Fuel) -> Result<Vec<u8>> {
    let mut out = Out { v: Vec::new(), max, fuel };
    let mut i = 0;
    let r = (|| {
        while let Some(&n) = data.get(i) {
            i += 1;
            match n {
                128 => break,
                0..=127 => {
                    for _ in 0..=n {
                        let Some(&b) = data.get(i) else { return Err(Error::Damaged) };
                        i += 1;
                        out.put(b)?;
                    }
                }
                _ => {
                    let Some(&b) = data.get(i) else { return Err(Error::Damaged) };
                    i += 1;
                    for _ in 0..257 - n as u32 {
                        out.put(b)?;
                    }
                }
            }
        }
        Ok(())
    })();
    out.end(r)
}

// -----| predictors |-----

/// Undo `predictor` (2 TIFF, 10 and up PNG), in place.
pub fn unpredict(mut v: Vec<u8>, predictor: i64, colors: i64, bpc: i64, columns: i64, fuel: &Fuel) -> Result<Vec<u8>> {
    if predictor < 2 {
        return Ok(v);
    }
    if !(1..=32).contains(&colors) || !matches!(bpc, 1 | 2 | 4 | 8 | 16) || !(1..=1 << 24).contains(&columns) {
        return Err(Error::Damaged);
    }
    let (colors, bpc, columns) = (colors as usize, bpc as usize, columns as usize);
    let row = (columns * colors * bpc).div_ceil(8);
    let bpp = (colors * bpc).div_ceil(8);
    fuel.burn(v.len() / 8 + v.len() / row)?;
    if predictor == 2 {
        for line in v.chunks_mut(row) {
            match bpc {
                8 => {
                    for i in colors..line.len() {
                        line[i] = line[i].wrapping_add(line[i - colors]);
                    }
                }
                16 => {
                    for i in (2 * colors..line.len().saturating_sub(1)).step_by(2) {
                        let a = u16::from_be_bytes([line[i], line[i + 1]]);
                        let b = u16::from_be_bytes([line[i - 2 * colors], line[i - 2 * colors + 1]]);
                        let s = a.wrapping_add(b).to_be_bytes();
                        line[i] = s[0];
                        line[i + 1] = s[1];
                    }
                }
                _ => {
                    // Samples smaller than a byte.
                    let mask = (1u8 << bpc) - 1;
                    let mut left = [0u8; 32];
                    for i in 0..(line.len() * 8 / bpc).min(columns * colors) {
                        let (at, shift) = (i * bpc / 8, 8 - bpc - i * bpc % 8);
                        let s = (line[at] >> shift & mask).wrapping_add(left[i % colors]) & mask;
                        left[i % colors] = s;
                        line[at] = line[at] & !(mask << shift) | s << shift;
                    }
                }
            }
        }
        return Ok(v);
    }
    // PNG: a filter byte before each row; rows move down over them.
    let rows = v.len().div_ceil(row + 1);
    let mut end = 0;
    for r in 0..rows {
        let src = r * (row + 1);
        let kind = v[src];
        let n = row.min(v.len() - src - 1);
        v.copy_within(src + 1..src + 1 + n, r * row);
        let (above, line) = v.split_at_mut(r * row);
        let up = if r > 0 { &above[(r - 1) * row..] } else { &[] };
        let line = &mut line[..n];
        let up_at = |i: usize| up.get(i).copied().unwrap_or(0);
        match kind {
            1 => {
                for i in bpp..n {
                    line[i] = line[i].wrapping_add(line[i - bpp]);
                }
            }
            2 => {
                for i in 0..n {
                    line[i] = line[i].wrapping_add(up_at(i));
                }
            }
            3 => {
                for i in 0..n {
                    let left = if i >= bpp { line[i - bpp] as u32 } else { 0 };
                    line[i] = line[i].wrapping_add(((left + up_at(i) as u32) / 2) as u8);
                }
            }
            4 => {
                for i in 0..n {
                    let a = if i >= bpp { line[i - bpp] as i32 } else { 0 };
                    let b = up_at(i) as i32;
                    let c = if i >= bpp { up_at(i - bpp) as i32 } else { 0 };
                    let p = a + b - c;
                    let (pa, pb, pc) = ((p - a).abs(), (p - b).abs(), (p - c).abs());
                    let best = if pa <= pb && pa <= pc { a } else if pb <= pc { b } else { c };
                    line[i] = line[i].wrapping_add(best as u8);
                }
            }
            _ => {}
        }
        end = r * row + n;
    }
    v.truncate(end);
    Ok(v)
}

// -----| JPEG |-----

pub struct Jpeg {
    pub w: usize,
    pub h: usize,
    /// 1 (grey), 3 (RGB) or 4 (CMYK as stored).
    pub comps: usize,
    pub px: Vec<u8>,
}

/// Decode a JPEG of at most `max` samples. `transform`: the filter's
/// ColorTransform, if it has one.
pub fn jpeg(data: &[u8], transform: Option<i64>, max: usize, fuel: &Fuel) -> Result<Jpeg> {
    use zune_jpeg::zune_core::bytestream::ZCursor;
    use zune_jpeg::zune_core::colorspace::ColorSpace;
    use zune_jpeg::zune_core::options::DecoderOptions;
    use zune_jpeg::JpegDecoder;

    let head = jpeg_header(data).ok_or(Error::Damaged)?;
    let (w, h, comps) = (head.w, head.h, head.comps);
    let size = w.checked_mul(h).and_then(|n| n.checked_mul(comps)).ok_or(Error::Memory)?;
    if w == 0 || h == 0 || size > max {
        return Err(Error::Memory);
    }
    // The decoder works on 16-bit samples: a progressive image's are all
    // held at once, a baseline one's a band at a time.
    let working = if head.progressive { size.saturating_mul(3) } else { size.saturating_add(w.saturating_mul(comps * 64)) };
    if !super::limits::may_take(working) {
        return Err(Error::Memory);
    }
    fuel.burn(size / 2)?;
    let want = match comps {
        1 => ColorSpace::Luma,
        3 => ColorSpace::RGB,
        4 if head.adobe == Some(2) => ColorSpace::YCCK,
        4 => ColorSpace::CMYK,
        _ => return Err(Error::Damaged),
    };
    let options = DecoderOptions::default()
        .set_strict_mode(false)
        .set_max_width(w)
        .set_max_height(h)
        .jpeg_set_max_scans(64)
        .jpeg_set_out_colorspace(want);
    let mut d = JpegDecoder::new_with_options(ZCursor::new(data), options);
    let mut px = d.decode().map_err(|_| Error::Damaged)?;
    if px.len() < size {
        return Err(Error::Damaged);
    }
    px.truncate(size);
    if comps == 4 && (head.adobe == Some(2) || head.adobe.is_none() && transform == Some(1)) {
        // YCCK: the first three are CMY's complement as YCbCr.
        for p in px.chunks_exact_mut(4) {
            let (y, cb, cr) = (p[0] as i32, p[1] as i32 - 128, p[2] as i32 - 128);
            let r = y + ((91881 * cr + 32768) >> 16);
            let g = y - ((22554 * cb + 46802 * cr + 32768) >> 16);
            let b = y + ((116130 * cb + 32768) >> 16);
            p[0] = (255 - r).clamp(0, 255) as u8;
            p[1] = (255 - g).clamp(0, 255) as u8;
            p[2] = (255 - b).clamp(0, 255) as u8;
        }
    }
    Ok(Jpeg { w, h, comps, px })
}

pub struct JpegHeader {
    pub w: usize,
    pub h: usize,
    pub comps: usize,
    progressive: bool,
    /// The Adobe marker's colour transform.
    adobe: Option<u8>,
}

/// The size and kind of a JPEG, from its markers.
pub fn jpeg_header(d: &[u8]) -> Option<JpegHeader> {
    let mut i = d.windows(2).take(1024).position(|w| w == [0xFF, 0xD8])? + 2;
    let mut adobe = None;
    loop {
        while *d.get(i)? != 0xFF {
            i += 1;
        }
        while *d.get(i)? == 0xFF {
            i += 1;
        }
        let m = *d.get(i)?;
        i += 1;
        if m == 0 || m == 1 || (0xD0..=0xD8).contains(&m) {
            continue;
        }
        if m == 0xD9 || m == 0xDA {
            return None;
        }
        let len = u16::from_be_bytes([*d.get(i)?, *d.get(i + 1)?]) as usize;
        let seg = d.get(i + 2..i + len.max(2))?;
        match m {
            0xEE if seg.starts_with(b"Adobe") => adobe = seg.get(11).copied(),
            0xC0..=0xCF if !matches!(m, 0xC4 | 0xC8 | 0xCC) => {
                return Some(JpegHeader {
                    h: u16::from_be_bytes([*seg.get(1)?, *seg.get(2)?]) as usize,
                    w: u16::from_be_bytes([*seg.get(3)?, *seg.get(4)?]) as usize,
                    comps: *seg.get(5)? as usize,
                    progressive: m == 0xC2,
                    adobe,
                });
            }
            _ => {}
        }
        i += len.max(2);
    }
}
