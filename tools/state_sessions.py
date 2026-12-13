#!/usr/bin/env python3
"""Session matrix over the shared state dump (docs/shared-state-dump.md): each session is defined
once -- a name and ordered steps of console commands interleaved with stepped ticks -- and run on
both the vanilla dedicated server (StateDumpAgent) and a state-digest Horizon dedicated server,
from fresh scratch worlds. The two per-tick dumps are diffed with tools/state_dump.py's diff, and
the matrix report names, per session, the first differing tick and field (or clean).

Built-in sessions run by default; --session-file adds sessions defined in JSON without code
changes (one session object, or a list of them). Reuses state_dump's server launcher, agent
builders, seed sync and diff; unlike `state_dump.py run`'s single fixed scene, a session may
issue commands between steps, while both servers stay frozen.

  python3 tools/state_sessions.py list
  python3 tools/state_sessions.py run --binary <horizon-client> --out OUT
      [--session NAME ...] [--session-file FILE ...] [--resources DIR] [--strict]

Exit codes: 0 every session identical, 1 some session differs, 2 a capture or definition failed.
Not a parity harness: run by hand, like tools/state_dump.py."""
import argparse
import contextlib
import io
import json
import os
import re
import subprocess
import sys
import time
from pathlib import Path

try:
    from . import lab, seed_agent, state_dump
    from . import test_rust_parity as base
except ImportError:
    import lab
    import seed_agent
    import state_dump
    import test_rust_parity as base

NAME = re.compile(r'[a-z0-9][a-z0-9-]*')
MAX_TICKS = 10_000  # per step; a session is a small deterministic scene, not a soak test

# The frozen-world preamble every built-in session starts from (the scene's in state_dump.py):
# no random ticks, no advancing time/weather, noon, the scene area forceloaded.
PREAMBLE = [
    'gamerule random_tick_speed 0',
    'gamerule advance_time false',
    'gamerule advance_weather false',
    'time set noon',
    'forceload add -16 -16 31 31',
]


def step(commands, ticks):
    return {'commands': list(commands), 'ticks': ticks}


# Built-in sessions. Fixed UUIDs are load-bearing (identity must not depend on either engine's
# counters or random draw counts); bm25-style selectors are avoided where order would matter.
BUILTIN_SESSIONS = [
    {
        'name': 'scene',
        'description': "state_dump.py's scene as a session: summoned entities, chest/hopper/"
                       'dispenser, falling sand and flowing water, then 20 stepped ticks',
        'steps': [step(state_dump.setup_commands(), 20)],
    },
    {
        'name': 'falling-and-flow',
        'description': 'falling sand and flowing water land, then more sand and a dropped '
                       'item appear mid-session',
        'steps': [
            step(PREAMBLE + [
                'setblock 6 -58 4 minecraft:sand',
                'setblock 8 -60 4 minecraft:water',
            ], 10),
            step([
                'setblock 6 -55 4 minecraft:sand',
                'summon minecraft:item 4.5 -57 0.5 {UUID:[I;909,111,222,333],'
                'Item:{id:"minecraft:diamond",count:3},Motion:[0.0d,0.0d,0.0d]}',
            ], 10),
        ],
    },
    {
        'name': 'summon-move-remove',
        'description': 'entities summoned before the session, then an item summoned, a pig '
                       'teleported and a chicken killed between steps',
        'steps': [
            step(PREAMBLE + [
                'summon minecraft:pig 0.5 -59 0.5 {UUID:[I;101,202,303,404],NoAI:1b,PersistenceRequired:1b}',
                'summon minecraft:chicken 2.5 -59 0.5 {UUID:[I;505,606,707,808],NoAI:1b,PersistenceRequired:1b}',
                'setblock 0 -60 4 minecraft:chest{Items:[{Slot:0b,id:"minecraft:diamond",count:5}]}',
            ], 5),
            step([
                'summon minecraft:item 0.5 -57 4.5 {UUID:[I;909,111,222,333],'
                'Item:{id:"minecraft:emerald",count:2},Motion:[0.0d,0.0d,0.0d]}',
                'setblock 0 -61 4 minecraft:hopper[facing=down]',
            ], 10),
            step([
                'tp @e[type=minecraft:pig] 1.5 -59 0.5',
                'kill @e[type=minecraft:chicken]',
            ], 5),
        ],
    },
]


