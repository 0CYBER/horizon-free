"""`ride any entity`: `/ride` seats a player on every kind of entity that is saved, and sets them down again."""

GROUP = 'ride any entity'

KINDS = [(kind, '') for kind in (
    'cushion', 'end_crystal', 'arrow', 'trident', 'snowball', 'egg', 'experience_bottle', 'ender_pearl', 'wind_charge',
    'shulker_bullet', 'llama_spit', 'fireball', 'small_fireball', 'dragon_fireball', 'wither_skull', 'ender_dragon',
    'item_frame', 'painting', 'evoker_fangs')]
# The oracle's player picks nothing up, so nothing here may be used up by a touch.
KINDS += [('item', 'Item:{id:"stone",count:1},PickupDelay:32767s'), ('experience_orb', 'Count:30000,Value:1'),
          ('firework_rocket', 'LifeTime:400'), ('area_effect_cloud', 'Duration:400'), ('tnt', 'fuse:400s'),
          ('falling_block', 'BlockState:{Name:"stone"},Time:1')]


def cases(cmd, setup):
    """`Entity.startRiding` refuses only a vehicle that is never saved or takes no passenger (`couldAcceptPassenger`).
    `Entity.positionRider` seats the player on the type's passenger attachment, and `LivingEntity.dismountVehicle`
    puts them on top of the vehicle's box, or up to the height of one that was removed."""
    vehicle, mob = '@e[tag=ra_v,limit=1]', '@e[tag=ra_m,limit=1]'
    pos = cmd('/data get entity @s Pos')
    floor = '/fill 0 219 12 16 219 28 minecraft:'
    ops = setup('/fill 0 219 12 16 232 28 minecraft:air', floor + 'stone', '/gamemode creative @s')

    def board(kind, nbt):
        # An orb drifts to the player, by a little more or less from run to run.
        seat = setup('/data get entity @s Pos') if kind == 'experience_orb' else [pos]
        extra = f',{nbt}' if nbt else ''
        return setup('/tp @s 4.5 220 20.5',
                     f'/summon {kind} 8.5 220 20.5 {{NoGravity:1b,NoAI:1b,Tags:["ra_v"]{extra}}}') + [
            cmd(f'/ride @s mount {vehicle}', expect_result=1), {'op': 'tick', 'n': 2}, *seat]

    clear = setup('/kill @e[type=!player]') + [{'op': 'tick', 'n': 2}]
    for kind, nbt in KINDS:
        ops += board(kind, nbt)
        ops += [cmd(f'/ride @s mount {vehicle}'),
                cmd(f'/execute as {vehicle} on passengers if entity @s[type=player]', expect_result=1),
                cmd('/ride @s dismount', expect_result=1)]
        if kind == 'experience_orb':
            # A mob that ticks before its vehicle follows a tick late.
            ops += clear
            continue
        ops += [pos]
        ops += setup('/summon pig 12.5 220 20.5 {NoAI:1b,Silent:1b,Tags:["ra_m"]}')
        ops += [cmd(f'/ride {mob} mount {vehicle}', expect_result=1), {'op': 'tick', 'n': 2},
                cmd(f'/data get entity {mob} Pos')] + clear
    # A mob that has a vehicle attachment of its own gets off on top, not where it sat.
    for kind in ('cushion', 'tnt', 'item'):
        ops += setup(f'/summon {kind} 8.5 220 20.5 {{NoGravity:1b,Tags:["ra_v"],{dict(KINDS)[kind]}}}'.replace(',}', '}'),
                     '/summon zombie 12.5 220 20.5 {NoAI:1b,Silent:1b,PersistenceRequired:1b,Tags:["ra_m"]}')
        ops += [cmd(f'/ride {mob} mount {vehicle}', expect_result=1), {'op': 'tick', 'n': 2},
                cmd(f'/data get entity {mob} Pos'), cmd(f'/ride {mob} dismount', expect_result=1),
                cmd(f'/data get entity {mob} Pos')] + clear
    # A vehicle that goes away sets its rider down: a seat on a flat one is below the floor.
    for kind in ('item', 'arrow', 'firework_rocket', 'end_crystal', 'cushion'):
        ops += board(kind, dict(KINDS)[kind])
        ops += [*setup(f'/kill {vehicle}'), {'op': 'tick', 'n': 3}, pos] + clear
    for kind in ('marker', 'ominous_item_spawner'):
        ops += setup(f'/summon {kind} 8.5 220 20.5 {{Tags:["ra_v"]}}')
        ops += [cmd(f'/ride @s mount {vehicle}')] + clear
    # A vehicle that changes level takes its rider along.
    home, nether = '/execute in overworld run tp @s 4.5 220 25.5', '/execute in the_nether run '
    settle, level = {'op': 'settle'}, cmd('/data get entity @s Dimension')
    ops += setup(nether + 'tp @s 4.5 201 20.5') + [settle] + setup(
        nether + 'fill 6 199 18 11 199 23 stone', nether + 'fill 6 200 18 11 204 23 air', nether + 'forceload add 0 16')
    for kind in ('item', 'arrow', 'end_crystal', 'cushion', 'evoker_fangs', 'area_effect_cloud'):
        ops += setup(home) + [settle] + board(kind, dict(KINDS)[kind])
        ops += [cmd(nether + f'tp {vehicle} 8.5 200 20.5', expect_result=1), settle, {'op': 'tick', 'n': 1}, level, pos,
                cmd('/ride @s dismount', expect_result=1)] + clear
    # A vehicle turned on the way turns its rider by as much.
    for kind in ('arrow', 'item', 'armor_stand'):
        ops += setup(home) + [settle] + board(kind, dict(KINDS).get(kind, ''))
        ops += setup('/rotate @s 30 10') + [
            cmd(nether + f'tp {vehicle} 8.5 200 20.5 90 20', expect_result=1), settle, {'op': 'tick', 'n': 1}, level,
            cmd('/data get entity @s Rotation')] + clear
    # One with a mob aboard takes the mob along too, and the player on the mob.
    stack = '/summon pig 12.5 220 20.5 {NoAI:1b,Silent:1b,Tags:["ra_m"]}'
    reads = [cmd(f'/execute as {mob} at @s if dimension the_nether'), cmd(f'/data get entity {mob} Pos'),
             cmd(f'/execute as {vehicle} on passengers if entity @s[type=pig]')]
    for kind in ('item', 'end_crystal', 'cushion', 'tnt'):
        ops += setup(home) + [settle] + setup(
            f'/summon {kind} 8.5 220 20.5 {{NoGravity:1b,Tags:["ra_v"],{dict(KINDS)[kind]}}}'.replace(',}', '}'), stack)
        ops += [cmd(f'/ride {mob} mount {vehicle}', expect_result=1), cmd(f'/ride @s mount {mob}', expect_result=1),
                {'op': 'tick', 'n': 2}, pos, cmd(nether + f'tp {vehicle} 8.5 200 20.5', expect_result=1), settle,
                {'op': 'tick', 'n': 1}, level, pos, *reads] + clear
    # An item merges with its neighbours as it arrives, under a mob too.
    stone = 'summon item 8.5 200 20.5 {NoGravity:1b,PickupDelay:9999s,Item:{id:"stone",count:%d},Tags:["%s"]}'
    for riders in ((), (mob,), ('@s',), (mob, '@s')):
        ops += setup(home) + [settle] + setup(
            nether + stone % (40, 'ra_i'), '/' + (stone % (3, 'ra_v')).replace(' 200 ', ' 220 '), *[stack] * (mob in riders))
        ops += [cmd(f'/ride {rider} mount {vehicle}', expect_result=1) for rider in riders]
        where = [level, pos] + [cmd(f'/data get entity {mob} Pos')] * (mob in riders)
        ops += [cmd(nether + f'tp {vehicle} 8.5 200 20.5', expect_result=1),
                cmd('/execute if entity @e[tag=ra_v]'), cmd('/data get entity @e[tag=ra_i,limit=1] Item.count'),
                *where, {'op': 'tick', 'n': 2}, cmd('/execute if entity @e[type=item]'), *where] + clear
    ops += setup(nether + 'forceload remove all', home) + [settle]
    ops += setup('/fill 7 219 20 11 224 20 obsidian', '/fill 8 220 20 10 223 20 nether_portal[axis=x]')
    for kind in ('item', 'end_crystal'):
        ops += setup(home) + [settle] + setup(
            f'/summon {kind} 9.5 220 23.5 {{NoGravity:1b,Tags:["ra_v"],{dict(KINDS)[kind]}}}'.replace(',}', '}'))
        ops += [cmd(f'/ride @s mount {vehicle}', expect_result=1), cmd(f'/tp {vehicle} 9.5 220.2 20.5'),
                {'op': 'tick', 'n': 2}, settle, {'op': 'tick', 'n': 2}, level, pos,
                cmd('/ride @s dismount', expect_result=1), pos] + clear
    for kind in ('item', 'end_crystal', 'tnt'):
        ops += setup(home) + [settle] + setup(
            f'/summon {kind} 9.5 220 23.5 {{NoGravity:1b,Tags:["ra_v"],{dict(KINDS)[kind]}}}'.replace(',}', '}'), stack)
        ops += [cmd(f'/ride {mob} mount {vehicle}', expect_result=1), cmd(f'/ride @s mount {mob}', expect_result=1),
                {'op': 'tick', 'n': 2}, cmd(f'/tp {vehicle} 9.5 220.2 20.5'), {'op': 'tick', 'n': 2}, settle,
                {'op': 'tick', 'n': 2}, level, pos, *reads] + clear
    return ops + setup(home) + [settle] + setup('/fill 0 219 12 16 224 28 air')
