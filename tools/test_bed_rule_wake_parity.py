#!/usr/bin/env python3
"""Compare vanilla `Player.tick`'s bed-rule wake with Horizon's host sleep tick.

The Java oracle (the sleeper mode of `VanillaPlayerTickOracle`) ticks a shipped
`Player` in bed at sleep counter 10 under a constant `BedRule`: a standing bed
whose rule refuses, a missing bed at refusal time, and a standing bed whose
rule allows. It prints whether the player still sleeps and the sleep counter
after the tick. Horizon runs the same three setups through the host's own
`tick_sleep` and prints the same words. Vanilla's dawn night-skip, hurt/death
wakes and the guest sleep tick are outside this comparison.
"""
import argparse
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

ORACLE = 'VanillaPlayerTickOracle'
TEST = ('game::native_hooks::player_bed_leave::player_bed_leave_tests::'
        'bed_rule_wake_parity_fixture')
CASES = 3


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument('--resources', type=Path, default=lab.RESOURCES)
    args = parser.parse_args()
    lock, jars, _ = base.verify_artifacts()
    build = lab.LOCAL / 'bed-rule-wake-parity'
    build.mkdir(parents=True, exist_ok=True)
    report = build / 'report.json'
    report.unlink(missing_ok=True)
    run = build / 'rust.json'
    # A trace the last run wrote is one more output of that run: compared as if it were
    # this one's, it would let a probe that wrote nothing pass.
    run.unlink(missing_ok=True)
    sources = [lab.ROOT / path for path in (
        'tools/test_bed_rule_wake_parity.py',
        'tools/oracle_harness.py',
        'tools/test_rust_parity.py',
        'tools/lab.py',
        'crates/horizon-client/src/game.rs',
        'crates/horizon-client/src/game/blocks/beds.rs',
        'crates/horizon-client/src/game/native_hooks/player_bed_leave.rs',
        f'mods/horizon/src/test/java/dev/horizonlab/parity/{ORACLE}.java')]
    hashes = base.source_hashes(sources)
    classes, dependencies, _ = harness.compile_oracle(
        build, ORACLE, jars, baking.client_libraries(), lock['minecraft']['java_major'])
    harness.java_run(build, classes, dependencies, ORACLE,
                     [build / 'world-edge.json', build / 'tick-counts.json', build / 'java.json'], 'java')
    env = lab.game_env(HORIZON_TEST_RESOURCES=args.resources.resolve(),
                       HORIZON_BED_RULE_WAKE_OUTPUT=run)
    harness.run_logged(['cargo', 'test', '--locked', '--profile', 'fast', '-p', 'horizon-client', '--lib',
                        TEST, '--', '--ignored', '--exact'], build, 'rust', timeout=3600, env=env)
    if not run.is_file():
        raise AssertionError(f'the Rust probe wrote no trace: {build / "rust.log"}')
    vanilla = json.loads((build / 'java.json').read_text())
    rust = json.loads(run.read_text())
    if len(vanilla) != CASES or len(rust) != CASES:
        raise AssertionError(f'{CASES} sleep cases expected: vanilla {vanilla}; Horizon {rust}')
    if rust != vanilla:
        raise AssertionError(f'the bed-rule wake differs: vanilla {vanilla}; Horizon {rust}')
    base.ensure_sources_unchanged(sources, hashes)
    lab.write_json(report, dict(
        schema=1, minecraft=lock['minecraft']['version'], cases=len(vanilla),
        sources_sha256=hashes, client_jar_sha256=lab.digest(jars['client'], 'sha256'),
        scope=__doc__))
    print(f'{len(vanilla)} bed-rule sleep ticks match vanilla: {report}')


if __name__ == '__main__':
    main()
