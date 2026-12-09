// SPDX-License-Identifier: GPL-3.0-or-later
// Command syntax and execution order reference Siril src/core/command.c and
// command_line_processor.c. Copyright (C) 2005-2011 Francois Meyer;
// Copyright (C) 2012-2021 team free-astro.

use crate::{
    calibration::{
        Calibration, FlatNormalization, Masters, PreprocessOptions, preprocess_sequence,
    },
    fits::FitsImage,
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

const BASELINE: [u32; 3] = [0, 99, 11];

#[derive(Clone, Copy)]
pub struct SessionOptions {
    pub force_16bit: bool,
    pub check_requires: bool,
}

impl Default for SessionOptions {
    fn default() -> Self {
        Self {
            force_16bit: false,
            check_requires: true,
        }
    }
}

/// A session owns the script's working directory and virtual current image.
/// It never changes the process working directory, so GUI sessions can run off-thread.
pub struct Session {
    directory: PathBuf,
    image: Option<FitsImage>,
    force_16bit: bool,
    check_requires: bool,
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
        let directory = std::fs::canonicalize(directory.into())?;
        if !directory.is_dir() {
            return Err(invalid("working path is not a directory"));
        }
        Ok(Self {
            directory,
            image: None,
            force_16bit: options.force_16bit,
            check_requires: options.check_requires,
        })
    }

    pub fn image(&self) -> Option<&FitsImage> {
        self.image.as_ref()
    }
    pub fn take_image(&mut self) -> Option<FitsImage> {
        self.image.take()
    }

    pub fn run(&mut self, input: impl BufRead, mut log: impl FnMut(&str)) -> io::Result<()> {
        let saved = self.directory.clone();
        let result = self.run_inner(input, &mut log);
        self.directory = saved;
        result
    }

    fn run_inner(&mut self, input: impl BufRead, mut log: impl FnMut(&str)) -> io::Result<()> {
        let mut checked = false;
        for (index, line) in input.lines().enumerate() {
            let result = (|| {
                let line = line?;
                let line = if index == 0 {
                    line.trim_start_matches('\u{feff}')
                } else {
                    &line
                };
                if line.starts_with('#') {
                    log(line);
                    return Ok(true);
                }
                let words = tokenize(line)?;
                let Some((command, args)) = words.split_first() else {
                    return Ok(true);
                };
                if command.eq_ignore_ascii_case("requires") {
                    checked = true;
                } else if self.check_requires && !checked {
                    return Err(invalid(
                        "The \"requires\" command is missing at the top of the script file. This command is needed to check script compatibility.",
                    ));
                }
                log(&format!("Running command: {command}"));
                self.execute(&command.to_ascii_lowercase(), args, &mut log)
            })();
            match result {
                Ok(true) => {}
                Ok(false) => break,
                Err(error) => {
                    let error: io::Error = error;
                    return Err(io::Error::new(
                        error.kind(),
                        format!("Error in line {}: {error}", index + 1),
                    ));
                }
            }
        }
        Ok(())
    }

    fn execute(
        &mut self,
        command: &str,
        args: &[String],
        mut log: impl FnMut(&str),
    ) -> io::Result<bool> {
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
                let path = std::fs::canonicalize(target)?;
                if !path.is_dir() {
                    return Err(invalid("working path is not a directory"));
                }
                self.directory = path;
            }
            ("load", [image, tail @ ..]) => {
                let path = self.directory.join(
                    std::iter::once(image)
                        .chain(tail)
                        .cloned()
                        .collect::<Vec<_>>()
                        .join(" "),
                );
                if !path.try_exists()? {
                    return Err(io::Error::new(
                        io::ErrorKind::NotFound,
                        format!(
                            "File [{}] does not exist.",
                            path.file_name().unwrap_or_default().to_string_lossy()
                        ),
                    ));
                }
                self.image = Some(crate::image_io::open(path)?);
            }
            ("save", [path]) => {
                let image = self
                    .image
                    .as_ref()
                    .ok_or_else(|| invalid("no image is loaded"))?;
                image.save_processed_image(output_fits(self.directory.join(path))?, true)?;
            }
            ("close", []) => {
                self.image = None;
            }
            ("set16bits" | "set32bits", []) => {
                self.force_16bit = command == "set16bits";
                log(if self.force_16bit {
                    "16-bit per channel in processed images mode is active"
                } else {
                    "32-bit per channel in processed images mode is active"
                });
            }
            ("mirrorx" | "mirrory" | "rotatepi", _) => {
                let image = self.geometry_image()?;
                match command {
                    "mirrorx" => image.flip_axes(false, true)?,
                    "mirrory" => image.flip_axes(true, false)?,
                    _ => image.flip_axes(true, true)?,
                }
            }
            ("crop", args) => {
                let image = self.geometry_image()?;
                let [x, y, w, h] = args else {
                    return Err(invalid(
                        "Crop: select a region or provide x, y, width, height",
                    ));
                };
                let parse = |s: &str| {
                    s.parse::<u32>()
                        .map_err(|_| invalid("invalid crop coordinates or size"))
                };
                image.crop_top_left(parse(x)?, parse(y)?, parse(w)?, parse(h)?)?;
            }
            ("fmedian", [kernel, amount, ..]) => {
                let image = self.geometry_image()?;
                image.median_filter(kernel.parse().unwrap_or(0), amount.parse().unwrap_or(0.0))?;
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
                self.geometry_image()?
                    .remove_green(mode.parse().unwrap_or(0), 0., true)?;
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
                let area = match region {
                    [] => None,
                    [x, y, w, h] => {
                        let parse =
                            |s: &str| s.parse::<u32>().map_err(|_| invalid("Wrong parameters."));
                        Some([parse(x)?, parse(y)?, parse(w)?, parse(h)?])
                    }
                    _ => return Err(invalid("Wrong parameters.")),
                };
                self.geometry_image()?.fill_pixels(i64::from(level), area)?;
            }
            ("exit", []) => return Ok(false),
            ("stack", [sequence, tail @ ..]) => self.stack(sequence, tail, &mut log)?,
            ("preprocess", [sequence, tail @ ..]) => self.preprocess(sequence, tail, &mut log)?,
            ("convert", [base, args @ ..]) => {
                let mut out = self.directory.clone();
                let mut start = 1;
                for arg in args {
                    if let Some(path) = arg.strip_prefix("-out=").filter(|path| !path.is_empty()) {
                        out = self.directory.join(path);
                    } else if let Some(value) = arg.strip_prefix("-start=") {
                        start = value
                            .parse::<u32>()
                            .ok()
                            .filter(|n| (1..65535).contains(n))
                            .unwrap_or(1);
                    } else {
                        return Err(unsupported(format!(
                            "convert option '{arg}' is not yet ported"
                        )));
                    }
                }
                let count = crate::conversion::convert(&self.directory, base, start, &out)?;
                log(&format!("Conversion succeeded, {count} file(s) created"));
            }
            ("register", [sequence, tail @ ..]) => self.register(sequence, tail, &mut log)?,
            ("seqextract_ha" | "seqextract_haoiii", [name, args @ ..]) => {
                let dual = command == "seqextract_haoiii";
                let mut prefix = "Ha_";
                if !dual {
                    for arg in args {
                        if let Some(value) = arg.strip_prefix("-prefix=") {
                            if value.is_empty() {
                                return Err(invalid(format!(
                                    "Missing argument to {arg}, aborting."
                                )));
                            }
                            prefix = value;
                        }
                    }
                }
                let path = input_sequence(self.directory.join(name));
                crate::cfa::extract_sequence(&path, &Sequence::open(&path)?, prefix, dual)?;
            }
            (
                "cd" | "load" | "save" | "close" | "requires" | "stack" | "preprocess" | "register"
                | "exit" | "set16bits" | "set32bits" | "convert" | "rmgreen" | "fmedian"
                | "fixbanding",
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
        Ok(true)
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
        mut log: impl FnMut(&str),
    ) -> io::Result<()> {
        let path = input_sequence(self.directory.join(name));
        let seq = Sequence::open(&path)?;
        let mut bias = None;
        let mut dark = None;
        let mut flat = None;
        let mut cfa = false;
        let mut equalize_cfa = false;
        let mut debayer = false;
        let mut prefix = "pp_";
        for arg in args {
            if let Some(name) = arg
                .strip_prefix("-bias=")
                .filter(|name| !name.is_empty() && !name.starts_with('='))
            {
                bias = Some(FitsImage::open(input_fits(self.directory.join(name)))?);
            } else if let Some(name) = arg.strip_prefix("-dark=").filter(|name| !name.is_empty()) {
                dark = Some(FitsImage::open(input_fits(self.directory.join(name)))?);
            } else if arg == "-cfa" {
                cfa = true;
            } else if arg == "-equalize_cfa" {
                equalize_cfa = true;
            } else if arg == "-debayer" {
                debayer = true;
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
            cfa,
            equalize_cfa,
            debayer,
            force_16bit: self.force_16bit,
        };
        let (result, map) = preprocess_sequence(&path, &seq, calibration, prefix, opts)?;
        map.log(&mut log);
        log(&format!(
            "Saved {}",
            result.file_name().unwrap_or_default().to_string_lossy()
        ));
        Ok(())
    }

    fn register(
        &mut self,
        name: &str,
        args: &[String],
        mut log: impl FnMut(&str),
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
        let path = input_sequence(self.directory.join(name));
        let sequence = Sequence::open(&path)?;
        let options = StarOptions {
            layer: layer.unwrap_or(if sequence.layers() == Some(3) { 1 } else { 0 }),
            included_only: false,
            minimum_pairs,
        };
        if shift_only {
            if drizzle {
                return Err(unsupported(
                    "stack-time drizzle with -norot is not yet ported",
                ));
            }
            let result =
                registration::global_star_translation(&path, &sequence, options, |_, _| true)?;
            result.sequence.save(&path, true)?;
            log(&format!(
                "Registration finished. {} frame(s) skipped.",
                result.rejected
            ));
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
            log(&format!(
                "Registration finished. {} registered, {} skipped. Saved {}.",
                result.accepted,
                result.rejected,
                result
                    .path
                    .file_name()
                    .unwrap_or_default()
                    .to_string_lossy()
            ));
        }
        Ok(())
    }

    fn stack(&mut self, name: &str, args: &[String], mut log: impl FnMut(&str)) -> io::Result<()> {
        let path = input_sequence(self.directory.join(name));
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
                        log("Weighting requires average stacking with normalization; ignoring.");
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
                        log("Normalization is not allowed for this method; ignoring.");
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
                    log(&format!("Integration of {} images", progress.total));
                }
                true
            },
        )?;
        let name = path.file_stem().unwrap_or_default().to_string_lossy();
        let output = output.unwrap_or_else(|| path.with_file_name(default_stack_name(&name)));
        result.image.save(output_fits(output)?, true)?;
        if let Some(sequence) = result.sequence {
            sequence.save(&path, true)?;
        }
        self.image = Some(result.image);
        Ok(())
    }
}

pub fn default_stack_name(stem: &str) -> String {
    let separator = if stem.ends_with(['_', '-']) { "" } else { "_" };
    format!("{stem}{separator}stacked.fit")
}

fn with_suffix(mut path: PathBuf, suffix: &str) -> PathBuf {
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    if !name.to_ascii_lowercase().ends_with(suffix) {
        path.as_mut_os_string().push(suffix);
    }
    path
}

fn input_sequence(path: PathBuf) -> PathBuf {
    let direct = with_suffix(path, ".seq");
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
    if path
        .extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("fz"))
    {
        return Err(unsupported("compressed FITS output is not yet supported"));
    }
    if has_fits_extension(&path) {
        Ok(path)
    } else {
        Ok(with_suffix(path, ".fit"))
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
fn unsupported(message: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::Unsupported, message.into())
}
