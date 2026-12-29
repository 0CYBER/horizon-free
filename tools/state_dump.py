#!/usr/bin/env python3
"""Shared state dump: run one small deterministic scene on vanilla and Horizon and diff their per-tick dumps
(docs/shared-state-dump.md), or diff two dumps: `state_dump.py diff A.jsonl B.jsonl [--strict]`,
`state_dump.py run --binary <state-digest horizon-client> --out OUT [--ticks N]`. Add --dispatch to
run or diff for the ordered root/passenger comparison (docs/shared-state-dump.md). Not a parity harness:
run by hand, like tools/parity_fuzz.py."""
import argparse
import json
import os
import shutil
import subprocess
import sys
import threading
import time
import zipfile
from itertools import zip_longest
from pathlib import Path

try:
    from . import lab, seed_agent
    from . import test_rust_parity as base
except ImportError:
    import lab
    import seed_agent
    import test_rust_parity as base

# The sync both engines get before the setup (docs/parity-workflow.md, "Randoms that repeat"):
# uniquifier, entity id counter, level random seed.
SYNC = (424242, 100000, 987654321)
PROPERTIES = {
    'online-mode': 'false', 'level-seed': '424242', 'level-type': 'minecraft\\:flat', 'generate-structures': 'false',
    'gamemode': 'survival', 'difficulty': 'normal', 'view-distance': '4', 'simulation-distance': '4',
    'spawn-protection': '0', 'pause-when-empty-seconds': '-1', 'spawn-monsters': 'false', 'spawn-animals': 'false',
    'spawn-npcs': 'false', 'max-tick-time': '-1',
}
# What the diff ignores unless --strict, each with its reason (docs/shared-state-dump.md).
VOLATILE = {
    ('rand_value',): 'vanilla seeds Level.randValue from a thread-local random at level construction'
                    ' and no seed sync covers it',
    ('counters', 'next_entity'): 'the shared entity-id counter starts from a different count in each engine',
}
VOLATILE_ENTITY_FIELDS = {'id'}  # the same counter, per entity; identity is uuid+type
MISSING = object()  # absent matched entity field, distinct from every JSON value including null


def load_dump(path, base=0):
    """(dimension, tick) -> dump line; the last line wins, frozen repeats carrying the between-ticks state.
    With a base (the game time at which the scene's setup ended on that side), ticks are rebased to it:
    both the line tick and the scheduled ticks' absolute trigger ticks, which are boundary-relative state."""
    lines = {}
    # Iterate the file itself, not splitlines(): a literal U+2028 inside an NBT string is valid
    # JSON and the Java writer can emit it unescaped, but splitlines() would cut the record there.
    with Path(path).open(encoding='utf-8') as rows:
        for line in rows:
            if not line.strip():
                continue
            row = json.loads(line)
            if base:
                row['tick'] -= base
                for kind in ('block', 'fluid'):
                    for tick in row.get('scheduled_ticks', {}).get(kind, []):
                        tick['trigger_tick'] -= base
            key = row['dimension'], row['tick']
            # A frozen repeat still owns the latest state but not the dispatches. Only null
            # means frozen: an actual, empty running pass must not inherit another's events.
            if 'dispatch' in row and row['dispatch'] is None and key in lines:
                row['dispatch'] = lines[key].get('dispatch')
            lines[key] = row
    return lines


def diff_values(path, a, b, out):
    if isinstance(a, dict) and isinstance(b, dict):
        for key in sorted(set(a) | set(b)):
            if key not in a:
                out.append((path + (key,), None, b[key]))
            elif key not in b:
                out.append((path + (key,), a[key], None))
            else:
                diff_values(path + (key,), a[key], b[key], out)
    elif isinstance(a, list) and isinstance(b, list):
        if len(a) != len(b):
            out.append((path + ('#len',), len(a), len(b)))
        for i, (x, y) in enumerate(zip(a, b)):
            diff_values(path + (i,), x, y, out)
    elif a != b:
        out.append((path, a, b))


def entity_key(entity):
    return (entity.get('uuid'), entity.get('type'))


