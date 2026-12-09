// SPDX-License-Identifier: GPL-3.0-or-later
// Candidate selection follows the Gaussian/local-peak stages in Siril
// src/algos/star_finder.c. Copyright (C) 2005-2011 Francois Meyer;
// (C) 2012-2021 team free-astro. The axis-aligned PSF model follows
// src/algos/PSF.c, with a Rust least-squares solver.

use crate::{
    fits::FitsImage,
    normalization::{histogram_median, noise},
    registration_geometry::{self as geometry, Matrix, Point, Transform},
};
use std::{collections::BTreeMap, io};

#[derive(Clone, Copy, Debug)]
pub(crate) struct Star {
    pub x: f64,
    pub y: f64,
    pub flux: f64,
    pub fwhm_x: f64,
    pub fwhm_y: f64,
}

pub(crate) fn detect(image: &FitsImage, layer: usize) -> io::Result<Vec<Star>> {
    let w = image.width() as usize;
    let h = image.height() as usize;
    let plane = image.plane(layer).ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            "registration channel is absent",
        )
    })?;
    if w < 9 || h < 9 {
        return Ok(Vec::new());
    }
    let mut field = reserved(plane.len(), 0.0_f32)?;
    let mut smooth = reserved(plane.len(), 0.0_f32)?;
    // Reflect-101: use the adjacent interior samples outside the image.
    let reflect = |p: isize, len: usize| {
        let period = 2 * len as isize - 2;
        let p = p.rem_euclid(period);
        p.min(period - p) as usize
    };
    // GaussianBlur chooses round(8*sigma+1) for the extracted floating layer.
    const R: isize = 12;
    let mut kernel = [0.0_f64; 25];
    for (i, weight) in kernel.iter_mut().enumerate() {
        let d = i as f64 - R as f64;
        *weight = (-d * d / 18.0).exp();
    }
    let weight_sum: f64 = kernel.iter().sum();
    let kernel = kernel.map(|v| (v / weight_sum) as f32);
    let convert = |v: f64| {
        if v.is_finite() {
            (v + if image.signed_short() { 32768.0 } else { 0.0 }) as f32
        } else {
            0.0
        }
    };
    let read = |x: usize, y: usize| convert(plane[y * w + x]);
    for y in 0..h {
        for x in 0..w {
            field[y * w + x] = kernel
                .iter()
                .enumerate()
                .map(|(i, &a)| a * read(reflect(x as isize + i as isize - R, w), y))
                .sum();
        }
    }
    for y in 0..h {
        for x in 0..w {
            smooth[y * w + x] = kernel[R as usize] * field[y * w + x];
            for i in 1..=R {
                smooth[y * w + x] += kernel[(R + i) as usize]
                    * (field[reflect(y as isize - i, h) * w + x]
                        + field[reflect(y as isize + i, h) * w + x]);
            }
        }
    }
    drop(field);
    let norm = match image.bitpix() {
        8 => 255.0,
        16 => 65535.0,
        _ => 1.0,
    };
    let mut samples = Vec::new();
    samples
        .try_reserve_exact(plane.len())
        .map_err(io::Error::other)?;
    samples.extend(
        plane
            .iter()
            .copied()
            .map(convert)
            .filter(|&p| p != 0.0)
            .map(|p| p / norm),
    );
    let background = histogram_median(&samples, &mut Vec::new()) * norm;
    drop(samples);
    let contrast = 5.0 * noise(plane, w, convert);
    let threshold = (f64::from(background) + contrast) as f32;
    let radius = 10.min((w.min(h) - 1) / 2);
    let mut candidates = Vec::new();
    // Walk from the top row as in peaker(). Ties favor the peak first in
    // this traversal. Once a maximum is found, skip its right-hand radius.
    for y in (radius..h - radius).rev() {
        let mut x = radius;
        while x < w - radius {
            let cx = x;
            x += 1;
            let p = smooth[y * w + cx];
            if p <= threshold || p >= norm {
                continue;
            }
            let mut neighbors = 0.0_f64;
            let strongest = (y - radius..=y + radius).rev().all(|yy| {
                (cx - radius..=cx + radius).all(|xx| {
                    if (yy, xx) == (y, cx) {
                        return true;
                    }
                    let q = smooth[yy * w + xx];
                    neighbors += f64::from(q);
                    q < p || (q == p && (yy < y || (yy == y && xx > cx)))
                })
            });
            if !strongest {
                continue;
            }
            x += radius;
            let mut inner = 0.0_f64;
            let all_high = (y - 1..=y + 1).rev().all(|yy| {
                (cx - 1..=cx + 1).all(|xx| {
                    if (yy, xx) == (y, cx) {
                        return true;
                    }
                    let q = smooth[yy * w + xx];
                    inner += f64::from(q);
                    q > threshold
                })
            });
            if !all_high {
                continue;
            }
            let outer = (neighbors - inner) / (((2 * radius + 1).pow(2) - 9) as f64);
            let signal = (inner + f64::from(p)) / 9.0;
            if signal - outer > contrast {
                candidates.push((cx, y, outer as f32, signal as f32));
                if candidates.len() == 100_000 {
                    break;
                }
            }
        }
        if candidates.len() == 100_000 {
            break;
        }
    }
    candidates.sort_by(|a, b| b.3.total_cmp(&a.3));
    let mut stars = Vec::new();
    let zero = if image.signed_short() { 32768.0 } else { 0.0 };
    for (x, y, background, _) in candidates {
        if let Some(mut star) = fit_star(plane, w, x, y, radius, f64::from(background), zero) {
            (star.x, star.y) = matching_point((star.x, star.y), h);
            stars.push(star);
            if stars.len() == 2000 {
                break;
            }
        }
    }
    stars.sort_by(|a, b| b.flux.total_cmp(&a.flux));
    stars.truncate(2000);
    Ok(stars)
}

