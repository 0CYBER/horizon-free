#!/usr/bin/env python3
"""Compare Horizon's remote chunk retention with vanilla ClientChunkCache.Storage.

Drives the real game packet handlers (SetChunkCacheRadius, SetChunkCacheCenter,
LevelChunkWithLight, ForgetLevelChunk) over a fixed script and compares the
sorted resident column coordinates after each operation against vanilla 26.3's
ClientChunkCache$Storage.

Note: Vanilla ignores ForgetLevelChunk for out-of-range columns while Horizon
removes them; that difference is pre-existing and out of scope, so all forget
operations in this script are kept in range.
"""
import os
from pathlib import Path
import subprocess
import tempfile

try:
    from . import lab, oracle_harness as harness, test_rust_parity as base
    from .integration_env import game_environment
except ImportError:
    import lab
    import oracle_harness as harness
    import test_rust_parity as base
    from integration_env import game_environment


TEST = 'game::remote::tests::client_chunk_storage_parity_fixture'
ORACLE = 'VanillaClientChunkStorageOracle'


def main():
    lock, jars, libraries = base.verify_artifacts()
    build = lab.LOCAL / 'client-chunk-storage-parity'
    build.mkdir(exist_ok=True)
    report = build / 'report.json'
    report.unlink(missing_ok=True)
    oracle = lab.ROOT / 'mods/horizon/src/test/java/dev/horizonlab/parity' / (ORACLE + '.java')
    client = lab.ROOT / 'crates/horizon-client/src'
    sources = [Path(__file__).resolve(), oracle,
               client / 'game/network/remote/chunk_cache.rs',
               client / 'game/network/remote/apply_packet.rs',
               client / 'game/network/remote/level_state.rs',
               client / 'game/network/remote/mod.rs',
               client / 'game/network/remote/tests.rs',
               client / 'game/network/remote_chunks.rs']
    hashes = base.source_hashes(sources)
    classes, deps, _ = harness.compile_oracle(build, ORACLE, jars, libraries, lock['minecraft']['java_major'])
    with tempfile.TemporaryDirectory(prefix='horizon-client-chunk-storage-') as tmp:
        scratch = Path(tmp)
        env = game_environment(os.environ, scratch)
        env['HORIZON_TEST_RESOURCES'] = str(Path(env.get('HORIZON_TEST_RESOURCES', lab.RESOURCES)).resolve())
        env['HORIZON_CHUNK_STORAGE_FIXTURE'] = str(scratch)
        harness.run_logged(['cargo', 'test', '--locked', '-p', 'horizon-client', '--lib', '--',
                            '--ignored', '--exact', TEST], build, 'game', env=env)
        with (build / 'vanilla.log').open('w') as log:
            subprocess.run(['java', '-Xmx1g', '-Djava.awt.headless=true', '-cp', str(classes) + os.pathsep + deps,
                            'dev.horizonlab.parity.' + ORACLE, scratch], cwd=scratch, env=env, check=True,
                           stdout=log, stderr=subprocess.STDOUT)
        rust = scratch / 'rust.txt'
        expected_lines = len((scratch / 'ops.txt').read_text().splitlines())
        matched = harness.compare(scratch / 'vanilla.txt', rust, expected_lines)
    base.ensure_sources_unchanged(sources, hashes)
    lab.write_json(report, dict(minecraft=lab.VERSION, sources_sha256=hashes, matched_output_lines=matched,
                                client_jar_sha256=lab.digest(jars['client'], 'sha256'), scope=__doc__))
    print(f'{matched} client chunk storage steps match vanilla {lab.VERSION}')


if __name__ == '__main__':
    main()
