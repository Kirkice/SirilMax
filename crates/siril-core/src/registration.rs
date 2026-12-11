// SPDX-License-Identifier: GPL-3.0-or-later
// Image pattern alignment ported from Siril src/registration/registration.c.
// Copyright (C) 2005-2011 Francois Meyer; (C) 2012-2021 team free-astro.

use crate::{
    fits::FitsImage,
    quality,
    registration_geometry::Matrix,
    sequence::{Kind, Sequence},
    ser::Ser,
    stacking::{open_frame, ser_path},
    stars,
};
use rustfft::{Fft, FftPlanner, num_complex::Complex32};
use std::{
    io,
    path::{Path, PathBuf},
};

pub use crate::registration_geometry::Transform;

/// Square selection measured from the upper-left corner of the displayed image.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Square {
    pub x: u32,
    pub y: u32,
    pub edge: u32,
}

#[derive(Debug, Clone, Copy)]
pub struct Options {
    pub selection: Square,
    pub layer: usize,
    pub included_only: bool,
}

pub struct Registration {
    pub sequence: Sequence,
    pub best_frame: usize,
    pub layer: char,
    pub rejected: usize,
}

pub fn image_pattern(
    source: &Path,
    sequence: &Sequence,
    options: Options,
    mut progress: impl FnMut(usize, usize) -> bool,
) -> io::Result<Registration> {
    let mut ser = match sequence.kind() {
        Kind::Regular | Kind::FitsSequence => None,
        Kind::Ser => Some(Ser::open(ser_path(source))?),
        _ => {
            return Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "unsupported sequence container for DFT registration",
            ));
        }
    };
    let mut fitseq = match sequence.kind() {
        Kind::FitsSequence => Some(crate::fitseq::FitSeq::open(
            crate::fitseq::fitseq_path(source, sequence.name())?,
        )?),
        _ => None,
    };
    let selection = options.selection;
    if !(2..=4096).contains(&selection.edge) {
        return Err(invalid(
            "the square selection must have an edge of 2 to 4096 pixels",
        ));
    }
    let n = selection.edge as usize;
    let first = sequence.registration_reference();
    let total = sequence
        .frames()
        .iter()
        .enumerate()
        .filter(|(i, frame)| *i == first || !options.included_only || frame.included())
        .count();
    if total < 2 {
        return Err(invalid("select at least two frames for registration"));
    }
    if !progress(0, total) {
        return Err(cancelled());
    }
    let top_down = ser.is_some();
    let image = open_reg_frame(source, sequence, first, &mut ser, &mut fitseq)?;
    let channels = image.channels();
    let tag = if sequence.kind() == Kind::Ser && image.keyword("BAYERPAT").is_some() {
        '*'
    } else {
        char::from_digit(options.layer as u32, 10)
            .ok_or_else(|| invalid("invalid registration channel"))?
    };
    let integer = image.unscaled_integer();
    let dimensions = (image.width(), image.height(), channels);
    let mut field = vec![0.0; n * n];
    read_crop(&image, selection, options.layer, top_down, &mut field)?;
    let first_quality = quality::estimate(&field, n, integer);
    drop(image);
    let mut planner = FftPlanner::new();
    let forward = planner.plan_fft_forward(n);
    let inverse = planner.plan_fft_inverse(n);
    let mut fft_memory = vec![
        Complex32::default();
        n + forward
            .get_inplace_scratch_len()
            .max(inverse.get_inplace_scratch_len())
    ];
    let mut reference = field
        .iter()
        .map(|&v| Complex32::new(v, 0.0))
        .collect::<Vec<_>>();
    transform_2d(&mut reference, n, &*forward, &mut fft_memory);

    let mut spectral = vec![Complex32::default(); n * n];
    let mut rows = vec![(0, 0, 0.0); sequence.frames().len()];
    rows[first].2 = first_quality;
    let (mut q_min, mut q_max, mut best_frame) = (first_quality, first_quality, first);
    let mut done = 1;
    for (i, frame) in sequence.frames().iter().enumerate() {
        if i == first || (options.included_only && !frame.included()) {
            continue;
        }
        if !progress(done, total) {
            return Err(cancelled());
        }
        let image = open_reg_frame(source, sequence, i, &mut ser, &mut fitseq)?;
        if (image.width(), image.height(), image.channels()) != dimensions {
            return Err(invalid(
                "sequence frames must have equal image dimensions and channels",
            ));
        }
        read_crop(&image, selection, options.layer, top_down, &mut field)?;
        let quality = quality::estimate(&field, n, image.unscaled_integer());
        if quality > q_max {
            q_max = quality;
            best_frame = i;
        }
        if quality < q_min {
            q_min = quality;
        }
        for (v, &pixel) in spectral.iter_mut().zip(&field) {
            *v = Complex32::new(pixel, 0.0);
        }
        transform_2d(&mut spectral, n, &*forward, &mut fft_memory);
        for (value, &r) in spectral.iter_mut().zip(&reference) {
            *value = r * value.conj();
        }
        transform_2d(&mut spectral, n, &*inverse, &mut fft_memory);
        let mut peak = 0;
        for index in 1..spectral.len() {
            if spectral[index].re > spectral[peak].re {
                peak = index;
            }
        }
        let wrap = |p: usize| {
            if p > n / 2 {
                p as i32 - n as i32
            } else {
                p as i32
            }
        };
        let shift_y = wrap(peak / n);
        rows[i] = (
            wrap(peak % n),
            if top_down { -shift_y } else { shift_y },
            quality,
        );
        done += 1;
    }
    if !progress(total, total) {
        return Err(cancelled());
    }
    let mut difference = q_max - q_min;
    if difference == 0.0 {
        q_min = 0.0;
        difference = q_max;
    }
    for (_, _, quality) in &mut rows {
        let value = (*quality - q_min) / difference;
        *quality = if !value.is_finite() || value < 0.0 {
            -1.0
        } else {
            value
        };
    }
    let mut registered = sequence.clone();
    registered.replace_dft_layer(tag, channels, &rows)?;
    Ok(Registration {
        sequence: registered,
        best_frame,
        layer: tag,
        rejected: 0,
    })
}

