// SPDX-License-Identifier: GPL-3.0-or-later
// Based on Siril src/stacking/sum.c, stackminmax.c, median_and_mean.c,
// and stacking.c.
// Copyright (C) 2005-2011 Francois Meyer; Copyright (C) 2012-2021 team free-astro.

use crate::{
    fits::FitsImage,
    frame_filter::Filters,
    normalization::{self, Coefficients, Normalization, Statistics},
    rejection::{self, Rejection, Rejector, Settings},
    sequence::{Kind, Sequence},
    ser::Ser,
};
use std::{
    fs::File,
    io::{self, BufReader, Read, Seek, SeekFrom, Write},
    path::{Path, PathBuf},
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Method {
    Sum,
    Average,
    Median,
    Maximum,
    Minimum,
}

impl Method {
    pub const ALL: [Self; 5] = [
        Self::Sum,
        Self::Average,
        Self::Median,
        Self::Maximum,
        Self::Minimum,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::Sum => "Sum stacking",
            Self::Average => "Average stacking with rejection",
            Self::Median => "Median stacking",
            Self::Maximum => "Pixel maximum stacking",
            Self::Minimum => "Pixel minimum stacking",
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub struct Options {
    pub method: Method,
    pub included_only: bool,
    pub registration_layer: Option<char>,
}

#[derive(Debug, Clone, Copy, Default)]
pub struct Combination {
    pub rejection: Settings,
    pub normalization: Normalization,
    pub weighted: bool,
    pub filters: Filters,
    pub force_16bit: bool,
    pub normalize_output: bool,
}

pub struct StackResult {
    pub image: FitsImage,
    /// Updated descriptor, present only if new normalization statistics were computed.
    pub sequence: Option<Sequence>,
}

#[derive(Debug, Clone, Copy)]
pub struct Progress {
    pub done: usize,
    pub total: usize,
}

pub fn stack_sequence(
    source: &Path,
    sequence: &Sequence,
    options: Options,
    progress: impl FnMut(Progress) -> bool,
) -> io::Result<FitsImage> {
    stack_with_rejection(source, sequence, options, Settings::default(), progress)
}

pub fn stack_with_rejection(
    source: &Path,
    sequence: &Sequence,
    options: Options,
    rejection: Settings,
    progress: impl FnMut(Progress) -> bool,
) -> io::Result<FitsImage> {
    stack_with_combination(
        source,
        sequence,
        options,
        Combination {
            rejection,
            ..Combination::default()
        },
        progress,
    )
}

pub fn stack_with_combination(
    source: &Path,
    sequence: &Sequence,
    options: Options,
    combination: Combination,
    progress: impl FnMut(Progress) -> bool,
) -> io::Result<FitsImage> {
    Ok(stack_detailed(source, sequence, options, combination, progress)?.image)
}

pub fn stack_detailed(
    source: &Path,
    sequence: &Sequence,
    options: Options,
    combination: Combination,
    mut progress: impl FnMut(Progress) -> bool,
) -> io::Result<StackResult> {
    let Combination {
        rejection,
        normalization,
        weighted,
        filters,
        force_16bit,
        normalize_output,
    } = combination;
    rejection.validate()?;
    if normalization != Normalization::None
        && !matches!(options.method, Method::Average | Method::Median)
    {
        return Err(invalid("normalization requires average or median stacking"));
    }
    if weighted && (options.method != Method::Average || normalization == Normalization::None) {
        return Err(invalid(
            "weighted stacking requires average stacking with normalization",
        ));
    }
    if rejection.kind != Rejection::None && options.method != Method::Average {
        return Err(invalid("pixel rejection requires average stacking"));
    }
    let selected = filters.select(
        sequence,
        options
            .registration_layer
            .or_else(|| sequence.first_registration_layer()),
        options.included_only,
    )?;
    if selected.len() < 2 {
        return Err(invalid("select at least two frames for stacking"));
    }
    if rejection.kind == Rejection::Gesdt && selected.len() < 3 {
        return Err(invalid("GESDT requires at least three frames"));
    }
    let shifts = options
        .registration_layer
        .filter(|_| options.method != Method::Median)
        .map(|layer| sequence.integer_shifts(layer))
        .transpose()?;
    let mut ser = match sequence.kind() {
        Kind::Regular | Kind::FitsSequence => None,
        Kind::Ser => Some(Ser::open(ser_path(source))?),
        _ => return Err(unsupported("this sequence container cannot be stacked yet")),
    };
    let mut fitseq = match sequence.kind() {
        Kind::FitsSequence => Some(crate::fitseq::FitSeq::open(
            crate::fitseq::fitseq_path(source, sequence.name())?,
        )?),
        _ => None,
    };
    let reference_index = sequence.registration_reference();
    let reference_index = if selected.contains(&reference_index) {
        reference_index
    } else {
        selected[0]
    };
    let upscale = sequence.upscale_at_stacking();
    let do_upscale = upscale > 1.05;
    let reference = open_frame_upscaled(
        source,
        sequence,
        reference_index,
        &mut ser,
        &mut fitseq,
        upscale,
    )?;
    if force_16bit && depth(&reference)? == Depth::Float {
        return Err(invalid(
            "32-bit inputs cannot be stacked with 16-bit output forced",
        ));
    }
    if options.method == Method::Median
        || rejection.kind != Rejection::None
        || normalization != Normalization::None
        || (normalize_output && options.method == Method::Average)
    {
        let cfa = sequence.kind() == Kind::Ser && reference.keyword("BAYERPAT").is_some();
        // When upscaling, Siril replaces the sequence with a freshly built
        // temporary sequence whose cached statistics are empty (recomputed on
        // the upscaled frames) and are discarded after stacking.
        let cache = (normalization != Normalization::None).then(|| {
            if do_upscale {
                vec![[None; 3]; sequence.frames().len()]
            } else {
                sequence.normalization_cache(cfa)
            }
        });
        let mut statistics = Vec::new();
        let image = stack_blocks(
            reference,
            &selected,
            BlockOptions {
                method: options.method,
                combination,
                shifts: shifts.as_deref(),
                reference_index,
                cache: cache.as_deref(),
            },
            &mut statistics,
            |index| open_frame_upscaled(source, sequence, index, &mut ser, &mut fitseq, upscale),
            progress,
        )?;
        let sequence = if statistics.is_empty() || do_upscale {
            None
        } else {
            let mut updated = sequence.clone();
            updated.update_normalization_statistics(cfa, &statistics);
            Some(updated)
        };
        return Ok(StackResult { image, sequence });
    }
    let mut stack = Accumulator::new(reference, options.method, selected.len())?;
    let total = selected.len();
    for (done, index) in selected.into_iter().enumerate() {
        if !progress(Progress { done, total }) {
            return Err(cancelled());
        }
        let frame = open_frame_upscaled(source, sequence, index, &mut ser, &mut fitseq, upscale)?;
        stack.add(
            &frame,
            shifts.as_ref().map_or((0, 0), |shifts| shifts[index]),
        )?;
    }
    if !progress(Progress { done: total, total }) {
        return Err(cancelled());
    }
    Ok(StackResult {
        image: stack.finish(force_16bit),
        sequence: None,
    })
}

pub(crate) fn ser_path(path: &Path) -> PathBuf {
    if path
        .extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("ser"))
    {
        return path.to_owned();
    }
    let lower = path.with_extension("ser");
    if lower.is_file() {
        lower
    } else {
        path.with_extension("SER")
    }
}

pub(crate) fn open_frame(
    path: &Path,
    sequence: &Sequence,
    index: usize,
    ser: &mut Option<Ser<BufReader<File>>>,
) -> io::Result<FitsImage> {
    match ser {
        Some(ser) => {
            let number = u32::try_from(sequence.frames()[index].number())
                .map_err(|_| invalid("negative SER frame index"))?;
            ser.frame(number)
        }
        None => FitsImage::open(sequence.frame_path(path, index, "fit")?),
    }
}

fn open_frame_upscaled(
    path: &Path,
    sequence: &Sequence,
    index: usize,
    ser: &mut Option<Ser<BufReader<File>>>,
    fitseq: &mut Option<crate::fitseq::FitSeq>,
    upscale: f64,
) -> io::Result<FitsImage> {
    let mut frame = if let Some(fs) = fitseq {
        fs.read_frame(index)?
    } else {
        open_frame(path, sequence, index, ser)?
    };
    if upscale > 1.05 {
        frame = upscale_nearest(&frame, upscale)?;
    }
    Ok(frame)
}

fn upscale_nearest(image: &FitsImage, factor: f64) -> io::Result<FitsImage> {
    let sw = image.width() as usize;
    let sh = image.height() as usize;
    let dw = (sw as f64 * factor).round() as usize;
    let dh = (sh as f64 * factor).round() as usize;
    if dw == 0 || dh == 0 {
        return Err(invalid("invalid upscale dimensions"));
    }
    let channels = image.channels();
    let mut samples = Vec::new();
    samples
        .try_reserve_exact(dw * dh * channels)
        .map_err(io::Error::other)?;
    let scale_x = sw as f64 / dw as f64;
    let scale_y = sh as f64 / dh as f64;
    for layer in 0..channels {
        let plane = image.plane(layer).unwrap();
        for dy in 0..dh {
            let sy = (((dy as f64) * scale_y).floor() as usize).min(sh - 1);
            let src_row = sy * sw;
            for dx in 0..dw {
                let sx = (((dx as f64) * scale_x).floor() as usize).min(sw - 1);
                samples.push(plane[src_row + sx]);
            }
        }
    }
    let bitpix = if image.unscaled_float() {
        -32
    } else if image.bitpix() == 8 {
        8
    } else {
        16
    };
    let mut out = image.processed_layout((dw as u32, dh as u32, channels), bitpix, samples, None);
    for key in ["XPIXSZ", "YPIXSZ", "PIXSIZE1", "PIXSIZE2"] {
        if let Some(v) = image.keyword(key).and_then(|s| s.parse::<f64>().ok()) {
            let scaled = format!("{}", v / factor);
            out.set_card(key, &scaled, &scaled);
        }
    }
    Ok(out)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Depth {
    Byte,
    Short,
    Float,
}

fn depth(image: &FitsImage) -> io::Result<Depth> {
    if image.unscaled_integer() {
        Ok(if image.bitpix() == 8 {
            Depth::Byte
        } else {
            Depth::Short
        })
    } else if image.unscaled_float() {
        Ok(Depth::Float)
    } else {
        Err(unsupported(
            "stacking supports 8/16-bit integer or 32-bit float input",
        ))
    }
}

struct Accumulator {
    reference: FitsImage,
    depth: Depth,
    method: Method,
    total: usize,
    samples: Vec<f64>,
    exposure: f64,
    counts: Vec<u32>,
    dates: DateSpan,
}

impl Accumulator {
    fn new(reference: FitsImage, method: Method, total: usize) -> io::Result<Self> {
        let depth = depth(&reference)?;
        let size = reference.width() as usize * reference.height() as usize * reference.channels();
        let init = match (method, depth) {
            (Method::Minimum, Depth::Float) => 1.0,
            (Method::Minimum, _) => 65535.0,
            _ => 0.0,
        };
        let mut samples = Vec::new();
        samples.try_reserve_exact(size).map_err(io::Error::other)?;
        samples.resize(size, init);
        Ok(Self {
            reference,
            depth,
            method,
            total,
            samples,
            exposure: 0.0,
            dates: DateSpan::default(),
            counts: if method == Method::Average {
                filled(size, 0_u32)?
            } else {
                Vec::new()
            },
        })
    }

    fn add(&mut self, frame: &FitsImage, (shift_x, shift_y): (i32, i32)) -> io::Result<()> {
        let (width, height) = (self.reference.width(), self.reference.height());
        let channels = self.reference.channels();
        validate_frame(&self.reference, frame, self.depth)?;
        let zero = if frame.signed_short() { 32768.0 } else { 0.0 };
        let plane_len = width as usize * height as usize;
        let width = i64::from(width);
        let height = i64::from(height);
        let (shift_x, shift_y) = (i64::from(shift_x), i64::from(shift_y));
        let x_range = shift_x.max(0)..(width + shift_x).min(width);
        let y_range = shift_y.max(0)..(height + shift_y).min(height);
        for layer in 0..channels {
            let plane = frame.plane(layer).unwrap();
            let result = &mut self.samples[layer * plane_len..(layer + 1) * plane_len];
            for y in y_range.clone() {
                let src_row = (y - shift_y) * width;
                for x in x_range.clone() {
                    let source = (src_row + x - shift_x) as usize;
                    // The upstream min/max implementation excludes source index zero.
                    if source == 0 && matches!(self.method, Method::Maximum | Method::Minimum) {
                        continue;
                    }
                    let offset = (y * width + x) as usize;
                    let pixel = &mut result[offset];
                    let value = if self.depth != Depth::Float && plane[source].is_nan() {
                        zero
                    } else {
                        plane[source] + zero
                    };
                    match self.method {
                        Method::Sum => *pixel += value,
                        Method::Average if value != 0.0 => {
                            *pixel += value;
                            self.counts[layer * plane_len + offset] += 1;
                        }
                        Method::Maximum if value > *pixel => *pixel = value,
                        Method::Minimum if value < *pixel => *pixel = value,
                        _ => {}
                    }
                }
            }
        }
        self.exposure += exposure(frame);
        if self.method == Method::Average {
            self.dates.record(frame);
        }
        Ok(())
    }

    fn finish(mut self, force_16bit: bool) -> FitsImage {
        let (bitpix, exposure) = match self.method {
            Method::Sum => {
                let max = self.samples.iter().copied().fold(0.0f64, f64::max);
                let output_float = !force_16bit && (self.depth != Depth::Byte || self.total > 256);
                if output_float {
                    let ratio = 1.0 / max;
                    self.samples
                        .iter_mut()
                        .for_each(|p| *p = f64::from((*p * ratio) as f32));
                    (-32, Some(self.exposure))
                } else {
                    let ratio = if max > 65535.0 { 65535.0 / max } else { 1.0 };
                    self.samples
                        .iter_mut()
                        .for_each(|p| *p = (*p * ratio).round().clamp(0.0, 65535.0));
                    (16, Some(self.exposure))
                }
            }
            Method::Average => {
                self.samples
                    .iter_mut()
                    .zip(self.counts)
                    .for_each(|(value, count)| {
                        *value = if count == 0 {
                            0.0
                        } else {
                            median_mean_output(
                                *value / f64::from(count),
                                self.depth,
                                force_16bit,
                                false,
                            )
                        };
                    });
                (if force_16bit { 16 } else { -32 }, self.dates.exposure())
            }
            Method::Median => unreachable!("median uses the block stack"),
            Method::Maximum | Method::Minimum => match self.depth {
                Depth::Float => (-32, None),
                Depth::Short => (16, None),
                Depth::Byte => {
                    // FITS BYTE output from an unsigned-short buffer uses
                    // the 16-bit scale if an uncovered minimum still holds
                    // the initial value of 65535 anywhere in the image.
                    if self.samples.iter().any(|&p| p > 255.0) {
                        for p in &mut self.samples {
                            *p = (*p / 65535.0 * 255.0).trunc();
                        }
                    }
                    (8, None)
                }
            },
        };
        let mut image = self
            .reference
            .processed_image(bitpix, self.samples, exposure);
        self.dates.write(&mut image);
        image
    }
}

struct BlockOptions<'a> {
    method: Method,
    combination: Combination,
    shifts: Option<&'a [(i32, i32)]>,
    reference_index: usize,
    cache: Option<&'a [[Option<Statistics>; 3]]>,
}

fn stack_blocks(
    reference: FitsImage,
    selected: &[usize],
    options: BlockOptions<'_>,
    statistics: &mut Vec<(usize, usize, normalization::MeasuredStatistics)>,
    mut load: impl FnMut(usize) -> io::Result<FitsImage>,
    mut progress: impl FnMut(Progress) -> bool,
) -> io::Result<FitsImage> {
    let depth = depth(&reference)?;
    let (width, height) = (reference.width() as usize, reference.height() as usize);
    let plane_size = width * height;
    let size = plane_size * reference.channels();
    let total = selected.len();
    let Combination {
        rejection,
        normalization,
        weighted,
        force_16bit,
        normalize_output,
        ..
    } = options.combination;
    let integer = depth != Depth::Float;
    let mut rejector = Rejector::new(rejection, integer, total);
    let mut reference_stats = Vec::new();
    if let Some(cache) = options.cache {
        for layer in 0..reference.channels() {
            reference_stats.push(frame_statistics(
                &reference,
                layer,
                cache[options.reference_index][layer],
                weighted,
                options.reference_index,
                statistics,
            )?);
        }
    }
    let mut weights = [Vec::new(), Vec::new(), Vec::new()];
    // Fixed-size blocks are transposed across frames on read. The temporary
    // cache avoids keeping every full image in memory or decoding it repeatedly.
    let block_size = ((32 * 1024 * 1024) / (total * 4)).clamp(1, 8192);
    let mut scratch = tempfile::tempfile()?;
    let mut bytes = filled(block_size * 4, 0u8)?;
    let mut dates = DateSpan::default();
    for (done, &index) in selected.iter().enumerate() {
        if !progress(Progress { done, total }) {
            return Err(cancelled());
        }
        let frame = load(index)?;
        validate_frame(&reference, &frame, depth)?;
        dates.record(&frame);
        let zero = if frame.signed_short() { 32768.0 } else { 0.0 };
        let (dx, dy) = options.shifts.map_or((0, 0), |s| s[index]);
        for layer in 0..frame.channels() {
            let coefficients = if let Some(cache) = options.cache {
                let stats = if index == options.reference_index {
                    reference_stats[layer]
                } else {
                    frame_statistics(
                        &frame,
                        layer,
                        cache[index][layer],
                        weighted,
                        index,
                        statistics,
                    )?
                };
                let coeff = Coefficients::new(normalization, reference_stats[layer], stats);
                if weighted {
                    weights[layer].push(coeff.weight(stats.noise)?);
                }
                Some(coeff)
            } else {
                None
            };
            let plane = frame.plane(layer).unwrap();
            for start in (0..plane_size).step_by(block_size) {
                let count = (plane_size - start).min(block_size);
                for (i, out) in bytes[..count * 4].chunks_exact_mut(4).enumerate() {
                    let pos = start + i;
                    let x = (pos % width) as i64 - i64::from(dx);
                    let y = (pos / width) as i64 - i64::from(dy);
                    let sample = if x >= 0 && x < width as i64 && y >= 0 && y < height as i64 {
                        let sample = plane[y as usize * width + x as usize];
                        if depth != Depth::Float && sample.is_nan() {
                            zero
                        } else {
                            sample + zero
                        }
                    } else {
                        0.0
                    };
                    let sample =
                        coefficients.map_or(sample as f32, |coef| coef.apply(sample, integer));
                    out.copy_from_slice(&sample.to_le_bytes());
                }
                scratch.write_all(&bytes[..count * 4])?;
            }
        }
    }
    if weighted {
        for layer in weights.iter_mut().take(reference.channels()) {
            let mean = layer.iter().sum::<f64>() / total as f64;
            if !mean.is_finite() || mean <= 0.0 {
                return Err(invalid("invalid average stacking weight"));
            }
            layer.iter_mut().for_each(|w| *w /= mean);
        }
    }
    let mut output = Vec::new();
    output.try_reserve_exact(size).map_err(io::Error::other)?;
    let mut block = filled(block_size * total, 0.0_f32)?;
    for start in (0..size).step_by(block_size) {
        if !progress(Progress {
            done: total - 1,
            total,
        }) {
            return Err(cancelled());
        }
        let pixels = (size - start).min(block_size);
        for frame in 0..total {
            let offset = (frame as u64 * size as u64 + start as u64) * 4;
            scratch.seek(SeekFrom::Start(offset))?;
            scratch.read_exact(&mut bytes[..pixels * 4])?;
            for (pixel, raw) in bytes[..pixels * 4].chunks_exact(4).enumerate() {
                block[pixel * total + frame] = f32::from_le_bytes(raw.try_into().unwrap());
            }
        }
        for (i, values) in block[..pixels * total].chunks_exact_mut(total).enumerate() {
            let value = if options.method == Method::Median {
                rejection::median(values, integer)
            } else {
                let layer_weights = weighted.then(|| weights[(start + i) / plane_size].as_slice());
                rejector.mean(values, layer_weights)
            };
            output.push(median_mean_output(
                value,
                depth,
                force_16bit,
                normalize_output,
            ));
        }
    }
    if !progress(Progress { done: total, total }) {
        return Err(cancelled());
    }
    if !force_16bit && normalize_output {
        stretch_output(&mut output);
    }
    let mut image =
        reference.processed_image(if force_16bit { 16 } else { -32 }, output, dates.exposure());
    dates.write(&mut image);
    Ok(image)
}

fn frame_statistics(
    image: &FitsImage,
    layer: usize,
    cached: Option<Statistics>,
    weighted: bool,
    index: usize,
    updates: &mut Vec<(usize, usize, normalization::MeasuredStatistics)>,
) -> io::Result<Statistics> {
    if let Some(stats) = cached.filter(|stats| !weighted || stats.noise > 0.0) {
        Ok(stats)
    } else {
        let measured = normalization::statistics(image, layer)?;
        updates.push((index, layer, measured));
        Ok(measured.normalization)
    }
}

fn median_mean_output(value: f64, depth: Depth, force_16bit: bool, normalize_output: bool) -> f64 {
    if force_16bit {
        let scale = if normalize_output && depth == Depth::Byte {
            257.0
        } else {
            1.0
        };
        return (value * scale).round().clamp(0.0, 65535.0);
    }
    let value = if depth == Depth::Float {
        value as f32
    } else {
        (value as f32) * (1.0 / 65535.0)
    };
    f64::from(if value < 1.0 { value } else { 1.0 })
}

fn stretch_output(pixels: &mut [f64]) {
    if let Some(&first) = pixels.first() {
        let (min, max) = pixels
            .iter()
            .fold((first as f32, first as f32), |(lo, hi), &p| {
                let p = p as f32;
                (if p < lo { p } else { lo }, if p > hi { p } else { hi })
            });
        for p in pixels {
            *p = f64::from((*p as f32 - min) / (max - min));
        }
    }
}

fn validate_frame(
    reference: &FitsImage,
    frame: &FitsImage,
    expected_depth: Depth,
) -> io::Result<()> {
    if (frame.width(), frame.height(), frame.channels())
        != (reference.width(), reference.height(), reference.channels())
    {
        return Err(invalid(
            "images in the sequence do not have the same dimensions",
        ));
    }
    if depth(frame)? != expected_depth {
        return Err(invalid(
            "images in the sequence do not have the same sample type",
        ));
    }
    Ok(())
}

// src/stacking/median_and_mean.c — only dated frames contribute to exposure
// aggregation; EXPEND is measured from the last frame's start.
#[derive(Default)]
struct DateSpan {
    first: Option<chrono::NaiveDateTime>,
    last: Option<(chrono::NaiveDateTime, f64)>,
    total: f64,
}

impl DateSpan {
    fn record(&mut self, frame: &FitsImage) {
        let date = frame.keyword("DATE-OBS").and_then(|value| {
            chrono::NaiveDateTime::parse_from_str(
                value.trim().trim_end_matches('Z'),
                "%Y-%m-%dT%H:%M:%S%.f",
            )
            .ok()
        });
        if let Some(date) = date {
            let exp = exposure(frame);
            if self.first.is_none_or(|first| date <= first) {
                self.first = Some(date);
            }
            if self.last.is_none_or(|(last, _)| date > last) {
                self.last = Some((date, exp));
            }
            self.total += exp;
        }
    }

    fn exposure(&self) -> Option<f64> {
        self.first.map(|_| self.total)
    }

    fn write(&self, image: &mut FitsImage) {
        let (Some(first), Some((last, exp))) = (self.first, self.last) else {
            return;
        };
        use chrono::Timelike;
        let date = first
            .format(if first.nanosecond() / 1000 == 0 {
                "%Y-%m-%dT%H:%M:%S"
            } else {
                "%Y-%m-%dT%H:%M:%S%.6f"
            })
            .to_string();
        image.set_card("DATE-OBS", &date, &format!("'{date}'"));
        let end = last
            .checked_add_signed(chrono::TimeDelta::microseconds((exp * 1e6) as i64))
            .unwrap_or(last);
        for (k, dt) in [("EXPSTART", first), ("EXPEND", end)] {
            let jd = julian_date(dt);
            let value = format!("{jd:.14E}");
            image.set_card(k, &value, &value);
        }
    }
}

fn julian_date(date: chrono::NaiveDateTime) -> f64 {
    use chrono::{Datelike, Timelike};
    let (year, month, day) = (date.year(), date.month(), date.day());
    let (y, m) = if month <= 2 {
        (year - 1, month + 13)
    } else {
        (year, month + 1)
    };
    let mut jd = 1_720_994.5
        + (365.25 * f64::from(y)).trunc()
        + (30.6001 * f64::from(m)).trunc()
        + f64::from(day);
    jd += f64::from(date.hour()) / 24.0;
    jd += f64::from(date.minute()) / 1440.0;
    jd += f64::from(date.second()) / 86_400.0;
    jd += f64::from(date.nanosecond() / 1_000_000) / 86_400_000.0;
    if (year, month, day) >= (1582, 10, 15) {
        jd += f64::from(2 - year / 100 + year / 400);
    }
    jd
}

fn exposure(frame: &FitsImage) -> f64 {
    frame
        .keyword("EXPTIME")
        .or_else(|| frame.keyword("EXPOSURE"))
        .and_then(|v| v.replace(['D', 'd'], "E").parse::<f64>().ok())
        .filter(|v| v.is_finite())
        .unwrap_or(0.0)
}

fn filled<T: Clone>(n: usize, value: T) -> io::Result<Vec<T>> {
    let mut result = Vec::new();
    result.try_reserve_exact(n).map_err(io::Error::other)?;
    result.resize(n, value);
    Ok(result)
}

fn invalid(message: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}
fn unsupported(message: &str) -> io::Error {
    io::Error::new(io::ErrorKind::Unsupported, message)
}
fn cancelled() -> io::Error {
    io::Error::new(io::ErrorKind::Interrupted, "stacking cancelled")
}
