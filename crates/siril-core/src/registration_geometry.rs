// SPDX-License-Identifier: GPL-3.0-or-later

//! Geometric models used by global star alignment. Coordinates follow FITS
//! storage order (bottom row first) through fitting and inverse sampling.

pub(crate) type Point = (f64, f64);

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Transform {
    Shift,
    Affine,
    #[default]
    Homography,
}

impl Transform {
    pub const ALL: [Self; 3] = [Self::Shift, Self::Affine, Self::Homography];

    pub fn label(self) -> &'static str {
        match self {
            Self::Shift => "Shift",
            Self::Affine => "Affine",
            Self::Homography => "Homography",
        }
    }

    pub(crate) fn min_pairs(self) -> usize {
        if self == Self::Homography { 4 } else { 3 }
    }
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct Matrix([[f64; 3]; 3]);

impl Matrix {
    pub(crate) fn shift(x: f64, y: f64) -> Self {
        Self([[1., 0., x], [0., 1., y], [0., 0., 1.]])
    }

    pub(crate) fn apply(self, (x, y): Point) -> Option<Point> {
        let [[a, b, c], [d, e, f], [g, h, i]] = self.0;
        let z = g * x + h * y + i;
        if z.abs() < 1e-12 {
            return None;
        }
        let point = ((a * x + b * y + c) / z, (d * x + e * y + f) / z);
        (point.0.is_finite() && point.1.is_finite()).then_some(point)
    }

    fn mul(self, right: Self) -> Self {
        Self(std::array::from_fn(|i| {
            std::array::from_fn(|j| (0..3).map(|k| self.0[i][k] * right.0[k][j]).sum())
        }))
    }

    pub(crate) fn inverse(self) -> Option<Self> {
        let [[a, b, c], [d, e, f], [g, h, i]] = self.0;
        let mut adj = [
            [e * i - f * h, c * h - b * i, b * f - c * e],
            [f * g - d * i, a * i - c * g, c * d - a * f],
            [d * h - e * g, b * g - a * h, a * e - b * d],
        ];
        let det = a * adj[0][0] + b * adj[1][0] + c * adj[2][0];
        if !det.is_finite() || det.abs() < 1e-12 {
            return None;
        }
        for cell in adj.iter_mut().flatten() {
            *cell /= det;
        }
        Some(Self(adj))
    }
}

pub(crate) fn fit(pairs: &[(Point, Point)], model: Transform) -> Option<Matrix> {
    if pairs.len() < model.min_pairs() {
        return None;
    }
    if model == Transform::Shift {
        let (dx, dy) = pairs
            .iter()
            .fold((0., 0.), |(x, y), &((u, v), (a, b))| (x + a - u, y + b - v));
        return Some(Matrix::shift(
            dx / pairs.len() as f64,
            dy / pairs.len() as f64,
        ));
    }
    if model == Transform::Affine {
        // Siril calls estimateAffinePartial2D: uniform scale, rotation, and
        // translation, not a general shear or independent axis scales.
        let count = pairs.len() as f64;
        let (x, y, u, v) = pairs
            .iter()
            .fold((0., 0., 0., 0.), |(x, y, u, v), &((a, b), (c, d))| {
                (x + a, y + b, u + c, v + d)
            });
        let (x, y, u, v) = (x / count, y / count, u / count, v / count);
        let (real, imaginary, norm) =
            pairs
                .iter()
                .fold((0., 0., 0.), |(r, i, n), &((a, b), (c, d))| {
                    let (a, b, c, d) = (a - x, b - y, c - u, d - v);
                    (r + a * c + b * d, i + a * d - b * c, n + a * a + b * b)
                });
        if norm <= 1e-12 || !norm.is_finite() {
            return None;
        }
        let (a, b) = (real / norm, imaginary / norm);
        let matrix = Matrix([
            [a, -b, u - a * x + b * y],
            [b, a, v - b * x - a * y],
            [0., 0., 1.],
        ]);
        matrix.inverse()?;
        return Some(matrix);
    }
    // Normalize both point sets before solving the small linear least squares.
    fn normalization(points: impl Iterator<Item = Point> + Clone, count: usize) -> Option<Matrix> {
        let (x, y) = points
            .clone()
            .fold((0., 0.), |(a, b), (x, y)| (a + x, b + y));
        let (x, y) = (x / count as f64, y / count as f64);
        let distance = points.map(|(a, b)| (a - x).hypot(b - y)).sum::<f64>() / count as f64;
        if distance <= 1e-9 || !distance.is_finite() {
            return None;
        }
        let k = std::f64::consts::SQRT_2 / distance;
        Some(Matrix([[k, 0., -k * x], [0., k, -k * y], [0., 0., 1.]]))
    }
    let input = normalization(pairs.iter().map(|pair| pair.0), pairs.len())?;
    let output = normalization(pairs.iter().map(|pair| pair.1), pairs.len())?;
    let n = 8;
    let points = pairs
        .iter()
        .map(|&(src, dst)| Some((input.apply(src)?, output.apply(dst)?)))
        .collect::<Option<Vec<_>>>()?;
    let mut normal = [[0.; 9]; 8];
    for &((x, y), (u, v)) in &points {
        for (coefficients, value) in [
            ([x, y, 1., 0., 0., 0., -u * x, -u * y], u),
            ([0., 0., 0., x, y, 1., -v * x, -v * y], v),
        ] {
            for (i, &a) in coefficients[..n].iter().enumerate() {
                for (j, &b) in coefficients[..n].iter().enumerate() {
                    normal[i][j] += a * b;
                }
                normal[i][n] += a * value;
            }
        }
    }
    let p = refine_homography(&points, solve_projective(normal)?)?;
    let m = output
        .inverse()?
        .mul(Matrix([
            [p[0], p[1], p[2]],
            [p[3], p[4], p[5]],
            [p[6], p[7], 1.],
        ]))
        .mul(input);
    m.inverse()?;
    Some(m)
}

