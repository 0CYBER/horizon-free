#!/usr/bin/env python3
"""A new world's generator settings from server.properties, against vanilla's dedicated server.

DedicatedServerProperties.WorldDimensionData makes a world that doesn't exist yet from `level-type` (a world
preset: `flat`, `minecraft:normal`, or a name it can't find, which it warns about and replaces with
`minecraft:normal`), a flat world's `generator-settings` (FlatLevelGeneratorSettings: its layers, biome,
lakes and features; a layer that doesn't parse is left out and logged, and settings without layers fall back
to the preset's classic ones) and `generate-structures`.

Each case starts vanilla's server and Horizon's (`horizon-client --dedicated --nogui`) in a new folder, waits
for `Done` and stops them. Compared exactly: the world's `data/minecraft/world_gen_settings.dat`, tag types
included (Horizon's own `horizon:world_preset` is checked apart), and the warnings and errors logged while the
world's settings are read (the `Worker-Main` lines;
the worker's number is left out). In a world without structures (`generate-structures=false`), also what
`locate structure` answers on the console for a village and a mineshaft (ChunkGenerator.findNearestMapStructure
finds none) and how many of the saved chunks hold structure starts or references (none:
ChunkStatusTasks.generateStructureStarts does nothing).

`--bonusChest` (Main.createNewWorldData: `WorldOptions.withBonusChest`, hardcore or not) saves `bonus_chest: 1b`
and MinecraftServer.setInitialSpawn places the spawn bonus chest; compared is how many chests with its loot table
the saved chunks hold (where it stands comes from the level's unseeded random). On a world that already exists the
flag does nothing: that case starts the server once without it, then again with it. One case installs a data pack
replacing `minecraft:bonus_chest` with a simple beacon feature: compared are the saved bonus-loot chests
(none: the replacement places, not the hardcoded chest) and the chunk sections holding a beacon (one).
The bonus cases also compare how often `Selecting global world spawn...` is logged: once on a new world
(`LoggingLevelLoadListener` at `PREPARE_GLOBAL_SPAWN`), never on the reopened one.

Horizon generates the normal, flat, amplified, large-biome and single-biome presets. A selected
pack's namespaced preset contributes its complete set of dimensions; a disabled preset falls back
to normal. `debug_all_block_states` isn't tested.
"""
from concurrent.futures import ThreadPoolExecutor
import json
import os
from pathlib import Path
import platform
import re
import shutil
import subprocess
import sys
import time
import zipfile

try:
    from . import anvil_dump, fast_bins, lab, test_rust_parity as base
    from .test_dedicated_server_parity import Server, free_port
except ImportError:
    import anvil_dump
    import fast_bins
    import lab
    import test_rust_parity as base
    from test_dedicated_server_parity import Server, free_port

NAME = 'server-world-gen-parity'
PROPERTIES = {
    'online-mode': 'false',
    'view-distance': '2',
    'simulation-distance': '2',
    'spawn-protection': '0',
}
CASES = {
    # server.properties' default generator-settings ({}) has no layers: the preset's classic ones.
    'flat': {'level-type': 'flat', 'level-seed': '1'},
    'flat-layers': {
        'level-type': 'minecraft:flat',
        'level-seed': '-7',
        'generator-settings': json.dumps({
            'layers': [{'block': 'minecraft:bedrock', 'height': 1}, {'block': 'stone', 'height': 10},
                       {'block': 'minecraft:no_such_block', 'height': 2}, {'block': 'sand', 'height': 3}],
            'biome': 'minecraft:desert', 'lakes': True, 'features': True}, separators=(',', ':')),
    },
    'flat-biome': {
        'level-type': 'FLAT',
        'level-seed': 'flat',
        'generator-settings': '{"layers":[{"block":"minecraft:glass","height":5}],"biome":"nowhere"}',
    },
    'normal': {'level-type': 'minecraft:normal', 'level-seed': 'abc', 'generate-structures': 'false'},
    'amplified': {'level-type': 'minecraft:amplified', 'level-seed': '1'},
    'large-biomes': {'level-type': 'minecraft:large_biomes', 'level-seed': '2'},
    'single-biome': {'level-type': 'minecraft:single_biome_surface', 'level-seed': '3'},
    'unknown': {'level-type': 'Some Type', 'level-seed': '42'},
    'pack-preset': {
        'level-type': 'fixture:terraces', 'level-seed': '13',
        'initial-enabled-packs': 'vanilla,file/terraces', 'initial-disabled-packs': 'file/z-disabled',
        # A named flat preset is not minecraft:flat: don't apply these layers.
        'generator-settings': '{"layers":[{"block":"minecraft:gold_block","height":1}]}',
    },
    'disabled-preset': {
        'level-type': 'fixture:terraces', 'level-seed': '13',
        'initial-disabled-packs': 'file/terraces,file/z-disabled',
    },
    'bonus-chest': {'level-seed': '5', 'hardcore': 'true'},
    'bonus-chest-existing': {'level-seed': '6'},
    'bonus-chest-replaced': {'level-seed': '7', 'hardcore': 'true'},
}
# Server arguments after `nogui`, per case.
ARGS = {'bonus-chest': ['--bonusChest'], 'bonus-chest-existing': ['--bonusChest'],
        'bonus-chest-replaced': ['--bonusChest']}
