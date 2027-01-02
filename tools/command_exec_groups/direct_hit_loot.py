"""`loot of a direct hit`: the explosion of a fireball or wither skull destroys what its own hit made drop."""

GROUP = 'loot of a direct hit'

STONE = '{id:"minecraft:stone",count:1}'
CHEST = 'Items:[' + ','.join(f'{{Slot:{n}b,id:"minecraft:{item}",count:1}}'
                              for n, item in enumerate(('dirt', 'sand', 'clay', 'diamond'))) + ']'
HELD = f'equipment:{{mainhand:{STONE}}},drop_chances:{{mainhand:2f}}'

# Name, entity, its saved fields.
VICTIMS = [
    ('killed by the hit', 'villager', f'NoAI:1b,Health:1f,{HELD}'),
    ('killed by the explosion', 'villager', f'NoAI:1b,Health:10f,{HELD}'),
    ('chest boat', 'oak_chest_boat', CHEST),
    ('boat', 'oak_boat', ''),
    ('chest minecart', 'chest_minecart', CHEST),
    ('protected chest boat', 'oak_chest_boat', f'Invulnerable:1b,{CHEST}'),
    ('item frame', 'item_frame', f'Facing:4b,Item:{STONE}'),
    ('empty item frame', 'item_frame', 'Facing:4b'),
    ('fixed item frame', 'item_frame', f'Facing:4b,Fixed:1b,Item:{STONE}'),
]
SHOTS = [('fireball', ''), ('wither_skull', ''), ('wither_skull', 'dangerous:1b,'), ('small_fireball', '')]
# A small fireball does not explode: its rows show what a hit without an explosion leaves.
# Its item frames are left out: Horizon's small fireballs do not hurt those yet.
SHOWN = {'fireball': len(VICTIMS), 'wither_skull': len(VICTIMS), 'small_fireball': 6}


