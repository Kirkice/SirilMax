#!/usr/bin/env python3
"""Translate all FFTW 3.3.8 common SIMD non-FMA twiddle codelets to Rust.

Copyright (c) 2003, 2007-14 Matteo Frigo
Copyright (c) 2003, 2007-14 Massachusetts Institute of Technology
SPDX-License-Identifier: GPL-2.0-or-later
"""
import argparse
from pathlib import Path
import re
from generate_fftw_codelets import args, require, HEADER

FAMILIES = {'t1': 'T1', 't1u': 'T1u', 't2': 'T2', 't3': 'T3', 'q1': 'Q1'}


def translate(source, name, family, n):
    if source.count('#else') != 1:
        raise ValueError('Expected one non-FMA branch')
    branch = source.split('#else')[1]
    body = re.search(r'static void ' + name + r'\([^\n]*\)\s*\{(.*?)\n\}', branch, re.S)[1]
    powers = [int(x) for x in re.findall(r'VTW\(0, (\d+)\)', branch)]
    if not powers or any(not 0 < x < n for x in powers):
        raise ValueError('Invalid twiddle instruction')
    tw = re.search(r'static const tw_instr twinstr\[\] = \{(.*?)\};', branch, re.S)[1]
    require(r'\s*(?:VTW\(0, \d+\),\s*)+\{TW_NEXT, VL, 0\}\s*', tw)
    desc = re.search(r'static const ct_desc desc = \{ (.*?) \};', branch)[1]
    dm = require(str(n) + r', XSIMD_STRING\("' + name + r'"\), twinstr, &GENUS, \{(\d+), (\d+), (\d+), 0\}, 0, 0, 0', desc)

    def address(text):
        inner = require(r'&\(x\[(.*?)\]\)', text)[1]
        if inner == '0':
            return 0
        terms = inner.split(' + ')
        index = 0
        seen = set()
        for term in terms:
            m = require(r'WS\((rs|vs), (\d+)\)', term)
            stride, k = m[1], int(m[2])
            if stride in seen or not 0 <= k < n or (stride == 'vs' and family != 'q1'):
                raise ValueError('Invalid data address')
            seen.add(stride)
            index += k * (n if stride == 'vs' else 1)
        return index

    def weight(text):
        off = require(r'&\(W\[(0|TWVL \* \d+)\]\)', text)[1]
        k = 0 if off == '0' else int(off.split('*')[1])
        if k % 2 or k // 2 >= len(powers):
            raise ValueError('Invalid twiddle offset')
        return f'weights[{powers[k // 2] - 1}]'

    def expr(text):
        if re.fullmatch(r'T\w+', text):
            return text
        m = require(r'(\w+)\((.*)\)', text)
        op, aa = m[1], args(m[2])
        if op == 'LD' and len(aa) == 3:
            i = address(aa[0]); require('ms', aa[1]); address(aa[2])
            return f'input[{i}]'
        if op == 'LDW' and len(aa) == 1:
            return weight(aa[0])
        if op == 'LDK' and len(aa) == 1:
            require(r'KP[0-9_]+', aa[0])
            return f'splat({aa[0]})'
        if op in ('BYTW', 'BYTWJ') and len(aa) == 2:
            helper = ('tw2' if family == 't2' else 'zmul') + ('j' if op == 'BYTWJ' else '')
            return f'{helper}({weight(aa[0])}, {expr(aa[1])})'
        ops = {'VADD': ('add', 2), 'VSUB': ('sub', 2), 'VMUL': ('mul', 2),
               'VFMA': ('fma', 3), 'VFNMS': ('fnms', 3), 'VFMS': ('fms', 3),
               'VBYI': ('by_i', 1),
               'VZMUL': ('zmul', 2), 'VZMULJ': ('zmulj', 2)}
        if op not in ops or len(aa) != ops[op][1]:
            raise ValueError(f'Unknown operation: {text}')
        return ops[op][0] + '(' + ', '.join(expr(a) for a in aa) + ')'

    constants = [f'    const {m[1]}: f32 = {m[2].lstrip("+")}_f32;'
                 for m in re.finditer(r'DVK\((KP[0-9_]+),\s*([+]\d+\.\d+)\);', body)]
    prefix, loop = body.split('for (', 1)
    prefix = re.sub(r'DVK\(KP[0-9_]+,\s*[+]\d+\.\d+\);', '', prefix)
    real = 'ii' if 'bv_' in name or 'buv_' in name else 'ri'
    require(r'\s*\{\s*INT m;\s*R \*x;\s*x = ' + real + r';\s*', prefix)
    header, loop = loop.split('{', 1)
    require(r'm = mb, W = W \+ \(mb \* \(\(TWVL / VL\) \* \d+\)\); m < me; m = m \+ VL, x = x \+ \(VL \* ms\), W = W \+ \(TWVL \* \d+\), MAKE_VOLATILE_STRIDE\(\d+, rs\)(?:, MAKE_VOLATILE_STRIDE\(\d+, vs\))?\)\s*', header)
    require(r'.*\}\s*\}\s*VLEAVE\(\);\s*', loop)
    loop = re.sub(r'\}\s*\}\s*VLEAVE\(\);\s*$', '', loop)
    result = [f'fn {name}(input: &[Complex32], output: &mut [Complex32], weights: &[Complex32]) {{', *constants]
    depth = 1
    for token in re.findall(r'[{}]|[^{};]+;', loop):
        token = token.strip()
        if token == '{':
            result.append('    ' * depth + '{'); depth += 1
        elif token == '}':
            depth -= 1; result.append('    ' * depth + '}')
        elif token.startswith('V '):
            for var in args(token[2:-1]):
                require(r'T\w+', var)
                result.append('    ' * depth + f'let mut {var}: Complex32;')
        elif token.startswith('ST('):
            aa = args(require(r'ST\((.*)\);', token)[1])
            if len(aa) != 4:
                raise ValueError('Invalid store arity')
            i = address(aa[0]); require('ms', aa[2]); address(aa[3])
            result.append('    ' * depth + f'output[{i}] = {expr(aa[1])};')
        else:
            m = require(r'(T\w+) = (.*);', token)
            result.append('    ' * depth + f'{m[1]} = {expr(m[2])};')
    if re.sub(r'[{}]|[^{};]+;', '', loop).strip() or depth != 1:
        raise ValueError('Unparsed loop')
    result.append('}')
    return '\n'.join(result), powers, tuple(int(dm[i]) for i in (1, 2, 3))


