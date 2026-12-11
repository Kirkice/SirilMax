// SPDX-License-Identifier: GPL-3.0-or-later
// Port of Siril 0.99.11 (5a770750): filters/cosmetic_correction.c,
// filters/median.c, algos/sorting.c and core/command.c.
// Copyright (C) 2005-2011 Francois Meyer; Copyright (C) 2012-2021 team free-astro.

use crate::{fits::FitsImage, stats};
use std::io::{self, Write};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PixelKind {
    Hot,
    Cold,
}

impl PixelKind {
    fn letter(self) -> char {
        match self {
            Self::Hot => 'H',
            Self::Cold => 'C',
        }
    }
}

/// Native list coordinates: zero-based, with the origin at the displayed top left.
#[derive(Clone, Debug, PartialEq)]
pub enum Defect {
    Pixel { x: f64, y: f64, kind: PixelKind },
    Line { y: f64, dirty: f64, kind: PixelKind },
    Column { x: f64, dirty: f64, kind: PixelKind },
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct CosmeticList {
    pub defects: Vec<Defect>,
}

impl CosmeticList {
    pub fn len(&self) -> usize {
        self.defects.len()
    }

    pub fn is_empty(&self) -> bool {
        self.defects.is_empty()
    }

    pub fn write(&self, mut writer: impl Write) -> io::Result<()> {
        for defect in &self.defects {
            match *defect {
                Defect::Pixel { x, y, kind } => writeln!(writer, "P {x} {y} {}", kind.letter())?,
                Defect::Line { y, dirty, kind } => writeln!(writer, "L {y} {dirty} {}", kind.letter())?,
                Defect::Column { x, dirty, kind } => writeln!(writer, "C {x} {dirty} {}", kind.letter())?,
            }
        }
        Ok(())
    }
}

fn invalid(message: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, message.into())
}

fn check_sigmas(cold: f64, hot: f64) -> io::Result<()> {
    if !cold.is_finite() || !hot.is_finite() {
        return Err(invalid("cosmetic sigma values must be finite"));
    }
    Ok(())
}

/// `find_deviant_pixels` and `process_findhot`: inspect the current master dark,
/// without changing it. Unlike automatic correction this uses global sigma,
/// inclusive thresholds, and only supports a single channel.
pub fn find_hot(image: &FitsImage, cold: f64, hot: f64) -> io::Result<CosmeticList> {
    check_sigmas(cold, hot)?;
    if image.channels() != 1 {
        return Err(invalid("find_hot requires a one-channel master-dark frame"));
    }
    if cold == -1.0 && hot == -1.0 {
        return Ok(CosmeticList::default());
    }
    let stat = stats::statistics(image, 0, None)?;
    let cold_threshold = if cold == -1.0 {
        -1.0f32
    } else {
        ((stat.median - cold * stat.sigma) as f32).max(0.0)
    };
    let hot_threshold = if hot == -1.0 {
        65536.0f32
    } else {
        ((stat.median + hot * stat.sigma) as f32)
            .min(if image.bitpix() < 0 { 1.0 } else { 65535.0 })
    };
    let width = image.width() as usize;
    let height = image.height() as usize;
    let mut defects = Vec::new();
    for (i, &sample) in image.samples().iter().enumerate() {
        let pixel = sample as f32;
        let kind = if pixel >= hot_threshold {
            PixelKind::Hot
        } else if pixel <= cold_threshold {
            PixelKind::Cold
        } else {
            continue;
        };
        defects.push(Defect::Pixel {
            x: (i % width) as f64,
            y: (height - i / width - 1) as f64,
            kind,
        });
    }
    Ok(CosmeticList { defects })
}

/// Read Siril's P/L/C records. P defaults to hot; any explicit non-H type is
/// cold. L/C require the historical second numeric ("dirty") field, although
/// correction ignores both it and their type. Like sscanf, trailing fields
/// are ignored. Malformed records are reported, not silently discarded.
pub fn parse_list(content: &str) -> io::Result<CosmeticList> {
    let mut defects = Vec::new();
    for (index, line) in content.lines().enumerate() {
        if line.starts_with('#') {
            continue;
        }
        let error = || invalid(format!("cosmetic list format error at line {}", index + 1));
        let mut fields = line.split_whitespace();
        let record = fields.next().ok_or_else(error)?;
        if !matches!(record, "P" | "L" | "C") || !line.starts_with(record) {
            return Err(error());
        }
        let mut number = || -> io::Result<f64> {
            let value = fields.next().ok_or_else(error)?.parse::<f64>().map_err(|_| error())?;
            if value.is_finite() { Ok(value) } else { Err(error()) }
        };
        let first = number()?;
        let second = number()?;
        let kind = match fields.next().and_then(|field| field.chars().next()) {
            None | Some('H') => PixelKind::Hot,
            Some(_) => PixelKind::Cold,
        };
        if first < 0.0 || (record == "P" && second < 0.0) {
            return Err(error());
        }
        defects.push(match record {
            "P" => Defect::Pixel { x: first, y: second, kind },
            "L" => Defect::Line { y: first, dirty: second, kind },
            "C" => Defect::Column { x: first, dirty: second, kind },
            _ => unreachable!(),
        });
    }
    Ok(CosmeticList { defects })
}

