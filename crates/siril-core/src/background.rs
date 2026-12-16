// SPDX-License-Identifier: GPL-3.0-or-later

//! Siril 0.99.11's automatic, subtractive background extraction.

mod fit;

use std::io;

use crate::{
    fits::FitsImage,
    stats::{histogram_median_float, quickmedian_double, round_to_word},
};

const SAMPLE_SIZE: usize = 25;
const RADIUS: usize = SAMPLE_SIZE / 2;
const WORD_MAX: f32 = 65535.0;
const DITHER_SCALE: f32 = 0.000000000095367431640625;

struct Sample {
    x: usize,
    y: usize,
    median: [f64; 3],
}

/// Subtract a fitted background while preserving each channel's original mean.
/// `seed` supplies the clock reading independently for each converted channel,
/// including when dithering is disabled, just as native `time(NULL)` does.
/// A later channel's fit failure does not roll back already corrected channels.
pub(crate) fn subtract(
    image: &mut FitsImage,
    degree: usize,
    dither: bool,
    mut seed: impl FnMut() -> u64,
) -> io::Result<()> {
    let width = image.width() as usize;
    let height = image.height() as usize;
    if !(1..=4).contains(&degree) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "background polynomial degree must be between 1 and 4",
        ));
    }
    // Native divides by width / 20 and subtracts an unsigned radius from height.
    // Reject those undefined/unbounded native cases rather than panic or loop.
    if width < 20 || height < RADIUS {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "background extraction requires width >= 20 and height >= 12",
        ));
    }
    let word = image.unscaled_integer();
    if !word && !image.unscaled_float() {
        return Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "background extraction requires WORD or unscaled float pixels",
        ));
    }
    let mut window = [0.0; SAMPLE_SIZE * SAMPLE_SIZE];
    let mut samples = generate_samples(image, word, &mut window);
    if samples.is_empty() {
        return Err(io::Error::new(io::ErrorKind::NotFound, fit::NOT_ENOUGH_SAMPLES));
    }
    let mut plane = vec![0.0; width * height];
    if image.channels() > 1 {
        // All channel medians must precede any writes to the source image.
        // Reuse the same converted plane and padded median window throughout.
        for channel in 0..image.channels() {
            convert_plane(image, channel, word, false, 0, &mut plane);
            for sample in &mut samples {
                sample.median[channel] = sample_median(
                    &plane, width, height, sample.x, sample.y, &mut window,
                );
            }
        }
    }
    let mut observations = Vec::with_capacity(samples.len());
    for channel in 0..image.channels() {
        convert_plane(image, channel, word, dither, seed(), &mut plane);
        observations.clear();
        observations.extend(
            samples
                .iter()
                .map(|sample| (sample.x as f64, sample.y as f64, sample.median[channel])),
        );
        let coefficients = fit::polynomial(&observations, degree)?;
        let mean = native_mean(&plane);
        for (y, row) in plane.chunks_exact_mut(width).enumerate() {
            for (x, pixel) in row.iter_mut().enumerate() {
                *pixel -= evaluate(&coefficients, degree, x as f64, y as f64);
                *pixel += mean;
            }
        }
        write_plane(image, channel, word, &plane);
    }
    image.refresh_range();
    Ok(())
}

fn normalized(value: f64, word: bool) -> f32 {
    if word {
        f32::from(value as u16) / WORD_MAX
    } else {
        value as f32
    }
}

fn generate_samples(
    image: &FitsImage,
    word: bool,
    window: &mut [f64; SAMPLE_SIZE * SAMPLE_SIZE],
) -> Vec<Sample> {
    let width = image.width() as usize;
    let height = image.height() as usize;
    let mut luminance = vec![0.0f32; width * height];
    let source = image.samples();
    let size = luminance.len();
    for (y, row) in luminance.chunks_exact_mut(width).enumerate() {
        for (x, pixel) in row.iter_mut().enumerate() {
            let index = (height - y - 1) * width + x;
            let r = normalized(source[index], word);
            *pixel = if image.channels() > 1 {
                let g = normalized(source[size + index], word);
                let b = normalized(source[2 * size + index], word);
                0.2126f32 * r + 0.7152f32 * g + 0.0722f32 * b
            } else {
                r
            };
        }
    }
    // The native histogram routine does not reorder luminance. Its f32 casts
    // are significant both before the absolute deviations and after their median.
    let median = histogram_median_float(&luminance) as f32;
    let deviations: Vec<f32> = luminance.iter().map(|&v| (v - median).abs()).collect();
    let mad = histogram_median_float(&deviations) as f32;
    drop(deviations);
    let limit = f64::from(mad) * 1.0f64.exp() + f64::from(median);
    let distance = width / 20;
    // size_t arithmetic in (nx - size) and (ny - size) wraps for narrow images.
    let start_x = (width.wrapping_sub(SAMPLE_SIZE) % distance) / 2;
    let start_y = (height.wrapping_sub(SAMPLE_SIZE) % distance) / 2;
    let mut samples = Vec::new();
    for y in (start_y..=height - RADIUS).step_by(distance) {
        for x in (start_x..=width - RADIUS).step_by(distance) {
            let value = sample_median(&luminance, width, height, x, y, window);
            if value > 0.0 && value <= limit {
                samples.push(Sample {
                    x,
                    y,
                    median: [value; 3],
                });
            }
        }
    }
    samples
}

