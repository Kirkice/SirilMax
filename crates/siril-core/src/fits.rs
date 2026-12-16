// SPDX-License-Identifier: GPL-3.0-or-later

//! Reader and writer for uncompressed primary FITS images. Samples remain in FITS order
//! (bottom row first), with planes stored consecutively.

mod denoise;
mod ops;
#[path = "crop_wcs.rs"]
mod crop_wcs;
pub use ops::ImageOp;

use std::{
    collections::BTreeMap,
    fs::File,
    io::{self, BufReader, Read, Seek, Write},
    path::Path,
};

const BLOCK: usize = 2880;
const MAX_HEADER_BLOCKS: usize = 256;
pub(crate) const MAX_SAMPLES: usize = 64 * 1024 * 1024;
pub(crate) struct HduInfo {
    pub is_image: bool,
    pub width: u32,
    pub height: u32,
    pub channels: usize,
    pub bitpix: i32,
    pub header_bytes: u64,
    pub data_bytes: u64,
    pub naxis: u8,
}

pub(crate) fn peek_hdu_header(mut reader: impl Read + Seek) -> io::Result<HduInfo> {
    let start = reader.stream_position()?;
    let (header, _) = read_header_inner(&mut reader, true)?;
    let end = reader.stream_position()?;
    let naxis: u8 = header.get("NAXIS").and_then(|v| v.parse().ok()).unwrap_or(0);
    let channels = match naxis {
        2 => 1,
        3 => header.get("NAXIS3").and_then(|v| v.parse().ok()).unwrap_or(1),
        _ => 1,
    };
    let width = header.get("NAXIS1").and_then(|v| v.parse().ok()).unwrap_or(0);
    let height = header.get("NAXIS2").and_then(|v| v.parse().ok()).unwrap_or(0);
    let bitpix: i32 = header.get("BITPIX").and_then(|v| v.parse().ok()).unwrap_or(0);
    let count: u64 = header.get("NAXIS1").and_then(|v| v.parse::<u64>().ok()).unwrap_or(0)
        * header.get("NAXIS2").and_then(|v| v.parse::<u64>().ok()).unwrap_or(0)
        * if naxis > 2 {
            header.get("NAXIS3").and_then(|v| v.parse::<u64>().ok()).unwrap_or(1)
        } else {
            1
        };
    let data_bytes = count * (bitpix.unsigned_abs() as u64 / 8);
    let is_image = header.contains_key("SIMPLE") || header.contains_key("XTENSION");
    Ok(HduInfo {
        is_image,
        width,
        height,
        channels,
        bitpix,
        header_bytes: end - start,
        data_bytes: data_bytes.next_multiple_of(BLOCK as u64),
        naxis,
    })
}

#[derive(Debug, Clone)]
pub struct FitsImage {
    width: u32,
    height: u32,
    channels: usize,
    bitpix: i32,
    header: BTreeMap<String, String>,
    cards: Vec<[u8; 80]>,
    scale: f64,
    zero: f64,
    blank: Option<f64>,
    has_extensions: bool,
    samples: Vec<f64>,
    min_max: (f64, f64),
}



impl FitsImage {
    pub fn open(path: impl AsRef<Path>) -> io::Result<Self> {
        let file = File::open(path)?;
        let length = file.metadata()?.len();
        let mut image = Self::read(BufReader::new(file))?;
        let header = (image.cards.len() * 80).next_multiple_of(BLOCK);
        let payload = (image.samples.len() * (image.bitpix.unsigned_abs() as usize / 8))
            .next_multiple_of(BLOCK);
        image.has_extensions = length > (header + payload) as u64;
        Ok(image)
    }

    pub fn samples(&self) -> &[f64] {
        &self.samples
    }

    pub fn samples_mut(&mut self) -> &mut [f64] {
        &mut self.samples
    }
    pub fn resize_with_samples(&mut self, width: u32, height: u32, samples: Vec<f64>) {
        self.width = width;
        self.height = height;
        self.samples = samples;
        let w_str = width.to_string();
        let h_str = height.to_string();
        self.set_card("NAXIS1", &w_str, &w_str);
        self.set_card("NAXIS2", &h_str, &h_str);
        self.refresh_range();
    }



    pub fn read(mut reader: impl Read) -> io::Result<Self> {
        Self::read_hdu(&mut reader, false)
    }

