//! A page's text: its characters in the order they're drawn, where each
//! is, and the spaces and line ends that the gaps between them mean. For
//! finding, selecting and copying.

use alloc::string::String;
use alloc::vec::Vec;

use super::limits::{Grow, Result};

/// Characters to a page.
const MAX_CHARS: usize = 400_000;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TextChar {
    pub c: char,
    /// Its box on the page as shown, in points, y down. A space or line end
    /// that was worked out has an empty one.
    pub x0: f32,
    pub y0: f32,
    pub x1: f32,
    pub y1: f32,
}

#[derive(Default)]
pub struct PageText {
    pub chars: Vec<TextChar>,
}

/// Puts the text together as the page is read.
#[derive(Default)]
pub struct Collector {
    pub text: PageText,
    /// Where the last character ended, its size, and its direction.
    last: Option<([f64; 2], f64, [f64; 2])>,
    last_start: [f64; 2],
}

/// Where a character is on the page, in points, y down.
pub struct Place {
    /// The pen before and after it.
    pub from: [f64; 2],
    pub to: [f64; 2],
    /// The height of its em.
    pub size: f64,
    pub bounds: [f64; 4],
    /// The way the text goes: a unit vector.
    pub dir: [f64; 2],
}

impl Collector {
    fn mark(&mut self, c: char) -> Result<()> {
        // Not twice, nor at the start.
        let last = self.text.chars.last().map(|l| l.c);
        match (last, c) {
            (None | Some('\n'), _) | (Some(' '), ' ') => return Ok(()),
            (Some(' '), '\n') => {
                self.text.chars.pop();
            }
            _ => {}
        }
        let at = self.text.chars.last().map_or((0.0, 0.0), |l| (l.x1, l.y1));
        self.text.chars.add(TextChar { c, x0: at.0, y0: at.1, x1: at.0, y1: at.1 })
    }

    pub fn add(&mut self, chars: &[char], p: &Place) -> Result<()> {
        if self.text.chars.len() >= MAX_CHARS || !p.bounds.iter().all(|v| v.is_finite()) || !(p.size > 0.0) {
            return Ok(());
        }
        if let Some((end, size, dir)) = self.last {
            let size = size.max(p.size);
            let gap = [p.from[0] - end[0], p.from[1] - end[1]];
            let along = gap[0] * dir[0] + gap[1] * dir[1];
            let across = (gap[1] * dir[0] - gap[0] * dir[1]).abs();
            let turned = dir[0] * p.dir[0] + dir[1] * p.dir[1] < 0.9;
            // The same again, a hair away: how some make bold letters.
            let again = (p.from[0] - self.last_start[0]).abs() + (p.from[1] - self.last_start[1]).abs() < 0.12 * size;
            if again && self.text.chars.last().map(|l| l.c) == chars.last().copied() {
                return Ok(());
            }
            if turned || across > 0.6 * size || along < -2.0 * size {
                self.mark('\n')?;
            } else if along > 0.17 * p.size || along < -0.5 * size {
                self.mark(' ')?;
            }
        }
        self.last = Some((p.to, p.size, p.dir));
        self.last_start = p.from;
        // A ligature's letters share its box.
        let n = chars.len().max(1) as f64;
        let [x0, y0, x1, y1] = p.bounds;
        for (i, &c) in chars.iter().enumerate() {
            let c = if c.is_whitespace() { ' ' } else { c };
            if c.is_control() || c == ' ' && matches!(self.text.chars.last(), None | Some(TextChar { c: ' ' | '\n', .. })) {
                continue;
            }
            let (a, b) = (i as f64 / n, (i + 1) as f64 / n);
            let b = if p.dir[0].abs() >= p.dir[1].abs() {
                let (l, r) = if p.dir[0] >= 0.0 { (a, b) } else { (1.0 - b, 1.0 - a) };
                [x0 + (x1 - x0) * l, y0, x0 + (x1 - x0) * r, y1]
            } else {
                let (t, u) = if p.dir[1] >= 0.0 { (a, b) } else { (1.0 - b, 1.0 - a) };
                [x0, y0 + (y1 - y0) * t, x1, y0 + (y1 - y0) * u]
            };
            self.text.chars.add(TextChar { c, x0: b[0] as f32, y0: b[1] as f32, x1: b[2] as f32, y1: b[3] as f32 })?;
        }
        Ok(())
    }
}

/// Letters that find each other: case folded, and typographic marks as
/// they're typed.
fn fold(c: char) -> char {
    match c {
        '\u{2018}' | '\u{2019}' | '\u{201B}' => '\'',
        '\u{201C}' | '\u{201D}' => '"',
        '\u{2010}'..='\u{2015}' | '\u{2212}' | '\u{AD}' => '-',
        '\n' | '\u{A0}' => ' ',
        c => c.to_lowercase().next().unwrap_or(c),
    }
}

