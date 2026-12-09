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

const XTRANS_AF_MATRIX_STR: &[u8; 72] =
    b"G0-G0-G3-G3---G--GG1-G1-G0-G0---G--GG2-G2-G1-G1---G--GG3-G3-G2-G2---G--G";

#[derive(Clone, Copy)]
struct XtransRect {
    x: usize,
    y: usize,
    w: usize,
    h: usize,
}

struct XtransCameraSpec {
    model: &'static str,
    af: XtransRect,
    sample: XtransRect,
}

const SUPPORTED_XTRANS: &[XtransCameraSpec] = &[
    XtransCameraSpec {
        model: "Fujifilm X-T1",
        af: XtransRect { x: 1480, y: 997, w: 1972, h: 1313 },
        sample: XtransRect { x: 1992, y: 990, w: 2048, h: 2048 },
    },
    XtransCameraSpec {
        model: "Fujifilm X-T2",
        af: XtransRect { x: 1510, y: 504, w: 3009, h: 3019 },
        sample: XtransRect { x: 1992, y: 990, w: 2048, h: 2048 },
    },
    XtransCameraSpec {
        model: "Fujifilm X-T20",
        af: XtransRect { x: 1510, y: 504, w: 3009, h: 3019 },
        sample: XtransRect { x: 1992, y: 990, w: 2048, h: 2048 },
    },
    XtransCameraSpec {
        model: "Fujifilm X-Pro2",
        af: XtransRect { x: 1510, y: 504, w: 3009, h: 3019 },
        sample: XtransRect { x: 1992, y: 990, w: 2048, h: 2048 },
    },
    XtransCameraSpec {
        model: "Fujifilm X-E3",
        af: XtransRect { x: 1510, y: 504, w: 3009, h: 3019 },
        sample: XtransRect { x: 1992, y: 990, w: 2048, h: 2048 },
    },
    XtransCameraSpec {
        model: "Fujifilm X-H1",
        af: XtransRect { x: 1510, y: 504, w: 3009, h: 3019 },
        sample: XtransRect { x: 1992, y: 990, w: 2048, h: 2048 },
    },
];

fn build_xtrans_af_matrix(pattern: &str) -> Option<[[u8; 6]; 12]> {
    let pat = pattern.as_bytes();
    if pat.len() < 36 {
        return None;
    }
    for i in (0..36).step_by(6) {
        let mut matched = true;
        for j in 0..36 {
            let p_is_g = pat[j] == b'G';
            let m_is_dash = XTRANS_AF_MATRIX_STR[j + i] == b'-';
            if (p_is_g && m_is_dash) || (!p_is_g && !m_is_dash) {
                matched = false;
                break;
            }
        }
        if matched {
            let mut af_matrix = [[0u8; 6]; 12];
            for k in 0..72 {
                af_matrix[k / 6][k % 6] = if k < 72 - i {
                    XTRANS_AF_MATRIX_STR[k + i]
                } else {
                    XTRANS_AF_MATRIX_STR[k + i - 72]
                };
            }
            return Some(af_matrix);
        }
    }
    None
}

fn xtrans_pixel_type(af: XtransRect, x: usize, y: usize, af_matrix: &[[u8; 6]; 12]) -> u8 {
    if x >= af.x && x <= af.x + af.w && y >= af.y && y <= af.y + af.h {
        af_matrix[y % 12][x % 6]
    } else {
        b'X'
    }
}