    pub(crate) fn read_hdu(mut reader: impl Read, allow_extension: bool) -> io::Result<Self> {
        let (header, cards) = read_header_inner(&mut reader, allow_extension)?;
        if !allow_extension {
            if header.get("SIMPLE").map(String::as_str) != Some("T") {
                return Err(invalid(
                    "not a standard FITS primary HDU (SIMPLE must be T)",
                ));
            }
        } else {
            let is_primary = header.get("SIMPLE").map(String::as_str) == Some("T");
            let is_image_ext = header
                .get("XTENSION")
                .is_some_and(|v| v.trim().eq_ignore_ascii_case("IMAGE"));
            if !is_primary && !is_image_ext {
                return Err(invalid("expected FITS primary or IMAGE extension HDU"));
            }
        }
        if header.get("GROUPS").is_some_and(|value| value == "T") {
            return Err(unsupported("FITS random groups are not supported"));
        }
        let axes: u8 = required(&header, "NAXIS")?;
        let channels = match axes {
            2 => 1,
            3 => match required::<usize>(&header, "NAXIS3")? {
                channels @ (1 | 3) => channels,
                _ => {
                    return Err(unsupported(
                        "only mono and three-plane RGB images are supported",
                    ));
                }
            },
            _ => {
                return Err(unsupported(
                    "expected a 2D image or RGB cube in the primary HDU",
                ));
            }
        };
        let (width, height): (u32, u32) =
            (required(&header, "NAXIS1")?, required(&header, "NAXIS2")?);
        let count = (width as usize)
            .checked_mul(height as usize)
            .and_then(|n| n.checked_mul(channels))
            .filter(|&n| n > 0 && n <= MAX_SAMPLES)
            .ok_or_else(|| {
                invalid("zero dimensions or image exceeds the current 64 Mi sample limit")
            })?;
        let bitpix: i32 = required(&header, "BITPIX")?;
        let bytes = match bitpix {
            8 => 1,
            16 => 2,
            32 | -32 => 4,
            -64 => 8,
            _ => return Err(unsupported(format!("unsupported BITPIX={bitpix}"))),
        };
        let scale = number(&header, "BSCALE")?.unwrap_or(1.0);
        let zero = number(&header, "BZERO")?.unwrap_or(0.0);
        let blank = if bitpix > 0 && header.contains_key("BLANK") {
            Some(required::<i32>(&header, "BLANK")? as f64)
        } else {
            None
        };
        if scale == 0.0 {
            return Err(invalid("BSCALE must not be zero"));
        }
        let mut scratch = [0; 32768];
        let mut samples = Vec::new();
        let (mut min, mut max) = (f64::INFINITY, f64::NEG_INFINITY);
        while samples.len() < count {
            let batch = (count - samples.len()).min(scratch.len() / bytes);
            let data = &mut scratch[..batch * bytes];
            reader.read_exact(data)?;
            samples.try_reserve(batch).map_err(io::Error::other)?;
            for raw in data.chunks_exact(bytes) {
                let value = match bitpix {
                    8 => f64::from(raw[0]),
                    16 => f64::from(i16::from_be_bytes([raw[0], raw[1]])),
                    32 => f64::from(i32::from_be_bytes(raw.try_into().unwrap())),
                    -32 => f64::from(f32::from_be_bytes(raw.try_into().unwrap())),
                    -64 => f64::from_be_bytes(raw.try_into().unwrap()),
                    _ => unreachable!(),
                };
                let value = if blank == Some(value) {
                    f64::NAN
                } else {
                    physical(value, scale, zero)
                };
                if value.is_finite() {
                    min = min.min(value);
                    max = max.max(value);
                }
                samples.push(value);
            }
        }
        let min_max = if min.is_finite() {
            (min, max)
        } else {
            (0.0, 0.0)
        };
        Ok(Self {
            width,
            height,
            channels,
            bitpix,
            header,
            cards,
            scale,
            zero,
            blank,
            has_extensions: false,
            samples,
            min_max,
        })
    }

    /// Write the decoded primary HDU with the input BITPIX and scaling.
    /// Removes stale checksums and rejects files with extension data.
    pub fn write(&self, writer: impl Write) -> io::Result<()> {
        self.write_pixels(writer, false, false)
    }

    pub(crate) fn write_hdu(&self, writer: impl Write, as_extension: bool) -> io::Result<()> {
        self.write_pixels(writer, false, as_extension)
    }

