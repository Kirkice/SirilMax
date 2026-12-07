#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-3.0-or-later
"""Compare Siril FITS stacking and calibration outputs in isolated work directories."""

import argparse
import datetime
import hashlib
import json
import math
import os
import re
import struct
import subprocess
import tempfile
from pathlib import Path

import parity_fixtures as extra
from parity_inventory import REVISION

BASELINE = "0.99.11-5a770750"
BLOCK = 2880
METHODS = {
    "sum": "sum",
    "min": "min",
    "max": "max",
    "average": "mean 0 0 -nonorm",
    "median": "median -nonorm",
    "percentile": "mean p 0.2 0.1 -nonorm",
    "sigma": "mean s 3 2 -nonorm",
    "mad": "mean a 4 3 -nonorm",
    "median_sigma": "mean m 4 3 -nonorm",
    "winsorized": "mean w 4 3 -nonorm",
    "linear_fit": "mean l 5 5 -nonorm",
    "gesdt": "mean g 0.3 0.05 -nonorm",
    "normalized_add": "mean w 4 3 -norm=add",
    "normalized_mul": "median -norm=mul",
    "normalized_addscale": "mean w 4 3 -norm=addscale -weighted",
    "normalized_mulscale": "median -norm=mulscale",
    "filtered": "sum -filter-fwhm=75% -filter-round=0.75 -filter-included",
    "stretched": "median -nonorm -output_norm",
}
FORCED = {
    "sum16": "sum", "median16": "median -nonorm", "average16": "mean w 4 3 -nonorm",
    "stretched16": "median -nonorm -output_norm",
}


def methods(floating):
    return METHODS if floating else {**METHODS, **FORCED}


def write_fit(path, cards, pixels):
    header = "".join(f"{key:8}= {value:>20}".ljust(80) for key, value in cards)
    header = (header + "END".ljust(80)).encode("ascii")
    path.write_bytes(header + b" " * (-len(header) % BLOCK) + pixels + b"\0" * (-len(pixels) % BLOCK))


def fixture(path, floating, rgb=False, byte=False):
    width, height, count = 48, 32, 10
    seq = [f"S 'lights_' 1 {count} {count} 4 0 3", f"L {3 if rgb else 1}"]
    for i in range(1, count + 1):
        values = [1000 + (x * 53 + y * 83) % 2000 + ((x + y * i) % 31)
                  for y in range(height) for x in range(width)]
        values[0] = 0
        if i == 4:
            values[1::11] = [35000] * len(values[1::11])
        if i == 7:
            values[6::13] = [25] * len(values[6::13])
        bitpix = "8" if byte else "-32" if floating else "16"
        cards = [("SIMPLE", "T"), ("BITPIX", bitpix),
                 ("NAXIS", "3" if rgb else "2"), ("NAXIS1", str(width)), ("NAXIS2", str(height)),
                 ("OBJECT", "'Synthetic parity field'"), ("EXPTIME", "10"),
                 ("DATE-OBS", f"'2021-09-24T00:{i:02}:00.000'"), ("PROGRAM", "'Siril'")]
        if rgb:
            cards.insert(5, ("NAXIS3", "3"))
            values.extend((v + 290 if v else 0) for v in values[:width * height])
            values.extend((v + 830 if v else 0) for v in values[:width * height])
        if byte:
            pixels = bytes(round(v / 140) for v in values)
        elif floating:
            pixels = struct.pack(f">{len(values)}f", *(v / 65535 for v in values))
        else:
            cards.extend([("BSCALE", "1"), ("BZERO", "32768")])
            pixels = struct.pack(f">{len(values)}h", *(v - 32768 for v in values))
        write_fit(path / f"lights_{i:04}.fit", cards, pixels)
        seq.append(f"I {i} 1")
    if rgb:
        seq.extend(f"R1 {(i - 1) % 3 - 1 + 0.33} {(i - 1) % 4 - 2 + 0.77} {i} {i + 1} 0.9 0.8"
                   for i in range(1, count + 1))
    else:
        seq.extend(f"R0 0 0 {i} {i + 1} 0.9 0.8" for i in range(1, count + 1))
    (path / "lights_.seq").write_text("\n".join(seq) + "\n", encoding="utf-8")
    def commands(cases):
        return "".join(f"stack lights_ {cmd} -out={name}.fit\n" for name, cmd in cases.items())
    script = "requires 0.99.11\nset32bits\n" + commands(METHODS)
    if not floating:
        script += "set16bits\n" + commands(FORCED)
    (path / "stack.ssf").write_text(script, encoding="utf-8")
    return methods(floating)


