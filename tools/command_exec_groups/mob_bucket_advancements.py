"""`mob bucket advancements`: when and how often a mob scooped into a bucket fires its triggers."""

GROUP = 'mob bucket advancements'

# (mob, summon NBT, the bucket it takes, the bucket it becomes)
MOBS = [
    ('cod', '', 'water_bucket', 'cod_bucket'),
    ('axolotl', '', 'water_bucket', 'axolotl_bucket'),
    ('tadpole', '', 'water_bucket', 'tadpole_bucket'),
    ('sulfur_cube', 'Size:2', 'bucket', 'sulfur_cube_bucket'),
]
# (the hand that clicks, game mode, how many buckets are in it, whether the inventory is full)
HANDS = [('mainhand', 'survival', 1, False), ('mainhand', 'survival', 2, False), ('mainhand', 'survival', 2, True),
         ('mainhand', 'creative', 1, False), ('offhand', 'survival', 1, False), ('offhand', 'survival', 2, False)]
TRIGGERS = {'click': 'player_interacted_with_entity', 'filled': 'filled_bucket'}
SPACE = 'mob_buckets'
FENCE = (8552, 250, 8230)
NAMED = '0000c11e-0000-0000-0000-00000000ffff'  # the mob whose reward names it by its UUID
VIEWS = {
    'high': {'minecraft:location': {'position': {'y': {'min': 200}}}},
    'tagged': {'minecraft:nbt': f'{{Tags:["{SPACE}_seen"]}}'},
    'armed': {'minecraft:equipment': {'mainhand': {'items': 'minecraft:stick'}}},
    'leashed': {'minecraft:nbt': '{leash:[I;%d,%d,%d]}' % FENCE},
    'waiting': {'minecraft:nbt': '{leash:{}}'},
    'grounded': {'minecraft:nbt': '{OnGround:1b}'},
    'still': {'minecraft:nbt': '{Motion:[0.0d,0.0d,0.0d]}'},
    'teamed': {'minecraft:team': f'{SPACE}_team'},
    'on_stone': {'minecraft:stepping_on': {'block': {'blocks': 'minecraft:stone'}}},
    'ridden': {'minecraft:passenger': {}},
    'scored': None,  # by its score instead of a predicate
}


def advancements():
    """`TRIGGER/any` with each of the conditions, and `TRIGGER/count`, which its reward function takes back."""
    found = {}
    for name, trigger in TRIGGERS.items():
        def on(**conditions):
            return {'criteria': {'on': {'trigger': f'minecraft:{trigger}', 'conditions': conditions}}}
        found[f'{SPACE}:{name}/count'] = {**on(), 'rewards': {'function': f'{SPACE}:{name}'}}
        for bucket in sorted({b for _, _, *buckets in MOBS for b in buckets}):
            for hand in ('mainhand', 'offhand'):
                held = {'type': 'minecraft:entity_properties', 'entity': 'this', 'predicate': {
                    'minecraft:equipment': {hand: {'items': f'minecraft:{bucket}'}}}}
                found[f'{SPACE}:{name}/{hand}_{bucket}'] = on(player=held)
            found[f'{SPACE}:{name}/item_{bucket}'] = on(item={'items': f'minecraft:{bucket}'})
    # The mob that a taken click hands to its trigger, after it left the level.
    for name, predicate in VIEWS.items():
        asked = {'type': 'minecraft:entity_properties', 'entity': 'this', 'predicate': predicate} if predicate else {
            'type': 'minecraft:entity_scores', 'entity': 'this', 'scores': {f'{SPACE}_mark': 1}}
        found[f'{SPACE}:click/mob_{name}'] = {'criteria': {'on': {
            'trigger': 'minecraft:player_interacted_with_entity', 'conditions': {'entity': asked}}}}
    found[f'{SPACE}:whisk/count'] = {
        'criteria': {'on': {'trigger': 'minecraft:filled_bucket'}}, 'rewards': {'function': f'{SPACE}:whisk'}}
    return found


def functions():
    return {f'{SPACE}:whisk': f'execute in the_nether run tp @e[tag={SPACE}_whisked] 8 100 8\n'
                              f'execute in the_nether run tp @e[tag={SPACE}_named] 8 100 8\n'
                              f'scoreboard players set {NAMED} {SPACE}_mark 1\nteam join {SPACE}_team {NAMED}\n'
                              f'execute in the_nether run tp @e[tag={SPACE}_back] 8 100 8\n'
                              f'execute in overworld run tp @e[tag={SPACE}_back] 8552.5 250 8232.5\n',
            **{f'{SPACE}:{name}': f'scoreboard players add @s {SPACE}_{name} 1\n'
                               f'advancement revoke @s only {SPACE}:{name}/count\n' for name in TRIGGERS}}


