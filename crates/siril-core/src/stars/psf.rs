// SPDX-License-Identifier: GPL-3.0-or-later
// Six-parameter Rust adaptation of GSL 2.6 linalg/qrpt.c, householder.c and
// multifit/lm{par,iterate,util}.c, qrsolv.c (Gerard Jungman & Brian Gough,
// copyright 1996–2010). The factorization is of J itself, not J^T J.
mod math;
use super::residual_norm;
use std::array::from_fn;
type V = [f64; 6];
type R = [V; 6];
fn norm(v: V) -> f64 {
    residual_norm(v.into_iter())
}
fn scaled(d: V, x: V) -> f64 {
    (0..6).map(|i| (d[i] * x[i]).powi(2)).sum::<f64>().sqrt()
}
fn model([b, a, cx, cy, sx, sy]: V, (x, y, v): (f64, f64, f64)) -> (f64, V) {
    let (x, y) = (x - cx, y - cy);
    let (xx, yy) = (x * x, y * y);
    let g = math::exp(-(xx / sx + yy / sy));
    let w = a * g;
    (
        b + w - v,
        [
            1.,
            g,
            w * 2. * x / sx,
            w * 2. * y / sy,
            w * xx / (sx * sx),
            w * yy / (sy * sy),
        ],
    )
}
struct Qr {
    r: R,
    perm: [usize; 6],
    qtf: V,
}
impl Qr {
    fn factor(rows: &mut [[f64; 7]], diag: &mut V) -> Self {
        let mut norms: V = from_fn(|j| residual_norm(rows.iter().map(|row| row[j])));
        for j in 0..6 {
            diag[j] = diag[j].max(if norms[j] == 0. { 1. } else { norms[j] });
        }
        let mut perm = from_fn(|j| j);
        for i in 0..6 {
            let mut k = i;
            for j in i + 1..6 {
                if norms[j] > norms[k] {
                    k = j;
                }
            }
            if k != i {
                for row in rows.iter_mut() {
                    row.swap(i, k);
                }
                perm.swap(i, k);
                norms.swap(i, k);
            }
            let (head, tail) = rows[i..].split_first_mut().unwrap();
            let alpha = head[i];
            let nx = residual_norm(tail.iter().map(|row| row[i]));
            if nx != 0. {
                let beta = if alpha >= 0. {
                    -math::hypot(alpha, nx)
                } else {
                    math::hypot(alpha, nx)
                };
                let tau = (beta - alpha) / beta;
                let s = alpha - beta;
                for row in tail.iter_mut() {
                    if s.abs() > f64::MIN_POSITIVE {
                        row[i] *= 1. / s;
                    } else {
                        row[i] *= f64::EPSILON / s;
                        row[i] *= 1. / f64::EPSILON;
                    }
                }
                head[i] = beta;
                for j in i + 1..7 {
                    // GSL uses the scalar hm loop for J; hv forms a separate
                    // tail dot product for Q^T f. Keep their rounding distinct.
                    let w = if j == 6 {
                        head[j] + tail.iter().map(|row| row[i] * row[j]).sum::<f64>()
                    } else {
                        tail.iter().fold(head[j], |a, row| a + row[j] * row[i])
                    };
                    head[j] -= tau * w;
                    for row in tail.iter_mut() {
                        if j == 6 {
                            row[j] -= (tau * w) * row[i];
                        } else {
                            row[j] -= tau * row[i] * w;
                        }
                    }
                }
            }
            for j in i + 1..6 {
                let old = norms[j];
                if old > 0. {
                    let t = head[j] / old;
                    let y = if t.abs() >= 1. {
                        0.
                    } else {
                        old * (1. - t * t).sqrt()
                    };
                    norms[j] = if (y / old).abs() < (20. * f64::EPSILON).sqrt() {
                        residual_norm(tail.iter().map(|row| row[j]))
                    } else {
                        y
                    };
                }
            }
        }
        Self {
            r: from_fn(|i| from_fn(|j| if j >= i { rows[i][j] } else { 0. })),
            perm,
            qtf: from_fn(|i| rows[i][6]),
        }
    }
    fn unperm(&self, v: V) -> V {
        let mut x = [0.; 6];
        for i in 0..6 {
            x[self.perm[i]] = v[i];
        }
        x
    }
    fn gradient(&self, d: V) -> V {
        from_fn(|j| (0..=j).map(|i| self.r[i][j] * self.qtf[i]).sum::<f64>() / d[self.perm[j]])
    }
    fn jstep(&self, x: V) -> f64 {
        norm(from_fn(|i| {
            (i..6).map(|j| self.r[i][j] * x[self.perm[j]]).sum()
        }))
    }
    fn damped(&self, d: V, lambda: f64) -> (V, R) {
        let mut s = self.r;
        let mut v = self.qtf;
        for j in 0..6 {
            let mut extra = [0.; 6];
            extra[j] = lambda * d[self.perm[j]];
            let mut b = 0.;
            for k in j..6 {
                let e = extra[k];
                if e == 0. {
                    continue;
                }
                let r = s[k][k];
                let (c, sn) = if r.abs() < e.abs() {
                    let t = r / e;
                    let sn = 0.5 / (0.25 + 0.25 * t * t).sqrt();
                    (sn * t, sn)
                } else {
                    let t = e / r;
                    let c = 0.5 / (0.25 + 0.25 * t * t).sqrt();
                    (c, c * t)
                };
                s[k][k] = c * r + sn * e;
                let vk = v[k];
                v[k] = c * vk + sn * b;
                b = -sn * vk + c * b;
                for i in k + 1..6 {
                    let r = s[k][i];
                    s[k][i] = c * r + sn * extra[i];
                    extra[i] = -sn * r + c * extra[i];
                }
            }
        }
        let rank = (0..6).find(|&j| s[j][j] == 0.).unwrap_or(6);
        v[rank..].fill(0.);
        for j in (0..rank).rev() {
            v[j] = (v[j] - (j + 1..rank).map(|i| s[j][i] * v[i]).sum::<f64>()) / s[j][j];
        }
        (self.unperm(v), s)
    }
    fn step(&self, d: V, delta: f64, par: &mut f64) -> V {
        let rank = (0..6).find(|&j| self.r[j][j] == 0.).unwrap_or(6);
        let mut z = self.qtf;
        z[rank..].fill(0.);
        for j in (0..rank).rev() {
            z[j] /= self.r[j][j];
            for i in 0..j {
                z[i] -= self.r[i][j] * z[j];
            }
        }
        let mut x = self.unperm(z);
        let n = scaled(d, x);
        let mut fp = n - delta;
        if fp <= 0.1 * delta {
            *par = 0.;
            return x;
        }
        let mut lower = 0.;
        if rank == 6 {
            let mut w: V = from_fn(|j| {
                let i = self.perm[j];
                d[i] * (d[i] * x[i] / n)
            });
            for j in 0..6 {
                w[j] = (w[j] - (0..j).map(|i| self.r[i][j] * w[i]).sum::<f64>()) / self.r[j][j];
            }
            let wn = norm(w);
            if wn > 0. {
                lower = fp / (delta * (wn * wn));
            }
        }
        let g = norm(self.gradient(d));
        let mut upper = g / delta;
        if upper == 0. {
            upper = f64::MIN_POSITIVE / delta.min(0.1);
        }
        if *par > upper {
            *par = upper;
        } else if *par < lower {
            *par = lower;
        }
        if *par == 0. {
            *par = g / n;
        }
        for iter in 1..=10 {
            if *par == 0. {
                *par = (0.001 * upper).max(f64::MIN_POSITIVE);
            }
            let s;
            (x, s) = self.damped(d, par.sqrt());
            let n = scaled(d, x);
            let old = fp;
            fp = n - delta;
            if fp.abs() <= 0.1 * delta || (lower == 0. && fp <= old && old < 0.) || iter == 10 {
                break;
            }
            let mut w: V = from_fn(|j| {
                let i = self.perm[j];
                d[i] * (d[i] * x[i]) / n
            });
            for j in 0..6 {
                w[j] /= s[j][j];
                for i in j + 1..6 {
                    w[i] -= s[j][i] * w[j];
                }
            }
            let wn = norm(w);
            let corr = fp / (delta * wn * wn);
            if fp > 0. {
                lower = lower.max(*par);
            } else if fp < 0. {
                upper = upper.min(*par);
            }
            *par = lower.max(*par + corr);
        }
        x
    }
}
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn independent_derivatives_survive_nearly_parallel_columns() {
        // J has full rank, although adding epsilon² to 1 in J^T J rounds
        // back to 1. The undamped solution should retain both columns.
        let epsilon = 2_f64.powi(-32);
        let mut rows = [[0.; 7]; 6];
        for (i, row) in rows.iter_mut().enumerate() {
            row[i] = 1.;
        }
        rows[0][1] = 1.;
        rows[1][1] = epsilon;
        rows[0][6] = 3.;
        rows[1][6] = 2. * epsilon;
        let mut diag = [0.; 6];
        let qr = Qr::factor(&mut rows, &mut diag);
        let mut par = 0.;
        assert_eq!(qr.step(diag, 100., &mut par), [1., 2., 0., 0., 0., 0.]);
        assert_eq!(par, 0.);
    }
}