# Cases installing REPLACED_PACK under world/datapacks before the (only) start.
REPLACED = {'bonus-chest-replaced': {
    'pack.mcmeta': json.dumps({'pack': {'description': 'Replaces the bonus chest feature',
                                         'min_format': 121, 'max_format': 121}}),
    'data/minecraft/worldgen/feature/bonus_chest.json': json.dumps(
        {'type': 'simple_block',
         'to_place': {'type': 'simple', 'state': {'id': 'minecraft:beacon'}}}),
}}
# Cases whose world is made by a first start without ARGS.
EXISTING = {'bonus-chest-existing'}
BONUS_LOOT = 'minecraft:chests/spawn_bonus_chest'
HORIZON_PRESET = 'horizon:world_preset'
WORKER = re.compile(r'\[Worker-Main-\d+/(WARN|ERROR)\]: (.*)')
LOCATE = ['locate structure #minecraft:village', 'locate structure minecraft:mineshaft']
REPLY = re.compile(r'\]: (?:System chat: )?((?:Could not find|The nearest|Unknown|Incorrect).*)')


def console_reply(server, command, timeout=300):
    """The first command reply the console logs after `command`."""
    start = len(server.lines)
    server.console(command)
    deadline = time.time() + timeout
    while time.time() < deadline:
        for line in server.lines[start:]:
            if m := REPLY.search(line):
                return m.group(1)
        time.sleep(0.2)
    raise AssertionError(f'no reply to {command!r} in {timeout} s:\n' + '\n'.join(server.lines[-20:]))


def structure_chunks(world):
    """How many saved overworld chunks hold structure starts, and how many references."""
    starts = references = 0
    for region in sorted((world / 'region').glob('*.mca')):
        for chunk in anvil_dump.region_chunks(region).values():
            structures = anvil_dump.plain(chunk, True).get('structures', {})
            starts += bool(structures.get('starts'))
            references += bool(structures.get('References'))
    return f'chunks with structure starts: {starts}, with references: {references}'


def bonus_chests(world):
    """How many chests in the saved overworld chunks hold the spawn bonus chest's loot table."""
    count = 0
    for region in sorted((world / 'dimensions/minecraft/overworld/region').glob('*.mca')):
        for chunk in anvil_dump.region_chunks(region).values():
            for entity in anvil_dump.plain(chunk, True).get('block_entities', []):
                count += entity.get('id') == 'minecraft:chest' and entity.get('LootTable') == BONUS_LOOT
    return f'spawn bonus chests: {count}'


def palette_name(entry):
    """A saved chunk palette entry's block id, in every form anvil_dump yields:
    a bare string (single-entry palettes), a compound with a Name, and the
    compound anvil_dump reads back with an empty key (multi-entry palettes)."""
    if isinstance(entry, str):
        return entry
    if isinstance(entry, dict):
        return entry.get('Name') or entry.get('') or next(iter(entry.values()), None)
    return None


def replaced_sections(world):
    """How many saved overworld chunk sections hold a beacon in their palette:
    the replaced bonus-chest feature's block, placed once at the spawn."""
    count = 0
    for region in sorted((world / 'dimensions/minecraft/overworld/region').glob('*.mca')):
        for chunk in anvil_dump.region_chunks(region).values():
            for section in anvil_dump.plain(chunk, True).get('sections', []):
                palette = section.get('block_states', {}).get('palette', [])
                count += any(palette_name(e) == 'minecraft:beacon' for e in palette)
    return f'replaced feature sections: {count}'


