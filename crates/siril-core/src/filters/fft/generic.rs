// SPDX-License-Identifier: GPL-2.0-or-later
// FFTW 3.3.8 dft/{dftw-generic,dftw-genericbuf}.c and kernel/trig.c.
// Copyright (c) 2003, 2007-14 Matteo Frigo
// Copyright (c) 2003, 2007-14 Massachusetts Institute of Technology
// Distributed without warranty under GPL version 2 or any later version.
// All strides are complex elements rather than FFTW's real-scalar strides.

use super::{
    convolution::ordered,
    plan::Twiddles,
    schedule::{Backend, Scratch},
};
use rustfft::num_complex::Complex32;

#[derive(Clone, Copy)]
pub(super) enum Decimation {
    Dit,
    Dif,
}

#[derive(Clone, Copy)]
pub(super) struct Layout {
    pub radix: usize,
    pub m: usize,
    pub rs: usize,
    pub ms: usize,
    pub vectors: usize,
    pub vs: usize,
    pub reversed: bool,
    pub decimation: Decimation,
    pub batch: Option<usize>,
}

pub(super) struct Generic {
    layout: Layout,
    child: Backend,
    state: State,
}

enum State {
    Unbuffered(Vec<Complex32>),
    Buffered {
        twiddles: Twiddles,
        buffer: Vec<Complex32>,
    },
}

impl Generic {
    pub(super) fn new(layout: Layout, child: Backend) -> Self {
        let twiddles = Twiddles::new(layout.radix * layout.m);
        let state = if let Some(batch) = layout.batch {
            debug_assert!(matches!(layout.decimation, Decimation::Dit));
            debug_assert!(batch > 0 && layout.m % batch == 0);
            State::Buffered {
                twiddles,
                buffer: vec![Complex32::default(); (layout.radix + 16) * batch],
            }
        } else {
            // TW_FULL swaps r and m for sequential access. The unused j=0
            // table row is omitted, along with the instruction's absent k=0.
            let mut factors = Vec::with_capacity((layout.radix - 1) * (layout.m - 1));
            for j in 1..layout.radix {
                for k in 1..layout.m {
                    factors.push(twiddles.get(j * k));
                }
            }
            State::Unbuffered(factors)
        };
        Self {
            layout,
            child,
            state,
        }
    }

    pub(super) fn process(&mut self, data: &mut [Complex32], offset: usize, scratch: &mut Scratch) {
        let data = &mut data[offset..];
        match &mut self.state {
            State::Unbuffered(factors) => {
                if matches!(self.layout.decimation, Decimation::Dit) {
                    multiply(&self.layout, factors, data);
                    self.child.inplace(data, scratch);
                } else {
                    self.child.inplace(data, scratch);
                    multiply(&self.layout, factors, data);
                }
            }
            State::Buffered { twiddles, buffer } => {
                let batch = self.layout.batch.unwrap();
                for vector in 0..self.layout.vectors {
                    let plane = &mut data[vector * self.layout.vs..];
                    for mb in (0..self.layout.m).step_by(batch) {
                        let me = mb + batch;
                        pack_batch(&self.layout, twiddles, mb, me, plane, buffer);
                        self.child.inplace(buffer, scratch);
                        unpack_batch(&self.layout, mb, me, buffer, plane);
                    }
                }
            }
        }
    }
}

fn multiply(layout: &Layout, factors: &[Complex32], data: &mut [Complex32]) {
    for vector in 0..layout.vectors {
        let origin = vector * layout.vs;
        for j in 1..layout.radix {
            let row = (j - 1) * (layout.m - 1);
            for k in 1..layout.m {
                let index = origin + j * layout.rs + k * layout.ms;
                let value = ordered(data[index], layout.reversed);
                let factor = factors[row + k - 1];
                // E is f32 in the single-precision generic twiddle kernel.
                // Do not replace this with a complex multiplication or FMA.
                let result = Complex32::new(
                    value.re * factor.re + value.im * factor.im,
                    value.im * factor.re - value.re * factor.im,
                );
                data[index] = ordered(result, layout.reversed);
            }
        }
    }
}

#[inline]
fn rotate(value: Complex32, (wr, wi): (f64, f64)) -> Complex32 {
    let xr = value.re as f64;
    let xi = value.im as f64;
    // rotate_sqrtn_table promotes the input to trigreal (f64), including
    // the unity rotations. Only the final components are rounded to f32.
    Complex32::new((xr * wr + xi * wi) as f32, (xi * wr - xr * wi) as f32)
}

