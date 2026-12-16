// SPDX-License-Identifier: GPL-3.0-or-later
// The .seq layout and frame naming are ported from Siril's src/io/seqfile.c
// and src/io/sequence.c. Copyright (C) 2005-2011 Francois Meyer;
// Copyright (C) 2012-2021 team free-astro. See docs/SIRIL-AUTHORS.txt.

use std::{
    fs::File,
    io::{self, Read, Write},
    path::{Path, PathBuf},
};

const MAX_DESCRIPTOR: u64 = 32 * 1024 * 1024;
const MAX_FRAMES: usize = 1_000_000;
const FITS_EXTENSIONS: [&str; 3] = ["fit", "fits", "fts"];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Regular,
    Ser,
    Film,
    FitsSequence,
}

#[derive(Debug, Clone)]
pub struct Sequence {
    name: String,
    start: i32,
    width: usize,
    reference: Option<usize>,
    version: Option<i32>,
    layers: Option<i32>,
    kind: Kind,
    frames: Vec<Frame>,
    // Preserve the rest until their corresponding algorithms are ported.
    records: Vec<Record>,
}

#[derive(Debug, Clone)]
enum Record {
    Header,
    Frame(usize),
    Other(String),
}

// seqfile.c writes statistics with %lg (six significant digits). Keeping
// additional digits changes the coefficients of the next stacking command.
fn seq_stat_number(value: f64) -> String {
    fn trim_fraction(s: &str) -> &str {
        if s.contains('.') {
            s.trim_end_matches('0').trim_end_matches('.')
        } else {
            s
        }
    }
    if !value.is_finite() {
        return "-999999".to_owned();
    }
    let scientific = format!("{value:.5e}");
    let (mantissa, exponent) = scientific.split_once('e').unwrap();
    let exponent: i32 = exponent.parse().unwrap();
    if !(-4..6).contains(&exponent) {
        format!("{}e{exponent:+03}", trim_fraction(mantissa))
    } else {
        let fixed = format!("{value:.places$}", places = (5 - exponent) as usize);
        trim_fraction(&fixed).to_owned()
    }
}

// Unlike normalization's missing-value formatter, native statistics preserve
// nonfinite values, including the negative NaN produced by float variance.
fn seq_statistics_number(value: f64) -> String {
    if value.is_nan() {
        if value.is_sign_negative() { "-nan" } else { "nan" }.to_owned()
    } else if value.is_infinite() {
        if value.is_sign_negative() { "-inf" } else { "inf" }.to_owned()
    } else {
        seq_stat_number(value)
    }
}

// Numeric channels precede the CFA backup, as in writeseqfile().
fn statistics_key(key: &str) -> Option<(u8, usize)> {
    let (channel, index) = key.strip_prefix('M')?.split_once('-')?;
    let channel = match channel.as_bytes() {
        [digit @ b'0'..=b'9'] => digit - b'0',
        b"*" => 10,
        _ => return None,
    };
    Some((channel, index.parse().ok()?))
}

fn statistics_record_key(record: &Record) -> Option<(u8, usize)> {
    let Record::Other(line) = record else {
        return None;
    };
    statistics_key(line.split_ascii_whitespace().next()?)
}

fn statistics_count(value: &str) -> Option<usize> {
    match value {
        "-1" => Some(usize::MAX),
        _ => value.parse().ok(),
    }
}

#[derive(Debug, Clone)]
pub struct Frame {
    number: i32,
    included: bool,
    legacy_data: Vec<String>,
}

impl Frame {
    pub fn number(&self) -> i32 {
        self.number
    }
    pub fn included(&self) -> bool {
        self.included
    }
}

impl Sequence {
    pub fn open(path: impl AsRef<Path>) -> io::Result<Self> {
        let path = path.as_ref();
        if path
            .extension()
            .is_some_and(|e| e.eq_ignore_ascii_case("ser"))
        {
            return Self::open_ser(path);
        }
        let mut text = String::new();
        File::open(path)?
            .take(MAX_DESCRIPTOR + 1)
            .read_to_string(&mut text)?;
        Self::parse(&text)
    }

    /// Open a `.ser` file directly as a `Sequence` (matching Siril's auto-creation
    /// of sequence metadata when referencing `name` or `name.ser` without a `.seq` file).
    pub fn open_ser(path: impl AsRef<Path>) -> io::Result<Self> {
        let path = path.as_ref();
        let ser = crate::ser::Ser::open(path)?;
        let stem = path
            .file_stem()
            .and_then(|s| s.to_str())
            .ok_or_else(|| invalid("invalid SER file name"))?;
        Self::for_ser(stem, ser.frame_count(), ser.channels())
    }

    pub fn parse(text: &str) -> io::Result<Self> {
        if text.len() as u64 > MAX_DESCRIPTOR {
            return Err(invalid("sequence descriptor is too large"));
        }
        let mut seq = Self {
            name: String::new(),
            start: 0,
            width: 0,
            reference: None,
            version: None,
            layers: None,
            kind: Kind::Regular,
            frames: Vec::new(),
            records: Vec::new(),
        };
        let mut frame_count = None;
        let mut type_seen = false;
        for (line_no, line) in text.trim_start_matches('\u{feff}').lines().enumerate() {
            let line_error = || invalid(format!("invalid sequence record on line {}", line_no + 1));
            match line.split_ascii_whitespace().next() {
                Some("S") => {
                    if frame_count.is_some() {
                        return Err(line_error());
                    }
                    let (name, tail) = split_name(line.trim_ascii_start()[1..].trim_ascii_start())
                        .ok_or_else(line_error)?;
                    let mut fields = tail.split_ascii_whitespace();
                    seq.name = name.to_owned();
                    seq.start = read_field(&mut fields).ok_or_else(line_error)?;
                    let count = read_field::<usize>(&mut fields)
                        .filter(|n| (1..=MAX_FRAMES).contains(n))
                        .ok_or_else(line_error)?;
                    let _declared_included: usize =
                        read_field(&mut fields).ok_or_else(line_error)?;
                    seq.width = read_field::<usize>(&mut fields)
                        .filter(|&n| n <= 32)
                        .ok_or_else(line_error)?;
                    let reference: i32 = read_field(&mut fields).ok_or_else(line_error)?;
                    seq.reference = match reference {
                        -1 => None,
                        i if i >= 0 && (i as usize) < count => Some(i as usize),
                        _ => return Err(line_error()),
                    };
                    seq.version = fields
                        .next()
                        .map(str::parse)
                        .transpose()
                        .map_err(|_| line_error())?;
                    if fields.next().is_some() {
                        return Err(line_error());
                    }
                    frame_count = Some(count);
                    seq.records.push(Record::Header);
                }
                Some("I") => {
                    if frame_count.is_none_or(|count| seq.frames.len() >= count) {
                        return Err(line_error());
                    }
                    let mut fields = line.split_ascii_whitespace().skip(1);
                    let number = read_field(&mut fields).ok_or_else(line_error)?;
                    let included = match fields.next() {
                        Some("0") => false,
                        Some("1") => true,
                        _ => return Err(line_error()),
                    };
                    let legacy_data: Vec<_> = fields.map(str::to_owned).collect();
                    if !legacy_data.is_empty()
                        && (legacy_data.len() != 10
                            || legacy_data.iter().any(|s| s.parse::<f64>().is_err()))
                    {
                        return Err(line_error());
                    }
                    seq.records.push(Record::Frame(seq.frames.len()));
                    seq.frames.push(Frame {
                        number,
                        included,
                        legacy_data,
                    });
                }
                record => {
                    match record {
                        Some("L") => {
                            if seq.layers.is_some() {
                                return Err(line_error());
                            }
                            seq.layers = Some(
                                read_field::<i32>(&mut line.split_ascii_whitespace().skip(1))
                                    .filter(|n| matches!(n, -1 | 0 | 1 | 3))
                                    .ok_or_else(line_error)?,
                            );
                        }
                        Some("TS" | "TA" | "TF") => {
                            if type_seen {
                                return Err(line_error());
                            }
                            seq.kind = match record.unwrap() {
                                "TS" => Kind::Ser,
                                "TA" => Kind::Film,
                                _ => Kind::FitsSequence,
                            };
                            type_seen = true;
                        }
                        _ => {}
                    }
                    seq.records.push(Record::Other(line.to_owned()));
                }
            }
        }
        if frame_count != Some(seq.frames.len()) {
            return Err(invalid("sequence header does not match the frame records"));
        }
        Ok(seq)
    }

