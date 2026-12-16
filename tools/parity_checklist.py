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
    if report.get('camera_codec_sha256') != stack.camera_codec_digest(candidate):
        raise ValueError('comparison report does not match the companion camera codec DLL')
    if report.get('harness_sha256') != sha256(Path(stack.__file__)):
        raise ValueError('comparison report is stale: the comparison harness changed')
    if report.get('fixture_sha256') != sha256(Path(stack.extra.__file__)):
        raise ValueError('comparison report is stale: the fixture generator changed')
    if any(group.startswith('ddp-') for group in report['cases']):
        gui = report.get('ddp_reference') or {}
        if (not re.fullmatch('[0-9a-f]{64}', gui.get('sha256', ''))
                or not re.fullmatch(r'siril 0\.99\.11-5a770750[0-9a-f]*', gui.get('reported_version', ''), re.I)
                or gui.get('execution') not in ('native-gui', 'wsl-gui')):
            raise ValueError('DDP evidence requires the pinned real GUI oracle, not the script-forbidden CLI')
        for key, filename in [('session_harness_sha256', 'parity_session.rs'),
                              ('console_harness_sha256', 'parity_console.py')]:
            if report.get(key) != sha256(Path(__file__).with_name(filename)):
                raise ValueError('DDP comparison is stale: its session or GUI oracle adapter changed')
        basename = report.get('candidate_session_basename', '')
        if (not re.fullmatch(r'parity-session-[0-9a-f]{16}(?:\.exe)?', basename)
                or report.get('candidate_session_sha256') != sha256(candidate.parent / basename)):
            raise ValueError('DDP comparison does not match its production Session adapter')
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
    if fixture is stack.cli_fixture:
        args, stdin = stack.CLI_CASES[name]
        aliases = {"-d": "directory", "-s": "script", "-i": "initfile", "-f": "format", "-v": "version"}
        flags = [aliases.get(arg.split("=")[0], arg.split("=")[0].removeprefix("--"))
                 for arg in args if arg.startswith("-") and arg != "-"]
        links = [f"flag/{flag}" for flag in flags]
        behavior = " ".join(args) + ("; supply a script over stdin" if stdin else "")
        criterion = ("Match the pinned exit code and format/version output, script completion, "
                     "expected diagnostic or exact FITS product as applicable.")
    elif fixture is stack.extra.stats_fixture:
        links = {'stats-log': ['command/stat', 'command/bg', 'command/bgnoise', 'command/entropy',
                               'command/cdg'],
                 'histograms': ['command/histo'],
                 'histo-byte8': ['command/histo']}[name]
        behavior = {'stats-log': 'stat, bg, bgnoise, entropy and cdg on uint16, RGB, float32 and 8-bit images',
                    'histograms': 'histo on uint16, RGB and float32 images',
                    'histo-byte8': 'histo on an 8-bit image'}[name]
        criterion = ('Match the normalised log stream line for line (timings, epochs and directories '
                     'excluded) and the generated histo_*.dat bytes exactly.')
        if name == 'histo-byte8':
            criterion = ('Approved deviation: the pinned build aborts in GSL (exit 134) because '
                         'get_histo_size() returns 256 bins for BYTE_IMG while process_histo() reads '
                         '65536; accept the documented 65536-line output instead.')
        return {'id': f'compare/{group}/{name}', 'kind': 'comparison', 'links': links,
                'source': 'tools/parity_stack.py', 'fixture': group, 'behavior': behavior,
                'criterion': criterion, 'status': 'not_run'}
    elif fixture is stack.extra.cosmetic_fixture:
        suffix = "_cfa" if group.endswith("-cfa") else ""
        if name.endswith(".lst"):
            links += ["command/find_hot"]
        elif name.startswith("cosme_light_"):
            links += ["command/seqcosme" + suffix]
        elif name.startswith("cc_light_"):
            links += ["command/seqfind_cosme" + suffix]
        else:
            links += ["command/load", "command/save",
                      "command/" + ("cosme" if name == "listed" else "find_cosme") + suffix]
        return {'id': f'compare/{group}/{name}', 'kind': 'comparison', 'links': links,
                'source': 'src/filters/cosmetic_correction.c; src/core/command.c',
                'fixture': group, 'behavior': f'Native cosmetic correction: {group}/{name}',
                'criterion': 'Match native defect-list bytes, or image layout, metadata and every pixel; skip excluded frames.',
                'status': 'not_run'}
    elif fixture is stack.extra.sequence_commands_fixture:
        links += ["command/link", "command/merge", "command/stackall"]
        return {'id': f'compare/{group}/{name}', 'kind': 'comparison', 'links': links,
                'source': 'src/core/command.c; src/io/conversion.c',
                'fixture': group, 'behavior': f'Link, concatenate all frames and stack directory sequences: {name}',
                'criterion': 'Match source ordering, image layout, metadata and every output pixel.',
                'status': 'not_run'}
    elif fixture is stack.extra.ddp_fixture:
        links += ['command/ddp']
        return {'id': f'compare/{group}/{name}', 'kind': 'comparison', 'links': links,
                'source': 'src/core/siril.c::ddp; src/core/arithm.c', 'fixture': group,
                'behavior': dict(stack.extra.DDP_COMMANDS)[name],
                'criterion': 'Real pinned GUI command entry versus the production Rust interactive Session; match pixels, format, metadata and native no-op boundaries. This is not CLI DDP execution.',
                'status': 'not_run'}
    elif fixture is stack.extra.linear_match_fixture:
        links += ['command/load', 'command/linear_match', 'command/save']
        return {'id': f'compare/{group}/{name}', 'kind': 'comparison', 'links': links,
                'source': 'src/gui/linear_match.c; GSL 2.6 fit/linear.c', 'fixture': group,
                'behavior': 'Reference-masked native affine matching: ' + name,
                'criterion': 'Strict native mono/mixed-type comparison. Approved RGB correction additionally requires all planes to match separate native mono runs and an unaffected native first plane.',
                'status': 'not_run'}
    elif fixture is stack.extra.seqmtf_fixture:
        links += ['command/seqmtf', 'command/stack']
        return {'id': f'compare/{group}/{name}', 'kind': 'comparison', 'links': links,
                'source': 'src/gui/histogram.c; src/core/processing.c', 'fixture': group,
                'behavior': 'Selected-frame MTF, derived sequence chaining and stacking: ' + name,
                'criterion': 'Match all selected-frame pixels, preserved current image, metadata and downstream stacks for regular/FITSEQ/SER inputs.',
                'status': 'not_run'}
    elif fixture is stack.extra.seqcrop_fixture:
        links += ['command/seqcrop']
        if '-bounds-' not in group and '-error-' not in group:
            links += ['command/crop', 'command/load', 'command/save']
        if group.endswith('-chain'):
            links += ['command/seqmtf', 'command/stack']
        if name == 'sparse-cd':
            return {'id': f'compare/{group}/{name}', 'kind': 'comparison', 'links': links,
                    'source': 'src/io/image_format_fits.c:402-419; src/algos/geometry.c:385-472',
                    'fixture': group, 'behavior': 'Approved zero default for absent CD off-diagonal terms',
                    'criterion': 'Never execute native sparse-CD import. Require every selected crop frame, all WCS/observing/cutoff cards and producer identities to match a real native explicit-zero CD shadow; require matching input pixels and otherwise identical source headers, preserved current image and unchanged inputs.',
                    'status': 'not_run'}
        return {'id': f'compare/{group}/{name}', 'kind': 'comparison', 'links': links,
                'source': 'src/core/command.c:1320-1384; src/algos/geometry.c:385-472; src/algos/astrometry_solver.c; src/io/image_format_fits.c',
                'fixture': group, 'behavior': 'Selected-frame top-left sequence cropping, metadata and native container output: ' + group,
                'criterion': 'All cropped/caller planes: integer exact, float absolute tolerance 1e-7; all celestial and observing cards (numeric absolute tolerance 1e-10, TFLOAT MIPS-FLO/FHI 1e-7); assert cropped/caller PROGRAM identities separately (native Siril v0.99.11, candidate Siril Max). Match selected frames, filenames, native descriptor discovery, unchanged inputs, overwrite, downstream crops/MTF/stack and failure status. Current image must preserve exact pixels and every same-side serialized metadata card against a pre-crop SAVE baseline (only regenerated DATE is recorded as serialization clock); retain all pre-existing cross-writer metadata differences without attributing them to seqcrop. Out-of-bounds normalized coordinates are candidate-only approved safe-error evidence; native undefined memory access is never executed.',
                'status': 'not_run'}
    elif fixture is stack.extra.background_fixture:
        links += ['command/subsky' if '-single-' in group else 'command/seqsubsky']
        return {'id': f'compare/{group}/{name}', 'kind': 'comparison', 'links': links,
                'source': 'src/algos/background_extraction.c; GSL 2.6 multifit/multiwlinear.c',
                'fixture': group, 'behavior': 'Automatic background sampling, polynomial subtraction and native sequence outputs',
                'criterion': 'Integer samples exact, float absolute tolerance 1e-7; every frame, layout, metadata, input preservation and error status. Timed sequence dither must have identical closed epoch brackets. Unsafe native dimensions require explicit approved safe-error evidence.',
                'status': 'not_run'}
    elif fixture is stack.extra.seqstat_fixture:
        links += ['command/seqstat']
        return {'id': f'compare/{group}/{name}', 'kind': 'comparison', 'links': links,
                'source': 'src/algos/statistics.c; src/algos/statistics_float.c; src/io/seqfile.c',
                'fixture': group, 'behavior': 'BASIC/MAIN TSV, selected frames, channels and persistent statistics cache: ' + name,
                'criterion': 'Exact native report/cache bytes and exit status. Approved sparse correction requires exact projection of independently computed dense native rows; native out-of-bounds sparse path is not executed.',
                'status': 'not_run'}
    elif fixture is stack.extra.advanced_filter_fixture:
        family = group.split("-")[0]
        links += ["command/load", "command/save", "command/" + family]
        return {'id': f'compare/{group}/{name}', 'kind': 'comparison', 'links': links,
                'source': 'src/filters/; src/rt/; src/opencv/opencv.cpp',
                'fixture': group, 'behavior': stack.extra.ADVANCED_COMMANDS[family][name],
                'criterion': 'Same command on the same input: integer pixels exact, float absolute tolerance 1e-7; preserve layout and observation metadata.',
                'status': 'not_run'}
    elif fixture is stack.extra.fft_fixture:
        links += ["command/fftd", "command/ffti", "command/load", "command/save"]
        return {'id': f'compare/{group}/{name}', 'kind': 'comparison', 'links': links,
                'source': 'src/filters/fft.c', 'fixture': group,
                'behavior': 'Centered native FFT spectra, displayed modulus and inverse: ' + name,
                'criterion': 'Match spectral pixels, layout, fresh metadata and DFT type/order/normalization coefficients.',
                'status': 'not_run'}
    elif fixture in (stack.error_fixture, stack.toning_error_fixture):
        script, diagnostic = stack.COMMAND_ERRORS[name]
        links += ['command/' + script.splitlines()[-1].split()[0].lower()]
        if script.startswith('load '):
            links += ['command/load']
        behavior = script
        criterion = f'Exit 1; diagnostic contains {diagnostic!r}; no output.'
    else:
        if fixture is stack.extra.shipped_fixture:
            script = group.removeprefix('shipped-') + '.ssf'
            links += [f'script/{script}']
            stage = 'intermediate' if name.startswith('process/') else 'final'
            behavior = f'Run unmodified {script}; compare {stage} FITS: {name}.fit'
        elif fixture is stack.extra.camera_fixture:
            links += ['command/convert'] if group == 'camera-heic' else ['command/load', 'command/save']
            behavior = f"Import pinned {group.removeprefix('camera-')} camera fixture and compare FITS samples and camera metadata"
        elif fixture in (stack.extra.format_fixture, stack.extra.pic_fixture):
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
            if 'equalized' in group:
                behavior += '; equalize the CFA flat before normalizing it'
        elif fixture is stack.extra.ser_fixture:
            links += ['command/stack', 'command/set32bits']
            behavior = f"Sum frames from {group.removeprefix('format-ser-')} SER and save as FITS"
        elif fixture is stack.registration_fixture:
            links += ['command/register', 'command/set32bits']
            behavior = 'register field_ -minpairs=8 ' + stack.REGISTRATION_METHODS[group.removeprefix('registration-')]
            if name == 'integration':
                links += ['command/stack']
                behavior += '; stack registered frames with sum'
        elif fixture in (stack.demosaic_fixture, stack.xtrans_demosaic_fixture):
            depth = 'set32bits' if group.endswith('-float32') else 'set16bits'
            cmd = 'convert rgb -debayer' if name.startswith('rgb_') else 'preprocess light_ -debayer'
            links += ['flag/initfile', 'command/setcpu', f'command/{depth}', 'command/' + cmd.split()[0]]
            behavior = f'{cmd} with pinned {group.removeprefix("demosaic-")} settings'
        elif fixture is stack.fix_xtrans_fixture:
            links += ['flag/initfile', 'command/setcpu', 'command/set32bits', 'command/fix_xtrans']
            links += ['command/load', 'command/save'] if name == 'corrected' else ['command/preprocess']
            behavior = 'Correct X-Trans autofocus artifacts with configured AF/sample areas'
        elif fixture is stack.pipeline_container_fixture:
            links += ['command/convert', 'command/preprocess', 'command/register', 'command/stack', 'command/set32bits']
            behavior = f"Deep-sky pipeline on {group.removeprefix('pipeline-')} container (convert/preprocess/register/stack)"
        elif fixture is stack.dark_opt_fixture:
            links += ['command/preprocess', 'command/set32bits']
            behavior = 'Preprocess FITS with -dark=... -opt and synthetic -bias==2*$OFFSET'
        elif fixture is stack.nonnorm_float_stack_fixture:
            links += ['command/stack', 'command/set32bits']
            behavior = 'Stack non-normalized float32 FITS sequence without rescaling'
        elif fixture in (stack.pixel_fixture, stack.denoise_fixture):
            if fixture is stack.pixel_fixture:
                if name in stack.PIXEL_COMMANDS:
                    command = stack.PIXEL_COMMANDS[name]
                elif name.startswith("split_"):
                    command = "split split_r split_g split_b"
                elif name.endswith("16"):
                    command = stack.PIXEL_COMMANDS[name.removesuffix("16")]
                else:
                    raise KeyError(name)
            else:
                command = stack.DENOISE_COMMANDS[name]
            links += ['command/load', 'command/save', 'command/' + command.split()[0]]
            if name.endswith("16"):
                links.append('command/set16bits')
            behavior = 'load FITS; ' + command + '; save FITS'
        elif fixture is stack.geometry_fixture:
            links += ['command/load', 'command/save', f'command/{name}']
            behavior = 'load FITS; ' + stack.GEOMETRY_COMMANDS[name] + '; save FITS (no WCS)'
        elif fixture is stack.calibration_fixture:
            links += ['command/preprocess'] + (['command/stack'] if name == 'calibrated_stack' else [])
            behavior = 'preprocess lights_ -bias=bias -flat=flat'
            if name == 'calibrated_stack':
                behavior += '; stack pp_lights_ mean w 4 3 -norm=addscale'
        elif fixture is stack.extra.cfa_fixture:
            producer = {'CFA': 'command/split_cfa', 'Green': 'command/extract_green',
                        'Ha': 'command/extract_ha', 'OIII': 'command/extract_haoiii',
                        'grey': 'command/grey_flat'}
            if name in ('cfa-log', 'cfa-files'):
                links = ['command/load', 'command/save', *producer.values()]
                behavior = ('load CFA FITS; split_cfa, extract_Green, extract_Ha, extract_HaOIII and '
                            'grey_flat with the pinned Bayer settings; save every product')
            else:
                stem = name.removesuffix('.fit')
                if stem in {case[0] for case in stack.extra.CFA_CASES}:
                    links = ['command/load', 'command/save']
                    behavior = f'fixture source {name}'
                else:
                    prefix = 'CFA' if stem.startswith('CFA') else stem.split('_')[0]
                    links = ['command/load', 'command/save', producer[prefix]]
                    behavior = f'load CFA FITS; produce {name} through {producer[prefix].removeprefix("command/")}'
            criterion = ('Match the normalised log stream line for line and the product name set; every '
                         'product FITS must match layout, samples and CFA metadata exactly.')
        elif fixture is stack.extra.save_fixture:
            commands = [f'command/{command}' for command in stack.extra.SAVE_COMMANDS]
            if name in ('save-log', 'save-files'):
                links = ['command/load', 'command/save', *commands]
                behavior = 'load FITS; ' + ', '.join(stack.extra.SAVE_COMMANDS) + ' every source'
            else:
                command = name.removesuffix(Path(name).suffix).rsplit('_', 1)[1]
                links = ['command/load', 'command/' + command]
                behavior = f'load FITS; write {name} through {command}'
            criterion = ('Match the normalised log stream line for line and the product name set; BMP and '
                         'NetPBM byte for byte, PNG/JPEG/TIFF on decoded samples and tags.')
        elif fixture is stack.extra.wavelet_fixture:
            commands = ['command/wavelet', 'command/extract', 'command/wrecons']
            if name in ('wavelet-log', 'wavelet-files'):
                links = ['command/load', 'command/save', *commands]
                behavior = ('load FITS; wavelet 3 2 / 3 1 / 2 1, wrecons with equal and weighted '
                            'coefficients, extract 3 / 2 on uint16, RGB and float32 images')
            elif name.endswith('layer00.fit') or name.endswith('layer01.fit') or name.endswith('layer02.fit'):
                links = ['command/load', 'command/extract']
                behavior = f'produce {name} through extract'
            elif '_bs_' in name:
                links = ['command/load', 'command/wavelet', 'command/wrecons', 'command/save']
                behavior = f'produce {name} through wavelet + wrecons'
            elif '_lin_' in name:
                links = ['command/load', 'command/wavelet', 'command/save']
                behavior = f'produce {name} through the linear wavelet transform'
            else:
                links = ['command/load', 'command/wavelet', 'command/save']
                behavior = f'produce {name} through wavelet'
            criterion = ('Match the normalised log stream line for line and the product name set; every '
                         'product FITS (transform planes, reconstructed planes and extracted layers) must '
                         'match layout, samples and OBJECT/EXPTIME exactly.')
        elif fixture is stack.extra.satu_fixture:
            if name in ('satu-log', 'satu-files'):
                links = ['command/load', 'command/satu', 'command/save']
                behavior = ('load FITS; satu with +0.8, -0.6 and 2.5 on uint16 mono, uint16 RGB '
                            'and float32 images')
            else:
                links = ['command/load', 'command/satu', 'command/save']
                behavior = f'produce {name} through satu'
            criterion = ('Match the normalised log stream line for line and the product name set; every '
                         'satu product FITS must match layout, samples and OBJECT exactly.')
        elif fixture is stack.extra.gauss_fixture:
            if name in ('gauss-log', 'gauss-files'):
                links = ['command/load', 'command/gauss', 'command/unsharp', 'command/save']
                behavior = ('load FITS; gauss 1.0 / 0.8 / 2.5 and unsharp 1.0 0.5 / 2.0 -0.7 / '
                            '3.0 1.2 on uint16 mono, uint16 RGB and float32 images')
            else:
                command = 'gauss' if name.rsplit('_', 1)[1].startswith(('g08', 'g10', 'g25')) else 'unsharp'
                links = ['command/load', f'command/{command}', 'command/save']
                behavior = f'produce {name} through {command}'
            criterion = ('Match the normalised log stream line for line and the product name set; every '
                         'gauss/unsharp product FITS must match layout, samples and OBJECT exactly, which '
                         'pins the fixed-point 16-bit kernel and the float32 separable kernels down to the '
                         'last count and the round-half-to-even blend.')
        elif fixture is stack.extra.seqcfa_fixture:
            producer = {'CFA': 'command/seqsplit_cfa', 'G': 'command/seqextract_green',
                        'H': 'command/seqextract_ha', 'Ha': 'command/seqextract_haoiii',
                        'OIII': 'command/seqextract_haoiii'}
            if name in ('seqcfa-log', 'seqcfa-files'):
                links = sorted(set(producer.values()))
                behavior = ('seqsplit_cfa, seqextract_Green, seqextract_Ha (-prefix=) and '
                            'seqextract_HaOIII on uint16 and float32 CFA sequences')
            else:
                prefix = name.split('_')[0] if not name.startswith('CFA_') else 'CFA'
                links = [producer[prefix]]
                behavior = f'produce {name} through {producer[prefix].removeprefix("command/")}'
            criterion = ('Match the deterministic log emission points (saved file names and filter pattern) as a '
                         'multiset and every product FITS layout, samples and CFA metadata exactly; products of '
                         'the extract commands are numbered by source frame.')
        elif fixture is stack.extra.seqcfa_error_fixture:
            links = ['command/seqsplit_cfa']
            behavior = 'seqsplit_cfa on a three-layer sequence'
            criterion = "Exit 1; diagnostic contains 'Siril cannot split CFA channel'; no output."
        else:
            links += ['command/stack', 'command/set16bits' if name in stack.FORCED else 'command/set32bits']
            behavior = 'stack lights_ ' + (stack.METHODS | stack.FORCED)[name]
        criterion = ('Compare saved FITS layout, OBJECT, EXPTIME, DATE-OBS, EXPSTART and EXPEND; '
                     'integer pixels exact; normalized float fixture tolerance 1e-7 absolute.')
        if fixture in (stack.demosaic_fixture, stack.fix_xtrans_fixture, stack.xtrans_demosaic_fixture):
            criterion += ' Also match BAYERPAT, XBAYROFF, YBAYROFF and ROWORDER.'
        if name.endswith('.seq'):
            criterion = f'Match frame records, reference index and shift row count; shifts within {stack.SHIFT_TOLERANCE_PX} px.'
        elif name == 'selection':
            criterion = 'Match the ordered list of selected frame numbers.'
    return {'id': f'compare/{group}/{name}', 'kind': 'comparison', 'links': links,
            'source': 'tools/parity_stack.py', 'fixture': group, 'behavior': behavior,
            'criterion': criterion, 'status': 'not_run'}


