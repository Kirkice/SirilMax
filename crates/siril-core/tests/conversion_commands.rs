// SPDX-License-Identifier: GPL-3.0-or-later

use siril_core::{
    fits::FitsImage,
    fitseq::{FitSeq, FitSeqWriter},
    script::Session,
    sequence::Sequence,
    ser::{Ser, SerWriter},
};
use std::{fs, io::Cursor, path::Path};

fn image(width: u32, height: u32, bitpix: i32, value: u16) -> FitsImage {
    let mut bytes = Vec::new();
    for (key, value) in [
        ("SIMPLE", "T".to_owned()),
        ("BITPIX", bitpix.to_string()),
        ("NAXIS", "2".to_owned()),
        ("NAXIS1", width.to_string()),
        ("NAXIS2", height.to_string()),
        ("BZERO", if bitpix == 16 { "32768" } else { "0" }.to_owned()),
    ] {
        bytes.extend_from_slice(format!("{:<80}", format!("{key:<8}= {value:>20}")).as_bytes());
    }
    bytes.extend_from_slice(format!("{:<80}", "END").as_bytes());
    bytes.resize(2880, b' ');
    for _ in 0..width * height {
        match bitpix {
            8 => bytes.push(value as u8),
            16 => bytes.extend_from_slice(&((i32::from(value) - 32768) as i16).to_be_bytes()),
            -32 => bytes.extend_from_slice(&f32::from(value).to_be_bytes()),
            _ => panic!("unsupported fixture depth"),
        }
    }
    bytes.resize(bytes.len().div_ceil(2880) * 2880, 0);
    FitsImage::read(Cursor::new(bytes)).unwrap()
}

fn fits(path: &Path, value: u16) {
    image(2, 2, 16, value).save(path, false).unwrap();
}

fn run(directory: &Path, script: &str) {
    Session::new(directory).unwrap().run(script.as_bytes(), |_| {}).unwrap();
}

fn fails(directory: &Path, script: &str) -> String {
    let mut messages = Vec::new();
    let error = Session::new(directory).unwrap()
        .run(script.as_bytes(), |message| messages.push(message.text().to_owned())).unwrap_err();
    messages.push(error.to_string());
    messages.join("\n")
}

fn regular(directory: &Path, name: &str, frames: &[(u32, u16, bool)]) {
    let first = frames[0].0;
    let selected = frames.iter().filter(|(_, _, included)| *included).count();
    let mut descriptor = format!("S '{name}' {first} {} {selected} 0 -1 3\nL 1\n", frames.len());
    for &(number, value, included) in frames {
        fits(&directory.join(format!("{name}{number}.fit")), value);
        descriptor.push_str(&format!("I {number} {}\n", u8::from(included)));
    }
    fs::write(directory.join(format!("{name}.seq")), descriptor).unwrap();
}

fn fitseq(directory: &Path, name: &str, bitpix: i32, width: u32, values: &[u16]) {
    let mut writer = FitSeqWriter::create(directory.join(format!("{name}.fit"))).unwrap();
    for &value in values { writer.write_frame(&image(width, 2, bitpix, value)).unwrap(); }
    writer.finish().unwrap();
    // An excluded frame must still appear in a merge.
    let entries = (0..values.len()).map(|index| format!("I {index} {}\n", u8::from(index != 0))).collect::<String>();
    fs::write(directory.join(format!("{name}.seq")),
        format!("S '{name}' 0 {} {} 0 -1 3\nTF\nL 1\n{entries}", values.len(), values.len() - 1)).unwrap();
}

fn ser(directory: &Path, name: &str, bitpix: i32, values: &[u16]) {
    let mut writer = SerWriter::create(directory.join(format!("{name}.ser"))).unwrap();
    for &value in values { writer.write_frame(&image(2, 2, bitpix, value)).unwrap(); }
    writer.finish().unwrap();
    let entries = (0..values.len()).map(|index| format!("I {index} {}\n", u8::from(index != 0))).collect::<String>();
    fs::write(directory.join(format!("{name}.seq")),
        format!("S '{name}' 0 {} {} 0 -1 3\nTS\nL 1\n{entries}", values.len(), values.len() - 1)).unwrap();
}

