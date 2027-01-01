"""`tamed mob leaves`: a reward function takes the mob to another level while the click tames, shears or lights it."""

GROUP = 'tamed mob leaves'

SPACE = 'tamed_leaves'
OWNED = 'Owner:[I;-1608632253,-450807400,-1786055591,-2146546415]'  # the harness player
LEASHED = 'leash:{UUID:[I;-1608632253,-450807400,-1786055591,-2146546415]}'
TRIGGERS = {'tame': 'tame_animal', 'shear': 'player_sheared_equipment', 'worn': 'item_durability_changed',
            'click': 'player_interacted_with_entity'}
ARMORED = f'{OWNED},equipment:{{body:{{id:"minecraft:wolf_armor"}}}}'
SADDLED = 'Tame:1b,equipment:{saddle:{id:"minecraft:saddle"}}'
# (the trigger whose reward function takes the mob away, mob, summon NBT, the stack in the hand, how many clicks: taming
# rolls a random each time)
CLICKS = [
    ('tame', 'wolf', '', 'bone 64', 40),
    ('tame', 'cat', '', 'cod 64', 40),
    ('tame', 'parrot', '', 'wheat_seeds 64', 64),
    ('tame', 'nautilus', '', 'pufferfish[max_stack_size=64] 64', 40),
    ('shear', 'wolf', ARMORED, 'shears', 1),
    ('shear', 'horse', SADDLED, 'shears', 1),
    ('shear', 'sulfur_cube', 'Size:2,equipment:{body:{id:"minecraft:stone"}}', 'shears', 1),
    ('worn', 'wolf', ARMORED, 'shears', 1),
    ('worn', 'horse', SADDLED, 'shears', 1),
    ('worn', 'sulfur_cube', 'Size:2,equipment:{body:{id:"minecraft:stone"}}', 'shears', 1),
    ('worn', 'sulfur_cube', 'Size:2,equipment:{body:{id:"minecraft:tnt"}}', 'flint_and_steel', 1),
    ('worn', 'sheep', '', 'shears', 1),
    ('worn', 'mooshroom', '', 'shears', 1),
    ('worn', 'snow_golem', '', 'shears', 1),
    ('worn', 'creeper', '', 'flint_and_steel', 1),
    ('worn', 'armadillo', '', 'brush', 1),
    ('worn', 'copper_golem', 'weather_state:"oxidized"', 'iron_axe', 1),
    ('worn', 'pig', LEASHED, 'shears', 1),
]
VIEWS = {'sits': '{Sitting:1b}', 'owned': f'{{{OWNED}}}', 'wears': '{equipment:{}}'}


def advancements():
    found = {f'{SPACE}:{name}': {'criteria': {'on': {'trigger': f'minecraft:{trigger}'}},
                                 'rewards': {'function': f'{SPACE}:{name}'}} for name, trigger in TRIGGERS.items()}
    # The mob as `tame_animal` and the end of the click see it.
    for name in ('tame', 'click'):
        for view, nbt in VIEWS.items():
            found[f'{SPACE}:{name}_{view}'] = {'criteria': {'on': {'trigger': f'minecraft:{TRIGGERS[name]}', 'conditions': {
                'entity': {'type': 'minecraft:entity_properties', 'entity': 'this', 'predicate': {'minecraft:nbt': nbt}}}}}}
    return found


def functions():
    return {f'{SPACE}:{name}': f'scoreboard players add @s {SPACE}_{name} 1\nadvancement revoke @s only {SPACE}:{name}\n'
                               f'execute in the_nether run tp @e[tag={SPACE}_{name}] 8 100 8\n'
                               f'execute in overworld run tp @e[tag={SPACE}_{name},tag={SPACE}_back] 8904.5 250 8232.5\n'
            for name in TRIGGERS}