def validate_session(raw, origin='session'):
    """One session definition as validated data, or ValueError naming the problem. A session is
    {name, description?, steps:[{commands?, ticks}]}; commands are single console lines (the
    runner talks to each server over stdin, so an embedded newline would desync its replies)."""
    if not isinstance(raw, dict):
        raise ValueError(f'{origin}: a session must be a JSON object')
    unknown = set(raw) - {'name', 'description', 'steps'}
    if unknown:
        raise ValueError(f'{origin}: unknown keys {sorted(unknown)}')
    name = raw.get('name')
    if not isinstance(name, str) or not NAME.fullmatch(name):
        raise ValueError(f'{origin}: name must match [a-z0-9][a-z0-9-]*, got {name!r}')
    if 'description' in raw and not isinstance(raw['description'], str):
        raise ValueError(f'{origin} ({name}): description must be a string')
    steps = raw.get('steps')
    if not isinstance(steps, list) or not steps:
        raise ValueError(f'{origin} ({name}): steps must be a non-empty list')
    checked = []
    for i, raw_step in enumerate(steps):
        where = f'{origin} ({name}) step {i}'
        if not isinstance(raw_step, dict):
            raise ValueError(f'{where}: a step must be a JSON object')
        unknown = set(raw_step) - {'commands', 'ticks'}
        if unknown:
            raise ValueError(f'{where}: unknown keys {sorted(unknown)}')
        ticks = raw_step.get('ticks')
        if not isinstance(ticks, int) or isinstance(ticks, bool) or not 0 <= ticks <= MAX_TICKS:
            raise ValueError(f'{where}: ticks must be an integer in [0, {MAX_TICKS}], got {ticks!r}')
        commands = raw_step.get('commands', [])
        if not isinstance(commands, list) or \
                not all(isinstance(c, str) and c.strip() and '\n' not in c and '\r' not in c for c in commands):
            raise ValueError(f'{where}: commands must be non-empty single-line strings')
        checked.append({'commands': list(commands), 'ticks': ticks})
    if not any(s['ticks'] for s in checked):
        raise ValueError(f'{origin} ({name}): at least one step must step ticks')
    return {'name': name, 'description': raw.get('description', ''), 'steps': checked}


def total_ticks(session):
    return sum(s['ticks'] for s in session['steps'])


def load_session_file(path):
    """Sessions from a JSON file: one session object, or a list of them."""
    data = json.loads(Path(path).read_text(encoding='utf-8'))
    if isinstance(data, dict):
        data = [data]
    if not isinstance(data, list) or not data:
        raise ValueError(f'{path}: expected a session object or a non-empty list of them')
    return [validate_session(raw, f'{path} session {i}') for i, raw in enumerate(data)]


def resolve_sessions(requested, file_sessions):
    """The built-in sessions plus file sessions, filtered to `requested` names when given.
    Duplicate names (a file session shadowing a built-in) and unknown requested names are errors:
    a session must be defined exactly once to mean the same thing on both servers."""
    pool = BUILTIN_SESSIONS_VALIDATED + list(file_sessions)
    seen = {}
    for session in pool:
        if session['name'] in seen:
            raise ValueError(f'session {session["name"]!r} is defined twice')
        seen[session['name']] = session
    if not requested:
        return pool
    duplicates = sorted({name for name in requested if requested.count(name) > 1})
    if duplicates:
        raise ValueError(f'session(s) requested twice {duplicates}')
    unknown = [name for name in requested if name not in seen]
    if unknown:
        raise ValueError(f'unknown session(s) {unknown}; known: {sorted(seen)}')
    return [seen[name] for name in requested]


BUILTIN_SESSIONS_VALIDATED = [validate_session(s, 'built-in session') for s in BUILTIN_SESSIONS]


def diff_report(path_a, path_b, base_a, base_b, strict=False, ticks=None):
    """state_dump.run_diff's verdict as text: (exit code, report). run_diff prints and returns
    0 (identical), 1 (differs) or 2 (no captured ticks); capturing its stdout keeps the matrix
    report in one place without forking the diff's wording. `ticks` is the session's window:
    only rebased ticks 0..ticks compare, and a dump missing one is a failed capture."""
    out = io.StringIO()
    with contextlib.redirect_stdout(out), contextlib.redirect_stderr(out):
        code = state_dump.run_diff(path_a, path_b, [], strict, base_a, base_b, window=ticks)
    return code, out.getvalue().strip()


