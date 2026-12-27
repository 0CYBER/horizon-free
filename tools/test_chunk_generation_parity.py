#!/usr/bin/env python3
"""Compare whole generated chunks block-for-block with vanilla.

Vanilla side: VanillaChunkGenerationOracle drives the actual ChunkGenerator
stages (structure starts and references, biomes, terrain with surface and
carvers, then biome decoration with every placed feature and structure piece)
through real WorldGenRegion instances. Horizon side: the chunk_dump probe
runs the same stages in the same order. Every block state, quart biome and
block entity (canonical NBT) of each target chunk is compared.

Cases: terrain sites for several seeds across the overworld, the Nether and the
End, plus rectangles around vanilla structure starts found by scanning each
seed (villages, mineshafts, strongholds, ancient cities, trial chambers,
monuments, mansions, ...), and the fixed sites of REGRESSIONS.

usage: test_chunk_generation_parity.py [--seeds N] [--per-structure K]
       [--filter REGEX] [--dimension overworld|the_nether|the_end] [--keep]
       [--start-census]
"""
import argparse
from concurrent.futures import ThreadPoolExecutor
from dataclasses import dataclass
import json
import os
import random
import re
import subprocess
import sys
import time
from collections import Counter, defaultdict
from pathlib import Path

try:
    from . import lab, test_rust_parity as base
except ImportError:
    import lab
    import test_rust_parity as base

SEEDS = [12345, -7046029254386353131, 987654321987, 4242, -1, 0x5DEECE66D, 20260607, 777]
# Sites from bug reports, compared on every run: seed, dimension, chunk
# rectangle x0,z0,x1,z1 and label.
REGRESSIONS = [
    (-1860902098141295193, 'the_nether', '-1,6,3,9', 'bastion_remnant across 20 chunks (#249)'),
]
# Focused structure-start census: 26.4's createStructures runs asynchronously, so
# reading a chunk before its future joins silently drops otherwise valid starts.
START_CENSUS = [
    ('trial_chamber', (118, -303, 118, -303)),
    ('origin', (-8, -8, 8, 8)),
]
RESOURCES = lab.RESOURCES
ORACLE = lab.ROOT / 'mods/horizon/src/test/java/dev/horizonlab/parity/VanillaChunkGenerationOracle.java'


def build_dir():
    path = lab.LOCAL / 'chunk-generation-parity'
    path.mkdir(parents=True, exist_ok=True)
    return path


class Oracle:
    def __init__(self, build=None, options=('-Xmx8G',)):
        self.build = build or build_dir()
        self.options = options
        self.lock, self.jars, self.libraries = base.verify_artifacts()
        self.dependencies = os.pathsep.join(map(str, [self.jars['server'], *self.libraries]))
        self.classes = self.build / 'classes'
        self.classes.mkdir(exist_ok=True)
        result = subprocess.run(['javac', '--release', str(self.lock['minecraft']['java_major']), '-proc:none', '-cp', self.dependencies,
                                 '-d', str(self.classes), str(ORACLE)], capture_output=True, text=True)
        if result.returncode:
            raise SystemExit('javac failed:\n' + result.stderr[-4000:])

    def run(self, out, args):
        self.invoke([args[0], out, *args[1:]])

    def batch(self, requests):
        # Keep each order file and output path a separate argument for parity_shim's dependency tracking.
        command = ['batch']
        for order, flat, args in requests:
            command.extend([len(args), order or '', flat or '', *args])
        if len(command) > 1:
            self.invoke(command)

    def invoke(self, args):
        result = subprocess.run(['java', *self.options, '-cp', str(self.classes) + os.pathsep + self.dependencies,
                                 'dev.horizonlab.parity.VanillaChunkGenerationOracle', *map(str, args)],
                                capture_output=True, text=True, env=dict(os.environ))
        if result.returncode:
            output = (result.stdout + result.stderr).splitlines()
            lines = [l for l in output if 'Exception' in l or 'Caused' in l or '\tat ' in l]
            # A JVM that dies without an exception (killed for memory, no heap to reserve) has none of those lines:
            # say how it ended and show its last output, or the failure reads as an empty message.
            how = f'exit {result.returncode}' + (' (killed by signal %d)' % -result.returncode if result.returncode < 0 else '')
            raise SystemExit(f'oracle failed ({how}): ' + ' | '.join(lines[:10] or output[-10:]))