    pub fn for_fitseq(name: &str, count: usize, layers: usize) -> io::Result<Self> {
        if name.is_empty()
            || name.contains(['\'', '\r', '\n'])
            || !(1..=MAX_FRAMES).contains(&count)
        {
            return Err(invalid("invalid FITS sequence name or frame count"));
        }
        let mut records = vec![
            Record::Header,
            Record::Other("TF".into()),
            Record::Other(format!("L {layers}")),
        ];
        records.extend((0..count).map(Record::Frame));
        Ok(Self {
            name: name.to_owned(),
            start: 0,
            width: 0,
            reference: None,
            version: Some(3),
            layers: Some(layers as i32),
            kind: Kind::FitsSequence,
            records,
            frames: (0..count)
                .map(|number| Frame {
                    number: number as i32,
                    included: true,
                    legacy_data: Vec::new(),
                })
                .collect(),
        })
    }

    pub fn for_ser(name: &str, count: u32, layers: usize) -> io::Result<Self> {
        if name.is_empty()
            || name.contains(['\'', '\r', '\n'])
            || !(1..=MAX_FRAMES).contains(&(count as usize))
        {
            return Err(invalid("invalid SER sequence name or frame count"));
        }
        let mut records = vec![
            Record::Header,
            Record::Other("TS".into()),
            Record::Other(format!("L {layers}")),
        ];
        records.extend((0..count as usize).map(Record::Frame));
        Ok(Self {
            name: name.to_owned(),
            start: 0,
            width: 0,
            reference: None,
            version: Some(3),
            layers: Some(layers as i32),
            kind: Kind::Ser,
            records,
            frames: (0..count)
                .map(|number| Frame {
                    number: number as i32,
                    included: true,
                    legacy_data: Vec::new(),
                })
                .collect(),
        })
    }

    pub fn name(&self) -> &str {
        &self.name
    }
    pub fn kind(&self) -> Kind {
        self.kind
    }
    pub fn frames(&self) -> &[Frame] {
        &self.frames
    }
    pub fn reference(&self) -> Option<usize> {
        self.reference
    }
    pub fn layers(&self) -> Option<i32> {
        self.layers
    }
    pub fn included_count(&self) -> usize {
        self.frames.iter().filter(|frame| frame.included).count()
    }
    /// Read the translation columns of the chosen Siril registration layer.
    /// Missing layers are equivalent to zero shifts. Ignore Bayer backup rows
    /// except when using the undemosaiced CFA channel.
    pub fn integer_shifts(&self, layer: char) -> io::Result<Vec<(i32, i32)>> {
        let mut scale = 1.0f32;
        let mut shifts = Vec::new();
        for record in &self.records {
            let Record::Other(record) = record else {
                continue;
            };
            let mut fields = record.split_ascii_whitespace();
            match fields.next().map(str::as_bytes) {
                Some(b"U") => {
                    let value: f64 = read_field(&mut fields)
                        .filter(|value: &f64| value.is_finite() && *value > 0.0)
                        .ok_or_else(|| invalid("invalid sequence stacking scale"))?;
                    scale = value as f32;
                }
                Some([b'R', key]) if char::from(*key) == layer => {
                    let x: f32 = read_field(&mut fields)
                        .filter(|v: &f32| v.is_finite())
                        .ok_or_else(|| invalid("invalid X registration shift"))?;
                    let y: f32 = read_field(&mut fields)
                        .filter(|v: &f32| v.is_finite())
                        .ok_or_else(|| invalid("invalid Y registration shift"))?;
                    shifts.push((x, y));
                    if shifts.len() > self.frames.len() {
                        return Err(invalid("too many registration rows"));
                    }
                }
                _ => {}
            }
        }
        if shifts.is_empty() {
            return Ok(vec![(0, 0); self.frames.len()]);
        }
        // The old reader zero-initializes the registration array.
        shifts.resize(self.frames.len(), (0.0, 0.0));
        shifts
            .into_iter()
            .map(|(x, y)| {
                let (x, y) = (x * scale, y * scale);
                if !x.is_finite() || !y.is_finite() {
                    return Err(invalid("scaled registration shift is not finite"));
                }
                Ok((x.round() as i32, y.round() as i32))
            })
            .collect()
    }

    pub(crate) fn upscale_at_stacking(&self) -> f64 {
        for record in &self.records {
            let Record::Other(record) = record else {
                continue;
            };
            let mut fields = record.split_ascii_whitespace();
            if fields.next() == Some("U") {
                if let Some(value) =
                    read_field::<f64>(&mut fields).filter(|v| v.is_finite() && *v > 0.0)
                {
                    return value;
                }
            }
        }
        1.0
    }

    pub(crate) fn set_upscale_at_stacking(&mut self, scale: f64) {
        self.records.retain(|record| {
            !matches!(
                record,
                Record::Other(line) if line.split_ascii_whitespace().next() == Some("U")
            )
        });
        if (scale - 1.0).abs() > 1e-6 {
            let formatted = if (scale - scale.round()).abs() < 1e-6 {
                format!("U {}", scale.round() as i64)
            } else {
                format!("U {scale}")
            };
            self.records.push(Record::Other(formatted));
        }
    }

    pub(crate) fn replace_dft_layer(
        &mut self,
        layer: char,
        channels: usize,
        rows: &[(i32, i32, f64)],
    ) -> io::Result<()> {
        let rows = rows
            .iter()
            .map(|&(x, y, q)| [f64::from(x), f64::from(y), 0.0, 0.0, 0.0, q])
            .collect::<Vec<_>>();
        self.replace_registration_layer(layer, channels, &rows)
    }

    pub(crate) fn replace_registration_layer(
        &mut self,
        layer: char,
        channels: usize,
        rows: &[[f64; 6]],
    ) -> io::Result<()> {
        let tag = format!("R{layer}");
        if rows.len() != self.frames.len() {
            return Err(invalid("registration row count mismatch"));
        }
        let mut legacy_other_layer = false;
        self.records.retain(|record| match record {
            Record::Other(line) => match line.split_ascii_whitespace().next() {
                Some("U") => false,
                Some(key) if key == tag => false,
                Some(key) if key.len() == 2 && key.starts_with('R') => {
                    legacy_other_layer = true;
                    true
                }
                _ => true,
            },
            _ => true,
        });
        if legacy_other_layer && self.version.unwrap_or(-1) != 3 {
            return Err(invalid(
                "cannot update a non-v3 descriptor with other registration layers",
            ));
        }
        self.version = Some(3);
        self.initialize_statistics_layout(channels);
        self.records.extend(
            rows.iter()
                .map(|[x, y, fwhm, weighted, roundness, quality]| {
                    Record::Other(format!(
                        "{tag} {x:.6} {y:.6} {fwhm:.9} {weighted:.9} {roundness:.9} {quality:.9}"
                    ))
                }),
        );
        Ok(())
    }

