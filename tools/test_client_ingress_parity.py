#!/usr/bin/env python3
"""Compare two client receiving turns with the pinned PacketProcessor.

The Rust game gets real decoder completions in reverse order. A later update
arrives during retirement, after the first snapshot. Java receives the same
finite turns, not a race against its live queue. Compare the resulting column
states and last game time delivered before each tick.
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


TEST = 'game::remote_chunks::tests::client_tick_retires_only_the_captured_packets_in_order'
ORACLE = 'VanillaClientIngressOracle'


def main():
    lock, jars, libraries = base.verify_artifacts()
    build = lab.LOCAL / 'client-ingress-parity'
    build.mkdir(exist_ok=True)
    report = build / 'report.json'
    report.unlink(missing_ok=True)
    classes, deps, oracle = harness.compile_oracle(build, ORACLE, jars, libraries, lock['minecraft']['java_major'])
    client = lab.ROOT / 'crates/horizon-client/src'
    sources = [Path(__file__).resolve(), oracle, client / 'net.rs', client / 'net/ingress.rs',
               client / 'net/play_loop.rs',
               client / 'game/runtime/client_tick_steps.rs', client / 'game/network/remote_chunks.rs',
               client / 'game/network/remote_chunks/tests.rs',
               client / 'game/network/remote/raw_ingress.rs', client / 'game/network/remote/polling.rs']
    hashes = base.source_hashes(sources)
    with tempfile.TemporaryDirectory(prefix='horizon-client-ingress-') as tmp:
        scratch = Path(tmp)
        env = game_environment(os.environ, scratch)
        env['HORIZON_TEST_RESOURCES'] = str(Path(env.get('HORIZON_TEST_RESOURCES', lab.RESOURCES)).resolve())
        env['HORIZON_INGRESS_FIXTURE'] = str(scratch)
        harness.run_logged(['cargo', 'test', '--locked', '-p', 'horizon-client', '--lib', '--',
                            '--ignored', '--exact', TEST], build, 'game', env=env)
        with (build / 'vanilla.log').open('w') as log:
            subprocess.run(['java', '-Xmx1g', '-Djava.awt.headless=true', '-cp', str(classes) + os.pathsep + deps,
                            'dev.horizonlab.parity.' + ORACLE, scratch], cwd=scratch, env=env, check=True,
                           stdout=log, stderr=subprocess.STDOUT)
        rust = scratch / 'rust.txt'
        matched = harness.compare(scratch / 'vanilla.txt', rust, 2)
        rows = rust.read_text().splitlines()
    base.ensure_sources_unchanged(sources, hashes)
    lab.write_json(report, dict(minecraft=lab.VERSION, sources_sha256=hashes, matched_output_lines=matched,
                                client_jar_sha256=lab.digest(jars['client'], 'sha256'), scope=__doc__))
    print(f'{matched} client ingress turns match vanilla {lab.VERSION} (column 0, column 1, time): {rows}')


if __name__ == '__main__':
    main()
