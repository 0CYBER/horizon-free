"""`ominous spawner trident`: an ominous item spawner shoots a trident down instead of dropping it (#20775)."""

GROUP = 'ominous spawner trident'


def cases(cmd, setup):
    """`OminousItemSpawner.spawnItem`: a `ProjectileItem` (the trident is one) is fired along `Direction.DOWN`
    through `Projectile.spawnProjectileUsingShoot` with its `DispenseConfig` (power 1.1, uncertainty 6), then
    `setOwner(spawner)`. `TridentItem.asProjectile` builds a `ThrownTrident` of one item with `pickup` allowed. The
    spawner (three tridents, `spawn_item_after_ticks` 5) is summoned with the randoms synced, so the trident's own
    random draws the same spread in both engines; the trident is read on the tick it appears and one tick later."""
    x0, y0, z0 = 9248, 250, 2976
    at = f'{x0 + 8}.5 {y0 + 12} {z0 + 8}.5'
    trident = f'@e[type=trident,x={x0 + 8}.5,y={y0 + 12},z={z0 + 8}.5,distance=..4,limit=1]'
    # Entities tick once every chunk within 2 columns is loaded (ChunkMap.prepareEntityTickingChunk).
    chunk = [[(x0 >> 4) + dx, (z0 >> 4) + dz] for dx in range(-2, 3) for dz in range(-2, 3)]
    ops = [cmd(f'/forceload add {x0} {z0}', False), {'op': 'wait_chunks', 'chunks': chunk},
           cmd(f'/fill {x0} {y0 - 1} {z0} {x0 + 15} {y0 - 1} {z0 + 15} stone', expect_result=256),
           {'op': 'sync_randoms', 'uniquifier': 20775, 'entity_id': 20_775_000, 'level_seed': 20775},
           cmd(f'/summon ominous_item_spawner {at} {{UUID:[I;20775,0,0,1],spawn_item_after_ticks:5L,'
               'item:{id:"minecraft:trident",count:3}}', expect_result=1),
           {'op': 'tick', 'n': 5}]
    for step in (0, 1):
        if step:
            ops.append({'op': 'tick', 'n': step})
        ops.append(cmd('/execute if entity 00005127-0000-0000-0000-000000000001'))
        ops.append(cmd(f'/execute if entity @e[type=item,x={x0 + 8}.5,y={y0 + 6},z={z0 + 8}.5,distance=..8]'))
        for key in ('pickup', 'Owner', 'item.id', 'item.count', 'Pos', 'Motion'):
            ops.append(cmd(f'/data get entity {trident} {key}'))
    return ops + setup(f'/kill @e[type=!player,x={x0},y={y0 - 8},z={z0},dx=16,dy=32,dz=16]',
                       f'/fill {x0} {y0 - 1} {z0} {x0 + 15} {y0 - 1} {z0 + 15} air',
                       f'/forceload remove {x0} {z0}')
