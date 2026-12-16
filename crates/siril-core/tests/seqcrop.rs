// SPDX-License-Identifier: GPL-3.0-or-later
use siril_core::{fits::FitsImage, fitseq::{FitSeq, FitSeqWriter}, script::Session,
    sequence::Sequence, ser::{Ser, SerWriter}};
use std::{fs, io::Cursor, path::Path};

fn image(bitpix: i32, frame: usize, channels: usize, extra: &[(&str, &str)]) -> FitsImage {
    let mut cards = vec![("SIMPLE", "T".to_owned()), ("BITPIX", bitpix.to_string()),
        ("NAXIS", if channels == 1 { "2" } else { "3" }.into()),
        ("NAXIS1", "17".into()), ("NAXIS2", "19".into()),
        ("OBJECT", "'Crop regression'".into())];
    if channels == 3 { cards.push(("NAXIS3", "3".into())); }
    if bitpix == 16 { cards.extend([("BSCALE", "1".into()), ("BZERO", "32768".into())]); }
    cards.extend(extra.iter().map(|&(key, value)| (key, value.to_owned())));
    let mut bytes = Vec::new();
    for (key, value) in cards { bytes.extend(format!("{:<80}", format!("{key:<8}= {value:>20}")).bytes()); }
    bytes.extend(format!("{:<80}", "END").bytes());
    bytes.resize(2880, b' ');
    for i in 0..17 * 19 * channels {
        let value = 1000 + frame * 100 + i;
        match bitpix {
            8 => bytes.push((value % 251) as u8),
            16 => bytes.extend(((value as i32 - 32768) as i16).to_be_bytes()),
            -32 => bytes.extend((value as f32 / 100.0).to_be_bytes()),
            _ => unreachable!(),
        }
    }
    bytes.resize(bytes.len().div_ceil(2880) * 2880, 0);
    FitsImage::read(Cursor::new(bytes)).unwrap()
}

fn expected(source: &FitsImage, layer: usize, x: usize, y: usize, w: usize, h: usize) -> Vec<f64> {
    let first = source.height() as usize - y - h;
    let data = source.plane(layer).unwrap();
    (first..first + h).flat_map(|row| data[row * 17 + x..row * 17 + x + w].iter().copied()).collect()
}

fn regular(path: &Path, frames: &[FitsImage]) {
    fs::write(path.join("light_.seq"), format!("S 'light_' 7 3 2 0 0 3\nL {}\nI 7 1\nI 9 0\nI 12 1\n", frames[0].channels())).unwrap();
    for (number, frame) in [7, 9, 12].into_iter().zip(frames) {
        frame.save(path.join(format!("light_{number}.fit")), true).unwrap();
    }
}

#[test]
fn crop_preserves_sparse_pixels_sources_current_image_and_selection_in_all_containers() {
    for container in ["regular", "fitseq", "ser"] {
        for (bitpix, channels) in [(8, 1), (16, 3), (-32, 1)] {
            if container == "ser" && bitpix < 0 { continue; }
            let dir = tempfile::tempdir().unwrap();
            let frames: Vec<_> = (0..3).map(|i| image(bitpix, i, channels, &[])).collect();
            let name = match container {
                "regular" => { regular(dir.path(), &frames); "light_" }
                "fitseq" => {
                    let mut writer = FitSeqWriter::create(dir.path().join("cube.fit")).unwrap();
                    for frame in &frames { writer.write_frame(frame).unwrap(); }
                    writer.finish().unwrap();
                    let mut sequence = Sequence::for_fitseq("cube", 3, channels).unwrap();
                    sequence.set_included(1, false).unwrap();
                    sequence.save(dir.path().join("cube.seq"), true).unwrap();
                    "cube"
                }
                _ => {
                    let mut writer = SerWriter::create(dir.path().join("movie.ser")).unwrap();
                    for frame in &frames { writer.write_frame(frame).unwrap(); }
                    writer.finish().unwrap();
                    let mut sequence = Sequence::for_ser("movie", 3, channels).unwrap();
                    sequence.set_included(1, false).unwrap();
                    sequence.save(dir.path().join("movie.seq"), true).unwrap();
                    "movie"
                }
            };
            let current = image(16, 9, 1, &[]);
            current.save(dir.path().join("current.fit"), true).unwrap();
            let snapshots: Vec<_> = fs::read_dir(dir.path()).unwrap().map(|entry| {
                let path = entry.unwrap().path(); let data = fs::read(&path).unwrap(); (path, data)
            }).collect();
            let mut session = Session::new(dir.path()).unwrap();
            session.command_line("load current.fit", |_| {}).unwrap();
            session.command_line("boxselect 1 1 1 1", |_| {}).unwrap();
            session.command_line(&format!("seqcrop {name} 2 4 5 7"), |_| {}).unwrap();
            assert_eq!(session.image().unwrap().plane(0), current.plane(0));
            for (path, data) in snapshots { assert_eq!(fs::read(path).unwrap(), data); }
            let outputs = match container {
                "regular" => {
                    assert!(!dir.path().join("cropped_light_9.fit").exists());
                    [7, 12].into_iter().map(|i| FitsImage::open(dir.path().join(format!("cropped_light_{i}.fit"))).unwrap()).collect::<Vec<_>>()
                }
                "fitseq" => {
                    let mut sequence = FitSeq::open(dir.path().join("cropped_cube.fit")).unwrap();
                    assert_eq!(sequence.frame_count(), 2);
                    (0..2).map(|i| sequence.read_frame(i).unwrap()).collect()
                }
                _ => {
                    let mut sequence = Ser::open(dir.path().join("cropped_movie.ser")).unwrap();
                    assert_eq!(sequence.frame_count(), 2);
                    (0..2).map(|i| sequence.frame(i).unwrap()).collect()
                }
            };
            for (output, original) in outputs.iter().zip([&frames[0], &frames[2]]) {
                assert_eq!((output.width(), output.height(), output.channels()), (5, 7, channels));
                for layer in 0..channels { assert_eq!(output.plane(layer).unwrap(), expected(original, layer, 2, 4, 5, 7)); }
            }
            assert!(!dir.path().join(format!("cropped_{name}.seq")).exists());
            if container == "ser" {
                session.command_line("seqcrop cropped_movie 1 2 3 4", |_| {}).unwrap();
                let descriptor = Sequence::open(dir.path().join("cropped_movie.seq")).unwrap();
                assert_eq!(descriptor.frames().len(), 2);
                let mut chained = Ser::open(dir.path().join("cropped_cropped_movie.ser")).unwrap();
                assert_eq!(chained.frame_count(), 2);
                for (i, original) in [&frames[0], &frames[2]].into_iter().enumerate() {
                    let output = chained.frame(i as u32).unwrap();
                    assert_eq!((output.width(), output.height()), (3, 4));
                    for layer in 0..channels {
                        assert_eq!(output.plane(layer).unwrap(), expected(original, layer, 3, 6, 3, 4));
                    }
                }
            }
            session.command_line("crop", |_| {}).unwrap();
            assert_eq!(session.image().unwrap().plane(0).unwrap(), expected(&current, 0, 1, 1, 1, 1));
        }
    }
}

