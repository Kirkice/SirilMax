#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-3.0-or-later
"""Capture startup/open-file GUI evidence. Cross-platform probe, not GUI parity."""

import argparse
import ctypes
from ctypes import wintypes
import hashlib
import json
from pathlib import Path
import struct
import subprocess
import time

from parity_stack import BASELINE, wsl_path, write_fit

X11_CAPTURE = r'''
set -eu
exe=$1
out=$2
mode=$3
cd "$out"
export XDG_CONFIG_HOME="$out/config-$mode" LC_ALL=C.UTF-8 GDK_BACKEND=x11 GSETTINGS_BACKEND=memory
unset WAYLAND_DISPLAY
if [ "$mode" = open ]; then
    "$exe" "$out/gui-source.fit" >"$mode-reference.log" 2>&1 &
else
    "$exe" >"$mode-reference.log" 2>&1 &
fi
app=$!
trap 'kill "$app" 2>/dev/null || true; wait "$app" 2>/dev/null || true' EXIT
for _ in $(seq 1 60); do
    id=$(xdotool search --onlyvisible --name '^Siril-0[.]99[.]11' 2>/dev/null | tail -1)
    [ -n "$id" ] && break
    sleep 0.25
done
[ -n "$id" ]
sleep 2
xdotool getwindowname "$id"
xwd -silent -id "$id" -out "$mode-reference.xwd"
'''


def win_capture(exe, argument, out, screen_fallback):
    from PIL import ImageGrab

    u = ctypes.WinDLL('user32', use_last_error=True)
    callback_type = ctypes.WINFUNCTYPE(wintypes.BOOL, wintypes.HWND, wintypes.LPARAM)
    u.EnumWindows.argtypes = (callback_type, wintypes.LPARAM)
    u.GetWindowThreadProcessId.argtypes = (wintypes.HWND, ctypes.POINTER(wintypes.DWORD))
    u.IsWindowVisible.argtypes = (wintypes.HWND,)
    u.GetWindowTextW.argtypes = (wintypes.HWND, wintypes.LPWSTR, ctypes.c_int)
    app = subprocess.Popen([str(exe), *([str(argument)] if argument else [])])
    try:
        found = []

        @callback_type
        def find(hwnd, _):
            pid = wintypes.DWORD()
            u.GetWindowThreadProcessId(hwnd, ctypes.byref(pid))
            if pid.value == app.pid and u.IsWindowVisible(hwnd):
                title = ctypes.create_unicode_buffer(512)
                u.GetWindowTextW(hwnd, title, len(title))
                if 'Siril Max' in title.value:
                    found.append((hwnd, title.value))
            return True

        for _ in range(60):
            u.EnumWindows(find, 0)
            if found and (argument is None or argument.name in found[-1][1]):
                break
            if app.poll() is not None:
                raise RuntimeError(f'desktop exited with {app.returncode}')
            time.sleep(.25)
        if not found:
            raise RuntimeError('desktop window was not visible')
        hwnd, title = found[-1]
        time.sleep(.75)
        screenshot = ImageGrab.grab(window=hwnd).convert('RGB')
        result = {'title': title, 'pixels': screenshot.size, 'image': out.name}
        if not screenshot.getbbox() and screen_fallback:
            u.GetForegroundWindow.restype = wintypes.HWND
            u.SetForegroundWindow.argtypes = (wintypes.HWND,)
            u.GetWindowRect.argtypes = (wintypes.HWND, ctypes.POINTER(wintypes.RECT))
            u.SetForegroundWindow(hwnd)
            time.sleep(.25)
            rect = wintypes.RECT()
            if u.GetForegroundWindow() == hwnd and u.GetWindowRect(hwnd, ctypes.byref(rect)):
                screenshot = ImageGrab.grab(bbox=(rect.left, rect.top, rect.right, rect.bottom),
                                            all_screens=True).convert('RGB')
                result['pixels'] = screenshot.size
        if not screenshot.getbbox():
            # Some GPU surfaces are not readable with PrintWindow. Report
            # window identity separately without claiming a screenshot.
            result.pop('image')
            result['screenshot'] = 'unavailable: PrintWindow returned a black surface'
            return result
        screenshot.save(out)
        return result
    finally:
        app.terminate()
        app.wait(timeout=10)


