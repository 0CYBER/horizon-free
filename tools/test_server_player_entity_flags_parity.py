#!/usr/bin/env python3
"""A dedicated server's player answers the `minecraft:flags` entity predicate as on vanilla's (#20029).

A vanilla dedicated server and Horizon's each serve a copy of one flat world with a small data pack: one predicate
per `EntityFlagsPredicate` flag (`{"minecraft:flags": {"is_in_water": true}}` and so on). KnockbackClient, a player
made of vanilla's protocol code, stands on the floor, in a snow layer, in water, sprinting, swimming, sneaking, in
the air, flying and in fire, sending a position every tick as a client does. The server console then tests each
predicate on it (`execute as Alice if|unless predicate ...`), the way a data pack's tick function does: from the
console no player is the one acting, so this is the path a function's `@a` takes. Each answer comes back to the
player as `tellraw` text.

Each case's answers are compared on their own. Before that, vanilla's must be the flags the case sets up (EXPECTED),
so the cases prove what they claim. KNOWN lists the cases Horizon still gets wrong and why; one that matches again is
reported, and should leave the list.
"""
import difflib
import json
import os
from pathlib import Path
import platform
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

NAME = 'server-player-entity-flags-parity'
KNOWN = {}

# Every flag `EntityFlagsPredicate` reads but `is_baby` (a player is never one).
FLAGS = ('is_on_ground', 'is_on_fire', 'is_sneaking', 'is_sprinting', 'is_swimming', 'is_flying', 'is_in_water',
         'is_fall_flying')
# 26.3's data pack format (version.json `pack_version.data_major`).
PACK_META = {'pack': {'description': 'entity flags', 'min_format': [121, 0], 'max_format': [121, 0]}}

# The player stands at x, z 0.5 on the flat world's floor (y -60); its box, 0.6 wide, stays in column 0, 0.
FEET = -60.0
AIR = -58.0
# A glass ring around column 0, 0 keeps water from spreading over the floor.
RING = ['console fill -1 -60 -1 1 -57 1 minecraft:glass', 'console fill 0 -60 0 0 -57 0 minecraft:air']
CLEAR = ['console fill -1 -60 -1 1 -57 1 minecraft:air', 'console setblock 0 -61 0 minecraft:stone']


def stand(feet, ground, ticks=10):
    """A client's ticks in one place: a position (and the end of its tick) each server tick."""
    return [f'pos Alice 0.5 {feet} 0.5 0 0 {1 if ground else 0}', 'sleep 1'] * ticks


# name: (what is set up, then the player's ticks; what is undone after; the flags vanilla answers true)
CASES = {
    'ground': ([], [], {'is_on_ground'}),
    # The reported case: a one-layer snow block at the feet (no collision shape: the player stands on the floor).
    'snow': (['console setblock 0 -60 0 minecraft:snow'], [], {'is_on_ground'}),
    'water': ([*RING, 'console setblock 0 -60 0 minecraft:water'], [], {'is_on_ground', 'is_in_water'}),
    'sprinting': (['sprint Alice on'], ['sprint Alice off'], {'is_on_ground', 'is_sprinting'}),
    # Sprinting with the eyes under water: `Entity.updateSwimming` sets the swimming flag.
    'swimming': ([*RING, 'console fill 0 -60 0 0 -57 0 minecraft:water', 'sprint Alice on'], ['sprint Alice off'],
                 {'is_on_ground', 'is_in_water', 'is_sprinting', 'is_swimming'}),
    'sneaking': (['sneak Alice on'], ['sneak Alice off'], {'is_on_ground', 'is_sneaking'}),
    'airborne': ([], [], set()),
    # The server takes the client's flying only once the creative game mode lets the player fly.
    'flying': (['console gamemode creative Alice', 'ticks 0', 'fly Alice on'],
               ['fly Alice off', 'console gamemode survival Alice'], {'is_flying'}),
    # Last: the player keeps burning for seconds after it leaves the fire. Netherrack keeps the fire lit.
    'fire': (['console setblock 0 -61 0 minecraft:netherrack', 'console setblock 0 -60 0 minecraft:fire'], [],
             {'is_on_ground', 'is_on_fire'}),
}


def script():
    lines = []
    for name, (setup, undo, _) in CASES.items():
        airborne = name in ('airborne', 'flying')
        lines += ['step setup', *setup, 'ticks 0', *stand(AIR if airborne else FEET, not airborne),
                  f'step {name}', 'ticks 0']
        for flag in FLAGS:
            for test, answer in (('if', 'true'), ('unless', 'false')):
                lines.append(f'console execute as Alice {test} predicate harness:{flag} '
                             f'run tellraw Alice "{flag} {answer}"')
        lines += ['ticks 0', 'step setup', *undo, *CLEAR, 'ticks 0']
    return lines


