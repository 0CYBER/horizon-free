#!/usr/bin/env python3
"""Compare the entity type facts with vanilla: for every type in the mob table, the entity type
tags of the prepared data, the kinds that extend `Zombie` (`doors::is_zombie`), the door goal each
kind registers, which conversions shake a zombie kind (`undead::shivering`), the two seat
points of `riders` and the attack goals a zombie kind registers (the attack interval of its
`ZombieAttackGoal`, whether its `RangedAttackGoal` stops in range), against
`VanillaEntityTypeFactsExporter` (the data pack's tags, every type's class chain, its door goals,
`Zombie`'s conversion targets, `positionRider`'s two points and the two facts of a zombie's goals
read from its goal selector)."""
import argparse

try:
    from . import lab, oracle_harness, test_model_baking_parity as baking, test_rust_parity as base
except ImportError:
    import lab, oracle_harness
    import test_model_baking_parity as baking
    import test_rust_parity as base

# The vanilla names of what Horizon prints (`NAMES[side][printed] = vanilla name`).
NAMES = {'rust': {'fact': 'class', 'BreakDoor': 'BreakDoorGoal'},
         'vanilla': {'VindicatorBreakDoorGoal': 'BreakDoorGoal'}}
# The vanilla classes Horizon names a fact for; vanilla's other classes have no counterpart here.
CLASSES = {'Zombie'}
# Seat points that differ for a reason of their own, left as they are and not compared. The seat on a
# baby mount (vanilla halves the attachment with the box, Horizon seats by another rule) is compared
# and reported in baby-mount-seats.txt, not enforced: only a command or a mod seats a rider on a baby.
KNOWN = {
    ('minecraft:camel', 'vehicle'): 'the camel seats by the passenger, a pig is not one of its two',
    ('minecraft:camel_husk', 'vehicle'): 'the camel seats by the passenger, a pig is not one of its two',
    ('minecraft:cave_spider', 'rider'): 'the cave spider takes its fixed seat by the vehicle width',
    ('minecraft:happy_ghast', 'rider_baby'): 'the happy ghast seats a baby rider by its own rule',
    ('minecraft:slime', 'vehicle'): 'the seat follows the size, which the exporter does not set',
    ('minecraft:magma_cube', 'vehicle'): 'the seat follows the size, which the exporter does not set',
    ('minecraft:sulfur_cube', 'vehicle'): 'the seat follows the size, which the exporter does not set',
}


def read(path, side):
    """One side's lines as `(entity id, kind, fact)`, tags without their namespace."""
    names = NAMES.get(side, {})
    rows = set()
    for line in path.read_text(encoding='utf-8').splitlines():
        entity, kind, fact = line.split('\t', 2)
        rows.add((entity, names.get(kind, kind), names.get(fact, fact.removeprefix('minecraft:'))))
    return rows


def seats(rows):
    """The seat points by `(entity id, which)`; a side that could not seat prints `None`."""
    return {(entity, fact.split('\t')[0]): None if fact.startswith('?') else [float(x) for x in fact.split('\t')[1].split()]
            for entity, kind, fact in rows if kind == 'seat'}


