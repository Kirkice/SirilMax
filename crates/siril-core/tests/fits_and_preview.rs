// SPDX-License-Identifier: GPL-3.0-or-later

use siril_core::{
    fits::FitsImage,
    preview::{self, View},
};
use std::io::ErrorKind;

const BLOCK: usize = 2880;

fn make_fits(cards: &[(&str, &str)], data: &[u8]) -> Vec<u8> {
    let mut file = Vec::new();
    for (key, value) in std::iter::once(("SIMPLE", "T")).chain(cards.iter().copied()) {
        file.extend(format!("{:<80}", format!("{key:<8}= {value:>20}")).bytes());
    }
    file.extend(format!("{:<80}", "END").bytes());
    file.resize(file.len().next_multiple_of(BLOCK), b' ');
    file.extend_from_slice(data);
    file.resize(file.len().next_multiple_of(BLOCK), 0);
    file
}

#[test]
fn reads_unsigned_16_bit_samples_and_quoted_headers() {
    let data: Vec<_> = [i16::MIN, -1, 0, i16::MAX]
        .into_iter()
        .flat_map(i16::to_be_bytes)
        .collect();
    let bytes = make_fits(
        &[
            ("BITPIX", "16"),
            ("NAXIS", "2"),
            ("NAXIS1", "2"),
            ("NAXIS2", "2"),
            ("BSCALE", "1D0"),
            ("BZERO", "32768"),
            ("OBJECT", "'A/B O''Brien' / comment"),
        ],
        &data,
    );
    let image = FitsImage::read(&bytes[..]).unwrap();
    assert_eq!(
        (
            image.width(),
            image.height(),
            image.channels(),
            image.bitpix()
        ),
        (2, 2, 1, 16)
    );
    assert_eq!(image.keyword("OBJECT"), Some("A/B O'Brien"));
    assert_eq!(image.plane(0).unwrap(), &[0.0, 32767.0, 32768.0, 65535.0]);
    assert!(image.plane(1).is_none());
    assert_eq!(image.min_max(), (0.0, 65535.0));
}

#[test]
fn preview_reverses_fits_rows_and_does_not_modify_image() {
    let bytes = make_fits(
        &[
            ("BITPIX", "8"),
            ("NAXIS", "2"),
            ("NAXIS1", "2"),
            ("NAXIS2", "2"),
        ],
        &[0, 23, 200, 255],
    );
    let image = FitsImage::read(&bytes[..]).unwrap();
    let preview = preview::linear(&image, View::Red, true).unwrap();
    assert_eq!((preview.width, preview.height), (2, 2));
    assert_eq!(
        preview.bgra,
        [
            200, 200, 200, 255, 255, 255, 255, 255, 0, 0, 0, 255, 23, 23, 23, 255
        ]
    );
    assert_eq!(image.plane(0).unwrap(), &[0.0, 23.0, 200.0, 255.0]);
    assert!(preview::linear(&image, View::Rgb, true).is_err());
}

#[test]
fn composes_rgb_planes_in_bgra_with_header_cutoffs() {
    let bytes = make_fits(
        &[
            ("BITPIX", "8"),
            ("NAXIS", "3"),
            ("NAXIS1", "1"),
            ("NAXIS2", "1"),
            ("NAXIS3", "3"),
            ("MIPS-LO", "0"),
            ("MIPS-HI", "200"),
        ],
        &[100, 200, 50],
    );
    let image = FitsImage::read(&bytes[..]).unwrap();
    assert_eq!(image.display_cutoffs(), (0.0, 200.0));
    assert_eq!(
        preview::linear(&image, View::Rgb, true).unwrap().bgra,
        [64, 255, 128, 255]
    );
    assert_eq!(
        preview::linear(&image, View::Rgb, false).unwrap().bgra,
        [0, 255, 85, 255]
    );
    assert_eq!(
        preview::linear(&image, View::Green, true).unwrap().bgra,
        [255; 4]
    );
}

#[test]
fn preserves_float_samples_and_ignores_nan_for_cutoffs() {
    let data: Vec<_> = [-0.5_f32, f32::NAN, 1.5]
        .into_iter()
        .flat_map(f32::to_be_bytes)
        .collect();
    let bytes = make_fits(
        &[
            ("BITPIX", "-32"),
            ("NAXIS", "2"),
            ("NAXIS1", "3"),
            ("NAXIS2", "1"),
        ],
        &data,
    );
    let image = FitsImage::read(&bytes[..]).unwrap();
    assert_eq!(image.min_max(), (-0.5, 1.5));
    assert!(image.plane(0).unwrap()[1].is_nan());
    assert_eq!(
        &preview::linear(&image, View::Red, true).unwrap().bgra[4..8],
        &[0, 0, 0, 255]
    );
}

#[test]
fn rejects_truncation_and_oversized_images() {
    let bytes = make_fits(
        &[
            ("BITPIX", "16"),
            ("NAXIS", "2"),
            ("NAXIS1", "2"),
            ("NAXIS2", "1"),
        ],
        &[],
    );
    assert_eq!(
        FitsImage::read(&bytes[..]).unwrap_err().kind(),
        ErrorKind::UnexpectedEof
    );
    let oversized = make_fits(
        &[
            ("BITPIX", "16"),
            ("NAXIS", "2"),
            ("NAXIS1", "4294967295"),
            ("NAXIS2", "4294967295"),
        ],
        &[],
    );
    assert_eq!(
        FitsImage::read(&oversized[..]).unwrap_err().kind(),
        ErrorKind::InvalidData
    );
}

