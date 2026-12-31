#!/usr/bin/env python3
"""Compare the flying fall-distance reset with vanilla Player.aiStep.

The Java oracle runs the shipped Player.aiStep once per passenger state
with abilities.flying set and a preset fall distance, recording whether
the reset fired and the distance kept. Horizon runs the same two states
through its player movement tick and compares: a reset state must land on
vanilla's distance, a kept state must keep at least vanilla's preset.
"""
import argparse
import json
import os
from pathlib import Path
import subprocess
import re
try:
    from . import lab, test_rust_parity as base
except ImportError:
    import lab
    import test_rust_parity as base

ORACLE = 'VanillaFlightFallResetOracle'
TEST = 'a_flying_passenger_keeps_its_fall_distance_a_flying_player_resets_it'


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--game', type=Path, default=lab.GAME)
    parser.add_argument('--resources', type=Path, default=lab.RESOURCES)
    parser.add_argument('--java-only', action='store_true')
    args = parser.parse_args(argv)
    lab.GAME = args.game
    lab.config = lambda: (json.loads(lab.LOCK.read_text(encoding='utf-8')), args.game)
    lock, jars, libraries = base.verify_artifacts()
    build = lab.LOCAL / 'flight-fall-reset-parity'
    classes = build / 'classes'
    classes.mkdir(parents=True, exist_ok=True)
    oracle = lab.ROOT / f'mods/horizon/src/test/java/dev/horizonlab/parity/{ORACLE}.java'
    sources = [Path(__file__), oracle,
               lab.ROOT / 'crates/horizon-client/src/motion.rs',
               lab.ROOT / 'crates/horizon-client/src/motion/inside_walk.rs',
               lab.ROOT / 'crates/horizon-client/src/motion/resources.rs',
               lab.ROOT / 'crates/horizon-client/src/motion/displacement.rs',
               lab.ROOT / 'crates/horizon-client/src/motion/inside_effects.rs',
               lab.ROOT / 'crates/horizon-client/src/motion/player.rs',
               lab.ROOT / 'crates/horizon-client/src/motion/stationary.rs',
               lab.ROOT / 'crates/horizon-client/src/motion/travel.rs',
               lab.ROOT / 'crates/horizon-client/src/motion/world_traits.rs',
               lab.ROOT / 'crates/horizon-client/src/motion/tests.rs',
               lab.ROOT / 'tools/test_rust_parity.py',
               lab.ROOT / 'tools/lab.py']
    hashes = base.source_hashes(sources)
    clean = dict(os.environ)
    for key in ('HORIZON_HOME', 'HORIZON_LAUNCHER_HOME', 'XDG_DATA_HOME', 'XDG_CONFIG_HOME'):
        clean.pop(key, None)
    env = lab.game_env(clean, HORIZON_TEST_RESOURCES=args.resources.resolve(), PYTHONNOUSERSITE=1)
    scratch = Path(lab._scratch_dir('flight-fall-reset-cwd-'))
    cp = os.pathsep.join(map(str, [jars['server'], *libraries]))
    subprocess.run(['javac', '--release', str(lock['minecraft']['java_major']), '-proc:none',
                    '-cp', cp, '-d', str(classes), str(oracle)], cwd=scratch, env=env, check=True)
    expected = build / 'vanilla.txt'
    subprocess.run(['java', '-Xmx1G', '-cp', str(classes) + os.pathsep + cp,
                    f'dev.horizonlab.parity.{ORACLE}', str(expected)],
                   cwd=scratch, env=env, check=True)
    rows = expected.read_text(encoding='utf-8').splitlines()
    if [line.split()[0] for line in rows] != ['flying_passenger', 'flying_nonpassenger']:
        raise AssertionError(f'Missing/extra actual Java records: {rows}')
    if args.java_only:
        base.ensure_sources_unchanged(sources, hashes)
        print('\n'.join(rows))
        return
    env['HORIZON_FLIGHT_FALL_ORACLE'] = str(expected.resolve())
    source = (lab.ROOT / 'crates/horizon-client/src/client_lib.rs').resolve()
    built = subprocess.run(['cargo', 'test', '--locked', '-p', 'horizon-client-lib', '--lib', '--no-run',
                            '--message-format=json'],
                           cwd=lab.ROOT, env=env, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, encoding='utf-8')
    (build / 'horizon-client-lib-build.jsonl').write_text(built.stdout, encoding='utf-8')
    found = []
    for line in built.stdout.splitlines():
        try:
            value = json.loads(line)
        except json.JSONDecodeError:
            continue
        if value.get('reason') == 'compiler-artifact' and value.get('executable') and value.get('profile', {}).get('test') and value.get('target', {}).get('kind') == ['lib'] and Path(value['target']['src_path']).resolve() == source:
            found.append(value['executable'])
    if built.returncode or len(set(found)) != 1:
        raise RuntimeError('horizon-client-lib --lib artifact failure; see build log')
    ran = subprocess.run([found[0], TEST, '--include-ignored', '--nocapture'], cwd=scratch,
                         env=env, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, encoding='utf-8')
    (build / 'flight-fall-reset.log').write_text(ran.stdout, encoding='utf-8')
    print(ran.stdout)
    summary = re.search(r'test result: ok\. (\d+) passed; 0 failed;', ran.stdout)
    if ran.returncode or not summary or int(summary[1]) != 1:
        raise AssertionError(f'{TEST}: execution did not pass exactly one test')
    base.ensure_sources_unchanged(sources, hashes)
    lab.write_json(build / 'report.json', {'minecraft': lock['minecraft']['version'],
        'sources_sha256': hashes, 'executed_tests': {TEST: 1}, 'java_records': len(rows),
        'scope': 'Actual Player.aiStep flying && !isPassenger fall-distance reset for both passenger states; isolated players, no server/world loop.'})
    print('Flying fall-distance reset matches vanilla for both passenger states')


if __name__ == '__main__':
    main()
