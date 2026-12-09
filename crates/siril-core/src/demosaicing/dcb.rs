//! DCB demosaicing by Jacek Gozdz, with high-quality chroma interpolation
//! by Luis Sanz Rodriguez. Ported from librtprocess's `src/demosaic/dcb.cc`
//! (RawTherapee, copyright (c) 2004–2010 Gabor Horvath).
//! See `docs/DCB-NOTICE.txt` for the upstream notice and license.

use super::{bayerborder_demosaic, fc};
use std::ops::Range;

const SIZE: usize = 192;
const PAD: usize = 10;
const U: usize = SIZE + 2 * PAD;
const V: usize = 2 * U;

struct Tile {
    origin: (usize, usize),
    extent: (usize, usize),
    filter: [usize; 4],
    image: Vec<[f32; 3]>,
    map: Vec<u8>,
}

impl Tile {
    fn color(&self, y: usize, x: usize) -> usize {
        fc(
            self.filter,
            (y + self.origin.1).wrapping_sub(PAD),
            (x + self.origin.0).wrapping_sub(PAD),
        )
    }

    fn limits(&self, b: usize) -> (Range<usize>, Range<usize>) {
        let axis = |len: usize, origin: usize| {
            b + if origin == 0 { PAD } else { 0 }
                ..(U - b).min((PAD + len - origin).saturating_sub(b))
        };
        (
            axis(self.extent.1, self.origin.1),
            axis(self.extent.0, self.origin.0),
        )
    }

    fn load(&mut self, raw: &[f32]) {
        let (rows, cols) = self.limits(0);
        let (x0, y0) = self.origin;
        let (w, h) = self.extent;
        self.image.fill([0.0; 3]);
        self.map.fill(0);
        for y in rows.clone() {
            for x in cols.clone() {
                let c = self.color(y, x);
                self.image[y * U + x][c] = raw[(y0 + y - PAD) * w + x0 + x - PAD];
            }
        }
        if x0 == 0 || y0 == 0 || x0 + SIZE >= w || y0 + SIZE >= h {
            // The padded cache contributes zeros, including their counts, for
            // neighbors above/left of the image. Right/bottom are truncated.
            for y in PAD..rows.end {
                for x in PAD..cols.end {
                    let gx = x0 + x - PAD;
                    let gy = y0 + y - PAD;
                    if gx >= 6 && gx + 6 < w && gy >= 6 && gy + 6 < h {
                        continue;
                    }
                    let mut sum = [0.0; 3];
                    let mut n = [0u8; 3];
                    for yy in y - 1..(y + 2).min(rows.end) {
                        for xx in x - 1..(x + 2).min(cols.end) {
                            let c = self.color(yy, xx);
                            sum[c] += self.image[yy * U + xx][c];
                            n[c] += 1;
                        }
                    }
                    let cfa = self.color(y, x);
                    for c in 0..3 {
                        if c != cfa && n[c] != 0 {
                            self.image[y * U + x][c] = sum[c] / f32::from(n[c]);
                        }
                    }
                }
            }
        }
    }

    fn green_initial(&mut self) {
        let (rows, cols) = self.limits(2);
        for y in rows {
            for x in (cols.start + (self.color(y, cols.start) & 1)..cols.end).step_by(2) {
                let i = y * U + x;
                let a = &mut self.image;
                a[i][1] = 0.25 * (a[i - 1][1] + a[i + 1][1] + a[i - U][1] + a[i + U][1]);
            }
        }
    }

    fn green_color_difference(&mut self) {
        let (rows, cols) = self.limits(2);
        for y in rows {
            for x in (cols.start + (self.color(y, cols.start) & 1)..cols.end).step_by(2) {
                let c = self.color(y, x);
                let i = y * U + x;
                let a = &mut self.image;
                let sum = |c| a[i + V][c] + a[i - V][c] + a[i - 2][c] + a[i + 2][c];
                a[i][1] = a[i][c] + (sum(1) - sum(c)) * 0.25;
            }
        }
    }

    fn update_map(&mut self) {
        let (rows, cols) = self.limits(2);
        let a = &self.image;
        for y in rows {
            for x in cols.clone() {
                let i = y * U + x;
                let (l, r, n, s) = (a[i - 1][1], a[i + 1][1], a[i - U][1], a[i + U][1]);
                let (hs, vs) = (l + r, n + s);
                self.map[i] = u8::from(if 4.0 * a[i][1] > hs + vs {
                    l.min(r) + hs < n.min(s) + vs
                } else {
                    l.max(r) + hs > n.max(s) + vs
                });
            }
        }
    }

