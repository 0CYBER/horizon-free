"""`dropped item name`: a dropped item is named by its contents, in chat, in command feedback and for `name=`."""

GROUP = 'dropped item name'

CONTENTS = 'minecraft:potion_contents'


def cases(cmd, setup):
    """`ItemEntity.getName` is the entity's `CustomName`, else `ItemStack.getItemName`, which asks the item's own
    `Item.getName(stack)`: a potion or tipped arrow by its contents, a shield by its base colour, a tracking
    compass, a player head by its owner. The stack's `custom_name` and a book's title are not part of it."""
    x, y, z = 9320, 250, 2848
    swift = f'{{"{CONTENTS}":{{potion:"minecraft:swiftness"}}}}'
    named = f'{{"{CONTENTS}":{{potion:"minecraft:swiftness"}},"minecraft:item_name":"Bottle"}}'
    # (item, components, a name that vanilla's selector finds)
    stacks = [(item, components, name) for item, empty, full in (
        ('potion', 'Uncraftable Potion', 'Potion of Swiftness'),
        ('splash_potion', 'Splash Uncraftable Potion', 'Splash Potion of Swiftness'),
        ('lingering_potion', 'Lingering Uncraftable Potion', 'Lingering Potion of Swiftness'),
        ('tipped_arrow', 'Uncraftable Tipped Arrow', 'Arrow of Swiftness'),
    ) for components, name in (('{}', empty), (swift, full), (named, full))]
    stacks += [
        ('potion', f'{{"!{CONTENTS}":{{}}}}', 'Potion'),
        ('potion', f'{{"{CONTENTS}":{{custom_name:"luck"}}}}', 'Potion of Luck'),
        ('potion', '{"minecraft:custom_name":"Mine"}', 'Uncraftable Potion'),
        ('shield', '{"minecraft:base_color":"red"}', 'Red Shield'),
        ('compass', '{"minecraft:lodestone_tracker":{}}', 'Lodestone Compass'),
        ('player_head', '{"minecraft:profile":{name:"Steve"}}', "Steve's Head"),
        ('written_book', '{"minecraft:written_book_content":{title:"Log",author:"A"}}', 'Written Book'),
        ('white_banner', '{"minecraft:item_name":{translate:"block.minecraft.ominous_banner"}}', 'Ominous Banner'),
        ('stone', '{"minecraft:item_name":"Rock"}', 'Rock'),
        ('stone', '{"!minecraft:item_name":{}}', ''),
        ('stick', '{}', 'Stick'),
    ]
    chunk = [[(x >> 4) + dx, (z >> 4) + dz] for dx in range(-2, 3) for dz in range(-2, 3)]
    ops = [cmd(f'/forceload add {x} {z}', False), {'op': 'wait_chunks', 'chunks': chunk}]
    item = '@e[type=item,tag=din]'
    for kind, components, name in stacks:
        ops += [cmd(f'/summon item {x}.5 {y} {z}.5 {{Tags:["din"],NoGravity:1b,Item:{{id:"minecraft:{kind}",count:1,'
                    f'components:{components}}}}}'),
                cmd(f'/execute as {item} run say hi'),
                cmd(f'/execute if entity @e[type=item,tag=din,name="{name}"]'),
                cmd(f'/kill {item}'),
                {'op': 'tick', 'n': 1}]
    ops += [cmd(f'/summon item {x}.5 {y} {z}.5 {{Tags:["din"],CustomName:"Flask",Item:{{id:"minecraft:potion",count:1}}}}'),
            cmd(f'/execute as {item} run say hi'), cmd(f'/kill {item}'), {'op': 'tick', 'n': 1}]
    return ops + setup(f'/forceload remove {x} {z}')