#[test]
fn raw_width_validation_precedes_prefix_and_safe_coordinate_wrapping_is_preserved() {
    let dir = tempfile::tempdir().unwrap();
    let frames: Vec<_> = (0..3).map(|i| image(16, i, 1, &[])).collect();
    regular(dir.path(), &frames);
    let mut session = Session::new(dir.path()).unwrap();
    let error = session.command_line("seqcrop light_ 0 0 4294967297 1 -prefix=", |_| {}).unwrap_err();
    assert!(error.to_string().contains("must be less than 17 and 19"));
    for args in ["15 0 5 7", "0 18 5 7", "-1 0 5 7", "2147483648 0 5 7"] {
        let error = session.command_line(&format!("seqcrop light_ {args}"), |_| {}).unwrap_err();
        assert_eq!(error.to_string(), "Crop: selection is outside the image bounds");
    }
    assert!(!dir.path().join("cropped_light_7.fit").exists());
    session.command_line("seqcrop light_ 4294967298 -4294967296 5 7 -prefix=wrap_ ignored", |_| {}).unwrap();
    let output = FitsImage::open(dir.path().join("wrap_light_7.fit")).unwrap();
    assert_eq!(output.plane(0).unwrap(), expected(&frames[0], 0, 2, 0, 5, 7));
}

#[test]
fn celestial_crop_preserves_native_crpix_shift_including_full_frame_offset() {
    let dir = tempfile::tempdir().unwrap();
    let wcs = [("CTYPE1", "'RA---TAN'"), ("CTYPE2", "'DEC--TAN'"),
        ("CUNIT1", "'deg'"), ("CUNIT2", "'deg'"), ("EQUINOX", "2000"),
        ("CRPIX1", "8.5"), ("CRPIX2", "10"), ("CRVAL1", "359.99"), ("CRVAL2", "70"),
        ("CD1_1", "-0.01"), ("CD1_2", "0.002"), ("CD2_1", "0.003"), ("CD2_2", "0.01")];
    let frames: Vec<_> = (0..3).map(|i| image(-32, i, 1, &wcs)).collect();
    regular(dir.path(), &frames);
    let mut session = Session::new(dir.path()).unwrap();
    session.command_line("seqcrop light_ 2 4 5 7", |_| {}).unwrap();
    let output = FitsImage::open(dir.path().join("cropped_light_7.fit")).unwrap();
    assert_eq!(output.keyword("CRPIX1").unwrap().parse::<f64>().unwrap(), 6.5);
    assert_eq!(output.keyword("CRPIX2").unwrap().parse::<f64>().unwrap(), 3.0);
    assert_eq!(output.keyword("OBJECT"), Some("Crop regression"));
    assert_eq!(output.plane(0).unwrap(), expected(&frames[0], 0, 2, 4, 5, 7));
    session.command_line("seqcrop light_ 0 0 17 19 -prefix=full_", |_| {}).unwrap();
    let full = FitsImage::open(dir.path().join("full_light_7.fit")).unwrap();
    assert_eq!(full.keyword("CRPIX2").unwrap().parse::<f64>().unwrap(), 11.0);
    assert_eq!(full.plane(0), frames[0].plane(0));
}
