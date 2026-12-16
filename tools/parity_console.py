#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-3.0-or-later
"""Drive unmodified native Siril through FIFOs or its real GUI command entry.

stdout is one JSON result containing native stdout/stderr and command evidence.
Use --gui --xvfb with the GUI executable WITHOUT -p or -s to execute commands
which native headless mode forbids. GUI automation requires xdotool, python3-gi,
the Atspi 2.0 typelib, dbus-daemon, and Xvfb on Linux (including WSL).
The automatic final exit command has no completion reply and is not a record.
"""

import argparse
import errno
import hashlib
import json
import multiprocessing
import math
import os
from pathlib import Path
import selectors
import signal
import stat
import subprocess
import tempfile
import time


PIPE_IN = '/tmp/siril_command.in'
PIPE_OUT = '/tmp/siril_command.out'
LOCK_PATH = '/tmp/siril-parity-console.lock'
COMMAND_DESCRIPTION = 'Input command. Typing "help" here will bring the list of supported commands.'


def _sha256_file(path):
    digest = hashlib.sha256()
    with open(path, 'rb') as handle:
        for block in iter(lambda: handle.read(1024 * 1024), b''):
            digest.update(block)
    return digest.hexdigest()


def read_commands(path):
    path = Path(path)
    if not path.is_absolute():
        raise ValueError('commands file must have an absolute native path')
    commands = []
    for line in path.read_text(encoding='utf-8').splitlines():
        command = line.strip()
        if not command or command.startswith('#'):
            continue
        if not command[0].isascii() or not command[0].isalpha():
            raise ValueError('console commands must start with an ASCII letter')
        if '\x00' in command or len((command + '\n').encode('utf-8')) > 511:
            raise ValueError('console command exceeds native FIFO limits or contains NUL')
        commands.append(command)
    if commands and commands[-1].lower() == 'exit':
        commands.pop()
    if any(command.split()[0].lower() == 'exit' for command in commands):
        raise ValueError('exit is only allowed as the final command')
    return commands


class _NativeGuiEntry:
    """Identify and operate the existing entry through public accessibility APIs."""

    def __init__(self, pid, environment, timeout):
        import gi
        gi.require_version('Atspi', '2.0')
        from gi.repository import Atspi, GLib
        self.atspi = Atspi
        self.glib = GLib
        Atspi.set_timeout(1000, 1000)
        Atspi.init()
        self.pid = pid
        self.environment = environment
        self.timeout = timeout
        self.entry = None
        self.startup_actions = []

    def dismiss_welcome(self, application):
        for index in range(application.get_child_count()):
            window = application.get_child_at_index(index)
            states = window.get_state_set()
            if not (states.contains(self.atspi.StateType.MODAL)
                    and states.contains(self.atspi.StateType.SHOWING)):
                continue
            welcome = False
            cancel = None
            stack = [window]
            while stack:
                node = stack.pop()
                name = node.get_name() or ''
                if ('welcome to siril' in name.lower()
                        or 'Hello, this is the first time you use this new version of Siril.' in name):
                    welcome = True
                if node.get_role() == self.atspi.Role.PUSH_BUTTON and name.replace('_', '') == 'Cancel':
                    cancel = node
                for child in range(node.get_child_count()):
                    stack.append(node.get_child_at_index(child))
            if welcome and cancel is not None:
                if not cancel.get_action_iface().do_action(0):
                    raise RuntimeError('could not click native welcome dialog Cancel')
                self.startup_actions.append('Clicked Cancel in native first-start welcome dialog')
                return True
        return False

    def actions(self):
        return self.startup_actions

    def ready(self):
        try:
            return self.find_entry()
        except self.glib.Error as error:
            # A busy starting GTK main loop is not a ready command entry.
            # Only discovery is polled; errors during actual commands stay fatal.
            if (error.domain == 'atspi_error' and error.code == 1
                    and error.message == 'timeout from dbind'):
                return False
            raise

    def find_entry(self):
        desktop = self.atspi.get_desktop(0)
        for index in range(desktop.get_child_count()):
            application = desktop.get_child_at_index(index)
            if application.get_process_id() != self.pid:
                continue
            if self.dismiss_welcome(application):
                return False
            stack = [application]
            while stack:
                node = stack.pop()
                if (node.get_description() == COMMAND_DESCRIPTION
                        and node.get_role() in (self.atspi.Role.ENTRY, self.atspi.Role.TEXT)):
                    states = node.get_state_set()
                    if (states.contains(self.atspi.StateType.SHOWING)
                            and states.contains(self.atspi.StateType.VISIBLE)):
                        self.entry = node
                        return True
                for child in range(node.get_child_count() - 1, -1, -1):
                    stack.append(node.get_child_at_index(child))
        return False

    def text(self):
        return self.entry.get_text_iface().get_text(0, -1)

    def keys(self, *arguments):
        run = subprocess.run(['xdotool', *arguments], env=self.environment,
                             stdin=subprocess.DEVNULL, stdout=subprocess.PIPE,
                             stderr=subprocess.PIPE, timeout=self.timeout)
        if run.returncode:
            raise RuntimeError('xdotool ' + repr(arguments) + ' failed: '
                               + run.stderr.decode('utf-8', errors='replace'))
        return run.stdout.decode('utf-8', errors='replace')

    def type_command(self, command):
        bounds = self.entry.get_component_iface().get_extents(self.atspi.CoordType.SCREEN)
        if bounds.width <= 0 or bounds.height <= 0:
            raise RuntimeError('native GUI command entry has no visible screen bounds')
        if not self.entry.get_component_iface().grab_focus():
            raise RuntimeError('could not focus the native GUI command GtkEntry')
        if not self.entry.get_editable_text_iface().set_text_contents(command):
            raise RuntimeError('could not edit the native GUI command GtkEntry')

    def activate(self):
        action = self.entry.get_action_iface()
        for index in range(action.get_n_actions()):
            if action.get_action_name(index) == 'activate':
                if not action.do_action(index):
                    raise RuntimeError('native GtkEntry activate action failed')
                return
        raise RuntimeError('native GtkEntry has no accessible activate action')


