// SPDX-License-Identifier: GPL-3.0-or-later
// Rust port of Siril debayer dispatch (src/algos/demosaicing.c,
// src/algos/demosaicing_rtp.cpp) and librtprocess demosaicing kernels
// (super_pixel, bayerfast, vng4, ahd, rcd, etc.).

use crate::{
    fits::{FitsImage, MAX_SAMPLES},
    rcd,
};
mod dcb;
mod hphd;
mod igv;
mod lmmse;
mod sleef;
mod xtrans;

use std::io;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DebayerAlgo {
    Bilinear = 0,
    Vng = 1,
    Ahd = 2,
    Amaze = 3,
    Dcb = 4,
    Hphd = 5,
    Igv = 6,
    Lmmse = 7,
    Rcd = 8,
    SuperPixel = 9,
    XTrans = 10,
}

impl DebayerAlgo {
    pub fn from_u32(v: u32) -> Self {
        match v {
            0 => Self::Bilinear,
            1 => Self::Vng,
            2 => Self::Ahd,
            3 => Self::Amaze,
            4 => Self::Dcb,
            5 => Self::Hphd,
            6 => Self::Igv,
            7 => Self::Lmmse,
            9 => Self::SuperPixel,
            10 => Self::XTrans,
            _ => Self::Rcd,
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct DebayerConfig {
    pub algo: DebayerAlgo,
    pub pattern: u32,
    pub use_bayer_header: bool,
    pub roworder_top_down: bool,
    pub bayer_offset: [i32; 2],
}

impl Default for DebayerConfig {
    fn default() -> Self {
        Self {
            algo: DebayerAlgo::Rcd,
            pattern: 0,
            use_bayer_header: true,
            roworder_top_down: true,
            bayer_offset: [0; 2],
        }
    }
}

/// Resolve the 2x2 Bayer tile `[TL, TR, BL, BR]` (R=0, G=1, B=2) using Siril's
/// `retrieve_Bayer_pattern` rules and `DebayerConfig`.
pub(crate) fn resolve_bayer_filter(
    image: &FitsImage,
    cfg: DebayerConfig,
) -> io::Result<[usize; 4]> {
    let mut tile = if cfg.use_bayer_header {
        let pat = image
            .keyword("BAYERPAT")
            .unwrap_or("")
            .trim()
            .to_ascii_uppercase();
        match pat.as_str() {
            "RGGB" => [0, 1, 1, 2],
            "BGGR" => [2, 1, 1, 0],
            "GBRG" => [1, 2, 0, 1],
            "GRBG" => [1, 0, 2, 1],
            p if xtrans::Cfa::recognized(p) => {
                return Err(io::Error::other(
                    "XTRANS pattern detected; Bayer filter not applicable",
                ));
            }
            _ => pattern_index_to_tile(cfg.pattern),
        }
    } else {
        pattern_index_to_tile(cfg.pattern)
    };

    let top_down = sensor_order(image, cfg);

    let [xbayeroff, ybayeroff] = if cfg.use_bayer_header {
        ["XBAYROFF", "YBAYROFF"]
            .map(|key| image.keyword(key).and_then(|s| s.parse::<i32>().ok()) == Some(1))
    } else {
        cfg.bayer_offset.map(|offset| offset == 1)
    };

    if xbayeroff {
        tile.swap(0, 1);
        tile.swap(2, 3);
    }
    if ybayeroff ^ (!top_down && image.height().is_multiple_of(2)) {
        tile.swap(0, 2);
        tile.swap(1, 3);
    }
    Ok(tile)
}

fn pattern_index_to_tile(idx: u32) -> [usize; 4] {
    match idx {
        1 => [2, 1, 1, 0], // BGGR
        2 => [1, 2, 0, 1], // GBRG
        3 => [1, 0, 2, 1], // GRBG
        _ => [0, 1, 1, 2], // RGGB
    }
}

pub(crate) fn debayer_with_config(image: &FitsImage, cfg: DebayerConfig) -> io::Result<FitsImage> {
    if image.channels() != 1 {
        return Err(io::Error::other(
            "Cannot perform debayering on image with more than one channel",
        ));
    }
    let header_is_xtrans = cfg.use_bayer_header
        && image
            .keyword("BAYERPAT")
            .map(|p| xtrans::Cfa::recognized(p.trim()))
            .unwrap_or(false);
    let algo = if header_is_xtrans {
        DebayerAlgo::XTrans
    } else {
        cfg.algo
    };

    match algo {
        DebayerAlgo::Rcd => {
            let filter = resolve_bayer_filter(image, cfg)?;
            rcd::debayer_with_filter(image, filter)
        }
        DebayerAlgo::SuperPixel => {
            let filter = resolve_bayer_filter(image, cfg)?;
            super_pixel(image, filter)
        }
        DebayerAlgo::Bilinear => {
            let filter = resolve_bayer_filter(image, cfg)?;
            run_rtp_bayer(image, filter, bayerfast_demosaic)
        }
        DebayerAlgo::Vng => {
            let filter = resolve_bayer_filter(image, cfg)?;
            run_rtp_bayer(image, filter, vng4_demosaic)
        }
        DebayerAlgo::Ahd => {
            let filter = resolve_bayer_filter(image, cfg)?;
            run_rtp_bayer(image, filter, ahd_demosaic)
        }
        DebayerAlgo::Hphd => {
            let filter = resolve_bayer_filter(image, cfg)?;
            run_rtp_bayer(image, filter, hphd::demosaic)
        }
        DebayerAlgo::Dcb => {
            let filter = resolve_bayer_filter(image, cfg)?;
            run_rtp_bayer(image, filter, dcb::demosaic)
        }
        DebayerAlgo::Igv => {
            let filter = resolve_bayer_filter(image, cfg)?;
            run_rtp_bayer(image, filter, igv::demosaic)
        }
        DebayerAlgo::Lmmse => {
            let filter = resolve_bayer_filter(image, cfg)?;
            run_rtp_bayer(image, filter, lmmse::lmmse_demosaic)
        }
        DebayerAlgo::XTrans => {
            let pattern = image.keyword("BAYERPAT").unwrap_or("").trim();
            let cfa = xtrans::Cfa::parse(pattern).ok_or_else(|| {
                io::Error::new(
                    io::ErrorKind::InvalidData,
                    "FITS header does not contain a proper XTRANS pattern",
                )
            })?;
            let top_down = sensor_order(image, cfg);
            run_rtp(image, |w, h, raw, [r, g, b]| {
                if !top_down {
                    flip_rows(raw, w, h);
                }
                xtrans::demosaic(w, h, raw, [&mut *r, &mut *g, &mut *b], &cfa);
                if !top_down {
                    for plane in [r, g, b] {
                        flip_rows(plane, w, h);
                    }
                }
            })
        }
        DebayerAlgo::Amaze => Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "AMaZE demosaicing is not implemented",
        )),
    }
}

fn sensor_order(image: &FitsImage, cfg: DebayerConfig) -> bool {
    if cfg.use_bayer_header {
        match image.keyword("ROWORDER") {
            Some("TOP-DOWN") => return true,
            Some("BOTTOM-UP") => return false,
            _ => {}
        }
    }
    cfg.roworder_top_down
}

fn flip_rows(samples: &mut [f32], w: usize, h: usize) {
    for i in 0..h / 2 {
        let j = (h - i - 1) * w;
        let (first, last) = samples.split_at_mut(j);
        first[i * w..(i + 1) * w].swap_with_slice(&mut last[..w]);
    }
}

fn run_rtp_bayer<F>(image: &FitsImage, filter: [usize; 4], kernel: F) -> io::Result<FitsImage>
where
    F: FnOnce(usize, usize, &[f32], &mut [f32], &mut [f32], &mut [f32], [usize; 4]),
{
    run_rtp(image, |w, h, raw, [r, g, b]| {
        kernel(w, h, raw, r, g, b, filter)
    })
}

/// Shared float/ushort normalization matching Siril's `demosaicing_rtp.cpp`.
fn run_rtp(
    image: &FitsImage,
    kernel: impl FnOnce(usize, usize, &mut [f32], [&mut [f32]; 3]),
) -> io::Result<FitsImage> {
    let (w, h) = (image.width() as usize, image.height() as usize);
    if w < 2 || h < 2 || w * h > MAX_SAMPLES / 3 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "invalid dimensions for debayering",
        ));
    }
    let bitpix = image.bitpix();
    let mut raw: Vec<f32> = image.plane(0).unwrap().iter().map(|&p| p as f32).collect();
    let (mut min, mut inverse) = (0.0_f32, 1.0_f32);
    if bitpix < 0 {
        let (lo, hi) = raw
            .iter()
            .fold((f32::INFINITY, f32::NEG_INFINITY), |(a, b), &p| {
                (a.min(p), b.max(p))
            });
        if hi == lo {
            return Err(io::Error::other("Normalisation for debayering: min = max"));
        }
        min = lo;
        let factor = 65535.0_f32 / (hi - lo);
        inverse = 1.0_f32 / factor;
        for v in &mut raw {
            *v = (*v - lo) * factor;
        }
    }
    let n = w * h;
    let mut red = vec![0.0_f32; n];
    let mut green = vec![0.0_f32; n];
    let mut blue = vec![0.0_f32; n];
    kernel(w, h, &mut raw, [&mut red, &mut green, &mut blue]);

    let mut output = Vec::with_capacity(n * 3);
    for plane in [&red, &green, &blue] {
        for &v in plane {
            let out = match bitpix {
                8 if v >= 0.5 => f32::from((v + 0.5) as u8),
                16 if v >= 0.5 => f32::from((v + 0.5) as u16),
                8 | 16 => 0.0,
                _ => v * inverse + min,
            };
            output.push(f64::from(out));
        }
    }
    let mut out = image.processed_layout((image.width(), image.height(), 3), bitpix, output, None);
    out.remove_bayer();
    Ok(out)
}

