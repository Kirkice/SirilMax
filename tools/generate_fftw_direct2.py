#!/usr/bin/env python3
"""Generate all FFTW 3.3.8 non-FMA n2 SIMD direct kernels as independent lanes.

Copyright (c) 2003, 2007-14 Matteo Frigo
Copyright (c) 2003, 2007-14 Massachusetts Institute of Technology
SPDX-License-Identifier: GPL-2.0-or-later
"""
import argparse
from pathlib import Path
import re
from generate_fftw_codelets import codelet, args, require, HEADER


def translate(source, direction, n):
    if source.count('#else') != 1:
        raise ValueError('Expected exactly one non-FMA branch')
    branch = source.split('#else')[1]
    stores = {}
    paired = set()

    def address(text):
        index = int(require(r'&\(xo\[(\d+)\]\)', text)[1])
        if index % 2 or not 0 <= index < 2 * n:
            raise ValueError('Invalid paired-store address')
        return index // 2

    def store(match):
        op, aa = match[1], args(match[2])
        if len(aa) != 4:
            raise ValueError('Invalid paired-store arity')
        index = address(aa[0])
        if op == 'STM2':
            require(r'T\w+', aa[1]); require('ovs', aa[2]); address(aa[3])
            if index in stores:
                raise ValueError('Duplicate frequency store')
            stores[index] = aa[1]
            addr = '0' if index == 0 else f'WS(os, {index})'
            return f'ST(&(xo[{addr}]), {aa[1]}, ovs, &(xo[{addr}]));'
        require('ovs', aa[3])
        if index % 2 or index in paired or stores.get(index) != aa[1] or stores.get(index + 1) != aa[2]:
            raise ValueError('STN2 does not match the independent-lane STM2 stores')
        paired.add(index)
        return ''

    branch = re.sub(r'(STM2|STN2)\(([^;]*)\);', store, branch)
    if set(stores) != set(range(n)) or paired != set(range(0, n, 2)):
        raise ValueError('Incomplete paired-store coverage')
    name = f'n2{direction}v_{n}'
    desc = re.search(r'static const kdft_desc desc = \{ (.*?) \};', branch)[1]
    dm = require(str(n) + r', XSIMD_STRING\("' + name + r'"\), \{(\d+), (\d+), (\d+), 0\}, &GENUS, 0, 2, 0, 0', desc)
    # The direct translator validates the entire non-FMA function grammar.
    # Retain the conditional delimiter so its branch selection stays explicit.
    adapted = '#else' + branch.replace(name, f'n1{direction}v_{n}')
    rust = codelet(adapted, direction, n).replace(f'n1{direction}v_{n}', name)
    return rust, int(dm[1]) + int(dm[2]) + 2 * int(dm[3])


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('source', type=Path)
    parser.add_argument('--output', type=Path, default=Path('crates/siril-core/src/filters/fft/direct2.rs'))
    ns = parser.parse_args()
    records = []
    for path in sorted((ns.source / 'dft/simd/common').glob('n2?v_*.c')):
        m = re.fullmatch(r'n2([fb])v_(\d+)\.c', path.name)
        if not m:
            continue
        direction, n = m[1], int(m[2])
        rust, cost = translate(path.read_text(), direction, n)
        records.append((direction == 'b', n, path.stem, rust, cost))
    if not records:
        raise ValueError('No n2 direct kernels found')
    for inverse, n, *_ in records:
        if not any(r[:2] == (not inverse, n) for r in records):
            raise ValueError('Missing direction')
    header = HEADER.replace('generate_fftw_codelets.py', 'generate_fftw_direct2.py').replace('n1{f,b}v_*.c', 'n2{f,b}v_*.c')
    header = header.replace('add(mul(a, b), c)', 'add(c, mul(a, b))')
    parts = [header, '''// STM2 stores one frequency from every independent complex SIMD lane.
// SSE STN2 is a no-op. AVX STN2 interleaves two adjacent frequencies
// from those same independent lanes; it performs no arithmetic. Reducing
// both layouts to one lane therefore preserves exactly the STM2 values.
// Inverse input/output likewise remain physical real/imaginary pairs.
#[cfg(test)]
pub(super) fn supported(n: usize) -> bool { cost(n, false).is_some() }
pub(super) fn cost(n: usize, inverse: bool) -> Option<usize> {
    match (n, inverse) {''']
    for inverse, n, _, _, cost in records:
        parts.append(f'        ({n}, {str(inverse).lower()}) => Some({cost}),')
    parts += ['        _ => None,\n    }\n}', '''pub(super) fn process(input: &[Complex32], output: &mut [Complex32], inverse: bool) {
    debug_assert_eq!(input.len(), output.len());
    match (input.len(), inverse) {''']
    for inverse, n, name, *_ in records:
        parts.append(f'        ({n}, {str(inverse).lower()}) => {name}(input, output),')
    parts += ['        _ => panic!("Unsupported FFTW n2 kernel"),\n    }\n}']
    parts.extend(r[3] for r in records)
    ns.output.write_text('\n\n'.join(parts) + '\n', encoding='utf-8')


if __name__ == '__main__':
    main()