#[test]
fn link_preserves_sources_and_natural_order_with_real_links_or_native_copy_fallback() {
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("inputs");
    fs::create_dir(&source).unwrap();
    fits(&source.join("capture10.FITS"), 40000);
    fits(&source.join("capture2.fts"), 1234);
    fs::write(source.join("ignored.pgm"), b"P5\n2 2\n255\n\x01\x02\x03\x04").unwrap();
    let originals = [source.join("capture2.fts"), source.join("capture10.FITS")];
    let bytes = originals.each_ref().map(|path| fs::read(path).unwrap());
    run(dir.path(), "cd inputs\nlink result -start=7 -out=../linked\n");
    let output = dir.path().join("linked");
    let sequence = Sequence::open(output.join("result_.seq")).unwrap();
    assert_eq!(sequence.frames().iter().map(|frame| frame.number()).collect::<Vec<_>>(), [7, 8]);
    for (index, original) in originals.iter().enumerate() {
        let path = output.join(format!("result_{:05}.fit", index + 7));
        assert_eq!(fs::read(&path).unwrap(), bytes[index]);
        assert_eq!(fs::read(original).unwrap(), bytes[index]);
        #[cfg(unix)]
        assert!(fs::symlink_metadata(&path).unwrap().file_type().is_symlink());
        if fs::symlink_metadata(&path).unwrap().file_type().is_symlink() {
            assert_eq!(fs::canonicalize(&path).unwrap(), fs::canonicalize(original).unwrap());
        }
        // Unlinking a generated filename cannot remove the source.
        fs::remove_file(path).unwrap();
        assert_eq!(fs::read(original).unwrap(), bytes[index]);
    }
    assert!(!output.join("result_00009.fit").exists());
}

#[test]
fn link_rejects_self_output_and_later_collisions_without_removing_any_source() {
    let dir = tempfile::tempdir().unwrap();
    fits(&dir.path().join("result_00001.fit"), 123);
    let source = fs::read(dir.path().join("result_00001.fit")).unwrap();
    fails(dir.path(), "link result\n");
    assert_eq!(fs::read(dir.path().join("result_00001.fit")).unwrap(), source);
    assert!(!dir.path().join("result_.seq").exists());

    let input = dir.path().join("input");
    let output = dir.path().join("output");
    fs::create_dir(&input).unwrap();
    fs::create_dir(&output).unwrap();
    fits(&input.join("a.fit"), 1);
    fits(&input.join("b.fit"), 2);
    fs::write(output.join("out_00002.fit"), b"untouched collision").unwrap();
    fails(dir.path(), "cd input\nlink out -out=../output\n");
    assert!(!output.join("out_00001.fit").exists());
    assert!(!output.join("out_.seq").exists());
    assert_eq!(fs::read(output.join("out_00002.fit")).unwrap(), b"untouched collision");
    assert_eq!(FitsImage::open(input.join("a.fit")).unwrap().samples(), &[1.; 4]);
    assert_eq!(FitsImage::open(input.join("b.fit")).unwrap().samples(), &[2.; 4]);
}

