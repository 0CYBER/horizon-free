#!/usr/bin/env python3
"""Compare two saved 26.x worlds of one seed: spawn, biomes, structure starts and blocks.

  world_compare.py WORLD_A WORLD_B [--noise WORLD_C] [--dimension overworld]

WORLD_A is the reference (a world vanilla 26.3 saved), WORLD_B the world Horizon saved from the same
seed; only the chunks both saved are compared. What a generator must match and what it need not:

- The spawn, the biome of every cell and every structure start must be identical (a chunk that has
  not got its biomes yet, vanilla's `structure_starts` status, is left out of the biomes).
- Terrain blocks (stone, deepslate, water, lava, the grass on top, the ores of blobs and veins) match
  to about 99.5%: what differs is decoration spilling across chunk borders, which is written in the
  order chunks happen to finish.
- Trees, sculk, moss and grass follow decoration order and match far less, even between two runs of
  vanilla itself. `--noise WORLD_C`, a second world one game saved from the same seed, shows that run-to-run
  floor beside the real comparison: a generator is as accurate as vanilla is with itself when
  A-vs-B is about as close as A-vs-C.

Make the worlds with `tools/perf_bench.py --seed N --scenes village --repeats 1 --seconds 3` for each
game (the world is .local/perf-bench/<game>/saves/PerfBench; copy it before the next run, which
deletes it), or with `tools/vanilla_world_check.py` for vanilla's.

A non-overworld --dimension is read only from its own dimensions/minecraft/<dimension>/region folder;
if that folder is missing the comparison fails instead of silently falling back to the overworld.
An empty comparison domain (no chunks/biomes/terrain actually compared) also fails, as does a
pair of biome sections with different known resolutions, or a section of a chunk both saved as full
that has biomes in only one of the worlds.

Exit status 1 when the spawn, a biome or a structure start differs, or stone, deepslate or water
overlap under 99%, the requested dimension is missing, or the comparison domain is empty.
Standard library only.
"""
import argparse
import collections
import gzip
import os
import struct
import sys
import zlib

try:
    from . import modified_utf8
except ImportError:
    import modified_utf8

# The blocks reported: terrain first, then what decoration places.
WATCH = [
    'minecraft:stone', 'minecraft:deepslate', 'minecraft:water', 'minecraft:lava', 'minecraft:grass_block',
    'minecraft:sand', 'minecraft:gravel', 'minecraft:clay', 'minecraft:tuff', 'minecraft:granite',
    'minecraft:diorite', 'minecraft:coal_ore', 'minecraft:iron_ore', 'minecraft:copper_ore',
    'minecraft:oak_leaves', 'minecraft:oak_log', 'minecraft:dark_oak_leaves', 'minecraft:sculk',
    'minecraft:moss_block', 'minecraft:short_grass',
]
# What must overlap to pass.
TERRAIN = ['minecraft:stone', 'minecraft:deepslate', 'minecraft:water']
TERRAIN_FLOOR = 0.99
# Before these a chunk has no biomes of its own.
NO_BIOMES = {'minecraft:empty', 'minecraft:structure_starts', 'minecraft:structure_references'}
# Datafix 5116 introduced block-resolution biome palettes (see save.rs).
BLOCK_BIOME_DATA_VERSION = 5116
EARLY_HORIZON_QUART_STAMP = 5136
AIR = ('minecraft:air', ())


class Nbt:
    def __init__(self, data):
        self.d, self.p = data, 0

    def take(self, n):
        v = self.d[self.p:self.p + n]
        self.p += n
        return v

    def unpack(self, fmt):
        return struct.unpack(fmt, self.take(struct.calcsize(fmt)))[0]

    def string(self):
        text, self.p = modified_utf8.read_utf(self.d, self.p)
        return text

    def payload(self, t):
        if t in (1, 2, 3, 4, 5, 6):
            return self.unpack('>' + 'bhiqfd'[t - 1])
        if t == 7:
            return list(self.take(self.unpack('>i')))
        if t == 8:
            return self.string()
        if t == 9:
            item = self.unpack('>B')
            return [self.payload(item) for _ in range(self.unpack('>i'))]
        if t == 10:
            out = {}
            while True:
                item = self.unpack('>B')
                if item == 0:
                    return out
                name = self.string()
                out[name] = self.payload(item)
        if t == 11:
            return [self.unpack('>i') for _ in range(self.unpack('>i'))]
        if t == 12:
            return [self.unpack('>q') for _ in range(self.unpack('>i'))]
        raise ValueError('NBT tag %d' % t)


