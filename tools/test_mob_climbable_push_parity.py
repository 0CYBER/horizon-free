#!/usr/bin/env python3
"""Mobs on a climbable block are not pushed, tick by tick on a dedicated server, from their first tick on.

`LivingEntity.isPushable` is false on a climbable block (`onClimbable()`, read live from the block the mob stands in),
so two mobs crowded in scaffolding stay where they are from the tick they appear, while the same two on plain ground
push apart (`Entity.push`). The same method refuses a mob whose position is not entity ticking
(`ServerLevel.isPositionEntityTicking`, mobs never overriding `isAlwaysTicking`), unless its species
replaces `isPushable` without calling super: `Parrot` (a plain true) and `AbstractHorse` (`!isVehicle`,
the equines) bypass the gate. The edge cases put a ticking zombie pusher in the forced chunk (0, 0)
against targets just across x=16 in chunk (1, 0) -- loaded at the forced ticket's level-32 ring, so
block ticking but never entity ticking: an ordinary zombie target takes no push motion, while the
parrot and horse targets take the pusher's push east (their own Motion, since they never tick there).

A vanilla dedicated server and Horizon's (`horizon-client --dedicated --nogui`) each load a copy of one flat world
vanilla generated first. Ticking is frozen, the cases are built (mobs with no movement speed, so no random goal
moves them; each in a sealed cell), and
the server steps one tick at a time; after each step every case mob's exact Pos and Motion are read with
`data get`. The transcripts must match vanilla's (the oracle) line for line, and vanilla's must show the push on
plain ground and none in scaffolding.
"""
import re
import sys
import time

try:
    from . import test_locator_bar_parity as locator
    from .test_dedicated_server_parity import Server
except ImportError:
    import test_locator_bar_parity as locator
    from test_dedicated_server_parity import Server

NAME = 'mob-climbable-push-parity'
TICKS = 6
# (tag, summon) for each case's mobs; the floor of the flat world is at y -61, so feet stand at -60.
MOB = 'minecraft:zombie'
# With their AI (a NoAI mob never travels, so a push never moves it) but no speed; each case is sealed in a glass
# cell one block wide, so a random stroll finds nowhere to go and never makes them jump (MoveControl). Zombies have
# no FloatGoal, and it is night, so none burns.
NBT = ('Silent:1b,PersistenceRequired:1b,IsBaby:0b,CanPickUpLoot:0b,'
       'attributes:[{id:"minecraft:movement_speed",base:0.0d}]')
# The cross-border targets never tick (their chunk is not entity ticking), so
# nothing in them moves on its own; NoAI just keeps a stray spawn tick still.
EDGE_NBT = ('Silent:1b,PersistenceRequired:1b,NoAI:1b,'
            'attributes:[{id:"minecraft:movement_speed",base:0.0d}]')
SETUP = [
    'time set 18000',
    *(f'fill {x - 1} -61 3 {x + 1} -57 5 minecraft:glass hollow' for x in (2, 6)),
    # Sealed cells straddling the x=16 chunk border, one row per edge case;
    # the interior is blocks x=15 (entity ticking) and x=16 (loaded only).
    *(f'fill 14 -61 {z - 1} 17 -57 {z + 1} minecraft:glass hollow' for z in (4, 8, 12)),
    # Plain ground: two mobs 0.05 apart push each other apart.
    f'summon {MOB} 2.5 -60 4.5 {{{NBT},Tags:["ground_a"]}}',
    f'summon {MOB} 2.5 -60 4.55 {{{NBT},Tags:["ground_b"]}}',
    # The same pair inside scaffolding: neither is pushable.
    'setblock 6 -60 4 minecraft:scaffolding[bottom=false,distance=0]',
    f'summon {MOB} 6.5 -60 4.5 {{{NBT},Tags:["scaffold_a"]}}',
    f'summon {MOB} 6.5 -60 4.55 {{{NBT},Tags:["scaffold_b"]}}',
    # Cross-border pairs: a ticking zombie pusher in chunk (0, 0) overlapping a
    # target in chunk (1, 0), 0.25 apart (0.7 for the horse's wider body). The
    # ordinary target must refuse the push; parrot and horse must take it.
    f'summon {MOB} 15.8 -60 4.5 {{{NBT},Tags:["edge_zombie_a"]}}',
    f'summon {MOB} 16.05 -60 4.5 {{{NBT},Tags:["edge_zombie_b"]}}',
    f'summon {MOB} 15.8 -60 8.5 {{{NBT},Tags:["edge_parrot_a"]}}',
    f'summon minecraft:parrot 16.05 -60 8.5 {{{EDGE_NBT},Tags:["edge_parrot_b"]}}',
    f'summon {MOB} 15.4 -60 12.5 {{{NBT},Tags:["edge_horse_a"]}}',
    f'summon minecraft:horse 16.1 -60 12.5 {{{EDGE_NBT},Tags:["edge_horse_b"]}}',
]
TAGS = ['ground_a', 'ground_b', 'scaffold_a', 'scaffold_b',
        'edge_zombie_a', 'edge_zombie_b', 'edge_parrot_a', 'edge_parrot_b', 'edge_horse_a', 'edge_horse_b']
