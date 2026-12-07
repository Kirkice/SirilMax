// SPDX-License-Identifier: GPL-3.0-or-later
// Port of Siril src/algos/quality.c and quality_float.c (derived from PIPP).
// Copyright (C) 2005-2011 Francois Meyer; (C) 2012-2021 team free-astro.

// Estimate relative image quality from gradients on the smoothed, subsampled crop.
pub(crate) fn estimate(crop: &[f32], edge: usize, integer: bool) -> f64 {
    let mut dval = 0.0;
    let mut block = 3;
    while block <= 5 {
        let count = (edge - 1) / block;
        if count < 2 {
            break;
        }
        let mut data = vec![0.0; count * count];
        let mut peaks = [0.0_f32; 6];
        for y in 0..count {
            for x in 0..count {
                let mut sum = 0.0;
                for yy in 0..block {
                    for xx in 0..block {
                        sum += crop[(y * block + yy) * edge + x * block + xx];
                    }
                }
                let mut value = sum / (block * block) as f32;
                if integer {
                    value = value.round();
                    if y != 0 && y + 1 != count && value > peaks[2] && value < 65530.0 {
                        let slot = if value > peaks[0] {
                            0
                        } else if value > peaks[1] {
                            1
                        } else {
                            2
                        };
                        peaks.copy_within(slot..5, slot + 1);
                        peaks[slot] = value;
                    }
                }
                data[y * count + x] = value;
            }
        }
        if integer {
            let max = (peaks[3..].iter().sum::<f32>() as u32) / 3;
            if max > 0 {
                let factor = 60000.0 / f64::from(max);
                for v in &mut data {
                    *v = (f64::from(*v) * factor).trunc().min(65535.0) as f32;
                }
            }
        }
        let mut smooth = data.clone();
        for y in 1..count - 1 {
            for x in 1..count - 1 {
                let p = y * count + x;
                let a = p - count;
                let b = p + count;
                let v = (data[a - 1] + data[a])
                    + (data[a + 1] + data[p - 1])
                    + (data[p] + data[p + 1])
                    + (data[b - 1] + data[b])
                    + data[b + 1];
                smooth[p] = if integer {
                    (v as u32 / 9) as f32
                } else {
                    v * (1.0 / 9.0)
                };
            }
        }
        let border = (count as f64 * 0.1) as usize + 1;
        let interior = border..count.saturating_sub(border);
        let mut active = vec![false; count * count];
        let threshold = if integer { 10240.0 } else { 0.156863 };
        for y in interior.clone() {
            for x in interior.clone() {
                if smooth[y * count + x] >= threshold {
                    for yy in y - 1..=y + 1 {
                        active[yy * count + x - 1..=yy * count + x + 1].fill(true);
                    }
                }
            }
        }
        let mut sum = 0.0;
        let mut n = 0;
        for y in interior.clone() {
            for x in interior.clone() {
                let p = y * count + x;
                if active[p] {
                    let dx = f64::from(smooth[p] - smooth[p + 1]);
                    let dy = f64::from(smooth[p] - smooth[p + count]);
                    sum += dx * dx + dy * dy;
                    n += 1;
                }
            }
        }
        let q = if n == 0 { -1.0 } else { sum / n as f64 / 10.0 };
        dval += q * (9 / (block * block)) as f64;
        block += 1;
        while edge / block == count {
            block += 1;
        }
    }
    dval.sqrt()
}
