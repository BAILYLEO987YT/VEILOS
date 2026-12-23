//! The few floating-point functions the viewer needs, which `core` doesn't
//! have without a maths library, and 2 x 3 matrices. The same code runs in
//! the kernel (software floating point) and on the host, so a page comes out
//! the same in both.

pub const PI: f64 = core::f64::consts::PI;

/// `v` as an i32, clamped to +-2^29 (two can be added or taken away); 0
/// for NaN.
#[inline]
pub fn to_i32(v: f64) -> i32 {
    (v as i64).clamp(-(1 << 29), 1 << 29) as i32
}

#[inline]
pub fn floor(v: f64) -> f64 {
    if !(v > -9.0e15 && v < 9.0e15) {
        return v;
    }
    let t = v as i64 as f64;
    if t > v { t - 1.0 } else { t }
}

#[inline]
pub fn ceil(v: f64) -> f64 {
    -floor(-v)
}

#[inline]
pub fn round(v: f64) -> f64 {
    floor(v + 0.5)
}

pub fn sqrt(v: f64) -> f64 {
    if !(v > 0.0) || v == f64::INFINITY {
        return if v > 0.0 { v } else { 0.0 };
    }
    // Half the exponent, then Newton's method.
    let mut x = f64::from_bits((v.to_bits() >> 1) + (1023u64 << 51));
    for _ in 0..5 {
        x = 0.5 * (x + v / x);
    }
    x
}

pub fn hypot(x: f64, y: f64) -> f64 {
    sqrt(x * x + y * y)
}

/// (sin, cos) of `a` radians.
pub fn sin_cos(a: f64) -> (f64, f64) {
    if !(a.abs() < 1.0e9) {
        return (0.0, 1.0);
    }
    // To [-pi/4, pi/4] and a quadrant.
    let q = round(a / (PI / 2.0));
    let r = a - q * (PI / 2.0);
    let r2 = r * r;
    let s = r * (1.0 + r2 * (-1.0 / 6.0 + r2 * (1.0 / 120.0 + r2 * (-1.0 / 5040.0 + r2 * (1.0 / 362880.0 - r2 / 39916800.0)))));
    let c = 1.0 + r2 * (-0.5 + r2 * (1.0 / 24.0 + r2 * (-1.0 / 720.0 + r2 * (1.0 / 40320.0 - r2 / 3628800.0))));
    match (q as i64).rem_euclid(4) {
        0 => (s, c),
        1 => (c, -s),
        2 => (-s, -c),
        _ => (-c, s),
    }
}

/// The angle of (x, y), in (-pi, pi].
pub fn atan2(y: f64, x: f64) -> f64 {
    if x == 0.0 && y == 0.0 || x.is_nan() || y.is_nan() {
        return 0.0;
    }
    let (ax, ay) = (x.abs(), y.abs());
    let (lo, hi) = if ax < ay { (ax, ay) } else { (ay, ax) };
    let mut t = if hi.is_infinite() { 0.0 } else { lo / hi };
    // atan(t) = 2 atan(t / (1 + sqrt(1 + t^2))), twice: t below 0.2.
    t /= 1.0 + sqrt(1.0 + t * t);
    t /= 1.0 + sqrt(1.0 + t * t);
    let t2 = t * t;
    let mut sum = 0.0;
    let mut k = 21i32;
    while k > 0 {
        sum = 1.0 / k as f64 - t2 * sum;
        k -= 2;
    }
    let mut a = 4.0 * t * sum;
    if ax < ay {
        a = PI / 2.0 - a;
    }
    if x < 0.0 {
        a = PI - a;
    }
    if y < 0.0 { -a } else { a }
}

const LN2: f64 = core::f64::consts::LN_2;

pub fn exp(x: f64) -> f64 {
    if x.is_nan() {
        return 0.0;
    }
    if x > 700.0 {
        return f64::MAX;
    }
    if x < -700.0 {
        return 0.0;
    }
    let k = round(x / LN2);
    let r = x - k * LN2;
    let mut term = 1.0;
    let mut sum = 1.0;
    for i in 1..14 {
        term *= r / i as f64;
        sum += term;
    }
    sum * f64::from_bits(((1023 + k as i64) as u64) << 52)
}

