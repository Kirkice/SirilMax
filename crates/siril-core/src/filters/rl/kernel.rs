// SPDX-License-Identifier: GPL-3.0-or-later
// Grouped convolution arithmetic from RawTherapee/Siril deconvolution.cc.

fn conv3(src: &[f32], size: usize, i: usize, j: usize, kernel: &[f32]) -> f32 {
    let c11 = kernel[0 * 3 + 0];
    let c10 = kernel[0 * 3 + 1];
    let c00 = kernel[1 * 3 + 1];

    c11 * (src[(i - 1) * size + (j - 1)]
        + src[(i - 1) * size + (j + 1)]
        + src[(i + 1) * size + (j - 1)]
        + src[(i + 1) * size + (j + 1)])
        + c10
            * (src[(i - 1) * size + (j)]
                + src[(i) * size + (j - 1)]
                + src[(i) * size + (j + 1)]
                + src[(i + 1) * size + (j)])
        + c00 * src[(i) * size + (j)]
}

fn conv5(src: &[f32], size: usize, i: usize, j: usize, kernel: &[f32]) -> f32 {
    let c21 = kernel[0 * 5 + 1];
    let c20 = kernel[0 * 5 + 2];
    let c11 = kernel[1 * 5 + 1];
    let c10 = kernel[1 * 5 + 2];
    let c00 = kernel[2 * 5 + 2];

    c21 * ((src[(i - 2) * size + (j - 1)] + src[(i - 2) * size + (j + 1)])
        + (src[(i - 1) * size + (j - 2)] + src[(i - 1) * size + (j + 2)])
        + (src[(i + 1) * size + (j - 2)] + src[(i + 1) * size + (j + 2)])
        + (src[(i + 2) * size + (j - 1)] + src[(i + 2) * size + (j + 1)]))
        + c20
            * (src[(i - 2) * size + (j)]
                + src[(i) * size + (j - 2)]
                + src[(i) * size + (j + 2)]
                + src[(i + 2) * size + (j)])
        + c11
            * (src[(i - 1) * size + (j - 1)]
                + src[(i - 1) * size + (j + 1)]
                + src[(i + 1) * size + (j - 1)]
                + src[(i + 1) * size + (j + 1)])
        + c10
            * (src[(i - 1) * size + (j)]
                + src[(i) * size + (j - 1)]
                + src[(i) * size + (j + 1)]
                + src[(i + 1) * size + (j)])
        + c00 * src[(i) * size + (j)]
}

fn conv7(src: &[f32], size: usize, i: usize, j: usize, kernel: &[f32]) -> f32 {
    let c31 = kernel[0 * 7 + 2];
    let c30 = kernel[0 * 7 + 3];
    let c22 = kernel[1 * 7 + 1];
    let c21 = kernel[1 * 7 + 2];
    let c20 = kernel[1 * 7 + 3];
    let c11 = kernel[2 * 7 + 2];
    let c10 = kernel[2 * 7 + 3];
    let c00 = kernel[3 * 7 + 3];

    c31 * ((src[(i - 3) * size + (j - 1)] + src[(i - 3) * size + (j + 1)])
        + (src[(i - 1) * size + (j - 3)] + src[(i - 1) * size + (j + 3)])
        + (src[(i + 1) * size + (j - 3)] + src[(i + 1) * size + (j + 3)])
        + (src[(i + 3) * size + (j - 1)] + src[(i + 3) * size + (j + 1)]))
        + c30
            * (src[(i - 3) * size + (j)]
                + src[(i) * size + (j - 3)]
                + src[(i) * size + (j + 3)]
                + src[(i + 3) * size + (j)])
        + c22
            * (src[(i - 2) * size + (j - 2)]
                + src[(i - 2) * size + (j + 2)]
                + src[(i + 2) * size + (j - 2)]
                + src[(i + 2) * size + (j + 2)])
        + c21
            * ((src[(i - 2) * size + (j - 1)] + src[(i - 2) * size + (j + 1)])
                + (src[(i - 1) * size + (j - 2)] + src[(i - 1) * size + (j + 2)])
                + (src[(i + 1) * size + (j - 2)] + src[(i + 1) * size + (j + 2)])
                + (src[(i + 2) * size + (j - 1)] + src[(i + 2) * size + (j + 1)]))
        + c20
            * (src[(i - 2) * size + (j)]
                + src[(i) * size + (j - 2)]
                + src[(i) * size + (j + 2)]
                + src[(i + 2) * size + (j)])
        + c11
            * (src[(i - 1) * size + (j - 1)]
                + src[(i - 1) * size + (j + 1)]
                + src[(i + 1) * size + (j - 1)]
                + src[(i + 1) * size + (j + 1)])
        + c10
            * (src[(i - 1) * size + (j)]
                + src[(i) * size + (j - 1)]
                + src[(i) * size + (j + 1)]
                + src[(i + 1) * size + (j)])
        + c00 * src[(i) * size + (j)]
}