#[inline]
fn fc(filter: [usize; 4], row: usize, col: usize) -> usize {
    filter[(row & 1) * 2 + (col & 1)]
}

#[inline]
fn fc4(filter: [usize; 4], row: usize, col: usize) -> usize {
    let c = filter[(row & 1) * 2 + (col & 1)];
    if c == 1 && (row & 1) == 1 { 3 } else { c }
}

/// Port of `bayerborder_demosaic` (`librtprocess/src/demosaic/border.cc`).
fn bayerborder_demosaic(
    w: usize,
    h: usize,
    border: usize,
    raw: &[f32],
    red: &mut [f32],
    green: &mut [f32],
    blue: &mut [f32],
    filter: [usize; 4],
) {
    for y in 0..h {
        for x in 0..w {
            if x >= border && x + border < w && y >= border && y + border < h {
                continue;
            }
            let mut sum = [0.0_f32; 3];
            let mut count = [0_u8; 3];
            for j in y.saturating_sub(1)..=(y + 1).min(h - 1) {
                for i in x.saturating_sub(1)..=(x + 1).min(w - 1) {
                    let c = fc(filter, j, i);
                    sum[c] += raw[j * w + i];
                    count[c] += 1;
                }
            }
            let idx = y * w + x;
            let known = fc(filter, y, x);
            red[idx] = if known == 0 {
                raw[idx]
            } else {
                sum[0] / f32::from(count[0])
            };
            green[idx] = if known == 1 {
                raw[idx]
            } else {
                sum[1] / f32::from(count[1])
            };
            blue[idx] = if known == 2 {
                raw[idx]
            } else {
                sum[2] / f32::from(count[2])
            };
        }
    }
}

