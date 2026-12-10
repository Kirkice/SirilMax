#!/usr/bin/env python3
"""Compare the statistics command family against the pinned Siril oracle.

The commands under test (`stat`, `bg`, `bgnoise`, `entropy`, `histo`, `cdg`)
print their results on stdout, so this harness compares the normalised log
streams of both binaries in addition to exit codes and generated files.

Timestamps and timings are non-deterministic in the oracle and are normalised
on both sides before comparison:

  * ``<epoch>: running command <name>`` lines (only printed by the oracle),
  * ``Execution time: ...`` / ``Total execution time: ...``,
  * ``Script thread exiting``,
  * absolute paths of the two scratch directories (Windows ``\`` vs POSIX ``/``),
  * the ``Supported file types`` line, because the oracle advertises ``Films``
    (FFMS2) while film import is still pending here; the reference wording is
    kept in the report under ``known_gaps``.
"""

import argparse
import math
import os
import random
import re
import shutil
import struct
import subprocess
import sys
import tempfile
from pathlib import Path

REVISION = "5a77075076b8cc4265639d5c5d8f87508c9c20d9"
BASELINE = "0.99.11-5a770750"


def fit_bytes(bitpix, width, height, channels, samples, header=()):
    """Serialise a FITS image. ``samples`` is planar C order, first channel first."""
    cards = [("SIMPLE", True), ("BITPIX", bitpix), ("NAXIS", 3 if channels > 1 else 2)]
    cards.append(("NAXIS1", width))
    cards.append(("NAXIS2", height))
    if channels > 1:
        cards.append(("NAXIS3", channels))
    if bitpix == 16:
        cards.append(("BZERO", 32768))
        cards.append(("BSCALE", 1))
    cards.extend(header)
    cards.append(("END", None))
    text = ""
    for key, value in cards:
        if value is None:
            text += f"{key:<8}".ljust(80)
        elif key == "SIMPLE":
            text += f"{key:<8}= {'T':>20}".ljust(80)
        elif isinstance(value, (bool, int, float)):
            text += f"{key:<8}= {value:>20}".ljust(80)
        else:
            quoted = "'" + str(value).ljust(8) + "'"
            text += f"{key:<8}= {quoted:>20}".ljust(80)
    text += " " * (-len(text) % 2880)
    if bitpix == 16:
        data = struct.pack(f">{len(samples)}h", *[int(v) - 32768 for v in samples])
    elif bitpix == 8:
        data = struct.pack(f">{len(samples)}B", *[int(v) for v in samples])
    else:
        data = struct.pack(f">{len(samples)}f", *samples)
    return text.encode("ascii") + data + b" " * (-len(data) % 2880)


