// SPDX-License-Identifier: GPL-3.0-or-later

use siril_core::{
    fits::FitsImage,
    registration::{
        Options, Square, StarOptions, Transform, global_star_sequence, global_star_translation,
        image_pattern,
    },
    script::Session,
    sequence::Sequence,
    stacking::{self, Method},
};
use std::{fs, io::ErrorKind, path::Path};

fn impulse_fits(path: &Path, edge: usize, (x, y): (usize, usize)) {
    let mut pixels = vec![0; edge * edge];
    pixels[y * edge + x] = 255;
    byte_fits(path, edge, &pixels);
}

fn byte_fits(path: &Path, edge: usize, pixels: &[u8]) {
    let mut bytes = Vec::new();
    for (key, value) in [
        ("SIMPLE", "T".to_owned()),
        ("BITPIX", "8".to_owned()),
        ("NAXIS", "2".to_owned()),
        ("NAXIS1", edge.to_string()),
        ("NAXIS2", edge.to_string()),
    ] {
        bytes.extend(format!("{:<80}", format!("{key:<8}= {value:>20}")).bytes());
    }
    bytes.extend(format!("{:<80}", "END").bytes());
    bytes.resize(2880, b' ');
    bytes.extend_from_slice(pixels);
    bytes.resize(bytes.len().next_multiple_of(2880), 0);
    fs::write(path, bytes).unwrap();
}

#[test]
fn finds_signed_offsets_for_an_odd_selection_and_stacks_aligned_stars() {
    let dir = tempfile::tempdir().unwrap();
    let input = dir.path().join("light_.seq");
    let text = "S 'light_' 1 3 2 0 0 3\nL 1\nU 2\nI 1 1\nI 2 1\nI 3 0\n";
    fs::write(&input, text).unwrap();
    impulse_fits(&dir.path().join("light_1.fit"), 11, (4, 6));
    impulse_fits(&dir.path().join("light_2.fit"), 11, (6, 5));

    let rect = Square {
        x: 2,
        y: 1,
        edge: 7,
    };
    let options = Options {
        selection: rect,
        layer: 0,
        included_only: true,
    };
    let mut progress = Vec::new();
    let result = image_pattern(
        &input,
        &Sequence::open(&input).unwrap(),
        options,
        |done, total| {
            progress.push((done, total));
            true
        },
    )
    .unwrap();
    assert_eq!(progress, [(0, 2), (1, 2), (2, 2)]);
    assert_eq!(result.layer, '0');
    assert_eq!(
        result.sequence.integer_shifts(result.layer).unwrap(),
        [(0, 0), (-2, 1), (0, 0)]
    );
    assert_eq!(fs::read_to_string(&input).unwrap(), text);

    result.sequence.save(&input, true).unwrap();
    let reloaded = Sequence::open(&input).unwrap();
    let output = stacking::stack_sequence(
        &input,
        &reloaded,
        stacking::Options {
            method: Method::Sum,
            included_only: true,
            registration_layer: reloaded.first_registration_layer(),
        },
        |_| true,
    )
    .unwrap();
    let pixels = output.plane(0).unwrap();
    assert_eq!(pixels[6 * 11 + 4], 510.0);
    assert_eq!(pixels.iter().filter(|&&v| v != 0.0).count(), 1);
}

#[test]
fn ser_registration_converts_top_down_shifts_for_stacking() {
    let dir = tempfile::tempdir().unwrap();
    let input = dir.path().join("planet.ser");
    let mut data = vec![0; 178];
    data[..14].copy_from_slice(b"LUCAM-RECORDER");
    for (index, value) in [0_u32, 8, 0, 8, 8, 8, 2].into_iter().enumerate() {
        data[14 + index * 4..18 + index * 4].copy_from_slice(&value.to_le_bytes());
    }
    let mut frames = [0; 128];
    frames[2 * 8 + 2] = 200;
    frames[64 + 4 * 8 + 1] = 200;
    data.extend_from_slice(&frames);
    fs::write(&input, data).unwrap();
    let sequence = Sequence::for_ser("planet", 2, 1).unwrap();
    let result = image_pattern(
        &input,
        &sequence,
        Options {
            selection: Square {
                x: 0,
                y: 0,
                edge: 8,
            },
            layer: 0,
            included_only: false,
        },
        |_, _| true,
    )
    .unwrap();
    assert_eq!(result.layer, '*');
    assert_eq!(result.sequence.first_registration_layer(), Some('*'));
    assert_eq!(
        result.sequence.integer_shifts('*').unwrap(),
        [(0, 0), (1, 2)]
    );
}