// Richmond's initial matcher fits an unconstrained linear transform.
// This is distinct from the user-visible partial-affine transform.
pub(crate) fn fit_full_affine(points: &[(Point, Point)]) -> Option<Matrix> {
    if points.len() < 3 {
        return None;
    }
    let n = points.len() as f64;
    let [x0, y0, u0, v0] = points
        .iter()
        .fold([0.0; 4], |[x, y, u, v], &((a, b), (c, d))| {
            [x + a, y + b, u + c, v + d]
        })
        .map(|v| v / n);
    let [xx, xy, yy, xu, yu, xv, yv] = points.iter().fold([0.0; 7], |s, &((x, y), (u, v))| {
        let (x, y, u, v) = (x - x0, y - y0, u - u0, v - v0);
        [
            s[0] + x * x,
            s[1] + x * y,
            s[2] + y * y,
            s[3] + x * u,
            s[4] + y * u,
            s[5] + x * v,
            s[6] + y * v,
        ]
    });
    let det = xx * yy - xy * xy;
    if det <= f64::EPSILON || !det.is_finite() {
        return None;
    }
    let (a, b) = ((yy * xu - xy * yu) / det, (xx * yu - xy * xu) / det);
    let (d, e) = ((yy * xv - xy * yv) / det, (xx * yv - xy * xv) / det);
    Some(Matrix([
        [a, b, u0 - a * x0 - b * y0],
        [d, e, v0 - d * x0 - e * y0],
        [0., 0., 1.],
    ]))
}

