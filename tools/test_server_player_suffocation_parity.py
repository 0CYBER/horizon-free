#!/usr/bin/env python3
"""A player's head in a block hurts them on a dedicated server as on vanilla's, seen by a vanilla client.

A vanilla dedicated server and Horizon's each serve a copy of one flat world. KnockbackClient, a player made of
vanilla's protocol code, stands in survival with its feet in air and a block set in the cell at its eyes
(`Entity.isInWall`: the 1e-6-tall eye box, 0.8 of the body wide). LivingEntity.baseTick hurts it 1 `in_wall` a tick,
which the hurt cooldown spaces to one hit in ten ticks: its health, read after it stood there 15 server ticks sending a
position every tick as a client does, is below 20 in a block that `isSuffocating` and whose collision shape reaches
the eyes, and 20 otherwise.

The blocks: stone and glass (the controls: a full render cube, and a full collision cube that is not suffocating), a
closed shulker box (`noOcclusion`, suffocating while closed), and farmland, a dirt path, soul sand and mud, which are
lower than a block and suffocate always (#16643). One more case floats the player so that its eyes are just above
the top of farmland's 15/16-tall shape: not in the wall. Natural regeneration is off and the server peaceful (no
slime attacks), so health moves only by this.

Each case is compared on its own, with each health read as full (20) or hurt: how many hits land in the 15 ticks
depends on where the cooldown falls against the client's ticks, so the count is not compared. KNOWN lists the cases Horizon still gets wrong and why; one that matches again is
reported, and should leave the list.
"""
import difflib
import json
import os
from pathlib import Path
import platform
import re
import shutil
import subprocess
import sys

try:
    from . import fast_bins, lab, test_rust_parity as base
    from .test_dedicated_server_parity import Server, wait_ticks
    from .test_locator_bar_parity import ClientOutput, generate_world
    from .test_server_knockback_parity import SYNC_TIMEOUT, server_dir
except ImportError:
    import fast_bins
    import lab
    import test_rust_parity as base
    from test_dedicated_server_parity import Server, wait_ticks
    from test_locator_bar_parity import ClientOutput, generate_world
    from test_server_knockback_parity import SYNC_TIMEOUT, server_dir

NAME = 'server-player-suffocation-parity'
KNOWN = {}

# The player stands at x, z 0.5 on the flat world's floor (y -60); a standing player's eyes are 1.62 up, at -58.38,
# in the cell at y -59, 0.62 into it, and the 0.48-wide eye box stays inside column 0, 0.
FEET = -60.0
EYE_CELL = (0, -59, 0)
# Feet 0.03 above farmland's top less the eye height: the eyes at -58.03, above its 15/16 top at -58.0625.
ABOVE_FARMLAND = -59.65
CASES = {}
for name, block, feet in (
        ('stone', 'stone', FEET),
        ('glass', 'glass', FEET),
        ('shulker_box', 'shulker_box', FEET),
        ('red_shulker_box', 'red_shulker_box', FEET),
        ('farmland', 'farmland', FEET),
        ('dirt_path', 'dirt_path', FEET),
        ('soul_sand', 'soul_sand', FEET),
        ('mud', 'mud', FEET),
        ('farmland-under-eyes', 'farmland', ABOVE_FARMLAND)):
    cell = ' '.join(map(str, EYE_CELL))
    # A client sends its position (and ends its tick) every tick it plays: the player stays put for 15 server ticks.
    stand = [f'pos Alice 0.5 {feet} 0.5 0 0 {1 if feet == FEET else 0}', 'sleep 1'] * 15
    CASES[name] = [
        'step setup', f'cmd Alice setblock {cell} minecraft:air', f'cmd Alice tp @s 0.5 {feet} 0.5 0 0',
        *stand[:6],
        'cmd Alice effect give @s minecraft:instant_health 1 5 true', 'ticks 25',
        f'step {name}', 'cmd Alice data get entity @s Health',
        f'cmd Alice setblock {cell} minecraft:{block}', 'ticks 0', *stand,
        'cmd Alice data get entity @s Health', f'cmd Alice execute if block {cell} minecraft:{block}',
        'step setup', f'cmd Alice setblock {cell} minecraft:air']


def run_side(label, server_command, client_command, build, world):
    directory = build / label
    port = server_dir(directory, world)
    out = build / f'{label}.txt'
    out.unlink(missing_ok=True)
    server = Server(server_command, directory, label)
    try:
        server.wait_for(r'Done \(')
        with (build / f'{label}-client.log').open('w') as log:
            client = subprocess.Popen([*map(str, client_command), '127.0.0.1', str(port), str(out)], cwd=lab.ROOT,
                                      stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True)
            output = ClientOutput(client, log, f'{label} (see {build}/{label}-client.log)')

            def sync():
                client.stdin.write('sync Alice\n')
                client.stdin.flush()
                output.expect('synced Alice', SYNC_TIMEOUT)

            def send(line):
                word = line.split()[0]
                if word == 'sleep':
                    client.stdin.flush()
                    wait_ticks(server, 1)
                elif word == 'ticks':
                    sync()
                    wait_ticks(server, int(line.split()[1]))
                    sync()
                else:
                    client.stdin.write(line + '\n')
                    client.stdin.flush()
            try:
                send('join Alice')
                server.wait_for(r'Alice joined the game', timeout=120)
                wait_ticks(server, 40)
                server.console('gamerule natural_health_regeneration false')
                # No slime from the flat world's slime chunks attacks the player in a case (it did on vanilla's
                # side): peaceful still hurts a player in a wall.
                server.console('difficulty peaceful')
                server.console('fill -3 -61 -3 3 -61 3 minecraft:stone')
                server.console('fill -3 -60 -3 3 -56 3 minecraft:air')
                for lines in CASES.values():
                    for line in lines:
                        send(line)
                send('end')
                client.stdin.close()
                output.drain(120)
                client.wait(timeout=10)
            finally:
                if client.poll() is None:
                    client.kill()
    finally:
        server.stop()
    if not out.exists():
        raise AssertionError(f'{label}: the client wrote no transcript (see {build}/{label}-client.log)')
    return out.read_text(encoding='utf-8').splitlines()


