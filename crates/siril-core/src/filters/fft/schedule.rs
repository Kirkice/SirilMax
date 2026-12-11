// SPDX-License-Identifier: GPL-2.0-or-later
// FFTW 3.3.8: dft/{ct,direct,buffered,vrank-geq1,dftw-direct,dftw-directsq}.c,
// kernel/{planner,tensor7,buffered}.c and simd-support/simd-common.h.
// Copyright (c) 2003, 2007-14 Matteo Frigo
// Copyright (c) 2003, 2007-14 Massachusetts Institute of Technology
// Distributed without warranty under GPL version 2 or any later version.
// Strides here are complex elements, not FFTW's real-scalar strides.

use super::{
    codelets,
    convolution::{Convolution, Layout, ordered},
    direct2,
    generic::{self, Decimation, Generic},
    layout::{self, Dim},
    plan::{Plan, Twiddles, is_prime},
    prime, scalar, scalar_twiddle,
    twiddle::{self, Kind},
};
use rustfft::num_complex::Complex32;
use std::{collections::HashMap, io, rc::Rc};

#[derive(Clone, Debug, Eq, PartialEq, Hash)]
struct Problem {
    n: usize,
    input: usize,
    output: usize,
    vectors: Vec<Dim>,
    inplace: bool,
    input_aligned: bool,
    output_aligned: bool,
    preserve: bool,
    input_reversed: bool,
    output_reversed: bool,
}

