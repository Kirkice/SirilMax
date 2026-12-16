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
import time
from concurrent.futures import ThreadPoolExecutor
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


DENOISE_ERRORS = {
    "median-size": ("load source.fit\nfmedian 4 1", "kernel MUST be odd"),
    "median-modulation": ("load source.fit\nfmedian 3 1.1", "Modulation value MUST be between"),
    "green-no-image": ("rmgreen 0", "cannot be applied on a sequence"),
}

ADVANCED_ERRORS = {
    "clahe-clip": ("load source.fit\nclahe 0 8", "Clip limit must be > 0."),
    "clahe-tile": ("load source.fit\nclahe 2 0", "Tile size must be > 0."),
    "clahe-no-image": ("clahe 2 8", "cannot be applied on a sequence"),
    "rl-sigma-low": ("load source.fit\nrl 0.3 0 1", "Sigma must be between [0.4, 2.0]"),
    "rl-sigma-high": ("load source.fit\nrl 2.1 0 1", "Sigma must be between [0.4, 2.0]"),
    "rl-corner-low": ("load source.fit\nrl 1 -0.6 1", "Corner radius boost must be between [0.5, 0.5]"),
    "rl-corner-high": ("load source.fit\nrl 1 0.6 1", "Corner radius boost must be between [0.5, 0.5]"),
    "rl-iterations": ("load source.fit\nrl 1 0 0", "Number of iterations must be > 0."),
    "rl-no-image": ("rl 1 0 1", "cannot be applied on a sequence"),
    "fft-no-image": ("fftd m p", "cannot be applied on a sequence"),
    "fft-no-image-inverse": ("ffti m p", "cannot be applied on a sequence"),
    "fft-invalid-pair": ("load source.fit\nffti source.fit source.fit", "There is something wrong in your files"),
    "rgradient-no-image": ("rgradient 1 1 0 0", "cannot be applied on a sequence"),
}
TONE_ERRORS = {
    "ddp-script-mode": ("load source.fit\nddp 1000 1 1", "This command cannot be used in a script: ddp"),
    "linear-match-no-image": ("linear_match source.fit 0 1", "cannot be applied on a sequence"),
    "seqmtf-prefix-empty": ("seqmtf light_ 0 0.25 1 -prefix=", "Missing argument to -prefix="),
    "seqmtf-no-selection": ("seqmtf light_ 0 0.25 1", "No image selected for processing"),
}
COMMAND_ERRORS = GEOMETRY_ERRORS | DENOISE_ERRORS | ADVANCED_ERRORS | TONE_ERRORS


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


PIXEL_COMMANDS = {
    "offset": "offset -12001.9", "clip": "offset 65535",
    "nozero": "nozero 53", "fill": "fill 216",
    "region": "fill 147 1 0 2 2",
    "fill2": "fill2 120 0 0 1 2",
    "neg": "neg",
    "log": "log",
    "asinh": "asinh 10.5",
    "mtf": "mtf 0.1 0.25 0.9",
    "threshlo": "threshlo 95",
    "threshhi": "threshhi 150",
    "thresh": "thresh 95 150",
    "fmul": "fmul 1.25",
    "iadd": "iadd other.fit",
    "isub": "isub other.fit",
    "imul": "imul other.fit",
    "idiv": "idiv other.fit",
    "fdiv": "fdiv other.fit 0.5",
}

PIXEL_SPLIT_COMMANDS = ("split_r", "split_g", "split_b")


DENOISE_COMMANDS = {
    **{f"median{k}": f"fmedian {k} 0.65" for k in range(3, 16, 2)},
    "median_only": "fmedian 3 1", "median_zero": "fmedian 5 0",
    "bands": "fixbanding 0.65 1.5", "bands_full": "fixbanding 1 3",
    **{f"green{i}": f"rmgreen {i}" for i in range(4)},
}


def denoise_fixture(path, bitpix, rgb):
    w, h = 26, 19
    cards = [("SIMPLE", "T"), ("BITPIX", str(bitpix)), ("NAXIS", "3" if rgb else "2"),
             ("NAXIS1", str(w)), ("NAXIS2", str(h))]
    if rgb:
        cards.append(("NAXIS3", "3"))
    cards.extend([("OBJECT", "'Striped field'"), ("EXPTIME", "6"), ("PROGRAM", "'Siril'")])
    v = [(31*x + 13*y + 23*x*y + 93*c + (87 if y % 4 == 0 else 0)) % 251
         for c in range(3 if rgb else 1) for y in range(h) for x in range(w)]
    if bitpix == 8:
        data = bytes(v)
    elif bitpix == 16:
        cards.extend([("BSCALE", "1"), ("BZERO", "32768")])
        data = struct.pack(f">{len(v)}h", *(p * 251 - 32768 for p in v))
    else:
        data = struct.pack(f">{len(v)}f", *(p / 255 for p in v))
    write_fit(path / "source.fit", cards, data)
    lines = ["requires 0.99.11"]
    for name, cmd in DENOISE_COMMANDS.items():
        if rgb or not cmd.startswith("rmgreen"):
            lines.extend(["load source.fit", cmd, f"save {name}.fit"])
    (path / "stack.ssf").write_text("\n".join(lines) + "\n", encoding="utf-8")


def pixel_fixture(path, bitpix, rgb):
    geometry_image(path, bitpix, rgb)
    source = path / "source.fit"
    raw = bytearray(source.read_bytes())
    zero = {8: b"\x00", 16: struct.pack(">h", -32768), -32: struct.pack(">f", 0.)}[bitpix]
    raw[BLOCK:BLOCK + len(zero)] = zero
    if bitpix == -32:
        raw[BLOCK + 4:BLOCK + 8] = struct.pack(">f", -0.25)
    source.write_bytes(raw)
    # Build a second same-shape operand image with varied non-zero and zero pixels.
    cards = [("SIMPLE", "T"), ("BITPIX", str(bitpix)), ("NAXIS", "3" if rgb else "2"),
             ("NAXIS1", "3"), ("NAXIS2", "3")]
    if rgb:
        cards.append(("NAXIS3", "3"))
    cards.extend([("OBJECT", "'Operand field'"), ("EXPTIME", "6"), ("PROGRAM", "'Siril'")])
    values = [0 if i == 4 else (40 + (i * 19) % 180) for i in range(27 if rgb else 9)]
    if bitpix == 8:
        pixels = bytes(values)
    elif bitpix == 16:
        cards.extend([("BSCALE", "1"), ("BZERO", "32768")])
        pixels = struct.pack(f">{len(values)}h", *(v * 211 - 32768 for v in values))
    else:
        pixels = struct.pack(f">{len(values)}f", *(v / 256 for v in values))
    write_fit(path / "other.fit", cards, pixels)
    lines = ["requires 0.99.11", "set32bits"]
    for name, command in PIXEL_COMMANDS.items():
        lines.extend(["load source.fit", command, f"save {name}.fit"])
    if bitpix == 16 and rgb:
        lines.extend(["set16bits", "load source.fit", "iadd other.fit", "save iadd16.fit",
                      "load source.fit", "isub other.fit", "save isub16.fit",
                      "load source.fit", "imul other.fit", "save imul16.fit",
                      "load source.fit", "idiv other.fit", "save idiv16.fit",
                      "load source.fit", "fdiv other.fit 0.5", "save fdiv16.fit",
                      "set32bits"])
    if rgb:
        lines.extend(["load source.fit", "split split_r split_g split_b"])
    (path / "stack.ssf").write_text("\n".join(lines) + "\n", encoding="utf-8")


def error_fixture(path, name):
    geometry_image(path, 16, False)
    script, _ = COMMAND_ERRORS[name]
    (path / "stack.ssf").write_text(f"requires 0.99.11\n{script}\nsave unexpected.fit\n", encoding="utf-8")
    return [name]