def parse_nbt(data):
    r = Nbt(data)
    t = r.unpack('>B')
    r.string()
    return r.payload(t)


def read_dat(path):
    return parse_nbt(gzip.decompress(open(path, 'rb').read()))


def world_info(world):
    level = read_dat(os.path.join(world, 'level.dat'))['Data']
    settings = os.path.join(world, 'data', 'minecraft', 'world_gen_settings.dat')
    seed = read_dat(settings)['data'].get('seed') if os.path.exists(settings) else None
    spawn = level.get('spawn') or {}
    return seed, spawn.get('pos'), spawn.get('dimension', 'minecraft:overworld')


def region_folder(world, dimension):
    """The region folder for `dimension`, or None when a requested dimension is absent.

    The overworld may use the root ``region/`` layout (documented compatibility). Every other
    dimension must resolve to its own ``dimensions/minecraft/<dimension>/region`` folder; falling
    back to the root would compare unrelated overworld chunks under the requested dimension's name.
    """
    base = os.path.join(world, 'dimensions', 'minecraft', dimension, 'region')
    if os.path.isdir(base):
        return base
    if dimension == 'overworld':
        return os.path.join(world, 'region')
    return None


def read_chunks(folder):
    """{(chunk x, chunk z): chunk NBT} of every chunk saved in the region files of `folder`."""
    out = {}
    if not os.path.isdir(folder):
        return out
    for name in sorted(os.listdir(folder)):
        if not name.endswith('.mca'):
            continue
        _, rx, rz, _ = name.split('.')
        with open(os.path.join(folder, name), 'rb') as stream:
            data = stream.read()
        for i in range(1024):
            sector = int.from_bytes(data[4 * i:4 * i + 3], 'big')
            if sector == 0:
                continue
            at = sector * 4096
            length = struct.unpack('>I', data[at:at + 4])[0]
            kind, body = data[at + 4], data[at + 5:at + 4 + length]
            cx, cz = int(rx) * 32 + i % 32, int(rz) * 32 + i // 32
            if kind & 0x80:
                # A chunk too large for the region: a stub here, its stream in c.X.Z.mcc beside it.
                with open(os.path.join(folder, 'c.%d.%d.mcc' % (cx, cz)), 'rb') as stream:
                    body = stream.read()
                kind &= 0x7F
            if kind == 1:
                body = gzip.decompress(body)
            elif kind == 2:
                body = zlib.decompress(body)
            elif kind != 3:
                raise ValueError('%s: chunk (%d, %d) has unsupported compression type %d' % (
                    os.path.join(folder, name), cx, cz, kind))
            out[(cx, cz)] = parse_nbt(body)
    return out


def entry(p):
    """(name, properties) of a palette entry, as 26.x writes it: a bare name in a compound, or an id."""
    if isinstance(p, str):
        return (p, ())
    props = p.get('properties') or p.get('Properties') or {}
    return (p.get('id') or p.get('') or p.get('Name'), tuple(sorted(props.items())))


