// SPDX-License-Identifier: GPL-3.0-or-later
// CLAHE: Contrast Limited Adaptive Histogram Equalization.

use crate::fits::FitsImage;
use std::io;

/// `clahe cliplimit tileSize`
pub fn clahe(
    image: &mut FitsImage,
    clip_limit: f64,
    tile_size: usize,
) -> io::Result<()> {
    let width = image.width() as usize;
    let height = image.height() as usize;
    let channels = image.channels();
    let data = image.samples_mut();
    
    for layer in 0..channels {
        let mut layer_data = Vec::with_capacity(width * height);
        for y in 0..height {
            for x in 0..width {
                layer_data.push(data[(y * width + x) * channels + layer]);
            }
        }
        
        let tiles_x = width / tile_size;
        let tiles_y = height / tile_size;
        
        for ty in 0..tiles_y {
            for tx in 0..tiles_x {
                let mut hist = [0u32; 256];
                for y in ty * tile_size..(ty + 1) * tile_size {
                    for x in tx * tile_size..(tx + 1) * tile_size {
                        let val = (layer_data[y * width + x].clamp(0.0, 1.0) * 255.0) as usize;
                        hist[val] += 1;
                    }
                }
                let limit = (clip_limit * (tile_size * tile_size) as f64 / 256.0) as u32;
                let mut excess = 0;
                for h in hist.iter_mut() {
                    if *h > limit {
                        excess += *h - limit;
                        *h = limit;
                    }
                }
                let add = excess / 256;
                for h in hist.iter_mut() { *h += add; }
                
                let cdf: Vec<f64> = hist.iter().scan(0, |acc, &x| {
                    *acc += x;
                    Some(*acc as f64 / (tile_size * tile_size) as f64)
                }).collect();
                
                for y in ty * tile_size..(ty + 1) * tile_size {
                    for x in tx * tile_size..(tx + 1) * tile_size {
                        let val = (layer_data[y * width + x].clamp(0.0, 1.0) * 255.0) as usize;
                        data[(y * width + x) * channels + layer] = cdf[val];
                    }
                }
            }
        }
    }
    Ok(())
}