def _gui_worker(connection, pid, environment, timeout):
    # Isolate libatspi: a native library abort must not bypass oracle cleanup.
    os.environ.clear()
    os.environ.update(environment)
    native = None
    try:
        native = _NativeGuiEntry(pid, environment, timeout)
        while True:
            operation, arguments = connection.recv()
            if operation == 'role':
                value = native.entry.get_role_name()
            else:
                value = getattr(native, operation)(*arguments)
            connection.send((True, value))
    except EOFError:
        pass
    except Exception as error:
        connection.send((False, str(error)))
    finally:
        if native is not None:
            native.atspi.exit()
        connection.close()


class GuiEntry:
    def __init__(self, pid, environment, timeout, pump):
        context = multiprocessing.get_context('spawn')
        self.connection, remote = context.Pipe()
        self.worker = context.Process(target=_gui_worker, args=(remote, pid, environment, timeout))
        self.timeout = timeout
        self.pump = pump
        self.worker.start()
        remote.close()

    def request(self, operation, *arguments):
        try:
            self.connection.send((operation, arguments))
            deadline = time.monotonic() + self.timeout
            while not self.connection.poll(0.05):
                self.pump(0)
                if not self.worker.is_alive():
                    raise RuntimeError('native GUI accessibility worker exited')
                if time.monotonic() >= deadline:
                    raise TimeoutError('native GUI accessibility operation timed out: ' + operation)
            success, value = self.connection.recv()
        except (EOFError, BrokenPipeError):
            raise RuntimeError('native GUI accessibility worker disconnected') from None
        if not success:
            raise RuntimeError('native GUI accessibility failed: ' + value)
        return value

    def ready(self):
        return self.request('ready')

    def text(self):
        return self.request('text')

    def type_command(self, command):
        self.request('type_command', command)

    def activate(self):
        self.request('activate')

    def keys(self, *arguments):
        self.request('keys', *arguments)

    def close(self):
        self.connection.close()
        self.worker.join(0.2)
        if self.worker.is_alive():
            self.worker.terminate()
            self.worker.join(1.0)
        if self.worker.is_alive():
            self.worker.kill()
            self.worker.join(1.0)
        self.worker.close()