    fn write_pixels(
        &self,
        mut writer: impl Write,
        scale_byte: bool,
        as_extension: bool,
    ) -> io::Result<()> {
        if self.has_extensions && !as_extension {
            return Err(unsupported(
                "saving FITS with extension HDUs is not yet supported",
            ));
        }
        let mut header_bytes = 0;
        let mut inserted_ext_meta = false;
        let has_pcount = self.header.contains_key("PCOUNT");
        let has_gcount = self.header.contains_key("GCOUNT");
        for card in &self.cards {
            if matches!(&card[..8], b"CHECKSUM" | b"DATASUM ") {
                continue;
            }
            if as_extension && &card[..8] == b"SIMPLE  " {
                let ext = make_card("XTENSION", "'IMAGE   '");
                writer.write_all(&ext)?;
                header_bytes += 80;
                continue;
            }
            if !as_extension && &card[..8] == b"XTENSION" {
                writer.write_all(&make_card("SIMPLE", "T"))?;
                header_bytes += 80;
                continue;
            }
            if !as_extension && self.header.contains_key("XTENSION")
                && matches!(&card[..8], b"PCOUNT  " | b"GCOUNT  ")
            {
                continue;
            }
            if as_extension && !inserted_ext_meta && &card[..3] == b"END" {
                if !has_pcount {
                    writer.write_all(&make_card("PCOUNT", "0"))?;
                    header_bytes += 80;
                }
                if !has_gcount {
                    writer.write_all(&make_card("GCOUNT", "1"))?;
                    header_bytes += 80;
                }
                inserted_ext_meta = true;
            }
            if &card[..8] == b"END     "
                && self.keyword("BAYERPAT").is_some_and(|pattern| !pattern.is_empty())
            {
                for key in ["XBAYROFF", "YBAYROFF"] {
                    if !self.header.contains_key(key) {
                        writer.write_all(&make_card(key, "0"))?;
                        header_bytes += 80;
                    }
                }
            }
            writer.write_all(card)?;
            header_bytes += 80;
        }
        pad(&mut writer, header_bytes, b' ')?;

        let mut buffer = [0; BLOCK];
        let len = self.bitpix.unsigned_abs() as usize / 8;
        let mut used = 0;
        for &sample in &self.samples {
            let sample = if scale_byte {
                ((sample / 65535.) * 255.).trunc()
            } else {
                sample
            };
            let mut raw = if self.scale == 1.0 && self.zero == 0.0 {
                sample
            } else {
                (sample - self.zero) / self.scale
            };
            if self.bitpix > 0 {
                raw = if sample.is_nan() {
                    self.blank
                        .ok_or_else(|| invalid("undefined integer pixel without BLANK"))?
                } else {
                    raw.round()
                };
            } else if self.bitpix == -32 {
                raw = f64::from(raw as f32);
            }
            if sample.is_finite()
                && (self.blank == Some(raw) || physical(raw, self.scale, self.zero) != sample)
            {
                return Err(unsupported(
                    "pixel cannot be stored at the source BITPIX and scaling",
                ));
            }
            let out = &mut buffer[used..used + len];
            match self.bitpix {
                8 if (0.0..=255.0).contains(&raw) => out[0] = raw as u8,
                16 if (f64::from(i16::MIN)..=f64::from(i16::MAX)).contains(&raw) => {
                    out.copy_from_slice(&(raw as i16).to_be_bytes());
                }
                32 if (f64::from(i32::MIN)..=f64::from(i32::MAX)).contains(&raw) => {
                    out.copy_from_slice(&(raw as i32).to_be_bytes());
                }
                -32 => out.copy_from_slice(&(raw as f32).to_be_bytes()),
                -64 => out.copy_from_slice(&raw.to_be_bytes()),
                _ => return Err(invalid("pixel is outside the source BITPIX range")),
            }
            used += len;
            if used == BLOCK {
                writer.write_all(&buffer)?;
                used = 0;
            }
        }
        writer.write_all(&buffer[..used])?;
        pad(&mut writer, used, 0)
    }

    pub fn save(&self, path: impl AsRef<Path>, overwrite: bool) -> io::Result<()> {
        crate::output::write_atomic(path.as_ref(), overwrite, |writer| self.write(writer))
    }

