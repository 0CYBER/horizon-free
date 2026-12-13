#!/usr/bin/env python3
"""RNG tape: record a vanilla session's random draws as a tape, replay the tape into Horizon, and
name the first divergent draw (docs/rng-tape.md).

The tape is derived from a vanilla shared-state dump (tools/state_dump.py): each tick's segment
for a source holds the generator state at both tick ends and the number of primitive LCG steps
between them, which fixes every draw value in between (a legacy draw is its step's 48-bit state
shifted). `derive DUMP --base N --out TAPE` writes a tape; `check TAPE DUMP --base N` verifies a
Horizon dump against one offline; `run --binary B --out OUT` records the tape from vanilla, then
replays it into a state-digest Horizon dedicated server (`rng-tape-load`, while frozen after the
setup) and reports the replay result and the state diff. Not a parity harness: run by hand, like
tools/state_dump.py.
"""
import argparse
import json
import os
import sys
import time
from pathlib import Path

try:
    from . import lab, seed_agent
    from . import state_dump
    from . import test_rust_parity as base
except ImportError:
    import lab
    import seed_agent
    import state_dump
    import test_rust_parity as base

# java.util.Random's LCG (LegacyRandom): each next(bits) call steps the 48-bit state once.
MULTIPLIER = 0x5DEECE66D
MASK = (1 << 48) - 1
LEVEL_SOURCE = 'level'


def lcg_steps(frm, to, cap):
    """Primitive steps from state `frm` to state `to`, or None if not reached within `cap`."""
    state = frm
    for steps in range(cap + 1):
        if state == to:
            return steps
        state = (state * MULTIPLIER + 11) & MASK
    return None


def advance(state, steps):
    for _ in range(steps):
        state = (state * MULTIPLIER + 11) & MASK
    return state


def sources_of(row):
    """(source, entity type or None, dumped random) for the level and every entity with a UUID."""
    yield LEVEL_SOURCE, None, row.get('level_random')
    for entity in row.get('entities', []):
        if entity.get('uuid'):
            yield f"entity:{entity['uuid']}", entity.get('type'), entity.get('random')


def legacy_state(random):
    """The dumped legacy state {state, cached_gaussian_bits} of a random, or None if not legacy."""
    if isinstance(random, dict) and 'state' in random:
        return {'state': random['state'], 'cached_gaussian_bits': random.get('cached_gaussian_bits')}
    return None


def derive(dump_path, base_tick, max_steps, dimensions=None, allow_unsupported=False):
    """Tape lines derived from a vanilla dump: per-dimension headers, then segments sorted by
    (tick, source). A segment whose end state is unreachable from its start within `max_steps`
    steps is a reseed the tape cannot count (`reseeded`, steps null); it still resyncs replay to
    its end state. Non-legacy randoms (dumped as {"impl": ...}) cannot be taped and abort the
    derivation unless `allow_unsupported`, which records them in the header instead."""
    lines = state_dump.load_dump(dump_path, base_tick)
    if dimensions:
        dims = dimensions
    elif any(d == 'minecraft:overworld' for d, _ in lines):
        # the scene dimension, as in the state dump diff's default; the other dimensions' levels
        # tick in the dump but are not the session being taped
        dims = ['minecraft:overworld']
    else:
        dims = sorted({d for d, _ in lines})
    if len(dims) > 1:
        raise SystemExit(f'one dimension per tape, got {dims}: pass a single --dimension')
    out = []
    for dim in dims:
        ticks = sorted(t for (d, t) in lines if d == dim)
        if not ticks:
            continue
        segments = []
        unsupported = []
        previous = {}
        for tick in ticks:
            current = {}
            for source, kind, random in sources_of(lines[(dim, tick)]):
                state = legacy_state(random)
                if state is None:
                    impl = random.get('impl', '?') if isinstance(random, dict) else '?'
                    unsupported.append({'source': source, 'tick': tick, 'impl': impl})
                    continue
                if source not in previous:
                    segment = {'from': None, 'steps': None, 'to': state}
                else:
                    steps = lcg_steps(previous[source]['state'], state['state'], max_steps)
                    segment = {'from': previous[source], 'steps': steps, 'to': state}
                    if steps is None:
                        segment['reseeded'] = True
                segment.update({'dimension': dim, 'source': source, 'tick': tick, 'type': 'segment', 'version': 1})
                if kind:
                    segment['entity_type'] = kind
                segments.append(segment)
                current[source] = state
            previous = current
        if unsupported and not allow_unsupported:
            detail = '; '.join(f"{u['source']} at tick {u['tick']} ({u['impl']})" for u in unsupported[:8])
            raise SystemExit(f'cannot tape non-legacy randoms in {dump_path} (dimension {dim}): {detail}; '
                             'pass --allow-unsupported to tape the rest and record them in the header')
        segments.sort(key=lambda s: (s['tick'], s['source']))
        header = {'base_tick': base_tick, 'dimension': dim, 'sources': sorted({s['source'] for s in segments}),
                  'type': 'header', 'version': 1}
        if unsupported:
            header['unsupported'] = unsupported
        out.append(header)
        out.extend(segments)
    return out


