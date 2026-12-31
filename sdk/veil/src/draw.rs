//! Drawing into an `element.canvas`: shapes, sprites and text, for games,
//! editors and charts (C has the same in `veil_app.h`).
//!
//! ```ignore
//! let mut c = Canvas::new(0, 0);
//! // for each Event::Canvas { width, height, .. }:
//! c.resize(width, height);
//! c.clear(rgb(20, 20, 30));
//! c.text(8, 8, 1, 0xffffffff, "Hello");
//! c.show(&win, "game")?;
//! ```
//!
//! Colours are 0xAARRGGBB, the top byte the opacity (0xff: solid).

use alloc::vec::Vec;

use crate::ui::Window;
use crate::Result;

/// A character's cell at scale 1, in pixels.
pub const CHAR_W: i32 = 9;
pub const CHAR_H: i32 = 19;

/// tools/veilpack/src/font.rs says what is in it.
static FONT: &[u8] = include_bytes!("../../lib/mono.font");

pub const fn rgb(r: u8, g: u8, b: u8) -> u32 {
    rgba(r, g, b, 255)
}

pub const fn rgba(r: u8, g: u8, b: u8, a: u8) -> u32 {
    (a as u32) << 24 | (r as u32) << 16 | (g as u32) << 8 | b as u32
}

/// `color` over the pixel `to`, `cover` (0 to 255) of it.
fn mix(to: u32, color: u32, cover: u32) -> u32 {
    let a = (color >> 24) * cover / 255;
    match a {
        255 => color,
        0 => to,
        _ => {
            let b = 255 - a;
            let ch = |shift: u32| ((color >> shift & 255) * a + (to >> shift & 255) * b + 127) / 255;
            (a + (to >> 24) * b / 255) << 24 | ch(16) << 16 | ch(8) << 8 | ch(0)
        }
    }
}

/// Pixels to draw into, then show in a canvas element. Drawing outside it
/// is cut, and colours that aren't solid mix with what is there.
#[derive(Clone, Debug, Default)]
pub struct Canvas {
    /// `width * height` pixels, rows top to bottom.
    pub px: Vec<u32>,
    pub width: i32,
    pub height: i32,
}

impl Canvas {
    pub fn new(width: u32, height: u32) -> Canvas {
        let mut c = Canvas::default();
        c.resize(width, height);
        c
    }

    /// Makes it this size, empty. Call it for each `Event::Canvas`.
    pub fn resize(&mut self, width: u32, height: u32) {
        (self.width, self.height) = (width as i32, height as i32);
        self.px.clear();
        self.px.resize(width as usize * height as usize, 0);
    }

    pub fn clear(&mut self, color: u32) {
        self.px.fill(color);
    }

    fn dot(&mut self, x: i32, y: i32, color: u32, cover: u32) {
        if (0..self.width).contains(&x) && (0..self.height).contains(&y) {
            let p = &mut self.px[(y * self.width + x) as usize];
            *p = mix(*p, color, cover);
        }
    }

    pub fn rect(&mut self, x: i32, y: i32, w: i32, h: i32, color: u32) {
        let (x0, x1) = (x.clamp(0, self.width), (x + w).clamp(0, self.width));
        for j in y.max(0)..(y + h).min(self.height) {
            if x1 > x0 {
                let row = (j * self.width) as usize;
                for p in &mut self.px[row + x0 as usize..row + x1 as usize] {
                    *p = mix(*p, color, 255);
                }
            }
        }
    }

    /// A rectangle's outline, `t` pixels thick, inside it.
    pub fn frame(&mut self, x: i32, y: i32, w: i32, h: i32, t: i32, color: u32) {
        if 2 * t >= w || 2 * t >= h {
            return self.rect(x, y, w, h, color);
        }
        self.rect(x, y, w, t, color);
        self.rect(x, y + h - t, w, t, color);
        self.rect(x, y + t, t, h - 2 * t, color);
        self.rect(x + w - t, y + t, t, h - 2 * t, color);
    }

