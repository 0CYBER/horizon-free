#!/usr/bin/env python3
"""Check client placement and shape updates in vanilla and Horizon's prediction preview.

The Java side calls the shipped onPlace and updateShape methods on a client level.
The Rust regressions run actual placement through DryLevel and block writes on
both sides, including server-side controls and obstruction/loading/height checks.
This does not replay a flying machine.

The Java side also attacks both redstone ore variants on that client level:
the dust first, then the lit state set locally through the level (never for
an already lit ore, and never from a right-click use on the client, which is
particles only). The Rust side is the daily Game-boot regression for the
remote attack prediction, which previews the same lit state under the START
sequence and reverts it when the server refuses the break.
"""
import os
try:
    from . import lab, test_rust_parity as base
except ImportError:
    import lab
    import test_rust_parity as base


def main():
    lock, jars, libraries = base.verify_artifacts()
    resources = lab.RESOURCES / 'block-behaviours.json'
    if not resources.is_file():
        raise FileNotFoundError(resources)
    work = lab.LOCAL / 'client-redstone-preview-parity'
    work.mkdir(parents=True, exist_ok=True)
    oracle = lab.ROOT / 'mods/horizon/src/test/java/dev/horizonlab/parity/VanillaClientRedstonePreviewOracle.java'
    dependencies = os.pathsep.join(map(str, [jars['client'], *libraries]))
    base.run(['javac', '--release', str(lock['minecraft']['java_major']), '-proc:none',
              '-sourcepath', str(lab.ROOT / 'mods/horizon/src/test/java'),
              '-cp', dependencies, '-d', str(work), str(oracle),
              str(oracle.with_name('ParityData.java'))])
    base.run(['java', '-cp', str(work) + os.pathsep + dependencies,
              'dev.horizonlab.parity.VanillaClientRedstonePreviewOracle'])
    # The daily Game-boot regression unwraps HORIZON_TEST_RESOURCES (with_client_game);
    # parity.py does not set it, so point it at the prepared resources this harness requires.
    os.environ['HORIZON_TEST_RESOURCES'] = str(lab.RESOURCES)
    with (work / 'rust.log').open('w', encoding='utf-8') as output:
        base.run(['cargo', 'test', '--locked', '-p', 'horizon-client', '--lib',
                  'game::remote::tests::placement_preview_checks_obstruction_without_changing_the_level',
                  '--', '--exact'], stdout=output,
                 # Compiles horizon-client's whole test binary; a cold cache takes longer than 900 s.
                 timeout=3600)
    if '1 passed; 0 failed' not in (work / 'rust.log').read_text(encoding='utf-8'):
        raise AssertionError('placement preview regression did not run')
    with (work / 'rust-attack.log').open('w', encoding='utf-8') as output:
        base.run(['cargo', 'test', '--locked', '-p', 'horizon-client', '--lib',
                  'game::remote::tests::predicted_block_notice_tests::attack_prediction_lights_redstone_ore_and_refusal_reverts',
                  '--', '--exact', '--ignored'], stdout=output)
    if '1 passed; 0 failed' not in (work / 'rust-attack.log').read_text(encoding='utf-8'):
        raise AssertionError('redstone ore lit preview regression did not run')
    print('Powered client TNT/piston placement guards match vanilla; server controls pass. '
          'Redstone ore attack lights both variants on the client and the prediction reverts on refusal.')
    with (work / 'writes.log').open('w', encoding='utf-8') as output:
        base.run(['cargo', 'test', '--locked', '-p', 'horizon-world', '--lib',
                  'level::client_write_tests::', '--', '--ignored'], stdout=output)
    writes = (work / 'writes.log').read_text(encoding='utf-8')
    for test in ('replacement_keeps_client_shapes_but_only_notifies_on_the_server',
                 'repeater_keeps_the_server_lock_but_still_checks_support',
                 'wet_scaffolding_only_schedules_water_on_the_client'):
        if f'level::client_write_tests::{test} ... ok' not in writes:
            raise AssertionError(f'client write regression did not run: {test}')
    print('Client repeater locks, support checks and waterlogged scaffolding ticks match vanilla; '
          'removal and neighbour controls pass.')


if __name__ == '__main__':
    main()