#[derive(Debug, Clone, Copy)]
pub struct StarOptions {
    pub layer: usize,
    pub included_only: bool,
    pub minimum_pairs: usize,
    /// Detection threshold in background-noise standard deviations (default 5).
    pub sigma: f64,
    /// Minimum minor/major FWHM ratio (default 0.5).
    pub roundness: f64,
}

/// Global Star Alignment's translation-only branch. Frames are not resampled;
/// the displacement is recorded in FITS coordinates for later stacking.
pub fn global_star_translation(
    source: &Path,
    sequence: &Sequence,
    options: StarOptions,
    mut progress: impl FnMut(usize, usize) -> bool,
) -> io::Result<Registration> {
    if !(3..=2000).contains(&options.minimum_pairs) {
        return Err(invalid("minimum star pairs must be between 3 and 2000"));
    }
    let mut ser = match sequence.kind() {
        Kind::Regular | Kind::FitsSequence => None,
        Kind::Ser => Some(Ser::open(ser_path(source))?),
        _ => {
            return Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "unsupported sequence container for global star alignment",
            ));
        }
    };
    let mut fitseq = match sequence.kind() {
        Kind::FitsSequence => Some(crate::fitseq::FitSeq::open(
            crate::fitseq::fitseq_path(source, sequence.name())?,
        )?),
        _ => None,
    };
    let reference = sequence.registration_reference();
    let selected: Vec<_> = sequence
        .frames()
        .iter()
        .enumerate()
        .filter(|(i, frame)| *i == reference || !options.included_only || frame.included())
        .map(|(i, _)| i)
        .collect();
    if selected.len() < 2 {
        return Err(invalid("select at least two frames for registration"));
    }
    if !progress(0, selected.len()) {
        return Err(cancelled());
    }

    let image = open_reg_frame(source, sequence, reference, &mut ser, &mut fitseq)?;
    let dimensions = (image.width(), image.height(), image.channels());
    let layer = if image.channels() == 1 {
        0
    } else {
        options.layer
    };
    let tag = if ser.is_some() && image.keyword("BAYERPAT").is_some() {
        '*'
    } else {
        char::from_digit(layer as u32, 10).ok_or_else(|| invalid("invalid registration channel"))?
    };
    let anchors = stars::detect(&image, layer, options.sigma, options.roundness)?;
    let pairs = options.minimum_pairs;
    if anchors.len() < pairs {
        return Err(invalid("not enough stars in the reference image"));
    }
    drop(image);

    let mut rows = vec![[0.0; 6]; sequence.frames().len()];
    rows[reference] = star_record(&anchors, (0.0, 0.0), 0, 0);
    let total = selected.len();
    let mut done = 1;
    let mut rejected = 0;
    let mut registered = sequence.clone();
    registered.set_included(reference, true)?;
    for index in selected {
        if index == reference {
            continue;
        }
        if !progress(done, total) {
            return Err(cancelled());
        }
        let image = open_reg_frame(source, sequence, index, &mut ser, &mut fitseq)?;
        if (image.width(), image.height(), image.channels()) != dimensions {
            return Err(invalid(
                "sequence frames must have equal image dimensions and channels",
            ));
        }
        let candidates = stars::detect(&image, layer, options.sigma, options.roundness)?;
        let result = stars::translation(&anchors, &candidates, pairs);
        if let Some((dx, dy, inliers)) = result {
            rows[index] = star_record(
                &candidates[..candidates.len().min(anchors.len())],
                (dx, dy),
                inliers,
                anchors.len(),
            );
            registered.set_included(index, true)?;
        } else {
            rejected += 1;
            registered.set_included(index, false)?;
        }
        done += 1;
    }
    if !progress(total, total) {
        return Err(cancelled());
    }
    registered.replace_registration_layer(tag, dimensions.2, &rows)?;
    let best_frame = if sequence.reference().is_some() {
        reference
    } else {
        // Match upstream `sequence_find_refimage` called in `end_register_idle`
        // when `seq->reference_image == -1`: pick the included frame with minimum FWHM > 0.
        let mut best = reference;
        let mut best_fwhm = f64::INFINITY;
        for (idx, row) in rows.iter().enumerate() {
            if !registered.frames()[idx].included() {
                continue;
            }
            if row[2] > 0.0 && row[2] < best_fwhm {
                best_fwhm = row[2];
                best = idx;
            }
        }
        best
    };
    registered.set_reference(Some(best_frame))?;
    Ok(Registration {
        sequence: registered,
        best_frame,
        layer: tag,
        rejected,
    })
}

