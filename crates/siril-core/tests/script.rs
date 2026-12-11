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
    session.run(&b"# synthetic test\r\nrequires 0.99.11\r\ncd 'two frames'\r\nSTACK lights_ sum -filter-included\r\nsave \"another copy\"\r\nclose\r\n"[..], |msg| logs.push(msg.text().to_owned())).unwrap();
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
        ("# script\nrequires 1.2.0\n", "Error in line 2: 'requires'."),
        ("# script\n\nnot_a_siril_command\n", "Error in line 3: 'not_a_siril_command'."),
        ("cd \"unclosed\n", "unterminated quoted argument"),
    ] {
        let mut logs = Vec::new();
        let error = session
            .run(script.as_bytes(), |msg| logs.push(msg.text().to_owned()))
            .unwrap_err()
            .to_string();
        assert!(
            logs.iter()
                .chain(std::iter::once(&error))
                .any(|line| line.contains(expected)),
            "{logs:?} {error}"
        );
    }
}

#[test]
fn interactive_and_session_commands_work_end_to_end() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("a.fit"), byte_fits(&[10, 40])).unwrap();
    fs::write(dir.path().join("b.fit"), byte_fits(&[25, 15])).unwrap();
    fs::write(
        dir.path().join("seq_.seq"),
        "S 'seq_' 1 2 2 0 -1 3\nL 1\nI 1 1\nI 2 0\n",
    )
    .unwrap();
    fs::write(dir.path().join("seq_1.fit"), byte_fits(&[10, 40])).unwrap();
    fs::write(dir.path().join("seq_2.fit"), byte_fits(&[25, 15])).unwrap();

    let mut session = Session::new(dir.path()).unwrap();
    let script = "\
setext fits
setcpu 1
setmem 0.5
setref seq_ 2
load a.fit
addmax b.fit
save max_out
boxselect 1 0 1 1
crop
save cropped
new 3 2 3
save blank_rgb
";
    for line in script.lines() {
        session.command_line(line, |_| {}).unwrap();
    }

    let max_img = FitsImage::open(dir.path().join("max_out.fits")).unwrap();
    assert_eq!(max_img.plane(0).unwrap(), &[25.0, 40.0]);
    let cropped = FitsImage::open(dir.path().join("cropped.fits")).unwrap();
    assert_eq!((cropped.width(), cropped.height()), (1, 1));
    assert_eq!(cropped.plane(0).unwrap(), &[40.0]);
    let blank = FitsImage::open(dir.path().join("blank_rgb.fits")).unwrap();
    assert_eq!((blank.width(), blank.height(), blank.channels()), (3, 2, 3));
    assert!(blank.plane(0).unwrap().iter().all(|&v| v == 0.0));

    let seq = siril_core::sequence::Sequence::open(dir.path().join("seq_.seq")).unwrap();
    assert_eq!(seq.reference(), Some(1));
    assert!(seq.frames()[1].included());
}

fn u16_fits_2x2(pixels: &[u16; 4], offset: i32) -> Vec<u8> {
    let mut bytes = Vec::new();
    for (key, value) in [
        ("SIMPLE", "T".into()),
        ("BITPIX", "16".into()),
        ("NAXIS", "2".into()),
        ("NAXIS1", "2".into()),
        ("NAXIS2", "2".into()),
        ("BZERO", "32768".into()),
        ("BSCALE", "1".into()),
        ("OFFSET", offset.to_string()),
    ] {
        bytes.extend(format!("{:<80}", format!("{key:<8}= {value:>20}")).bytes());
    }
    bytes.extend(format!("{:<80}", "END").bytes());
    bytes.resize(2880, b' ');
    for &p in pixels {
        let s = (p as i32 - 32768) as i16;
        bytes.extend(s.to_be_bytes());
    }
    bytes.resize(5760, 0);
    bytes
}

#[test]
fn fitseq_ser_synthetic_bias_and_float_stack_pipeline() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(
        dir.path().join("img_01.fit"),
        u16_fits_2x2(&[1000, 1200, 1400, 1600], 100),
    )
    .unwrap();
    fs::write(
        dir.path().join("img_02.fit"),
        u16_fits_2x2(&[1020, 1220, 1420, 1620], 100),
    )
    .unwrap();

    let mut session = Session::new(dir.path()).unwrap();
    // Test convert -fitseq, preprocess -bias==2*$OFFSET, and FITSEQ stacking.
    let script = "\
set32bits
convert fseq -fitseq -out=fitseq_work
cd fitseq_work
preprocess fseq -bias==2*$OFFSET -prefix=pp_
stack pp_fseq rej 3 3 -nonorm -out=out_fitseq
cd ..
convert sseq -ser -out=ser_work
cd ser_work
preprocess sseq -bias==200 -prefix=pp_
stack pp_sseq rej 3 3 -nonorm -out=out_ser
";
    session.run(script.as_bytes(), |_| {}).unwrap();

    let out_fitseq = FitsImage::open(dir.path().join("fitseq_work/out_fitseq.fit")).unwrap();
    let out_ser = FitsImage::open(dir.path().join("ser_work/out_ser.fit")).unwrap();
    assert_eq!(out_fitseq.bitpix(), -32);
    assert_eq!(out_ser.bitpix(), -32);
    // Expected mean of (1000-200) and (1020-200) = 810, scaled by INV_USHRT_MAX_SINGLE in float mode.
    let p_f = out_fitseq.plane(0).unwrap();
    let p_s = out_ser.plane(0).unwrap();
    for (a, b) in p_f.iter().zip(p_s.iter()) {
        assert!((a - b).abs() < 1e-6, "fitseq={a} ser={b}");
    }
    assert!((p_f[0] - 810.0 / 65535.0).abs() < 1e-5);
}

