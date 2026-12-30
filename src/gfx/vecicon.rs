// -----| Icons drawn from path data (`icon:` in VSH) |-----
//
// A script gives an icon as text: the path data of an SVG on a 24 x 24 grid
// ("M4 12h16M12 4v16" is a plus). It is drawn as lines `stroke` wide with
// round ends, or filled, at any size, in one colour: so icons live in the
// scripts and themes, follow the theme's colours, and stay sharp at every
// text size. The kernel has none of its own here.
//
// The commands: M L H V C Q A Z and the same in lower case (relative). An
// arc's ellipse can't be turned (its third number is 0). Pure integer code,
// tested on a host (tools/hosttests).

use alloc::string::String;
use alloc::vec::Vec;

/// The grid's side.
pub const GRID: i32 = 24;
/// The longest path data taken, in bytes, and the most lines it may come to.
pub const MAX_TEXT: usize = 2048;
const MAX_LINES: usize = 1024;
/// The biggest icon drawn, in pixels.
pub const MAX_PX: i32 = 128;
/// Path coordinates are in 1/256 of the grid's unit.
const ONE: i32 = 256;
/// The furthest a coordinate may be from the grid's corner.
const FAR: i32 = 4 * GRID * ONE;

type Pt = (i32, i32);

/// An icon, ready to draw: its outline as straight lines.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Icon {
    lines: Vec<(Pt, Pt)>,
}

/// (sin, cos) of `n` times 10 degrees, 32768 being 1.
fn sin_cos_10(n: i32) -> (i64, i64) {
    const SIN: [i64; 10] = [0, 5690, 11207, 16384, 21063, 25102, 28378, 30792, 32270, 32768];
    let sin = |n: i32| {
        let n = n.rem_euclid(36);
        let (n, sign) = if n >= 18 { (n - 18, -1) } else { (n, 1) };
        sign * SIN[(if n > 9 { 18 - n } else { n }) as usize]
    };
    (sin(n), sin(n + 9))
}

struct Reader<'a> {
    b: &'a [u8],
    at: usize,
}

impl Reader<'_> {
    fn gap(&mut self) {
        while self.b.get(self.at).is_some_and(|c| c.is_ascii_whitespace() || *c == b',') {
            self.at += 1;
        }
    }

    /// A number next, not a command or the end?
    fn more(&mut self) -> bool {
        self.gap();
        self.b.get(self.at).is_some_and(|c| c.is_ascii_digit() || matches!(c, b'-' | b'+' | b'.'))
    }

    fn number(&mut self) -> Result<i32, String> {
        if !self.more() {
            return Err(alloc::format!("a number is missing at character {}", self.at + 1));
        }
        let neg = self.b[self.at] == b'-';
        if matches!(self.b[self.at], b'-' | b'+') {
            self.at += 1;
        }
        let (mut v, mut digits) = (0i64, 0);
        while let Some(c) = self.b.get(self.at).filter(|c| c.is_ascii_digit()) {
            v = (v * 10 + (c - b'0') as i64).min(1 << 20);
            digits += 1;
            self.at += 1;
        }
        v *= ONE as i64;
        if self.b.get(self.at) == Some(&b'.') {
            self.at += 1;
            let (mut f, mut scale) = (0i64, 1i64);
            while let Some(c) = self.b.get(self.at).filter(|c| c.is_ascii_digit()) {
                if scale < 100_000 {
                    f = f * 10 + (c - b'0') as i64;
                    scale *= 10;
                }
                digits += 1;
                self.at += 1;
            }
            v += (f * ONE as i64 + scale / 2) / scale;
        }
        if digits == 0 {
            return Err(alloc::format!("not a number at character {}", self.at + 1));
        }
        let v = if neg { -v } else { v };
        if v.abs() > FAR as i64 {
            return Err(String::from("a number is too big (the grid is 24 x 24)"));
        }
        Ok(v as i32)
    }

    /// An arc's flag: 0 or 1, which may touch what comes after it ("a4 4 0 01-3 2").
    fn flag(&mut self) -> Result<bool, String> {
        self.gap();
        let c = self.b.get(self.at).copied();
        self.at += 1;
        match c {
            Some(b'0') => Ok(false),
            Some(b'1') => Ok(true),
            _ => Err(alloc::format!("an arc's flag must be 0 or 1, at character {}", self.at)),
        }
    }
}

impl Icon {
    pub fn is_empty(&self) -> bool {
        self.lines.is_empty()
    }

    fn line(&mut self, a: Pt, b: Pt) -> Result<(), String> {
        if self.lines.len() >= MAX_LINES {
            return Err(String::from("the icon has too many lines"));
        }
        self.lines.push((a, b));
        Ok(())
    }

