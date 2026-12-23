//! TrueType fonts as PDFs embed them. The system's own engine (gfx/font.rs)
//! wants a whole font, with a Unicode `cmap`; an embedded one is a subset
//! that often has no `cmap` at all, or one with the font's own codes, so
//! this reads just what drawing needs and gives access to each `cmap`.

use alloc::sync::Arc;
use alloc::vec::Vec;

use super::limits::{Error, Fuel, Result};
use super::path::Path;

const MAX_POINTS: usize = 20_000;
const MAX_DEPTH: u32 = 6;
const MAX_PARTS: u32 = 128;

pub fn be16(d: &[u8], o: usize) -> Option<u16> {
    let b = d.get(o..o.checked_add(2)?)?;
    Some(u16::from_be_bytes([b[0], b[1]]))
}

fn be16s(d: &[u8], o: usize) -> Option<i16> {
    be16(d, o).map(|v| v as i16)
}

pub fn be32(d: &[u8], o: usize) -> Option<u32> {
    let b = d.get(o..o.checked_add(4)?)?;
    Some(u32::from_be_bytes([b[0], b[1], b[2], b[3]]))
}

#[derive(Clone, Copy)]
struct Cmap {
    platform: u16,
    encoding: u16,
    at: usize,
}

pub struct TrueType {
    data: Arc<Vec<u8>>,
    pub units: f64,
    pub glyphs: u32,
    long_loca: bool,
    loca: (usize, usize),
    glyf: (usize, usize),
    hmtx: (usize, usize),
    metrics: u32,
    cmaps: Vec<Cmap>,
    /// The `post` table's glyph names: (string offset, length) by glyph,
    /// or a standard Macintosh name's index.
    post: Option<(usize, usize)>,
}

/// Table `tag` of the font at `base`: where it is (its length cut to the
/// data there is).
pub fn table(d: &[u8], base: usize, tag: &[u8; 4]) -> Option<(usize, usize)> {
    let n = be16(d, base.checked_add(4)?)? as usize;
    for i in 0..n.min(256) {
        let r = base + 12 + i * 16;
        if d.get(r..r + 4)? == tag {
            let (at, len) = (be32(d, r + 8)? as usize, be32(d, r + 12)? as usize);
            return (at < d.len()).then(|| (at, len.min(d.len() - at)));
        }
    }
    None
}

/// Where the first font of the file starts.
pub fn font_base(d: &[u8]) -> Option<usize> {
    if d.starts_with(b"ttcf") { be32(d, 12).map(|v| v as usize) } else { Some(0) }
}

impl TrueType {
    pub fn parse(data: Arc<Vec<u8>>) -> Result<TrueType> {
        Self::read(data).ok_or(Error::Damaged)
    }

    fn read(data: Arc<Vec<u8>>) -> Option<TrueType> {
        let d = &data[..];
        let base = font_base(d)?;
        if !matches!(be32(d, base)?, 0x0001_0000 | 0x7472_7565 | 0x4F54_544F | 0x0002_0000) {
            return None;
        }
        let head = table(d, base, b"head")?;
        let (loca, glyf) = (table(d, base, b"loca")?, table(d, base, b"glyf")?);
        let units = be16(d, head.0 + 18).filter(|u| (16..=32768).contains(u)).unwrap_or(1000);
        let long_loca = be16(d, head.0 + 50)? != 0;
        let in_loca = (loca.1 / if long_loca { 4 } else { 2 }).saturating_sub(1) as u32;
        let glyphs = match table(d, base, b"maxp").and_then(|m| be16(d, m.0 + 4)) {
            Some(n) => (n as u32).min(in_loca),
            None => in_loca,
        };
        let hmtx = table(d, base, b"hmtx").unwrap_or((0, 0));
        let metrics = table(d, base, b"hhea").and_then(|h| be16(d, h.0 + 34)).unwrap_or(0) as u32;
        let mut cmaps = Vec::new();
        if let Some((at, _)) = table(d, base, b"cmap") {
            for i in 0..be16(d, at + 2).unwrap_or(0).min(64) as usize {
                let r = at + 4 + i * 8;
                let (Some(platform), Some(encoding), Some(off)) = (be16(d, r), be16(d, r + 2), be32(d, r + 4)) else { break };
                cmaps.push(Cmap { platform, encoding, at: at.saturating_add(off as usize) });
            }
        }
        let post = table(d, base, b"post").filter(|p| be32(d, p.0) == Some(0x0002_0000));
        Some(TrueType { units: units as f64, glyphs, long_loca, loca, glyf, hmtx, metrics, cmaps, post, data })
    }

    pub fn has_cmap(&self, platform: u16, encoding: u16) -> bool {
        self.cmaps.iter().any(|c| c.platform == platform && c.encoding == encoding)
    }

