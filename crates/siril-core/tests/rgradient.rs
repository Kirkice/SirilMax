// SPDX-License-Identifier: GPL-3.0-or-later
use siril_core::{filters::rgradient::rgradient, fits::FitsImage, script::Session};

fn image(width: usize, height: usize, channels: usize, bitpix: i32, values: &[f64]) -> FitsImage {
    let mut cards = vec![
        ("SIMPLE", "T".to_owned()),
        ("BITPIX", bitpix.to_string()),
        ("NAXIS", if channels == 1 { "2" } else { "3" }.to_owned()),
        ("NAXIS1", width.to_string()),
        ("NAXIS2", height.to_string()),
    ];
    if channels == 3 {
        cards.push(("NAXIS3", "3".to_owned()));
    }
    if bitpix == 16 {
        cards.extend([("BSCALE", "1".to_owned()), ("BZERO", "32768".to_owned())]);
    }
    let mut bytes = Vec::new();
    for (key, value) in cards {
        bytes.extend(format!("{:<80}", format!("{key:<8}= {value:>20}")).bytes());
    }
    bytes.extend(format!("{:<80}", "END").bytes());
    bytes.resize(2880, b' ');
    for &value in values {
        match bitpix {
            8 => bytes.push(value as u8),
            16 => bytes.extend(((value as i32 - 32768) as i16).to_be_bytes()),
            -32 => bytes.extend((value as f32).to_be_bytes()),
            _ => unreachable!(),
        }
    }
    bytes.resize(bytes.len().next_multiple_of(2880), 0);
    FitsImage::read(&bytes[..]).unwrap()
}

#[test]
fn inward_gradient_samples_display_coordinates_without_rgb_mixing() {
    let values = (1..=3)
        .flat_map(|scale| (0..25).map(move |i| i as f64 * scale as f64 / 64.0))
        .collect::<Vec<_>>();
    let mut source = image(5, 5, 3, -32, &values);
    assert!(rgradient(&mut source, 2.0, 2.0, 1.0, 0.0).unwrap());
    for layer in 0..3 {
        let plane = source.plane(layer).unwrap();
        assert_eq!(plane[13], (layer + 1) as f64 / 32.0);
        assert_eq!(plane[11], 0.0);
    }
    assert_eq!(source.bitpix(), -32);
}

#[test]
fn zero_displacement_annihilates_constant_integer_and_float_fields() {
    for (bitpix, value) in [(16, 12345.0), (-32, 0.25)] {
        let mut source = image(7, 5, 1, bitpix, &[value; 35]);
        rgradient(&mut source, 3.0, 2.0, 0.0, 7.0).unwrap();
        assert_eq!(source.samples(), &[0.0; 35]);
        assert_eq!(source.min_max(), (0.0, 0.0));
    }
}

#[test]
fn byte_input_retains_native_distinct_scalar_and_neighbor_scaling() {
    let mut source = image(3, 3, 1, 8, &[64.0; 9]);
    rgradient(&mut source, 1.0, 1.0, 0.0, 0.0).unwrap();
    assert_eq!(source.bitpix(), 16);
    assert_eq!(source.samples(), &[32768.0; 9]);
}

#[test]
fn bounds_and_undefined_reflection_fail_without_mutating_pixels() {
    let mut source = image(5, 5, 1, -32, &[0.25; 25]);
    assert!(!rgradient(&mut source, 5.0, 2.0, 1.0, 10.0).unwrap());
    for (xc, dr, angle) in [
        (f64::NAN, 1.0, 10.0),
        (2.0, 1000.0, 10.0),
        (2.0, 1.0, f64::INFINITY),
    ] {
        assert!(rgradient(&mut source, xc, 2.0, dr, angle).is_err());
        assert_eq!(source.samples(), &[0.25; 25]);
    }
}

#[test]
fn cli_rotational_gradient_saves_the_actual_processed_pixels() {
    let dir = tempfile::tempdir().unwrap();
    image(
        5,
        5,
        1,
        -32,
        &(0..25).map(|i| i as f64 / 64.0).collect::<Vec<_>>(),
    )
    .save(dir.path().join("source.fit"), false)
    .unwrap();
    let mut session = Session::new(dir.path()).unwrap();
    session
        .run(
            &b"load source.fit\nrgradient 2 2 1 0\nsave gradient\n"[..],
            |_| {},
        )
        .unwrap();
    let output = FitsImage::open(dir.path().join("gradient.fit")).unwrap();
    assert_eq!(
        (output.width(), output.height(), output.channels()),
        (5, 5, 1)
    );
    assert_eq!(output.samples()[13], 1.0 / 32.0);
    assert_eq!(output.samples()[11], 0.0);
}
