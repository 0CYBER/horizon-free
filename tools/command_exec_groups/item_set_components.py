GROUP = 'item modify component patches'


def cases(cmd, setup):
    target = 'entity @s weapon.mainhand'
    selected = '/data get entity @s SelectedItem'

    def modify(patch, expect_result=1):
        return cmd(f'/item modify {target} {{type:"minecraft:set_components",components:{patch}}}',
                   expect_result=expect_result)

    return [
        *setup('/clear @s'),
        cmd(f'/item replace {target} with minecraft:mud_brick_stairs[break_sound="minecraft:block.stone.break",custom_data={{kept:1}}]'),
        modify('{"minecraft:break_sound":"entity.item.break"}'),
        cmd(f'{selected}.components', expect_result=1),
        cmd(f'/item replace {target} with minecraft:bush[custom_data={{temporary:1}}]'),
        cmd(f'/execute if items {target} *[minecraft:use_effects]', expect_result=1),
        modify('{"!minecraft:use_effects":{},"!minecraft:custom_data":{}}'),
        cmd(f'{selected}.components', expect_result=1),
        cmd(f'/execute if items {target} *[!minecraft:use_effects]', expect_result=1),
        cmd(f'/item replace {target} with minecraft:compass[custom_data={{kept:1}}] 64'),
        modify('{"minecraft:max_stack_size":16,"minecraft:rarity":"rare"}'),
        cmd(f'{selected}.count', expect_result=64),
        cmd(f'{selected}.components', expect_result=1),
        cmd(f'/item replace {target} with minecraft:compass 8'),
        modify('{"minecraft:max_stack_size":16b}'),
        cmd(f'{selected}.components."minecraft:max_stack_size"', expect_result=16),
        modify('{"minecraft:max_stack_size":100}', expect_result=None),
        cmd(f'{selected}.components."minecraft:max_stack_size"', expect_result=16),
        cmd(f'/item modify {target} {{type:"minecraft:sequence",functions:['
            '{type:"minecraft:set_components",components:{max_stack_size:24b}}]}',
            expect_result=1),
        cmd(f'{selected}.components."minecraft:max_stack_size"', expect_result=24),
        cmd(f'/item replace {target} with minecraft:chest[custom_data={{kept:1}}]'),
        modify('{"minecraft:container":[{slot:0,item:{id:"ender_pearl",count:17}}]}'),
        cmd(f'{selected}.components', expect_result=1),
        cmd(f'/item replace {target} with minecraft:bundle[custom_data={{kept:1}}]'),
        modify('{"minecraft:bundle_contents":[{id:"ender_pearl",count:17}]}'),
        cmd(f'{selected}.components', expect_result=1),
        modify('{bundle_contents:[{id:"compass",count:2,components:{max_stack_size:1}}]}'),
        cmd(f'{selected}.components', expect_result=1),
        modify('{bundle_contents:[{id:"compass",components:{max_stack_size:100}}]}',
               expect_result=None),
        cmd(f'{selected}.components', expect_result=1),
        modify('{bundle_contents:[{id:"compass",components:{max_stack_size:1b}}]}'),
        cmd(f'{selected}.components."minecraft:bundle_contents"[0].components."minecraft:max_stack_size"',
            expect_result=1),
        # validateStrict checks the chest template's count. The compass is
        # checked when the chest template is materialized as a live stack.
        modify('{bundle_contents:[{id:"chest",components:{container:[{slot:0,item:'
               '{id:"compass",count:2,components:{max_stack_size:1}}}]}}]}'),
        cmd(f'{selected}.components."minecraft:bundle_contents"[0].components'
            '."minecraft:container"[0].item.count', expect_result=2),
        cmd(f'/item replace {target} with minecraft:filled_map[custom_data={{kept:1}}]'),
        modify('{map_post_processing:"lock"}', expect_result=None),
        modify('{"!minecraft:map_post_processing":{}}', expect_result=None),
        cmd(f'{selected}.components', expect_result=1),
        cmd(f'/item replace {target} with minecraft:bush[custom_data={{kept:1}}]'),
        modify('{"minecraft:use_effects":{can_sprint:true}}'),
        cmd(f'{selected}.components', expect_result=2),
        modify('{"minecraft:use_effects":{can_sprint:false}}'),
        cmd(f'{selected}.components', expect_result=1),
        # PatchKey.CODEC refuses an unregistered type, set or removed, and
        # the patch field itself is required; none of these change the stack.
        modify('{"minecraft:map_color":255}', expect_result=None),
        modify('{"!minecraft:map_color":{}}', expect_result=None),
        cmd(f'/item modify {target} {{type:"minecraft:set_components"}}',
            expect_result=None),
        modify('{"minecraft:pot_decorations":["minecraft:brick"]}',
               expect_result=None),
        modify('{"!minecraft:custom_name":5}', expect_result=None),
        modify('{"minecraft:use_remainder":5}', expect_result=None),
        modify('{"minecraft:container":[5]}', expect_result=None),
        modify('{bundle_contents:[{id:"compass",components:{"minecraft:map_color":1}}]}',
               expect_result=None),
        modify('{bundle_contents:[{id:"compass",components:{"!minecraft:map_color":{}}}]}',
               expect_result=None),
        modify('{"minecraft:container":[{slot:0,item:{id:"compass",components:'
               '{"minecraft:map_color":1}}}]}', expect_result=None),
        modify('{"minecraft:use_remainder":{id:"minecraft:bowl",components:'
               '{"minecraft:map_color":1}}}', expect_result=None),
        modify('{"minecraft:pot_decorations":{back:5}}', expect_result=None),
        # `ItemStackTemplate.CODEC`: a nested template needs a registered
        # `id` (compound or bare string) and a `count` in [1;99].
        modify('{bundle_contents:[{}]}', expect_result=None),
        modify('{bundle_contents:[{id:"minecraft:not_an_item"}]}', expect_result=None),
        modify('{bundle_contents:["minecraft:not_an_item"]}', expect_result=None),
        modify('{bundle_contents:[{id:"compass",count:0}]}', expect_result=None),
        # `ItemContainerContents.Slot.CODEC`: `slot` in [0;255] and `item`
        # are both required on every slot record.
        modify('{"minecraft:container":[{item:{id:"compass"}}]}', expect_result=None),
        modify('{"minecraft:container":[{slot:0}]}', expect_result=None),
        modify('{"minecraft:container":[{slot:999,item:{id:"compass"}}]}',
               expect_result=None),
        # The other transient types are refused set or removed, like
        # map_post_processing above.
        modify('{"minecraft:additional_trade_cost":true}', expect_result=None),
        modify('{"!minecraft:additional_trade_cost":{}}', expect_result=None),
        modify('{"minecraft:creative_slot_lock":{}}', expect_result=None),
        modify('{"!minecraft:creative_slot_lock":{}}', expect_result=None),
        # List-valued and record-valued components refuse the wrong tag
        # kind, and a list slot is not a slot record; the valid map slot
        # and valid bundle contents above are the controls.
        modify('{"minecraft:bundle_contents":{}}', expect_result=None),
        modify('{"minecraft:container":[[1]]}', expect_result=None),
        modify('{"minecraft:use_remainder":[]}', expect_result=None),
        cmd(f'/item modify {target} {{type:"minecraft:set_components",components:5}}',
            expect_result=None),
        cmd(f'/item modify {target} {{type:"minecraft:sequence",functions:['
            '{type:"minecraft:set_components",components:{"minecraft:map_color":255}}]}',
            expect_result=None),
        cmd(f'{selected}.components', expect_result=1),
        # Valid counterparts: a removal's map contents are ignored, and a
        # sided map is the pot_decorations record form.
        modify('{"!minecraft:custom_name":{anything:1}}'),
        modify('{"minecraft:pot_decorations":{back:{id:"minecraft:brick"}}}'),
        cmd(f'{selected}.components."minecraft:pot_decorations"'),
        modify('{"!minecraft:pot_decorations":{}}'),
        cmd(f'{selected}.components', expect_result=1),
        *setup('/clear @s'),
    ]
