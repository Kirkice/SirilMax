// SPDX-License-Identifier: GPL-3.0-or-later
//! Siril 0.99.11 (5a770750), filters/fft.c and core/command.c process_fft.
//! Spectra are normalized independently per plane, using native DFT FITS keys.

use std::{f32::consts::PI, io};

use rustfft::num_complex::Complex32;

use crate::fits::FitsImage;

mod codelets;
mod convolution;
mod direct2;
mod generic;
mod layout;
mod math;
#[cfg(test)]
mod oracle_layout_cases;
mod plan;
mod prime;
mod scalar;
mod scalar_twiddle;
mod schedule;
mod twiddle;

use schedule::Transform;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Order {
    /// Siril's TYPE_CENTERED = 0 (also the command-line default).
    Centered,
    Regular,
}

impl Order {
    fn keyword(self) -> &'static str {
        match self {
            Self::Centered => "CENTERED",
            Self::Regular => "REGULAR",
        }
    }
}

fn invalid(message: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, message)
}

fn layout(image: &FitsImage) -> io::Result<(usize, usize, bool)> {
    let width = image.width() as usize;
    let height = image.height() as usize;
    let count = width
        .checked_mul(height)
        .and_then(|n| n.checked_mul(image.channels()))
        .filter(|&n| n != 0 && n == image.samples().len());
    if count.is_none() || !matches!(image.channels(), 1 | 3) {
        return Err(invalid(
            "FFT requires a nonempty mono or RGB image with consistent dimensions",
        ));
    }
    let float = image.unscaled_float();
    if !float && !(image.unscaled_integer() && !image.signed_short()) {
        return Err(invalid(
            "FFT requires unsigned 8/16-bit or unscaled 32-bit float FITS",
        ));
    }
    Ok((width, height, float))
}

// new_fit_image in Siril intentionally starts with no source observation/WCS/DFT metadata.
fn fresh(image: &FitsImage, float: bool, samples: Vec<f64>) -> FitsImage {
    let template = FitsImage::from_unsigned(
        image.width(),
        image.height(),
        image.channels(),
        false,
        Vec::new(),
        &[],
    );
    template.processed_image(if float { -32 } else { 16 }, samples, None)
}

fn word(value: f32) -> f64 {
    if value < 0.5 {
        0.0
    } else if value >= 65534.5 {
        65535.0
    } else {
        // Float-to-integer conversion also gives zero for the zero-spectrum NaN.
        (value + 0.5) as u16 as f64
    }
}

/// Forward transform in Siril's CLI ordering (CENTERED, not REGULAR).
/// The input is unchanged; both returned images have fresh headers.
/// Replace the current image with the returned modulus after saving both spectra.
pub fn forward(image: &FitsImage) -> io::Result<(FitsImage, FitsImage)> {
    forward_ordered(image, Order::Centered)
}

pub fn forward_ordered(image: &FitsImage, order: Order) -> io::Result<(FitsImage, FitsImage)> {
    let (width, height, float) = layout(image)?;
    let size = width * height;
    let mut transform = Transform::new(width, height, false)?;
    let mut frequency = vec![Complex32::default(); size];
    let mut modulus = vec![0.0; image.samples().len()];
    let mut phase = vec![0.0; image.samples().len()];
    let mut norms = Vec::with_capacity(image.channels());
    for channel in 0..image.channels() {
        let offset = channel * size;
        for (out, &value) in frequency
            .iter_mut()
            .zip(&image.samples()[offset..offset + size])
        {
            *out = Complex32::new(value as f32, 0.0);
        }
        transform.process(&mut frequency);
        let maximum = frequency.iter().fold(0.0_f32, |maximum, value| {
            maximum.max(math::hypot(value.re, value.im))
        });
        // In the C expression, both operands are float, before storage in a double.
        norms.push(if float { maximum } else { maximum / 65535.0 } as f64);
        for y in 0..height {
            for x in 0..width {
                // Match centered_*'s gather, including the asymmetric shift on odd axes.
                let source = if order == Order::Centered {
                    ((y + height / 2) % height) * width + (x + width / 2) % width
                } else {
                    y * width + x
                };
                let value = frequency[source];
                let amplitude = math::hypot(value.re, value.im);
                let angle = math::atan2(value.im, value.re);
                let destination = offset + y * width + x;
                if float {
                    modulus[destination] = (amplitude / maximum) as f64;
                    phase[destination] = ((angle + PI) / (2.0 * PI)) as f64;
                } else {
                    modulus[destination] = word(amplitude * 65535.0 / maximum);
                    phase[destination] = word((angle + PI) * 65535.0 / (2.0 * PI));
                }
            }
        }
    }
    let mut modulus = fresh(image, float, modulus);
    let mut phase = fresh(image, float, phase);
    modulus.set_card("DFTTYPE", "SPECTRUM", "'SPECTRUM'");
    phase.set_card("DFTTYPE", "PHASE", "'PHASE'");
    for image in [&mut modulus, &mut phase] {
        image.set_card("DFTORD", order.keyword(), &format!("'{}'", order.keyword()));
    }
    for (channel, norm) in norms.into_iter().enumerate() {
        // Siril writes positive modulus coefficients only; phase has no DFTNORM keys.
        if norm > 0.0 {
            let value = norm.to_string();
            // CFITSIO's TDOUBLE default writes 15 significant decimal digits.
            // Keep the exact in-memory coefficient, but match the persisted
            // value: multiplying a WORD can otherwise cross an f32 tie.
            let encoded = format!("{norm:.14E}");
            modulus.set_card(&format!("DFTNORM{channel}"), &value, &encoded);
        }
    }
    Ok((modulus, phase))
}

