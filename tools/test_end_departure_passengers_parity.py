#!/usr/bin/env python3
"""End-departure passenger rotations through the real command paths.

The focused slices of the passenger-teleport corpus: a vehicle tree standing
in an End portal block leaves the End for a world spawn facing yaw 30,
pitch 20, and the direct rider (pitch 80, clamped) and nested rider must
turn by the spawn's angles exactly as vanilla's
`Entity.calculatePassengerTransition` turns them (`Relative.ROTATION`, each
pitch clamped on its own result). The same ops also run inside the
passenger-teleports group of the command-exec corpus; this harness runs
them alone so a mismatch names the departure, not one line among thousands.

Vanilla and Horizon both run the shared ops on their own integrated server
(`test_command_exec_parity` driver); the only compared records are the
three `/data get entity ... Rotation` reads after the arrivals land.
"""
import json
import sys

from command_exec_corpus import cmd, setup
from passenger_teleport_corpus import end_departure_passengers
from parity_fuzz import read_data
import harness_args
import test_command_exec_parity as driver


def main():
    build = harness_args.ensure_work_dir(driver.lab.LOCAL / 'end-departure-passengers-parity')
    ops = end_departure_passengers(cmd, setup)
    driver.corpus_module.groups = lambda: [('end departure passengers', ops)]
    sys.argv += ['--allow-gaps', '--limit', '0']
    driver.main()
    if '--reference-only' in sys.argv:
        return

    vanilla = [json.loads(line) for line in (build / 'vanilla.jsonl').read_text(encoding='utf-8').splitlines()]
    native = [json.loads(line) for line in (build / 'rust.jsonl').read_text(encoding='utf-8').splitlines()]
    differences = []
    for index, (want, got) in enumerate(zip(vanilla, native, strict=True), 1):
        if want['cmd'].startswith('/data get entity '):
            # Compound ordering in the pretty printer is separate from saved NBT.
            expected = read_data(want)
            actual = read_data(got)
            matches = (expected is not None and expected == actual
                       and want['results'] == got['results'])
        else:
            matches = want == got
        if not matches:
            differences.append({'row': index, 'vanilla': want, 'horizon': got})
    report = {'records': len(vanilla), 'passed': len(vanilla) - len(differences),
              'comparison': 'typed SNBT compounds and exact command records',
              'differences': differences}
    (build / 'save-report.json').write_text(json.dumps(report, indent=2) + '\n', encoding='utf-8')
    for difference in differences[:8]:
        print(f"row {difference['row']}: vanilla {json.dumps(difference['vanilla'])[:900]}")
        print(f"row {difference['row']}: horizon {json.dumps(difference['horizon'])[:900]}")
    print(f'End-departure rotations: {len(vanilla) - len(differences)}/{len(vanilla)} match')
    if differences:
        sys.exit(f'{len(differences)} End-departure rotation mismatches; see {build / "save-report.json"}')


if __name__ == '__main__':
    main()
