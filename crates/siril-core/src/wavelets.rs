//! Port of the ESO-MIDAS undecimated ("à trous") wavelet package that Siril
//! ships for the `wavelet`, `extract` and `wrecons` commands.
//!
//! Upstream sources: `src/algos/transform.c` (`prepare_rawdata`,
//! `wavelet_transform*`), `src/algos/pave.c` (`pave_2d_tfo`,
//! `pave_2d_linear_smooth`, `pave_2d_bspline_smooth`, `pave_2d_build`,
//! `pave_2d_extract_plan`), `src/algos/reconstr.c` (`reget_rawdata`,
//! `wavelet_reconstruct_*`), `src/algos/io_wave.c` (`wave_io_read`,
//! `wave_io_write`) and `src/filters/wavelets.c` (`get_wavelet_layers`,
//! `extract_plans`).
//!
//! The transform files are binary dumps of the C `wave_transf_des` structure
//! followed by the float planes, so the header layout below mirrors the x86-64
//! layout of that structure (see `Def_Wavelet.h`).

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use crate::stats::round_to_word;

/// `TO_PAVE_LINEAR`: linear scaling function (`Def_Wavelet.h`).
pub const TO_PAVE_LINEAR: i32 = 1;
/// `TO_PAVE_BSPLINE`: b3-spline scaling function (`Def_Wavelet.h`).
pub const TO_PAVE_BSPLINE: i32 = 2;

const MAX_SIZE_NAME_IMAG: usize = 100;
const MAX_PLAN_WAVELET: usize = 20;
/// `sizeof(wave_transf_des)` on x86-64, measured on a transform file written by
/// the pinned oracle: name, four ints, the pyramid descriptor, the pave
/// descriptor and the mallat descriptor.
pub const HEADER_SIZE: usize = 440;

const NAME_OFFSET: usize = 0;
const LINES_OFFSET: usize = 100;
const COLUMNS_OFFSET: usize = 104;
const PLANS_OFFSET: usize = 108;
const TYPE_OFFSET: usize = 112;

/// `maxplan = log(min(rx, ry)) / log(2) - 2` from `process_wavelet()`, computed
/// in double precision and truncated to `int` like the C assignment.
pub fn max_plans(width: u32, height: u32) -> i32 {
    let mins = width.min(height) as f64;
    (mins.ln() / 2f64.ln() - 2.0) as i32
}

/// `test_ind()`: negative indices map to 0, too large ones to `n - 1`.
fn test_ind(index: i32, n: i32) -> usize {
    if index < 0 {
        0
    } else if index >= n {
        (n - 1) as usize
    } else {
        index as usize
    }
}

/// `Step = pow(2., (float) Num_Plan) + 0.5` truncated to `int`.
fn step(plan: i32) -> i32 {
    1 << plan
}

fn linear_smooth(source: &[f32], n_l: usize, n_c: usize, plan: i32) -> Vec<f32> {
    let step = step(plan);
    let mut smooth = vec![0f32; n_l * n_c];
    for i in 0..n_l as i32 {
        for j in 0..n_c as i32 {
            let i1 = test_ind(i - step, n_l as i32);
            let j1 = test_ind(j - step, n_c as i32);
            let i2 = test_ind(i + step, n_l as i32);
            let j2 = test_ind(j + step, n_c as i32);
            let corners = source[i1 * n_c + j1]
                + source[i1 * n_c + j2]
                + source[i2 * n_c + j1]
                + source[i2 * n_c + j2];
            let edges = source[i1 * n_c + j as usize]
                + source[i as usize * n_c + j1]
                + source[i as usize * n_c + j2]
                + source[i2 * n_c + j as usize];
            // The C expression mixes float sums with double weights and stores
            // the double result back into a float.
            let value = 1. / 16. * f64::from(corners)
                + 1. / 8. * f64::from(edges)
                + 1. / 4. * f64::from(source[i as usize * n_c + j as usize]);
            smooth[i as usize * n_c + j as usize] = value as f32;
        }
    }
    smooth
}

