// SPDX-License-Identifier: GPL-3.0-or-later

//! Siril 0.99.11's raw WCS import, crop, and default PC-formalism export.
//! The original crop rebuilds a TAN transform, even for other input projections.

use super::{number, FitsImage};

pub(super) struct CropWcs {
    selected: bool,
    equinox: f64,
    crpix: [f64; 2],
    crval: [f64; 2],
    cdelt: [f64; 2],
    pc: [f64; 4],
    center: [f64; 2],
}

impl CropWcs {
    pub(super) fn read(image: &FitsImage) -> Self {
        // read_fits_header starts with zeroed wcsdata, not WCSLIB's identity
        // defaults. In particular, CROTA and CUNIT do not enter this structure.
        let get = |key| number(&image.header, key).ok().flatten().unwrap_or(0.0);
        let crpix = [get("CRPIX1"), get("CRPIX2")];
        let mut cdelt = [get("CDELT1"), get("CDELT2")];
        let mut pc = [get("PC1_1"), get("PC1_2"), get("PC2_1"), get("PC2_2")];
        if !image.header.contains_key("PC1_1") {
            pc = [0.0; 4];
            let cd = [get("CD1_1"), get("CD1_2"), get("CD2_1"), get("CD2_2")];
            let det = determinant(cd);
            if image.header.contains_key("CD2_2") && det != 0.0 {
                // extract_cdelt_from_cd uses column lengths, then wcs_cd_to_pc
                // divides rows. Do not substitute a conventional decomposition.
                cdelt = [
                    (cd[0] * cd[0] + cd[2] * cd[2]).sqrt()
                        * if det >= 0.0 { 1.0 } else { -1.0 },
                    (cd[1] * cd[1] + cd[3] * cd[3]).sqrt(),
                ];
                pc = [cd[0] / cdelt[0], cd[1] / cdelt[0], cd[2] / cdelt[1], cd[3] / cdelt[1]];
            }
        }
        Self {
            selected: crpix != [0.0, 0.0] && celestial_subimage(image),
            equinox: get("EQUINOX"),
            crpix,
            crval: [get("CRVAL1"), get("CRVAL2")],
            cdelt,
            pc,
            center: [get("RA"), get("DEC")],
        }
    }

    pub(super) fn write_cropped(mut self, image: &mut FitsImage, shift: [f64; 2]) {
        if self.selected {
            self.crpix[0] -= shift[0];
            self.crpix[1] -= shift[1];
            self.center = self.sky_center(image.width, image.height).unwrap_or([-1.0; 2]);
        }

        // savefits creates a new header; only save_wcs_keywords' fields survive.
        // Keep unrelated metadata, but do not leak SIP, alternate WCS, poles,
        // projection parameters, or an obsolete CD matrix into the new TAN WCS.
        image.remove_wcs();
        let discarded = |key: &str| {
            matches!(key, "RA" | "DEC" | "PLTSOLVD" | "WCSNAME")
                || ["A_", "B_", "AP_", "BP_", "CNAME", "CRDER", "CSYER", "CPDIS", "CQDIS", "DP", "DQ", "D2IM", "DET2IM", "WCSNAME"]
                    .iter().any(|prefix| key.starts_with(prefix))
        };
        let solved = image.keyword("PLTSOLVD") == Some("T");
        image.header.retain(|key, _| !discarded(key));
        image.cards.retain(|card| !discarded(std::str::from_utf8(&card[..8]).unwrap_or_default().trim_end()));

        if self.equinox > 0.0 {
            for (key, value) in [("CTYPE1", "RA---TAN"), ("CTYPE2", "DEC--TAN"), ("CUNIT1", "deg"), ("CUNIT2", "deg")] {
                image.set_card(key, value, &format!("'{value}'"));
            }
            set_number(image, "EQUINOX", self.equinox);
        }
        // update_coords() operates on global gfit's GUI controls; it does not
        // update this sequence frame's OBJCTRA/OBJCTDEC strings.
        if image.keyword("OBJCTRA").is_some_and(|value| !value.is_empty()) {
            if image.keyword("OBJCTDEC").is_none() {
                image.set_card("OBJCTDEC", "", "''");
            }
        } else {
            image.header.remove("OBJCTRA");
            image.header.remove("OBJCTDEC");
            image.cards.retain(|card| !matches!(&card[..8], b"OBJCTRA " | b"OBJCTDEC"));
        }
        if self.center[0] > 0.0 {
            set_number(image, "RA", self.center[0]);
            set_number(image, "DEC", self.center[1]);
        }
        if self.crpix[0] != 0.0 {
            set_number(image, "CRPIX1", self.crpix[0]);
            set_number(image, "CRPIX2", self.crpix[1]);
        }
        if self.crval[0] != 0.0 {
            set_number(image, "CRVAL1", self.crval[0]);
            set_number(image, "CRVAL2", self.crval[1]);
        }
        if determinant(self.pc) != 0.0 {
            for (key, value) in [
                ("CDELT1", self.cdelt[0]), ("CDELT2", self.cdelt[1]),
                ("PC1_1", self.pc[0]), ("PC1_2", self.pc[1]),
                ("PC2_1", self.pc[2]), ("PC2_2", self.pc[3]),
            ] {
                set_number(image, key, value);
            }
        }
        if solved {
            image.set_card("PLTSOLVD", "T", "T");
        }
    }

