// SPDX-License-Identifier: GPL-2.0-or-later
// Rank-zero DFT/RDFT planning from FFTW 3.3.8 rdft/{dft-r2hc,rank0,
// vrank3-transpose,vrank-geq1}.c and kernel/tensor7.c.
// Copyright (c) 2003, 2007-14 Matteo Frigo
// Copyright (c) 2003, 2007-14 Massachusetts Institute of Technology

use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use rustfft::num_complex::Complex32;

#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub(super) struct Dim {
    pub n: usize,
    pub input: usize,
    pub output: usize,
}

#[derive(Clone, Copy, Eq, PartialEq, Hash)]
pub(super) struct Limits {
    pub no_slow: bool,
    pub no_ugly: bool,
    pub no_vrank_splits: bool,
}

pub(super) struct Plan {
    pub cost: f64,
    dims: Vec<Dim>,
    swap: bool,
    movement: Movement,
}

enum Movement {
    Nop,
    Copy,
    Identity,
    Square,
    // Each cycle lists source, destination, destination's destination, ... .
    // Metadata is prepared once; execution needs only one complex temporary.
    Cycles,
}
pub(super) struct Copy {
    plan: Rc<Plan>,
    cycles: Vec<usize>,
    cycle_ends: Vec<usize>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
struct ScalarDim {
    n: usize,
    input: isize,
    output: isize,
}

type Key = (Vec<ScalarDim>, bool, Limits);

#[derive(Default)]
struct Estimator {
    cache: HashMap<Key, Option<f64>>,
}

// The native merge first orders by input stride, merges only signed contiguous
// pairs, then restores the canonical two-stride ordering. A one-pass merge in
// canonical order misses dimensions separated by their output strides.
fn normalize(mut dims: Vec<ScalarDim>) -> Vec<ScalarDim> {
    dims.retain(|d| d.n != 1);
    if dims.len() <= 1 {
        return dims;
    }
    dims.sort_by_key(|d| std::cmp::Reverse(d.input.unsigned_abs()));
    let mut merged: Vec<ScalarDim> = Vec::with_capacity(dims.len());
    for d in dims {
        if let Some(last) = merged.last_mut() {
            if last.input == d.input * d.n as isize && last.output == d.output * d.n as isize {
                last.n *= d.n;
                last.input = d.input;
                last.output = d.output;
                continue;
            }
        }
        merged.push(d);
    }
    merged.sort_by(|a, b| {
        let ai = a.input.unsigned_abs();
        let ao = a.output.unsigned_abs();
        let bi = b.input.unsigned_abs();
        let bo = b.output.unsigned_abs();
        bi.min(bo)
            .cmp(&ai.min(ao))
            .then_with(|| bi.cmp(&ai))
            .then_with(|| bo.cmp(&ao))
            .then_with(|| a.n.cmp(&b.n))
    });
    merged
}

fn same_locations(dims: &[ScalarDim]) -> bool {
    if dims.iter().all(|d| d.input == d.output) {
        return true;
    }
    let input = normalize(
        dims.iter()
            .map(|d| ScalarDim {
                output: d.input,
                ..*d
            })
            .collect(),
    );
    let output = normalize(
        dims.iter()
            .map(|d| ScalarDim {
                input: d.output,
                ..*d
            })
            .collect(),
    );
    input == output
}

fn size(dims: &[ScalarDim]) -> usize {
    dims.iter().map(|d| d.n).product()
}

fn gcd(mut a: usize, mut b: usize) -> usize {
    while b != 0 {
        (a, b) = (b, a % b);
    }
    a
}

fn scalar(n: usize, input: usize, output: usize) -> ScalarDim {
    ScalarDim {
        n,
        input: input as isize,
        output: output as isize,
    }
}

fn ntuple(a: ScalarDim, b: ScalarDim, vl: usize, vs: isize) -> bool {
    vs == 1
        && b.input == vl as isize
        && a.output == vl as isize
        && ((a.n == b.n
            && a.input == b.output
            && a.input >= b.n as isize
            && a.input % vl as isize == 0)
            || (a.input == (b.n * vl) as isize && b.output == (a.n * vl) as isize))
}

fn transpose_dims(dims: &[ScalarDim]) -> Option<(usize, usize, usize, isize)> {
    if dims.len() != 2 && dims.len() != 3 {
        return None;
    }
    for i in 0..dims.len() {
        for j in 0..dims.len() {
            if i == j {
                continue;
            }
            let (vl, vs) = if dims.len() == 2 {
                (1, 1)
            } else {
                let c = dims[3 - i - j];
                if c.input != c.output {
                    continue;
                }
                (c.n, c.input)
            };
            let (a, b) = (dims[i], dims[j]);
            if (a.n == b.n && a.output == b.input && a.input == b.output) || ntuple(a, b, vl, vs) {
                return Some((i, j, vl, vs));
            }
        }
    }
    None
}

fn square(dims: &[ScalarDim]) -> bool {
    let extracted = dims.iter().position(|d| d.input == 1 && d.output == 1);
    let rank = dims.len() - usize::from(extracted.is_some());
    if !(2..=32).contains(&rank) {
        return false;
    }
    let mut residual = dims
        .iter()
        .enumerate()
        .filter(|(i, _)| Some(*i) != extracted)
        .map(|(_, d)| *d);
    for _ in 0..rank - 2 {
        let d = residual.next().unwrap();
        if d.input != d.output {
            return false;
        }
    }
    let a = residual.next().unwrap();
    let b = residual.next().unwrap();
    a.n == b.n && a.input == b.output && a.output == b.input
}

impl Estimator {
    fn plan(&mut self, dims: Vec<ScalarDim>, inplace: bool, lower: Limits) -> Option<f64> {
        let dims = normalize(dims);
        if inplace && !same_locations(&dims) {
            return None;
        }
        let key = (dims.clone(), inplace, lower);
        if let Some(cost) = self.cache.get(&key) {
            return *cost;
        }
        let mut flags = Limits {
            no_slow: true,
            no_ugly: true,
            no_vrank_splits: true,
        };
        let mut cost = self.search(&dims, inplace, flags);
        if cost.is_none() && !lower.no_slow {
            flags.no_slow = false;
            cost = self.search(&dims, inplace, flags);
        }
        if cost.is_none() && !lower.no_ugly {
            flags.no_ugly = false;
            cost = self.search(&dims, inplace, flags);
        }
        if cost.is_none() && flags != lower {
            cost = self.search(&dims, inplace, lower);
        }
        self.cache.insert(key, cost);
        cost
    }

