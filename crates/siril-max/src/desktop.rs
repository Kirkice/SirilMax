// SPDX-License-Identifier: GPL-3.0-or-later

mod denoise;
#[cfg(test)]
mod interaction_tests;
mod workbench;

use gpui::{
    App, AppContext, BorderStyle, Bounds, Context, ExternalPaths, FocusHandle, InteractiveElement,
    IntoElement, KeyBinding, MouseButton, ObjectFit, ParentElement, PathPromptOptions, Pixels,
    Point, Render, RenderImage, StatefulInteractiveElement, Styled, StyledImage, Window,
    WindowBounds, WindowOptions, actions, canvas as drawing_canvas, div, img, outline, point,
    prelude::FluentBuilder, px, rgb, size,
};
use siril_core::{
    calibration::{Calibration, FlatNormalization, Masters, calibrate_sequence},
    fits::FitsImage,
    frame_filter::{Filters, Limit, Metric},
    normalization::Normalization,
    preview::{self, View},
    registration::{self, Square, Transform},
    rejection::{Rejection, Settings as RejectionSettings},
    script::default_stack_name,
    sequence::{Kind, Sequence},
    ser::Ser,
    stacking::{self, Method as StackMethod},
};
use std::{
    cell::Cell,
    io,
    path::{Path, PathBuf},
    rc::Rc,
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
    time::Duration,
};

actions!(
    siril_max,
    [
        OpenFile,
        SaveFileAs,
        CloseImage,
        PreviousFrame,
        NextFrame,
        DismissDock,
        ToggleConsole
    ]
);

// Main window colors and layout follow the pinned GTK Glade and dark theme.
const BG: u32 = 0x292929;
const PANEL: u32 = 0x2e2e2e;
const EDGE: u32 = 0x202020;
const TEXT: u32 = 0xe2e2e2;
const MUTED: u32 = 0x909090;
const SELECTED: u32 = 0x3477c6;
const VIEWPORT_WIDTH: f32 = 268.0;
const ERROR: u32 = 0xffa499;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Panel {
    Conversion,
    Sequence,
    Preprocessing,
    Registration,
    Denoise,
    Plot,
    Stacking,
    Console,
}

impl Panel {
    const ALL: [Self; 7] = [
        Self::Conversion,
        Self::Sequence,
        Self::Preprocessing,
        Self::Registration,
        Self::Plot,
        Self::Stacking,
        Self::Console,
    ];

    fn label(self) -> &'static str {
        match self {
            Self::Conversion => "Conversion",
            Self::Sequence => "Sequence",
            Self::Preprocessing => "Pre-processing",
            Self::Registration => "Registration",
            Self::Denoise => "Denoise",
            Self::Plot => "Plot",
            Self::Stacking => "Stacking",
            Self::Console => "Console",
        }
    }
}

struct Document {
    path: PathBuf,
    fits: Arc<FitsImage>,
    texture: Arc<RenderImage>,
    view: View,
    header_cutoffs: bool,
    stack_result: bool,
    denoise_undo: Option<Arc<FitsImage>>,
}

#[derive(Clone)]
struct ActiveSequence {
    path: PathBuf,
    descriptor: Arc<Sequence>,
    index: usize,
}

struct Loaded {
    path: PathBuf,
    fits: Arc<FitsImage>,
    texture: Arc<RenderImage>,
    view: View,
    sequence: Option<ActiveSequence>,
}

enum RegistrationResult {
    Shifts(registration::Registration),
    Output(registration::AlignedSequence),
}

struct StackJob {
    cancel: AtomicBool,
    done: AtomicUsize,
    total: usize,
}

struct Workspace {
    classic: bool,
    focus: FocusHandle,
    panel: Panel,
    docks: workbench::Docks,
    denoise: denoise::Settings,
    document: Option<Document>,
    sequence: Option<ActiveSequence>,
    stack_method: StackMethod,
    stack_included_only: bool,
    rejection: RejectionSettings,
    stack_norm: Normalization,
    stack_weighted: bool,
    stack_force_16bit: bool,
    stack_normalize_output: bool,
    stack_filters: Filters,
    stack_job: Option<Arc<StackJob>>,
    registration_cancel: Option<Arc<AtomicBool>>,
    registration_layer: Option<char>,
    register_selected: bool,
    register_dft: bool,
    register_translation_only: bool,
    register_transform: Transform,
    selection: Option<Square>,
    selection_start: Option<(u32, u32)>,
    master_paths: [Option<PathBuf>; 3],
    conversion_files: Vec<PathBuf>,
    conversion_selected: Option<usize>,
    conversion_cancel: Option<Arc<AtomicBool>>,
    picking: bool,
    busy: bool,
    native_size: bool,
    status: String,
    error: bool,
    log: Vec<String>,
}

impl Workspace {
    fn new(cx: &mut Context<Self>, classic: bool) -> Self {
        Self {
            classic,
            focus: cx.focus_handle(),
            panel: Panel::Conversion,
            docks: workbench::Docks::default(),
            denoise: Default::default(),
            document: None,
            sequence: None,
            stack_method: StackMethod::Sum,
            stack_included_only: false,
            stack_norm: Normalization::AdditiveScaling,
            stack_weighted: false,
            stack_force_16bit: false,
            stack_normalize_output: false,
            stack_filters: Filters::default(),
            rejection: RejectionSettings {
                kind: Rejection::Winsorized,
                low: 4.0,
                high: 3.0,
            },
            stack_job: None,
            registration_cancel: None,
            registration_layer: None,
            register_selected: false,
            register_dft: false,
            register_translation_only: false,
            register_transform: Transform::Homography,
            selection: None,
            selection_start: None,
            master_paths: Default::default(),
            conversion_files: Vec::new(),
            conversion_selected: None,
            conversion_cancel: None,
            picking: false,
            busy: false,
            native_size: false,
            status: "Ready".into(),
            error: false,
            log: Vec::new(),
        }
    }

    fn message(&mut self, message: String, error: bool) {
        self.status = message.clone();
        self.error = error;
        if self.log.len() >= 100 {
            self.log.remove(0);
        }
        self.log.push(message);
    }

