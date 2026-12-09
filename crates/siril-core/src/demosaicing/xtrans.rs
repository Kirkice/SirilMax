// SPDX-License-Identifier: GPL-3.0-or-later
//! Frank Markesteijn's one-pass X-Trans demosaicer; port of librtprocess's
//! `markesteijn.cc` (adapted to RawTherapee by Ingo Weyrich, 2014) and the
//! weighted X-Trans border interpolation in `border.cc`.

use std::sync::OnceLock;

const TILE: usize = 114;
const STEP: usize = TILE - 16;
const PIXELS: usize = TILE * TILE;
const STRIDE: isize = TILE as isize;
const BORDER: usize = 8;
type Rgb = [f32; 3];

// Exact pattern strings recognized by Siril 0.99.11's FITS dispatcher.
// The third upstream string contains a typo ('T'); reject it in parse().
const PATTERNS: [&str; 4] = [
    "GGRGGBGGBGGRBRGRBGGGBGGRGGRGGBRBGBRG",
    "RBGBRGGGRGGBGGBGGRBRGRBGGGBGGRGGRGGB",
    "GRGGBGBGBRGRGRGGBGGBGGRGRGTBGBGBGGRG",
    "GBGGRGRGRBGBGBGGRGGRGGBGBGBRGRGRGGBG",
];

type Hex = [(isize, isize); 8];

pub(super) struct Cfa {
    cells: [usize; 36],
    hex: [[Hex; 3]; 3],
    solitary: (usize, usize),
    spaced_non_green: [bool; 3],
}

impl Cfa {
    pub(super) fn recognized(pattern: &str) -> bool {
        PATTERNS.iter().any(|p| p.eq_ignore_ascii_case(pattern))
    }

    pub(super) fn parse(pattern: &str) -> Option<Self> {
        if !Self::recognized(pattern) {
            return None;
        }
        let mut cells = [0; 36];
        for (pixel, c) in cells.iter_mut().zip(pattern.bytes()) {
            *pixel = match c.to_ascii_uppercase() {
                b'R' => 0,
                b'G' => 1,
                b'B' => 2,
                _ => return None,
            };
        }
        let mut cfa = Self {
            cells,
            hex: [[[(0, 0); 8]; 3]; 3],
            solitary: (0, 0),
            spaced_non_green: [false; 3],
        };
        cfa.build_hexagons();
        Some(cfa)
    }

    #[inline]
    fn at(&self, y: usize, x: usize) -> usize {
        self.cells[y % 6 * 6 + x % 6]
    }

    fn build_hexagons(&mut self) {
        const ORTH: [isize; 12] = [1, 0, 0, 1, -1, 0, 0, -1, 1, 0, 0, 1];
        const SHAPE: [[isize; 16]; 2] = [
            [0, 1, 0, -1, 2, 0, -1, 0, 1, 1, 1, -1, 0, 0, 0, 0],
            [0, 1, 0, -2, 1, 0, -2, 0, 1, 1, -2, -2, 1, -1, -1, 1],
        ];
        for y in 0..3 {
            self.spaced_non_green[y] = (0..3).filter(|&x| self.at(y, x) == 1).count() == 2;
            for x in 0..3 {
                let green = self.at(y, x) & 1;
                let mut consecutive = 0;
                for d in (0..10).step_by(2) {
                    let yy = (y as isize + 6 + ORTH[d]) as usize;
                    let xx = (x as isize + 6 + ORTH[d + 2]) as usize;
                    consecutive = if self.at(yy, xx) == 1 {
                        0
                    } else {
                        consecutive + 1
                    };
                    if consecutive == 4 {
                        self.solitary = (y, x);
                    }
                    if consecutive == green + 1 {
                        for (c, p) in SHAPE[green].chunks_exact(2).enumerate() {
                            let dy = ORTH[d] * p[0] + ORTH[d + 1] * p[1];
                            let dx = ORTH[d + 2] * p[0] + ORTH[d + 3] * p[1];
                            self.hex[y][x][c ^ ((green * 2) & d)] = (dy, dx);
                        }
                    }
                }
            }
        }
    }

