// SPDX-License-Identifier: GPL-3.0-or-later
// Port of Siril src/algos/extraction.c and Bayer phase selection in
// src/algos/demosaicing.c. Copyright (C) 2012-2021 team free-astro.

use crate::extraction::{extract_green, extract_ha, extract_ha_oiii};
use crate::script::Message;
use crate::{fits::FitsImage, sequence::Sequence};
use std::{
    fs, io,
    path::{Path, PathBuf},
};

/// Pattern names in `sensor_pattern` order (`filter_pattern[]` upstream).
pub(crate) const PATTERNS: [&str; 4] = ["RGGB", "BGGR", "GBRG", "GRBG"];

/// The `com.pref.debayer` settings that drive `get_bayer_pattern()` and
/// `retrieve_Bayer_pattern()`.
#[derive(Clone, Copy, Debug)]
pub(crate) struct PhaseOptions {
    /// `com.pref.debayer.use_bayer_header`
    pub use_bayer_header: bool,
    /// `com.pref.debayer.bayer_pattern`, an index into [`PATTERNS`].
    pub pattern: usize,
    /// `com.pref.debayer.top_down`
    pub roworder_top_down: bool,
    /// `com.pref.debayer.xbayeroff`
    pub x_offset: i32,
    /// `com.pref.debayer.ybayeroff`
    pub y_offset: i32,
}

impl Default for PhaseOptions {
    fn default() -> Self {
        Self {
            use_bayer_header: true,
            pattern: 0,
            roworder_top_down: true,
            x_offset: 0,
            y_offset: 0,
        }
    }
}

/// Message emitted by `get_bayer_pattern()` when the header disagrees with the
/// configured pattern.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PatternNote {
    /// `No Bayer pattern found in the header file.`
    MissingInHeader,
    /// `Bayer pattern found in header ... Overriding settings.`
    Overridden {
        header: &'static str,
        settings: &'static str,
    },
}

/// `retrieveBayerPatternFromChar()`: `filter_pattern[]` index, `None` when the
/// string is not a 4-character Bayer pattern.
fn pattern_index(name: &str) -> Option<usize> {
    PATTERNS
        .iter()
        .position(|pattern| pattern.eq_ignore_ascii_case(name))
}

/// `get_bayer_pattern()`: the pattern that applies to `frame` before the
/// orientation corrections of `retrieve_Bayer_pattern()`.
///
/// A header pattern longer than four characters means an X-Trans sensor, which
/// upstream reports as an error and the caller turns into a failure.
pub(crate) fn select_pattern(
    frame: &FitsImage,
    options: &PhaseOptions,
) -> io::Result<(&'static str, Option<PatternNote>)> {
    let mut selected = options.pattern.min(PATTERNS.len() - 1);
    let mut note = None;
    if options.use_bayer_header {
        let header = frame.keyword("BAYERPAT").unwrap_or("");
        if header.len() > 4 {
            return Err(io::Error::other(
                "XTRANS pattern not supported for this feature.",
            ));
        }
        match pattern_index(header) {
            Some(index) => {
                if index != selected {
                    note = Some(PatternNote::Overridden {
                        header: PATTERNS[index],
                        settings: PATTERNS[selected],
                    });
                    selected = index;
                }
            }
            None => note = Some(PatternNote::MissingInHeader),
        }
    }
    Ok((PATTERNS[selected], note))
}

/// `retrieve_Bayer_pattern()`: `retrieveBayerPatternFromChar()` index after the
/// XBAYEROFF/YBAYROFF/ROWORDER corrections.
fn corrected_index(frame: &FitsImage, options: &PhaseOptions) -> io::Result<usize> {
    let (name, _) = select_pattern(frame, options)?;
    let mut pattern = pattern_index(name).unwrap_or(0);
    let (x_offset, y_offset) = if options.use_bayer_header {
        (
            frame.keyword("XBAYROFF").map(|v| v.parse::<i32>()).transpose(),
            frame.keyword("YBAYROFF").map(|v| v.parse::<i32>()).transpose(),
        )
    } else {
        (Ok(Some(options.x_offset)), Ok(Some(options.y_offset)))
    };
    let top_down = if options.use_bayer_header {
        match frame.keyword("ROWORDER") {
            Some("TOP-DOWN") => true,
            Some("BOTTOM-UP") => false,
            _ => options.roworder_top_down,
        }
    } else {
        options.roworder_top_down
    };
    // `xbayeroff == 1` swaps RGGB/GRBG and BGGR/GBRG.
    if x_offset.unwrap_or(None) == Some(1) {
        pattern = [3, 2, 1, 0][pattern];
    }
    // `ybayeroff == 1` swaps RGGB/GBRG and BGGR/GRBG.
    if y_offset.unwrap_or(None) == Some(1) {
        pattern = [2, 3, 0, 1][pattern];
    }
    // A bottom-up frame with an even height needs the same row swap.
    if !top_down && frame.height().is_multiple_of(2) {
        pattern = [2, 3, 0, 1][pattern];
    }
    Ok(pattern)
}

