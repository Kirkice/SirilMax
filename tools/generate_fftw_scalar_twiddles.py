#!/usr/bin/env python3
"""Translate all FFTW 3.3.8 scalar non-FMA t1, t2 and q1 codelets to Rust.

Copyright (c) 2003, 2007-14 Matteo Frigo
Copyright (c) 2003, 2007-14 Massachusetts Institute of Technology
SPDX-License-Identifier: GPL-2.0-or-later
"""
import argparse
from pathlib import Path
import re
from generate_fftw_codelets import HEADER, args, require
from generate_fftw_scalar import Expression as ScalarExpression


FAMILIES = {'t1': 'T1', 't2': 'T2', 'q1': 'Q1'}
SIZES = {
    't1': (2, 3, 4, 5, 6, 7, 8, 9, 10, 12, 15, 16, 20, 25, 32, 64),
    't2': (4, 5, 8, 10, 16, 20, 25, 32, 64),
    'q1': (2, 3, 4, 5, 6, 8),
}


class Expression(ScalarExpression):
    """Reuse scalar arithmetic, but keep every array access genuinely in-place."""
    def __init__(self, text, n, symbols, family, powers, weight_loads):
        super().__init__(text, n, symbols)
        self.family = family
        self.powers = powers
        self.weight_loads = weight_loads

    def integer(self):
        return int(require(r'0|[1-9][0-9]*', self.take())[0])

    def data_index(self):
        if self.peek() == '0':
            self.take('0')
            return 0
        index, seen = 0, set()
        while True:
            self.take('WS'); self.take('(')
            stride = self.take()
            if stride not in ('rs', 'vs') or stride in seen:
                raise ValueError('Invalid or repeated scalar data stride')
            if stride == 'vs' and self.family != 'q1':
                raise ValueError('Only Q1 has a row stride')
            seen.add(stride)
            self.take(',')
            k = self.integer()
            self.take(')')
            if not 0 <= k < self.n:
                raise ValueError('Scalar twiddle data index out of bounds')
            index += k * (self.n if stride == 'vs' else 1)
            if self.peek() != '+':
                return index
            self.take('+')

    def data_address(self):
        pointer = self.take()
        pointers = ('rio', 'iio') if self.family == 'q1' else ('ri', 'ii')
        if pointer not in pointers:
            raise ValueError(f'Invalid scalar twiddle pointer: {pointer}')
        self.take('[')
        index = self.data_index()
        self.take(']')
        component = 're' if pointer == pointers[0] else 'im'
        return index, component

    def atom(self):
        if self.peek() in ('ri', 'ii', 'rio', 'iio'):
            index, component = self.data_address()
            return f'data[{index}].{component}'
        if self.peek() == 'W':
            self.take('W'); self.take('[')
            index = self.integer()
            self.take(']')
            if index >= 2 * len(self.powers):
                raise ValueError('Scalar twiddle weight index out of bounds')
            self.weight_loads.add(index)
            component = 're' if index % 2 == 0 else 'im'
            return f'weights[{self.powers[index // 2] - 1}].{component}'
        return super().atom()


def twiddle_powers(text, family, n):
    if family == 't2':
        match = require(r'\s*((?:\{TW_CEXP, 0, [1-9][0-9]*\},\s*)+)\{TW_NEXT, 1, 0\}\s*', text)
        powers = [int(k) for k in re.findall(r'\{TW_CEXP, 0, ([1-9][0-9]*)\}', match[1])]
    else:
        require(r'\s*\{TW_FULL, 0, ' + str(n) + r'\},\s*\{TW_NEXT, 1, 0\}\s*', text)
        powers = list(range(1, n))
    if len(set(powers)) != len(powers) or any(not 0 < k < n for k in powers):
        raise ValueError('Invalid scalar twiddle powers')
    return powers


