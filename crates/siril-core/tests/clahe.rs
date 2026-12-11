// SPDX-License-Identifier: GPL-3.0-or-later
use siril_core::{filters::clahe::clahe, fits::FitsImage};

fn image(w: usize, h: usize, channels: usize, depth: i32, values: &[f64]) -> FitsImage {
    let mut cards = vec![
        ("SIMPLE", "T".to_owned()),
        ("BITPIX", depth.to_string()),
        ("NAXIS", if channels == 1 { "2" } else { "3" }.to_owned()),
        ("NAXIS1", w.to_string()),
        ("NAXIS2", h.to_string()),
    ];
    if channels == 3 {
        cards.push(("NAXIS3", "3".to_owned()));
    }
    if depth == 16 {
        cards.extend([("BSCALE", "1".to_owned()), ("BZERO", "32768".to_owned())]);
    }
    let mut bytes = Vec::new();
    for (k, v) in cards {
        bytes.extend(format!("{:<80}", format!("{k:<8}= {v:>20}")).bytes());
    }
    bytes.extend(format!("{:<80}", "END").bytes());
    bytes.resize(2880, b' ');
    for &v in values {
        match depth {
            8 => bytes.push(v as u8),
            16 => bytes.extend(((v as i32 - 32768) as i16).to_be_bytes()),
            -32 => bytes.extend((v as f32).to_be_bytes()),
            _ => unreachable!(),
        }
    }
    bytes.resize(bytes.len().next_multiple_of(2880), 0);
    FitsImage::read(&bytes[..]).unwrap()
}

#[test]
fn tile_grid_padding_and_interpolation_match_opencv_451() {
    // cv::createCLAHE(2, Size(grid,grid)), on non-divisible 5x3 images.
    for (depth, factor, grid, expected) in [
        (
            8,
            13,
            1,
            [
                17, 34, 102, 170, 221, 136, 238, 187, 119, 68, 51, 85, 153, 204, 255,
            ],
        ),
        (
            8,
            13,
            2,
            [
                42, 85, 121, 170, 248, 170, 255, 205, 128, 85, 64, 85, 163, 212, 255,
            ],
        ),
        (
            8,
            13,
            7,
            [
                255, 255, 255, 255, 255, 255, 255, 191, 128, 64, 128, 128, 128, 255, 255,
            ],
        ),
        (
            16,
            1777,
            1,
            [
                4369, 8738, 13107, 21845, 39321, 48059, 65535, 34952, 56797, 17476, 52428, 26214,
                61166, 43690, 30583,
            ],
        ),
        (
            16,
            1777,
            2,
            [
                10922, 21845, 29127, 32768, 43690, 54612, 65535, 41870, 60074, 23666, 49151, 21845,
                56432, 43690, 30948,
            ],
        ),
        (
            16,
            1777,
            7,
            [
                65535, 65535, 65535, 65535, 65535, 65535, 65535, 49151, 65535, 16384, 65535, 16384,
                49151, 32768, 32768,
            ],
        ),
    ] {
        let values = (0..15)
            .map(|i| (i * i * factor % if depth == 8 { 256 } else { 65536 }) as f64)
            .collect::<Vec<_>>();
        let mut im = image(5, 3, 1, depth, &values);
        clahe(&mut im, 2.0, grid).unwrap();
        assert_eq!(
            im.samples(),
            &expected.map(|v| v as f64),
            "depth={depth}, grid={grid}"
        );
        assert_eq!(im.bitpix(), depth);
    }
}

#[test]
fn clipping_residue_and_single_pixel_scaling() {
    for (depth, expected) in [(8, 4.0), (16, 454.0)] {
        let mut im = image(17, 17, 1, depth, &vec![0.0; 289]);
        clahe(&mut im, 2.0, 1).unwrap();
        assert_eq!(im.samples(), &vec![expected; 289]);
        assert_eq!(im.min_max(), (expected, expected));
    }
    for (depth, expected) in [(8, 255.0), (16, 65535.0), (-32, 1.0)] {
        for grid in [1, 3] {
            let mut im = image(1, 1, 1, depth, &[0.0]);
            clahe(&mut im, 2.0, grid).unwrap();
            assert_eq!(im.samples(), &[expected]);
            assert_eq!(im.bitpix(), depth);
        }
    }
}

