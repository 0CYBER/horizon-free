#!/usr/bin/env python3
"""Compare superflat chunks block-for-block with vanilla, decoration included.

A superflat world decorates its layers with what `FlatLevelGeneratorSettings.adjustGenerationSettings`
keeps of its biome: the lava lakes when `lakes` is on, the biome's placed features when `features` is
on (but those of the two structure steps, and its own lakes step when `lakes` is on), and one
`FillLayerFeature` per layer that is not opaque to MOTION_BLOCKING. Its structures come from its
`structure_overrides`.

Vanilla side: VanillaChunkGenerationOracle with a flat preset per request, which builds a real
FlatLevelSource from the `flat_level_generator_preset` registry and runs every generation stage
through WorldGenRegion instances. Horizon side: chunk_dump with the same variable, generating with
OverworldGenerator::flat. Every block state, quart biome and block entity of each target chunk is
compared. Presets that decorate must hold blocks beyond their layers in vanilla, so the comparison is
known to cover the decoration.

usage: test_flat_generation_parity.py [--preset ID] [--seed N] [--sites K]
"""
import argparse
import json
import os
import random
import sys

try:
    from . import lab, test_chunk_generation_parity as chunks
except ImportError:
    import lab
    import test_chunk_generation_parity as chunks

# The three presets that decorate (Overworld with lakes too), then three that only place their layers
# and structures: Snowy Kingdom's snow is a FillLayerFeature, the others check the structure steps.
PRESETS = [
    'minecraft:overworld',
    'minecraft:desert',
    'minecraft:tunnelers_dream',
    'minecraft:snowy_kingdom',
    'minecraft:bottomless_pit',
    'minecraft:water_world',
]
SEEDS = [12345, -7046029254386353131]


def build_dir():
    path = lab.LOCAL / 'flat-generation-parity'
    path.mkdir(parents=True, exist_ok=True)
    return path


def preset_settings(preset):
    namespace, path = preset.split(':', 1)
    file = chunks.RESOURCES / f'data/{namespace}/worldgen/flat_level_generator_preset/{path}.json'
    return json.loads(file.read_text())['settings']


def beyond_layers(dump, settings, names):
    """How many blocks of the dump are neither air nor a block of the preset's layers."""
    layers = {layer['block'] for layer in settings['layers']}
    excluded = {str(i) for i, name in enumerate(names) if name.split('[', 1)[0] in layers}
    excluded.add(chunks.AIR)
    return sum(state not in excluded for chunk in dump.values() for row in chunk['y'].values()
               for state in row.split())


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--preset', action='append', help='run only this preset (repeatable)')
    parser.add_argument('--seed', type=int, action='append', help='run only this seed (repeatable)')
    parser.add_argument('--sites', type=int, default=2, help='sites per seed besides 0,0')
    parser.add_argument('--radius', type=int, default=1, help='chunk radius around each site')
    args = parser.parse_args()
    os.environ['HORIZON_PHASE'] = 'full'
    oracle = chunks.Oracle(build_dir(), options=('-Xmx4G', '-XX:ActiveProcessorCount=2'))
    binary = chunks.rust_binary()
    names = chunks.state_names()
    differing = 0
    undecorated = []
    # A FlatLevelSource can modify its preset's layers. Load each preset just once per JVM.
    for seed in args.seed or SEEDS:
        rng = random.Random(seed)
        r = args.radius
        sites = [(0, 0)] + [(rng.randint(-400, 400), rng.randint(-400, 400)) for _ in range(args.sites)]
        rects = [f'{x - r},{z - r},{x + r},{z + r}' for x, z in sites]
        jobs = [chunks.Dump(f'{preset.split(":", 1)[1]}-{seed}', seed, 'overworld', rects, flat=preset)
                for preset in args.preset or PRESETS]
        for job, (vanilla, rust, stderr) in zip(jobs, chunks.dumps(oracle, binary, jobs), strict=True):
            tag = job.tag
            settings = preset_settings(job.flat)
            decorates = settings.get('features') or settings.get('lakes')
            for line in stderr.splitlines()[:5]:
                print('  horizon:', line)
            counts = chunks.compare(vanilla, rust, names, tag)
            differing += counts[0]
            extra = beyond_layers(vanilla, settings, names)
            if decorates and not extra:
                undecorated.append(tag)
            print(f'{tag}: {len(vanilla)} chunks, {extra} decorated blocks in vanilla, differing chunks {counts[0]} '
                  f'(blocks {counts[1]}, biome cells {counts[2]}, block entities {counts[3]})', flush=True)
    if undecorated:
        sys.exit('vanilla placed nothing beyond the layers, so the decoration went unchecked: ' + ', '.join(undecorated))
    if differing:
        sys.exit(f'{differing} chunks differ from vanilla')
    print('Flat generation parity passed')


if __name__ == '__main__':
    main()