    fn sky_center(&self, width: u32, height: u32) -> Option<[f64; 2]> {
        // load_WCS_from_memory fails for singular transforms, including the
        // zero-initialized matrix imported from a legacy CROTA-only header.
        if determinant(self.pc) == 0.0 || self.cdelt.contains(&0.0)
            || self.crval[1].abs() > 90.0 + 1.0e-10
            || !self.pc.iter().chain(self.cdelt.iter()).all(|value| value.is_finite())
        {
            return None;
        }
        let dx = (f64::from(width) + 1.0) / 2.0 - self.crpix[0];
        let dy = (f64::from(height) + 1.0) / 2.0 - self.crpix[1];
        let x = (self.pc[0] * dx + self.pc[1] * dy) * self.cdelt[0];
        let y = (self.pc[2] * dx + self.pc[3] * dy) * self.cdelt[1];
        Some(tan_to_sky(x, y, self.crval))
    }
}

fn determinant(m: [f64; 4]) -> f64 {
    m[0] * m[3] - m[2] * m[1]
}

// Sequence cropping preserves the imported visualization levels; unlike
// process_crop it never calls adjust_cutoff_from_updated_gfit. The FITS writer
// regenerates their canonical names rather than copying the input aliases.
pub(super) fn crop_cutoffs(image: &mut FitsImage) {
    let get = |key| number(&image.header, key).ok().flatten();
    let word = |keys: &[&'static str]| keys.iter().find_map(|&key| {
        get(key).filter(|v| (0.0..=65535.0).contains(v)).map(|v| v as u16)
    }).unwrap_or(0);
    let mut hi = word(&["MIPS-HI", "CWHITE", "DATAMAX"]);
    let mut lo = word(&["MIPS-LO", "CBLACK", "DATAMIN"]);
    if image.unscaled_float() {
        let normalized_word = |value: f64| ((value as f32 * 65535.0) + 0.5).clamp(0.0, 65535.0) as u16;
        if let Some(value) = get("MIPS-FHI") {
            hi = normalized_word(value);
            if let Some(value) = get("MIPS-FLO") {
                lo = normalized_word(value);
            }
        }
    }
    let stale = ["MIPS-HI", "MIPS-LO", "MIPS-FHI", "MIPS-FLO", "CWHITE", "CBLACK", "DATAMAX", "DATAMIN"];
    image.header.retain(|key, _| !stale.contains(&key.as_str()));
    image.cards.retain(|card| !stale.contains(&std::str::from_utf8(&card[..8]).unwrap_or_default().trim_end()));
    if hi != 0 {
        if image.unscaled_float() {
            for (key, value) in [("MIPS-FHI", hi), ("MIPS-FLO", lo)] {
                let value = f64::from(f32::from(value) * (1.0_f32 / 65535.0));
                // CFITSIO writes TFLOAT with seven significant digits.
                let encoded = format!("{value:.6E}");
                image.set_card(key, &encoded, &encoded);
            }
        } else {
            for (key, value) in [("MIPS-HI", hi), ("MIPS-LO", lo)] {
                let encoded = value.to_string();
                image.set_card(key, &encoded, &encoded);
            }
        }
    }
}

fn set_number(image: &mut FitsImage, key: &str, value: f64) {
    let encoded = format!("{value:.14E}");
    image.set_card(key, &encoded, &encoded);
}

