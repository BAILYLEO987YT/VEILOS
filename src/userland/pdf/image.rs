//! Pictures: samples to pixels, with their masks, made no bigger than they
//! will be drawn (each pixel the average of what it covers, so a scan stays
//! readable zoomed out).

use alloc::sync::Arc;
use alloc::vec::Vec;

use super::canvas::mul;
use super::color::{Rgb, Space};
use super::document::{Document, Tail};
use super::filters;
use super::limits::{filled, room_for, Error, Result};
use super::math::{self, Matrix};
use super::object::{Dict, Obj, Stream};

/// A picture ready to draw: premultiplied pixels, or for a stencil just
/// alpha (0xAA000000), to be painted in the current colour.
pub struct Picture {
    pub w: usize,
    pub h: usize,
    pub px: Vec<u32>,
    pub stencil: bool,
}

/// Samples as stored: `comps` to a pixel, `bits` each, rows padded to bytes.
struct Samples {
    w: usize,
    h: usize,
    comps: usize,
    bits: usize,
    row: usize,
    data: Vec<u8>,
}

impl Samples {
    /// Row `y`'s samples as 8 or 16 bit numbers; missing data is 0.
    fn read_row(&self, y: usize, out: &mut [u16]) {
        let row = self.data.get(y * self.row..).unwrap_or(&[]);
        let row = &row[..row.len().min(self.row)];
        match self.bits {
            8 => {
                let n = out.len().min(row.len());
                for (o, &b) in out.iter_mut().zip(row) {
                    *o = b as u16;
                }
                out[n..].fill(0);
            }
            16 => {
                for (i, o) in out.iter_mut().enumerate() {
                    *o = u16::from_be_bytes([row.get(i * 2).copied().unwrap_or(0), row.get(i * 2 + 1).copied().unwrap_or(0)]);
                }
            }
            bits => {
                let mask = (1u16 << bits) - 1;
                for (i, o) in out.iter_mut().enumerate() {
                    let at = i * bits;
                    *o = row.get(at / 8).copied().unwrap_or(0) as u16 >> (8 - bits - at % 8) & mask;
                }
            }
        }
    }
}

/// How to turn a row's samples into colours.
enum Convert {
    /// One component: a colour for each value.
    Table(Vec<Rgb>),
    /// 8-bit RGB as it is.
    Plain,
    /// 8-bit CMYK, `true` where stored the other way round.
    Cmyk(bool),
    /// Anything else.
    Each(Arc<Space>, Vec<[f64; 2]>, f64),
}

fn dims(doc: &Document, d: &Dict) -> Result<(usize, usize)> {
    let get = |a: &[u8], b: &[u8]| -> Result<usize> {
        let v = doc.resolve(d.get2(a, b))?.int().unwrap_or(0);
        usize::try_from(v).ok().filter(|v| (1..=65535).contains(v)).ok_or(Error::Damaged)
    };
    Ok((get(b"Width", b"W")?, get(b"Height", b"H")?))
}

fn decode_pairs(doc: &Document, d: &Dict) -> Result<Vec<[f64; 2]>> {
    Ok(doc.numbers(d.get2(b"Decode", b"D"))?.unwrap_or_default().chunks_exact(2).map(|c| [c[0], c[1]]).collect())
}

/// The samples of `s`. `comps`: how many a pixel should have (None: what a
/// JPEG has).
fn samples(doc: &Document, s: &Stream, comps: Option<usize>, bits: usize) -> Result<Samples> {
    let (w, h) = dims(doc, &s.dict)?;
    let (data, tail) = doc.decode_image(s)?;
    match tail {
        Some(Tail::Jpeg(transform)) => {
            let j = filters::jpeg(&data, transform, doc.limits.image, &doc.fuel)?;
            Ok(Samples { w: j.w, h: j.h, comps: j.comps, bits: 8, row: j.w * j.comps, data: j.px })
        }
        Some(Tail::Other(name)) => Err(Error::Unsupported(name)),
        None => {
            let comps = comps.ok_or(Error::Damaged)?;
            let row = (w * comps * bits).div_ceil(8);
            Ok(Samples { w, h, comps, bits, row, data })
        }
    }
}

/// A mask's values, 0 to 255: a soft mask's grey, or a stencil's.
struct Alpha {
    s: Samples,
    table: Vec<u8>,
}

