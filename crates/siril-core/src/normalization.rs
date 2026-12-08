// SPDX-License-Identifier: GPL-3.0-or-later
// Normalization and noise estimation follow Siril's normalization.c,
// statistics_float.c, and quantize.c. Copyright (C) 2005-2011 Francois Meyer;
// Copyright (C) 2012-2021 team free-astro. See docs/SIRIL-AUTHORS.txt.
// Histogram interpolation follows src/rt/rt_algo.cc (C) 2017 Ingo Weyrich.

use crate::fits::FitsImage;
use std::io;

#[derive(Debug, Default, Copy, Clone, Eq, PartialEq)]
pub enum Normalization {
    #[default]
    None,
    Additive,
    Multiplicative,
    AdditiveScaling,
    MultiplicativeScaling,
}

impl Normalization {
    pub const ALL: [Self; 5] = [
        Self::None,
        Self::Additive,
        Self::Multiplicative,
        Self::AdditiveScaling,
        Self::MultiplicativeScaling,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::None => "No normalisation",
            Self::Additive => "Additive",
            Self::Multiplicative => "Multiplicative",
            Self::AdditiveScaling => "Additive with scaling",
            Self::MultiplicativeScaling => "Multiplicative with scaling",
        }
    }

    fn scaling(self) -> bool {
        matches!(self, Self::AdditiveScaling | Self::MultiplicativeScaling)
    }
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct Statistics {
    pub location: f64,
    pub scale: f64,
    pub noise: f64,
}

#[derive(Clone, Copy)]
pub(crate) struct MeasuredStatistics {
    pub normalization: Statistics,
    pub total: usize,
    pub good: usize,
    pub mean: f64,
    pub median: f64,
    pub sigma: f64,
    pub mad: f64,
    pub min: f64,
    pub max: f64,
    pub range: f64,
}

#[derive(Clone, Copy)]
pub(crate) struct Coefficients {
    mode: Normalization,
    scale: f64,
    offset: f64,
    multiply: f64,
}

impl Coefficients {
    pub(crate) fn new(mode: Normalization, reference: Statistics, frame: Statistics) -> Self {
        let scale = if mode.scaling() && frame.scale != 0.0 {
            reference.scale / frame.scale
        } else {
            1.0
        };
        let offset = scale * frame.location - reference.location;
        let multiply = if frame.location == 0.0 {
            1.0
        } else {
            reference.location / frame.location
        };
        Self {
            mode,
            scale,
            offset,
            multiply,
        }
    }

    pub(crate) fn apply(self, value: f64, integer: bool) -> f32 {
        let value = match self.mode {
            Normalization::None => return value as f32,
            Normalization::Additive | Normalization::AdditiveScaling => {
                if value == 0.0 {
                    return 0.0;
                }
                value * self.scale - self.offset
            }
            Normalization::Multiplicative | Normalization::MultiplicativeScaling => {
                value * self.scale * self.multiply
            }
        };
        if integer {
            value.round().clamp(0.0, 65535.0) as f32
        } else {
            value as f32
        }
    }

    pub(crate) fn weight(self, noise: f64) -> io::Result<f64> {
        let weight = 1.0 / (self.scale * self.scale * noise * noise);
        if weight.is_finite() && weight > 0.0 {
            Ok(weight)
        } else {
            Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "background noise does not give a finite stacking weight",
            ))
        }
    }
}

pub(crate) fn statistics(image: &FitsImage, layer: usize) -> io::Result<MeasuredStatistics> {
    let source = image.plane(layer).unwrap();
    let range: f64 = match image.bitpix() {
        8 => 255.0,
        16 => 65535.0,
        _ => 1.0,
    };
    let convert = |value: f64| -> f32 {
        if !value.is_finite() {
            return 0.0;
        }
        let zero = if image.signed_short() { 32768.0 } else { 0.0 };
        (value + zero) as f32 * (range.recip() as f32)
    };
    let noise = noise(source, image.width() as usize, convert) * range;
    let mut data = Vec::new();
    data.try_reserve_exact(source.len())
        .map_err(io::Error::other)?;
    data.extend(source.iter().map(|&v| convert(v)).filter(|&v| v != 0.0));
    let mut tmp = Vec::new();
    tmp.try_reserve_exact(data.len())
        .map_err(io::Error::other)?;
    let good = data.len();
    let (sum, square) = data.iter().fold((0.0, 0.0), |(sum, square), &p| {
        let p = f64::from(p);
        (sum + p, square + p * p)
    });
    let mean = sum / good as f64;
    let sigma = (square / good as f64 - mean * mean).max(0.0).sqrt();
    let (min, max) = source
        .iter()
        .map(|&p| f64::from(convert(p)))
        .fold((f64::INFINITY, f64::NEG_INFINITY), |(lo, hi), p| {
            (lo.min(p), hi.max(p))
        });
    let (location, scale, median, mad) = ikss(&mut data, &mut tmp)?;
    Ok(MeasuredStatistics {
        normalization: Statistics {
            location: location * range,
            scale: scale * range,
            noise,
        },
        total: source.len(),
        good,
        mean: mean * range,
        median: f64::from(median) * range,
        sigma: sigma * range,
        mad: f64::from(mad) * range,
        min: min * range,
        max: max * range,
        range,
    })
}