CALIBRATION_PRODUCTS = [f"pp_lights_{i:04}" for i in range(1, 11)] + ["calibrated_stack"]
GEOMETRY_COMMANDS = {"mirrorx": "mirrorx", "mirrory": "mirrory", "rotatepi": "rotatePi", "crop": "crop 1 0 2 2"}
GEOMETRY_ERRORS = {
    "crop-outside": ("load source.fit\ncrop 2 1 2 3", "must be less than 3 and 3"),
    "crop-empty": ("load source.fit\ncrop 0 0 0 1", "width and height must be greater than 0"),
    "crop-no-selection": ("load source.fit\ncrop", "select a region or provide x, y, width, height"),
    "mirrorx-no-image": ("mirrorx", "cannot be applied on a sequence"),
}


def calibration_fixture(path, floating):
    fixture(path, floating)
    width, height = 48, 32
    for name, pixels in (
        ("bias", [100 + (x * 3 + y) % 23 for y in range(height) for x in range(width)]),
        ("flat", [21000 + (x * 211 + y * 307) % 6000 for y in range(height) for x in range(width)]),
    ):
        header = [("SIMPLE", "T"), ("BITPIX", "16"), ("NAXIS", "2"), ("NAXIS1", str(width)),
                  ("NAXIS2", str(height)), ("BSCALE", "1"), ("BZERO", "32768")]
        write_fit(path / f"{name}.fit", header, struct.pack(f">{len(pixels)}h", *(v - 32768 for v in pixels)))
    script = ("requires 0.99.11\nset32bits\npreprocess lights_ -bias=bias -flat=flat\n"
              "stack pp_lights_ mean w 4 3 -norm=addscale -out=calibrated_stack.fit\n")
    (path / "stack.ssf").write_text(script, encoding="utf-8")
    return CALIBRATION_PRODUCTS


def geometry_image(path, bitpix, rgb):
    cards = [("SIMPLE", "T"), ("BITPIX", str(bitpix)), ("NAXIS", "3" if rgb else "2"),
             ("NAXIS1", "3"), ("NAXIS2", "3")]
    if rgb:
        cards.append(("NAXIS3", "3"))
    cards.extend([("OBJECT", "'Asymmetric field'"), ("EXPTIME", "6"), ("PROGRAM", "'Siril'")])
    values = [87 + 3 * i for i in range(27 if rgb else 9)]
    if bitpix == 8:
        pixels = bytes(values)
    elif bitpix == 16:
        cards.extend([("BSCALE", "1"), ("BZERO", "32768")])
        pixels = struct.pack(f">{len(values)}h", *(v * 227 - 32768 for v in values))
    else:
        pixels = struct.pack(f">{len(values)}f", *(v / 256 for v in values))
    write_fit(path / "source.fit", cards, pixels)


def geometry_fixture(path, bitpix, rgb):
    geometry_image(path, bitpix, rgb)
    lines = ["requires 0.99.11", "set32bits"]
    for name, command in GEOMETRY_COMMANDS.items():
        lines.extend(["load source.fit", command, f"save {name}.fit"])
    (path / "stack.ssf").write_text("\n".join(lines) + "\n", encoding="utf-8")
    return GEOMETRY_COMMANDS


def error_fixture(path, name):
    geometry_image(path, 16, False)
    script, _ = GEOMETRY_ERRORS[name]
    (path / "stack.ssf").write_text(f"requires 0.99.11\n{script}\nsave unexpected.fit\n", encoding="utf-8")
    return [name]


REGISTRATION_METHODS = {
    "norot": "-norot", "shift": "-transf=shift", "affine": "-transf=affine", "homography": "",
}
SHIFT_TOLERANCE_PX = 0.025