fn bspline_smooth(source: &[f32], n_l: usize, n_c: usize, plan: i32) -> Vec<f32> {
    let step = step(plan);
    let mut smooth = vec![0f32; n_l * n_c];
    for i in 0..n_l as i32 {
        for j in 0..n_c as i32 {
            let i1 = test_ind(i - step, n_l as i32);
            let j1 = test_ind(j - step, n_c as i32);
            let i2 = test_ind(i + step, n_l as i32);
            let j2 = test_ind(j + step, n_c as i32);
            let i3 = test_ind(i - 2 * step, n_l as i32);
            let j3 = test_ind(j - 2 * step, n_c as i32);
            let i4 = test_ind(i + 2 * step, n_l as i32);
            let j4 = test_ind(j + 2 * step, n_c as i32);
            let at = |line: usize, column: usize| source[line * n_c + column];
            let far = at(i3, j3) + at(i3, j4) + at(i4, j3) + at(i4, j4);
            let ring = at(i4, j2)
                + at(i3, j2)
                + at(i4, j1)
                + at(i3, j1)
                + at(i2, j3)
                + at(i2, j4)
                + at(i1, j3)
                + at(i1, j4);
            let axes = at(i3, j as usize)
                + at(i4, j as usize)
                + at(i as usize, j3)
                + at(i as usize, j4);
            let near = at(i1, j1) + at(i1, j2) + at(i2, j1) + at(i2, j2);
            let sides = at(i1, j as usize)
                + at(i2, j as usize)
                + at(i as usize, j1)
                + at(i as usize, j2);
            let centre = at(i as usize, j as usize);
            let value = 0.00390625 * f64::from(far)
                + 0.015625 * f64::from(ring)
                + 0.0234375 * f64::from(axes)
                + 0.06250 * f64::from(near)
                + 0.09375 * f64::from(sides)
                + 0.140625 * f64::from(centre);
            smooth[i as usize * n_c + j as usize] = value as f32;
        }
    }
    smooth
}

/// `pave_2d_tfo()`: fills `plans * n_l * n_c` floats with the transform.
pub fn transform(
    picture: &[f32],
    n_l: usize,
    n_c: usize,
    plans: usize,
    wave_type: i32,
) -> Result<Vec<f32>, &'static str> {
    let mins = n_l.min(n_c) as f64;
    let limit = 2f64.powi(plans as i32 + 2) + 0.5;
    if mins < limit {
        return Err("wavelet_transform_data: bad plane number");
    }
    if wave_type != TO_PAVE_LINEAR && wave_type != TO_PAVE_BSPLINE {
        return Err("wavelet_transform_data: wrong transform type");
    }
    let size = plans * n_l * n_c;
    let mut pave = vec![0f32; size];
    let mut image = picture[..n_l * n_c].to_vec();
    for plan in 0..plans.saturating_sub(1) {
        let start = n_l * n_c * plan;
        pave[start..start + n_l * n_c].copy_from_slice(&image);
        let smoothed = if wave_type == TO_PAVE_LINEAR {
            linear_smooth(&image, n_l, n_c, plan as i32)
        } else {
            bspline_smooth(&image, n_l, n_c, plan as i32)
        };
        image = smoothed;
        for index in 0..n_l * n_c {
            pave[start + index] -= image[index];
        }
    }
    let start = n_l * n_c * (plans - 1);
    pave[start..start + n_l * n_c].copy_from_slice(&image);
    Ok(pave)
}

/// `pave_2d_extract_plan()`.
pub fn extract_plan(pave: &[f32], n_l: usize, n_c: usize, plan: usize) -> Vec<f32> {
    let start = n_l * n_c * plan;
    pave[start..start + n_l * n_c].to_vec()
}

/// `pave_2d_build()`: reconstructs the image from weighted planes.
pub fn build(pave: &[f32], n_l: usize, n_c: usize, plans: usize, coef: &[f32]) -> Vec<f32> {
    let mut image = vec![0f32; n_l * n_c];
    for plan in (0..plans).rev() {
        let start = n_l * n_c * plan;
        let weight = coef[plan];
        for index in 0..n_l * n_c {
            image[index] += weight * pave[start + index];
        }
    }
    image
}

/// `prepare_rawdata()`: WORD samples become floats unchanged.
pub fn prepare_rawdata(samples: &[f64]) -> Vec<f32> {
    samples.iter().map(|&value| value as f32).collect()
}