    pub fn first_registration_layer(&self) -> Option<char> {
        self.records
            .iter()
            .filter_map(|record| {
                let Record::Other(record) = record else {
                    return None;
                };
                match record.split_ascii_whitespace().next()?.as_bytes() {
                    b"R*" if self.kind == Kind::Ser && self.layers == Some(1) => Some('*'),
                    [b'R', layer @ b'0'..=b'2'] => Some(char::from(*layer)),
                    _ => None,
                }
            })
            .min()
    }

    pub(crate) fn registration_reference(&self) -> usize {
        if let Some(index) = self.reference {
            return index;
        }
        let mut best = None;
        if self.version == Some(3) {
            for layer in ['0', '1', '2', '*'] {
                let tag = format!("R{layer}");
                let mut rows = self
                    .records
                    .iter()
                    .filter_map(|record| {
                        let Record::Other(line) = record else {
                            return None;
                        };
                        let mut fields = line.split_ascii_whitespace();
                        (fields.next()? == tag).then(|| {
                            (
                                fields
                                    .nth(2)
                                    .and_then(|v| v.parse::<f64>().ok())
                                    .unwrap_or(0.0),
                                fields
                                    .nth(2)
                                    .and_then(|v| v.parse::<f64>().ok())
                                    .unwrap_or(0.0),
                            )
                        })
                    })
                    .peekable();
                let Some(&(fwhm, quality)) = rows.peek() else {
                    continue;
                };
                let use_fwhm = fwhm > 0.0;
                if !use_fwhm && quality <= 0.0 {
                    continue;
                }
                let mut limit = if use_fwhm { 1_000_000.0 } else { 0.0 };
                for (index, ((fwhm, quality), frame)) in rows.zip(&self.frames).enumerate() {
                    if !frame.included {
                        continue;
                    }
                    if use_fwhm && fwhm > 0.0 && fwhm < limit {
                        limit = fwhm;
                        best = Some(index);
                    } else if quality > 0.0 && quality > limit {
                        limit = quality;
                        best = Some(index);
                    }
                }
            }
        }
        best.or_else(|| self.frames.iter().position(Frame::included))
            .unwrap_or(0)
    }

    /// Registration diagnostics in descriptor order: FWHM, weighted FWHM,
    /// roundness and quality. Zero denotes a missing measurement.
    pub(crate) fn registration_metrics(&self, layer: char) -> io::Result<Vec<[f64; 4]>> {
        let mut metrics = Vec::new();
        let tag = format!("R{layer}");
        for record in &self.records {
            let Record::Other(line) = record else {
                continue;
            };
            let mut fields = line.split_ascii_whitespace();
            if fields.next() != Some(tag.as_str()) {
                continue;
            }
            let values = fields
                .map(str::parse::<f64>)
                .collect::<Result<Vec<_>, _>>()
                .map_err(|_| invalid("invalid registration metric"))?;
            let row = match (self.version.unwrap_or(-1), values.as_slice()) {
                (..=0, [_, _, quality]) => [0.0, 0.0, 0.0, *quality],
                (..=0, [_, _, _, _, _, fwhm, quality, ..]) => [*fwhm, 0.0, 0.0, *quality],
                (2, [_, _, fwhm, roundness, quality, ..]) => [*fwhm, 0.0, *roundness, *quality],
                (1 | 3.., [_, _, fwhm, weighted, roundness, quality, ..]) => {
                    [*fwhm, *weighted, *roundness, *quality]
                }
                _ => return Err(invalid("invalid registration metric layout")),
            };
            metrics.push(row.map(|v| if v.is_finite() { v } else { 0.0 }));
            if metrics.len() > self.frames.len() {
                return Err(invalid("too many registration rows"));
            }
        }
        metrics.resize(self.frames.len(), [0.0; 4]);
        Ok(metrics)
    }

    pub(crate) fn set_statistics_layers(&mut self, layers: usize) -> io::Result<()> {
        if !matches!(layers, 1 | 3) {
            return Err(invalid("invalid statistics layer count"));
        }
        self.set_layer_record(layers as i32);
        Ok(())
    }

    /// A newly discovered processed sequence defers channel detection until load.
    pub(crate) fn defer_layer_detection(&mut self) {
        self.set_layer_record(-1);
    }

    fn set_layer_record(&mut self, layers: i32) {
        if self.layers != Some(layers) {
            self.layers = Some(layers);
            if let Some(Record::Other(line)) = self.records.iter_mut().find(|record| {
                matches!(record, Record::Other(line) if line.split_ascii_whitespace().next() == Some("L"))
            }) {
                *line = format!("L {layers}");
            } else {
                let header = self.records.iter()
                    .position(|record| matches!(record, Record::Header)).unwrap();
                self.records.insert(header + 1, Record::Other(format!("L {layers}")));
            }
        }
    }

    /// Fill the layer header after the caller has opened an image. No image
    /// reads or version changes are needed; old registration layouts stay valid.
    fn initialize_statistics_layout(&mut self, channels: usize) {
        if self.layers.is_none_or(|layers| layers <= 0) {
            self.layers = Some(channels as i32);
            self.records.retain(|record| !matches!(record, Record::Other(line) if line.split_ascii_whitespace().next() == Some("L")));
            let header = self
                .records
                .iter()
                .position(|record| matches!(record, Record::Header))
                .unwrap();
            self.records
                .insert(header + 1, Record::Other(format!("L {channels}")));
        }
    }

    pub(crate) fn cached_statistics(
        &self,
        cfa: bool,
        index: usize,
        layer: usize,
        float_image: bool,
    ) -> Option<crate::stats::Stats> {
        use crate::stats::{NULL_STATS, Stats};
        let frame = self.frames.get(index)?;
        let mut cached = None;
        // Like the native reader, later M records override earlier records.
        for record in &self.records {
            if statistics_record_key(record) != Some((if cfa { 10 } else { u8::try_from(layer).ok()? }, index)) {
                continue;
            }
            let Record::Other(line) = record else {
                unreachable!();
            };
            let mut fields = line.split_ascii_whitespace().skip(1);
            let total = statistics_count(fields.next()?)?;
            let ngoodpix = statistics_count(fields.next()?)?;
            let mut values = [NULL_STATS; 12];
            for value in &mut values {
                *value = fields.next()?.parse().ok()?;
            }
            cached = Some((total, ngoodpix, values));
        }
        let (total, ngoodpix, values) = cached.or_else(|| {
            if layer != 0 || frame.legacy_data.is_empty() {
                return None;
            }
            let mut values = [NULL_STATS; 12];
            for (value, text) in values.iter_mut().zip(&frame.legacy_data) {
                *value = text.parse().ok()?;
            }
            Some((usize::MAX, usize::MAX, values))
        })?;
        Some(Stats {
            total,
            ngoodpix,
            mean: values[0],
            median: values[1],
            sigma: values[2],
            avg_dev: values[3],
            mad: values[4],
            sqrt_bwmv: values[5],
            min: values[8],
            max: values[9],
            norm_value: values[10],
            bgnoise: values[11],
            float_image,
        })
    }

