// SPDX-License-Identifier: GPL-3.0-or-later
// Golden arithmetic follows Siril 0.99.11 (5a770750),
// filters/cosmetic_correction.c and core/command.c; no runtime oracle required.

use siril_core::{
    cosmetic::{find_and_repair, find_hot, parse_list, repair, repair_cfa},
    fits::FitsImage,
};

fn frame(width: usize, height: usize, channels: usize, float: bool, samples: &[f64]) -> FitsImage {
    assert_eq!(samples.len(), width * height * channels);
    let mut bytes = Vec::new();
    let mut cards = vec![
        ("SIMPLE", "T".to_owned()),
        ("BITPIX", if float { "-32" } else { "16" }.to_owned()),
        ("NAXIS", if channels == 1 { "2" } else { "3" }.to_owned()),
        ("NAXIS1", width.to_string()),
        ("NAXIS2", height.to_string()),
    ];
    if channels != 1 {
        cards.push(("NAXIS3", channels.to_string()));
    }
    if !float {
        cards.push(("BZERO", "32768".to_owned()));
        cards.push(("BSCALE", "1".to_owned()));
    }
    for (key, value) in cards {
        bytes.extend(format!("{:<80}", format!("{key:<8}= {value:>20}")).bytes());
    }
    bytes.extend(format!("{:<80}", "END").bytes());
    bytes.resize(2880, b' ');
    for &value in samples {
        if float {
            bytes.extend((value as f32).to_be_bytes());
        } else {
            bytes.extend(((value as u16) ^ 0x8000).to_be_bytes());
        }
    }
    bytes.resize(bytes.len().next_multiple_of(2880), 0);
    FitsImage::read(bytes.as_slice()).unwrap()
}

fn native(list: &siril_core::cosmetic::CosmeticList) -> String {
    let mut bytes = Vec::new();
    list.write(&mut bytes).unwrap();
    String::from_utf8(bytes).unwrap()
}

#[test]
fn find_hot_reads_current_dark_without_mutation_and_writes_top_origin_coordinates() {
    let mut pixels = vec![100.0; 49];
    pixels[1] = 1000.0;
    pixels[6 * 7 + 4] = 1.0;
    let mut image = frame(7, 7, 1, false, &pixels);
    let range = image.min_max();
    // Median 100; sample sigma is between 100 and 140. Thus cold=.5
    // selects 1, hot=3 selects 1000, and no background sample is selected.
    let list = find_hot(&image, 0.5, 3.0).unwrap();
    assert_eq!(list.len(), 2);
    assert_eq!(native(&list), "P 1 6 H\nP 4 0 C\n");
    assert_eq!(image.samples(), pixels);
    assert_eq!(image.min_max(), range);
    repair(&mut image, &parse_list(&native(&list)).unwrap()).unwrap();
    assert_eq!(image.samples(), &[100.0; 49]);
    assert_eq!(image.min_max(), (100.0, 100.0));
}

#[test]
fn find_hot_uses_inclusive_thresholds_and_minus_one_not_zero_disables_detection() {
    let image = frame(3, 3, 1, false, &[100.0; 9]);
    assert!(find_hot(&image, -1.0, -1.0).unwrap().is_empty());
    assert_eq!(find_hot(&image, -1.0, 0.0).unwrap().len(), 9);
    assert_eq!(find_hot(&image, 0.0, -1.0).unwrap().len(), 9);
    // When both inclusive thresholds coincide, the C code gives hot priority.
    assert!(native(&find_hot(&image, 0.0, 0.0).unwrap()).lines().all(|line| line.ends_with(" H")));
    let rgb = frame(3, 3, 3, false, &[100.0; 27]);
    assert!(find_hot(&rgb, 3.0, 3.0).is_err());
}

#[test]
fn find_hot_clamps_float_thresholds_to_zero_and_one() {
    let mut pixels = [0.5; 9];
    pixels[0] = 1.5;
    pixels[8] = -0.125;
    let image = frame(3, 3, 1, true, &pixels);
    assert_eq!(native(&find_hot(&image, 100.0, 100.0).unwrap()), "P 0 2 H\nP 2 0 C\n");
    assert_eq!(image.samples(), pixels);
}

#[test]
fn automatic_correction_repairs_cold_and_hot_and_refreshes_range() {
    let mut pixels = [100.0; 81];
    pixels[2 * 9 + 2] = 900.0;
    pixels[6 * 9 + 6] = 1.0;
    let mut image = frame(9, 9, 1, false, &pixels);
    assert_eq!(find_and_repair(&mut image, 3.0, 3.0, false).unwrap(), 2);
    assert_eq!(image.samples(), &[100.0; 81]);
    assert_eq!(image.min_max(), (100.0, 100.0));
}

