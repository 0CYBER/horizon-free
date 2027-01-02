#!/usr/bin/env python3
"""Check which popular Modrinth data packs load and generate like vanilla (#32917).

For each of the most downloaded data packs of the pinned version, with the packs
it requires:

  load      a vanilla and a Horizon dedicated server start with it, and the
            console asks both whether they know each function,
            loot table, recipe, advancement, predicate, enchantment and biome
            the pack has a file for.
  worldgen  for a pack with worldgen or structure files: the structure starts
            around spawn and the blocks, biomes and block entities of chosen
            chunks are compared (overworld, Nether and End).

Not compared: what functions and loot tables do, the other kinds of file,
entities that generation places, and anything in play.

Packs are downloaded into .local/datapack-check/, checked against Modrinth's
SHA-512 and never committed. The first run writes the pack list to --list;
later runs, and the other shards of a split run, read it.

usage: datapack_check.py [--top N] [--shard I/N] [--jobs J] [--pack SLUG]...
"""
import argparse
import hashlib
import json
import os
import random
import re
import subprocess
import sys
import threading
import time
import traceback
import urllib.parse
import urllib.request
import zipfile
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path

try:
    from . import fast_bins, lab, test_chunk_generation_parity as chunks, test_rust_parity as base
    from .test_dedicated_server_parity import Server
    from .test_locator_bar_parity import server_dir
except ImportError:
    import fast_bins
    import lab
    import test_chunk_generation_parity as chunks
    import test_rust_parity as base
    from test_dedicated_server_parity import Server
    from test_locator_bar_parity import server_dir

API = 'https://api.modrinth.com/v2'
AGENT = {'User-Agent': 'horizon-datapack-check'}
WORK = lab.LOCAL / 'datapack-check'
DIMENSIONS = ('overworld', 'the_nether', 'the_end')
SEED = 12345
SCAN_RADIUS = 80
DATA_FORMAT = 129
# data/<namespace>/<folder>/<path><suffix> -> the console command that only
# parses if the server knows <namespace>:<path>. None of them needs a player.
# No function tags: `schedule function #x` accepts a tag that does not exist.
PROBES = {
    'function': ('.mcfunction', 'schedule function {0} 1000000t'),
    'loot_table': ('.json', 'loot spawn 0 200 0 loot {0}'),
    'recipe': ('.json', 'recipe give @a {0}'),
    'advancement': ('.json', 'advancement grant @a only {0}'),
    'predicate': ('.json', 'execute if predicate {0}'),
    'enchantment': ('.json', 'give @a minecraft:stick[minecraft:enchantments={{"{0}":1}}]'),
    'worldgen/biome': ('.json', 'execute if biome 0 0 0 {0}'),
}
REJECTED = re.compile(r"<--\[HERE\]|Unknown|[Cc]an't find|Invalid")
WORLDGEN = re.compile(r'(?:^|/)data/[^/]+/(?:worldgen|dimension|dimension_type|structure|tags/worldgen)/')


def fetch(url):
    for attempt in range(5):
        try:
            with urllib.request.urlopen(urllib.request.Request(url, headers=AGENT), timeout=120) as response:
                return response.read()
        except OSError:
            if attempt == 4:
                raise
            time.sleep(15 * (attempt + 1))  # Modrinth allows 300 requests a minute.


def api(path, **query):
    return json.loads(fetch(f'{API}/{path}?{urllib.parse.urlencode(query)}'))


def newest(project, version):
    found = api(f'project/{project}/version', loaders='["datapack"]', game_versions=json.dumps([version]))
    return found[0] if found else None


def entry(release):
    files = release['files']
    file = next((f for f in files if f['primary']), files[0])
    return {'version_id': release['id'], 'version': release['version_number'], 'url': file['url'],
            'sha512': file['hashes']['sha512']}


