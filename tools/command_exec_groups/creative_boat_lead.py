"""`creative boat lead`: a player with infinite materials keeps the lead they tie to a boat."""

GROUP = 'creative boat lead'

TAG = 0x0c1ead
# (gamemode, entity, leads in hand, the entity's own lead already hangs on a fence)
CLICKS = [(mode, kind, count, tied) for mode in ('creative', 'survival') for kind, count, tied in (
    ('oak_boat', 1, False), ('oak_boat', 3, False), ('oak_boat', 1, True),
    ('oak_chest_boat', 1, False), ('bamboo_raft', 1, False), ('pig', 1, False))]


def cases(cmd, setup):
    """`AbstractBoat.interact` starts with `Entity.interact`, which shrinks the lead whatever the game mode.
    `Player.interactOn` then puts the count back for `hasInfiniteMaterials`, also when it was the last lead."""
    x0, y0, z0 = 8512, 250, 8224
    x, z = x0 + 8, z0 + 8
    chunk = [[(x0 >> 4) + dx, (z0 >> 4) + dz] for dx in range(-2, 3) for dz in range(-2, 3)]
    ops = [cmd(f'/forceload add {x0} {z0}', False), {'op': 'wait_chunks', 'chunks': chunk},
           cmd(f'/fill {x0} {y0 - 1} {z0} {x0 + 15} {y0 - 1} {z0 + 15} stone', expect_result=256)]
    ops += setup(f'/setblock {x + 2} {y0} {z} oak_fence')
    for n, (mode, kind, count, tied) in enumerate(CLICKS, 1):
        uuid = f'{TAG:08x}-0000-0000-0000-{n:012x}'
        leash = f',leash:[I;{x + 2},{y0},{z}]' if tied else ''
        still = ',NoAI:1b,Silent:1b' if kind == 'pig' else ''
        ops += setup(f'/gamemode {mode} @s', f'/tp @s {x}.5 {y0} {z + 3}.0', '/clear @s')
        ops.append(cmd(f'/summon {kind} {x}.5 {y0} {z}.5 {{UUID:[I;{TAG},0,0,{n}]{still}{leash}}}', expect_result=1))
        ops += setup(f'/item replace entity @s weapon.mainhand with lead {count}')
        ops += [{'op': 'tick', 'n': 2}, {'op': 'entity_interact', 'uuid': uuid, 'at': [0.0, 0.5, 0.0]},
                cmd('/data get entity @s SelectedItem'), cmd(f'/data get entity {uuid} leash'),
                cmd('/execute if entity @e[type=item]')]
        ops += setup('/clear @s', f'/tp {uuid} ~ -200 ~', '/kill @e[type=!player]')
        ops.append({'op': 'tick', 'n': 22})
    return ops + setup('/gamemode creative @s', f'/fill {x0} {y0 - 1} {z0} {x0 + 15} {y0} {z0 + 15} air',
                       f'/forceload remove {x0} {z0}')