impl Alpha {
    fn soft(doc: &Document, s: &Stream) -> Result<Alpha> {
        let bits = doc.get(&s.dict, b"BitsPerComponent")?.int().unwrap_or(8);
        let bits = if matches!(bits, 1 | 2 | 4 | 8 | 16) { bits as usize } else { 8 };
        let samples = samples(doc, s, Some(1), bits)?;
        let decode = decode_pairs(doc, &s.dict)?.first().copied().unwrap_or([0.0, 1.0]);
        let n = 1usize << samples.bits.min(8);
        let table = (0..n).map(|i| super::color::byte(decode[0] + (decode[1] - decode[0]) * i as f64 / (n - 1) as f64)).collect();
        Ok(Alpha { s: samples, table })
    }

    /// `paint`: what a sample of 0 is (1 is the other).
    fn stencil(doc: &Document, s: &Stream) -> Result<Alpha> {
        let samples = samples(doc, s, Some(1), 1)?;
        let inverted = decode_pairs(doc, &s.dict)?.first().is_some_and(|d| d[0] > d[1]);
        let n = 1usize << samples.bits.min(8);
        let table = (0..n).map(|i| { let v = (i * 255 / (n - 1)) as u8; if inverted { v } else { 255 - v } }).collect();
        Ok(Alpha { s: samples, table })
    }

    fn read_row(&self, y: usize, raw: &mut [u16], out: &mut [u8]) {
        let raw = &mut raw[..self.s.w * self.s.comps];
        self.s.read_row(y, raw);
        let shift = if self.s.bits == 16 { 8 } else { 0 };
        for (o, v) in out.iter_mut().zip(raw.chunks_exact(self.s.comps)) {
            *o = self.table[(v[0] >> shift) as usize & (self.table.len() - 1)];
        }
    }
}

/// Averages rows of pixels down to a size: each source pixel is shared
/// between the one or two it falls on.
struct Shrink {
    /// For each source column: where it goes, and how much (of 256) goes
    /// there rather than to the next.
    cols: Vec<(u32, u32)>,
    /// The weight each target column gets in all.
    col_sum: Vec<u32>,
    line: Vec<[u32; 4]>,
    sum: Vec<[u64; 4]>,
    row_sum: u64,
    src_h: usize,
    out_h: usize,
    at: usize,
    pub px: Vec<u32>,
}

fn share(i: usize, from: usize, to: usize) -> (u32, u32) {
    // In 1/256 of a target pixel.
    let a = i * to * 256 / from;
    let b = (i + 1) * to * 256 / from;
    let edge = (a / 256 + 1) * 256;
    if b <= edge || b == a {
        ((a / 256) as u32, 256)
    } else {
        ((a / 256) as u32, ((edge - a) * 256 / (b - a)) as u32)
    }
}

impl Shrink {
    fn new(src_w: usize, src_h: usize, w: usize, h: usize) -> Result<Shrink> {
        let mut cols = room_for(src_w)?;
        let mut col_sum = filled(w + 1, 0u32)?;
        for i in 0..src_w {
            let (k, part) = share(i, src_w, w);
            col_sum[k as usize] += part;
            col_sum[k as usize + 1] += 256 - part;
            cols.push((k, part));
        }
        Ok(Shrink { cols, col_sum, line: filled(w + 1, [0; 4])?, sum: filled(w, [0; 4])?, row_sum: 0, src_h, out_h: h, at: 0, px: room_for(w * h)? })
    }

    /// The next source row, premultiplied.
    fn add(&mut self, row: &[u32]) {
        self.line.fill([0; 4]);
        for (&p, &(k, part)) in row.iter().zip(&self.cols) {
            let c = [p >> 24, p >> 16 & 255, p >> 8 & 255, p & 255];
            let k = k as usize;
            for j in 0..4 {
                self.line[k][j] += c[j] * part;
            }
            if part < 256 {
                for j in 0..4 {
                    self.line[k + 1][j] += c[j] * (256 - part);
                }
            }
        }
        for (l, &s) in self.line.iter_mut().zip(&self.col_sum) {
            // To 1/256ths.
            for v in l {
                *v = ((*v as u64 * 256) / s.max(1) as u64) as u32;
            }
        }
        let (k, part) = share(self.at, self.src_h, self.out_h);
        self.at += 1;
        // Rows of the target finished by now were written already.
        self.weigh(part);
        if part < 256 {
            self.flush();
            self.weigh(256 - part);
        } else if self.at == self.src_h || share(self.at, self.src_h, self.out_h).0 != k {
            self.flush();
        }
        if self.at == self.src_h && self.row_sum > 0 {
            self.flush();
        }
    }

