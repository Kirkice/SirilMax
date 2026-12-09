// SPDX-License-Identifier: GPL-3.0-or-later
// Rust port of librtprocess rcd.cc (RCD 2.3; Luis Sanz Rodriguez and Ingo
// Weyrich, copyright 2017-2018) and border.cc (Gabor Horvath, 2004-2010).
// Sample-range conversion follows Siril src/algos/demosaicing_rtp.cpp.

use crate::{
    fits::{FitsImage, MAX_SAMPLES},
};
use std::io;

const EPS: f32 = 1e-5;
const EPS2: f32 = 1e-10;
const SCALE: f32 = 65536.0;
const TILE: usize = 194;
const BORDER: usize = 9;
const STEP: usize = TILE - 2 * BORDER;

pub(crate) fn debayer_with_filter(image: &FitsImage, filter: [usize; 4]) -> io::Result<FitsImage> {
    let (w, h) = (image.width() as usize, image.height() as usize);
    if w < 2 || h < 2 || w * h > MAX_SAMPLES / 3 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "invalid dimensions for RCD",
        ));
    }
    let bitpix = image.bitpix();
    let mut raw: Vec<f32> = image.plane(0).unwrap().iter().map(|&p| p as f32).collect();
    let (mut min, mut inverse) = (0., 1.);
    if bitpix < 0 {
        let (lo, hi) = raw
            .iter()
            .fold((f32::INFINITY, f32::NEG_INFINITY), |(a, b), &p| {
                (a.min(p), b.max(p))
            });
        if hi == lo {
            return Err(io::Error::other("Normalisation for debayering: min = max"));
        }
        min = lo;
        let factor = 65535.0 / (hi - lo);
        inverse = 1.0 / factor;
        raw.iter_mut().for_each(|v| *v = (*v - lo) * factor);
    }
    let mut output = vec![0.0; w * h * 3];
    let mut tile = Tile::new();
    for y in (0..h).step_by(STEP) {
        for x in (0..w).step_by(STEP) {
            let cols = TILE.min(w - x);
            let rows = TILE.min(h - y);
            // rcd.cc skips equality, not smaller fringes. A narrow tile
            // emits no pixels but refreshes the reused direction buffer.
            if cols == 2 * BORDER || rows == 2 * BORDER {
                continue;
            }
            tile.interpolate(&raw[y * w + x..], w, cols, rows, filter);
            for ty in BORDER..rows.saturating_sub(BORDER) {
                for tx in BORDER..cols.saturating_sub(BORDER) {
                    for c in 0..3 {
                        let index = c * w * h + (y + ty) * w + x + tx;
                        output[index] = f64::from((tile.rgb[c][ty * TILE + tx] * SCALE).max(0.0));
                    }
                }
            }
        }
    }
    // The pinned border kernel uses the original, not tile-normalized, mosaic.
    for y in 0..h {
        for x in 0..w {
            if x >= BORDER && x + BORDER < w && y >= BORDER && y + BORDER < h {
                continue;
            }
            let mut sum = [0.0_f32; 3];
            let mut count = [0_u8; 3];
            for j in y.saturating_sub(1)..=(y + 1).min(h - 1) {
                for i in x.saturating_sub(1)..=(x + 1).min(w - 1) {
                    let c = color(filter, i, j);
                    sum[c] += raw[j * w + i];
                    count[c] += 1;
                }
            }
            let i = y * w + x;
            let known = color(filter, x, y);
            for c in 0..3 {
                output[c * w * h + i] = f64::from(if c == known {
                    raw[i]
                } else {
                    sum[c] / f32::from(count[c])
                });
            }
        }
    }
    for p in &mut output {
        let v = *p as f32;
        *p = f64::from(match bitpix {
            8 => v.round().clamp(0., 255.),
            16 => v.round().clamp(0., 65535.),
            _ => v * inverse + min,
        });
    }
    let mut output =
        image.processed_layout((image.width(), image.height(), 3), bitpix, output, None);
    output.remove_bayer();
    Ok(output)
}

fn color(filter: [usize; 4], x: usize, y: usize) -> usize {
    filter[(y & 1) * 2 + (x & 1)]
}

const W: isize = TILE as isize;
const N: isize = -W;
const S: isize = W;
const L: isize = -1;
const R: isize = 1;

fn sample(a: &[f32], i: usize, d: isize) -> f32 {
    a[i.wrapping_add_signed(d)]
}

