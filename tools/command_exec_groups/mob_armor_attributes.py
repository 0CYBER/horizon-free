"""Mob attributes shared by /attribute, loaded data and gameplay (#31736)."""

GROUP = 'loaded mob armor attributes'


def cases(cmd, setup):
    cow = '00004141-0000-0000-0000-000000000001'
    walker = '00004141-0000-0000-0000-000000000002'
    changed_op = '00004141-0000-0000-0000-000000000003'
    bases = {'armor': 8, 'armor_toughness': 4, 'max_absorption': 6, 'friction_modifier': 1}

    def entry(name):
        return (f'{{id:"minecraft:{name}",base:{bases[name]}.0d,modifiers:['
                '{id:"test:wide",amount:0.5d,operation:"add_multiplied_base"}]}')

    attrs = ','.join(entry(name) for name in bases)
    ops = [cmd('/tick freeze', expect_result=1),
           cmd('/forceload add 14320 14320', expect_result=1),
           {'op': 'wait_chunks', 'chunks': [[895, 895]]},
           cmd('/summon cow 14323.5 200 14323.5 {UUID:[I;16705,0,0,1],NoAI:1b,NoGravity:1b,'
               'PersistenceRequired:1b,attributes:[' + attrs + ']}', expect_result=1),
           # A hit before any attribute query exercises both armor and toughness.
           cmd(f'/data get entity {cow} Health 1000', expect_result=10000),
           cmd(f'/damage {cow} 6 minecraft:mob_attack', expect_result=1),
           cmd(f'/data get entity {cow} Health 1000', expect_result=6468)]
    for name, base in bases.items():
        root = f'/attribute {cow} {name}'
        ops += [cmd(f'{root} base get 100', expect_result=base * 100),
                cmd(f'{root} get 100', expect_result=base * 150),
                cmd(f'{root} modifier add test:wide 1 add_value'),  # duplicate ID must fail
                cmd(f'{root} modifier value get test:wide 100', expect_result=50)]

    # Applying a new base to an existing instance keeps omitted modifiers.
    changed = ','.join(f'{{id:"minecraft:{name}",base:4.0d}}' for name in bases)
    ops += [cmd(f'/data merge entity {cow} {{attributes:[{changed}],AbsorptionAmount:18f}}', expect_result=1),
            cmd(f'/data get entity {cow} AbsorptionAmount', expect_result=18),
            cmd('/tick step 1', expect_result=1), {'op': 'tick', 'n': 1},
            cmd(f'/data get entity {cow} AbsorptionAmount', expect_result=6)]
    for name in bases:
        root = f'/attribute {cow} {name}'
        stored = f'/data get entity {cow} attributes[{{id:"minecraft:{name}"}}]'
        ops += [cmd(f'{root} base get 100', expect_result=400),
                cmd(f'{root} get 100', expect_result=600),
                cmd(stored, expect_result=3),
                cmd(f'{root} modifier remove test:wide', expect_result=1),
                cmd(f'{root} get 100', expect_result=400),
                cmd(stored, expect_result=2)]

    # AttributeInstance.apply keeps the old operation active even after
    # removing the newer modifier with that id. Only the base is saved.
    ops += [cmd('/summon cow 14326.5 200 14326.5 {UUID:[I;16705,0,0,3],NoAI:1b,NoGravity:1b,'
                'attributes:[' + entry('armor') + ']}', expect_result=1),
            cmd(f'/attribute {changed_op} armor base set 3', expect_result=1),
            cmd(f'/data merge entity {changed_op} ' + '{attributes:[{id:"minecraft:armor",base:5.0d,'
                'modifiers:[{id:"test:wide",amount:0.75d,operation:"add_value"}]}]}', expect_result=1),
            cmd(f'/attribute {changed_op} armor get 1000', expect_result=8625),
            cmd(f'/attribute {changed_op} armor modifier remove test:wide', expect_result=1),
            cmd(f'/attribute {changed_op} armor get 1000', expect_result=7500),
            cmd(f'/data get entity {changed_op} attributes[{{id:"minecraft:armor"}}]', expect_result=2),
            # A speed change must leave the active armor operations intact.
            cmd(f'/attribute {changed_op} movement_speed base set 0.1', expect_result=1),
            cmd(f'/data get entity {changed_op} attributes[{{id:"minecraft:armor"}}].base', expect_result=5),
            cmd(f'/damage {changed_op} 6 minecraft:mob_attack', expect_result=1),
            cmd(f'/data get entity {changed_op} Health 1000', expect_result=4960),
            cmd(f'/kill {changed_op}', expect_result=1)]

    ops += _bounds(cmd)
    ops += _absorption(cmd)

    # A grounded cow with no walking speed starts with a known horizontal
    # velocity. Both spellings of the attribute load into a single instance.
    ops += [cmd('/setblock 14330 199 14330 stone', expect_result=1),
            cmd('/summon cow 14330.5 200 14330.5 {UUID:[I;16705,0,0,2],OnGround:1b,'
                'Motion:[0.1d,-0.1d,0d],PersistenceRequired:1b,attributes:['
                '{id:"minecraft:movement_speed",base:0.0d},{id:"friction_modifier",base:2.0d,'
                'modifiers:[{id:"wide",amount:0.5d,operation:"add_multiplied_base"}]},'
                '{id:"minecraft:friction_modifier",base:1.0d}]}', expect_result=1),
            cmd(f'/data get entity {walker} attributes[{{id:"minecraft:friction_modifier"}}]', expect_result=3),
            cmd(f'/attribute {walker} friction_modifier modifier value get minecraft:wide 100', expect_result=50),
            cmd(f'/data get entity {walker} Motion[0] 1000000', expect_result=100000),
            cmd('/tick step 1', expect_result=1), {'op': 'tick', 'n': 1},
            cmd(f'/data get entity {walker} Motion[0] 1000000', expect_result=36400),
            *_species(cmd),
            cmd(f'/kill {cow}', expect_result=1), cmd(f'/kill {walker}', expect_result=1),
            *setup('/setblock 14330 199 14330 air', '/forceload remove 14320 14320', '/tick unfreeze')]
    return ops