def registration_fixture(path, method):
    # Pinned global.c rounds image memory to whole MiB and divides by it.
    # Use ordinary camera-sized data for the successful-workflow fixture.
    width, height = 1024, 640
    points = [(20, 18), (51, 23), (90, 28), (119, 20), (27, 49), (62, 51),
              (109, 55), (86, 78), (28, 89), (56, 104), (117, 97), (90, 110)]
    for frame in range(1, 4):
        pixels = [1500 + (x * 3 + y * 7) % 13 for y in range(height) for x in range(width)]
        if frame != 3:  # Insufficient stars: the frame must be excluded.
            for i, (cx, cy) in enumerate(points):
                cx, cy = cx * 7, cy * 5
                if frame == 2:
                    if method in ("norot", "shift"):
                        cx, cy = cx + 5.35, cy - 2.6
                    else:
                        z = 1 + 0.000018 * cx - 0.000012 * cy if method == "homography" else 1
                        cx, cy = (.999 * cx - .025 * cy + 5) / z, (.025 * cx + .999 * cy - 4) / z
                for y in range(int(cy) - 7, int(cy) + 8):
                    for x in range(int(cx) - 7, int(cx) + 8):
                        r2 = (x - cx) ** 2 + (y - cy) ** 2
                        pixels[y * width + x] += round((18000 - i * 580) * math.exp(-r2 / 8))
        cards = [("SIMPLE", "T"), ("BITPIX", "16"), ("NAXIS", "2"), ("NAXIS1", str(width)),
                 ("NAXIS2", str(height)), ("BSCALE", "1"), ("BZERO", "32768"),
                 ("OBJECT", "'Synthetic registration field'"), ("EXPTIME", "10")]
        write_fit(path / f"field_{frame:04}.fit", cards,
                  struct.pack(f">{len(pixels)}h", *(p - 32768 for p in pixels)))
    (path / "field_.seq").write_text("S 'field_' 1 3 3 4 0 3\nL 1\nI 1 1\nI 2 1\nI 3 1\n", encoding="utf-8")
    stack_input = "field_ sum -filter-included" if method == "norot" else "r_field_ sum"
    script = (f"requires 0.99.11\nset32bits\nregister field_ -minpairs=8 {REGISTRATION_METHODS[method]}\n"
              f"stack {stack_input} -out=integration.fit\n")
    (path / "stack.ssf").write_text(script, encoding="utf-8")


def registration_cases(method):
    descriptor = "field_.seq" if method == "norot" else "r_field_.seq"
    return [descriptor, "selection", "integration"] + ([] if method == "norot" else ["r_field_0001", "r_field_0002"])


def read_registration(path):
    frames, shifts = [], []
    reference = None
    for line in path.read_text(encoding="utf-8").splitlines():
        fields = line.split()
        if line[:2] == "S ":
            reference = int(fields[6])
        elif line.startswith("I "):
            frames.append([int(v) for v in fields[1:3]])
        elif line.startswith("R0 "):
            shifts.append([float(v) for v in fields[1:3]])
    if not frames or reference is None:
        raise ValueError(f"missing sequence records in {path.name}")
    return {"frames": frames, "reference_index": reference, "shifts": shifts}


def compare_registration(reference_path, candidate_path, name):
    if name == "selection":
        return {"pass": reference_path == candidate_path and len(reference_path) >= 2,
                "reference_frames": reference_path, "candidate_frames": candidate_path}
    ref, cand = read_registration(reference_path), read_registration(candidate_path)
    error = max((abs(a - b) for x, y in zip(ref["shifts"], cand["shifts"])
                 for a, b in zip(x, y)), default=0.0)
    return {"pass": ref["frames"] == cand["frames"] and ref["reference_index"] == cand["reference_index"]
                    and len(ref["shifts"]) == len(cand["shifts"]) and error <= SHIFT_TOLERANCE_PX,
            "reference": ref, "candidate": cand, "max_shift_error_px": error,
            "shift_tolerance_px": SHIFT_TOLERANCE_PX}


