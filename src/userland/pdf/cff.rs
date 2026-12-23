//! Compact Font Format fonts (Type 1C, CIDFontType0C, and the CFF table of
//! an OpenType font), and the Type 2 charstrings their glyphs are.

use alloc::sync::Arc;
use alloc::vec::Vec;

use super::limits::{Error, Fuel, Result};
use super::math::Matrix;
use super::path::Path;
use super::tables;
use super::truetype::{be16, be32};

const MAX_CALLS: u32 = 10;
const MAX_STACK: usize = 192;

/// An INDEX: where its offsets are, their size, and what they count from.
#[derive(Clone, Copy, Default)]
struct Index {
    count: usize,
    size: usize,
    offsets: usize,
    base: usize,
}

impl Index {
    /// The INDEX at `at`, and where it ends.
    fn read(d: &[u8], at: usize) -> Option<(Index, usize)> {
        let count = be16(d, at)? as usize;
        if count == 0 {
            return Some((Index::default(), at + 2));
        }
        let size = *d.get(at + 2)? as usize;
        if !(1..=4).contains(&size) {
            return None;
        }
        let offsets = at + 3;
        let i = Index { count, size, offsets, base: offsets + (count + 1) * size - 1 };
        let end = i.base.checked_add(i.offset(d, count)?)?;
        Some((i, end))
    }

    fn offset(&self, d: &[u8], i: usize) -> Option<usize> {
        let b = d.get(self.offsets + i * self.size..self.offsets + (i + 1) * self.size)?;
        Some(b.iter().fold(0usize, |v, &b| v << 8 | b as usize))
    }

    fn get<'a>(&self, d: &'a [u8], i: usize) -> Option<&'a [u8]> {
        if i >= self.count {
            return None;
        }
        d.get(self.base + self.offset(d, i)?..self.base + self.offset(d, i + 1)?)
    }
}

/// A DICT's operators and their operands.
fn dict(d: &[u8]) -> Vec<(u16, Vec<f64>)> {
    let mut out = Vec::new();
    let mut args: Vec<f64> = Vec::new();
    let mut i = 0;
    while let Some(&b) = d.get(i) {
        i += 1;
        let v = match b {
            0..=21 => {
                let op = if b == 12 {
                    i += 1;
                    0x0C00 | d.get(i - 1).copied().unwrap_or(0) as u16
                } else {
                    b as u16
                };
                out.push((op, core::mem::take(&mut args)));
                if out.len() > 200 {
                    break;
                }
                continue;
            }
            28 => {
                i += 2;
                be16(d, i - 2).map(|v| v as i16 as f64)
            }
            29 => {
                i += 4;
                be32(d, i - 4).map(|v| v as i32 as f64)
            }
            30 => {
                let mut s = alloc::string::String::new();
                'number: while let Some(&b) = d.get(i) {
                    i += 1;
                    for n in [b >> 4, b & 15] {
                        match n {
                            0..=9 => s.push((b'0' + n) as char),
                            10 => s.push('.'),
                            11 => s.push('E'),
                            12 => s.push_str("E-"),
                            14 => s.push('-'),
                            _ => break 'number,
                        }
                    }
                    if s.len() > 60 {
                        break;
                    }
                }
                s.parse::<f64>().ok().filter(|v| v.is_finite())
            }
            32..=246 => Some(b as f64 - 139.0),
            247..=250 => {
                i += 1;
                d.get(i - 1).map(|&c| (b as f64 - 247.0) * 256.0 + c as f64 + 108.0)
            }
            251..=254 => {
                i += 1;
                d.get(i - 1).map(|&c| -(b as f64 - 251.0) * 256.0 - c as f64 - 108.0)
            }
            _ => None,
        };
        if args.len() < 64 {
            args.push(v.unwrap_or(0.0));
        }
    }
    out
}

fn find<'a>(d: &'a [(u16, Vec<f64>)], op: u16) -> Option<&'a [f64]> {
    d.iter().find(|e| e.0 == op).map(|e| &e.1[..])
}

fn offset(d: &[(u16, Vec<f64>)], op: u16) -> Option<usize> {
    find(d, op)?.first().filter(|v| **v >= 0.0 && **v < 4.0e9).map(|v| *v as usize)
}

