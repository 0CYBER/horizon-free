"""`items leaving lava`: the blocks a dropped item passes in a tick burn it, not only those it ends in."""

GROUP = 'items leaving lava'

BOX = ('{id:"minecraft:shulker_box",count:1,components:{"minecraft:container":['
       + ','.join(f'{{slot:{n},item:{{id:"minecraft:dirt",count:{n + 1}}}}}' for n in range(8)) + ']}}')
BUNDLE = ('{id:"minecraft:bundle",count:1,components:{"minecraft:bundle_contents":['
          '{id:"minecraft:stone",count:3},{id:"minecraft:diamond",count:1}]}}')
STONE = '{id:"minecraft:stone",count:1}'
NETHERITE = '{id:"minecraft:netherite_ingot",count:1}'

# Name, blocks at the cell and east of it (above it for a cauldron), place in the cell, Motion, item, more saved fields.
MOVES = [
    ('rises out of lava', 'lava', 'stone', (.5, .8, .5), (0, .3, 0), STONE, ''),
    ('rises out of fire', 'fire', 'stone', (.5, .9, .5), (0, .3, 0), STONE, ''),
    ('rises out of soul fire', 'soul_fire', 'stone', (.5, .9, .5), (0, .3, 0), STONE, ''),
    ('crosses fire', 'fire', 'air', (-.5, .3, .5), (2, 0, 0), STONE, ''),
    ('crosses two fires', 'fire', 'fire', (-.5, .3, .5), (3, 0, 0), STONE, ''),
    ('crosses water burning', 'water', 'air', (-.5, .3, .5), (2, 0, 0), STONE, ',Fire:90s'),
    ('fire, then water', 'fire', 'water', (-.5, .3, .5), (3, 0, 0), STONE, ''),
    ('water, then fire', 'water', 'fire', (-.5, .3, .5), (3, 0, 0), STONE, ',Fire:90s'),
    ('over the lava surface', 'lava', 'stone', (.5, .95, .5), (0, 0, 0), STONE, ''),
    ('at the edge of lava', 'lava', 'air', (1.1, .3, .5), (0, 0, 0), STONE, ''),
    ('at the edge of lava, burning', 'lava', 'air', (1.1, .3, .5), (0, 0, 0), STONE, ',Fire:20s'),
    ('lava, then powder snow', 'lava', 'powder_snow', (-.5, .3, .5), (3, 0, 0), STONE, ''),
    ('powder snow, then fire', 'powder_snow', 'fire', (-.5, .3, .5), (3, 0, 0), STONE, ',Fire:90s'),
    ('fire, then a water cauldron', 'water_cauldron[level=3]', 'fire', (.5, 1.5, .5), (0, -.6, 0), STONE, ''),
    ('against a cactus', 'cactus', 'air', (1.07, .3, .5), (0, 0, 0), STONE, ''),
    ('inside a cactus', 'cactus', 'air', (.5, .3, .5), (0, 0, 0), STONE, ''),
    ('netherite out of lava', 'lava', 'stone', (.5, .8, .5), (0, .3, 0), NETHERITE, ''),
]


def cases(cmd, setup):
    """`Entity.checkInsideBlocks` walks the whole move of the tick: `LavaFluid.entityInside` (4 damage,
    15 seconds of fire), `BaseFireBlock.entityInside`, `WaterFluid.entityInside` and the EXTINGUISH of
    powder snow and cauldrons reach an item that left their block in the same tick, in the order it met
    them. None reaches an item stuck in a block (`Entity.isAffectedByBlocks`). So what a shulker box or bundle
    spills in a lava pool one block wide burns on its way out (#13938 is how it moves)."""
    x0, y0, z0 = 7936, 250, 7936
    ops = [cmd(f'/forceload add {x0} {z0} {x0 + 31} {z0 + 15}', False),
           {'op': 'wait_chunks', 'chunks': [[x0 >> 4, z0 >> 4], [(x0 >> 4) + 1, z0 >> 4]]},
           cmd(f'/fill {x0} {y0 - 1} {z0} {x0 + 31} {y0 - 1} {z0 + 15} stone', False)]
    changed = []
    for n, (_, block, east, at, motion, item, more) in enumerate(MOVES):
        x, z = x0 + 2 + n % 4 * 7, z0 + 1 + n // 4 * 2
        if block == 'soul_fire':
            ops.append(cmd(f'/setblock {x} {y0 - 1} {z} soul_sand', False))
        dx, dy = (0, 1) if 'cauldron' in block else (1, 0)
        for at_x, at_y, name in ((x, y0, block), (x + dx, y0 + dy, east)):
            if name != 'air':
                ops.append(cmd(f'/setblock {at_x} {at_y} {z} {name} strict', False))
            if name.startswith(('powder_snow', 'water_cauldron')):
                changed.append(cmd(f'/execute if block {at_x} {at_y} {z} {name}'))
        place = ' '.join(f'{base + offset:.2f}' for base, offset in zip((x, y0, z), at))
        speed = ','.join(f'{float(v)}d' for v in motion)
        ops.append(cmd(f'/summon item {place} {{UUID:[I;48,0,0,{n}],NoGravity:1b,PickupDelay:32767s,'
                       f'Motion:[{speed}],Item:{item}{more}}}', False))
    for _ in range(2):
        ops.append({'op': 'tick', 'n': 1})
        for n in range(len(MOVES)):
            for field in ('Fire', 'Health'):
                ops.append(cmd(f'/data get entity 00000030-0000-0000-0000-{n:012x} {field}'))
    ops += changed
    area = f'x={x0},y={y0 - 2},z={z0},dx=32,dy=8,dz=16'
    ops += setup(f'/kill @e[type=item,{area}]', f'/fill {x0} {y0} {z0} {x0 + 31} {y0 + 1} {z0 + 15} air strict')
    for n, item in enumerate((BOX, BUNDLE)):
        x, z = x0 + 4 + 8 * n, z0 + 12
        ops += setup(f'/fill {x - 2} {y0} {z - 2} {x + 2} {y0} {z + 2} stone', f'/setblock {x} {y0} {z} lava strict',
                     f'/summon item {x}.5 {y0 + 1} {z}.5 {{PickupDelay:32767s,Item:{item}}}')
    ops += [{'op': 'tick', 'n': 40}, cmd(f'/execute unless entity @e[type=item,{area}]', expect_result=1)]
    return ops + setup(f'/kill @e[type=!player,x={x0},y={y0 - 8},z={z0},dx=32,dy=16,dz=16]',
                       f'/fill {x0} {y0 - 1} {z0} {x0 + 31} {y0 + 3} {z0 + 15} air',
                       f'/forceload remove {x0} {z0} {x0 + 31} {z0 + 15}')
