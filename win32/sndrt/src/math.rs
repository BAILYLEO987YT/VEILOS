//! Powers and logarithms, for decibels (there is no C runtime to ask).

const LN_2: f64 = core::f64::consts::LN_2;

/// 2 to the `x`, for |x| < 1000.
fn exp2(x: f64) -> f64 {
    let mut whole = x as i64;
    if (whole as f64) > x {
        whole -= 1;
    }
    // e^(f ln 2) by its series: f ln 2 is below 0.7.
    let f = (x - whole as f64) * LN_2;
    let (mut term, mut sum) = (1.0, 1.0);
    for n in 1..18 {
        term *= f / n as f64;
        sum += term;
    }
    sum * f64::from_bits(((whole + 1023) as u64) << 52)
}

/// The base-2 logarithm of a normal positive number.
fn log2(x: f64) -> f64 {
    let bits = x.to_bits();
    let e = ((bits >> 52) & 0x7FF) as i64 - 1023;
    let m = f64::from_bits((bits & 0x000F_FFFF_FFFF_FFFF) | (1023 << 52)); // 1 to 2
    // ln m = 2 atanh((m - 1) / (m + 1)), its argument below 1/3.
    let t = (m - 1.0) / (m + 1.0);
    let t2 = t * t;
    let (mut p, mut sum) = (t, 0.0);
    let mut k = 1;
    while k < 40 {
        sum += p / k as f64;
        p *= t2;
        k += 2;
    }
    e as f64 + 2.0 * sum / LN_2
}

/// Decibels as an amplitude factor.
pub fn db_to_gain(db: f64) -> f64 {
    exp2(db / 20.0 * core::f64::consts::LOG2_10)
}

/// An amplitude factor (above 0) in decibels.
pub fn gain_to_db(g: f64) -> f64 {
    20.0 * log2(g) / core::f64::consts::LOG2_10
}