    /// In Siril, a BYTE image is processed in a WORD buffer. If processing
    /// exceeds 255, FITS export rescales the entire buffer (conv_to_BYTE).
    /// Do not quantize the live image or change the lossless writer.
    pub fn save_processed_image(&self, path: impl AsRef<Path>, overwrite: bool) -> io::Result<()> {
        let scale_byte = self.bitpix == 8 && self.min_max.1 > 255. && self.unscaled_integer();
        crate::output::write_atomic(path.as_ref(), overwrite, |writer| {
            self.write_pixels(writer, scale_byte, false)
        })
    }

    pub(crate) fn from_unsigned(
        width: u32,
        height: u32,
        channels: usize,
        eight_bit: bool,
        samples: Vec<f64>,
        metadata: &[(&str, &str)],
    ) -> Self {
        let bitpix = if eight_bit { 8 } else { 16 };
        let zero = if eight_bit { 0.0 } else { 32768.0 };
        let mut cards = vec![
            make_card("SIMPLE", "T"),
            make_card("BITPIX", &bitpix.to_string()),
            make_card("NAXIS", if channels == 1 { "2" } else { "3" }),
            make_card("NAXIS1", &width.to_string()),
            make_card("NAXIS2", &height.to_string()),
        ];
        if channels == 3 {
            cards.push(make_card("NAXIS3", "3"));
        }
        if !eight_bit {
            cards.push(make_card("BSCALE", "1"));
            cards.push(make_card("BZERO", "32768"));
        }
        let mut header = BTreeMap::new();
        for &(key, value) in metadata.iter().filter(|(_, value)| !value.is_empty()) {
            let value: String = value
                .chars()
                .take(32)
                .map(|c| {
                    if c.is_ascii_graphic() || c == ' ' {
                        c
                    } else {
                        '?'
                    }
                })
                .collect();
            cards.push(make_card(key, &format!("'{}'", value.replace('\'', "''"))));
            header.insert(key.to_owned(), value);
        }
        let mut end = [b' '; 80];
        end[..3].copy_from_slice(b"END");
        cards.push(end);
        let min_max = samples
            .iter()
            .fold((f64::INFINITY, f64::NEG_INFINITY), |(lo, hi), &sample| {
                (lo.min(sample), hi.max(sample))
            });
        Self {
            width,
            height,
            channels,
            bitpix,
            header,
            cards,
            scale: 1.0,
            zero,
            blank: None,
            has_extensions: false,
            samples,
            min_max,
        }
    }

    pub(crate) fn from_signed_short(
        width: u32,
        height: u32,
        channels: usize,
        samples: Vec<f64>,
    ) -> Self {
        let mut image = Self::from_unsigned(width, height, channels, false, samples, &[]);
        image.zero = 0.0;
        image.set_card("BZERO", "0", "0");
        image
    }

    pub(crate) fn unscaled_integer(&self) -> bool {
        self.scale == 1.0
            && match self.bitpix {
                8 => self.zero == 0.0,
                16 => self.zero == 0.0 || self.zero == 32768.0,
                _ => false,
            }
    }

    pub(crate) fn signed_short(&self) -> bool {
        self.bitpix == 16 && self.zero == 0.0
    }

    pub(crate) fn unscaled_float(&self) -> bool {
        self.bitpix == -32 && self.scale == 1.0 && self.zero == 0.0
    }

    pub(crate) fn processed_image(
        &self,
        bitpix: i32,
        samples: Vec<f64>,
        exposure: Option<f64>,
    ) -> Self {
        self.processed_layout(
            (self.width, self.height, self.channels),
            bitpix,
            samples,
            exposure,
        )
    }

