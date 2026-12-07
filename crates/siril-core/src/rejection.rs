// SPDX-License-Identifier: GPL-3.0-or-later
// Ported from Siril src/stacking/{median_and_mean,rejection_float,siril_fit_linear}.c
// and src/algos/sorting.c. Copyright (C) 2005-2011 Francois Meyer;
// Copyright (C) 2012-2021 team free-astro.

use crate::normalization::histogram_median;
use statrs::distribution::{ContinuousCDF, StudentsT};
use std::io;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Rejection {
    #[default]
    None,
    Percentile,
    Sigma,
    Mad,
    MedianSigma,
    Winsorized,
    LinearFit,
    Gesdt,
}

impl Rejection {
    pub const ALL: [Self; 8] = [
        Self::None,
        Self::Percentile,
        Self::Sigma,
        Self::Mad,
        Self::MedianSigma,
        Self::Winsorized,
        Self::LinearFit,
        Self::Gesdt,
    ];
    pub fn label(self) -> &'static str {
        match self {
            Self::None => "No rejection",
            Self::Percentile => "Percentile Clipping",
            Self::Sigma => "Sigma Clipping",
            Self::Mad => "MAD Clipping",
            Self::MedianSigma => "Median Sigma Clipping",
            Self::Winsorized => "Winsorized Sigma Clipping",
            Self::LinearFit => "Linear Fit Clipping",
            Self::Gesdt => "Generalized Extreme Studentized Deviate Test",
        }
    }
    pub fn thresholds(self) -> (f32, f32) {
        match self {
            Self::Percentile => (0.2, 0.1),
            Self::LinearFit => (5.0, 5.0),
            Self::Gesdt => (0.3, 0.05),
            _ => (4.0, 3.0),
        }
    }
}

#[derive(Clone, Copy, Debug, Default)]
pub struct Settings {
    pub kind: Rejection,
    pub low: f32,
    pub high: f32,
}

impl Settings {
    pub fn validate(self) -> io::Result<()> {
        if [self.low, self.high].iter().any(|&v| {
            !v.is_finite()
                || v < 0.0
                || (matches!(self.kind, Rejection::Percentile | Rejection::Gesdt) && v > 1.0)
        }) {
            Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "invalid rejection thresholds",
            ))
        } else {
            Ok(())
        }
    }
}

pub(crate) struct Rejector {
    settings: Settings,
    integer: bool,
    scratch: Vec<f32>,
    linear: (f32, f32),
    critical: Vec<f32>,
    outliers: Vec<(bool, usize)>,
    rejected: Vec<bool>,
    original: Vec<f32>,
    histogram: Vec<u32>,
}

impl Rejector {
    pub(crate) fn new(settings: Settings, integer: bool, total: usize) -> Self {
        let mid = (total - 1) as f32 * 0.5;
        let mut dx2 = 0.0;
        if settings.kind == Rejection::LinearFit {
            for i in 0..total {
                let dx = i as f32 - mid;
                dx2 += (dx * dx - dx2) * (1.0 / (i + 1) as f32);
            }
        }
        Self {
            settings,
            integer,
            scratch: Vec::with_capacity(total),
            linear: (mid, dx2.recip()),
            critical: if settings.kind == Rejection::Gesdt {
                let count = ((total as f32 * settings.low) as usize).min(total.saturating_sub(2));
                (0..count)
                    .map(|i| {
                        let size = (total - i) as f32;
                        let dist = StudentsT::new(0.0, 1.0, f64::from(size - 2.0)).unwrap();
                        let p = f64::from(1.0 - settings.high / (2.0 * size));
                        let t = dist.inverse_cdf(p) as f32;
                        (size - 1.0) * t / (size.sqrt() * (size - 2.0 + t * t).sqrt())
                    })
                    .collect()
            } else {
                Vec::new()
            },
            outliers: Vec::new(),
            rejected: Vec::new(),
            original: Vec::new(),
            histogram: Vec::new(),
        }
    }

    pub(crate) fn mean(&mut self, data: &mut [f32], weights: Option<&[f64]>) -> f64 {
        if weights.is_some() {
            self.original.clear();
            self.original.extend_from_slice(data);
        }
        let mut n = 0;
        for i in 0..data.len() {
            if (self.integer && data[i] > 0.0) || (!self.integer && data[i] != 0.0) {
                data[n] = data[i];
                n += 1;
            }
        }
        if n > 2 {
            n = self.reject(data, n);
        }
        if n == 0 {
            return median(data, self.integer);
        }
        if let Some(weights) = weights {
            let (min, max) = data[..n]
                .iter()
                .copied()
                .fold((f32::INFINITY, f32::NEG_INFINITY), |(lo, hi), value| {
                    (lo.min(value), hi.max(value))
                });
            let (sum, norm) = self.original.iter().zip(weights).fold(
                (0.0, 0.0),
                |(sum, norm), (&pixel, &weight)| {
                    if pixel >= min
                        && pixel <= max
                        && (if self.integer {
                            pixel > 0.0
                        } else {
                            pixel != 0.0
                        })
                    {
                        (sum + f64::from(pixel) * weight, norm + weight)
                    } else {
                        (sum, norm)
                    }
                },
            );
            return sum / norm;
        }
        data[..n].iter().map(|&p| f64::from(p)).sum::<f64>() / n as f64
    }

