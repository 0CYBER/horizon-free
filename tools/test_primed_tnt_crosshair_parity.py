#!/usr/bin/env python3
"""Check a visible primed TNT's crosshair pick against the pinned LocalPlayer.pick, and a use click's packets with a
wind charge behind and in front of it against the pinned Minecraft.startUseItem. Also checks falling-block picks
and camera root-vehicle chain exclusion against the same pinned pick. For a spear held with an attached
camera, compare LocalPlayer.raycastHitResult and the local player's AttackRange.isInRange check."""
import argparse
import os
from pathlib import Path
import subprocess

try:
    from . import lab, oracle_harness as harness, test_model_baking_parity as baking, test_rust_parity as base
except ImportError:
    import lab
    import oracle_harness as harness
    import test_model_baking_parity as baking
    import test_rust_parity as base

ORACLE = 'VanillaPrimedTntCrosshairOracle'
TEST = ('game::remote::interaction_event_tests::primed_tnt_crosshair_tests::'
        'the_crosshair_picks_only_visible_in_reach_primed_tnt')
SPEAR_TEST = ('game::remote_camera::camera_tests::'
              'the_spear_indicator_tests_a_camera_pick_against_the_players_reach')
PREFIX = 'tnt-crosshair: '
SPEAR_PREFIX = 'spear-camera: '
SPEAR_CASES = ('local', 'other_ray', 'near', 'wall', 'unblocked', 'far_player', 'fallback', 'stationary', 'moving',
               'survival_camera', 'creative_camera', 'inside_minimum', 'stand_edge', 'tnt_edge', 'occluded', 'stand')
CASES = ('open', 'wall', 'nearer_cow', 'farther_cow', 'out_of_reach', 'removed')
# After the cases: `pick <order> <entity>`, then `use <order> <packet> <hand> [<entity>]` for each packet of the click.
ORDERS = ('tnt_first', 'charge_first')
# Then: `falling <case> <entity>` for a FallingBlockEntity pick, and `chain <case> <entity>` for a pick where the
# falling block and the camera share (or do not share) a root vehicle.
FALLING_CASES = ('open', 'nearer_cow', 'farther_cow', 'wall', 'out_of_reach')
CHAIN_CASES = ('copassenger', 'root', 'unrelated')


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--resources', type=Path,
                        default=Path(os.environ.get('HORIZON_TEST_RESOURCES', lab.RESOURCES)))
    parser.add_argument('--output', type=Path, default=lab.LOCAL / 'primed-tnt-crosshair-parity')
    args = parser.parse_args()
    build = args.output.resolve()
    build.mkdir(parents=True, exist_ok=True)
    report = build / 'report.json'
    report.unlink(missing_ok=True)
    lock, jars, _ = base.verify_artifacts()
    classes, dependencies, oracle = harness.compile_oracle(
        build, ORACLE, jars, baking.client_libraries(), lock['minecraft']['java_major'])
    client = lab.ROOT / 'crates/horizon-client/src'
    sources = [Path(__file__), oracle, client / 'game.rs', client / 'spear.rs', *(
        client / 'game' / source for source in [
            'network/remote_vehicles.rs', 'network/remote/interaction_actions.rs',
            'network/remote/interaction_prediction.rs', 'network/remote/primed_tnt_crosshair_tests.rs',
            'entities/tnt.rs', 'entities/pick_entity.rs', 'items/hand.rs', 'items/spear.rs',
            'network/remote_camera.rs', 'network/remote/mod.rs', 'network/tests/remote_camera_tests.rs'
        ]
    )]
    hashes = base.source_hashes(sources)
    expected = build / 'client.txt'
    harness.java_run(build, classes, dependencies, ORACLE, [expected], 'java')

    with (build / 'rust.log').open('w', encoding='utf-8') as log:
        for test in (TEST, SPEAR_TEST):
            subprocess.run(['cargo', 'test', '--locked', '-p', 'horizon-client', '--lib',
                            test, '--', '--exact', '--ignored', '--nocapture'],
                           cwd=lab.ROOT, env=lab.game_env(HORIZON_TEST_RESOURCES=args.resources.resolve()),
                           stdout=log, stderr=subprocess.STDOUT, check=True, timeout=3600)
    output = (build / 'rust.log').read_text(encoding='utf-8')
    lines = [line.removeprefix(PREFIX) for line in output.splitlines() if line.startswith(PREFIX)]
    lines.extend('spear ' + line.removeprefix(SPEAR_PREFIX)
                 for line in output.splitlines() if line.startswith(SPEAR_PREFIX))
    actual = build / 'rust.txt'
    actual.write_text('\n'.join(lines) + '\n', encoding='utf-8')
    vanilla = expected.read_text(encoding='utf-8').splitlines()
    if tuple(line.split()[0] for line in vanilla[:len(CASES)]) != CASES:
        raise AssertionError('Vanilla oracle did not cover every pick case')
    clicks = vanilla[len(CASES):]
    if [line.split()[:2] for line in clicks if line.startswith('pick ')] != [['pick', order] for order in ORDERS]:
        raise AssertionError('Vanilla oracle did not pick for every order of the wind charge and the TNT')
    if tuple(line.split()[1] for line in clicks if line.startswith('falling ')) != FALLING_CASES:
        raise AssertionError('Vanilla oracle did not cover every falling-block pick case')
    if tuple(line.split()[1] for line in clicks if line.startswith('chain ')) != CHAIN_CASES:
        raise AssertionError('Vanilla oracle did not cover every camera root-vehicle chain case')
    if tuple(line.split()[1] for line in clicks if line.startswith('spear ')) != SPEAR_CASES:
        raise AssertionError('Vanilla oracle did not cover every spear camera case')
    # Fixed words the oracle and the test print (no game data), so they may show in the run's log.
    print('The pinned client:', *clicks, sep='\n  ')
    matched = harness.compare(expected, actual, len(vanilla))
    base.ensure_sources_unchanged(sources, hashes)
    lab.write_json(report, dict(
        schema=1, minecraft=lock['minecraft']['version'], cases=matched,
        sources_sha256=hashes, client_jar_sha256=lab.digest(jars['client'], 'sha256'),
        java_sha256=lab.digest(expected, 'sha256'), rust_sha256=lab.digest(actual, 'sha256'),
        scope=__doc__))
    print(f'{matched} crosshair results match the pinned client: {report}')


if __name__ == '__main__':
    main()