    fn search(&mut self, dims: &[ScalarDim], inplace: bool, flags: Limits) -> Option<f64> {
        if inplace && dims.iter().all(|d| d.input == d.output) {
            return Some(0.0);
        }
        let mut best: Option<f64> = None;
        let mut consider = |cost: f64| {
            if best.is_none_or(|old| cost < old) {
                best = Some(cost);
            }
        };

        // Registry traversal: vrank-geq1 (-1, then +1), transpose (TOMS,
        // cut, gcd), then elementary rank0 copies. Equal-cost choices do
        // not change the byte-only runtime, but child phase boundaries do.
        if !(flags.no_ugly && flags.no_slow) {
            let first = dims.iter().position(|d| !inplace || d.input == d.output);
            let last = dims.iter().rposition(|d| !inplace || d.input == d.output);
            let mut choices = [None, first];
            if !flags.no_vrank_splits && last != first {
                choices[0] = last;
            }
            for i in choices.into_iter().flatten() {
                let mut child = dims.to_vec();
                let d = child.remove(i);
                if let Some(cost) = self.plan(child, inplace, flags) {
                    // Native ops_madd2 multiplies then adds the loop overhead.
                    consider(3.14159 + d.n as f64 * cost);
                }
            }
        }
        if inplace {
            if let Some((i, j, vl, vs)) = transpose_dims(dims) {
                let (a, b) = (dims[i], dims[j]);
                let locality = dims.len() == 2
                    || vs.unsigned_abs() < a.input.unsigned_abs().max(a.output.unsigned_abs());
                if (!flags.no_ugly || locality)
                    && (!flags.no_slow || a.n == b.n)
                    && ntuple(a, b, vl, vs)
                    && !flags.no_slow
                    && a.n != b.n
                {
                    let (n, m) = (a.n, b.n);
                    if (vl > 8 || !flags.no_ugly)
                        && Self::buffer_allowed(2 * vl + ((n + m) / 2).div_ceil(4), dims, flags)
                    {
                        consider((n * m * 2 * (vl + 30)) as f64);
                    }
                    let d = gcd(n, m);
                    let cut1 =
                        n.max(m) >= n.abs_diff(m) * 9 || n.min(m) * n.abs_diff(m) * vl <= 65536;
                    if cut1 || d < 9.min(n.min(m)) {
                        if let Some(cost) = self.cut(n, m, vl, cut1, flags) {
                            consider(cost);
                        }
                    }
                    if d > 1 && Self::buffer_allowed(n * (m / d) * vl, dims, flags) {
                        if let Some(cost) = self.gcd(n, m, vl, d, flags) {
                            consider(cost);
                        }
                    }
                }
            }
        }
        let residual_rank =
            dims.len() - usize::from(dims.iter().any(|d| d.input == 1 && d.output == 1));
        if residual_rank <= 32 && (!inplace || square(dims)) {
            consider(2.0 * size(dims) as f64);
        }
        best
    }

