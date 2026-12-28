#!/usr/bin/env python3
"""A fishing bobber against armor stands and boats on a dedicated server, against vanilla's, seen by a vanilla client.

A vanilla dedicated server and Horizon's (`horizon-client --dedicated --nogui`) each serve a copy of one flat world
vanilla generated first, with Alice an operator in survival holding a fishing rod. LocatorBarClient (a player made of
vanilla's protocol code) casts the rod ahead and down at an armor stand, a marker armor stand and a boat two and a half
blocks away (ServerboundUseItemPacket) and reels it in. `Projectile.canHitEntity` lets the bobber hook what
`Entity.canBeHitByProjectile` accepts (`isAlive() && isPickable()`; `ArmorStand.isPickable` is false for a marker), and
`FishingHook.retrieve` pulls the hooked entity 0.1 of the way to its owner (`pullEntity`). The entity each bobber hooks
(`DATA_HOOKED_ENTITY`) and the position the entity ends at are compared exactly. A final cast at the ground
checks EntitySelector.findEntities across levels and that /kill removes the bobber.
"""
import json
import re
import sys

try:
    from . import test_locator_bar_parity as locator
except ImportError:
    import test_locator_bar_parity as locator

NAME = 'fishing-hook-entities-parity'
# server_dir and generate_world write these server.properties. Peaceful: the flat world lies below y 40 and seed
# 12345 has slime chunks within the view distance, so either server may spawn a slime
# (`Slime.checkSlimeSpawnRules`) that pushes the boat off the bobber's line and kills Alice (#15323).
locator.PROPERTIES = dict(locator.PROPERTIES, gamemode='survival', difficulty='peaceful')
# Alice stands at the world spawn (0.5 -60 0.5) looking along +z; the target is 2.5 blocks ahead. The throw is
# randomised (each axis of FishingHook's velocity takes triangle(0.5, 0.0103365)): at 3.0 the bobber's second tick
# reaches the stand's front face (z=2.75) only on the faster ~80% of throws, and a slower one starts its third tick
# inside the box ProjectileUtil.computeMargin has grown, where AABB.clip finds no hit. At 2.5 every throw enters
# the stand, and the boat, from outside on its second tick, so which entity is hooked no longer depends on a draw.
TARGET = '0.5 -60 2.5'
TARGETS = [
    ('stand', 'minecraft:armor_stand', f'minecraft:armor_stand {TARGET}'),
    ('marker', 'minecraft:armor_stand', f'minecraft:armor_stand {TARGET} {{Marker:1b}}'),
    ('boat', 'minecraft:oak_boat', f'minecraft:oak_boat {TARGET}'),
]
# one_player waits on game time. Keep the minimum ticks per step and run them faster.
SCRIPT = [('setup', ['cmd Alice tick rate 80', 'hooks on', 'chat on',
                     'cmd Alice give @s minecraft:fishing_rod'])]
for name, kind, summon in TARGETS:
    SCRIPT += [
        (f'{name}-summon', [f'cmd Alice kill @e[type={kind}]', f'cmd Alice summon {summon}']),
        (f'{name}-cast', ['use Alice 30']),
        (f'{name}-reel', ['use Alice 30']),
        (f'{name}-position', [f'cmd Alice data get entity @e[type={kind},limit=1] Pos']),
    ]

BOBBER = '@e[type=minecraft:fishing_bobber]'
NEAR = '@e[type=minecraft:fishing_bobber,distance=..32]'
SCRIPT += [
    ('clear-boat', ['cmd Alice kill @e[type=minecraft:oak_boat]']),
    ('ground-cast', ['use Alice 60']),
    ('selectors', [
        f'cmd Alice execute if entity {BOBBER}',
        f'cmd Alice execute as {NEAR} at @s if entity @s[type=fishing_bobber]',
        f'cmd Alice execute in minecraft:the_nether unless entity {NEAR}',
        f'cmd Alice execute in minecraft:the_nether if entity {BOBBER}',
    ]),
    ('remove', [f'cmd Alice kill {BOBBER}', f'cmd Alice execute unless entity {BOBBER}']),
]


def shown(lines):
    """What each bobber hooked, and the position each target ended at (a boat's to a hundredth: its own
    ground friction is not under test)."""
    out = []
    for line in lines:
        parts = line.split(' ', 3)
        if len(parts) < 3 or parts[1] == 'step=setup':
            continue
        if parts[2] == 'hooked':
            out.append(line)
        elif parts[1] in ('step=selectors', 'step=remove') and parts[2] == 'chat':
            message = json.loads(parts[3])
            key = message.get('translate', '') if isinstance(message, dict) else ''
            prefix = f'{parts[0]} {parts[1]}'
            if key == 'commands.execute.conditional.pass_count':
                count = message['with'][0]
                out.append(f'{prefix} count {count["text"] if isinstance(count, dict) else count}')
            elif key == 'commands.execute.conditional.pass':
                out.append(f'{prefix} absent')
            elif key == 'commands.kill.success.single':
                out.append(f'{prefix} killed')
        elif parts[2] == 'chat' and 'commands.data.entity.query' in line:
            position = [float(v) for v in re.findall(r'"text":"(-?[0-9.]+)","color":"gold"', line)]
            digits = 2 if parts[1].startswith('step=boat') else None
            out.append(f'{parts[0]} {parts[1]} position ' + ' '.join(str(round(v, digits) if digits else v) for v in position))
    return out


def check(vanilla, vanilla_all):
    hooked = {line.split()[3] for line in vanilla if line.split()[2] == 'hooked'}
    if not {'minecraft:armor_stand', 'minecraft:oak_boat'} <= hooked:
        return f'vanilla hooked only {sorted(hooked)}'
    if any(line.startswith('Alice step=marker-cast hooked minecraft:armor_stand') for line in vanilla):
        return 'vanilla hooked a marker armor stand'
    positions = {line.split()[1]: line.split()[4:] for line in vanilla if line.split()[2] == 'position'}
    if positions.get('step=stand-position', [''])[-1] == '2.5' or positions.get('step=boat-position', [''])[-1] == '2.5':
        return 'vanilla did not pull the hooked entity'
    selectors = [line.removeprefix('Alice ') for line in vanilla if line.split()[2] in ('count', 'absent', 'killed')]
    if selectors != ['step=selectors count 1', 'step=selectors count 1', 'step=selectors absent',
                     'step=selectors count 1', 'step=remove killed', 'step=remove absent']:
        return f'vanilla did not select and remove the ground cast: {selectors}'
    return None


def main():
    lines = locator.one_player(NAME, SCRIPT, shown, check, 'A fishing bobber cast at an armor stand, a marker armor '
                               'stand and a boat on a dedicated server: the entity it hooks and where reeling in '
                               'leaves it; selectors and /kill on a ground cast.', step_seconds=3.0, share=True)
    print(f'fishing hook entities: {len(lines)} lines identical')


if __name__ == '__main__':
    try:
        main()
    except AssertionError as error:
        sys.exit(f'{NAME}: {error}')