    pub(crate) fn processed_layout(
        &self,
        (width, height, channels): (u32, u32, usize),
        bitpix: i32,
        samples: Vec<f64>,
        exposure: Option<f64>,
    ) -> Self {
        let zero = if bitpix == 16 { 32768.0 } else { 0.0 };
        let mut cards = vec![
            make_card("SIMPLE", "T"),
            make_card("BITPIX", &bitpix.to_string()),
            make_card("NAXIS", if channels == 1 { "2" } else { "3" }),
            make_card("NAXIS1", &width.to_string()),
            make_card("NAXIS2", &height.to_string()),
        ];
        if channels == 3 {
            cards.push(make_card("NAXIS3", "3"));
        }
        if bitpix == 16 {
            cards.push(make_card("BSCALE", "1"));
            cards.push(make_card("BZERO", "32768"));
        }
        let mut header = BTreeMap::new();
        for &card in &self.cards {
            let key = std::str::from_utf8(&card[..8])
                .unwrap_or_default()
                .trim_end();
            if matches!(
                key,
                "SIMPLE"
                    | "BITPIX"
                    | "NAXIS"
                    | "NAXIS1"
                    | "NAXIS2"
                    | "NAXIS3"
                    | "BSCALE"
                    | "BZERO"
                    | "BLANK"
                    | "CHECKSUM"
                    | "DATASUM"
                    | "END"
                    | "PROGRAM"
                    | "MIPS-LO"
                    | "MIPS-HI"
                    | "CWHITE"
                    | "CBLACK"
                    | "DATAMIN"
                    | "DATAMAX"
            ) || (exposure.is_some() && matches!(key, "EXPTIME" | "EXPOSURE"))
            {
                continue;
            }
            if let Some(value) = self.header.get(key) {
                header.insert(key.to_owned(), value.clone());
            }
            cards.push(card);
        }
        cards.push(make_card("PROGRAM", "'Siril Max'"));
        header.insert("PROGRAM".into(), "Siril Max".into());
        if let Some(exposure) = exposure.filter(|value| value.is_finite() && *value > 0.0) {
            let value = format!("{exposure:.14E}");
            cards.push(make_card("EXPTIME", &value));
            header.insert("EXPTIME".into(), value);
        }
        let mut end = [b' '; 80];
        end[..3].copy_from_slice(b"END");
        cards.push(end);
        let min_max = samples
            .iter()
            .copied()
            .filter(|n| n.is_finite())
            .fold(None, |range: Option<(f64, f64)>, n| {
                Some(range.map_or((n, n), |(lo, hi)| (lo.min(n), hi.max(n))))
            })
            .unwrap_or((0.0, 0.0));
        Self {
            width,
            height,
            channels,
            bitpix,
            header,
            cards,
            scale: 1.0,
            zero,
            blank: None,
            has_extensions: false,
            samples,
            min_max,
        }
    }

    // Pixel operations from Siril src/core/siril.c (team free-astro).
    pub(crate) fn offset_pixels(&mut self, level: i32) -> io::Result<()> {
        let max = self.pixel_command_max()?;
        let offset = level.clamp(-max, max) as f32;
        if offset != 0.0 {
            let float = self.unscaled_float();
            let scaled = if float { offset / 65535.0 } else { offset };
            let limit = if float { 1.0 } else { max as f32 };
            for p in &mut self.samples {
                *p = f64::from((*p as f32 + scaled).clamp(0.0, limit));
            }
            self.refresh_range();
        }
        Ok(())
    }

    pub(crate) fn replace_zero_pixels(&mut self, level: i64) -> io::Result<()> {
        let max = self.pixel_command_max()?;
        if !(0..=i64::from(max)).contains(&level) {
            return Err(invalid(format!(
                "replacement value is out of range (0 - {max})"
            )));
        }
        let float = self.unscaled_float();
        let value = if float {
            f64::from(level as f32 / 65535.0)
        } else {
            level as f64
        };
        for p in &mut self.samples {
            if *p == 0.0 || (float && *p < 0.0) {
                *p = value;
            }
        }
        self.refresh_range();
        Ok(())
    }

    pub(crate) fn fill_pixels(&mut self, level: i64, area: Option<[u32; 4]>) -> io::Result<()> {
        let max = self.pixel_command_max()?;
        let [x, y, w, h] = area.unwrap_or([0, 0, self.width, self.height]);
        if x.checked_add(w).is_none_or(|r| r > self.width)
            || y.checked_add(h).is_none_or(|b| b > self.height)
        {
            return Err(invalid("Wrong parameters."));
        }
        let limit = i64::from(max);
        let value = if self.unscaled_float() {
            f64::from(level as f32 * (1.0_f32 / 65535.0))
        } else {
            if !(0..=limit).contains(&level) {
                return Err(invalid(format!(
                    "Fill value must be in the range [0,{max}]"
                )));
            }
            level as f64
        };
        let stride = self.width as usize;
        let start = (self.height - y - h) as usize;
        for plane in self.samples.chunks_exact_mut(stride * self.height as usize) {
            for row in start..start + h as usize {
                let from = row * stride + x as usize;
                plane[from..from + w as usize].fill(value);
            }
        }
        self.refresh_range();
        Ok(())
    }

