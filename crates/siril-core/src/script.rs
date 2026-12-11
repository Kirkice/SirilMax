// SPDX-License-Identifier: GPL-3.0-or-later
// Command syntax and execution order reference Siril src/core/command.c and
// command_line_processor.c. Copyright (C) 2005-2011 Francois Meyer;
// Copyright (C) 2012-2021 team free-astro.

use crate::{
    calibration::{
        Calibration, FlatNormalization, Masters, PreprocessOptions, preprocess_sequence,
    },
    fits::{FitsImage, ImageOp},
    frame_filter::{Filters, Limit, Metric},
    normalization::Normalization,
    registration::{self, StarOptions, Transform},
    rejection::{Rejection, Settings as RejectionSettings},
    sequence::Sequence,
    stacking::{self, Combination, Method, Options},
};
use std::{
    io::{self, BufRead},
    path::{Path, PathBuf},
};

mod sequence_commands;
use sequence_commands::SequenceTransform;

const BASELINE: [u32; 3] = [0, 99, 11];

/// `PRINT_NOT_FOR_SEQUENCE` in `src/core/command.c`.
const NOT_FOR_SEQUENCE: &str = "This command cannot be applied on a sequence.";

/// A line produced while executing a script or a console command.
#[derive(Clone, Copy, Debug)]
pub enum Message<'a> {
    /// A log message. The console prints it with a "log: " prefix.
    Log(&'a str),
    /// Raw standard output that bypasses the log prefix (timestamps,
    /// progress reports and the "Script thread exiting" trailer).
    Raw(&'a str),
}

impl<'a> Message<'a> {
    pub fn text(self) -> &'a str {
        match self {
            Message::Log(text) | Message::Raw(text) => text,
        }
    }
}

/// Strips the Windows verbatim prefix so logged paths read like the reference
/// implementation's plain absolute paths.
fn simplify_path(path: PathBuf) -> PathBuf {
    let text = path.as_os_str().to_string_lossy();
    if let Some(rest) = text.strip_prefix("\\\\?\\UNC\\") {
        PathBuf::from(format!("\\\\{rest}"))
    } else if let Some(rest) = text.strip_prefix("\\\\?\\") {
        PathBuf::from(rest)
    } else {
        path
    }
}

fn unix_time() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| elapsed.as_secs())
        .unwrap_or(0)
}

#[derive(Clone, Copy)]
pub struct SessionOptions {
    pub force_16bit: bool,
    pub check_requires: bool,
    pub debayer_algo: u32,
    pub bayer_pattern: u32,
    pub use_bayer_header: bool,
    pub roworder_top_down: bool,
    pub bayer_offset: [i32; 2],
    pub xtrans_af: Option<(usize, usize, usize, usize)>,
    pub xtrans_sample: Option<(usize, usize, usize, usize)>,
}

impl Default for SessionOptions {
    fn default() -> Self {
        Self {
            force_16bit: false,
            check_requires: true,
            debayer_algo: 8, // BAYER_RCD
            bayer_pattern: 0, // BAYER_FILTER_RGGB
            use_bayer_header: true,
            roworder_top_down: true,
            bayer_offset: [0; 2],
            xtrans_af: None,
            xtrans_sample: None,
        }
    }
}

/// A session owns the script's working directory and virtual current image.
/// It never changes the process working directory, so GUI sessions can run off-thread.
pub struct Session {
    directory: PathBuf,
    image: Option<FitsImage>,
    selection: Option<[u32; 4]>,
    /// `com.uniq->filename` as loaded, used for derived output names.
    image_name: Option<String>,
    force_16bit: bool,
    check_requires: bool,
    debayer_algo: u32,
    bayer_pattern: u32,
    use_bayer_header: bool,
    roworder_top_down: bool,
    bayer_offset: [i32; 2],
    xtrans_af: Option<(usize, usize, usize, usize)>,
    xtrans_sample: Option<(usize, usize, usize, usize)>,
    fits_ext: String,
    max_threads: usize,
    memory_ratio: f64,
    stars: Vec<crate::stars::Star>,
    active_sequence: Option<(PathBuf, Sequence)>,
    finder_sigma: f64,
    finder_roundness: f64,
}

impl Session {
    pub fn new(directory: impl Into<PathBuf>) -> io::Result<Self> {
        Self::with_options(
            directory,
            SessionOptions {
                check_requires: false,
                ..SessionOptions::default()
            },
        )
    }

    pub fn with_options(
        directory: impl Into<PathBuf>,
        options: SessionOptions,
    ) -> io::Result<Self> {
        let directory = simplify_path(std::fs::canonicalize(directory.into())?);
        if !directory.is_dir() {
            return Err(invalid("working path is not a directory"));
        }
        Ok(Self {
            directory,
            image: None,
            selection: None,
            image_name: None,
            force_16bit: options.force_16bit,
            check_requires: options.check_requires,
            debayer_algo: options.debayer_algo,
            bayer_pattern: options.bayer_pattern,
            use_bayer_header: options.use_bayer_header,
            roworder_top_down: options.roworder_top_down,
            bayer_offset: options.bayer_offset,
            xtrans_af: options.xtrans_af,
            xtrans_sample: options.xtrans_sample,
            fits_ext: ".fit".to_string(),
            max_threads: std::thread::available_parallelism()
                .map(|n| n.get())
                .unwrap_or(1),
            memory_ratio: 0.9,
            stars: Vec::new(),
            active_sequence: None,
            finder_sigma: 5.0,
            finder_roundness: 0.5,
        })
    }

    pub fn directory(&self) -> &Path {
        &self.directory
    }

    pub fn image(&self) -> Option<&FitsImage> {
        self.image.as_ref()
    }
    pub fn take_image(&mut self) -> Option<FitsImage> {
        self.image.take()
    }

    fn debayer_config(&self) -> crate::demosaicing::DebayerConfig {
        crate::demosaicing::DebayerConfig {
            algo: crate::demosaicing::DebayerAlgo::from_u32(self.debayer_algo),
            pattern: self.bayer_pattern,
            use_bayer_header: self.use_bayer_header,
            roworder_top_down: self.roworder_top_down,
            bayer_offset: self.bayer_offset,
        }
    }

    pub fn run(&mut self, input: impl BufRead, log: impl FnMut(Message)) -> io::Result<()> {
        self.run_mode(input, log, true)
    }

    /// Executes a single line as if it had been typed in the interactive
    /// console: non-scriptable commands are allowed and `requires` is not
    /// enforced. Used by the GUI and by tests that exercise GUI-only commands.
    pub fn command_line(&mut self, line: &str, mut log: impl FnMut(Message)) -> io::Result<()> {
        let words = tokenize(line)?;
        let Some((command, args)) = words.split_first() else {
            return Ok(());
        };
        self.dispatch(command, args, &mut log, false)?;
        Ok(())
    }

    fn run_mode(
        &mut self,
        input: impl BufRead,
        mut log: impl FnMut(Message),
        script: bool,
    ) -> io::Result<()> {
        let saved = self.directory.clone();
        let started = std::time::Instant::now();
        let mut checked = false;
        let mut failure: Option<io::Error> = None;
        for (index, line) in input.lines().enumerate() {
            let line = match line {
                Ok(line) => line,
                Err(error) => {
                    failure = Some(error);
                    break;
                }
            };
            let line = if index == 0 {
                line.trim_start_matches('\u{feff}').to_string()
            } else {
                line
            };
            // Comments are echoed as-is.
            if line.starts_with('#') {
                log(Message::Log(&line));
                continue;
            }
            let line = line.trim_end_matches('\r');
            if line.is_empty() {
                continue;
            }
            let words = match tokenize(line) {
                Ok(words) => words,
                Err(error) => {
                    failure = Some(error);
                    break;
                }
            };
            let Some((command, args)) = words.split_first() else {
                continue;
            };
            if command.eq_ignore_ascii_case("requires") {
                checked = true;
            } else if self.check_requires && !checked {
                log(Message::Log(
                    "The \"requires\" command is missing at the top of the script file. This command is needed to check script compatibility.",
                ));
                failure = Some(invalid("script does not start with requires"));
                break;
            }
            if let Err(error) = self.dispatch(command, args, &mut log, script) {
                if std::env::var_os("SIRIL_MAX_DEBUG_ERRORS").is_some() {
                    eprintln!("debug: {command}: {error:?}");
                }
                // `parse_line()` replaces the blanks with NULs in place, so the
                // C message shows only the first word of the failing line.
                let shown = line.split_ascii_whitespace().next().unwrap_or(line);
                log(Message::Log(&format!(
                    "Error in line {}: '{shown}'.",
                    index + 1
                )));
                log(Message::Log("Exiting batch processing."));
                failure = Some(error);
                break;
            }
        }
        // `com.script = FALSE` and siril_change_dir(saved_cwd).
        self.directory = saved;
        log(Message::Log(&format!(
            "Setting CWD (Current Working Directory) to '{}'",
            self.directory.display()
        )));
        match failure {
            None => {
                log(Message::Log("Script execution finished successfully."));
                show_time_msg(
                    &mut log,
                    "Total execution time",
                    started.elapsed(),
                );
                log(Message::Raw("Script thread exiting"));
                Ok(())
            }
            Some(error) => {
                log(Message::Log("Script execution failed."));
                log(Message::Raw("progress: Script execution failed., 100.00%"));
                log(Message::Raw("Script thread exiting"));
                Err(error)
            }
        }
    }

    /// Mirrors `execute_command()` from command_line_processor.c: command
    /// lookup, argument-count validation, the scriptable check and the
    /// "Running command" echo.
    fn dispatch(
        &mut self,
        command: &str,
        args: &[String],
        mut log: impl FnMut(Message),
        script: bool,
    ) -> io::Result<()> {
        let Some(info) = crate::commands::find(command) else {
            log(Message::Log(&format!(
                "Unknown command: '{command}' or not implemented yet"
            )));
            return Err(unsupported(format!("unknown command: {command}")));
        };
        if args.len() < info.nbarg {
            log(Message::Log(&format!("Usage: {}", info.usage)));
            return Err(invalid(format!("missing arguments for {command}")));
        }
        if script && !info.scriptable {
            log(Message::Log(&format!(
                "This command cannot be used in a script: {}",
                info.name
            )));
            return Err(invalid(format!("not scriptable: {command}")));
        }
        log(Message::Log(&format!("Running command: {command}")));
        let raw = format!("{}: running command {command}", unix_time());
        log(Message::Raw(&raw));
        self.execute(&command.to_ascii_lowercase(), args, &mut log)?;
        Ok(())
    }