fn sample_median<T: Copy + Into<f64>>(
    plane: &[T],
    width: usize,
    height: usize,
    x: usize,
    y: usize,
    window: &mut [f64; SAMPLE_SIZE * SAMPLE_SIZE],
) -> f64 {
    window.fill(0.0);
    let mut count = 0;
    // Native packs in-bounds values at the front; padding remains at the end.
    for row in y.saturating_sub(RADIUS)..=(y + RADIUS).min(height - 1) {
        for column in x.saturating_sub(RADIUS)..=(x + RADIUS).min(width - 1) {
            window[count] = plane[row * width + column].into();
            count += 1;
        }
    }
    quickmedian_double(window)
}

fn convert_plane(
    image: &FitsImage,
    channel: usize,
    word: bool,
    dither: bool,
    mut state: u64,
    output: &mut [f64],
) {
    let width = image.width() as usize;
    let height = image.height() as usize;
    let source = image.plane(channel).unwrap();
    for (y, row) in output.chunks_exact_mut(width).enumerate() {
        let source = &source[(height - y - 1) * width..(height - y) * width];
        for (pixel, &value) in row.iter_mut().zip(source) {
            *pixel = f64::from(normalized(value, word));
            if dither {
                state = state.wrapping_mul(1103515245).wrapping_add(12345);
                let noise = ((state as u32) % 1048576) as f32 * DITHER_SCALE;
                *pixel += f64::from(noise);
            }
        }
    }
}

fn write_plane(image: &mut FitsImage, channel: usize, word: bool, plane: &[f64]) {
    let width = image.width() as usize;
    let height = image.height() as usize;
    for (y, row) in image.plane_mut(channel).unwrap().chunks_exact_mut(width).enumerate() {
        let source = &plane[(height - y - 1) * width..(height - y) * width];
        for (pixel, &value) in row.iter_mut().zip(source) {
            *pixel = if word {
                f64::from(round_to_word(value * f64::from(WORD_MAX)))
            } else {
                f64::from(value as f32)
            };
        }
    }
}

fn evaluate(c: &[f64], degree: usize, x: f64, y: f64) -> f64 {
    // Keep the native evaluators' left-associative additions and multiplication
    // order, rather than using Horner's method or the solver's design rows.
    match degree {
        1 => c[0] + c[1] * x + c[2] * y,
        2 => {
            c[0] + c[1] * x + c[2] * y + c[3] * (x * x) + c[4] * (y * x)
                + c[5] * (y * y)
        }
        3 => {
            c[0] + c[1] * x + c[2] * y + (x * x) * c[3] + (y * x) * c[4]
                + (y * y) * c[5] + (x * x) * x * c[6] + (x * x) * y * c[7]
                + x * (y * y) * c[8] + (y * y) * y * c[9]
        }
        4 => {
            c[0] + c[1] * x + c[2] * y + (x * x) * c[3] + (x * y) * c[4]
                + (y * y) * c[5] + (x * x) * x * c[6] + (x * x) * y * c[7]
                + x * (y * y) * c[8] + (y * y) * y * c[9]
                + (x * x) * (x * x) * c[10] + (x * x) * (x * y) * c[11]
                + (x * x) * (y * y) * c[12] + (x * y) * (y * y) * c[13]
                + (y * y) * (y * y) * c[14]
        }
        _ => unreachable!(),
    }
}

// GSL's online mean uses an x87 long double accumulator, including a rounded
// long-double subtraction, division and addition on every iteration. Emulate
// its 64-bit significand with integer arithmetic; f64 or a naive sum can move
// a corrected WORD across its half-integer rounding boundary.
#[derive(Clone, Copy)]
struct Extended {
    negative: bool,
    significand: u64,
    exponent: i32,
}

impl Extended {
    const ZERO: Self = Self { negative: false, significand: 0, exponent: 0 };

    fn from_f64(value: f64) -> Self {
        let bits = value.to_bits();
        let fraction = bits & ((1u64 << 52) - 1);
        let encoded_exponent = ((bits >> 52) & 0x7ff) as i32;
        let (significand, exponent) = if encoded_exponent == 0 {
            (fraction, -1074)
        } else {
            (fraction | (1u64 << 52), encoded_exponent - 1023 - 52)
        };
        Self::rounded(significand as u128, exponent, bits >> 63 != 0)
    }

