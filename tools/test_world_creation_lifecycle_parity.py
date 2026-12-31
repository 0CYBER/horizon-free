#!/usr/bin/env python3
"""Compare world creation's experimental checks (CreateWorldScreen.onCreate) with the pinned client:
the baked dimensions' lifecycle (WorldDimensions.bake) and FeatureFlags.isExperimental."""
import copy
import json
import zipfile

try:
    from . import lab, oracle_harness as harness, test_rust_parity as base
except ImportError:
    import lab, oracle_harness as harness, test_rust_parity as base


def presets():
    _, jars, _ = base.verify_artifacts()
    prefix = 'data/minecraft/worldgen/world_preset/'
    with zipfile.ZipFile(jars['client']) as jar:
        return {name[len(prefix):-5]: json.loads(jar.read(name))['dimensions']
                for name in sorted(jar.namelist()) if name.startswith(prefix) and name.endswith('.json')}


def variants(normal):
    def edit(change):
        dims = copy.deepcopy(normal)
        change(dims)
        return dims
    inline = {'type': 'minecraft:multi_noise', 'biomes': [{'biome': 'minecraft:plains', 'parameters': dict(
        temperature=0.0, humidity=0.0, continentalness=0.0, erosion=0.0, weirdness=0.0, depth=0.0, offset=0.0)}]}
    return {
        'extra_dimension': edit(lambda d: d.__setitem__('example:moon', copy.deepcopy(d['minecraft:overworld']))),
        'missing_end': edit(lambda d: d.pop('minecraft:the_end')),
        'nether_with_overworld_settings': edit(
            lambda d: d['minecraft:the_nether']['generator'].__setitem__('settings', 'minecraft:overworld')),
        'nether_with_overworld_preset': edit(
            lambda d: d['minecraft:the_nether']['generator']['biome_source'].__setitem__('preset', 'minecraft:overworld')),
        'overworld_with_inline_biomes': edit(
            lambda d: d['minecraft:overworld']['generator'].__setitem__('biome_source', inline)),
        'overworld_caves_type': edit(lambda d: d['minecraft:overworld'].__setitem__('type', 'minecraft:overworld_caves')),
        'overworld_nether_type': edit(lambda d: d['minecraft:overworld'].__setitem__('type', 'minecraft:the_nether')),
        'end_with_fixed_biome': edit(lambda d: d['minecraft:the_end']['generator'].__setitem__(
            'biome_source', {'type': 'minecraft:fixed', 'biome': 'minecraft:the_end'})),
    }


FLAGS = {
    'no_flags': '', 'vanilla': 'minecraft:vanilla',
    'trade_rebalance': 'minecraft:vanilla,minecraft:trade_rebalance',
    'redstone_experiments': 'minecraft:vanilla,minecraft:redstone_experiments',
    'minecart_improvements': 'minecraft:minecart_improvements',
    'unknown_flag': 'minecraft:vanilla,example:not_a_flag',
}


def cases(build):
    dims = presets()
    dims.update(variants(dims['normal']))
    lines = [f'dims\t{name}\t{json.dumps(value, sort_keys=True)}' for name, value in dims.items()]
    lines += [f'flags\t{name}\t{value}' for name, value in FLAGS.items()]
    path = build / 'cases.txt'
    path.write_text('\n'.join(lines) + '\n')
    return path, len(lines)


if __name__ == '__main__':
    harness.differential(
        'world-creation-lifecycle-parity', 'VanillaWorldCreationLifecycleOracle', 'world_creation_lifecycle_fixture',
        cases, 'baked dimension lifecycle and experimental feature flags of world creation',
        sources=[lab.ROOT / 'crates/horizon-client/src/save.rs', lab.ROOT / 'crates/horizon-client/src/title.rs',
                 lab.ROOT / 'crates/horizon-client/src/title/worlds.rs',
                 lab.ROOT / 'crates/horizon-client/src/title/navigation.rs'],
        expected_lines=2 * (7 + 8 + len(FLAGS)))
