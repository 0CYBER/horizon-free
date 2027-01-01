#!/usr/bin/env python3
"""A dedicated player's next packet command uses their new level, even in the same game tick.

Send an unsigned /execute in ... run tp and /summon marker back to back with the
game clock frozen, then read the marker and player in both dimensions. Uses
vanilla's packet client and runs against the pinned vanilla server and Horizon.
This is the separate-packet case of #31445, not the function continuation.
"""
import argparse
import json
import os
from pathlib import Path
import re
import subprocess
import sys

try:
    from . import fast_bins, lab, test_rust_parity as base
    from .test_dedicated_server_parity import Server, game_time, wait_ticks
    from .test_locator_bar_parity import Client, server_dir
except ImportError:
    import fast_bins
    import lab
    import test_rust_parity as base
    from test_dedicated_server_parity import Server, game_time, wait_ticks
    from test_locator_bar_parity import Client, server_dir

NAME = 'server-dimension-command-order-parity'
DIMENSIONS = ('minecraft:overworld', 'minecraft:the_nether')


def run_side(command, client_command, out, label):
    directory = out / label
    port = server_dir(directory)
    with (directory / 'server.properties').open('a', encoding='iso-8859-1') as properties:
        properties.write('enforce-secure-profile=false\n')
    server = Server(command, directory, label)

    def console(tag, commands):
        start = len(server.lines)
        for line in commands:
            server.console(line)
        server.console('say end_' + tag)
        server.wait_for(re.escape('[Server] end_' + tag) + '$', start=start, timeout=90)
        return server.lines[start:]

    def observe(tag, phase):
        lines = []
        for index, dimension in enumerate(DIMENSIONS):
            lines.extend([
                f'execute in {dimension} if entity @e[type=minecraft:marker,tag={tag},distance=0..] run say marker_{tag}_{index}',
                f'execute in {dimension} if entity @a[name=Alice,distance=0..] run say player_{tag}_{index}',
            ])
        result = console(tag + phase, lines)
        return {kind: [d for i, d in enumerate(DIMENSIONS)
                       if any(line.endswith(f'[Server] {kind}_{tag}_{i}') for line in result)]
                for kind in ('marker', 'player')}

    records = {}
    try:
        server.wait_for(r'Done \(', timeout=300)
        console('setup', [
            'gamerule spawn_mobs false', 'gamerule random_tick_speed 0',
            'gamerule advance_weather false',
            *(f'execute in {d} run forceload add -16 -16 16 16' for d in DIMENSIONS),
        ])
        wait_ticks(server, 40)
        with (out / f'{label}-client.log').open('w', encoding='utf-8') as log:
            transcript = out / f'{label}-client.txt'
            client = Client(client_command, port, transcript, log)
            try:
                client.tell('players on')
                client.tell('chat on')
                client.tell('step join')
                client.tell('join Alice')
                client.wait_join(server, 'Alice')
                client.tell('fly Alice on')
                for i in range(3):
                    for j, source in enumerate(DIMENSIONS):
                        destination = DIMENSIONS[1 - j]
                        tag = f'travel{i}_{j}'
                        client.tell('step ' + tag)
                        client.tell(f'cmd Alice execute in {source} run tp @s 0.5 120 0.5')
                        client.wait(server, ['Alice'], 20)
                        initial = console(tag + '_initial', [
                            f'execute in {source} if entity @a[name=Alice,distance=0..] run say initial_{tag}'])
                        assert any(line.endswith(f'[Server] initial_{tag}') for line in initial), tag
                        console(tag + '_freeze', ['tick freeze'])
                        before = game_time(server)
                        client.tell(f'send-cmd Alice execute in {destination} run tp @s 0.5 120 0.5')
                        client.tell(f'send-cmd Alice summon minecraft:marker ~ ~ ~ {{Tags:["{tag}"]}}')
                        client.sync(['Alice'])
                        frozen = observe(tag, '_frozen')
                        assert game_time(server) == before, f'{label}: clock advanced during {tag}'
                        console(tag + '_unfreeze', ['tick unfreeze'])
                        client.wait(server, ['Alice'], 20)
                        settled = observe(tag, '_settled')
                        assert frozen == settled, f'{label}: {tag} changed after unfreezing'
                        records[tag] = frozen
                client.end()
            finally:
                client.kill()
            assert ' error ' not in transcript.read_text(encoding='utf-8'), f'{label}: client error'
    finally:
        server.stop()
    return records


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--binary', type=Path, help='prebuilt Horizon server (otherwise build fast)')
    parser.add_argument('--resources', type=Path, default=lab.RESOURCES)
    parser.add_argument('--out', type=Path, default=lab.LOCAL / NAME)
    args = parser.parse_args()
    lock, jars, libraries = base.verify_artifacts()
    if args.binary:
        binary = args.binary.resolve(strict=True)
    else:
        subprocess.run(fast_bins.command('horizon-client'), cwd=lab.ROOT, check=True)
        metadata = json.loads(subprocess.check_output(
            ['cargo', 'metadata', '--no-deps', '--format-version', '1'], cwd=lab.ROOT, text=True))
        binary = Path(metadata['target_directory']) / 'fast' / ('horizon-client.exe' if os.name == 'nt' else 'horizon-client')
    out = args.out.resolve()
    out.mkdir(parents=True, exist_ok=True)
    classes = out / 'classes'
    classes.mkdir(exist_ok=True)
    source = lab.ROOT / 'mods/horizon/src/test/java'
    cp = os.pathsep.join(map(str, [jars['server'], *libraries]))
    subprocess.run(['javac', '--release', str(lock['minecraft']['java_major']), '-proc:none', '-nowarn',
                    '-sourcepath', source, '-cp', cp, '-d', classes,
                    source / 'dev/horizonlab/parity/LocatorBarClient.java'], cwd=lab.ROOT, check=True)
    client = ['java', '-Xmx1g', '-cp', str(classes) + os.pathsep + cp,
              'dev.horizonlab.parity.LocatorBarClient']
    commands = {'vanilla': ['java', '-Xmx2g', '-cp', cp, 'net.minecraft.server.Main', 'nogui'],
                'horizon': [binary, '--resources', args.resources.resolve(), '--dedicated', '--nogui']}
    records = {label: run_side(command, client, out, label) for label, command in commands.items()}
    lab.write_json(out / 'records.json', records)
    expected = {f'travel{i}_{j}': {'marker': [DIMENSIONS[1 - j]], 'player': [DIMENSIONS[1 - j]]}
                for i in range(3) for j in range(len(DIMENSIONS))}
    assert records['vanilla'] == expected, f'vanilla changed: {records["vanilla"]}'
    failures = [tag for tag, want in expected.items() if records['horizon'].get(tag) != want]
    lab.write_json(out / 'report.json', {'schema': 1, 'minecraft': lock['minecraft']['version'],
                                        'cases': len(expected), 'failures': failures})
    print(f'{len(expected) - len(failures)}/{len(expected)} command sequences match')
    assert not failures, f'differing sequences: {failures}; see {out}'


if __name__ == '__main__':
    main()