def unpack_bits(longs, bits, count):
    per = 64 // bits
    mask = (1 << bits) - 1
    return [((longs[i // per] & 0xFFFFFFFFFFFFFFFF) >> ((i % per) * bits)) & mask for i in range(count)]


def container(c, count, min_bits):
    """The values of a paletted container (block states or biomes) as entries."""
    if not c:
        return None
    palette = [entry(p) for p in c['palette']]
    data = c.get('data')
    if len(palette) == 1 or data is None:
        return [palette[0]] * count
    bits = max(min_bits, (len(palette) - 1).bit_length())
    return [palette[i] for i in unpack_bits(data, bits, count)]


def blocks(chunk):
    out = {}
    for sec in chunk.get('sections', []):
        values = container(sec.get('block_states'), 4096, 4)
        if values is not None:
            out[sec['Y']] = [v[0] for v in values]
    return out


def biomes(chunk):
    out = {}
    version = chunk.get('DataVersion') or 0
    per_block = version >= BLOCK_BIOME_DATA_VERSION
    for sec in chunk.get('sections', []):
        saved = sec.get('biomes')
        if not saved:
            continue
        count = 4096 if per_block else 64
        data, palette_size = saved.get('data'), len(saved['palette'])
        if per_block and data is not None and palette_size > 1:
            # Like the game's reader, recognize quart palettes from early 26.4 saves.
            per_word = 64 // (palette_size - 1).bit_length()
            if len(data) == (64 + per_word - 1) // per_word:
                count = 64
        ambiguous = version == EARLY_HORIZON_QUART_STAMP and palette_size == 1
        out[sec['Y']] = [value[0] for value in container(saved, count, 1)], ambiguous
    return out


def structure_starts(chunk):
    starts = (chunk.get('structures') or {}).get('starts') or {}
    return {(n, s.get('ChunkX'), s.get('ChunkZ')) for n, s in starts.items() if isinstance(s, dict) and s.get('id') != 'INVALID'}


def chunk_status(chunk):
    """26.4 renamed Status to status; prefer the current key when both are present."""
    return chunk.get('status', chunk.get('Status'))


def full_pairs(a, b):
    return [k for k in sorted(set(a) & set(b)) if chunk_status(a[k]) == 'minecraft:full' == chunk_status(b[k])]


def overlap(a, b):
    """{block: (both, only in a, only in b)} over the chunks both saved as full. Missing sections are air."""
    count = {w: [0, 0, 0] for w in WATCH}
    air = [AIR[0]] * 4096
    for key in full_pairs(a, b):
        sa, sb = blocks(a[key]), blocks(b[key])
        for y in sa.keys() | sb.keys():
            for x, z in zip(sa.get(y, air), sb.get(y, air)):
                if x == z:
                    if x in count:
                        count[x][0] += 1
                else:
                    if x in count:
                        count[x][1] += 1
                    if z in count:
                        count[z][2] += 1
    return {w: tuple(v) for w, v in count.items()}


def share(v):
    both, a, b = v
    return both / (both + a + b) if both + a + b else None


def compare_biomes(a, b):
    chunks = same = cells = wrong = mixed = missing = 0
    for key in sorted(set(a) & set(b)):
        if chunk_status(a[key]) in NO_BIOMES or chunk_status(b[key]) in NO_BIOMES:
            continue
        ba, bb = biomes(a[key]), biomes(b[key])
        # A full chunk has biomes in every section; an unfinished one may still hold only noise_biomes.
        full = chunk_status(a[key]) == 'minecraft:full' == chunk_status(b[key])
        chunk_missing = len(ba.keys() ^ bb.keys()) if full else 0
        missing += chunk_missing
        if not ba or not bb:
            continue
        chunks += 1
        chunk_wrong = chunk_mixed = 0
        for y in ba.keys() & bb.keys():
            left, left_uniform = ba[y]
            right, right_uniform = bb[y]
            if len(left) != len(right):
                # The early version stamp did not distinguish uniform quart and block palettes.
                # Their single biome can be compared at the other palette's known resolution.
                if left_uniform:
                    left = left[:len(right)]
                elif right_uniform:
                    right = right[:len(left)]
                else:
                    chunk_mixed += 1
                    continue
            cells += len(left)
            chunk_wrong += sum(x != z for x, z in zip(left, right))
        wrong += chunk_wrong
        mixed += chunk_mixed
        same += chunk_wrong == 0 and chunk_mixed == 0 and chunk_missing == 0
    return chunks, same, cells, wrong, mixed, missing


def compare_structures(a, b):
    sa, sb = set(), set()
    for key in set(a) & set(b):
        sa |= structure_starts(a[key])
        sb |= structure_starts(b[key])
    return sa, sb


def percent(x):
    return '   n/a' if x is None else '%5.1f%%' % (100 * x)


def main():
    p = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    p.add_argument('a', help='the reference world (vanilla)')
    p.add_argument('b', help='the world to check (Horizon)')
    p.add_argument('--noise', help="a second world of A's game and seed: the floor between two runs of one game")
    p.add_argument('--dimension', default='overworld')
    args = p.parse_args()
    ok = True

    worlds = {'A': args.a, 'B': args.b}
    if args.noise:
        worlds['C'] = args.noise
    info = {k: world_info(w) for k, w in worlds.items()}
    for k, (seed, spawn, dimension) in info.items():
        print('%s: seed %s, spawn %s in %s  (%s)' % (k, seed, spawn, dimension, worlds[k]))
    if info['A'][0] != info['B'][0] or info['A'][1] != info['B'][1]:
        print('MISMATCH: the seed or the spawn differs between A and B')
        ok = False
    if info['A'][2] != info['B'][2]:
        print('MISMATCH: the spawn dimension differs between A and B')
        ok = False
    if 'C' in info and (info['A'][0] is None or info['A'][0] != info['C'][0]):
        print('WARNING: ignoring --noise because A and C must have the same known seed')
        del worlds['C']
    folders = {k: region_folder(w, args.dimension) for k, w in worlds.items()}
    missing = [k for k, folder in folders.items() if folder is None]
    if missing:
        print('MISMATCH: dimension %r has no region folder in %s' % (
            args.dimension, ', '.join(worlds[k] for k in missing)))
        print()
        print('RESULT: DIFFERS')
        return 1
    chunks = {k: read_chunks(folder) for k, folder in folders.items()}
    print('chunks saved: ' + ', '.join('%s %d' % (k, len(c)) for k, c in chunks.items()))
    print('chunks A and B both saved: %d, as full: %d' % (len(set(chunks['A']) & set(chunks['B'])), len(full_pairs(chunks['A'], chunks['B']))))

    ab = overlap(chunks['A'], chunks['B'])
    ac = overlap(chunks['A'], chunks['C']) if 'C' in chunks else None
    print()
    print('Blocks in the chunks both saved as full, share of the positions holding the block in either that hold it in both:')
    print('  %-26s %8s%s' % ('', 'A vs B', '   A vs C (the floor)' if ac else ''))
    for w in WATCH:
        print('  %-26s %8s%s' % (w, percent(share(ab[w])), '   %8s' % percent(share(ac[w])) if ac else ''))
    for w in TERRAIN:
        s = share(ab[w])
        if s is not None and s < TERRAIN_FLOOR:
            print('MISMATCH: %s overlaps %.1f%%, under %.0f%%' % (w, 100 * s, 100 * TERRAIN_FLOOR))
            ok = False

    n, same, cells, wrong, mixed, missing = compare_biomes(chunks['A'], chunks['B'])
    print()
    print('Biomes: %d chunks with biomes in both, %d identical, %d of %d cells differ' % (n, same, wrong, cells))
    if mixed:
        print(f'MISMATCH: biome resolution differs in {mixed} common sections (quart and per-block)')
    if missing:
        print(f'MISMATCH: {missing} sections of the full chunks have biomes in only one world')
    if wrong or mixed or missing:
        ok = False
    sa, sb = compare_structures(chunks['A'], chunks['B'])
    print('Structure starts in the common chunks: A %d, B %d, in both %d' % (len(sa), len(sb), len(sa & sb)))
    kinds = collections.Counter(s[0] for s in sa | sb)
    for name, count in kinds.most_common():
        print('  %-36s in both %d' % (name, sum(1 for s in sa & sb if s[0] == name)))
    if sa != sb:
        print('MISMATCH: only in A %s, only in B %s' % (sorted(sa - sb)[:4], sorted(sb - sa)[:4]))
        ok = False
    compared_terrain = sum(ab[w][0] + ab[w][1] + ab[w][2] for w in TERRAIN)
    if cells == 0 and compared_terrain == 0:
        print('MISMATCH: no comparable chunks, biome cells or terrain positions (empty comparison domain)')
        ok = False
    print()
    print('RESULT:', 'matches' if ok else 'DIFFERS')
    return 0 if ok else 1


if __name__ == '__main__':
    sys.exit(main())
