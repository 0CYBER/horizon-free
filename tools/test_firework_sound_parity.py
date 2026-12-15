"""Compare firework particle sound events and sources without opening an audio device."""
try:
    from . import lab, oracle_harness as harness, test_model_baking_parity as baking, test_rust_parity as base
except ImportError:
    import lab, oracle_harness as harness, test_model_baking_parity as baking, test_rust_parity as base


def main():
    lock, jars, _ = base.verify_artifacts()
    build = lab.LOCAL / 'rust-firework-sound-parity'
    build.mkdir(parents=True, exist_ok=True)
    report = build / 'report.json'
    report.unlink(missing_ok=True)
    oracle = 'VanillaFireworkSoundOracle'
    classes, dependencies, _ = harness.compile_oracle(
        build, oracle, jars, baking.client_libraries(), lock['minecraft']['java_major'])
    client, rust = build / 'client.txt', build / 'rust.txt'
    client.unlink(missing_ok=True)
    rust.unlink(missing_ok=True)
    harness.java_run(build, classes, dependencies, oracle, [client], 'client')
    example = 'firework_sound_probe'
    harness.run_logged(['cargo', 'build', '--locked', '-p', 'horizon-client-render',
                        '--features', 'audio', '--example', example],
                       build, 'compile-rust', timeout=1800)
    harness.run_logged([lab.binary(lab.cargo_target() / 'debug/examples', example), rust], build, 'rust')
    # Small and large balls, near and far, each with a blast and a trailing twinkle.
    matched = harness.compare(client, rust, 8)
    lab.write_json(report, dict(schema=1, minecraft=lock['minecraft']['version'],
                                client_jar_sha256=lab.digest(jars['client'], 'sha256'),
                                matched_output_lines=matched, output_sha256=lab.digest(rust, 'sha256')))
    print(f'{matched} firework particle sounds match the pinned client: {report}')


if __name__ == '__main__':
    main()
