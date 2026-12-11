// SPDX-License-Identifier: GPL-3.0-or-later
use siril_core::{filters::rl::rl, fits::FitsImage};

// Physical planar FITS samples, deliberately non-multiple tile dimensions.
fn image(channels: usize, float: bool) -> FitsImage {
    let mut cards: Vec<(&str, String)> = vec![
        ("SIMPLE", "T".into()),
        ("BITPIX", if float { "-32" } else { "16" }.into()),
        ("NAXIS", if channels == 3 { "3" } else { "2" }.into()),
        ("NAXIS1", "83".into()),
        ("NAXIS2", "97".into()),
    ];
    if channels == 3 {
        cards.push(("NAXIS3", "3".into()));
    }
    if !float {
        cards.push(("BZERO", "32768".into()));
        cards.push(("BSCALE", "1".into()));
    }
    let mut bytes = Vec::new();
    for (key, value) in cards {
        bytes.extend(format!("{:<80}", format!("{key:<8}= {value:>20}")).bytes());
    }
    bytes.extend(format!("{:<80}", "END").bytes());
    bytes.resize(2880, b' ');
    for c in 0..channels {
        for y in 0..97 {
            for x in 0..83 {
                let v = 1000 + ((x * 97 + y * 57 + x * y * 13 + c * 301) % 18000);
                if float {
                    bytes.extend((v as f32 / 24000.0).to_be_bytes());
                } else {
                    bytes.extend(((v as i32 - 32768) as i16).to_be_bytes());
                }
            }
        }
    }
    bytes.resize(bytes.len().next_multiple_of(2880), 0);
    FitsImage::read(&bytes[..]).unwrap()
}
fn hash(image: &FitsImage) -> u64 {
    image
        .samples()
        .iter()
        .flat_map(|&v| (v as u16).to_be_bytes())
        .fold(0xcbf29ce484222325, |h, b| {
            (h ^ u64::from(b)).wrapping_mul(1099511628211)
        })
}

// Oracle: pinned 5a770750 siril-cli, setcpu 1, auto contrast and limit.
// The 3/20 iteration equality is the reference's per-tile early stopping;
// >30 iterations selects a different tile border, even when it stops early.
#[test]
fn integer_tiles_boundaries_corner_radius_and_auto_stop_match_reference() {
    for (sigma, boost, iterations, golden) in [
        (0.4, 0.0, 1, 0xc42a16e07f03a6bf),
        (0.4, -0.5, 2, 0x42124b2a7597eaac),
        (2.0, 0.5, 2, 0x5636e9dec0f6c3b8),
        (1.0, 0.0, 1, 0xcc4fc57cadf103bc),
        (1.0, 0.0, 3, 0x0aeb3f9e047a8d5f),
        (1.0, 0.0, 20, 0x0aeb3f9e047a8d5f),
        (1.0, 0.0, 100, 0x7028f1a6bfa41aec),
    ] {
        let mut im = image(1, false);
        rl(&mut im, sigma, boost, iterations).unwrap();
        assert_eq!(
            hash(&im),
            golden,
            "sigma={sigma} boost={boost} iterations={iterations}"
        );
        assert_eq!(im.bitpix(), 16);
    }
}

#[test]
fn float_rgb_luminance_reconstruction_matches_reference() {
    let mut im = image(3, true);
    rl(&mut im, 1.4, 0.3, 4).unwrap();
    for (channel, p, expected) in [
        (0, 0, 0.0416666679084301),
        (0, 672, 0.1276666671037674),
        (0, 2604, 0.6644203662872314),
        (0, 3775, 0.5268363952636719),
        (0, 5376, 0.421529620885849),
        (1, 3775, 0.5391818284988403),
        (1, 5376, 0.43408703804016113),
        (2, 3775, 0.5515273213386536),
        (2, 5376, 0.44664454460144043),
    ] {
        let actual = im.plane(channel).unwrap()[p];
        assert!(
            (actual - expected).abs() <= 1e-7,
            "channel={channel} pixel={p}: {actual} != {expected}"
        );
    }
    assert_eq!(im.bitpix(), -32);
    assert!(im.samples().iter().all(|&v| v == (v as f32) as f64));
    let range = im
        .samples()
        .iter()
        .copied()
        .fold((f64::INFINITY, f64::NEG_INFINITY), |(lo, hi), v| {
            (lo.min(v), hi.max(v))
        });
    assert_eq!(im.min_max(), range);
}

#[test]
fn invalid_parameters_leave_image_and_metadata_unchanged() {
    let original = image(3, true);
    for (sigma, boost, iterations) in [
        (0.39, 0.0, 1),
        (2.01, 0.0, 1),
        (1.0, -0.51, 1),
        (1.0, 0.51, 1),
        (1.0, 0.0, 0),
        (f64::NAN, 0.0, 1),
        (1.0, f64::INFINITY, 1),
    ] {
        let mut im = original.clone();
        assert!(rl(&mut im, sigma, boost, iterations).is_err());
        assert_eq!(im.samples(), original.samples());
        assert_eq!(im.bitpix(), original.bitpix());
        assert_eq!(im.min_max(), original.min_max());
    }
}

#[test]
fn complementary_mono_float_and_rgb_integer_match_reference() {
    let mut rgb = image(3, false);
    rl(&mut rgb, 1.15, -0.2, 3).unwrap();
    assert_eq!(hash(&rgb), 0x5f9e5f420972f92f);
    let mut mono = image(1, true);
    rl(&mut mono, 0.84, 0.0, 2).unwrap();
    for (p, expected) in [
        (672, 0.1276666671037674),
        (1344, 0.28299999237060547),
        (2604, 0.8652515411376953),
        (3775, 0.5352019667625427),
        (5376, 0.4209955930709839),
    ] {
        assert!((mono.samples()[p] - expected).abs() <= 1e-7, "pixel {p}");
    }
}

#[test]
fn byte_encoding_survives_deconvolution_and_fits_serialization() {
    let mut bytes = Vec::new();
    for (key, value) in [("SIMPLE", "T"), ("BITPIX", "8"), ("NAXIS", "2"),
                         ("NAXIS1", "48"), ("NAXIS2", "48")] {
        bytes.extend(format!("{:<80}", format!("{key:<8}= {value:>20}")).bytes());
    }
    bytes.extend(format!("{:<80}", "END").bytes());
    bytes.resize(2880, b' ');
    bytes.extend([64; 48 * 48]);
    bytes.resize(bytes.len().next_multiple_of(2880), 0);
    let mut source = FitsImage::read(&bytes[..]).unwrap();
    rl(&mut source, 1.0, 0.0, 3).unwrap();
    assert_eq!(source.bitpix(), 8);
    assert_eq!(source.samples(), &[64.0; 48 * 48]);
    let directory = tempfile::tempdir().unwrap();
    let file = directory.path().join("rl-byte.fit");
    source.save(&file, false).unwrap();
    let saved = FitsImage::open(file).unwrap();
    assert_eq!(saved.bitpix(), 8);
    assert_eq!(saved.samples(), source.samples());
}
