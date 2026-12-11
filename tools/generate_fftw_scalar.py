#!/usr/bin/env python3
"""Translate every FFTW 3.3.8 scalar n1 non-FMA codelet to logical forward Rust.

Copyright (c) 2003, 2007-14 Matteo Frigo
Copyright (c) 2003, 2007-14 Massachusetts Institute of Technology
SPDX-License-Identifier: GPL-2.0-or-later
"""
import argparse
from pathlib import Path
import re
from generate_fftw_codelets import HEADER, args, require


class Expression:
    """Small, exhaustive C arithmetic grammar; no C evaluation or textual fallback."""
    def __init__(self, text, n, symbols):
        self.tokens = re.findall(r'[A-Za-z_]\w*|\d+|[^\s]', text)
        self.position = 0
        self.n = n
        self.symbols = symbols

    def take(self, expected=None):
        if self.position == len(self.tokens):
            raise ValueError('Truncated expression')
        token = self.tokens[self.position]
        self.position += 1
        if expected is not None and token != expected:
            raise ValueError(f'Expected {expected}, got {token}')
        return token

    def peek(self):
        return self.tokens[self.position] if self.position < len(self.tokens) else None

    def parse(self):
        result = self.sum()
        if self.peek() is not None:
            raise ValueError(f'Unparsed expression tokens: {self.tokens[self.position:]}')
        return result

    def sum(self):
        result = self.product()
        while self.peek() in ('+', '-'):
            op = self.take()
            result = f'({result} {op} {self.product()})'
        return result

    def product(self):
        result = self.atom()
        while self.peek() == '*':
            self.take('*')
            result = f'({result} * {self.atom()})'
        return result

    def index(self, stride):
        if self.peek() == '0':
            self.take('0')
            index = 0
        else:
            self.take('WS'); self.take('('); self.take(stride); self.take(',')
            index = int(self.take())
            self.take(')')
        if not 0 <= index < self.n:
            raise ValueError('Scalar index out of bounds')
        return index

    def atom(self):
        token = self.take()
        if token == '(':
            value = self.sum()
            self.take(')')
            return value
        if token in ('+', '-'):
            return f'({token}{self.atom()})'
        if token in ('ri', 'ii'):
            self.take('[')
            index = self.index('is')
            self.take(']')
            component = 're' if token == 'ri' else 'im'
            return f'input[{index}].{component}'
        if token in ('FMA', 'FNMS', 'FMS', 'FNMA'):
            self.take('(')
            a = self.sum(); self.take(',')
            b = self.sum(); self.take(',')
            c = self.sum(); self.take(')')
            return {'FMA': f'(({a} * {b}) + {c})',
                    'FNMS': f'({c} - ({a} * {b}))',
                    'FMS': f'(({a} * {b}) - {c})',
                    'FNMA': f'(-(({a} * {b}) + {c}))'}[token]
        if token not in self.symbols:
            raise ValueError(f'Unknown scalar expression token: {token}')
        return token


