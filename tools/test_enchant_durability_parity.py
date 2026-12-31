#!/usr/bin/env python3
"""Compare enchantment durability effects with vanilla.

Java (`VanillaEnchantDurabilityOracle`) loads the vanilla data pack, puts an
Unbreaking or Mending enchantment on a real `ItemStack` and calls
`EnchantmentHelper.processDurabilityChange` / `modifyDurabilityToRepairFromXp`
with a seeded level random. Rust (`enchant_durability_fixture`) evaluates the
same `minecraft:item_damage` / `minecraft:repair_with_xp` value effects through
`horizon_items::enchant::Enchantments`. Both print one integer per case.

The base corpus is Unbreaking: levels 0-3 on five damageable items, the
small/large removal paths and their seam, negative/zero/large amounts and
several random seeds. `--no-mending` leaves out Mending's XP repair and
reproduces the Unbreaking corpus exactly.

The requirement cases give an enchantment one `match_tool` requirement on each of four
effects that see an item (`item_damage`, `repair_with_xp`, `ammo_use`, `projectile_piercing`).
The fifth, `block_experience`, is not covered.
Vanilla must accept some of the stacks and refuse others for each requirement (#29078).
"""
import argparse
import json
import os
from pathlib import Path
import platform
import subprocess

try:
    from . import lab, test_rust_parity as base
except ImportError:
    import lab
    import test_rust_parity as base

ITEMS = ['minecraft:diamond_pickaxe', 'minecraft:netherite_pickaxe', 'minecraft:shield',
         'minecraft:leather_boots', 'minecraft:elytra']
UNBREAKING_LEVELS = [0, 1, 2, 3]
UNBREAKING_AMOUNTS = [0, 1, 2, 3, 4, 7, 16, 63, 64, 127, 128, 129, 1000, -1]
SEEDS = [0, 1, 2, 146, 12345, -99]
MENDING_AMOUNTS = [0, 1, 2, 5, 10, 100]
MENDING_DAMAGE = [0, 1, 5, 50, 100]


def cases(mending):
    for item in ITEMS:
        for level in UNBREAKING_LEVELS:
            for amount in UNBREAKING_AMOUNTS:
                for seed in SEEDS:
                    yield dict(mode='unbreaking', item=item, damage=10, level=level,
                               amount=amount, seed=seed)
    if mending:
        for item in ITEMS:
            for level in (1, 2, 3):
                for damage in MENDING_DAMAGE:
                    for amount in MENDING_AMOUNTS:
                        yield dict(mode='mending', item=item, damage=damage, level=level,
                                   amount=amount, seed=0)


def tool(**predicate):
    return {'type': 'minecraft:match_tool', 'predicate': predicate}


def component(**predicates):
    return tool(predicates={f'minecraft:{key}': value for key, value in predicates.items()})


WORN = component(damage={'damage': {'min': 100}})
# The requirements that every stack meets, then those that some stacks meet.
ALWAYS = [{'type': 'minecraft:match_tool'}, tool()]
REQUIREMENTS = [
    tool(items='minecraft:iron_axe'),
    tool(items=['minecraft:arrow', 'minecraft:iron_axe']),
    tool(items='#minecraft:arrows'),
    tool(count=1),
    tool(count={'min': 2, 'max': 3}),
    tool(components={'minecraft:custom_name': 'Keep'}),
    tool(components={'minecraft:max_damage': 250}),
    WORN,
    component(damage={'durability': {'max': 50}}),
    component(enchantments=[{'enchantments': 'minecraft:sharpness', 'levels': {'min': 3}}]),
    component(stored_enchantments=[{}]),
    component(custom_data='{a:"x"}'),
    component(potion_contents={'potions': 'minecraft:healing'}),
    component(trim={'material': 'minecraft:gold'}),
    component(unbreakable={}),
    component(intangible_projectile={}),
    tool(items='minecraft:iron_axe', count=1, components={'minecraft:custom_name': 'Keep'},
         predicates={'minecraft:damage': {'damage': 100}}),
    {'type': 'minecraft:inverted', 'term': WORN},
    {'type': 'minecraft:any_of', 'terms': [WORN, tool(items='minecraft:stick', count=3)]},
]
EFFECTS = ['item_damage', 'repair_with_xp', 'ammo_use', 'projectile_piercing']