#[derive(Clone, Default)]
struct Private {
    subrs: Index,
    default_width: f64,
    nominal_width: f64,
    matrix: Option<Matrix>,
}

pub struct Cff {
    data: Arc<Vec<u8>>,
    /// Where the CFF starts in `data`.
    at: usize,
    glyphs: Index,
    global: Index,
    strings: Index,
    fonts: Vec<Private>,
    /// FDSelect's offset; 0: every glyph uses the first.
    select: usize,
    /// Each glyph's name (a SID) or, in a CID font, its CID.
    charset: Vec<u16>,
    pub is_cid: bool,
    /// The font's own encoding: code to glyph.
    pub encoding: [u16; 256],
    /// Glyph space to text space.
    pub matrix: Matrix,
}

fn matrix_of(top: &[(u16, Vec<f64>)]) -> Option<Matrix> {
    let m = find(top, 0x0C07).filter(|m| m.len() == 6)?;
    let m = Matrix::new(m[0], m[1], m[2], m[3], m[4], m[5]);
    (m.det().abs() > 1.0e-12).then_some(m)
}

impl Cff {
    /// The CFF at `at` in `data`.
    pub fn parse(data: Arc<Vec<u8>>, at: usize) -> Result<Cff> {
        Self::read(data, at).ok_or(Error::Damaged)
    }

    fn read(data: Arc<Vec<u8>>, at: usize) -> Option<Cff> {
        let d = data.get(at..)?;
        let (_, end) = Index::read(d, *d.get(2)? as usize)?;
        let (tops, end) = Index::read(d, end)?;
        let (strings, end) = Index::read(d, end)?;
        let (global, _) = Index::read(d, end)?;
        let top = dict(tops.get(d, 0)?);
        let (glyphs, _) = Index::read(d, offset(&top, 17)?)?;
        let is_cid = find(&top, 0x0C1E).is_some();
        let private = |t: &[(u16, Vec<f64>)]| -> Private {
            let mut p = Private { matrix: matrix_of(t), ..Default::default() };
            let Some(&[size, at]) = find(t, 18) else { return p };
            if size < 0.0 || at < 0.0 {
                return p;
            }
            let (size, at) = (size as usize, at as usize);
            let Some(body) = d.get(at..at.saturating_add(size)) else { return p };
            let pd = dict(body);
            p.default_width = find(&pd, 20).and_then(|v| v.first().copied()).unwrap_or(0.0);
            p.nominal_width = find(&pd, 21).and_then(|v| v.first().copied()).unwrap_or(0.0);
            if let Some(o) = offset(&pd, 19) {
                p.subrs = Index::read(d, at.saturating_add(o)).map(|i| i.0).unwrap_or_default();
            }
            p
        };
        let mut fonts = Vec::new();
        let mut select = 0;
        let mut matrix = matrix_of(&top);
        if is_cid {
            let (fds, _) = Index::read(d, offset(&top, 0x0C24)?)?;
            for i in 0..fds.count.min(256) {
                fonts.push(private(&dict(fds.get(d, i)?)));
            }
            select = offset(&top, 0x0C25).unwrap_or(0);
            if matrix.is_none() && fonts.iter().any(|f| f.matrix.is_some()) {
                // The matrices are the inner fonts' alone.
                matrix = Some(Matrix::IDENTITY);
            }
        } else {
            let mut p = private(&top);
            p.matrix = None;
            fonts.push(p);
        }
        if fonts.is_empty() {
            return None;
        }
        // The charset.
        let n = glyphs.count;
        let mut charset = Vec::with_capacity(n);
        charset.push(0u16);
        match offset(&top, 15).unwrap_or(0) {
            0 if !is_cid => charset.extend(1..n.min(229) as u16),
            1 if !is_cid => charset.extend(tables::CFF_EXPERT.iter().take(n).skip(1)),
            2 if !is_cid => charset.extend(tables::CFF_EXPERT_SUBSET.iter().take(n).skip(1)),
            0..=2 => charset.extend((1..n).map(|g| g as u16)),
            at => {
                let format = *d.get(at)?;
                let mut p = at + 1;
                while charset.len() < n {
                    let Some(first) = be16(d, p) else { break };
                    p += 2;
                    let left = match format {
                        1 => {
                            p += 1;
                            d.get(p - 1).copied().unwrap_or(0) as usize
                        }
                        2 => {
                            p += 2;
                            be16(d, p - 2).unwrap_or(0) as usize
                        }
                        _ => 0,
                    };
                    for i in 0..=left {
                        if charset.len() < n {
                            charset.push(first.wrapping_add(i as u16));
                        }
                    }
                }
            }
        }
        let mut cff = Cff {
            at,
            glyphs,
            global,
            strings,
            fonts,
            select,
            charset,
            is_cid,
            encoding: [0; 256],
            matrix: matrix.unwrap_or(Matrix::scale(0.001, 0.001)),
            data: data.clone(),
        };
        if !is_cid {
            cff.read_encoding(d, offset(&top, 16).unwrap_or(0));
        }
        Some(cff)
    }