/// `reget_rawdata()`: scales the reconstruction back to 16 bits, keeping the
/// 65535 ceiling when the reconstruction overflows it.
pub fn reget_rawdata(image: &[f32]) -> Vec<f64> {
    let mut maximum = 0f32;
    for &value in image {
        if value > maximum {
            maximum = value;
        }
    }
    let ratio = if maximum > 65535.0 {
        65535.0 / f64::from(maximum)
    } else {
        1.0
    };
    image
        .iter()
        .map(|&value| f64::from(round_to_word(f64::from(value) * ratio)))
        .collect()
}

/// A transform descriptor, equivalent to `wave_transf_des` for the pave
/// transforms.
#[derive(Debug, Clone)]
pub struct WaveDescriptor {
    pub name: String,
    pub lines: u32,
    pub columns: u32,
    pub plans: usize,
    pub wave_type: i32,
    pub data: Vec<f32>,
}

impl WaveDescriptor {
    pub fn new(name: impl Into<String>, lines: u32, columns: u32, plans: usize, wave_type: i32, data: Vec<f32>) -> Self {
        Self {
            name: name.into(),
            lines,
            columns,
            plans,
            wave_type,
            data,
        }
    }

    /// `wave_io_name()`: the descriptor file always ends with `.wave`.
    fn file_name(path: &Path) -> PathBuf {
        let name = path.as_os_str().to_string_lossy();
        if name.len() >= 5 && name.ends_with(".wave") {
            path.to_path_buf()
        } else {
            let mut owned = path.as_os_str().to_owned();
            owned.push(".wave");
            PathBuf::from(owned)
        }
    }

    fn header(&self) -> [u8; HEADER_SIZE] {
        let mut header = [0u8; HEADER_SIZE];
        let name = self.name.as_bytes();
        let length = name.len().min(MAX_SIZE_NAME_IMAG - 1);
        header[NAME_OFFSET..NAME_OFFSET + length].copy_from_slice(&name[..length]);
        header[LINES_OFFSET..LINES_OFFSET + 4].copy_from_slice(&self.lines.to_le_bytes());
        header[COLUMNS_OFFSET..COLUMNS_OFFSET + 4].copy_from_slice(&self.columns.to_le_bytes());
        header[PLANS_OFFSET..PLANS_OFFSET + 4]
            .copy_from_slice(&(self.plans as i32).to_le_bytes());
        header[TYPE_OFFSET..TYPE_OFFSET + 4].copy_from_slice(&self.wave_type.to_le_bytes());
        // The pyramid descriptors stay zeroed (calloc) and the four pointers
        // only hold process-local addresses, so they are dumped as zeros.
        let _ = MAX_PLAN_WAVELET;
        header
    }

    /// `wave_io_write()`.
    pub fn write(&self, path: &Path) -> io::Result<PathBuf> {
        let target = Self::file_name(path);
        let mut bytes = Vec::with_capacity(HEADER_SIZE + self.data.len() * 4);
        bytes.extend_from_slice(&self.header());
        for value in &self.data {
            bytes.extend_from_slice(&value.to_le_bytes());
        }
        fs::write(&target, bytes)?;
        Ok(target)
    }

    /// `wave_io_read()`.
    pub fn read(path: &Path) -> io::Result<Self> {
        let target = Self::file_name(path);
        let bytes = fs::read(&target)?;
        if bytes.len() < HEADER_SIZE {
            return Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "wave_io_read: error reading data",
            ));
        }
        let name = bytes[NAME_OFFSET..NAME_OFFSET + MAX_SIZE_NAME_IMAG]
            .iter()
            .take_while(|&&byte| byte != 0)
            .map(|&byte| byte as char)
            .collect();
        let lines = u32::from_le_bytes(bytes[LINES_OFFSET..LINES_OFFSET + 4].try_into().unwrap());
        let columns =
            u32::from_le_bytes(bytes[COLUMNS_OFFSET..COLUMNS_OFFSET + 4].try_into().unwrap());
        let plans = i32::from_le_bytes(bytes[PLANS_OFFSET..PLANS_OFFSET + 4].try_into().unwrap());
        let wave_type =
            i32::from_le_bytes(bytes[TYPE_OFFSET..TYPE_OFFSET + 4].try_into().unwrap());
        if wave_type != TO_PAVE_LINEAR && wave_type != TO_PAVE_BSPLINE {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "wave_io_read: wrong transform type",
            ));
        }
        let count = plans as usize * lines as usize * columns as usize;
        let payload = &bytes[HEADER_SIZE..];
        if payload.len() < count * 4 {
            return Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "wave_io_read: error reading data",
            ));
        }
        let data = payload[..count * 4]
            .chunks_exact(4)
            .map(|chunk| f32::from_le_bytes(chunk.try_into().unwrap()))
            .collect();
        Ok(Self {
            name,
            lines,
            columns,
            plans: plans.max(0) as usize,
            wave_type,
            data,
        })
    }
}