/// The natural logarithm; a large negative number at 0 and below.
pub fn ln(x: f64) -> f64 {
    if !(x > 1.0e-300) {
        return -700.0;
    }
    if x == f64::INFINITY {
        return 710.0;
    }
    let bits = x.to_bits();
    let mut e = ((bits >> 52) & 0x7FF) as i64 - 1023;
    let mut m = f64::from_bits((bits & ((1 << 52) - 1)) | (1023u64 << 52));
    if m > 1.4142135623730951 {
        m *= 0.5;
        e += 1;
    }
    let t = (m - 1.0) / (m + 1.0);
    let t2 = t * t;
    let mut sum = 0.0;
    let mut k = 21i32;
    while k > 0 {
        sum = 1.0 / k as f64 + t2 * sum;
        k -= 2;
    }
    2.0 * t * sum + e as f64 * LN2
}

pub fn pow(x: f64, y: f64) -> f64 {
    if y == 0.0 {
        1.0
    } else if y == 1.0 {
        x
    } else if x == 0.0 {
        0.0
    } else if x < 0.0 {
        // Only a whole power of a negative number is real.
        let r = exp(y * ln(-x));
        if floor(y) != y { 0.0 } else if (y as i64) % 2 != 0 { -r } else { r }
    } else {
        exp(y * ln(x))
    }
}

/// x' = a x + c y + e, y' = b x + d y + f, as PDF writes [a b c d e f].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Matrix {
    pub a: f64,
    pub b: f64,
    pub c: f64,
    pub d: f64,
    pub e: f64,
    pub f: f64,
}

impl Matrix {
    pub const IDENTITY: Matrix = Matrix { a: 1.0, b: 0.0, c: 0.0, d: 1.0, e: 0.0, f: 0.0 };

    pub const fn new(a: f64, b: f64, c: f64, d: f64, e: f64, f: f64) -> Matrix {
        Matrix { a, b, c, d, e, f }
    }

    pub const fn translate(e: f64, f: f64) -> Matrix {
        Matrix::new(1.0, 0.0, 0.0, 1.0, e, f)
    }

    pub const fn scale(a: f64, d: f64) -> Matrix {
        Matrix::new(a, 0.0, 0.0, d, 0.0, 0.0)
    }

    /// This, then `o`.
    pub fn then(&self, o: &Matrix) -> Matrix {
        Matrix {
            a: self.a * o.a + self.b * o.c,
            b: self.a * o.b + self.b * o.d,
            c: self.c * o.a + self.d * o.c,
            d: self.c * o.b + self.d * o.d,
            e: self.e * o.a + self.f * o.c + o.e,
            f: self.e * o.b + self.f * o.d + o.f,
        }
    }

    #[inline]
    pub fn apply(&self, x: f64, y: f64) -> (f64, f64) {
        (self.a * x + self.c * y + self.e, self.b * x + self.d * y + self.f)
    }

    pub fn det(&self) -> f64 {
        self.a * self.d - self.b * self.c
    }

    pub fn is_finite(&self) -> bool {
        [self.a, self.b, self.c, self.d, self.e, self.f].iter().all(|v| v.is_finite())
    }

    pub fn invert(&self) -> Option<Matrix> {
        let det = self.det();
        if !(det.abs() > 1.0e-18) || !self.is_finite() {
            return None;
        }
        let m = Matrix {
            a: self.d / det,
            b: -self.b / det,
            c: -self.c / det,
            d: self.a / det,
            e: (self.c * self.f - self.d * self.e) / det,
            f: (self.b * self.e - self.a * self.f) / det,
        };
        m.is_finite().then_some(m)
    }

    /// How much it enlarges, on average.
    pub fn mean_scale(&self) -> f64 {
        sqrt(self.det().abs())
    }

    /// The box around `r` = (x0, y0, x1, y1) once transformed.
    pub fn bounds(&self, r: [f64; 4]) -> [f64; 4] {
        let p = [self.apply(r[0], r[1]), self.apply(r[2], r[1]), self.apply(r[2], r[3]), self.apply(r[0], r[3])];
        let mut o = [f64::MAX, f64::MAX, f64::MIN, f64::MIN];
        for (x, y) in p {
            o[0] = o[0].min(x);
            o[1] = o[1].min(y);
            o[2] = o[2].max(x);
            o[3] = o[3].max(y);
        }
        o
    }
}
