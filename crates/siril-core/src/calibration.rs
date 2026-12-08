// SPDX-License-Identifier: GPL-3.0-or-later
// Bias, dark, and flat arithmetic from Siril's src/core/preprocess.c
// and src/core/arithm.c. Copyright (C) 2005-2011 Francois Meyer;
// Copyright (C) 2012-2021 team free-astro.

use crate::{
    fits::FitsImage,
    normalization::histogram_median,
    sequence::{Kind, Sequence},
};
use std::{
    io,
    path::{Path, PathBuf},
};

#[derive(Clone, Copy, Default)]
pub struct Masters<'a> {
    pub bias: Option<&'a FitsImage>,
    pub dark: Option<&'a FitsImage>,
    pub flat: Option<&'a FitsImage>,
}

#[derive(Debug, Clone, Copy)]
pub enum FlatNormalization {
    Auto,
    /// Multiplicative factor in normalized floating-point units.
    Factor(f32),
}

#[derive(Clone, Copy)]
pub struct Calibration<'a> {
    pub masters: Masters<'a>,
    pub normalization: FlatNormalization,
}

#[derive(Clone, Copy, Default)]
pub(crate) struct PreprocessOptions {
    pub dark_map: bool,
    pub cfa: bool,
    pub equalize_cfa: bool,
    pub debayer: bool,
    pub force_16bit: bool,
}

#[derive(Default)]
pub(crate) enum DarkMap {
    #[default]
    Disabled,
    Rgb,
    XTrans,
    Hot(Vec<usize>),
}

impl DarkMap {
    fn from_master(dark: &FitsImage, integer: bool) -> io::Result<Self> {
        validate_depth(dark)?;
        if dark
            .keyword("BAYERPAT")
            .is_some_and(|pattern| pattern.len() > 4)
        {
            return Ok(Self::XTrans);
        }
        if dark.channels() != 1 {
            return Ok(Self::Rgb);
        }
        // src/filters/cosmetic_correction.c: script default is hot >=
        // median + 3*population sigma, capped at the sample ceiling. Zero
        // samples are omitted from the statistics, and cold repair is disabled.
        let words = integer && dark.bitpix() > 0;
        let source = dark.plane(0).unwrap();
        let range = if words { 65535.0 } else { 1.0 };
        let native = |p| {
            if words {
                word(dark, p)
            } else {
                normalized(dark, p)
            }
        };
        let mut data = Vec::new();
        data.try_reserve_exact(source.len())
            .map_err(io::Error::other)?;
        data.extend(source.iter().copied().map(native).filter(|&v| v != 0.0));
        if data.is_empty() {
            return Ok(Self::Hot(Vec::new()));
        }
        let (sum, sum2) = data.iter().fold((0.0, 0.0), |(sum, squares), &pixel| {
            let pixel = f64::from(pixel);
            (sum + pixel, squares + pixel * pixel)
        });
        let count = data.len() as f64;
        let mean = sum / count;
        let sigma = (sum2 / count - mean * mean).max(0.0).sqrt();
        let median = if words {
            crate::rejection::median(&mut data, true)
        } else {
            f64::from(histogram_median(&data, &mut Vec::new()))
        };
        let threshold = ((median + 3.0 * sigma) as f32).min(range);
        // Reuse the index list across every light; scan in FITS storage order.
        let hot = source
            .iter()
            .enumerate()
            .filter_map(|(index, &pixel)| (native(pixel) >= threshold).then_some(index))
            .collect();
        Ok(Self::Hot(hot))
    }

    pub(crate) fn log(&self, mut log: impl FnMut(&str)) {
        match self {
            Self::Disabled => (),
            Self::Rgb => {
                log("Darkmap cosmetic correction is only supported with single channel images")
            }
            Self::XTrans => log("Cosmetic correction cannot be applied on X-Trans files."),
            Self::Hot(hot) => {
                let count = hot.len();
                let label = if count == 1 { "pixel" } else { "pixels" };
                log(&format!("{count} corrected {label} (0 + {count})"));
            }
        }
    }

