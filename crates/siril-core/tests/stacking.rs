// SPDX-License-Identifier: GPL-3.0-or-later

use siril_core::{
    fits::FitsImage,
    normalization::Normalization,
    rejection::{Rejection, Settings},
    script::Session,
    sequence::Sequence,
    stacking::{
        Combination, Method, Options, stack_sequence, stack_with_combination, stack_with_rejection,
    },
};
use std::{fs, io::ErrorKind, path::Path};

fn write_fits(path: &Path, shape: (u32, u32, usize), bitpix: i32, exposure: u32, data: &[u8]) {
    let mut cards = vec![
        ("SIMPLE", "T".to_owned()),
        ("BITPIX", bitpix.to_string()),
        ("NAXIS", if shape.2 == 1 { "2".into() } else { "3".into() }),
        ("NAXIS1", shape.0.to_string()),
        ("NAXIS2", shape.1.to_string()),
    ];
    if shape.2 == 3 {
        cards.push(("NAXIS3", "3".into()));
    }
    cards.push(("EXPTIME", exposure.to_string()));
    let mut bytes = Vec::new();
    for (key, value) in cards {
        bytes.extend(format!("{:<80}", format!("{key:<8}= {value:>20}")).bytes());
    }
    bytes.extend(format!("{:<80}", "END").bytes());
    bytes.resize(bytes.len().next_multiple_of(2880), b' ');
    bytes.extend_from_slice(data);
    bytes.resize(bytes.len().next_multiple_of(2880), 0);
    fs::write(path, bytes).unwrap();
}

fn add_date(path: &Path, date: &str) {
    let mut bytes = fs::read(path).unwrap();
    let end = bytes
        .chunks_exact(80)
        .position(|card| card.starts_with(b"END "))
        .unwrap()
        * 80;
    bytes.copy_within(end..end + 80, end + 80);
    let card = format!("{:<80}", format!("DATE-OBS= '{date}'"));
    bytes[end..end + 80].copy_from_slice(card.as_bytes());
    fs::write(path, bytes).unwrap();
}

fn options(method: Method) -> Options {
    Options {
        method,
        included_only: false,
        registration_layer: None,
    }
}

#[test]
fn sum_uses_selected_frames_and_registered_offsets() {
    let folder = tempfile::tempdir().unwrap();
    let path = folder.path().join("lights_.seq");
    let sequence = Sequence::parse("S lights_ 1 3 2 0 0 3\nL 1\nI 1 1\nI 2 1\nI 3 0\nR0 0 0 1 1 1 1\nR0 0.5 0 1 1 1 1\nR0 0 0 1 1 1 1\n").unwrap();
    for (name, time, pixels) in [
        ("lights_1.fit", 10, [2, 3, 4]),
        ("lights_2.fit", 15, [5, 6, 7]),
    ] {
        write_fits(&folder.path().join(name), (3, 1, 1), 8, time, &pixels);
    }
    let mut opts = options(Method::Sum);
    opts.included_only = true;
    opts.registration_layer = sequence.first_registration_layer();
    let mut seen = Vec::new();
    let result = stack_sequence(&path, &sequence, opts, |p| {
        seen.push((p.done, p.total));
        true
    })
    .unwrap();
    assert_eq!(seen, [(0, 2), (1, 2), (2, 2)]);
    assert_eq!(result.bitpix(), 16);
    assert_eq!(result.plane(0).unwrap(), &[2.0, 8.0, 10.0]);
    assert_eq!(
        result.keyword("EXPTIME").unwrap().parse::<f64>().unwrap(),
        25.0
    );
    let dst = folder.path().join("stacked.fit");
    result.save(&dst, false).unwrap();
    assert_eq!(FitsImage::open(dst).unwrap().plane(0), result.plane(0));
}

