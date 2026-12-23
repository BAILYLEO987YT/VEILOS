//! Type 1 fonts: the PostScript program is searched for the few things that
//! matter (matrix, encoding, subroutines, glyphs) rather than run, and the
//! glyphs' charstrings are.

use alloc::collections::BTreeMap;
use alloc::vec::Vec;

use super::document::find;
use super::limits::{Error, Fuel, Grow, Result};
use super::math::Matrix;
use super::object::{hex_digit, is_space, Item, Obj, Parser};
use super::path::Path;
use super::tables;

const MAX_CALLS: u32 = 10;

pub struct Type1 {
    glyphs: BTreeMap<Vec<u8>, Vec<u8>>,
    subrs: Vec<Vec<u8>>,
    /// The font's own encoding, where it isn't the standard one.
    pub encoding: Option<Vec<Vec<u8>>>,
    pub matrix: Matrix,
}

fn decrypt(d: &[u8], mut r: u16, skip: usize) -> Result<Vec<u8>> {
    let mut v = super::limits::room_for(d.len())?;
    for &c in d {
        v.push(c ^ (r >> 8) as u8);
        r = (c as u16).wrapping_add(r).wrapping_mul(52845).wrapping_add(22719);
    }
    v.drain(..skip.min(d.len()));
    Ok(v)
}

/// A .pfb file's segments joined (PDFs shouldn't have them, some do).
fn without_segments(d: &[u8]) -> Result<Vec<u8>> {
    let mut v = Vec::new();
    let mut i = 0;
    while let Some(&[0x80, kind, a, b, c, e]) = d.get(i..i + 6).and_then(|s| <&[u8; 6]>::try_from(s).ok()) {
        if kind == 3 {
            break;
        }
        let len = u32::from_le_bytes([a, b, c, e]) as usize;
        i += 6;
        v.add_all(&d[i..i.saturating_add(len).min(d.len())])?;
        i = i.saturating_add(len);
        if i >= d.len() {
            break;
        }
    }
    Ok(v)
}

impl Type1 {
    pub fn parse(data: &[u8], fuel: &Fuel) -> Result<Type1> {
        fuel.burn(data.len() / 2)?;
        let joined;
        let data = if data.first() == Some(&0x80) {
            joined = without_segments(data)?;
            &joined[..]
        } else {
            data
        };
        let at = find(data, b"eexec").ok_or(Error::Damaged)?;
        let (clear, rest) = (&data[..at], &data[at + 5..]);
        let skip = rest.iter().take(4).take_while(|&&b| is_space(b)).count();
        let rest = &rest[skip..];
        // Binary, or hexadecimal digits.
        let private = if rest.len() >= 4 && rest[..4].iter().all(|&b| hex_digit(b).is_some()) {
            let mut bin = super::limits::room_for(rest.len() / 2 + 1)?;
            let mut high = None;
            for &b in rest {
                let Some(d) = hex_digit(b) else {
                    if is_space(b) {
                        continue;
                    }
                    break;
                };
                match high.take() {
                    None => high = Some(d),
                    Some(h) => bin.push(h << 4 | d),
                }
            }
            decrypt(&bin, 55665, 4)?
        } else {
            decrypt(rest, 55665, 4)?
        };

        let matrix = find(clear, b"/FontMatrix").and_then(|i| {
            let mut p = Parser::content(&clear[i + 11..], fuel);
            let o = p.object().ok()?;
            let v: Vec<f64> = o.array()?.iter().filter_map(|o| o.num()).collect();
            let m = Matrix::new(*v.first()?, *v.get(1)?, *v.get(2)?, *v.get(3)?, *v.get(4)?, *v.get(5)?);
            (m.is_finite() && m.det().abs() > 1.0e-12).then_some(m)
        });
        let encoding = Self::read_encoding(clear, fuel)?;

        let mut p = Parser::content(&private, fuel);
        let mut len_iv = 4usize;
        let mut subrs: Vec<Vec<u8>> = Vec::new();
        let mut glyphs = BTreeMap::new();
        // The words, looking for "/lenIV n", "dup i n RD <n bytes>" and
        // "/name n RD <n bytes>".
        let mut in_glyphs = false;
        let mut recent: [Obj; 3] = [Obj::Null, Obj::Null, Obj::Null];
        loop {
            match p.item() {
                Ok(Item::End) => break,
                Err(e) if e != Error::Damaged => return Err(e),
                Err(_) => break,
                Ok(Item::Obj(o)) => {
                    if o.is_name(b"CharStrings") {
                        in_glyphs = true;
                    } else if o.is_name(b"lenIV") {
                        len_iv = p.object()?.int().unwrap_or(4).clamp(0, 64) as usize;
                    }
                    recent.rotate_left(1);
                    recent[2] = o;
                }
                Ok(Item::Word(b"RD" | b"-|")) => {
                    let n = recent[2].int().and_then(|n| usize::try_from(n).ok()).unwrap_or(0);
                    // One space, then the bytes.
                    let from = p.pos + 1;
                    let Some(body) = private.get(from..from.saturating_add(n)) else { break };
                    p.pos = from + n;
                    let code = decrypt(body, 4330, len_iv)?;
                    match (&recent[1], in_glyphs) {
                        (Obj::Name(name), true) => {
                            if glyphs.len() < 65536 && !glyphs.contains_key(&name[..]) {
                                glyphs.insert(name.to_vec(), code);
                            }
                        }
                        (Obj::Int(i), false) if (0..65536).contains(i) => {
                            let i = *i as usize;
                            while subrs.len() <= i {
                                subrs.add(Vec::new())?;
                            }
                            subrs[i] = code;
                        }
                        _ => {}
                    }
                }
                Ok(Item::Word(_)) => {}
            }
        }
        if glyphs.is_empty() {
            return Err(Error::Damaged);
        }
        Ok(Type1 { glyphs, subrs, encoding, matrix: matrix.unwrap_or(Matrix::scale(0.001, 0.001)) })
    }

