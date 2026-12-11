// SPDX-License-Identifier: GPL-3.0-or-later
// Golden spectra/inverses: Siril 0.99.11, 5a770750, filters/fft.c.
use siril_core::{
    filters::fft::{Order, forward, forward_ordered, inverse, inverse_for},
    fits::FitsImage,
};

fn frame(
    width: usize,
    height: usize,
    channels: usize,
    float: bool,
    samples: &[f64],
    extra: &[(&str, &str)],
) -> FitsImage {
    assert_eq!(samples.len(), width * height * channels);
    let mut cards = vec![
        ("SIMPLE", "T".to_owned()),
        ("BITPIX", if float { "-32" } else { "16" }.to_owned()),
        ("NAXIS", if channels == 1 { "2" } else { "3" }.to_owned()),
        ("NAXIS1", width.to_string()),
        ("NAXIS2", height.to_string()),
    ];
    if channels == 3 {
        cards.push(("NAXIS3", "3".into()));
    }
    if !float {
        cards.extend([("BZERO", "32768".into()), ("BSCALE", "1".into())]);
    }
    cards.extend(extra.iter().map(|&(key, value)| (key, value.to_owned())));
    let mut bytes = Vec::new();
    for (key, value) in cards {
        bytes.extend(format!("{:<80}", format!("{key:<8}= {value:>20}")).bytes());
    }
    bytes.extend(format!("{:<80}", "END").bytes());
    bytes.resize(bytes.len().next_multiple_of(2880), b' ');
    for &value in samples {
        if float {
            bytes.extend((value as f32).to_be_bytes());
        } else {
            bytes.extend(((value as u16) ^ 32768).to_be_bytes());
        }
    }
    bytes.resize(bytes.len().next_multiple_of(2880), 0);
    FitsImage::read(bytes.as_slice()).unwrap()
}

fn near(actual: &[f64], expected: &[f64]) {
    assert_eq!(actual.len(), expected.len());
    for (index, (&actual, &expected)) in actual.iter().zip(expected).enumerate() {
        assert!(
            (actual - expected).abs() <= 1e-7,
            "sample {index}: {actual} != {expected}"
        );
    }
}

#[test]
fn impulse_and_real_sinusoid_have_native_normalized_spectra() {
    let impulse = frame(3, 2, 1, true, &[1., 0., 0., 0., 0., 0.], &[]);
    let (modulus, phase) = forward(&impulse).unwrap();
    assert_eq!(modulus.samples(), &[1.; 6]);
    assert_eq!(phase.samples(), &[0.5; 6]);
    assert_eq!(
        modulus.keyword("DFTNORM0").unwrap().parse::<f64>().unwrap(),
        1.
    );
    near(
        inverse(&modulus, &phase).unwrap().samples(),
        impulse.samples(),
    );

    let sinusoid = frame(4, 1, 1, true, &[0.75, 0.5, 0.25, 0.5], &[]);
    let (modulus, phase) = forward(&sinusoid).unwrap();
    assert_eq!(modulus.samples(), &[0., 0.25, 1., 0.25]);
    assert_eq!(phase.samples(), &[0.5; 4]);
    assert_eq!(modulus.keyword("DFTNORM0"), Some("2"));
    near(
        inverse(&modulus, &phase).unwrap().samples(),
        sinusoid.samples(),
    );
}

#[test]
fn odd_non_square_integer_spectra_match_siril_not_identity_assumptions() {
    let source = frame(3, 2, 1, false, &[100., 200., 300., 400., 500., 600.], &[]);
    let (modulus, phase) = forward(&source).unwrap();
    assert_eq!(modulus.samples(), &[0., 0., 28086., 10810., 10810., 65535.]);
    assert_eq!(
        phase.samples(),
        &[32768., 32768., 65535., 60074., 5461., 32768.]
    );
    assert_eq!(
        modulus.keyword("DFTNORM0").unwrap().parse::<f64>().unwrap(),
        (2100_f32 / 65535.) as f64
    );
    assert_eq!(
        inverse(&modulus, &phase).unwrap().samples(),
        &[100., 200., 300., 400., 500., 600.]
    );
    assert_eq!(source.samples(), &[100., 200., 300., 400., 500., 600.]);
}

