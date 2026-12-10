// SPDX-License-Identifier: GPL-3.0-or-later
// Port of Siril 0.99.11 core/{arithm,siril}.c, algos/colors.c, filters/asinh.c, gui/histogram.c.
// Copyright (C) 2005-2011 Francois Meyer; 2012-2021 team free-astro.
use super::{FitsImage, invalid};
use std::io;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ImageOp {
    Add,
    Sub,
    Mul,
    Div,
}

#[inline]
fn round_to_word(x: f64) -> f64 {
    if x <= 0.0 {
        0.0
    } else if x > 65535.0 {
        65535.0
    } else {
        f64::from((x + 0.5) as u16)
    }
}

#[inline]
fn roundf_to_word(f: f32) -> f64 {
    if f < 0.5 {
        0.0
    } else if f >= 65534.5 {
        65535.0
    } else {
        f64::from((f + 0.5) as u16)
    }
}

#[inline]
fn truncate_to_word(x: i32) -> f64 {
    f64::from(x.clamp(0, 65535) as u16)
}

#[inline]
fn roundf_to_int(f: f32) -> i32 {
    if f < 0.0 {
        (f - 0.5) as i32
    } else {
        (f + 0.5) as i32
    }
}

#[inline]
fn mtf_value(x: f32, m: f32, lo: f32, hi: f32) -> f32 {
    if x <= lo {
        return 0.0;
    }
    if x >= hi {
        return 1.0;
    }
    let xp = (x - lo) / (hi - lo);
    ((m - 1.0) * xp) / (((2.0 * m - 1.0) * xp) - m)
}

impl FitsImage {
    fn normalized_value(&self) -> f64 {
        if self.unscaled_float() {
            1.0
        } else if self.min_max.1 <= 255.0 {
            255.0
        } else {
            65535.0
        }
    }

    fn ushort_to_float_bitpix(&self, v: f64) -> f32 {
        let fval = v as f32;
        if self.bitpix == 8 {
            fval * 0.0039215686_f32
        } else {
            fval * 0.000015259022_f32
        }
    }

    fn promote_to_float(&mut self, samples: Vec<f64>) {
        let promoted = self.processed_image(-32, samples, None);
        *self = promoted;
    }

    /// `neg`: invert intensities in place (`norm - x` for integer, `1.0 - x` for float).
    pub fn negative(&mut self) -> io::Result<()> {
        self.pixel_command_max()?;
        if self.unscaled_float() {
            for p in &mut self.samples {
                *p = f64::from(1.0_f32 - *p as f32);
            }
        } else {
            let norm = self.normalized_value() as u16;
            for p in &mut self.samples {
                let v = *p as u16;
                *p = f64::from(norm.wrapping_sub(v));
            }
        }
        self.refresh_range();
        Ok(())
    }

    /// `threshlo`: clamp values up to `level`.
    pub fn thresh_lo(&mut self, level: i64) -> io::Result<()> {
        let max = self.pixel_command_max()?;
        if !(0..=i64::from(max)).contains(&level) {
            return Err(invalid(format!(
                "replacement value is out of range (0 - {max})"
            )));
        }
        if self.unscaled_float() {
            let l = level as f32 / 65535.0_f32;
            for p in &mut self.samples {
                let v = *p as f32;
                *p = f64::from(if l > v { l } else { v });
            }
        } else {
            let l = level as f64;
            for p in &mut self.samples {
                if *p < l {
                    *p = l;
                }
            }
        }
        self.refresh_range();
        Ok(())
    }

    /// `threshhi`: clamp values down to `level`.
    pub fn thresh_hi(&mut self, level: i64) -> io::Result<()> {
        let max = self.pixel_command_max()?;
        if !(0..=i64::from(max)).contains(&level) {
            return Err(invalid(format!(
                "replacement value is out of range (0 - {max})"
            )));
        }
        if self.unscaled_float() {
            let l = level as f32 / 65535.0_f32;
            for p in &mut self.samples {
                let v = *p as f32;
                *p = f64::from(if l < v { l } else { v });
            }
        } else {
            let l = level as f64;
            for p in &mut self.samples {
                if *p > l {
                    *p = l;
                }
            }
        }
        self.refresh_range();
        Ok(())
    }

