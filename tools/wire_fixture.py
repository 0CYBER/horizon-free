"""Sealed v1 transcripts for synthetic, offline loopback fixtures only.

One line per clientbound play packet (after Login), with a zero-based index
per connection. A tick counts preceding ClientTickEnd packets, not wall time.
Each chain starts at 32 zero bytes. Integers in the chain are big endian.
Only the small, typed packets below retain field bytes. Everything else is
compared by SHA-256; diagnostics never print payloads. See also the writer
in horizon-protocol/src/fixture.rs. Never publish fixture captures.
"""
import hashlib
import itertools
import json
from pathlib import Path
import struct

try:
    from .wire_stream import Reader
except ImportError:
    from wire_stream import Reader


# Width zero denotes a VarInt. Compare encoded fields, not rounded floats
# (including distinct NaNs and signed zero). Never ignore trailing bytes.
LAYOUTS = {
    'player_position': dict(teleport=0, x=8, y=8, z=8, dx=8, dy=8, dz=8, yaw=4, pitch=4, relatives=4),
    'game_event': dict(event=1, param=4),
    'level_event': dict(event=4, pos=8, data=4, global_event=1),
    'keep_alive': dict(id=8),
    'ping': dict(id=4),
}


def fields(name, data):
    r = Reader(data)
    out = {}
    for key, width in LAYOUTS[name].items():
        start = r.pos
        if width:
            r.take(width)
        else:
            r.varint()
        out[key] = data[start:r.pos]
    if r.pos != len(data):
        raise ValueError(f'{name}: trailing bytes')
    return out


def chain(previous, packet_id, size, digest):
    # Timing is selection metadata, not part of the ordered body chain.
    return hashlib.sha256(previous + struct.pack('>iI', packet_id, size) + digest).digest()


class Stream:
    def __init__(self, conn):
        self.conn = conn
        self.count = self.size = self.tick = 0
        self.running = bytes(32)

    def packet(self, packet_id, digest, size):
        self.running = chain(self.running, packet_id, size, digest)
        entry = dict(conn=self.conn, index=self.count, tick=self.tick, id=packet_id, size=size,
                     digest=digest.hex(), hash=self.running.hex())
        self.count += 1
        self.size += size
        return entry

    def seal(self):
        return dict(conn=self.conn, packets=self.count, bytes=self.size, end_tick=self.tick,
                    hash=self.running.hex(), complete=True, dropped=0)


class Writer:
    """Called under the proxy's output lock. A failed pipe cannot finalize the file."""
    def __init__(self, out, observe=None):
        self.out = out
        self.observe = observe
        self.failed = False
        self.write({'wire': 1})

    def write(self, entry):
        self.out.write(json.dumps(entry, separators=(',', ':')) + '\n')
        self.out.flush()

    def record(self, stream, direction, name, packet_id, data):
        if direction == 'serverbound':
            if name == 'client_tick_end':
                stream.tick += 1
        elif name != 'login':
            entry = stream.packet(packet_id, hashlib.sha256(data).digest(), len(data))
            if name in LAYOUTS or name == 'respawn':
                entry['data'] = data.hex()
            self.write(entry)
            if self.observe:
                self.observe(name, entry)


def load(path, names):
    """Validate the entire capture before selecting a window, connection or mask."""
    path = Path(path)
    files = sorted(path.glob('*.jsonl')) if path.is_dir() else [path]
    streams = {}
    for file in files:
        with file.open('rb') as f:
            try:
                _read(f, names, streams)
            except (ValueError, KeyError, TypeError, struct.error) as error:
                raise ValueError(f'{file.name}: {error}') from error
    if not streams:
        raise ValueError('no sealed play connections')
    return streams


