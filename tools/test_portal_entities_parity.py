#!/usr/bin/env python3
"""Every kind of entity through a Nether portal, tick by tick, on Mojang's dedicated server and on Horizon's.

Both servers get the same scene: a flat world, eight pairs of linked portals, and ticks that are stepped one at a
time. After each tick the harness asks the console which level each entity is in, and for its `Pos`, `Motion`,
`PortalCooldown` and `Tags`. All of them have to be the same on both.

- slowly: put into the portal at 0.3 blocks a tick, from the Overworld into the Nether, whose tick comes later in the
  same server tick, and back. Once more with a younger boat in the level, as Horizon ticks each kind by itself.
- fast: a projectile at 2.6 blocks a tick through the portal, with a wall or a husk right behind it or a husk before
  it: it goes through or hits, whichever comes first. The husk's health tells. Once more with nothing there, out of the
  chunks that tick.

  test_portal_entities_parity.py [--binary HORIZON] [--out DIR] [--only KIND,KIND]
"""
import argparse
import json
import os
import re
import shutil
import subprocess
import time
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path

try:
    from . import fast_bins, lab, test_rust_parity as base
    from .test_dedicated_server_parity import Server, free_port, game_time
    from .test_server_world_gen_parity import escape
except ImportError:
    import fast_bins
    import lab
    import test_rust_parity as base
    from test_dedicated_server_parity import Server, free_port, game_time
    from test_server_world_gen_parity import escape

OVERWORLD, NETHER = LEVELS = ('minecraft:overworld', 'minecraft:the_nether')
LANES = 8
# The inner lower corner of each lane's portal, two blocks wide along x and three high. A lane is 64 blocks of the
# Nether from the next, so that a portal only finds its own.
CORNER = {OVERWORLD: lambda lane: (4096 + 512 * lane, 101, 4096), NETHER: lambda lane: (512 + 64 * lane, 101, 512)}

DRIFT = 'Motion:[0.0d,0.0d,0.3d]'
FLOATS = 'NoGravity:1b,' + DRIFT
FIREBALL = 'acceleration_power:0.0d,' + DRIFT
STONE = '{id:"minecraft:stone",count:1}'
SLOWLY = {
    'ender_pearl': FLOATS, 'snowball': FLOATS, 'egg': FLOATS, 'experience_bottle': FLOATS, 'splash_potion': FLOATS,
    'lingering_potion': FLOATS, 'arrow': FLOATS, 'spectral_arrow': FLOATS, 'trident': FLOATS,
    'small_fireball': FIREBALL, 'fireball': FIREBALL, 'wither_skull': FIREBALL, 'dragon_fireball': FIREBALL,
    'wind_charge': FIREBALL, 'breeze_wind_charge': FIREBALL, 'shulker_bullet': FLOATS + ',Steps:20',
    'firework_rocket': 'LifeTime:100,ShotAtAngle:1b,' + DRIFT, 'llama_spit': FLOATS, 'eye_of_ender': DRIFT,
    'item': FLOATS + ',Item:' + STONE, 'experience_orb': FLOATS + ',Value:3s', 'tnt': FLOATS + ',fuse:80s',
    'falling_block': FLOATS + ',Time:1,BlockState:{Name:"minecraft:sand"}', 'end_crystal': 'ShowBottom:0b',
    'armor_stand': DRIFT, 'chicken': 'NoAI:1b', 'villager': 'NoAI:1b', 'minecart': FLOATS, 'hopper_minecart': FLOATS,
    'tnt_minecart': FLOATS, 'oak_boat': FLOATS, 'oak_chest_boat': FLOATS, 'block_display': 'width:1.0f',
    'area_effect_cloud': 'Duration:200,Radius:1.0f,Age:0', 'marker': 'data:{}',
}
FAST = {
    'ender_pearl': '', 'snowball': '', 'egg': '', 'splash_potion': '', 'arrow': '', 'trident': '',
    'small_fireball': 'acceleration_power:0.0d,', 'fireball': 'acceleration_power:0.0d,',
    'wind_charge': 'acceleration_power:0.0d,', 'shulker_bullet': 'NoGravity:1b,Steps:20,',
    'firework_rocket': 'LifeTime:100,ShotAtAngle:1b,',
}
# Not a zombie, which burns in the sun.
HUSK = '{NoAI:1b,Silent:1b,NoGravity:1b,PortalCooldown:1000,Tags:["%s"]}'
PROPERTIES = {
    'server-ip': '127.0.0.1', 'online-mode': 'false', 'white-list': 'false', 'level-type': 'minecraft:flat',
    'level-seed': '1', 'generate-structures': 'false', 'view-distance': '2', 'simulation-distance': '2',
    'spawn-protection': '0', 'pause-when-empty-seconds': '-1', 'max-tick-time': '-1', 'difficulty': 'easy',
}


