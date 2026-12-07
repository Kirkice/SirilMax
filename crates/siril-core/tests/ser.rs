// SPDX-License-Identifier: GPL-3.0-or-later

use siril_core::{fits::FitsImage, sequence::Sequence, ser::Ser};
use std::io::{Cursor, ErrorKind};

fn ser(
    width: u32,
    height: u32,
    depth: u32,
    color: u32,
    endian: u32,
    count: u32,
    payload: &[u8],
) -> Vec<u8> {
    let mut header = vec![0u8; 178];
    header[..14].copy_from_slice(b"LUCAM-RECORDER");
    header[82..87].copy_from_slice(b"TestC");
    for (i, value) in [0, color, endian, width, height, depth, count]
        .into_iter()
        .enumerate()
    {
        header[14 + i * 4..18 + i * 4].copy_from_slice(&value.to_le_bytes());
    }
    header.extend_from_slice(payload);
    header
}

#[test]
fn random_access_and_timestamp_trailer() {
    let mut payload = vec![1, 2, 3, 4, 5, 6, 7, 8];
    payload.extend(111u64.to_le_bytes());
    payload.extend(222u64.to_le_bytes());
    let mut input = Ser::read(Cursor::new(ser(2, 2, 8, 8, 0, 2, &payload))).unwrap();
    assert_eq!(input.frame_count(), 2);
    assert_eq!(input.timestamp(1).unwrap(), Some(222));
    let frame = input.frame(1).unwrap();
    assert_eq!(frame.plane(0).unwrap(), &[7.0, 8.0, 5.0, 6.0]);
    assert_eq!(frame.keyword("BAYERPAT"), Some("RGGB"));
    assert_eq!(frame.keyword("INSTRUME"), Some("TestC"));
    assert_eq!(input.timestamp(0).unwrap(), Some(111));
    assert!(input.frame(2).is_err());
}

#[test]
fn deinterleaves_bgr_and_reverses_rows() {
    let bytes = ser(1, 2, 8, 101, 0, 1, &[10, 20, 30, 40, 50, 60]);
    let mut ser = Ser::read(Cursor::new(bytes)).unwrap();
    let frame = ser.frame(0).unwrap();
    assert_eq!(frame.plane(0).unwrap(), &[60.0, 30.0]);
    assert_eq!(frame.plane(1).unwrap(), &[50.0, 20.0]);
    assert_eq!(frame.plane(2).unwrap(), &[40.0, 10.0]);
    assert_eq!(ser.timestamp(0).unwrap(), None);
}

#[test]
fn applies_siril_endian_convention_and_saves_unsigned_fits() {
    for (endian, payload) in [(0, [0x34, 0xF2]), (1, [0xF2, 0x34])] {
        let bytes = ser(1, 1, 16, 0, endian, 1, &payload);
        let frame = Ser::read(Cursor::new(bytes)).unwrap().frame(0).unwrap();
        let mut saved = Vec::new();
        frame.write(&mut saved).unwrap();
        let reopened = FitsImage::read(&saved[..]).unwrap();
        assert_eq!(reopened.bitpix(), 16);
        assert_eq!(reopened.keyword("BZERO"), Some("32768"));
        assert_eq!(reopened.plane(0).unwrap(), &[f64::from(0xF234)]);
    }
}

#[test]
fn recovers_missing_count_and_rejects_truncated_declared_frames() {
    let recovered = Ser::read(Cursor::new(ser(1, 1, 8, 0, 0, 0, &[10, 20]))).unwrap();
    assert_eq!(recovered.frame_count(), 2);
    let descriptor =
        Sequence::for_ser("capture", recovered.frame_count(), recovered.channels()).unwrap();
    assert_eq!(descriptor.frames()[1].number(), 1);
    let err = Ser::read(Cursor::new(ser(1, 1, 8, 0, 0, 2, &[10])))
        .err()
        .unwrap();
    assert_eq!(err.kind(), ErrorKind::UnexpectedEof);
}