    fn repair(&self, pixels: &mut [f64], width: usize, height: usize, cfa: bool, integer: bool) {
        let Self::Hot(hot) = self else { return };
        let step = if cfa { 2 } else { 1 };
        for &index in hot {
            let (x, y) = ((index % width) as isize, (index / width) as isize);
            // Float path subtracts then adds the centre (rather than skipping
            // it), which affects rounding. In both paths repairs are in-place.
            let mut sum = if integer {
                0.0
            } else {
                -(pixels[index] as f32)
            };
            let mut count = 0;
            for yy in [y - step, y, y + step] {
                for xx in [x - step, x, x + step] {
                    if xx < 0 || yy < 0 || xx >= width as isize || yy >= height as isize {
                        continue;
                    }
                    if xx == x && yy == y {
                        if !integer {
                            sum += pixels[index] as f32;
                        }
                    } else {
                        sum += pixels[yy as usize * width + xx as usize] as f32;
                        count += 1;
                    }
                }
            }
            if count > 0 {
                let mean = sum / count as f32;
                pixels[index] = if integer {
                    f64::from(mean).round()
                } else {
                    f64::from(mean)
                };
            }
        }
    }
}

impl Calibration<'_> {
    /// Float preprocessing path: subtract the bias and dark, then divide
    /// by the normalized flat. This path doesn't perform cosmetic correction
    /// or dark optimization.
    pub fn apply(self, source: &FitsImage) -> io::Result<FitsImage> {
        self.apply_prepared(source, &DarkMap::Disabled, PreprocessOptions::default())
    }

    fn apply_prepared(
        self,
        source: &FitsImage,
        map: &DarkMap,
        opts: PreprocessOptions,
    ) -> io::Result<FitsImage> {
        validate_depth(source)?;
        let integer = opts.force_16bit;
        if integer && source.bitpix() < 0 {
            return Err(invalid(
                "Image operations can only be kept 16 bits if first input images are 16 bits. Aborting.",
            ));
        }
        for master in [self.masters.bias, self.masters.dark, self.masters.flat]
            .into_iter()
            .flatten()
        {
            validate_depth(master)?;
            if (source.width(), source.height(), source.channels())
                != (master.width(), master.height(), master.channels())
            {
                return Err(invalid("images must have the same dimensions and channels"));
            }
        }

        let factor = match (self.masters.flat, self.normalization) {
            (None, _) => 1.0,
            (Some(flat), FlatNormalization::Auto) => flat_mean(flat, integer)?,
            (Some(_), FlatNormalization::Factor(value)) if value.is_finite() && value > 0.0 => {
                value
            }
            _ => return Err(invalid("invalid flat normalization factor")),
        };
        let size = source.width() as usize * source.height() as usize * source.channels();
        let mut output = Vec::new();
        output.try_reserve_exact(size).map_err(io::Error::other)?;
        for layer in 0..source.channels() {
            let input = source.plane(layer).unwrap();
            let bias = self
                .masters
                .bias
                .map(|image| (image, image.plane(layer).unwrap()));
            let dark = self
                .masters
                .dark
                .map(|image| (image, image.plane(layer).unwrap()));
            let flat = self
                .masters
                .flat
                .map(|image| (image, image.plane(layer).unwrap()));
            for (index, &pixel) in input.iter().enumerate() {
                let mut value = if integer {
                    word(source, pixel)
                } else {
                    normalized(source, pixel)
                };
                for (master, plane) in [bias, dark].into_iter().flatten() {
                    if integer {
                        let dark_word = word_for(source, master, plane[index]).round();
                        value = (value - dark_word).clamp(0.0, 65535.0);
                    } else {
                        value = clip(value - normalized(master, plane[index]));
                    }
                }
                if let Some((master, plane)) = flat {
                    let divisor = if integer {
                        word_for(source, master, plane[index])
                    } else {
                        normalized(master, plane[index])
                    };
                    value = if divisor == 0.0 {
                        0.0
                    } else if integer {
                        round_word(factor * (value / divisor))
                    } else {
                        clip((value / divisor) * factor)
                    };
                }
                output.push(f64::from(value));
            }
        }
        map.repair(
            &mut output,
            source.width() as usize,
            source.height() as usize,
            opts.cfa,
            integer,
        );
        let bitpix = if !integer {
            -32
        } else if source.bitpix() == 8 {
            if output.iter().any(|&p| p > 255.0) {
                output
                    .iter_mut()
                    .for_each(|p| *p = (*p / 65535.0 * 255.0).trunc());
            }
            8
        } else {
            16
        };
        Ok(source.processed_image(bitpix, output, None))
    }
}

/// Save calibrated frames and the new descriptor without modifying any input.
/// If a frame fails, only outputs created by this operation are removed.
pub fn calibrate_sequence(
    source: &Path,
    sequence: &Sequence,
    calibration: Calibration<'_>,
    prefix: &str,
) -> io::Result<PathBuf> {
    preprocess_sequence(
        source,
        sequence,
        calibration,
        prefix,
        PreprocessOptions::default(),
    )
    .map(|(path, _)| path)
}

