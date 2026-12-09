// SPDX-License-Identifier: GPL-3.0-or-later
use super::*;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Filter {
    Median,
    Green,
    Bands,
}
impl Filter {
    fn label(self) -> &'static str {
        match self {
            Self::Median => "Median",
            Self::Green => "SCNR",
            Self::Bands => "Banding",
        }
    }
}

#[derive(Clone, Copy)]
pub(super) struct Settings {
    filter: Filter,
    radius: i32,
    iterations: i32,
    modulation: i32,
    green_mode: i32,
    preserve: bool,
    green_amount: i32,
    band_amount: i32,
    band_sigma: i32,
    protect: bool,
    vertical: bool,
}
impl Default for Settings {
    fn default() -> Self {
        Self {
            filter: Filter::Median,
            radius: 1,
            iterations: 1,
            modulation: 100,
            green_mode: 0,
            preserve: true,
            green_amount: 100,
            band_amount: 100,
            band_sigma: 100,
            protect: false,
            vertical: false,
        }
    }
}
impl Settings {
    fn apply(self, image: &mut FitsImage) -> io::Result<()> {
        let fraction = |n: i32| f64::from(n) / 100.;
        match self.filter {
            Filter::Median => image.median_filter_iterations(
                (self.radius * 2 + 1) as usize,
                fraction(self.modulation),
                self.iterations as usize,
            ),
            Filter::Green => image.remove_green(
                self.green_mode as u32,
                fraction(self.green_amount),
                self.preserve,
            ),
            Filter::Bands => image.reduce_banding_with_options(
                fraction(self.band_amount),
                fraction(self.band_sigma),
                self.vertical,
                self.protect,
            ),
        }
    }
}

impl Workspace {
    fn can_filter(&self) -> bool {
        !self.busy
            && !self.picking
            && self.document.as_ref().is_some_and(|d| {
                (self.sequence.is_none() || d.stack_result)
                    && (self.denoise.filter != Filter::Green || d.fits.channels() == 3)
            })
    }

