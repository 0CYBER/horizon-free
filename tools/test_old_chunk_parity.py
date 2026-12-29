#!/usr/bin/env python3
"""Compare which saved chunks count as made by an older version, so that new land blends with them.

One region file holds a chunk for each case: `DataVersion`s on both sides of the cutoff, and records with
missing, mistyped or extra fields. Vanilla's IOWorker and Horizon's SaveDir each read the file.
"""
import shutil
import struct
import zlib

try:
    from . import lab, oracle_harness as harness
except ImportError:
    import lab
    import oracle_harness as harness

COMPOUND = 10
INT = 3
LONG = 4


def field(kind, name, payload):
    return struct.pack('>bH', kind, len(name)) + name.encode() + payload


def version(number):
    return field(INT, 'DataVersion', struct.pack('>i', number))


BLENDING = field(COMPOUND, 'blending_data', field(INT, 'min_section', struct.pack('>i', -4)) + b'\0')
CASES = [
    *(version(number) for number in (0, 2860, 3465, 4996, 4997, 5023, 5121, 5122, 5123)),
    b'',
    field(LONG, 'DataVersion', struct.pack('>q', 5122)),
    version(5122) + BLENDING,
    BLENDING + version(5122),
    version(5122) + field(INT, 'blending_data', struct.pack('>i', 1)),
]


def make_region(build):
    """Chunk (i, 0) of the region holds case i. The rest of the row both sides report is not saved."""
    root = build / 'dimension'
    shutil.rmtree(root, ignore_errors=True)
    (root / 'region').mkdir(parents=True)
    locations, sectors = b'', b''
    for index, fields in enumerate(CASES):
        data = zlib.compress(b'\x0a\0\0' + fields + b'\0')
        locations += struct.pack('>I', (2 + index) << 8 | 1)
        sectors += (struct.pack('>IB', len(data) + 1, 2) + data).ljust(4096, b'\0')
    (root / 'region/r.0.0.mca').write_bytes(locations.ljust(8192, b'\0') + sectors)
    return root, len(CASES)


if __name__ == '__main__':
    harness.differential(
        'old-chunk-parity', 'VanillaOldChunkOracle', 'old_chunk_probe', make_region,
        'IOWorker.isOldChunk for saved chunks on both sides of the DataVersion cutoff, with and without '
        'blending_data, with mistyped fields, and for chunks that are not saved.',
        sources=[lab.ROOT / 'crates/horizon-client/src/save.rs'], expected_lines=32)