def cases(cmd, setup):
    """`LargeFireball.onHit` and `WitherSkull.onHit` run `super.onHit` first: the hurt of `onHitEntity` runs
    `LivingEntity.die` or `VehicleEntity.destroy`, so the loot is in the level when `explode` lists the entities
    in reach. What the explosion itself kills or breaks drops after that list is made, and survives."""
    x0, y0, z0 = 9216, 250, 9216
    ops = [cmd(f'/forceload add {x0} {z0} {x0 + 63} {z0 + 95}', False),
           {'op': 'wait_chunks', 'chunks': [[(x0 >> 4) + dx, (z0 >> 4) + dz] for dx in range(4) for dz in range(6)]}]
    ops += setup('/gamerule mob_drops true', '/gamerule entity_drops true')
    for s, (shot, fields) in enumerate(SHOTS):
        for v, (_, kind, saved) in enumerate(VICTIMS[:SHOWN[shot]]):
            x, z = x0 + 8 + 16 * s, z0 + 5 + 9 * v
            ops += setup(f'/fill {x - 5} {y0 - 1} {z - 3} {x + 5} {y0 - 1} {z + 3} bedrock strict')
            if kind == 'item_frame':
                ops += setup(f'/setblock {x + 1} {y0} {z} bedrock')
            comma = ',' if saved else ''
            ops += setup(
                f'/summon {kind} {x}.5 {y0} {z}.5 {{UUID:[I;51,0,{s},{v}]{comma}{saved}}}',
                f'/summon {shot} {x - 2}.5 {y0}.3 {z}.5 {{{fields}Motion:[1.5d,0d,0d]}}')
    ops.append({'op': 'tick', 'n': 4})
    for s, (shot, _) in enumerate(SHOTS):
        for v in range(SHOWN[shot]):
            x, z = x0 + 8 + 16 * s, z0 + 5 + 9 * v
            area = f'x={x - 6},y={y0 - 1},z={z - 4},dx=12,dy=5,dz=8'
            for test in (f'@e[type=item,{area}]', f'@e[type=!item,type=!player,type=!experience_orb,{area}]'):
                ops.append(cmd(f'/execute if entity {test}'))
    # `MinecartTNT.destroy`: a burning shot lights it, a wither skull, which never burns, breaks it.
    clear = f'/kill @e[type=!player,x={x0},y={y0 - 8},z={z0},dx=64,dy=16,dz=96]'
    ops += setup(clear)
    for s, (shot, fields) in enumerate(SHOTS):
        x, z = x0 + 8 + 16 * s, z0 + 5
        ops += setup(f'/fill {x - 5} {y0} {z - 3} {x + 5} {y0} {z + 3} air',
                     f'/summon tnt_minecart {x}.5 {y0} {z}.5 {{UUID:[I;51,0,8,{s}]}}',
                     f'/summon {shot} {x - 2}.5 {y0}.3 {z}.5 {{{fields}Motion:[1.5d,0d,0d]}}')
        ops += [{'op': 'tick', 'n': 45}, cmd(f'/execute if entity @e[type=!player,x={x - 6},y={y0 - 1},z={z - 4},'
                                             'dx=12,dy=5,dz=8]')]
    # `WitherSkull.onHitEntity`: whatever its hit ends, a boat too, heals the skull's owner by 5.
    x, z = x0 + 8, z0 + 92
    ops += setup(f'/fill {x - 5} {y0 - 1} {z - 2} {x + 5} {y0 - 1} {z + 2} bedrock strict',
                 f'/summon cow {x + 20} {y0} {z} {{UUID:[I;51,0,9,0],NoAI:1b,NoGravity:1b,Health:2f}}',
                 f'/summon oak_boat {x}.5 {y0} {z}.5',
                 f'/summon wither_skull {x - 2}.5 {y0}.3 {z}.5 {{Owner:[I;51,0,9,0],Motion:[1.5d,0d,0d]}}')
    ops += [{'op': 'tick', 'n': 6}, cmd('/data get entity 00000033-0000-0000-0000-000900000000 Health')]
    # `BlockAttachedEntity.hurtServer`: with mobGriefing off a frame refuses a mob's shot, but not that of a mob
    # that is gone by then (`Projectile.getOwner`). The explosion itself leaves the frame alone.
    ops += setup(clear, '/gamerule mob_griefing false')
    lanes = [(shot, gone) for shot in ('fireball', 'wither_skull') for gone in (False, True)]
    for n, (shot, _) in enumerate(lanes):
        x, z = x0 + 8 + 16 * n, z0 + 5
        ops += setup(f'/fill {x - 5} {y0} {z - 3} {x + 5} {y0} {z + 3} air',
                     f'/setblock {x + 1} {y0} {z} bedrock',
                     f'/summon item_frame {x}.5 {y0} {z}.5 {{Facing:4b}}',
                     f'/summon cow {x} {y0} {z + 20} {{UUID:[I;51,0,10,{n}],NoAI:1b,NoGravity:1b,Silent:1b}}',
                     f'/summon {shot} {x - 2}.5 {y0}.3 {z}.5 {{UUID:[I;51,0,11,{n}],Owner:[I;51,0,10,{n}],'
                     'acceleration_power:0d}')
    ops.append({'op': 'tick', 'n': 1})
    for n, (_, gone) in enumerate(lanes):
        if gone:
            ops += setup(f'/kill 00000033-0000-0000-0000-000a0000000{n}')
    ops.append({'op': 'tick', 'n': 25})
    for n in range(len(lanes)):
        ops += setup(f'/data merge entity 00000033-0000-0000-0000-000b0000000{n} {{Motion:[1.5d,0d,0d]}}')
    ops.append({'op': 'tick', 'n': 4})
    for n in range(len(lanes)):
        x, z = x0 + 8 + 16 * n, z0 + 5
        area = f'x={x - 6},y={y0 - 1},z={z - 4},dx=12,dy=5,dz=8'
        for kind in ('item_frame', 'item', 'fireball', 'wither_skull'):
            ops.append(cmd(f'/execute if entity @e[type={kind},{area}]'))
    ops += setup('/gamerule mob_griefing true')
    return ops + setup('/gamerule mob_drops false', '/gamerule entity_drops false',
                       clear,
                       f'/fill {x0} {y0 - 1} {z0} {x0 + 63} {y0 + 3} {z0 + 95} air',
                       f'/forceload remove {x0} {z0} {x0 + 63} {z0 + 95}')
