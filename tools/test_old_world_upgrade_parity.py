#!/usr/bin/env python3
"""Real worlds from before 1.18, opened by vanilla's dedicated server and Horizon's: nothing old is lost.

For each version a sample world made by that game's own server (tools/datafix_worlds.py) is copied twice. The
pinned vanilla server and `horizon-client --dedicated --nogui` each open a copy, freeze ticking, force-load the
same rectangle of old chunks, unload its western half before any save and load it again, save and stop, then
reopen, save and stop. The two saved worlds are compared over all the old chunks. "Finished" chunks are the
force-loaded ones and those beside them that both servers saved as full:

1. every old chunk is still saved, and the force-loaded ones are `full` in the current format;
2. finished chunks, blocks (state and properties) at Y>=0: at most CHUNK_LIMIT differ in a chunk and
   TOTAL_LIMIT in all (two vanilla runs differ a little; a chunk generated again differs in thousands);
3. finished chunks, the new underground (Y -64..-1): the BELOW_ and SHAPE_ limits on differing blocks and
   on changes between air, fluid and solid;
4. finished chunks, bedrock from Y=-64 to 4 at exactly the same positions, and every biome cell the same;
5. the other old chunks: air and not air at Y 0..255 as in the original (SAVED_SHAPE_ limits), and the same
   blocks as vanilla where both use the current format (SAVED_ limits);
6. every old chunk's block entities at Y>=0: the same positions and the same data (`normal` removes the
   harmless differences of encoding);
7. in the force-loaded chunks, the entities that don't despawn (KEPT) and the original's dropped items: the
   same UUIDs and data (MOVING is left out), and for STILL ones the position;
8. the new chunks beside the old ones that both servers finished: every biome cell the same;
9. block entities, entities and such new chunks were compared at all.

The differences in KNOWN are older Horizon behaviour that the old-world upgrade is not responsible for. Each
excuses one exact field or record; everything else beside it is still compared. Every run prints each with
its count, and one that no longer occurs is printed as fixed.

Entities beside the rectangle, block entities below Y=0, dropped items that only appear during the upgrade, and
the blocks of chunks generated beside the old ones are not compared. The original worlds are only read. Before
1.13 a world has no chunk status: the old chunks are those with TerrainPopulated (the others get their trees and
ores on upgrade, in a different order each run). A missing sample world is made by tools/datafix_worlds.py,
which also checks that an existing one is still as it was made.

1.12.2 runs only when named: its blocks and biomes upgrade as in vanilla, but some item data does not yet.

  test_old_world_upgrade_parity.py [--binary HORIZON] [VERSION...]
  test_old_world_upgrade_parity.py --compare VANILLA_WORLD OTHER_WORLD VERSION   # two saved worlds, no servers
"""
import argparse
import collections
import concurrent.futures
import contextlib
import functools
import json
import os
import shutil
import subprocess
import sys
import time
from pathlib import Path

try:
    from . import datafix_worlds, fast_bins, lab, test_rust_parity as base, world_compare as wc
    from .test_dedicated_server_parity import Server, free_port
except ImportError:
    import datafix_worlds
    import fast_bins
    import lab
    import test_rust_parity as base
    import world_compare as wc
    from test_dedicated_server_parity import Server, free_port

# The force-loaded rectangle of each version, in chunks (min x, min z, max x, max z; at most 256 chunks, forceload's
# limit). It holds the sample world's scene (block entities, villagers, frames, stands, minecarts) and runs over an
# edge of the old terrain.
AREAS = {
    '1.12.2': (9, 6, 26, 15),
    '1.16.5': (-2, -2, 17, 7),
    '1.17.1': (-2, -2, 17, 7),
}
DEFAULT = ('1.16.5', '1.17.1')
# The limits come from vanilla against vanilla on 2026-12-28 (three versions; runs with and without frozen ticking).
# Finished chunks, Y>=0: the worst differed in 35 blocks (trees, ores, water, lava) and the worst set of chunks in
# 110. A chunk generated again differs in thousands. The totals apply to the force-loaded chunks and, apart, to
# the finished ones beside them.
CHUNK_LIMIT = 100
TOTAL_LIMIT = 330
# Y<0: the worst chunk differed in 98 blocks (ores, tuff, diorite, granite) and the worst set in 435; by shape
# (air, fluid, solid) 19 and 20. An underground left as air differs by shape in more than 8,000.
BELOW_CHUNK_LIMIT = 300
BELOW_TOTAL_LIMIT = 1200
SHAPE_CHUNK_LIMIT = 60
SHAPE_TOTAL_LIMIT = 100
BEDROCK_TOP = 4  # the old floor is Y 0..4
# Old chunks not finished on both sides. Against vanilla by block (worst 6 in a chunk and in all), and against the
# original by air or not (worst 35 in a chunk, 50 in all).
SAVED_CHUNK_LIMIT = 40
SAVED_TOTAL_LIMIT = 100
SAVED_SHAPE_LIMIT = 150
SAVED_SHAPE_TOTAL_LIMIT = 600
KNOWN_LOSS_UUID = (24576, 0, 0, 9)  # the sample scene's dropped book (tools/datafix_scene.py)
ALL = ('1.12.2', '1.16.5', '1.17.1')
OLDEST = ('1.12.2',)
# name: (versions it applies to, what differs). `excuse_entity`, `excuse_block_entity` and `known_item` say
# exactly when.
KNOWN = {
    'lost book': (('1.16.5', '1.17.1'), 'Horizon removes the dropped written book saved with Health 0 at '
                  '(28.5, 100, 25.5) once the world ticks (item_hurt.rs looks like the cause); vanilla keeps it'),
    'blank skull': (OLDEST, 'Horizon adds a blank skull block entity to piston_head'),
    'blank piston': (OLDEST, 'Horizon adds a blank piston block entity to moving_piston'),
    'numeric item': (OLDEST, 'Horizon keeps numeric-id item records inside nested shulker boxes unconverted; '
                     'vanilla drops them'),
    'score value': (OLDEST, "Horizon keeps the empty `value` of a sign's score component"),
    'spawner': (OLDEST, "Horizon keeps a spawner's minecraft:elderguardian (not an entity type) SpawnData and "
                'SpawnPotentials; vanilla drops both'),
    'Dimension': (OLDEST, 'Horizon keeps `Dimension: 0` on armor stands, end crystals, items, item frames, '
                  'paintings, minecarts and boats'),
    'Riches, Willing': (OLDEST, "Horizon keeps a villager's Riches and Willing"),
    'TransferCooldown': (OLDEST, "Horizon keeps a hopper minecart's TransferCooldown"),
    'DisplayTile': (OLDEST, "Horizon keeps a minecart's old DisplayTile and CustomDisplayTile beside the same "
                    'DisplayState as vanilla'),
    'body_armor_item': (ALL, "Horizon keeps a horse's or llama's body_armor_item beside the same equipment.body"),
    'boat Type': (ALL, 'Horizon keeps `Type` on a boat whose entity type already names the wood'),
    'armor_toughness': (('1.16.5',), "Horizon omits a horse's armor_toughness attribute of 0, the default, which "
                        'the original does not have either'),
}
# Entity types that neither despawn nor die by themselves, so a saved one stays.
KEPT = {'item_frame', 'glow_item_frame', 'painting', 'armor_stand', 'leash_knot', 'end_crystal', 'villager',
        'iron_golem', 'snow_golem', 'shulker', 'horse', 'donkey', 'mule', 'llama', 'cow', 'mooshroom', 'sheep',
        'pig', 'chicken', 'minecart', 'boat'}