class World:
    def __init__(self, command, out, label):
        directory = out / label
        shutil.rmtree(directory, ignore_errors=True)
        directory.mkdir(parents=True)
        properties = dict(PROPERTIES, **{'server-port': str(free_port())})
        (directory / 'server.properties').write_text(
            ''.join(f'{k}={escape(v)}\n' for k, v in properties.items()), encoding='iso-8859-1')
        (directory / 'eula.txt').write_text('eula=true\n')
        self.server, self.marks = Server(command, directory, label), 0

    def __call__(self, *commands, timeout=120):
        """What the console answers to the commands."""
        return self.answers([commands], timeout)[0]

    def answers(self, groups, timeout=120):
        """One answer per command group, including empty answers. Only wait for the last marker."""
        batch, marks = [], []
        for commands in groups:
            self.marks += 1
            marks.append(f'portal-mark-{self.marks}.')
            batch.extend(commands)
            batch.append('say ' + marks[-1])
        begin = len(self.server.lines)
        self.server.console('\n'.join(batch))
        try:
            self.server.wait_for(re.escape(marks[-1]) + '$', timeout, start=begin)
        except AssertionError as error:
            raise AssertionError(f'{self.server.log_path.name}: no answer to {groups} in {timeout} s') from error
        lines = iter(self.server.lines[begin:])
        answers = []
        for commands, mark in zip(groups, marks, strict=True):
            answer = []
            for line in lines:
                if line.endswith(mark):
                    break
                answer.append(line)
            else:
                raise AssertionError(f'{self.server.log_path.name}: missing {mark} after {commands}')
            answers.append(answer)
        return answers

    def step(self, ticks=1):
        until = game_time(self.server) + ticks
        self(f'tick step {ticks}')
        deadline = time.monotonic() + 60
        while game_time(self.server) < until:
            assert time.monotonic() < deadline, f'{self.server.log_path.name}: the ticks were not stepped'

    def build(self):
        self('gamerule spawn_mobs false', 'gamerule advance_time false', 'gamerule advance_weather false',
             'gamerule random_tick_speed 0')
        corners = [(level, *CORNER[level](lane)) for level in LEVELS for lane in range(LANES)]
        for level, x, _, z in corners:
            self(f'execute in {level} run forceload add {x - 9} {z - 9} {x + 9} {z + 9}')
        deadline = time.monotonic() + 300
        for level, x, y, z in corners:
            for cx, cz in ((x - 9, z - 9), (x - 9, z + 9), (x + 9, z - 9), (x + 9, z + 9)):
                while not any('Test passed' in line for line in self(f'execute in {level} if loaded {cx} {y} {cz}')):
                    assert time.monotonic() < deadline, f'{level}: the chunk at {cx} {cz} did not load'
        for level, x, y, z in corners:
            self(*(f'execute in {level} run {command}' for command in (
                f'fill {x - 8} {y - 1} {z - 8} {x + 9} {y + 6} {z + 8} air',
                f'fill {x - 8} {y - 2} {z - 8} {x + 9} {y - 2} {z + 8} obsidian',
                f'fill {x - 1} {y - 1} {z} {x + 2} {y + 3} {z} obsidian',
                f'fill {x} {y} {z} {x + 1} {y + 2} {z} nether_portal[axis=x]')))
        self('tick freeze')

    def front_row(self, way):
        """Takes the chunks before the Overworld's portals from the ones that tick (`remove`), or back to them (`add`).
        The portals stand in the first row of theirs."""
        for x, _, z in map(CORNER[OVERWORLD], range(LANES)):
            self(f'execute in {OVERWORLD} run forceload {way} {x - 9} {z - 9} {x + 9} {z - 9}')
        self.step(3)

    def summon(self, level, kind, at, nbt):
        answer = self(f'execute in {level} run summon minecraft:{kind} {" ".join(map(str, at))} {nbt}')
        assert any('Summoned' in line for line in answer), f'{kind} was not summoned: {answer}'

    def clear(self):
        self(*(f'execute in {level} run kill @e[type=!player,distance=0..]' for level in LEVELS))
        self.step(3)

    def read(self, tags):
        """Read all lanes while frozen. Keep the first entity per tag in level order, or None once gone."""
        queries = [(tag, level) for tag in tags for level in LEVELS]
        answers = self.answers([(f'execute in {level} run data get entity @e[tag={tag},limit=1,distance=0..]',)
                                for tag, level in queries])
        found = dict.fromkeys(tags)
        for (tag, level), lines in zip(queries, answers, strict=True):
            if found[tag] is not None:
                continue
            for line in lines:
                if (at := line.find('has the following entity data: ')) >= 0:
                    found[tag] = dict(level=level, **fields(line[at:]))
                    break
        return found

    def follow(self, lanes, ticks):
        """What each lane's entity, and the health of its husk if it has one, is after each of so many single ticks."""
        seen = {name: [] for name in lanes}
        tags = [f'{prefix}{lane}' for lane in range(len(lanes)) for prefix in ('t', 'h')]
        for _ in range(ticks):
            self.step()
            entities = self.read(tags)
            for lane, name in enumerate(lanes):
                entity, husk = entities[f't{lane}'], entities[f'h{lane}']
                seen[name].append(dict(entity=entity, husk=husk and husk['Health']))
        self.clear()
        return seen