    fn pixel_command_max(&self) -> io::Result<i32> {
        if self.has_extensions
            || self.blank.is_some()
            || !(self.unscaled_float() || (self.unscaled_integer() && !self.signed_short()))
        {
            return Err(unsupported(
                "pixel operation requires unsigned 8/16-bit or unscaled float FITS",
            ));
        }
        Ok(if self.bitpix == 8 { 255 } else { 65535 })
    }

    /// Test-only constructor for images whose samples are already decoded.
    #[cfg(test)]
    pub(crate) fn with_samples(
        bitpix: i32,
        width: u32,
        height: u32,
        channels: usize,
        samples: Vec<f64>,
    ) -> Self {
        let mut image = Self {
            width,
            height,
            channels,
            bitpix,
            header: BTreeMap::new(),
            cards: Vec::new(),
            scale: 1.0,
            zero: 0.0,
            blank: None,
            has_extensions: false,
            min_max: (0.0, 0.0),
            samples,
        };
        image.refresh_range();
        image
    }

    pub(crate) fn refresh_range(&mut self) {
        self.min_max = self
            .samples
            .iter()
            .copied()
            .filter(|p| p.is_finite())
            .fold(None, |range: Option<(f64, f64)>, p| {
                Some(range.map_or((p, p), |(lo, hi)| (lo.min(p), hi.max(p))))
            })
            .unwrap_or((0.0, 0.0));
    }

    /// In-place pixel permutations follow Siril's FITS (bottom-up) axes.
    pub(crate) fn flip_axes(&mut self, x: bool, y: bool) -> io::Result<()> {
        self.check_geometry()?;
        let (width, height) = (self.width as usize, self.height as usize);
        for plane in self.samples.chunks_exact_mut(width * height) {
            if x && y {
                plane.reverse();
            } else if x {
                plane.chunks_exact_mut(width).for_each(<[_]>::reverse);
            } else if y {
                for row in 0..height / 2 {
                    let opposite = height - row - 1;
                    let (before, after) = plane.split_at_mut(opposite * width);
                    before[row * width..(row + 1) * width].swap_with_slice(&mut after[..width]);
                }
            }
        }
        Ok(())
    }

    pub(crate) fn crop_top_left(&mut self, x: u32, y: u32, w: u32, h: u32) -> io::Result<()> {
        if w == 0 || h == 0 {
            return Err(invalid("Crop: width and height must be greater than 0."));
        }
        let right = x.checked_add(w).filter(|&v| v <= self.width);
        let bottom = y.checked_add(h).filter(|&v| v <= self.height);
        let (Some(right), Some(bottom)) = (right, bottom) else {
            return Err(invalid(format!(
                "Crop: width and height, respectively, must be less than {} and {}.",
                self.width, self.height
            )));
        };
        // Cropping is a lossless storage operation, including HDR float samples.
        // Keep the stricter WCS/range guard on mirrors and rotations.
        if self.has_extensions
            || self.blank.is_some()
            || !(self.unscaled_float() || self.unscaled_integer() && !self.signed_short())
        {
            return Err(unsupported(
                "crop requires unsigned 8/16-bit or unscaled 32-bit FITS",
            ));
        }
        let wcs = crop_wcs::CropWcs::read(self);
        let old_stride = self.width as usize;
        let first_row = (self.height - bottom) as usize;
        let plane_len = old_stride * self.height as usize;
        let mut to = 0;
        for layer in 0..self.channels {
            for row in first_row..first_row + h as usize {
                let from = layer * plane_len + row * old_stride;
                self.samples
                    .copy_within(from + x as usize..from + right as usize, to);
                to += w as usize;
            }
        }
        self.samples.truncate(to);
        let shift = [f64::from(x), f64::from(self.height) - f64::from(h) - f64::from(y) - 1.0];
        self.width = w;
        self.height = h;
        for (key, size) in [("NAXIS1", w), ("NAXIS2", h)] {
            let size = size.to_string();
            self.set_card(key, &size, &size);
        }
        self.refresh_range();
        wcs.write_cropped(self, shift);
        crop_wcs::crop_cutoffs(self);
        self.set_card("PROGRAM", "Siril Max", "'Siril Max'");
        Ok(())
    }

