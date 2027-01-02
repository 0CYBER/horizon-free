"""`loot replace slot ids`: a counted `/loot replace entity` goes on by slot id, past a slot's name."""

GROUP = 'loot replace slot ids'


def cases(cmd, setup):
    """`LootCommand.setSlots` gives drop `i` to `Entity.getSlot(slot + i)` and skips an id the entity has no slot
    for or whose slot refuses the drop. So `armor.chest` (102) goes on to `armor.head` (103), and `weapon.mainhand`
    (98) to the off hand, the armor from the feet up, the body (105) and the saddle (106)."""
    def table(*names):
        return '{pools:[' + ','.join(
            f'{{rolls:1,entries:[{{type:"minecraft:item",name:"minecraft:{name}",modifier:'
            f'{{type:"minecraft:set_count",count:{i + 2}}}}}]}}' for i, name in enumerate(names)) + ']}'

    def reads(target, *paths):
        return [cmd(f'/data get entity {target} {path}') for path in paths]

    def worn(target):
        return reads(target, *(f'equipment.{slot}' for slot in ('mainhand', 'offhand', 'feet', 'legs', 'chest', 'head',
                                                               'body', 'saddle')))

    two = table('apple', 'bread')
    many = table('apple', 'bread', 'stone', 'diamond', 'stick', 'carrot', 'potato', 'bone', 'string')
    at = '4.5 210 4.5'
    ops = setup('/tick freeze', '/clear @s', '/gamemode creative @s')
    for kind in ('zombie', 'armor_stand', 'horse'):
        mob = f'@e[type=minecraft:{kind},tag=ids,limit=1]'
        ops += setup(f'/summon minecraft:{kind} {at} {{Tags:["ids"],NoAI:1b,NoGravity:1b,Silent:1b}}')
        ops += setup(*(f'/item replace entity {mob} {slot} with minecraft:air'
                       for slot in ('weapon.mainhand', 'weapon.offhand', 'armor.feet', 'armor.legs', 'armor.chest',
                                    'armor.head')))
        for slot, rest in (('armor.chest', f'loot {two}'), ('armor.feet', f'loot {many}'),
                           ('weapon', f'loot {two}'), ('weapon.offhand', f'loot {two}'),
                           ('weapon.mainhand', f'loot {many}'), ('weapon.mainhand 2', f'loot {many}'),
                           ('weapon.mainhand 9', f'loot {two}'), ('armor.head', f'loot {many}'),
                           ('armor.chest', f'fish {two} 3 220 3'), ('saddle', f'loot {two}')):
            ops += [cmd(f'/loot replace entity {mob} {slot} {rest}'), *worn(mob)]
        ops += setup(f'/kill {mob}')
    # A mined block's drops, and a killed cow's (leather, then beef): the source changes nothing.
    ops += [*setup(f'/summon minecraft:cow {at} {{Tags:["ids"],NoAI:1b,NoGravity:1b,Silent:1b}}',
                   '/setblock 10 210 10 minecraft:bookshelf'),
            cmd('/loot replace entity @e[type=cow,tag=ids,limit=1] armor.chest mine 10 210 10'),
            cmd('/loot replace entity @e[type=cow,tag=ids,limit=1] armor.chest 2 mine 10 210 10'),
            cmd('/loot replace entity @e[type=cow,tag=ids,limit=1] armor.chest kill @e[type=cow,tag=ids,limit=1]'),
            *worn('@e[type=cow,tag=ids,limit=1]')]
    # A donkey's saddle slot is far below its chest (499) and what that holds (500 on); an empty stack takes it off.
    donkey = '@e[type=donkey,tag=ids,limit=1]'
    ops += [*setup(f'/summon minecraft:donkey {at} {{Tags:["ids"],NoAI:1b,NoGravity:1b,Silent:1b,ChestedHorse:1b}}'),
            cmd(f'/item replace entity {donkey} horse.0 with minecraft:stone'),
            cmd(f'/loot replace entity {donkey} horse.0 2 loot {two}'), *reads(donkey, 'Items'),
            cmd(f'/loot replace entity {donkey} saddle 394 loot {two}'), *reads(donkey, 'ChestedHorse')]
    # A villager's own inventory starts at 300.
    villager = '@e[type=villager,tag=ids,limit=1]'
    ops += [*setup(f'/summon minecraft:villager {at} {{Tags:["ids"],NoAI:1b,NoGravity:1b,Silent:1b}}'),
            cmd(f'/item replace entity {villager} mob.inventory.0 with minecraft:bread'),
            cmd(f'/item replace entity {villager} mob.inventory.1 with minecraft:carrot'),
            cmd(f'/loot replace entity {villager} armor.head 198 loot {two}'), *reads(villager, 'Inventory'),
            cmd(f'/loot replace entity {villager} mob.inventory.6 4 loot {two}'), *reads(villager, 'Inventory')]
    # The player: the hands and armor, the end of the inventory, the ender chest, and ids across several names.
    for slot, drops in (('armor.chest', two), ('weapon.mainhand', many), ('weapon.offhand 3', two),
                        ('hotbar.8', two), ('inventory.26', two), ('container.35 70', two),
                        ('enderchest.26', two), ('armor.body 2', two), ('player.cursor', two),
                        ('player.crafting.3', two)):
        ops += [cmd(f'/loot replace entity @s {slot} loot {drops}'),
                *reads('@s', 'Inventory', 'EnderItems'), *worn('@s'), {'op': 'close_menu'}]
    # A block counts on inside its container only.
    ops += [*setup('/setblock 10 210 10 minecraft:chest'),
            cmd(f'/loot replace block 10 210 10 inventory.16 loot {two}'), cmd('/data get block 10 210 10 Items'),
            cmd(f'/loot replace block 10 210 10 hotbar.8 2 loot {two}'), cmd('/data get block 10 210 10 Items'),
            cmd(f'/loot replace block 10 210 10 armor.chest loot {two}')]
    return ops + setup('/setblock 10 210 10 minecraft:air', '/kill @e[tag=ids]', '/clear @s',
                       *(f'/item replace entity @s {slot} with minecraft:air'
                         for slot in ('enderchest.26', 'armor.body', 'saddle', 'weapon.offhand')), '/tick unfreeze')
