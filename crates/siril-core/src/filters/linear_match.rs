// SPDX-License-Identifier: GPL-3.0-or-later
// Port of Siril 0.99.11 src/gui/linear_match.c:38-169.
// Copyright (C) 2005-2011 Francois Meyer; 2012-2021 team free-astro.
// Regression arithmetic from GSL 2.6 fit/linear.c (gsl_fit_linear).
// Copyright (C) 2000, 2007 Brian Gough.

use crate::fits::FitsImage;
use std::io;

/// The normalized fit `reference = intercept + slope * target` for one plane.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Coefficients {
    pub intercept: f64,
    pub slope: f64,
    pub count: usize,
}

// optimize_utils.h takes all three arguments as float, even when its callers
// pass double bounds. Keep the ternaries: Rust's min/max differ for NaN.
fn in_interval(value: f32, low: f32, high: f32) -> bool {
    let max_value = if value > low { value } else { low };
    value == if max_value < high { max_value } else { high }
}

fn normalized(value: f64, integer: bool) -> f64 {
    if integer {
        f64::from(value as u16) / 65535.0
    } else {
        f64::from(value as f32)
    }
}

fn fit_channel(
    target: &[f64],
    reference: &[f64],
    target_integer: bool,
    reference_integer: bool,
    low: f32,
    high: f32,
) -> Coefficients {
    // Replay the selected samples rather than allocating GSL's x/y arrays.
    // Each pass visits exactly the same selected indices in native plane order.
    let samples = || {
        target.iter().zip(reference).filter_map(|(&x, &y)| {
            let reference_value = if reference_integer {
                f32::from(y as u16)
            } else {
                y as f32
            };
            in_interval(reference_value, low, high).then(|| {
                (
                    normalized(x, target_integer),
                    normalized(y, reference_integer),
                )
            })
        })
    };

    // GSL uses online means, then online means of the centered products.
    // Do not replace these with sums, a one-pass covariance, or fused products.
    let (mut mean_x, mut mean_y) = (0.0, 0.0);
    let mut count = 0;
    for (i, (x, y)) in samples().enumerate() {
        let denominator = i as f64 + 1.0;
        mean_x += (x - mean_x) / denominator;
        mean_y += (y - mean_y) / denominator;
        count += 1;
    }
    let (mut mean_dx2, mut mean_dxdy) = (0.0, 0.0);
    for (i, (x, y)) in samples().enumerate() {
        let dx = x - mean_x;
        let dy = y - mean_y;
        let denominator = i as f64 + 1.0;
        mean_dx2 += (dx * dx - mean_dx2) / denominator;
        mean_dxdy += (dx * dy - mean_dxdy) / denominator;
    }
    let slope = mean_dxdy / mean_dx2;
    let intercept = mean_y - mean_x * slope;
    // GSL's remaining residual/covariance pass cannot affect these outputs.
    // In particular, zero/one samples and constant x retain IEEE NaN results.
    Coefficients {
        intercept,
        slope,
        count,
    }
}

fn round_to_word(value: f64) -> f64 {
    if value <= 0.0 {
        0.0
    } else if value > 65535.0 {
        65535.0
    } else {
        f64::from((value + 0.5) as u16)
    }
}

