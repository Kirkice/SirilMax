//! Colour space conversions.
//!
//! Faithful port of `src/algos/colors.c` (GPL-3.0-or-later, Siril authors,
//! see `docs/SIRIL-AUTHORS.txt`).  HSL/HSV follow Ken Fishkin's Graphics Gems
//! formulations, including their handling of the degenerate cases.

fn max(a: f64, b: f64) -> f64 {
    if a > b {
        a
    } else {
        b
    }
}

fn min(a: f64, b: f64) -> f64 {
    if a < b {
        a
    } else {
        b
    }
}

fn maxf(a: f32, b: f32) -> f32 {
    if a > b {
        a
    } else {
        b
    }
}

fn minf(a: f32, b: f32) -> f32 {
    if a < b {
        a
    } else {
        b
    }
}

/// `hsl_to_rgb_float_sat()`: `h` is in sextants (`[0, 6]`), `sl` and `l` in
/// `[0, 1]`.
pub fn hsl_to_rgb_float_sat(h: f32, sl: f32, l: f32) -> (f32, f32, f32) {
    let h = if h >= 6.0 { h - 6.0 } else { h };
    let v = if l <= 0.5 {
        l * (1.0 + sl)
    } else {
        l + sl - l * sl
    };
    if v <= 0.0 {
        return (0.0, 0.0, 0.0);
    }
    let m = l + l - v;
    let sv = (v - m) / v;
    let sextant = h as i32;
    let fract = h - sextant as f32;
    let vsf = v * sv * fract;
    let mid1 = m + vsf;
    let mid2 = v - vsf;
    match sextant {
        0 => (v, mid1, m),
        1 => (mid2, v, m),
        2 => (m, v, mid1),
        3 => (m, mid2, v),
        4 => (mid1, m, v),
        5 => (v, m, mid2),
        // The C `switch` has no default case; siril only ever passes a sextant
        // in `[0, 5]` because `h` is reduced modulo 6 above.
        _ => (v, m, mid2),
    }
}

/// `rgb_to_hsl_float_sat()`: pixels darker than `low` (twice the background
/// level) report `l = 0` and keep `h`/`s` untouched.
pub fn rgb_to_hsl_float_sat(r: f32, g: f32, b: f32, low: f32) -> (f32, f32, f32) {
    let mut v = maxf(r, g);
    v = maxf(v, b);
    let mut m = minf(r, g);
    m = minf(m, b);
    if m + v < low + low {
        return (0.0, 0.0, 0.0);
    }
    let l = (m + v) / 2.0;
    let vm = v - m;
    let s = if vm > 0.0 {
        vm / if l <= 0.5 { v + m } else { 2.0 - v - m }
    } else {
        return (0.0, 0.0, l);
    };
    let h = if r == v {
        let g2 = (v - g) / vm;
        let b2 = (v - b) / vm;
        if g == m {
            5.0 + b2
        } else {
            1.0 - g2
        }
    } else if g == v {
        let r2 = (v - r) / vm;
        let b2 = (v - b) / vm;
        if b == m {
            1.0 + r2
        } else {
            3.0 - b2
        }
    } else {
        let r2 = (v - r) / vm;
        let g2 = (v - g) / vm;
        if r == m {
            3.0 + g2
        } else {
            5.0 - r2
        }
    };
    (h, s, l)
}

/// `hsl_to_rgb()`: `h` in `[0, 1]`, `sl` and `l` in `[0, 1]`.
pub fn hsl_to_rgb(h: f64, sl: f64, l: f64) -> (f64, f64, f64) {
    let h = if h >= 1.0 { h - 1.0 } else { h };
    let v = if l <= 0.5 {
        l * (1.0 + sl)
    } else {
        l + sl - l * sl
    };
    if v <= 0.0 {
        return (0.0, 0.0, 0.0);
    }
    let m = l + l - v;
    let sv = (v - m) / v;
    let h = h * 6.0;
    let sextant = h as i32;
    let fract = h - sextant as f64;
    let vsf = v * sv * fract;
    let mid1 = m + vsf;
    let mid2 = v - vsf;
    match sextant {
        0 => (v, mid1, m),
        1 => (mid2, v, m),
        2 => (m, v, mid1),
        3 => (m, mid2, v),
        4 => (mid1, m, v),
        5 => (v, m, mid2),
        _ => (v, m, mid2),
    }
}

