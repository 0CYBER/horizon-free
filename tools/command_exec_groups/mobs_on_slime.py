"""`mobs on slime`: a slime block drags a mob that moves over it."""

GROUP = 'mobs on slime'


def cases(cmd, setup):
    """`SlimeBlock.stepOn` keeps `0.4 + |dy| * 0.2` of the horizontal speed each tick a mob stands on it, unless `|dy|`
    is 0.1 or more. Mobs that can't walk by themselves (`movement_speed` 0) are pushed along a lane of slime, of stone,
    and off a drop onto slime."""
    x0, y0, z0 = 6880, 250, 6752
    chunk = [[(x0 >> 4) + dx, (z0 >> 4) + dz] for dx in range(-2, 3) for dz in range(-2, 3)]
    ops = [cmd(f'/forceload add {x0} {z0}', False), {'op': 'wait_chunks', 'chunks': chunk},
           *setup(f'/fill {x0} {y0 - 1} {z0} {x0 + 15} {y0 - 1} {z0 + 15} slime_block',
                  f'/fill {x0} {y0 - 1} {z0} {x0 + 15} {y0 - 1} {z0 + 3} stone')]
    lanes = [('cow', 1, 0), ('cow', 5, 0), ('zombified_piglin', 8, 0), ('pig', 11, 1.5)]
    uuids = []
    for n, (kind, z, drop) in enumerate(lanes, 1):
        uuids.append(f'0000d0e0-0000-0000-0000-{n:04x}00000001')
        ops.append(cmd(f'/summon {kind} {x0 + 2}.5 {y0 + drop} {z0 + z}.5 '
                       f'{{UUID:[I;{0xd0e0},0,{n},1],Motion:[0.6d,0.0d,0.0d],PersistenceRequired:1b,Silent:1b,'
                       'attributes:[{id:"minecraft:movement_speed",base:0.0d}]}', expect_result=1))
    for ticks in (1, 1, 1, 7, 20):
        ops.append({'op': 'tick', 'n': ticks})
        ops += [cmd(f'/data get entity {uuid} {path}') for uuid in uuids for path in ('Pos[0]', 'Motion[0]')]
    return ops + setup(*(f'/kill {uuid}' for uuid in uuids),
                       f'/kill @e[type=item,x={x0},y={y0 - 8},z={z0},dx=16,dy=16,dz=16]',
                       f'/fill {x0} {y0 - 1} {z0} {x0 + 15} {y0 - 1} {z0 + 15} air', f'/forceload remove {x0} {z0}')
