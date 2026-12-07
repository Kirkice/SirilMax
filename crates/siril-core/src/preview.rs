// SPDX-License-Identifier: GPL-3.0-or-later
// The Siril display behavior (row reversal and linear cutoffs) is based on
// src/gui/image_display.c, Copyright (C) 2005-2011 Francois Meyer,
// Copyright (C) 2012-2021 team free-astro. See docs/SIRIL-AUTHORS.txt.

use crate::fits::FitsImage;
use std::io;

const MAX_EDGE: u32 = 4096;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum View {
    Red,
    Green,
    Blue,
    Rgb,
}

impl View {
    pub const ALL: [Self; 4] = [Self::Red, Self::Green, Self::Blue, Self::Rgb];
    pub fn label(self) -> &'static str {
        match self {
            Self::Red => "Red",
            Self::Green => "Green",
            Self::Blue => "Blue",
            Self::Rgb => "RGB",
        }
    }
}

pub struct Preview {
    pub width: u32,
    pub height: u32,
    /// Layout used by GPUI's platform textures.
    pub bgra: Vec<u8>,
}

pub fn linear(image: &FitsImage, view: View, use_header_cutoffs: bool) -> io::Result<Preview> {
    let first = image.plane(0).unwrap();
    let green = image.plane(1);
    let blue = image.plane(2);
    let planes = match view {
        View::Red => [first; 3],
        View::Green => [green.ok_or_else(unavailable)?; 3],
        View::Blue => [blue.ok_or_else(unavailable)?; 3],
        View::Rgb => [
            blue.ok_or_else(unavailable)?,
            green.ok_or_else(unavailable)?,
            first,
        ],
    };
    let (lo, hi) = if use_header_cutoffs {
        image.display_cutoffs()
    } else {
        image.min_max()
    };
    let span = hi - lo;
    let map = |sample: f64| {
        if !sample.is_finite() || span <= 0.0 {
            return 0;
        }
        // Keep extreme finite double images displayable even if hi - lo overflows.
        let normalized = if span.is_finite() {
            (sample - lo) / span
        } else {
            (sample * 0.5 - lo * 0.5) / (hi * 0.5 - lo * 0.5)
        };
        (normalized.clamp(0.0, 1.0) * 255.0).round() as u8
    };

    let step = image.width().max(image.height()).div_ceil(MAX_EDGE);
    let width = image.width().div_ceil(step);
    let height = image.height().div_ceil(step);
    let mut bgra = Vec::new();
    bgra.try_reserve_exact(width as usize * height as usize * 4)
        .map_err(io::Error::other)?;
    for y in 0..height {
        let row = (image.height() - 1 - y * step) as usize * image.width() as usize;
        for x in 0..width {
            let i = row + (x * step) as usize;
            bgra.extend([map(planes[0][i]), map(planes[1][i]), map(planes[2][i]), 255]);
        }
    }
    Ok(Preview {
        width,
        height,
        bgra,
    })
}

fn unavailable() -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidInput,
        "this view requires a three-plane FITS",
    )
}
