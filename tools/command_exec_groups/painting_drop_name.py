"""`painting drop name`: a named painting drops its item under its name, however it breaks (#20769)."""

GROUP = 'painting drop name'


def cases(cmd, setup):
    """`Painting.dropItem` sets the dropped stack's `custom_name` to the painting's `getCustomName()` (no name
    for an unnamed one) when `entity_drops` is on. Kebab paintings face east on obsidian (which no blast breaks):
    two are broken by `/damage` (named, unnamed), one by a primed TNT's blast, and one loses its wall and goes at
    `BlockAttachedEntity.tick`'s 100-tick `survives` check. Each dropped item's `custom_name` is read."""
    x0, y0, z0 = 9248, 250, 2848
    y = y0 + 1
    # Entities tick once every chunk within 2 columns is loaded (ChunkMap.prepareEntityTickingChunk).
    chunk = [[(x0 >> 4) + dx, (z0 >> 4) + dz] for dx in range(-2, 3) for dz in range(-2, 3)]
    ops = [cmd(f'/forceload add {x0} {z0}', False), {'op': 'wait_chunks', 'chunks': chunk},
           cmd(f'/fill {x0} {y0} {z0} {x0 + 15} {y0} {z0 + 15} obsidian', expect_result=256),
           cmd('/gamerule entity_drops true', False)]
    # (tag, x, z, name): the painting hangs at x, its wall at x - 1
    paintings = [('hit', 3, 2, ',CustomName:"Mona"'), ('plain', 3, 6, ''), ('wall', 3, 13, ',CustomName:"Mona"'),
                 ('blast', 12, 8, ',CustomName:{text:"Mona",color:"gold"}')]
    for tag, dx, dz, name in paintings:
        x, z = x0 + dx, z0 + dz
        ops.append(cmd(f'/setblock {x - 1} {y} {z} obsidian', expect_result=1))
        ops.append(cmd(f'/summon painting {x}.5 {y} {z}.5 {{Tags:["drop_{tag}"],facing:3b,'
                       f'variant:"minecraft:kebab",block_pos:[I;{x},{y},{z}]{name}}}', expect_result=1))

    def dropped(tag):
        _, dx, dz, _ = next(p for p in paintings if p[0] == tag)
        near = f'x={x0 + dx}.5,y={y},z={z0 + dz}.5,distance=..3'
        ops.append(cmd(f'/execute if entity @e[type=painting,tag=drop_{tag}]'))
        ops.append(cmd(f'/data get entity @e[type=item,{near},limit=1] Item.id'))
        ops.append(cmd(f'/data get entity @e[type=item,{near},limit=1] Item.components."minecraft:custom_name"'))

    ops.append(cmd('/damage @e[type=painting,tag=drop_hit,limit=1] 1', expect_result=1))
    ops.append(cmd('/damage @e[type=painting,tag=drop_plain,limit=1] 1', expect_result=1))
    dropped('hit')
    dropped('plain')
    ops.append(cmd(f'/setblock {x0 + 2} {y} {z0 + 13} air', expect_result=1))
    ops.append({'op': 'tick', 'n': 110})
    dropped('wall')
    ops.append(cmd(f'/summon tnt {x0 + 14}.5 {y} {z0 + 8}.5 {{fuse:1}}', expect_result=1))
    ops.append({'op': 'tick', 'n': 5})
    dropped('blast')
    return ops + setup('/gamerule entity_drops false',
                       f'/kill @e[type=!player,x={x0},y={y0 - 8},z={z0},dx=16,dy=24,dz=16]',
                       f'/fill {x0} {y0} {z0} {x0 + 15} {y0 + 2} {z0 + 15} air',
                       f'/forceload remove {x0} {z0}')
