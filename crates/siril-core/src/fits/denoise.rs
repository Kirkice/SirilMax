// SPDX-License-Identifier: GPL-3.0-or-later
// Port of Siril 0.99.11 filters/{median,scnr}.c, algos/{colors,sorting}.c.
// Copyright (C) 2005-2011 Francois Meyer; 2012-2021 team free-astro.
use super::{FitsImage, invalid};
use std::io;

impl FitsImage {
    /// One median-filter pass, in the storage order of the original FITS.
    pub fn median_filter(&mut self, size: usize, modulation: f64) -> io::Result<()> {
        self.median_filter_iterations(size, modulation, 1)
    }

    /// A desktop median operation uses two alternating buffers, not N
    /// separate CLI commands: unwritten edge strips retain the destination.
    pub fn median_filter_iterations(
        &mut self,
        size: usize,
        modulation: f64,
        iterations: usize,
    ) -> io::Result<()> {
        if !(1..=10).contains(&iterations) {
            return Err(invalid("Median iterations must be between 1 and 10"));
        }
        if !(3..=15).contains(&size) || size % 2 == 0 {
            return Err(invalid(
                "The size of the kernel MUST be odd and in the range [3, 15].",
            ));
        }
        if !(0.0..=1.0).contains(&modulation) {
            return Err(invalid("Modulation value MUST be between 0 and 1"));
        }
        self.pixel_command_max()?;
        let float = self.unscaled_float();
        let (w, h, r) = (self.width as usize, self.height as usize, size / 2);
        let mut buf = [0_f32; 225];
        let mut dst = Vec::new();
        dst.try_reserve_exact(w * h).map_err(io::Error::other)?;
        dst.resize(w * h, 0.);
        for plane in self.samples.chunks_exact_mut(w * h) {
            for iter in 0..iterations {
                let (src, dst): (&[f64], &mut [f64]) = if iter % 2 == 0 {
                    (&*plane, dst.as_mut_slice())
                } else {
                    (dst.as_slice(), &mut *plane)
                };
                for y in 0..h {
                    for x in 0..w {
                        let i = y * w + x;
                        let xb = x < r || x + r >= w;
                        let yb = y < r || y + r >= h;
                        // Optimized kernels compute corners and interior; the
                        // untouched edge strips in the zeroed temp plane stay 0.
                        if size <= 9 && xb != yb {
                            continue;
                        }
                        let mut n = 0;
                        for yy in y.saturating_sub(r)..=(y + r).min(h - 1) {
                            for xx in x.saturating_sub(r)..=(x + r).min(w - 1) {
                                buf[n] = src[yy * w + xx] as f32;
                                n += 1;
                            }
                        }
                        let m = window_median(&mut buf[..n]);
                        let p = src[i] as f32;
                        let v = modulation as f32 * (m - p) + p;
                        dst[i] = f64::from(if float { v } else { v.round() });
                    }
                }
            }
            if iterations % 2 == 1 {
                plane.copy_from_slice(&dst);
            }
        }
        self.refresh_range();
        Ok(())
    }

    /// Horizontal, highlight-protected correction from Siril filters/banding.c
    /// (CanonBandingReduction by Georg Viehoever). Build all offsets before
    /// modifying the image so an invalid plane cannot leave a partial result.
    pub fn reduce_banding(&mut self, amount: f64, sigma: f64) -> io::Result<()> {
        self.reduce_banding_on_axis(amount, sigma, false)
    }

    /// Compute protected line medians along rows or columns directly, without
    /// rotating the WCS or resampling the input.
    pub fn reduce_banding_on_axis(
        &mut self,
        amount: f64,
        sigma: f64,
        vertical: bool,
    ) -> io::Result<()> {
        self.reduce_banding_with_options(amount, sigma, vertical, true)
    }

    pub fn reduce_banding_with_options(
        &mut self,
        amount: f64,
        sigma: f64,
        vertical: bool,
        protect: bool,
    ) -> io::Result<()> {
        self.pixel_command_max()?;
        if !amount.is_finite() || amount < 0. || !sigma.is_finite() || sigma <= 0. {
            return Err(invalid("Expected nonnegative amount and positive sigma"));
        }
        let float = self.unscaled_float();
        let (w, h) = (self.width as usize, self.height as usize);
        let mut corrections = Vec::new();
        let mut global_min = f64::INFINITY;
        let mut hist = Vec::new();
        let mut data = Vec::new();
        data.try_reserve_exact(w * h).map_err(io::Error::other)?;
        let (lines, len) = if vertical { (w, h) } else { (h, w) };
        let index = |line: usize, pos: usize| {
            if vertical {
                pos * w + line
            } else {
                line * w + pos
            }
        };
        let mut row = Vec::with_capacity(len);
        for plane in self.samples.chunks_exact(w * h) {
            data.clear();
            data.extend(plane.iter().copied().filter(|&v| v != 0.).map(|v| v as f32));
            if data.is_empty() || data.iter().any(|v| !v.is_finite()) {
                return Err(invalid("Error: statistics computation failed."));
            }
            let mut median = |data: &mut [f32]| -> f64 {
                if float {
                    crate::normalization::histogram_median(data, &mut hist) as f64
                } else {
                    data.sort_unstable_by(f32::total_cmp);
                    sorted_center(data)
                }
            };
            let background = median(&mut data);
            let center = if float {
                background
            } else {
                background.round()
            } as f32;
            let reject = if protect {
                for v in &mut data {
                    *v = (*v - center).abs();
                }
                let reject = background + (1. / sigma) * (median(&mut data) * 1.4826);
                if float {
                    reject as f32
                } else {
                    reject.round().clamp(0., 65535.) as f32
                }
            } else {
                f32::INFINITY
            };
            let start = corrections.len();
            for line in 0..lines {
                row.clear();
                row.extend(
                    (0..len)
                        .map(|pos| plane[index(line, pos)] as f32)
                        .filter(|&v| v < reject),
                );
                let line_median = if protect {
                    row.sort_unstable_by(f32::total_cmp);
                    sorted_center(&row)
                } else {
                    let m = window_median(&mut row);
                    f64::from(if float { m } else { m.round() })
                };
                let value = background - line_median;
                global_min = global_min.min(value);
                corrections.push(value);
            }
            for v in &mut corrections[start..] {
                let d = *v - global_min;
                *v = if float {
                    f64::from(d as f32 * amount as f32)
                } else {
                    f64::from(
                        (d.round().clamp(0., 65535.) as f32 * amount as f32)
                            .round()
                            .clamp(0., 65535.),
                    )
                };
            }
        }
        for (plane, offsets) in self
            .samples
            .chunks_exact_mut(w * h)
            .zip(corrections.chunks_exact(lines))
        {
            for (i, v) in plane.iter_mut().enumerate() {
                let offset = offsets[if vertical { i % w } else { i / w }];
                *v = if float {
                    let sum = *v as f32 + offset as f32;
                    f64::from(if sum < -1. { 0. } else { sum.min(1.) })
                } else {
                    (*v + offset).min(65535.)
                };
            }
        }
        self.refresh_range();
        Ok(())
    }

