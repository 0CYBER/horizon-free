#!/usr/bin/env python3
"""What the End's exit portal replaces and where it leads, on a dedicated server, against vanilla's.

A vanilla dedicated server and Horizon's each serve a copy of one flat world. A player waits in the End, so that the
dragon comes, and both consoles run the same commands:

- columns of filled shulker boxes cross the podium. The dragon dies, and the active podium replaces some of them
  (`EndPodiumFeature.dropPreviousAndSetBlock`): how many boxes stand and dropped, and how many kept their contents;
- an item lies in the portal, and arrives on top of what stands at the world's spawn
  (`Entity.adjustSpawnLocation`, MOTION_BLOCKING_NO_LEAVES): nothing, a chest, a slab, an enchanting table, leaves or water;
- `execute positioned over` tells the height of each kind of surface over the Nether's roof, over a block far above it
  and in the empty End. Raids and sieges put their mobs at the same `world_surface`.
"""
import json
import os
from pathlib import Path
import platform
import re
import shutil
import subprocess
import sys
import time

try:
    from . import fast_bins, lab, test_rust_parity as base, test_server_knockback_parity as players
    from .paired_captures import Captures, stop_server
    from .test_dedicated_server_parity import Server, wait_ticks
    from .test_locator_bar_parity import generate_world
except ImportError:
    import fast_bins
    import lab
    import test_rust_parity as base
    import test_server_knockback_parity as players
    from paired_captures import Captures, stop_server
    from test_dedicated_server_parity import Server, wait_ticks
    from test_locator_bar_parity import generate_world

NAME = 'server-end-portal-parity'
PLAYER = 'Alice'
END = 'execute in minecraft:the_end run '
BOX = 'minecraft:shulker_box{Items:[{Slot:0b,id:"minecraft:diamond",count:5}]}'
DROPPED = ',nbt={Item:{id:"minecraft:shulker_box"}}'
FULL = ',nbt={Item:{id:"minecraft:shulker_box",components:{"minecraft:container":[{item:{count:5}}]}}}'
# Inside, on the rim of and outside the podium, from well under it to over it.
COLUMNS = [(3, 0), (-3, 0), (0, 3), (1, 1), (2, 2), (4, 0), (5, 5)]
LOW, HIGH = 50, 90
AT_SPAWN = ['air', 'chest', 'smooth_stone_slab', 'enchanting_table', 'oak_leaves[persistent=true]', 'water']
HEIGHTS = ['world_surface', 'motion_blocking', 'motion_blocking_no_leaves', 'ocean_floor']
COLUMNS_OVER = [("the Nether's roof", 'the_nether', '4 0 4'), ('a block above the roof', 'the_nether', '8 0 8'),
                ('an empty column', 'the_end', '404 0 404')]


def ask(server, command, reply, timeout=60):
    """The console's answer to `command` that matches `reply`."""
    start = len(server.lines)
    server.console(command)
    deadline = time.time() + timeout
    while time.time() < deadline:
        for line in server.lines[start:]:
            if match := re.search(reply, line):
                return match.group(0)
        if server.eof:
            break
        time.sleep(0.02)
    raise AssertionError(f'{server.log_path.name}: no answer to {command!r}: {server.lines[start:][-5:]}')


def count(server, selector, dimension='the_end'):
    """How many entities of one dimension `selector` matches."""
    answer = ask(server, f'execute in minecraft:{dimension} if entity @e[distance=0..,{selector}]',
                 r'Test passed\. Count: \d+|Test passed|Test failed')
    return int(answer.rsplit(' ', 1)[-1]) if 'Count' in answer else int('passed' in answer)