#[test]
fn automatic_correction_keeps_rgb_statistics_and_writes_channel_local() {
    let mut pixels = vec![100.0; 81];
    pixels.extend([200.0; 81]);
    pixels.extend([300.0; 81]);
    pixels[40] = 900.0;
    pixels[81 + 40] = 1.0;
    let mut image = frame(9, 9, 3, false, &pixels);
    assert_eq!(find_and_repair(&mut image, 3.0, 3.0, false).unwrap(), 2);
    assert_eq!(image.plane(0).unwrap(), &[100.0; 81]);
    assert_eq!(image.plane(1).unwrap(), &[200.0; 81]);
    assert_eq!(image.plane(2).unwrap(), &[300.0; 81]);
    assert_eq!(image.min_max(), (100.0, 300.0));
}

#[test]
fn automatic_local_structure_veto_preserves_a_bright_three_by_three_feature() {
    let mut pixels = [100.0; 81];
    for y in 3..=5 {
        for x in 3..=5 {
            pixels[y * 9 + x] = 1000.0;
        }
    }
    let mut image = frame(9, 9, 1, false, &pixels);
    // avgDev=100 and local median=100. Even the patch corners have a
    // 3x3-neighbor average 437.5, failing a < median + avgDev/2 (=150).
    assert_eq!(find_and_repair(&mut image, -1.0, 3.0, false).unwrap(), 0);
    assert_eq!(image.samples(), pixels);
}

#[test]
fn automatic_correction_reads_original_neighborhood_and_truncates_word_result() {
    let mut pixels = [100.0; 81];
    pixels[3 * 9 + 3] = 1.0;
    pixels[3 * 9 + 4] = 1000.0;
    let mut image = frame(9, 9, 1, false, &pixels);
    assert_eq!(find_and_repair(&mut image, 3.0, 3.0, false).unwrap(), 2);
    assert_eq!(image.samples()[3 * 9 + 3], 100.0);
    // The previously corrected cold pixel must still contribute 1, not 100:
    // (7*100 + 1)/8 = 87.625, cast directly to WORD by autoDetect.
    pixels[3 * 9 + 3] = 100.0;
    pixels[3 * 9 + 4] = 87.0;
    assert_eq!(image.samples(), pixels);
    assert_eq!(image.min_max(), (87.0, 100.0));
}

#[test]
fn automatic_float_correction_preserves_fractional_average() {
    let mut pixels = [0.5; 81];
    pixels[3 * 9 + 3] = 0.125;
    pixels[3 * 9 + 4] = 1.0;
    let mut image = frame(9, 9, 1, true, &pixels);
    assert_eq!(find_and_repair(&mut image, 3.0, 3.0, false).unwrap(), 2);
    pixels[3 * 9 + 3] = 0.5;
    pixels[3 * 9 + 4] = 0.453125; // (7*.5 + .125)/8, exactly binary-representable.
    assert_eq!(image.samples(), pixels);
    assert_eq!(image.min_max(), (0.453125, 0.5));
}

#[test]
fn automatic_and_native_cfa_correction_use_same_parity_even_at_edges() {
    let mut pixels = [1000.0; 81];
    for y in (0..9).step_by(2) {
        for x in (0..9).step_by(2) {
            pixels[y * 9 + x] = 100.0;
        }
    }
    let expected = pixels;
    pixels[0] = 65000.0;
    pixels[40] = 64000.0;
    let mut automatic = frame(9, 9, 1, false, &pixels);
    assert_eq!(find_and_repair(&mut automatic, -1.0, 2.0, true).unwrap(), 2);
    assert_eq!(automatic.samples(), expected);
    let mut listed = frame(9, 9, 1, false, &pixels);
    repair_cfa(&mut listed, &parse_list("P 0 8 H\nP 4 4 H\n").unwrap()).unwrap();
    assert_eq!(listed.samples(), expected);
    assert_eq!(listed.min_max(), (100.0, 1000.0));
}

#[test]
fn native_points_clip_neighborhoods_and_distinguish_hot_mean_from_cold_median() {
    let pixels = [900.0, 10.0, 20.0, 30.0, 40.0, 50.0, 60.0, 70.0, 80.0];
    let mut hot = frame(3, 3, 1, false, &pixels);
    repair(&mut hot, &parse_list("P 0 2\n").unwrap()).unwrap();
    assert_eq!(hot.samples()[0], 27.0); // round((10+30+40)/3)
    let mut cold = frame(3, 3, 1, false, &pixels);
    repair(&mut cold, &parse_list("P 2 0 C\n").unwrap()).unwrap();
    assert_eq!(cold.samples()[8], 45.0); // middle pair of 10,20,30,40,50,60,70,900
    let fractional = [10.0, 11.0, 10.0, 11.0, 900.0, 10.0, 11.0, 10.0, 11.0];
    let mut hot = frame(3, 3, 1, false, &fractional);
    let mut cold = hot.clone();
    repair(&mut hot, &parse_list("P 1 1 H\n").unwrap()).unwrap();
    repair(&mut cold, &parse_list("P 1 1 C\n").unwrap()).unwrap();
    assert_eq!(hot.samples()[4], 11.0); // hot mean 10.5 is rounded
    assert_eq!(cold.samples()[4], 10.0); // cold median 10.5 is cast to WORD
}

