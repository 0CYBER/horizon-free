#!/usr/bin/env python3
"""Compare ClientLevel draws, local sound variants and pitches, and both streams' next draws.

A client hook takes the same int as a Java consumer of Level.getRandom before a block
float, a packet-seeded sound and a local sound. No sample decoding or device playback.
"""
import os

try:
    from . import lab, oracle_harness as h, test_model_baking_parity as baking
except ImportError:
    import lab
    import oracle_harness as h
    import test_model_baking_parity as baking

ORACLE = 'VanillaClientLevelRandomOracle'
TEST = 'game::remote::level_sound_tests::client_hooks_and_local_sounds_share_level_random_in_order'


def main():
    lock, directory = lab.config()
    _, client = lab.import_client(lock, directory)
    build = lab.LOCAL / 'client-level-random-parity'
    build.mkdir(parents=True, exist_ok=True)
    report = build / 'report.json'
    java = build / 'java.txt'
    rust = build / 'rust.txt'
    for path in (report, java, rust):
        path.unlink(missing_ok=True)
    sources = [lab.ROOT / path for path in (
        'tools/test_client_level_random_parity.py', 'tools/oracle_harness.py', 'tools/lab.py',
        'tools/test_model_baking_parity.py', 'tools/test_rust_parity.py',
        f'mods/horizon/src/test/java/dev/horizonlab/parity/{ORACLE}.java',
        'mods/horizon/src/test/java/dev/horizonlab/parity/VanillaSoundRig.java',
        'crates/horizon-client/src/game.rs',
        'crates/horizon-client/src/game/blocks/level_access.rs',
        'crates/horizon-client/src/game/native_hooks/level_world.rs',
        'crates/horizon-client/src/game/modding/mod_api_host.rs',
        'crates/horizon-client/src/game/interface/level_sounds.rs',
        'crates/horizon-client/src/game/network/remote/level_sound_tests.rs',
        'crates/horizon-client-render/src/audio.rs', 'crates/horizon-client-render/src/audio/backend.rs',
        'crates/horizon-client-render/src/audio/playback.rs', 'crates/horizon-client-render/src/sound_engine.rs',
        'crates/horizon-client-render/src/sound_events.rs', 'crates/horizon-core/src/random.rs',
        'crates/horizon-mod-vocab/src/backend.rs')]
    hashes = h.base.source_hashes(sources)
    classes, deps, _ = h.compile_oracle(build, ORACLE, {'client': client}, baking.client_libraries(),
                                        lock['minecraft']['java_major'])
    h.java_run(build, classes, deps, ORACLE, [java], 'java')
    env = lab.game_env(HORIZON_TEST_RESOURCES=os.environ.get('HORIZON_TEST_RESOURCES', lab.RESOURCES),
                       HORIZON_CLIENT_LEVEL_RANDOM_TRACE=rust)
    h.run_logged(['cargo', 'test', '--locked', '-p', 'horizon-client', '--lib', TEST,
                  '--', '--ignored', '--exact'], build, 'rust', timeout=3600, env=env)
    matched = h.compare(java, rust, 8)
    h.base.ensure_sources_unchanged(sources, hashes)
    lab.write_json(report, dict(schema=1, minecraft=lock['minecraft']['version'], scope=__doc__,
                                sources_sha256=hashes, client_jar_sha256=lab.digest(client, 'sha256'),
                                cases=matched, output_sha256=lab.digest(rust, 'sha256')))
    print(f'{matched} client level draw sequences, local sound variants and pitches match vanilla: {report}')


if __name__ == '__main__':
    main()
