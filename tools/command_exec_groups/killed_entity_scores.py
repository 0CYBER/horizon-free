"""`killed entity scores`: a killed entity's scores and team are gone for the next command (#32100)."""

GROUP = 'killed entity scores'

KINDS = ('marker', 'item_display', 'interaction', 'area_effect_cloud', 'armor_stand', 'minecart', 'end_crystal')


def cases(cmd, setup):
    """`ServerLevel.EntityCallbacks.onDestroyed` calls `Scoreboard.entityRemoved` as the entity is removed: each holder
    is listed with its score and in its team before `/kill`, and with neither in the same tick after it."""
    x, y, z = 9376, 250, 3360
    chunk = [[(x >> 4) + dx, (z >> 4) + dz] for dx in range(-2, 3) for dz in range(-2, 3)]
    ops = [cmd(f'/forceload add {x} {z}', False), {'op': 'wait_chunks', 'chunks': chunk},
           *setup('/scoreboard objectives add killed_scores dummy', '/team add killed_team')]
    for n, kind in enumerate(KINDS, 1):
        uuid = f'0000d0f2-0000-0000-0000-{n:04x}00000001'
        held = (f'/execute if score {uuid} killed_scores matches 5', '/team list killed_team')
        ops += [cmd(f'/summon {kind} {x}.5 {y} {z}.5 {{UUID:[I;{0xd0f2},0,{n},1],NoGravity:1b,Duration:600}}',
                    expect_result=1),
                *setup(f'/scoreboard players set {uuid} killed_scores 5', f'/team join killed_team {uuid}'),
                cmd(held[0], expect_result=1), cmd(held[1], expect_result=1),
                cmd(f'/kill {uuid}', expect_result=1),
                cmd(held[0]), cmd(held[1])]
    return ops + setup(f'/kill @e[type=item,x={x - 8},y={y - 8},z={z - 8},dx=16,dy=16,dz=16]',
                       '/scoreboard objectives remove killed_scores', '/team remove killed_team',
                       f'/forceload remove {x} {z}')
