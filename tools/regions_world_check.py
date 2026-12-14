#!/usr/bin/env python3
"""A scripted real-world check of region ticking, on a COPY of a world (docs/hosting.md, "Regions").

    python3 tools/regions_world_check.py check  WORLD --bots 100 --minutes 30 --out DIR
    python3 tools/regions_world_check.py make-world OUT --players 100      # a stand-in world, no real players

`check` copies WORLD (a world folder: it holds level.dat and players/), gives 100 bots the saved data of its most
recently active players (tools/world_players.py), starts Horizon's server on the copy with regions on
(127.0.0.1 only, backups and the Discord webhook off: the copy's settings are server_bench's, never the original's)
and checks, in order:

1. **The teleports of the review's table**, typed by two operator bots as a player types them (never on the
   console, whose commands take another path): overworld to another overworld region,
   overworld to a player in the End, End to another End region, End to a player in the overworld (the row that
   failed: "No entity was found"), End to a player in the overworld again from the End by `execute in`, with
   at least 40 s between a console command (the check that the player arrived, read after each teleport) and the
   next teleport.
2. **No `entity ids exhausted`, no panic, no failed region** for the whole run (`--minutes`, 30 by default), with
   the crowd walking on foot (`roam`) and saying a line a minute.
3. **A save and a restart.** `save-all flush` and `stop`; the log must not say `regions: save lost entities` or an
   error; the server starts again on the same folder and the bots stand where they were saved. The bots are in
   survival and some die, so what the saved player files say is checked in parts that a death cannot confuse
   (`report.json` has each part, and `survival` has every death with its cause):
   - the **login**: each player's login line (before any death) is within 2 blocks of the file it was cloned from
     (first run) or saved to (after the restart);
   - the **files**: every player who joined, and the offline ones (Dead0, Dead1), has a readable file with a
     dimension, a position and an inventory after each stop, and no check passes on a file that is missing;
   - the **players who lived**: dimension, position (2 blocks) and inventory are the same after the second stop as
     after the first (a player who died after the login is left out, and listed);
   - the **players who stayed offline** (Dead0, Dead1, the testers who did not come back): their files are unchanged;
   - the **entities**: from the saved entity files (tools/world_entities.py), every persistent entity's UUID saved
     before the restart is saved after it, and no UUID is saved twice in any dimension. The console's `@e` is not
     used: with regions on it sees only what the server's own game holds.
   Both stops must exit with code 0, and the restart's log must show no error or panic.

With `--more`, a third operator bot (Tester2, on a cloned overworld player's place) also types, in its own region,
and the server checks what came of it, before the stop and again after the restart (where it must have been kept):

4. **Border terrain.** A 129-block line of glass laid across two 64-block region sections, read back at every
   16 blocks.
5. **A chest** set with five diamonds in its first slot.
6. **A furnace** set with three raw iron and a coal, ticked by the region until it holds three iron ingots.
7. **A villager's trade.** A farmer summoned with one offer (an emerald for six bread), kept with its offer. The bots
   cannot open a merchant's window, so no trade is made: what is checked is that the villager and its offer are kept.
8. **A nether portal**, built of obsidian and lit with fire by the tester, who then stands in it and must be taken to
   the Nether; a typed `execute in` brings them back.

The `smp` native mod is not covered here: it needs an engine exported for it (docs/native-mods.md).

The report (`report.json` in --out) has every check's outcome and numbers: the time the bots took to hold their
chunks, MSPT, the split ticks and any landings, the problems the log showed. The exit code is 1 when a check
failed. A check that could not run (the world has no player in the End, say) fails, it is not skipped.

`make-world` builds a stand-in world for a machine without the real one: a server on a fresh world, N bots (Seed0..,
so that `check`'s own Bot0.. clones do not overwrite them) spread
over a grid (so over many regions), a few of them sent to the End and the Nether, saved and stopped. It holds no
real player's data.

Nothing here prints or stores a real player's name: the map of which bot got whose data stays in
`bot-sources.json` beside the copy (tools/world_players.py), and this tool's report names only bots.
"""

import argparse
import hashlib
import io
import json
import re
import shutil
import subprocess
import sys
import threading
import time
from pathlib import Path
from types import SimpleNamespace

try:
    from . import lab, server_bench as sb, world_entities as we, world_players as wp
except ImportError:
    import lab
    import server_bench as sb
    import world_entities as we
    import world_players as wp

OVERWORLD, NETHER, END = 'minecraft:overworld', 'minecraft:the_nether', 'minecraft:the_end'
# Seconds between one teleport and the next, the first moment the arrival is read (a console command), and how
# long it is waited for: the last read ends at least STEP - READ_AFTER - READ_FOR = 45 s before the next teleport.
STEP, READ_AFTER, READ_FOR = 120, 30, 45
# How near the target a teleported player must be: the bots walk (roam) a few dozen blocks.
NEAR = 90.0
POS = re.compile(r'has the following entity data: \[(-?[0-9.eE+-]+)d, (-?[0-9.eE+-]+)d, (-?[0-9.eE+-]+)d\]')
DIM = re.compile(r'has the following entity data: "([a-z_:]+)"')
BLOCK_DATA = re.compile(r'has the following block data: (\S+)')
ENTITY_DATA = re.compile(r'has the following entity data: (\S+)')
PASSED = re.compile(r'Test passed')