    /// Read path data. An empty text is an empty icon.
    pub fn parse(text: &str) -> Result<Icon, String> {
        if text.len() > MAX_TEXT {
            return Err(alloc::format!("the icon's path is over {} characters", MAX_TEXT));
        }
        let mut icon = Icon::default();
        let mut r = Reader { b: text.as_bytes(), at: 0 };
        let (mut at, mut start): (Pt, Pt) = ((0, 0), (0, 0));
        let mut first = true;
        loop {
            r.gap();
            let Some(&cmd) = r.b.get(r.at) else { return Ok(icon) };
            r.at += 1;
            if first && !matches!(cmd, b'M' | b'm') {
                return Err(String::from("the icon's path must start with M"));
            }
            first = false;
            if matches!(cmd, b'Z' | b'z') {
                if at != start {
                    icon.line(at, start)?;
                }
                at = start;
                continue;
            }
            let rel = cmd.is_ascii_lowercase();
            let mut moved = false;
            loop {
                let o = if rel { at } else { (0, 0) };
                // (Sums stay near the grid: each step is at most FAR.)
                let near = |p: Pt| if p.0.abs() > FAR || p.1.abs() > FAR { Err(String::from("the icon's path leaves the grid")) } else { Ok(p) };
                let mut point = |r: &mut Reader| -> Result<Pt, String> {
                    let x = r.number()?;
                    near((o.0 + x, o.1 + r.number()?))
                };
                match cmd.to_ascii_uppercase() {
                    b'M' => {
                        let p = point(&mut r)?;
                        // Points after the first are lines, as in SVG.
                        if moved {
                            icon.line(at, p)?;
                        } else {
                            start = p;
                        }
                        moved = true;
                        at = p;
                    }
                    b'L' => {
                        let p = point(&mut r)?;
                        icon.line(at, p)?;
                        at = p;
                    }
                    b'H' => {
                        let p = near((o.0 + r.number()?, at.1))?;
                        icon.line(at, p)?;
                        at = p;
                    }
                    b'V' => {
                        let p = near((at.0, o.1 + r.number()?))?;
                        icon.line(at, p)?;
                        at = p;
                    }
                    b'C' => {
                        let (a, b, p) = (point(&mut r)?, point(&mut r)?, point(&mut r)?);
                        icon.cubic(at, a, b, p)?;
                        at = p;
                    }
                    b'Q' => {
                        let (q, p) = (point(&mut r)?, point(&mut r)?);
                        // The same curve as a cubic.
                        let third = |e: i32, q: i32| e + (q - e) * 2 / 3;
                        icon.cubic(at, (third(at.0, q.0), third(at.1, q.1)), (third(p.0, q.0), third(p.1, q.1)), p)?;
                        at = p;
                    }
                    b'A' => {
                        let (rx, ry, turn) = (r.number()?.abs(), r.number()?.abs(), r.number()?);
                        if turn != 0 && rx != ry {
                            return Err(String::from("a turned ellipse isn't supported (an arc's third number must be 0)"));
                        }
                        let (large, sweep) = (r.flag()?, r.flag()?);
                        let p = point(&mut r)?;
                        icon.arc(at, p, rx, ry, large, sweep)?;
                        at = p;
                    }
                    c => return Err(alloc::format!("'{}' isn't a path command (M L H V C Q A Z)", c as char)),
                }
                if !r.more() {
                    break;
                }
            }
        }
    }

    fn cubic(&mut self, a: Pt, b: Pt, c: Pt, d: Pt) -> Result<(), String> {
        const N: i64 = 12;
        let mut last = a;
        for i in 1..=N {
            let (t, u) = (i, N - i);
            let at = |a: i32, b: i32, c: i32, d: i32| {
                let v = u * u * u * a as i64 + 3 * u * u * t * b as i64 + 3 * u * t * t * c as i64 + t * t * t * d as i64;
                v.div_euclid(N * N * N) as i32
            };
            let p = (at(a.0, b.0, c.0, d.0), at(a.1, b.1, c.1, d.1));
            self.line(last, p)?;
            last = p;
        }
        Ok(())
    }

