// SPDX-License-Identifier: GPL-3.0-or-later
use siril_core::{fits::FitsImage, fitseq::{FitSeq, FitSeqWriter}, script::Session, sequence::Sequence, ser::{Ser, SerWriter}};
use std::{fs, io::ErrorKind, path::Path};

fn frame(path: &Path, value: f64) {
    let mut image = FitsImage::new_float(9, 9, 1).unwrap();
    image.samples_mut().fill(f64::from(value as f32));
    image.samples_mut()[40] = 0.875;
    image.save(path, false).unwrap();
}

fn word_image() -> FitsImage {
    let mut bytes = Vec::new();
    for (key, value) in [("SIMPLE", "T"), ("BITPIX", "16"), ("NAXIS", "2"),
                         ("NAXIS1", "9"), ("NAXIS2", "9"), ("BSCALE", "1"), ("BZERO", "32768")] {
        bytes.extend(format!("{:<80}", format!("{key:<8}= {value:>20}")).bytes());
    }
    bytes.extend(format!("{:<80}", "END").bytes());
    bytes.resize(2880, b' ');
    for index in 0..81 {
        let value = if index == 40 { 60000_i32 } else { 1000_i32 };
        bytes.extend(((value - 32768) as i16).to_be_bytes());
    }
    bytes.resize(5760, 0);
    FitsImage::read(std::io::Cursor::new(bytes)).unwrap()
}

fn regular(dir: &Path) {
    fs::write(dir.join("light_.seq"), "S 'light_' 7 3 2 4 0 3\nL 1\nI 7 1\nI 9 0\nI 12 1\n").unwrap();
    for (number, value) in [(7, 0.125), (9, 0.25), (12, 0.375)] {
        frame(&dir.join(format!("light_{number:04}.fit")), value);
    }
    fs::write(dir.join("defects.lst"), "P 4 4 H\n").unwrap();
}

#[test]
fn selection_persists_indices_and_clears_an_excluded_reference() {
    let dir = tempfile::tempdir().unwrap();
    regular(dir.path());
    let path = dir.path().join("light_.seq");
    let mut session = Session::new(dir.path()).unwrap();
    assert!(session.command_line("unselect 0 1", |_| {}).is_err());
    session.command_line("load light_.seq", |_| {}).unwrap();
    session.command_line("unselect 0 1000", |_| {}).unwrap();
    let seq = Sequence::open(&path).unwrap();
    assert_eq!(seq.included_count(), 0);
    assert_eq!(seq.reference(), None);
    session.command_line("select 1 1", |_| {}).unwrap();
    let seq = Sequence::open(&path).unwrap();
    assert_eq!(seq.frames().iter().map(|f| (f.number(), f.included())).collect::<Vec<_>>(),
               [(7, false), (9, true), (12, false)]);
    let before = fs::read(&path).unwrap();
    assert!(session.command_line("select 3 4", |_| {}).is_err());
    assert_eq!(fs::read(&path).unwrap(), before);
    assert!(session.run(&b"select 0 1\n"[..], |_| {}).is_err());
    session.command_line("close", |_| {}).unwrap();
    assert!(session.command_line("select 0 1", |_| {}).is_err());
}

#[test]
fn sequence_cosme_preserves_sparse_numbers_and_leaves_excluded_sources_untouched() {
    let dir = tempfile::tempdir().unwrap();
    regular(dir.path());
    let source = dir.path().join("light_0007.fit");
    let original = fs::read(&source).unwrap();
    let mut session = Session::new(dir.path()).unwrap();
    session.run(&b"seqcosme light_ defects\n"[..], |_| {}).unwrap();
    let seq = Sequence::open(dir.path().join("cosme_light_.seq")).unwrap();
    assert_eq!(seq.frames().iter().map(|f| f.number()).collect::<Vec<_>>(), [7, 12]);
    for (number, value) in [(7, 0.125_f32), (12, 0.375_f32)] {
        let result = FitsImage::open(dir.path().join(format!("cosme_light_{number:04}.fit"))).unwrap();
        assert_eq!(result.plane(0).unwrap(), &[f64::from(value); 81]);
    }
    assert!(!dir.path().join("cosme_light_0009.fit").exists());
    assert_eq!(fs::read(&source).unwrap(), original);
    assert_eq!(FitsImage::open(dir.path().join("light_0009.fit")).unwrap().samples()[40], 0.875);
    assert!(session.run(&b"seqcosme light_ defects\n"[..], |_| {}).is_err());
    assert_eq!(fs::read(&source).unwrap(), original);
}

#[test]
fn failed_sequence_cosme_removes_only_its_outputs() {
    let dir = tempfile::tempdir().unwrap();
    regular(dir.path());
    let collision = dir.path().join("x_light_0012.fit");
    fs::write(&collision, b"existing output").unwrap();
    let mut session = Session::new(dir.path()).unwrap();
    let error = session.run(&b"seqcosme light_ defects -prefix=x_\n"[..], |_| {}).unwrap_err();
    assert_eq!(error.kind(), ErrorKind::AlreadyExists);
    assert!(!dir.path().join("x_light_0007.fit").exists());
    assert!(!dir.path().join("x_light_.seq").exists());
    assert_eq!(fs::read(collision).unwrap(), b"existing output");
    assert!(session.run(&b"seqcosme light_ defects -prefix=../\n"[..], |_| {}).is_err());
}

