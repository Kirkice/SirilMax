#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-3.0-or-later
"""Probe Windows GUI startup, file title, and close on a non-input desktop.

No screenshot, desktop switch, send-input, or normal-desktop fallback.
This is candidate smoke evidence, not GUI parity.
"""

import argparse
import ctypes as ct
from ctypes import wintypes as wt
import hashlib
import json
import os
from pathlib import Path
import subprocess
import tempfile
import time
import uuid

from parity_fixtures import ser_fixture
from parity_stack import write_fit


class StartupInfo(ct.Structure):
    _fields_ = [('cb', wt.DWORD), ('reserved', wt.LPWSTR), ('desktop', wt.LPWSTR),
                ('title', wt.LPWSTR), *[(name, wt.DWORD) for name in
                  ('x', 'y', 'x_size', 'y_size', 'x_count', 'y_count', 'fill', 'flags')],
                ('show', wt.WORD), ('reserved_size', wt.WORD), ('reserved_bytes', ct.c_void_p),
                ('stdin', wt.HANDLE), ('stdout', wt.HANDLE), ('stderr', wt.HANDLE)]


class ProcessInfo(ct.Structure):
    _fields_ = [('process', wt.HANDLE), ('thread', wt.HANDLE),
                ('pid', wt.DWORD), ('tid', wt.DWORD)]


class JobLimits(ct.Structure):
    _fields_ = [('process_time', ct.c_int64), ('job_time', ct.c_int64), ('flags', wt.DWORD),
                ('min_ws', ct.c_size_t), ('max_ws', ct.c_size_t), ('process_limit', wt.DWORD),
                ('affinity', ct.c_size_t), ('priority', wt.DWORD), ('scheduling', wt.DWORD),
                ('io_counters', ct.c_uint64 * 6), ('process_memory', ct.c_size_t),
                ('job_memory', ct.c_size_t), ('peak_process', ct.c_size_t), ('peak_job', ct.c_size_t)]


def require(ok):
    if not ok:
        raise ct.WinError(ct.get_last_error())
    return ok


