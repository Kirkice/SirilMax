//! Scalar single-precision SLEEF routines used to build the LMMSE gamma tables.
//! Ported from librtprocess's `src/include/sleef.h`.
//! Copyright Naoki Shibata and contributors 2010–2021. Modified by Ingo Weyrich.
//! Distributed under the Boost Software License, Version 1.0 (see
//! `docs/LICENSE-BSL-1.0.txt`).

fn scale_pow2(x: f32, exp: i32) -> f32 {
    let sign = exp >> 31;
    let m = (((sign + exp) >> 6) - sign) << 4;
    let remaining = exp - 4 * m;
    let u = f32::from_bits(((m + 127) as u32) << 23);
    let u = u * u;
    x * u * u * f32::from_bits(((remaining + 127) as u32) << 23)
}

// The LUT only calls this with positive finite arguments.
pub(super) fn log(d: f32) -> f32 {
    let d_scaled = d * 0.7071;
    let small = d_scaled < 5.421_011e-20;
    let e = if small {
        d_scaled * 1.844_674_4e19
    } else {
        d_scaled
    };
    let e = ((e.to_bits() >> 23) & 255) as i32 - if small { 190 } else { 126 };
    let m = scale_pow2(d, -e);
    let x = (m - 1.0) / (m + 1.0);
    let x2 = x * x;
    let t = 0.237_159_97 * x2 + 0.285_279;
    let t = t * x2 + 0.400_005_52;
    let t = t * x2 + 0.666_666_57;
    let t = t * x2 + 2.0;
    x * t + std::f32::consts::LN_2 * e as f32
}

pub(super) fn exp(d: f32) -> f32 {
    if d <= -104.0 {
        return 0.0;
    }
    // The reference calls rint on the f32 product widened to double.
    let q = (d * std::f32::consts::LOG2_E).round_ties_even() as i32;
    let s = q as f32 * -0.693_145_75 + d;
    let s = q as f32 * -1.428_606_8e-6 + s;
    let u = 0.001_363_246_5 * s + 0.008_365_969;
    let u = u * s + 0.041_671_082;
    let u = u * s + 0.166_665_52;
    let u = u * s + 0.499_999_85;
    scale_pow2(s * (s * u + 1.0) + 1.0, q)
}