// cvCalculH passes top-down PSF coordinates as Point2f (Point3f for
// shift). Round in that coordinate system, then return to FITS order.
// Rounding Y after converting back changes the 1/32-pixel warp lookup.
fn matching_point((x, y): Point, height: usize) -> Point {
    let last_row = (height - 1) as f64;
    (
        f64::from(x as f32),
        last_row - f64::from((last_row - y) as f32),
    )
}

#[cfg(test)]
mod tests {
    use super::matching_point;

    #[test]
    fn trial_residual_norm_distinguishes_large_and_unordered_steps() {
        let norm = |v: &[f64]| super::residual_norm(v.iter().copied());
        assert_eq!(norm(&[0., -3., 4.]), 5.);
        assert_eq!(norm(&[1e300]), 1e300);
        assert_eq!(norm(&[f64::INFINITY, 1.]), f64::INFINITY);
        assert!(norm(&[f64::INFINITY, f64::INFINITY]).is_nan());
    }

    #[test]
    fn registration_rounds_star_centers_in_top_down_coordinates() {
        let (x, y) = (142.59008037372007, 89.38996009214989);
        let point = matching_point((x, y), 640);
        assert_eq!(point, (142.590087890625, 89.38995361328125));
        assert_ne!(point.1, f64::from(y as f32));
    }
}