/// Legacy OpenCV 4.5.1 homography consensus (ptsetreg.cpp/fundam.cpp).
/// Fit points in top-down coordinates as in Siril's cvCalculH.
pub(crate) fn robust_homography(
    pairs: &[(Point, Point)],
    last_row: f64,
) -> Option<(Matrix, usize)> {
    let flip = Matrix([[1., 0., 0.], [0., -1., last_row], [0., 0., 1.]]);
    let to_top = |(x, y): Point| (x, last_row - y);
    let top: Vec<_> = pairs.iter().map(|&(a, b)| (to_top(a), to_top(b))).collect();
    let count = top.len();
    if count <= 4 {
        let h = fit(&top, Transform::Homography)?;
        return Some((flip.mul(h).mul(flip), count));
    }
    // OpenCV's multiply-with-carry RNG is started at u64::MAX per model.
    let mut rng = u64::MAX;
    let mut subset = [0; 4];
    let mut best = Vec::new();
    let mut budget = 2000;
    let mut iteration = 0;
    while iteration < budget {
        iteration += 1;
        let trial = (0..10_000).find_map(|_| {
            for i in 0..4 {
                loop {
                    rng = u64::from(rng as u32) * 4_164_903_690 + (rng >> 32);
                    let index = rng as u32 as usize % count;
                    if !subset[..i].contains(&index) {
                        subset[i] = index;
                        break;
                    }
                }
            }
            let pts = subset.map(|i| top[i]);
            let det = |a: Point, b: Point, c: Point| {
                (b.0 - a.0) * (c.1 - a.1) - (b.1 - a.1) * (c.0 - a.0)
            };
            let mut signs = 0;
            for [i, j, k] in [[0, 1, 2], [1, 2, 3], [0, 2, 3], [0, 1, 3]] {
                let a = det(pts[i].0, pts[j].0, pts[k].0);
                let b = det(pts[i].1, pts[j].1, pts[k].1);
                if a == 0. || b == 0. {
                    return None;
                }
                signs += usize::from(a * b < 0.);
            }
            (signs == 0 || signs == 4).then_some(pts)
        });
        let Some(trial) = trial else { break };
        let Some(h) = fit(&trial, Transform::Homography) else {
            continue;
        };
        let [a, b, c, d, e, f, g, i] = [
            h.0[0][0], h.0[0][1], h.0[0][2], h.0[1][0], h.0[1][1], h.0[1][2], h.0[2][0], h.0[2][1],
        ]
        .map(|v| (v / h.0[2][2]) as f32);
        let inliers: Vec<_> = top
            .iter()
            .copied()
            .filter(|&((x, y), (u, v))| {
                let (x, y, u, v) = (x as f32, y as f32, u as f32, v as f32);
                let inv = 1. / (g * x + i * y + 1.);
                let dx = (a * x + b * y + c) * inv - u;
                let dy = (d * x + e * y + f) * inv - v;
                dx * dx + dy * dy <= 9.0
            })
            .collect();
        if inliers.len() >= 4 && inliers.len() > best.len() {
            let ratio = inliers.len() as f64 / count as f64;
            let n = (0.005_f64.ln() / (1. - ratio.powi(4)).ln()).round_ties_even() as usize;
            budget = budget.min(n);
            best = inliers;
        }
    }
    let h = if best.len() <= 4 {
        fit(&best, Transform::Homography)?
    } else {
        refine_consensus(&best)?
    };
    Some((flip.mul(h).mul(flip), best.len()))
}

// Initialize with the smallest eigenvector of the axis-normalized DLT
// normal matrix (OpenCV 4.5.1, calib3d/fundam.cpp).
fn consensus_dlt(points: &[(Point, Point)]) -> Option<Matrix> {
    let stats = |dst: bool| {
        let p = |(a, b): (Point, Point)| if dst { b } else { a };
        let n = points.len() as f64;
        let (x, y) = points
            .iter()
            .copied()
            .map(p)
            .fold((0., 0.), |(a, b), (x, y)| (a + x, b + y));
        let (x, y) = (x / n, y / n);
        let (h, v) = points
            .iter()
            .copied()
            .map(p)
            .fold((0., 0.), |(a, b), (u, v)| {
                (a + (u - x).abs(), b + (v - y).abs())
            });
        (h > f64::EPSILON && v > f64::EPSILON).then_some((x, y, n / h, n / v))
    };
    let (x0, y0, sx, sy) = stats(false)?;
    let (u0, v0, su, sv) = stats(true)?;
    let mut normal = [[0.; 9]; 9];
    for &((x, y), (u, v)) in points {
        let (x, y, u, v) = ((x - x0) * sx, (y - y0) * sy, (u - u0) * su, (v - v0) * sv);
        let g = [x, y, 1., 0., 0., 0., -u * x, -u * y, -u];
        let h = [0., 0., 0., x, y, 1., -v * x, -v * y, -v];
        for i in 0..9 {
            for j in i..9 {
                normal[i][j] += g[i] * g[j] + h[i] * h[j];
                normal[j][i] = normal[i][j];
            }
        }
    }
    let (_, vectors) = symmetric_eigen(normal);
    let h = Matrix(std::array::from_fn(|r| {
        std::array::from_fn(|c| vectors[8][r * 3 + c])
    }));
    let t = Matrix([[sx, 0., -x0 * sx], [0., sy, -y0 * sy], [0., 0., 1.]]);
    let inv = Matrix([[1. / su, 0., u0], [0., 1. / sv, v0], [0., 0., 1.]]);
    let mut h = inv.mul(h).mul(t);
    let scale = h.0[2][2];
    if scale.abs() <= f64::EPSILON {
        return None;
    }
    h.0.iter_mut().flatten().for_each(|v| *v /= scale);
    Some(h)
}