def _bounds(cmd):
    # Live NBT keeps raw bases until after the modifiers run, including
    # through an unrelated /data edit and a rebuild after a speed change.
    cow = '00004141-0000-0000-0000-000000000009'
    raw = {'armor': (-2, 4), 'armor_toughness': (22, -4), 'max_absorption': (-2, 4),
           'friction_modifier': (-2, 3)}
    entries = ','.join(f'{{id:"minecraft:{name}",base:{base}d,modifiers:['
                       f'{{id:"test:bonus",amount:{bonus}d,operation:"add_value"}}]}}'
                       for name, (base, bonus) in raw.items())
    ops = [cmd('/summon cow 14326.5 200 14326.5 {UUID:[I;16705,0,0,9],NoAI:1b,NoGravity:1b,'
               'attributes:[' + entries + ']}', expect_result=1)]
    for name, (base, bonus) in raw.items():
        ops += [cmd(f'/attribute {cow} {name} base get', expect_result=base),
                cmd(f'/attribute {cow} {name} get', expect_result=base + bonus)]
    ops += [cmd(f'/data merge entity {cow} {{Silent:1b}}', expect_result=1),
            cmd(f'/attribute {cow} movement_speed base set 0.1', expect_result=1),
            cmd(f'/attribute {cow} armor get', expect_result=2),
            cmd(f'/data get entity {cow} attributes[{{id:"minecraft:armor_toughness"}}].base',
                expect_result=22),
            cmd(f'/damage {cow} 6 minecraft:mob_attack', expect_result=1),
            cmd(f'/data get entity {cow} Health 1000', expect_result=4258),
            cmd(f'/kill {cow}', expect_result=1)]
    return ops


def _species(cmd):
    rabbit = '00004141-0000-0000-0000-000000000004'
    magma = '00004141-0000-0000-0000-000000000005'
    sulfur = '00004141-0000-0000-0000-000000000006'
    return [
        # MagmaCube.setSize runs before the incoming attributes.
        cmd('/summon magma_cube 14325.5 200 14328.5 {UUID:[I;16705,0,0,5],NoAI:1b,NoGravity:1b,'
            'Size:2,attributes:[{id:"minecraft:armor",base:5d}]}', expect_result=1),
        cmd(f'/attribute {magma} armor base get', expect_result=5),
        # Shrink before cleanup. A retained armor entry overrides the
        # size base until a merge loads the size without any attributes.
        cmd(f'/data merge entity {magma} {{Size:0}}', expect_result=1),
        cmd(f'/attribute {magma} armor base get', expect_result=5),
        cmd(f'/data merge entity {magma} {{Size:0,attributes:[]}}', expect_result=1),
        cmd(f'/attribute {magma} armor base get', expect_result=3),
        cmd(f'/kill {magma}', expect_result=1),
        # A killer rabbit sets its armor after loading attributes.
        cmd('/summon rabbit 14325.5 200 14323.5 {UUID:[I;16705,0,0,4],NoAI:1b,NoGravity:1b,'
            'RabbitType:99,attributes:[{id:"minecraft:armor",base:3d,modifiers:['
            '{id:":wide",amount:2d,operation:"add_value"}]}]}', expect_result=1),
        cmd(f'/attribute {rabbit} armor base get', expect_result=8),
        cmd(f'/attribute {rabbit} armor get', expect_result=10),
        cmd(f'/data get entity {rabbit} attributes[{{id:"minecraft:armor"}}].modifiers', expect_result=1),
        cmd(f'/kill {rabbit}', expect_result=1),
        # The sulfur cube shares its body map with the command attributes.
        cmd('/summon sulfur_cube 14325.5 200 14328.5 {UUID:[I;16705,0,0,6],NoAI:1b,NoGravity:1b,'
            'Size:0,attributes:[{id:"minecraft:armor",base:2d},'
            '{id:"minecraft:knockback_resistance",base:0.25d}]}', expect_result=1),
        cmd(f'/data merge entity {sulfur} ' + '{attributes:[{id:"minecraft:armor",base:2d},'
            '{id:"minecraft:knockback_resistance",base:0.75d}]}', expect_result=1),
        cmd(f'/attribute {sulfur} knockback_resistance base get 100', expect_result=75),
        cmd(f'/kill {sulfur}', expect_result=1),
    ]