#[test]
fn float_sum_normalizes_using_peak_across_channels() {
    let folder = tempfile::tempdir().unwrap();
    let path = folder.path().join("f_.seq");
    let sequence = Sequence::parse("S f_ 1 2 2 0 -1 3\nI 1 1\nI 2 1\n").unwrap();
    for (name, rgb) in [
        ("f_1.fit", [0.25_f32, 0.5, 0.125]),
        ("f_2.fit", [0.25, 0.5, 0.375]),
    ] {
        let data: Vec<_> = rgb.into_iter().flat_map(f32::to_be_bytes).collect();
        write_fits(&folder.path().join(name), (1, 1, 3), -32, 1, &data);
    }
    let result = stack_sequence(&path, &sequence, options(Method::Sum), |_| true).unwrap();
    assert_eq!(result.bitpix(), -32);
    assert_eq!(result.plane(0).unwrap(), &[0.5]);
    assert_eq!(result.plane(1).unwrap(), &[1.0]);
    assert_eq!(result.plane(2).unwrap(), &[0.5]);
}

#[test]
fn extrema_follow_upstream_source_index_zero_rule() {
    let folder = tempfile::tempdir().unwrap();
    let path = folder.path().join("x_.seq");
    let sequence = Sequence::parse("S x_ 1 2 2 0 -1 3\nI 1 1\nI 2 1\n").unwrap();
    write_fits(
        &folder.path().join("x_1.fit"),
        (3, 1, 1),
        8,
        1,
        &[14, 4, 60],
    );
    write_fits(
        &folder.path().join("x_2.fit"),
        (3, 1, 1),
        8,
        2,
        &[90, 10, 20],
    );
    let run = |method| stack_sequence(&path, &sequence, options(method), |_| true).unwrap();
    assert_eq!(run(Method::Maximum).plane(0).unwrap(), &[0.0, 10.0, 60.0]);
    assert_eq!(run(Method::Minimum).plane(0).unwrap(), &[255.0, 0.0, 0.0]);
}

#[test]
fn mean_ignores_null_pixels_and_median_ignores_registration() {
    let folder = tempfile::tempdir().unwrap();
    let path = folder.path().join("m_.seq");
    let sequence =
        Sequence::parse("S m_ 1 2 2 0 -1 3\nL 1\nI 1 1\nI 2 1\nR0 0 0 0 0 0 0\nR0 1 0 0 0 0 0\n")
            .unwrap();
    write_fits(
        &folder.path().join("m_1.fit"),
        (3, 1, 1),
        8,
        1,
        &[0, 14, 38],
    );
    write_fits(
        &folder.path().join("m_2.fit"),
        (3, 1, 1),
        8,
        2,
        &[10, 2, 24],
    );
    let run = |method| {
        let mut option = options(method);
        option.registration_layer = Some('0');
        let result = stack_sequence(&path, &sequence, option, |_| true).unwrap();
        assert_eq!(result.bitpix(), -32);
        result
    };
    let mean = run(Method::Average);
    let median = run(Method::Median);
    let mapped = |value: f32| f64::from(value * (1.0 / 65535.0));
    assert_eq!(mean.plane(0).unwrap(), &[0.0, mapped(12.0), mapped(20.0)]);
    assert_eq!(
        median.plane(0).unwrap(),
        &[mapped(5.0), mapped(8.0), mapped(31.0)]
    );
}

#[test]
fn median_reads_across_disk_blocks_and_rgb_planes() {
    let folder = tempfile::tempdir().unwrap();
    let path = folder.path().join("b_.seq");
    let sequence = Sequence::parse("S b_ 1 3 3 0 -1 3\nL 3\nI 1 1\nI 2 1\nI 3 1\n").unwrap();
    let width = 8200usize;
    for (index, base) in [9, 1, 5].into_iter().enumerate() {
        let data: Vec<u8> = (0..3)
            .flat_map(|layer| (0..width).map(move |x| base + layer * 20 + (x % 11) as u8))
            .collect();
        write_fits(
            &folder.path().join(format!("b_{}.fit", index + 1)),
            (width as u32, 1, 3),
            8,
            1,
            &data,
        );
    }
    let output = stack_sequence(&path, &sequence, options(Method::Median), |_| true).unwrap();
    for layer in 0..3 {
        for (index, &pixel) in output.plane(layer).unwrap().iter().enumerate() {
            let expected = ((5 + layer * 20 + index % 11) as f32) * (1.0 / 65535.0);
            assert_eq!(pixel, f64::from(expected));
        }
    }
}