/// `rgb_to_hsl()`: `r`, `g`, `b` in `[0, 1]`, `h` normalised to `[0, 1]`.
pub fn rgb_to_hsl(r: f64, g: f64, b: f64) -> (f64, f64, f64) {
    let mut v = max(r, g);
    v = max(v, b);
    let mut m = min(r, g);
    m = min(m, b);
    let l = (m + v) / 2.0;
    if l <= 0.0 {
        return (0.0, 0.0, 0.0);
    }
    let vm = v - m;
    let s = if vm > 0.0 {
        vm / if l <= 0.5 { v + m } else { 2.0 - v - m }
    } else {
        return (0.0, 0.0, l);
    };
    let r2 = (v - r) / vm;
    let g2 = (v - g) / vm;
    let b2 = (v - b) / vm;
    let h = if r == v {
        if g == m {
            5.0 + b2
        } else {
            1.0 - g2
        }
    } else if g == v {
        if b == m {
            1.0 + r2
        } else {
            3.0 - b2
        }
    } else if r == m {
        3.0 + g2
    } else {
        5.0 - r2
    };
    (h / 6.0, s, l)
}

pub fn rgb_to_hsv(r: f64, g: f64, b: f64) -> (f64, f64, f64) {
    let mut cmax = max(r, g);
    cmax = max(cmax, b);
    let mut cmin = min(r, g);
    cmin = min(cmin, b);
    let delta = cmax - cmin;
    let v = cmax;
    if delta == 0.0 {
        return (0.0, 0.0, v);
    }
    let s = delta / cmax;
    let mut h = if cmax == r {
        ((g - b) / delta) / 6.0
    } else if cmax == g {
        (((b - r) / delta) + 2.0) / 6.0
    } else {
        (((r - g) / delta) + 4.0) / 6.0
    };
    if h < 0.0 {
        h += 1.0;
    }
    (h, s, v)
}

pub fn hsv_to_rgb(h: f64, s: f64, v: f64) -> (f64, f64, f64) {
    let h = if h >= 1.0 { h - 1.0 } else { h };
    let h = h * 6.0;
    let i = h as i32;
    let f = h - i as f64;
    let p = v * (1.0 - s);
    let q = v * (1.0 - (s * f));
    let t = v * (1.0 - (s * (1.0 - f)));
    match i {
        0 => (v, t, p),
        1 => (q, v, p),
        2 => (p, v, t),
        3 => (p, q, v),
        4 => (t, p, v),
        _ => (v, p, q),
    }
}

/// sRGB to CIE XYZ (D65), scaled to `[0, 100]`.
pub fn rgb_to_xyz(r: f64, g: f64, b: f64) -> (f64, f64, f64) {
    fn linear(c: f64) -> f64 {
        if c <= 0.04045 {
            c / 12.92
        } else {
            ((c + 0.055) / 1.055).powf(2.4)
        }
    }
    let r = linear(r) * 100.0;
    let g = linear(g) * 100.0;
    let b = linear(b) * 100.0;
    (
        0.412453 * r + 0.357580 * g + 0.180423 * b,
        0.212671 * r + 0.715160 * g + 0.072169 * b,
        0.019334 * r + 0.119193 * g + 0.950227 * b,
    )
}

pub fn xyz_to_lab(x: f64, y: f64, z: f64) -> (f64, f64, f64) {
    fn f(t: f64) -> f64 {
        if t > 0.008856452 {
            t.powf(1.0 / 3.0)
        } else {
            7.787037037 * t + 16.0 / 116.0
        }
    }
    let x = f(x / 95.047);
    let y = f(y / 100.000);
    let z = f(z / 108.883);
    (116.0 * y - 16.0, 500.0 * (x - y), 200.0 * (y - z))
}

pub fn lab_to_xyz(l: f64, a: f64, b: f64) -> (f64, f64, f64) {
    let y = (l + 16.0) / 116.0;
    let x = a / 500.0 + y;
    let z = y - b / 200.0;
    fn f(t: f64) -> f64 {
        let t3 = t * t * t;
        if t3 > 0.008856452 {
            t3
        } else {
            (t - 16.0 / 116.0) / 7.787037037
        }
    }
    (f(x) * 95.047, f(y) * 100.000, f(z) * 108.883)
}

