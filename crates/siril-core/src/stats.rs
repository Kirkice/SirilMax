// SPDX-License-Identifier: GPL-3.0-or-later
// Port of Siril 0.99.11 statistics code: algos/statistics.c,
// algos/statistics_float.c, algos/quantize.c, algos/sorting.c,
// algos/quality.c (FindCentre) and gui/histogram.c (computeHisto).
// Copyright (C) 2005-2011 Francois Meyer; Copyright (C) 2012-2021 team free-astro.

//! Image statistics (mean/median/sigma/avgDev/MAD/background noise),
//! background and entropy estimation, histograms and centre of gravity.

use crate::fits::FitsImage;
use std::io;

pub const USHRT_MAX_DOUBLE: f64 = 65535.0;
pub const UCHAR_MAX_DOUBLE: f64 = 255.0;

pub(crate) const NULL_STATS: f64 = -999999.0;

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum StatisticsMode {
    Basic,
    Main,
}

/// A rectangle in the same convention as `com.selection`: x/y of the top-left
/// corner in display orientation, then width and height.
pub type Selection = [u32; 4];

#[derive(Clone, Copy, Debug, Default)]
pub struct Stats {
    pub total: usize,
    pub ngoodpix: usize,
    pub min: f64,
    pub max: f64,
    pub mean: f64,
    pub sigma: f64,
    pub bgnoise: f64,
    pub median: f64,
    pub avg_dev: f64,
    pub mad: f64,
    pub sqrt_bwmv: f64,
    /// `imstats::normValue`, 1 for float images, 255 or 65535 otherwise.
    pub norm_value: f64,
    pub float_image: bool,
}

impl Stats {
    /// Value rescaled to the stored image range, as printed by the `stat`
    /// command for float images.
    pub fn display(&self, value: f64) -> f64 {
        if self.float_image {
            value * USHRT_MAX_DOUBLE
        } else {
            value
        }
    }

    /// Whether the native cache-only statistics request can succeed.
    /// Counters are not checked against the image until a cache miss loads it.
    pub(crate) fn complete_for_mode(&self, mode: StatisticsMode) -> bool {
        self.ngoodpix != 0
            && self.ngoodpix != usize::MAX
            && self.min != NULL_STATS
            && self.max != NULL_STATS
            && self.mean != NULL_STATS
            && self.sigma != NULL_STATS
            && self.bgnoise != NULL_STATS
            && self.median != NULL_STATS
            && (mode == StatisticsMode::Basic
                || (self.avg_dev != NULL_STATS
                    && self.mad != NULL_STATS
                    && self.sqrt_bwmv != NULL_STATS))
    }
}

// The `float_image` flag is not part of the C struct but is required by
// callers that log statistics of float images in the 16-bit range.
impl Stats {
    pub fn is_float(&self) -> bool {
        self.float_image
    }
}

#[inline]
fn invalid(message: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, message.into())
}

/// `round_to_int` from core/utils.c
pub fn round_to_int(x: f64) -> i32 {
    if x < 0.0 {
        (x - 0.5) as i32
    } else {
        (x + 0.5) as i32
    }
}

/// `round_to_WORD` from core/utils.c
pub fn round_to_word(x: f64) -> u16 {
    if x <= 0.0 {
        0
    } else if x > USHRT_MAX_DOUBLE {
        u16::MAX
    } else {
        (x + 0.5) as u16
    }
}

/// `roundf_to_WORD` from core/utils.c
pub fn roundf_to_word(f: f32) -> u16 {
    if f < 0.5 {
        0
    } else if f >= u16::MAX as f32 - 0.5 {
        u16::MAX
    } else {
        (f + 0.5) as u16
    }
}

/// `float_to_ushort_range` from core/utils.c
pub fn float_to_ushort_range(f: f32) -> u16 {
    roundf_to_word(f * u16::MAX as f32)
}

fn select_area(values: &[f64], width: usize, height: usize, selection: Selection) -> Vec<f64> {
    let [x, y, w, h] = selection;
    let mut out = Vec::with_capacity(w as usize * h as usize);
    let first_row = height - (y as usize + h as usize);
    for row in first_row..first_row + h as usize {
        let start = row * width + x as usize;
        out.extend_from_slice(&values[start..start + w as usize]);
    }
    out
}

fn layer_values(
    image: &FitsImage,
    layer: usize,
    selection: Option<Selection>,
) -> io::Result<Vec<f64>> {
    let plane = image
        .plane(layer)
        .ok_or_else(|| invalid(format!("layer {layer} does not exist")))?;
    Ok(match selection.filter(|[_, _, w, h]| *w > 0 && *h > 0) {
        Some(selection) => select_area(
            plane,
            image.width() as usize,
            image.height() as usize,
            selection,
        ),
        None => plane.to_vec(),
    })
}

/// Value of `get_normalized_value()` for the image type.
pub fn norm_value(image: &FitsImage) -> f64 {
    if image.bitpix() > 0 {
        if image.bitpix() == 8 {
            UCHAR_MAX_DOUBLE
        } else {
            USHRT_MAX_DOUBLE
        }
    } else {
        1.0
    }
}

/// Computes `STATS_BASIC | STATS_AVGDEV | STATS_MAD` for one layer.
pub fn statistics(image: &FitsImage, layer: usize, selection: Option<Selection>) -> io::Result<Stats> {
    let values = layer_values(image, layer, selection)?;
    let width = match selection.filter(|[_, _, w, h]| *w > 0 && *h > 0) {
        Some([_, _, w, _]) => w as usize,
        None => image.width() as usize,
    };
    if values.is_empty() {
        return Err(invalid("Error: statistics computation failed."));
    }
    if image.bitpix() > 0 {
        stats_ushort(&values, width, norm_value(image))
    } else {
        stats_float(&values, width)
    }
}