EXTRA = '''
#[inline(always)]
fn zmul(t: Complex32, s: Complex32) -> Complex32 { add(mul(s, splat(t.re)), mul(splat(t.im), by_i(s))) }
#[inline(always)]
fn zmulj(t: Complex32, s: Complex32) -> Complex32 { sub(mul(s, splat(t.re)), mul(splat(t.im), by_i(s))) }
#[inline(always)]
fn tw2(t: Complex32, s: Complex32) -> Complex32 { add(mul(Complex32::new(-t.im, t.im), Complex32::new(s.im, s.re)), mul(splat(t.re), s)) }
#[inline(always)]
fn tw2j(t: Complex32, s: Complex32) -> Complex32 { sub(mul(splat(t.re), s), mul(Complex32::new(-t.im, t.im), Complex32::new(s.im, s.re))) }

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum Kind { T1, T1u, T2, T3, Q1 }
#[derive(Clone, Copy, Debug)]
pub(super) struct Metadata {
    pub add: usize,
    pub mul: usize,
    pub fma: usize,
    pub powers: &'static [usize],
}
// All data are physical real/imaginary pairs, including inverse codelets.
// T weights[p-1] = (cos(p*angle), sin(p*angle)). T3 loads only
// metadata.powers and reconstructs other powers in the native arithmetic DAG.
// Q1 uses the same weights; tile index is vs*radix + rs. Its native DIF
// transpose is retained in the output, not undone by this interface.
'''


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('source', type=Path)
    parser.add_argument('--output', type=Path, default=Path('crates/siril-core/src/filters/fft/twiddle.rs'))
    ns = parser.parse_args()
    root = ns.source / 'dft/simd/common'
    records = []
    for path in sorted(root.glob('*.c')):
        m = re.fullmatch(r'(t1|t2|t3|q1)(f|b)(u?)v_(\d+)\.c', path.name)
        if not m:
            continue
        family = m[1] + m[3]
        if family not in FAMILIES:
            raise ValueError(f'Unknown family {family}')
        n = int(m[4]); name = path.stem
        code, powers, ops = translate(path.read_text(), name, family, n)
        records.append((family, n, m[2] == 'b', name, code, powers, ops))
    if not records:
        raise ValueError('No codelets found')
    for family, n, inverse, *_ in records:
        if not any(r[:3] == (family, n, not inverse) for r in records):
            raise ValueError('Missing direction')
    header = HEADER.replace('generate_fftw_codelets.py', 'generate_fftw_twiddles.py').replace('n1{f,b}v_*.c', '{t1,t1u,t2,t3,q1}{f,b}v_*.c')
    # SSE VFMA expands to VADD(c, VMUL(a,b)), preserving operand order.
    header = header.replace('add(mul(a, b), c)', 'add(c, mul(a, b))')
    parts = [header, EXTRA, 'pub(super) fn metadata(kind: Kind, radix: usize, inverse: bool) -> Option<Metadata> {\n    match (kind, radix, inverse) {']
    for family, n, inverse, name, _, powers, ops in records:
        parts.append(f'        (Kind::{FAMILIES[family]}, {n}, {str(inverse).lower()}) => Some(Metadata {{ add: {ops[0]}, mul: {ops[1]}, fma: {ops[2]}, powers: &{powers} }}),')
    parts += ['        _ => None,\n    }\n}', '#[cfg(test)]\npub(super) fn supported(kind: Kind, radix: usize) -> bool { metadata(kind, radix, false).is_some() }',
              'pub(super) fn apply(kind: Kind, radix: usize, input: &[Complex32], output: &mut [Complex32], weights: &[Complex32], inverse: bool) {\n    let len = if kind == Kind::Q1 { radix * radix } else { radix };\n    debug_assert!(input.len() == len && output.len() == len && weights.len() == radix - 1);\n    match (kind, radix, inverse) {']
    for family, n, inverse, name, *_ in records:
        parts.append(f'        (Kind::{FAMILIES[family]}, {n}, {str(inverse).lower()}) => {name}(input, output, weights),')
    parts += ['        _ => panic!("Unsupported FFTW twiddle kernel"),\n    }\n}']
    parts.extend(r[4] for r in records)
    ns.output.write_text('\n\n'.join(parts) + '\n', encoding='utf-8')


if __name__ == '__main__':
    main()