impl Problem {
    fn normalize(mut self) -> Self {
        self.vectors.retain(|d| d.n > 1);
        self.vectors.sort_by_key(|d| std::cmp::Reverse(d.input));
        let mut merged: Vec<Dim> = Vec::with_capacity(self.vectors.len());
        for dim in self.vectors {
            if let Some(last) = merged.last_mut() {
                if last.input == dim.input * dim.n && last.output == dim.output * dim.n {
                    last.n *= dim.n;
                    last.input = dim.input;
                    last.output = dim.output;
                    continue;
                }
            }
            merged.push(dim);
        }
        merged.sort_by_key(|d| {
            (
                std::cmp::Reverse(d.input.min(d.output)),
                std::cmp::Reverse(d.input),
                std::cmp::Reverse(d.output),
                d.n,
            )
        });
        self.vectors = merged;
        self
    }
    fn vector(&self) -> Option<Dim> {
        match self.vectors.as_slice() {
            [] => Some(Dim {
                n: 1,
                input: 0,
                output: 0,
            }),
            [d] => Some(*d),
            _ => None,
        }
    }
    fn same_strides(&self) -> bool {
        self.input == self.output && self.vectors.iter().all(|d| d.input == d.output)
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
struct Flags {
    no_vector_recursion: bool,
    no_ugly: bool,
    no_slow: bool,
    no_fixed_large: bool,
    no_vrank_splits: bool,
    no_indirect_op: bool,
    no_buffering: bool,
}

impl Flags {
    const STRICT: Self = Self {
        no_vector_recursion: true,
        no_ugly: true,
        no_slow: true,
        no_fixed_large: true,
        no_vrank_splits: true,
        no_indirect_op: true,
        no_buffering: false,
    };
    const RELAXED: Self = Self {
        no_vector_recursion: false,
        no_ugly: false,
        no_slow: false,
        no_fixed_large: false,
        no_vrank_splits: false,
        no_indirect_op: false,
        no_buffering: false,
    };
}

// Arithmetic counts are integral. Keep native ops.other separate so copy
// and fractional loop costs are not rounded with arithmetic prematurely.
#[derive(Clone, Copy, Default)]
struct Ops {
    work: f64,
    other: f64,
}
impl Ops {
    fn add(self, rhs: Self) -> Self {
        Self {
            work: self.work + rhs.work,
            other: self.other + rhs.other,
        }
    }
    fn scale(self, count: usize) -> Self {
        Self {
            work: self.work * count as f64,
            other: self.other * count as f64,
        }
    }
}

struct Recipe {
    cost: f64,
    ops: Ops,
    kind: RecipeKind,
}
impl Recipe {
    fn new(ops: Ops, kind: RecipeKind) -> Self {
        Self {
            cost: ops.work + ops.other,
            ops,
            kind,
        }
    }
    fn nop() -> Self {
        Self::new(Ops::default(), RecipeKind::Nop)
    }
}
enum RecipeKind {
    Nop,
    Copy(Rc<layout::Plan>),
    Indirect {
        before: bool,
        copy: Rc<Recipe>,
        child: Rc<Recipe>,
    },
    Transpose {
        blocks: usize,
        input_step: usize,
        output_step: usize,
        copy: Rc<Recipe>,
        child: Rc<Recipe>,
        rest: Rc<Recipe>,
    },
    Leaf {
        problem: Problem,
        paired: bool,
        buffered: bool,
    },
    Scalar {
        problem: Problem,
        buffered: bool,
    },
    Loop {
        dim: Dim,
        child: Rc<Recipe>,
    },
    Ct {
        stage: StageSpec,
        child: Rc<Recipe>,
    },
    Buffer {
        problem: Problem,
        count: usize,
        distance: usize,
        child: Rc<Recipe>,
        rest: Option<Rc<Recipe>>,
    },
    Generic {
        layout: generic::Layout,
        child: Rc<Recipe>,
        twiddle: Rc<Recipe>,
    },
    Bluestein {
        problem: Problem,
        len: usize,
        child: Rc<Recipe>,
    },
    Rader {
        problem: Problem,
        first: Rc<Recipe>,
        second: Rc<Recipe>,
        omega: Rc<Recipe>,
    },
}
#[derive(Clone)]
struct StageSpec {
    kind: Kind,
    radix: usize,
    m: usize,
    rs: usize,
    vs: usize,
    ms: usize,
    vectors: usize,
    inverse: bool,
    swap_components: bool,
    scalar: bool,
}

struct Planner {
    cache: HashMap<(Problem, Flags), Option<Rc<Recipe>>>,
}
impl Planner {
    fn solve(&mut self, problem: Problem) -> Option<Rc<Recipe>> {
        self.child(problem, Flags::RELAXED)
    }
    fn child(&mut self, problem: Problem, lower: Flags) -> Option<Rc<Recipe>> {
        if problem.vectors.iter().any(|d| d.n == 0) {
            return Some(Rc::new(Recipe::nop()));
        }
        // Native searches start at the inherited upper mask, but may not
        // relax below the parent's lower mask. Forced NO_SLOW prime children
        // still try NO_VRECURSE/NO_UGLY first, even in a relaxed generic CT.
        let problem = problem.normalize();
        let upper = Flags {
            no_buffering: lower.no_buffering,
            ..Flags::STRICT
        };
        let mut previous = None;
        for flags in [
            upper,
            Flags {
                no_vector_recursion: lower.no_vector_recursion,
                ..upper
            },
            Flags {
                no_vector_recursion: lower.no_vector_recursion,
                no_fixed_large: lower.no_fixed_large,
                ..upper
            },
            Flags {
                no_vector_recursion: lower.no_vector_recursion,
                no_fixed_large: lower.no_fixed_large,
                no_slow: lower.no_slow,
                ..upper
            },
            Flags {
                no_vector_recursion: lower.no_vector_recursion,
                no_fixed_large: lower.no_fixed_large,
                no_slow: lower.no_slow,
                no_ugly: lower.no_ugly,
                ..upper
            },
            lower,
        ] {
            if previous == Some(flags) {
                continue;
            }
            previous = Some(flags);
            if let Some(result) = self.search(&problem, flags) {
                return Some(result);
            }
        }
        None
    }
    fn search(&mut self, p: &Problem, flags: Flags) -> Option<Rc<Recipe>> {
        let key = (p.clone(), flags);
        if let Some(value) = self.cache.get(&key) {
            return value.clone();
        }
        let result = self.search_uncached(p, flags);
        self.cache.insert(key, result.clone());
        result
    }
    fn search_uncached(&mut self, p: &Problem, flags: Flags) -> Option<Rc<Recipe>> {
        if p.n == 1 {
            return self.copy(p, flags).map(Rc::new);
        }
        let mut best: Option<Rc<Recipe>> = None;
        // Reverse registration order, as FORALL_SOLVERS_OF_KIND traverses the
        // prepended linked list. Equal costs keep the previous candidate.
        for lanes in [4, 2] {
            for inverse in [true, false] {
                for radix in [8, 5, 4, 2] {
                    if let Some(candidate) =
                        self.cooley(p, flags, Kind::Q1, radix, lanes, false, inverse)
                    {
                        choose(&mut best, candidate);
                    }
                }
            }
            // Backward registrations follow forward registrations, hence are
            // visited first. Buffered kernels always see canonical pairs.
            for inverse in [true, false] {
                for (kind, radices) in [
                    (Kind::T3, &[25, 20, 10, 5, 32, 16, 8, 4][..]),
                    (Kind::T2, &[25, 20, 10, 5, 64, 32, 16, 8, 4, 2][..]),
                    (
                        Kind::T1,
                        &[25, 20, 64, 32, 16, 15, 12, 10, 9, 8, 7, 6, 5, 4, 3, 2][..],
                    ),
                    (Kind::T1u, &[10, 9, 8, 7, 6, 5, 4, 3, 2][..]),
                ] {
                    for &radix in radices {
                        for buffered in [true, false] {
                            if let Some(candidate) =
                                self.cooley(p, flags, kind, radix, lanes, buffered, inverse)
                            {
                                choose(&mut best, candidate);
                                if !buffered && (5..64).contains(&radix) && p.n / radix >= radix {
                                    return best;
                                }
                            }
                        }
                    }
                }
            }
            for paired in [true, false] {
                for inverse in [true, false] {
                    for buffered in [true, false] {
                        if let Some(candidate) =
                            self.direct(p, flags, lanes, paired, buffered, inverse)
                        {
                            choose(&mut best, candidate);
                            if !buffered {
                                return best;
                            }
                        }
                    }
                }
            }
        }
        // Scalar registrations follow SIMD in reverse solver order.
        for radix in [6, 5, 3, 8, 4, 2] {
            if let Some(candidate) = self.cooley(p, flags, Kind::Q1, radix, 1, false, false) {
                choose(&mut best, candidate);
            }
        }
        for (kind, radices) in [
            (Kind::T2, &[25, 20, 10, 5, 64, 32, 16, 8, 4][..]),
            (
                Kind::T1,
                &[25, 20, 64, 32, 16, 15, 12, 10, 9, 8, 7, 6, 5, 4, 3, 2][..],
            ),
        ] {
            for &radix in radices {
                for buffered in [true, false] {
                    if let Some(candidate) = self.cooley(p, flags, kind, radix, 1, buffered, false)
                    {
                        choose(&mut best, candidate);
                        if !buffered && (5..64).contains(&radix) && p.n / radix >= radix {
                            return best;
                        }
                    }
                }
            }
        }
        for buffered in [true, false] {
            if let Some(candidate) = self.scalar(p, flags, buffered) {
                choose(&mut best, candidate);
                if !buffered {
                    return best;
                }
            }
        }
        // Generic buffered registrations follow unbuffered generic CT.
        for factor in [64, 32, 16, 8, 4, 2, 1] {
            if p.n > factor && p.n % factor == 0 {
                let square = p.n / factor;
                let radix = square.isqrt();
                if radix * radix == square {
                    for batch in [64, 32, 16, 8, 4] {
                        if let Some(candidate) =
                            self.generic(p, flags, radix, Decimation::Dit, Some(batch))
                        {
                            choose(&mut best, candidate);
                        }
                    }
                }
            }
        }
        if !flags.no_slow {
            let radix = first_divisor(p.n);
            for decimation in [Decimation::Dif, Decimation::Dit] {
                if let Some(candidate) = self.generic(p, flags, radix, decimation, None) {
                    choose(&mut best, candidate);
                }
            }
        }
        // Reverse dft/conf.c order: Bluestein, Rader, then generic.
        if let Some(candidate) = self.bluestein(p, flags) {
            choose(&mut best, candidate);
        }
        if let Some(candidate) = self.rader(p, flags) {
            choose(&mut best, candidate);
        }
        if p.vectors.is_empty() && p.n < 173 && (!flags.no_slow || p.n > 13) && is_prime(p.n) {
            choose(
                &mut best,
                Recipe::new(
                    Ops {
                        work: (5 * (p.n - 1) + 2 * (p.n - 1).pow(2)) as f64,
                        other: 0.0,
                    },
                    RecipeKind::Leaf {
                        problem: p.clone(),
                        paired: false,
                        buffered: false,
                    },
                ),
            );
        }
        // General buffered solvers precede vector-loop solvers.
        for maximum in [256, 8] {
            if let Some(candidate) = self.buffer(p, flags, maximum) {
                choose(&mut best, candidate);
            }
        }
        // buddies={1,-1}; the first eligible dimension owns equivalent loops.
        let eligible: Vec<_> = p
            .vectors
            .iter()
            .enumerate()
            .filter(|(_, d)| !p.inplace || d.input == d.output)
            .map(|(i, _)| i)
            .collect();
        let mut loop_dims = Vec::new();
        if let Some(&first) = eligible.first() {
            loop_dims.push(first);
            if let Some(&last) = eligible.last() {
                if last != first && !flags.no_vrank_splits {
                    loop_dims.insert(0, last);
                }
            }
        }
        for i in loop_dims {
            let dim = p.vectors[i];
            let mut child = p.clone();
            child.vectors.remove(i);
            child.input_aligned &= dim.input % 2 == 0;
            child.output_aligned &= dim.output % 2 == 0;
            if let Some(child) = self.child(child, flags) {
                choose(
                    &mut best,
                    Recipe::new(
                        Ops {
                            work: child.ops.work * dim.n as f64,
                            other: 3.14159 + child.ops.other * dim.n as f64,
                        },
                        RecipeKind::Loop { dim, child },
                    ),
                );
            }
        }
        if let Some(candidate) = self.transpose(p, flags) {
            choose(&mut best, candidate);
        }
        // Native registers before, then after: traverse after first.
        for before in [false, true] {
            if let Some(candidate) = self.indirect(p, flags, before) {
                choose(&mut best, candidate);
            }
        }
        best
    }

    fn copy(&mut self, p: &Problem, flags: Flags) -> Option<Recipe> {
        let plan = layout::Plan::new(
            p.vectors.clone(),
            p.inplace,
            p.input_reversed != p.output_reversed,
            layout::Limits {
                no_slow: flags.no_slow,
                no_ugly: flags.no_ugly,
                no_vrank_splits: flags.no_vrank_splits,
            },
        )?;
        Some(Recipe::new(
            Ops {
                work: 0.0,
                other: plan.cost,
            },
            RecipeKind::Copy(plan),
        ))
    }

    fn indirect(&mut self, p: &Problem, flags: Flags, before: bool) -> Option<Recipe> {
        if !p.inplace && flags.no_indirect_op {
            return None;
        }
        let decreases = if before {
            p.output < p.input
        } else {
            p.input < p.output
        } || p.input == p.output
            && p.vectors.iter().any(|d| {
                if before {
                    d.output < d.input
                } else {
                    d.input < d.output
                }
            });
        if p.inplace {
            if p.same_strides() || !decreases {
                return None;
            }
        } else if before {
            if p.output > 1 || p.input <= 1 {
                return None;
            }
        } else if p.preserve || p.input > 1 || p.output <= 1 {
            return None;
        }
        let mut copy_problem = p.clone();
        copy_problem.n = 1;
        copy_problem.vectors.push(Dim {
            n: p.n,
            input: p.input,
            output: p.output,
        });
        let copy = self.child(copy_problem, flags)?;
        let mut child = p.clone();
        child.inplace = true;
        if before {
            child.input = p.output;
            child.input_aligned = p.output_aligned;
            child.input_reversed = p.output_reversed;
            for dim in &mut child.vectors {
                dim.input = dim.output;
            }
        } else {
            child.output = p.input;
            child.output_aligned = p.input_aligned;
            child.output_reversed = p.input_reversed;
            for dim in &mut child.vectors {
                dim.output = dim.input;
            }
        }
        let child = self.child(
            child,
            Flags {
                no_buffering: true,
                ..flags
            },
        )?;
        Some(Recipe::new(
            child.ops.add(copy.ops),
            RecipeKind::Indirect {
                before,
                copy,
                child,
            },
        ))
    }

    fn transpose(&mut self, p: &Problem, flags: Flags) -> Option<Recipe> {
        if !p.same_strides() || !p.inplace && flags.no_indirect_op {
            return None;
        }
        let mut selected = None;
        for (i, dim) in p.vectors.iter().enumerate() {
            if dim.n * dim.input <= p.input
                && dim.n >= p.n
                && selected.is_none_or(|old: usize| dim.input <= p.vectors[old].input)
            {
                selected = Some(i);
            }
        }
        let i = selected?;
        let dim = p.vectors[i];
        if p.output == dim.input {
            return None;
        }
        if flags.no_ugly
            && dim.input != 1
            && !(p.vectors.len() == 2
                && p.vectors[1 - i].input == 1
                && dim.input == p.vectors[1 - i].n)
        {
            return None;
        }
        let blocks = dim.n / p.n;
        let input_step = p.n * dim.input;
        let output_step = p.n * dim.output;
        let input_aligned = p.input_aligned && (blocks == 1 || input_step % 2 == 0);
        let output_aligned = p.output_aligned && (blocks == 1 || output_step % 2 == 0);
        let mut copy_problem = p.clone();
        copy_problem.n = 1;
        copy_problem.input_aligned = input_aligned;
        copy_problem.output_aligned = output_aligned;
        for vector in &mut copy_problem.vectors {
            vector.output = vector.input;
        }
        copy_problem.vectors[i].n = p.n;
        copy_problem.vectors[i].output = p.input;
        copy_problem.vectors.push(Dim {
            n: p.n,
            input: p.input,
            output: dim.input,
        });
        let copy = self.child(copy_problem, flags)?;
        let mut child = p.clone();
        child.inplace = true;
        child.input = dim.input;
        child.input_aligned = output_aligned;
        child.output_aligned = output_aligned;
        child.input_reversed = p.output_reversed;
        child.vectors[i].n = p.n;
        child.vectors[i].input = p.input;
        let child = self.child(child, flags)?;
        let mut rest = p.clone();
        rest.vectors[i].n -= blocks * p.n;
        rest.input_aligned &= (blocks * input_step) % 2 == 0;
        rest.output_aligned &= (blocks * output_step) % 2 == 0;
        let rest = self.child(rest, flags)?;
        let ops = rest
            .ops
            .add(child.ops.scale(blocks))
            .add(copy.ops.scale(blocks));
        Some(Recipe::new(
            ops,
            RecipeKind::Transpose {
                blocks,
                input_step,
                output_step,
                copy,
                child,
                rest,
            },
        ))
    }

    fn direct(
        &self,
        p: &Problem,
        flags: Flags,
        lanes: usize,
        paired: bool,
        buffered: bool,
        inverse: bool,
    ) -> Option<Recipe> {
        let vector = p.vector()?;
        if buffered {
            // direct.c packs logical real/imag values into canonical pairs.
            if inverse || p.output_reversed {
                return None;
            }
        } else if p.input_reversed != p.output_reversed || inverse != p.input_reversed {
            return None;
        }
        let cost = if paired {
            direct2::cost(p.n, inverse)?
        } else {
            codelets::cost(p.n, inverse)?
        };
        let batch = p.n.next_multiple_of(4) + 2;
        if buffered {
            if p.vectors.len() != 1 || flags.no_ugly && p.input <= vector.input {
                return None;
            }
            if batch % lanes != 0 || vector.n % batch % lanes != 0 {
                return None;
            }
            if p.inplace && !p.same_strides() && vector.n > batch {
                return None;
            }
            if paired && (p.output != 1 || !p.output_aligned) {
                return None;
            }
        } else {
            if p.inplace && vector.n != 1 && !p.same_strides() {
                return None;
            }
            if vector.n % lanes != 0 && !(lanes == 2 && vector.n % 2 == 1) {
                return None;
            }
            if paired
                && (p.output != 1
                    || p.input % 2 != 0
                    || vector.input != 1
                    || !p.input_aligned
                    || !p.output_aligned
                    || vector.n % lanes != 0)
            {
                return None;
            }
        }
        Some(Recipe::new(
            Ops {
                work: (cost * (vector.n / lanes)) as f64,
                other: if buffered {
                    (4 * p.n * vector.n) as f64
                } else {
                    0.0
                },
            },
            RecipeKind::Leaf {
                problem: p.clone(),
                paired,
                buffered,
            },
        ))
    }

    fn scalar(&self, p: &Problem, flags: Flags, buffered: bool) -> Option<Recipe> {
        let vector = p.vector()?;
        let cost = scalar::cost(p.n)?;
        let batch = p.n.next_multiple_of(4) + 2;
        if buffered {
            if p.vectors.len() != 1 || flags.no_ugly && p.input <= vector.input {
                return None;
            }
            if p.inplace && !p.same_strides() && vector.n > batch {
                return None;
            }
        } else if p.inplace && vector.n != 1 && !p.same_strides() {
            return None;
        }
        Some(Recipe::new(
            Ops {
                work: (cost * vector.n) as f64,
                other: if buffered {
                    (4 * p.n * vector.n) as f64
                } else {
                    0.0
                },
            },
            RecipeKind::Scalar {
                problem: p.clone(),
                buffered,
            },
        ))
    }

    fn bluestein(&mut self, p: &Problem, flags: Flags) -> Option<Recipe> {
        if !p.vectors.is_empty() || p.n <= 16 || flags.no_slow && p.n <= 24 || !is_prime(p.n) {
            return None;
        }
        let len = prime::convolution_len(p.n, prime::Algorithm::Bluestein)?;
        let child = self.child(
            Problem {
                n: len,
                input: 1,
                output: 1,
                vectors: Vec::new(),
                inplace: true,
                input_aligned: true,
                output_aligned: true,
                preserve: p.preserve,
                input_reversed: false,
                output_reversed: false,
            },
            Flags {
                no_slow: true,
                ..flags
            },
        )?;
        Some(Recipe::new(
            child.ops.scale(2).add(Ops {
                work: (12 * p.n + 6 * len) as f64,
                other: (6 * (p.n + len)) as f64,
            }),
            RecipeKind::Bluestein {
                problem: p.clone(),
                len,
                child,
            },
        ))
    }

    fn rader(&mut self, p: &Problem, flags: Flags) -> Option<Recipe> {
        if !p.vectors.is_empty()
            || p.n < 2
            || flags.no_slow && (p.n <= 32 || !prime::smooth(p.n - 1))
            || !is_prime(p.n)
        {
            return None;
        }
        let len = prime::convolution_len(p.n, prime::Algorithm::Rader)?;
        let output_aligned = p.output_aligned && p.output % 2 == 0;
        let first = self.child(
            Problem {
                n: len,
                input: 1,
                output: p.output,
                vectors: Vec::new(),
                inplace: false,
                input_aligned: true,
                output_aligned,
                preserve: p.preserve,
                input_reversed: false,
                output_reversed: p.output_reversed,
            },
            Flags {
                no_slow: true,
                ..flags
            },
        )?;
        let second = self.child(
            Problem {
                n: len,
                input: p.output,
                output: 1,
                vectors: Vec::new(),
                inplace: false,
                input_aligned: output_aligned,
                output_aligned: true,
                preserve: p.preserve,
                input_reversed: p.output_reversed,
                output_reversed: false,
            },
            Flags {
                no_slow: true,
                ..flags
            },
        )?;
        let omega = self.child(
            Problem {
                n: len,
                input: 1,
                output: 1,
                vectors: Vec::new(),
                inplace: true,
                input_aligned: true,
                output_aligned: true,
                preserve: p.preserve,
                input_reversed: false,
                output_reversed: false,
            },
            Flags {
                no_slow: true,
                ..flags
            },
        )?;
        Some(Recipe::new(
            first.ops.add(second.ops).add(Ops {
                work: (6 * len + 4) as f64,
                other: (14 * len + 6) as f64,
            }),
            RecipeKind::Rader {
                problem: p.clone(),
                first,
                second,
                omega,
            },
        ))
    }

    fn generic(
        &mut self,
        p: &Problem,
        flags: Flags,
        radix: usize,
        decimation: Decimation,
        batch: Option<usize>,
    ) -> Option<Recipe> {
        let vector = p.vector()?;
        let dit = matches!(decimation, Decimation::Dit);
        if radix < 2
            || radix >= p.n
            || p.n % radix != 0
            || flags.no_vector_recursion && !p.vectors.is_empty()
            || !dit && !p.inplace && p.preserve
        {
            return None;
        }
        let m = p.n / radix;
        let (rs, ms, vs, reversed, aligned) = if dit {
            (
                m * p.output,
                p.output,
                vector.output,
                p.output_reversed,
                p.output_aligned,
            )
        } else {
            (
                m * p.input,
                p.input,
                vector.input,
                p.input_reversed,
                p.input_aligned,
            )
        };
        let twiddle_problem = if let Some(batch) = batch {
            if !dit
                || vector.n != 1
                || radix < 64
                || m < radix
                || m < batch
                || m % batch != 0
                || flags.no_ugly && p.n < 65536
            {
                return None;
            }
            Problem {
                n: radix,
                input: 1,
                output: 1,
                vectors: vec![Dim {
                    n: batch,
                    input: radix + 16,
                    output: radix + 16,
                }],
                inplace: true,
                input_aligned: true,
                output_aligned: true,
                preserve: p.preserve,
                input_reversed: false,
                output_reversed: false,
            }
        } else {
            if flags.no_slow {
                return None;
            }
            Problem {
                n: radix,
                input: rs,
                output: rs,
                vectors: vec![
                    Dim {
                        n: m,
                        input: ms,
                        output: ms,
                    },
                    Dim {
                        n: vector.n,
                        input: vs,
                        output: vs,
                    },
                ],
                inplace: true,
                input_aligned: aligned,
                output_aligned: aligned,
                preserve: p.preserve,
                input_reversed: reversed,
                output_reversed: reversed,
            }
        };
        // CT plans its twiddle child first. Its searches can select a more
        // restrictive mask than the ordinary child, as in native mkplan_d.
        let twiddle = self.child(twiddle_problem, flags)?;
        let child = self.child(
            Problem {
                n: m,
                input: if dit { radix * p.input } else { p.input },
                output: if dit { p.output } else { radix * p.output },
                vectors: vec![
                    Dim {
                        n: radix,
                        input: if dit { p.input } else { m * p.input },
                        output: if dit { m * p.output } else { p.output },
                    },
                    vector,
                ],
                ..p.clone()
            },
            flags,
        )?;
        let n0 = ((radix - 1) * (m - 1) * vector.n) as f64;
        // genericbuf counts its batched child once, not m/batch times.
        let stage_ops = twiddle.ops.add(Ops {
            work: 12.0 * n0,
            other: 8.0 * n0,
        });
        Some(Recipe::new(
            child.ops.add(stage_ops),
            RecipeKind::Generic {
                layout: generic::Layout {
                    radix,
                    m,
                    rs,
                    ms,
                    vectors: vector.n,
                    vs,
                    reversed,
                    decimation,
                    batch,
                },
                child,
                twiddle,
            },
        ))
    }

    fn cooley(
        &mut self,
        p: &Problem,
        flags: Flags,
        kind: Kind,
        r: usize,
        lanes: usize,
        buffered: bool,
        inverse: bool,
    ) -> Option<Recipe> {
        if p.n <= r || p.n % r != 0 {
            return None;
        }
        let vector = p.vector()?;
        if kind != Kind::Q1 && p.n > 262144 && flags.no_fixed_large {
            return None;
        }
        let m = p.n / r;
        let physical_inverse = if kind == Kind::Q1 {
            p.input_reversed
        } else {
            p.output_reversed
        };
        // FFTW scalar genus has vector length one and accepts either
        // physical real/imaginary order. SIMD has separate f/b registrations.
        let scalar = lanes == 1;
        if !scalar && inverse != if buffered { false } else { physical_inverse } {
            return None;
        }
        let scalar_metadata = if scalar {
            Some(scalar_twiddle::metadata(kind, r)?)
        } else {
            None
        };
        let operations = if let Some(metadata) = scalar_metadata {
            metadata.add + metadata.mul + 2 * metadata.fma
        } else {
            let metadata = twiddle::metadata(kind, r, inverse)?;
            metadata.add + metadata.mul + 2 * metadata.fma
        };
        let square = kind == Kind::Q1;
        if !square && flags.no_vector_recursion && !p.vectors.is_empty() {
            return None;
        }
        let (rs, ms, vs, aligned) = if square {
            if !p.inplace
                || vector.n != r
                || p.input != r * vector.input
                || p.input != r * p.output
                || vector.input != p.output
                || m * p.input != vector.output
                || m % lanes != 0
            {
                return None;
            }
            (m * p.input, p.input, vector.input, p.input_aligned)
        } else {
            if flags.no_ugly
                && (p.n <= if buffered { 512 } else { 16 }
                    || p.n.is_power_of_two() && vector.n * m <= 4)
            {
                return None;
            }
            if !scalar && kind == Kind::T2 && p.n > 16384 {
                return None;
            }
            (m * p.output, p.output, vector.output, p.output_aligned)
        };
        if let Some(metadata) = scalar_metadata {
            let (kernel_rs, kernel_vs, kernel_ms) = if buffered {
                (2 * (r.next_multiple_of(4) + 2), 0, 2)
            } else {
                (2 * rs, 2 * vs, 2 * ms)
            };
            if metadata.rs != 0 && metadata.rs != kernel_rs
                || metadata.vs != 0 && metadata.vs != kernel_vs
                || metadata.ms != 0 && metadata.ms != kernel_ms
            {
                return None;
            }
        } else if !square {
            if buffered {
                let batch = r.next_multiple_of(4) + 2;
                if batch % lanes != 0 || m % lanes != 0 {
                    return None;
                }
            } else if kind == Kind::T1u {
                if m % lanes != 0 && !(lanes == 2 && m % 2 == 1) {
                    return None;
                }
            } else if !aligned || rs % 2 != 0 || vs % 2 != 0 || ms != 1 || m % lanes != 0 {
                return None;
            }
        }
        let (input, output, radix_vector, outer_vector) = if square {
            (
                p.input,
                r * p.output,
                Dim {
                    n: r,
                    input: vector.input,
                    output: p.output,
                },
                Dim {
                    n: vector.n,
                    input: m * p.input,
                    output: vector.output,
                },
            )
        } else {
            (
                r * p.input,
                p.output,
                Dim {
                    n: r,
                    input: p.input,
                    output: m * p.output,
                },
                vector,
            )
        };
        let child = self.child(
            Problem {
                n: m,
                input,
                output,
                vectors: vec![radix_vector, outer_vector],
                ..p.clone()
            },
            flags,
        )?;
        let stage_cost = operations * (m / lanes) * if square { 1 } else { vector.n };
        Some(Recipe::new(
            child.ops.add(Ops {
                work: stage_cost as f64,
                other: if buffered {
                    (8 * r * m * vector.n) as f64
                } else {
                    0.0
                },
            }),
            RecipeKind::Ct {
                stage: StageSpec {
                    kind,
                    radix: r,
                    m,
                    rs,
                    vs,
                    ms,
                    vectors: vector.n,
                    inverse,
                    swap_components: (scalar || buffered) && physical_inverse,
                    scalar,
                },
                child,
            },
        ))
    }

    fn buffer(&mut self, p: &Problem, flags: Flags, maximum: usize) -> Option<Recipe> {
        if flags.no_buffering {
            return None;
        }
        let vector = p.vector()?;
        if p.n > 65536 && flags.no_ugly || flags.no_ugly && !p.inplace {
            return None;
        }
        if !p.inplace && p.output <= 1 {
            return None;
        }
        let count = buffer_count(p.n, vector.n, maximum);
        if maximum == 256 && count == buffer_count(p.n, vector.n, 8) {
            return None;
        }
        if p.inplace && !p.same_strides() && count != vector.n {
            return None;
        }
        let distance = if vector.n == 1 {
            p.n
        } else {
            p.n + (6 + 8 - p.n % 8) % 8
        };
        let child = self.child(
            Problem {
                n: p.n,
                input: p.input,
                output: 1,
                vectors: vec![Dim {
                    n: count,
                    input: vector.input,
                    output: distance,
                }],
                inplace: false,
                input_aligned: p.input_aligned && (vector.input * count) % 2 == 0,
                output_aligned: true,
                preserve: !p.inplace && p.preserve,
                input_reversed: p.input_reversed,
                output_reversed: p.input_reversed,
            },
            flags,
        )?;
        let remaining = vector.n % count;
        let rest = if remaining == 0 {
            None
        } else {
            let mut problem = p.clone();
            problem.vectors = vec![Dim {
                n: remaining,
                ..vector
            }];
            self.child(problem, flags)
        };
        if remaining != 0 && rest.is_none() {
            return None;
        }
        let ops = child
            .ops
            .add(Ops {
                work: 0.0,
                other: (4 * p.n * count + 1) as f64,
            })
            .scale(vector.n / count)
            .add(rest.as_ref().map_or(Ops::default(), |r| r.ops));
        Some(Recipe::new(
            ops,
            RecipeKind::Buffer {
                problem: p.clone(),
                count,
                distance,
                child,
                rest,
            },
        ))
    }
}
fn choose(best: &mut Option<Rc<Recipe>>, candidate: Recipe) {
    if best
        .as_ref()
        .is_none_or(|previous| candidate.cost < previous.cost)
    {
        *best = Some(Rc::new(candidate));
    }
}
fn first_divisor(n: usize) -> usize {
    if n % 2 == 0 {
        return 2;
    }
    let mut divisor = 3;
    while divisor <= n / divisor {
        if n % divisor == 0 {
            return divisor;
        }
        divisor += 2;
    }
    n
}

fn buffer_count(n: usize, v: usize, maximum: usize) -> usize {
    let count = maximum.min(v).min((65536 / n).max(1));
    ((count / 4).max(1)..=count)
        .rev()
        .find(|i| v % i == 0)
        .unwrap_or(count)
}

#[derive(Clone, Copy)]
enum Slot {
    Input,
    Output,
}
#[derive(Clone, Copy)]
struct Base {
    slot: Slot,
    offset: usize,
}
impl Base {
    fn add(self, offset: usize) -> Self {
        Self {
            offset: self.offset + offset,
            ..self
        }
    }
}
struct Memory<'a> {
    input: &'a mut [Complex32],
    output: &'a mut [Complex32],
}
impl Memory<'_> {
    fn array(&mut self, slot: Slot) -> &mut [Complex32] {
        match slot {
            Slot::Input => self.input,
            Slot::Output => self.output,
        }
    }
    fn get(&mut self, base: Base, offset: usize) -> Complex32 {
        self.array(base.slot)[base.offset + offset]
    }
    fn set(&mut self, base: Base, offset: usize, value: Complex32) {
        self.array(base.slot)[base.offset + offset] = value;
    }
}
pub(super) struct Scratch {
    input: Vec<Complex32>,
    output: Vec<Complex32>,
}
impl Scratch {
    fn require(&mut self, data: usize) {
        self.input
            .resize(self.input.len().max(data), Complex32::default());
        self.output
            .resize(self.output.len().max(data), Complex32::default());
    }
}
enum Node {
    Nop,
    Copy(layout::Copy),
    Indirect {
        before: bool,
        copy: Box<Node>,
        child: Box<Node>,
    },
    Transpose {
        blocks: usize,
        input_step: usize,
        output_step: usize,
        copy: Box<Node>,
        child: Box<Node>,
        rest: Box<Node>,
    },
    Leaf {
        problem: Problem,
        kernel: Plan,
        paired: bool,
        buffered: bool,
    },
    Loop {
        dim: Dim,
        child: Box<Node>,
    },
    Ct {
        stage: StageSpec,
        weights: Vec<Complex32>,
        child: Box<Node>,
    },
    Buffer {
        problem: Problem,
        count: usize,
        distance: usize,
        data: Vec<Complex32>,
        child: Box<Node>,
        rest: Option<Box<Node>>,
    },
    Scalar {
        problem: Problem,
        buffered: bool,
    },
    Convolution(Box<Convolution>),
    Generic {
        decimation: Decimation,
        stage: Box<Generic>,
        child: Box<Node>,
    },
}
impl Node {
    fn prepare(recipe: &Recipe, scratch: &mut Scratch) -> Self {
        match &recipe.kind {
            RecipeKind::Nop => Self::Nop,
            RecipeKind::Copy(plan) => Self::Copy(layout::Copy::new(Rc::clone(plan))),
            RecipeKind::Indirect {
                before,
                copy,
                child,
            } => Self::Indirect {
                before: *before,
                copy: Box::new(Self::prepare(copy, scratch)),
                child: Box::new(Self::prepare(child, scratch)),
            },
            RecipeKind::Transpose {
                blocks,
                input_step,
                output_step,
                copy,
                child,
                rest,
            } => Self::Transpose {
                blocks: *blocks,
                input_step: *input_step,
                output_step: *output_step,
                copy: Box::new(Self::prepare(copy, scratch)),
                child: Box::new(Self::prepare(child, scratch)),
                rest: Box::new(Self::prepare(rest, scratch)),
            },
            RecipeKind::Leaf {
                problem,
                paired,
                buffered,
            } => {
                let kernel = Plan::new(problem.n, !*buffered && problem.input_reversed);
                let batches = if *buffered {
                    (problem.n.next_multiple_of(4) + 2).min(problem.vector().unwrap().n)
                } else {
                    1
                };
                scratch.require(problem.n * batches);
                Self::Leaf {
                    problem: problem.clone(),
                    kernel,
                    paired: *paired,
                    buffered: *buffered,
                }
            }
            RecipeKind::Loop { dim, child } => Self::Loop {
                dim: *dim,
                child: Box::new(Self::prepare(child, scratch)),
            },
            RecipeKind::Ct { stage, child } => {
                let table = Twiddles::new(stage.radix * stage.m);
                let powers = if stage.scalar {
                    scalar_twiddle::metadata(stage.kind, stage.radix)
                        .unwrap()
                        .powers
                } else {
                    twiddle::metadata(stage.kind, stage.radix, stage.inverse)
                        .unwrap()
                        .powers
                };
                let mut weights = vec![Complex32::default(); stage.m * (stage.radix - 1)];
                for j in 0..stage.m {
                    for &power in powers {
                        weights[j * (stage.radix - 1) + power - 1] = table.get(j * power);
                    }
                }
                scratch.require(if stage.kind == Kind::Q1 {
                    stage.radix * stage.radix
                } else {
                    stage.radix
                });
                Self::Ct {
                    stage: stage.clone(),
                    weights,
                    child: Box::new(Self::prepare(child, scratch)),
                }
            }
            RecipeKind::Buffer {
                problem,
                count,
                distance,
                child,
                rest,
            } => Self::Buffer {
                problem: problem.clone(),
                count: *count,
                distance: *distance,
                data: vec![Complex32::default(); count * distance],
                child: Box::new(Self::prepare(child, scratch)),
                rest: rest.as_ref().map(|r| Box::new(Self::prepare(r, scratch))),
            },
            RecipeKind::Scalar { problem, buffered } => {
                let batches = if *buffered {
                    (problem.n.next_multiple_of(4) + 2).min(problem.vector().unwrap().n)
                } else {
                    1
                };
                scratch.require(problem.n * batches);
                Self::Scalar {
                    problem: problem.clone(),
                    buffered: *buffered,
                }
            }
            RecipeKind::Generic {
                layout,
                child,
                twiddle,
            } => {
                let stage_child = Backend {
                    node: Box::new(Self::prepare(twiddle, scratch)),
                };
                Self::Generic {
                    decimation: layout.decimation,
                    stage: Box::new(Generic::new(*layout, stage_child)),
                    child: Box::new(Self::prepare(child, scratch)),
                }
            }
            RecipeKind::Bluestein {
                problem,
                len,
                child,
            } => {
                let child = Backend {
                    node: Box::new(Self::prepare(child, scratch)),
                };
                Self::Convolution(Box::new(Convolution::bluestein(
                    convolution_layout(problem),
                    *len,
                    child,
                    scratch,
                )))
            }
            RecipeKind::Rader {
                problem,
                first,
                second,
                omega,
            } => {
                let first = Backend {
                    node: Box::new(Self::prepare(first, scratch)),
                };
                let second = Backend {
                    node: Box::new(Self::prepare(second, scratch)),
                };
                let omega = Backend {
                    node: Box::new(Self::prepare(omega, scratch)),
                };
                Self::Convolution(Box::new(Convolution::rader(
                    convolution_layout(problem),
                    first,
                    second,
                    omega,
                    scratch,
                )))
            }
        }
    }
    fn run(&mut self, memory: &mut Memory<'_>, input: Base, output: Base, scratch: &mut Scratch) {
        match self {
            Self::Nop => {}
            Self::Copy(copy) => match (input.slot, output.slot) {
                (Slot::Input, Slot::Output) => {
                    copy.process(memory.input, input.offset, memory.output, output.offset)
                }
                (Slot::Output, Slot::Input) => {
                    copy.process(memory.output, input.offset, memory.input, output.offset)
                }
                _ => {
                    debug_assert_eq!(input.offset, output.offset);
                    copy.inplace(memory.array(input.slot), input.offset);
                }
            },
            Self::Indirect {
                before,
                copy,
                child,
            } => {
                if *before {
                    copy.run(memory, input, output, scratch);
                    child.run(memory, output, output, scratch);
                } else {
                    child.run(memory, input, input, scratch);
                    copy.run(memory, input, output, scratch);
                }
            }
            Self::Transpose {
                blocks,
                input_step,
                output_step,
                copy,
                child,
                rest,
            } => {
                for block in 0..*blocks {
                    let source = input.add(block * *input_step);
                    let destination = output.add(block * *output_step);
                    copy.run(memory, source, destination, scratch);
                    child.run(memory, destination, destination, scratch);
                }
                rest.run(
                    memory,
                    input.add(*blocks * *input_step),
                    output.add(*blocks * *output_step),
                    scratch,
                );
            }
            Self::Leaf {
                problem,
                kernel,
                paired,
                buffered,
            } => {
                let vector = problem.vector().unwrap();
                let n = problem.n;
                let batch = if *buffered {
                    n.next_multiple_of(4) + 2
                } else {
                    1
                };
                for first in (0..vector.n).step_by(batch) {
                    let count = batch.min(vector.n - first);
                    for b in 0..count {
                        for j in 0..n {
                            let value =
                                memory.get(input, (first + b) * vector.input + j * problem.input);
                            scratch.input[b * n + j] =
                                ordered(value, *buffered && problem.input_reversed);
                        }
                    }
                    for b in 0..count {
                        let source = &mut scratch.input[b * n..(b + 1) * n];
                        let destination = &mut scratch.output[b * n..(b + 1) * n];
                        if *paired {
                            direct2::process(
                                source,
                                destination,
                                !*buffered && problem.input_reversed,
                            );
                        } else {
                            kernel.process(source, destination);
                        }
                    }
                    for b in 0..count {
                        for j in 0..n {
                            memory.set(
                                output,
                                (first + b) * vector.output + j * problem.output,
                                scratch.output[b * n + j],
                            );
                        }
                    }
                }
            }
            Self::Loop { dim, child } => {
                for i in 0..dim.n {
                    child.run(
                        memory,
                        input.add(i * dim.input),
                        output.add(i * dim.output),
                        scratch,
                    );
                }
            }
            Self::Ct {
                stage,
                weights,
                child,
            } => {
                let square = stage.kind == Kind::Q1;
                if !square {
                    child.run(memory, input, output, scratch);
                }
                let base = if square { input } else { output };
                let r = stage.radix;
                let size = if square { r * r } else { r };
                for v in 0..if square { 1 } else { stage.vectors } {
                    for j in 0..stage.m {
                        let base = base.add(v * stage.vs + j * stage.ms);
                        for k in 0..size {
                            let index = if square {
                                (k / r) * stage.vs + (k % r) * stage.rs
                            } else {
                                k * stage.rs
                            };
                            scratch.input[k] =
                                ordered(memory.get(base, index), stage.swap_components);
                        }
                        let factors = &weights[j * (r - 1)..(j + 1) * (r - 1)];
                        if stage.scalar {
                            scalar_twiddle::apply(
                                stage.kind,
                                r,
                                &mut scratch.input[..size],
                                factors,
                            );
                        } else {
                            twiddle::apply(
                                stage.kind,
                                r,
                                &scratch.input[..size],
                                &mut scratch.output[..size],
                                factors,
                                stage.inverse,
                            );
                        }
                        for k in 0..size {
                            let index = if square {
                                (k / r) * stage.vs + (k % r) * stage.rs
                            } else {
                                k * stage.rs
                            };
                            memory.set(
                                base,
                                index,
                                ordered(
                                    if stage.scalar {
                                        scratch.input[k]
                                    } else {
                                        scratch.output[k]
                                    },
                                    stage.swap_components,
                                ),
                            );
                        }
                    }
                }
                if square {
                    child.run(memory, input, output, scratch);
                }
            }
            Self::Buffer {
                problem,
                count,
                distance,
                data,
                child,
                rest,
            } => {
                let vector = problem.vector().unwrap();
                let mut first = 0;
                while first + *count <= vector.n {
                    let source = memory.array(input.slot);
                    let mut buffered = Memory {
                        input: source,
                        output: data,
                    };
                    child.run(
                        &mut buffered,
                        Base {
                            slot: Slot::Input,
                            offset: input.offset + first * vector.input,
                        },
                        Base {
                            slot: Slot::Output,
                            offset: 0,
                        },
                        scratch,
                    );
                    for v in 0..*count {
                        for j in 0..problem.n {
                            memory.set(
                                output,
                                (first + v) * vector.output + j * problem.output,
                                ordered(
                                    data[v * *distance + j],
                                    problem.input_reversed != problem.output_reversed,
                                ),
                            );
                        }
                    }
                    first += *count;
                }
                if let Some(rest) = rest {
                    rest.run(
                        memory,
                        input.add(first * vector.input),
                        output.add(first * vector.output),
                        scratch,
                    );
                }
            }
            Self::Scalar { problem, buffered } => {
                let vector = problem.vector().unwrap();
                let n = problem.n;
                let batch = if *buffered {
                    n.next_multiple_of(4) + 2
                } else {
                    1
                };
                for first in (0..vector.n).step_by(batch) {
                    let count = batch.min(vector.n - first);
                    for b in 0..count {
                        for j in 0..n {
                            let value =
                                memory.get(input, (first + b) * vector.input + j * problem.input);
                            scratch.input[b * n + j] = ordered(value, problem.input_reversed);
                        }
                    }
                    for b in 0..count {
                        scalar::process(
                            &scratch.input[b * n..(b + 1) * n],
                            &mut scratch.output[b * n..(b + 1) * n],
                        );
                    }
                    for b in 0..count {
                        for j in 0..n {
                            let value = ordered(scratch.output[b * n + j], problem.output_reversed);
                            memory.set(
                                output,
                                (first + b) * vector.output + j * problem.output,
                                value,
                            );
                        }
                    }
                }
            }
            Self::Generic {
                decimation,
                stage,
                child,
            } => {
                if matches!(decimation, Decimation::Dit) {
                    child.run(memory, input, output, scratch);
                    stage.process(memory.array(output.slot), output.offset, scratch);
                } else {
                    stage.process(memory.array(input.slot), input.offset, scratch);
                    child.run(memory, input, output, scratch);
                }
            }
            Self::Convolution(convolution) => {
                convolution.load(|offset| memory.get(input, offset));
                convolution.execute(memory.array(output.slot), output.offset, scratch);
            }
        }
    }
}