/// Whole-frame sequence statistics, matching the native cache-only request
/// followed by an image retry. A miss invalidates the entire cached record.
pub(crate) fn sequence_statistics(
    image: &FitsImage,
    layer: usize,
    mode: StatisticsMode,
    cached: Option<Stats>,
) -> io::Result<Stats> {
    if let Some(mut stats) = cached.filter(|stats| stats.complete_for_mode(mode)) {
        stats.float_image = image.bitpix() < 0;
        if stats.norm_value == NULL_STATS {
            stats.norm_value = norm_value(image);
        }
        return Ok(stats);
    }

    let values = image
        .plane(layer)
        .ok_or_else(|| invalid(format!("layer {layer} does not exist")))?;
    if values.is_empty() {
        return Err(invalid("Error: statistics computation failed."));
    }
    // statistics(seq, ..., NULL, ...) resets every field on a cache miss;
    // in particular, rounded BASIC medians cannot seed the MAIN retry.
    let mut stats = Stats {
        total: values.len(),
        ngoodpix: 0,
        min: NULL_STATS,
        max: NULL_STATS,
        mean: NULL_STATS,
        sigma: NULL_STATS,
        bgnoise: NULL_STATS,
        median: NULL_STATS,
        avg_dev: NULL_STATS,
        mad: NULL_STATS,
        sqrt_bwmv: NULL_STATS,
        norm_value: norm_value(image),
        float_image: image.bitpix() < 0,
    };
    let main = mode == StatisticsMode::Main;
    let width = image.width() as usize;
    if stats.float_image {
        let mut data: Vec<f32> = values.iter().map(|&v| v as f32).collect();
        let (mut min, mut max) = (data[0], data[0]);
        for &v in &data {
            if v < min {
                min = v;
            }
            if v > max {
                max = v;
            }
        }
        stats.min = f64::from(min) * stats.norm_value;
        stats.max = f64::from(max) * stats.norm_value;
        let (ngoodpix, mean, sigma) = sequence_mean_sigma(&data);
        stats.ngoodpix = ngoodpix;
        stats.mean = mean * stats.norm_value;
        stats.sigma = sigma * stats.norm_value;
        stats.bgnoise = noise1_float(&data, width) * stats.norm_value;
        if stats.ngoodpix == 0 {
            return Err(invalid("Error: statistics computation failed."));
        }
        // Reuse the converted plane instead of allocating a filtered copy.
        data.retain(|&v| v != 0.0);
        let (median, _) = find_min_max_percentile(&mut data, 0.5, 0.5);
        stats.median = f64::from(median) * stats.norm_value;
        if main {
            let median = stats.median / stats.norm_value;
            let mut sum = 0.0;
            for &v in &data {
                sum += (f64::from(v) - median).abs();
            }
            stats.avg_dev = sum / stats.ngoodpix as f64 * stats.norm_value;
            let median = median as f32;
            let mut deviations: Vec<f32> =
                data.iter().map(|&v| (v - median).abs()).collect();
            let (mad, _) = find_min_max_percentile(&mut deviations, 0.5, 0.5);
            stats.mad = f64::from(mad) * stats.norm_value;
            stats.sqrt_bwmv = sqrt_bwmv_float(
                &data,
                (stats.mad / stats.norm_value) as f32,
                median,
            ) * stats.norm_value;
        }
    } else {
        let mut data: Vec<u16> = values
            .iter()
            .map(|&v| {
                if v.is_nan() {
                    0
                } else {
                    v.clamp(0.0, USHRT_MAX_DOUBLE) as u16
                }
            })
            .collect();
        let (mut min, mut max) = (data[0], data[0]);
        for &v in &data {
            if v < min {
                min = v;
            }
            if v > max {
                max = v;
            }
        }
        stats.min = f64::from(min);
        stats.max = f64::from(max);
        let (ngoodpix, mean, sigma) = sequence_mean_sigma(&data);
        stats.ngoodpix = ngoodpix;
        stats.mean = mean;
        stats.sigma = sigma;
        stats.bgnoise = noise1_ushort(&data, width);
        if stats.ngoodpix == 0 {
            return Err(invalid("Error: statistics computation failed."));
        }
        data.retain(|&v| v != 0);
        stats.median = histogram_median(&data);
        if main {
            let mut sum = 0.0;
            for &v in &data {
                sum += (f64::from(v) - stats.median).abs();
            }
            stats.avg_dev = sum / stats.ngoodpix as f64;
            let center = round_to_int(stats.median);
            let deviations: Vec<u16> = data
                .iter()
                .map(|&v| (i32::from(v) - center).unsigned_abs() as u16)
                .collect();
            stats.mad = histogram_median(&deviations);
            stats.sqrt_bwmv = sqrt_bwmv_ushort(&data, stats.mad, stats.median);
        }
    }
    Ok(stats)
}

// The seqstat path keeps the native variance expression, without changing the
// historical public statistics() result when cancellation makes it negative.
fn sequence_mean_sigma<T: Copy + Into<f64>>(data: &[T]) -> (usize, f64, f64) {
    let mut ngoodpix = 0;
    let mut sum = 0.0;
    let mut sum2 = 0.0;
    for &value in data {
        let value = value.into();
        if value != 0.0 {
            ngoodpix += 1;
            sum += value;
            sum2 += value * value;
        }
    }
    if ngoodpix > 1 {
        let mean = sum / ngoodpix as f64;
        (ngoodpix, mean, (sum2 / ngoodpix as f64 - mean * mean).sqrt())
    } else {
        (ngoodpix, sum, 0.0)
    }
}

