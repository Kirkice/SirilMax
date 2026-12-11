// SPDX-License-Identifier: GPL-3.0-or-later
// Siril 0.99.11 cvClahe_ushort/cvClahe_float; OpenCV 4.5.1 clahe.cpp.
// See docs/SIRIL-AUTHORS.txt and docs/OPENCV-NOTICE.txt.

mod color;
use crate::fits::{FitsImage, MAX_SAMPLES};
use std::io;

fn invalid() -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidInput,
        "CLAHE requires positive finite clip limit and tile grid within image allocation limits",
    )
}
fn ushort(value: f32, max: u16) -> u16 {
    value.round_ties_even().clamp(0.0, max as f32) as u16
}
fn reflect(p: usize, n: usize) -> usize {
    if n == 1 {
        return 0;
    }
    let p = p % (2 * n - 2);
    if p < n { p } else { 2 * n - 2 - p }
}

/// `tile_size` is the number of tiles on each axis, not the tile edge in pixels.
/// Color images are equalized in Lab luminance, with chroma left unchanged.
pub fn clahe(image: &mut FitsImage, clip_limit: f64, tile_size: usize) -> io::Result<()> {
    if clip_limit <= 0.0 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "Clip limit must be > 0.",
        ));
    }
    if tile_size == 0 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "Tile size must be > 0.",
        ));
    }
    let w = image.width() as usize;
    let h = image.height() as usize;
    let n = w.checked_mul(h).ok_or_else(invalid)?;
    let channels = image.channels();
    let byte = image.bitpix() == 8;
    let float = image.bitpix() < 0;
    let bins = if byte { 256 } else { 65536 };
    if !clip_limit.is_finite()
        || clip_limit <= 0.0
        || tile_size == 0
        || w == 0
        || h == 0
        || !matches!(channels, 1 | 3)
        || n.checked_mul(channels) != Some(image.samples().len())
        || n * channels > MAX_SAMPLES
        || tile_size
            .checked_mul(tile_size)
            .and_then(|n| n.checked_mul(bins))
            .is_none_or(|n| n > MAX_SAMPLES)
    {
        return Err(invalid());
    }
    // OpenCV pads BOTH axes if either axis is not divisible (including an
    // entire extra tile on an already divisible axis).
    let padded = w % tile_size != 0 || h % tile_size != 0;
    let ew = w
        .checked_add(if padded { tile_size - w % tile_size } else { 0 })
        .ok_or_else(invalid)?;
    let eh = h
        .checked_add(if padded { tile_size - h % tile_size } else { 0 })
        .ok_or_else(invalid)?;
    if ew.checked_mul(eh).is_none_or(|n| n > MAX_SAMPLES) {
        return Err(invalid());
    }
    let tw = ew / tile_size;
    let th = eh / tile_size;
    let mut lum = Vec::with_capacity(n);
    let mut chroma = if channels == 3 {
        Vec::with_capacity(n)
    } else {
        Vec::new()
    };
    for i in 0..n {
        if channels == 1 {
            let value = image.samples()[i] as f32;
            lum.push(ushort(
                if float { value * 65535.0 } else { value },
                (bins - 1) as u16,
            ));
        } else {
            let rgb = std::array::from_fn(|c| image.samples()[c * n + i] as f32);
            if byte {
                let lab = color::rgb_to_lab_byte(rgb.map(|x| ushort(x, 255) as u8));
                lum.push(lab[0] as u16);
                chroma.push([lab[1] as f32, lab[2] as f32]);
            } else {
                let rgb = if float {
                    rgb
                } else {
                    rgb.map(|x| x * (1.0f32 / 65535.0))
                };
                let lab = color::rgb_to_lab(rgb);
                lum.push(ushort(lab[0] * (65535.0f32 / 100.0), 65535));
                chroma.push([lab[1], lab[2]]);
            }
        }
    }
    let out = equalize(&lum, w, h, tile_size, tw, th, bins, clip_limit);
    let mut samples = vec![0.0; n * channels];
    for i in 0..n {
        if channels == 1 {
            samples[i] = if float {
                (out[i] as f32 * (1.0f32 / 65535.0)) as f64
            } else {
                out[i] as f64
            };
        } else if byte {
            let rgb =
                color::lab_to_rgb_byte([out[i] as u8, chroma[i][0] as u8, chroma[i][1] as u8]);
            for c in 0..3 {
                samples[c * n + i] = rgb[c] as f64;
            }
        } else {
            // OpenCV processes complete SIMD groups of eight pixels per row;
            // scalar tails have different operation ordering and divisions.
            let simd = i % w < (w / 8) * 8;
            let rgb = color::lab_to_rgb(
                [
                    out[i] as f32 * (100.0f32 / 65535.0),
                    chroma[i][0],
                    chroma[i][1],
                ],
                simd,
            );
            for c in 0..3 {
                samples[c * n + i] = if float {
                    rgb[c] as f64
                } else {
                    ushort(rgb[c] * 65535.0, 65535) as f64
                };
            }
        }
    }
    *image = image.processed_image(if float { -32 } else { image.bitpix() }, samples, None);
    image.refresh_range();
    Ok(())
}

