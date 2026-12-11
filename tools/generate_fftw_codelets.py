#!/usr/bin/env python3
"""Translate FFTW 3.3.8 common SIMD direct codelets, non-FMA branch.

Copyright (c) 2003, 2007-14 Matteo Frigo
Copyright (c) 2003, 2007-14 Massachusetts Institute of Technology
SPDX-License-Identifier: GPL-2.0-or-later

Usage: python tools/generate_fftw_codelets.py target/fftw-3.3.8
No C compiler or FFTW runtime is used by the generated Rust implementation.
"""
import argparse
from pathlib import Path
import re

SIZES = (2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16, 20, 25, 32, 64, 128)


def require(pattern, text):
    match = re.fullmatch(pattern, text, re.S)
    if not match:
        raise ValueError(f"Unrecognized grammar: {text!r}")
    return match


def args(text):
    result, depth, start = [], 0, 0
    for i, c in enumerate(text):
        if c in '([':
            depth += 1
        elif c in ')]':
            depth -= 1
            if depth < 0:
                raise ValueError('Unbalanced expression')
        elif c == ',' and depth == 0:
            result.append(text[start:i].strip())
            start = i + 1
    if depth:
        raise ValueError('Unbalanced expression')
    result.append(text[start:].strip())
    return result


def address(text, pointer, stride, n):
    m = require(r'&\(' + pointer + r'\[(0|WS\(' + stride + r',\s*\d+\))\]\)', text)
    index = 0 if m[1] == '0' else int(re.search(r'\d+', m[1])[0])
    if not 0 <= index < n:
        raise ValueError('Codelet index out of range')
    return index


def expression(text, n):
    if re.fullmatch(r'T\w+', text):
        return text
    m = require(r'(\w+)\((.*)\)', text)
    op, aa = m[1], args(m[2])
    arities = {'LD': 3, 'LDK': 1, 'VADD': 2, 'VSUB': 2, 'VMUL': 2,
               'VFMA': 3, 'VFNMS': 3, 'VFMS': 3, 'VBYI': 1}
    if op not in arities or len(aa) != arities[op]:
        raise ValueError(f'Unknown operation or arity: {text}')
    if op == 'LD':
        index = address(aa[0], 'xi', 'is', n)
        require('ivs', aa[1])
        address(aa[2], 'xi', 'is', n)
        return f'input[{index}]'
    if op == 'LDK':
        require(r'KP[0-9_]+', aa[0])
        return f'splat({aa[0]})'
    names = {'VADD': 'add', 'VSUB': 'sub', 'VMUL': 'mul', 'VFMA': 'fma',
             'VFNMS': 'fnms', 'VFMS': 'fms', 'VBYI': 'by_i'}
    return names[op] + '(' + ', '.join(expression(a, n) for a in aa) + ')'


def codelet(source, direction, n):
    if source.count('#else') != 1:
        raise ValueError('Expected exactly one non-FMA branch')
    branch = source.split('#else')[1]
    name = f'n1{direction}v_{n}'
    m = re.search(r'static void ' + name + r'\([^\n]*\)\s*\{(.*?)\n\}', branch, re.S)
    if m is None:
        raise ValueError(f'Missing function {name}')
    body = m[1]
    constants = []
    for match in re.finditer(r'DVK\((KP[0-9_]+),\s*([+]\d+\.\d+)\);', body):
        constants.append(f'    const {match[1]}: f32 = {match[2].lstrip("+")}_f32;')
    prefix, loop = body.split('for (', 1)
    # Validate the entire setup, not only the arithmetic statements.
    prefix = re.sub(r'DVK\(KP[0-9_]+,\s*[+]\d+\.\d+\);', '', prefix)
    real_in, real_out = ('ri', 'ro') if direction == 'f' else ('ii', 'io')
    require(r'\s*\{\s*INT i;\s*const R \*xi;\s*R \*xo;\s*xi = ' + real_in + r';\s*xo = ' + real_out + r';\s*', prefix)
    header, loop = loop.split('{', 1)
    require(r'i = v; i > 0; i = i - VL, xi = xi \+ \(VL \* ivs\), xo = xo \+ \(VL \* ovs\), MAKE_VOLATILE_STRIDE\(\d+, is\), MAKE_VOLATILE_STRIDE\(\d+, os\)\)\s*', header)
    require(r'.*\}\s*\}\s*VLEAVE\(\);\s*', loop)
    loop = re.sub(r'\}\s*\}\s*VLEAVE\(\);\s*$', '', loop)
    result = [f'fn {name}(input: &[Complex32], output: &mut [Complex32]) {{', *constants]
    depth = 1
    # Braces and semicolon statements exhaustively partition the loop body.
    for token in re.findall(r'[{}]|[^{};]+;', loop):
        token = token.strip()
        if token == '{':
            result.append('    ' * depth + '{')
            depth += 1
        elif token == '}':
            depth -= 1
            result.append('    ' * depth + '}')
        elif token.startswith('V '):
            declarations = args(token[2:-1])
            for variable in declarations:
                require(r'T\w+', variable)
                result.append('    ' * depth + f'let mut {variable}: Complex32;')
        elif token.startswith('ST('):
            aa = args(require(r'ST\((.*)\);', token)[1])
            if len(aa) != 4:
                raise ValueError('Unexpected store arity')
            index = address(aa[0], 'xo', 'os', n)
            require('ovs', aa[2])
            address(aa[3], 'xo', 'os', n)
            result.append('    ' * depth + f'output[{index}] = {expression(aa[1], n)};')
        else:
            assignment = require(r'(T\w+) = (.*);', token)
            result.append('    ' * depth + f'{assignment[1]} = {expression(assignment[2], n)};')
    remainder = re.sub(r'[{}]|[^{};]+;', '', loop)
    if remainder.strip() or depth != 1:
        raise ValueError('Unparsed loop content or unbalanced scopes')
    result.append('}')
    return '\n'.join(result)


