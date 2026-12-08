// SPDX-License-Identifier: GPL-3.0-or-later
// IRIS PIC layout follows Siril src/io/image_formats_internal.c.
// Copyright (C) 2005-2011 Francois Meyer and (C) 2012-2021 team free-astro.

use crate::fits::{FitsImage, MAX_SAMPLES};
use std::io::{self, Read};

pub(super) fn read(mut input: impl Read) -> io::Result<FitsImage> {
    let mut header = [0u8; 290];
    input.read_exact(&mut header)?;
    if header[..4] != 0x0122_31fc_u32.to_le_bytes() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "Wrong magic cookie in PIC file. This image is not supported.",
        ));
    }
    let field = |i| u16::from_le_bytes([header[i], header[i + 1]]);
    let (width, height, channels) = (
        u32::from(field(68)),
        u32::from(field(70)),
        usize::from(field(92)),
    );
    if !matches!(channels, 1 | 3) {
        return Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "Sorry but Siril cannot open this file.",
        ));
    }
    let count = (width as usize)
        .checked_mul(height as usize)
        .and_then(|size| size.checked_mul(channels))
        .filter(|&size| (1..=MAX_SAMPLES).contains(&size))
        .ok_or_else(|| {
            io::Error::new(io::ErrorKind::InvalidData, "invalid PIC image dimensions")
        })?;
    let mut samples = Vec::new();
    // PIC stores planar signed words in FITS row order, with no row padding.
    let mut buffer = [0u8; 8192];
    while samples.len() < count {
        let words = (count - samples.len()).min(buffer.len() / 2);
        let bytes = &mut buffer[..words * 2];
        input.read_exact(bytes)?;
        samples.try_reserve(words).map_err(io::Error::other)?;
        samples.extend(
            bytes
                .chunks_exact(2)
                .map(|p| f64::from(i16::from_le_bytes([p[0], p[1]]))),
        );
    }
    let mut image = FitsImage::from_signed_short(width, height, channels, samples);
    for (key, value) in [("XBINNING", field(88)), ("YBINNING", field(90))] {
        if value != 0 {
            let number = value.to_string();
            image.set_card(key, &number, &number);
        }
    }
    Ok(image)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_truncation_before_allocating_the_declared_frame() {
        let mut header = [0; 290];
        header[..4].copy_from_slice(&0x0122_31fc_u32.to_le_bytes());
        header[68] = 4;
        header[70] = 3;
        header[92] = 1;
        assert_eq!(
            read(&header[..]).unwrap_err().kind(),
            io::ErrorKind::UnexpectedEof
        );
        header[0] = 0;
        assert_eq!(
            read(&header[..]).unwrap_err().kind(),
            io::ErrorKind::InvalidData
        );
    }
}