// Symmetric Jacobi rotations in the ordering used by the OpenCV 4.5.1
// eigensolver (see docs/OPENCV-NOTICE.txt).
fn symmetric_eigen<const N: usize>(mut a: [[f64; N]; N]) -> ([f64; N], [[f64; N]; N]) {
    let mut w = std::array::from_fn(|i| a[i][i]);
    let mut v: [[f64; N]; N] = std::array::from_fn(|i| std::array::from_fn(|j| f64::from(i == j)));
    let row_max = |a: &[[f64; N]; N], k: usize| {
        (k + 1..N)
            .reduce(|i, j| if a[k][i].abs() < a[k][j].abs() { j } else { i })
            .unwrap_or(k)
    };
    let col_max = |a: &[[f64; N]; N], k: usize| {
        (0..k)
            .reduce(|i, j| if a[i][k].abs() < a[j][k].abs() { j } else { i })
            .unwrap_or(k)
    };
    let mut r: [usize; N] = std::array::from_fn(|i| row_max(&a, i));
    let mut c: [usize; N] = std::array::from_fn(|i| col_max(&a, i));
    let hypot = |x: f64, y: f64| {
        let (hi, lo) = (x.abs().max(y.abs()), x.abs().min(y.abs()));
        if hi == 0. {
            0.
        } else {
            let t = lo / hi;
            hi * (1. + t * t).sqrt()
        }
    };
    for _ in 0..N * N * 30 {
        let (mut k, mut l) = (0, r[0]);
        for i in 1..N - 1 {
            if a[k][l].abs() < a[i][r[i]].abs() {
                (k, l) = (i, r[i]);
            }
        }
        for i in 1..N {
            if a[k][l].abs() < a[c[i]][i].abs() {
                (k, l) = (c[i], i);
            }
        }
        let p = a[k][l];
        if p.abs() <= f64::EPSILON {
            break;
        }
        let y = (w[l] - w[k]) * 0.5;
        let t = y.abs() + hypot(p, y);
        let size = hypot(p, t);
        let cosine = t / size;
        let sign = if y < 0. { -1. } else { 1. };
        let sine = (p / size) * sign;
        let diff = ((p / t) * p) * sign;
        w[k] -= diff;
        w[l] += diff;
        a[k][l] = 0.;
        let rotate = |u: f64, v: f64| (u * cosine - v * sine, u * sine + v * cosine);
        for i in 0..k {
            (a[i][k], a[i][l]) = rotate(a[i][k], a[i][l]);
        }
        for i in k + 1..l {
            (a[k][i], a[i][l]) = rotate(a[k][i], a[i][l]);
        }
        for i in l + 1..N {
            (a[k][i], a[l][i]) = rotate(a[k][i], a[l][i]);
        }
        for i in 0..N {
            (v[k][i], v[l][i]) = rotate(v[k][i], v[l][i]);
        }
        for i in [k, l] {
            r[i] = row_max(&a, i);
            c[i] = col_max(&a, i);
        }
    }
    for i in 0..N - 1 {
        let j = (i + 1..N).fold(i, |j, k| if w[j] < w[k] { k } else { j });
        w.swap(i, j);
        v.swap(i, j);
    }
    (w, v)
}

fn spectral_solve(a: [[f64; 8]; 8], b: [f64; 8]) -> [f64; 8] {
    let (w, v) = symmetric_eigen(a);
    let threshold = w.iter().sum::<f64>() * (f64::EPSILON * 2.);
    let mut x = [0.; 8];
    for (value, vector) in w.into_iter().zip(v) {
        if value.abs() > threshold {
            let scale = vector.iter().zip(b).map(|(&v, b)| v * b).sum::<f64>() * (1. / value);
            for (x, v) in x.iter_mut().zip(vector) {
                *x += scale * v;
            }
        }
    }
    x
}