    fn execute(
        &mut self,
        command: &str,
        args: &[String],
        mut log: impl FnMut(Message),
    ) -> io::Result<()> {
        match (command, args) {
            ("requires", [req]) => {
                let values = req
                    .split('.')
                    .map(str::parse::<u32>)
                    .collect::<Result<Vec<_>, _>>()
                    .map_err(|_| invalid("required version is not correct"))?;
                let version: [u32; 3] = values
                    .try_into()
                    .map_err(|_| invalid("required version must have three components"))?;
                if version > BASELINE {
                    return Err(unsupported(format!(
                        "script requires Siril {req}, newer than the 0.99.11 baseline"
                    )));
                }
            }
            ("cd", [directory, tail @ ..]) => {
                let target = self.directory.join(
                    std::iter::once(directory)
                        .chain(tail)
                        .cloned()
                        .collect::<Vec<_>>()
                        .join(" "),
                );
                let path = if target.is_dir() {
                    simplify_path(std::fs::canonicalize(&target)?)
                } else {
                    log(Message::Log(&format!(
                        "'{}' No such file or directory",
                        target.display()
                    )));
                    return Err(invalid("working path does not exist"));
                };
                self.directory = path;
                log(Message::Log(&format!(
                    "Setting CWD (Current Working Directory) to '{}'",
                    self.directory.display()
                )));
            }
            ("load", [image, tail @ ..]) => {
                let name = std::iter::once(image)
                    .chain(tail)
                    .cloned()
                    .collect::<Vec<_>>()
                    .join(" ");
                let path = self.directory.join(&name);
                if path.extension().is_some_and(|ext| {
                    ext.eq_ignore_ascii_case("seq") || ext.eq_ignore_ascii_case("ser")
                }) {
                    self.load_active_sequence(path, &mut log)?;
                    return Ok(());
                }
                if !path.try_exists()? {
                    log(Message::Log(&format!("File [{name}] does not exist.")));
                    return Err(io::Error::new(io::ErrorKind::NotFound, "file not found"));
                }
                // close_single_image() / free_image_data() announce themselves on
                // stdout before the new file is read.
                log(Message::Raw("MODE: closing single image"));
                log(Message::Raw(
                    "free_image_data() called, clearing loaded image",
                ));
                let opened = crate::image_io::open(path)?;
                if crate::commands::is_fits_extension(
                    Path::new(&name)
                        .extension()
                        .and_then(|ext| ext.to_str())
                        .unwrap_or_default(),
                ) {
                    log(Message::Log(&format!(
                        "Reading FITS: file {}, {} layer(s), {}x{} pixels",
                        // `readfits()` logs `g_path_get_basename(filename)`.
                        Path::new(&name)
                            .file_name()
                            .map(|value| value.to_string_lossy())
                            .unwrap_or_default(),
                        opened.channels(),
                        opened.width(),
                        opened.height()
                    )));
                }
                self.image = Some(opened);
                self.selection = None;
                self.image_name = Some(name.clone());
                self.active_sequence = None;
                self.stars.clear();
                log(Message::Raw("Loading image OK, now displaying"));
            }
            ("save", [path]) => {
                let image = self
                    .image
                    .as_ref()
                    .ok_or_else(|| invalid("no image is loaded"))?;
                let target = output_fits_with_ext(self.directory.join(path), &self.fits_ext)?;
                // `savefits()` logs the name it actually opened, which keeps a
                // non-FITS suffix and appends the configured extension.
                let name = if has_fits_extension(Path::new(path)) {
                    path.clone()
                } else {
                    format!("{path}{}", self.fits_ext)
                };
                Self::save_fits(image, &name, &target, &mut log)?;
            }
            ("savebmp" | "savepnm" | "savepng" | "savetif" | "savetif8" | "savetif32" | "savejpg",
                [name, rest @ ..]) => {
                let image = self
                    .image
                    .as_ref()
                    .ok_or_else(|| invalid("This command cannot be applied on a sequence."))?;
                // `process_savejpg()` reads the quality only as a third word and
                // keeps 100 when the argument is missing or out of range.
                let quality = match (command, rest) {
                    ("savejpg", []) => 100,
                    ("savejpg", [quality]) => quality
                        .parse::<i32>()
                        .ok()
                        .filter(|value| (1..=100).contains(value))
                        .unwrap_or(100),
                    (_, []) => 0,
                    _ => return Err(invalid("Wrong parameters.")),
                };
                // Every writer but NetPBM appends its extension unconditionally.
                let names = match command {
                    "savebmp" => (format!("{name}.bmp"), "bmp"),
                    "savepng" => (format!("{name}.png"), "png"),
                    "savejpg" => (format!("{name}.jpg"), "jpg"),
                    "savetif" => (format!("{name}.tif"), "tif"),
                    "savetif8" => (format!("{name}.tif"), "tif"),
                    "savetif32" => (format!("{name}.tif"), "tif"),
                    _ => (name.to_owned(), "pnm"),
                };
                let requested = self.directory.join(&names.0);
                match command {
                    "savebmp" => crate::export::save_bmp(&requested, image)?,
                    "savepng" => crate::export::save_png(
                        &requested,
                        image,
                        if image.bitpix() == 8 { 1 } else { 2 },
                        image.channels() == 3,
                    )?,
                    "savejpg" => crate::export::save_jpeg(&requested, image, quality)?,
                    "savetif8" => crate::export::save_tiff(&requested, image, 8)?,
                    "savetif32" => crate::export::save_tiff(&requested, image, 32)?,
                    "savetif" => crate::export::save_tiff(&requested, image, 16)?,
                    _ => {}
                }
                let saved = if command == "savepnm" {
                    // `saveNetPBM()` may have appended `.pgm` or `.ppm`.
                    let (_path, suffix) = crate::export::save_netpbm(&requested, image)?;
                    format!("{name}{suffix}")
                } else {
                    names.0
                };
                let size = format!(
                    "{} layer(s), {}x{} pixels",
                    image.channels(),
                    image.width(),
                    image.height()
                );
                match command {
                    "savebmp" => log(Message::Log(&format!("Saving BMP: file {saved}, {size}"))),
                    "savepnm" => log(Message::Log(&format!("Saving NetPBM: file {saved}, {size}"))),
                    "savepng" => log(Message::Log(&format!("Saving PNG: file {saved}, {size}"))),
                    "savejpg" => log(Message::Log(&format!(
                        "Saving JPG: file {saved}, quality={quality}%, {size}"
                    ))),
                    "savetif8" => {
                        log(Message::Log(&format!("Saving TIFF: 8-bit file {saved}, {size}")))
                    }
                    "savetif32" => {
                        log(Message::Log(&format!("Saving TIFF: 32-bit file {saved}, {size}")))
                    }
                    _ => log(Message::Log(&format!("Saving TIFF: 16-bit file {saved}, {size}"))),
                }
            }
            ("split_cfa", []) => {
                let image = self
                    .image
                    .as_ref()
                    .ok_or_else(|| invalid("This command cannot be applied on a sequence."))?;
                if image.channels() == 1 {
                    let stem = self.image_stem()?;
                    let planes = crate::extraction::split_cfa(image)?;
                    for (index, plane) in planes.iter().enumerate() {
                        let name = format!("CFA{index}_{stem}{}", self.fits_ext);
                        let path = self.directory.join(&name);
                        Self::save_fits(plane, &name, &path, &mut log)?;
                    }
                } else {
                    log(Message::Log(
                        "Siril cannot split CFA channel. Make sure your image is in CFA mode.",
                    ));
                    return Err(invalid("split_cfa needs a CFA image"));
                }
            }
            ("extract_ha" | "extract_green" | "extract_haoiii", []) => {
                let image = self
                    .image
                    .as_ref()
                    .ok_or_else(|| invalid("This command cannot be applied on a sequence."))?;
                if image.channels() != 1 {
                    log(Message::Log(
                        "Siril cannot split CFA channel. Make sure your image is in CFA mode.",
                    ));
                    return Err(invalid("CFA extraction needs a CFA image"));
                }
                let stem = self.image_stem()?;
                let tile = self.log_pattern(image, &mut log)?;
                match command {
                    "extract_ha" => {
                        let product = crate::extraction::extract_ha(image, tile)?;
                        let name = format!("Ha_{stem}{}", self.fits_ext);
                        let path = self.directory.join(&name);
                        Self::save_fits(&product, &name, &path, &mut log)?;
                    }
                    "extract_green" => {
                        let product = crate::extraction::extract_green(image, tile)?;
                        let name = format!("Green_{stem}{}", self.fits_ext);
                        let path = self.directory.join(&name);
                        Self::save_fits(&product, &name, &path, &mut log)?;
                    }
                    _ => {
                        let (ha, oiii) = crate::extraction::extract_ha_oiii(image, tile)?;
                        let paths = [
                            (format!("Ha_{stem}{}", self.fits_ext), &ha),
                            (format!("OIII_{stem}{}", self.fits_ext), &oiii),
                        ];
                        for (name, product) in paths {
                            let path = self.directory.join(&name);
                            Self::save_fits(product, &name, &path, &mut log)?;
                        }
                    }
                }
            }
            ("grey_flat", []) => {
                let image = self.geometry_image()?;
                if image.channels() != 1 {
                    log(Message::Log(
                        "Siril cannot split CFA channel. Make sure your image is in CFA mode.",
                    ));
                    return Err(invalid("grey_flat needs a CFA image"));
                }
                crate::extraction::grey_flat(image)?;
            }
            ("setext", [ext]) => {
                let lower = ext.to_ascii_lowercase();
                if !matches!(lower.as_str(), "fit" | "fts" | "fits") {
                    log(Message::Log(&format!("FITS extension unknown: {ext}")));
                }
                self.fits_ext = format!(".{lower}");
            }
            ("setcpu", [count]) => {
                let proc_in = count.parse::<usize>().unwrap_or(0);
                let proc_max = std::thread::available_parallelism()
                    .map(|n| n.get())
                    .unwrap_or(1);
                if proc_in < 1 || proc_in > proc_max {
                    return Err(invalid(format!(
                        "Number of logical processors MUST be greater than 0 and lower or equal to {proc_max}."
                    )));
                }
                self.max_threads = proc_in;
                log(Message::Log(&format!("Using now {proc_in} logical processor(s)")));
            }
            ("setmem", [ratio]) => {
                let ratio = ratio.parse::<f64>().unwrap_or(0.0);
                if !(0.05..=4.0).contains(&ratio) {
                    return Err(invalid(
                        "The accepted range for the ratio of memory used for stacking is [0.05, 4], with values below the available memory recommended",
                    ));
                }
                if ratio > 1.0 {
                    log(Message::Log(&format!(
                        "Setting the ratio of memory used for stacking above 1 will require the use of on-disk memory, which can be very slow and is unrecommended ({ratio} requested)"
                    )));
                }
                self.memory_ratio = ratio;
                log(Message::Log(&format!("Usable memory for stacking changed to {ratio}")));
            }
            ("setref", [sequence, image_number]) => {
                let path = input_sequence(self.directory.join(sequence), &self.fits_ext, &mut log);
                let mut seq = Sequence::open(&path)?;
                let n = image_number.parse::<i64>().unwrap_or(0) - 1;
                if n < 0 || n >= seq.frames().len() as i64 {
                    return Err(invalid(format!(
                        "The reference image must be set between 1 and {}",
                        seq.frames().len()
                    )));
                }
                let idx = n as usize;
                seq.set_reference(Some(idx))?;
                seq.set_included(idx, true)?;
                seq.save(&path, true)?;
            }
            ("close", []) => {
                log(Message::Raw("MODE: closing single image"));
                log(Message::Raw(
                    "free_image_data() called, clearing loaded image",
                ));
                self.image = None;
                self.selection = None;
                self.image_name = None;
                self.active_sequence = None;
                self.stars.clear();
            }
            ("set16bits" | "set32bits", []) => {
                self.force_16bit = command == "set16bits";
                log(Message::Log(if self.force_16bit {
                    "16-bit per channel in processed images mode is active"
                } else {
                    "32-bit per channel in processed images mode is active"
                }));
            }
            ("mirrorx" | "mirrory" | "rotatepi", _) => {
                let image = self.geometry_image().map_err(|e| logged(e, &mut log))?;
                match command {
                    "mirrorx" => image.flip_axes(false, true)?,
                    "mirrory" => image.flip_axes(true, false)?,
                    _ => image.flip_axes(true, true)?,
                }
            }
            ("crop", args) => {
                let selection = self.selection;
                let image = self.geometry_image()?;
                let message = "Crop: select a region or provide x, y, width, height";
                if let Some([x, y, w, h]) = selection {
                    if let Err(error) = image.crop_top_left(x, y, w, h) {
                        log(Message::Log(&error.to_string()));
                        return Err(error);
                    }
                } else if let [x, y, w, h] = args {
                    // `process_crop()` parses with `g_ascii_strtoull()`, so a
                    // malformed word becomes zero rather than an error.
                    let word = |value: &str| parse_unsigned(value) as u32;
                    let [x, y, w, h] = [word(x), word(y), word(w), word(h)];
                    if let Err(error) = image.crop_top_left(x, y, w, h) {
                        log(Message::Log(&error.to_string()));
                        return Err(error);
                    }
                } else {
                    log(Message::Log(message));
                    return Err(invalid(message));
                }
                self.selection = None;
            }
            ("boxselect", args) => {
                let image = self
                    .image
                    .as_ref()
                    .ok_or_else(|| invalid("Load an image or a sequence first, aborting"))?;
                if let Some([x, y, w, h]) = self.selection {
                    if !args.is_empty() {
                        return Err(invalid("A selection is already made, aborting"));
                    }
                    log(Message::Log(&format!("Current selection [x, y, w, h]: {x} {y} {w} {h}")));
                } else {
                    let [x, y, w, h] = args else {
                        return Err(invalid("Please specify x, y, w and h, aborting"));
                    };
                    let parse_i = |s: &str| {
                        s.parse::<i64>()
                            .map_err(|_| invalid("Selection: invalid parameters."))
                    };
                    let (xi, yi, wi, hi) = (parse_i(x)?, parse_i(y)?, parse_i(w)?, parse_i(h)?);
                    if xi < 0 || yi < 0 {
                        return Err(invalid("Selection: x and y must be positive values."));
                    }
                    if wi <= 0 || hi <= 0 {
                        return Err(invalid(
                            "Selection: width and height must be greater than 0.",
                        ));
                    }
                    let (xu, yu, wu, hu) = (xi as u32, yi as u32, wi as u32, hi as u32);
                    if xu.saturating_add(wu) > image.width()
                        || yu.saturating_add(hu) > image.height()
                    {
                        return Err(invalid(format!(
                            "Crop: width and height, respectively, must be less than {} and {}.",
                            image.width(),
                            image.height()
                        )));
                    }
                    self.selection = Some([xu, yu, wu, hu]);
                }
            }
            ("neg", []) => {
                self.geometry_image()?.negative()?;
            }
            ("fix_xtrans", []) => {
                let af = self.xtrans_af;
                let sam = self.xtrans_sample;
                let img = self.geometry_image()?;
                crate::cfa::fix_xtrans_ac(img, af, sam)?;
            }
            ("log", []) => {
                self.geometry_image()?.log_lut()?;
            }
            ("asinh", [beta, ..]) => {
                let beta = beta.parse::<f64>().unwrap_or(0.0);
                self.geometry_image()?.asinh_stretch(beta, 0.0, false)?;
            }
            ("mtf", [lo, mid, hi, ..]) => {
                let lo = lo.parse::<f32>().unwrap_or(0.0);
                let mid = mid.parse::<f32>().unwrap_or(0.0);
                let hi = hi.parse::<f32>().unwrap_or(0.0);
                self.geometry_image()?.mtf_stretch(lo, mid, hi)?;
            }
            ("seqmtf", [name, lo, mid, hi, args @ ..]) => {
                let lo = parse_double(lo) as f32;
                let mid = parse_double(mid) as f32;
                let hi = parse_double(hi) as f32;
                self.transform_sequence(
                    name, args, "mtf_", SequenceTransform::Mtf,
                    |frame| frame.mtf_stretch(lo, mid, hi), &mut log,
                ).map_err(|error| logged(error, &mut log))?;
            }
            ("ddp", [level, coeff, sigma, ..]) => {
                let level = parse_unsigned(level) as i32;
                let coeff = parse_double(coeff) as f32;
                let sigma = parse_double(sigma) as f32;
                let image = self.geometry_image()
                    .map_err(|error| logged(error, &mut log))?;
                if !(0..=65535).contains(&level) {
                    log(Message::Log("ddp level argument must be [0, 65535]"));
                } else if sigma > 0.0 {
                    crate::filters::ddp::ddp(image, level, coeff, sigma)
                        .map_err(|error| logged(error, &mut log))?;
                }
            }
            ("linear_match", [reference, low, high, ..]) => {
                self.geometry_image()
                    .map_err(|error| logged(error, &mut log))?;
                let reference_path = input_fits(self.directory.join(reference));
                let mut reference_image = FitsImage::open(&reference_path)
                    .map_err(|error| logged(error, &mut log))?;
                log(Message::Log(&format!(
                    "Reading FITS: file {}, {} layer(s), {}x{} pixels",
                    reference_path.file_name().unwrap().to_string_lossy(),
                    reference_image.channels(), reference_image.width(), reference_image.height(),
                )));
                if self.image.as_ref().unwrap().bitpix() < 0 && reference_image.bitpix() > 0 {
                    reference_image.scalar_mul(1.0)?;
                }
                let image = self.image.as_mut().unwrap();
                match crate::filters::linear_match::linear_match(
                    image, &reference_image, parse_double(low), parse_double(high),
                ) {
                    Ok(coefficients) => {
                        log(Message::Log("Linear fit functions:"));
                        for fit in coefficients {
                            log(Message::Log(&format!(
                                "y_0 = {} + {}*x_0 ({})",
                                fmt_e6(fit.intercept), fmt_e6(fit.slope), fit.count,
                            )));
                        }
                    }
                    Err(error) if error.kind() == io::ErrorKind::InvalidInput => {
                        log(Message::Log(&error.to_string()));
                    }
                    Err(error) => return Err(logged(error, &mut log)),
                }
            }
            ("satu", [coeff, ..]) => {
                let coeff = parse_double(coeff);
                let img = self.geometry_image()?;
                crate::filters::saturation::enhance_saturation(img, coeff, 0.0, 360.0, 1.0)?;
            }
            ("gauss", [sigma, ..]) => {
                let sigma = parse_double(sigma);
                self.geometry_image()?;
                if sigma > 0.0 {
                    log(Message::Log("Unsharp: processing..."));
                    let started = std::time::Instant::now();
                    let image = self.geometry_image()?;
                    crate::filters::gaussian::unsharp(image, sigma, 0.0)?;
                    show_time_msg(&mut log, "Execution time", started.elapsed());
                }
            }
            ("unsharp", [sigma, amount, ..]) => {
                let sigma = parse_double(sigma);
                let amount = parse_double(amount);
                self.geometry_image()?;
                if sigma > 0.0 {
                    log(Message::Log("Unsharp: processing..."));
                    let started = std::time::Instant::now();
                    let image = self.geometry_image()?;
                    crate::filters::gaussian::unsharp(image, sigma, amount)?;
                    show_time_msg(&mut log, "Execution time", started.elapsed());
                }
            }
            ("wavelet", [plans, wave_type, ..]) => {
                let plans = parse_unsigned(plans) as usize;
                let wave_type = parse_unsigned(wave_type) as i32;
                let image = self
                    .image
                    .as_ref()
                    .ok_or_else(|| invalid(NOT_FOR_SEQUENCE))?;
                let (width, height) = (image.width(), image.height());
                let max_plan = crate::wavelets::max_plans(width, height);
                if plans as u64 > max_plan as u64 {
                    log(Message::Log(&format!(
                        "Wavelet: maximum number of plans for this image size is {max_plan}"
                    )));
                    return Err(invalid(format!(
                        "Wavelet: maximum number of plans for this image size is {max_plan}"
                    )));
                }
                if wave_type != crate::wavelets::TO_PAVE_LINEAR
                    && wave_type != crate::wavelets::TO_PAVE_BSPLINE
                {
                    let message = format!(
                        "Wavelet: type must be {} or {}",
                        crate::wavelets::TO_PAVE_LINEAR,
                        crate::wavelets::TO_PAVE_BSPLINE
                    );
                    log(Message::Log(&message));
                    return Err(invalid(message));
                }
                let directory = crate::wavelets::temp_directory();
                for (channel, name) in crate::wavelets::transform_names(image.channels())
                    .into_iter()
                    .enumerate()
                {
                    let path = directory.join(name);
                    let source = image
                        .plane(channel)
                        .and_then(|plane| {
                            // Float images transform their own samples; WORD images
                            // go through `prepare_rawdata()` first.
                            if image.bitpix() < 0 {
                                Some(plane.iter().map(|&value| value as f32).collect())
                            } else {
                                Some(crate::wavelets::prepare_rawdata(plane))
                            }
                        })
                        .ok_or_else(|| invalid("channel is missing"))?;
                    let pave = crate::wavelets::transform(
                        &source,
                        height as usize,
                        width as usize,
                        plans,
                        wave_type,
                    );
                    let pave = match pave {
                        Ok(pave) => pave,
                        Err(message) => {
                            if message.starts_with("wavelet_transform_data: bad") {
                                log(Message::Log(message));
                            } else {
                                log(Message::Raw(message));
                            }
                            return Err(invalid(message));
                        }
                    };
                    let descriptor = crate::wavelets::WaveDescriptor::new(
                        path.to_string_lossy(),
                        height,
                        width,
                        plans,
                        wave_type,
                        pave,
                    );
                    if let Err(error) = descriptor.write(&path) {
                        log(Message::Raw("wave_io_write: error opening file"));
                        return Err(error);
                    }
                }
            }
            ("wrecons", coefs @ [_, ..]) => {
                let image = self
                    .image
                    .as_ref()
                    .ok_or_else(|| invalid(NOT_FOR_SEQUENCE))?;
                // `float coef[7]` upstream, filled from every argument.
                let coefs: Vec<f32> = coefs
                    .iter()
                    .take(7)
                    .map(|word| word.parse::<f64>().unwrap_or(0.0) as f32)
                    .collect();
                let directory = crate::wavelets::temp_directory();
                let channels = image.channels();
                let mut planes = Vec::with_capacity(channels);
                for (channel, name) in crate::wavelets::transform_names(channels)
                    .into_iter()
                    .enumerate()
                {
                    let path = directory.join(name);
                    let descriptor = match crate::wavelets::WaveDescriptor::read(&path) {
                        Ok(descriptor) => descriptor,
                        Err(error) => {
                            // Upstream prints the failure and keeps the channel as is.
                            let message = match error.kind() {
                                io::ErrorKind::NotFound | io::ErrorKind::PermissionDenied => {
                                    format!(
                                        "wave_io_read: error opening file: {}\n",
                                        path.display()
                                    )
                                }
                                io::ErrorKind::InvalidData => {
                                    "wave_io_read: wrong transform type\n".to_owned()
                                }
                                _ => "wave_io_read: error reading data\n".to_owned(),
                            };
                            log(Message::Raw(message.trim_end_matches('\n')));
                            planes.push(image.plane(channel).map(<[f64]>::to_vec));
                            continue;
                        }
                    };
                    let lines = descriptor.lines as usize;
                    let columns = descriptor.columns as usize;
                    let rebuilt = crate::wavelets::build(
                        &descriptor.data,
                        lines,
                        columns,
                        descriptor.plans,
                        &coefs,
                    );
                    planes.push(Some(if image.bitpix() < 0 {
                        rebuilt.iter().map(|&value| f64::from(value)).collect()
                    } else {
                        crate::wavelets::reget_rawdata(&rebuilt)
                    }));
                }
                let image = self.image.as_mut().unwrap();
                for (channel, plane) in planes.into_iter().enumerate() {
                    if let Some(values) = plane {
                        if let Some(target) = image.plane_mut(channel) {
                            target.copy_from_slice(&values);
                        }
                    }
                }
                image.refresh_range();
            }
            ("extract", [plans, ..]) => {
                let plans = parse_unsigned(plans) as usize;
                let image = self
                    .image
                    .as_ref()
                    .ok_or_else(|| invalid(NOT_FOR_SEQUENCE))?;
                let (width, height) = (image.width(), image.height());
                let max_plan = crate::wavelets::max_plans(width, height);
                if plans as u64 > max_plan as u64 {
                    log(Message::Log(&format!(
                        "Wavelet: maximum number of plans for this image size is {max_plan}"
                    )));
                    return Err(invalid(format!(
                        "Wavelet: maximum number of plans for this image size is {max_plan}"
                    )));
                }
                log(Message::Raw("progress: , 0.00%"));
                let directory = self.directory.clone();
                let ext = self.fits_ext.clone();
                for plan in 0..plans {
                    let name = format!("layer{plan:02}");
                    log(Message::Raw(&format!(
                        "progress: Extracting {name}..., {:.2}%",
                        plan as f64 / plans as f64 * 100.0
                    )));
                    let mut layers = Vec::with_capacity(image.channels());
                    for channel in 0..image.channels() {
                        let plane = image.plane(channel).unwrap();
                        let source = if image.bitpix() < 0 {
                            plane.iter().map(|&value| value as f32).collect()
                        } else {
                            crate::wavelets::prepare_rawdata(plane)
                        };
                        let pave = crate::wavelets::transform(
                            &source,
                            height as usize,
                            width as usize,
                            plans,
                            crate::wavelets::TO_PAVE_BSPLINE,
                        );
                        let pave = match pave {
                            Ok(pave) => pave,
                            Err(message) => {
                                if message.starts_with("wavelet_transform_data: bad") {
                                    log(Message::Log(message));
                                } else {
                                    log(Message::Raw(message));
                                }
                                return Err(invalid(message));
                            }
                        };
                        let extracted = crate::wavelets::extract_plan(
                            &pave,
                            height as usize,
                            width as usize,
                            plan,
                        );
                        layers.push(if image.bitpix() < 0 {
                            extracted.iter().map(|&value| f64::from(value)).collect()
                        } else {
                            crate::wavelets::reget_rawdata(&extracted)
                        });
                    }
                    let mut layer = image.clone();
                    for (channel, values) in layers.into_iter().enumerate() {
                        if let Some(target) = layer.plane_mut(channel) {
                            target.copy_from_slice(&values);
                        }
                    }
                    layer.refresh_range();
                    let target = output_fits_with_ext(directory.join(&name), &ext)?;
                    Self::save_fits(&layer, &format!("{name}{ext}"), &target, &mut log)?;
                }
            }
            ("threshlo", [lo]) => {
                let lo = lo
                    .parse::<i64>()
                    .map_err(|_| invalid("invalid threshold value"))?;
                self.geometry_image()?.thresh_lo(lo)?;
            }
            ("threshhi", [hi]) => {
                let hi = hi
                    .parse::<i64>()
                    .map_err(|_| invalid("invalid threshold value"))?;
                self.geometry_image()?.thresh_hi(hi)?;
            }
            ("thresh", [lo, hi]) => {
                let lo = lo
                    .parse::<i64>()
                    .map_err(|_| invalid("invalid threshold value"))?;
                let hi = hi
                    .parse::<i64>()
                    .map_err(|_| invalid("invalid threshold value"))?;
                self.geometry_image()?.thresh(lo, hi)?;
            }
            ("fmul", [coeff]) => {
                let coeff = coeff.parse::<f32>().unwrap_or(0.0);
                self.geometry_image()?.scalar_mul(coeff)?;
            }
            ("fdiv", [path, norm]) => {
                let norm = norm.parse::<f32>().unwrap_or(0.0);
                let other = FitsImage::open(input_fits(self.directory.join(path)))?;
                let allow_32 = !self.force_16bit;
                self.geometry_image()?
                    .image_op(&other, ImageOp::Div, norm, allow_32)?;
            }
            ("iadd" | "isub" | "imul" | "idiv", [path]) => {
                let other = FitsImage::open(input_fits(self.directory.join(path)))?;
                let op = match command {
                    "iadd" => ImageOp::Add,
                    "isub" => ImageOp::Sub,
                    "imul" => ImageOp::Mul,
                    _ => ImageOp::Div,
                };
                let allow_32 = !self.force_16bit;
                self.geometry_image()?.image_op(&other, op, 1.0, allow_32)?;
            }
            ("addmax", [path]) => {
                let other = FitsImage::open(input_fits(self.directory.join(path)))?;
                self.geometry_image()?.add_max(&other)?;
            }
            ("fill2", [level, region @ ..]) => {
                let level = level
                    .parse::<i32>()
                    .map_err(|_| invalid("Wrong parameters."))?;
                let selection = self.selection;
                let area = match region {
                    [] => selection.ok_or_else(|| {
                        invalid("Fill2: select a region or provide x, y, width, height")
                    })?,
                    [x, y, w, h] => {
                        let parse =
                            |s: &str| s.parse::<u32>().map_err(|_| invalid("Wrong parameters."));
                        [parse(x)?, parse(y)?, parse(w)?, parse(h)?]
                    }
                    _ => {
                        return Err(invalid(
                            "Fill2: select a region or provide x, y, width, height",
                        ));
                    }
                };
                self.geometry_image()?
                    .fill_symmetric(i64::from(level), area)?;
            }
            ("split", [r, g, b]) => {
                let [ir, ig, ib] = self.geometry_image()?.split_rgb()?;
                for (name, img) in [(r, ir), (g, ig), (b, ib)] {
                    img.save_processed_image(
                        output_fits_with_ext(self.directory.join(name), &self.fits_ext)?,
                        true,
                    )?;
                }
            }
            ("new", [w, h, channels]) => {
                let w = w
                    .parse::<f64>()
                    .map_err(|_| invalid("invalid width"))? as u32;
                let h = h
                    .parse::<f64>()
                    .map_err(|_| invalid("invalid height"))? as u32;
                let channels = channels
                    .parse::<usize>()
                    .map_err(|_| invalid("invalid number of layers"))?;
                self.image = Some(FitsImage::new_float(w, h, channels)?);
                self.selection = None;
                self.active_sequence = None;
                self.stars.clear();
            }
            ("fmedian", [kernel, amount, ..]) => {
                let image = self.geometry_image().map_err(|e| logged(e, &mut log))?;
                image
                    .median_filter(kernel.parse().unwrap_or(0), amount.parse().unwrap_or(0.0))
                    .map_err(|e| logged(e, &mut log))?;
            }
            ("fixbanding", [amount, sigma, ..]) => {
                let force_16bit = self.force_16bit;
                let image = self.geometry_image()?;
                if image.unscaled_float() && force_16bit {
                    return Err(invalid(
                        "Image operations can only be kept 16 bits if first input images are 16 bits. Aborting.",
                    ));
                }
                image.reduce_banding(
                    amount.parse().map_err(|_| invalid("invalid amount"))?,
                    sigma.parse().map_err(|_| invalid("invalid sigma"))?,
                )?;
            }
            ("rmgreen", [mode, ..]) => {
                self.geometry_image()
                    .map_err(|e| logged(e, &mut log))?
                    .remove_green(mode.parse().unwrap_or(0), 0., true)
                    .map_err(|e| logged(e, &mut log))?;
            }
            ("offset", [level]) => {
                let value = level
                    .parse::<f64>()
                    .ok()
                    .filter(|v| v.is_finite())
                    .ok_or_else(|| invalid("invalid offset level"))?;
                self.geometry_image()?.offset_pixels(value as i32)?;
            }
            ("nozero", [level]) => {
                let level = level
                    .parse::<i64>()
                    .map_err(|_| invalid("invalid replacement value"))?;
                self.geometry_image()?.replace_zero_pixels(level)?;
            }
            ("fill", [level, region @ ..]) => {
                let level = level
                    .parse::<i32>()
                    .map_err(|_| invalid("Wrong parameters."))?;
                let selection = self.selection;
                let area = match region {
                    [] => selection,
                    [x, y, w, h] => {
                        let parse =
                            |s: &str| s.parse::<u32>().map_err(|_| invalid("Wrong parameters."));
                        Some([parse(x)?, parse(y)?, parse(w)?, parse(h)?])
                    }
                    _ => return Err(invalid("Wrong parameters.")),
                };
                self.geometry_image()?.fill_pixels(i64::from(level), area)?;
            }
            ("exit", []) => {}

            ("stack", [sequence, tail @ ..]) => self.stack(sequence, tail, &mut log)?,
            ("preprocess", [sequence, tail @ ..]) => self.preprocess(sequence, tail, &mut log)?,
            ("stackall", args) => self.stack_all(args, &mut log)?,
            ("select" | "unselect", [from, to]) => {
                self.select_frames(from, to, command == "select", &mut log)?;
            }
            ("merge", names @ [_, _, _, ..]) => {
                let (output, inputs) = names.split_last().unwrap();
                let count = crate::conversion::merge(&self.directory, inputs, output, &self.fits_ext)?;
                log(Message::Log(&format!("Merged {count} images.")));
            }
            ("link", [base, args @ ..]) => {
                let (start, output) = self.conversion_destination(args)?;
                let count = crate::conversion::link(&self.directory, base, start, &output)?;
                log(Message::Log(&format!("Conversion succeeded, {count} file(s) created")));
            }
            ("convertraw", [base, args @ ..]) => {
                let (start, output) = self.conversion_destination(args)?;
                let mut format = crate::conversion::OutputFormat::Regular;
                let mut debayer = false;
                for arg in args {
                    match arg.as_str() {
                        "-debayer" => debayer = true,
                        "-fitseq" => format = crate::conversion::OutputFormat::FitSeq,
                        "-ser" => format = crate::conversion::OutputFormat::Ser,
                        arg if arg.starts_with("-start=") || arg.starts_with("-out=") => {}
                        _ => return Err(invalid(format!("unknown convertraw option '{arg}'"))),
                    }
                }
                let count = crate::conversion::convertraw(
                    &self.directory, base, start, &output, debayer, self.debayer_config(), format,
                )?;
                log(Message::Log(&format!("Conversion succeeded, {count} file(s) created")));
            }
            ("convert", [base, args @ ..]) => {
                let mut out = self.directory.clone();
                let mut start = 1;
                let mut debayer = false;
                let mut format = crate::conversion::OutputFormat::Regular;
                for arg in args {
                    if let Some(path) = arg.strip_prefix("-out=").filter(|path| !path.is_empty()) {
                        out = self.directory.join(path);
                    } else if let Some(value) = arg.strip_prefix("-start=") {
                        start = value
                            .parse::<u32>()
                            .ok()
                            .filter(|n| (1..65535).contains(n))
                            .unwrap_or(1);
                    } else if arg == "-debayer" {
                        debayer = true;
                    } else if arg == "-fitseq" {
                        format = crate::conversion::OutputFormat::FitSeq;
                    } else if arg == "-ser" {
                        format = crate::conversion::OutputFormat::Ser;
                    } else {
                        return Err(unsupported(format!(
                            "convert option '{arg}' is not yet ported"
                        )));
                    }
                }
                let count = crate::conversion::convert(
                    &self.directory,
                    base,
                    start,
                    &out,
                    debayer,
                    self.debayer_config(),
                    format,
                )?;
                log(Message::Log(&format!("Conversion succeeded, {count} file(s) created")));
            }
            (
                "seqextract_ha" | "seqextract_haoiii" | "seqextract_green" | "seqsplit_cfa",
                [name, args @ ..],
            ) => {
                let (mode, mut prefix) = match command {
                    "seqextract_green" => (crate::cfa::ExtractMode::Green, "Green_"),
                    "seqsplit_cfa" => (crate::cfa::ExtractMode::SplitCfa, "CFA_"),
                    "seqextract_haoiii" => (crate::cfa::ExtractMode::HaOiii, "Ha_"),
                    _ => (crate::cfa::ExtractMode::Ha, "Ha_"),
                };
                // `process_seq_extractHaOIII()` parses no option at all.
                if command != "seqextract_haoiii" {
                    for arg in args {
                        if let Some(value) = arg.strip_prefix("-prefix=") {
                            if value.is_empty() {
                                log(Message::Log(&format!(
                                    "Missing argument to {arg}, aborting."
                                )));
                                return Err(invalid(format!(
                                    "Missing argument to {arg}, aborting."
                                )));
                            }
                            prefix = value;
                        }
                    }
                }
                let path = input_sequence(self.directory.join(name), &self.fits_ext, &mut log);
                let sequence = Sequence::open(&path)?;
                if sequence.layers().unwrap_or(1) > 1 {
                    let message =
                        "Siril cannot split CFA channel. Make sure your image is in CFA mode.";
                    log(Message::Log(message));
                    return Err(invalid(message));
                }
                crate::cfa::extract_sequence(
                    &path,
                    &sequence,
                    &self.phase_options(),
                    mode,
                    prefix,
                    &mut log,
                )?;
            }
            ("stat", []) => {
                let image = self.image.as_ref().ok_or_else(|| {
                    invalid("This command cannot be applied on a sequence.")
                })?;
                let nplane = image.channels();
                let mut lines = Vec::with_capacity(nplane);
                for layer in 0..nplane {
                    let Ok(stat) = crate::stats::statistics(image, layer, self.selection) else {
                        log(Message::Log("Error: statistics computation failed."));
                        return Err(invalid("'stat'."));
                    };
                    let name = match (layer, nplane) {
                        (0, 1) => "B&W",
                        (0, _) => "Red",
                        (1, _) => "Green",
                        _ => "Blue",
                    };
                    lines.push(format!(
                        "{name} layer: Mean: {:.1}, Median: {:.1}, Sigma: {:.1}, AvgDev: {:.1}, Min: {:.1}, Max: {:.1}",
                        stat.display(stat.mean),
                        stat.display(stat.median),
                        stat.display(stat.sigma),
                        stat.display(stat.avg_dev),
                        stat.display(stat.min),
                        stat.display(stat.max)
                    ));
                }
                for line in lines {
                    log(Message::Log(&line));
                }
            }
            ("seqstat", [sequencename, output_path, ..]) => {
                let sequence_path = input_sequence(self.directory.join(sequencename), &self.fits_ext, &mut log);
                let sequence = crate::sequence::Sequence::open(&sequence_path)?;
                let mut file = std::fs::File::create(self.directory.join(output_path))?;
                use std::io::Write;
                writeln!(file, "Frame,Mean,Median,Sigma,AvgDev,Min,Max")?;
                
                for i in 0..sequence.frames().len() {
                    let frame_path = sequence.frame_path(&sequence_path, i, "fit")?;
                    let frame = crate::image_io::open(frame_path)?;
                    let stat = crate::stats::statistics(&frame, 0, None)?;
                    writeln!(file, "{},{},{},{},{},{},{}", i, stat.mean, stat.median, stat.sigma, stat.avg_dev, stat.min, stat.max)?;
                }
                log(Message::Log(&format!("Sequence statistics written to {}", output_path)));
            }
            ("findstar", []) => {
                let image = self.image.as_ref().ok_or_else(|| invalid("'findstar'."))?;
                self.stars = crate::stars::detect(image, 0, self.finder_sigma, self.finder_roundness)?;
                log(Message::Log(&format!("Found {} stars in image", self.stars.len())));
            }
            ("clearstar", []) => {
                self.stars = Vec::new();
                log(Message::Log("Star list cleared"));
            }
            ("psf", []) => {
                let image = self.image.as_ref().ok_or_else(|| invalid("'psf'."))?;
                if self.stars.is_empty() {
                    self.stars = crate::stars::detect(image, 0, self.finder_sigma, self.finder_roundness)?;
                }
                for star in &self.stars {
                    let roundness = star.fwhm_y / star.fwhm_x;
                    log(Message::Log(&format!(
                        "Star at ({:.1}, {:.1}): FWHM_X={:.2}, FWHM_Y={:.2}, Roundness={:.2}",
                        star.x, star.y, star.fwhm_x, star.fwhm_y, roundness
                    )));
                }
            }
            ("register", [sequencename, tail @ ..]) => self.register(sequencename, tail, &mut log)?,
            ("bg", []) => {
                let image = self
                    .image
                    .as_ref()
                    .ok_or_else(|| invalid("'bg'."))?;
                let mut lines = Vec::new();
                for layer in 0..image.channels() {
                    let Ok(stat) = crate::stats::statistics(image, layer, self.selection) else {
                        log(Message::Log("Error: statistics computation failed."));
                        return Err(invalid("'bg'."));
                    };
                    let (us_bg, bg) = if image.bitpix() > 0 {
                        (
                            crate::stats::round_to_word(stat.median),
                            stat.median / stat.norm_value,
                        )
                    } else {
                        (
                            crate::stats::float_to_ushort_range(stat.median as f32),
                            stat.median,
                        )
                    };
                    lines.push(format!(
                        "Background value (channel: #{layer}): {us_bg} ({})",
                        fmt_e3(bg)
                    ));
                }
                for line in lines {
                    log(Message::Log(&line));
                }
            }
            ("find_hot", [filename, cold, hot, ..]) => {
                let cold = crate::script::parse_double(cold);
                let hot = crate::script::parse_double(hot);
                let image = self.image.as_ref().ok_or_else(|| invalid(NOT_FOR_SEQUENCE))?;
                let list = crate::cosmetic::find_hot(image, cold, hot)?;
                let target = self.directory.join(format!("{filename}.lst"));
                crate::output::write_atomic(&target, true, |file| list.write(file))?;
            }
            ("cosme" | "cosme_cfa", [filename, ..]) => {
                let cfa = command == "cosme_cfa";
                let content = std::fs::read_to_string(self.cosmetic_list_path(filename))?;
                let list = crate::cosmetic::parse_list(&content)?;
                let image = self.image.as_mut().ok_or_else(|| invalid(format!("'{command}'.")))?;
                if cfa {
                    crate::cosmetic::repair_cfa(image, &list)?;
                } else {
                    crate::cosmetic::repair(image, &list)?;
                }
                log(Message::Log("Cosmetic correction applied."));
            }
            ("find_cosme" | "find_cosme_cfa", [cold, hot, ..]) => {
                let cfa = command == "find_cosme_cfa";
                let cold = crate::script::parse_double(cold);
                let hot = crate::script::parse_double(hot);
                let image = self.image.as_mut().ok_or_else(|| invalid(format!("'{command}'.")))?;
                let count = crate::cosmetic::find_and_repair(image, cold, hot, cfa)?;
                log(Message::Log(&format!(
                    "Cosmetic correction applied ({count} pixels repaired)."
                )));
            }
            ("seqcosme" | "seqcosme_cfa", [name, filename, args @ ..]) => {
                let content = std::fs::read_to_string(self.cosmetic_list_path(filename))?;
                let list = crate::cosmetic::parse_list(&content)?;
                let cfa = command == "seqcosme_cfa";
                self.transform_sequence(name, args, "cosme_", SequenceTransform::Cosmetic, |frame| {
                    if cfa {
                        crate::cosmetic::repair_cfa(frame, &list)
                    } else {
                        crate::cosmetic::repair(frame, &list)
                    }
                }, &mut log)?;
            }
            ("seqfind_cosme" | "seqfind_cosme_cfa", [name, cold, hot, args @ ..]) => {
                let cold = parse_double(cold);
                let hot = parse_double(hot);
                let cfa = command == "seqfind_cosme_cfa";
                self.transform_sequence(name, args, "cc_", SequenceTransform::Cosmetic, |frame| {
                    crate::cosmetic::find_and_repair(frame, cold, hot, cfa).map(|_| ())
                }, &mut log)?;
            }
            ("setfindstar", [sigma, roundness, ..]) => {
                let sigma = crate::script::parse_double(sigma);
                let roundness = crate::script::parse_double(roundness);
                if !sigma.is_finite() || sigma < 0.05
                    || !roundness.is_finite() || !(0.0..=0.9).contains(&roundness) {
                    let message = "Wrong parameter values. Sigma must be >= 0.05 and roundness between 0 and 0.9.";
                    log(Message::Log(message));
                    return Err(invalid(message));
                }
                self.finder_sigma = sigma;
                self.finder_roundness = roundness;
            }
            ("rotate", [angle, ..]) => {
                let angle = crate::script::parse_double(angle);
                let image = self.image.as_mut().ok_or_else(|| invalid("'rotate'."))?;
                crate::filters::geometry::rotate(image, angle)?;
            }
            ("resample", [factor, ..]) => {
                let factor = crate::script::parse_double(factor);
                let image = self.image.as_mut().ok_or_else(|| invalid("'resample'."))?;
                crate::filters::geometry::resample(image, factor)?;
            }
            ("seqcrop", [sequencename, x, y, w, h, tail @ ..]) => {
                let mut prefix = "cropped_";
                for arg in tail {
                    if let Some(value) = arg.strip_prefix("-prefix=") {
                        if value.is_empty() {
                            return Err(invalid(format!("Missing argument to {arg}, aborting.")));
                        }
                        prefix = value;
                    }
                }
                let x = crate::script::parse_unsigned(x) as u32;
                let y = crate::script::parse_unsigned(y) as u32;
                let w = crate::script::parse_unsigned(w) as u32;
                let h = crate::script::parse_unsigned(h) as u32;
                let seq_path = input_sequence(self.directory.join(sequencename), &self.fits_ext, &mut log);
                let sequence = Sequence::open(&seq_path)?;
                let ext = self.fits_ext.trim_start_matches('.');
                let dir = seq_path.parent().unwrap_or_else(|| Path::new("."));
                let mut cropped_count = 0usize;
                for (idx, frame_meta) in sequence.frames().iter().enumerate() {
                    if !frame_meta.included() {
                        continue;
                    }
                    let frame_path = sequence.frame_path(&seq_path, idx, ext)?;
                    let mut frame = FitsImage::open(&frame_path)?;
                    frame.crop_top_left(x, y, w, h)?;
                    let stem = sequence.regular_stem(idx)?;
                    let out_name = format!("{prefix}{stem}.{ext}");
                    frame.save_processed_image(&dir.join(&out_name), true)?;
                    cropped_count += 1;
                }
                log(Message::Log(&format!(
                    "Cropped {} frame(s) of sequence {} at {},{} size {}x{}",
                    cropped_count, sequencename, x, y, w, h
                )));
            }
            ("clahe", [limit, size, ..]) => {
                let limit = crate::script::parse_double(limit);
                let size = crate::script::parse_unsigned(size) as usize;
                let image = self.image.as_mut().ok_or_else(|| invalid(NOT_FOR_SEQUENCE))
                    .map_err(|error| logged(error, &mut log))?;
                crate::filters::clahe::clahe(image, limit, size)
                    .map_err(|error| logged(error, &mut log))?;
            }
            ("rl", [sigma, boost, iterations, ..]) => {
                let sigma = crate::script::parse_double(sigma);
                let boost = crate::script::parse_double(boost);
                let iterations = crate::script::parse_unsigned(iterations) as usize;
                let image = self.image.as_mut().ok_or_else(|| invalid(NOT_FOR_SEQUENCE))
                    .map_err(|error| logged(error, &mut log))?;
                crate::filters::rl::rl(image, sigma, boost, iterations)
                    .map_err(|error| logged(error, &mut log))?;
            }
            ("rgradient", [xc, yc, dr, angle, ..]) => {
                let image = self.image.as_mut().ok_or_else(|| invalid(NOT_FOR_SEQUENCE))
                    .map_err(|error| logged(error, &mut log))?;
                let applied = crate::filters::rgradient::rgradient(
                    image, parse_double(xc), parse_double(yc), parse_double(dr), parse_double(angle),
                ).map_err(|error| logged(error, &mut log))?;
                if !applied {
                    log(Message::Log("The coordinates cannot be greater than the size of the image. Please change their values and retry."));
                } else {
                    log(Message::Log("Rotational gradient: processing..."));
                }
            }
            ("fftd", [modulus, phase, ..]) => {
                let image = self.image.as_ref().ok_or_else(|| invalid(NOT_FOR_SEQUENCE))
                    .map_err(|error| logged(error, &mut log))?;
                log(Message::Log("Fourier Transform: processing..."));
                let (amplitude, angles) = crate::filters::fft::forward(image)
                    .map_err(|error| logged(error, &mut log))?;
                for (name, spectrum) in [(modulus, &amplitude), (phase, &angles)] {
                    let path = output_fits_with_ext(self.directory.join(name), &self.fits_ext)?;
                    Self::save_fits(spectrum, name, &path, &mut log)?;
                }
                self.image = Some(amplitude);
            }
            ("ffti", [modulus, phase, ..]) => {
                let image = self.image.as_ref().ok_or_else(|| invalid(NOT_FOR_SEQUENCE))
                    .map_err(|error| logged(error, &mut log))?;
                log(Message::Log("Fourier Transform: processing..."));
                let amplitude = FitsImage::open(input_fits(self.directory.join(modulus)))?;
                let angles = FitsImage::open(input_fits(self.directory.join(phase)))?;
                let result = crate::filters::fft::inverse_for(image, &amplitude, &angles)
                    .map_err(|error| logged(error, &mut log))?;
                self.image = Some(result);
            }
            ("bgnoise", []) => {
                let image = self
                    .image
                    .as_ref()
                    .ok_or_else(|| invalid("'bgnoise'."))?;
                log(Message::Log("Noise standard deviation: calculating..."));
                let mut lines = Vec::new();
                for layer in 0..image.channels() {
                    let Ok(stat) = crate::stats::statistics(image, layer, None) else {
                        log(Message::Log("Error: statistics computation failed."));
                        return Err(invalid("'bgnoise'."));
                    };
                    let line = if image.bitpix() > 0 {
                        format!(
                            "Background noise value (channel: #{layer}): {:.3} ({})",
                            stat.bgnoise,
                            fmt_e3(stat.bgnoise / stat.norm_value)
                        )
                    } else {
                        format!(
                            "Background noise value (channel: #{layer}): {:.3} ({})",
                            stat.bgnoise * crate::stats::USHRT_MAX_DOUBLE,
                            fmt_e3(stat.bgnoise)
                        )
                    };
                    lines.push(line);
                }
                for line in lines {
                    log(Message::Log(&line));
                }
                // `noise()` schedules `end_noise` (and therefore its
                // "Execution time" line) through `siril_add_idle`, which the
                // headless CLI never dispatches, so nothing else is printed.
            }
            ("entropy", []) => {
                let image = self.image.as_ref().ok_or_else(|| {
                    invalid("This command cannot be applied on a sequence.")
                })?;
                let mut e = 0.0f32;
                for layer in 0..image.channels() {
                    e += crate::stats::entropy(image, layer, self.selection)? as f32;
                }
                log(Message::Log(&format!("Entropy: {e:.3}")));
            }
            ("histo", [channel]) => {
                let image = self.image.as_ref().ok_or_else(|| {
                    invalid("This command cannot be applied on a sequence.")
                })?;
                let layer = channel.parse::<usize>().unwrap_or(usize::MAX);
                if layer > 3 {
                    return Err(invalid("'histo'."));
                }
                let (_, bins) = crate::stats::histogram(image, layer)
                    .map_err(|_| invalid("'histo'."))?;
                let clayer = if image.channels() == 1 {
                    "bw"
                } else {
                    match layer {
                        0 => "red",
                        1 => "green",
                        _ => "blue",
                    }
                };
                let filename = format!("histo_{clayer}.dat");
                let path = self.directory.join(&filename);
                let mut contents = String::new();
                for i in 0..=usize::from(u16::MAX) {
                    let count = bins.get(i).copied().unwrap_or(0);
                    contents.push_str(&format!("{i} {count}\n"));
                }
                std::fs::write(&path, contents)?;
                log(Message::Log(&format!(
                    "The file {} has been created for the {clayer} layer.",
                    path.display()
                )));
            }
            ("cdg", []) => {
                let image = self.image.as_ref().ok_or_else(|| {
                    invalid("This command cannot be applied on a sequence.")
                })?;
                match crate::stats::find_centre(image) {
                    Ok((x, y)) => log(Message::Log(&format!(
                        "Center of gravity coordinates are ({x:.3}, {y:.3})"
                    ))),
                    Err(crate::stats::CentreError::NoImage) => {
                        log(Message::Log("[no image] "));
                        return Err(invalid("'cdg'."));
                    }
                    Err(crate::stats::CentreError::NotEnoughPixels(count)) => {
                        log(Message::Log(&format!("[Not enough pixels. Found {count}, require 50] ")));
                        return Err(invalid("'cdg'."));
                    }
                }
            }
            ("visu", [low, high]) => {
                if self.image.is_none() {
                    return Err(invalid("This command cannot be applied on a sequence."));
                }
                let low = low.parse::<i64>().unwrap_or(0);
                let high = high.parse::<i64>().unwrap_or(0);
                if high > i64::from(u16::MAX) || low < 0 {
                    log(Message::Log(&format!(
                        "Values must be positive and less than {}.",
                        u16::MAX
                    )));
                    return Err(invalid("'visu'."));
                }
            }
            ("clear", []) => {}
            ("ls", args) => {
                let path = match args.first() {
                    Some(arg) if arg.is_empty() => {
                        log(Message::Log(&format!("Cannot list files in {arg}")));
                        return Err(invalid("'ls'."));
                    }
                    Some(arg) if arg.starts_with('/') || arg.starts_with('~') => {
                        PathBuf::from(arg.trim_start_matches('~'))
                    }
                    Some(arg) => self.directory.join(arg),
                    None => self.directory.clone(),
                };
                let Ok(entries) = std::fs::read_dir(&path) else {
                    log(Message::Log("Siril cannot open the directory."));
                    return Err(invalid("'ls'."));
                };
                let mut names = entries
                    .filter_map(|entry| entry.ok())
                    .map(|entry| entry.file_name().to_string_lossy().into_owned())
                    .collect::<Vec<_>>();
                names.sort_by(|a, b| a.as_bytes().cmp(b.as_bytes()));
                let mut lines = Vec::new();
                for name in names {
                    if name.starts_with('.') {
                        continue;
                    }
                    let metadata = std::fs::symlink_metadata(path.join(&name));
                    let Ok(metadata) = metadata else {
                        break;
                    };
                    let file_type = metadata.file_type();
                    if file_type.is_symlink() {
                        lines.push(format!("Link: {name}"));
                        continue;
                    }
                    if file_type.is_dir() {
                        lines.push(format!("Directory: {name}"));
                        continue;
                    }
                    let Some(ext) = name.rsplit_once('.').map(|(_, ext)| ext) else {
                        continue;
                    };
                    match crate::commands::file_type_for_extension(ext) {
                        Some(crate::commands::FileType::Sequence) => {
                            lines.push(format!("Sequence: {name}"))
                        }
                        Some(crate::commands::FileType::Fits) => {
                            lines.push(format!("Image: {name}"))
                        }
                        Some(crate::commands::FileType::Other) => {
                            lines.push(format!("Image: {name}"))
                        }
                        None if ext.starts_with("seq") => {
                            lines.push(format!("Sequence: {name}"))
                        }
                        None => {}
                    }
                }
                for line in lines {
                    log(Message::Log(&line));
                }
                log(Message::Log("********* END OF THE LIST *********"));
            }
            ("help", []) => {
                log(Message::Log("********* LIST OF AVAILABLE COMMANDS *********"));
                for command in crate::commands::COMMANDS {
                    log(Message::Log(command.usage));
                }
                log(Message::Log("********* END OF THE LIST *********"));
            }
            (
                "cd" | "load" | "save" | "close" | "requires" | "stack" | "preprocess" | "register"
                | "exit" | "set16bits" | "set32bits" | "convert" | "rmgreen" | "fmedian"
                | "fixbanding" | "neg" | "log" | "asinh" | "mtf" | "seqmtf" | "ddp" | "linear_match" | "threshlo" | "threshhi"
                | "thresh" | "fmul" | "fdiv" | "iadd" | "isub" | "imul" | "idiv" | "addmax"
                | "fill2" | "split" | "new" | "setext" | "setcpu" | "setmem" | "setref" | "stat"
                | "bg" | "bgnoise" | "entropy" | "histo" | "cdg" | "visu" | "help"
                | "clear",
                _,
            ) => {
                return Err(invalid(format!("invalid arguments for {command}")));
            }
            _ => {
                return Err(unsupported(format!(
                    "unknown or not yet ported: '{command}'"
                )));
            }
        }
        Ok(())
    }