    fn reject(&mut self, data: &mut [f32], mut n: usize) -> usize {
        let Settings { kind, low, high } = self.settings;
        if kind == Rejection::None {
            return n;
        }
        if kind == Rejection::Gesdt {
            return self.gesdt(data, n);
        }
        let integer = self.integer;
        let mut mid = 0.0_f32;
        if matches!(
            kind,
            Rejection::Percentile | Rejection::Sigma | Rejection::Mad
        ) || integer && matches!(kind, Rejection::MedianSigma | Rejection::Winsorized)
        {
            mid = median(&mut data[..n], integer) as f32;
            if mid == 0.0 {
                return 0;
            }
        }
        if kind == Rejection::Percentile {
            return compact(data, n, |_, sample| {
                if integer {
                    (mid - sample) / mid > low || (sample - mid) / mid > high
                } else {
                    mid - sample > mid * low || sample - mid > mid * high
                }
            });
        }
        let clipped = |sample: f32, mid: f32, sigma: f32| {
            mid - sample > low * sigma || sample - mid > high * sigma
        };
        let mut first = true;
        let mut removed = 0; // Upstream carries this counter between iterations.
        loop {
            let sigma = if kind == Rejection::Mad {
                let center = if integer { mid.round() } else { mid };
                self.scratch.clear();
                self.scratch
                    .extend(data[..n].iter().map(|&v| (v - center).abs()));
                if integer {
                    let k = n / 2;
                    let (left, high, _) = self.scratch.select_nth_unstable_by(k, f32::total_cmp);
                    if n.is_multiple_of(2) {
                        (*high + *left.iter().max_by(|a, b| a.total_cmp(b)).unwrap()) * 0.5
                    } else {
                        *high
                    }
                } else {
                    histogram_median(&self.scratch, &mut self.histogram)
                }
            } else {
                sd(&data[..n])
            };
            if kind != Rejection::LinearFit
                && (!first
                    || !integer && matches!(kind, Rejection::MedianSigma | Rejection::Winsorized))
            {
                mid = median(&mut data[..n], integer) as f32;
            }
            first = false;
            if kind == Rejection::MedianSigma {
                let mut changed = false;
                for p in &mut data[..n] {
                    if clipped(*p, mid, sigma) {
                        let replacement = if integer { mid.trunc() } else { mid };
                        changed |= *p != replacement;
                        *p = replacement;
                    }
                }
                if changed {
                    continue;
                }
                return n;
            }
            let next = if kind == Rejection::LinearFit {
                data[..n].sort_unstable_by(f32::total_cmp);
                let (mean_x, inverse_variance) = self.linear;
                let mut mean_y = data[0];
                for (i, &y) in data[..n].iter().enumerate().skip(1) {
                    mean_y += (y - mean_y) * (1.0 / (i + 1) as f32);
                }
                let mut covariance = 0.0;
                for (i, &y) in data[..n].iter().enumerate() {
                    covariance +=
                        ((i as f32 - mean_x) * (y - mean_y) - covariance) * (1.0 / (i + 1) as f32);
                }
                let a = covariance * inverse_variance;
                let b = mean_y - mean_x * a;
                let sigma = data[..n]
                    .iter()
                    .enumerate()
                    .map(|(i, &y)| (y - (a * i as f32 + b)).abs())
                    .sum::<f32>()
                    / n as f32;
                compact(data, n, |i, sample| {
                    let ax = a * i as f32;
                    let reject = n.saturating_sub(removed) > 4
                        && (ax + b - sample > sigma * low || sample - ax - b > sigma * high);
                    removed += usize::from(reject);
                    reject
                })
            } else {
                let mut sigma = sigma;
                if kind == Rejection::Winsorized {
                    self.scratch.clear();
                    self.scratch.extend_from_slice(&data[..n]);
                    for _ in 0..1024 {
                        let (mut lo, mut hi) = (mid - 1.5 * sigma, mid + 1.5 * sigma);
                        if integer {
                            lo = lo.round().clamp(0.0, 65535.0);
                            hi = hi.round().clamp(0.0, 65535.0);
                        }
                        self.scratch.iter_mut().for_each(|v| *v = v.max(lo).min(hi));
                        let previous = sigma;
                        sigma = 1.134 * sd(&self.scratch);
                        if !sigma.is_finite() || (sigma - previous).abs() <= previous * 0.0005 {
                            break;
                        }
                    }
                }
                compact(data, n, |_, sample| {
                    let reject = n.saturating_sub(removed) > 4 && clipped(sample, mid, sigma);
                    removed += usize::from(reject);
                    reject
                })
            };
            if n == next || next <= 3 {
                return next;
            }
            n = next;
        }
    }
    fn gesdt(&mut self, data: &mut [f32], n: usize) -> usize {
        data[..n].sort_unstable_by(f32::total_cmp);
        let removed = data.len() - n;
        let Some(critical) = self.critical.get(removed..).filter(|c| !c.is_empty()) else {
            return n;
        };
        self.scratch.clear();
        self.scratch.extend_from_slice(&data[..n]);
        self.outliers.clear();
        for &bound in critical {
            let slice = &self.scratch;
            let mean =
                (slice.iter().map(|&x| f64::from(x)).sum::<f64>() / slice.len() as f64) as f32;
            let (low, high) = (mean - slice[0], slice[slice.len() - 1] - mean);
            let (value, index) = if high > low {
                (high, slice.len() - 1)
            } else {
                (low, 0)
            };
            self.outliers.push((value / sd(slice) > bound, index));
            self.scratch.remove(index);
        }
        // Keep the baseline's confirmation order and indices after removal.
        let mut last = self.outliers.len() - 1;
        while last > 1 && !self.outliers[last].0 {
            last -= 1;
        }
        self.rejected.clear();
        self.rejected.resize(n, false);
        for &(_, index) in &self.outliers[..=last] {
            self.rejected[index] = true;
        }
        compact(data, n, |i, _| self.rejected[i])
    }
}