def fields(data):
    def numbers(name):
        found = re.search(rf'\b{name}: \[([^\]]*)\]', data)
        return found and [float(v.rstrip('d')) for v in found.group(1).split(', ')]

    def number(name):
        found = re.search(rf'\b{name}: (-?[\d.]+)', data)
        return found and float(found.group(1))
    tags = re.search(r'\bTags: \[([^\]]*)\]', data)
    return dict(Pos=numbers('Pos'), Motion=numbers('Motion'), PortalCooldown=number('PortalCooldown'),
                Health=number('Health'), Tags=tags and tags.group(1))


def groups(kinds):
    kinds = list(kinds)
    return (kinds[at:at + LANES] for at in range(0, len(kinds), LANES))


def run(command, out, label, only):
    world, seen = World(command, out, label), {}
    slowly = {k: v for k, v in SLOWLY.items() if not only or k in only}
    fast = {k: v for k, v in FAST.items() if not only or k in only}
    try:
        world.server.wait_for(r'Done \(')
        world.build()
        # First of all, since a trip from the Nether keeps the chunks around its end ticking for 300 ticks.
        world.front_row('remove')
        for kinds in groups(fast):
            lanes = []
            for lane, kind in enumerate(kinds):
                x, y, z = CORNER[OVERWORLD](lane)
                nbt = f'{{{fast[kind]}Motion:[0.0d,0.0d,-2.6d],Tags:["t{lane}"]}}'
                world.summon(OVERWORLD, kind, (x + 1.0, y + 1.0, z + 1.5), nbt)
                lanes.append(f'{kind} at 2.6 blocks a tick, out of the chunks that tick')
            seen.update(world.follow(lanes, 3))
        world.front_row('add')
        for level, younger in ((OVERWORLD, False), (NETHER, False), (OVERWORLD, True)):
            for kinds in groups(slowly):
                lanes = []
                for lane, kind in enumerate(kinds):
                    x, y, z = CORNER[level](lane)
                    world.summon(level, kind, (x + 1.0, y + 0.2, z + 0.5), f'{{{slowly[kind]},Tags:["t{lane}"]}}')
                    lanes.append(f'{kind} from {level}' + (', with a younger boat' if younger else ''))
                if younger:
                    x, y, z = CORNER[level](0)
                    world.summon(level, 'oak_boat', (x + 6.5, y - 1.0, z + 6.5), '{}')
                seen.update(world.follow(lanes, 6))
        for scene in ('a wall behind', 'a husk behind', 'a husk before'):
            for kinds in groups(fast):
                lanes = []
                for lane, kind in enumerate(kinds):
                    x, y, z = CORNER[OVERWORLD](lane)
                    behind = 'obsidian' if scene == 'a wall behind' else 'air'
                    world(f'execute in {OVERWORLD} run fill {x} {y} {z + 1} {x + 1} {y + 2} {z + 1} {behind}')
                    before = scene == 'a husk before'
                    if scene != 'a wall behind':
                        husk = (x + 1.0, y + 0.0, z + (-0.6 if before else 1.6))
                        world.summon(OVERWORLD, 'husk', husk, HUSK % f'h{lane}')
                    start = (x + 1.0, y + 1.0, z - (2.0 if before else 1.0))
                    nbt = f'{{{fast[kind]}Motion:[0.0d,0.0d,2.6d],Tags:["t{lane}"]}}'
                    world.summon(OVERWORLD, kind, start, nbt)
                    lanes.append(f'{kind} at 2.6 blocks a tick, {scene}')
                seen.update(world.follow(lanes, 3))
        return seen
    finally:
        world.server.stop()