def dispatch_key(event):
    return (*entity_key(event), event.get('passenger'))


def diff_tick(a, b, strict, dispatch=False):
    """Field-level differences between two dumps of one tick, as (path, vanilla, horizon)."""
    out = []
    # Keep both identities in the first diagnostic, including a trailing insertion/deletion.
    # The state walk below is deliberately unordered; never use it to reconstruct this list.
    left, right = a.get('dispatch'), b.get('dispatch')
    if left is None or right is None:
        if left != right:
            out.append((('dispatch',), left, right))
    else:
        for index, (x, y) in enumerate(zip_longest(left, right)):
            if x is None or y is None or dispatch_key(x) != dispatch_key(y):
                out.append((('dispatch', index), x, y))
    for field in sorted(set(a) | set(b)):
        if field in ('entities', 'block_entities', 'scheduled_ticks', 'dimension', 'tick', 'dispatch'):
            continue
        if dispatch and not strict and field == 'level_random':
            continue
        if isinstance(field, str) and (field,) in VOLATILE and not strict:
            continue
        diff_values((field,), a.get(field), b.get(field), out)
    # entities, matched by uuid+type (type+pos when a dump has no uuid there)
    a_entities = list(a.get('entities', []))
    b_entities = list(b.get('entities', []))
    by_key = {}
    for entity in a_entities:
        if entity.get('uuid'):
            by_key[entity_key(entity)] = entity
    matched_a = set()
    pairs = []
    leftover_b = []
    # Reserve exact uuid+type matches first, one-to-one, before any position fallback.
    for entity in b_entities:
        if not entity.get('uuid'):
            continue
        candidate = by_key.get(entity_key(entity))
        if candidate is not None and id(candidate) not in matched_a:
            matched_a.add(id(candidate))
            pairs.append((candidate, entity))
        else:
            leftover_b.append(entity)
    leftover_b.extend(entity for entity in b_entities if not entity.get('uuid'))
    # A missing UUID on either side permits a type+position match. Pair known UUIDs
    # with anonymous entities in both directions before matching two anonymous
    # entities, which would otherwise steal the only eligible match for a known UUID.
    # Within each pass, retain input order and never pair two different known UUIDs.
    # Partition unmatched candidates once, avoiding a scan of all known UUIDs
    # for every unmatched known UUID when neither dump contains anonymous entities.
    a_by_known = {False: [], True: []}
    for entity in a_entities:
        if id(entity) not in matched_a:
            a_by_known[bool(entity.get('uuid'))].append(entity)
    for a_known, b_known in ((False, True), (True, False), (False, False)):
        candidates = a_by_known[a_known]
        if not candidates:
            continue
        remaining = []
        for entity in leftover_b:
            if bool(entity.get('uuid')) != b_known:
                remaining.append(entity)
                continue
            match = next((e for e in candidates
                          if id(e) not in matched_a
                          and e.get('type') == entity.get('type') and e.get('pos') == entity.get('pos')), None)
            if match is None:
                remaining.append(entity)
            else:
                matched_a.add(id(match))
                pairs.append((match, entity))
        leftover_b = remaining
    entity_start = len(out)
    for left, right in pairs:
        label = f"{left['type']}/{left.get('uuid') or right.get('uuid') or '?'}"
        for field in sorted(set(left) | set(right)):
            if not strict and (field == 'id' or (dispatch and field == 'random')):
                continue
            if field == 'uuid' and not (left.get('uuid') and right.get('uuid')):
                # matched by position because one side has no uuid there: identity is not in dispute
                continue
            diff_values(('entities', label, field), left.get(field, MISSING), right.get(field, MISSING), out)
    for entity in a_entities:
        if id(entity) not in matched_a:
            out.append((('entities', f"{entity['type']}/{entity.get('uuid') or '?'}",), entity, None))
    for entity in leftover_b:
        out.append((('entities', f"{entity['type']}/{entity.get('uuid') or '?'}",), None, entity))
    if dispatch and len(out) > entity_start:
        # Several entities can drift on the same tick. Name the first one in the
        # oracle's dispatch order, independent of the order of the final state rows.
        order = {}
        for event in a.get('dispatch') or []:
            order.setdefault(f"{event['type']}/{event['uuid']}", len(order))
        out[entity_start:] = sorted(out[entity_start:], key=lambda d: order.get(d[0][1], len(order)))
    # block entities, matched by pos+type
    a_be = {(tuple(be['pos']), be['type']): be for be in a.get('block_entities', [])}
    for be in b.get('block_entities', []):
        key = (tuple(be['pos']), be['type'])
        other = a_be.pop(key, None)
        label = f"{be['type']}{be['pos']}"
        if other is None:
            out.append((('block_entities', label), None, be))
        else:
            diff_values(('block_entities', label, 'data'), other.get('data'), be.get('data'), out)
    for (pos, kind), be in a_be.items():
        out.append((('block_entities', f"{kind}{list(pos)}"), be, None))
    # scheduled ticks are written in the same sort order by both agents
    for kind in ('block', 'fluid'):
        diff_values(('scheduled_ticks', kind), a.get('scheduled_ticks', {}).get(kind, []),
                    b.get('scheduled_ticks', {}).get(kind, []), out)
    return [d for d in out if strict or not is_volatile(d[0])]


