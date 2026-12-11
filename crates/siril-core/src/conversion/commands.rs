// SPDX-License-Identifier: GPL-3.0-or-later
// Command behavior ported from Siril 0.99.11 src/core/command.c,
// src/io/conversion.c and src/io/FITS_symlink.c (team free-astro).
// See docs/SIRIL-AUTHORS.txt.

use super::{natural, validate_basename, OutputFormat};
use crate::{
    demosaicing::{debayer_with_config, DebayerConfig},
    fits::FitsImage,
    fitseq::{FitSeq, FitSeqWriter},
    sequence::{Kind, Sequence},
    ser::{Ser, SerWriter},
};
use std::{
    fs::{self, File},
    io::{self, BufReader, Read, Seek, SeekFrom, Write},
    path::{Path, PathBuf},
};

pub(crate) fn convertraw(
    source: &Path,
    base: &str,
    start: u32,
    output: &Path,
    debayer: bool,
    debayer_cfg: DebayerConfig,
    format: OutputFormat,
) -> io::Result<usize> {
    validate_basename(base)?;
    let inputs = collect_files(source, |path| {
        path.extension().and_then(|e| e.to_str()).is_some_and(|ext| {
            crate::camera_codec::RAW.iter().any(|raw| ext.eq_ignore_ascii_case(raw))
        })
    })?;
    if inputs.is_empty() {
        return Err(io::Error::new(io::ErrorKind::NotFound, "No RAW files were found for conversion"));
    }
    if format == OutputFormat::Ser && !debayer && inputs.iter().any(|path| {
        path.extension().is_some_and(|ext| ext.eq_ignore_ascii_case("raf"))
    }) {
        return Err(io::Error::new(io::ErrorKind::Unsupported,
            "FujiFilm XTRANS sensors are not supported by SER v2 (CFA-style) standard. You may use FITS sequences instead."));
    }
    if format == OutputFormat::Regular {
        let stem = regular_stem(base);
        return super::convert_inputs(inputs, &stem, start, &output.join(format!("{stem}.seq")),
            None, false, debayer, debayer_cfg);
    }
    let (stem, extension) = match format {
        OutputFormat::Ser => (base.strip_suffix(".ser").unwrap_or(base), "ser"),
        OutputFormat::FitSeq => (strip_fits_extension(base), "fit"),
        OutputFormat::Regular => unreachable!(),
    };
    validate_basename(stem)?;
    fs::create_dir_all(output)?;
    let target = output.join(format!("{stem}.{extension}"));
    let descriptor = (format == OutputFormat::FitSeq).then(|| output.join(format!("{stem}.seq")));
    ensure_absent(&target)?;
    if let Some(path) = &descriptor { ensure_absent(path)?; }
    let mut sources = [Input::Regular(inputs)];
    let mut products = Products::default();
    let (count, layers) = write_container(&mut sources, &target, format,
        debayer.then_some(debayer_cfg), None, &mut products)?;
    if let Some(path) = descriptor {
        Sequence::for_fitseq(stem, count, layers)?.save(&path, false)?;
        products.paths.push(path);
    }
    products.keep = true;
    Ok(count)
}

pub(crate) fn link(source: &Path, base: &str, start: u32, output: &Path) -> io::Result<usize> {
    validate_basename(base)?;
    let inputs = collect_files(source, is_fits)?;
    if inputs.is_empty() {
        return Err(io::Error::new(io::ErrorKind::NotFound, "No FITS files were found for link"));
    }
    fs::create_dir_all(output)?;
    link_files(&inputs, &regular_stem(base), start, output, "fit")
}