    fn vertical_weight(&self, i: usize) -> f32 {
        let m = &self.map;
        f32::from(
            4 * m[i]
                + 2 * (m[i + U] + m[i - U] + m[i + 1] + m[i - 1])
                + m[i + V]
                + m[i - V]
                + m[i + 2]
                + m[i - 2],
        )
    }

    fn correct_green(&mut self, use_color: bool) {
        let (rows, cols) = self.limits(if use_color { 4 } else { 2 });
        for y in rows {
            for x in (cols.start + (self.color(y, cols.start) & 1)..cols.end).step_by(2) {
                let i = y * U + x;
                let v = self.vertical_weight(i);
                let c = self.color(y, x);
                let a = &mut self.image;
                let hsum = a[i - 1][1] + a[i + 1][1];
                let vsum = a[i - U][1] + a[i + U][1];
                a[i][1] = if use_color {
                    a[i][c]
                        + ((16.0 - v) * (hsum - (a[i + 2][c] + a[i - 2][c]))
                            + v * (vsum - (a[i + V][c] + a[i - V][c])))
                            * 0.03125
                } else {
                    ((16.0 - v) * hsum + v * vsum) * 0.03125
                };
            }
        }
    }

    fn interpolate_color(&mut self) {
        let (rows, cols) = self.limits(1);
        for y in rows.clone() {
            for x in (cols.start + (self.color(y, cols.start) & 1)..cols.end).step_by(2) {
                let c = 2 - self.color(y, x);
                let i = y * U + x;
                let a = &mut self.image;
                let sum = |c| a[i + U + 1][c] + a[i + U - 1][c] + a[i - U + 1][c] + a[i - U - 1][c];
                a[i][c] = a[i][1] + (sum(c) - sum(1)) * 0.25;
            }
        }
        for y in rows {
            for x in (cols.start + (self.color(y, cols.start + 1) & 1)..cols.end).step_by(2) {
                let c = self.color(y, x + 1);
                let d = 2 - c;
                let i = y * U + x;
                let a = &mut self.image;
                a[i][c] = a[i][1] + (a[i + 1][c] + a[i - 1][c] - (a[i + 1][1] + a[i - 1][1])) * 0.5;
                a[i][d] = a[i][1] + (a[i + U][d] + a[i - U][d] - (a[i + U][1] + a[i - U][1])) * 0.5;
            }
        }
    }

    fn smooth_color(&mut self) {
        let (rows, cols) = self.limits(2);
        let a = &mut self.image;
        for y in rows {
            for x in cols.clone() {
                let i = y * U + x;
                let sum = |c| {
                    a[i - U - 1][c]
                        + a[i - U][c]
                        + a[i - U + 1][c]
                        + a[i - 1][c]
                        + a[i + 1][c]
                        + a[i + U - 1][c]
                        + a[i + U][c]
                        + a[i + U + 1][c]
                };
                let delta = a[i][1] - sum(1) * 0.125;
                let (r, b) = (sum(0), sum(2));
                a[i][0] = r * 0.125 + delta;
                a[i][2] = b * 0.125 + delta;
            }
        }
    }

    fn refine_green(&mut self) {
        let (rows, cols) = self.limits(4);
        for y in rows {
            for x in (cols.start + (self.color(y, cols.start) & 1)..cols.end).step_by(2) {
                let i = y * U + x;
                let c = self.color(y, x);
                let v = self.vertical_weight(i);
                let a = &mut self.image;
                let p = a[i][c];
                let estimate = |d: usize| {
                    (a[i - d][1] + a[i + d][1]) / (1.0 + 2.0 * p)
                        + 2.0 * a[i - d][1] / (1.0 + a[i - 2 * d][c] + p)
                        + 2.0 * a[i + d][1] / (1.0 + a[i + 2 * d][c] + p)
                };
                let g = p * ((v * estimate(U) + (16.0 - v) * estimate(1)) / 48.0);
                let neighbors = [a[i - 1][1], a[i + 1][1], a[i - U][1], a[i + U][1]];
                let lo = neighbors.into_iter().fold(f32::INFINITY, f32::min);
                let hi = neighbors.into_iter().fold(f32::NEG_INFINITY, f32::max);
                a[i][1] = g.max(lo).min(hi);
            }
        }
    }