pub struct AlignedSequence {
    pub path: PathBuf,
    pub accepted: usize,
    pub rejected: usize,
}

/// Global Star Alignment's output-sequence branch, for individual FITS frames.
/// New files are created without replacing existing user files.
pub fn global_star_sequence(
    path: &Path,
    sequence: &Sequence,
    options: StarOptions,
    model: Transform,
    prefix: &str,
    progress: impl FnMut(usize, usize) -> bool,
) -> io::Result<AlignedSequence> {
    global_star_resampled_sequence(path, sequence, options, model, prefix, false, progress)
}

pub(crate) fn global_star_resampled_sequence(
    path: &Path,
    sequence: &Sequence,
    options: StarOptions,
    model: Transform,
    prefix: &str,
    drizzle: bool,
    mut progress: impl FnMut(usize, usize) -> bool,
) -> io::Result<AlignedSequence> {
    if !matches!(sequence.kind(), Kind::Regular | Kind::FitsSequence) {
        return Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "registered output requires a regular FITS or FITS cube sequence",
        ));
    }
    if !(model.min_pairs()..=2000).contains(&options.minimum_pairs) {
        return Err(invalid(
            "invalid minimum star pair count for this transformation",
        ));
    }
    let reference = sequence.registration_reference();
    let selected: Vec<_> = sequence
        .frames()
        .iter()
        .enumerate()
        .filter(|(i, f)| *i == reference || !options.included_only || f.included())
        .map(|(i, _)| i)
        .collect();
    if selected.len() < 2 {
        return Err(invalid("select at least two frames for registration"));
    }
    let total = selected.len();
    if !progress(0, total) {
        return Err(cancelled());
    }
    let mut fitseq_in = if sequence.kind() == Kind::FitsSequence {
        Some(crate::fitseq::FitSeq::open(
            crate::fitseq::fitseq_path(path, sequence.name())?,
        )?)
    } else {
        None
    };
    let image = if let Some(fs) = fitseq_in.as_mut() {
        fs.read_frame(reference)?
    } else {
        FitsImage::open(sequence.frame_path(path, reference, "fit")?)?
    };
    let dimensions = (image.width(), image.height(), image.channels());
    let channel = if dimensions.2 == 1 { 0 } else { options.layer };
    let tag = char::from_digit(channel as u32, 10)
        .ok_or_else(|| invalid("invalid registration channel"))?;
    let is_fitseq = sequence.kind() == Kind::FitsSequence;
    let derived_name = format!("{prefix}{}", sequence.name());
    let output = path.with_file_name(format!("{derived_name}.seq"));
    let mut derived = if is_fitseq {
        Sequence::for_fitseq(&derived_name, sequence.frames().len(), dimensions.2)?
    } else {
        sequence.regular_with_prefix(prefix, dimensions.2)?
    };
    if !is_fitseq && output.exists() {
        return Err(io::Error::new(
            io::ErrorKind::AlreadyExists,
            "the registered sequence already exists",
        ));
    }
    let anchors = stars::detect(&image, channel, options.sigma, options.roundness)?;
    let minimum = options.minimum_pairs;
    if anchors.len() < minimum {
        return Err(invalid("not enough stars in the reference image"));
    }
    drop(image);
    let mut written = Vec::new();
    let result = (|| {
        let mut fitseq_writer = if is_fitseq {
            let out_fit = path.with_file_name(format!("{derived_name}.fit"));
            let w = crate::fitseq::FitSeqWriter::create(&out_fit)?;
            written.push(out_fit);
            Some(w)
        } else {
            None
        };
        let mut rows = Vec::new();
        let mut keep = Vec::new();
        for (done, index) in selected.iter().copied().enumerate() {
            if done != 0 && !progress(done, total) {
                return Err(cancelled());
            }
            let frame = if let Some(fs) = fitseq_in.as_mut() {
                fs.read_frame(index)?
            } else {
                FitsImage::open(sequence.frame_path(path, index, "fit")?)?
            };
            if (frame.width(), frame.height(), frame.channels()) != dimensions {
                return Err(invalid(
                    "sequence frames must have equal image dimensions and channels",
                ));
            }
            let (mut aligned, mut row) = if index == reference {
                let aligned = if drizzle {
                    double_nearest(&frame)?
                } else {
                    frame
                };
                (aligned, star_record(&anchors, (0.0, 0.0), 0, 0))
            } else {
                let candidates = stars::detect(&frame, channel, options.sigma, options.roundness)?;
                let Some((matrix, inliers)) =
                    stars::global_transform(&anchors, &candidates, model, minimum, frame.height())
                else {
                    continue;
                };
                let row = star_record(
                    &candidates[..candidates.len().min(anchors.len())],
                    (0.0, 0.0),
                    inliers,
                    anchors.len(),
                );
                (warp_frame(&frame, matrix, drizzle)?, row)
            };
            if drizzle {
                aligned.scale_pixel_size(0.5);
                row[2] *= 2.0;
                row[3] *= 2.0;
            }
            if let Some(writer) = fitseq_writer.as_mut() {
                writer.write_frame(&aligned)?;
            } else {
                let target = path.with_file_name(format!("{}.fit", derived.regular_stem(index)?));
                aligned.save(&target, false)?;
                written.push(target);
            }
            keep.push(index);
            rows.push(row);
        }
        if let Some(writer) = fitseq_writer {
            writer.finish()?;
        }
        if !progress(total, total) {
            return Err(cancelled());
        }
        if keep.len() < 2 {
            return Err(invalid("not enough frames could be registered"));
        }
        if is_fitseq {
            derived = Sequence::for_fitseq(&derived_name, keep.len(), dimensions.2)?;
        } else {
            derived.retain_registered(&keep);
        }
        derived.replace_registration_layer(tag, dimensions.2, &rows)?;
        derived.set_reference(Some(derived.registration_reference()))?;
        derived.save(&output, is_fitseq)?;
        Ok(AlignedSequence {
            path: output,
            accepted: keep.len(),
            rejected: total - keep.len(),
        })
    })();
    if result.is_err() {
        for path in written {
            let _ = std::fs::remove_file(path);
        }
    }
    result
}