class Check:
    def __init__(self, report):
        self.report = report
        self.results = []

    def add(self, name, ok, detail=''):
        self.results.append({'check': name, 'ok': bool(ok), 'detail': detail})
        print(f'{"PASS" if ok else "FAIL"} {name}: {detail}', flush=True)
        return ok


def properties(port, view, seed):
    props = dict(sb.PROPERTIES, **{'server-port': str(port), 'level-seed': str(seed), 'view-distance': str(view),
                                  'simulation-distance': str(view), 'gamemode': 'survival', 'force-gamemode': 'false',
                                  'allow-flight': 'true'})
    return ''.join(f'{k}={v}\n' for k, v in props.items())


def prepare(directory, world, port, view, seed, regions, ops=()):
    """A server folder with the copy of `world` in it (or none: a fresh world), ready to start; returns the
    command that starts it."""
    shutil.rmtree(directory, ignore_errors=True)
    directory.mkdir(parents=True)
    (directory / 'server.properties').write_text(properties(port, view, seed))
    (directory / 'eula.txt').write_text('eula=true\n')
    if ops:
        (directory / 'ops.json').write_text(json.dumps([
            {'uuid': str(wp.offline_uuid(n)), 'name': n, 'level': 4, 'bypassesPlayerLimit': False} for n in ops]))
    if world:
        copy_seconds = sb.copy_world(world, directory / 'world')
    else:
        copy_seconds = 0.0
    args = SimpleNamespace(world=str(world) if world else None, bots_via='', anticheat=False, dab=False,
                           regions_on=regions, port=port, pumpkin=None, heap='4g')
    return sb.server_command('horizon', directory, args), copy_seconds


def start_server(command, directory, log):
    server = sb.Server(command, directory, log, env=lab.game_env(HORIZON_TRACE_MOVEMENT=1))
    server.wait_for(sb.DONE, 900)
    return server


def start_bots(args, port, name, count, behaviour, seconds, out, extra=(), first=0, join_every=0.25):
    """horizon-bots; its per-second lines are collected, its summary goes to `out`. Returns (process, lines)."""
    command = [*sb.bots_command(SimpleNamespace(bots_via='', bots_bin=args.bots_bin)), '--server', f'127.0.0.1:{port}',
               '--bots', str(count), '--name', name, '--first-index', str(first), '--behaviour', behaviour,
               '--join-every', str(join_every), '--seconds', str(int(seconds)), '--view-distance', str(args.view),
               '--seed', str(args.seed), '--stdin-stop', '--report', str(out), *map(str, extra)]
    process = subprocess.Popen(command, stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True)
    lines = []
    threading.Thread(target=lambda: lines.extend(process.stdout), daemon=True).start()
    threading.Thread(target=process.stderr.read, daemon=True).start()
    return process, lines


def stop_bots(process):
    try:
        process.stdin.write('stop\n')
        process.stdin.flush()
    except (BrokenPipeError, ValueError, OSError):
        pass
    try:
        process.wait(timeout=60)
    except subprocess.TimeoutExpired:
        process.kill()


def read_console(server, command, pattern, timeout=10):
    """Runs a console command and returns the first match of `pattern` in what the server printed for it."""
    start = server.count()
    server.console(command)
    deadline = time.time() + timeout
    while time.time() < deadline:
        for line in server.since(start):
            if m := pattern.search(line):
                return m
            if 'No entity was found' in line:
                return None
        time.sleep(0.2)
    return None


def where(server, name):
    """(dimension, (x, y, z)) of an online player, read on the console; None when not found."""
    dim = read_console(server, f'data get entity {name} Dimension', DIM)
    pos = read_console(server, f'data get entity {name} Pos', POS)
    if not dim or not pos:
        return None
    return dim.group(1), tuple(float(pos.group(i)) for i in (1, 2, 3))


def far(a, b):
    return sum((x - y) ** 2 for x, y in zip(a, b)) ** 0.5


def player_snapshot(world, names):
    """{name: record} from the saved player files of the offline players `names`: a record is the dimension, the
    position (rounded to blocks), a digest of the inventory (None when the file has no Inventory tag) and its item
    count, or {'error': ...} when the file cannot be read. A name with no file is absent."""
    out = {}
    for name in names:
        path = world / 'players' / 'data' / f'{wp.offline_uuid(name)}.dat'
        if not path.exists():
            continue
        try:
            root = wp.read_nbt(path.read_bytes())[1]
            pos, dim = wp.describe(root)
            _, inventory = wp.field(root, 'Inventory')
            digest = None
            if inventory is not None:
                buf = io.BytesIO()
                wp.write_payload(buf, 9, inventory)
                digest = hashlib.sha256(buf.getvalue()).hexdigest()[:16]
        except Exception as e:  # a damaged file is a finding, not a crash
            out[name] = {'error': f'{type(e).__name__}: {e}'}
            continue
        out[name] = {'dimension': dim, 'position': pos, 'inventory': digest,
                     'items': len(inventory[2]) if inventory is not None else None}
    return out


