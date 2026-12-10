// SPDX-License-Identifier: GPL-3.0-or-later
// Port of Siril 0.99.11 src/io/image_formats_internal.c (savebmp,
// saveNetPBM/savepgm/saveppm) and src/io/image_formats_libraries.c
// (savepng, savejpg, savetif). Copyright (C) 2012-2021 team free-astro.
//! Still-image export: BMP, NetPBM, PNG, JPEG and TIFF.
//!
//! FITS stores rows bottom-up, so every writer that emits top-down rows walks
//! the samples plane by plane from the last stored row to the first. Siril's
//! writers keep the `pdata` sample range, which means an 8-bit source image is
//! rescaled by `255/65535`, `65535/255` or `257` depending on the format; that
//! decision uses the source `BITPIX` and is reproduced here as
//! [`source_is_byte`].

use crate::fits::FitsImage;
use crate::stats::float_to_ushort_range;
use std::{
    fs,
    io::{self, BufWriter, Write},
    path::{Path, PathBuf},
};

/// `UCHAR_MAX` as a double, from core/siril.h.
pub const UCHAR_MAX_DOUBLE: f64 = 255.0;
/// `USHRT_MAX` as a double, from core/siril.h.
pub const USHRT_MAX_DOUBLE: f64 = 65535.0;

/// `round_to_BYTE()` from core/utils.c
pub fn round_to_byte(x: f64) -> u8 {
    if x <= 0.0 {
        0
    } else if x > UCHAR_MAX_DOUBLE {
        u8::MAX
    } else {
        (x + 0.5) as u8
    }
}

/// `roundf_to_BYTE()` from core/utils.c
pub fn roundf_to_byte(f: f32) -> u8 {
    if f < 0.5_f32 {
        0
    } else if f >= UCHAR_MAX_DOUBLE as f32 - 0.5_f32 {
        u8::MAX
    } else {
        (f + 0.5_f32) as u8
    }
}

/// `float_to_uchar_range()` from core/utils.c
pub fn float_to_uchar_range(f: f32) -> u8 {
    roundf_to_byte(f * UCHAR_MAX_DOUBLE as f32)
}

/// `fit->orig_bitpix == BYTE_IMG`, i.e. the samples still hold 0..255.
fn source_is_byte(image: &FitsImage) -> bool {
    image.bitpix() == 8
}

fn is_float(image: &FitsImage) -> bool {
    image.bitpix() < 0
}

/// Append `extension` unless the name already ends with it (`g_str_has_suffix`,
/// which is case sensitive).
fn with_extension(name: &Path, extension: &str) -> PathBuf {
    let text = name.to_string_lossy();
    if text.ends_with(extension) {
        name.to_path_buf()
    } else {
        let mut owned = name.to_path_buf().into_os_string();
        owned.push(extension);
        PathBuf::from(owned)
    }
}

/// Rows of `image` in top-down order, each a `Vec` of the selected channel.
fn top_down_channels(image: &FitsImage) -> Vec<&[f64]> {
    (0..image.channels())
        .filter_map(|channel| image.plane(channel))
        .collect()
}

/// A stored sample converted to the 16-bit range Siril's writers use.
fn stored_ushort(image: &FitsImage, sample: f64) -> u16 {
    if is_float(image) {
        float_to_ushort_range(sample as f32)
    } else {
        sample as u16
    }
}

/// A stored sample converted to the 8-bit range, honouring the byte rescale.
fn stored_byte(image: &FitsImage, sample: f64, norm: f64) -> u8 {
    if is_float(image) {
        float_to_uchar_range(sample as f32)
    } else {
        round_to_byte(sample * norm)
    }
}

