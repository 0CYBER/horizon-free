#!/usr/bin/env python3
"""A dedicated player's function sees their live level after teleporting.

The immutable source of the function still supplies its original position and
dimension, while execute at @s follows the actual transferred player. Use
Vanilla's packet client and the pinned server as the oracle, with real
markers, inventory, overflow drops, experience and function return values.
"""
import argparse
import json
import os
from pathlib import Path
import re
import subprocess
import zipfile

try:
    from . import fast_bins, lab, test_rust_parity as base
    from .test_dedicated_server_parity import Server, wait_ticks
    from .test_locator_bar_parity import Client, server_dir
except ImportError:
    import fast_bins
    import lab
    import test_rust_parity as base
    from test_dedicated_server_parity import Server, wait_ticks
    from test_locator_bar_parity import Client, server_dir

NAME = 'server-dimension-function-parity'
DIMENSIONS = ('minecraft:overworld', 'minecraft:the_nether')
KINDS = ('position', 'relative', 'roundtrip', 'nested', 'inventory', 'result', 'console', 'other', 'all', 'full')
PLACES = {'origin': '0.5 120 0.5', 'destination': '8.5 121 8.5',
          'relative': '9.5 121 8.5', 'returned': '2.5 122 2.5',
          'stale_relative': '1.5 120 0.5', 'other_origin': '4.5 120 0.5'}


def cases():
    for kind in KINDS:
        for index, source in enumerate(DIMENSIONS):
            yield f'{kind}_{index}', kind, source, DIMENSIONS[1 - index]


def pack(directory, jar):
    with zipfile.ZipFile(jar) as archive:
        version = json.loads(archive.read('version.json'))['pack_version']
    fmt = [version['data_major'], version['data_minor']]
    folder = directory / 'world/datapacks/travel'
    functions = folder / 'data/probe/function'
    functions.mkdir(parents=True)
    (folder / 'pack.mcmeta').write_text(json.dumps({'pack': {
        'description': 'Function travel regression', 'pack_format': fmt[0],
        'min_format': fmt, 'max_format': fmt}}), encoding='utf-8')
    for tag, kind, source, destination in cases():
        tp = f'execute in {destination} run tp @s {PLACES["destination"]}'
        marker = f'execute at @s run summon minecraft:marker ~ ~ ~ {{Tags:["{tag}_at"]}}'
        lines = [tp]
        if kind == 'other':
            lines = [f'execute in {destination} run tp Bob {PLACES["destination"]}']
            marker = f'execute at Bob run summon minecraft:marker ~ ~ ~ {{Tags:["{tag}_at"]}}'
        elif kind == 'all':
            lines = [f'execute in {destination} run tp @a {PLACES["destination"]}']
        elif kind == 'position':
            lines.append(f'summon minecraft:marker ~ ~ ~ {{Tags:["{tag}_plain"]}}')
        elif kind == 'relative':
            lines.append('execute at @s run tp @s ~1 ~ ~')
        elif kind == 'roundtrip':
            lines.append(f'execute in {source} run tp @s {PLACES["returned"]}')
        elif kind == 'nested':
            (functions / f'{tag}_inner.mcfunction').write_text(tp + '\n', encoding='utf-8')
            lines = [f'function probe:{tag}_inner']
        elif kind == 'inventory':
            lines = ['clear @s', 'give @s minecraft:diamond 3', 'experience set @s 3 levels',
                     tp, 'give @s minecraft:emerald 2', 'experience add @s 2 levels']
        elif kind == 'full':
            lines = ['clear @s', 'give @s minecraft:stone 2304', tp,
                     'gamemode survival @s', 'give @s minecraft:emerald 2',
                     'gamemode creative @s']
            # Count the actual overflow entities in both levels while the
            # function is still executing. The drop has not had a tick to move.
            for key, dim in (('src', source), ('dst', destination)):
                selector = '@e[type=minecraft:item,nbt={Item:{id:"minecraft:emerald"}},distance=..8]'
                lines.append(f'execute in {dim} positioned {PLACES["destination"]} '
                             f'store result score {key} probe if entity {selector}')
                selector = '@e[type=minecraft:item,nbt={Item:{id:"minecraft:emerald",count:2}},distance=..8]'
                lines.append(f'execute in {dim} positioned {PLACES["destination"]} '
                             f'store result score {key}_2 probe if entity {selector}')
        elif kind == 'result':
            (functions / f'{tag}_inner.mcfunction').write_text(tp + '\nreturn 7\n', encoding='utf-8')
            lines = [f'execute store result score res probe run function probe:{tag}_inner']
        lines.extend([marker, f'say function_end_{tag}'])
        (functions / f'{tag}.mcfunction').write_text('\n'.join(lines) + '\n', encoding='utf-8')