#[derive(Clone, Copy)]
struct Geometry {
    width: usize,
    height: usize,
    step: isize,
}

impl Geometry {
    /// Visit a clipped window in upstream row-major order without allocating.
    fn visit(self, x: usize, y: usize, radius: isize, mut visit: impl FnMut(usize, isize, isize)) {
        let radius = radius * self.step;
        let mut dy = -radius;
        while dy <= radius {
            let yy = y as isize + dy;
            if yy >= 0 && yy < self.height as isize {
                let mut dx = -radius;
                while dx <= radius {
                    let xx = x as isize + dx;
                    if xx >= 0 && xx < self.width as isize {
                        visit(yy as usize * self.width + xx as usize, dx, dy);
                    }
                    dx += self.step;
                }
            }
            dy += self.step;
        }
    }

    fn median(self, data: &[f64], x: usize, y: usize, fast: bool) -> Option<f32> {
        let mut values = [0.0; 24];
        let mut count = 0;
        self.visit(x, y, 2, |i, dx, dy| {
            if dx != 0 || dy != 0 {
                values[count] = f64::from(data[i] as f32);
                count += 1;
            }
        });
        if count == 0 {
            return None;
        }
        // autoDetect uses median24 in the interior, quickmedian_float at
        // edges. Keep the pinned quickselect's even-size behavior at edges.
        let radius = 2 * self.step as usize;
        let interior = x >= radius && y >= radius
            && x + radius < self.width && y + radius < self.height;
        let median = if fast && interior {
            values.sort_unstable_by(f64::total_cmp);
            ((values[11] as f32 + values[12] as f32) / 2.0) as f64
        } else {
            stats::quickmedian_double(&mut values[..count])
        };
        Some(median as f32)
    }

    fn average(self, data: &[f64], x: usize, y: usize, float_sum: bool) -> Option<f32> {
        let mut sum = if float_sum { -(data[y * self.width + x] as f32) } else { 0.0 };
        let mut count = 0;
        self.visit(x, y, 1, |i, dx, dy| {
            if dx != 0 || dy != 0 {
                sum += data[i] as f32;
                count += 1;
            } else if float_sum {
                sum += data[i] as f32;
            }
        });
        (count != 0).then(|| sum / count as f32)
    }
}

fn coordinate(value: f64, size: usize, reverse: bool) -> io::Result<usize> {
    // C casts only after reversing the display coordinate; preserve that
    // order for fractional native coordinates, but reject undefined indexing.
    let value = if reverse { size as f64 - value - 1.0 } else { value };
    let coordinate = value.trunc();
    if !value.is_finite() || coordinate < 0.0 || coordinate >= size as f64 {
        return Err(invalid("cosmetic list coordinate outside image"));
    }
    Ok(coordinate as usize)
}

pub fn repair(image: &mut FitsImage, list: &CosmeticList) -> io::Result<()> {
    repair_with_step(image, list, 1)
}

pub fn repair_cfa(image: &mut FitsImage, list: &CosmeticList) -> io::Result<()> {
    repair_with_step(image, list, 2)
}

fn repair_with_step(image: &mut FitsImage, list: &CosmeticList, step: isize) -> io::Result<()> {
    let geometry = Geometry { width: image.width() as usize, height: image.height() as usize, step };
    let float = image.bitpix() < 0;
    // Validate indices before mutation. Out-of-range native records are
    // undefined accesses in C, not a reason to panic or corrupt another plane.
    for defect in &list.defects {
        match *defect {
            Defect::Pixel { x, y, .. } => {
                coordinate(x, geometry.width, false)?;
                coordinate(y, geometry.height, true)?;
            }
            Defect::Line { y, .. } => { coordinate(y, geometry.height, true)?; }
            Defect::Column { x, .. } => { coordinate(x, geometry.width, false)?; }
        }
    }
    let result = (|| {
        // cosmeticCorrOnePoint/Line operate on RLAYER, even for RGB input.
        let data = image.plane_mut(0).ok_or_else(|| invalid("image has no red channel"))?;
        for defect in &list.defects {
            match *defect {
                Defect::Pixel { x, y, kind } => {
                    let x = coordinate(x, geometry.width, false)?;
                    let y = coordinate(y, geometry.height, true)?;
                    let value = match kind {
                        PixelKind::Hot => geometry.average(data, x, y, float),
                        PixelKind::Cold => geometry.median(data, x, y, false),
                    }.ok_or_else(|| invalid("cosmetic pixel has no same-parity neighbors"))?;
                    // Point cold medians are cast to WORD, not rounded.
                    data[y * geometry.width + x] = if float {
                        f64::from(value)
                    } else if kind == PixelKind::Cold {
                        f64::from(value as u16)
                    } else {
                        f64::from(stats::round_to_word(f64::from(value)))
                    };
                }
                Defect::Line { y, .. } => {
                    let y = coordinate(y, geometry.height, true)?;
                    repair_line(data, geometry, y, false, float)?;
                }
                Defect::Column { x, .. } => {
                    let x = coordinate(x, geometry.width, false)?;
                    repair_line(data, geometry, x, true, float)?;
                }
            }
        }
        Ok(())
    })();
    image.refresh_range();
    result
}