/// `siril_stats_ushort_bwmv`: all per-pixel arithmetic is double precision.
fn sqrt_bwmv_ushort(data: &[u16], mad: f64, median: f64) -> f64 {
    if !(mad > 0.0) {
        return 0.0;
    }
    let mut up = 0.0;
    let mut down = 0.0;
    for &value in data {
        let delta = f64::from(value) - median;
        let yi = delta / (9.0 * mad);
        let yi2 = yi * yi;
        let ai = if yi.abs() < 1.0 { 1.0 } else { 0.0 };
        let one_minus = 1.0 - yi2;
        let squared = one_minus * one_minus;
        up += ai * (delta * delta) * (squared * squared);
        down += ai * one_minus * (1.0 - 5.0 * yi2);
    }
    (data.len() as f64 * (up / (down * down))).sqrt()
}

/// `siril_stats_float_bwmv`: round each term to float before accumulating in
/// double; evaluating the same algebra in double changes exported seqstat data.
fn sqrt_bwmv_float(data: &[f32], mad: f32, median: f32) -> f64 {
    if !(mad > 0.0) {
        return 0.0;
    }
    let factor = 1.0f32 / (9.0f32 * mad);
    let mut up = 0.0;
    let mut down = 0.0;
    for &value in data {
        let delta = value - median;
        let yi = delta * factor;
        let yi2 = if yi.abs() < 1.0 { yi * yi } else { 1.0 };
        let one_minus = 1.0 - yi2;
        let term = delta * (one_minus * one_minus);
        up += f64::from(term * term);
        down += f64::from(one_minus * (1.0 - 5.0 * yi2));
    }
    (data.len() as f64 * (up / (down * down))).sqrt()
}

fn stats_ushort(values: &[f64], row_width: usize, norm: f64) -> io::Result<Stats> {
    let data: Vec<u16> = values
        .iter()
        .map(|&v| {
            if v.is_nan() {
                0
            } else {
                v.clamp(0.0, USHRT_MAX_DOUBLE) as u16
            }
        })
        .collect();
    let total = data.len();
    let (mut min, mut max) = (data[0], data[0]);
    for &v in &data {
        if v < min {
            min = v;
        }
        if v > max {
            max = v;
        }
    }
    let (ngoodpix, mean, sigma) = mean_sigma_ushort(&data);
    if ngoodpix == 0 {
        return Err(invalid("Error: statistics computation failed."));
    }
    let bgnoise = noise1_ushort(&data, row_width);
    let filtered: Vec<u16> = if ngoodpix != total {
        data.iter().copied().filter(|&v| v > 0).collect()
    } else {
        data.clone()
    };
    let median = histogram_median(&filtered);
    let mut sum = 0.0f64;
    for &v in &filtered {
        sum += (f64::from(v) - median).abs();
    }
    let avg_dev = sum / ngoodpix as f64;
    let center = round_to_int(median);
    let deviations: Vec<u16> = filtered
        .iter()
        .map(|&v| (i32::from(v) - center).unsigned_abs().min(u32::from(u16::MAX)) as u16)
        .collect();
    let mad = histogram_median(&deviations);
    Ok(Stats {
        total,
        ngoodpix,
        min: f64::from(min),
        max: f64::from(max),
        mean,
        sigma,
        bgnoise,
        median,
        avg_dev,
        mad,
        sqrt_bwmv: NULL_STATS,
        norm_value: norm,
        float_image: false,
    })
}

fn stats_float(values: &[f64], row_width: usize) -> io::Result<Stats> {
    let data: Vec<f32> = values.iter().map(|&v| v as f32).collect();
    let total = data.len();
    let (mut min, mut max) = (data[0], data[0]);
    for &v in &data {
        if v < min {
            min = v;
        }
        if v > max {
            max = v;
        }
    }
    let (ngoodpix, mean, sigma) = mean_sigma_float(&data);
    if ngoodpix == 0 {
        return Err(invalid("Error: statistics computation failed."));
    }
    let bgnoise = noise1_float(&data, row_width);
    let filtered: Vec<f32> = if ngoodpix != total {
        data.iter().copied().filter(|&v| v != 0.0).collect()
    } else {
        data.clone()
    };
    let median = histogram_median_float(&filtered);
    let mut sum = 0.0f64;
    let median_f32 = median as f32;
    for &v in &filtered {
        sum += (f64::from(v) - f64::from(median_f32)).abs();
    }
    let avg_dev = sum / ngoodpix as f64;
    let deviations: Vec<f32> = filtered.iter().map(|&v| (v - median_f32).abs()).collect();
    let mad = histogram_median_float(&deviations);
    Ok(Stats {
        total,
        ngoodpix,
        min: f64::from(min),
        max: f64::from(max),
        mean,
        sigma,
        bgnoise,
        median,
        avg_dev,
        mad,
        sqrt_bwmv: NULL_STATS,
        norm_value: 1.0,
        float_image: true,
    })
}

fn mean_sigma_ushort(data: &[u16]) -> (usize, f64, f64) {
    let mut ngood = 0usize;
    let mut sum = 0.0f64;
    let mut sum2 = 0.0f64;
    for &value in data {
        if value == 0 {
            continue;
        }
        ngood += 1;
        let x = f64::from(value);
        sum += x;
        sum2 += x * x;
    }
    if ngood > 1 {
        let mean = sum / ngood as f64;
        (ngood, mean, (sum2 / ngood as f64 - mean * mean).max(0.0).sqrt())
    } else if ngood == 1 {
        (1, sum, 0.0)
    } else {
        (0, 0.0, 0.0)
    }
}