def is_volatile(path):
    if path in VOLATILE:
        return True
    return len(path) >= 3 and path[0] == 'entities' and path[2] in VOLATILE_ENTITY_FIELDS


def path_text(path):
    text = ''
    previous = None
    for part in path:
        if isinstance(part, int):
            text += f'[{part}]'
        elif previous in ('entities', 'block_entities'):
            text += f'[{part}]'
        elif text:
            text += f'.{part}'
        else:
            text = str(part)
        previous = part
    return text


def path_template(path):
    # entities[minecraft:pig/<uuid>] -> entities[minecraft:pig] for grouping
    return tuple(str(p).split('/')[0] if i == 1 and path[0] == 'entities' else p for i, p in enumerate(path))


def diff_dumps(a_lines, b_lines, dimensions, strict=False, dispatch=False):
    """All differences between two loaded dumps, in tick order: (dimension, tick, path, in a, in b)."""
    diffs = []
    for dim in dimensions:
        ticks = sorted({tick for (d, tick) in a_lines if d == dim} | {tick for (d, tick) in b_lines if d == dim})
        for tick in ticks:
            a, b = a_lines.get((dim, tick)), b_lines.get((dim, tick))
            if a is None:
                diffs.append((dim, tick, ('tick',), None, b))
            elif b is None:
                diffs.append((dim, tick, ('tick',), a, None))
            else:
                diffs.extend((dim, tick, path, x, y) for path, x, y in diff_tick(a, b, strict, dispatch))
    # tick order across the selected dimensions (dimension as a deterministic tie-breaker),
    # so diffs[0] is the earliest difference overall, not the first dimension's
    return sorted(diffs, key=lambda diff: (diff[1], diff[0]))


def format_value(value):
    if value is MISSING:
        return '<missing>'
    text = json.dumps(value, sort_keys=True)
    return text if len(text) <= 200 else text[:200] + '...'


def dispatch_error(row, fixture):
    """Do not turn two missing hooks, failed summons or anonymous entities into a match."""
    events = row.get('dispatch')
    entities = row.get('entities')
    if not isinstance(events, list) or not isinstance(entities, list):
        return 'missing dispatch or entity state'
    for field, records in (('dispatch', events), ('entities', entities)):
        for i, record in enumerate(records):
            if not isinstance(record, dict) or not all(
                    isinstance(value, str) and value.strip() for value in entity_key(record)):
                return f'{field}[{i}] lacks a stable UUID/type: {record!r}'
            if field == 'dispatch' and not isinstance(record.get('passenger'), bool):
                return f'dispatch[{i}] lacks a passenger flag: {record!r}'
            if field == 'entities' and not {'pos', 'motion', 'rotation', 'health'} <= record.keys():
                return f'entities[{i}] lacks state: {record!r}'
    if len({entity['uuid'] for entity in entities}) != len(entities):
        return 'duplicate UUID in entity state'
    if fixture:
        # Validate the oracle's subjects, not an expected order. Horizon missing one or
        # dispatching it twice is a reportable difference, not a malformed capture.
        if (sorted(map(dispatch_key, events)) != sorted(DISPATCH_FIXTURE)
                or sorted(map(entity_key, entities)) != sorted(key[:2] for key in DISPATCH_FIXTURE)):
            return f'expected the mounted fixture, got dispatch={events!r}, entities={list(map(entity_key, entities))!r}'
    return None


