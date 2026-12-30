#!/usr/bin/env python3
"""Redstone machines through the real tick loop in the pinned vanilla client and in Horizon, one tick at a time.

  redstone_diff.py [--machines N] [--seed S] [--ticks T] [--only NAME...] [--keep DIR]
  redstone_diff.py --build FILE [--floor BLOCK] [--ticks T] [--keep DIR]

The component harnesses (tools/test_block_update_parity.py and the others) call one block's code in a
synthetic level. This runs whole machines: each is a list of /setblock commands (a random "soup" of
redstone components from --seed, or a hand-built circuit) with commands that change it at set ticks,
in a frozen world that steps one tick at a time (`tick freeze`, `tick step 1`). After the setup and
after every tick both games report the machine's blocks (with their properties, and a comparator's output
strength, `OutputSignal`, beside its state), and the first tick where the blocks differ is printed with the
ones that differ. The entities near the machine are recorded
too (see --keep) but not compared yet.

Vanilla is the client of tools/perf_bench.py's driver (mods/horizon/src/bench: RedstoneDiff snapshots
the box around every stepped overworld tick; no server, no EULA); Horizon is horizon-ctl on the same
commands, reading `simulation blocks`. Needs the same artifacts as perf_bench.py (your own client
jar, built horizon-client and horizon-ctl, prepared resources).

--build runs one build of your own: a structure (.nbt or Sponge .schem) or a manifest in the shape the
real-builds suite of #4187 proposes, whose lever and button inputs are a player's right-click on both sides.
"""
import argparse
import gzip
from itertools import islice, zip_longest
import json
import math
import os
import random
import re
import subprocess
import sys
import time
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
try:
    from . import anvil_dump, lab, lra_schem, world_compare
except ImportError:  # running as a script
    import anvil_dump
    import lab
    import lra_schem
    import world_compare

ORIGIN = (200, 250, 200)
SPACING = 24
SIZE = (8, 3, 8)  # a soup's extent above its floor: x, y, z
WORLD = 'RedstoneDiff'
SEED = 1234
SIX = ['north', 'south', 'east', 'west', 'up', 'down']
FOUR = SIX[:4]

PRELUDE = [
    'gamerule send_command_feedback false', 'gamerule spawn_mobs false', 'gamerule advance_time false',
    'gamerule advance_weather false', 'gamerule random_tick_speed 0', 'time set 6000', 'weather clear',
    'clear',  # an empty hand: a click on a lever or button uses the block, never places an item
]


def box_of(i, size=SIZE):
    ox, oy, oz = ORIGIN[0] + SPACING * i, ORIGIN[1], ORIGIN[2]
    return [ox - 1, oy - 1, oz - 1, ox + size[0], oy + size[1] + 1, oz + size[2]]


def component(rng):
    """One block state for a soup cell, as /setblock takes it."""
    r = rng.random()
    table = [
        (0.38, lambda: 'air'),
        (0.10, lambda: 'redstone_wire'),
        (0.05, lambda: f'repeater[facing={rng.choice(FOUR)},delay={rng.randint(1, 4)}]'),
        (0.04, lambda: f'comparator[facing={rng.choice(FOUR)},mode={rng.choice(["compare", "subtract"])}]'),
        (0.03, lambda: 'redstone_torch'),
        (0.03, lambda: f'redstone_wall_torch[facing={rng.choice(FOUR)}]'),
        (0.06, lambda: f'observer[facing={rng.choice(SIX)}]'),
        (0.04, lambda: f'piston[facing={rng.choice(SIX)}]'),
        (0.04, lambda: f'sticky_piston[facing={rng.choice(SIX)}]'),
        (0.07, lambda: 'stone'),
        (0.03, lambda: 'slime_block'),
        (0.02, lambda: 'honey_block'),
        (0.02, lambda: 'glass'),
        (0.02, lambda: 'redstone_block'),
        (0.02, lambda: 'redstone_lamp'),
        (0.02, lambda: f'lever[face={rng.choice(["floor", "wall", "ceiling"])},facing={rng.choice(FOUR)},powered={rng.choice(["true", "false"])}]'),
        (0.01, lambda: 'note_block'),
        (0.01, lambda: 'target'),
        (0.01, lambda: f'dispenser[facing={rng.choice(SIX)}]'),
        (0.01, lambda: f'dropper[facing={rng.choice(SIX)}]'),
        (0.01, lambda: f'hopper[facing={rng.choice(["down"] + FOUR)}]'),
        (0.01, lambda: 'daylight_detector'),
    ]
    acc = 0.0
    for p, make in table:
        acc += p
        if r < acc:
            return make()
    return 'air'


def soup(i, rng, ticks):
    ox, oy, oz = ORIGIN[0] + SPACING * i, ORIGIN[1], ORIGIN[2]
    sx, sy, sz = SIZE
    setup = [f'fill {ox - 1} {oy - 1} {oz - 1} {ox + sx} {oy - 1} {oz + sz} stone']
    for y in range(sy):
        for x in range(sx):
            for z in range(sz):
                state = component(rng)
                if state != 'air':
                    setup.append(f'setblock {ox + x} {oy + y} {oz + z} {state}')

    def cell():
        return rng.randrange(sx), rng.randrange(sy), rng.randrange(sz)

    events = {}
    for tick in (0, 3, 8, 14):
        x, y, z = cell()
        events.setdefault(tick, []).append(f'setblock {ox + x} {oy + y} {oz + z} redstone_block')
    for tick in (6, 11, 19):
        x, y, z = cell()
        events.setdefault(tick, []).append(f'setblock {ox + x} {oy + y} {oz + z} air')
    return {'name': f'soup-{i}', 'setup': setup, 'events': events, 'box': box_of(i), 'ticks': ticks}