def xwd_to_png(xwd, png):
    from PIL import Image

    data = xwd.read_bytes()
    h = struct.unpack_from('>25I', data)
    header_size, version, fmt, depth, width, height, _, order = h[:8]
    bpp, pitch, visual, r, g, b, _, _, ncolors = h[11:20]
    if (version, fmt, depth, order, bpp, r, g, b) != (7, 2, 24, 0, 32, 0xff0000, 0xff00, 0xff):
        raise ValueError('expected a 24-bit true-colour Xvfb window dump')
    im = Image.frombytes('RGB', (width, height), data[header_size + 12 * ncolors:], 'raw', 'BGRX', pitch, 1)
    im.save(png)
    return im.size


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--candidate', type=Path, required=True)
    parser.add_argument('--reference-wsl', nargs=3, required=True, metavar=('DISTRO', 'GUI', 'CLI'))
    parser.add_argument('--out', type=Path, required=True, help='new evidence directory')
    parser.add_argument('--screen-fallback', action='store_true', help='allow foreground screen capture in an interactive session')
    args = parser.parse_args()
    distro, gui, cli = args.reference_wsl
    pre = ['wsl.exe', '-d', distro, '--exec']
    version = subprocess.check_output(pre + [cli, '--version'], text=True).strip()
    if version != f'siril {BASELINE}':
        parser.error(f'unexpected oracle version: {version}')
    out = args.out.resolve()
    out.mkdir(parents=True)
    source = out / 'gui-source.fit'
    width, height = 180, 140
    write_fit(source, [('SIMPLE', 'T'), ('BITPIX', '8'), ('NAXIS', '2'),
                       ('NAXIS1', str(width)), ('NAXIS2', str(height))],
              bytes(30 + (x // 3 + y // 2) % 140 for y in range(height) for x in range(width)))
    host = wsl_path(pre, out)
    result = {'mode': 'cross-platform diagnostic, not GUI acceptance',
              'reference_version': version,
              'reference_gui_sha256': subprocess.check_output(pre + ['sha256sum', gui], text=True).split()[0],
              'candidate_gui_sha256': hashlib.sha256(args.candidate.read_bytes()).hexdigest(),
              'fixture_sha256': hashlib.sha256(source.read_bytes()).hexdigest(), 'cases': {}}
    for mode in ('empty', 'open'):
        case = result['cases'][mode] = {}
        try:
            command = pre + ['xvfb-run', '-a', '-s', '-screen 0 1440x1000x24', 'bash', '-s', '--', gui, host, mode]
            title = subprocess.check_output(command, input=X11_CAPTURE.encode(), timeout=25).decode().strip()
            png = out / f'{mode}-reference.png'
            pixels = xwd_to_png(out / f'{mode}-reference.xwd', png)
            case['reference'] = {'title': title, 'pixels': pixels, 'image': png.name}
        except (OSError, RuntimeError, ValueError, subprocess.SubprocessError) as err:
            case['reference'] = {'error': str(err)}
        try:
            case['candidate'] = win_capture(args.candidate.resolve(), source if mode == 'open' else None,
                                            out / f'{mode}-candidate.png', args.screen_fallback)
        except (OSError, RuntimeError, ValueError, subprocess.SubprocessError) as err:
            case['candidate'] = {'error': str(err)}
    (out / 'report.json').write_text(json.dumps(result, indent=2, ensure_ascii=True) + '\n', encoding='utf-8')
    print(json.dumps(result, indent=2, ensure_ascii=True))
    return int(any('error' in side for case in result['cases'].values() for side in case.values()))


if __name__ == '__main__':
    raise SystemExit(main())
