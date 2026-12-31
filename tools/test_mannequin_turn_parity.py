#!/usr/bin/env python3
"""Compare how a mannequin's body follows the turns and moves a server sends with vanilla.

A mannequin is a LivingEntity but no Mob, so its body has no BodyRotationControl: LivingEntity.tick turns it toward
where it walks and keeps it within 50 degrees of its look, as a player's. The Java oracle hands the client's own
packet handlers a move, a turn or a head turn, then runs the mannequin's commonTick and tick. Horizon runs its remote
client in an isolated headless process with a memory connection and gets the same packets. The yaw, the head's and
the body's are compared every tick, as angles, to a thousandth of a degree. An arm swing also turns the body: it is not covered here.
"""
import argparse
import json
import os
from pathlib import Path
import random
import struct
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
    'crates/horizon-client/src/game/entities/mannequin_turn_fixture.rs',
    'crates/horizon-client/src/game/network/remote/apply_packet.rs',
    'crates/horizon-client/src/game/network/remote/tick_entities.rs',
    'crates/horizon-client/src/mobs/control.rs',
    *(f'{JAVA}/{name}.java' for name in
      ('ParityData', 'VanillaVehicleContainerOracle', 'VanillaBoatRiderOracle', 'VanillaDisplayMotionOracle',
       'VanillaMannequinTurnOracle')),
    'tools/test_mannequin_turn_parity.py',
]


def cases():
    """[tick, way in 1/4096 of a block, packed yaw and pitch, packed head yaw]: 128 is half a turn."""
    def turned(yaw, tick=0):
        return [tick, None, [yaw, 0], yaw]
    rows = [(0, [turned(yaw)]) for yaw in (5, 21, 35, 36, 45, 64, 100, 127, -128, -64, -36, -7)]
    rows += [
        (0, [[0, None, None, 64]]),  # the head alone
        (0, [[0, None, [64, 20], None]]),  # the look alone
        (100, [turned(-100)]),  # across half a turn
        (0, [turned((8 * tick + 128) % 256 - 128, tick) for tick in range(30)]),  # a turntable
        (0, [turned(64), turned(0, 15)]),
        (0, [turned(64), [12, [8, 0, 0], None, None]]),  # a step too short to turn the body
    ]
    # Walking: forward, backward and sideways of its look, then standing again.
    rows += [(yaw, [[tick, way, None, None] for tick in range(8)])
             for yaw in (0, 40, -90) for way in ([0, 0, 900], [0, 0, -900], [900, 0, 0], [-700, 100, 350], [150, 0, 150])]
    rng = random.Random(0x3A77E)
    for _ in range(40):
        moves = []
        for tick in range(30):
            if rng.random() < .3:
                way = [rng.randint(-1500, 1500), 0, rng.randint(-1500, 1500)] if rng.random() < .5 else None
                look = [rng.randint(-128, 127), rng.randint(-64, 64)] if rng.random() < .5 else None
                moves.append([tick, way, look, rng.randint(-128, 127) if rng.random() < .5 else None])
        rows.append((rng.randint(-128, 127), moves))
    return [dict(name=f'turn-{i}', yaw=yaw, ticks=36, moves=moves) for i, (yaw, moves) in enumerate(rows)]


def same_angles(vanilla, horizon):
    """The same directions: a whole turn apart is the same one, and the head's easing may round its last bit another way."""
    degrees = [[struct.unpack('>f', bytes.fromhex(bits))[0] for bits in side] for side in (vanilla, horizon)]
    return all(abs((a - b + 180) % 360 - 180) < 1e-3 for a, b in zip(*degrees, strict=True))


def compare_outputs(inputs, native, rust):
    """The cases that differ: the input, vanilla's side and Horizon's, at the first tick that does."""
    assert [row['name'] for row in inputs] == [row['name'] for row in native] == [row['name'] for row in rust]
    out = []
    for case, n, r in zip(inputs, native, rust):
        assert len(n['ticks']) == len(r['ticks']) == case['ticks'], case
        wrong = [(tick, *pair) for tick, pair in enumerate(zip(n['ticks'], r['ticks'])) if not same_angles(*pair)]
        out += [(case, *wrong[0])] if wrong else []
    return out


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--binary', type=Path, help='use an already built client')
    parser.add_argument('--resources', type=Path, default=lab.RESOURCES)
    parser.add_argument('--java-only', action='store_true')
    args = parser.parse_args()
    lock, jars, _ = base.verify_artifacts()
    work = lab.LOCAL / 'mannequin-turn-parity'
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
         'dev.horizonlab.parity.VanillaMannequinTurnOracle', work / 'inputs.json', work / 'vanilla.json'], 'vanilla')
    native = json.loads((work / 'vanilla.json').read_text(encoding='utf-8'))
    if args.java_only:
        print(f'actual Java mannequin ticks: {len(native)} cases')
        return
    binary = args.binary
    if binary is None:
        run(fast_bins.command('horizon-client'), 'compile-rust')
        binary = lab.cargo_target() / 'fast' / ('horizon-client.exe' if os.name == 'nt' else 'horizon-client')
    with tempfile.TemporaryDirectory(prefix='hz-mannequin-turn-') as scratch:
        with (work / 'rust.log').open('w', encoding='utf-8') as log:
            try:
                run_game([str(binary.resolve()), '--headless', '--resources', str(args.resources.resolve()),
                          '--game-dir', scratch], cwd=scratch,
                         env=lab.game_env(HORIZON_MANNEQUIN_TURN_FIXTURE=str(work),
                                          HORIZON_API_DISCOVERY='http://127.0.0.1:9'),
                         stdout=log, stderr=subprocess.STDOUT, check=True, timeout=180)
            except subprocess.CalledProcessError:
                log.flush()
                print((work / 'rust.log').read_text(encoding='utf-8', errors='replace')[-4000:])
                raise
    rust = json.loads((work / 'rust.json').read_text(encoding='utf-8'))
    errors = compare_outputs(inputs, native, rust)
    if errors:
        first = '\n'.join(str(error) for error in errors[:5])
        raise AssertionError(f'{len(errors)} of {len(inputs)} cases differ from vanilla '
                             f'(input, tick, vanilla, Horizon; yaw, head, body):\n{first}')
    assert hashes == {name: lab.digest(lab.ROOT / name, 'sha256') for name in SOURCES}, 'sources changed during validation'
    lab.write_json(report, dict(minecraft=lock['minecraft']['version'], cases=len(inputs),
                                output_sha256=lab.digest(work / 'rust.json', 'sha256'),
                                source_hashes=hashes, scope=__doc__))
    print(f'mannequin turn: {len(inputs)} cases match vanilla')


if __name__ == '__main__':
    main()