fn open_reg_frame(
    path: &Path,
    sequence: &Sequence,
    index: usize,
    ser: &mut Option<Ser<std::io::BufReader<std::fs::File>>>,
    fitseq: &mut Option<crate::fitseq::FitSeq>,
) -> io::Result<FitsImage> {
    if let Some(fs) = fitseq {
        fs.read_frame(index)
    } else {
        open_frame(path, sequence, index, ser)
    }
}

fn scaled_shape(image: &FitsImage, factor: u32) -> io::Result<(u32, u32, usize)> {
    let w = image
        .width()
        .checked_mul(factor)
        .ok_or_else(|| invalid("oversized output width"))?;
    let h = image
        .height()
        .checked_mul(factor)
        .ok_or_else(|| invalid("oversized output height"))?;
    (w as usize)
        .checked_mul(h as usize)
        .and_then(|n| n.checked_mul(image.channels()))
        .filter(|&n| n <= crate::fits::MAX_SAMPLES)
        .ok_or_else(|| invalid("oversized registration output"))?;
    Ok((w, h, image.channels()))
}

fn double_nearest(image: &FitsImage) -> io::Result<FitsImage> {
    let shape = scaled_shape(image, 2)?;
    let w = image.width() as usize;
    let mut output = Vec::new();
    output
        .try_reserve_exact(shape.0 as usize * shape.1 as usize * shape.2)
        .map_err(io::Error::other)?;
    let zero = if image.signed_short() { 32768.0 } else { 0.0 };
    for channel in 0..shape.2 {
        for row in image.plane(channel).unwrap().chunks_exact(w) {
            for _ in 0..2 {
                for &sample in row {
                    output.extend([sample + zero; 2]);
                }
            }
        }
    }
    let mut output = image.processed_layout(shape, image.bitpix(), output, None);
    output.remove_wcs();
    Ok(output)
}