KEPT_ENDINGS = ('_minecart', '_boat', '_raft')
# Of those, the ones that stay where they were put: their positions are compared too (mobs and boats may move).
STILL = {'item_frame', 'glow_item_frame', 'painting', 'armor_stand', 'leash_knot', 'end_crystal'}
SHOWN = 8  # failures printed per check
AIR = ('minecraft:air', ())
SERVERS = 3  # running at once


def old_chunks(source):
    """The finished chunks of the original world: status full, or before 1.13 (no status) TerrainPopulated."""
    out = set()
    for key, chunk in wc.read_chunks(str(source / 'region')).items():
        level = chunk.get('Level', chunk)
        status = wc.chunk_status(level)
        if status in ('full', 'minecraft:full') or status is None and level.get('TerrainPopulated'):
            out.add(key)
    return out


def states(chunk):
    out = {}
    for section in chunk.get('sections', []):
        values = wc.container(section.get('block_states'), 4096, 4)
        if values is not None:
            out[section['Y']] = values
    return out


def block_differences(a, b):
    """[(y, in a, in b)] of the positions whose state differs; a section that is not saved is air."""
    left, right = states(a), states(b)
    air = [AIR] * 4096
    out = []
    for section in left.keys() | right.keys():
        out += [(section * 16 + (i >> 8), x, y)
                for i, (x, y) in enumerate(zip(left.get(section, air), right.get(section, air))) if x != y]
    return out


def shape(state):
    if state[0] in ('minecraft:air', 'minecraft:cave_air', 'minecraft:void_air'):
        return 'air'
    return 'fluid' if state[0] in ('minecraft:water', 'minecraft:lava') else 'solid'


def common(different):
    """The most common (vanilla, Horizon) pairs of block differences."""
    return collections.Counter((a[0].removeprefix('minecraft:'), b[0].removeprefix('minecraft:'))
                               for _, a, b in different).most_common(3)


def biome_differences(a, b):
    left, right = wc.biomes(a), wc.biomes(b)
    wrong = 0
    for section in left.keys() | right.keys():
        x, y = left.get(section, ([],))[0], right.get(section, ([],))[0]
        wrong += sum(p != q for p, q in zip(x, y)) + abs(len(x) - len(y))
    return wrong


# Keys whose values are text components, where "x" and {"text": "x"} say the same.
TEXT_KEYS = {'CustomName', 'custom_name', 'minecraft:custom_name', 'minecraft:item_name', 'minecraft:lore',
             'messages', 'filtered_messages', 'raw', 'filtered', 'LastOutput'}
# Lists whose order says nothing, by the key that names their entries.
UNORDERED = {'Items': 'Slot', 'minecraft:container': 'slot', 'attributes': 'id', 'modifiers': 'id'}
# Values that mean the same when left out.
EFFECT_DEFAULTS = {'amplifier': 0, 'ambient': 0, 'show_particles': 1, 'show_icon': 1}
FIREWORK_DEFAULTS = {'has_twinkle': 0, 'has_trail': 0}
# The keys of item stacks that may leave out a count of one.
STACKS = {'item', 'Item', 'charged_projectiles', 'minecraft:charged_projectiles'}
SPAWNER_DEFAULTS = {'Delay': 20, 'MinSpawnDelay': 200, 'MaxSpawnDelay': 800, 'SpawnCount': 4,
                    'MaxNearbyEntities': 6, 'RequiredPlayerRange': 16, 'SpawnRange': 4}


def text(value):
    """A text component in its shortest form."""
    if isinstance(value, list):
        return [text(v) for v in value]
    if not isinstance(value, dict):
        return value
    out = {k: v for k, v in value.items() if k != ''} if len(value) > 1 else value
    if set(out) == {''}:
        return text(out[''])
    out = {k: text(v) if k in ('extra', 'with', 'separator') else v for k, v in out.items()}
    hover = out.get('hover_event')
    if isinstance(hover, dict) and hover.get('action') == 'show_text':
        out['hover_event'] = {**hover, 'value': text(hover.get('value'))}
    return out['text'] if set(out) == {'text'} else out