/// `savebmp()`: 24-bit BMP written bottom-up with BGR samples.
///
/// The caller supplies the complete name: `process_savebmp()` appends `.bmp`
/// unconditionally, so `savebmp foo.bmp` writes `foo.bmp.bmp`.
pub fn save_bmp(filename: &Path, image: &FitsImage) -> io::Result<()> {
    let width = image.width() as usize;
    let height = image.height() as usize;
    let padsize = (4 - (width as usize * 3) % 4) % 4;
    let datasize = width as usize * height as usize * 3 + padsize * height as usize;
    let filesize = datasize + 14 + 40;
    let norm = if source_is_byte(image) {
        1.0
    } else {
        UCHAR_MAX_DOUBLE / USHRT_MAX_DOUBLE
    };
    let mut header = Vec::with_capacity(54);
    header.extend_from_slice(b"BM");
    header.extend_from_slice(&(filesize as u32).to_le_bytes());
    header.extend_from_slice(&[0, 0, 0, 0]);
    header.extend_from_slice(&54_u32.to_le_bytes());
    header.extend_from_slice(&40_u32.to_le_bytes());
    header.extend_from_slice(&(width as u32).to_le_bytes());
    header.extend_from_slice(&(height as u32).to_le_bytes());
    header.extend_from_slice(&1_u16.to_le_bytes());
    header.extend_from_slice(&24_u16.to_le_bytes());
    header.extend_from_slice(&0_u32.to_le_bytes()); // compression
    header.extend_from_slice(&0_u32.to_le_bytes()); // image bits size
    // Upstream stores `datasize` in the horizontal resolution slot and leaves
    // the image size at zero; keep that layout so files match byte for byte.
    header.extend_from_slice(&(datasize as u32).to_le_bytes());
    header.extend_from_slice(&0_u32.to_le_bytes());
    header.extend_from_slice(&0_u32.to_le_bytes());
    header.extend_from_slice(&0_u32.to_le_bytes());
    let planes = top_down_channels(image);
    let pad = vec![b'0'; padsize];
    let mut writer = BufWriter::new(fs::File::create(filename)?);
    writer.write_all(&header)?;
    // `savebmp()` walks `gbuf[..]++` sequentially while counting rows, so the
    // BMP ends up with the stored (bottom-up) rows in bottom-up BMP order.
    for row in 0..height {
        for col in 0..width {
            let index = row * width + col;
            let red = planes[0][index];
            let (green, blue) = if planes.len() == 3 {
                (planes[1][index], planes[2][index])
            } else {
                (red, red)
            };
            writer.write_all(&[
                stored_byte(image, blue, norm),
                stored_byte(image, green, norm),
                stored_byte(image, red, norm),
            ])?;
        }
        writer.write_all(&pad)?;
    }
    writer.flush()
}

/// `savepgm()`: binary P5, 16-bit big-endian samples.
pub fn save_pgm(filename: &Path, image: &FitsImage) -> io::Result<()> {
    let width = image.width() as usize;
    let height = image.height() as usize;
    let norm = if source_is_byte(image) {
        USHRT_MAX_DOUBLE / UCHAR_MAX_DOUBLE
    } else {
        1.0
    };
    let plane = image.plane(0).unwrap_or_default();
    let mut writer = BufWriter::new(fs::File::create(filename)?);
    write!(
        writer,
        "P5\n# CREATOR : SIRIL\n{} {}\n{}\n",
        image.width(),
        image.height(),
        u16::MAX
    )?;
    let mut buffer = Vec::with_capacity(width * 2);
    for row in (0..height).rev() {
        buffer.clear();
        for col in 0..width {
            let value = if is_float(image) {
                float_to_ushort_range(plane[row * width + col] as f32)
            } else {
                (plane[row * width + col] * norm) as u16
            };
            buffer.extend_from_slice(&value.to_be_bytes());
        }
        writer.write_all(&buffer)?;
    }
    writer.flush()
}

/// `saveppm()`: binary P6, 16-bit big-endian samples.
pub fn save_ppm(filename: &Path, image: &FitsImage) -> io::Result<()> {
    let width = image.width() as usize;
    let height = image.height() as usize;
    let norm = if source_is_byte(image) {
        USHRT_MAX_DOUBLE / UCHAR_MAX_DOUBLE
    } else {
        1.0
    };
    let planes = top_down_channels(image);
    let mut writer = BufWriter::new(fs::File::create(filename)?);
    write!(
        writer,
        "P6\n# CREATOR : SIRIL\n{} {}\n{}\n",
        image.width(),
        image.height(),
        u16::MAX
    )?;
    let mut buffer = Vec::with_capacity(width * 6);
    for row in (0..height).rev() {
        buffer.clear();
        for col in 0..width {
            let index = row * width + col;
            for plane in planes.iter().take(3) {
                let value = if is_float(image) {
                    float_to_ushort_range(plane[index] as f32)
                } else {
                    (plane[index] * norm) as u16
                };
                buffer.extend_from_slice(&value.to_be_bytes());
            }
        }
        writer.write_all(&buffer)?;
    }
    writer.flush()
}