/// Concatenate every frame, including frames excluded in the input descriptors.
/// As in process_merge(), regular sequences use links, containers use their writers.
pub(crate) fn merge(
    directory: &Path,
    names: &[String],
    output_name: &str,
    fits_ext: &str,
) -> io::Result<usize> {
    let output_path = directory.join(output_name);
    let output_directory = output_path.parent().unwrap_or(directory);
    let output_name = output_path.file_name().and_then(|name| name.to_str())
        .ok_or_else(|| invalid("invalid merge output name"))?;
    validate_basename(output_name)?;
    let extension = fits_ext.trim_start_matches('.');
    if !["fit", "fits", "fts"].contains(&extension) || names.is_empty() {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "merge needs input sequences and a FITS extension"));
    }
    let mut inputs = names.iter().map(|name| load_input(&directory.join(name), extension))
        .collect::<io::Result<Vec<_>>>()?;
    let kind = inputs[0].kind();
    if inputs.iter().any(|input| input.kind() != kind) {
        return Err(invalid("All sequences must be the same format for merging"));
    }
    // Validate every frame before publishing anything. This also catches missing
    // regular frames and incompatible frames beyond the first image of a sequence.
    let mut shape = None;
    let mut total = 0usize;
    let ser_depth = inputs[0].ser_depth();
    for input in &mut inputs {
        if input.ser_depth() != ser_depth {
            return Err(invalid("All sequences must have the same bit depth for merging"));
        }
        total = total.checked_add(input.len()).ok_or_else(|| invalid("too many merged frames"))?;
        for index in 0..input.len() {
            let image = input.frame(index)?;
            check_shape(&mut shape, &image)?;
        }
    }
    if total == 0 { return Err(invalid("cannot merge empty sequences")); }
    if kind == Kind::Regular {
        let mut paths = Vec::with_capacity(total);
        for input in inputs {
            if let Input::Regular(mut frames) = input { paths.append(&mut frames); }
        }
        // convert_thread_worker maps a zero start requested by merge to frame 1.
        return link_files(&paths, &regular_stem(output_name), 1, output_directory, extension);
    }
    let (stem, format, extension) = match kind {
        Kind::Ser => (output_name.strip_suffix(".ser").unwrap_or(output_name), OutputFormat::Ser, "ser"),
        Kind::FitsSequence => (strip_fits_extension(output_name), OutputFormat::FitSeq, extension),
        _ => return Err(io::Error::new(io::ErrorKind::Unsupported, "This type of sequence cannot be merged")),
    };
    validate_basename(stem)?;
    let target = output_directory.join(format!("{stem}.{extension}"));
    ensure_absent(&target)?;
    let descriptor = (kind == Kind::FitsSequence).then(|| output_directory.join(format!("{stem}.seq")));
    if let Some(path) = &descriptor { ensure_absent(path)?; }
    let mut products = Products::default();
    let (count, layers) = write_container(&mut inputs, &target, format, None, ser_depth, &mut products)?;
    if let Some(path) = descriptor {
        Sequence::for_fitseq(stem, count, layers)?.save(&path, false)?;
        products.paths.push(path);
    }
    products.keep = true;
    Ok(count)
}

fn collect_files(directory: &Path, accept: impl Fn(&Path) -> bool) -> io::Result<Vec<PathBuf>> {
    let mut files = Vec::new();
    for entry in fs::read_dir(directory)? {
        let path = entry?.path();
        if path.is_file() && accept(&path) { files.push(path); }
    }
    files.sort_by(|a, b| natural(&a.file_name().unwrap_or_default().to_string_lossy(),
        &b.file_name().unwrap_or_default().to_string_lossy()));
    Ok(files)
}

fn is_fits(path: &Path) -> bool {
    path.extension().and_then(|e| e.to_str()).is_some_and(|ext| {
        ["fit", "fits", "fts"].iter().any(|fits| ext.eq_ignore_ascii_case(fits))
    })
}

fn strip_fits_extension(base: &str) -> &str {
    if is_fits(Path::new(base)) { base.rsplit_once('.').unwrap().0 } else { base }
}

fn regular_stem(base: &str) -> String {
    if base.ends_with(['_', '-']) { base.to_owned() } else { format!("{base}_") }
}

fn ensure_absent(path: &Path) -> io::Result<()> {
    match fs::symlink_metadata(path) {
        Ok(_) => Err(io::Error::new(io::ErrorKind::AlreadyExists,
            format!("output {} already exists", path.display()))),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error),
    }
}

#[derive(Default)]
struct Products { paths: Vec<PathBuf>, keep: bool }
impl Drop for Products {
    fn drop(&mut self) {
        if !self.keep {
            for path in &self.paths { let _ = fs::remove_file(path); }
        }
    }
}

fn link_files(inputs: &[PathBuf], stem: &str, start: u32, directory: &Path, extension: &str) -> io::Result<usize> {
    let descriptor = directory.join(format!("{stem}.seq"));
    ensure_absent(&descriptor)?;
    let mut targets = Vec::with_capacity(inputs.len());
    let mut layers = None;
    for (offset, input) in inputs.iter().enumerate() {
        let number = u32::try_from(offset).ok().and_then(|n| start.checked_add(n))
            .filter(|&n| n < 65535).ok_or_else(|| invalid("conversion frame number out of range"))?;
        let target = directory.join(format!("{stem}{number:05}.{extension}"));
        // An existing source, even a dangling symlink, must never be replaced.
        ensure_absent(&target)?;
        let hdu = crate::fits::peek_hdu_header(BufReader::new(File::open(input)?))?;
        if !hdu.is_image || hdu.naxis < 2 { return Err(invalid("link input is not a two-dimensional FITS image")); }
        layers.get_or_insert(hdu.channels);
        targets.push((fs::canonicalize(input)?, target, number));
    }
    let mut products = Products::default();
    let mut entries = String::new();
    for (source, target, number) in targets {
        make_link(&source, &target)?;
        products.paths.push(target);
        entries.push_str(&format!("I {number} 1\n"));
    }
    let count = inputs.len();
    let text = format!("S '{stem}' {start} {count} {count} 5 -1 3\nL {}\n{entries}", layers.unwrap_or(1));
    Sequence::parse(&text)?.save(&descriptor, false)?;
    products.paths.push(descriptor);
    products.keep = true;
    Ok(count)
}

