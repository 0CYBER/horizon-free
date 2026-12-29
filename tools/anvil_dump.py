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


# horizon_core::nbt::Limits::saved, per document or chunk. Allow space on disk
# for a gzip wrapper and stored blocks around incompressible bytes.
MAX_BYTES = 32 << 20
MAX_NODES = 1 << 22
MAX_DEPTH = 512


def read_payload(stream, codec=None, *, size=None):
    """Read one bounded stream. A .dat can be gzip or raw, a region specifies its codec."""
    stored_limit = MAX_BYTES + (64 << 10)
    if size is not None and not 0 <= size <= stored_limit:
        raise ValueError(f'invalid NBT stream length {size}')
    raw = stream.read(stored_limit + 1 if size is None else size)
    if len(raw) > stored_limit:
        raise ValueError(f'NBT stream exceeds {stored_limit} stored bytes')
    if size is not None and len(raw) != size:
        raise ValueError('truncated NBT stream')
    if codec is None:
        codec = 1 if raw.startswith(b'\x1f\x8b') else 3
    if codec in (1, 2):
        decoder = zlib.decompressobj(31 if codec == 1 else 15)
        try:
            raw = decoder.decompress(raw, MAX_BYTES + 1)
        except zlib.error as exc:
            raise ValueError(f'invalid compressed NBT: {exc}') from exc
        if len(raw) > MAX_BYTES:
            raise ValueError(f'NBT exceeds {MAX_BYTES} decoded bytes')
        if not decoder.eof or decoder.unused_data:
            raise ValueError('incomplete or trailing compressed data')
    elif codec != 3:
        raise ValueError(f'unsupported compression type {codec}')
    elif len(raw) > MAX_BYTES:
        raise ValueError(f'NBT exceeds {MAX_BYTES} decoded bytes')
    return raw


def _take(f, n):
    if not 0 <= n <= MAX_BYTES:
        raise ValueError(f'invalid NBT length {n}')
    data = f.read(n)
    if len(data) != n:
        raise ValueError(f'truncated NBT: want {n} bytes, got {len(data)}')
    return data


def read_string(f, *, schematic=False):
    """A TAG_String payload: two-byte length, then modified UTF-8 bytes."""
    n = struct.unpack('>H', _take(f, 2))[0]
    raw = _take(f, n)
    return decode_schematic_string(raw) if schematic else modified_utf8.decode_mutf8(raw)


def decode_schematic_string(raw):
    """Older schematic writers (e.g. WorldEdit's JNBT) used ordinary UTF-8."""
    try:
        return modified_utf8.decode_mutf8(raw)
    except ValueError:
        return raw.decode('utf-8')


# Python struct format and the suffix used by the typed dump.
SCALARS = {1: ('>b', 'b'), 2: ('>h', 's'), 3: ('>i', ''), 4: ('>q', 'l'),
           5: ('>f', 'f'), 6: ('>d', 'd')}
ARRAYS = {7: ('>b', 'B'), 11: ('>i', 'I'), 12: ('>q', 'L')}


class _Reader:
    def __init__(self, stream, strict, schematic):
        self.stream = stream
        self.strict = strict
        self.schematic = schematic
        self.remaining = MAX_NODES

    def payload(self, kind, depth=0):
        self.remaining -= 1
        if self.remaining < 0:
            raise ValueError(f'NBT exceeds {MAX_NODES} tags')
        if kind in (9, 10) and depth >= MAX_DEPTH:
            raise ValueError(f'NBT exceeds {MAX_DEPTH} nested containers')
        f = self.stream
        if kind in SCALARS:
            fmt, suffix = SCALARS[kind]
            value = struct.unpack(fmt, _take(f, struct.calcsize(fmt)))[0]
            return value if self.schematic or not suffix else (suffix, value)
        if kind in ARRAYS:
            fmt, suffix = ARRAYS[kind]
            count = struct.unpack('>i', _take(f, 4))[0]
            raw = _take(f, count * struct.calcsize(fmt))
            if self.schematic and kind == 7:
                return raw
            values = [value for value, in struct.iter_unpack(fmt, raw)]
            return values if self.schematic else (suffix, values)
        if kind == 8:
            return read_string(f, schematic=self.schematic)
        if kind == 9:
            inner, count = struct.unpack('>bi', _take(f, 5))
            if self.strict and (count < 0 or not 0 <= inner <= 12 or (inner == 0 and count)):
                raise ValueError(f'invalid NBT list: type {inner}, length {count}')
            if count > self.remaining:
                raise ValueError(f'NBT exceeds {MAX_NODES} tags')
            items = []
            for _ in range(count):
                items.append(self.payload(inner, depth + 1))
            return items
        if kind == 10:
            out = {}
            while inner := _take(f, 1)[0]:
                name = read_string(f, schematic=self.schematic)
                if self.strict and name in out:
                    raise ValueError(f'duplicate NBT tag {name!r}')
                out[name] = self.payload(inner, depth + 1)
            return out
        raise ValueError(f'bad tag id {kind}')


def read_tag(f, tag_id, *, strict=False):
    """Read one typed payload from an enclosing NBT stream."""
    return _Reader(f, strict, schematic=False).payload(tag_id)


