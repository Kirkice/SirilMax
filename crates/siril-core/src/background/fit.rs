// SPDX-License-Identifier: GPL-3.0-or-later
//
// The numerical routines below are a Rust translation of GSL 2.6:
// multifit/{multiwlinear,linear_common,multilinear}.c and
// linalg/{balance,svd,svdstep,bidiag,householder}.c, with the scalar
// operations from cblas/{source_nrm2_r,source_gemv_r,source_ger}.h.
// Original algorithms copyright Gerard Jungman, Brian Gough, and Patrick
// Alken; distributed under GPL-3.0-or-later. In particular, this is the
// balanced, modified Golub-Reinsch SVD, not a normal-equation fit.

use std::io;

const MAX_PARAMETERS: usize = 15;
pub(super) const NOT_ENOUGH_SAMPLES: &str = "There are not enough background samples. The background to be extracted cannot be computed.\n";
const SQRT_DBL_MIN: f64 = 1.4916681462400413e-154;
const SQRT_DBL_MAX: f64 = 1.3407807929942596e154;

/// Fit the native monomial basis, retaining the original sample count even
/// when a channel's negative medians leave fewer usable rows than columns.
pub(super) fn polynomial(samples: &[(f64, f64, f64)], degree: usize) -> io::Result<Vec<f64>> {
    if !(1..=4).contains(&degree) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "background polynomial degree must be between 1 and 4",
        ));
    }
    let p = (degree + 1) * (degree + 2) / 2;
    let n = samples.len();
    if n < p {
        return Err(io::Error::new(io::ErrorKind::InvalidData, NOT_ENOUGH_SAMPLES));
    }

    // computeBackground packs initialized rows at the front of calloc'd J,
    // y, and w. The remaining rows have zero weight, not unit intercepts.
    // Since all initialized weights are one, J and y already equal sqrt(W)J
    // and sqrt(W)y; no separate weight matrix/vector is necessary.
    let mut a = Matrix::zero(n, p);
    let mut y = vec![0.0; n];
    let mut k = 0;
    for &(x, row, median) in samples {
        if median < 0.0 {
            continue;
        }
        let values = &mut a.data[k * p..(k + 1) * p];
        values[0] = 1.0;
        values[1] = x;
        values[2] = row;
        if degree >= 2 {
            values[3] = x * x;
            values[4] = x * row;
            values[5] = row * row;
        }
        if degree >= 3 {
            values[6] = x * x * x;
            values[7] = x * x * row;
            values[8] = x * row * row;
            values[9] = row * row * row;
        }
        if degree == 4 {
            values[10] = x * x * x * x;
            values[11] = x * x * x * row;
            values[12] = x * x * row * row;
            values[13] = x * row * row * row;
            values[14] = row * row * row * row;
        }
        y[k] = median;
        k += 1;
    }

    let mut balancing = [1.0; MAX_PARAMETERS];
    balance_columns(&mut a, &mut balancing[..p]);
    let mut singular = [0.0; MAX_PARAMETERS];
    let mut v = Matrix::zero(p, p);
    modified_svd(&mut a, &mut v, &mut singular[..p]);

    // gsl_blas_dgemv(CblasTrans): accumulate by observation, skipping zero
    // RHS entries. Keep the multiply order and truncation of linear_common.c.
    let mut projected = [0.0; MAX_PARAMETERS];
    for (i, &value) in y.iter().enumerate() {
        if value != 0.0 {
            for (j, entry) in projected[..p].iter_mut().enumerate() {
                *entry += value * a.get(i, j);
            }
        }
    }
    let cutoff = f64::EPSILON * singular[0];
    for j in 0..p {
        let alpha = if singular[j] <= cutoff { 0.0 } else { 1.0 / singular[j] };
        for i in 0..p {
            v.data[i * p + j] *= alpha;
        }
    }
    let mut coefficients = vec![0.0; p];
    for i in 0..p {
        let mut sum = 0.0;
        for (j, &value) in projected[..p].iter().enumerate() {
            sum += value * v.get(i, j);
        }
        coefficients[i] = sum / balancing[i];
    }
    // Native also computes residuals and covariance, but neither affects c
    // nor its return status, and computeBackground discards both.
    Ok(coefficients)
}

struct Matrix {
    rows: usize,
    cols: usize,
    data: Vec<f64>,
}

impl Matrix {
    fn zero(rows: usize, cols: usize) -> Self {
        Self { rows, cols, data: vec![0.0; rows * cols] }
    }