    pub fn circle(&mut self, cx: i32, cy: i32, radius: i32, color: u32) {
        if radius <= 0 {
            return;
        }
        for y in (-radius - 1).max(-cy)..=(radius + 1).min(self.height - 1 - cy) {
            for x in -radius - 1..=radius + 1 {
                // How far the edge is, in 256ths of a pixel: a smooth rim.
                let inside = (radius * radius - (x * x + y * y)) * 128 / radius + 128;
                if inside > 0 {
                    self.dot(cx + x, cy + y, color, inside.min(255) as u32);
                }
            }
        }
    }

    pub fn line(&mut self, mut x0: i32, mut y0: i32, x1: i32, y1: i32, color: u32) {
        let (dx, dy) = ((x1 - x0).abs(), -(y1 - y0).abs());
        let (sx, sy) = ((x1 - x0).signum(), (y1 - y0).signum());
        let mut e = dx + dy;
        loop {
            self.dot(x0, y0, color, 255);
            if x0 == x1 && y0 == y1 {
                return;
            }
            let e2 = 2 * e;
            if e2 >= dy {
                e += dy;
                x0 += sx;
            }
            if e2 <= dx {
                e += dx;
                y0 += sy;
            }
        }
    }

    /// A picture `w` pixels wide, each pixel a square of `scale`.
    pub fn sprite(&mut self, x: i32, y: i32, px: &[u32], w: usize, scale: i32) {
        let scale = scale.max(1);
        for (j, row) in px.chunks(w.max(1)).enumerate() {
            for (i, &p) in row.iter().enumerate() {
                if p >> 24 != 0 {
                    self.rect(x + i as i32 * scale, y + j as i32 * scale, scale, scale, p);
                }
            }
        }
    }

    /// Text in a fixed-width font, its top-left at `x`, `y`: each character
    /// `CHAR_W * scale` wide, a line `CHAR_H * scale` high. ASCII and Western
    /// European letters; others are shown as a box.
    pub fn text(&mut self, x: i32, y: i32, scale: i32, color: u32, text: &str) {
        let scale = scale.max(1);
        let (mut at_x, mut at_y) = (x, y);
        for ch in text.chars() {
            let cell = match ch as u32 {
                10 => {
                    (at_x, at_y) = (x, at_y + CHAR_H * scale);
                    continue;
                }
                9 => {
                    at_x += 4 * CHAR_W * scale;
                    continue;
                }
                c @ 32..=126 => Some(c as usize - 32),
                c @ 160..=255 => Some(c as usize - 160 + 95),
                _ => None,
            };
            match cell {
                Some(n) => {
                    let glyph = 6 + n * (CHAR_W * CHAR_H) as usize;
                    for j in 0..CHAR_H * scale {
                        for i in 0..CHAR_W * scale {
                            let cover = FONT[glyph + (j / scale * CHAR_W + i / scale) as usize];
                            if cover != 0 {
                                self.dot(at_x + i, at_y + j, color, cover as u32);
                            }
                        }
                    }
                }
                None => self.frame(at_x + scale, at_y + 4 * scale, (CHAR_W - 2) * scale, (CHAR_H - 8) * scale, scale, color),
            }
            at_x += CHAR_W * scale;
        }
    }

    /// Shows it in the canvas element whose `id` is `id`.
    pub fn show(&self, win: &Window, id: &str) -> Result<()> {
        if self.px.is_empty() {
            return Ok(());
        }
        win.present(id, &self.px, self.width as u32, self.height as u32, self.width as u32)
    }
}

/// Pseudo-random numbers for games (not for secrets).
#[derive(Clone, Debug)]
pub struct Rng(u64);

impl Rng {
    /// The same `seed` gives the same numbers; `sys::clock_ns()` makes each
    /// run different.
    pub fn new(seed: u64) -> Rng {
        Rng(seed)
    }

    pub fn next(&mut self) -> u64 {
        // splitmix64
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }

    /// From `low` up to, not including, `high`.
    pub fn range(&mut self, low: i32, high: i32) -> i32 {
        let span = (high as i64 - low as i64).max(1) as u64;
        (low as i64 + (self.next() % span) as i64) as i32
    }
}
