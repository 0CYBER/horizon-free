"""`strider rider`: a mob steering a strider strolls over lava."""

GROUP = 'strider rider'


def cases(cmd, setup):
    """`Mob.getNavigation` and `Mob.getPathfindingMalus` of a mob that steers a strider are the strider's, so a zombified
    piglin takes its strider for strolls on a lava lake whose shore is out of reach. The strolls are random: only whether
    the strider ever got 4 blocks away in 3000 ticks is read, without a rider and with one. The lake is within 32 blocks
    of the player, farther away `noActionTime` ends the strolls (`Mob.checkDespawn`)."""
    lake = '-7 219 13 23 219 43'
    at = '8.5 220 28.5'
    keep = 'PersistenceRequired:1b,Silent:1b'
    ops = setup('/fill -8 220 12 24 228 44 air', '/fill -8 218 12 24 219 44 stone', f'/fill {lake} lava')
    for passengers in ('', f',Passengers:[{{id:"minecraft:zombified_piglin",Tags:["sr"],{keep}}}]'):
        ops.append(cmd(f'/summon strider {at} {{Tags:["sr","sr_strider"],{keep}{passengers}}}', expect_result=1))
        for _ in range(60):
            ops += [{'op': 'tick', 'n': 50},
                    *setup(f'/execute positioned {at} run tag @e[tag=sr_strider,distance=4..] add sr_left')]
        ops += [cmd('/execute if entity @e[tag=sr_left]'), *setup('/kill @e[tag=sr]'), {'op': 'tick', 'n': 25}]
    return ops + setup('/kill @e[type=item]', f'/fill {lake} air', '/fill -8 218 12 24 219 44 air')