    /// `com.pref.debayer` as seen by the CFA commands.
    fn phase_options(&self) -> crate::cfa::PhaseOptions {
        crate::cfa::PhaseOptions {
            use_bayer_header: self.use_bayer_header,
            pattern: self.bayer_pattern as usize,
            roworder_top_down: self.roworder_top_down,
            x_offset: self.bayer_offset[0],
            y_offset: self.bayer_offset[1],
        }
    }

    /// `get_bayer_pattern()` logging: the pattern note then `Filter Pattern`.
    fn log_pattern(
        &self,
        image: &FitsImage,
        mut log: impl FnMut(Message),
    ) -> io::Result<[usize; 4]> {
        let options = self.phase_options();
        let (name, note) = crate::cfa::select_pattern(image, &options)?;
        match note {
            Some(crate::cfa::PatternNote::MissingInHeader) => {
                log(Message::Log("No Bayer pattern found in the header file."));
            }
            Some(crate::cfa::PatternNote::Overridden { header, settings }) => {
                log(Message::Log(&format!(
                    "Bayer pattern found in header ({header}) is different from Bayer pattern in settings ({settings}). Overriding settings."
                )));
            }
            None => {}
        }
        log(Message::Log(&format!("Filter Pattern: {name}")));
        crate::cfa::tile(image, &options)
    }