def accepted_deviation(approval, reference, evidence):
    if (approval is None or reference is None or reference['sha256'] != approval['reference_sha256']
            or evidence.get('pass') is not False):
        return False
    if approval['check'] == 'missing-relative-script':
        check = evidence.get('missing_script_check') or {}
        return (reference.get('execution') == 'wsl'
                and evidence.get('reference_exit_code') == 139
                and evidence.get('candidate_exit_code') == 1
                and check.get('pinned_reference_defect') is True
                and check.get('root_only_fixture') is True
                and check.get('diagnostic_exact') is True
                and check.get('no_script_execution') is True
                and check.get('new_files') == [])
    if approval['check'] == 'fixbanding-uninitialized-rotation':
        check = evidence.get('fixbanding_rotation_check') or {}
        return (evidence.get('pixel_tolerance') == 0
                and evidence.get('metadata_differences') == {}
                and check.get('pass') is True
                and check.get('candidate_horizontal_exact') is True
                and check.get('reference_vertical_exact') is True)
    if approval['check'] == 'histo-byte8-upstream-gsl-abort':
        # `wsl.exe --exec` reports the reference SIGABRT as 134; a native run as -6.
        return (evidence.get('reference_exit') in (-6, 134)
                and evidence.get('candidate_exit') == 0
                and evidence.get('candidate_lines') == 65536
                and evidence.get('documented_output') is True)
    if approval['check'] == 'linear-match-rgb-uninitialized-count':
        check = evidence.get('linear_match_rgb_check') or {}
        shadows = check.get('shadow_comparisons') or []
        return (evidence.get('metadata_differences') == {}
                and evidence.get('pixel_tolerance') in (0, 1e-7)
                and check.get('pass') is True
                and (check.get('candidate_channelwise') or {}).get('pass') is True
                and (check.get('reference_first_channel') or {}).get('pass') is True
                and len(shadows) == 3
                and all(shadow.get('pass') is True for shadow in shadows))
    if approval['check'] == 'seqstat-sparse-index-oob':
        check = evidence.get('seqstat_sparse_check') or {}
        return (evidence.get('reference_exit_code') == 0
                and evidence.get('candidate_exit_code') == 0
                and check.get('pass') is True
                and check.get('artifacts') == {name: True for name in stack.extra.SEQSTAT_PRODUCTS}
                and check.get('native_sparse_executed') is False
                and check.get('reference_execution') == 'dense-independent-frame-projection'
                and check.get('selected_indices') == [0, 2]
                and check.get('image_numbers') == [1, 3]
                and check.get('source_defect') == 'statistics.c:682,703')
    if approval['check'] == 'background-small-dimensions':
        check = evidence.get('background_dimensions_check') or {}
        return (check.get('candidate_exit_code') == 1
                and check.get('native_unsafe_executed') is False
                and check.get('source_defect') == 'background_extraction.c:432-440'
                and check.get('diagnostic') is True
                and check.get('inputs_unchanged') is True
                and check.get('outputs') == []
                and check.get('dimensions') in ([16, 80], [96, 8]))
    if approval['check'] == 'seqcrop-out-of-bounds':
        check = evidence.get('seqcrop_bounds_check') or {}
        arguments = check.get('arguments')
        if arguments not in [list(tokens) for tokens in stack.extra.SEQCROP_BOUNDS.values()]:
            return False
        raw = [int(token) % 2**64 if int(token) < 0 else min(int(token), 2**64 - 1)
               for token in arguments]
        normalized = [((value + 2**31) % 2**32) - 2**31 for value in raw[:2]] + raw[2:]
        x, y, width, height = normalized
        return (check.get('candidate_exit_code') == 1
                and check.get('unsafe_native_executed') is False
                and check.get('source_defect') == 'command.c:1334-1356; geometry.c:395-407'
                and check.get('diagnostic') is True
                and check.get('inputs_unchanged') is True
                and check.get('outputs') == []
                and check.get('dimensions') == [17, 19]
                and check.get('raw_u64') == raw
                and check.get('normalized_region') == normalized
                and check.get('normalized_out_of_bounds') is True
                and 0 < width <= 17 and 0 < height <= 19
                and (x < 0 or y < 0 or x + width > 17 or y + height > 19))
    if approval['check'] == 'seqcrop-sparse-cd-uninitialized':
        check = evidence.get('seqcrop_sparse_cd_check') or {}
        comparison = evidence.get('comparison') or {}
        raw_headers = check.get('candidate_source_headers') or []
        shadow_headers = check.get('reference_shadow_headers') or []
        missing = ['CD1_2', 'CD2_1']
        return (check.get('pass') is True and comparison.get('pass') is True
                and check.get('candidate_exit_code') == check.get('reference_exit_code') == 0
                and comparison.get('candidate_exit_code') == comparison.get('reference_exit_code') == 0
                and check.get('native_sparse_executed') is False
                and check.get('reference_explicit_zeros') is True
                and check.get('source_defect') == 'image_format_fits.c:402-419'
                and check.get('container') in ('regular', 'fitseq')
                and check.get('missing_cd_terms') == missing
                and check.get('candidate_sparse_inputs') is True
                and check.get('input_pixels_match') is True
                and check.get('input_headers_match_except_explicit_zeros') is True
                and check.get('all_frames_match') is True
                and check.get('cropped_frame_count') == 2
                and check.get('current_image_pixels_preserved') is True
                and check.get('current_image_metadata_preserved') is True
                and check.get('inputs_unchanged') is True
                and comparison.get('inputs_unchanged') is True
                and comparison.get('current_image_pixels_preserved') is True
                and comparison.get('current_image_metadata_preserved') is True
                and (comparison.get('current_image_preservation') or {}).get('pass') is True
                and len(raw_headers) == len(shadow_headers) == 3
                and all(all(key not in raw and key in shadow and float(shadow[key]) == 0
                            for key in missing)
                        and all(key in raw for key in ('CD1_1', 'CD2_2'))
                        and {key: value for key, value in shadow.items() if key not in missing} == raw
                        for raw, shadow in zip(raw_headers, shadow_headers)))
    if approval['check'] == 'xtrans-uninitialized-homo-fringe':
        fringe = evidence.get('differences_by_border_distance') or {}
        different = evidence.get('different_pixels')
        return (evidence.get('metadata_differences') == {}
                and isinstance(different, int) and different > 0
                and len(fringe) > 0
                and all(int(k) in (8, 9, 10) for k in fringe)
                and sum(fringe.values()) == different)
    if approval['check'] != 'pnm-source':
        raise ValueError(f"unknown deviation check: {approval['check']}")
    source = evidence.get('candidate_source_check') or {}
    return (evidence.get('pixel_tolerance') == 0
            and evidence.get('metadata_differences') == {}
            and source.get('pass') is True
            and source.get('layout_match') is True
            and source.get('different_pixels') == 0
            and source.get('roworder') == 'TOP-DOWN')


