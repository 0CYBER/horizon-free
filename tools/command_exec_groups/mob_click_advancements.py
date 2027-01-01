"""`mob click advancements`: a click a mob takes counts as `player_interacted_with_entity`."""

GROUP = 'mob click advancements'

TAME = 'Tame:1b'
HURT = 'Tame:1b,Health:5.0f'
SADDLE = 'equipment:{saddle:{id:"minecraft:saddle",count:1}}'
OWNED = 'Owner:[I;-1608632253,-450807400,-1786055591,-2146546415]'  # the harness player
PIG = '{id:"minecraft:pig",NoAI:1b,Silent:1b}'
HARNESS = 'equipment:{body:{id:"minecraft:white_harness",count:1}}'
# (kind, summon NBT, item in the main hand or None, whether the mob takes the click)
CLICKS = [
    ('horse', HURT, 'wheat', True),
    ('horse', 'Tame:1b,Age:-102', 'wheat', True),  # its last feed: it is grown when the criterion reads it
    ('horse', 'Tame:1b,Temper:100', 'wheat', False),  # nothing to eat for
    ('horse', 'Tame:0b', 'stick', True),  # refused, and made mad
    ('horse', TAME, None, True),  # ridden
    ('horse', TAME, 'saddle', True),
    ('horse', TAME, 'iron_horse_armor', True),
    ('horse', f'{TAME},{SADDLE}', 'shears', True),
    ('donkey', HURT, 'golden_carrot', True),
    ('donkey', TAME, 'chest', True),
    ('zombie_horse', HURT, 'red_mushroom', True),
    ('skeleton_horse', 'Tame:0b', 'wheat', False),
    ('skeleton_horse', TAME, None, True),
    ('camel', 'Health:5.0f', 'cactus', True),
    ('camel', '', None, True),
    ('camel', 'Age:-2000', 'stick', False),
    ('llama', HURT, 'wheat', True),
    ('llama', 'Tame:1b,Age:-2000', 'hay_block', True),
    ('llama', 'Tame:0b', 'stick', True),
    ('llama', TAME, 'chest', True),
    ('llama', TAME, 'white_carpet', True),
    ('trader_llama', HURT, 'wheat', True),
    ('pig', '', 'saddle', True),
    ('pig', SADDLE, None, True),
    ('strider', SADDLE, None, True),
    ('happy_ghast', '', 'white_harness', True),
    ('nautilus', '', 'pufferfish', True),
    ('nautilus', 'Age:-2000', 'pufferfish', True),
    ('nautilus', 'Age:-2000,AgeLocked:1b', 'pufferfish', False),
    ('nautilus', f'{OWNED},Passengers:[{PIG}]', None, True),  # no seat left, but the click is taken
    ('happy_ghast', f'{HARNESS},Passengers:[{PIG},{PIG},{PIG},{PIG}]', None, True),
    ('camel', f'Passengers:[{PIG},{PIG}]', None, False),
    ('cat', OWNED, None, True),  # it sits down
    ('cat', OWNED, 'stick', True),
    ('parrot', f'{OWNED},OnGround:1b', None, True),
    ('wolf', OWNED, None, True),
    ('panda', '', 'bamboo', True),
    ('panda', '', 'stick', False),
    ('villager', '', 'stick', True),  # no trades: it shakes its head
    ('villager', 'Age:-2000', 'stick', True),
    ('zombie_villager', '', 'golden_apple', True),
    ('zombie_villager', 'active_effects:[{id:"minecraft:weakness",duration:1000}]', 'golden_apple', True),
    ('allay', '', 'stick', True),
    ('allay', 'equipment:{mainhand:{id:"minecraft:stick",count:1}}', None, True),
    ('copper_golem', '', 'honeycomb', True),
    ('snow_golem', '', 'shears', True),
    ('bogged', '', 'shears', True),
    ('piglin', 'IsImmuneToZombification:1b', 'gold_ingot', True),
    ('cow', '', 'bucket', True),
    ('cow', '', 'cow_spawn_egg', True),
    ('cow', '', 'stick', False),
    ('nautilus', '', 'cod', False),  # a wild one takes only its taming items
    ('zombie_nautilus', '', 'cod', False),
]
ITEMS = sorted({item for _, _, item, _ in CLICKS if item})
SPACE = 'mob_clicks'


def advancements():
    def click(**conditions):
        return {'criteria': {'click': {'trigger': 'minecraft:player_interacted_with_entity', 'conditions': conditions}}}

    def this(predicate):
        return {'type': 'minecraft:entity_properties', 'entity': 'this', 'predicate': predicate}
    return {f'{SPACE}:any': click(), f'{SPACE}:empty_hand': click(item={'count': {'max': 0}}),
            f'{SPACE}:grown': click(entity=this({'minecraft:nbt': '{Age:0}'})),
            f'{SPACE}:item_gone': click(player=this({'minecraft:equipment': {'mainhand': {'count': {'max': 0}}}})),
            **{f'{SPACE}:{item}': click(item={'items': f'minecraft:{item}'}) for item in ITEMS}}


def cases(cmd, setup):
    """`ServerGamePacketListenerImpl.handleInteract` fires the trigger for every `InteractionResult.Success`, with the
    stack as it was before the click, and the player and the mob as the click left them. Each mob takes one real click."""
    x0, y0, z0 = 8352, 250, 8224
    chunk = [[(x0 >> 4) + dx, (z0 >> 4) + dz] for dx in range(-2, 3) for dz in range(-2, 3)]
    ops = [cmd(f'/forceload add {x0} {z0}', False), {'op': 'wait_chunks', 'chunks': chunk},
           cmd(f'/fill {x0} {y0 - 1} {z0} {x0 + 15} {y0 - 1} {z0 + 15} stone', expect_result=256)]
    ops += setup('/gamemode survival @s')
    for n, (kind, nbt, item, taken) in enumerate(CLICKS, 1):
        uuid = f'{0x0c11c:08x}-0000-0000-0000-{n:012x}'
        ops += setup(f'/tp @s {x0 + 8}.5 {y0} {z0 + 11}.0', '/clear @s')
        ops.append(cmd(f'/summon {kind} {x0 + 8}.5 {y0} {z0 + 8}.5 {{UUID:[I;{0x0c11c},0,0,{n}],NoAI:1b,Silent:1b,'
                       f'PersistenceRequired:1b{"," + nbt if nbt else ""}}}', expect_result=1))
        if item:
            ops += setup(f'/item replace entity @s weapon.mainhand with {item}')
        ops += [{'op': 'tick', 'n': 2}, *setup('/advancement revoke @s everything'), {'op': 'mob_interact', 'uuid': uuid}]
        ops.append(cmd(f'/execute if entity @s[advancements={{{SPACE}:any={str(taken).lower()}}}]', expect_result=1))
        ops += [cmd(f'/execute if entity @s[advancements={{{name}=true}}]') for name in sorted(advancements())]
        ops += setup('/ride @s dismount', f'/tp {uuid} ~ -200 ~', '/kill @e[type=!player]')
        ops.append({'op': 'tick', 'n': 22})
    return ops + setup('/clear @s', '/gamemode creative @s', '/advancement revoke @s everything',
                       f'/fill {x0} {y0 - 1} {z0} {x0 + 15} {y0 - 1} {z0 + 15} air', f'/forceload remove {x0} {z0}')