HEADER = '''// Generated by tools/generate_fftw_codelets.py; do not edit.
// Source: FFTW 3.3.8, dft/simd/common/n1{f,b}v_*.c, #else branches.
// https://www.fftw.org/fftw-3.3.8.tar.gz
// Copyright (c) 2003, 2007-14 Matteo Frigo
// Copyright (c) 2003, 2007-14 Massachusetts Institute of Technology
//
// This program is free software; you can redistribute it and/or modify
// it under the terms of the GNU General Public License as published by
// the Free Software Foundation; either version 2 of the License, or
// (at your option) any later version.
//
// This program is distributed in the hope that it will be useful,
// but WITHOUT ANY WARRANTY; without even the implied warranty of
// MERCHANTABILITY or FITNESS FOR A PARTICULAR PURPOSE. See the
// GNU General Public License for more details.
//
// You should have received a copy of the GNU General Public License
// along with this program; if not, write to the Free Software
// Foundation, Inc., 51 Franklin Street, Fifth Floor, Boston, MA 02110-1301 USA.
// SPDX-License-Identifier: GPL-2.0-or-later
#![allow(non_snake_case, unused_mut, clippy::excessive_precision)]
use rustfft::num_complex::Complex32;

// Each SIMD complex lane is independent. Never contract these operations.
#[inline(always)]
fn splat(x: f32) -> Complex32 { Complex32::new(x, x) }
#[inline(always)]
fn add(a: Complex32, b: Complex32) -> Complex32 { Complex32::new(a.re + b.re, a.im + b.im) }
#[inline(always)]
fn sub(a: Complex32, b: Complex32) -> Complex32 { Complex32::new(a.re - b.re, a.im - b.im) }
#[inline(always)]
fn mul(a: Complex32, b: Complex32) -> Complex32 { Complex32::new(a.re * b.re, a.im * b.im) }
#[inline(always)]
fn fma(a: Complex32, b: Complex32, c: Complex32) -> Complex32 { add(mul(a, b), c) }
#[inline(always)]
fn fnms(a: Complex32, b: Complex32, c: Complex32) -> Complex32 { sub(c, mul(a, b)) }
#[inline(always)]
fn fms(a: Complex32, b: Complex32, c: Complex32) -> Complex32 { sub(mul(a, b), c) }
#[inline(always)]
fn by_i(a: Complex32) -> Complex32 { Complex32::new(-a.im, a.re) }
'''


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('fftw_source', type=Path)
    parser.add_argument('--output', type=Path, default=Path(__file__).resolve().parents[1] / 'crates/siril-core/src/filters/fft/codelets.rs')
    ns = parser.parse_args()
    parts = [HEADER, 'pub(super) fn supported(n: usize) -> bool {\n    matches!(n, ' + ' | '.join(map(str, SIZES)) + ')\n}']
    parts.append('pub(super) fn process(input: &[Complex32], output: &mut [Complex32], inverse: bool) {\n    debug_assert_eq!(input.len(), output.len());\n    match (input.len(), inverse) {')
    for n in SIZES:
        for direction, inverse in [('f', 'false'), ('b', 'true')]:
            parts.append(f'        ({n}, {inverse}) => n1{direction}v_{n}(input, output),')
    parts.append('        _ => unreachable!("unsupported FFTW direct codelet size"),\n    }\n}')
    costs = []
    for n in SIZES:
        for direction in ('f', 'b'):
            path = ns.fftw_source / f'dft/simd/common/n1{direction}v_{n}.c'
            source = path.read_text()
            parts.append(codelet(source, direction, n))
            descriptor = re.search(
                r'static const kdft_desc desc = \{ \d+, XSIMD_STRING\("n1[fb]v_\d+"\), '
                r'\{(\d+), (\d+), (\d+), (\d+)\}', source.split('#else')[1])
            if descriptor is None:
                raise ValueError(f'Missing operation counts: {path}')
            add, mul, fma, other = map(int, descriptor.groups())
            costs.append(f'        ({n}, {"true" if direction == "b" else "false"}) => Some({add + mul + 2 * fma + other}),')
    parts.append('pub(super) fn cost(n: usize, inverse: bool) -> Option<usize> {\n'
                 '    match (n, inverse) {\n' + '\n'.join(costs)
                 + '\n        _ => None,\n    }\n}')
    ns.output.parent.mkdir(parents=True, exist_ok=True)
    ns.output.write_text('\n\n'.join(parts) + '\n', encoding='utf-8')


if __name__ == '__main__':
    main()
