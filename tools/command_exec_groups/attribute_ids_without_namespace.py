"""Attribute ids in entity data that leave `minecraft:` out."""

GROUP = 'attribute ids without namespace'

ID = 0xa771

# The entity, its other data, its entries and a later merge's entries.
# Each entry is an attribute, its base and whether it has a modifier.
ENTITIES = (
    ('husk', 'Health:40f,', [('max_health', 40, False)], [('max_health', 30, False), ('follow_range', 12, True)]),
    ('wither_skeleton', '', [('attack_damage', 9, True), ('knockback_resistance', 1, False)], [('attack_damage', 5, False)]),
    ('cow', '', [('movement_speed', 0.5, True), ('scale', 3, False)], [('scale', 2, True)]),
    ('cow', '', [('armor', 8, True), ('armor_toughness', 4, True), ('max_absorption', 6, True)],
     [('armor', 3, False), ('gravity', 0.02, False)]),
    ('horse', 'Tame:1b,', [('jump_strength', 0.9, False), ('max_health', 28, False)], [('jump_strength', 0.6, False)]),
    ('slime', 'Size:1,', [('max_health', 9, False), ('attack_damage', 3, False)], [('movement_speed', 0.4, False)]),
    ('sulfur_cube', 'Size:1,', [('max_health', 9, False), ('armor', 2, True)], [('movement_speed', 0.4, False)]),
    ('mannequin', '', [('scale', 0.5, False), ('max_health', 30, False)], [('scale', 2, False)]),
    ('armor_stand', '', [('scale', 2, True), ('movement_speed', 0.3, False)],
     [('scale', 0.5, True), ('movement_speed', 0.2, False)]),
)


def cases(cmd, setup):
    """`Identifier.parse` reads the ids of `AttributeInstance.Packed` and `AttributeModifier`."""
    x, y, z = 21008, 240, 21008
    ops = [cmd(f'/forceload add {x} {z}', False),
           {'op': 'wait_chunks', 'chunks': [[(x >> 4) + dx, (z >> 4) + dz] for dx in range(-2, 3) for dz in range(-2, 3)]},
           *setup(f'/tp @s {x + 8}.5 {y} {z + 14}.5', f'/fill {x} {y - 1} {z} {x + 15} {y - 1} {z + 15} stone')]
    count = 0

    def entries(namespace, attributes):
        modifier = (f',modifiers:[{{id:"{namespace}foo",amount:2d,operation:"add_value"}},'
                    '{id:"test:bar",amount:0.5d,operation:"add_multiplied_base"}]')
        return 'attributes:[' + ','.join(f'{{id:"{namespace}{name}",base:{base}d{modifier if modified else ""}}}'
                                         for name, base, modified in attributes) + ']'

    def read(uuid, attributes):
        out = [cmd(f'/data get entity {uuid} Health')]
        for name, _, _ in attributes:
            out += [cmd(f'/attribute {uuid} {name} get 1000'), cmd(f'/attribute {uuid} {name} base get 1000'),
                    cmd(f'/attribute {uuid} {name} modifier value get foo 1000'),
                    cmd(f'/data get entity {uuid} attributes[{{id:"minecraft:{name}"}}]')]
        return out

    for kind, data, first, second in ENTITIES:
        for namespace in ('', ':', 'minecraft:'):
            count += 1
            uuid = f'{ID:08x}-0000-0000-0000-{count:012x}'
            ops += [cmd(f'/summon {kind} {x + 8}.5 {y} {z + 8}.5 {{UUID:[I;{ID},0,0,{count}],NoAI:1b,Silent:1b,'
                        f'PersistenceRequired:1b,{data}{entries(namespace, first)}}}', expect_result=1),
                    *read(uuid, first), {'op': 'tick', 'n': 2}, *read(uuid, first)]
            # The box of a scaled entity.
            ops += [cmd(f'/execute positioned {x + 8}.0 {y + dy} {z + 8}.0 if entity @e[type={kind},dx=0,dy=0,dz=0]')
                    for dy in range(1, 5)]
            ops += [cmd(f'/data merge entity {uuid} {{{entries(namespace, second)}}}', expect_result=1),
                    *read(uuid, first + second), {'op': 'tick', 'n': 2}, *read(uuid, first + second),
                    cmd(f'/data get entity {uuid} attributes[{{id:"{second[0][0]}"}}]'),
                    # A killed cube mob above the smallest size splits.
                    *(setup(f'/data merge entity {uuid} {{Size:0}}') if 'Size:' in data else ()),
                    *setup(f'/tp {uuid} {x + 8} -200 {z + 8}', f'/kill {uuid}', '/kill @e[type=item]'),
                    {'op': 'tick', 'n': 22}]
    # Two spellings of one id: a later change outlasts both.
    for kind in ('cow', 'armor_stand'):
        count += 1
        uuid = f'{ID:08x}-0000-0000-0000-{count:012x}'
        ops += [cmd(f'/summon {kind} {x + 8}.5 {y} {z + 8}.5 {{UUID:[I;{ID},0,0,{count}],NoAI:1b,Silent:1b,'
                    'PersistenceRequired:1b,attributes:[{id:"scale",base:2d},{id:"minecraft:scale",base:3d}]}',
                    expect_result=1),
                cmd(f'/attribute {uuid} scale get 1000', expect_result=3000),
                cmd(f'/attribute {uuid} scale base set 5'), cmd(f'/attribute {uuid} max_health base set 40'),
                cmd(f'/attribute {uuid} scale get 1000', expect_result=5000),
                cmd(f'/data merge entity {uuid} {{Silent:0b}}'),
                cmd(f'/attribute {uuid} scale get 1000', expect_result=5000),
                cmd(f'/execute if data entity {uuid} attributes[{{id:"minecraft:scale"}}]', expect_result=1),
                *setup(f'/tp {uuid} {x + 8} -200 {z + 8}', f'/kill {uuid}'), {'op': 'tick', 'n': 22}]
    ops += [*setup('/kill @e[type=item]', '/kill @e[type=experience_orb]'), {'op': 'tick', 'n': 2}]
    return ops + setup(f'/fill {x} {y - 1} {z} {x + 15} {y - 1} {z + 15} air', '/tp @s 8.5 230 8.5 0 0',
                       f'/forceload remove {x} {z}') + [
        {'op': 'settle'}, {'op': 'tick', 'n': 2}]  # the next group's mobs then tick on time
