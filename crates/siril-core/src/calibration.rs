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
    pub dark_optim: bool,
    pub bias_level: Option<f32>,
    pub cfa: bool,
    pub equalize_cfa: bool,
    pub fix_xtrans: bool,
    pub xtrans_af: Option<(usize, usize, usize, usize)>,
    pub xtrans_sample: Option<(usize, usize, usize, usize)>,
    pub debayer: bool,
    pub debayer_config: crate::demosaicing::DebayerConfig,
    pub force_16bit: bool,
    pub output_fitseq: bool,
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
        let dark_k0 = if opts.dark_optim {
            if let Some(dark) = self.masters.dark {
                Some(dark_optimization_k0(source, dark, integer)?)
            } else {
                None
            }
        } else {
            None
        };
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
                if let (Some(k0), Some((master, plane))) = (dark_k0, dark) {
                    if integer {
                        let dark_word = if master.bitpix() > 0 {
                            round_word(word(master, plane[index]) * k0)
                        } else {
                            word_for(source, master, f64::from(plane[index] as f32 * k0)).round()
                        };
                        value = (value - dark_word).clamp(0.0, 65535.0);
                    } else {
                        let dark_val = normalized(master, plane[index]) * k0;
                        value = clip(value - dark_val);
                    }
                }
                if let Some(level) = opts.bias_level {
                    if integer {
                        let pix = if source.bitpix() == 8 {
                            value * INV_UCHAR_MAX_SINGLE
                        } else {
                            value * INV_USHRT_MAX_SINGLE
                        };
                        value = round_word((pix - level) * 65535.0);
                    } else {
                        value -= level;
                    }
                } else if let Some((master, plane)) = bias {
                    if integer {
                        let bias_word = word_for(source, master, plane[index]).round();
                        value = (value - bias_word).clamp(0.0, 65535.0);
                    } else {
                        value = clip(value - normalized(master, plane[index]));
                    }
                }
                if dark_k0.is_none() {
                    if let Some((master, plane)) = dark {
                        if integer {
                            let dark_word = word_for(source, master, plane[index]).round();
                            value = (value - dark_word).clamp(0.0, 65535.0);
                        } else {
                            value = clip(value - normalized(master, plane[index]));
                        }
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
    if !matches!(
        sequence.kind(),
        Kind::Regular | Kind::FitsSequence | Kind::Ser
    ) {
        return Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "only regular FITS, FITS cube, and SER input sequences can be pre-processed",
        ));
    }
    let output_fitseq = opts.output_fitseq || sequence.kind() == Kind::FitsSequence;
    let output_ser = !output_fitseq && sequence.kind() == Kind::Ser;
    let mut opts = opts;
    if output_ser {
        // Upstream: allow_32bit_output = (output_seqtype == SEQ_REGULAR || output_seqtype == SEQ_FITSEQ) && !force_to_16bit
        opts.force_16bit = true;
    }
    let fixed_dark = if opts.fix_xtrans {
        if let Some(dark) = calibration.masters.dark {
            let mut cloned = dark.clone();
            let _ = crate::cfa::fix_xtrans_ac(&mut cloned, opts.xtrans_af, opts.xtrans_sample);
            Some(cloned)
        } else {
            None
        }
    } else {
        None
    };
    let fixed_bias = if opts.fix_xtrans {
        if let Some(bias) = calibration.masters.bias {
            let mut cloned = bias.clone();
            let _ = crate::cfa::fix_xtrans_ac(&mut cloned, opts.xtrans_af, opts.xtrans_sample);
            Some(cloned)
        } else {
            None
        }
    } else {
        None
    };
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
    if let Some(dark) = fixed_dark.as_ref() {
        calibration.masters.dark = Some(dark);
    }
    if let Some(bias) = fixed_bias.as_ref() {
        calibration.masters.bias = Some(bias);
    }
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
        let mut fitseq_in = if sequence.kind() == Kind::FitsSequence {
            Some(crate::fitseq::FitSeq::open(
                crate::fitseq::fitseq_path(source, sequence.name())?,
            )?)
        } else {
            None
        };
        let mut ser_in = if sequence.kind() == Kind::Ser {
            Some(crate::ser::Ser::open(source.with_extension("ser"))?)
        } else {
            None
        };
        let read_input = |index: usize,
                          fitseq_in: &mut Option<crate::fitseq::FitSeq>,
                          ser_in: &mut Option<crate::ser::Ser<std::io::BufReader<std::fs::File>>>|
         -> io::Result<FitsImage> {
            if let Some(fs) = fitseq_in.as_mut() {
                fs.read_frame(index)
            } else if let Some(ser) = ser_in.as_mut() {
                ser.frame(index as u32)
            } else {
                FitsImage::open(sequence.frame_path(source, index, "fit")?)
            }
        };
        let reference = read_input(0, &mut fitseq_in, &mut ser_in)?;
        let shape = (reference.width(), reference.height(), reference.channels());
        let layers = if opts.debayer && shape.2 == 1 {
            3
        } else {
            shape.2
        };
        if output_fitseq {
            let derived_name = format!("{prefix}{}", sequence.name().trim_end_matches('_'));
            let output_seq = source.with_file_name(format!("{derived_name}.seq"));
            let output_fit = source.with_file_name(format!("{derived_name}.fit"));
            let mut writer = crate::fitseq::FitSeqWriter::create(&output_fit)?;
            written.push(output_fit);
            for index in 0..sequence.frames().len() {
                let frame = read_input(index, &mut fitseq_in, &mut ser_in)?;
                if (frame.width(), frame.height(), frame.channels()) != shape {
                    return Err(invalid(
                        "images in the sequence do not have the same dimensions",
                    ));
                }
                let mut calibrated = calibration.apply_prepared(&frame, &map, opts)?;
                if opts.debayer && calibrated.channels() == 1 {
                    calibrated = crate::demosaicing::debayer_with_config(&calibrated, opts.debayer_config)?;
                }
                writer.write_frame(&calibrated)?;
            }
            writer.finish()?;
            let derived = Sequence::for_fitseq(&derived_name, sequence.frames().len(), layers)?;
            derived.save(&output_seq, true)?;
            return Ok(output_seq);
        }
        if output_ser {
            let derived_name = format!("{prefix}{}", sequence.name());
            let output_ser_path = source.with_file_name(format!("{derived_name}.ser"));
            let mut writer = crate::ser::SerWriter::create(&output_ser_path)?;
            written.push(output_ser_path.clone());
            for index in 0..sequence.frames().len() {
                let frame = read_input(index, &mut fitseq_in, &mut ser_in)?;
                if (frame.width(), frame.height(), frame.channels()) != shape {
                    return Err(invalid(
                        "images in the sequence do not have the same dimensions",
                    ));
                }
                let mut calibrated = calibration.apply_prepared(&frame, &map, opts)?;
                if opts.debayer && calibrated.channels() == 1 {
                    calibrated = crate::demosaicing::debayer_with_config(&calibrated, opts.debayer_config)?;
                }
                writer.write_frame(&calibrated)?;
            }
            writer.finish()?;
            return Ok(output_ser_path);
        }
        let derived = sequence.regular_with_prefix(prefix, layers)?;
        let output = source.with_file_name(format!("{}.seq", derived.name()));
        if output.exists() {
            return Err(io::Error::new(
                io::ErrorKind::AlreadyExists,
                "the output sequence already exists",
            ));
        }
        for index in 0..sequence.frames().len() {
            let frame = read_input(index, &mut fitseq_in, &mut ser_in)?;
            if (frame.width(), frame.height(), frame.channels()) != shape {
                return Err(invalid(
                    "images in the sequence do not have the same dimensions",
                ));
            }
            let target = source.with_file_name(format!("{}.fit", derived.regular_stem(index)?));
            let mut calibrated = calibration.apply_prepared(&frame, &map, opts)?;
            if opts.debayer && calibrated.channels() == 1 {
                calibrated = crate::demosaicing::debayer_with_config(&calibrated, opts.debayer_config)?;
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

const INV_UCHAR_MAX_SINGLE: f32 = 0.0039215686;
const INV_USHRT_MAX_SINGLE: f32 = 0.000015259022;

fn evaluate_noise_of_calibrated_image(
    source: &FitsImage,
    dark: &FitsImage,
    k: f32,
    integer: bool,
) -> Option<f32> {
    let rx = source.width() as i64;
    let ry = source.height() as i64;
    let size = 512_i64;
    let ax = (rx - size) / 2;
    let ay = (ry - size) / 2;
    let (x0, y0, w, h) = if ax >= 0 && ay >= 0 && ax + size <= rx && ay + size <= ry {
        // Siril's select_area_* converts top-down area.y into bottom-up FITS row:
        // row_start = ry - area.y - area.h
        (ax as usize, (ry - ay - size) as usize, size as usize, size as usize)
    } else {
        (0, 0, rx as usize, ry as usize)
    };
    let width = source.width() as usize;
    let mut noise = 0.0_f32;
    let norm_val = if !integer || source.bitpix() < 0 {
        1.0_f64
    } else if source.bitpix() == 8 {
        255.0_f64
    } else {
        65535.0_f64
    };
    for chan in 0..source.channels() {
        let s_plane = source.plane(chan).unwrap();
        let d_plane = dark.plane(chan).unwrap();
        let mut ngood = 0_u64;
        let mut sum = 0.0_f64;
        let mut sum2 = 0.0_f64;
        for row in y0..y0 + h {
            let base = row * width + x0;
            for col in 0..w {
                let idx = base + col;
                let v = if integer {
                    let sv = word(source, s_plane[idx]);
                    let dv = if dark.bitpix() > 0 {
                        round_word(word(dark, d_plane[idx]) * k)
                    } else {
                        word_for(source, dark, f64::from(d_plane[idx] as f32 * k)).round()
                    };
                    (sv - dv).clamp(0.0, 65535.0)
                } else {
                    let sv = normalized(source, s_plane[idx]);
                    let dv = normalized(dark, d_plane[idx]) * k;
                    clip(sv - dv)
                };
                if v != 0.0 {
                    ngood += 1;
                    let vd = f64::from(v);
                    sum += vd;
                    sum2 += vd * vd;
                }
            }
        }
        if ngood == 0 {
            return None;
        }
        let sigma = if ngood > 1 {
            let mean = sum / ngood as f64;
            ((sum2 / ngood as f64) - mean * mean).max(0.0).sqrt()
        } else {
            0.0
        };
        noise += (sigma / norm_val) as f32;
    }
    Some(noise)
}

fn dark_optimization_k0(source: &FitsImage, dark: &FitsImage, integer: bool) -> io::Result<f32> {
    let gr = (5.0_f32.sqrt() - 1.0_f32) * 0.5_f32;
    let mut a = 0.0_f32;
    let mut b = 2.0_f32;
    let tol = 0.001_f32;
    let mut c = b - gr * (b - a);
    let mut d = a + gr * (b - a);
    let mut fc = evaluate_noise_of_calibrated_image(source, dark, c, integer)
        .ok_or_else(|| invalid("Dark optimization statistics failed"))?;
    let mut fd = evaluate_noise_of_calibrated_image(source, dark, d, integer)
        .ok_or_else(|| invalid("Dark optimization statistics failed"))?;
    if fc == fd {
        return Ok(1.0_f32);
    }
    loop {
        if fc < 0.0 || fd < 0.0 {
            return Err(invalid("Dark optimization failed"));
        }
        if fc < fd {
            b = d;
            d = c;
            fd = fc;
            c = b - gr * (b - a);
            fc = evaluate_noise_of_calibrated_image(source, dark, c, integer)
                .ok_or_else(|| invalid("Dark optimization statistics failed"))?;
        } else {
            a = c;
            c = d;
            fc = fd;
            d = a + gr * (b - a);
            fd = evaluate_noise_of_calibrated_image(source, dark, d, integer)
                .ok_or_else(|| invalid("Dark optimization statistics failed"))?;
        }
        if (c - d).abs() <= tol {
            break;
        }
    }
    Ok((b + a) * 0.5_f32)
}

pub(crate) fn evaluate_synthetic_bias_level(
    expression: &str,
    frame_offset: Option<f64>,
    orig_byte: bool,
) -> io::Result<f32> {
    let expr = expression.trim();
    let offset_level: i64 = if let Some((lhs, rhs)) = expr.rsplit_once('*') {
        if !(lhs.starts_with('$') || rhs.starts_with('$')) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("The offset value could not be parsed from expression: {expr}"),
            ));
        }
        let mult_str = if lhs.starts_with('$') { rhs } else { lhs };
        let mult: u64 = mult_str
            .trim()
            .parse()
            .ok()
            .filter(|&v| v > 0)
            .ok_or_else(|| {
                io::Error::new(
                    io::ErrorKind::InvalidInput,
                    format!("The offset value could not be parsed from expression: {expr}"),
                )
            })?;
        let key_offset = frame_offset.unwrap_or(0.0);
        let level = (mult as f64 * key_offset) as i64;
        if level == 0 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("The offset value could not be parsed from expression: {expr}"),
            ));
        }
        level
    } else {
        let level: i64 = expr
            .parse()
            .ok()
            .filter(|&v| v != 0)
            .ok_or_else(|| {
                io::Error::new(
                    io::ErrorKind::InvalidInput,
                    format!("The offset value could not be parsed from expression: {expr}"),
                )
            })?;
        level
    };
    let maxlevel: i64 = if orig_byte { 255 } else { 65535 };
    if offset_level > maxlevel || offset_level < -maxlevel {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("The offset value is out of allowable bounds [-{maxlevel},{maxlevel}]"),
        ));
    }
    Ok(offset_level as f32 * INV_USHRT_MAX_SINGLE)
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
            INV_UCHAR_MAX_SINGLE
        } else {
            INV_USHRT_MAX_SINGLE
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