NUMBER = re.compile(r'(-?[0-9][0-9.E-]*)d')


def run(label, command, world, build):
    directory = build / label
    locator.server_dir(directory, world)
    server = Server(command, directory, label)
    lines = []
    try:
        server.wait_for(r'Done \(', timeout=600)
        server.console('tick freeze')
        server.console('forceload add 0 0 15 15')
        server.console('say READY')
        server.wait_for(r'READY', timeout=120)
        time.sleep(3)
        # Chunk (1, 0) must be loaded before the edge cells are built in it:
        # `if block` answers in a loaded chunk, entity ticking or not.
        deadline = time.time() + 120
        serial = 0
        while True:
            serial += 1
            begin = len(server.lines)
            server.console('execute if block 16 -61 4 grass_block')
            server.console(f'say EDGECHUNK{serial}')
            server.wait_for(rf'EDGECHUNK{serial}\b', timeout=120)
            if any('Test passed' in line for line in server.lines[begin:]):
                break
            assert time.time() < deadline, f'{label}: chunk (1, 0) did not load'
            time.sleep(0.2)
        for command in SETUP:
            server.console(command)
        for tick in range(TICKS + 1):
            if tick:
                server.console('tick step 1')
                time.sleep(1.0)
            start = len(server.lines)
            for tag in TAGS:
                for path in ('Pos', 'Motion'):
                    server.console(f'data get entity @e[tag={tag},limit=1] {path}')
            server.console(f'say END {tick}')
            server.wait_for(rf'END {tick}\b', timeout=120)
            answers = [l.split('entity data:', 1)[1] for l in server.lines[start:] if 'entity data:' in l]
            if len(answers) != 2 * len(TAGS):
                raise AssertionError(f'{label}: tick {tick}: {len(answers)} answers, expected {2 * len(TAGS)}')
            for i, tag in enumerate(TAGS):
                pos, motion = (' '.join(NUMBER.findall(a)) for a in answers[2 * i:2 * i + 2])
                lines.append(f'tick {tick} {tag} pos {pos} motion {motion}')
    finally:
        server.stop()
    return lines


def values(lines, tick, tag):
    line = next(l for l in lines if l.startswith(f'tick {tick} {tag} '))
    parts = line.split()
    return [float(v) for v in parts[4:7]], [float(v) for v in parts[8:11]]


def proves(vanilla):
    """Why vanilla's transcript does not show what this harness is for, or None."""
    (ground_a, _), (ground_b, _) = values(vanilla, TICKS, 'ground_a'), values(vanilla, TICKS, 'ground_b')
    if abs(ground_b[2] - ground_a[2]) <= 0.0501:
        return 'the mobs on plain ground did not push apart'
    for tag, z in (('scaffold_a', 4.5), ('scaffold_b', 4.55)):
        if abs(values(vanilla, TICKS, tag)[0][2] - z) > 1e-9:
            return f'{tag} moved in scaffolding'
    # The ordinary mob across the entity-ticking border refuses the ticking
    # pusher (no motion at all); the parrot and horse take its push east --
    # their Motion grows even though, unticked, their Pos never moves.
    pos, motion = values(vanilla, TICKS, 'edge_zombie_b')
    if abs(pos[0] - 16.05) > 1e-9 or any(abs(v) > 1e-9 for v in motion):
        return f'the ordinary mob outside entity-ticking chunks took the push: pos {pos} motion {motion}'
    for tag in ('edge_parrot_b', 'edge_horse_b'):
        if values(vanilla, TICKS, tag)[1][0] <= 0:
            return f'{tag} took no push motion from the ticking pusher across the border'
    return None


def main():
    lock, build, vanilla_server, horizon_server, _client = locator.sides(NAME)
    world = locator.generate_world(vanilla_server, build)
    vanilla = run('vanilla', vanilla_server, world, build)
    why = proves(vanilla)
    if why:
        raise AssertionError(f'vanilla is no proof: {why}:\n' + '\n'.join(vanilla))
    horizon = run('horizon', horizon_server, world, build)
    for label, lines in (('vanilla', vanilla), ('horizon', horizon)):
        (build / f'{label}.txt').write_text('\n'.join(lines) + '\n', encoding='utf-8')
    if vanilla != horizon:
        differ = [f'- {v}\n+ {h}' for v, h in zip(vanilla, horizon) if v != h]
        raise AssertionError(f'{len(differ)} lines differ from vanilla:\n' + '\n'.join(differ[:20]))
    print(f'mob climbable push: {len(vanilla)} lines identical')


if __name__ == '__main__':
    try:
        main()
    except AssertionError as error:
        sys.exit(f'{NAME}: {error}')