def fixed(i, name, ticks):
    """A few circuits that update order shows in. (x, y, z) are offsets from the machine's origin."""
    ox, oy, oz = ORIGIN[0] + SPACING * i, ORIGIN[1], ORIGIN[2]
    at = lambda x, y, z: f'{ox + x} {oy + y} {oz + z}'
    floor = f'fill {ox - 1} {oy - 1} {oz - 1} {ox + 15} {oy - 1} {oz + 8} stone'
    slab = name.startswith('slab-')
    if slab:
        name = name[5:]
        floor = f'fill {ox - 1} {oy - 1} {oz - 1} {ox + 8} {oy - 1} {oz + 8} stone'
    setup, events = [floor], {}
    if name == 'observer-line':
        for x in range(1, 7):
            setup.append(f'setblock {at(x, 0, 2)} observer[facing=east]')
        events[1] = [f'setblock {at(7, 0, 2)} stone']
        events[9] = [f'setblock {at(7, 0, 2)} air']
    elif name == 'piston-slime-train':
        setup += [f'setblock {at(1, 0, 2)} sticky_piston[facing=east]', f'setblock {at(2, 0, 2)} slime_block',
                  f'setblock {at(3, 0, 2)} stone', f'setblock {at(4, 0, 2)} slime_block',
                  f'setblock {at(2, 1, 2)} piston[facing=east]', f'setblock {at(0, 0, 2)} lever[face=floor,facing=east,powered=false]']
        events[2] = [f'setblock {at(0, 0, 2)} redstone_block']
        events[12] = [f'setblock {at(0, 0, 2)} air']
    elif name == 'single-piston':
        setup += [f'setblock {at(2, 0, 2)} piston[facing=east]', f'setblock {at(3, 0, 2)} stone']
        events[2] = [f'setblock {at(2, 1, 2)} redstone_block']
        events[10] = [f'setblock {at(2, 1, 2)} air']
    elif name == 'single-sticky':
        setup += [f'setblock {at(2, 0, 2)} sticky_piston[facing=east]', f'setblock {at(3, 0, 2)} stone']
        events[2] = [f'setblock {at(2, 1, 2)} redstone_block']
        events[10] = [f'setblock {at(2, 1, 2)} air']
    elif name.startswith('fl-'):
        # train-a on floors of different shapes (z is the row the machine is in: 2)
        kind = name[3:]
        rows = {'row': (2, 2), 'three': (1, 3), 'five': (0, 4), 'slab': (-1, 8)}[kind]
        setup = [f'fill {at(-1, -1, -1)} {at(15, -1, 8)} air', f'fill {at(-1, -1, rows[0])} {at(8, -1, rows[1])} stone',
                 f'setblock {at(1, 0, 2)} sticky_piston[facing=east]', f'setblock {at(2, 0, 2)} slime_block']
        events[2] = [f'setblock {at(0, 0, 2)} redstone_block']
        events[12] = [f'setblock {at(0, 0, 2)} air']
    elif name.startswith('drag-'):
        # A sticky piston pushes a slime block that drags a row of N stone blocks under it, the row
        # pushing the blocks ahead of it: N + 1 blocks move.
        n = int(name[5:])
        setup = [f'fill {at(-1, -1, -1)} {at(15, -1, 8)} air', f'fill {at(2, -1, 2)} {at(1 + n, -1, 2)} stone',
                 f'setblock {at(1, 0, 2)} sticky_piston[facing=east]', f'setblock {at(2, 0, 2)} slime_block']
        events[2] = [f'setblock {at(0, 0, 2)} redstone_block']
        events[12] = [f'setblock {at(0, 0, 2)} air']
    elif name.startswith('e-'):
        kind = name[2:]
        if kind == 'back-power':
            setup += [f'setblock {at(1, 0, 2)} sticky_piston[facing=east]', f'setblock {at(2, 0, 2)} stone']
        elif kind == 'slime-floor':
            setup += [f'setblock {at(1, 0, 2)} sticky_piston[facing=east]', f'setblock {at(2, 0, 2)} slime_block']
        elif kind == 'slime-air':
            setup += [f'fill {at(0, -1, 0)} {at(8, -1, 4)} air', f'setblock {at(1, 0, 2)} sticky_piston[facing=east]',
                      f'setblock {at(2, 0, 2)} slime_block']
        elif kind == 'slime-air-above':
            setup += [f'fill {at(0, -1, 0)} {at(8, -1, 4)} air', f'setblock {at(1, 0, 2)} sticky_piston[facing=east]',
                      f'setblock {at(2, 0, 2)} stone', f'setblock {at(2, 1, 2)} slime_block']
        events[2] = [f'setblock {at(0, 0, 2)} redstone_block']
        events[12] = [f'setblock {at(0, 0, 2)} air']
    elif name.startswith('push-'):
        # A piston pushes a chain of N stone blocks east; 12 is vanilla's limit, 13 blocks it.
        n = int(name[5:])
        setup.append(f'setblock {at(0, 0, 2)} piston[facing=east]')
        setup += [f'setblock {at(1 + k, 0, 2)} stone' for k in range(n)]
        events[2] = [f'setblock {at(0, 1, 2)} redstone_block']
        events[10] = [f'setblock {at(0, 1, 2)} air']
    elif name.startswith('train-'):
        # A sticky piston pushes a line of blocks east; the variants add to the line.
        kind = name[6:]
        setup += [f'setblock {at(1, 0, 2)} sticky_piston[facing=east]', f'setblock {at(2, 0, 2)} slime_block']
        if kind in ('b', 'c', 'd'):
            setup += [f'setblock {at(3, 0, 2)} stone', f'setblock {at(4, 0, 2)} slime_block']
        if kind in ('c', 'd'):
            setup.append(f'setblock {at(2, 1, 2)} piston[facing=east]')
        if kind == 'd':
            setup.append(f'setblock {at(5, 0, 2)} stone')
        events[2] = [f'setblock {at(0, 0, 2)} redstone_block']
        events[12] = [f'setblock {at(0, 0, 2)} air']
    elif name == 'torch-ring':
        # Three wall torches on a column of stone, each powering the block the next one is on.
        for k, (x, z) in enumerate([(2, 2), (4, 2), (3, 4)]):
            setup.append(f'setblock {at(x, 0, z)} stone')
        setup += [f'setblock {at(3, 0, 2)} redstone_wire', f'setblock {at(4, 1, 2)} redstone_wire',
                  f'setblock {at(2, 1, 2)} redstone_torch', f'setblock {at(4, 0, 3)} redstone_wire',
                  f'setblock {at(3, 1, 4)} redstone_torch']
        events[0] = [f'setblock {at(2, 2, 2)} redstone_block']
        events[5] = [f'setblock {at(2, 2, 2)} air']
    elif name == 'repeater-pulse':
        setup += [f'setblock {at(1, 0, 2)} lever[face=floor,facing=east,powered=false]']
        for x in range(2, 7):
            setup.append(f'setblock {at(x, 0, 2)} repeater[facing=east,delay={1 + x % 4}]')
        setup.append(f'setblock {at(7, 0, 2)} redstone_lamp')
        events[0] = [f'setblock {at(1, 0, 2)} redstone_block']
        events[1] = [f'setblock {at(1, 0, 2)} air']
        events[10] = [f'setblock {at(1, 0, 2)} redstone_block']
    elif name == 'comparator-clock':
        setup += [f'setblock {at(2, 0, 2)} comparator[facing=east,mode=subtract]',
                  f'setblock {at(3, 0, 2)} redstone_wire', f'setblock {at(3, 0, 3)} repeater[facing=west,delay=1]',
                  f'setblock {at(2, 0, 3)} redstone_wire', f'setblock {at(1, 0, 2)} redstone_block']
        events[4] = [f'setblock {at(1, 0, 2)} air']
    elif name == 'observer-piston-bud':
        setup += [f'setblock {at(2, 0, 2)} observer[facing=east]', f'setblock {at(3, 0, 2)} stone',
                  f'setblock {at(1, 0, 2)} sticky_piston[facing=west]', f'setblock {at(1, 1, 2)} redstone_wire']
        events[2] = [f'setblock {at(3, 0, 2)} dirt']
        events[7] = [f'setblock {at(3, 0, 2)} air']
    else:
        raise ValueError(name)
    return {'name': ('slab-' if slab else '') + name, 'setup': setup, 'events': events,
            'box': box_of(i, (8, 3, 8) if slab else (15, 3, 8)), 'ticks': ticks}


