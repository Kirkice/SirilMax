// SPDX-License-Identifier: LGPL-2.1-or-later
//! Rust ports of glibc 2.31 scalar float math; no host CRT dependency.
//!
//! Sources: https://github.com/bminor/glibc/tree/glibc-2.31/sysdeps/ieee754/flt-32
//! e_atan2f.c, s_atanf.c, e_hypotf.c, s_sinf.c, s_cosf.c,
//! s_sincosf.h, sincosf_poly.h and s_sincosf_data.c.
//! Float atan has no x86_64 multiarch override (the dispatched atan is double).
//! Sine/cosine use the non-FMA SSE2 polynomial, with explicit f64 intermediates.
//! Floating-point exception flags and errno are not part of this interface.
//
// Copyright (C) 1993 by Sun Microsystems, Inc. All rights reserved.
// Developed at SunPro, a Sun Microsystems, Inc. business.
// Permission to use, copy, modify, and distribute this software is freely
// granted, provided that this notice is preserved.
// Float conversion by Ian Lance Taylor, Cygnus Support.
//
// Sine/cosine portions: Copyright (C) 2018-2020 Free Software Foundation, Inc.
// This file contains portions of the GNU C Library, distributed under the GNU
// Lesser General Public License, version 2.1 or (at your option) any later
// version, WITHOUT ANY WARRANTY; without even the implied warranty of
// MERCHANTABILITY or FITNESS FOR A PARTICULAR PURPOSE.
// See https://www.gnu.org/licenses/old-licenses/lgpl-2.1.html for the license.

const PI: f32 = f32::from_bits(0x40490fdb);
const PI_2: f32 = f32::from_bits(0x3fc90fdb);
const PI_4: f32 = f32::from_bits(0x3f490fdb);
const PI_LO: f32 = f32::from_bits(0xb3bbbd2e);

fn atan(mut x: f32) -> f32 {
    const HI: [f32; 4] = [
        f32::from_bits(0x3eed6338),
        f32::from_bits(0x3f490fda),
        f32::from_bits(0x3f7b985e),
        f32::from_bits(0x3fc90fda),
    ];
    const LO: [f32; 4] = [
        f32::from_bits(0x31ac3769),
        f32::from_bits(0x33222168),
        f32::from_bits(0x33140fb4),
        f32::from_bits(0x33a22168),
    ];
    // The decimal literal in upstream aT[0] rounds to 0x3eaaaaab;
    // its adjacent source comment says 0x3eaaaaaa incorrectly.
    const A: [f32; 11] = [
        3.3333334327e-1,
        -2.0000000298e-1,
        1.4285714924e-1,
        -1.1111110449e-1,
        9.0908870101e-2,
        -7.6918758452e-2,
        6.6610731184e-2,
        -5.8335702866e-2,
        4.9768779427e-2,
        -3.6531571299e-2,
        1.6285819933e-2,
    ];
    let bits = x.to_bits();
    let ix = bits & 0x7fffffff;
    if ix >= 0x4c000000 {
        if ix > 0x7f800000 {
            return x + x;
        }
        return if bits >> 31 == 0 {
            HI[3] + LO[3]
        } else {
            -HI[3] - LO[3]
        };
    }
    let id;
    if ix < 0x3ee00000 {
        if ix < 0x31000000 {
            return x;
        }
        id = None;
    } else {
        x = x.abs();
        if ix < 0x3f980000 {
            if ix < 0x3f300000 {
                id = Some(0);
                x = (2.0 * x - 1.0) / (2.0 + x);
            } else {
                id = Some(1);
                x = (x - 1.0) / (x + 1.0);
            }
        } else if ix < 0x401c0000 {
            id = Some(2);
            x = (x - 1.5) / (1.0 + 1.5 * x);
        } else {
            id = Some(3);
            x = -1.0 / x;
        }
    }
    let z = x * x;
    let w = z * z;
    let s1 = z * (A[0] + w * (A[2] + w * (A[4] + w * (A[6] + w * (A[8] + w * A[10])))));
    let s2 = w * (A[1] + w * (A[3] + w * (A[5] + w * (A[7] + w * A[9]))));
    match id {
        None => x - x * (s1 + s2),
        Some(i) => {
            let z = HI[i] - ((x * (s1 + s2) - LO[i]) - x);
            if bits >> 31 != 0 { -z } else { z }
        }
    }
}