#[test]
fn regular_merge_uses_argument_and_descriptor_order_including_excluded_frames() {
    let dir = tempfile::tempdir().unwrap();
    let nested = dir.path().join("nested");
    fs::create_dir(&nested).unwrap();
    regular(&nested, "first_", &[(1, 1000, false), (5, 2000, true)]);
    regular(dir.path(), "second_", &[(3, 3000, true), (4, 4000, false)]);
    let original = fs::read(nested.join("first_1.fit")).unwrap();
    run(dir.path(), "setext fits\nmerge nested/first second joined\n");
    let sequence = Sequence::open(dir.path().join("joined_.seq")).unwrap();
    assert_eq!(sequence.frames().len(), 4);
    assert!(sequence.frames().iter().all(|frame| frame.included()));
    for (index, value) in [1000., 2000., 3000., 4000.].into_iter().enumerate() {
        let path = sequence.frame_path(&dir.path().join("joined_.seq"), index, ".fits").unwrap();
        assert_eq!(path.extension().unwrap(), "fits");
        let image = FitsImage::open(path).unwrap();
        assert_eq!(image.bitpix(), 16);
        assert_eq!(image.samples(), &[value; 4]);
        assert_eq!(sequence.frames()[index].number(), index as i32 + 1);
    }
    assert_eq!(fs::read(nested.join("first_1.fit")).unwrap(), original);
}

#[test]
fn fitseq_merge_preserves_all_frames_order_and_floating_point_depth() {
    let dir = tempfile::tempdir().unwrap();
    fitseq(dir.path(), "one", -32, 2, &[10, 20]);
    fitseq(dir.path(), "two", -32, 2, &[30, 40]);
    let original = fs::read(dir.path().join("one.fit")).unwrap();
    run(dir.path(), "merge two.seq one.seq result\n");
    let mut reader = FitSeq::open(dir.path().join("result.fit")).unwrap();
    assert_eq!(reader.frame_count(), 4);
    assert_eq!(reader.bitpix(), -32);
    for (index, value) in [30., 40., 10., 20.].into_iter().enumerate() {
        let frame = reader.read_frame(index).unwrap();
        assert_eq!(frame.bitpix(), -32);
        assert_eq!(frame.samples(), &[value; 4]);
    }
    assert_eq!(fs::read(dir.path().join("one.fit")).unwrap(), original);
}

#[test]
fn ser_merge_preserves_eight_and_sixteen_bit_samples_and_excluded_frames() {
    for (bitpix, values) in [(8, [1, 200, 3, 255]), (16, [1000, 32768, 40000, 65535])] {
        let dir = tempfile::tempdir().unwrap();
        ser(dir.path(), "one", bitpix, &values[..2]);
        ser(dir.path(), "two", bitpix, &values[2..]);
        let original = fs::read(dir.path().join("one.ser")).unwrap();
        run(dir.path(), "merge one.seq two.seq result.ser\n");
        let mut reader = Ser::open(dir.path().join("result.ser")).unwrap();
        assert_eq!(reader.frame_count(), 4);
        for (index, value) in values.into_iter().enumerate() {
            let frame = reader.frame(index as u32).unwrap();
            assert_eq!(frame.bitpix(), bitpix);
            assert_eq!(frame.samples(), &[f64::from(value); 4]);
        }
        assert_eq!(fs::read(dir.path().join("one.ser")).unwrap(), original);
    }
}

#[test]
fn ser_merge_retains_capture_depth_not_just_storage_word_size() {
    let dir = tempfile::tempdir().unwrap();
    for name in ["one", "two"] {
        ser(dir.path(), name, 16, &[100, 4095]);
        let path = dir.path().join(format!("{name}.ser"));
        let mut bytes = fs::read(&path).unwrap();
        bytes[34..38].copy_from_slice(&12u32.to_le_bytes());
        fs::write(path, bytes).unwrap();
    }
    run(dir.path(), "merge one.ser two.ser result\n");
    let bytes = fs::read(dir.path().join("result.ser")).unwrap();
    assert_eq!(&bytes[34..38], &12u32.to_le_bytes());
    let mut reader = Ser::open(dir.path().join("result.ser")).unwrap();
    for (index, value) in [100., 4095., 100., 4095.].into_iter().enumerate() {
        assert_eq!(reader.frame(index as u32).unwrap().samples(), &[value; 4]);
    }
}

