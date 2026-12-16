// SPDX-License-Identifier: GPL-3.0-or-later
// Header and frame data translated from Siril src/io/ser.c and ser.h,
// Copyright (C) 2005-2011 Francois Meyer; Copyright (C) 2012-2021 team free-astro.
// See docs/SIRIL-AUTHORS.txt.

use crate::fits::{FitsImage, MAX_SAMPLES};
use std::{
    fs::{File, OpenOptions},
    io::{self, BufReader, BufWriter, Read, Seek, SeekFrom, Write},
    path::{Path, PathBuf},
};

const HEADER: u64 = 178;

/// SER writer creating 8-bit or 16-bit mono/CFA/RGB `.ser` sequence files matching
/// Siril 0.99.11 `src/io/ser.c`.
pub struct SerWriter {
    path: PathBuf,
    writer: BufWriter<File>,
    width: u32,
    height: u32,
    color: u32,
    little_endian: bool,
    bit_depth: u32,
    channels: usize,
    frame_count: u32,
    observer: [u8; 40],
    instrument: [u8; 40],
    telescope: [u8; 40],
    date: u64,
    date_utc: u64,
    timestamps: Vec<u64>,
    initialized: bool,
}

impl SerWriter {
    pub fn create(path: impl AsRef<Path>) -> io::Result<Self> {
        let path = path.as_ref().to_path_buf();
        let file = OpenOptions::new()
            .create(true)
            .truncate(true)
            .read(true)
            .write(true)
            .open(&path)?;
        let mut writer = BufWriter::new(file);
        writer.write_all(&[0u8; HEADER as usize])?;
        Ok(Self {
            path,
            writer,
            width: 0,
            height: 0,
            color: 0,
            // Match Siril: `SER_LITTLE_ENDIAN` is stored as 0 in the header.
            little_endian: true,
            bit_depth: 16,
            channels: 0,
            frame_count: 0,
            observer: [0; 40],
            instrument: [0; 40],
            telescope: [0; 40],
            date: 0,
            date_utc: 0,
            timestamps: Vec::new(),
            initialized: false,
        })
    }

    pub fn write_frame(&mut self, image: &FitsImage) -> io::Result<()> {
        if image.bitpix() < 0 {
            return Err(invalid("Writing a 32-bit image to SER files is not supported."));
        }
        if !self.initialized {
            self.width = image.width();
            self.height = image.height();
            self.channels = image.channels();
            if self.channels == 3 {
                self.color = 100; // SER_RGB
            } else if self.channels == 1 {
                self.color = match image.keyword("BAYERPAT").map(|s| s.trim()) {
                    Some("RGGB") => 8,
                    Some("GRBG") => 9,
                    Some("GBRG") => 10,
                    Some("BGGR") => 11,
                    _ => 0,
                };
            } else {
                return Err(invalid("SER supports only 1 or 3 channels"));
            }
            self.bit_depth = if image.bitpix() == 8 { 8 } else { 16 };
            copy_fixed(&mut self.observer, image.keyword("OBSERVER"));
            copy_fixed(&mut self.instrument, image.keyword("INSTRUME"));
            if image.keyword("INSTRUME").is_some_and(|s| !s.is_empty()) {
                copy_fixed(&mut self.telescope, image.keyword("TELESCOP"));
            }
            self.initialized = true;
        } else if image.width() != self.width
            || image.height() != self.height
            || image.channels() != self.channels
        {
            return Err(invalid("Trying to add an image of different size in a SER"));
        }

        let width = self.width as usize;
        let height = self.height as usize;
        let channels = self.channels;
        let eight_bit = self.bit_depth <= 8;

        // SER stores scanlines top-to-bottom while Siril/FITS stores bottom-to-top.
        let planes: Vec<&[f64]> = (0..channels)
            .map(|c| image.plane(c).ok_or_else(|| invalid("missing image plane")))
            .collect::<io::Result<Vec<_>>>()?;
        if eight_bit {
            let mut row = vec![0u8; width * channels];
            for y in (0..height).rev() {
                for x in 0..width {
                    for (c, plane) in planes.iter().enumerate() {
                        let v = plane[y * width + x];
                        row[x * channels + c] = v.round().clamp(0.0, 255.0) as u8;
                    }
                }
                self.writer.write_all(&row)?;
            }
        } else {
            let mut row = vec![0u8; width * channels * 2];
            for y in (0..height).rev() {
                for x in 0..width {
                    for (c, plane) in planes.iter().enumerate() {
                        let v = plane[y * width + x];
                        let u = v.round().clamp(0.0, 65535.0) as u16;
                        let bytes = if self.little_endian {
                            u.to_le_bytes()
                        } else {
                            u.to_be_bytes()
                        };
                        let idx = (x * channels + c) * 2;
                        row[idx] = bytes[0];
                        row[idx + 1] = bytes[1];
                    }
                }
                self.writer.write_all(&row)?;
            }
        }
        self.frame_count += 1;
        Ok(())
    }

