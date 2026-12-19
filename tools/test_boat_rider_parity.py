#!/usr/bin/env python3
"""Compare passenger authority through actual vanilla and Horizon client paths.

The Java oracle runs AbstractBoat.tick, LocalPlayer.rideTick and sendChanges with
real first/second passenger identities. Only empty-world lifecycle, collision
movement and packet transport are stand-ins. Horizon runs its remote passenger
handler, object ticker, ride tick, outgoing vehicle packets and item-use gate in
an isolated headless process with a memory connection. No desktop input is used.

The contract compares ownership, packet counts, interpolation dispatch, hands,
the boat's spin and every velocity component exactly, so the steering push
(controlBoat's Mth.sin/Mth.cos table lookup) of a turning, paddling boat is
compared over up to four ticks. The oracle's move is a no-op, so this is not a
full trajectory comparison.
"""
import argparse
import itertools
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

SOURCES = [
    'crates/horizon-client/src/game.rs',
    'crates/horizon-client/src/game/entities/boat_rider_fixture.rs',
    'crates/horizon-client/src/game/network/remote_vehicles.rs',
    'crates/horizon-client/src/game/network/remote/apply_packet.rs',
    'crates/horizon-client/src/game/network/remote/entities.rs',
    'crates/horizon-client/src/game/entities/boats/mod.rs',
    'crates/horizon-client/src/game/network/remote_objects.rs',
    'crates/horizon-client/src/game/items/hand.rs',
    'mods/horizon/src/test/java/dev/horizonlab/parity/VanillaBoatRiderOracle.java',
    'mods/horizon/src/test/java/dev/horizonlab/parity/ParityData.java',
    'mods/horizon/src/test/java/dev/horizonlab/parity/VanillaVehicleContainerOracle.java',
    'tools/test_boat_rider_parity.py',
]


def cases():
    out = []
    for keys in itertools.product((False, True), repeat=4):
        for velocity, spin in (([0., 0., 0.], 0.), ([.125, -.0625, -.25], .125)):
            for first in ([False], [True], [True, False, False, True], [False, True, False]):
                out.append(dict(name=f'rider-{len(out)}', keys=keys, velocity=velocity,
                                spin=spin, first=first, mob=False, event=0))
    for keys in itertools.product((False, True), repeat=4):
        out.append(dict(name=f'mob-first-{len(out)}', keys=keys, velocity=[.125, -.0625, -.25],
                        spin=.125, first=[False, False], mob=True, event=0))
    for event, first, mob in itertools.product((71, 72), ([False], [True], [True, False, True]), (False, True)):
        out.append(dict(name=f'bubble-{len(out)}', keys=[False, False, True, False],
                        velocity=[.125, -.0625, -.25], spin=.125, first=first, mob=mob, event=event))
    return out



def compare_outputs(inputs, native, rust):
    assert len(native) == len(rust) == len(inputs)
    for case, n, r in zip(inputs, native, rust):
        assert len(n['steps']) == len(r['steps']) == len(case['first'])
    return [(case['name'], n, r) for case, n, r in zip(inputs, native, rust) if n != r]


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--binary', type=Path, help='use an already built client')
    parser.add_argument('--resources', type=Path, default=lab.RESOURCES)
    parser.add_argument('--java-only', action='store_true')
    args = parser.parse_args()
    lock, jars, _ = base.verify_artifacts()
    work = lab.LOCAL / 'boat-rider-parity'
    work.mkdir(parents=True, exist_ok=True)
    report = work / 'report.json'
    report.unlink(missing_ok=True)
    hashes = {name: lab.digest(lab.ROOT / name, 'sha256') for name in SOURCES}
    inputs = cases()
    lab.write_json(work / 'inputs.json', inputs)
    classes = work / 'classes'
    classes.mkdir(exist_ok=True)
    sources = lab.ROOT / 'mods/horizon/src/test/java'
    package = sources / 'dev/horizonlab/parity'
    dependencies = os.pathsep.join(map(str, [jars['client'], *baking.client_libraries()]))

    def run(command, name):
        with (work / f'{name}.log').open('w', encoding='utf-8') as log:
            result = subprocess.run(list(map(str, command)), cwd=lab.ROOT, stdout=log,
                                    stderr=subprocess.STDOUT, timeout=1800)
        if result.returncode:
            raise RuntimeError(f'{name} failed: {(work / f"{name}.log").read_text(encoding="utf-8")[-4000:]}')
    run(['javac', '--release', lock['minecraft']['java_major'], '-proc:none', '-nowarn',
         '-sourcepath', sources, '-cp', dependencies, '-d', classes,
         *(package / f'{name}.java' for name in
           ('ParityData', 'VanillaVehicleContainerOracle', 'VanillaBoatRiderOracle'))], 'compile-java')
    run(['java', '-cp', str(classes) + os.pathsep + dependencies,
         'dev.horizonlab.parity.VanillaBoatRiderOracle', work / 'inputs.json', work / 'vanilla.json'], 'vanilla')
    packet_trace = json.loads((work / 'vanilla-packets.json').read_text(encoding='utf-8'))
    assert packet_trace == dict(unknown=[2], replacement=[4], ejected=True, detached=True,
                                carried_detached=True, remaining=5, unrelated=3,
                                ghast_timeout=0, dismount=False), packet_trace
    if args.java_only:
        print(f'actual Java passenger methods: {len(inputs)} cases')
        return
    binary = args.binary
    if binary is None:
        run(fast_bins.command('horizon-client'), 'compile-rust')
        binary = lab.cargo_target() / 'fast' / ('horizon-client.exe' if os.name == 'nt' else 'horizon-client')
    with tempfile.TemporaryDirectory(prefix='hz-boat-rider-') as scratch:
        with (work / 'rust.log').open('w', encoding='utf-8') as log:
            try:
                run_game([str(binary.resolve()), '--headless', '--resources', str(args.resources.resolve()),
                          '--game-dir', scratch], cwd=scratch,
                         env=lab.game_env(HORIZON_BOAT_RIDER_FIXTURE=str(work),
                                          HORIZON_API_DISCOVERY='http://127.0.0.1:9'),
                         stdout=log, stderr=subprocess.STDOUT, check=True, timeout=180)
            except subprocess.CalledProcessError:
                try:
                    log.flush()
                    print((work / "rust.log").read_text(encoding="utf-8", errors="replace")[-4000:])
                except OSError:
                    pass
                raise
    native = json.loads((work / 'vanilla.json').read_text(encoding='utf-8'))
    rust = json.loads((work / 'rust.json').read_text(encoding='utf-8'))
    received = json.loads((work / 'rust-packets.json').read_text(encoding='utf-8'))
    assert received == packet_trace, (packet_trace, received)
    errors = compare_outputs(inputs, native, rust)
    if errors:
        raise AssertionError(f'{len(errors)}/{len(inputs)} boat rider cases differ: {errors[:2]}')
    assert hashes == {name: lab.digest(lab.ROOT / name, 'sha256') for name in SOURCES}, 'sources changed during validation'
    ticks = sum(len(case['first']) for case in inputs)
    lab.write_json(report, dict(minecraft=lock['minecraft']['version'], cases=len(inputs), ticks=ticks,
                               output_sha256=lab.digest(work / 'rust.json', 'sha256'),
                               source_hashes=hashes,
                               scope=__doc__))
    print(f'boat rider: {len(inputs)}/{len(inputs)} authority cases and {ticks} tick states match vanilla')


if __name__ == '__main__':
    main()
