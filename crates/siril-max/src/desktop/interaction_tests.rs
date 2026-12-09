// SPDX-License-Identifier: GPL-3.0-or-later
use super::*;
use gpui::{TestAppContext, VisualTestContext};

fn click(cx: &mut VisualTestContext, id: &'static str) {
    let bounds = cx
        .debug_bounds(id)
        .unwrap_or_else(|| panic!("missing rendered control {id}"));
    cx.simulate_click(bounds.center(), Default::default());
    cx.run_until_parked();
}
fn check(cx: &mut TestAppContext, classic: bool) {
    let tmp = tempfile::tempdir().unwrap();
    let input = tmp.path().join("source.fit");
    let bytes = include_bytes!("../../../siril-core/tests/data/denoise-striped-u16.fit");
    std::fs::write(&input, bytes).unwrap();
    let (_, cx) = cx.add_window_view(|_, cx| Workspace::new(cx, classic));
    cx.simulate_resize(size(px(1376.), px(835.)));
    cx.run_until_parked();
    click(cx, if classic { "open" } else { "workbench-open" });
    assert!(cx.did_prompt_for_paths());
    cx.simulate_path_prompt_response(|_| Some(vec![input.clone()]));
    cx.run_until_parked();
    click(cx, if classic { "processing" } else { "Denoise" });
    click(cx, "Median");
    click(cx, "apply-filter");
    let save = if classic { "save" } else { "workbench-save" };
    for (name, golden) in [
        (
            "filtered",
            &include_bytes!("../../../siril-core/tests/data/pinned-median3-u16.fit")[..],
        ),
        ("restored", &bytes[..]),
    ] {
        if name == "restored" {
            click(cx, "undo-filter");
        }
        let path = tmp.path().join(format!("{name}.fit"));
        click(cx, save);
        assert!(cx.did_prompt_for_new_path());
        cx.simulate_new_path_selection(|_| Some(path.clone()));
        cx.run_until_parked();
        let actual = FitsImage::open(path).unwrap();
        let expected = FitsImage::read(golden).unwrap();
        for c in 0..3 {
            assert_eq!(
                actual.plane(c).unwrap(),
                expected.plane(c).unwrap(),
                "{name} channel {c}"
            );
        }
    }
    assert_eq!(std::fs::read(&input).unwrap().as_slice(), bytes);
}
#[gpui::test]
fn workbench_median_apply_save_undo(cx: &mut TestAppContext) {
    check(cx, false)
}
#[gpui::test]
fn classic_median_apply_save_undo(cx: &mut TestAppContext) {
    check(cx, true)
}