def translate(source, n):
    if source.count('#else') != 1:
        raise ValueError('Expected exactly one non-FMA branch')
    branch = source.split('#else')[1]
    branch = re.sub(r'/\*.*?\*/', '', branch, flags=re.S)
    name = f'n1_{n}'
    match = require(
        r'\s*#include "dft/scalar/n.h"\s*static void ' + name +
        r'\(const R \*ri, const R \*ii, R \*ro, R \*io, stride is, stride os, INT v, INT ivs, INT ovs\)'
        r'\s*\{(.*?)\n\}\s*static const kdft_desc desc = \{ ' + str(n) + ', "' + name +
        r'", \{(\d+), (\d+), (\d+), (\d+)\}, &GENUS, 0, 0, 0, 0 \};'
        r'\s*void X\(codelet_' + name + r'\) \(planner \*p\) \{\s*'
        r'X\(kdft_register\) \(p, ' + name + r', &desc\);\s*\}\s*#endif\s*', branch)
    body = match[1]
    cost = int(match[2]) + int(match[3]) + 2 * int(match[4]) + int(match[5])
    prefix, loop = body.split('for (', 1)
    constants = []
    symbols = set()
    def constant(m):
        symbols.add(m[1])
        constants.append(f'    const {m[1]}: f32 = {m[2].lstrip("+")}_f32;')
        return ''
    prefix = re.sub(r'DK\((KP[0-9_]+),\s*([+-]\d+\.\d+)\);', constant, prefix)
    require(r'\s*\{\s*INT i;\s*', prefix)
    header, loop = loop.split('{', 1)
    require(r'i = v; i > 0; i = i - 1, ri = ri \+ ivs, ii = ii \+ ivs, ro = ro \+ ovs, io = io \+ ovs, MAKE_VOLATILE_STRIDE\(\d+, is\), MAKE_VOLATILE_STRIDE\(\d+, os\)\)\s*', header)
    loop = require(r'(.*)\}\s*\}\s*', loop)[1]
    output = [f'fn {name}(input: &[Complex32], output: &mut [Complex32]) {{', *constants]
    depth = 1
    stores = set()
    for m in re.finditer(r'\s*([{}]|[^{};]+;)', loop):
        token = m[1].strip()
        if token == '{':
            output.append('    ' * depth + '{')
            depth += 1
            continue
        if token == '}':
            depth -= 1
            if depth < 1:
                raise ValueError('Unbalanced scalar scope')
            output.append('    ' * depth + '}')
            continue
        if token.startswith('E '):
            for variable in args(token[2:-1]):
                require(r'T\w+', variable)
                symbols.add(variable)
                output.append('    ' * depth + f'let mut {variable}: f32;')
            continue
        assignment = require(r'(.*?)\s*=\s*(.*);', token)
        lhs, rhs = assignment[1], assignment[2]
        if lhs.startswith(('ro[', 'io[')):
            store = require(r'(ro|io)\[(.*)\]', lhs)
            index_parser = Expression(store[2], n, symbols)
            index = index_parser.index('os')
            if index_parser.peek() is not None:
                raise ValueError('Unparsed scalar store index')
            component = 're' if store[1] == 'ro' else 'im'
            if (index, component) in stores:
                raise ValueError('Duplicate scalar store')
            stores.add((index, component))
            lhs = f'output[{index}].{component}'
        else:
            require(r'T\w+', lhs)
            if lhs not in symbols:
                raise ValueError('Undeclared scalar assignment')
        expression = Expression(rhs, n, symbols).parse()
        output.append('    ' * depth + f'{lhs} = {expression};')
    remainder = re.sub(r'\s*([{}]|[^{};]+;)', '', loop)
    if remainder.strip() or depth != 1 or stores != {(i, c) for i in range(n) for c in ('re', 'im')}:
        raise ValueError('Incomplete scalar body or stores')
    output.append('}')
    return '\n'.join(output), cost


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('source', type=Path)
    parser.add_argument('--output', type=Path, default=Path(__file__).resolve().parents[1] / 'crates/siril-core/src/filters/fft/scalar.rs')
    ns = parser.parse_args()
    records = []
    for path in sorted((ns.source / 'dft/scalar/codelets').glob('n1_*.c')):
        n = int(require(r'n1_(\d+)\.c', path.name)[1])
        rust, cost = translate(path.read_text(), n)
        records.append((n, rust, cost))
    if not records:
        raise ValueError('No scalar n1 codelets found')
    header = HEADER[:HEADER.index('// Each SIMD complex lane')]
    header = header.replace('generate_fftw_codelets.py', 'generate_fftw_scalar.py').replace('dft/simd/common/n1{f,b}v_*.c', 'dft/scalar/codelets/n1_*.c')
    header = header.replace('clippy::excessive_precision', 'clippy::excessive_precision, unused_parens')
    parts = [header, '// Scalar R and E are f32. Macro products and sums remain unfused.\n// All upstream descriptors have zero stride restrictions.\n#[cfg(test)]\npub(super) fn supported(n: usize) -> bool { cost(n).is_some() }',
             'pub(super) fn cost(n: usize) -> Option<usize> {\n    match n {']
    parts.extend(f'        {n} => Some({cost}),' for n, _, cost in records)
    parts.append('        _ => None,\n    }\n}')
    parts.append('pub(super) fn process(input: &[Complex32], output: &mut [Complex32]) {\n    debug_assert_eq!(input.len(), output.len());\n    match input.len() {')
    parts.extend(f'        {n} => n1_{n}(input, output),' for n, _, _ in records)
    parts.append('        _ => panic!("Unsupported FFTW scalar n1 kernel"),\n    }\n}')
    parts.extend(rust for _, rust, _ in records)
    ns.output.write_text('\n\n'.join(parts) + '\n', encoding='utf-8')


if __name__ == '__main__':
    main()
