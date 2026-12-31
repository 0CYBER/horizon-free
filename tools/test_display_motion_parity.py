#!/usr/bin/env python3
"""Compare where a display sits on what it rides, how it eases to its moves, and what each frame shows of it, with vanilla.

Servers put names, models and seats together out of displays that ride interactions, armor stands, dropped
items and other entities, and move them with a teleport_duration. The Java oracle creates each vehicle, seats
an item display on it (Entity.positionRider) and, for the moves, hands the client's own handleMoveEntity a
position, a rotation or both before the commonTick and rideTick of each tick. Horizon runs its remote client in
an isolated headless process with a memory connection: the same entities, metadata, attributes, passengers and
moves come in as packets. Positions and angles are compared bit for bit.

For the frames, a block or item display is sent metadata at some ticks, and a frame is drawn before and after each
one: what a display shows changes at its next tick, and nothing shows before the first. The oracle submits the
display's state through DisplayRenderer.submit; Horizon draws it with the geometry of its own frames. What is drawn
and the box of its cube are compared.
"""
import argparse
import json
import os
from pathlib import Path
import subprocess
import tempfile
try:
    from . import fast_bins, lab, test_rust_parity as base, test_model_baking_parity as baking
    from .integration_env import run_game
except ImportError:
    import fast_bins
    import lab
    import test_rust_parity as base
    import test_model_baking_parity as baking
    from integration_env import run_game

JAVA = 'mods/horizon/src/test/java/dev/horizonlab/parity'
SOURCES = [
    'crates/horizon-client/src/entities.rs',
    'crates/horizon-client/src/entities/armor_stand.rs',
    'crates/horizon-client/src/game/entities/display_motion_fixture.rs',
    'crates/horizon-client/src/game/entities/passengers.rs',
    'crates/horizon-client/src/game/entities/text_displays.rs',
    'crates/horizon-client/src/game/items/interactions.rs',
    'crates/horizon-client/src/game/network/remote/apply_packet.rs',
    'crates/horizon-client/src/game/network/remote/entities.rs',
    'crates/horizon-client/src/game/network/remote/tick_entities.rs',
    'crates/horizon-client/src/game/network/remote_vehicles/passengers.rs',
    'crates/horizon-client/src/game/network/remote_objects.rs',
    *(f'{JAVA}/{name}.java' for name in
      ('ParityData', 'VanillaVehicleContainerOracle', 'VanillaBoatRiderOracle', 'VanillaDisplayMotionOracle')),
    'tools/test_display_motion_parity.py',
]


def cases():
    """Every kind of vehicle an entity's own height decides the seat of, then moves eased over 0 to 80 ticks."""
    # An interaction whose size is never sent keeps its type's: passengers at its feet, not 1 above.
    seats = [dict(vehicle='minecraft:interaction')]
    seats += [dict(vehicle='minecraft:interaction', height=height)
              for height in (0., .25, 1., 1.5, 3.1, -.5, -1.875)]
    # ArmorStand.DATA_CLIENT_FLAGS: 1 is small, 16 a marker.
    seats += [dict(vehicle='minecraft:armor_stand', flags=flags, scale=scale)
              for flags in (0, 1, 16) for scale in (1., .5, .0625, 2.75, 16.)]
    seats += [dict(vehicle=f'minecraft:{kind}') for kind in
              ('item', 'area_effect_cloud', 'experience_orb', 'snowball', 'text_display', 'item_display')]
    # [tick, way in 1/4096 of a block, packed yaw and pitch]: a server only ever turns a passenger.
    turns = [
        [[0, None, [64, 0]]],
        [[1, None, [-100, 40]]],
        [[0, None, [64, 32]], [2, None, [-120, -60]]],
        [[0, None, [10, 5]], [1, None, [10, 5]], [4, None, [127, 64]]],  # the same target twice
        [[0, None, [0, 100]], [3, None, [0, -128]]],  # past straight down, then up
        [[tick, None, [(48 * tick + 128) % 256 - 128, 0]] for tick in range(12)],  # round and round
    ]
    both = [
        [[0, [4096, -2048, 77], [64, 32]]],
        [[0, [4096, 8192, 0], [10, 5]], [1, [0, 0, 0], [10, 5]], [2, [0, 0, 0], None], [3, None, [10, 5]]],
        [[0, [1234, -4321, 77], None], [2, [0, 500, 0], None]],
        [[0, None, [64, 32]], [1, [4096, 0, 0], None]],
    ]
    moves = [dict(rides=rides, duration=duration, ticks=16, moves=packets)
             for duration in (0, 1, 2, 3, 7, 80)
             for rides, sequences in ((True, turns), (False, turns + both)) for packets in sequences]
    # [tick, metadata]: what a display is sent before that tick. Both blocks (and both items) are full cubes.
    small, wide = [.02, .02, .02], [3., 1., .5]
    sequences = [
        [],
        [[0, dict(show=0, scale=small)]],
        [[0, dict(show=0)], [1, dict(scale=small, translation=[0., 2., 0.])]],
        [[0, dict(show=0, scale=small)], [2, dict(show=1, scale=wide)]],
        [[0, dict(show=0, scale=small)], [2, dict(show=1)]],
        # Sent once the display has ticked: there is nothing to interpolate from yet.
        [[2, dict(show=0, scale=small, duration=4)]],
        [[2, dict(duration=4)], [3, dict(show=0, scale=small)]],
        [[0, dict(show=0, scale=small)], [1, dict(scale=wide, delay=0, duration=3)], [3, dict(show=1)]],
        [[0, dict(show=0, scale=small, delay=0, duration=2)], [2, dict(show=1, scale=wide, delay=1)]],
    ]
    frames = [dict(kind=kind, ticks=7, sent=sent) for kind in ('block', 'item') for sent in sequences]
    for kind, rows in (('seat', seats), ('move', moves), ('frame', frames)):
        for i, row in enumerate(rows):
            row['name'] = f'{kind}-{i}'
    return dict(seats=seats, moves=moves, frames=frames)