/// `File_Name_Transform[]` in `process_wavelet()`/`process_wrecons()`.
pub fn transform_names(channels: usize) -> Vec<&'static str> {
    const NAMES: [&str; 3] = ["r_rawdata.wave", "g_rawdata.wave", "b_rawdata.wave"];
    NAMES[..channels.min(3)].to_vec()
}

/// Directory used by `g_get_tmp_dir()` for the transform files.
pub fn temp_directory() -> PathBuf {
    std::env::temp_dir()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn linear_smoothing_mirrors_the_edges_and_the_double_precision_weights() {
        let image: Vec<f32> = vec![0., 1., 2., 3., 4., 5., 6., 7., 8.];
        let smooth = linear_smooth(&image, 3, 3, 0);
        // Interior pixel: four corners at 1/16, four edges at 1/8, centre at 1/4.
        assert_eq!(
            smooth[4],
            (0f32 + 2. + 6. + 8.) / 16. + (1. + 3. + 5. + 7.) / 8. + 4. / 4.
        );
        // Negative indices clamp to index 0, too large ones to the last sample,
        // so the clamped corners repeat instead of contributing nothing.
        assert_eq!(
            smooth[0],
            (0f32 + 1. + 3. + 4.) / 16. + (0. + 0. + 1. + 3.) / 8. + 0. / 4.
        );
        assert_eq!(
            smooth[8],
            (4f32 + 5. + 7. + 8.) / 16. + (5. + 7. + 8. + 8.) / 8. + 8. / 4.
        );
    }

    #[test]
    fn a_single_plan_transform_is_the_image_and_the_descriptor_round_trips() {
        let image: Vec<f32> = (0..81).map(|value| value as f32).collect();
        let pave = transform(&image, 9, 9, 1, TO_PAVE_BSPLINE).unwrap();
        assert_eq!(pave, image);
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("r_rawdata.wave");
        let descriptor =
            WaveDescriptor::new(path.to_string_lossy(), 9, 9, 1, TO_PAVE_BSPLINE, pave.clone());
        let written = descriptor.write(&path).unwrap();
        assert_eq!(written, path);
        assert_eq!(fs::metadata(&written).unwrap().len() as usize, HEADER_SIZE + 81 * 4);
        let read = WaveDescriptor::read(&path).unwrap();
        assert_eq!((read.lines, read.columns, read.plans, read.wave_type), (9, 9, 1, 2));
        assert_eq!(read.data, pave);
    }

    #[test]
    fn transform_rejects_plan_counts_the_c_layer_rejects() {
        // `temp = 2 ** (Nbr_Plan + 2) + 0.5` must not exceed the smaller side.
        assert!(transform(&[0f32; 81], 9, 9, 1, TO_PAVE_LINEAR).is_ok());
        assert_eq!(
            transform(&[0f32; 81], 9, 9, 2, TO_PAVE_LINEAR),
            Err("wavelet_transform_data: bad plane number")
        );
        assert_eq!(
            transform(&[0f32; 81], 9, 9, 1, 7),
            Err("wavelet_transform_data: wrong transform type")
        );
    }

    #[test]
    fn reconstruction_weights_every_plane_and_scales_back_to_word() {
        let pave = vec![1f32, 2., 3., 4., 5., 6., 7., 8.];
        // Planes are accumulated from the coarsest one down, each in float.
        let image = build(&pave, 2, 2, 2, &[2., 3.]);
        assert_eq!(image, vec![17., 22., 27., 32.]);
        assert_eq!(reget_rawdata(&image), vec![17., 22., 27., 32.]);
        // Negative wavelet coefficients clamp to zero, overflow keeps 65535.
        assert_eq!(reget_rawdata(&[-5., 100_000.]), vec![0., 65535.]);
    }

    #[test]
    fn max_plans_matches_the_upstream_truncation() {
        assert_eq!(max_plans(64, 48), 3);
        assert_eq!(max_plans(13, 9), 1);
        assert_eq!(max_plans(1024, 1024), 8);
    }
}