fn convolution_layout(problem: &Problem) -> Layout {
    Layout {
        n: problem.n,
        input: problem.input,
        output: problem.output,
        input_reversed: problem.input_reversed,
        output_reversed: problem.output_reversed,
    }
}

/// An independently planned convolution transform. Prime algorithms need
/// different strides and independent pair orderings for their child FFTs.
pub(super) struct Backend {
    node: Box<Node>,
}
impl Backend {
    pub(super) fn process(
        &mut self,
        input: &mut [Complex32],
        input_offset: usize,
        output: &mut [Complex32],
        output_offset: usize,
        scratch: &mut Scratch,
    ) {
        let mut memory = Memory { input, output };
        self.node.run(
            &mut memory,
            Base {
                slot: Slot::Input,
                offset: input_offset,
            },
            Base {
                slot: Slot::Output,
                offset: output_offset,
            },
            scratch,
        );
    }
    pub(super) fn inplace(&mut self, data: &mut [Complex32], scratch: &mut Scratch) {
        let mut unused = [];
        let mut memory = Memory {
            input: &mut unused,
            output: data,
        };
        self.node.run(
            &mut memory,
            Base {
                slot: Slot::Output,
                offset: 0,
            },
            Base {
                slot: Slot::Output,
                offset: 0,
            },
            scratch,
        );
    }
}

