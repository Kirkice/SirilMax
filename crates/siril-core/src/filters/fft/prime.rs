// SPDX-License-Identifier: GPL-2.0-or-later
// Adapted from FFTW 3.3.8 dft/bluestein.c, dft/rader.c and kernel/primes.c.
// Copyright (c) 2003, 2007-14 Matteo Frigo
// Copyright (c) 2003, 2007-14 Massachusetts Institute of Technology
//
// This program is free software; you can redistribute it and/or modify
// it under the terms of the GNU General Public License as published by
// the Free Software Foundation; either version 2 of the License, or
// (at your option) any later version.
// This program is distributed in the hope that it will be useful,
// but WITHOUT ANY WARRANTY; without even the implied warranty of
// MERCHANTABILITY or FITNESS FOR A PARTICULAR PURPOSE. See the
// GNU General Public License for more details.
// You should have received a copy of the GNU General Public License
// along with this program; if not, write to the Free Software
// Foundation, Inc., 51 Franklin Street, Fifth Floor, Boston, MA 02110-1301 USA.

use rustfft::num_complex::Complex32;

use super::plan::Twiddles;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Algorithm {
    Bluestein,
    Rader,
}

pub(super) fn smooth(mut n: usize) -> bool {
    if n == 0 {
        return false;
    }
    for p in [2, 3, 5] {
        while n % p == 0 {
            n /= p;
        }
    }
    n == 1
}

pub(super) fn convolution_len(n: usize, algorithm: Algorithm) -> Option<usize> {
    match algorithm {
        Algorithm::Rader => n.checked_sub(1).filter(|&len| len > 0),
        Algorithm::Bluestein => {
            let minimum = n.checked_mul(2)?.checked_sub(1)?;
            // Enumerate smooth numbers rather than scanning a potentially enormous gap.
            let mut best = None;
            let mut power2 = 1usize;
            loop {
                let mut power23 = power2;
                loop {
                    let mut candidate = power23;
                    while candidate < minimum {
                        let Some(next) = candidate.checked_mul(5) else {
                            break;
                        };
                        candidate = next;
                    }
                    if candidate >= minimum {
                        best = Some(best.map_or(candidate, |old: usize| old.min(candidate)));
                    }
                    let Some(next) = power23.checked_mul(3) else {
                        break;
                    };
                    if best.is_some_and(|bound| next >= bound) {
                        break;
                    }
                    power23 = next;
                }
                let Some(next) = power2.checked_mul(2) else {
                    break;
                };
                if best.is_some_and(|bound| next >= bound) {
                    break;
                }
                power2 = next;
            }
            best
        }
    }
}

pub(super) fn bluestein_chirp(n: usize) -> Vec<Complex32> {
    let n2 = n.checked_mul(2).expect("Bluestein size overflow");
    assert!(n > 0);
    let twiddles = Twiddles::new(n2);
    let mut square = 0u128;
    (0..n)
        .map(|k| {
            let w = twiddles.get((square % n2 as u128) as usize);
            // FFTW's square recurrence, with a widened accumulator for overflow safety.
            square += 2 * k as u128 + 1;
            while square > n2 as u128 {
                square -= n2 as u128;
            }
            w
        })
        .collect()
}

pub(super) fn bluestein_spectrum_input(chirp: &[Complex32], len: usize) -> Vec<Complex32> {
    assert!(!chirp.is_empty());
    assert!(len >= chirp.len().checked_mul(2).unwrap() - 1);
    let mut spectrum = vec![Complex32::new(0.0, 0.0); len];
    let scale = len as f32;
    spectrum[0] = Complex32::new(chirp[0].re / scale, chirp[0].im / scale);
    for (i, w) in chirp.iter().enumerate().skip(1) {
        let normalized = Complex32::new(w.re / scale, w.im / scale);
        spectrum[i] = normalized;
        spectrum[len - i] = normalized;
    }
    spectrum
}

#[inline]
pub(super) fn bluestein_prescale(x: Complex32, w: Complex32) -> Complex32 {
    Complex32::new(x.re * w.re + x.im * w.im, x.im * w.re - x.re * w.im)
}

#[inline]
pub(super) fn bluestein_product(x: Complex32, w: Complex32) -> Complex32 {
    Complex32::new(x.im * w.re + x.re * w.im, x.re * w.re - x.im * w.im)
}

#[inline]
pub(super) fn bluestein_postscale(x: Complex32, w: Complex32) -> Complex32 {
    bluestein_prescale(Complex32::new(x.im, x.re), w)
}

fn mul_mod(x: usize, y: usize, modulus: usize) -> usize {
    ((x as u128 * y as u128) % modulus as u128) as usize
}

fn power_mod(mut base: usize, mut exponent: usize, modulus: usize) -> usize {
    let mut result = 1;
    while exponent != 0 {
        if exponent & 1 != 0 {
            result = mul_mod(result, base, modulus);
        }
        exponent >>= 1;
        if exponent != 0 {
            base = mul_mod(base, base, modulus);
        }
    }
    result
}