def build(inventory, manifest, results, reference=None):
    approvals = manifest.get('approved_deviations', {})
    implemented = set(manifest['partly_implemented'])
    entries = list(inventory_rows(inventory, implemented))
    lookup = {row['id']: row for row in entries}
    if implemented - lookup.keys():
        raise ValueError(f"unknown implementation annotations: {sorted(implemented - lookup.keys())}")
    cases = []
    declared = set()
    for group, fixture, _, labels in stack.suites_for('all'):
        # Product-level comparisons (`cfa-*`, `save-*`, `seqcfa-*`) are added by
        # the harness per produced file, so every reported name is declared here.
        for name in list(labels) + sorted(set(results.get(group, {})) - set(labels)):
            declared.add((group, name))
            row = case_row(group, name, fixture)
            if evidence := results.get(group, {}).get(name):
                if type(evidence.get('pass')) is not bool:
                    raise ValueError(f"missing boolean comparison verdict for {row['id']}")
                row['status'] = 'passed' if evidence['pass'] else 'failed'
                row['evidence'] = evidence
                approval = approvals.get(row['id'])
                if accepted_deviation(approval, reference, evidence):
                    row['status'] = 'approved_deviation'
                    row['approval'] = approval
            for parent in row['links']:
                lookup[parent].setdefault('cases', []).append(row['id'])
            cases.append(row)
    unexpected = {(group, name) for group, rows in results.items() for name in rows} - declared
    if unexpected:
        raise ValueError(f'unknown comparison cases: {sorted(unexpected)}')
    unknown_approvals = approvals.keys() - {row['id'] for row in cases}
    if unknown_approvals:
        raise ValueError(f"unknown approved deviations: {sorted(unknown_approvals)}")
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
        rows = build(collect(args.upstream), json.loads(MANIFEST.read_text(encoding='utf-8')), results, reference)
    except (ValueError, TypeError, KeyError, OSError) as error:
        parser.error(str(error))
    counts = {}
    for kind in sorted({row['kind'] for row in rows}):
        counts[kind] = dict(sorted(Counter(row['status'] for row in rows if row['kind'] == kind).items()))
    gate = all(row['status'] in ('passed', 'approved_deviation') for row in rows)
    print(json.dumps({'revision': REVISION, 'reference': reference, 'summary': counts,
                      'release_gate': gate, 'items': rows}, ensure_ascii=True, indent=2))
    if args.require_all and not gate:
        return 2
    return int(any(row['status'] == 'failed' for row in rows))


if __name__ == '__main__':
    raise SystemExit(main())
