// SPDX-License-Identifier: GPL-3.0-or-later
use siril_core::{fits::FitsImage, fitseq::{FitSeq, FitSeqWriter}, script::Session, sequence::Sequence, ser::{Ser, SerWriter}};
use std::{fs, io::Cursor, path::Path};

fn image(bitpix: i32, width: u32, height: u32, channels: usize, samples: &[f64]) -> FitsImage {
    let mut cards = vec![("SIMPLE", "T".to_owned()), ("BITPIX", bitpix.to_string()),
        ("NAXIS", if channels == 1 { "2" } else { "3" }.into()),
        ("NAXIS1", width.to_string()), ("NAXIS2", height.to_string())];
    if channels == 3 { cards.push(("NAXIS3", "3".into())); }
    if bitpix == 16 { cards.extend([("BSCALE", "1".into()), ("BZERO", "32768".into())]); }
    cards.push(("OBJECT", "'Tone regression'".into()));
    let mut bytes = Vec::new();
    for (key, value) in cards { bytes.extend(format!("{:<80}", format!("{key:<8}= {value:>20}")).bytes()); }
    bytes.extend(format!("{:<80}", "END").bytes());
    bytes.resize(2880, b' ');
    for &value in samples {
        match bitpix {
            16 => bytes.extend(((value as i32 - 32768) as i16).to_be_bytes()),
            -32 => bytes.extend((value as f32).to_be_bytes()),
            _ => unreachable!(),
        }
    }
    bytes.resize(bytes.len().div_ceil(2880) * 2880, 0);
    FitsImage::read(Cursor::new(bytes)).unwrap()
}

fn opened(directory: &Path, name: &str) -> FitsImage {
    FitsImage::open(directory.join(name)).unwrap()
}

#[test]
fn seqmtf_keeps_sparse_selection_sources_and_current_image_and_can_overwrite() {
    let dir = tempfile::tempdir().unwrap();
    let pixels = [0.0, 0.25, 0.5, 1.0];
    for number in [7, 9, 12] {
        image(-32, 4, 1, 1, &pixels).save(dir.path().join(format!("light_{number:04}.fit")), false).unwrap();
    }
    fs::write(dir.path().join("light_.seq"), "S 'light_' 7 3 2 4 0 3\nL 1\nI 7 1\nI 9 0\nI 12 1\n").unwrap();
    let original = fs::read(dir.path().join("light_0007.fit")).unwrap();
    let mut session = Session::new(dir.path()).unwrap();
    session.run(&b"load light_0007.fit\nseqmtf light_ 0 0.25 1\nsave preserved\n"[..], |_| {}).unwrap();
    assert_eq!(opened(dir.path(), "preserved.fit").samples(), &pixels);
    for number in [7, 12] {
        assert_eq!(opened(dir.path(), &format!("mtf_light_{number:04}.fit")).samples(), &[0.0, 0.5, 0.75, 1.0]);
    }
    assert!(!dir.path().join("mtf_light_0009.fit").exists());
    let derived = Sequence::open(dir.path().join("mtf_light_.seq")).unwrap();
    assert_eq!(derived.frames().iter().map(|f| f.number()).collect::<Vec<_>>(), [7, 12]);
    session.run(&b"seqmtf light_ 0 0.5 1 -ignored\n"[..], |_| {}).unwrap();
    assert_eq!(opened(dir.path(), "mtf_light_0007.fit").samples(), &pixels);
    fs::create_dir(dir.path().join("out")).unwrap();
    session.run(&b"seqmtf light_ 0 0.25 1 -prefix=out/\n"[..], |_| {}).unwrap();
    assert_eq!(opened(dir.path(), "out/light_0007.fit").samples(), &[0.0, 0.5, 0.75, 1.0]);
    assert_eq!(fs::read(dir.path().join("light_0007.fit")).unwrap(), original);
    assert!(session.run(&b"seqmtf light_ 0 0.5 1 -prefix=\n"[..], |_| {}).unwrap_err().to_string().contains("Missing argument"));
}