#[test]
fn odd_float_spectra_and_inverse_match_pinned_reference() {
    let source = frame(3, 2, 1, true, &[0.125, 0.25, 0.375, 0.5, 0.625, 0.75], &[]);
    let (modulus, phase) = forward(&source).unwrap();
    near(
        modulus.samples(),
        &[
            0.,
            0.,
            0.4285714328289032,
            0.1649572104215622,
            0.1649572104215622,
            1.,
        ],
    );
    near(
        phase.samples(),
        &[0.5, 0.5, 1., 0.9166666269302368, 0.08333335071802139, 0.5],
    );
    near(
        inverse(&modulus, &phase).unwrap().samples(),
        &[0.1250000149011612, 0.25, 0.375, 0.5, 0.625, 0.75],
    );
}

#[test]
fn constant_odd_axes_put_dc_at_the_upstream_gather_position() {
    let source = frame(3, 2, 1, false, &[123.; 6], &[]);
    let (centered, phase) = forward(&source).unwrap();
    assert_eq!(centered.samples(), &[0., 0., 0., 0., 0., 65535.]);
    assert_eq!(phase.samples(), &[32768.; 6]);
    assert_eq!(inverse(&centered, &phase).unwrap().samples(), &[123.; 6]);
    let (regular, phase) = forward_ordered(&source, Order::Regular).unwrap();
    assert_eq!(regular.samples(), &[65535., 0., 0., 0., 0., 0.]);
    assert_eq!(regular.keyword("DFTORD"), Some("REGULAR"));
    assert_eq!(inverse(&regular, &phase).unwrap().samples(), &[123.; 6]);
}

#[test]
fn rgb_planes_have_independent_coefficients_and_phase() {
    let source = frame(
        3,
        1,
        3,
        false,
        &[100., 0., 0., 0., 200., 0., 0., 0., 300.],
        &[],
    );
    let (modulus, phase) = forward(&source).unwrap();
    assert_eq!(modulus.samples(), &[65535.; 9]);
    assert_eq!(
        phase.samples(),
        &[
            32768., 32768., 32768., 10923., 54612., 32768., 54612., 10923., 32768.
        ]
    );
    for (channel, maximum) in [100_f32, 200., 300.].into_iter().enumerate() {
        assert_eq!(
            modulus
                .keyword(&format!("DFTNORM{channel}"))
                .unwrap()
                .parse::<f64>()
                .unwrap(),
            (maximum / 65535.) as f64
        );
        assert_eq!(phase.keyword(&format!("DFTNORM{channel}")), None);
    }
    assert_eq!(
        inverse(&modulus, &phase).unwrap().samples(),
        source.samples()
    );

    let source = frame(
        3,
        1,
        3,
        true,
        &[0.25, 0., 0., 0., 0.5, 0., 0., 0., 0.75],
        &[],
    );
    let (modulus, phase) = forward(&source).unwrap();
    near(
        inverse(&modulus, &phase).unwrap().samples(),
        source.samples(),
    );
}

#[test]
fn native_fits_metadata_survives_disk_but_source_metadata_does_not() {
    let source = frame(
        2,
        2,
        1,
        true,
        &[0.5; 4],
        &[
            ("OBJECT", "'original'"),
            ("EXPTIME", "120"),
            ("DFTNORM2", "999"),
        ],
    );
    let (modulus, phase) = forward(&source).unwrap();
    assert_eq!(source.keyword("OBJECT"), Some("original"));
    for image in [&modulus, &phase] {
        assert_eq!(image.keyword("OBJECT"), None);
        assert_eq!(image.keyword("EXPTIME"), None);
        assert_eq!(image.keyword("DFTNORM2"), None);
        assert_eq!(image.keyword("DFTORD"), Some("CENTERED"));
    }
    let mut bytes = Vec::new();
    modulus.write(&mut bytes).unwrap();
    let saved = FitsImage::read(bytes.as_slice()).unwrap();
    assert_eq!(saved.keyword("DFTTYPE"), Some("SPECTRUM"));
    assert_eq!(phase.keyword("DFTTYPE"), Some("PHASE"));
    let result = inverse_for(&source, &saved, &phase).unwrap();
    assert_eq!(result.keyword("DFTTYPE"), None);
    assert_eq!(result.keyword("DFTORD"), None);
    assert_eq!(result.keyword("DFTNORM0"), None);
    assert_eq!(result.keyword("OBJECT"), None);
    assert_eq!(result.bitpix(), -32);
    near(result.samples(), &[0.5; 4]);
}

