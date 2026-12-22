#!/usr/bin/env python3
"""Compare trident pickup and projectile save/load flags through both real games."""
import argparse
import json
from pathlib import Path
import subprocess
import sys


def command(text, record=True):
    return {'op': 'cmd', 'cmd': text, 'record': record}


def fields(entity, keys):
    return [command(f'/data get entity {entity} {key}') for key in keys]


def groups():
    trident = '@e[type=trident,limit=1]'
    keys = ['pickup', 'HasBeenShot', 'LeftOwner']
    # AbstractArrow's own saved values (#14823): getDoubleOr("damage", 2.0),
    # getBooleanOr("crit", false), getByteOr("PierceLevel", 0).
    arrow_keys = ['damage', 'crit', 'PierceLevel']
    saves = []
    for saved in ['', 'pickup:0b', 'pickup:1b', 'pickup:2b',
                  'HasBeenShot:1b,LeftOwner:1b', 'HasBeenShot:0b,LeftOwner:0b',
                  'damage:0.5d,crit:1b,PierceLevel:3b', 'damage:-2.5d,PierceLevel:-1b',
                  'damage:3,PierceLevel:300s']:
        saves.append(command('/kill @e[type=trident]', False))
        suffix = ',' + saved if saved else ''
        saves.append(command('/summon trident 12.5 234 8.5 {NoGravity:1b' + suffix + '}'))
        saves.extend(fields(trident, keys + arrow_keys))
    saves.extend([
        {'op': 'tick', 'n': 1},
        *fields(trident, keys + arrow_keys),
        command(f'/data merge entity {trident} {{pickup:0b,HasBeenShot:0b,LeftOwner:0b}}'),
        *fields(trident, keys),
        command(f'/data merge entity {trident} {{damage:4.25d,PierceLevel:5b}}'),
        *fields(trident, arrow_keys),
        command('/kill @e[type=trident]', False),
    ])

    owner = '@e[type=pig,limit=1]'
    lifecycle = [
        command('/fill 11 229 7 13 229 9 stone', False),
        command('/summon trident 12.5 230 8.5 {NoGravity:1b,inGround:1b}'),
        {'op': 'tick', 'n': 2},
        *fields(trident, keys),
        command('/kill @e[type=trident]', False),
        command('/summon pig 12.5 234 8.5 {UUID:[I;12525,0,0,1],NoAI:1b,NoGravity:1b}', False),
        command('/summon trident 12.5 234 8.5 {Owner:[I;12525,0,0,1],NoGravity:1b}'),
        {'op': 'tick', 'n': 1},
        *fields(trident, ['Owner', 'HasBeenShot', 'LeftOwner']),
        command('/tp @e[type=trident] 20.5 234 8.5', False),
        {'op': 'tick', 'n': 1},
        *fields(trident, ['Owner', 'HasBeenShot', 'LeftOwner']),
        command('/kill @e[type=trident]', False),
        command(f'/kill {owner}', False),
        command('/summon fireball 12.5 236 8.5 {NoGravity:1b}'),
        *fields('@e[type=fireball,limit=1]', ['HasBeenShot', 'LeftOwner']),
        {'op': 'tick', 'n': 1},
        *fields('@e[type=fireball,limit=1]', ['HasBeenShot', 'LeftOwner']),
        command('/kill @e[type=fireball]', False),
    ]

    pickup = [command('/fill 6 229 6 10 229 10 stone', False)]
    for mode in ['survival', 'creative']:
        for saved in ['', ',pickup:0b', ',pickup:1b', ',pickup:2b']:
            pickup.extend([
                command('/kill @e[type=trident]', False),
                command('/clear @s', False),
                command(f'/gamemode {mode}', False),
                command('/tp @s 8.5 230 8.5', False),
                command('/summon trident 8.5 230 8.5 {NoGravity:1b,inGround:1b' + saved + '}'),
                {'op': 'player_loop', 'n': 2, 'label': f'{mode}{saved}'},
                command('/clear @s minecraft:trident 0'),
                command('/execute if entity @e[type=trident]'),
            ])
    pickup.append(command('/kill @e[type=trident]', False))

    reloads = []
    for index, (kind, shot) in enumerate([
        ('trident', 0), ('trident', 1), ('fireball', 0), ('fireball', 1),
    ]):
        x = 4096 + index * 48
        entity = f'@e[type={kind},limit=1]'
        saved_keys = keys + arrow_keys if kind == 'trident' else keys[1:]
        arrow = ',damage:0.5d,crit:1b,PierceLevel:3b' if kind == 'trident' else ''
        reloads.extend([
            command(f'/forceload add {x} 4096', False),
            {'op': 'wait_chunks', 'chunks': [[x >> 4, 256]]},
            command(f'/summon {kind} {x + 8}.5 300 4104.5 '
                    f'{{NoGravity:1b,HasBeenShot:{shot}b,LeftOwner:{shot}b{arrow}}}'),
            *fields(entity, saved_keys),
            command(f'/forceload remove {x} 4096', False),
            {'op': 'tick', 'n': 60},
            {'op': 'cmd', 'cmd': f'/execute unless loaded {x} 300 4096', 'expect_result': 1},
            command(f'/forceload add {x} 4096', False),
            {'op': 'wait_chunks', 'chunks': [[x >> 4, 256]]},
            *fields(entity, saved_keys),
            command(f'/kill {entity}', False),
            command(f'/forceload remove {x} 4096', False),
        ])
    # `ThrownTrident.getLoyaltyFromItem`: the item's trident_return_acceleration,
    # clamped to 0..127; the first returning tick shows it in Motion and Pos.
    loyalty = [
        command('/fill 32 229 32 35 229 35 stone', False),
        command('/gamemode survival', False),
        command('/tp @s 33.5 230 33.5 0 0', False),
    ]
    for level in [3, 127, 128, 200, 255]:
        loyalty.extend([
            command('/kill @e[type=trident]', False),
            command('/summon trident 46.5 236 46.5 {NoGravity:1b,DealtDamage:1b,item:{id:"minecraft:trident",'
                    f'count:1,components:{{"minecraft:enchantments":{{"minecraft:loyalty":{level}}}}}}}}}', False),
            command(f'/data modify entity {trident} Owner set from entity @s UUID', False),
            {'op': 'tick', 'n': 1},
            *fields(trident, ['Motion', 'Pos']),
        ])
    loyalty.append(command('/kill @e[type=trident]', False))
    return [('trident saved flags', saves), ('trident flight and owner', lifecycle),
            ('trident pickup modes', pickup), ('trident loyalty from its item', loyalty),
            ('projectile chunk reload', reloads)]


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--binary', type=Path)
    parser.add_argument('--prepare', action='store_true')
    parser.add_argument('--reference-only', action='store_true')
    parser.add_argument('--work-dir', type=Path)
    args = parser.parse_args()
    root = Path(__file__).resolve().parents[1]
    work = (args.work_dir or root / '.local' / 'trident-save-parity').resolve()
    work.mkdir(parents=True, exist_ok=True)
    cases = work / 'groups.json'
    cases.write_text(json.dumps(groups()), encoding='utf-8')
    run = [sys.executable, str(root / 'tools/test_command_exec_parity.py'),
           '--groups-file', str(cases), '--work-dir', str(work)]
    if args.binary:
        run.extend(['--binary', str(args.binary.resolve())])
    if args.prepare:
        run.append('--prepare')
    if args.reference_only:
        run.append('--reference-only')
    return subprocess.run(run, cwd=root).returncode


if __name__ == '__main__':
    sys.exit(main())
