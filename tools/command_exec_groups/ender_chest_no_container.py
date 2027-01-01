"""`ender chest is no container`: commands, hoppers, droppers and crafters find no slots in an ender chest block."""

GROUP = 'ender chest is no container'


def cases(cmd, setup):
    """`EnderChestBlockEntity` is no `Container`: `BlockItemAccessor.getContainer` refuses it and
    `HopperBlockEntity.getBlockContainer` finds none, so the items stay where they are or drop."""
    ops = setup('/clear @s', '/fill 4 219 4 12 226 12 air', '/setblock 8 222 8 ender_chest')
    chest = '8 222 8'
    stone = '{pools:[{rolls:1,entries:[{type:"minecraft:item",name:"minecraft:stone"}]}]}'
    for slot in ('container.0', 'container.26', 'container.*', 'contents', 'hotbar.0', 'inventory.0'):
        ops += [cmd(f'/item replace block {chest} {slot} with minecraft:stone 3'),
                cmd(f'/loot replace block {chest} {slot} loot {stone}'),
                cmd(f'/execute if items block {chest} {slot} *'),
                cmd(f'/item replace entity @s weapon.mainhand from block {chest} {slot}')]
    ops += [cmd(f'/loot insert {chest} loot {stone}'),
            cmd(f'/item modify block {chest} container.0 {{type:"minecraft:set_count",count:7}}'),
            cmd(f'/data get block {chest}'),
            # The player's own ender slots still answer.
            cmd('/item replace entity @s enderchest.0 with minecraft:stone 3', expect_result=1),
            cmd('/execute if items entity @s enderchest.0 minecraft:stone', expect_result=3),
            cmd('/item replace entity @s enderchest.0 with minecraft:air', expect_result=1)]
    # A hopper below takes nothing and one above keeps its items; the chest beside them is the control.
    for x, block in ((8, 'ender_chest'), (10, 'chest')):
        ops += setup(f'/setblock {x} 222 8 {block}', f'/setblock {x} 221 8 hopper',
                     f'/setblock {x} 223 8 hopper{{Items:[{{Slot:0b,id:"minecraft:stone",count:3}}]}}')
    ops.append({'op': 'tick', 'n': 40})
    for x in (8, 10):
        ops += [cmd(f'/data get block {x} 223 8 Items'), cmd(f'/data get block {x} 221 8 Items')]
    # A dropper in front of one drops its item, and a crafter its result.
    ops += setup('/fill 4 219 4 12 226 12 air', '/setblock 8 222 8 ender_chest',
                 '/setblock 7 222 8 dropper[facing=east]{Items:[{Slot:0b,id:"minecraft:stone",count:1}]}',
                 '/setblock 9 222 8 crafter[orientation=west_up]{Items:[{Slot:0b,id:"minecraft:oak_log",count:1}]}',
                 '/setblock 7 221 8 redstone_block', '/setblock 9 221 8 redstone_block')
    ops.append({'op': 'tick', 'n': 10})
    for item in ('stone', 'oak_planks'):
        ops.append(cmd('/execute positioned 8.5 222 8.5 if entity '
                       f'@e[type=item,distance=..6,nbt={{Item:{{id:"minecraft:{item}"}}}}]', expect_result=1))
    return ops + setup('/fill 4 219 4 12 226 12 air', '/kill @e[type=item]', '/clear @s')