/// Port of `super_pixel_ushort` / `super_pixel_float` (`src/algos/demosaicing.c`).
fn super_pixel(image: &FitsImage, filter: [usize; 4]) -> io::Result<FitsImage> {
    let w = image.width() as usize;
    let h = image.height() as usize;
    // The upstream kernel writes only complete 2×2 CFA cells. Do not carry
    // the unwritten slots from its ceil-sized buffer into the FITS output.
    let new_w = w / 2;
    let new_h = h / 2;
    if new_w == 0 || new_h == 0 || new_w * new_h > MAX_SAMPLES / 3 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "invalid dimensions for super-pixel debayering",
        ));
    }
    let bitpix = image.bitpix();
    let src = image.plane(0).unwrap();
    let n = new_w * new_h;
    let mut out = vec![0.0_f64; n * 3];

    let r_pos = filter.iter().position(|&c| c == 0).unwrap();
    let b_pos = filter.iter().position(|&c| c == 2).unwrap();
    let g0 = filter.iter().position(|&c| c == 1).unwrap();
    let g1 = filter.iter().rposition(|&c| c == 1).unwrap();

    let mut dst_idx = 0usize;
    let mut row = 0usize;
    while row + 1 < h {
        let mut col = 0usize;
        while col + 1 < w {
            let cell = [
                src[col + row * w] as f32,
                src[col + 1 + row * w] as f32,
                src[col + (row + 1) * w] as f32,
                src[col + 1 + (row + 1) * w] as f32,
            ];
            let r = cell[r_pos];
            let g = (cell[g0] + cell[g1]) * 0.5_f32;
            let b = cell[b_pos];
            if bitpix < 0 {
                out[dst_idx] = f64::from(r);
                out[n + dst_idx] = f64::from(g);
                out[2 * n + dst_idx] = f64::from(b);
            } else {
                let g_round = if bitpix == 8 {
                    g.round().clamp(0.0, 255.0)
                } else {
                    g.round().clamp(0.0, 65535.0)
                };
                out[dst_idx] = f64::from(r);
                out[n + dst_idx] = f64::from(g_round);
                out[2 * n + dst_idx] = f64::from(b);
            }
            dst_idx += 1;
            col += 2;
        }
        row += 2;
    }

    let mut result = image.processed_layout((new_w as u32, new_h as u32, 3), bitpix, out, None);
    result.remove_bayer();
    Ok(result)
}

#[cfg(test)]
mod super_pixel_tests {
    use super::*;

    #[test]
    fn super_pixel_keeps_only_defined_cells_in_odd_dimensions() {
        let src = FitsImage::from_unsigned(
            5,
            3,
            1,
            false,
            vec![
                100., 210., 300., 411., 0., 211., 120., 409., 350., 0., 0., 0., 0., 0., 0.,
            ],
            &[("BAYERPAT", "RGGB")],
        );
        let rgb = super_pixel(&src, [0, 1, 1, 2]).unwrap();
        assert_eq!((rgb.width(), rgb.height(), rgb.channels()), (2, 1, 3));
        assert_eq!(rgb.plane(0).unwrap(), &[100., 300.]);
        assert_eq!(rgb.plane(1).unwrap(), &[211., 410.]);
        assert_eq!(rgb.plane(2).unwrap(), &[120., 350.]);
        assert_eq!(rgb.keyword("BAYERPAT"), None);
    }
}

