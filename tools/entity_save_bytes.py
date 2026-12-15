#!/usr/bin/env python3
"""Fingerprint saved entities or compare two closed Anvil worlds.

    python3 tools/entity_save_bytes.py WORLD [OTHER_WORLD]

Each SHA-256 covers one uncompressed Entities list element, including its final
TAG_End and nested passengers. Field order matters; compression, region layout
and the order of the top-level entities do not. Keys are dimension, absolute
chunk and UUID. Exit 0 for agreement, 1 for differences, 2 for unreadable data
(including external streams and unsupported codecs).
"""
import argparse
import hashlib
import io
import os
import re
import struct
import sys
from pathlib import Path

try:
    from . import anvil_dump
except ImportError:
    import anvil_dump

OVERWORLD = 'minecraft:overworld'


def _storage_exists(path):
    if path.is_symlink() and not path.is_dir():
        raise ValueError(f'{path}: invalid directory link')
    return path.exists()


def _dimension_folders(root, parts=()):
    # os.walk silently skips linked subtrees. Reject them rather than risking a
    # cycle or an incomplete manifest. A linked entities leaf is read directly.
    with os.scandir(root) as entries:
        for entry in entries:
            if len(parts) >= 2 and entry.name == 'entities':
                yield f'{parts[0]}:{"/".join(parts[1:])}', Path(entry.path)
            elif entry.is_symlink():
                if not entry.is_file():
                    raise ValueError(f'{entry.path}: linked dimension storage is unsupported')
            # A custom dimension path can itself contain an 'entities' component.
            if entry.is_dir(follow_symlinks=False):
                yield from _dimension_folders(entry.path, (*parts, entry.name))


def _folders(world):
    if not world.is_dir():
        raise ValueError(f'{world}: not a world directory')
    for name, dimension in (('', OVERWORLD), ('DIM-1', 'minecraft:the_nether'), ('DIM1', 'minecraft:the_end')):
        if name and not _storage_exists(world / name):
            continue
        folder = world / name / 'entities'
        if _storage_exists(folder):
            yield dimension, folder

    dimensions = world / 'dimensions'
    if _storage_exists(dimensions):
        yield from _dimension_folders(dimensions)


def chunk_position(name, x, z):
    match = re.fullmatch(r'r\.(-?\d+)\.(-?\d+)\.mca', name)
    if not match:
        raise ValueError(f'invalid region name: {name}')
    return int(match[1]) * 32 + x, int(match[2]) * 32 + z


def _records(payload, position):
    """Use the NBT reader to find boundaries, never to reconstruct the bytes."""
    stream = io.BytesIO(payload)
    if stream.read(1) != b'\x0a':
        raise ValueError('expected a root compound')
    anvil_dump.read_string(stream)
    seen = set()
    while kind := stream.read(1)[0]:
        name = anvil_dump.read_string(stream)
        if name in seen:
            raise ValueError(f'duplicate root tag {name!r}')
        seen.add(name)
        if name != 'Entities':
            value = anvil_dump.read_tag(stream, kind, strict=True)
            if name == 'Position' and value != ('I', list(position)):
                raise ValueError(f'Position does not match chunk {position}')
            continue
        if kind != 9:
            raise ValueError('Entities is not a list')
        inner, count = struct.unpack('>Bi', stream.read(5))
        if count < 0 or not (inner == 10 or (inner == 0 and count == 0)):
            raise ValueError(f'invalid Entities list: type {inner}, length {count}')
        raw = memoryview(payload)
        for index in range(count):
            start = stream.tell()
            entity = anvil_dump.read_tag(stream, 10, strict=True)
            uuid = entity.get('UUID')
            if not isinstance(uuid, tuple) or uuid[0] != 'I' or len(uuid[1]) != 4:
                raise ValueError(f'entity {index} requires a four-int UUID')
            if not isinstance(entity.get('id'), str) or not entity['id']:
                raise ValueError(f'entity {index} has no valid id')
            yield tuple(uuid[1]), entity, hashlib.sha256(raw[start:stream.tell()]).hexdigest()
    if not {'Position', 'Entities'} <= seen:
        raise ValueError('entity chunk requires Position and Entities')
    if stream.tell() != len(payload):
        raise ValueError('trailing bytes after entity chunk')


def scan(world, *, overworld=None):
    """Return all hashes, optionally retaining decoded overworld chunks for the parity harness."""
    hashes = {}
    dimensions = set()
    for dimension, folder in _folders(world):
        if dimension in dimensions:
            raise ValueError(f'{folder}: ambiguous storage for {dimension}')
        dimensions.add(dimension)
        retain = dimension == OVERWORLD and overworld is not None
        seen = set()
        for path in folder.iterdir():
            if path.suffix == '.mcc':
                raise ValueError(f'{path}: external streams are unsupported')
            if path.suffix != '.mca':
                continue
            x, z = chunk_position(path.name, 0, 0)
            for (dx, dz), payload in anvil_dump.region_payloads(path, strict_inline=True):
                position = x + dx, z + dz
                if retain:
                    overworld[position] = {'Entities': []}
                try:
                    for uuid, entity, digest in _records(payload, position):
                        if uuid in seen:
                            raise ValueError(f'duplicate UUID {uuid} in {dimension}')
                        seen.add(uuid)
                        hashes[dimension, position, uuid] = digest
                        if retain:
                            overworld[position]['Entities'].append(entity)
                except (IndexError, struct.error, ValueError, RecursionError) as exc:
                    raise ValueError(f'{path}: chunk {position}: invalid entity NBT: {exc}') from exc
    if not dimensions and not (world / 'level.dat').is_file():
        raise ValueError(f'{world}: no entity storage or level.dat')
    return hashes


def label(key):
    dimension, chunk, uuid = key
    return f'{dimension} chunk {chunk} UUID {uuid}'


def differences(before, after, extra_overworld=()):
    """Only the round-trip scene allows new spawns outside vanilla's chunks."""
    for key in sorted(before.keys() | after.keys()):
        if key not in before:
            if key[0] == OVERWORLD and key[2] in extra_overworld:
                continue
            change = 'added'
        elif key not in after:
            change = 'missing'
        elif before[key] != after[key]:
            change = 'changed'
        else:
            continue
        yield f'entity bytes {change} {label(key)}', before.get(key), after.get(key)


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument('world', type=Path)
    parser.add_argument('other_world', type=Path, nargs='?')
    args = parser.parse_args()
    try:
        before = scan(args.world)
        if args.other_world is None:
            for key in sorted(before):
                print(label(key), before[key])
            return 0
        after = scan(args.other_world)
    except (OSError, ValueError) as exc:
        parser.error(str(exc))
    count = 0
    for name, old, new in differences(before, after):
        print(f'{name}: {old or "-"} -> {new or "-"}')
        count += 1
    print(f'{count} differences ({len(before)} vs {len(after)} entities)')
    return 1 if count else 0


if __name__ == '__main__':
    sys.exit(main())