fn ikss(data: &mut Vec<f32>, work: &mut Vec<f32>) -> io::Result<(f64, f64, f32, f32)> {
    fn center(data: &[f32], work: &mut Vec<f32>, histogram: &mut Vec<u32>) -> (f32, f32) {
        let median = histogram_median(data, histogram);
        work.clear();
        work.extend(data.iter().map(|&v| (v - median).abs()));
        (median, histogram_median(work, histogram))
    }
    if data.is_empty() {
        return Err(invalid("normalization has no non-zero pixels"));
    }
    let mut histogram = Vec::new();
    let (median, initial_mad) = center(data, work, &mut histogram);
    let bound = 6.0 * f64::from(initial_mad);
    let (low, high) = (
        (f64::from(median) - bound) as f32,
        (f64::from(median) + bound) as f32,
    );
    data.retain(|&v| v >= low && v <= high);
    if data.is_empty() {
        return Err(invalid("normalization retained no pixels"));
    }
    let (location, mad) = center(data, work, &mut histogram);
    if mad == 0.0 {
        return Err(invalid("MAD is null. Statistics cannot be computed."));
    }
    let factor = 1.0 / (9.0 * mad);
    let (mut up, mut down) = (0.0, 0.0);
    for &pixel in data.iter() {
        let delta = pixel - location;
        let y = delta * factor;
        let y2 = if y.abs() < 1.0 { y * y } else { 1.0 };
        let weight = 1.0 - y2;
        let t = delta * (weight * weight);
        up += f64::from(t * t);
        down += f64::from(weight * (1.0 - 5.0 * y2));
    }
    let scale = (data.len() as f64 * up / (down * down)).sqrt() * 0.991;
    if !scale.is_finite() {
        return Err(invalid("normalization scale is not finite"));
    }
    Ok((f64::from(location), scale, median, initial_mad))
}

pub(crate) fn histogram_median(data: &[f32], histogram: &mut Vec<u32>) -> f32 {
    if data.is_empty() {
        return f32::NAN;
    }
    let (min, max) = data
        .iter()
        .fold((data[0], data[0]), |(lo, hi), &p| (lo.min(p), hi.max(p)));
    if min == max {
        return min;
    }
    let bins = data.len().min(65536);
    let scale = (bins - 1) as f32 / (max - min);
    if !scale.is_finite() || scale == 0.0 {
        return f32::NAN;
    }
    histogram.clear();
    histogram.resize(bins, 0);
    for &value in data {
        histogram[((scale * (value - min)) as usize).min(bins - 1)] += 1;
    }
    let threshold = data.len() as f32 * 0.5;
    let mut count = 0_u32;
    for (index, &in_bin) in histogram.iter().enumerate() {
        let previous = count;
        count += in_bin;
        if (count as f32) >= threshold {
            let lower = count as f32 - threshold;
            let upper = threshold - previous as f32;
            let bin = (upper * (index + 1) as f32 + lower * index as f32) / (lower + upper);
            return (bin / scale + min).clamp(min, max);
        }
    }
    max
}

pub(crate) fn noise(source: &[f64], width: usize, convert: impl Fn(f64) -> f32) -> f64 {
    if width < 3 {
        return 0.0;
    }
    let mut rows = Vec::with_capacity(source.len() / width);
    let mut differences = Vec::with_capacity(width - 1);
    let moments = |samples: &[f32]| -> (f64, f64) {
        if samples.len() <= 1 {
            return (samples.first().copied().map_or(0.0, f64::from), 0.0);
        }
        let (sum, square) = samples.iter().fold((0.0, 0.0), |(sum, square), &v| {
            let v = f64::from(v);
            (sum + v, square + v * v)
        });
        let count = samples.len() as f64;
        let mean = sum / count;
        (mean, (square / count - mean * mean).max(0.0).sqrt())
    };
    for row in source.chunks_exact(width) {
        differences.clear();
        let mut prior = None;
        for x in row.iter().copied().map(&convert).filter(|&x| x != 0.0) {
            if let Some(p) = prior {
                differences.push(p - x);
            }
            prior = Some(x);
        }
        if differences.len() < 2 {
            continue;
        }
        let (mut mean, mut sigma) = moments(&differences);
        if sigma > 0.0 {
            for _ in 0..3 {
                let count = differences.len();
                differences.retain(|&v| f64::from((v - mean as f32).abs()) < 5.0 * sigma);
                if count == differences.len() {
                    break;
                }
                (mean, sigma) = moments(&differences);
            }
        }
        rows.push(sigma);
    }
    rows.sort_unstable_by(f64::total_cmp);
    if rows.is_empty() {
        0.0
    } else {
        0.70710678 * (rows[(rows.len() - 1) / 2] + rows[rows.len() / 2]) * 0.5
    }
}

fn invalid(msg: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, msg)
}
