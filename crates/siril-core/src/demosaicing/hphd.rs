//! HPHD port from librtprocess's `src/demosaic/hphd.cc` and `bayerhelper.h`.
//! Copyright (c) 2004–2019 Gabor Horvath, 2018 Carlo Vaccari,
//! and 2019 Ingo Weyrich. GPL-3.0-or-later.

use super::{bayerborder_demosaic, fc};

fn high_pass_line(
    len: usize,
    sample: impl Fn(usize) -> f32,
    grouped: bool,
    work: &mut [Vec<f32>; 3],
) {
    let [temp, avg, dev] = work;
    for j in 5..len.saturating_sub(5) {
        let diff = |k| sample(j - k) - sample(j + k);
        temp[j] =
            (diff(5) - 8.0 * diff(4) + 27.0 * diff(3) - 48.0 * diff(2) + 42.0 * diff(1)).abs();
    }
    let sum = |p: &[f32]| {
        if grouped {
            (p[0] + p[1]) + (p[2] + p[3]) + (p[4] + p[5]) + (p[6] + p[7]) + p[8]
        } else {
            p[1..].iter().fold(p[0], |a, &b| a + b)
        }
    };
    for j in 4..len.saturating_sub(4) {
        let p = &temp[j - 4..=j + 4];
        avg[j] = sum(p) / 9.0;
        let squared = std::array::from_fn::<_, 9, _>(|k| {
            let d = p[k] - avg[j];
            d * d
        });
        dev[j] = sum(&squared).max(0.001);
    }
}

fn high_pass_at(j: usize, work: &[Vec<f32>; 3]) -> f32 {
    let [_, avg, dev] = work;
    let (l, r) = (j - 1, j + 1);
    avg[l] + (avg[r] - avg[l]) * dev[l] / (dev[l] + dev[r])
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
    if w <= 8 || h <= 8 {
        bayerborder_demosaic(w, h, 4, raw, red, green, blue, filter);
        return;
    }
    let mut directions = vec![0.0f32; w * h];
    let mut work = std::array::from_fn(|_| vec![0.0; w.max(h)]);
    // Match the single-worker oracle: eight-column blocks group the sum
    // into pairs, but the remaining columns use a left-to-right sum.
    for col in 0..w {
        high_pass_line(h, |row| raw[row * w + col], col < w / 8 * 8, &mut work);
        for row in 5..h.saturating_sub(5) {
            directions[row * w + col] = high_pass_at(row, &work);
        }
    }
    // Reset the zero padding before reusing the workspace across rows.
    work[0].fill(0.0);
    for row in 0..h {
        high_pass_line(w, |col| raw[row * w + col], true, &mut work);
        for col in 5..w.saturating_sub(5) {
            let i = row * w + col;
            let x = high_pass_at(col, &work);
            let y = directions[i];
            directions[i] = if y < 0.8 * x {
                2.0
            } else if x < 0.8 * y {
                1.0
            } else {
                0.0
            };
        }
    }

    let v = w as isize;
    for row in 3..h - 3 {
        for col in 3..w - 3 {
            let i = row * w + col;
            let pix = |offset: isize| raw[(i as isize + offset) as usize];
            if fc(filter, row, col) == 1 {
                green[i] = raw[i];
                continue;
            }
            let estimate = |step: isize, perpendicular: isize| {
                let dx = 0.001 + (pix(step) - pix(-step)).abs();
                let d1 = (pix(3 * step) - pix(step)).abs();
                let d2 = (pix(2 * step) - pix(0)).abs();
                let d3 = (pix(2 * step - perpendicular) - pix(-perpendicular)).abs();
                let d4 = (pix(2 * step + perpendicular) - pix(perpendicular)).abs();
                let weight = 1.0 / (dx + (d1 + d2) + (d3 + d4) * 0.5);
                (weight, weight * (pix(step) - pix(2 * step) * 0.5))
            };
            let delta = match directions[i] {
                1.0 => {
                    let (e2, g2) = estimate(1, v);
                    let (e4, g4) = estimate(-1, v);
                    (g2 + g4) / (e2 + e4)
                }
                2.0 => {
                    let (e1, g1) = estimate(-v, 1);
                    let (e3, g3) = estimate(v, 1);
                    (g1 + g3) / (e1 + e3)
                }
                _ => {
                    let (e1, g1) = estimate(-v, 1);
                    let (e2, g2) = estimate(1, v);
                    let (e3, g3) = estimate(v, 1);
                    let (e4, g4) = estimate(-1, v);
                    ((g1 + g2) + (g3 + g4)) / (e1 + e2 + e3 + e4)
                }
            };
            green[i] = raw[i] * 0.5 + delta;
        }
    }

    for row in 4..h - 4 {
        let (along, across) = if fc(filter, row, 0) == 2 || fc(filter, row, 1) == 2 {
            (&mut *blue, &mut *red)
        } else {
            (&mut *red, &mut *blue)
        };
        for col in 4..w - 4 {
            let i = row * w + col;
            let pair = |a: usize, b: usize| raw[a] - green[a] + raw[b] - green[b];
            if fc(filter, row, col) == 1 {
                along[i] = green[i] + pair(i - 1, i + 1) * 0.5;
                across[i] = green[i] + pair(i - w, i + w) * 0.5;
            } else {
                along[i] = raw[i];
                across[i] =
                    green[i] + (pair(i - w - 1, i + w - 1) + pair(i - w + 1, i + w + 1)) * 0.25;
            }
        }
    }
    bayerborder_demosaic(w, h, 4, raw, red, green, blue, filter);
}
