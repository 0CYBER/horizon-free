#!/usr/bin/env python3
"""Compare a connected client's piston movement report with 26.3.

Java runs Player.move for the downward travel, then PistonMovingBlockEntity.tick
and the Pos codec in Minecraft.tick order. Rust ticks the connected game and reads
the actual movement packet up to ClientTickEnd. Compare position, ground/collision
bits and launch velocity for slime, a wall, two pushes sharing a limit and a floor.
"""
import json
import os
from pathlib import Path

try:
    from . import lab, oracle_harness as harness, test_rust_parity as base
    from . import test_model_baking_parity as baking
except ImportError:
    import lab
    import oracle_harness as harness
    import test_rust_parity as base
    import test_model_baking_parity as baking

ORACLE = 'VanillaPlayerPistonOracle'
TEST = 'game::remote::movement_input_tests::piston_after_travel_reports_the_resolved_move_once'


def main():
    lock, jars, _ = base.verify_artifacts()
    build = lab.LOCAL / 'player-piston-parity'
    build.mkdir(parents=True, exist_ok=True)
    java, rust, report = (build / f'{name}.json' for name in ('java', 'rust', 'report'))
    for path in (java, rust, report):
        path.unlink(missing_ok=True)
    sources = [Path(__file__), *(lab.ROOT / path for path in (
        'tools/oracle_harness.py', 'tools/test_rust_parity.py', 'tools/lab.py',
        'crates/horizon-client/src/game/network/remote/tick.rs',
        'crates/horizon-client/src/game/network/remote/movement_input_tests.rs',
        'crates/horizon-client/src/game/network/remote/player_state.rs',
        'crates/horizon-client/src/game/blocks/piston_push.rs', 'crates/horizon-client/src/motion/inside_walk.rs',
        'crates/horizon-client/src/game/blocks/piston_push.rs', 'crates/horizon-client/src/motion/resources.rs',
        'crates/horizon-client/src/motion/displacement.rs',
        'crates/horizon-client/src/motion/inside_effects.rs',
        'crates/horizon-client/src/motion/player.rs',
        'crates/horizon-client/src/motion/stationary.rs',
        'crates/horizon-client/src/motion/travel.rs',
        'crates/horizon-client/src/motion/world_traits.rs',
        'crates/horizon-client/src/game/blocks/piston_push.rs',
        'crates/horizon-client/src/game/blocks/piston_push/piston.rs',
        'crates/horizon-client/src/game/blocks/piston_push/shulker_lid.rs',
        'crates/horizon-client/src/game/blocks/piston_push/body_move.rs',
        'crates/horizon-client/src/motion.rs',
        'crates/horizon-world/src/entity_move.rs', 'crates/horizon-world/src/piston_movement.rs',
        'mods/horizon/src/test/java/dev/horizonlab/parity/VanillaPlayerTickOracle.java',
        f'mods/horizon/src/test/java/dev/horizonlab/parity/{ORACLE}.java'))]
    hashes = base.source_hashes(sources)
    classes, dependencies, _ = harness.compile_oracle(
        build, ORACLE, jars, baking.client_libraries(), lock['minecraft']['java_major'])
    harness.java_run(build, classes, dependencies, ORACLE, [java], 'java')
    env = lab.game_env(HORIZON_TEST_RESOURCES=os.environ.get('HORIZON_TEST_RESOURCES', lab.RESOURCES),
                       HORIZON_PLAYER_PISTON_TRACE=rust)
    harness.run_logged(['cargo', 'test', '--locked', '-p', 'horizon-client', '--lib',
                        TEST, '--', '--ignored', '--exact'], build, 'rust', timeout=3600, env=env)
    expected, actual = json.loads(java.read_text()), json.loads(rust.read_text())
    if len(expected) != 4 or actual != expected:
        raise AssertionError(f'player piston reports: vanilla {expected}; Horizon {actual}')
    base.ensure_sources_unchanged(sources, hashes)
    lab.write_json(report, dict(schema=1, minecraft=lock['minecraft']['version'], cases=len(actual),
                                sources_sha256=hashes, client_jar_sha256=lab.digest(jars['client'], 'sha256'),
                                scope=__doc__))
    print(f'{len(actual)} player piston reports match vanilla (position, flags, vx): {actual}')


if __name__ == '__main__':
    main()