    fn weigh(&mut self, part: u32) {
        for (s, l) in self.sum.iter_mut().zip(&self.line) {
            for j in 0..4 {
                s[j] += l[j] as u64 * part as u64;
            }
        }
        self.row_sum += part as u64;
    }

    fn flush(&mut self) {
        if self.px.len() < self.sum.len() * self.out_h && self.row_sum > 0 {
            let n = self.row_sum * 256;
            for s in &self.sum {
                let v = |j: usize| (((s[j] + n / 2) / n) as u32).min(255);
                let a = v(0);
                self.px.push(a << 24 | v(1).min(a) << 16 | v(2).min(a) << 8 | v(3).min(a));
            }
        }
        self.sum.fill([0; 4]);
        self.row_sum = 0;
    }
}

impl Picture {
    /// Read image `s`, at most `tw` x `th` pixels. `res`: where its colour
    /// space may be named.
    pub fn load(doc: &Document, s: &Stream, res: &Dict, tw: usize, th: usize) -> Result<Picture> {
        let d = &s.dict;
        let stencil = matches!(doc.resolve(d.get2(b"ImageMask", b"IM"))?, Obj::Bool(true));
        if stencil {
            let a = Alpha::stencil(doc, s)?;
            return build(doc, None, Some(a), None, tw, th, true);
        }
        let bits = doc.resolve(d.get2(b"BitsPerComponent", b"BPC"))?.int().unwrap_or(8);
        let bits = if matches!(bits, 1 | 2 | 4 | 8 | 16) { bits as usize } else { 8 };
        let space = match d.get2(b"ColorSpace", b"CS") {
            Obj::Null => None,
            o => Some(Space::load(doc, o, res)?),
        };
        // The mask first: its samples are smaller.
        let mut key: Option<Vec<[u16; 2]>> = None;
        let alpha = match doc.get(d, b"SMask")? {
            Obj::Stream(m) => soft(Alpha::soft(doc, &m))?,
            _ => match doc.get(d, b"Mask")? {
                Obj::Stream(m) => soft(Alpha::stencil(doc, &m))?,
                o @ Obj::Array(_) => {
                    let v = doc.numbers(&o)?.unwrap_or_default();
                    key = Some(v.chunks_exact(2).map(|c| [c[0].clamp(0.0, 65535.0) as u16, c[1].clamp(0.0, 65535.0) as u16]).collect());
                    None
                }
                _ => None,
            },
        };
        let color = samples(doc, s, space.as_ref().map(|s| s.components()), bits)?;
        // A JPEG has as many components as it has.
        let space = match space {
            Some(s) if s.components() == color.comps => s,
            _ => Arc::new(match color.comps {
                1 => Space::Gray,
                3 => Space::Rgb,
                4 => Space::Cmyk,
                _ => return Err(Error::Damaged),
            }),
        };
        let mut decode = decode_pairs(doc, d)?;
        let normal = space.default_decode(color.bits as u32);
        let is_default = decode.len() < normal.len() || decode.iter().zip(&normal).all(|(a, b)| a == b);
        if decode.len() < normal.len() {
            decode = normal;
        }
        let max = ((1u32 << color.bits) - 1) as f64;
        let inverted = decode.iter().all(|d| *d == [1.0, 0.0]);
        let convert = match &*space {
            _ if color.comps == 1 && color.bits <= 8 => {
                let n = 1usize << color.bits;
                space.charge(n, &doc.fuel)?;
                Convert::Table((0..n).map(|i| space.rgb(&[decode[0][0] + (decode[0][1] - decode[0][0]) * i as f64 / max])).collect())
            }
            Space::Rgb if color.bits == 8 && is_default => Convert::Plain,
            Space::Cmyk if color.bits == 8 && (is_default || inverted) => Convert::Cmyk(!is_default),
            _ => Convert::Each(space.clone(), decode, max),
        };
        build(doc, Some((color, convert)), alpha, key, tw, th, false)
    }
}

/// A picture is still worth showing without a mask that can't be read.
fn soft(r: Result<Alpha>) -> Result<Option<Alpha>> {
    match r {
        Ok(a) => Ok(Some(a)),
        Err(e) if e.is_fatal() || e == Error::Memory => Err(e),
        Err(_) => Ok(None),
    }
}