// Axis-aligned PSF window and initialization from Siril's PSF.c. X is
// the matrix row and display Y is the column, both with 1-based coordinates.
fn fit_star(
    plane: &[f64],
    w: usize,
    x: usize,
    y: usize,
    radius: usize,
    background: f64,
    zero: f64,
) -> Option<Star> {
    let n = radius * 2;
    let at = |i: usize, j: usize| plane[(y + radius - j) * w + x - radius + i] + zero;
    let mut samples = Vec::with_capacity(n * n);
    let (mut mi, mut mj, mut maximum) = (0, 0, f64::NEG_INFINITY);
    for i in 0..n {
        for j in 0..n {
            let value = at(i, j);
            if !value.is_finite() {
                return None;
            }
            samples.push(((j + 1) as f64, (i + 1) as f64, value));
            let mut neighbor = [0.0; 8];
            let mut count = 0;
            for row in i.saturating_sub(1)..=(i + 1).min(n - 1) {
                for col in j.saturating_sub(1)..=(j + 1).min(n - 1) {
                    if (row, col) != (i, j) {
                        neighbor[count] = at(row, col);
                        count += 1;
                    }
                }
            }
            neighbor[..count].sort_unstable_by(f64::total_cmp);
            let median = 0.5 * (neighbor[(count - 1) / 2] + neighbor[count / 2]);
            if median > maximum {
                (mi, mj, maximum) = (i, j, median);
            }
        }
    }
    let half = (at(mi, mj) - background) / 2.0;
    let span = |mut a: usize, sample: &dyn Fn(usize) -> f64| {
        let mut b = a;
        while a > 0 && sample(a) - background > half {
            a -= 1;
        }
        while b + 1 < n && sample(b) - background > half {
            b += 1;
        }
        let width = (b - a) as f64;
        (
            (a + b + 2) as f64 / 2.0,
            (width * width / 4.0 / std::f64::consts::LN_2).trunc(),
        )
    };
    let (cx, sx) = span(mj, &|j| at(mi, j));
    let (cy, sy) = span(mi, &|i| at(i, mj));
    if sx == 0.0 || sy == 0.0 {
        return None;
    }
    let [bg, _, cx, cy, sx, sy] = gaussian_fit(&samples, [background, maximum, cx, cy, sx, sy])?;
    let fwhm_x = (sx.max(sy) / 2.0).sqrt() * 2.0 * (std::f64::consts::LN_2 * 2.0).sqrt();
    let fwhm_y = (sx.min(sy) / 2.0).sqrt() * 2.0 * (std::f64::consts::LN_2 * 2.0).sqrt();
    let flux = samples.iter().fold(1.0, |sum, v| sum + (v.2 - bg));
    if !(cx > 0.0
        && cy > 0.0
        && sx > 0.0
        && sy > 0.0
        && flux > 0.0
        && fwhm_y / fwhm_x >= 0.5
        && fwhm_x <= n as f64)
    {
        return None;
    }
    Some(Star {
        x: (x - radius) as f64 + cx - 1.0,
        y: (y + radius) as f64 - cy + 1.0,
        flux,
        fwhm_x,
        fwhm_y,
    })
}

// Scaled sum of squares in the order used by GSL 2.6's CBLAS dnrm2.
// In particular one infinite component gives infinity, but a second gives
// an unordered norm (inf/inf). This only affects retries, never output pixels.
fn residual_norm(values: impl Iterator<Item = f64>) -> f64 {
    let (mut scale, mut sum) = (0.0, 1.0);
    for v in values.map(f64::abs).filter(|&v| v != 0.0) {
        if scale < v {
            sum = 1.0 + sum * (scale / v).powi(2);
            scale = v;
        } else {
            sum += (v / scale).powi(2);
        }
    }
    scale * sum.sqrt()
}

