// SPDX-License-Identifier: GPL-3.0-or-later
// Capture sharpening ported from Siril 0.99.11 (5a770750), rt/deconvolution.cc
// and rt/rt_algo.cc; original algorithm Copyright 2017–2019 Ingo Weyrich.
use crate::fits::FitsImage;
use std::io;
mod kernel;

/// Siril's luminance Richardson–Lucy capture sharpening. `boost` is the
/// corner-minus-centre PSF radius, not a strength or exponent.
pub fn rl(image: &mut FitsImage, sigma: f64, boost: f64, iterations: usize) -> io::Result<()> {
    let invalid = |s| io::Error::new(io::ErrorKind::InvalidInput, s);
    if !sigma.is_finite() || !(0.4..=2.0).contains(&sigma) {
        return Err(invalid("Sigma must be between [0.4, 2.0]"));
    }
    if !boost.is_finite() || !(-0.5..=0.5).contains(&boost) {
        return Err(invalid("Corner radius boost must be between [0.5, 0.5]"));
    }
    if iterations == 0 {
        return Err(invalid("Number of iterations must be > 0."));
    }
    let (w, h, channels) = (
        image.width() as usize,
        image.height() as usize,
        image.channels(),
    );
    let border = if boost == 0.0 && sigma <= 1.15 {
        if iterations <= 30 { 5 } else { 7 }
    } else {
        8
    };
    let size = 32 + 2 * border;
    // The reference reads out of bounds below this size. Do not invent padded
    // pixels (or reproduce undefined memory access) for unsupported geometry.
    if w < size || h < size || !matches!(channels, 1 | 3) {
        return Err(invalid(
            "RL requires one or three channels and dimensions at least its 32-pixel tile plus borders",
        ));
    }
    let n = w * h;
    let integer = image.bitpix() > 0;
    let offset = if image.signed_short() { 32768.0 } else { 0.0 };
    let rgb: Vec<f32> = image
        .samples()
        .iter()
        .map(|&v| {
            if integer {
                (v + offset) as f32
            } else {
                let v = v as f32;
                if v > 0.0 { v * 65535.0 } else { 0.0 }
            }
        })
        .collect();
    let mut cache = Vec::with_capacity(65536);
    for i in 0..65536 {
        cache.push(if i <= (65535.0 * 216.0 / 24389.0) as usize {
            (327.68 * (24389.0 / 27.0 * i as f64 / 65535.0)) as f32
        } else {
            (327.68 * (116.0 * (i as f64 / 65535.0).cbrt() - 16.0)) as f32
        });
    }
    let mut light = vec![0.0; n];
    let mut old = vec![0.0; n];
    for p in 0..n {
        let (r, g, b) = if channels == 3 {
            (rgb[p], rgb[n + p], rgb[2 * n + p])
        } else {
            (rgb[p], rgb[p], rgb[p])
        };
        let y = 0.212671_f32 * r + 0.715160_f32 * g + 0.072169_f32 * b;
        light[p] = if y < 0.0 {
            327.68_f32 * ((24389.0_f32 / 27.0) * y / 65535.0)
        } else if y > 65535.0 {
            327.68_f32 * (116.0 * cbrt(y / 65535.0) - 16.0)
        } else {
            let j = (y as usize).min(65534);
            cache[j] + (cache[j + 1] - cache[j]) * (y - j as f32)
        };
        old[p] = 0.2627_f32 * r.max(0.0) + 0.6780_f32 * g.max(0.0) + 0.0593_f32 * b.max(0.0);
    }
    // In script/headless mode load does not run the display min/max callback:
    // fit->maxi remains unset, so process_rl selects the full ushort clip.
    let clip = 65535.0_f32 * 0.95;
    let mut blend = vec![1.0; n];
    for y in 2..h - 2 {
        for x in 2..w - 2 {
            let p = y * w + x;
            let v = if channels == 3 {
                rgb[p].min(rgb[n + p]).min(rgb[2 * n + p])
            } else {
                rgb[p]
            };
            if v >= clip {
                for dy in -2_isize..=2 {
                    for dx in -2_isize..=2 {
                        if dx.abs() != 2 || dy.abs() != 2 {
                            blend[((y as isize + dy) as usize) * w + (x as isize + dx) as usize] =
                                0.0;
                        }
                    }
                }
            }
        }
    }
    let threshold = auto_threshold(&light, w, h);
    for y in 2..h - 2 {
        for x in 2..w - 2 {
            let vector = x < 2 + ((w - 4) / 4) * 4;
            blend[y * w + x] *= blend_factor(contrast(&light, w, y, x), threshold, vector);
        }
    }
    for y in [0, 1, h - 2, h - 1] {
        let from = if y < 2 { 2 } else { h - 3 };
        for x in 2..w - 2 {
            blend[y * w + x] = blend[from * w + x];
        }
    }
    for y in 0..h {
        blend[y * w] = blend[y * w + 2];
        blend[y * w + 1] = blend[y * w + 2];
        blend[y * w + w - 2] = blend[y * w + w - 3];
        blend[y * w + w - 1] = blend[y * w + w - 3];
    }
    let mut result = old.clone();
    let mut estimate = vec![0.0; size * size];
    let mut ratio = vec![1.0; size * size];
    let mut measured = vec![0.0; size * size];
    let fixed = make_kernel(sigma as f32, kernel_size(sigma, boost == 0.0));
    let corner = (sigma + boost).min(2.0) as f32;
    let distance = ((w as f32 * 0.5).powi(2) + (h as f32 * 0.5).powi(2)).sqrt();
    let distance_factor = ((corner as f64 - sigma) / distance as f64) as f32;
    for y in (border..h - border).step_by(32) {
        for x in (border..w - border).step_by(32) {
            let sy = if y + 32 + border >= h {
                h - size
            } else {
                y - border
            };
            let sx = if x + 32 + border >= w {
                w - size
            } else {
                x - border
            };
            let mut max = 0.0_f32;
            for iy in 0..32 {
                for ix in 0..32 {
                    max = max.max(blend[(sy + border + iy) * w + sx + border + ix]);
                }
            }
            if max < 0.01 {
                continue;
            }
            for iy in 0..size {
                let a = (sy + iy) * w + sx;
                estimate[iy * size..(iy + 1) * size].copy_from_slice(&old[a..a + size]);
            }
            measured.copy_from_slice(&estimate);
            let local;
            let mut apply = true;
            let (k, ks) = if boost == 0.0 {
                (&fixed.0, fixed.1)
            } else {
                let dy = (y + 16) as i64 - (h / 2) as i64;
                let dx = (x + 16) as i64 - (w / 2) as i64;
                let d = ((dy * dy + dx * dx) as f64).sqrt() as f32;
                let s = sigma as f32 + distance_factor * d;
                apply = s >= 0.4;
                if apply {
                    local = make_kernel(s, kernel_size(s as f64, false));
                    (&local.0, local.1)
                } else {
                    (&fixed.0, fixed.1)
                }
            };
            let radius = ks / 2;
            for iteration in 0..if apply { iterations } else { 0 } {
                for iy in radius..size - radius {
                    for ix in radius..size - radius {
                        let p = iy * size + ix;
                        ratio[p] = measured[p]
                            / kernel::convolve(&estimate, size, iy, ix, k, ks).max(0.00001);
                    }
                }
                for iy in radius..size - radius {
                    for ix in radius..size - radius {
                        estimate[iy * size + ix] *= kernel::convolve(&ratio, size, iy, ix, k, ks);
                    }
                }
                if iteration + 1 < iterations
                    && (0..32).any(|iy| {
                        (0..32).any(|ix| {
                            let p = (sy + border + iy) * w + sx + border + ix;
                            estimate[(iy + border) * size + ix + border] < old[p] * blend[p] * 0.5
                        })
                    })
                {
                    break;
                }
            }
            for iy in 0..32 {
                for ix in 0..32 {
                    let p = (sy + border + iy) * w + sx + border + ix;
                    result[p] = blend[p]
                        * (estimate[(iy + border) * size + ix + border] - result[p])
                        + result[p];
                }
            }
        }
    }
    let mut output = Vec::with_capacity(rgb.len());
    for c in 0..channels {
        for p in 0..n {
            let factor = result[p] / old[p].max(0.00001);
            let factor = if factor.is_nan() { 1.0 } else { factor };
            let v = rgb[c * n + p] * factor;
            output.push(if integer {
                v.clamp(0.0, 65535.0) as u16 as f64
            } else {
                (v / 65535.0) as f64
            });
        }
    }
    *image = image.processed_image(if integer { image.bitpix() } else { -32 }, output, None);
    image.refresh_range();
    Ok(())
}