def pack_list(top, version):
    """The `top` most downloaded data packs that have a file for `version`."""
    packs, offset = [], 0
    while len(packs) < top:
        hits = api('search', facets=json.dumps([['project_type:datapack'], [f'versions:{version}']]),
                   index='downloads', limit=100, offset=offset)['hits']
        if not hits:
            break
        offset += len(hits)
        for hit in hits:
            if len(packs) == top:
                break
            release = newest(hit['project_id'], version)
            if release is None:
                continue
            files, wanted, seen = [entry(release)], list(release['dependencies']), {hit['project_id']}
            missing = []
            while wanted:
                need = wanted.pop(0)
                if need['dependency_type'] != 'required':
                    continue
                if need['version_id']:
                    other = api(f"version/{need['version_id']}")
                else:
                    other = need['project_id'] and newest(need['project_id'], version)
                if not other:
                    missing.append(need['project_id'] or need['file_name'])
                elif other['project_id'] not in seen:
                    seen.add(other['project_id'])
                    files.append(entry(other))
                    wanted += other['dependencies']
            packs.append({'slug': hit['slug'], 'downloads': hit['downloads'], 'files': files, 'missing': missing})
            print(f'listed {len(packs)}/{top}', end='\r', flush=True)
    print()
    return packs


def download(file):
    if not re.fullmatch(r'[A-Za-z0-9]+', file['version_id']) or not file['url'].startswith('https://cdn.modrinth.com/'):
        raise ValueError(f'unexpected Modrinth file: {file["version_id"]} {file["url"]}')
    path = WORK / 'cache' / f"{file['version_id']}.zip"
    if not path.exists() or hashlib.sha512(path.read_bytes()).hexdigest() != file['sha512']:
        data = fetch(file['url'])
        if hashlib.sha512(data).hexdigest() != file['sha512']:
            raise ValueError(f'{file["url"]}: SHA-512 mismatch')
        path.parent.mkdir(parents=True, exist_ok=True)
        # Packs can share a required file, so another job may be reading it.
        partial = path.with_name(f'{path.name}.{threading.get_ident()}')
        partial.write_bytes(data)
        partial.replace(path)
    return path


def names(path):
    """The pack's files, those of its active overlays by their `data/` path."""
    with zipfile.ZipFile(path) as archive:
        files = archive.namelist()
        meta = json.loads(archive.read('pack.mcmeta').decode('utf-8-sig'), strict=False) if 'pack.mcmeta' in files else {}
    roots = tuple(f'{directory}/data/' for directory in overlays(meta))
    return [name[name.index('/data/') + 1:] if name.startswith(roots) else name for name in files]


def overlays(meta):
    """The `overlays.entries` directories that apply to 26.4.1's data format."""
    def ends(entry):
        formats = entry.get('formats')
        if isinstance(formats, int):
            formats = [formats, formats]
        elif isinstance(formats, dict):
            formats = [formats['min_inclusive'], formats['max_inclusive']]
        for key, index in (('min_format', 0), ('max_format', 1)):
            value = entry.get(key, formats[index] if formats else None)
            yield value[0] if isinstance(value, list) else value

    found = []
    for entry in meta.get('overlays', {}).get('entries', []):
        low, high = ends(entry)
        if low is not None and high is not None and low <= DATA_FORMAT <= high:
            found.append(entry['directory'])
    return found


def probes(files):
    """(kind, id) for each file of the packs the console can be asked about."""
    found = set()
    for name in files:
        match = re.fullmatch(r'data/([a-z0-9_.-]+)/([a-z0-9_./-]+)', name)
        if not match:
            continue
        namespace, rest = match.groups()
        for folder, (suffix, _) in PROBES.items():
            if rest.startswith(folder + '/') and rest.endswith(suffix):
                found.add((folder, f'{namespace}:{rest[len(folder) + 1:-len(suffix)]}'))
    return sorted(found)


def message(line):
    return re.sub(r'^(\[[^\]]*\]\s*)+:\s*', '', line)