// Scaled Levenberg–Marquardt iterations following the MINPACK trust-region
// rules used by GSL lmsder. The six-parameter subproblem is solved here in
// scaled normal coordinates; this is not a call to GSL or Siril.
fn gaussian_fit(samples: &[(f64, f64, f64)], mut p: [f64; 6]) -> Option<[f64; 6]> {
    let model = |[bg, amp, cx, cy, sx, sy]: [f64; 6], x: f64, y: f64, value: f64| {
        let (x, y) = (x - cx, y - cy);
        let (xx, yy) = (x * x, y * y);
        let g = (-(xx / sx + yy / sy)).exp();
        let w = amp * g;
        (
            bg + w - value,
            [
                1.0,
                g,
                w * 2.0 * x / sx,
                w * 2.0 * y / sy,
                w * xx / (sx * sx),
                w * yy / (sy * sy),
            ],
        )
    };
    let norm = |v: [f64; 6]| v.iter().map(|x| x * x).sum::<f64>().sqrt();
    let dot = |a: [f64; 6], b: [f64; 6]| a.iter().zip(b).map(|(&x, y)| x * y).sum::<f64>();
    let mut scale = [0.0_f64; 6];
    let (mut delta, mut par) = (0.0, 0.0_f64);
    for iteration in 0..10 {
        let mut jtj = [[0.0; 6]; 6];
        let mut gradient = [0.0; 6];
        let mut cost = 0.0;
        for &(x, y, value) in samples {
            let (residual, j) = model(p, x, y, value);
            cost += residual * residual;
            for r in 0..6 {
                gradient[r] -= residual * j[r];
                for c in 0..=r {
                    jtj[r][c] += j[r] * j[c];
                }
            }
        }
        if cost <= 0.0 || !cost.is_finite() {
            break;
        }
        for i in 0..6 {
            let column = jtj[i][i].sqrt();
            scale[i] = scale[i].max(if column > 0.0 { column } else { 1.0 });
        }
        let normal: [[f64; 6]; 6] = std::array::from_fn(|i| {
            std::array::from_fn(|j| (jtj[i.max(j)][i.min(j)] / scale[i]) / scale[j])
        });
        let rhs = std::array::from_fn(|i| gradient[i] / scale[i]);
        let solve = |damping: f64, rhs: [f64; 6]| {
            solve_normal(std::array::from_fn(|i| {
                std::array::from_fn(|j| {
                    if j == 6 {
                        rhs[i]
                    } else {
                        normal[i][j] + if i == j { damping } else { 0.0 }
                    }
                })
            }))
        };
        let xnorm = norm(std::array::from_fn(|i| p[i] * scale[i]));
        if iteration == 0 {
            delta = if xnorm > 0.0 { 100.0 * xnorm } else { 100.0 };
        }
        let gnorm = norm(rhs);
        let mut accepted = false;
        for _ in 0..10 {
            let newton = solve(0.0, rhs);
            let gn = newton.map_or(f64::INFINITY, norm);
            let mut step = if gn <= 1.1 * delta {
                par = 0.0;
                newton?
            } else {
                let lower = newton
                    .and_then(|v| {
                        let direction = v.map(|a| a / gn);
                        let slope = dot(direction, solve(0.0, direction)?);
                        (slope > 0.0).then_some((gn - delta) / (delta * slope))
                    })
                    .unwrap_or(0.0);
                let mut lower = lower.max(0.0);
                let mut upper = (gnorm / delta).max(f64::MIN_POSITIVE);
                par = par.max(lower).min(upper);
                if par == 0.0 {
                    par = gnorm / gn;
                }
                let mut step = [0.; 6];
                let mut previous = gn - delta;
                for _ in 0..10 {
                    if par == 0.0 {
                        par = (0.001 * upper).max(f64::MIN_POSITIVE);
                    }
                    step = solve(par, rhs)?;
                    let length = norm(step);
                    let err = length - delta;
                    if err.abs() <= 0.1 * delta
                        || (lower == 0.0 && err <= previous && previous < 0.0)
                    {
                        break;
                    }
                    if err > 0.0 {
                        lower = lower.max(par);
                    } else {
                        upper = upper.min(par);
                    }
                    let direction = step.map(|v| v / length);
                    let slope = dot(direction, solve(par, direction)?);
                    if slope <= 0.0 {
                        break;
                    }
                    previous = err;
                    let proposed = (par + err / (delta * slope)).max(lower);
                    if proposed == par {
                        break;
                    }
                    par = proposed;
                }
                step
            };
            let length = norm(step);
            if iteration == 0 {
                delta = delta.min(length);
            }
            let jstep = std::array::from_fn(|i| dot(normal[i], step));
            let t1 = dot(step, jstep).max(0.0) / cost;
            let t2 = par * length * length / cost;
            let predicted = t1 + 2.0 * t2;
            for i in 0..6 {
                step[i] /= scale[i];
            }
            let next = std::array::from_fn(|i| p[i] + step[i]);
            let trial = residual_norm(samples.iter().map(|&(x, y, v)| model(next, x, y, v).0));
            let current = cost.sqrt();
            // GSL's tests are not complements: an unordered norm rejects the
            // step but does not force the tenfold trust-region contraction.
            let oversized_trial = 0.1 * trial >= current;
            let actual = if 0.1 * trial < current {
                1.0 - (trial / current).powi(2)
            } else {
                -1.0
            };
            let ratio = if predicted > 0.0 {
                actual / predicted
            } else {
                0.0
            };
            if ratio > 0.25 {
                if par == 0.0 || ratio >= 0.75 {
                    delta = 2.0 * length;
                    par *= 0.5;
                }
            } else {
                let d = -(t1 + t2);
                // MINPACK forces a 1/10 contraction when the trial
                // residual norm grows by a factor of ten or more.
                let factor = if oversized_trial {
                    0.1
                } else if actual >= 0.0 {
                    0.5
                } else {
                    (0.5 * d / (d + 0.5 * actual)).max(0.1)
                };
                delta = factor * delta.min(10.0 * length);
                par /= factor;
            }
            if ratio >= 0.0001 {
                p = next;
                if step
                    .iter()
                    .zip(p)
                    .all(|(&d, v)| d.abs() < 1e-4 * (1.0 + v.abs()))
                {
                    return Some(p);
                }
                accepted = true;
                break;
            }
            if delta <= f64::EPSILON * xnorm || !delta.is_finite() {
                return Some(p);
            }
        }
        if !accepted {
            break;
        }
    }
    p.iter().all(|x| x.is_finite()).then_some(p)
}

