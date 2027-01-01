"""Loot data names items, tables, potions and other registry entries without the `minecraft:` namespace."""

GROUP = 'loot ids without a namespace'


def cases(cmd, setup):
    """`Identifier.parse` reads every id in a loot table: one without a namespace, or with an empty one, is
    `minecraft`'s."""
    hand = 'entity @s weapon.mainhand'
    held = '/data get entity @s SelectedItem'

    def table(entry):
        return f'{{pools:[{{rolls:1,entries:[{{{entry}}}]}}]}}'

    def rolled(loot, item, count=1, tool=None, at=''):
        """The roll gives `count` of `item`."""
        source = f'fish {loot} 3 220 3 {tool}' if tool else f'loot {loot}'
        command = f'/execute positioned {at} run loot' if at else '/loot'
        found = cmd(f'/execute if items {hand} minecraft:{item}', expect_result=count) if item else cmd(
            f'/execute unless items {hand} *', expect_result=1)
        return [cmd('/clear @s'), cmd(f'{command} replace {hand} {source}'), found, cmd(held)]

    def item(name, modifier='', condition=''):
        parts = [f'type:"minecraft:item",name:"{name}"', modifier and f'modifier:{{{modifier}}}',
                 condition and f'condition:{condition}']
        return table(','.join(part for part in parts if part))

    ops = setup('/clear @s')
    # Entries.
    for name in ('stone', ':stone', 'minecraft:stone'):
        ops += rolled(item(name), 'stone')
    for expand in ('', ',expand:true'):
        ops += rolled(table(f'type:"minecraft:tag",items:"diamond"{expand}'), 'diamond')
        ops += rolled(table(f'type:"minecraft:tag",items:["diamond"]{expand}'), 'diamond')
    ops += rolled(table('type:"minecraft:loot_table",value:"blocks/dirt"'), 'dirt')
    # Rolled stone joins the stone the player has.
    ops += [cmd('/clear @s'), cmd('/give @s minecraft:stone 3', expect_result=1), cmd(f'/loot give @s loot {item("stone")}'),
            cmd('/data get entity @s Inventory', expect_result=1), cmd('/clear @s minecraft:stone 0', expect_result=4)]
    # Functions.
    ops += rolled(item('potion', 'type:"minecraft:set_potion",id:"swiftness"'), 'potion')
    ops += rolled(item('potion', 'type:"minecraft:set_random_potion",options:"swiftness"'), 'potion')
    ops += rolled(item('stone', 'type:"minecraft:set_item",item:"stick"'), 'stick')
    ops += rolled(item('goat_horn', 'type:"minecraft:set_instrument",options:"seek_goat_horn"'), 'goat_horn')
    ops += rolled(item('diamond_sword', 'type:"minecraft:set_enchantments",enchantments:{sharpness:3}'), 'diamond_sword')
    ops += rolled(item('diamond_sword', 'type:"minecraft:enchant_randomly",options:"mending"'), 'diamond_sword')
    ops += rolled(item('suspicious_stew', 'type:"minecraft:set_stew_effect",effects:[{type:"poison",duration:3}]'), 'suspicious_stew')
    ops += rolled(item('white_banner', 'type:"minecraft:set_banner_pattern",append:false,patterns:[{pattern:"creeper",color:"red"}]'),
                  'white_banner')
    ops += rolled(item('chest', 'type:"minecraft:set_loot_table",loot_table_id:"chests/igloo_chest",block_entity_type:"chest"'), 'chest')
    ops += rolled(item('potion', 'type:"minecraft:set_components",components:{potion_contents:{potion:"swiftness"}}'), 'potion')
    ops += rolled(item('map', 'type:"minecraft:exploration_map",destination:"#village",decoration:"red_x"'), 'map')
    for entry in ('type:"minecraft:item",name:"stone"', 'type:"minecraft:tag",items:"stone"', 'type:"minecraft:loot_table",value:"blocks/dirt"'):
        ops += rolled(item('bundle', f'type:"minecraft:set_contents",component:"bundle_contents",entries:[{{{entry}}}]'), 'bundle')
    ops += [cmd('/clear @s'), *setup(f'/item replace {hand} with potion'),
            cmd(f'/item modify {hand} {{type:"minecraft:set_potion",id:"swiftness"}}', expect_result=1), cmd(held)]
    # Enchantments and predicates.
    pickaxe = 'minecraft:diamond_pickaxe[enchantments={"minecraft:fortune":3}]'
    ops += rolled(item('stone', 'type:"minecraft:apply_bonus",enchantment:"fortune",formula:"binomial_with_bonus_count",'
                       'parameters:{extra:0,probability:1.0}'), 'stone', 4, pickaxe)
    ops += rolled(item('stone', condition='{type:"minecraft:table_bonus",enchantment:"fortune",chances:[0.0,0.0,0.0,1.0]}'), 'stone', 1,
                  pickaxe)
    ops += rolled(item('stone', condition='"tool/can_shear"'), 'stone', 1, 'minecraft:shears')
    ops += rolled(item('stone', condition='"tool/can_shear"'), None, 0, 'minecraft:stick')
    ops += setup('/setblock 6 205 6 glass')
    for block, found in (('glass', 'stone'), ('dirt', None)):
        ops += rolled(item('stone', condition='{type:"minecraft:location_check",predicate:{block:{blocks:"%s"}}}' % block), found,
                      at='6.5 205.5 6.5')
    for biome in ('#is_overworld', '#is_nether'):
        ops += rolled(item('stone', condition='{type:"minecraft:location_check",predicate:{biomes:"%s"}}' % biome),
                      'stone' if biome == '#is_overworld' else None, at='6.5 205.5 6.5')
    # The command's own table and predicate.
    for name in ('blocks/dirt', ':blocks/dirt', 'minecraft:blocks/dirt'):
        ops += rolled(name, 'dirt')
    ops += setup('/setblock 6 205 6 chest')
    for target, count in (('give @s', 1), ('insert 6 205 6', 1), ('replace block 6 205 6 container.3', 1),
                          ('spawn 6 206 6', 1)):
        ops += [cmd('/clear @s'), cmd(f'/loot {target} loot blocks/dirt', expect_result=count)]
    ops += [cmd('/data get block 6 205 6 Items', expect_result=2), *setup('/kill @e[type=item]'),
            cmd('/loot give @s fish gameplay/fishing 3 220 3'), cmd('/loot give @s loot blocks/no_such_table'),
            cmd('/execute if predicate tool/can_shear'), cmd('/clear @s')]
    # `/random reset` finds the table's sequence.
    draws = item('stone', 'type:"minecraft:set_count",count:{type:"minecraft:uniform",min:1,max:64}').replace(
        '{pools', '{random_sequence:"loot_ids",pools', 1)
    for _ in range(2):
        ops += [cmd('/random reset loot_ids'), cmd('/clear @s')]
        ops += [cmd(f'/loot replace {hand} loot {draws}'), cmd(f'{held}.count')] * 2
    ops += [cmd('/random reset loot_ids')]
    return ops + setup('/setblock 6 205 6 air', '/clear @s')