def run_server(command, directory, label, zips, asked):
    port = server_dir(directory)
    datapacks = directory / 'world/datapacks'
    datapacks.mkdir(parents=True)
    for path in zips:
        (datapacks / path.name).write_bytes(path.read_bytes())
    server = Server(command, directory, label)
    result = {'started': False, 'known': {}, 'enabled': '', 'problems': []}
    try:
        server.wait_for(r'Done \(', timeout=300)
        result['started'] = True
        result['problems'] = [message(line) for line in server.lines if re.search(r'\b(WARN|ERROR)\b', line)]
        server.console('forceload add 0 0')
        marks = []
        for number, command_line in enumerate(
                ['datapack list enabled'] + [PROBES[kind][1].format(ident) for kind, ident in asked]):
            server.console(command_line)
            server.console(f'say mark_{port}_{number}')
            marks.append(f'[Server] mark_{port}_{number}')
        server.wait_for(re.escape(marks[-1]) + '$', timeout=600)
        start = next(i for i, line in enumerate(server.lines) if 'Done (' in line) + 1
        segments = []
        for mark in marks:
            end = next(i for i in range(start, len(server.lines)) if server.lines[i].endswith(mark))
            segments.append('\n'.join(map(message, server.lines[start:end])))
            start = end + 1
        result['enabled'] = next((line for line in segments[0].splitlines() if 'data pack' in line), '')
        for (kind, ident), text in zip(asked, segments[1:]):
            result['known'][f'{kind} {ident}'] = not REJECTED.search(text)
    except AssertionError as error:
        result['error'] = str(error)[-3000:]
    finally:
        server.stop()
    return result


def check_load(commands, zips, asked, directory):
    sides = {label: run_server(command, directory / label, label, zips, asked)
             for label, command in commands.items()}
    vanilla, horizon = sides['vanilla'], sides['horizon']
    different = [f'{key}: vanilla {"loads" if value else "rejects"} it, Horizon '
                 f'{"loads" if horizon["known"][key] else "rejects"} it'
                 for key, value in vanilla['known'].items()
                 if key in horizon['known'] and horizon['known'][key] != value]
    if vanilla['started'] and horizon['started'] and vanilla['enabled'] and horizon['enabled'] and vanilla['enabled'] != horizon['enabled']:
        different.insert(0, f'enabled packs: vanilla "{vanilla["enabled"]}", Horizon "{horizon["enabled"]}"')
    if vanilla['started'] != horizon['started']:
        different.insert(0, f'server start: vanilla {vanilla["started"]}, Horizon {horizon["started"]}')
    complete = all('error' not in side for side in sides.values())
    status = 'different' if different else 'same' if complete else 'inconclusive'
    return {'status': status, 'asked': len(asked), 'different': different,
            **{label: {k: side[k] for k in ('started', 'problems', 'error') if k in side}
               for label, side in sides.items()}}


