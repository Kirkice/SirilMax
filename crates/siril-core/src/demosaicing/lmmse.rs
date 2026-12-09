//! LMMSE port from librtprocess's `src/demosaic/lmmse.cc`.
//! Copyright (c) 2004–2010 Gabor Horvath; adapted by Jacques Desmis
//! and Ingo Weyrich. GPL-3.0-or-later.

use super::{fc, sleef};

#[inline]
fn clip_f32(v: f32) -> f32 {
    v.clamp(0.0, 65535.0)
}

#[inline]
fn lim_f32(v: f32, lo: f32, hi: f32) -> f32 {
    v.clamp(lo, hi)
}

#[inline]
pub(super) fn median3(a: f32, b: f32, c: f32) -> f32 {
    a.min(b).max(c.min(a.max(b)))
}

#[inline]
fn median9(mut v: [f32; 9]) -> f32 {
    v.sort_by(|a, b| a.total_cmp(b));
    v[4]
}

// ---------------------------------------------------------------------------
// LMMSE (`lmmse.cc`) — iterations = 2 (Siril default)
// ---------------------------------------------------------------------------

struct LutF {
    data: Vec<f32>,
    clip_below: bool,
    clip_above: bool,
}

impl LutF {
    fn new(size: usize, clip_below: bool, clip_above: bool) -> Self {
        Self {
            data: vec![0.0_f32; size],
            clip_below,
            clip_above,
        }
    }

    #[inline]
    fn get(&self, index: f32) -> f32 {
        let upper = self.data.len() - 1;
        let maxs = (self.data.len() - 2) as i32;
        let mut idx = index as i32;
        if index < 0.0_f32 {
            if self.clip_below {
                return self.data[0];
            }
            idx = 0;
        } else if idx > maxs {
            if self.clip_above {
                return self.data[upper];
            }
            idx = maxs;
        }
        let diff = index - idx as f32;
        let p1 = self.data[idx as usize];
        let p2 = self.data[idx as usize + 1] - p1;
        p1 + p2 * diff
    }
}