fn conv9(src: &[f32], size: usize, i: usize, j: usize, kernel: &[f32]) -> f32 {
    let c42 = kernel[0 * 9 + 2];
    let c41 = kernel[0 * 9 + 3];
    let c40 = kernel[0 * 9 + 4];
    let c33 = kernel[1 * 9 + 1];
    let c32 = kernel[1 * 9 + 2];
    let c31 = kernel[1 * 9 + 3];
    let c30 = kernel[1 * 9 + 4];
    let c22 = kernel[2 * 9 + 2];
    let c21 = kernel[2 * 9 + 3];
    let c20 = kernel[2 * 9 + 4];
    let c11 = kernel[3 * 9 + 3];
    let c10 = kernel[3 * 9 + 4];
    let c00 = kernel[4 * 9 + 4];

    c42 * ((src[(i - 4) * size + (j - 2)] + src[(i - 4) * size + (j + 2)])
        + (src[(i - 2) * size + (j - 4)] + src[(i - 2) * size + (j + 4)])
        + (src[(i + 2) * size + (j - 4)] + src[(i + 2) * size + (j + 4)])
        + (src[(i + 4) * size + (j - 2)] + src[(i + 4) * size + (j + 2)]))
        + c41
            * ((src[(i - 4) * size + (j - 1)] + src[(i - 4) * size + (j + 1)])
                + (src[(i - 1) * size + (j - 4)] + src[(i - 1) * size + (j + 4)])
                + (src[(i + 1) * size + (j - 4)] + src[(i + 1) * size + (j + 4)])
                + (src[(i + 4) * size + (j - 1)] + src[(i + 4) * size + (j + 1)]))
        + c40
            * (src[(i - 4) * size + (j)]
                + src[(i) * size + (j - 4)]
                + src[(i) * size + (j + 4)]
                + src[(i + 4) * size + (j)])
        + c33
            * (src[(i - 3) * size + (j - 3)]
                + src[(i - 3) * size + (j + 3)]
                + src[(i + 3) * size + (j - 3)]
                + src[(i + 3) * size + (j + 3)])
        + c32
            * ((src[(i - 3) * size + (j - 2)] + src[(i - 3) * size + (j + 2)])
                + (src[(i - 2) * size + (j - 3)] + src[(i - 2) * size + (j + 3)])
                + (src[(i + 2) * size + (j - 3)] + src[(i + 2) * size + (j + 3)])
                + (src[(i + 3) * size + (j - 2)] + src[(i + 3) * size + (j + 2)]))
        + c31
            * ((src[(i - 3) * size + (j - 1)] + src[(i - 3) * size + (j + 1)])
                + (src[(i - 1) * size + (j - 3)] + src[(i - 1) * size + (j + 3)])
                + (src[(i + 1) * size + (j - 3)] + src[(i + 1) * size + (j + 3)])
                + (src[(i + 3) * size + (j - 1)] + src[(i + 3) * size + (j + 1)]))
        + c30
            * (src[(i - 3) * size + (j)]
                + src[(i) * size + (j - 3)]
                + src[(i) * size + (j + 3)]
                + src[(i + 3) * size + (j)])
        + c22
            * (src[(i - 2) * size + (j - 2)]
                + src[(i - 2) * size + (j + 2)]
                + src[(i + 2) * size + (j - 2)]
                + src[(i + 2) * size + (j + 2)])
        + c21
            * ((src[(i - 2) * size + (j - 1)] + src[(i - 2) * size + (j + 1)])
                + (src[(i - 1) * size + (j - 2)] + src[(i - 1) * size + (j + 2)])
                + (src[(i + 1) * size + (j - 2)] + src[(i + 1) * size + (j + 2)])
                + (src[(i + 2) * size + (j - 1)] + src[(i + 2) * size + (j + 1)]))
        + c20
            * (src[(i - 2) * size + (j)]
                + src[(i) * size + (j - 2)]
                + src[(i) * size + (j + 2)]
                + src[(i + 2) * size + (j)])
        + c11
            * (src[(i - 1) * size + (j - 1)]
                + src[(i - 1) * size + (j + 1)]
                + src[(i + 1) * size + (j - 1)]
                + src[(i + 1) * size + (j + 1)])
        + c10
            * (src[(i - 1) * size + (j)]
                + src[(i) * size + (j - 1)]
                + src[(i) * size + (j + 1)]
                + src[(i + 1) * size + (j)])
        + c00 * src[(i) * size + (j)]
}