fn equalize(
    src: &[u16],
    w: usize,
    h: usize,
    grid: usize,
    tw: usize,
    th: usize,
    bins: usize,
    clip: f64,
) -> Vec<u16> {
    let area = tw * th;
    let limit = ((clip * area as f64 / bins as f64) as usize).max(1);
    let scale = (bins - 1) as f32 / area as f32;
    let mut lut = vec![0u16; grid * grid * bins];
    let mut hist = vec![0usize; bins];
    for ty in 0..grid {
        for tx in 0..grid {
            hist.fill(0);
            for y in ty * th..(ty + 1) * th {
                let y = reflect(y, h);
                for x in tx * tw..(tx + 1) * tw {
                    hist[src[y * w + reflect(x, w)] as usize] += 1;
                }
            }
            let mut clipped = 0;
            for value in &mut hist {
                if *value > limit {
                    clipped += *value - limit;
                    *value = limit;
                }
            }
            let batch = clipped / bins;
            let residue = clipped % bins;
            for value in &mut hist {
                *value += batch;
            }
            if residue != 0 {
                let step = (bins / residue).max(1);
                for i in (0..bins).step_by(step).take(residue) {
                    hist[i] += 1;
                }
            }
            let base = (ty * grid + tx) * bins;
            let mut sum = 0;
            for i in 0..bins {
                sum += hist[i];
                lut[base + i] = ushort(sum as f32 * scale, (bins - 1) as u16);
            }
        }
    }
    let invw = 1.0f32 / tw as f32;
    let invh = 1.0f32 / th as f32;
    let mut out = Vec::with_capacity(src.len());
    for y in 0..h {
        let yf = y as f32 * invh - 0.5;
        let y1 = yf.floor() as isize;
        let ya = yf - y1 as f32;
        let ya1 = 1.0 - ya;
        let y2 = (y1 + 1).min(grid as isize - 1) as usize;
        let y1 = y1.max(0) as usize;
        for x in 0..w {
            let xf = x as f32 * invw - 0.5;
            let x1 = xf.floor() as isize;
            let xa = xf - x1 as f32;
            let xa1 = 1.0 - xa;
            let x2 = (x1 + 1).min(grid as isize - 1) as usize;
            let x1 = x1.max(0) as usize;
            let s = src[y * w + x] as usize;
            let at = |tx, ty| lut[(ty * grid + tx) * bins + s] as f32;
            let value = (at(x1, y1) * xa1 + at(x2, y1) * xa) * ya1
                + (at(x1, y2) * xa1 + at(x2, y2) * xa) * ya;
            out.push(ushort(value, (bins - 1) as u16));
        }
    }
    out
}
