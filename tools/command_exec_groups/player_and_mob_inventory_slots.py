"""`player and mob inventory slots`: item commands reach the cursor, the 2x2 grid and a mob's own inventory (#30515)."""

GROUP = 'player and mob inventory slots'


def cases(cmd, setup):
    """`Player.getSlot(499)` is the stack the open menu holds at the cursor and 500 to 503 the inventory menu's
    crafting grid, whose `set` also makes the result again; an open table's 3x3 is another menu's.
    `AbstractVillager`, `Piglin` and `Pillager.getSlot` give their `SimpleContainer` from id 300 on, which has eight,
    eight and five slots. The names are ids, so `horse.chest` and `horse.N` reach the player's slots as well."""
    def put(target, slot, item):
        return cmd(f'/item replace entity {target} {slot} with {item}')

    def holds(target, slot, item='*'):
        return cmd(f'/execute if items entity {target} {slot} {item}')

    ops = [cmd('/tick freeze'), *setup('/clear @s')]
    # The cursor, with no other menu open.
    ops += [put('@s', 'player.cursor', 'minecraft:diamond 3'), holds('@s', 'player.cursor', 'minecraft:diamond'),
            holds('@s', 'horse.chest', 'minecraft:diamond'), holds('@s', 'container.*', 'minecraft:diamond'),
            cmd('/execute if slots entity @s player.cursor'),
            cmd('/item modify entity @s player.cursor {type:"minecraft:set_count",count:7}'),
            holds('@s', 'player.cursor', 'minecraft:diamond'),
            cmd('/item replace entity @s weapon.offhand from entity @s player.cursor'),
            holds('@s', 'weapon.offhand', 'minecraft:diamond'), cmd('/clear @s minecraft:diamond 0'),
            cmd('/clear @s minecraft:diamond'), holds('@s', 'player.cursor')]
    # The 2x2 grid and the result it makes: two planks give four sticks.
    ops += [put('@s', 'player.crafting.0', 'minecraft:oak_planks 2'), put('@s', 'horse.2', 'minecraft:oak_planks 1'),
            holds('@s', 'player.crafting.*'), holds('@s', 'player.crafting.2', 'minecraft:oak_planks'),
            put('@s', 'player.crafting.4', 'minecraft:stone'), put('@s', 'horse.4', 'minecraft:stone'),
            {'op': 'menu_click', 'slot': 0, 'button': 0, 'input': 1},
            holds('@s', 'player.crafting.*'), holds('@s', 'container.*', 'minecraft:stick'),
            put('@s', 'player.crafting.0', 'minecraft:air'), holds('@s', 'player.crafting.*'),
            {'op': 'menu_click', 'slot': 0, 'button': 0, 'input': 1}, cmd('/clear @s minecraft:stick 0'),
            *setup('/clear @s')]
    # The loot command counts ids on: the cursor, then the grid.
    ops += [cmd('/loot replace entity @s player.cursor 3 loot {pools:[{rolls:1,entries:[{type:"minecraft:item",'
                'name:"minecraft:apple"}]},{rolls:1,entries:[{type:"minecraft:item",name:"minecraft:bread"}]}]}'),
            holds('@s', 'player.cursor'), holds('@s', 'player.crafting.0', 'minecraft:bread'),
            holds('@s', 'player.crafting.1'), {'op': 'close_menu'}, holds('@s', 'player.cursor'),
            holds('@s', 'player.crafting.*'), holds('@s', 'container.*', 'minecraft:apple'),
            holds('@s', 'container.*', 'minecraft:bread'), *setup('/clear @s')]
    # An open crafting table has a grid of its own.
    ops += setup('/gamemode survival @s', '/setblock 8 229 8 minecraft:stone', '/tp @s 8.5 230 8.5 0 0',
                 '/setblock 10 230 8 minecraft:crafting_table')
    ops += [put('@s', 'player.crafting.1', 'minecraft:gold_ingot 2'),
            {'op': 'use_block', 'pos': [10, 230, 8], 'face': 1},
            {'op': 'menu_state', 'label': 'table', 'expect_observation': {'own_slots': 10}},
            holds('@s', 'player.crafting.1', 'minecraft:gold_ingot'),
            put('@s', 'player.crafting.0', 'minecraft:oak_log'), {'op': 'menu_click', 'slot': 0, 'button': 0, 'input': 1},
            holds('@s', 'container.*', 'minecraft:oak_planks'), put('@s', 'player.cursor', 'minecraft:emerald 4'),
            holds('@s', 'player.cursor', 'minecraft:emerald'), {'op': 'close_menu'},
            holds('@s', 'player.cursor'), holds('@s', 'container.*', 'minecraft:emerald'),
            holds('@s', 'player.crafting.*'), cmd('/clear @s minecraft:gold_ingot'),
            holds('@s', 'player.crafting.*'), *setup('/clear @s', '/setblock 10 230 8 minecraft:air',
                                                     '/setblock 8 229 8 minecraft:air', '/gamemode creative @s')]
    # A mob's own inventory keeps its slots apart, and saves its stacks without the empty ones.
    for kind in ('villager', 'wandering_trader', 'piglin', 'pillager', 'zombie'):
        target = f'@e[type=minecraft:{kind},tag=slots,limit=1]'
        ops += [cmd(f'/summon minecraft:{kind} 4.5 210 4.5 {{Tags:["slots"],NoAI:1b,NoGravity:1b,Silent:1b,'
                    'IsImmuneToZombification:1b,PersistenceRequired:1b}', False),
                put(target, 'mob.inventory.0', 'minecraft:bread 3'),
                put(target, 'mob.inventory.4', 'minecraft:stone[max_stack_size=99] 99'),
                put(target, 'mob.inventory.5', 'minecraft:carrot 2'),
                put(target, 'mob.inventory.2', 'minecraft:diamond_sword'),
                cmd(f'/item modify entity {target} mob.inventory.0 {{type:"minecraft:set_count",count:90}}'),
                *(holds(target, f'mob.inventory.{slot}') for slot in ('0', '1', '2', '4', '5', '*')),
                cmd(f'/execute if slots entity {target} mob.inventory.*'),
                cmd(f'/data get entity {target} Inventory'),
                put(target, 'mob.inventory.2', 'minecraft:air'), holds(target, 'mob.inventory.4', 'minecraft:stone'),
                cmd(f'/data get entity {target} Inventory'),
                put(target, 'container.0', 'minecraft:stone'), put(target, 'horse.0', 'minecraft:stone'),
                cmd(f'/item replace entity @s hotbar.0 from entity {target} mob.inventory.4'),
                cmd('/clear @s minecraft:stone'),
                cmd(f'/loot replace entity {target} mob.inventory.3 6 loot {{pools:[{{rolls:9,entries:'
                    '[{type:"minecraft:item",name:"minecraft:apple"}]}]}'),
                cmd(f'/data get entity {target} Inventory'),
                put(target, 'mob.inventory.*', 'minecraft:wheat 5'), holds(target, 'mob.inventory.*'),
                cmd(f'/data get entity {target} Inventory'), put(target, 'mob.inventory.*', 'minecraft:air'),
                cmd(f'/data get entity {target} Inventory')]
    return ops + setup('/kill @e[tag=slots]', '/clear @s', '/tick unfreeze')