pub(crate) fn preprocess_sequence(
    source: &Path,
    sequence: &Sequence,
    calibration: Calibration<'_>,
    prefix: &str,
    opts: PreprocessOptions,
) -> io::Result<(PathBuf, DarkMap)> {
    if sequence.kind() != Kind::Regular {
        return Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "only regular FITS input sequences can be pre-processed",
        ));
    }
    let equalized_flat = if opts.equalize_cfa {
        calibration
            .masters
            .flat
            .map(|flat| equalize_cfa_flat(flat, opts.force_16bit))
            .transpose()?
    } else {
        None
    };
    let mut calibration = calibration;
    if let Some(flat) = equalized_flat.as_ref() {
        calibration.masters.flat = Some(flat);
    }
    if let (Some(flat), FlatNormalization::Auto) =
        (calibration.masters.flat, calibration.normalization)
    {
        validate_depth(flat)?;
        calibration.normalization = FlatNormalization::Factor(flat_mean(flat, opts.force_16bit)?);
    }
    let map = if let Some(dark) = calibration.masters.dark.filter(|_| opts.dark_map) {
        DarkMap::from_master(dark, opts.force_16bit)?
    } else {
        DarkMap::Disabled
    };
    let mut written = Vec::new();
    let result = (|| {
        let reference = FitsImage::open(sequence.frame_path(source, 0, "fit")?)?;
        let shape = (reference.width(), reference.height(), reference.channels());
        let layers = if opts.debayer && shape.2 == 1 {
            3
        } else {
            shape.2
        };
        let derived = sequence.regular_with_prefix(prefix, layers)?;
        let output = source.with_file_name(format!("{}.seq", derived.name()));
        if output.exists() {
            return Err(io::Error::new(
                io::ErrorKind::AlreadyExists,
                "the output sequence already exists",
            ));
        }
        for index in 0..sequence.frames().len() {
            let frame = FitsImage::open(sequence.frame_path(source, index, "fit")?)?;
            if (frame.width(), frame.height(), frame.channels()) != shape {
                return Err(invalid(
                    "images in the sequence do not have the same dimensions",
                ));
            }
            let target = source.with_file_name(format!("{}.fit", derived.regular_stem(index)?));
            let mut calibrated = calibration.apply_prepared(&frame, &map, opts)?;
            if opts.debayer && calibrated.channels() == 1 {
                calibrated = crate::rcd::debayer(&calibrated)?;
            }
            calibrated.save(&target, false)?;
            written.push(target);
        }
        derived.save(&output, false)?;
        Ok(output)
    })();
    if result.is_err() {
        for path in written {
            let _ = std::fs::remove_file(path);
        }
    }
    result.map(|path| (path, map))
}

// Siril computes the means on complete Bayer tiles in the centre, chooses
// a diagonal from those means, then divides only those two CFA phases.
fn equalize_cfa_flat(image: &FitsImage, integer: bool) -> io::Result<FitsImage> {
    validate_depth(image)?;
    if image.channels() != 1 {
        return Err(invalid("CFA flat equalization requires a single channel"));
    }
    let (width, height) = (image.width() as usize, image.height() as usize);
    let (x0, y0) = (
        (width / 3).next_multiple_of(2),
        (height / 3).next_multiple_of(2),
    );
    let (x1, y1) = (width.saturating_sub(1 + x0), height.saturating_sub(1 + y0));
    let src = image.plane(0).unwrap();
    let words = integer && image.bitpix() > 0;
    let native = |p| {
        if words {
            word(image, p)
        } else {
            normalized(image, p)
        }
    };
    let mut mean = [0f32; 4];
    let mut count = 0usize;
    for y in (y0..y1).step_by(2) {
        for x in (x0..x1).step_by(2) {
            let i = y * width + x;
            for (sum, at) in mean.iter_mut().zip([i, i + 1, i + width, i + width + 1]) {
                *sum += native(src[at]);
            }
            count += 1;
        }
    }
    if count == 0 {
        return Err(invalid(
            "CFA flat normalization area has no complete Bayer tiles",
        ));
    }
    mean.iter_mut().for_each(|v| *v /= count as f32);
    let [a, b, c, d] = mean;
    let (phases, ratios) = if (1.0 - a / d).abs() < (1.0 - b / c).abs() {
        ([1, width], [b / a, c / d])
    } else {
        ([0, width + 1], [a / b, d / c])
    };
    if ratios.iter().any(|v| !v.is_finite() || *v <= 0.) {
        return Err(invalid("invalid CFA flat normalization coefficients"));
    }
    let mut data = Vec::new();
    data.try_reserve_exact(src.len())
        .map_err(io::Error::other)?;
    data.extend(src.iter().copied().map(|p| f64::from(native(p))));
    for y in (0..height - 1).step_by(2) {
        for x in (0..width - 1).step_by(2) {
            for (phase, ratio) in phases.into_iter().zip(ratios) {
                let value = &mut data[y * width + x + phase];
                let divided = *value as f32 / ratio;
                *value = if words {
                    f64::from(divided).round().clamp(0.0, 65535.0)
                } else {
                    f64::from(divided)
                };
            }
        }
    }
    Ok(image.processed_image(if words { 16 } else { -32 }, data, None))
}