    /// An SVG arc from `a` to `b` on an ellipse `rx` by `ry`.
    fn arc(&mut self, a: Pt, b: Pt, rx: i32, ry: i32, large: bool, sweep: bool) -> Result<(), String> {
        if a == b {
            return Ok(());
        }
        if rx == 0 || ry == 0 {
            return self.line(a, b);
        }
        if rx.max(ry) / rx.min(ry) > 64 {
            return Err(String::from("an arc's ellipse is too flat"));
        }
        // As a circle of radius rx: y stretched by rx / ry, and 16 times
        // finer, so the centre is exact enough.
        const F: i64 = 16;
        let to_y = |y: i32| y as i64 * F * rx as i64 / ry as i64;
        let from_y = |y: i64| (y * ry as i64 / rx as i64).div_euclid(F) as i32;
        let (ax, ay, bx, by) = (a.0 as i64 * F, to_y(a.1), b.0 as i64 * F, to_y(b.1));
        let (dx, dy) = (bx - ax, by - ay);
        let d2 = dx * dx + dy * dy;
        let d = (d2 as u64).isqrt().max(1) as i64;
        // Too small to reach: grown to a half circle, as SVG has it.
        let r = (rx as i64 * F).max((d + 1) / 2);
        let h = ((r * r - d2 / 4).max(0) as u64).isqrt() as i64;
        let side = if large != sweep { 1 } else { -1 };
        let (cx, cy) = ((ax + bx) / 2 - side * dy * h / d, (ay + by) / 2 + side * dx * h / d);
        let (sx, sy) = (ax - cx, ay - cy);
        let (ex, ey) = (bx - cx, by - cy);
        let turn: i32 = if sweep { 1 } else { -1 };
        let (_, near) = sin_cos_10(1);
        let mut last = a;
        for k in 1..36 {
            let (s, c) = sin_cos_10(k * turn);
            let (x, y) = ((sx * c - sy * s) >> 15, (sx * s + sy * c) >> 15);
            let p = (cx + x, cy + y);
            self.line(last, (p.0.div_euclid(F) as i32, from_y(p.1)))?;
            last = (p.0.div_euclid(F) as i32, from_y(p.1));
            // Less than a step from the end, which is ahead: it's next.
            if (x * ey - y * ex) * turn as i64 >= 0 && x * ex + y * ey >= (r * r >> 15) * near {
                break;
            }
        }
        self.line(last, b)
    }

    /// How much of each pixel of a `px` by `px` square the icon covers, 0 to
    /// 255: its lines `stroke` wide (in 1/256 of the grid's unit), or with a
    /// stroke of 0, its inside.
    pub fn mask(&self, px: i32, stroke: i32) -> Vec<u8> {
        let px = px.clamp(0, MAX_PX);
        let mut out = alloc::vec![0u8; (px * px) as usize];
        if self.is_empty() {
            return out;
        }
        // Everything in 1/256 of a pixel.
        let to = |v: i32| v as i64 * px as i64 / GRID as i64;
        let lines: Vec<[i64; 4]> = self.lines.iter().map(|(a, b)| [to(a.0), to(a.1), to(b.0), to(b.1)]).collect();
        if stroke > 0 {
            // Never thinner than a pixel, which would only look faint.
            let half = (to(stroke) / 2).max(128);
            for y in 0..px as i64 {
                for x in 0..px as i64 {
                    let (cx, cy) = (x * 256 + 128, y * 256 + 128);
                    let mut best = i64::MAX;
                    for l in &lines {
                        best = best.min(distance2(l, cx, cy, half + 128));
                    }
                    if best == i64::MAX {
                        continue;
                    }
                    let d = (best as u64).isqrt() as i64;
                    out[(y * px as i64 + x) as usize] = (half + 128 - d).clamp(0, 255) as u8;
                }
            }
        } else {
            for y in 0..px as i64 {
                for x in 0..px as i64 {
                    let mut n = 0;
                    for i in 0..16 {
                        if inside(&lines, x * 256 + 32 + (i % 4) * 64, y * 256 + 32 + (i / 4) * 64) {
                            n += 1;
                        }
                    }
                    out[(y * px as i64 + x) as usize] = (n * 255 / 16) as u8;
                }
            }
        }
        out
    }
}

/// The square of the distance from (x, y) to line `l`; MAX if it's over
/// `reach`.
fn distance2(l: &[i64; 4], x: i64, y: i64, reach: i64) -> i64 {
    let [ax, ay, bx, by] = *l;
    if x < ax.min(bx) - reach || x > ax.max(bx) + reach || y < ay.min(by) - reach || y > ay.max(by) + reach {
        return i64::MAX;
    }
    let (dx, dy) = (bx - ax, by - ay);
    let len2 = dx * dx + dy * dy;
    let t = if len2 == 0 { 0 } else { (((x - ax) * dx + (y - ay) * dy) * 1024 / len2).clamp(0, 1024) };
    let (ex, ey) = (ax + dx * t / 1024 - x, ay + dy * t / 1024 - y);
    ex * ex + ey * ey
}

/// Is (x, y) inside the outline (the nonzero rule)?
fn inside(lines: &[[i64; 4]], x: i64, y: i64) -> bool {
    let mut wind = 0;
    for &[ax, ay, bx, by] in lines {
        if (ay <= y) == (by <= y) {
            continue;
        }
        let side = (bx - ax) * (y - ay) - (x - ax) * (by - ay);
        if by > ay && side > 0 {
            wind += 1;
        } else if by < ay && side < 0 {
            wind -= 1;
        }
    }
    wind != 0
}
