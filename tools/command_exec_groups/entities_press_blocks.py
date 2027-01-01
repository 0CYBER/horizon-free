"""`entities press blocks`: what an entity presses or tilts changes in the tick it gets there (#32640, #32754)."""

GROUP = 'entities press blocks'

KINDS = ['item{Item:{id:"minecraft:stone",count:1}', 'experience_orb{', 'armor_stand{', 'oak_boat{', 'tnt{fuse:90',
         'falling_block{BlockState:{Name:"minecraft:stone"}', 'arrow{', 'trident{', 'snowball{', 'ender_pearl{',
         'splash_potion{', 'lingering_potion{', 'shulker_bullet{', 'llama_spit{', 'minecart{']
BLOCKS = ['oak_pressure_plate', 'heavy_weighted_pressure_plate', 'tripwire', 'tripwire[attached=true]', 'big_dripleaf',
          'lily_pad']
# What ages out at the end of its next tick.
EXPIRING = ['item{Item:{id:"minecraft:stone",count:1},Age:5999', 'experience_orb{Age:5999']
ROW = 5


def cases(cmd, setup):
    """`Entity.applyEffectsFromBlocks` runs in the entity's own tick, and a projectile runs it where it hit before
    `onHit` breaks it. Each kind falls on its own block, then flies at a tripwire fast enough to cross it within one
    tick (a mob or an armor stand does not move that fast), then takes a short step off one. An item and an orb
    age out on a plate. The blocks are read every tick."""
    x0, y0, z0 = 9312, 250, 3488
    chunk = [[(x0 >> 4) + dx, (z0 >> 4) + dz] for dx in range(-2, 4) for dz in range(-2, 3)]
    ops = [cmd(f'/forceload add {x0} {z0} {x0 + 31} {z0 + 15}', False), {'op': 'wait_chunks', 'chunks': chunk},
           cmd(f'/fill {x0} {y0 - 1} {z0} {x0 + 24} {y0 - 1} {z0 + 14} stone', expect_result=375)]
    cells = [(x0 + 2 + n % ROW * 5, z0 + 2 + n // ROW * 5) for n in range(len(KINDS))]
    flying = [kind for kind in KINDS if kind != 'armor_stand{']
    drops = [(KINDS, block, 0.5, 1.3, '0d,0d,0d', 14) for block in BLOCKS]
    flights = [(flying, block, -0.9, 0.1, '2.5d,0d,0d', 1) for block in BLOCKS[2:4]]
    steps = [(flying, block, 1.05, 0.1, '0.2d,0d,0d', 1) for block in BLOCKS[2:4]]
    ends = [(EXPIRING, BLOCKS[0], 0.5, 0.1, '0d,0d,0d', 1)]
    for kinds, block, dx, dy, motion, ticks in drops + flights + steps + ends:
        ops += setup(*(f'/setblock {x} {y0} {z} {block}' for x, z in cells))
        ops += setup(*(f'/summon {kind.replace("{", f" {x + dx} {y0 + dy} {z + 0.5} {{", 1)}'
                       f'{"" if kind.endswith("{") else ","}Motion:[{motion}]}}'
                       for kind, (x, z) in zip(kinds, cells)))
        for _ in range(ticks):
            ops += [{'op': 'tick', 'n': 1},
                    {'op': 'block_states', 'from': [x0, y0, z0], 'to': [x0 + 24, y0, z0 + 14]}]
        ops += setup(f'/kill @e[type=!player,x={x0 - 8},y={y0 - 8},z={z0 - 8},dx=48,dy=24,dz=32]',
                     f'/fill {x0} {y0} {z0} {x0 + 24} {y0 + 1} {z0 + 14} air')
        ops.append({'op': 'tick', 'n': 25})
    return ops + setup(f'/fill {x0} {y0 - 1} {z0} {x0 + 24} {y0 - 1} {z0 + 14} air',
                       f'/forceload remove {x0} {z0} {x0 + 31} {z0 + 15}')
