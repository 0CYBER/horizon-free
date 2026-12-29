#!/usr/bin/env python3
"""A flying projectile is pushed by the current of the water or lava it touches. Dedicated servers.

`Entity.baseTick` runs `updateFluidInteraction`, whose `EntityFluidInteraction.applyCurrentTo` adds the flow of the
water (scale 0.014) and of the lava (0.0023333, 0.007 where lava is fast) the box touches to the motion of every
entity `isPushedByFluid`. A thrown projectile (snowball) and a hurting one (wind charge) tick `baseTick` like any
entity, and nothing overrides `isPushedByFluid` for them, so a current carries them.

A vanilla dedicated server and Horizon's each load a copy of one flat world vanilla generated first. Ticking is
frozen. Each lane is a glass channel along x: a source block, then flowing water (level 1) or lava (level 2), whose
flow points +x, and a glass end. A projectile without motion (and, for the snowball and the arrow, without
gravity) waits in the flowing block. The arrow lane is the control (arrows already had the push). The servers are
stepped; after every step each projectile's exact Pos and Motion are read with `data get`. The transcripts must
match vanilla's (the oracle) line for line, and vanilla's must show every projectile moving +x.

Separate lanes compare the fall distance of an orb and an angled rocket grazing water or crossing a web, a
rocket dropping through lava, and boats sweeping through water or webs on straight and diagonal paths.
"""
import re
import sys

try:
    from . import test_locator_bar_parity as locator
    from .frozen_server_steps import force_load, step
    from .test_dedicated_server_parity import Server, game_time
except ImportError:
    import test_locator_bar_parity as locator
    from frozen_server_steps import force_load, step
    from test_dedicated_server_parity import Server, game_time

NAME = 'projectile-fluid-current-parity'
TICKS = 3
STILL = 'Motion:[0.0d,0.0d,0.0d],'
# tag, the projectile, its data, its lane's z, the fluid
LANES = [('water_arrow', 'arrow', STILL + 'NoGravity:1b,pickup:0b,', 4, 'water'),
         ('water_snowball', 'snowball', STILL + 'NoGravity:1b,', 8, 'water'),
         ('water_wind_charge', 'wind_charge', STILL, 12, 'water'),
         ('lava_wind_charge', 'wind_charge', STILL, 16, 'lava')]
NUMBER = re.compile(r'(-?[0-9][0-9.E-]*)[df]')


def channel(z, fluid):
    """A channel on the floor at y -60 from x 2 to 6 along z: glass on both sides and at both ends, the fluid's
    source at x 3, its flowing block at x 4, and stone under both."""
    flowing = 'minecraft:water[level=1]' if fluid == 'water' else 'minecraft:lava[level=2]'
    return [f'fill 1 -61 {z - 1} 7 -59 {z + 1} minecraft:glass', f'fill 3 -61 {z} 5 -61 {z} minecraft:stone',
            f'fill 3 -60 {z} 5 -59 {z} minecraft:air', f'setblock 3 -60 {z} minecraft:{fluid}',
            f'setblock 4 -60 {z} {flowing}', f'setblock 5 -60 {z} minecraft:glass']


BLOCKS = ['time set 6000', *[line for *_rest, z, fluid in LANES for line in channel(z, fluid)]]
ENTITIES = [f'summon minecraft:{kind} 4.5 -59.8 {z}.5 {{{data}Tags:["{tag}"]}}' for tag, kind, data, z, _ in LANES]


def fall_cases():
    # Keep these lanes above the channels, with all contacts inside forced chunks.
    for name, kind, x, data in [('orb', 'experience_orb', 12.875, 'Value:1,NoGravity:1b'),
                                ('rocket', 'firework_rocket', 22.9375, 'LifeTime:100,HasBeenShot:1b,ShotAtAngle:1b')]:
        for block, z in [('water', 4), ('cobweb', 8), ('air', 12), ('lava', 16)]:
            if name == 'orb' and block == 'lava':
                continue  # ExperienceOrb.tick launches it in a random direction.
            # Only the edge of the box enters the water. Start inside the lava,
            # then sample again on the tick the rocket leaves it.
            y = 201.75 if block == 'lava' else 202.125
            cell_x = int(x) + int(block == 'water')
            yield f'{name}_{block}', f'setblock {cell_x} 201 {z} minecraft:{block}', (
                f'minecraft:{kind} {x} {y} {z}.5 {{{data},Motion:[0d,-0.5d,0d],fall_distance:4d')
    for block, x in [('water', 3), ('cobweb', 19)]:
        for path, z, dz in [('straight', 20, 0), ('diagonal', 25, 4)]:
            # The diagonal's axis-ordered move misses the block. The boat's
            # second, straight block pass reaches it after counting the drop.
            yield f'boat_{block}_{path}', f'setblock {x + 3} 205 {z + dz // 2} minecraft:{block}', (
                f'minecraft:oak_boat {x}.5 205.5 {z}.5 {{Motion:[5d,-0.125d,{dz}d],fall_distance:4d')