/// `saveNetPBM()`: mono images become PGM, colour images PPM.
/// `saveNetPBM()`: also reports the suffix it appended so the caller can log
/// the same file name upstream prints.
pub fn save_netpbm(name: &Path, image: &FitsImage) -> io::Result<(PathBuf, &'static str)> {
    if image.channels() == 1 {
        let filename = with_extension(name, ".pgm");
        save_pgm(&filename, image)?;
        Ok((filename, ".pgm"))
    } else if name.to_string_lossy().ends_with(".ppm") || name.to_string_lossy().ends_with(".pnm") {
        save_ppm(name, image)?;
        Ok((name.to_path_buf(), ""))
    } else {
        let filename = with_extension(name, ".ppm");
        save_ppm(&filename, image)?;
        Ok((filename, ".ppm"))
    }
}

/// `round_to_BYTE()` on a stored sample, the BMP, JPEG and PNG rule.
fn byte_rounded(image: &FitsImage, sample: f64, norm: f64) -> u8 {
    stored_byte(image, sample, norm)
}

/// `(BYTE)(sample * norm)`: `savetif()` truncates instead of rounding.
fn byte_truncated(image: &FitsImage, sample: f64, norm: f64) -> u8 {
    if is_float(image) {
        float_to_uchar_range(sample as f32)
    } else {
        (sample * norm) as u8
    }
}

/// Interleaved 8-bit rows in top-down order.
fn rows_u8(
    image: &FitsImage,
    norm: f64,
    to_byte: fn(&FitsImage, f64, f64) -> u8,
) -> Vec<Vec<u8>> {
    let width = image.width() as usize;
    let height = image.height() as usize;
    let planes = top_down_channels(image);
    (0..height)
        .rev()
        .map(|row| {
            let mut out = Vec::with_capacity(width * planes.len());
            for col in 0..width {
                let index = row * width + col;
                for plane in planes.iter().take(3) {
                    out.push(to_byte(image, plane[index], norm));
                }
            }
            out
        })
        .collect()
}

/// Interleaved 16-bit rows in top-down order.
fn rows_u16(image: &FitsImage) -> Vec<Vec<u16>> {
    let width = image.width() as usize;
    let height = image.height() as usize;
    let planes = top_down_channels(image);
    (0..height)
        .rev()
        .map(|row| {
            let mut out = Vec::with_capacity(width * planes.len());
            for col in 0..width {
                let index = row * width + col;
                for plane in planes.iter().take(3) {
                    out.push(stored_ushort(image, plane[index]));
                }
            }
            out
        })
        .collect()
}

/// `savepng()`: 8- or 16-bit PNG, gray for one channel and RGB for three.
pub fn save_png(
    filename: &Path,
    image: &FitsImage,
    bytes_per_sample: u32,
    is_colour: bool,
) -> io::Result<()> {
    let width = image.width();
    let height = image.height();
    let mut raw = Vec::new();
    if bytes_per_sample == 2 {
        // The encoder expects native-endian 16-bit samples and performs the
        // big-endian swap the PNG format needs (`png_set_swap` upstream).
        for row in rows_u16(image) {
            for value in row {
                raw.extend_from_slice(&value.to_ne_bytes());
            }
        }
    } else {
        let norm = if source_is_byte(image) {
            1.0
        } else {
            UCHAR_MAX_DOUBLE / USHRT_MAX_DOUBLE
        };
        for row in rows_u8(image, norm, byte_rounded) {
            raw.extend_from_slice(&row);
        }
    }
    let mut out = BufWriter::new(fs::File::create(filename)?);
    let colour = if is_colour {
        image::ColorType::Rgb8
    } else {
        image::ColorType::L8
    };
    // `savepng()` writes through libpng with 16-bit samples swapped to
    // big-endian order; the encoder below expects the same interleaved layout.
    let colour = if bytes_per_sample == 2 {
        match colour {
            image::ColorType::Rgb8 => image::ExtendedColorType::Rgb16,
            _ => image::ExtendedColorType::L16,
        }
    } else {
        colour.into()
    };
    use image::ImageEncoder;
    image::codecs::png::PngEncoder::new(&mut out)
        .write_image(&raw, width, height, colour)
        .map_err(|error| io::Error::other(error.to_string()))?;
    out.flush()
}