// wcspih/wcs_types selects the primary celestial axes before crop replaces
// their projection with TAN. This selection does not require a valid matrix:
// wcssub deliberately copies even a WCS whose initial wcsset failed.
fn celestial_subimage(image: &FitsImage) -> bool {
    let mut longitude = None;
    let mut latitude = None;
    let mut projected = None;
    for (key, value) in &image.header {
        let Some(axis) = key.strip_prefix("CTYPE").and_then(|s| s.parse::<usize>().ok()) else { continue };
        if axis == 0 { continue; }
        let mut ctype = value.as_bytes();
        if ctype.len() == 12 && ctype[8] == b'-' {
            ctype = &ctype[..8];
            while ctype.last() == Some(&b'-') { ctype = &ctype[..ctype.len() - 1]; }
        }
        let nonlinear = ctype.len() == 8 && ctype[4] == b'-';
        let (kind, family) = if nonlinear {
            let code = &ctype[5..];
            if ![b"AZP", b"SZP", b"TAN", b"STG", b"SIN", b"ARC", b"ZPN", b"ZEA", b"AIR", b"CYP", b"CEA", b"CAR", b"MER", b"COP", b"COE", b"COD", b"COO", b"SFL", b"PAR", b"MOL", b"AIT", b"BON", b"PCO", b"TSC", b"CSC", b"QSC", b"HPX", b"XPH", b"NCP", b"GLS", b"TPU", b"TPV", b"TNX", b"ZPX"].iter().any(|known| code == *known) {
                return false;
            }
            if projected.is_some_and(|old| old != code) { return false; }
            projected = Some(code);
            axis_kind(&ctype[..4])
        } else {
            let base = if ctype.len() == 8 && matches!(&ctype[4..], b"-LOG" | b"-TAB") {
                let mut base = &ctype[..4];
                while base.last() == Some(&b'-') { base = &base[..base.len() - 1]; }
                base
            } else { ctype };
            axis_kind(base)
        };
        match kind {
            1 if longitude.is_none() => longitude = Some((axis, family, nonlinear)),
            2 if latitude.is_none() => latitude = Some((axis, family, nonlinear)),
            _ => {},
        }
    }
    let (Some((lng, lf, lp)), Some((lat, bf, bp))) = (longitude, latitude) else { return false };
    if lp != bp || (lp && lf != bf) { return false; }
    // wcssub rejects coupling between celestial and excluded (e.g. RGB) axes.
    let matrix = if image.header.keys().any(|key| key.starts_with("CD") && key.contains('_')) { "CD" } else { "PC" };
    for (key, value) in &image.header {
        let Some((row, col)) = key.strip_prefix(matrix).and_then(|suffix| suffix.split_once('_')) else { continue };
        let (Ok(row), Ok(col)) = (row.parse::<usize>(), col.parse::<usize>()) else { continue };
        if row != col && ((row == lng || row == lat) != (col == lng || col == lat))
            && value.replace(['D', 'd'], "E").parse::<f64>().is_ok_and(|v| v != 0.0)
        {
            return false;
        }
    }
    true
}

fn axis_kind(axis: &[u8]) -> (u8, &[u8]) {
    if matches!(axis, b"RA" | b"RA--") { (1, b"equatorial") }
    else if matches!(axis, b"DEC" | b"DEC-") { (2, b"equatorial") }
    else if axis.len() == 4 && (&axis[1..] == b"LON" || &axis[2..] == b"LN") {
        (1, if &axis[1..] == b"LON" { &axis[..1] } else { &axis[..2] })
    } else if axis.len() == 4 && (&axis[1..] == b"LAT" || &axis[2..] == b"LT") {
        (2, if &axis[1..] == b"LAT" { &axis[..1] } else { &axis[..2] })
    } else { (0, b"") }
}

