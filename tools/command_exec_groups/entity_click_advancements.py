"""`entity click advancements`: a click taken by an entity that is no mob counts as `player_interacted_with_entity`."""

GROUP = 'entity click advancements'

LOW, HEAD = 0.5, 1.7  # the height of the click, which picks an armor stand's slot
PIG = '{id:"minecraft:pig",NoAI:1b,Silent:1b}'
HELMET = 'equipment:{head:{id:"minecraft:iron_helmet",count:1}}'
LED = 'leash:{UUID:[I;-1608632253,-450807400,-1786055591,-2146546415]}'  # by the harness player
NAME = '[minecraft:custom_name="Bob"]'
# (kind, summon NBT, item in the main hand or None, height of the click, whether the entity takes the click)
CLICKS = [
    ('interaction', 'width:1f,height:1f', None, LOW, True),
    ('interaction', 'width:1f,height:1f,response:1b', 'stick', LOW, True),
    ('oak_boat', '', None, LOW, True),
    ('oak_boat', '', 'stick', LOW, True),
    ('oak_boat', f'Passengers:[{PIG},{PIG}]', None, LOW, False),
    ('oak_boat', 'Tags:["throws_off"]', None, LOW, True),  # a reward takes the player off again
    ('oak_boat', '', 'lead', LOW, True),
    ('oak_boat', LED, None, LOW, True),  # taken off its lead
    ('oak_boat', LED, 'stick', LOW, True),  # the same, and the stick is not what the click used
    ('oak_boat', LED, 'shears', LOW, True),
    ('oak_chest_boat', '', None, LOW, True),
    ('oak_chest_boat', f'Passengers:[{PIG}]', 'stick', LOW, True),  # no seat left: its chest opens
    ('minecart', '', None, LOW, True),
    ('minecart', '', 'stick', LOW, True),
    ('minecart', 'Tags:["throws_off"]', None, LOW, True),
    ('minecart', f'Passengers:[{PIG}]', None, LOW, False),
    ('chest_minecart', '', None, LOW, True),
    ('hopper_minecart', '', 'stick', LOW, True),
    ('furnace_minecart', '', 'coal', LOW, True),
    ('furnace_minecart', '', 'stick', LOW, True),  # no fuel, but the click is taken
    ('tnt_minecart', '', 'stick', LOW, False),
    ('spawner_minecart', '', None, LOW, False),
    ('command_block_minecart', '', None, LOW, False),  # no operator in creative mode
    ('armor_stand', '', 'iron_helmet', LOW, True),
    ('armor_stand', 'ShowArms:1b', 'stick 2', LOW, True),
    ('armor_stand', 'ShowArms:1b,equipment:{mainhand:{id:"minecraft:stick",count:1}}', 'stick 2', LOW, False),
    ('armor_stand', HELMET, None, HEAD, True),
    ('armor_stand', HELMET, 'iron_helmet', LOW, True),
    ('armor_stand', '', None, LOW, False),
    ('armor_stand', '', 'stick', LOW, False),  # it has no arms
    ('armor_stand', 'ShowArms:1b', 'stick', LOW, True),
    ('armor_stand', 'DisabledSlots:4144959', 'iron_helmet', LOW, False),
    ('armor_stand', 'Marker:1b', 'iron_helmet', LOW, False),
    ('armor_stand', '', f'name_tag{NAME}', LOW, True),
    ('item_frame', '', 'stick', LOW, True),
    ('item_frame', '', None, LOW, False),
    ('item_frame', 'Item:{id:"minecraft:stick",count:1}', None, LOW, True),  # turned
    ('item_frame', 'Fixed:1b', 'stick', LOW, False),
    ('glow_item_frame', '', 'stick', LOW, True),
    ('cushion', '', None, LOW, True),
    ('cushion', '', 'stick', LOW, True),
    ('cushion', 'Tags:["throws_off"]', None, LOW, True),
    ('cushion', f'Passengers:[{PIG}]', None, LOW, False),
    # The knot a pig's lead makes; the NBT is that of a second pig.
    ('leash_knot', '', None, LOW, True),  # the player takes the pig
    ('leash_knot', '', 'lead', LOW, True),
    ('leash_knot', '', 'shears', LOW, True),
    ('leash_knot', LED, None, LOW, True),  # the player's own pig is tied to it
    ('text_display', '', None, LOW, False),
]
SPECTATED = [('oak_boat', '', None, LOW, False), ('leash_knot', '', None, LOW, False)]
ITEMS = sorted({item.split('[')[0].split()[0] for _, _, item, _, _ in CLICKS if item})
SPACE = 'entity_clicks'


