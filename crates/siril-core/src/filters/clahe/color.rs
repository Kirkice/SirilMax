// SPDX-License-Identifier: GPL-3.0-or-later
// Direct port of OpenCV 4.5.1 color_lab.cpp's default D65 sRGB paths.
// RGB2Lab derives from Mark Ruzon's translation of Yossi Rubner's RGB2Lab.
// See docs/OPENCV-NOTICE.txt.
// lab_tables.bin contains little-endian tables generated using OpenCV 4.5.1
// softfloat operations, not host libm: RGB2Labprev (33^3*3 i16),
// sRGBGammaTab_b (256 u16), LabCbrtTab_b (3072 u16),
// sRGBInvGammaTab_b (4096 u16), LabToYF_b (512 u16),
// splineBuild(sRGBInvGammaTab) (4096 f32). No backend is used at runtime.
const TABLES: &[u8] = include_bytes!("lab_tables.bin");
const GAMMA: usize = 33 * 33 * 33 * 3 * 2;
const CBRT: usize = GAMMA + 256 * 2;
const INV_GAMMA: usize = CBRT + 3072 * 2;
const YF: usize = INV_GAMMA + 4096 * 2;
const SPLINE: usize = YF + 512 * 2;
const XYZ: [[f64; 3]; 3] = [
    [0.412453, 0.357580, 0.180423],
    [0.212671, 0.715160, 0.072169],
    [0.019334, 0.119193, 0.950227],
];
const INVERSE: [[f64; 3]; 3] = [
    [3.240479, -1.537150, -0.498535],
    [-0.969256, 1.875991, 0.041556],
    [0.055648, -0.204043, 1.057311],
];
const WHITE: [f64; 3] = [0.950456, 1.0, 1.088754];
fn u16_at(offset: usize, i: usize) -> i32 {
    let p = offset + i * 2;
    u16::from_le_bytes([TABLES[p], TABLES[p + 1]]) as i32
}
fn descale(x: i32, shift: u32) -> i32 {
    (x + (1 << (shift - 1))) >> shift
}

pub(super) fn rgb_to_lab_byte(rgb: [u8; 3]) -> [u8; 3] {
    let linear = rgb.map(|x| u16_at(GAMMA, x as usize));
    let f: [i32; 3] = std::array::from_fn(|i| {
        let c = XYZ[i].map(|v| (4096.0 * v / WHITE[i]).round_ties_even() as i32);
        u16_at(
            CBRT,
            descale(linear[0] * c[0] + linear[1] * c[1] + linear[2] * c[2], 12) as usize,
        )
    });
    [
        descale(296 * f[1] - ((16 * 255 * 32768 + 50) / 100), 15),
        descale(500 * (f[0] - f[1]) + 128 * 32768, 15),
        descale(200 * (f[1] - f[2]) + 128 * 32768, 15),
    ]
    .map(|x| x.clamp(0, 255) as u8)
}

pub(super) fn lab_to_rgb_byte(lab: [u8; 3]) -> [u8; 3] {
    let y = u16_at(YF, lab[0] as usize * 2);
    let fy = u16_at(YF, lab[0] as usize * 2 + 1);
    let adiv = ((5 * lab[1] as i32 * 53687 + 128) >> 13) - 128 * 16384 / 500;
    let bdiv = ((lab[2] as i32 * 41943 + 16) >> 9) - 128 * 16384 / 200 + 1;
    let to_xz = |i: i32| {
        if i <= 3390 {
            i * 108 / 841 - 16384 * 16 / 116 * 108 / 841
        } else {
            i * i / 16384 * i / 16384
        }
    };
    let xyz = [to_xz(fy + adiv), y, to_xz(fy - bdiv)];
    std::array::from_fn(|i| {
        let c: [i32; 3] =
            std::array::from_fn(|j| (4096.0 * INVERSE[i][j] * WHITE[j]).round_ties_even() as i32);
        let value = descale(c[0] * xyz[0] + c[1] * xyz[1] + c[2] * xyz[2], 14).clamp(0, 4095);
        u16_at(INV_GAMMA, value as usize) as u8
    })
}

pub(super) fn rgb_to_lab(rgb: [f32; 3]) -> [f32; 3] {
    // The upstream table is indexed B,G,R (despite local variable names).
    let v =
        [rgb[2], rgb[1], rgb[0]].map(|x| (x.clamp(0.0, 1.0) * 16384.0).round_ties_even() as usize);
    let base = v.map(|x| x >> 9);
    let frac = v.map(|x| (x >> 5) & 15);
    let mut sums = [0i32; 3];
    for p in 0..2 {
        for q in 0..2 {
            for r in 0..2 {
                let weight = (if p == 0 { 16 - frac[0] } else { frac[0] })
                    * (if q == 0 { 16 - frac[1] } else { frac[1] })
                    * (if r == 0 { 16 - frac[2] } else { frac[2] });
                let index = ((base[0] + p).min(32)
                    + (base[1] + q).min(32) * 33
                    + (base[2] + r).min(32) * 33 * 33)
                    * 3;
                for c in 0..3 {
                    sums[c] += u16_at(0, index + c) * weight as i32;
                }
            }
        }
    }
    let result = sums.map(|x| descale(x, 12) as f32 * (1.0 / 16384.0));
    [
        result[0] * 100.0,
        result[1] * 256.0 - 128.0,
        result[2] * 256.0 - 128.0,
    ]
}
fn spline(value: f32) -> f32 {
    let x = value * 1024.0;
    let i = (x as usize).min(1023);
    let x = x - i as f32;
    let t: [f32; 4] = std::array::from_fn(|j| {
        let p = SPLINE + (i * 4 + j) * 4;
        f32::from_le_bytes(TABLES[p..p + 4].try_into().unwrap())
    });
    // color_lab.cpp's SSE2 baseline v_fma is unfused (unlike Gaussian).
    ((t[3] * x + t[2]) * x + t[1]) * x + t[0]
}

pub(super) fn lab_to_rgb([l, a, b]: [f32; 3], simd: bool) -> [f32; 3] {
    let (y, fy) = if l <= 8.0 {
        let y = if simd { l * (1.0 / 903.3) } else { l / 903.3 };
        (y, 7.787 * y + 16.0 / 116.0)
    } else {
        let fy = if simd {
            (l + 16.0) * (1.0 / 116.0)
        } else {
            (l + 16.0) / 116.0
        };
        (fy * fy * fy, fy)
    };
    let f = if simd {
        [a * (1.0 / 500.0) + fy, b * (-1.0 / 200.0) + fy]
    } else {
        [a / 500.0 + fy, fy - b / 200.0]
    };
    let f = f.map(|x| {
        if x <= 6.0 / 29.0 {
            if simd {
                (x - 16.0 / 116.0) * (1.0 / 7.787)
            } else {
                (x - 16.0 / 116.0) / 7.787
            }
        } else {
            x * x * x
        }
    });
    std::array::from_fn(|i| {
        let c: [f32; 3] = std::array::from_fn(|j| (INVERSE[i][j] * WHITE[j]) as f32);
        let value = if simd {
            c[0] * f[0] + (c[1] * y + c[2] * f[1])
        } else {
            c[0] * f[0] + c[1] * y + c[2] * f[1]
        };
        spline(value.clamp(0.0, 1.0))
    })
}
