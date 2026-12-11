// SPDX-License-Identifier: GPL-3.0-or-later
// Geometric transformations: rotate, crop, resample

use crate::fits::FitsImage;
use std::io;

pub fn rotate(image: &mut FitsImage, angle: f64) -> io::Result<()> {
    let width = image.width() as usize;
    let height = image.height() as usize;
    if width == 0 || height == 0 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "rotate: image dimensions must be greater than 0",
        ));
    }
    let radians = angle.to_radians();
    let cos = radians.cos();
    let sin = radians.sin();
    let channels = image.channels();
    let plane_len = width * height;
    let mut new_samples = vec![0.0; image.samples().len()];
    let cx = (width.saturating_sub(1)) as f64 / 2.0;
    let cy = (height.saturating_sub(1)) as f64 / 2.0;
    for c in 0..channels {
        let plane_offset = c * plane_len;
        let src = &image.samples()[plane_offset..plane_offset + plane_len];
        let dst = &mut new_samples[plane_offset..plane_offset + plane_len];
        for y in 0..height {
            for x in 0..width {
                let rx = (x as f64 - cx) * cos + (y as f64 - cy) * sin + cx;
                let ry = -(x as f64 - cx) * sin + (y as f64 - cy) * cos + cy;
                if rx >= 0.0 && rx <= (width - 1) as f64 && ry >= 0.0 && ry <= (height - 1) as f64 {
                    let x0 = (rx.floor() as usize).min(width.saturating_sub(2));
                    let y0 = (ry.floor() as usize).min(height.saturating_sub(2));
                    let x1 = (x0 + 1).min(width - 1);
                    let y1 = (y0 + 1).min(height - 1);
                    let tx = (rx - x0 as f64).clamp(0.0, 1.0);
                    let ty = (ry - y0 as f64).clamp(0.0, 1.0);
                    let v00 = src[y0 * width + x0];
                    let v01 = src[y0 * width + x1];
                    let v10 = src[y1 * width + x0];
                    let v11 = src[y1 * width + x1];
                    dst[y * width + x] = v00 * (1.0 - tx) * (1.0 - ty)
                        + v01 * tx * (1.0 - ty)
                        + v10 * (1.0 - tx) * ty
                        + v11 * tx * ty;
                }
            }
        }
    }
    image.samples_mut().copy_from_slice(&new_samples);
    image.refresh_range();
    image.remove_wcs();
    Ok(())
}

pub fn resample(image: &mut FitsImage, factor: f64) -> io::Result<()> {
    if !factor.is_finite() || factor <= 0.0 || factor > 5.0 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "The scaling factor must be between 0 and 5.0",
        ));
    }
    let old_width = image.width() as usize;
    let old_height = image.height() as usize;
    let new_width = ((old_width as f64 * factor).round() as u32).max(1);
    let new_height = ((old_height as f64 * factor).round() as u32).max(1);
    let nw = new_width as usize;
    let nh = new_height as usize;
    let channels = image.channels();
    let old_plane = old_width * old_height;
    let new_plane = nw * nh;
    let mut new_samples = vec![0.0; new_plane * channels];

    for c in 0..channels {
        let src = &image.samples()[c * old_plane..(c + 1) * old_plane];
        let dst = &mut new_samples[c * new_plane..(c + 1) * new_plane];
        for y in 0..nh {
            let ry = ((y as f64 + 0.5) / factor - 0.5).clamp(0.0, (old_height - 1) as f64);
            let y0 = (ry.floor() as usize).min(old_height.saturating_sub(2));
            let y1 = (y0 + 1).min(old_height - 1);
            let ty = (ry - y0 as f64).clamp(0.0, 1.0);
            for x in 0..nw {
                let rx = ((x as f64 + 0.5) / factor - 0.5).clamp(0.0, (old_width - 1) as f64);
                let x0 = (rx.floor() as usize).min(old_width.saturating_sub(2));
                let x1 = (x0 + 1).min(old_width - 1);
                let tx = (rx - x0 as f64).clamp(0.0, 1.0);
                let v00 = src[y0 * old_width + x0];
                let v01 = src[y0 * old_width + x1];
                let v10 = src[y1 * old_width + x0];
                let v11 = src[y1 * old_width + x1];
                dst[y * nw + x] = v00 * (1.0 - tx) * (1.0 - ty)
                    + v01 * tx * (1.0 - ty)
                    + v10 * (1.0 - tx) * ty
                    + v11 * tx * ty;
            }
        }
    }
    image.resize_with_samples(new_width, new_height, new_samples);
    image.scale_pixel_size((1.0 / factor) as f32);
    image.remove_wcs();
    Ok(())
}

