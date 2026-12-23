//! Colour spaces, to 8-bit sRGB. ICC profiles aren't applied: a space based
//! on one is taken as grey, RGB or CMYK by its number of components.

use alloc::sync::Arc;
use alloc::vec::Vec;

use super::document::Document;
use super::function::Function;
use super::limits::{Error, Fuel, Result};
use super::math;
use super::object::{Dict, Obj};

const MAX_DEPTH: u32 = 6;

pub type Rgb = [u8; 3];

pub enum Space {
    Gray,
    Rgb,
    Cmyk,
    /// CalGray and CalRGB: gammas, a matrix to XYZ, and the white point.
    Cal { n: usize, gamma: [f64; 3], m: [f64; 9], white: [f64; 3] },
    Lab { range: [f64; 4] },
    /// A table of colours.
    Indexed { colors: Vec<Rgb> },
    /// Separation and DeviceN: a function to another space's colours.
    Tint { n: usize, base: Arc<Space>, f: Function, none: bool },
    /// With the space an uncoloured pattern takes its colour from.
    Pattern(Option<Arc<Space>>),
}

/// How CMYK solids print: the 16 overprints of cyan (1), magenta (2),
/// yellow (4) and black (8), measured from Ghostscript's rendering through
/// its SWOP profile. Colours between are blended from them.
const CORNERS: [[u8; 3]; 16] = [
    [255, 255, 255], [0, 174, 239], [236, 0, 140], [46, 48, 146], [255, 242, 0], [0, 166, 80], [237, 28, 36], [54, 54, 57],
    [35, 31, 32], [0, 14, 35], [35, 0, 0], [0, 0, 1], [27, 26, 0], [0, 18, 0], [34, 0, 0], [0, 0, 0],
];

pub fn cmyk(c: u8, m: u8, y: u8, k: u8) -> Rgb {
    let mut v = [[0i32; 3]; 16];
    for (v, c) in v.iter_mut().zip(&CORNERS) {
        *v = c.map(|x| (x as i32) << 8);
    }
    // One ink at a time, the last first.
    let mut n = 16;
    for ink in [k, y, m, c] {
        n /= 2;
        // 0..=256.
        let t = ink as i32 + (ink >> 7) as i32;
        for i in 0..n {
            for j in 0..3 {
                v[i][j] += ((v[i + n][j] - v[i][j]) * t) >> 8;
            }
        }
    }
    v[0].map(|x| ((x + 128) >> 8).clamp(0, 255) as u8)
}

fn from_xyz(x: f64, y: f64, z: f64) -> Rgb {
    let gamma = |v: f64| {
        let v = v.clamp(0.0, 1.0);
        byte(if v <= 0.0031308 { 12.92 * v } else { 1.055 * math::pow(v, 1.0 / 2.4) - 0.055 })
    };
    [gamma(3.2406 * x - 1.5372 * y - 0.4986 * z), gamma(-0.9689 * x + 1.8758 * y + 0.0415 * z), gamma(0.0557 * x - 0.2040 * y + 1.0570 * z)]
}

pub fn byte(v: f64) -> u8 {
    (v * 255.0 + 0.5).clamp(0.0, 255.0) as u8
}

impl Space {
    /// A space from its name or array; `res` are the resources a name may
    /// be in.
    pub fn load(doc: &Document, o: &Obj, res: &Dict) -> Result<Arc<Space>> {
        Self::load_at(doc, o, res, 0)
    }

