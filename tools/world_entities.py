#!/usr/bin/env python3
"""The entities a world folder has saved, read from its entity region files (`entities/r.X.Z.mca`), and whether a
restart of the server lost any of them.

    python3 tools/world_entities.py count WORLD [--json OUT]
    python3 tools/world_entities.py compare BEFORE.json AFTER.json
    python3 tools/world_entities.py restart SERVER_DIR --out DIR [--bots 100] [--minutes 6]

`count` reads every dimension's entity files and prints how many entities each has, by kind, and how many of them
are persistent: everything but what vanilla removes by itself (dropped items, experience orbs, projectiles, falling
blocks, primed TNT, clouds) and mobs that despawn far from players (`Mob.removeWhenFarAway`: monsters, water
creatures, bats, phantoms...) unless they are named or `PersistenceRequired`. With `--json` it writes them by UUID.

`compare` says which persistent entities of BEFORE are missing from AFTER (by UUID), by kind, and which UUIDs either
saves twice. It fails when nothing could be followed (no persistent entity in BEFORE, none without a UUID) rather than
pass on no data; `restart` also fails on an error or panic in the restart's log and on a stop that does not exit 0.

`restart` is the measurement for a server folder another tool left (tools/regions_world_check.py's `--out`/server):
it reads the saved entities, starts the server on the folder again (its own settings: port, regions, autosave) with N
bots standing where they were saved, saves (`save-all flush`) after `--minutes`, stops, reads them again and compares.
Entities the console's `@e` would count are not used: with regions on it sees only what the server's own game holds.
"""

import argparse
import collections
import io
import json
import struct
import sys
import time
import zlib
from pathlib import Path
from types import SimpleNamespace

try:
    from . import lab, server_bench as sb, world_players as wp
except ImportError:
    import lab
    import server_bench as sb
    import world_players as wp

# What vanilla removes by itself, whatever the save says.
TRANSIENT = {
    'item', 'experience_orb', 'arrow', 'spectral_arrow', 'trident', 'snowball', 'egg', 'ender_pearl',
    'eye_of_ender', 'potion', 'splash_potion', 'lingering_potion', 'experience_bottle', 'fireball',
    'small_fireball', 'dragon_fireball', 'wither_skull', 'shulker_bullet', 'llama_spit', 'firework_rocket',
    'falling_block', 'tnt', 'area_effect_cloud', 'lightning_bolt', 'fishing_bobber', 'wind_charge',
    'breeze_wind_charge', 'evoker_fangs', 'marker', 'ominous_item_spawner',
}
# Mobs that despawn far from players (`removeWhenFarAway` true) unless named or PersistenceRequired.
DESPAWNS = {
    'zombie', 'husk', 'drowned', 'zombie_villager', 'skeleton', 'stray', 'bogged', 'wither_skeleton', 'creeper',
    'spider', 'cave_spider', 'enderman', 'endermite', 'silverfish', 'slime', 'magma_cube', 'witch', 'phantom',
    'pillager', 'vindicator', 'evoker', 'illusioner', 'ravager', 'vex', 'guardian', 'blaze', 'ghast', 'hoglin',
    'zoglin', 'piglin', 'piglin_brute', 'zombified_piglin', 'breeze', 'creaking', 'bat', 'squid', 'glow_squid',
    'cod', 'salmon', 'tropical_fish', 'pufferfish', 'dolphin', 'wandering_trader', 'trader_llama', 'parched',
    'camel_husk', 'axolotl', 'nautilus', 'zombie_nautilus',
}
DIMENSIONS = {'minecraft:overworld': '', 'minecraft:the_nether': 'DIM-1', 'minecraft:the_end': 'DIM1'}


