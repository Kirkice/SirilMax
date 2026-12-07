#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-3.0-or-later
"""Enumerate static entry points of the pinned Siril checkout, not acceptance results."""

import argparse
import json
import re
import subprocess
from pathlib import Path
from xml.etree import ElementTree as ET

REVISION = "5a77075076b8cc4265639d5c5d8f87508c9c20d9"
COMMAND = re.compile(r'^\s*\{"([^"]+)",\s*(\d+),\s*"([^"]*)"', re.M)
CLI_OPTION = re.compile(r'^\s*\{\s*"([^"]+)",\s*\'(.)\'', re.M)
WINDOW_ACTIONS = re.compile(r'\bGActionEntry\s+\w+\[\]\s*=\s*\{(.*?)\};', re.S)
ACTION_ENTRY = re.compile(r'\{\s*"([^"]+)"')


def collect(upstream):
    def git(*args):
        return subprocess.check_output(['git', *args], cwd=upstream)

    head = git('rev-parse', 'HEAD').decode().strip()
    if head != REVISION:
        raise ValueError(f"expected {REVISION}, found {head}")

    def source(path):
        return git('show', f'{REVISION}:{path}')

    ui = ET.fromstring(source('src/gui/siril3.glade'))
    keys = ET.fromstring(source('src/gui/siril-shortcuts.ui'))
    commands = COMMAND.findall(source('src/core/command_list.h').decode())
    scripts = git('ls-tree', '-r', '--name-only', REVISION, 'scripts', '3rdparty/scripts/en').decode().splitlines()
    window_actions = source('src/gui/siril-window.c').decode()
    return {
        'revision': REVISION,
        'actions': sorted({node.text for node in ui.findall(".//property[@name='action-name']")
                           if node.text is not None}),
        'registered_actions': sorted({f'win.{name}' for block in WINDOW_ACTIONS.findall(window_actions)
                                      for name in ACTION_ENTRY.findall(block)}),
        'signals': sorted({(obj.get('id'), sig.get('name'), sig.get('handler'))
                           for obj in ui.iter('object') if obj.get('id')
                           for sig in obj.findall('signal')}),
        'cli_options': [{'name': name, 'short': short} for name, short in
                        CLI_OPTION.findall(source('src/main-cli.c').decode())],
        'shortcuts': [{'keys': item.findtext("property[@name='accelerator']"),
                       'title': item.findtext("property[@name='title']")}
                      for item in keys.findall(".//object[@class='GtkShortcutsShortcut']")],
        'commands': [{'name': name, 'min_args': int(count), 'usage': usage}
                     for name, count, usage in commands],
        'scripts': [path for path in scripts if path.endswith('.ssf')],
    }


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('upstream', type=Path, help='path to the reference Git checkout')
    args = parser.parse_args()
    try:
        print(json.dumps(collect(args.upstream), ensure_ascii=True, indent=2))
    except ValueError as error:
        parser.error(str(error))


if __name__ == '__main__':
    main()