/// `savejpg()`: baseline JPEG at `quality`, 4:2:0 for colour images.
pub fn save_jpeg(filename: &Path, image: &FitsImage, quality: i32) -> io::Result<()> {
    let norm = if source_is_byte(image) {
        1.0
    } else {
        UCHAR_MAX_DOUBLE / USHRT_MAX_DOUBLE
    };
    let mut pixels = Vec::with_capacity(image.width() as usize * image.height() as usize * 3);
    for row in rows_u8(image, norm, byte_rounded) {
        pixels.extend_from_slice(&row);
    }
    let colour = image.channels() == 3;
    let format = if colour {
        libjpeg_turbo_rs::PixelFormat::Rgb
    } else {
        libjpeg_turbo_rs::PixelFormat::Grayscale
    };
    let subsampling = if colour {
        libjpeg_turbo_rs::Subsampling::S420
    } else {
        libjpeg_turbo_rs::Subsampling::S444
    };
    let encoded = libjpeg_turbo_rs::compress(
        &pixels,
        image.width() as usize,
        image.height() as usize,
        format,
        quality.clamp(1, 100) as u8,
        subsampling,
    )
    .map_err(|error| io::Error::other(error.to_string()))?;
    let mut out = BufWriter::new(fs::File::create(filename)?);
    out.write_all(&encoded)?;
    out.flush()
}

/// `savetif()`: 8-, 16-bit unsigned or 32-bit float TIFF, contiguous samples.
///
/// The IFD below is a minimal little-endian baseline layout: one strip,
/// `SampleFormat` 1 for integers and 3 for floats, `Photometric` MINISBLACK for
/// one channel and RGB for three. libtiff (the reference writer) produces a
/// different byte layout for the same pixels, so parity for this format is
/// checked on decoded samples and tags.
pub fn save_tiff(filename: &Path, image: &FitsImage, bits_per_sample: u16) -> io::Result<()> {
    if !matches!(image.channels(), 1 | 3) {
        return Err(io::Error::other(
            "TIFF file has unexpected number of channels (not 1 or 3).",
        ));
    }
    let width = image.width();
    let height = image.height();
    let samples_per_pixel = image.channels() as u16;
    let norm = if source_is_byte(image) {
        1.0
    } else {
        UCHAR_MAX_DOUBLE / USHRT_MAX_DOUBLE
    };
    let mut data = Vec::new();
    match bits_per_sample {
        8 => {
            for row in rows_u8(image, norm, byte_truncated) {
                data.extend_from_slice(&row);
            }
        }
        16 => {
            let norm = if source_is_byte(image) {
                USHRT_MAX_DOUBLE / UCHAR_MAX_DOUBLE
            } else {
                1.0
            };
            for row in rows_u16(image) {
                for value in row {
                    // `savetif()` multiplies by the inverse byte norm.
                    let value = if source_is_byte(image) {
                        (f64::from(value) * norm) as u16
                    } else {
                        value
                    };
                    data.extend_from_slice(&value.to_le_bytes());
                }
            }
        }
        _ => {
            for row in rows_f32(image) {
                for value in row {
                    data.extend_from_slice(&value.to_le_bytes());
                }
            }
        }
    }
    write_tiff(filename, width, height, samples_per_pixel, bits_per_sample, &data)
}