def rust_binary():
    subprocess.run(['cargo', 'build', '--profile', 'fast', '-q', '-p', 'horizon-world', '--example', 'world_probe'], check=True, cwd=lab.ROOT)
    metadata = json.loads(subprocess.check_output(['cargo', 'metadata', '--no-deps', '--format-version', '1'], cwd=lab.ROOT, text=True))
    return Path(metadata['target_directory']) / 'fast/examples/world_probe'


def run_rust(binary, out, seed, dimension, rects, scan=False, *, order=None, flat=None):
    env = dict(os.environ)
    if order:
        env['HORIZON_ORDER'] = str(order)
    if flat:
        env['HORIZON_FLAT'] = flat
    if scan:
        env['HORIZON_SCAN'] = '1'
    with open(out, 'w') as handle:
        result = subprocess.run([str(binary), 'chunk_dump', str(RESOURCES), str(seed), dimension, *rects], stdout=handle, stderr=subprocess.PIPE, text=True, env=env, cwd=lab.ROOT)
    if result.returncode:
        raise SystemExit('chunk_dump failed: ' + result.stderr[-2000:])
    return result.stderr


@dataclass
class Dump:
    tag: str
    seed: int
    dimension: str
    rects: list[str]
    order: Path | None = None
    flat: str | None = None


def dumps(oracle, binary, jobs, *, reuse=False):
    """Run one Java batch alongside sequential Rust probes, then read one pair at a time."""
    if not jobs:
        return
    if len({job.tag for job in jobs}) != len(jobs):
        # Repeated command-line selections must each compare their own outputs.
        for job in jobs:
            yield from dumps(oracle, binary, [job], reuse=reuse)
        return
    paths = [(oracle.build / f'vanilla-{j.tag}.txt', oracle.build / f'rust-{j.tag}.txt') for j in jobs]
    requests = [(j.order, j.flat, ['dump', path, j.seed, j.dimension, *j.rects])
                for j, (path, _) in zip(jobs, paths) if not (reuse and path.exists())]
    with ThreadPoolExecutor(1) as pool:
        vanilla = pool.submit(oracle.batch, requests)
        logs = [run_rust(binary, path, j.seed, j.dimension, j.rects, order=j.order, flat=j.flat)
                for j, (_, path) in zip(jobs, paths)]
        vanilla.result()
    for job, (vanilla_path, rust_path), stderr in zip(jobs, paths, logs, strict=True):
        reference = parse(vanilla_path)
        for rect in job.rects:
            x0, z0, x1, z1 = map(int, rect.split(','))
            for z in range(z0, z1 + 1):
                for x in range(x0, x1 + 1):
                    if (x, z) not in reference:
                        raise AssertionError(f'{job.tag}: missing vanilla chunk {x},{z}')
        yield reference, parse(rust_path), stderr


def parse(path):
    chunks, current = {}, None
    for line in Path(path).read_text().splitlines():
        if line.startswith('chunk '):
            _, x, z = line.split()
            current = (int(x), int(z))
            chunks[current] = {'q': {}, 'y': {}, 'be': {}, 't': [], 'p': []}
        elif line.startswith('q '):
            _, q, row = line.split(' ', 2)
            chunks[current]['q'][int(q)] = row
        elif line.startswith('y '):
            _, y, row = line.split(' ', 2)
            chunks[current]['y'][int(y)] = row
        elif line.startswith('t '):
            chunks[current]['t'].append(line[2:])
        elif line.startswith('p '):
            chunks[current]['p'].append(line[2:])
        elif line.startswith('be '):
            head, *forms = line.split('\t')
            parts = head.split(' ')
            chunks[current]['be'][(int(parts[1]), int(parts[2]), int(parts[3]))] = forms
    return chunks