def unusable(record):
    """Why a player record cannot be compared (None when it can): unreadable, or no dimension, position or inventory."""
    if record is None:
        return 'no file'
    if 'error' in record:
        return record['error']
    gaps = [k for k in ('dimension', 'position', 'inventory') if record[k] is None]
    return 'no ' + ', '.join(gaps) + ' saved' if gaps else None


def missing_files(snapshot, expected):
    """{name: reason} for every expected player whose saved file is absent, unreadable or has no dimension, position
    or inventory. Empty when all are there."""
    return {n: unusable(snapshot.get(n)) for n in expected if unusable(snapshot.get(n))}


def snapshot_differences(before, after, names):
    """{player: {field: detail}} for each of `names` whose saved file differs between two snapshots: `missing` (which
    snapshot lacks it), `unreadable`, `dimension` as (before, after), `position_delta` in blocks (over 2) and
    `inventory` as (before digest, after digest). A name that cannot be compared is a difference, never a pass."""
    out = {}
    for name in names:
        a, b = before.get(name), after.get(name)
        if a is None or b is None:
            out[name] = {'missing': [w for w, r in (('before', a), ('after', b)) if r is None]}
        elif unusable(a) or unusable(b):
            out[name] = {'unreadable': unusable(a) or unusable(b)}
        else:
            found = {}
            if a['dimension'] != b['dimension']:
                found['dimension'] = (a['dimension'], b['dimension'])
            if far(a['position'], b['position']) > 2:
                found['position_delta'] = round(far(a['position'], b['position']), 2)
            if a['inventory'] != b['inventory']:
                found['inventory'] = (a['inventory'], b['inventory'])
            if found:
                out[name] = found
    return out


LOGIN = re.compile(r'\]: (\w+)\[/[^\]]*\] logged in with entity id \d+ at \(([^,]+), ([^,]+), ([^)]+)\)')
CHAT = re.compile(r'\]: System chat: (\w+) (.+)$')
NOT_A_DEATH = ('joined the game', 'left the game', 'has made the advancement', 'has completed the challenge',
               'has reached the goal')
# What a log line has when the stop or the start went wrong.
ERRORS = ('regions: save lost entities', 'ERROR', 'Horizon crashed')


def parse_logins(lines):
    """{player: (x, y, z)} where each player's first login line of `lines` puts them."""
    out = {}
    for line in lines:
        if m := LOGIN.search(line):
            out.setdefault(m.group(1), tuple(float(m.group(i)) for i in (2, 3, 4)))
    return out


def parse_deaths(lines, names):
    """The death messages of `names` in `lines`, in order: [{'player', 'cause', 'time'}]. A survival death after a
    login changes the saved file (respawn place, dropped inventory), so it is a result of its own."""
    names = set(names)
    out = []
    for line in lines:
        m = CHAT.search(line)
        if m and m.group(1) in names and not m.group(2).startswith(NOT_A_DEATH):
            out.append({'player': m.group(1), 'cause': m.group(2).strip(), 'time': line[1:9] if line.startswith('[') else None})
    return out


def login_differences(saved, logins, names):
    """{player: detail} for each of `names` that did not log in, has no usable saved record in `saved`, or logged in
    more than 2 blocks from the saved place. The login line is written before any survival death can happen."""
    out = {}
    for name in names:
        if name not in logins:
            out[name] = {'no_login': True}
        elif unusable(saved.get(name)):
            out[name] = {'unreadable_saved': unusable(saved.get(name))}
        elif (delta := far(saved[name]['position'], logins[name])) > 2:
            out[name] = {'position_delta': round(delta, 2), 'saved': saved[name]['position'],
                         'login': tuple(round(v, 1) for v in logins[name])}
    return out


def log_errors(lines):
    return [l.strip()[:160] for l in lines if any(e in l for e in ERRORS)]