    fn offsets(&self, y: usize, x: usize, stride: isize) -> [isize; 8] {
        self.hex[y % 3][x % 3].map(|(dy, dx)| dy * stride + dx)
    }
}

fn lab_table() -> &'static [f32] {
    static TABLE: OnceLock<Vec<f32>> = OnceLock::new();
    TABLE.get_or_init(|| {
        (0..0x14000)
            .map(|i| {
                let r = f64::from(i) / 65535.0;
                (if r > 216.0 / 24389.0 {
                    r.cbrt()
                } else {
                    ((24389.0 / 27.0) * r + 16.0) / 116.0
                }) as f32
            })
            .collect()
    })
}

fn offset(i: usize, d: isize) -> usize {
    i.wrapping_add_signed(d)
}

struct Tile {
    left: usize,
    top: usize,
    width: usize,
    height: usize,
    rgb: [Vec<Rgb>; 4],
    bounds: Vec<[f32; 2]>,
    lab: Vec<Rgb>,
    derivative: Vec<[f32; 4]>,
    counts: Vec<[u8; 4]>,
}

impl Tile {
    fn new() -> Self {
        Self {
            left: 0,
            top: 0,
            width: 0,
            height: 0,
            rgb: std::array::from_fn(|_| vec![[0.0; 3]; PIXELS]),
            bounds: vec![[0.0; 2]; PIXELS / 2],
            lab: vec![[0.0; 3]; PIXELS],
            derivative: vec![[0.0; 4]; PIXELS],
            counts: vec![[0; 4]; PIXELS],
        }
    }

    fn index(&self, y: usize, x: usize) -> usize {
        (y - self.top) * TILE + x - self.left
    }

    fn green(&mut self, raw: &[f32], width: usize, cfa: &Cfa) {
        let end_x = self.left + self.width;
        for y in self.top..self.top + self.height {
            let spaced = cfa.spaced_non_green[y % 3];
            let start = (self.left..end_x)
                .find(|&x| cfa.at(y, x) != 1)
                .unwrap_or(end_x);
            let remaining = (start..end_x).filter(|&x| cfa.at(y, x) != 1);
            // Neighbor bounds are stored in a half-width cache. On the rows
            // with adjacent red/blue sites the first site in each pair supplies
            // the bounds for both, exactly as in the one-pass reference.
            let mut sites = remaining.clone().peekable();
            while let Some(x) = sites.next() {
                let i = self.index(y, x);
                let hex = cfa.offsets(y, x, width as isize);
                let pix = |d| raw[offset(y * width + x, d)];
                let mut bound = [f32::MAX, 0.0_f32];
                for d in hex[..6].iter().copied() {
                    let v = pix(d);
                    bound[0] = bound[0].min(v);
                    bound[1] = bound[1].max(v);
                }
                self.bounds[i / 2] = bound;
                if !spaced && sites.peek() == Some(&(x + 1)) {
                    sites.next();
                    self.bounds[(i + 1) / 2] = bound;
                }
            }
            for x in remaining {
                let i = self.index(y, x);
                let hex = cfa.offsets(y, x, width as isize);
                let pix = |d| raw[offset(y * width + x, d)];
                let [lo, hi] = self.bounds[i / 2];
                let a = 0.6796875 * (pix(hex[1]) + pix(hex[0]))
                    - 0.1796875 * (pix(2 * hex[1]) + pix(2 * hex[0]));
                let b = 0.87109375 * pix(hex[3])
                    + pix(hex[2]) * 0.12890625
                    + 0.359375 * (pix(0) - pix(-hex[2]));
                let diagonal = |d| {
                    0.640625 * pix(d)
                        + 0.359375 * pix(-2 * d)
                        + 0.12890625 * (2.0 * pix(0) - pix(3 * d) - pix(-3 * d))
                };
                let shift = usize::from(!spaced);
                for (d, g) in [a, b, diagonal(hex[4]), diagonal(hex[5])]
                    .into_iter()
                    .enumerate()
                {
                    self.rgb[d ^ shift][i][1] = g.max(lo).min(hi);
                }
            }
        }
    }

