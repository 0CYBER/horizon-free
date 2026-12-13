#!/usr/bin/env python3
"""Shared state dump: run one small deterministic scene on vanilla and Horizon and diff their per-tick dumps
(docs/shared-state-dump.md), or diff two dumps: `state_dump.py diff A.jsonl B.jsonl [--strict]`,
`state_dump.py run --binary <state-digest horizon-client> --out OUT [--ticks N]`. Not a parity harness:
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
            lines[(row['dimension'], row['tick'])] = row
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


def diff_tick(a, b, strict):
    """Field-level differences between two dumps of one tick, as (path, vanilla, horizon)."""
    out = []
    for field in sorted(set(a) | set(b)):
        if field in ('entities', 'block_entities', 'scheduled_ticks', 'dimension', 'tick'):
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
    # Exact uuid+type matches first, one-to-one: a uuid match already taken is not reused, and a
    # present but unmatched uuid is left unmatched rather than paired by position. Position
    # fallback runs only on what is left, so a uuid-less entity listed before its uuid twin on
    # the other side cannot steal that twin's only match.
    for entity in b_entities:
        if not entity.get('uuid'):
            continue
        candidate = by_key.get(entity_key(entity))
        if candidate is not None and id(candidate) not in matched_a:
            matched_a.add(id(candidate))
            pairs.append((candidate, entity))
        else:
            leftover_b.append(entity)
    for entity in b_entities:
        if entity.get('uuid'):
            continue
        match = next((e for e in a_entities
                      if id(e) not in matched_a and e.get('type') == entity.get('type')
                      and e.get('pos') == entity.get('pos')), None)
        if match is None:
            leftover_b.append(entity)
        else:
            matched_a.add(id(match))
            pairs.append((match, entity))
    for left, right in pairs:
        label = f"{left['type']}/{left.get('uuid') or right.get('uuid') or '?'}"
        for field in sorted(set(left) | set(right)):
            if field == 'id' and not strict:
                continue
            if field == 'uuid' and not (left.get('uuid') and right.get('uuid')):
                # matched by position because one side has no uuid there: identity is not in dispute
                continue
            diff_values(('entities', label, field), left.get(field), right.get(field), out)
    for entity in a_entities:
        if id(entity) not in matched_a:
            out.append((('entities', f"{entity['type']}/{entity.get('uuid') or '?'}",), entity, None))
    for entity in leftover_b:
        out.append((('entities', f"{entity['type']}/{entity.get('uuid') or '?'}",), None, entity))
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


def diff_dumps(a_lines, b_lines, dimensions, strict=False):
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
                diffs.extend((dim, tick, path, x, y) for path, x, y in diff_tick(a, b, strict))
    # tick order across the selected dimensions (dimension as a deterministic tie-breaker),
    # so diffs[0] is the earliest difference overall, not the first dimension's
    return sorted(diffs, key=lambda diff: (diff[1], diff[0]))


def format_value(value):
    text = json.dumps(value, sort_keys=True)
    return text if len(text) <= 200 else text[:200] + '...'


def run_diff(path_a, path_b, dimensions, strict, base_a=0, base_b=0, window=None):
    """Diff two dump files. `window` (the generated scenes' tick count) bounds the comparison to
    rebased ticks 0..window and requires both dumps to contain every tick in it: startup rows
    precede the scene, and a dump that ends early (a writer that died mid-scene) is a failed
    capture (exit 2), not a difference. The standalone `diff` passes no window and compares
    every supplied row."""
    a_lines, b_lines = load_dump(path_a, base_a), load_dump(path_b, base_b)
    if not dimensions:
        # the documented overworld default, independently of either side's contents: an
        # overworld captured only in B must still be compared (and reported missing in A)
        dimensions = ['minecraft:overworld'] if \
            any(d == 'minecraft:overworld' for d, _ in a_lines) or \
            any(d == 'minecraft:overworld' for d, _ in b_lines) else \
            sorted({d for d, _ in a_lines} & {d for d, _ in b_lines})
    if not any(d in dimensions for d, _ in a_lines) and not any(d in dimensions for d, _ in b_lines):
        print(f'no captured ticks for dimensions {", ".join(dimensions) or "(none)"} in either dump '
              f'({path_a}: {len(a_lines)} lines, {path_b}: {len(b_lines)} lines)', file=sys.stderr)
        return 2
    if window is not None:
        for dim in dimensions:
            for loaded, path in ((a_lines, path_a), (b_lines, path_b)):
                missing = [t for t in range(window + 1) if (dim, t) not in loaded]
                if missing:
                    print(f'incomplete capture: {path} is missing {dim} tick(s) '
                          f'{missing[0]}..{missing[-1]} within the scene window 0..{window} '
                          f'({len(missing)} of {window + 1} missing)', file=sys.stderr)
                    return 2
        keep = lambda lines: {key: row for key, row in lines.items()
                              if key[0] not in dimensions or 0 <= key[1] <= window}
        a_lines, b_lines = keep(a_lines), keep(b_lines)
    diffs = diff_dumps(a_lines, b_lines, dimensions, strict)
    span = f"{len(a_lines)} lines vs {len(b_lines)} lines"
    if not diffs:
        print(f'IDENTICAL ({span}, dimensions {", ".join(dimensions)})')
        return 0
    dim, tick, path, x, y = diffs[0]
    print(f'first difference: dimension={dim} tick={tick} '
          f'(relative to bases {base_a} and {base_b}) field={path_text(path)}')
    print(f'  in {path_a}: {format_value(x)}')
    print(f'  in {path_b}: {format_value(y)}')
    groups = {}
    for dim, tick, path, x, y in diffs:
        key = (dim, path_template(path))
        groups.setdefault(key, []).append(tick)
    print(f'{len(diffs)} differences:')
    for (dim, template), ticks in sorted(groups.items(), key=lambda item: (min(item[1]), str(item[0]))):
        print(f'  {path_text(template):70} {len(ticks):5} first at {dim} tick {min(ticks)}')
    return 1


# ---- running the scene on both engines ----

def setup_commands():
    return [
        'gamerule random_tick_speed 0',
        'gamerule advance_time false',
        'gamerule advance_weather false',
        'time set noon',
        'forceload add -16 -16 31 31',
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

    def freeze(self):
        self.run_checked(['tick freeze'], 'frozen', 'tick freeze was not accepted')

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
    (directory / 'server.properties').write_text(''.join(f'{k}={v}\n' for k, v in PROPERTIES.items()))
    (directory / 'eula.txt').write_text('eula=true\n')


def wait_for_ticks(server, before, ticks, name):
    """Wait until the frozen step lands the full tick window; a deadline expiring short of it
    is a capture failure, not a partial capture to diff."""
    deadline = time.time() + 600
    while server.game_time() < before + ticks and time.time() < deadline:
        time.sleep(0.05)
    reached = server.game_time()
    if reached < before + ticks:
        raise SystemExit(f'{name} reached tick {reached}, not {before} + {ticks}: '
                         'the requested tick window did not complete')


def run_scene(binary, resources, out, ticks):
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

    # vanilla, on its dedicated server with both agents (launched with an explicit classpath, not the
    # bundler jar: a -javaagent's premain runs before the bundler puts the game on the classpath, and
    # the dump agent's classes reference game types)
    vanilla_dir = out / 'vanilla'
    prepare_dir(vanilla_dir)
    vanilla_dump = (out / 'vanilla.jsonl').resolve()
    classpath = os.pathsep.join([str(jars['server']), *map(str, libraries)])
    vanilla = Server(
        ['java', '-Xmx2G', '-Duser.timezone=UTC', '-Duser.language=en', seed_jar_option,
         f'-javaagent:{dump_jar}={vanilla_dump}|{sync}', '-cp', classpath,
         'net.minecraft.server.Main', 'nogui'],
        vanilla_dir, dict(os.environ))
    try:
        vanilla.wait_for('Done (')
        vanilla.freeze()  # after Done, with the frozen reply checked: a freeze sent at spawn
        vanilla_before = vanilla.game_time()
        vanilla.run(setup_commands())
        time.sleep(0.3)  # frozen ticks dump the post-setup state at the base tick
        vanilla.step(ticks)
        wait_for_ticks(vanilla, vanilla_before, ticks, 'vanilla')
    finally:
        vanilla.stop()

    # horizon, on its dedicated server with the state-digest feature's dump
    horizon_dir = out / 'horizon'
    prepare_dir(horizon_dir)
    home = out / 'home'
    horizon_dump = (out / 'horizon.jsonl').resolve()
    env = lab.game_env(HORIZON_HOME=home / 'horizon-home', HORIZON_LAUNCHER_HOME=home / 'launcher-home',
                       XDG_DATA_HOME=home / 'xdg-data', XDG_CONFIG_HOME=home / 'xdg-config',
                       HORIZON_TEST_SEEDS='1', HORIZON_STATE_DUMP=str(horizon_dump), DISPLAY=':99')
    horizon = Server([str(binary), '--resources', str(resources), '--dedicated', '--nogui'], horizon_dir, env)
    try:
        horizon.wait_for('Done (')
        horizon.freeze()
        horizon_before = horizon.game_time()
        horizon.run([f'digest-sync {SYNC[0]} {SYNC[1]} {SYNC[2]}'] + setup_commands())
        time.sleep(0.3)
        horizon.step(ticks)
        wait_for_ticks(horizon, horizon_before, ticks, 'horizon')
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
    run_parser.add_argument('--binary', type=Path, required=True, help='horizon-client built with --features state-digest')
    run_parser.add_argument('--resources', type=Path, default=lab.RESOURCES)
    run_parser.add_argument('--out', type=Path, default=lab.LOCAL / 'state-dump')
    run_parser.add_argument('--ticks', type=int, default=20)
    run_parser.add_argument('--strict', action='store_true')
    args = parser.parse_args()
    if args.command == 'diff':
        return run_diff(args.a, args.b, args.dimension, args.strict, args.base_a, args.base_b)
    vanilla_dump, horizon_dump, vanilla_base, horizon_base = run_scene(
        args.binary, args.resources, args.out, args.ticks)
    print(f'vanilla dump: {vanilla_dump} (base tick {vanilla_base})')
    print(f'horizon dump: {horizon_dump} (base tick {horizon_base})')
    return run_diff(vanilla_dump, horizon_dump, [], args.strict, vanilla_base, horizon_base,
                    window=args.ticks)


if __name__ == '__main__':
    sys.exit(main())