def run_diff(path_a, path_b, dimensions, strict, base_a=0, base_b=0, window=None, dispatch=False, fixture=False):
    """Diff two dump files. `window` (the generated scenes' tick count) bounds the comparison to
    rebased ticks 0..window and requires both dumps to contain every tick in it: startup rows
    precede the scene, and a dump that ends early (a writer that died mid-scene) is a failed
    capture (exit 2), not a difference. For dispatch the stepped window is 1..window: the
    setup at 0 was frozen, and any dispatch at its game time preceded the setup."""
    a_lines, b_lines = load_dump(path_a, base_a), load_dump(path_b, base_b)
    a_dimensions = {dim for dim, _ in a_lines}
    b_dimensions = {dim for dim, _ in b_lines}
    captured = a_dimensions | b_dimensions
    if not dimensions:
        # the documented overworld default, independently of either side's contents: an
        # overworld captured only in B must still be compared (and reported missing in A)
        dimensions = (['minecraft:overworld'] if 'minecraft:overworld' in captured
                      else sorted(a_dimensions & b_dimensions))
    missing_dimensions = [dim for dim in dimensions if dim not in captured]
    if not dimensions or missing_dimensions:
        print(f'no captured ticks for dimensions {", ".join(missing_dimensions) or "(none)"} in either dump '
              f'({path_a}: {len(a_lines)} lines, {path_b}: {len(b_lines)} lines)', file=sys.stderr)
        return 2
    if window is not None:
        start = 1 if dispatch else 0
        if window < start:
            print('empty comparison window', file=sys.stderr)
            return 2
        for dim in dimensions:
            for loaded, path in ((a_lines, path_a), (b_lines, path_b)):
                missing = [t for t in range(start, window + 1) if (dim, t) not in loaded]
                if missing:
                    print(f'incomplete capture: {path} is missing {dim} tick(s) '
                          f'{missing[0]}..{missing[-1]} within the scene window {start}..{window} '
                          f'({len(missing)} of {window + 1 - start} missing)', file=sys.stderr)
                    return 2

        def keep(lines):
            return {key: row for key, row in lines.items() if key[0] in dimensions and start <= key[1] <= window}

        a_lines, b_lines = keep(a_lines), keep(b_lines)
    if dispatch:
        if not strict:
            print('Comparing ordered dispatch and state (excluding RNG streams and volatile fields)')
        for lines, path in ((a_lines, path_a), (b_lines, path_b)):
            for (dim, tick), row in lines.items():
                if dim in dimensions and (error := dispatch_error(row, fixture and lines is a_lines)):
                    print(f'incomplete capture: {path} {dim} tick={tick}: {error}', file=sys.stderr)
                    return 2
    diffs = diff_dumps(a_lines, b_lines, dimensions, strict, dispatch)
    span = f"{len(a_lines)} lines vs {len(b_lines)} lines"
    if not diffs:
        print(f'IDENTICAL ({span}, dimensions {", ".join(dimensions)})')
        return 0

    def report(label, diff):
        dim, tick, path, x, y = diff
        print(f'{label}: dimension={dim} tick={tick} '
              f'(relative to bases {base_a} and {base_b}) field={path_text(path)}')
        print(f'  in {path_a}: {format_value(x)}')
        print(f'  in {path_b}: {format_value(y)}')

    report('first difference', diffs[0])
    # Don't bury the first swapped pair behind an earlier physics or RNG difference.
    if diffs[0][2][0] != 'dispatch':
        first_dispatch = next((d for d in diffs if d[2][0] == 'dispatch'), None)
        if first_dispatch:
            report('first dispatch difference', first_dispatch)
    if dispatch and diffs[0][2][0] != 'entities':
        first_state = next((d for d in diffs if d[2][0] == 'entities'), None)
        if first_state:
            report('first entity state difference', first_state)
    groups = {}
    for dim, tick, path, x, y in diffs:
        key = (dim, path_template(path))
        groups.setdefault(key, []).append(tick)
    print(f'{len(diffs)} differences:')
    for (dim, template), ticks in sorted(groups.items(), key=lambda item: (min(item[1]), str(item[0]))):
        print(f'  {path_text(template):70} {len(ticks):5} first at {dim} tick {min(ticks)}')
    return 1


