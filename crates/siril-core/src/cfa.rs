// SPDX-License-Identifier: GPL-3.0-or-later
// Port of Siril src/algos/extraction.c and Bayer phase selection in
// src/algos/demosaicing.c. Copyright (C) 2012-2021 team free-astro.

use crate::{fits::FitsImage, sequence::Sequence};
use std::{fs, io, path::Path};

/// Filter indices (R=0, G=1, B=2) in the in-memory FITS tile, row 0 first.
pub(crate) fn filters(frame: &FitsImage) -> io::Result<[usize; 4]> {
    let pattern = frame.keyword("BAYERPAT").unwrap_or("");
    let mut tile = match pattern {
        "BGGR" => [2, 1, 1, 0],
        "GRBG" => [1, 0, 2, 1],
        "GBRG" => [1, 2, 0, 1],
        p if p.len() <= 4 => [0, 1, 1, 2], // Default preference: RGGB.
        _ => {
            return Err(io::Error::other(
                "XTRANS pattern not supported for this feature.",
            ));
        }
    };
    if frame.keyword("XBAYROFF") == Some("1") {
        tile.swap(0, 1);
        tile.swap(2, 3);
    }
    if (frame.keyword("YBAYROFF") == Some("1"))
        ^ (frame.keyword("ROWORDER") == Some("BOTTOM-UP") && frame.height().is_multiple_of(2))
    {
        tile.swap(0, 2);
        tile.swap(1, 3);
    }
    Ok(tile)
}

fn extract(frame: &FitsImage, dual: bool) -> io::Result<(FitsImage, Option<FitsImage>)> {
    if frame.channels() != 1 {
        return Err(io::Error::other(
            "Siril cannot split CFA channel. Make sure your image is in CFA mode.",
        ));
    }
    let (width, height) = (frame.width() / 2, frame.height() / 2);
    if width == 0 || height == 0 {
        return Err(io::Error::other(
            "CFA extraction needs a complete Bayer tile",
        ));
    }
    let red = filters(frame)?.iter().position(|&c| c == 0).unwrap();
    let trio = [[1, 2, 3], [0, 2, 3], [1, 0, 3], [1, 2, 0]][red];
    let stride = frame.width() as usize;
    let count = width as usize * height as usize;
    let input = frame.plane(0).unwrap();
    let mut ha = Vec::with_capacity(count);
    let mut oiii = dual.then(|| Vec::with_capacity(count));
    let float = frame.bitpix() < 0;
    for y in 0..height as usize {
        for x in 0..width as usize {
            let i = (2 * y) * stride + 2 * x;
            let c = [
                input[i],
                input[i + 1],
                input[i + stride],
                input[i + stride + 1],
            ];
            ha.push(c[red]);
            if let Some(oiii) = oiii.as_mut() {
                let [a, b, c] = trio.map(|i| c[i]);
                oiii.push(if float {
                    f64::from((a as f32 + b as f32 + c as f32) / 3.0)
                } else {
                    ((a + b + c) / 3.0).trunc()
                });
            }
        }
    }
    let product = |pixels| {
        let depth = if float { -32 } else { frame.bitpix() };
        let mut output = frame.processed_layout((width, height, 1), depth, pixels, None);
        output.remove_bayer();
        output.scale_pixel_size(2.0);
        output
    };
    Ok((product(ha), oiii.map(product)))
}

pub(crate) fn extract_sequence(
    path: &Path,
    seq: &Sequence,
    prefix: &str,
    dual: bool,
) -> io::Result<()> {
    let included: Vec<_> = seq
        .frames()
        .iter()
        .enumerate()
        .filter_map(|(index, frame)| frame.included().then_some(index))
        .collect();
    if included.is_empty() {
        return Err(io::Error::other("No images selected for CFA extraction"));
    }
    let mut outputs = vec![seq.regular_with_prefix(prefix, 1)?];
    if dual {
        outputs.push(seq.regular_with_prefix("OIII_", 1)?);
    }
    for output in &mut outputs {
        output.retain_registered(&included);
    }
    let mut written = Vec::new();
    let result = (|| {
        for (out_index, index) in included.into_iter().enumerate() {
            let frame = FitsImage::open(seq.frame_path(path, index, "fit")?)?;
            let (ha, oiii) = extract(&frame, dual)?;
            for (seq, image) in outputs.iter().zip(std::iter::once(ha).chain(oiii)) {
                let target = path.with_file_name(format!("{}.fit", seq.regular_stem(out_index)?));
                image.save(&target, false)?;
                written.push(target);
            }
        }
        for seq in outputs {
            let target = path.with_file_name(format!("{}.seq", seq.name()));
            seq.save(&target, false)?;
            written.push(target);
        }
        Ok(())
    })();
    if result.is_err() {
        for file in written {
            let _ = fs::remove_file(file);
        }
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn narrowband_preserves_sample_order_and_rounding() {
        let mut image = FitsImage::from_unsigned(
            3,
            2,
            1,
            false,
            vec![50., 70., 999., 200., 81., 999.],
            &[("BAYERPAT", "RGGB"), ("ROWORDER", "BOTTOM-UP")],
        );
        image.set_card("XPIXSZ", "2.3", "2.3");
        let (ha, oiii) = extract(&image, true).unwrap();
        assert_eq!((ha.width(), ha.height()), (1, 1));
        assert_eq!(ha.plane(0).unwrap(), &[200.]);
        assert_eq!(oiii.unwrap().plane(0).unwrap(), &[67.]);
        assert_eq!(ha.keyword("BAYERPAT"), None);
        assert_eq!(ha.keyword("XPIXSZ"), Some("4.6"));
        assert_eq!(ha.keyword("ROWORDER"), Some("BOTTOM-UP"));
    }
}