// Like FFTW find_generator, choose the smallest primitive root of the prime n.
fn find_generator(n: usize) -> usize {
    if n == 2 {
        return 1;
    }
    let mut factors = [0usize; 16];
    let mut count = 0;
    let mut remaining = n - 1;
    let mut divisor = 2;
    while divisor <= remaining / divisor {
        if remaining % divisor == 0 {
            factors[count] = divisor;
            count += 1;
            while remaining % divisor == 0 {
                remaining /= divisor;
            }
        }
        divisor = if divisor == 2 { 3 } else { divisor + 2 };
    }
    if remaining > 1 {
        factors[count] = remaining;
        count += 1;
    }
    (2..n)
        .find(|&g| {
            factors[..count]
                .iter()
                .all(|&p| power_mod(g, (n - 1) / p, n) != 1)
        })
        .expect("Rader requires a prime size")
}

/// The caller supplies a prime size, as required by FFTW's Rader solver.
pub(super) fn rader_indices(n: usize) -> (Vec<usize>, Vec<usize>) {
    assert!(n >= 2);
    let generator = find_generator(n);
    let inverse = power_mod(generator, n - 2, n);
    let mut input = Vec::with_capacity(n - 1);
    let mut output = Vec::with_capacity(n - 1);
    let (mut g, mut ginv) = (1, 1);
    for _ in 0..n - 1 {
        input.push(g);
        output.push(ginv);
        g = mul_mod(g, generator, n);
        ginv = mul_mod(ginv, inverse, n);
    }
    (input, output)
}

pub(super) fn rader_omega(n: usize, output_indices: &[usize]) -> Vec<Complex32> {
    assert_eq!(output_indices.len(), n - 1);
    let twiddles = Twiddles::new(n);
    let scale = (n - 1) as f64;
    output_indices
        .iter()
        .map(|&index| {
            let (real, imaginary) = twiddles.get_f64(index);
            Complex32::new((real / scale) as f32, (-imaginary / scale) as f32)
        })
        .collect()
}

#[inline]
pub(super) fn rader_product(spectrum: Complex32, omega: Complex32) -> Complex32 {
    Complex32::new(
        omega.re * spectrum.re - omega.im * spectrum.im,
        -(omega.re * spectrum.im + omega.im * spectrum.re),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rader_permutations_use_smallest_primitive_root() {
        for (n, generator) in [(2, 1), (3, 2), (5, 2), (17, 3), (173, 2), (257, 3)] {
            let (input, output) = rader_indices(n);
            assert_eq!(find_generator(n), generator);
            let mut sorted = input.clone();
            sorted.sort_unstable();
            assert_eq!(sorted, (1..n).collect::<Vec<_>>());
            sorted.clone_from(&output);
            sorted.sort_unstable();
            assert_eq!(sorted, (1..n).collect::<Vec<_>>());
            for (&i, &o) in input.iter().zip(&output) {
                assert_eq!(mul_mod(i, o, n), 1);
            }
        }
    }

    #[test]
    fn chirp_and_symmetric_embedding_preserve_normalization_order() {
        let n = 17;
        let chirp = bluestein_chirp(n);
        let twiddles = Twiddles::new(2 * n);
        for (k, &w) in chirp.iter().enumerate() {
            assert_eq!(w, twiddles.get(k * k % (2 * n)));
        }
        let len = convolution_len(n, Algorithm::Bluestein).unwrap();
        let embedded = bluestein_spectrum_input(&chirp, len);
        for (i, w) in chirp.iter().enumerate() {
            let expected = Complex32::new(w.re / len as f32, w.im / len as f32);
            assert_eq!(embedded[i], expected);
            if i != 0 {
                assert_eq!(embedded[len - i], expected);
            }
        }
        assert!(
            embedded[n..=len - n]
                .iter()
                .all(|&x| x == Complex32::new(0.0, 0.0))
        );
    }

    #[test]
    fn product_signs_include_native_negative_zero() {
        let zero = Complex32::new(0.0, 0.0);
        let one = Complex32::new(1.0, 0.0);
        let rader = rader_product(zero, one);
        assert_eq!(rader.re.to_bits(), 0.0f32.to_bits());
        assert_eq!(rader.im.to_bits(), (-0.0f32).to_bits());
        let blue = bluestein_product(Complex32::new(-0.0, -0.0), one);
        assert_eq!(blue.re.to_bits(), (-0.0f32).to_bits());
        assert_eq!(blue.im.to_bits(), 0.0f32.to_bits());
        let x = Complex32::new(2.0, 3.0);
        let w = Complex32::new(5.0, 7.0);
        assert_eq!(bluestein_prescale(x, w), Complex32::new(31.0, 1.0));
        assert_eq!(bluestein_product(x, w), Complex32::new(29.0, -11.0));
        assert_eq!(bluestein_postscale(x, w), Complex32::new(29.0, -11.0));
    }

    #[test]
    fn convolution_sizes_reject_overflow_and_keep_rader_length() {
        assert_eq!(convolution_len(0, Algorithm::Bluestein), None);
        assert_eq!(convolution_len(usize::MAX, Algorithm::Bluestein), None);
        assert_eq!(
            convolution_len(usize::MAX / 2 + 1, Algorithm::Bluestein),
            None
        );
        assert_eq!(convolution_len(17, Algorithm::Bluestein), Some(36));
        assert_eq!(convolution_len(173, Algorithm::Bluestein), Some(360));
        assert_eq!(convolution_len(173, Algorithm::Rader), Some(172));
        assert_eq!(convolution_len(257, Algorithm::Rader), Some(256));
        assert_eq!(convolution_len(1, Algorithm::Rader), None);
    }
}
