// SPDX-License-Identifier: GPL-3.0-or-later
// Bad pixel detection and cosmetic correction.

use crate::{fits::FitsImage, stats::Selection};
use std::{io, path::Path};

pub struct CosmeticList {
    pub pixels: Vec<(u32, u32)>,
}

pub fn find_hot(
    dark_path: impl AsRef<Path>,
    cold_sigma: f64,
    hot_sigma: f64,
) -> io::Result<CosmeticList> {
    let dark = FitsImage::open(dark_path)?;
    let mut hot_pixels = Vec::new();
    let width = dark.width() as usize;
    let height = dark.height() as usize;
    let channels = dark.channels();

    for layer in 0..channels {
        let stat = crate::stats::statistics(&dark, layer, None)?;
        for y in 0..height {
            for x in 0..width {
                let idx = (y * width + x) * channels + layer;
                let val = dark.samples()[idx];
                if val > stat.median + hot_sigma * stat.sigma {
                    hot_pixels.push((x as u32, y as u32));
                }
            }
        }
    }
    Ok(CosmeticList { pixels: hot_pixels })
}
pub fn repair(
    image: &mut FitsImage,
    list: &CosmeticList,
) -> io::Result<()> {
    let width = image.width() as usize;
    let height = image.height() as usize;
    let channels = image.channels();
    let data = image.samples_mut();

    for &(x, y) in &list.pixels {
        let x = x as usize;
        let y = y as usize;
        if x == 0 || x >= width - 1 || y == 0 || y >= height - 1 { continue; }
        
        for layer in 0..channels {
            let idx = (y * width + x) * channels + layer;
            let mut neighbors = Vec::new();
            for dy in -1..=1 {
                for dx in -1..=1 {
                    if dx == 0 && dy == 0 { continue; }
                    let nx = x as isize + dx;
                    let ny = y as isize + dy;
                    neighbors.push(data[((ny as usize) * width + nx as usize) * channels + layer]);
                }
            }
            neighbors.sort_by(|a, b| a.partial_cmp(b).unwrap());
            data[idx] = neighbors[4];
        }
    }
    Ok(())
}
