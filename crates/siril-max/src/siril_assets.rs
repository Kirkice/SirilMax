// SPDX-License-Identifier: GPL-3.0-or-later
//! Original artwork from Siril's pinned `pixmaps/`; see the asset notice.

use gpui::RenderImage;
use std::{
    collections::BTreeMap,
    sync::{Arc, OnceLock},
};

const ARTWORK: &[(&str, &[u8])] = &[
    ("siril", include_bytes!("../assets/siril-09911/siril.svg")),
    ("histo", include_bytes!("../assets/siril-09911/histo.svg")),
    ("neg", include_bytes!("../assets/siril-09911/neg.svg")),
    ("cm", include_bytes!("../assets/siril-09911/cm.svg")),
    (
        "mirrorx",
        include_bytes!("../assets/siril-09911/mirrorx_dark.svg"),
    ),
    (
        "mirrory",
        include_bytes!("../assets/siril-09911/mirrory_dark.svg"),
    ),
    (
        "rotate-acw",
        include_bytes!("../assets/siril-09911/rotate-acw_dark.svg"),
    ),
    (
        "rotate-cw",
        include_bytes!("../assets/siril-09911/rotate-cw_dark.svg"),
    ),
    (
        "starfinder",
        include_bytes!("../assets/siril-09911/starfinder_dark.svg"),
    ),
    (
        "photometry",
        include_bytes!("../assets/siril-09911/photometry_dark.svg"),
    ),
    (
        "astrometry",
        include_bytes!("../assets/siril-09911/astrometry_dark.svg"),
    ),
    (
        "wcs-grid",
        include_bytes!("../assets/siril-09911/wcs-grid_dark.svg"),
    ),
    (
        "tilt",
        include_bytes!("../assets/siril-09911/tilt_dark.svg"),
    ),
    ("list", include_bytes!("../assets/siril-09911/list.svg")),
    (
        "export",
        include_bytes!("../assets/siril-09911/export_dark.svg"),
    ),
    ("sum", include_bytes!("../assets/siril-09911/sum_dark.svg")),
];

pub fn icon(name: &str) -> Option<Arc<RenderImage>> {
    static IMAGES: OnceLock<BTreeMap<&'static str, Arc<RenderImage>>> = OnceLock::new();
    IMAGES
        .get_or_init(|| {
            ARTWORK
                .iter()
                .filter_map(|&(key, bytes)| {
                    raster(bytes, if key == "siril" { 256 } else { 48 })
                        .map(|icon| (key, Arc::new(icon)))
                })
                .collect()
        })
        .get(name)
        .cloned()
}

pub(crate) fn raster(bytes: &[u8], edge: u32) -> Option<RenderImage> {
    let tree = resvg::usvg::Tree::from_data(bytes, &resvg::usvg::Options::default()).ok()?;
    let width = tree.size().width();
    let height = tree.size().height();
    let scale = edge as f32 / width.max(height);
    let tx = (edge as f32 - width * scale) * 0.5;
    let ty = (edge as f32 - height * scale) * 0.5;
    let mut canvas = resvg::tiny_skia::Pixmap::new(edge, edge)?;
    resvg::render(
        &tree,
        resvg::tiny_skia::Transform::from_row(scale, 0., 0., scale, tx, ty),
        &mut canvas.as_mut(),
    );
    let mut pixels = canvas.take();
    for p in pixels.chunks_exact_mut(4) {
        p.swap(0, 2);
    }
    let image = image::RgbaImage::from_raw(edge, edge, pixels)?;
    Some(RenderImage::new(vec![image::Frame::new(image)]))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn all_pinned_icons_can_be_drawn() {
        for &(name, _) in ARTWORK {
            assert!(icon(name).is_some(), "{name}");
        }
    }
}
