#!/usr/bin/env python3
"""Real server Entity.load and boat void removal in the Overworld and End.

Compare complete command records with pinned vanilla; no masks or tolerances.
The data-merge route invokes Entity.load, as saved entity loading does. Scratch
save replays separately exercise the supplied region file through EntityStorage.
The Overworld pass also reads each changed loader's decoded Motion back while
frozen, before any tick can move the entity: a mob, a dropped item and an
arrow summoned with a component past 10 load it as 0, and exactly ±10 stays.
"""
import json
from pathlib import Path
import sys
import tempfile
import uuid
import test_command_exec_parity as driver


def program():
    ops = []
    def cmd(text):
        op = dict(op='cmd', cmd=text)
        if text.startswith(('/summon ', '/execute if entity ', '/execute unless entity ', '/data merge ')):
            op['expect_result'] = 1
        if text.startswith('/data get '):
            op['expect_result'] = 3
        ops.append(op)
    def tick(n):
        cmd('/tick unfreeze')
        ops.append(dict(op='tick', n=n))
        cmd('/tick freeze')
    cmd('/tick freeze')
    cmd('/gamerule spawn_mobs false')
    cmd('/gamerule show_advancement_messages false')
    for dimension, line in [('overworld', -128), ('the_end', -64)]:
        cmd(f'/execute in minecraft:{dimension} run tp @s 8.5 200 8.5')
        cmd('/forceload add 0 0')
        cmd('/forceload add -78 -56')
        ops.append(dict(op='settle', required_chunks=[[0, 0], [-5, -4]]))
        if dimension == 'overworld':
            # `Entity.load`'s Motion clamp binds every loader, not only the
            # boat's: a cow, a dropped item and an arrow with a component past
            # 10 load that component as 0, and exactly ±10 stays. Read back
            # while still frozen, so no tick can hide a load difference.
            loaders = [
                ('cow', 'NoGravity:1b'),
                ('item', 'NoGravity:1b,Item:{id:"minecraft:stick",count:1}'),
                ('arrow', 'NoGravity:1b'),
            ]
            for i, (kind, extra) in enumerate(loaders):
                for j, motion in enumerate(('[20d,-0.5d,-10.5d]', '[10d,0d,-10d]')):
                    k = 2 * i + j + 1
                    who = str(uuid.UUID(int=(803 << 96) | k))
                    cmd(f'/summon {kind} {4 * i + 2 * j}.5 200 0.5 '
                        f'{{UUID:[I;803,0,0,{k}],{extra},Motion:{motion}}}')
                    cmd(f'/data get entity {who} Motion')
                    cmd(f'/kill {who}')
        # Generated terrain can shed unrelated items while these chunks load.
        # Observe every item type around the boat, below the dimension's floor,
        # rather than making this fixture depend on all of the world's drops.
        items = f'@e[type=item,x=-2,y={line - 2},z=-2,dx=5,dy=4,dz=5]'
        outside = str(uuid.UUID(int=(802 << 96) | 1))
        inside = str(uuid.UUID(int=(802 << 96) | 2))
        cmd('/summon item 0.5 200 0.5 {UUID:[I;802,0,0,1],NoGravity:1b,Item:{id:"minecraft:stick",count:1}}')
        cmd(f'/execute unless entity {items}')
        cmd(f'/summon item 0.5 {line - 0.5} 0.5 {{UUID:[I;802,0,0,2],NoGravity:1b,Item:{{id:"minecraft:stick",count:1}}}}')
        cmd(f'/execute if entity {items}')
        cmd(f'/kill {inside}')
        boat = str(uuid.UUID(int=(801 << 96) | 1))
        cmd(f'/summon oak_boat 0.5 {line} 0.5 {{UUID:[I;801,0,0,1],Motion:[0d,-0.5d,0d]}}')
        cmd(f'/execute if entity {boat}')
        tick(1)
        cmd(f'/execute if entity {boat}')
        tick(1)
        cmd(f'/execute unless entity {boat}')
        cmd(f'/execute unless entity {items}')
        # Load the incident's exact position and motion while frozen. Clamping
        # must happen at load, and removal on the very next server tick.
        cmd(f'/summon oak_boat 0.5 200 0.5 {{UUID:[I;801,0,0,1]}}')
        cmd(f'/data merge entity {boat} {{Pos:[0.5d,30000000d,0.5d],Motion:[10d,-10d,10.00001d]}}')
        cmd(f'/data get entity {boat} Pos')
        cmd(f'/data get entity {boat} Motion')
        cmd(f'/data merge entity {boat} {{Pos:[-77.75688596047263d,-2146769274.8915758d,-55.6734678353711d],Motion:[-2e-323d,-13104.999899947774d,-2e-323d]}}')
        cmd(f'/data get entity {boat} Pos')
        cmd(f'/data get entity {boat} Motion')
        tick(1)
        cmd(f'/execute unless entity {boat}')
        # Entity.load clamps the incident's Y to -20,000,000. Keep its
        # no-drop check as well as the ordinary void-boundary case above.
        loaded_items = '@e[type=item,x=-80,y=-20000002,z=-58,dx=5,dy=4,dz=5]'
        cmd(f'/execute unless entity {loaded_items}')
        # Boundary equality survives indefinitely without gravity.
        cmd(f'/summon oak_boat 0.5 {line} 0.5 {{UUID:[I;801,0,0,1],NoGravity:1b}}')
        tick(3)
        cmd(f'/execute if entity {boat}')
        cmd(f'/kill {boat}')
        cmd(f'/kill {items}')
        cmd(f'/execute if entity {outside}')
        cmd(f'/kill {outside}')
    return ops


def main():
    if '--work-dir' not in sys.argv:
        parent = Path(tempfile.mkdtemp(prefix='boat-void-', dir=driver.lab.LOCAL))
        sys.argv += ['--work-dir', str(parent / 'run')]
    work = Path(sys.argv[sys.argv.index('--work-dir') + 1]).resolve()
    for flag in ('--boat-void-fixture', '--loaded-fixture', '--allow-gaps'):
        if flag not in sys.argv:
            sys.argv.append(flag)
    driver.main()
    if '--reference-only' in sys.argv:
        return
    vanilla = [json.loads(s) for s in (work / 'vanilla.jsonl').read_text().splitlines()]
    rust = [json.loads(s) for s in (work / 'rust.jsonl').read_text().splitlines()]
    assert len(vanilla) == len(rust)
    errors = [(a, b) for a, b in zip(vanilla, rust) if a != b]
    assert not errors, errors[:3]
    print(f'Boat load and void removal: {len(vanilla)} complete records match vanilla')


if __name__ == '__main__':
    main()