    fn get(&self, row: usize, col: usize) -> f64 {
        self.data[row * self.cols + col]
    }

    fn swap_columns(&mut self, first: usize, second: usize) {
        for i in 0..self.rows {
            self.data.swap(i * self.cols + first, i * self.cols + second);
        }
    }

    fn rotate(&mut self, first: usize, second: usize, c: f64, s: f64) {
        for i in 0..self.rows {
            let x = self.get(i, first);
            let y = self.get(i, second);
            self.data[i * self.cols + first] = c * x - s * y;
            self.data[i * self.cols + second] = s * x + c * y;
        }
    }
}

fn balance_columns(a: &mut Matrix, factors: &mut [f64]) {
    for (j, factor) in factors.iter_mut().enumerate() {
        let mut sum = 0.0;
        for i in 0..a.rows {
            sum += a.get(i, j).abs();
        }
        if sum == 0.0 || !sum.is_finite() {
            continue;
        }
        let mut f = 1.0;
        while sum > 1.0 {
            sum /= 2.0;
            f *= 2.0;
        }
        while sum < 0.5 {
            sum *= 2.0;
            f /= 2.0;
        }
        *factor = f;
        if f != 1.0 {
            let scale = 1.0 / f;
            for i in 0..a.rows {
                a.data[i * a.cols + j] *= scale;
            }
        }
    }
}

// GSL's reference dnrm2, including its single-element special case.
fn norm(data: &[f64], start: usize, stride: usize, len: usize) -> f64 {
    if len == 0 {
        return 0.0;
    }
    if len == 1 {
        return data[start].abs();
    }
    let mut scale = 0.0;
    let mut ssq = 1.0;
    for i in 0..len {
        let x = data[start + i * stride];
        if x != 0.0 {
            let ax = x.abs();
            if scale < ax {
                ssq = 1.0 + ssq * (scale / ax) * (scale / ax);
                scale = ax;
            } else {
                ssq += (ax / scale) * (ax / scale);
            }
        }
    }
    scale * ssq.sqrt()
}

fn householder(data: &mut [f64], start: usize, stride: usize, len: usize) -> f64 {
    if len == 1 {
        return 0.0;
    }
    let xnorm = norm(data, start + stride, stride, len - 1);
    if xnorm == 0.0 {
        return 0.0;
    }
    let alpha = data[start];
    // GSL_SIGN considers -0.0 positive, unlike copysign.
    let beta = -(if alpha >= 0.0 { 1.0 } else { -1.0 }) * alpha.hypot(xnorm);
    let tau = (beta - alpha) / beta;
    let s = alpha - beta;
    if s.abs() > f64::MIN_POSITIVE {
        let scale = 1.0 / s;
        for i in 1..len {
            data[start + i * stride] *= scale;
        }
    } else {
        let scale = f64::EPSILON / s;
        for i in 1..len {
            data[start + i * stride] *= scale;
        }
        for i in 1..len {
            data[start + i * stride] *= 1.0 / f64::EPSILON;
        }
    }
    data[start] = beta;
    tau
}

// Non-BLAS householder_hm used by SV_decomp_mod's initial QR reduction.
fn qr_reflect(a: &mut Matrix, k: usize, tau: f64) {
    if tau == 0.0 {
        return;
    }
    for j in k + 1..a.cols {
        let mut w = a.get(k, j);
        for i in k + 1..a.rows {
            w += a.get(i, j) * a.get(i, k);
        }
        a.data[k * a.cols + j] -= tau * w;
        for i in k + 1..a.rows {
            a.data[i * a.cols + j] -= tau * a.get(i, k) * w;
        }
    }
}

// householder_left's dgemv/dger operation grouping differs from hm above.
fn bidiag_left(a: &mut Matrix, k: usize, tau: f64) {
    if tau == 0.0 {
        return;
    }
    for j in k + 1..a.cols {
        let mut w = 0.0;
        w += a.get(k, j);
        for i in k + 1..a.rows {
            let v = a.get(i, k);
            if v != 0.0 {
                w += v * a.get(i, j);
            }
        }
        a.data[k * a.cols + j] += w * (-tau);
        for i in k + 1..a.rows {
            let tmp = -tau * a.get(i, k);
            a.data[i * a.cols + j] += w * tmp;
        }
    }
}