fn mean_sigma_float(data: &[f32]) -> (usize, f64, f64) {
    let mut ngood = 0usize;
    let mut sum = 0.0f64;
    let mut sum2 = 0.0f64;
    for &value in data {
        if value == 0.0 {
            continue;
        }
        ngood += 1;
        let x = f64::from(value);
        sum += x;
        sum2 += x * x;
    }
    if ngood > 1 {
        let mean = sum / ngood as f64;
        (ngood, mean, (sum2 / ngood as f64 - mean * mean).max(0.0).sqrt())
    } else if ngood == 1 {
        (1, sum, 0.0)
    } else {
        (0, 0.0, 0.0)
    }
}

fn mean_sigma_int(data: &[i32]) -> (f64, f64) {
    let n = data.len();
    if n == 0 {
        return (0.0, 0.0);
    }
    let mut sum = 0.0f64;
    let mut sum2 = 0.0f64;
    for &value in data {
        let x = f64::from(value);
        sum += x;
        sum2 += x * x;
    }
    if n > 1 {
        let mean = sum / n as f64;
        (mean, (sum2 / n as f64 - mean * mean).max(0.0).sqrt())
    } else {
        (sum, 0.0)
    }
}

const SIGMA_CLIP: f64 = 5.0;
const NITER: usize = 3;

/// `FnNoise1_ushort` from algos/quantize.c
fn noise1_ushort(data: &[u16], nx: usize) -> f64 {
    if nx < 3 || data.is_empty() {
        return 0.0;
    }
    let ny = data.len() / nx;
    let mut diffs = Vec::with_capacity(ny);
    for row in 0..ny {
        let rowpix = &data[row * nx..row * nx + nx];
        let mut ii = 0;
        while ii < nx && rowpix[ii] == 0 {
            ii += 1;
        }
        if ii == nx {
            continue;
        }
        let mut v1 = rowpix[ii];
        let mut differences: Vec<i32> = Vec::with_capacity(nx);
        ii += 1;
        while ii < nx {
            while ii < nx && rowpix[ii] == 0 {
                ii += 1;
            }
            if ii == nx {
                break;
            }
            differences.push(i32::from(v1) - i32::from(rowpix[ii]));
            v1 = rowpix[ii];
            ii += 1;
        }
        let mut nvals = differences.len();
        if nvals < 2 {
            continue;
        }
        let (mut mean, mut stdev) = mean_sigma_int(&differences);
        if stdev > 0.0 {
            for _ in 0..NITER {
                let mut kk = 0;
                for i in 0..nvals {
                    if (f64::from(differences[i]) - mean).abs() < SIGMA_CLIP * stdev {
                        if kk < i {
                            differences[kk] = differences[i];
                        }
                        kk += 1;
                    }
                }
                if kk == nvals {
                    break;
                }
                nvals = kk;
                let (m, s) = mean_sigma_int(&differences[..nvals]);
                mean = m;
                stdev = s;
            }
        }
        diffs.push(stdev);
    }
    let xnoise = match diffs.len() {
        0 => 0.0,
        1 => diffs[0],
        _ => quickmedian_double(&mut diffs),
    };
    0.70710678 * xnoise
}

/// `FnNoise1_float` from algos/quantize.c
fn noise1_float(data: &[f32], nx: usize) -> f64 {
    if nx < 3 || data.is_empty() {
        return 0.0;
    }
    let ny = data.len() / nx;
    let mut diffs = Vec::with_capacity(ny);
    for row in 0..ny {
        let rowpix = &data[row * nx..row * nx + nx];
        let mut ii = 0;
        while ii < nx && rowpix[ii] == 0.0 {
            ii += 1;
        }
        if ii == nx {
            continue;
        }
        let mut v1 = rowpix[ii];
        let mut differences: Vec<f32> = Vec::with_capacity(nx);
        ii += 1;
        while ii < nx {
            while ii < nx && rowpix[ii] == 0.0 {
                ii += 1;
            }
            if ii == nx {
                break;
            }
            differences.push(v1 - rowpix[ii]);
            v1 = rowpix[ii];
            ii += 1;
        }
        let mut nvals = differences.len();
        if nvals < 2 {
            continue;
        }
        let (mut mean, mut stdev) = {
            let mut sum = 0.0f64;
            let mut sum2 = 0.0f64;
            for &v in &differences {
                let x = f64::from(v);
                sum += x;
                sum2 += x * x;
            }
            let mean = sum / nvals as f64;
            (mean, (sum2 / nvals as f64 - mean * mean).max(0.0).sqrt())
        };
        if stdev > 0.0 {
            for _ in 0..NITER {
                let mut kk = 0;
                for i in 0..nvals {
                    if (f64::from(differences[i] - mean as f32)).abs() < SIGMA_CLIP * stdev {
                        if kk < i {
                            differences[kk] = differences[i];
                        }
                        kk += 1;
                    }
                }
                if kk == nvals {
                    break;
                }
                nvals = kk;
                let mut sum = 0.0f64;
                let mut sum2 = 0.0f64;
                for &v in &differences[..nvals] {
                    let x = f64::from(v);
                    sum += x;
                    sum2 += x * x;
                }
                mean = sum / nvals as f64;
                stdev = (sum2 / nvals as f64 - mean * mean).max(0.0).sqrt();
            }
        }
        diffs.push(stdev);
    }
    let xnoise = match diffs.len() {
        0 => 0.0,
        1 => diffs[0],
        _ => {
            diffs.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
            let n = diffs.len();
            (diffs[(n - 1) / 2] + diffs[n / 2]) / 2.0
        }
    };
    0.70710678 * xnoise
}

