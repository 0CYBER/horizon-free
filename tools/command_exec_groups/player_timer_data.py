"""`player timer data`: a player's data has the live hurt, death, sleep and hunger counters."""
from pathlib import Path
import sys

sys.path.insert(0, str(Path(__file__).resolve().parent))
from _two_players import FLOOR, arena, leave_arena, tick  # noqa: E402

GROUP = 'player timer data'
FOOD = ('foodLevel', 'foodSaturationLevel', 'foodExhaustionLevel', 'foodTickTimer')


def cases(cmd, setup):
    """`LivingEntity.addAdditionalSaveData` writes `hurtTime` and `deathTime`, `Player.addAdditionalSaveData` writes
    `sleepCounter` and `FoodData.addAdditionalSaveData` the exhaustion and the timer, each as it is when a command or
    an `nbt=` selector reads it. A dead player is still found by `@a`."""
    def read(name, *keys):
        return [cmd(f'/execute as @a[name={name}] run data get entity @s {key}') for key in keys]

    ops = [{'op': 'second_join'}, *arena(setup, 32700)]
    # A hit and its ten ticks, for both players.
    for name in ('Player', 'Second'):
        ops += [*read(name, 'HurtTime'), cmd(f'/damage @a[name={name},limit=1] 1 minecraft:mob_attack'),
                *read(name, 'HurtTime'), cmd(f'/execute if entity @a[name={name},nbt={{HurtTime:10s}}]')]
        for ticks in (1, 4, 5, 1):
            ops += [tick(ticks), *read(name, 'HurtTime')]
    # Exhaustion from hunger, then the timer of a starving player.
    ops += [*setup('/effect give @a hunger 2 100'), tick(3), *read('Player', *FOOD), *read('Second', *FOOD),
            tick(40), *read('Player', *FOOD), *read('Second', *FOOD)]
    ops += [*setup('/effect give @a hunger 10 255'), tick(200), *read('Player', *FOOD), *read('Second', *FOOD),
            tick(7), *read('Player', *FOOD), *read('Second', *FOOD)]
    # The hurt time of a dead player goes on, and its body counts to 20.
    ops += [*setup('/damage @a[name=Second,limit=1] 1000 minecraft:generic'), *read('Second', 'Health', 'HurtTime')]
    for ticks in (1, 4, 6):
        ops += [tick(ticks), *read('Second', 'HurtTime')]
    ops += [{'op': 'second_respawn'}, *read('Second', 'HurtTime', 'DeathTime'), *setup('/kill @a[name=Second]'),
            *read('Second', 'DeathTime')]
    for ticks in (1, 4):
        ops += [tick(ticks), *read('Second', 'DeathTime')]
    ops += [cmd('/execute if entity @a[nbt={DeathTime:5s}]'), {'op': 'second_respawn'}, *read('Second', 'DeathTime')]
    # In bed, fed so that starving does not wake the player.
    bed = (4, FLOOR + 1, 10)
    ops += setup('/effect clear Player', '/effect give Player saturation 1 20',
                 f'/setblock {bed[0]} {bed[1]} {bed[2]} red_bed[facing=south,part=foot] strict',
                 f'/setblock {bed[0]} {bed[1]} {bed[2] + 1} red_bed[facing=south,part=head] strict')
    ops += [*read('Player', 'SleepTimer'), {'op': 'use_block', 'pos': list(bed)}]
    for ticks in (1, 9):
        ops += [tick(ticks), *read('Player', 'SleepTimer')]
    ops += [cmd('/execute if entity @a[nbt={SleepTimer:10s}]'), cmd('/damage @a[name=Player,limit=1] 1 minecraft:generic'),
            *read('Player', 'SleepTimer')]
    return ops + leave_arena(setup)