def cases(cmd, setup):
    """`Bucketable.bucketMobPickup` puts the filled bucket in the hand, then fires `filled_bucket`, and
    `handleInteract` fires `player_interacted_with_entity` once, after the whole click."""
    x0, y0, z0 = 8544, 250, 8224
    chunk = [[(x0 >> 4) + dx, (z0 >> 4) + dz] for dx in range(-2, 3) for dz in range(-2, 3)]
    ops = [cmd(f'/forceload add {x0} {z0}', False), {'op': 'wait_chunks', 'chunks': chunk},
           cmd(f'/fill {x0} {y0 - 1} {z0} {x0 + 15} {y0 - 1} {z0 + 15} stone', expect_result=256)]
    ops += setup(*(f'/scoreboard objectives add {SPACE}_{name} dummy' for name in (*TRIGGERS, 'mark')),
                 f'/team add {SPACE}_team', '/execute in the_nether run forceload add 8 8')
    n = 0
    # The mobs of the last scenes have an item, a lead and a rider. The trigger gets the mob that was clicked, where it
    # stood and without its items, lead or rider (a lead whose holder is not there stays). That is also so when a
    # reward function took it, or the boat it sits in, to another level, and even back again.
    left = []
    for how in ('scooped', 'whisked', 'whisked boat', 'scooped waiting', 'whisked waiting',
                'named', 'back', 'whisked ledge'):
        fate = how.split()[0]
        tags = f'"{SPACE}_seen"' + (f',"{SPACE}_{fate}"' if fate != 'scooped' and how != 'whisked boat' else '')
        extra = f'equipment:{{mainhand:{{id:"stick"}}}},Tags:[{tags}]'
        if 'waiting' in how:  # for a holder that is not there
            extra += ',leash:{UUID:[I;1,2,3,4]},Motion:[0.1d,0.2d,0.3d]'
        elif how != 'whisked boat':
            extra += ',leash:[I;%d,%d,%d],Passengers:[{id:"silverfish",NoAI:1b,Silent:1b}]' % FENCE
        left += [(mob, ','.join(filter(None, (nbt, extra))), *kinds, how) for mob, nbt, *kinds in (MOBS[0], MOBS[3])]
    ops += setup('/setblock %d %d %d oak_fence' % FENCE)
    for mob, nbt, bucket, filled, *how in MOBS + left:
        for hand, mode, count, full in HANDS:
            n += 1
            i = 0xffff if 'named' in how else n
            uuid = f'{0x0c11e:08x}-0000-0000-0000-{i:012x}'
            stack = f'{bucket}[minecraft:max_stack_size=16] {count}'
            ops += setup(f'/gamemode {mode} @s', f'/tp @s {x0 + 8}.5 {y0} {z0 + 11}.0', '/clear @s')
            if full:
                ops += setup(*(f'/item replace entity @s container.{slot} with stone 64' for slot in range(36)))
            tag = f'UUID:[I;{0x0c11e},0,0,{i}],NoAI:1b,Silent:1b,PersistenceRequired:1b{"," + nbt if nbt else ""}'
            kind = mob
            if 'whisked boat' in how:
                kind, tag = 'oak_boat', f'Tags:["{SPACE}_whisked"],Passengers:[{{id:"{mob}",{tag}}}]'
            ledge = 'whisked ledge' in how  # only a neighbour of the block below its feet holds it
            if ledge:
                ops += setup(f'/setblock {x0 + 8} {y0 - 1} {z0 + 8} air')
            ops.append(cmd(f'/summon {kind} {x0 + 8}.{"05" if ledge else "5"} {y0} {z0 + 8}.5 {{{tag}}}', expect_result=1))
            ops += setup(f'/item replace entity @s weapon.{hand} with {stack}')
            ops += [{'op': 'tick', 'n': 2}, *setup('/advancement revoke @s everything'),
                    *setup(*(f'/scoreboard players set @s {SPACE}_{name} 0' for name in TRIGGERS)),
                    {'op': 'mob_interact', 'uuid': uuid, 'hand': int(hand == 'offhand')}]
            ops += [cmd(f'/scoreboard players get @s {SPACE}_{name}', expect_result=1) for name in TRIGGERS]
            seen = (bucket, filled, *VIEWS) if how else (bucket, filled)
            for name in sorted(advancements()):
                if name.endswith(seen):
                    ops.append(cmd(f'/execute if entity @s[advancements={{{name}=true}}]'))
            ops += setup(f'/scoreboard players reset {uuid}', f'/team leave {uuid}', '/kill @e[type=!player]', f'/setblock {x0 + 8} {y0 - 1} {z0 + 8} stone')
            ops.append({'op': 'tick', 'n': 2})
    ops += setup(*(f'/scoreboard objectives remove {SPACE}_{name}' for name in (*TRIGGERS, 'mark')),
                 f'/team remove {SPACE}_team', '/execute in the_nether run forceload remove 8 8')
    return ops + setup('/setblock %d %d %d air' % FENCE, '/clear @s', '/gamemode creative @s', '/advancement revoke @s everything',
                       f'/fill {x0} {y0 - 1} {z0} {x0 + 15} {y0 - 1} {z0 + 15} air', f'/forceload remove {x0} {z0}')
