//! DirectSound's volume and pan (hundredths of a decibel) as what a kernel
//! stream takes.

/// 2 to the `x`, for x from -1000 to 0 (there's no maths library).
fn exp2(x: f64) -> f64 {
    let whole = x as i64 - 1; // so the rest is 0 to 1
    let f = (x - whole as f64) * core::f64::consts::LN_2;
    let (mut term, mut sum) = (1.0, 1.0);
    for n in 1..20 {
        term *= f / n as f64;
        sum += term;
    }
    sum * f64::from_bits(((whole + 1023) as u64) << 52)
}

/// Hundredths of a decibel, 0 or below, as 0 to 0xFFFF. -10,000 is silence.
fn level(hundredths: i32) -> u64 {
    if hundredths <= -10_000 {
        return 0;
    }
    (exp2(hundredths.min(0) as f64 / 2000.0 * core::f64::consts::LOG2_10) * 65535.0 + 0.5) as u64
}

/// Left and right (VEIL_SOUND's volume): pan turns down the side it leaves,
/// and the primary buffer's volume and pan come on top.
pub fn stereo(volume: i32, pan: i32, primary_volume: i32, primary_pan: i32) -> u64 {
    let left = volume + primary_volume - pan.max(0) - primary_pan.max(0);
    let right = volume + primary_volume + pan.min(0) + primary_pan.min(0);
    level(left) | level(right) << 16
}