fn bidiag_right(a: &mut Matrix, k: usize, tau: f64) {
    if tau == 0.0 {
        return;
    }
    for i in k + 1..a.rows {
        let mut w = 0.0;
        w += a.get(i, k + 1);
        for j in k + 2..a.cols {
            w += a.get(k, j) * a.get(i, j);
        }
        let tmp = -tau * w;
        a.data[i * a.cols + k + 1] += tmp;
        for j in k + 2..a.cols {
            a.data[i * a.cols + j] += a.get(k, j) * tmp;
        }
    }
}

// Accumulate a packed column reflector into an identity submatrix in place.
fn unpack_left(a: &mut Matrix, k: usize, tau: f64) {
    if tau == 0.0 {
        a.data[k * a.cols + k] = 1.0;
        for j in k + 1..a.cols {
            a.data[k * a.cols + j] = 0.0;
        }
        for i in k + 1..a.rows {
            a.data[i * a.cols + k] = 0.0;
        }
        return;
    }
    for j in k + 1..a.cols {
        let mut w = 0.0;
        for i in k + 1..a.rows {
            w += a.get(i, j) * a.get(i, k);
        }
        a.data[k * a.cols + j] = -tau * w;
        for i in k + 1..a.rows {
            a.data[i * a.cols + j] -= tau * a.get(i, k) * w;
        }
    }
    for i in k + 1..a.rows {
        a.data[i * a.cols + k] = -tau * a.get(i, k);
    }
    a.data[k * a.cols + k] = 1.0 - tau;
}

fn modified_svd(a: &mut Matrix, v: &mut Matrix, singular: &mut [f64]) {
    let p = a.cols;
    for (i, tau) in singular.iter_mut().enumerate() {
        *tau = householder(&mut a.data, i * p + i, p, a.rows - i);
        qr_reflect(a, i, *tau);
    }
    let mut r = Matrix::zero(p, p);
    for i in 0..p {
        for j in i..p {
            r.data[i * p + j] = a.get(i, j);
        }
    }
    for j in (0..p).rev() {
        unpack_left(a, j, singular[j]);
    }
    square_svd(&mut r, v, singular);

    // gsl_blas_daxpy for each row of L: U = L * U_R.
    let mut sum = [0.0; MAX_PARAMETERS];
    for i in 0..a.rows {
        sum[..p].fill(0.0);
        for j in 0..p {
            let lij = a.get(i, j);
            if lij != 0.0 {
                for (k, value) in sum[..p].iter_mut().enumerate() {
                    *value += lij * r.get(j, k);
                }
            }
        }
        a.data[i * p..(i + 1) * p].copy_from_slice(&sum[..p]);
    }
}

fn square_svd(a: &mut Matrix, v: &mut Matrix, d: &mut [f64]) {
    let p = a.cols;
    let mut off = [0.0; MAX_PARAMETERS];
    let f = &mut off[..p - 1];
    for j in 0..p {
        let tau = householder(&mut a.data, j * p + j, p, p - j);
        bidiag_left(a, j, tau);
        d[j] = tau;
        if j + 1 < p {
            let tau = householder(&mut a.data, j * p + j + 1, 1, p - j - 1);
            bidiag_right(a, j, tau);
            f[j] = tau;
        }
    }

    for i in 0..p {
        v.data[i * p + i] = 1.0;
    }
    for i in (0..p - 1).rev() {
        let tau = f[i];
        if tau == 0.0 {
            continue;
        }
        // householder_hm with reflector stored in row i of a.
        for j in i + 1..p {
            let mut w = v.get(i + 1, j);
            for k in i + 2..p {
                w += v.get(k, j) * a.get(i, k);
            }
            v.data[(i + 1) * p + j] -= tau * w;
            for k in i + 2..p {
                v.data[k * p + j] -= tau * a.get(i, k) * w;
            }
        }
    }
    for i in 0..p - 1 {
        f[i] = a.get(i, i + 1);
    }
    for j in (0..p).rev() {
        let tau = d[j];
        d[j] = a.get(j, j);
        unpack_left(a, j, tau);
    }

    chop(d, f);
    let mut b = p - 1;
    let mut iterations = 0;
    while b > 0 {
        if f[b - 1] == 0.0 || f[b - 1].is_nan() {
            b -= 1;
            continue;
        }
        let mut first = b - 1;
        while first > 0 && f[first - 1] != 0.0 && !f[first - 1].is_nan() {
            first -= 1;
        }
        iterations += 1;
        if iterations > 100 * p {
            // GSL 2.6 returns EMAXITER here. Both enclosing native routines
            // ignore that status and use the partially decomposed matrices.
            return;
        }
        let ds = &mut d[first..=b];
        let fs = &mut f[first..b];
        let mut max = 0.0;
        for &value in ds.iter().chain(fs.iter()) {
            if value.abs() > max {
                max = value.abs();
            }
        }
        let scale = if max > SQRT_DBL_MAX {
            max / SQRT_DBL_MAX
        } else if max < SQRT_DBL_MIN && max > 0.0 {
            max / SQRT_DBL_MIN
        } else {
            1.0
        };
        if scale != 1.0 {
            let inverse = 1.0 / scale;
            for value in ds.iter_mut().chain(fs.iter_mut()) {
                *value *= inverse;
            }
        }
        qr_step(ds, fs, a, v, first);
        chop(ds, fs);
        if scale != 1.0 {
            for value in ds.iter_mut().chain(fs.iter_mut()) {
                *value *= scale;
            }
        }
    }
    for (j, value) in d.iter_mut().enumerate() {
        if *value < 0.0 {
            *value = -*value;
            for i in 0..p {
                v.data[i * p + j] = -v.get(i, j);
            }
        }
    }
    for i in 0..p {
        let mut largest = d[i];
        let mut index = i;
        for (j, &value) in d.iter().enumerate().skip(i + 1) {
            if value > largest {
                largest = value;
                index = j;
            }
        }
        if index != i {
            d.swap(i, index);
            a.swap_columns(i, index);
            v.swap_columns(i, index);
        }
    }
}

