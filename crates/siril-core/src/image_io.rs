// SPDX-License-Identifier: GPL-3.0-or-later
//! Import common still images as planar, bottom-up samples, as in Siril's
//! src/io/image_formats_internal.c and src/io/image_formats_libraries.c.

use crate::fits::{FitsImage, MAX_SAMPLES};
use image::{DynamicImage, ImageFormat, ImageReader, Limits};
use libjpeg_turbo_rs::{DctMethod, DecodeLimits, Decoder, PixelFormat};
use std::{
    fs::File,
    io::{self, BufReader, Read},
    path::Path,
};

const MAX_DECODE_BYTES: usize = 256 * 1024 * 1024;

/// Import families reported by the Siril CLI format inventory, in reference order.
const BASE_FORMATS: &[(&str, &[&str])] = &[
    ("FITS", &["fit", "fits", "fts"]),
    ("BMP", &["bmp"]),
    ("NetPBM", &["ppm", "pgm", "pnm"]),
    ("PIC", &["pic"]),
    ("TIFF", &["tif", "tiff"]),
    ("JPEG", &["jpg", "jpeg"]),
    ("PNG", &["png"]),
];

pub fn import_formats() -> impl Iterator<Item = (&'static str, &'static [&'static str])> {
    let enabled = crate::camera_codec::available();
    let (first, last) = BASE_FORMATS.split_at(4);
    first
        .iter()
        .copied()
        .chain(enabled.then_some(("RAW", crate::camera_codec::RAW)))
        .chain(last.iter().copied())
        .chain(enabled.then_some(("HEIF", crate::camera_codec::HEIF)))
}

pub(crate) fn supported_extension(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|ext| {
            import_formats()
                .flat_map(|(_, extensions)| extensions)
                .any(|supported| ext.eq_ignore_ascii_case(supported))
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
        "pgm" | "ppm" | "pnm" => return crate::netpbm::read(BufReader::new(File::open(path)?)),
        "pic" => return crate::pic::read(BufReader::new(File::open(path)?)),
        "tif" | "tiff" => ImageFormat::Tiff,
        _ if crate::camera_codec::RAW.contains(&extension.as_str()) => {
            return crate::camera_codec::open(path, true);
        }
        _ if crate::camera_codec::HEIF.contains(&extension.as_str()) => {
            return crate::camera_codec::open(path, false);
        }
        _ => return FitsImage::open(path),
    };
    let decoded = if format == ImageFormat::Jpeg {
        decode_jpeg(path)?
    } else {
        let mut reader = ImageReader::open(path)?;
        reader.set_format(format);
        let mut limits = Limits::default();
        limits.max_alloc = Some(MAX_DECODE_BYTES as u64);
        reader.limits(limits);
        reader.decode().map_err(io::Error::other)?
    };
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
    if matches!(format, ImageFormat::Png | ImageFormat::Tiff) {
        image.set_card("ROWORDER", "TOP-DOWN", "'TOP-DOWN'");
    }
    Ok(image)
}

// Siril leaves libjpeg's decoding defaults in place: accurate integer IDCT,
// fancy chroma upsampling and progressive block smoothing. Use the Rust
// libjpeg-compatible path rather than the generic image crate's JPEG backend.
fn decode_jpeg(path: &Path) -> io::Result<DynamicImage> {
    let mut bytes = Vec::new();
    File::open(path)?
        .take(MAX_DECODE_BYTES as u64 + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() > MAX_DECODE_BYTES {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "JPEG input exceeds size limit",
        ));
    }
    let mut limits = DecodeLimits::default();
    limits.max_pixels = MAX_SAMPLES as u64;
    limits.max_memory = Some(MAX_DECODE_BYTES as u64);
    let decoded = Decoder::new_with_limits(&bytes, limits)
        .map_err(io::Error::other)?
        .with_dct_method(DctMethod::IsLow)
        .with_fast_upsample(false)
        .with_block_smoothing(true)
        .decode_image()
        .map_err(io::Error::other)?;
    let (width, height) = (decoded.width as u32, decoded.height as u32);
    let image = match (decoded.precision, decoded.pixel_format) {
        (8, PixelFormat::Grayscale) => {
            image::GrayImage::from_raw(width, height, decoded.data).map(DynamicImage::ImageLuma8)
        }
        (8, PixelFormat::Rgb) => {
            image::RgbImage::from_raw(width, height, decoded.data).map(DynamicImage::ImageRgb8)
        }
        _ => {
            return Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "JPEG sample type is not supported",
            ));
        }
    };
    image.ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "invalid JPEG sample count"))
}