macro_rules! sortnet {
    ($name:ident, $ty:ty) => {
        fn $name(a: &mut [$ty]) -> f64 {
            let n = a.len();
            let k = n / 2;
            macro_rules! sw {
                ($i:expr, $j:expr) => {
                    if a[$i] > a[$j] {
                        a.swap($i, $j);
                    }
                };
            }
            match n {
                1 => return a[0] as f64,
                2 => sw!(0, 1),
                3 => {
                    sw!(0, 1);
                    sw!(1, 2);
                    sw!(0, 1);
                }
                4 => {
                    sw!(0, 1);
                    sw!(2, 3);
                    sw!(0, 2);
                    sw!(1, 3);
                    sw!(1, 2);
                }
                5 => {
                    sw!(0, 1);
                    sw!(2, 3);
                    sw!(1, 3);
                    sw!(2, 4);
                    sw!(0, 2);
                    sw!(1, 4);
                    sw!(1, 2);
                    sw!(3, 4);
                    sw!(2, 3);
                }
                6 => {
                    sw!(0, 1);
                    sw!(2, 3);
                    sw!(4, 5);
                    sw!(0, 2);
                    sw!(3, 5);
                    sw!(1, 4);
                    sw!(0, 1);
                    sw!(2, 3);
                    sw!(4, 5);
                    sw!(1, 2);
                    sw!(3, 4);
                    sw!(2, 3);
                }
                7 => {
                    sw!(1, 2);
                    sw!(3, 4);
                    sw!(5, 6);
                    sw!(0, 2);
                    sw!(4, 6);
                    sw!(3, 5);
                    sw!(2, 6);
                    sw!(1, 5);
                    sw!(0, 4);
                    sw!(2, 5);
                    sw!(0, 3);
                    sw!(2, 4);
                    sw!(1, 3);
                    sw!(0, 1);
                    sw!(2, 3);
                    sw!(4, 5);
                }
                8 => {
                    sw!(0, 1);
                    sw!(2, 3);
                    sw!(4, 5);
                    sw!(6, 7);
                    sw!(0, 2);
                    sw!(1, 3);
                    sw!(4, 6);
                    sw!(5, 7);
                    sw!(1, 2);
                    sw!(5, 6);
                    sw!(0, 4);
                    sw!(1, 5);
                    sw!(2, 6);
                    sw!(3, 7);
                    sw!(2, 4);
                    sw!(3, 5);
                    sw!(1, 2);
                    sw!(3, 4);
                    sw!(5, 6);
                }
                9 => {
                    sw!(1, 8);
                    sw!(2, 7);
                    sw!(3, 6);
                    sw!(4, 5);
                    sw!(1, 4);
                    sw!(5, 8);
                    sw!(0, 2);
                    sw!(6, 7);
                    sw!(2, 6);
                    sw!(7, 8);
                    sw!(0, 3);
                    sw!(4, 5);
                    sw!(0, 1);
                    sw!(3, 5);
                    sw!(6, 7);
                    sw!(2, 4);
                    sw!(1, 3);
                    sw!(5, 7);
                    sw!(4, 6);
                    sw!(1, 2);
                    sw!(3, 4);
                    sw!(5, 6);
                    sw!(7, 8);
                    sw!(2, 3);
                    sw!(4, 5);
                }
                _ => return 0.0,
            }
            if n % 2 == 0 {
                (a[k - 1] as f64 + a[k] as f64) / 2.0
            } else {
                a[k] as f64
            }
        }
    };
}

sortnet!(sortnet_median, u16);
sortnet!(sortnet_median_double, f64);

/// `histogram_median` from algos/sorting.c
pub fn histogram_median(a: &[u16]) -> f64 {
    let n = a.len();
    if n == 0 {
        return 0.0;
    }
    if n < 10 {
        let mut copy = a.to_vec();
        return sortnet_median(&mut copy);
    }
    let mut h = vec![0u32; usize::from(u16::MAX) + 1];
    for &v in a {
        h[usize::from(v)] += 1;
    }
    let mut i = 0usize;
    let mut j = 0usize;
    let k = (n / 2) as u32;
    let mut sum = 0u32;
    if n % 2 == 0 {
        while sum <= k - 1 {
            sum += h[j];
            j += 1;
        }
        i = j;
    }
    while sum <= k {
        sum += h[i];
        i += 1;
    }
    if n % 2 == 0 {
        (i + j - 2) as f64 / 2.0
    } else {
        (i - 1) as f64
    }
}

/// `quickmedian_double` from algos/sorting.c (sorts in place)
pub fn quickmedian_double(a: &mut [f64]) -> f64 {
    let n = a.len();
    if n == 0 {
        return 0.0;
    }
    if n < 9 {
        return sortnet_median_double(a);
    }
    let k = n / 2;
    let (mut left, mut right) = (0usize, n - 1);
    while left < right {
        let mut pindex = (left + right) / 2;
        let pivot = a[pindex];
        a[pindex] = a[right];
        a[right] = pivot;
        pindex = left;
        for i in left..right {
            if a[i] < pivot {
                a.swap(pindex, i);
                pindex += 1;
            }
        }
        a[right] = a[pindex];
        a[pindex] = pivot;
        if pindex < k {
            left = pindex + 1;
        } else {
            right = pindex;
        }
    }
    if n % 2 == 0 {
        (a[k - 1] + a[k]) / 2.0
    } else {
        a[k]
    }
}