    /// `save1fits16()`/`save1fits32()`: write `image` and log the saved name.
    fn save_fits(image: &FitsImage, name: &str, path: &Path, mut log: impl FnMut(Message)) -> io::Result<()> {
        image.save_processed_image(path, true)?;
        log(Message::Log(&format!(
            "Saving FITS: file {name}, {} layer(s), {}x{} pixels",
            image.channels(),
            image.width(),
            image.height()
        )));
        Ok(())
    }

    /// Stem of the loaded image, i.e. `basename(remove_ext_from_filename())`.
    fn image_stem(&self) -> io::Result<String> {
        let name = self
            .image_name
            .as_deref()
            .ok_or_else(|| invalid("no image is loaded"))?;
        let stem = Path::new(name)
            .file_name()
            .map(|file| file.to_string_lossy().into_owned())
            .unwrap_or_else(|| name.to_string());
        Ok(Path::new(&stem)
            .file_stem()
            .map(|stem| stem.to_string_lossy().into_owned())
            .unwrap_or(stem))
    }

    fn geometry_image(&mut self) -> io::Result<&mut FitsImage> {
        self.image
            .as_mut()
            .ok_or_else(|| invalid("This command cannot be applied on a sequence."))
    }

    fn preprocess(
        &mut self,
        name: &str,
        args: &[String],
        mut log: impl FnMut(Message),
    ) -> io::Result<()> {
        let path = input_sequence(self.directory.join(name), &self.fits_ext, &mut log);
        let seq = Sequence::open(&path)?;
        let mut bias = None;
        let mut bias_expr: Option<String> = None;
        let mut dark = None;
        let mut flat = None;
        let mut dark_optim = false;
        let mut cfa = false;
        let mut equalize_cfa = false;
        let mut fix_xtrans = false;
        let mut debayer = false;
        let mut output_fitseq = false;
        let mut prefix = "pp_";
        for arg in args {
            if let Some(val) = arg.strip_prefix("-bias=").filter(|name| !name.is_empty()) {
                if let Some(expr) = val.strip_prefix('=') {
                    bias_expr = Some(expr.to_owned());
                    bias = None;
                } else {
                    bias = Some(FitsImage::open(input_fits(self.directory.join(val)))?);
                    bias_expr = None;
                }
            } else if let Some(name) = arg.strip_prefix("-dark=").filter(|name| !name.is_empty()) {
                dark = Some(FitsImage::open(input_fits(self.directory.join(name)))?);
            } else if arg == "-opt" {
                dark_optim = true;
            } else if arg == "-cfa" {
                cfa = true;
            } else if arg == "-equalize_cfa" {
                equalize_cfa = true;
            } else if arg == "-fix_xtrans" {
                fix_xtrans = true;
            } else if arg == "-debayer" {
                debayer = true;
            } else if arg == "-fitseq" {
                output_fitseq = true;
            } else if let Some(name) = arg.strip_prefix("-flat=").filter(|name| !name.is_empty()) {
                flat = Some(FitsImage::open(input_fits(self.directory.join(name)))?);
            } else if let Some(name) = arg.strip_prefix("-prefix=").filter(|name| !name.is_empty())
            {
                prefix = name;
            } else {
                return Err(unsupported(format!(
                    "preprocess option '{arg}' is not yet ported"
                )));
            }
        }
        let bias_level = if let Some(expr) = bias_expr.as_deref() {
            let first_frame = match seq.kind() {
                crate::sequence::Kind::Regular => FitsImage::open(seq.frame_path(&path, 0, "fit")?)?,
                crate::sequence::Kind::FitsSequence => {
                    let fs_path = crate::fitseq::fitseq_path(&path, seq.name())?;
                    crate::fitseq::FitSeq::open(&fs_path)?.read_frame(0)?
                }
                crate::sequence::Kind::Ser => {
                    crate::ser::Ser::open(path.with_extension("ser"))?.frame(0)?
                }
                _ => {
                    return Err(unsupported("this sequence uses a container that is not yet supported"));
                }
            };
            let key_offset = first_frame
                .keyword("OFFSET")
                .or_else(|| first_frame.keyword("BLKLEVEL"))
                .and_then(|v| v.parse::<f64>().ok());
            Some(crate::calibration::evaluate_synthetic_bias_level(
                expr,
                key_offset,
                first_frame.bitpix() == 8,
            )?)
        } else {
            None
        };
        let calibration = Calibration {
            masters: Masters {
                bias: bias.as_ref(),
                dark: dark.as_ref(),
                flat: flat.as_ref(),
            },
            normalization: FlatNormalization::Auto,
        };
        let opts = PreprocessOptions {
            dark_map: dark.is_some(),
            dark_optim,
            bias_level,
            cfa,
            equalize_cfa,
            fix_xtrans,
            xtrans_af: self.xtrans_af,
            xtrans_sample: self.xtrans_sample,
            debayer,
            debayer_config: self.debayer_config(),
            force_16bit: self.force_16bit,
            output_fitseq,
        };
        let (result, map) = preprocess_sequence(&path, &seq, calibration, prefix, opts)?;
        {
            let mut emit = |message: &str| log(Message::Log(message));
            map.log(&mut emit);
        }
        log(Message::Log(&format!(
            "Saved {}",
            result.file_name().unwrap_or_default().to_string_lossy()
        )));
        Ok(())
    }

