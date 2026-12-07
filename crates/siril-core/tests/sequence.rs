// SPDX-License-Identifier: GPL-3.0-or-later

use siril_core::sequence::{Kind, Sequence};
use std::io::ErrorKind;

const REGULAR: &str = "# Siril v3 test\nS 'light frames_' 2 3 10 5 1 3\nL 3\nI 2 1\nI 7 0\nI 10 1\nR0 0 0 1.2 1.3 0.9 1\nM0-1 4 4 1 1 1 1 1 1 1 1 1 1 65535 0.2\n";

#[test]
fn decodes_frame_numbers_selection_and_zero_based_reference() {
    let seq = Sequence::parse(REGULAR).unwrap();
    assert_eq!(seq.name(), "light frames_");
    assert_eq!(seq.kind(), Kind::Regular);
    assert_eq!(seq.layers(), Some(3));
    assert_eq!(seq.included_count(), 2);
    assert_eq!(seq.reference(), Some(1));
    assert_eq!(seq.frames()[1].number(), 7);
    assert!(!seq.frames()[1].included());
}

#[test]
fn resolves_sparse_zero_padded_frames_and_rejects_path_traversal() {
    let directory = tempfile::tempdir().unwrap();
    let descriptor = directory.path().join("light frames_.seq");
    let expected = directory.path().join("light frames_00007.fits");
    std::fs::write(&expected, []).unwrap();
    let seq = Sequence::parse(REGULAR).unwrap();
    assert_eq!(seq.frame_path(&descriptor, 1, ".fit").unwrap(), expected);
    assert_eq!(
        seq.frame_path(&descriptor, 0, "fit").unwrap_err().kind(),
        ErrorKind::NotFound
    );
    let traversal = Sequence::parse(&REGULAR.replace("light frames_", "../escape_")).unwrap();
    assert_eq!(
        traversal
            .frame_path(&descriptor, 1, "fit")
            .unwrap_err()
            .kind(),
        ErrorKind::InvalidData
    );
}

#[test]
fn updates_selection_and_reference_while_preserving_registration_and_stats() {
    let mut seq = Sequence::parse(REGULAR).unwrap();
    seq.set_reference(Some(2)).unwrap();
    seq.set_included(1, true).unwrap();
    let mut out = Vec::new();
    seq.write(&mut out).unwrap();
    let out = std::str::from_utf8(&out).unwrap();
    assert!(out.contains("S 'light frames_' 2 3 3 5 2 3\n"));
    assert!(out.contains("I 7 1\n"));
    assert!(out.contains("R0 0 0 1.2 1.3 0.9 1\n"));
    assert!(out.contains("M0-1 4 4"));
    let reread = Sequence::parse(out).unwrap();
    assert_eq!(reread.included_count(), 3);
    assert_eq!(reread.reference(), Some(2));
}

#[test]
fn handles_legacy_descriptors_and_recognizes_containers() {
    let seq =
        Sequence::parse("S legacy_ 1 1 1 0 -1\r\nTS\r\nL -1\r\nI 1 1 1 2 3 4 5 6 7 8 9 10\r\n")
            .unwrap();
    assert_eq!(seq.reference(), None);
    assert_eq!(seq.kind(), Kind::Ser);
    let mut out = Vec::new();
    seq.write(&mut out).unwrap();
    assert!(
        std::str::from_utf8(&out)
            .unwrap()
            .contains("I 1 1 1 2 3 4 5 6 7 8 9 10")
    );
}

#[test]
fn rejects_missing_or_extra_frames_and_invalid_indices() {
    for text in [
        "S",
        "  S",
        "I 1 1",
        "S 'a' 1 1 1 0 1 3\nI 1 1",
        "S 'a' 1 2 1 0 -1 3\nI 1 1",
    ] {
        assert!(Sequence::parse(text).is_err(), "{text:?}");
    }
    assert!(Sequence::parse(&format!("{REGULAR}I 11 1\n")).is_err());
}