def write_pack(world):
    """The data pack: `harness:<flag>` is true for a `this` entity with that flag set."""
    pack = world / 'datapacks' / 'entity_flags'
    if pack.exists():
        shutil.rmtree(pack)
    predicates = pack / 'data' / 'harness' / 'predicate'
    predicates.mkdir(parents=True)
    (pack / 'pack.mcmeta').write_text(json.dumps(PACK_META))
    for flag in FLAGS:
        (predicates / f'{flag}.json').write_text(json.dumps({
            'type': 'minecraft:entity_properties', 'entity': 'this',
            'predicate': {'minecraft:flags': {flag: True}}}))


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
                word, _, rest = line.partition(' ')
                if word == 'sleep':
                    client.stdin.flush()
                    wait_ticks(server, 1)
                elif word == 'ticks':
                    # The client has read every line before, the console has run every command before (the game
                    # clock is read through it), and what those sent the player has reached it.
                    sync()
                    wait_ticks(server, int(rest))
                    sync()
                elif word == 'console':
                    server.console(rest)
                else:
                    client.stdin.write(line + '\n')
                    client.stdin.flush()
            try:
                send('join Alice')
                server.wait_for(r'Alice joined the game', timeout=120)
                wait_ticks(server, 40)
                # No slime from the flat world's slime chunks reaches the player.
                server.console('difficulty peaceful')
                server.console('fill -3 -61 -3 3 -61 3 minecraft:stone')
                server.console('fill -3 -60 -3 3 -56 3 minecraft:air')
                for line in script():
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


def compared(label, lines):
    """Per case, the predicate answers and errors the client recorded under it. An error or a disconnection under
    any step (a setup's sync too) fails the run: the cases after it would not test what they claim."""
    cases = {}
    for line in lines:
        _, step, text = line.split(' ', 2)
        case = step.removeprefix('step=')
        if text.startswith(('error', 'disconnected')):
            raise AssertionError(f'{label}: the client recorded {text!r} at {step}')
        if case in CASES and text.startswith('chat '):
            cases.setdefault(case, []).append(text)
    return cases


def answered_true(replies):
    """The flags a case's replies answer true, or None unless every flag is answered exactly once."""
    answers = {}
    for text in replies:
        words = text.split()
        if len(words) == 3 and words[0] == 'chat' and words[1] in FLAGS and words[2] in ('true', 'false'):
            answers.setdefault(words[1], []).append(words[2])
    if sorted(answers) != sorted(FLAGS) or any(len(a) != 1 for a in answers.values()):
        return None
    return {flag for flag, (answer,) in answers.items() if answer == 'true'}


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
    write_pack(world)
    vanilla = compared('vanilla', run_side('vanilla', vanilla_server, client, build, world))
    horizon = compared('horizon', run_side('horizon', horizon_server, client, build, world))
    differ, fixed = [], []
    for case, (_, _, expected) in CASES.items():
        want, got = vanilla.get(case, []), horizon.get(case, [])
        print(f'{"same  " if want == got else "DIFFER"} {case}: vanilla {sorted(answered_true(want) or [])}'
              + ('' if want == got else f' horizon {sorted(answered_true(got) or [])}'))
        if answered_true(want) != expected:
            raise AssertionError(f'{case}: vanilla did not answer the flags the case sets up '
                                 f'({sorted(expected)}): {want}')
        if want == got:
            if case in KNOWN:
                fixed.append(case)
        elif case not in KNOWN:
            differ.append(f'{case}:\n' + '\n'.join(difflib.unified_diff(want, got, 'vanilla', 'horizon', n=1, lineterm='')))
    if fixed:
        print('matching vanilla now, take them out of KNOWN: ' + ', '.join(fixed))
    if differ:
        raise AssertionError(f'{len(differ)} cases differ (see {build}/vanilla.txt and horizon.txt):\n'
                             + '\n'.join(differ)[:8000])
    lab.write_json(report, dict(
        schema=1, minecraft=lock['minecraft']['version'], platform=platform.platform(),
        java=subprocess.check_output(['java', '--version'], text=True).splitlines()[0],
        cases=len(CASES), known=sorted(KNOWN), output_sha256=lab.digest(build / 'horizon.txt', 'sha256'),
        scope='A survival vanilla-codec player on a dedicated server on the floor, in a snow layer, in water, '
              'sprinting, swimming, sneaking, in the air, flying and in fire: each minecraft:flags flag a console '
              '`execute if predicate` reads of it.'))
    print(f'server player entity flags: {len(CASES) - len(KNOWN)} of {len(CASES)} cases identical')


if __name__ == '__main__':
    try:
        main()
    except AssertionError as error:
        sys.exit(f'{NAME}: {error}')