fn solve_normal(mut a: [[f64; 7]; 6]) -> Option<[f64; 6]> {
    for col in 0..6 {
        let pivot = (col..6).max_by(|&i, &j| a[i][col].abs().total_cmp(&a[j][col].abs()))?;
        a.swap(col, pivot);
        let divisor = a[col][col];
        if !divisor.is_finite() || divisor.abs() < 1e-16 {
            return None;
        }
        for value in &mut a[col][col..] {
            *value /= divisor;
        }
        let pivot_row = a[col];
        for (r, row) in a.iter_mut().enumerate() {
            if r != col {
                let factor = row[col];
                for c in col..7 {
                    row[c] -= factor * pivot_row[c];
                }
            }
        }
    }
    Some(a.map(|row| row[6]))
}

// Translation-specific consensus: independently vote for pair offsets, then
// enforce one-to-one associations and refine the best translation on inliers.
pub(crate) fn translation(
    reference: &[Star],
    current: &[Star],
    minimum: usize,
) -> Option<(f64, f64, usize)> {
    let mut votes = BTreeMap::<(i64, i64), (usize, f64, f64)>::new();
    let brightest = minimum.saturating_mul(2).clamp(100, 300);
    for a in reference.iter().take(brightest) {
        for b in current.iter().take(brightest) {
            let (dx, dy) = (a.x - b.x, a.y - b.y);
            let cell = ((dx / 2.0).round() as i64, (dy / 2.0).round() as i64);
            let entry = votes.entry(cell).or_default();
            entry.0 += 1;
            entry.1 += dx;
            entry.2 += dy;
        }
    }
    let mut ranked: Vec<_> = votes.into_values().collect();
    ranked.sort_by_key(|e| std::cmp::Reverse(e.0));
    let mut grid = BTreeMap::<(i64, i64), Vec<usize>>::new();
    for (i, a) in reference.iter().enumerate() {
        grid.entry(bucket(a.x, a.y)).or_default().push(i);
    }
    let mut best = None;
    let mut score = (0, f64::INFINITY);
    for &(count, x, y) in ranked.iter().take(24) {
        let mut shift = (x / count as f64, y / count as f64);
        let initial = pairs(
            Matrix::shift(shift.0, shift.1),
            reference,
            current,
            &grid,
            5.0,
        );
        let mut match_count = 0;
        let mut rms = f64::INFINITY;
        for radius in [2.0, 1.25, 1.0] {
            let matched = pairs(
                Matrix::shift(shift.0, shift.1),
                reference,
                current,
                &grid,
                radius,
            );
            match_count = matched.len();
            if match_count < minimum {
                break;
            }
            let (mut sx, mut sy, mut err) = (0.0, 0.0, 0.0);
            for (i, j, d) in matched {
                sx += reference[i].x - current[j].x;
                sy += reference[i].y - current[j].y;
                err += d;
            }
            shift = (sx / match_count as f64, sy / match_count as f64);
            rms = err / match_count as f64;
        }
        if match_count < minimum || match_count * 10 < initial.len() * 3 {
            continue;
        }
        if match_count > score.0 || (match_count == score.0 && rms < score.1) {
            score = (match_count, rms);
            best = Some((shift.0, shift.1, match_count));
        }
    }
    best
}

