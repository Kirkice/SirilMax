#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-3.0-or-later
"""Run pinned shipped scripts on local, non-synthetic FITS frame sets.

Each dataset has biases/, darks/, flats/, and lights/. Copies are made before
running, so input directories are never used as script working directories.
"""

import argparse
import hashlib
import json
from pathlib import Path
import re
import shutil
import subprocess
import tempfile

import parity_fixtures as fixtures
import parity_stack as stack

GROUPS = ('biases', 'darks', 'flats', 'lights')
EXTENSIONS = ('.fit', '.fits', '.fts')


def sha(path):
    with path.open('rb') as handle:
        return hashlib.file_digest(handle, 'sha256').hexdigest() if hasattr(hashlib, 'file_digest') else _sha(handle)


def _sha(handle):
    digest = hashlib.sha256()
    for block in iter(lambda: handle.read(1024 * 1024), b''):
        digest.update(block)
    return digest.hexdigest()


def inventory(dataset):
    result = {}
    for group in GROUPS:
        folder = dataset / group
        if not folder.is_dir():
            raise ValueError(f'missing {group}/ in dataset')
        paths = sorted(p for p in folder.iterdir() if p.is_file() and p.suffix.lower() in EXTENSIONS)
        if len(paths) < 2:
            raise ValueError(f'{group}/ needs at least two FITS frames')
        result.update({p.relative_to(dataset).as_posix(): sha(p) for p in paths})
    return result


def populate(dataset, hashes, script, destination):
    for group in GROUPS:
        (destination / group).mkdir()
    for relative, expected in hashes.items():
        target = destination / relative
        shutil.copyfile(dataset / relative, target)
        if sha(target) != expected:
            raise ValueError(f'input changed while copying: {relative}')
    (destination / 'stack.ssf').write_bytes(script)


def stages_for(old, new):
    # Discover produced stage frames rather than assuming the synthetic frame
    # count. A file produced on only one side remains a failed stage.
    stages = {'process/bias_stacked', 'process/pp_flat_stacked', 'process/dark_stacked'}
    numbered = re.compile(r'(?:pp_flat|pp_light|r_pp_light|(?:r_)?(?:Ha|OIII)_pp_light)_\d+')
    for side in (old, new):
        for path in (side / 'process').glob('*.fit'):
            if numbered.fullmatch(path.stem):
                stages.add(f'process/{path.stem}')
    return sorted(stages)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--candidate', type=Path, required=True)
    parser.add_argument('--reference-wsl', nargs=2, metavar=('DISTRO', 'EXE'), required=True)
    parser.add_argument('--upstream', type=Path, required=True)
    parser.add_argument('--source', required=True, help='dataset provenance (e.g. citation and crop)')
    parser.add_argument('--dataset', type=Path, required=True)
    parser.add_argument('--script', action='append', choices=fixtures.SHIPPED, required=True)
    parser.add_argument('--out', type=Path, required=True)
    args = parser.parse_args()
    distro, reference = args.reference_wsl
    prefix = ['wsl.exe', '-d', distro, '--exec']
    if subprocess.check_output(['git', '-C', str(args.upstream), 'rev-parse', 'HEAD'], text=True).strip() != stack.REVISION:
        parser.error(f'upstream must be at {stack.REVISION}')
    version = subprocess.check_output(prefix + [reference, '--version'], text=True).strip()
    if version != 'siril 0.99.11-5a770750':
        parser.error(f'unexpected reference version: {version}')
    reference_sha = subprocess.check_output(prefix + ['sha256sum', reference], text=True).split()[0]
    candidate = args.candidate.resolve(strict=True)
    if sha(candidate) == reference_sha:
        parser.error('candidate and reference must be distinct')
    dataset = args.dataset.resolve(strict=True)
    try:
        inputs = inventory(dataset)
    except (OSError, ValueError) as error:
        parser.error(str(error))
    report = {'mode': 'real-data workflow comparison', 'revision': stack.REVISION,
              'reference': {'version': version, 'sha256': reference_sha}, 'candidate_sha256': sha(candidate),
              'harness_sha256': sha(Path(__file__)), 'comparison_sha256': sha(Path(stack.__file__)),
              'dataset_source': args.source, 'input_sha256': inputs, 'scripts': {}}
    for name in dict.fromkeys(args.script):
        script = fixtures.script_bytes(args.upstream, name)
        cases = fixtures.SHIPPED[name]
        record = {'script_sha256': hashlib.sha256(script).hexdigest()}
        report['scripts'][name] = record
        try:
            with tempfile.TemporaryDirectory(prefix='siril-real-') as temporary:
                work = Path(temporary)
                old, new = work / 'reference', work / 'candidate'
                for path in (old, new):
                    path.mkdir()
                    populate(dataset, inputs, script, path)
                reference_run = stack.run(reference, old, cases, reference=True, prefix=prefix, shipped=True)
                candidate_run = stack.run(candidate, new, cases, shipped=True)
                record['cases'] = stack.shipped_comparison(name, cases, reference_run, candidate_run, old, new)
                record['stages'] = {stage: stack.shipped_fits(stage, old, new) for stage in stages_for(old, new)}
                record['pass'] = all(case['pass'] for case in (*record['cases'].values(), *record['stages'].values()))
        except (OSError, ValueError, subprocess.SubprocessError) as error:
            record.update(error=str(error), **{'pass': False})
        args.out.parent.mkdir(parents=True, exist_ok=True)
        args.out.write_text(json.dumps(report, indent=2, allow_nan=False) + '\n', encoding='utf-8')
    print(json.dumps({name: value['pass'] for name, value in report['scripts'].items()}))
    return int(not all(record['pass'] for record in report['scripts'].values()))


if __name__ == '__main__':
    raise SystemExit(main())