def parse_nbt(text, i=0):
    """Canonical NBT text -> Python values (typed scalars as (type, text) tuples)."""
    c = text[i]
    if c == '{':
        i += 1
        value = {}
        while text[i] != '}':
            j = text.index('=', i)
            key = text[i:j]
            value[key], i = parse_nbt(text, j + 1)
            i += 1  # comma
        return value, i + 1
    if c == '[':
        i += 1
        items = []
        while text[i] != ']':
            item, i = parse_nbt(text, i)
            items.append(item)
            i += 1
        return items, i + 1
    if c == '"':
        i += 1
        out = []
        while text[i] != '"':
            if text[i] == '\\':
                i += 1
            out.append(text[i])
            i += 1
        return ('str', ''.join(out)), i + 1
    if c in 'BIL' and text[i + 1] == '[':
        j = text.index(']', i)
        return (c, text[i + 2:j]), j + 1
    j = i + 1
    while j < len(text) and text[j] not in ',}]':
        j += 1
    return (c, text[i + 1:j]), j


def nbt_matches(vanilla, rust, default):
    """Horizon stores the placed data only; vanilla saves defaults too. Every key
    Horizon sets must match, and every other vanilla key must be what vanilla
    loads for an absent key (the oracle's second form)."""
    if isinstance(vanilla, dict) and isinstance(rust, dict):
        default = default if isinstance(default, dict) else {}
        if 'LootTableSeed' in rust and 'LootTable' not in rust:
            rust = {k: v for k, v in rust.items() if k != 'LootTableSeed'}  # vanilla saves the seed only with a table
        for key, value in vanilla.items():
            if key in ('x', 'y', 'z') or (key == 'components' and value == {}):
                continue
            if key in rust:
                if not nbt_matches(value, rust[key], default.get(key)):
                    return False
            elif value != default.get(key):
                return False
        return all(key in vanilla or key in ('x', 'y', 'z') or nbt_matches(default.get(key), rust[key], None) or (key, rust[key]) == VAULT_REWARD
                   or omitted_on_save(key, rust) for key in rust)
    if isinstance(vanilla, tuple) and vanilla[0] == 'str' and isinstance(rust, dict) and set(rust) == {'text'}:
        # A literal text component saves as its plain string: {text:"a"} is "a".
        return vanilla == rust['text']
    if isinstance(vanilla, list) and isinstance(rust, list):
        return len(vanilla) == len(rust) and all(nbt_matches(a, b, None) for a, b in zip(vanilla, rust))
    if isinstance(vanilla, tuple) and isinstance(rust, tuple) and vanilla[0] in 'bsil' and rust[0] in 'bsil':
        # Structure templates keep their stored integer width; vanilla re-saves block entities with its own.
        return vanilla[1] == rust[1]
    return vanilla == rust


def omitted_on_save(key, rust):
    """Template keys that vanilla's codecs leave out when re-saving the loaded block entity."""
    if key == 'patterns' and rust[key] == []:
        return True  # BannerBlockEntity saves its patterns only when there are some
    # SignText saves filtered_messages only when some line differs from messages.
    return key == 'filtered_messages' and rust[key] == rust.get('messages')


def entity_matches(vanilla, rust):
    if vanilla is None:
        return False
    if rust is None:
        # A DUMMY pending entry in a proto chunk: vanilla creates the default block entity on demand.
        return nbt_matches(parse_nbt(vanilla[0])[0], {}, parse_nbt(vanilla[1])[0])
    return nbt_matches(parse_nbt(vanilla[0])[0], parse_nbt(rust[0])[0], parse_nbt(vanilla[1])[0])


def state_names():
    facts = json.loads((RESOURCES / 'facts.json').read_text())
    return [s[3].removeprefix('Block{').replace('}', '', 1) for s in facts['states']]


AIR = '0'
# A vault's config omits its default reward table when saved by vanilla; templates spell it out.
VAULT_REWARD = ('loot_table', ('str', 'minecraft:chests/trial_chambers/reward'))