class Worldgen:
    def __init__(self):
        self.oracle = chunks.Oracle()
        self.binary = chunks.rust_binary()
        self.states = chunks.state_names()

    def run(self, command, env, out=None):
        result = subprocess.run(list(map(str, command)), env=env, cwd=lab.ROOT, text=True, timeout=1800,
                                stdout=out or subprocess.PIPE, stderr=subprocess.PIPE)
        if result.returncode:
            raise RuntimeError(f'{Path(str(command[0])).name} exit {result.returncode}: {result.stderr[-3000:]}')

    def vanilla(self, env, requests):
        batch = ['batch']
        for arguments in requests:
            batch += [len(arguments), '', '', *arguments]
        self.run(['java', '-Xmx4G', '-cp', str(self.oracle.classes) + os.pathsep + self.oracle.dependencies,
                  'dev.horizonlab.parity.VanillaChunkGenerationOracle', *batch], env)

    def horizon(self, env, out, dimension, rects, scan=False):
        with out.open('w') as handle:
            self.run([self.binary, 'chunk_dump', chunks.RESOURCES, SEED, dimension, *rects],
                     dict(env, HORIZON_SCAN='1') if scan else env, handle)

    def differs(self, vanilla, horizon, chunk):
        label = f'chunk {chunk[0]},{chunk[1]}'
        counts = chunks.compare({chunk: vanilla[chunk]}, {chunk: horizon.get(chunk)}, self.states, label, quiet=True)
        return counts[1:] if counts[0] else None

    def start_mismatches(self, env, directory, name, dimension, rect):
        """Vanilla's starts from its `name` scan, and how Horizon's differ."""
        vanilla = chunks.read_starts(directory / f'{name}-{dimension}.txt')
        path = directory / f'horizon-{name}-{dimension}.txt'
        self.horizon(env, path, dimension, [','.join(map(str, rect))], scan=True)
        want = {s[:3]: s[3] for s in vanilla}
        got = {s[:3]: s[3] for s in chunks.read_starts(path)}
        return vanilla, {'missing from Horizon': want.keys() - got.keys(),
                         'only in Horizon': got.keys() - want.keys(),
                         'with other bounds in Horizon': {k for k in want.keys() & got.keys() if want[k] != got[k]}}

    def check(self, datapacks, namespaces, directory):
        env = dict(os.environ, HORIZON_DATAPACKS=str(datapacks), HORIZON_PHASE='full')
        plain = {k: v for k, v in env.items() if k != 'HORIZON_DATAPACKS'}
        rect = [-SCAN_RADIUS, -SCAN_RADIUS, SCAN_RADIUS, SCAN_RADIUS]
        for pack_env, name in ((env, 'scan'), (plain, 'plain-scan')):
            self.vanilla(pack_env, [['scan', directory / f'{name}-{d}.txt', SEED, d, *rect] for d in DIMENSIONS])
        different, unrelated, effect, compared = [], [], 0, 0
        for dimension in DIMENSIONS:
            vanilla_starts, mismatches = self.start_mismatches(env, directory, 'scan', dimension, rect)
            already = self.start_mismatches(plain, directory, 'plain-scan', dimension, rect)[1]
            for label in ('missing from Horizon', 'only in Horizon', 'with other bounds in Horizon'):
                for found, starts in ((different, mismatches[label] - already[label]),
                                      (unrelated, mismatches[label] & already[label])):
                    if starts:
                        found.append(f'{dimension}: {len(starts)} structure starts {label}, such as '
                                     + ', '.join(f'{s[0]} at chunk {s[1]},{s[2]}' for s in sorted(starts)[:3]))
            rng = random.Random(SEED)
            own = [s for s in vanilla_starts if s[0].split(':')[0] in namespaces] or vanilla_starts
            picked = chunks.pick_structures(own, 1, rng)
            sites = [(s[1], s[2]) for s in rng.sample(picked, min(6, len(picked)))]
            sites += [(rng.randint(-300, 300), rng.randint(-300, 300)) for _ in range(3)]
            rects = [f'{x},{z},{x},{z}' for x, z in dict.fromkeys(sites)]
            vanilla_path, horizon_path, plain_path, baseline_path = (
                directory / f'{side}-{dimension}.txt' for side in ('vanilla', 'horizon', 'plain', 'baseline'))
            self.vanilla(env, [['dump', vanilla_path, SEED, dimension, *rects]])
            self.vanilla(plain, [['dump', baseline_path, SEED, dimension, *rects]])
            self.horizon(env, horizon_path, dimension, rects)
            self.horizon(plain, plain_path, dimension, rects)
            reference, actual, without, baseline = map(
                chunks.parse, (vanilla_path, horizon_path, plain_path, baseline_path))
            effect += sum(self.differs(reference, baseline, chunk) is not None for chunk in reference)
            compared += len(reference)
            for chunk in reference:
                counts = self.differs(reference, actual, chunk)
                if counts:
                    # Only a chunk neither side changed with the pack is wrong without it the same way.
                    untouched = (self.differs(baseline, reference, chunk) is None
                                 and self.differs(without, actual, chunk) is None)
                    (unrelated if untouched else different).append(
                        f'{dimension}: chunk {chunk[0]},{chunk[1]} differs (blocks {counts[0]}, biome cells {counts[1]}, '
                        f'block entities {counts[2]})')
        # Without an effect on the sampled chunks, a match says nothing about the pack.
        status = 'different' if different else 'same' if effect else 'inconclusive'
        return {'status': status, 'chunks': compared, 'chunks_the_pack_changed': effect, 'different': different,
                'different_without_the_pack_too': unrelated}