fn conv13(src: &[f32], size: usize, i: usize, j: usize, kernel: &[f32]) -> f32 {
    let c60 = kernel[0 * 13 + 6];
    let c53 = kernel[1 * 13 + 3];
    let c52 = kernel[1 * 13 + 4];
    let c51 = kernel[1 * 13 + 5];
    let c50 = kernel[1 * 13 + 6];
    let c44 = kernel[2 * 13 + 2];
    let c42 = kernel[2 * 13 + 4];
    let c41 = kernel[2 * 13 + 5];
    let c40 = kernel[2 * 13 + 6];
    let c33 = kernel[3 * 13 + 3];
    let c32 = kernel[3 * 13 + 4];
    let c31 = kernel[3 * 13 + 5];
    let c30 = kernel[3 * 13 + 6];
    let c22 = kernel[4 * 13 + 4];
    let c21 = kernel[4 * 13 + 5];
    let c20 = kernel[4 * 13 + 6];
    let c11 = kernel[5 * 13 + 5];
    let c10 = kernel[5 * 13 + 6];
    let c00 = kernel[6 * 13 + 6];

    c60 * (src[(i - 6) * size + (j)]
        + src[(i) * size + (j - 6)]
        + src[(i) * size + (j + 6)]
        + src[(i + 6) * size + (j)])
        + c53
            * ((src[(i - 5) * size + (j - 3)] + src[(i - 5) * size + (j + 3)])
                + (src[(i - 3) * size + (j - 5)] + src[(i - 3) * size + (j + 5)])
                + (src[(i + 3) * size + (j - 5)] + src[(i + 3) * size + (j + 5)])
                + (src[(i + 5) * size + (j - 3)] + src[(i + 5) * size + (j + 3)]))
        + c52
            * ((src[(i - 5) * size + (j - 2)] + src[(i - 5) * size + (j + 2)])
                + (src[(i - 2) * size + (j - 5)] + src[(i - 2) * size + (j + 5)])
                + (src[(i + 2) * size + (j - 5)] + src[(i + 2) * size + (j + 5)])
                + (src[(i + 5) * size + (j - 2)] + src[(i + 5) * size + (j + 2)]))
        + c51
            * ((src[(i - 5) * size + (j - 1)] + src[(i - 5) * size + (j + 1)])
                + (src[(i - 1) * size + (j - 5)] + src[(i - 1) * size + (j + 5)])
                + (src[(i + 1) * size + (j - 5)] + src[(i + 1) * size + (j + 5)])
                + (src[(i + 5) * size + (j - 1)] + src[(i + 5) * size + (j + 1)]))
        + c50
            * ((src[(i - 5) * size + (j)]
                + src[(i) * size + (j - 5)]
                + src[(i) * size + (j + 5)]
                + src[(i + 5) * size + (j)])
                + ((src[(i - 4) * size + (j - 3)] + src[(i - 4) * size + (j + 3)])
                    + (src[(i - 3) * size + (j - 4)] + src[(i - 3) * size + (j + 4)])
                    + (src[(i + 3) * size + (j - 4)] + src[(i + 3) * size + (j + 4)])
                    + (src[(i + 4) * size + (j - 3)] + src[(i + 4) * size + (j + 3)])))
        + c44
            * (src[(i - 4) * size + (j - 4)]
                + src[(i - 4) * size + (j + 4)]
                + src[(i + 4) * size + (j - 4)]
                + src[(i + 4) * size + (j + 4)])
        + c42
            * ((src[(i - 4) * size + (j - 2)] + src[(i - 4) * size + (j + 2)])
                + (src[(i - 2) * size + (j - 4)] + src[(i - 2) * size + (j + 4)])
                + (src[(i + 2) * size + (j - 4)] + src[(i + 2) * size + (j + 4)])
                + (src[(i + 4) * size + (j - 2)] + src[(i + 4) * size + (j + 2)]))
        + c41
            * ((src[(i - 4) * size + (j - 1)] + src[(i - 4) * size + (j + 1)])
                + (src[(i - 1) * size + (j - 4)] + src[(i - 1) * size + (j + 4)])
                + (src[(i + 1) * size + (j - 4)] + src[(i + 1) * size + (j + 4)])
                + (src[(i + 4) * size + (j - 1)] + src[(i + 4) * size + (j + 1)]))
        + c40
            * (src[(i - 4) * size + (j)]
                + src[(i) * size + (j - 4)]
                + src[(i) * size + (j + 4)]
                + src[(i + 4) * size + (j)])
        + c33
            * (src[(i - 3) * size + (j - 3)]
                + src[(i - 3) * size + (j + 3)]
                + src[(i + 3) * size + (j - 3)]
                + src[(i + 3) * size + (j + 3)])
        + c32
            * ((src[(i - 3) * size + (j - 2)] + src[(i - 3) * size + (j + 2)])
                + (src[(i - 2) * size + (j - 3)] + src[(i - 2) * size + (j + 3)])
                + (src[(i + 2) * size + (j - 3)] + src[(i + 2) * size + (j + 3)])
                + (src[(i + 3) * size + (j - 2)] + src[(i + 3) * size + (j + 2)]))
        + c31
            * ((src[(i - 3) * size + (j - 1)] + src[(i - 3) * size + (j + 1)])
                + (src[(i - 1) * size + (j - 3)] + src[(i - 1) * size + (j + 3)])
                + (src[(i + 1) * size + (j - 3)] + src[(i + 1) * size + (j + 3)])
                + (src[(i + 3) * size + (j - 1)] + src[(i + 3) * size + (j + 1)]))
        + c30
            * (src[(i - 3) * size + (j)]
                + src[(i) * size + (j - 3)]
                + src[(i) * size + (j + 3)]
                + src[(i + 3) * size + (j)])
        + c22
            * (src[(i - 2) * size + (j - 2)]
                + src[(i - 2) * size + (j + 2)]
                + src[(i + 2) * size + (j - 2)]
                + src[(i + 2) * size + (j + 2)])
        + c21
            * ((src[(i - 2) * size + (j - 1)] + src[(i - 2) * size + (j + 1)])
                + (src[(i - 1) * size + (j - 2)] + src[(i - 1) * size + (j + 2)])
                + (src[(i + 1) * size + (j - 2)] + src[(i + 1) * size + (j + 2)])
                + (src[(i + 2) * size + (j - 1)] + src[(i + 2) * size + (j + 1)]))
        + c20
            * (src[(i - 2) * size + (j)]
                + src[(i) * size + (j - 2)]
                + src[(i) * size + (j + 2)]
                + src[(i + 2) * size + (j)])
        + c11
            * (src[(i - 1) * size + (j - 1)]
                + src[(i - 1) * size + (j + 1)]
                + src[(i + 1) * size + (j - 1)]
                + src[(i + 1) * size + (j + 1)])
        + c10
            * (src[(i - 1) * size + (j)]
                + src[(i) * size + (j - 1)]
                + src[(i) * size + (j + 1)]
                + src[(i + 1) * size + (j)])
        + c00 * src[(i) * size + (j)]
}

pub(super) fn convolve(
    src: &[f32],
    size: usize,
    i: usize,
    j: usize,
    kernel: &[f32],
    n: usize,
) -> f32 {
    match n {
        3 => conv3(src, size, i, j, kernel),
        5 => conv5(src, size, i, j, kernel),
        7 => conv7(src, size, i, j, kernel),
        9 => conv9(src, size, i, j, kernel),
        13 => conv13(src, size, i, j, kernel),
        _ => unreachable!(),
    }
}
