// SPDX-License-Identifier: GPL-3.0-or-later
// Port of the `gauss` and `unsharp` commands of Siril 0.99.11:
// `unsharp()` from src/core/siril.c and `cvUnsharpFilter()` from
// src/opencv/opencv.cpp, which blur through OpenCV's `GaussianBlur`.
// Copyright (C) 2005-2011 Francois Meyer; 2012-2021 team free-astro.
// See docs/SIRIL-AUTHORS.txt and docs/OPENCV-NOTICE.txt.

//! Gaussian blur / unsharp mask.
//!
//! OpenCV 4.5.1 has no single Gaussian implementation, so the two paths taken
//! by Siril are reproduced separately:
//!
//! * 16-bit images (`DATA_USHORT` -> `CV_16U`) go through the fixed-point
//!   `hlineSmoothONa_yzy_a<uint16_t, ufixedpoint32>` /
//!   `vlineSmoothONa_yzy_a<uint16_t, ufixedpoint32>` pair of
//!   `modules/imgproc/src/smooth.simd.hpp`, with the taps produced by
//!   `getGaussianKernelFixedPoint_ED()` (16 fractional bits, running error
//!   feedback, mirrored so that the centre tap closes the sum to exactly 65536).
//! * float images (`DATA_FLOAT` -> `CV_32F`) go through `sepFilter2D()` with
//!   `RowVec_32f`/`SymmColumnVec_32f` from `modules/imgproc/src/filter.simd.hpp`:
//!   fused multiply-adds in the vectorised body and plain `a*b` + `+` in the
//!   scalar tail.
//!
//! Both are followed by `cvUnsharpFilter()`'s blend
//! `out = in * (1 + amount) + out * (-amount)`, evaluated in `float` with a
//! fused multiply-add and OpenCV's round-half-to-even `saturate_cast`.

use crate::fits::FitsImage;
use std::io;

/// `cvRound(sigma * (depth == CV_8U ? 3 : 4) * 2 + 1) | 1`, from
/// `createGaussianKernels()` in `smooth.dispatch.cpp`.
fn kernel_size(sigma: f64) -> usize {
    let size = (sigma * 8.0 + 1.0).round_ties_even() as i64;
    (size | 1).max(1) as usize
}

/// `getGaussianKernelFixedPoint_ED()`
/// (`modules/imgproc/src/smooth.dispatch.cpp:224`).
///
/// The result holds raw 16.16 fixed-point taps: `ufixedpoint32::operator*`
/// does not shift, the `>> 16` happens when the column pass packs back.
pub fn fixed_kernel(sigma: f64) -> Vec<u32> {
    let n = kernel_size(sigma);
    let mut kernel = vec![0u32; n];
    if sigma <= 0.0 {
        kernel[n / 2] = 65536;
        return kernel;
    }
    let n2 = (n - 1) / 2;
    let scale2x = -0.125 / (sigma * sigma);
    // `for (i = 0, x = 1 - n; i < n2; i++, x += 2) t = exp(scale2X * x * x)`
    let mut sum = 0.0f64;
    let mut taps = Vec::with_capacity(n2);
    let mut x = 1i64 - n as i64;
    for _ in 0..n2 {
        let t = ((x * x) as f64 * scale2x).exp();
        taps.push(t);
        sum += t;
        x += 2;
    }
    let mul = 1.0 / (sum * 2.0 + 1.0);
    let mut err = 0.0f64;
    let mut total = 0u32;
    for i in 0..n2 {
        let adjusted = taps[i] * mul * 65536.0 + err;
        let value = adjusted.round_ties_even();
        err = adjusted - value;
        let value = value as u32;
        kernel[i] = value;
        kernel[n - 1 - i] = value;
        total += value;
    }
    kernel[n2] = 65536 - 2 * total;
    kernel
}