fn build(doc: &Document, color: Option<(Samples, Convert)>, alpha: Option<Alpha>, key: Option<Vec<[u16; 2]>>, tw: usize, th: usize, stencil: bool) -> Result<Picture> {
    // The picture and its mask may differ in size: work at the larger.
    let size = |f: &dyn Fn(&Samples) -> usize| color.as_ref().map_or(0, |c| f(&c.0)).max(alpha.as_ref().map_or(0, |a| f(&a.s)));
    let (sw, sh) = (size(&|s| s.w), size(&|s| s.h));
    let (w, h) = (tw.clamp(1, sw.max(1)), th.clamp(1, sh.max(1)));
    if sw == 0 || sh == 0 {
        return Err(Error::Damaged);
    }
    let comps = color.as_ref().map_or(1, |c| c.0.comps);
    let mut raw: Vec<u16> = filled(color.as_ref().map_or(0, |c| c.0.w * comps).max(alpha.as_ref().map_or(0, |a| a.s.w * a.s.comps)), 0)?;
    let mut rgb: Vec<u32> = filled(color.as_ref().map_or(0, |c| c.0.w), 0)?;
    let mut mask: Vec<u8> = filled(alpha.as_ref().map_or(0, |a| a.s.w), 0)?;
    let mut line: Vec<u32> = filled(sw, 0)?;
    let mut out = Shrink::new(sw, sh, w, h)?;
    let (mut color_at, mut mask_at) = (usize::MAX, usize::MAX);
    let mut last: (Vec<u16>, u32) = (Vec::new(), 0);
    for y in 0..sh {
        doc.fuel.burn(sw / 3 + 1)?;
        if let Some((s, convert)) = &color {
            let from = y * s.h / sh;
            if from != color_at {
                color_at = from;
                let raw = &mut raw[..s.w * comps];
                s.read_row(from, raw);
                match convert {
                    Convert::Table(t) => {
                        for (o, &v) in rgb.iter_mut().zip(raw.iter()) {
                            let c = t[v as usize & (t.len() - 1)];
                            *o = 0xFF00_0000 | (c[0] as u32) << 16 | (c[1] as u32) << 8 | c[2] as u32;
                        }
                    }
                    Convert::Plain => {
                        for (o, c) in rgb.iter_mut().zip(raw.chunks_exact(3)) {
                            *o = 0xFF00_0000 | (c[0] as u32) << 16 | (c[1] as u32) << 8 | c[2] as u32;
                        }
                    }
                    _ => {
                        for (o, v) in rgb.iter_mut().zip(raw.chunks_exact(comps)) {
                            // Runs of a colour are common, and this is slow.
                            if last.0 != v {
                                let c = match convert {
                                    Convert::Cmyk(inverted) => {
                                        doc.fuel.burn(2)?;
                                        let k = |i: usize| if *inverted { 255 - v[i] as u8 } else { v[i] as u8 };
                                        super::color::cmyk(k(0), k(1), k(2), k(3))
                                    }
                                    Convert::Each(space, decode, max) => {
                                        space.charge(1, &doc.fuel)?;
                                        let mut x = [0.0; 32];
                                        for ((x, &v), d) in x.iter_mut().zip(v).zip(decode) {
                                            *x = d[0] + (d[1] - d[0]) * v as f64 / max;
                                        }
                                        space.rgb(&x[..comps.min(32)])
                                    }
                                    _ => [0; 3],
                                };
                                last.0.clear();
                                last.0.extend_from_slice(v);
                                last.1 = 0xFF00_0000 | (c[0] as u32) << 16 | (c[1] as u32) << 8 | c[2] as u32;
                            }
                            *o = last.1;
                        }
                    }
                }
                if let Some(key) = key.as_ref().filter(|k| k.len() >= comps) {
                    // Colours in these ranges aren't painted.
                    for (o, v) in rgb.iter_mut().zip(raw.chunks_exact(comps)) {
                        if v.iter().zip(key).all(|(v, k)| (k[0]..=k[1]).contains(v)) {
                            *o = 0;
                        }
                    }
                }
            }
        }
        if let Some(a) = &alpha {
            let from = y * a.s.h / sh;
            if from != mask_at {
                mask_at = from;
                a.read_row(from, &mut raw, &mut mask);
            }
        }
        let (cw, mw) = (rgb.len(), mask.len());
        for (x, o) in line.iter_mut().enumerate() {
            let p = if cw == 0 { 0xFF00_0000 } else if cw == sw { rgb[x] } else { rgb[x * cw / sw] };
            let a = if mw == 0 { 255 } else if mw == sw { mask[x] } else { mask[x * mw / sw] } as u32;
            *o = match a {
                255 => p,
                0 => 0,
                a => mul(p >> 24, a) << 24 | mul(p >> 16 & 255, a) << 16 | mul(p >> 8 & 255, a) << 8 | mul(p & 255, a),
            };
        }
        out.add(&line);
    }
    let mut px = out.px;
    px.resize(w * h, 0);
    Ok(Picture { w, h, px, stencil })
}

