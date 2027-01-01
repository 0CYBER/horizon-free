"""`liquid bucket advancements`: what `filled_bucket` sees when a bucket scoops water, lava or powder snow."""

GROUP = 'liquid bucket advancements'

SPACE = 'liquid_buckets'
LIQUIDS = ('water', 'lava', 'powder_snow')
# (game mode, how many buckets are in the hand, what fills the rest of the inventory)
HANDS = [('survival', 1, None), ('survival', 2, None), ('survival', 2, 'stone'), ('creative', 1, None),
         ('creative', 1, 'stone'), ('creative', 1, 'filled')]
# What the reward function does with the scooping player's inventory.
REWARDS = {'nothing': None, 'clear': 'clear @s {bucket}', 'give': 'give @s stick'}


def buckets():
    return [f'{liquid}_bucket' for liquid in LIQUIDS]


def advancements():
    def on(**conditions):
        return {'criteria': {'on': {'trigger': 'minecraft:filled_bucket', 'conditions': conditions}}}
    found = {f'{SPACE}:count': {**on(), 'rewards': {'function': f'{SPACE}:count'}}}
    for bucket in ['bucket', *buckets()]:
        found[f'{SPACE}:item_{bucket}'] = on(item={'items': f'minecraft:{bucket}'})
        found[f'{SPACE}:mainhand_{bucket}'] = on(player={
            'type': 'minecraft:entity_properties', 'entity': 'this', 'predicate': {
                'minecraft:equipment': {'mainhand': {'items': f'minecraft:{bucket}'}}}})
    return found


def functions():
    lines = [f'scoreboard players add @s {SPACE} 1', f'advancement revoke @s only {SPACE}:count',
             f'execute if entity @s[tag={SPACE}_give] run {REWARDS["give"]}']
    lines += [f'execute if entity @s[tag={SPACE}_clear] run {REWARDS["clear"].format(bucket=bucket)}'
              for bucket in buckets()]
    return {f'{SPACE}:count': '\n'.join(lines) + '\n'}


def cases(cmd, setup):
    """`BucketItem.use` hands `filled_bucket` the stack that `ItemUtils.createFilledResult` may have put in the
    inventory, which empties it. `ServerPlayerGameMode.useItem` puts the result in the hand after the trigger."""
    x, y, z = 8704, 250, 8224
    chunks = [[(x >> 4) + dx, (z >> 4) + dz] for dx in range(-2, 3) for dz in range(-2, 3)]
    ops = [cmd(f'/forceload add {x} {z}', False), {'op': 'wait_chunks', 'chunks': chunks},
           cmd(f'/fill {x} {y - 2} {z} {x + 15} {y - 1} {z + 15} stone', expect_result=512)]
    ops += setup(f'/scoreboard objectives add {SPACE} dummy')
    for liquid in LIQUIDS:
        for reward in REWARDS:
            for mode, count, rest in HANDS:
                ops += setup(f'/gamemode {mode} @s', f'/tp @s {x + 8}.5 {y} {z + 8}.5 0 45', '/clear @s',
                             f'/setblock {x + 8} {y - 1} {z + 10} {liquid}', f'/tag @s add {SPACE}_{reward}')
                if rest == 'stone':
                    ops += setup(*(f'/item replace entity @s container.{slot} with stone 64' for slot in range(36)))
                elif rest == 'filled':
                    ops += setup(f'/item replace entity @s container.20 with {liquid}_bucket')
                ops += setup(f'/item replace entity @s weapon.mainhand with bucket {count}')
                ops += [{'op': 'tick', 'n': 2},
                        *setup('/advancement revoke @s everything', f'/scoreboard players set @s {SPACE} 0'),
                        {'op': 'use_item', 'sequence': 1, 'yaw': 0.0, 'pitch': 45.0},
                        cmd(f'/scoreboard players get @s {SPACE}', expect_result=1),
                        cmd('/data get entity @s Inventory')]
                ops += [cmd(f'/execute if entity @s[advancements={{{SPACE}:{name}_{bucket}=true}}]')
                        for name in ('item', 'mainhand') for bucket in ('bucket', f'{liquid}_bucket')]
                ops += setup(f'/tag @s remove {SPACE}_{reward}', '/kill @e[type=item]')
    return ops + setup(f'/scoreboard objectives remove {SPACE}', '/clear @s', '/gamemode creative @s',
                       '/advancement revoke @s everything',
                       f'/fill {x} {y - 2} {z} {x + 15} {y - 1} {z + 15} air', f'/forceload remove {x} {z}')
