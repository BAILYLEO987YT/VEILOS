//! Gradients: axial, radial and function-based shadings.

use alloc::vec::Vec;

use super::canvas::pack;
use super::color::{Rgb, Space};
use super::document::Document;
use super::function::Function;
use super::limits::{Error, Fuel, Result};
use super::math::{self, Matrix};
use super::object::{Dict, Obj};
use alloc::sync::Arc;

enum Kind {
    /// From (x0, y0) to (x1, y1).
    Axial([f64; 4]),
    /// Circles x0, y0, r0 to x1, y1, r1.
    Radial([f64; 6]),
    /// The colour is a function of the place, within a domain.
    Place { f: Function, space: Arc<Space>, domain: [f64; 4], back: Matrix },
}

pub struct Shading {
    kind: Kind,
    extend: [bool; 2],
    /// Colours along an axial or radial one.
    ramp: Vec<Rgb>,
    pub background: Option<Rgb>,
    pub bbox: Option<[f64; 4]>,
}

impl Shading {
    pub fn load(doc: &Document, o: &Obj, res: &Dict) -> Result<Shading> {
        let o = doc.resolve(o)?;
        let d = o.dict().ok_or(Error::Damaged)?;
        let space = Space::load(doc, d.get(b"ColorSpace"), res)?;
        let background = doc.numbers(d.get(b"Background"))?.map(|v| space.rgb(&v));
        let bbox = doc.rect(d.get(b"BBox"))?;
        let kind = doc.get(d, b"ShadingType")?.int().unwrap_or(0);
        let shading = |kind, extend, ramp| Shading { kind, extend, ramp, background, bbox };
        match kind {
            1 => {
                let v = doc.numbers(d.get(b"Domain"))?.filter(|v| v.len() >= 4).unwrap_or(alloc::vec![0.0, 1.0, 0.0, 1.0]);
                let back = doc.matrix(d, b"Matrix")?.invert().ok_or(Error::Damaged)?;
                let f = Function::load(doc, d.get(b"Function"))?;
                Ok(shading(Kind::Place { f, space, domain: [v[0], v[1], v[2], v[3]], back }, [false; 2], Vec::new()))
            }
            2 | 3 => {
                let v = doc.numbers(d.get(b"Coords"))?.unwrap_or_default();
                let kind = match (kind, &v[..]) {
                    (2, &[a, b, c, d, ..]) => Kind::Axial([a, b, c, d]),
                    (3, &[a, b, c, d, e, f, ..]) => Kind::Radial([a, b, c.abs(), d, e, f.abs()]),
                    _ => return Err(Error::Damaged),
                };
                let ends = doc.get(d, b"Extend")?;
                let end = |i: usize| -> Result<bool> { Ok(matches!(ends.array().and_then(|a| a.get(i)).map(|o| doc.resolve(o)).transpose()?, Some(Obj::Bool(true)))) };
                let extend = [end(0)?, end(1)?];
                let t = doc.numbers(d.get(b"Domain"))?.filter(|v| v.len() >= 2).unwrap_or(alloc::vec![0.0, 1.0]);
                let f = Function::load(doc, d.get(b"Function"))?;
                let mut ramp = Vec::with_capacity(256);
                for i in 0..256 {
                    doc.fuel.burn(f.cost())?;
                    space.charge(1, &doc.fuel)?;
                    let c = f.eval(&[t[0] + (t[1] - t[0]) * i as f64 / 255.0]);
                    ramp.push(space.rgb(c.as_slice()));
                }
                Ok(shading(kind, extend, ramp))
            }
            4..=7 => Err(Error::Unsupported("Mesh gradients")),
            _ => Err(Error::Damaged),
        }
    }

    fn at(&self, t: f64) -> u32 {
        let c = self.ramp[((t * 255.0 + 0.5).clamp(0.0, 255.0) as usize).min(255)];
        pack(c, 255)
    }

    /// Colours for the pixels from (x, y). `back` takes pixels to the
    /// shading's space.
    pub fn row(&self, back: &Matrix, x: i32, y: i32, out: &mut [u32], fuel: &Fuel) -> Result<()> {
        let none = self.background.map_or(0, |c| pack(c, 255));
        let (mut px, mut py) = back.apply(x as f64 + 0.5, y as f64 + 0.5);
        match &self.kind {
            Kind::Axial([x0, y0, x1, y1]) => {
                fuel.burn(out.len() / 2)?;
                let (dx, dy) = (x1 - x0, y1 - y0);
                let len = dx * dx + dy * dy;
                if !(len > 0.0) {
                    out.fill(none);
                    return Ok(());
                }
                let mut t = ((px - x0) * dx + (py - y0) * dy) / len;
                let step = (back.a * dx + back.b * dy) / len;
                for o in out {
                    *o = if (t < 0.0 && !self.extend[0]) || (t > 1.0 && !self.extend[1]) { none } else { self.at(t) };
                    t += step;
                }
            }
            Kind::Radial([x0, y0, r0, x1, y1, r1]) => {
                fuel.burn(out.len() * 4)?;
                let (dx, dy, dr) = (x1 - x0, y1 - y0, r1 - r0);
                // The largest t whose circle passes through the point:
                // a t^2 - 2 b t + c = 0.
                let a = dx * dx + dy * dy - dr * dr;
                for o in out {
                    let (qx, qy) = (px - x0, py - y0);
                    let b = qx * dx + qy * dy + r0 * dr;
                    let c = qx * qx + qy * qy - r0 * r0;
                    let roots = if a.abs() < 1.0e-9 * (dx * dx + dy * dy + dr * dr) {
                        if b == 0.0 { [f64::NAN; 2] } else { [c / (2.0 * b), f64::NAN] }
                    } else {
                        let disc = b * b - a * c;
                        if disc < 0.0 {
                            [f64::NAN; 2]
                        } else {
                            let s = math::sqrt(disc);
                            let (p, q) = ((b + s) / a, (b - s) / a);
                            [p.max(q), p.min(q)]
                        }
                    };
                    let good = |t: &f64| r0 + t * dr >= 0.0 && (*t >= 0.0 || self.extend[0]) && (*t <= 1.0 || self.extend[1]);
                    *o = roots.iter().find(|t| good(t)).map_or(none, |t| self.at(*t));
                    px += back.a;
                    py += back.b;
                }
            }
            Kind::Place { f, space, domain, back: inner } => {
                fuel.burn(out.len() * (f.cost() + 4))?;
                space.charge(out.len(), fuel)?;
                for o in out {
                    let (u, v) = inner.apply(px, py);
                    let inside = u >= domain[0] && u <= domain[1] && v >= domain[2] && v <= domain[3];
                    *o = if inside { pack(space.rgb(f.eval(&[u, v]).as_slice()), 255) } else { none };
                    px += back.a;
                    py += back.b;
                }
            }
        }
        Ok(())
    }
}
