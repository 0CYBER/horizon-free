"""`mob fall immunity`: which mobs a six-block landing hurts (#32096)."""

GROUP = 'mob fall immunity'


def cases(cmd, setup):
    """`LivingEntity.causeFallDamage` hurts nothing in `#fall_damage_immune`: a snow golem and a copper golem keep
    their health, a pig loses 3 of its 10 and the smallest slime, which the tag leaves out, dies of it."""
    x0, y0, z0 = 9248, 250, 3360
    chunk = [[(x0 >> 4) + dx, (z0 >> 4) + dz] for dx in range(-2, 3) for dz in range(-2, 3)]
    ops = [cmd(f'/forceload add {x0} {z0}', False), {'op': 'wait_chunks', 'chunks': chunk},
           *setup(f'/fill {x0} {y0 - 1} {z0} {x0 + 15} {y0 - 1} {z0 + 15} stone')]
    uuids = []
    for n, (kind, extra) in enumerate((('snow_golem', ''), ('copper_golem', ''), ('pig', ''), ('slime', ',Size:0')), 1):
        uuids.append(f'0000d0f0-0000-0000-0000-{n:04x}00000001')
        ops.append(cmd(f'/summon {kind} {x0 + 3 * n}.5 {y0 + 6} {z0 + 8}.5 '
                       f'{{UUID:[I;{0xd0f0},0,{n},1],PersistenceRequired:1b,Silent:1b,'
                       f'attributes:[{{id:"minecraft:movement_speed",base:0.0d}}]{extra}}}', expect_result=1))
    for ticks in (24, 30):
        ops.append({'op': 'tick', 'n': ticks})
        ops += [cmd(f'/data get entity {uuid} Health') for uuid in uuids]
    return ops + setup(f'/data merge entity {uuids[3]} {{Size:0}}', *(f'/kill {uuid}' for uuid in uuids),
                       f'/kill @e[type=item,x={x0},y={y0 - 8},z={z0},dx=16,dy=20,dz=16]',
                       f'/fill {x0} {y0 - 1} {z0} {x0 + 15} {y0 - 1} {z0 + 15} air', f'/forceload remove {x0} {z0}')