    fn read_encoding(&mut self, d: &[u8], at: usize) {
        if at <= 1 {
            // Standard. (Expert, 1, has no names of its own here: a PDF
            // font that uses it says MacExpertEncoding.)
            let names = if at == 0 { &tables::STANDARD } else { &tables::MAC_EXPERT };
            for (code, name) in names.iter().enumerate() {
                if !name.is_empty() {
                    self.encoding[code] = self.named(name).unwrap_or(0) as u16;
                }
            }
            return;
        }
        let _: Option<()> = (|| {
            let format = *d.get(at)?;
            let n = *d.get(at + 1)? as usize;
            let mut p = at + 2;
            let mut gid = 1u16;
            for _ in 0..n {
                let code = *d.get(p)?;
                p += 1;
                let left = if format & 127 == 1 {
                    p += 1;
                    *d.get(p - 1)?
                } else {
                    0
                };
                for i in 0..=left as usize {
                    if let Some(e) = self.encoding.get_mut(code as usize + i) {
                        *e = gid;
                    }
                    gid = gid.wrapping_add(1);
                }
            }
            if format & 128 != 0 {
                let n = *d.get(p)? as usize;
                for i in 0..n {
                    let (code, sid) = (*d.get(p + 1 + i * 3)?, be16(d, p + 2 + i * 3)?);
                    if let Some(g) = self.charset.iter().position(|&s| s == sid) {
                        self.encoding[code as usize] = g as u16;
                    }
                }
            }
            Some(())
        })();
    }

    fn body(&self) -> &[u8] {
        self.data.get(self.at..).unwrap_or(&[])
    }

    pub fn glyph_count(&self) -> usize {
        self.glyphs.count
    }

    fn sid_name(&self, sid: u16) -> Option<&[u8]> {
        match tables::CFF_STRINGS.get(sid as usize) {
            Some(s) => Some(s.as_bytes()),
            None => self.strings.get(self.body(), sid as usize - tables::CFF_STRINGS.len()),
        }
    }

    /// The name of glyph `gid`.
    pub fn name_of(&self, gid: u32) -> Option<&[u8]> {
        if self.is_cid {
            return None;
        }
        self.sid_name(*self.charset.get(gid as usize)?)
    }

    pub fn named(&self, name: &str) -> Option<u32> {
        if self.is_cid {
            return None;
        }
        // Its SID, then the glyph with that.
        let sid = match tables::CFF_STRINGS.iter().position(|s| *s == name) {
            Some(i) => i,
            None => (0..self.strings.count).find(|&i| self.strings.get(self.body(), i) == Some(name.as_bytes()))? + tables::CFF_STRINGS.len(),
        };
        self.charset.iter().position(|&s| s as usize == sid).map(|g| g as u32)
    }

    /// The glyph for a CID; in a font without CIDs they are glyph numbers.
    pub fn for_cid(&self, cid: u32) -> u32 {
        if !self.is_cid {
            return cid;
        }
        // Usually in order.
        if self.charset.get(cid as usize) == Some(&(cid as u16)) {
            return cid;
        }
        self.charset.iter().position(|&c| c as u32 == cid).unwrap_or(0) as u32
    }