#[test]
fn rejectors_integrate_uint_and_float_stacks_through_script() {
    for bitpix in [8, -32] {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path();
        let values = [100u8, 100, 100, 100, 250, 100, 100, 0, 100, 100];
        let mut descriptor = format!("S lights_ 1 {} {} 0 0 3\nL 1\n", values.len(), values.len());
        for (i, pixel) in values.into_iter().enumerate() {
            let id = i + 1;
            let samples = [pixel, 0, 80];
            let data = if bitpix > 0 {
                samples.to_vec()
            } else {
                samples
                    .into_iter()
                    .flat_map(|v| ((v as f32) / 256.0).to_be_bytes())
                    .collect()
            };
            write_fits(
                &path.join(format!("lights_{id}.fit")),
                (3, 1, 1),
                bitpix,
                1,
                &data,
            );
            descriptor.push_str(&format!("I {id} 1\n"));
        }
        fs::write(path.join("lights_.seq"), descriptor).unwrap();
        let mut session = Session::new(path).unwrap();
        for (name, args) in [
            ("percentile", "p 0.2 0.1"),
            ("sigma", "s 3 2"),
            ("mad", "a 4 3"),
            ("median_sigma", "m 3 2"),
            ("winsor", "w 4 3"),
            ("linear", "l 5 2"),
            ("gesdt", "g 0.3 0.05"),
        ] {
            let script = format!("stack lights_ mean {args} -nonorm -out={name}.fit\n");
            session.run(script.as_bytes(), |_| {}).unwrap();
            let output = FitsImage::open(path.join(format!("{name}.fit"))).unwrap();
            let pixels = output.plane(0).unwrap();
            let normalize = |v: f32| {
                f64::from(
                    v * if bitpix == 8 {
                        1.0 / 65535.0
                    } else {
                        1.0 / 256.0
                    },
                )
            };
            assert_eq!(
                pixels,
                &[normalize(100.0), 0.0, normalize(80.0)],
                "{name}, BITPIX={bitpix}"
            );
        }
    }
}

#[test]
fn rejection_block_respects_alignment_and_cancellation() {
    let folder = tempfile::tempdir().unwrap();
    let path = folder.path().join("q_.seq");
    let sequence = Sequence::parse("S q_ 1 3 3 0 0 3\nL 1\nI 1 1\nI 2 1\nI 3 1\nR0 0 0 0 0 0 0\nR0 1 0 0 0 0 0\nR0 0 0 0 0 0 0\n").unwrap();
    for (i, data) in [[40, 70], [70, 80], [40, 250]].iter().enumerate() {
        write_fits(
            &folder.path().join(format!("q_{}.fit", i + 1)),
            (2, 1, 1),
            8,
            1,
            data,
        );
    }
    let mut opts = options(Method::Average);
    opts.registration_layer = Some('0');
    let rejection = Settings {
        kind: Rejection::Percentile,
        low: 0.2,
        high: 0.1,
    };
    let result = stack_with_rejection(&path, &sequence, opts, rejection, |_| true).unwrap();
    let mapped = |value: f32| f64::from(value * (1.0 / 65535.0));
    assert_eq!(result.plane(0).unwrap(), &[mapped(40.0), mapped(70.0)]);
    let error =
        stack_with_rejection(&path, &sequence, opts, rejection, |p| p.done < 2).unwrap_err();
    assert_eq!(error.kind(), ErrorKind::Interrupted);
}

#[test]
fn normalized_median_can_recompute_statistics_without_a_cache() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("sky_.seq");
    let seq = Sequence::parse("S sky_ 1 2 2 0 0 3\nL 1\nI 1 1\nI 2 1\n").unwrap();
    let first = [0, 40, 42, 44, 47, 50, 53, 55];
    let second = first.map(|p| if p == 0 { 0 } else { p + 20 });
    for (i, pixels) in [first, second].iter().enumerate() {
        write_fits(
            &dir.path().join(format!("sky_{}.fit", i + 1)),
            (4, 2, 1),
            8,
            1,
            pixels,
        );
    }
    for mode in [Normalization::Additive, Normalization::AdditiveScaling] {
        let result = stack_with_combination(
            &path,
            &seq,
            options(Method::Median),
            Combination {
                normalization: mode,
                ..Combination::default()
            },
            |_| true,
        )
        .unwrap();
        let expected = first.map(|p| f64::from(f32::from(p) * (1.0 / 65535.0)));
        assert_eq!(result.plane(0).unwrap(), &expected);
    }
}

