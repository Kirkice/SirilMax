// SPDX-License-Identifier: GPL-3.0-or-later

use siril_core::{fits::FitsImage, script::Session};
use std::fs;

fn byte_fits(pixels: &[u8]) -> Vec<u8> {
    let mut bytes = Vec::new();
    for (key, value) in [
        ("SIMPLE", "T".into()),
        ("BITPIX", "8".into()),
        ("NAXIS", "2".into()),
        ("NAXIS1", pixels.len().to_string()),
        ("NAXIS2", "1".into()),
    ] {
        bytes.extend(format!("{:<80}", format!("{key:<8}= {value:>20}")).bytes());
    }
    bytes.extend(format!("{:<80}", "END").bytes());
    bytes.resize(2880, b' ');
    bytes.extend(pixels);
    bytes.resize(5760, 0);
    bytes
}

#[test]
fn script_stack_and_save_respect_working_directory_and_filters() {
    let dir = tempfile::tempdir().unwrap();
    let frames = dir.path().join("two frames");
    fs::create_dir(&frames).unwrap();
    fs::write(
        frames.join("lights_.seq"),
        "S lights_ 1 3 2 0 0 3\nL 1\nI 1 1\nI 2 1\nI 3 0\n",
    )
    .unwrap();
    fs::write(frames.join("lights_1.fit"), byte_fits(&[2, 7])).unwrap();
    fs::write(frames.join("lights_2.fit"), byte_fits(&[3, 8])).unwrap();
    let mut session = Session::new(dir.path()).unwrap();
    let mut logs = vec![];
    session.run(&b"# synthetic test\r\nrequires 0.99.11\r\ncd 'two frames'\r\nSTACK lights_ sum -filter-included\r\nsave \"another copy\"\r\nclose\r\n"[..], |msg| logs.push(msg.to_owned())).unwrap();
    assert!(session.image().is_none());
    assert!(logs.iter().any(|line| line == "Integration of 2 images"));
    for name in ["lights_stacked.fit", "another copy.fit"] {
        assert_eq!(
            FitsImage::open(frames.join(name)).unwrap().plane(0),
            Some(&[5., 15.][..])
        );
    }
    session
        .run(&b"cd 'two frames'\nload 'lights_stacked.fit'\n"[..], |_| {})
        .unwrap();
    assert!(session.take_image().is_some());
}

#[test]
fn preprocess_then_stack_outputs_a_new_sequence_without_touching_source_files() {
    let dir = tempfile::tempdir().unwrap();
    let frames = dir.path();
    let one = byte_fits(&[32, 96]);
    fs::write(
        frames.join("lights_.seq"),
        "S lights_ 1 2 2 0 -1 3\nL 1\nI 1 1\nI 5 1\n",
    )
    .unwrap();
    fs::write(frames.join("lights_1.fit"), &one).unwrap();
    fs::write(frames.join("lights_5.fit"), byte_fits(&[32, 96])).unwrap();
    fs::write(frames.join("bias.fit"), byte_fits(&[16, 32])).unwrap();
    let mut session = Session::new(frames).unwrap();
    let script = b"preprocess lights_ -bias=bias -prefix=cal_\nstack cal_lights_ sum\n";
    session.run(&script[..], |_| {}).unwrap();
    assert_eq!(fs::read(frames.join("lights_1.fit")).unwrap(), one);
    assert!(frames.join("cal_lights_5.fit").is_file());
    assert!(frames.join("cal_lights_.seq").is_file());
    assert!(
        (FitsImage::open(frames.join("cal_lights_stacked.fit"))
            .unwrap()
            .plane(0)
            .unwrap()[0]
            - 0.25)
            .abs()
            < 1e-6
    );
    assert!(
        session
            .run(&script[..], |_| {})
            .unwrap_err()
            .to_string()
            .contains("already exists")
    );
}

#[test]
fn convert_naturally_orders_fits_and_resolves_the_sequence_basename() {
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("inputs");
    fs::create_dir(&source).unwrap();
    let first = byte_fits(&[20, 21]);
    let second = byte_fits(&[30, 31]);
    fs::write(source.join("capture10.fit"), &second).unwrap();
    fs::write(source.join("capture2.fit"), &first).unwrap();
    let script =
        b"cd inputs\nconvert bias -start=7 -out=../process\ncd ../process\nstack bias sum\n";
    Session::new(dir.path())
        .unwrap()
        .run(&script[..], |_| {})
        .unwrap();
    let out = dir.path().join("process");
    assert_eq!(fs::read(out.join("bias_00007.fit")).unwrap(), first);
    assert_eq!(fs::read(out.join("bias_00008.fit")).unwrap(), second);
    let result = FitsImage::open(out.join("bias_stacked.fit")).unwrap();
    assert_eq!(result.plane(0).unwrap(), &[50.0, 52.0]);
}

#[test]
fn unknown_commands_and_newer_versions_fail_at_their_own_line() {
    let dir = tempfile::tempdir().unwrap();
    let mut session = Session::new(dir.path()).unwrap();
    for (script, expected) in [
        ("# script\nrequires 1.2.0\n", "Error in line 2"),
        ("# script\n\nnot_a_siril_command\n", "Error in line 3"),
        ("cd \"unclosed\n", "unterminated quoted argument"),
    ] {
        let error = session
            .run(script.as_bytes(), |_| {})
            .unwrap_err()
            .to_string();
        assert!(error.contains(expected), "{error}");
    }
}