    fn font_for(&self, gid: usize) -> &Private {
        let i = (|| {
            if self.select == 0 {
                return Some(0);
            }
            let d = self.body();
            match *d.get(self.select)? {
                0 => d.get(self.select + 1 + gid).map(|&b| b as usize),
                3 => {
                    let n = be16(d, self.select + 1)? as usize;
                    let (mut lo, mut hi) = (0, n);
                    // The last range that starts at or before `gid`.
                    while lo + 1 < hi {
                        let mid = (lo + hi) / 2;
                        if be16(d, self.select + 3 + mid * 3)? as usize <= gid { lo = mid } else { hi = mid }
                    }
                    d.get(self.select + 5 + lo * 3).map(|&b| b as usize)
                }
                _ => None,
            }
        })();
        self.fonts.get(i.unwrap_or(0)).unwrap_or(&self.fonts[0])
    }

    /// The outline and advance width, both in glyph space (`matrix` takes
    /// them to text space).
    pub fn outline(&self, gid: u32, fuel: &Fuel) -> Result<(Path, f64)> {
        let font = self.font_for(gid as usize);
        let mut m = Machine { cff: self, font, fuel, path: Path::new(), stack: Vec::with_capacity(48), x: 0.0, y: 0.0, open: false, hints: 0, width: None, done: false, part: false };
        if let Some(code) = self.glyphs.get(self.body(), gid as usize) {
            match m.run(code, 0) {
                Err(e) if e != Error::Damaged => return Err(e),
                // What could be read of a damaged one.
                _ => {}
            }
        }
        if m.open {
            m.path.close()?;
        }
        let width = m.width.map_or(font.default_width, |w| w + font.nominal_width);
        let mut path = m.path;
        if let Some(fm) = &font.matrix {
            // An inner font's own matrix comes first.
            let mut p = Path::new();
            p.append(&path, fm)?;
            path = p;
            return Ok((path, width * fm.a));
        }
        Ok((path, width))
    }
}

/// Runs a Type 2 charstring.
struct Machine<'a> {
    cff: &'a Cff,
    font: &'a Private,
    fuel: &'a Fuel,
    path: Path,
    stack: Vec<f64>,
    x: f64,
    y: f64,
    open: bool,
    hints: usize,
    width: Option<f64>,
    done: bool,
    /// Part of an accented letter.
    part: bool,
}