def read_named(data, *, schematic=False):
    """Read exactly one named tag. Sponge schematics use plain scalars and raw byte arrays."""
    if len(data) > MAX_BYTES:
        raise ValueError(f'NBT exceeds {MAX_BYTES} decoded bytes')
    f = io.BytesIO(data)
    kind = _take(f, 1)[0]
    if schematic and kind != 10:
        raise ValueError('NBT root is not a compound')
    read_string(f, schematic=schematic)
    value = _Reader(f, strict=True, schematic=schematic).payload(kind)
    if f.read(1):
        raise ValueError('trailing bytes after NBT root')
    return value


def read_dat(path):
    with open(path, 'rb') as stream:
        try:
            return read_named(read_payload(stream))
        except ValueError as exc:
            raise ValueError(f'{path}: {exc}') from exc


def region_locations(data, *, chunk=None):
    """Yield the local coordinates, offset and count for occupied location slots."""
    indices = range(1024) if chunk is None else (chunk[0] + 32 * chunk[1],)
    for i in indices:
        location = i * 4
        off = int.from_bytes(data[location:location + 3], 'big')
        count = int.from_bytes(data[location + 3:location + 4], 'big')
        if off or count:
            yield (i & 31, i >> 5), off, count


def region_payloads(path, *, strict_inline=False, chunk=None, require_complete_locations=False):
    """Yield (local chunk coordinates, uncompressed bytes) before decoding NBT.

    Exact comparisons require complete, disjoint inline records. The dump tool
    also reads external streams and old files with unreliable sector counts.
    A census can require both halves of each occupied location (offset and
    sector count) without disallowing external streams.
    """
    with open(path, 'rb') as stream:
        size = os.fstat(stream.fileno()).st_size
        if strict_inline and size < 8192:
            raise ValueError(f'{path}: truncated region header')
        used = set()
        for pos, off, count in region_locations(stream.read(4096), chunk=chunk):
            if require_complete_locations and (not off or not count):
                raise ValueError(f'{path}: chunk {pos} has incomplete location {off}+{count}')
            if not off and not strict_inline:
                continue
            if off < 2 or (strict_inline and (not count or (off + count) * 4096 > size)):
                raise ValueError(f'{path}: chunk {pos} has invalid sector extent {off}+{count}')
            if strict_inline:
                sectors = range(off, off + count)
                if not used.isdisjoint(sectors):
                    raise ValueError(f'{path}: chunk {pos} overlaps another record')
                used.update(sectors)
            stream.seek(off * 4096)
            try:
                length, codec = struct.unpack('>iB', _take(stream, 5))
                if length < 1 or (strict_inline and length > count * 4096 - 4):
                    raise ValueError(f'invalid length {length}')
                if codec & 0x80:
                    if strict_inline:
                        raise ValueError('uses an external stream')
                    # The stub points to c.X.Z.mcc beside the region, in absolute chunk coordinates.
                    _, rx, rz, _ = os.path.basename(path).split('.')
                    mcc = 'c.%d.%d.mcc' % (int(rx) * 32 + pos[0], int(rz) * 32 + pos[1])
                    with open(os.path.join(os.path.dirname(path), mcc), 'rb') as sidecar:
                        payload = read_payload(sidecar, codec & 0x7F)
                else:
                    payload = read_payload(stream, codec, size=length - 1)
            except ValueError as exc:
                raise ValueError(f'{path}: chunk {pos}: {exc}') from exc
            yield pos, payload


def region_chunks(path, *, chunk=None):
    chunks = {}
    for pos, payload in region_payloads(path, chunk=chunk):
        try:
            chunks[pos] = read_named(payload)
        except ValueError as exc:
            raise ValueError(f'{path}: chunk {pos}: {exc}') from exc
    return chunks


def plain(v, full, typed=False):
    if isinstance(v, tuple):
        kind, val = v
        if kind in 'bsldf':
            return f'{val}{kind}' if typed else val
        if not full and len(val) > 8:
            return f'{kind}[{len(val)}: {val[:4]}...]'
        return val
    if isinstance(v, dict):
        out = {}
        for k, x in v.items():
            out[k] = plain(x, full, typed)
        return out
    if isinstance(v, list):
        items = []
        for x in v:
            items.append(plain(x, full, typed))
        return items
    return v


def select(v, path, *, typed=False):
    for p in path:
        if isinstance(v, list):
            v = v[int(p)]
        elif isinstance(v, tuple):
            kind, val = v
            v = val[int(p)]
            # A selected byte/long array element has the scalar type of its array.
            if typed and kind in ('B', 'L'):
                v = (kind.lower(), v)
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
        if len(rest) >= 2 and rest[0].lstrip('-').isdigit():
            chunk = int(rest[0]) & 31, int(rest[1]) & 31
            value = region_chunks(path, chunk=chunk)[chunk]
            rest = rest[2:]
        else:
            with open(path, 'rb') as stream:
                locations = region_locations(stream.read(4096))
            print(json.dumps(sorted(pos for pos, off, _ in locations if off)))
            return 0
    else:
        value = read_dat(path)
    json.dump(plain(select(value, rest, typed=typed), full, typed), sys.stdout, indent=1)
    print()
    return 0


if __name__ == '__main__':
    try:
        sys.exit(main(sys.argv[1:]))
    except (OSError, ValueError, LookupError, TypeError) as exc:
        sys.exit(f'anvil_dump: {exc}')