    pub(crate) fn invalidate_statistics(&mut self, cfa: bool, index: usize, layer: usize) {
        self.records.retain(|record| statistics_record_key(record) != Some((if cfa { 10 } else { layer as u8 }, index)));
        if layer == 0 {
            self.frames[index].legacy_data.clear();
        }
    }

    pub(crate) fn update_statistics(
        &mut self,
        cfa: bool,
        index: usize,
        layer: usize,
        stat: &crate::stats::Stats,
    ) {
        let key = (if cfa { 10 } else { layer as u8 }, index);
        // Location/scale belong to normalization, not seqstat. Retain even their
        // spelling when updating an existing row.
        let previous = self.records.iter().rev().find_map(|record| {
            if statistics_record_key(record) != Some(key) {
                return None;
            }
            let Record::Other(line) = record else {
                unreachable!();
            };
            let mut fields = line.split_ascii_whitespace().skip(9);
            Some((fields.next()?.to_owned(), fields.next()?.to_owned()))
        });
        let (location, scale) = previous.unwrap_or_else(|| {
            if layer == 0 && self.frames[index].legacy_data.len() == 10 {
                let values = &self.frames[index].legacy_data;
                (values[6].clone(), values[7].clone())
            } else {
                ("-999999".to_owned(), "-999999".to_owned())
            }
        });
        let count = |n: usize| {
            if n == usize::MAX { "-1".to_owned() } else { n.to_string() }
        };
        let tag = if cfa { '*' } else { char::from(b'0' + layer as u8) };
        let mut line = format!("M{tag}-{index} {} {}", count(stat.total), count(stat.ngoodpix));
        for value in [
            stat.mean, stat.median, stat.sigma, stat.avg_dev, stat.mad, stat.sqrt_bwmv,
        ] {
            line.push(' ');
            line.push_str(&seq_statistics_number(value));
        }
        line.push(' ');
        line.push_str(&location);
        line.push(' ');
        line.push_str(&scale);
        for value in [stat.min, stat.max, stat.norm_value, stat.bgnoise] {
            line.push(' ');
            line.push_str(&seq_statistics_number(value));
        }
        self.records.retain(|record| statistics_record_key(record) != Some(key));
        let position = self.records.iter().position(|record| {
            statistics_record_key(record).is_some_and(|other| other > key)
        }).unwrap_or(self.records.len());
        self.records.insert(position, Record::Other(line));
        // Imported descriptors need not already be in native numeric order.
        // Leave every non-statistics record in place while ordering M slots.
        let mut previous = None;
        let ordered = self.records.iter().filter_map(statistics_record_key).all(|key| {
            let ordered = previous.is_none_or(|previous| previous <= key);
            previous = Some(key);
            ordered
        });
        if !ordered {
            let mut rows = Vec::new();
            let mut positions = Vec::new();
            for (position, record) in self.records.iter_mut().enumerate() {
                if statistics_record_key(record).is_some() {
                    positions.push(position);
                    rows.push(std::mem::replace(record, Record::Other(String::new())));
                }
            }
            rows.sort_by_key(|record| statistics_record_key(record).unwrap());
            for (position, row) in positions.into_iter().zip(rows) {
                self.records[position] = row;
            }
        }
    }

    pub(crate) fn update_normalization_statistics(
        &mut self,
        cfa: bool,
        rows: &[(usize, usize, crate::normalization::MeasuredStatistics)],
    ) {
        // Replace only the measured records; retain untouched channels and
        // any original comments and registration rows.
        let mut updates = std::collections::BTreeMap::new();
        for &(index, layer, stat) in rows {
            let layer = if cfa {
                '*'
            } else {
                char::from(b'0' + layer as u8)
            };
            let key = format!("M{layer}-{index}");
            let norm = stat.normalization;
            let values = [
                stat.mean,
                stat.median,
                stat.sigma,
                -999999.0,
                stat.mad,
                -999999.0,
                norm.location,
                norm.scale,
                stat.min,
                stat.max,
                stat.range,
                norm.noise,
            ];
            let mut line = format!("{key} {} {}", stat.total, stat.good);
            for value in values {
                line.push(' ');
                line.push_str(&seq_stat_number(value));
            }
            updates.insert(key, line);
        }
        for record in &mut self.records {
            let Record::Other(line) = record else {
                continue;
            };
            if let Some(updated) = line
                .split_ascii_whitespace()
                .next()
                .and_then(|key| updates.remove(key))
            {
                *line = updated;
            }
        }
        self.records
            .extend(updates.into_values().map(Record::Other));
    }

    pub(crate) fn normalization_cache(
        &self,
        cfa: bool,
    ) -> Vec<[Option<crate::normalization::Statistics>; 3]> {
        let mut cache = vec![[None; 3]; self.frames.len()];
        for record in &self.records {
            let Record::Other(line) = record else {
                continue;
            };
            let mut fields = line.split_ascii_whitespace();
            let Some((tag, index)) = fields.next().and_then(|field| field.split_once('-')) else {
                continue;
            };
            let layer = match tag {
                "M*" if cfa => 0,
                "M0" if !cfa => 0,
                "M1" if !cfa => 1,
                "M2" if !cfa => 2,
                _ => continue,
            };
            let Some(row) = index.parse::<usize>().ok().and_then(|i| cache.get_mut(i)) else {
                continue;
            };
            let location = fields.nth(8).and_then(|s| s.parse::<f64>().ok());
            let scale = fields.next().and_then(|s| s.parse::<f64>().ok());
            let noise = fields.nth(3).and_then(|s| s.parse::<f64>().ok());
            if let (Some(location), Some(scale), Some(noise)) = (location, scale, noise)
                && [location, scale, noise]
                    .iter()
                    .all(|n| n.is_finite() && *n != -999999.0)
                && scale >= 0.0
                && noise >= 0.0
            {
                row[layer] = Some(crate::normalization::Statistics {
                    location,
                    scale,
                    noise,
                });
            }
        }
        cache
    }

    pub fn set_reference(&mut self, index: Option<usize>) -> io::Result<()> {
        if index.is_some_and(|index| index >= self.frames.len()) {
            return Err(invalid("reference frame is out of bounds"));
        }
        self.reference = index;
        Ok(())
    }
    pub fn set_included(&mut self, index: usize, included: bool) -> io::Result<()> {
        let frame = self
            .frames
            .get_mut(index)
            .ok_or_else(|| invalid("frame is out of bounds"))?;
        frame.included = included;
        Ok(())
    }

    pub fn write(&self, mut writer: impl Write) -> io::Result<()> {
        for record in &self.records {
            match record {
                Record::Header => {
                    let reference = self.reference.map_or(-1, |i| i as i32);
                    write!(
                        writer,
                        "S '{}' {} {} {} {} {}",
                        self.name,
                        self.start,
                        self.frames.len(),
                        self.included_count(),
                        self.width,
                        reference
                    )?;
                    if let Some(version) = self.version {
                        write!(writer, " {version}")?;
                    }
                    writeln!(writer)?;
                }
                Record::Frame(index) => {
                    let frame = &self.frames[*index];
                    write!(writer, "I {} {}", frame.number, u8::from(frame.included))?;
                    for value in &frame.legacy_data {
                        write!(writer, " {value}")?;
                    }
                    writeln!(writer)?;
                }
                Record::Other(line) => writeln!(writer, "{line}")?,
            }
        }
        Ok(())
    }

    /// Statistics commands use writeseqfile(), rather than the preserving
    /// descriptor writer used by unrelated commands.
    pub(crate) fn save_statistics(&self, path: &Path, overwrite: bool, cfa: bool) -> io::Result<()> {
        crate::output::write_atomic(path, overwrite, |writer| self.write_statistics(writer, cfa))
    }

