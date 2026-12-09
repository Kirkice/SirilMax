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

const BASELINE: [u32; 3] = [0, 99, 11];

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
            selection: None,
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
        })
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
                self.selection = None;
            }
            ("save", [path]) => {
                let image = self
                    .image
                    .as_ref()
                    .ok_or_else(|| invalid("no image is loaded"))?;
                image.save_processed_image(
                    output_fits_with_ext(self.directory.join(path), &self.fits_ext)?,
                    true,
                )?;
            }
            ("setext", [ext]) => {
                let lower = ext.to_ascii_lowercase();
                if !matches!(lower.as_str(), "fit" | "fts" | "fits") {
                    log(&format!("FITS extension unknown: {ext}"));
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
                log(&format!("Using now {proc_in} logical processor(s)"));
            }
            ("setmem", [ratio]) => {
                let ratio = ratio.parse::<f64>().unwrap_or(0.0);
                if !(0.05..=4.0).contains(&ratio) {
                    return Err(invalid(
                        "The accepted range for the ratio of memory used for stacking is [0.05, 4], with values below the available memory recommended",
                    ));
                }
                if ratio > 1.0 {
                    log(&format!(
                        "Setting the ratio of memory used for stacking above 1 will require the use of on-disk memory, which can be very slow and is unrecommended ({ratio} requested)"
                    ));
                }
                self.memory_ratio = ratio;
                log(&format!("Usable memory for stacking changed to {ratio}"));
            }
            ("setref", [sequence, image_number]) => {
                let path = input_sequence(self.directory.join(sequence));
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
                self.image = None;
                self.selection = None;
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
                let selection = self.selection;
                let image = self.geometry_image()?;
                let [x, y, w, h] = match args {
                    [] => selection.ok_or_else(|| {
                        invalid("Crop: select a region or provide x, y, width, height")
                    })?,
                    [x, y, w, h] => {
                        let parse = |s: &str| {
                            s.parse::<u32>()
                                .map_err(|_| invalid("invalid crop coordinates or size"))
                        };
                        [parse(x)?, parse(y)?, parse(w)?, parse(h)?]
                    }
                    _ => {
                        return Err(invalid(
                            "Crop: select a region or provide x, y, width, height",
                        ));
                    }
                };
                image.crop_top_left(x, y, w, h)?;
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
                    log(&format!("Current selection [x, y, w, h]: {x} {y} {w} {h}"));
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
            ("exit", []) => return Ok(false),
            ("stack", [sequence, tail @ ..]) => self.stack(sequence, tail, &mut log)?,
            ("preprocess", [sequence, tail @ ..]) => self.preprocess(sequence, tail, &mut log)?,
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
                | "fixbanding" | "neg" | "log" | "asinh" | "mtf" | "threshlo" | "threshhi"
                | "thresh" | "fmul" | "fdiv" | "iadd" | "isub" | "imul" | "idiv" | "addmax"
                | "fill2" | "split" | "new" | "setext" | "setcpu" | "setmem" | "setref",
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

fn with_suffix(mut path: PathBuf, suffix: &str) -> PathBuf {
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    if !name.to_ascii_lowercase().ends_with(suffix) {
        path.as_mut_os_string().push(suffix);
    }
    path
}

fn input_sequence(path: PathBuf) -> PathBuf {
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
fn unsupported(message: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::Unsupported, message.into())
}