/// `getGaussianKernelBitExact()`/`getGaussianKernel(…, CV_32F)`
/// (`modules/imgproc/src/smooth.dispatch.cpp:81` and `:200`).
///
/// The taps are computed and normalised in `double` and only converted to
/// `float` afterwards, so rounding the unnormalised values first would shift
/// every coefficient by an ulp.
pub fn float_kernel(sigma: f64) -> Vec<f32> {
    let n = kernel_size(sigma);
    let sigma = sigma.max(0.01);
    let n2 = (n - 1) / 2;
    let scale2x = -0.125 / (sigma * sigma);
    let mut values = vec![0f64; n2];
    let mut sum = 0f64;
    let mut x = 1i64 - n as i64;
    for value in &mut values {
        let t = (((x * x) as f64) * scale2x).exp();
        *value = t;
        sum += t;
        x += 2;
    }
    let sum = sum * 2.0 + 1.0;
    let mul = 1.0 / sum;
    let mut kernel = vec![0f32; n];
    for (i, value) in values.iter().enumerate() {
        let t = (value * mul) as f32;
        kernel[i] = t;
        kernel[n - 1 - i] = t;
    }
    kernel[n2] = (1.0 * mul) as f32;
    kernel
}

/// `borderInterpolate(p, len, BORDER_REFLECT_101)`.
fn reflect(mut p: i64, len: usize) -> usize {
    let len = len as i64;
    if len == 1 {
        return 0;
    }
    loop {
        if p < 0 {
            p = -p;
        } else if p >= len {
            p = 2 * len - 2 - p;
        }
        if p >= 0 && p < len {
            return p as usize;
        }
    }
}

/// Interleave slot of plane `channel` in the BGR buffer OpenCV is handed by
/// `fits_to_bgrbgr_ushort()`/`fits_to_bgrbgr_float()`.
fn slot_of(channels: usize, channel: usize) -> usize {
    if channels == 1 {
        0
    } else {
        channels - 1 - channel
    }
}

/// Row elements covered by the wrapping SIMD block of
/// `hlineSmoothONa_yzy_a<uint16_t, ufixedpoint32>`.
///
/// The block advances in *element* space (`i *= cn` before the loop), starts at
/// `pre_shift * cn` and steps `2 * v_uint32::nlanes` elements.  The oracle runs
/// on an AVX2 machine, so `v_uint32::nlanes == 8`.
fn simd_elements(width: usize, channels: usize, n: usize) -> Vec<bool> {
    const LANES2: usize = 16;
    let half = n / 2;
    let post = n - half;
    let mut mask = vec![false; width * channels];
    let lencn = (width as i64 - post as i64 + 1) * channels as i64;
    let mut i = (half * channels) as i64;
    while i <= lencn - LANES2 as i64 {
        let start = i as usize;
        for element in &mut mask[start..start + LANES2] {
            *element = true;
        }
        i += LANES2 as i64;
    }
    mask
}

fn sat_add(a: u32, b: u32) -> u32 {
    a.saturating_add(b)
}

/// `hlineSmoothONa_yzy_a<uint16_t, ufixedpoint32>`: one row of the horizontal
/// pass, in place into `dst` (row-major, `channels` interleaved).
fn hline(dst: &mut [u32], src: &[u16], width: usize, channels: usize, taps: &[u32], simd: &[bool]) {
    let n = taps.len();
    let half = n / 2;
    for x in 0..width {
        for c in 0..channels {
            let e = x * channels + c;
            let centre = src[e] as u32;
            if simd[e] {
                // `vx_load(src + j*cn) + vx_load(src + (n-1-j)*cn)` saturates to
                // the 16-bit range and the accumulator is `ufixedpoint32`.
                let mut acc = centre * (taps[half] & 0xFFFF);
                for j in 0..half {
                    let a = src[reflect(x as i64 + j as i64 - half as i64, width) * channels + c];
                    let b = src[reflect(x as i64 + half as i64 - j as i64, width) * channels + c];
                    let pair = (a as u32 + b as u32).min(0xFFFF);
                    acc = sat_add(acc, pair * (taps[j] & 0xFFFF));
                }
                dst[e] = acc;
            } else {
                // Scalar phases: `m[pre_shift] * src[pre_shift*cn]` then the
                // mirrored taps one channel element at a time, saturating.
                let mut acc = sat_add(0, centre * taps[half]);
                for j in 0..half {
                    let a = src[reflect(x as i64 + j as i64 - half as i64, width) * channels + c];
                    let b = src[reflect(x as i64 + half as i64 - j as i64, width) * channels + c];
                    acc = sat_add(acc, a as u32 * taps[j]);
                    acc = sat_add(acc, b as u32 * taps[j]);
                }
                dst[e] = acc;
            }
        }
    }
}