fn make_link(source: &Path, target: &Path) -> io::Result<()> {
    #[cfg(windows)]
    let result = std::os::windows::fs::symlink_file(source, target);
    #[cfg(unix)]
    let result = std::os::unix::fs::symlink(source, target);
    #[cfg(not(any(windows, unix)))]
    let result: io::Result<()> = Err(io::Error::new(io::ErrorKind::Unsupported, "symbolic links unavailable"));
    if result.is_ok() { return Ok(()); }
    // The pinned implementation falls back to copying when symlinks cannot be
    // created (notably Windows without Developer Mode). Never use hard links:
    // rewriting a FITS through one would change the original image.
    crate::output::write_atomic(target, false, |writer| {
        io::copy(&mut File::open(source)?, writer)?;
        Ok(())
    })
}

enum Input {
    Regular(Vec<PathBuf>),
    Fits(FitSeq),
    Ser(Ser<BufReader<File>>, u32),
}
impl Input {
    fn kind(&self) -> Kind {
        match self { Self::Regular(_) => Kind::Regular, Self::Fits(_) => Kind::FitsSequence, Self::Ser(..) => Kind::Ser }
    }
    fn len(&self) -> usize {
        match self { Self::Regular(paths) => paths.len(), Self::Fits(reader) => reader.frame_count(), Self::Ser(reader, _) => reader.frame_count() as usize }
    }
    fn frame(&mut self, index: usize) -> io::Result<FitsImage> {
        match self { Self::Regular(paths) => crate::image_io::open(&paths[index]), Self::Fits(reader) => reader.read_frame(index), Self::Ser(reader, _) => reader.frame(index as u32) }
    }
    fn ser_depth(&self) -> Option<u32> {
        match self { Self::Ser(_, depth) => Some(*depth), _ => None }
    }
}

fn open_ser(path: &Path) -> io::Result<Input> {
    let reader = Ser::open(path)?;
    let mut file = File::open(path)?;
    file.seek(SeekFrom::Start(34))?;
    let mut bytes = [0; 4];
    file.read_exact(&mut bytes)?;
    Ok(Input::Ser(reader, u32::from_le_bytes(bytes)))
}

fn open_fitseq(path: &Path) -> io::Result<Input> {
    // FitSeq's recovery reader deliberately stops at a malformed or differently
    // shaped HDU. A merge must not silently omit that suffix of a capture.
    let mut file = BufReader::new(File::open(path)?);
    let length = file.get_ref().metadata()?.len();
    let mut offset = 0u64;
    let mut shape = None;
    while offset < length {
        file.seek(SeekFrom::Start(offset))?;
        let hdu = crate::fits::peek_hdu_header(&mut file)?;
        if hdu.is_image && hdu.naxis > 0 {
            let dimensions = (hdu.width, hdu.height, hdu.channels, hdu.bitpix);
            if *shape.get_or_insert(dimensions) != dimensions {
                return Err(invalid("FITS sequence contains incompatible frame dimensions or bit depth"));
            }
        }
        offset = offset.checked_add(hdu.header_bytes)
            .and_then(|offset| offset.checked_add(hdu.data_bytes))
            .filter(|&offset| offset <= length)
            .ok_or_else(|| invalid("FITS sequence contains truncated frame data"))?;
    }
    Ok(Input::Fits(FitSeq::open(path)?))
}

fn load_input(path: &Path, extension: &str) -> io::Result<Input> {
    if path.extension().is_some_and(|ext| ext.eq_ignore_ascii_case("ser")) {
        return open_ser(path);
    }
    if path.is_file() && is_fits(path) { return open_fitseq(path); }
    let descriptor = if path.extension().is_some_and(|ext| ext.eq_ignore_ascii_case("seq")) {
        path.to_owned()
    } else {
        PathBuf::from(format!("{}.seq", path.display()))
    };
    let descriptor = if descriptor.is_file() { descriptor } else {
        let ser = PathBuf::from(format!("{}.ser", path.display()));
        if ser.is_file() { return open_ser(&ser); }
        let stem = descriptor.file_stem().and_then(|stem| stem.to_str()).unwrap_or_default();
        let numbered = descriptor.with_file_name(format!("{stem}_.seq"));
        if numbered.is_file() { numbered } else {
            // load_sequence() also accepts a FITSEQ without an existing descriptor.
            for ext in [extension, "fit", "fits", "fts"] {
                let container = path.with_extension(ext);
                if container.is_file() { return open_fitseq(&container); }
            }
            return discover_regular(path, extension);
        }
    };
    let sequence = Sequence::open(&descriptor)?;
    match sequence.kind() {
        Kind::Regular => Ok(Input::Regular((0..sequence.frames().len())
            .map(|index| sequence.frame_path(&descriptor, index, extension)).collect::<io::Result<Vec<_>>>()?)),
        Kind::FitsSequence => open_fitseq(&crate::fitseq::fitseq_path(&descriptor, sequence.name())?),
        Kind::Ser => open_ser(&descriptor.parent().unwrap_or_else(|| Path::new(".")).join(format!("{}.ser", sequence.name()))),
        Kind::Film => Err(io::Error::new(io::ErrorKind::Unsupported, "This type of sequence cannot be merged")),
    }
}