    fn solitary_green_chroma(&mut self, cfa: &Cfa) {
        let (sy, sx) = cfa.solitary;
        let start_y = (self.top - sy + 4) / 3 * 3 + sy;
        let start_x = (self.left - sx + 4) / 3 * 3 + sx;
        for y in (start_y..self.top + self.height - 2).step_by(3) {
            for x in (start_x..self.left + self.width - 2).step_by(3) {
                let p = self.index(y, x);
                let mut direction = 0;
                let mut previous = ([0.0; 2], 0.0_f32);
                for d in 0..6 {
                    let step = if d % 2 == 0 { 1 } else { STRIDE };
                    let h = cfa.at(y, x + 1) ^ (if d % 2 == 0 { 0 } else { 2 });
                    let rgb = &mut self.rgb[direction];
                    let mut colors = [0.0; 2];
                    let mut diff = 0.0;
                    for n in 0..2 {
                        let c = h ^ (2 * n);
                        let a = rgb[offset(p, step << n)];
                        let b = rgb[offset(p, -(step << n))];
                        let g = rgb[p][1] + rgb[p][1] - a[1] - b[1];
                        colors[c / 2] = g + a[c] + b[c];
                        if d > 1 {
                            let delta = a[1] - b[1] - a[c] + b[c];
                            diff += delta * delta + g * g;
                        }
                    }
                    if d > 2 && d % 2 == 1 && previous.1 < diff {
                        colors = previous.0;
                    }
                    if d % 2 == 1 || d < 2 {
                        rgb[p][0] = 0.5 * colors[0];
                        rgb[p][2] = 0.5 * colors[1];
                        direction += 1;
                    }
                    previous = (colors, diff);
                }
            }
        }
    }

    fn interpolate_chroma(&mut self, cfa: &Cfa) {
        let (sy, sx) = cfa.solitary;
        let (y_end, x_end) = (self.top + self.height, self.left + self.width);
        // Missing red/blue at the opposite primary.
        for y in self.top + 3..y_end - 3 {
            let near = if (y - sy) % 3 != 0 { STRIDE } else { 1 };
            let far = 3 * (near ^ STRIDE ^ 1);
            for x in self.left + 3..x_end - 3 {
                let c = cfa.at(y, x);
                if c == 1 {
                    continue;
                }
                let c = 2 - c;
                let p = self.index(y, x);
                for (d, rgb) in self.rgb.iter_mut().enumerate() {
                    let g = rgb[p][1];
                    let grad = |step: isize| {
                        (g - rgb[offset(p, step)][1]).abs() + (g - rgb[offset(p, -step)][1]).abs()
                    };
                    let dir = if d > 1
                        || ((d as isize ^ near) & 1) != 0
                        || grad(near) < 2.0 * grad(far)
                    {
                        near
                    } else {
                        far
                    };
                    let (a, b) = (rgb[offset(p, dir)], rgb[offset(p, -dir)]);
                    rgb[p][c] = g + 0.5 * (a[c] + b[c] - a[1] - b[1]);
                }
            }
        }
        // Red and blue at the 2×2 green blocks.
        for y in self.top + 2..y_end - 2 {
            if (y - sy) % 3 == 0 {
                continue;
            }
            for x in self.left + 2..x_end - 2 {
                if (x - sx) % 3 == 0 {
                    continue;
                }
                let hex = cfa.offsets(y, x, STRIDE);
                let p = self.index(y, x);
                // With ndir=4 the pinned loop walks offsets 0 and 2 while
                // stepping through just the first two directional RGB tiles.
                for (rgb, pair) in self.rgb.iter_mut().zip(hex[..4].chunks_exact(2)) {
                    let (a, b) = (rgb[offset(p, pair[0])], rgb[offset(p, pair[1])]);
                    let g = rgb[p][1];
                    if pair[0] + pair[1] != 0 {
                        let g = 3.0 * g - 2.0 * a[1] - b[1];
                        for c in [0, 2] {
                            rgb[p][c] = (g + 2.0 * a[c] + b[c]) * 0.33333333;
                        }
                    } else {
                        let g = 2.0 * g - a[1] - b[1];
                        for c in [0, 2] {
                            rgb[p][c] = (g + a[c] + b[c]) * 0.5;
                        }
                    }
                }
            }
        }
    }

