//! IGV port from the x86/SSE2 path of librtprocess's `src/demosaic/igv.cc`.
//! Copyright (c) 2004–2010 Gabor Horvath and 2007–2013 Luis Sanz Rodriguez.
//! Adapted by Jacques Desmis and Ingo Weyrich. GPL-3.0-or-later.

use super::{bayerborder_demosaic, fc, lmmse::median3};

const EPS: f32 = 1e-5;
const MAX: f32 = 65535.0;

fn integrated_variance(p: [f32; 7]) -> (f32, f32) {
    let [a, b, c, d, e, f, g] = p;
    let sq = |x: f32| x * x;
    let var = (EPS
        + 78.0 * sq(d)
        + 69.0 * (sq(c) + sq(e))
        + 51.0 * (sq(b) + sq(f))
        + 21.0 * (sq(a) + sq(g))
        - 6.0 * sq(c + d + e)
        - 10.0 * (sq(b + c + d) + sq(d + e + f))
        - 7.0 * (sq(a + b + c) + sq(e + f + g)))
    .clamp(0.0, 1.0);
    (var, median3(0.725 * d + 0.1375 * c + 0.1375 * e, c, e))
}

pub(super) fn demosaic(
    w: usize,
    h: usize,
    raw: &[f32],
    red: &mut [f32],
    green: &mut [f32],
    blue: &mut [f32],
    filter: [usize; 4],
) {
    bayerborder_demosaic(w, h, 8, raw, red, green, blue, filter);
    if w <= 16 || h <= 16 {
        return;
    }
    let n = (w * h).div_ceil(2);
    let mut rgb = [vec![0.0; n], vec![0.0; n]];
    let mut chroma = [vec![0.0; n], vec![0.0; n]];
    let mut diff = [vec![0.0; n], vec![0.0; n]];
    // The parent algorithm stores adjacent CFA samples in two separate planes.
    for y in 0..h {
        for x in 0..w {
            let i = y * w + x;
            rgb[fc(filter, y, x) & 1][(y * w + (x & !1)) / 2] = raw[i].clamp(0.0, MAX);
        }
    }
    let v = w as isize;
    let rb_start = |y, border| border + (fc(filter, y, 1) & 1);
    for y in 5..h - 5 {
        for x in (rb_start(y, 5)..w - 5).step_by(2) {
            let i = (y * w + x) as isize;
            let j = i / 2;
            let g = |d| rgb[1][((i + d) / 2) as usize];
            let c = |d| rgb[0][(j + d) as usize];
            let directional = |d| {
                let grad = EPS + ((g(d) - g(3 * d)).abs() + (c(0) - c(d)).abs()) / MAX;
                let value = (23.0 * g(d) + 23.0 * g(3 * d) + g(5 * d) + g(-d) + 40.0 * c(0)
                    - 32.0 * c(d)
                    - 8.0 * c(2 * d))
                    / 3145680.0;
                (grad, value.clamp(0.0, 1.0))
            };
            let (ng, nv) = directional(-v);
            let (eg, ev) = directional(1);
            let (wg, wv) = directional(-1);
            let (sg, sv) = directional(v);
            diff[0][j as usize] = (sg * nv + ng * sv) / (ng + sg) - c(0) / MAX;
            diff[1][j as usize] = (wg * ev + eg * wv) / (eg + wg) - c(0) / MAX;
        }
    }
    for y in 7..h - 7 {
        for x in (rb_start(y, 7)..w - 7).step_by(2) {
            let j = ((y * w + x) / 2) as isize;
            let (ng, nv) = integrated_variance(std::array::from_fn(|k| {
                diff[0][(j + (k as isize - 3) * v) as usize]
            }));
            let (eg, ev) = integrated_variance(std::array::from_fn(|k| {
                diff[1][(j + k as isize - 3) as usize]
            }));
            let chrominance = (eg * nv + ng * ev) / (ng + eg);
            chroma[fc(filter, y, x) / 2][j as usize] = chrominance;
            rgb[0][j as usize] += MAX * chrominance;
        }
    }
    for y in 7..h - 7 {
        for x in (rb_start(y, 7)..w - 7).step_by(2) {
            let i = (y * w + x) as isize;
            let c = 1 - fc(filter, y, x) / 2;
            let get = |d| chroma[c][((i + d) / 2) as usize];
            let weight =
                |a, b, c, d| 1.0 / (EPS + (get(a) - get(b)).abs() + (get(c) - get(d)).abs());
            let nw = weight(-v - 1, -3 * v - 3, v + 1, -3 * v - 3);
            let ne = weight(-v + 1, -3 * v + 3, v - 1, -3 * v + 3);
            let sw = weight(v - 1, 3 * v + 3, -v + 1, 3 * v - 3);
            let se = weight(v + 1, 3 * v - 3, -v - 1, 3 * v + 3);
            let med = |dy, dx| median3(get(dy + dx), get(3 * dy + dx), get(dy + 3 * dx));
            let value = (nw * med(-v, -1) + ne * med(-v, 1) + sw * med(v, -1) + se * med(v, 1))
                / (nw + ne + sw + se);
            chroma[c][i as usize / 2] = value;
        }
    }
    // The directional differences are no longer needed; use their storage
    // for the interpolated chroma at the original green sites.
    for c in 0..2 {
        for y in 7..h - 7 {
            for x in (7 + (fc(filter, y, 0) & 1)..w - 7).step_by(2) {
                let i = (y * w + x) as isize;
                let get = |d| chroma[c][((i + d) / 2) as usize];
                let weight = |d: isize| {
                    1.0 / (EPS + (get(d) - get(3 * d)).abs() + (get(-d) - get(3 * d)).abs())
                };
                let (ng, eg, wg, sg) = (weight(-v), weight(1), weight(-1), weight(v));
                diff[c][i as usize / 2] =
                    (ng * get(-v) + eg * get(1) + wg * get(-1) + sg * get(v)) / (ng + eg + wg + sg);
            }
        }
    }
    for y in 8..h - 8 {
        for x in 8..w - 8 {
            let i = y * w + x;
            let is_green = fc(filter, y, x) & 1;
            let planes = if is_green == 1 { &diff } else { &chroma };
            let g = rgb[is_green][i / 2];
            red[i] = (g - MAX * planes[0][i / 2]).clamp(0.0, MAX);
            green[i] = g.clamp(0.0, MAX);
            blue[i] = (g - MAX * planes[1][i / 2]).clamp(0.0, MAX);
        }
    }
}