impl Machine<'_> {
    fn step(&mut self, dx: f64, dy: f64) -> (f64, f64) {
        self.x += dx;
        self.y += dy;
        (self.x, self.y)
    }

    fn move_by(&mut self, dx: f64, dy: f64) -> Result<()> {
        if self.open {
            self.path.close()?;
        }
        self.open = true;
        let p = self.step(dx, dy);
        self.path.move_to(p.0, p.1)
    }

    fn line(&mut self, dx: f64, dy: f64) -> Result<()> {
        let p = self.step(dx, dy);
        self.path.line_to(p.0, p.1)
    }

    fn curve(&mut self, d: [f64; 6]) -> Result<()> {
        let a = self.step(d[0], d[1]);
        let b = self.step(d[2], d[3]);
        let p = self.step(d[4], d[5]);
        self.path.curve_to(a, b, p)
    }

    /// The first operator may have the width before its own `n` operands
    /// (`even`: before an even number of them).
    fn take_width(&mut self, n: usize, even: bool) {
        if self.width.is_some() {
            return;
        }
        let extra = if even { self.stack.len() % 2 == 1 } else { self.stack.len() > n };
        self.width = if extra { Some(self.stack.remove(0)) } else { Some(self.font.default_width - self.font.nominal_width) };
    }

    fn run(&mut self, code: &[u8], depth: u32) -> Result<()> {
        if depth > MAX_CALLS {
            return Err(Error::Damaged);
        }
        let mut i = 0;
        while let Some(&b) = code.get(i) {
            i += 1;
            if self.done {
                return Ok(());
            }
            self.fuel.burn(1)?;
            let value = match b {
                28 => {
                    i += 2;
                    be16(code, i - 2).ok_or(Error::Damaged)? as i16 as f64
                }
                32..=246 => b as f64 - 139.0,
                247..=250 => {
                    i += 1;
                    (b as f64 - 247.0) * 256.0 + *code.get(i - 1).ok_or(Error::Damaged)? as f64 + 108.0
                }
                251..=254 => {
                    i += 1;
                    -(b as f64 - 251.0) * 256.0 - *code.get(i - 1).ok_or(Error::Damaged)? as f64 - 108.0
                }
                255 => {
                    i += 4;
                    be32(code, i - 4).ok_or(Error::Damaged)? as i32 as f64 / 65536.0
                }
                _ => {
                    let op = if b == 12 {
                        i += 1;
                        0x0C00 | *code.get(i - 1).ok_or(Error::Damaged)? as u16
                    } else {
                        b as u16
                    };
                    match op {
                        11 => return Ok(()),
                        10 | 29 => {
                            let index = if op == 10 { self.font.subrs } else { self.cff.global };
                            let bias = match index.count {
                                0..=1239 => 107,
                                1240..=33899 => 1131,
                                _ => 32768,
                            };
                            let n = self.stack.pop().ok_or(Error::Damaged)?.clamp(-1.0e6, 1.0e6) as i64 + bias;
                            let cff = self.cff;
                            let sub = usize::try_from(n).ok().and_then(|n| index.get(cff.body(), n)).ok_or(Error::Damaged)?;
                            self.run(sub, depth + 1)?;
                        }
                        // hintmask, cntrmask: a bit for each stem.
                        19 | 20 => {
                            self.take_width(0, true);
                            self.hints += self.stack.len() / 2;
                            self.stack.clear();
                            i += self.hints.div_ceil(8);
                        }
                        _ => self.op(op)?,
                    }
                    continue;
                }
            };
            if self.stack.len() >= MAX_STACK {
                return Err(Error::Damaged);
            }
            self.stack.push(value);
        }
        Ok(())
    }

    fn op(&mut self, op: u16) -> Result<()> {
        match op {
            // The stems: only counted.
            1 | 3 | 18 | 23 => {
                self.take_width(0, true);
                self.hints += self.stack.len() / 2;
            }
            4 | 22 => {
                self.take_width(1, false);
                let d = self.stack.last().copied().unwrap_or(0.0);
                if op == 4 { self.move_by(0.0, d)? } else { self.move_by(d, 0.0)? }
            }
            21 => {
                self.take_width(2, false);
                let n = self.stack.len();
                if n >= 2 {
                    self.move_by(self.stack[n - 2], self.stack[n - 1])?;
                }
            }
            14 => {
                // One or five operands: the first is the width.
                self.take_width(0, true);
                if self.stack.len() >= 4 && !self.part {
                    self.accent()?;
                }
                self.done = true;
            }
            _ => {
                let mut s = core::mem::take(&mut self.stack);
                let r = self.draw(op, &mut s);
                self.stack = s;
                return r;
            }
        }
        self.stack.clear();
        Ok(())
    }

    /// An old accented letter: two others, by their standard codes.
    fn accent(&mut self) -> Result<()> {
        let n = self.stack.len() - 4;
        let (dx, dy, base, mark) = (self.stack[n], self.stack[n + 1], self.stack[n + 2], self.stack[n + 3]);
        let width = self.width;
        for (code, dx, dy) in [(base, 0.0, 0.0), (mark, dx, dy)] {
            let name = tables::STANDARD.get(code as usize).copied().unwrap_or("");
            let Some(g) = self.cff.named(name).filter(|_| !name.is_empty()) else { continue };
            let Some(code) = self.cff.glyphs.get(self.cff.body(), g as usize) else { continue };
            let mut m = Machine { path: Path::new(), stack: Vec::with_capacity(48), x: dx, y: dy, open: false, hints: 0, width: None, done: false, part: true, ..*self };
            match m.run(code, 0) {
                Err(e) if e != Error::Damaged => return Err(e),
                _ => {}
            }
            if m.open {
                m.path.close()?;
            }
            let part = m.path;
            self.path.append(&part, &Matrix::IDENTITY)?;
        }
        self.width = width;
        self.open = false;
        Ok(())
    }

    fn draw(&mut self, op: u16, s: &mut Vec<f64>) -> Result<()> {
        let n = s.len();
        match op {
            5 => {
                for c in s.chunks_exact(2) {
                    self.line(c[0], c[1])?;
                }
            }
            6 | 7 => {
                let mut across = op == 6;
                for &v in s.iter() {
                    if across { self.line(v, 0.0)? } else { self.line(0.0, v)? }
                    across = !across;
                }
            }
            8 => {
                for c in s.chunks_exact(6) {
                    self.curve([c[0], c[1], c[2], c[3], c[4], c[5]])?;
                }
            }
            24 => {
                // Curves, then a line.
                let m = n.saturating_sub(2) / 6 * 6;
                for c in s[..m].chunks_exact(6) {
                    self.curve([c[0], c[1], c[2], c[3], c[4], c[5]])?;
                }
                if n >= m + 2 {
                    self.line(s[m], s[m + 1])?;
                }
            }
            25 => {
                // Lines, then a curve.
                let m = n.saturating_sub(6);
                for c in s[..m].chunks_exact(2) {
                    self.line(c[0], c[1])?;
                }
                if let Some(c) = s[m / 2 * 2..].get(..6) {
                    self.curve([c[0], c[1], c[2], c[3], c[4], c[5]])?;
                }
            }
            26 | 27 => {
                // Curves that start and end upright (26) or level (27).
                let odd = n % 4 == 1;
                let mut first = if odd { s[0] } else { 0.0 };
                for c in s[odd as usize..].chunks_exact(4) {
                    if op == 26 {
                        self.curve([first, c[0], c[1], c[2], 0.0, c[3]])?;
                    } else {
                        self.curve([c[0], first, c[1], c[2], c[3], 0.0])?;
                    }
                    first = 0.0;
                }
            }
            30 | 31 => {
                // Curves that turn between upright and level.
                let mut level = op == 31;
                let last = if n % 4 == 1 { s[n - 1] } else { 0.0 };
                let k = n / 4;
                for (i, c) in s.chunks_exact(4).enumerate() {
                    let end = if i + 1 == k { last } else { 0.0 };
                    if level {
                        self.curve([c[0], 0.0, c[1], c[2], end, c[3]])?;
                    } else {
                        self.curve([0.0, c[0], c[1], c[2], c[3], end])?;
                    }
                    level = !level;
                }
            }
            0x0C22 if n >= 7 => {
                // hflex
                self.curve([s[0], 0.0, s[1], s[2], s[3], 0.0])?;
                self.curve([s[4], 0.0, s[5], -s[2], s[6], 0.0])?;
            }
            0x0C23 if n >= 12 => {
                // flex
                self.curve([s[0], s[1], s[2], s[3], s[4], s[5]])?;
                self.curve([s[6], s[7], s[8], s[9], s[10], s[11]])?;
            }
            0x0C24 if n >= 9 => {
                // hflex1
                self.curve([s[0], s[1], s[2], s[3], s[4], 0.0])?;
                self.curve([s[5], 0.0, s[6], s[7], s[8], -(s[1] + s[3] + s[7])])?;
            }
            0x0C25 if n >= 11 => {
                // flex1
                let dx = s[0] + s[2] + s[4] + s[6] + s[8];
                let dy = s[1] + s[3] + s[5] + s[7] + s[9];
                self.curve([s[0], s[1], s[2], s[3], s[4], s[5]])?;
                let (ex, ey) = if dx.abs() > dy.abs() { (s[10], -dy) } else { (-dx, s[10]) };
                self.curve([s[6], s[7], s[8], s[9], ex, ey])?;
            }
            // Arithmetic leaves its result on the stack.
            0x0C09 | 0x0C0E | 0x0C1A if n >= 1 => {
                let v = s[n - 1];
                s[n - 1] = match op {
                    0x0C09 => v.abs(),
                    0x0C0E => -v,
                    _ => super::math::sqrt(v),
                };
                return Ok(());
            }
            0x0C0A | 0x0C0B | 0x0C0C | 0x0C18 if n >= 2 => {
                let (a, b) = (s[n - 2], s[n - 1]);
                s.truncate(n - 1);
                s[n - 2] = match op {
                    0x0C0A => a + b,
                    0x0C0B => a - b,
                    0x0C0C if b != 0.0 => a / b,
                    0x0C18 => a * b,
                    _ => 0.0,
                };
                return Ok(());
            }
            0x0C12 if n >= 1 => {
                s.truncate(n - 1);
                return Ok(());
            }
            0x0C1B if n >= 1 && n < MAX_STACK => {
                s.push(s[n - 1]);
                return Ok(());
            }
            0x0C1C if n >= 2 => {
                s.swap(n - 1, n - 2);
                return Ok(());
            }
            _ => {}
        }
        s.clear();
        Ok(())
    }
}