    fn register(
        &mut self,
        name: &str,
        args: &[String],
        mut log: impl FnMut(Message),
    ) -> io::Result<()> {
        let mut shift_only = false;
        let mut drizzle = false;
        let mut model = Transform::Homography;
        let mut prefix = "r_";
        let mut layer = None;
        let mut minimum_pairs = 10;
        for flag in args {
            if flag == "-norot" {
                shift_only = true;
                model = Transform::Shift;
            } else if flag == "-drizzle" {
                drizzle = true;
            } else if let Some(value) = flag.strip_prefix("-transf=") {
                model = match value.to_ascii_lowercase().as_str() {
                    "shift" => Transform::Shift,
                    "affine" => Transform::Affine,
                    "homography" => Transform::Homography,
                    _ => return Err(invalid(format!("unknown transformation type '{value}'"))),
                };
            } else if let Some(value) = flag.strip_prefix("-prefix=") {
                if value.is_empty() {
                    return Err(invalid("registration output prefix is empty"));
                }
                prefix = value;
            } else if let Some(value) = flag.strip_prefix("-minpairs=") {
                minimum_pairs = value
                    .parse::<usize>()
                    .ok()
                    .filter(|n| (4..=2000).contains(n))
                    .ok_or_else(|| invalid("minimum star pairs must be between 4 and 2000"))?;
            } else if let Some(value) = flag.strip_prefix("-layer=") {
                layer = Some(
                    value
                        .parse::<usize>()
                        .ok()
                        .filter(|n| *n <= 2)
                        .ok_or_else(|| invalid("registration layer must be 0, 1 or 2"))?,
                );
            } else {
                return Err(unsupported(format!(
                    "register option '{flag}' is not yet ported"
                )));
            }
        }
        if shift_only && model != Transform::Shift {
            return Err(unsupported(
                "only the shift model is currently ported with -norot",
            ));
        }
        let path = input_sequence(self.directory.join(name), &self.fits_ext, &mut log);
        let sequence = Sequence::open(&path)?;
        let options = StarOptions {
            layer: layer.unwrap_or(if sequence.layers() == Some(3) { 1 } else { 0 }),
            included_only: false,
            minimum_pairs,
            sigma: self.finder_sigma,
            roundness: self.finder_roundness,
        };
        if shift_only {
            let mut result =
                registration::global_star_translation(&path, &sequence, options, |_, _| true)?;
            if drizzle {
                result.sequence.set_upscale_at_stacking(2.0);
            }
            let seq_out = if path.extension().is_some_and(|e| e.eq_ignore_ascii_case("ser")) {
                path.with_extension("seq")
            } else {
                path.clone()
            };
            result.sequence.save(&seq_out, true)?;
            log(Message::Log(&format!(
                "Registration finished. {} frame(s) skipped.",
                result.rejected
            )));
        } else {
            let result = registration::global_star_resampled_sequence(
                &path,
                &sequence,
                options,
                model,
                prefix,
                drizzle,
                |_, _| true,
            )?;
            log(Message::Log(&format!(
                "Registration finished. {} registered, {} skipped. Saved {}.",
                result.accepted,
                result.rejected,
                result
                    .path
                    .file_name()
                    .unwrap_or_default()
                    .to_string_lossy()
            )));
        }
        Ok(())
    }