def stack(name, count=1, **components):
    return {'id': f'minecraft:{name}', 'count': count,
            'components': {f'minecraft:{key}': value for key, value in components.items()}}


STACKS = [
    stack('stick'), stack('stick', 3), stack('arrow'), stack('arrow', 16), stack('arrow', custom_name='Keep'),
    stack('arrow', intangible_projectile={}), stack('spectral_arrow', 2),
    stack('tipped_arrow', potion_contents={'potion': 'minecraft:healing'}),
    stack('tipped_arrow', potion_contents={'potion': 'minecraft:swiftness'}),
    stack('iron_axe'), stack('iron_axe', damage=100), stack('iron_axe', damage=220),
    stack('iron_axe', damage=100, custom_name='Keep'), stack('iron_axe', custom_name='Other'),
    stack('iron_axe', enchantments={'minecraft:sharpness': 3}),
    stack('iron_axe', enchantments={'minecraft:sharpness': 2}),
    stack('iron_axe', custom_data={'a': 'x'}), stack('iron_axe', custom_data={'a': 'y'}), stack('iron_axe', unbreakable={}),
    stack('enchanted_book', stored_enchantments={'minecraft:mending': 1}), stack('enchanted_book'),
    stack('iron_chestplate', trim={'material': 'minecraft:gold', 'pattern': 'minecraft:coast'}),
    stack('iron_chestplate', trim={'material': 'minecraft:iron', 'pattern': 'minecraft:coast'}),
]


def requirement_enchantments():
    cost = {'base': 1, 'per_level_above_first': 0}
    return {f'parity:requirement_{i}': {
        'description': 'x', 'supported_items': 'minecraft:bow', 'weight': 1, 'max_level': 1, 'min_cost': cost,
        'max_cost': cost, 'anvil_cost': 1, 'slots': ['any'],
        'effects': {f'minecraft:{effect}': [{'effect': {'type': 'minecraft:add', 'value': 4},
                                             'requirements': requirement}] for effect in EFFECTS},
    } for i, requirement in enumerate(ALWAYS + REQUIREMENTS)}


def requirement_cases():
    for name in requirement_enchantments():
        for effect in EFFECTS:
            for item in STACKS:
                yield dict(mode=effect, enchantment=name, stack=item)


