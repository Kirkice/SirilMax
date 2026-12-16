// SPDX-License-Identifier: GPL-3.0-or-later

//! Multi-extension FITS sequence (FITSEQ / FITS cube) reader and writer matching
//! Siril 0.99.11 `src/io/fits_sequence.c`.

use crate::fits::FitsImage;
use std::{
    fs::File,
    io::{self, BufReader, BufWriter, Seek, SeekFrom, Write},
    path::Path,
};

const BLOCK: u64 = 2880;

/// Reader for a multi-extension FITS sequence file.
pub struct FitSeq {
    file: BufReader<File>,
    hdu_offsets: Vec<u64>,
    width: u32,
    height: u32,
    channels: usize,
    bitpix: i32,
}

impl FitSeq {
    pub fn open(path: impl AsRef<Path>) -> io::Result<Self> {
        let file = File::open(path)?;
        let len = file.metadata()?.len();
        let mut reader = BufReader::new(file);
        let mut hdu_offsets = Vec::new();
        let mut ref_params: Option<(u32, u32, usize, i32)> = None;
        let mut offset = 0_u64;

        while offset + BLOCK <= len {
            reader.seek(SeekFrom::Start(offset))?;
            let Ok(hdu) = crate::fits::peek_hdu_header(&mut reader) else {
                break;
            };
            let header_end = offset + hdu.header_bytes;
            let data_end = header_end + hdu.data_bytes;
            if data_end > len {
                break;
            }
            if hdu.is_image && hdu.naxis > 0 {
                let params = (hdu.width, hdu.height, hdu.channels, hdu.bitpix);
                if let Some(expected) = ref_params {
                    if params != expected {
                        break;
                    }
                } else {
                    ref_params = Some(params);
                }
                hdu_offsets.push(offset);
            }
            offset = data_end;
        }

        let Some((width, height, channels, bitpix)) = ref_params else {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "FITS sequence contains no image HDUs",
            ));
        };
        if hdu_offsets.is_empty() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "FITS sequence contains no frames",
            ));
        }

        Ok(Self {
            file: reader,
            hdu_offsets,
            width,
            height,
            channels,
            bitpix,
        })
    }

    pub fn frame_count(&self) -> usize {
        self.hdu_offsets.len()
    }

    pub fn width(&self) -> u32 {
        self.width
    }

    pub fn height(&self) -> u32 {
        self.height
    }

    pub fn channels(&self) -> usize {
        self.channels
    }

    pub fn bitpix(&self) -> i32 {
        self.bitpix
    }

    pub fn read_frame(&mut self, index: usize) -> io::Result<FitsImage> {
        let &offset = self.hdu_offsets.get(index).ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidInput,
                "FITS sequence frame index out of range",
            )
        })?;
        self.file.seek(SeekFrom::Start(offset))?;
        FitsImage::read_hdu(&mut self.file, index > 0)
    }
}

/// Streaming writer for a multi-extension FITS sequence file.
pub struct FitSeqWriter {
    writer: BufWriter<File>,
    frames_written: usize,
}

impl FitSeqWriter {
    pub fn create(path: impl AsRef<Path>) -> io::Result<Self> {
        let file = File::create(path)?;
        Ok(Self {
            writer: BufWriter::new(file),
            frames_written: 0,
        })
    }

    pub fn write_frame(&mut self, image: &FitsImage) -> io::Result<()> {
        let is_extension = self.frames_written > 0;
        image.write_hdu(&mut self.writer, is_extension)?;
        self.frames_written += 1;
        Ok(())
    }

    pub fn finish(mut self) -> io::Result<usize> {
        if self.frames_written == 0 {
            // CFITSIO leaves an END-only block when every queued frame failed.
            let mut empty = [b' '; BLOCK as usize];
            empty[..3].copy_from_slice(b"END");
            self.writer.write_all(&empty)?;
        }
        self.writer.flush()?;
        Ok(self.frames_written)
    }
}

/// Resolve the `.fit` / `.fits` / `.fts` backing file for a FITSEQ `.seq` descriptor.
pub(crate) fn fitseq_path(seq_path: &Path, name: &str) -> io::Result<std::path::PathBuf> {
    let dir = seq_path.parent().unwrap_or_else(|| Path::new("."));
    let direct = dir.join(name);
    if direct.is_file() {
        return Ok(direct);
    }
    for ext in ["fit", "fits", "fts", "FIT", "FITS", "FTS"] {
        let candidate = dir.join(format!("{name}.{ext}"));
        if candidate.is_file() {
            return Ok(candidate);
        }
        let stem_candidate = seq_path.with_extension(ext);
        if stem_candidate.is_file() {
            return Ok(stem_candidate);
        }
    }
    Err(io::Error::new(
        io::ErrorKind::NotFound,
        format!("FITS sequence backing file not found for '{name}'"),
    ))
}
