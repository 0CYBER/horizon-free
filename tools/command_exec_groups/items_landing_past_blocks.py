"""`items landing past blocks`: an item on the ground takes its last move's blocks again until it next moves."""

GROUP = 'items landing past blocks'

STONE = '{id:"minecraft:stone",count:1}'
NETHERITE = '{id:"minecraft:netherite_ingot",count:1}'

# Name, blocks from one above the floor up, where across the cell the items fall, item, more saved fields.
FALLS = [
    ('fire', ('fire',), .5, STONE, ''),
    ('soul fire', ('soul_fire',), .5, STONE, ''),
    ('two fires', ('fire', 'fire'), .5, STONE, ''),
    ('fire, then water', ('water', 'fire'), .5, STONE, ''),
    ('water, then fire', ('fire', 'water'), .5, STONE, ',Fire:90s'),
    ('water, burning', ('water',), .5, STONE, ',Fire:90s'),
    ('lava', ('lava',), .5, STONE, ''),
    ('a cactus', ('cactus',), 1.07, STONE, ''),
    ('two cactuses', ('cactus', 'cactus'), 1.07, STONE, ''),
    ('three cactuses', ('cactus',) * 3, 1.07, STONE, ''),
    ('fire, netherite', ('fire',), .5, NETHERITE, ''),
    ('nothing', (), .5, STONE, ''),
    ('two cactuses, then moved', ('cactus', 'cactus'), 1.07, STONE, ''),
    ('two cactuses, then edited', ('cactus', 'cactus'), 1.07, STONE, ''),
    ('a cactus, then edited after each tick', ('cactus',), 1.07, STONE, ''),
]
# What a command does to the items of the last three falls, by fall and tick.
EDITS = {(12, 0): 'tp @s ~1 ~ ~2', (13, 0): 'data merge entity @s {PickupDelay:32766s}'}
EDITS |= {(14, tick): f'data merge entity @s {{PickupDelay:{32000 - 100 * tick}s}}' for tick in range(6)}


def cases(cmd, setup):
    """`ItemEntity.tick` moves an item at rest only when `(tickCount + getId()) % 4 == 0`. In between,
    `Entity.applyEffectsFromBlocksForLastMovements` walks its last move again, so a block it fell through on its way to
    the floor hurts it up to three more times. Each fall has four items with ids in a row, one for each such phase, and
    the counts of their `Health` do not depend on the first id."""
    x0, y0, z0 = 9504, 250, 9504
    ops = [cmd(f'/forceload add {x0} {z0} {x0 + 47} {z0 + 15}', False),
           {'op': 'wait_chunks', 'chunks': [[(x0 >> 4) + n, z0 >> 4] for n in range(3)]},
           cmd(f'/fill {x0} {y0 - 1} {z0} {x0 + 47} {y0 - 1} {z0 + 15} stone', False)]
    spots = [(x0 + 2 + n % 8 * 6, z0 + 3 + n // 8 * 8) for n in range(len(FALLS))]
    for (_, blocks, across, item, more), (x, z) in zip(FALLS, spots):
        for up, block in enumerate(blocks, 1):
            ops.append(cmd(f'/setblock {x} {y0 + up} {z} {block} strict', False))
        place = f'{x + across:.2f} {y0 + len(blocks) + 1.2:.1f} {z}.5'
        ops += [cmd(f'/summon item {place} {{PickupDelay:32767s,Motion:[0d,-{len(blocks) + 2}d,0d],Item:{item}{more}}}',
                    False)] * 4
    for tick in range(6):
        ops.append({'op': 'tick', 'n': 1})
        for (n, at), command in EDITS.items():
            if at == tick:
                x, z = spots[n]
                ops.append(cmd(f'/execute as @e[type=item,x={x},y={y0},z={z},distance=..3] at @s run {command}', False))
        for x, z in spots:
            near = f'type=item,x={x},y={y0},z={z},distance=..4'
            ops += [cmd(f'/execute if entity @e[{near},nbt={{Health:{health}s}}]') for health in range(1, 6)]
    return ops + setup(f'/kill @e[type=item,x={x0},y={y0 - 2},z={z0},dx=48,dy=8,dz=16]',
                       f'/fill {x0} {y0 - 1} {z0} {x0 + 47} {y0 + 4} {z0 + 15} air strict',
                       f'/forceload remove {x0} {z0} {x0 + 47} {z0 + 15}')