    fn buffer_allowed(nbuf: usize, dims: &[ScalarDim], flags: Limits) -> bool {
        !flags.no_ugly || nbuf <= 65536 || nbuf * 9 <= size(dims)
    }

    fn child3(
        &mut self,
        a: ScalarDim,
        b: ScalarDim,
        vl: usize,
        inplace: bool,
        flags: Limits,
    ) -> Option<f64> {
        self.plan(vec![a, b, scalar(vl, 1, 1)], inplace, flags)
    }

    fn gcd(&mut self, n: usize, m: usize, vl: usize, d: usize, flags: Limits) -> Option<f64> {
        let (n, m) = (n / d, m / d);
        let num_el = n * m * d * vl;
        let mut cost = 0.0;
        if n > 1 {
            let child = self.child3(
                scalar(n, d * m * vl, m * vl),
                scalar(d, m * vl, n * m * vl),
                m * vl,
                false,
                flags,
            )?;
            cost = d as f64 * child;
            cost += (num_el * d * 2) as f64;
        }
        cost += self.child3(
            scalar(d, d * n * m * vl, n * m * vl),
            scalar(d, n * m * vl, d * n * m * vl),
            n * m * vl,
            true,
            flags,
        )?;
        if m > 1 {
            let child = self.child3(
                scalar(d * n, m * vl, vl),
                scalar(m, vl, d * n * vl),
                vl,
                false,
                flags,
            )?;
            cost += d as f64 * child;
            cost += (num_el * d * 2) as f64;
        }
        Some(cost)
    }

