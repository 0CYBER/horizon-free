#!/usr/bin/env python3
"""Compare actual server crack packets with pinned game-mode stages and clear events.

The Rust fixture checks encoded packets, current tool changes, accepted STOP and
ABORT, and recipients inside, exactly at, and outside 32 blocks, the digger and
another dimension. It also checks that an out-of-reach STOP leaves the active dig
and its START clock standing, and that the ABORT after it still ends that dig.
Java calls incrementDestroyProgress and real STOP/ABORT with controlled
world/player providers, including the out-of-reach STOP-then-ABORT sequence.
Observer distance is checked by the Rust integration fixture against
ServerLevel.destroyBlockProgress's strict radius; Java networking and early-STOP
delayed destruction are outside this harness.

Java also calls the real handleBlockBreakAction for all four destroy actions
above the build limit, in reach (each is sent the block back and leaves the
dig in progress untouched) and out of reach (a START starts nothing, an ABORT
ends the dig, neither is corrected); the Rust above-limit daily tests record
the same corrections and dig state for comparison.
"""
import argparse
import json
from pathlib import Path
import subprocess

try:
    from . import lab, oracle_harness as harness, test_rust_parity as base
    from . import test_model_baking_parity as baking
except ImportError:
    import lab
    import oracle_harness as harness
    import test_rust_parity as base
    import test_model_baking_parity as baking


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--resources', type=Path, default=lab.RESOURCES)
    args = parser.parse_args()
    lock, jars, _ = base.verify_artifacts()
    build = lab.LOCAL / 'crack-feedback-parity'
    build.mkdir(parents=True, exist_ok=True)
    report = build / 'report.json'
    report.unlink(missing_ok=True)
    (build / 'rust.json').unlink(missing_ok=True)
    sources = [lab.ROOT / path for path in (
        'crates/horizon-client/src/game/network/lan_actions/mod.rs',
        'crates/horizon-client/src/game/network/lan_actions/mining.rs',
        'crates/horizon-client/src/game/network/lan_actions/packets.rs',
        'crates/horizon-client/src/game/network/lan_actions/shared.rs',
        'crates/horizon-client/src/game/network/lan_actions/tests/crack_feedback_tests.rs',
        'mods/horizon/src/test/java/dev/horizonlab/parity/VanillaCrackFeedbackOracle.java',
        'tools/test_crack_feedback_parity.py')]
    hashes = base.source_hashes(sources)
    classes, dependencies, _ = harness.compile_oracle(
        build, 'VanillaCrackFeedbackOracle', jars, baking.client_libraries(),
        lock['minecraft']['java_major'])
    harness.java_run(build, classes, dependencies, 'VanillaCrackFeedbackOracle',
                     [build / 'java.json', build / 'above-java.txt'], 'java')
    env = lab.game_env(HORIZON_TEST_RESOURCES=args.resources.resolve(),
                       HORIZON_CRACK_TRACE=build / 'rust.json')
    with (build / 'rust.log').open('w') as log:
        subprocess.run(
            ['cargo', 'test', '-p', 'horizon-client', '--lib',
             'crack_packets_follow_start_clock_and_strict_observer_radius',
             '--', '--ignored', '--nocapture'],
            cwd=lab.ROOT, env=env, stdout=log, stderr=subprocess.STDOUT,
            check=True, timeout=1800)
    above_env = dict(env, HORIZON_ABOVE_LIMIT_TRACE=str(build / 'above-rust.txt'))
    (build / 'above-rust.txt').unlink(missing_ok=True)
    with (build / 'above-rust.log').open('w') as log:
        for test in ('a_dig_above_the_build_limit_is_sent_back',
                     'an_abort_above_the_build_limit_from_out_of_reach_ends_the_dig_without_a_correction'):
            subprocess.run(
                ['cargo', 'test', '-p', 'horizon-client', '--lib', test,
                 '--', '--ignored', '--nocapture'],
                cwd=lab.ROOT, env=above_env, stdout=log, stderr=subprocess.STDOUT,
                check=True, timeout=1800)
    java = json.loads((build / 'java.json').read_text())
    rust = json.loads((build / 'rust.json').read_text())
    if rust != java or len(java) != 8:
        raise AssertionError(f'Crack sequence differs: Java {java}; Rust {rust}')
    above_java = (build / 'above-java.txt').read_text()
    above_rust = (build / 'above-rust.txt').read_text()
    if above_rust != above_java or len(above_java.splitlines()) != 6:
        raise AssertionError(
            f'Above-limit trace differs:\nJava:\n{above_java}\nRust:\n{above_rust}')
    base.ensure_sources_unchanged(sources, hashes)
    lab.write_json(report, dict(minecraft=lock['minecraft']['version'],
                               stages=len(java), observers=5, above_limit_actions=6,
                               sources_sha256=hashes,
                               client_jar_sha256=lab.digest(jars['client'], 'sha256'),
                               scope=__doc__))
    print(f'8 crack stages match vanilla; 5 observer destinations verified; '
          f'6 above-build-limit actions match vanilla: {report}')


if __name__ == '__main__':
    main()
