// SPDX-License-Identifier: GPL-3.0-or-later

use siril_core::{conversion::convert_files, fits::FitsImage, sequence::Sequence};
use std::{fs, io::ErrorKind, path::Path, sync::atomic::AtomicBool};

fn pgm(path: &Path, width: u8, value: u8) {
    let mut bytes = format!("P5\n{width} 1\n255\n").into_bytes();
    bytes.extend(std::iter::repeat_n(value, width as usize));
    fs::write(path, bytes).unwrap();
}

#[test]
fn converts_only_selected_files_in_natural_order() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let later = root.join("light10.pgm");
    let earlier = root.join("light2.pgm");
    pgm(&later, 1, 24);
    pgm(&earlier, 1, 9);
    pgm(&root.join("not-selected.pgm"), 1, 1);

    let descriptor = root.join("result.seq");
    let count = convert_files(
        vec![later, earlier],
        &descriptor,
        7,
        &AtomicBool::new(false),
    )
    .unwrap();
    assert_eq!(count, 2);
    let seq = Sequence::open(descriptor).unwrap();
    for (frame, (number, sample)) in seq.frames().iter().zip([(7, 9.0), (8, 24.0)]) {
        assert_eq!(frame.number(), number);
        let output = root.join(format!("result{number:05}.fit"));
        assert_eq!(
            FitsImage::open(output).unwrap().plane(0).unwrap(),
            &[sample]
        );
    }
    assert!(!root.join("result00009.fit").exists());
}

#[test]
fn output_collision_preserves_existing_file_and_removes_partial_products() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let a = root.join("a.pgm");
    let b = root.join("b.pgm");
    pgm(&a, 1, 9);
    pgm(&b, 1, 9);
    let existing = root.join("seq_00002.fit");
    fs::write(&existing, b"existing file").unwrap();
    let descriptor = root.join("seq_.seq");

    let error = convert_files(vec![a, b], &descriptor, 1, &AtomicBool::new(false)).unwrap_err();
    assert_eq!(error.kind(), ErrorKind::AlreadyExists);
    assert!(!descriptor.exists());
    assert!(!root.join("seq_00001.fit").exists());
    assert_eq!(fs::read(existing).unwrap(), b"existing file");
}

#[test]
fn mismatched_shapes_or_cancellation_leave_no_sequence() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let a = root.join("a.pgm");
    let b = root.join("b.pgm");
    pgm(&a, 1, 9);
    pgm(&b, 2, 9);
    let descriptor = root.join("seq_.seq");

    for (cancelled, expected) in [
        (false, ErrorKind::InvalidData),
        (true, ErrorKind::Interrupted),
    ] {
        let error = convert_files(
            vec![a.clone(), b.clone()],
            &descriptor,
            1,
            &AtomicBool::new(cancelled),
        )
        .unwrap_err();
        assert_eq!(error.kind(), expected);
        assert!(!descriptor.exists());
        assert!(!root.join("seq_00001.fit").exists());
        assert!(!root.join("seq_00002.fit").exists());
    }
}