def until(server, what, done, ticks=600):
    for _ in range(ticks // 5):
        if done():
            return
        wait_ticks(server, 5)
    raise AssertionError(f'{server.log_path.name}: {what} did not happen in {ticks} ticks')


def run_side(label, server_command, client_command, build, world, captures=None):
    captures = captures or Captures()
    directory = build / label
    port = players.server_dir(directory, world)
    found = {}
    server = Server(server_command, directory, label)
    try:
        captures.track(server.process, f'{label} server', server.log_path)
        server.wait_for(r'Done \(')
        with players.script_client(label, client_command, port, build / f'{label}.txt', captures, 60) as (client, _):
            client.stdin.write(f'join {PLAYER}\n')
            client.stdin.flush()
            server.wait_for(rf'{PLAYER} joined the game', timeout=120)
            wait_ticks(server, 40)
            server.console(f'gamemode creative {PLAYER}')
            server.console(END + 'forceload add -16 -16 31 31')
            server.console(END + 'setblock 20 99 0 minecraft:obsidian')
            server.console(END + f'tp {PLAYER} 20.5 100 0.5')
            until(server, 'the dragon', lambda: count(server, 'type=minecraft:ender_dragon') == 1)
            wait_ticks(server, 40)
            for x, z in COLUMNS:
                server.console(END + f'fill {x} {LOW} {z} {x} {HIGH} {z} {BOX}')
            wait_ticks(server, 5)
            server.console(END + 'kill @e[type=minecraft:item]')
            server.console(END + 'kill @e[type=minecraft:ender_dragon]')
            heights = range(LOW, HIGH)
            portal = []

            def lit():
                portal[:] = [y for y in heights if 'passed' in ask(
                    server, f'execute in minecraft:the_end if block 0 {y} 1 minecraft:end_portal', r'Test (passed|failed)')]
                return portal
            until(server, 'the exit portal', lit)
            wait_ticks(server, 10)
            found['portal'] = list(portal)
            # Some fall into the portal they made way for, and are at the world's spawn by now.
            for name, nbt in [('dropped', DROPPED), ('dropped with contents', FULL)]:
                found[name] = sum(count(server, 'type=minecraft:item' + nbt, d) for d in ('the_end', 'overworld'))
            server.console('kill @e[type=minecraft:item]')
            for x, z in COLUMNS:
                found[f'standing at {x} {z}'] = ask(
                    server, END + f'fill {x} {LOW} {z} {x} {HIGH} {z} minecraft:air replace minecraft:shulker_box',
                    r'Successfully filled \d+ block|No blocks were filled')
            server.console(END + 'kill @e[type=minecraft:item]')
            server.console('execute in minecraft:the_nether run forceload add 0 0')
            server.console(END + 'forceload add 400 400')
            wait_ticks(server, 20)
            server.console('execute in minecraft:the_nether run setblock 8 200 8 minecraft:stone')
            for height in HEIGHTS:
                for name, dimension, column in COLUMNS_OVER:
                    server.console(f'execute in minecraft:{dimension} positioned {column} positioned over {height} run '
                                   'summon minecraft:marker ~ ~ ~ {Tags:["over"]}')
                    found[f'{height} over {name}'] = players.server_data(server, '@e[tag=over,limit=1]', 'Pos[1]')
                    server.console('kill @e[tag=over]')
                    wait_ticks(server, 1)
            for block in AT_SPAWN:
                server.console(f'setblock 0 -60 0 minecraft:{block}')
                server.console(END + f'summon minecraft:item 0.5 {portal[0]}.2 1.5 '
                               '{NoGravity:1b,Tags:["home"],Item:{id:"minecraft:stone",count:1}}')
                arrived = 'execute in minecraft:overworld if entity @e[distance=0..,tag=home]'
                until(server, f'the arrival on {block}', lambda: 'passed' in ask(server, arrived, r'Test (passed|failed)'))
                # Leaves push the item out of them to a side at random: the height is what counts.
                found[f'arrives on {block}'] = players.server_data(server, '@e[tag=home,limit=1]', 'Pos[1]')
                server.console('kill @e[tag=home]')
                wait_ticks(server, 5)
    finally:
        stop_server(server, captures)
    return found


def main():
    lock, jars, libraries = base.verify_artifacts()
    build = lab.LOCAL / NAME
    build.mkdir(parents=True, exist_ok=True)
    classes = build / 'classes'
    shutil.rmtree(classes, ignore_errors=True)
    classes.mkdir()
    dependencies = os.pathsep.join(map(str, [jars['server'], *libraries]))
    java = lab.ROOT / 'mods/horizon/src/test/java'
    subprocess.run(['javac', '--release', str(lock['minecraft']['java_major']), '-proc:none', '-nowarn', '-sourcepath',
                    java, '-cp', dependencies, '-d', classes, java / 'dev/horizonlab/parity/KnockbackClient.java'],
                   cwd=lab.ROOT, check=True, capture_output=True)
    subprocess.run(fast_bins.command('horizon-client'), cwd=lab.ROOT, check=True, capture_output=True)
    metadata = json.loads(subprocess.check_output(['cargo', 'metadata', '--no-deps', '--format-version', '1'],
                                                  cwd=lab.ROOT, text=True))
    binary = Path(metadata['target_directory']) / 'fast' / ('horizon-client.exe' if os.name == 'nt' else 'horizon-client')
    vanilla_server = ['java', '-Xmx2g', '-Duser.timezone=UTC', '-cp', dependencies, 'net.minecraft.server.Main', 'nogui']
    horizon_server = [binary, '--resources', lab.RESOURCES, '--dedicated', '--nogui']
    client = ['java', '-Xmx1g', '-cp', str(classes) + os.pathsep + dependencies, 'dev.horizonlab.parity.KnockbackClient']
    world = generate_world(vanilla_server, build, share=True)
    vanilla, horizon = players.run_pair(run_side, vanilla_server, horizon_server, client, build, world)
    (build / 'vanilla.json').write_text(json.dumps(vanilla, indent=1))
    (build / 'horizon.json').write_text(json.dumps(horizon, indent=1))
    if not 0 < vanilla['dropped'] == vanilla['dropped with contents']:
        raise AssertionError(f'vanilla dropped no filled boxes: {vanilla}')
    differ = [f'{key}: vanilla {vanilla[key]!r}, horizon {horizon.get(key)!r}'
              for key in vanilla if vanilla[key] != horizon.get(key)]
    if differ:
        raise AssertionError(f'{len(differ)} of {len(vanilla)} differ:\n' + '\n'.join(differ))
    lab.write_json(build / 'report.json', dict(
        schema=1, minecraft=lock['minecraft']['version'], platform=platform.platform(), cases=len(vanilla),
        scope='The blocks an active End podium drops when the dragon dies, and where an item that takes the exit '
              'portal arrives over six blocks at the spawn of a flat world, and the surface heights that raids and '
              'sieges read, on dedicated servers.'))
    print(f'server end portal: {len(vanilla)} answers identical')


if __name__ == '__main__':
    try:
        main()
    except AssertionError as error:
        sys.exit(f'{NAME}: {error}')