    fn compute_homogeneity(&mut self) {
        let table = lab_table();
        // Siril's rgb_cam is {1, 0, ...}; only the red component contributes
        // to the camera-space XYZ transform. Keep binary32 coefficient order.
        let xyz = [
            0.412453_f32 / 0.950456_f32,
            0.212671_f32,
            0.019334_f32 / 1.088754_f32,
        ];
        for (d, dir) in [1, STRIDE, STRIDE + 1, STRIDE - 1].into_iter().enumerate() {
            for y in 4..self.height - 4 {
                for x in 4..self.width - 4 {
                    let p = y * TILE + x;
                    let [a, b, c] = xyz.map(|k| {
                        let v = self.rgb[d][p][0] * k;
                        // The pinned x86 SIMD prefix rounds ties to even; its
                        // scalar tail adds 0.5 then truncates. Lab width is 106.
                        let i = if x < 108 {
                            v.round_ties_even() as i32
                        } else {
                            (v + 0.5) as i32
                        };
                        table[i.clamp(0, table.len() as i32 - 1) as usize]
                    });
                    self.lab[p] = [116.0 * b - 16.0, 500.0 * (a - b), 200.0 * (b - c)];
                }
            }
            for y in 5..self.height - 5 {
                for x in 5..self.width - 5 {
                    let p = y * TILE + x;
                    let grad = |k| {
                        2.0 * self.lab[p][k]
                            - self.lab[offset(p, dir)][k]
                            - self.lab[offset(p, -dir)][k]
                    };
                    let g = grad(0);
                    let a = grad(1) + g * 2.1551724;
                    let b = grad(2) - g * 0.86206896;
                    self.derivative[p][d] = g * g + a * a + b * b;
                }
            }
        }
        // Do not read the pinned kernel's undefined fringe bytes from scratch
        // storage aliased with the Lab map. Uncomputed cells contribute zero.
        self.counts.fill([0; 4]);
        for y in 6..self.height - 6 {
            for x in 6..self.width - 6 {
                let p = y * TILE + x;
                let threshold = self.derivative[p].into_iter().fold(f32::INFINITY, f32::min) * 8.0;
                let mut counts = [0; 4];
                for yy in y - 1..=y + 1 {
                    for xx in x - 1..=x + 1 {
                        for (dst, v) in counts.iter_mut().zip(self.derivative[yy * TILE + xx]) {
                            *dst += u8::from(v <= threshold);
                        }
                    }
                }
                self.counts[p] = counts;
            }
        }
    }

    fn blend(&self, y: usize, x: usize) -> Rgb {
        let mut sums = [0_u16; 4];
        for yy in y - 2..=(y + 2).min(self.height - 1) {
            for xx in x - 2..=(x + 2).min(self.width - 1) {
                for (dst, n) in sums.iter_mut().zip(self.counts[yy * TILE + xx]) {
                    *dst += u16::from(n);
                }
            }
        }
        let best = sums.into_iter().max().unwrap();
        let keep = best - (best >> 3);
        let mut rgb = [0.0; 3];
        let mut n = 0.0;
        for (d, score) in sums.into_iter().enumerate() {
            if score >= keep {
                let p = y * TILE + x;
                for (a, c) in rgb.iter_mut().zip(self.rgb[d][p]) {
                    *a += c;
                }
                n += 1.0;
            }
        }
        rgb.map(|sum| sum / n)
    }
}