/// What's searched for, ready to compare.
pub fn needle(s: &str) -> Vec<char> {
    let mut v: Vec<char> = Vec::new();
    for c in s.trim().chars().flat_map(spread) {
        let c = if c.is_whitespace() { ' ' } else { fold(c) };
        if c != ' ' || v.last() != Some(&' ') {
            v.push(c);
        }
    }
    v
}

/// A ligature character's letters.
fn spread(c: char) -> impl Iterator<Item = char> {
    let s: &'static str = match c {
        '\u{FB00}' => "ff",
        '\u{FB01}' => "fi",
        '\u{FB02}' => "fl",
        '\u{FB03}' => "ffi",
        '\u{FB04}' => "ffl",
        _ => "",
    };
    s.chars().chain(s.is_empty().then_some(c))
}

impl PageText {
    /// Where `needle` is: ranges of characters.
    pub fn find(&self, needle: &[char]) -> Vec<(usize, usize)> {
        let mut out = Vec::new();
        if needle.is_empty() {
            return out;
        }
        let mut i = 0;
        while i < self.chars.len() {
            match self.match_at(i, needle) {
                Some(end) => {
                    out.push((i, end));
                    i = end;
                }
                None => i += 1,
            }
        }
        out
    }

    fn match_at(&self, start: usize, needle: &[char]) -> Option<usize> {
        let mut want = needle.iter();
        let mut i = start;
        let mut next = want.next();
        while next.is_some() {
            for c in spread(self.chars.get(i)?.c) {
                match next {
                    Some(&w) if fold(c) == w => next = want.next(),
                    // The ligature goes on past what's wanted.
                    None => break,
                    _ => return None,
                }
            }
            i += 1;
        }
        Some(i)
    }

    /// The character nearest (x, y): a caret position, before or after it.
    pub fn caret(&self, x: f32, y: f32) -> Option<usize> {
        let mut best: Option<(f32, usize)> = None;
        for (i, c) in self.chars.iter().enumerate() {
            if c.x1 <= c.x0 && c.y1 <= c.y0 {
                continue;
            }
            let dx = (c.x0 - x).max(x - c.x1).max(0.0);
            let dy = (c.y0 - y).max(y - c.y1).max(0.0);
            // The line first, then along it.
            let d = dx + dy * 8.0;
            if best.is_none_or(|b| d < b.0) {
                best = Some((d, if x > (c.x0 + c.x1) / 2.0 { i + 1 } else { i }));
            }
        }
        best.map(|b| b.1)
    }

    /// Is a character there (or nearly)?
    pub fn over(&self, x: f32, y: f32) -> bool {
        self.chars.iter().any(|c| x >= c.x0 - 2.0 && x <= c.x1 + 2.0 && y >= c.y0 && y <= c.y1 && c.x1 > c.x0)
    }

    /// The word around caret `at`.
    pub fn word(&self, at: usize) -> (usize, usize) {
        let part = |i: usize| self.chars.get(i).is_some_and(|c| c.c.is_alphanumeric() || c.c == '_' || c.c == '\'');
        let (mut a, mut b) = (at, at);
        while a > 0 && part(a - 1) {
            a -= 1;
        }
        while part(b) {
            b += 1;
        }
        (a, b)
    }

    /// The characters from `a` to `b`, as text.
    pub fn slice(&self, a: usize, b: usize) -> String {
        let b = b.min(self.chars.len());
        self.chars[a.min(b)..b].iter().map(|c| c.c).collect()
    }

    /// Boxes over the characters from `a` to `b`, one a line.
    pub fn boxes(&self, a: usize, b: usize) -> Vec<[f32; 4]> {
        let mut out: Vec<[f32; 4]> = Vec::new();
        let b = b.min(self.chars.len());
        let mut fresh = true;
        for c in &self.chars[a.min(b)..b] {
            if c.c == '\n' {
                fresh = true;
                continue;
            }
            if c.x1 <= c.x0 || c.y1 <= c.y0 {
                continue;
            }
            match out.last_mut() {
                // On the same line: most of its height is shared.
                Some(l) if !fresh && l[3].min(c.y1) - l[1].max(c.y0) > 0.5 * (l[3] - l[1]).min(c.y1 - c.y0) => {
                    *l = [l[0].min(c.x0), l[1].min(c.y0), l[2].max(c.x1), l[3].max(c.y1)];
                }
                _ => out.push([c.x0, c.y0, c.x1, c.y1]),
            }
            fresh = false;
        }
        out
    }
}