def chunks(path, stats=None):
    """Each chunk's NBT root (a compound) in the region file at `path`. A chunk kept in a file of its own (`.mcc`) is
    not read: `stats['external_chunks']` counts them, so that a reader can tell that something was left out."""
    data = path.read_bytes()
    for i in range(1024):
        offset, sectors = struct.unpack('>I', data[i * 4:i * 4 + 4])[0] >> 8, data[i * 4 + 3]
        if offset == 0 or sectors == 0:
            continue
        start = offset * 4096
        length = struct.unpack('>I', data[start:start + 4])[0]
        kind = data[start + 4]
        body = data[start + 5:start + 4 + length]
        if kind & 0x80:
            # Stored in a file of its own beside the region (`c.X.Z.mcc`).
            if stats is not None:
                stats['external_chunks'] = stats.get('external_chunks', 0) + 1
            continue
        if kind == 1:
            import gzip
            raw = gzip.decompress(body)
        elif kind == 2:
            raw = zlib.decompress(body)
        elif kind == 3:
            raw = body
        else:
            raise ValueError(f'{path}: chunk compression {kind} is not read here')
        f = io.BytesIO(raw)
        if f.read(1)[0] != 10:
            continue
        f.read(struct.unpack('>H', f.read(2))[0])
        yield wp.read_payload(f, 10)


def string(payload):
    return payload[2:].decode('utf-8', 'replace')


def entity_facts(tag):
    """(kind, uuid, persistent) of one saved entity compound; its passengers are read too, by the caller."""
    kind = uuid = None
    named = required = False
    for t, name, payload in tag[1]:
        if name == b'id':
            kind = string(payload).removeprefix('minecraft:')
        elif name == b'UUID' and t == 11:
            uuid = '-'.join(f'{v & 0xffffffff:08x}' for v in struct.unpack('>4i', payload[4:20]))
        elif name == b'CustomName':
            named = True
        elif name in (b'PersistenceRequired', b'FromBucket', b'Tame', b'tame'):
            required |= payload != b'\x00'
        elif name in (b'Owner', b'owner', b'leash', b'Leash'):
            required = True
    persistent = kind not in TRANSIENT and (kind not in DESPAWNS or named or required)
    return kind, uuid, persistent


def walk(tag, out):
    kind, uuid, persistent = entity_facts(tag)
    out.append({'kind': kind, 'uuid': uuid, 'persistent': persistent})
    _, passengers = wp.field(tag, 'Passengers')
    if passengers:
        for p in passengers[2]:
            walk(p, out)


def read_world(world, stats=None):
    """{dimension: [entity facts]} of a world folder. `stats`, when given, gets `files` (entity region files read) and
    `external_chunks` (chunks not read), so that an empty result can be told from a world with no entity files."""
    world = Path(world)
    if stats is not None:
        stats.update(files=0, external_chunks=0)
    found = {}
    for dim, folder in DIMENSIONS.items():
        base = world / 'dimensions' / dim.replace(':', '/')
        if not base.is_dir():
            base = world / folder  # Legacy worlds use the root, DIM-1 and DIM1.
        entities = []
        for path in sorted((base / 'entities').glob('r.*.mca')):
            if stats is not None:
                stats['files'] += 1
            for root in chunks(path, stats):
                _, listed = wp.field(root, 'Entities')
                for tag in (listed[2] if listed else []):
                    walk(tag, entities)
        found[dim] = entities
    return found


def summary(found):
    out = {}
    for dim, entities in found.items():
        kinds = collections.Counter(e['kind'] for e in entities)
        out[dim] = {'entities': len(entities), 'persistent': sum(e['persistent'] for e in entities),
                    'kinds': dict(kinds.most_common())}
    return out