def same_frame(n, r):
    """Vanilla multiplies the cube by the pose in another order than Horizon: its box may be a rounding away."""
    if n is None or r is None:
        return n is r
    return n['show'] == r['show'] and all(abs(a - b) < 1e-5 for a, b in zip(n['box'], r['box'], strict=True))


def compare_outputs(inputs, native, rust):
    """The seats, moves and frames that differ: the input, vanilla's side and Horizon's, at the first that does."""
    out = dict(seats=[], moves=[], frames=[])
    for part, differ in out.items():
        names = [row['name'] for row in inputs[part]]
        assert names == [row['name'] for row in native[part]] == [row['name'] for row in rust[part]], part
        for case, n, r in zip(inputs[part], native[part], rust[part]):
            if part == 'seats' and n != r:
                differ.append((case, n['position'], r['position']))
            elif part == 'frames':
                assert len(n['frames']) == len(r['frames']) == 2 * case['ticks'], case
                wrong = [(frame, *pair) for frame, pair in enumerate(zip(n['frames'], r['frames']))
                         if not same_frame(*pair)]
                differ += [(case, *wrong[0])] if wrong else []
            elif n != r:
                assert len(n['ticks']) == len(r['ticks']) == case['ticks'], case
                differ.append((case, *next((tick, *pair) for tick, pair in enumerate(zip(n['ticks'], r['ticks']))
                                           if pair[0] != pair[1])))
    return out


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--binary', type=Path, help='use an already built client')
    parser.add_argument('--resources', type=Path, default=lab.RESOURCES)
    parser.add_argument('--java-only', action='store_true')
    args = parser.parse_args()
    lock, jars, _ = base.verify_artifacts()
    work = lab.LOCAL / 'display-motion-parity'
    work.mkdir(parents=True, exist_ok=True)
    report = work / 'report.json'
    for output in (report, work / 'vanilla.json', work / 'rust.json'):
        output.unlink(missing_ok=True)
    hashes = {name: lab.digest(lab.ROOT / name, 'sha256') for name in SOURCES}
    inputs = cases()
    lab.write_json(work / 'inputs.json', inputs)
    classes = work / 'classes'
    classes.mkdir(exist_ok=True)
    dependencies = os.pathsep.join(map(str, [jars['client'], *baking.client_libraries()]))

    def run(command, name):
        with (work / f'{name}.log').open('w', encoding='utf-8') as log:
            result = subprocess.run(list(map(str, command)), cwd=lab.ROOT, stdout=log,
                                    stderr=subprocess.STDOUT, timeout=1800)
        if result.returncode:
            raise RuntimeError(f'{name} failed: {(work / f"{name}.log").read_text(encoding="utf-8")[-4000:]}')
    run(['javac', '--release', lock['minecraft']['java_major'], '-proc:none', '-nowarn',
         '-sourcepath', lab.ROOT / 'mods/horizon/src/test/java', '-cp', dependencies, '-d', classes,
         *(lab.ROOT / name for name in SOURCES if name.endswith('.java'))], 'compile-java')
    run(['java', '-cp', str(classes) + os.pathsep + dependencies,
         'dev.horizonlab.parity.VanillaDisplayMotionOracle', work / 'inputs.json', work / 'vanilla.json'], 'vanilla')
    native = json.loads((work / 'vanilla.json').read_text(encoding='utf-8'))
    count = ' and '.join(f'{len(rows)} {part}' for part, rows in inputs.items())
    if args.java_only:
        print(f'actual Java entity methods: {count}')
        return
    binary = args.binary
    if binary is None:
        run(fast_bins.command('horizon-client'), 'compile-rust')
        binary = lab.cargo_target() / 'fast' / ('horizon-client.exe' if os.name == 'nt' else 'horizon-client')
    with tempfile.TemporaryDirectory(prefix='hz-display-motion-') as scratch:
        with (work / 'rust.log').open('w', encoding='utf-8') as log:
            try:
                run_game([str(binary.resolve()), '--headless', '--resources', str(args.resources.resolve()),
                          '--game-dir', scratch], cwd=scratch,
                         env=lab.game_env(HORIZON_DISPLAY_MOTION_FIXTURE=str(work),
                                          HORIZON_API_DISCOVERY='http://127.0.0.1:9'),
                         stdout=log, stderr=subprocess.STDOUT, check=True, timeout=180)
            except subprocess.CalledProcessError:
                log.flush()
                print((work / 'rust.log').read_text(encoding='utf-8', errors='replace')[-4000:])
                raise
    rust = json.loads((work / 'rust.json').read_text(encoding='utf-8'))
    errors = compare_outputs(inputs, native, rust)
    if any(errors.values()):
        wrong = ' and '.join(f'{len(rows)} of {len(inputs[part])} {part}' for part, rows in errors.items())
        first = '\n'.join(str(row) for rows in errors.values() for row in rows[:3])
        raise AssertionError(f'{wrong} differ from vanilla (input, tick, vanilla, Horizon):\n{first}')
    assert hashes == {name: lab.digest(lab.ROOT / name, 'sha256') for name in SOURCES}, 'sources changed during validation'
    lab.write_json(report, dict(minecraft=lock['minecraft']['version'], seats=len(inputs['seats']),
                                moves=len(inputs['moves']), frames=len(inputs['frames']),
                                output_sha256=lab.digest(work / 'rust.json', 'sha256'),
                                source_hashes=hashes, scope=__doc__))
    print(f'display motion: {count} match vanilla')


if __name__ == '__main__':
    main()
