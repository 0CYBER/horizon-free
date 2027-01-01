"""Potion contents that leave `minecraft:` out of the potion's id."""

GROUP = 'potion short names'

CONTENTS = (('"{0}"', ''), ('{{potion:"{0}"}}', ''), ('{{potion:"{0}"}}', ':'), ('{{potion:"{0}"}}', 'minecraft:'))


def cases(cmd, setup):
    """`PotionContents.CODEC` takes a bare id or a compound, and `Identifier.parse` reads the id in both."""
    x, y, z = 8864, 250, 8224
    chunks = [[(x >> 4) + dx, (z >> 4) + dz] for dx in range(-2, 3) for dz in range(-2, 3)]
    at = f'{x + 8} {y} {z + 8}'
    block = [x + 8, y, z + 8]
    ops = [cmd(f'/forceload add {x} {z}', False), {'op': 'wait_chunks', 'chunks': chunks},
           cmd(f'/fill {x} {y - 1} {z} {x + 15} {y - 1} {z + 15} stone', expect_result=256),
           *setup('/gamemode survival @s', f'/tp @s {x + 8}.5 {y} {z + 10}.5 180 45')]
    for form, namespace in CONTENTS:
        water, swiftness = (form.format(namespace + potion) for potion in ('water', 'swiftness'))
        bottle = f'potion[potion_contents={water}]'

        def splash(kind, contents, height):
            return setup(f'/summon {kind} {x + 8}.5 {y + height} {z + 8}.5 '
                         f'{{Item:{{id:"{kind}",count:1,components:{{potion_contents:{contents}}}}}}}')

        # Brewing.
        ops += [*setup(f'/setblock {at} brewing_stand{{Fuel:20b}}',
                       f'/item replace block {at} container.0 with {bottle}',
                       f'/item replace block {at} container.3 with nether_wart'),
                {'op': 'tick', 'n': 405}, cmd(f'/data get block {at} Items', expect_result=1)]
        # Mud, from a dispenser and by hand, and a cauldron.
        ops += [*setup(f'/setblock {at} dispenser[facing=up]', f'/setblock {x + 8} {y + 1} {z + 8} dirt',
                       f'/item replace block {at} container.0 with {bottle}'),
                {'op': 'crafter_tick', 'pos': block},
                cmd(f'/execute if block {x + 8} {y + 1} {z + 8} mud', expect_result=1),
                *setup(f'/setblock {x + 8} {y + 1} {z + 8} air')]
        for target, result in (('dirt', 'mud'), ('cauldron', 'water_cauldron[level=1]')):
            ops += [*setup(f'/setblock {at} {target}', '/clear @s',
                           f'/item replace entity @s weapon.mainhand with {bottle}'),
                    {'op': 'use_block', 'pos': block, 'face': 1},
                    cmd(f'/execute if block {at} {result}', expect_result=1),
                    cmd('/data get entity @s Inventory')]
        # Splashed water.
        for kind in ('splash_potion', 'lingering_potion'):
            ops += [*setup(f'/setblock {at} campfire'), *splash(kind, water, 2), {'op': 'tick', 'n': 12},
                    cmd(f'/execute if block {at} campfire[lit=false]', expect_result=1),
                    *setup(f'/setblock {at} air', f'/summon blaze {x + 8}.5 {y} {z + 8}.5 {{NoAI:1b,Silent:1b}}'),
                    *splash(kind, water, 4), {'op': 'tick', 'n': 12},
                    cmd('/data get entity @e[type=blaze,limit=1] Health'),
                    *setup('/kill @e[type=!player]'), {'op': 'tick', 'n': 1}]
        # A cloud's own contents.
        effect = f'{{custom_effects:[{{id:"{namespace}speed",duration:200}}]}}'
        for contents in (swiftness, effect):
            ops += [*setup(f'/summon cow {x + 8}.5 {y} {z + 8}.5 {{NoAI:1b,Silent:1b}}',
                           f'/summon area_effect_cloud {x + 8}.5 {y} {z + 8}.5 '
                           f'{{Radius:3f,Duration:100,WaitTime:0,potion_contents:{contents}}}'),
                    {'op': 'tick', 'n': 25}, cmd('/data get entity @e[type=cow,limit=1] active_effects[0].id'),
                    *setup('/kill @e[type=!player]'), {'op': 'tick', 'n': 1}]
        ops += [*setup(f'/summon cow {x + 8}.5 {y} {z + 8}.5 '
                       f'{{NoAI:1b,Silent:1b,active_effects:[{{id:"{namespace}speed",duration:200}}]}}'),
                cmd('/data get entity @e[type=cow,limit=1] active_effects[0].id'),
                *setup('/kill @e[type=!player]'), {'op': 'tick', 'n': 1}]
        # Both spellings are the same item.
        ops += [*setup('/clear @s', f'/give @s splash_potion[potion_contents={swiftness},max_stack_size=16]',
                       '/give @s splash_potion[potion_contents={potion:"minecraft:swiftness"},max_stack_size=16]'),
                cmd('/data get entity @s Inventory', expect_result=1)]
    return ops + setup('/clear @s', '/gamemode creative @s', f'/fill {x} {y - 1} {z} {x + 15} {y} {z + 15} air',
                       f'/forceload remove {x} {z}')