    fn write_statistics(&self, mut writer: impl Write, cfa: bool) -> io::Result<()> {
        use crate::stats::NULL_STATS;
        // The native reader initializes legacy I statistics before reading the
        // indexed M records. Later M rows replace the same image/channel.
        let mut statistics = std::collections::BTreeMap::new();
        for (index, frame) in self.frames.iter().enumerate() {
            if !frame.legacy_data.is_empty() {
                let mut values = [NULL_STATS; 12];
                for (value, text) in values.iter_mut().zip(&frame.legacy_data) {
                    *value = text.parse::<f64>().map_err(|_| invalid("invalid legacy statistics"))?;
                }
                statistics.insert((if cfa { 10u8 } else { 0u8 }, index), (-1i64, -1i64, values));
            }
        }
        let mut registration: std::collections::BTreeMap<u8, Vec<[f64; 6]>> =
            std::collections::BTreeMap::new();
        let mut upscale = 1.0;
        for record in &self.records {
            let Record::Other(line) = record else {
                continue;
            };
            let mut fields = line.split_ascii_whitespace();
            let Some(key) = fields.next() else {
                continue;
            };
            if let Some((channel, index)) = statistics_key(key) {
                let total: i64 = read_field(&mut fields).ok_or_else(|| invalid("invalid statistics total"))?;
                let good: i64 = read_field(&mut fields).ok_or_else(|| invalid("invalid statistics good count"))?;
                let mut values = [NULL_STATS; 12];
                for value in &mut values {
                    *value = read_field(&mut fields).ok_or_else(|| invalid("invalid statistics value"))?;
                }
                statistics.insert((channel, index), (total, good, values));
            } else if key == "U" {
                upscale = read_field(&mut fields).ok_or_else(|| invalid("invalid stacking scale"))?;
            } else if let [b'R', channel] = key.as_bytes() {
                let channel = match channel {
                    b'0'..=b'9' => channel - b'0',
                    b'*' => 10,
                    _ => continue,
                };
                let values = fields.map(str::parse::<f64>)
                    .collect::<Result<Vec<_>, _>>()
                    .map_err(|_| invalid("invalid registration value"))?;
                // regdata's shifts and shape metrics are floats; quality is a
                // double. Preserve that rounding while upgrading old layouts.
                let f = |value: f64| f64::from(value as f32);
                let row = match (self.version.unwrap_or(-1), values.as_slice()) {
                    (..=0, [x, y, quality]) => [f(*x), f(*y), 0.0, 0.0, 0.0, f(*quality)],
                    (..=0, [x, y, _, _, _, fwhm, quality, ..]) =>
                        [f(*x), f(*y), f(*fwhm), 0.0, 0.0, *quality],
                    (2, [x, y, fwhm, roundness, quality, ..]) =>
                        [f(*x), f(*y), f(*fwhm), 0.0, f(*roundness), *quality],
                    (1 | 3.., [x, y, fwhm, weighted, roundness, quality, ..]) =>
                        [f(*x), f(*y), f(*fwhm), f(*weighted), f(*roundness), *quality],
                    _ => return Err(invalid("invalid registration layout")),
                };
                let rows = registration.entry(channel).or_default();
                if rows.len() >= self.frames.len() {
                    return Err(invalid("too many registration rows"));
                }
                rows.push(row);
            }
        }
        writer.write_all(SEQ_HEADER.as_bytes())?;
        writeln!(writer, "S '{}' {} {} {} {} {} {CURRENT_VERSION}",
            self.name, self.start, self.frames.len(), self.included_count(),
            self.width, self.reference.map_or(-1, |index| index as i32))?;
        match self.kind {
            Kind::Regular => {}
            Kind::Ser => writeln!(writer, "TS")?,
            Kind::Film => writeln!(writer, "TA")?,
            Kind::FitsSequence => writeln!(writer, "TF")?,
        }
        if upscale != 1.0 {
            writeln!(writer, "U {}", seq_stat_number(upscale))?;
        }
        let layers = self.layers.unwrap_or(-1);
        writeln!(writer, "L {layers}")?;
        for frame in &self.frames {
            writeln!(writer, "I {} {}", frame.number, u8::from(frame.included))?;
        }
        let channels = (0..layers.max(0) as u8)
            .map(|channel| if cfa { 10 } else { channel })
            .chain((0..if cfa { 3 } else { 1 }).map(|channel| if cfa { channel } else { 10 }));
        for channel in channels {
            let tag = if channel == 10 { '*' } else { char::from(b'0' + channel) };
            if let Some(rows) = registration.get(&channel) {
                for index in 0..self.frames.len() {
                    let [x, y, fwhm, weighted, roundness, quality] =
                        rows.get(index).copied().unwrap_or([0.0; 6]);
                    writeln!(writer, "R{tag} {x:.6} {y:.6} {} {} {} {}",
                        seq_stat_number(fwhm), seq_stat_number(weighted),
                        seq_stat_number(roundness), seq_stat_number(quality))?;
                }
            }
            for (&(_, index), &(total, good, values)) in
                statistics.range((channel, 0)..=(channel, self.frames.len().saturating_sub(1)))
            {
                write!(writer, "M{tag}-{index} {total} {good}")?;
                for value in values {
                    write!(writer, " {}", seq_statistics_number(value))?;
                }
                writeln!(writer)?;
            }
        }
        Ok(())
    }

    pub(crate) fn regular_with_prefix(&self, prefix: &str, layers: usize) -> io::Result<Self> {
        let name = format!("{prefix}{}", self.name);
        if self.kind != Kind::Regular
            || !sibling_prefix(&name)
            || name.contains(['\'', '\r', '\n'])
        {
            return Err(invalid("invalid prefix or unsupported sequence type"));
        }
        let mut records = vec![Record::Header, Record::Other(format!("L {layers}"))];
        records.extend((0..self.frames.len()).map(Record::Frame));
        Ok(Self {
            name,
            start: self.start,
            width: self.width,
            reference: None,
            version: Some(3),
            layers: Some(layers as i32),
            kind: Kind::Regular,
            records,
            frames: self
                .frames
                .iter()
                .map(|frame| Frame {
                    number: frame.number,
                    included: true,
                    legacy_data: Vec::new(),
                })
                .collect(),
        })
    }

    /// Keep only successfully registered frames, preserving file numbers.
    pub(crate) fn retain_registered(&mut self, keep: &[usize]) {
        self.frames = keep
            .iter()
            .map(|&index| self.frames[index].clone())
            .collect();
        self.start = self.frames[0].number;
        self.reference = None;
        self.records
            .retain(|record| !matches!(record, Record::Frame(_)));
        self.records
            .extend((0..self.frames.len()).map(Record::Frame));
    }

    pub(crate) fn regular_stem(&self, index: usize) -> io::Result<String> {
        if self.kind != Kind::Regular || !sibling_prefix(&self.name) {
            return Err(invalid("invalid regular sequence filename prefix"));
        }
        let frame = self
            .frames
            .get(index)
            .ok_or_else(|| invalid("frame is out of bounds"))?;
        Ok(format!(
            "{}{:0width$}",
            self.name,
            frame.number,
            width = self.width
        ))
    }

    pub fn save(&self, path: impl AsRef<Path>, overwrite: bool) -> io::Result<()> {
        crate::output::write_atomic(path.as_ref(), overwrite, |writer| self.write(writer))
    }

