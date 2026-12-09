// SPDX-License-Identifier: GPL-3.0-or-later
//! Siril Max's workbench shell. Both shells share the same Workspace actions.

use super::*;
use gpui::{Div, FontWeight, Stateful};
use std::{borrow::Cow, collections::BTreeMap, sync::OnceLock};

pub(super) const BASE: u32 = 0x17191d;
pub(super) const CANVAS: u32 = 0x131518;
pub(super) const SURFACE: u32 = 0x1d1f24;
pub(super) const FOREGROUND: u32 = 0xeeeef0;
const SIDE: u32 = 0x14161a;
const BORDER: u32 = 0x30343c;
const RAISED: u32 = 0x25282f;
const HOVER: u32 = 0x30343d;
const SELECT: u32 = 0x28364b;
const ACCENT: u32 = 0xa6c5ec;
const SUBTLE: u32 = 0xa2a7b1;
const SUCCESS: u32 = 0xa6bd91;
const WARNING: u32 = 0xe5c07b;
const DANGER: u32 = 0xf3958a;
const MONO: &str = "JetBrains Mono";

pub(super) fn load_fonts(cx: &mut App) {
    let fonts: Vec<Cow<'static, [u8]>> = vec![
        Cow::Borrowed(include_bytes!("../../assets/fonts/Geist.ttf")),
        Cow::Borrowed(include_bytes!(
            "../../assets/fonts/JetBrainsMono-Variable.ttf"
        )),
    ];
    if let Err(error) = cx.text_system().add_fonts(fonts) {
        eprintln!("Could not load the bundled workbench fonts: {error}");
    }
}

// Original path drawings using the rounded 24px outline vocabulary of the
// reference workbench. Do not copy any of its application or brand graphics.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Glyph {
    Open,
    Save,
    Close,
    Import,
    Frames,
    Calibrate,
    Align,
    Plot,
    Stack,
    Console,
    Image,
    Fit,
    Actual,
    Stop,
    Reticle,
}

impl Glyph {
    fn path(self) -> &'static str {
        match self {
            Self::Open => {
                "M3 19V6q0-2 2-2h4l3 3h6q2 0 2 2v2 M3 19q0 1 1 1h14q1 0 2-2l2-6q0-1-1-1H8q-1 0-1.5 1L3 19"
            }
            Self::Save => "M4 4h12l4 4v12H4z M8 4v6h8V4 M8 20v-6h8v6",
            Self::Close => "M6 6l12 12M18 6 6 18",
            Self::Import => "M4 15v4q0 1 1 1h14q1 0 1-1v-4 M12 4v11m-4-4 4 4 4-4",
            Self::Frames => "M7 7h13v13H7z M4 16V4h12 M10 16l3-3 2 2 2-2 3 3",
            Self::Calibrate => "M4 6h16M4 12h16M4 18h16 M8 4v4m8 2v4m-6 2v4",
            Self::Align => "M8 3H4v4 M16 3h4v4 M4 17v4h4 M20 17v4h-4 M12 8v8 M8 12h8",
            Self::Plot => "M4 4v16h16 M7 15l4-5 3 3 5-6",
            Self::Stack => "M3 8l9-5 9 5-9 5z M3 12l9 5 9-5 M3 16l9 5 9-5",
            Self::Console => "M4 5h16v14H4z M7 9l3 3-3 3 M13 15h4",
            Self::Image => "M4 4h16v16H4z M4 16l5-5 4 4 3-3 4 4 M15 8h.01",
            Self::Fit => "M8 4H4v4 M16 4h4v4 M4 16v4h4 M20 16v4h-4 M8 8h8v8H8z",
            Self::Actual => "M4 4h16v16H4z M8 10l2-1v6 M14 10l2-1v6",
            Self::Stop => "M7 7h10v10H7z",
            Self::Reticle => {
                "M21 12a9 9 0 1 1-18 0 9 9 0 0 1 18 0z M12 1v5m0 12v5M1 12h5m12 0h5 M12 9l.8 2.2L15 12l-2.2.8L12 15l-.8-2.2L9 12l2.2-.8z"
            }
        }
    }
}