def compare(vanilla, rust, names, label, limit=6, quiet=False):
    """Returns (differing chunks, differing blocks, differing biome cells, differing block entities)."""
    chunks = blocks = biomes = entities = 0
    for pos in sorted(vanilla):
        a, b = vanilla[pos], rust.get(pos)
        if b is None:
            print(f'  {label} chunk {pos}: missing from Horizon output')
            chunks += 1
            continue
        block_diffs, biome_diffs, entity_diffs = [], [], []
        for y in sorted(a['y']):
            ra, rb = a['y'][y], b['y'].get(y)
            if ra == rb:
                continue
            if rb is None:
                # Above the noise height (Nether roof, End sky) Horizon keeps no section; vanilla's is all air.
                if set(ra.split(' ')) != {AIR}:
                    block_diffs.append((pos[0] * 16, y, pos[1] * 16, 'non-air section', 'section missing'))
                continue
            for i, (u, v) in enumerate(zip(ra.split(' '), rb.split(' '))):
                if u != v:
                    block_diffs.append((pos[0] * 16 + i % 16, y, pos[1] * 16 + i // 16, names[int(u)], names[int(v)]))
        for q in sorted(a['q']):
            if q not in b['q']:
                continue  # biomes of sections Horizon does not generate (above the noise height)
            if a['q'][q] != b['q'].get(q):
                for i, (u, v) in enumerate(zip(a['q'][q].split(' '), b['q'].get(q, '').split(' '))):
                    if u != v:
                        biome_diffs.append((pos[0] * 4 + i % 4, q, pos[1] * 4 + i // 4, u, v))
        for key in sorted(set(a['be']) | set(b['be'])):
            if not entity_matches(a['be'].get(key), b['be'].get(key)):
                entity_diffs.append((key, a['be'].get(key, [None])[0], (b['be'].get(key) or [None])[0]))
        # Scheduled ticks run once the chunk is live (leaves at a tree's edge, lake fluids).
        if a.get('t', []) != b.get('t', []):
            ta, tb = a.get('t', []), b.get('t', [])
            first = next((i for i, (u, v) in enumerate(zip(ta, tb)) if u != v), min(len(ta), len(tb)))
            block_diffs.append((pos[0] * 16, 0, pos[1] * 16, f'{len(ta)} ticks, #{first}: {ta[first] if first < len(ta) else "-"}',
                                f'{len(tb)} ticks, #{first}: {tb[first] if first < len(tb) else "-"}'))
        # Postprocessing marks: their fluids tick and their blocks are reshaped once the chunk is live.
        if a.get('p', []) != b.get('p', []):
            pa, pb = a.get('p', []), b.get('p', [])
            first = next((i for i, (u, v) in enumerate(zip(pa, pb)) if u != v), min(len(pa), len(pb)))
            extra = Counter(pb) - Counter(pa)
            missing = Counter(pa) - Counter(pb)
            block_diffs.append((pos[0] * 16, 0, pos[1] * 16,
                                f'{len(pa)} postprocessing marks, #{first}: {pa[first] if first < len(pa) else "-"}'
                                f' ({sum(missing.values())} not in Horizon, e.g. {next(iter(missing), "-")})',
                                f'{len(pb)} marks, #{first}: {pb[first] if first < len(pb) else "-"}'
                                f' ({sum(extra.values())} not in vanilla, e.g. {next(iter(extra), "-")})'))
        if block_diffs or biome_diffs or entity_diffs:
            chunks += 1
            blocks += len(block_diffs)
            biomes += len(biome_diffs)
            entities += len(entity_diffs)
            if quiet:
                continue
            print(f'  {label} chunk {pos}: {len(block_diffs)} blocks, {len(biome_diffs)} biome cells, {len(entity_diffs)} block entities')
            for d in block_diffs[:limit]:
                print(f'    block {d[0]} {d[1]} {d[2]}: vanilla {d[3]} / horizon {d[4]}')
            for d in biome_diffs[:2]:
                print(f'    biome quart {d[0]} {d[1]} {d[2]}: vanilla {d[3]} / horizon {d[4]}')
            for d in entity_diffs[:3]:
                print(f'    block entity {d[0]}: vanilla {d[1]} / horizon {d[2]}')
    return chunks, blocks, biomes, entities


def scans(oracle, sites):
    paths = [oracle.build / f'scan-{dimension}-{seed}.txt' for seed, dimension, _ in sites]
    oracle.batch((None, None, ['scan', path, seed, dimension, -r, -r, r, r])
                 for path, (seed, dimension, r) in zip(paths, sites))
    return [read_starts(path) for path in paths]


def read_starts(out):
    starts = []
    for line in out.read_text().splitlines():
        t = line.split()
        if t and t[0] == 'start':
            starts.append((t[1], int(t[2]), int(t[3]), tuple(map(int, t[4:10]))))
    return starts


def check_start_census(oracle, binary, seed=12345, dimension='overworld'):
    paths = [oracle.build / f'census-vanilla-{dimension}-{seed}-{label}.txt' for label, _ in START_CENSUS]
    oracle.batch((None, None, ['scan', path, seed, dimension, *rect])
                 for path, (_, rect) in zip(paths, START_CENSUS))
    for vanilla_path, (label, (x0, z0, x1, z1)) in zip(paths, START_CENSUS):
        rust_path = build_dir() / f'census-rust-{dimension}-{seed}-{label}.txt'
        run_rust(binary, rust_path, seed, dimension, [f'{x0},{z0},{x1},{z1}'], scan=True)
        vanilla = sorted(line for line in vanilla_path.read_text().splitlines() if line.startswith('start '))
        rust = sorted(line for line in rust_path.read_text().splitlines() if line.startswith('start '))
        if vanilla != rust:
            print(f'start census {label}: vanilla {len(vanilla)} starts, horizon {len(rust)} starts')
            print('  vanilla:', *vanilla, sep='\n    ')
            print('  horizon:', *rust, sep='\n    ')
            raise SystemExit(1)
        print(f'start census {label}: {len(vanilla)} starts match')


def pick_structures(starts, per_kind, rng):
    by_kind = defaultdict(list)
    for s in starts:
        by_kind[s[0]].append(s)
    picked = []
    for kind, items in sorted(by_kind.items()):
        items.sort(key=lambda s: abs(s[1]) + abs(s[2]))
        # Nearest first, then random ones, so that variants (village types) differ.
        chosen = items[:1] + rng.sample(items[1:], min(per_kind - 1, len(items) - 1))
        picked.extend(chosen[:per_kind])
    return picked


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--seeds', type=int, default=3)
    parser.add_argument('--seed', type=int, action='append', help='run only this seed (repeatable)')
    parser.add_argument('--per-structure', type=int, default=2)
    parser.add_argument('--sites', type=int, default=6, help='terrain sites per overworld seed')
    parser.add_argument('--radius', type=int, default=1, help='chunk radius around each site')
    parser.add_argument('--scan-radius', type=int, default=180)
    parser.add_argument('--limit', type=int, default=6, help='block differences shown per chunk')
    parser.add_argument('--summary', action='store_true', help='one line per differing site')
    parser.add_argument('--rect', action='append', help='compare only this x0,z0,x1,z1 chunk rectangle (repeatable)')
    parser.add_argument('--filter', help='regex over structure names')
    parser.add_argument('--dimension', action='append')
    parser.add_argument('--phase', choices=['terrain', 'structures', 'full'], default='full', help='stop before features, or run structure pieces only')
    parser.add_argument('--terrain-only', action='store_true', help='skip the structure sites')
    parser.add_argument('--structures-only', action='store_true')
    parser.add_argument('--start-census', action='store_true', help='only compare the focused structure-start census')
    args = parser.parse_args()
    os.environ['HORIZON_PHASE'] = args.phase
    dimensions = args.dimension or ['overworld', 'the_nether', 'the_end']
    oracle = Oracle()
    binary = rust_binary()
    if args.start_census:
        check_start_census(oracle, binary)
        return
    names = state_names()
    totals = Counter()
    biome_seen = set()
    structure_seen = Counter()
    started = time.time()
    seeds = list(args.seed or SEEDS[:args.seeds])
    sampled = set(seeds)
    if not args.seed and not args.rect:
        seeds += [s for s, *_ in REGRESSIONS if s not in sampled]
    scan_sites = [(s, d, args.scan_radius if d == 'overworld' else 80)
                  for s in seeds if s in sampled and not args.terrain_only and not args.rect for d in dimensions]
    starts_by_site = iter(scans(oracle, scan_sites))
    jobs, site_labels = [], []
    for seed in seeds:
        rng = random.Random(seed)
        for dimension in dimensions:
            if (
                seed == 12345
                and dimension == 'overworld'
                and args.phase == 'full'
                and not args.rect
                and not args.terrain_only
                and os.environ.get('HORIZON_NO_STRUCTURES') is None
            ):
                check_start_census(oracle, binary, seed, dimension)
            rects, labels = [], []
            if args.rect:
                rects, labels = list(args.rect), [f'rect {r}' for r in args.rect]
            else:
                for s, d, rect, label in REGRESSIONS:
                    if (s, d) == (seed, dimension) and not (args.filter and not re.search(args.filter, label)):
                        rects.append(rect)
                        labels.append(label)
            r = args.radius
            if seed in sampled and not args.structures_only and not args.rect:
                spread = {'overworld': 5000, 'the_nether': 1500, 'the_end': 1800}[dimension]
                sites = [(0, 0)] + [(rng.randint(-spread, spread) // 16, rng.randint(-spread, spread) // 16) for _ in range(args.sites if dimension == 'overworld' else 2)]
                for cx, cz in sites:
                    rects.append(f'{cx - r},{cz - r},{cx + r},{cz + r}')
                    labels.append(f'terrain {cx},{cz}')
            if seed in sampled and not args.terrain_only and not args.rect:
                starts = next(starts_by_site)
                for kind, cx, cz, box in pick_structures(starts, args.per_structure, rng):
                    if args.filter and not re.search(args.filter, kind):
                        continue
                    rects.append(f'{cx - r},{cz - r},{cx + r},{cz + r}')
                    labels.append(f'{kind} {cx},{cz}')
                    structure_seen[kind] += 1
            if not rects:
                continue
            tag = f'{dimension}-{seed}-{args.phase}' + ('-iso' if os.environ.get('HORIZON_ISOLATED') else '') + ('-rect' if args.rect else '')
            jobs.append(Dump(tag, seed, dimension, rects))
            site_labels.append(labels)
    results = dumps(oracle, binary, jobs, reuse=bool(os.environ.get('REUSE_VANILLA')))
    for job, labels, (vanilla, rust, stderr) in zip(jobs, site_labels, results, strict=True):
        tag, rects = job.tag, job.rects
        for line in stderr.splitlines()[:5]:
            print('  horizon:', line)
        counts = [0, 0, 0, 0]
        for rect, label in zip(rects, labels):
            x0, z0, x1, z1 = map(int, rect.split(','))
            part = {k: v for k, v in vanilla.items() if x0 <= k[0] <= x1 and z0 <= k[1] <= z1}
            one = compare(part, rust, names, f'{tag} {label}', limit=args.limit, quiet=args.summary)
            if one[0]:
                print(f'{tag} {label}: {one[0]} chunks differ ({one[1]} blocks, {one[2]} biome cells, {one[3]} block entities)')
            counts = [a + b for a, b in zip(counts, one)]
        totals.update(dict(zip(['chunks', 'blocks', 'biomes', 'entities'], counts)))
        totals['compared'] += len(vanilla)
        for chunk in vanilla.values():
            for row in chunk['q'].values():
                biome_seen.update(row)
        print(f'{tag}: {len(rects)} sites, {len(vanilla)} chunks, differing chunks {counts[0]} (blocks {counts[1]}, biome cells {counts[2]}, block entities {counts[3]})', flush=True)
    print(f'Compared {totals["compared"]} chunks across {len(biome_seen)} biomes and {sum(structure_seen.values())} structure sites in {time.time() - started:.0f}s')
    print('structure sites:', dict(sorted(structure_seen.items())))
    print(f'Differences: {totals["chunks"]} chunks, {totals["blocks"]} blocks, {totals["biomes"]} biome cells, {totals["entities"]} block entities')
    if totals['chunks']:
        sys.exit(1)


if __name__ == '__main__':
    main()
