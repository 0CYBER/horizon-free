#!/usr/bin/env python3
"""Pinned ItemStack component codec encodes versus saved Rust stacks; no server or world."""
import argparse
import json
import os
from pathlib import Path
import subprocess
import tempfile
try:
    from . import lab, test_rust_parity as base
except ImportError:
    import lab
    import test_rust_parity as base


def cases():
    # Representative saved forms whose tag types the codecs decide: an
    # amplifier above 127 (an unsigned byte), one- and two-item holder
    # sets, codec defaults spelled out, and nested templates whose count
    # and components the template codec writes.
    return [
        ('amplifier-200-potion',
         '{"minecraft:potion_contents":{custom_effects:[{id:"minecraft:speed",amplifier:200,duration:40}]}}'),
        ('amplifier-200-consume',
         '{"minecraft:consumable":{on_consume_effects:[{type:"minecraft:apply_effects",effects:[{id:"minecraft:speed",amplifier:200,duration:40}]}]}}'),
        ('holder-singleton', '{"minecraft:repairable":{items:["minecraft:stick"]}}'),
        ('holder-pair', '{"minecraft:repairable":{items:["minecraft:stick","minecraft:bamboo"]}}'),
        ('effect-defaults-omitted',
         '{"minecraft:potion_contents":{custom_effects:[{id:"minecraft:speed",amplifier:1,duration:200,ambient:false,show_particles:true}]}}'),
        ('template-explicit-count', '{"minecraft:use_remainder":{id:"minecraft:bowl",count:3}}'),
        ('template-default-count', '{"minecraft:use_remainder":{id:"minecraft:bowl",count:1}}'),
        ('template-nested-components',
         '{"minecraft:use_remainder":{id:"minecraft:bowl",count:2,components:{"minecraft:use_cooldown":{seconds:0.5}}}}'),
    ]


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--lab-root', type=Path)
    parser.add_argument('--work-dir', type=Path, default=lab.LOCAL / 'component-codec-parity')
    args = parser.parse_args()
    build = args.work_dir.resolve()
    build.mkdir(parents=True, exist_ok=True)
    if args.lab_root:
        lab.LOCAL = args.lab_root.resolve()
        lab.GAME = lab.LOCAL / 'minecraft' / lab.VERSION
    lock, jars, libraries = base.verify_artifacts()
    inputs = build / 'inputs.tsv'
    inputs.write_text(''.join(label + '\t'
                              + f'{{id:"minecraft:stone",count:1,components:{patch}}}\n'
                              for label, patch in cases()), encoding='utf-8')
    source = lab.ROOT / 'mods/horizon/src/test/java/dev/horizonlab/parity/VanillaComponentCodecOracle.java'
    sources = [Path(__file__), source, source.parent / 'ParityData.java', inputs, lab.ROOT / 'Cargo.lock',
               lab.ROOT / 'crates/horizon-items/src/item_data.rs',
               lab.ROOT / 'crates/horizon-items/src/item_data/books_and_templates.rs',
               lab.ROOT / 'crates/horizon-items/src/item_data/canonical.rs',
               lab.ROOT / 'crates/horizon-items/src/item_data/decode.rs',
               lab.ROOT / 'crates/horizon-items/src/item_data/encode.rs',
               lab.ROOT / 'crates/horizon-items/src/item_data/prototypes.rs',
               lab.ROOT / 'crates/horizon-items/src/item_data/stack.rs',
               lab.ROOT / 'crates/horizon-items/src/item_nbt.rs',
               lab.ROOT / 'crates/horizon-items/examples/component_codec_probe.rs']
    hashes = base.source_hashes(sources)
    report = build / 'report.json'
    report.unlink(missing_ok=True)

    def run(command, label, **kwargs):
        path = build / (label + '.log')
        with path.open('w', encoding='utf-8') as log:
            result = subprocess.run([str(c) for c in command], stdout=log, stderr=subprocess.STDOUT,
                                    timeout=600, **kwargs)
        if result.returncode:
            raise RuntimeError(f'{label} failed ({result.returncode}):\n{path.read_text(encoding="utf-8")[-12000:]}')
        return path

    classes = build / 'classes'
    classes.mkdir(exist_ok=True)
    cp = os.pathsep.join(map(str, [jars['server'], *libraries]))
    with tempfile.TemporaryDirectory(prefix='horizon-component-codecs-') as tmp:
        scratch = Path(tmp)
        homes = {key: scratch / key for key in ('HORIZON_HOME', 'HORIZON_LAUNCHER_HOME', 'XDG_DATA_HOME', 'XDG_CONFIG_HOME')}
        env = lab.game_env(os.environ, **homes, CARGO_BUILD_JOBS='2')
        run(['javac', '--release', lock['minecraft']['java_major'], '-proc:none', '-cp', cp,
             '-d', classes, source, source.parent / 'ParityData.java'], 'javac', cwd=scratch, env=env)
        expected, observed = build / 'vanilla.tsv', build / 'rust.tsv'
        expected.unlink(missing_ok=True)
        observed.unlink(missing_ok=True)
        run(['java', '-Xmx512M', '-Djava.awt.headless=true', '-Duser.home=' + tmp, '-cp',
             str(classes) + os.pathsep + cp, 'dev.horizonlab.parity.VanillaComponentCodecOracle',
             inputs, expected], 'java', cwd=scratch, env=env)
        # A cold build holds the shared dev lock. Let Cargo use the hosted runner's available CPUs.
        cargo_env = env.copy()
        if env.get('GITHUB_WORKFLOW') == 'parity-hosted':
            cargo_env.pop('CARGO_BUILD_JOBS')
        compiled = run(['cargo', 'build', '--locked', '-p', 'horizon-items', '--example',
                        'component_codec_probe', '--message-format=json'], 'compile', cwd=lab.ROOT, env=cargo_env)
        binaries = []
        for line in compiled.read_text(encoding='utf-8').splitlines():
            if line.startswith('{'):
                row = json.loads(line)
                if (row.get('reason') == 'compiler-artifact' and row.get('executable')
                        and row.get('target', {}).get('name') == 'component_codec_probe'):
                    binaries.append(Path(row['executable']))
        assert len(binaries) == 1, 'expected one actual component-codec probe'
        binary_hash = lab.digest(binaries[0], 'sha256')
        run([binaries[0], inputs, observed], 'rust', cwd=scratch, env=env)
        assert binary_hash == lab.digest(binaries[0], 'sha256'), 'probe changed'
    java = [line.split('\t') for line in expected.read_text(encoding='utf-8').splitlines()]
    rust = [line.split('\t') for line in observed.read_text(encoding='utf-8').splitlines()]
    assert len(java) == len(rust) == len(cases())
    assert [row[0] for row in java] == [row[0] for row in rust] == [case[0] for case in cases()]
    assert all(len(row) == 2 for row in java) and all(len(row) == 2 for row in rust)
    mismatches = [a[0] for a, b in zip(java, rust) if a[1] != b[1]]
    base.ensure_sources_unchanged(sources, hashes)
    lab.write_json(report, dict(cases=len(java), matched=len(java) - len(mismatches), mismatches=mismatches,
                                sources_sha256=hashes, server_sha256=lab.digest(jars['server'], 'sha256'),
                                rust_binary_sha256=binary_hash,
                                scope='ItemStack.CODEC decode-then-encode of the saved component patch: '
                                      'unsigned-byte amplifiers above 127, singleton and pair holder sets, '
                                      'omitted codec defaults, and nested ItemStackTemplate counts/components.'))
    assert not mismatches, mismatches
    print(f'{len(java)} component codec cases match vanilla')


if __name__ == '__main__':
    main()