fn repair_line(data: &mut [f64], geometry: Geometry, line: usize, column: bool, float: bool) -> io::Result<()> {
    let length = if column { geometry.height } else { geometry.width };
    // Equivalent to the temporary line in getAverage3x3Line. Excluding the
    // whole defective line also makes writes independent, so no copy is needed.
    for along in 0..length {
        let mut sum = 0.0f32;
        let mut count = 0;
        for cross in [-geometry.step, geometry.step] {
            for offset in [-geometry.step, 0, geometry.step] {
                // C corrects a column by rotating 90 degrees, then correcting
                // a row. This mapping also preserves its accumulation order.
                let (x, y) = if column {
                    (line as isize - cross, along as isize + offset)
                } else {
                    (along as isize + offset, line as isize + cross)
                };
                if x >= 0 && x < geometry.width as isize && y >= 0 && y < geometry.height as isize {
                    sum += data[y as usize * geometry.width + x as usize] as f32;
                    count += 1;
                }
            }
        }
        if count == 0 {
            return Err(invalid("cosmetic line has no same-parity neighboring lines"));
        }
        let value = sum / count as f32;
        let index = if column { along * geometry.width + line } else { line * geometry.width + along };
        data[index] = if float { f64::from(value) } else { f64::from(stats::round_to_word(f64::from(value))) };
    }
    Ok(())
}

/// `autoDetect` with the command's amount=1.0. Each plane has independent
/// background/average deviation and an immutable neighborhood snapshot.
pub fn find_and_repair(image: &mut FitsImage, cold: f64, hot: f64, cfa: bool) -> io::Result<usize> {
    check_sigmas(cold, hot)?;
    let geometry = Geometry {
        width: image.width() as usize,
        height: image.height() as usize,
        step: if cfa { 2 } else { 1 },
    };
    let float = image.bitpix() < 0;
    let do_cold = cold != -1.0;
    let do_hot = hot != -1.0;
    let mut count = 0;
    let mut snapshot = Vec::with_capacity(geometry.width * geometry.height);
    let result = (|| {
        for layer in 0..image.channels() {
            let stat = stats::statistics(image, layer, None)?;
            let background = stat.median as f32;
            let k1 = stat.avg_dev as f32;
            let k2 = k1 / 2.0;
            let k3 = (hot * f64::from(k1)) as f32;
            let k4 = k1.max(k3);
            let k = (f64::from(k1) * cold) as f32;
            let cold_value = if do_cold { background - k } else { 0.0 };
            let hot_value = if do_hot { background + k1 } else if float { 1.0 } else { 65535.0 };
            let data = image.plane_mut(layer).ok_or_else(|| invalid("invalid cosmetic channel"))?;
            snapshot.clear();
            snapshot.extend(data.iter().map(|&value| f64::from(value as f32)));
            for y in 0..geometry.height {
                for x in 0..geometry.width {
                    let index = y * geometry.width + x;
                    let pixel = snapshot[index] as f32;
                    if pixel >= cold_value && pixel <= hot_value {
                        continue;
                    }
                    let Some(median) = geometry.median(&snapshot, x, y, true) else { continue };
                    let replacement = if do_hot && pixel > hot_value && pixel > median + k4 {
                        geometry.average(&snapshot, x, y, true).filter(|&average| average < median + k2)
                    } else if do_cold && pixel < cold_value && pixel + k < median {
                        Some(median)
                    } else {
                        None
                    };
                    if let Some(value) = replacement {
                        // autoDetect assigns directly to WORD (truncation).
                        data[index] = if float { f64::from(value) } else { f64::from(value as u16) };
                        count += 1;
                    }
                }
            }
        }
        Ok(count)
    })();
    image.refresh_range();
    result
}
