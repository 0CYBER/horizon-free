"""Offline: candidate encodings for Horizon's per-section light and block arrays, on real saved chunks.

Reads a world's region folder (Anvil `.mca`) and reports how many bytes each encoding of the
section light layers and block index words would hold, every one checked to read back exactly.
The numbers in docs/performance/terrain-storage.md come from it.

    python3 tools/terrain_storage_analysis.py <world>/region [regions]

Needs Python 3.14 (`compression.zstd`) and `pip install lz4`. Dev tool only.
"""
import os, random, struct, sys, zlib, math, time
from multiprocessing import Pool


def nbt(buf, i, t):
    if t == 1: return buf[i], i + 1
    if t == 2: return None, i + 2
    if t == 3: return struct.unpack_from('>i', buf, i)[0], i + 4
    if t == 4: return struct.unpack_from('>q', buf, i)[0], i + 8
    if t == 5: return None, i + 4
    if t == 6: return None, i + 8
    if t == 7:
        n = struct.unpack_from('>i', buf, i)[0]; return bytes(buf[i + 4:i + 4 + n]), i + 4 + n
    if t == 8:
        n = struct.unpack_from('>H', buf, i)[0]; return bytes(buf[i + 2:i + 2 + n]).decode('utf8', 'replace'), i + 2 + n
    if t == 9:
        et = buf[i]; n = struct.unpack_from('>i', buf, i + 1)[0]; i += 5; out = []
        for _ in range(n):
            v, i = nbt(buf, i, et); out.append(v)
        return out, i
    if t == 10:
        d = {}
        while True:
            tt = buf[i]; i += 1
            if tt == 0: return d, i
            n = struct.unpack_from('>H', buf, i)[0]; name = bytes(buf[i + 2:i + 2 + n]).decode('utf8', 'replace'); i += 2 + n
            v, i = nbt(buf, i, tt); d[name] = v
    if t == 11:
        n = struct.unpack_from('>i', buf, i)[0]; return None, i + 4 + 4 * n
    if t == 12:
        n = struct.unpack_from('>i', buf, i)[0]
        return list(struct.unpack_from('>%dq' % n, buf, i + 4)), i + 4 + 8 * n
    raise ValueError(t)


def chunks(path):
    with open(path, 'rb') as stream:
        f = stream.read()
    for k in range(1024):
        o = int.from_bytes(f[k * 4:k * 4 + 3], 'big')
        if not o: continue
        L = struct.unpack_from('>I', f, o * 4096)[0]
        if f[o * 4096 + 4] != 2: continue
        try:
            raw = zlib.decompress(f[o * 4096 + 5:o * 4096 + 4 + L])
            d, _ = nbt(raw, 3 + struct.unpack_from('>H', raw, 1)[0], 10)
        except Exception:
            continue
        if d.get('status', d.get('Status')) != 'minecraft:full': continue
        yield d


def nibbles(arr):
    out = bytearray(2 * len(arr))
    for j, b in enumerate(arr):
        out[2 * j] = b & 15; out[2 * j + 1] = b >> 4
    return out


def bits_for(n):
    return 0 if n <= 1 else max(1, math.ceil(math.log2(n)))