    /// Reset CLI single-image display levels, without changing sequence-frame
    /// cutoffs. Native process_save takes these from zero-initialized UI layers
    /// whose initialization callbacks are disabled in script/headless mode.
    pub(crate) fn clear_display_cutoffs(&mut self) {
        let cutoffs = [
            "MIPS-HI", "MIPS-LO", "MIPS-FHI", "MIPS-FLO",
            "CWHITE", "CBLACK", "DATAMAX", "DATAMIN",
        ];
        self.header.retain(|key, _| !cutoffs.contains(&key.as_str()));
        self.cards.retain(|card| {
            !cutoffs.contains(&std::str::from_utf8(&card[..8]).unwrap_or_default().trim_end())
        });
    }

    fn check_geometry(&self) -> io::Result<()> {
        if self.has_extensions
            || self
                .header
                .keys()
                .any(|key| key.starts_with("CTYPE") || key.starts_with("CRPIX"))
        {
            return Err(unsupported(
                "geometry with extension HDUs or WCS is not yet supported",
            ));
        }
        if !(self.unscaled_integer() && !self.signed_short() && self.blank.is_none()
            || self.unscaled_float()
                && (self.min_max.1 <= 1.0
                    || self
                        .keyword("PROGRAM")
                        .is_some_and(|p| p.to_ascii_lowercase().starts_with("siril"))))
        {
            return Err(unsupported(
                "geometry requires unsigned 8/16-bit or normalized 32-bit FITS",
            ));
        }
        if self.bitpix == 8 && self.min_max.1 > 255.0 {
            return Err(unsupported("geometry requires unscaled 8-bit FITS"));
        }
        Ok(())
    }

    pub(crate) fn set_card(&mut self, key: &str, value: &str, encoded: &str) {
        self.header.insert(key.to_owned(), value.to_owned());
        let card = make_card(key, encoded);
        if let Some(existing) = self
            .cards
            .iter_mut()
            .find(|card| std::str::from_utf8(&card[..8]).is_ok_and(|field| field.trim_end() == key))
        {
            *existing = card;
        } else {
            self.cards.insert(self.cards.len() - 1, card);
        }
    }

    pub(crate) fn remove_bayer(&mut self) {
        let bayer = ["BAYERPAT", "XBAYROFF", "YBAYROFF"];
        self.header.retain(|key, _| !bayer.contains(&key.as_str()));
        self.cards.retain(|card| {
            !std::str::from_utf8(&card[..8]).is_ok_and(|key| bayer.contains(&key.trim_end()))
        });
    }

    pub(crate) fn scale_pixel_size(&mut self, factor: f32) {
        for key in ["XPIXSZ", "YPIXSZ"] {
            if let Some(value) = self
                .keyword(key)
                .and_then(|value| value.parse::<f32>().ok())
            {
                let encoded = (value * factor).to_string();
                self.set_card(key, &encoded, &encoded);
            }
        }
    }