def normal(value, key=''):
    """NBT with the harmless differences of encoding removed: see TEXT_KEYS, UNORDERED and the defaults above.
    (Compound key order and number types already compare equal.)"""
    if isinstance(value, dict):
        if set(value) == {''}:  # a list of mixed types wraps what is not a compound
            return normal(value[''], key)
        if key in TEXT_KEYS and ('text' in value or 'translate' in value or 'extra' in value):
            return text(value)
        out = {k: normal(v, k) for k, v in value.items()}
        if out.get('components') == {}:
            del out['components']
        if key in ('custom_effects', 'active_effects'):
            out = {k: v for k, v in out.items() if EFFECT_DEFAULTS.get(k) != v}
        if key == 'minecraft:tooltip_display':
            out = {k: v for k, v in out.items() if not (k == 'hide_tooltip' and v == 0 or v == [])}
        if key == 'explosions':
            out = {k: v for k, v in out.items() if FIREWORK_DEFAULTS.get(k) != v}
        if key == 'minecraft:suspicious_stew_effects' and out.get('duration') == 160:
            del out['duration']
        if key == 'minecraft:written_book_content' and out.get('generation') == 0:
            del out['generation']
        if key == 'minecraft:map_decorations':
            out = {k: {**v, 'type': 'minecraft:' + v['type']} if ':' not in v.get('type', ':') else v
                   for k, v in out.items()}
        if key == 'DisplayState' and set(out) == {'id'}:  # BlockState.CODEC also reads a default state as its name
            return out['id']
        if 'id' in out and (key in STACKS or 'components' in out or 'slot' in out or 'Slot' in out):
            out.setdefault('count', 1)
        return out
    if isinstance(value, list):
        out = [normal(v, key) for v in value]
        if key in UNORDERED and all(isinstance(v, dict) for v in out):
            out.sort(key=lambda v: repr(v.get(UNORDERED[key])))
        return out
    if key in ('minecraft:can_place_on', 'minecraft:can_break'):
        return value
    return text(value) if key in TEXT_KEYS else value


def predicates(value):
    """can_place_on and can_break: one predicate or a list of one is the same."""
    if isinstance(value, dict):
        out = {k: predicates(v) for k, v in value.items()}
        for key in ('minecraft:can_place_on', 'minecraft:can_break'):
            if isinstance(out.get(key), dict):
                out[key] = [out[key]]
        return out
    return [predicates(v) for v in value] if isinstance(value, list) else value


def block_entity(data):
    kind = data.get('id')
    out = dict(data)
    out.pop('keepPacked', None)
    # Tick counters, which run on until the server is frozen.
    if kind == 'minecraft:campfire':
        out.pop('CookingTimes', None)
    elif kind == 'minecraft:end_gateway':
        out.pop('Age', None)
    elif kind == 'minecraft:beehive':
        out['bees'] = [{k: v for k, v in bee.items() if k != 'ticks_in_hive'} for bee in out.get('bees', [])]
    elif kind == 'minecraft:mob_spawner':
        out = {**SPAWNER_DEFAULTS, **out}
    return predicates(normal(out))


# What a mob changes by living a moment longer. Positions of the STILL ones are compared apart.
MOVING = {'Pos', 'Motion', 'Rotation', 'OnGround', 'fall_distance', 'Air', 'Fire', 'PortalCooldown', 'EggLayTime',
          'EatingHaystack'}


def entity(data):
    kind = data.get('id', '').removeprefix('minecraft:')
    out = {k: v for k, v in data.items() if k not in MOVING and k != 'Passengers'}
    if out.get('HurtByTimestamp') == 0:
        del out['HurtByTimestamp']
    if kind in STILL:
        out['Rotation'] = data.get('Rotation')
    if kind == 'item':
        out.pop('Age', None)
    elif 'Age' in out:  # counts towards zero from a baby's or a parent's age: only which side it is on lasts
        out['Age'] = (out['Age'] > 0) - (out['Age'] < 0)
    return predicates(normal(out))


def differences(a, b, path=''):
    """Where two normalised NBT values differ: 'path: vanilla X, Horizon Y'."""
    if isinstance(a, dict) and isinstance(b, dict):
        return [line for k in sorted(a.keys() | b.keys())
                for line in differences(a.get(k, '<absent>'), b.get(k, '<absent>'), f'{path}/{k}')]
    if isinstance(a, list) and isinstance(b, list) and len(a) == len(b):
        return [line for i, (x, y) in enumerate(zip(a, b)) for line in differences(x, y, f'{path}[{i}]')]
    return [] if a == b else [f'{path}: vanilla {str(a)[:80]}, Horizon {str(b)[:80]}']


def uuid_of(data):
    """An entity's UUID as four ints; before 1.16 it was saved as two longs."""
    if 'UUID' in data:
        return tuple(data['UUID'])

    def signed(word):
        return (word & 0xFFFFFFFF) - (1 << 32) if word & 0x80000000 else word & 0xFFFFFFFF
    most, least = data['UUIDMost'], data['UUIDLeast']
    return tuple(signed(word) for word in (most >> 32, most, least >> 32, least))


def passengers(entities):
    for one in entities or []:
        yield one
        yield from passengers(one.get('Passengers'))


def original_entities(source):
    """{uuid: data} of the entities saved in the original world, as that game wrote them."""
    out = {}
    for folder in ('region', 'entities'):  # 1.17 moved entities out of the chunks
        for chunk in wc.read_chunks(str(source / folder)).values():
            level = chunk.get('Level', chunk)
            out.update((uuid_of(e), e) for e in passengers(level.get('Entities'))
                       if 'UUID' in e or 'UUIDMost' in e)
    return out