    /// The glyph for `code` in one `cmap`; 0 if none.
    pub fn lookup(&self, platform: u16, encoding: u16, code: u32) -> u32 {
        let Some(c) = self.cmaps.iter().find(|c| c.platform == platform && c.encoding == encoding) else { return 0 };
        self.lookup_at(c.at, code).unwrap_or(0)
    }

    /// The glyph for a Unicode character.
    pub fn unicode(&self, ch: char) -> u32 {
        for (p, e) in [(3, 10), (0, 6), (0, 4), (3, 1), (0, 3), (0, 2), (0, 1), (0, 0)] {
            let g = self.lookup(p, e, ch as u32);
            if g != 0 {
                return g;
            }
        }
        0
    }

    fn lookup_at(&self, at: usize, code: u32) -> Option<u32> {
        let d = &self.data[..];
        match be16(d, at)? {
            0 => d.get(at + 6 + usize::try_from(code).ok().filter(|&c| c < 256)?).map(|&g| g as u32),
            4 => {
                let code = u16::try_from(code).ok()?;
                let n = be16(d, at + 6)? as usize / 2;
                // The first segment that ends at or after `code`.
                let (mut lo, mut hi) = (0, n);
                while lo < hi {
                    let mid = (lo + hi) / 2;
                    if be16(d, at + 14 + mid * 2)? < code { lo = mid + 1 } else { hi = mid }
                }
                if lo >= n {
                    return None;
                }
                let starts = at + 16 + n * 2;
                let start = be16(d, starts + lo * 2)?;
                if code < start {
                    return None;
                }
                let delta = be16(d, starts + (n + lo) * 2)?;
                let slot = starts + (2 * n + lo) * 2;
                let range = be16(d, slot)?;
                let g = if range == 0 || range == 0xFFFF {
                    code.wrapping_add(delta)
                } else {
                    match be16(d, slot + range as usize + (code - start) as usize * 2)? {
                        0 => 0,
                        g => g.wrapping_add(delta),
                    }
                };
                Some(g as u32)
            }
            6 => {
                let first = be16(d, at + 6)? as u32;
                let i = code.checked_sub(first).filter(|&i| i < be16(d, at + 8).unwrap_or(0) as u32)?;
                be16(d, at + 10 + i as usize * 2).map(|g| g as u32)
            }
            12 => {
                let (mut lo, mut hi) = (0usize, be32(d, at + 12)? as usize);
                while lo < hi {
                    let mid = (lo + hi) / 2;
                    let r = at.checked_add(16)?.checked_add(mid.checked_mul(12)?)?;
                    let (first, last) = (be32(d, r)?, be32(d, r + 4)?);
                    if code < first {
                        hi = mid;
                    } else if code > last {
                        lo = mid + 1;
                    } else {
                        return be32(d, r + 8)?.checked_add(code - first).filter(|&g| g < 65536);
                    }
                }
                None
            }
            _ => None,
        }
    }

    /// The glyph named `name` in the `post` table.
    pub fn named(&self, name: &str) -> Option<u32> {
        let (at, len) = self.post?;
        let d = self.data.get(at..at + len)?;
        let n = be16(d, 32)? as usize;
        // The names, in order; an index of 258 and up is into them.
        let mut names = 34 + n * 2;
        let mut which = None;
        let mut i = 0u32;
        while let Some(&l) = d.get(names) {
            if d.get(names + 1..names + 1 + l as usize)? == name.as_bytes() {
                which = Some(258 + i);
                break;
            }
            names += 1 + l as usize;
            i += 1;
        }
        let which = which.or_else(|| MAC_GLYPHS.split(' ').position(|m| m == name).map(|i| i as u32))?;
        (0..n).find(|&g| be16(d, 34 + g * 2) == Some(which as u16)).map(|g| g as u32)
    }

    /// The advance width, in font units.
    pub fn advance(&self, gid: u32) -> Option<f64> {
        if self.metrics == 0 {
            return None;
        }
        let i = gid.min(self.metrics - 1) as usize * 4;
        if i + 2 > self.hmtx.1 {
            return None;
        }
        be16(&self.data, self.hmtx.0 + i).map(|w| w as f64)
    }

    /// The outline, in font units.
    pub fn outline(&self, gid: u32, fuel: &Fuel) -> Result<Path> {
        let mut pts = Vec::new();
        let mut ends = Vec::new();
        let mut parts = MAX_PARTS;
        // Damaged: what could be read of it.
        let _ = self.glyph(gid, 0, &mut parts, &mut pts, &mut ends);
        fuel.burn(pts.len() * 2 + 8)?;
        contours(&pts, &ends)
    }

