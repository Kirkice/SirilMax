// SPDX-License-Identifier: GPL-2.0-or-later
// FFTW 3.3.8 dft/generic.c, kernel/trig.c and kernel/twiddle.c.
// Copyright (c) 2003, 2007-14 Matteo Frigo
// Copyright (c) 2003, 2007-14 Massachusetts Institute of Technology
// Distributed without warranty under GPL version 2 or any later version.
// Direct and small-prime leaf kernels retain upstream's non-FMA operation order.
// schedule.rs selects composite decompositions using their full stride context.

use rustfft::num_complex::Complex32;

use super::codelets;

pub(super) enum Plan {
    Direct {
        inverse: bool,
    },
    Prime {
        inverse: bool,
        twiddles: Vec<Complex32>,
        hartley: Vec<Complex32>,
    },
}

impl Plan {
    pub(super) fn new(n: usize, inverse: bool) -> Self {
        if codelets::supported(n) {
            Self::Direct { inverse }
        } else {
            debug_assert!(n < 173 && is_prime(n));
            let pairs = n / 2;
            let mut twiddles = Vec::with_capacity(pairs * pairs);
            let table = Twiddles::new(n);
            for k in 1..=pairs {
                for j in 1..=pairs {
                    twiddles.push(table.get((j * k) % n));
                }
            }
            Self::Prime {
                inverse,
                twiddles,
                hartley: vec![Complex32::default(); n],
            }
        }
    }

    pub(super) fn process(&mut self, input: &[Complex32], output: &mut [Complex32]) {
        match self {
            Self::Direct { inverse } => codelets::process(input, output, *inverse),
            Self::Prime {
                inverse,
                twiddles,
                hartley,
            } => {
                let n = input.len();
                let pairs = n / 2;
                // FFTW implements the inverse by exchanging real/imaginary
                // pointers, not by negating the data (signed zeros matter).
                let read = |z: Complex32| {
                    if *inverse {
                        Complex32::new(z.im, z.re)
                    } else {
                        z
                    }
                };
                let first = read(input[0]);
                hartley[0] = first;
                let mut dc = first;
                for j in 1..=pairs {
                    let a = read(input[j]);
                    let b = read(input[n - j]);
                    let sum = Complex32::new(a.re + b.re, a.im + b.im);
                    hartley[2 * j - 1] = sum;
                    hartley[2 * j] = Complex32::new(a.re - b.re, a.im - b.im);
                    dc.re += sum.re;
                    dc.im += sum.im;
                }
                output[0] = read(dc);
                for k in 1..=pairs {
                    let mut rr = first.re;
                    let mut ir = first.im;
                    let mut ri = 0.0_f32;
                    let mut ii = 0.0_f32;
                    let weights = &twiddles[(k - 1) * pairs..k * pairs];
                    for (j, w) in (1..=pairs).zip(weights) {
                        let sum = hartley[2 * j - 1];
                        let difference = hartley[2 * j];
                        rr += sum.re * w.re;
                        ir += sum.im * w.re;
                        ri += difference.re * w.im;
                        ii += difference.im * w.im;
                    }
                    output[k] = read(Complex32::new(rr + ii, ir - ri));
                    output[n - k] = read(Complex32::new(rr - ii, ir + ri));
                }
            }
        }
    }
}

pub(super) fn is_prime(n: usize) -> bool {
    if n < 2 || n % 2 == 0 {
        return n == 2;
    }
    let mut divisor = 3;
    while divisor <= n / divisor {
        if n % divisor == 0 {
            return false;
        }
        divisor += 2;
    }
    true
}

/// FFTW real_cexp: reduce to the first octant *before* multiplying by 2 pi.
pub(super) fn cexp(m: usize, n: usize) -> (f64, f64) {
    let quarter = n;
    let n = n * 4;
    let mut m = m * 4;
    let mut octant = 0;
    if m > n - m {
        m = n - m;
        octant |= 4;
    }
    if m > quarter {
        m -= quarter;
        octant |= 2;
    }
    if m > quarter - m {
        m = quarter - m;
        octant |= 1;
    }
    let theta = (std::f64::consts::TAU * m as f64) / n as f64;
    let mut c = theta.cos();
    let mut s = theta.sin();
    if octant & 1 != 0 {
        std::mem::swap(&mut c, &mut s);
    }
    if octant & 2 != 0 {
        (c, s) = (-s, c);
    }
    if octant & 4 != 0 {
        s = -s;
    }
    (c, s)
}

/// FFTW's AWAKE_SQRTN_TABLE keeps the factors in f64 until the caller's
/// explicit conversion. Rader divides by its convolution scale before f32.
pub(super) struct Twiddles {
    shift: usize,
    low: Vec<(f64, f64)>,
    high: Vec<(f64, f64)>,
}
impl Twiddles {
    pub(super) fn new(n: usize) -> Self {
        let mut shift = 0;
        let mut size = n;
        while size > 0 {
            shift += 1;
            size /= 4;
        }
        let radix = 1 << shift;
        Self {
            shift,
            low: (0..radix).map(|j| cexp(j, n)).collect(),
            high: (0..n.div_ceil(radix)).map(|j| cexp(j * radix, n)).collect(),
        }
    }
    pub(super) fn get_f64(&self, exponent: usize) -> (f64, f64) {
        let (c0, s0) = self.low[exponent & (self.low.len() - 1)];
        let (c1, s1) = self.high[exponent >> self.shift];
        (c1 * c0 - s1 * s0, s1 * c0 + c1 * s0)
    }
    pub(super) fn get(&self, exponent: usize) -> Complex32 {
        let (real, imaginary) = self.get_f64(exponent);
        Complex32::new(real as f32, imaginary as f32)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn compare_with_direct_sum(n: usize) {
        let input: Vec<_> = (0..n)
            .map(|j| {
                Complex32::new(
                    ((j * 17 + 3) % 31) as f32 / 31.0 - 0.5,
                    ((j * 13 + 7) % 29) as f32 / 29.0 - 0.5,
                )
            })
            .collect();
        for inverse in [false, true] {
            let mut plan = Plan::new(n, inverse);
            let mut actual = vec![Complex32::default(); n];
            plan.process(&input, &mut actual);
            for (k, value) in actual.iter().enumerate() {
                let mut real = 0.0;
                let mut imaginary = 0.0;
                for (j, z) in input.iter().enumerate() {
                    let angle = std::f64::consts::TAU * (j * k) as f64 / n as f64
                        * if inverse { 1.0 } else { -1.0 };
                    let (sin, cos) = angle.sin_cos();
                    real += z.re as f64 * cos - z.im as f64 * sin;
                    imaginary += z.re as f64 * sin + z.im as f64 * cos;
                }
                let tolerance = n as f64 * 2e-6;
                assert!(
                    (value.re as f64 - real).abs() <= tolerance,
                    "n={n} inverse={inverse} k={k} real: {value:?} vs {real}"
                );
                assert!(
                    (value.im as f64 - imaginary).abs() <= tolerance,
                    "n={n} inverse={inverse} k={k} imaginary: {value:?} vs {imaginary}"
                );
            }
        }
    }

    #[test]
    fn every_direct_codelet_transforms_complex_data_in_both_directions() {
        for n in 2..=128 {
            if codelets::supported(n) {
                compare_with_direct_sum(n);
            }
        }
    }

    #[test]
    fn prime_hartley_pairs_preserve_complex_frequency_signs() {
        for n in [17, 19, 23, 167] {
            compare_with_direct_sum(n);
        }
    }
}
