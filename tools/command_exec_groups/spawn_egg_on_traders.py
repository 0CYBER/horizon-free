"""`spawn egg on traders`: a villager or wandering trader whose spawn egg click makes no baby opens its trades."""

GROUP = 'spawn egg on traders'

OFFERS = ('Offers:{Recipes:[{buy:{id:"minecraft:emerald",count:1},sell:{id:"minecraft:bread",count:1},maxUses:9,'
          'xp:1,priceMultiplier:0.05f,rewardExp:1b,uses:0,demand:0,specialPrice:0}]}')
ARMORER = 'VillagerData:{profession:"minecraft:armorer",level:1,type:"minecraft:plains"}'
# (kind, summon NBT, egg, whether the trades open)
CLICKS = [
    ('wandering_trader', '', 'villager_spawn_egg', True),
    ('wandering_trader', '', 'wandering_trader_spawn_egg', True),
    ('villager', ARMORER, 'villager_spawn_egg[entity_data={id:"minecraft:cow"}]', True),
    ('villager', ARMORER, 'villager_spawn_egg', False),  # a baby villager instead
]


def cases(cmd, setup):
    """`Mob.checkAndHandleImportantInteractions` passes when the egg makes no offspring, and then
    `WanderingTrader.mobInteract` and `Villager.mobInteract` trade whatever the hand holds. Opening the trades awards
    `talked_to_villager`."""
    x0, y0, z0 = 8416, 250, 8224
    chunk = [[(x0 >> 4) + dx, (z0 >> 4) + dz] for dx in range(-2, 3) for dz in range(-2, 3)]
    ops = [cmd(f'/forceload add {x0} {z0}', False), {'op': 'wait_chunks', 'chunks': chunk},
           cmd(f'/fill {x0} {y0 - 1} {z0} {x0 + 15} {y0 - 1} {z0 + 15} stone', expect_result=256)]
    ops += setup('/gamemode survival @s',
                 '/scoreboard objectives add egg_talks minecraft.custom:minecraft.talked_to_villager')
    for n, (kind, nbt, egg, trades) in enumerate(CLICKS, 1):
        uuid = f'{0x0e660:08x}-0000-0000-0000-{n:012x}'
        ops += setup(f'/tp @s {x0 + 8}.5 {y0} {z0 + 11}.0', '/clear @s', '/scoreboard players set @s egg_talks 0')
        ops.append(cmd(f'/summon {kind} {x0 + 8}.5 {y0} {z0 + 8}.5 {{UUID:[I;{0x0e660},0,0,{n}],NoAI:1b,Silent:1b,'
                       f'PersistenceRequired:1b,{OFFERS}{"," + nbt if nbt else ""}}}', expect_result=1))
        ops += setup(f'/item replace entity @s weapon.mainhand with {egg}')
        ops += [{'op': 'tick', 'n': 2}, {'op': 'mob_interact', 'uuid': uuid}]
        ops.append(cmd(f'/execute if score @s egg_talks matches {int(trades)}', expect_result=1))
        ops += [cmd('/clear @s * 0'),
                cmd(f'/execute if entity @e[type=!player,x={x0 + 8},y={y0},z={z0 + 8},distance=..6]')]
        ops += setup(f'/tp {uuid} ~ -200 ~', '/kill @e[type=!player]')
        ops.append({'op': 'tick', 'n': 22})
    return ops + setup('/clear @s', '/gamemode creative @s', '/scoreboard objectives remove egg_talks',
                       f'/fill {x0} {y0 - 1} {z0} {x0 + 15} {y0 - 1} {z0 + 15} air', f'/forceload remove {x0} {z0}')