    fn glyph(&self, gid: u32, depth: u32, parts: &mut u32, pts: &mut Vec<Point>, ends: &mut Vec<usize>) -> Option<()> {
        if gid >= self.glyphs || depth > MAX_DEPTH {
            return None;
        }
        let d = &self.data[..];
        let g = gid as usize;
        let (a, b) = if self.long_loca {
            (be32(d, self.loca.0 + g * 4)? as usize, be32(d, self.loca.0 + g * 4 + 4)? as usize)
        } else {
            (be16(d, self.loca.0 + g * 2)? as usize * 2, be16(d, self.loca.0 + g * 2 + 2)? as usize * 2)
        };
        let glyf = d.get(self.glyf.0..self.glyf.0 + self.glyf.1)?;
        let d = glyf.get(a..b.min(glyf.len()))?;
        if d.is_empty() {
            return Some(());
        }
        let n = be16s(d, 0)?;
        if n >= 0 { simple(d, n as usize, pts, ends) } else { self.composite(d, depth, parts, pts, ends) }
    }

    fn composite(&self, d: &[u8], depth: u32, parts: &mut u32, pts: &mut Vec<Point>, ends: &mut Vec<usize>) -> Option<()> {
        let mut p = 10;
        loop {
            *parts = parts.checked_sub(1)?;
            let flags = be16(d, p)?;
            let gid = be16(d, p + 2)? as u32;
            p += 4;
            let (a1, a2) = if flags & 1 != 0 {
                p += 4;
                (be16(d, p - 4)? as i32, be16(d, p - 2)? as i32)
            } else {
                p += 2;
                (*d.get(p - 2)? as i32, *d.get(p - 1)? as i32)
            };
            let f = |o: usize| be16s(d, o).map(|v| v as f32 / 16384.0);
            let (mut xx, mut xy, mut yx, mut yy) = (1.0f32, 0.0f32, 0.0f32, 1.0f32);
            if flags & 8 != 0 {
                xx = f(p)?;
                yy = xx;
                p += 2;
            } else if flags & 0x40 != 0 {
                (xx, yy) = (f(p)?, f(p + 2)?);
                p += 4;
            } else if flags & 0x80 != 0 {
                (xx, xy, yx, yy) = (f(p)?, f(p + 2)?, f(p + 4)?, f(p + 6)?);
                p += 8;
            }
            let first = pts.len();
            self.glyph(gid, depth + 1, parts, pts, ends)?;
            for q in &mut pts[first..] {
                (q.x, q.y) = (xx * q.x + yx * q.y, xy * q.x + yy * q.y);
            }
            let (dx, dy) = if flags & 2 != 0 {
                // An offset.
                if flags & 1 != 0 { (a1 as u16 as i16 as f32, a2 as u16 as i16 as f32) } else { (a1 as u8 as i8 as f32, a2 as u8 as i8 as f32) }
            } else {
                // Point a2 of this part goes on point a1 of those before.
                match (pts.get(a1 as usize).copied(), pts.get(first + a2 as usize).copied()) {
                    (Some(to), Some(from)) if (a1 as usize) < first => (to.x - from.x, to.y - from.y),
                    _ => (0.0, 0.0),
                }
            };
            for q in &mut pts[first..] {
                q.x += dx;
                q.y += dy;
            }
            if flags & 0x20 == 0 {
                return Some(());
            }
        }
    }
}

#[derive(Clone, Copy)]
struct Point {
    x: f32,
    y: f32,
    on: bool,
}

fn simple(d: &[u8], n: usize, pts: &mut Vec<Point>, ends: &mut Vec<usize>) -> Option<()> {
    if n == 0 {
        return Some(());
    }
    let base = pts.len();
    let count = be16(d, 10 + (n - 1) * 2)? as usize + 1;
    if base + count > MAX_POINTS {
        return None;
    }
    let mut last = 0;
    let first_end = ends.len();
    for i in 0..n {
        let e = be16(d, 10 + i * 2)? as usize;
        if e >= count || (i > 0 && e < last) {
            ends.truncate(first_end);
            return None;
        }
        last = e;
        ends.push(base + e);
    }
    let r = (|| {
        let mut p = 10 + n * 2;
        p += 2 + be16(d, p)? as usize;
        let mut flags = Vec::with_capacity(count);
        while flags.len() < count {
            let f = *d.get(p)?;
            p += 1;
            flags.push(f);
            if f & 8 != 0 {
                for _ in 0..*d.get(p)? {
                    if flags.len() < count {
                        flags.push(f);
                    }
                }
                p += 1;
            }
        }
        let mut axis = |short: u8, same: u8, p: &mut usize| -> Option<Vec<i32>> {
            let mut v = 0i32;
            let mut out = Vec::with_capacity(count);
            for &f in &flags {
                if f & short != 0 {
                    let b = *d.get(*p)? as i32;
                    *p += 1;
                    v += if f & same != 0 { b } else { -b };
                } else if f & same == 0 {
                    v += be16s(d, *p)? as i32;
                    *p += 2;
                }
                out.push(v);
            }
            Some(out)
        };
        let xs = axis(2, 16, &mut p)?;
        let ys = axis(4, 32, &mut p)?;
        for i in 0..count {
            pts.push(Point { x: xs[i] as f32, y: ys[i] as f32, on: flags[i] & 1 != 0 });
        }
        Some(())
    })();
    if r.is_none() {
        ends.truncate(first_end);
    }
    r
}