pub(super) struct Transform {
    row: Node,
    column: Node,
    output: Vec<Complex32>,
    scratch: Scratch,
}
impl Transform {
    pub(super) fn new(width: usize, height: usize, inverse: bool) -> io::Result<Self> {
        let mut planner = Planner {
            cache: HashMap::new(),
        };
        let row_problem = Problem {
            n: if width == 1 { height } else { width },
            input: 1,
            output: 1,
            vectors: vec![Dim {
                n: if width == 1 { 1 } else { height },
                input: width,
                output: width,
            }],
            inplace: false,
            input_aligned: true,
            output_aligned: true,
            preserve: true,
            input_reversed: inverse,
            output_reversed: inverse,
        };
        let column_problem = Problem {
            n: height,
            input: width,
            output: width,
            vectors: vec![Dim {
                n: width,
                input: 1,
                output: 1,
            }],
            inplace: true,
            input_aligned: true,
            output_aligned: true,
            preserve: true,
            input_reversed: inverse,
            output_reversed: inverse,
        };
        let no_plan = || io::Error::other("FFT: no compatible native-profile plan");
        let row = planner.solve(row_problem).ok_or_else(no_plan)?;
        let column = if width == 1 || height == 1 {
            Rc::new(Recipe::nop())
        } else {
            planner.solve(column_problem).ok_or_else(no_plan)?
        };
        let mut scratch = Scratch {
            input: Vec::new(),
            output: Vec::new(),
        };
        let row = Node::prepare(&row, &mut scratch);
        let column = Node::prepare(&column, &mut scratch);
        Ok(Self {
            row,
            column,
            output: vec![Complex32::default(); width * height],
            scratch,
        })
    }
    pub(super) fn process(&mut self, data: &mut Vec<Complex32>) {
        let mut memory = Memory {
            input: data,
            output: &mut self.output,
        };
        self.row.run(
            &mut memory,
            Base {
                slot: Slot::Input,
                offset: 0,
            },
            Base {
                slot: Slot::Output,
                offset: 0,
            },
            &mut self.scratch,
        );
        self.column.run(
            &mut memory,
            Base {
                slot: Slot::Output,
                offset: 0,
            },
            Base {
                slot: Slot::Output,
                offset: 0,
            },
            &mut self.scratch,
        );
        std::mem::swap(data, &mut self.output);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rustfft::num_complex::Complex64;

    fn signal(n: usize, plane: usize) -> Vec<Complex32> {
        (0..n)
            .map(|j| {
                Complex32::new(
                    ((j * 17 + plane * 11 + 3) % 31) as f32 / 31.0 - 0.5,
                    ((j * 13 + plane * 7 + 7) % 29) as f32 / 29.0 - 0.5,
                )
            })
            .collect()
    }
    fn dft(input: &[Complex64], inverse: bool) -> Vec<Complex64> {
        (0..input.len())
            .map(|k| {
                input
                    .iter()
                    .enumerate()
                    .map(|(j, value)| {
                        let angle = std::f64::consts::TAU * (j * k) as f64 / input.len() as f64
                            * if inverse { 1.0 } else { -1.0 };
                        let (sin, cos) = angle.sin_cos();
                        *value * Complex64::new(cos, sin)
                    })
                    .sum()
            })
            .collect()
    }
    fn near(actual: &[Complex32], expected: &[Complex64], tolerance: f64, context: &str) {
        for (index, (a, e)) in actual.iter().zip(expected).enumerate() {
            assert!(
                (a.re as f64 - e.re).abs() <= tolerance && (a.im as f64 - e.im).abs() <= tolerance,
                "{context} sample {index}: {a:?} vs {e:?}"
            );
        }
    }
    #[test]
    fn paired_store_kernels_preserve_each_complex_frequency() {
        for n in 2..=64 {
            if !direct2::supported(n) {
                continue;
            }
            let source = signal(n, 0);
            let input: Vec<_> = source
                .iter()
                .map(|z| Complex64::new(z.re as f64, z.im as f64))
                .collect();
            let mut output = vec![Complex32::default(); n];
            for inverse in [false, true] {
                direct2::process(&source, &mut output, inverse);
                near(
                    &output,
                    &dft(&input, inverse),
                    n as f64 * 2e-6,
                    "paired store",
                );
            }
        }
    }
    #[test]
    fn all_twiddle_families_match_dit_or_transposed_dif_definitions() {
        for kind in [Kind::T1, Kind::T1u, Kind::T2, Kind::T3, Kind::Q1] {
            for r in 2..=64 {
                if !twiddle::supported(kind, r) {
                    continue;
                }
                let square = kind == Kind::Q1;
                let size = if square { r * r } else { r };
                let source = signal(size, 0);
                let angle = 0.173_f64;
                let weights: Vec<_> = (1..r)
                    .map(|k| {
                        let (sin, cos) = (angle * k as f64).sin_cos();
                        Complex32::new(cos as f32, sin as f32)
                    })
                    .collect();
                let mut output = vec![Complex32::default(); size];
                for inverse in [false, true] {
                    let sign = if inverse { 1.0 } else { -1.0 };
                    let mut expected = vec![Complex64::default(); size];
                    for row in 0..if square { r } else { 1 } {
                        let mut input: Vec<_> = source[row * r..(row + 1) * r]
                            .iter()
                            .map(|z| Complex64::new(z.re as f64, z.im as f64))
                            .collect();
                        if !square {
                            for (k, value) in input.iter_mut().enumerate() {
                                let (sin, cos) = (sign * angle * k as f64).sin_cos();
                                *value *= Complex64::new(cos, sin);
                            }
                        }
                        let transformed = dft(&input, inverse);
                        for (k, mut value) in transformed.into_iter().enumerate() {
                            if square {
                                let (sin, cos) = (sign * angle * k as f64).sin_cos();
                                value *= Complex64::new(cos, sin);
                                expected[k * r + row] = value;
                            } else {
                                expected[k] = value;
                            }
                        }
                    }
                    twiddle::apply(kind, r, &source, &mut output, &weights, inverse);
                    near(
                        &output,
                        &expected,
                        r as f64 * 8e-6,
                        &format!("{kind:?} r={r} inverse={inverse}"),
                    );
                }
            }
        }
    }
    fn compare_image_with_dft(width: usize, height: usize) {
        for inverse in [false, true] {
            let mut transform = Transform::new(width, height, inverse).unwrap();
            for plane in 0..2 {
                let mut source = signal(width * height, plane);
                let mut expected: Vec<_> = source
                    .iter()
                    .map(|z| Complex64::new(z.re as f64, z.im as f64))
                    .collect();
                for row in expected.chunks_exact_mut(width) {
                    row.copy_from_slice(&dft(row, inverse));
                }
                for x in 0..width {
                    let column: Vec<_> = (0..height).map(|y| expected[y * width + x]).collect();
                    for (y, value) in dft(&column, inverse).into_iter().enumerate() {
                        expected[y * width + x] = value;
                    }
                }
                transform.process(&mut source);
                near(
                    &source,
                    &expected,
                    (width * height) as f64 * 5e-7,
                    &format!("{width}x{height} inverse={inverse} plane={plane}"),
                );
            }
        }
    }

    #[test]
    fn composite_strides_transposes_and_reused_planes_match_complex_dft() {
        for (width, height) in [(32, 24), (48, 40), (63, 45), (77, 35), (96, 80)] {
            compare_image_with_dft(width, height);
        }
    }

    #[test]
    fn prime_axes_and_reused_convolution_buffers_match_complex_dft() {
        for (width, height) in [(173, 3), (3, 179), (193, 5), (5, 257), (337, 1), (386, 3)] {
            compare_image_with_dft(width, height);
        }
    }

    #[test]
    fn all_scalar_leaves_preserve_independent_real_and_imaginary_values() {
        for n in 2..=64 {
            if !scalar::supported(n) {
                continue;
            }
            let source = signal(n, 0);
            let input: Vec<_> = source
                .iter()
                .map(|z| Complex64::new(z.re as f64, z.im as f64))
                .collect();
            let mut output = vec![Complex32::default(); n];
            scalar::process(&source, &mut output);
            near(&output, &dft(&input, false), n as f64 * 2e-6, "scalar leaf");
        }
    }

    #[test]
    fn generic_composite_axes_and_reused_planes_match_complex_dft() {
        for (width, height) in [
            (18, 1),
            (24, 1),
            (49, 1),
            (173, 1),
            (323, 2),
            (2, 323),
            (289, 1),
            (1, 437),
        ] {
            compare_image_with_dft(width, height);
        }
    }

    #[test]
    fn generic_dit_dif_and_all_buffer_batches_preserve_complex_frequencies() {
        for inverse in [false, true] {
            for (n, decimation, batch) in [
                (323, Decimation::Dit, None),
                (323, Decimation::Dif, None),
                (4096, Decimation::Dit, Some(4)),
                (4096, Decimation::Dit, Some(8)),
                (4096, Decimation::Dit, Some(16)),
                (4096, Decimation::Dit, Some(32)),
                (4096, Decimation::Dit, Some(64)),
            ] {
                let mut planner = Planner {
                    cache: HashMap::new(),
                };
                let problem = Problem {
                    n,
                    input: 1,
                    output: 1,
                    vectors: Vec::new(),
                    inplace: false,
                    input_aligned: true,
                    output_aligned: true,
                    preserve: false,
                    input_reversed: inverse,
                    output_reversed: inverse,
                };
                let recipe = planner
                    .generic(
                        &problem,
                        Flags::RELAXED,
                        if batch.is_some() { 64 } else { 17 },
                        decimation,
                        batch,
                    )
                    .unwrap();
                let mut scratch = Scratch {
                    input: Vec::new(),
                    output: Vec::new(),
                };
                let mut backend = Backend {
                    node: Box::new(Node::prepare(&recipe, &mut scratch)),
                };
                let mut output = vec![Complex32::default(); n];
                for plane in 0..2 {
                    let mut source = signal(n, plane);
                    let bins = [0, 1, n / 2, n - 1];
                    let expected: Vec<_> = bins
                        .iter()
                        .map(|&k| {
                            source
                                .iter()
                                .enumerate()
                                .map(|(j, z)| {
                                    let angle = std::f64::consts::TAU * (j * k) as f64 / n as f64
                                        * if inverse { 1.0 } else { -1.0 };
                                    let (sin, cos) = angle.sin_cos();
                                    Complex64::new(z.re as f64, z.im as f64)
                                        * Complex64::new(cos, sin)
                                })
                                .sum()
                        })
                        .collect();
                    backend.process(&mut source, 0, &mut output, 0, &mut scratch);
                    let actual: Vec<_> = bins.iter().map(|&k| output[k]).collect();
                    near(&actual, &expected, n as f64 * 5e-7, "generic CT");
                }
            }
        }
    }

    #[test]
    fn scalar_twiddle_families_preserve_dit_and_transposed_dif_frequencies() {
        for kind in [Kind::T1, Kind::T2, Kind::Q1] {
            for radix in 2..=64 {
                if scalar_twiddle::metadata(kind, radix).is_none() {
                    continue;
                }
                let square = kind == Kind::Q1;
                let size = if square { radix * radix } else { radix };
                for inverse in [false, true] {
                    let sign = if inverse { 1.0 } else { -1.0 };
                    let angle = 0.173_f64;
                    let weights: Vec<_> = (1..radix)
                        .map(|k| {
                            let (sin, cos) = (angle * k as f64).sin_cos();
                            Complex32::new(cos as f32, sin as f32)
                        })
                        .collect();
                    let mut data = signal(size, 0);
                    let mut expected = vec![Complex64::default(); size];
                    for row in 0..if square { radix } else { 1 } {
                        let mut values: Vec<_> = data[row * radix..(row + 1) * radix]
                            .iter()
                            .map(|z| Complex64::new(z.re as f64, z.im as f64))
                            .collect();
                        if !square {
                            for (k, value) in values.iter_mut().enumerate() {
                                let (sin, cos) = (sign * angle * k as f64).sin_cos();
                                *value *= Complex64::new(cos, sin);
                            }
                        }
                        for (k, mut value) in dft(&values, inverse).into_iter().enumerate() {
                            if square {
                                let (sin, cos) = (sign * angle * k as f64).sin_cos();
                                value *= Complex64::new(cos, sin);
                                expected[k * radix + row] = value;
                            } else {
                                expected[k] = value;
                            }
                        }
                    }
                    for value in &mut data {
                        *value = ordered(*value, inverse);
                    }
                    scalar_twiddle::apply(kind, radix, &mut data, &weights);
                    for value in &mut data {
                        *value = ordered(*value, inverse);
                    }
                    near(&data, &expected, radix as f64 * 8e-6, "scalar twiddle");
                }
            }
        }
    }

    #[test]
    fn scalar_ct_odd_strides_buffer_tails_and_square_inplace_match_dft() {
        for inverse in [false, true] {
            for (kind, radix) in [(Kind::T1, 3), (Kind::T2, 5), (Kind::Q1, 3), (Kind::Q1, 6)] {
                for buffered in [false, true] {
                    let square = kind == Kind::Q1;
                    if square && buffered {
                        continue;
                    }
                    let m = if kind == Kind::T2 { 13 } else { 7 };
                    let n = radix * m;
                    let vectors = if square { radix } else { 3 };
                    let problem = Problem {
                        n,
                        input: if square { radix } else { 3 },
                        output: if square { 1 } else { 5 },
                        vectors: vec![Dim {
                            n: vectors,
                            input: if square { 1 } else { 3 * n + 1 },
                            output: if square { n } else { 5 * n + 1 },
                        }],
                        inplace: square,
                        input_aligned: false,
                        output_aligned: false,
                        preserve: true,
                        input_reversed: inverse,
                        output_reversed: inverse,
                    };
                    let vector = problem.vector().unwrap();
                    let mut planner = Planner {
                        cache: HashMap::new(),
                    };
                    let recipe = planner
                        .cooley(&problem, Flags::RELAXED, kind, radix, 1, buffered, false)
                        .unwrap();
                    let mut scratch = Scratch {
                        input: Vec::new(),
                        output: Vec::new(),
                    };
                    let mut backend = Backend {
                        node: Box::new(Node::prepare(&recipe, &mut scratch)),
                    };
                    let guard = Complex32::new(17.0, 23.0);
                    let extent = (vectors - 1) * vector.input + (n - 1) * problem.input + 1;
                    let output_extent =
                        (vectors - 1) * vector.output + (n - 1) * problem.output + 1;
                    let mut input = vec![guard; extent.max(output_extent)];
                    let mut output = vec![guard; input.len()];
                    let mut expected = vec![Complex64::new(17.0, 23.0); output.len()];
                    for v in 0..vectors {
                        let values = signal(n, v);
                        for (j, value) in values.iter().enumerate() {
                            input[v * vector.input + j * problem.input] = *value;
                        }
                        let values: Vec<_> = values
                            .iter()
                            .map(|z| Complex64::new(z.re as f64, z.im as f64))
                            .collect();
                        for (k, value) in dft(&values, inverse).into_iter().enumerate() {
                            expected[v * vector.output + k * problem.output] = value;
                        }
                    }
                    if square {
                        backend.inplace(&mut input, &mut scratch);
                        near(&input, &expected, n as f64 * 5e-7, "scalar square CT");
                    } else {
                        backend.process(&mut input, 0, &mut output, 0, &mut scratch);
                        near(&output, &expected, n as f64 * 5e-7, "scalar strided CT");
                    }
                }
            }
        }
    }

    #[test]
    fn native_selected_layout_graphs_preserve_every_complex_bit_and_copy_cost() {
        for case in super::super::oracle_layout_cases::CASES {
            let mut planner = Planner {
                cache: HashMap::new(),
            };
            let recipe = planner
                .solve(Problem {
                    n: case.n,
                    input: case.input_stride,
                    output: case.output_stride,
                    vectors: case
                        .vectors
                        .iter()
                        .map(|&(n, input, output)| Dim { n, input, output })
                        .collect(),
                    inplace: case.inplace,
                    input_aligned: case.input_aligned,
                    output_aligned: case.output_aligned,
                    preserve: true,
                    input_reversed: case.input_reversed,
                    output_reversed: case.output_reversed,
                })
                .unwrap_or_else(|| {
                    panic!(
                        "{} {}: missing native plan {}",
                        case.kind, case.name, case.plan
                    )
                });
            assert_eq!(
                recipe.cost.to_bits(),
                case.estimate.to_bits(),
                "{} native cost",
                case.name
            );
            let mut scratch = Scratch {
                input: Vec::new(),
                output: Vec::new(),
            };
            let mut backend = Backend {
                node: Box::new(Node::prepare(&recipe, &mut scratch)),
            };
            let mut input: Vec<_> = case
                .input_bits
                .iter()
                .map(|&[re, im]| Complex32::new(f32::from_bits(re), f32::from_bits(im)))
                .collect();
            let mut output = vec![Complex32::new(17.0, 23.0); case.output_bits.len()];
            let actual = if case.inplace {
                backend.inplace(&mut input, &mut scratch);
                &input
            } else {
                backend.process(&mut input, 0, &mut output, 0, &mut scratch);
                for (value, &[re, im]) in input.iter().zip(case.input_bits) {
                    assert_eq!(
                        [value.re.to_bits(), value.im.to_bits()],
                        [re, im],
                        "{} input preserved",
                        case.name
                    );
                }
                &output
            };
            for (index, (value, expected)) in actual.iter().zip(case.output_bits).enumerate() {
                assert_eq!(
                    [value.re.to_bits(), value.im.to_bits()],
                    *expected,
                    "{} sample{index}",
                    case.name
                );
            }
        }
    }

    #[test]
    fn singleton_axes_and_point_transform_match_complex_dft() {
        for (width, height) in [(1, 1), (1, 36), (36, 1), (1, 323), (323, 1)] {
            compare_image_with_dft(width, height);
        }
    }

    #[test]
    fn indirect_transpose_outer_batches_and_empty_or_nonempty_tails_match_dft() {
        for columns in [8, 9] {
            for inverse in [false, true] {
                let rows = 4;
                let plane_size = rows * columns;
                let mut planner = Planner {
                    cache: HashMap::new(),
                };
                let problem = Problem {
                    n: rows,
                    input: columns,
                    output: columns,
                    vectors: vec![
                        Dim {
                            n: 2,
                            input: plane_size,
                            output: plane_size,
                        },
                        Dim {
                            n: columns,
                            input: 1,
                            output: 1,
                        },
                    ],
                    inplace: true,
                    input_aligned: true,
                    output_aligned: true,
                    preserve: true,
                    input_reversed: inverse,
                    output_reversed: inverse,
                };
                let recipe = planner.transpose(&problem, Flags::RELAXED).unwrap();
                let mut scratch = Scratch {
                    input: Vec::new(),
                    output: Vec::new(),
                };
                let mut backend = Backend {
                    node: Box::new(Node::prepare(&recipe, &mut scratch)),
                };
                for seed in 0..2 {
                    let mut actual = signal(2 * plane_size, seed);
                    let mut expected = vec![Complex64::default(); actual.len()];
                    for plane in 0..2 {
                        for x in 0..columns {
                            let source: Vec<_> = (0..rows)
                                .map(|y| {
                                    let value = actual[plane * plane_size + y * columns + x];
                                    Complex64::new(value.re as f64, value.im as f64)
                                })
                                .collect();
                            for (y, value) in dft(&source, inverse).into_iter().enumerate() {
                                expected[plane * plane_size + y * columns + x] = value;
                            }
                        }
                    }
                    backend.inplace(&mut actual, &mut scratch);
                    near(&actual, &expected, 2e-6, "indirect transpose outer/tail");
                }
            }
        }
    }
}