/// Port of `bayerfast_demosaic` (`librtprocess/src/demosaic/bayerfast.cc`),
/// called by Siril for `BAYER_BILINEAR`.
fn bayerfast_demosaic(
    w: usize,
    h: usize,
    raw: &[f32],
    red: &mut [f32],
    green: &mut [f32],
    blue: &mut [f32],
    filter: [usize; 4],
) {
    const TS: usize = 224;
    const BORD: usize = 5;
    let clip_pt = 4.0_f32 * 65535.0_f32;
    bayerborder_demosaic(w, h, BORD, raw, red, green, blue, filter);
    if w <= 2 * BORD || h <= 2 * BORD {
        return;
    }

    let invgrad = |x: f32, sse: bool| {
        let d = 4.0_f32 + x;
        let sq = d * d;
        if sse {
            #[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
            {
                #[cfg(target_arch = "x86")]
                use std::arch::x86::{_mm_cvtss_f32, _mm_rcp_ss, _mm_set_ss};
                #[cfg(target_arch = "x86_64")]
                use std::arch::x86_64::{_mm_cvtss_f32, _mm_rcp_ss, _mm_set_ss};
                let rcp = unsafe { _mm_cvtss_f32(_mm_rcp_ss(_mm_set_ss(sq))) };
                16.0_f32 * rcp
            }
            #[cfg(not(any(target_arch = "x86", target_arch = "x86_64")))]
            {
                16.0_f32 / sq
            }
        } else {
            16.0_f32 / sq
        }
    };

    let mut greentile = vec![0.0_f32; TS * TS];
    let mut redtile = vec![0.0_f32; TS * TS];
    let mut bluetile = vec![0.0_f32; TS * TS];

    let mut top = BORD - 2;
    while top < h - BORD + 2 {
        let mut left = BORD - 2;
        while left < w - BORD + 2 {
            let bottom = (top + TS).min(h - BORD + 2);
            let right = (left + TS).min(w - BORD + 2);

            for (rr, i) in (top..bottom).enumerate() {
                let sse_end = left + ((right - left) / 4) * 4;
                for (cc, j) in (left..right).enumerate() {
                    let v = raw[i * w + j];
                    if fc(filter, i, j) == 1 {
                        greentile[rr * TS + cc] = v;
                    } else {
                        let use_sse = j < sse_end;
                        let wtu = invgrad(
                            (raw[(i + 1) * w + j] - raw[(i - 1) * w + j]).abs()
                                + (v - raw[(i - 2) * w + j]).abs()
                                + (raw[(i - 1) * w + j] - raw[(i - 3) * w + j]).abs(),
                            use_sse,
                        );
                        let wtd = invgrad(
                            (raw[(i - 1) * w + j] - raw[(i + 1) * w + j]).abs()
                                + (v - raw[(i + 2) * w + j]).abs()
                                + (raw[(i + 1) * w + j] - raw[(i + 3) * w + j]).abs(),
                            use_sse,
                        );
                        let wtl = invgrad(
                            (raw[i * w + j + 1] - raw[i * w + j - 1]).abs()
                                + (v - raw[i * w + j - 2]).abs()
                                + (raw[i * w + j - 1] - raw[i * w + j - 3]).abs(),
                            use_sse,
                        );
                        let wtr = invgrad(
                            (raw[i * w + j - 1] - raw[i * w + j + 1]).abs()
                                + (v - raw[i * w + j + 2]).abs()
                                + (raw[i * w + j + 1] - raw[i * w + j + 3]).abs(),
                            use_sse,
                        );
                        greentile[rr * TS + cc] = (wtu * raw[(i - 1) * w + j]
                            + wtd * raw[(i + 1) * w + j]
                            + wtl * raw[i * w + j - 1]
                            + wtr * raw[i * w + j + 1])
                            / (wtu + wtd + wtl + wtr);
                    }
                    redtile[rr * TS + cc] = v;
                    bluetile[rr * TS + cc] = v;
                }
            }

            for (rr_off, i) in (top + 1..bottom.saturating_sub(1)).enumerate() {
                let rr = rr_off + 1;
                let is_red_row = fc(filter, i, left + (fc(filter, i, 2) & 1) + 1) == 0;
                let mut cc = (fc(filter, i, 2) & 1) + 1;
                let mut j = left + cc;
                while j + 1 < right {
                    let gsum = greentile[(rr - 1) * TS + (cc - 1)]
                        + greentile[(rr - 1) * TS + (cc + 1)]
                        + greentile[(rr + 1) * TS + (cc + 1)]
                        + greentile[(rr + 1) * TS + (cc - 1)];
                    let rsum = (raw[(i - 1) * w + j - 1]
                        + raw[(i - 1) * w + j + 1]
                        + raw[(i + 1) * w + j + 1]
                        + raw[(i + 1) * w + j - 1])
                        .min(clip_pt);
                    let val = greentile[rr * TS + cc] - 0.25_f32 * (gsum - rsum);
                    if is_red_row {
                        bluetile[rr * TS + cc] = val;
                    } else {
                        redtile[rr * TS + cc] = val;
                    }
                    j += 2;
                    cc += 2;
                }
            }

            for (rr_off, i) in (top + 2..bottom.saturating_sub(2)).enumerate() {
                let rr = rr_off + 2;
                let mut cc = 2 + (fc(filter, i, 2) & 1);
                let mut j = left + cc;
                while j + 2 < right {
                    let g = greentile[rr * TS + cc];
                    let k = rr * TS + cc;
                    let gsum =
                        greentile[k - TS] + greentile[k + TS] + greentile[k - 1] + greentile[k + 1];
                    for tile in [&mut redtile, &mut bluetile] {
                        tile[k] = g - 0.25
                            * (gsum - tile[k - TS] - tile[k + TS] - tile[k - 1] - tile[k + 1]);
                    }
                    j += 2;
                    cc += 2;
                }
            }

            for (rr_off, i) in (top + 2..bottom.saturating_sub(2)).enumerate() {
                let rr = rr_off + 2;
                for (cc_off, j) in (left + 2..right.saturating_sub(2)).enumerate() {
                    let cc = cc_off + 2;
                    red[i * w + j] = redtile[rr * TS + cc];
                    green[i * w + j] = greentile[rr * TS + cc];
                    blue[i * w + j] = bluetile[rr * TS + cc];
                }
            }

            left += TS - 4;
        }
        top += TS - 4;
    }
}