def write_tape(lines, path):
    Path(path).write_text(''.join(json.dumps(line, sort_keys=True) + '\n' for line in lines), encoding='utf-8')
    reseeded = [l for l in lines if l.get('reseeded')]
    total = sum(l['steps'] or 0 for l in lines if l.get('type') == 'segment')
    print(f'tape: {path} ({len(lines)} lines, {sum(1 for l in lines if l.get("type") == "segment")} segments, '
          f'{total} primitive draws, {len(reseeded)} reseeded segment(s))')
    if reseeded:
        named = ', '.join(f"{l['source']} tick {l['tick']}" for l in reseeded[:8])
        print(f'  reseeded (uncounted, resync-only): {named}', file=sys.stderr)


def load_tape(path):
    """(dimension, {(tick, source): segment}) of a tape file; one dimension per tape, as the
    replay enforces."""
    segments = {}
    dimension = None
    with Path(path).open(encoding='utf-8') as lines:
        rows = [json.loads(line) for line in lines if line.strip()]
    for row in rows:
        if row.get('version') != 1:
            raise SystemExit(f'{path}: tape version is not 1')
        if dimension is None:
            dimension = row['dimension']
        elif row['dimension'] != dimension:
            raise SystemExit(f'{path}: more than one dimension ({dimension} and {row["dimension"]})')
        if row.get('type') == 'segment':
            segments[(row['tick'], row['source'])] = row
    if dimension is None:
        raise SystemExit(f'{path}: empty tape')
    return dimension, segments


def divergence(segment, actual, cum_before):
    """Where `actual` first diverges from a segment, mirroring the replay's naming."""
    if segment['from'] is None:
        return 'draw index unknown (the source first appears this tick, so there is no segment start to count from)'
    actual_steps = lcg_steps(segment['from']['state'], actual['state'], 1_000_000)
    expected = segment['steps']
    if actual_steps is None:
        return (f"draw index unknown: horizon state {actual['state']:012x} is unreachable from the segment start "
                f"{segment['from']['state']:012x} (a reseed, or a stream the tape does not cover)")
    def index(within):
        return f'unknown cumulative (within-tick draw {within})' if cum_before is None else str(cum_before + within)

    if expected is not None and actual_steps < expected:
        return f'first divergent draw index {index(actual_steps)}: horizon drew {actual_steps} of the {expected} primitive steps taped for this tick'
    if expected is not None and actual_steps > expected:
        return f'first divergent draw index {index(expected)}: the tape has {expected} primitive steps this tick, horizon drew {actual_steps}'
    if actual['state'] == segment['to']['state']:
        return (f"the LCG state matches after {actual_steps} steps; the cached gaussian differs "
                f"(taped {segment['to'].get('cached_gaussian_bits')}, horizon {actual.get('cached_gaussian_bits')})")
    reseeded_note = '; this segment is reseeded, so its taped step count is unknown' if expected is None else ''
    return (f'first divergent draw index {index(actual_steps)}: horizon state after {actual_steps} primitive steps '
            f"differs from the taped end state (taped {segment['to']['state']:012x}, horizon {actual['state']:012x}){reseeded_note}")


