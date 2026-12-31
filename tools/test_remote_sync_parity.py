"""Compare a connected Horizon window with 26.3 before server corrections arrive.

The Java fixture runs screen close, merchant and combiner menus, mining, the
post-placement bucket choice and death removal. The Rust probe also feeds the
walking and riding player authoritative frost metadata and a speed modifier.
"""
import json
from pathlib import Path

try:
    from . import lab, oracle_harness as harness, test_rust_parity as base
    from . import test_model_baking_parity as baking
except ImportError:
    import lab
    import oracle_harness as harness
    import test_rust_parity as base
    import test_model_baking_parity as baking

ORACLE = 'VanillaRemoteSyncOracle'
TEST = 'game::remote::tests::sync_parity_tests::connected_player_sync'


def main():
    lock, jars, _ = base.verify_artifacts()
    build = lab.LOCAL / 'remote-sync-parity'
    build.mkdir(parents=True, exist_ok=True)
    report, vanilla, rust = (build / f'{name}.json' for name in ('report', 'java', 'rust'))
    for path in (report, vanilla, rust):
        path.unlink(missing_ok=True)
    sources = [Path(__file__).resolve(), lab.ROOT / 'tools/oracle_harness.py',
               lab.ROOT / f'mods/horizon/src/test/java/dev/horizonlab/parity/{ORACLE}.java']
    sources.extend(lab.ROOT / 'crates/horizon-client/src' / name for name in (
        'menu.rs', 'menu/crafting_take.rs', 'motion.rs', 'motion/displacement.rs', 'motion/inside_effects.rs', 'motion/inside_walk.rs', 'motion/player.rs', 'motion/resources.rs', 'motion/stationary.rs', 'motion/travel.rs', 'motion/world_traits.rs', 'game/blocks/stations.rs',
        'menu.rs', 'menu/crafting_take.rs', 'motion.rs', 'game/blocks/stations.rs',
        'game/blocks/stations/draw.rs', 'game/blocks/stations/interaction.rs',
        'game/blocks/stations/stack_tooltip.rs', 'game/network/remote_stations.rs', 'game/interface/play_keys.rs',
        'game/interface/debug_options.rs', 'game/items/hand.rs', 'game/items/use_hand.rs',
        'game/items/trading.rs', 'game/network/remote/interaction_actions.rs',
        'game/network/remote/interaction_prediction.rs',
        'game/network/remote/mining.rs', 'game/network/remote/apply_packet.rs',
        'game/network/remote/menus.rs', 'game/network/remote/tick.rs', 'game/network/remote/player_state.rs',
        'game/network/remote/sync_parity_tests.rs'))
    hashes = base.source_hashes(sources)
    classes, dependencies, _ = harness.compile_oracle(
        build, ORACLE, jars, baking.client_libraries(), lock['minecraft']['java_major'])
    harness.java_run(build, classes, dependencies, ORACLE, [vanilla], 'java')
    env = lab.game_env(HORIZON_TEST_RESOURCES=lab.RESOURCES.resolve(), HORIZON_REMOTE_SYNC_TRACE=rust)
    harness.run_logged(['cargo', 'test', '--locked', '-p', 'horizon-client', '--lib',
                        TEST, '--', '--ignored', '--exact'], build, 'rust', timeout=3600, env=env)
    expected = json.loads(vanilla.read_text())
    actual = json.loads(rust.read_text())
    if expected != actual:
        raise AssertionError(f'client sync differs: vanilla {expected}; Horizon {actual}')
    base.ensure_sources_unchanged(sources, hashes)
    lab.write_json(report, dict(schema=1, minecraft=lock['minecraft']['version'],
                                sources_sha256=hashes, client_jar_sha256=lab.digest(jars['client'], 'sha256'),
                                scope=__doc__))
    print(f'Client sync matched vanilla: {json.dumps(actual, sort_keys=True)}')
    print(f'Server frost ticks and movement speed retained on foot and riding: {report}')


if __name__ == '__main__':
    main()
