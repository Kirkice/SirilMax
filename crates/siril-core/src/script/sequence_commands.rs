// SPDX-License-Identifier: GPL-3.0-or-later
// Siril 0.99.11 command.c select_unselect/stackall and generic sequence workers.
// Copyright (C) 2012-2021 team free-astro.

use super::{FitsImage, Message, Path, PathBuf, Sequence, Session, input_sequence, invalid, parse_unsigned};
use crate::{fitseq::{FitSeq, FitSeqWriter}, sequence::Kind, ser::{Ser, SerWriter}};
use std::{fs, io::{self, BufReader}};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum SequenceTransform {
    Cosmetic,
    Mtf,
}

struct SequenceInput<'a> {
    path: &'a Path,
    sequence: &'a Sequence,
    fitseq: Option<FitSeq>,
    ser: Option<Ser<BufReader<fs::File>>>,
}

impl<'a> SequenceInput<'a> {
    fn open(path: &'a Path, sequence: &'a Sequence) -> io::Result<Self> {
        let mut input = Self { path, sequence, fitseq: None, ser: None };
        match sequence.kind() {
            Kind::Regular => {}
            Kind::FitsSequence => input.fitseq = Some(FitSeq::open(
                crate::fitseq::fitseq_path(path, sequence.name())?,
            )?),
            Kind::Ser => input.ser = Some(Ser::open(crate::stacking::ser_path(path))?),
            Kind::Film => return Err(io::Error::new(io::ErrorKind::Unsupported, "video sequences are not supported")),
        }
        Ok(input)
    }

    fn frame(&mut self, index: usize) -> io::Result<FitsImage> {
        if let Some(input) = &mut self.fitseq {
            input.read_frame(index)
        } else if let Some(input) = &mut self.ser {
            let number = u32::try_from(self.sequence.frames()[index].number())
                .map_err(|_| invalid("negative SER frame number"))?;
            input.frame(number)
        } else {
            FitsImage::open(self.sequence.frame_path(self.path, index, "fit")?)
        }
    }
}

impl Session {
    pub(super) fn load_active_sequence(&mut self, path: PathBuf, log: &mut impl FnMut(Message)) -> io::Result<()> {
        let sequence = Sequence::open(&path)?;
        // Validate the backing data before replacing the current session state.
        SequenceInput::open(&path, &sequence)?.frame(0)?;
        log(Message::Log(&format!("Sequence found: {}", sequence.name())));
        self.active_sequence = Some((path, sequence));
        self.image = None;
        self.image_name = None;
        self.selection = None;
        self.stars.clear();
        Ok(())
    }

    pub(super) fn select_frames(&mut self, from: &str, to: &str, included: bool, log: &mut impl FnMut(Message)) -> io::Result<()> {
        let (path, sequence) = self.active_sequence.as_ref().ok_or_else(|| invalid(
            "Use this command to select images in a sequence, load a sequence first.",
        ))?;
        let from = parse_unsigned(from) as usize;
        let to = parse_unsigned(to) as usize;
        if from >= sequence.frames().len() {
            return Err(invalid("The first argument must be between 0 and the number of images minus one."));
        }
        let mut updated = sequence.clone();
        for index in from..=to.min(sequence.frames().len() - 1) {
            updated.set_included(index, included)?;
            if !included && updated.reference() == Some(index) {
                updated.set_reference(None)?;
            }
        }
        updated.save(path.with_extension("seq"), true)?;
        log(Message::Log(&format!(
            "Selection update finished, {} images are selected in the sequence", updated.included_count(),
        )));
        self.active_sequence.as_mut().unwrap().1 = updated;
        Ok(())
    }

    pub(super) fn conversion_destination(&self, args: &[String]) -> io::Result<(u32, PathBuf)> {
        let mut start = 1;
        let mut output = self.directory.clone();
        for arg in args {
            if let Some(value) = arg.strip_prefix("-start=") {
                start = u32::try_from(parse_unsigned(value)).ok()
                    .filter(|n| (1..65535).contains(n)).unwrap_or(1);
            } else if let Some(value) = arg.strip_prefix("-out=") {
                if value.is_empty() {
                    return Err(invalid(format!("Missing argument to {arg}, aborting.")));
                }
                output = self.directory.join(value);
            }
        }
        Ok((start, output))
    }

    pub(super) fn cosmetic_list_path(&self, name: &str) -> PathBuf {
        self.directory.join(if name.ends_with(".lst") { name.to_owned() } else { format!("{name}.lst") })
    }