// Siril uses the 10-step OpenCV LM schedule on the denormalized model.
fn refine_consensus(points: &[(Point, Point)]) -> Option<Matrix> {
    let h = consensus_dlt(points)?;
    let mut p: [f64; 8] = std::array::from_fn(|i| h.0[i / 3][i % 3]);
    let evaluate = |p: &[f64; 8], derivatives: bool| {
        let mut a = [[0.; 9]; 8];
        let (mut cost, mut max_error) = (0., 0.0_f64);
        let mut pending = None;
        for &((x, y), (u, v)) in points {
            let w = 1. / (p[6] * x + p[7] * y + 1.);
            let (xx, yy) = (
                (p[0] * x + p[1] * y + p[2]) * w,
                (p[3] * x + p[4] * y + p[5]) * w,
            );
            let (dx, dy) = (xx - u, yy - v);
            if let Some((a, b)) = pending.take() {
                cost += ((a * a + b * b) + dx * dx) + dy * dy;
            } else {
                pending = Some((dx, dy));
            }
            for (j, r) in [
                (
                    [x * w, y * w, w, 0., 0., 0., -x * w * xx, -y * w * xx],
                    xx - u,
                ),
                (
                    [0., 0., 0., x * w, y * w, w, -x * w * yy, -y * w * yy],
                    yy - v,
                ),
            ] {
                max_error = max_error.max(r.abs());
                if derivatives {
                    for i in 0..8 {
                        for k in 0..8 {
                            a[i][k] += j[i] * j[k];
                        }
                        a[i][8] += j[i] * r;
                    }
                }
            }
        }
        if let Some((dx, dy)) = pending {
            cost += dx * dx;
            cost += dy * dy;
        }
        (cost, max_error, a)
    };
    let (mut cost, mut max_error, mut a) = evaluate(&p, true);
    let diag: [f64; 8] = std::array::from_fn(|i| a[i][i]);
    let (mut lambda, mut cutoff) = (1., 0.75);
    for _ in 0..10 {
        let mut damped = a.map(|r| std::array::from_fn(|i| r[i]));
        for i in 0..8 {
            damped[i][i] += lambda * diag[i];
        }
        let d = spectral_solve(damped, a.map(|r| r[8]));
        // Do not let roundoff in the squared residual accept a step below
        // the solver's stopping precision and move a 1/32-pixel table lookup.
        let epsilon = f64::from(f32::EPSILON);
        if d.iter().all(|v| v.abs() < epsilon) || max_error < epsilon {
            break;
        }
        let next = std::array::from_fn(|i| p[i] - d[i]);
        let (trial, _, _) = evaluate(&next, false);
        let model_gain = (0..8)
            .map(|i| d[i] * (2. * a[i][8] - (0..8).map(|j| a[i][j] * d[j]).sum::<f64>()))
            .sum::<f64>();
        let ratio = (cost - trial)
            / if model_gain.abs() > f64::EPSILON {
                model_gain
            } else {
                1.
            };
        if ratio > 0.75 {
            lambda *= 0.5;
            if lambda < cutoff {
                lambda = 0.;
            }
        } else if ratio < 0.25 {
            let dv = (0..8).map(|i| d[i] * a[i][8]).sum::<f64>();
            let mut nu = ((trial - cost) / if dv.abs() > f64::EPSILON { dv } else { 1. } + 2.)
                .clamp(2., 10.);
            if lambda == 0. {
                let mut max = f64::EPSILON;
                let matrix = a.map(|r| std::array::from_fn(|i| r[i]));
                for k in 0..8 {
                    let column = spectral_solve(matrix, std::array::from_fn(|i| f64::from(i == k)));
                    max = max.max(column[k].abs());
                }
                cutoff = 1. / max;
                lambda = cutoff;
                nu *= 0.5;
            }
            lambda *= nu;
        }
        if trial < cost {
            p = next;
            (cost, max_error, a) = evaluate(&p, true);
        }
    }
    Some(Matrix([
        [p[0], p[1], p[2]],
        [p[3], p[4], p[5]],
        [p[6], p[7], 1.],
    ]))
}