fn chop(d: &[f64], f: &mut [f64]) {
    for i in 0..f.len() {
        if f[i].abs() < f64::EPSILON * (d[i].abs() + d[i + 1].abs()) {
            f[i] = 0.0;
        }
    }
}

fn givens(a: f64, b: f64) -> (f64, f64) {
    if b == 0.0 {
        (1.0, 0.0)
    } else if b.abs() > a.abs() {
        let t = -a / b;
        let s = 1.0 / (1.0 + t * t).sqrt();
        (s * t, s)
    } else {
        let t = -b / a;
        let c = 1.0 / (1.0 + t * t).sqrt();
        (c, c * t)
    }
}

fn trailing_eigenvalue(d: &[f64], f: &[f64]) -> f64 {
    let n = d.len();
    let da = d[n - 2];
    let db = d[n - 1];
    let fa = if n > 2 { f[n - 3] } else { 0.0 };
    let fb = f[n - 2];
    let ta = da * da + fa * fa;
    let tb = db * db + fb * fb;
    let tab = da * fb;
    let dt = (ta - tb) / 2.0;
    let sum = ta + tb;
    let da2 = da * da;
    let db2 = db * db;
    let fa2 = fa * fa;
    let fb2 = fb * fb;
    let product = da2 * db2 + fa2 * db2 + fa2 * fb2;
    let root = sum / 2.0 + dt.hypot(tab);
    if dt >= 0.0 {
        if root > 0.0 { product / root } else { 0.0 }
    } else {
        root
    }
}

// frexp's exponent, used only for the extreme-magnitude 2x2 Schur step.
fn binary_exponent(x: f64) -> i32 {
    let bits = x.to_bits() & 0x7fff_ffff_ffff_ffff;
    let exponent = ((bits >> 52) & 0x7ff) as i32;
    if exponent != 0 {
        exponent - 1022
    } else if bits == 0 {
        0
    } else {
        64 - bits.leading_zeros() as i32 - 1074
    }
}

fn schur(mut d0: f64, mut f0: f64, mut d1: f64) -> (f64, f64) {
    if d0 == 0.0 || f0 == 0.0 {
        return (1.0, 0.0);
    }
    let mut apq = 2.0 * d0 * f0;
    if [d0, f0, d1].iter().any(|value| value.abs() < SQRT_DBL_MIN || value.abs() > SQRT_DBL_MAX) {
        let exponent = -(binary_exponent(d0) + binary_exponent(f0)) / 4;
        let scale = 2.0_f64.powi(exponent);
        d0 *= scale;
        f0 *= scale;
        d1 *= scale;
        apq = 2.0 * d0 * f0;
    }
    if apq == 0.0 {
        return (1.0, 0.0);
    }
    let tau = (f0 * f0 + (d1 + d0) * (d1 - d0)) / apq;
    let t = if tau >= 0.0 {
        1.0 / (tau + 1.0_f64.hypot(tau))
    } else {
        -1.0 / (-tau + 1.0_f64.hypot(tau))
    };
    let c = 1.0 / 1.0_f64.hypot(t);
    (c, t * c)
}