    /// `thresh lo hi`: clamp values to `[lo, hi]`.
    pub fn thresh(&mut self, lo: i64, hi: i64) -> io::Result<()> {
        let max = self.pixel_command_max()?;
        if !(0..=i64::from(max)).contains(&lo) || !(0..=i64::from(max)).contains(&hi) {
            return Err(invalid(format!(
                "replacement value is out of range (0 - {max})"
            )));
        }
        if lo >= hi {
            return Err(invalid("lo must be strictly smaller than hi"));
        }
        self.thresh_lo(lo)?;
        self.thresh_hi(hi)
    }

    /// `log`: per-channel `log1pf((px - min) / (max - min))` LUT.
    pub fn log_lut(&mut self) -> io::Result<()> {
        self.pixel_command_max()?;
        let plane_len = self.width as usize * self.height as usize;
        if self.unscaled_float() {
            for plane in self.samples.chunks_exact_mut(plane_len) {
                let (mut lo, mut hi) = (f64::INFINITY, f64::NEG_INFINITY);
                for &v in plane.iter() {
                    if v < lo {
                        lo = v;
                    }
                    if v > hi {
                        hi = v;
                    }
                }
                let wd = hi - lo;
                for p in plane.iter_mut() {
                    let arg = ((*p as f32) as f64 - lo) / wd;
                    *p = f64::from((arg as f32).ln_1p());
                }
            }
        } else {
            let norm = 65535.0_f64 / 65535.0_f64.ln();
            for plane in self.samples.chunks_exact_mut(plane_len) {
                let (mut lo, mut hi) = (f64::INFINITY, f64::NEG_INFINITY);
                for &v in plane.iter() {
                    if v < lo {
                        lo = v;
                    }
                    if v > hi {
                        hi = v;
                    }
                }
                let wd = hi - lo;
                for p in plane.iter_mut() {
                    let arg = ((*p as f32) as f64 - lo) / wd;
                    *p = round_to_word(f64::from((arg as f32).ln_1p()) * norm);
                }
            }
        }
        self.refresh_range();
        Ok(())
    }

    /// `asinh`: inverse hyperbolic sine stretch (`asinhlut`).
    pub fn asinh_stretch(&mut self, beta: f64, offset: f64, rgb_space: bool) -> io::Result<()> {
        self.pixel_command_max()?;
        let asinh_beta = beta.asinh();
        let (fr, fg, fb) = if rgb_space {
            (0.2126_f64, 0.7152_f64, 0.0722_f64)
        } else {
            (0.3333_f64, 0.3333_f64, 0.3333_f64)
        };
        let n = self.width as usize * self.height as usize;
        if self.unscaled_float() {
            if self.channels > 1 {
                let (r_plane, rest) = self.samples.split_at_mut(n);
                let (g_plane, b_plane) = rest.split_at_mut(n);
                for i in 0..n {
                    let (r, g, b) = (
                        f64::from(r_plane[i] as f32),
                        f64::from(g_plane[i] as f32),
                        f64::from(b_plane[i] as f32),
                    );
                    let x = fr * r + fg * g + fb * b;
                    let k = if x == 0.0 {
                        0.0
                    } else {
                        (beta * x).asinh() / (x * asinh_beta)
                    };
                    r_plane[i] = f64::from(((r - offset) * k) as f32);
                    g_plane[i] = f64::from(((g - offset) * k) as f32);
                    b_plane[i] = f64::from(((b - offset) * k) as f32);
                }
            } else {
                for p in &mut self.samples {
                    let x = f64::from(*p as f32);
                    let k = if x == 0.0 {
                        0.0
                    } else {
                        (beta * x).asinh() / (x * asinh_beta)
                    };
                    *p = f64::from(((x - offset) * k) as f32);
                }
            }
        } else {
            let norm = self.normalized_value();
            if self.channels > 1 {
                let (r_plane, rest) = self.samples.split_at_mut(n);
                let (g_plane, b_plane) = rest.split_at_mut(n);
                for i in 0..n {
                    let (r, g, b) = (r_plane[i] / norm, g_plane[i] / norm, b_plane[i] / norm);
                    let x = fr * r + fg * g + fb * b;
                    let k = if x == 0.0 {
                        0.0
                    } else {
                        (beta * x).asinh() / (x * asinh_beta)
                    };
                    r_plane[i] = round_to_word((r - offset) * k * norm);
                    g_plane[i] = round_to_word((g - offset) * k * norm);
                    b_plane[i] = round_to_word((b - offset) * k * norm);
                }
            } else {
                for p in &mut self.samples {
                    let x = *p / norm;
                    let k = if x == 0.0 {
                        0.0
                    } else {
                        (beta * x).asinh() / (x * asinh_beta)
                    };
                    *p = round_to_word((x - offset) * k * norm);
                }
            }
        }
        self.refresh_range();
        Ok(())
    }