def same(a, b):
    if isinstance(a, dict) and isinstance(b, dict):
        return a.keys() == b.keys() and all(same(a[k], b[k]) for k in a)
    if isinstance(a, list) and isinstance(b, list):
        return len(a) == len(b) and all(map(same, a, b))
    if isinstance(a, float) and isinstance(b, float):
        return abs(a - b) <= 1e-6
    return a == b


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument('--binary', type=Path, help='prebuilt Horizon server (otherwise build fast)')
    parser.add_argument('--out', type=Path, default=lab.LOCAL / 'portal-entities-parity')
    parser.add_argument('--only', type=lambda kinds: kinds.split(','), help='just these kinds of entity')
    args = parser.parse_args()
    if unknown := set(args.only or ()) - {*SLOWLY, *FAST}:
        parser.error(f'no such kinds of entity here: {", ".join(sorted(unknown))}')
    lock, jars, libraries = base.verify_artifacts()
    if args.binary:
        binary = args.binary.resolve(strict=True)
    else:
        subprocess.run(fast_bins.command('horizon-client'), cwd=lab.ROOT, check=True)
        metadata = json.loads(subprocess.check_output(
            ['cargo', 'metadata', '--no-deps', '--format-version', '1'], cwd=lab.ROOT, text=True))
        binary = Path(metadata['target_directory']) / 'fast' / (
            'horizon-client.exe' if os.name == 'nt' else 'horizon-client')
    out = args.out.resolve()
    out.mkdir(parents=True, exist_ok=True)
    classpath = os.pathsep.join(map(str, [jars['server'], *libraries]))
    commands = {'vanilla': ['java', '-Xmx2g', '-cp', classpath, 'net.minecraft.server.Main', 'nogui'],
                'horizon': [binary, '--resources', lab.RESOURCES.resolve(), '--dedicated', '--nogui']}
    with ThreadPoolExecutor() as sides:
        running = {label: sides.submit(run, command, out, label, args.only) for label, command in commands.items()}
        results = {label: side.result() for label, side in running.items()}
    failures = []
    for name, vanilla in results['vanilla'].items():
        ticks = zip(vanilla, results['horizon'][name], strict=True)
        failures += [dict(entity=name, tick=tick, vanilla=v, horizon=h)
                     for tick, (v, h) in enumerate(ticks, 1) if not same(v, h)]
    lab.write_json(out / 'report.json', {'schema': 1, 'minecraft': lock['minecraft']['version'], 'results': results,
                                         'failures': failures})
    for failure in failures:
        print(json.dumps(failure), flush=True)
    differ = {failure['entity'] for failure in failures}
    count = len(results['vanilla'])
    assert not failures, f'{len(differ)} of {count} trips differ; see {out}'
    print(f'{count} trips are the same on both servers, tick by tick')


if __name__ == '__main__':
    main()
