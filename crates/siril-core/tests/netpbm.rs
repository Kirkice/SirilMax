// SPDX-License-Identifier: GPL-3.0-or-later

use std::{fs, io::ErrorKind};

use siril_core::{fits::FitsImage, image_io};

#[test]
fn netpbm_grayscale_preserves_raster_whitespace_and_hash() {
    let dir = tempfile::tempdir().unwrap();
    for first in [b'\n', b'\r', b'#', b' ', 0] {
        let path = dir.path().join("input.pgm");
        let mut input = b"P5\n# a comment\n2 2\n255\n".to_vec();
        input.extend([first, 200, 90, 7]);
        fs::write(&path, input).unwrap();
        let fit = image_io::open(&path).unwrap();
        assert_eq!(
            (fit.width(), fit.height(), fit.channels(), fit.bitpix()),
            (2, 2, 1, 8)
        );
        assert_eq!(fit.plane(0), Some(&[90., 7., f64::from(first), 200.][..]));
        assert_eq!(fit.keyword("ROWORDER"), Some("TOP-DOWN"));
        let out = dir.path().join("out.fit");
        fit.save(&out, true).unwrap();
        assert_eq!(FitsImage::open(&out).unwrap().plane(0), fit.plane(0));
    }
}

#[test]
fn netpbm_rgb8_deinterleaves_channels_after_flipping_rows() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("input.ppm");
    fs::write(
        &path,
        b"P6\n2 2\n255\n\x01\x10\x20\x02\x11\x21\x03\x12\x22\x04\x13\x23",
    )
    .unwrap();
    let fit = image_io::open(path).unwrap();
    assert_eq!((fit.channels(), fit.bitpix()), (3, 8));
    assert_eq!(fit.plane(0), Some(&[3., 4., 1., 2.][..]));
    assert_eq!(fit.plane(1), Some(&[18., 19., 16., 17.][..]));
    assert_eq!(fit.plane(2), Some(&[34., 35., 32., 33.][..]));
}

#[test]
fn netpbm_words_are_big_endian_and_keep_their_native_range() {
    let dir = tempfile::tempdir().unwrap();
    for maxval in [32767u16, 65535] {
        for (magic, channels) in [("P5", 1), ("P6", 3)] {
            let path = dir.path().join("input.pnm");
            let mut input = format!("{magic}\n1 2\n{maxval}\n").into_bytes();
            let raster = [0x0102_u16, 0x1020, 0x2345, 0x3040, 5, maxval];
            input.extend(raster[..channels * 2].iter().flat_map(|v| v.to_be_bytes()));
            fs::write(&path, input).unwrap();
            let fit = image_io::open(&path).unwrap();
            assert_eq!((fit.bitpix(), fit.channels()), (16, channels));
            for channel in 0..channels {
                assert_eq!(
                    fit.plane(channel),
                    Some(
                        &[
                            f64::from(raster[channels + channel]),
                            f64::from(raster[channel])
                        ][..]
                    )
                );
            }
            let out = dir.path().join("out.fit");
            fit.save(&out, true).unwrap();
            let saved = FitsImage::open(out).unwrap();
            assert_eq!(saved.bitpix(), 16);
            for channel in 0..channels {
                assert_eq!(saved.plane(channel), fit.plane(channel));
            }
        }
    }
}

#[test]
fn netpbm_rejects_truncation_bad_sample_and_unreasonable_dimensions() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("input.pnm");
    for (bytes, kind) in [
        (b"P6\n2 1\n255\n12345".as_slice(), ErrorKind::UnexpectedEof),
        (b"P5\n1 1\n32767\n\xff\xff", ErrorKind::InvalidData),
        (
            b"P5\n4294967295 4294967295\n65535\n",
            ErrorKind::InvalidData,
        ),
        (b"P2\n1 1\n255\n1\n", ErrorKind::Unsupported),
        (b"P5\n1 1\n10\n\x03", ErrorKind::Unsupported),
    ] {
        fs::write(&path, bytes).unwrap();
        assert_eq!(image_io::open(&path).unwrap_err().kind(), kind);
    }
}
