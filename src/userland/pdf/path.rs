//! Paths: glyph outlines and what content streams draw.

use alloc::vec::Vec;

use super::limits::{Grow, Result};
use super::math::Matrix;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Seg {
    Move(f32, f32),
    Line(f32, f32),
    Curve(f32, f32, f32, f32, f32, f32),
    Close,
}

#[derive(Clone, Debug, Default)]
pub struct Path {
    pub segs: Vec<Seg>,
}

impl Path {
    pub const fn new() -> Path {
        Path { segs: Vec::new() }
    }

    pub fn is_empty(&self) -> bool {
        self.segs.is_empty()
    }

    pub fn move_to(&mut self, x: f64, y: f64) -> Result<()> {
        // A move after a move replaces it.
        if let Some(Seg::Move(..)) = self.segs.last() {
            self.segs.pop();
        }
        self.segs.add(Seg::Move(x as f32, y as f32))
    }

    pub fn line_to(&mut self, x: f64, y: f64) -> Result<()> {
        self.segs.add(Seg::Line(x as f32, y as f32))
    }

    pub fn curve_to(&mut self, a: (f64, f64), b: (f64, f64), p: (f64, f64)) -> Result<()> {
        self.segs.add(Seg::Curve(a.0 as f32, a.1 as f32, b.0 as f32, b.1 as f32, p.0 as f32, p.1 as f32))
    }

    /// A quadratic curve from `from`, as TrueType has them.
    pub fn quad_to(&mut self, from: (f64, f64), c: (f64, f64), p: (f64, f64)) -> Result<()> {
        let third = |a: f64, b: f64| a + (b - a) * (2.0 / 3.0);
        self.curve_to((third(from.0, c.0), third(from.1, c.1)), (third(p.0, c.0), third(p.1, c.1)), p)
    }

    pub fn close(&mut self) -> Result<()> {
        if !matches!(self.segs.last(), None | Some(Seg::Close)) {
            self.segs.add(Seg::Close)?;
        }
        Ok(())
    }

    /// `other` through `m`, after what's here.
    pub fn append(&mut self, other: &Path, m: &Matrix) -> Result<()> {
        let t = |x: f32, y: f32| {
            let (x, y) = m.apply(x as f64, y as f64);
            (x as f32, y as f32)
        };
        if self.segs.capacity() - self.segs.len() < other.segs.len() {
            self.segs.more_room(other.segs.len())?;
        }
        for s in &other.segs {
            self.segs.push(match *s {
                Seg::Move(x, y) => {
                    let p = t(x, y);
                    Seg::Move(p.0, p.1)
                }
                Seg::Line(x, y) => {
                    let p = t(x, y);
                    Seg::Line(p.0, p.1)
                }
                Seg::Curve(a, b, c, d, x, y) => {
                    let (p, q, r) = (t(a, b), t(c, d), t(x, y));
                    Seg::Curve(p.0, p.1, q.0, q.1, r.0, r.1)
                }
                Seg::Close => Seg::Close,
            });
        }
        Ok(())
    }

    pub fn rect(x0: f64, y0: f64, x1: f64, y1: f64) -> Result<Path> {
        let mut p = Path::new();
        p.move_to(x0, y0)?;
        p.line_to(x1, y0)?;
        p.line_to(x1, y1)?;
        p.line_to(x0, y1)?;
        p.close()?;
        Ok(p)
    }
}