def saved_entities(world, items):
    """{uuid: (type, chunk, position, data)} of the KEPT entities and the original's dropped `items` saved,
    passengers included, and the UUIDs saved more than once."""
    out, twice = {}, []
    folder = Path(world) / 'dimensions' / 'minecraft' / 'overworld' / 'entities'
    for chunk in wc.read_chunks(str(folder)).values():
        for data in passengers(chunk.get('Entities', chunk.get('entities', []))):
            kind = data.get('id', '').removeprefix('minecraft:')
            if not (kind in KEPT or kind.endswith(KEPT_ENDINGS) or kind == 'item' and uuid_of(data) in items):
                continue
            uuid, position = uuid_of(data), tuple(data['Pos'])
            if uuid in out:
                twice.append((out[uuid][0], out[uuid][1]))
            out[uuid] = (kind, (int(position[0] // 16), int(position[2] // 16)), position, entity(data))
    return out, twice


def known_item(version, uuid, saved, original):
    """The one dropped item Horizon is known to lose."""
    kind, _, position, data = saved
    return (version in KNOWN['lost book'][0] and kind == 'item' and uuid == KNOWN_LOSS_UUID
            and original.get('Health') == 0 and data.get('Item', {}).get('id') == 'minecraft:written_book'
            and max(abs(p - q) for p, q in zip(position, (28.5, 100.0, 25.5))) <= 0.5)


def excuse(version, seen, name, when):
    """Whether this is the known difference `name`, counting it if so."""
    if version not in KNOWN[name][0] or not when:
        return False
    seen[name] += 1
    return True


def excuse_entity(version, kind, vanilla, horizon, original, seen):
    """The two normalised entities without their KNOWN differences."""
    vanilla, horizon = dict(vanilla), dict(horizon)

    def drop(name, field, when):
        if field in horizon and field not in vanilla and excuse(version, seen, name, when):
            del horizon[field]

    def kept(field):  # Horizon still has what the original saved
        return field in original and horizon.get(field) == original[field]

    boat = kind.endswith('_boat')
    drop('Dimension', 'Dimension', horizon.get('Dimension') == 0 and kept('Dimension') and (
        kind in ('armor_stand', 'end_crystal', 'item', 'item_frame', 'painting', 'minecart') or boat
        or kind.endswith('_minecart')))
    for field in ('Riches', 'Willing'):
        drop('Riches, Willing', field, kind == 'villager' and kept(field))
    drop('TransferCooldown', 'TransferCooldown', kind == 'hopper_minecart' and kept('TransferCooldown'))
    for field in ('DisplayTile', 'CustomDisplayTile'):
        drop('DisplayTile', field, kind == 'minecart' and kept(field) and 'DisplayState' in vanilla
             and vanilla['DisplayState'] == horizon.get('DisplayState'))
    drop('body_armor_item', 'body_armor_item', kind in ('horse', 'llama')
         and horizon.get('body_armor_item') == vanilla.get('equipment', {}).get('body'))
    drop('boat Type', 'Type', boat and horizon.get('Type') == kind.removesuffix('_boat'))
    toughness = {'id': 'minecraft:armor_toughness', 'base': 0.0}
    if (kind == 'horse' and toughness in vanilla.get('attributes', [])
            and all(a.get('id') != toughness['id'] for a in horizon.get('attributes', []))
            and excuse(version, seen, 'armor_toughness', not any(
                'armortoughness' in a.get('Name', '').lower().replace('_', '')
                for a in original.get('Attributes', [])))):
        vanilla['attributes'] = [a for a in vanilla['attributes'] if a != toughness]
    return vanilla, horizon


def blank_block_entity(version, data, block, seen):
    """Whether a block entity only Horizon has (and the original had none there) is one of the KNOWN blank ones."""
    own = {k: v for k, v in data.items() if k not in ('x', 'y', 'z', 'keepPacked')}
    if own.pop('components', {}) != {}:
        return False
    if block == 'minecraft:piston_head':
        return excuse(version, seen, 'blank skull', own == {'id': 'minecraft:skull'})
    piston = {'id': 'minecraft:piston', 'blockState': 'minecraft:air', 'extending': 0, 'facing': 0, 'progress': 0.0,
              'source': 0}
    return block == 'minecraft:moving_piston' and excuse(version, seen, 'blank piston', own == piston)


def excuse_block_entity(version, vanilla, horizon, original, seen):
    """The two normalised block entities without their KNOWN differences. `original` is the old record."""
    horizon = json.loads(json.dumps(horizon, default=list))
    vanilla = json.loads(json.dumps(vanilla, default=list))
    kind = horizon.get('id')
    if kind == 'minecraft:sign' and 'front_text' in vanilla and 'front_text' in horizon:
        pairs = zip(vanilla['front_text']['messages'], horizon['front_text']['messages'])
        for line, (a, b) in enumerate(pairs, 1):
            if not (isinstance(a, dict) and isinstance(b, dict) and 'score' in a and 'score' in b):
                continue
            if 'value' not in a['score'] and excuse(version, seen, 'score value', b['score'].get('value') == ''
                                                    and '"value":""' in original.get(f'Text{line}', '')):
                del b['score']['value']
    if kind == 'minecraft:shulker_box':
        old = {i['Slot']: i.get('tag', {}).get('BlockEntityTag', {}).get('Items', [])
               for i in original.get('Items', [])}
        theirs = {i['Slot']: i.get('components', {}).get('minecraft:container', []) for i in vanilla.get('Items', [])}
        for item in horizon.get('Items', []):
            inside = item.get('components', {}).get('minecraft:container')
            if inside is None:
                continue
            taken = {e['slot'] for e in theirs.get(item['Slot'], [])}
            records = {e['Slot']: {k: v for k, v in e.items() if k != 'Slot'} for e in old.get(item['Slot'], [])}
            inside[:] = [e for e in inside if not (e['slot'] not in taken and excuse(
                version, seen, 'numeric item', isinstance(e['item'].get('id'), int)
                and {k: v for k, v in e['item'].items() if k != 'count'} == records.get(e['slot'])))]
    if kind == 'minecraft:mob_spawner' and 'SpawnData' not in vanilla and vanilla.get('SpawnPotentials') == []:
        guardian = {'id': 'minecraft:elderguardian'}
        potentials = [{'Entity': guardian, 'Weight': 1}]
        if excuse(version, seen, 'spawner', original.get('SpawnData') == guardian == horizon.get('SpawnData')
                  and original.get('SpawnPotentials') == potentials == horizon.get('SpawnPotentials')):
            del horizon['SpawnData']
            horizon['SpawnPotentials'] = []
    return vanilla, horizon


def saved_shape(chunk):
    """Which cells of Y 0..255 hold something, one byte each, in any of the formats a chunk is saved in."""
    out = bytearray(65536)
    if 'Level' not in chunk:
        for y, values in states(chunk).items():
            if 0 <= y < 16:
                out[y * 4096:y * 4096 + 4096] = bytes(shape(v) != 'air' for v in values)
        return out
    for section in chunk['Level'].get('Sections', []):
        y = section['Y']
        if not 0 <= y < 16:
            continue
        if 'Blocks' in section:
            out[y * 4096:y * 4096 + 4096] = bytes(b != 0 for b in section['Blocks'])
        elif section.get('Palette'):
            palette = [shape(wc.entry(p)) != 'air' for p in section['Palette']]
            bits = max(4, (len(palette) - 1).bit_length())
            out[y * 4096:y * 4096 + 4096] = bytes(palette[i]
                                                  for i in wc.unpack_bits(section['BlockStates'], bits, 4096))
    return out


def saved_block_entities(chunk):
    """{position: data} at Y>=0, in either format."""
    level = chunk.get('Level')
    listed = level.get('TileEntities', []) if level else chunk.get('block_entities', [])
    return {(b['x'], b['y'], b['z']): b for b in listed if b['y'] >= 0}


@functools.cache
def default_properties(name):
    """The properties of a block's default state, as vanilla registered it."""
    facts = json.loads((lab.RESOURCES / 'facts.json').read_text())
    return {block: facts['states'][index][4].get('properties', {})
            for block, index in facts['defaults'].items()}.get(name, {})


def same_state(a, b):
    """The same state, where a property a side leaves out has the block's default value."""
    if a[0] != b[0]:
        return False
    default = default_properties(a[0]) if a[1] != b[1] else {}
    return {**default, **dict(a[1])} == {**default, **dict(b[1])}


def block_at(chunk, position):
    """The name of the block at a position of a chunk in the current format."""
    x, y, z = position
    values = states(chunk).get(y >> 4)
    return AIR[0] if values is None else values[(y & 15) << 8 | (z & 15) << 4 | x & 15][0]


def compare_block_entities(version, failures, key, vanilla, other, original, seen):
    """Compare the block entities of two chunks of the current format; `original` is {position: old record}."""
    left, right = saved_block_entities(vanilla), saved_block_entities(other)
    for position in sorted(left.keys() | right.keys()):
        a, b = left.get(position), right.get(position)
        where = f'chunk {key}, block {position}'
        if a is None and position not in original:
            block = block_at(vanilla, position)
            if block == block_at(other, position) and blank_block_entity(version, b, block, seen):
                continue
        if a is None or b is None:
            failures['block entities'].append(f'{where}: {(a or b).get("id")} only in {"vanilla" if a else "Horizon"}')
            continue
        different = differences(*excuse_block_entity(version, block_entity(a), block_entity(b),
                                                     original.get(position, {}), seen))
        if different:
            failures['block entities'].append(f'{where}: {a.get("id")}: {"; ".join(different[:4])}')


def compare(version, vanilla_world, other_world, source, old, loaded):
    """(failures by check, facts about what was compared, count of each KNOWN difference of this version).
    `source`: the original world; `old`: its old chunks; `loaded`: those of them both servers force-loaded."""
    original = wc.read_chunks(str(source / 'region'))
    vanilla = wc.read_chunks(wc.region_folder(str(vanilla_world), 'overworld'))
    other = wc.read_chunks(wc.region_folder(str(other_world), 'overworld'))
    names = ('chunks', 'blocks', 'underground', 'bedrock', 'old terrain', 'block entities', 'entities', 'biomes',
             'new land', 'coverage')
    failures = {name: [] for name in names}
    for key in sorted(old):
        if key not in other:
            failures['chunks'].append(f'chunk {key}: old chunk is missing')
    present, finished, unfinished = [], [], []
    for key in sorted(old):
        if key not in other or key not in vanilla:
            continue
        status = other[key].get('status')
        if key in loaded:
            if status != 'minecraft:full':
                failures['chunks'].append(f'chunk {key}: saved as {wc.chunk_status(other[key])}, not full')
            else:
                present.append(key)
        elif status == 'minecraft:full' == vanilla[key].get('status'):
            finished.append(key)
        else:
            unfinished.append(key)

    totals = collections.Counter()
    worst = collections.Counter()
    seen = collections.Counter()
    block_entity_count = 0
    for key in present + finished:
        # Chunks beside the rectangle were generated by whatever reached them, so they are counted apart.
        area = 'in' if key in loaded else 'out'
        every = block_differences(vanilla[key], other[key])
        different = [d for d in every if d[0] >= 0]
        below = [d for d in every if d[0] < 0]
        reshaped = [d for d in below if shape(d[1]) != shape(d[2])]
        for name, found in (('blocks', different), ('below', below), ('shape', reshaped)):
            totals[area, name] += len(found)
            worst[area, name] = max(worst[area, name], len(found))
        if len(different) > CHUNK_LIMIT:
            failures['blocks'].append(f'chunk {key}: {len(different)} blocks differ at Y>=0 (limit {CHUNK_LIMIT}), '
                                      f'mostly (vanilla, Horizon) {common(different)}')
        if len(below) > BELOW_CHUNK_LIMIT or len(reshaped) > SHAPE_CHUNK_LIMIT:
            failures['underground'].append(
                f'chunk {key}: {len(below)} blocks differ below Y=0 (limit {BELOW_CHUNK_LIMIT}), {len(reshaped)} of '
                f'them between air, fluid and solid (limit {SHAPE_CHUNK_LIMIT}), mostly (vanilla, Horizon) '
                f'{common(below)}')
        bedrock = [y for y, a, b in every
                   if y <= BEDROCK_TOP and (a[0] == 'minecraft:bedrock') != (b[0] == 'minecraft:bedrock')]
        if bedrock:
            failures['bedrock'].append(f'chunk {key}: bedrock differs at {len(bedrock)} positions, '
                                       f'Y {min(bedrock)}..{max(bedrock)}')
        block_entity_count += len(saved_block_entities(vanilla[key]))
        compare_block_entities(version, failures, key, vanilla[key], other[key],
                               saved_block_entities(original[key]), seen)
        wrong = biome_differences(vanilla[key], other[key])
        if wrong:
            failures['biomes'].append(f'chunk {key}: {wrong} biome cells differ')

    beside = [key for key in sorted((vanilla.keys() & other.keys()) - old)
              if vanilla[key].get('status') == other[key].get('status') == 'minecraft:full'
              and any((key[0] + dx, key[1] + dz) in old for dx in (-1, 0, 1) for dz in (-1, 0, 1))]
    for key in beside:
        wrong = biome_differences(vanilla[key], other[key])
        if wrong:
            failures['new land'].append(f'new chunk {key}: {wrong} biome cells differ')

    # Chunks one side or both did not finish: what the original saved must still be there.
    for key in unfinished:
        was, a, b = original[key], vanilla[key], other[key]
        lost = sum(x != y for x, y in zip(saved_shape(was), saved_shape(b)))
        totals['old', 'shape'] += lost
        worst['old', 'shape'] = max(worst['old', 'shape'], lost)
        if lost > SAVED_SHAPE_LIMIT:
            failures['old terrain'].append(f'chunk {key} ({wc.chunk_status(b.get("Level", b))}): {lost} blocks of the '
                                           f'original changed between air and not air (limit {SAVED_SHAPE_LIMIT})')
        if 'Level' not in a and 'Level' not in b:
            changed = [d for d in block_differences(a, b) if d[0] >= 0 and not same_state(d[1], d[2])]
            totals['old', 'blocks'] += len(changed)
            worst['old', 'blocks'] = max(worst['old', 'blocks'], len(changed))
            if len(changed) > SAVED_CHUNK_LIMIT:
                failures['old terrain'].append(f'chunk {key} ({wc.chunk_status(b)}): {len(changed)} blocks differ from '
                                               f'vanilla at Y>=0 (limit {SAVED_CHUNK_LIMIT}), mostly {common(changed)}')
        block_entity_count += len(saved_block_entities(a))
        if 'Level' not in a and 'Level' not in b:
            compare_block_entities(version, failures, key, a, b, saved_block_entities(was), seen)
        elif 'Level' in a and 'Level' in b:  # neither side upgraded it
            left, right = saved_block_entities(a), saved_block_entities(b)
            for position in sorted(p for p in left.keys() | right.keys() if left.get(p) != right.get(p)):
                failures['block entities'].append(f'chunk {key}, block {position}: old records differ')
        else:  # one side still has the old encoding: only what is where can be compared
            expected = {p: e.get('id') for p, e in saved_block_entities(was).items()}
            found = {p: e.get('id') for p, e in saved_block_entities(b).items()}
            for position in sorted(p for p in expected.keys() | found.keys() if expected.get(p) != found.get(p)):
                failures['block entities'].append(f'chunk {key}, block {position}: originally '
                                                  f'{expected.get(position)}, Horizon {found.get(position)}')

    for area, name, limit, what in (
            ('in', 'blocks', TOTAL_LIMIT, 'blocks differ at Y>=0'),
            ('in', 'below', BELOW_TOTAL_LIMIT, 'blocks differ below Y=0'),
            ('in', 'shape', SHAPE_TOTAL_LIMIT, 'blocks change between air, fluid and solid below Y=0'),
            ('out', 'blocks', TOTAL_LIMIT, 'blocks differ at Y>=0 beside the rectangle'),
            ('out', 'below', BELOW_TOTAL_LIMIT, 'blocks differ below Y=0 beside the rectangle'),
            ('out', 'shape', SHAPE_TOTAL_LIMIT, 'blocks change between air, fluid and solid beside the rectangle'),
            ('old', 'blocks', SAVED_TOTAL_LIMIT, 'blocks differ from vanilla in unfinished chunks'),
            ('old', 'shape', SAVED_SHAPE_TOTAL_LIMIT, 'blocks changed shape from the original in unfinished chunks')):
        if totals[area, name] > limit:
            group = {'below': 'underground', 'shape': 'underground'}.get(name, 'blocks')
            failures['old terrain' if area == 'old' else group].append(f'{totals[area, name]} {what} (limit {limit})')

    originals = original_entities(source)
    items = {uuid for uuid, data in originals.items() if data.get('id') in ('minecraft:item', 'Item')}
    left, _ = saved_entities(vanilla_world, items)
    right, twice = saved_entities(other_world, items)
    failures['entities'] += [f'chunk {chunk}: {kind} saved twice under one UUID' for kind, chunk in twice]
    area = set(present)
    entity_count = item_count = 0
    for uuid in left.keys() | right.keys():
        a, b = left.get(uuid), right.get(uuid)
        if (a or b)[1] not in area:
            continue
        if a is not None:
            entity_count += a[0] != 'item'
            item_count += a[0] == 'item'
        if a is None or b is None:
            if b is None and known_item(version, uuid, a, originals.get(uuid, {})):
                seen['lost book'] += 1
                continue
            failures['entities'].append(f'chunk {(a or b)[1]}: {(a or b)[0]} at {tuple(round(p, 1) for p in (a or b)[2])} '
                                        f'only in {"vanilla" if a else "Horizon"}')
            continue
        different = differences(*excuse_entity(version, a[0], a[3], b[3], originals.get(uuid, {}), seen))
        if different:
            failures['entities'].append(f'chunk {a[1]}: {a[0]}: {"; ".join(different[:4])}')
        elif a[0] in STILL and max(abs(p - q) for p, q in zip(a[2], b[2])) > 0.5:
            failures['entities'].append(f'chunk {a[1]}: {a[0]} is at {b[2]}, vanilla {a[2]}')
    failures['entities'].sort()
    # A comparison of nothing passes anything: every sample world's scene has these.
    for what, count in (('block entities', block_entity_count), ('entities', entity_count),
                        ('new chunks beside old ones', len(beside))):
        if not count:
            failures['coverage'].append(f'no {what} were compared')
    facts = {'old chunks': len(old), 'loaded': len(present), 'finished beside': len(finished),
             'unfinished': len(unfinished), 'new beside': len(beside), 'block entities': block_entity_count, 'entities': entity_count,
             'dropped items': item_count}
    for (area, name), count in sorted(totals.items()):
        facts[f'{area} {name}'] = f'{count} (worst chunk {worst[area, name]})'
    return failures, facts, {name: seen[name] for name, (versions, _) in KNOWN.items() if version in versions}


def report(version, failures, facts, issues):
    print(f'{version}: {", ".join(f"{name} {value}" for name, value in facts.items())}')
    for name, count in issues.items():
        if count:
            state = f'KNOWN ISSUE (not failing), {count}'
        elif name == 'lost book':  # this harness freezes its servers, so its own runs never show it
            state = 'KNOWN ISSUE not seen (it needs a ticking world)'
        else:
            state = 'KNOWN ISSUE fixed, 0'
        print(f'{version}: {state}: {KNOWN[name][1]}')
    for name, lines in failures.items():
        for line in lines[:SHOWN]:
            print(f'{version}: FAIL {name}: {line}')
        if len(lines) > SHOWN:
            print(f'{version}: FAIL {name}: ... and {len(lines) - SHOWN} more')
    ok = not any(failures.values())
    print(f'{version}: {"passed" if ok else "FAILED"}', flush=True)
    return ok


@contextlib.contextmanager
def sample_world(version):
    """The version's sample world, made if it is missing and checked against its receipt before and after."""
    try:
        pinned = datafix_worlds.source(version)
        world = pinned.__enter__()
    except (Exception, SystemExit) as error:
        raise SystemExit(f'{version}: no sample world ({error}); '
                         f'run python3 tools/datafix_worlds.py {version}') from error
    try:
        yield world
    finally:
        pinned.__exit__(None, None, None)


def wait_loaded(server, label, area, loaded):
    """Wait until every chunk of `area` is loaded, or none is."""
    x0, z0, x1, z1 = area
    deadline = time.monotonic() + 240
    while True:
        start = len(server.lines)
        for x in range(x0, x1 + 1):
            for z in range(z0, z1 + 1):
                server.console(f'execute {"unless" if loaded else "if"} loaded {x * 16} 0 {z * 16} run say WAITING')
        poll = f'poll{start}'
        server.console(f'say {poll}')
        server.wait_for(rf'\b{poll}\b', 120, start=start)
        left = sum('WAITING' in line for line in server.lines[start:])
        if not left:
            return
        assert time.monotonic() < deadline, (
            f'{label}: {left} force-loaded chunks never {"loaded" if loaded else "unloaded"}')
        time.sleep(1)


def serve(command, directory, label, area, running):
    """Open the world twice: force-load `area`, save and stop; reopen, wait for it, save and stop."""
    x0, z0, x1, z1 = area
    for attempt in (1, 2):
        port = free_port()
        properties = {'server-ip': '127.0.0.1', 'server-port': port, 'online-mode': 'false', 'level-name': 'world',
                      'view-distance': 2, 'simulation-distance': 2, 'spawn-protection': 0,
                      'pause-when-empty-seconds': -1, 'max-tick-time': -1, 'management-server-enabled': 'false'}
        (directory / 'server.properties').write_text(''.join(f'{k}={v}\n' for k, v in properties.items()))
        server = Server(command, directory, f'{label}-{attempt}')
        running.add(server)
        try:
            server.wait_for(r'Done \(', 300)
            # Frozen, nothing wanders, flows on or moves items while the chunks load, so runs differ little.
            server.console('tick freeze')
            if attempt == 1:
                server.console(f'forceload add {x0 * 16} {z0 * 16} {x1 * 16 + 15} {z1 * 16 + 15}')
            wait_loaded(server, label, area, True)
            if attempt == 1:
                # Upgraded chunks that unload before any save: a wait for their entities, as below.
                time.sleep(3)
                west = f'{x0 * 16} {z0 * 16} {(x0 + x1) // 2 * 16 + 15} {z1 * 16 + 15}'
                server.console(f'forceload remove {west}')
                # Those next to the eastern half stay loaded as its neighbours.
                wait_loaded(server, label, (x0, z0, (x0 + x1) // 2 - 4, z1), False)
                server.console(f'forceload add {west}')
                wait_loaded(server, label, area, True)
            # Entities load after their chunk, off the server thread.
            time.sleep(3)
            start = len(server.lines)
            server.console('save-all flush')
            server.wait_for(r'Saved the game', 180, start=start)
        finally:
            server.stop()
            running.discard(server)
        assert server.process.returncode == 0, f'{label}: server exited {server.process.returncode}; see {server.log_path}'


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument('versions', nargs='*', help=f'of {", ".join(AREAS)} (default: {", ".join(DEFAULT)})')
    parser.add_argument('--binary', type=Path, help='prebuilt Horizon server (otherwise build fast)')
    parser.add_argument('--out', type=Path, default=lab.LOCAL / 'old-world-upgrade-parity', help='logs and report')
    parser.add_argument('--keep', action='store_true', help='keep the saved worlds')
    parser.add_argument('--compare', nargs=2, type=Path, metavar=('VANILLA_WORLD', 'OTHER_WORLD'),
                        help='compare two saved worlds of one version instead of running servers')
    args = parser.parse_args()
    versions = list(dict.fromkeys(args.versions)) or list(DEFAULT)
    unknown = [v for v in versions if v not in AREAS]
    if unknown:
        parser.error(f'no area for {", ".join(unknown)}: choose from {", ".join(AREAS)}')

    if args.compare:
        if len(versions) != 1:
            parser.error('--compare takes one VERSION')
        version = versions[0]
        with sample_world(version) as source:
            old = old_chunks(source)
            saved = wc.read_chunks(wc.region_folder(str(args.compare[0]), 'overworld'))
            full = {key for key in old if saved.get(key, {}).get('status') == 'minecraft:full'}
            # A world this harness made has the whole rectangle full; another one, whatever it loaded.
            x0, z0, x1, z1 = AREAS[version]
            rectangle = {(x, z) for x, z in old if x0 <= x <= x1 and z0 <= z <= z1}
            loaded = rectangle if rectangle <= full else full
            assert loaded, f'{args.compare[0]}: no old chunk was loaded and saved'
            return 0 if report(version, *compare(version, *args.compare, source, old, loaded)) else 1

    started = time.monotonic()
    lock, jars, libraries = base.verify_artifacts()
    if args.binary:
        binary = args.binary.resolve(strict=True)
    else:
        subprocess.run(fast_bins.command('horizon-client'), cwd=lab.ROOT, check=True)
        metadata = json.loads(subprocess.check_output(
            ['cargo', 'metadata', '--no-deps', '--format-version', '1'], cwd=lab.ROOT, text=True))
        binary = lab.binary(Path(metadata['target_directory']) / 'fast', 'horizon-client')
    classpath = os.pathsep.join(map(str, [jars['server'], *libraries]))
    commands = {'vanilla': ['java', '-Xmx2g', '-cp', classpath, 'net.minecraft.server.Main', 'nogui'],
                'horizon': [binary, '--resources', lab.RESOURCES.resolve(), '--dedicated', '--nogui']}
    out = args.out.resolve()
    out.mkdir(parents=True, exist_ok=True)
    running, ok, results = set(), True, {}
    with lab.temp_folder('old-world-upgrade-') as temporary:
        work = Path(temporary)
        jobs = {}
        for version in versions:
            with sample_world(version) as world:
                shutil.copytree(world, work / version / 'original', ignore=shutil.ignore_patterns('session.lock'))
        for side in commands:  # vanilla first: the slowest, so they overlap
            for version in versions:
                directory = work / version / side
                directory.mkdir(parents=True)
                (directory / 'eula.txt').write_text('eula=true\n')
                shutil.copytree(work / version / 'original', directory / 'world')
                jobs[version, side] = directory
        try:
            with concurrent.futures.ThreadPoolExecutor(SERVERS) as pool:
                futures = {key: pool.submit(serve, commands[key[1]], directory, key[1], AREAS[key[0]], running)
                           for key, directory in jobs.items()}
                errors = {key: future.exception() for key, future in futures.items()}
        finally:
            for server in list(running):
                server.stop()
            for version in versions:
                for log in (work / version).glob('*.log'):
                    shutil.copy(log, out / f'{version}-{log.name}')
        for version in versions:
            failed = [f'{side}: {error}' for (v, side), error in errors.items() if v == version and error]
            if failed:
                print(*(f'{version}: FAIL server: {line}' for line in failed), sep='\n')
                ok = False
                continue
            source = work / version / 'original'
            old = old_chunks(source)
            x0, z0, x1, z1 = AREAS[version]
            loaded = {(x, z) for x, z in old if x0 <= x <= x1 and z0 <= z <= z1}
            vanilla, horizon = (jobs[version, side] / 'world' for side in commands)
            saved = wc.read_chunks(wc.region_folder(str(vanilla), 'overworld'))
            unfinished = sorted(key for key in loaded if saved.get(key, {}).get('status') != 'minecraft:full')
            assert loaded and not unfinished, f'{version}: vanilla did not save old chunks as full: {unfinished[:8]}'
            failures, facts, issues = compare(version, vanilla, horizon, source, old, loaded)
            results[version] = {'facts': facts, 'failures': failures, 'known issues': issues}
            ok = report(version, failures, facts, issues) and ok
            if args.keep:
                shutil.copytree(work / version, out / 'worlds' / version, dirs_exist_ok=True,
                                ignore=shutil.ignore_patterns('libraries', 'versions'))
    lab.write_json(out / 'report.json', {'schema': 1, 'minecraft': lock['minecraft']['version'], 'results': results})
    print(f'old-world upgrade parity {"passed" if ok else "FAILED"} in {time.monotonic() - started:.0f} s; '
          f'logs in {out}')
    return 0 if ok else 1


if __name__ == '__main__':
    sys.exit(main())