# ---- running the scene on both engines ----

PREAMBLE = [
    'gamerule random_tick_speed 0',
    'gamerule advance_time false',
    'gamerule advance_weather false',
    'time set noon',
    'forceload add -16 -16 31 31',
]


def run_setup(server, commands, *, run=None):
    """Wait for the built-in scenes' chunk after forceload, before placing anything in it."""
    if run is None:
        run = server.run
    if commands[:len(PREAMBLE)] == PREAMBLE:
        run(PREAMBLE)
        # The ticket is asynchronous. A setblock in the same batch can succeed
        # before the chunk's block and fluid tick queues are registered.
        deadline = time.monotonic() + 30
        while time.monotonic() < deadline:
            replies = server.run(['execute if loaded 0 80 0 run say STATEDUMPREADY'], timeout=30)
            if any(line.endswith('STATEDUMPREADY') for line in replies):
                break
        else:
            raise SystemExit(f'fixture chunk never loaded (see {server.log_path})')
        commands = commands[len(PREAMBLE):]
    if commands:
        run(commands)


# Join the rider *before* its vehicle, so post-tick enumeration cannot stand in for
# dispatch. The other pig makes type alone insufficient to identify either pig.
DISPATCH_FIXTURE = [
    ('00000000-0000-0000-0000-000000000001', 'minecraft:pig', True),
    ('00000000-0000-0000-0000-000000000002', 'minecraft:minecart', False),
    ('00000000-0000-0000-0000-000000000003', 'minecraft:pig', False),
]


def setup_dispatch(server):
    run_setup(server, PREAMBLE + [
        'gamerule spawn_mobs false',
        'summon minecraft:pig 2.5 80 0.5 {UUID:[I;0,0,0,1],NoAI:1b,NoGravity:1b,PersistenceRequired:1b,Tags:["rider"]}',
        'summon minecraft:minecart 0.5 80 0.5 {UUID:[I;0,0,0,2],NoGravity:1b,Tags:["vehicle"]}',
        'summon minecraft:pig 8.5 80 0.5 {UUID:[I;0,0,0,3],NoAI:1b,NoGravity:1b,PersistenceRequired:1b}',
        'ride @e[tag=rider,limit=1] mount @e[tag=vehicle,limit=1]',
    ])


def setup_commands():
    return PREAMBLE + [
        # fixed UUIDs: identity does not depend on either engine's counters or random draw counts
        'summon minecraft:pig 0.5 -59 0.5 {UUID:[I;101,202,303,404],NoAI:1b,PersistenceRequired:1b}',
        'summon minecraft:chicken 2.5 -59 0.5 {UUID:[I;505,606,707,808],NoAI:1b,PersistenceRequired:1b}',
        'summon minecraft:item 4.5 -57 0.5 {UUID:[I;909,111,222,333],Item:{id:"minecraft:diamond",count:3},Motion:[0.0d,0.0d,0.0d]}',
        'setblock 0 -60 4 minecraft:chest{Items:[{Slot:0b,id:"minecraft:diamond",count:5}]}',
        'setblock 2 -60 4 minecraft:hopper[facing=down]{Items:[{Slot:0b,id:"minecraft:cobblestone",count:64}]}',
        'setblock 4 -60 4 minecraft:dispenser[facing=east]{Items:[{Slot:0b,id:"minecraft:arrow",count:16}]}',
        'setblock 6 -58 4 minecraft:sand',
        'setblock 8 -60 4 minecraft:water',
    ]


