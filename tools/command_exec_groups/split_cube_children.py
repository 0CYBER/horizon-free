"""`split cube children`: what the small cubes keep of the slime, magma cube or sulfur cube that split."""

GROUP = 'split cube children'

KINDS = ('slime', 'magma_cube', 'sulfur_cube')
PATHS = ('Tags', 'data', 'CustomName', 'CustomNameVisible', 'Silent', 'NoAI', 'NoGravity', 'PersistenceRequired',
         'Invulnerable', 'Glowing', 'LeftHanded', 'CanPickUpLoot', 'PortalCooldown', 'invulnerable_time',
         'active_effects[0].id', 'AbsorptionAmount', 'Fire', 'HasVisualFire', 'TicksFrozen', 'Health', 'Size',
         'from_bucket', 'AgeLocked', 'Age', 'ForcedAge', 'fall_distance', 'equipment', 'drop_chances',
         'DeathLootTable', 'DeathLootTableSeed', 'Motion')


def cases(cmd, setup):
    """`AbstractCubeMob.remove` makes each child with `convertTo`, and `ConversionType.convertCommon` copies the
    parent's tags, custom data and flags to it. Slimes and magma cubes split into a random number of children, so one
    child is read, and a selector looks for any child without the parent's tag."""
    x, y, z = 9888, 250, 3872
    chunk = [[(x >> 4) + dx, (z >> 4) + dz] for dx in range(-2, 3) for dz in range(-2, 3)]
    box = f'x={x - 12},y={y - 12},z={z - 12},dx=40,dy=24,dz=24'
    ops = [cmd(f'/forceload add {x} {z}', False), {'op': 'wait_chunks', 'chunks': chunk},
           *setup('/scoreboard objectives add split_cubes dummy', '/team add split_cubes', f'/tp @s {x}.5 {y} {z}.5')]
    full = ('Tags:["split_a","split_b"],data:{owner:"arena",wave:3},CustomName:"Boss",CustomNameVisible:1b,Silent:1b,'
            'NoAI:1b,NoGravity:1b,PersistenceRequired:1b,Glowing:1b,LeftHanded:1b,CanPickUpLoot:1b,PortalCooldown:200,'
            'from_bucket:1b,Team:"split_cubes",DeathLootTable:"minecraft:empty",HasVisualFire:1b,'
            'active_effects:[{id:"minecraft:fire_resistance",duration:2000}]')
    for kind in KINDS:
        for plain in (False, True):
            data = 'NoAI:1b,NoGravity:1b,PersistenceRequired:1b' if plain else full
            one = f'@e[type={kind},{box},limit=1]'
            ops += [cmd(f'/summon {kind} {x}.5 {y} {z}.5 {{Size:3,{data}}}', expect_result=1),
                    {'op': 'tick', 'n': 1},
                    *setup(f'/scoreboard players set {one} split_cubes 5', f'/kill {one}'), {'op': 'tick', 'n': 20},
                    cmd(f'/execute if entity @e[type={kind},{box}] run say split', expect_result=1)]
            ops += [cmd(f'/execute as {one} run data get entity @s {path}') for path in PATHS]
            ops += [cmd(f'/execute if entity @e[type={kind},{box},{test}] run say found')
                    for test in ('tag=split_a', 'tag=!split_a', 'tag=split_b', 'tag=!split_b', 'team=split_cubes',
                                 'team=!split_cubes', 'scores={split_cubes=5}', 'nbt={data:{owner:"arena",wave:3}}')]
            ops += [cmd(f'/execute unless entity @e[type={kind},{box},nbt=!{{data:{{owner:"arena",wave:3}}}}] run say all'),
                    *setup(f'/execute as @e[type={kind},{box}] run data merge entity @s {{Size:0}}',
                           f'/kill @e[type={kind},{box}]'), {'op': 'tick', 'n': 21}]
    # The same `convertCommon` runs when one mob turns into another.
    drowned = f'@e[type=drowned,{box},limit=1]'
    ops += [cmd(f'/summon zombie {x}.5 {y} {z}.5 {{Tags:["turned"],data:{{owner:"arena",wave:3}},NoGravity:1b,'
                'PersistenceRequired:1b,Silent:1b,IsBaby:0b}', expect_result=1),
            *setup(f'/fill {x - 1} {y} {z - 1} {x + 1} {y + 3} {z + 1} water',
                   f'/data merge entity @e[type=zombie,{box},limit=1] {{DrownedConversionTime:2}}'),
            {'op': 'tick', 'n': 5}]
    ops += [cmd(f'/execute as {drowned} run data get entity @s {path}') for path in ('Tags', 'data')]
    ops += setup(f'/kill {drowned}', f'/fill {x - 1} {y} {z - 1} {x + 1} {y + 3} {z + 1} air')
    return ops + setup('/scoreboard objectives remove split_cubes', '/team remove split_cubes',
                       f'/kill @e[type=item,{box}]', f'/kill @e[type=experience_orb,{box}]',
                       '/tp @s 8.5 230 8.5 0 0', f'/forceload remove {x} {z}') + [{'op': 'tick', 'n': 2}]