fn compact(values: &mut [f32], count: usize, mut reject: impl FnMut(usize, f32) -> bool) -> usize {
    let mut write = 0;
    for i in 0..count {
        let sample = values[i];
        if !reject(i, sample) {
            values[write] = sample;
            write += 1;
        }
    }
    write
}

fn sd(values: &[f32]) -> f32 {
    let mean = (values.iter().map(|&p| f64::from(p)).sum::<f64>() / values.len() as f64) as f32;
    let square = values
        .iter()
        .map(|&p| {
            let d = p - mean;
            f64::from(d * d)
        })
        .sum::<f64>();
    ((square / (values.len() - 1) as f64) as f32).sqrt()
}

pub(crate) fn median(values: &mut [f32], integer: bool) -> f64 {
    let n = values.len();
    let k = n / 2;
    if n < 9 {
        let swaps: &[(usize, usize)] = match n {
            1 => &[],
            2 => &[(0, 1)],
            3 => &[(0, 1), (1, 2), (0, 1)],
            4 => &[(0, 1), (2, 3), (0, 2), (1, 3), (1, 2)],
            5 => &[
                (0, 1),
                (2, 3),
                (1, 3),
                (2, 4),
                (0, 2),
                (1, 4),
                (1, 2),
                (3, 4),
                (2, 3),
            ],
            6 => &[
                (0, 1),
                (2, 3),
                (4, 5),
                (0, 2),
                (3, 5),
                (1, 4),
                (0, 1),
                (2, 3),
                (4, 5),
                (1, 2),
                (3, 4),
                (2, 3),
            ],
            7 => &[
                (1, 2),
                (3, 4),
                (5, 6),
                (0, 2),
                (4, 6),
                (3, 5),
                (2, 6),
                (1, 5),
                (0, 4),
                (2, 5),
                (0, 3),
                (2, 4),
                (1, 3),
                (0, 1),
                (2, 3),
                (4, 5),
            ],
            8 => &[
                (0, 1),
                (2, 3),
                (4, 5),
                (6, 7),
                (0, 2),
                (1, 3),
                (4, 6),
                (5, 7),
                (1, 2),
                (5, 6),
                (0, 4),
                (1, 5),
                (2, 6),
                (3, 7),
                (2, 4),
                (3, 5),
                (1, 2),
                (3, 4),
                (5, 6),
            ],
            _ => return 0.0,
        };
        for &(a, b) in swaps {
            if values[a] > values[b] {
                values.swap(a, b);
            }
        }
    } else {
        let (mut left, mut right) = (0, n - 1);
        while left < right {
            let middle = (left + right) / 2;
            let pivot = values[middle];
            values.swap(middle, right);
            let mut split = left;
            for i in left..right {
                if values[i] < pivot {
                    values.swap(split, i);
                    split += 1;
                }
            }
            values.swap(right, split);
            if split < k {
                left = split + 1;
            } else {
                right = split;
            }
        }
    }
    if !n.is_multiple_of(2) {
        return f64::from(values[k]);
    }
    if n < 9 && !integer {
        f64::from(values[k - 1] + values[k]) * 0.5
    } else {
        (f64::from(values[k - 1]) + f64::from(values[k])) * 0.5
    }
}
