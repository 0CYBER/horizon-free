#!/usr/bin/env python3
"""Compare EntityDataAccessor warnings as well as command feedback and the data that survives (#19998)."""
import argparse
import json
from pathlib import Path
import subprocess
import sys

from command_exec_corpus import cmd


def cases():
    marker = '@e[type=marker,limit=1]'
    return [
        cmd('/summon marker 8.5 220 8.5 {Tags:["m1"]}', expect_result=1),
        cmd('/execute store result entity @e[tag=m1,limit=1] Tags[0] int 1 run say hi'),
        cmd(f'/data get entity {marker} Tags'),
        cmd(f'/execute store result entity {marker} CustomName int 1 run say hi'),
        cmd(f'/data get entity {marker} CustomName'),
        # A valid write is quiet. A partial decode keeps the other string.
        cmd(f'/data merge entity {marker} {{Tags:["a","b"],CustomName:"okay"}}'),
        cmd(f'/execute store result entity {marker} Tags[0] int 1 run say hi'),
        cmd(f'/data get entity {marker} Tags'),
        # Both fields fail in a single load. The two bad list elements share a field diagnostic.
        cmd(f'/data merge entity {marker} {{CustomName:3b,Tags:[42,"a",5]}}'),
        cmd(f'/data get entity {marker} Tags'),
        cmd(f'/data merge entity {marker} {{Tags:4}}'),
        cmd(f'/data get entity {marker} Tags'),
        cmd('/data merge entity @s {CustomName:1,Tags:[2]}'),  # player writes fail before decoding
    ]


def warnings(path):
    # Keep the warning boundaries and full field errors. Logger prefixes and entity ids differ.
    groups = []
    for line in path.read_text(encoding='utf-8', errors='replace').splitlines():
        if line.endswith('Serialization errors:'):
            groups.append([])
        _, found, detail = line.partition('Failed to decode value ')
        if found and groups:
            groups[-1].append(detail)
    return groups


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--binary', type=Path)
    parser.add_argument('--work-dir', type=Path)
    parser.add_argument('--reference-only', action='store_true')
    root = Path(__file__).resolve().parents[1]
    args = parser.parse_args()
    build = (args.work_dir or root / '.local/entity-data-decode-parity').resolve()
    build.mkdir(parents=True, exist_ok=True)
    script = build / 'cases.json'
    script.write_text(json.dumps([['entity data decode', cases()]]), encoding='utf-8')
    command = [sys.executable, str(root / 'tools/test_command_exec_parity.py'),
               '--groups-file', str(script), '--work-dir', str(build)]
    if args.binary:
        command.extend(['--binary', str(args.binary.resolve())])
    if args.reference_only:
        command.append('--reference-only')
    subprocess.run(command, cwd=root, check=True)
    expected = warnings(build / 'java.log')
    if list(map(len, expected)) != [1, 1, 1, 2, 1]:
        sys.exit(f'Unexpected vanilla warning groups: {expected}')
    if args.reference_only:
        return
    actual = warnings(build / 'rust.log')
    if actual != expected:
        sys.exit(f'Entity decode warnings differ:\nVanilla: {expected}\nHorizon: {actual}')
    print(f'Entity data decode: {len(expected)} warnings, {sum(map(len, expected))} field errors matched')


if __name__ == '__main__':
    main()
