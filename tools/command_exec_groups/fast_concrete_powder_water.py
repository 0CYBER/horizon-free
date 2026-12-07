"""`fast concrete powder water`: powder faster than a block a tick sets in the first water source it crossed (#20666)."""

GROUP = 'fast concrete powder water'


def cases(cmd, setup):
    """`FallingBlockEntity.tick`: after the move, concrete powder whose motion's `lengthSqr` is over 1 clips its
    path from `xo, yo, zo` to its position (`ClipContext.Block.COLLIDER`, `Fluid.SOURCE_ONLY`); a water hit becomes
    the cell it sets in. Powder summoned 2 blocks above water with a motion of -3 ends its first tick 3.04 blocks
    lower, two cells into the water: it sets in the pool's top block (a pool three deep), and in a single water
    layer with air under it, which it would otherwise have fallen through to the floor."""
    x0, y0, z0 = 9248, 250, 2336
    top = y0 + 10  # the water block the powder crosses first; it starts at top + 2
    # Entities tick once every chunk within 2 columns is loaded (ChunkMap.prepareEntityTickingChunk).
    chunk = [[(x0 >> 4) + dx, (z0 >> 4) + dz] for dx in range(-2, 3) for dz in range(-2, 3)]
    ops = [cmd(f'/forceload add {x0} {z0}', False), {'op': 'wait_chunks', 'chunks': chunk},
           cmd('/tick freeze', False),
           cmd(f'/fill {x0} {y0 - 1} {z0} {x0 + 15} {y0 - 1} {z0 + 15} stone', expect_result=256)]
    # (x, water bottom): a pool three deep on stone, and one water layer over air
    columns = [(x0 + 4, top - 2), (x0 + 10, top)]
    for x, bottom in columns:
        if bottom < top:
            ops.append(cmd(f'/setblock {x} {bottom - 1} {z0 + 8} stone', expect_result=1))
        ops.append(cmd(f'/fill {x} {bottom} {z0 + 8} {x} {top} {z0 + 8} water', expect_result=top - bottom + 1))
        ops.append(cmd(f'/summon falling_block {x}.5 {top + 2} {z0 + 8}.5 {{BlockState:{{Name:'
                       f'"minecraft:red_concrete_powder"}},Time:1,Motion:[0d,-3d,0d]}}', expect_result=1))
    ops += [cmd('/tick unfreeze', False), {'op': 'tick', 'n': 20}, cmd('/tick freeze', False)]
    for x, _ in columns:
        ops.append(cmd(f'/execute if block {x} {top} {z0 + 8} red_concrete'))
        ops.append(cmd(f'/execute if block {x} {top - 2} {z0 + 8} red_concrete'))
        ops.append(cmd(f'/execute if block {x} {y0} {z0 + 8} red_concrete_powder'))
    return ops + setup('/tick unfreeze', f'/kill @e[type=!player,x={x0},y={y0 - 8},z={z0},dx=16,dy=32,dz=16]',
                       f'/fill {x0} {y0 - 1} {z0} {x0 + 15} {top + 4} {z0 + 15} air',
                       f'/forceload remove {x0} {z0}')
