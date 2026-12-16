use siril_core::script::Session;
use std::fs;
use std::path::Path;

fn word_frame(path: &Path, value: u16) {
    let mut bytes = Vec::new();
    for (key, value) in [("SIMPLE", "T"), ("BITPIX", "16"),
        ("NAXIS", "2"), ("NAXIS1", "2"), ("NAXIS2", "2"),
        ("BZERO", "32768"), ("BSCALE", "1")] {
        bytes.extend(format!("{:<80}", format!("{key:<8}= {value:>20}")).bytes());
    }
    bytes.extend(format!("{:<80}", "END").bytes());
    bytes.resize(2880, b' ');
    for _ in 0..4 { bytes.extend(((i32::from(value) - 32768) as i16).to_be_bytes()); }
    bytes.resize(5760, 0);
    fs::write(path, bytes).unwrap();
}

#[test]
fn sparse_export_preserves_descriptor_positions_current_image_and_clears_selection() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("light_.seq"), "S 'light_' 7 3 2 0 0 3\nL 1\nI 7 1\nI 9 0\nI 12 1\n").unwrap();
    for (number, value) in [(7, 1000), (9, 2000), (12, 3000)] {
        word_frame(&dir.path().join(format!("light_{number}.fit")), value);
    }
    let mut session = Session::new(dir.path()).unwrap();
    session.command_line("load light_7.fit", |_| {}).unwrap();
    session.command_line("boxselect 0 0 1 1", |_| {}).unwrap();
    session.command_line("seqstat light_ report.tsv main", |_| {}).unwrap();
    let report = fs::read_to_string(dir.path().join("report.tsv")).unwrap();
    let rows: Vec<_> = report.lines().skip(1).map(|line| line.split('\t').collect::<Vec<_>>()).collect();
    assert_eq!(rows.iter().map(|row| (row[0], row[1])).collect::<Vec<_>>(), [("1", "0"), ("3", "0")]);
    assert_eq!(rows[0][2], "1.525902e-02");
    assert_eq!(rows[1][2], "4.577707e-02");
    assert_eq!(&rows[0][8..], ["0.000000e+00"; 3]);
    assert_eq!(session.image().unwrap().plane(0).unwrap(), &[1000.0; 4]);
    assert!(session.command_line("crop", |_| {}).is_err());
    let descriptor = fs::read_to_string(dir.path().join("light_.seq")).unwrap();
    assert!(descriptor.lines().any(|line| line.starts_with("M0-2 ")));
    assert!(!descriptor.lines().any(|line| line.starts_with("M0-1 ")));
}

#[test]
fn incomplete_main_cache_is_recomputed_and_complete_cache_preserves_normalization() {
    let dir = tempfile::tempdir().unwrap();
    word_frame(&dir.path().join("light_1.fit"), 1000);
    fs::write(dir.path().join("light_.seq"), "S 'light_' 1 1 1 0 0 3\nL 1\nI 1 1\nM0-0 4 4 2000 2000 0 -999999 -999999 -999999 17 19 2000 2000 65535 0\n").unwrap();
    let mut session = Session::new(dir.path()).unwrap();
    session.run(&b"seqstat light_ main.tsv main\nseqstat light_ basic.tsv MAIN main\n"[..], |_| {}).unwrap();
    let main = fs::read_to_string(dir.path().join("main.tsv")).unwrap();
    let row: Vec<_> = main.lines().nth(1).unwrap().split('\t').collect();
    assert_eq!((row[2], row[3]), ("1.525902e-02", "1.525902e-02"));
    assert_eq!(&row[8..], ["0.000000e+00"; 3]);
    let basic = fs::read_to_string(dir.path().join("basic.tsv")).unwrap();
    assert_eq!(basic.lines().next().unwrap(), "image\tchan\tmean\tmedian\tsigma\tmin\tmax\tnoise");
    let descriptor = fs::read_to_string(dir.path().join("light_.seq")).unwrap();
    let cached: Vec<_> = descriptor.lines().find(|line| line.starts_with("M0-0 ")).unwrap().split_whitespace().collect();
    assert_eq!((&cached[9..11], cached[6], cached[7]), (&["-999999", "-999999"][..], "0", "0"));
    fs::write(dir.path().join("light_.seq"), "S 'light_' 1 1 1 0 0 3\nL 1\nI 1 1\nM0-0 4 4 2000 2000 0 21 22 23 17 19 2000 2000 65535 0\n").unwrap();
    session.command_line("seqstat light_ complete.tsv main", |_| {}).unwrap();
    let complete = fs::read_to_string(dir.path().join("complete.tsv")).unwrap();
    let row: Vec<_> = complete.lines().nth(1).unwrap().split('\t').collect();
    assert_eq!((row[2], row[8], row[10]), ("3.051804e-02", "3.204395e-04", "3.509575e-04"));
    let descriptor = fs::read_to_string(dir.path().join("light_.seq")).unwrap();
    let cached: Vec<_> = descriptor.lines().find(|line| line.starts_with("M0-0 ")).unwrap().split_whitespace().collect();
    assert_eq!(&cached[9..11], ["17", "19"]);
}

#[test]
fn null_and_empty_selection_finalize_reports_but_output_failure_keeps_sidecar() {
    for included in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        word_frame(&dir.path().join("light_1.fit"), 0);
        fs::write(dir.path().join("light_.seq"), format!("S 'light_' 1 1 {} 0 0 3\nL 1\nI 1 {}\n", usize::from(included), usize::from(included))).unwrap();
        let mut session = Session::new(dir.path()).unwrap();
        assert!(session.command_line("seqstat light_ report.tsv", |_| {}).is_err());
        assert_eq!(fs::read_to_string(dir.path().join("report.tsv")).unwrap(), "image\tchan\tmean\tmedian\tsigma\tmin\tmax\tnoise\n");
    }
    let dir = tempfile::tempdir().unwrap();
    word_frame(&dir.path().join("light_1.fit"), 1000);
    let descriptor = "S 'light_' 1 1 1 0 0 3\nL 1\nI 1 1\n";
    fs::write(dir.path().join("light_.seq"), descriptor).unwrap();
    let mut session = Session::new(dir.path()).unwrap();
    assert!(session.command_line("seqstat light_ missing/report.tsv", |_| {}).is_err());
    assert_eq!(fs::read_to_string(dir.path().join("light_.seq")).unwrap(), descriptor);
}
