// SPDX-License-Identifier: GPL-3.0-or-later
use siril_core::{fits::FitsImage, fitseq::FitSeqWriter, script::Session, sequence::Sequence};
use std::{fs, io::Cursor, path::Path};

fn image(width: u32, height: u32, zero: bool) -> FitsImage {
    let mut bytes = Vec::new();
    for (key, value) in [("SIMPLE", "T".to_owned()), ("BITPIX", "-32".into()),
        ("NAXIS", "2".into()), ("NAXIS1", width.to_string()), ("NAXIS2", height.to_string()),
        ("OBJECT", "'Background regression'".into())] {
        bytes.extend(format!("{:<80}", format!("{key:<8}= {value:>20}")).bytes());
    }
    bytes.extend(format!("{:<80}", "END").bytes());
    bytes.resize(2880, b' ');
    for y in 0..height {
        for x in 0..width {
            let value = if zero { 0.0 } else { 0.15 + f64::from(x) * 0.0007 + f64::from(y) * 0.0003 };
            bytes.extend((value as f32).to_be_bytes());
        }
    }
    bytes.resize(bytes.len().div_ceil(2880) * 2880, 0);
    FitsImage::read(Cursor::new(bytes)).unwrap()
}

fn save(image: &FitsImage, directory: &Path, name: &str) {
    image.save(directory.join(name), true).unwrap();
}

#[test]
fn single_gradient_matches_fixed_native_pixels_and_preserves_metadata() {
    let dir = tempfile::tempdir().unwrap();
    save(&image(96, 80, false), dir.path(), "source.fit");
    let mut session = Session::new(dir.path()).unwrap();
    session.run(&b"load source.fit\nsubsky 1\nsave corrected.fit\n"[..], |_| {}).unwrap();
    let output = FitsImage::open(dir.path().join("corrected.fit")).unwrap();
    for (index, expected) in [(0, 0.19305451214313507), (95, 0.193134605884552),
        (3840, 0.19553016126155853), (7679, 0.19802403450012207)] {
        assert!((output.plane(0).unwrap()[index] - expected).abs() <= 1e-7);
    }
    assert_eq!(output.keyword("OBJECT"), Some("Background regression"));
}

#[test]
fn no_samples_keeps_single_image_and_does_not_abort_script() {
    let dir = tempfile::tempdir().unwrap();
    save(&image(96, 80, true), dir.path(), "source.fit");
    let mut session = Session::new(dir.path()).unwrap();
    let mut logs = Vec::new();
    session.run(&b"load source.fit\nsubsky 4\nsave unchanged.fit\n"[..], |message| logs.push(message.text().to_owned())).unwrap();
    assert!(logs.iter().any(|line| line.contains("There are not enough background samples.")));
    let output = FitsImage::open(dir.path().join("unchanged.fit")).unwrap();
    assert!(output.plane(0).unwrap().iter().all(|value| *value == 0.0));
}

#[test]
fn sequence_skips_failed_and_excluded_frames_and_preserves_current_image() {
    let dir = tempfile::tempdir().unwrap();
    let original = image(96, 80, false);
    save(&original, dir.path(), "source.fit");
    save(&image(96, 80, true), dir.path(), "light_1.fit");
    save(&original, dir.path(), "light_2.fit");
    save(&original, dir.path(), "light_3.fit");
    fs::write(dir.path().join("light_.seq"), "S 'light_' 1 3 2 0 0 3\nL 1\nI 1 1\nI 2 0\nI 3 1\n").unwrap();
    let mut session = Session::new(dir.path()).unwrap();
    let mut logs = Vec::new();
    session.run(&b"load source.fit\nseqsubsky light_ 1\n"[..], |message| logs.push(message.text().to_owned())).unwrap();
    assert!(!dir.path().join("bkg_light_1.fit").exists());
    assert!(!dir.path().join("bkg_light_2.fit").exists());
    let output = FitsImage::open(dir.path().join("bkg_light_3.fit")).unwrap();
    let values = output.plane(0).unwrap();
    let range = values.iter().copied().fold(f64::NEG_INFINITY, f64::max)
        - values.iter().copied().fold(f64::INFINITY, f64::min);
    assert!(range < 0.006);
    assert!(!dir.path().join("bkg_light_.seq").exists());
    assert_eq!(session.image().unwrap().plane(0), original.plane(0));
    assert!(logs.iter().any(|line| line.contains("with 1 images that failed")));
}

#[test]
fn all_failed_fitseq_retains_native_end_only_container() {
    let dir = tempfile::tempdir().unwrap();
    let mut writer = FitSeqWriter::create(dir.path().join("cube.fit")).unwrap();
    writer.write_frame(&image(96, 80, true)).unwrap();
    writer.finish().unwrap();
    Sequence::for_fitseq("cube", 1, 1).unwrap().save(dir.path().join("cube.seq"), true).unwrap();
    let mut session = Session::new(dir.path()).unwrap();
    session.command_line("seqsubsky cube 1", |_| {}).unwrap();
    let bytes = fs::read(dir.path().join("bkg_cube.fit")).unwrap();
    assert_eq!(bytes, [b"END".as_slice(), &[b' '; 2877]].concat());
}

#[test]
fn unsafe_native_dimensions_fail_without_output_or_input_changes() {
    for (width, height) in [(16, 80), (96, 8)] {
        for sequence in [false, true] {
            let dir = tempfile::tempdir().unwrap();
            save(&image(width, height, false), dir.path(), "small_1.fit");
            let before = fs::read(dir.path().join("small_1.fit")).unwrap();
            fs::write(dir.path().join("small_.seq"), "S 'small_' 1 1 1 0 0 3\nL 1\nI 1 1\n").unwrap();
            let mut session = Session::new(dir.path()).unwrap();
            session.command_line("load small_1.fit", |_| {}).unwrap();
            let command = if sequence { "seqsubsky small_ 1" } else { "subsky 1" };
            let error = session.command_line(command, |_| {}).unwrap_err();
            assert_eq!(error.kind(), std::io::ErrorKind::InvalidInput);
            assert!(error.to_string().contains("requires width >= 20 and height >= 12"));
            assert_eq!(fs::read(dir.path().join("small_1.fit")).unwrap(), before);
            assert!(!dir.path().join("bkg_small_1.fit").exists());
        }
    }
}

#[test]
fn failed_first_fitseq_frame_promotes_next_extension_to_primary() {
    let dir = tempfile::tempdir().unwrap();
    let mut writer = FitSeqWriter::create(dir.path().join("cube.fit")).unwrap();
    writer.write_frame(&image(96, 80, true)).unwrap();
    writer.write_frame(&image(96, 80, false)).unwrap();
    writer.finish().unwrap();
    Sequence::for_fitseq("cube", 2, 1).unwrap().save(dir.path().join("cube.seq"), true).unwrap();
    let mut session = Session::new(dir.path()).unwrap();
    session.command_line("seqsubsky cube 1", |_| {}).unwrap();
    let mut output = siril_core::fitseq::FitSeq::open(dir.path().join("bkg_cube.fit")).unwrap();
    assert_eq!(output.frame_count(), 1);
    let frame = output.read_frame(0).unwrap();
    assert_eq!((frame.width(), frame.height()), (96, 80));
    assert_eq!(frame.keyword("OBJECT"), Some("Background regression"));
    let values = frame.plane(0).unwrap();
    assert!(values.iter().copied().fold(f64::NEG_INFINITY, f64::max)
        - values.iter().copied().fold(f64::INFINITY, f64::min) < 0.006);
}