pub fn xyz_to_rgb(x: f64, y: f64, z: f64) -> (f64, f64, f64) {
    let x = x / 100.0;
    let y = y / 100.0;
    let z = z / 100.0;
    let r = 3.240479 * x - 1.537150 * y - 0.498535 * z;
    let g = -0.969256 * x + 1.875992 * y + 0.041556 * z;
    let b = 0.055648 * x - 0.204043 * y + 1.057311 * z;
    fn gamma(c: f64) -> f64 {
        if c > 0.0031308 {
            1.055 * c.powf(1.0 / 2.4) - 0.055
        } else {
            12.92 * c
        }
    }
    (gamma(r), gamma(g), gamma(b))
}

/// Colour index to colour temperature in kelvin, clamped to `BV in [-0.4, 2]`.
pub fn bv_to_t(bv: f64) -> f64 {
    let bv = if bv < -0.4 {
        -0.4
    } else if bv > 2.0 {
        2.0
    } else {
        bv
    };
    4600.0 * ((1.0 / ((0.92 * bv) + 1.7)) + (1.0 / ((0.92 * bv) + 0.62)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn grey_stays_grey_in_both_hsl_paths() {
        assert_eq!(rgb_to_hsl(0.25, 0.25, 0.25), (0.0, 0.0, 0.25));
        assert_eq!(hsl_to_rgb(0.0, 0.0, 0.25), (0.25, 0.25, 0.25));
        assert_eq!(rgb_to_hsl_float_sat(0.4, 0.4, 0.4, 0.0), (0.0, 0.0, 0.4));
        assert_eq!(hsl_to_rgb_float_sat(0.0, 0.0, 0.4), (0.4, 0.4, 0.4));
    }

    #[test]
    fn a_full_hexagon_round_trips_through_hsl() {
        for sextant in 0..6 {
            let h = sextant as f64 / 6.0 + 0.1 / 6.0;
            let (r, g, b) = hsl_to_rgb(h, 1.0, 0.5);
            let (h2, s, l) = rgb_to_hsl(r, g, b);
            assert!((h2 - h).abs() < 1e-12, "{h2} != {h}");
            assert!((s - 1.0).abs() < 1e-12);
            assert!((l - 0.5).abs() < 1e-12);
        }
    }

    #[test]
    fn the_float_saturation_helpers_use_the_background_threshold() {
        // Below twice the background level the lightness is reported as zero.
        assert_eq!(rgb_to_hsl_float_sat(0.1, 0.2, 0.3, 0.25), (0.0, 0.0, 0.0));
        let (h, s, l) = rgb_to_hsl_float_sat(0.1, 0.2, 0.3, 0.05);
        assert!((l - 0.2).abs() < 1e-7);
        assert!(h > 0.0 && s > 0.0);
    }

    #[test]
    fn hsv_round_trips_through_the_sextants() {
        for sextant in 0..6 {
            let (r, g, b) = hsv_to_rgb(sextant as f64 / 6.0 + 0.05, 0.8, 0.9);
            let (h, s, v) = rgb_to_hsv(r, g, b);
            assert!((h - (sextant as f64 / 6.0 + 0.05)).abs() < 1e-12);
            assert!((s - 0.8).abs() < 1e-12);
            assert!((v - 0.9).abs() < 1e-12);
        }
    }

    #[test]
    fn lab_round_trips_a_mid_grey() {
        let xyz = rgb_to_xyz(0.5, 0.5, 0.5);
        let lab = xyz_to_lab(xyz.0, xyz.1, xyz.2);
        let back = lab_to_xyz(lab.0, lab.1, lab.2);
        assert!((back.0 - xyz.0).abs() < 1e-9);
        assert!((back.1 - xyz.1).abs() < 1e-9);
        assert!((back.2 - xyz.2).abs() < 1e-9);
    }

    #[test]
    fn colour_temperature_clamps_out_of_range_indices() {
        assert_eq!(bv_to_t(-1.0), bv_to_t(-0.4));
        assert_eq!(bv_to_t(3.0), bv_to_t(2.0));
    }
}
