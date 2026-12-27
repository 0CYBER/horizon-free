"""Shared pieces of the `two players` groups: two survival players near one mob.

`second_join` lets a second player, Second, into both engines (the harness's own is Player). `target`
records the name of the player that `Mob.getTarget` gives, and `saved` a path of the mob's data.
"""
import hashlib
import uuid

FLOOR = 209


def mob_uuid(number):
    return str(uuid.UUID(int=(0x2B << 120) | number))


def player_uuid(name):
    """An offline player's UUID (`UUIDUtil.createOfflinePlayerUUID`)."""
    return str(uuid.UUID(bytes=hashlib.md5(f'OfflinePlayer:{name}'.encode()).digest(), version=3))


def uuid_tag(of):
    """`of`, a mob's number or a UUID, as NBT."""
    words = [(uuid.UUID(mob_uuid(of) if isinstance(of, int) else of).int >> shift) & 0xFFFFFFFF for shift in (96, 64, 32, 0)]
    return '[I;' + ','.join(str(word - (1 << 32) if word >> 31 else word) for word in words) + ']'


def tick(ticks):
    return {'op': 'players_tick', 'n': ticks}


def click(player, of, kind='attack'):
    """`of`: a mob's number, or the other player's name."""
    target = mob_uuid(of) if isinstance(of, int) else player_uuid(of)
    return {'op': 'player_click', 'player': player, 'click': kind, 'uuid': target}


def step(player):
    return {'op': 'player_step', 'player': player}


def arena(setup, seed, player='4.5 210 8.5', second='10.5 210 8.5', time=18000):
    """A walled stone room, both players at their places in survival with health to spare, equal randoms."""
    return setup('/tick unfreeze', '/kill @e[type=!player]', f'/fill 0 {FLOOR} 0 15 {FLOOR + 10} 15 air',
                 f'/fill 0 {FLOOR} 0 15 {FLOOR + 10} 15 barrier outline',
                 f'/fill 0 {FLOOR} 0 15 {FLOOR} 15 stone', f'/time set {time}', '/clear @a', '/effect clear @a',
                 '/attribute Player max_health base set 1000', '/attribute Second max_health base set 1000',
                 '/effect give @a instant_health 1 20', '/gamemode survival @a',
                 f'/tp Player {player}', f'/tp Second {second}') + [
        tick(25),
        {'op': 'sync_randoms', 'uniquifier': seed, 'entity_id': 10_000 * seed, 'level_seed': seed, 'player_seed': seed}]


def leave_arena(setup):
    return setup('/kill @e[type=!player]', '/effect clear @a', '/clear @a', '/attribute Player max_health base reset',
                 '/effect give Player instant_health 1 20') + [tick(25), {'op': 'second_leave'}] + setup(
        '/gamemode creative @s', f'/fill 0 {FLOOR} 0 15 {FLOOR + 10} 15 air', '/time set 1000')


def summon(cmd, kind, number, at, tags='', still=True):
    """A persistent mob with a known UUID that stays in place (movement speed 0) unless told."""
    speed = ',attributes:[{id:"minecraft:movement_speed",base:0.0d}]' if still else ''
    return cmd(f'/summon {kind} {at} {{UUID:{uuid_tag(number)},PersistenceRequired:1b{speed}{tags}}}', expect_result=1)


def target(number, label=''):
    return {'op': 'mob_target', 'uuid': mob_uuid(number), 'label': f'{number} {label}'.strip()}


def saved(cmd, number, path):
    return cmd(f'/data get entity {mob_uuid(number)} {path}')


def look(cmd, number, *paths):
    """Whom the mob goes for, its saved `paths`, and how each player fares."""
    return [target(number), *(saved(cmd, number, path) for path in paths),
            cmd('/data get entity Player Health'), cmd('/execute as @a[name=Second] run data get entity @s Health')]
