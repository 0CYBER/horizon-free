"""`seat heights`: where interactions of any size, eyes of ender and players of any scale seat and are seated."""

GROUP = 'seat heights'


def cases(cmd, setup):
    """`Interaction.onSyncedDataUpdated` takes up the size only once it changes: until then `Entity.dimensions`, which
    seat a passenger, are 0 by 0, though `makeBoundingBox`, which sets it down, is 1 by 1.
    `EntityAttachments.scale` scales `Avatar.DEFAULT_VEHICLE_ATTACHMENT` with the player."""
    vehicle, mob = '@e[tag=sh_v,limit=1]', '@e[tag=sh_m,limit=1]'
    pos = cmd('/data get entity @s Pos')
    wait = [{'op': 'tick', 'n': 3}]
    floor = '/fill 0 219 12 16 219 28 minecraft:'
    ops = setup('/fill 0 219 12 16 232 28 minecraft:air', floor + 'stone', '/gamemode creative @s')
    clear = setup('/kill @e[type=!player]', '/tp @s 4.5 220 20.5') + [{'op': 'tick', 'n': 2}]

    def player():
        return [cmd(f'/ride @s mount {vehicle}', expect_result=1), {'op': 'tick', 'n': 2}, pos]

    def rides(kind, nbt=''):
        summon = f'/summon {kind} 8.5 220 20.5 {{NoGravity:1b,NoAI:1b,Tags:["sh_v"]{nbt}}}'
        return clear + setup(summon) + player()

    off = [cmd('/ride @s dismount', expect_result=1), pos]
    for size in ('', ',width:1f,height:1f', ',width:2f', ',height:0.5f', ',width:2f,height:2f', ',height:-1f'):
        ops += rides('interaction', size) + off
        for rider in ('zombie', 'cave_spider', 'oak_boat', 'armor_stand'):
            ops += setup(f'/summon {rider} 12.5 220 20.5 {{NoAI:1b,Silent:1b,Rotation:[0f,0f],Tags:["sh_m"]}}',
                         f'/ride {mob} mount {vehicle}')
            ops += wait + [cmd(f'/data get entity {mob} Pos')]
            ops += [cmd(f'/ride {mob} dismount', expect_result=1), cmd(f'/data get entity {mob} Pos')]
            ops += setup(f'/kill {mob}') + [{'op': 'tick', 'n': 25}]
    # A size set later counts, and still does once it is the default again.
    ops += rides('interaction')
    for height in (2, 1):
        ops += setup(f'/data merge entity {vehicle} {{height:{height}f}}') + wait + [pos]
    ops += off + rides('eye_of_ender') + off
    for scale in (0.3, 2):
        ops += rides('armor_stand', f',attributes:[{{id:"minecraft:scale",base:{scale}d}}]') + off
    # A mob gets off on top of the box, and out of a portal as if the vehicle was gone.
    portal = setup('/setblock 8 220 20 minecraft:nether_portal strict')
    for kind, nbt in (('interaction', ''), ('interaction', ',height:2f'), ('armor_stand', ''),
                      ('armor_stand', ',attributes:[{id:"minecraft:scale",base:2d}]'), ('eye_of_ender', ''),
                      ('item_display', '')):
        for block in ([], portal) if kind == 'interaction' else ([],):
            ops += clear + setup(f'/summon {kind} 8.5 220 20.5 {{NoGravity:1b,Tags:["sh_v"]{nbt}}}',
                                 '/summon zombie 12.5 220 20.5 {NoAI:1b,Silent:1b,Rotation:[0f,0f],Tags:["sh_m"]}',
                                 f'/ride {mob} mount {vehicle}') + wait + block
            ops += [cmd(f'/ride {mob} dismount', expect_result=1), cmd(f'/data get entity {mob} Pos')]
            ops += setup('/kill @e[type=!player]', '/setblock 8 220 20 minecraft:air')
    for scale in (0.5, 2, 3):
        ops += setup(f'/attribute @s scale base set {scale}')
        for kind in ('pig', 'horse', 'camel', 'happy_ghast', 'oak_boat', 'oak_chest_boat', 'minecart', 'cushion',
                     'armor_stand', 'item_display', 'interaction', 'end_crystal'):
            ops += rides(kind) + setup('/ride @s dismount')
    # The seat follows a scale that changes on the way.
    for kind in ('pig', 'oak_boat', 'minecart', 'armor_stand'):
        ops += rides(kind) + setup('/attribute @s scale base set 1') + wait + [pos]
        ops += setup('/attribute @s scale base set 3', '/ride @s dismount')
    return ops + setup('/attribute @s scale base set 1') + clear + setup(floor + 'air')
