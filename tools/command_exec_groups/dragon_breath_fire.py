"""Fire on actual dragon breath, not a cloud loaded by /summon area_effect_cloud."""

GROUP = 'dragon breath fire'


def cases(cmd, setup):
    """DragonFireball.onHit creates an AreaEffectCloud. It first ticks on the next
    entity pass, when Entity.baseTick clears positive Fire even during the wait."""
    cloud = '@e[type=area_effect_cloud,x=22,y=241,z=22,dx=3,dy=3,dz=3,limit=1]'
    potion = '@e[type=area_effect_cloud,tag=breath_control,limit=1]'
    tick = {'op': 'tick', 'n': 1}

    def read(target, age, fire):
        return [cmd(f'/data get entity {target} Age', expect_result=age),
                cmd(f'/data get entity {target} Fire', expect_result=fire)]

    ops = []
    for dimension in ('overworld', 'the_end'):
        ops += [*setup(f'/execute in minecraft:{dimension} run tp @s 8.5 230 8.5 0 0'),
                {'op': 'settle'}, cmd(f'/execute if dimension minecraft:{dimension}', expect_result=1)]
        if dimension == 'overworld':
            # Waiting for the idle chunk can tick the level. Do it before the shot.
            chunks = [[528 + dx, 528 + dz] for dx in range(-2, 3) for dz in range(-2, 3)]
            ops += [*setup('/forceload add 8448 8448'), {'op': 'wait_chunks', 'chunks': chunks}]
        ops += [*setup('/setblock 23 241 23 stone'),
                cmd('/summon dragon_fireball 23.5 242.5 23.5 {Motion:[0.0d,-1.0d,0.0d]}', expect_result=1),
                tick, cmd(f'/data merge entity {cloud} {{Fire:300s}}', expect_result=1),
                *read(cloud, 0, 300), tick, *read(cloud, 1, 0),
                # With both kinds present neither should tick twice or skip the fire step.
                cmd('/summon area_effect_cloud 16 242 16 {Tags:["breath_control"],Fire:40s}', expect_result=1),
                cmd(f'/data merge entity {cloud} {{Fire:-5s}}', expect_result=1),
                tick, *read(cloud, 2, -5), *read(potion, 1, 0), *setup(f'/kill {potion}')]
        if dimension == 'overworld':
            # The chunk east of a forced chunk is loaded but does not tick entities.
            idle = '@e[type=area_effect_cloud,x=8471,y=241,z=8455,dx=2,dy=2,dz=2,limit=1]'
            ops += [cmd(f'/data merge entity {cloud} {{Pos:[8472.5d,242d,8456.5d],Fire:20s}}', expect_result=1),
                    tick, *read(idle, 2, 20),
                    cmd(f'/data merge entity {idle} {{Pos:[23.5d,242d,23.5d]}}', expect_result=1),
                    tick, *read(cloud, 3, 0), *setup('/forceload remove 8448 8448')]
        ops += setup(f'/kill {cloud}', '/setblock 23 241 23 air')
    return ops + [*setup('/execute in minecraft:overworld run tp @s 8.5 230 8.5 0 0'), {'op': 'settle'}]