def check(pack, commands, worldgen, run_directory):
    directory = run_directory / re.sub(r'[^A-Za-z0-9_-]', '_', pack['slug'])
    report = {**pack, 'load': {'status': 'inconclusive'}, 'worldgen': {'status': 'not run'}}
    try:
        if pack['missing']:
            raise ValueError(f'required packs have no data pack file: {pack["missing"]}')
        zips = [download(file) for file in pack['files']]
        files = [name for path in zips for name in names(path)]
        report['load'] = check_load(commands, zips, probes(files), directory)
        if worldgen and any(WORLDGEN.search(name) for name in files):
            report['worldgen'] = {'status': 'inconclusive'}
            datapacks = directory / 'vanilla/world/datapacks'
            namespaces = {name.split('/')[1] for name in files if name.startswith('data/') and '/' in name[5:]}
            report['worldgen'] = worldgen.check(datapacks, namespaces - {'minecraft'}, directory)
    except (Exception, SystemExit):
        report['error'] = traceback.format_exc()[-3000:]
    print(f"{pack['slug']}: load {report['load']['status']}, worldgen {report['worldgen']['status']}"
          + (f", error: {report['error'].strip().splitlines()[-1]}" if 'error' in report else ''), flush=True)
    for part in ('load', 'worldgen'):
        for line in report[part].get('different', [])[:5]:
            print(f"  {pack['slug']} {line}", flush=True)
    return report


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument('--top', type=int, default=7)
    parser.add_argument('--list', type=Path, help='pack list to read, or to write if missing')
    parser.add_argument('--pack', action='append', help='only these slugs of the list (repeatable)')
    parser.add_argument('--shard', default='1/1', help='I/N: check every Nth pack, starting at the Ith')
    parser.add_argument('--jobs', type=int, default=4, help='packs checked at once (each may use 6 GB)')
    parser.add_argument('--load-only', action='store_true')
    parser.add_argument('--binary', type=Path, help='prebuilt Horizon server (otherwise build fast)')
    parser.add_argument('--out', type=Path, default=WORK / 'results')
    args = parser.parse_args()
    lock, jars, libraries = base.verify_artifacts()
    version = lock['minecraft']['version']
    path = args.list or WORK / f'top-{args.top}.json'
    if not path.exists():
        path.parent.mkdir(parents=True, exist_ok=True)
        lab.write_json(path, pack_list(args.top, version))
    packs = json.loads(path.read_text(encoding='utf-8'))
    if args.pack:
        packs = [p for p in packs if p['slug'] in args.pack]
    index, count = map(int, args.shard.split('/'))
    packs = packs[index - 1::count]
    binary = args.binary
    if not binary:
        subprocess.run(fast_bins.command('horizon-client'), cwd=lab.ROOT, check=True)
        metadata = json.loads(subprocess.check_output(
            ['cargo', 'metadata', '--no-deps', '--format-version', '1'], cwd=lab.ROOT, text=True))
        binary = Path(metadata['target_directory']) / 'fast' / ('horizon-client.exe' if os.name == 'nt' else 'horizon-client')
    commands = {'vanilla': ['java', '-Xmx2g', '-cp', os.pathsep.join(map(str, [jars['server'], *libraries])),
                            'net.minecraft.server.Main', 'nogui'],
                'horizon': [binary.resolve(strict=True), '--resources', lab.RESOURCES.resolve(), '--dedicated', '--nogui']}
    worldgen = None if args.load_only else Worldgen()
    out = args.out.resolve()
    out.mkdir(parents=True, exist_ok=True)
    started = time.time()
    with ThreadPoolExecutor(args.jobs) as pool:
        reports = list(pool.map(lambda pack: check(pack, commands, worldgen, out), packs))
    result = out / f'results-{index}-of-{count}.json'
    lab.write_json(result, {'minecraft': version, 'seed': SEED,
                            'horizon': subprocess.run(['git', 'rev-parse', 'HEAD'], cwd=lab.ROOT, capture_output=True,
                                                      text=True).stdout.strip(),
                            'packs': reports})
    print(f'\n{len(reports)} packs in {time.time() - started:.0f} s')
    for part in ('load', 'worldgen'):
        statuses = [r[part]['status'] for r in reports]
        print(f'{part}: ' + ', '.join(f'{statuses.count(s)} {s}' for s in sorted(set(statuses))))
    print(f'details: {result}')
    return 0


if __name__ == '__main__':
    sys.exit(main())