def suites_for(suite):
    if suite in ("stack", "all"):
        for floating, rgb, byte in ((False, False, True), (False, False, False), (True, False, False),
                                     (False, True, False), (True, True, False)):
            label = ("uint8" if byte else "float32" if floating else "uint16") + ("-rgb-shifted" if rgb else "")
            yield label, fixture, (floating, rgb, byte), methods(floating)
    if suite in ("calibration", "all"):
        for label, floating in (("calibration-uint16", False), ("calibration-float32", True)):
            yield label, calibration_fixture, (floating,), CALIBRATION_PRODUCTS
    if suite in ("dark", "all"):
        for variant in extra.DARK_FIXTURES:
            yield f"dark-{variant}", extra.dark_fixture, (variant, write_fit), ["pp_darklight_0001", "pp_darklight_0002"]
    if suite in ("geometry", "all"):
        for label, bitpix, rgb in (("uint8", 8, False), ("uint16-rgb", 16, True), ("float32", -32, False)):
            yield "geometry-" + label, geometry_fixture, (bitpix, rgb), GEOMETRY_COMMANDS
        for name in GEOMETRY_ERRORS:
            yield f"error-{name}", error_fixture, (name,), [name]
    if suite in ("registration", "all"):
        for method in REGISTRATION_METHODS:
            yield f"registration-{method}", registration_fixture, (method,), registration_cases(method)
    if suite in ("formats", "all"):
        for extension in extra.FORMATS:
            yield f"format-{extension}", extra.format_fixture, (extension,), ["imported"]
        for variant in extra.SER_FORMATS:
            yield f"format-ser-{variant}", extra.ser_fixture, (variant,), ["integration"]
        yield "format-convert-fits", extra.conversion_fixture, (write_fit,), [
            "process/bias_00007", "process/bias_00008", "converted_sum",
        ]
    if suite in ("shipped", "all"):
        for name, outputs in extra.SHIPPED.items():
            yield f"shipped-{name}", extra.shipped_fixture, (name,), outputs


def wsl_path(prefix, path):
    return subprocess.check_output(prefix + ["wslpath", "-a", str(path)],
                                   text=True, encoding="utf-8", timeout=15).strip()


def run(exe, directory, cases, reference=False, prefix=None, expected_error=None, keep_failure=False):
    where = wsl_path(prefix, directory) if prefix else str(directory)
    sep = "/" if prefix else os.sep
    args = [str(exe)] if not prefix else prefix + ["env", "LC_ALL=C.UTF-8", str(exe)]
    if reference:
        # An absent config triggers Siril's fallback to the user's settings.
        (directory / "reference.conf").write_text("// Use upstream defaults.\n", encoding="utf-8")
        args += ["-i", where + sep + "reference.conf"]
    args += ["-d", where, "-s", where + sep + "stack.ssf"]
    result = subprocess.run(args, cwd=directory, capture_output=True, text=True,
                            encoding="utf-8", errors="replace", timeout=180)
    if expected_error:
        return {"exit_code": result.returncode,
                "diagnostic": expected_error in result.stdout + result.stderr,
                "no_output": not (directory / "unexpected.fit").exists()}
    if keep_failure:
        return {"exit_code": result.returncode,
                "diagnostic": (result.stdout[-1800:] + result.stderr[-600:]) if result.returncode else None,
                # listdir sees WSL-created symlink directory entries without
                # dereferencing them on Windows. The FITS comparison verifies contents.
                "outputs": [name for name in cases if output_present(directory, name)]}
    if result.returncode:
        raise RuntimeError(f"{exe} did not produce all outputs for {directory.name} (exit {result.returncode}):\n"
                           + (result.stdout + result.stderr)[-4000:])


def output_present(directory, name):
    path = directory / (name + '.fit')
    return path.parent.is_dir() and path.name in os.listdir(path.parent)