    fn stack(&mut self, name: &str, args: &[String], mut log: impl FnMut(Message)) -> io::Result<()> {
        let path = input_sequence(self.directory.join(name), &self.fits_ext, &mut log);
        let sequence = Sequence::open(&path)?;
        let (method, mut flags) = match args.split_first() {
            None => (Method::Sum, args),
            Some((method, flags)) => (
                match method.as_str() {
                    "sum" => Method::Sum,
                    "mean" | "rej" => Method::Average,
                    "med" | "median" => Method::Median,
                    "min" => Method::Minimum,
                    "max" => Method::Maximum,
                    _ => {
                        return Err(unsupported(format!(
                            "stacking method '{method}' is not yet ported"
                        )));
                    }
                },
                flags,
            ),
        };
        let mut rejection = RejectionSettings::default();
        if method == Method::Average {
            let default = Rejection::Winsorized;
            if let Some(flag) = flags.first() {
                let kind = match flag.as_str() {
                    "p" | "percentile" => Some(Rejection::Percentile),
                    "s" | "sigma" => Some(Rejection::Sigma),
                    "a" | "mad" => Some(Rejection::Mad),
                    "m" | "median" => Some(Rejection::MedianSigma),
                    "w" | "winsorized" => Some(Rejection::Winsorized),
                    "l" | "linear" => Some(Rejection::LinearFit),
                    "g" | "generalized" => Some(Rejection::Gesdt),
                    _ => None,
                };
                if let Some(kind) = kind {
                    rejection.kind = kind;
                    flags = &flags[1..];
                } else {
                    rejection.kind = default;
                }
            }
            let [low, high, rest @ ..] = flags else {
                return Err(invalid(
                    "average stacking requires low and high rejection thresholds",
                ));
            };
            rejection.low = low
                .parse()
                .map_err(|_| invalid("invalid rejection low threshold"))?;
            rejection.high = high
                .parse()
                .map_err(|_| invalid("invalid rejection high threshold"))?;
            rejection.validate()?;
            if rejection.low == 0.0 && rejection.high == 0.0 {
                rejection.kind = Rejection::None;
            }
            flags = rest;
        }
        let mut included_only = false;
        let mut output = None;
        let mut normalization = Normalization::None;
        let mut nonorm = false;
        let mut weighted = false;
        let mut normalize_output = false;
        let mut filters = Filters::default();
        let allow_normalization = matches!(method, Method::Median | Method::Average);
        for flag in flags {
            match flag.as_str() {
                "-filter-incl" | "-filter-included" => included_only = true,
                "-nonorm" => nonorm = true,
                "-output_norm" => normalize_output = true,
                "-weighted" => {
                    if method == Method::Average && normalization != Normalization::None {
                        weighted = true;
                    } else {
                        log(Message::Log("Weighting requires average stacking with normalization; ignoring."));
                    }
                }
                flag if flag.starts_with("-norm=") => {
                    if allow_normalization {
                        normalization = match &flag[6..] {
                            "add" => Normalization::Additive,
                            "mul" => Normalization::Multiplicative,
                            "addscale" => Normalization::AdditiveScaling,
                            "mulscale" => Normalization::MultiplicativeScaling,
                            _ => return Err(invalid("unknown normalization mode")),
                        };
                    } else {
                        log(Message::Log("Normalization is not allowed for this method; ignoring."));
                    }
                }
                flag if flag.starts_with("-filter-") => {
                    let Some((key, value)) = flag.split_once('=') else {
                        return Err(invalid("missing frame filter threshold"));
                    };
                    let metric = match key {
                        "-filter-fwhm" => Metric::Fwhm,
                        "-filter-wfwhm" => Metric::WeightedFwhm,
                        "-filter-round" | "-filter-roundness" => Metric::Roundness,
                        "-filter-qual" | "-filter-quality" => Metric::Quality,
                        _ => return Err(unsupported(format!("unknown frame filter '{key}'"))),
                    };
                    let (number, percent) = value
                        .strip_suffix('%')
                        .map_or((value, false), |v| (v, true));
                    let number: f32 = number
                        .parse()
                        .map_err(|_| invalid("invalid frame filter threshold"))?;
                    if let Some(previous) = filters.get(metric)
                        && matches!(previous, Limit::BestPercent(_)) != percent
                    {
                        return Err(invalid(
                            "a frame filter cannot use both a percentage and an absolute threshold",
                        ));
                    }
                    filters.set(
                        metric,
                        Some(if percent {
                            Limit::BestPercent(number)
                        } else {
                            Limit::Value(number)
                        }),
                    );
                }
                flag if flag.starts_with("-out=") && flag.len() > 5 => {
                    output = Some(self.directory.join(&flag[5..]))
                }
                _ => {
                    return Err(unsupported(format!(
                        "stack option '{flag}' is not yet ported"
                    )));
                }
            }
        }
        let registration_layer = if method == Method::Sum {
            Some(if sequence.layers() == Some(3) {
                '1'
            } else {
                '0'
            })
        } else {
            sequence.first_registration_layer()
        };
        if nonorm {
            normalization = Normalization::None;
        }
        let result = stacking::stack_detailed(
            &path,
            &sequence,
            Options {
                method,
                included_only,
                registration_layer,
            },
            Combination {
                rejection,
                normalization,
                weighted: weighted && !nonorm,
                filters,
                force_16bit: self.force_16bit,
                normalize_output,
            },
            |progress| {
                if progress.done == progress.total {
                    log(Message::Log(&format!("Integration of {} images", progress.total)));
                }
                true
            },
        )?;
        let name = path.file_stem().unwrap_or_default().to_string_lossy();
        let output = output.unwrap_or_else(|| path.with_file_name(default_stack_name(&name)));
        result.image.save(output_fits(output)?, true)?;
        if let Some(sequence) = result.sequence {
            let seq_out = if path.extension().is_some_and(|e| e.eq_ignore_ascii_case("ser")) {
                path.with_extension("seq")
            } else {
                path.clone()
            };
            sequence.save(&seq_out, true)?;
        }
        self.image = Some(result.image);
        Ok(())
    }
}