type Grid = BTreeMap<(i64, i64), Vec<usize>>;

struct Triangle {
    order: [usize; 3],
    shape: Point,
    length: f64,
}

fn triangles(stars: &[Star]) -> Vec<Triangle> {
    let mut result = Vec::new();
    let n = stars.len().min(28);
    let point = |a: usize| (stars[a].x, stars[a].y);
    let dist = |a, b| {
        let (x, y) = point(a);
        let (u, v) = point(b);
        (x - u).hypot(y - v)
    };
    for a in 0..n {
        for b in a + 1..n {
            for c in b + 1..n {
                let mut sides = [(dist(b, c), a), (dist(a, c), b), (dist(a, b), c)];
                sides.sort_by(|a, b| a.0.total_cmp(&b.0));
                let [(s, i), (m, j), (l, k)] = sides;
                if s < 10.0 || (s + m) / l < 1.06 || (m - s) / l < 0.02 || (l - m) / l < 0.02 {
                    continue;
                }
                result.push(Triangle {
                    order: [i, j, k],
                    shape: (s / l, m / l),
                    length: l,
                });
            }
        }
    }
    result
}

/// Triangle-space matching, then one-to-one associations and a fit on the
/// inliers. The implementation does not use the legacy C matcher.
pub(crate) fn global_transform(
    reference: &[Star],
    current: &[Star],
    model: Transform,
    minimum: usize,
    height: u32,
) -> Option<(Matrix, usize)> {
    if reference.len().min(current.len()) < minimum {
        return None;
    }
    if model == Transform::Shift {
        return translation(reference, current, minimum).map(|(x, y, n)| (Matrix::shift(x, y), n));
    }
    // Register both catalogs with the same brightness cutoff count, as
    // global.c passes min(target_count, reference_count) to the matcher.
    let n = reference.len().min(current.len());
    let reference = &reference[..n];
    let current = &current[..n];
    let r_tri = triangles(reference);
    let c_tri = triangles(current);
    let bucket_shape = |(x, y): Point| ((x / 0.025).floor() as i64, (y / 0.025).floor() as i64);
    let mut groups = Grid::new();
    for (i, t) in r_tri.iter().enumerate() {
        groups.entry(bucket_shape(t.shape)).or_default().push(i);
    }
    let mut vote = [[0_u32; 28]; 28];
    let mut candidates = Vec::new();
    for (j, b) in c_tri.iter().enumerate() {
        let (p, q) = bucket_shape(b.shape);
        for y in q - 2..=q + 2 {
            for x in p - 2..=p + 2 {
                for &i in groups.get(&(x, y)).into_iter().flatten() {
                    let a = &r_tri[i];
                    let distance = (a.shape.0 - b.shape.0).hypot(a.shape.1 - b.shape.1);
                    if distance > 0.05 || !(0.5..=2.0).contains(&(a.length / b.length)) {
                        continue;
                    }
                    for (r, c) in a.order.into_iter().zip(b.order) {
                        vote[r][c] += 1;
                    }
                    candidates.push((i, j, distance));
                }
            }
        }
    }
    let score = |(i, j, _): (usize, usize, f64)| -> u32 {
        let mut votes =
            std::array::from_fn::<_, 3, _>(|k| vote[r_tri[i].order[k]][c_tri[j].order[k]]);
        votes.sort_unstable();
        votes[0] * 4 + votes[1] * 2 + votes[2]
    };
    let ranked = |a: &(usize, usize, f64), b: &(usize, usize, f64)| {
        score(*b)
            .cmp(&score(*a))
            .then(a.2.total_cmp(&b.2))
            .then(a.0.cmp(&b.0))
            .then(a.1.cmp(&b.1))
    };
    if candidates.len() > 2000 {
        candidates.select_nth_unstable_by(2000, ranked);
        candidates.truncate(2000);
    }
    candidates.sort_unstable_by(ranked);
    let mut grid = Grid::new();
    for (i, star) in reference.iter().enumerate() {
        grid.entry(bucket(star.x, star.y)).or_default().push(i);
    }
    let to_points = |r: usize, c: usize| {
        (
            (current[c].x, current[c].y),
            (reference[r].x, reference[r].y),
        )
    };
    let mut tested = std::collections::BTreeSet::new();
    let mut best = None;
    let mut best_score = (0, f64::INFINITY);
    let (max_x, max_y) = current
        .iter()
        .fold((0.0_f64, 0.0_f64), |(x, y), s| (x.max(s.x), y.max(s.y)));
    let far_points = [(0.0, 0.0), (max_x, 0.0), (0.0, max_y)];
    for (i, j, _) in candidates {
        let sample =
            std::array::from_fn::<_, 3, _>(|k| to_points(r_tri[i].order[k], c_tri[j].order[k]));
        let Some(mut m) = geometry::fit(&sample, Transform::Affine) else {
            continue;
        };
        let key = far_points.map(|point| {
            m.apply(point)
                .map(|(x, y)| ((x / 2.0).round() as i64, (y / 2.0).round() as i64))
        });
        if key.iter().any(Option::is_none) || !tested.insert(key) {
            continue;
        }
        if tested.len() > 160 {
            break;
        }
        let initial = pairs(m, reference, current, &grid, 5.0);
        if initial.len() < minimum {
            continue;
        }
        let num_initial = initial.len();
        let mut matching = initial;
        for radius in [3.0, 1.5, 1.0] {
            let p = matching
                .iter()
                .map(|&(a, b, _)| to_points(a, b))
                .collect::<Vec<_>>();
            let Some(fitted) = geometry::fit(&p, model) else {
                matching.clear();
                break;
            };
            m = fitted;
            matching = pairs(m, reference, current, &grid, radius);
        }
        if matching.len() < minimum
            || (model == Transform::Affine && matching.len() * 10 < num_initial * 3)
        {
            continue;
        }
        let err = matching.iter().map(|v| v.2).sum::<f64>() / matching.len() as f64;
        if matching.len() > best_score.0 || (matching.len() == best_score.0 && err < best_score.1) {
            let p = matching
                .iter()
                .map(|&(a, b, _)| to_points(a, b))
                .collect::<Vec<_>>();
            if let Some(fitted) = geometry::fit(&p, model) {
                best_score = (matching.len(), err);
                best = Some((fitted, matching.len()));
            }
        }
    }
    if model != Transform::Homography {
        return best;
    }
    let (seed, _) = best?;
    // match.c refines a linear registration before making the final match
    // list. Do not use a projective seed for that last neighborhood lookup.
    let initial = nearest_candidates(seed, reference, current, &grid, 5.0);
    let points = initial
        .iter()
        .map(|&(a, b, _)| to_points(a, b))
        .collect::<Vec<_>>();
    let linear = refine_linear_seed(&points).unwrap_or(seed);
    let mut matching = nearest_candidates(linear, reference, current, &grid, 5.0);
    matching.sort_unstable_by_key(|&(r, _, _)| r);
    let matched: Vec<_> = matching.iter().map(|&(r, c, _)| to_points(r, c)).collect();
    let (homography, count) = geometry::robust_homography(&matched, f64::from(height - 1))?;
    (count >= minimum).then_some((homography, count))
}