pub(super) fn gaussian_fit(samples: &[(f64, f64, f64)], mut p: V) -> Option<V> {
    if samples.len() < 6 {
        return None;
    }
    let mut rows = Vec::with_capacity(samples.len());
    let mut d = [0.; 6];
    let (mut par, mut delta, mut xnorm) = (0., 0., 0.);
    'fit: for iter in 0..10 {
        rows.clear();
        rows.extend(samples.iter().map(|&v| {
            let (f, j) = model(p, v);
            [j[0], j[1], j[2], j[3], j[4], j[5], f]
        }));
        let cost = residual_norm(rows.iter().map(|r| r[6]));
        if cost == 0. || !cost.is_finite() {
            break;
        }
        let qr = Qr::factor(&mut rows, &mut d);
        if iter == 0 {
            xnorm = scaled(d, p);
            delta = if xnorm > 0. { 100. * xnorm } else { 100. };
        }
        let gn = qr.gradient(d).into_iter().map(f64::abs).fold(0., f64::max) / cost;
        for _ in 0..10 {
            let dx = qr.step(d, delta, &mut par).map(|v| -v);
            let length = scaled(d, dx);
            if iter == 0 {
                delta = delta.min(length);
            }
            let next = from_fn(|i| p[i] + dx[i]);
            let trial = residual_norm(samples.iter().map(|&v| model(next, v).0));
            let actual = if 0.1 * trial < cost {
                1. - (trial / cost).powi(2)
            } else {
                -1.
            };
            let t1 = (qr.jstep(dx) / cost).powi(2);
            let t2 = (par.sqrt() * length / cost).powi(2);
            let pred = t1 + 2. * t2;
            let ratio = if pred > 0. { actual / pred } else { 0. };
            if ratio > 0.25 {
                if par == 0. || ratio >= 0.75 {
                    delta = length / 0.5;
                    par *= 0.5;
                }
            } else {
                let dir = -(t1 + t2);
                let mut t = if actual >= 0. {
                    0.5
                } else {
                    0.5 * dir / (dir + 0.5 * actual)
                };
                if 0.1 * trial >= cost || t < 0.1 {
                    t = 0.1;
                }
                delta = t * delta.min(length / 0.1);
                par /= t;
            }
            if ratio >= 0.0001 {
                p = next;
                xnorm = scaled(d, p);
                if (0..6).all(|i| dx[i].abs() < 1e-4 + 1e-4 * p[i].abs()) {
                    break 'fit;
                }
                continue 'fit;
            }
            if (actual.abs() <= f64::EPSILON && pred <= f64::EPSILON && 0.5 * ratio <= 1.)
                || delta <= f64::EPSILON * xnorm
                || gn <= f64::EPSILON
            {
                break 'fit;
            }
        }
        break;
    }
    p.iter().all(|v| v.is_finite()).then_some(p)
}