fn warp_frame(image: &FitsImage, matrix: Matrix, drizzle: bool) -> io::Result<FitsImage> {
    if !image.unscaled_integer() && !image.unscaled_float() {
        return Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "warping requires 8/16-bit integer or unscaled 32-bit float images",
        ));
    }
    let inverse = matrix
        .inverse()
        .ok_or_else(|| invalid("singular registration transformation"))?;
    let w = image.width() as usize;
    let h = image.height() as usize;
    let shape = scaled_shape(image, if drizzle { 2 } else { 1 })?;
    let mut output = Vec::new();
    output
        .try_reserve_exact(shape.0 as usize * shape.1 as usize * shape.2)
        .map_err(io::Error::other)?;
    let bitpix = image.bitpix();
    let zero = if image.signed_short() { 32768.0 } else { 0.0 };
    for layer in 0..image.channels() {
        let input = image.plane(layer).unwrap();
        for y in 0..shape.1 {
            for x in 0..shape.0 {
                // Scaling is applied before the upstream transform reverses Y:
                // (2x, 2y + 1) in bottom-up coordinates.
                let point = if drizzle {
                    (f64::from(x) * 0.5, (f64::from(y) - 1.0) * 0.5)
                } else {
                    (f64::from(x), f64::from(y))
                };
                // Warp perspective uses inverse mapping. Quantize interpolation
                // coordinates to the 1/32-pixel interpolation table grid.
                let value = inverse
                    .apply(point)
                    .and_then(|(u, v)| {
                        let (u, v) = (
                            (u * 32.0).round_ties_even() / 32.0,
                            (v * 32.0).round_ties_even() / 32.0,
                        );
                        // The pinned warpPerspective uses a zero-initialized
                        // destination and BORDER_TRANSPARENT. Bilinear sampling
                        // leaves a destination pixel alone without a full neighborhood.
                        if u < 0.0 || v < 0.0 || u >= (w - 1) as f64 || v >= (h - 1) as f64 {
                            return None;
                        }
                        let (left, bottom) = (u as usize, v as usize);
                        let (right, top) = (left + 1, bottom + 1);
                        let (dx, dy) = ((u - left as f64) as f32, (v - bottom as f64) as f32);
                        let at = |x, y| {
                            let p: f64 = input[y * w + x];
                            if p.is_finite() {
                                (p + zero) as f32
                            } else {
                                0.0
                            }
                        };
                        // The source Mat is U16 or F32, with float table
                        // coefficients and a float accumulator in both cases.
                        Some(f64::from(
                            at(left, bottom) * ((1.0 - dy) * (1.0 - dx))
                                + at(right, bottom) * ((1.0 - dy) * dx)
                                + at(left, top) * (dy * (1.0 - dx))
                                + at(right, top) * (dy * dx),
                        ))
                    })
                    .unwrap_or(0.0);
                output.push(match bitpix {
                    8 | 16 => value.round_ties_even(),
                    _ => f64::from(value as f32),
                });
            }
        }
    }
    let mut aligned = image.processed_layout(shape, bitpix, output, None);
    // The source pixel-to-sky mapping is not valid on the transformed grid.
    aligned.remove_wcs();
    Ok(aligned)
}

