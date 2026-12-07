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
