"""`/damage` types that share a tag or two with another one: a wall crash, a stalactite and indirect magic (#32098)."""

GROUP = 'mob damage kinds'


def cases(cmd, setup):
    """A zombie with 20 health, an iron helmet and Feather Falling IV boots takes 7: the boots don't soften
    `fly_into_wall` (13 left), the helmet softens `falling_stalactite` (15.45875 left), and `indirect_magic`, unlike
    `magic`, knocks back."""
    x0, y0, z0 = 9312, 250, 3360
    chunk = [[(x0 >> 4) + dx, (z0 >> 4) + dz] for dx in range(-2, 3) for dz in range(-2, 3)]
    ops = [cmd(f'/forceload add {x0} {z0}', False), {'op': 'wait_chunks', 'chunks': chunk},
           *setup(f'/fill {x0} {y0 - 1} {z0} {x0 + 15} {y0 - 1} {z0 + 15} stone')]
    x, z = x0 + 8.5, z0 + 8.5
    at = f' at {x - 3} {y0} {z - 1}'  # a source with no place knocks back in a random direction
    for n, damage in enumerate(('fly_into_wall', 'fall', 'falling_stalactite' + at, 'indirect_magic' + at,
                                'magic' + at), 1):
        uuid = f'0000d0f1-0000-0000-0000-{n:04x}00000001'
        ops += [cmd(f'/summon zombie {x} {y0} {z} {{UUID:[I;{0xd0f1},0,{n},1],PersistenceRequired:1b,Silent:1b,'
                    'IsBaby:0b,CanPickUpLoot:0b,Health:20f,'
                    'attributes:[{id:"minecraft:movement_speed",base:0.0d},'
                    '{id:"minecraft:knockback_resistance",base:0.0d}],'
                    'equipment:{head:{id:"minecraft:iron_helmet"},feet:{id:"minecraft:iron_boots",'
                    'components:{"minecraft:enchantments":{"minecraft:feather_falling":4}}}},'
                    'drop_chances:{head:0f,feet:0f}}', expect_result=1),
                {'op': 'tick', 'n': 2},
                cmd(f'/damage {uuid} 7 minecraft:{damage}', expect_result=1),
                cmd(f'/data get entity {uuid} Health'), cmd(f'/data get entity {uuid} Motion'),
                *setup(f'/tp {uuid} {x} -400 {z}', f'/kill {uuid}')]
    return ops + setup(f'/fill {x0} {y0 - 1} {z0} {x0 + 15} {y0 - 1} {z0 + 15} air', f'/forceload remove {x0} {z0}')