fn pack_batch(
    layout: &Layout,
    twiddles: &Twiddles,
    mb: usize,
    me: usize,
    data: &[Complex32],
    buffer: &mut [Complex32],
) {
    for j in 0..layout.radix {
        for k in mb..me {
            let value = ordered(data[j * layout.rs + k * layout.ms], layout.reversed);
            buffer[j + (layout.radix + 16) * (k - mb)] = rotate(value, twiddles.get_f64(j * k));
        }
    }
}

fn unpack_batch(
    layout: &Layout,
    mb: usize,
    me: usize,
    buffer: &[Complex32],
    data: &mut [Complex32],
) {
    for k in mb..me {
        for j in 0..layout.radix {
            data[j * layout.rs + k * layout.ms] =
                ordered(buffer[j + (layout.radix + 16) * (k - mb)], layout.reversed);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn assert_bits(actual: Complex32, expected: Complex32) {
        assert_eq!(actual.re.to_bits(), expected.re.to_bits());
        assert_eq!(actual.im.to_bits(), expected.im.to_bits());
    }

    #[test]
    fn unbuffered_skips_axes_and_preserves_reversed_strided_vectors() {
        let layout = Layout {
            radix: 2,
            m: 2,
            rs: 5,
            ms: 2,
            vectors: 2,
            vs: 11,
            reversed: true,
            decimation: Decimation::Dit,
            batch: None,
        };
        let mut data = [Complex32::new(-0.0, -0.0); 24];
        data[8] = Complex32::new(2.0, 3.0);
        data[19] = Complex32::new(-4.0, 5.0);
        let mut expected = data;
        expected[8] = Complex32::new(-3.0, 2.0);
        expected[19] = Complex32::new(-5.0, -4.0);
        multiply(&layout, &[Twiddles::new(4).get(1)], &mut data[1..]);
        for (actual, expected) in data.into_iter().zip(expected) {
            assert_bits(actual, expected);
        }
    }

    #[test]
    fn buffered_rotation_rounds_only_after_double_precision_products() {
        // The binary64 representation of 3/5 times four is one binary64
        // ulp below the representation of 4/5 times three. Premature f32
        // twiddle rounding or f32 arithmetic instead produces zero.
        assert_bits(
            rotate(Complex32::new(4.0, -3.0), (0.6, 0.8)),
            Complex32::new(-2.0_f32.powi(-51), -5.0),
        );
    }

    #[test]
    fn buffered_packing_rotates_unity_and_keeps_batch_padding_untouched() {
        let layout = Layout {
            radix: 2,
            m: 4,
            rs: 9,
            ms: 2,
            vectors: 1,
            vs: 0,
            reversed: true,
            decimation: Decimation::Dit,
            batch: Some(2),
        };
        let mut data = [Complex32::new(-0.0, -0.0); 16];
        data[13] = Complex32::new(2.0, 3.0);
        data[15] = Complex32::new(4.0, -5.0);
        let untouched = Complex32::new(7.0, 11.0);
        let mut buffer = [untouched; 36];
        pack_batch(&layout, &Twiddles::new(8), 2, 4, &data, &mut buffer);
        assert_bits(buffer[0], Complex32::new(-0.0, 0.0));
        assert_bits(buffer[1], Complex32::new(2.0, -3.0));
        assert_bits(buffer[18], Complex32::new(-0.0, 0.0));
        assert_bits(
            buffer[19],
            Complex32::new(6.363_961, std::f32::consts::FRAC_1_SQRT_2),
        );
        for index in (2..18).chain(20..36) {
            assert_bits(buffer[index], untouched);
        }

        // Copy-back uses canonical child results, restoring physical pair
        // order without touching the rows outside this batch or stride gaps.
        buffer[1] = Complex32::new(13.0, 17.0);
        buffer[19] = Complex32::new(19.0, 23.0);
        let mut expected = data;
        expected[4] = Complex32::new(0.0, -0.0);
        expected[6] = Complex32::new(0.0, -0.0);
        expected[13] = Complex32::new(17.0, 13.0);
        expected[15] = Complex32::new(23.0, 19.0);
        unpack_batch(&layout, 2, 4, &buffer, &mut data);
        for (actual, expected) in data.into_iter().zip(expected) {
            assert_bits(actual, expected);
        }
    }
}