/// `saturate_cast<ushort>()` of a `float`, i.e. `cvRound()` then clamp.
fn saturate_ushort(value: f32) -> u16 {
    let rounded = value.round_ties_even();
    if rounded <= 0.0 {
        0
    } else if rounded >= 65535.0 {
        65535
    } else {
        rounded as u16
    }
}

/// `cvUnsharpFilter()`'s blend for 16-bit data.
fn blend_ushort(source: u16, blurred: u16, amount: f64) -> u16 {
    let alpha = (1.0 + amount) as f32;
    let beta = (-amount) as f32;
    let value = (source as f32).mul_add(alpha, (blurred as f32) * beta);
    saturate_ushort(value)
}

fn blur_ushort(image: &mut FitsImage, sigma: f64, amount: f64) -> io::Result<()> {
    let (width, height, channels) = (
        image.width() as usize,
        image.height() as usize,
        image.channels(),
    );
    let taps = fixed_kernel(sigma);
    let n = taps.len();
    let half = n / 2;
    let simd = simd_elements(width, channels, n);
    let row_elements = width * channels;

    let mut rows = vec![0u32; row_elements * height];
    let mut source = vec![0u16; row_elements];
    for y in 0..height {
        for c in 0..channels {
            let slot = slot_of(channels, c);
            let plane = image
                .plane(c)
                .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "missing channel"))?;
            for x in 0..width {
                source[x * channels + slot] = plane[y * width + x].clamp(0.0, 65535.0) as u16;
            }
        }
        hline(
            &mut rows[y * row_elements..(y + 1) * row_elements],
            &source,
            width,
            channels,
            &taps,
            &simd,
        );
    }

    let mut blurred = vec![0u16; row_elements * height];
    let mut order = Vec::with_capacity(n);
    for y in 0..height {
        order.clear();
        for j in 0..n {
            order.push(reflect(y as i64 + j as i64 - half as i64, height));
        }
        for e in 0..row_elements {
            let mut acc = 0u64;
            for (j, row) in order.iter().enumerate() {
                acc += taps[j] as u64 * rows[row * row_elements + e] as u64;
            }
            blurred[y * row_elements + e] = saturate_ushort(((acc + (1 << 31)) >> 32) as f32);
        }
    }

    for c in 0..channels {
        let slot = slot_of(channels, c);
        let plane = image
            .plane_mut(c)
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "missing channel"))?;
        for y in 0..height {
            for x in 0..width {
                let e = y * row_elements + x * channels + slot;
                let source = plane[y * width + x].clamp(0.0, 65535.0) as u16;
                let out = if amount == 0.0 {
                    blurred[e]
                } else {
                    blend_ushort(source, blurred[e], amount)
                };
                plane[y * width + x] = out as f64;
            }
        }
    }
    image.refresh_range();
    Ok(())
}

