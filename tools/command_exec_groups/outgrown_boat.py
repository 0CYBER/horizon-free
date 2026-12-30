"""`outgrown boat`: an animal that grows too wide for its boat gets out of it."""

GROUP = 'outgrown boat'

GROWS = 'Age:-3'
# (kind, summon NBT, vehicle)
NATURAL = [
    ('horse', GROWS, 'oak_boat'),
    ('donkey', GROWS, 'oak_chest_boat'),
    ('mule', GROWS, 'bamboo_raft'),
    ('camel', GROWS, 'oak_boat'),
    ('sniffer', GROWS, 'oak_boat'),
    ('polar_bear', GROWS, 'oak_boat'),
    ('happy_ghast', GROWS, 'oak_boat'),
    ('cow', GROWS, 'oak_boat'),  # narrow enough to stay
    ('llama', GROWS, 'oak_boat'),
    ('hoglin', GROWS + ',IsImmuneToZombification:1b', 'oak_boat'),  # wide enough, but Hoglin.ageBoundaryReached never asks
    ('horse', GROWS, 'minecart'),  # only a boat asks
    ('horse', 'Age:-3,AgeLocked:1b', 'oak_boat'),
]
# (kind, summon NBT, food), grown up by the player's click.
FED = [
    ('horse', 'Age:-102,Tame:1b', 'wheat'),
    ('horse', 'Age:-2000,Tame:1b', 'wheat'),  # still a foal afterwards
    ('camel', 'Age:-102', 'cactus'),
    ('horse', 'Age:-102,Tame:1b,ForcedAge:-300', 'wheat'),  # gets out as an adult, then a foal again
]