    /// "/Encoding StandardEncoding def", or "dup 65 /A put" for each code.
    fn read_encoding(clear: &[u8], fuel: &Fuel) -> Result<Option<Vec<Vec<u8>>>> {
        let Some(i) = find(clear, b"/Encoding") else { return Ok(None) };
        let mut p = Parser::content(&clear[i + 9..], fuel);
        if p.accept(b"StandardEncoding") {
            return Ok(None);
        }
        let mut v: Vec<Vec<u8>> = alloc::vec![Vec::new(); 256];
        let mut code = None;
        loop {
            match p.item() {
                Ok(Item::Obj(Obj::Int(n))) => code = usize::try_from(n).ok(),
                Ok(Item::Obj(Obj::Name(n))) => {
                    if let Some(slot) = code.take().and_then(|c| v.get_mut(c)) {
                        *slot = n.to_vec();
                    }
                }
                Ok(Item::Word(b"def" | b"readonly") | Item::End) => break,
                Ok(_) => {}
                Err(Error::Damaged) => break,
                Err(e) => return Err(e),
            }
        }
        Ok(Some(v))
    }

    pub fn has(&self, name: &[u8]) -> bool {
        self.glyphs.contains_key(name)
    }

    /// The outline and advance width of the glyph called `name`.
    pub fn outline(&self, name: &[u8], fuel: &Fuel) -> Result<(Path, f64)> {
        let mut m = Machine { font: self, fuel, path: Path::new(), stack: Vec::with_capacity(32), ps: Vec::new(), x: 0.0, y: 0.0, open: false, side: 0.0, width: 0.0, flex: None, done: false, part: false };
        if let Some(code) = self.glyphs.get(name) {
            match m.run(code, 0) {
                Err(e) if e != Error::Damaged => return Err(e),
                _ => {}
            }
        }
        if m.open {
            m.path.close()?;
        }
        Ok((m.path, m.width))
    }
}