def teleport_plan(sources, tester_positions):
    """The review's table as (tester, command, expected dimension, expected place) from the cloned bots'
    positions; None when the world has too few players in the End or too few far apart in the overworld."""
    bots = {n: e for n, e in sources.items() if n.startswith('Bot')}
    overworld = [n for n, e in bots.items() if e['dim'] == OVERWORLD]
    end = [n for n, e in bots.items() if e['dim'] == END]
    start0 = tester_positions['Tester0']

    def pick(pool, avoid):
        # The first player at least 400 blocks from every place in `avoid` (another region).
        for n in pool:
            if all(far(bots[n]['pos'], a) > 400 for a in avoid):
                return n
        return None
    a = pick(overworld, [start0])
    a2 = pick([n for n in overworld if n != a], [start0, bots[a]['pos']] if a else [start0])
    if a is None or a2 is None or len(end) < 4:
        return None
    return [
        ('Tester0', f'tp {a}', OVERWORLD, a),
        ('Tester0', f'tp {end[0]}', END, end[0]),
        ('Tester1', f'tp {end[1]}', END, end[1]),
        ('Tester1', f'tp {a2}', OVERWORLD, a2),
        ('Tester1', f'tp {end[2]}', END, end[2]),
        ('Tester1', 'execute in minecraft:overworld run tp Tester1 100 120 100', OVERWORLD, (100.0, 120.0, 100.0)),
    ]