def compared(lines):
    """Per case, the replies and events the client recorded under it."""
    cases = {}
    for line in lines:
        _, step, text = line.split(' ', 2)
        case = step.removeprefix('step=')
        if case in CASES and text.startswith(('chat ', 'error', 'disconnected')):
            cases.setdefault(case, []).append(re.sub(HEALTH, full_or_hurt, text))
    return cases


# A Health read (`... has the following entity data: 18.0f`); `compared` keeps only whether it is full or hurt.
HEALTH = r'(has the following entity data: )(-?[\d.]+)f'


def full_or_hurt(found):
    return found.group(1) + ('full' if float(found.group(2)) >= 20.0 else 'hurt')


def health(replies, index):
    """The `index`th Health read of a case, 'full' or 'hurt', or None."""
    reads = [found.group(1) for text in replies
             if (found := re.search(r'has the following entity data: (full|hurt)\b', text))]
    return reads[index] if len(reads) > index else None


def main():
    lock, jars, libraries = base.verify_artifacts()
    build = lab.LOCAL / NAME
    build.mkdir(parents=True, exist_ok=True)
    report = build / 'report.json'
    report.unlink(missing_ok=True)
    oracle = lab.ROOT / 'mods/horizon/src/test/java/dev/horizonlab/parity/KnockbackClient.java'
    classes = build / 'classes'
    shutil.rmtree(classes, ignore_errors=True)
    classes.mkdir()
    dependencies = os.pathsep.join(map(str, [jars['server'], *libraries]))
    subprocess.run(['javac', '--release', str(lock['minecraft']['java_major']), '-proc:none', '-nowarn', '-sourcepath',
                    lab.ROOT / 'mods/horizon/src/test/java', '-cp', dependencies, '-d', classes, oracle],
                   cwd=lab.ROOT, check=True, capture_output=True)
    subprocess.run(fast_bins.command('horizon-client'),
                   cwd=lab.ROOT, check=True, capture_output=True)
    metadata = json.loads(subprocess.check_output(['cargo', 'metadata', '--no-deps', '--format-version', '1'],
                                                  cwd=lab.ROOT, text=True))
    binary = Path(metadata['target_directory']) / 'fast' / ('horizon-client.exe' if os.name == 'nt' else 'horizon-client')
    vanilla_server = ['java', '-Xmx2g', '-Duser.timezone=UTC', '-cp', dependencies, 'net.minecraft.server.Main', 'nogui']
    horizon_server = [binary, '--resources', lab.RESOURCES, '--dedicated', '--nogui']
    client = ['java', '-Xmx1g', '-cp', str(classes) + os.pathsep + dependencies, 'dev.horizonlab.parity.KnockbackClient']

    world = generate_world(vanilla_server, build)
    vanilla = compared(run_side('vanilla', vanilla_server, client, build, world))
    horizon = compared(run_side('horizon', horizon_server, client, build, world))
    differ, fixed = [], []
    for case in CASES:
        want, got = vanilla.get(case, []), horizon.get(case, [])
        print(f'{"same  " if want == got else "DIFFER"} {case}: vanilla {want}' + ('' if want == got else f' horizon {got}'))
        if not want or any(line.startswith(('error', 'disconnected')) for line in want):
            raise AssertionError(f'{case}: vanilla recorded nothing or failed: {want}')
        if health(want, 0) != 'full':
            raise AssertionError(f'{case}: vanilla\'s player did not start at full health: {want}')
        if want == got:
            if case in KNOWN:
                fixed.append(case)
        elif case not in KNOWN:
            differ.append(f'{case}:\n' + '\n'.join(difflib.unified_diff(want, got, 'vanilla', 'horizon', n=1, lineterm='')))
    # The cases prove the predicate only if vanilla's wall hurts and its glass does not.
    stone, glass = health(vanilla.get('stone', []), 1), health(vanilla.get('glass', []), 1)
    if stone != 'hurt' or glass != 'full':
        raise AssertionError(f'the controls did not hold on vanilla: stone {vanilla.get("stone")} '
                             f'glass {vanilla.get("glass")}')
    if fixed:
        print('matching vanilla now, take them out of KNOWN: ' + ', '.join(fixed))
    if differ:
        raise AssertionError(f'{len(differ)} cases differ (see {build}/vanilla.txt and horizon.txt):\n'
                             + '\n'.join(differ)[:8000])
    lab.write_json(report, dict(
        schema=1, minecraft=lock['minecraft']['version'], platform=platform.platform(),
        java=subprocess.check_output(['java', '--version'], text=True).splitlines()[0],
        cases=len(CASES), known=sorted(KNOWN), output_sha256=lab.digest(build / 'horizon.txt', 'sha256'),
        scope='A survival vanilla-codec player on a dedicated server with stone, glass, a closed shulker box, '
              'farmland, a dirt path, soul sand or mud at its eyes, and with its eyes just above farmland: the '
              'in-wall hurt read from its health.'))
    print(f'server player suffocation: {len(CASES) - len(KNOWN)} of {len(CASES)} cases identical')


if __name__ == '__main__':
    try:
        main()
    except AssertionError as error:
        sys.exit(f'{NAME}: {error}')