#[test]
fn skips_all_header_blocks_and_masks_integer_blank_before_scaling() {
    let mut cards = vec![
        ("BITPIX", "16"),
        ("NAXIS", "2"),
        ("NAXIS1", "2"),
        ("NAXIS2", "1"),
        ("BLANK", "-32768"),
        ("BSCALE", "2"),
        ("BZERO", "100"),
    ];
    cards.extend(std::iter::repeat_n(("COMMENT", "extra"), 40));
    let bytes = make_fits(&cards, &[128, 0, 0, 4]);
    let image = FitsImage::read(&bytes[..]).unwrap();
    assert!(image.plane(0).unwrap()[0].is_nan());
    assert_eq!(image.plane(0).unwrap()[1], 108.0);
}

#[test]
fn writes_primary_hdu_with_even_blocks_and_valid_metadata() {
    let data: Vec<_> = [-32768_i16, -1, 0, i16::MAX]
        .into_iter()
        .flat_map(i16::to_be_bytes)
        .collect();
    let bytes = make_fits(
        &[
            ("BITPIX", "16"),
            ("NAXIS", "3"),
            ("NAXIS1", "2"),
            ("NAXIS2", "2"),
            ("NAXIS3", "1"),
            ("BSCALE", "1"),
            ("BZERO", "32768"),
            ("BLANK", "-32768"),
            ("CHECKSUM", "'stale'"),
            ("DATASUM", "'stale'"),
            ("OBJECT", "'NGC 7000'"),
        ],
        &data,
    );
    let source = FitsImage::read(&bytes[..]).unwrap();
    let mut encoded = Vec::new();
    source.write(&mut encoded).unwrap();
    assert_eq!(encoded.len(), 2 * BLOCK);
    assert_eq!(&encoded[BLOCK..BLOCK + data.len()], data);
    let output = FitsImage::read(&encoded[..]).unwrap();
    assert_eq!(output.keyword("OBJECT"), Some("NGC 7000"));
    assert_eq!(output.keyword("CHECKSUM"), None);
    assert_eq!(output.keyword("DATASUM"), None);
    assert!(output.plane(0).unwrap()[0].is_nan());
    assert_eq!(&output.plane(0).unwrap()[1..], &[32767.0, 32768.0, 65535.0]);
}

#[test]
fn saving_requires_explicit_overwrite() {
    let bytes = make_fits(
        &[
            ("BITPIX", "8"),
            ("NAXIS", "2"),
            ("NAXIS1", "2"),
            ("NAXIS2", "1"),
        ],
        &[0, 255],
    );
    let image = FitsImage::read(&bytes[..]).unwrap();
    let directory = tempfile::tempdir().unwrap();
    let output = directory.path().join("test.fit");
    std::fs::write(&output, b"original").unwrap();
    assert_eq!(
        image.save(&output, false).unwrap_err().kind(),
        ErrorKind::AlreadyExists
    );
    assert_eq!(std::fs::read(&output).unwrap(), b"original");
    image.save(&output, true).unwrap();
    assert_eq!(
        FitsImage::open(output).unwrap().plane(0).unwrap(),
        &[0.0, 255.0]
    );
}

#[test]
fn refuses_to_discard_extensions_when_resaving() {
    let mut bytes = make_fits(
        &[
            ("BITPIX", "8"),
            ("NAXIS", "2"),
            ("NAXIS1", "1"),
            ("NAXIS2", "1"),
        ],
        &[2],
    );
    bytes.extend([b' '; BLOCK]);
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("extended.fit");
    std::fs::write(&path, &bytes).unwrap();
    let image = FitsImage::open(&path).unwrap();
    assert_eq!(
        image.save(&path, true).unwrap_err().kind(),
        ErrorKind::Unsupported
    );
    assert_eq!(std::fs::read(&path).unwrap(), bytes);
}

#[test]
fn writes_f32_planes_with_nan_and_negative_zero() {
    let raw = [-0.0f32, 1.0, f32::NAN]
        .into_iter()
        .flat_map(f32::to_be_bytes)
        .collect::<Vec<_>>();
    let bytes = make_fits(
        &[
            ("BITPIX", "-32"),
            ("NAXIS", "3"),
            ("NAXIS1", "1"),
            ("NAXIS2", "1"),
            ("NAXIS3", "3"),
        ],
        &raw,
    );
    let source = FitsImage::read(&bytes[..]).unwrap();
    let mut out = Vec::new();
    source.write(&mut out).unwrap();
    assert_eq!(&out[BLOCK..BLOCK + 8], &raw[..8]);
    let output = FitsImage::read(&out[..]).unwrap();
    assert!(output.plane(0).unwrap()[0].is_sign_negative());
    assert!(output.plane(2).unwrap()[0].is_nan());
}

#[test]
fn large_preview_is_bounded() {
    let bytes = make_fits(
        &[
            ("BITPIX", "8"),
            ("NAXIS", "2"),
            ("NAXIS1", "8193"),
            ("NAXIS2", "1"),
        ],
        &vec![42; 8193],
    );
    let image = FitsImage::read(&bytes[..]).unwrap();
    let preview = preview::linear(&image, View::Red, true).unwrap();
    assert_eq!((preview.width, preview.height), (2731, 1));
    assert_eq!(preview.bgra.len(), 2731 * 4);
}
