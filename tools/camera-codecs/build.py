#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-3.0-or-later
"""Build the optional x64 Windows decoder DLL with native UCRT MinGW-w64.

Requires cmake, g++ and mingw32-make on PATH. No Siril source is used.
"""
import argparse
import hashlib
import io
from pathlib import Path
import shutil
import subprocess
import tarfile
import urllib.request

HERE = Path(__file__).resolve().parent
SOURCES = (
    ('LibRaw-0.20.2', 'LibRaw/LibRaw', '0.20.2', '02df7d403b34602b769bb38e5bf7d4258e075eeefbe980b6832e6e1491989d60'),
    ('libheif-1.11.0', 'strukturag/libheif', 'v1.11.0', '993c3320e179b8fdce983e3a7e96615af3830077be6b0ab28bfa25579df08d26'),
    ('libde265-1.0.11', 'strukturag/libde265', 'v1.0.11', '0bf84eb1896140d6b5f83cd3302fe03c478a5b8c391f26629b9882c509fc7d04'),
)
SAMPLES = (
    ('kodak.kdc', 'https://raw.githubusercontent.com/letmaik/rawpy/main/test/RAW_KODAK_DC50_%C3%A9.KDC',
     '37e290dbd0053f00e508d02a6b3a2a990432dad1eb74c40a52ca899f0f225ecc'),
    ('canon.cr2', 'https://raw.githubusercontent.com/letmaik/rawpy/main/test/M0054341_01_00005.cr2',
     'add8183e643d98d5b07479d50bf5591838451d43449fd3399e2f146cf19beb8d'),
)


def download(cache, url, digest):
    if cache.is_file():
        data = cache.read_bytes()
    else:
        with urllib.request.urlopen(url, timeout=60) as connection:
            data = connection.read(24 * 1024 * 1024 + 1)
    if hashlib.sha256(data).hexdigest() != digest:
        raise ValueError(f'hash mismatch for {url}')
    cache.write_bytes(data)
    return data


def build(out, jobs, exe_dir, samples):
    src = out / 'src'
    src.mkdir(parents=True, exist_ok=True)
    for name, project, tag, digest in SOURCES:
        archive = download(out / (name + '.tar.gz'), f'https://codeload.github.com/{project}/tar.gz/refs/tags/{tag}', digest)
        if not (src / name).exists():
            with tarfile.open(fileobj=io.BytesIO(archive)) as tar:
                members = tar.getmembers()
                for member in members:
                    path = Path(member.name)
                    if not (member.is_dir() or member.isfile()) or path.is_absolute() or '..' in path.parts or path.parts[0] != name:
                        raise ValueError(f'unexpected source archive member {member.name}')
                tar.extractall(src, members)
    raw, heif, de265 = [src / row[0] for row in SOURCES]
    b265, bh = out / 'build/de265-make', out / 'build/heif-make'
    def run(*args, cwd=None):
        subprocess.run([str(arg) for arg in args], cwd=cwd, check=True)
    def cmake(source, dest, *flags):
        run('cmake', '-G', 'MinGW Makefiles', '-S', source, '-B', dest, '-DCMAKE_BUILD_TYPE=Release',
            '-DBUILD_SHARED_LIBS=OFF', *flags)
        run('cmake', '--build', dest, '--parallel', jobs)
    cmake(de265, b265, '-DENABLE_DECODER=OFF', '-DENABLE_ENCODER=OFF', '-DENABLE_SDL=OFF')
    include = b265 / 'include/libde265'
    include.mkdir(parents=True, exist_ok=True)
    shutil.copyfile(de265 / 'libde265/de265.h', include / 'de265.h')
    shutil.copyfile(b265 / 'libde265/de265-version.h', include / 'de265-version.h')
    lib265 = b265 / 'libde265/libde265.a'
    cmake(heif, bh, '-DWITH_EXAMPLES=OFF', '-DWITH_X265=OFF', '-DWITH_AOM=OFF', '-DWITH_RAV1E=OFF',
          '-DWITH_DAV1D=OFF', f'-DLIBDE265_INCLUDE_DIR={include.parent}', f'-DLIBDE265_LIBRARY={lib265}',
          '-DCMAKE_CXX_FLAGS=-Wno-error=uninitialized -Wno-error=maybe-uninitialized -Wno-error=unused-but-set-variable -Wno-error=stringop-truncation -Wno-error=nonnull-compare -DLIBDE265_STATIC_BUILD')
    run('mingw32-make', '-f', 'Makefile.mingw', 'library', f'-j{jobs}', 'CFLAGS=-O2 -I. -DLIBRAW_NODLL', cwd=raw)
    dll = out / 'siril-camera-codecs-v1.dll'
    run('g++', '-std=c++11', '-O2', '-shared', '-static', '-static-libgcc', '-static-libstdc++',
        '-DLIBRAW_NODLL', '-DLIBHEIF_STATIC_BUILD', f'-I{raw}', f'-I{heif / "libheif"}', f'-I{bh}',
        HERE / 'bridge.cpp', raw / 'lib/libraw.a', bh / 'libheif/libheif.a', lib265, '-lws2_32', '-o', dll)
    if exe_dir:
        exe_dir.mkdir(parents=True, exist_ok=True)
        shutil.copyfile(dll, exe_dir / dll.name)
    if samples:
        samples.mkdir(parents=True, exist_ok=True)
        for name, url, digest in SAMPLES:
            download(samples / name, url, digest)
        shutil.copyfile(heif / 'examples/example.heic', samples / 'example.heic')
    print(dll, hashlib.sha256(dll.read_bytes()).hexdigest())


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--out', type=Path, required=True)
    parser.add_argument('--exe-dir', type=Path)
    parser.add_argument('--samples', type=Path)
    parser.add_argument('--jobs', type=int, default=4)
    args = parser.parse_args()
    build(args.out.resolve(), args.jobs, args.exe_dir, args.samples)