    /// Resolve an image of a regular sequence next to its descriptor.
    /// The preferred extension is tried first; fallbacks are for imported sequences.
    pub fn frame_path(
        &self,
        sequence_path: &Path,
        index: usize,
        preferred_extension: &str,
    ) -> io::Result<PathBuf> {
        if self.kind != Kind::Regular {
            return Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "this sequence uses a container that is not yet supported",
            ));
        }
        let preferred = preferred_extension.trim_start_matches('.');
        if !FITS_EXTENSIONS.contains(&preferred) || !sibling_prefix(&self.name) {
            return Err(invalid(
                "invalid sequence filename prefix or FITS extension",
            ));
        }
        let stem = self.regular_stem(index)?;
        let directory = sequence_path.parent().unwrap_or_else(|| Path::new("."));
        let candidate = directory.join(format!("{stem}.{preferred}"));
        if candidate.is_file() {
            return Ok(candidate);
        }
        for extension in FITS_EXTENSIONS.into_iter().filter(|&ext| ext != preferred) {
            let fallback = directory.join(format!("{stem}.{extension}"));
            if fallback.is_file() {
                return Ok(fallback);
            }
        }
        Err(io::Error::new(
            io::ErrorKind::NotFound,
            format!("sequence frame {} not found", candidate.display()),
        ))
    }
}

fn read_field<'a, T: std::str::FromStr>(fields: &mut impl Iterator<Item = &'a str>) -> Option<T> {
    fields.next()?.parse().ok()
}

/// Splits a frame file name into the sequence base name and its index, the way
/// `get_index_and_basename()` in `sequence.c` does. `fixed` is the zero padding
/// width of the index, and is only non-zero when the index is zero-padded.
pub(crate) fn index_and_basename(file_name: &str, extension: &str) -> Option<(String, u32, usize)> {
    let extension = extension.trim_start_matches('.');
    // `fnlen < strlen(com.pref.ext) + 2` rejects names without a digit.
    if file_name.len() < extension.len() + 2 {
        return None;
    }
    let stem = file_name.strip_suffix(extension)?.strip_suffix('.')?;
    let start = stem.trim_end_matches(|c: char| c.is_ascii_digit()).len();
    let digits = &stem[start..];
    if digits.is_empty() || start == 0 {
        return None;
    }
    let fixed = if digits.starts_with('0') { digits.len() } else { 0 };
    Some((stem[..start].to_owned(), digits.parse().ok()?, fixed))
}

/// One regular sequence discovered by [`check_sequences`].
struct Discovered {
    name: String,
    begin: u32,
    end: u32,
    fixed: usize,
}

/// Port of `check_seq(0)` from `sequence.c`: scan `directory` for sequences and
/// create the `.seq` descriptor of every sequence that does not have one yet.
/// Upstream sequence names are relative to the working directory, which is why
/// the messages show bare names.
pub(crate) fn check_sequences(
    directory: &Path,
    extension: &str,
    raw: &mut impl FnMut(&str),
    log: &mut impl FnMut(&str),
) -> io::Result<bool> {
    let extension = extension.trim_start_matches('.');
    let entries: Vec<String> = std::fs::read_dir(directory)?
        .filter_map(Result::ok)
        .filter(|entry| entry.path().is_file())
        .filter_map(|entry| entry.file_name().into_string().ok())
        .collect();
    let mut created = false;
    let mut discovered: Vec<Discovered> = Vec::new();
    for file in &entries {
        let Some((name, suffix)) = file.rsplit_once('.') else {
            continue;
        };
        if suffix.eq_ignore_ascii_case("ser") {
            // `check_seq_one_file()`: a SER is a sequence of its own.
            let Ok(ser) = crate::ser::Ser::open(directory.join(file)) else {
                continue;
            };
            let frames = ser.frame_count() as u32;
            if frames <= 1 {
                continue;
            }
            created |= build_descriptor(
                directory,
                name,
                0,
                frames,
                0,
                Some('S'),
                (0..frames).collect(),
                raw,
            )?;
        } else if suffix.eq_ignore_ascii_case(extension) {
            // `fitseq_is_fitseq()`: a multi-HDU FITS cube is a sequence too.
            if let Ok(cube) = crate::fitseq::FitSeq::open(directory.join(file))
                && cube.frame_count() > 1
            {
                let frames = cube.frame_count() as u32;
                created |= build_descriptor(
                    directory,
                    name,
                    0,
                    frames,
                    0,
                    Some('F'),
                    (0..frames).collect(),
                    raw,
                )?;
                continue;
            }
            let Some((name, index, fixed)) = index_and_basename(file, extension) else {
                continue;
            };
            match discovered.iter_mut().find(|seq| seq.name == name) {
                Some(seq) => {
                    seq.begin = seq.begin.min(index);
                    seq.end = seq.end.max(index);
                    seq.fixed = seq.fixed.max(fixed);
                }
                None => discovered.push(Discovered {
                    name,
                    begin: index,
                    end: index,
                    fixed,
                }),
            }
        }
    }
    for seq in discovered {
        // `buildseqfile()` gives up on single-frame sequences.
        if seq.begin == seq.end {
            continue;
        }
        if seq_descriptor_exists(directory, &seq.name) {
            raw(&format!(
                "seqfile '{}.seq' already exists, not overwriting",
                seq.name
            ));
            continue;
        }
        let first = directory.join(frame_file_name(&seq.name, seq.begin, seq.fixed, extension));
        if !first.is_file() {
            log(&format!(
                "The sequence {} doesn't start at the frame number {} with the specified fixed size index ({}). Cannot load.",
                seq.name, seq.begin, seq.fixed
            ));
            continue;
        }
        let frames = (seq.begin..=seq.end)
            .filter(|index| {
                directory
                    .join(frame_file_name(&seq.name, *index, seq.fixed, extension))
                    .is_file()
            })
            .collect::<Vec<_>>();
        created |= build_descriptor(
            directory,
            &seq.name,
            seq.begin,
            frames.len() as u32,
            seq.fixed,
            None,
            frames,
            raw,
        )?;
        raw(&format!(
            "Sequence found: {} {}->{}",
            seq.name, seq.begin, seq.end
        ));
    }
    Ok(created)
}

fn seq_descriptor_exists(directory: &Path, name: &str) -> bool {
    directory.join(format!("{name}.seq")).is_file()
}

fn frame_file_name(name: &str, index: u32, fixed: usize, extension: &str) -> String {
    if fixed > 1 {
        format!("{name}{index:0fixed$}.{extension}")
    } else {
        format!("{name}{index}.{extension}")
    }
}

/// Port of `buildseqfile()`/`writeseqfile()`. The layer count is not known at
/// this point in upstream code, so the descriptor carries `L -1`.
fn build_descriptor(
    directory: &Path,
    name: &str,
    begin: u32,
    number: u32,
    fixed: usize,
    kind: Option<char>,
    frames: Vec<u32>,
    raw: &mut impl FnMut(&str),
) -> io::Result<bool> {
    if seq_descriptor_exists(directory, name) {
        raw(&format!("seqfile '{name}.seq' already exists, not overwriting"));
        return Ok(false);
    }
    raw(&format!("Writing sequence file {name}.seq"));
    let mut text = String::from(SEQ_HEADER);
    text.push_str(&format!(
        "S '{name}' {begin} {number} {number} {fixed} -1 {CURRENT_VERSION}\n"
    ));
    if let Some(kind) = kind {
        text.push_str(&format!("T{kind}\n"));
    }
    text.push_str("L -1\n");
    for frame in frames {
        text.push_str(&format!("I {frame} 1\n"));
    }
    crate::output::write_atomic(&directory.join(format!("{name}.seq")), false, |writer| {
        writer.write_all(text.as_bytes())
    })?;
    Ok(true)
}

