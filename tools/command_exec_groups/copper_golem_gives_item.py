"""`copper golem gives item`: a click with an empty hand makes a copper golem throw what it holds."""

GROUP = 'copper golem gives item'

TAG = 0x0c099e
PLAIN = '{id:"minecraft:diamond",count:3}'
SPECIAL = ('{id:"minecraft:iron_sword",count:1,components:{"minecraft:damage":7,"minecraft:custom_name":"Mine",'
           '"minecraft:enchantments":{"minecraft:sharpness":2}}}')
# (summon NBT, a command that changes its hand or None)
GOLEMS = [
    (f'equipment:{{mainhand:{PLAIN}}}', None),
    (f'equipment:{{mainhand:{SPECIAL}}}', None),
    ('', 'item replace entity {golem} weapon.mainhand with minecraft:emerald 2'),
    ('', 'data merge entity {golem} {{equipment:{{mainhand:{{id:"minecraft:apple",count:1}}}}}}'),
    (f'equipment:{{mainhand:{PLAIN}}}', 'item replace entity {golem} weapon.mainhand with air'),
    (f'equipment:{{offhand:{PLAIN}}}', None),  # only the main hand is thrown
    ('', None),
]


def cases(cmd, setup):
    """`CopperGolem.mobInteract` throws `getMainHandItem`, however it got there (`BehaviorUtils.throwItem`), and
    empties the hand. A second click then finds nothing. The item is read as it was thrown."""
    x0, y0, z0 = 8480, 250, 8224
    chunk = [[(x0 >> 4) + dx, (z0 >> 4) + dz] for dx in range(-2, 3) for dz in range(-2, 3)]
    ops = [cmd(f'/forceload add {x0} {z0}', False), {'op': 'wait_chunks', 'chunks': chunk},
           cmd(f'/fill {x0} {y0 - 1} {z0} {x0 + 15} {y0 - 1} {z0 + 15} stone', expect_result=256)]
    ops += setup('/gamemode survival @s')
    for n, (nbt, change) in enumerate(GOLEMS, 1):
        golem = f'{TAG:08x}-0000-0000-0000-{n:012x}'
        ops += setup(f'/tp @s {x0 + 8}.5 {y0} {z0 + 11}.0', '/clear @s')
        ops.append(cmd(f'/summon copper_golem {x0 + 8}.5 {y0} {z0 + 8}.5 {{UUID:[I;{TAG},0,0,{n}],NoAI:1b,Silent:1b,'
                       f'PersistenceRequired:1b{"," + nbt if nbt else ""}}}', expect_result=1))
        if change:
            ops.append(cmd('/' + change.format(golem=golem)))
        ops.append({'op': 'tick', 'n': 2})
        for _ in range(2):
            ops.append({'op': 'mob_interact', 'uuid': golem})
            ops += [cmd('/execute if entity @e[type=item]'), cmd(f'/data get entity {golem} equipment')]
            ops += [cmd(f'/data get entity @e[type=item,limit=1] {path}')
                    for path in ('Item', 'Thrower', 'PickupDelay')]
            ops += [cmd(f'/data get entity @e[type=item,limit=1] {path}[{axis}] 10000')
                    for path in ('Pos', 'Motion') for axis in range(3)]
        ops += setup(f'/tp {golem} ~ -200 ~', '/kill @e[type=!player]')
        ops.append({'op': 'tick', 'n': 22})
    return ops + setup('/clear @s', '/gamemode creative @s',
                       f'/fill {x0} {y0 - 1} {z0} {x0 + 15} {y0 - 1} {z0 + 15} air', f'/forceload remove {x0} {z0}')