/// Invert a native Siril SPECTRUM/PHASE pair. Result metadata is fresh, not inherited
/// from either spectrum. Missing normalization coefficients mean zero, as in readfits.
pub fn inverse(modulus: &FitsImage, phase: &FitsImage) -> io::Result<FitsImage> {
    let (width, height, float) = layout(modulus)?;
    let phase_layout = layout(phase)?;
    if (width, height, float) != phase_layout || modulus.channels() != phase.channels() {
        return Err(invalid(
            "FFT modulus and phase dimensions, channels and sample types must match",
        ));
    }
    let order = match modulus.keyword("DFTORD") {
        Some("CENTERED") => Order::Centered,
        Some("REGULAR") => Order::Regular,
        _ => return Err(invalid("There is something wrong in your files")),
    };
    if modulus.keyword("DFTTYPE") != Some("SPECTRUM") || phase.keyword("DFTTYPE") != Some("PHASE") {
        return Err(invalid("FFT requires a SPECTRUM modulus and PHASE image"));
    }
    if phase.keyword("DFTORD") != Some(order.keyword()) {
        return Err(invalid("FFT modulus and phase ordering must match"));
    }
    let norms: Vec<f64> = (0..modulus.channels())
        .map(|channel| {
            let key = format!("DFTNORM{channel}");
            let value = match modulus.keyword(&key) {
                None => 0.0,
                Some(value) => value
                    .replace(['D', 'd'], "E")
                    .parse::<f64>()
                    .map_err(|_| invalid("FFT normalization coefficient is invalid"))?,
            };
            if !value.is_finite() || value < 0.0 {
                return Err(invalid(
                    "FFT normalization coefficient must be finite and nonnegative",
                ));
            }
            Ok(value)
        })
        .collect::<io::Result<_>>()?;
    let size = width * height;
    let mut transform = Transform::new(width, height, true)?;
    let mut frequency = vec![Complex32::default(); size];
    let mut samples = vec![0.0; modulus.samples().len()];
    for (channel, norm) in norms.into_iter().enumerate() {
        let offset = channel * size;
        for y in 0..height {
            for x in 0..width {
                let source = offset
                    + if order == Order::Centered {
                        ((y + height - height / 2) % height) * width
                            + (x + width - width / 2) % width
                    } else {
                        y * width + x
                    };
                // dft.norm is a double in Siril; the product is rounded back to float.
                let amplitude = (modulus.samples()[source] as f32 as f64 * norm) as f32;
                let mut angle = phase.samples()[source] as f32
                    * if float { 2.0 * PI } else { 2.0 * PI / 65535.0 };
                angle -= PI;
                let (sine, cosine) = math::sin_cos(angle);
                frequency[y * width + x] = Complex32::new(amplitude * cosine, amplitude * sine);
            }
        }
        transform.process(&mut frequency);
        for (output, value) in samples[offset..offset + size].iter_mut().zip(&frequency) {
            let value = value.re / size as f32;
            *output = if float { value as f64 } else { word(value) };
        }
    }
    Ok(fresh(modulus, float, samples))
}

/// Safe equivalent of command.c's current-image-dependent inverse. Upstream uses
/// the current dimensions/type/channel count to allocate and traverse the result;
/// inconsistent inputs cause out-of-bounds accesses there, and are rejected here.
pub fn inverse_for(
    current: &FitsImage,
    modulus: &FitsImage,
    phase: &FitsImage,
) -> io::Result<FitsImage> {
    if layout(current)? != layout(modulus)? || current.channels() != modulus.channels() {
        return Err(invalid(
            "FFT current image and spectra dimensions, channels and sample types must match",
        ));
    }
    inverse(modulus, phase)
}