def session_verdict(name, code, report):
    """The one-line matrix verdict for a session: clean, or its first differing tick and field."""
    if code == 0:
        return f'{name}: IDENTICAL'
    first = report.splitlines()[0] if report else 'no captured ticks'
    return f'{name}: DIFFERS ({first})' if code == 1 else f'{name}: NO CAPTURE ({first})'


# Words a rejected console command's reply carries on either engine (the sniff
# state_digest_scene.py counts as command problems). A reply marker alone only proves a line was
# processed: without this check a rejected command (a typo'd `setblok`) steps a scene that never
# ran as defined, and both sides rejecting it would read IDENTICAL.
COMMAND_ERROR_WORDS = ('Unknown', 'Expected', 'Incorrect', 'Invalid', 'Unable', 'Could not',
                       'Only one entity', 'rror')


def run_commands_checked(server, commands, label):
    """Run each command on its own so a rejection names it; an error reply fails the capture
    (SystemExit, which run_matrix reports as NO CAPTURE and moves to the next session)."""
    for command in commands:
        replies = server.run([command])
        bad = [line for line in replies if any(word in line for word in COMMAND_ERROR_WORDS)]
        if bad:
            raise SystemExit(f'{label}: session command rejected: {command!r}: {bad[0]}')


def apply_steps(server, session, first_prefix, label):
    """Run a session's steps on one frozen server: each step's commands run between ticks, a
    short settle lets the frozen tick dump the between-ticks state (state_dump.run_scene does
    the same after its setup), then the step's ticks are stepped through and confirmed reached.
    Returns the game time the first step started from (the diff's alignment base)."""
    base = server.game_time()
    current = base
    for i, one in enumerate(session['steps']):
        commands = (first_prefix if i == 0 else []) + one['commands']
        if commands:
            run_commands_checked(server, commands, label)
            time.sleep(0.3)
        if one['ticks']:
            server.step(one['ticks'])
            state_dump.wait_for_ticks(server, current, one['ticks'], label)
            current += one['ticks']
    return base


def run_session_on_vanilla(session, base_dir, agents, sync):
    """One session on vanilla's dedicated server with both agents; returns (dump path, base tick)."""
    seed_jar_option, dump_jar, jars, libraries = agents
    directory = base_dir / 'vanilla'
    state_dump.prepare_dir(directory)
    dump = (base_dir / 'vanilla.jsonl').resolve()
    classpath = os.pathsep.join([str(jars['server']), *map(str, libraries)])
    server = state_dump.Server(
        ['java', '-Xmx2G', '-Duser.timezone=UTC', '-Duser.language=en', seed_jar_option,
         f'-javaagent:{dump_jar}={dump}|{sync}', '-cp', classpath,
         'net.minecraft.server.Main', 'nogui'],
        directory, dict(os.environ))
    try:
        server.wait_for('Done (')
        server.freeze()
        return dump, apply_steps(server, session, [], 'vanilla')
    finally:
        server.stop()


def run_session_on_horizon(session, base_dir, binary, resources):
    """The same session on a state-digest Horizon dedicated server; returns (dump path, base tick).
    The randoms are synced with digest-sync ahead of the first step's commands, as in
    state_dump.run_scene."""
    directory = base_dir / 'horizon'
    state_dump.prepare_dir(directory)
    home = base_dir / 'home'
    dump = (base_dir / 'horizon.jsonl').resolve()
    env = lab.game_env(HORIZON_HOME=home / 'horizon-home', HORIZON_LAUNCHER_HOME=home / 'launcher-home',
                       XDG_DATA_HOME=home / 'xdg-data', XDG_CONFIG_HOME=home / 'xdg-config',
                       HORIZON_TEST_SEEDS='1', HORIZON_STATE_DUMP=str(dump), DISPLAY=':99')
    server = state_dump.Server([str(binary), '--resources', str(resources), '--dedicated', '--nogui'],
                               directory, env)
    prefix = [f'digest-sync {state_dump.SYNC[0]} {state_dump.SYNC[1]} {state_dump.SYNC[2]}']
    try:
        server.wait_for('Done (')
        server.freeze()
        return dump, apply_steps(server, session, prefix, 'horizon')
    finally:
        server.stop()