fn svd_two(d: &mut [f64], f: &mut [f64], u: &mut Matrix, v: &mut Matrix, start: usize) {
    let (d0, f0, d1) = (d[0], f[0], d[1]);
    if d0 == 0.0 {
        let (c, s) = givens(f0, d1);
        d[0] = c * f0 - s * d1;
        f[0] = s * f0 + c * d1;
        d[1] = 0.0;
        u.rotate(start, start + 1, c, s);
        v.swap_columns(start, start + 1);
    } else if d1 == 0.0 {
        let (c, s) = givens(d0, f0);
        d[0] = d0 * c - f0 * s;
        f[0] = 0.0;
        v.rotate(start, start + 1, c, s);
    } else {
        let (c, s) = schur(d0, f0, d1);
        let mut a11 = c * d0 - s * f0;
        let mut a21 = -s * d1;
        let mut a12 = s * d0 + c * f0;
        let mut a22 = c * d1;
        v.rotate(start, start + 1, c, s);
        if a11.hypot(a21) < a12.hypot(a22) {
            std::mem::swap(&mut a11, &mut a12);
            std::mem::swap(&mut a21, &mut a22);
            v.swap_columns(start, start + 1);
        }
        let (c, s) = givens(a11, a21);
        d[0] = c * a11 - s * a21;
        f[0] = c * a12 - s * a22;
        d[1] = s * a12 + c * a22;
        u.rotate(start, start + 1, c, s);
    }
}

fn qr_step(d: &mut [f64], f: &mut [f64], u: &mut Matrix, v: &mut Matrix, start: usize) {
    let n = d.len();
    if n == 2 {
        svd_two(d, f, u, v, start);
        return;
    }
    for k0 in 0..n - 1 {
        if d[k0] == 0.0 {
            let mut x = f[k0];
            let mut y = d[k0 + 1];
            for k in k0..n - 1 {
                let (c, s) = givens(y, -x);
                u.rotate(start + k0, start + k + 1, c, s);
                d[k + 1] = s * x + c * y;
                if k == k0 {
                    f[k] = c * x - s * y;
                }
                if k < n - 2 {
                    let z = f[k + 1];
                    f[k + 1] = c * z;
                    x = -s * z;
                    y = d[k + 2];
                }
            }
            return;
        }
    }
    if d[n - 1] == 0.0 {
        let mut x = d[n - 2];
        let mut y = f[n - 2];
        for k in (0..n - 1).rev() {
            let (c, s) = givens(x, y);
            v.rotate(start + k, start + n - 1, c, s);
            d[k] = c * x - s * y;
            if k == n - 2 {
                f[k] = s * x + c * y;
            }
            if k > 0 {
                let z = f[k - 1];
                f[k - 1] = c * z;
                x = d[k - 1];
                y = s * z;
            }
        }
        return;
    }

    let mut y = d[0] * d[0] - trailing_eigenvalue(d, f);
    let mut z = d[0] * f[0];
    let mut bk = 0.0;
    let mut ap = d[0];
    let mut bp = f[0];
    let mut aq = d[1];
    for k in 0..n - 1 {
        let (c, s) = givens(y, z);
        v.rotate(start + k, start + k + 1, c, s);
        let bk1 = c * bk - s * z;
        let mut ak = c * ap - s * bp;
        bk = s * ap + c * bp;
        let zk = -s * aq;
        ap = c * aq;
        if k > 0 {
            f[k - 1] = bk1;
        }
        bp = if k < n - 2 { f[k + 1] } else { 0.0 };
        let (c, s) = givens(ak, zk);
        u.rotate(start + k, start + k + 1, c, s);
        ak = c * ak - s * zk;
        let bk1 = c * bk - s * ap;
        let zk1 = -s * bp;
        ap = s * bk + c * ap;
        bp = c * bp;
        d[k] = ak;
        bk = bk1;
        aq = if k < n - 2 { d[k + 2] } else { 0.0 };
        y = bk;
        z = zk1;
    }
    f[n - 2] = bk;
    d[n - 1] = ap;
}

#[cfg(test)]
mod tests {
    use super::polynomial;

    fn assert_close(actual: f64, expected: f64) {
        assert!((actual - expected).abs() < 1e-10, "{actual} != {expected}");
    }

