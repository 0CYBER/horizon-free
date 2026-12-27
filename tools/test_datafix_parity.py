#!/usr/bin/env python3
"""DataFixer differential test: worlds saved by older game versions, upgraded by
the pinned vanilla version and by Horizon, must give the same data.

For every sample world in the private datafix/worlds directory (made by
tools/datafix_worlds.py with the official server jars of 1.8.9 to 26.4, the last one being the
DataVersion 5136 saves that exercise the 26.4.1 fixes, and generated automatically when missing), two upgrades run on a copy:

  vanilla  VanillaDataFixOracle: FileFixerUpper, then DataFixers on level.dat, every
           chunk, entity chunk and POI chunk, player, saved data, advancements and
           statistics file, exactly as the pinned version does when it opens the world
  horizon  the `datafix_world` probe of horizon-world, which does the same with
           horizon_world::datafix

Then every file is compared: region files chunk by chunk, NBT files and JSON
files value by value (compound and object key order does not matter). The only
tolerated differences are listed in IGNORED (wall-clock time).

tools/parity.py runs it in PARITY_SHARDS parts, each upgrading its share of
the worlds (PARITY_SHARD=i/n). The vanilla outputs stay in .local/datafix/run
so that the oracle's results are reused while its inputs are unchanged.

  test_datafix_parity.py [--keep] [--skip-build] [VERSION...]
"""
import argparse
import json
import os
import re
import shutil
import subprocess
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import anvil_dump  # noqa: E402
import parity_shard  # noqa: E402

ROOT = Path(__file__).resolve().parent.parent
from datafix_paths import writable_root

LOCAL = writable_root()
WORLDS = LOCAL / 'worlds'
RUN = LOCAL / 'run'

PARITY_SHARDS = 6
# What the datafix_world probe can reach, checked by tools/parity.py: it reruns
# this harness only when these sources (or the harness, oracle and data) change.
PARITY_RUST_SCOPE = [
    'crates/horizon-world/src/datafix/', 'crates/horizon-core/src/nbt.rs', 'crates/horizon-world/src/region.rs',
    'crates/horizon-world/src/compression.rs', 'crates/horizon-core/src/position.rs', 'crates/horizon-core/src/position/',
    'crates/horizon-core/src/geometry/', 'crates/horizon-core/src/version.rs',
]

IGNORED = {
    r'^level\.dat\.Data\.LastPlayed$': 'wall-clock time of the upgrade',
}


def world_path(name):
    return (LOCAL / 'worlds-pre-1.17' if (LOCAL / 'worlds-pre-1.17' / name).is_dir() else WORLDS) / name


def missing_sources(generator, versions):
    """Generate only the missing worlds this run will compare."""
    missing = []
    for version in versions:
        if (world_path(version) / 'level.dat').is_file():
            continue
        if version not in generator.WORLDS:
            raise SystemExit(f'no generated source world or generator for {version}')
        name = generator.MADE_WITH.get(version, version)
        if name not in missing:
            missing.append(name)
    return missing


def coverage_26_4(world):
    """A 26.4 comparison must actually exercise the 5138 heightmap fix."""
    source = json.loads((world / 'datafix-source.json').read_text(encoding='utf-8'))
    level = anvil_dump.read_dat(str(world / 'level.dat'))
    if (source.get('version') != '26.4' or source.get('data_version') != 5136
            or level.get('Data', {}).get('DataVersion') != 5136):
        raise ValueError(f'{world}: expected a generated 26.4 source at DataVersion 5136')
    removed = ('WORLD_SURFACE', 'OCEAN_FLOOR', 'MOTION_BLOCKING', 'MOTION_BLOCKING_NO_LEAVES')
    coverage = dict.fromkeys((*removed, 'WORLD_SURFACE_WG', 'OCEAN_FLOOR_WG'), 0)
    for path in world.rglob('*.mca'):
        if path.parent.name != 'region':  # not entity or POI regions
            continue
        for pos, chunk in anvil_dump.region_chunks(str(path)).items():
            if chunk.get('DataVersion') != 5136:
                raise ValueError(f'{path} {pos}: expected terrain DataVersion 5136')
            heightmaps = chunk.get('Heightmaps', {})
            if not isinstance(heightmaps, dict):
                raise ValueError(f'{path} {pos}: expected a Heightmaps compound')
            for name in coverage:
                if name in heightmaps:
                    value = heightmaps[name]
                    if not (isinstance(value, tuple) and value[0] == 'L' and value[1]):
                        raise ValueError(f'{path} {pos}: expected a nonempty long array for {name}')
                    coverage[name] += 1
    absent = [name for name in removed if not coverage[name]]
    if absent:
        raise ValueError(f'{world}: source did not exercise cleared heightmaps: {", ".join(absent)}')
    return coverage


def java_classpath():
    import oracle_harness as harness
    import test_rust_parity as base
    import test_model_baking_parity as baking
    lock, jars, _ = base.verify_artifacts()
    libraries = baking.client_libraries()
    build = LOCAL / 'build' / parity_shard.label()  # shards compile apart
    build.mkdir(parents=True, exist_ok=True)
    classes, dependencies, _ = harness.compile_oracle(build, 'VanillaDataFixOracle', jars, libraries,
                                                      lock['minecraft']['java_major'])
    return str(classes) + os.pathsep + dependencies


