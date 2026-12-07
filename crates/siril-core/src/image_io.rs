// SPDX-License-Identifier: GPL-3.0-or-later
//! Import common still images as planar, bottom-up samples, as in Siril's
//! src/io/image_formats_internal.c and src/io/image_formats_libraries.c.

use crate::fits::{FitsImage, MAX_SAMPLES};
use image::{DynamicImage, ImageFormat, ImageReader, Limits};
use std::{io, path::Path};

pub(crate) fn supported_extension(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|ext| {
            matches!(
                ext.to_ascii_lowercase().as_str(),
                "fit"
                    | "fits"
                    | "fts"
                    | "bmp"
                    | "jpg"
                    | "jpeg"
                    | "png"
                    | "pgm"
                    | "ppm"
                    | "pnm"
                    | "tif"
                    | "tiff"
            )
        })
}

pub fn open(path: impl AsRef<Path>) -> io::Result<FitsImage> {
    let path = path.as_ref();
    let extension = path
        .extension()
        .and_then(|ext| ext.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    let format = match extension.as_str() {
        "bmp" => ImageFormat::Bmp,
        "jpg" | "jpeg" => ImageFormat::Jpeg,
        "png" => ImageFormat::Png,
        "pgm" | "ppm" | "pnm" => ImageFormat::Pnm,
        "tif" | "tiff" => ImageFormat::Tiff,
        _ => return FitsImage::open(path),
    };
    let mut reader = ImageReader::open(path)?;
    reader.set_format(format);
    let mut limits = Limits::default();
    limits.max_alloc = Some(256 * 1024 * 1024);
    reader.limits(limits);
    let decoded = reader.decode().map_err(io::Error::other)?;
    let (width, height) = (decoded.width(), decoded.height());
    let (channels, byte) = match &decoded {
        DynamicImage::ImageLuma8(_) | DynamicImage::ImageLumaA8(_) => (1, true),
        DynamicImage::ImageRgb8(_) | DynamicImage::ImageRgba8(_) => (3, true),
        DynamicImage::ImageLuma16(_) | DynamicImage::ImageLumaA16(_) => (1, false),
        DynamicImage::ImageRgb16(_) | DynamicImage::ImageRgba16(_) => (3, false),
        _ => {
            return Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "image sample type is not supported yet",
            ));
        }
    };
    let size = (width as usize)
        .checked_mul(height as usize)
        .and_then(|size| size.checked_mul(channels))
        .filter(|&size| (1..=MAX_SAMPLES).contains(&size))
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "invalid image dimensions"))?;
    let mut samples = Vec::new();
    samples.try_reserve_exact(size).map_err(io::Error::other)?;
    fn planes<T: Copy + Into<f64>>(
        dst: &mut Vec<f64>,
        src: &[T],
        width: u32,
        stride: usize,
        channels: usize,
    ) {
        for channel in 0..channels {
            for row in src.chunks_exact(width as usize * stride).rev() {
                dst.extend(row.chunks_exact(stride).map(|pixel| pixel[channel].into()));
            }
        }
    }
    macro_rules! collect {
        ($($kind:ident: $stride:literal),+ $(,)?) => {
            match decoded {
                $(DynamicImage::$kind(buf) => planes(&mut samples, buf.as_raw(), width, $stride, channels),)+
                _ => unreachable!("sample type checked above"),
            }
        };
    }
    collect!(ImageLuma8: 1, ImageLumaA8: 2, ImageRgb8: 3, ImageRgba8: 4,
             ImageLuma16: 1, ImageLumaA16: 2, ImageRgb16: 3, ImageRgba16: 4);
    let mut image = FitsImage::from_unsigned(width, height, channels, byte, samples, &[]);
    for key in ["XBINNING", "YBINNING"] {
        image.set_card(key, "1", "1");
    }
    if matches!(
        format,
        ImageFormat::Png | ImageFormat::Tiff | ImageFormat::Pnm
    ) {
        image.set_card("ROWORDER", "TOP-DOWN", "'TOP-DOWN'");
    }
    Ok(image)
}