/// Baseline uncompressed little-endian TIFF with one strip of image data.
///
/// Layout: file header, the `BitsPerSample` payload, the `Software` string, the
/// strip itself and finally the IFD. Keeping the IFD last lets every offset be
/// known before a single byte is written.
fn write_tiff(
    path: &Path,
    width: u32,
    height: u32,
    samples_per_pixel: u16,
    bits_per_sample: u16,
    data: &[u8],
) -> io::Result<()> {
    let sample_format: u16 = if bits_per_sample == 32 { 3 } else { 1 };
    let photometric: u16 = if samples_per_pixel == 3 { 2 } else { 1 };
    let software = b"Siril 0.99.11 ";
    let bits_offset = 8_u32;
    let software_offset = bits_offset + 2 * u32::from(samples_per_pixel);
    let data_offset = software_offset + software.len().next_multiple_of(2) as u32;
    let ifd_offset = data_offset + data.len() as u32;

    let mut out = Vec::with_capacity(ifd_offset as usize + 200);
    out.extend_from_slice(b"II");
    out.extend_from_slice(&42_u16.to_le_bytes());
    out.extend_from_slice(&ifd_offset.to_le_bytes());
    for _ in 0..samples_per_pixel {
        out.extend_from_slice(&bits_per_sample.to_le_bytes());
    }
    out.extend_from_slice(software);
    out.resize(data_offset as usize, 0);
    out.extend_from_slice(data);

    let entry_count = 12_u16;
    let mut ifd = Vec::with_capacity(usize::from(entry_count) * 12);
    let mut put_entry = |tag: u16, kind: u16, count: u32, value: u32| {
        ifd.extend_from_slice(&tag.to_le_bytes());
        ifd.extend_from_slice(&kind.to_le_bytes());
        ifd.extend_from_slice(&count.to_le_bytes());
        ifd.extend_from_slice(&value.to_le_bytes());
    };
    let short = u32::from;
    put_entry(256, 3, 1, width); // ImageWidth
    put_entry(257, 3, 1, height); // ImageLength
    // A single SHORT fits in the value field; longer arrays live in `bits`.
    let bits_value = if samples_per_pixel == 1 {
        u32::from(bits_per_sample)
    } else {
        bits_offset
    };
    put_entry(258, 3, u32::from(samples_per_pixel), bits_value); // BitsPerSample
    put_entry(259, 3, 1, 1); // Compression: none
    put_entry(262, 3, 1, short(photometric)); // PhotometricInterpretation
    put_entry(273, 4, 1, data_offset); // StripOffsets
    put_entry(277, 3, 1, short(samples_per_pixel)); // SamplesPerPixel
    put_entry(278, 4, 1, height); // RowsPerStrip
    put_entry(279, 4, 1, data.len() as u32); // StripByteCounts
    put_entry(284, 3, 1, 1); // PlanarConfiguration: contiguous
    put_entry(305, 2, software.len() as u32, software_offset); // Software
    put_entry(339, 3, 1, short(sample_format)); // SampleFormat
    out.extend_from_slice(&entry_count.to_le_bytes());
    out.extend_from_slice(&ifd);
    out.extend_from_slice(&0_u32.to_le_bytes()); // no next IFD
    fs::write(path, out)
}

/// Interleaved 32-bit float rows in top-down order.
///
/// `savetif()` writes integer sources as normalised floats (`/255` for a byte
/// source, `/65535` otherwise) and float sources unchanged.
fn rows_f32(image: &FitsImage) -> Vec<Vec<f32>> {
    let width = image.width() as usize;
    let height = image.height() as usize;
    let planes = top_down_channels(image);
    let divisor = if source_is_byte(image) {
        UCHAR_MAX_DOUBLE
    } else {
        USHRT_MAX_DOUBLE
    };
    (0..height)
        .rev()
        .map(|row| {
            let mut out = Vec::with_capacity(width * planes.len());
            for col in 0..width {
                let index = row * width + col;
                for plane in planes.iter().take(3) {
                    out.push(if is_float(image) {
                        plane[index] as f32
                    } else {
                        (plane[index] / divisor) as f32
                    });
                }
            }
            out
        })
        .collect()
}

#[cfg(test)]
mod tests {
//! Regression tests for the still-image writers ported from
//! `src/io/image_formats_internal.c` and `src/io/image_formats_libraries.c`.

