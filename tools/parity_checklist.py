#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-3.0-or-later
"""Join upstream inventory, outstanding requirements and pinned CLI comparison evidence."""

import argparse
from collections import Counter
import hashlib
import json
from pathlib import Path
import re

from parity_inventory import REVISION, collect
import parity_stack as stack

MANIFEST = Path(__file__).resolve().parents[1] / 'docs' / 'acceptance.json'


def sha256(path):
    with path.open('rb') as handle:
        digest = hashlib.sha256()
        for chunk in iter(lambda: handle.read(1024 * 1024), b''):
            digest.update(chunk)
    return digest.hexdigest()


def comparison_cases(path, candidate):
    if path is None:
        return {}, None
    report = json.loads(path.read_text(encoding='utf-8'))
    reference = report.get('reference') or {}
    digest = reference.get('sha256', '')
    version = reference.get('reported_version', '')
    if (report.get('mode') != 'comparison' or not re.fullmatch('[0-9a-f]{64}', digest)
            or reference.get('execution') not in ('native', 'wsl')
            or not re.fullmatch(r'siril 0\.99\.11-5a770750[0-9a-f]*', version, re.I)):
        raise ValueError('not a fixed-version comparison report (smoke results do not count)')
    if candidate is None or report.get('candidate_sha256') != sha256(candidate):
        raise ValueError('comparison report does not match --candidate binary')
    if report.get('harness_sha256') != sha256(Path(stack.__file__)):
        raise ValueError('comparison report is stale: the comparison harness changed')
    if report.get('fixture_sha256') != sha256(Path(stack.extra.__file__)):
        raise ValueError('comparison report is stale: the fixture generator changed')
    return report['cases'], reference


def inventory_rows(inventory, implemented):
    def row(ident, source, description, kind):
        return {'id': ident, 'kind': kind, 'source': source, 'behavior': description,
                'status': 'partial' if ident in implemented else 'unmapped'}
    for name in sorted(set(inventory['actions']) | set(inventory['registered_actions'])):
        yield row(f'action/{name}', 'src/gui/siril3.glade; src/gui/siril-window.c', name, 'action')
    for widget, signal, handler in inventory['signals']:
        yield row(f'signal/{widget}/{signal}/{handler}', 'src/gui/siril3.glade', handler, 'signal')
    for key in inventory['shortcuts']:
        signature = '/'.join((key['keys'] or '<unset>', key['title'] or '<untitled>'))
        yield row('shortcut/' + signature, 'src/gui/siril-shortcuts.ui', signature, 'shortcut')
    for option in inventory['cli_options']:
        yield row('flag/' + option['name'], 'src/main-cli.c', f"--{option['name']} / -{option['short']}", 'flag')
    for command in inventory['commands']:
        yield row('command/' + command['name'].lower(), 'src/core/command_list.h', command['usage'], 'command')
    for script in inventory['scripts']:
        yield row('script/' + Path(script).name, script, 'Unmodified shipped script: input to saved output', 'script')


