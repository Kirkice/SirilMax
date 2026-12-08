// SPDX-License-Identifier: GPL-3.0-or-later
// Candidate selection follows the Gaussian/local-peak stages in Siril
// src/algos/star_finder.c. Copyright (C) 2005-2011 Francois Meyer;
// (C) 2012-2021 team free-astro. The axis-aligned PSF model follows
// src/algos/PSF.c, with a Rust least-squares solver.

use crate::{
    fits::FitsImage,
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
    let mut kernel = [0.0_f32; 19];
    for (i, weight) in kernel.iter_mut().enumerate() {
        let d = i as f32 - 9.0;
        *weight = (-d * d / 18.0).exp();
    }
    let weight_sum: f32 = kernel.iter().sum();
    kernel.iter_mut().for_each(|v| *v /= weight_sum);
    let read = |x: usize, y: usize| {
        let v = plane[y * w + x];
        if v.is_finite() { v as f32 } else { 0.0 }
    };
    for y in 0..h {
        for x in 0..w {
            field[y * w + x] = kernel
                .iter()
                .enumerate()
                .map(|(i, &a)| a * read(reflect(x as isize + i as isize - 9, w), y))
                .sum();
        }
    }
    let mut peak = 0.0_f32;
    for y in 0..h {
        for x in 0..w {
            let v: f32 = kernel
                .iter()
                .enumerate()
                .map(|(i, &a)| a * field[reflect(y as isize + i as isize - 9, h) * w + x])
                .sum();
            peak = peak.max(v);
            smooth[y * w + x] = v;
        }
    }
    drop(field);
    let stride = plane.len().div_ceil(16_384);
    let mut samples: Vec<f32> = plane
        .iter()
        .step_by(stride)
        .filter(|p| p.is_finite())
        .map(|&p| p as f32)
        .collect();
    if samples.is_empty() {
        return Ok(Vec::new());
    }
    let midpoint = samples.len() / 2;
    let background = *samples.select_nth_unstable_by(midpoint, f32::total_cmp).1;
    samples
        .iter_mut()
        .for_each(|v| *v = (*v - background).abs());
    let sigma = *samples.select_nth_unstable_by(midpoint, f32::total_cmp).1 * 1.4826;
    let contrast = (5.0 * sigma)
        .max((peak - background).abs() * 0.001)
        .max(f32::MIN_POSITIVE);
    let threshold = background + contrast;
    let radius = 10.min((w.min(h) - 1) / 2);
    let mut stars = Vec::new();
    for y in radius..h - radius {
        for x in radius..w - radius {
            let p = smooth[y * w + x];
            if p <= threshold {
                continue;
            }
            let strongest = (y - radius..=y + radius).all(|yy| {
                (x - radius..=x + radius).all(|xx| {
                    let q = smooth[yy * w + xx];
                    q < p || (q == p && (yy, xx) >= (y, x))
                })
            });
            if !strongest {
                continue;
            }
            let mut inner = 0.0_f64;
            let mut outer = 0.0_f64;
            let mut n = 0;
            let mut all_high = true;
            for yy in y - radius..=y + radius {
                for xx in x - radius..=x + radius {
                    let q = smooth[yy * w + xx];
                    if yy.abs_diff(y) <= 1 && xx.abs_diff(x) <= 1 {
                        inner += f64::from(q);
                        all_high &= q > threshold;
                    } else {
                        outer += f64::from(q);
                        n += 1;
                    }
                }
            }
            if !all_high || inner / 9.0 - outer / f64::from(n) <= f64::from(contrast) {
                continue;
            }
            if let Some(mut star) = fit_star(plane, w, x, y, radius, outer / f64::from(n)) {
                (star.x, star.y) = matching_point((star.x, star.y), h);
                stars.push(star);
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
    fn registration_rounds_star_centers_in_top_down_coordinates() {
        let (x, y) = (142.59008037372007, 89.38996009214989);
        let point = matching_point((x, y), 640);
        assert_eq!(point, (142.590087890625, 89.38995361328125));
        assert_ne!(point.1, f64::from(y as f32));
    }
}

fn fit_star(
    plane: &[f64],
    w: usize,
    x: usize,
    y: usize,
    radius: usize,
    background: f64,
) -> Option<Star> {
    let (mut flux, mut sx, mut sy, mut sxx, mut syy) = (0.0, 0.0, 0.0, 0.0, 0.0);
    let mut amplitude = 0.0_f64;
    let mut samples = Vec::with_capacity(4 * radius * radius);
    let radius = radius as isize;
    // The reference extracts a half-open patch in display coordinates.
    // Its Y axis runs opposite to FITS, so the inclusive end flips sides.
    for dy in (1 - radius..=radius).rev() {
        for dx in -radius..radius {
            let index = (y as isize + dy) as usize * w + (x as isize + dx) as usize;
            let pixel = plane[index];
            if !pixel.is_finite() {
                continue;
            }
            let intensity = (pixel - background).max(0.0);
            amplitude = amplitude.max(intensity);
            let (dx, dy) = (dx as f64, dy as f64);
            samples.push((dx, dy, pixel));
            flux += intensity;
            sx += dx * intensity;
            sy += dy * intensity;
            sxx += dx * dx * intensity;
            syy += dy * dy * intensity;
        }
    }
    if !flux.is_finite() || flux <= 0.0 {
        return None;
    }
    let dx = sx / flux;
    let dy = sy / flux;
    let init = [
        background,
        amplitude,
        dx,
        dy,
        (2.0 * (sxx / flux - dx * dx)).max(0.5),
        (2.0 * (syy / flux - dy * dy)).max(0.5),
    ];
    let [_, amplitude, dx, dy, sx, sy] = gaussian_fit(&samples, init, radius as f64)?;
    let fwhm_x = 2.0 * (std::f64::consts::LN_2 * sx.max(sy)).sqrt();
    let fwhm_y = 2.0 * (std::f64::consts::LN_2 * sx.min(sy)).sqrt();
    if fwhm_y < 0.6 || fwhm_y / fwhm_x < 0.5 || fwhm_x > 2.0 * radius as f64 {
        return None;
    }
    // The pinned peaker puts X in matrix rows and Y in columns. Its
    // PSF reads the transpose relative to the detected peak, in top-down
    // coordinates. Swap only the fitted residuals, not the peak coordinates.
    Some(Star {
        x: x as f64 - dy,
        y: y as f64 - dx,
        flux: std::f64::consts::PI * amplitude * (sx * sy).sqrt(),
        fwhm_x,
        fwhm_y,
    })
}

fn gaussian_fit(samples: &[(f64, f64, f64)], mut p: [f64; 6], radius: f64) -> Option<[f64; 6]> {
    if samples.len() <= p.len() {
        return None;
    }
    let cost = |[bg, amp, cx, cy, sx, sy]: [f64; 6]| -> f64 {
        samples
            .iter()
            .map(|&(x, y, v)| {
                let g = (-((x - cx).powi(2) / sx + (y - cy).powi(2) / sy)).exp();
                (bg + amp * g - v).powi(2)
            })
            .sum()
    };
    let mut current = cost(p);
    let mut damping = 0.001;
    for _ in 0..24 {
        let [bg, amp, cx, cy, sx, sy] = p;
        let mut a = [[0.0; 7]; 6];
        for &(x, y, value) in samples {
            let (x, y) = (x - cx, y - cy);
            let g = (-(x * x / sx + y * y / sy)).exp();
            let w = amp * g;
            let j = [
                1.0,
                g,
                2.0 * w * x / sx,
                2.0 * w * y / sy,
                w * (x / sx).powi(2),
                w * (y / sy).powi(2),
            ];
            let residual = value - (bg + w);
            for (r, row) in a.iter_mut().enumerate() {
                for (c, &jc) in j.iter().enumerate() {
                    row[c] += j[r] * jc;
                }
                row[6] += j[r] * residual;
            }
        }
        for (i, row) in a.iter_mut().enumerate() {
            row[i] += damping * row[i].max(1e-12);
        }
        let delta = solve_normal(a)?;
        let next = std::array::from_fn(|i| p[i] + delta[i]);
        if next[1] > 0.0
            && next[2].abs() < radius
            && next[3].abs() < radius
            && next[4] > 0.02
            && next[5] > 0.02
        {
            let trial = cost(next);
            if trial < current {
                let converged = current - trial < 1e-9 * current.max(1.0);
                p = next;
                current = trial;
                damping *= 0.3;
                if converged {
                    break;
                }
                continue;
            }
        }
        damping *= 10.0;
        if damping > 1e10 {
            break;
        }
    }
    current.is_finite().then_some(p)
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
    // The loose triangle matches go to the pinned homography estimator. A
    // tight nearest-neighbor cutoff here would drop valid undersampled PSFs
    // before RANSAC sees them.
    let mut matching = pairs(seed, reference, current, &grid, 5.0);
    matching.sort_unstable_by_key(|&(r, _, _)| r);
    let matched: Vec<_> = matching.iter().map(|&(r, c, _)| to_points(r, c)).collect();
    let (homography, count) = geometry::robust_homography(&matched, f64::from(height - 1))?;
    (count >= minimum).then_some((homography, count))
}

fn bucket(x: f64, y: f64) -> (i64, i64) {
    ((x / 5.0).floor() as i64, (y / 5.0).floor() as i64)
}

fn pairs(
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
                        if d <= radius * radius {
                            edges.push((i, j, d));
                        }
                    }
                }
            }
        }
    }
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