FALL_CASES = list(fall_cases())


def read_falls(server, tick):
    tags = [tag for tag, *_ in FALL_CASES if tick <= 1 or (tick == 2 and tag == 'rocket_lava')]
    if not tags:
        return []
    start = len(server.lines)
    for tag in tags:
        server.console(f'data get entity @e[tag={tag},limit=1] fall_distance')
    game_time(server, timeout=120)
    replies = [line.split('entity data: ', 1)[1] for line in server.lines[start:] if 'entity data: ' in line]
    assert len(replies) == len(tags), (tick, tags, server.lines[start:])
    return [f'tick {tick} {tag} fall {float(value.strip().removesuffix("d"))}' for tag, value in zip(tags, replies)]


def run(label, command, world, build):
    directory = build / label
    locator.server_dir(directory, world)
    server = Server(command, directory, label)
    lines = []
    try:
        server.wait_for(r'Done \(', timeout=600)
        server.console('tick freeze')
        force_load(server, 31, 31)
        for command_line in BLOCKS:
            server.console(command_line)
        for _, block, _ in FALL_CASES:
            server.console(block)
        game_time(server, timeout=120)  # Drain the console queue while frozen.
        for command_line in ENTITIES:
            server.console(command_line)
        for tag, _, entity in FALL_CASES:
            server.console(f'summon {entity},Tags:["{tag}"]}}')
        game_time(server, timeout=120)  # Drain the console queue while frozen.
        for tick in range(TICKS + 1):
            if tick:
                step(server)
            lines.extend(read_falls(server, tick))
            start = len(server.lines)
            for tag, *_rest in LANES:
                for path in ('Pos', 'Motion'):
                    server.console(f'data get entity @e[tag={tag},limit=1] {path}')
            server.console(f'say END {tick}')
            server.wait_for(rf'END {tick}\b', timeout=120)
            answers = [l.split('INFO]: ', 1)[-1] for l in server.lines[start:]
                       if 'entity data:' in l or 'No entity was found' in l or 'Found no' in l]
            for i, (tag, *_rest) in enumerate(LANES):
                pos, motion = answers[2 * i:2 * i + 2] if len(answers) >= 2 * i + 2 else ('', '')
                if 'entity data:' not in pos:
                    lines.append(f'tick {tick} {tag} gone')
                else:
                    lines.append(f'tick {tick} {tag} pos {" ".join(NUMBER.findall(pos))}'
                                 f' motion {" ".join(NUMBER.findall(motion))}')
    finally:
        server.stop()
    return lines


def proves(vanilla):
    """Why vanilla's transcript does not show what this harness is for, or None."""
    for tag, *_rest in LANES:
        line = next(l for l in vanilla if l.startswith(f'tick {TICKS} {tag} '))
        if ' motion ' not in line:
            return f'{tag} is gone'
        if not float(line.split('motion ')[1].split()[0]) > 0.0:
            return f'the current did not push {tag}'
    falls = {(int(tick), tag): float(value) for _, tick, tag, _, value in
             (line.split() for line in vanilla if ' fall ' in line)}
    for tag, *_ in FALL_CASES:
        if falls[0, tag] != 4.0:
            return f'{tag} did not start with the supplied fall'
    for name in ('orb', 'rocket'):
        if not falls[1, name + '_water'] == 0 < falls[1, name + '_cobweb'] < 4 < falls[1, name + '_air']:
            return f'{name} did not exercise the water, web and air paths'
    if not 0 < falls[2, 'rocket_lava'] < falls[1, 'rocket_lava'] < 4:
        return 'the rocket did not damp its fall on both lava ticks'
    if not falls[1, 'boat_water_straight'] == 0 < falls[1, 'boat_water_diagonal']:
        return 'the boat paths did not distinguish early and late water contact'
    if any(falls[1, 'boat_cobweb_' + path] for path in ('straight', 'diagonal')):
        return 'a boat missed the web'
    return None


def main():
    lock, build, vanilla_server, horizon_server, _client = locator.sides(NAME)
    world = locator.generate_world(vanilla_server, build, share=True)
    vanilla = run('vanilla', vanilla_server, world, build)
    (build / 'vanilla.txt').write_text('\n'.join(vanilla) + '\n', encoding='utf-8')
    why = proves(vanilla)
    if why:
        raise AssertionError(f'vanilla is no proof: {why}:\n' + '\n'.join(vanilla))
    horizon = run('horizon', horizon_server, world, build)
    (build / 'horizon.txt').write_text('\n'.join(horizon) + '\n', encoding='utf-8')
    if vanilla != horizon:
        differ = [f'- {v}\n+ {h}' for v, h in zip(vanilla, horizon) if v != h]
        raise AssertionError(f'{len(differ)} lines differ from vanilla:\n' + '\n'.join(differ[:24]))
    print(f'projectile fluid current: {len(vanilla)} lines identical')


if __name__ == '__main__':
    try:
        main()
    except AssertionError as error:
        sys.exit(f'{NAME}: {error}')