    fn cut(&mut self, n: usize, m: usize, vl: usize, cut1: bool, flags: Limits) -> Option<f64> {
        let (mut nc, mut mc) = (n, m);
        if cut1 {
            nc = n.min(m);
            mc = nc;
        } else {
            let mut dc = gcd(n, m);
            for ms in ((m.saturating_sub(32) + 1)..=m).rev() {
                for ns in ((n.saturating_sub(32) + 1)..=n).rev() {
                    let ds = gcd(ms, ns);
                    if ds > dc {
                        dc = ds;
                        nc = ns;
                        mc = ms;
                        if dc == ns.min(ms) {
                            break;
                        }
                    }
                }
                if dc == n.min(ms) {
                    break;
                }
            }
        }
        let mut cost = 0.0;
        if m > mc {
            cost += self.child3(
                scalar(nc, m * vl, vl),
                scalar(m - mc, vl, nc * vl),
                vl,
                false,
                flags,
            )?;
        }
        cost += self.child3(
            scalar(nc, mc * vl, vl),
            scalar(mc, vl, nc * vl),
            vl,
            true,
            flags,
        )?;
        if n > nc {
            cost += self.child3(
                scalar(n - nc, m * vl, vl),
                scalar(m, vl, n * vl),
                vl,
                false,
                flags,
            )?;
        }
        let moves =
            nc * mc * (usize::from(m > mc) + usize::from(n > nc)) + (n - nc) * m + (m - mc) * nc;
        cost += (2 * vl * moves) as f64;
        Some(cost)
    }
}

impl Plan {
    pub(super) fn new(
        dims: Vec<Dim>,
        inplace: bool,
        swap: bool,
        lower: Limits,
    ) -> Option<Rc<Self>> {
        if dims.iter().any(|d| d.n == 0) {
            return Some(Rc::new(Self {
                cost: 0.0,
                dims: Vec::new(),
                swap,
                movement: Movement::Nop,
            }));
        }
        let complex = normalize(
            dims.iter()
                .map(|d| scalar(d.n, d.input, d.output))
                .collect(),
        );
        if inplace && !same_locations(&complex) {
            return None;
        }
        let dims: Vec<_> = complex
            .iter()
            .map(|d| Dim {
                n: d.n,
                input: d.input as usize,
                output: d.output as usize,
            })
            .collect();
        let identity = dims.iter().all(|d| d.input == d.output);
        if inplace && identity && !swap {
            return Some(Rc::new(Self {
                cost: 0.0,
                dims,
                swap,
                movement: Movement::Nop,
            }));
        }
        let mut real: Vec<_> = dims
            .iter()
            .map(|d| scalar(d.n, 2 * d.input, 2 * d.output))
            .collect();
        real.push(ScalarDim {
            n: 2,
            input: 1,
            output: if swap { -1 } else { 1 },
        });
        // A reversed output pair has a different scalar base pointer, even
        // when it shares the complex allocation with the input.
        let cost = Estimator::default().plan(real, inplace && !swap, lower)? + 1.0;
        let movement = if !inplace {
            Movement::Copy
        } else if identity {
            Movement::Identity
        } else if dims.len() >= 2 && {
            let r = dims.len() - 2;
            let (a, b) = (dims[r], dims[r + 1]);
            dims[..r].iter().all(|d| d.input == d.output)
                && a.n == b.n
                && a.input == b.output
                && a.output == b.input
        } {
            Movement::Square
        } else {
            Movement::Cycles
        };
        Some(Rc::new(Self {
            cost,
            dims,
            swap,
            movement,
        }))
    }
}

fn visit(dims: &[Dim], input: usize, output: usize, f: &mut impl FnMut(usize, usize)) {
    if let Some((d, rest)) = dims.split_first() {
        for i in 0..d.n {
            visit(rest, input + i * d.input, output + i * d.output, f);
        }
    } else {
        f(input, output);
    }
}

fn square_inplace(dims: &[Dim], data: &mut [Complex32], offset: usize) {
    if dims.len() == 2 {
        let (a, b) = (dims[0], dims[1]);
        for i in 0..a.n {
            for j in 0..i {
                data.swap(
                    offset + i * a.input + j * b.input,
                    offset + j * a.input + i * b.input,
                );
            }
        }
    } else {
        let d = dims[0];
        for i in 0..d.n {
            square_inplace(&dims[1..], data, offset + i * d.input);
        }
    }
}

impl Copy {
    pub(super) fn new(plan: Rc<Plan>) -> Self {
        let mut cycles = Vec::new();
        let mut cycle_ends = Vec::new();
        if matches!(plan.movement, Movement::Cycles) {
            let mut mapping = HashMap::new();
            visit(&plan.dims, 0, 0, &mut |input, output| {
                mapping.insert(input, output);
            });
            let mut seen = HashSet::with_capacity(mapping.len());
            cycles.reserve(mapping.len());
            visit(&plan.dims, 0, 0, &mut |input, _| {
                if seen.contains(&input) {
                    return;
                }
                let mut at = input;
                while seen.insert(at) {
                    cycles.push(at);
                    at = mapping[&at];
                }
                cycle_ends.push(cycles.len());
            });
        }
        Self {
            plan,
            cycles,
            cycle_ends,
        }
    }

