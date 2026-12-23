//! Pixels being painted: layers (the page, and one for each transparency
//! group), clipping, soft masks and blend modes.
//!
//! Pixels are premultiplied 0xAARRGGBB.

use alloc::sync::Arc;
use alloc::vec::Vec;

use super::color::Rgb;
use super::limits::{filled, Fuel, Result};
use super::raster::{fill, Box2, Lines, Rule};

/// Coverage for each pixel of a box.
pub struct Mask {
    pub area: Box2,
    pub data: Vec<u8>,
    /// What it is outside the box.
    pub outside: u8,
}

impl Mask {
    pub fn new(area: Box2, value: u8) -> Result<Mask> {
        Ok(Mask { area, data: filled(area.w() * area.h(), value)?, outside: 0 })
    }

    pub fn row_mut(&mut self, y: i32) -> &mut [u8] {
        let w = self.area.w();
        let i = (y - self.area.y0) as usize * w;
        &mut self.data[i..i + w]
    }

    /// Multiply `cov`, the pixels from (x, y), by the mask there.
    fn apply(&self, x: i32, y: i32, cov: &mut [u8]) {
        let a = &self.area;
        if y < a.y0 || y >= a.y1 {
            if self.outside != 255 {
                cov.iter_mut().for_each(|c| *c = mul(*c as u32, self.outside as u32) as u8);
            }
            return;
        }
        let w = a.w();
        let row = &self.data[(y - a.y0) as usize * w..][..w];
        for (i, c) in cov.iter_mut().enumerate() {
            let at = x as i64 + i as i64 - a.x0 as i64;
            let m = if at >= 0 && at < w as i64 { row[at as usize] } else { self.outside };
            *c = mul(*c as u32, m as u32) as u8;
        }
    }
}

/// Where painting shows: a box, and masks that all apply.
#[derive(Clone)]
pub struct Clip {
    pub area: Box2,
    pub mask: Option<Arc<Mask>>,
}