    use std::fs;
    use std::path::Path;

    use super::{save_bmp, save_netpbm, save_pgm, save_png, save_ppm, save_tiff};
    use crate::fits::FitsImage;

    fn image(width: u32, height: u32, channels: usize, bitpix: i32, samples: &[f64]) -> FitsImage {
        FitsImage::from_unsigned(width, height, channels, bitpix == 8, samples.to_vec(), &[])
    }

    fn grey(width: u32, height: u32, bitpix: i32, samples: &[f64]) -> FitsImage {
            image(width, height, 1, bitpix, samples)
        }

    #[test]
    fn bmp_keeps_the_upstream_header_quirks_and_bgr_order() {
        // An odd width makes `padsize` non-zero, as in the parity fixture.
        let width = 3;
        let height = 2;
        let samples = [65535.0, 0.0, 32768.0, 65535.0, 65535.0, 0.0];
        let image = grey(width, height, 16, &samples);
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("out.bmp");
        save_bmp(&path, &image).unwrap();

        let data = fs::read(&path).unwrap();
        let padsize = (4 - (width as usize * 3) % 4) % 4;
        let datasize = width as usize * height as usize * 3 + padsize * height as usize;
        assert_eq!(data.len(), datasize + 54);
        assert_eq!(&data[0..2], b"BM");
        assert_eq!(u32::from_le_bytes(data[2..6].try_into().unwrap()) as usize, data.len());
        assert_eq!(&data[6..10], &[0, 0, 0, 0]);
        assert_eq!(u32::from_le_bytes(data[10..14].try_into().unwrap()), 54);
        assert_eq!(u32::from_le_bytes(data[14..18].try_into().unwrap()), 40);
        assert_eq!(u32::from_le_bytes(data[18..22].try_into().unwrap()), width);
        assert_eq!(u32::from_le_bytes(data[22..26].try_into().unwrap()), height);
        assert_eq!(u16::from_le_bytes(data[26..28].try_into().unwrap()), 1);
        assert_eq!(u16::from_le_bytes(data[28..30].try_into().unwrap()), 24);
        // `savebmp()` leaves the image size at zero and stores `datasize` in the
        // horizontal resolution slot, which is what the pinned build writes.
        assert_eq!(u32::from_le_bytes(data[34..38].try_into().unwrap()), 0);
        assert_eq!(u32::from_le_bytes(data[38..42].try_into().unwrap()) as usize, datasize);
        assert_eq!(u32::from_le_bytes(data[42..46].try_into().unwrap()), 0);
        // Mono samples are replicated and written blue, green, red.
        let body = &data[54..];
        assert_eq!(&body[0..3], &[255, 255, 255]);
        assert_eq!(&body[3..6], &[0, 0, 0]);
        assert_eq!(&body[6..9], &[128, 128, 128]);
        // The row padding byte is the literal `'0'` upstream writes.
        assert_eq!(&body[9..9 + padsize], vec![b'0'; padsize].as_slice());
    }

    #[test]
    fn png_16bit_writes_big_endian_samples() {
        let width = 2;
        let height = 1;
        let samples = [0x1234 as f64, 0xabcd as f64];
        let image = grey(width, height, 16, &samples);
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("out.png");
        save_png(&path, &image, 2, false).unwrap();

        let decoded = image::open(&path).unwrap();
        assert_eq!(decoded.width(), width);
        assert_eq!(decoded.height(), height);
        let raw = decoded.to_luma16().into_raw();
        assert_eq!(raw, vec![0x1234, 0xabcd]);
        // The signature and the big-endian IHDR bit depth keep the format honest.
        let data = fs::read(&path).unwrap();
        assert_eq!(&data[..8], b"\x89PNG\r\n\x1a\n");
        assert_eq!(data[24], 16);
    }