#[test]
fn sequence_cosme_reads_and_writes_both_container_types() {
    let dir = tempfile::tempdir().unwrap();
    frame(&dir.path().join("single.fit"), 0.125);
    let image = FitsImage::open(dir.path().join("single.fit")).unwrap();
    fs::write(dir.path().join("defects.lst"), "P 4 4 H\n").unwrap();
    let mut fits = FitSeqWriter::create(dir.path().join("cube.fit")).unwrap();
    fits.write_frame(&image).unwrap();
    fits.write_frame(&image).unwrap();
    fits.finish().unwrap();
    Sequence::for_fitseq("cube", 2, 1).unwrap().save(dir.path().join("cube.seq"), false).unwrap();
    let mut ser = SerWriter::create(dir.path().join("video.ser")).unwrap();
    let ser_image = word_image();
    ser.write_frame(&ser_image).unwrap();
    ser.write_frame(&ser_image).unwrap();
    ser.finish().unwrap();
    let mut session = Session::new(dir.path()).unwrap();
    session.run(&b"seqcosme cube defects\nseqcosme video.ser defects\n"[..], |_| {}).unwrap();
    let mut fits = FitSeq::open(dir.path().join("cosme_cube.fit")).unwrap();
    assert_eq!(fits.frame_count(), 2);
    assert_eq!(fits.read_frame(1).unwrap().samples(), &[0.125; 81]);
    let mut ser = Ser::open(dir.path().join("cosme_video.ser")).unwrap();
    assert_eq!(ser.frame_count(), 2);
    let repaired = ser.frame(1).unwrap();
    assert_eq!(repaired.samples(), &[1000.0; 81]);
    assert!(Sequence::open(dir.path().join("cosme_cube.seq")).is_ok());
    assert!(Sequence::open(dir.path().join("cosme_video.seq")).is_ok());
}

#[test]
fn stackall_stacks_each_sequence_and_continues_after_an_invalid_one() {
    let dir = tempfile::tempdir().unwrap();
    for (name, values) in [("a_", [0.1, 0.2]), ("b_", [0.3, 0.4])] {
        for (i, value) in values.into_iter().enumerate() {
            let mut image = FitsImage::new_float(2, 2, 1).unwrap();
            image.samples_mut().fill(f64::from(value as f32));
            image.save(dir.path().join(format!("{name}{}.fit", i + 1)), false).unwrap();
        }
        fs::write(dir.path().join(format!("{name}.seq")),
            format!("S '{name}' 1 2 2 0 -1 3\nL 1\nI 1 1\nI 2 1\n")).unwrap();
    }
    fs::write(dir.path().join("bad.seq"), "invalid sequence").unwrap();
    let mut session = Session::new(dir.path()).unwrap();
    let mut logs = Vec::new();
    session.run(&b"stackall max\n"[..], |m| logs.push(m.text().to_owned())).unwrap();
    // Siril's min/max stacking deliberately excludes source sample zero.
    assert_eq!(FitsImage::open(dir.path().join("a_stacked.fit")).unwrap().samples(),
               &[0.0, f64::from(0.2_f32), f64::from(0.2_f32), f64::from(0.2_f32)]);
    assert_eq!(FitsImage::open(dir.path().join("b_stacked.fit")).unwrap().samples(),
               &[0.0, f64::from(0.4_f32), f64::from(0.4_f32), f64::from(0.4_f32)]);
    assert!(logs.iter().any(|s| s == "Stacked 2 sequences successfully."));
    assert!(logs.iter().any(|s| s.starts_with("Could not stack sequence bad.seq:")));
}

#[test]
fn setfindstar_parameters_change_detection_and_validate_native_bounds() {
    let dir = tempfile::tempdir().unwrap();
    let mut image = FitsImage::new_float(64, 64, 1).unwrap();
    for y in 0..64 {
        for x in 0..64 {
            let distance = (x as f64 - 30.0).powi(2) + (y as f64 - 31.0).powi(2);
            image.samples_mut()[y * 64 + x] = f64::from((0.1 + ((x * 13 + y * 7) % 9) as f64 * 0.001
                + 0.6 * (-distance / 12.0).exp()) as f32);
        }
    }
    image.save(dir.path().join("star.fit"), false).unwrap();
    let mut session = Session::new(dir.path()).unwrap();
    session.command_line("load star.fit", |_| {}).unwrap();
    session.command_line("setfindstar 100000000 0.5", |_| {}).unwrap();
    let mut logs = Vec::new();
    session.command_line("findstar", |m| logs.push(m.text().to_owned())).unwrap();
    assert!(logs.iter().any(|s| s == "Found 0 stars in image"));
    session.command_line("setfindstar 0.05 0", |_| {}).unwrap();
    logs.clear();
    session.command_line("findstar", |m| logs.push(m.text().to_owned())).unwrap();
    assert!(logs.iter().any(|s| s == "Found 1 stars in image"), "{logs:?}");
    session.command_line("setfindstar 5 0.9", |_| {}).unwrap();
    for command in ["setfindstar 0.049 0.5", "setfindstar 5 0.91", "setfindstar 5 -0.1", "setfindstar NaN 0.5"] {
        assert!(session.command_line(command, |_| {}).is_err(), "{command}");
    }
}