#[test]
fn seqstat_writes_csv_with_frame_statistics() {
    let dir = tempfile::tempdir().unwrap();
    let frames_dir = dir.path().join("seq");
    fs::create_dir(&frames_dir).unwrap();
    
    // Create 3 frames in a sequence
    fs::write(frames_dir.join("test_.seq"), "S test_ 1 3 2 0 0 3\nL 1\nI 1 1\nI 2 1\nI 3 0\n").unwrap();
    fs::write(frames_dir.join("test_1.fit"), byte_fits(&[10, 10, 10, 10])).unwrap();
    fs::write(frames_dir.join("test_2.fit"), byte_fits(&[20, 20, 20, 20])).unwrap();
    fs::write(frames_dir.join("test_3.fit"), byte_fits(&[30, 30, 30, 30])).unwrap();

    let mut session = Session::new(dir.path()).unwrap();
    let csv_path = "stats.csv";
    let sequence_dir = dir.path().join("seq");
    session.run(format!("cd {}\nseqstat test_ {}\n", sequence_dir.display(), csv_path).as_bytes(), |_| {}).unwrap();

    
    let csv_content = fs::read_to_string(frames_dir.join(csv_path)).unwrap();
    let lines: Vec<&str> = csv_content.lines().collect();
    assert_eq!(lines[0], "Frame,Mean,Median,Sigma,AvgDev,Min,Max");
    // Frame 0 (10): Mean 10, Median 10, Sigma 0, AvgDev 0, Min 10, Max 10
    assert!(lines[1].contains("0,10,10,0,0,10,10"));
    // Frame 1 (20)
    assert!(lines[2].contains("1,20,20,0,0,20,20"));
    // Frame 2 (30)
    assert!(lines[3].contains("2,30,30,0,0,30,30"));
}

#[test]
fn rl_deconvolution_pipeline_smoke_test() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("test.fit");
    let mut image = FitsImage::new_float(96, 80, 1).unwrap();
    for y in 0..80 {
        for x in 0..96 {
            let r2 = (x as f64 - 47.0).powi(2) + (y as f64 - 38.0).powi(2);
            image.samples_mut()[y * 96 + x] = f64::from(
                (0.1 + 0.5 * (-r2 / 10.0).exp() + ((x * 13 + y * 7) % 11) as f64 * 0.0003) as f32,
            );
        }
    }
    image.save(&path, false).unwrap();
    let before = FitsImage::open(&path).unwrap();
    let mut session = Session::new(dir.path()).unwrap();
    session.run(&b"load test.fit\nrl 1.0 0.25 3\nsave deconvolved\n"[..], |_| {}).unwrap();
    let result = FitsImage::open(dir.path().join("deconvolved.fit")).unwrap();
    assert_eq!((result.width(), result.height(), result.bitpix()), (96, 80, -32));
    assert!(result.samples().iter().zip(before.samples()).any(|(a, b)| a != b));
    assert!(result.samples().iter().all(|sample| sample.is_finite()));
    assert_eq!(FitsImage::open(path).unwrap().samples(), before.samples());
}

#[test]
fn cosmetic_correction_pipeline_smoke_test() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("test.fit");
    let mut image = FitsImage::new_float(9, 9, 1).unwrap();
    image.samples_mut().fill(0.125);
    image.samples_mut()[40] = 0.875;
    image.save(&path, false).unwrap();
    let original = fs::read(&path).unwrap();

    let mut session = Session::new(dir.path()).unwrap();
    session.run(
        &b"load test.fit\nfind_hot defects -1 3\ncosme defects\nsave repaired\n"[..],
        |_| {},
    ).unwrap();
    assert!(fs::read_to_string(dir.path().join("defects.lst")).unwrap().contains("P 4 4 H"));
    let repaired = FitsImage::open(dir.path().join("repaired.fit")).unwrap();
    assert_eq!((repaired.width(), repaired.height()), (9, 9));
    assert_eq!(repaired.samples(), &[0.125; 81]);
    assert_eq!(fs::read(path).unwrap(), original);
}

#[test]
fn geometry_rotate_and_resample_smoke_test() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("test.fit");
    fs::write(&path, u16_fits_2x2(&[1000, 2000, 3000, 4000], 100)).unwrap();

    let mut session = Session::new(dir.path()).unwrap();
    session
        .run(
            format!("load {}\nrotate 90.0\nresample 2.0\n", path.display()).as_bytes(),
            |_| {},
        )
        .unwrap();

    let image = session.image().unwrap();
    assert_eq!((image.width(), image.height()), (4, 4));
    assert_eq!(image.samples().len(), 16);
}