def cases(cmd, setup):
    """`handleInteract`, `Wolf.mobInteract` and the others hold the entity, so they finish the click. The mob in the
    other level is a copy that the rest of the click does not change."""
    x0, y0, z0 = 8896, 250, 8224
    sensor = f'{x0 + 5} {y0} {z0 + 8}'
    chunk = [[(x0 >> 4) + dx, (z0 >> 4) + dz] for dx in range(-2, 3) for dz in range(-2, 3)]
    ops = [cmd(f'/forceload add {x0} {z0}', False), {'op': 'wait_chunks', 'chunks': chunk},
           cmd(f'/fill {x0} {y0 - 1} {z0} {x0 + 15} {y0 - 1} {z0 + 15} stone', expect_result=256)]
    ops += setup(*(f'/scoreboard objectives add {SPACE}_{name} dummy' for name in TRIGGERS), '/execute in the_nether run forceload add 8 8',
                 '/execute in the_nether run tp @s 8 150 8')
    # A mob that arrives in a chunk that is not loaded yet is not found.
    ops += [{'op': 'wait_chunks', 'chunks': [[0, 0]]},
            *setup(f'/execute in overworld run tp @s {x0 + 8}.5 {y0} {z0 + 11}.0', '/gamemode survival @s')]
    n = 0
    for leaves_on, mob, nbt, stack, clicks in CLICKS:
        gear = 'equipment' in nbt and stack == 'shears'  # `Mob.shearItem` posts `GameEvent.SHEAR` either way
        # `beside` has a younger mob in the level, so that the level's list of mobs does not end with the one that leaves.
        for how in ('stays', 'leaves', 'leaves beside', *(['back'] if mob in ('wolf', 'cat') else [])):
            n += 1
            uuid = f'{0x0c120:08x}-0000-0000-0000-{n:012x}'
            own = f'{SPACE}_{n}'  # a killed sulfur cube leaves small ones for the next scene
            tags = f'"{own}","{SPACE}_{leaves_on if how != "stays" else "stays"}"' + (f',"{SPACE}_back"' if how == 'back' else '')
            ops += setup(f'/tp @s {x0 + 8}.5 {y0} {z0 + 11}.0', '/clear @s')
            ops.append({'op': 'sync_randoms', 'uniquifier': 561000 + n, 'entity_id': 56_100_000 + 1000 * n,
                        'level_seed': 561000 + n})
            ops.append(cmd(f'/summon {mob} {x0 + 8}.5 {y0} {z0 + 8}.5 {{UUID:[I;{0x0c120},0,0,{n}],NoAI:1b,Silent:1b,'
                           f'PersistenceRequired:1b,Tags:[{tags}]{"," + nbt if nbt else ""}}}', expect_result=1))
            if 'beside' in how:
                ops.append(cmd(f'/summon pig {x0 + 2}.5 {y0} {z0 + 2}.5 {{NoAI:1b,Silent:1b}}', expect_result=1))
            ops += setup(f'/item replace entity @s weapon.mainhand with {stack}', *([f'/setblock {sensor} sculk_sensor'] if gear else []))
            # A new sensor joins the listeners within ten ticks.
            ops += [{'op': 'tick', 'n': 12 if gear else 2}, *setup('/advancement revoke @s everything'),
                    *setup(*(f'/scoreboard players set @s {SPACE}_{name} 0' for name in TRIGGERS))]
            # A mob that left takes no more clicks: a real packet names an entity of the player's level.
            at = f'/execute positioned {x0 + 8} {y0} {z0 + 8} if entity @e[type={mob},distance=..8]'
            ops += [{'op': 'entity_interact', 'uuid': uuid, 'at': [0.0, 0.5, 0.0]}] * clicks
            ops += [cmd(f'/scoreboard players get @s {SPACE}_{name}') for name in TRIGGERS]
            ops += [cmd(f'/execute if entity @s[advancements={{{SPACE}:{name}_{view}=true}}]')
                    for name in ('tame', 'click') for view in VIEWS]
            ops += [cmd('/data get entity @s SelectedItem'), cmd('/execute if entity @e[type=item,distance=..8,limit=1]'), cmd(at),
                    {'op': 'tick', 'n': 4 if gear else 1}]
            if gear:
                ops += [cmd(f'/data get block {sensor} last_vibration_frequency'), *setup(f'/setblock {sensor} air')]
            ops += [cmd(f'/execute in the_nether run data get entity @e[tag={own},limit=1] {path}') for path in ('Owner', 'Sitting', 'equipment')]
            ops += setup('/execute as @e[type=!player] run tp @s ~ -200 ~', '/kill @e[type=!player]')
            ops.append({'op': 'tick', 'n': 2})
    ops += setup(*(f'/scoreboard objectives remove {SPACE}_{name}' for name in TRIGGERS),
                 '/execute in the_nether run forceload remove 8 8')
    return ops + setup('/clear @s', '/gamemode creative @s', '/advancement revoke @s everything',
                       f'/fill {x0} {y0 - 1} {z0} {x0 + 15} {y0 - 1} {z0 + 15} air', f'/forceload remove {x0} {z0}')