pub(super) fn atan2(y: f32, x: f32) -> f32 {
    let hx = x.to_bits();
    let hy = y.to_bits();
    let ix = hx & 0x7fffffff;
    let iy = hy & 0x7fffffff;
    if ix > 0x7f800000 || iy > 0x7f800000 {
        return x + y;
    }
    if hx == 0x3f800000 {
        return atan(y);
    }
    let m = ((hy >> 31) & 1) | ((hx >> 30) & 2);
    if iy == 0 {
        return match m {
            0 | 1 => y,
            2 => PI,
            _ => -PI,
        };
    }
    if ix == 0 {
        return if hy >> 31 != 0 { -PI_2 } else { PI_2 };
    }
    if ix == 0x7f800000 {
        return if iy == 0x7f800000 {
            match m {
                0 => PI_4,
                1 => -PI_4,
                2 => 3.0 * PI_4,
                _ => -3.0 * PI_4,
            }
        } else {
            match m {
                0 => 0.0,
                1 => -0.0,
                2 => PI,
                _ => -PI,
            }
        };
    }
    if iy == 0x7f800000 {
        return if hy >> 31 != 0 { -PI_2 } else { PI_2 };
    }
    let k = (iy as i32 - ix as i32) >> 23;
    let z = if k > 60 {
        PI_2 + 0.5 * PI_LO
    } else if hx >> 31 != 0 && k < -60 {
        0.0
    } else {
        atan((y / x).abs())
    };
    match m {
        0 => z,
        1 => -z,
        2 => PI - (z - PI_LO),
        _ => (z - PI_LO) - PI,
    }
}

pub(super) fn hypot(x: f32, y: f32) -> f32 {
    let ha = x.to_bits() & 0x7fffffff;
    let hb = y.to_bits() & 0x7fffffff;
    let signaling = |bits: u32| bits > 0x7f800000 && bits & 0x00400000 == 0;
    if ha == 0x7f800000 && !signaling(hb) {
        return x.abs();
    }
    if hb == 0x7f800000 && !signaling(ha) {
        return y.abs();
    }
    if ha > 0x7f800000 || hb > 0x7f800000 {
        return x.abs() * y.abs();
    }
    if ha == 0 {
        return y.abs();
    }
    if hb == 0 {
        return x.abs();
    }
    let dx = x as f64;
    let dy = y as f64;
    (dx * dx + dy * dy).sqrt() as f32
}

