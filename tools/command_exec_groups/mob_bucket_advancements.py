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
    found[f'{SPACE}:whisk/count'] = {
        'criteria': {'on': {'trigger': 'minecraft:filled_bucket'}}, 'rewards': {'function': f'{SPACE}:whisk'}}
    return found


def functions():
    return {f'{SPACE}:whisk': f'execute in the_nether run tp @e[tag={SPACE}_whisked] 8 100 8\n', **{f'{SPACE}:{name}': f'scoreboard players add @s {SPACE}_{name} 1\n'
                               f'advancement revoke @s only {SPACE}:{name}/count\n' for name in TRIGGERS}}


def cases(cmd, setup):
    """`Bucketable.bucketMobPickup` puts the filled bucket in the hand, then fires `filled_bucket`, and
    `handleInteract` fires `player_interacted_with_entity` once, after the whole click."""
    x0, y0, z0 = 8544, 250, 8224
    chunk = [[(x0 >> 4) + dx, (z0 >> 4) + dz] for dx in range(-2, 3) for dz in range(-2, 3)]
    ops = [cmd(f'/forceload add {x0} {z0}', False), {'op': 'wait_chunks', 'chunks': chunk},
           cmd(f'/fill {x0} {y0 - 1} {z0} {x0 + 15} {y0 - 1} {z0 + 15} stone', expect_result=256)]
    ops += setup(*(f'/scoreboard objectives add {SPACE}_{name} dummy' for name in TRIGGERS))
    n = 0
    # The last scenes have a reward function that takes the mob to another level before the click ends. They check
    # `filled_bucket` only.
    whisked = [(mob, f'{nbt}{"," if nbt else ""}Tags:["{SPACE}_whisked"]', *buckets)
               for mob, nbt, *buckets in (MOBS[0], MOBS[3])]
    for mob, nbt, bucket, filled in MOBS + whisked:
        for hand, mode, count, full in HANDS:
            n += 1
            uuid = f'{0x0c11e:08x}-0000-0000-0000-{n:012x}'
            stack = f'{bucket}[minecraft:max_stack_size=16] {count}'
            ops += setup(f'/gamemode {mode} @s', f'/tp @s {x0 + 8}.5 {y0} {z0 + 11}.0', '/clear @s')
            if full:
                ops += setup(*(f'/item replace entity @s container.{slot} with stone 64' for slot in range(36)))
            ops.append(cmd(f'/summon {mob} {x0 + 8}.5 {y0} {z0 + 8}.5 {{UUID:[I;{0x0c11e},0,0,{n}],NoAI:1b,Silent:1b,'
                           f'PersistenceRequired:1b{"," + nbt if nbt else ""}}}', expect_result=1))
            ops += setup(f'/item replace entity @s weapon.{hand} with {stack}')
            ops += [{'op': 'tick', 'n': 2}, *setup('/advancement revoke @s everything'),
                    *setup(*(f'/scoreboard players set @s {SPACE}_{name} 0' for name in TRIGGERS)),
                    {'op': 'mob_interact', 'uuid': uuid, 'hand': int(hand == 'offhand')}]
            checked = ['filled'] if '_whisked' in nbt else list(TRIGGERS)
            ops += [cmd(f'/scoreboard players get @s {SPACE}_{name}', expect_result=1) for name in checked]
            for name in sorted(advancements()):
                if name.startswith(tuple(f'{SPACE}:{trigger}/' for trigger in checked)) and name.endswith((bucket, filled)) and not name.endswith('/count'):
                    ops.append(cmd(f'/execute if entity @s[advancements={{{name}=true}}]'))
            ops += setup('/kill @e[type=!player]')
            ops.append({'op': 'tick', 'n': 2})
    ops += setup(*(f'/scoreboard objectives remove {SPACE}_{name}' for name in TRIGGERS))
    return ops + setup('/clear @s', '/gamemode creative @s', '/advancement revoke @s everything',
                       f'/fill {x0} {y0 - 1} {z0} {x0 + 15} {y0 - 1} {z0 + 15} air', f'/forceload remove {x0} {z0}')