    /// SCNR modes 0/1: average/maximum neutral; 2/3: maximum/additive mask.
    pub fn remove_green(&mut self, mode: u32, amount: f64, preserve: bool) -> io::Result<()> {
        if self.channels != 3 {
            return Err(invalid("SCNR requires an RGB image"));
        }
        self.pixel_command_max()?;
        let float = self.unscaled_float();
        let norm = if float {
            1.
        } else if self.min_max.1 <= 255. {
            255.
        } else {
            65535.
        };
        let n = self.width as usize * self.height as usize;
        for i in 0..n {
            let mut rgb = std::array::from_fn(|c| self.samples[c * n + i] / norm);
            let [r, g, b] = rgb;
            let light = if preserve { lab(rgb)[0] } else { 0. };
            rgb[1] = match mode {
                0 => g.min((r + b) * 0.5),
                1 => g.min(r.max(b)),
                2 | 3 => {
                    let m = if mode == 2 { r.max(b) } else { (r + b).min(1.) };
                    g * (1. - amount) * (1. - m) + m * g
                }
                _ => g,
            };
            if preserve {
                let [_, a, b] = lab(rgb);
                rgb = from_lab([light, a, b]);
            }
            for (c, v) in rgb.into_iter().enumerate() {
                self.samples[c * n + i] = if float {
                    f64::from(v as f32)
                } else {
                    (v * norm).round().clamp(0., 65535.)
                };
            }
        }
        self.refresh_range();
        Ok(())
    }
}

fn sorted_center(a: &[f32]) -> f64 {
    if a.is_empty() {
        return 0.;
    }
    (f64::from(a[(a.len() - 1) / 2]) + f64::from(a[a.len() / 2])) * 0.5
}

fn window_median(a: &mut [f32]) -> f32 {
    let n = a.len();
    let k = n / 2;
    if n % 2 == 1 {
        return *a.select_nth_unstable_by(k, f32::total_cmp).1;
    }
    if n < 9 {
        a.sort_unstable_by(f32::total_cmp);
    } else {
        // quickmedian stops after partitioning at k; it averages the
        // value left at k-1 (not necessarily the sorted lower median).
        let (mut lo, mut hi) = (0, n - 1);
        while lo < hi {
            let pivot = (lo + hi) / 2;
            let val = a[pivot];
            a.swap(pivot, hi);
            let mut p = lo;
            for j in lo..hi {
                if a[j] < val {
                    a.swap(j, p);
                    p += 1;
                }
            }
            a.swap(p, hi);
            if p < k {
                lo = p + 1;
            } else {
                hi = p;
            }
        }
    }
    ((f64::from(a[k - 1]) + f64::from(a[k])) * 0.5) as f32
}

fn lab(rgb: [f64; 3]) -> [f64; 3] {
    let [r, g, b] = rgb.map(|v| {
        (if v <= 0.04045 {
            v / 12.92
        } else {
            ((v + 0.055) / 1.055).powf(2.4)
        }) * 100.
    });
    let [x, y, z] = [
        (0.412453 * r + 0.357580 * g + 0.180423 * b) / 95.047,
        (0.212671 * r + 0.715160 * g + 0.072169 * b) / 100.,
        (0.019334 * r + 0.119193 * g + 0.950227 * b) / 108.883,
    ]
    .map(|v| {
        if v > 0.008856452 {
            v.powf(1. / 3.)
        } else {
            7.787037037 * v + 16. / 116.
        }
    });
    [116. * y - 16., 500. * (x - y), 200. * (y - z)]
}

fn from_lab([l, a, b]: [f64; 3]) -> [f64; 3] {
    let y = (l + 16.) / 116.;
    let [x, y, z] = [a / 500. + y, y, y - b / 200.].map(|v| {
        let cube = v * v * v;
        if cube > 0.008856452 {
            cube
        } else {
            (v - 16. / 116.) / 7.787037037
        }
    });
    let (x, y, z) = (x * 95.047 / 100., y * 100. / 100., z * 108.883 / 100.);
    [
        3.240479 * x - 1.537150 * y - 0.498535 * z,
        -0.969256 * x + 1.875992 * y + 0.041556 * z,
        0.055648 * x - 0.204043 * y + 1.057311 * z,
    ]
    .map(|v| {
        if v > 0.0031308 {
            1.055 * v.powf(1. / 2.4) - 0.055
        } else {
            12.92 * v
        }
    })
}
