// SPDX-License-Identifier: GPL-3.0-or-later
// Richardson-Lucy Deconvolution

use crate::fits::FitsImage;
use std::io;

/// `rl sigma corner_radius_boost iterations`
pub fn rl(
    image: &mut FitsImage,
    sigma: f64,
    boost: f64,
    iterations: usize,
) -> io::Result<()> {
    let data_len = image.samples().len();
    let mut psf = crate::fits::FitsImage::new_float(image.width(), image.height(), image.channels())?;
    psf.samples_mut().fill(0.0);
    let mid = (image.width() / 2, image.height() / 2);
    psf.samples_mut()[ (mid.1 as usize * image.width() as usize + mid.0 as usize) * image.channels() ] = 1.0;
    crate::filters::gaussian::unsharp(&mut psf, sigma, 0.0)?;

    for _ in 0..iterations {
        let mut blurred = image.clone();
        crate::filters::gaussian::unsharp(&mut blurred, sigma, 0.0)?;
        
        let data = image.samples_mut();
        for i in 0..data_len {
            let measured = data[i];
            let current = blurred.samples()[i];
            let ratio = if current > 1e-10 { measured / current } else { 1.0 };
            data[i] *= ratio.powf(boost);
        }
    }
    Ok(())
}