/// `findMinMaxPercentile` from rt/rt_algo.cc, used for the float median.
pub fn find_min_max_percentile(
    data: &mut [f32],
    min_prct: f32,
    max_prct: f32,
) -> (f32, f32) {
    let size = data.len();
    if size == 0 {
        return (0.0, 0.0);
    }
    let mut min_val = data[0];
    let mut max_val = data[0];
    for &v in data.iter().skip(1) {
        min_val = min_val.min(v);
        max_val = max_val.max(v);
    }
    if (max_val - min_val).abs() == 0.0 {
        return (min_val, min_val);
    }
    let histo_size = size.min(65536);
    let scale = (histo_size - 1) as f32 / (max_val - min_val);
    let mut histo = vec![0u32; histo_size];
    for &v in data.iter() {
        let index = (scale * (v - min_val)) as u16;
        histo[usize::from(index)] += 1;
    }
    let mut k = 0usize;
    let mut count = 0u32;
    let thresh_min = min_prct * size as f32;
    while (count as f32) < thresh_min {
        count += histo[k];
        k += 1;
    }
    let mut min_out = if k > 0 {
        let count_before = count - histo[k - 1];
        let c0 = count as f32 - thresh_min;
        let c1 = thresh_min - count_before as f32;
        (c1 * k as f32 + c0 * (k - 1) as f32) / (c0 + c1)
    } else {
        k as f32
    };
    min_out /= scale;
    min_out += min_val;
    min_out = min_out.clamp(min_val, max_val);

    let thresh_max = max_prct * size as f32;
    while (count as f32) < thresh_max {
        count += histo[k];
        k += 1;
    }
    let mut max_out = if k > 0 {
        let count_before = count - histo[k - 1];
        let c0 = count as f32 - thresh_max;
        let c1 = thresh_max - count_before as f32;
        (c1 * k as f32 + c0 * (k - 1) as f32) / (c0 + c1)
    } else {
        k as f32
    };
    max_out /= scale;
    max_out += min_val;
    max_out = max_out.clamp(min_val, max_val);
    (min_out, max_out)
}

/// `histogram_median_float` from algos/sorting.c
pub fn histogram_median_float(a: &[f32]) -> f64 {
    if a.is_empty() {
        return 0.0;
    }
    let mut copy = a.to_vec();
    let (median, _) = find_min_max_percentile(&mut copy, 0.5, 0.5);
    f64::from(median)
}

/// `background()` from core/siril.c: median of the requested layer.
pub fn background(
    image: &FitsImage,
    layer: usize,
    selection: Option<Selection>,
) -> io::Result<f64> {
    Ok(statistics(image, layer, selection)?.median)
}

/// `get_histo_size` from gui/histogram.c
pub fn histogram_size(image: &FitsImage) -> usize {
    if image.bitpix() == 8 {
        usize::from(u8::MAX)
    } else {
        usize::from(u16::MAX)
    }
}

/// `computeHisto` from gui/histogram.c: returns the bin counts.
pub fn histogram(image: &FitsImage, layer: usize) -> io::Result<(usize, Vec<u64>)> {
    let size = histogram_size(image);
    let mut bins = vec![0u64; size + 1];
    let plane = image
        .plane(layer)
        .ok_or_else(|| invalid(format!("layer {layer} does not exist")))?;
    if image.bitpix() > 0 {
        for &value in plane {
            let value = value.clamp(0.0, 65535.0) as usize;
            if value <= size {
                bins[value] += 1;
            }
        }
    } else {
        // uniform ranges [0, 1 + 1/size) over size + 1 bins
        let scale = size as f64;
        for &value in plane {
            let index = (value * scale) as usize;
            if value >= 0.0 && index <= size {
                bins[index] += 1;
            }
        }
    }
    Ok((size, bins))
}

/// `entropy()` from core/siril.c without an optional stats threshold.
pub fn entropy(image: &FitsImage, layer: usize, selection: Option<Selection>) -> io::Result<f64> {
    let (size, mut bins) = if selection.filter(|[_, _, w, h]| *w > 0 && *h > 0).is_some() {
        let values = layer_values(image, layer, selection)?;
        let size = histogram_size(image);
        let mut bins = vec![0u64; size + 1];
        if image.bitpix() > 0 {
            for &value in &values {
                let value = value.clamp(0.0, 65535.0) as usize;
                if value <= size {
                    bins[value] += 1;
                }
            }
        } else {
            let scale = size as f64;
            for &value in &values {
                let index = (value * scale) as usize;
                if value >= 0.0 && index <= size {
                    bins[index] += 1;
                }
            }
        }
        (size, bins)
    } else {
        histogram(image, layer)?
    };
    if bins.len() > size + 1 {
        bins.truncate(size + 1);
    }
    let n = image.width() as f64 * image.height() as f64;
    let mut e = 0.0f64;
    for &count in &bins {
        let p = count as f64;
        if p > 0.0 && p < size as f64 {
            e += (p / n) * (n / p).ln();
        }
    }
    Ok(e)
}

#[derive(Debug, PartialEq)]
pub enum CentreError {
    NoImage,
    NotEnoughPixels(usize),
}

