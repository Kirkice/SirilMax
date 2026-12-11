// SPDX-License-Identifier: GPL-3.0-or-later
// Port of Siril 0.99.11 core/siril.c::ddp and core/arithm.c primitives.
// Copyright (C) 2005-2011 Francois Meyer; 2012-2021 team free-astro.

use super::gaussian::unsharp;
use crate::fits::FitsImage;
use std::io;

const INV_WORD: f32 = 0.000015259022;
const INV_BYTE: f32 = 0.0039215686;

#[inline]
fn normalized(value: f64, bitpix: i32) -> f32 {
    let value = value as f32;
    if bitpix == 8 {
        value * INV_BYTE
    } else if bitpix > 0 {
        value * INV_WORD
    } else {
        value
    }
}

#[inline]
fn denominator(blurred: f64, bitpix: i32, level: f32) -> f32 {
    // soper(OPER_ADD, TRUE) stores a float before nozero compares it.
    let value = normalized(blurred, bitpix) + level;
    if value <= 0.0 {
        // nozero uses division, unlike ushort_to_float_range's multiplication.
        1.0_f32 / 65535.0_f32
    } else {
        value
    }
}

#[inline]
fn divide(value: f32, denominator: f32, level: f32) -> f32 {
    // imoper_to_float: divide, scale, then asymmetric garbage clipping.
    // In particular, do not reassociate this as (value * level) / denominator.
    let mut result = if denominator == 0.0 { 0.0 } else { value / denominator };
    if level != 1.0 {
        result *= level;
    }
    if result > 1.0 {
        result = 1.0;
    }
    if result < -1.0 {
        result = 0.0;
    }
    result
}

/// Digital development, preserving Siril's blur-before-promotion and f32 stages.
///
/// An out-of-range level returns `InvalidInput` with the native diagnostic.
/// A non-positive sigma returns `InvalidInput` without changing the image;
/// native `unsharp` returns failure silently in that case. No coefficient sign
/// restriction is imposed: the last stage is the internal scalar primitive,
/// not the user-facing `mul` command. Successful integer input becomes -32-bit
/// float; float input retains its format and metadata.
pub fn ddp(image: &mut FitsImage, level: i32, coeff: f32, sigma: f32) -> io::Result<()> {
    if !(0..=65535).contains(&level) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "ddp level argument must be [0, 65535]",
        ));
    }
    // Check before cloning: native makes the copy first, but has no observable
    // image mutation or diagnostic when unsharp refuses this sigma.
    if !(sigma > 0.0) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "ddp unsharp failed: sigma must be greater than zero",
        ));
    }
    let level = level as f32 * INV_WORD;
    let bitpix = image.bitpix();
    let mut blurred = image.clone();
    unsharp(&mut blurred, f64::from(sigma), 0.0)?;

    if bitpix > 0 {
        // FitsImage's format conversion takes ownership of a Vec. Allocate the
        // promoted output once; do not clone an additional full image just to
        // change BITPIX. The denominator need not itself be materialized.
        let result = image.samples().iter().zip(blurred.samples()).map(|(&a, &b)| {
            let quotient = divide(normalized(a, bitpix), denominator(b, bitpix, level), level);
            f64::from(quotient * coeff)
        }).collect();
        *image = image.processed_image(-32, result, None);
    } else {
        for (a, &b) in image.samples_mut().iter_mut().zip(blurred.samples()) {
            let quotient = divide(*a as f32, denominator(b, bitpix, level), level);
            *a = f64::from(quotient * coeff);
        }
        image.refresh_range();
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejected_level_and_sigma_leave_input_unchanged() {
        let mut image = FitsImage::with_samples(16, 1, 1, 1, vec![32768.0]);
        for (level, sigma) in [(-1, 1.0), (65536, 1.0), (100, 0.0), (100, -1.0), (100, f32::NAN)] {
            assert_eq!(ddp(&mut image, level, 1.0, sigma).unwrap_err().kind(), io::ErrorKind::InvalidInput);
            assert_eq!(image.bitpix(), 16);
            assert_eq!(image.samples(), &[32768.0]);
        }
    }

    #[test]
    fn byte_normalization_and_float_promotion_precede_final_scaling() {
        let mut image = FitsImage::with_samples(8, 1, 1, 1, vec![255.0]);
        ddp(&mut image, 65535, -2.0, 0.01).unwrap();
        assert_eq!(image.bitpix(), -32);
        // Native INV_UCHAR_MAX_SINGLE (.0039215686f) rounds below 1/255.
        assert_eq!(image.samples(), &[f64::from(-0.99999994_f32)]);
    }

    #[test]
    fn zero_level_and_zero_coefficient_are_not_errors() {
        let mut image = FitsImage::with_samples(16, 1, 1, 1, vec![0.0]);
        ddp(&mut image, 0, 1.0, 0.01).unwrap();
        assert_eq!(image.samples(), &[0.0]);
        let mut image = FitsImage::with_samples(16, 1, 1, 1, vec![65535.0]);
        ddp(&mut image, 65535, 0.0, 0.01).unwrap();
        assert_eq!(image.samples(), &[0.0]);
        assert_eq!(image.bitpix(), -32);
    }

    #[test]
    fn nozero_replaces_nonpositive_but_not_nan_or_positive_infinity() {
        let floor = 1.0_f32 / 65535.0;
        for value in [0.0, -0.0, -1.0, f64::NEG_INFINITY] {
            assert_eq!(denominator(value, -32, 0.0), floor);
        }
        assert!(denominator(f64::NAN, -32, 0.0).is_nan());
        assert_eq!(denominator(f64::INFINITY, -32, 0.0), f32::INFINITY);
    }

    #[test]
    fn division_clips_before_coefficient_and_preserves_nan() {
        assert_eq!(divide(2.0, 0.5, 1.0) * 3.0, 3.0);
        assert_eq!(divide(-1.0, 1.0, 1.0), -1.0);
        assert_eq!(divide(-1.01, 1.0, 1.0), 0.0);
        assert_eq!(divide(f32::INFINITY, 1.0, 1.0), 1.0);
        assert_eq!(divide(f32::NEG_INFINITY, 1.0, 1.0), 0.0);
        assert!(divide(f32::INFINITY, f32::INFINITY, 1.0).is_nan());
        assert!(divide(f32::NAN, 1.0, 0.0).is_nan());
        assert_eq!(divide(1.0, 0.0, 1.0), 0.0);
    }
}