def global_spawn_logs(lines):
    """How often the PREPARE_GLOBAL_SPAWN log line appears in a server's lines."""
    return sum('Selecting global world spawn...' in l for l in lines)


def escape(value):
    """java.util.Properties.store's escaping of a value."""
    return value.replace('\\', '\\\\').replace(':', '\\:').replace('=', '\\=').replace('#', '\\#')


def install_presets(world, data_format):
    for name, fill in [('terraces', 'minecraft:glass'), ('z-disabled', 'minecraft:obsidian')]:
        pack = world / 'datapacks' / name
        entries = pack / 'data/fixture/worldgen/world_preset'
        entries.mkdir(parents=True)
        (pack / 'pack.mcmeta').write_text(json.dumps({'pack': {
            'description': name, 'pack_format': data_format[0],
            'min_format': data_format, 'max_format': data_format,
        }}))
        dimensions = {
            'minecraft:overworld': {
                'type': 'minecraft:overworld',
                'generator': {'type': 'minecraft:flat', 'settings': {
                    'biome': 'minecraft:desert', 'lakes': False, 'features': False,
                    'layers': [{'block': 'minecraft:bedrock', 'height': 1},
                               {'block': fill, 'height': 5}], 'structure_overrides': [],
                }},
            },
            'minecraft:the_nether': {
                'type': 'minecraft:the_nether',
                'generator': {'type': 'minecraft:noise', 'settings': 'minecraft:nether',
                              'biome_source': {'type': 'minecraft:multi_noise', 'preset': 'minecraft:nether'}},
            },
            'minecraft:the_end': {
                'type': 'minecraft:the_end',
                'generator': {'type': 'minecraft:noise', 'settings': 'minecraft:end',
                              'biome_source': {'type': 'minecraft:the_end'}},
            },
        }
        (entries / 'terraces.json').write_text(json.dumps({'dimensions': dimensions}))


def run_case(label, command, build, case, data_format):
    directory = build / label / case
    if directory.exists():
        shutil.rmtree(directory)
    directory.mkdir(parents=True)
    props = dict(PROPERTIES, **CASES[case], **{'server-port': str(free_port())})
    (directory / 'server.properties').write_text(''.join(f'{k}={escape(v)}\n' for k, v in props.items()),
                                                 encoding='iso-8859-1')
    (directory / 'eula.txt').write_text('eula=true\n')
    for rel, text in REPLACED.get(case, {}).items():
        path = directory / 'world/datapacks/replaced-bonus-chest' / rel
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(text + '\n', encoding='utf-8')
    if case in ('pack-preset', 'disabled-preset'):
        install_presets(directory / 'world', data_format)
    if case in EXISTING:
        first = Server(command, directory, f'{label}-{case}-first')
        try:
            first.wait_for(r'Done \(')
        finally:
            first.stop()
    server = Server([*command, *ARGS.get(case, [])], directory, f'{label}-{case}')
    replies = []
    try:
        server.wait_for(r'Done \(')
        if CASES[case].get('generate-structures') == 'false':
            replies = [f'{c}: {console_reply(server, c)}' for c in LOCATE]
    finally:
        server.stop()
    out = [f'# {case}', *replies]
    if replies:
        out.append(structure_chunks(directory / 'world'))
    if case in ARGS:
        out.append(bonus_chests(directory / 'world'))
        out.append(f'global spawn log lines: {global_spawn_logs(server.lines)}')
    if case in REPLACED:
        out.append(replaced_sections(directory / 'world'))
    out += [f'{m.group(1)}: {m.group(2)}' for l in server.lines if (m := WORKER.search(l))]
    settings = anvil_dump.plain(anvil_dump.read_dat(directory / 'world/data/minecraft/world_gen_settings.dat'),
                                True, typed=True)
    if label == 'horizon':
        # Horizon also remembers the pack preset a world was made with, under a key of its own that vanilla ignores.
        preset = settings['data'].pop(HORIZON_PRESET, None)
        expected = props['level-type'] if case == 'pack-preset' else None
        if preset != expected:
            raise AssertionError(f'{case}: {HORIZON_PRESET} is {preset!r}, expected {expected!r}')
    out += json.dumps(settings, indent=1, sort_keys=True).splitlines()
    return out