/// Port of Siril `fix_xtrans_ac` (`src/algos/fix_xtrans_af.c`).
/// Repairs Fujifilm X-Trans phase-detect autofocus pixel offset in a single-channel CFA image.
pub fn fix_xtrans_ac(
    frame: &mut FitsImage,
    pref_af: Option<(usize, usize, usize, usize)>,
    pref_sample: Option<(usize, usize, usize, usize)>,
) -> io::Result<()> {
    let width = frame.width() as usize;
    let height = frame.height() as usize;
    let instrume = frame.keyword("INSTRUME").unwrap_or("").trim();
    let (af, sam) = if let Some(spec) = SUPPORTED_XTRANS
        .iter()
        .find(|s| s.model.eq_ignore_ascii_case(instrume))
    {
        (spec.af, spec.sample)
    } else if let Some((ax, ay, aw, ah)) = pref_af.filter(|&(_, _, w, h)| w != 0 && h != 0) {
        if let Some((_, _, sw, sh)) = pref_sample
            && (sw > width || sh > height)
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "Sample box cannot be bigger than the image.",
            ));
        }
        if aw > width || ah > height {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "AF box cannot be bigger than the image.",
            ));
        }
        let af = XtransRect { x: ax, y: ay, w: aw, h: ah };
        let sam = match pref_sample {
            Some((sx, sy, sw, sh)) if sw != 0 && sh != 0 => XtransRect { x: sx, y: sy, w: sw, h: sh },
            _ => XtransRect {
                x: 0,
                y: 0,
                w: width.saturating_sub(1),
                h: height.saturating_sub(1),
            },
        };
        (af, sam)
    } else {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "Fix X-Trans: Unknown camera and no information available in preferences.",
        ));
    };

    let pattern = frame.keyword("BAYERPAT").unwrap_or("").trim().to_string();
    let af_matrix = build_xtrans_af_matrix(&pattern).ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            "This CFA pattern cannot be handled by fix_xtrans_ac.",
        )
    })?;

    let read_bottom_up = frame.keyword("ROWORDER") == Some("BOTTOM-UP");
    if read_bottom_up {
        frame.flip_axes(false, true)?;
    }

    let mut nfsum = [0.0_f64; 4];
    let mut nfcount = [0_usize; 4];
    let mut afsum = [0.0_f64; 4];
    let mut afcount = [0_usize; 4];

    {
        let plane = frame
            .plane(0)
            .ok_or_else(|| io::Error::other("missing image plane"))?;
        let y_end = (sam.y + sam.h).min(height.saturating_sub(1));
        let x_end = (sam.x + sam.w).min(width.saturating_sub(1));
        for y in sam.y..=y_end {
            for x in sam.x..=x_end {
                let pixel = plane[x + y * width];
                match xtrans_pixel_type(af, x, y, &af_matrix) {
                    b'G' => {
                        for f in 0..4 {
                            nfcount[f] += 1;
                            nfsum[f] += pixel;
                        }
                    }
                    t @ b'0'..=b'3' => {
                        let af_idx = (t - b'0') as usize;
                        for f in 0..4 {
                            if f == af_idx {
                                afcount[f] += 1;
                                afsum[f] += pixel;
                            } else {
                                nfcount[f] += 1;
                                nfsum[f] += pixel;
                            }
                        }
                    }
                    _ => {}
                }
            }
        }
    }

    let mut best_fudge = 0.0_f32;
    let mut best_af_type = 0u8;
    for f in 0..4 {
        if nfcount[f] == 0 || afcount[f] == 0 {
            if read_bottom_up {
                let _ = frame.flip_axes(false, true);
            }
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("Failed to sample enough pixels for AF type {f}."),
            ));
        }
        let nfmean = (nfsum[f] / nfcount[f] as f64) as f32;
        let afmean = (afsum[f] / afcount[f] as f64) as f32;
        let fudge = afmean - nfmean;
        if fudge.abs() > best_fudge.abs() {
            best_fudge = fudge;
            best_af_type = b'0' + f as u8;
        }
    }

    let is_float = frame.bitpix() < 0;
    let plane = frame
        .plane_mut(0)
        .ok_or_else(|| io::Error::other("missing image plane"))?;
    if is_float {
        for y in 0..height {
            for x in 0..width {
                if xtrans_pixel_type(af, x, y, &af_matrix) == best_af_type {
                    let v = plane[x + y * width] as f32 - best_fudge;
                    plane[x + y * width] = f64::from(v);
                }
            }
        }
    } else {
        let fudgew = best_fudge as u16;
        let frac = best_fudge - f32::from(fudgew);
        // Deterministic LCG for fractional dithering on integer images
        let mut rng_state: u32 = 1;
        for y in 0..height {
            for x in 0..width {
                if xtrans_pixel_type(af, x, y, &af_matrix) == best_af_type {
                    rng_state = rng_state.wrapping_mul(1103515245).wrapping_add(12345);
                    let r = ((rng_state >> 16) & 0x7fff) as f32 / 32767.0_f32;
                    let delta = if r >= frac { fudgew } else { fudgew.saturating_add(1) };
                    let cur = plane[x + y * width] as u16;
                    plane[x + y * width] = f64::from(cur.saturating_sub(delta));
                }
            }
        }
    }

    if read_bottom_up {
        frame.flip_axes(false, true)?;
    }
    Ok(())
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