/// Non-FMA glibc sine/cosine, including full-range integer reduction.
pub(super) fn sin_cos(angle: f32) -> (f32, f32) {
    let bits = angle.to_bits();
    let top = (bits >> 20) & 0x7ff;
    if top >= 0x7f8 {
        let nan = angle - angle;
        return (nan, nan);
    }
    if top < 0x398 {
        return (angle, 1.0);
    } // |angle| < 2^-12
    let mut x = angle as f64;
    let mut n = 0i32;
    let mut sign = 0;
    if top >= 0x3f4 {
        // abstop12(pi/4)
        if top < 0x42f {
            // abstop12(120)
            n = ((x * 10680707.430881744) as i32 + 0x800000) >> 24;
            x -= n as f64 * 1.5707963267948966;
        } else {
            const INV: [u32; 24] = [
                0xa2, 0xa2f9, 0xa2f983, 0xa2f9836e, 0xf9836e4e, 0x836e4e44, 0x6e4e4415, 0x4e441529,
                0x441529fc, 0x1529fc27, 0x29fc2757, 0xfc2757d1, 0x2757d1f5, 0x57d1f534, 0xd1f534dd,
                0xf534ddc0, 0x34ddc0db, 0xddc0db62, 0xc0db6295, 0xdb629599, 0x6295993c, 0x95993c43,
                0x993c4390, 0x3c439041,
            ];
            let index = ((bits >> 26) & 15) as usize;
            let xi = (((bits & 0xffffff) | 0x800000) << ((bits >> 23) & 7)) as u64;
            // The low product intentionally has C's uint32_t wraparound.
            let r0 = (xi as u32).wrapping_mul(INV[index]) as u64;
            let r1 = xi * INV[index + 4] as u64;
            let r2 = xi * INV[index + 8] as u64;
            let r = ((r2 >> 32) | (r0 << 32)).wrapping_add(r1);
            let quadrant = r.wrapping_add(1u64 << 61) >> 62;
            x = r.wrapping_sub(quadrant << 62) as i64 as f64 * 3.4061215800865545e-19;
            n = quadrant as i32;
            sign = (bits >> 31) as i32;
        }
    }
    let q = n + sign;
    let s = [1.0, -1.0, -1.0, 1.0][(q & 3) as usize];
    let cs = if q & 2 == 0 { 1.0 } else { -1.0 };
    let x2 = x * x;
    let x = x * s;
    let x3 = x * x2;
    let x4 = x2 * x2;
    let sp = 0.008332178146138854 + x2 * -0.00019517298981385725;
    let cp = cs * -0.001388676379437604 + x2 * (cs * 2.4390450703564542e-05);
    let s0 = x + x3 * -0.16666654943701084;
    let c0 = cs + x2 * (cs * -0.49999999725108224);
    let c0 = c0 + x4 * (cs * 0.041666623324344516);
    let sine = (s0 + (x3 * x2) * sp) as f32;
    let cosine = (c0 + (x4 * x2) * cp) as f32;
    if n & 1 == 0 {
        (sine, cosine)
    } else {
        (cosine, sine)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn glibc_regression_bits() {
        // Generated with ctypes against the glibc 2.31 oracle libm.so.6.
        for (y, x, phase, magnitude) in [
            (0x3f000000, 0x3f800000, 0x3eed6338, 0x3f8f1bbd),
            (0x3f800000, 0xbf800000, 0x4016cbe4, 0x3fb504f3),
            (0xbf800000, 0xbf800000, 0xc016cbe4, 0x3fb504f3),
            (0x00800000, 0x7f000000, 0, 0x7f000000),
            (0x7f000000, 0x00800000, 0x3fc90fdb, 0x7f000000),
            (0x3eaaaaab, 0xbf123456, 0x40273feb, 0x3f29490a),
            (0x41234567, 0xc2345678, 0x403ad0f0, 0x4238e641),
            (1, 2, 0x3eed6338, 2),
            (0x7f000001, 0x7f000002, 0x3f490fda, 0x7f3504f5),
        ] {
            let (y, x) = (f32::from_bits(y), f32::from_bits(x));
            assert_eq!(atan2(y, x).to_bits(), phase);
            assert_eq!(hypot(y, x).to_bits(), magnitude);
        }
        for (input, sin, cos) in [
            (0x3f490fdb, 0x3f3504f3, 0x3f3504f3),
            (0x40490fdb, 0xb3bbbd2e, 0xbf800000),
            (0x42f00000, 0x3f14a2ef, 0x3f506e2a),
            (0x7f7fffff, 0xbf0599b3, 0x3f5a5f96),
            (0xc1234567, 0x3f33fa8e, 0xbf360dd3),
        ] {
            let pair = sin_cos(f32::from_bits(input));
            assert_eq!(pair.0.to_bits(), sin);
            assert_eq!(pair.1.to_bits(), cos);
        }
    }

    #[test]
    fn signed_zero_quadrants_and_nonfinite() {
        for y in [0.0f32, -0.0] {
            for x in [0.0f32, 1.0, f32::INFINITY] {
                assert_eq!(atan2(y, x).to_bits(), y.to_bits());
                assert_eq!(atan2(y, -x), PI.copysign(y));
            }
            assert_eq!(hypot(y, -0.0).to_bits(), 0);
            assert_eq!(sin_cos(y).0.to_bits(), y.to_bits());
        }
        for y in [1.0f32, -1.0, f32::INFINITY, f32::NEG_INFINITY] {
            assert_eq!(atan2(y, 0.0), PI_2.copysign(y));
        }
        for y in [f32::INFINITY, f32::NEG_INFINITY] {
            assert_eq!(atan2(y, f32::INFINITY), PI_4.copysign(y));
            assert_eq!(atan2(y, f32::NEG_INFINITY), (3.0 * PI_4).copysign(y));
        }
        assert!(atan2(f32::NAN, 1.0).is_nan());
        assert!(atan2(1.0, f32::NAN).is_nan());
        assert_eq!(hypot(f32::INFINITY, f32::NAN), f32::INFINITY);
        assert_eq!(hypot(f32::NAN, f32::NEG_INFINITY), f32::INFINITY);
        assert!(hypot(f32::INFINITY, f32::from_bits(0x7f800001)).is_nan());
        assert!(hypot(f32::NAN, 1.0).is_nan());
        assert!(sin_cos(f32::INFINITY).0.is_nan());
    }
}