def translate(source, family, n):
    if source.count('#else') != 1:
        raise ValueError('Expected exactly one non-FMA branch')
    branch = re.sub(r'/\*.*?\*/', '', source.split('#else')[1], flags=re.S)
    name = f'{family}_{n}'
    square = family == 'q1'
    include = 'q' if square else 't'
    pointers = 'R *rio, R *iio' if square else 'R *ri, R *ii'
    signature = pointers + ', const R *W, stride rs, ' + ('stride vs, ' if square else '') + 'INT mb, INT me, INT ms'
    register = 'kdft_difsq_register' if square else 'kdft_dit_register'
    match = require(
        r'\s*#include "dft/scalar/' + include + r'\.h"\s*static void ' + name +
        r'\(' + re.escape(signature) + r'\)\s*\{(.*?)\n\}\s*'
        r'static const tw_instr twinstr\[\] = \{(.*?)\};\s*'
        r'static const ct_desc desc = \{ ' + str(n) + ', "' + name +
        r'", twinstr, &GENUS, \{(\d+), (\d+), (\d+), 0\}, (\d+), (\d+), (\d+) \};\s*'
        r'void X\(codelet_' + name + r'\) \(planner \*p\) \{\s*'
        r'X\(' + register + r'\) \(p, ' + name + r', &desc\);\s*\}\s*#endif\s*', branch)
    powers = twiddle_powers(match[2], family, n)
    metadata = tuple(int(match[i]) for i in range(3, 9))
    prefix, loop = match[1].split('for (', 1)
    constants, constant_symbols = [], set()

    def constant(m):
        if m[1] in constant_symbols:
            raise ValueError('Duplicate scalar constant')
        constant_symbols.add(m[1])
        constants.append(f'    const {m[1]}: f32 = {m[2].lstrip("+")}_f32;')
        return ''

    prefix = re.sub(r'DK\((KP[0-9_]+),\s*([+-]\d+\.\d+)\);', constant, prefix)
    require(r'\s*\{\s*INT m;\s*', prefix)
    header, loop = loop.split('{', 1)
    real, imag = ('rio', 'iio') if square else ('ri', 'ii')
    step = str(2 * len(powers))
    require(r'm = mb, W = W \+ \(mb \* ' + step + r'\); m < me; m = m \+ 1, ' +
            real + ' = ' + real + r' \+ ms, ' + imag + ' = ' + imag +
            r' \+ ms, W = W \+ ' + step + r', MAKE_VOLATILE_STRIDE\(' + str(2 * n) +
            r', rs\)' + (r', MAKE_VOLATILE_STRIDE\(0, vs\)' if square else '') + r'\)\s*', header)
    loop = require(r'(.*)\}\s*\}\s*', loop)[1]
    output = [f'fn {name}(data: &mut [Complex32], weights: &[Complex32]) {{', *constants]
    scopes, stores, weight_loads = [set()], set(), set()
    position = 0
    for statement in re.finditer(r'\s*([{}]|[^{};]+;)', loop):
        if loop[position:statement.start()].strip():
            raise ValueError('Unparsed scalar statement')
        position = statement.end()
        token = statement[1].strip()
        depth = len(scopes)
        if token == '{':
            output.append('    ' * depth + '{')
            scopes.append(set())
            continue
        if token == '}':
            if depth == 1:
                raise ValueError('Unbalanced scalar scope')
            scopes.pop()
            output.append('    ' * (depth - 1) + '}')
            continue
        if token.startswith('E '):
            for variable in args(token[2:-1]):
                require(r'T\w+', variable)
                if variable in scopes[-1] or variable in constant_symbols:
                    raise ValueError('Duplicate scalar variable')
                scopes[-1].add(variable)
                output.append('    ' * depth + f'let mut {variable}: f32;')
            continue
        assignment = require(r'(.*?)\s*=\s*(.*);', token)
        lhs, rhs = assignment[1], assignment[2]
        symbols = constant_symbols.union(*scopes)
        if lhs.startswith(('ri[', 'ii[', 'rio[', 'iio[')):
            parser = Expression(lhs, n, symbols, family, powers, weight_loads)
            index, component = parser.data_address()
            if parser.peek() is not None:
                raise ValueError('Unparsed scalar store index')
            if (index, component) in stores:
                raise ValueError('Duplicate scalar twiddle store')
            stores.add((index, component))
            lhs = f'data[{index}].{component}'
        else:
            require(r'T\w+', lhs)
            if lhs not in symbols:
                raise ValueError('Undeclared scalar assignment')
        expression = Expression(rhs, n, symbols, family, powers, weight_loads).parse()
        output.append('    ' * depth + f'{lhs} = {expression};')
    count = n * n if square else n
    if loop[position:].strip() or len(scopes) != 1:
        raise ValueError('Incomplete scalar twiddle body')
    if stores != {(i, c) for i in range(count) for c in ('re', 'im')}:
        raise ValueError('Incomplete scalar twiddle stores')
    if weight_loads != set(range(2 * len(powers))):
        raise ValueError('Unused scalar twiddle instruction')
    output.append('}')
    return '\n'.join(output), powers, metadata


