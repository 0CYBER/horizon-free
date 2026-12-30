#!/usr/bin/env python3
"""Compare live entity queries and whole-record copies through a command storage reopen."""
import gzip
from pathlib import Path

try:
    from . import lab, oracle_harness as harness, test_model_baking_parity as baking, test_rust_parity as base
except ImportError:
    import lab
    import oracle_harness as harness
    import test_model_baking_parity as baking
    import test_rust_parity as base


# The stand has 24 fields without its ID. A rider grows the root table and keeps
# its own ID. The display has collisions in two separate codec-owned compounds.
CASES = [
    '{id:"minecraft:armor_stand",UUID:[I;352,0,0,1]}',
    '{id:"minecraft:armor_stand",UUID:[I;352,0,0,2],Passengers:['
    '{id:"minecraft:armor_stand",UUID:[I;352,0,0,3],data:{q:3,a:4,q:5}}]}',
    '{id:"minecraft:block_display",UUID:[I;352,0,0,4],CustomName:{text:"Display",bold:true}}',
]


def main():
    lock, jars, _ = base.verify_artifacts()
    build = lab.LOCAL / 'entity-nbt-order-parity'
    fixtures = build / 'entities'
    fixtures.mkdir(parents=True, exist_ok=True)
    report = build / 'report.json'
    report.unlink(missing_ok=True)
    inputs = build / 'cases.txt'
    inputs.write_text('\n'.join(CASES) + '\n', encoding='utf-8')
    client, rust = build / 'client', build / 'rust'
    storage = Path('data/nbt_order/command_storage.dat')
    for world in (client, rust):
        (world / storage).unlink(missing_ok=True)

    oracle = 'VanillaEntityNbtOrderOracle'
    classes, dependencies, _ = harness.compile_oracle(
        build, oracle, jars, baking.client_libraries(), lock['minecraft']['java_major'])
    # The probe gets the vanilla entity saves. It must reconstruct the command
    # tables from the fields and the custom payloads, without the query results.
    harness.java_run(build, classes, dependencies, oracle,
                     [inputs, fixtures, client, build / 'client.txt'], 'client')
    command = harness.build_probe(build, 'entity_nbt_order_probe')
    command[0] = lab.binary(command[0].parent, command[0].name)
    harness.run_logged([*command, len(CASES), fixtures, rust, build / 'rust.txt'], build, 'rust')
    matched = harness.compare(build / 'client.txt', build / 'rust.txt', 3 * len(CASES))
    saved = gzip.decompress((client / storage).read_bytes())
    if gzip.decompress((rust / storage).read_bytes()) != saved:
        raise AssertionError('Uncompressed command_storage.dat differs from vanilla')
    lab.write_json(report, dict(schema=1, minecraft=lock['minecraft']['version'],
                                matched_output_lines=matched, matched_storage_bytes=len(saved),
                                output_sha256=lab.digest(build / 'rust.txt', 'sha256')))
    print(f'{matched} entity queries and copies, {len(saved)} saved bytes match vanilla: {report}')


if __name__ == '__main__':
    main()