/// Port of `vng4_demosaic` (`librtprocess/src/demosaic/vng4.cc`).
fn vng4_demosaic(
    w: usize,
    h: usize,
    raw: &[f32],
    red: &mut [f32],
    green: &mut [f32],
    blue: &mut [f32],
    filter: [usize; 4],
) {
    #[rustfmt::skip]
    const TERMS: [i16; 64 * 6] = [
        -2, -2, 0, -1, 0, 0x01, -2, -2, 0, 0, 1, 0x01, -2, -1, -1, 0, 0, 0x01,
        -2, -1, 0, -1, 0, 0x02, -2, -1, 0, 0, 0, 0x03, -2, -1, 0, 1, 1, 0x01,
        -2, 0, 0, -1, 0, 0x06, -2, 0, 0, 0, 1, 0x02, -2, 0, 0, 1, 0, 0x03,
        -2, 1, -1, 0, 0, 0x04, -2, 1, 0, -1, 1, 0x04, -2, 1, 0, 0, 0, 0x06,
        -2, 1, 0, 1, 0, 0x02, -2, 2, 0, 0, 1, 0x04, -2, 2, 0, 1, 0, 0x04,
        -1, -2, -1, 0, 0, 0x80, -1, -2, 0, -1, 0, 0x01, -1, -2, 1, -1, 0, 0x01,
        -1, -2, 1, 0, 1, 0x01, -1, -1, -1, 1, 0, 0x88, -1, -1, 1, -2, 0, 0x40,
        -1, -1, 1, -1, 0, 0x22, -1, -1, 1, 0, 0, 0x33, -1, -1, 1, 1, 1, 0x11,
        -1, 0, -1, 2, 0, 0x08, -1, 0, 0, -1, 0, 0x44, -1, 0, 0, 1, 0, 0x11,
        -1, 0, 1, -2, 1, 0x40, -1, 0, 1, -1, 0, 0x66, -1, 0, 1, 0, 1, 0x22,
        -1, 0, 1, 1, 0, 0x33, -1, 0, 1, 2, 1, 0x10, -1, 1, 1, -1, 1, 0x44,
        -1, 1, 1, 0, 0, 0x66, -1, 1, 1, 1, 0, 0x22, -1, 1, 1, 2, 0, 0x10,
        -1, 2, 0, 1, 0, 0x04, -1, 2, 1, 0, 1, 0x04, -1, 2, 1, 1, 0, 0x04,
        0, -2, 0, 0, 1, 0x80, 0, -1, 0, 1, 1, 0x88, 0, -1, 1, -2, 0, 0x40,
        0, -1, 1, 0, 0, 0x11, 0, -1, 2, -2, 0, 0x40, 0, -1, 2, -1, 0, 0x20,
        0, -1, 2, 0, 0, 0x30, 0, -1, 2, 1, 1, 0x10, 0, 0, 0, 2, 1, 0x08,
        0, 0, 2, -2, 1, 0x40, 0, 0, 2, -1, 0, 0x60, 0, 0, 2, 0, 1, 0x20,
        0, 0, 2, 1, 0, 0x30, 0, 0, 2, 2, 1, 0x10, 0, 1, 1, 0, 0, 0x44,
        0, 1, 1, 2, 0, 0x10, 0, 1, 2, -1, 1, 0x40, 0, 1, 2, 0, 0, 0x60,
        0, 1, 2, 1, 0, 0x20, 0, 1, 2, 2, 0, 0x10, 1, -2, 1, 0, 0, 0x80,
        1, -1, 1, 1, 0, 0x88, 1, 0, 1, 2, 0, 0x08, 1, 0, 2, -1, 0, 0x40,
        1, 0, 2, 1, 0, 0x10,
    ];
    const CHOOD: [i16; 16] = [-1, -1, -1, 0, -1, 1, 0, 1, 1, 1, 1, 0, 1, -1, 0, -1];

    if w <= 6 || h <= 6 {
        bayerborder_demosaic(w, h, 3, raw, red, green, blue, filter);
        return;
    }

    // 4-color working image (R=0, G1=1, B=2, G2=3)
    let mut image = vec![[0.0_f32; 4]; w * h];
    for row in 0..h {
        for col in 0..w {
            image[row * w + col][fc4(filter, row, col)] = raw[row * w + col];
        }
    }

    // Initial bilinear interpolation into `image` for interior pixels
    for row in 1..h - 1 {
        for col in 1..w - 1 {
            let mut sum = [0.0_f32; 4];
            let mut cnt = [0.0_f32; 4];
            for y in -1isize..=1 {
                for x in -1isize..=1 {
                    let shift = if y == 0 { 1 } else { 0 } + if x == 0 { 1 } else { 0 };
                    if shift == 2 {
                        continue;
                    }
                    let m = (1 << shift) as f32;
                    let rr = (row as isize + y) as usize;
                    let cc = (col as isize + x) as usize;
                    let c = fc4(filter, rr, cc);
                    sum[c] += image[rr * w + cc][c] * m;
                    cnt[c] += m;
                }
            }
            let own = fc4(filter, row, col);
            for c in 0..4 {
                if c != own && cnt[c] > 0.0 {
                    image[row * w + col][c] = sum[c] / cnt[c];
                }
            }
        }
    }

    // Precompute gradient terms for the 8x2 phase grid
    #[derive(Clone)]
    struct GradTerm {
        off1: isize,
        c1: usize,
        off2: isize,
        c2: usize,
        weight: f32,
        g0: usize,
        g1: Option<usize>,
    }
    #[derive(Clone, Copy)]
    struct NbrTerm {
        off: isize,
        off2: Option<(isize, usize)>,
    }
    let mut grad_table: Vec<Vec<GradTerm>> = vec![Vec::new(); 16];
    let mut nbr_table: Vec<[NbrTerm; 8]> = vec![[NbrTerm { off: 0, off2: None }; 8]; 16];
    let wi = w as isize;
    for row in 0..8usize {
        for col in 0..2usize {
            let key = row * 2 + col;
            let mut terms_out = Vec::new();
            for t in 0..64 {
                let y1 = TERMS[t * 6] as isize;
                let x1 = TERMS[t * 6 + 1] as isize;
                let y2 = TERMS[t * 6 + 2] as isize;
                let x2 = TERMS[t * 6 + 3] as isize;
                let weight = TERMS[t * 6 + 4];
                let grads = TERMS[t * 6 + 5];
                let c = fc4(
                    filter,
                    (row as isize + y1).rem_euclid(2) as usize,
                    (col as isize + x1).rem_euclid(2) as usize,
                );
                let c2 = fc4(
                    filter,
                    (row as isize + y2).rem_euclid(2) as usize,
                    (col as isize + x2).rem_euclid(2) as usize,
                );
                if c != c2 {
                    continue;
                }
                let diag = if fc4(filter, row, col + 1) == c && fc4(filter, row + 1, col) == c {
                    2
                } else {
                    1
                };
                if (y1 - y2).abs() == diag && (x1 - x2).abs() == diag {
                    continue;
                }
                let mut gs = Vec::new();
                for g in 0..8 {
                    if (grads & (1 << g)) != 0 {
                        gs.push(g);
                    }
                }
                if !gs.is_empty() {
                    terms_out.push(GradTerm {
                        off1: y1 * wi + x1,
                        c1: c,
                        off2: y2 * wi + x2,
                        c2: c,
                        weight: (1 << weight) as f32,
                        g0: gs[0],
                        g1: gs.get(1).copied(),
                    });
                }
            }
            grad_table[key] = terms_out;

            let mut nbrs = [NbrTerm { off: 0, off2: None }; 8];
            let own = fc4(filter, row, col);
            for g in 0..8 {
                let y = CHOOD[g * 2] as isize;
                let x = CHOOD[g * 2 + 1] as isize;
                let c_n = fc4(
                    filter,
                    (row as isize + y).rem_euclid(2) as usize,
                    (col as isize + x).rem_euclid(2) as usize,
                );
                let c_2 = fc4(
                    filter,
                    (row as isize + y * 2).rem_euclid(2) as usize,
                    (col as isize + x * 2).rem_euclid(2) as usize,
                );
                let off2 = if c_n != own && c_2 == own {
                    Some(((y * wi + x) * 2, own))
                } else {
                    None
                };
                nbrs[g] = NbrTerm {
                    off: y * wi + x,
                    off2,
                };
            }
            nbr_table[key] = nbrs;
        }
    }

    for row in 2..h - 2 {
        for col in 2..w - 2 {
            let base = (row * w + col) as isize;
            let color = fc4(filter, row, col);
            let key = (row & 7) * 2 + (col & 1);
            let mut gval = [0.0_f32; 8];
            for term in &grad_table[key] {
                let p1 = image[(base + term.off1) as usize][term.c1];
                let p2 = image[(base + term.off2) as usize][term.c2];
                let diff = (p1 - p2).abs() * term.weight;
                gval[term.g0] += diff;
                if let Some(g1) = term.g1 {
                    gval[g1] += diff;
                }
            }
            let gmin = gval.iter().copied().fold(f32::INFINITY, f32::min);
            let gmax = gval.iter().copied().fold(f32::NEG_INFINITY, f32::max);
            let thold = gmin + gmax * 0.5_f32;

            let mut sum0 = 0.0_f32;
            let mut sum1 = 0.0_f32;
            let greenval = image[base as usize][color];
            let mut num = 0i32;

            if (color & 1) != 0 {
                let alt = color ^ 2;
                for (g, nbr) in nbr_table[key].iter().enumerate() {
                    if gval[g] <= thold {
                        if let Some((off2, c2)) = nbr.off2 {
                            sum0 += greenval + image[(base + off2) as usize][c2];
                        }
                        sum1 += image[(base + nbr.off) as usize][alt];
                        num += 1;
                    }
                }
                sum0 *= 0.5_f32;
            } else {
                for (g, nbr) in nbr_table[key].iter().enumerate() {
                    if gval[g] <= thold {
                        if let Some((off2, c2)) = nbr.off2 {
                            sum0 += greenval + image[(base + off2) as usize][c2];
                        }
                        let pix = image[(base + nbr.off) as usize];
                        sum1 += pix[1] + pix[3];
                        num += 1;
                    }
                }
            }
            green[row * w + col] = greenval + (sum1 - sum0) / (2 * num) as f32;
        }
    }

    // `interpolate_row_redblue` from bayerhelper.h
    for i in 3..h - 3 {
        let is_blue_row = fc(filter, i, 0) == 2 || fc(filter, i, 1) == 2;
        let (ar, ab) = if is_blue_row {
            (&mut blue[i * w..(i + 1) * w], &mut red[i * w..(i + 1) * w])
        } else {
            (&mut red[i * w..(i + 1) * w], &mut blue[i * w..(i + 1) * w])
        };
        let pg = &green[(i - 1) * w..i * w];
        let cg = &green[i * w..(i + 1) * w];
        let ng = &green[(i + 1) * w..(i + 2) * w];
        for j in 3..w - 3 {
            if (fc(filter, i, j) & 1) == 0 {
                ar[j] = raw[i * w + j];
                let mut rb =
                    (raw[(i - 1) * w + j - 1] - pg[j - 1]) + (raw[(i + 1) * w + j - 1] - ng[j - 1]);
                rb +=
                    (raw[(i - 1) * w + j + 1] - pg[j + 1]) + (raw[(i + 1) * w + j + 1] - ng[j + 1]);
                ab[j] = cg[j] + rb * 0.25_f32;
            } else {
                ar[j] = cg[j]
                    + ((raw[i * w + j - 1] - cg[j - 1]) + (raw[i * w + j + 1] - cg[j + 1]))
                        * 0.5_f32;
                ab[j] = cg[j]
                    + ((raw[(i - 1) * w + j] - pg[j]) + (raw[(i + 1) * w + j] - ng[j])) * 0.5_f32;
            }
        }
    }

    bayerborder_demosaic(w, h, 3, raw, red, green, blue, filter);
}