    /// `mtf lo mid hi`: midtones transfer function stretch (`mtf_with_parameters`).
    pub fn mtf_stretch(&mut self, lo: f32, mid: f32, hi: f32) -> io::Result<()> {
        self.pixel_command_max()?;
        if self.unscaled_float() {
            for p in &mut self.samples {
                *p = f64::from(mtf_value(*p as f32, mid, lo, hi));
            }
        } else {
            let norm = self.normalized_value() as f32;
            for p in &mut self.samples {
                let pxl = (*p as f32) / norm;
                let m = mtf_value(pxl, mid, lo, hi);
                *p = round_to_word(f64::from(m * norm));
            }
        }
        self.refresh_range();
        Ok(())
    }

    /// `fmul`: scalar multiplication with `conv_to_float = true` (matches `process_fmul`).
    pub fn scalar_mul(&mut self, coeff: f32) -> io::Result<()> {
        if coeff <= 0.0 {
            return Err(invalid(
                "Multiplying by a coefficient less than or equal to 0 is not possible.",
            ));
        }
        self.pixel_command_max()?;
        if self.unscaled_float() {
            for p in &mut self.samples {
                *p = f64::from((*p as f32) * coeff);
            }
            self.refresh_range();
        } else {
            let mut result = Vec::with_capacity(self.samples.len());
            for &v in &self.samples {
                let pixel = self.ushort_to_float_bitpix(v);
                result.push(f64::from(pixel * coeff));
            }
            self.promote_to_float(result);
        }
        Ok(())
    }

    /// `iadd` / `isub` / `imul` / `idiv` / `fdiv` (`imoper_with_factor`).
    pub fn image_op(
        &mut self,
        other: &FitsImage,
        op: ImageOp,
        factor: f32,
        allow_32bits: bool,
    ) -> io::Result<()> {
        self.pixel_command_max()?;
        other.pixel_command_max()?;
        if (self.width, self.height, self.channels) != (other.width, other.height, other.channels) {
            return Err(invalid("Images must have same dimensions."));
        }
        if allow_32bits {
            let a_float = self.unscaled_float();
            let b_float = other.unscaled_float();
            let mut result = Vec::with_capacity(self.samples.len());
            for (&a, &b) in self.samples.iter().zip(&other.samples) {
                let aval = if a_float {
                    a as f32
                } else {
                    self.ushort_to_float_bitpix(a)
                };
                let bval = if b_float {
                    b as f32
                } else {
                    other.ushort_to_float_bitpix(b)
                };
                let mut v = match op {
                    ImageOp::Add => aval + bval,
                    ImageOp::Sub => aval - bval,
                    ImageOp::Mul => aval * bval,
                    ImageOp::Div => {
                        if bval == 0.0 {
                            0.0
                        } else {
                            aval / bval
                        }
                    }
                };
                if factor != 1.0 {
                    v *= factor;
                }
                if v > 1.0 {
                    v = 1.0;
                }
                if v < -1.0 {
                    v = 0.0;
                }
                result.push(f64::from(v));
            }
            if a_float {
                self.samples = result;
                self.refresh_range();
            } else {
                self.promote_to_float(result);
            }
            return Ok(());
        }

        if self.unscaled_float() {
            return Err(invalid(
                "Image operations can only be kept 16 bits if first input images are 16 bits. Aborting.",
            ));
        }

        let b_float = other.unscaled_float();
        let norm = if self.bitpix == 8 {
            255.0_f32
        } else {
            65535.0_f32
        };
        for (a, &b) in self.samples.iter_mut().zip(&other.samples) {
            let aval_u = *a as u16;
            if !b_float {
                let bval_u = b as u16;
                *a = match op {
                    ImageOp::Div => {
                        if bval_u == 0 {
                            0.0
                        } else {
                            let q = f32::from(aval_u) / f32::from(bval_u);
                            roundf_to_word(if factor != 1.0 { factor * q } else { q })
                        }
                    }
                    ImageOp::Mul => {
                        if bval_u == 0 {
                            0.0
                        } else {
                            let p = f32::from(aval_u) * f32::from(bval_u);
                            roundf_to_word(if factor != 1.0 { factor * p } else { p })
                        }
                    }
                    ImageOp::Add | ImageOp::Sub => {
                        let sum = if op == ImageOp::Add {
                            i32::from(aval_u) + i32::from(bval_u)
                        } else {
                            i32::from(aval_u) - i32::from(bval_u)
                        };
                        let w = truncate_to_word(sum);
                        if factor != 1.0 {
                            roundf_to_word(factor * (w as f32))
                        } else {
                            w
                        }
                    }
                };
            } else {
                let bf = b as f32;
                *a = match op {
                    ImageOp::Div => {
                        if bf == 0.0 {
                            0.0
                        } else {
                            let q = f32::from(aval_u) / (bf * norm);
                            roundf_to_word(if factor != 1.0 { factor * q } else { q })
                        }
                    }
                    ImageOp::Mul => {
                        if bf == 0.0 {
                            0.0
                        } else {
                            let p = f32::from(aval_u) * (bf * norm);
                            roundf_to_word(if factor != 1.0 { factor * p } else { p })
                        }
                    }
                    ImageOp::Add | ImageOp::Sub => {
                        let bval_i = roundf_to_int(bf * norm);
                        let sum = if op == ImageOp::Add {
                            i32::from(aval_u) + bval_i
                        } else {
                            i32::from(aval_u) - bval_i
                        };
                        let w = truncate_to_word(sum);
                        if factor != 1.0 {
                            roundf_to_word(factor * (w as f32))
                        } else {
                            w
                        }
                    }
                };
            }
        }
        self.refresh_range();
        Ok(())
    }

