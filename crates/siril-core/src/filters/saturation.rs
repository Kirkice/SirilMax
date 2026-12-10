// SPDX-License-Identifier: GPL-3.0-or-later
// Port of Siril 0.99.11 src/filters/saturation.c and the HSL helpers of
// src/algos/colors.c.
// Copyright (C) 2005-2011 Francois Meyer; 2012-2021 team free-astro.
// See docs/SIRIL-AUTHORS.txt.

//! `satu`: HSL saturation enhancement, with an optional hue window.

use super::background_level;
use crate::colors::{hsl_to_rgb, hsl_to_rgb_float_sat, rgb_to_hsl, rgb_to_hsl_float_sat};
use crate::fits::FitsImage;
use crate::stats::round_to_word;
use std::io;

const USHRT_MAX_DOUBLE: f64 = 65535.0;

/// `enhance_saturation()`.
///
/// `h_min` and `h_max` are in degrees and describe the hue window in which the
/// saturation is scaled by `1 + coeff`; `h_min > h_max` selects the wrap-around
/// (red) window.  Pixels darker than the background level are left alone.
pub fn enhance_saturation(
    image: &mut FitsImage,
    coeff: f64,
    h_min: f64,
    h_max: f64,
    background_factor: f64,
) -> io::Result<()> {
    let channels = image.channels();
    // Mono images have `pdata[1] == pdata[2] == pdata[0]` upstream, so all three
    // reads and the three writes address the same plane.
    let layer = |index: usize| index.min(channels - 1);
    let bg = background_level(image, layer(1), background_factor)?;
    if image.bitpix() > 0 {
        enhance_saturation_ushort(image, coeff, h_min, h_max, bg)
    } else {
        enhance_saturation_float(image, coeff, h_min, h_max, bg)
    }
}

fn enhance_saturation_ushort(
    image: &mut FitsImage,
    coeff: f64,
    h_min: f64,
    h_max: f64,
    bg: f64,
) -> io::Result<()> {
    // `args->h_min /= 360.0; args->h_max /= 360.0;`
    let (h_min, h_max) = (h_min / 360.0, h_max / 360.0);
    let out = apply(image, bg, |r, g, b| {
        let r = r / USHRT_MAX_DOUBLE;
        let g = g / USHRT_MAX_DOUBLE;
        let b = b / USHRT_MAX_DOUBLE;
        let (h, mut s, l) = rgb_to_hsl(r, g, b);
        if l > bg {
            let inside = if h_min > h_max {
                h >= h_min || h <= h_max
            } else {
                h >= h_min && h <= h_max
            };
            if inside {
                s += s * coeff;
            }
            if s < 0.0 {
                s = 0.0;
            } else if s > 1.0 {
                s = 1.0;
            }
        }
        let (r, g, b) = hsl_to_rgb(h, s, l);
        // Even when the pixel is skipped the HSL round trip is applied, exactly
        // as the C code does after the `if (l > bg)` block.
        (
            round_to_word(r * USHRT_MAX_DOUBLE) as f64,
            round_to_word(g * USHRT_MAX_DOUBLE) as f64,
            round_to_word(b * USHRT_MAX_DOUBLE) as f64,
        )
    });
    write_planes(image, out)
}

fn enhance_saturation_float(
    image: &mut FitsImage,
    coeff: f64,
    h_min: f64,
    h_max: f64,
    bg: f64,
) -> io::Result<()> {
    // `args->h_min /= 60.0; args->h_max /= 60.0;` because the float helpers work
    // in sextants.
    let (h_min, h_max) = ((h_min / 60.0) as f32, (h_max / 60.0) as f32);
    let bg = bg as f32;
    let s_mult = 1.0f32 + coeff as f32;
    let out = apply(image, f64::from(bg), |r, g, b| {
        let (mut r, mut g, mut b) = (r as f32, g as f32, b as f32);
        let (h, mut s, l) = rgb_to_hsl_float_sat(r, g, b, bg);
        if l > bg {
            let inside = if h_min > h_max {
                h >= h_min || h <= h_max
            } else {
                h >= h_min && h <= h_max
            };
            if inside {
                s *= s_mult;
            }
            s = if s > 1.0 { 1.0 } else { s };
            let (nr, ng, nb) = hsl_to_rgb_float_sat(h, s, l);
            r = nr;
            g = ng;
            b = nb;
        }
        (f64::from(r), f64::from(g), f64::from(b))
    });
    write_planes(image, out)
}

/// Runs `f` on the three channel triplets of the image.
fn apply(
    image: &FitsImage,
    _bg: f64,
    f: impl Fn(f64, f64, f64) -> (f64, f64, f64),
) -> [Vec<f64>; 3] {
    let channels = image.channels();
    // Mono images alias `pdata[1]` and `pdata[2]` onto `pdata[0]`.
    let layer = |index: usize| index.min(channels - 1);
    let size = image.width() as usize * image.height() as usize;
    let planes = [layer(0), layer(1), layer(2)]
        .map(|index| image.plane(index).unwrap_or(&[]).to_vec());
    let mut out: [Vec<f64>; 3] = [vec![0.0; size], vec![0.0; size], vec![0.0; size]];
    for i in 0..size {
        let (r, g, b) = f(planes[0][i], planes[1][i], planes[2][i]);
        out[0][i] = r;
        out[1][i] = g;
        out[2][i] = b;
    }
    out
}