def dump_agent_jar(work, lock, jars, libraries):
    parity = lab.ROOT / 'mods/horizon/src/test/java/dev/horizonlab/parity'
    sources = [parity / 'StateDumpAgent.java', parity / 'StateDump.java']
    classes = Path(work) / 'state-dump-agent'
    shutil.rmtree(classes, ignore_errors=True)
    classpath = str(jars['server']) + os.pathsep + os.pathsep.join(map(str, libraries))
    subprocess.run(['javac', '--release', str(lock['minecraft']['java_major']), '-proc:none',
                    '-cp', classpath, '-d', str(classes), *map(str, sources)], check=True)
    jar = Path(work) / 'state-dump-agent.jar'
    manifest = 'Manifest-Version: 1.0\r\nPremain-Class: dev.horizonlab.parity.StateDumpAgent\r\n\r\n'
    with zipfile.ZipFile(jar, 'w') as archive:
        archive.writestr(zipfile.ZipInfo('META-INF/MANIFEST.MF', seed_agent.STAMP), manifest)
        for path in sorted(classes.rglob('*.class')):
            archive.writestr(zipfile.ZipInfo(path.relative_to(classes).as_posix(), seed_agent.STAMP), path.read_bytes())
    return jar


class Server:
    """A dedicated server on stdin/stdout (the state-digest scene's, narrowed to this tool)."""

    def __init__(self, argv, cwd, env):
        self.lines = []
        self.log_path = Path(cwd) / 'server.log'
        self.log = self.log_path.open('w')
        self.process = subprocess.Popen(argv, cwd=cwd, env=env, stdin=subprocess.PIPE,
                                        stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True, bufsize=1)
        threading.Thread(target=self._read, daemon=True).start()
        self.count = 0

    def _read(self):
        for line in self.process.stdout:
            self.lines.append(line.rstrip('\n'))
            self.log.write(line)
            self.log.flush()

    def wait_for(self, text, start=0, timeout=600):
        deadline = time.time() + timeout
        while time.time() < deadline:
            if any(text in line for line in self.lines[start:]):
                return
            if self.process.poll() is not None:
                raise SystemExit('server exited:\n' + '\n'.join(self.lines[-40:]))
            time.sleep(0.02)
        raise SystemExit(f'no "{text}" in {timeout} s (see {self.log_path})')

    def run(self, commands, timeout=600):
        self.count += 1
        mark = f'STATEDUMPMARK{self.count}X'
        start = len(self.lines)
        self.process.stdin.write(''.join(c + '\n' for c in commands) + f'say {mark}\n')
        self.process.stdin.flush()
        self.wait_for(mark, start, timeout)
        return self.lines[start:]

    def run_checked(self, commands, expected, what):
        """run() plus a required reply substring: a marker after the commands only proves they
        were processed, not that (e.g.) the freeze/step was accepted."""
        replies = self.run(commands)
        if not any(expected in line for line in replies):
            raise SystemExit(f'{what}: no "{expected}" in the server replies (see {self.log_path}):\n'
                             + '\n'.join(replies))
        return replies

    def freeze_and_sync(self, *, vanilla):
        """Start the scene only once this server has acknowledged the frozen reset."""
        self.wait_for('Done (')
        # Done can precede the first world tick. Both servers must have run
        # their initial spawner countdowns before we reset the level random.
        wait_for_ticks(self, 0, 1, 'startup')
        start = len(self.lines)
        self.run_checked(['tick freeze'], 'frozen', 'tick freeze was not accepted')
        args = ' '.join(map(str, SYNC))
        if vanilla:
            # The freeze reply can precede the first idle ServerLevel.tick. The agent
            # acknowledges there, before a setup command can use any of the streams.
            self.wait_for(f'StateDumpAgent synced {args}', start, timeout=30)
        else:
            self.run_checked([f'digest-sync {args}'], 'digest-sync done', 'seed sync failed')

    def step(self, ticks):
        self.run_checked([f'tick step {ticks}'], f'Stepping {ticks} tick(s)',
                         'tick step was not accepted')

    def game_time(self):
        for line in reversed(self.run(['time query gametime'])):
            if 'time is ' in line:
                return int(line.split('time is ')[1].split()[0])
        raise SystemExit('no game time')

    def stop(self):
        if self.process.poll() is None:
            try:
                self.process.stdin.write('stop\n')
                self.process.stdin.flush()
            except OSError:
                pass  # the server exited between poll() and the write: let wait() reap it,
                # and do not mask the capture failure that brought us here
            try:
                self.process.wait(180)
            except subprocess.TimeoutExpired:
                self.process.kill()


