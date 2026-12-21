#!/usr/bin/env python3
"""Piglin and hoglin brain turns against 26.3, plus Horizon's opt-in DAB clock."""
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile

import test_command_exec_parity as driver
from command_exec_corpus import cmd, group_setup, setup
from seed_sync_corpus import sync


ACTORS = ('piglin', 'hoglin', 'piglin_brute')
HUNT = '/data get entity @e[type=piglin,limit=1] Brain.memories."minecraft:hunted_recently".ttl'


def start(counter):
    ops = [*group_setup(), *setup('/tick freeze', '/gamerule spawn_mobs false', '/difficulty normal',
                                 '/gamemode creative', '/forceload add 0 0 15 15'),
           {'op': 'settle', 'required_chunks': [[0, 0]]},
           *setup('/tp @s 8 100 8', '/fill 0 99 0 15 99 15 stone',
                  '/fill 0 100 0 15 104 15 air', '/kill @e[type=!player]')]
    for i, (name, x) in enumerate(zip(ACTORS, (2, 14, 8)), 1):
        # A saved hunt wait also keeps the piglin out of the DAB combat exemption.
        memory = 'Brain:{memories:{"minecraft:hunted_recently":{value:1b,ttl:100L}}},' if i == 1 else ''
        ops += [sync(i), cmd(f'/summon {name} {x}.5 100 2.5 {{{memory}UUID:[I;1,0,0,{i}],'
                             f'PersistenceRequired:1b,Silent:1b,TimeInOverworld:{counter},'
                             'attributes:[{id:"minecraft:movement_speed",base:0.0d}]}', expect_result=1)]
    return ops


def step():
    return [cmd('/tick step 1', False), {'op': 'tick', 'n': 1}]


def counters():
    return [*[cmd(f'/data get entity @e[type={name},limit=1] TimeInOverworld') for name in ACTORS],
            cmd('/execute if entity @e[type=zombified_piglin]'), cmd('/execute if entity @e[type=zoglin]')]


def standard():
    ops = start(260)
    ops += setup('/setblock 3 100 2 soul_lantern', '/setblock 13 99 2 warped_nylium',
                 '/setblock 13 100 2 warped_fungus')
    for tick in range(41):
        if tick:
            ops += step()
        for i in (1, 2):
            ops.append({'op': 'mob_repellent', 'uuid': f'00000001-0000-0000-0000-{i:012x}'})
        if tick in (0, 1, 20, 40):
            ops.append(cmd(HUNT, expect_result=100 - tick))
        if tick == 20:
            ops += setup('/setblock 3 100 2 air', '/setblock 13 100 2 air')
    return ops + counters() + step() + counters()


def check_reference(build):
    rows = [json.loads(line) for line in (build / 'vanilla.jsonl').read_text().splitlines()]
    for i, name in enumerate(ACTORS[:2], 1):
        samples = [r['state']['repellent'] for r in rows if r['cmd'] == f'#mob_repellent 00000001{i:024x}']
        changes = [t for t in range(1, len(samples)) if samples[t] != samples[t - 1]]
        assert len(samples) == 41 and not samples[0] and samples[20] and not samples[40], (name, samples)
        assert len(changes) == 2 and changes[1] - changes[0] == 20, (name, changes)
        print(f'{name}: repellent acquired and forgotten on turns {changes}')
    check_results(rows[-10:], [300, 300, 300, 0, 0, 0, 0, 0, 2, 1])


def check_results(rows, values):
    for row, value in zip(rows, values, strict=True):
        assert row['results'] == [[value != 0, value]], (row, value)


def check_dab(build, binary):
    # Vanilla has no DAB. At interval two only the brute advances on odd ticks; a piglin turn then
    # takes the hunt wait down by every tick since its last turn (#25673), so it reads 98 at tick two.
    ops = start(299)
    for tick in range(5):
        if tick:
            ops += step()
        ops += counters()
        if tick < 4:
            ops.append(cmd(HUNT))
    script, output = build / 'dab-script.jsonl', build / 'dab.jsonl'
    script.write_text(''.join(json.dumps(op) + '\n' for op in ops))
    env = driver.lab.game_env(HORIZON_COMMAND_SCRIPT=script, HORIZON_COMMAND_OUTPUT=output,
                              HORIZON_COMMAND_SIMULATION_DISTANCE='2', HORIZON_PLAYER_NAME='Player',
                              HORIZON_API_DISCOVERY='http://127.0.0.1:9/', HORIZON_DAB='1',
                              HORIZON_DAB_START_DISTANCE='0', HORIZON_DAB_MAX_TICK_FREQ='2',
                              HORIZON_DAB_ACTIVATION_DIST_MOD='0', **driver.seed_agent.ENV)
    with tempfile.TemporaryDirectory(dir=build) as world, (build / 'dab.log').open('w') as log:
        driver.run_game([binary, '--resources', os.environ.get('HORIZON_TEST_RESOURCES', driver.lab.RESOURCES),
                         '--world', 'harness', '--seed', str(driver.SEED), '--radius', '4'],
                        cwd=world, env=env, stdout=log, stderr=subprocess.STDOUT, check=True)
    rows = [json.loads(line) for line in output.read_text().splitlines()]
    check_results(rows, [1, 1, 1,  # summons
                         299, 299, 299, 0, 0, 100,
                         299, 299, 300, 0, 0, 100,
                         300, 300, 0, 1, 0, 98,
                         300, 300, 0, 1, 0, 98,
                         0, 0, 0, 2, 1])
    print(f'DAB: {len(rows)} callbacks match the DAB catch-up clock')


if __name__ == '__main__':
    if '--work-dir' not in sys.argv:
        sys.argv += ['--work-dir', str(driver.lab.LOCAL / 'piglin-brain-parity')]
    build = Path(sys.argv[sys.argv.index('--work-dir') + 1]).resolve()
    os.environ['HORIZON_DAB'] = '0'
    driver.corpus_module.groups = lambda: [('piglin and hoglin brain turns', standard())]
    driver.main()
    check_reference(build)
    if '--reference-only' not in sys.argv:
        if '--binary' in sys.argv:
            binary = Path(sys.argv[sys.argv.index('--binary') + 1]).resolve(strict=True)
        else:
            metadata = subprocess.check_output(['cargo', 'metadata', '--no-deps', '--format-version', '1'],
                                               cwd=driver.lab.ROOT, text=True)
            binary = Path(json.loads(metadata)['target_directory']) / 'fast' / (
                'horizon-client.exe' if os.name == 'nt' else 'horizon-client')
        check_dab(build, binary)