// TAN's inverse projection followed by WCSLIB's spherical Euler rotation.
// Preserve its pole special cases and sign-dependent longitude normalization,
// rather than unconditionally reducing RA to [0, 360).
fn tan_to_sky(x: f64, y: f64, reference: [f64; 2]) -> [f64; 2] {
    let r = (x * x + y * y).sqrt();
    let phi = if r == 0.0 { 0.0 } else { atan2d(x, -y) };
    let theta = atan2d(180.0 / std::f64::consts::PI, r);
    let euler1 = 90.0 - reference[1];
    let euler2 = if reference[1] < 90.0 { 180.0 } else { 0.0 };
    let (e4, e3) = sincosd(euler1);
    let (mut longitude, latitude) = if e4 == 0.0 {
        if euler1 == 0.0 {
            (phi + (reference[0] + 180.0 - euler2) % 360.0, theta)
        } else {
            ((reference[0] + euler2) % 360.0 - phi, -theta)
        }
    } else {
        let dphi = phi - euler2;
        let (sinthe, costhe) = sincosd(theta);
        let (sinphi, cosphi) = sincosd(dphi);
        let mut xx = sinthe * e4 - costhe * e3 * cosphi;
        if xx.abs() < 1.0e-5 {
            xx = -sincosd(theta + euler1).1 + costhe * e3 * (1.0 - cosphi);
        }
        let yy = -costhe * sinphi;
        let dlng = if xx != 0.0 || yy != 0.0 { atan2d(yy, xx) }
            else if euler1 < 90.0 { dphi + 180.0 } else { -dphi };
        let latitude = if dphi % 180.0 == 0.0 {
            let mut lat = theta + cosphi * euler1;
            if lat > 90.0 { lat = 180.0 - lat; }
            if lat < -90.0 { lat = -180.0 - lat; }
            lat
        } else {
            let z = sinthe * e3 + costhe * e4 * cosphi;
            if z.abs() > 0.99 {
                (xx * xx + yy * yy).sqrt().clamp(-1.0, 1.0).acos().to_degrees().copysign(z)
            } else { z.asin().to_degrees() }
        };
        (reference[0] + dlng, latitude)
    };
    if reference[0] >= 0.0 {
        if longitude < 0.0 { longitude += 360.0; }
    } else if longitude > 0.0 { longitude -= 360.0; }
    if longitude > 360.0 { longitude -= 360.0; }
    else if longitude < -360.0 { longitude += 360.0; }
    [longitude, latitude]
}

fn sincosd(angle: f64) -> (f64, f64) {
    if angle % 90.0 == 0.0 {
        match ((angle / 90.0 + 0.5).floor().abs() % 4.0) as u8 {
            0 => (0.0, 1.0),
            1 => (if angle > 0.0 { 1.0 } else { -1.0 }, 0.0),
            2 => (0.0, -1.0),
            _ => (if angle > 0.0 { -1.0 } else { 1.0 }, 0.0),
        }
    } else { angle.to_radians().sin_cos() }
}

