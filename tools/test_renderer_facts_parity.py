#!/usr/bin/env python3
"""Compare the renderer facts with vanilla: for every type in the mob table, the layers its vanilla
renderer adds and the `CustomHeadLayer.Transforms` of its head layer, with `VanillaRendererFactsExporter`
(the constructors of the client's renderer classes, read with javap), and for five thrown kinds whether
vanilla draws them as `ThrownItemRenderer`'s item billboard. Horizon's side: `custom_head` and
`wings` are `renderer_facts::head_transforms` and `renderer_facts::has_wings_layer`, the tables the game
draws mobs by; `armor` and `held` are the stock layer mask a mod can hide or redraw
(`stock_layer_mask::supported_for_species`), which names what the mod API offers, not what the game draws;
`outer` is a `#outer` model of `render::layers`; a thrown kind is drawn by `projectile_geometry` as
`ProjectileKind::is_item_billboard` says."""
import argparse

try:
    from . import lab, oracle_harness, test_model_baking_parity as baking, test_rust_parity as base
except ImportError:
    import lab, oracle_harness
    import test_model_baking_parity as baking
    import test_rust_parity as base

# Facts that stand apart for a reason of their own, reported and not compared:
# `(entity id, fact): the reason`. Every entry has to be on at least one side, or the run reports it.
# The thrown kinds the fixture prints a projectile fact for; a fixture that loses one compares
# less, which must not read as agreement.
THROWN = {'minecraft:snowball', 'minecraft:egg', 'minecraft:ender_pearl', 'minecraft:ice_ball',
          'minecraft:llama_spit'}
KNOWN = {
    # Vanilla's `AvatarRenderer` adds a `WingsLayer`. Horizon draws a mannequin's head layer through
    # `render::avatar`, but its wings through the mobs' table, which leaves the mannequin out: a
    # mannequin's elytra draws no wings yet. A difference of its own, left for its own change.
    ('minecraft:mannequin', 'wings'): 'Horizon draws no wings on a mannequin yet',
}


def read(path):
    """One side's lines as `(entity id, kind, fact)`."""
    return {tuple(line.split('\t', 2)) for line in path.read_text(encoding='utf-8').splitlines()}