/// 2x2 tile of filter indices (`R=0, G=1, B=2`) in stored row order, i.e.
/// `[TL, TR, BL, BR]` == upstream `[c0, c1, c2, c3]`.
pub(crate) fn tile(frame: &FitsImage, options: &PhaseOptions) -> io::Result<[usize; 4]> {
    Ok(match corrected_index(frame, options)? {
        0 => [0, 1, 1, 2],
        1 => [2, 1, 1, 0],
        2 => [1, 2, 0, 1],
        _ => [1, 0, 2, 1],
    })
}

/// Which CFA product a sequence command writes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ExtractMode {
    /// `seqextract_Ha`: one `Ha_` plane, named after the source frames.
    Ha,
    /// `seqextract_Green`: one `Green_` plane, named after the source frames.
    Green,
    /// `seqextract_HaOIII`: `Ha_` and `OIII_` planes per frame.
    HaOiii,
    /// `seqsplit_cfa`: four `{prefix}{0..3}_` planes per frame, numbered from
    /// zero in output order (`split_cfa_image_hook()` names them itself).
    SplitCfa,
}

fn extract(
    frame: &FitsImage,
    options: &PhaseOptions,
    mode: ExtractMode,
) -> io::Result<(FitsImage, Option<FitsImage>)> {
    if frame.channels() != 1 {
        return Err(io::Error::other(
            "Siril cannot split CFA channel. Make sure your image is in CFA mode.",
        ));
    }
    let tile = tile(frame, options)?;
    match mode {
        ExtractMode::Ha => Ok((extract_ha(frame, tile)?, None)),
        ExtractMode::Green => Ok((extract_green(frame, tile)?, None)),
        ExtractMode::HaOiii => {
            let (ha, oiii) = extract_ha_oiii(frame, tile)?;
            Ok((ha, Some(oiii)))
        }
        ExtractMode::SplitCfa => unreachable!("split CFA does not use the channel products"),
    }
}

/// `save1fits16()`/`save1fits32()` for a sequence product.
fn save_product(
    image: &FitsImage,
    name: &str,
    directory: &Path,
    log: &mut impl FnMut(Message),
) -> io::Result<PathBuf> {
    let path = directory.join(name);
    image.save_processed_image(&path, true)?;
    log(Message::Log(&format!(
        "Saving FITS: file {name}, {} layer(s), {}x{} pixels",
        image.channels(),
        image.width(),
        image.height()
    )));
    Ok(path)
}

/// `apply_extract*_to_sequence()` and `apply_split_cfa_to_sequence()`.
///
/// The generic sequence worker names products `{prefix}{seqname}{frame_number}`
/// (`fit_sequence_get_image_filename_prefixed()`), keeping the source frame
/// numbers, except for `split_cfa_image_hook()` which numbers its four planes by
/// output index and embeds the plane index after the prefix.
pub(crate) fn extract_sequence(
    path: &Path,
    seq: &Sequence,
    options: &PhaseOptions,
    mode: ExtractMode,
    prefix: &str,
    mut log: impl FnMut(Message),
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
    let directory = path.parent().unwrap_or_else(|| Path::new("."));
    let ext = "fit";
    let mut written = Vec::new();
    let result = (|| {
        for (out_index, index) in included.into_iter().enumerate() {
            let frame = FitsImage::open(seq.frame_path(path, index, ext)?)?;
            if mode == ExtractMode::SplitCfa {
                for (plane, image) in crate::extraction::split_cfa(&frame)?.iter().enumerate() {
                    let name = format!("{prefix}{plane}_{}{out_index:05}.{ext}", seq.name());
                    written.push(save_product(image, &name, directory, &mut log)?);
                }
                continue;
            }
            let (name, note) = select_pattern(&frame, options)?;
            match note {
                Some(PatternNote::MissingInHeader) => {
                    log(Message::Log("No Bayer pattern found in the header file."));
                }
                Some(PatternNote::Overridden { header, settings }) => {
                    log(Message::Log(&format!(
                        "Bayer pattern found in header ({header}) is different from                          Bayer pattern in settings ({settings}). Overriding settings."
                    )));
                }
                None => {}
            }
            log(Message::Log(&format!("Filter Pattern: {name}")));
            let (first, second) = extract(&frame, options, mode)?;
            // `dual_save()` writes the OIII product under its own prefix.
            let mut products = vec![(prefix, first)];
            if let Some(oiii) = second {
                products.push(("OIII_", oiii));
            }
            for (product_prefix, image) in products {
                let stem = seq.regular_stem(out_index)?;
                let name = format!("{product_prefix}{stem}.{ext}");
                written.push(save_product(&image, &name, directory, &mut log)?);
            }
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
        let (ha, oiii) = extract(&image, &PhaseOptions::default(), ExtractMode::HaOiii).unwrap();
        assert_eq!((ha.width(), ha.height()), (1, 1));
        assert_eq!(ha.plane(0).unwrap(), &[200.]);
        assert_eq!(oiii.unwrap().plane(0).unwrap(), &[67.]);
        assert_eq!(ha.keyword("BAYERPAT"), None);
        assert_eq!(ha.keyword("XPIXSZ"), Some("4.6"));
        assert_eq!(ha.keyword("ROWORDER"), Some("BOTTOM-UP"));
    }
}
