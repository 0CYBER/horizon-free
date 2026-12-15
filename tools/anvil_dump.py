#!/usr/bin/env python3
"""Dump Minecraft NBT files (level.dat, data/*.dat, players/*.dat) and Anvil
region chunks (region/, entities/, poi/) as readable SNBT-like text.

Usage:
  anvil_dump.py FILE.dat [PATH...]
  anvil_dump.py r.0.0.mca [CX CZ] [PATH...]

PATH selects nested keys (for example `sections 3 block_states`).

Options:
  --full      print long arrays whole instead of summarising them
  --typed     suffix numbers with their NBT type (b, s, l, f, d; plain ints are TAG_Int)
  -h, --help  print this help and exit

Used to compare Horizon saves with worlds written by the vanilla server.
"""
import gzip
import io
import json
import os
import struct
import sys
import zlib

try:
    from . import modified_utf8
except ImportError:
    import modified_utf8

USAGE = __doc__


def read_string(f):
    """A TAG_String payload: two-byte length, then modified UTF-8 bytes."""
    n = struct.unpack('>H', f.read(2))[0]
    raw = f.read(n)
    if len(raw) != n:
        raise ValueError('truncated NBT string: want %d bytes, got %d' % (n, len(raw)))
    return modified_utf8.decode_mutf8(raw)


def read_tag(f, tag_id, *, strict=False):
    if tag_id == 1:
        return ('b', struct.unpack('>b', f.read(1))[0])
    if tag_id == 2:
        return ('s', struct.unpack('>h', f.read(2))[0])
    if tag_id == 3:
        return struct.unpack('>i', f.read(4))[0]
    if tag_id == 4:
        return ('l', struct.unpack('>q', f.read(8))[0])
    if tag_id == 5:
        return ('f', struct.unpack('>f', f.read(4))[0])
    if tag_id == 6:
        return ('d', struct.unpack('>d', f.read(8))[0])
    if tag_id == 7:
        n = struct.unpack('>i', f.read(4))[0]
        return ('B', list(struct.unpack(f'>{n}b', f.read(n))))
    if tag_id == 8:
        return read_string(f)
    if tag_id == 9:
        inner, n = struct.unpack('>bi', f.read(5))
        if strict and (n < 0 or not 0 <= inner <= 12 or (inner == 0 and n)):
            raise ValueError(f'invalid NBT list: type {inner}, length {n}')
        return [read_tag(f, inner, strict=strict) for _ in range(max(n, 0))]
    if tag_id == 10:
        out = {}
        while True:
            t = f.read(1)[0]
            if t == 0:
                return out
            name = read_string(f)
            if strict and name in out:
                raise ValueError(f'duplicate NBT tag {name!r}')
            out[name] = read_tag(f, t, strict=strict)
    if tag_id == 11:
        n = struct.unpack('>i', f.read(4))[0]
        return ('I', list(struct.unpack(f'>{n}i', f.read(4 * n))))
    if tag_id == 12:
        n = struct.unpack('>i', f.read(4))[0]
        return ('L', list(struct.unpack(f'>{n}q', f.read(8 * n))))
    raise ValueError(f'bad tag id {tag_id}')


def read_named(data):
    f = io.BytesIO(data)
    t = f.read(1)[0]
    n = struct.unpack('>H', f.read(2))[0]
    f.read(n)
    return read_tag(f, t)


def read_dat(path):
    with open(path, 'rb') as stream:
        raw = stream.read()
    if raw[:2] == b'\x1f\x8b':
        raw = gzip.decompress(raw)
    return read_named(raw)