    pub fn finish(mut self) -> io::Result<u32> {
        if self.frame_count == 0 {
            drop(self.writer);
            let _ = std::fs::remove_file(&self.path);
            return Err(invalid("The SER sequence is being created with no image in it."));
        }
        if !self.timestamps.is_empty() {
            for &ts in &self.timestamps {
                self.writer.write_all(&ts.to_le_bytes())?;
            }
        }
        self.writer.flush()?;
        self.writer.seek(SeekFrom::Start(0))?;
        let mut header = [0u8; HEADER as usize];
        header[..14].copy_from_slice(b"LUCAM-RECORDER");
        // lu_id = 0 at 14..18
        header[18..22].copy_from_slice(&self.color.to_le_bytes());
        let endian_flag: u32 = if self.little_endian { 0 } else { 1 };
        header[22..26].copy_from_slice(&endian_flag.to_le_bytes());
        header[26..30].copy_from_slice(&self.width.to_le_bytes());
        header[30..34].copy_from_slice(&self.height.to_le_bytes());
        header[34..38].copy_from_slice(&self.bit_depth.to_le_bytes());
        header[38..42].copy_from_slice(&self.frame_count.to_le_bytes());
        header[42..82].copy_from_slice(&self.observer);
        header[82..122].copy_from_slice(&self.instrument);
        header[122..162].copy_from_slice(&self.telescope);
        header[162..170].copy_from_slice(&self.date.to_le_bytes());
        header[170..178].copy_from_slice(&self.date_utc.to_le_bytes());
        self.writer.write_all(&header)?;
        self.writer.flush()?;
        Ok(self.frame_count)
    }
}

fn copy_fixed(dst: &mut [u8; 40], src: Option<&str>) {
    dst.fill(0);
    if let Some(s) = src {
        let bytes = s.as_bytes();
        let n = bytes.len().min(40);
        dst[..n].copy_from_slice(&bytes[..n]);
    }
}

pub struct Ser<R> {
    reader: R,
    width: u32,
    height: u32,
    color: u32,
    little_endian: bool,
    bit_depth: u32,
    frame_count: u32,
    frame_bytes: u64,
    has_timestamps: bool,
    observer: String,
    instrument: String,
    telescope: String,
}

impl Ser<BufReader<File>> {
    pub fn open(path: impl AsRef<Path>) -> io::Result<Self> {
        Self::read(BufReader::new(File::open(path)?))
    }
}

