// SPDX-License-Identifier: GPL-3.0-or-later

use siril_core::{
    calibration::{Calibration, FlatNormalization, Masters},
    fits::FitsImage,
};

fn frame(width: usize, height: usize, pixels: &[f32]) -> FitsImage {
    let mut data = Vec::new();
    for (key, value) in [
        ("SIMPLE", "T".to_owned()),
        ("BITPIX", "-32".to_owned()),
        ("NAXIS", "2".to_owned()),
        ("NAXIS1", width.to_string()),
        ("NAXIS2", height.to_string()),
        ("PROGRAM", "'Siril'".to_owned()),
        ("OBJECT", "'Calibration'".to_owned()),
    ] {
        data.extend(format!("{:<80}", format!("{key:<8}= {value:>20}")).bytes());
    }
    data.extend(format!("{:<80}", "END").bytes());
    data.resize(2880, b' ');
    data.extend(pixels.iter().copied().flat_map(f32::to_be_bytes));
    FitsImage::read(&data[..]).unwrap()
}

#[test]
fn bias_dark_and_flat_are_applied_in_order_and_do_not_modify_source() {
    let image = frame(2, 1, &[0.625, 0.125]);
    let bias = frame(2, 1, &[0.125, 0.25]);
    let dark = frame(2, 1, &[0.125, 0.125]);
    let flat = frame(2, 1, &[0.25, 0.0]);
    let plan = Calibration {
        masters: Masters {
            bias: Some(&bias),
            dark: Some(&dark),
            flat: Some(&flat),
        },
        normalization: FlatNormalization::Factor(0.5),
    };
    let calibrated = plan.apply(&image).unwrap();
    assert_eq!(calibrated.plane(0), Some(&[0.75, 0.0][..]));
    assert_eq!(calibrated.bitpix(), -32);
    assert_eq!(calibrated.keyword("OBJECT"), Some("Calibration"));
    assert_eq!(image.plane(0), Some(&[0.625, 0.125][..]));
}

#[test]
fn automatic_flat_level_uses_the_reference_rectangle() {
    let src = frame(3, 3, &[0.125; 9]);
    // y=1,x=1 is the single sample in the 3 by 3 normalization area.
    let flat = frame(3, 3, &[0.25, 0.25, 0.25, 0.25, 0.5, 0.25, 0.25, 0.25, 0.25]);
    let plan = Calibration {
        masters: Masters {
            flat: Some(&flat),
            ..Masters::default()
        },
        normalization: FlatNormalization::Auto,
    };
    assert_eq!(
        plan.apply(&src).unwrap().plane(0),
        Some(&[0.25, 0.25, 0.25, 0.25, 0.125, 0.25, 0.25, 0.25, 0.25][..])
    );
}

#[test]
fn mismatched_masters_are_rejected_before_processing() {
    let image = frame(2, 1, &[0.5, 0.5]);
    let bias = frame(1, 2, &[0.125, 0.125]);
    let plan = Calibration {
        masters: Masters {
            bias: Some(&bias),
            ..Masters::default()
        },
        normalization: FlatNormalization::Auto,
    };
    assert!(plan.apply(&image).is_err());
}