REGISTRATION_METHODS = {
    "norot": "-norot",
    "norot-drizzle": "-norot -drizzle",
    "shift": "-transf=shift",
    "affine": "-transf=affine",
    "homography": "",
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
                    if method in ("norot", "norot-drizzle", "shift"):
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
    is_norot = method in ("norot", "norot-drizzle")
    stack_input = "field_ sum -filter-included" if is_norot else "r_field_ sum"
    script = (f"requires 0.99.11\nset32bits\nregister field_ -minpairs=8 {REGISTRATION_METHODS[method]}\n"
              f"stack {stack_input} -out=integration.fit\n")
    (path / "stack.ssf").write_text(script, encoding="utf-8")


def registration_cases(method):
    is_norot = method in ("norot", "norot-drizzle")
    descriptor = "field_.seq" if is_norot else "r_field_.seq"
    return [descriptor, "selection", "integration"] + ([] if is_norot else ["r_field_0001", "r_field_0002"])


def pipeline_container_fixture(path, kind):
    # Reuse the camera-sized star field so global registration runs on FITSEQ and SER containers.
    registration_fixture(path, "norot")
    if kind == "fitseq":
        script = (
            "requires 0.99.11\nset32bits\n"
            "convert seq -fitseq -out=work\n"
            "cd work\n"
            "preprocess seq -bias==100 -prefix=pp_\n"
            "register pp_seq -minpairs=8 -norot -drizzle\n"
            "stack pp_seq rej 3 3 -norm=addscale -out=../integration.fit\n"
        )
    elif kind == "ser":
        script = (
            "requires 0.99.11\nset32bits\n"
            "convert seq -ser -out=work\n"
            "cd work\n"
            "preprocess seq -bias==100 -prefix=pp_\n"
            "register pp_seq -minpairs=8 -norot\n"
            "stack pp_seq rej 3 3 -norm=addscale -out=../integration.fit\n"
        )
    elif kind == "pp-fitseq":
        script = (
            "requires 0.99.11\nset32bits\n"
            "preprocess field_ -bias==100 -prefix=pp_ -fitseq\n"
            "register pp_field -minpairs=8 -norot\n"
            "stack pp_field rej 3 3 -norm=addscale -out=integration.fit\n"
        )
    else:
        raise ValueError(f"unknown pipeline container kind: {kind}")
    (path / "stack.ssf").write_text(script, encoding="utf-8")


def dark_opt_fixture(path):
    width, height = 520, 520
    npix = width * height
    cards = [("SIMPLE", "T"), ("BITPIX", "16"), ("NAXIS", "2"), ("NAXIS1", str(width)),
             ("NAXIS2", str(height)), ("BSCALE", "1"), ("BZERO", "32768"), ("OFFSET", "100")]
    dark = [100 + ((x * 19 + y * 31) % 73) + (800 if (x % 37 == 5 and y % 41 == 7) else 0)
            for y in range(height) for x in range(width)]
    write_fit(path / "master_dark.fit", cards, struct.pack(f">{npix}h", *(p - 32768 for p in dark)))
    for i in range(1, 3):
        light = [1000 + int(1.35 * (d - 100)) + ((x * 5 + y * 11 + i * 17) % 29)
                 for idx, d in enumerate(dark) for x, y in [(idx % width, idx // width)]]
        write_fit(path / f"l_{i:04}.fit", cards, struct.pack(f">{npix}h", *(p - 32768 for p in light)))
    (path / "l_.seq").write_text("S 'l_' 1 2 2 4 0 3\nL 1\nI 1 1\nI 2 1\n", encoding="utf-8")
    (path / "stack.ssf").write_text(
        "requires 0.99.11\nset32bits\n"
        "preprocess l_ -dark=master_dark -opt -prefix=opt_\n"
        "load l_0001.fit\n"
        'preprocess l_ "-bias==2*$OFFSET" -prefix=sb_\n',
        encoding="utf-8",
    )


def nonnorm_float_stack_fixture(path):
    width, height = 24, 20
    cards = [("SIMPLE", "T"), ("BITPIX", "-32"), ("NAXIS", "2"), ("NAXIS1", str(width)), ("NAXIS2", str(height))]
    for i in range(1, 4):
        vals = [100.0 + i * 25.0 + (x * 3 + y * 5) for y in range(height) for x in range(width)]
        write_fit(path / f"nf_{i:04}.fit", cards, struct.pack(f">{len(vals)}f", *vals))
    (path / "nf_.seq").write_text("S 'nf_' 1 3 3 4 0 3\nL 1\nI 1 1\nI 2 1\nI 3 1\n", encoding="utf-8")
    (path / "stack.ssf").write_text(
        "requires 0.99.11\nset32bits\n"
        "stack nf_ rej 3 3 -nonorm -out=integration.fit\n",
        encoding="utf-8",
    )


DEMOSAIC_ALGOS = {"bilinear": 0, "vng": 1, "ahd": 2, "dcb": 4, "hphd": 5, "igv": 6, "lmmse": 7, "rcd": 8}


def demosaic_fixture(path, algo, floating, layout="rggb"):
    width, height = (208, 204) if layout == "tiles" else (48, 48)
    bits = "-32" if floating else "16"
    cards = [("SIMPLE", "T"), ("BITPIX", bits), ("NAXIS", "2"),
             ("NAXIS1", str(width)), ("NAXIS2", str(height)),
             ("BAYERPAT", "'RGGB'"), ("ROWORDER", "'TOP-DOWN'"), ("PROGRAM", "'Siril'"),
             ("OBJECT", "'Synthetic Bayer field'"), ("EXPTIME", "60")]
    values = [2500 + 145 * x + 98 * y + 850 * (x >= 23) + (x * 79 + y * 133 + x * y * 13) % 2000
              + 500 * (x % 2) + 250 * (y % 2) for y in range(height) for x in range(width)]
    if floating:
        pixels = struct.pack(f">{len(values)}f", *(v / 65535 for v in values))
    else:
        cards += [("BZERO", "32768"), ("BSCALE", "1")]
        pixels = struct.pack(f">{len(values)}h", *(v - 32768 for v in values))
    # BGGR + X offset yields GBRG, and bottom-up on an even-height image
    # swaps the rows again. The result (RGGB) must override the FITS pattern.
    settings = "use_bayer_header = true; roworder_top_down = true;"
    if layout == "manual":
        cards[cards.index(("BAYERPAT", "'RGGB'"))] = ("BAYERPAT", "'BGGR'")
        settings = ("use_bayer_header = false; roworder_top_down = false; "
                    "bayer_pattern = 1; x_bayer_offset = 1; y_bayer_offset = 0;")
    write_fit(path / "light_0001.fit", cards, pixels)
    (path / "light_.seq").write_text("S 'light_' 1 1 1 4 0 3\nL 1\nI 1 1\n", encoding="utf-8")
    (path / "fixture.conf").write_text(
        'misc-settings: { extension = ".fit"; };\n'
        f'debayer-settings: {{ {settings} debayer_algo = {DEMOSAIC_ALGOS[algo]}; }};\n',
        encoding="utf-8")
    depth = "set32bits" if floating else "set16bits"
    (path / "stack.ssf").write_text(
        f"requires 0.99.11\nsetcpu 1\n{depth}\nconvert rgb -debayer\n"
        "preprocess light_ -debayer\n", encoding="utf-8")


def xtrans_demosaic_fixture(path, variant):
    width, height, floating, pattern, bottom_up = {
        "top-uint16": (48, 48, False, "GGRGGBGGBGGRBRGRBGGGBGGRGGRGGBRBGBRG", False),
        "bottom-float32": (80, 81, True, "RBGBRGGGRGGBGGBGGRBRGRBGGGBGGRGGRGGB", True),
        "tiles-uint16": (219, 214, False, "GBGGRGRGRBGBGBGGRGGRGGBGBGBRGRGRGGBG", False),
    }[variant]
    depth = "set32bits" if floating else "set16bits"
    bits = "-32" if floating else "16"
    order = "BOTTOM-UP" if bottom_up else "TOP-DOWN"
    cards = [("SIMPLE", "T"), ("BITPIX", bits), ("NAXIS", "2"),
             ("NAXIS1", str(width)), ("NAXIS2", str(height)),
             ("BAYERPAT", f"'{pattern}'"), ("ROWORDER", f"'{order}'"), ("PROGRAM", "'Siril'")]
    signal = {"R": 8000, "G": 6000, "B": 4000}
    rows = range(height - 1, -1, -1) if bottom_up else range(height)
    values = [signal[pattern[y % 6 * 6 + x % 6]] + (x * 123 + y * 217 + x * y * 13) % 2000
              + 100 * (x % 31 > 15) for y in rows for x in range(width)]
    if floating:
        pixels = struct.pack(f">{len(values)}f", *(v / 65535 for v in values))
    else:
        cards += [("BZERO", "32768"), ("BSCALE", "1")]
        pixels = struct.pack(f">{len(values)}h", *(v - 32768 for v in values))
    write_fit(path / "light_0001.fit", cards, pixels)
    (path / "light_.seq").write_text("S 'light_' 1 1 1 4 0 3\nL 1\nI 1 1\n", encoding="utf-8")
    (path / "fixture.conf").write_text(
        'misc-settings: { extension = ".fit"; };\n'
        'debayer-settings: { use_bayer_header = true; roworder_top_down = true; debayer_algo = 8; };\n',
        encoding="utf-8")
    (path / "stack.ssf").write_text(
        f"requires 0.99.11\nsetcpu 1\n{depth}\nconvert rgb -debayer\n"
        "preprocess light_ -debayer\n", encoding="utf-8")


def fix_xtrans_fixture(path):
    width, height = 48, 48
    pattern = "GGRGGBGGBGGRBRGRBGGGBGGRGGRGGBRBGBRG"
    cards = [("SIMPLE", "T"), ("BITPIX", "-32"), ("NAXIS", "2"),
             ("NAXIS1", str(width)), ("NAXIS2", str(height)),
             ("BAYERPAT", f"'{pattern}'"), ("ROWORDER", "'TOP-DOWN'"), ("PROGRAM", "'Siril'")]
    af_pattern = "G0-G0-G3-G3---G--GG1-G1-G0-G0---G--GG2-G2-G1-G1---G--GG3-G3-G2-G2---G--G"
    field = [0.035 + (x * 79 + y * 133) % 101 / 65535
             + 0.017 * (6 <= x <= 41 and 6 <= y <= 41 and af_pattern[y % 12 * 6 + x % 6] == '0')
             for y in range(height) for x in range(width)]
    write_fit(path / "dark.fit", cards, struct.pack(f">{len(field)}f", *field))
    write_fit(path / "light_0001.fit", cards, struct.pack(f">{len(field)}f", *(v + 0.25 for v in field)))
    (path / "light_.seq").write_text("S 'light_' 1 1 1 4 0 3\nL 1\nI 1 1\n", encoding="utf-8")
    (path / "fixture.conf").write_text(
        'misc-settings: { extension = ".fit"; };\n'
        'prepro-settings: { xtrans_af = [6, 6, 35, 35]; xtrans_sample = [6, 6, 35, 35]; };\n',
        encoding="utf-8")
    (path / "stack.ssf").write_text(
        "requires 0.99.11\nsetcpu 1\nset32bits\nload dark.fit\nfix_xtrans\nsave corrected.fit\n"
        "preprocess light_ -dark=dark -fix_xtrans\n", encoding="utf-8")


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


CLI_CASES = {
    "version": (["--version"], None),
    "version-short": (["-v"], None),
    "format": (["--format"], None),
    "format-short": (["-f"], None),
    "relative-script": (["-d", "data", "-s", "task.ssf"], None),
    "relative-script-no-fallback": (["-i", "default.cfg", "--directory=data", "--script=root-only.ssf"], None),
    "stdin": (["-d", "data", "-s", "-"], "requires 0.99.11\nclose\n"),
    "initfile-output-bit-depth": (["-i", "precision.cfg", "-d", "data", "-s", "average.ssf"], None),
    "initfile-default-bit-depth": (["-i", "default.cfg", "-d", "data", "-s", "average.ssf"], None),
    "initfile-requires-override": (["--initfile=relaxed.cfg", "-d", "data", "-s", "relaxed.ssf"], None),
    "initfile-default-requires": (["-i", "default.cfg", "-d", "data", "-s", "relaxed.ssf"], None),
    "initfile-missing-fallback": (["-i", "absent.cfg", "-d", "data", "-s", "relaxed.ssf"], None),
    "initfile-invalid-fallback": (["-i", "malformed.cfg", "-d", "data", "-s", "relaxed.ssf"], None),
}


MISSING_SCRIPT_CASE = "relative-script-no-fallback"
MISSING_SCRIPT_DIAGNOSTIC = "File [root-only.ssf] does not exist (from CWD, use absolute path?)"


def cli_fixture(path, name):
    data = path / "data"
    data.mkdir()
    for relative, text in {
        "task.ssf": "requires 0.99.11\nroot_command_must_not_run\n",
        "root-only.ssf": "requires 0.99.11\nload frame_00001.fit\nsave fallback-must-not-run.fit\n",
        "data/task.ssf": "requires 0.99.11\nload frame_00001.fit\nsave picked.fit\n",
        "data/average.ssf": "requires 0.99.11\nstack frame_ mean w 0 0 -nonorm -out=average.fit\n",
        "data/relaxed.ssf": "close\n",
        "precision.cfg": 'misc-settings: { FITS_type = 0; check_requires = true; extension = ".fit"; };\n',
        "relaxed.cfg": "misc-settings: { FITS_type = 1; check_requires = false; };\n",
        "default.cfg": "// Use default preferences\n",
        "malformed.cfg": "misc-settings: { FITS_type = 0;\n",
        "data/frame_.seq": "S 'frame_' 1 2 2 5 0 3\nL 1\nI 1 1\nI 2 1\n",
    }.items():
        (path / relative).write_text(text, encoding="utf-8")
    for i in range(1, 3):
        write_fit(data / f"frame_{i:05}.fit", [
            ("SIMPLE", "T"), ("BITPIX", "16"), ("NAXIS", "2"), ("NAXIS1", "17"), ("NAXIS2", "13"),
            ("BZERO", "32768"), ("BSCALE", "1"),
        ], struct.pack(">221h", *(i * 103 + p * 3 for p in range(221))))
    if name == MISSING_SCRIPT_CASE:
        # The trap can save a product if executed from either directory.
        (path / "frame_00001.fit").write_bytes((data / "frame_00001.fit").read_bytes())
    if name.startswith("initfile-") and name.endswith("-fallback"):
        config = path / "config" / "siril"
        config.mkdir(parents=True)
        (config / "siril.config").write_bytes((path / "relaxed.cfg").read_bytes())


def isolated_invocation(exe, directory, prefix):
    env = os.environ.copy()
    config = directory / "config"
    if prefix:
        return prefix + ["env", "LC_ALL=C.UTF-8", f"XDG_CONFIG_HOME={wsl_path(prefix, config)}", str(exe)], env
    env.update({"XDG_CONFIG_HOME": str(config), "APPDATA": str(config), "LOCALAPPDATA": str(config)})
    return [str(exe)], env


def cli_run(exe, directory, name, prefix=None):
    args, stdin = CLI_CASES[name]
    command, env = isolated_invocation(exe, directory, prefix)
    if prefix:
        # Ensure a relative script and configuration are resolved from this
        # directory even when the WSL launcher does not translate its CWD.
        cwd = wsl_path(prefix, directory)
        command = prefix[:3] + ["--cd", cwd, "--exec"] + command[len(prefix):]
    before = {p for p in directory.rglob("*") if p.is_file()} if name == MISSING_SCRIPT_CASE else None
    result = subprocess.run(command + args, cwd=directory, env=env, capture_output=True,
                            input=stdin, text=True, encoding="utf-8", errors="replace", timeout=30)
    observation = {"exit_code": result.returncode, "stdout": result.stdout, "stderr": result.stderr}
    if before is not None:
        observation["new_files"] = sorted(p.relative_to(directory).as_posix()
                                          for p in directory.rglob("*") if p.is_file() and p not in before)
    return observation


def cli_compare(name, old, new, reference_run, candidate_run):
    failure = {
        MISSING_SCRIPT_CASE: MISSING_SCRIPT_DIAGNOSTIC,
        "initfile-default-requires": 'The "requires" command is missing at the top of the script file.',
    }.get(name)
    expected_code = 1 if failure else 0
    result = {"pass": False, "expected_exit_code": expected_code,
              "reference_exit_code": reference_run["exit_code"], "candidate_exit_code": candidate_run["exit_code"]}
    exit_ok = all(run["exit_code"] == expected_code for run in (reference_run, candidate_run))
    if name.startswith(("version", "format")):
        result.update(reference_stdout=reference_run["stdout"], candidate_stdout=candidate_run["stdout"])
        if name.startswith("format"):
            def formats(stdout):
                return [line for line in stdout.splitlines() if "\t(" in line]
            source, candidate = (formats(run["stdout"]) for run in (reference_run, candidate_run))
            result["missing_formats"] = [line.split("\t")[0] for line in source if line not in candidate]
            result["extra_formats"] = [line.split("\t")[0] for line in candidate if line not in source]
            result["common_rows_match"] = candidate == [line for line in source if line in candidate]
        result["pass"] = exit_ok and reference_run["stdout"] == candidate_run["stdout"] and not any(
            run["stderr"] for run in (reference_run, candidate_run))
    elif failure:
        result["diagnostic_match"] = all(failure in run["stdout"] + run["stderr"]
                                         for run in (reference_run, candidate_run))
        result["pass"] = exit_ok and result["diagnostic_match"]
        if name == MISSING_SCRIPT_CASE:
            candidate_log = candidate_run["stdout"] + candidate_run["stderr"]
            reference_log = reference_run["stdout"] + reference_run["stderr"]
            result["missing_script_check"] = {
                "root_only_fixture": (new / "root-only.ssf").is_file()
                                     and not (new / "data/root-only.ssf").exists(),
                "diagnostic_exact": candidate_run["stderr"].strip() == failure or any(
                    line.strip() in (failure, "log: " + failure)
                    for line in candidate_log.splitlines()),
                "no_script_execution": ("Running command:" not in candidate_log
                                        and "Script execution finished" not in candidate_log),
                "new_files": candidate_run["new_files"],
                "pinned_reference_defect": (
                    "GError set over the top of a previous GError or uninitialized memory" in reference_log
                    and "/data/root-only.ssf" in reference_log.replace("\\", "/")
                ),
            }
            check = result["missing_script_check"]
            result["pass"] = (result["pass"] and check["root_only_fixture"] and check["diagnostic_exact"]
                              and check["no_script_execution"] and not check["new_files"])
    elif name in ("relative-script", "initfile-output-bit-depth", "initfile-default-bit-depth"):
        expected_bitpix = -32 if name == "initfile-default-bit-depth" else 16
        filename = "picked.fit" if name == "relative-script" else "average.fit"
        result["expected_bitpix"] = expected_bitpix
        a, b = (folder / "data" / filename for folder in (old, new))
        if not a.is_file() or not b.is_file():
            result["files_present"] = {"reference": a.is_file(), "candidate": b.is_file()}
        else:
            images = read_fit(a), read_fit(b)
            fits = compare(*images)
            result.update(fits=fits)
            result["pass"] = exit_ok and fits["pass"] and all(image[0][1] == expected_bitpix for image in images)
    else:
        result["script_finished"] = all("Script execution finished successfully." in run["stdout"]
                                        for run in (reference_run, candidate_run))
        result["pass"] = exit_ok and result["script_finished"]
    if not result["pass"]:
        result.update(reference_run=reference_run, candidate_run=candidate_run)
    return result


def toning_error_fixture(path, name):
    if name.startswith("seqmtf-"):
        extra.seqmtf_fixture(path, -32, False, "regular", write_fit)
        if name == "seqmtf-no-selection":
            (path / "light_.seq").write_text(
                "S 'light_' 1 3 0 5 -1 3\nL 1\nI 1 0\nI 2 0\nI 3 0\n", encoding="ascii")
    else:
        geometry_image(path, 16, False)
    script, _ = TONE_ERRORS[name]
    (path / "stack.ssf").write_text(
        f"requires 0.99.11\n{script}\nsave unexpected.fit\n", encoding="ascii")


def linear_products(rgb):
    names = [name for name, _ in extra.LINEAR_COMMANDS]
    return ([extra.shadow_name(name, channel) for name in names for channel in range(3)]
            if rgb else []) + names


def build_session_adapter(candidate):
    """Link a test consumer of the production library, not a new product CLI mode."""
    source = Path(__file__).with_name("parity_session.rs")
    libraries = list((candidate.parent / "deps").glob("libsiril_core-*.rlib"))
    if not libraries:
        raise ValueError("DDP core comparison requires cargo build -p siril-max --bin siril-max-cli")
    library = max(libraries, key=lambda path: path.stat().st_mtime_ns)
    digest = hashlib.sha256(source.read_bytes())
    with library.open("rb") as handle:
        for chunk in iter(lambda: handle.read(1024 * 1024), b""):
            digest.update(chunk)
    adapter = candidate.parent / ("parity-session-" + digest.hexdigest()[:16] + (".exe" if os.name == "nt" else ""))
    if not adapter.is_file():
        subprocess.run(["rustc", "--edition=2024", str(source),
                        "--extern", f"siril_core={library}", "-L", f"dependency={library.parent}",
                        "-o", str(adapter)], check=True, timeout=30)
    return adapter


def ddp_core_comparison(old, new, candidate, reference, prefix, adapter, cases):
    # The original CLI refuses ddp even in FIFO mode. Use the untouched GUI
    # entry and the Rust interactive Session API; never label these CLI tests.
    args, env = isolated_invocation(reference, old, prefix)
    gui = str(reference).removesuffix("-cli")
    args[-1] = gui
    where = wsl_path(prefix, old) if prefix else str(old)
    config = old / "reference.conf"
    config.write_text("// Use upstream defaults.\n", encoding="ascii")
    args += ["-d", where, "-i", where + "/reference.conf"]
    driver = Path(__file__).with_name("parity_console.py").resolve()
    native_driver = wsl_path(prefix, driver) if prefix else str(driver)
    invocation = (prefix or []) + ["python3", native_driver, "--gui", "--xvfb",
        "--arguments", json.dumps(args[len(prefix or []):]), "--commands-file", where + "/stack.ssf"]
    observed = subprocess.run(invocation, cwd=old, env=env, capture_output=True, text=True,
                              encoding="utf-8", errors="replace", timeout=180)
    if observed.returncode:
        raise RuntimeError("Native GUI oracle failed: " + observed.stdout + observed.stderr)
    native = json.loads(observed.stdout)
    if native.get("error") or native["exit_code"]:
        raise RuntimeError("Native GUI oracle failed: " + str(native))
    rejected = [command for command in native["commands"] if command["status"] != "success"]
    if rejected:
        raise RuntimeError("Native GUI rejected commands: " + str(rejected))
    candidate_run = subprocess.run([str(adapter), str(new), str(new / "stack.ssf")],
        cwd=new, capture_output=True, text=True, encoding="utf-8", errors="replace", timeout=30)
    if candidate_run.returncode:
        raise RuntimeError("Rust interactive Session failed: " + candidate_run.stdout + candidate_run.stderr)
    results = {name: compare(read_fit(old / (name + ".fit")), read_fit(new / (name + ".fit")))
               for name in cases}
    return results, native["reference"]


def linear_rgb_check(old, new, name):
    baselines = [read_fit(old / (extra.shadow_name(name, channel) + ".fit")) for channel in range(3)]
    shape, bitpix = baselines[0][0]
    expected = ((shape + (3,), bitpix), baselines[0][1],
                [value for baseline in baselines for value in baseline[2]])
    candidate_image = read_fit(new / (name + ".fit"))
    channelwise = compare(expected, candidate_image)
    native_image = read_fit(old / (name + ".fit"))
    size = math.prod(shape)
    first = compare(baselines[0], ((shape, native_image[0][1]), native_image[1], native_image[2][:size]))
    shadows = [compare(baseline, read_fit(new / (extra.shadow_name(name, channel) + ".fit")))
               for channel, baseline in enumerate(baselines)]
    return {"pass": channelwise["pass"] and first["pass"] and all(case["pass"] for case in shadows),
            "candidate_channelwise": channelwise, "reference_first_channel": first,
            "shadow_comparisons": shadows}


def project_seqstat(data, sidecar):
    """Compare safe sparse output to independent dense native rows, not native UB."""
    lines = data.decode('ascii').splitlines()
    if not sidecar:
        return ('\n'.join(lines[:1] + [line for line in lines[1:]
                         if int(line.split('\t', 1)[0]) in (1, 3)]) + '\n').encode('ascii')
    projected = []
    start = None
    for line in lines:
        if line.startswith("S "):
            parts = line.split()
            start = int(parts[2])
            parts[4] = '2'
            line = ' '.join(parts)
        elif line.startswith("I "):
            parts = line.split()
            if int(parts[1]) == start + 1:
                parts[2] = '0'
            line = ' '.join(parts)
        elif re.match(r'^M[0-2]-1 ', line):
            continue
        projected.append(line)
    return ('\n'.join(projected) + '\n').encode('ascii')


def seqstat_comparison(old, new, candidate, reference, prefix, selection, cases):
    actual_run = run(candidate, new, cases, shipped=True)
    if not reference:
        return {name: {'candidate_exit_code': actual_run['exit_code'],
                       'exists': (new / name).is_file()} for name in cases}
    native_run = run(reference, old, cases, reference=True, prefix=prefix, shipped=True)
    expected_exit = 1 if selection in ('none', 'null', 'output') else 0
    exits = native_run['exit_code'] == actual_run['exit_code'] == expected_exit
    results = {}
    products = extra.SEQSTAT_PRODUCTS if selection == 'sparse' else cases
    for name in products:
        result = {'pass': exits, 'reference_exit_code': native_run['exit_code'],
                  'candidate_exit_code': actual_run['exit_code']}
        if name != 'status':
            expected = (old / name).read_bytes()
            actual = (new / name).read_bytes()
            if selection == 'sparse':
                expected = project_seqstat(expected, name.endswith('.seq'))
            result['pass'] &= expected == actual
            result.update(reference_bytes=len(expected), candidate_bytes=len(actual))
            if expected != actual:
                result.update(reference_text=expected.decode('ascii'),
                              candidate_text=actual.decode('ascii'))
        else:
            diagnostic = {'none': 'No image selected for processing, aborting',
                          'null': 'Error: statistics computation failed.',
                          'output': 'Finalizing sequence processing failed.'}[selection]
            result['pass'] &= all(diagnostic in invocation['stdout'] + invocation['stderr']
                                  for invocation in (native_run, actual_run))
        if not exits:
            result.update(reference_log=native_run['stdout'] + native_run['stderr'],
                          candidate_log=actual_run['stdout'] + actual_run['stderr'])
        results[name] = result
    if selection == 'sparse':
        return {'sparse-projection': {
            'pass': False, 'reference_exit_code': native_run['exit_code'],
            'candidate_exit_code': actual_run['exit_code'],
            'seqstat_sparse_check': {
                'pass': all(result['pass'] for result in results.values()),
                'artifacts': {name: result['pass'] for name, result in results.items()},
                'reference_execution': 'dense-independent-frame-projection',
                'native_sparse_executed': False, 'selected_indices': [0, 2],
                'image_numbers': [1, 3], 'source_defect': 'statistics.c:682,703'},
            'artifact_comparisons': results}}
    return results


def background_clock_bracket(invocation):
    start = None
    for epoch, command in re.findall(r'^(\d+): running command (\w+)$', invocation['stdout'], re.M):
        if command == 'seqsubsky':
            start = int(epoch)
        elif command == 'requires' and start is not None:
            return [start, int(epoch)]
    return None


def background_comparison(old, new, candidate, reference, prefix, fixture_args):
    bitpix, rgb, container, degree, variant, _ = fixture_args
    sequence = container != 'single'
    output_prefix = 'custom_' if variant == 'prefix' else 'bkg_'
    source_names = [p.name for p in new.iterdir() if p.suffix in ('.fit', '.ser', '.seq')]
    unchanged = {name: hashlib.sha256((new / name).read_bytes()).hexdigest() for name in source_names}
    unsafe = variant.startswith('small-')
    if unsafe:
        actual = run(candidate, new, [], shipped=True)
        same = all(hashlib.sha256((new / name).read_bytes()).hexdigest() == value for name, value in unchanged.items())
        outputs = [p.name for p in new.iterdir() if p.name in ('corrected.fit', 'preserved.fit') or p.name.startswith(output_prefix)]
        check = {'candidate_exit_code': actual['exit_code'],
                 'native_unsafe_executed': False, 'source_defect': 'background_extraction.c:432-440',
                 'diagnostic': 'background extraction requires width >= 20 and height >= 12' in actual['stdout'] + actual['stderr'],
                 'inputs_unchanged': same, 'outputs': outputs,
                 'dimensions': [16, 80] if variant == 'small-width' else [96, 8]}
        return {'dimensions': {'pass': False, 'background_dimensions_check': check}}
    if not reference:
        actual = run(candidate, new, [], shipped=True)
        return {'background': {'candidate_exit_code': actual['exit_code']}}
    expected_exit = int(variant in ('degree-error', 'empty-prefix', 'none', 'no-image')
                        or (variant == 'null' and container == 'ser'))
    synchronize = sequence and not expected_exit and variant != 'null'
    attempts = []
    for attempt in range(3 if synchronize else 1):
        if synchronize:
            # Bound actual time(NULL) seeds using both unchanged CLI epoch logs.
            time.sleep(1.08 - time.time() % 1.0)
        with ThreadPoolExecutor(max_workers=2) as pool:
            native_future = pool.submit(run, reference, old, [], True, prefix, shipped=True)
            actual_future = pool.submit(run, candidate, new, [], shipped=True)
            native, actual = native_future.result(), actual_future.result()
        bounds = [background_clock_bracket(invocation) for invocation in (native, actual)]
        attempts.append(bounds)
        aligned = (not synchronize or (bounds[0] is not None and bounds[1] is not None
                   and bounds[0][0] == bounds[0][1] == bounds[1][0] == bounds[1][1]))
        if aligned or native['exit_code'] or actual['exit_code']:
            break
        if attempt < 2:
            # Retry only a rejected clock bracket, never a pixel mismatch.
            for folder in (old, new):
                for path in folder.iterdir():
                    if path.name in ('corrected.fit', 'preserved.fit') or path.name.startswith(output_prefix):
                        path.unlink()
    result = {'pass': aligned and native['exit_code'] == actual['exit_code'] == expected_exit,
              'reference_exit_code': native['exit_code'], 'candidate_exit_code': actual['exit_code'],
              'clock_brackets': attempts, 'clock_aligned': aligned}
    diagnostics = {'degree-error': 'Polynomial degree order must be within the [1, 4] range.',
                   'empty-prefix': 'Missing argument to -prefix=, aborting.',
                   'none': 'No image selected for processing, aborting',
                   'no-image': "Error in line 3: 'subsky'."}
    if variant in diagnostics:
        result['diagnostic'] = all(diagnostics[variant] in invocation['stdout'] + invocation['stderr']
                                   for invocation in (native, actual))
        result['pass'] &= result['diagnostic']
    if variant in ('null', 'partial') and sequence and container != 'ser':
        result['partial_success'] = all('Sequence processing partially succeeded' in invocation['stdout']
                                        for invocation in (native, actual))
        result['pass'] &= result['partial_success']
    files = [[p.name for p in folder.iterdir() if p.name in ('corrected.fit', 'preserved.fit')
              or p.name.startswith(output_prefix)] for folder in (old, new)]
    result['reference_files'], result['candidate_files'] = map(sorted, files)
    result['pass'] &= sorted(files[0]) == sorted(files[1])
    result['inputs_unchanged'] = all(hashlib.sha256((folder / name).read_bytes()).hexdigest() == digest
                                   for folder in (old, new) for name, digest in unchanged.items())
    result['pass'] &= result['inputs_unchanged']
    products = {}
    for name in sorted(set(files[0]) & set(files[1])):
        left, right = old / name, new / name
        if name.endswith('.ser'):
            a, header = read_ser_frames(left)
            b, other_header = read_ser_frames(right)
            product = {'pass': header == other_header and len(a) == len(b),
                       'header_match': header == other_header,
                       'reference_frames': len(a), 'candidate_frames': len(b)}
            product['frames'] = [compare(x, y) for x, y in zip(a, b)]
            product['pass'] &= all(frame['pass'] for frame in product['frames'])
        elif container == 'fitseq' and name.startswith(output_prefix):
            if left.read_bytes() == b'END' + b' ' * (BLOCK - 3):
                product = {'pass': left.read_bytes() == right.read_bytes(), 'empty_native_end_block': True}
            else:
                a, b = read_fitseq(left), read_fitseq(right)
                product = {'pass': len(a) == len(b), 'reference_frames': len(a), 'candidate_frames': len(b),
                           'frames': [compare(x, y) for x, y in zip(a, b)]}
                product['pass'] &= all(frame['pass'] for frame in product['frames'])
        else:
            product = compare(read_fit(left), read_fit(right))
        products[name] = product
        result['pass'] &= product['pass']
    result['products'] = products
    if not result['pass']:
        result.update(reference_log=native['stdout'] + native['stderr'],
                      candidate_log=actual['stdout'] + actual['stderr'])
    return {'background': result}


SEQCROP_OBSERVING_KEYS = frozenset((
    'OBJECT', 'OBJNAME', 'EXPTIME', 'EXPOSURE', 'DATE-OBS', 'DATE-END', 'EXPSTART', 'EXPEND',
    'INSTRUME', 'TELESCOP', 'OBSERVER', 'FILTER', 'XPIXSZ', 'YPIXSZ', 'XBINNING', 'YBINNING',
    'FOCALLEN', 'APERTURE', 'ISOSPEED', 'CCD-TEMP', 'SET-TEMP', 'GAIN', 'OFFSET', 'CVF',
    'MIPS-LO', 'MIPS-HI', 'MIPS-FLO', 'MIPS-FHI', 'DATAMIN', 'DATAMAX',
    'BAYERPAT', 'XBAYROFF', 'YBAYROFF', 'ROWORDER', 'PROGRAM'))
SEQCROP_WCS_KEY = re.compile(
    r'^(?:WCSAXES|WCSNAME|CTYPE\d|CUNIT\d|CRPIX\d|CRVAL\d|CDELT\d|CROTA\d|'
    r'(?:PC|CD)\d_\d|(?:PV|PS)\d_\d+|EQUINOX|EPOCH|RADESYS|RADECSYS|'
    r'LONPOLE|LATPOLE|OBJCTRA|OBJCTDEC|RA|DEC|PLTSOLVD|'
    r'(?:A|B|AP|BP)_(?:ORDER|DMAX|\d+_\d+))$')


def seqcrop_metadata_equal(key, left, right):
    if left == right:
        return True
    if left is None or right is None or key == 'PROGRAM':
        return False
    try:
        a, b = float(left.replace('D', 'E')), float(right.replace('D', 'E'))
        tolerance = 1e-7 if key in ('MIPS-FLO', 'MIPS-FHI') else 1e-10
        return math.isfinite(a) and math.isfinite(b) and abs(a - b) <= tolerance
    except ValueError:
        if key in ('DATE-OBS', 'DATE-END'):
            try:
                return datetime.datetime.fromisoformat(left) == datetime.datetime.fromisoformat(right)
            except ValueError:
                pass
    return False


def seqcrop_header_differences(left, right, excluded=()):
    return {key: [left.get(key), right.get(key)]
            for key in sorted(left.keys() | right.keys()) if key not in excluded
            and not seqcrop_metadata_equal(key, left.get(key), right.get(key))}


def seqcrop_pixels_comparison(reference, candidate):
    return compare((reference[0], {}, reference[2]), (candidate[0], {}, candidate[2]))


def seqcrop_current_state(before_reference, before_candidate, reference, candidate):
    """Separate pre-existing SAVE serialization from seqcrop's current-image state."""
    baseline_differences = seqcrop_header_differences(before_reference[1], before_candidate[1])
    baseline = seqcrop_pixels_comparison(before_reference, before_candidate)
    baseline.update(reference_metadata=before_reference[1], candidate_metadata=before_candidate[1])
    states = {}
    for side, before, after in (('reference', before_reference, reference),
                                ('candidate', before_candidate, candidate)):
        state = seqcrop_pixels_comparison(before, after)
        state['pixels_unchanged'] = before[0] == after[0] and before[2] == after[2]
        state['metadata_differences'] = seqcrop_header_differences(before[1], after[1], ('DATE',))
        # Native save generates DATE from fits_get_system_time(), not image state
        # (image_format_fits.c:1117-1120). Retain its values, never assert clock equality.
        state['serialization_clock_metadata'] = {'DATE': [before[1].get('DATE'), after[1].get('DATE')]}
        state['pass'] &= state['pixels_unchanged'] and not state['metadata_differences']
        states[side] = state
    cross = seqcrop_pixels_comparison(reference, candidate)
    excluded = set(baseline_differences) | {'DATE'}
    cross['metadata_differences'] = seqcrop_header_differences(reference[1], candidate[1], excluded)
    cross['preexisting_save_metadata_keys'] = sorted(baseline_differences)
    cross['reference_metadata'], cross['candidate_metadata'] = reference[1], candidate[1]
    cross['pass'] &= not cross['metadata_differences']
    states['pass'] = all(state['pass'] for state in states.values())
    return baseline, cross, states, baseline_differences


def seqcrop_image_comparison(reference, candidate, source_header):
    """All planes, and the union of celestial/observational cards, not five generic keys."""
    result = compare(reference, candidate)
    left, right = reference[1], candidate[1]
    differences = result.setdefault('metadata_differences', {})
    keys = sorted(key for key in left.keys() | right.keys() | source_header.keys()
                  if key in SEQCROP_OBSERVING_KEYS or SEQCROP_WCS_KEY.fullmatch(key))
    for key in keys:
        a, b = left.get(key), right.get(key)
        equal = (a == 'Siril v0.99.11' and b == 'Siril Max'
                 if key == 'PROGRAM' and (left or right) else seqcrop_metadata_equal(key, a, b))
        if not equal:
            differences[key] = [a, b]
    result.update(metadata_keys=keys, metadata_absolute_tolerance=1e-10,
                  reference_metadata={key: left.get(key) for key in keys},
                  candidate_metadata={key: right.get(key) for key in keys})
    result['cutoff_float_absolute_tolerance'] = 1e-7
    if left or right:
        result['producer_identity'] = {
            'reference_expected': 'Siril v0.99.11', 'candidate_expected': 'Siril Max',
            'reference_match': left.get('PROGRAM') == 'Siril v0.99.11',
            'candidate_match': right.get('PROGRAM') == 'Siril Max'}
    result['pass'] &= not differences
    return result


def seqcrop_product_comparison(left, right, container, source_header):
    if left.suffix == '.seq':
        # Discovery, not crop itself, creates these sidecars. Check every record,
        # including the container tag, dimensions/layers and included image IDs.
        a, b = ([line.split() for line in path.read_text(encoding='ascii').splitlines()
                 if line.strip() and not line.lstrip().startswith('#')] for path in (left, right))
        return {'pass': a == b, 'reference_records': a, 'candidate_records': b}
    if left.suffix == '.ser':
        a, header = read_ser_frames(left)
        b, other_header = read_ser_frames(right)
        header_match = header == other_header
    elif container == 'fitseq' and left.name not in ('current_before.fit', 'preserved.fit', 'single.fit', 'downstream.fit'):
        a, b = read_fitseq(left), read_fitseq(right)
        header_match = True
    else:
        a, b = [read_fit(left)], [read_fit(right)]
        header_match = True
    frames = [seqcrop_image_comparison(x, y, source_header) for x, y in zip(a, b)]
    return {'pass': header_match and len(a) == len(b) and bool(a)
            and all(frame['pass'] for frame in frames),
            'header_match': header_match, 'reference_frames': len(a), 'candidate_frames': len(b),
            'frames': frames}


def seqcrop_output_names(container, variant):
    if variant in extra.SEQCROP_ERRORS or variant in extra.SEQCROP_BOUNDS:
        return []
    prefix = 'custom_' if variant == 'prefix' else 'cropped_'
    prefixes = [prefix] + (['chain_cropped_', 'mtf_chain_cropped_'] if variant == 'chain' else [])
    indices = (1, 2, 3) if variant == 'all' else (1, 3)
    names = ['current_before.fit', 'preserved.fit', 'single.fit']
    for output in prefixes:
        if container == 'regular':
            names += [f'{output}light_{index:05}.fit' for index in indices]
        else:
            names += [f'{output}light_.' + ('ser' if container == 'ser' else 'fit')]
        if variant == 'chain':
            names += [output + 'light_.seq']
    if variant == 'chain':
        names += ['downstream.fit']
    return sorted(names)


def seqcrop_comparison(old, new, candidate, reference, prefix, fixture_args):
    _, _, container, variant, _ = fixture_args
    source_names = [p.name for p in new.iterdir()
                    if p.suffix in ('.fit', '.fits', '.ser', '.seq') and not p.name.startswith('cropped_')]
    snapshots = {folder: {name: hashlib.sha256((folder / name).read_bytes()).hexdigest()
                          for name in source_names} for folder in (old, new)}
    def unchanged(folder):
        return all((folder / name).is_file()
                   and hashlib.sha256((folder / name).read_bytes()).hexdigest() == digest
                   for name, digest in snapshots[folder].items())
    def outputs(folder):
        return sorted(p.name for p in folder.iterdir()
                      if p.suffix in ('.fit', '.fits', '.ser', '.seq') and p.name not in source_names)
    sparse_cd = variant == 'wcs-sparse-cd'
    if sparse_cd:
        inputs = {folder: (read_fitseq(folder / 'light_.fit') if container == 'fitseq' else
                           [read_fit(folder / f'light_{index:05}.fit') for index in (1, 2, 3)])
                  for folder in (old, new)}
        candidate_headers = [image[1] for image in inputs[new]]
        shadow_headers = [image[1] for image in inputs[old]]
        missing_terms = ['CD1_2', 'CD2_1']
        explicit_zeros = (len(shadow_headers) == 3 and all(
            all(key in header and float(header[key]) == 0 for key in missing_terms)
            and all(key in header for key in ('CD1_1', 'CD2_2')) for header in shadow_headers))
        if not explicit_zeros:
            raise ValueError('Refusing native sparse-CD execution: the reference must explicitly supply both zero off-diagonal terms')
        sparse_inputs = (len(candidate_headers) == 3 and all(
            all(key not in header for key in missing_terms)
            and all(key in header for key in ('CD1_1', 'CD2_2')) for header in candidate_headers))
        input_pixels_match = len(inputs[old]) == len(inputs[new]) == 3 and all(
            a[0] == b[0] and a[2] == b[2] for a, b in zip(inputs[old], inputs[new]))
        input_headers_match = all(
            {key: value for key, value in shadow.items() if key not in missing_terms} == raw
            for shadow, raw in zip(shadow_headers, candidate_headers))
    actual = run(candidate, new, [], shipped=True)
    if variant in extra.SEQCROP_BOUNDS:
        tokens = extra.SEQCROP_BOUNDS[variant]
        raw = [int(token) % 2**64 if int(token) < 0 else min(int(token), 2**64 - 1)
               for token in tokens]
        normalized = [((value + 2**31) % 2**32) - 2**31 for value in raw[:2]] + raw[2:]
        x, y, width, height = normalized
        check = {'candidate_exit_code': actual['exit_code'],
                 'unsafe_native_executed': False,
                 'source_defect': 'command.c:1334-1356; geometry.c:395-407',
                 'diagnostic': 'Crop: selection is outside the image bounds' in actual['stdout'] + actual['stderr'],
                 'inputs_unchanged': unchanged(new), 'outputs': outputs(new),
                 'dimensions': [17, 19], 'arguments': list(tokens), 'raw_u64': raw,
                 'normalized_region': normalized,
                 'normalized_out_of_bounds': x < 0 or y < 0 or x + width > 17 or y + height > 19}
        return {'bounds': {'pass': False, 'seqcrop_bounds_check': check}}
    if not reference:
        return {'sparse-cd' if sparse_cd else 'seqcrop': {'candidate_exit_code': actual['exit_code'],
                            'candidate_files': outputs(new), 'inputs_unchanged': unchanged(new)}}
    native = run(reference, old, [], reference=True, prefix=prefix, shipped=True)
    expected_exit = int(variant in extra.SEQCROP_ERRORS)
    expected_files = seqcrop_output_names(container, variant)
    result = {'pass': native['exit_code'] == actual['exit_code'] == expected_exit,
              'reference_exit_code': native['exit_code'], 'candidate_exit_code': actual['exit_code'],
              'reference_files': outputs(old), 'candidate_files': outputs(new),
              'expected_files': expected_files, 'inputs_unchanged': unchanged(old) and unchanged(new)}
    result['pass'] &= result['reference_files'] == result['candidate_files'] == expected_files
    result['pass'] &= result['inputs_unchanged']
    if variant in extra.SEQCROP_ERRORS:
        diagnostic = extra.SEQCROP_ERRORS[variant][1]
        result['diagnostic'] = all(diagnostic in invocation['stdout'] + invocation['stderr']
                                   for invocation in (native, actual))
        result['pass'] &= result['diagnostic']
        forbidden = {'sequence-before-size': 'width and height must be greater than 0',
                     'size-before-prefix': 'Missing argument to -prefix='}.get(variant)
        if forbidden:
            result['validation_order'] = all(forbidden not in invocation['stdout'] + invocation['stderr']
                                             for invocation in (native, actual))
            result['pass'] &= result['validation_order']
    source = read_fit(new / 'source.fit')
    result['source_metadata'] = source[1]
    products = {}
    for name in sorted(set(result['reference_files']) & set(result['candidate_files'])):
        if name in ('current_before.fit', 'preserved.fit'):
            continue
        products[name] = seqcrop_product_comparison(old / name, new / name, container, source[1])
        result['pass'] &= products[name]['pass']
    result['products'] = products
    if all(name in result['reference_files'] and name in result['candidate_files']
           for name in ('current_before.fit', 'preserved.fit')):
        before_native, before_actual = (read_fit(folder / 'current_before.fit') for folder in (old, new))
        preserved_native, preserved_actual = (read_fit(folder / 'preserved.fit') for folder in (old, new))
        before, after, states, baseline_differences = seqcrop_current_state(
            before_native, before_actual, preserved_native, preserved_actual)
        products.update({'current_before.fit': before, 'preserved.fit': after})
        result['preexisting_save_metadata_differences'] = baseline_differences
        result['current_image_preservation'] = states
        result['current_image_pixels_preserved'] = all(states[side]['pixels_unchanged']
                                                       for side in ('reference', 'candidate'))
        result['current_image_metadata_preserved'] = all(not states[side]['metadata_differences']
                                                         for side in ('reference', 'candidate'))
        result['pass'] &= before['pass'] and after['pass'] and states['pass']
    if not result['pass']:
        result.update(reference_log=native['stdout'] + native['stderr'],
                      candidate_log=actual['stdout'] + actual['stderr'])
    if sparse_cd:
        cropped = [product for name, product in products.items()
                   if name.startswith('cropped_') and name.endswith('.fit')]
        frame_count = sum(product['candidate_frames'] for product in cropped)
        all_frames_match = frame_count == 2 and all(
            frame['pass'] for product in cropped for frame in product['frames'])
        check = {
            'pass': bool(result['pass'] and sparse_inputs and explicit_zeros
                         and input_pixels_match and input_headers_match and all_frames_match),
            'candidate_exit_code': actual['exit_code'], 'reference_exit_code': native['exit_code'],
            'native_sparse_executed': False, 'reference_explicit_zeros': explicit_zeros,
            'source_defect': 'image_format_fits.c:402-419', 'container': container,
            'missing_cd_terms': missing_terms, 'candidate_source_headers': candidate_headers,
            'reference_shadow_headers': shadow_headers, 'candidate_sparse_inputs': sparse_inputs,
            'input_pixels_match': input_pixels_match,
            'input_headers_match_except_explicit_zeros': input_headers_match,
            'all_frames_match': all_frames_match, 'cropped_frame_count': frame_count,
            'current_image_pixels_preserved': result.get('current_image_pixels_preserved', False),
            'current_image_metadata_preserved': result.get('current_image_metadata_preserved', False),
            'inputs_unchanged': result['inputs_unchanged']}
        return {'sparse-cd': {'pass': False, 'seqcrop_sparse_cd_check': check, 'comparison': result}}
    return {'seqcrop': result}


def suites_for(suite):
    if suite in ('seqcrop', 'all'):
        for container in ('regular', 'fitseq', 'ser'):
            for bitpix, rgb in ((8, False), (8, True), (16, False), (16, True), (-32, False), (-32, True)):
                if (bitpix, rgb, container) not in extra.SEQMTF_UNSUPPORTED:
                    yield (f"seqcrop-{container}-{bitpix}-{'rgb' if rgb else 'mono'}",
                           extra.seqcrop_fixture, (bitpix, rgb, container, 'normal', write_fit), ['seqcrop'])
            for variant in ('all', 'prefix', 'overwrite', 'full', 'one', 'edge', 'chain'):
                yield (f'seqcrop-{container}-{variant}', extra.seqcrop_fixture,
                       (16, True, container, variant, write_fit), ['seqcrop'])
            for bitpix in (8, 16):
                yield (f'seqcrop-{container}-cfa-{bitpix}', extra.seqcrop_fixture,
                       (bitpix, False, container, 'cfa', write_fit), ['seqcrop'])
            for variant in extra.SEQCROP_BOUNDS:
                yield (f'seqcrop-bounds-{container}-{variant}', extra.seqcrop_fixture,
                       (16, False, container, variant, write_fit), ['bounds'])
        for container in ('regular', 'fitseq'):
            yield (f'seqcrop-sparse-cd-{container}', extra.seqcrop_fixture,
                   (-32, True, container, 'wcs-sparse-cd', write_fit), ['sparse-cd'])
            for variant in extra.SEQCROP_WCS:
                yield (f'seqcrop-wcs-{container}-{variant}', extra.seqcrop_fixture,
                       (-32, True, container, 'wcs-' + variant, write_fit), ['seqcrop'])
        for variant in ('numeric-prefix', 'numeric-zero', 'numeric-wrap', 'numeric-negative-wrap', 'numeric-plus'):
            yield ('seqcrop-' + variant, extra.seqcrop_fixture,
                   (16, False, 'regular', variant, write_fit), ['seqcrop'])
        for variant in extra.SEQCROP_ERRORS:
            yield ('seqcrop-error-' + variant, extra.seqcrop_fixture,
                   (16, False, 'ser' if variant == 'ser-file-argument' else 'regular', variant, write_fit), ['seqcrop'])
        for container in ('fitseq', 'ser'):
            for variant in ('none', 'empty-prefix'):
                yield (f'seqcrop-error-{container}-{variant}', extra.seqcrop_fixture,
                       (16, False, container, variant, write_fit), ['seqcrop'])
    if suite in ("background", "subsky", "seqsubsky", "all"):
        if suite != 'seqsubsky':
            for bitpix, rgb in ((8, False), (8, True), (16, False), (16, True), (-32, False), (-32, True)):
                for degree in (1, 2, 3, 4):
                    yield (f"background-single-{bitpix}-{'rgb' if rgb else 'mono'}-d{degree}",
                           extra.background_fixture, (bitpix, rgb, 'single', degree, 'normal', write_fit), ['background'])
        if suite != 'subsky':
            for container in ('regular', 'fitseq', 'ser'):
                for bitpix, rgb in ((8, False), (8, True), (16, False), (16, True), (-32, False), (-32, True)):
                    if (bitpix, rgb, container) not in extra.SEQMTF_UNSUPPORTED:
                        yield (f"background-{container}-{bitpix}-{'rgb' if rgb else 'mono'}-d1",
                               extra.background_fixture, (bitpix, rgb, container, 1, 'normal', write_fit), ['background'])
            for degree in (2, 3, 4):
                for bitpix, rgb, container in ((16, True, 'regular'), (-32, True, 'regular'),
                                               (-32, False, 'fitseq'), (16, True, 'ser')):
                    yield (f"background-{container}-{bitpix}-{'rgb' if rgb else 'mono'}-d{degree}",
                           extra.background_fixture, (bitpix, rgb, container, degree, 'normal', write_fit), ['background'])
        for container in ('single', 'regular'):
            if (container == 'single' and suite == 'seqsubsky') or (container != 'single' and suite == 'subsky'):
                continue
            for degree, variant in ((4, 'rank-deficient'), (0, 'degree-error'), (5, 'degree-error'),
                                    (1, 'small-width'), (1, 'small-height')):
                yield (f"background-{container}-{variant}-d{degree}", extra.background_fixture,
                       (-32, False, container, degree, variant, write_fit),
                       ['dimensions'] if variant.startswith('small-') else ['background'])
        if suite != 'subsky':
            for container in ('regular', 'fitseq', 'ser'):
                for variant in ('prefix', 'null', 'partial', 'none'):
                    yield (f"background-{container}-{variant}", extra.background_fixture,
                           (16, False, container, 1, variant, write_fit), ['background'])
            yield ('background-empty-prefix', extra.background_fixture,
                   (16, False, 'regular', 1, 'empty-prefix', write_fit), ['background'])
        if suite != 'seqsubsky':
            for degree, variant in ((1, 'null'), (1, 'no-image'), ('4294967297', 'normal'), ('2junk', 'normal')):
                yield (f"background-single-{variant}-{degree}", extra.background_fixture,
                       (-32, False, 'single', degree, variant, write_fit), ['background'])
    if suite in ("seqstat", "all"):
        for container in ("regular", "fitseq", "ser"):
            for bitpix, rgb in ((8, False), (8, True), (16, False), (16, True), (-32, False), (-32, True)):
                if (bitpix, rgb, container) not in extra.SEQMTF_UNSUPPORTED:
                    yield (f"seqstat-{container}-{bitpix}-{'rgb' if rgb else 'mono'}",
                           extra.seqstat_fixture, (bitpix, rgb, container, 'all', write_fit),
                           list(extra.SEQSTAT_PRODUCTS))
        for container, bitpix, rgb in (("regular", 16, True), ("fitseq", -32, False), ("ser", 16, False)):
            yield (f"seqstat-sparse-{container}-{bitpix}-{'rgb' if rgb else 'mono'}",
                   extra.seqstat_fixture, (bitpix, rgb, container, 'sparse', write_fit),
                   ['sparse-projection'])
        for bitpix in (8, 16):
            yield (f"seqstat-cfa-{bitpix}", extra.seqstat_fixture,
                   (bitpix, False, 'ser', 'cfa', write_fit), list(extra.SEQSTAT_PRODUCTS))
        for version in (0, 1, 2):
            yield (f"seqstat-legacy-{version}", extra.seqstat_fixture,
                   (16, False, 'regular', f'legacy{version}', write_fit), list(extra.SEQSTAT_PRODUCTS))
        for selection in ('prefix', 'none', 'null', 'output'):
            labels = (['status', 'light_.seq'] if selection == 'output' else
                      ['status', 'report.tsv', 'light_.seq'] if selection in ('none', 'null') else
                      list(extra.SEQSTAT_PRODUCTS))
            yield (f"seqstat-{selection}", extra.seqstat_fixture,
                   (16, False, 'regular', selection, write_fit), labels)
    if suite in ("tone", "ddp", "all"):
        for bitpix, rgb in ((8, False), (8, True), (16, False), (16, True), (-32, False), (-32, True)):
            yield (f"ddp-{bitpix}-{'rgb' if rgb else 'mono'}", extra.ddp_fixture,
                   (bitpix, rgb, write_fit), [name for name, _ in extra.DDP_COMMANDS])
    if suite in ("tone", "linear_match", "all"):
        for target, reference, rgb in (
                (8, 8, False), (16, 16, False), (-32, -32, False),
                (-32, 16, False), (-32, 8, False), (16, -32, False), (8, -32, False),
                (16, 16, True), (-32, -32, True), (-32, 16, True)):
            yield (f"linear-match-{target}-{reference}-{'rgb' if rgb else 'mono'}",
                   extra.linear_match_fixture, (target, reference, rgb, write_fit), linear_products(rgb))
    if suite in ("tone", "seqmtf", "all"):
        for container in ("regular", "fitseq", "ser"):
            for bitpix, rgb in ((8, False), (8, True), (16, False), (16, True), (-32, False), (-32, True)):
                if (bitpix, rgb, container) in extra.SEQMTF_UNSUPPORTED:
                    continue
                products = ["preserved"]
                if container == "regular":
                    products += [f"{prefix}light_{index:05}"
                                 for prefix in ("mtf_", "custom_", "chain_mtf_") for index in (1, 3)]
                products += ["default_sum", "custom_sum", "chain_sum"]
                yield (f"seqmtf-{container}-{bitpix}-{'rgb' if rgb else 'mono'}",
                       extra.seqmtf_fixture, (bitpix, rgb, container, write_fit), products)
    for name in TONE_ERRORS:
        if suite in ("tone", "all") or name.startswith(suite.replace("_", "-") + "-"):
            yield f"error-{name}", toning_error_fixture, (name,), [name]
    if suite in ("cli", "all"):
        for name in CLI_CASES:
            yield "cli-" + name, cli_fixture, (name,), [name]
    if suite in ("stack", "all"):
        for floating, rgb, byte in ((False, False, True), (False, False, False), (True, False, False),
                                     (False, True, False), (True, True, False)):
            label = ("uint8" if byte else "float32" if floating else "uint16") + ("-rgb-shifted" if rgb else "")
            yield label, fixture, (floating, rgb, byte), methods(floating)
        yield "stack-nonnorm-float32", nonnorm_float_stack_fixture, (), ["integration"]
    if suite in ("calibration", "all"):
        for label, floating in (("calibration-uint16", False), ("calibration-float32", True)):
            yield label, calibration_fixture, (floating,), CALIBRATION_PRODUCTS
        yield "calibration-dark-opt-synth", dark_opt_fixture, (), ["opt_l_0001", "opt_l_0002", "sb_l_0001", "sb_l_0002"]
    if suite in ("demosaic", "all"):
        for algo in DEMOSAIC_ALGOS:
            for floating in (False, True):
                depth = "float32" if floating else "uint16"
                yield f"demosaic-{algo}-{depth}", demosaic_fixture, (algo, floating), ["rgb_00001", "pp_light_0001"]
        yield "demosaic-dcb-tiles", demosaic_fixture, ("dcb", False, "tiles"), ["rgb_00001", "pp_light_0001"]
        yield "demosaic-rcd-manual", demosaic_fixture, ("rcd", False, "manual"), ["rgb_00001", "pp_light_0001"]
        yield "demosaic-xtrans-af-float32", fix_xtrans_fixture, (), ["corrected", "pp_light_0001"]
        for variant in ("top-uint16", "bottom-float32", "tiles-uint16"):
            yield f"demosaic-xtrans-{variant}", xtrans_demosaic_fixture, (variant,), ["rgb_00001", "pp_light_0001"]
    if suite in ("dark", "all"):
        for variant in extra.DARK_FIXTURES:
            yield f"dark-{variant}", extra.dark_fixture, (variant, write_fit), ["pp_darklight_0001", "pp_darklight_0002"]
    if suite in ("cosmetic", "all"):
        for bitpix in (16, -32):
            for mode in ("mono", "rgb", "cfa"):
                names = ["listed", "automatic", "cosme_light_0001", "cosme_light_0003",
                         "cc_light_0001", "cc_light_0003"]
                if mode == "mono":
                    names.append("detected.lst")
                yield f"cosmetic-{bitpix}-{mode}", extra.cosmetic_fixture, (bitpix, mode, write_fit), names
    if suite in ("sequence", "all"):
        for bitpix in (16, -32):
            yield f"sequence-commands-{bitpix}", extra.sequence_commands_fixture, (bitpix, write_fit), [
                "first", "middle", "last", "linked_first", "a_stacked", "b_stacked", "joined_stacked"]
    if suite in ("advanced", "rl", "clahe", "rgradient", "fft", "all"):
        families = ("rl", "clahe", "rgradient") if suite in ("advanced", "all") else (suite,)
        for family in families:
            if family == "fft":
                continue
            for bitpix, rgb in ((8, False), (16, False), (16, True), (-32, False), (-32, True)):
                width, height = (83, 97) if rgb else (96, 80)
                label = f"{family}-{bitpix}-{'rgb' if rgb else 'mono'}"
                yield label, extra.advanced_filter_fixture, (family, bitpix, rgb, width, height, write_fit), extra.ADVANCED_COMMANDS[family]
            if family == "rl":
                yield "rl-16-irregular", extra.advanced_filter_fixture, ("rl", 16, False, 83, 97, write_fit), extra.ADVANCED_COMMANDS["rl"]
            if family == "clahe":
                for bitpix in (16, -32):
                    yield f"clahe-{bitpix}-tiny", extra.advanced_filter_fixture, ("clahe", bitpix, False, 6, 5, write_fit), extra.ADVANCED_COMMANDS["clahe"]
        if suite in ("advanced", "fft", "all"):
            for bitpix, rgb in ((8, False), (16, False), (16, True), (-32, False), (-32, True)):
                for width, height in ((16, 12), (17, 13)):
                    yield (f"fft-{bitpix}-{'rgb' if rgb else 'mono'}-{width}x{height}",
                           extra.fft_fixture, (bitpix, rgb, width, height, "pattern", write_fit),
                           ["modulus", "phase", "displayed", "reconstructed"])
            for bitpix in (16, -32):
                for width, height in ((8, 8), (15, 11), (19, 7), (23, 5)):
                    yield (f"fft-{bitpix}-rgb-{width}x{height}",
                           extra.fft_fixture, (bitpix, True, width, height, "pattern", write_fit),
                           ["modulus", "phase", "displayed", "reconstructed"])
            # Composite-only matrix: nested DIT/DIF with square transposition,
            # AVX t2/n2 and t3 twiddles, and odd SSE2 radices 9, 7 and 11.
            # Keep each group small (at most 96x80x3 samples); compare every bin,
            # including near-zero modulus/phase, through the ordinary FITS checks.
            for bitpix, rgb in ((16, False), (16, True), (-32, False), (-32, True)):
                for width, height in ((32, 24), (48, 40), (96, 80), (63, 45), (77, 35)):
                    yield (f"fft-{bitpix}-{'rgb' if rgb else 'mono'}-{width}x{height}",
                           extra.fft_fixture, (bitpix, rgb, width, height, "pattern", write_fit),
                           ["modulus", "phase", "displayed", "reconstructed"])
            # Prime convolutions in contiguous rows, strided columns and both
            # axes: Bluestein (173, 179, 337) and 2/3/5-smooth Rader (193, 257).
            # Composite axes also exercise prime children below a radix-2 DIT.
            # Even the 173-square RGB group stays below 90,000 source samples.
            for bitpix, rgb in ((16, False), (16, True), (-32, False), (-32, True)):
                for width, height in ((173, 16), (16, 173), (179, 16), (16, 179),
                                      (193, 16), (16, 193), (257, 16), (16, 257),
                                      (337, 16), (16, 337), (173, 173),
                                      (346, 12), (12, 386)):
                    yield (f"fft-{bitpix}-{'rgb' if rgb else 'mono'}-{width}x{height}",
                           extra.fft_fixture, (bitpix, rgb, width, height, "pattern", write_fit),
                           ["modulus", "phase", "displayed", "reconstructed"])
            # Generic CT: odd semiprimes and a prime square in contiguous rows
            # and strided columns, at both depths and with mono/RGB storage.
            for bitpix, rgb in ((16, False), (16, True), (-32, False), (-32, True)):
                for width, height in ((323, 2), (2, 323), (437, 2), (2, 437),
                                      (289, 3), (3, 289)):
                    yield (f"fft-{bitpix}-{'rgb' if rgb else 'mono'}-{width}x{height}",
                           extra.fft_fixture, (bitpix, rgb, width, height, "pattern", write_fit),
                           ["modulus", "phase", "displayed", "reconstructed"])
            # Mixed generic/Rader/Bluestein children, and native-selected
            # genericbuf/4-131-524 at 68644=4*131^2. The single-axis case
            # above 262144 also exercises the NO_FIXED_RADIX_LARGE_N cutoff.
            for bitpix, rgb, width, height in ((16, True, 1147, 2), (-32, True, 2, 1147),
                                               (16, False, 38021, 2), (-32, False, 2, 38021),
                                               (16, False, 68644, 2), (-32, False, 2, 68644),
                                               (-32, False, 266256, 1)):
                yield (f"fft-{bitpix}-{'rgb' if rgb else 'mono'}-{width}x{height}",
                       extra.fft_fixture, (bitpix, rgb, width, height, "pattern", write_fit),
                       ["modulus", "phase", "displayed", "reconstructed"])
            for variant, width, height in (("zero", 323, 2), ("constant", 2, 289)):
                yield (f"fft-generic-{variant}-{width}x{height}", extra.fft_fixture,
                       (-32, False, width, height, variant, write_fit),
                       ["modulus", "phase", "displayed", "reconstructed"])
            # Odd small-radix powers and rectangles: odd SIMD tails, nested
            # radix-3/9 and radix-5 children, and strided buffered columns.
            # These are ordinary ESTIMATE plans, not forced scalar selections.
            for bitpix, rgb in ((16, False), (16, True), (-32, False), (-32, True)):
                for width, height in ((9, 27), (27, 3), (45, 9), (81, 9),
                                      (125, 5), (243, 9), (36, 6)):
                    yield (f"fft-{bitpix}-{'rgb' if rgb else 'mono'}-{width}x{height}",
                           extra.fft_fixture, (bitpix, rgb, width, height, "pattern", write_fit),
                           ["modulus", "phase", "displayed", "reconstructed"])
            # Native ESTIMATE selects indirect-transpose in the 191-point
            # column child: square/empty tail, one tail, two blocks, and
            # two blocks plus a tail. Keep the full 2D plans and every bin.
            for bitpix, rgb, width, height in (
                    (16, False, 191, 191), (16, True, 191, 191),
                    (-32, False, 191, 191), (-32, True, 191, 191),
                    (16, False, 192, 191), (-32, True, 192, 191),
                    (16, True, 382, 191), (-32, False, 382, 191),
                    (16, False, 383, 191), (-32, True, 383, 191)):
                yield (f"fft-{bitpix}-{'rgb' if rgb else 'mono'}-{width}x{height}",
                       extra.fft_fixture, (bitpix, rgb, width, height, "pattern", write_fit),
                       ["modulus", "phase", "displayed", "reconstructed"])
            # Distinct vector-loop policy bits in the 17x19 generic-CT
            # descendants; a singleton axis must normalize to rank one,
            # while 1x1 is the native rank-zero out-of-place copy.
            for bitpix, rgb, width, height in (
                    (16, False, 323, 23), (16, True, 323, 23),
                    (-32, False, 323, 23), (-32, True, 323, 23),
                    (16, False, 1, 1), (-32, True, 1, 1),
                    (16, True, 1, 7), (-32, False, 7, 1),
                    (16, False, 1, 193), (-32, True, 193, 1),
                    (-32, False, 1, 193), (16, True, 193, 1)):
                yield (f"fft-{bitpix}-{'rgb' if rgb else 'mono'}-{width}x{height}",
                       extra.fft_fixture, (bitpix, rgb, width, height, "pattern", write_fit),
                       ["modulus", "phase", "displayed", "reconstructed"])
            for variant, width, height in (("zero", 27, 3), ("constant", 9, 27)):
                yield (f"fft-small-radix-{variant}-{width}x{height}", extra.fft_fixture,
                       (-32, False, width, height, variant, write_fit),
                       ["modulus", "phase", "displayed", "reconstructed"])
            for variant in ("zero", "constant"):
                yield f"fft-float-{variant}", extra.fft_fixture, (-32, False, 17, 13, variant, write_fit), ["modulus", "phase", "displayed", "reconstructed"]
            for prime in (173, 193):
                for variant in ("zero", "constant"):
                    yield (f"fft-prime-{prime}-{variant}", extra.fft_fixture,
                           (-32, False, prime, 3, variant, write_fit),
                           ["modulus", "phase", "displayed", "reconstructed"])
        for name in ADVANCED_ERRORS:
            if suite in ("advanced", "all") or name.startswith(suite + "-"):
                yield f"error-{name}", error_fixture, (name,), [name]
    if suite in ("geometry", "all"):
        for label, bitpix, rgb in (("uint8", 8, False), ("uint16-rgb", 16, True), ("float32", -32, False)):
            yield "geometry-" + label, geometry_fixture, (bitpix, rgb), GEOMETRY_COMMANDS
        for name in GEOMETRY_ERRORS:
            yield f"error-{name}", error_fixture, (name,), [name]
    if suite in ("denoise", "all"):
        for name in DENOISE_ERRORS:
            yield f"error-{name}", error_fixture, (name,), [name]
        for label, bitpix, rgb in (("uint8", 8, False), ("uint16-rgb", 16, True), ("float32-rgb", -32, True)):
            names = [k for k, cmd in DENOISE_COMMANDS.items() if rgb or not cmd.startswith("rmgreen")]
            yield "denoise-" + label, denoise_fixture, (bitpix, rgb), names
    if suite in ("pixel", "all"):
        for label, bitpix, rgb in (("uint8", 8, False), ("uint16-rgb", 16, True), ("float32", -32, False)):
            cases = list(PIXEL_COMMANDS)
            if bitpix == 16 and rgb:
                cases.extend(["iadd16", "isub16", "imul16", "idiv16", "fdiv16"])
            if rgb:
                cases.extend(PIXEL_SPLIT_COMMANDS)
            yield "pixel-" + label, pixel_fixture, (bitpix, rgb), cases
    if suite in ("stats", "all"):
        yield "stats-family", extra.stats_fixture, (write_fit,), ["stats-log", "histograms", "histo-byte8"]
    if suite in ("cfa", "all"):
        yield "cfa-family", extra.cfa_fixture, (write_fit,), ["cfa-log", "cfa-files"]
    if suite in ("wavelet", "all"):
        yield "wavelet-family", extra.wavelet_fixture, (write_fit,), ["wavelet-log", "wavelet-files"]
    if suite in ("satu", "all"):
        yield "satu-family", extra.satu_fixture, (write_fit,), ["satu-log", "satu-files"]
    if suite in ("gauss", "all"):
        yield "gauss-family", extra.gauss_fixture, (write_fit,), ["gauss-log", "gauss-files"]
    if suite in ("registration", "all"):
        for method in REGISTRATION_METHODS:
            yield f"registration-{method}", registration_fixture, (method,), registration_cases(method)
        for kind in ("fitseq", "ser", "pp-fitseq"):
            yield f"pipeline-{kind}", pipeline_container_fixture, (kind,), ["integration"]
    if suite in ("camera", "all"):
        for name in extra.CAMERA_SAMPLES:
            yield f"camera-{name.rsplit('.', 1)[1]}", extra.camera_fixture, (name,), [
                "camera_00001" if name.endswith(".heic") else "imported"]
    if suite in ("formats", "all"):
        for extension in extra.FORMATS:
            yield f"format-{extension}", extra.format_fixture, (extension,), ["imported"]
        for channels in (1, 3):
            yield f"format-pic-{channels}ch", extra.pic_fixture, (channels,), ["imported"]
        for variant in extra.JPEG_VARIANTS:
            yield f"format-jpeg-{variant}", extra.format_fixture, ("jpeg", variant), ["imported"]
        for variant in extra.SER_FORMATS:
            yield f"format-ser-{variant}", extra.ser_fixture, (variant,), ["integration"]
        yield "format-convert-fits", extra.conversion_fixture, (write_fit,), [
            "process/bias_00007", "process/bias_00008", "converted_sum",
        ]
    if suite in ("save", "all"):
        yield "save-family", extra.save_fixture, (write_fit,), ["save-log", "save-files"]
    if suite in ("seqcfa", "all"):
        yield ("seqcfa-family", extra.seqcfa_fixture, (write_fit,),
               ["seqcfa-log", "seqcfa-files"])
        yield "error-seqcfa-layers", extra.seqcfa_error_fixture, (write_fit,), ["seqcfa-layer-error"]
    if suite in ("shipped", "all"):
        for name, outputs in extra.SHIPPED.items():
            yield f"shipped-{name}", extra.shipped_fixture, (name,), outputs


def wsl_path(prefix, path):
    return subprocess.check_output(prefix + ["wslpath", "-a", str(path)],
                                   text=True, encoding="utf-8", timeout=15).strip()


def run(exe, directory, cases, reference=False, prefix=None, expected_error=None,
        keep_failure=False, shipped=False):
    where = wsl_path(prefix, directory) if prefix else str(directory)
    sep = "/" if prefix else os.sep
    args, env = isolated_invocation(exe, directory, prefix)
    if (directory / "fixture.conf").is_file():
        args += ["-i", where + sep + "fixture.conf"]
        env["OMP_NUM_THREADS"] = "1"
        if prefix:
            # WSL does not automatically pass arbitrary Windows variables through.
            args.insert(len(prefix) + 1, "OMP_NUM_THREADS=1")
    elif reference:
        # An absent config triggers Siril's fallback to the user's settings.
        (directory / "reference.conf").write_text("// Use upstream defaults.\n", encoding="utf-8")
        args += ["-i", where + sep + "reference.conf"]
    args += ["-d", where, "-s", where + sep + "stack.ssf"]
    result = subprocess.run(args, cwd=directory, env=env, capture_output=True, text=True,
                            encoding="utf-8", errors="replace", timeout=180)
    if expected_error:
        return {"exit_code": result.returncode,
                "diagnostic": expected_error in result.stdout + result.stderr,
                "no_output": not (directory / "unexpected.fit").exists()}
    if shipped:
        return {"exit_code": result.returncode, "stdout": result.stdout, "stderr": result.stderr,
                "final_outputs": sorted(p.stem for p in directory.glob('*.fit') if p.is_file())}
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
    return read_fit_hdu(path, data, 0, True)[0]


def read_fit_hdu(path, data, position, primary):
    header = {}
    for offset in range(position, min(len(data), position + 256 * BLOCK), 80):
        card = data[offset:offset + 80].decode("ascii", errors="replace")
        key = card[:8].strip()
        if key == "END":
            start = (offset // BLOCK + 1) * BLOCK
            break
        if card[8:10] == "= ":
            header[key] = card[10:].split("/", 1)[0].strip().strip("'").strip()
    else:
        raise ValueError(f"{path.name}: missing END")
    if (primary and header.get("SIMPLE") != "T") or (
            not primary and header.get("XTENSION") != "IMAGE"):
        raise ValueError(f"{path.name}: not an image FITS HDU")
    shape = tuple(map(int, (header[f"NAXIS{i + 1}"] for i in range(int(header["NAXIS"])))))
    bitpix = int(header["BITPIX"])
    code = {8: "B", 16: "h", 32: "i", -32: "f", -64: "d"}[bitpix]
    scale, zero = (float(header.get(k, default).replace("D", "E"))
                   for k, default in [("BSCALE", "1"), ("BZERO", "0")])
    pixels = [v * scale + zero for v in struct.unpack_from(f">{math.prod(shape)}{code}", data, start)]
    end = start + ((math.prod(shape) * abs(bitpix) // 8 + BLOCK - 1) // BLOCK) * BLOCK
    return ((shape, bitpix), header, pixels), end


def read_fitseq(path):
    data = path.read_bytes()
    frames, position = [], 0
    while position < len(data):
        image, position = read_fit_hdu(path, data, position, not frames)
        frames.append(image)
    return frames


def read_ser_frames(path):
    data = path.read_bytes()
    if data[:14] != b'LUCAM-RECORDER':
        raise ValueError('invalid SER signature')
    luid, color, endian, width, height, bits, count = struct.unpack_from('<7I', data, 14)
    channels = 3 if color in (100, 101) else 1
    samples = width * height * channels
    code = 'B' if bits <= 8 else 'H'
    frames = []
    for frame in range(count):
        raw = struct.unpack_from(('>' if endian else '<') + str(samples) + code,
                                 data, 178 + frame * samples * (1 if bits <= 8 else 2))
        pixels = [0] * samples
        for y in range(height):
            for x in range(width):
                for channel in range(channels):
                    src = 2 - channel if color == 101 else channel
                    pixels[channel * width * height + (height - y - 1) * width + x] = raw[(y * width + x) * channels + src]
        shape = (width, height, channels) if channels > 1 else (width, height)
        frames.append(((shape, bits), {}, pixels))
    return frames, (luid, color, endian, width, height, bits, count, data[42:178])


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


def xtrans_fringe_diagnostic(reference, candidate):
    """Localize discrepancies; the verdict still uses every sample."""
    if reference[0] != candidate[0]:
        return None
    (width, height, _), bitpix = reference[0]
    tol = 0 if bitpix > 0 else 1e-7
    histogram = {}
    for i, (a, b) in enumerate(zip(reference[2], candidate[2])):
        if not (math.isfinite(a) and math.isfinite(b)):
            different = not (a == b or (math.isnan(a) and math.isnan(b)))
        else:
            different = abs(a - b) > tol
        if different:
            y, x = divmod(i % (width * height), width)
            fringe = min(x, width - 1 - x, y, height - 1 - y)
            histogram[fringe] = histogram.get(fringe, 0) + 1
    return dict(sorted(histogram.items()))


def shipped_runtime(run_result, failure, expected_outputs):
    # Match the last script error, not a mention buried in progress output.
    streams = [re.sub(r'\x1b\[[0-?]*[ -/]*[@-~]', '', run_result[k]) for k in ('stdout', 'stderr')]
    errors = [match for stream in streams for match in re.finditer(
        r"^.*?Error in line (\d+): ([^\r\n]+)", stream, re.M)]
    error = errors[-1] if errors else None
    line = int(error[1]) if error else None
    expected_line = failure[0] if failure else None
    expected_code = 1 if failure else 0
    diagnostic_ok = error is None
    if failure and line == expected_line:
        filename = failure[1]
        upstream_message = f'File [{filename}] does not exist.'
        # The oracle reports the filename on the line before the load error.
        preceding = error.string[:error.start()].rstrip().rpartition('\n')[2]
        diagnostic_ok = error[2].strip() == "'load'." and upstream_message in preceding
        # Also accept a single diagnostic that names the missing file.
        diagnostic_ok |= upstream_message in error[2]
    files = run_result['final_outputs']
    return {'pass': (run_result['exit_code'] == expected_code and diagnostic_ok
                     and files == sorted(expected_outputs)),
            'exit_code': run_result['exit_code'], 'expected_exit_code': expected_code,
            'error_line': line, 'expected_error_line': expected_line,
            'diagnostic': error[2] if error else None, 'diagnostic_match': diagnostic_ok,
            'expected_missing_file': failure[1] if failure else None,
            'final_outputs': files, 'expected_final_outputs': sorted(expected_outputs)}


def shipped_fits(name, old, new):
    present = {'reference': output_present(old, name), 'candidate': output_present(new, name)}
    if not all(present.values()):
        return {'pass': False, 'present': present}
    try:
        return {**compare(read_fit(old / (name + '.fit')), read_fit(new / (name + '.fit'))),
                'present': present}
    except (OSError, ValueError, KeyError, struct.error) as fault:
        return {'pass': False, 'present': present, 'error': str(fault)}


def shipped_comparison(script, cases, reference_run, candidate_run, old, new):
    failure = extra.SHIPPED_EXPECTED_FAILURE.get(script)
    finals = [name for name in cases if not name.startswith('process/')]
    runtime = {'reference': shipped_runtime(reference_run, failure, finals),
               'candidate': shipped_runtime(candidate_run, failure, finals)}
    runtime_pass = all(item['pass'] for item in runtime.values())
    results = {}
    for name in cases:
        fits = shipped_fits(name, old, new)
        results[name] = {'pass': fits['pass'] and runtime_pass, 'fits': fits, 'runtime': runtime}
    return results


def netpbm_source_check(source, candidate):
    # Independent decoding of the known P5/P6 fixture, not output from either
    # Siril binary. Compare to planar, bottom-up FITS storage at zero tolerance.
    from PIL import Image

    with Image.open(source) as image:
        width, height = image.size
        bands = len(image.getbands())
        raw = image.tobytes()
    shape = (width, height, bands) if bands > 1 else (width, height)
    expected = [raw[(y * width + x) * bands + band]
                for band in range(bands) for y in reversed(range(height)) for x in range(width)]
    actual_layout, header, actual = candidate
    layout_ok = actual_layout == (shape, 8)
    different = sum(a != b for a, b in zip(expected, actual)) if layout_ok else None
    row_order = header.get("ROWORDER")
    return {"pass": layout_ok and different == 0 and row_order == "TOP-DOWN",
            "layout_match": layout_ok, "different_pixels": different, "roworder": row_order}


def fixbanding_rotation_check(source, cmd, reference, candidate):
    # Independent evaluation of BandingEngine (src/filters/banding.c) for both
    # applyRotation = FALSE (horizontal) and applyRotation = TRUE (vertical).
    _, amount_s, sigma_s = cmd.split()
    amount, sigma = float(amount_s), float(sigma_s)
    (shape, bitpix), src_hdr, src_pixels = source
    w, h = shape[0], shape[1]
    channels = shape[2] if len(shape) > 2 else 1
    is_float = bitpix < 0
    if is_float:
        raise ValueError("fixbanding_rotation_check supports integer FITS only")

    def c_round(x):
        return int(math.floor(x + 0.5)) if x >= 0.0 else int(math.ceil(x - 0.5))

    def round_word(x):
        return min(65535, max(0, c_round(x)))

    def sorted_median(vals):
        n = len(vals)
        return 0.0 if n == 0 else (vals[(n - 1) // 2] + vals[n // 2]) * 0.5

    def evaluate(vertical):
        lines, line_len = (w, h) if vertical else (h, w)
        plane_size = w * h
        raw_corrections = []
        global_min = math.inf
        for c in range(channels):
            plane = src_pixels[c * plane_size:(c + 1) * plane_size]
            non_zero = sorted(int(v) for v in plane if v != 0)
            bg = sorted_median(non_zero)
            center = round_word(bg)
            devs = sorted(abs(v - center) for v in non_zero)
            mad = sorted_median(devs)
            reject = round_word(bg + (1.0 / sigma) * (mad * 1.4826))
            row_vals = []
            for line in range(lines):
                if vertical:
                    row = sorted(int(plane[pos * w + line]) for pos in range(line_len))
                else:
                    row = sorted(int(plane[line * w + pos]) for pos in range(line_len))
                kept = [v for v in row if v < reject]
                val = bg - sorted_median(kept)
                global_min = min(global_min, val)
                row_vals.append(val)
            raw_corrections.append([round_word(np_f32(np_f32(round_word(val - global_min)) * np_f32(amount)))
                                    for val in row_vals])
        out = [0.0] * len(src_pixels)
        for c in range(channels):
            plane = src_pixels[c * plane_size:(c + 1) * plane_size]
            offsets = raw_corrections[c]
            for y in range(h):
                for x in range(w):
                    idx = y * w + x
                    off = offsets[x if vertical else y]
                    out[c * plane_size + idx] = float(min(65535, int(plane[idx]) + off))
        return (shape, bitpix), src_hdr, out

    def np_f32(x):
        return struct.unpack(">f", struct.pack(">f", x))[0]

    cand_horiz = compare(evaluate(False), candidate)
    ref_vert = compare(evaluate(True), reference)
    return {
        "pass": cand_horiz["pass"] and ref_vert["pass"],
        "candidate_horizontal_exact": cand_horiz["pass"] and cand_horiz["different_pixels"] == 0,
        "reference_vertical_exact": ref_vert["pass"] and ref_vert["different_pixels"] == 0,
        "candidate_vs_horizontal": cand_horiz,
        "reference_vs_vertical": ref_vert,
    }


CFA_METADATA_KEYS = ("BITPIX", "NAXIS", "NAXIS1", "NAXIS2", "XPIXSZ", "YPIXSZ", "XBINNING",
                     "YBINNING", "FILTER", "OBJECT", "BAYERPAT", "XBAYROFF", "YBAYROFF", "ROWORDER")


SEQCFA_LOG = re.compile(
    r"^log: (?:Saving FITS: file [^,]+, \d+ layer\(s\), \d+x\d+ pixels|"
    r"Filter Pattern: [A-Z]{4}|No Bayer pattern found in the header file\.)$")


def produced_cfa(name):
    """Drop the sequence frames the fixture itself wrote from the product list."""
    return not any(name.startswith(case[0] + "_cfa_") for case in extra.SEQCFA_CASES)


def cfa_products(directory, take=lambda name: True):
    return sorted(path.name for path in directory.glob('*.fit') if take(path.name))


def cfa_comparison(old, new, candidate, reference, prefix, label="cfa",
                   log_filter=None, take=None):
    """Compare every product of `split_cfa`, `extract_*` and `grey_flat`.

    Sequence processing runs the image hooks on several threads upstream, so the
    interleaving of its log lines is not defined.  `log_filter` keeps only the
    deterministic emission points (the `Saving FITS`/`Filter Pattern` lines) and
    compares them as a multiset instead of a sequence.
    """
    candidate_run = stats_invocation(candidate, new, "stack.ssf")
    reference_run = stats_invocation(reference, old, "stack.ssf", reference=True, prefix=prefix)
    directories = [str(new.resolve()), str(old.resolve())]
    if prefix:
        directories += [wsl_path(prefix, new.resolve()), wsl_path(prefix, old.resolve())]
    reference_lines = normalised_log(reference_run.stdout, directories)
    candidate_lines = normalised_log(candidate_run.stdout, directories)
    if log_filter is not None:
        reference_lines = sorted(line for line in reference_lines if log_filter.match(line))
        candidate_lines = sorted(line for line in candidate_lines if log_filter.match(line))
    take = take or (lambda name: True)
    old_names, new_names = cfa_products(old, take), cfa_products(new, take)
    result = {
        label + "-log": {"pass": reference_lines == candidate_lines
                    and reference_run.returncode == candidate_run.returncode == 0,
                    "exit_code": [reference_run.returncode, candidate_run.returncode],
                    "reference": reference_lines, "candidate": candidate_lines},
        label + "-files": {"pass": old_names == new_names,
                      "reference": old_names, "candidate": new_names},
    }
    for name in sorted(set(old_names) & set(new_names)):
        reference_image = read_fit(old / name)
        candidate_image = read_fit(new / name)
        layout = [reference_image[0], candidate_image[0]]
        if reference_image[0] == candidate_image[0]:
            # `grey_flat` on a flat whose centre third holds no CFA quartet
            # divides by a zero count upstream, so both sides hold NaN there.
            different = sum(a != b and not (math.isnan(a) and math.isnan(b))
                            for a, b in zip(reference_image[2], candidate_image[2]))
        else:
            different = None
        metadata = {key: [reference_image[1].get(key), candidate_image[1].get(key)]
                    for key in CFA_METADATA_KEYS
                    if reference_image[1].get(key) != candidate_image[1].get(key)}
        result[name] = {"pass": layout[0] == layout[1] and different == 0 and not metadata,
                        "layout": layout, "different_pixels": different,
                        "metadata_differences": metadata}
    return result


def cfa_candidate(directory, candidate):
    return {"cfa-log": {"candidate": stats_invocation(candidate, directory, "stack.ssf").stdout},
            "cfa-files": {"candidate": cfa_products(directory)}}


SAVE_BYTE_FORMATS = ('.bmp', '.pgm', '.ppm')
SAVE_FORMATS = SAVE_BYTE_FORMATS + ('.png', '.jpg', '.tif')


def save_products(directory):
    return sorted(path.name for path in directory.iterdir()
                  if path.is_file() and path.suffix.lower() in SAVE_FORMATS)


def decode_png_jpeg(path):
    from PIL import Image

    with Image.open(path) as image:
        image.load()
        return {'mode': image.mode, 'size': list(image.size), 'samples': list(image.tobytes())}


TIFF_CODES = {1: 'B', 2: 'c', 3: 'H', 4: 'I', 5: 'I', 6: 'b', 7: 'B', 8: 'h', 9: 'i', 10: 'i', 11: 'f', 12: 'd'}


def read_tiff(path):
    """Minimal baseline TIFF reader: enough for savetif output, no compression."""
    data = path.read_bytes()
    order = {'II': '<', 'MM': '>'}[data[:2].decode('ascii')]
    magic, ifd = struct.unpack_from(order + 'HI', data, 2)
    if magic != 42:
        raise ValueError(f'{path.name}: not a baseline TIFF')
    count = struct.unpack_from(order + 'H', data, ifd)[0]
    tags = {}
    for index in range(count):
        tag, kind, number, value = struct.unpack_from(order + 'HHII', data, ifd + 2 + 12 * index)
        size = struct.calcsize(TIFF_CODES[kind]) * number
        if size <= 4:
            raw = struct.pack(order + 'I', value)[:size]
        else:
            raw = data[value:value + size]
        tags[tag] = struct.unpack(f'{order}{number}{TIFF_CODES[kind]}', raw)
    width, height = tags[256][0], tags[257][0]
    samples_per_pixel = tags.get(277, (1,))[0]
    bits = tags[258]
    sample_format = tags.get(339, (1,))[0]
    compression = tags.get(259, (1,))[0]
    if compression != 1:
        raise ValueError(f'{path.name}: compressed TIFF is not compared')
    codes = {1: 'B' if bits[0] == 8 else 'H', 3: 'f'}[sample_format]
    total = width * height * samples_per_pixel
    pixels = []
    for offset, length in zip(tags[273], tags[279]):
        chunk = data[offset:offset + length]
        step = struct.calcsize(codes)
        pixels.extend(struct.unpack(f'{order}{len(chunk) // step}{codes}', chunk))
    return {'size': [width, height], 'samples_per_pixel': samples_per_pixel,
            'bits': list(bits), 'sample_format': sample_format,
            'photometric': tags.get(262, (1,))[0], 'planar': tags.get(284, (1,))[0],
            'samples': pixels[:total]}


def save_comparison(old, new, candidate, reference, prefix):
    """Compare exported BMP, NetPBM, PNG, JPEG and TIFF files."""
    candidate_run = stats_invocation(candidate, new, 'stack.ssf')
    reference_run = stats_invocation(reference, old, 'stack.ssf', reference=True, prefix=prefix)
    directories = [str(new.resolve()), str(old.resolve())]
    if prefix:
        directories += [wsl_path(prefix, new.resolve()), wsl_path(prefix, old.resolve())]
    reference_lines = normalised_log(reference_run.stdout, directories)
    candidate_lines = normalised_log(candidate_run.stdout, directories)
    old_names, new_names = save_products(old), save_products(new)
    result = {
        'save-log': {'pass': reference_lines == candidate_lines
                     and reference_run.returncode == candidate_run.returncode == 0,
                     'exit_code': [reference_run.returncode, candidate_run.returncode],
                     'reference': reference_lines, 'candidate': candidate_lines},
        'save-files': {'pass': old_names == new_names,
                       'reference': old_names, 'candidate': new_names},
    }
    for name in sorted(set(old_names) & set(new_names)):
        reference_path, candidate_path = old / name, new / name
        if reference_path.suffix.lower() in SAVE_BYTE_FORMATS:
            source, other = reference_path.read_bytes(), candidate_path.read_bytes()
            result[name] = {'pass': source == other,
                            'reference_sha256': hashlib.sha256(source).hexdigest(),
                            'candidate_sha256': hashlib.sha256(other).hexdigest(),
                            'lengths': [len(source), len(other)]}
        elif reference_path.suffix.lower() == '.tif':
            # libtiff emits its own IFD layout, so TIFF is compared through an
            # independent reader that keeps bits, sample format and photometric.
            source, other = read_tiff(reference_path), read_tiff(candidate_path)
            result[name] = {'pass': source == other, 'reference': source, 'candidate': other}
        else:
            # libpng/zlib and libjpeg-turbo emit container bytes that depend on
            # their own version, so those formats are compared on decoded pixels.
            source, other = decode_png_jpeg(reference_path), decode_png_jpeg(candidate_path)
            result[name] = {'pass': source == other, 'reference': source, 'candidate': other}
    return result


def save_candidate(directory, candidate):
    return {'save-log': {'candidate': stats_invocation(candidate, directory, 'stack.ssf').stdout},
            'save-files': {'candidate': save_products(directory)}}


def family_products(directory, sources):
    """Every product of a single-image family run, sources excluded."""
    return sorted(path.relative_to(directory).as_posix() for path in directory.rglob('*.fit')
                  if path.name not in sources)


def family_comparison(old, new, candidate, reference, prefix, sources, log_key, files_key):
    """Compare a single-image command family: log, file set, then samples."""
    candidate_run = stats_invocation(candidate, new, 'stack.ssf')
    reference_run = stats_invocation(reference, old, 'stack.ssf', reference=True, prefix=prefix)
    directories = [str(new.resolve()), str(old.resolve())]
    if prefix:
        directories += [wsl_path(prefix, new.resolve()), wsl_path(prefix, old.resolve())]
    reference_lines = normalised_log(reference_run.stdout, directories)
    candidate_lines = normalised_log(candidate_run.stdout, directories)
    old_names, new_names = family_products(old, sources), family_products(new, sources)
    result = {
        log_key: {'pass': reference_lines == candidate_lines
                  and reference_run.returncode == candidate_run.returncode == 0,
                  'exit_code': [reference_run.returncode, candidate_run.returncode],
                  'reference': reference_lines, 'candidate': candidate_lines},
        files_key: {'pass': old_names == new_names,
                    'reference': old_names, 'candidate': new_names},
    }
    for name in sorted(set(old_names) & set(new_names)):
        result[name] = compare(read_fit(old / name), read_fit(new / name))
    return result


def family_candidate(directory, candidate, sources, log_key, files_key):
    return {log_key: {'candidate': stats_invocation(candidate, directory, 'stack.ssf').stdout},
            files_key: {'candidate': family_products(directory, sources)}}


WAVELET_SOURCES = ('mono16.fit', 'rgb16.fit', 'float32.fit')


def wavelet_comparison(old, new, candidate, reference, prefix):
    """Compare the `wavelet`/`extract`/`wrecons` products sample by sample."""
    return family_comparison(old, new, candidate, reference, prefix, WAVELET_SOURCES,
                             'wavelet-log', 'wavelet-files')


def wavelet_candidate(directory, candidate):
    return family_candidate(directory, candidate, WAVELET_SOURCES, 'wavelet-log', 'wavelet-files')


SATU_SOURCES = tuple(f'{name}.fit' for name, _, _ in extra.SATU_CASES)


def satu_comparison(old, new, candidate, reference, prefix):
    """Compare the `satu` products sample by sample."""
    return family_comparison(old, new, candidate, reference, prefix, SATU_SOURCES,
                             'satu-log', 'satu-files')


def satu_candidate(directory, candidate):
    return family_candidate(directory, candidate, SATU_SOURCES, 'satu-log', 'satu-files')


GAUSS_SOURCES = tuple(f'{name}.fit' for name, _, _ in extra.GAUSS_CASES)


def gauss_comparison(old, new, candidate, reference, prefix):
    """Compare the `gauss`/`unsharp` products sample by sample."""
    return family_comparison(old, new, candidate, reference, prefix, GAUSS_SOURCES,
                             'gauss-log', 'gauss-files')


def gauss_candidate(directory, candidate):
    return family_candidate(directory, candidate, GAUSS_SOURCES, 'gauss-log', 'gauss-files')


TIMING = re.compile(r"^(log: )?(Execution time|Total execution time): .*$")
EPOCH = re.compile(r"^[0-9]{9,11}: running command ")
SUPPORTED = "log: Supported file types: "


def normalised_log(text, directories):
    """Drop the oracle-only, timing and absolute-path noise from a log stream."""
    lines = []
    for line in text.replace("\r\n", "\n").split("\n"):
        if not line:
            continue
        if EPOCH.match(line) or TIMING.match(line) or line == "Script thread exiting":
            continue
        for directory in directories:
            line = line.replace(directory, "<dir>")
        line = line.replace("\\", "/")
        if line.startswith(SUPPORTED):
            line = SUPPORTED + "<supported>"
        lines.append(line)
    return lines


def stats_invocation(exe, directory, script, reference=False, prefix=None):
    args, env = isolated_invocation(exe, directory, prefix)
    sep = "/" if prefix else os.sep
    where = wsl_path(prefix, directory) if prefix else str(directory)
    if (directory / "fixture.conf").is_file():
        args += ["-i", where + sep + "fixture.conf"]
        env["OMP_NUM_THREADS"] = "1"
    # Both sides read a private, empty configuration directory, so the default
    # `writeinitfile()` values are used and no `Loading init file` line differs.
    args += ["-d", where, "-s", where + sep + script]
    result = subprocess.run(args, cwd=directory, env=env, capture_output=True, text=True,
                            encoding="utf-8", errors="replace", timeout=300)
    return result


def stats_histograms(directory):
    return {path.name: hashlib.sha256(path.read_bytes()).hexdigest()
            for path in sorted(directory.glob("histo_*.dat"))}


def stats_candidate(directory, candidate):
    candidate_run = stats_invocation(candidate, directory, "stack.ssf")
    return {"stats-log": {"candidate": candidate_run.stdout},
            "histograms": {"candidate": stats_histograms(directory)}}


def stats_comparison(old, new, candidate, reference, prefix):
    """Compare the `stat` command family: log streams plus `histo` data files."""
    candidate_run = stats_invocation(candidate, new, "stack.ssf")
    reference_run = stats_invocation(reference, old, "stack.ssf", reference=True, prefix=prefix)
    directories = [str(new.resolve()), str(old.resolve())]
    if prefix:
        directories += [wsl_path(prefix, new.resolve()), wsl_path(prefix, old.resolve())]
    reference_lines = normalised_log(reference_run.stdout, directories)
    candidate_lines = normalised_log(candidate_run.stdout, directories)
    histograms = stats_histograms(old) == stats_histograms(new)
    result = {
        "stats-log": {"pass": reference_lines == candidate_lines
                      and reference_run.returncode == candidate_run.returncode == 0,
                      "exit_code": [reference_run.returncode, candidate_run.returncode],
                      "reference": reference_lines, "candidate": candidate_lines},
        "histograms": {"pass": histograms,
                       "reference": stats_histograms(old), "candidate": stats_histograms(new)},
    }
    reference_byte8 = stats_invocation(reference, old, "byte8.ssf", reference=True, prefix=prefix)
    candidate_byte8 = stats_invocation(candidate, new, "byte8.ssf")
    data = new / "histo_bw.dat"
    lines = data.read_text(encoding="utf-8").splitlines() if data.is_file() else []
    # `histo` aborts the pinned build on 8-bit images (256-bin GSL histogram read
    # up to bin 65535). Rust keeps the documented 65536-line output and zero-fills
    # the undefined tail; `wsl.exe --exec` reports SIGABRT as 134, a native run as -6.
    result["histo-byte8"] = {
        "pass": False,
        "reference_exit": reference_byte8.returncode,
        "candidate_exit": candidate_byte8.returncode,
        "candidate_lines": len(lines),
        "candidate_tail": lines[-1] if lines else None,
        "documented_output": (candidate_byte8.returncode == 0 and len(lines) == 65536
                              and bool(lines) and lines[-1].startswith("65535 0")),
        "approved_deviation": "histo-byte8-upstream-gsl-abort",
    }
    return result


def camera_codec_digest(candidate):
    module = candidate.with_name("siril-camera-codecs-v1.dll")
    return hashlib.sha256(module.read_bytes()).hexdigest() if module.is_file() else None


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--candidate", required=True, type=Path)
    parser.add_argument("--suite", choices=("cli", "stack", "calibration", "demosaic", "stats", "seqstat", "seqcrop", "background", "subsky", "seqsubsky", "cfa", "wavelet", "satu", "gauss", "dark", "geometry", "pixel", "denoise", "registration", "formats", "save", "seqcfa", "cosmetic", "sequence", "advanced", "rl", "clahe", "rgradient", "fft", "tone", "ddp", "linear_match", "seqmtf", "camera", "shipped", "all"), default="stack")
    parser.add_argument("--upstream", type=Path, help="pinned Git checkout for unmodified shipped scripts")
    parser.add_argument("--camera-fixtures", type=Path, help="directory with hash-pinned RAW/HEIF camera fixtures")
    parser.add_argument("--group", action="append", help="run only the named group(s) in the selected suite")
    mode = parser.add_mutually_exclusive_group(required=True)
    mode.add_argument("--reference", type=Path, help=f"upstream siril-cli reporting {BASELINE}")
    mode.add_argument("--candidate-only", action="store_true", help="smoke test only; reports no parity pass")
    mode.add_argument("--reference-wsl", nargs=2, metavar=("DISTRO", "EXE"),
                      help="Linux test oracle in a named WSL distribution")
    args = parser.parse_args()
    candidate = args.candidate.resolve(strict=True)
    suites = list(suites_for(args.suite))
    if args.group:
        missing = set(args.group) - {suite[0] for suite in suites}
        if missing:
            parser.error(f"unrecognized groups for --suite {args.suite}: {sorted(missing)}")
        suites = [suite for suite in suites if suite[0] in args.group]
    if not args.upstream and (args.suite == "shipped" or
                              (args.group and any(suite[1] is extra.shipped_fixture for suite in suites))):
        parser.error("--suite shipped requires --upstream")
    if args.upstream and subprocess.check_output(['git', 'rev-parse', 'HEAD'], cwd=args.upstream,
                                                text=True).strip() != REVISION:
        parser.error(f"--upstream must be at {REVISION}")
    if not args.camera_fixtures and (args.suite == "camera" or
                                    (args.group and any(suite[1] is extra.camera_fixture for suite in suites))):
        parser.error("--suite camera requires --camera-fixtures")
    reference = args.reference.resolve(strict=True) if args.reference else None
    prefix = None
    if args.reference_wsl:
        distro, reference = args.reference_wsl
        prefix = ["wsl.exe", "-d", distro, "--exec"]
    provenance = None
    candidate_digest = hashlib.sha256(candidate.read_bytes()).hexdigest()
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
        if digest == candidate_digest:
            parser.error("the reference and candidate are the same executable")
        provenance = {"reported_version": version.strip(), "sha256": digest,
                      "execution": "wsl" if prefix else "native"}
    report = {"reference": provenance, "mode": "comparison" if reference else "candidate smoke",
              "candidate_sha256": candidate_digest,
              "camera_codec_sha256": camera_codec_digest(candidate),
              "harness_sha256": hashlib.sha256(Path(__file__).read_bytes()).hexdigest(),
              "fixture_sha256": hashlib.sha256(Path(extra.__file__).read_bytes()).hexdigest(),
              "cases": {}, "shipped_stages": {}}
    session_adapter = None
    if any(generate is extra.ddp_fixture for _, generate, _, _ in suites):
        if not reference:
            parser.error("DDP is verified against the real native GUI; use a reference, not candidate-only")
        session_adapter = build_session_adapter(candidate)
        report["candidate_session_basename"] = session_adapter.name
        report["candidate_session_sha256"] = hashlib.sha256(session_adapter.read_bytes()).hexdigest()
        report["session_harness_sha256"] = hashlib.sha256(Path(__file__).with_name("parity_session.rs").read_bytes()).hexdigest()
        report["console_harness_sha256"] = hashlib.sha256(Path(__file__).with_name("parity_console.py").read_bytes()).hexdigest()
    with tempfile.TemporaryDirectory(prefix="siril-parity-") as tmp:
        for label, generate, fixture_args, cases in suites:
            script = fixture_args[0] if generate is extra.shipped_fixture else None
            if script:
                if not args.upstream:
                    continue
                fixture_args = (*fixture_args, args.upstream, write_fit)
            if generate is extra.camera_fixture:
                if not args.camera_fixtures:
                    continue
                fixture_args = (*fixture_args, args.camera_fixtures)
            group = report["cases"][label] = {}
            new = Path(tmp) / (label + "-candidate")
            new.mkdir()
            if generate in (error_fixture, toning_error_fixture):
                error = COMMAND_ERRORS[fixture_args[0]][1]
            elif generate is extra.seqcfa_error_fixture:
                error = "Siril cannot split CFA channel"
            else:
                error = None
            keep_failure = label.startswith(("format-", "camera-"))
            try:
                generate(new, *fixture_args)
                if generate is extra.seqcrop_fixture:
                    old = Path(tmp) / (label + "-reference")
                    old.mkdir()
                    reference_args = ((*fixture_args[:3], 'wcs-sparse-cd-shadow', fixture_args[4])
                                      if fixture_args[3] == 'wcs-sparse-cd' else fixture_args)
                    generate(old, *reference_args)
                    group.update(seqcrop_comparison(old, new, candidate, reference, prefix, fixture_args))
                    continue
                if generate is extra.background_fixture:
                    old = Path(tmp) / (label + "-reference")
                    old.mkdir()
                    generate(old, *fixture_args)
                    group.update(background_comparison(old, new, candidate, reference, prefix, fixture_args))
                    continue
                if generate is extra.seqstat_fixture:
                    selection = fixture_args[3]
                    old = Path(tmp) / (label + "-reference")
                    old.mkdir()
                    reference_args = (*fixture_args[:3], 'all', fixture_args[4]) if selection == 'sparse' else fixture_args
                    generate(old, *reference_args)
                    group.update(seqstat_comparison(old, new, candidate, reference, prefix, selection, cases))
                    continue
                if generate is extra.ddp_fixture:
                    old = Path(tmp) / (label + "-reference")
                    old.mkdir()
                    generate(old, *fixture_args)
                    results, native_gui = ddp_core_comparison(
                        old, new, candidate, reference, prefix, session_adapter, cases)
                    group.update(results)
                    report["ddp_reference"] = native_gui
                    continue
                if generate is cli_fixture:
                    name = fixture_args[0]
                    candidate_run = cli_run(candidate, new, name)
                    if reference:
                        old = Path(tmp) / (label + "-reference")
                        old.mkdir()
                        generate(old, *fixture_args)
                        group[name] = cli_compare(name, old, new, cli_run(reference, old, name, prefix), candidate_run)
                    else:
                        group[name] = {"candidate": candidate_run}
                    continue
                if generate is extra.cfa_fixture:
                    old = Path(tmp) / (label + "-reference")
                    old.mkdir()
                    generate(old, *fixture_args)
                    if reference:
                        group.update(cfa_comparison(old, new, candidate, reference, prefix))
                    else:
                        group.update(cfa_candidate(new, candidate))
                    continue
                if generate is extra.save_fixture:
                    old = Path(tmp) / (label + "-reference")
                    old.mkdir()
                    generate(old, *fixture_args)
                    if reference:
                        group.update(save_comparison(old, new, candidate, reference, prefix))
                    else:
                        group.update(save_candidate(new, candidate))
                    continue
                if generate is extra.seqcfa_fixture:
                    old = Path(tmp) / (label + "-reference")
                    old.mkdir()
                    generate(old, *fixture_args)
                    group.update(cfa_comparison(old, new, candidate, reference, prefix, label="seqcfa",
                                                log_filter=SEQCFA_LOG, take=produced_cfa))
                    continue
                if generate is extra.wavelet_fixture:
                    old = Path(tmp) / (label + "-reference")
                    old.mkdir()
                    generate(old, *fixture_args)
                    if reference:
                        group.update(wavelet_comparison(old, new, candidate, reference, prefix))
                    else:
                        group.update(wavelet_candidate(new, candidate))
                    continue
                if generate is extra.satu_fixture:
                    old = Path(tmp) / (label + "-reference")
                    old.mkdir()
                    generate(old, *fixture_args)
                    if reference:
                        group.update(satu_comparison(old, new, candidate, reference, prefix))
                    else:
                        group.update(satu_candidate(new, candidate))
                    continue
                if generate is extra.gauss_fixture:
                    old = Path(tmp) / (label + "-reference")
                    old.mkdir()
                    generate(old, *fixture_args)
                    if reference:
                        group.update(gauss_comparison(old, new, candidate, reference, prefix))
                    else:
                        group.update(gauss_candidate(new, candidate))
                    continue
                if generate is extra.stats_fixture:
                    old = Path(tmp) / (label + "-reference")
                    old.mkdir()
                    generate(old, *fixture_args)
                    if reference:
                        group.update(stats_comparison(old, new, candidate, reference, prefix))
                    else:
                        group.update(stats_candidate(new, candidate))
                    continue
                candidate_run = run(candidate, new, cases, expected_error=error,
                                    keep_failure=keep_failure, shipped=bool(script))
                if reference:
                    old = Path(tmp) / (label + "-reference")
                    old.mkdir()
                    generate(old, *fixture_args)
                    reference_run = run(reference, old, cases, reference=True, prefix=prefix, expected_error=error,
                                        keep_failure=keep_failure, shipped=bool(script))
                    if script:
                        group.update(shipped_comparison(script, cases, reference_run, candidate_run, old, new))
                        report['shipped_stages'][script] = {
                            name: shipped_fits(name, old, new) for name in extra.osc_stages(script)
                        }
                        continue
                    if keep_failure and (candidate_run['exit_code'] or reference_run['exit_code'] or
                                         candidate_run['outputs'] != list(cases) or reference_run['outputs'] != list(cases)):
                        for name in cases:
                            group[name] = {"pass": False, "reference": reference_run, "candidate": candidate_run}
                        continue
                    # Compare a second independent PNM reference run: this
                    # detects nondeterministic pixels on the pinned loader.
                    repeat = None
                    if label in ("format-pgm", "format-ppm"):
                        repeat = read_fit(old / "imported.fit")
                        (old / "imported.fit").unlink()
                        run(reference, old, cases, reference=True, prefix=prefix)
                    if error:
                        group[cases[0]] = {"pass": reference_run == candidate_run and reference_run == {
                            "exit_code": 1, "diagnostic": True, "no_output": True},
                            "reference": reference_run, "candidate": candidate_run}
                    else:
                        for name in cases:
                            try:
                                if name.endswith(".lst"):
                                    expected = (old / name).read_bytes()
                                    actual = (new / name).read_bytes()
                                    group[name] = {"pass": expected == actual,
                                                   "reference_bytes": len(expected), "candidate_bytes": len(actual)}
                                    continue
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
                                    reference_image = read_fit(ref_file, data)
                                    candidate_image = read_fit(new / (name + ".fit"))
                                    result = compare(reference_image, candidate_image)
                                    if generate is extra.fft_fixture:
                                        reference_header, candidate_header = reference_image[1], candidate_image[1]
                                        differences = result.setdefault("metadata_differences", {})
                                        for key in ("DFTTYPE", "DFTORD", "DFTNORM0", "DFTNORM1", "DFTNORM2"):
                                            left, right = reference_header.get(key), candidate_header.get(key)
                                            equal = left == right
                                            if not equal and key.startswith("DFTNORM") and left is not None and right is not None:
                                                equal = math.isclose(float(left), float(right), rel_tol=1e-7, abs_tol=1e-7)
                                            if not equal:
                                                differences[key] = [left, right]
                                        result["pass"] &= not differences
                                    if generate is extra.linear_match_fixture and fixture_args[2] and "_shadow_" not in name:
                                        result["linear_match_rgb_check"] = linear_rgb_check(old, new, name)
                                    if generate is xtrans_demosaic_fixture:
                                        result["differences_by_border_distance"] = xtrans_fringe_diagnostic(
                                            reference_image, candidate_image)
                                    if generate in (demosaic_fixture, fix_xtrans_fixture, xtrans_demosaic_fixture):
                                        for key in ("BAYERPAT", "XBAYROFF", "YBAYROFF", "ROWORDER"):
                                            a, b = reference_image[1].get(key), candidate_image[1].get(key)
                                            if a != b:
                                                result["metadata_differences"][key] = [a, b]
                                        result["pass"] &= not result["metadata_differences"]
                                    if generate is extra.pic_fixture and result["pass"]:
                                        for key in ("XBINNING", "YBINNING", "DATE-OBS", "ROWORDER"):
                                            a, b = reference_image[1].get(key), candidate_image[1].get(key)
                                            if a != b:
                                                result["metadata_differences"][key] = [a, b]
                                        result["pass"] = not result["metadata_differences"]
                                    if generate is extra.camera_fixture and result["pass"]:
                                        for key in ("BAYERPAT", "INSTRUME", "ROWORDER", "XBINNING", "YBINNING",
                                                    "ISOSPEED", "XPIXSZ", "YPIXSZ", "APERTURE", "FOCALLEN"):
                                            a, b = reference_image[1].get(key), candidate_image[1].get(key)
                                            if a is not None and b is not None and key not in ("BAYERPAT", "INSTRUME", "ROWORDER"):
                                                if math.isclose(float(a), float(b), rel_tol=1e-7, abs_tol=0):
                                                    continue
                                            if a != b:
                                                result["metadata_differences"][key] = [a, b]
                                        result["pass"] = not result["metadata_differences"]
                                    if repeat is not None:
                                        self_check = compare(repeat, reference_image)
                                        result["reference_repeat"] = self_check
                                        result["pass"] &= self_check["pass"]
                                        result["candidate_source_check"] = netpbm_source_check(
                                            new / ("source." + fixture_args[0]), candidate_image)
                                    if generate is denoise_fixture and name in ("bands", "bands_full") and not result["pass"] and fixture_args[0] > 0:
                                        result["fixbanding_rotation_check"] = fixbanding_rotation_check(
                                            read_fit(new / "source.fit"), DENOISE_COMMANDS[name],
                                            reference_image, candidate_image)
                                    group[name] = result
                            except (OSError, ValueError, struct.error) as fault:
                                group[name] = {"pass": False, "error": str(fault)}
                elif script:
                    runtime = shipped_runtime(candidate_run, extra.SHIPPED_EXPECTED_FAILURE.get(script),
                                              [name for name in cases if not name.startswith('process/')])
                    for name in cases:
                        if runtime['pass'] and output_present(new, name):
                            group[name] = {'opened': True, 'layout': read_fit(new / (name + '.fit'))[0]}
                        else:
                            group[name] = {'pass': False, 'runtime': runtime,
                                           'output_present': output_present(new, name)}
                elif error:
                    group[cases[0]] = candidate_run
                elif keep_failure and (candidate_run['exit_code'] or candidate_run['outputs'] != list(cases)):
                    group.update({name: {"pass": False, "candidate": candidate_run} for name in cases})
                else:
                    for name in cases:
                        if name.endswith(".lst"):
                            group[name] = {"opened": True, "bytes": (new / name).stat().st_size}
                            continue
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