    fn rounded(magnitude: u128, mut exponent: i32, negative: bool) -> Self {
        if magnitude == 0 {
            return Self::ZERO;
        }
        let bits = 128 - magnitude.leading_zeros();
        let significand = if bits > 64 {
            let shift = bits - 64;
            let mut high = magnitude >> shift;
            let remainder = magnitude & ((1u128 << shift) - 1);
            let half = 1u128 << (shift - 1);
            if remainder > half || (remainder == half && high & 1 != 0) {
                high += 1;
            }
            exponent += shift as i32;
            if high == 1u128 << 64 {
                exponent += 1;
                high >>= 1;
            }
            high as u64
        } else {
            exponent -= (64 - bits) as i32;
            (magnitude << (64 - bits)) as u64
        };
        Self { negative, significand, exponent }
    }

    fn negate(mut self) -> Self {
        self.negative = !self.negative;
        self
    }

    fn add(self, rhs: Self) -> Self {
        if self.significand == 0 {
            return rhs;
        }
        if rhs.significand == 0 {
            return self;
        }
        let (high, low) = if self.exponent >= rhs.exponent { (self, rhs) } else { (rhs, self) };
        let shift = (high.exponent - low.exponent) as u32;
        let a = (high.significand as u128) << 3;
        let low_bits = (low.significand as u128) << 3;
        let b = if shift >= 128 {
            1
        } else if shift == 0 {
            low_bits
        } else {
            (low_bits >> shift) | u128::from(low_bits & ((1u128 << shift) - 1) != 0)
        };
        let (magnitude, negative) = if high.negative == low.negative {
            (a + b, high.negative)
        } else if a >= b {
            (a - b, high.negative)
        } else {
            (b - a, low.negative)
        };
        Self::rounded(magnitude, high.exponent - 3, negative)
    }

    fn divide(self, divisor: usize) -> Self {
        if self.significand == 0 {
            return self;
        }
        let shift = usize::BITS - divisor.leading_zeros() + 3;
        let numerator = (self.significand as u128) << shift;
        let divisor = divisor as u128;
        let quotient = numerator / divisor;
        let sticky = u128::from(numerator % divisor != 0);
        Self::rounded(quotient | sticky, self.exponent - shift as i32, self.negative)
    }

    fn to_f64(self) -> f64 {
        if self.significand == 0 {
            return 0.0;
        }
        // Native image values and their means are f32-range, so this power is
        // normal in f64 and the sole rounding is the integer-to-f64 conversion.
        let magnitude = self.significand as f64 * 2.0f64.powi(self.exponent);
        if self.negative { -magnitude } else { magnitude }
    }
}