/// Port of `ahd_demosaic` (`librtprocess/src/demosaic/ahd.cc`).
fn ahd_demosaic(
    w: usize,
    h: usize,
    raw: &[f32],
    red: &mut [f32],
    green: &mut [f32],
    blue: &mut [f32],
    filter: [usize; 4],
) {
    const TS: usize = 144;
    const XYZ_RGB: [[f32; 3]; 3] = [
        [0.412453, 0.357580, 0.180423],
        [0.212671, 0.715160, 0.072169],
        [0.019334, 0.119193, 0.950227],
    ];
    const D65_WHITE: [f32; 3] = [0.950456, 1.0, 1.088754];
    // Siril passes `float rgb_cam[3][4] = { 1.0f };` -> rgb_cam[0][0] = 1.0, all others 0.0
    let mut rgb_cam = [[0.0_f32; 3]; 3];
    rgb_cam[0][0] = 1.0_f32;

    let mut xyz_cam = [[0.0_f32; 3]; 3];
    for i in 0..3 {
        for j in 0..3 {
            let mut s = 0.0_f32;
            for k in 0..3 {
                s += XYZ_RGB[i][k] * rgb_cam[k][j] / D65_WHITE[i];
            }
            xyz_cam[i][j] = s;
        }
    }

    let mut cbrt_lut = vec![0.0_f32; 65536];
    for (i, slot) in cbrt_lut.iter_mut().enumerate() {
        let r = i as f64 / 65535.0;
        *slot = if r > 0.008856 {
            r.cbrt() as f32
        } else {
            (7.787 * r + 16.0 / 116.0) as f32
        };
    }
    let lut_lookup = |val: f32| -> f32 {
        if val < 0.0 {
            return cbrt_lut[0];
        }
        let idx = val as i32;
        if idx > 65534 {
            return cbrt_lut[65535];
        }
        let u = idx as usize;
        let diff = val - idx as f32;
        cbrt_lut[u] + (cbrt_lut[u + 1] - cbrt_lut[u]) * diff
    };

    bayerborder_demosaic(w, h, 5, raw, red, green, blue, filter);
    if w <= 10 || h <= 10 {
        return;
    }

    let median3 = |a: f32, b: f32, c: f32| -> f32 { a.min(b).max(b.min(c)).max(a.min(c)) };
    let clip = |v: f32| -> f32 { v.clamp(0.0, 65535.0) };

    let mut rgb = vec![[[0.0_f32; 3]; TS * TS]; 2];
    let mut lab = vec![[[0.0_f32; 3]; TS * TS]; 2];
    let mut homo = vec![vec![0u16; TS * TS]; 2];
    let dirs: [isize; 4] = [-1, 1, -(TS as isize), TS as isize];

    let mut top = 2usize;
    while top + 5 < h {
        let mut left = 2usize;
        while left + 5 < w {
            // Interpolate green horizontally and vertically
            let row_end_g = (top + TS).min(h - 2);
            let col_end_g = (left + TS).min(w - 2);
            for row in top..row_end_g {
                let mut col = left + (fc(filter, row, left) & 1);
                while col < col_end_g {
                    let i = row * w + col;
                    let tr = row - top;
                    let tc = col - left;
                    let val0 = 0.25_f32
                        * ((raw[i - 1] + raw[i] + raw[i + 1]) * 2.0 - raw[i - 2] - raw[i + 2]);
                    rgb[0][tr * TS + tc][1] = median3(val0, raw[i - 1], raw[i + 1]);
                    let val1 = 0.25_f32
                        * ((raw[i - w] + raw[i] + raw[i + w]) * 2.0
                            - raw[i - 2 * w]
                            - raw[i + 2 * w]);
                    rgb[1][tr * TS + tc][1] = median3(val1, raw[i - w], raw[i + w]);
                    col += 2;
                }
            }

            // Interpolate red and blue, convert to CIELab
            let row_end_rb = (top + TS - 1).min(h - 3);
            let col_end_rb = (left + TS - 1).min(w - 3);
            for d in 0..2 {
                for row in top + 1..row_end_rb {
                    let cng = fc(filter, row + 1, fc(filter, row + 1, 0) & 1);
                    let tr = row - top;
                    for col in left + 1..col_end_rb {
                        let tc = col - left;
                        let i = row * w + col;
                        let ti = tr * TS + tc;
                        if fc(filter, row, col) == 1 {
                            rgb[d][ti][2 - cng] = clip(
                                raw[i]
                                    + 0.5_f32
                                        * (raw[i - 1] + raw[i + 1]
                                            - rgb[d][ti - 1][1]
                                            - rgb[d][ti + 1][1]),
                            );
                            rgb[d][ti][cng] = clip(
                                raw[i]
                                    + 0.5_f32
                                        * (raw[i - w] + raw[i + w]
                                            - rgb[d][ti - TS][1]
                                            - rgb[d][ti + TS][1]),
                            );
                            rgb[d][ti][1] = raw[i];
                        } else {
                            let g = rgb[d][ti][1];
                            rgb[d][ti][cng] = clip(
                                g + 0.25_f32
                                    * (raw[i - w - 1]
                                        + raw[i - w + 1]
                                        + raw[i + w - 1]
                                        + raw[i + w + 1]
                                        - rgb[d][ti - TS - 1][1]
                                        - rgb[d][ti - TS + 1][1]
                                        - rgb[d][ti + TS - 1][1]
                                        - rgb[d][ti + TS + 1][1]),
                            );
                            rgb[d][ti][2 - cng] = raw[i];
                        }
                        let pix = rgb[d][ti];
                        let mut xyz = [0.0_f32; 3];
                        for c in 0..3 {
                            xyz[0] += xyz_cam[0][c] * pix[c];
                            xyz[1] += xyz_cam[1][c] * pix[c];
                            xyz[2] += xyz_cam[2][c] * pix[c];
                        }
                        xyz[0] = lut_lookup(xyz[0]);
                        xyz[1] = lut_lookup(xyz[1]);
                        xyz[2] = lut_lookup(xyz[2]);
                        lab[d][ti][0] = 116.0_f32 * xyz[1] - 16.0_f32;
                        lab[d][ti][1] = 500.0_f32 * (xyz[0] - xyz[1]);
                        lab[d][ti][2] = 200.0_f32 * (xyz[1] - xyz[2]);
                    }
                }
            }

            // Build homogeneity maps
            let row_end_h = (top + TS - 2).min(h - 4);
            let col_end_h = (left + TS - 2).min(w - 4);
            for row in top + 2..row_end_h {
                let tr = row - top;
                for col in left + 2..col_end_h {
                    let tc = col - left;
                    let ti = (tr * TS + tc) as isize;
                    let mut ldiff = [[0.0_f32; 4]; 2];
                    let mut abdiff = [[0.0_f32; 4]; 2];
                    for d in 0..2 {
                        let c0 = lab[d][ti as usize];
                        for k in 0..4 {
                            let cn = lab[d][(ti + dirs[k]) as usize];
                            ldiff[d][k] = (c0[0] - cn[0]).abs();
                            let da = c0[1] - cn[1];
                            let db = c0[2] - cn[2];
                            abdiff[d][k] = da * da + db * db;
                        }
                    }
                    let leps = ldiff[0][0]
                        .max(ldiff[0][1])
                        .min(ldiff[1][2].max(ldiff[1][3]));
                    let abeps = abdiff[0][0]
                        .max(abdiff[0][1])
                        .min(abdiff[1][2].max(abdiff[1][3]));
                    for d in 0..2 {
                        let mut count = 0u16;
                        for k in 0..4 {
                            if ldiff[d][k] <= leps && abdiff[d][k] <= abeps {
                                count += 1;
                            }
                        }
                        homo[d][ti as usize] = count;
                    }
                }
            }

            // Combine
            let row_end_c = (top + TS - 3).min(h - 5);
            let col_end_c = (left + TS - 3).min(w - 5);
            for row in top + 3..row_end_c {
                let tr = row - top;
                for col in left + 3..col_end_c {
                    let tc = col - left;
                    let mut hm0 = 0u16;
                    let mut hm1 = 0u16;
                    for i in tr - 1..=tr + 1 {
                        for j in tc - 1..=tc + 1 {
                            hm0 += homo[0][i * TS + j];
                            hm1 += homo[1][i * TS + j];
                        }
                    }
                    let ti = tr * TS + tc;
                    let dst = row * w + col;
                    if hm0 != hm1 {
                        let ldir = usize::from(hm1 > hm0);
                        red[dst] = rgb[ldir][ti][0];
                        green[dst] = rgb[ldir][ti][1];
                        blue[dst] = rgb[ldir][ti][2];
                    } else {
                        red[dst] = 0.5_f32 * (rgb[0][ti][0] + rgb[1][ti][0]);
                        green[dst] = 0.5_f32 * (rgb[0][ti][1] + rgb[1][ti][1]);
                        blue[dst] = 0.5_f32 * (rgb[0][ti][2] + rgb[1][ti][2]);
                    }
                }
            }

            left += TS - 6;
        }
        top += TS - 6;
    }
}