#[test]
fn cached_location_scale_and_noise_control_normalized_outputs() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path();
    let seq = "S lights_ 1 3 3 0 0 3\nL 1\nI 1 1\nI 2 1\nI 3 1\n\
        M0-0 2 1 0 0 0 0 0 0 50 4 0 255 255 1\n\
        M0-1 2 1 0 0 0 0 0 0 70 8 0 255 255 2\n\
        M0-2 2 1 0 0 0 0 0 0 80 4 0 255 255 1\n";
    fs::write(path.join("lights_.seq"), seq).unwrap();
    for (i, value) in [90, 130, 230].into_iter().enumerate() {
        write_fits(
            &path.join(format!("lights_{}.fit", i + 1)),
            (2, 1, 1),
            8,
            1,
            &[value, 0],
        );
    }
    let mut session = Session::new(path).unwrap();
    for (command, expected) in [
        ("mean p 0.2 0.2 -norm=add -weighted", 94.0_f32),
        ("median -norm=addscale", 90.0),
        ("median -norm=mul", 93.0),
        ("median -norm=mulscale", 90.0),
        ("median -norm=mulscale -nonorm", 130.0),
    ] {
        let script = format!("stack lights_ {command} -out=stacked.fit\n");
        session.run(script.as_bytes(), |_| {}).unwrap();
        let result = FitsImage::open(path.join("stacked.fit")).unwrap();
        assert_eq!(
            result.plane(0).unwrap(),
            &[f64::from(expected * (1.0 / 65535.0)), 0.0],
            "{command}"
        );
    }
    assert_eq!(fs::read_to_string(path.join("lights_.seq")).unwrap(), seq);
}

#[test]
fn script_switches_stack_precision_and_applies_output_normalization() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path();
    fs::write(
        path.join("sky_.seq"),
        "S sky_ 1 2 2 0 0 3\nL 1\nI 1 1\nI 2 1\n",
    )
    .unwrap();
    for (i, pixels) in [[4, 20, 10], [8, 30, 10]].into_iter().enumerate() {
        write_fits(
            &path.join(format!("sky_{}.fit", i + 1)),
            (3, 1, 1),
            8,
            1,
            &pixels,
        );
    }
    let script = b"set16bits\nstack sky_ median -nonorm -out=plain\nstack sky_ median -nonorm -output_norm -out=scaled\nset32bits\nstack sky_ median -nonorm -output_norm -out=stretched\n";
    Session::new(path)
        .unwrap()
        .run(&script[..], |_| {})
        .unwrap();
    let plain = FitsImage::open(path.join("plain.fit")).unwrap();
    assert_eq!(plain.bitpix(), 16);
    assert_eq!(plain.plane(0).unwrap(), &[6.0, 25.0, 10.0]);
    let scaled = FitsImage::open(path.join("scaled.fit")).unwrap();
    assert_eq!(scaled.bitpix(), 16);
    assert_eq!(scaled.plane(0).unwrap(), &[1542.0, 6425.0, 2570.0]);
    let stretched = FitsImage::open(path.join("stretched.fit")).unwrap();
    assert_eq!(stretched.bitpix(), -32);
    let values = stretched.plane(0).unwrap();
    assert_eq!((values[0], values[1]), (0.0, 1.0));
    assert!((values[2] - 4.0 / 19.0).abs() < 1e-7);
}

#[test]
fn normalized_stack_persists_statistics_and_reuses_cache() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path();
    let seq_path = path.join("sky_.seq");
    fs::write(
        &seq_path,
        "S sky_ 1 2 2 0 0 3\nL 1\nI 1 1\nI 2 1\n# keep me\n",
    )
    .unwrap();
    for (i, offset) in [20, 40].into_iter().enumerate() {
        let pixels = [0, 2, 5, 9, 11, 18, 23, 30].map(|p| if p == 0 { p } else { p + offset });
        write_fits(
            &path.join(format!("sky_{}.fit", i + 1)),
            (4, 2, 1),
            8,
            1,
            &pixels,
        );
    }
    let script = b"stack sky_ median -norm=add -out=stacked\n";
    let mut session = Session::new(path).unwrap();
    session.run(&script[..], |_| {}).unwrap();
    let text = fs::read_to_string(&seq_path).unwrap();
    for prefix in ["M0-0 ", "M0-1 "] {
        let record = text.lines().find(|line| line.starts_with(prefix)).unwrap();
        assert_eq!(record.split_whitespace().count(), 15);
    }
    assert!(text.contains("# keep me"));
    let before = session.image().unwrap().plane(0).unwrap().to_vec();
    session.run(&script[..], |_| {}).unwrap();
    assert_eq!(session.image().unwrap().plane(0).unwrap(), before);
    assert_eq!(fs::read_to_string(&seq_path).unwrap(), text);
}