fn blur_float(image: &mut FitsImage, sigma: f64, amount: f64) -> io::Result<()> {
    let (width, height, channels) = (
        image.width() as usize,
        image.height() as usize,
        image.channels(),
    );
    let taps = float_kernel(sigma);
    let n = taps.len();
    let half = n / 2;
    let row_elements = width * channels;
    let padded_elements = (width + n - 1) * channels;

    // `FilterEngine::proceed()` extends the row by kwidth - 1 border columns
    // before handing it to `RowVec_32f`, so the row pass is a plain
    // convolution over a reflected copy of the row.
    let mut padded = vec![0f32; padded_elements];
    let mut rows = vec![0f32; row_elements * height];
    for y in 0..height {
        for p in 0..(width + n - 1) {
            let column = reflect(p as i64 - half as i64, width);
            for c in 0..channels {
                let slot = slot_of(channels, c);
                let plane = image.plane(c).ok_or_else(|| {
                    io::Error::new(io::ErrorKind::InvalidInput, "missing channel")
                })?;
                padded[p * channels + slot] = plane[y * width + column] as f32;
            }
        }
        let row = &mut rows[y * row_elements..(y + 1) * row_elements];
        // `RowVec_32f` fuses every tap into an FMA, and the scalar remainder of
        // `RowFilter` is contracted to FMA as well because the AVX2 dispatch unit
        // of OpenCV is compiled with GCC's default `-ffp-contract=fast`.
        let mut i = 0;
        while i + 8 <= row_elements {
            for e in i..i + 8 {
                let mut acc = 0f32;
                for (k, tap) in taps.iter().enumerate() {
                    acc = padded[e + k * channels].mul_add(*tap, acc);
                }
                row[e] = acc;
            }
            i += 8;
        }
        for e in i..row_elements {
            let mut acc = taps[0] * padded[e];
            for (k, tap) in taps.iter().enumerate().skip(1) {
                acc = padded[e + k * channels].mul_add(*tap, acc);
            }
            row[e] = acc;
        }
    }

    let mut blurred = vec![0f32; row_elements * height];
    let mut order = Vec::with_capacity(n);
    for y in 0..height {
        order.clear();
        for j in 0..n {
            order.push(reflect(y as i64 + j as i64 - half as i64, height) * row_elements);
        }
        let out = &mut blurred[y * row_elements..(y + 1) * row_elements];
        // `SymmColumnVec_32f` runs 16 elements per iteration with FMA, then an
        // 8-element block; its scalar remainder is contracted to FMA too, on the
        // pre-summed `S[k] + S[-k]` pair.
        let mut i = 0;
        while i + 16 <= row_elements {
            for e in i..i + 16 {
                let mut acc = rows[order[half] + e].mul_add(taps[half], 0.0);
                for k in 1..=half {
                    let pair = rows[order[half + k] + e] + rows[order[half - k] + e];
                    acc = pair.mul_add(taps[half + k], acc);
                }
                out[e] = acc;
            }
            i += 16;
        }
        if i + 8 <= row_elements {
            for e in i..i + 8 {
                let mut acc = rows[order[half] + e].mul_add(taps[half], 0.0);
                for k in 1..=half {
                    let pair = rows[order[half + k] + e] + rows[order[half - k] + e];
                    acc = pair.mul_add(taps[half + k], acc);
                }
                out[e] = acc;
            }
            i += 8;
        }
        for e in i..row_elements {
            let mut acc = taps[half] * rows[order[half] + e];
            for k in 1..=half {
                let pair = rows[order[half + k] + e] + rows[order[half - k] + e];
                acc = pair.mul_add(taps[half + k], acc);
            }
            out[e] = acc;
        }
    }

    for c in 0..channels {
        let slot = slot_of(channels, c);
        let plane = image
            .plane_mut(c)
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "missing channel"))?;
        for y in 0..height {
            for x in 0..width {
                let e = y * row_elements + x * channels + slot;
                let source = plane[y * width + x];
                // `cvUnsharpFilter` writes `in * (1 + amount) + out * (-amount)`,
                // which binds to `addWeighted`.  For `CV_32F` that dispatches to
                // `add_weighted_loop_d`, whose loader widens both operands to
                // `double`, evaluates `fma(src, alpha, fma(blur, beta, 0))` and
                // narrows the result back to `float`.
                let out = if amount == 0.0 {
                    blurred[e] as f64
                } else {
                    let alpha = 1.0 + amount;
                    let beta = -amount;
                    source.mul_add(alpha, (blurred[e] as f64).mul_add(beta, 0.0)) as f32 as f64
                };
                plane[y * width + x] = out;
            }
        }
    }
    image.refresh_range();
    Ok(())
}