def check(args):
    out = Path(args.out).resolve()
    out.mkdir(parents=True, exist_ok=True)
    if wp.in_repository(out):
        raise SystemExit(f'{out} is inside the repository: it would hold a copy of player data')
    report = {'world_copy_seconds': None}
    checks = Check(report)
    port = lab.free_port()
    directory = out / 'server'
    minutes = args.minutes
    # Nothing starts before the copy is made and the players cloned.
    command, report['world_copy_seconds'] = prepare(directory, args.world, port, args.view, args.seed, args.regions == 'on',
                                                    ops=('Tester0', 'Tester1') + (('Tester2',) if args.more else ()))
    world = directory / 'world'
    extras = [('Tester0', OVERWORLD), ('Tester1', END), ('Dead0', OVERWORLD), ('Dead1', OVERWORLD)]
    if args.more:
        extras.append(('Tester2', OVERWORLD))
    cloned = wp.assign(world, args.bots, 'Bot', extras)
    bots = [f'Bot{i}' for i in range(args.bots)]
    tester_names = ['Tester0', 'Tester1'] + (['Tester2'] if args.more else [])
    # Saved for players who never log in: they must come out of the whole check as they went in.
    offline = ['Dead0', 'Dead1']
    everyone = bots + tester_names + offline
    snap_initial = player_snapshot(world, everyone)
    report['fresh_bots'] = [n for n in bots if n not in cloned]
    gaps = missing_files(snap_initial, list(cloned))
    checks.add('every cloned player has a readable saved file (dimension, position, inventory)', not gaps,
               f'{len(cloned) - len(gaps)} of {len(cloned)}' + (f'; {dict(list(gaps.items())[:5])}' if gaps else ''))
    report['players'] = {'bots': len([n for n in cloned if n.startswith('Bot')]),
                         'dimensions': {d: sum(e['dim'] == d for e in cloned.values()) for d in {e['dim'] for e in cloned.values()}}}
    plan = teleport_plan(cloned, {n: cloned[n]['pos'] for n in ('Tester0', 'Tester1')})
    checks.add('the world has players for the review\'s teleport table', plan is not None,
               f'{report["players"]["dimensions"]}')
    log = out / 'server.log'
    server = start_server(command, directory, log)
    failed = False
    try:
        watch = minutes * 60
        crowd, crowd_lines = start_bots(args, port, 'Bot', args.bots, 'roam', watch + 900, out / 'crowd.json',
                                        ['--say-every', 1200])
        started = time.time()
        try:
            report['load_seconds'] = sb.wait_ready(crowd_lines, args.bots, args.ready_timeout, crowd)
        except RuntimeError as e:
            checks.add('every bot holds its chunks', False, str(e))
            return finish(checks, report, out, server, [crowd], directory)
        checks.add('every bot holds its chunks', True, f'{report["load_seconds"]} s after the first joined')
        run_start = time.time()

        # 1. The teleport table, typed by the testers themselves.
        if plan:
            quiet_from = time.time()
            testers = {}
            first = {'Tester0': 0, 'Tester1': 1}
            events = []
            warm = 40
            for k, (who, line, dim, target) in enumerate(plan):
                events.append((who, warm + k * STEP, line, dim, target))
            for who in ('Tester0', 'Tester1'):
                runs = [x for tag in ['--run'] for e in events if e[0] == who for x in (tag, f'{e[1] * 20}:{e[2]}')]
                testers[who] = start_bots(args, port, 'Tester', 1, 'stand', warm + len(plan) * STEP + 60, out / f'{who}.json',
                                          runs, first=first[who], join_every=1)
            t0 = time.time()
            rows = []
            for who, at, line, dim, target in events:
                time.sleep(max(0, t0 + at + READ_AFTER - time.time()))
                got = wanted = None
                ok = False
                for _ in range(READ_FOR // 5 + 1):
                    got = where(server, who)
                    wanted = bots_place(server, target) if isinstance(target, str) else target
                    ok = bool(got and wanted and got[0] == dim and far(got[1], wanted) <= NEAR)
                    if ok:
                        break
                    time.sleep(5)
                rows.append({'player': who, 'command': line if not isinstance(target, str) else f'tp <a bot in {dim}>',
                             'ok': ok, 'at': got[1] if got else None, 'dimension': got[0] if got else None})
                checks.add(f'teleport: {who} `{line if not isinstance(target, str) else "tp <bot>"}`', ok,
                           f'now in {got[0] if got else "?"}, {round(far(got[1], wanted)) if got and wanted else "?"} blocks from the target')
            report['teleports'] = rows
            for who in testers:
                stop_bots(testers[who][0])

        # 4-8. What a player builds and uses in their own region (--more).
        site = None
        if args.more:
            site = more_steps(args, port, server, checks, report, out, cloned['Tester2']['pos'])

        # 2. The run: no id exhaustion, panic or failed region.
        while time.time() - run_start < watch:
            time.sleep(30)
            if server.process.poll() is not None:
                checks.add('the server stays up', False, 'it exited')
                failed = True
                break
        report['problems'] = sb.problems(server.since(0))
        report['mspt'] = sb.tick_query(server)
        report['region_windows'] = sb.region_windows(server.since(0))
        checks.add(f'{minutes} minutes with no `entity ids exhausted`', not report['problems'].get('entity_ids_exhausted'),
                   f'{round((time.time() - run_start) / 60, 1)} minutes')
        bad = {k: v for k, v in report['problems'].items() if k != 'entity_ids_exhausted'}
        checks.add('no entity pass left lifted, panic, failed region or lost entities on a save', not bad, json.dumps(bad))

        # 3. Save, stop, start again, save again. What a player's file says is compared in separate parts, so that a
        # survival death (the bots are in survival, and a bot that dies is saved at its respawn) is a result of its
        # own and never the reason a persistence check fails: the login, the files, the players who lived, the
        # players who were offline, and the entities by UUID.
        server.console('save-all flush')
        time.sleep(15)
        stop_bots(crowd)
        stopping = server.count()
        t = time.time()
        server.stop()
        report['stop_seconds'] = round(time.time() - t, 1)
        stop_lines = server.since(stopping)
        lost = [l for l in stop_lines if 'regions: save lost entities' in l or 'ERROR' in l or 'Horizon crashed' in l]
        checks.add('a save and a stop log no lost entities and no error', not lost, '; '.join(l.strip()[:160] for l in lost[:3]))
        stops = [server.process.returncode]
        run1 = server.since(0)
        logins1, deaths1 = parse_logins(run1), parse_deaths(run1, everyone)
        snap_saved = player_snapshot(world, everyone)
        joined = bots + [n for n in tester_names if n in logins1]
        # Initial login: where the server put each player on the first login, against the file it was cloned from.
        bad = login_differences(snap_initial, logins1, [n for n in joined if n in cloned])
        report['login_differences_first_run'] = bad
        checks.add('first run: every cloned player logs in where its saved file had it (within 2 blocks)', not bad,
                   f'{len(bad)} differ' + (f': {dict(list(bad.items())[:5])}' if bad else ''))
        gaps = missing_files(snap_saved, joined + offline)
        checks.add('first run: every player who joined, and each offline player, has a readable file after the stop', not gaps,
                   f'{len(joined) + len(offline) - len(gaps)} of {len(joined) + len(offline)}' + (f'; {dict(list(gaps.items())[:5])}' if gaps else ''))
        bad = snapshot_differences(snap_initial, snap_saved, offline)
        checks.add('first run: players who never log in are unchanged (dimension, place, inventory)', not bad, json.dumps(bad))
        stats_saved = {}
        entities_saved = we.read_world(world, stats_saved)

        server = start_server(command, directory, out / 'server-restart.log')
        crowd2, lines2 = start_bots(args, port, 'Bot', args.bots, 'stand', 900, out / 'crowd2.json')
        try:
            report['reload_seconds'] = sb.wait_ready(lines2, args.bots, args.ready_timeout, crowd2)
        except RuntimeError as e:
            checks.add('after the restart every bot holds its chunks', False, str(e))
            return finish(checks, report, out, server, [crowd2], directory)
        if site:
            tester, _ = start_bots(args, port, 'Tester', 1, 'stand', 300, out / 'Tester2-restart.json', first=2, join_every=1)
            time.sleep(30)
            for name, ok, detail in kept_checks(server, site):
                checks.add(f'after the restart: {name}', ok, detail)
            stop_bots(tester)
        server.console('save-all flush')
        time.sleep(15)
        stop_bots(crowd2)
        server.stop()
        stops.append(server.process.returncode)
        run2 = server.since(0)
        logins2, deaths2 = parse_logins(run2), parse_deaths(run2, everyone)
        snap_final = player_snapshot(world, everyone)
        stats_final = {}
        entities_final = we.read_world(world, stats_final)

        report['survival'] = {'first_run': deaths1, 'after_restart': deaths2}
        checks.add('both stops exit with code 0', stops == [0, 0], f'exit codes {stops}')
        report['problems_restart'] = sb.problems(run2)
        errors = log_errors(run2)
        checks.add('the restart logs no error, panic, failed region or lost entities', not report['problems_restart'] and not errors,
                   json.dumps(report['problems_restart']) + ('; ' + '; '.join(errors[:3]) if errors else ''))
        expected_in = bots + (['Tester2'] if site else [])
        bad = login_differences(snap_saved, logins2, expected_in)
        report['login_differences_restart'] = bad
        checks.add('after the restart: every player logs in where it was saved (within 2 blocks)', not bad,
                   f'{len(bad)} differ' + (f': {dict(list(bad.items())[:5])}' if bad else ''))
        gaps = missing_files(snap_final, joined + offline)
        checks.add('after the restart: every expected player file is still there and readable', not gaps,
                   f'{len(joined) + len(offline) - len(gaps)} of {len(joined) + len(offline)}' + (f'; {dict(list(gaps.items())[:5])}' if gaps else ''))
        died = {d['player'] for d in deaths2}
        lived = [n for n in expected_in if n not in died]
        bad = snapshot_differences(snap_saved, snap_final, lived)
        report['player_snapshot_differences'] = bad
        checks.add('after the restart: every player who lived is as saved (dimension, place within 2 blocks, inventory)',
                   bool(lived) and not bad,
                   f'{len(bad)} of {len(lived)} differ ({len(died)} died after the login: report.json survival)'
                   + (f': {dict(list(bad.items())[:5])}' if bad else '') + ('' if lived else '; nobody lived to compare'))
        # What the deaths changed, with their cause, for the reader: not a check.
        report['survival']['changes_of_the_dead'] = snapshot_differences(snap_saved, snap_final, sorted(died))
        quiet = [n for n in tester_names + offline if n not in logins2]
        bad = snapshot_differences(snap_saved, snap_final, quiet)
        checks.add('after the restart: players who stayed offline keep their file unchanged', bool(quiet) and not bad,
                   f'{len(quiet)} offline, {len(bad)} differ' + (f': {dict(list(bad.items())[:5])}' if bad else ''))
        # Entities: the persistent ones of the saved entity files, by UUID, before against after the restart.
        conserved = we.conservation(entities_saved, entities_final, stats_saved, stats_final)
        report['entities'] = {'before': we.summary(entities_saved), 'after': we.summary(entities_final),
                              'conservation': conserved}
        checks.add('saved entity files are readable and hold persistent entities', not conserved['data_problems'],
                   '; '.join(conserved['data_problems']) or f'{conserved["persistent_before"]} persistent entities before')
        checks.add('no entity UUID is saved twice (any dimension, before or after the restart)',
                   not conserved['duplicates_before'] and not conserved['duplicates_after'],
                   f'{conserved["duplicates_before"]} before, {conserved["duplicates_after"]} after: '
                   f'{conserved["duplicate_examples"]}' if conserved['duplicates_before'] or conserved['duplicates_after'] else 'none')
        checks.add('every persistent entity saved before the restart is saved after it (by UUID)',
                   conserved['persistent_before'] > 0 and not conserved['lost'],
                   f'{conserved["persistent_before"]} before, {conserved["lost"]} lost {conserved["lost_kinds"] or ""}')
    except Exception as e:  # a failed check, not a crash: the report says what ran
        checks.add('the check ran to its end', False, f'{type(e).__name__}: {e}')
        failed = True
    return finish(checks, report, out, server, [], directory)


def more_site(pos):
    """Where Tester2 builds: 30 blocks above its saved place (in the air, clear of what players built), the glass line
    from x - 64 to x + 64, which crosses at least two 64-block region sections."""
    x, y, z = (int(v // 1) for v in pos)
    y = min(y + 30, 300)
    return {'x': x, 'y': y, 'z': z, 'line': [(x + dx, y, z) for dx in range(-64, 65, 16)],
            'chest': (x, y + 1, z + 2), 'furnace': (x + 2, y + 1, z + 2), 'villager': (x - 3, y + 1, z + 2),
            'frame': (x - 2, y + 1, z + 6)}


def kept_checks(server, site):
    """(name, ok, detail) for what Tester2 left: the glass line, the chest, the furnace and the villager."""
    rows = []
    missing = [p for p in site['line'] if not read_console(server, 'execute if block {} {} {} minecraft:glass'.format(*p), PASSED)]
    rows.append(('border terrain: the glass line is whole at every 16 blocks', not missing,
                 f'{len(site["line"]) - len(missing)} of {len(site["line"])} in place'))
    cx, cy, cz = site['chest']
    got = [read_console(server, f'data get block {cx} {cy} {cz} Items[{{Slot:0b}}].{key}', BLOCK_DATA) for key in ('id', 'count')]
    found = [g.group(1) if g else None for g in got]
    rows.append(('a chest keeps its five diamonds', found == ['"minecraft:diamond"', '5'], f'slot 0: {found}'))
    fx, fy, fz = site['furnace']
    got = [read_console(server, f'data get block {fx} {fy} {fz} Items[{{Slot:2b}}].{key}', BLOCK_DATA) for key in ('id', 'count')]
    found = [g.group(1) if g else None for g in got]
    rows.append(('a furnace smelted three raw iron into ingots', found == ['"minecraft:iron_ingot"', '3'], f'output slot: {found}'))
    got = read_console(server, 'data get entity @e[type=minecraft:villager,name=chk_villager,limit=1] Offers.Recipes[0].sell.id',
                       ENTITY_DATA)
    # `execute if` says "Test passed" for one match and "Test passed, count: N" for more.
    passed = read_console(server, 'execute if entity @e[type=minecraft:villager,name=chk_villager]',
                          re.compile(r'Test passed(?:, count: (\d+))?'))
    count = (passed.group(1) or '1') if passed else '0'
    rows.append(('a villager keeps its trade (one villager, selling bread)',
                 bool(got and got.group(1) == '"minecraft:bread"' and count == '1'),
                 f'offer {got.group(1) if got else None}, villagers {count}'))
    return rows


def more_steps(args, port, server, checks, report, out, pos):
    """Steps 5-9: Tester2 builds and uses things in its own region, typed as a player types them; returns the site,
    for the checks after the restart."""
    site = more_site(pos)
    x, y, z = site['x'], site['y'], site['z']
    (cx, cy, cz), (fx, fy, fz), (vx, vy, vz), (px, py, pz) = site['chest'], site['furnace'], site['villager'], site['frame']
    lines = [
        (20, 'gamemode creative'),
        (22, f'tp @s {x + 0.5} {y + 1} {z + 0.5}'),
        (30, f'fill {x - 64} {y} {z} {x + 64} {y} {z + 8} minecraft:glass'),
        (32, f'setblock {cx} {cy} {cz} minecraft:chest{{Items:[{{Slot:0b,id:"minecraft:diamond",count:5}}]}}'),
        (34, f'setblock {fx} {fy} {fz} minecraft:furnace{{Items:[{{Slot:0b,id:"minecraft:raw_iron",count:3}},'
             f'{{Slot:1b,id:"minecraft:coal",count:1}}]}}'),
        (36, f'summon minecraft:villager {vx + 0.5} {vy} {vz + 0.5} {{CustomName:"chk_villager",NoAI:1b,PersistenceRequired:1b,'
             'VillagerData:{profession:"minecraft:farmer",level:2,type:"minecraft:plains"},'
             'Offers:{Recipes:[{buy:{id:"minecraft:emerald",count:1},sell:{id:"minecraft:bread",count:6},maxUses:12}]}}'),
        # A frame four wide and five high, lit by fire on its floor (BaseFireBlock.onPlace finds the portal).
        (38, f'fill {px} {py} {pz} {px + 3} {py + 4} {pz} minecraft:obsidian'),
        (39, f'fill {px + 1} {py + 1} {pz} {px + 2} {py + 3} {pz} minecraft:air'),
        (42, f'setblock {px + 1} {py + 1} {pz} minecraft:fire'),
        (100, f'tp @s {px + 1.5} {py + 1} {pz + 0.5}'),
        (160, f'execute in minecraft:overworld run tp @s {x + 0.5} {y + 1} {z + 0.5}'),
    ]
    runs = [x for at, line in lines for x in ('--run', f'{at * 20}:{line}')]
    tester, _ = start_bots(args, port, 'Tester', 1, 'stand', 240, out / 'Tester2.json', runs, first=2, join_every=1)
    t0 = time.time()
    rows = {}
    time.sleep(max(0, t0 + 50 - time.time()))
    lit = read_console(server, f'execute if block {px + 1} {py + 1} {pz} minecraft:nether_portal', PASSED)
    rows['portal'] = checks.add('a nether portal lights from fire in its frame', lit, 'portal blocks in the frame' if lit else 'no portal')
    # Three items at ten seconds each, from the furnace's set: read at 60 s after it.
    time.sleep(max(0, t0 + 95 - time.time()))
    # A furnace cooks in game time: a server running slow (the crowd's load) has ticked fewer than 30 s by the wall
    # clock's 60. The check still wants all three ingots; it waits for them, to t0 + 150, instead of reading once.
    rows_now = kept_checks(server, site)
    for _ in range(11):
        if all(ok for name, ok, _ in rows_now if name.startswith('a furnace')) or time.time() > t0 + 150:
            break
        time.sleep(5)
        rows_now = kept_checks(server, site)
    for name, ok, detail in rows_now:
        rows[name] = checks.add(name, ok, detail)
    went = None
    for _ in range(10):
        time.sleep(max(0, t0 + 120 - time.time()))
        went = where(server, 'Tester2')
        if went and went[0] == NETHER:
            break
        time.sleep(5)
    checks.add('standing in the portal takes the player to the Nether', went and went[0] == NETHER,
               f'now in {went[0] if went else "?"}')
    time.sleep(max(0, t0 + 180 - time.time()))
    back = where(server, 'Tester2')
    checks.add('a typed `execute in minecraft:overworld run tp` brings them back', back and back[0] == OVERWORLD
               and far(back[1], (x + 0.5, y + 1, z + 0.5)) <= 3, f'now in {back[0] if back else "?"}')
    stop_bots(tester)
    report['more'] = {k: bool(v) for k, v in rows.items()}
    return site


def bots_place(server, name):
    got = where(server, name)
    return got[1] if got else None


def finish(checks, report, out, server, processes, directory):
    for p in processes:
        stop_bots(p)
    try:
        server.stop()
    except Exception:
        pass
    report['checks'] = checks.results
    report['ok'] = all(c['ok'] for c in checks.results)
    (out / 'report.json').write_text(json.dumps(report, indent=2) + '\n')
    # The copy of the world holds players' data: it does not outlive the check unless asked.
    print(f'{"ALL PASSED" if report["ok"] else "FAILED"}: {sum(c["ok"] for c in checks.results)} of {len(checks.results)} checks; {out / "report.json"}')
    return 0 if report['ok'] else 1


def make_world(args):
    """A stand-in world: N bots over a grid of cells, a few sent to the End and the Nether, saved and stopped."""
    out = Path(args.out).resolve()
    port = lab.free_port()
    directory = out / 'server'
    command, _ = prepare(directory, None, port, args.view, args.seed, args.regions == 'on')
    server = start_server(command, directory, out / 'make-world.log')
    try:
        server.console('gamerule respawn_radius 0')
        bots, lines = start_bots(args, port, 'Seed', args.players, 'scatter', args.players * 0.3 + args.settle + 300, out / 'make-world-bots.json',
                                join_every=0.3)
        time.sleep(args.players * 0.3 + args.settle)
        end, nether = max(1, args.players // 14), max(1, args.players // 30)
        moves = [(i, END, f'{(i % 7) * 40 - 120} 70 {(i % 5) * 40 - 80}') for i in range(args.players - end - nether, args.players - nether)]
        moves += [(i, NETHER, f'{(i % 7) * 40 - 60} 70 {(i % 5) * 40 - 60}') for i in range(args.players - nether, args.players)]
        # A console teleport can miss (a chunk not ready, a pull-back): send it again until the player is there.
        for attempt in range(5):
            pending = []
            for i, dim, at in moves:
                got = where(server, f'Seed{i}')
                if not got or got[0] != dim:
                    pending.append((i, dim, at))
            if not pending:
                break
            for i, dim, at in pending:
                server.console(f'execute in {dim} run tp Seed{i} {at}')
            time.sleep(15)
        # The bots leave before the save: a player is saved where the server has them, in their own level.
        stop_bots(bots)
        time.sleep(5)
        server.console('save-all flush')
        time.sleep(20)
    finally:
        server.stop()
    world = directory / 'world'
    target = Path(args.world_out).resolve() if args.world_out else out / 'world'
    if target != world:
        shutil.rmtree(target, ignore_errors=True)
        shutil.move(str(world), str(target))
    print(f'stand-in world in {target} ({len(list((target / "players" / "data").glob("*.dat")))} players saved)')
    return 0


def main():
    parser = argparse.ArgumentParser(description=__doc__.split('\n\n')[0])
    sub = parser.add_subparsers(dest='command', required=True)
    common = argparse.ArgumentParser(add_help=False)
    common.add_argument('--out', type=Path, required=True, help='where logs, the server folder and the report go (outside the repository)')
    common.add_argument('--view', type=int, default=8)
    common.add_argument('--seed', type=int, default=12345)
    common.add_argument('--regions', choices=['on', 'off'], default='on')
    common.add_argument('--bots-bin', default='', help='horizon-bots (default: beside horizon-server, HORIZON_BENCH_BIN)')
    c = sub.add_parser('check', parents=[common])
    c.add_argument('world', type=Path, help='the world folder to copy (never changed)')
    c.add_argument('--bots', type=int, default=100)
    c.add_argument('--minutes', type=int, default=30)
    c.add_argument('--ready-timeout', type=int, default=1200)
    c.add_argument('--more', action='store_true',
                   help='also steps 5-9: border terrain, a chest, a furnace, a villager trade and a nether portal')
    m = sub.add_parser('make-world', parents=[common])
    m.add_argument('--players', type=int, default=100)
    m.add_argument('--world-out', type=Path, default=None)
    m.add_argument('--settle', type=int, default=600,
                   help='seconds the bots stand in their cells before the save, so the server generates and saves '
                        'the chunks round them (a world a bench loads from disk, not generates)')
    args = parser.parse_args()
    return check(args) if args.command == 'check' else make_world(args)


if __name__ == '__main__':
    sys.exit(main())