fn discover_regular(path: &Path, extension: &str) -> io::Result<Input> {
    let directory = path.parent().unwrap_or_else(|| Path::new("."));
    let requested = path.file_name().and_then(|name| name.to_str()).unwrap_or_default();
    let requested = requested.strip_suffix(".seq").unwrap_or(requested);
    let numbered = regular_stem(requested);
    let mut frames = Vec::new();
    for entry in fs::read_dir(directory)? {
        let path = entry?.path();
        if !path.is_file() { continue; }
        let Some(name) = path.file_name().and_then(|name| name.to_str()) else { continue; };
        for ext in [extension, "fit", "fits", "fts"] {
            if let Some((base, index, _)) = crate::sequence::index_and_basename(name, ext) {
                if base == requested || base == numbered { frames.push((index, path)); }
                break;
            }
        }
    }
    frames.sort_by_key(|(index, _)| *index);
    if frames.len() < 2 { return Err(io::Error::new(io::ErrorKind::NotFound, format!("Could not open sequence {} for merging", path.display()))); }
    if frames.windows(2).any(|pair| pair[0].0 == pair[1].0) {
        return Err(invalid("ambiguous regular sequence frame number"));
    }
    Ok(Input::Regular(frames.into_iter().map(|(_, path)| path).collect()))
}

type Shape = (u32, u32, usize, i32);
fn check_shape(shape: &mut Option<Shape>, image: &FitsImage) -> io::Result<()> {
    let dimensions = (image.width(), image.height(), image.channels(), image.bitpix());
    if *shape.get_or_insert(dimensions) != dimensions {
        return Err(invalid("All sequences must have the same dimensions, channels and bit depth for merging"));
    }
    Ok(())
}

fn write_container(
    inputs: &mut [Input], target: &Path, format: OutputFormat,
    debayer: Option<DebayerConfig>, ser_depth: Option<u32>, products: &mut Products,
) -> io::Result<(usize, usize)> {
    // Existing container writers take a pathname and truncate it. Give them an
    // operation-owned temporary file, then publish without replacing anything.
    let temporary = tempfile::NamedTempFile::new_in(target.parent().unwrap_or_else(|| Path::new(".")))?.into_temp_path();
    enum Writer { Fits(FitSeqWriter), Ser(SerWriter) }
    let mut writer = match format {
        OutputFormat::FitSeq => Writer::Fits(FitSeqWriter::create(&temporary)?),
        OutputFormat::Ser => Writer::Ser(SerWriter::create(&temporary)?),
        OutputFormat::Regular => unreachable!(),
    };
    let mut shape = None;
    let mut count = 0usize;
    for input in inputs {
        for index in 0..input.len() {
            let mut image = input.frame(index)?;
            if let Some(config) = debayer {
                if image.channels() == 1 { image = debayer_with_config(&image, config)?; }
            }
            check_shape(&mut shape, &image)?;
            match &mut writer {
                Writer::Fits(writer) => writer.write_frame(&image)?,
                Writer::Ser(writer) => writer.write_frame(&image)?,
            }
            count += 1;
        }
    }
    match writer {
        Writer::Fits(writer) => { writer.finish()?; }
        Writer::Ser(writer) => { writer.finish()?; }
    }
    if let Some(depth) = ser_depth {
        // SerWriter writes the appropriate byte/word samples but normalizes the
        // depth to 8/16. Retain the capture's exact depth (e.g. 12-bit SER).
        let mut file = fs::OpenOptions::new().write(true).open(&temporary)?;
        file.seek(SeekFrom::Start(34))?;
        file.write_all(&depth.to_le_bytes())?;
    }
    temporary.persist_noclobber(target).map_err(|error| error.error)?;
    products.paths.push(target.to_owned());
    Ok((count, shape.ok_or_else(|| invalid("cannot write an empty sequence"))?.2))
}

fn invalid(message: &str) -> io::Error { io::Error::new(io::ErrorKind::InvalidData, message) }