#[test]
fn seqmtf_compacts_selected_fitseq_and_ser_frames_without_changing_pixels() {
    let dir = tempfile::tempdir().unwrap();
    let mut fits = FitSeqWriter::create(dir.path().join("cube.fit")).unwrap();
    let mut ser = SerWriter::create(dir.path().join("video.ser")).unwrap();
    for value in [1000.0, 5000.0, 9000.0] {
        let frame = image(16, 2, 2, 1, &[value; 4]);
        fits.write_frame(&frame).unwrap();
        ser.write_frame(&frame).unwrap();
    }
    fits.finish().unwrap();
    ser.finish().unwrap();
    let mut cube = Sequence::for_fitseq("cube", 3, 1).unwrap();
    let mut video = Sequence::for_ser("video", 3, 1).unwrap();
    cube.set_included(1, false).unwrap();
    video.set_included(1, false).unwrap();
    cube.save(dir.path().join("cube.seq"), false).unwrap();
    video.save(dir.path().join("video.seq"), false).unwrap();
    let mut session = Session::new(dir.path()).unwrap();
    session.run(&b"seqmtf cube 0 0.5 1\nseqmtf video 0 0.5 1\n"[..], |_| {}).unwrap();
    let mut fits = FitSeq::open(dir.path().join("mtf_cube.fit")).unwrap();
    let mut ser = Ser::open(dir.path().join("mtf_video.ser")).unwrap();
    assert_eq!(fits.frame_count(), 2);
    assert_eq!(ser.frame_count(), 2);
    for (index, value) in [1000.0, 9000.0].into_iter().enumerate() {
        assert_eq!(fits.read_frame(index).unwrap().samples(), &[value; 4]);
        assert_eq!(ser.frame(index as u32).unwrap().samples(), &[value; 4]);
    }
}

#[test]
fn ddp_interactive_promotion_negative_coefficient_and_native_noops_are_preserved() {
    let dir = tempfile::tempdir().unwrap();
    image(16, 2, 2, 1, &[65535.0; 4]).save(dir.path().join("source.fit"), false).unwrap();
    let mut session = Session::new(dir.path()).unwrap();
    for (coefficient, expected) in [(1.5, 0.75), (-2.0, -1.0), (0.0, 0.0)] {
        session.command_line("load source.fit", |_| {}).unwrap();
        session.command_line(&format!("ddp 65535 {coefficient} 1"), |_| {}).unwrap();
        session.command_line("save result", |_| {}).unwrap();
        let result = opened(dir.path(), "result.fit");
        assert_eq!(result.bitpix(), -32);
        assert_eq!(result.samples(), &[expected; 4]);
    }
    for command in ["ddp 65536 1 1", "ddp -1 1 1", "ddp 100 1 0", "ddp 100 1 -1"] {
        session.command_line("load source.fit", |_| {}).unwrap();
        session.command_line(command, |_| {}).unwrap();
        session.command_line("save unchanged", |_| {}).unwrap();
        let unchanged = opened(dir.path(), "unchanged.fit");
        assert_eq!(unchanged.bitpix(), 16);
        assert_eq!(unchanged.samples(), &[65535.0; 4]);
    }
    assert!(session.run(&b"ddp 65535 1 1\n"[..], |_| {}).is_err());
}

#[test]
fn linear_match_script_resolves_reference_and_mismatch_is_a_logged_noop() {
    let dir = tempfile::tempdir().unwrap();
    let target = [1000.0, 2000.0, 3000.0, 4000.0];
    let reference = [3000.0, 5000.0, 7000.0, 9000.0];
    image(16, 2, 2, 1, &target).save(dir.path().join("source.fit"), false).unwrap();
    image(16, 2, 2, 1, &reference).save(dir.path().join("reference.fit"), false).unwrap();
    image(16, 1, 4, 1, &reference).save(dir.path().join("mismatch.fit"), false).unwrap();
    let mut session = Session::new(dir.path()).unwrap();
    session.run(&b"load source.fit\nlinear_match reference 0 1\nsave matched\n"[..], |_| {}).unwrap();
    assert_eq!(opened(dir.path(), "matched.fit").samples(), &reference);
    let mut log = Vec::new();
    session.run(&b"load source.fit\nlinear_match mismatch 0 1\nsave unchanged\n"[..], |message| log.push(message.text().to_owned())).unwrap();
    assert_eq!(opened(dir.path(), "unchanged.fit").samples(), &target);
    assert!(log.iter().any(|line| line == "Images must have same dimensions."));
}

#[test]
fn linear_match_float_target_forces_word_reference_to_float_before_fitting() {
    let dir = tempfile::tempdir().unwrap();
    image(-32, 4, 1, 1, &[0.0, 0.25, 0.5, 0.75]).save(dir.path().join("source.fit"), false).unwrap();
    let reference = [8192.0, 16384.0, 24576.0, 32768.0];
    image(16, 4, 1, 1, &reference).save(dir.path().join("reference.fit"), false).unwrap();
    let mut session = Session::new(dir.path()).unwrap();
    session.run(&b"load source.fit\nlinear_match reference.fit 0 1\nsave matched\n"[..], |_| {}).unwrap();
    let expected: Vec<_> = reference.iter().map(|&v| f64::from(v as f32 * 0.000015259022_f32)).collect();
    assert_eq!(opened(dir.path(), "matched.fit").samples(), expected);
}