fn star_record(
    stars: &[stars::Star],
    shift: (f64, f64),
    inliers: usize,
    available: usize,
) -> [f64; 6] {
    let (x, y) = stars.iter().fold((0.0, 0.0), |(x, y), star| {
        (x + star.fwhm_x, y + star.fwhm_y)
    });
    let fwhm = x / stars.len() as f64;
    let penalty = if available == 0 {
        0.0
    } else {
        2.0 * available.saturating_sub(inliers) as f64 / available as f64
    };
    [shift.0, shift.1, fwhm, fwhm * (1.0 + penalty), y / x, 0.0]
}

fn read_crop(
    image: &FitsImage,
    selection: Square,
    layer: usize,
    top_down: bool,
    into: &mut [f32],
) -> io::Result<()> {
    let Square { x, y, edge } = selection;
    if x.checked_add(edge)
        .is_none_or(|right| right > image.width())
        || y.checked_add(edge)
            .is_none_or(|bottom| bottom > image.height())
    {
        return Err(invalid("registration selection extends beyond the image"));
    }
    if !image.unscaled_integer() && !image.unscaled_float() {
        return Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "DFT registration requires 8/16-bit integer or unscaled 32-bit float images",
        ));
    }
    let plane = image
        .plane(layer)
        .ok_or_else(|| invalid("registration channel is absent"))?;
    let width = image.width() as usize;
    let bottom = (image.height() - y - edge) as usize;
    let edge = edge as usize;
    for (row, dst) in into.chunks_exact_mut(edge).enumerate() {
        let row = if top_down { edge - row - 1 } else { row };
        let start = (bottom + row) * width + x as usize;
        for (dst, &pixel) in dst.iter_mut().zip(&plane[start..start + edge]) {
            let pixel = if pixel.is_finite() { pixel } else { 0.0 };
            *dst = (pixel + if image.signed_short() { 32768.0 } else { 0.0 }) as f32;
        }
    }
    Ok(())
}

fn transform_2d(field: &mut [Complex32], n: usize, fft: &dyn Fft<f32>, memory: &mut [Complex32]) {
    let (column, scratch) = memory.split_at_mut(n);
    for row in field.chunks_exact_mut(n) {
        fft.process_with_scratch(row, scratch);
    }
    for x in 0..n {
        for (row, cell) in field.chunks_exact(n).zip(&mut *column) {
            *cell = row[x];
        }
        fft.process_with_scratch(column, scratch);
        for (row, &cell) in field.chunks_exact_mut(n).zip(&*column) {
            row[x] = cell;
        }
    }
}

fn invalid(message: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, message)
}
fn cancelled() -> io::Error {
    io::Error::new(io::ErrorKind::Interrupted, "registration cancelled")
}