/// Stores the results, in channel order, so that the mono case ends up with the
/// last write — which is what happens upstream when all three pointers alias.
fn write_planes(image: &mut FitsImage, out: [Vec<f64>; 3]) -> io::Result<()> {
    let channels = image.channels();
    for (index, values) in out.into_iter().enumerate() {
        let layer = index.min(channels - 1);
        let size = values.len();
        let plane = image
            .plane_mut(layer)
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "layer does not exist"))?;
        debug_assert_eq!(plane.len(), size);
        plane.copy_from_slice(&values);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn image(bitpix: i32, channels: usize, samples: Vec<f64>) -> FitsImage {
        let size = samples.len() / channels;
        FitsImage::with_samples(bitpix, size as u32, 1, channels, samples)
    }

    #[test]
    fn a_grey_image_is_unchanged_by_a_saturation_boost() {
        let samples = vec![1000.0, 2000.0, 3000.0, 4000.0];
        let mut grey = image(16, 1, samples.clone());
        enhance_saturation(&mut grey, 1.0, 0.0, 360.0, 1.0).unwrap();
        assert_eq!(grey.plane(0).unwrap(), samples.as_slice());
    }

    #[test]
    fn a_saturated_pixel_keeps_its_value_inside_the_window() {
        // Plane 0 is red, plane 2 is blue: pure blue then pure red.
        let mut rgb = image(16, 3, vec![0.0, 65535.0, 0.0, 0.0, 65535.0, 0.0]);
        enhance_saturation(&mut rgb, 1.0, 61.0, 200.0, 0.0).unwrap();
        // Blue (240 deg) is inside the window but already saturated, and red is
        // outside it, so nothing changes.
        assert_eq!(rgb.plane(0).unwrap(), &[0.0, 65535.0]);
        assert_eq!(rgb.plane(2).unwrap(), &[65535.0, 0.0]);
    }

    #[test]
    fn an_unsaturated_colour_becomes_saturated_inside_the_window() {
        // A pale green pixel: v = 0.9, m = 0.5, so s = 0.4 / 0.6 with l = 0.7.
        let mut rgb = image(16, 3, vec![32768.0, 58982.0, 32768.0]);
        enhance_saturation(&mut rgb, 1.0, 0.0, 360.0, 0.0).unwrap();
        assert_eq!(rgb.plane(1).unwrap()[0], 65535.0);
        let (r, b) = (rgb.plane(0).unwrap()[0], rgb.plane(2).unwrap()[0]);
        assert!(r < 32768.0, "{r}");
        assert_eq!(r, b);
    }

    #[test]
    fn the_red_window_wraps_around_zero() {
        // A magenta-leaning red at hue 350 degrees: v = 0.9, m = 0.4.
        let magenta_red = || image(16, 3, vec![58982.0, 26214.0, 32768.0]);
        let mut rgb = magenta_red();
        enhance_saturation(&mut rgb, 1.0, 346.0, 20.0, 0.0).unwrap();
        assert!(rgb.plane(1).unwrap()[0] < 26214.0);
        // The same pixel is outside the 61..200 degree window.
        let mut rgb = magenta_red();
        enhance_saturation(&mut rgb, 1.0, 61.0, 200.0, 0.0).unwrap();
        assert_eq!(rgb.plane(1).unwrap()[0], 26214.0);
    }

    #[test]
    fn the_float_path_scales_saturation_of_bright_pixels() {
        // v = 0.9, m = 0.5, so the boost takes s from 2/3 to 1 and v to 1.0.
        let mut rgb = image(-32, 3, vec![0.9, 0.5, 0.5]);
        enhance_saturation(&mut rgb, 1.0, 0.0, 360.0, 0.0).unwrap();
        assert!(rgb.plane(0).unwrap()[0] > 0.99);
        assert!(rgb.plane(1).unwrap()[0] < 0.41);
        assert_eq!(rgb.plane(1).unwrap()[0], rgb.plane(2).unwrap()[0]);
    }

    #[test]
    fn the_float_path_skips_pixels_below_the_background() {
        // The green layer sits around 0.5, so twice the background level is
        // around 1.0 and the dark pixel stays below it.
        let samples = vec![0.5, 0.01, 0.5, 0.02, 0.5, 0.03, 0.55, 0.05];
        let mut rgb = image(-32, 3, samples.clone());
        enhance_saturation(&mut rgb, 1.0, 0.0, 360.0, 1.0).unwrap();
        for (channel, expected) in [(0, 0.01), (1, 0.02), (2, 0.03)] {
            assert!((rgb.plane(channel).unwrap()[1] - expected).abs() < 1e-7);
        }
        // The first pixel has l = 0.5, below twice the background level.
        assert!((rgb.plane(0).unwrap()[0] - 0.5).abs() < 1e-7);
    }
}