def main():
    lock, jars, libraries = base.verify_artifacts()
    with zipfile.ZipFile(jars['server']) as archive:
        version = json.loads(archive.read('version.json'))['pack_version']
    data_format = [version['data_major'], version['data_minor']]
    build = lab.LOCAL / NAME
    build.mkdir(parents=True, exist_ok=True)
    report = build / 'report.json'
    report.unlink(missing_ok=True)
    subprocess.run(fast_bins.command('horizon-client'), cwd=lab.ROOT,
                   check=True, capture_output=True)
    metadata = json.loads(subprocess.check_output(['cargo', 'metadata', '--no-deps', '--format-version', '1'],
                                                  cwd=lab.ROOT, text=True))
    binary = Path(metadata['target_directory']) / 'fast' / ('horizon-client.exe' if os.name == 'nt' else 'horizon-client')
    dependencies = os.pathsep.join(map(str, [jars['server'], *libraries]))
    # Each server exits just after startup. Stop at the JVM's first compilation tier.
    vanilla_server = ['java', '-Xmx2g', '-XX:TieredStopAtLevel=1', '-Duser.timezone=UTC', '-cp', dependencies, 'net.minecraft.server.Main',
                      'nogui']
    horizon_server = [binary, '--resources', lab.RESOURCES, '--dedicated', '--nogui']
    vanilla, horizon = [], []
    # Overlap the two servers, keeping each side's starts (including reopens) in order.
    with ThreadPoolExecutor(1) as pool:
        for case in CASES:
            other = pool.submit(run_case, 'horizon', horizon_server, build, case, data_format)
            vanilla += run_case('vanilla', vanilla_server, build, case, data_format)
            horizon += other.result()
    (build / 'vanilla.txt').write_text('\n'.join(vanilla) + '\n', encoding='utf-8')
    (build / 'horizon.txt').write_text('\n'.join(horizon) + '\n', encoding='utf-8')
    if vanilla != horizon:
        import difflib
        diff = '\n'.join(difflib.unified_diff(vanilla, horizon, 'vanilla', 'horizon', n=2, lineterm=''))
        raise AssertionError(f'world settings differ (see {build}/vanilla.txt and horizon.txt):\n' + diff[:6000])
    if not any('minecraft:flat' in l for l in vanilla) or not any(l.startswith('ERROR: ') for l in vanilla):
        raise AssertionError(f'vanilla made no flat world or logged no error (see {build})')
    if '"minecraft:glass"' not in '\n'.join(vanilla[vanilla.index('# pack-preset'):
                                                   vanilla.index('# disabled-preset')]):
        raise AssertionError('vanilla did not use the selected datapack preset')
    if 'spawn bonus chests: 0' not in vanilla or 'spawn bonus chests: 1' not in vanilla:
        raise AssertionError(f'vanilla placed no bonus chest, or one on a world that existed (see {build})')
    if vanilla.count('replaced feature sections: 1') != 1:
        raise AssertionError(f'vanilla did not place the replaced bonus-chest feature exactly once (see {build})')
    if 'global spawn log lines: 0' not in vanilla or not any(
            l.startswith('global spawn log lines: ') and not l.endswith(': 0') for l in vanilla):
        raise AssertionError(f'vanilla spawn log line is not new-world-only (see {build})')
    lab.write_json(report, dict(
        schema=1, minecraft=lock['minecraft']['version'], platform=platform.platform(),
        java=subprocess.check_output(['java', '--version'], text=True).splitlines()[0],
        cases=list(CASES), lines=len(vanilla), output_sha256=lab.digest(build / 'horizon.txt', 'sha256'),
        scope='a new dedicated-server world: level-type (flat, normal, amplified, large_biomes, '
              'single_biome_surface, selected and disabled datapack presets, unknown), a flat world\'s generator-settings, generate-structures, '
              '--bonusChest on a new (hardcore) world, on one that exists, and with bonus_chest replaced by a '
              'beacon feature, as world_gen_settings.dat and the lines logged; without structures, locate '
              'structure\'s replies and the saved chunks\' structure starts and references; with --bonusChest, '
              'the saved spawn bonus chests, the global-spawn log line count, and (replaced) beacon sections.'))
    print(f'server world gen: {len(CASES)} cases, {len(vanilla)} lines identical')


if __name__ == '__main__':
    try:
        main()
    except AssertionError as error:
        sys.exit(f'{NAME}: {error}')
