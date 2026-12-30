"""`/item modify` runs the item functions a loot table runs."""

GROUP = 'item modify loot functions'


def cases(cmd, setup):
    """`ItemCommands.applyModifier` runs any `LootItemFunction`. The entity, block and tool of a loot table are absent
    from a command, so vanilla refuses the functions that need one."""
    target = 'entity @s weapon.mainhand'
    held = '/data get entity @s SelectedItem'

    def modified(item, function, *reads):
        """Each read is a path in the held item and the number `/data get` returns for it."""
        ops = [cmd(f'/item replace {target} with minecraft:{item}'),
               cmd(f'/item modify {target} {{{function}}}', expect_result=1), cmd(held)]
        return ops + [cmd(f'{held}.{path}', expect_result=result) for path, result in reads]

    def component(name, path=''):
        return f'components."minecraft:{name}"{path}'

    ops = setup('/clear @s')
    ops += modified('beef 5', 'type:"minecraft:furnace_smelt"', ('count', 5))
    ops += [cmd(f'/execute if items {target} minecraft:cooked_beef', expect_result=5)]
    ops += modified('beef 5', 'type:"minecraft:set_item",item:"minecraft:diamond"', ('count', 5))
    ops += [cmd(f'/execute if items {target} minecraft:diamond', expect_result=5)]
    for replace, count in [('', 1), (',replace:false', 3)]:
        ops += modified('diamond_sword', 'type:"minecraft:set_attributes",modifiers:[{id:"a:b",attribute:"attack_damage",'
                        f'amount:3,operation:"add_value",slot:"mainhand"}}]{replace}',
                        (component('attribute_modifiers'), count))
    ops += modified('diamond_sword', 'type:"minecraft:enchant_randomly",options:"minecraft:mending"',
                    (component('enchantments', '."minecraft:mending"'), 1))
    ops += modified('book 3', 'type:"minecraft:enchant_randomly",options:"minecraft:mending"',
                    ('count', 1), (component('stored_enchantments', '."minecraft:mending"'), 1))
    ops += modified('stick 3', 'type:"minecraft:enchant_with_levels",levels:30', ('count', 3))
    ops += modified('goat_horn', 'type:"minecraft:set_instrument",options:"minecraft:seek_goat_horn"',
                    (component('instrument'), len('minecraft:seek_goat_horn')))
    ops += modified('ominous_bottle', 'type:"minecraft:set_ominous_bottle_amplifier",amplifier:3',
                    (component('ominous_bottle_amplifier'), 3))
    ops += modified('suspicious_stew', 'type:"minecraft:set_stew_effect",effects:[{type:"poison",duration:3}]',
                    (component('suspicious_stew_effects', '[0].duration'), 60))
    ops += modified('firework_star', 'type:"minecraft:set_firework_explosion",shape:"star",colors:[255]',
                    (component('firework_explosion', '.colors[0]'), 255))
    ops += modified('firework_rocket', 'type:"minecraft:set_fireworks",flight_duration:3',
                    (component('fireworks', '.flight_duration'), 3))
    ops += modified('written_book', 'type:"minecraft:set_book_cover",author:"Ada",title:"Notes",generation:1',
                    (component('written_book_content', '.generation'), 1))
    # A cover on a stack with no book content fills the rest from the empty content, which is resolved.
    ops += modified('paper', 'type:"minecraft:set_book_cover",author:"Ada"',
                    (component('written_book_content', '.resolved'), 1))
    ops += modified('written_book', 'type:"minecraft:set_written_book_pages",pages:["one","two"],mode:"append"',
                    (component('written_book_content', '.pages'), 2))
    ops += modified('writable_book', 'type:"minecraft:set_writable_book_pages",pages:["one"],mode:"append"',
                    (component('writable_book_content', '.pages'), 1))
    ops += modified('stick', 'type:"minecraft:set_custom_model_data",floats:{values:[2.0],mode:"replace_all"}',
                    (component('custom_model_data', '.floats[0]'), 2))
    ops += modified('white_banner', 'type:"minecraft:set_banner_pattern",append:true,'
                    'patterns:[{pattern:"minecraft:creeper",color:"red"}]', (component('banner_patterns'), 1))
    ops += modified('bundle', 'type:"minecraft:set_contents",component:"minecraft:bundle_contents",'
                    'entries:[{type:"minecraft:item",name:"minecraft:stone",modifier:{type:"minecraft:set_count",count:7}}]',
                    (component('bundle_contents', '[0].count'), 7))
    ops += modified('bundle[bundle_contents=[{id:"stone",count:9}]]', 'type:"minecraft:modify_contents",'
                    'component:"minecraft:bundle_contents",modifier:{type:"minecraft:set_count",count:4}',
                    (component('bundle_contents', '[0].count'), 4))
    # A condition inside another function sees the command's entity and place.
    this = 'type:"minecraft:entity_properties",entity:"this",predicate:{"minecraft:entity_type":"minecraft:%s"}'
    here = 'type:"minecraft:location_check",predicate:{position:{y:{min:%d}}}'
    for condition, count in [(this % 'player', 4), (this % 'pig', 9), (here % -64, 4), (here % 9999, 9)]:
        ops += modified('bundle[bundle_contents=[{id:"stone",count:9}]]', 'type:"minecraft:modify_contents",'
                        'component:"minecraft:bundle_contents",modifier:{type:"minecraft:set_count",count:4,'
                        f'condition:{{{condition}}}}}', (component('bundle_contents', '[0].count'), count))
    ops += modified('chest', 'type:"minecraft:set_loot_table",loot_table_id:"minecraft:chests/igloo_chest",'
                    'block_entity_type:"minecraft:chest",seed:5', (component('container_loot', '.seed'), 5))
    # A condition that fails keeps the item, a list runs in order, and an empty slot stays empty.
    ops += modified('beef 5', 'type:"minecraft:furnace_smelt",condition:{type:"minecraft:any_of",terms:[]}',
                    ('count', 5))
    ops += [cmd(f'/execute if items {target} minecraft:beef', expect_result=5),
            cmd(f'/item modify {target} [{{type:"minecraft:furnace_smelt"}},{{type:"minecraft:set_count",count:2}}]',
                expect_result=1),
            cmd(f'/execute if items {target} minecraft:cooked_beef', expect_result=2),
            cmd('/clear @s')]
    for function in ('type:"minecraft:set_random_dyes",number_of_dyes:1', 'type:"minecraft:set_item",item:"stone"'):
        ops += [cmd(f'/item modify {target} {{{function}}}'), cmd(held)]
    # An exact filter compares decoded components.
    for component, value, wanted in [
            ('custom_model_data', '{floats:[0.1f]}', '{floats:[0.1]}'),
            ('custom_model_data', '{floats:[0.1f]}', '{floats:[0.1001]}'),
            ('custom_model_data', '{strings:["a"]}', '{strings:["a"],flags:[]}'),
            ('custom_model_data', '{strings:["a"]}', '{strings:["a"],flags:[false]}'),
            ('tooltip_display', '{}', '{hide_tooltip:false}'),
            ('potion_contents', '{potion:"healing"}', '{potion:"healing",custom_effects:[]}'),
            ('potion_contents', '{potion:"healing",custom_color:255}', '"healing"'),
            ('bees', '[{entity_data:{id:"bee",k:1b},ticks_in_hive:1,min_ticks_in_hive:2}]',
             '[{entity_data:{id:"bee",k:1},ticks_in_hive:1,min_ticks_in_hive:2}]'),
            *(('bundle_contents', '[{id:"chest",components:{lock:{components:{custom_name:"x"}}}}]',
               f'[{{id:"chest",components:{{lock:{{components:{{custom_name:"{name}"}}}}}}}}]')
              for name in ('x', 'minecraft:x'))]:
        ops += [cmd(f'/item replace {target} with minecraft:diamond[{component}={value}]'),
                cmd(f'/item modify {target} {{type:"minecraft:filtered",item_filter:{{components:{{'
                    f'"minecraft:{component}":{wanted}}}}},on_pass:{{type:"minecraft:set_count",count:2}},'
                    'on_fail:{type:"minecraft:set_count",count:7}}'), cmd(f'{held}.count')]
    return ops + setup('/clear @s')