def read_fit(path, data=None):
    if data is None:
        data = path.read_bytes()
    header = {}
    for offset in range(0, min(len(data), 256 * BLOCK), 80):
        card = data[offset:offset + 80].decode("ascii", errors="replace")
        key = card[:8].strip()
        if key == "END":
            start = (offset // BLOCK + 1) * BLOCK
            break
        if card[8:10] == "= ":
            header[key] = card[10:].split("/", 1)[0].strip().strip("'").strip()
    else:
        raise ValueError(f"{path.name}: missing END")
    if header.get("SIMPLE") != "T":
        raise ValueError(f"{path.name}: not a primary FITS image")
    shape = tuple(map(int, (header[f"NAXIS{i + 1}"] for i in range(int(header["NAXIS"])))))
    bitpix = int(header["BITPIX"])
    code = {8: "B", 16: "h", 32: "i", -32: "f", -64: "d"}[bitpix]
    scale, zero = (float(header.get(k, default).replace("D", "E"))
                   for k, default in [("BSCALE", "1"), ("BZERO", "0")])
    pixels = [v * scale + zero for v in struct.unpack_from(f">{math.prod(shape)}{code}", data, start)]
    return (shape, bitpix), header, pixels


def compare(reference, candidate):
    layout, hdr, a = reference
    other_layout, other_hdr, b = candidate
    keys = ("OBJECT", "EXPTIME", "DATE-OBS", "EXPSTART", "EXPEND")
    number = lambda value: float(value.replace("D", "E"))
    def equal_key(k):
        left, right = hdr.get(k), other_hdr.get(k)
        if left is not None and right is not None:
            if k in ("EXPTIME", "EXPSTART", "EXPEND"):
                tol = 1e-9 if k == "EXPTIME" else 1e-8  # Julian days; <1 ms
                return abs(number(left) - number(right)) <= tol
            if k == "DATE-OBS":
                try:
                    return datetime.datetime.fromisoformat(left) == datetime.datetime.fromisoformat(right)
                except ValueError:
                    pass
        return left == right
    metadata = {k: [hdr.get(k), other_hdr.get(k)] for k in keys if not equal_key(k)}
    if layout != other_layout:
        return {"pass": False, "reference_layout": layout, "candidate_layout": other_layout}
    tol = 0 if layout[1] > 0 else 1e-7
    errors = [abs(x - y) if math.isfinite(x) and math.isfinite(y)
              else 0 if x == y or (math.isnan(x) and math.isnan(y)) else math.inf for x, y in zip(a, b)]
    failed = sum(delta > tol for delta in errors)
    maximum = max(errors, default=0)
    return {"pass": not failed and not metadata, "different_pixels": failed,
            "max_abs_error": maximum if math.isfinite(maximum) else None,
            "pixel_tolerance": tol, "metadata_differences": metadata}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--candidate", required=True, type=Path)
    parser.add_argument("--suite", choices=("stack", "calibration", "dark", "geometry", "registration", "formats", "shipped", "all"), default="stack")
    parser.add_argument("--upstream", type=Path, help="pinned Git checkout for unmodified shipped scripts")
    mode = parser.add_mutually_exclusive_group(required=True)
    mode.add_argument("--reference", type=Path, help=f"upstream siril-cli reporting {BASELINE}")
    mode.add_argument("--candidate-only", action="store_true", help="smoke test only; reports no parity pass")
    mode.add_argument("--reference-wsl", nargs=2, metavar=("DISTRO", "EXE"),
                      help="Linux test oracle in a named WSL distribution")
    args = parser.parse_args()
    candidate = args.candidate.resolve(strict=True)
    if args.suite == "shipped" and not args.upstream:
        parser.error("--suite shipped requires --upstream")
    if args.upstream and subprocess.check_output(['git', 'rev-parse', 'HEAD'], cwd=args.upstream,
                                                text=True).strip() != REVISION:
        parser.error(f"--upstream must be at {REVISION}")
    reference = args.reference.resolve(strict=True) if args.reference else None
    prefix = None
    if args.reference_wsl:
        distro, reference = args.reference_wsl
        prefix = ["wsl.exe", "-d", distro, "--exec"]
    provenance = None
    if reference:
        version = subprocess.check_output((prefix or []) + [str(reference), "--version"], text=True,
                                          encoding="utf-8", errors="replace", timeout=20)
        if not re.search(r"\bsiril 0\.99\.11-5a770750[0-9a-f]*\s*$", version, re.M | re.I):
            parser.error(f"expected siril {BASELINE}, got {version.strip()!r}")
        if prefix:
            digest = subprocess.check_output(prefix + ["sha256sum", reference],
                                             text=True, timeout=20).split()[0]
        else:
            digest = hashlib.sha256(reference.read_bytes()).hexdigest()
        provenance = {"reported_version": version.strip(), "sha256": digest,
                      "execution": "wsl" if prefix else "native"}
    report = {"reference": provenance, "mode": "comparison" if reference else "candidate smoke",
              "candidate_sha256": hashlib.sha256(candidate.read_bytes()).hexdigest(),
              "harness_sha256": hashlib.sha256(Path(__file__).read_bytes()).hexdigest(),
              "fixture_sha256": hashlib.sha256(Path(extra.__file__).read_bytes()).hexdigest(), "cases": {}}
    with tempfile.TemporaryDirectory(prefix="siril-parity-") as tmp:
        for label, generate, fixture_args, cases in suites_for(args.suite):
            if generate is extra.shipped_fixture:
                if not args.upstream:
                    continue
                fixture_args = (*fixture_args, args.upstream, write_fit)
            group = report["cases"][label] = {}
            new = Path(tmp) / (label + "-candidate")
            new.mkdir()
            error = GEOMETRY_ERRORS[fixture_args[0]][1] if generate is error_fixture else None
            keep_failure = label.startswith(("format-", "shipped-"))
            try:
                generate(new, *fixture_args)
                candidate_run = run(candidate, new, cases, expected_error=error, keep_failure=keep_failure)
                if reference:
                    old = Path(tmp) / (label + "-reference")
                    old.mkdir()
                    generate(old, *fixture_args)
                    reference_run = run(reference, old, cases, reference=True, prefix=prefix, expected_error=error,
                                        keep_failure=keep_failure)
                    if keep_failure and (candidate_run['exit_code'] or reference_run['exit_code'] or
                                         candidate_run['outputs'] != list(cases) or reference_run['outputs'] != list(cases)):
                        for name in cases:
                            group[name] = {"pass": False, "reference": reference_run, "candidate": candidate_run}
                        continue
                    if error:
                        group[cases[0]] = {"pass": reference_run == candidate_run and reference_run == {
                            "exit_code": 1, "diagnostic": True, "no_output": True},
                            "reference": reference_run, "candidate": candidate_run}
                    else:
                        for name in cases:
                            try:
                                if name.endswith(".seq"):
                                    group[name] = compare_registration(old / name, new / name, name)
                                elif name == "selection" and generate is registration_fixture:
                                    descriptor = cases[0]
                                    group[name] = compare_registration(*(
                                        [f[0] for f in read_registration(folder / descriptor)["frames"] if f[1]]
                                        for folder in (old, new)), name)
                                else:
                                    ref_file = old / (name + ".fit")
                                    # The Linux convert command uses FITS symlinks. Windows
                                    # cannot follow WSL-created symlinks on the mounted drive.
                                    data = None
                                    if prefix and generate is extra.conversion_fixture and name.startswith("process/"):
                                        data = subprocess.check_output(prefix + ["python3", "-c",
                                            "import pathlib,sys;sys.stdout.buffer.write(pathlib.Path(sys.argv[1]).read_bytes())",
                                            wsl_path(prefix, old) + "/" + name + ".fit"], timeout=20)
                                    group[name] = compare(read_fit(ref_file, data), read_fit(new / (name + ".fit")))
                            except (OSError, ValueError, struct.error) as fault:
                                group[name] = {"pass": False, "error": str(fault)}
                elif error:
                    group[cases[0]] = candidate_run
                elif keep_failure and (candidate_run['exit_code'] or candidate_run['outputs'] != list(cases)):
                    group.update({name: {"pass": False, "candidate": candidate_run} for name in cases})
                else:
                    for name in cases:
                        if name.endswith(".seq"):
                            group[name] = {"opened": True, **read_registration(new / name)}
                        elif name == "selection" and generate is registration_fixture:
                            group[name] = {"frames": [f[0] for f in read_registration(new / cases[0])["frames"] if f[1]]}
                        else:
                            group[name] = {"opened": True, "layout": read_fit(new / (name + ".fit"))[0]}
            except (OSError, ValueError, RuntimeError, subprocess.SubprocessError, struct.error) as error:
                for name in cases:
                    group.setdefault(name, {"pass": False, "error": str(error)})
    print(json.dumps(report, indent=2, allow_nan=False))
    return int(any(c.get("pass") is False for group in report["cases"].values() for c in group.values()))


if __name__ == "__main__":
    raise SystemExit(main())