fn bucket(x: f64, y: f64) -> (i64, i64) {
    ((x / 5.0).floor() as i64, (y / 5.0).floor() as i64)
}

// atRecalcTrans fits a linear model, rejecting pairs more than ten
// times the 35th-percentile distance (squared distances in iter_trans).
fn refine_linear_seed(points: &[(Point, Point)]) -> Option<Matrix> {
    let mut active = points.to_vec();
    for _ in 0..5 {
        let model = geometry::fit_full_affine(&active)?;
        let mut errors: Vec<f64> = active
            .iter()
            .map(|&(a, b)| {
                model.apply(a).map_or(f64::INFINITY, |(x, y)| {
                    (x - b.0).powi(2) + (y - b.1).powi(2)
                })
            })
            .collect();
        let index = (errors.len() as f64 * 0.35) as usize;
        let sigma = *errors.select_nth_unstable_by(index, f64::total_cmp).1;
        let prior = active.len();
        active.retain(|&(a, b)| {
            model.apply(a).is_some_and(|(x, y)| {
                (x - b.0).powi(2) + (y - b.1).powi(2) <= (10.0 * sigma).min(2500.0)
            })
        });
        if active.len() < 3 || active.len() == prior {
            return Some(model);
        }
    }
    geometry::fit_full_affine(&active)
}

