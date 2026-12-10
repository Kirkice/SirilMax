// SPDX-License-Identifier: GPL-3.0-or-later
// Port of Siril 0.99.11 algos/extraction.c, algos/colors.c
// (equalize_cfa_fit_with_coeffs) and algos/statistics.c
// (compute_means_from_flat_cfa*).
// Copyright (C) 2012-2021 team free-astro.
//! CFA channel extraction, `split_cfa` and `grey_flat`.
//!
//! Samples are addressed the way Siril's `fits` struct does: index
//! `y * width + x` counts rows from the first stored FITS row, so the quartet
//! at `(col, row)` covers `[col, col + 1] x [row, row + 1]`.
//!
//! The 2x2 filter tile of a frame is resolved by [`crate::cfa::tile`], which
//! mirrors the orientation corrections of `retrieve_Bayer_pattern()`; the
//! quartet cells are named `TL, TR, BL, BR` in that tile's order, which is the
//! `c0..c3` order of the upstream functions.

use std::io;

use crate::fits::FitsImage;

/// Cells of a CFA quartet in upstream `split_cfa` naming order: index `k` of
/// the output is upstream `c{k}`. The comment "not c0, c1, c2 and c3 because of
/// the read orientation" in `extraction.c` makes `c0` the bottom-left sample.
/// Values are positions in the `[TL, TR, BL, BR]` tile.
const SPLIT_CELLS: [usize; 4] = [2, 0, 3, 1];

/// `copy_fits_metadata()` + `update_sampling_information()` on an extracted
/// monochrome plane: carry the input metadata over, drop the Bayer keywords and
/// double the pixel size (the output is a 2x2-binned image).
fn mono_product(
    source: &FitsImage,
    width: u32,
    height: u32,
    samples: Vec<f64>,
    double_pixel_size: bool,
) -> FitsImage {
    let bitpix = if source.bitpix() < 0 { -32 } else { 16 };
    let mut image = source.processed_layout((width, height, 1), bitpix, samples, None);
    image.remove_bayer();
    if double_pixel_size {
        // `update_sampling_information()`: the extracted plane is 2x2 binned.
        image.scale_pixel_size(2.0);
    }
    image
}

fn output_size(width: u32, height: u32) -> io::Result<(usize, usize)> {
    if width < 2 || height < 2 {
        return Err(io::Error::other(
            "image is too small to extract a CFA channel",
        ));
    }
    Ok((width as usize / 2, height as usize / 2))
}

fn require_cfa(source: &FitsImage) -> io::Result<()> {
    if source.channels() != 1 {
        return Err(io::Error::other(
            "Siril cannot split CFA channel. Make sure your image is in CFA mode.",
        ));
    }
    Ok(())
}

/// Read the four samples of the quartet at `(col, row)` as `[TL, TR, BL, BR]`.
fn quartet(samples: &[f64], width: usize, col: usize, row: usize) -> [f64; 4] {
    [
        samples[col + row * width],
        samples[col + 1 + row * width],
        samples[col + (row + 1) * width],
        samples[col + 1 + (row + 1) * width],
    ]
}

fn red_position(tile: [usize; 4]) -> usize {
    tile.iter()
        .position(|&filter| filter == 0)
        .expect("every Bayer tile holds exactly one red sample")
}

/// Upstream `extractHaOIII_*` sum order, indexed by the position of the red
/// sample inside the tile.
const OIII_ORDER: [[usize; 3]; 4] = [[1, 2, 3], [0, 2, 3], [1, 0, 3], [1, 2, 0]];

/// `split_cfa`: the four subsampled planes `CFA0..CFA3`, one per CFA phase.
pub fn split_cfa(source: &FitsImage) -> io::Result<[FitsImage; 4]> {
    require_cfa(source)?;
    let width = source.width();
    let height = source.height();
    let (out_w, out_h) = output_size(width, height)?;
    let stride = width as usize;
    let samples = source.plane(0).unwrap_or_default();
    let mut planes: [Vec<f64>; 4] = std::array::from_fn(|_| Vec::with_capacity(out_w * out_h));
    for row in (0..height as usize - 1).step_by(2) {
        for col in (0..width as usize - 1).step_by(2) {
            let cells = quartet(&samples, stride, col, row);
            for (plane, cell) in planes.iter_mut().zip(SPLIT_CELLS) {
                plane.push(cells[cell]);
            }
        }
    }
    Ok(planes
        .map(|plane| mono_product(source, out_w as u32, out_h as u32, plane, false)))
}

/// `extract_Green`: average the two green samples of each quartet.
pub fn extract_green(source: &FitsImage, tile: [usize; 4]) -> io::Result<FitsImage> {
    require_cfa(source)?;
    let width = source.width();
    let height = source.height();
    let (out_w, out_h) = output_size(width, height)?;
    let stride = width as usize;
    let samples = source.plane(0).unwrap_or_default();
    let green: Vec<usize> = (0..4).filter(|&cell| tile[cell] == 1).collect();
    if green.len() != 2 {
        return Err(io::Error::other(
            "Extract_Green does not work on non-Bayer filter camera images!",
        ));
    }
    let is_float = source.bitpix() < 0;
    let mut output = Vec::with_capacity(out_w * out_h);
    for row in (0..height as usize - 1).step_by(2) {
        for col in (0..width as usize - 1).step_by(2) {
            let cells = quartet(&samples, stride, col, row);
            let (first, second) = (cells[green[0]], cells[green[1]]);
            output.push(if is_float {
                f64::from((first as f32 + second as f32) * 0.5_f32)
            } else {
                f64::from((first as u16 as u32 + second as u16 as u32) / 2)
            });
        }
    }
    Ok(mono_product(
        source,
        out_w as u32,
        out_h as u32,
        output,
        true,
    ))
}