def check_tape(tape_path, dump_path, base_tick):
    """Verify a Horizon dump against a tape offline. Returns (clean, first mismatch line or None,
    counts). The replay in the server resyncs per tick, so this offline check is the stricter
    no-resync comparison: it names the first segment whose end state horizon did not reach."""
    dimension, segments = load_tape(tape_path)
    lines = state_dump.load_dump(dump_path, base_tick)
    mismatches = []
    unavailable = []
    cum = {}
    ordered = sorted(segments.values(), key=lambda s: (s['tick'], s['source']))
    for segment in ordered:
        source, tick = segment['source'], segment['tick']
        if segment['from'] is None:
            cum[source] = 0
        before = cum.get(source)
        row = lines.get((dimension, tick))
        actual = None
        if row is not None:
            for name, _kind, random in sources_of(row):
                if name == source:
                    actual = legacy_state(random)
                    if actual is None:
                        unavailable.append(f'tick={tick} source={source} horizon keeps no legacy random for it')
                    break
        if row is None:
            unavailable.append(f'tick={tick} source={source} no horizon dump line at this tick')
        elif actual is not None and actual != segment['to']:
            steps = segment['steps']
            cum[source] = None if before is None or steps is None else before + steps
            mismatches.append(f"tick={tick} source={source} expected_steps={steps} "
                              f"expected_state={segment['to']['state']:012x} actual_state={actual['state']:012x} "
                              + divergence(segment, actual, before))
            continue
        elif actual is None and row is not None and all(name != source for name, _, _ in sources_of(row)):
            unavailable.append(f'tick={tick} source={source} taped segment cannot be served: horizon holds no such source this tick')
        cum[source] = None if before is None or segment['steps'] is None else before + segment['steps']
        if segment['from'] is None:
            cum[source] = 0
    # Horizon sources with no segment at the tick they appear: coverage is per (tick, source),
    # not per source -- a source taped at ticks 0 and 2 is still untaped at tick 1 (startup rows
    # before tick 0 precede the tape and are not coverage either way).
    seen_untaped = set()
    for (dim, tick), row in sorted(lines.items()):
        if dim != dimension or tick < 0:
            continue
        for name, _kind, _random in sources_of(row):
            if (tick, name) not in segments and name not in seen_untaped:
                seen_untaped.add(name)
                unavailable.append(f'tick={tick} source={name} horizon source has no tape segment at this tick: its draws are untaped')
    clean = not mismatches and not unavailable
    if mismatches:
        print(f'first mismatch: {mismatches[0]}')
    if unavailable:
        print(f'first unavailable: {unavailable[0]}')
    print(f'{"CLEAN" if clean else "DIVERGED"} ({len(mismatches)} mismatches, {len(unavailable)} unavailable, '
          f'{len(segments)} taped segments)')
    return clean, (mismatches[0] if mismatches else None), (len(mismatches), len(unavailable))


# ---- running the scene: record on vanilla, replay on horizon (tools/state_dump.py's scene,
# narrowed to draws: the dispenser fires from its redstone block, the chicken ticks) ----

SETUP = [
    'gamerule random_tick_speed 0',
    'gamerule advance_time false',
    'gamerule advance_weather false',
    'time set noon',
    'forceload add -16 -16 31 31',
    'summon minecraft:pig 0.5 -59 0.5 {UUID:[I;101,202,303,404],NoAI:1b,PersistenceRequired:1b}',
    'summon minecraft:chicken 2.5 -59 0.5 {UUID:[I;505,606,707,808],NoAI:1b,PersistenceRequired:1b}',
    'summon minecraft:item 4.5 -57 0.5 {UUID:[I;909,111,222,333],Item:{id:"minecraft:diamond",count:3},Motion:[0.0d,0.0d,0.0d]}',
    'setblock 0 -60 4 minecraft:chest{Items:[{Slot:0b,id:"minecraft:diamond",count:5}]}',
    'setblock 2 -60 4 minecraft:hopper[facing=down]{Items:[{Slot:0b,id:"minecraft:cobblestone",count:64}]}',
    'setblock 4 -60 4 minecraft:dispenser[facing=east]{Items:[{Slot:0b,id:"minecraft:arrow",count:16}]}',
    # powers the dispenser from above: firing draws the level random (spawn offset/velocity)
    'setblock 4 -59 4 minecraft:redstone_block',
    'setblock 8 -60 4 minecraft:water',
]


