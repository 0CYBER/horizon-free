#!/usr/bin/env python3
"""Compare whether vanilla and Horizon send shared flag 6 for a saved `Glowing` value.

Each case gives an entity that is not living one `Glowing` value of each numeric
type (zero and nonzero low bytes, both signs, fractions), a non-number, or none.
Vanilla loads it with Entity.load and reads the flag; Horizon summons it and
reads the flag its clients are sent. Nothing is drawn.
"""
import argparse
import json
import os
from pathlib import Path
import subprocess
import tempfile
try:
    from . import fast_bins, lab, test_rust_parity as base, test_model_baking_parity as baking
    from .integration_env import run_game
except ImportError:
    import fast_bins
    import lab
    import test_rust_parity as base
    import test_model_baking_parity as baking
    from integration_env import run_game

KINDS = ('armor_stand', 'oak_boat', 'minecart', 'arrow', 'tnt', 'falling_block')
VALUES = (None, '0b', '1b', '-1b', '2b', '256s', '256', '257', '-256', '256L', '257L',
          '0.5f', '-0.5f', '256.5f', '0.5d', '-0.5d', '256.5d', '"1"', '"true"')


def cases():
    return [dict(kind=f'minecraft:{kind}', nbt='{}' if value is None else f'{{Glowing:{value}}}')
            for kind in KINDS for value in VALUES]


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--resources', type=Path, default=lab.RESOURCES)
    args = parser.parse_args()
    lock, jars, _ = base.verify_artifacts()
    source_paths = [lab.ROOT / path for path in (
        'crates/horizon-client/src/game/entities/glowing.rs',
        'crates/horizon-client/src/game/network/lan_entities.rs',
        'crates/horizon-client/src/game/entities/glowing_tag_fixture.rs',
        'mods/horizon/src/test/java/dev/horizonlab/parity/VanillaEntityGlowingTagOracle.java',
        'tools/test_entity_glowing_tag_parity.py')]
    source_hashes = base.source_hashes(source_paths)
    work = lab.LOCAL / 'entity-glowing-tag-parity'
    work.mkdir(parents=True, exist_ok=True)
    (work / 'report.json').unlink(missing_ok=True)
    (work / 'rust.json').unlink(missing_ok=True)
    inputs = cases()
    lab.write_json(work / 'inputs.json', inputs)
    classes = work / 'classes'
    classes.mkdir(exist_ok=True)
    sources = lab.ROOT / 'mods/horizon/src/test/java'
    package = sources / 'dev/horizonlab/parity'
    dependencies = os.pathsep.join(map(str, [jars['client'], *baking.client_libraries()]))

    def run(command, name):
        with (work / f'{name}.log').open('w') as log:
            result = subprocess.run(list(map(str, command)), cwd=lab.ROOT, stdout=log, stderr=subprocess.STDOUT,
                                    timeout=900)
        if result.returncode:
            raise RuntimeError(f'{name} failed: {(work / f"{name}.log").read_text()[-4000:]}')
    run(['javac', '--release', lock['minecraft']['java_major'], '-proc:none', '-nowarn',
         '-sourcepath', sources, '-cp', dependencies, '-d', classes,
         *(package / f'{name}.java' for name in ('ParityData', 'VanillaVehicleContainerOracle', 'VanillaEntityGlowingTagOracle'))],
        'compile-java')
    run(['java', '-cp', str(classes) + os.pathsep + dependencies, 'dev.horizonlab.parity.VanillaEntityGlowingTagOracle',
         work / 'inputs.json', work / 'vanilla.json'], 'vanilla')
    run(fast_bins.command('horizon-client'), 'compile-rust')
    binary = lab.cargo_target() / 'fast' / ('horizon-client.exe' if os.name == 'nt' else 'horizon-client')
    with (work / 'rust.log').open('w') as log, tempfile.TemporaryDirectory(prefix='glowing-tag-') as game_dir:
        run_game([str(binary), '--headless', '--resources', str(args.resources.resolve()), '--game-dir', game_dir], cwd=game_dir,
                 env=lab.game_env(HORIZON_ENTITY_GLOWING_TAG_FIXTURE=work), stdout=log,
                 stderr=subprocess.STDOUT, check=True, timeout=180)
    native = json.loads((work / 'vanilla.json').read_text())
    rust = json.loads((work / 'rust.json').read_text())
    assert len(native) == len(rust) == len(inputs)
    errors = [(case, n, r) for case, n, r in zip(inputs, native, rust) if n != r]
    lab.write_json(work / 'report.json', dict(cases=len(inputs), flagged=sum(native),
                                              mismatches=errors, sources=source_hashes))
    print(f'entity glowing tag: {len(inputs) - len(errors)}/{len(inputs)} match, {sum(native)} flagged by vanilla')
    if errors:
        raise SystemExit(f'first mismatches: {errors[:8]}')


if __name__ == '__main__':
    main()
