"""`dragon flap sensor`: a sitting dragon's wing beat posts `minecraft:flap`, which a sculk sensor hears (#20726)."""

GROUP = 'dragon flap sensor'


def cases(cmd, setup):
    """`EnderDragon.aiStep` starts with `Entity.processFlappingMovement`: when `isFlapping` (last tick's
    `oFlapTime` and `flapTime` crossing cos -0.3 upwards), the dragon posts `GameEvent.FLAP` from its position. A
    sitting dragon (`DragonPhase:6`, no player in its 20-block scan) steps `flapTime` by a fixed 0.1 a tick, so the
    beats come at fixed ticks. A sculk sensor 5.5 blocks under it is read every tick: the tick it turns active
    pins the first beat and the vibration's travel. Mob griefing is off, so `checkWalls` breaks nothing."""
    x0, y0, z0 = 9248, 250, 2592
    sensor = f'{x0 + 8} {y0} {z0 + 8}'
    dragon = '@e[type=ender_dragon,tag=flap_sensor,limit=1]'
    # Entities tick once every chunk within 2 columns is loaded (ChunkMap.prepareEntityTickingChunk).
    chunk = [[(x0 >> 4) + dx, (z0 >> 4) + dz] for dx in range(-2, 3) for dz in range(-2, 3)]
    ops = [cmd(f'/forceload add {x0} {z0}', False), {'op': 'wait_chunks', 'chunks': chunk},
           cmd('/gamerule mob_griefing false', False),
           cmd(f'/setblock {sensor} sculk_sensor', expect_result=1),
           # A new sensor joins the listeners within ten ticks: it is in place before the dragon comes.
           {'op': 'tick', 'n': 12},
           cmd(f'/execute if block {sensor} sculk_sensor[sculk_sensor_phase=inactive]'),
           cmd(f'/summon ender_dragon {x0 + 8}.5 {y0 + 6} {z0 + 8}.5 {{Tags:["flap_sensor"],DragonPhase:6}}',
               expect_result=1)]
    for _ in range(30):
        ops.append({'op': 'tick', 'n': 1})
        ops.append(cmd(f'/execute if block {sensor} sculk_sensor[sculk_sensor_phase=active]'))
    ops.append(cmd(f'/data get block {sensor} last_vibration_frequency'))
    ops.append(cmd(f'/data get entity {dragon} DragonPhase'))
    return ops + setup(f'/kill {dragon}', '/gamerule mob_griefing true', f'/setblock {sensor} air',
                       f'/forceload remove {x0} {z0}')