def compare(before, after):
    """{dimension: {'lost': n, 'lost_kinds': {...}, 'kept': n}} of the persistent entities of `before`."""
    out = {}
    for dim, entities in before.items():
        there = {e['uuid'] for e in after.get(dim, [])}
        # One that moved to another level is not lost.
        everywhere = {e['uuid'] for d in after.values() for e in d}
        persistent = [e for e in entities if e['persistent'] and e['uuid']]
        lost = [e for e in persistent if e['uuid'] not in everywhere]
        out[dim] = {'persistent_before': len(persistent), 'kept_here': sum(e['uuid'] in there for e in persistent),
                    'lost': len(lost), 'lost_kinds': dict(collections.Counter(e['kind'] for e in lost)),
                    'lost_uuids': [e['uuid'] for e in lost[:50]],
                    # A persistent entity with no UUID cannot be followed: it is counted, never skipped silently.
                    'no_uuid': sum(e['persistent'] and not e['uuid'] for e in entities)}
    return out


def duplicates(found):
    """{uuid: [{'dimension', 'kind'}, ...]} for each UUID that one snapshot saves more than once (in one dimension
    or in two)."""
    seen = collections.defaultdict(list)
    for dim, entities in found.items():
        for e in entities:
            if e['uuid']:
                seen[e['uuid']].append({'dimension': dim, 'kind': e['kind']})
    return {u: where for u, where in seen.items() if len(where) > 1}


def conservation(before, after, before_stats=None, after_stats=None):
    """Whether the persistent entities saved in `before` are all saved in `after`, by UUID, with the reasons a
    comparison cannot be trusted (`data_problems`: no entity files, chunks left unread, no persistent entity to
    follow, entities with no UUID) kept apart from what it found (`lost`, `duplicates_*`). Nothing is a pass
    when there was nothing to compare."""
    compared = compare(before, after)
    persistent = sum(c['persistent_before'] for c in compared.values())
    data = []
    for label, stats in (('before', before_stats), ('after', after_stats)):
        if stats is not None and not stats.get('files'):
            data.append(f'no entity region file {label} the restart')
        if stats is not None and stats.get('external_chunks'):
            data.append(f'{stats["external_chunks"]} entity chunks {label} the restart are in .mcc files and were not read')
    if not persistent:
        data.append('no persistent entity was saved before the restart: nothing to follow')
    no_uuid = sum(c['no_uuid'] for c in compared.values())
    if no_uuid:
        data.append(f'{no_uuid} persistent entities have no UUID before the restart')
    missing_after = sum(e['persistent'] and not e['uuid'] for entries in after.values() for e in entries)
    if missing_after:
        data.append(f'{missing_after} persistent entities have no UUID after the restart')
    dup_before, dup_after = duplicates(before), duplicates(after)
    return {'data_problems': data, 'persistent_before': persistent,
            'lost': sum(c['lost'] for c in compared.values()),
            'lost_kinds': dict(sum((collections.Counter(c['lost_kinds']) for c in compared.values()), collections.Counter())),
            'duplicates_before': len(dup_before), 'duplicates_after': len(dup_after),
            'duplicate_examples': {u: dup_before.get(u) or dup_after.get(u) for u in list({**dup_before, **dup_after})[:5]},
            'compare': compared}