/// Runs a Type 1 charstring.
struct Machine<'a> {
    font: &'a Type1,
    fuel: &'a Fuel,
    path: Path,
    stack: Vec<f64>,
    /// What an OtherSubr left for `pop`.
    ps: Vec<f64>,
    x: f64,
    y: f64,
    open: bool,
    /// The left side bearing.
    side: f64,
    width: f64,
    /// The points of a flex being collected.
    flex: Option<Vec<(f64, f64)>>,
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
        let p = self.step(dx, dy);
        if let Some(f) = &mut self.flex {
            if f.len() < 16 {
                f.push(p);
            }
            return Ok(());
        }
        if self.open {
            self.path.close()?;
        }
        self.open = true;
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

    fn run(&mut self, code: &[u8], depth: u32) -> Result<()> {
        if depth > MAX_CALLS {
            return Err(Error::Damaged);
        }
        let font = self.font;
        let mut i = 0;
        while let Some(&b) = code.get(i) {
            i += 1;
            if self.done {
                return Ok(());
            }
            self.fuel.burn(1)?;
            let next = |i: usize| code.get(i).copied().ok_or(Error::Damaged);
            let value = match b {
                32..=246 => b as f64 - 139.0,
                247..=250 => {
                    i += 1;
                    (b as f64 - 247.0) * 256.0 + next(i - 1)? as f64 + 108.0
                }
                251..=254 => {
                    i += 1;
                    -(b as f64 - 251.0) * 256.0 - next(i - 1)? as f64 - 108.0
                }
                255 => {
                    i += 4;
                    super::truetype::be32(code, i - 4).ok_or(Error::Damaged)? as i32 as f64
                }
                10 => {
                    let n = self.stack.pop().ok_or(Error::Damaged)?;
                    let sub = font.subrs.get(if n >= 0.0 { n as usize } else { usize::MAX }).ok_or(Error::Damaged)?;
                    self.run(sub, depth + 1)?;
                    continue;
                }
                11 => return Ok(()),
                12 => {
                    i += 1;
                    self.escape(next(i - 1)?)?;
                    continue;
                }
                _ => {
                    self.op(b)?;
                    self.stack.clear();
                    continue;
                }
            };
            if self.stack.len() >= 64 {
                return Err(Error::Damaged);
            }
            self.stack.push(value);
        }
        Ok(())
    }

    fn op(&mut self, op: u8) -> Result<()> {
        let mut a = [0.0f64; 6];
        for (a, s) in a.iter_mut().zip(&self.stack) {
            *a = *s;
        }
        match op {
            4 => self.move_by(0.0, a[0]),
            5 => self.line(a[0], a[1]),
            6 => self.line(a[0], 0.0),
            7 => self.line(0.0, a[0]),
            8 => self.curve(a),
            9 => {
                self.open = false;
                self.path.close()
            }
            13 => {
                self.start(a[0], 0.0, a[1]);
                Ok(())
            }
            14 => {
                self.done = true;
                Ok(())
            }
            21 => self.move_by(a[0], a[1]),
            22 => self.move_by(a[0], 0.0),
            30 => self.curve([0.0, a[0], a[1], a[2], a[3], 0.0]),
            31 => self.curve([a[0], 0.0, a[1], a[2], 0.0, a[3]]),
            _ => Ok(()),
        }
    }

    fn start(&mut self, sx: f64, sy: f64, width: f64) {
        self.side = sx;
        self.width = width;
        // A part of an accented letter starts where it was put.
        if self.part {
            self.x += sx;
            self.y += sy;
        } else {
            (self.x, self.y) = (sx, sy);
        }
    }

    fn escape(&mut self, op: u8) -> Result<()> {
        let n = self.stack.len();
        match op {
            6 if n >= 5 => {
                // seac: a letter and an accent, by their standard codes.
                let s = &self.stack[n - 5..];
                let (asb, dx, dy, base, mark) = (s[0], s[1], s[2], s[3], s[4]);
                let (side, width) = (self.side, self.width);
                if !self.part {
                    for (code, x, y) in [(base, 0.0, 0.0), (mark, side - asb + dx, dy)] {
                        let name = tables::STANDARD.get(code as usize).copied().unwrap_or("");
                        let font = self.font;
                        let Some(code) = font.glyphs.get(name.as_bytes()) else { continue };
                        let mut m = Machine { font, fuel: self.fuel, path: Path::new(), stack: Vec::with_capacity(32), ps: Vec::new(), x, y, open: false, side: 0.0, width: 0.0, flex: None, done: false, part: true };
                        match m.run(code, 1) {
                            Err(e) if e != Error::Damaged => return Err(e),
                            _ => {}
                        }
                        if m.open {
                            m.path.close()?;
                        }
                        let part = m.path;
                        self.path.append(&part, &Matrix::IDENTITY)?;
                    }
                }
                self.width = width;
                self.open = false;
                self.done = true;
            }
            7 if n >= 4 => {
                let (sx, sy, w) = (self.stack[0], self.stack[1], self.stack[2]);
                self.start(sx, sy, w);
            }
            12 if n >= 2 => {
                let b = self.stack.pop().unwrap_or(1.0);
                self.stack[n - 2] /= if b == 0.0 { 1.0 } else { b };
                return Ok(());
            }
            16 if n >= 2 => {
                let which = self.stack.pop().unwrap_or(0.0) as i64;
                let count = (self.stack.pop().unwrap_or(0.0).max(0.0) as usize).min(self.stack.len());
                let args = self.stack.split_off(self.stack.len() - count);
                self.ps.clear();
                match which {
                    1 => self.flex = Some(Vec::new()),
                    2 => {}
                    0 => {
                        // Seven points: a reference, then two curves.
                        if let Some(&[_, a, b, c, d, e, f]) = self.flex.take().as_deref() {
                            self.path.curve_to(a, b, c)?;
                            self.path.curve_to(d, e, f)?;
                            (self.x, self.y) = f;
                        }
                        self.ps.extend([self.y, self.x]);
                    }
                    _ => self.ps.extend(args.iter().rev()),
                }
                return Ok(());
            }
            17 => {
                let v = self.ps.pop().unwrap_or(0.0);
                if n < 64 {
                    self.stack.push(v);
                }
                return Ok(());
            }
            // setcurrentpoint, after a flex: it's there already.
            _ => {}
        }
        self.stack.clear();
        Ok(())
    }
}
