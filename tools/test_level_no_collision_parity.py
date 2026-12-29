#!/usr/bin/env python3
"""Compare LevelRef.no_collision with vanilla CollisionGetter.noCollision in empty terrain.

EntityGetter.getEntityCollisions decides which bodies block each source and which
vehicle relationships exclude them. Client cases include a player near the top
of a happy ghast and a viewed shulker whose lid eases toward a signed peek byte.
"""
import argparse
import os
from pathlib import Path
import tempfile

try:
    from . import integration_env, lab, oracle_harness as harness, test_rust_parity as base
except ImportError:
    import integration_env, lab, oracle_harness as harness, test_rust_parity as base

ORACLE = 'VanillaLevelNoCollisionOracle'
TEST = 'game::native_bots::no_collision::parity::level_no_collision_parity_fixture'


def cases():
    targets = ('boat', 'cart', 'shulker', 'dead-shulker', 'ghast', 'ridden-ghast',
               'still-ghast', 'baby-ghast', 'dead-ghast', 'pig', 'climbing-pig',
               'dead-pig', 'inactive-pig', 'player', 'spectator', 'dead-player')
    for source in ('none', 'pig', 'player', 'boat', 'cart', 'ghast'):
        for target in targets:
            yield f'server {source} {target} apart'
    for name in ('boat', 'cart', 'shulker', 'still-ghast'):
        yield f'server {name} {name} self'
    for source in ('player', 'shulker'):
        for relation in ('riding', 'nested'):
            yield f'server {source} boat {relation}'
    for target in ('player', 'pig', 'shulker'):
        yield f'server boat {target} passenger'
    yield 'server player shulker siblings'
    for side in ('server', 'client'):
        for source in ('player-top', 'player-below'):
            for target in ('ghast', 'still-ghast', 'baby-ghast', 'dead-ghast'):
                yield f'{side} {source} {target} apart'
    for source in ('none', 'boat', 'cart'):
        yield f'client {source} player apart'
    for raw in (-128, -100, 100, 127):
        for ticks in (0, 10, 15, 20, 64, 65):
            yield f'viewed none {raw} {ticks}'


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--resources', type=Path, default=os.environ.get('HORIZON_TEST_RESOURCES', lab.RESOURCES))
    modes = parser.add_mutually_exclusive_group()
    modes.add_argument('--reference-only', action='store_true')
    modes.add_argument('--native-only', action='store_true')
    modes.add_argument('--compare', type=Path, help='compare an existing native output to the pinned jars')
    args = parser.parse_args()
    build = lab.LOCAL / 'level-no-collision-parity'
    build.mkdir(parents=True, exist_ok=True)
    report = build / 'report.json'
    report.unlink(missing_ok=True)
    rows = list(cases())
    inputs = build / 'inputs.txt'
    inputs.write_text(''.join(row + '\n' for row in rows), encoding='utf-8')
    rust = args.compare or build / 'rust.txt'
    if not args.native_only:
        lock, jars, libraries = base.verify_artifacts()
        classes, _, _ = harness.compile_oracle(build, ORACLE, jars, libraries, lock['minecraft']['java_major'])
        for side, jar in jars.items():
            reference = build / (side + '.txt')
            reference.unlink(missing_ok=True)
            dependencies = os.pathsep.join(map(str, [jar, *libraries]))
            harness.java_run(build, classes, dependencies, ORACLE, [inputs, reference], side)
            answers = reference.read_text(encoding='utf-8').splitlines()
            if len(answers) != len(rows) or any(
                    answer not in (row + ' true', row + ' false') for answer, row in zip(answers, rows)):
                raise AssertionError(f'incomplete vanilla output for {side}')
        harness.compare(build / 'server.txt', build / 'client.txt', len(rows))
        print(f'{len(rows)} entity fit cases agree across the pinned jars', flush=True)
        if args.reference_only:
            return
    if not args.compare:
        rust.unlink(missing_ok=True)
        with tempfile.TemporaryDirectory(prefix='horizon-level-no-collision-') as scratch:
            env = integration_env.game_environment(os.environ, scratch)
            env.setdefault('CARGO_TARGET_DIR', str(lab.LOCAL / 'parity-target'))
            env.update(HORIZON_TEST_RESOURCES=str(args.resources.resolve(strict=True)),
                       HORIZON_FIT_INPUT=str(inputs), HORIZON_FIT_OUTPUT=str(rust))
            harness.run_logged(['cargo', 'test', '--locked', '-p', 'horizon-client', '--lib',
                                TEST, '--', '--ignored', '--exact'], build, 'rust', timeout=3600, env=env)
        if len(rust.read_text(encoding='utf-8').splitlines()) != len(rows):
            raise AssertionError('missing fit results from the production fixture')
        if args.native_only:
            print(f'{len(rows)} native cases recorded in {rust}')
            return
    matched = harness.compare(build / 'server.txt', rust, len(rows))
    lab.write_json(report, dict(schema=1, minecraft=lock['minecraft']['version'], cases=matched,
                                jars={side: lab.digest(jar, 'sha256') for side, jar in jars.items()},
                                inputs_sha256=lab.digest(inputs, 'sha256'),
                                rust_sha256=lab.digest(rust, 'sha256'), scope=__doc__))
    print(f'{matched} production level fit cases match vanilla: {report}')


if __name__ == '__main__':
    main()