def region_payloads(path, *, strict_inline=False):
    """Yield (local chunk coordinates, uncompressed bytes) before decoding NBT.

    Exact comparisons require complete, disjoint inline records. The dump tool
    also reads external streams and old files with unreliable sector counts.
    """
    with open(path, 'rb') as stream:
        data = stream.read()
    if strict_inline:
        if len(data) < 8192:
            raise ValueError(f'{path}: truncated region header')
        used = set()
    for i in range(1024):
        off = int.from_bytes(data[i * 4:i * 4 + 3], 'big')
        if not off and (not strict_inline or not data[i * 4 + 3]):
            continue
        pos = (i & 31, i >> 5)
        if strict_inline:
            count = data[i * 4 + 3]
            if off < 2 or not count or (off + count) * 4096 > len(data):
                raise ValueError(f'{path}: chunk {pos} has invalid sector extent {off}+{count}')
            sectors = range(off, off + count)
            if not used.isdisjoint(sectors):
                raise ValueError(f'{path}: chunk {pos} overlaps another record')
            used.update(sectors)
        start = off * 4096
        length = struct.unpack_from('>i', data, start)[0]
        if strict_inline and not 1 <= length <= count * 4096 - 4:
            raise ValueError(f'{path}: chunk {pos} has invalid length {length}')
        codec = data[start + 4]
        if codec & 0x80:
            if strict_inline:
                raise ValueError(f'{path}: chunk {pos} uses an external stream')
            # A chunk too large for the region: a stub here, its stream in c.X.Z.mcc beside the
            # region, named by absolute chunk coordinates.
            _, rx, rz, _ = os.path.basename(path).split('.')
            mcc = 'c.%d.%d.mcc' % (int(rx) * 32 + (i & 31), int(rz) * 32 + (i >> 5))
            with open(os.path.join(os.path.dirname(path), mcc), 'rb') as stream:
                payload = stream.read()
        else:
            payload = data[start + 5:start + 4 + length]
        codec &= 0x7F
        if strict_inline and codec in (1, 2):
            decoder = zlib.decompressobj(31 if codec == 1 else 15)
            try:
                payload = decoder.decompress(payload)
            except zlib.error as exc:
                raise ValueError(f'{path}: chunk {pos}: {exc}') from exc
            if not decoder.eof or decoder.unused_data:
                raise ValueError(f'{path}: chunk {pos} has incomplete or trailing compressed data')
        elif codec == 1:
            payload = gzip.decompress(payload)
        elif codec == 2:
            payload = zlib.decompress(payload)
        elif codec != 3:
            raise ValueError('%s: chunk (%d, %d) has unsupported compression type %d' % (
                path, i & 31, i >> 5, codec))
        yield pos, payload


def region_chunks(path):
    return {pos: read_named(payload) for pos, payload in region_payloads(path)}


def plain(v, full, typed=False):
    if isinstance(v, tuple):
        kind, val = v
        if kind in 'bsldf':
            return f'{val}{kind}' if typed else val
        if not full and len(val) > 8:
            return f'{kind}[{len(val)}: {val[:4]}...]'
        return val
    if isinstance(v, dict):
        return {k: plain(x, full, typed) for k, x in v.items()}
    if isinstance(v, list):
        return [plain(x, full, typed) for x in v]
    return v


def select(v, path):
    for p in path:
        if isinstance(v, list):
            v = v[int(p)]
        elif isinstance(v, tuple):
            v = v[1][int(p)]
        else:
            v = v[p]
    return v


def main(argv):
    if '--help' in argv or '-h' in argv:
        print(USAGE)
        return 0
    full = '--full' in argv
    typed = '--typed' in argv
    argv = [a for a in argv if a not in ('--full', '--typed')]
    if not argv:
        print(USAGE)
        return 1
    path = argv[0]
    rest = argv[1:]
    if path.endswith('.mca'):
        chunks = region_chunks(path)
        if len(rest) >= 2 and rest[0].lstrip('-').isdigit():
            cx, cz = int(rest[0]) & 31, int(rest[1]) & 31
            value = chunks[(cx, cz)]
            rest = rest[2:]
        else:
            print(json.dumps(sorted(chunks)))
            return 0
    else:
        value = read_dat(path)
    print(json.dumps(plain(select(value, rest), full, typed), indent=1))
    return 0


if __name__ == '__main__':
    sys.exit(main(sys.argv[1:]))