#[test]
fn rgb_luminance_retains_chroma_and_planar_channel_order() {
    let expected_byte = [
        0, 255, 153, 66, 0, 96, 255, 92, 149, 149, 96, 255, 100, 41, 81, 230, 0, 35, 86, 196, 36,
        0, 140, 0, 180, 220, 255, 255, 224, 139, 0, 175, 0, 114, 134, 167, 0, 90, 179, 96, 23, 122,
        255, 102, 161, 161, 105, 35, 127, 58, 109, 255, 17, 51,
    ];
    let expected_short = [
        0, 0, 3488, 16724, 39075, 49464, 65535, 38748, 57090, 11147, 57120, 32530, 65140, 43944,
        28708, 0, 61246, 42269, 7162, 12544, 18622, 30129, 52128, 62747, 25202, 51287, 65535,
        24949, 65535, 44874, 15050, 57272, 41515, 12896, 8977, 0, 19404, 25575, 31839, 43628,
        65535, 13291, 34977, 65535, 20245, 38266, 20793, 59345, 24933, 65535, 55460, 25382, 22711,
        7799,
    ];
    let expected_float = [
        0.,
        0.,
        0.0532298386,
        0.255199283,
        0.596248925,
        0.754768968,
        1.,
        0.59125483,
        0.871132791,
        0.170098171,
        0.871602833,
        0.496375918,
        0.993975759,
        0.670549989,
        0.43805328,
        0.,
        0.934552372,
        0.644978404,
        0.109284565,
        0.191406205,
        0.284148008,
        0.459733099,
        0.795416653,
        0.957454264,
        0.384555936,
        0.782587767,
        1.,
        0.380699158,
        1.,
        0.684728742,
        0.229655236,
        0.873907626,
        0.633472681,
        0.196779996,
        0.136980355,
        0.,
        0.296093345,
        0.390242338,
        0.485830367,
        0.665723324,
        1.,
        0.202812299,
        0.533720732,
        1.,
        0.308913678,
        0.583907127,
        0.317273408,
        0.905552864,
        0.380454153,
        1.,
        0.846267819,
        0.387311131,
        0.346548617,
        0.119008064,
    ];
    for depth in [8, 16, -32] {
        let values = (0..3)
            .flat_map(|c| {
                (0..18).map(move |i| {
                    let v = (i * i * 1777 + c * 13453) % 65536;
                    if depth == 8 {
                        (v % 256) as f64
                    } else if depth == 16 {
                        v as f64
                    } else {
                        (v as f32 / 65535.0) as f64
                    }
                })
            })
            .collect::<Vec<_>>();
        let mut im = image(9, 2, 3, depth, &values);
        clahe(&mut im, 2.0, 2).unwrap();
        for (i, &v) in im.samples().iter().enumerate() {
            if depth == -32 {
                assert!(
                    (v - expected_float[i]).abs() <= 1e-7,
                    "sample {i}: {v} != {}",
                    expected_float[i]
                );
            } else {
                assert_eq!(
                    v,
                    if depth == 8 {
                        expected_byte[i]
                    } else {
                        expected_short[i]
                    } as f64,
                    "sample {i}"
                );
            }
        }
    }
}

#[test]
fn invalid_arguments_leave_valid_fits_unchanged() {
    let mut im = image(2, 1, 1, 8, &[12.0, 250.0]);
    let before = im.clone();
    for (clip, grid) in [
        (0.0, 1),
        (-1.0, 1),
        (f64::NAN, 1),
        (f64::INFINITY, 1),
        (2.0, 0),
        (2.0, usize::MAX),
        (2.0, 100000),
    ] {
        assert!(clahe(&mut im, clip, grid).is_err());
        assert_eq!(im.samples(), before.samples());
        assert_eq!(im.bitpix(), before.bitpix());
        assert_eq!(im.min_max(), before.min_max());
    }
}