    pub(super) fn transform_sequence(
        &mut self,
        name: &str,
        args: &[String],
        default_prefix: &str,
        operation: SequenceTransform,
        apply: impl Fn(&mut FitsImage) -> io::Result<()>,
        log: &mut impl FnMut(Message),
    ) -> io::Result<()> {
        let mtf = operation == SequenceTransform::Mtf;
        let mut prefix = default_prefix;
        for arg in args {
            if let Some(value) = arg.strip_prefix("-prefix=") {
                if value.is_empty() {
                    return Err(invalid(if mtf {
                        format!("Missing argument to {arg}, aborting.")
                    } else {
                        "invalid cosmetic output prefix".into()
                    }));
                }
                if !mtf && (value.contains(['/', '\\', '\'', '\r', '\n', ':']) || value == "." || value == "..") {
                    return Err(invalid("invalid cosmetic output prefix"));
                }
                prefix = value;
            } else if !mtf {
                return Err(invalid(format!("unknown cosmetic option '{arg}'")));
            }
        }
        let path = input_sequence(self.directory.join(name), &self.fits_ext, log);
        let sequence = Sequence::open(&path)?;
        let selected: Vec<_> = sequence.frames().iter().enumerate()
            .filter_map(|(i, frame)| frame.included().then_some(i)).collect();
        if selected.is_empty() {
            return Err(invalid(if mtf {
                "No image selected for processing, aborting"
            } else {
                "No images selected for cosmetic correction"
            }));
        }
        let mut input = SequenceInput::open(&path, &sequence)?;
        let source_directory = path.parent().unwrap_or_else(|| Path::new("."));
        let sequence_name = Path::new(sequence.name()).file_name()
            .and_then(|value| value.to_str()).ok_or_else(|| invalid("invalid sequence name"))?;
        let output = source_directory.join(format!("{prefix}{sequence_name}"));
        let directory = output.parent().unwrap_or(source_directory);
        let name = output.file_name().and_then(|value| value.to_str())
            .ok_or_else(|| invalid("invalid output sequence name"))?;
        let prefix = name.strip_suffix(sequence_name).unwrap();
        let descriptor = directory.join(format!("{name}.seq"));
        if !mtf && descriptor.exists() {
            return Err(io::Error::new(io::ErrorKind::AlreadyExists, "output sequence already exists"));
        }
        let ext = self.fits_ext.trim_start_matches('.');
        let mut written = Vec::new();
        let result = (|| {
            let first = input.frame(selected[0])?;
            let shape = (first.width(), first.height(), first.channels(), first.bitpix());
            let mut temporary = match sequence.kind() {
                Kind::FitsSequence | Kind::Ser => Some(tempfile::NamedTempFile::new_in(directory)?),
                _ => None,
            };
            let mut fits_writer = if sequence.kind() == Kind::FitsSequence {
                Some(FitSeqWriter::create(temporary.as_ref().unwrap().path())?)
            } else { None };
            let mut ser_writer = if sequence.kind() == Kind::Ser {
                Some(SerWriter::create(temporary.as_ref().unwrap().path())?)
            } else { None };
            let mut first = Some(first);
            for &index in &selected {
                let mut image = match first.take() {
                    Some(image) => image,
                    None => input.frame(index)?,
                };
                if (image.width(), image.height(), image.channels(), image.bitpix()) != shape {
                    return Err(invalid("sequence frames must have equal dimensions, channels and bit depth"));
                }
                apply(&mut image)?;
                if let Some(writer) = &mut fits_writer {
                    writer.write_frame(&image)?;
                } else if let Some(writer) = &mut ser_writer {
                    writer.write_frame(&image)?;
                } else {
                    let target = directory.join(format!("{prefix}{}.{ext}", sequence.regular_stem(index)?));
                    image.save_processed_image(&target, mtf)?;
                    if !mtf { written.push(target); }
                }
            }
            let derived = if let Some(writer) = fits_writer {
                writer.finish()?;
                let target = directory.join(format!("{name}.{ext}"));
                if mtf {
                    temporary.take().unwrap().persist(&target).map_err(|e| e.error)?;
                } else {
                    temporary.take().unwrap().persist_noclobber(&target).map_err(|e| e.error)?;
                }
                if !mtf { written.push(target); }
                Sequence::for_fitseq(&name, selected.len(), shape.2)?
            } else if let Some(writer) = ser_writer {
                writer.finish()?;
                let target = directory.join(format!("{name}.ser"));
                if mtf {
                    temporary.take().unwrap().persist(&target).map_err(|e| e.error)?;
                } else {
                    temporary.take().unwrap().persist_noclobber(&target).map_err(|e| e.error)?;
                }
                if !mtf { written.push(target); }
                Sequence::for_ser(&name, selected.len() as u32, shape.2)?
            } else {
                let mut derived = sequence.regular_with_prefix(prefix, shape.2)?;
                derived.retain_registered(&selected);
                derived
            };
            derived.save(&descriptor, mtf)?;
            Ok(())
        })();
        if result.is_err() && !mtf {
            for target in written {
                let _ = fs::remove_file(target);
            }
        }
        result?;
        if mtf {
            log(Message::Log("Sequence processing succeeded."));
        } else {
            log(Message::Log(&format!("Cosmetic correction applied to {} frame(s).", selected.len())));
        }
        Ok(())
    }

    pub(super) fn stack_all(&mut self, args: &[String], log: &mut impl FnMut(Message)) -> io::Result<()> {
        log(Message::Log("Looking for sequences in current working directory..."));
        let mut raw = Vec::new();
        let mut messages = Vec::new();
        crate::sequence::check_sequences(&self.directory, &self.fits_ext,
            &mut |text| raw.push(text.to_owned()), &mut |text| messages.push(text.to_owned()))?;
        for line in &raw { log(Message::Raw(line)); }
        for line in &messages { log(Message::Log(line)); }
        let mut paths = fs::read_dir(&self.directory)?
            .map(|entry| entry.map(|entry| entry.path()))
            .collect::<io::Result<Vec<_>>>()?;
        paths.retain(|path| path.is_file() && path.extension().is_some_and(|ext| ext == "seq"));
        paths.sort();
        log(Message::Log("Starting stacking of found sequences..."));
        let mut count = 0;
        for path in paths {
            let name = path.file_name().unwrap().to_string_lossy();
            match self.stack(&name, args, &mut *log) {
                Ok(()) => count += 1,
                Err(error) => log(Message::Log(&format!("Could not stack sequence {name}: {error}"))),
            }
        }
        log(Message::Log(&format!("Stacked {count} sequences successfully.")));
        Ok(())
    }
}