fn highpass(a: &[f32], i: usize, d: isize) -> f32 {
    let p = |s| sample(a, i, s * d);
    let v = (p(-3) - p(-1) - p(1) + p(3)) - 3.0 * (p(-2) + p(2)) + 6.0 * p(0);
    v * v
}

fn refined(center: f32, neighbors: f32) -> f32 {
    if (0.5 - center).abs() < (0.5 - neighbors).abs() {
        neighbors
    } else {
        center
    }
}

fn blend(weight: f32, a: f32, b: f32) -> f32 {
    weight * (a - b) + b
}

struct Tile {
    raw: Vec<f32>,
    rgb: [Vec<f32>; 3],
    vh: Vec<f32>,
    pq: Vec<f32>,
    lp: Vec<f32>,
    p: Vec<f32>,
    q: Vec<f32>,
}

impl Tile {
    fn new() -> Self {
        let plane = || vec![0.; TILE * TILE];
        let half = || vec![0.; TILE * TILE / 2];
        Self {
            raw: plane(),
            rgb: std::array::from_fn(|_| plane()),
            vh: plane(),
            pq: half(),
            lp: half(),
            p: half(),
            q: half(),
        }
    }

    fn interpolate(
        &mut self,
        indata: &[f32],
        stride: usize,
        cols: usize,
        rows: usize,
        f: [usize; 4],
    ) {
        for y in 0..rows {
            for x in 0..cols {
                let i = y * TILE + x;
                let v = (indata[y * stride + x] / SCALE).clamp(0., 1.);
                self.raw[i] = v;
                self.rgb[color(f, 0, y)][i] = v;
                self.rgb[color(f, 1, y)][i] = v;
            }
        }
        // Vertical and horizontal directional strength.
        let a = &self.raw;
        for y in 4..rows.saturating_sub(4) {
            for x in 4..cols.saturating_sub(4) {
                let i = y * TILE + x;
                let v = (highpass(a, i - TILE, W) + highpass(a, i, W) + highpass(a, i + TILE, W))
                    .max(EPS2);
                let h =
                    (highpass(a, i - 1, R) + highpass(a, i, R) + highpass(a, i + 1, R)).max(EPS2);
                self.vh[i] = v / (v + h);
            }
        }
        for y in 2..rows.saturating_sub(2) {
            for x in (2 + (color(f, 0, y) & 1)..cols.saturating_sub(2)).step_by(2) {
                let i = y * TILE + x;
                let p = |d| sample(a, i, d);
                self.lp[i / 2] = a[i]
                    + 0.5 * (p(N) + p(S) + p(L) + p(R))
                    + 0.25 * (p(N + L) + p(N + R) + p(S + L) + p(S + R));
            }
        }
        // Recover green at red and blue sites using ratio-corrected neighbors.
        let discrim = |i| {
            let p = |d| sample(&self.vh, i, d);
            refined(
                self.vh[i],
                0.25 * ((p(N + L) + p(N + R)) + (p(S + L) + p(S + R))),
            )
        };
        for y in 4..rows.saturating_sub(4) {
            for x in (4 + (color(f, 0, y) & 1)..cols.saturating_sub(4)).step_by(2) {
                let i = y * TILE + x;
                let p = |d| sample(a, i, d);
                let grad = |d: isize| {
                    EPS + ((p(-d) - p(d)).abs() + (a[i] - p(2 * d)).abs())
                        + ((p(d) - p(3 * d)).abs() + (p(2 * d) - p(4 * d)).abs())
                };
                let lp = self.lp[i / 2];
                let est = |d| p(d) * (lp + lp) / (EPS + lp + sample(&self.lp, i / 2, d));
                let [ng, sg, wg, eg] = [N, S, L, R].map(grad);
                let [ne, se, we, ee] = [N, S, L, R].map(est);
                let v = (sg * ne + ng * se) / (ng + sg);
                let h = (wg * ee + eg * we) / (eg + wg);
                self.rgb[1][i] = blend(discrim(i), h, v);
            }
        }
        for y in 3..rows.saturating_sub(3) {
            for x in (3..cols.saturating_sub(3)).step_by(2) {
                let i = y * TILE + x;
                self.p[i / 2] = highpass(a, i, S + R);
                self.q[i / 2] = highpass(a, i, S + L);
            }
        }
        for y in 4..rows.saturating_sub(4) {
            for x in (4 + (color(f, 0, y) & 1)..cols.saturating_sub(4)).step_by(2) {
                let i = y * TILE + x;
                let (nw, sw) = ((i - TILE - 1) / 2, (i + TILE - 1) / 2);
                let p = (self.p[nw] + self.p[i / 2] + self.p[sw + 1]).max(EPS2);
                let q = (self.q[nw + 1] + self.q[i / 2] + self.q[sw]).max(EPS2);
                self.pq[i / 2] = p / (p + q);
            }
        }
        // Recover the other chroma at red/blue sites along the diagonals.
        for y in 4..rows.saturating_sub(4) {
            for x in (4 + (color(f, 0, y) & 1)..cols.saturating_sub(4)).step_by(2) {
                let i = y * TILE + x;
                let c = 2 - color(f, x, y);
                let (nw, sw) = ((i - TILE - 1) / 2, (i + TILE - 1) / 2);
                let d = refined(
                    self.pq[i / 2],
                    0.25 * (self.pq[nw] + self.pq[nw + 1] + self.pq[sw] + self.pq[sw + 1]),
                );
                let p = |k| sample(&self.rgb[c], i, k);
                let g = |k| sample(&self.rgb[1], i, k);
                let grad = |k: isize| {
                    EPS + (p(-k) - p(k)).abs() + (p(k) - p(3 * k)).abs() + (g(0) - g(2 * k)).abs()
                };
                let est = |k| p(k) - g(k);
                let dirs = [N + L, N + R, S + L, S + R];
                let [nw, ne, sw, se] = dirs.map(grad);
                let [nwe, nee, swe, see] = dirs.map(est);
                let p = (nw * see + se * nwe) / (nw + se);
                let q = (ne * swe + sw * nee) / (ne + sw);
                self.rgb[c][i] = g(0) + blend(d, q, p);
            }
        }
        // Recover both chroma channels at green sites.
        for y in 4..rows.saturating_sub(4) {
            for x in (4 + (color(f, 1, y) & 1)..cols.saturating_sub(4)).step_by(2) {
                let i = y * TILE + x;
                for c in [0, 2] {
                    let p = |k| sample(&self.rgb[c], i, k);
                    let g = |k| sample(&self.rgb[1], i, k);
                    let grad = |d: isize| {
                        EPS + (g(0) - g(2 * d)).abs()
                            + (p(-d) - p(d)).abs()
                            + (p(d) - p(3 * d)).abs()
                    };
                    let est = |d| p(d) - g(d);
                    let [n, s, w, e] = [N, S, L, R].map(grad);
                    let [ne, se, we, ee] = [N, S, L, R].map(est);
                    let v = (n * se + s * ne) / (n + s);
                    let h = (e * we + w * ee) / (w + e);
                    self.rgb[c][i] = g(0) + blend(discrim(i), h, v);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn outputless_fringe_refreshes_directions_for_the_next_tile_row() {
        let (w, h) = (368, 352);
        let input = (0..w * h)
            .map(|i| {
                let (x, y) = (i % w, i / w);
                (12 * ((73 * x + 37 * y + 13 * x * y) % 4096)) as f64
            })
            .collect();
        let image =
            FitsImage::from_unsigned(w as u32, h as u32, 1, false, input, &[("BAYERPAT", "RGGB")]);
        let rgb = debayer_with_filter(&image, [0, 1, 1, 2]).unwrap();
        // Siril 0.99.11, set16bits + preprocess mosaic -debayer.
        let red = rgb.plane(0).unwrap();
        assert_eq!((red[342 * w + 9], red[342 * w + 187]), (4773., 14950.));
    }

    #[test]
    fn rcd_preserves_native_samples_through_tile_seams() {
        let (w, h) = (219, 217);
        let f = [0, 1, 1, 2];
        let known = [1000., 2000., 3000.];
        let input = (0..w * h).map(|i| known[color(f, i % w, i / w)]).collect();
        let image =
            FitsImage::from_unsigned(w as u32, h as u32, 1, false, input, &[("BAYERPAT", "RGGB")]);
        let rgb = debayer_with_filter(&image, f).unwrap();
        assert_eq!(rgb.channels(), 3);
        assert_eq!(rgb.keyword("BAYERPAT"), None);
        for (channel, expected) in known.into_iter().enumerate() {
            let plane = rgb.plane(channel).unwrap();
            assert_eq!(plane[0], expected);
            for (i, &p) in plane.iter().enumerate() {
                if color(f, i % w, i / w) == channel {
                    assert_eq!(p, expected);
                }
            }
        }
    }
}