def _absorption(cmd):
    cow = '00004141-0000-0000-0000-000000000007'
    pending = '00004141-0000-0000-0000-000000000008'
    attr = f'/attribute {cow} max_absorption'
    stored = f'/data get entity {cow} attributes[{{id:"minecraft:max_absorption"}}]'
    return [
        # An effect loaded without its modifier adds nothing. The boots
        # displace the matching permanent modifier before the first clamp.
        cmd('/summon cow 14326.5 200 14326.5 {UUID:[I;16705,0,0,7],NoAI:1b,NoGravity:1b,'
            'AbsorptionAmount:9f,active_effects:[{id:"minecraft:absorption",duration:300}],'
            'attributes:[{id:"minecraft:max_absorption",base:2d,modifiers:['
            '{id:"test:extra",amount:5d,operation:"add_value"}]}],'
            'equipment:{feet:{id:"minecraft:diamond_boots",components:{"minecraft:attribute_modifiers":['
            '{type:"minecraft:max_absorption",id:"test:extra",amount:4d,operation:"add_value",slot:"feet"}]}}}}',
            expect_result=1),
        cmd(f'/data get entity {cow} AbsorptionAmount', expect_result=9),
        cmd('/tick step 1', expect_result=1), {'op': 'tick', 'n': 1},
        cmd(f'{attr} get', expect_result=6),
        cmd(f'/data get entity {cow} AbsorptionAmount', expect_result=6),
        cmd(stored, expect_result=2),
        cmd(f'/item replace entity {cow} armor.feet with air', expect_result=1),
        cmd('/tick step 1', expect_result=1), {'op': 'tick', 'n': 1},
        cmd(f'{attr} get', expect_result=2),
        cmd(f'/data get entity {cow} AbsorptionAmount', expect_result=2),
        # Granting an effect creates a permanent modifier. Its id and
        # amount survive a base change and disappear on effect removal.
        cmd(f'/effect give {cow} absorption 600 1', expect_result=1),
        cmd(f'{attr} modifier value get minecraft:effect.absorption', expect_result=8),
        cmd(f'/data merge entity {cow} ' + '{attributes:[{id:"minecraft:max_absorption",base:3d}]}',
            expect_result=1),
        cmd(f'{attr} get', expect_result=11),
        cmd(stored, expect_result=3),
        cmd(f'/effect clear {cow} absorption', expect_result=1),
        cmd(f'{attr} get', expect_result=3),
        cmd(stored, expect_result=2),
        cmd(f'/kill {cow}', expect_result=1),
        # A newly granted modifier can be displaced even before any
        # command has queried the mob's attributes.
        cmd('/summon cow 14326.5 200 14326.5 {UUID:[I;16705,0,0,8],NoAI:1b,NoGravity:1b}', expect_result=1),
        cmd(f'/effect give {pending} absorption 600 0', expect_result=1),
        cmd(f'/item replace entity {pending} armor.chest with diamond_chestplate[attribute_modifiers=['
            '{type:"max_absorption",id:"minecraft:effect.absorption",amount:8,operation:"add_value",slot:"chest"}]]',
            expect_result=1),
        cmd('/tick step 1', expect_result=1), {'op': 'tick', 'n': 1},
        cmd(f'/item replace entity {pending} armor.chest with air', expect_result=1),
        cmd('/tick step 1', expect_result=1), {'op': 'tick', 'n': 1},
        cmd(f'/attribute {pending} movement_speed base set 0.1', expect_result=1),
        cmd(f'/data get entity {pending} attributes[{{id:"minecraft:max_absorption"}}]', expect_result=2),
        cmd(f'/attribute {pending} max_absorption get', expect_result=0),
        cmd(f'/kill {pending}', expect_result=1),
    ]