    /// `addmax`: pixel-wise maximum of two images of matching dimensions and data type.
    pub fn add_max(&mut self, other: &FitsImage) -> io::Result<()> {
        self.pixel_command_max()?;
        other.pixel_command_max()?;
        if (self.width, self.height, self.channels) != (other.width, other.height, other.channels) {
            return Err(invalid("Images must have same dimensions."));
        }
        if self.unscaled_float() != other.unscaled_float() {
            return Err(invalid("Images must have same data type."));
        }
        for (a, &b) in self.samples.iter_mut().zip(&other.samples) {
            if b > *a {
                *a = b;
            }
        }
        self.refresh_range();
        Ok(())
    }

    /// `fill2`: fill `[x, y, w, h]` and its center-symmetric counterpart `[rx-x-w, ry-y-h, w, h]`.
    pub fn fill_symmetric(&mut self, level: i64, area: [u32; 4]) -> io::Result<()> {
        let [x, y, w, h] = area;
        if x.checked_add(w).is_none_or(|r| r > self.width)
            || y.checked_add(h).is_none_or(|b| b > self.height)
        {
            return Err(invalid("Wrong parameters."));
        }
        self.fill_pixels(level, Some(area))?;
        let sym = [self.width - x - w, self.height - y - h, w, h];
        self.fill_pixels(level, Some(sym))
    }

    /// `split R G B`: extract 3 monochrome planes from an RGB image.
    pub fn split_rgb(&self) -> io::Result<[FitsImage; 3]> {
        if self.channels != 3 {
            return Err(invalid(
                "Siril cannot split layers. Make sure your image is in RGB mode.",
            ));
        }
        self.pixel_command_max()?;
        let plane_len = self.width as usize * self.height as usize;
        let bitpix = if self.unscaled_float() { -32 } else { 16 };
        let mut planes = Vec::with_capacity(3);
        for c in 0..3 {
            let slice = self.samples[c * plane_len..(c + 1) * plane_len].to_vec();
            planes.push(self.processed_layout((self.width, self.height, 1), bitpix, slice, None));
        }
        Ok(planes.try_into().ok().unwrap())
    }

    /// `new width height nb_channel`: create a zero-filled 32-bit float image.
    pub fn new_float(width: u32, height: u32, channels: usize) -> io::Result<Self> {
        if channels != 1 && channels != 3 {
            return Err(invalid("Number of layers MUST be 1 or 3"));
        }
        if width == 0 || height == 0 {
            return Err(invalid("image dimensions must be greater than 0"));
        }
        let n = (width as usize)
            .checked_mul(height as usize)
            .and_then(|v| v.checked_mul(channels))
            .ok_or_else(|| invalid("image dimensions overflow"))?;
        let base = Self::from_unsigned(width, height, channels, false, vec![0.0; n], &[]);
        Ok(base.processed_image(-32, vec![0.0; n], None))
    }
}