# What a plain run builds before the soups, and the rest, which --only can name: the diagnostics that
# narrowed a difference down.
DEFAULT = ['observer-line', 'piston-slime-train', 'torch-ring', 'repeater-pulse', 'comparator-clock', 'observer-piston-bud', 'single-piston', 'single-sticky']
FIXED = DEFAULT + ['fl-row', 'fl-three', 'fl-five', 'fl-slab', 'slab-train-a', 'slab-train-b', 'slab-piston-slime-train', 'drag-1', 'drag-2', 'drag-3', 'drag-5', 'drag-7', 'drag-9', 'drag-10', 'drag-11', 'e-back-power', 'e-slime-floor', 'e-slime-air', 'e-slime-air-above', 'push-1', 'push-2', 'push-3', 'push-4', 'push-6', 'push-8', 'push-10', 'push-12', 'push-13', 'train-a', 'train-b', 'train-c', 'train-d']


def build(count, seed, ticks, only):
    """The machines to run, each with the batch of the game session it is in: eight to a session, at
    slots of the position they have among those selected, so the same selection is the same world."""
    machines = [('fixed', name) for name in (FIXED if only else DEFAULT)]
    machines += [('soup', i) for i in range(max(0, count - len(DEFAULT)))]
    names = {}
    for kind, key in machines:
        names[(kind, key)] = key if kind == 'fixed' else f'soup-s{seed}-{key}'
    if only:
        only = set(only)
        unknown = only.difference(names.values())
        if unknown:
            raise SystemExit(f'--only: unknown machines: {", ".join(sorted(unknown))}')
    selected = [mk for mk in machines if not only or names[mk] in only]
    out = []
    for index, (kind, key) in enumerate(selected):
        slot = index % 8
        # A soup is a function of its seed and number alone, whatever else is selected.
        m = fixed(slot, key, ticks) if kind == 'fixed' else soup(slot, random.Random(seed * 100003 + key), ticks)
        m['name'] = names[(kind, key)]
        out.append((index // 8, m))
    return out


def narrow(m, near, drop):
    """The machine with only the setblock commands near a point (offsets from its origin), in order. A build
    file's inputs stay: its commands, and the clicks on a switch that is still placed."""
    dx, dy, dz, r = near
    ox, oy, oz = m.get('origin') or (m['box'][0] + 1, m['box'][1] + 1, m['box'][2] + 1)
    keep, kept, n = [], set(), 0
    for line in m['setup']:
        w = line.split()
        if w[0] == 'setblock':
            x, y, z = int(w[1]) - ox, int(w[2]) - oy, int(w[3]) - oz
            if max(abs(x - dx), abs(y - dy), abs(z - dz)) <= r:
                if n not in drop:
                    keep.append(line)
                    kept.add((int(w[1]), int(w[2]), int(w[3])))
                print('  [%d] %s' % (n, line))
                n += 1
        else:
            keep.append(line)
    out = dict(m)
    out['setup'] = keep
    out['events'] = {}
    if 'origin' in m:
        for tick, events in m['events'].items():
            left = [e for e in events if not isinstance(e, dict) or tuple(e['use']) in kept]
            if left:
                out['events'][tick] = left
    return out


# ---- build files -------------------------------------------------------------------------------
# --build FILE runs one build of your own instead of the built-in machines: a structure (.nbt, as a structure
# block saves it, or a Sponge .schem through lra_schem) or a manifest in the shape #4187 proposes for the
# real-builds suite: {"build", "structure", "inputs": [{"tick", "action", "pos"}], "measure_ticks"}. Inputs
# are offsets from the structure's minimum corner; an input at tick T runs before tick T+1 is stepped.

BUILD_MARGIN = 2  # blocks recorded around the build, for what pistons push out and dust that pops
CLICKED = ('lever', 'button')  # manifest actions that are a player's right-click on the block at pos
SKIP = ('minecraft:air', 'minecraft:cave_air', 'minecraft:void_air', 'minecraft:structure_void')


def move(line, origin):
    """A command with the coordinates of setblock, fill and clone moved from offsets to the world. Any other
    command with coordinates in it is refused: they would be world coordinates, nowhere near the build."""
    command = line.split(maxsplit=1)[0].lstrip('/')
    count = {'setblock': 3, 'fill': 6, 'clone': 9}.get(command)
    if not count:
        coordinate = r'(?:[~^]-?[\d.]*|-?[\d.]+)'  # a number, or ~ and ^ with or without one
        if re.search(rf'(?<!\S){coordinate}(\s+{coordinate}){{2}}(?!\S)', line):
            raise SystemExit(f'build: {line!r}: only setblock, fill and clone may hold coordinates (offsets from the build\'s origin)')
        return line
    # Only the coordinate tokens are parsed; the suffix may contain quoted SNBT strings.
    offsets = list(islice(re.finditer(r'\S+', line), 1, count + 1))
    if len(offsets) != count or not all(re.fullmatch(r'-?\d+', t.group()) for t in offsets):
        raise SystemExit(f'build: {line!r}: coordinates must be whole-number offsets from the build\'s origin')
    world = [int(t.group()) + origin[i % 3] for i, t in enumerate(offsets)]
    return ' '.join([command, *map(str, world)]) + line[offsets[-1].end():]


class TypedNbt(world_compare.Nbt):
    """world_compare's reader, keeping each value's tag so block entities can be written back as SNBT."""

    def payload(self, t):
        if t == 9:
            item = self.unpack('>B')
            return (t, [self.payload(item) for _ in range(self.unpack('>i'))])
        if t == 10:
            out = {}
            while True:
                item = self.unpack('>B')
                if item == 0:
                    return (t, out)
                name = self.string()
                out[name] = self.payload(item)
        return (t, super().payload(t))


class TypedSchematic(TypedNbt):
    """Use the same string decoding as the first pass over the validated schematic."""

    def string(self):
        return anvil_dump.decode_schematic_string(self.take(self.unpack('>H')))


def plain(node):
    t, v = node
    if t == 9:
        return [plain(x) for x in v]
    if t == 10:
        return {k: plain(x) for k, x in v.items()}
    return v


def signed_bytes(v):
    return [b - 256 if b > 127 else b for b in v]


def finite(v):
    if not math.isfinite(v):
        raise SystemExit(f'build: a block entity holds the number {v}, which SNBT cannot write')
    return repr(v)


def snbt_of(node):
    """SNBT of a tagged value (TypedNbt), each number and array with the type it was saved as."""
    t, v = node
    if t in (5, 6):
        return finite(v) + 'fd'[t - 5]
    if t in (1, 2, 4):
        return repr(v) + {1: 'b', 2: 's', 4: 'L'}[t]
    if t == 3:
        return str(v)
    if t == 8:
        return json.dumps(v)
    if t in (7, 11, 12):
        return '[' + 'BIL'[(7, 11, 12).index(t)] + ';' + ','.join(map(str, signed_bytes(v) if t == 7 else v)) + ']'
    if t == 9:
        return '[' + ','.join(snbt_of(x) for x in v) + ']'
    return '{' + ','.join(f'{json.dumps(k)}:{snbt_of(x)}' for k, x in v.items()) + '}'


def data_version():
    """The world version of the pinned game, from horizon-core."""
    text = (ROOT / 'crates' / 'horizon-core' / 'src' / 'version.rs').read_text()
    return int(re.search(r'pub const DATA_VERSION: i32 = (\d+);', text).group(1))


def check_version(path, version):
    if version != data_version():
        print(f'build: {path.name} was saved at DataVersion {version}, not {data_version()} (the pinned game): blocks renamed '
              'since then will not place, and the run stops if one does not', file=sys.stderr)


def tagged_root(data, reader=TypedNbt):
    r = reader(data)
    tag = r.unpack('>B')
    r.string()
    return r.payload(tag)[1]


def schem_block_entities(data):
    """A .schem's block entities with their tags, {(x, y, z): compound}: lra_schem reads plain values, and SNBT
    written from those would make a byte an int and an int array a list."""
    root = tagged_root(data, TypedSchematic)
    if 'Schematic' in root and root['Schematic'][0] == 10:
        root = root['Schematic'][1]
    newer = 'Version' in root and root['Version'][1] >= 3
    listed = (root['Blocks'][1] if newer else root).get('BlockEntities') or root.get('TileEntities') or (9, [])
    return {tuple(e['Pos'][1]): e['Data'][1] if newer and 'Data' in e else e for _, e in listed[1]}


def structure_cells(path):
    """A structure's blocks as {(x, y, z): (state, SNBT of its block entity or '')}, without air and voids."""
    if not path.is_file():
        raise SystemExit(f'build: {path}: no such file')
    if path.suffix == '.schem':
        try:
            raw = lra_schem.read_bytes(path)
            schem = lra_schem.parse(raw)
            block_entities = schem_block_entities(raw)
        except ValueError as exc:
            raise SystemExit(f'build: {path}: {exc}') from exc
        check_version(path, schem['data_version'])
        if schem['entities']:
            print(f'build: {path.name} has {len(schem["entities"])} entities; they are not placed', file=sys.stderr)
        cells = {(x, y, z): (state, '') for x, y, z, state in schem['cells'] if state not in SKIP}
        for pos, entity in block_entities.items():
            data = {k: v for k, v in entity.items() if k not in ('Id', 'id', 'Pos', 'x', 'y', 'z')}
            if pos in cells and data:
                cells[pos] = (cells[pos][0], snbt_of((10, data)))
        return cells
    data = path.read_bytes()
    if data[:2] == b'\x1f\x8b':
        data = gzip.decompress(data)
    root = tagged_root(data)
    check_version(path, plain(root['DataVersion']) if 'DataVersion' in root else 0)
    palette = root['palette'] if 'palette' in root else root['palettes'][1][0]
    states = []
    for entry in plain(palette):
        props = entry.get('Properties', {})
        states.append(entry['Name'] + ('[' + ','.join(f'{k}={v}' for k, v in sorted(props.items())) + ']' if props else ''))
    cells = {}
    for block in root['blocks'][1]:
        b = block[1]
        state = states[plain(b['state'])]
        if state.split('[')[0] in SKIP:
            continue
        nbt = {k: v for k, v in b['nbt'][1].items() if k not in ('id', 'x', 'y', 'z')} if 'nbt' in b else {}
        cells[tuple(plain(b['pos']))] = (state, snbt_of((10, nbt)) if nbt else '')
    if root.get('entities') and root['entities'][1]:
        print(f'build: {path.name} has {len(root["entities"][1])} entities; they are not placed', file=sys.stderr)
    return cells


def clear_ray(cells, eye, pos):
    """No block of the build on the straight line from the eye to the centre of the block at pos (sampled every
    0.1 block): Horizon's click aims along it, and a block in the way stops it."""
    to = [pos[k] + 0.5 for k in range(3)]
    steps = max(1, int(math.dist(eye, to) * 10))
    for i in range(steps):
        c = tuple(math.floor(eye[k] + (to[k] - eye[k]) * i / steps) for k in range(3))
        if c != tuple(pos) and c in cells:
            return False
    return True


def stand_point(cells, floor_y, pos):
    """Where a player stands to click the block at pos: the nearest two open cells (feet and head) whose eye is
    within 4 blocks of it and sees it, not below it if it can be helped. Standing in a block would push the
    player out, the server drops a click from out of reach, and Horizon's click needs a line of sight (where
    there is none, the nearest spot in reach is used and Horizon's side may refuse the click)."""
    def open_(c):
        return c not in cells and c[1] != floor_y
    best = None
    for dx in range(-4, 5):
        for dy in range(-5, 5):
            for dz in range(-4, 5):
                f = (pos[0] + dx, pos[1] + dy, pos[2] + dz)
                if not (open_(f) and open_((f[0], f[1] + 1, f[2]))):
                    continue
                d = (dx * dx + (dy + 1.12) ** 2 + dz * dz) ** 0.5  # eye (feet + 1.62) to the block's centre
                if d > 4:
                    continue
                seen = clear_ray(cells, (f[0] + 0.5, f[1] + 1.62, f[2] + 0.5), pos)
                key = (not seen, dy < 0, round(d, 3), -dy, dx, dz)
                if best is None or key < best[0]:
                    best = (key, f)
    if best is None:
        raise SystemExit(f'build: no open place within reach of {list(pos)} to click it from')
    x, y, z = best[1]
    return [x + 0.5, y, z + 0.5]


INPUT_KEYS = {'tick', 'action', 'pos', 'command', 'state'}


def from_build(path, ticks, floor):
    """The machine a build file describes, in slot 0: a structure (.nbt or .schem) or a manifest (.json)."""
    path = Path(path)
    manifest = {'structure': path.name}
    if path.suffix == '.json':
        manifest = json.loads(path.read_text())
        unused = sorted(set(manifest) - {'build', 'structure', 'inputs', 'measure_ticks'})
        if unused:
            print(f'build: {path.name}: not applied by this tool: {", ".join(unused)}', file=sys.stderr)
        if 'structure' not in manifest:
            raise SystemExit(f'build: {path.name}: a manifest names its structure ("structure": "x.schem")')
    structure = path.parent / manifest['structure']
    if structure.suffix not in ('.nbt', '.schem'):
        raise SystemExit(f'build: {structure}: a structure is a .nbt or a .schem')
    cells = structure_cells(structure)
    if not cells:
        raise SystemExit(f'build: {structure} places no blocks')
    lo = [min(p[k] for p in cells) for k in range(3)]
    hi = [max(p[k] for p in cells) for k in range(3)]
    if floor:
        lo[1] -= 1
    # A tall build starts lower, so its top and margin stay under the build limit.
    origin = (ORIGIN[0], min(ORIGIN[1], 319 - BUILD_MARGIN - hi[1]), ORIGIN[2])
    at = lambda p: [origin[k] + p[k] for k in range(3)]
    placed = [f'setblock {" ".join(map(str, at(pos)))} {state}{nbt}'
              for pos, (state, nbt) in sorted(cells.items(), key=lambda c: (c[0][1], c[0][0], c[0][2]))]
    if floor:
        placed.insert(0, f'fill {origin[0] + lo[0]} {origin[1] + lo[1]} {origin[2] + lo[2]} '
                         f'{origin[0] + hi[0]} {origin[1] + lo[1]} {origin[2] + hi[2]} {floor}')
    box = [origin[k] + lo[k] - BUILD_MARGIN for k in range(3)] + [origin[k] + hi[k] + BUILD_MARGIN for k in range(3)]
    if box[1] < -64:
        raise SystemExit(f'build: {structure} is {hi[1] - lo[1] + 1} blocks tall; with its margin it must fit in -64..319')
    centre = [(box[0] + box[3]) / 2, box[4] + 4.0, (box[2] + box[5]) / 2]
    ticks = ticks if ticks is not None else int(manifest.get('measure_ticks', 40))
    # Each lever's power as the clicks before an input leave it, so an input with a "state" that its click would
    # undo stops here, before either game starts. That holds while only clicks have run: a command input can
    # change a lever, so after one the saved state says nothing, and what each game's click left decides (left).
    powered = {pos: 'powered=true' in state for pos, (state, _) in cells.items()}
    events = {}
    inputs = manifest.get('inputs', [])
    for n, step in sorted(enumerate(inputs), key=lambda e: int(e[1]['tick'])):
        unknown = sorted(set(step) - INPUT_KEYS)
        if unknown:
            print(f'build: input {n}: not applied by this tool: {", ".join(unknown)}', file=sys.stderr)
        tick, action, want = int(step['tick']), step.get('action'), step.get('state')
        if tick >= ticks:
            print(f'build: input {n} at tick {tick} never runs: the run steps {ticks} ticks', file=sys.stderr)
        if want not in (None, 'on', 'off') or (want is not None and action not in CLICKED):
            raise SystemExit(f'build: input {n}: "state" is "on" or "off", on a lever or a button')
        if action in CLICKED:
            pos = tuple(step['pos'])
            name = cells.get(pos, ('air', ''))[0].split('[')[0].removeprefix('minecraft:')
            if not (name == 'lever' if action == 'lever' else name.endswith('_button')):
                raise SystemExit(f'build: input {n}: {action} at {list(pos)}, but the structure has {name} there')
            if action == 'button' and want == 'off':
                raise SystemExit(f'build: input {n}: a click presses a button; it cannot turn one off')
            if action == 'lever' and powered is not None:
                if want is not None and powered[pos] == (want == 'on'):
                    raise SystemExit(f'build: input {n}: the lever at {list(pos)} is already {want} at tick {tick} '
                                     '(as saved, and after the clicks before it); its click would turn it '
                                     + ('off' if want == 'on' else 'on'))
                powered[pos] = not powered[pos]
            event = {'use': at(pos), 'stand': at(stand_point(cells, lo[1] if floor else None, pos)), 'back': centre}
            if want:
                event['want'] = want
        elif action == 'command':
            event = move(step['command'], origin)
            powered = None
        else:
            raise SystemExit(f'build: input {n}: action {action!r}; this tool runs lever, button and command')
        events.setdefault(tick, []).append(event)
    return {'name': manifest.get('build', structure.stem), 'setup': placed, 'events': events, 'box': box,
            'ticks': ticks, 'origin': list(origin), 'centre': centre}


def unplaced(m, frame):
    """The blocks a build's setup placed that the snapshot after it doesn't have: [(pos, wanted id, found)].
    A setblock that fails (a block renamed since the build was saved, SNBT the game refuses) fails the same way
    on both sides, so the diff alone would call the missing blocks identical."""
    out = []
    for line in m['setup']:
        w = line.split(' ', 4)
        if w[0] != 'setblock':
            continue
        pos = (int(w[1]), int(w[2]), int(w[3]))
        want = re.split(r'[\[{]', w[4], maxsplit=1)[0]
        want = want if ':' in want else 'minecraft:' + want
        got = re.split(r'[\[ ]', frame['blocks'].get(pos, 'minecraft:air'), maxsplit=1)[0]
        if got != want:
            out.append((pos, want, got))
    return out


def clicks(m):
    """A machine's clicks in the order they run."""
    return [e for tick in sorted(m['events']) if tick < m['ticks'] for e in m['events'][tick] if isinstance(e, dict)]


def left(event, state, side):
    """Stops the run if a click left its switch in another state than its input's "state". state is the block
    as that game has it right after the click: the saved state and the clicks before it (from_build) say
    nothing once a command input has changed the switch."""
    want = event.get('want')
    if want and ('powered=true' in state) != (want == 'on'):
        x, y, z = event['use']
        raise SystemExit(f'{side}: the click on {x} {y} {z} left {state}, and its input\'s "state" is "{want}"')


def norm(state):
    """'id[b=1,a=2]' with its properties sorted."""
    m = re.fullmatch(r'([^\[]+)(?:\[(.*)\])?', state)
    name, props = m.group(1), m.group(2)
    if not props:
        return name
    return name + '[' + ','.join(sorted(props.split(','))) + ']'


def clean_blocks(lines, signals=()):
    """{pos: state} from "x y z state" lines. signals ("x y z strength", one per comparator block entity) go
    beside the comparator's state, as "state OutputSignal=N": a comparator that kept an old strength differs
    from vanilla even where its block state (`powered`) still agrees."""
    out = {}
    for line in lines:
        x, y, z, state = line.split(' ', 3)
        out[(int(x), int(y), int(z))] = norm(state)
    for line in signals:
        x, y, z, strength = line.split()
        pos = (int(x), int(y), int(z))
        out[pos] = f"{out.get(pos, 'air')} OutputSignal={int(strength)}"
    return out


def view_centre(batch):
    """Where both games stand: over a build file's machine, or the middle of the eight slots."""
    m = batch[0][1]
    if 'centre' in m:
        return tuple(m['centre'])
    ox, oy, oz = ORIGIN
    return (ox + SPACING * 3.5, oy + 6.0, oz + 4.0)


# ---- vanilla -----------------------------------------------------------------------------------

def run_vanilla(batch, args, work):
    import perf_bench as pb
    manifest = pb.vanilla_manifest()
    jars = pb.vanilla_classpath(manifest)
    fabric = pb.runtime.fabric_libraries()
    mod = pb.build_bench_mod(jars + fabric)
    game_dir = work / 'vanilla'
    import shutil
    shutil.rmtree(game_dir, ignore_errors=True)
    pb.write_options(game_dir, 12)
    (game_dir / 'mods').mkdir(exist_ok=True)
    shutil.copy(mod, game_dir / 'mods')
    natives = work / 'natives'
    pb.extract_natives(jars, natives)
    centre = view_centre(batch)
    machines = []
    for _, m in batch:
        entry = dict(m)
        entry['events'] = {str(k): v for k, v in m['events'].items()}
        machines.append(entry)
    machines[0]['setup'] = PRELUDE + machines[0]['setup']
    script = work / 'script.json'
    script.write_text(json.dumps({
        'world': WORLD, 'seed': SEED, 'settle': 0, 'seconds': 1, 'timeout': 1800,
        'scenes': [{'name': 'redstone', 'from': list(centre), 'to': list(centre), 'pitch': 0}],
        'redstone': machines,
    }))
    events = work / 'vanilla.events.jsonl'
    events.unlink(missing_ok=True)
    assets = work / 'assets'
    (assets / 'indexes').mkdir(parents=True, exist_ok=True)
    java = Path(os.environ['JAVA_HOME']) / 'bin/java' if os.environ.get('JAVA_HOME') else 'java'
    command = [str(java), '-Xmx2G', *pb.LAUNCHER_JVM, *pb.runtime.conditional_client_jvm_options(manifest),
               *pb.manifest_jvm_flags(manifest), '--enable-native-access=ALL-UNNAMED',
               f'-Djava.library.path={natives}', f'-Dorg.lwjgl.system.SharedLibraryExtractPath={natives}',
               f'-Dhorizon.bench.script={script}', f'-Dhorizon.bench.out={events}', '-Dfabric.log.disableAnsi=true',
               '-cp', os.pathsep.join(map(str, jars + fabric)), 'net.fabricmc.loader.impl.launch.knot.KnotClient',
               '--username', pb.BENCH_PLAYER, '--uuid', '00000000000000000000000000000000', '--accessToken', '0',
               '--offlineDeveloperMode', '--version', pb.lab.VERSION, '--gameDir', str(game_dir),
               '--assetsDir', str(assets), '--assetIndex', manifest['assetIndex']['id'],
               '--width', '854', '--height', '480']
    env = dict(os.environ, ALSOFT_DRIVERS='null')
    log = (work / 'vanilla.log').open('w')
    proc = subprocess.Popen(command, cwd=game_dir, env=env, stdout=log, stderr=subprocess.STDOUT)
    try:
        proc.wait(timeout=1800)
    except subprocess.TimeoutExpired:
        proc.kill()
        raise SystemExit('vanilla timed out; see ' + str(work / 'vanilla.log'))
    result = {}
    for line in events.read_text().splitlines():
        e = json.loads(line)
        if e.get('event') == 'redstone':
            result[e['machine']] = [
                {'tick': s['tick'], 'blocks': clean_blocks(s['blocks'], s['signals']), 'entities': s['entities']}
                for s in e['snapshots']]
            for click, state in zip(clicks(next(m for _, m in batch if m['name'] == e['machine'])), e['clicked']):
                left(click, state, 'vanilla')
        if e.get('event') == 'timeout':
            raise SystemExit('vanilla driver timed out in ' + e.get('phase', '?'))
    return result


# ---- Horizon -----------------------------------------------------------------------------------

class Ctl:
    def __init__(self, ctl, sock):
        self.ctl, self.sock = ctl, str(sock)

    def run(self, *args, check=True):
        p = subprocess.run([self.ctl, '--socket', self.sock, *map(str, args)], capture_output=True, text=True)
        if check and p.returncode:
            raise RuntimeError(f'{args}: {p.stdout} {p.stderr}')
        return p.stdout

    def json(self, *args):
        return json.loads(self.run(*args))

    def command(self, line):
        return self.run('command', line, check=False)

    def game_time(self):
        return self.json('simulation')['game_time']


def click(ctl, event):
    """A player's right-click on a lever or button: stand over it in creative, click, and wait until the
    server's block has changed, so the click is in before the tick is stepped. A button still pressed doesn't
    change on a click, in vanilla too, so that click isn't waited for. (Vanilla's side uses the block on its
    server directly, without the reach and line-of-sight checks this click goes through.) The block the click
    left is checked against the input's "state" (left)."""
    x, y, z = event['use']
    def state():
        return ctl.json('simulation', 'blocks', x, y, z, x, y, z)['blocks']
    before = state()
    pressed = any(b[3].split('[')[0].endswith('_button') and 'powered=true' in b[3] for b in before)
    ctl.command('gamemode creative')
    ctl.run('tp', *event['stand'])
    time.sleep(0.2)
    ctl.run('interact', x, y, z)
    for _ in range(300):
        after = before if pressed else state()
        if after != before or pressed:
            break
        time.sleep(0.01)
    else:
        raise SystemExit(f'horizon: the click on {x} {y} {z} did not change the block')
    left(event, after[0][3] if after else 'minecraft:air', 'horizon')
    ctl.run('tp', *event['back'])
    ctl.command('gamemode spectator')


def run_horizon(batch, args, work):
    ctl_path = ROOT / 'target' / args.profile / ('horizon-ctl.exe' if os.name == 'nt' else 'horizon-ctl')
    sock = work / 'horizon.sock'
    game_dir = work / 'horizon-game'
    import shutil
    shutil.rmtree(game_dir, ignore_errors=True)
    game_dir.mkdir(parents=True)
    env = lab.game_env(HORIZON_HOME=str(game_dir), HORIZON_TELEMETRY_URL='off')
    ctl = Ctl(ctl_path, sock)
    launch = subprocess.run([str(ctl_path), '--socket', str(sock), 'launch', '--world', WORLD, '--seed', str(SEED),
                             '--creative', '--wait', '--offscreen', '--resources', str(args.resources),
                             '--game-dir', str(game_dir), '--render-distance', '8', '--width', '640', '--height', '360'],
                            env=env, capture_output=True, text=True, timeout=900)
    if launch.returncode:
        raise SystemExit('horizon launch failed: ' + launch.stdout + launch.stderr)
    ctl.command('gamemode spectator')
    ctl.run('tp', *view_centre(batch))
    time.sleep(8)
    result = {}
    try:
        first = True
        for _, m in batch:
            if first:
                for line in PRELUDE:
                    ctl.command(line)
                first = False
            ctl.command('tick freeze')
            for line in m['setup']:
                ctl.command(line)
            time.sleep(0.3)
            box = m['box']
            frames = []

            def snapshot(tick):
                # The server's own blocks: `blocks` is this window's copy, which the server's changes reach
                # in the next tick's broadcast, as vanilla's clients get them.
                reply = ctl.json('simulation', 'blocks', *box)
                near = ctl.json('entities', 16)
                frames.append({'tick': tick, 'blocks': clean_blocks([' '.join(map(str, b[:3])) + ' ' + b[3] for b in reply['blocks']],
                                                                    [' '.join(map(str, s)) for s in reply['signals']]),
                               'entities': near})

            snapshot(0)
            for tick in range(m['ticks']):
                for line in m['events'].get(tick, []):
                    if isinstance(line, dict):
                        click(ctl, line)
                    else:
                        ctl.command(line)
                before = ctl.game_time()
                ctl.command('tick step 1')
                for _ in range(200):
                    if ctl.game_time() != before:
                        break
                    time.sleep(0.01)
                snapshot(tick + 1)
            result[m['name']] = frames
    finally:
        ctl.run('quit', check=False)
    return result


# ---- compare -----------------------------------------------------------------------------------

# No state can be reported for a tick one of the timelines never produced; this marker keeps that
# visible in the diff instead of treating the missing tail as a match.
MISSING_TICK = '<no tick>'


def diff_frames(a, b):
    """The first tick where two timelines differ: (tick, [(pos, a state, b state)]), or None."""
    for fa, fb in zip_longest(a, b):
        # A gap can occur between snapshots or after the last one.
        if fb is None or (fa is not None and fa['tick'] < fb['tick']):
            return fa['tick'], [(pos, state, MISSING_TICK) for pos, state in sorted(fa['blocks'].items())]
        if fa is None or fb['tick'] < fa['tick']:
            return fb['tick'], [(pos, MISSING_TICK, state) for pos, state in sorted(fb['blocks'].items())]
        ba, bb = fa['blocks'], fb['blocks']
        if ba != bb:
            rows = []
            for pos in sorted(set(ba) | set(bb)):
                if ba.get(pos) != bb.get(pos):
                    rows.append((pos, ba.get(pos, 'air'), bb.get(pos, 'air')))
            return fa['tick'], rows
    return None


def save(keep, vanilla, horizon, machines):
    keep = Path(keep)
    keep.mkdir(parents=True, exist_ok=True)
    dump = lambda t: {k: [{'tick': f['tick'], 'blocks': {','.join(map(str, q)): s for q, s in f['blocks'].items()}, 'entities': f['entities']} for f in v] for k, v in t.items()}
    (keep / 'timelines.json').write_text(json.dumps({'vanilla': dump(vanilla), 'horizon': dump(horizon), 'machines': [m for _, m in machines]}))


def main():
    p = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    p.add_argument('--machines', type=int, default=24, help='machines to run: the hand-built ones, then soups')
    p.add_argument('--seed', type=int, default=1)
    p.add_argument('--ticks', type=int, help='ticks to step (default 40, or a manifest\'s measure_ticks)')
    selection = p.add_mutually_exclusive_group()
    selection.add_argument('--only', nargs='+', action='extend', metavar='NAME',
                           help='run only the named machines; unknown names are an error')
    p.add_argument('--profile', default='fast', help='the cargo profile of the built horizon-client and horizon-ctl')
    p.add_argument('--resources', default=str(lab.RESOURCES))
    p.add_argument('--near', nargs=4, type=int, metavar=('DX', 'DY', 'DZ', 'R'),
                   help='keep only the setup commands within R blocks of this offset from the machine\'s origin')
    p.add_argument('--drop', nargs='*', type=int, default=[], help='with --near: leave out these setblock commands (by index)')
    p.add_argument('--keep', help='write the machines and both timelines here')
    selection.add_argument('--build', metavar='FILE', help='run this build instead: a structure (.nbt or .schem) or a manifest '
                           '(.json, the shape of #4187: structure, inputs, measure_ticks)')
    p.add_argument('--floor', metavar='BLOCK', help='with --build: lay a floor of BLOCK one below the build')
    p.add_argument('--skip-vanilla', help='reuse this vanilla timelines file (from --keep)')
    args = p.parse_args()
    if args.build:
        machines = [(0, from_build(args.build, args.ticks, args.floor))]
    else:
        if args.floor:
            p.error('--floor goes with --build')
        machines = build(args.machines, args.seed, args.ticks or 40, args.only)
    if args.near:
        machines = [(b, narrow(m, args.near, args.drop)) for b, m in machines]
    work = ROOT / '.local' / 'redstone-diff'
    work.mkdir(parents=True, exist_ok=True)
    batches = {}
    for batch_no, m in machines:
        batches.setdefault(batch_no, []).append((batch_no, m))
    vanilla, horizon = {}, {}
    for batch_no, batch in sorted(batches.items()):
        print(f'batch {batch_no}: {len(batch)} machines', flush=True)
        if args.skip_vanilla:
            vanilla = json.loads(Path(args.skip_vanilla).read_text())['vanilla']
            vanilla = {k: [{'tick': f['tick'], 'blocks': {tuple(map(int, q.split(','))): s for q, s in f['blocks'].items()}, 'entities': f['entities']} for f in v] for k, v in vanilla.items()}
        else:
            vanilla.update(run_vanilla(batch, args, work))
            if args.keep:
                save(args.keep, vanilla, {}, machines)  # kept if Horizon's side stops
        for _, m in batch:
            missing = 'origin' in m and vanilla.get(m['name']) and unplaced(m, vanilla[m['name']][0])
            if missing:
                for pos, want, got in missing[:6]:
                    print(f'    {pos}: placed {want}, found {got}', file=sys.stderr)
                raise SystemExit(f'build: {len(missing)} of the build\'s blocks did not place in vanilla (above); '
                                 'a comparison of the rest would hide them')
        horizon.update(run_horizon(batch, args, work))
    different = 0
    for _, m in machines:
        name = m['name']
        a, b = vanilla.get(name), horizon.get(name)
        if not a or not b:
            print(f'{name}: missing ({"vanilla" if not a else "horizon"})')
            different += 1
            continue
        d = diff_frames(a, b)
        if d is None:
            print(f'{name}: identical for {len(a) - 1} ticks')
            continue
        different += 1
        tick, rows = d
        print(f'{name}: DIFFERS from tick {tick}: {len(rows)} blocks')
        for pos, x, y in rows[:6]:
            offset = f' (offset {pos[0] - m["origin"][0]} {pos[1] - m["origin"][1]} {pos[2] - m["origin"][2]})' if 'origin' in m else ''
            print(f'    {pos}{offset}: vanilla {x}  horizon {y}')
    if args.keep:
        save(args.keep, vanilla, horizon, machines)
    print(f'{different} of {len(machines)} machines differ')
    return 1 if different else 0


if __name__ == '__main__':
    sys.exit(main())
