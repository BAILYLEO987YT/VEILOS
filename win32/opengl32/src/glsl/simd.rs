//! Four floats at a time: the functions SSE2 has no instruction for. No
//! libm here; each says how far off it may be.

use core::arch::x86_64::*;

pub type F = __m128;

#[inline(always)]
pub fn sp(x: f32) -> F {
    unsafe { _mm_set1_ps(x) }
}
#[inline(always)]
fn si(x: i32) -> __m128i {
    unsafe { _mm_set1_epi32(x) }
}
/// m ? a : b.
#[inline(always)]
pub fn sel(m: F, a: F, b: F) -> F {
    unsafe { _mm_or_ps(_mm_and_ps(m, a), _mm_andnot_ps(m, b)) }
}
#[inline(always)]
pub fn abs(x: F) -> F {
    unsafe { _mm_andnot_ps(sp(-0.0), x) }
}
#[inline(always)]
fn mad(a: F, b: F, c: F) -> F {
    unsafe { _mm_add_ps(_mm_mul_ps(a, b), c) }
}

/// Towards zero. Values of 2^23 and more are whole already.
#[inline(always)]
pub fn trunc(x: F) -> F {
    unsafe {
        let small = _mm_cmplt_ps(abs(x), sp(8388608.0));
        let t = _mm_cvtepi32_ps(_mm_cvttps_epi32(x));
        // Keep the sign of zero.
        let t = _mm_or_ps(t, _mm_and_ps(x, sp(-0.0)));
        sel(small, t, x)
    }
}
#[inline(always)]
pub fn floor(x: F) -> F {
    unsafe {
        let t = trunc(x);
        _mm_sub_ps(t, _mm_and_ps(_mm_cmpgt_ps(t, x), sp(1.0)))
    }
}
#[inline(always)]
pub fn ceil(x: F) -> F {
    unsafe {
        let t = trunc(x);
        _mm_add_ps(t, _mm_and_ps(_mm_cmplt_ps(t, x), sp(1.0)))
    }
}
/// To the nearest, halves to even.
#[inline(always)]
pub fn round_even(x: F) -> F {
    unsafe {
        let small = _mm_cmplt_ps(abs(x), sp(8388608.0));
        sel(small, _mm_or_ps(_mm_cvtepi32_ps(_mm_cvtps_epi32(x)), _mm_and_ps(x, sp(-0.0))), x)
    }
}

/// sin(x) (`cos`: cos(x)): within about 1e-7 for |x| up to a few thousand,
/// where the reduction stays exact enough.
#[inline(always)]
pub fn sin_cos(x: F, cos: bool) -> F {
    unsafe {
        // Quadrants of pi/2, the constant in three parts.
        let q = _mm_cvtps_epi32(_mm_mul_ps(x, sp(core::f32::consts::FRAC_2_PI)));
        let k = _mm_cvtepi32_ps(q);
        let r = mad(k, sp(-1.5703125), x);
        let r = mad(k, sp(-4.837512969970703e-4), r);
        let r = mad(k, sp(-7.549789948768648e-8), r);
        let r2 = _mm_mul_ps(r, r);
        let s = mad(mad(mad(sp(-1.9515295891e-4), r2, sp(8.3321608736e-3)), r2, sp(-1.6666654611e-1)), _mm_mul_ps(r2, r), r);
        let c = mad(mad(mad(sp(2.443315711809948e-5), r2, sp(-1.388731625493765e-3)), r2, sp(4.166664568298827e-2)), _mm_mul_ps(r2, r2), mad(r2, sp(-0.5), sp(1.0)));
        let q = if cos { _mm_add_epi32(q, si(1)) } else { q };
        let odd = _mm_castsi128_ps(_mm_cmpeq_epi32(_mm_and_si128(q, si(1)), si(1)));
        let neg = _mm_castsi128_ps(_mm_slli_epi32::<30>(_mm_and_si128(q, si(2))));
        _mm_xor_ps(sel(odd, c, s), neg)
    }
}

/// 2^x, relative error about 2e-7.
#[inline(always)]
pub fn exp2(x: F) -> F {
    unsafe {
        let nan = _mm_cmpunord_ps(x, x);
        let x0 = x;
        let x = _mm_max_ps(_mm_min_ps(x, sp(129.0)), sp(-151.0));
        let k = _mm_cvtps_epi32(x);
        let f = _mm_mul_ps(_mm_sub_ps(x, _mm_cvtepi32_ps(k)), sp(core::f32::consts::LN_2));
        let p = mad(mad(mad(mad(mad(mad(sp(1.0 / 720.0), f, sp(1.0 / 120.0)), f, sp(1.0 / 24.0)), f, sp(1.0 / 6.0)), f, sp(0.5)), f, sp(1.0)), f, sp(1.0));
        // The scale in two steps, so 2^128 and denormals come out right.
        let h = _mm_srai_epi32::<1>(k);
        let s1 = _mm_castsi128_ps(_mm_slli_epi32::<23>(_mm_add_epi32(h, si(127))));
        let s2 = _mm_castsi128_ps(_mm_slli_epi32::<23>(_mm_add_epi32(_mm_sub_epi32(k, h), si(127))));
        sel(nan, x0, _mm_mul_ps(_mm_mul_ps(p, s1), s2))
    }
}