def prepare_dir(directory):
    directory.mkdir(parents=True, exist_ok=True)
    if (directory / 'world').exists():
        # a previous world's saved state would survive into the new capture (rebasing ticks
        # does not clear it); the scene is documented to run from fresh scratch worlds
        raise SystemExit(f'{directory / "world"} already exists: reusing --out would capture a '
                         'saved world, not a fresh scene; pass a new --out')
    properties = {**PROPERTIES, 'server-ip': '127.0.0.1', 'server-port': lab.free_port()}
    (directory / 'server.properties').write_text(''.join(f'{k}={v}\n' for k, v in properties.items()))
    (directory / 'eula.txt').write_text('eula=true\n')


def wait_for_ticks(server, before, ticks, name):
    """Wait for startup or for a frozen step to finish. A deadline expiring short of the target
    is a capture failure, not a partial capture to diff."""
    deadline = time.time() + 600
    while server.game_time() < before + ticks and time.time() < deadline:
        time.sleep(0.05)
    reached = server.game_time()
    if reached < before + ticks:
        raise SystemExit(f'{name} reached tick {reached}, not {before} + {ticks}: '
                         'the requested tick window did not complete')


def run_scene(binary, resources, out, ticks, dispatch=False):
    # resolve against the invocation directory before any child starts in a server directory
    out = Path(out).resolve()
    binary = Path(binary).resolve()
    resources = Path(resources).resolve()
    out.mkdir(parents=True, exist_ok=True)
    lock, jars, libraries = base.verify_artifacts()
    work = out / 'agents'
    work.mkdir(exist_ok=True)
    seed_jar_option = seed_agent.java_option(work, lock['minecraft']['java_major'])
    dump_jar = dump_agent_jar(work, lock, jars, libraries)
    sync = '|'.join(map(str, SYNC))

    def capture(server, name):
        server.freeze_and_sync(vanilla=name == 'vanilla')
        before = server.game_time()
        if dispatch:
            setup_dispatch(server)
        else:
            run_setup(server, setup_commands())
            time.sleep(0.3)  # frozen ticks dump the post-setup state at the base tick
        server.step(ticks)
        wait_for_ticks(server, before, ticks, name)
        return before

    # vanilla, on its dedicated server with both agents (launched with an explicit classpath, not the
    # bundler jar: a -javaagent's premain runs before the bundler puts the game on the classpath, and
    # the dump agent's classes reference game types)
    vanilla_dir = out / 'vanilla'
    prepare_dir(vanilla_dir)
    vanilla_dump = (out / 'vanilla.jsonl').resolve()
    classpath = os.pathsep.join([str(jars['server']), *map(str, libraries)])
    vanilla = Server(
        ['java', '-Xmx2G', '-Duser.timezone=UTC', '-Duser.language=en', seed_jar_option,
         f'-Dhorizon.stateDump.dispatch={str(dispatch).lower()}',
         f'-javaagent:{dump_jar}={vanilla_dump}|{sync}', '-cp', classpath,
         'net.minecraft.server.Main', 'nogui'],
        vanilla_dir, lab.game_env())
    try:
        vanilla_before = capture(vanilla, 'vanilla')
    finally:
        vanilla.stop()

    # horizon, on its dedicated server with the state-digest feature's dump
    horizon_dir = out / 'horizon'
    prepare_dir(horizon_dir)
    home = out / 'home'
    horizon_dump = (out / 'horizon.jsonl').resolve()
    env = lab.game_env(HORIZON_HOME=home / 'horizon-home', HORIZON_LAUNCHER_HOME=home / 'launcher-home',
                       XDG_DATA_HOME=home / 'xdg-data', XDG_CONFIG_HOME=home / 'xdg-config',
                       HORIZON_TEST_SEEDS='1', HORIZON_STATE_DUMP=str(horizon_dump), DISPLAY=':99',
                       HORIZON_STATE_DUMP_DISPATCH=int(dispatch))
    if dispatch:
        env['HORIZON_PARALLEL_TICK'] = '0'
    horizon = Server([str(binary), '--resources', str(resources), '--dedicated', '--nogui'], horizon_dir, env)
    try:
        horizon_before = capture(horizon, 'horizon')
    finally:
        horizon.stop()
    for name, dump in (('vanilla', vanilla_dump), ('horizon', horizon_dump)):
        if not dump.exists() or dump.stat().st_size == 0:
            raise SystemExit(f'{name} wrote no dump at {dump}')
    # The frozen game time each side's setup ran at: the alignment bases for the diff. When the
    # freeze took effect differs by a tick between engines, so absolute game times are not comparable.
    return vanilla_dump, horizon_dump, vanilla_before, horizon_before


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    sub = parser.add_subparsers(dest='command', required=True)
    diff_parser = sub.add_parser('diff', help='diff two dumps')
    diff_parser.add_argument('a', type=Path)
    diff_parser.add_argument('b', type=Path)
    diff_parser.add_argument('--strict', action='store_true', help='also compare the volatile fields')
    diff_parser.add_argument('--dimension', action='append', default=[],
                             help='dimension to compare (default: the overworld)')
    diff_parser.add_argument('--base-a', type=int, default=0, help='rebase A ticks (and tick triggers) by this')
    diff_parser.add_argument('--base-b', type=int, default=0, help='rebase B ticks (and tick triggers) by this')
    run_parser = sub.add_parser('run', help='run the scene on both engines and diff')
    run_parser.add_argument('--binary', type=Path, required=True,
                            help='horizon-client built with --features horizon-client/state-digest')
    run_parser.add_argument('--resources', type=Path, default=lab.RESOURCES)
    run_parser.add_argument('--out', type=Path, default=lab.LOCAL / 'state-dump')
    run_parser.add_argument('--ticks', type=int, default=20)
    run_parser.add_argument('--strict', action='store_true')
    run_parser.add_argument('--dispatch', action='store_true', help='run the mounted entity dispatch and state scene')
    diff_parser.add_argument('--dispatch', action='store_true',
                             help='require dispatch and UUIDs; compare state except RNG streams unless --strict')
    diff_parser.add_argument('--ticks', type=int, help='require the rebased scene window through this tick')
    args = parser.parse_args()
    if args.ticks is not None and args.ticks < 1:
        parser.error('--ticks must be positive')
    if args.command == 'diff':
        return run_diff(args.a, args.b, args.dimension, args.strict, args.base_a, args.base_b,
                        window=args.ticks, dispatch=args.dispatch)
    vanilla_dump, horizon_dump, vanilla_base, horizon_base = run_scene(
        args.binary, args.resources, args.out, args.ticks, args.dispatch)
    print(f'vanilla dump: {vanilla_dump} (base tick {vanilla_base})')
    print(f'horizon dump: {horizon_dump} (base tick {horizon_base})')
    return run_diff(vanilla_dump, horizon_dump, ['minecraft:overworld'], args.strict, vanilla_base, horizon_base,
                    window=args.ticks, dispatch=args.dispatch, fixture=args.dispatch)


if __name__ == '__main__':
    sys.exit(main())