    #[test]
    fn recovers_affine_background() {
        let samples: Vec<_> = (0..4)
            .flat_map(|y| (0..5).map(move |x| {
                let (x, y) = (x as f64, y as f64);
                (x, y, 12.0 + 0.25 * x + 0.75 * y)
            }))
            .collect();
        let c = polynomial(&samples, 1).unwrap();
        for (x, y) in [(0.0, 0.0), (2.5, 3.5), (12.0, 7.0)] {
            assert_close(c[0] + c[1] * x + c[2] * y, 12.0 + 0.25 * x + 0.75 * y);
        }
    }

    #[test]
    fn recovers_quadratic_background() {
        fn model(x: f64, y: f64) -> f64 {
            20.0 + 0.2 * x + 0.3 * y + 0.02 * x * x - 0.01 * x * y + 0.03 * y * y
        }
        let samples: Vec<_> = (0..4)
            .flat_map(|y| (0..4).map(move |x| {
                let (x, y) = (x as f64, y as f64);
                (x, y, model(x, y))
            }))
            .collect();
        let c = polynomial(&samples, 2).unwrap();
        for (x, y) in [(0.0, 0.0), (1.5, 2.5), (8.0, 6.0)] {
            let actual = c[0] + c[1] * x + c[2] * y + c[3] * x * x + c[4] * x * y + c[5] * y * y;
            assert_close(actual, model(x, y));
        }
    }

    #[test]
    fn rank_deficient_rows_use_balanced_pseudoinverse() {
        let c = polynomial(&[(2.0, 3.0, 11.0); 4], 1).unwrap();
        assert_close(c[0] + 2.0 * c[1] + 3.0 * c[2], 11.0);
        // The off-sample value distinguishes column-balanced SVD from the
        // unbalanced pseudoinverse and arbitrary rank-deficient solutions.
        assert_close(c[0], 176.0 / 41.0);
    }

    #[test]
    fn negative_channel_rows_keep_original_sample_count() {
        let c = polynomial(&[(8.0, 9.0, -1.0), (0.0, 0.0, 7.0), (3.0, 4.0, -1.0)], 1).unwrap();
        assert_close(c[0] + 8.0 * c[1] + 9.0 * c[2], 7.0);
        let zero = polynomial(&[(2.0, 3.0, -1.0); 6], 2).unwrap();
        assert!(zero.iter().all(|&value| value == 0.0));
    }

    #[test]
    fn recovers_cubic_and_quartic_backgrounds() {
        fn model(x: f64, y: f64, degree: usize) -> f64 {
            let cubic = 30.0 + 0.2 * x - 0.1 * y + 0.03 * x * x
                + 0.04 * x * y + 0.05 * y * y + 0.006 * x * x * x
                - 0.007 * x * x * y + 0.008 * x * y * y + 0.009 * y * y * y;
            if degree == 3 {
                cubic
            } else {
                cubic + 0.001 * x * x * x * x - 0.002 * x * x * x * y
                    + 0.003 * x * x * y * y - 0.004 * x * y * y * y
                    + 0.005 * y * y * y * y
            }
        }
        for degree in [3, 4] {
            let samples: Vec<_> = (0..6)
                .flat_map(|y| (0..6).map(move |x| {
                    let (x, y) = (x as f64, y as f64);
                    (x, y, model(x, y, degree))
                }))
                .collect();
            let c = polynomial(&samples, degree).unwrap();
            for (x, y) in [(0.0, 0.0), (1.5, 2.5), (6.0, 7.0)] {
                let mut value = c[0] + c[1] * x + c[2] * y + c[3] * x * x
                    + c[4] * x * y + c[5] * y * y + c[6] * x * x * x
                    + c[7] * x * x * y + c[8] * x * y * y + c[9] * y * y * y;
                if degree == 4 {
                    value += c[10] * x * x * x * x + c[11] * x * x * x * y
                        + c[12] * x * x * y * y + c[13] * x * y * y * y
                        + c[14] * y * y * y * y;
                }
                assert_close(value, model(x, y, degree));
            }
        }
    }

    #[test]
    fn rejects_missing_and_insufficient_original_samples() {
        for samples in [&[][..], &[(0.0, 0.0, 1.0); 2][..]] {
            let error = polynomial(samples, 1).unwrap_err();
            assert_eq!(error.to_string(), "There are not enough background samples. The background to be extracted cannot be computed.\n");
        }
    }
}