fn kernel_size(s: f64, allow_three: bool) -> usize {
    if allow_three && s < 0.6 {
        3
    } else if s <= 0.84 {
        5
    } else if s <= 1.15 {
        7
    } else if s <= 1.5 {
        9
    } else {
        13
    }
}
fn make_kernel(s: f32, n: usize) -> (Vec<f32>, usize) {
    let radius = n as i32 / 2;
    let cutoff = match n {
        3 | 5 => 3.0_f64 * 0.84,
        7 => 3.0 * 1.15,
        9 => 3.0 * 1.5,
        _ => 6.0,
    };
    let temp = (-2.0_f32 * (s * s)) as f64;
    let mut sum = 0.0_f32;
    let mut k = Vec::with_capacity(n * n);
    for y in -radius..=radius {
        for x in -radius..=radius {
            let r = y * y + x * x;
            let v = if r as f64 <= cutoff * cutoff {
                (r as f64 / temp).exp() as f32
            } else {
                0.0
            };
            k.push(v);
            sum += v;
        }
    }
    for v in &mut k {
        *v /= sum;
    }
    (k, n)
}
fn contrast(l: &[f32], w: usize, y: usize, x: usize) -> f32 {
    let p = y * w + x;
    let a = l[p + 1] - l[p - 1];
    let b = l[p + w] - l[p - w];
    let c = l[p + 2] - l[p - 2];
    let d = l[p + 2 * w] - l[p - 2 * w];
    (a * a + b * b + c * c + d * d).sqrt() * (0.0625_f32 / 327.68)
}
fn tile_variance(l: &[f32], w: usize, y: usize, x: usize, size: usize) -> f32 {
    let mut sums = [0.0_f32; 4];
    for iy in y..y + size {
        for ix in 0..size {
            sums[ix % 4] += l[iy * w + x + ix];
        }
    }
    let avg = ((sums[0] + sums[2]) + (sums[1] + sums[3])) / (size * size) as f32;
    if !(2000.0..=20000.0).contains(&avg) {
        return f32::INFINITY;
    }
    let mut sums = [0.0_f32; 4];
    for iy in y..y + size {
        for ix in 0..size {
            let d = l[iy * w + x + ix] - avg;
            sums[ix % 4] += d * d;
        }
    }
    let var = ((sums[0] + sums[2]) + (sums[1] + sums[3])) / ((size * size) as f32 * avg);
    if var < 0.5 { f32::INFINITY } else { var }
}
fn auto_threshold(l: &[f32], w: usize, h: usize) -> f32 {
    for pass in 0..2 {
        let size = 80 / (pass + 1);
        let skip = if pass == 0 { size } else { size / 4 };
        let nh = (h / skip).saturating_sub(3 * pass);
        let nw = (w / skip).saturating_sub(3 * pass);
        let (mut best, mut by, mut bx) = (f32::INFINITY, 0, 0);
        for y in 0..nh {
            for x in 0..nw {
                let v = tile_variance(l, w, y * skip, x * skip, size);
                if v < best {
                    best = v;
                    by = y * skip;
                    bx = x * skip;
                }
            }
        }
        if pass == 0 && best <= 1.0 {
            return threshold_for_tile(l, w, by, bx, size);
        }
        if pass == 1 {
            let (y0, x0) = (by.saturating_sub(skip), bx.saturating_sub(skip));
            let (y1, x1) = ((by + skip).min(h - size), (bx + skip).min(w - size));
            best = f32::INFINITY;
            for y in y0..=y1 {
                for x in x0..=x1 {
                    let v = tile_variance(l, w, y, x, size);
                    if v < best {
                        best = v;
                        by = y;
                        bx = x;
                    }
                }
            }
            return if best <= 8.0 {
                threshold_for_tile(l, w, by, bx, size)
            } else {
                0.0
            };
        }
    }
    unreachable!()
}
fn threshold_for_tile(l: &[f32], w: usize, y: usize, x: usize, size: usize) -> f32 {
    let side = size - 4;
    let mut values = Vec::with_capacity(side * side);
    for iy in y + 2..y + size - 2 {
        for ix in x + 2..x + size - 2 {
            values.push(contrast(l, w, iy, ix));
        }
    }
    for c in 1..100 {
        let mut sums = [0.0_f32; 4];
        for (i, &v) in values.iter().enumerate() {
            sums[i % 4] += blend_factor(v, c as f32 / 100.0, true);
        }
        let sum = (sums[0] + sums[2]) + (sums[1] + sums[3]);
        if sum <= (side * side) as f32 / 100.0 {
            return (c + 1) as f32 / 100.0;
        }
    }
    1.01
}
fn blend_factor(v: f32, threshold: f32, vector: bool) -> f32 {
    1.0 / (1.0 + exp(16.0 - 16.0 * v / threshold, vector))
}
// SLEEF's scalar and SSE2 polynomials differ in their final association.
fn exp(d: f32, vector: bool) -> f32 {
    if d <= -104.0 {
        return 0.0;
    }
    if !d.is_finite() {
        return if d.is_nan() { f32::NAN } else { f32::INFINITY };
    }
    let q = (d * std::f32::consts::LOG2_E).round_ties_even() as i32;
    let s = q as f32 * -0.69314575 + d;
    let s = q as f32 * -1.4286068e-6 + s;
    let u = 0.0013632465 * s + 0.008365969;
    let u = u * s + 0.041671082;
    let u = u * s + 0.16666552;
    let u = u * s + 0.49999985;
    let u = if vector {
        1.0 + ((s * s) * u + s)
    } else {
        s * (s * u + 1.0) + 1.0
    };
    scale_pow2(u, q)
}
fn scale_pow2(x: f32, e: i32) -> f32 {
    let sign = e >> 31;
    let m = (((sign + e) >> 6) - sign) << 4;
    let rest = e - 4 * m;
    let u = f32::from_bits(((m + 127) as u32) << 23);
    let u = u * u;
    x * u * u * f32::from_bits(((rest + 127) as u32) << 23)
}
fn cbrt(d: f32) -> f32 {
    let e = ((d.to_bits() >> 23) & 255) as i32 - 126;
    let d = scale_pow2(d, -e);
    let r = (e + 6144) % 3;
    let q = scale_pow2(
        match r {
            1 => 1.2599211,
            2 => 1.587401,
            _ => 1.0,
        },
        (e + 6144) / 3 - 2048,
    );
    let x = -0.60156447 * d + 2.8208892;
    let x = x * d - 5.532182;
    let x = x * d + 5.8982625;
    let x = x * d - 3.8095417;
    let x = x * d + 2.2241256;
    let y = d * x * x;
    (y - (2.0_f32 / 3.0) * y * (y * x - 1.0)) * q
}
