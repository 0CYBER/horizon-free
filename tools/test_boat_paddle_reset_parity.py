#!/usr/bin/env python3
"""Boat paddle metadata transitions through actual vanilla/Horizon servers.

Drive both paddles, stop one, stop both, resume one, then dismount without
sending a final paddle packet. Clients must receive the false transitions.
A boat with two players is driven by its first rider only: the second rider's
paddle packets leave the metadata alone. The paddle loop of `AbstractBoat.tick`
runs on the server for the boat a player drives, and its `playSound(null, ...)`
reaches every player in range, the driver too.
"""
import json

try:
    from . import test_locator_bar_parity as net
except ImportError:
    import test_locator_bar_parity as net

SCRIPT = [('setup', ['boats on', 'cmd Alice gamerule spawn_mobs false'])]
EXPECTED = []
for kind in ['oak_boat', 'birch_chest_boat', 'bamboo_raft']:
    SCRIPT.append((kind + '-setup', [
        'cmd Alice kill @e[type=!player]',
        'cmd Alice fill -5 79 -5 5 79 5 minecraft:stone',
        'cmd Alice fill -5 80 -5 5 80 5 minecraft:water',
        'cmd Alice tp @s 0.5 81 0.5',
        f'cmd Alice summon minecraft:{kind} 0.5 81 0.5',
        f'cmd Alice ride @s mount @e[type=minecraft:{kind},limit=1]',
    ]))
    for step, action, changes in [
        ('both', 'paddle Alice true true', [(11, True), (12, True)]),
        ('left', 'paddle Alice true false', [(12, False)]),
        ('stop', 'paddle Alice false false', [(11, False)]),
        ('resume', 'paddle Alice false true', [(12, True)]),
        ('dismount', 'cmd Alice ride @s dismount', [(12, False)]),
    ]:
        label = f'{kind}-{step}'
        SCRIPT.append((label, [action]))
        EXPECTED += [f'{label} {index} {str(value).lower()}' for index, value in changes]


# Two players in one boat: `ServerGamePacketListenerImpl.handlePaddleBoat`
# applies a packet only when the sender is the boat's controlling passenger
# (`player.getControlledVehicle()`), and `Entity.addPassenger` seats the first
# player in front, so the second rider's paddle packet changes no metadata.
SCRIPT.append(('two-riders-setup', [
    'join Bob',
    'cmd Alice kill @e[type=!player]',
    'cmd Alice fill -5 79 -5 5 79 5 minecraft:stone',
    'cmd Alice fill -5 80 -5 5 80 5 minecraft:water',
    'cmd Alice tp @s 0.5 81 0.5',
    'cmd Alice summon minecraft:oak_boat 0.5 81 0.5',
    'cmd Alice ride @s mount @e[type=minecraft:oak_boat,limit=1]',
    'cmd Bob ride @s mount @e[type=minecraft:oak_boat,limit=1]',
]))
SCRIPT.append(('two-riders-both', ['paddle Alice true true']))
SCRIPT.append(('two-riders-second-left', ['paddle Bob true false']))
SCRIPT.append(('two-riders-second-stop', ['paddle Bob false false']))
SCRIPT.append(('two-riders-first-right', ['paddle Alice true false']))
# The first rider gets out, leaving the second alone in the boat: the seat it
# took over is the one the boat's paddles follow now.
SCRIPT.append(('two-riders-first-out', ['cmd Alice ride @s dismount']))
SCRIPT.append(('two-riders-second-alone', ['paddle Bob true true']))
# Each client that tracks the boat records the same metadata transition, and
# the transcript groups a player's lines together (Alice joined first): the
# list is completed by the sound section below, then repeated for each player.
BOTH_PLAYERS = [('two-riders-both', 11, 'true'), ('two-riders-both', 12, 'true'),
                ('two-riders-first-right', 12, 'false'),
                ('two-riders-second-alone', 12, 'true')]

# The paddle sound: a boat in water (its box reaches below the surface, so
# `getStatus` is IN_WATER) that Alice drives while Bob is near. Each player's
# client gets the server's `entity.boat.paddle_water`, once per stroke and oar:
# the transcript keeps which players heard one, not how many.
SCRIPT.append(('sound-setup', [
    'cmd Alice kill @e[type=!player]',
    'cmd Alice fill -5 79 -5 5 79 5 minecraft:stone',
    'cmd Alice fill -5 80 -5 5 80 5 minecraft:water',
    'cmd Alice tp @s 0.5 81 0.5',
    'cmd Bob tp @s 2.5 81 0.5',
    'cmd Alice summon minecraft:oak_boat 0.5 80.5 0.5',
    'cmd Alice ride @s mount @e[type=minecraft:oak_boat,limit=1]',
    'sounds on',
]))
SCRIPT.append(('sound-paddle', ['paddle Alice true true']))
SCRIPT.append(('sound-stop', ['paddle Alice false false', 'sounds off']))
# Driving the boat changes its paddle metadata too, seen by both players.
BOTH_PLAYERS += [('sound-paddle', 11, 'true'), ('sound-paddle', 12, 'true'),
                 ('sound-stop', 11, 'false'), ('sound-stop', 12, 'false')]
EXPECTED += [f'{label} {index} {value}' for _ in ('Alice', 'Bob') for label, index, value in BOTH_PLAYERS]
PADDLE_SOUND = 'minecraft:entity.boat.paddle_water'
HEARD = [f'{player} heard {PADDLE_SOUND}' for player in ('Alice', 'Bob')]


def shown(lines):
    paddles = [f'{p[1].removeprefix("step=")} {p[3]} {p[4]}'
               for line in lines if len(p := line.split()) == 5 and p[2] == 'paddle'
               and not p[1].endswith('-setup')]
    heard = []
    for line in lines:
        p = line.split(maxsplit=3)
        if len(p) == 4 and p[2] == 'sound-wire' and 'entity.boat.paddle' in p[3]:
            event = json.loads(p[3]).get('event')
            entry = f'{p[0]} heard {event}'
            if entry not in heard:
                heard.append(entry)
    return paddles + heard


def check(native, all_lines):
    if native != EXPECTED + HEARD:
        return f'vanilla did not exercise the expected transitions and sounds: {native!r}'
    return None


def main():
    lines = net.one_player('boat-paddle-reset-parity', SCRIPT, shown, check, __doc__, step_seconds=0.75, fast=True)
    print(f'boat paddle resets: {len(lines)} metadata transitions and paddle sounds match vanilla')


if __name__ == '__main__':
    main()
