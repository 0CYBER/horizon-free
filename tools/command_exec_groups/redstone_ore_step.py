"""`redstone ore step`: redstone ore lights under anything that lands on it, not only players, mobs and items."""

GROUP = 'redstone ore step'


def cases(cmd, setup):
    """`Entity.applyEffectsFromBlocks` calls `Block.stepOn` for every grounded entity, at `getOnPosLegacy`, and
    `RedStoneOreBlock.stepOn` lights the ore. Each entity drops on an ore of its own, which is read every tick, so the
    tick it lights is compared too. The star rocket, the short fuses and the boat beside the lava end in the tick
    they land. Some land with their middle past the ore: the supporting block counts, not the cell under the middle. A
    marker armor stand has no physics, and a boat on a slab does not step on the ore below it."""
    x0, y0, z0 = 9312, 250, 2592
    chunk = [[(x0 >> 4) + dx, (z0 >> 4) + dz] for dx in range(-2, 5) for dz in range(-2, 3)]
    # (entity, how far its middle is from the ore's middle, block on the ore, or lava next to that place)
    drops = [('oak_boat', 0, None), ('oak_boat', 0.9, None), ('minecart', 0, None), ('minecart', 0.8, None),
             ('tnt{fuse:80}', 0, None), ('tnt{fuse:80}', 0.8, None),
             ('falling_block{BlockState:{Name:"minecraft:sand"}}', 0, None), ('experience_orb', 0, None),
             ('experience_orb', 0.6, None), ('armor_stand', 0, None), ('armor_stand', 0.6, None),
             ('armor_stand{Marker:1b}', 0, None), ('firework_rocket{LifeTime:60,ShotAtAngle:1b}', 0, None),
             ('firework_rocket{LifeTime:60,ShotAtAngle:1b,FireworksItem:{id:"firework_rocket",count:1,components:'
              '{fireworks:{explosions:[{shape:"star"}]}}}}', 0, None), ('tnt{fuse:4}', 0, None),
             ('tnt_minecart{fuse:4}', 0, None),
             ('oak_boat', 0, 'lava'), ('oak_boat', 0, 'smooth_stone_slab'), ('minecart', 0, 'rail')]
    spots = [(x0 + 2 + 5 * (i % 8), z0 + 3 + 6 * (i // 8)) for i in range(len(drops))]
    ops = [cmd(f'/forceload add {x0} {z0} {x0 + 40} {z0 + 15}', False), {'op': 'wait_chunks', 'chunks': chunk},
           *setup('/gamerule random_tick_speed 0', '/gamerule tnt_explodes false')]
    for (_, _, top), (x, z) in zip(drops, spots):
        ops += setup(f'/setblock {x} {y0} {z} redstone_ore',
                     *([f'/setblock {x - (top == "lava")} {y0 + 1} {z} {top}'] if top else []))
    for (kind, off, top), (x, z) in zip(drops, spots):
        name, _, nbt = kind.partition('{')
        # The boat beside the lava must reach the lava and the ore in the same tick.
        speed = '-1.5d' if top == 'lava' else '-0.3d'
        nbt = f'{{Tags:["ore_step"],Motion:[0.0d,{speed},0.0d]' + (',' + nbt if nbt else '}')
        ops.append(cmd(f'/summon {name} {x + 0.5 + off} {y0 + 2.2} {z}.5 {nbt}', expect_result=1))
    for _ in range(14):
        ops.append({'op': 'tick', 'n': 1})
        ops += [cmd(f'/execute if block {x} {y0} {z} redstone_ore[lit=true]') for x, z in spots]
    # The lava goes before it spreads, which takes 30 ticks.
    ops += setup(*[f'/setblock {x - 1} {y0 + 1} {z} air' for (_, _, top), (x, z) in zip(drops, spots) if top == 'lava'])
    # A bobber cast down onto a floor of ore from beside it: `/fill` counts the ores it lit.
    floor = f'{x0 + 30} {y0} {z0 + 9} {x0 + 34} {y0} {z0 + 14}'
    ops += setup(f'/fill {floor} redstone_ore', f'/setblock {x0 + 32} {y0 + 1} {z0 + 8} stone',
                 f'/tp @s {x0 + 32}.5 {y0 + 2} {z0 + 8}.5 0 50',
                 '/item replace entity @s weapon.mainhand with fishing_rod')
    ops += [{'op': 'use_item', 'sequence': 1, 'yaw': 0.0, 'pitch': 50.0}, {'op': 'tick', 'n': 30},
            cmd(f'/fill {floor} stone replace redstone_ore[lit=true]', expect_result=1)]
    ops += setup('/clear @s', '/kill @e[type=fishing_bobber]', '/tp @s 8.5 230 8.5 0 0')
    return ops + setup('/kill @e[tag=ore_step]', f'/fill {x0} {y0} {z0} {x0 + 40} {y0 + 2} {z0 + 15} air',
                       '/gamerule random_tick_speed 3', '/gamerule tnt_explodes true',
                       f'/forceload remove {x0} {z0} {x0 + 40} {z0 + 15}')