/// Draws a picture: for each pixel, the place in the picture under it.
pub struct Sampler<'a> {
    pic: &'a Picture,
    /// Pixels to the picture's own, in 1/65536.
    u: (i64, i64, i64),
    v: (i64, i64, i64),
    smooth: bool,
    color: Option<Rgb>,
}

impl<'a> Sampler<'a> {
    /// `m` takes the unit square to pixels; the picture's first row is at
    /// its top (y = 1). `color`: what a stencil is painted in.
    pub fn new(pic: &'a Picture, m: &Matrix, smooth: bool, color: Option<Rgb>) -> Option<Sampler<'a>> {
        let inv = m.invert()?;
        let (w, h) = (pic.w as f64 * 65536.0, pic.h as f64 * 65536.0);
        let fix = |v: f64| v.clamp(-1.0e15, 1.0e15) as i64;
        // At the middle of pixel (0, 0).
        let (x, y) = inv.apply(0.5, 0.5);
        Some(Sampler {
            pic,
            u: (fix(inv.a * w), fix(inv.c * w), fix(x * w)),
            v: (fix(-inv.b * h), fix(-inv.d * h), fix((1.0 - y) * h)),
            smooth,
            color,
        })
    }

    pub fn row(&self, x: i32, y: i32, out: &mut [u32]) {
        let at = |c: &(i64, i64, i64)| c.0.wrapping_mul(x as i64).wrapping_add(c.1.wrapping_mul(y as i64)).wrapping_add(c.2);
        let (mut u, mut v) = (at(&self.u), at(&self.v));
        let (w, h) = (self.pic.w as i64, self.pic.h as i64);
        for o in out {
            let p = if self.smooth {
                let (fu, fv) = (u.wrapping_sub(32768), v.wrapping_sub(32768));
                let (x0, y0) = (fu >> 16, fv >> 16);
                let (tx, ty) = ((fu >> 8 & 255) as u32, (fv >> 8 & 255) as u32);
                let get = |x: i64, y: i64| self.pic.px[(y.clamp(0, h - 1) * w + x.clamp(0, w - 1)) as usize];
                let (a, b) = (get(x0, y0), get(x0.saturating_add(1), y0));
                let (c, d) = (get(x0, y0.saturating_add(1)), get(x0.saturating_add(1), y0.saturating_add(1)));
                if a == b && a == c && a == d { a } else { mix(mix(a, b, tx), mix(c, d, tx), ty) }
            } else {
                self.pic.px[((v >> 16).clamp(0, h - 1) * w + (u >> 16).clamp(0, w - 1)) as usize]
            };
            *o = match self.color {
                Some(c) => super::canvas::pack(c, (p >> 24) as u8),
                None => p,
            };
            u = u.wrapping_add(self.u.0);
            v = v.wrapping_add(self.v.0);
        }
    }
}

/// From `a` to `b` by `t` / 256.
#[inline]
fn mix(a: u32, b: u32, t: u32) -> u32 {
    let lo = ((a & 0x00FF_00FF) * (256 - t) + (b & 0x00FF_00FF) * t) >> 8 & 0x00FF_00FF;
    let hi = ((a >> 8 & 0x00FF_00FF) * (256 - t) + (b >> 8 & 0x00FF_00FF) * t) & 0xFF00_FF00;
    lo | hi
}

/// How many pixels a side of the unit square covers.
pub fn drawn_size(m: &Matrix) -> (usize, usize) {
    let n = |v: f64| math::ceil(v).clamp(1.0, 65535.0) as usize;
    (n(math::hypot(m.a, m.b) - 1.0e-3), n(math::hypot(m.c, m.d) - 1.0e-3))
}