fn atan2d(y: f64, x: f64) -> f64 {
    if y == 0.0 && x >= 0.0 { 0.0 }
    else if y == 0.0 && x < 0.0 { 180.0 }
    else if x == 0.0 && y > 0.0 { 90.0 }
    else if x == 0.0 && y < 0.0 { -90.0 }
    else { y.atan2(x).to_degrees() }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn image() -> FitsImage {
        let mut image = FitsImage::from_unsigned(4, 4, 3, false, (0..48).map(f64::from).collect(), &[]);
        for (key, value) in [("EQUINOX", "2000"), ("CRPIX1", "2"), ("CRPIX2", "2"), ("CRVAL1", "120"), ("CRVAL2", "0"), ("CDELT1", "-0.1"), ("CDELT2", "0.1"), ("PC1_1", "1"), ("PC1_2", "0"), ("PC2_1", "0"), ("PC2_2", "1")] {
            image.set_card(key, value, value);
        }
        for (key, value) in [("CTYPE1", "RA---TAN"), ("CTYPE2", "DEC--TAN"), ("OBJECT", "kept"), ("OBJCTRA", "08 00 00"), ("OBJCTDEC", "+00 00 00")] {
            image.set_card(key, value, &format!("'{value}'"));
        }
        image
    }

    fn value(image: &FitsImage, key: &str) -> f64 {
        image.keyword(key).unwrap().parse().unwrap()
    }

    fn close(actual: f64, expected: f64) {
        assert!((actual - expected).abs() < 2.0e-11, "{actual} != {expected}");
    }

    fn remove(image: &mut FitsImage, keys: &[&str]) {
        image.header.retain(|key, _| !keys.contains(&key.as_str()));
        image.cards.retain(|card| !keys.contains(&std::str::from_utf8(&card[..8]).unwrap().trim_end()));
    }

    #[test]
    fn crop_rgb_pixels_reference_pixel_and_equatorial_sky_center() {
        let mut image = image();
        image.crop_top_left(1, 1, 2, 2).unwrap();
        assert_eq!(image.samples(), &[5.0, 6.0, 9.0, 10.0, 21.0, 22.0, 25.0, 26.0, 37.0, 38.0, 41.0, 42.0]);
        assert_eq!((image.width(), image.height()), (2, 2));
        assert_eq!((value(&image, "CRPIX1"), value(&image, "CRPIX2")), (1.0, 2.0));
        let offset = 0.05_f64.to_radians();
        close(value(&image, "RA"), 120.0 - offset.atan().to_degrees());
        close(value(&image, "DEC"), (-offset / (1.0 + offset * offset).sqrt()).atan().to_degrees());
        assert_eq!(image.keyword("OBJCTRA"), Some("08 00 00"));
        assert_eq!(image.keyword("OBJCTDEC"), Some("+00 00 00"));
        assert_eq!(image.keyword("OBJECT"), Some("kept"));
    }

    #[test]
    fn full_frame_crop_still_applies_native_minus_one_shift() {
        let mut image = image();
        image.set_card("CRPIX1", "2.5", "2.5");
        image.set_card("CRPIX2", "2.5", "2.5");
        image.crop_top_left(0, 0, 4, 4).unwrap();
        assert_eq!(image.samples(), &(0..48).map(f64::from).collect::<Vec<_>>());
        assert_eq!(value(&image, "CRPIX2"), 3.5);
        close(value(&image, "RA"), 120.0);
        close(value(&image, "DEC"), -0.1_f64.to_radians().atan().to_degrees());
    }

    #[test]
    fn cd_import_uses_native_column_scales_and_row_division() {
        let mut image = image();
        remove(&mut image, &["PC1_1", "PC1_2", "PC2_1", "PC2_2"]);
        for (key, value) in [("CD1_1", "-0.03"), ("CD1_2", "0.04"), ("CD2_1", "0.02"), ("CD2_2", "0.05")] { image.set_card(key, value, value); }
        image.set_card("CTYPE1", "RA---SIN", "'RA---SIN'");
        image.set_card("CTYPE2", "DEC--SIN", "'DEC--SIN'");
        image.crop_top_left(1, 1, 2, 2).unwrap();
        close(value(&image, "CDELT1"), -(0.03_f64.powi(2) + 0.02_f64.powi(2)).sqrt());
        close(value(&image, "CDELT2"), (0.04_f64.powi(2) + 0.05_f64.powi(2)).sqrt());
        close(value(&image, "PC1_2") * value(&image, "CDELT1"), 0.04);
        close(value(&image, "PC2_1") * value(&image, "CDELT2"), 0.02);
        assert_eq!(image.keyword("CTYPE1"), Some("RA---TAN"));
        assert_eq!(image.keyword("CD1_1"), None);
        // Tangent-plane offset is (-0.035, -0.015) degrees.
        let x = -0.035_f64.to_radians();
        let y = -0.015_f64.to_radians();
        close(value(&image, "RA"), 120.0 + x.atan().to_degrees());
        close(value(&image, "DEC"), (y / (1.0 + x * x).sqrt()).atan().to_degrees());
        assert_eq!(image.samples()[0], 5.0);
    }

    #[test]
    fn pc_precedes_cd_and_sip_and_alternate_wcs_are_not_saved() {
        let mut image = image();
        for (key, value) in [("CD1_1", "1"), ("CD2_2", "1"), ("A_ORDER", "2"), ("A_2_0", "0.01"), ("A_DMAX", "1"), ("CRPIX1A", "50"), ("WCSAXES", "2")] { image.set_card(key, value, value); }
        image.set_card("CTYPE1", "RA---TAN-SIP", "'RA---TAN-SIP'");
        image.set_card("CTYPE2", "DEC--TAN-SIP", "'DEC--TAN-SIP'");
        image.crop_top_left(1, 1, 2, 2).unwrap();
        close(value(&image, "CDELT1"), -0.1);
        for key in ["CD1_1", "CD2_2", "A_ORDER", "A_2_0", "A_DMAX", "CRPIX1A", "WCSAXES"] { assert_eq!(image.keyword(key), None, "{key}"); }
        assert_eq!(image.keyword("CTYPE1"), Some("RA---TAN"));
        assert_eq!(image.samples()[0], 5.0);
    }

    #[test]
    fn singular_and_legacy_wcs_shift_but_cannot_save_sky_center() {
        for legacy in [false, true] {
            let mut image = image();
            if legacy {
                remove(&mut image, &["PC1_1", "PC1_2", "PC2_1", "PC2_2"]);
                image.set_card("CROTA2", "31", "31");
            } else {
                image.set_card("PC2_2", "0", "0");
            }
            image.set_card("RA", "42", "42");
            image.crop_top_left(1, 1, 2, 2).unwrap();
            assert_eq!(value(&image, "CRPIX1"), 1.0);
            for key in ["RA", "DEC", "PC1_1", "CDELT1", "CROTA2"] { assert_eq!(image.keyword(key), None, "{key}"); }
            assert_eq!(image.samples()[0], 5.0);
        }
    }

    #[test]
    fn missing_invalid_and_zero_reference_wcs_follow_native_save_conditions() {
        let mut absent = image();
        remove(&mut absent, &["CRPIX1", "CRPIX2", "EQUINOX"]);
        absent.set_card("RA", "42", "42");
        absent.crop_top_left(1, 1, 2, 2).unwrap();
        assert_eq!(absent.keyword("CRPIX1"), None);
        assert_eq!(absent.keyword("CTYPE1"), None);
        assert_eq!(value(&absent, "RA"), 42.0);
        let mut invalid = image();
        invalid.set_card("CTYPE2", "DEC--BAD", "'DEC--BAD'");
        invalid.crop_top_left(1, 1, 2, 2).unwrap();
        assert_eq!(value(&invalid, "CRPIX1"), 2.0);
        assert_eq!(invalid.keyword("RA"), None);
        let mut zero = image();
        zero.set_card("CRPIX1", "1", "1");
        zero.set_card("CRVAL1", "0", "0");
        zero.crop_top_left(1, 1, 2, 2).unwrap();
        for key in ["CRPIX1", "CRPIX2", "CRVAL1", "CRVAL2"] { assert_eq!(zero.keyword(key), None, "{key}"); }
        assert!(value(&zero, "RA") > 359.0);
        assert_eq!(zero.samples()[0], 5.0);
    }

    #[test]
    fn float_hdr_nan_and_bit_precision_survive_in_place_crop_and_write() {
        let source = image();
        let values = [f32::NAN, -3.25, f32::INFINITY, f32::from_bits(0x3f800001), -0.0, 65536.5, f32::NEG_INFINITY, 2.0];
        let mut image = source.processed_layout((4, 2, 1), -32, values.into_iter().map(f64::from).collect(), None);
        image.set_card("PROGRAM", "Other", "'Other'");
        let allocation = image.samples.as_ptr();
        image.crop_top_left(0, 0, 4, 1).unwrap();
        assert_eq!(image.samples.as_ptr(), allocation);
        let mut encoded = Vec::new();
        image.write(&mut encoded).unwrap();
        let decoded = FitsImage::read(&encoded[..]).unwrap();
        for (actual, expected) in decoded.samples().iter().zip(&values[4..]) {
            assert_eq!((*actual as f32).to_bits(), expected.to_bits());
        }
        let mut nan = source.processed_layout((4, 2, 1), -32, values.into_iter().map(f64::from).collect(), None);
        nan.crop_top_left(0, 1, 4, 1).unwrap();
        assert!(nan.samples()[0].is_nan());
        assert_eq!((nan.samples()[3] as f32).to_bits(), values[3].to_bits());
        assert!(source.clone().flip_axes(true, false).is_err());
        let mut encoded = Vec::new();
        nan.write(&mut encoded).unwrap();
        let decoded = FitsImage::read(&encoded[..]).unwrap();
        assert!(decoded.samples()[0].is_nan());
        assert_eq!((decoded.samples()[3] as f32).to_bits(), values[3].to_bits());
    }

    #[test]
    fn sequence_crop_preserves_and_canonicalizes_visualization_levels() {
        let mut image = image();
        image.set_card("CWHITE", "40000", "40000");
        image.set_card("CBLACK", "25", "25");
        image.set_card("DATAMAX", "65535", "65535");
        image.crop_top_left(1, 1, 2, 2).unwrap();
        assert_eq!(image.keyword("MIPS-HI"), Some("40000"));
        assert_eq!(image.keyword("MIPS-LO"), Some("25"));
        for key in ["CWHITE", "CBLACK", "DATAMAX"] { assert_eq!(image.keyword(key), None); }
        assert_eq!(image.samples()[0], 5.0);
        assert_eq!(image.keyword("PROGRAM"), Some("Siril Max"));
    }

    #[test]
    fn float_cutoffs_keep_native_word_quantization_and_tfloat_precision() {
        let source = image();
        let mut image = source.processed_layout((4, 4, 3), -32, source.samples().to_vec(), None);
        image.set_card("MIPS-FHI", "0.5", "0.5");
        image.set_card("MIPS-FLO", "0.25", "0.25");
        image.crop_top_left(1, 1, 2, 2).unwrap();
        assert_eq!(value(&image, "MIPS-FHI"), 0.5000076);
        assert_eq!(value(&image, "MIPS-FLO"), 0.2500038);
        assert_eq!(image.keyword("MIPS-HI"), None);
        assert_eq!(image.samples()[0], 5.0);
    }

    #[test]
    fn cli_single_crop_resets_display_cutoffs_without_changing_pixels_or_wcs() {
        for floating in [false, true] {
            let source = image();
            let mut image = if floating {
                source.processed_layout((4, 4, 3), -32, source.samples().to_vec(), None)
            } else { source };
            image.set_card("MIPS-HI", "40000", "40000");
            image.set_card("MIPS-LO", "25", "25");
            image.crop_top_left(1, 1, 2, 2).unwrap();
            assert!(image.keyword(if floating { "MIPS-FHI" } else { "MIPS-HI" }).is_some());
            image.clear_display_cutoffs();
            for key in ["MIPS-HI", "MIPS-LO", "MIPS-FHI", "MIPS-FLO", "CWHITE", "CBLACK", "DATAMAX", "DATAMIN"] {
                assert_eq!(image.keyword(key), None, "{key}");
            }
            let mut bytes = Vec::new();
            image.write(&mut bytes).unwrap();
            let saved = FitsImage::read(&bytes[..]).unwrap();
            assert_eq!(saved.samples(), &[5.0, 6.0, 9.0, 10.0, 21.0, 22.0, 25.0, 26.0, 37.0, 38.0, 41.0, 42.0]);
            assert_eq!(value(&saved, "CRPIX1"), 1.0);
            assert_eq!(value(&saved, "CRPIX2"), 2.0);
            assert_eq!(saved.keyword("OBJECT"), Some("kept"));
            for key in ["MIPS-HI", "MIPS-LO", "MIPS-FHI", "MIPS-FLO"] {
                assert_eq!(saved.keyword(key), None, "{key}");
            }
        }
    }

    #[test]
    fn singular_cd_still_shifts_and_missing_equinox_does_not_disable_wcs() {
        let mut singular = image();
        remove(&mut singular, &["PC1_1", "PC1_2", "PC2_1", "PC2_2"]);
        for (key, value) in [("CD1_1", "-0.0003"), ("CD1_2", "0.0006"), ("CD2_1", "-0.0001"), ("CD2_2", "0.0002")] { singular.set_card(key, value, value); }
        singular.crop_top_left(1, 1, 2, 2).unwrap();
        assert_eq!(value(&singular, "CRPIX1"), 1.0);
        assert_eq!(singular.keyword("RA"), None);
        assert_eq!(singular.keyword("CD1_1"), None);
        assert_eq!(singular.samples()[0], 5.0);
        let mut absent = image();
        remove(&mut absent, &["EQUINOX"]);
        absent.crop_top_left(1, 1, 2, 2).unwrap();
        assert_eq!(value(&absent, "CRPIX1"), 1.0);
        assert!(value(&absent, "RA") > 119.0);
        for key in ["EQUINOX", "CTYPE1", "CTYPE2", "CUNIT1", "CUNIT2"] { assert_eq!(absent.keyword(key), None); }
        assert_eq!(absent.samples()[0], 5.0);
    }

    #[test]
    fn tan_poles_and_negative_reference_longitude_keep_native_normalization() {
        assert_eq!(tan_to_sky(0.0, 0.0, [12.0, 90.0]), [192.0, 90.0]);
        assert_eq!(tan_to_sky(0.0, 0.0, [-12.0, -90.0]), [-192.0, -90.0]);
        let sky = tan_to_sky(0.1, 0.0, [-0.05, 0.0]);
        assert!(sky[0] < -359.0 && sky[0] > -360.0);
    }
}