def restart(args):
    directory = Path(args.server_dir).resolve()
    out = Path(args.out).resolve()
    out.mkdir(parents=True, exist_ok=True)
    world = directory / 'world'
    stats_before, stats_after = {}, {}
    before = read_world(world, stats_before)
    (out / 'entities-before.json').write_text(json.dumps(before))
    if not (directory / 'server.toml').exists() or not (world / 'level.dat').exists():
        raise SystemExit(f'{directory} is not a server folder another run left (no server.toml or world/level.dat)')
    # The folder as the earlier run left it: its server.toml (port, regions, autosave) is kept.
    command = [sb.BIN / f'horizon-server{sb.EXE}', '--dir', directory, 'run']
    props = dict(line.split('=', 1) for line in (directory / 'server.properties').read_text().splitlines()
                 if '=' in line and not line.startswith('#'))
    port = int(props.get('server-port', '25565'))
    server = sb.Server(command, directory, out / 'restart.log')
    server.wait_for(sb.DONE, 900)
    bots = sb.bots_command(SimpleNamespace(bots_via='', bots_bin=args.bots_bin))
    import subprocess
    import threading
    crowd = subprocess.Popen([*bots, '--server', f'127.0.0.1:{port}', '--bots', str(args.bots), '--name', 'Bot',
                              '--behaviour', 'stand', '--join-every', '0.25',
                              # The server's own view distance: a bot that asks for more waits for chunks never sent.
                              '--view-distance', props.get('view-distance', '10'), '--seconds', str(args.minutes * 60 + 900),
                              '--stdin-stop', '--report', str(out / 'restart-bots.json')],
                             stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.DEVNULL, text=True,
                             env=lab.game_env())
    lines = []
    threading.Thread(target=lambda: lines.extend(crowd.stdout), daemon=True).start()
    try:
        ready = sb.wait_ready(lines, args.bots, 1200, crowd)
        time.sleep(args.minutes * 60)
        server.console('save-all flush')
        time.sleep(15)
    finally:
        try:
            crowd.stdin.write('stop\n')
            crowd.stdin.flush()
            crowd.wait(timeout=60)
        except Exception:
            crowd.kill()
        server.stop()
    after = read_world(world, stats_after)
    (out / 'entities-after.json').write_text(json.dumps(after))
    result = conservation(before, after, stats_before, stats_after)
    errors = [l.strip()[:160] for l in server.since(0)
              if 'ERROR' in l or 'regions: save lost entities' in l or 'Horizon crashed' in l]
    report = {'ready_seconds': ready, 'before': summary(before), 'after': summary(after), 'conservation': result,
              'problems': sb.problems(server.since(0)), 'errors': errors, 'exit_code': server.process.returncode}
    (out / 'restart-entities.json').write_text(json.dumps(report, indent=2) + '\n')
    for dim, c in result['compare'].items():
        print(f'{dim}: {c["persistent_before"]} persistent before, {c["lost"]} lost {c["lost_kinds"] or ""}')
    failed = [*result['data_problems'], *([f'{result["lost"]} persistent entities lost'] if result['lost'] else []),
              *([f'{result["duplicates_before"]} + {result["duplicates_after"]} UUIDs saved twice'] if
                result['duplicates_before'] or result['duplicates_after'] else []),
              *(['the restart logged problems or errors'] if report['problems'] or errors else []),
              *([f'the server exited with {report["exit_code"]}'] if report['exit_code'] != 0 else [])]
    print(f'{"NOTHING LOST" if not failed else "FAILED: " + "; ".join(failed)}; {out / "restart-entities.json"}')
    return 0 if not failed else 1


def main():
    parser = argparse.ArgumentParser(description=__doc__.split('\n\n')[0])
    sub = parser.add_subparsers(dest='command', required=True)
    c = sub.add_parser('count')
    c.add_argument('world', type=Path)
    c.add_argument('--json', type=Path)
    m = sub.add_parser('compare')
    m.add_argument('before', type=Path)
    m.add_argument('after', type=Path)
    r = sub.add_parser('restart')
    r.add_argument('server_dir', type=Path)
    r.add_argument('--out', type=Path, required=True)
    r.add_argument('--bots', type=int, default=100)
    r.add_argument('--minutes', type=int, default=6)
    r.add_argument('--bots-bin', default='')
    args = parser.parse_args()
    if args.command == 'count':
        found = read_world(args.world)
        if args.json:
            args.json.write_text(json.dumps(found))
        print(json.dumps(summary(found), indent=2))
        return 0
    if args.command == 'compare':
        result = conservation(json.loads(args.before.read_text()), json.loads(args.after.read_text()))
        print(json.dumps(result, indent=2))
        return 0 if not (result['data_problems'] or result['lost'] or result['duplicates_before'] or result['duplicates_after']) else 1
    return restart(args)


if __name__ == '__main__':
    sys.exit(main())