def build_rust():
    subprocess.run(['cargo', 'build', '--locked', '--profile', 'fast', '-p', 'horizon-world', '--example', 'world_probe'],
                   cwd=ROOT, check=True)
    meta = json.loads(subprocess.check_output(['cargo', 'metadata', '--locked', '--no-deps', '--format-version', '1'],
                                              cwd=ROOT))
    return Path(meta['target_directory']) / 'fast' / 'examples' / 'world_probe'


def run_vanilla(classpath, worlds, target=None):
    # Keep every input and output on the command line so the oracle cache tracks them all.
    # Each upgrade still opens its own fresh copy. Only bootstrap and the fixers are shared.
    if len(worlds) == 1:
        (world, out), = worlds
        args = [str(world), str(out)] + ([str(target)] if target else [])
        log = out.with_name(out.name + '.log')
    else:
        args = ['--batch', *(str(path) for pair in worlds for path in pair)]
        # Two manual batches can share a shard label but have disjoint output paths.
        first = worlds[0][1]
        log = first.with_name(first.name + '.batch.log')
    with log.open('w') as f:
        result = subprocess.run(['java', '-Xmx3g', '-Djava.awt.headless=true', '-cp', classpath,
                                 'dev.horizonlab.parity.VanillaDataFixOracle', *args],
                                stdout=f, stderr=subprocess.STDOUT)
    if result.returncode:
        # The traceback of a failed check names the command, not why the JVM stopped: show its exit and last output.
        how = f'exit {result.returncode}' + (' (killed by signal %d)' % -result.returncode if result.returncode < 0 else '')
        tail = '\n'.join(log.read_text(errors='replace').splitlines()[-20:])
        names = ', '.join(world.name for world, _ in worlds)
        raise SystemExit(f'the vanilla oracle failed on {names} ({how}); the end of {log}:\n{tail}')


def run_horizon(binary, world, out, target=None):
    shutil.rmtree(out, ignore_errors=True)
    log = out.parent / (out.name + '.log')
    with log.open('w') as f:
        subprocess.run([str(binary), 'datafix_world', str(world), str(out), *([str(target)] if target else [])], check=True,
                       stdout=f, stderr=subprocess.STDOUT)


# ---------------------------------------------------------------- comparison

def norm(v):
    """Python values from anvil_dump, with 26.3 mixed-list wrappers removed."""
    if isinstance(v, dict):
        return {k: norm(x) for k, x in v.items()}
    if isinstance(v, list):
        return [norm(x[''] if isinstance(x, dict) and list(x) == [''] else x) for x in v]
    return v


def diff(a, b, path, out):
    if type(a) is not type(b):
        out.append((path, a, b))
    elif isinstance(a, dict):
        for k in sorted(set(a) | set(b), key=str):
            if k not in a:
                out.append((f'{path}.{k}', None, b[k]))
            elif k not in b:
                out.append((f'{path}.{k}', a[k], None))
            else:
                diff(a[k], b[k], f'{path}.{k}', out)
    elif isinstance(a, list):
        if len(a) != len(b):
            out.append((f'{path}[len]', len(a), len(b)))
        for i, (x, y) in enumerate(zip(a, b)):
            diff(x, y, f'{path}[{i}]', out)
    elif a != b:
        out.append((path, a, b))


def read_json(path):
    return json.loads(path.read_text(encoding='utf-8'))


def files(world):
    out = set()
    for p in world.rglob('*'):
        if p.is_file() and p.name not in ('session.lock', 'datafix-source.json') and not p.name.endswith('_old'):
            out.add(p.relative_to(world))
    return out


def compare(vanilla, horizon):
    report = []
    a, b = files(vanilla), files(horizon)
    for rel in sorted(a | b, key=str):
        name = str(rel)
        if rel not in b:
            report.append((name, 'present', 'missing from Horizon'))
            continue
        if rel not in a:
            report.append((name, 'missing from vanilla', 'present'))
            continue
        va, ha = vanilla / rel, horizon / rel
        if name.endswith('.mca'):
            vc, hc = anvil_dump.region_chunks(str(va)), anvil_dump.region_chunks(str(ha))
            for key in sorted(set(vc) | set(hc)):
                label = f'{name}{list(key)}'
                if key not in hc:
                    report.append((label, 'present', 'missing from Horizon'))
                elif key not in vc:
                    report.append((label, 'missing from vanilla', 'present'))
                else:
                    out = []
                    diff(norm(vc[key]), norm(hc[key]), 'chunk', out)
                    report.extend((f'{p} @{label}', x, y) for p, x, y in out)
        elif name.endswith('.dat'):
            out = []
            diff(norm(anvil_dump.read_dat(str(va))), norm(anvil_dump.read_dat(str(ha))), name, out)
            report.extend(out)
        elif name.endswith('.json'):
            out = []
            diff(read_json(va), read_json(ha), name, out)
            report.extend(out)
        elif va.read_bytes() != ha.read_bytes():
            report.append((name, 'bytes differ', ''))
    return report


