"""`vehicles and stands on slime`: boats, minecarts and armor stands slide over and land on slime and beds (#30886)."""

GROUP = 'vehicles and stands on slime'

KINDS = [('oak_boat', ''), ('oak_chest_boat', ''), ('minecart', ''), ('tnt_minecart', ''), ('armor_stand', ''),
         ('armor_stand', 'Small:1b')]


def cases(cmd, setup):
    """`SlimeBlock.stepOn` drags what moves over it once for each `applyEffectsFromBlocks`: twice a tick for a boat or a
    minecart, once for an armor stand. `Entity.restituteMovementAfterCollisions` turns a landing on slime or a bed
    round, and `Entity.move` ends with `getBlockSpeedFactor`. One lane for each entity, all in the same ticks."""
    x0, y0, z0 = 6880, 250, 6752
    # What moves, its NBT, the lane's block, how far above it the entity starts, its speed along the lane or [x, y, z].
    lanes = [(kind, nbt, 'slime_block', drop, 0.4) for kind, nbt in KINDS for drop in (0, 1.5)]
    lanes += [(kind, nbt, 'white_bed[part=head]', 1.5, 0.2) for kind, nbt in KINDS]
    lanes += [('armor_stand', nbt, block, 0, 0.4) for nbt in ('', 'Small:1b') for block in ('honey_block', 'soul_sand')]
    lanes += [('oak_boat', '', 'honey_block', 1.5, 0.2), ('minecart', '', 'soul_sand', 1.5, 0.2)]
    lanes += [(kind, nbt, 'stone', 1.5, 0.4) for kind, nbt in KINDS[::2]]
    # No physics, no bounce and no drag.
    lanes += [('armor_stand', nbt, block, 0, 0.4) for nbt in ('NoGravity:1b', 'Marker:1b')
              for block in ('slime_block', 'soul_sand')]
    # The block 0.2 below the feet counts: slime works through a carpet.
    lanes += [(kind, nbt, 'white_carpet', drop, 0.4) for kind, nbt in KINDS[::2] for drop in (0, 1.5)]
    # A stand's own attributes: its efficiency undoes soul sand, and its bounciness needs no slime.
    lanes += [('armor_stand', 'attributes:[{id:"minecraft:movement_efficiency",base:0.5d}]', 'soul_sand', 0, 0.4),
              ('armor_stand', 'attributes:[{id:"minecraft:bounciness",base:0.5d}]', 'stone', 1.5, 0.4),
              ('armor_stand', 'attributes:[{id:"minecraft:bounciness",base:0.5d}]', 'honey_block', 1.5, 0.4)]
    # Soul Speed keeps a stand's speed on soul sand, and not on honey.
    boots = 'equipment:{feet:{id:"minecraft:diamond_boots",components:{"minecraft:enchantments":{"minecraft:soul_speed":3}}}}'
    lanes += [('armor_stand', boots, block, drop, 0.4) for block, drop in (('soul_sand', 0), ('soul_sand', 1.5),
                                                                         ('honey_block', 0))]
    # Slow Falling and the air drag count for the fall, the rest and the bounce.
    slow = 'active_effects:[{id:"minecraft:slow_falling",duration:-1}]'
    lanes += [('armor_stand', slow, block, drop, 0.4) for block in ('slime_block', 'stone') for drop in (0, 1.5)]
    lanes += [('armor_stand', f'attributes:[{{id:"minecraft:air_drag_modifier",base:{base}d}}]', 'slime_block', 1.5, 0.2)
              for base in (0, 2)]
    # What the boots add counts from the first move.
    boots = ('equipment:{feet:{id:"minecraft:diamond_boots",components:{"minecraft:attribute_modifiers":[{type:'
             '"minecraft:movement_efficiency",id:"horizon:boots",amount:1.0d,operation:"add_value",slot:"feet"}]}}}')
    lanes += [('armor_stand', boots, 'soul_sand', 0, 0.4)]
    # A landing no faster than one tick of gravity does not bounce.
    lanes += [(kind, nbt, 'slime_block', 0.02, 0.2) for kind, nbt in KINDS[::2]]
    # A minecart that rolls on rails over slime is not on the ground.
    lanes += [('minecart', '', 'rail', 0, 0.3)]
    # Slime drags both horizontal speeds.
    lanes += [(kind, nbt, 'slime_block', 0, [0.2, 0, 0.2]) for kind, nbt in KINDS[::2]]
    # A boat that shoots through two blocks of water to the floor: `AbstractBoat.getWaterLevelAbove` then reads the
    # speed that the landing left (`lastYd`), 0 on stone and upward on slime.
    lanes += [('oak_boat', '', f'pool of {block}', 2.5, [0, -3.5, 0]) for block in ('stone', 'slime_block')]
    step = 4
    depth = len(lanes) * step
    chunks = [[(x0 >> 4) + dx, (z0 >> 4) + dz] for dx in range(-1, 2) for dz in range(-1, (depth >> 4) + 2)]
    ops = [cmd(f'/forceload add {x0} {z0} {x0 + 15} {z0 + depth}', False), {'op': 'wait_chunks', 'chunks': chunks}]
    uuids = []
    for n, (kind, nbt, block, drop, speed) in enumerate(lanes):
        z = z0 + n * step + 1
        row = f'{x0} {y0 - 1} {z - 1} {x0 + 15} {y0 - 1} {z + 1}'
        over = {'rail': 'rail[shape=east_west]', 'white_carpet': 'white_carpet'}.get(block)
        if block.startswith('pool of '):
            ops += setup(f'/fill {x0} {y0 - 1} {z - 2} {x0 + 15} {y0 + 1} {z + 2} stone',
                         f'/fill {x0 + 1} {y0 - 1} {z - 1} {x0 + 14} {y0 - 1} {z + 1} {block[8:]}',
                         f'/fill {x0 + 1} {y0} {z - 1} {x0 + 14} {y0 + 1} {z + 1} water')
        elif over:
            ops += setup(f'/fill {row} slime_block', f'/fill {x0} {y0} {z} {x0 + 15} {y0} {z} {over}')
        else:
            # A bed's head without its foot stays only with `strict`.
            strict = ' strict' if 'bed' in block else ''
            ops += setup(f'/fill {x0} {y0 - 2} {z - 1} {x0 + 15} {y0 - 2} {z + 1} stone', f'/fill {row} {block}{strict}')
        top = {'honey_block': -0.0625, 'soul_sand': -0.125, 'white_bed[part=head]': -0.4375, 'rail': 0.0625,
               'white_carpet': 0.0625}
        vx, vy, vz = speed if isinstance(speed, list) else (speed, 0, 0)
        uuids.append(f'0000d0e1-0000-0000-0000-{n + 1:04x}00000001')
        ops.append(cmd(f'/summon {kind} {x0 + 2}.5 {y0 + top.get(block, 0) + drop} {z}.5 '
                       f'{{UUID:[I;{0xd0e1},0,{n + 1},1],Motion:[{vx}d,{vy}d,{vz}d]{"," if nbt else ""}{nbt}}}',
                       expect_result=1))
    for ticks in (1, 1, 1, 1, 1, 2, 2, 2, 3, 3, 4, 10):
        ops.append({'op': 'tick', 'n': ticks})
        ops += [cmd(f'/data get entity {uuid} {path}') for uuid in uuids for path in ('Pos', 'Motion', 'fall_distance')]
    return ops + setup(*(f'/kill {uuid}' for uuid in uuids), f'/kill @e[type=item,x={x0},y={y0 - 20},z={z0},dx=20,dy=40,dz={depth}]',
                       *(f'/fill {x0} {y0 - 2} {z} {x0 + 15} {y0 + 1} {min(z + 63, z0 + depth)} air' for z in range(z0, z0 + depth, 64)),
                       f'/forceload remove {x0} {z0} {x0 + 15} {z0 + depth}')