    fn pick(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.busy || self.picking {
            return;
        }
        self.picking = true;
        cx.notify();
        let response = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some("Open image or sequence".into()),
        });
        cx.spawn_in(window, async move |entity, cx| {
            let response = response.await;
            let _ = entity.update_in(cx, |this, window, cx| {
                this.picking = false;
                match response {
                    Ok(Ok(Some(paths))) => {
                        if let Some(path) = paths.into_iter().next() {
                            this.open(path, window, cx);
                        }
                    }
                    Ok(Err(error)) => this.message(format!("File picker: {error}"), true),
                    _ => {}
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn open(&mut self, path: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        self.load(path, None, window, cx);
    }

    fn load(
        &mut self,
        path: PathBuf,
        sequence: Option<ActiveSequence>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.busy || self.picking {
            return;
        }
        self.busy = true;
        self.error = false;
        self.status = format!("Opening {}…", file_label(&path));
        cx.notify();
        let view = if sequence.is_some() {
            self.document.as_ref().map_or(View::Red, |doc| doc.view)
        } else {
            View::Red
        };
        let header_cutoffs =
            sequence.is_some() && self.document.as_ref().is_some_and(|doc| doc.header_cutoffs);
        let job = cx.background_executor().spawn(async move {
            let result = load_file(&path, sequence, view, header_cutoffs);
            (path, result)
        });
        cx.spawn_in(window, async move |entity, cx| {
            let (path, result) = job.await;
            let _ = entity.update_in(cx, |this, window, cx| {
                this.busy = false;
                match result {
                    Ok(Loaded {
                        path,
                        fits,
                        view,
                        texture,
                        sequence,
                    }) => {
                        let label = file_label(&path);
                        let same_geometry = this.document.as_ref().is_some_and(|doc| {
                            (doc.fits.width(), doc.fits.height()) == (fits.width(), fits.height())
                        });
                        let same_sequence = sequence.is_some()
                            && this.sequence.as_ref().map(|s| &s.path)
                                == sequence.as_ref().map(|s| &s.path);
                        if this.classic && sequence.is_some() && !same_sequence {
                            this.panel = Panel::Sequence;
                        }
                        if !same_sequence || !same_geometry {
                            this.selection = None;
                            this.selection_start = None;
                            this.registration_layer = None;
                        }
                        this.sequence = sequence;
                        this.message(
                            format!(
                                "Opened {label} — {} × {}, {} channel(s)",
                                fits.width(),
                                fits.height(),
                                fits.channels()
                            ),
                            false,
                        );
                        if let Some(previous) = this.document.take() {
                            let _ = window.drop_image(previous.texture);
                        }
                        this.document = Some(Document {
                            path,
                            fits,
                            texture,
                            view,
                            header_cutoffs,
                            stack_result: false,
                            denoise_undo: None,
                        });
                        if this.classic || !same_sequence || !same_geometry {
                            this.native_size = false;
                        }
                        window.set_window_title(&format!("{label} — Siril Max"));
                    }
                    Err(error) => this.message(
                        format!("Could not open {}: {error}", file_label(&path)),
                        true,
                    ),
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn move_frame(&mut self, direction: isize, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(index) = self
            .sequence
            .as_ref()
            .and_then(|seq| seq.index.checked_add_signed(direction))
        {
            self.go_to_frame(index, window, cx);
        }
    }

    fn go_to_frame(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(mut sequence) = self.sequence.clone() else {
            return;
        };
        if index == sequence.index || index >= sequence.descriptor.frames().len() {
            return;
        }
        sequence.index = index;
        self.load(sequence.path.clone(), Some(sequence), window, cx);
    }

    fn pick_master(
        &mut self,
        slot: usize,
        label: &'static str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.busy || self.picking {
            return;
        }
        self.picking = true;
        cx.notify();
        let response = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some(label.into()),
        });
        cx.spawn_in(window, async move |entity, cx| {
            let response = response.await;
            let _ = entity.update_in(cx, |this, _, cx| {
                this.picking = false;
                match response {
                    Ok(Ok(Some(paths))) => {
                        if let Some(path) = paths.into_iter().next() {
                            this.master_paths[slot] = Some(path);
                        }
                    }
                    Ok(Err(error)) => this.message(format!("File picker: {error}"), true),
                    _ => {}
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn preprocess_image(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.busy
            || self.picking
            || self
                .sequence
                .as_ref()
                .is_some_and(|seq| seq.descriptor.kind() != Kind::Regular)
            || self.master_paths.iter().all(Option::is_none)
        {
            return;
        }
        let Some(doc) = &self.document else {
            return;
        };
        let frames = self.master_paths.clone();
        let sequence = self.sequence.clone();
        let source = doc.fits.clone();
        let view = doc.view;
        let stem = doc.path.file_stem().unwrap_or_default();
        let path = doc
            .path
            .with_file_name(format!("pp_{}.fit", stem.to_string_lossy()));
        self.busy = true;
        self.message("Pre-processing image…".into(), false);
        cx.notify();
        let job = cx.background_executor().spawn(async move {
            let [bias, dark, flat] = frames.map(|p| p.map(FitsImage::open).transpose());
            let (bias, dark, flat) = (bias?, dark?, flat?);
            let calibration = Calibration {
                masters: Masters {
                    bias: bias.as_ref(),
                    dark: dark.as_ref(),
                    flat: flat.as_ref(),
                },
                normalization: FlatNormalization::Auto,
            };
            if let Some(seq) = sequence {
                let path = calibrate_sequence(&seq.path, &seq.descriptor, calibration, "pp_")?;
                return Ok::<_, io::Error>((path, None));
            }
            let result = calibration.apply(&source)?;
            let texture = make_texture(&result, view, false)?;
            result.save(&path, false)?;
            Ok((path, Some((result, texture))))
        });
        cx.spawn_in(window, async move |entity, cx| {
            let result = job.await;
            let _ = entity.update_in(cx, |this, window, cx| {
                this.busy = false;
                match result {
                    Ok((path, None)) => {
                        this.message(format!("Saved {}", file_label(&path)), false);
                        this.open(path, window, cx);
                    }
                    Ok((path, Some((fits, texture)))) => {
                        let label = file_label(&path);
                        if let Some(previous) = this.document.take() {
                            let _ = window.drop_image(previous.texture);
                        }
                        this.document = Some(Document {
                            path,
                            fits: Arc::new(fits),
                            texture,
                            view,
                            header_cutoffs: false,
                            stack_result: false,
                            denoise_undo: None,
                        });
                        window.set_window_title(&format!("{label} — Siril Max"));
                        this.message(format!("Saved {label}"), false);
                    }
                    Err(error) => this.message(format!("Pre-processing failed: {error}"), true),
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn register_sequence(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.busy || self.picking {
            return;
        }
        let (Some(seq), Some(doc)) = (self.sequence.clone(), self.document.as_ref()) else {
            return;
        };
        let selection = if self.register_dft {
            let Some(selection) = self.selection else {
                return;
            };
            Some(selection)
        } else {
            None
        };
        if doc.stack_result || seq.descriptor.frames().len() < 2 {
            return;
        }
        let layer = if selection.is_some() {
            registration_layer(doc.view)
        } else if doc.fits.channels() == 3 && doc.view == View::Red {
            1
        } else {
            registration_layer(doc.view)
        };
        let included_only = self.register_selected;
        let translation_only = self.register_translation_only;
        let transform = self.register_transform;
        self.busy = true;
        self.message(
            if selection.is_some() {
                "Register DFT: loading and processing reference frame"
            } else {
                "Global Star Alignment: finding stars in the reference frame"
            }
            .into(),
            false,
        );
        let cancel = Arc::new(AtomicBool::new(false));
        self.registration_cancel = Some(cancel.clone());
        cx.notify();
        let job = cx.background_executor().spawn(async move {
            let progress = |_, _| !cancel.load(Ordering::Relaxed);
            if let Some(selection) = selection {
                let options = registration::Options {
                    selection,
                    layer,
                    included_only,
                };
                registration::image_pattern(&seq.path, &seq.descriptor, options, progress)
                    .map(RegistrationResult::Shifts)
            } else {
                let options = registration::StarOptions {
                    layer,
                    included_only,
                    minimum_pairs: 10,
                    sigma: 5.0,
                    roundness: 0.5,
                };
                if translation_only {
                    registration::global_star_translation(
                        &seq.path,
                        &seq.descriptor,
                        options,
                        progress,
                    )
                    .map(RegistrationResult::Shifts)
                } else {
                    registration::global_star_sequence(
                        &seq.path,
                        &seq.descriptor,
                        options,
                        transform,
                        "r_",
                        progress,
                    )
                    .map(RegistrationResult::Output)
                }
            }
        });
        cx.spawn_in(window, async move |entity, cx| {
            let result = job.await;
            let _ = entity.update_in(cx, |this, window, cx| {
                let cancelled = this
                    .registration_cancel
                    .take()
                    .is_some_and(|flag| flag.load(Ordering::Relaxed));
                match result {
                    Ok(RegistrationResult::Output(result)) => {
                        this.busy = false;
                        this.message(
                            format!(
                                "Registration finished. {} registered, {} skipped.",
                                result.accepted, result.rejected
                            ),
                            false,
                        );
                        this.open(result.path, window, cx);
                    }
                    Ok(RegistrationResult::Shifts(result)) if !cancelled => {
                        this.save_registration(result, window, cx)
                    }
                    _ if cancelled => {
                        this.busy = false;
                        this.message("Registration cancelled".into(), false);
                        cx.notify();
                    }
                    Err(error) => {
                        this.busy = false;
                        this.message(format!("Registration failed: {error}"), true);
                        cx.notify();
                    }
                    Ok(RegistrationResult::Shifts(_)) => unreachable!(),
                }
            });
        })
        .detach();
    }

    fn save_registration(
        &mut self,
        result: registration::Registration,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(seq) = self.sequence.as_ref() else {
            return;
        };
        let overwrite = seq
            .path
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("seq"));
        let path = if overwrite {
            seq.path.clone()
        } else {
            seq.path.with_extension("seq")
        };
        self.status = "Saving registration data…".into();
        cx.notify();
        let job = cx.background_executor().spawn(async move {
            result.sequence.save(&path, overwrite)?;
            Ok::<_, io::Error>((result, path))
        });
        cx.spawn_in(window, async move |entity, cx| {
            let result = job.await;
            let _ = entity.update_in(cx, |this, _, cx| {
                this.busy = false;
                match result {
                    Ok((result, path)) => {
                        if let Some(seq) = &mut this.sequence {
                            seq.path = path;
                            seq.descriptor = Arc::new(result.sequence);
                        }
                        this.registration_layer = Some(result.layer);
                        this.message(
                            format!(
                                "Registration finished. Best frame: #{}. {} frame(s) skipped.",
                                result.best_frame + 1,
                                result.rejected
                            ),
                            false,
                        );
                    }
                    Err(error) => {
                        this.message(format!("Could not save registration data: {error}"), true)
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn stacking_options(&self, seq: &ActiveSequence) -> stacking::Options {
        stacking::Options {
            method: self.stack_method,
            included_only: self.stack_included_only,
            registration_layer: self
                .registration_layer
                .or_else(|| seq.descriptor.first_registration_layer()),
        }
    }

    fn start_stacking(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.busy || self.picking {
            return;
        }
        let Some(seq) = self.sequence.clone() else {
            return;
        };
        let options = self.stacking_options(&seq);
        let total = match self.stack_filters.select(
            &seq.descriptor,
            options.registration_layer,
            options.included_only,
        ) {
            Ok(frames) => frames.len(),
            Err(error) => {
                self.message(error.to_string(), true);
                cx.notify();
                return;
            }
        };
        let progress = Arc::new(StackJob {
            cancel: AtomicBool::new(false),
            done: AtomicUsize::new(0),
            total,
        });
        self.stack_job = Some(progress.clone());
        self.busy = true;
        self.message(format!("{}: processing…", self.stack_method.label()), false);
        cx.notify();

        let rejection = if options.method == StackMethod::Average {
            self.rejection
        } else {
            RejectionSettings::default()
        };
        let normalization = if matches!(options.method, StackMethod::Median | StackMethod::Average)
        {
            self.stack_norm
        } else {
            Normalization::None
        };
        let combination = stacking::Combination {
            rejection,
            normalization,
            weighted: options.method == StackMethod::Average
                && normalization != Normalization::None
                && self.stack_weighted,
            filters: self.stack_filters,
            force_16bit: self.stack_force_16bit,
            normalize_output: self.stack_normalize_output,
        };
        let executor = cx.background_executor().clone();
        let task_state = progress.clone();
        let task = executor.spawn(async move {
            let result = stacking::stack_detailed(
                &seq.path,
                &seq.descriptor,
                options,
                combination,
                |progress| {
                    task_state.done.store(progress.done, Ordering::Relaxed);
                    !task_state.cancel.load(Ordering::Relaxed)
                },
            )?;
            let descriptor = result.sequence;
            let result = result.image;
            let view = if result.channels() == 3 {
                View::Rgb
            } else {
                View::Red
            };
            let texture = make_texture(&result, view, false)?;
            let stem = seq.path.file_stem().unwrap_or_default().to_string_lossy();
            let path = seq.path.with_file_name(default_stack_name(&stem));
            Ok::<_, io::Error>((path, result, texture, view, descriptor))
        });
        cx.spawn_in(window, async move |entity, cx| {
            while !progress.cancel.load(Ordering::Relaxed) {
                executor.timer(Duration::from_millis(120)).await;
                let active = entity
                    .update_in(cx, |this, _, cx| {
                        if !this
                            .stack_job
                            .as_ref()
                            .is_some_and(|job| Arc::ptr_eq(job, &progress))
                            || progress.cancel.load(Ordering::Relaxed)
                        {
                            return false;
                        }
                        let done = progress.done.load(Ordering::Relaxed);
                        this.status = if done == progress.total {
                            "Finalizing stacking…".into()
                        } else {
                            format!("Processing image {} / {}", done + 1, progress.total)
                        };
                        cx.notify();
                        true
                    })
                    .unwrap_or(false);
                if !active {
                    break;
                }
            }
        })
        .detach();
        cx.spawn_in(window, async move |entity, cx| {
            let result = task.await;
            let _ = entity.update_in(cx, |this, window, cx| {
                this.busy = false;
                let cancelled = this
                    .stack_job
                    .take()
                    .is_some_and(|job| job.cancel.load(Ordering::Relaxed));
                match result {
                    _ if cancelled => this.message("Stacking cancelled".into(), false),
                    Ok((path, fits, texture, view, descriptor)) => {
                        if let (Some(active), Some(descriptor)) = (&mut this.sequence, descriptor) {
                            match descriptor.save(&active.path, true) {
                                Ok(()) => active.descriptor = Arc::new(descriptor),
                                Err(error) => this.message(
                                    format!("Cannot save stacking statistics: {error}"),
                                    true,
                                ),
                            }
                        }
                        if let Some(previous) = this.document.take() {
                            let _ = window.drop_image(previous.texture);
                        }
                        this.document = Some(Document {
                            path,
                            fits: Arc::new(fits),
                            texture,
                            view,
                            header_cutoffs: false,
                            stack_result: true,
                            denoise_undo: None,
                        });
                        this.native_size = false;
                        window.set_window_title("Unsaved stacking result — Siril Max");
                        this.message(
                            format!("Integration of {total} images — {}", options.method.label()),
                            false,
                        );
                    }
                    Err(error) => this.message(format!("Stacking failed: {error}"), true),
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn save_as(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.picking || self.busy {
            return;
        }
        let Some(doc) = &self.document else {
            return;
        };
        let directory = doc
            .path
            .parent()
            .filter(|path| !path.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."));
        let suggestion = if doc
            .path
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("ser"))
        {
            let frame = self
                .sequence
                .as_ref()
                .map_or(0, |seq| seq.descriptor.frames()[seq.index].number());
            format!(
                "{}_{frame:05}.fit",
                doc.path.file_stem().unwrap_or_default().to_string_lossy()
            )
        } else {
            file_label(&doc.path)
        };
        self.picking = true;
        cx.notify();
        let response = cx.prompt_for_new_path(directory, Some(&suggestion));
        cx.spawn_in(window, async move |entity, cx| {
            let response = response.await;
            let _ = entity.update_in(cx, |this, window, cx| {
                this.picking = false;
                match response {
                    Ok(Ok(Some(path))) => this.save_path(path, window, cx),
                    Ok(Err(error)) => this.message(format!("Save dialog: {error}"), true),
                    _ => {}
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn save_path(&mut self, mut path: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        let Some(doc) = &self.document else {
            return;
        };
        let fits = doc.fits.clone();
        // If a suffix is supplied by us, the native dialog did not confirm overwriting that path.
        let overwrite = path
            .extension()
            .and_then(|ext| ext.to_str())
            .is_some_and(|ext| {
                ["fit", "fits", "fts"]
                    .iter()
                    .any(|supported| ext.eq_ignore_ascii_case(supported))
            });
        if !overwrite {
            if path
                .extension()
                .is_some_and(|ext| ext.eq_ignore_ascii_case("fz"))
            {
                self.message(
                    "Compressed FITS output has not been ported yet".into(),
                    true,
                );
                return;
            }
            path.as_mut_os_string().push(".fit");
        }
        self.busy = true;
        self.error = false;
        self.status = format!("Saving {}…", file_label(&path));
        cx.notify();
        let job = cx.background_executor().spawn(async move {
            let result = fits.save_processed_image(&path, overwrite);
            (path, result)
        });
        cx.spawn_in(window, async move |entity, cx| {
            let (path, result) = job.await;
            let _ = entity.update_in(cx, |this, window, cx| {
                this.busy = false;
                let label = file_label(&path);
                match result {
                    Ok(()) => {
                        if let Some(doc) = &mut this.document
                            && (this.sequence.is_none() || doc.stack_result)
                        {
                            doc.path = path;
                            window.set_window_title(&format!("{label} — Siril Max"));
                        }
                        this.message(format!("Saved {label}"), false);
                    }
                    Err(error) => this.message(format!("Could not save {label}: {error}"), true),
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn close(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.busy || self.picking {
            return;
        }
        if let Some(doc) = self.document.take() {
            let _ = window.drop_image(doc.texture);
        }
        self.sequence = None;
        self.selection = None;
        self.selection_start = None;
        self.registration_layer = None;
        self.native_size = false;
        self.error = false;
        self.status = "Ready".into();
        window.set_window_title("Siril Max");
        cx.notify();
    }

    fn remap(
        &mut self,
        view: View,
        header_cutoffs: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(doc) = self.document.as_ref() else {
            return;
        };
        if self.busy || self.picking || (view == doc.view && header_cutoffs == doc.header_cutoffs) {
            return;
        }
        self.busy = true;
        self.error = false;
        self.status = format!("Rendering {}…", view.label());
        let fits = doc.fits.clone();
        cx.notify();
        let job = cx
            .background_executor()
            .spawn(async move { make_texture(&fits, view, header_cutoffs) });
        cx.spawn_in(window, async move |entity, cx| {
            let result = job.await;
            let _ = entity.update_in(cx, |this, window, cx| {
                this.busy = false;
                match result {
                    Ok(texture) => {
                        if let Some(doc) = &mut this.document {
                            let _ = window.drop_image(std::mem::replace(&mut doc.texture, texture));
                            doc.view = view;
                            doc.header_cutoffs = header_cutoffs;
                        }
                        this.status = "Ready".into();
                    }
                    Err(error) => this.message(format!("Could not render preview: {error}"), true),
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn viewport(&self, scale: f32, cx: &mut Context<Self>) -> impl IntoElement {
        let doc = self.document.as_ref();
        let rgb_available = doc.is_some_and(|doc| doc.fits.channels() == 3);
        let view = doc.map_or(View::Red, |doc| doc.view);
        let header = doc.is_none_or(|doc| doc.header_cutoffs);
        let enabled = doc.is_some() && !self.busy && !self.picking;
        let classic = self.classic;
        let active_tool = if classic {
            Some(self.panel)
        } else {
            self.docks.tool()
        };
        let channels = if doc.is_some() && !rgb_available {
            &View::ALL[..1]
        } else {
            &View::ALL
        };
        let tabs = classic.then(|| {
            notebook_tabs().children(channels.iter().copied().map(|target| {
                let label = if channels.len() == 1 {
                    "B&W"
                } else {
                    target.label()
                };
                notebook_tab(target.label(), label, target == view).when(enabled, |tab| {
                    tab.on_click(cx.listener(move |this, _, window, cx| {
                        this.remap(target, header, window, cx)
                    }))
                })
            }))
        });
        let canvas = div()
            .id("fits-canvas")
            .min_h_0()
            .flex_1()
            .size_full()
            .bg(rgb(if !classic {
                workbench::CANVAS
            } else if doc.is_some() {
                BG
            } else {
                0x000000
            }))
            .overflow_hidden()
            .on_drop(cx.listener(|this, paths: &ExternalPaths, window, cx| {
                if paths.paths().len() == 1 {
                    this.open(paths.paths()[0].clone(), window, cx);
                } else if !this.busy && !this.picking {
                    this.message("Drop one image or sequence at a time".into(), true);
                    cx.notify();
                }
            }))
            .when_some(doc, |canvas, doc| {
                let texture = img(doc.texture.clone()).object_fit(ObjectFit::Contain);
                if self.native_size {
                    let size = doc.texture.size(0);
                    canvas.overflow_scroll().child(
                        texture
                            .w(px(size.width.0 as f32 / scale))
                            .h(px(size.height.0 as f32 / scale))
                            .flex_none(),
                    )
                } else {
                    let display_image = doc.texture.clone();
                    let geometry = Rc::new(Cell::new(None));
                    let layout = geometry.clone();
                    let down = geometry.clone();
                    let moved = geometry.clone();
                    let display_size = doc.texture.size(0);
                    let dimensions = (doc.fits.width(), doc.fits.height());
                    let square = self.selection;
                    let selectable = active_tool == Some(Panel::Registration)
                        && self.register_dft
                        && self.sequence.is_some()
                        && !doc.stack_result
                        && enabled;
                    canvas
                        .relative()
                        .child(
                            drawing_canvas(
                                move |bounds, _, _| {
                                    let distinct = fitted_bounds(
                                        bounds,
                                        display_size.width.0 as f32,
                                        display_size.height.0 as f32,
                                    );
                                    let distinct = if classic {
                                        distinct
                                    } else {
                                        Bounds::new(
                                            bounds.origin
                                                + point(
                                                    (bounds.size.width - distinct.size.width) / 2.0,
                                                    (bounds.size.height - distinct.size.height)
                                                        / 2.0,
                                                ),
                                            distinct.size,
                                        )
                                    };
                                    layout.set(Some(distinct));
                                    distinct
                                },
                                move |clip, bounds, window, _| {
                                    let _ = window.paint_image(
                                        clip,
                                        bounds,
                                        gpui::Corners::default(),
                                        display_image.clone(),
                                        0,
                                        false,
                                    );
                                    if let Some(square) = square {
                                        let sx = f32::from(bounds.size.width) / dimensions.0 as f32;
                                        let sy =
                                            f32::from(bounds.size.height) / dimensions.1 as f32;
                                        let outline_bounds = Bounds::new(
                                            bounds.origin
                                                + point(
                                                    px(square.x as f32 * sx),
                                                    px(square.y as f32 * sy),
                                                ),
                                            size(
                                                px(square.edge as f32 * sx),
                                                px(square.edge as f32 * sy),
                                            ),
                                        );
                                        window.paint_quad(outline(
                                            outline_bounds,
                                            rgb(0xfad371),
                                            BorderStyle::Solid,
                                        ));
                                    }
                                },
                            )
                            .absolute()
                            .inset_0()
                            .size_full(),
                        )
                        .when(selectable, |canvas| {
                            canvas
                                .on_mouse_down(
                                    MouseButton::Left,
                                    cx.listener(
                                        move |this, event: &gpui::MouseDownEvent, _, cx| {
                                            this.selection_start = down.get().and_then(|bounds| {
                                                bounds.contains(&event.position).then(|| {
                                                    image_pixel(bounds, dimensions, event.position)
                                                })
                                            });
                                            if this.selection_start.is_some() {
                                                this.selection = None;
                                                cx.notify();
                                            }
                                        },
                                    ),
                                )
                                .on_mouse_move(cx.listener(
                                    move |this, event: &gpui::MouseMoveEvent, _, cx| {
                                        if let (Some(start), Some(bounds)) =
                                            (this.selection_start, moved.get())
                                        {
                                            this.selection = drag_square(
                                                start,
                                                image_pixel(bounds, dimensions, event.position),
                                            );
                                            cx.notify();
                                        }
                                    },
                                ))
                                .on_mouse_up(
                                    MouseButton::Left,
                                    cx.listener(move |this, event: &gpui::MouseUpEvent, _, cx| {
                                        if let (Some(start), Some(bounds)) =
                                            (this.selection_start.take(), geometry.get())
                                        {
                                            this.selection = drag_square(
                                                start,
                                                image_pixel(bounds, dimensions, event.position),
                                            );
                                            cx.notify();
                                        }
                                    }),
                                )
                                .on_mouse_up_out(
                                    MouseButton::Left,
                                    cx.listener(|this, _: &gpui::MouseUpEvent, _, cx| {
                                        this.selection_start = None;
                                        cx.notify();
                                    }),
                                )
                        })
                }
            })
            .when(doc.is_none() && !classic, |canvas| {
                canvas.child(self.workbench_empty(cx))
            })
            .when(doc.is_none() && classic, |canvas| {
                canvas
                    .flex()
                    .flex_col()
                    .items_center()
                    .pt(px(10.0))
                    .when_some(crate::siril_assets::icon("siril"), |canvas, logo| {
                        canvas.child(
                            img(logo)
                                .w(px(175.0))
                                .h(px(175.0))
                                .object_fit(ObjectFit::Contain),
                        )
                    })
                    .child(
                        div()
                            .mt(px(42.))
                            .text_size(px(8.))
                            .line_height(px(10.))
                            .text_center()
                            .text_color(rgb(TEXT))
                            .child("Unstable Development Version")
                            .child(div().child("commit 5a770750"))
                            .child(div().child("Please test bugs against"))
                            .child(div().child("latest git master branch"))
                            .child(div().child("before reporting them.")),
                    )
            });
        div()
            .flex()
            .flex_col()
            .min_h_0()
            .min_w_0()
            .when(classic, |pane| {
                pane.flex_none()
                    .w(px(VIEWPORT_WIDTH))
                    .border_r_1()
                    .border_color(rgb(EDGE))
            })
            .when(!classic, |pane| pane.flex_1())
            .children(tabs)
            .when_some(doc.filter(|_| classic), |pane, doc| {
                pane.child(
                    div()
                        .h(px(19.))
                        .flex_none()
                        .pr_1()
                        .text_right()
                        .text_xs()
                        .truncate()
                        .child(file_label(&doc.path)),
                )
            })
            .child(canvas)
            .when(classic, |pane| {
                pane.child(
                    div()
                        .h(px(20.))
                        .flex_none()
                        .px_1()
                        .text_xs()
                        .text_color(rgb(MUTED))
                        .when(doc.is_some(), |line| {
                            line.child(if self.native_size {
                                "100%      fwhm: N/A"
                            } else {
                                "Fit      fwhm: N/A"
                            })
                        }),
                )
            })
    }

    fn append_conversion_files(&mut self, files: impl IntoIterator<Item = PathBuf>) {
        for path in files {
            if path.is_file() && !self.conversion_files.contains(&path) {
                self.conversion_files.push(path);
            }
        }
    }

    fn pick_conversion_files(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.busy || self.picking {
            return;
        }
        self.picking = true;
        cx.notify();
        let picked = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: true,
            prompt: Some("Add files to convert".into()),
        });
        cx.spawn_in(window, async move |entity, cx| {
            let result = picked.await;
            let _ = entity.update_in(cx, |this, _, cx| {
                this.picking = false;
                match result {
                    Ok(Ok(Some(files))) => this.append_conversion_files(files),
                    Ok(Err(error)) => this.message(format!("File picker: {error}"), true),
                    _ => {}
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn pick_conversion_target(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.busy || self.picking || self.conversion_files.is_empty() {
            return;
        }
        let directory = self.conversion_files[0]
            .parent()
            .filter(|path| !path.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."));
        let response = cx.prompt_for_new_path(directory, Some("sequence_.seq"));
        self.picking = true;
        cx.notify();
        cx.spawn_in(window, async move |entity, cx| {
            let result = response.await;
            let _ = entity.update_in(cx, |this, window, cx| {
                this.picking = false;
                match result {
                    Ok(Ok(Some(path))) => this.convert_file_list(path, window, cx),
                    Ok(Err(error)) => this.message(format!("Conversion dialog: {error}"), true),
                    _ => {}
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn convert_file_list(
        &mut self,
        mut path: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if path.extension().is_none() {
            path.as_mut_os_string().push(".seq");
        }
        let files = self.conversion_files.clone();
        let cancel = Arc::new(AtomicBool::new(false));
        self.conversion_cancel = Some(cancel.clone());
        self.busy = true;
        self.error = false;
        self.status = format!("Converting {} files…", files.len());
        cx.notify();
        let job = cx.background_executor().spawn(async move {
            let result = siril_core::conversion::convert_files(files, &path, 1, &cancel);
            (path, result)
        });
        cx.spawn_in(window, async move |entity, cx| {
            let (path, result) = job.await;
            let _ = entity.update_in(cx, |this, window, cx| {
                this.conversion_cancel = None;
                this.busy = false;
                match result {
                    Ok(count) => {
                        this.message(
                            format!("Converted {count} frames to {}", file_label(&path)),
                            false,
                        );
                        this.open(path, window, cx);
                    }
                    Err(error) if error.kind() == io::ErrorKind::Interrupted => {
                        this.message("Conversion cancelled".into(), false);
                    }
                    Err(error) => this.message(format!("Conversion failed: {error}"), true),
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn can_stop(&self) -> bool {
        self.registration_cancel
            .iter()
            .chain(self.conversion_cancel.iter())
            .any(|flag| !flag.load(Ordering::Relaxed))
            || self
                .stack_job
                .as_ref()
                .is_some_and(|job| !job.cancel.load(Ordering::Relaxed))
    }

    fn stop(&mut self, cx: &mut Context<Self>) {
        for flag in self
            .registration_cancel
            .iter()
            .chain(self.conversion_cancel.iter())
        {
            flag.store(true, Ordering::Relaxed);
        }
        if let Some(job) = &self.stack_job {
            job.cancel.store(true, Ordering::Relaxed);
        }
        self.status = "Stopping…".into();
        cx.notify();
    }

    fn conversion_panel(
        &self,
        content: gpui::Stateful<gpui::Div>,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<gpui::Div> {
        let enabled = !self.busy && !self.picking;
        content
            .flex()
            .flex_col()
            .gap_1()
            .child(
                div()
                    .flex_none()
                    .text_center()
                    .font_weight(gpui::FontWeight::BOLD)
                    .child("Source"),
            )
            .child(
                div()
                    .id("convert-files")
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .flex_col()
                    .border_1()
                    .border_color(rgb(EDGE))
                    .bg(rgb(BG))
                    .on_drop(cx.listener(|this, paths: &ExternalPaths, _, cx| {
                        if !this.busy && !this.picking {
                            this.append_conversion_files(paths.paths().iter().cloned());
                            cx.notify();
                        }
                    }))
                    .child(
                        div()
                            .flex()
                            .h(px(26.))
                            .flex_none()
                            .items_center()
                            .bg(rgb(PANEL))
                            .border_b_1()
                            .border_color(rgb(EDGE))
                            .child(div().flex_1().px_1().child("Name"))
                            .child(
                                div()
                                    .w(px(65.))
                                    .border_l_1()
                                    .border_color(rgb(EDGE))
                                    .px_1()
                                    .child("Size"),
                            )
                            .child(
                                div()
                                    .w(px(85.))
                                    .border_l_1()
                                    .border_color(rgb(EDGE))
                                    .px_1()
                                    .child("Date"),
                            ),
                    )
                    .child(
                        div()
                            .id("convert-file-rows")
                            .flex_1()
                            .min_h_0()
                            .overflow_y_scroll()
                            .children(self.conversion_files.iter().enumerate().map(
                                |(idx, path)| {
                                    div()
                                        .id(("convert-file", idx))
                                        .cursor_pointer()
                                        .px_1()
                                        .h(px(23.))
                                        .truncate()
                                        .when(self.conversion_selected == Some(idx), |row| {
                                            row.bg(rgb(SELECTED))
                                        })
                                        .child(file_label(path))
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            this.conversion_selected = Some(idx);
                                            cx.notify();
                                        }))
                                },
                            )),
                    ),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .h(px(30.))
                    .flex_none()
                    .child(
                        toolbar_button("convert-add", "+", enabled).when(enabled, |button| {
                            button.on_click(cx.listener(|this, _, window, cx| {
                                this.pick_conversion_files(window, cx)
                            }))
                        }),
                    )
                    .child(
                        toolbar_button(
                            "convert-remove",
                            "−",
                            enabled && self.conversion_selected.is_some(),
                        )
                        .when(
                            enabled && self.conversion_selected.is_some(),
                            |button| {
                                button.on_click(cx.listener(|this, _, _, cx| {
                                    if let Some(idx) = this.conversion_selected.take() {
                                        if idx < this.conversion_files.len() {
                                            this.conversion_files.remove(idx);
                                        }
                                    }
                                    cx.notify();
                                }))
                            },
                        ),
                    )
                    .child(
                        toolbar_button(
                            "convert-clear",
                            "×",
                            enabled && !self.conversion_files.is_empty(),
                        )
                        .when(
                            enabled && !self.conversion_files.is_empty(),
                            |button| {
                                button.on_click(cx.listener(|this, _, _, cx| {
                                    this.conversion_selected = None;
                                    this.conversion_files.clear();
                                    cx.notify();
                                }))
                            },
                        ),
                    ),
            )
            .child(div().h(px(1.)).flex_none().bg(rgb(EDGE)))
            .child(
                div()
                    .flex_none()
                    .text_center()
                    .font_weight(gpui::FontWeight::BOLD)
                    .child("Destination"),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .h(px(28.))
                    .flex_none()
                    .child("Sequence name:")
                    .child(entry_box("").flex_1())
                    .child(entry_box("00001").w(px(60.)).flex_none())
                    .child(toolbar_button("convert-format", "FITS images  ▾", false)),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .h(px(30.))
                    .flex_none()
                    .child(
                        toolbar_button("convert-execute", "Convert", false)
                            .flex_1()
                            .flex_shrink_1(),
                    )
                    .child(div().text_color(rgb(MUTED)).child("☑ Symbolic Link"))
                    .child(div().text_color(rgb(MUTED)).child("☐ Debayer")),
            )
            .child(div().text_xs().text_color(rgb(MUTED)).child(
                format!("Supported file types: {}.", siril_core::image_io::import_formats()
                        .map(|(name, _)| name).collect::<Vec<_>>().join(", ")),
            ))
    }

    fn header_bar(&self, enabled: bool, cx: &mut Context<Self>) -> gpui::Div {
        strip()
            .h(px(43.))
            .py(px(4.0))
            .child(
                toolbar_button("open", "Open", enabled).when(enabled, |button| {
                    button.on_click(cx.listener(|this, _, window, cx| this.pick(window, cx)))
                }),
            )
            .child(toolbar_button("open-recent", "▾", false))
            .child(toolbar_button("working-directory", "⌂", false))
            .child({
                let undo = enabled
                    && self
                        .document
                        .as_ref()
                        .is_some_and(|d| d.denoise_undo.is_some());
                toolbar_button("undo", "↶", undo).when(undo, |b| {
                    b.on_click(cx.listener(|this, _, w, cx| this.filter_image(true, w, cx)))
                })
            })
            .child(toolbar_button("redo", "↷", false))
            .child(
                toolbar_button("processing", "Denoise", enabled).when(enabled, |b| {
                    b.on_click(cx.listener(|this, _, _, cx| {
                        this.panel = Panel::Denoise;
                        cx.notify();
                    }))
                }),
            )
            .child(toolbar_button("scripts", "⋯ ▾", false))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .items_center()
                    .text_xs()
                    .child(
                        div()
                            .font_weight(gpui::FontWeight::BOLD)
                            .child("Siril-0.99.11"),
                    )
                    .child(
                        div().max_w_full().truncate().text_color(rgb(MUTED)).child(
                            self.document
                                .as_ref()
                                .and_then(|d| d.path.parent())
                                .map_or_else(
                                    || {
                                        std::env::current_dir()
                                            .ok()
                                            .map(|p| p.to_string_lossy().into_owned())
                                            .unwrap_or_default()
                                    },
                                    |p| p.to_string_lossy().into_owned(),
                                ),
                        ),
                    ),
            )
            .child(
                div()
                    .text_xs()
                    .text_color(rgb(MUTED))
                    .child("Mem: N/A")
                    .child(div().child("Disk Space: N/A")),
            )
            .child(toolbar_button("threads", "−   +", false))
            .child(
                toolbar_button("save", "Save", enabled && self.document.is_some()).when(
                    enabled && self.document.is_some(),
                    |button| {
                        button.on_click(cx.listener(|this, _, window, cx| this.save_as(window, cx)))
                    },
                ),
            )
            .child(toolbar_button("save-copy", "▾", false))
            .child(toolbar_button("precision", "32 bits ▾", false))
            .child(toolbar_button("application-menu", "☰", false))
    }

    fn command_bar(&self, cx: &mut Context<Self>) -> gpui::Div {
        let running = self.can_stop();
        div()
            .flex()
            .flex_col()
            .flex_none()
            .border_t_1()
            .border_color(rgb(EDGE))
            .px_2()
            .pb_1()
            .child(
                div()
                    .text_xs()
                    .font_weight(gpui::FontWeight::BOLD)
                    .child("Command line"),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_1()
                    .child(entry_box("Type ‘help’ for the list of supported commands").flex_1())
                    .child(toolbar_button("command-settings", "⚙", false))
                    .child(
                        toolbar_button("stop-task", "✕  Stop", running)
                            .bg(rgb(0x832a30))
                            .when(running, |button| {
                                button.on_click(cx.listener(|this, _, _, cx| {
                                    this.stop(cx);
                                }))
                            }),
                    ),
            )
            .child(
                div()
                    .h(px(19.))
                    .text_center()
                    .truncate()
                    .text_xs()
                    .text_color(rgb(if self.error { ERROR } else { MUTED }))
                    .child(self.status.clone()),
            )
    }

    fn image_toolbar(&self, cx: &mut Context<Self>) -> gpui::Div {
        let enabled = self.document.is_some() && !self.busy && !self.picking;
        let (view, header) = self
            .document
            .as_ref()
            .map_or((View::Red, false), |doc| (doc.view, doc.header_cutoffs));
        let (lo, hi) = self.document.as_ref().map_or((0.0, 65535.0), |doc| {
            if header {
                doc.fits.display_cutoffs()
            } else {
                doc.fits.min_max()
            }
        });
        strip()
            .h(px(49.))
            .py_1()
            .gap_2()
            .child(
                div()
                    .text_xs()
                    .text_color(rgb(MUTED))
                    .child(format!("◯   {hi:.0}"))
                    .child(div().child(format!("◯   {lo:.0}"))),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .text_xs()
                    .child(
                        cutoff_option("cutoff-minmax", "Min/Max", !header, enabled).when(
                            enabled,
                            |button| {
                                button.on_click(cx.listener(move |this, _, window, cx| {
                                    this.remap(view, false, window, cx)
                                }))
                            },
                        ),
                    )
                    .child(
                        cutoff_option("cutoff-mips", "MIPS-LO/HI", header, enabled).when(
                            enabled,
                            |button| {
                                button.on_click(cx.listener(move |this, _, window, cx| {
                                    this.remap(view, true, window, cx)
                                }))
                            },
                        ),
                    )
                    .child(cutoff_option("cutoff-user", "User", false, false)),
            )
            .child(toolbar_button("viewport-mode", "Linear ▾", false))
            .children(
                [
                    "neg",
                    "cm",
                    "starfinder",
                    "astrometry",
                    "wcs-grid",
                    "photometry",
                ]
                .into_iter()
                .map(toolbar_icon),
            )
            .child(toolbar_button("zoom-out", "−", false))
            .child(toolbar_button("zoom-in", "+", false))
            .child(toolbar_button("fit", "⛶", enabled).when(enabled, |button| {
                button.on_click(cx.listener(|this, _, _, cx| {
                    this.native_size = false;
                    cx.notify();
                }))
            }))
            .child(
                toolbar_button("actual", "1", enabled).when(enabled, |button| {
                    button.on_click(cx.listener(|this, _, _, cx| {
                        this.native_size = true;
                        cx.notify();
                    }))
                }),
            )
            .children(
                [
                    "rotate-acw",
                    "rotate-cw",
                    "mirrorx",
                    "mirrory",
                    "tilt",
                    "histo",
                    "list",
                    "export",
                    "sum",
                ]
                .into_iter()
                .map(toolbar_icon),
            )
    }

    fn panel_control(
        &self,
        id: &'static str,
        label: &'static str,
        selected: bool,
        enabled: bool,
    ) -> gpui::Stateful<gpui::Div> {
        if self.classic {
            control(id, label, selected, enabled)
        } else {
            workbench::button(id, label, selected, enabled)
        }
    }

    fn panel_content(&self, panel: Panel, cx: &mut Context<Self>) -> gpui::Stateful<gpui::Div> {
        let content = div()
            .id(("panel-content", panel as usize))
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .p_3();
        if panel == Panel::Denoise {
            self.denoise_panel(content, cx)
        } else if panel == Panel::Conversion {
            if self.classic {
                self.conversion_panel(content, cx)
            } else {
                self.workbench_conversion(content, cx)
            }
        } else if panel == Panel::Console {
            content
                .flex()
                .flex_col()
                .gap_2()
                .children(self.log.iter().cloned().map(|line| div().child(line)))
        } else if panel == Panel::Sequence {
            if let Some(seq) = &self.sequence {
                let frame = &seq.descriptor.frames()[seq.index];
                let total = seq.descriptor.frames().len();
                let available = !self.busy && !self.picking;
                content
                    .flex()
                    .flex_col()
                    .gap_2()
                    .child("Sequence selection")
                    .child(seq.descriptor.name().to_owned())
                    .child(format!(
                        "{} / {} frames selected",
                        seq.descriptor.included_count(),
                        total
                    ))
                    .child(format!(
                        "Frame {} ({} / {}) — {}",
                        frame.number(),
                        seq.index + 1,
                        total,
                        if frame.included() {
                            "included"
                        } else {
                            "excluded"
                        }
                    ))
                    .child(
                        div()
                            .flex()
                            .gap_1()
                            .child(
                                self.panel_control(
                                    "prev",
                                    "Previous",
                                    false,
                                    available && seq.index > 0,
                                )
                                .on_click(cx.listener(
                                    |this, _, window, cx| this.move_frame(-1, window, cx),
                                )),
                            )
                            .child(
                                self.panel_control(
                                    "next",
                                    "Next",
                                    false,
                                    available && seq.index + 1 < total,
                                )
                                .on_click(
                                    cx.listener(|this, _, window, cx| {
                                        this.move_frame(1, window, cx)
                                    }),
                                ),
                            ),
                    )
            } else {
                content.child("Open a .seq descriptor to load a sequence.")
            }
        } else if panel == Panel::Registration {
            let can_run = !self.busy
                && !self.picking
                && (!self.register_dft || self.selection.is_some())
                && self.sequence.as_ref().is_some_and(|seq| {
                    seq.descriptor.frames().len() > 1
                        && (self.register_dft
                            || self.register_translation_only
                            || seq.descriptor.kind() == Kind::Regular)
                })
                && self.document.as_ref().is_some_and(|doc| !doc.stack_result);
            let label = self.selection.map_or_else(
                || "Draw a square selection in the fitted image.".into(),
                |s| format!("Selection: x={} y={} ({} × {})", s.x, s.y, s.edge, s.edge),
            );
            content
                .flex()
                .flex_col()
                .items_start()
                .gap_2()
                .child(
                    self.panel_control(
                        "register-stars",
                        "Global Star Alignment (deep-sky)",
                        !self.register_dft,
                        !self.busy,
                    )
                    .when(!self.busy, |button| {
                        button.on_click(cx.listener(|this, _, _, cx| {
                            this.register_dft = false;
                            this.selection_start = None;
                            cx.notify();
                        }))
                    }),
                )
                .child(
                    self.panel_control(
                        "register-dft",
                        "Image Pattern Alignment (planetary - full disk)",
                        self.register_dft,
                        !self.busy,
                    )
                    .when(!self.busy, |button| {
                        button.on_click(cx.listener(|this, _, _, cx| {
                            this.register_dft = true;
                            if !this.classic {
                                this.native_size = false;
                            }
                            cx.notify();
                        }))
                    }),
                )
                .when(self.register_dft, |content| content.child(label))
                .when(!self.register_dft, |content| {
                    content.child(self.panel_control("register-translation", "Translation only", self.register_translation_only, !self.busy)
                        .when(!self.busy, |button| button.on_click(cx.listener(|this, _, _, cx| {
                            this.register_translation_only = !this.register_translation_only;
                            cx.notify();
                        }))))
                    .when(!self.register_translation_only, |content| content
                        .child("Transformation:")
                        .child(div().flex().children(Transform::ALL.map(|mode| {
                            self.panel_control(mode.label(), mode.label(), mode == self.register_transform, !self.busy)
                                .when(!self.busy, |button| button.on_click(cx.listener(move |this, _, _, cx| {
                                    this.register_transform = mode;
                                    cx.notify();
                                })))
                        })))
                        .when(self.sequence.as_ref().is_some_and(|seq| seq.descriptor.kind() != Kind::Regular), |content| {
                            content.child("Resampled output currently requires a regular FITS sequence.")
                        }))
                })
                .child(
                    self.panel_control(
                        "register-selected",
                        "Register selected images",
                        self.register_selected,
                        !self.busy,
                    )
                    .when(!self.busy, |button| {
                        button.on_click(cx.listener(|this, _, _, cx| {
                            this.register_selected = !this.register_selected;
                            cx.notify();
                        }))
                    }),
                )
                .child(self.panel_control("go-register", "Go register", false, can_run).when(
                    can_run,
                    |button| {
                        button.on_click(
                            cx.listener(|this, _, window, cx| this.register_sequence(window, cx)),
                        )
                    },
                ))
        } else if panel == Panel::Preprocessing {
            let enabled = !self.busy && !self.picking;
            let can_process = enabled
                && self.document.is_some()
                && self
                    .sequence
                    .as_ref()
                    .is_none_or(|seq| seq.descriptor.kind() == Kind::Regular)
                && self.master_paths.iter().any(Option::is_some);
            content
                .flex()
                .flex_col()
                .gap_2()
                .children(
                    ["Use offset", "Use dark", "Use flat"]
                        .into_iter()
                        .enumerate()
                        .map(|(slot, label)| {
                            let path = self.master_paths[slot].as_deref();
                            div()
                                .id(("master", slot))
                                .flex()
                                .items_center()
                                .gap_1()
                                .child(
                                    self.panel_control(label, label, path.is_some(), enabled)
                                        .when(enabled, |button| {
                                            button.on_click(cx.listener(
                                                move |this, _, window, cx| {
                                                    this.pick_master(slot, label, window, cx)
                                                },
                                            ))
                                        }),
                                )
                                .child(
                                    div().flex_1().min_w_0().truncate().child(
                                        path.map_or_else(|| "Not selected".into(), file_label),
                                    ),
                                )
                                .when(path.is_some() && enabled, |row| {
                                    row.child(
                                        self.panel_control("clear", "Clear", false, true).on_click(
                                            cx.listener(move |this, _, _, cx| {
                                                this.master_paths[slot] = None;
                                                cx.notify();
                                            }),
                                        ),
                                    )
                                })
                        }),
                )
                .when(
                    self.sequence
                        .as_ref()
                        .is_some_and(|seq| seq.descriptor.kind() != Kind::Regular),
                    |content| {
                        content.child("Pre-processing currently supports regular FITS sequences.")
                    },
                )
                .child(
                    self.panel_control("preprocess", "Start pre-processing", false, can_process)
                        .when(can_process, |button| {
                            button.on_click(
                                cx.listener(|this, _, window, cx| {
                                    this.preprocess_image(window, cx)
                                }),
                            )
                        }),
                )
        } else if panel == Panel::Stacking {
            let enabled = !self.busy && !self.picking;
            let (count, total, has_metrics) = self.sequence.as_ref().map_or((0, 0, false), |seq| {
                let options = self.stacking_options(seq);
                let count = self
                    .stack_filters
                    .select(
                        &seq.descriptor,
                        options.registration_layer,
                        options.included_only,
                    )
                    .map_or(0, |indices| indices.len());
                (
                    count,
                    seq.descriptor.frames().len(),
                    options.registration_layer.is_some(),
                )
            });
            content
                .flex()
                .flex_col()
                .items_start()
                .gap_2()
                .child(div().flex().gap_2().children([false, true].map(|force| {
                    let label = if force { "16 bits" } else { "32 bits" };
                    self.panel_control(label, label, force == self.stack_force_16bit, enabled)
                        .when(enabled, |button| {
                            button.on_click(cx.listener(move |this, _, _, cx| {
                                this.stack_force_16bit = force;
                                cx.notify();
                            }))
                        })
                })))
                .child("Methods:")
                .children(StackMethod::ALL.map(|method| {
                    self.panel_control(
                        method.label(),
                        method.label(),
                        method == self.stack_method,
                        enabled,
                    )
                    .when(enabled, |button| {
                        button.on_click(cx.listener(move |this, _, _, cx| {
                            this.stack_method = method;
                            cx.notify();
                        }))
                    })
                }))
                .when(
                    matches!(
                        self.stack_method,
                        StackMethod::Average | StackMethod::Median
                    ),
                    |panel| {
                        panel
                            .child(
                                self.panel_control(
                                    "stack-output-norm",
                                    "Normalize output",
                                    self.stack_normalize_output,
                                    enabled,
                                )
                                .when(enabled, |button| {
                                    button.on_click(cx.listener(|this, _, _, cx| {
                                        this.stack_normalize_output = !this.stack_normalize_output;
                                        cx.notify();
                                    }))
                                }),
                            )
                            .child("Normalization:")
                            .child(div().flex().flex_wrap().children(Normalization::ALL.map(
                                |mode| {
                                    self.panel_control(
                                        mode.label(),
                                        mode.label(),
                                        mode == self.stack_norm,
                                        enabled,
                                    )
                                    .when(enabled, |button| {
                                        button.on_click(cx.listener(move |this, _, _, cx| {
                                            this.stack_norm = mode;
                                            cx.notify();
                                        }))
                                    })
                                },
                            )))
                    },
                )
                .when(self.stack_method == StackMethod::Average, |panel| {
                    let can_weight = enabled && self.stack_norm != Normalization::None;
                    let panel = panel.child(
                        self.panel_control(
                            "stack-weighted",
                            "Weighted",
                            self.stack_weighted && self.stack_norm != Normalization::None,
                            can_weight,
                        )
                        .when(can_weight, |button| {
                            button.on_click(cx.listener(|this, _, _, cx| {
                                this.stack_weighted = !this.stack_weighted;
                                cx.notify();
                            }))
                        }),
                    );
                    let rejection = self.rejection;
                    panel
                        .child("Rejection:")
                        .child(
                            div()
                                .flex()
                                .flex_wrap()
                                .children(Rejection::ALL.map(|kind| {
                                    self.panel_control(
                                        kind.label(),
                                        kind.label(),
                                        kind == rejection.kind,
                                        enabled,
                                    )
                                    .when(enabled, |button| {
                                        button.on_click(cx.listener(move |this, _, _, cx| {
                                            let (low, high) = kind.thresholds();
                                            this.rejection = RejectionSettings { kind, low, high };
                                            cx.notify();
                                        }))
                                    })
                                })),
                        )
                        .when(rejection.kind != Rejection::None, |panel| {
                            panel.children([(true, rejection.low), (false, rejection.high)].map(
                                |(low, value)| {
                                    div()
                                        .id(if low { "reject-low" } else { "reject-high" })
                                        .flex()
                                        .items_center()
                                        .gap_2()
                                        .child(if low {
                                            format!("Low: {value:.2}")
                                        } else {
                                            format!("High: {value:.2}")
                                        })
                                        .children(
                                            [("decrease", "−", -1.0), ("increase", "+", 1.0)].map(
                                                |(id, label, direction)| {
                                                    self.panel_control(id, label, false, enabled)
                                                        .when(enabled, |button| {
                                                            button.on_click(cx.listener(
                                                                move |this, _, _, cx| {
                                                                    let percent = matches!(
                                                                        this.rejection.kind,
                                                                        Rejection::Percentile
                                                                            | Rejection::Gesdt
                                                                    );
                                                                    let (step, max) = if percent {
                                                                        (0.01, 1.0)
                                                                    } else {
                                                                        (0.1, 99.0)
                                                                    };
                                                                    let threshold = if low {
                                                                        &mut this.rejection.low
                                                                    } else {
                                                                        &mut this.rejection.high
                                                                    };
                                                                    *threshold = ((*threshold
                                                                        / step
                                                                        + direction)
                                                                        .round()
                                                                        * step)
                                                                        .clamp(0.0, max);
                                                                    cx.notify();
                                                                },
                                                            ))
                                                        })
                                                },
                                            ),
                                        )
                                },
                            ))
                        })
                })
                .child("Frame filters:")
                .children(Metric::ALL.map(|metric| {
                    let filter = self.stack_filters.get(metric);
                    let can_add = enabled && has_metrics;
                    div()
                        .id(("frame-filter", metric as usize))
                        .flex()
                        .items_center()
                        .gap_2()
                        .child(
                            self.panel_control(
                                metric.label(),
                                metric.label(),
                                filter.is_some(),
                                can_add || enabled && filter.is_some(),
                            )
                            .when(
                                can_add || enabled && filter.is_some(),
                                |button| {
                                    button.on_click(cx.listener(move |this, _, _, cx| {
                                        this.stack_filters.set(
                                            metric,
                                            if filter.is_some() {
                                                None
                                            } else {
                                                Some(Limit::BestPercent(90.0))
                                            },
                                        );
                                        cx.notify();
                                    }))
                                },
                            ),
                        )
                        .when_some(filter, |row, filter| {
                            let percent = match filter {
                                Limit::BestPercent(p) => p,
                                _ => 90.0,
                            };
                            row.child(format!("Best {percent:.0}%")).children(
                                [("less", "−", -5.0), ("more", "+", 5.0)].map(
                                    |(id, label, step)| {
                                        self.panel_control(id, label, false, can_add).when(
                                            can_add,
                                            |button| {
                                                button.on_click(cx.listener(
                                                    move |this, _, _, cx| {
                                                        this.stack_filters.set(
                                                            metric,
                                                            Some(Limit::BestPercent(
                                                                (percent + step).clamp(5.0, 100.0),
                                                            )),
                                                        );
                                                        cx.notify();
                                                    },
                                                ))
                                            },
                                        )
                                    },
                                ),
                            )
                        })
                }))
                .child(format!(
                    "Stacking {count} images of the {total} of the sequence"
                ))
                .child(
                    self.panel_control(
                        "stack-selected",
                        "Selected frames only",
                        self.stack_included_only,
                        enabled && total > 0,
                    )
                    .when(enabled && total > 0, |button| {
                        button.on_click(cx.listener(|this, _, _, cx| {
                            this.stack_included_only = !this.stack_included_only;
                            cx.notify();
                        }))
                    }),
                )
                .child(
                    self.panel_control(
                        "stack-start",
                        "Start stacking",
                        false,
                        enabled && count >= 2,
                    )
                    .when(enabled && count >= 2, |button| {
                        button.on_click(
                            cx.listener(|this, _, window, cx| this.start_stacking(window, cx)),
                        )
                    }),
                )
        } else {
            content
                .text_color(rgb(MUTED))
                .child(format!("{} has not been ported yet.", panel.label()))
        }
    }

    fn control_center(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let tabs = notebook_tabs().children(Panel::ALL.map(|panel| {
            notebook_tab(panel.label(), panel.label(), panel == self.panel).on_click(cx.listener(
                move |this, _, _, cx| {
                    this.panel = panel;
                    cx.notify();
                },
            ))
        }));
        let content = self.panel_content(self.panel, cx);
        div()
            .flex()
            .flex_col()
            .flex_1()
            .min_w_0()
            .min_h_0()
            .bg(rgb(PANEL))
            .child(tabs)
            .child(content)
            .child(self.command_bar(cx))
    }
}

impl Render for Workspace {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let enabled = !self.busy && !self.picking;
        let title = self.document.as_ref().map_or_else(
            || "- none -".to_owned(),
            |doc| format!("Image: {}", file_label(&doc.path)),
        );
        div()
            .size_full()
            .flex()
            .flex_col()
            .bg(rgb(BG))
            .text_color(rgb(TEXT))
            .text_sm()
            .key_context("SirilWorkspace")
            .track_focus(&self.focus)
            .on_action(cx.listener(|this, _: &OpenFile, window, cx| this.pick(window, cx)))
            .on_action(cx.listener(|this, _: &SaveFileAs, window, cx| this.save_as(window, cx)))
            .on_action(cx.listener(|this, _: &CloseImage, window, cx| this.close(window, cx)))
            .when(!self.classic, |root| {
                root.on_action(cx.listener(|this, _: &PreviousFrame, window, cx| {
                    this.move_frame(-1, window, cx)
                }))
                .on_action(
                    cx.listener(|this, _: &NextFrame, window, cx| this.move_frame(1, window, cx)),
                )
                .on_action(cx.listener(|this, _: &DismissDock, _, cx| {
                    if this.docks.dismiss() {
                        this.selection_start = None;
                        cx.notify();
                    }
                }))
                .on_action(cx.listener(|this, _: &ToggleConsole, _, cx| {
                    this.docks.toggle(Panel::Console);
                    cx.notify();
                }))
            })
            .when(self.classic, |root| {
                root.child(self.header_bar(enabled, cx))
                    .child(
                        div()
                            .flex()
                            .flex_1()
                            .min_h_0()
                            .child(self.viewport(window.scale_factor(), cx))
                            .child(self.control_center(cx)),
                    )
                    .child(
                        div()
                            .h(px(20.))
                            .flex_none()
                            .pl_2()
                            .text_xs()
                            .text_color(rgb(MUTED))
                            .child(title),
                    )
                    .child(self.image_toolbar(cx))
            })
            .when(!self.classic, |root| {
                root.font_family("Geist")
                    .text_size(px(13.))
                    .text_color(rgb(workbench::FOREGROUND))
                    .bg(rgb(workbench::BASE))
                    .child(self.workbench(window, cx))
            })
    }
}

fn registration_layer(view: View) -> usize {
    match view {
        View::Red => 0,
        View::Green | View::Rgb => 1,
        View::Blue => 2,
    }
}

fn fitted_bounds(bounds: Bounds<Pixels>, width: f32, height: f32) -> Bounds<Pixels> {
    let ratio = (f32::from(bounds.size.width) / width).min(f32::from(bounds.size.height) / height);
    let fitted = size(px(width * ratio), px(height * ratio));
    Bounds::new(bounds.origin, fitted)
}

fn image_pixel(
    bounds: Bounds<Pixels>,
    (width, height): (u32, u32),
    pos: Point<Pixels>,
) -> (u32, u32) {
    let dx = f32::from(pos.x - bounds.origin.x) / f32::from(bounds.size.width);
    let dy = f32::from(pos.y - bounds.origin.y) / f32::from(bounds.size.height);
    (
        (dx * width as f32).floor().clamp(0.0, width as f32 - 1.0) as u32,
        (dy * height as f32).floor().clamp(0.0, height as f32 - 1.0) as u32,
    )
}

fn drag_square((x, y): (u32, u32), (u, v): (u32, u32)) -> Option<Square> {
    let edge = (x.abs_diff(u).min(y.abs_diff(v)) + 1).min(4096);
    (edge >= 2).then(|| Square {
        x: if u < x { x + 1 - edge } else { x },
        y: if v < y { y + 1 - edge } else { y },
        edge,
    })
}

fn strip() -> gpui::Div {
    div()
        .flex()
        .flex_none()
        .items_center()
        .gap_1()
        .p_2()
        .bg(rgb(PANEL))
        .border_b_1()
        .border_color(rgb(EDGE))
}

fn notebook_tabs() -> gpui::Div {
    div()
        .flex()
        .flex_none()
        .h(px(38.))
        .items_end()
        .bg(rgb(BG))
        .border_b_1()
        .border_color(rgb(EDGE))
}

fn notebook_tab(
    id: &'static str,
    label: &'static str,
    selected: bool,
) -> gpui::Stateful<gpui::Div> {
    div()
        .id(id)
        .flex()
        .h(px(34.))
        .px(px(11.))
        .items_center()
        .text_size(px(12.))
        .child(label)
        .when(selected, |tab| {
            tab.border_b_2().border_color(rgb(SELECTED)).bg(rgb(PANEL))
        })
        .when(!selected, |tab| tab.text_color(rgb(0xbcbcbc)))
}

fn toolbar_button(
    id: &'static str,
    title: &'static str,
    enabled: bool,
) -> gpui::Stateful<gpui::Div> {
    control(id, title, false, enabled)
        .flex()
        .h(px(29.))
        .items_center()
        .justify_center()
        .bg(rgb(0x333333))
        .border_1()
        .border_color(rgb(EDGE))
}

fn entry_box(placeholder: &'static str) -> gpui::Div {
    div()
        .h(px(27.))
        .flex()
        .items_center()
        .px_2()
        .truncate()
        .text_xs()
        .text_color(rgb(MUTED))
        .bg(rgb(BG))
        .border_1()
        .border_color(rgb(EDGE))
        .rounded_sm()
        .child(placeholder)
}

fn toolbar_icon(name: &'static str) -> gpui::Div {
    div()
        .w(px(25.))
        .h(px(26.))
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .opacity(0.54)
        .when_some(crate::siril_assets::icon(name), |el, icon| {
            el.child(
                img(icon)
                    .w(px(23.))
                    .h(px(23.))
                    .object_fit(ObjectFit::Contain),
            )
        })
}

fn cutoff_option(
    id: &'static str,
    label: &'static str,
    selected: bool,
    enabled: bool,
) -> gpui::Stateful<gpui::Div> {
    div()
        .id(id)
        .flex()
        .gap_1()
        .h(px(13.))
        .items_center()
        .text_size(px(10.))
        .child(
            div()
                .text_color(rgb(if selected { SELECTED } else { MUTED }))
                .child(if selected { "⦿" } else { "◯" }),
        )
        .child(label)
        .when(enabled, |el| el.cursor_pointer())
}

fn control(
    id: &'static str,
    label: &'static str,
    selected: bool,
    enabled: bool,
) -> gpui::Stateful<gpui::Div> {
    div()
        .id(id)
        .debug_selector(|| id.into())
        .px_2()
        .py_1()
        .rounded_sm()
        .flex_none()
        .child(label)
        .when(selected, |button| button.bg(rgb(SELECTED)))
        .when(enabled, |button| {
            button.cursor_pointer().hover(|style| style.bg(rgb(EDGE)))
        })
        .when(!enabled, |button| button.text_color(rgb(MUTED)))
}

fn load_file(
    path: &Path,
    sequence: Option<ActiveSequence>,
    mut view: View,
    header_cutoffs: bool,
) -> io::Result<Loaded> {
    let sequence = match sequence {
        None if path
            .extension()
            .is_some_and(|extension| extension.eq_ignore_ascii_case("seq")) =>
        {
            let descriptor = Arc::new(Sequence::open(path)?);
            let index = descriptor.reference().unwrap_or(0);
            Some(ActiveSequence {
                path: path.to_owned(),
                descriptor,
                index,
            })
        }
        None if path
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("ser")) =>
        {
            let descriptor_path = path.with_extension("seq");
            if descriptor_path.is_file() {
                let descriptor = Sequence::open(&descriptor_path)?;
                if descriptor.kind() != Kind::Ser {
                    return Err(io::Error::other(
                        "the existing descriptor is not a SER sequence",
                    ));
                }
                let index = descriptor.reference().unwrap_or(0);
                return load_file(
                    &descriptor_path,
                    Some(ActiveSequence {
                        path: descriptor_path.clone(),
                        descriptor: Arc::new(descriptor),
                        index,
                    }),
                    view,
                    header_cutoffs,
                );
            }
            let ser = Ser::open(path)?;
            let name = path
                .file_stem()
                .ok_or_else(|| io::Error::other("missing SER name"))?
                .to_string_lossy();
            let descriptor = Arc::new(Sequence::for_ser(&name, ser.frame_count(), ser.channels())?);
            Some(ActiveSequence {
                path: path.to_owned(),
                descriptor,
                index: 0,
            })
        }
        other => other,
    };
    let (path, fits) = match &sequence {
        Some(seq) if seq.descriptor.kind() == Kind::Ser => {
            let path = if seq
                .path
                .extension()
                .is_some_and(|ext| ext.eq_ignore_ascii_case("ser"))
            {
                seq.path.clone()
            } else {
                let candidate = seq.path.with_extension("ser");
                if candidate.is_file() {
                    candidate
                } else {
                    seq.path.with_extension("SER")
                }
            };
            let number = u32::try_from(seq.descriptor.frames()[seq.index].number())
                .map_err(|_| io::Error::other("negative SER frame number"))?;
            let fits = Ser::open(&path)?.frame(number)?;
            (path, fits)
        }
        Some(seq) => {
            let path = seq.descriptor.frame_path(&seq.path, seq.index, "fit")?;
            let fits = FitsImage::open(&path)?;
            (path, fits)
        }
        None => (path.to_owned(), siril_core::image_io::open(path)?),
    };
    let fits = Arc::new(fits);
    if fits.channels() == 1 {
        view = View::Red;
    }
    let texture = make_texture(&fits, view, header_cutoffs)?;
    Ok(Loaded {
        path,
        fits,
        texture,
        view,
        sequence,
    })
}

fn make_texture(
    fits: &FitsImage,
    view: View,
    header_cutoffs: bool,
) -> io::Result<Arc<RenderImage>> {
    let preview = preview::linear(fits, view, header_cutoffs)?;
    let pixels = image::RgbaImage::from_raw(preview.width, preview.height, preview.bgra)
        .ok_or_else(|| io::Error::other("unexpected preview buffer size"))?;
    Ok(Arc::new(RenderImage::new(vec![image::Frame::new(pixels)])))
}

fn file_label(path: &Path) -> String {
    path.file_name()
        .unwrap_or(path.as_os_str())
        .to_string_lossy()
        .into_owned()
}

pub fn run(initial_path: Option<PathBuf>, classic: bool) {
    gpui_platform::application().run(move |cx: &mut App| {
        if !classic {
            workbench::load_fonts(cx);
        }
        cx.bind_keys([
            KeyBinding::new("ctrl-o", OpenFile, Some("SirilWorkspace")),
            KeyBinding::new("ctrl-shift-s", SaveFileAs, Some("SirilWorkspace")),
            KeyBinding::new("ctrl-w", CloseImage, Some("SirilWorkspace")),
        ]);
        if !classic {
            cx.bind_keys([
                KeyBinding::new("left", PreviousFrame, Some("SirilWorkspace")),
                KeyBinding::new("right", NextFrame, Some("SirilWorkspace")),
                KeyBinding::new("escape", DismissDock, Some("SirilWorkspace")),
                KeyBinding::new("ctrl-j", ToggleConsole, Some("SirilWorkspace")),
            ]);
        }
        let mut initial_size = if classic {
            size(px(1120.), px(765.))
        } else {
            size(px(1376.), px(835.))
        };
        let mut min_size = size(px(960.), px(640.));
        if !classic && let Some(display) = cx.primary_display() {
            let screen = display.visible_bounds().size;
            initial_size.width = initial_size.width.min(screen.width);
            initial_size.height = initial_size.height.min(screen.height);
            min_size.width = min_size.width.min(initial_size.width);
            min_size.height = min_size.height.min(initial_size.height);
        }
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(Bounds::centered(
                None,
                initial_size,
                cx,
            ))),
            window_min_size: Some(min_size),
            ..Default::default()
        };
        if let Err(error) = cx.open_window(options, move |window, cx| {
            window.set_window_title("Siril Max");
            cx.new(|cx| {
                let mut workspace = Workspace::new(cx, classic);
                workspace.focus.focus(window, cx);
                if let Some(path) = initial_path {
                    workspace.open(path, window, cx);
                }
                workspace
            })
        }) {
            eprintln!("Could not open the Siril Max window: {error}");
            cx.quit();
            return;
        }
        cx.on_window_closed(|cx, _| {
            if cx.windows().is_empty() {
                cx.quit();
            }
        })
        .detach();
        cx.activate(true);
    });
}