    fn enhance_color(&mut self, chroma: &mut [[f32; 2]]) {
        let (rows, cols) = self.limits(3);
        chroma.fill([0.0; 2]);
        for y in 1..U - 1 {
            for x in (1 + (self.color(y, 1) & 1)..U - 1).step_by(2) {
                let c = self.color(y, x);
                let i = y * U + x;
                chroma[i][c / 2] = self.image[i][c] - self.image[i][1];
            }
        }
        let u = U as isize;
        for y in rows.clone() {
            for x in (cols.start + (self.color(y, cols.start) & 1)..cols.end).step_by(2) {
                let c = 1 - self.color(y, x) / 2;
                let i = y * U + x;
                let get = |d: isize| chroma[i.wrapping_add_signed(d)][c];
                let near = [-u - 1, -u + 1, u - 1, u + 1];
                let far = near.map(|d| 3 * d);
                let opposite = near.map(|d| -d);
                // The weights in the two lower directions intentionally use
                // crossed far neighbors (asymmetric in the pinned code).
                let a = [far[0], far[1], far[3], far[2]];
                let b = [far[0], far[1], far[2], far[3]];
                let f: [f32; 4] = std::array::from_fn(|k| {
                    1.0 / (1.0
                        + (get(near[k]) - get(opposite[k])).abs()
                        + (get(near[k]) - get(a[k])).abs()
                        + (get(opposite[k]) - get(b[k])).abs())
                });
                let g: [f32; 4] = std::array::from_fn(|k| {
                    let dy = if k < 2 { -u } else { u };
                    let dx = near[k] - dy;
                    1.325 * get(near[k])
                        - 0.175 * get(far[k])
                        - 0.075 * (get(3 * dy + dx) + get(dy + 3 * dx))
                });
                chroma[i][c] = weighted4(f, g);
            }
        }
        for y in rows.clone() {
            for x in (cols.start + (self.color(y, cols.start + 1) & 1)..cols.end).step_by(2) {
                let i = y * U + x;
                for c in 0..2 {
                    let get = |d: isize| chroma[i.wrapping_add_signed(d)][c];
                    let directions = [-u, 1, -1, u];
                    let f = directions.map(|d| {
                        1.0 / (1.0
                            + (get(d) - get(-d)).abs()
                            + (get(d) - get(3 * d)).abs()
                            + (get(-d) - get(3 * d)).abs())
                    });
                    let g = directions.map(|d| 0.875 * (get(d) - get(3 * d)) + get(3 * d));
                    chroma[i][c] = weighted4(f, g);
                }
            }
        }
        for y in rows {
            for x in cols.clone() {
                let i = y * U + x;
                self.image[i][0] = chroma[i][0] + self.image[i][1];
                self.image[i][2] = chroma[i][1] + self.image[i][1];
            }
        }
    }
}

fn weighted4(f: [f32; 4], g: [f32; 4]) -> f32 {
    (f[0] * g[0] + f[1] * g[1] + f[2] * g[2] + f[3] * g[3]) / (f[0] + f[1] + f[2] + f[3])
}

pub(super) fn demosaic(
    w: usize,
    h: usize,
    raw: &[f32],
    red: &mut [f32],
    green: &mut [f32],
    blue: &mut [f32],
    filter: [usize; 4],
) {
    let mut tile = Tile {
        origin: (0, 0),
        extent: (w, h),
        filter,
        image: vec![[0.0; 3]; U * U],
        map: vec![0; U * U],
    };
    let mut buffer = vec![[0.0; 2]; U * U];
    for y0 in (0..h).step_by(SIZE) {
        for x0 in (0..w).step_by(SIZE) {
            tile.origin = (x0, y0);
            tile.load(raw);
            for (dst, &[r, _, b]) in buffer.iter_mut().zip(&tile.image) {
                *dst = [r, b];
            }
            tile.green_initial();
            // Siril requests one iteration followed by DCB enhancement.
            for _ in 0..3 {
                tile.green_color_difference();
            }
            tile.update_map();
            tile.correct_green(false);
            tile.interpolate_color();
            tile.smooth_color();
            tile.update_map();
            tile.correct_green(true);
            tile.update_map();
            tile.correct_green(false);
            tile.interpolate_color();
            for _ in 0..2 {
                tile.update_map();
                tile.correct_green(false);
            }
            tile.update_map();
            for (dst, &[r, b]) in tile.image.iter_mut().zip(&buffer) {
                dst[0] = r;
                dst[2] = b;
            }
            tile.refine_green();
            tile.enhance_color(&mut buffer);
            for y in 0..SIZE.min(h - y0) {
                for x in 0..SIZE.min(w - x0) {
                    let i = (y0 + y) * w + x0 + x;
                    [red[i], green[i], blue[i]] = tile.image[(y + PAD) * U + x + PAD];
                }
            }
        }
    }
    bayerborder_demosaic(w, h, 1, raw, red, green, blue, filter);
}