    pub(super) fn filter_image(&mut self, undo: bool, window: &mut Window, cx: &mut Context<Self>) {
        if self.busy || self.picking || (!undo && !self.can_filter()) {
            return;
        }
        let Some(doc) = &self.document else { return };
        let source = doc.fits.clone();
        let restore = if undo {
            let Some(prev) = doc.denoise_undo.clone() else {
                return;
            };
            Some(prev)
        } else {
            None
        };
        let (view, header, settings) = (doc.view, doc.header_cutoffs, self.denoise);
        self.busy = true;
        self.status = if undo {
            "Restoring image…".into()
        } else {
            format!("Applying {}…", settings.filter.label())
        };
        self.error = false;
        cx.notify();
        let job = cx.background_executor().spawn(async move {
            let image = if let Some(prev) = restore {
                prev
            } else {
                let mut edited = (*source).clone();
                settings.apply(&mut edited)?;
                Arc::new(edited)
            };
            let texture = make_texture(&image, view, header)?;
            Ok::<_, io::Error>((image, texture))
        });
        cx.spawn_in(window, async move |entity, cx| {
            let result = job.await;
            let _ = entity.update_in(cx, |this, window, cx| {
                this.busy = false;
                match result {
                    Ok((image, texture)) => {
                        if let Some(doc) = &mut this.document {
                            let old = std::mem::replace(&mut doc.fits, image);
                            doc.denoise_undo = (!undo).then_some(old);
                            let _ = window.drop_image(std::mem::replace(&mut doc.texture, texture));
                            window.set_window_title(&format!(
                                "{} — Siril Max",
                                file_label(&doc.path)
                            ));
                            this.message(
                                if undo {
                                    "Last filter undone (in memory).".into()
                                } else {
                                    format!(
                                        "{} applied. Use Save As to write the image.",
                                        settings.filter.label()
                                    )
                                },
                                false,
                            );
                        }
                    }
                    Err(e) => this.message(format!("Filter: {e}"), true),
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn adjust_filter(
        &self,
        label: &'static str,
        value: String,
        adjust: fn(&mut Settings, i32),
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<gpui::Div> {
        let enabled = !self.busy;
        div()
            .id(label)
            .flex()
            .items_center()
            .gap_1()
            .child(div().flex_1().child(label))
            .children([(-1, "−"), (1, "+")].into_iter().map(|(delta, s)| {
                self.panel_control(s, s, false, enabled).when(enabled, |b| {
                    b.on_click(cx.listener(move |this, _, _, cx| {
                        adjust(&mut this.denoise, delta);
                        cx.notify();
                    }))
                })
            }))
            .child(value)
    }

    pub(super) fn denoise_panel(
        &self,
        content: gpui::Stateful<gpui::Div>,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<gpui::Div> {
        let cfg = self.denoise;
        let idle = !self.busy && !self.picking;
        let mut content = content.flex().flex_col().gap_2().child(
            div().flex().gap_1().children(
                [Filter::Median, Filter::Green, Filter::Bands]
                    .into_iter()
                    .map(|filter| {
                        self.panel_control(
                            filter.label(),
                            filter.label(),
                            cfg.filter == filter,
                            idle,
                        )
                        .when(idle, |b| {
                            b.on_click(cx.listener(move |this, _, _, cx| {
                                this.denoise.filter = filter;
                                cx.notify();
                            }))
                        })
                    }),
            ),
        );
        content =
            match cfg.filter {
                Filter::Median => content
                    .child(self.adjust_filter(
                        "Kernel size",
                        format!("{} × {}", 2 * cfg.radius + 1, 2 * cfg.radius + 1),
                        |s, d| s.radius = (s.radius + d).clamp(1, 7),
                        cx,
                    ))
                    .child(self.adjust_filter(
                        "Iterations",
                        cfg.iterations.to_string(),
                        |s, d| s.iterations = (s.iterations + d).clamp(1, 10),
                        cx,
                    ))
                    .child(self.adjust_filter(
                        "Modulation",
                        format!("{}%", cfg.modulation),
                        |s, d| s.modulation = (s.modulation + d).clamp(0, 100),
                        cx,
                    )),
                Filter::Green => content
                    .child(
                        self.adjust_filter(
                            "Protection",
                            [
                                "Average neutral",
                                "Maximum neutral",
                                "Maximum mask",
                                "Additive mask",
                            ][cfg.green_mode as usize]
                                .into(),
                            |s, d| s.green_mode = (s.green_mode + d).rem_euclid(4),
                            cx,
                        ),
                    )
                    .when(cfg.green_mode >= 2, |v| {
                        v.child(self.adjust_filter(
                            "Amount",
                            format!("{}%", cfg.green_amount),
                            |s, d| s.green_amount = (s.green_amount + 5 * d).clamp(0, 100),
                            cx,
                        ))
                    })
                    .child(
                        self.panel_control("keep-light", "Preserve lightness", cfg.preserve, idle)
                            .when(idle, |b| {
                                b.on_click(cx.listener(|this, _, _, cx| {
                                    this.denoise.preserve = !this.denoise.preserve;
                                    cx.notify();
                                }))
                            }),
                    ),
                Filter::Bands => content
                    .child(
                        self.panel_control(
                            "band-highlights",
                            "Protect from highlights",
                            cfg.protect,
                            idle,
                        )
                        .when(idle, |b| {
                            b.on_click(cx.listener(|this, _, _, cx| {
                                this.denoise.protect = !this.denoise.protect;
                                cx.notify();
                            }))
                        }),
                    )
                    .child(self.adjust_filter(
                        "Strength",
                        format!("{}%", cfg.band_amount),
                        |s, d| s.band_amount = (s.band_amount + 5 * d).clamp(0, 400),
                        cx,
                    ))
                    .when(cfg.protect, |v| {
                        v.child(self.adjust_filter(
                            "1/sigma setting",
                            format!("{:.2}", f64::from(cfg.band_sigma) / 100.),
                            |s, d| s.band_sigma = (s.band_sigma + d * 5).clamp(1, 500),
                            cx,
                        ))
                    })
                    .child(div().flex().gap_1().children(
                        [(false, "Horizontal"), (true, "Vertical")].into_iter().map(
                            |(v, label)| {
                                self.panel_control(label, label, cfg.vertical == v, idle)
                                    .when(idle, |b| {
                                        b.on_click(cx.listener(move |this, _, _, cx| {
                                            this.denoise.vertical = v;
                                            cx.notify();
                                        }))
                                    })
                            },
                        ),
                    )),
            };
        let apply = self.can_filter();
        let undo = idle
            && self
                .document
                .as_ref()
                .is_some_and(|d| d.denoise_undo.is_some());
        content
            .when(!apply && idle, |v| {
                v.child(if cfg.filter == Filter::Green {
                    "Open an RGB image or RGB stacking result."
                } else {
                    "Open a single image or stacking result."
                })
            })
            .child(
                self.panel_control("apply-filter", "Apply", false, apply)
                    .when(apply, |b| {
                        b.on_click(cx.listener(|this, _, w, cx| this.filter_image(false, w, cx)))
                    }),
            )
            .child(
                self.panel_control("undo-filter", "Undo last filter", false, undo)
                    .when(undo, |b| {
                        b.on_click(cx.listener(|this, _, w, cx| this.filter_image(true, w, cx)))
                    }),
            )
    }
}
