#!/usr/bin/env python3
"""Compare Tab-bound drops and keyboard focus against the pinned survival inventory."""
import argparse
import os
from pathlib import Path
import tempfile

try:
    from . import integration_env, lab, oracle_harness as harness, test_rust_parity as base
except ImportError:
    import integration_env, lab, oracle_harness as harness, test_rust_parity as base


TEST = 'game::pad_menu::tab_drop_tests::tab_bound_to_drop_keeps_the_hovered_slot_while_focus_moves'


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--fixture', type=Path, help='An already-built Horizon client lib test executable')
    args = parser.parse_args()
    lock, jars, _ = base.verify_artifacts()
    build = lab.LOCAL / 'rust-tab-drop-parity'
    build.mkdir(parents=True, exist_ok=True)
    client_out, rust_out = build / 'client.txt', build / 'rust.txt'
    for output in (client_out, rust_out):
        output.unlink(missing_ok=True)
    classes, dependencies, _ = harness.compile_oracle(
        build, 'VanillaTabDropOracle', jars, harness.baking.client_libraries(), lock['minecraft']['java_major'])
    harness.java_run(build, classes, dependencies, 'VanillaTabDropOracle', [client_out], 'client')

    with tempfile.TemporaryDirectory(prefix='horizon-tab-drop-') as scratch:
        env = integration_env.game_environment(os.environ, scratch)
        env.setdefault('HORIZON_TEST_RESOURCES', str(lab.RESOURCES))
        env['HORIZON_TAB_DROP_OUTPUT'] = str(rust_out)
        flags = [TEST, '--exact', '--ignored', '--nocapture']
        command = (
            [args.fixture.resolve(), *flags] if args.fixture else
            ['cargo', 'test', '--locked', '-p', 'horizon-client', '--lib', '--', *flags]
        )
        with integration_env.suite_lock():
            harness.run_logged(command, build, 'rust', env=env, timeout=3600)
    matched = harness.compare(client_out, rust_out, 2)
    print(f'{matched} Tab-bound drops match the pinned client')


if __name__ == '__main__':
    main()