#[test]
fn incompatible_missing_or_duplicate_merge_outputs_leave_no_collateral_products() {
    let dir = tempfile::tempdir().unwrap();
    regular(dir.path(), "regular_", &[(1, 1, true), (2, 2, false)]);
    fitseq(dir.path(), "same", 16, 2, &[10, 20]);
    fitseq(dir.path(), "shape", 16, 3, &[30, 40]);
    fitseq(dir.path(), "depth", 8, 2, &[50, 60]);
    ser(dir.path(), "ser", 16, &[70, 80]);
    for script in [
        "merge same shape rejected\n",
        "merge same depth rejected\n",
        "merge regular same rejected\n",
        "merge same ser rejected\n",
        "merge same nonexistent rejected\n",
        "merge same same same\n",
        "merge regular nonexistent rejected\n",
    ] {
        let before = directory_contents(dir.path());
        fails(dir.path(), script);
        assert_eq!(directory_contents(dir.path()), before, "{script}");
    }
    fs::remove_file(dir.path().join("regular_2.fit")).unwrap();
    let before = directory_contents(dir.path());
    fails(dir.path(), "merge regular regular rejected\n");
    assert_eq!(directory_contents(dir.path()), before);
}

#[test]
fn missing_raw_input_never_converts_other_still_image_formats() {
    let dir = tempfile::tempdir().unwrap();
    fits(&dir.path().join("image.fit"), 1234);
    fs::write(dir.path().join("image.pgm"), b"P5\n2 2\n255\n\x01\x02\x03\x04").unwrap();
    fs::write(dir.path().join("image.heic"), b"not a raw extension").unwrap();
    for options in ["", "-fitseq", "-ser", "-debayer -ser"] {
        let before = directory_contents(dir.path());
        let message = fails(dir.path(), &format!("convertraw result {options}\n"));
        assert!(message.contains("No RAW files"), "{message}");
        assert_eq!(directory_contents(dir.path()), before);
    }
}

#[test]
fn raw_decode_failure_does_not_publish_or_replace_container_outputs() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("capture.CR2"), b"invalid camera raw data").unwrap();
    for options in ["", "-fitseq", "-ser"] {
        let before = directory_contents(dir.path());
        fails(dir.path(), &format!("convertraw result {options}\n"));
        assert_eq!(directory_contents(dir.path()), before);
    }
    fs::write(dir.path().join("result.ser"), b"existing output").unwrap();
    let before = directory_contents(dir.path());
    fails(dir.path(), "convertraw result -ser\n");
    assert_eq!(directory_contents(dir.path()), before);
}

fn directory_contents(directory: &Path) -> Vec<(String, Vec<u8>)> {
    let mut entries = fs::read_dir(directory).unwrap().map(|entry| {
        let path = entry.unwrap().path();
        (path.file_name().unwrap().to_string_lossy().into_owned(), fs::read(path).unwrap())
    }).collect::<Vec<_>>();
    entries.sort_by(|a, b| a.0.cmp(&b.0));
    entries
}

#[test]
fn merge_rejects_incompatible_or_truncated_hdu_suffix_instead_of_silently_dropping_frames() {
    let dir = tempfile::tempdir().unwrap();
    fitseq(dir.path(), "good", 16, 2, &[1, 2]);
    let mut writer = FitSeqWriter::create(dir.path().join("incompatible.fit")).unwrap();
    writer.write_frame(&image(2, 2, 16, 3)).unwrap();
    writer.write_frame(&image(3, 2, 16, 4)).unwrap();
    writer.finish().unwrap();
    let mut bytes = fs::read(dir.path().join("good.fit")).unwrap();
    bytes.truncate(bytes.len() - 2880);
    fs::write(dir.path().join("truncated.fit"), bytes).unwrap();
    for source in ["incompatible.fit", "truncated.fit"] {
        let before = directory_contents(dir.path());
        fails(dir.path(), &format!("merge good {source} rejected\n"));
        assert_eq!(directory_contents(dir.path()), before);
    }
}