/// Fit and apply Siril's reference-masked linear match, returning coefficients
/// in channel order for the caller's `y_0 = %e + %e*x_0 (%d)` log lines.
///
/// Samples must already have Siril's WORD or f32 representation. Positive
/// BITPIX selects WORD semantics, including division by 65535 for byte images.
/// A float target's reference must be loaded with the native force-float
/// conversion by the caller; this function does not change either image's type.
/// Reference bounds are inclusive and narrowed by native `inInterval(float, ...)`.
/// All target pixels are transformed, not just those selected for fitting.
///
/// Unlike the original's undefined RGB tail reads, counts are independent per
/// channel (the explicitly approved safety correction). Degenerate fits are
/// otherwise left untouched: NaN coefficients propagate to float output.
pub fn linear_match(
    target: &mut FitsImage,
    reference: &FitsImage,
    low: f64,
    high: f64,
) -> io::Result<Vec<Coefficients>> {
    if target.width() != reference.width()
        || target.height() != reference.height()
        || target.channels() != reference.channels()
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "Images must have same dimensions.",
        ));
    }
    let target_integer = target.bitpix() > 0;
    let reference_integer = reference.bitpix() > 0;
    let (low, high) = if reference_integer {
        ((low * 65535.0) as f32, (high * 65535.0) as f32)
    } else {
        (low as f32, high as f32)
    };
    let mut coefficients = Vec::with_capacity(target.channels());
    for channel in 0..target.channels() {
        let fit = fit_channel(
            target.plane(channel).unwrap(),
            reference.plane(channel).unwrap(),
            target_integer,
            reference_integer,
            low,
            high,
        );
        for value in target.plane_mut(channel).unwrap() {
            *value = if target_integer {
                // Preserve the double expression's operation order, including
                // scaling only the intercept before round_to_WORD.
                round_to_word(f64::from(*value as u16) * fit.slope + fit.intercept * 65535.0)
            } else {
                f64::from((f64::from(*value as f32) * fit.slope + fit.intercept) as f32)
            };
        }
        coefficients.push(fit);
    }
    target.refresh_range();
    Ok(coefficients)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mono(bitpix: i32, samples: &[f64]) -> FitsImage {
        FitsImage::with_samples(bitpix, samples.len() as u32, 1, 1, samples.to_vec())
    }

    #[test]
    fn rgb_fits_use_independent_reference_counts_and_transform_entire_planes() {
        let mut target = FitsImage::with_samples(
            -32, 4, 1, 3,
            vec![0.0, 0.25, 0.5, 0.75, 0.0, 0.25, 0.5, 0.75, 0.0, 0.25, 0.5, 0.75],
        );
        let reference = FitsImage::with_samples(
            -32, 4, 1, 3,
            vec![0.125, 0.25, 0.375, 0.5, 0.25, 0.5, 0.75, 1.0, -0.25, 0.25, 0.75, 1.25],
        );
        let fits = linear_match(&mut target, &reference, 0.125, 0.75).unwrap();
        assert_eq!(fits, vec![
            Coefficients { intercept: 0.125, slope: 0.5, count: 4 },
            Coefficients { intercept: 0.25, slope: 1.0, count: 3 },
            Coefficients { intercept: -0.25, slope: 2.0, count: 2 },
        ]);
        assert_eq!(target.samples(), reference.samples());
    }

    #[test]
    fn rejection_uses_only_reference_and_includes_both_endpoints() {
        let mut target = mono(-32, &[-2.0, 2.0, 6.0, 10.0]);
        let reference = mono(-32, &[0.0, 0.25, 0.5, 1.0]);
        let fits = linear_match(&mut target, &reference, 0.25, 0.5).unwrap();
        assert_eq!(fits[0], Coefficients { intercept: 0.125, slope: 0.0625, count: 2 });
        assert_eq!(target.samples(), &[0.0, 0.25, 0.5, 0.75]);
    }

    #[test]
    fn byte_target_uses_word_normalization_and_word_output_range() {
        let mut target = mono(8, &[0.0, 100.0, 200.0, 255.0]);
        let reference = mono(16, &[100.0, 200.0, 300.0, 65535.0]);
        let fits = linear_match(&mut target, &reference, 100.0 / 65535.0, 300.0 / 65535.0).unwrap();
        assert_eq!(fits[0].count, 3);
        assert!((fits[0].slope - 1.0).abs() < 1e-14);
        assert!((fits[0].intercept - 100.0 / 65535.0).abs() < 1e-18);
        assert_eq!(target.samples(), &[100.0, 200.0, 300.0, 355.0]);
    }

    #[test]
    fn byte_reference_is_not_normalized_by_255() {
        let mut target = mono(-32, &[0.0, 1.0]);
        let reference = mono(8, &[0.0, 200.0]);
        let fits = linear_match(&mut target, &reference, 0.0, 200.0 / 65535.0).unwrap();
        assert_eq!(fits[0].count, 2);
        assert_eq!(fits[0].intercept, 0.0);
        assert_eq!(fits[0].slope, 200.0 / 65535.0);
        assert_eq!(target.samples(), &[0.0, f64::from((200.0 / 65535.0) as f32)]);
    }

    #[test]
    fn word_apply_saturates_only_after_double_affine_expression() {
        let mut target = mono(16, &[0.0, 1.0, 2.0, 40000.0]);
        let reference = mono(16, &[1.0, 3.0, 5.0, 65535.0]);
        linear_match(&mut target, &reference, 0.0, 5.0 / 65535.0).unwrap();
        assert_eq!(target.samples(), &[1.0, 3.0, 5.0, 65535.0]);
    }

    #[test]
    fn double_bounds_narrow_at_native_float_interval_call() {
        let mut target = mono(-32, &[0.0, 1.0]);
        let reference = mono(-32, &[0.25, 0.5]);
        let fits = linear_match(&mut target, &reference, 0.25 + 1e-10, 0.5 - 1e-10).unwrap();
        assert_eq!(fits[0].count, 2);
        assert_eq!(target.samples(), &[0.25, 0.5]);
    }

    #[test]
    fn empty_single_and_constant_target_fits_keep_gsl_nan_behavior() {
        for (values, reference, low, high, count) in [
            (vec![0.0, 1.0], vec![0.0, 1.0], 0.25, 0.75, 0),
            (vec![0.0, 1.0], vec![0.0, 1.0], 1.0, 1.0, 1),
            (vec![0.5, 0.5], vec![0.0, 1.0], 0.0, 1.0, 2),
        ] {
            let mut target = mono(-32, &values);
            let reference = mono(-32, &reference);
            let fits = linear_match(&mut target, &reference, low, high).unwrap();
            assert_eq!(fits[0].count, count);
            assert!(fits[0].slope.is_nan());
            assert!(fits[0].intercept.is_nan());
            assert!(target.samples().iter().all(|value| value.is_nan()));
        }
    }

    #[test]
    fn nonfinite_reference_is_rejected_but_selected_target_nan_is_not() {
        let reference = mono(-32, &[f64::NAN, f64::NEG_INFINITY, 0.25, 0.5, f64::INFINITY]);
        let mut target = mono(-32, &[99.0, 99.0, 0.0, 1.0, 99.0]);
        let fits = linear_match(&mut target, &reference, 0.0, 1.0).unwrap();
        assert_eq!(fits[0], Coefficients { intercept: 0.25, slope: 0.25, count: 2 });
        assert_eq!(target.samples(), &[25.0, 25.0, 0.25, 0.5, 25.0]);
        let mut target = mono(-32, &[0.0, 0.0, f64::NAN, 1.0, 0.0]);
        let fits = linear_match(&mut target, &reference, 0.0, 1.0).unwrap();
        assert_eq!(fits[0].count, 2);
        assert!(fits[0].slope.is_nan());
        assert!(target.samples().iter().all(|value| value.is_nan()));
    }

    #[test]
    fn dimension_or_channel_mismatch_does_not_modify_target() {
        let mut target = mono(-32, &[0.0, 1.0]);
        for reference in [
            FitsImage::with_samples(-32, 1, 2, 1, vec![0.0, 1.0]),
            FitsImage::with_samples(-32, 2, 1, 3, vec![0.0; 6]),
        ] {
            let error = linear_match(&mut target, &reference, 0.0, 1.0).unwrap_err();
            assert_eq!(error.kind(), io::ErrorKind::InvalidInput);
            assert_eq!(target.samples(), &[0.0, 1.0]);
        }
    }
}