pub(crate) fn lmmse_demosaic(
    w: usize,
    h: usize,
    raw: &[f32],
    red: &mut [f32],
    green: &mut [f32],
    blue: &mut [f32],
    filter: [usize; 4],
) {
    let iterations: i32 = 2; // Siril passes 2
    const BA: usize = 4;
    let rr1 = h + 2 * BA;
    let cc1 = w + 2 * BA;
    let w1 = cc1;
    let w2 = 2 * w1;
    let w3 = 3 * w1;
    let w4 = 4 * w1;

    let mut h0 = 1.0_f32;
    let mut h1 = (-1.0_f32 / 8.0_f32).exp();
    let mut h2 = (-4.0_f32 / 8.0_f32).exp();
    let mut h3 = (-9.0_f32 / 8.0_f32).exp();
    let mut h4 = (-16.0_f32 / 8.0_f32).exp();
    let hs = h0 + 2.0_f32 * (h1 + h2 + h3 + h4);
    h0 /= hs;
    h1 /= hs;
    h2 /= hs;
    h3 /= hs;
    h4 /= hs;

    let iter = (iterations - 1).max(0) as usize;
    let apply_gamma = iterations > 0;

    let plane_len = rr1 * cc1;
    let mut qix = [
        vec![0.0_f32; plane_len],
        vec![0.0_f32; plane_len],
        vec![0.0_f32; plane_len],
        vec![0.0_f32; plane_len],
        vec![0.0_f32; plane_len],
    ];

    let mut gamtab = LutF::new(65536, true, true);
    if apply_gamma {
        for i in 0..65536 {
            let x = i as f32 / 65535.0_f32;
            gamtab.data[i] = if x <= 0.001867_f32 {
                x * 17.0_f32
            } else {
                1.044445_f32 * sleef::exp(sleef::log(x) / 2.4) - 0.044445_f32
            };
        }
    } else {
        for i in 0..65536 {
            gamtab.data[i] = i as f32 / 65535.0_f32;
        }
    }

    // Fill qix[4] with gamma-mapped rawData
    for rrr in BA..rr1 - BA {
        let row = rrr - BA;
        for ccc in BA..cc1 - BA {
            let col = ccc - BA;
            qix[4][rrr * cc1 + ccc] = gamtab.get(raw[row * w + col]);
        }
    }

    // G - R(B)
    for rr in 2..rr1 - 2 {
        // at R(B) location
        let mut cc = 2 + (fc(filter, rr, 2) & 1);
        while cc < cc1 - 2 {
            let idx = rr * cc1 + cc;
            let q4_center = qix[4][idx];
            let v0 = 0.0625_f32
                * (qix[4][idx - w1 - 1]
                    + qix[4][idx - w1 + 1]
                    + qix[4][idx + w1 - 1]
                    + qix[4][idx + w1 + 1])
                + 0.25_f32 * q4_center;
            // horizontal
            let mut gh = -0.25_f32 * (qix[4][idx - 2] + qix[4][idx + 2])
                + 0.5_f32 * (qix[4][idx - 1] + q4_center + qix[4][idx + 1]);
            let y_h = v0 + 0.5_f32 * gh;
            if q4_center > 1.75_f32 * y_h {
                gh = median3(gh, qix[4][idx - 1], qix[4][idx + 1]);
            } else {
                gh = lim_f32(gh, 0.0_f32, 1.0_f32);
            }
            qix[0][idx] = gh - q4_center;

            // vertical
            let mut gv = -0.25_f32 * (qix[4][idx - w2] + qix[4][idx + w2])
                + 0.5_f32 * (qix[4][idx - w1] + q4_center + qix[4][idx + w1]);
            let y_v = v0 + 0.5_f32 * gv;
            if q4_center > 1.75_f32 * y_v {
                gv = median3(gv, qix[4][idx - w1], qix[4][idx + w1]);
            } else {
                gv = lim_f32(gv, 0.0_f32, 1.0_f32);
            }
            qix[1][idx] = gv - q4_center;
            cc += 2;
        }
        // at G location
        let mut ccc = 2 + (fc(filter, rr, 3) & 1);
        while ccc < cc1 - 2 {
            let idx = rr * cc1 + ccc;
            let q4_center = qix[4][idx];
            let gh = 0.25_f32 * (qix[4][idx - 2] + qix[4][idx + 2])
                - 0.5_f32 * (qix[4][idx - 1] + q4_center + qix[4][idx + 1]);
            let gv = 0.25_f32 * (qix[4][idx - w2] + qix[4][idx + w2])
                - 0.5_f32 * (qix[4][idx - w1] + q4_center + qix[4][idx + w1]);
            qix[0][idx] = lim_f32(gh, -1.0_f32, 0.0_f32) + q4_center;
            qix[1][idx] = lim_f32(gv, -1.0_f32, 0.0_f32) + q4_center;
            ccc += 2;
        }
    }

    // Low pass filter on differential colors
    for rr in 4..rr1 - 4 {
        for cc in 4..cc1 - 4 {
            let idx = rr * cc1 + cc;
            qix[2][idx] = h0 * qix[0][idx]
                + h1 * (qix[0][idx - 1] + qix[0][idx + 1])
                + h2 * (qix[0][idx - 2] + qix[0][idx + 2])
                + h3 * (qix[0][idx - 3] + qix[0][idx + 3])
                + h4 * (qix[0][idx - 4] + qix[0][idx + 4]);
            qix[3][idx] = h0 * qix[1][idx]
                + h1 * (qix[1][idx - w1] + qix[1][idx + w1])
                + h2 * (qix[1][idx - w2] + qix[1][idx + w2])
                + h3 * (qix[1][idx - w3] + qix[1][idx + w3])
                + h4 * (qix[1][idx - w4] + qix[1][idx + w4]);
        }
    }

    // Interpolate G - R(B) at R(B)
    for rr in 4..rr1 - 4 {
        let mut cc = 4 + (fc(filter, rr, 4) & 1);
        while cc < cc1 - 4 {
            let idx = rr * cc1 + cc;
            // horizontal
            let p = [
                qix[2][idx - 4],
                qix[2][idx - 3],
                qix[2][idx - 2],
                qix[2][idx - 1],
                qix[2][idx],
                qix[2][idx + 1],
                qix[2][idx + 2],
                qix[2][idx + 3],
                qix[2][idx + 4],
            ];
            let mu = (p[0] + p[1] + p[2] + p[3] + p[4] + p[5] + p[6] + p[7] + p[8]) / 9.0_f32;
            let mut vx = 1e-7_f32;
            for &pv in &p {
                let d = pv - mu;
                vx += d * d;
            }
            let d0 = [
                p[0] - qix[0][idx - 4],
                p[1] - qix[0][idx - 3],
                p[2] - qix[0][idx - 2],
                p[3] - qix[0][idx - 1],
                p[4] - qix[0][idx],
                p[5] - qix[0][idx + 1],
                p[6] - qix[0][idx + 2],
                p[7] - qix[0][idx + 3],
                p[8] - qix[0][idx + 4],
            ];
            let mut vn = 1e-7_f32;
            for &dv in &d0 {
                vn += dv * dv;
            }
            let xh = (qix[0][idx] * vx + qix[2][idx] * vn) / (vx + vn);
            let vh = vx * vn / (vx + vn);

            // vertical
            let pv = [
                qix[3][idx - w4],
                qix[3][idx - w3],
                qix[3][idx - w2],
                qix[3][idx - w1],
                qix[3][idx],
                qix[3][idx + w1],
                qix[3][idx + w2],
                qix[3][idx + w3],
                qix[3][idx + w4],
            ];
            let mu =
                (pv[0] + pv[1] + pv[2] + pv[3] + pv[4] + pv[5] + pv[6] + pv[7] + pv[8]) / 9.0_f32;
            let mut vx = 1e-7_f32;
            for &v in &pv {
                let d = v - mu;
                vx += d * d;
            }
            let d1 = [
                pv[0] - qix[1][idx - w4],
                pv[1] - qix[1][idx - w3],
                pv[2] - qix[1][idx - w2],
                pv[3] - qix[1][idx - w1],
                pv[4] - qix[1][idx],
                pv[5] - qix[1][idx + w1],
                pv[6] - qix[1][idx + w2],
                pv[7] - qix[1][idx + w3],
                pv[8] - qix[1][idx + w4],
            ];
            let mut vn = 1e-7_f32;
            for &dv in &d1 {
                vn += dv * dv;
            }
            let xv = (qix[1][idx] * vx + qix[3][idx] * vn) / (vx + vn);
            let vv = vx * vn / (vx + vn);

            qix[4][idx] = (xh * vv + xv * vh) / (vh + vv);
            cc += 2;
        }
    }

    // Copy CFA values
    for rr in 0..rr1 {
        let row = rr as isize - BA as isize;
        for cc in 0..cc1 {
            let col = cc as isize - BA as isize;
            let c = fc(filter, rr, cc);
            let idx = rr * cc1 + cc;
            if row >= 0 && (row as usize) < h && col >= 0 && (col as usize) < w {
                qix[c][idx] = gamtab.get(raw[row as usize * w + col as usize]);
            } else {
                qix[c][idx] = 0.0_f32;
            }
            if c != 1 {
                qix[1][idx] = qix[c][idx] + qix[4][idx];
            }
        }
    }

    // Bilinear interpolation for R/B at G location
    for rr in 1..rr1 - 1 {
        let mut cc = 1 + (fc(filter, rr, 2) & 1);
        let c_start = fc(filter, rr, cc + 1);
        while cc < cc1 - 1 {
            let idx = rr * cc1 + cc;
            let c = c_start;
            qix[c][idx] = qix[1][idx]
                + 0.5_f32 * (qix[c][idx - 1] - qix[1][idx - 1] + qix[c][idx + 1] - qix[1][idx + 1]);
            let c2 = 2 - c;
            qix[c2][idx] = qix[1][idx]
                + 0.5_f32
                    * (qix[c2][idx - w1] - qix[1][idx - w1] + qix[c2][idx + w1] - qix[1][idx + w1]);
            cc += 2;
        }
    }

    // Interpolate R/B at B/R location
    for rr in 1..rr1 - 1 {
        let mut cc = 1 + (fc(filter, rr, 1) & 1);
        let c = 2 - fc(filter, rr, cc);
        while cc < cc1 - 1 {
            let idx = rr * cc1 + cc;
            qix[c][idx] = qix[1][idx]
                + 0.25_f32
                    * (qix[c][idx - w1] - qix[1][idx - w1] + qix[c][idx - 1] - qix[1][idx - 1]
                        + qix[c][idx + 1]
                        - qix[1][idx + 1]
                        + qix[c][idx + w1]
                        - qix[1][idx + w1]);
            cc += 2;
        }
    }

    // Median filter passes
    for _pass in 0..iter {
        for rr in 1..rr1 - 1 {
            for c in [0usize, 2usize] {
                let d = c + 3 - if c == 0 { 0 } else { 1 };
                for cc in 1..cc1 - 1 {
                    let idx = rr * cc1 + cc;
                    let p = [
                        qix[c][idx - w1 - 1] - qix[1][idx - w1 - 1],
                        qix[c][idx - w1] - qix[1][idx - w1],
                        qix[c][idx - w1 + 1] - qix[1][idx - w1 + 1],
                        qix[c][idx - 1] - qix[1][idx - 1],
                        qix[c][idx] - qix[1][idx],
                        qix[c][idx + 1] - qix[1][idx + 1],
                        qix[c][idx + w1 - 1] - qix[1][idx + w1 - 1],
                        qix[c][idx + w1] - qix[1][idx + w1],
                        qix[c][idx + w1 + 1] - qix[1][idx + w1 + 1],
                    ];
                    qix[d][idx] = median9(p);
                }
            }
        }

        for rr in 0..rr1 {
            let row_off = rr * cc1;
            let c0 = fc(filter, rr, 0);
            let c1 = fc(filter, rr, 1);
            if c0 == 1 {
                let c1 = 2 - c1;
                let d = c1 + 3 - if c1 == 0 { 0 } else { 1 };
                let mut cc = 0;
                while cc + 1 < cc1 {
                    let i0 = row_off + cc;
                    qix[0][i0] = qix[1][i0] + qix[3][i0];
                    qix[2][i0] = qix[1][i0] + qix[4][i0];
                    let i1 = i0 + 1;
                    qix[c1][i1] = qix[1][i1] + qix[d][i1];
                    qix[1][i1] = 0.5_f32 * (qix[0][i1] - qix[3][i1] + qix[2][i1] - qix[4][i1]);
                    cc += 2;
                }
                if cc < cc1 {
                    let i0 = row_off + cc;
                    qix[0][i0] = qix[1][i0] + qix[3][i0];
                    qix[2][i0] = qix[1][i0] + qix[4][i0];
                }
            } else {
                let c0 = 2 - c0;
                let d = c0 + 3 - if c0 == 0 { 0 } else { 1 };
                let mut cc = 0;
                while cc + 1 < cc1 {
                    let i0 = row_off + cc;
                    qix[c0][i0] = qix[1][i0] + qix[d][i0];
                    qix[1][i0] = 0.5_f32 * (qix[0][i0] - qix[3][i0] + qix[2][i0] - qix[4][i0]);
                    let i1 = i0 + 1;
                    qix[0][i1] = qix[1][i1] + qix[3][i1];
                    qix[2][i1] = qix[1][i1] + qix[4][i1];
                    cc += 2;
                }
                if cc < cc1 {
                    let i0 = row_off + cc;
                    qix[c0][i0] = qix[1][i0] + qix[d][i0];
                    qix[1][i0] = 0.5_f32 * (qix[0][i0] - qix[3][i0] + qix[2][i0] - qix[4][i0]);
                }
            }
        }
    }

    // Inverse gamma LUT
    if apply_gamma {
        for i in 0..65536 {
            let x = i as f32 / 65535.0_f32;
            gamtab.data[i] = 65535.0_f32
                * if x <= 0.031746_f32 {
                    x / 17.0_f32
                } else {
                    sleef::exp(sleef::log((x + 0.044445) / 1.044445) * 2.4)
                };
        }
        gamtab.clip_below = false;
        gamtab.clip_above = false;
    } else {
        for i in 0..65536 {
            gamtab.data[i] = i as f32;
        }
    }

    // Copy result back
    for row in 0..h {
        let rr = row + BA;
        for col in 0..w {
            let cc = col + BA;
            let c = fc(filter, row, col);
            let out_idx = row * w + col;
            let q_idx = rr * cc1 + cc;
            let raw_clip = clip_f32(raw[out_idx]);
            red[out_idx] = if c == 0 {
                raw_clip
            } else {
                gamtab.get(65535.0_f32 * qix[0][q_idx])
            };
            green[out_idx] = if c == 1 {
                raw_clip
            } else {
                gamtab.get(65535.0_f32 * qix[1][q_idx])
            };
            blue[out_idx] = if c == 2 {
                raw_clip
            } else {
                gamtab.get(65535.0_f32 * qix[2][q_idx])
            };
        }
    }
}
