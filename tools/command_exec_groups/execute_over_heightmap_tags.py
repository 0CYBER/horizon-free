"""`execute over heightmap tags`: `positioned over` reads the tag-driven heightmaps, so it passes through a
cobweb and a bamboo sapling (#20771)."""

GROUP = 'execute over heightmap tags'

HEIGHTMAPS = ('world_surface', 'ocean_floor', 'motion_blocking', 'motion_blocking_no_leaves')


def cases(cmd, setup):
    """`ExecuteCommand`'s `positioned over <heightmap>` is `level.getHeight(type, x, z)`: one above the column's
    highest block the type counts. `world_surface` counts any block that isn't air; `ocean_floor` counts
    `#blocks_motion_in_heightmap`, `motion_blocking` that or a fluid, `motion_blocking_no_leaves`
    `#blocks_motion_in_heightmap_no_leaves` or a fluid. A cobweb and a bamboo sapling are `isSolid()` but in
    neither tag, so every type but `world_surface` lands in their cell; leaves are in the first tag only. Each
    column is a base block with the tested block on top; each row asks whether `over` landed in the top block's
    cell."""
    x0, y0, z0 = 9248, 250, 2720
    # (top block, base block): the sapling stands on dirt, where it can grow
    columns = [('cobweb', 'stone'), ('bamboo_sapling', 'dirt'), ('oak_leaves[persistent=true]', 'stone')]
    ops = [cmd(f'/forceload add {x0} {z0}', False), {'op': 'wait_chunks', 'chunks': [[x0 >> 4, z0 >> 4]]},
           cmd('/gamerule random_tick_speed 0', False)]
    for n, (top, base) in enumerate(columns):
        x = x0 + 2 + 4 * n
        ops.append(cmd(f'/setblock {x} {y0} {z0 + 8} {base}', expect_result=1))
        ops.append(cmd(f'/setblock {x} {y0 + 1} {z0 + 8} {top}', expect_result=1))
    for n, (top, _) in enumerate(columns):
        x = x0 + 2 + 4 * n
        for heightmap in HEIGHTMAPS:
            ops.append(cmd(f'/execute positioned {x} 0 {z0 + 8} positioned over {heightmap} if block ~ ~ ~ {top}'))
    return ops + setup('/gamerule random_tick_speed 3', f'/fill {x0} {y0} {z0} {x0 + 15} {y0 + 2} {z0 + 15} air',
                       f'/forceload remove {x0} {z0}')