def _read(lines, names, streams):
    state, sealed, bundles = {}, set(), {}
    finished = False
    if json.loads(next(lines, b'')) != {'wire': 1}:
        raise ValueError('expected sealed wire v1 header')
    for line in lines:
        if finished:
            raise ValueError('data after final seal')
        if not line.endswith(b'\n'):
            positions = ', '.join(f'connection {c} index {s.count}' for c, s in state.items())
            raise ValueError(f'truncated record ({positions})')
        row = json.loads(line)
        if not isinstance(row, dict):
            raise ValueError('invalid record')
        if 'connections' in row:
            if not state or sealed != state.keys() or row != {'connections': len(state)}:
                raise ValueError('wrong connection count or missing seal')
            finished = True
            continue
        conn = row['conn']
        if type(conn) is not int or conn < 1 or conn in sealed:
            raise ValueError(f'invalid or already sealed connection {conn}')
        if conn not in state:
            if conn in streams:
                raise ValueError(f'duplicate connection {conn}')
            state[conn] = Stream(conn)
            streams[conn] = []
        stream = state[conn]
        where = f'connection {conn} index {stream.count}'
        if 'complete' in row:
            if row['complete'] is not True:
                raise ValueError(f'{where}: incomplete capture (dropped={row.get("dropped")})')
            if conn in bundles:
                raise ValueError(f'connection {conn} index {bundles[conn]}: unbalanced bundle')
            if type(row['end_tick']) is not int or row['end_tick'] < stream.tick:
                raise ValueError(f'{where}: decreasing end tick')
            stream.tick = row['end_tick']
            if not stream.count or row != stream.seal():
                raise ValueError(f'{where}: incomplete or incorrect seal (dropped={row.get("dropped")})')
            sealed.add(conn)
            continue
        packet_id, size, tick = row['id'], row['size'], row['tick']
        if (any(type(n) is not int for n in (packet_id, size, tick, row['index']))
                or not 0 <= packet_id < len(names) or size < 0 or tick < stream.tick):
            raise ValueError(f'{where}: invalid id, size or tick')
        name = names[packet_id]
        stream.tick = tick
        digest = bytes.fromhex(row['digest'])
        expected = stream.packet(packet_id, digest, size)
        if name in LAYOUTS or name == 'respawn':
            data = bytes.fromhex(row['data'])
            if len(data) != size or hashlib.sha256(data).digest() != digest:
                raise ValueError(f'{where}: truncated or corrupt {name}')
            expected['data'] = data.hex()
            if name in LAYOUTS:
                fields(name, data)
        if len(digest) != 32 or row != expected or name == 'login':
            raise ValueError(f'{where}: wrong index, digest or hash chain ({name})')
        if name == 'bundle_delimiter':
            if size:
                raise ValueError(f'{where}: nonempty bundle delimiter')
            if conn in bundles:
                del bundles[conn]
            else:
                bundles[conn] = row['index']
        elif conn in bundles and (name == 'start_configuration' or row['index'] - bundles[conn] > 4096):
            raise ValueError(f'connection {conn} index {bundles[conn]}: invalid bundle')
        row['name'] = name
        streams[conn].append(row)
    if not finished:
        positions = ', '.join(f'connection {c} index {s.count}' for c, s in state.items())
        raise ValueError(f'truncated capture: missing final seal ({positions})')


def compare(a, b, start=0, end=None, masks=()):
    """First difference in connection/index order. Window is [start, end)."""
    if start < 0 or (end is not None and end <= start):
        raise ValueError('invalid tick window')
    for field in masks:
        name, _, key = field.partition('.')
        if key not in LAYOUTS.get(name, {}):
            raise ValueError(f'unknown field mask: {field}')

    def window(rows):
        return (r for r in rows if start <= r['tick'] and (end is None or r['tick'] < end))

    matched = 0
    for conn in sorted(a.keys() | b.keys()):
        if conn not in a or conn not in b:
            return f'connection {conn} index 0: missing connection'
        for left, right in itertools.zip_longest(window(a[conn]), window(b[conn])):
            matched += 1
            where = f'connection {conn} index {(left or right)["index"]}'
            if left is None or right is None or left['id'] != right['id']:
                return f'{where}: {left["name"] if left else "end"} != {right["name"] if right else "end"}'
            if left['digest'] == right['digest']:
                continue
            name = left['name']
            if name not in LAYOUTS:
                return f'{where}: {name} payload differs'
            x, y = (fields(name, bytes.fromhex(row['data'])) for row in (left, right))
            for key, value in x.items():
                if value != y[key] and f'{name}.{key}' not in masks:
                    return f'{where}: {name}.{key} differs'
    if not matched:
        raise ValueError('no packets in tick window')
    return None