fn star_field(path: &Path, (dx, dy): (f64, f64), extra_star: bool) {
    render_field(path, |(x, y)| (x + dx, y + dy), extra_star);
}

const STARS: [(f64, f64); 8] = [
    (20., 18.),
    (51., 23.),
    (90., 28.),
    (27., 49.),
    (62., 51.),
    (86., 73.),
    (29., 87.),
    (57., 94.),
];

fn render_field(path: &Path, transform: impl Fn((f64, f64)) -> (f64, f64), extra_star: bool) {
    let edge = 120;
    let mut pixels = vec![12; edge * edge];
    for (idx, point) in STARS.into_iter().enumerate() {
        let (x, y) = transform(point);
        let amplitude = 190.0 - idx as f64 * 8.0;
        add_star(&mut pixels, edge, x, y, amplitude);
    }
    if extra_star {
        add_star(&mut pixels, edge, 83.5, 98.0, 140.0);
    }
    byte_fits(path, edge, &pixels);
}

fn add_star(pixels: &mut [u8], edge: usize, cx: f64, cy: f64, strength: f64) {
    for y in (cy as usize - 6)..=(cy as usize + 6) {
        for x in (cx as usize - 6)..=(cx as usize + 6) {
            let dist = (x as f64 - cx).powi(2) + (y as f64 - cy).powi(2);
            pixels[y * edge + x] += (strength * (-dist / 8.0).exp()).round() as u8;
        }
    }
}

#[test]
fn star_alignment_writes_subpixel_offsets_and_excludes_a_failed_frame() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("field_.seq");
    let text = "S field_ 1 3 3 0 0 3\nL 1\nI 1 1\nI 2 1\nI 3 1\n";
    fs::write(&path, text).unwrap();
    star_field(&dir.path().join("field_1.fit"), (0.0, 0.0), false);
    star_field(&dir.path().join("field_2.fit"), (3.35, -2.6), true);
    byte_fits(&dir.path().join("field_3.fit"), 120, &vec![12; 120 * 120]);

    let sequence = Sequence::open(&path).unwrap();
    let options = StarOptions {
        layer: 0,
        included_only: false,
        minimum_pairs: 6,
        sigma: 5.0,
        roundness: 0.5,
    };
    let result = global_star_translation(&path, &sequence, options, |_, _| true).unwrap();
    assert_eq!(result.rejected, 1);
    assert_eq!(result.sequence.included_count(), 2);
    assert_eq!(fs::read_to_string(&path).unwrap(), text);

    let mut session = Session::new(dir.path()).unwrap();
    session.run(&b"requires 0.99.11\nregister field_ -norot -minpairs=6\nstack field_ sum -filter-included\n"[..], |_| {}).unwrap();
    let serialized = fs::read_to_string(&path).unwrap();
    let row = serialized
        .lines()
        .filter(|line| line.starts_with("R0 "))
        .nth(1)
        .unwrap();
    let values: Vec<f64> = row
        .split_ascii_whitespace()
        .skip(1)
        .map(|v| v.parse().unwrap())
        .collect();
    assert!((values[0] + 2.6).abs() < 0.08, "{row}");
    assert!((values[1] - 3.35).abs() < 0.08, "{row}");
    assert!(values[2] > 0.0 && values[3] >= values[2]);
    assert!(dir.path().join("field_stacked.fit").is_file());
}