impl<R: Read + Seek> Ser<R> {
    pub fn read(mut reader: R) -> io::Result<Self> {
        let length = reader.seek(SeekFrom::End(0))?;
        reader.rewind()?;
        let mut header = [0; HEADER as usize];
        reader.read_exact(&mut header)?;
        if &header[..14] != b"LUCAM-RECORDER" {
            return Err(invalid("invalid SER file identifier"));
        }
        let word =
            |offset: usize| u32::from_le_bytes(header[offset..offset + 4].try_into().unwrap());
        let color = word(18);
        let channels = match color {
            100 | 101 => 3,
            0 | 8..=11 | 16..=19 => 1,
            _ => return Err(invalid("unknown SER color ID")),
        };
        // Match Siril and early SER writers: the stored LittleEndian flag has inverted meaning.
        let little_endian = match word(22) {
            0 => true,
            1 => false,
            _ => return Err(invalid("invalid SER endian flag")),
        };
        let (width, height, bit_depth) = (word(26), word(30), word(34));
        if !(1..=16).contains(&bit_depth) {
            return Err(invalid("invalid SER bit depth"));
        }
        let samples = u64::from(width)
            .checked_mul(u64::from(height))
            .and_then(|count| count.checked_mul(channels))
            .filter(|&count| count > 0 && count <= MAX_SAMPLES as u64)
            .ok_or_else(|| invalid("invalid SER frame dimensions"))?;
        let frame_bytes = samples * if bit_depth <= 8 { 1 } else { 2 };
        let declared = word(38);
        // Recover missing frame count for incomplete captures without modifying the file.
        let frame_count = if declared == 0 {
            u32::try_from((length - HEADER) / frame_bytes)
                .map_err(|_| invalid("too many SER frames"))?
        } else {
            declared
        };
        let end = HEADER + frame_bytes * u64::from(frame_count);
        if frame_count == 0 || length < end {
            return Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "missing SER frame data",
            ));
        }
        let field = |start: usize| {
            let bytes = &header[start..start + 40];
            String::from_utf8_lossy(bytes.split(|&byte| byte == 0).next().unwrap())
                .trim_end()
                .to_owned()
        };
        Ok(Self {
            reader,
            width,
            height,
            color,
            little_endian,
            bit_depth,
            frame_count,
            frame_bytes,
            has_timestamps: length - end >= 8 * u64::from(frame_count),
            observer: field(42),
            instrument: field(82),
            telescope: field(122),
        })
    }

    pub fn frame_count(&self) -> u32 {
        self.frame_count
    }
    pub fn channels(&self) -> usize {
        if matches!(self.color, 100 | 101) {
            3
        } else {
            1
        }
    }
    pub(crate) fn is_cfa(&self) -> bool {
        matches!(self.color, 8..=11)
    }


    /// Returns the original little-endian SER timestamp in .NET ticks.
    pub fn timestamp(&mut self, index: u32) -> io::Result<Option<u64>> {
        self.check_index(index)?;
        if !self.has_timestamps {
            return Ok(None);
        }
        let offset = HEADER + self.frame_bytes * u64::from(self.frame_count) + u64::from(index) * 8;
        let mut bytes = [0; 8];
        self.reader.seek(SeekFrom::Start(offset))?;
        self.reader.read_exact(&mut bytes)?;
        Ok(Some(u64::from_le_bytes(bytes)))
    }

    pub fn frame(&mut self, index: u32) -> io::Result<FitsImage> {
        self.check_index(index)?;
        let offset = HEADER + self.frame_bytes * u64::from(index);
        self.reader.seek(SeekFrom::Start(offset))?;
        let eight_bit = self.bit_depth <= 8;
        let bytes_per_sample = if eight_bit { 1 } else { 2 };
        let channels = self.channels();
        let (width, height) = (self.width as usize, self.height as usize);
        let plane = width * height;
        let len = plane * channels;
        let mut samples = Vec::new();
        samples.try_reserve_exact(len).map_err(io::Error::other)?;
        samples.resize(len, 0.0);
        let scanline_len = width * channels * bytes_per_sample;
        let mut scanline = Vec::new();
        scanline
            .try_reserve_exact(scanline_len)
            .map_err(io::Error::other)?;
        scanline.resize(scanline_len, 0);
        for y in (0..height).rev() {
            self.reader.read_exact(&mut scanline)?;
            for (i, bytes) in scanline.chunks_exact(bytes_per_sample).enumerate() {
                let input_channel = i % channels;
                let output_channel = if self.color == 101 {
                    2 - input_channel
                } else {
                    input_channel
                };
                let value = if eight_bit {
                    u16::from(bytes[0])
                } else if self.little_endian {
                    u16::from_le_bytes([bytes[0], bytes[1]])
                } else {
                    u16::from_be_bytes([bytes[0], bytes[1]])
                };
                samples[output_channel * plane + y * width + i / channels] = f64::from(value);
            }
        }
        let bayer = match self.color {
            8 => "RGGB",
            9 => "GRBG",
            10 => "GBRG",
            11 => "BGGR",
            _ => "",
        };
        let metadata = [
            ("OBSERVER", self.observer.as_str()),
            ("INSTRUME", self.instrument.as_str()),
            ("TELESCOP", self.telescope.as_str()),
            ("BAYERPAT", bayer),
            ("ROWORDER", if bayer.is_empty() { "" } else { "BOTTOM-UP" }),
        ];
        Ok(FitsImage::from_unsigned(
            self.width,
            self.height,
            channels,
            eight_bit,
            samples,
            &metadata,
        ))
    }

    fn check_index(&self, index: u32) -> io::Result<()> {
        if index >= self.frame_count {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "SER frame index out of bounds",
            ));
        }
        Ok(())
    }
}

fn invalid(message: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}
