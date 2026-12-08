// SPDX-License-Identifier: GPL-3.0-or-later
//! Regular sequence import, following the naming in Siril's conversion.c.

use crate::{image_io, sequence::Sequence};
use std::{
    cmp::Ordering,
    fs, io,
    path::{Path, PathBuf},
    sync::atomic::{AtomicBool, Ordering as AtomicOrdering},
};

pub(crate) fn convert(source: &Path, base: &str, start: u32, output: &Path) -> io::Result<usize> {
    validate_basename(base)?;
    let stem = if base.ends_with(['_', '-']) {
        base.to_owned()
    } else {
        format!("{base}_")
    };
    let mut inputs = Vec::new();
    for entry in fs::read_dir(source)? {
        let path = entry?.path();
        if path.is_file() && image_io::supported_extension(&path) {
            inputs.push(path);
        }
    }
    let descriptor = output.join(format!("{stem}.seq"));
    convert_inputs(inputs, &stem, start, &descriptor, None, false)
}

/// Import only these files into a new regular FITS sequence, without overwriting
/// any existing products. The descriptor stem is the frame filename prefix.
pub fn convert_files(
    inputs: Vec<PathBuf>,
    descriptor: &Path,
    start: u32,
    cancelled: &AtomicBool,
) -> io::Result<usize> {
    if !descriptor
        .extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("seq"))
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "output filename must end in .seq",
        ));
    }
    let stem = descriptor
        .file_stem()
        .and_then(|stem| stem.to_str())
        .unwrap_or_default();
    validate_basename(stem)?;
    if stem.contains([':', '\0']) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "invalid conversion basename",
        ));
    }
    convert_inputs(inputs, stem, start, descriptor, Some(cancelled), true)
}

fn validate_basename(base: &str) -> io::Result<()> {
    if base.is_empty()
        || base == "."
        || base == ".."
        || base.contains(['/', '\\', '\'', '\r', '\n'])
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "invalid conversion basename",
        ));
    }
    Ok(())
}

fn check_cancelled(cancelled: Option<&AtomicBool>) -> io::Result<()> {
    if cancelled.is_some_and(|flag| flag.load(AtomicOrdering::Relaxed)) {
        return Err(io::Error::new(
            io::ErrorKind::Interrupted,
            "conversion cancelled",
        ));
    }
    Ok(())
}

fn convert_inputs(
    mut inputs: Vec<PathBuf>,
    stem: &str,
    start: u32,
    descriptor: &Path,
    cancelled: Option<&AtomicBool>,
    uniform: bool,
) -> io::Result<usize> {
    inputs.sort_by(|a, b| {
        natural(
            &a.file_name().unwrap_or_default().to_string_lossy(),
            &b.file_name().unwrap_or_default().to_string_lossy(),
        )
    });
    if inputs.is_empty() {
        return Err(io::Error::new(
            io::ErrorKind::NotFound,
            "No files were found for convert",
        ));
    }
    check_cancelled(cancelled)?;
    let output = descriptor
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(output)?;
    if descriptor.exists() {
        return Err(io::Error::new(
            io::ErrorKind::AlreadyExists,
            "output descriptor already exists",
        ));
    }
    let count = inputs.len();
    let mut written = Vec::new();
    let result = (|| {
        let mut shape = None;
        let mut entries = String::new();
        for (offset, input) in inputs.iter().enumerate() {
            check_cancelled(cancelled)?;
            let index = start
                .checked_add(offset as u32)
                .filter(|v| *v < 65535)
                .ok_or_else(|| io::Error::other("conversion frame number out of range"))?;
            let image = image_io::open(input)?;
            let dimensions = (image.width(), image.height(), image.channels());
            if *shape.get_or_insert(dimensions) != dimensions && uniform {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "all sequence frames must have the same dimensions and channel count",
                ));
            }
            let target = output.join(format!("{stem}{index:05}.fit"));
            let is_fits = input
                .extension()
                .and_then(|s| s.to_str())
                .is_some_and(|ext| {
                    ["fit", "fits", "fts"]
                        .iter()
                        .any(|v| ext.eq_ignore_ascii_case(v))
                });
            if is_fits {
                crate::output::write_atomic(&target, false, |out| {
                    io::copy(&mut fs::File::open(input)?, out)?;
                    Ok(())
                })?;
            } else {
                image.save(&target, false)?;
            }
            written.push(target);
            entries.push_str(&format!("I {index} 1\n"));
        }
        check_cancelled(cancelled)?;
        let text = format!(
            "S '{stem}' {start} {count} {count} 5 -1 3\nL {}\n{entries}",
            shape.unwrap().2
        );
        Sequence::parse(&text)?.save(descriptor, false)?;
        Ok(count)
    })();
    if result.is_err() {
        for path in written {
            let _ = fs::remove_file(path);
        }
    }
    result
}

fn natural(a: &str, b: &str) -> Ordering {
    fn chunk(value: &str) -> &str {
        let numeric = value.as_bytes()[0].is_ascii_digit();
        let end = value
            .as_bytes()
            .iter()
            .position(|c| c.is_ascii_digit() != numeric)
            .unwrap_or(value.len());
        &value[..end]
    }
    let (mut left, mut right) = (a, b);
    while !left.is_empty() && !right.is_empty() {
        let (x, y) = (chunk(left), chunk(right));
        let order = if x.as_bytes()[0].is_ascii_digit() && y.as_bytes()[0].is_ascii_digit() {
            let (x, y) = (x.trim_start_matches('0'), y.trim_start_matches('0'));
            x.len().cmp(&y.len()).then(x.cmp(y))
        } else {
            x.cmp(y)
        };
        if order != Ordering::Equal {
            return order;
        }
        (left, right) = (&left[x.len()..], &right[y.len()..]);
    }
    left.len().cmp(&right.len()).then(a.cmp(b))
}