def cases(cmd, setup):
    """`AgeableMob.ageBoundaryReached`: a passenger that grew up calls `stopRiding` unless
    `AbstractBoat.hasEnoughSpaceFor` finds it narrower than the boat. Each is read before it grows up and after."""
    x0, y0, z0 = 8288, 250, 8224
    chunk = [[(x0 >> 4) + dx, (z0 >> 4) + dz] for dx in range(-2, 3) for dz in range(-2, 3)]
    ops = [cmd(f'/forceload add {x0} {z0}', False), {'op': 'wait_chunks', 'chunks': chunk},
           cmd(f'/fill {x0} {y0 - 1} {z0} {x0 + 15} {y0 - 1} {z0 + 15} stone', expect_result=256)]
    ops += setup('/gamemode survival @s')
    boat = '@e[tag=ob_v,limit=1]'

    def scene(n, kind, nbt, vehicle='oak_boat', more=''):
        uuid = f'{0x0b0a7:08x}-0000-0000-0000-{n:012x}'
        rider = (f'{{id:"minecraft:{kind}",UUID:[I;{0x0b0a7},0,0,{n}],{nbt},Rotation:[30.0f,0.0f],NoAI:1b,Silent:1b,'
                 'PersistenceRequired:1b,Tags:["ob_r"]}')
        ops.append(cmd(f'/summon {vehicle} {x0 + 8}.5 {y0} {z0 + 8}.5 '
                       f'{{Rotation:[30.0f,0.0f],Tags:["ob_v"],Passengers:[{rider}{more}]}}', expect_result=1))
        return uuid

    def reads(uuid, place=(0, 1, 2)):
        at = [cmd(f'/data get entity {uuid} Pos[{axis}] 10000') for axis in place]
        return [cmd(f'/data get entity {uuid} Age'), cmd(f'/execute as {uuid} on vehicle if entity @s[tag=ob_v]'),
                *at,
                cmd(f'/execute as {boat} on passengers run data get entity @s UUID')]

    def beside(uuid):
        # An animal in a full boat faces left or right by its entity ID, which the two games number apart.
        return cmd(f'/execute at {boat} as {uuid} if entity @s[distance=1.92..1.94]')

    def clear():
        return [*setup('/tp @e[tag=ob_r] ~ -200 ~', '/kill @e[tag=ob_r]', '/kill @e[tag=ob_v]', '/kill @e[type=item]'),
                {'op': 'tick', 'n': 22}]

    for n, (kind, nbt, vehicle) in enumerate(NATURAL, 1):
        uuid = scene(n, kind, nbt, vehicle)
        for step, ticks in enumerate((1, 1, 1, 1, 5)):
            ops.append({'op': 'tick', 'n': ticks})
            if kind == 'happy_ghast' and step < 2:  # a ghastling's seat height is not compared
                ops.extend(reads(uuid, place=()))
            elif vehicle == 'oak_chest_boat':
                ops.extend(reads(uuid, place=(1,)) + [beside(uuid)])
            else:
                ops.extend(reads(uuid))
        ops.extend(clear())
    for n, (kind, nbt, food) in enumerate(FED, 101):
        uuid = scene(n, kind, nbt)
        ops.extend(setup(f'/tp @s {x0 + 8}.5 {y0} {z0 + 11}.5', f'/item replace entity @s weapon.mainhand with {food} 4'))
        ops.append({'op': 'tick', 'n': 2})
        ops.extend(reads(uuid))
        ops.append({'op': 'mob_interact', 'uuid': uuid})
        ops.extend(reads(uuid))
        ops.append({'op': 'tick', 'n': 2})
        ops.extend(reads(uuid))
        ops.extend(clear())
    # The other passenger keeps its seat and takes the middle.
    pig = ',{id:"minecraft:pig",UUID:[I;45223,0,0,500],Rotation:[30.0f,0.0f],NoAI:1b,Silent:1b,Tags:["ob_r"]}'
    uuid = scene(201, 'horse', GROWS, more=pig)
    ops.extend([{'op': 'tick', 'n': 5}, *reads(uuid, place=(1,)), beside(uuid),
                *reads('0000b0a7-0000-0000-0000-0000000001f4'), *clear()])
    # Walled in, it gets out on top of the boat.
    ops.extend(setup(f'/fill {x0 + 6} {y0} {z0 + 6} {x0 + 10} {y0 + 2} {z0 + 10} stone hollow',
                     f'/fill {x0 + 7} {y0 + 2} {z0 + 7} {x0 + 9} {y0 + 2} {z0 + 9} air'))
    uuid = scene(202, 'horse', GROWS)
    ops.extend([{'op': 'tick', 'n': 5}, *reads(uuid), *clear()])
    ops.extend(setup(f'/fill {x0} {y0} {z0} {x0 + 15} {y0 + 3} {z0 + 15} air'))
    # `/data merge` ages it through `setAge` too. A zoglin is as wide but no `AgeableMob`.
    for n, kind, baby, grown in ((203, 'horse', 'Age:-2000', 'Age:0'), (204, 'zoglin', 'IsBaby:1b', 'IsBaby:0b')):
        uuid = scene(n, kind, baby)
        ops.append({'op': 'tick', 'n': 2})
        ops.append(cmd(f'/data merge entity {uuid} {{{grown}}}'))
        # Its feet are compared a tick later: a merge that keeps the seat moves them for one read in vanilla.
        ops.extend([*reads(uuid, place=(0, 1, 2) if kind == 'horse' else ()), {'op': 'tick', 'n': 2}, *reads(uuid), *clear()])
    # `SkeletonTrapGoal.tick` makes a sprung trap horse an adult before its riders come.
    uuid = f'{0x0b0a7:08x}-0000-0000-0000-{205:012x}'
    ops.extend(setup(f'/tp @s {x0 + 12}.5 {y0} {z0 + 12}.5'))
    ops.append(cmd(f'/summon oak_boat {x0 + 8}.5 {y0} {z0 + 8}.5 {{Tags:["ob_v"],Passengers:[{{id:"minecraft:skeleton_horse",'
                   f'UUID:[I;{0x0b0a7},0,0,205],Age:-2000,SkeletonTrap:1b,Silent:1b,PersistenceRequired:1b,Tags:["ob_r"]}}]}}',
                   expect_result=1))
    ops.extend([{'op': 'tick', 'n': 4}, cmd(f'/data get entity {uuid} Age'),
                cmd(f'/execute as {uuid} on vehicle if entity @s[tag=ob_v]')])
    ops.extend(setup('/kill @e[type=skeleton]', '/kill @e[type=skeleton_horse]', '/kill @e[tag=ob_v]', '/kill @e[type=item]'))
    ops.append({'op': 'tick', 'n': 22})
    return ops + setup('/clear @s', '/gamemode creative @s',
                       f'/fill {x0} {y0 - 1} {z0} {x0 + 15} {y0 + 3} {z0 + 15} air', f'/forceload remove {x0} {z0}')