    fn load_at(doc: &Document, o: &Obj, res: &Dict, depth: u32) -> Result<Arc<Space>> {
        if depth > MAX_DEPTH {
            return Err(Error::Damaged);
        }
        doc.fuel.burn(100)?;
        let o = doc.resolve(o)?;
        if let Some(n) = o.name() {
            return Ok(Arc::new(match n {
                b"DeviceGray" | b"G" | b"CalGray" => Space::Gray,
                b"DeviceRGB" | b"RGB" | b"CalRGB" => Space::Rgb,
                b"DeviceCMYK" | b"CMYK" => Space::Cmyk,
                b"Pattern" => Space::Pattern(None),
                _ => {
                    let spaces = doc.get_dict(res, b"ColorSpace")?.ok_or(Error::Damaged)?;
                    let named = spaces.get(n);
                    if named.is_null() || named.is_name(n) {
                        return Err(Error::Damaged);
                    }
                    return Self::load_at(doc, named, res, depth + 1);
                }
            }));
        }
        let a = o.array().ok_or(Error::Damaged)?;
        let kind = doc.resolve(a.first().ok_or(Error::Damaged)?)?;
        let arg = |i: usize| a.get(i).unwrap_or(&Obj::Null);
        let base = |o: &Obj| Self::load_at(doc, o, res, depth + 1);
        Ok(Arc::new(match kind.name().unwrap_or(b"") {
            k @ (b"CalGray" | b"CalRGB") => {
                let d = doc.resolve(arg(1))?.dict().cloned().unwrap_or_default();
                let get = |k: &[u8]| -> Result<Vec<f64>> { Ok(doc.numbers(d.get(k))?.unwrap_or_default()) };
                let w = get(b"WhitePoint")?;
                let white = if w.len() >= 3 && w.iter().all(|v| *v > 0.1) { [w[0], w[1], w[2]] } else { [1.0; 3] };
                if k == b"CalGray" {
                    let g = doc.get(&d, b"Gamma")?.num().unwrap_or(1.0);
                    // Grey is the white point, dimmed.
                    let m = [white[0], white[1], white[2], 0.0, 0.0, 0.0, 0.0, 0.0, 0.0];
                    Space::Cal { n: 1, gamma: [g; 3], m, white }
                } else {
                    let g = get(b"Gamma")?;
                    let gamma = if g.len() >= 3 { [g[0], g[1], g[2]] } else { [1.0; 3] };
                    let mut m = [1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0];
                    let v = get(b"Matrix")?;
                    if v.len() >= 9 {
                        m.copy_from_slice(&v[..9]);
                    }
                    Space::Cal { n: 3, gamma, m, white }
                }
            }
            b"Lab" => {
                let d = doc.resolve(arg(1))?.dict().cloned().unwrap_or_default();
                let r = doc.numbers(d.get(b"Range"))?.filter(|r| r.len() >= 4).unwrap_or(alloc::vec![-100.0, 100.0, -100.0, 100.0]);
                Space::Lab { range: [r[0], r[1], r[2], r[3]] }
            }
            b"ICCBased" => {
                let s = doc.resolve(arg(1))?;
                let d = s.dict().ok_or(Error::Damaged)?;
                match doc.get(d, b"N")?.int() {
                    Some(1) => Space::Gray,
                    Some(3) => {
                        // A Lab profile is the one that can't pass for RGB.
                        if d.has(b"Alternate") {
                            if let Ok(alt) = base(d.get(b"Alternate")) {
                                if let Space::Lab { .. } = *alt {
                                    return Ok(alt);
                                }
                            }
                        }
                        Space::Rgb
                    }
                    Some(4) => Space::Cmyk,
                    _ => return base(d.get(b"Alternate")),
                }
            }
            b"Indexed" | b"I" => {
                let b = base(arg(1))?;
                let n = b.components();
                if matches!(*b, Space::Pattern(_) | Space::Indexed { .. }) {
                    return Err(Error::Damaged);
                }
                let hi = doc.resolve(arg(2))?.int().unwrap_or(0).clamp(0, 255) as usize;
                let table = match doc.resolve(arg(3))? {
                    Obj::Str(s) => s.to_vec(),
                    Obj::Stream(s) => doc.decode(&s)?,
                    _ => return Err(Error::Damaged),
                };
                let limits = b.default_decode(8);
                let mut colors = Vec::with_capacity(hi + 1);
                for i in 0..=hi {
                    let mut v = [0.0; 32];
                    for j in 0..n {
                        let raw = table.get(i * n + j).copied().unwrap_or(0) as f64 / 255.0;
                        let [lo, hi] = limits.get(j).copied().unwrap_or([0.0, 1.0]);
                        v[j] = lo + raw * (hi - lo);
                    }
                    colors.push(b.rgb(&v[..n]));
                }
                Space::Indexed { colors }
            }
            b"Separation" | b"DeviceN" => {
                let names = doc.resolve(arg(1))?;
                let (n, none) = match &names {
                    Obj::Array(a) => (a.len(), a.iter().all(|x| x.is_name(b"None"))),
                    o => (1, o.is_name(b"None")),
                };
                if n == 0 || n > super::function::MAX_VALUES {
                    return Err(Error::Damaged);
                }
                let b = base(arg(2))?;
                if let Space::Pattern(_) = *b {
                    return Err(Error::Damaged);
                }
                Space::Tint { n, base: b, f: Function::load(doc, arg(3))?, none }
            }
            b"Pattern" => Space::Pattern(match arg(1) {
                Obj::Null => None,
                o => Some(base(o)?),
            }),
            // [/DeviceRGB] and the like.
            _ if a.len() == 1 => return base(&kind),
            _ => return Err(Error::Damaged),
        }))
    }