    pub(super) fn process(
        &mut self,
        input: &[Complex32],
        input_offset: usize,
        output: &mut [Complex32],
        output_offset: usize,
    ) {
        if matches!(self.plan.movement, Movement::Nop) {
            return;
        }
        visit(&self.plan.dims, input_offset, output_offset, &mut |i, o| {
            let value = input[i];
            output[o] = if self.plan.swap {
                Complex32::new(value.im, value.re)
            } else {
                value
            };
        });
    }

    pub(super) fn inplace(&mut self, data: &mut [Complex32], offset: usize) {
        match &self.plan.movement {
            Movement::Nop => return,
            Movement::Identity => {}
            Movement::Square => square_inplace(&self.plan.dims, data, offset),
            Movement::Cycles => {
                let mut start = 0;
                for &end in &self.cycle_ends {
                    let cycle = &self.cycles[start..end];
                    if cycle.len() > 1 {
                        let mut value = data[offset + cycle[0]];
                        for &at in cycle[1..].iter().chain(&cycle[..1]) {
                            std::mem::swap(&mut value, &mut data[offset + at]);
                        }
                    }
                    start = end;
                }
            }
            Movement::Copy => panic!("out-of-place copy plan executed in place"),
        }
        if self.plan.swap {
            visit(&self.plan.dims, offset, offset, &mut |i, _| {
                let value = &mut data[i];
                std::mem::swap(&mut value.re, &mut value.im);
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const LOWER: Limits = Limits {
        no_slow: false,
        no_ugly: false,
        no_vrank_splits: false,
    };

    fn bits(data: &[Complex32]) -> Vec<(u32, u32)> {
        data.iter()
            .map(|x| (x.re.to_bits(), x.im.to_bits()))
            .collect()
    }

    #[test]
    fn rectangular_permutation_preserves_payloads_and_guards() {
        let dims = vec![
            Dim {
                n: 2,
                input: 3,
                output: 1,
            },
            Dim {
                n: 3,
                input: 1,
                output: 2,
            },
        ];
        let payload = [
            0x8000_0000,
            0x7fc0_1234,
            0x7f80_0001,
            0xffc0_5678,
            0,
            0x3f80_0000,
        ];
        let values: Vec<_> = payload
            .into_iter()
            .map(|x| Complex32::new(f32::from_bits(x), f32::from_bits(x ^ 0x8000_0000)))
            .collect();
        let guard = Complex32::new(17.0, -23.0);
        let mut data = vec![guard];
        data.extend_from_slice(&values);
        data.push(guard);
        let plan = Plan::new(dims.clone(), true, false, LOWER).unwrap();
        // cut(2,3,2): 8 copy + 16 square + 24 movement, plus DFT bridge.
        assert_eq!(plan.cost, 49.0);
        Copy::new(plan).inplace(&mut data, 1);
        let expected = [
            values[0], values[3], values[1], values[4], values[2], values[5],
        ];
        assert_eq!(bits(&data[1..7]), bits(&expected));
        assert_eq!(bits(&[data[0], data[7]]), bits(&[guard, guard]));
        let mut output = vec![guard; 8];
        Copy::new(Plan::new(dims, false, true, LOWER).unwrap()).process(&values, 0, &mut output, 1);
        let swapped: Vec<_> = expected
            .iter()
            .map(|x| Complex32::new(x.im, x.re))
            .collect();
        assert_eq!(bits(&output[1..7]), bits(&swapped));
    }

    #[test]
    fn outer_loop_and_square_have_distinct_native_costs() {
        let square = vec![
            Dim {
                n: 2,
                input: 2,
                output: 1,
            },
            Dim {
                n: 2,
                input: 1,
                output: 2,
            },
        ];
        assert_eq!(Plan::new(square, true, false, LOWER).unwrap().cost, 17.0);
        let dims = vec![
            Dim {
                n: 2,
                input: 8,
                output: 8,
            },
            Dim {
                n: 2,
                input: 3,
                output: 1,
            },
            Dim {
                n: 3,
                input: 1,
                output: 2,
            },
        ];
        let plan = Plan::new(dims, true, false, LOWER).unwrap();
        assert_eq!(plan.cost, 100.14159);
        let mut data: Vec<_> = (0..16)
            .map(|x| Complex32::new(x as f32, -(x as f32)))
            .collect();
        Copy::new(plan).inplace(&mut data, 0);
        let expected = [0, 3, 1, 4, 2, 5, 6, 7, 8, 11, 9, 12, 10, 13, 14, 15];
        for (value, index) in data.iter().zip(expected) {
            assert_eq!(value.re, index as f32);
        }
    }

    #[test]
    fn rectangular_native_cut_costs() {
        for (n, m, cost) in [
            (12, 18, 1729.0),
            (128, 192, 196609.0),
            (17, 131, 17817.0),
            (1000, 2000, 24000001.0),
            (251, 769, 3056177.0),
        ] {
            let dims = vec![
                Dim {
                    n,
                    input: m,
                    output: 1,
                },
                Dim {
                    n: m,
                    input: 1,
                    output: n,
                },
            ];
            assert_eq!(Plan::new(dims, true, false, LOWER).unwrap().cost, cost);
        }
    }

    #[test]
    fn square_and_component_permutations_preserve_nan_bits() {
        let values: Vec<_> = [0x8000_0000, 0x7f80_0123, 0xffc0_5678, 0]
            .into_iter()
            .map(|x| Complex32::new(f32::from_bits(x), f32::from_bits(x ^ 0x8000_0000)))
            .collect();
        let dims = vec![
            Dim {
                n: 2,
                input: 2,
                output: 1,
            },
            Dim {
                n: 2,
                input: 1,
                output: 2,
            },
        ];
        for swap in [false, true] {
            let mut data = values.clone();
            Copy::new(Plan::new(dims.clone(), true, swap, LOWER).unwrap()).inplace(&mut data, 0);
            let expected: Vec<_> = [0, 2, 1, 3]
                .into_iter()
                .map(|i| {
                    let x = values[i];
                    if swap { Complex32::new(x.im, x.re) } else { x }
                })
                .collect();
            assert_eq!(bits(&data), bits(&expected));
        }
    }

    #[test]
    fn rejects_extent_only_alias_and_respects_hard_slow_limit() {
        let different_sets = vec![
            Dim {
                n: 2,
                input: 3,
                output: 2,
            },
            Dim {
                n: 2,
                input: 1,
                output: 2,
            },
        ];
        assert!(Plan::new(different_sets, true, false, LOWER).is_none());
        let rectangle = vec![
            Dim {
                n: 2,
                input: 3,
                output: 1,
            },
            Dim {
                n: 3,
                input: 1,
                output: 2,
            },
        ];
        assert!(
            Plan::new(
                rectangle,
                true,
                false,
                Limits {
                    no_slow: true,
                    ..LOWER
                }
            )
            .is_none()
        );
        let empty = vec![Dim {
            n: 0,
            input: 1,
            output: 1,
        }];
        let mut nop = Copy::new(Plan::new(empty, false, true, LOWER).unwrap());
        nop.process(&[], usize::MAX, &mut [], usize::MAX);
        assert_eq!(nop.plan.cost, 0.0);
        let singleton = Plan::new(Vec::new(), false, false, LOWER).unwrap();
        assert_eq!(singleton.cost, 5.0);
    }
}
