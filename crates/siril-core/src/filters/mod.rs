// SPDX-License-Identifier: GPL-3.0-or-later
// Port of Siril 0.99.11 image filters (src/filters/*).
// Copyright (C) 2005-2011 Francois Meyer; 2012-2021 team free-astro.
// See docs/SIRIL-AUTHORS.txt.
pub mod clahe;
pub mod rl;
pub mod geometry;
pub mod rgradient;
pub mod fft;
pub mod ddp;
pub mod linear_match;

/// Single-image filters applied in place by the script commands.

pub mod gaussian;
pub mod saturation;

use crate::fits::FitsImage;
use crate::stats;
use std::io;

/// `background_factor` handling shared by the filters that keep the sky level
/// untouched: `bg = (median + sigma) / normValue * background_factor`, where
/// the statistics are computed on the green layer (`GLAYER`).
pub(crate) fn background_level(
    image: &FitsImage,
    channel: usize,
    background_factor: f64,
) -> io::Result<f64> {
    if background_factor <= 0.0 {
        return Ok(0.0);
    }
    let stats = stats::statistics(image, channel.min(image.channels() - 1), None)?;
    Ok((stats.median + stats.sigma) / stats.norm_value * background_factor)
}