def run_console(arguments, commands_file, startup_timeout=15.0, command_timeout=30.0,
                xvfb=False, gui=False):
    """Return native output and command evidence; never enable script mode.

    FIFO statuses come from exact native status lines. GUI statuses come from
    the real on_command_activate callback: only successful processcommand calls
    clear GtkEntry text; failures are reported by native logs. Evidence is labeled
    separately rather than inventing FIFO messages for GUI actions.
    """
    result = {'exit_code': 125, 'stdout': '', 'stderr': '', 'commands': []}
    if os.name != 'posix' or not Path('/proc/self/exe').exists():
        result['error'] = 'native console oracle requires Linux; invoke with WSL python3'
        return result
    import fcntl

    output = {'stdout': [], 'stderr': []}
    service_data = {'display': bytearray(), 'bus': bytearray()}
    owned = {}
    lock_fd = None
    input_fd = None
    process = None
    services = []
    pipe_fd = None
    selector = selectors.DefaultSelector()
    descriptors = []
    pending = bytearray()
    statuses = []
    entry = None
    runtime = None

    def drain(timeout):
        for key, _ in selector.select(timeout):
            data = os.read(key.fd, 65536)
            if not data:
                selector.unregister(key.fd)
                continue
            if key.data in service_data:
                service_data[key.data].extend(data)
                continue
            output[key.data].append(data)
            if key.fd == pipe_fd:
                pending.extend(data)
                while b'\n' in pending:
                    line, _, rest = pending.partition(b'\n')
                    pending[:] = rest
                    statuses.append(line.decode('utf-8', errors='replace').rstrip('\r'))

    def wait_for(predicate, timeout, description, watched=None):
        target = process if watched is None else watched
        deadline = time.monotonic() + timeout
        while True:
            drain(0)
            if predicate():
                return
            if target.poll() is not None:
                drain(0)
                if predicate():
                    return
                raise RuntimeError('native process exited while ' + description)
            remaining = deadline - time.monotonic()
            if remaining <= 0:
                raise TimeoutError('native oracle timed out while ' + description)
            drain(min(remaining, 0.05))

    def service(argv, channel):
        child = subprocess.Popen(argv, stdin=subprocess.DEVNULL, stdout=subprocess.PIPE,
                                 stderr=subprocess.PIPE, start_new_session=True, env=child_env)
        services.append(child)
        for stream, name in ((child.stdout, channel), (child.stderr, 'stderr')):
            os.set_blocking(stream.fileno(), False)
            selector.register(stream.fileno(), selectors.EVENT_READ, name)
        wait_for(lambda: b'\n' in service_data[channel], startup_timeout,
                 'starting ' + argv[0], watched=child)
        return child, service_data[channel].decode('ascii').strip()

    def stop(child):
        if child.poll() is None:
            try:
                os.killpg(child.pid, signal.SIGTERM)
            except ProcessLookupError:
                pass
            deadline = time.monotonic() + 2.0
            while child.poll() is None and time.monotonic() < deadline:
                drain(0.05)
            try:
                os.killpg(child.pid, signal.SIGKILL)
            except ProcessLookupError:
                pass
            child.wait(timeout=2.0)
        while selector.select(0):
            drain(0)

    try:
        if (not isinstance(arguments, list) or not arguments
                or any(not isinstance(arg, str) or '\x00' in arg for arg in arguments)):
            raise ValueError('arguments must be a nonempty JSON array of strings')
        if any(arg in ('-s', '--script') or arg.startswith('--script=')
               or (arg.startswith('-s') and not arg.startswith('--')) for arg in arguments[1:]):
            raise ValueError('script mode is forbidden for the native console oracle')
        if gui and (not xvfb or any(arg in ('-p', '--pipe') for arg in arguments[1:])):
            raise ValueError('--gui requires --xvfb and a GUI executable without -p/--pipe')
        if any(not math.isfinite(value) or value <= 0
               for value in (startup_timeout, command_timeout)):
            raise ValueError('timeouts must be positive finite seconds')
        commands = read_commands(commands_file)
        if not gui:
            # Keep the lock inode: unlinking a flock file breaks serialization.
            lock_fd = os.open(LOCK_PATH, os.O_CREAT | os.O_RDWR | os.O_NOFOLLOW, 0o600)
            if not stat.S_ISREG(os.fstat(lock_fd).st_mode):
                raise RuntimeError('console lock path is not a regular file')
            try:
                fcntl.flock(lock_fd, fcntl.LOCK_EX | fcntl.LOCK_NB)
            except BlockingIOError:
                raise RuntimeError('another native console oracle holds the FIFO lock') from None
            for path in (PIPE_IN, PIPE_OUT):
                if os.path.lexists(path):
                    raise RuntimeError('refusing preexisting native console path: ' + path)
            for path in (PIPE_IN, PIPE_OUT):
                os.mkfifo(path, 0o600)
                info = os.lstat(path)
                owned[path] = (info.st_dev, info.st_ino)
            pipe_fd = os.open(PIPE_OUT, os.O_RDWR | os.O_NONBLOCK | os.O_NOFOLLOW)
            descriptors.append(pipe_fd)
            selector.register(pipe_fd, selectors.EVENT_READ, 'stdout')
        child_env = os.environ.copy()
        if gui:
            runtime = tempfile.TemporaryDirectory(prefix='siril-parity-runtime-')
            child_env['XDG_RUNTIME_DIR'] = runtime.name
            for key in ('AT_SPI_BUS_ADDRESS', 'DBUS_STARTER_ADDRESS', 'DBUS_STARTER_BUS_TYPE'):
                child_env.pop(key, None)
        xserver = None
        if xvfb:
            # Abstract local sockets work with WSLg's read-only .X11-unix mount.
            xserver, number = service(
                ['Xvfb', '-displayfd', '1', '-screen', '0', '1280x1024x24',
                 '-nolisten', 'tcp', '-nolisten', 'unix'], 'display')
            if not number.isdecimal():
                raise RuntimeError('private Xvfb returned an invalid display number')
            child_env['DISPLAY'] = ':' + number
        if gui:
            _, address = service(['dbus-daemon', '--session', '--nofork',
                                  '--print-address=1', '--nopidfile'], 'bus')
            child_env['DBUS_SESSION_BUS_ADDRESS'] = address
            child_env['NO_AT_BRIDGE'] = '0'
            child_env['GTK_MODULES'] = 'atk-bridge'
            child_env['LC_ALL'] = 'C.UTF-8'
        # Line buffering exposes original logs promptly; no native state or code
        # is changed. The actual executable is identified through /proc below.
        launch = ['stdbuf', '-oL', '-eL', *arguments] if gui else arguments
        process = subprocess.Popen(launch, stdin=subprocess.DEVNULL, stdout=subprocess.PIPE,
                                   stderr=subprocess.PIPE, start_new_session=True, env=child_env)
        for stream, name in ((process.stdout, 'stdout'), (process.stderr, 'stderr')):
            os.set_blocking(stream.fileno(), False)
            selector.register(stream.fileno(), selectors.EVENT_READ, name)
        if gui:
            entry = GuiEntry(process.pid, child_env, command_timeout, drain)
            wait_for(entry.ready, startup_timeout, 'finding visible native GUI command entry')
        else:
            def connect_input():
                nonlocal input_fd
                try:
                    input_fd = os.open(PIPE_IN, os.O_WRONLY | os.O_NONBLOCK | os.O_NOFOLLOW)
                except OSError as error:
                    if error.errno != errno.ENXIO:
                        raise
                    return False
                descriptors.append(input_fd)
                return True
            wait_for(connect_input, startup_timeout, 'connecting native command FIFO')
        executable = os.readlink('/proc/{}/exe'.format(process.pid))
        native_env = {}
        for item in Path('/proc/{}/environ'.format(process.pid)).read_bytes().split(b'\0'):
            if b'=' in item:
                key, value = item.split(b'=', 1)
                native_env[os.fsdecode(key)] = os.fsdecode(value)
        version = subprocess.run([executable, '--version'], env=native_env,
                                 stdin=subprocess.DEVNULL, stdout=subprocess.PIPE,
                                 stderr=subprocess.PIPE, timeout=startup_timeout)
        result['reference'] = {
            'executable': executable, 'sha256': _sha256_file(executable),
            'reported_version': version.stdout.decode('utf-8', errors='replace').strip(),
            'version_stderr': version.stderr.decode('utf-8', errors='replace'),
            'version_exit_code': version.returncode, 'arguments': arguments,
            'launch_arguments': launch,
            'execution': 'native-gui' if gui else 'native-named-fifo',
            'display_server': 'private-xvfb' if xvfb else 'inherited'}
        if xvfb:
            result['reference'].update(display=child_env['DISPLAY'], xvfb_arguments=xserver.args)
        if gui:
            result['reference']['entry_identity'] = {
                'source': 'src/gui/siril3.glade', 'widget_id': 'command',
                'callback': 'on_command_activate', 'description': COMMAND_DESCRIPTION,
                'pid': process.pid, 'observed_role': entry.request('role')}
            prefix = "Successfully loaded '"
            loaded = {line[len(prefix):-1] for line in
                      b''.join(output['stdout']).decode('utf-8', errors='replace').splitlines()
                      if line.startswith(prefix) and line.endswith("/siril3.glade'")}
            if len(loaded) != 1:
                raise RuntimeError('native logs do not identify a unique loaded GUI definition')
            glade = loaded.pop()
            result['reference']['entry_identity']['loaded_file'] = {
                'path': glade, 'sha256': _sha256_file(glade)}
            result['reference']['startup_actions'] = entry.request('actions')
            result['reference']['input_actions'] = ['EditableText.set_text_contents', 'Action.activate']
        for command in commands:
            if gui:
                entry.type_command(command)
                wait_for(lambda: entry.text() == command, command_timeout,
                         'verifying command input: ' + command)
                mark = len(output['stdout'])
                entry.activate()
                def completed():
                    return (not entry.text()
                            or b'Command execution failed.' in b''.join(output['stdout'][mark:]))
                wait_for(completed, command_timeout, 'waiting for GUI command: ' + command)
                failed = b'Command execution failed.' in b''.join(output['stdout'][mark:])
                result['commands'].append({
                    'command': command, 'status': 'error' if failed else 'success',
                    'evidence': 'native failure log' if failed else 'native GtkEntry cleared by callback'})
                if failed:
                    entry.keys('key', '--clearmodifiers', 'Escape')
            else:
                statuses.clear()
                payload = (command + '\n').encode('utf-8')
                if os.write(input_fd, payload) != len(payload):
                    raise RuntimeError('short write to native command FIFO')
                success = 'status: success ' + command
                failure = 'status: error ' + command
                wait_for(lambda: success in statuses or failure in statuses,
                         command_timeout, 'waiting for command status: ' + command)
                result['commands'].append({'command': command,
                                           'status': 'success' if success in statuses else 'error'})
        if gui:
            entry.type_command('exit')
            wait_for(lambda: entry.text() == 'exit', command_timeout, 'verifying native GUI exit input')
            entry.activate()
        else:
            os.write(input_fd, b'exit\n')
        wait_for(lambda: process.poll() is not None, command_timeout, 'waiting for native exit')
        result['exit_code'] = process.returncode
    except (OSError, ValueError, RuntimeError, TimeoutError, ImportError, subprocess.TimeoutExpired) as error:
        result['error'] = str(error)
        result['exit_code'] = 124 if isinstance(error, (TimeoutError, subprocess.TimeoutExpired)) else 125
    finally:
        try:
            if process is not None:
                stop(process)
        finally:
            if entry is not None:
                entry.close()
            try:
                for child in reversed(services):
                    stop(child)
            finally:
                selector.close()
                for child in ([process] if process is not None else []) + services:
                    child.stdout.close()
                    child.stderr.close()
                for descriptor in descriptors:
                    os.close(descriptor)
                try:
                    for path, identity in owned.items():
                        try:
                            info = os.lstat(path)
                            if stat.S_ISFIFO(info.st_mode) and (info.st_dev, info.st_ino) == identity:
                                os.unlink(path)
                        except FileNotFoundError:
                            pass
                finally:
                    if lock_fd is not None:
                        os.close(lock_fd)
                    if runtime is not None:
                        runtime.cleanup()
        result['stdout'] = b''.join(output['stdout']).decode('utf-8', errors='replace')
        result['stderr'] = b''.join(output['stderr']).decode('utf-8', errors='replace')
    return result


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--arguments', required=True, help='JSON array: native executable and arguments')
    parser.add_argument('--commands-file', required=True, help='absolute native path to console commands')
    parser.add_argument('--startup-timeout', type=float, default=15.0)
    parser.add_argument('--command-timeout', type=float, default=30.0)
    parser.add_argument('--xvfb', action='store_true', help='own a private Xvfb display')
    parser.add_argument('--gui', action='store_true', help='drive actual GUI command entry, not FIFO mode')
    args = parser.parse_args()
    try:
        arguments = json.loads(args.arguments)
    except ValueError as error:
        print(json.dumps({'exit_code': 125, 'stdout': '', 'stderr': '',
                          'commands': [], 'error': 'invalid arguments JSON: ' + str(error)}))
        return 1
    result = run_console(arguments, args.commands_file, args.startup_timeout,
                         args.command_timeout, args.xvfb, args.gui)
    print(json.dumps(result, allow_nan=False))
    return int('error' in result or result['exit_code'] != 0)


if __name__ == '__main__':
    raise SystemExit(main())