def pattern_of(path):
    return re.sub(r'\[\d+\]', '[]', path.split(' @')[0])


def summarize(report):
    groups = {}
    for path, a, b in report:
        groups.setdefault(pattern_of(path), []).append((path, a, b))
    failures = 0
    for pattern, items in groups.items():
        why = next((w for p, w in IGNORED.items() if re.search(p, pattern)), None)
        if why:
            print(f'  ignored  {pattern}  x{len(items)}  ({why})')
            continue
        failures += len(items)
        path, a, b = items[0]
        short = lambda v: (s := json.dumps(v, default=str))[:200] + ('...' if len(s) > 200 else '')
        print(f'  DIFF  {pattern}  x{len(items)}\n        e.g. {path}\n        vanilla {short(a)}\n        horizon {short(b)}')
    return failures


def main():
    p = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    p.add_argument('versions', nargs='*')
    p.add_argument('--keep', action='store_true')
    p.add_argument('--vanilla-only', action='store_true', help='only run the oracle')
    p.add_argument('--binary', help='a prebuilt horizon-world probe binary')
    p.add_argument('--band', type=int, metavar='TARGET', help='check the data fixes up to this DataVersion only (not the '
                   'file fixes), on the sample worlds saved before it, for developing the fixes of a range of versions')
    args = p.parse_args()
    if args.band and not args.versions and os.environ.get('PARITY_SHARD'):
        p.error('--band picks its worlds from all of them: run it without PARITY_SHARD')
    import datafix_worlds
    import file_lock
    requested = parity_shard.shard(args.versions) if args.versions else None
    if requested == []:
        p.error('PARITY_SHARD selects none of the explicitly requested source worlds')
    WORLDS.parent.mkdir(parents=True, exist_ok=True)
    with open(WORLDS.parent / 'generate.lock', 'w') as handle:
        file_lock.lock(handle)  # another process may be generating them
        # A shard makes only its own worlds: on a fresh runner that is a sixth of them.
        wanted = requested if requested is not None else parity_shard.shard(datafix_worlds.WORLDS)
        missing = missing_sources(datafix_worlds, wanted)
        if missing:
            print('generating sample worlds:', ' '.join(missing), flush=True)
            subprocess.run([sys.executable, str(ROOT / 'tools' / 'datafix_worlds.py'), *missing], cwd=ROOT, check=True)
    present = {p.name for d in (WORLDS, LOCAL / 'worlds-pre-1.17') if d.is_dir() for p in d.iterdir()
               if (p / 'datafix-source.json').is_file()}
    band = args.band
    if requested is not None:
        versions = requested
    elif band:  # worlds in the layout of before 1.16, saved before the target
        versions = [w for w in sorted(present)
                    if not (world_path(w) / 'dimensions').is_dir()
                    and json.loads((world_path(w) / 'datafix-source.json').read_text())['data_version'] < band]
    else:
        # The shard's part of the list, not of what is there: a shard that made only its own must check exactly those.
        # Worlds put there by hand are checked with the first ones.
        versions = parity_shard.shard(
            [*datafix_worlds.WORLDS, *sorted(present - set(datafix_worlds.WORLDS))])
    if band:
        modern = [w for w in versions if (world_path(w) / 'dimensions').is_dir()]
        if modern:
            p.error('--band only reads the legacy dimension layout: ' + ', '.join(modern))
        if not versions:
            p.error('--band selects no source worlds in the legacy dimension layout')
    if '26.4' in versions:
        coverage = coverage_26_4(world_path('26.4'))
        print('26.4 source heightmap chunk coverage:', ', '.join(f'{name}={count}' for name, count in coverage.items()), flush=True)
    classpath = java_classpath()
    binary = None if args.vanilla_only else Path(args.binary) if args.binary else build_rust()
    RUN.mkdir(parents=True, exist_ok=True)
    if versions and not band:
        run_vanilla(classpath, [(world_path(v), RUN / f'{v}-vanilla') for v in versions])
    total = 0
    for version in versions:
        world = world_path(version)
        source = json.loads((world / 'datafix-source.json').read_text())
        print(f'{version} (DataVersion {source["data_version"]})')
        tag = f'{version}-band{band}' if band else version
        if band:
            run_vanilla(classpath, [(world, RUN / f'{tag}-vanilla')], band)
        if binary is None:
            continue
        run_horizon(binary, world, RUN / f'{tag}-horizon', band)
        failures = summarize(compare(RUN / f'{tag}-vanilla', RUN / f'{tag}-horizon'))
        print(f'  {version}: {"ok" if not failures else f"{failures} differences"}')
        total += failures
    if binary is not None:
        print('datafix parity', 'FAILED' if total else 'ok', f'({total} differences over {len(versions)} worlds)')
        if not total and not args.keep:
            for version in versions:  # vanilla outputs stay, for reuse
                shutil.rmtree(RUN / f'{version}-band{band}-horizon' if band else RUN / f'{version}-horizon', ignore_errors=True)
        sys.exit(1 if total else 0)


if __name__ == '__main__':
    main()