def compare(expected, actual):
    """Vanilla's rows against Horizon's, for the types of the mob table: the problems and the number of
    compared facts."""
    table = {entity for entity, kind, _ in actual if kind == 'species'}
    problems, compared = [], 0
    kinds = lambda rows, kind: {(entity, fact) for entity, k, fact in rows if k == kind}

    def same(wanted, checked, what):
        nonlocal compared
        wanted, checked = wanted - set(KNOWN), checked - set(KNOWN)
        compared += len(wanted & checked)
        problems.extend(f'{entity}: vanilla {what} {fact}, Horizon has neither' for entity, fact in sorted(wanted - checked))
        problems.extend(f'{entity}: Horizon {what} {fact}, vanilla has neither' for entity, fact in sorted(checked - wanted))

    # A vanilla mob the exporter could neither build nor find a renderer for has no facts left: the run is incomplete.
    renderers = kinds(expected, 'renderer')
    problems.extend(f'{entity}: the exporter found no vanilla renderer, its facts are missing'
                    for entity, name in sorted(renderers) if entity in table and name in ('?', '!'))
    # Every type of the mob table takes its facts from a vanilla renderer; a type the exporter did not
    # reach would compare nothing, which must not read as agreement.
    problems.extend(f'{entity}: the exporter has no line for this type, its facts are missing'
                    for entity in sorted(table) if entity not in {entity for entity, _ in renderers})
    # The layers of the kinds Horizon's tables answer for; a layer of another kind has no counterpart here.
    in_table = lambda rows: {row for row in rows if row[0] in table}
    vanilla_layers = {(entity, fact) for entity, fact in in_table(kinds(expected, 'layer')) if not fact.startswith('other:')}
    rust_layers = kinds(actual, 'layer')
    same(vanilla_layers, rust_layers, 'layer')
    # A fact that stands apart is on a side; an entry that matches neither side is out of date.
    problems.extend(f'{entity}: {fact} stands apart in KNOWN, but neither side has it'
                    for entity, fact in sorted(set(KNOWN)) if entity in table
                    and (entity, fact) not in vanilla_layers | rust_layers)
    # The transforms of the head layer, compared where both sides draw one.
    rust_heads = dict(kinds(actual, 'head'))
    for entity, fact in sorted(kinds(expected, 'head')):
        if entity not in table or (entity, 'custom_head') not in rust_layers:
            continue  # a head layer one side has and the other has not is reported with the layers
        if '?' in fact:
            problems.append(f'{entity}: the exporter could not read the vanilla head transforms')
            continue
        if entity not in rust_heads:
            problems.append(f'{entity}: Horizon has a head layer but prints no head transforms')
            continue
        wanted = [float(x) for x in fact.split()]
        got = [float(x) for x in rust_heads[entity].split()]
        # `not all(…)`: a NaN on either side is a mismatch, where `abs(a - b) > 1e-5` would pass it.
        if len(wanted) != len(got) or not all(abs(a - b) <= 1e-5 for a, b in zip(wanted, got)):
            problems.append(f'{entity}: head transforms vanilla {fact}, Horizon {" ".join(map(str, got))}')
        else:
            compared += 1
    # The thrown kinds of THROWN: whether vanilla's renderer of each is `ThrownItemRenderer`, as
    # Horizon's drawing of it is the item billboard. The other projectiles compare nothing here.
    problems.extend(f'{entity}: the fixture prints no projectile fact'
                    for entity in sorted(THROWN - {entity for entity, _ in kinds(actual, 'projectile')}))
    same({(entity, fact) for entity, fact in kinds(expected, 'projectile') if entity in THROWN},
         {(entity, fact) for entity, fact in kinds(actual, 'projectile') if entity in THROWN},
         'projectile renderer')
    vanilla_heads = {entity for entity, _ in kinds(expected, 'head')}
    problems.extend(f'{entity}: Horizon has head transforms, vanilla draws no head layer'
                    for entity in sorted(rust_heads) if entity in table and entity not in vanilla_heads)
    return problems, compared


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--prepare', action='store_true')
    args = parser.parse_args()
    build = lab.LOCAL / 'rust-renderer-facts-parity'
    build.mkdir(parents=True, exist_ok=True)
    if args.prepare:
        lab.prepare()
    lock, jars, libraries = base.verify_artifacts()
    classes, dependencies, _ = oracle_harness.compile_oracle(
        build, 'VanillaRendererFactsExporter', jars, baking.client_libraries(), lock['minecraft']['java_major'])
    vanilla, rust = build / 'vanilla.txt', build / 'rust.txt'
    oracle_harness.java_run(build, classes, dependencies, 'VanillaRendererFactsExporter', [vanilla, jars['client']], 'java')
    command = oracle_harness.build_probe(build, 'renderer_facts_fixture')
    oracle_harness.run_logged([*command, lab.RESOURCES, vanilla, rust], build, 'rust')
    expected, actual = read(vanilla), read(rust)
    problems, compared = compare(expected, actual)
    table = {entity for entity, kind, _ in actual if kind == 'species'}
    vanilla_types = {entity for entity, _, _ in expected}
    print(f'vanilla types {len(vanilla_types)}, in the mob table {len(table)}; {compared} facts compared')
    # A vanilla type with facts of the compared kinds that the mob table leaves out compares nothing:
    # named here, so that a type the fixture loses does not pass for agreement.
    compared_kinds = ({entity for entity, kind, fact in expected if kind == 'layer' and not fact.startswith('other:')}
                      | {entity for entity, kind, _ in expected if kind == 'head'})
    outside = sorted(compared_kinds - table)
    if outside:
        print(f'vanilla types with renderer facts outside the mob table, not compared ({len(outside)}): '
              + ' '.join(outside))
    apart = sorted(key for key in KNOWN if key[0] in table)
    if apart:
        noun, verb = ('fact', 'stands apart and is') if len(apart) == 1 else ('facts', 'stand apart and are')
        print(f'{len(apart)} {noun} {verb} reported, not compared: '
              + '; '.join(f'{entity} {fact} ({KNOWN[(entity, fact)]})' for entity, fact in apart))
    # An empty or near-empty run compares nothing: the fixture did not read the mob table, or the
    # exporter produced no facts; main's tables agree with vanilla on more than fifty.
    if len(table) < 50 or compared < 50:
        problems.append(f'the run is incomplete: {len(table)} types in the mob table, {compared} facts compared')
    if problems:
        print('\n'.join(problems))
        raise SystemExit(f'{len(problems)} divergences')
    print(f'Renderer facts parity passed: {compared} facts of {len(table)} entity types')


if __name__ == '__main__':
    main()