fn solve_projective(mut normal: [[f64; 9]; 8]) -> Option<[f64; 8]> {
    let n = 8;
    for i in 0..n {
        let pivot = (i..n).max_by(|&a, &b| normal[a][i].abs().total_cmp(&normal[b][i].abs()))?;
        normal.swap(i, pivot);
        let divisor = normal[i][i];
        if divisor.abs() < 1e-10 || !divisor.is_finite() {
            return None;
        }
        for v in &mut normal[i][i..=n] {
            *v /= divisor;
        }
        let row = normal[i];
        for (k, values) in normal[..n].iter_mut().enumerate() {
            if k != i {
                let w = values[i];
                for j in i..=n {
                    values[j] -= w * row[j];
                }
            }
        }
    }
    Some(normal.map(|row| row[n]))
}

// Refine the initial algebraic fit by minimizing forward reprojection error.
// The reference perspective path also refines the estimate after inlier selection.
fn refine_homography(points: &[(Point, Point)], mut p: [f64; 8]) -> Option<[f64; 8]> {
    let project = |p: &[f64; 8], x, y| {
        let z: f64 = p[6] * x + p[7] * y + 1.0;
        if z.abs() < 1e-12 || !z.is_finite() {
            return None;
        }
        Some((
            (p[0] * x + p[1] * y + p[2]) / z,
            (p[3] * x + p[4] * y + p[5]) / z,
            1.0 / z,
        ))
    };
    let cost = |p: &[f64; 8]| {
        points.iter().try_fold(0.0, |sum, &((x, y), (u, v))| {
            let (a, b, _) = project(p, x, y)?;
            Some(sum + (a - u).powi(2) + (b - v).powi(2))
        })
    };
    let mut previous = cost(&p)?;
    let mut damping = 1e-3;
    for _ in 0..10 {
        let mut normal = [[0.; 9]; 8];
        for &((x, y), (u, v)) in points {
            let (a, b, k) = project(&p, x, y)?;
            for (j, r) in [
                ([x * k, y * k, k, 0., 0., 0., -a * x * k, -a * y * k], u - a),
                ([0., 0., 0., x * k, y * k, k, -b * x * k, -b * y * k], v - b),
            ] {
                for i in 0..8 {
                    normal[i][8] += j[i] * r;
                    for k in 0..8 {
                        normal[i][k] += j[i] * j[k];
                    }
                }
            }
        }
        for (i, row) in normal.iter_mut().enumerate() {
            row[i] *= 1.0 + damping;
        }
        let Some(step) = solve_projective(normal) else {
            break;
        };
        let next = std::array::from_fn(|i| p[i] + step[i]);
        if let Some(trial) = cost(&next).filter(|v| *v < previous) {
            p = next;
            if previous - trial < 1e-15 * previous.max(1.0) {
                break;
            }
            previous = trial;
            damping *= 0.1;
        } else {
            damping *= 10.0;
        }
    }
    Some(p)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalized_projective_fit_and_inverse_agree() {
        let expected = Matrix([
            [0.96, -0.04, 22.],
            [0.06, 1.03, -42.],
            [0.000008, -0.000015, 1.],
        ]);
        let pairs = [
            (800., 900.),
            (2000., 930.),
            (2600., 1900.),
            (1200., 2200.),
            (1600., 1400.),
        ]
        .map(|p| (p, expected.apply(p).unwrap()));
        let fitted = fit(&pairs, Transform::Homography).unwrap();
        let p = (1560., 1600.);
        let target = expected.apply(p).unwrap();
        let got = fitted.apply(p).unwrap();
        assert!((got.0 - target.0).hypot(got.1 - target.1) < 1e-8);
        let recovered = fitted.inverse().unwrap().apply(target).unwrap();
        assert!((recovered.0 - p.0).hypot(recovered.1 - p.1) < 1e-8);
    }

    #[test]
    fn collinear_points_cannot_determine_a_homography() {
        let pairs = [1., 2., 3., 4.].map(|v| ((v, v), (v + 10., v)));
        assert!(fit(&pairs, Transform::Homography).is_none());
    }
}