impl Clip {
    /// This clip cut to `lines` (pixels) too.
    pub fn with(&self, lines: &Lines, rule: Rule, fuel: &Fuel) -> Result<Clip> {
        if lines.pts.is_empty() {
            // An empty path lets nothing through.
            return Ok(Clip { area: Box2::new(0, 0, 0, 0), mask: None });
        }
        if let Some(r) = super::raster::as_rect(lines) {
            return Ok(Clip { area: self.area.and(&Box2::around(r)), mask: self.mask.clone() });
        }
        let area = self.area.and(&Box2::around(lines.bounds()));
        if area.is_empty() {
            return Ok(Clip { area, mask: None });
        }
        fuel.burn(area.w() * area.h() / 8)?;
        let mut m = Mask::new(area, 0)?;
        fill(lines, rule, &area, fuel, &mut |y, x, cov| {
            let x = (x - area.x0) as usize;
            m.row_mut(y)[x..x + cov.len()].copy_from_slice(cov);
            Ok(())
        })?;
        if let Some(old) = &self.mask {
            fuel.burn(area.w() * area.h() / 4)?;
            for y in area.y0..area.y1 {
                old.apply(area.x0, y, m.row_mut(y));
            }
        }
        Ok(Clip { area, mask: Some(Arc::new(m)) })
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Blend {
    Normal, Multiply, Screen, Overlay, Darken, Lighten, ColorDodge, ColorBurn, HardLight, SoftLight, Difference, Exclusion, Hue, Saturation,
    Color, Luminosity,
}

impl Blend {
    pub fn named(n: &[u8]) -> Option<Blend> {
        Some(match n {
            b"Normal" | b"Compatible" => Blend::Normal,
            b"Multiply" => Blend::Multiply,
            b"Screen" => Blend::Screen,
            b"Overlay" => Blend::Overlay,
            b"Darken" => Blend::Darken,
            b"Lighten" => Blend::Lighten,
            b"ColorDodge" => Blend::ColorDodge,
            b"ColorBurn" => Blend::ColorBurn,
            b"HardLight" => Blend::HardLight,
            b"SoftLight" => Blend::SoftLight,
            b"Difference" => Blend::Difference,
            b"Exclusion" => Blend::Exclusion,
            b"Hue" => Blend::Hue,
            b"Saturation" => Blend::Saturation,
            b"Color" => Blend::Color,
            b"Luminosity" => Blend::Luminosity,
            _ => return None,
        })
    }
}

/// a * b / 255, rounded.
#[inline]
pub fn mul(a: u32, b: u32) -> u32 {
    let t = a * b + 128;
    (t + (t >> 8)) >> 8
}

/// Every channel of `p` times `s` / 255.
#[inline]
fn scale(p: u32, s: u32) -> u32 {
    let lo = (p & 0x00FF_00FF) * s + 0x0080_0080;
    let hi = (p >> 8 & 0x00FF_00FF) * s + 0x0080_0080;
    let lo = (lo + (lo >> 8 & 0x00FF_00FF)) >> 8 & 0x00FF_00FF;
    let hi = (hi + (hi >> 8 & 0x00FF_00FF)) & 0xFF00_FF00;
    lo | hi
}

#[inline]
pub fn pack(c: Rgb, a: u8) -> u32 {
    scale(0xFF00_0000 | (c[0] as u32) << 16 | (c[1] as u32) << 8 | c[2] as u32, a as u32)
}

/// One channel's blend; both 0 to 255.
fn separable(mode: Blend, b: i32, s: i32) -> i32 {
    let m = |a: i32, b: i32| mul(a as u32, b as u32) as i32;
    match mode {
        Blend::Multiply => m(b, s),
        Blend::Screen => b + s - m(b, s),
        Blend::Overlay => separable(Blend::HardLight, s, b),
        Blend::Darken => b.min(s),
        Blend::Lighten => b.max(s),
        Blend::ColorDodge => {
            if b == 0 { 0 } else if s >= 255 { 255 } else { (b * 255 / (255 - s)).min(255) }
        }
        Blend::ColorBurn => {
            if b >= 255 { 255 } else if s <= 0 { 0 } else { 255 - ((255 - b) * 255 / s).min(255) }
        }
        Blend::HardLight => {
            if s < 128 { m(b, 2 * s) } else { let t = 2 * s - 255; b + t - m(b, t) }
        }
        Blend::SoftLight => {
            let (bf, sf) = (b as f64 / 255.0, s as f64 / 255.0);
            let r = if sf <= 0.5 {
                bf - (1.0 - 2.0 * sf) * bf * (1.0 - bf)
            } else {
                let d = if bf <= 0.25 { ((16.0 * bf - 12.0) * bf + 4.0) * bf } else { super::math::sqrt(bf) };
                bf + (2.0 * sf - 1.0) * (d - bf)
            };
            (r * 255.0 + 0.5) as i32
        }
        Blend::Difference => (b - s).abs(),
        Blend::Exclusion => b + s - 2 * m(b, s),
        _ => s,
    }
}

type I3 = [i32; 3];

fn lum(c: I3) -> i32 {
    (c[0] * 77 + c[1] * 151 + c[2] * 28 + 128) >> 8
}

fn sat(c: I3) -> i32 {
    c[0].max(c[1]).max(c[2]) - c[0].min(c[1]).min(c[2])
}

fn set_lum(c: I3, l: i32) -> I3 {
    let d = l - lum(c);
    let c = c.map(|v| v + d);
    let l = lum(c);
    let (lo, hi) = (c[0].min(c[1]).min(c[2]), c[0].max(c[1]).max(c[2]));
    if lo < 0 && l > lo {
        c.map(|v| (l + (v - l) * l / (l - lo)).clamp(0, 255))
    } else if hi > 255 && hi > l {
        c.map(|v| (l + (v - l) * (255 - l) / (hi - l)).clamp(0, 255))
    } else {
        c.map(|v| v.clamp(0, 255))
    }
}

fn set_sat(c: I3, s: i32) -> I3 {
    let (lo, hi) = (c[0].min(c[1]).min(c[2]), c[0].max(c[1]).max(c[2]));
    if hi == lo { [0; 3] } else { c.map(|v| (v - lo) * s / (hi - lo)) }
}

fn blend(mode: Blend, b: I3, s: I3) -> I3 {
    match mode {
        Blend::Hue => set_lum(set_sat(s, sat(b)), lum(b)),
        Blend::Saturation => set_lum(set_sat(b, sat(s)), lum(b)),
        Blend::Color => set_lum(s, lum(b)),
        Blend::Luminosity => set_lum(b, lum(s)),
        _ => [separable(mode, b[0], s[0]), separable(mode, b[1], s[1]), separable(mode, b[2], s[2])],
    }
}

/// `src` (premultiplied) over `dst`.
#[inline]
fn over(dst: &mut u32, src: u32, mode: Blend) {
    let a = src >> 24;
    if a == 0 {
        return;
    }
    if mode == Blend::Normal {
        *dst = if a == 255 { src } else { src + scale(*dst, 255 - a) };
        return;
    }
    let ab = *dst >> 24;
    if ab == 0 {
        *dst = src;
        return;
    }
    // The colours themselves, then: what of each shows alone, plus the
    // blend where both are.
    let plain = |p: u32, a: u32| [16, 8, 0].map(|s| ((((p >> s & 255) * 255 + a / 2) / a).min(255)) as i32);
    let mixed = blend(mode, plain(*dst, ab), plain(src, a));
    let both = mul(a, ab);
    let all = a + ab - both;
    let mut out = all << 24;
    let alone = [scale(src, 255 - ab), scale(*dst, 255 - a)];
    for (i, s) in [16, 8, 0].into_iter().enumerate() {
        let v = (alone[0] >> s & 255) + (alone[1] >> s & 255) + mul(both, mixed[i] as u32);
        out |= v.min(all) << s;
    }
    *dst = out;
}

/// How something is painted.
#[derive(Clone)]
pub struct Style {
    pub alpha: u8,
    pub blend: Blend,
    pub soft: Option<Arc<Mask>>,
}

pub struct Layer {
    pub area: Box2,
    pub px: Vec<u32>,
}

/// What a shape is filled with: one colour, or one for each pixel (x, y),
/// premultiplied.
pub enum Ink<'a> {
    Solid(Rgb),
    Pixels(&'a mut dyn FnMut(i32, i32, &mut [u32]) -> Result<()>),
}

impl Layer {
    pub fn new(area: Box2, value: u32) -> Result<Layer> {
        Ok(Layer { area, px: filled(area.w() * area.h(), value)? })
    }

    /// Paint a row of coverage at (x, y), all of it inside the layer.
    /// `cov` is changed; `buf` is room for a row.
    fn paint_row(&mut self, y: i32, x: i32, cov: &mut [u8], ink: &mut Ink, clip: &Clip, style: &Style, buf: &mut Vec<u32>) -> Result<()> {
        if let Some(m) = &clip.mask {
            m.apply(x, y, cov);
        }
        if let Some(m) = &style.soft {
            m.apply(x, y, cov);
        }
        let w = self.area.w();
        let at = (y - self.area.y0) as usize * w + (x - self.area.x0) as usize;
        let dst = &mut self.px[at..at + cov.len()];
        match ink {
            Ink::Solid(c) => {
                let full = pack(*c, style.alpha);
                for (d, &c) in dst.iter_mut().zip(cov.iter()) {
                    match c {
                        0 => {}
                        255 => over(d, full, style.blend),
                        c => over(d, scale(full, c as u32), style.blend),
                    }
                }
            }
            Ink::Pixels(f) => {
                buf.clear();
                buf.resize(cov.len(), 0);
                f(x, y, buf)?;
                for ((d, &c), &s) in dst.iter_mut().zip(cov.iter()).zip(buf.iter()) {
                    let a = mul(c as u32, style.alpha as u32);
                    if a != 0 {
                        over(d, if a == 255 { s } else { scale(s, a) }, style.blend);
                    }
                }
            }
        }
        Ok(())
    }

    /// Fill `lines` (pixels) with `ink`.
    pub fn fill(&mut self, lines: &Lines, rule: Rule, mut ink: Ink, clip: &Clip, style: &Style, fuel: &Fuel) -> Result<()> {
        if style.alpha == 0 {
            return Ok(());
        }
        let area = clip.area.and(&self.area);
        let mut buf = super::limits::room_for(area.w())?;
        let mut row = super::limits::room_for(area.w())?;
        // Anything but plain colour takes longer.
        let dear = style.blend != Blend::Normal || style.soft.is_some() || clip.mask.is_some() || matches!(ink, Ink::Pixels(_));
        fill(lines, rule, &area, fuel, &mut |y, x, cov| {
            if dear {
                fuel.burn(cov.len() / 2)?;
            }
            row.clear();
            row.extend_from_slice(cov);
            self.paint_row(y, x, &mut row, &mut ink, clip, style, &mut buf)
        })
    }

    /// Fill every pixel of `area` with `ink`.
    pub fn fill_box(&mut self, area: &Box2, mut ink: Ink, clip: &Clip, style: &Style, fuel: &Fuel) -> Result<()> {
        let area = clip.area.and(&self.area).and(area);
        if area.is_empty() || style.alpha == 0 {
            return Ok(());
        }
        let mut cov = filled(area.w(), 255u8)?;
        let mut buf = super::limits::room_for(area.w())?;
        let dear = style.blend != Blend::Normal || style.soft.is_some() || clip.mask.is_some() || matches!(ink, Ink::Pixels(_));
        for y in area.y0..area.y1 {
            fuel.burn(1 + area.w() / if dear { 2 } else { 8 })?;
            cov.fill(255);
            self.paint_row(y, area.x0, &mut cov, &mut ink, clip, style, &mut buf)?;
        }
        Ok(())
    }

    /// Put what's here on white.
    pub fn on_white(&mut self) {
        for p in &mut self.px {
            if *p >> 24 != 255 {
                *p += pack([255; 3], 255 - (*p >> 24) as u8);
            }
        }
    }

    /// Paint a finished group onto this layer.
    pub fn draw(&mut self, group: &Layer, clip: &Clip, style: &Style, fuel: &Fuel) -> Result<()> {
        let from = group.area;
        let w = from.w();
        let mut copy = |x: i32, y: i32, out: &mut [u32]| {
            let at = (y - from.y0) as usize * w + (x - from.x0) as usize;
            out.copy_from_slice(&group.px[at..at + out.len()]);
            Ok(())
        };
        self.fill_box(&from, Ink::Pixels(&mut copy), clip, style, fuel)
    }
}
