#!/usr/bin/env python3
"""Compare optional stack decoding and typed JsonOps encoding with pinned vanilla."""
import json
import subprocess

try:
    from . import interaction_lab as lib, lab
except ImportError:
    import interaction_lab as lib
    import lab


def main():
    work = lib.work_dir('item-json-parity')
    vanilla = lib.Vanilla(work)
    vanilla.compile('ParityData', 'VanillaItemJsonOracle')
    explosion = dict(shape='star', colors=[123], fade_colors=[42], has_trail=True, has_twinkle=True)
    cases = [{}, dict(id='stone', count=2), dict(id='stone', count=100),
             dict(id='minecraft:firework_star', components={'minecraft:firework_explosion': explosion}),
             dict(id='minecraft:firework_rocket', components={
                 'minecraft:fireworks': dict(flight_duration=2, explosions=[explosion])})]
    inputs = ''.join(json.dumps(case) + '\n' for case in cases)
    (work / 'cases.jsonl').write_text(inputs)
    vanilla.run('VanillaItemJsonOracle', work / 'cases.jsonl', work / 'vanilla.jsonl')
    actual = subprocess.check_output(['cargo', 'run', '-q', '-p', 'horizon-items', '--example', 'item_json_probe'],
                                     input=inputs, text=True, cwd=lab.ROOT)
    expected = (work / 'vanilla.jsonl').read_text().splitlines()
    for case, java, rust in zip(cases, expected, actual.splitlines(), strict=True):
        # Compare serialized forms so Python cannot equate true and 1.
        if json.dumps(json.loads(java), sort_keys=True) != json.dumps(json.loads(rust), sort_keys=True):
            raise SystemExit(f'{case}: vanilla {java}, Horizon {rust}')


if __name__ == '__main__':
    main()