def run_matrix(sessions, binary, resources, out, strict=False):
    """Every session on both servers, diffed. Returns (exit code, report text): 0 all identical,
    1 some session differs, 2 some capture failed (the remaining sessions still run)."""
    out = Path(out).resolve()
    binary = Path(binary).resolve()
    resources = Path(resources).resolve()
    out.mkdir(parents=True, exist_ok=True)
    lock, jars, libraries = base.verify_artifacts()
    work = out / 'agents'
    work.mkdir(exist_ok=True)
    agents = (seed_agent.java_option(work, lock['minecraft']['java_major']),
              state_dump.dump_agent_jar(work, lock, jars, libraries), jars, libraries)
    sync = '|'.join(map(str, state_dump.SYNC))
    lines = []
    worst = 0
    for session in sessions:
        session_dir = out / session['name']
        try:
            vanilla_dump, vanilla_base = run_session_on_vanilla(session, session_dir, agents, sync)
            horizon_dump, horizon_base = run_session_on_horizon(session, session_dir, binary, resources)
            for label, dump in (('vanilla', vanilla_dump), ('horizon', horizon_dump)):
                if not dump.exists() or dump.stat().st_size == 0:
                    raise SystemExit(f'{label} wrote no dump at {dump}')
            code, report = diff_report(vanilla_dump, horizon_dump, vanilla_base, horizon_base, strict,
                                       ticks=total_ticks(session))
        except SystemExit as failure:
            code, report = 2, str(failure.code)
        except (OSError, ValueError, KeyError, TypeError) as failure:
            # a launch failure (missing java/binary) or a malformed dump is this session's
            # capture failure, not the matrix's: report it and run the remaining sessions
            code, report = 2, f'{type(failure).__name__}: {failure}'
        lines.append(f'== {session["name"]} ({total_ticks(session)} ticks) ==')
        lines.append(report)
        lines.append(session_verdict(session['name'], code, report))
        worst = max(worst, code)
    lines.append('matrix: ' + ('IDENTICAL' if worst == 0 else 'DIFFERS' if worst == 1 else 'CAPTURE FAILED'))
    return worst, '\n'.join(lines) + '\n'


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    sub = parser.add_subparsers(dest='command', required=True)
    sub.add_parser('list', help='list the built-in sessions')
    run_parser = sub.add_parser('run', help='run sessions on both servers and diff them')
    run_parser.add_argument('--binary', type=Path, required=True,
                            help='horizon-client built with --features state-digest')
    run_parser.add_argument('--resources', type=Path, default=lab.RESOURCES)
    run_parser.add_argument('--out', type=Path, default=lab.LOCAL / 'state-sessions')
    run_parser.add_argument('--session', action='append', default=[],
                            help='session name to run (repeatable; default: all built-ins)')
    run_parser.add_argument('--session-file', action='append', default=[], type=Path,
                            help='JSON session file to add (repeatable)')
    run_parser.add_argument('--strict', action='store_true', help='also compare the volatile dump fields')
    args = parser.parse_args()
    if args.command == 'list':
        for session in BUILTIN_SESSIONS_VALIDATED:
            print(f"{session['name']}: {total_ticks(session)} ticks in {len(session['steps'])} step(s)"
                  f" -- {session['description']}")
        return 0
    try:
        file_sessions = [s for path in args.session_file for s in load_session_file(path)]
        sessions = resolve_sessions(args.session, file_sessions)
    except (OSError, ValueError, json.JSONDecodeError) as error:
        print(f'session definition error: {error}', file=sys.stderr)
        return 2
    try:
        code, report = run_matrix(sessions, args.binary, args.resources, args.out, args.strict)
    except (OSError, subprocess.SubprocessError, subprocess.CalledProcessError,
            KeyError, ValueError, TypeError, SystemExit) as error:
        # Shared setup (artifacts, the agent build) failed before any session ran: a capture
        # failure (2), never 1 (reserved for completed captures that differ), and the setup
        # error goes in the report instead of a bare traceback.
        detail = error.code if isinstance(error, SystemExit) else f'{type(error).__name__}: {error}'
        code, report = 2, f'setup error: {detail}\nmatrix: CAPTURE FAILED\n'
    print(report, end='')
    out = Path(args.out).resolve()
    with contextlib.suppress(OSError):
        out.mkdir(parents=True, exist_ok=True)
        (out / 'report.txt').write_text(report, encoding='utf-8')
    return code


if __name__ == '__main__':
    sys.exit(main())