fn border_sample(w: usize, h: usize, raw: &[f32], cfa: &Cfa, y: usize, x: usize) -> Rgb {
    let mut sums = [0.0; 3];
    let mut weights = [0.0; 3];
    let known = cfa.at(y, x);
    for yy in y.saturating_sub(1)..=(y + 1).min(h - 1) {
        for xx in x.saturating_sub(1)..=(x + 1).min(w - 1) {
            let c = cfa.at(yy, xx);
            let d = y.abs_diff(yy) + x.abs_diff(xx);
            let weight = [0.0, 0.5, 0.25][d];
            sums[c] += raw[yy * w + xx] * weight;
            weights[c] += weight;
        }
    }
    let center = raw[y * w + x];
    std::array::from_fn(|c| {
        if c == known || weights[c] == 0.0 {
            center
        } else {
            sums[c] / weights[c]
        }
    })
}

pub(super) fn demosaic(
    w: usize,
    h: usize,
    raw: &[f32],
    [red, green, blue]: [&mut [f32]; 3],
    cfa: &Cfa,
) {
    let mut tile = Tile::new();
    for top in (3..h.saturating_sub(19)).step_by(STEP) {
        for left in (3..w.saturating_sub(19)).step_by(STEP) {
            tile.top = top;
            tile.left = left;
            tile.height = TILE.min(h - top - 3);
            tile.width = TILE.min(w - left - 3);
            tile.rgb[0].fill([0.0; 3]);
            for y in top..top + tile.height {
                for x in left..left + tile.width {
                    let p = tile.index(y, x);
                    tile.rgb[0][p][cfa.at(y, x)] = raw[y * w + x];
                }
            }
            let [base, green2, green3, green4] = &mut tile.rgb;
            for rgb in [green2, green3, green4] {
                rgb.copy_from_slice(base);
            }
            tile.green(raw, w, cfa);
            tile.solitary_green_chroma(cfa);
            tile.interpolate_chroma(cfa);
            tile.compute_homogeneity();
            let upper_bound = |extent: usize, origin: usize| {
                if extent - origin < TILE + 4 {
                    (extent - 8 - origin).min(TILE - 3)
                } else {
                    TILE - 8
                }
            };
            // Outer strips are overwritten by the weighted X-Trans border.
            let start = |origin| if origin == 3 { BORDER - 3 } else { BORDER };
            for y in start(top)..upper_bound(h, top) {
                for x in start(left)..upper_bound(w, left) {
                    let p = (top + y) * w + left + x;
                    [red[p], green[p], blue[p]] = tile.blend(y, x);
                }
            }
        }
    }
    for y in 0..h {
        for x in 0..w {
            if y < BORDER || x < BORDER || y + BORDER >= h || x + BORDER >= w || w < 23 || h < 23 {
                let p = y * w + x;
                [red[p], green[p], blue[p]] = border_sample(w, h, raw, cfa, y, x);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn markesteijn_matches_pinned_samples_outside_the_uninitialized_fringe() {
        let (w, h) = (48, 48);
        let cfa = Cfa::parse(PATTERNS[0]).unwrap();
        let raw: Vec<f32> = (0..w * h)
            .map(|i| {
                let (y, x) = (i / w, i % w);
                let signal = [8000, 6000, 4000][cfa.at(y, x)];
                (signal + (x * 123 + y * 217 + x * y * 13) % 2000 + 100 * usize::from(x % 31 > 15))
                    as f32
            })
            .collect();
        let [mut r, mut g, mut b] = std::array::from_fn(|_| vec![0.0; w * h]);
        demosaic(w, h, &raw, [&mut r, &mut g, &mut b], &cfa);
        for ((x, y), rgb) in [
            ((0, 0), [6000, 6000, 6000]),
            ((6, 6), [8338, 6508, 4338]),
            ((11, 11), [9394, 7313, 5633]),
            ((21, 23), [9105, 7346, 5953]),
            ((36, 36), [8276, 7088, 4174]),
            ((47, 47), [9963, 6797, 5969]),
        ] {
            let i = y * w + x;
            assert_eq!([r[i], g[i], b[i]].map(|v| (v + 0.5) as u16), rgb);
        }
    }
}