pub fn default_stack_name(stem: &str) -> String {
    let separator = if stem.ends_with(['_', '-']) { "" } else { "_" };
    format!("{stem}{separator}stacked.fit")
}

/// Log an error the way upstream `process_*` functions do before `return 1`.
fn logged(error: io::Error, log: &mut impl FnMut(Message)) -> io::Error {
    log(Message::Log(&error.to_string()));
    error
}

/// `g_ascii_strtod(word, NULL)`: the longest valid prefix, zero otherwise.
fn parse_double(value: &str) -> f64 {
    let value = value.trim_start();
    let bytes = value.as_bytes();
    let mut i = 0;
    if i < bytes.len() && (bytes[i] == b'+' || bytes[i] == b'-') {
        i += 1;
    }
    let mut digits = 0;
    while i < bytes.len() && bytes[i].is_ascii_digit() {
        i += 1;
        digits += 1;
    }
    if i < bytes.len() && bytes[i] == b'.' {
        i += 1;
        while i < bytes.len() && bytes[i].is_ascii_digit() {
            i += 1;
            digits += 1;
        }
    }
    if digits == 0 {
        return 0.0;
    }
    let mut end = i;
    if i < bytes.len() && (bytes[i] == b'e' || bytes[i] == b'E') {
        let mut j = i + 1;
        if j < bytes.len() && (bytes[j] == b'+' || bytes[j] == b'-') {
            j += 1;
        }
        let exponent = j;
        while j < bytes.len() && bytes[j].is_ascii_digit() {
            j += 1;
        }
        // A dangling `e` is not part of the number.
        if j > exponent {
            end = j;
        }
    }
    value[..end].parse().unwrap_or(0.0)
}