fn glyph(icon: Glyph, color: u32, edge: f32) -> Div {
    static CACHE: OnceLock<std::sync::Mutex<BTreeMap<(Glyph, u32), Arc<RenderImage>>>> =
        OnceLock::new();
    let image = CACHE.get_or_init(Default::default).lock().ok().and_then(|mut cache| {
        if let Some(texture) = cache.get(&(icon, color)) {
            return Some(texture.clone());
        }
        let source = format!(r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" width="24" height="24"><path d="{}" fill="none" stroke="#{:06x}" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"/></svg>"##, icon.path(), color);
        let texture = Arc::new(crate::siril_assets::raster(source.as_bytes(), 48)?);
        cache.insert((icon, color), texture.clone());
        Some(texture)
    });
    div()
        .w(px(edge))
        .h(px(edge))
        .flex_none()
        .when_some(image, |el, texture| {
            el.child(img(texture).size_full().object_fit(ObjectFit::Contain))
        })
}

fn caption(label: &'static str) -> Div {
    div()
        .text_size(px(10.))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(rgb(SUBTLE))
        .child(label)
}

fn keycap(key: &'static str) -> Div {
    div()
        .px(px(5.))
        .py(px(1.))
        .rounded(px(4.))
        .border_1()
        .border_color(rgb(BORDER))
        .font_family(MONO)
        .text_size(px(10.))
        .text_color(rgb(SUBTLE))
        .child(key)
}

fn tag(text: impl Into<gpui::SharedString>) -> Div {
    div()
        .rounded(px(4.))
        .px(px(6.))
        .py(px(2.))
        .border_1()
        .border_color(rgb(BORDER))
        .bg(rgb(RAISED))
        .font_family(MONO)
        .text_size(px(10.))
        .text_color(rgb(SUBTLE))
        .child(text.into())
}

pub(super) fn button(
    id: &'static str,
    label: &'static str,
    selected: bool,
    enabled: bool,
) -> Stateful<Div> {
    div()
        .id(id)
        .debug_selector(|| id.into())
        .flex_none()
        .max_w_full()
        .px_2()
        .py(px(5.))
        .rounded(px(5.))
        .border_1()
        .border_color(rgb(if selected { 0x537493 } else { BORDER }))
        .bg(rgb(if selected { SELECT } else { RAISED }))
        .text_size(px(12.))
        .text_color(rgb(if selected {
            ACCENT
        } else if enabled {
            FOREGROUND
        } else {
            SUBTLE
        }))
        .when(enabled, |el| {
            el.cursor_pointer().hover(|style| style.bg(rgb(HOVER)))
        })
        .child(label)
}

fn action(
    id: &'static str,
    icon: Glyph,
    title: &'static str,
    enabled: bool,
    primary: bool,
) -> Stateful<Div> {
    let ink = if primary && enabled {
        0x142331
    } else if enabled {
        FOREGROUND
    } else {
        SUBTLE
    };
    div()
        .id(id)
        .debug_selector(|| id.into())
        .flex_none()
        .h(px(32.))
        .flex()
        .items_center()
        .gap(px(6.))
        .px(px(10.))
        .rounded(px(5.))
        .border_1()
        .border_color(rgb(if enabled && primary { ACCENT } else { BORDER }))
        .bg(rgb(if enabled && primary { ACCENT } else { RAISED }))
        .text_size(px(12.))
        .text_color(rgb(ink))
        .when(enabled, |el| {
            el.cursor_pointer()
                .hover(|style| style.bg(rgb(if primary { 0xc5dcf9 } else { HOVER })))
        })
        .child(glyph(icon, ink, 15.))
        .child(title)
}

fn nav_details(panel: Panel) -> (Glyph, &'static str, &'static str) {
    match panel {
        Panel::Conversion => (
            Glyph::Import,
            "Conversion",
            "Manage files for sequence conversion.",
        ),
        Panel::Sequence => (
            Glyph::Frames,
            "Sequence",
            "Review frames and the active sequence.",
        ),
        Panel::Preprocessing => (
            Glyph::Calibrate,
            "Pre-processing",
            "Calibrate using bias, dark and flat frames.",
        ),
        Panel::Registration => (
            Glyph::Align,
            "Registration",
            "Align frames by stars or a selected region.",
        ),
        Panel::Denoise => (
            Glyph::Calibrate,
            "Denoise",
            "Filter the current image; Save As to write the result.",
        ),
        Panel::Plot => (
            Glyph::Plot,
            "Plot",
            "Sequence plots are not implemented in this build.",
        ),
        Panel::Stacking => (
            Glyph::Stack,
            "Stacking",
            "Configure normalization, filters and rejection.",
        ),
        Panel::Console => (
            Glyph::Console,
            "Console",
            "Inspect processing messages and errors.",
        ),
    }
}

/// Opening a tool never obscures the viewer or resets its processing options.
#[derive(Default)]
pub(super) struct Docks {
    tool: Option<Panel>,
    console: bool,
}

impl Docks {
    const TOOLS: [Panel; 7] = [
        Panel::Conversion,
        Panel::Sequence,
        Panel::Preprocessing,
        Panel::Registration,
        Panel::Stacking,
        Panel::Denoise,
        Panel::Plot,
    ];

    pub(super) fn tool(&self) -> Option<Panel> {
        self.tool
    }

    pub(super) fn toggle(&mut self, panel: Panel) {
        if panel == Panel::Console {
            self.console = !self.console;
        } else if self.tool == Some(panel) {
            self.tool = None;
        } else {
            self.tool = Some(panel);
        }
    }

    pub(super) fn dismiss(&mut self) -> bool {
        self.tool.take().is_some() || std::mem::take(&mut self.console)
    }
}

fn tool_label(panel: Panel) -> &'static str {
    match panel {
        Panel::Conversion => "Convert",
        Panel::Sequence => "Sequence",
        Panel::Preprocessing => "Calibrate",
        Panel::Registration => "Align",
        Panel::Stacking => "Stack",
        Panel::Denoise => "Denoise",
        Panel::Plot => "Plot",
        Panel::Console => "Console",
    }
}