const CURRENT_VERSION: i32 = 3;
const SEQ_HEADER: &str = "#Siril sequence file. Contains list of files (images), selection, and registration data\n#S 'sequence_name' start_index nb_images nb_selected fixed_len reference_image version\n";

fn split_name(text: &str) -> Option<(&str, &str)> {
    let (name, tail) = if let Some(text) = text.strip_prefix("'") {
        text.split_once("'")?
    } else {
        text.split_at(text.find(char::is_whitespace)?)
    };
    (!name.is_empty() && !name.contains("'") && tail.starts_with(char::is_whitespace))
        .then_some((name, tail))
}

fn sibling_prefix(name: &str) -> bool {
    !name.contains(['/', '\\', ':', '\0']) && name != "." && name != ".."
}

fn invalid(message: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message.into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn statistics_cache_roundtrips_signed_nonfinite_native_values() {
        let row = "M0-0 10 9 nan -nan -nan inf -inf nan inf -inf -inf inf 1 nan";
        let mut seq = Sequence::parse(&format!(
            "S 'float_' 0 1 1 0 -1 3\nL 1\nI 0 1\n{row}\n"
        )).unwrap();
        let stat = seq.cached_statistics(false, 0, 0, true).unwrap();
        assert!(stat.mean.is_nan());
        assert!(!stat.mean.is_sign_negative());
        assert!(stat.median.is_nan() && stat.median.is_sign_negative());
        assert!(stat.sigma.is_nan() && stat.sigma.is_sign_negative());
        assert_eq!(stat.avg_dev, f64::INFINITY);
        assert_eq!(stat.mad, f64::NEG_INFINITY);
        seq.update_statistics(false, 0, 0, &stat);
        let mut preserving = Vec::new();
        seq.write(&mut preserving).unwrap();
        assert!(String::from_utf8(preserving).unwrap().lines().any(|line| line == row));
        let mut canonical = Vec::new();
        seq.write_statistics(&mut canonical, false).unwrap();
        let canonical = String::from_utf8(canonical).unwrap();
        assert!(canonical.lines().any(|line| line == row));
        let reread = Sequence::parse(&canonical).unwrap();
        let cached = reread.cached_statistics(false, 0, 0, true).unwrap();
        assert!(cached.sigma.is_nan() && cached.sigma.is_sign_negative());
        assert_eq!(cached.avg_dev, f64::INFINITY);
        assert_eq!(cached.mad, f64::NEG_INFINITY);
    }

    #[test]
    fn cfa_statistics_keep_numeric_backups_and_write_active_channel_first() {
        let mut seq = Sequence::parse(
            "S 'cfa_' 0 1 1 0 -1 3\nTS\nL 1\nI 0 1\n\
             R0 1 2 3 4 5 6\nR* 7 8 9 10 11 12\n\
             M0-0 10 9 1 2 3 4 5 6 17 19 7 8 65535 9\n\
             M*-0 10 9 11 12 13 14 15 16 27 29 17 18 255 19\n"
        ).unwrap();
        let active = seq.cached_statistics(true, 0, 0, false).unwrap();
        assert_eq!(active.mean, 11.0);
        assert_eq!(seq.cached_statistics(false, 0, 0, false).unwrap().mean, 1.0);
        seq.invalidate_statistics(true, 0, 0);
        assert!(seq.cached_statistics(true, 0, 0, false).is_none());
        assert_eq!(seq.cached_statistics(false, 0, 0, false).unwrap().mean, 1.0);
        seq.update_statistics(true, 0, 0, &active);
        let mut output = Vec::new();
        seq.write_statistics(&mut output, true).unwrap();
        assert_eq!(String::from_utf8(output).unwrap(), format!(
            "{SEQ_HEADER}S 'cfa_' 0 1 1 0 -1 3\nTS\nL 1\nI 0 1\n\
             R* 7.000000 8.000000 9 10 11 12\n\
             M*-0 10 9 11 12 13 14 15 16 -999999 -999999 17 18 255 19\n\
             R0 1.000000 2.000000 3 4 5 6\n\
             M0-0 10 9 1 2 3 4 5 6 17 19 7 8 65535 9\n"
        ));
    }

    #[test]
    fn statistics_writer_upgrades_legacy_descriptors_to_native_layout() {
        for (version, registration, expected_registration) in [
            ("", "1 2 0.5", "1.000000 2.000000 0 0 0 0.5"),
            ("", "1 2 3 4 5 6 0.5", "1.000000 2.000000 6 0 0 0.5"),
            (" 1", "1 2 3 4 5 0.5", "1.000000 2.000000 3 4 5 0.5"),
            (" 2", "1 2 3 4 0.5", "1.000000 2.000000 3 0 4 0.5"),
            (" 3", "1 2 3 4 5 0.5", "1.000000 2.000000 3 4 5 0.5"),
        ] {
            let original = format!(
                "# original comment\nS 'old_' 1 1 1 1 -1{version}\nL 1\n\
                 I 1 1 10 11 12 13 14 15 16 17 18 19\nR0 {registration}\n"
            );
            let seq = Sequence::parse(&original).unwrap();
            let mut output = Vec::new();
            seq.write_statistics(&mut output, false).unwrap();
            assert_eq!(String::from_utf8(output).unwrap(), format!(
                "{SEQ_HEADER}S 'old_' 1 1 1 1 -1 3\nL 1\nI 1 1\n\
                 R0 {expected_registration}\n\
                 M0-0 -1 -1 10 11 12 13 14 15 16 17 18 19 -999999 -999999\n"
            ));
            let mut preserving = Vec::new();
            seq.write(&mut preserving).unwrap();
            assert_eq!(String::from_utf8(preserving).unwrap(), original);
        }
    }

    #[test]
    fn statistics_invalidation_discards_only_the_requested_normal_cache() {
        let mut seq = Sequence::parse(
            "S 'light_' 1 1 1 1 -1 3\nL 1\nI 1 1 1 2 3 4 5 6 7 8 9 10\n\
             R0 1 2 3 4 5 6\n\
             M0-0 10 9 1 2 3 4 5 6 17 19 7 8 65535 9\n\
             M1-0 10 9 1 2 3 4 5 6 17 19 7 8 65535 9\n\
             M*-0 10 9 1 2 3 4 5 6 17 19 7 8 65535 9\n"
        ).unwrap();
        let fresh = seq.cached_statistics(false, 0, 0, false).unwrap();
        seq.invalidate_statistics(false, 0, 0);
        assert!(seq.cached_statistics(false, 0, 0, false).is_none());
        assert_eq!(seq.cached_statistics(false, 0, 1, false).unwrap().mean, 1.0);
        assert!(seq.frames[0].legacy_data.is_empty());
        seq.update_statistics(false, 0, 0, &fresh);
        let mut output = Vec::new();
        seq.write_statistics(&mut output, false).unwrap();
        let output = String::from_utf8(output).unwrap();
        assert!(output.contains("R0 1.000000 2.000000 3 4 5 6\n"));
        assert!(output.contains("M0-0 10 9 1 2 3 4 5 6 -999999 -999999 7 8 65535 9\n"));
        assert!(output.contains("M*-0 10 9 1 2 3 4 5 6 17 19 7 8 65535 9\n"));
    }

    #[test]
    fn statistics_cache_roundtrips_partial_values_and_preserves_normalization() {
        let text = "S 'light_' 1 1 1 5 -1 2\nL -1\nI 1 1\n\
            # keep this comment\n\nR0 1 2 3 4 5\n\
            M0-0 100 90 12.345678 13 2 -999999 -999999 -999999 0.123456789 0.987654321 1 40 255 -999999\n\
            M1-0 100 90 15 16 3 4 5 6 7 8 2 45 65535 9\n\
            M*-0 100 90 11 12 3 4 5 6 7 8 2 35 65535 9\n";
        let mut seq = Sequence::parse(text).unwrap();
        let mut stat = seq.cached_statistics(false, 0, 0, true).unwrap();
        assert_eq!(stat.norm_value, 255.0);
        assert!(stat.float_image);
        assert_eq!(stat.avg_dev, crate::stats::NULL_STATS);
        assert_eq!(stat.sqrt_bwmv, crate::stats::NULL_STATS);
        stat.avg_dev = 1.23456789;
        stat.sqrt_bwmv = 2.34567891;
        seq.set_statistics_layers(3).unwrap();
        seq.update_statistics(false, 0, 0, &stat);
        seq.update_statistics(false, 0, 0, &stat);
        let mut output = Vec::new();
        seq.write(&mut output).unwrap();
        let output = String::from_utf8(output).unwrap();
        assert!(output.contains("L 3\n"));
        assert!(output.contains("# keep this comment\n\nR0 1 2 3 4 5\n"));
        assert!(output.contains("0.123456789 0.987654321"));
        for row in text.lines().filter(|line| line.starts_with("M1-") || line.starts_with("M*-")) {
            assert!(output.lines().any(|line| line == row));
        }
        assert_eq!(output.lines().filter(|line| line.starts_with("M0-0 ")).count(), 1);
        let reread = Sequence::parse(&output).unwrap();
        let stat = reread.cached_statistics(false, 0, 0, false).unwrap();
        assert_eq!(stat.mean, 12.3457);
        assert_eq!(stat.avg_dev, 1.23457);
        assert_eq!(stat.sqrt_bwmv, 2.34568);
        assert_eq!(stat.bgnoise, crate::stats::NULL_STATS);
        assert!(!stat.float_image);
        assert!(reread.normalization_cache(false)[0][0].is_none());
    }

    #[test]
    fn statistics_updates_use_numeric_frame_order_without_losing_blank_lines() {
        let mut seq = Sequence::for_fitseq("light_", 12, 1).unwrap();
        seq.records.push(Record::Other(String::new()));
        let stat = crate::stats::Stats::default();
        for index in [10, 2, 11, 1, 0] {
            seq.update_statistics(false, index, 0, &stat);
        }
        seq.update_statistics(false, 2, 0, &stat);
        let mut output = Vec::new();
        seq.write(&mut output).unwrap();
        let output = String::from_utf8(output).unwrap();
        let keys = output.lines().filter_map(|line| statistics_key(line.split_ascii_whitespace().next()?))
            .collect::<Vec<_>>();
        assert_eq!(keys, [(0, 0), (0, 1), (0, 2), (0, 10), (0, 11)]);
        assert!(output.lines().any(str::is_empty));
    }

    #[test]
    fn legacy_statistics_keep_missing_native_fields_and_registration_layout() {
        let mut seq = Sequence::parse(
            "S 'old_' 1 1 1 1 -1\nL 1\nI 1 1 10 11 12 13 14 15 16 17 18 19\nR0 1 2 0.5\n",
        ).unwrap();
        let stat = seq.cached_statistics(false, 0, 0, false).unwrap();
        assert_eq!(stat.total, usize::MAX);
        assert_eq!(stat.ngoodpix, usize::MAX);
        assert_eq!(stat.mean, 10.0);
        assert_eq!(stat.sqrt_bwmv, 15.0);
        assert_eq!(stat.norm_value, crate::stats::NULL_STATS);
        assert_eq!(stat.bgnoise, crate::stats::NULL_STATS);
        seq.update_statistics(false, 0, 0, &stat);
        let mut output = Vec::new();
        seq.write(&mut output).unwrap();
        let output = String::from_utf8(output).unwrap();
        assert!(output.contains("S 'old_' 1 1 1 1 -1\n"));
        assert!(output.contains("R0 1 2 0.5\n"));
        assert!(output.contains("M0-0 -1 -1 10 11 12 13 14 15 16 17 18 19 -999999 -999999\n"));
        let reread = Sequence::parse(&output).unwrap();
        assert_eq!(reread.cached_statistics(false, 0, 0, false).unwrap().total, usize::MAX);
    }

    #[test]
    fn index_and_basename_follows_the_upstream_rules() {
        assert_eq!(
            index_and_basename("light_00003.fit", "fit"),
            Some(("light_".into(), 3, 5))
        );
        assert_eq!(
            index_and_basename("light_3.fit", "fit"),
            Some(("light_".into(), 3, 0))
        );
        // A name that is only digits has no base name.
        assert_eq!(index_and_basename("00003.fit", "fit"), None);
        // The name must actually end with the configured extension.
        assert_eq!(index_and_basename("light_00003.fits", "fit"), None);
        // `fixed` is only set when the index starts with a zero.
        assert_eq!(index_and_basename("l1000.fit", "fit"), Some(("l".into(), 1000, 0)));
    }

    #[test]
    fn check_sequences_writes_the_upstream_descriptor_without_layers() {
        let directory = tempfile::tempdir().unwrap();
        for index in [1, 2, 3] {
            std::fs::write(directory.path().join(format!("light_{index:05}.fit")), b"")
                .unwrap();
        }
        let mut raw = Vec::new();
        let mut log = Vec::new();
        let created = check_sequences(
            directory.path(),
            ".fit",
            &mut |line| raw.push(line.to_owned()),
            &mut |line| log.push(line.to_owned()),
        )
        .unwrap();
        assert!(created);
        assert_eq!(
            raw,
            vec![
                "Writing sequence file light_.seq".to_owned(),
                "Sequence found: light_ 1->3".to_owned(),
            ]
        );
        assert!(log.is_empty());
        let text = std::fs::read_to_string(directory.path().join("light_.seq")).unwrap();
        assert_eq!(
            text,
            "#Siril sequence file. Contains list of files (images), selection, and registration data\n\
             #S 'sequence_name' start_index nb_images nb_selected fixed_len reference_image version\n\
             S 'light_' 1 3 3 5 -1 3\n\
             L -1\n\
             I 1 1\n\
             I 2 1\n\
             I 3 1\n"
        );
        // A second scan reports the existing descriptor and creates nothing.
        raw.clear();
        assert!(
            !check_sequences(
                directory.path(),
                ".fit",
                &mut |line| raw.push(line.to_owned()),
                &mut |_| {}
            )
            .unwrap()
        );
        assert_eq!(raw, vec!["seqfile 'light_.seq' already exists, not overwriting"]);
    }

    #[test]
    fn check_sequences_skips_single_frames_and_non_sequential_names() {
        let directory = tempfile::tempdir().unwrap();
        std::fs::write(directory.path().join("single_00001.fit"), b"").unwrap();
        std::fs::write(directory.path().join("plain.fit"), b"").unwrap();
        let mut raw = Vec::new();
        assert!(
            !check_sequences(
                directory.path(),
                ".fit",
                &mut |line| raw.push(line.to_owned()),
                &mut |_| {}
            )
            .unwrap()
        );
        assert!(raw.is_empty());
        assert!(!directory.path().join("single_.seq").exists());
    }
}