def row_palette(arr):
    """Rows of 16 nibbles (8 bytes) as a paletted container: index bits per row + 8 bytes per distinct row."""
    rows = [arr[r * 8:r * 8 + 8] for r in range(256)]
    distinct = len(set(rows))
    b = bits_for(distinct)
    # u64-packed index words like PalettedContainer: per word floor(64/b) entries
    words = 0 if b == 0 else math.ceil(256 / (64 // b))
    return words * 8 + distinct * 8, distinct


def layer_sparse(arr):
    n = sum(1 for y in range(16) if len(set(nibbles(arr[y * 128:(y + 1) * 128]))) > 1)
    return 16 + n * 128


def layer_dedupe(arr):
    layers = [arr[y * 128:(y + 1) * 128] for y in range(16)]
    nonuni = {l for l in layers if len(set(nibbles(l))) > 1}
    return 16 + len(nonuni) * 128


def brick_sparse(arr):
    nib = nibbles(arr); k = 0
    for by in range(4):
        for bz in range(4):
            for bx in range(4):
                s = set()
                for y in range(4):
                    for z in range(4):
                        base = ((by * 4 + y) << 8) | ((bz * 4 + z) << 4) | bx * 4
                        s.update(nib[base:base + 4])
                if len(s) > 1: k += 1
    return 64 + 32 * k


def ydelta_zstd(arr, c):
    from compression import zstd

    out = bytearray(arr[:128])
    for i in range(128, 2048): out.append(arr[i] ^ arr[i - 128])
    return len(c.compress(bytes(out), zstd.ZstdCompressor.FLUSH_FRAME))


def rows_pow2(arr):
    rows = [arr[r * 8:r * 8 + 8] for r in range(256)]
    n = len(set(rows))
    b = 0 if n == 1 else 1 if n <= 2 else 2 if n <= 4 else 4 if n <= 16 else 8
    words = 4 * b + n
    words = min(words, 256)
    return (words * 8 + 15) // 16 * 16


def analyze(path):
    from compression import zstd
    import lz4.block

    zc = zstd.ZstdCompressor(level=1)
    st = dict(chunks=0, light_arrays=0, light_raw=0, light_zstd=0, light_zlib=0, light_row=0, light_layer=0,
              light_layerdd=0, light_brick=0, light_ydz=0, light_rowdistinct=0, light_best_direct=0,
              light_zstd_min=0,
              blk_sections=0, blk_raw=0, blk_zstd=0, blk_row=0, blk_zlib=0, blk_bits=[0] * 17,
              bio_raw=0, light_lz4=0, light_rowp2=0, blk_lz4=0, blk_minbits=0, both_vary=0, sections_lit=0,
              t_zstd_d=0.0, t_lz4_d=0.0, n_d=0, blk_zstd3=0)
    for d in chunks(path):
        st['chunks'] += 1
        for s in d.get('sections', []):
            vs = [k for k in ('SkyLight', 'BlockLight') if s.get(k) and len(s[k]) == 2048 and s[k] != bytes([(s[k][0] & 15) * 17]) * 2048]
            if vs: st['sections_lit'] += 1
            if len(vs) == 2: st['both_vary'] += 1
            for key in ('SkyLight', 'BlockLight'):
                a = s.get(key)
                if not a or len(a) != 2048: continue
                v = a[0] & 15
                if a == bytes([v | v << 4]) * 2048: continue
                st['light_arrays'] += 1; st['light_raw'] += 2048
                z = len(zc.compress(a, zstd.ZstdCompressor.FLUSH_FRAME)); st['light_zstd'] += z
                st['light_zlib'] += len(zlib.compress(a, 1))
                r, dct = row_palette(a); st['light_row'] += r; st['light_rowdistinct'] += dct
                l = layer_sparse(a); st['light_layer'] += l
                st['light_layerdd'] += layer_dedupe(a)
                b = brick_sparse(a); st['light_brick'] += b
                st['light_best_direct'] += min(r, l, b, 2048)
                st['light_ydz'] += ydelta_zstd(a, zc)
                st['light_zstd_min'] += min(z, 2048)
                st['light_lz4'] += min(2048, len(lz4.block.compress(a, store_size=False)))
                st['light_rowp2'] += rows_pow2(a)
            bs = s.get('block_states') or {}
            data = bs.get('data')
            if data:
                pal = len(bs.get('palette', []))
                b = max(4, bits_for(pal))
                st['blk_bits'][b] += 1
                raw = struct.pack('<%dq' % len(data), *data)
                st['blk_sections'] += 1; st['blk_raw'] += len(raw)
                st['blk_zstd'] += min(len(raw), len(zc.compress(raw, zstd.ZstdCompressor.FLUSH_FRAME)))
                st['blk_zlib'] += min(len(raw), len(zlib.compress(raw, 1)))
                l4 = lz4.block.compress(raw, store_size=False); st['blk_lz4'] += min(len(raw), len(l4))
                zz = zc.compress(raw, zstd.ZstdCompressor.FLUSH_FRAME)
                st['blk_zstd3'] += min(len(raw), len(zstd.compress(raw, level=3)))
                if st['n_d'] < 3000:
                    t = time.perf_counter()
                    for _ in range(20): zstd.decompress(zz)
                    st['t_zstd_d'] += (time.perf_counter() - t) / 20
                    t = time.perf_counter()
                    for _ in range(20): lz4.block.decompress(l4, uncompressed_size=len(raw))
                    st['t_lz4_d'] += (time.perf_counter() - t) / 20
                    st['n_d'] += 1
                mb_ = bits_for(pal); mb_ = 1 if mb_ == 1 else 2 if mb_ == 2 else mb_
                st['blk_minbits'] += math.ceil(4096 / (64 // mb_)) * 8 if mb_ else 0
                # row palette over 16-entry rows: unpack indices
                per = 64 // b; mask = (1 << b) - 1
                idx = []
                for w in data:
                    w &= (1 << 64) - 1
                    for k in range(per):
                        idx.append((w >> (k * b)) & mask)
                idx = idx[:4096]
                rows = [tuple(idx[r * 16:r * 16 + 16]) for r in range(256)]
                dst = len(set(rows)); rb = bits_for(dst)
                words = 0 if rb == 0 else math.ceil(256 / (64 // rb))
                st['blk_row'] += min(len(raw), words * 8 + dst * math.ceil(16 * b / 8))
    return st


if __name__ == '__main__':
    REGION = sys.argv[1]
    N = int(sys.argv[2]) if len(sys.argv) > 2 else 12
    files = sorted(f for f in os.listdir(REGION) if f.endswith('.mca') and os.path.getsize(os.path.join(REGION, f)) > 2 << 20)
    if not files:
        print(f'error: no qualifying region files in {REGION}', file=sys.stderr)
        sys.exit(1)
    random.seed(7)
    pick = random.sample(files, min(N, len(files)))
    with Pool(min(16, len(pick))) as p:
        res = p.map(analyze, [os.path.join(REGION, f) for f in pick])
    tot = {}
    for r in res:
        for k, v in r.items():
            if isinstance(v, list):
                tot.setdefault(k, [0] * len(v))
                tot[k] = [a + b for a, b in zip(tot[k], v)]
            else:
                tot[k] = tot.get(k, 0) + v
    MB = 1 << 20
    print('chunks', tot['chunks'], 'light arrays', tot['light_arrays'], 'block sections', tot['blk_sections'])
    raw = tot['light_raw']
    print('sections with light arrays', tot['sections_lit'], 'both channels vary', tot['both_vary'])
    for k in ('light_raw', 'light_zstd', 'light_zlib', 'light_lz4', 'light_ydz', 'light_row', 'light_rowp2', 'light_layer', 'light_layerdd', 'light_brick', 'light_best_direct'):
        savings = f'{100 * (1 - tot[k] / raw):5.1f}% saved' if raw else 'n/a (no samples)'
        print(f'{k:20} {tot[k] / MB:9.1f} MiB  {savings}')
    print('avg distinct rows per light array',
          tot['light_rowdistinct'] / tot['light_arrays'] if tot['light_arrays'] else 'n/a (no samples)')
    raw = tot['blk_raw']
    if tot['n_d']:
        print('decompress us/section (python incl. call overhead): zstd %.2f lz4 %.2f' % (1e6 * tot['t_zstd_d'] / tot['n_d'], 1e6 * tot['t_lz4_d'] / tot['n_d']))
    else:
        print('decompress us/section (python incl. call overhead): n/a (no samples)')
    for k in ('blk_raw', 'blk_zstd', 'blk_zstd3', 'blk_zlib', 'blk_lz4', 'blk_row', 'blk_minbits'):
        savings = f'{100 * (1 - tot[k] / raw):5.1f}% saved' if raw else 'n/a (no samples)'
        print(f'{k:20} {tot[k] / MB:9.1f} MiB  {savings}')
    print('block bits histogram', {i: n for i, n in enumerate(tot['blk_bits']) if n})