    pub fn components(&self) -> usize {
        match self {
            Space::Gray | Space::Indexed { .. } => 1,
            Space::Rgb | Space::Lab { .. } => 3,
            Space::Cmyk => 4,
            Space::Tint { n, .. } | Space::Cal { n, .. } => *n,
            Space::Pattern(_) => 0,
        }
    }

    /// The colour a new space starts with.
    pub fn initial(&self) -> [f64; 32] {
        let mut v = [0.0; 32];
        match self {
            Space::Cmyk => v[3] = 1.0,
            Space::Tint { .. } => v = [1.0; 32],
            _ => {}
        }
        v
    }

    /// An image's Decode when it has none.
    pub fn default_decode(&self, bits: u32) -> Vec<[f64; 2]> {
        match self {
            Space::Lab { range: r, .. } => alloc::vec![[0.0, 100.0], [r[0], r[1]], [r[2], r[3]]],
            Space::Indexed { .. } => alloc::vec![[0.0, ((1u64 << bits.min(16)) - 1) as f64]],
            s => alloc::vec![[0.0, 1.0]; s.components()],
        }
    }

    /// The colour of `v`, one number a component.
    pub fn rgb(&self, v: &[f64]) -> Rgb {
        let c = |i: usize| v.get(i).copied().unwrap_or(0.0);
        match self {
            Space::Gray => [byte(c(0)); 3],
            Space::Rgb => [byte(c(0)), byte(c(1)), byte(c(2))],
            Space::Cmyk => cmyk(byte(c(0)), byte(c(1)), byte(c(2)), byte(c(3))),
            Space::Lab { range } => {
                let l = (c(0).clamp(0.0, 100.0) + 16.0) / 116.0;
                let a = c(1).clamp(range[0].min(range[1]), range[0].max(range[1]));
                let b = c(2).clamp(range[2].min(range[3]), range[2].max(range[3]));
                let g = |x: f64| if x >= 6.0 / 29.0 { x * x * x } else { 108.0 / 841.0 * (x - 4.0 / 29.0) };
                // The white point is shown as white: sRGB's (D65).
                let (x, y, z) = (0.9505 * g(l + a / 500.0), g(l), 1.089 * g(l - b / 200.0));
                from_xyz(x, y, z)
            }
            Space::Cal { gamma, m, white, .. } => {
                let mut xyz = [0.0; 3];
                for i in 0..3 {
                    let v = math::pow(c(i).clamp(0.0, 1.0), gamma[i]);
                    for (o, m) in xyz.iter_mut().zip(&m[i * 3..]) {
                        *o += v * m;
                    }
                }
                // The white point is shown as white: sRGB's (D65).
                from_xyz(xyz[0] / white[0] * 0.9505, xyz[1] / white[1], xyz[2] / white[2] * 1.089)
            }
            Space::Indexed { colors } => {
                let i = (c(0).max(0.0) as usize).min(colors.len().saturating_sub(1));
                colors.get(i).copied().unwrap_or([0; 3])
            }
            Space::Tint { base, f, .. } => base.rgb(f.eval(v).as_slice()),
            Space::Pattern(_) => [0; 3],
        }
    }

    /// Nothing painted in this space shows (Separation /None).
    pub fn is_none(&self) -> bool {
        matches!(self, Space::Tint { none: true, .. })
    }

    /// Charge for `n` colours.
    pub fn charge(&self, n: usize, fuel: &Fuel) -> Result<()> {
        fuel.burn(n.saturating_mul(match self {
            Space::Tint { f, base, .. } => 2 + f.cost() + if let Space::Lab { .. } = **base { 30 } else { 1 },
            Space::Lab { .. } | Space::Cal { .. } => 30,
            Space::Cmyk => 2,
            _ => 1,
        }))
    }
}