#[test]
fn native_lists_roundtrip_point_line_column_records_and_apply_display_orientation() {
    let text = "# native records\nP 2 0\nL 1 0 C\nC 0 12.5 H\n";
    let list = parse_list(text).unwrap();
    assert_eq!(list.len(), 3);
    assert_eq!(native(&list), "P 2 0 H\nL 1 0 C\nC 0 12.5 H\n");
    assert_eq!(parse_list(&native(&list)).unwrap(), list);

    let mut rows = frame(4, 3, 1, false, &[
        10.0, 20.0, 30.0, 40.0,
        1000.0, 1000.0, 1000.0, 1000.0,
        50.0, 60.0, 70.0, 80.0,
    ]);
    // L's C type and dirty field are ignored; exclude the entire bad row.
    repair(&mut rows, &parse_list("L 1 123 C\n").unwrap()).unwrap();
    assert_eq!(rows.samples(), &[
        10.0, 20.0, 30.0, 40.0,
        35.0, 40.0, 50.0, 55.0,
        50.0, 60.0, 70.0, 80.0,
    ]);
    let mut columns = frame(4, 3, 1, false, &[
        1000.0, 10.0, 20.0, 30.0,
        1000.0, 40.0, 50.0, 60.0,
        1000.0, 70.0, 80.0, 90.0,
    ]);
    repair(&mut columns, &parse_list("C 0 0 C\n").unwrap()).unwrap();
    assert_eq!(columns.samples(), &[
        25.0, 10.0, 20.0, 30.0,
        40.0, 40.0, 50.0, 60.0,
        55.0, 70.0, 80.0, 90.0,
    ]);
    // Display-top L 0 maps to the last stored row, not the first.
    repair(&mut rows, &parse_list("L 0 0\n").unwrap()).unwrap();
    assert_eq!(&rows.samples()[8..], &[38.0, 42.0, 48.0, 53.0]);
}

#[test]
fn native_cfa_line_repair_excludes_other_bayer_rows_and_native_rgb_only_changes_red() {
    let mut pixels = [0.0; 25];
    for y in 0..5 {
        for x in 0..5 {
            pixels[y * 5 + x] = if y == 2 { 900.0 } else if y % 2 != 0 {
                1000.0
            } else if x % 2 == 0 { 100.0 } else { 200.0 };
        }
    }
    let mut image = frame(5, 5, 1, false, &pixels);
    repair_cfa(&mut image, &parse_list("L 2 0\n").unwrap()).unwrap();
    assert_eq!(&image.samples()[10..15], &[100.0, 200.0, 100.0, 200.0, 100.0]);

    let mut rgb_pixels = vec![100.0; 9];
    rgb_pixels.extend([200.0; 9]);
    rgb_pixels.extend([300.0; 9]);
    rgb_pixels[4] = 900.0;
    let mut rgb = frame(3, 3, 3, false, &rgb_pixels);
    repair(&mut rgb, &parse_list("P 1 1 H\n").unwrap()).unwrap();
    assert_eq!(rgb.plane(0).unwrap(), &[100.0; 9]);
    assert_eq!(rgb.plane(1).unwrap(), &[200.0; 9]);
    assert_eq!(rgb.plane(2).unwrap(), &[300.0; 9]);
}

#[test]
fn malformed_and_out_of_bounds_lists_return_errors_without_panics_or_bad_writes() {
    for content in [
        "\n", " ", "1 2", "P 1", "L 1", "C 1", "Q 1 2", " P 1 2",
        "P nan 1", "P 1 inf", "L NaN 0", "C 0 -inf", "P -1 0", "P 0 -1",
    ] {
        assert!(parse_list(content).is_err(), "{content:?}");
    }
    assert!(parse_list("").unwrap().is_empty());
    // Explicit non-H types are cold, just as in the native sscanf consumer.
    assert_eq!(native(&parse_list("P 1 2 X trailing text\n").unwrap()), "P 1 2 C\n");
    for content in ["P 3 0 H", "P 0 3 H", "L 3 0", "C 3 0", "P 1e100 0 H"] {
        let mut image = frame(3, 3, 1, false, &[100.0; 9]);
        assert!(repair(&mut image, &parse_list(content).unwrap()).is_err());
        assert_eq!(image.samples(), &[100.0; 9]);
        assert_eq!(image.min_max(), (100.0, 100.0));
    }
    let mut single = frame(1, 1, 1, false, &[100.0]);
    assert!(repair(&mut single, &parse_list("P 0 0 H").unwrap()).is_err());
    assert_eq!(single.samples(), &[100.0]);
    let mut tiny_cfa = frame(2, 2, 1, false, &[100.0; 4]);
    assert!(repair_cfa(&mut tiny_cfa, &parse_list("P 0 0 H").unwrap()).is_err());
    assert_eq!(tiny_cfa.samples(), &[100.0; 4]);
}
