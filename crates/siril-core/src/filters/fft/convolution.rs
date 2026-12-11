// SPDX-License-Identifier: GPL-2.0-or-later
// FFTW 3.3.8 dft/{bluestein,rader}.c.
// Copyright (c) 2003, 2007-14 Matteo Frigo
// Copyright (c) 2003, 2007-14 Massachusetts Institute of Technology
// Distributed without warranty under GPL version 2 or any later version.

use super::{
    prime,
    schedule::{Backend, Scratch},
};
use rustfft::num_complex::Complex32;

pub(super) struct Layout {
    pub n: usize,
    pub input: usize,
    pub output: usize,
    pub input_reversed: bool,
    pub output_reversed: bool,
}

/// Exchange the physical real/imaginary pointers, as FFTW's extract_reim does.
#[inline]
pub(super) fn ordered(value: Complex32, reversed: bool) -> Complex32 {
    if reversed {
        Complex32::new(value.im, value.re)
    } else {
        value
    }
}

pub(super) struct Convolution {
    layout: Layout,
    state: State,
}
enum State {
    Bluestein {
        chirp: Vec<Complex32>,
        spectrum: Vec<Complex32>,
        work: Vec<Complex32>,
        fft: Backend,
    },
    Rader {
        input_indices: Vec<usize>,
        output_indices: Vec<usize>,
        omega: Vec<Complex32>,
        work: Vec<Complex32>,
        zero: Complex32,
        first: Backend,
        second: Backend,
    },
}

impl Convolution {
    pub(super) fn bluestein(
        layout: Layout,
        len: usize,
        mut fft: Backend,
        scratch: &mut Scratch,
    ) -> Self {
        let chirp = prime::bluestein_chirp(layout.n);
        let mut spectrum = prime::bluestein_spectrum_input(&chirp, len);
        fft.inplace(&mut spectrum, scratch);
        Self {
            layout,
            state: State::Bluestein {
                chirp,
                spectrum,
                work: vec![Complex32::default(); len],
                fft,
            },
        }
    }
    pub(super) fn rader(
        layout: Layout,
        first: Backend,
        second: Backend,
        mut kernel: Backend,
        scratch: &mut Scratch,
    ) -> Self {
        let (input_indices, output_indices) = prime::rader_indices(layout.n);
        let mut omega = prime::rader_omega(layout.n, &output_indices);
        kernel.inplace(&mut omega, scratch);
        let work = vec![Complex32::default(); layout.n - 1];
        Self {
            layout,
            state: State::Rader {
                input_indices,
                output_indices,
                omega,
                work,
                zero: Complex32::default(),
                first,
                second,
            },
        }
    }

    /// Gather everything before modifying an aliased output. All buffers and
    /// transformed chirps are reused across planes and vector-loop iterations.
    pub(super) fn load(&mut self, mut read: impl FnMut(usize) -> Complex32) {
        let layout = &self.layout;
        match &mut self.state {
            State::Bluestein { chirp, work, .. } => {
                for (i, w) in chirp.iter().enumerate() {
                    let value = ordered(read(i * layout.input), layout.input_reversed);
                    work[i] = prime::bluestein_prescale(value, *w);
                }
                work[layout.n..].fill(Complex32::default());
            }
            State::Rader {
                input_indices,
                work,
                zero,
                ..
            } => {
                *zero = ordered(read(0), layout.input_reversed);
                for (value, &index) in work.iter_mut().zip(input_indices.iter()) {
                    *value = ordered(read(index * layout.input), layout.input_reversed);
                }
            }
        }
    }

    pub(super) fn execute(
        &mut self,
        output: &mut [Complex32],
        origin: usize,
        scratch: &mut Scratch,
    ) {
        let layout = &self.layout;
        match &mut self.state {
            State::Bluestein {
                chirp,
                spectrum,
                work,
                fft,
            } => {
                fft.inplace(work, scratch);
                for (value, &weight) in work.iter_mut().zip(spectrum.iter()) {
                    *value = prime::bluestein_product(*value, weight);
                }
                // The source deliberately uses a forward FFT again; the
                // multiplication and final exchanged components encode IFFT.
                fft.inplace(work, scratch);
                for (i, &weight) in chirp.iter().enumerate() {
                    let value = prime::bluestein_postscale(work[i], weight);
                    output[origin + i * layout.output] = ordered(value, layout.output_reversed);
                }
            }
            State::Rader {
                output_indices,
                omega,
                work,
                zero,
                first,
                second,
                ..
            } => {
                let offset = origin + layout.output;
                first.process(work, 0, output, offset, scratch);
                let dc = ordered(output[offset], layout.output_reversed);
                output[origin] = ordered(
                    Complex32::new(zero.re + dc.re, zero.im + dc.im),
                    layout.output_reversed,
                );
                for (k, &weight) in omega.iter().enumerate() {
                    let index = origin + (k + 1) * layout.output;
                    let value = ordered(output[index], layout.output_reversed);
                    output[index] =
                        ordered(prime::rader_product(value, weight), layout.output_reversed);
                }
                let mut first_value = ordered(output[offset], layout.output_reversed);
                first_value.re += zero.re;
                first_value.im -= zero.im;
                output[offset] = ordered(first_value, layout.output_reversed);
                second.process(output, offset, work, 0, scratch);
                for (k, &index) in output_indices.iter().enumerate() {
                    let value = Complex32::new(work[k].re, -work[k].im);
                    output[origin + index * layout.output] = ordered(value, layout.output_reversed);
                }
            }
        }
    }
}