class Win32:
    def __init__(self):
        user = ct.WinDLL('user32', use_last_error=True)
        kernel = ct.WinDLL('kernel32', use_last_error=True)
        self.wnd_callback = ct.WINFUNCTYPE(wt.BOOL, wt.HWND, wt.LPARAM)

        def bind(library, name, result, *args):
            proc = getattr(library, name)
            proc.restype, proc.argtypes = result, args
            setattr(self, name, proc)

        handle, dword, boolean, ptr = wt.HANDLE, wt.DWORD, wt.BOOL, ct.c_void_p
        bind(user, 'CreateDesktopW', handle, wt.LPCWSTR, wt.LPCWSTR, ptr, dword, dword, ptr)
        bind(user, 'CloseDesktop', boolean, handle)
        bind(user, 'OpenInputDesktop', handle, dword, boolean, dword)
        bind(user, 'GetProcessWindowStation', handle)
        bind(user, 'GetUserObjectInformationW', boolean, handle, ct.c_int, ptr, dword, ct.POINTER(dword))
        bind(user, 'EnumDesktopWindows', boolean, handle, self.wnd_callback, wt.LPARAM)
        bind(user, 'GetWindowThreadProcessId', dword, wt.HWND, ct.POINTER(dword))
        bind(user, 'GetWindowTextW', ct.c_int, wt.HWND, wt.LPWSTR, ct.c_int)
        bind(user, 'IsWindowVisible', boolean, wt.HWND)
        bind(user, 'PostMessageW', boolean, wt.HWND, wt.UINT, wt.WPARAM, wt.LPARAM)
        bind(kernel, 'CreateJobObjectW', handle, ptr, wt.LPCWSTR)
        bind(kernel, 'SetInformationJobObject', boolean, handle, ct.c_int, ptr, dword)
        bind(kernel, 'AssignProcessToJobObject', boolean, handle, handle)
        bind(kernel, 'CreateProcessW', boolean, wt.LPCWSTR, wt.LPWSTR, ptr, ptr, boolean, dword,
             ptr, wt.LPCWSTR, ct.POINTER(StartupInfo), ct.POINTER(ProcessInfo))
        bind(kernel, 'CloseHandle', boolean, handle)
        bind(kernel, 'ResumeThread', dword, handle)
        bind(kernel, 'WaitForSingleObject', dword, handle, dword)
        bind(kernel, 'GetExitCodeProcess', boolean, handle, ct.POINTER(dword))
        bind(kernel, 'TerminateProcess', boolean, handle, wt.UINT)

    def object_name(self, handle):
        buf = ct.create_unicode_buffer(512)
        needed = wt.DWORD()
        require(self.GetUserObjectInformationW(handle, 2, buf, ct.sizeof(buf), ct.byref(needed)))  # UOI_NAME
        return buf.value

    def input_is_test_desktop(self, private_name):
        desktop = require(self.OpenInputDesktop(0, False, 0x0001))  # DESKTOP_READOBJECTS
        try:
            return self.object_name(desktop).casefold() == private_name.casefold()
        finally:
            self.CloseDesktop(desktop)

    def windows(self, desktop, expected_pid):
        found = []

        @self.wnd_callback
        def inspect(hwnd, _):
            pid = wt.DWORD()
            self.GetWindowThreadProcessId(hwnd, ct.byref(pid))
            if pid.value == expected_pid and self.IsWindowVisible(hwnd):
                buf = ct.create_unicode_buffer(1024)
                self.GetWindowTextW(hwnd, buf, len(buf))
                if buf.value:
                    found.append((hwnd, buf.value))
            return True

        # EnumDesktopWindows can return FALSE without setting an error when
        # the new desktop does not have a window yet.
        ct.set_last_error(0)
        if not self.EnumDesktopWindows(desktop, inspect, 0) and ct.get_last_error():
            require(False)
        return found

    def wait(self, process, milliseconds):
        status = self.WaitForSingleObject(process, milliseconds)
        if status == 0xFFFFFFFF:
            require(False)
        return status == 0  # WAIT_OBJECT_0

    def exit_code(self, process):
        code = wt.DWORD()
        require(self.GetExitCodeProcess(process, ct.byref(code)))
        return code.value

    def probe(self, exe, arguments, expected, work, timeout):
        name = f'SirilParity-{uuid.uuid4().hex}'
        station = self.object_name(require(self.GetProcessWindowStation()))
        # READOBJECTS | CREATEWINDOW | ENUMERATE | WRITEOBJECTS; no SWITCHDESKTOP.
        desktop = require(self.CreateDesktopW(name, None, None, 0, 0x00C3, None))
        process = ProcessInfo()
        job = None
        observed = []
        proof = {'private_desktop': True, 'matched_title': None, 'exit_code': None}
        try:
            if self.input_is_test_desktop(name):
                raise RuntimeError('test desktop unexpectedly owns interactive input; refusing to launch')
            job = require(self.CreateJobObjectW(None, None))
            limits = JobLimits()
            limits.flags = 0x2000  # JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE
            require(self.SetInformationJobObject(job, 9, ct.byref(limits), ct.sizeof(limits)))
            startup = StartupInfo(cb=ct.sizeof(StartupInfo), desktop=f'{station}\\{name}')
            profile = work / 'profile'
            env = dict(os.environ)
            for key in ('APPDATA', 'LOCALAPPDATA', 'XDG_CONFIG_HOME', 'TEMP', 'TMP'):
                directory = profile / key.lower()
                directory.mkdir(parents=True)
                env[key] = str(directory)
            block = ct.create_unicode_buffer(''.join(f'{key}={env[key]}\0' for key in sorted(env, key=str.upper)) + '\0')
            args = [str(exe), *map(str, arguments)]
            command = ct.create_unicode_buffer(subprocess.list2cmdline(args))
            # CREATE_SUSPENDED | CREATE_UNICODE_ENVIRONMENT | CREATE_NO_WINDOW
            # (the last flag keeps a debug executable's console noninteractive).
            require(self.CreateProcessW(str(exe), command, None, None, False, 0x08000404,
                                        block, str(work), ct.byref(startup), ct.byref(process)))
            require(self.AssignProcessToJobObject(job, process.process))
            if self.ResumeThread(process.thread) == 0xFFFFFFFF:
                require(False)
            deadline = time.monotonic() + timeout
            while time.monotonic() < deadline and not self.wait(process.process, 0):
                windows = self.windows(desktop, process.pid)
                for hwnd, title in windows:
                    if title not in observed:
                        observed.append(title)
                    if title == expected:
                        proof['matched_title'] = title
                        require(self.PostMessageW(hwnd, 0x0010, 0, 0))  # WM_CLOSE, only to the test process
                        if self.wait(process.process, 5000):
                            proof['exit_code'] = self.exit_code(process.process)
                        proof['input_desktop_isolated'] = not self.input_is_test_desktop(name)
                        return proof
                time.sleep(0.1)
            if self.wait(process.process, 0):
                proof['exit_code'] = self.exit_code(process.process)
            proof['input_desktop_isolated'] = not self.input_is_test_desktop(name)
            return proof
        finally:
            proof['observed_titles'] = observed
            if process.process and not self.wait(process.process, 0):
                self.TerminateProcess(process.process, 1)  # also handles failure before job assignment
            if job:
                self.CloseHandle(job)
            if process.process:
                self.wait(process.process, 5000)
                self.CloseHandle(process.process)
            if process.thread:
                self.CloseHandle(process.thread)
            self.CloseDesktop(desktop)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--candidate', required=True, type=Path)
    parser.add_argument('--out', required=True, type=Path, help='JSON report path')
    parser.add_argument('--timeout', type=float, default=15, help='seconds per startup case')
    parser.add_argument('--classic-ui', action='store_true', help='probe the classic UI instead')
    args = parser.parse_args()
    if os.name != 'nt':
        parser.error('the isolated desktop probe requires Windows')
    if not 0 < args.timeout <= 120:
        parser.error('--timeout must be between 0 and 120 seconds')
    exe = args.candidate.resolve(strict=True)
    win = Win32()
    result = {'mode': 'candidate smoke; not native GUI parity', 'capture': 'none',
              'shell': 'classic' if args.classic_ui else 'workbench',
              'candidate_sha256': hashlib.sha256(exe.read_bytes()).hexdigest(), 'cases': {}}
    with tempfile.TemporaryDirectory(prefix='siril-gui-no-screen-') as folder:
        work = Path(folder)
        source = work / 'gui-source.fit'
        cards = [('SIMPLE', 'T'), ('BITPIX', '8'), ('NAXIS', '2'),
                 ('NAXIS1', '64'), ('NAXIS2', '48')]
        write_fit(source, cards, bytes(range(256)) * 12)
        seq = work / 'frame_.seq'
        seq.write_text("S 'frame_' 1 2 2 5 1 3\nL 1\nI 1 1\nI 2 1\n", encoding='utf-8')
        frames = [work / f'frame_{index:05}.fit' for index in (1, 2)]
        for index, frame in enumerate(frames):
            write_fit(frame, cards, bytes((v + index) % 256 for v in range(256)) * 12)
        ser_fixture(work, 'rgb16')
        standalone = work / 'standalone.ser'
        standalone.write_bytes((work / 'capture.ser').read_bytes())
        fixtures = [source, seq, *frames, work / 'capture.ser', work / 'capture.seq', standalone]
        result['fixtures_sha256'] = {path.name: hashlib.sha256(path.read_bytes()).hexdigest()
                                     for path in fixtures}
        cases = [('startup', None, None), ('open-fit-by-argument', source, source.name),
                 ('open-fits-sequence', seq, frames[1].name),
                 ('open-ser-without-descriptor', standalone, standalone.name),
                 ('open-ser-descriptor', work / 'capture.seq', 'capture.ser')]
        for case, argument, label in cases:
            expected = 'Siril Max' if label is None else f'{label} — Siril Max'
            directory = work / case
            directory.mkdir()
            try:
                arguments = ['--classic-ui'] if args.classic_ui else []
                if argument is not None:
                    arguments.append(argument)
                row = win.probe(exe, arguments, expected, directory, args.timeout)
                row['smoke_ok'] = bool(row['matched_title'] and row['exit_code'] == 0
                                       and row['input_desktop_isolated'])
            except (OSError, RuntimeError) as err:
                row = {'smoke_ok': False, 'error': str(err)}
            result['cases'][case] = row
    encoded = json.dumps(result, indent=2) + '\n'
    args.out.parent.mkdir(parents=True, exist_ok=True)
    args.out.write_text(encoded, encoding='utf-8')
    print(encoded, end='')
    return int(not all(case['smoke_ok'] for case in result['cases'].values()))


if __name__ == '__main__':
    raise SystemExit(main())
