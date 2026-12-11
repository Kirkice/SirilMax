// SPDX-License-Identifier: GPL-3.0-or-later
// Siril 0.99.11 filters/rgradient.c, core/arithm.c and core/sleef.h.
// Copyright (C) 2005-2011 Francois Meyer; (C) 2012-2021 team free-astro.
// SLEEF scalar polynomials: Naoki Shibata and contributors 2010-2021,
// modifications by Ingo Weyrich; Boost Software License 1.0,
// see docs/LICENSE-BSL-1.0.txt.

use crate::{fits::FitsImage, stats};
use std::io;

fn invalid(text: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, text)
}

// Integer truncation follows the original single reflection, not a periodic
// mirror sampler or interpolation. C accesses outside the buffer after a second
// crossing; reject that undefined case before publishing any output.
fn reflected(value: f64, last: usize) -> io::Result<usize> {
    let value = if value < 0.0 {
        value.abs()
    } else if value > last as f64 {
        2.0 * last as f64 - value
    } else {
        value
    };
    if !value.is_finite() || value <= -1.0 || value >= last as f64 + 1.0 {
        return Err(invalid(
            "rotational gradient displacement exceeds the reflected image",
        ));
    }
    Ok((value as isize).max(0) as usize)
}

/// Native nearest-neighbor rotational gradient; the center uses display axes.
/// Returns false for the original command's out-of-range-center diagnostic.
pub fn rgradient(image: &mut FitsImage, xc: f64, yc: f64, dr: f64, angle: f64) -> io::Result<bool> {
    if ![xc, yc, dr, angle].into_iter().all(f64::is_finite) {
        return Err(invalid("rotational gradient parameters must be finite"));
    }
    let width = image.width() as usize;
    let height = image.height() as usize;
    if xc >= width as f64 || yc >= height as f64 {
        return Ok(false);
    }
    let integer = image.bitpix() > 0;
    if !(image.unscaled_integer() || image.unscaled_float()) {
        return Err(invalid(
            "rotational gradient requires 8/16-bit integer or 32-bit float input",
        ));
    }
    let zero = if image.signed_short() { 32768.0 } else { 0.0 };
    let source_scale = if image.bitpix() == 8 {
        1.0_f32 / 255.0
    } else {
        1.0_f32 / 65535.0
    };
    let neighbor_scale = 1.0_f32 / 65535.0;
    let plane_len = width * height;
    let source = image.samples();
    let mut output = Vec::new();
    output
        .try_reserve_exact(source.len())
        .map_err(io::Error::other)?;
    output.resize(source.len(), 0.0);
    let radians = (std::f64::consts::PI / 180.0) * angle;
    if (radians * std::f64::consts::FRAC_2_PI).abs() >= i32::MAX as f64 - 4.0 {
        return Err(invalid(
            "rotational gradient angle exceeds the native reduction range",
        ));
    }
    for y in 0..height {
        for x in 0..width {
            let dx = x as f64 - xc;
            let dy = y as f64 - yc;
            let radius = (dx * dx + dy * dy).sqrt() - dr;
            let theta = atan2(dy, dx);
            let sample = |a: f64| -> io::Result<usize> {
                let (sin, cos) = sincos(a);
                let xx = reflected(xc + radius * cos, width - 1)?;
                let yy = reflected(yc + radius * sin, height - 1)?;
                Ok((height - 1 - yy) * width + xx)
            };
            let positive = sample(theta + radians)?;
            let negative = sample(theta - radians)?;
            let destination = (height - 1 - y) * width + x;
            for channel in 0..image.channels() {
                let base = channel * plane_len;
                let convert = |index: usize, scale: f32| {
                    let value = (source[base + index] + zero) as f32;
                    if integer { value * scale } else { value }
                };
                let mut value = convert(destination, source_scale) * 2.0;
                value -= convert(positive, neighbor_scale);
                value -= convert(negative, neighbor_scale);
                value = value.clamp(0.0, 1.0);
                output[base + destination] = if integer {
                    f64::from(stats::float_to_ushort_range(value))
                } else {
                    f64::from(value)
                };
            }
        }
    }
    *image = image.processed_image(if integer { 16 } else { -32 }, output, None);
    Ok(true)
}

// Scalar SLEEF atan2/xsincos are required because truncating transformed
// coordinates magnifies a one-ulp trigonometric difference into a whole pixel.
fn atan2(y: f64, x: f64) -> f64 {
    let (mut a, mut b) = (y.abs(), x);
    let mut q = 0;
    if b < 0.0 {
        b = -b;
        q = -2;
    }
    if a > b {
        (a, b) = (-b, a);
        q += 1;
    }
    let s = a / b;
    let t = s * s;
    let mut u = -1.88796008463073496563746e-05;
    for coefficient in [
        0.000209850076645816976906797,
        -0.00110611831486672482563471,
        0.00370026744188713119232403,
        -0.00889896195887655491740809,
        0.016599329773529201970117,
        -0.0254517624932312641616861,
        0.0337852580001353069993897,
        -0.0407629191276836500001934,
        0.0466667150077840625632675,
        -0.0523674852303482457616113,
        0.0587666392926673580854313,
        -0.0666573579361080525984562,
        0.0769219538311769618355029,
        -0.090908995008245008229153,
        0.111111105648261418443745,
        -0.14285714266771329383765,
        0.199999999996591265594148,
        -0.333333333333311110369124,
    ] {
        u = u * t + coefficient;
    }
    let r = (q as f64 * std::f64::consts::FRAC_PI_2 + (u * t * s + s))
        * if x.is_sign_negative() { -1.0 } else { 1.0 };
    let r = if x == 0.0 {
        std::f64::consts::FRAC_PI_2
    } else {
        r
    };
    let r = if y == 0.0 {
        if x.is_sign_negative() {
            std::f64::consts::PI
        } else {
            0.0
        }
    } else {
        r
    };
    r * if y.is_sign_negative() { -1.0 } else { 1.0 }
}

fn sincos(d: f64) -> (f64, f64) {
    const PI4_A: f64 = 0.7853981554508209228515625;
    const PI4_B: f64 = 0.794662735614792836713604629039764404296875e-8;
    const PI4_C: f64 = 0.306161699786838294306516483068750264552437361480769e-16;
    let q = (d * (2.0 * std::f64::consts::FRAC_1_PI)).round() as i32;
    let mut t = d;
    t = -(q as f64) * (PI4_A * 2.0) + t;
    t = -(q as f64) * (PI4_B * 2.0) + t;
    t = -(q as f64) * (PI4_C * 2.0) + t;
    let s = t * t;
    let mut u = 1.58938307283228937328511e-10;
    for coefficient in [
        -2.50506943502539773349318e-08,
        2.75573131776846360512547e-06,
        -0.000198412698278911770864914,
        0.0083333333333191845961746,
        -0.166666666666666130709393,
    ] {
        u = u * s + coefficient;
    }
    let mut sin = t + u * s * t;
    let mut u = -1.13615350239097429531523e-11;
    for coefficient in [
        2.08757471207040055479366e-09,
        -2.75573144028847567498567e-07,
        2.48015872890001867311915e-05,
        -0.00138888888888714019282329,
        0.0416666666666665519592062,
        -0.5,
    ] {
        u = u * s + coefficient;
    }
    let mut cos = u * s + 1.0;
    if q & 1 != 0 {
        std::mem::swap(&mut sin, &mut cos);
    }
    if q & 2 != 0 {
        sin = -sin;
    }
    if (q + 1) & 2 != 0 {
        cos = -cos;
    }
    (sin, cos)
}