EXTRA = '''use super::twiddle::Kind;

#[derive(Clone, Copy, Debug)]
pub(super) struct Metadata {
    pub add: usize,
    pub mul: usize,
    pub fma: usize,
    pub powers: &'static [usize],
    pub rs: usize,
    pub vs: usize,
    pub ms: usize,
}
// Forward, in-place scalar R/E=f32 arithmetic. Products and sums remain unfused.
// weights[p-1] = (cos(p*angle), sin(p*angle)); only metadata.powers are read.
// T1/T2 data have n complex values. Q1 is a row-major n*n tile with
// column stride rs=1 and row stride vs=n; retain its native DIF transpose.
// Metadata rs/vs/ms are the original descriptor's real-scalar restrictions,
// not the logical strides of the contiguous data passed to apply.
'''


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('source_root', type=Path)
    parser.add_argument('--output', type=Path, default=Path(__file__).resolve().parents[1] / 'crates/siril-core/src/filters/fft/scalar_twiddle.rs')
    ns = parser.parse_args()
    root = ns.source_root / 'dft/scalar/codelets'
    records = []
    for family, sizes in SIZES.items():
        paths = {p.name: p for p in root.glob(f'{family}_*.c')}
        expected = {f'{family}_{n}.c' for n in sizes}
        if set(paths) != expected:
            raise ValueError(f'Unexpected {family} source set: missing={sorted(expected - set(paths))}, extra={sorted(set(paths) - expected)}')
        for n in sizes:
            path = paths[f'{family}_{n}.c']
            try:
                rust, powers, metadata = translate(path.read_text(), family, n)
            except ValueError as error:
                raise ValueError(f'{path}: {error}') from error
            records.append((family, n, rust, powers, metadata))
    header = HEADER[:HEADER.index('// Each SIMD complex lane')]
    header = header.replace('generate_fftw_codelets.py', 'generate_fftw_scalar_twiddles.py').replace('dft/simd/common/n1{f,b}v_*.c', 'dft/scalar/codelets/{t1,t2,q1}_*.c')
    header = header.replace('clippy::excessive_precision', 'clippy::excessive_precision, unused_parens')
    parts = [header, EXTRA,
             'pub(super) fn metadata(kind: Kind, n: usize) -> Option<Metadata> {\n    match (kind, n) {']
    for family, n, _, powers, (add, mul, fma, rs, vs, ms) in records:
        parts.append(f'        (Kind::{FAMILIES[family]}, {n}) => Some(Metadata {{ add: {add}, mul: {mul}, fma: {fma}, powers: &{powers}, rs: {rs}, vs: {vs}, ms: {ms} }}),')
    parts += ['        _ => None,\n    }\n}',
              'pub(super) fn apply(kind: Kind, n: usize, data: &mut [Complex32], weights: &[Complex32]) {\n    let len = if kind == Kind::Q1 { n * n } else { n };\n    debug_assert_eq!(data.len(), len);\n    debug_assert_eq!(weights.len(), n - 1);\n    match (kind, n) {']
    parts.extend(f'        (Kind::{FAMILIES[family]}, {n}) => {family}_{n}(data, weights),' for family, n, *_ in records)
    parts.append('        _ => panic!("Unsupported FFTW scalar twiddle kernel"),\n    }\n}')
    parts.extend(rust for _, _, rust, _, _ in records)
    ns.output.write_text('\n\n'.join(parts) + '\n', encoding='utf-8')


if __name__ == '__main__':
    main()