/// `FindCentre()` from algos/quality.c
pub fn find_centre(image: &FitsImage) -> Result<(f32, f32), CentreError> {
    const MIN_PIXELS: usize = 50;
    let width = image.width() as usize;
    let height = image.height() as usize;
    if width < 3 || height < 3 {
        return Err(CentreError::NoImage);
    }
    let x1 = 2usize;
    let x2 = width - 3;
    let y1 = 0usize;
    let y2 = height - 1;
    let threshold = if image.bitpix() > 0 {
        if norm_value(image) == UCHAR_MAX_DOUBLE {
            40.0
        } else {
            10240.0
        }
    } else {
        f64::from(0.156863f32)
    };
    let values = layer_values(image, 0, None).map_err(|_| CentreError::NoImage)?;
    let mut x_total = 0.0f32;
    let mut y_total = 0.0f32;
    let mut count = 0usize;
    for y in y1..=y2 {
        for x in x1..=x2 {
            let at = |x: usize, y: usize| values[y * width + x];
            let center = at(x, y);
            let ok = center >= threshold
                && center.min(at(x - 1, y)) >= threshold
                && center.min(at(x + 1, y)) >= threshold
                && y >= 1
                && y + 1 < height
                && center.min(at(x, y - 1)) >= threshold
                && center.min(at(x, y + 1)) >= threshold;
            if ok {
                x_total += x as f32;
                y_total += y as f32;
                count += 1;
            }
        }
    }
    if count == 0 {
        return Err(CentreError::NoImage);
    }
    if count < MIN_PIXELS {
        return Err(CentreError::NotEnoughPixels(count));
    }
    let x_avg = x_total / count as f32 + 0.5;
    let mut y_avg = y_total / count as f32 + 0.5;
    y_avg = height as f32 - y_avg;
    Ok((x_avg, y_avg))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn image(bitpix: i32, values: &[f64]) -> FitsImage {
        FitsImage::with_samples(bitpix, values.len() as u32, 1, 1, values.to_vec())
    }

    #[test]
    fn sequence_basic_leaves_main_estimators_unrequested() {
        let image = image(16, &[8.0, 9.0, 10.0, 11.0, 12.0]);
        let basic = sequence_statistics(&image, 0, StatisticsMode::Basic, None).unwrap();
        assert_eq!(basic.avg_dev, NULL_STATS);
        assert_eq!(basic.mad, NULL_STATS);
        assert_eq!(basic.sqrt_bwmv, NULL_STATS);
        let ordinary = statistics(&image, 0, None).unwrap();
        assert_eq!(ordinary.avg_dev, 1.2);
        assert_eq!(ordinary.mad, 1.0);
        assert_eq!(ordinary.sqrt_bwmv, NULL_STATS);
        let main = sequence_statistics(&image, 0, StatisticsMode::Main, Some(basic)).unwrap();
        let reused = sequence_statistics(&image, 0, StatisticsMode::Basic, Some(main)).unwrap();
        assert_eq!(reused.avg_dev, main.avg_dev);
        assert_eq!(reused.mad, main.mad);
        assert_eq!(reused.sqrt_bwmv, main.sqrt_bwmv);
    }

    #[test]
    fn sequence_constant_has_zero_biweight_but_all_null_fails() {
        for bitpix in [16, -32] {
            let constant = image(bitpix, &[7.0; 5]);
            let stats =
                sequence_statistics(&constant, 0, StatisticsMode::Main, None).unwrap();
            assert_eq!(stats.sigma, 0.0);
            assert_eq!(stats.mad, 0.0);
            assert_eq!(stats.sqrt_bwmv, 0.0);
            let null = image(bitpix, &[0.0; 5]);
            assert!(sequence_statistics(&null, 0, StatisticsMode::Main, None).is_err());
        }
    }

    #[test]
    fn biweight_rejects_outlier_but_keeps_original_sample_count() {
        let data = [8, 9, 10, 11, 12, 65535];
        let a = 80.0f64 / 81.0;
        let b = 77.0f64 / 81.0;
        let up = 2.0 * a.powi(4) + 8.0 * b.powi(4);
        let down = 1.0 + 2.0 * a * (76.0 / 81.0) + 2.0 * b * (61.0 / 81.0);
        let expected = (6.0 * up / (down * down)).sqrt();
        assert!((sqrt_bwmv_ushort(&data, 1.0, 10.0) - expected).abs() < 1e-14);
        assert_eq!(sqrt_bwmv_ushort(&data, 0.0, 10.0), 0.0);
        assert_eq!(sqrt_bwmv_float(&[1.0, 1000.0], 0.0, 1.0), 0.0);
    }

    #[test]
    fn biweight_float_terms_are_not_double_precision_word_terms() {
        let word = sqrt_bwmv_ushort(&[1, 2, 3], 1.0, 2.0);
        let float = sqrt_bwmv_float(&[1.0, 2.0, 3.0], 1.0, 2.0);
        let expected_word = (6.0 * 80.0f64.powi(4) / 18721.0f64.powi(2)).sqrt();
        assert!((word - expected_word).abs() < 1e-15);
        assert!((float - expected_word).abs() < 1e-6);
        assert!((float - word).abs() > 1e-10);
    }

    #[test]
    fn sequence_main_discards_rounded_partial_cache() {
        let image = image(-32, &[0.12345671, 0.12345676, 0.12345681]);
        let mut cached = sequence_statistics(&image, 0, StatisticsMode::Basic, None).unwrap();
        cached.median = 0.123457;
        cached.mean = 0.123457;
        assert!(cached.complete_for_mode(StatisticsMode::Basic));
        assert!(!cached.complete_for_mode(StatisticsMode::Main));
        let stats =
            sequence_statistics(&image, 0, StatisticsMode::Main, Some(cached)).unwrap();
        let fresh = sequence_statistics(&image, 0, StatisticsMode::Main, None).unwrap();
        assert_eq!(stats.median, fresh.median);
        assert_eq!(stats.mean, fresh.mean);
        assert_eq!(stats.avg_dev, fresh.avg_dev);
        assert_eq!(stats.mad, fresh.mad);
        assert_eq!(stats.sqrt_bwmv, fresh.sqrt_bwmv);
        assert!(stats.mad < 1e-7);
    }

    #[test]
    fn sequence_zeros_are_null_except_in_minmax() {
        let words = image(16, &[0.0, 8.0, 10.0, 12.0, 0.0, 14.0]);
        let stats = sequence_statistics(&words, 0, StatisticsMode::Main, None).unwrap();
        assert_eq!(stats.total, 6);
        assert_eq!(stats.ngoodpix, 4);
        assert_eq!(stats.min, 0.0);
        assert_eq!(stats.max, 14.0);
        assert_eq!(stats.mean, 11.0);
        assert_eq!(stats.median, 11.0);
        assert_eq!(stats.avg_dev, 2.0);
        assert_eq!(stats.mad, 2.0);
        assert_eq!(
            stats.sqrt_bwmv,
            sqrt_bwmv_ushort(&[8, 10, 12, 14], 2.0, 11.0)
        );

        let floats = image(-32, &[-0.25, 0.0, 0.5, 1.0, 0.0, 0.75]);
        let non_null = image(-32, &[-0.25, 0.5, 1.0, 0.75]);
        let stats = sequence_statistics(&floats, 0, StatisticsMode::Main, None).unwrap();
        let expected = sequence_statistics(&non_null, 0, StatisticsMode::Main, None).unwrap();
        assert_eq!(stats.ngoodpix, 4);
        assert_eq!(stats.min, -0.25);
        assert_eq!(stats.mean, expected.mean);
        assert_eq!(stats.median, expected.median);
        assert_eq!(stats.mad, expected.mad);
        assert_eq!(stats.sqrt_bwmv, expected.sqrt_bwmv);
    }

    #[test]
    fn sequence_complete_cache_does_not_scan_pixels() {
        let original = image(8, &[10.0, 11.0, 12.0]);
        let mut cached =
            sequence_statistics(&original, 0, StatisticsMode::Main, None).unwrap();
        cached.mean = 11.0001;
        cached.total = 100;
        cached.ngoodpix = 100;
        let changed = image(8, &[0.0, 0.0, 0.0, 0.0]);
        for mode in [StatisticsMode::Basic, StatisticsMode::Main] {
            let stats = sequence_statistics(&changed, 0, mode, Some(cached)).unwrap();
            assert_eq!(stats.mean, 11.0001);
            assert_eq!(stats.total, 100);
            assert_eq!(stats.ngoodpix, 100);
            assert_eq!(stats.norm_value, UCHAR_MAX_DOUBLE);
        }
    }

    #[test]
    fn sequence_cache_miss_discards_legacy_and_inconsistent_counters() {
        let image = image(16, &[0.0, 10.0, 11.0, 12.0]);
        let mut cached = sequence_statistics(&image, 0, StatisticsMode::Basic, None).unwrap();
        cached.total = usize::MAX;
        cached.norm_value = NULL_STATS;
        for ngoodpix in [usize::MAX, 2, 5] {
            cached.ngoodpix = ngoodpix;
            let stats =
                sequence_statistics(&image, 0, StatisticsMode::Main, Some(cached)).unwrap();
            assert_eq!(stats.total, 4);
            assert_eq!(stats.ngoodpix, 3);
            assert_eq!(stats.norm_value, USHRT_MAX_DOUBLE);
            assert_eq!(stats.median, 11.0);
        }
    }

    #[test]
    fn sequence_cache_miss_discards_normalization_and_unrequested_extras() {
        let image = image(-32, &[0.125, 0.25, 0.5]);
        let fresh = sequence_statistics(&image, 0, StatisticsMode::Main, None).unwrap();
        let mut cached = Stats {
            total: usize::MAX,
            ngoodpix: usize::MAX,
            min: NULL_STATS,
            max: NULL_STATS,
            mean: NULL_STATS,
            sigma: NULL_STATS,
            bgnoise: NULL_STATS,
            median: fresh.median * UCHAR_MAX_DOUBLE,
            avg_dev: NULL_STATS,
            mad: NULL_STATS,
            sqrt_bwmv: NULL_STATS,
            norm_value: UCHAR_MAX_DOUBLE,
            float_image: true,
        };
        let stats =
            sequence_statistics(&image, 0, StatisticsMode::Main, Some(cached)).unwrap();
        assert_eq!(stats.norm_value, 1.0);
        assert_eq!(stats.mean, fresh.mean);
        assert_eq!(stats.median, fresh.median);
        assert_eq!(stats.mad, fresh.mad);
        assert_eq!(stats.sqrt_bwmv, fresh.sqrt_bwmv);
        cached.avg_dev = 12.3456;
        cached.mad = 23.4567;
        cached.sqrt_bwmv = 34.5678;
        let basic =
            sequence_statistics(&image, 0, StatisticsMode::Basic, Some(cached)).unwrap();
        assert_eq!(basic.norm_value, 1.0);
        assert_eq!(basic.avg_dev, NULL_STATS);
        assert_eq!(basic.mad, NULL_STATS);
        assert_eq!(basic.sqrt_bwmv, NULL_STATS);
    }
}