fn native_mean(data: &[f64]) -> f64 {
    let mut mean = Extended::ZERO;
    for (i, &value) in data.iter().enumerate() {
        if !value.is_finite() {
            // An infinity becomes NaN at the next recurrence (infinity minus
            // infinity); NaNs propagate immediately.
            return if i + 1 == data.len() { value } else { f64::NAN };
        }
        let delta = Extended::from_f64(value).add(mean.negate());
        mean = mean.add(delta.divide(i + 1));
    }
    mean.to_f64()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn gradient(channels: usize) -> FitsImage {
        let (width, height) = (619, 109);
        let samples = (0..channels).flat_map(|channel| {
            (0..height).flat_map(move |bottom_y| {
                (0..width).map(move |x| {
                    let y = height - bottom_y - 1;
                    let value = match channel {
                        0 => 0.25 + x as f64 / 4096.0 + y as f64 / 1024.0,
                        1 => 0.5 - x as f64 / 8192.0 + y as f64 / 2048.0,
                        _ => 0.125 + x as f64 / 8192.0 - y as f64 / 4096.0,
                    };
                    f64::from(value as f32)
                })
            })
        }).collect();
        FitsImage::with_samples(-32, width, height, channels, samples)
    }

    #[test]
    fn removes_top_down_plane_gradient_and_retains_mean() {
        let mut image = gradient(1);
        let mean = native_mean(image.samples());
        subtract(&mut image, 1, false, || 0).unwrap();
        for &value in image.samples() {
            assert!((value - mean).abs() <= f64::from(f32::EPSILON));
        }
    }

    #[test]
    fn rgb_fits_each_original_channel_independently() {
        let mut image = gradient(3);
        let means: Vec<_> = (0..3).map(|c| native_mean(image.plane(c).unwrap())).collect();
        let mut calls = 0;
        subtract(&mut image, 1, false, || {
            calls += 1;
            calls
        }).unwrap();
        assert_eq!(calls, 3);
        for (channel, mean) in means.into_iter().enumerate() {
            for &value in image.plane(channel).unwrap() {
                assert!((value - mean).abs() <= f64::from(f32::EPSILON));
            }
        }
    }

    #[test]
    fn empty_and_insufficient_background_leave_pixels_unchanged() {
        for (width, height, value, degree) in [(20, 12, 0.0, 1), (500, 12, 1.0, 4)] {
            let mut image = FitsImage::with_samples(
                -32, width, height, 1, vec![value; width as usize * height as usize],
            );
            let original = image.samples().to_vec();
            let error = subtract(&mut image, degree, false, || 0).unwrap_err();
            assert_eq!(error.to_string(), "There are not enough background samples. The background to be extracted cannot be computed.\n");
            assert_eq!(image.samples(), original);
        }
    }

    #[test]
    fn rejects_native_zero_stride_and_unsigned_height_underflow() {
        for (width, height) in [(19, 30), (20, 11)] {
            let mut image = FitsImage::with_samples(-32, width, height, 1,
                vec![0.5; width as usize * height as usize]);
            assert_eq!(subtract(&mut image, 1, false, || 0).unwrap_err().kind(), io::ErrorKind::InvalidInput);
        }
    }

    #[test]
    fn padded_windows_keep_their_zero_tail() {
        let plane = vec![1.0f32; 25 * 25];
        let mut work = [9.0; SAMPLE_SIZE * SAMPLE_SIZE];
        assert_eq!(sample_median(&plane, 25, 25, 0, 0, &mut work), 0.0);
        assert_eq!(sample_median(&plane, 25, 25, 12, 12, &mut work), 1.0);
        assert_eq!(sample_median(&plane, 25, 25, 0, 0, &mut work), 0.0);
    }

    #[test]
    fn dither_repeats_and_channels_use_independent_seeds() {
        let source = FitsImage::with_samples(-32, 20, 12, 3, vec![0.5; 20 * 12 * 3]);
        let mut a = vec![0.0; 20 * 12];
        let mut b = a.clone();
        let mut c = a.clone();
        convert_plane(&source, 0, false, true, 42, &mut a);
        convert_plane(&source, 1, false, true, 42, &mut b);
        convert_plane(&source, 2, false, true, 43, &mut c);
        assert_eq!(a, b);
        assert_ne!(a, c);
        let state = 42u64.wrapping_mul(1103515245).wrapping_add(12345);
        assert_eq!(a[0], 0.5 + f64::from(((state as u32) % 1048576) as f32 * DITHER_SCALE));
        assert!(a.iter().all(|&value| (0.5..0.5001).contains(&value)));
    }

    #[test]
    fn subtract_dither_is_reproducible_without_reusing_a_different_seed() {
        let mut a = gradient(1);
        let mut b = a.clone();
        let mut c = a.clone();
        subtract(&mut a, 1, true, || 42).unwrap();
        subtract(&mut b, 1, true, || 42).unwrap();
        subtract(&mut c, 1, true, || 43).unwrap();
        assert_eq!(a.samples(), b.samples());
        assert_ne!(a.samples(), c.samples());
    }

    #[test]
    fn correction_rounds_word_but_only_casts_float_and_retains_metadata() {
        let values = [-0.25, 0.5 / 65535.0, 1.5 / 65535.0, 2.0];
        let mut word = FitsImage::from_unsigned(2, 2, 1, true, vec![0.0; 4], &[("OBJECT", "original")]);
        write_plane(&mut word, 0, true, &values);
        assert_eq!(word.samples(), &[2.0, 65535.0, 0.0, 1.0]);
        assert_eq!(word.bitpix(), 8);
        assert_eq!(word.keyword("OBJECT"), Some("original"));
        let mut float = FitsImage::with_samples(-32, 2, 2, 1, vec![0.0; 4]);
        write_plane(&mut float, 0, false, &values);
        assert_eq!(float.samples(), &[f64::from(values[2] as f32), 2.0, -0.25, f64::from(values[1] as f32)]);
        let mut converted = vec![0.0; 4];
        convert_plane(&word, 0, true, false, 0, &mut converted);
        assert_eq!(converted, vec![0.0, f64::from(1.0f32 / WORD_MAX), f64::from(2.0f32 / WORD_MAX), 1.0]);
    }

    #[test]
    fn extended_mean_preserves_small_residual_after_cancellation() {
        assert_eq!(native_mean(&[1.0, 2.0, 3.0]), 2.0);
        assert_eq!(native_mean(&[1.0, -1.0]), 0.0);
        assert_eq!(native_mean(&[1.0e16, 1.0, -1.0e16]), 0.33349609375);
    }
}