def case_row(group, name, fixture):
    links = ['flag/directory', 'flag/script', 'command/requires']
    if fixture is stack.error_fixture:
        script, diagnostic = stack.GEOMETRY_ERRORS[name]
        links += ['command/' + script.splitlines()[-1].split()[0].lower()]
        if script.startswith('load '):
            links += ['command/load']
        behavior = script
        criterion = f'Exit 1; diagnostic contains {diagnostic!r}; no output.'
    else:
        if fixture is stack.extra.shipped_fixture:
            script = group.removeprefix('shipped-') + '.ssf'
            links += [f'script/{script}']
            behavior = f'Run unmodified {script}; compare {name}.fit'
        elif fixture is stack.extra.format_fixture:
            links += ['command/load', 'command/save']
            behavior = f"Import {group.removeprefix('format-')} image and save as FITS"
        elif fixture is stack.extra.conversion_fixture:
            links += ['command/cd', 'command/convert']
            if name == 'converted_sum':
                links += ['command/stack']
            behavior = f'Convert unordered FITS inputs with -start=7 and -out, then compare {name}.fit'
        elif fixture is stack.extra.dark_fixture:
            links += ['command/preprocess']
            behavior = 'Preprocess FITS with master dark, bias, flat and default hot-pixel correction'
        elif fixture is stack.extra.ser_fixture:
            links += ['command/stack', 'command/set32bits']
            behavior = f"Sum frames from {group.removeprefix('format-ser-')} SER and save as FITS"
        elif fixture is stack.registration_fixture:
            links += ['command/register', 'command/set32bits']
            behavior = 'register field_ -minpairs=8 ' + stack.REGISTRATION_METHODS[group.removeprefix('registration-')]
            if name == 'integration':
                links += ['command/stack']
                behavior += '; stack registered frames with sum'
        elif fixture is stack.geometry_fixture:
            links += ['command/load', 'command/save', f'command/{name}']
            behavior = 'load FITS; ' + stack.GEOMETRY_COMMANDS[name] + '; save FITS (no WCS)'
        elif fixture is stack.calibration_fixture:
            links += ['command/preprocess'] + (['command/stack'] if name == 'calibrated_stack' else [])
            behavior = 'preprocess lights_ -bias=bias -flat=flat'
            if name == 'calibrated_stack':
                behavior += '; stack pp_lights_ mean w 4 3 -norm=addscale'
        else:
            links += ['command/stack', 'command/set16bits' if name in stack.FORCED else 'command/set32bits']
            behavior = 'stack lights_ ' + (stack.METHODS | stack.FORCED)[name]
        criterion = ('Compare saved FITS layout, OBJECT, EXPTIME, DATE-OBS, EXPSTART and EXPEND; '
                     'integer pixels exact; normalized float fixture tolerance 1e-7 absolute.')
        if name.endswith('.seq'):
            criterion = f'Match frame records, reference index and shift row count; shifts within {stack.SHIFT_TOLERANCE_PX} px.'
        elif name == 'selection':
            criterion = 'Match the ordered list of selected frame numbers.'
    return {'id': f'compare/{group}/{name}', 'kind': 'comparison', 'links': links,
            'source': 'tools/parity_stack.py', 'fixture': group, 'behavior': behavior,
            'criterion': criterion, 'status': 'not_run'}


def build(inventory, manifest, results):
    implemented = set(manifest['partly_implemented'])
    entries = list(inventory_rows(inventory, implemented))
    lookup = {row['id']: row for row in entries}
    if implemented - lookup.keys():
        raise ValueError(f"unknown implementation annotations: {sorted(implemented - lookup.keys())}")
    cases = []
    declared = set()
    for group, fixture, _, labels in stack.suites_for('all'):
        for name in labels:
            declared.add((group, name))
            row = case_row(group, name, fixture)
            if evidence := results.get(group, {}).get(name):
                if type(evidence.get('pass')) is not bool:
                    raise ValueError(f"missing boolean comparison verdict for {row['id']}")
                row['status'] = 'passed' if evidence['pass'] else 'failed'
                row['evidence'] = evidence
            for parent in row['links']:
                lookup[parent].setdefault('cases', []).append(row['id'])
            cases.append(row)
    unexpected = {(group, name) for group, rows in results.items() for name in rows} - declared
    if unexpected:
        raise ValueError(f'unknown comparison cases: {sorted(unexpected)}')
    for entry in entries:
        if any(case['status'] == 'passed' and entry['id'] in case['links'] for case in cases):
            entry['status'] = 'partial'  # A linked fixture proves only that fixture, not the entire entry.
    manual = [{'kind': 'requirement', **row} for row in manifest['requirements']]
    if any(row['status'] not in ('unmapped', 'partial', 'not_implemented', 'blocked') for row in manual):
        raise ValueError('manual requirements cannot declare a pass without executable or reviewed evidence')
    rows = entries + manual + cases
    if len({row['id'] for row in rows}) != len(rows):
        raise ValueError('duplicate checklist IDs')
    return rows


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('upstream', type=Path)
    parser.add_argument('--report', type=Path, help='report from parity_stack.py with a fixed-version reference')
    parser.add_argument('--candidate', type=Path, help='require report evidence for this exact binary')
    parser.add_argument('--require-all', action='store_true', help='fail if any tracked item is open')
    args = parser.parse_args()
    try:
        results, reference = comparison_cases(args.report, args.candidate)
        rows = build(collect(args.upstream), json.loads(MANIFEST.read_text(encoding='utf-8')), results)
    except (ValueError, TypeError, KeyError, OSError) as error:
        parser.error(str(error))
    counts = {}
    for kind in sorted({row['kind'] for row in rows}):
        counts[kind] = dict(sorted(Counter(row['status'] for row in rows if row['kind'] == kind).items()))
    gate = all(row['status'] == 'passed' for row in rows)
    print(json.dumps({'revision': REVISION, 'reference': reference, 'summary': counts,
                      'release_gate': gate, 'items': rows}, ensure_ascii=True, indent=2))
    if args.require_all and not gate:
        return 2
    return int(any(row['status'] == 'failed' for row in rows))


if __name__ == '__main__':
    raise SystemExit(main())