def check_requirements(cases, lines):
    """Vanilla accepts and refuses a stack for each requirement, for each effect."""
    met = {}
    for case, line in zip(cases, lines, strict=True):
        if 'enchantment' in case:
            met.setdefault((case['enchantment'], case['mode']), set()).add(int(line) >= 4)
    always = {f'parity:requirement_{i}' for i in range(len(ALWAYS))}
    for (name, effect), seen in met.items():
        assert seen == ({True} if name in always else {True, False}), (name, effect, seen)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--prepare', action='store_true')
    parser.add_argument('--reference-only', action='store_true', help='run and check vanilla alone')
    parser.add_argument('--no-mending', action='store_true',
                        help='leave out the Mending and requirement cases, reproducing the Unbreaking corpus')
    args = parser.parse_args()
    build = lab.LOCAL / 'enchant-durability-parity'
    build.mkdir(parents=True, exist_ok=True)
    report_path = build / 'report.json'
    report_path.unlink(missing_ok=True)
    if args.prepare:
        lab.prepare()
    lock, jars, libraries = base.verify_artifacts()
    resources = lab.LOCAL / 'horizon-client' / lock['minecraft']['version']
    all_cases = list(cases(not args.no_mending)) + ([] if args.no_mending else list(requirement_cases()))
    inputs = build / 'cases.jsonl'
    inputs.write_text(f'#resources {resources}\n#enchantments {json.dumps(requirement_enchantments())}\n' + ''.join(json.dumps(c) + '\n' for c in all_cases),
                      encoding='utf-8')
    oracle = lab.ROOT / 'mods/horizon/src/test/java/dev/horizonlab/parity/VanillaEnchantDurabilityOracle.java'
    sources = [oracle, Path(__file__), lab.ROOT / 'tools/test_rust_parity.py', lab.ROOT / 'tools/lab.py',
               lab.ROOT / 'crates/horizon-client/examples/probe/enchant_durability_fixture.rs',
               lab.ROOT / 'crates/horizon-items/src/enchant.rs',
               lab.ROOT / 'crates/horizon-items/src/enchant/effects.rs',
               lab.ROOT / 'crates/horizon-items/src/enchant/loader.rs',
               lab.ROOT / 'crates/horizon-items/src/enchant/selection.rs',
               lab.ROOT / 'crates/horizon-items/src/items.rs',
               lab.ROOT / 'crates/horizon-items/src/items/loader.rs',
               lab.ROOT / 'crates/horizon-items/src/items/loot.rs',
               lab.ROOT / 'crates/horizon-items/src/items/loot_eval.rs',
               lab.ROOT / 'crates/horizon-items/src/items/loot_modifiers.rs',
               lab.ROOT / 'crates/horizon-items/src/items/tool.rs',
               lab.ROOT / 'crates/horizon-items/src/loot_functions.rs',
               lab.ROOT / 'crates/horizon-items/src/item_data.rs',
               lab.ROOT / 'crates/horizon-items/src/item_data/stack.rs',
               lab.ROOT / 'crates/horizon-items/src/item_data/encode.rs',
               lab.ROOT / 'crates/horizon-items/src/item_data/decode.rs',
               lab.ROOT / 'crates/horizon-items/src/item_data/prototypes.rs']
    tested = base.source_hashes(sources)
    classes = build / 'classes'
    classes.mkdir(exist_ok=True)
    dependencies = os.pathsep.join(map(str, [jars['server'], *libraries]))
    java_root = lab.ROOT / 'mods/horizon/src/test/java'

    def run(command, name, timeout=900):
        with (build / (name + '.log')).open('w', encoding='utf-8') as log:
            subprocess.run(list(map(str, command)), cwd=lab.ROOT, check=True, timeout=timeout,
                           stdout=log, stderr=subprocess.STDOUT)

    run(['javac', '--release', lock['minecraft']['java_major'], '-proc:none', '-sourcepath', str(java_root),
         '-cp', dependencies, '-d', classes, oracle], 'compile-java')
    run(['java', '-Xmx2g', '-cp', str(classes) + os.pathsep + dependencies,
         'dev.horizonlab.parity.VanillaEnchantDurabilityOracle', inputs, build / 'client.txt'], 'client')
    check_requirements(all_cases, (build / 'client.txt').read_text(encoding='utf-8').split())
    if args.reference_only:
        return
    run(['cargo', 'build', '--profile', 'fast', '-p', 'horizon-client-lib', '--example', 'client_probe'],
        'compile-rust', timeout=3600)
    metadata = json.loads(subprocess.check_output(['cargo', 'metadata', '--no-deps', '--format-version', '1'],
                                                  cwd=lab.ROOT, text=True))
    binary = Path(metadata['target_directory']) / 'fast/examples/client_probe'
    run([binary, 'enchant_durability_fixture', inputs, build / 'rust.txt'], 'rust')
    matched = base.compare(build / 'client.txt', build / 'rust.txt')
    base.ensure_sources_unchanged(sources, tested)
    lab.write_json(report_path, {
        'schema': 1, 'minecraft': lock['minecraft']['version'], 'platform': platform.platform(),
        'cases': len(all_cases), 'matched': matched, 'sources_sha256': tested,
        'scope': 'EnchantmentHelper.processDurabilityChange (Unbreaking item_damage remove_binomial, '
                 'small/large paths, level scaling and seeded random draws) and '
                 'modifyDurabilityToRepairFromXp (Mending repair_with_xp multiply) over real ItemStacks, and the '
                 'match_tool requirements of these, processAmmoUse and getPiercingCount. '
                 'Other enchantment effects, the equipment slots and the Game repair loop remain separate.'})
    print(f'{len(all_cases):,} enchant durability cases match vanilla ({matched} output lines): {report_path}',
          flush=True)


if __name__ == '__main__':
    main()