def run_scene(binary, resources, out, ticks, max_steps, strict):
    out = Path(out).resolve()
    binary = Path(binary).resolve()
    resources = Path(resources).resolve()
    out.mkdir(parents=True, exist_ok=True)
    lock, jars, libraries = base.verify_artifacts()
    work = out / 'agents'
    work.mkdir(exist_ok=True)
    seed_jar_option = seed_agent.java_option(work, lock['minecraft']['java_major'])
    dump_jar = state_dump.dump_agent_jar(work, lock, jars, libraries)
    sync = '|'.join(map(str, state_dump.SYNC))

    vanilla_dir = out / 'vanilla'
    state_dump.prepare_dir(vanilla_dir)
    vanilla_dump = (out / 'vanilla.jsonl').resolve()
    classpath = os.pathsep.join([str(jars['server']), *map(str, libraries)])
    vanilla = state_dump.Server(
        ['java', '-Xmx2G', '-Duser.timezone=UTC', '-Duser.language=en', seed_jar_option,
         f'-javaagent:{dump_jar}={vanilla_dump}|{sync}', '-cp', classpath,
         'net.minecraft.server.Main', 'nogui'],
        vanilla_dir, dict(os.environ))
    try:
        vanilla.wait_for('Done (')
        vanilla.freeze()
        vanilla_before = vanilla.game_time()
        vanilla.run(SETUP)
        time.sleep(0.3)
        vanilla.step(ticks)
        state_dump.wait_for_ticks(vanilla, vanilla_before, ticks, 'vanilla')
    finally:
        vanilla.stop()

    tape_path = (out / 'rng-tape.jsonl').resolve()
    write_tape(derive(vanilla_dump, vanilla_before, max_steps), tape_path)
    print(f'vanilla dump: {vanilla_dump} (base tick {vanilla_before})')

    horizon_dir = out / 'horizon'
    state_dump.prepare_dir(horizon_dir)
    home = out / 'home'
    horizon_dump = (out / 'horizon.jsonl').resolve()
    report_path = (out / 'rng-tape-report.txt').resolve()
    env = lab.game_env(HORIZON_HOME=home / 'horizon-home', HORIZON_LAUNCHER_HOME=home / 'launcher-home',
                       XDG_DATA_HOME=home / 'xdg-data', XDG_CONFIG_HOME=home / 'xdg-config',
                       HORIZON_TEST_SEEDS='1', HORIZON_STATE_DUMP=str(horizon_dump),
                       HORIZON_RNG_TAPE=str(tape_path), HORIZON_RNG_TAPE_REPORT=str(report_path),
                       DISPLAY=':99')
    horizon = state_dump.Server([str(binary), '--resources', str(resources), '--dedicated', '--nogui'],
                                horizon_dir, env)
    try:
        horizon.wait_for('Done (')
        horizon.freeze()
        horizon_before = horizon.game_time()
        horizon.run([f'digest-sync {state_dump.SYNC[0]} {state_dump.SYNC[1]} {state_dump.SYNC[2]}'] + SETUP)
        horizon.run_checked(['rng-tape-load'], 'rng-tape done', 'rng-tape-load was not accepted')
        horizon.step(ticks)
        state_dump.wait_for_ticks(horizon, horizon_before, ticks, 'horizon')
    finally:
        horizon.stop()
    if not report_path.exists():
        raise SystemExit(f'horizon wrote no tape report at {report_path} (see {horizon.log_path})')
    report = report_path.read_text(encoding='utf-8')
    print(f'replay report ({report_path}):\n{report}', end='' if report.endswith('\n') else '\n')
    print(f'horizon dump: {horizon_dump} (base tick {horizon_before})')
    # Only the replayed window counts: startup rows rebased before tick 0 precede rng-tape-load.
    diff = state_dump.run_diff(vanilla_dump, horizon_dump, [], strict, vanilla_before, horizon_before,
                               window=ticks)
    clean = 'result=clean' in report.splitlines()
    if clean and diff == 0:
        print('IDENTICAL under tape replay')
        return 0
    print('DIVERGED under tape replay (see the replay report above and the dump diff)')
    return 1


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    sub = parser.add_subparsers(dest='command', required=True)
    derive_parser = sub.add_parser('derive', help='derive a tape from a vanilla state dump')
    derive_parser.add_argument('dump', type=Path)
    derive_parser.add_argument('--base', type=int, default=0, help='the dump tick at which the scene setup ended')
    derive_parser.add_argument('--out', type=Path, required=True)
    derive_parser.add_argument('--dimension', action='append', default=[])
    derive_parser.add_argument('--max-steps', type=int, default=2_000_000,
                               help='most primitive draws searched per segment before it counts as reseeded')
    derive_parser.add_argument('--allow-unsupported', action='store_true',
                               help='tape around non-legacy randoms and record them in the header')
    check_parser = sub.add_parser('check', help='verify a horizon dump against a tape, offline')
    check_parser.add_argument('tape', type=Path)
    check_parser.add_argument('dump', type=Path)
    check_parser.add_argument('--base', type=int, default=0, help='the horizon dump tick at which its setup ended')
    run_parser = sub.add_parser('run', help='record the tape from vanilla and replay it into horizon')
    run_parser.add_argument('--binary', type=Path, required=True, help='horizon-client built with --features state-digest')
    run_parser.add_argument('--resources', type=Path, default=lab.RESOURCES)
    run_parser.add_argument('--out', type=Path, default=lab.LOCAL / 'rng-tape')
    run_parser.add_argument('--ticks', type=int, default=20)
    run_parser.add_argument('--max-steps', type=int, default=2_000_000)
    run_parser.add_argument('--strict', action='store_true')
    args = parser.parse_args()
    if args.command == 'derive':
        write_tape(derive(args.dump, args.base, args.max_steps, args.dimension or None,
                          args.allow_unsupported), args.out)
        return 0
    if args.command == 'check':
        clean, _first, _counts = check_tape(args.tape, args.dump, args.base)
        return 0 if clean else 1
    return run_scene(args.binary, args.resources, args.out, args.ticks, args.max_steps, args.strict)


if __name__ == '__main__':
    sys.exit(main())
