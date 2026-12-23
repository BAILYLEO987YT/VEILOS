//! Fixed point for the transforms: values in i64 with 28 fraction bits
//! (`Q28`), which leaves room for sums 32 times full scale, and factors with
//! 30. A damaged file can go past that: the products wrap, and what comes
//! out is noise, clipped to full scale.
//!
//! And sine and cosine in (software) floating point, for making tables.

/// `a` times the Q30 factor `b`.
#[inline(always)]
pub fn mul(a: i64, b: i64) -> i64 {
    a.wrapping_mul(b).wrapping_add(1 << 29) >> 30
}

/// Q28 to a 24-bit sample.
#[inline(always)]
pub fn sample(v: i64) -> i32 {
    clip24(v.wrapping_add(1 << 4) >> 5)
}

#[inline(always)]
pub fn clip24(v: i64) -> i32 {
    v.clamp(-(1 << 23), (1 << 23) - 1) as i32
}

/// A factor from -1 to 1 (or a little past) in Q30.
pub fn q30(v: f64) -> i64 {
    let v = v * (1u64 << 30) as f64;
    (if v < 0.0 { v - 0.5 } else { v + 0.5 }) as i64
}

pub const PI: f64 = core::f64::consts::PI;

/// The sine and cosine of `x`, for |x| up to a few thousand.
pub fn sin_cos(x: f64) -> (f64, f64) {
    // To within pi/4 of a multiple of pi/2, then Taylor's series.
    let q = x / (PI / 2.0);
    let n = (if q < 0.0 { q - 0.5 } else { q + 0.5 }) as i64;
    let r = x - n as f64 * (PI / 2.0);
    let r2 = r * r;
    let (mut s, mut c) = (0.0, 0.0);
    let mut k = 9;
    while k > 0 {
        let d = 2.0 * k as f64;
        s = (1.0 + s) * -r2 / (d * (d + 1.0));
        c = (1.0 + c) * -r2 / (d * (d - 1.0));
        k -= 1;
    }
    let (s, c) = (r * (1.0 + s), 1.0 + c);
    match n & 3 {
        0 => (s, c),
        1 => (c, -s),
        2 => (-s, -c),
        _ => (-c, s),
    }
}

pub fn sin(x: f64) -> f64 {
    sin_cos(x).0
}

pub fn cos(x: f64) -> f64 {
    sin_cos(x).1
}
