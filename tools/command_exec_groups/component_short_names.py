"""Item components whose ids leave `minecraft:` out."""

GROUP = 'component short names'

# `~` is where the namespace goes.
COMPONENTS = [
    'attribute_modifiers=[{type:"~armor",id:"~x",amount:1.0d,operation:"add_value"}]',
    'block_entity_data={id:"~chest"}',
    'blocks_attacks={block_sound:"~item.shield.block"}',
    'block_transformer="~axe"',
    'can_break={blocks:"~stone"}',
    'can_break={components:{"~damage_type":"~arrow"},predicates:{"~jukebox_playable":{song:"~cat"}}}',
    'can_place_on={blocks:["~stone","~dirt"]}',
    'cat/variant="~black"',
    'chicken/variant="~cold"',
    'consumable={sound:"~entity.generic.eat",on_consume_effects:[{type:"~apply_effects",effects:[{id:"~speed"}]},'
    '{type:"~remove_effects",effects:"~speed"}]}',
    'container=[{slot:0,item:{id:"~stick",count:1}}]',
    'damage_resistant={types:"#~is_fire"}',
    'damage_type="~arrow"',
    'death_protection={death_effects:[{type:"~play_sound",sound:"~entity.pig.death"}]}',
    'debug_stick_state={"~oak_log":"axis"}',
    'dispense_behavior="~bone_meal"',
    'entity_data={id:"~pig"}',
    'equippable={slot:"head",equip_sound:"~item.armor.equip_iron",asset_id:"~iron"}',
    'instrument="~ponder_goat_horn"',
    'item_model="~stick"',
    'jukebox_playable="~cat"',
    'kinetic_weapon={sound:"~entity.pig.death"}',
    'lock={items:"~stick"}',
    'lock={components:{"~damage_type":"~arrow"}}',
    'lock={predicates:{"~potion_contents":{potions:"~luck"}}}',
    'lock={predicates:{"~potion_contents":{effects:{contains:[{"~speed":{}}]}}}}',
    'lock={predicates:{"~trim":{material:"~iron",pattern:"~sentry"}}}',
    'lock={predicates:{"~villager/variant":"~desert"}}',
    'lock={predicates:{"~attribute_modifiers":{modifiers:{contains:[{attribute:"~armor",id:"~x"}]}}}}',
    'lodestone_tracker={target:{dimension:"~overworld",pos:[I;1,2,3]}}',
    'map_decorations={a:{type:"~player",x:0.0d,z:0.0d,rotation:0.0f}}',
    'note_block_sound="~block.bell.use"',
    'painting/variant="~kebab"',
    'piercing_weapon={sound:"~entity.pig.death"}',
    'pig/variant="~cold"',
    'potion_contents={custom_effects:[{id:"~speed",duration:100,amplifier:1}]}',
    'profile={name:"a",texture:"~foo"}',
    'provides_banner_patterns="#~pattern_item/creeper"',
    'provides_trim_material="~iron"',
    'recipes=["~stick"]',
    'repairable={items:"~stick"}',
    'sulfur_cube_content={id:"~stone"}',
    'sulfur_cube_content={id:"~stone",components:{"~item_model":"~stick"}}',
    'suspicious_stew_effects=[{id:"~speed",duration:100}]',
    'tool={rules:[{blocks:"~stone",speed:2.0f}]}',
    'tooltip_display={hidden_components:["~lore"]}',
    'tooltip_style="~foo"',
    'trim={material:"~iron",pattern:"~sentry"}',
    'use_cooldown={seconds:1.0f,cooldown_group:"~foo"}',
    'use_remainder={id:"~stick",count:1}',
    'use_remainder={id:"~stick",components:{"~item_model":"~stick"}}',
    'villager/variant="~desert"',
    'wolf/sound_variant="~cute"',
    'wolf/variant="~ashen"',
    'zombie_nautilus/variant="~warm"',
]


def cases(cmd, setup):
    """`Identifier.parse` reads the ids in a component, so each spelling is the same component and the stacks join."""
    ops = []
    for component in COMPONENTS:
        short, empty, full = (component.replace('~', namespace) for namespace in ('', ':', 'minecraft:'))
        ops += [*setup('/clear @s', *(f'/give @s stone[{spelling}] 2' for spelling in (short, empty, full))),
                cmd('/data get entity @s Inventory[0].count', expect_result=6),
                cmd('/execute if data entity @s Inventory[{components:{"minecraft:%s":%s}}]' % tuple(full.split('=', 1))),
                cmd(f'/clear @s stone[{short}] 0', expect_result=6), cmd(f'/clear @s stone[{full}] 0', expect_result=6)]
    table = ('{pools:[{rolls:1,entries:[{type:"item",name:"stone",'
             'modifier:{type:"set_components",components:{"minecraft:item_model":"stick"}}}]}]}')
    ops += [*setup('/clear @s', f'/loot give @s loot {table}', '/give @s stone[item_model="minecraft:stick"]'),
            cmd('/data get entity @s Inventory[0].count', expect_result=2)]
    return ops + setup('/clear @s')
