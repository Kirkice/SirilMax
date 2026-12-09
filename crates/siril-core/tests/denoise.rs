// SPDX-License-Identifier: GPL-3.0-or-later
use siril_core::fits::FitsImage;

fn byte_image(w: usize, h: usize, pixels: &[u8]) -> FitsImage {
    let cards = [
        ("SIMPLE", "T".into()),
        ("BITPIX", "8".into()),
        ("NAXIS", "2".into()),
        ("NAXIS1", w.to_string()),
        ("NAXIS2", h.to_string()),
    ];
    let mut raw = Vec::new();
    for (k, v) in cards {
        raw.extend(format!("{:<80}", format!("{k:<8}= {v:>20}")).bytes());
    }
    raw.extend(format!("{:<80}", "END").bytes());
    raw.resize(2880, b' ');
    raw.extend(pixels);
    raw.resize(raw.len().next_multiple_of(2880), 0);
    FitsImage::read(&raw[..]).unwrap()
}

#[test]
fn impulse_filter_matches_pinned_edges_and_preserves_input_on_error() {
    let mut p = [20; 25];
    p[12] = 255;
    let mut im = byte_image(5, 5, &p);
    assert!(im.median_filter(4, 1.).is_err());
    assert!(im.median_filter(3, -0.1).is_err());
    assert_eq!(im.plane(0).unwrap()[12], 255.);
    im.median_filter(3, 0.5).unwrap();
    let plane = im.plane(0).unwrap();
    assert_eq!(
        [plane[0], plane[1], plane[6], plane[12]],
        [20., 0., 20., 138.]
    );
}

#[test]
fn iterated_median_preserves_alternating_edge_buffers() {
    let input = (1..=25).collect::<Vec<_>>();
    for (it, edge) in [(1, 0.), (2, 3.), (3, 0.), (10, 3.)] {
        let mut img = byte_image(5, 5, &input);
        img.median_filter_iterations(3, 0., it).unwrap();
        let plane = img.plane(0).unwrap();
        assert_eq!((plane[0], plane[2], plane[12]), (1., edge, 13.));
    }
    for it in [0, 11] {
        let mut img = byte_image(5, 5, &input);
        assert!(img.median_filter_iterations(3, 1., it).is_err());
        assert_eq!(img.plane(0).unwrap()[2], 3.);
    }
}

// All 1,482 samples per output, in physical FITS plane order. Goldens
// from the pinned median/banding engines with explicit desktop parameters;
// the diagnostic CLI initializes those arguments but does not alter filters.
#[test]
fn desktop_filter_parameters_match_uint16_rgb_goldens() {
    let image = FitsImage::read(&include_bytes!("data/denoise-striped-u16.fit")[..]).unwrap();
    let hash = |im: &FitsImage| {
        (0..3)
            .flat_map(|c| im.plane(c).unwrap())
            .flat_map(|v| (*v as u16).to_be_bytes())
            .fold(0xcbf29ce484222325_u64, |h, b| {
                (h ^ u64::from(b)).wrapping_mul(1099511628211)
            })
    };
    for (n, golden) in [
        (2, 0x3b0f7f70e2fcfe7c),
        (3, 0xac3ac2db305a5674),
        (10, 0x8ca0ff534b77bfff),
    ] {
        let mut im = image.clone();
        im.median_filter_iterations(5, 0.65, n).unwrap();
        assert_eq!(hash(&im), golden, "median {n}");
    }
    for (protect, vertical, golden) in [
        (false, false, 0x587147c17808c0c7),
        (false, true, 0x292017b6daa15a11),
        (true, false, 0xae868d8a4572b632),
        (true, true, 0x54850681f46d9850),
    ] {
        let mut im = image.clone();
        im.reduce_banding_with_options(0.65, 1.5, vertical, protect)
            .unwrap();
        assert_eq!(
            hash(&im),
            golden,
            "banding protect={protect} vertical={vertical}"
        );
    }
}

#[test]
fn explicit_vertical_corrects_columns_not_rows() {
    // Each column is constant; the five very different medians identify the axis.
    let input = [12, 18, 21, 15, 24].repeat(4);
    let mut vertical = byte_image(5, 4, &input);
    let mut horizontal = byte_image(5, 4, &input);
    vertical.reduce_banding_on_axis(1., 0.1, true).unwrap();
    horizontal.reduce_banding(1., 0.1).unwrap();
    assert_eq!(vertical.plane(0).unwrap(), &[24.; 20]);
    assert_eq!(
        horizontal.plane(0).unwrap(),
        input.iter().map(|&v| f64::from(v)).collect::<Vec<_>>()
    );
}

#[test]
fn constant_rows_and_mono_scnr() {
    let mut im = byte_image(4, 4, &[80; 16]);
    assert!(im.remove_green(0, 0., true).is_err());
    im.reduce_banding(1., 2.).unwrap();
    assert_eq!(im.plane(0).unwrap(), &[80.; 16]);
}