/// Points (with the implied ones between two off the curve) as a path.
fn contours(pts: &[Point], ends: &[usize]) -> Result<Path> {
    let mut path = Path::new();
    let mut start = 0;
    for &e in ends {
        let Some(c) = pts.get(start..=e) else { break };
        start = e + 1;
        if c.len() < 2 {
            continue;
        }
        let at = |p: &Point| (p.x as f64, p.y as f64);
        let mid = |a: (f64, f64), b: (f64, f64)| ((a.0 + b.0) / 2.0, (a.1 + b.1) / 2.0);
        let n = c.len();
        // Start on the curve.
        let (first, from) = match c.iter().position(|p| p.on) {
            Some(i) => (at(&c[i]), i + 1),
            None => (mid(at(&c[0]), at(&c[n - 1])), 0),
        };
        let steps = if from == 0 { n } else { n - 1 };
        path.move_to(first.0, first.1)?;
        let mut cur = first;
        let mut ctrl: Option<(f64, f64)> = None;
        for k in 0..steps {
            let p = &c[(from + k) % n];
            let q = at(p);
            match (ctrl, p.on) {
                (None, true) => {
                    path.line_to(q.0, q.1)?;
                    cur = q;
                }
                (None, false) => ctrl = Some(q),
                (Some(k), true) => {
                    path.quad_to(cur, k, q)?;
                    cur = q;
                    ctrl = None;
                }
                (Some(k), false) => {
                    let m = mid(k, q);
                    path.quad_to(cur, k, m)?;
                    cur = m;
                    ctrl = Some(q);
                }
            }
        }
        if let Some(k) = ctrl {
            path.quad_to(cur, k, first)?;
        }
        path.close()?;
    }
    Ok(path)
}

/// The 258 glyph names of the standard Macintosh order.
const MAC_GLYPHS: &str = "\
    .notdef .null nonmarkingreturn space exclam quotedbl numbersign dollar percent ampersand quotesingle parenleft \
    parenright asterisk plus comma hyphen period slash zero one two three four five six seven eight nine colon \
    semicolon less equal greater question at A B C D E F G H I J K L M N O P Q R S T U V W X Y Z bracketleft \
    backslash bracketright asciicircum underscore grave a b c d e f g h i j k l m n o p q r s t u v w x y z \
    braceleft bar braceright asciitilde Adieresis Aring Ccedilla Eacute Ntilde Odieresis Udieresis aacute agrave \
    acircumflex adieresis atilde aring ccedilla eacute egrave ecircumflex edieresis iacute igrave icircumflex \
    idieresis ntilde oacute ograve ocircumflex odieresis otilde uacute ugrave ucircumflex udieresis dagger degree \
    cent sterling section bullet paragraph germandbls registered copyright trademark acute dieresis notequal AE \
    Oslash infinity plusminus lessequal greaterequal yen mu partialdiff summation product pi integral ordfeminine \
    ordmasculine Omega ae oslash questiondown exclamdown logicalnot radical florin approxequal Delta guillemotleft \
    guillemotright ellipsis nonbreakingspace Agrave Atilde Otilde OE oe endash emdash quotedblleft quotedblright \
    quoteleft quoteright divide lozenge ydieresis Ydieresis fraction currency guilsinglleft guilsinglright fi fl \
    daggerdbl periodcentered quotesinglbase quotedblbase perthousand Acircumflex Ecircumflex Aacute Edieresis \
    Egrave Iacute Icircumflex Idieresis Igrave Oacute Ocircumflex apple Ograve Uacute Ucircumflex Ugrave dotlessi \
    circumflex tilde macron breve dotaccent ring cedilla hungarumlaut ogonek caron Lslash lslash Scaron scaron \
    Zcaron zcaron brokenbar Eth eth Yacute yacute Thorn thorn minus multiply onesuperior twosuperior threesuperior \
    onehalf onequarter threequarters franc Gbreve gbreve Idotaccent Scedilla scedilla Cacute cacute Ccaron ccaron \
    dcroat";