// match_arrays_slow first keeps the nearest reference for each target,
// then resolves multiple targets for the same reference. A losing target
// does not get assigned its second choice.
fn nearest_candidates(
    matrix: Matrix,
    reference: &[Star],
    current: &[Star],
    grid: &Grid,
    radius: f64,
) -> Vec<(usize, usize, f64)> {
    let mut edges = candidate_edges(matrix, reference, current, grid, radius);
    edges.sort_by(|a, b| a.2.total_cmp(&b.2).then(a.0.cmp(&b.0)).then(a.1.cmp(&b.1)));
    let mut seen_c = vec![false; current.len()];
    edges.retain(|&(_, c, _)| !std::mem::replace(&mut seen_c[c], true));
    let mut seen_r = vec![false; reference.len()];
    edges.retain(|&(r, _, _)| !std::mem::replace(&mut seen_r[r], true));
    edges
}

fn candidate_edges(
    matrix: Matrix,
    reference: &[Star],
    current: &[Star],
    grid: &BTreeMap<(i64, i64), Vec<usize>>,
    radius: f64,
) -> Vec<(usize, usize, f64)> {
    let mut edges = Vec::new();
    for (j, star) in current.iter().enumerate() {
        let Some((x, y)) = matrix.apply((star.x, star.y)) else {
            continue;
        };
        let (bx, by) = bucket(x, y);
        let range = (radius / 5.0).ceil() as i64;
        for yy in by.saturating_sub(range)..=by.saturating_add(range) {
            for xx in bx.saturating_sub(range)..=bx.saturating_add(range) {
                if let Some(stars) = grid.get(&(xx, yy)) {
                    for &i in stars {
                        let d = (reference[i].x - x).powi(2) + (reference[i].y - y).powi(2);
                        if d < radius * radius {
                            edges.push((i, j, d));
                        }
                    }
                }
            }
        }
    }
    edges
}

fn pairs(
    matrix: Matrix,
    reference: &[Star],
    current: &[Star],
    grid: &Grid,
    radius: f64,
) -> Vec<(usize, usize, f64)> {
    let mut edges = candidate_edges(matrix, reference, current, grid, radius);
    edges.sort_by(|a, b| a.2.total_cmp(&b.2));
    let mut seen_a = vec![false; reference.len()];
    let mut seen_b = vec![false; current.len()];
    edges.retain(|&(i, j, _)| {
        if seen_a[i] || seen_b[j] {
            return false;
        }
        seen_a[i] = true;
        seen_b[j] = true;
        true
    });
    edges
}

fn reserved<T: Clone>(count: usize, value: T) -> io::Result<Vec<T>> {
    let mut result = Vec::new();
    result.try_reserve_exact(count).map_err(io::Error::other)?;
    result.resize(count, value);
    Ok(result)
}
