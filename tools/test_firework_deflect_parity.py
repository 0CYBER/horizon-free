#!/usr/bin/env python3
"""Compare native Breeze/rocket deflection responses and the wall-hit tick."""
import os
import struct
from pathlib import Path
import random
import tempfile
try:
    from . import lab, oracle_harness as harness, test_rust_parity as base, integration_env
except ImportError:
    import lab, oracle_harness as harness, test_rust_parity as base, integration_env


def f32(value):
    return struct.unpack('>f', struct.pack('>f', float(value)))[0]


def cases():
    rng = random.Random(0x4649454c)
    velocities = [(0.0, 0.0, -0.0), (2.0, -0.4, 1.0), (-2.0, 3.0, -4.0),
                  (1e-100, -1e100, 0.5)]
    velocities.extend(tuple(rng.uniform(-50, 50) for _ in range(3)) for _ in range(128))
    sequences = [(0,), (1,), (0, 0), (0, 1), (0, 0, 1, 1, 0), (1, 0, 1, 0)]
    yaws = [0.0, 45.0, -90.0, 180.0, 360.5, -0.0]
    for i, velocity in enumerate(velocities):
        for sequence in sequences:
            yield ' '.join(map(str, (rng.randrange(-(1 << 31), 1 << 31),
                                     repr(f32(yaws[i % len(yaws)])),
                                     *velocity, *sequence)))


def wall_cases():
    # wallX horizontalCollision x y z vx vy vz: hits at two speeds and
    # directions, a miss that never reaches the wall, and a rocket whose
    # previous move already hit (factor 1.0 instead of 1.15).
    start = ('8.5', '64.5', '0.5')
    for wall_x, previous, velocity in [
            (10, 0, (2.0, 0.0, 0.0)), (10, 0, (1.0, 0.0, 0.0)), (10, 0, (4.0, 0.0, 0.0)),
            (10, 1, (2.0, 0.0, 0.0)), (7, 0, (-2.0, 0.0, 0.0))]:
        yield ' '.join(map(str, (wall_x, previous, *start, *velocity)))


def main():
    lock, directory = lab.config()
    manifest, client = lab.import_client(lock, directory)
    natives = {v['downloads']['artifact']['path'] for v in manifest['libraries']
               if v['name'].split(':')[-1].startswith('natives-')}
    libraries = [lab.import_library(a, directory / 'libraries/client')
                 for a in lab.client_library_artifacts(manifest) if a['path'] not in natives]
    build = lab.LOCAL / 'rust-firework-deflect-parity'
    build.mkdir(parents=True, exist_ok=True)
    report = build / 'report.json'
    report.unlink(missing_ok=True)
    sources = [Path(__file__), lab.ROOT / 'tools/lab.py', lab.ROOT / 'tools/oracle_harness.py',
               lab.ROOT / 'tools/test_rust_parity.py', lab.ROOT / 'tools/integration_env.py',
               lab.ROOT / 'Cargo.toml', lab.ROOT / 'Cargo.lock',
               lab.ROOT / 'crates/horizon-gameplay/src/fireworks.rs',
               lab.ROOT / 'crates/horizon-client/src/game/entities/fireworks.rs',
               lab.ROOT / 'crates/horizon-client/src/game/entities/fireworks/impact_tests.rs',
               lab.ROOT / 'mods/horizon/src/test/java/dev/horizonlab/parity/VanillaFireworkDeflectOracle.java',
               lab.ROOT / 'mods/horizon/src/test/java/dev/horizonlab/parity/ParityData.java']
    hashes = base.source_hashes(sources)
    rows = list(cases())
    inputs = build / 'inputs.txt'
    inputs.write_text('\n'.join(rows) + '\n', encoding='utf-8')
    input_hash = lab.digest(inputs, 'sha256')
    classes, dependencies, _ = harness.compile_oracle(build, 'VanillaFireworkDeflectOracle',
                                                      {'client': client}, libraries, lock['minecraft']['java_major'])
    harness.java_run(build, classes, dependencies, 'VanillaFireworkDeflectOracle',
                     [inputs, build / 'client.txt'], 'client')
    with tempfile.TemporaryDirectory(prefix='horizon-firework-deflect-') as scratch:
        env = integration_env.game_environment(os.environ, scratch)
        env.update(HORIZON_FIREWORK_DEFLECT_INPUT=str(inputs), HORIZON_FIREWORK_DEFLECT_OUTPUT=str(build / 'rust.txt'))
        harness.run_logged(['cargo', 'test', '--locked', '-p', 'horizon-client', '--lib',
                            'game::fireworks::impact::tests::firework_deflect_parity_fixture', '--', '--exact', '--ignored'],
                           build, 'rust', env=env)
    matched = harness.compare(build / 'client.txt', build / 'rust.txt', len(rows))
    wall_rows = list(wall_cases())
    wall_inputs = build / 'wall-inputs.txt'
    wall_inputs.write_text('\n'.join(wall_rows) + '\n', encoding='utf-8')
    wall_input_hash = lab.digest(wall_inputs, 'sha256')
    harness.java_run(build, classes, dependencies, 'VanillaFireworkDeflectOracle',
                     ['wall', wall_inputs, build / 'wall-client.txt'], 'wall-client')
    with tempfile.TemporaryDirectory(prefix='horizon-firework-wall-') as scratch:
        env = integration_env.game_environment(os.environ, scratch)
        env.update(HORIZON_TEST_RESOURCES=str(lab.RESOURCES),
                   HORIZON_FIREWORK_WALL_INPUT=str(wall_inputs), HORIZON_FIREWORK_WALL_OUTPUT=str(build / 'wall-rust.txt'))
        harness.run_logged(['cargo', 'test', '--locked', '-p', 'horizon-client', '--lib',
                            'game::fireworks::impact::tests::firework_wall_parity_fixture', '--', '--exact', '--ignored'],
                           build, 'wall-rust', env=env)
    wall_matched = harness.compare(build / 'wall-client.txt', build / 'wall-rust.txt', len(wall_rows))
    if lab.digest(wall_inputs, 'sha256') != wall_input_hash:
        raise AssertionError('Wall input fixtures changed')
    base.ensure_sources_unchanged(sources, hashes)
    if lab.digest(inputs, 'sha256') != input_hash:
        raise AssertionError('Input fixtures changed')
    lab.write_json(report, dict(schema=1, minecraft=lock['minecraft']['version'], sources_sha256=hashes,
        client_jar_sha256=lab.digest(client, 'sha256'), input_sha256=input_hash,
        matched_output_lines=matched, output_sha256=lab.digest(build / 'rust.txt', 'sha256'),
        wall_matched_output_lines=wall_matched, wall_output_sha256=lab.digest(build / 'wall-rust.txt', 'sha256'),
        scope='Real Projectile.hitTargetOrDeflectSelf on a FireworkRocketEntity hitting two default-tagged Breezes. '
              'Compare velocity bits, yaw and old-yaw bits, first/repeated deflection decisions and sounds, and the '
              'rocket random\'s next float after each sequence. Rust uses the production rocket deflection '
              'transition, not a full Game. Wall cases run the shipped FireworkRocketEntity free-flight tick '
              'against one stone block and its Game tick counterpart, comparing position bits, the restored '
              'accelerated motion and the horizontal-collision flag; attached flight, explosions, water and '
              'collision detection beyond the wall plane are not compared.'))
    print(f'{matched} firework deflection sequences and {wall_matched} wall ticks match the pinned client: {report}', flush=True)


if __name__ == '__main__':
    main()