def compare(expected, actual):
    """Vanilla's rows against Horizon's: the problems, the number of compared facts, the baby mount
    seat lines that differ and the vanilla mobs outside the mob table."""
    table = {entity for entity, kind, _ in actual if kind == 'species'}
    in_table = lambda rows: {row for row in rows if row[0] in table}
    problems, compared = [], 0

    def same(wanted, checked, what):
        nonlocal compared
        compared += len(wanted & checked)
        problems.extend(f'{entity}: vanilla {what} {fact}, Horizon has neither' for entity, fact in sorted(wanted - checked))
        problems.extend(f'{entity}: Horizon {what} {fact}, vanilla has neither' for entity, fact in sorted(checked - wanted))

    kinds = lambda rows, kind: {(entity, fact) for entity, k, fact in rows if k == kind}
    # A vanilla mob the exporter could not build has no facts left to compare: the run is incomplete.
    problems.extend(f'{entity}: the exporter could not build the vanilla mob, its facts are missing'
                    for entity in sorted(table) if (entity, '?') in kinds(expected, 'class'))
    same({(entity, fact) for entity, fact in kinds(in_table(expected), 'class') if fact in CLASSES},
         kinds(actual, 'class'), 'class')
    same(kinds(in_table(expected), 'tag'), kinds(actual, 'tag'), 'tag')
    same(kinds(in_table(expected), 'goal'), kinds(actual, 'goal'), 'goal')
    same(kinds(in_table(expected), 'converts'), kinds(actual, 'converts'), 'conversion to')
    same(kinds(in_table(expected), 'melee'), kinds(actual, 'melee'), 'melee attack interval')
    same(kinds(in_table(expected), 'ranged'), kinds(actual, 'ranged'), 'ranged goal that')
    # A tracker shakes the mob while it runs, and only a tracker does: the shiver is the conversion.
    shivers = kinds(actual, 'shiver')
    conversions = {(entity, fact.split('\t')[0]) for entity, fact in kinds(in_table(expected), 'converts')}
    problems.extend(f'{entity}: vanilla converts ({which}), Horizon does not shake'
                    for entity, which in sorted(conversions - shivers))
    problems.extend(f'{entity}: Horizon shakes on {which}, vanilla has no such conversion'
                    for entity, which in sorted(shivers - conversions))
    # Seat points: compared where both sides name the seat. The seat on a baby mount is reported,
    # not enforced; a seat Horizon does not name at all is a missing fact.
    vanilla_seats, rust_seats = seats(expected), seats(actual)
    baby_mounts = []
    problems.extend(f'{entity}: Horizon names a {which} seat, vanilla has none'
                    for entity, which in sorted(rust_seats.keys() - vanilla_seats.keys()) if entity in table)
    for key in sorted(vanilla_seats):
        if key[0] not in table or key in KNOWN:
            continue
        v, r = vanilla_seats[key], rust_seats.get(key)
        if v is None or r is None or any(abs(a - b) > 1e-4 for a, b in zip(v, r)):
            line = f'{key[0]}: {key[1]} seat vanilla {v}, Horizon {r}'
            if key[1] == 'vehicle_baby':
                baby_mounts.append(line)
                continue
            problems.append(line)
        compared += 1
    mobs = {entity for entity, fact in kinds(expected, 'class') if fact == 'Mob'}
    return problems, compared, baby_mounts, sorted(mobs - table)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--prepare', action='store_true')
    args = parser.parse_args()
    build = lab.LOCAL / 'rust-entity-type-facts-parity'
    build.mkdir(parents=True, exist_ok=True)
    if args.prepare:
        lab.prepare()
    lock, jars, libraries = base.verify_artifacts()
    classes, dependencies, _ = oracle_harness.compile_oracle(
        build, 'VanillaEntityTypeFactsExporter', jars, baking.client_libraries(), lock['minecraft']['java_major'])
    vanilla, rust = build / 'vanilla.txt', build / 'rust.txt'
    oracle_harness.java_run(build, classes, dependencies, 'VanillaEntityTypeFactsExporter', [vanilla, jars['client']], 'java')
    command = oracle_harness.build_probe(build, 'entity_type_facts_fixture')
    oracle_harness.run_logged([*command, lab.RESOURCES, vanilla, rust], build, 'rust')
    expected, actual = read(vanilla, 'vanilla'), read(rust, 'rust')
    problems, compared, baby_mounts, outside = compare(expected, actual)
    table = {entity for entity, kind, _ in actual if kind == 'species'}
    if baby_mounts:
        report = build / 'baby-mount-seats.txt'
        report.write_text('\n'.join(baby_mounts) + '\n', encoding='utf-8')
    print(f'vanilla types {len({entity for entity, _, _ in expected})}, in the mob table {len(table)}, '
          f'vanilla mobs outside it {len(outside)}: {" ".join(outside)}; {compared} facts compared')
    if baby_mounts:
        print(f'{len(baby_mounts)} baby mount seat points differ and are reported, not enforced: {report}')
    if problems:
        print('\n'.join(problems))
        raise SystemExit(f'{len(problems)} divergences')
    print(f'Entity type facts parity passed: {compared} facts of {len(table)} entity types')


if __name__ == '__main__':
    main()