def advancements():
    def click(**conditions):
        return {'criteria': {'click': {'trigger': 'minecraft:player_interacted_with_entity', 'conditions': conditions}}}

    def this(predicate):
        return {'type': 'minecraft:entity_properties', 'entity': 'this', 'predicate': predicate}
    stick = '{Item:{id:"minecraft:stick"}}'
    return {f'{SPACE}:any': click(), f'{SPACE}:count': {**click(), 'rewards': {'function': f'{SPACE}:count'}},
            f'{SPACE}:rides': {'criteria': {'ride': {'trigger': 'minecraft:started_riding'}},
                               'rewards': {'function': f'{SPACE}:rides'}},
            f'{SPACE}:id_tag': click(entity=this({'minecraft:nbt': '{id:"minecraft:oak_boat"}'})),
            f'{SPACE}:empty_hand': click(item={'count': {'max': 0}}),
            f'{SPACE}:item_gone': click(player=this({'minecraft:equipment': {'mainhand': {'count': {'max': 0}}}})),
            f'{SPACE}:aboard': click(player=this({'minecraft:vehicle': {}})),
            f'{SPACE}:boarded': click(entity=this({'minecraft:passenger': {'minecraft:entity_type': 'minecraft:player'}})),
            f'{SPACE}:wears': click(entity=this({'minecraft:equipment': {'head': {'items': 'minecraft:iron_helmet'}}})),
            f'{SPACE}:framed': click(entity=this({'minecraft:nbt': stick})),
            f'{SPACE}:named': click(entity=this({'minecraft:components': {'minecraft:custom_name': 'Bob'}})),
            **{f'{SPACE}:{item}': click(item={'items': f'minecraft:{item}'}) for item in ITEMS},
            **{f'{SPACE}:is_{kind}': click(entity=this({'minecraft:entity_type': f'minecraft:{kind}'}))
               for kind in sorted({kind for kind, *_ in CLICKS})}}


def functions():
    return {f'{SPACE}:count': f'scoreboard players add @s {SPACE} 1\nadvancement revoke @s only {SPACE}:count\n',
            f'{SPACE}:rides': f'scoreboard players add @s {SPACE}_rides 1\nadvancement revoke @s only {SPACE}:rides\n'
                              'execute if entity @e[tag=throws_off] run ride @s dismount\n'}


def cases(cmd, setup):
    """`ServerGamePacketListenerImpl.handleInteract` fires the trigger for every `InteractionResult.Success`, whatever
    entity answers it, with the stack as it was before the click, and the player and the entity as the click left them.
    Each entity takes one real click."""
    x0, y0, z0 = 8448, 250, 8224
    x, z = x0 + 8, z0 + 8
    chunk = [[(x0 >> 4) + dx, (z0 >> 4) + dz] for dx in range(-2, 3) for dz in range(-2, 3)]
    ops = [cmd(f'/forceload add {x0} {z0}', False), {'op': 'wait_chunks', 'chunks': chunk},
           cmd(f'/fill {x0} {y0 - 1} {z0} {x0 + 15} {y0 - 1} {z0 + 15} stone', expect_result=256)]
    ops += setup(f'/scoreboard objectives add {SPACE} dummy', f'/scoreboard objectives add {SPACE}_rides dummy')
    clicks = [('survival', *click) for click in CLICKS] + [('spectator', *click) for click in SPECTATED]
    for n, (mode, kind, nbt, item, height, taken) in enumerate(clicks, 1):
        uuid = f'{0x0c11d:08x}-0000-0000-0000-{n:012x}'
        ops += setup(f'/gamemode {mode} @s', f'/tp @s {x}.5 {y0} {z + 3}.0', '/clear @s')
        click = {'uuid': uuid}
        where, more = f'{x}.5 {y0} {z}.5', nbt
        if 'frame' in kind:
            ops += setup(f'/setblock {x} {y0} {z - 1} stone')
            more = f'Facing:3b,block_pos:[I;{x},{y0},{z}]' + (f',{nbt}' if nbt else '')
        elif kind == 'leash_knot':
            ops += setup(f'/setblock {x} {y0} {z} oak_fence')
            click = {'knot': [x, y0, z]}
            for dx, leash in ((2, f'leash:[I;{x},{y0},{z}]'), (-2, nbt)):
                if leash:
                    ops.append(cmd(f'/summon pig {x + dx}.5 {y0} {z}.5 {{NoAI:1b,Silent:1b,{leash}}}', expect_result=1))
        if kind != 'leash_knot':
            ops.append(cmd(f'/summon {kind} {where} {{UUID:[I;{0x0c11d},0,0,{n}]{"," + more if more else ""}}}',
                           expect_result=1))
        if item:
            ops += setup(f'/item replace entity @s weapon.mainhand with {item}')
        ops += [{'op': 'tick', 'n': 2},
                *setup('/advancement revoke @s everything', f'/scoreboard players set @s {SPACE} 0',
                       f'/scoreboard players set @s {SPACE}_rides 0'),
                {'op': 'entity_interact', **click, 'at': [0.0, height, 0.0]}]
        ops.append(cmd(f'/scoreboard players get @s {SPACE}', expect_result=int(taken)))
        ops.append(cmd(f'/execute if entity @s[advancements={{{SPACE}:any={str(taken).lower()}}}]', expect_result=1))
        ops += [cmd(f'/execute if entity @s[advancements={{{name}=true}}]') for name in sorted(advancements())
                if name not in (f'{SPACE}:count', f'{SPACE}:rides')]
        ops += setup('/ride @s dismount', '/kill @e[type=!player]', f'/fill {x} {y0} {z - 1} {x} {y0} {z} air')
        ops += [{'op': 'tick', 'n': 22}, cmd(f'/scoreboard players get @s {SPACE}_rides'), *setup('/kill @e[type=!player]')]
    return ops + setup(f'/scoreboard objectives remove {SPACE}', f'/scoreboard objectives remove {SPACE}_rides', '/clear @s', '/gamemode creative @s', '/advancement revoke @s everything',
                       f'/fill {x0} {y0 - 1} {z0} {x0 + 15} {y0 - 1} {z0 + 15} air', f'/forceload remove {x0} {z0}')