#[test]
fn median_exposure_times_use_only_dated_selected_frames() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("sky_.seq");
    let seq = Sequence::parse("S sky_ 1 4 3 0 0 3\nL 1\nI 1 1\nI 2 1\nI 3 1\nI 4 0\n").unwrap();
    for (i, (exp, date)) in [
        (20, Some("2000-01-01T12:01:00")),
        (10, Some("2000-01-01T12:00:00.500")),
        (100, None),
        (100, Some("1999-01-01T00:00:00")),
    ]
    .into_iter()
    .enumerate()
    {
        let f = dir.path().join(format!("sky_{}.fit", i + 1));
        write_fits(&f, (1, 1, 1), 8, exp, &[5]);
        if let Some(date) = date {
            add_date(&f, date);
        }
    }
    let result = stack_sequence(
        &path,
        &seq,
        Options {
            included_only: true,
            ..options(Method::Median)
        },
        |_| true,
    )
    .unwrap();
    assert_eq!(
        result.keyword("DATE-OBS"),
        Some("2000-01-01T12:00:00.500000")
    );
    let key = |k| result.keyword(k).unwrap().parse::<f64>().unwrap();
    assert_eq!(key("EXPTIME"), 30.0);
    assert!((key("EXPSTART") - (2451545.0 + 0.5 / 86400.0)).abs() < 1e-8);
    assert!((key("EXPEND") - (2451545.0 + 80.0 / 86400.0)).abs() < 1e-8);
}

#[test]
fn combines_frame_quality_thresholds_with_manual_selection() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path();
    fs::write(path.join("lights_.seq"), "S lights_ 1 5 4 0 0 3\nL 1\nI 1 1\nI 2 1\nI 3 0\nI 4 1\nI 5 1\n\
        R0 0 0 2 4 0.8 0.6\nR0 0 0 3 5 0.9 0.7\nR0 0 0 1 3 0.9 0.8\nR0 0 0 4 6 0.4 0.3\nR0 0 0 0 0 0 0\n").unwrap();
    for (i, pixel) in [10, 20, 30, 40, 50].into_iter().enumerate() {
        write_fits(
            &path.join(format!("lights_{}.fit", i + 1)),
            (1, 1, 1),
            8,
            2,
            &[pixel],
        );
    }
    let mut session = Session::new(path).unwrap();
    session.run(&b"stack lights_ sum -filter-fwhm=75% -filter-wfwhm=5 -filter-roundness=0.5 -filter-quality=75% -filter-included -out=filtered.fit\n"[..], |_| {}).unwrap();
    let result = FitsImage::open(path.join("filtered.fit")).unwrap();
    assert_eq!(result.plane(0).unwrap(), &[30.0]);
    assert_eq!(
        result.keyword("EXPTIME").unwrap().parse::<f64>().unwrap(),
        4.0
    );
}

#[test]
fn invalid_geometry_and_cancellation_abort_without_an_output() {
    let folder = tempfile::tempdir().unwrap();
    let path = folder.path().join("v_.seq");
    let sequence = Sequence::parse("S v_ 1 2 2 0 -1 3\nI 1 1\nI 2 1\n").unwrap();
    write_fits(&folder.path().join("v_1.fit"), (2, 1, 1), 8, 1, &[1, 2]);
    write_fits(&folder.path().join("v_2.fit"), (1, 2, 1), 8, 1, &[1, 2]);
    assert_eq!(
        stack_sequence(&path, &sequence, options(Method::Sum), |_| false)
            .unwrap_err()
            .kind(),
        ErrorKind::Interrupted
    );
    assert_eq!(
        stack_sequence(&path, &sequence, options(Method::Sum), |_| true)
            .unwrap_err()
            .kind(),
        ErrorKind::InvalidData
    );
    assert!(!folder.path().join("v__stacked.fit").exists());
}
