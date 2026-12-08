// SPDX-License-Identifier: GPL-3.0-or-later
//! Binary Netpbm import, with explicit sample and FITS row ordering.

use crate::fits::{FitsImage, MAX_SAMPLES};
use std::io::{self, Read};

const MAX_HEADER_BYTES: u64 = 64 * 1024;

pub(super) fn read(mut input: impl Read) -> io::Result<FitsImage> {
    // Limit just the header, not the raster. The final token consumes exactly
    // one whitespace byte: '#' and whitespace are valid first pixel values.
    let mut header = input.by_ref().take(MAX_HEADER_BYTES);
    let channels = match token(&mut header)?.as_slice() {
        b"P5" => 1,
        b"P6" => 3,
        _ => return Err(unsupported("Netpbm import requires binary P5 or P6")),
    };
    let width = decimal(&mut header)?;
    let height = decimal(&mut header)?;
    let maxval = decimal(&mut header)?;
    // Siril accepts these MAXVALs and keeps words in the range they were
    // stored in, including 32767 (do not stretch it to 65535).
    let sample_bytes = match maxval {
        255 => 1,
        32767 | 65535 => 2,
        _ => return Err(unsupported("Netpbm MAXVAL must be 255, 32767 or 65535")),
    };
    let area = (width as usize)
        .checked_mul(height as usize)
        .filter(|&v| v > 0 && v <= MAX_SAMPLES / channels)
        .ok_or_else(|| invalid("invalid Netpbm image dimensions"))?;
    let row_len = width as usize * channels * sample_bytes;
    let mut pixels = vec_with_size(area * channels, 0.0)?;
    let mut row = vec_with_size(row_len, 0_u8)?;
    for y in (0..height as usize).rev() {
        input.read_exact(&mut row)?;
        let start = y * width as usize;
        for (i, raw) in row.chunks_exact(sample_bytes).enumerate() {
            let sample = if sample_bytes == 1 {
                u16::from(raw[0])
            } else {
                u16::from_be_bytes([raw[0], raw[1]])
            };
            if u32::from(sample) > maxval {
                return Err(invalid("Netpbm sample exceeds MAXVAL"));
            }
            pixels[(i % channels) * area + start + i / channels] = f64::from(sample);
        }
    }
    let mut image =
        FitsImage::from_unsigned(width, height, channels, sample_bytes == 1, pixels, &[]);
    for key in ["XBINNING", "YBINNING"] {
        image.set_card(key, "1", "1");
    }
    image.set_card("ROWORDER", "TOP-DOWN", "'TOP-DOWN'");
    Ok(image)
}

fn decimal(input: &mut impl Read) -> io::Result<u32> {
    let field = token(input)?;
    if !field.iter().all(u8::is_ascii_digit) {
        return Err(invalid("invalid Netpbm header number"));
    }
    std::str::from_utf8(&field)
        .unwrap()
        .parse()
        .map_err(|_| invalid("Netpbm header number is too large"))
}

fn token(input: &mut impl Read) -> io::Result<Vec<u8>> {
    fn byte(input: &mut impl Read) -> io::Result<u8> {
        let mut one = [0];
        input.read_exact(&mut one)?;
        Ok(one[0])
    }
    let first = loop {
        match byte(input)? {
            b'#' => while !matches!(byte(input)?, b'\r' | b'\n') {},
            c if c.is_ascii_whitespace() => (),
            c => break c,
        }
    };
    let mut field = vec![first];
    loop {
        let c = byte(input)?;
        if c.is_ascii_whitespace() {
            return Ok(field);
        }
        if field.len() >= 10 {
            return Err(invalid("Netpbm header token is too long"));
        }
        field.push(c);
    }
}

fn vec_with_size<T: Clone>(len: usize, value: T) -> io::Result<Vec<T>> {
    let mut values = Vec::new();
    values.try_reserve_exact(len).map_err(io::Error::other)?;
    values.resize(len, value);
    Ok(values)
}

fn invalid(message: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}

fn unsupported(message: &str) -> io::Error {
    io::Error::new(io::ErrorKind::Unsupported, message)
}