#[test]
fn saved_integer_spectra_keep_native_normalization_rounding() {
    // Siril 0.99.11 oracle: the saved coefficient is 431.805969238281,
    // not the full in-memory 431.80596923828125. Pixel 1342 exposes the
    // resulting f32 multiplication tie before the inverse convolution.
    let (width, height) = (173, 16);
    let samples: Vec<_> = (0..height)
        .flat_map(|y| {
            (0..width).map(move |x| {
                let value = 0.15
                    + 0.07 * (x as f64 * 2.0 * std::f64::consts::PI / width as f64).sin()
                    + 0.03 * (y as f64 * 4.0 * std::f64::consts::PI / height as f64).cos()
                    + ((x * 5 + y * 7) % 13) as f64 * 0.001;
                (value * 65535.0).round_ties_even()
            })
        })
        .collect();
    let source = frame(width, height, 1, false, &samples, &[]);
    let (modulus, phase) = forward(&source).unwrap();
    let mut bytes = Vec::new();
    modulus.write(&mut bytes).unwrap();
    let saved_modulus = FitsImage::read(bytes.as_slice()).unwrap();
    bytes.clear();
    phase.write(&mut bytes).unwrap();
    let saved_phase = FitsImage::read(bytes.as_slice()).unwrap();
    assert_eq!(
        saved_modulus
            .keyword("DFTNORM0")
            .unwrap()
            .parse::<f64>()
            .unwrap(),
        431.805969238281,
    );
    let result = inverse(&saved_modulus, &saved_phase).unwrap();
    assert_eq!(result.samples()[1342], 6770.0);
}

#[test]
fn zero_float_image_keeps_upstream_nan_modulus_and_missing_norm() {
    let source = frame(3, 1, 1, true, &[0.; 3], &[]);
    let (modulus, phase) = forward(&source).unwrap();
    assert!(modulus.samples().iter().all(|v| v.is_nan()));
    assert_eq!(modulus.keyword("DFTNORM0"), None);
    assert_eq!(phase.samples(), &[0.5; 3]);
    assert!(
        inverse(&modulus, &phase)
            .unwrap()
            .samples()
            .iter()
            .all(|v| v.is_nan())
    );
}

#[test]
fn inverse_rejects_wrong_pairs_and_corrupted_layout_without_mutation() {
    let source = frame(3, 2, 1, true, &[0.5; 6], &[]);
    let (modulus, phase) = forward(&source).unwrap();
    assert!(inverse(&phase, &modulus).is_err());
    assert!(inverse(&modulus, &modulus).is_err());
    let (_, regular_phase) = forward_ordered(&source, Order::Regular).unwrap();
    assert!(inverse(&modulus, &regular_phase).is_err());
    let other = frame(2, 3, 1, true, &[0.5; 6], &[]);
    let (_, other_phase) = forward(&other).unwrap();
    assert!(inverse(&modulus, &other_phase).is_err());
    assert!(inverse_for(&other, &modulus, &phase).is_err());
    let integer = frame(3, 2, 1, false, &[100.; 6], &[]);
    assert!(inverse_for(&integer, &modulus, &phase).is_err());
    let invalid_norm = frame(
        3,
        2,
        1,
        true,
        modulus.samples(),
        &[
            ("DFTTYPE", "'SPECTRUM'"),
            ("DFTORD", "'CENTERED'"),
            ("DFTNORM0", "-1"),
        ],
    );
    assert!(inverse(&invalid_norm, &phase).is_err());
    let mut broken = modulus.clone();
    broken.resize_with_samples(4, 2, vec![1.; 6]);
    assert!(inverse(&broken, &phase).is_err());
    assert_eq!(phase.samples(), &[0.5; 6]);
}
