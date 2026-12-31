#!/usr/bin/env python3
"""Compare movement-selected support over a ledge, three idle reads, zero and upward moves.

The pinned server executes Entity.move on a controlled actor for nine registered
box sizes. Horizon moves the corresponding game entities with a shulker-box lid,
including three idle item ticks before its next scheduled move. Each row is the
stage, on_ground and getOnPos coordinates, ordered by stage and entity Z.
"""
import os
from pathlib import Path
import tempfile

try:
    from . import integration_env, lab, oracle_harness as harness, test_rust_parity as base
except ImportError:
    import integration_env, lab, oracle_harness as harness, test_rust_parity as base


TEST = 'game::piston_push::lid_push_tests::pushed_bodies_keep_the_landing_block_until_the_next_move'


def main():
    lock, jars, libraries = base.verify_artifacts()
    build = lab.LOCAL / 'rust-body-support-parity'
    classes = build / 'classes'
    classes.mkdir(exist_ok=True, parents=True)
    report = build / 'report.json'
    report.unlink(missing_ok=True)
    java = lab.ROOT / 'mods/horizon/src/test/java/dev/horizonlab/parity/VanillaBodySupportOracle.java'
    sources = [Path(__file__), java, lab.ROOT / 'tools/oracle_harness.py',
               lab.ROOT / 'tools/integration_env.py', lab.ROOT / 'tools/test_rust_parity.py',
               lab.ROOT / 'tools/lab.py', lab.ROOT / 'Cargo.toml', lab.ROOT / 'Cargo.lock',
               lab.ROOT / 'crates/horizon-world/src/ground_support.rs']
    sources.extend(lab.ROOT / 'crates/horizon-client/src' / name for name in (
        'entities.rs', 'entities/armor_stand.rs', 'entities/experience_orb.rs',
        'entities/item_entity.rs', 'entities/item_move.rs', 'game/entities/entity.rs',
        'game/entities/entity/impls.rs', 'game/entities/entity/inside_walk.rs',
        'game/entities/entity/lists.rs', 'game/blocks/piston_push.rs',
        'game/blocks/piston_push/piston.rs', 'game/blocks/piston_push/shulker_lid.rs',
        'game/blocks/piston_push/body_move.rs', 'game/blocks/piston_push/lid_push_tests.rs',
        'game/modding/native_entity_motion.rs'))
    hashes = base.source_hashes(sources)
    dependencies = os.pathsep.join(map(str, [jars['server'], *libraries]))
    harness.run_logged(['javac', '--release', lock['minecraft']['java_major'], '-proc:none',
                        '-cp', dependencies, '-d', classes, java], build, 'compile-java')
    resources = Path(os.environ.get('HORIZON_TEST_RESOURCES', lab.RESOURCES)).resolve(strict=True)
    with tempfile.TemporaryDirectory(prefix='horizon-body-support-') as scratch:
        expected, actual = Path(scratch) / 'server.txt', Path(scratch) / 'rust.txt'
        harness.run_logged(['java', '-Xmx512M', '-cp', str(classes) + os.pathsep + dependencies,
                            'dev.horizonlab.parity.VanillaBodySupportOracle', expected], build, 'server')
        env = integration_env.game_environment(os.environ, scratch)
        env.update(HORIZON_TEST_RESOURCES=str(resources), HORIZON_BODY_SUPPORT_OUTPUT=str(actual))
        harness.run_logged(['cargo', 'test', '--locked', '-p', 'horizon-client', '--lib', TEST,
                            '--', '--ignored', '--exact'], build, 'rust', env=env)
        matched = harness.compare(expected, actual, 9 * 7)
        digest = lab.digest(actual, 'sha256')
    base.ensure_sources_unchanged(sources, hashes)
    lab.write_json(report, dict(schema=1, minecraft=lock['minecraft']['version'],
        sources_sha256=hashes, server_jar_sha256=lab.digest(jars['server'], 'sha256'),
        matched_output_lines=matched, output_sha256=digest, scope=__doc__))
    print(f'{matched} body support samples match the pinned server: {report}')


if __name__ == '__main__':
    main()