fn flat_mean(image: &FitsImage, integer: bool) -> io::Result<f32> {
    let (width, height) = (image.width() as usize, image.height() as usize);
    let plane = image.plane(0).unwrap();
    // Upstream's rectangle starts at (w/3,h/3) from the top-left, and its
    // extents are (w-1-w/3,h-1-h/3). Internally FITS rows go bottom-to-top.
    let (left, top, right, bottom) = if width > 1 && height > 1 {
        (width / 3, 1, width - 1, height - height / 3)
    } else {
        (0, 0, width, height)
    };
    let (mut count, mut sum) = (0_u64, 0.0_f64);
    for y in top..bottom {
        for &pixel in &plane[y * width + left..y * width + right] {
            let value = if integer && image.bitpix() > 0 {
                word(image, pixel)
            } else {
                normalized(image, pixel)
            };
            if value.is_finite() && value != 0.0 {
                sum += f64::from(value);
                count += 1;
            }
        }
    }
    if count == 0 {
        return Err(invalid("flat normalization area has no usable pixels"));
    }
    let mut level = (sum / count as f64) as f32;
    if integer && image.bitpix() < 0 {
        level *= 65535.0;
    }
    if level <= 0.0 {
        return Err(invalid("flat normalization must be positive"));
    }
    Ok(level)
}

fn validate_depth(image: &FitsImage) -> io::Result<()> {
    if image.unscaled_integer()
        || image.unscaled_float()
            && (image.min_max().1 <= 1.0
                || image
                    .keyword("PROGRAM")
                    .is_some_and(|p| p.to_ascii_lowercase().starts_with("siril")))
    {
        Ok(())
    } else {
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "calibration supports 8/16-bit integer or normalized 32-bit float input",
        ))
    }
}

fn normalized(image: &FitsImage, value: f64) -> f32 {
    if image.bitpix() == -32 {
        return value as f32;
    }
    if value.is_nan() {
        return 0.0;
    }
    let value = value as f32 + if image.signed_short() { 32768.0 } else { 0.0 };
    value
        * if image.bitpix() == 8 {
            1.0 / 255.0
        } else {
            1.0 / 65535.0
        }
}

fn word(image: &FitsImage, value: f64) -> f32 {
    if value.is_nan() {
        0.0
    } else {
        value as f32 + if image.signed_short() { 32768.0 } else { 0.0 }
    }
}

fn word_for(source: &FitsImage, master: &FitsImage, value: f64) -> f32 {
    if master.bitpix() > 0 {
        word(master, value)
    } else {
        value as f32 * if source.bitpix() == 8 { 255.0 } else { 65535.0 }
    }
}

fn round_word(value: f32) -> f32 {
    if value < 0.5 {
        0.0
    } else if value >= 65534.5 {
        65535.0
    } else {
        (value + 0.5).trunc()
    }
}

fn clip(value: f32) -> f32 {
    if value > 1.0 {
        1.0
    } else if value < -1.0 {
        0.0
    } else {
        value
    }
}

fn invalid(message: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn adjacent_hot_pixels_are_repaired_in_storage_order() {
        let mut pixels = [1.0, 30.0, 40.0, 4.0];
        DarkMap::Hot(vec![1, 2]).repair(&mut pixels, 4, 1, false, false);
        assert_eq!(pixels, [1.0, 20.5, 12.25, 4.0]);
    }

    #[test]
    fn cfa_repairs_use_only_the_same_bayer_phase_at_edges() {
        let mut pixels = [100.0, 44.0, 10.0, 96.0, 96.0, 96.0, 20.0, 96.0, 31.0];
        DarkMap::Hot(vec![0]).repair(&mut pixels, 3, 3, true, true);
        assert_eq!(pixels[0], 20.0);
        assert_eq!(pixels[1], 44.0);
    }
}