def run_side(command, client_command, out, label, jar):
    directory = out / label
    port = server_dir(directory)
    with (directory / 'server.properties').open('a', encoding='iso-8859-1') as properties:
        properties.write('enforce-secure-profile=false\nfunction-permission-level=4\n')
    pack(directory, jar)
    server = Server(command, directory, label)

    def console(tag, commands):
        start = len(server.lines)
        for line in commands:
            server.console(line)
        server.console('say end_' + tag)
        server.wait_for(re.escape('[Server] end_' + tag) + '$', start=start, timeout=90)
        return server.lines[start:]

    def observe(tag, kind):
        commands = []
        for dim in DIMENSIONS:
            for name, pos in PLACES.items():
                for role, selector in [
                    ('at', f'@e[type=minecraft:marker,tag={tag}_at,distance=..0.1]'),
                    ('plain', f'@e[type=minecraft:marker,tag={tag}_plain,distance=..0.1]'),
                    ('player', '@a[name=Alice,distance=..0.2]'),
                    ('other', '@a[name=Bob,distance=..0.2]'),
                ]:
                    commands.append(f'execute in {dim} positioned {pos} if entity {selector} run say hit_{tag}_{role}_{dim}_{name}')
        if kind == 'inventory':
            commands += [
                'execute store result score dia probe run clear Alice minecraft:diamond 0',
                'execute store result score eme probe run clear Alice minecraft:emerald 0',
                'execute store result score xp probe run experience query Alice levels',
                'execute if score dia probe matches 3 run say state_diamond',
                'execute if score eme probe matches 2 run say state_emerald',
                'execute if score xp probe matches 5 run say state_xp',
            ]
        elif kind == 'full':
            commands += [
                'execute store result score stone probe run clear Alice minecraft:stone 0',
                'execute store result score eme probe run clear Alice minecraft:emerald 0',
                'execute if score stone probe matches 2304 run say state_full',
                'execute if score eme probe matches 0 run say state_no_emerald',
                'execute if score src probe matches 0 if score src_2 probe matches 0 run say state_source_clear',
                'execute if score dst probe matches 1 if score dst_2 probe matches 1 run say state_destination_drop',
                'execute if score src probe matches 1 if score src_2 probe matches 1 if score dst probe matches 0 if score dst_2 probe matches 0 run say state_wrong_drop',
            ]
        elif kind == 'result':
            commands.append('execute if score res probe matches 7 run say state_result')
        lines = console(tag + '_observe', commands)
        hits = {role: [[dim, name] for dim in DIMENSIONS for name in PLACES
                       if any(line.endswith(f'[Server] hit_{tag}_{role}_{dim}_{name}') for line in lines)]
                for role in ('at', 'plain', 'player', 'other')}
        hits['state'] = [name for name in ('diamond', 'emerald', 'xp', 'result', 'full', 'no_emerald', 'source_clear', 'destination_drop', 'wrong_drop')
                         if any(line.endswith(f'[Server] state_{name}') for line in lines)]
        return hits

    records = {}
    try:
        server.wait_for(r'Done \(', timeout=300)
        console('setup', [
            'gamerule spawn_mobs false', 'gamerule random_tick_speed 0',
            'gamerule advance_weather false', 'scoreboard objectives add probe dummy',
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
                client.tell('join Bob')
                client.wait_join(server, 'Bob')
                client.tell('fly Bob on')
                for tag, kind, source, _ in cases():
                    client.tell('step ' + tag)
                    client.tell(f'cmd Alice execute in {source} run tp @s {PLACES["origin"]}')
                    client.tell(f'cmd Bob execute in {source} run tp @s {PLACES["other_origin"]}')
                    client.wait(server, ['Alice', 'Bob'], 20)
                    initial = console(tag + '_initial', [
                        f'execute in {source} positioned {PLACES["origin"]} if entity @a[name=Alice,distance=..0.1] run say initial_{tag}'])
                    assert any(line.endswith(f'[Server] initial_{tag}') for line in initial), tag
                    if kind == 'full':
                        # Each direction starts with no earlier overflow item.
                        console(tag + '_clear', [
                            *(f'execute in {d} run kill @e[type=minecraft:item,nbt={{Item:{{id:"minecraft:emerald"}}}},distance=0..]' for d in DIMENSIONS),
                            *(f'execute in {d} run fill 6 120 6 10 120 10 stone' for d in DIMENSIONS),
                            *(f'execute in {d} run fill 6 121 6 10 124 10 air' for d in DIMENSIONS),
                        ])
                    start = len(server.lines)
                    if kind == 'console':
                        server.console(f'execute as Alice at @s run function probe:{tag}')
                    else:
                        client.tell(f'cmd Alice function probe:{tag}')
                    server.wait_for(re.escape('function_end_' + tag), start=start, timeout=90)
                    if kind == 'full':
                        client.tell('fly Alice on')
                    client.wait(server, ['Alice', 'Bob'], 20)
                    records[tag] = observe(tag, kind)
                client.end()
            finally:
                client.kill()
            assert ' error ' not in transcript.read_text(encoding='utf-8'), f'{label}: client error'
    finally:
        server.stop()
    return records


def expected():
    records = {}
    for tag, kind, source, destination in cases():
        place = [destination, 'destination']
        if kind == 'relative':
            place = [destination, 'relative']
        elif kind == 'roundtrip':
            place = [source, 'returned']
        player = [source, 'origin'] if kind == 'other' else place
        other = [destination, 'destination'] if kind in ('other', 'all') else [source, 'other_origin']
        records[tag] = {'at': [place], 'player': [player], 'other': [other],
                        'plain': [[source, 'origin']] if kind == 'position' else [],
                        'state': ['diamond', 'emerald', 'xp'] if kind == 'inventory'
                        else ['result'] if kind == 'result'
                        else ['full', 'no_emerald', 'source_clear', 'destination_drop']
                        if kind == 'full' else []}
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
    records = {label: run_side(command, client, out, label, jars['server']) for label, command in commands.items()}
    lab.write_json(out / 'records.json', records)
    want = expected()
    assert records['vanilla'] == want, f'vanilla changed: {records["vanilla"]}'
    failures = [tag for tag, value in want.items() if records['horizon'].get(tag) != value]
    lab.write_json(out / 'report.json', {'schema': 1, 'minecraft': lock['minecraft']['version'],
                                        'cases': len(want), 'failures': failures})
    print(f'{len(want) - len(failures)}/{len(want)} function sequences match')
    assert not failures, f'differing sequences: {failures}; see {out}'


if __name__ == '__main__':
    main()