/// `unsharp()` from src/core/siril.c: a Gaussian blur, optionally blended as an
/// unsharp mask.  A non-positive `sigma` makes upstream return `1` without
/// touching the image, which is reported here as `Ok(false)`.
pub fn unsharp(image: &mut FitsImage, sigma: f64, amount: f64) -> io::Result<bool> {
    if sigma <= 0.0 {
        return Ok(false);
    }
    if image.bitpix() > 0 {
        blur_ushort(image, sigma, amount)?;
    } else {
        blur_float(image, sigma, amount)?;
    }
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fits::FitsImage;

    #[test]
    fn kernel_sizes_follow_the_enumeration_formula() {
        for (sigma, size) in [(0.8, 7), (1.0, 9), (1.7, 15), (2.0, 17), (2.5, 21), (3.0, 25)] {
            assert_eq!(kernel_size(sigma), size);
        }
    }

    #[test]
    fn fixed_kernel_is_mirrored_and_sums_to_one() {
        for sigma in [0.8, 1.0, 2.0, 2.5, 3.0] {
            let taps = fixed_kernel(sigma);
            assert_eq!(taps.len() % 2, 1);
            let total: u32 = taps.iter().sum();
            assert_eq!(total, 65536, "sigma {sigma}");
            for (i, tap) in taps.iter().enumerate() {
                assert_eq!(*tap, taps[taps.len() - 1 - i], "sigma {sigma}");
            }
            assert!(taps.iter().all(|tap| *tap > 0));
        }
    }

    #[test]
    fn float_kernel_matches_the_pinned_opencv_taps() {
        // Printed by `cv::getGaussianKernel(n, sigma, CV_32F)` from the pinned
        // OpenCV 4.5.1 of the reference image, as `%a` hex floats.
        assert_eq!(
            float_kernel(1.0).iter().map(|t| t.to_bits()).collect::<Vec<_>>(),
            [
                0x390c54e2, 0x3b913926, 0x3d5d25cd, 0x3e77c75d, 0x3ecc4252, 0x3e77c75d,
                0x3d5d25cd, 0x3b913926, 0x390c54e2,
            ]
        );
        assert_eq!(
            float_kernel(0.8).iter().map(|t| t.to_bits()).collect::<Vec<_>>(),
            [0x39e71393, 0x3cb37d42, 0x3e69ca49, 0x3eff5285, 0x3e69ca49, 0x3cb37d42, 0x39e71393]
        );
    }

    #[test]
    fn float_kernel_sums_to_one() {
        for sigma in [0.8, 1.0, 2.0, 2.5, 3.0] {
            let taps = float_kernel(sigma);
            assert_eq!(taps.len() % 2, 1);
            let total: f64 = taps.iter().map(|tap| *tap as f64).sum();
            assert!((total - 1.0).abs() < 1e-6, "sigma {sigma}: {total}");
        }
    }

    #[test]
    fn blurring_a_constant_image_keeps_it_constant() {
        // The 16-bit path keeps a flat image exactly flat: the taps sum to 65536
        // and the column pass rounds by adding half an ulp.
        let mut image = FitsImage::with_samples(16, 12, 9, 3, vec![4321.0; 12 * 9 * 3]);
        assert!(unsharp(&mut image, 1.0, 0.0).unwrap());
        for channel in 0..3 {
            for value in image.plane(channel).unwrap() {
                assert_eq!(*value, 4321.0);
            }
        }
        // The float path accumulates f32 coefficients, so it is only accurate to
        // a few ulps.
        let mut image = FitsImage::with_samples(-32, 12, 9, 3, vec![4321.0; 12 * 9 * 3]);
        assert!(unsharp(&mut image, 1.0, 0.0).unwrap());
        for channel in 0..3 {
            for value in image.plane(channel).unwrap() {
                assert!((value - 4321.0).abs() < 0.01, "{value}");
            }
        }
    }

    #[test]
    fn non_positive_sigma_is_a_no_op() {
        let mut image = FitsImage::with_samples(16, 4, 4, 1, vec![1.0; 16]);
        assert!(!unsharp(&mut image, 0.0, 0.5).unwrap());
        assert!(image.plane(0).unwrap().iter().all(|value| *value == 1.0));
    }

    #[test]
    fn reflect_matches_border_reflect_101() {
        // BORDER_REFLECT_101 maps "gfedcb|abcdefgh|gfedcba": the border pixel is
        // not repeated.
        assert_eq!(
            (0..6).map(|i| reflect(i, 4)).collect::<Vec<_>>(),
            [0, 1, 2, 3, 2, 1]
        );
        assert_eq!(
            (-4..8).map(|i| reflect(i, 4)).collect::<Vec<_>>(),
            [2, 3, 2, 1, 0, 1, 2, 3, 2, 1, 0, 1]
        );
        assert_eq!(reflect(-7, 1), 0);
    }
}