    #[test]
    fn pgm_and_ppm_write_netpbm_headers_and_big_endian_rows() {
        let width = 2;
        let height = 2;
        let samples = [1.0, 2.0, 3.0, 4.0];
        let image = grey(width, height, 16, &samples);
        let dir = tempfile::tempdir().unwrap();
        let pgm = dir.path().join("out.pgm");
        save_pgm(&pgm, &image).unwrap();
        let data = fs::read(&pgm).unwrap();
        let header = b"P5\n# CREATOR : SIRIL\n2 2\n65535\n";
        assert_eq!(&data[..header.len()], header);
        // `savepgm()` flips the stored rows so the file is top-down.
        assert_eq!(&data[header.len()..], &[0, 3, 0, 4, 0, 1, 0, 2]);

        let colour = image_with_rgb();
        let ppm = dir.path().join("out.ppm");
        save_ppm(&ppm, &colour).unwrap();
        let data = fs::read(&ppm).unwrap();
        let header = b"P6\n# CREATOR : SIRIL\n2 2\n65535\n";
        assert_eq!(&data[..header.len()], header);
        // Top-down row 1 comes first: R=3, G=7, B=11 from the plane layout.
        assert_eq!(&data[header.len()..header.len() + 6], &[0, 3, 0, 7, 0, 11]);
    }

    #[test]
    fn netpbm_reports_the_suffix_it_appended() {
        let image = grey(1, 1, 16, &[1.0]);
        let dir = tempfile::tempdir().unwrap();
        let (path, suffix) = save_netpbm(&dir.path().join("a"), &image).unwrap();
        assert_eq!(suffix, ".pgm");
        assert!(path.exists());

        let already = dir.path().join("b.pgm");
        let (path, suffix) = save_netpbm(&already, &image).unwrap();
        assert_eq!(suffix, ".pgm");
        assert_eq!(path, already);

        let colour = image_with_rgb();
        let (path, suffix) = save_netpbm(&dir.path().join("c.pnm"), &colour).unwrap();
        assert_eq!(suffix, "");
        assert_eq!(path, Path::new(&dir.path().join("c.pnm")));
    }

    #[test]
    fn tiff_16bit_is_planar_contiguous_and_little_endian() {
        let image = grey(2, 1, 16, &[7.0, 9.0]);
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("out.tif");
        save_tiff(&path, &image, 16).unwrap();
        let data = fs::read(&path).unwrap();
        assert_eq!(&data[..4], b"II*\0");
        let offset = u32::from_le_bytes(data[4..8].try_into().unwrap()) as usize;
        let count = u16::from_le_bytes(data[offset..offset + 2].try_into().unwrap()) as usize;
        assert_eq!(count, 12);
        let mut tags = Vec::new();
        for index in 0..count {
            let start = offset + 2 + 12 * index;
            tags.push(u16::from_le_bytes(data[start..start + 2].try_into().unwrap()));
        }
        assert_eq!(tags, vec![256, 257, 258, 259, 262, 273, 277, 278, 279, 284, 305, 339]);

        fn entry(data: &[u8], offset: usize, count: usize, wanted: u16) -> (u16, u32, u32) {
            for index in 0..count {
                let start = offset + 2 + 12 * index;
                let tag = u16::from_le_bytes(data[start..start + 2].try_into().unwrap());
                if tag == wanted {
                    return (
                        u16::from_le_bytes(data[start + 2..start + 4].try_into().unwrap()),
                        u32::from_le_bytes(data[start + 4..start + 8].try_into().unwrap()),
                        u32::from_le_bytes(data[start + 8..start + 12].try_into().unwrap()),
                    );
                }
            }
            panic!("missing tag {wanted}");
        }

        // A single SHORT is stored inline in the value field, not as an offset.
        assert_eq!(entry(&data, offset, count, 258), (3, 1, 16));
        assert_eq!(entry(&data, offset, count, 277), (3, 1, 1));
        assert_eq!(entry(&data, offset, count, 284), (3, 1, 1));
        assert_eq!(entry(&data, offset, count, 339), (3, 1, 1));
        let (_, _, strips) = entry(&data, offset, count, 273);
        assert_eq!(&data[strips as usize..strips as usize + 4], &[7, 0, 9, 0]);
    }

    fn image_with_rgb() -> FitsImage {
        let samples = [1.0, 2.0, 3.0, 4.0, 5.0, 6.0, 7.0, 8.0, 9.0, 10.0, 11.0, 12.0];
        image(2, 2, 3, 16, &samples)
    }
}