/// log2(x), absolute error about 2e-7 near 1, a unit in the last place
/// elsewhere; -inf at 0, NaN below.
#[inline(always)]
pub fn log2(x: F) -> F {
    unsafe {
        let tiny = _mm_cmplt_ps(x, sp(f32::MIN_POSITIVE));
        let y = sel(tiny, _mm_mul_ps(x, sp(16777216.0)), x);
        let i = _mm_castps_si128(y);
        // The mantissa in [sqrt(1/2), sqrt(2)).
        let e = _mm_srai_epi32::<23>(_mm_sub_epi32(i, si(0x3F3504F3)));
        let m = _mm_castsi128_ps(_mm_sub_epi32(i, _mm_slli_epi32::<23>(e)));
        let ef = _mm_sub_ps(_mm_cvtepi32_ps(e), _mm_and_ps(tiny, sp(24.0)));
        // ln(m) = 2 atanh((m - 1) / (m + 1)).
        let s = _mm_div_ps(_mm_sub_ps(m, sp(1.0)), _mm_add_ps(m, sp(1.0)));
        let s2 = _mm_mul_ps(s, s);
        let p = mad(mad(mad(mad(sp(0.32059889797), s2, sp(0.41219858311)), s2, sp(0.57707802127)), s2, sp(0.96179669393)), s2, sp(2.8853900818));
        let r = mad(p, s, ef);
        let r = sel(_mm_cmpeq_ps(x, sp(f32::INFINITY)), x, r);
        let r = sel(_mm_cmpeq_ps(x, sp(0.0)), sp(f32::NEG_INFINITY), r);
        sel(_mm_or_ps(_mm_cmplt_ps(x, sp(0.0)), _mm_cmpunord_ps(x, x)), sp(f32::NAN), r)
    }
}

/// x^y for x >= 0 (undefined below, where this gives NaN); 0^0 is 1.
#[inline(always)]
pub fn pow(x: F, y: F) -> F {
    unsafe {
        let r = exp2(_mm_mul_ps(y, log2(x)));
        let r = sel(_mm_cmpeq_ps(x, sp(1.0)), sp(1.0), r);
        sel(_mm_cmpeq_ps(y, sp(0.0)), sp(1.0), r)
    }
}

/// atan(y / x) in the right quadrant, within about 3e-7.
#[inline(always)]
pub fn atan2(y: F, x: F) -> F {
    unsafe {
        let (ay, ax) = (abs(y), abs(x));
        let swap = _mm_cmpgt_ps(ay, ax);
        let (num, den) = (sel(swap, ax, ay), sel(swap, ay, ax));
        let t = _mm_div_ps(num, den);
        let t = sel(_mm_cmpeq_ps(den, sp(0.0)), sp(0.0), t);
        let t = sel(_mm_cmpeq_ps(num, sp(f32::INFINITY)), sp(1.0), t);
        // Down to |t| <= tan(pi/8).
        let big = _mm_cmpgt_ps(t, sp(0.41421356));
        let u = sel(big, _mm_div_ps(_mm_sub_ps(t, sp(1.0)), _mm_add_ps(t, sp(1.0))), t);
        let u2 = _mm_mul_ps(u, u);
        let p = mad(mad(mad(sp(8.05374449538e-2), u2, sp(-1.38776856032e-1)), u2, sp(1.99777106478e-1)), u2, sp(-3.33329491539e-1));
        let r = mad(_mm_mul_ps(p, u2), u, u);
        let r = _mm_add_ps(r, _mm_and_ps(big, sp(core::f32::consts::FRAC_PI_4)));
        let r = sel(swap, _mm_sub_ps(sp(core::f32::consts::FRAC_PI_2), r), r);
        let xneg = _mm_castsi128_ps(_mm_srai_epi32::<31>(_mm_castps_si128(x)));
        let r = sel(xneg, _mm_sub_ps(sp(core::f32::consts::PI), r), r);
        _mm_or_ps(r, _mm_and_ps(y, sp(-0.0)))
    }
}

/// asin(x): through atan2(x, sqrt(1 - x^2)).
#[inline(always)]
pub fn asin(x: F) -> F {
    unsafe { atan2(x, _mm_sqrt_ps(_mm_mul_ps(_mm_sub_ps(sp(1.0), x), _mm_add_ps(sp(1.0), x)))) }
}
#[inline(always)]
pub fn acos(x: F) -> F {
    unsafe { atan2(_mm_sqrt_ps(_mm_mul_ps(_mm_sub_ps(sp(1.0), x), _mm_add_ps(sp(1.0), x))), x) }
}

/// To unsigned integers: 0 below 0, all ones above 2^32.
#[inline(always)]
pub fn to_u32(x: F) -> __m128i {
    unsafe {
        let x = _mm_max_ps(x, sp(0.0));
        let big = _mm_cmpge_ps(x, sp(2147483648.0));
        let lo = _mm_cvttps_epi32(_mm_sub_ps(x, _mm_and_ps(big, sp(2147483648.0))));
        let v = _mm_xor_si128(lo, _mm_and_si128(_mm_castps_si128(big), si(i32::MIN)));
        let over = _mm_castps_si128(_mm_cmpge_ps(x, sp(4294967296.0)));
        _mm_or_si128(v, over)
    }
}
#[inline(always)]
pub fn from_u32(x: __m128i) -> F {
    unsafe {
        let hi = _mm_cvtepi32_ps(_mm_srli_epi32::<16>(x));
        let lo = _mm_cvtepi32_ps(_mm_and_si128(x, si(0xFFFF)));
        mad(hi, sp(65536.0), lo)
    }
}
