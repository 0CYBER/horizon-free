#!/usr/bin/env python3
"""Compare stationary 26.3 cauldron effects with Horizon's server entity ticks."""
import json
import os
from pathlib import Path
import subprocess
import tempfile

try:
    from . import integration_env, lab, oracle_harness as harness, test_rust_parity as base
except ImportError:
    import integration_env, lab, oracle_harness as harness, test_rust_parity as base


FIXTURE = 'game::ordered_tick::tests::lava_cauldron_entity_fixture'
ORACLE = 'VanillaLavaCauldronEntityOracle'


def cases():
    for kind in ('experience_orb', 'falling_block', 'oak_boat', 'minecart'):
        for mode in ('lava', 'empty', 'immune', 'silent'):
            yield (kind, mode, .5, .5)
        yield (kind, 'above', .5, 1)
        yield (kind, 'outside', 2, .5)
        yield (kind, 'rain', .5, .75)
        if kind in ('falling_block', 'minecart'):
            yield (kind, 'long', .5, .5)
    yield ('experience_orb', 'surface', .5, .9375)
    yield ('experience_orb', 'below_surface', .5, .93749)
    # The closest-space nudge at the wall is east (0.1..0.3); both
    # cauldrons overlap the half-block orb throughout that move.
    yield ('experience_orb', 'pair', .9, .5)
    yield ('falling_block', 'rim', .5, .96)
    yield ('falling_block', 'landing', .5, 1)
    yield ('experience_orb', 'afterburn', .5, .5)


def main():
    lock, jars, libraries = base.verify_artifacts()
    work = lab.LOCAL / 'lava-cauldron-entity-parity'
    work.mkdir(parents=True, exist_ok=True)
    report = work / 'report.json'
    report.unlink(missing_ok=True)
    java = lab.ROOT / 'mods/horizon/src/test/java/dev/horizonlab/parity'
    rust = lab.ROOT / 'crates/horizon-client/src'
    sources = [Path(__file__), java / (ORACLE + '.java'), java / 'VanillaLavaCauldronItemOracle.java',
               java / 'ParityData.java', lab.ROOT / 'Cargo.lock', lab.ROOT / 'crates/horizon-gameplay/src/minecarts.rs',
               lab.ROOT / 'crates/horizon-gameplay/src/ordered_tick/mod.rs',
               *(rust / path for path in ('entities.rs', 'entities/armor_stand.rs', 'entities/experience_orb.rs',
                 'entities/lava_cauldron.rs', 'motion/fluids.rs', 'falling_block.rs', 'game/world/ordered_tick.rs',
                 'game/blocks/falling_blocks.rs', 'game/entities/boats/mod.rs', 'game/entities/minecarts.rs',
                 'game/entities/minecarts/physics.rs', 'game/entities/minecarts/riding.rs',
                 'game/entities/minecarts/tick.rs',
                 'game/entities/minecart_moves.rs', 'game/entities/minecarts/block_effects.rs',
                 'game/entities/minecarts/fire.rs'))]
    hashes = base.source_hashes(sources)
    rows = ['\t'.join(map(str, row)) for row in cases()]
    inputs, expected, actual = (work / name for name in ('input.tsv', 'vanilla.tsv', 'rust.tsv'))
    inputs.write_text('\n'.join(rows) + '\n', encoding='utf-8')
    expected.unlink(missing_ok=True)
    actual.unlink(missing_ok=True)
    classes, cp, _ = harness.compile_oracle(work, ORACLE, jars, libraries, lock['minecraft']['java_major'])
    with tempfile.TemporaryDirectory(prefix='horizon-cauldron-') as scratch:
        env = integration_env.game_environment(os.environ, scratch)
        env.update(HORIZON_TEST_RESOURCES=str(lab.RESOURCES.resolve()), HORIZON_CAULDRON_OUTPUT=str(actual))
        with (work / 'java.log').open('w') as log:
            subprocess.run(['java', '-Xmx1g', '-Djava.awt.headless=true', '-Duser.home=' + scratch,
                            '-cp', str(classes) + os.pathsep + cp, 'dev.horizonlab.parity.' + ORACLE,
                            inputs, expected], cwd=scratch, env=env, stdout=log, stderr=subprocess.STDOUT,
                           check=True, timeout=120)
        harness.run_logged(['cargo', 'test', '--locked', '-p', 'horizon-client', '--lib', '--no-run',
                            '--message-format=json'], work, 'compile-rust', timeout=1200)
        messages = (json.loads(line) for line in (work / 'compile-rust.log').read_text().splitlines()
                    if line.startswith('{'))
        binary, = [m['executable'] for m in messages if m.get('executable') and
                   m['target']['name'] == 'horizon_client' and m['profile']['test']]
        with (work / 'rust.log').open('w') as log:
            subprocess.run([binary, FIXTURE, '--ignored', '--exact', '--nocapture'], cwd=scratch, env=env,
                           stdout=log, stderr=subprocess.STDOUT, check=True, timeout=300)
    matched = harness.compare(expected, actual, len(rows))
    base.ensure_sources_unchanged(sources, hashes)
    lab.write_json(report, dict(minecraft=lock['minecraft']['version'], matched=matched, sources_sha256=hashes,
                                input_sha256=lab.digest(inputs, 'sha256'), output_sha256=lab.digest(actual, 'sha256'),
                                client_sha256=lab.digest(jars['client'], 'sha256'), scope=__doc__))
    print(f'{matched}/{len(rows)} lava cauldron entity cases match vanilla (damage, fire, freeze, removal, burn sounds)')


if __name__ == '__main__':
    main()