fn divider() -> Div {
    div().w(px(1.)).h(px(16.)).flex_none().bg(rgb(BORDER))
}

impl Workspace {
    pub(super) fn workbench(&self, window: &Window, cx: &mut Context<Self>) -> Div {
        let viewport = window.viewport_size();
        let width = f32::from(viewport.width);
        let dock_width = (width * 0.31).clamp(315., 395.).min(width * 0.47);
        let log_height = (f32::from(viewport.height) * 0.22).clamp(110., 190.);
        div()
            .size_full()
            .min_h_0()
            .flex()
            .flex_col()
            .child(self.workbench_header(cx))
            .child(self.workbench_tools(cx))
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .min_w_0()
                    .flex()
                    .gap_2()
                    .p_2()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .min_h_0()
                            .flex()
                            .flex_col()
                            .bg(rgb(CANVAS))
                            .border_1()
                            .border_color(rgb(BORDER))
                            .rounded(px(8.))
                            .overflow_hidden()
                            .child(self.workbench_image_header())
                            .child(self.viewport(window.scale_factor(), cx))
                            .when(self.document.is_some(), |viewer| {
                                viewer.child(self.workbench_view_controls(cx))
                            })
                            .when_some(self.sequence.as_ref(), |viewer, seq| {
                                viewer.child(self.workbench_frames(seq, cx))
                            }),
                    )
                    .when_some(self.docks.tool(), |body, tool| {
                        body.child(self.workbench_inspector(tool, dock_width, cx))
                    }),
            )
            .when(self.docks.console, |root| {
                root.child(self.workbench_console(log_height, cx))
            })
            .child(self.workbench_status(cx))
    }

    fn workbench_header(&self, cx: &mut Context<Self>) -> Div {
        let available = !self.busy && !self.picking;
        let has_image = self.document.is_some();
        div()
            .h(px(51.))
            .px(px(13.))
            .flex_none()
            .flex()
            .items_center()
            .gap(px(10.))
            .border_b_1()
            .border_color(rgb(BORDER))
            .bg(rgb(SIDE))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .flex_none()
                    .child(
                        div()
                            .w(px(29.))
                            .h(px(29.))
                            .flex_none()
                            .flex()
                            .items_center()
                            .justify_center()
                            .bg(rgb(RAISED))
                            .rounded(px(7.))
                            .child(glyph(Glyph::Stack, ACCENT, 19.)),
                    )
                    .child(
                        div()
                            .text_size(px(16.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child("Siril Max"),
                    ),
            )
            .child(div().w(px(1.)).h(px(18.)).bg(rgb(BORDER)).flex_none())
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_color(rgb(SUBTLE))
                    .text_sm()
                    .child("Image processing"),
            )
            .child(
                action("workbench-open", Glyph::Open, "Open…", available, true)
                    .when(available, |b| {
                        b.on_click(cx.listener(|this, _, w, cx| this.pick(w, cx)))
                    }),
            )
            .child(
                action(
                    "workbench-save",
                    Glyph::Save,
                    "Save as…",
                    available && has_image,
                    false,
                )
                .when(available && has_image, |b| {
                    b.on_click(cx.listener(|this, _, w, cx| this.save_as(w, cx)))
                }),
            )
            .when(has_image, |bar| {
                bar.child(
                    action(
                        "workbench-close",
                        Glyph::Close,
                        "Close image",
                        available,
                        false,
                    )
                    .when(available, |b| {
                        b.on_click(cx.listener(|this, _, w, cx| this.close(w, cx)))
                    }),
                )
            })
    }

    fn workbench_tools(&self, cx: &mut Context<Self>) -> Div {
        div()
            .min_h(px(44.))
            .px_3()
            .py_1()
            .flex_none()
            .flex()
            .flex_wrap()
            .items_center()
            .gap_1()
            .bg(rgb(BASE))
            .border_b_1()
            .border_color(rgb(BORDER))
            .child(caption("WORKFLOW").mr_2())
            .children(Docks::TOOLS.into_iter().map(|panel| {
                let (icon, title, _) = nav_details(panel);
                let active = self.docks.tool() == Some(panel);
                div()
                    .id(title)
                    .debug_selector(|| title.into())
                    .aria_label(title)
                    .flex_none()
                    .flex()
                    .items_center()
                    .h(px(30.))
                    .px_2()
                    .gap(px(6.))
                    .rounded(px(5.))
                    .cursor_pointer()
                    .text_size(px(12.))
                    .text_color(rgb(if active { ACCENT } else { FOREGROUND }))
                    .when(active, |el| el.bg(rgb(SELECT)))
                    .when(!active, |el| el.hover(|style| style.bg(rgb(HOVER))))
                    .child(glyph(icon, if active { ACCENT } else { SUBTLE }, 16.))
                    .child(tool_label(panel))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.docks.toggle(panel);
                        this.selection_start = None;
                        cx.notify();
                    }))
            }))
    }

    fn workbench_image_header(&self) -> Div {
        div()
            .h(px(41.))
            .px_3()
            .flex_none()
            .flex()
            .items_center()
            .gap_2()
            .border_b_1()
            .border_color(rgb(BORDER))
            .bg(rgb(SURFACE))
            .child(glyph(Glyph::Image, ACCENT, 16.))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .font_weight(FontWeight::MEDIUM)
                    .child(
                        self.document
                            .as_ref()
                            .map_or_else(|| "Image viewer".into(), |doc| file_label(&doc.path)),
                    ),
            )
            .when_some(self.document.as_ref(), |bar, doc| {
                bar.child(tag(format!("{} × {}", doc.fits.width(), doc.fits.height())))
                    .child(tag(if doc.fits.channels() == 1 {
                        "Mono"
                    } else {
                        "RGB"
                    }))
            })
    }

    pub(super) fn workbench_empty(&self, cx: &mut Context<Self>) -> Div {
        let available = !self.busy && !self.picking;
        div().size_full().p_4().flex().items_center().justify_center()
            .child(div().min_w_0().max_w(px(420.)).flex().flex_col().items_center().gap(px(12.))
                .child(div().w(px(66.)).h(px(66.)).flex().items_center().justify_center()
                    .rounded(px(17.)).border_1().border_color(rgb(0x384d65)).bg(rgb(SELECT))
                    .child(glyph(Glyph::Reticle, ACCENT, 38.)))
                .child(caption("ASTROPHOTOGRAPHY WORKSPACE").mt_1())
                .child(div().text_center().text_size(px(27.)).font_weight(FontWeight::SEMIBOLD)
                    .child("Start with your data"))
                .child(div().max_w(px(340.)).text_center().text_color(rgb(SUBTLE))
                    .child("Drop a FITS image, SER video, or sequence here to inspect it. To combine source files, create a new sequence."))
                .child(div().mt_1().flex().flex_wrap().justify_center().items_center().gap_2()
                    .child(action("workbench-empty-open", Glyph::Open, "Open image or sequence…", available, true)
                        .when(available, |b| b.on_click(cx.listener(|this, _, w, cx| this.pick(w, cx)))))
                    .child(action("workbench-empty-convert", Glyph::Import, "Create sequence", available, false)
                        .when(available, |b| b.on_click(cx.listener(|this, _, _, cx| {
                            if this.docks.tool() != Some(Panel::Conversion) {
                                this.docks.toggle(Panel::Conversion);
                                cx.notify();
                            }
                        })))))
                .child(keycap("Ctrl+O")))
    }

    fn workbench_view_controls(&self, cx: &mut Context<Self>) -> Div {
        let Some(doc) = &self.document else {
            return div();
        };
        let enabled = !self.busy && !self.picking;
        let (view, header) = (doc.view, doc.header_cutoffs);
        let mono = doc.fits.channels() == 1;
        let (lo, hi) = if header {
            doc.fits.display_cutoffs()
        } else {
            doc.fits.min_max()
        };
        div()
            .min_h(px(41.))
            .px_2()
            .py_1()
            .flex_none()
            .flex()
            .flex_wrap()
            .items_center()
            .gap(px(6.))
            .border_t_1()
            .border_color(rgb(BORDER))
            .bg(rgb(SURFACE))
            .child(
                action(
                    "workbench-fit",
                    Glyph::Fit,
                    "Fit",
                    enabled,
                    !self.native_size,
                )
                .when(enabled, |b| {
                    b.on_click(cx.listener(|this, _, _, cx| {
                        this.native_size = false;
                        cx.notify();
                    }))
                }),
            )
            .child(
                action(
                    "workbench-actual",
                    Glyph::Actual,
                    "1:1",
                    enabled,
                    self.native_size,
                )
                .when(enabled, |b| {
                    b.on_click(cx.listener(|this, _, _, cx| {
                        this.native_size = true;
                        cx.notify();
                    }))
                }),
            )
            .child(divider())
            .when(mono, |bar| bar.child(tag("Mono")))
            .when(!mono, |bar| {
                bar.child(
                    div().flex().gap_1().children(
                        [View::Rgb, View::Red, View::Green, View::Blue]
                            .into_iter()
                            .map(|target| {
                                let label = match target {
                                    View::Rgb => "RGB",
                                    View::Red => "R",
                                    View::Green => "G",
                                    View::Blue => "B",
                                };
                                button(target.label(), label, target == view, enabled)
                                    .aria_label(target.label())
                                    .when(enabled, |b| {
                                        b.on_click(cx.listener(move |this, _, w, cx| {
                                            this.remap(target, header, w, cx)
                                        }))
                                    })
                            }),
                    ),
                )
            })
            .child(divider())
            .child(
                button("workbench-minmax", "Min/Max", !header, enabled).when(enabled, |b| {
                    b.on_click(cx.listener(move |this, _, w, cx| this.remap(view, false, w, cx)))
                }),
            )
            .child(
                button("workbench-mips", "Header", header, enabled)
                    .aria_label("Use FITS header cutoffs")
                    .when(enabled, |b| {
                        b.on_click(cx.listener(move |this, _, w, cx| this.remap(view, true, w, cx)))
                    }),
            )
            .child(div().flex_1())
            .child(
                div()
                    .font_family(MONO)
                    .text_size(px(10.))
                    .text_color(rgb(SUBTLE))
                    .child(format!("{lo:.4} … {hi:.4}")),
            )
    }

    fn workbench_frames(&self, seq: &ActiveSequence, cx: &mut Context<Self>) -> Div {
        let frames = seq.descriptor.frames();
        let frame = &frames[seq.index];
        let count = frames.len();
        let available = !self.busy && !self.picking;
        let controls = [
            ("first-frame", "First", 0),
            ("previous-frame", "‹", seq.index.saturating_sub(1)),
            ("next-frame", "›", (seq.index + 1).min(count - 1)),
            ("last-frame", "Last", count - 1),
        ];
        div()
            .min_h(px(40.))
            .px_2()
            .py_1()
            .flex_none()
            .flex()
            .items_center()
            .gap(px(6.))
            .border_t_1()
            .border_color(rgb(BORDER))
            .bg(rgb(SIDE))
            .child(glyph(Glyph::Frames, ACCENT, 15.))
            .child(
                div()
                    .text_xs()
                    .truncate()
                    .min_w_0()
                    .flex_1()
                    .child(seq.descriptor.name().to_owned()),
            )
            .children(controls.map(|(id, label, index)| {
                let enabled = available && index != seq.index;
                button(id, label, false, enabled)
                    .aria_label(match id {
                        "previous-frame" => "Previous frame",
                        "next-frame" => "Next frame",
                        _ => label,
                    })
                    .when(enabled, |b| {
                        b.on_click(
                            cx.listener(move |this, _, w, cx| this.go_to_frame(index, w, cx)),
                        )
                    })
            }))
            .child(tag(format!(
                "{}/{} · #{}",
                seq.index + 1,
                count,
                frame.number()
            )))
            .when(!frame.included(), |bar| bar.child(tag("Excluded")))
    }

    fn workbench_console(&self, height: f32, cx: &mut Context<Self>) -> Div {
        div()
            .h(px(height))
            .flex_none()
            .mx_2()
            .mb_2()
            .flex()
            .flex_col()
            .rounded(px(8.))
            .overflow_hidden()
            .border_1()
            .border_color(rgb(BORDER))
            .bg(rgb(SIDE))
            .child(
                div()
                    .h(px(36.))
                    .flex_none()
                    .flex()
                    .items_center()
                    .gap_2()
                    .px_2()
                    .border_b_1()
                    .border_color(rgb(BORDER))
                    .bg(rgb(SURFACE))
                    .child(glyph(Glyph::Console, ACCENT, 16.))
                    .child(
                        div()
                            .flex_1()
                            .font_weight(FontWeight::MEDIUM)
                            .child("Processing log"),
                    )
                    .child(keycap("Ctrl+J"))
                    .child(
                        button("hide-console", "Hide", false, true).on_click(cx.listener(
                            |this, _, _, cx| {
                                this.docks.toggle(Panel::Console);
                                cx.notify();
                            },
                        )),
                    ),
            )
            .child(
                div()
                    .id("processing-log")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .font_family(MONO)
                    .text_size(px(11.))
                    .text_color(rgb(SUBTLE))
                    .p_2()
                    .when(self.log.is_empty(), |log| {
                        log.child("No processing messages yet.")
                    })
                    .children(
                        self.log
                            .iter()
                            .cloned()
                            .map(|line| div().py_1().child(line)),
                    ),
            )
    }

    fn workbench_inspector(&self, tool: Panel, width: f32, cx: &mut Context<Self>) -> Div {
        let (icon, label, description) = nav_details(tool);
        div()
            .w(px(width))
            .flex_none()
            .min_h_0()
            .flex()
            .flex_col()
            .bg(rgb(SURFACE))
            .rounded(px(8.))
            .overflow_hidden()
            .border_1()
            .border_color(rgb(BORDER))
            .child(
                div()
                    .px_3()
                    .py_3()
                    .gap(px(5.))
                    .flex_none()
                    .flex()
                    .flex_col()
                    .border_b_1()
                    .border_color(rgb(BORDER))
                    .child(caption("PROCESSING"))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(glyph(icon, ACCENT, 18.))
                            .child(
                                div()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_size(px(17.))
                                    .flex_1()
                                    .child(label),
                            )
                            .child(
                                button("hide-tool", "Hide", false, true)
                                    .aria_label("Hide tool panel")
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.docks.toggle(tool);
                                        this.selection_start = None;
                                        cx.notify();
                                    })),
                            ),
                    )
                    .child(div().text_color(rgb(SUBTLE)).text_xs().child(description)),
            )
            .child(self.panel_content(tool, cx))
    }

    pub(super) fn workbench_conversion(
        &self,
        content: Stateful<Div>,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let enabled = !self.busy && !self.picking;
        let count = self.conversion_files.len();
        let removable = enabled && self.conversion_selected.is_some();
        let can_convert = enabled && count > 0;
        content.flex().flex_col().gap_3()
            .child(div().flex().items_center().justify_between()
                .child(caption("SOURCE FILES")).child(tag(format!("{count} files"))))
            .child(div().id("workbench-source-list").flex_1().min_h(px(144.)).flex().flex_col()
                .rounded(px(6.)).overflow_hidden().border_1().border_color(rgb(BORDER)).bg(rgb(SIDE))
                .on_drop(cx.listener(|this, paths: &ExternalPaths, _, cx| {
                    if !this.busy && !this.picking {
                        this.append_conversion_files(paths.paths().iter().cloned());
                        cx.notify();
                    }
                }))
                .when(count == 0, |list| list.items_center().justify_center().gap_2().px_3()
                    .child(glyph(Glyph::Import, SUBTLE, 25.))
                    .child(div().text_size(px(13.)).font_weight(FontWeight::MEDIUM).child("Drop source images here"))
                    .child(div().text_xs().text_color(rgb(SUBTLE)).child("or add files with the button below")))
                .when(count > 0, |list| list
                    .child(div().px_2().py_1().bg(rgb(RAISED)).child(caption("FILE NAME")))
                    .child(div().id("workbench-source-rows").flex_1().min_h_0().overflow_y_scroll()
                        .children(self.conversion_files.iter().enumerate().map(|(index, path)| {
                            let active = self.conversion_selected == Some(index);
                            div().id(("workbench-source-row", index)).flex().items_center().gap_2().px_2().h(px(29.))
                                .cursor_pointer().bg(rgb(if active { SELECT } else { SIDE }))
                                .when(!active, |row| row.hover(|style| style.bg(rgb(RAISED))))
                                .child(glyph(Glyph::Image, if active { ACCENT } else { SUBTLE }, 14.))
                                .child(div().flex_1().min_w_0().truncate().child(file_label(path)))
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.conversion_selected = Some(index); cx.notify();
                                }))
                        })))))
            .child(div().flex().flex_wrap().gap_2().flex_none()
                .child(action("workbench-add", Glyph::Open, "Add files…", enabled, false)
                    .when(enabled, |b| b.on_click(cx.listener(|this, _, w, cx| this.pick_conversion_files(w, cx)))))
                .child(action("workbench-remove", Glyph::Close, "Remove", removable, false)
                    .when(removable, |b| b.on_click(cx.listener(|this, _, _, cx| {
                        if let Some(index) = this.conversion_selected.take() && index < this.conversion_files.len() {
                            this.conversion_files.remove(index);
                        }
                        cx.notify();
                    }))))
                .child(button("workbench-clear", "Clear list", false, can_convert)
                    .when(can_convert, |b| b.on_click(cx.listener(|this, _, _, cx| {
                        this.conversion_selected = None;
                        this.conversion_files.clear();
                        cx.notify();
                    })))))
            .child(div().flex().flex_col().gap_2().flex_none().rounded(px(6.)).p_3().border_1()
                .border_color(rgb(BORDER)).bg(rgb(SIDE))
                .child(caption("OUTPUT"))
                .child(div().font_weight(FontWeight::MEDIUM).child("FITS image sequence"))
                .child(div().text_xs().text_color(rgb(SUBTLE)).child("Writes a new .seq and numbered FITS frames, starting at 00001. Existing files are not overwritten."))
                .child(action("workbench-convert", Glyph::Import, "Convert to sequence…", can_convert, true)
                    .when(can_convert, |b| b.on_click(cx.listener(|this, _, w, cx| this.pick_conversion_target(w, cx))))))
            .child(div().flex_none().text_xs().text_color(rgb(SUBTLE)).child(format!("Inputs: {}.",
                siril_core::image_io::import_formats().map(|(name, _)| name).collect::<Vec<_>>().join(", "))))
    }

    fn workbench_status(&self, cx: &mut Context<Self>) -> Div {
        let running = self.can_stop();
        let signal = if self.error {
            DANGER
        } else if self.busy {
            WARNING
        } else {
            SUCCESS
        };
        div()
            .h(px(29.))
            .px(px(9.))
            .flex_none()
            .flex()
            .items_center()
            .gap_2()
            .bg(rgb(SIDE))
            .border_t_1()
            .border_color(rgb(BORDER))
            .child(
                div()
                    .w(px(6.))
                    .h(px(6.))
                    .rounded_full()
                    .bg(rgb(signal))
                    .flex_none(),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_size(px(11.))
                    .text_color(rgb(if self.error { DANGER } else { SUBTLE }))
                    .child(self.status.clone()),
            )
            .when(running, |bar| {
                bar.child(
                    div()
                        .id("workbench-stop")
                        .flex()
                        .items_center()
                        .gap_1()
                        .px_2()
                        .h(px(24.))
                        .rounded(px(4.))
                        .cursor_pointer()
                        .text_color(rgb(DANGER))
                        .hover(|style| style.bg(rgb(HOVER)))
                        .child(glyph(Glyph::Stop, DANGER, 14.))
                        .child("Stop")
                        .on_click(cx.listener(|this, _, _, cx| this.stop(cx))),
                )
            })
            .child(
                div()
                    .id("workbench-console")
                    .aria_label("Toggle processing log (Ctrl+J)")
                    .when(self.docks.console, |tab| {
                        tab.bg(rgb(SELECT)).rounded(px(4.))
                    })
                    .flex()
                    .items_center()
                    .gap_1()
                    .cursor_pointer()
                    .px_2()
                    .h(px(24.))
                    .text_size(px(11.))
                    .text_color(rgb(SUBTLE))
                    .hover(|style| style.text_color(rgb(FOREGROUND)))
                    .child(glyph(Glyph::Console, SUBTLE, 14.))
                    .child("Console")
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.docks.toggle(Panel::Console);
                        cx.notify();
                    })),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn processing_tools_are_complete_and_console_is_separate() {
        for panel in Panel::ALL {
            assert_eq!(
                Docks::TOOLS.iter().filter(|tool| **tool == panel).count(),
                usize::from(panel != Panel::Console),
            );
        }
    }

    #[test]
    fn docks_start_closed_and_dismiss_independently() {
        let mut docks = Docks::default();
        assert!(docks.tool().is_none() && !docks.console);
        assert!(!docks.dismiss());

        docks.toggle(Panel::Registration);
        docks.toggle(Panel::Console);
        assert_eq!(docks.tool(), Some(Panel::Registration));
        assert!(docks.console);

        docks.toggle(Panel::Stacking);
        assert_eq!(docks.tool(), Some(Panel::Stacking));
        assert!(docks.dismiss());
        assert!(docks.tool().is_none() && docks.console);
        assert!(docks.dismiss());
        assert!(!docks.console);

        docks.toggle(Panel::Conversion);
        docks.toggle(Panel::Conversion);
        assert!(docks.tool().is_none());
    }

    #[test]
    fn navigation_has_labels_and_drawable_icons() {
        for panel in Panel::ALL {
            let (icon, label, description) = nav_details(panel);
            assert!(!label.is_empty() && !description.is_empty());
            let source = format!(
                r#"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24"><path d="{}" fill="none" stroke="white"/></svg>"#,
                icon.path()
            );
            assert!(crate::siril_assets::raster(source.as_bytes(), 24).is_some());
        }
    }
}