    pub(crate) fn remove_wcs(&mut self) {
        fn wcs(key: &str) -> bool {
            matches!(
                key,
                "WCSAXES"
                    | "RADESYS"
                    | "RADECSYS"
                    | "EQUINOX"
                    | "LONPOLE"
                    | "LATPOLE"
                    | "A_ORDER"
                    | "B_ORDER"
                    | "AP_ORDER"
                    | "BP_ORDER"
            ) || ["CRPIX", "CRVAL", "CTYPE", "CUNIT", "CDELT", "CROTA"]
                .iter()
                .any(|p| key.starts_with(p))
                || ["CD", "PC", "PV", "PS"]
                    .iter()
                    .any(|p| key.strip_prefix(p).is_some_and(|s| s.contains('_')))
                || ["A_", "B_", "AP_", "BP_"]
                    .iter()
                    .any(|p| key.strip_prefix(p).is_some_and(|s| s.contains('_')))
        }
        self.header.retain(|key, _| !wcs(key));
        self.cards.retain(|card| {
            !wcs(std::str::from_utf8(&card[..8])
                .unwrap_or_default()
                .trim_end())
        });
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
    pub fn min_max(&self) -> (f64, f64) {
        self.min_max
    }
    pub fn keyword(&self, key: &str) -> Option<&str> {
        self.header.get(key).map(String::as_str)
    }
    pub fn display_cutoffs(&self) -> (f64, f64) {
        match (
            number(&self.header, "MIPS-LO"),
            number(&self.header, "MIPS-HI"),
        ) {
            (Ok(Some(lo)), Ok(Some(hi))) if lo < hi && (hi - lo).is_finite() => (lo, hi),
            _ => self.min_max,
        }
    }
    pub fn plane(&self, channel: usize) -> Option<&[f64]> {
        if channel >= self.channels {
            return None;
        }
        let size = self.width as usize * self.height as usize;
        Some(&self.samples[channel * size..(channel + 1) * size])
    }
    pub(crate) fn plane_mut(&mut self, channel: usize) -> Option<&mut [f64]> {
        if channel >= self.channels {
            return None;
        }
        let size = self.width as usize * self.height as usize;
        Some(&mut self.samples[channel * size..(channel + 1) * size])
    }
}

fn make_card(key: &str, value: &str) -> [u8; 80] {
    let mut card = [b' '; 80];
    let text = format!("{key:<8}= {value:>20}");
    card[..text.len()].copy_from_slice(text.as_bytes());
    card
}

fn physical(value: f64, scale: f64, zero: f64) -> f64 {
    let value = if scale == 1.0 { value } else { value * scale };
    if zero == 0.0 { value } else { value + zero }
}

fn pad(writer: &mut impl Write, bytes: usize, byte: u8) -> io::Result<()> {
    let count = (BLOCK - bytes % BLOCK) % BLOCK;
    writer.write_all(&[byte; BLOCK][..count])
}

type Header = (BTreeMap<String, String>, Vec<[u8; 80]>);

fn read_header_inner(reader: &mut impl Read, allow_extension: bool) -> io::Result<Header> {
    let mut block = [0; BLOCK];
    let mut header = BTreeMap::new();
    let mut cards = Vec::new();
    for index in 0..MAX_HEADER_BLOCKS {
        reader.read_exact(&mut block)?;
        if index == 0 {
            let is_primary = block.starts_with(b"SIMPLE  = ");
            let is_ext = allow_extension && block.starts_with(b"XTENSION= ");
            if !is_primary && !is_ext {
                return Err(invalid("missing FITS SIMPLE first card"));
            }
        }
        for card in block.chunks_exact(80) {
            cards.push(card.try_into().unwrap());
            let key = std::str::from_utf8(&card[..8]).map_err(invalid)?.trim_end();
            if key == "END" {
                return Ok((header, cards));
            }
            if key.is_empty() || &card[8..10] != b"= " {
                continue;
            }
            // Lossy decode of optional metadata allows FITS from cameras that use non-ASCII labels.
            let value = String::from_utf8_lossy(&card[10..]);
            header
                .entry(key.to_owned())
                .or_insert_with(|| card_value(&value));
        }
    }
    Err(invalid("missing END in the first 256 FITS header blocks"))
}

fn card_value(raw: &str) -> String {
    let raw = raw.trim_start();
    let Some(quoted) = raw.strip_prefix('\'') else {
        return raw.split('/').next().unwrap_or("").trim_end().to_owned();
    };
    let mut chars = quoted.chars().peekable();
    let mut value = String::new();
    while let Some(character) = chars.next() {
        if character == '\'' {
            if chars.peek() != Some(&'\'') {
                break;
            }
            chars.next();
        }
        value.push(character);
    }
    value.trim_end().to_owned()
}

fn required<T: std::str::FromStr>(header: &BTreeMap<String, String>, key: &str) -> io::Result<T> {
    header
        .get(key)
        .and_then(|value| value.parse().ok())
        .ok_or_else(|| invalid(format!("missing or invalid FITS {key}")))
}

fn number(header: &BTreeMap<String, String>, key: &str) -> io::Result<Option<f64>> {
    header
        .get(key)
        .map(|value| {
            value
                .replace(['D', 'd'], "E")
                .parse::<f64>()
                .ok()
                .filter(|n| n.is_finite())
                .ok_or_else(|| invalid(format!("invalid FITS {key}")))
        })
        .transpose()
}

fn invalid(error: impl std::fmt::Display) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, error.to_string())
}
fn unsupported(error: impl std::fmt::Display) -> io::Error {
    io::Error::new(io::ErrorKind::Unsupported, error.to_string())
}