#[test]
fn script_register_resamples_affine_and_projective_fields_and_compacts_the_sequence() {
    let dir = tempfile::tempdir().unwrap();
    let mut session = Session::new(dir.path()).unwrap();
    for (prefix, option, g, h) in [
        ("a_", "-transf=affine", 0.0, 0.0),
        ("p_", "", 0.0004, -0.00023),
    ] {
        let text = format!("S {prefix} 2 3 3 3 0 3\nL 1\nI 2 1\nI 8 1\nI 12 1\n");
        fs::write(dir.path().join(format!("{prefix}.seq")), &text).unwrap();
        let reference = dir.path().join(format!("{prefix}002.fit"));
        star_field(&reference, (0.0, 0.0), false);
        render_field(
            &dir.path().join(format!("{prefix}008.fit")),
            |(x, y)| {
                let z = 1.0 + g * x + h * y;
                (
                    (0.984 * x - 0.107 * y + 8.0) / z,
                    (0.106 * x + 1.002 * y - 6.0) / z,
                )
            },
            true,
        );
        byte_fits(
            &dir.path().join(format!("{prefix}012.fit")),
            120,
            &vec![12; 14400],
        );
        let script = format!(
            "requires 0.99.11\nregister {prefix} -minpairs=6 {option}\nstack r_{prefix} sum\n"
        );
        session.run(script.as_bytes(), |_| {}).unwrap();
        let out = Sequence::open(dir.path().join(format!("r_{prefix}.seq"))).unwrap();
        assert_eq!(
            out.frames().iter().map(|f| f.number()).collect::<Vec<_>>(),
            [2, 8]
        );
        assert_eq!(out.integer_shifts('0').unwrap(), [(0, 0), (0, 0)]);
        assert_eq!(
            fs::read_to_string(dir.path().join(format!("{prefix}.seq"))).unwrap(),
            text
        );
        assert_eq!(
            fs::read(reference).unwrap(),
            fs::read(dir.path().join(format!("r_{prefix}002.fit"))).unwrap()
        );
        let warped = FitsImage::open(dir.path().join(format!("r_{prefix}008.fit"))).unwrap();
        assert_eq!(warped.bitpix(), 8);
        let pixels = warped.plane(0).unwrap();
        for (x, y) in STARS {
            let mut peak = (0.0, 0, 0);
            for row in y as usize - 3..=y as usize + 3 {
                for column in x as usize - 3..=x as usize + 3 {
                    let pixel = pixels[row * 120 + column];
                    if pixel > peak.0 {
                        peak = (pixel, column, row);
                    }
                }
            }
            // The upstream PSF's transposed subpixel residuals can move a
            // recovered peak off its ideal pixel. Exact output is exercised
            // separately against the original executable.
            assert!(
                peak.1.abs_diff(x as usize) <= 1 && peak.2.abs_diff(y as usize) <= 1,
                "{prefix}: expected peak near {x},{y}, got {},{}",
                peak.1,
                peak.2
            );
            assert!(peak.0 > 120.0);
        }
    }
}

#[test]
fn output_collision_and_cancellation_do_not_leave_partial_registration() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("field_.seq");
    let sequence = Sequence::parse("S field_ 1 2 2 0 0 3\nL 1\nI 1 1\nI 2 1\n").unwrap();
    star_field(&dir.path().join("field_1.fit"), (0.0, 0.0), false);
    star_field(&dir.path().join("field_2.fit"), (3.35, -2.6), false);
    let opts = StarOptions {
        layer: 0,
        included_only: false,
        minimum_pairs: 6,
        sigma: 5.0,
        roundness: 0.5,
    };
    let existing = dir.path().join("r_field_2.fit");
    fs::write(&existing, b"keep").unwrap();
    let run = |cancel: bool| {
        global_star_sequence(&path, &sequence, opts, Transform::Shift, "r_", |done, _| {
            !cancel || done == 0
        })
    };
    assert!(matches!(run(false), Err(e) if e.kind()==ErrorKind::AlreadyExists));
    assert!(matches!(run(true), Err(e) if e.kind()==ErrorKind::Interrupted));
    assert_eq!(fs::read(&existing).unwrap(), b"keep");
    assert!(!dir.path().join("r_field_1.fit").exists());
    assert!(!dir.path().join("r_field_.seq").exists());
}

#[test]
fn tiny_blank_frames_do_not_generate_stars() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("flat_.seq");
    let sequence = Sequence::parse("S flat_ 1 2 2 0 0 3\nL 1\nI 1 1\nI 2 1\n").unwrap();
    byte_fits(&dir.path().join("flat_1.fit"), 9, &[12; 81]);
    let options = StarOptions {
        layer: 0,
        included_only: false,
        minimum_pairs: 3,
        sigma: 5.0,
        roundness: 0.5,
    };
    assert!(
        matches!(global_star_translation(&path, &sequence, options, |_, _| true),
        Err(e) if e.to_string().contains("not enough stars"))
    );
}

#[test]
fn out_of_bounds_and_cancellation_leave_descriptor_unchanged() {
    let dir = tempfile::tempdir().unwrap();
    let input = dir.path().join("bad_.seq");
    let text = "S bad_ 1 2 2 0 0 3\nL 1\nI 1 1\nI 2 1\n";
    fs::write(&input, text).unwrap();
    impulse_fits(&dir.path().join("bad_1.fit"), 8, (3, 4));
    let seq = Sequence::open(&input).unwrap();
    let options = Options {
        selection: Square {
            x: 3,
            y: 0,
            edge: 8,
        },
        layer: 0,
        included_only: false,
    };
    assert!(
        matches!(image_pattern(&input, &seq, options, |_, _| true), Err(e) if e.kind() == ErrorKind::InvalidInput)
    );
    assert!(
        matches!(image_pattern(&input, &seq, options, |_, _| false), Err(e) if e.kind() == ErrorKind::Interrupted)
    );
    assert_eq!(fs::read_to_string(input).unwrap(), text);
}