/// `g_ascii_strtoull(word, NULL, 10)`: leading decimal digits, zero otherwise.
fn parse_unsigned(value: &str) -> u64 {
    let digits: String = value
        .trim_start()
        .chars()
        .take_while(char::is_ascii_digit)
        .collect();
    if digits.is_empty() {
        // `strtoull()` reports zero when the word holds no digits at all.
        return 0;
    }
    digits.parse().unwrap_or(u64::MAX)
}

#[cfg(test)]
mod tests {
    use super::{parse_double, parse_unsigned};

    #[test]
    fn parse_unsigned_follows_strtoull_for_malformed_words() {
        assert_eq!(parse_unsigned("2"), 2);
        assert_eq!(parse_unsigned("  17abc"), 17);
        assert_eq!(parse_unsigned("abc"), 0);
        assert_eq!(parse_unsigned("-5"), 0);
        assert_eq!(parse_unsigned(""), 0);
        assert_eq!(parse_unsigned("99999999999999999999"), u64::MAX);
    }

    #[test]
    fn parse_double_follows_strtod_for_malformed_words() {
        assert_eq!(parse_double("1.5"), 1.5);
        assert_eq!(parse_double("  -2.25e2abc"), -225.0);
        assert_eq!(parse_double("+0.5."), 0.5);
        assert_eq!(parse_double("3e"), 3.0);
        assert_eq!(parse_double("abc"), 0.0);
        assert_eq!(parse_double(""), 0.0);
        assert_eq!(parse_double("."), 0.0);
    }
}

fn with_suffix(mut path: PathBuf, suffix: &str) -> PathBuf {
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    if !name.to_ascii_lowercase().ends_with(suffix) {
        path.as_mut_os_string().push(suffix);
    }
    path
}

fn input_sequence(path: PathBuf, fits_ext: &str, log: &mut impl FnMut(Message)) -> PathBuf {
    if path
        .extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("ser"))
        && path.is_file()
    {
        return path;
    }
    let direct = with_suffix(path.clone(), ".seq");
    if direct.is_file() {
        return direct;
    }
    let ser = with_suffix(path, ".ser");
    if ser.is_file() {
        return ser;
    }
    if let Some(stem) = direct.file_stem().and_then(|stem| stem.to_str())
        && !stem.ends_with(['_', '-'])
    {
        let numbered = direct.with_file_name(format!("{stem}_.seq"));
        if numbered.is_file() {
            return numbered;
        }
    }
    // `load_sequence()` falls back to `check_seq(FALSE)`, which scans the
    // working directory and creates the missing descriptor.
    if let Some(directory) = direct.parent() {
        let directory = if directory.as_os_str().is_empty() {
            Path::new(".")
        } else {
            directory
        };
        let lines = std::cell::RefCell::new(Vec::new());
        let created = {
            let mut raw = |line: &str| lines.borrow_mut().push((false, line.to_owned()));
            let mut logged = |line: &str| lines.borrow_mut().push((true, line.to_owned()));
            crate::sequence::check_sequences(directory, fits_ext, &mut raw, &mut logged)
                .unwrap_or(false)
        };
        let mut lines = lines.into_inner();
        if !created {
            let name = direct
                .file_stem()
                .map(|stem| stem.to_string_lossy().into_owned())
                .unwrap_or_default();
            lines.push((true, format!("No sequence `{name}' found.")));
        }
        for (is_log, line) in &lines {
            log(if *is_log {
                Message::Log(line)
            } else {
                Message::Raw(line)
            });
        }
        if direct.is_file() {
            return direct;
        }
        if let Some(stem) = direct.file_stem().and_then(|stem| stem.to_str())
            && !stem.ends_with(['_', '-'])
        {
            let numbered = direct.with_file_name(format!("{stem}_.seq"));
            if numbered.is_file() {
                return numbered;
            }
        }
        return direct;
    }
    direct
}

fn input_fits(path: PathBuf) -> PathBuf {
    if path.is_file() || has_fits_extension(&path) {
        path
    } else {
        with_suffix(path, ".fit")
    }
}

fn output_fits(path: PathBuf) -> io::Result<PathBuf> {
    output_fits_with_ext(path, ".fit")
}

fn output_fits_with_ext(path: PathBuf, ext: &str) -> io::Result<PathBuf> {
    if path
        .extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("fz"))
    {
        return Err(unsupported("compressed FITS output is not yet supported"));
    }
    if has_fits_extension(&path) {
        Ok(path)
    } else {
        Ok(with_suffix(path, ext))
    }
}

fn has_fits_extension(path: &Path) -> bool {
    path.extension().is_some_and(|extension| {
        ["fit", "fits", "fts"]
            .iter()
            .any(|name| extension.eq_ignore_ascii_case(name))
    })
}

fn tokenize(line: &str) -> io::Result<Vec<String>> {
    if line.contains('\0') {
        return Err(invalid("script line contains a NUL"));
    }
    let mut chars = line.chars().peekable();
    let mut words = Vec::new();
    while let Some(&first) = chars.peek() {
        if matches!(first, ' ' | '\t') {
            chars.next();
            continue;
        }
        let mut word = String::new();
        if matches!(first, '\'' | '"') {
            chars.next();
            loop {
                match chars.next() {
                    Some(c) if c == first => break,
                    Some(c) => word.push(c),
                    None => return Err(invalid("unterminated quoted argument")),
                }
            }
        } else {
            while let Some(c) = chars.next_if(|c| !matches!(c, ' ' | '\t')) {
                word.push(c);
            }
        }
        words.push(word);
    }
    Ok(words)
}

fn invalid(message: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, message.into())
}

/// C `printf("%e", x)` formatting for linear fit coefficients.
fn fmt_e6(x: f64) -> String {
    if !x.is_finite() {
        return fmt_e3(x);
    }
    let raw = format!("{x:.6e}");
    let (mantissa, exponent) = raw.split_once('e').unwrap();
    format!("{mantissa}e{:+03}", exponent.parse::<i32>().unwrap())
}

/// C `printf("%.3e", x)` formatting.
fn fmt_e3(x: f64) -> String {
    if !x.is_finite() {
        return if x.is_nan() {
            "nan".to_string()
        } else if x > 0.0 {
            "inf".to_string()
        } else {
            "-inf".to_string()
        };
    }
    let raw = format!("{x:.3e}");
    let (mantissa, exponent) = raw.split_once('e').unwrap_or((raw.as_str(), "0"));
    let exponent: i32 = exponent.parse().unwrap_or(0);
    format!(
        "{}e{}{:02}",
        mantissa,
        if exponent < 0 { '-' } else { '+' },
        exponent.unsigned_abs()
    )
}

/// `show_time_msg()` from gui/progress_and_log.c
fn show_time_msg(log: &mut impl FnMut(Message), message: &str, elapsed: std::time::Duration) {
    let diff = elapsed.as_secs_f64();
    if diff >= 3600.0 {
        let hour = diff as i64 / 3600;
        let sec = diff as i64 % 3600;
        log(Message::Log(&format!(
            "{message}: {hour} h {:02} min {:02} s.",
            sec / 60,
            sec % 60
        )));
    } else if diff >= 60.0 {
        let sec = diff as i64;
        log(Message::Log(&format!("{message}: {} min {:02} s.", sec / 60, sec % 60)));
    } else if diff < 1.0 {
        log(Message::Log(&format!("{message}: {:.2} ms.", diff * 1.0e3)));
    } else {
        log(Message::Log(&format!("{message}: {:.2} s.", diff)));
    }
}

fn unsupported(message: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::Unsupported, message.into())
}