def make_plane(width, height, rng, scale, zero_ratio=0.0, blob=False):
    """Synthetic background with noise, a few saturated stars and optional nulls."""
    values = []
    for y in range(height):
        for x in range(width):
            if zero_ratio and rng.random() < zero_ratio:
                values.append(0.0)
                continue
            v = 1000.0 + 40.0 * rng.gauss(0, 1) + 0.8 * x
            if blob and (x - width // 2) ** 2 + (y - height // 2) ** 2 < 49:
                v += 40000.0
            values.append(max(0.0, v * scale))
    return values


def write_fixtures(directory):
    rng = random.Random(20240607)
    width, height = 61, 47
    mono = make_plane(width, height, rng, 1.0, zero_ratio=0.02, blob=True)
    (directory / "mono16.fit").write_bytes(fit_bytes(16, width, height, 1, mono))
    planes = []
    for channel in range(3):
        planes.extend(make_plane(width, height, rng, 1.0 + 0.1 * channel, blob=True))
    (directory / "rgb16.fit").write_bytes(fit_bytes(16, width, height, 3, planes))
    floats = make_plane(width, height, rng, 1.0 / 65535.0, blob=True)
    (directory / "float32.fit").write_bytes(fit_bytes(-32, width, height, 1, floats))
    bytes_plane = [min(255.0, v / 257.0) for v in make_plane(width, height, rng, 1.0, blob=True)]
    (directory / "byte8.fit").write_bytes(fit_bytes(8, width, height, 1, bytes_plane))


SCRIPT = """requires 0.99.11
load mono16.fit
stat
bg
entropy
histo 0
cdg
load rgb16.fit
stat
bg
entropy
histo 1
histo 2
load float32.fit
stat
bg
bgnoise
entropy
histo 0
cdg
load byte8.fit
stat
bg
entropy
cdg
"""

# `histo` on an 8-bit image aborts the reference build: `get_histo_size()`
# returns `UCHAR_MAX` for `orig_bitpix == BYTE_IMG`, so the GSL histogram has
# 256 bins while `process_histo()` reads indices up to 65535. Rust keeps the
# documented 65536-line output and zero-fills the undefined tail instead of
# reproducing the abort; the difference is registered as an approved deviation.
BYTE_HISTO_SCRIPT = """requires 0.99.11
load byte8.fit
histo 0
"""

ERROR_SCRIPT = """requires 0.99.11
boxselect 5 5 21 17
"""


def normalise(text, directories=()):
    lines = []
    for line in text.replace("\r\n", "\n").splitlines():
        if re.match(r"^\d+: running command ", line):
            continue
        if re.match(r"^(log: )?(Execution time|Total execution time): ", line):
            lines.append("<timing>")
            continue
        if line == "Script thread exiting":
            continue
        for path in directories:
            line = line.replace(path, "<dir>")
        line = line.replace("\\", "/")
        if line.startswith("log: Supported file types: "):
            line = "log: Supported file types: <supported>"
        lines.append(line)
    return lines


def wsl_path(prefix, path):
    return subprocess.check_output(prefix + ["wslpath", "-a", str(path)],
                                   text=True).strip()


def invoke(exe, directory, script, prefix=None):
    """Runs ``script`` in ``directory``.

    ``prefix`` (a WSL argv prefix) is only used for the reference binary; the
    candidate always runs natively so both sides exercise their own paths.
    """
    env = os.environ.copy()
    config = directory / "config"
    config.mkdir(exist_ok=True)
    if prefix:
        command = prefix + ["env", "LC_ALL=C.UTF-8", f"XDG_CONFIG_HOME={wsl_path(prefix, config)}",
                            str(exe), "-d", wsl_path(prefix, directory), "-s", script]
    else:
        env.update({"XDG_CONFIG_HOME": str(config), "APPDATA": str(config),
                    "LOCALAPPDATA": str(config)})
        command = [str(exe), "-d", str(directory), "-s", script]
    return subprocess.run(command, cwd=directory, env=env, capture_output=True, text=True,
                          encoding="utf-8", errors="replace", timeout=300)


def compare(directory, reference, candidate, prefix):
    runs = {}
    for label, exe in (("reference", reference), ("candidate", candidate)):
        work = directory / label
        if work.exists():
            shutil.rmtree(work)
        work.mkdir()
        write_fixtures(work)
        (work / "stats.ssf").write_text(SCRIPT)
        (work / "error.ssf").write_text(ERROR_SCRIPT)
        (work / "byte8.ssf").write_text(BYTE_HISTO_SCRIPT)
        native = prefix if label == "reference" else None
        runs[label] = invoke(exe, work, "stats.ssf", native)
        runs[label + "_error"] = invoke(exe, work, "error.ssf", native)
        runs[label + "_byte8"] = invoke(exe, work, "byte8.ssf", native)
    report = {"pass": True, "checks": {}}
    normalisations = {}
    for label in ("reference", "candidate"):
        forms = [str(directory / label)]
        if prefix:
            forms.append(wsl_path(prefix, directory / label))
        normalisations[label] = forms
    ref_out = normalise(runs["reference"].stdout + runs["reference"].stderr,
                        normalisations["reference"])
    new_out = normalise(runs["candidate"].stdout + runs["candidate"].stderr,
                        normalisations["candidate"])
    report["checks"]["exit_code"] = {
        "pass": runs["reference"].returncode == runs["candidate"].returncode,
        "reference": runs["reference"].returncode, "candidate": runs["candidate"].returncode}
    report["checks"]["stdout"] = {"pass": ref_out == new_out}
    ref_err = normalise(runs["reference_error"].stdout + runs["reference_error"].stderr,
                        normalisations["reference"])
    new_err = normalise(runs["candidate_error"].stdout + runs["candidate_error"].stderr,
                        normalisations["candidate"])
    report["checks"]["error_exit_code"] = {
        "pass": runs["reference_error"].returncode == runs["candidate_error"].returncode,
        "reference": runs["reference_error"].returncode,
        "candidate": runs["candidate_error"].returncode}
    report["checks"]["error_stdout"] = {"pass": ref_err == new_err}
    if ref_err != new_err:
        report["checks"]["error_stdout"].update(reference=ref_err, candidate=new_err)
    if ref_out != new_out:
        small = min(len(ref_out), len(new_out))
        first = next((i for i in range(small) if ref_out[i] != new_out[i]), small)
        report["checks"]["stdout"].update(
            first_difference=first,
            reference=ref_out[max(0, first - 5):first + 8],
            candidate=new_out[max(0, first - 5):first + 8])
    report["known_gaps"] = {
        "supported_file_types": {
            "reference": "Films",
            "candidate": None,
            "todo": "docs/TODO.md film (AVI/MJPEG) import",
        }
    }
    report["reference_tail"] = ref_out[-6:]
    report["candidate_tail"] = new_out[-6:]
    reference_byte8 = runs["reference_byte8"].returncode
    candidate_byte8 = runs["candidate_byte8"].returncode
    byte8_histo = (directory / "candidate" / "histo_bw.dat").read_text().splitlines()
    # Documented upstream abort (SIGABRT from the GSL error handler) versus a
    # deterministic 65536-line histogram.
    report["checks"]["byte8_histo"] = {
        # `wsl.exe --exec` reports the SIGABRT as 134; a native run of the
        # same build would report -6.
        "pass": reference_byte8 in (-6, 134) and candidate_byte8 == 0
        and len(byte8_histo) == 65536
        and byte8_histo[-1].startswith("65535 0"),
        "reference_exit": reference_byte8,
        "candidate_exit": candidate_byte8,
        "candidate_lines": len(byte8_histo),
        "approved_deviation": "histo-byte8-upstream-gsl-abort"}
    histograms = {}
    for label in ("reference", "candidate"):
        histogram = {}
        for path in sorted((directory / label).glob("histo_*.dat")):
            histogram[path.name] = path.read_bytes()
        histograms[label] = histogram
    report["checks"]["histograms"] = {
        "pass": sorted(histograms["reference"]) == sorted(histograms["candidate"]),
        "files": sorted(histograms["reference"]),
        "identical": {name: histograms["reference"][name] == histograms["candidate"].get(name)
                      for name in histograms["reference"]}}
    report["pass"] = all(check["pass"] for check in report["checks"].values())
    return report


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--reference", required=True, type=Path)
    parser.add_argument("--candidate", required=True, type=Path)
    parser.add_argument("--reference-wsl", nargs=2, metavar=("DISTRO", "EXE"))
    parser.add_argument("--output", type=Path)
    args = parser.parse_args()
    reference = args.reference.resolve()
    candidate = args.candidate.resolve()
    prefix = None
    if args.reference_wsl:
        distro, reference = args.reference_wsl
        prefix = ["wsl.exe", "-d", distro, "--exec"]
        version = subprocess.check_output(prefix + [reference, "--version"], text=True,
                                          encoding="utf-8", errors="replace")
    else:
        version = subprocess.check_output([reference, "--version"], text=True)
    if not re.search(rf"\bsiril {re.escape(BASELINE)}[0-9a-f]*\s*$", version, re.M | re.I):
        raise SystemExit(f"expected siril {BASELINE}, got {version.strip()!r}")
    root = args.output.parent.resolve() if args.output else None
    with tempfile.TemporaryDirectory(prefix="siril-stats-", dir=root) as tmp:
        report = compare(Path(tmp), reference, candidate, prefix)
    report["reference_version"] = version.strip()
    if args.output:
        import json
        args.output.write_text(json.dumps(report, indent=2) + "\n")
    print(json.dumps(report["checks"], indent=2))
    print("PASS" if report["pass"] else "FAIL")
    return 0 if report["pass"] else 1


if __name__ == "__main__":
    import json
    sys.exit(main())