/// `extract_Ha`: keep the red sample of each quartet.
pub fn extract_ha(source: &FitsImage, tile: [usize; 4]) -> io::Result<FitsImage> {
    require_cfa(source)?;
    let width = source.width();
    let height = source.height();
    let (out_w, out_h) = output_size(width, height)?;
    let stride = width as usize;
    let samples = source.plane(0).unwrap_or_default();
    let red = red_position(tile);
    let mut output = Vec::with_capacity(out_w * out_h);
    for row in (0..height as usize - 1).step_by(2) {
        for col in (0..width as usize - 1).step_by(2) {
            output.push(quartet(&samples, stride, col, row)[red]);
        }
    }
    Ok(mono_product(
        source,
        out_w as u32,
        out_h as u32,
        output,
        true,
    ))
}

/// `extract_HaOIII`: keep the red sample and average the remaining three.
pub fn extract_ha_oiii(
    source: &FitsImage,
    tile: [usize; 4],
) -> io::Result<(FitsImage, FitsImage)> {
    require_cfa(source)?;
    let width = source.width();
    let height = source.height();
    let (out_w, out_h) = output_size(width, height)?;
    let stride = width as usize;
    let samples = source.plane(0).unwrap_or_default();
    let red = red_position(tile);
    let is_float = source.bitpix() < 0;
    let order = OIII_ORDER[red];
    let mut ha = Vec::with_capacity(out_w * out_h);
    let mut oiii = Vec::with_capacity(out_w * out_h);
    for row in (0..height as usize - 1).step_by(2) {
        for col in (0..width as usize - 1).step_by(2) {
            let cells = quartet(&samples, stride, col, row);
            ha.push(cells[red]);
            let [i0, i1, i2] = order;
            oiii.push(if is_float {
                let sum = cells[i0] as f32 + cells[i1] as f32 + cells[i2] as f32;
                f64::from(sum / 3.0_f32)
            } else {
                f64::from(
                    (cells[i0] as u16 as u32 + cells[i1] as u16 as u32 + cells[i2] as u16 as u32) / 3,
                )
            });
        }
    }
    Ok((
        mono_product(source, out_w as u32, out_h as u32, ha, true),
        mono_product(source, out_w as u32, out_h as u32, oiii, true),
    ))
}

/// `compute_means_from_flat_cfa*`: per-quadrant means of the centre third.
pub fn cfa_means(source: &FitsImage) -> io::Result<[f32; 4]> {
    let width = source.width() as usize;
    let height = source.height() as usize;
    if width < 2 || height < 2 {
        return Err(io::Error::other(
            "image is too small to compute CFA means",
        ));
    }
    let mut startx = width / 3;
    let mut starty = height / 3;
    if !startx.is_multiple_of(2) {
        startx += 1;
    }
    if !starty.is_multiple_of(2) {
        starty += 1;
    }
    let samples = source.plane(0).unwrap_or_default();
    let mut mean = [0.0_f32; 4];
    let mut count = 0usize;
    let mut row = starty;
    while row + 1 < height - starty {
        let mut col = startx;
        while col + 1 < width - startx {
            mean[0] += samples[col + row * width] as f32;
            mean[1] += samples[col + 1 + row * width] as f32;
            mean[2] += samples[col + (row + 1) * width] as f32;
            mean[3] += samples[col + 1 + (row + 1) * width] as f32;
            count += 1;
            col += 2;
        }
        row += 2;
    }
    // `compute_means_from_flat_cfa*` divides by the sample count even when the
    // centre third holds no quartet at all: a 0/0 mean is NaN in C, and the
    // coefficients derived from it make `grey_flat` write NaN pixels.
    let count = count as f32;
    for value in &mut mean {
        *value /= count;
    }
    Ok(mean)
}

/// `equalize_cfa_fit_with_coeffs`: scale the two green quadrants.
fn equalize_cfa(image: &mut FitsImage, coeff1: f32, coeff2: f32, config: usize) {
    let width = image.width() as usize;
    let height = image.height() as usize;
    let is_float = image.bitpix() < 0;
    let Some(plane) = image.plane_mut(0) else {
        return;
    };
    for row in (0..height - 1).step_by(2) {
        for col in (0..width - 1).step_by(2) {
            let (first, second) = if config == 0 {
                (col + 1 + row * width, col + (row + 1) * width)
            } else {
                (col + row * width, col + 1 + (row + 1) * width)
            };
            if is_float {
                plane[first] = f64::from(plane[first] as f32 / coeff1);
                plane[second] = f64::from(plane[second] as f32 / coeff2);
            } else {
                plane[first] = f64::from(crate::stats::round_to_word(f64::from(
                    plane[first] as f32 / coeff1,
                )));
                plane[second] =
                    f64::from(crate::stats::round_to_word(f64::from(
                    plane[second] as f32 / coeff2,
                )));
            }
        }
    }
    image.refresh_range();
}

/// `compute_grey_flat`: balance the two green channels of a CFA flat.
pub fn grey_flat(image: &mut FitsImage) -> io::Result<()> {
    let mean = cfa_means(image)?;
    let diag1 = mean[0] / mean[3];
    let diag2 = mean[1] / mean[2];
    let (coeff1, coeff2, config) = if (1.0_f32 - diag1).abs() < (1.0_f32 - diag2).abs() {
        (mean[1] / mean[0], mean[2] / mean[3], 0)
    } else {
        (mean[0] / mean[1], mean[3] / mean[2], 1)
    };
    equalize_cfa(image, coeff1, coeff2, config);
    Ok(())
}
