#!/usr/bin/env python3
"""The world loot engine's item functions against vanilla 26.4.1 (#27686).

Each case is one chest loot table with one entry and a list of functions.
`setblock` places a chest holding that table with a fixed `LootTableSeed`,
`execute if items` reads its slots, which unpacks the table, and `data get`
reports the whole block entity. `/loot` and block drops use the items engine, which
`test_items_loot_functions_parity` covers. Functions that draw random numbers are
followed by a random `set_count`, so a wrong number of draws shows. Every record
is compared whole, with no masks, and each chest must have dropped its
`LootTable` on both sides.
"""
import argparse
import hashlib
import json
import sys
import tempfile
from pathlib import Path

try:
    from . import test_command_exec_parity as driver
except ImportError:
    import test_command_exec_parity as driver


def fn(kind, **fields):
    return {'type': f'minecraft:{kind}', **fields}


def count(value):
    return fn('set_count', count=value)


def ench(name, level):
    return fn('set_enchantments', enchantments={f'minecraft:{name}': level})


def lore(mode, *lines, **fields):
    return fn('set_lore', lore=list(lines), mode=mode, **fields)


def data(tag):
    return fn('set_custom_data', tag=tag)


def item(name):
    return fn('set_item', item=f'minecraft:{name}')


def when(on_pass=None, on_fail=None, **item_filter):
    branches = {key: value for key, value in (('on_pass', on_pass), ('on_fail', on_fail)) if value}
    return fn('filtered', item_filter=item_filter, **branches)


def has(**predicates):
    return {f'minecraft:{key}': value for key, value in predicates.items()}


def patch(**components):
    return fn('set_components', components={f'minecraft:{key}': value for key, value in components.items()})


def without(component):
    return fn('set_components', components={f'!minecraft:{component}': {}})


DISCARD = fn('discard')
EMPTY = count(0)
ONE = count(1)
# After a function that draws: the count moves with the number of draws before it.
DRAWS = count({'type': 'minecraft:uniform', 'min': 2, 'max': 20})
TWICE = count(2)
STEW = fn('set_stew_effect', effects=[{'type': 'minecraft:speed', 'duration': 5}])
HORN = fn('set_instrument', options='minecraft:sing_goat_horn')
DAMAGED = fn('set_damage', damage=0.5)
SWIFT = fn('set_potion', id='minecraft:swiftness')
ATTACK = {'id': 'example:x', 'attribute': 'minecraft:attack_damage', 'amount': 3,
          'operation': 'add_value', 'slot': ['mainhand', 'offhand']}
REACH = {'type': 'attack_damage', 'id': 'example:x', 'amount': 0.1, 'operation': 'add_value'}
BEE = {'entity_data': {'id': 'bee'}, 'ticks_in_hive': 1, 'min_ticks_in_hive': 2}
SIGN = {'messages': ['a', '', '', '']}
INNER = patch(container=[{'slot': 0, 'item': {'id': 'diamond_pickaxe', 'components': {'damage': 5}}}])
BRANCH = dict(on_pass=count(2), on_fail=count(7))

TRIM = fn('set_components',
          components={'minecraft:trim': {'material': 'minecraft:gold', 'pattern': 'minecraft:coast'}})
BUNDLE = fn('set_components',
            components={'minecraft:bundle_contents': [{'id': 'minecraft:stick', 'count': 2}]})


def holds_sticks(n):
    return has(bundle_contents={'items': {'contains': [{'items': 'minecraft:stick', 'count': n}]}})


def exact(label, **component):
    [(key, (have, want))] = component.items()
    return (f'exact {label}', 'diamond',
            [patch(**{key: have}), when(components={f'minecraft:{key}': want}, **BRANCH), without(key)])


CASES = [
    # Filters.
    ('damage filter, on_fail discard', 'diamond_sword',
     [when(on_fail=DISCARD, predicates=has(damage={'damage': {'min': 1}}))]),
    ('damage filter, on_pass discard', 'diamond_sword',
     [when(on_pass=DISCARD, predicates=has(damage={'damage': {'min': 1}}))]),
    ('component filter, on_fail discard', 'diamond',
     [when(on_fail=DISCARD, components={'minecraft:max_stack_size': 5})]),
    ('bare filter item', 'diamond', [when(on_pass=count(5), items='diamond')]),
    ('filter item on empty', 'diamond', [EMPTY, when(items='minecraft:diamond', **BRANCH)]),
    ('filter air on empty', 'diamond', [EMPTY, when(items='minecraft:air', **BRANCH)]),
    ('filter count on empty', 'diamond', [count(-3), when(count=0, **BRANCH)]),
    ('durability filter', 'diamond_sword',
     [DAMAGED, when(on_pass=TWICE, predicates=has(damage={'durability': {'max': 800}}))]),
    ('damage filter on a stick', 'stick', [when(on_pass=TWICE, predicates=has(damage={}))]),
    ('default component filter', 'diamond',
     [when(on_pass=TWICE, components={'minecraft:max_stack_size': 64})]),
    ('lore component filter', 'diamond',
     [lore('replace_all', 'a'), when(on_pass=TWICE, components={'minecraft:lore': [{'text': 'a'}]})]),
    ('presence filter', 'diamond_sword', [when(on_pass=TWICE, predicates=has(max_damage={}))]),
    ('absence filter', 'stick', [when(on_pass=TWICE, predicates=has(max_damage={}))]),
    ('potion filter', 'potion',
     [fn('set_potion', id='minecraft:swiftness'),
      when(on_pass=TWICE, predicates=has(potion_contents={'potions': 'minecraft:swiftness'}))]),
    ('stored enchantment filter', 'book',
     [ench('mending', 1),
      when(on_pass=TWICE, predicates=has(stored_enchantments=[{'enchantments': 'minecraft:mending'}]))]),
    ('enchantment filter on a book', 'book',
     [ench('mending', 1),
      when(on_pass=TWICE, predicates=has(enchantments=[{'enchantments': 'minecraft:mending'}]))]),
    ('bundle filter that passes', 'bundle', [BUNDLE, when(on_fail=DISCARD, predicates=holds_sticks(2))]),
    ('bundle filter that fails', 'bundle', [BUNDLE, when(on_fail=DISCARD, predicates=holds_sticks(3))]),
    ('potion effect filter', 'potion',
     [fn('set_potion', id='minecraft:swiftness'),
      when(on_fail=DISCARD, predicates=has(potion_contents={'effects': {'contains': [{'minecraft:speed': {}}]}}))]),
    ('exact enchantments, bare id', 'diamond_sword',
     [ench('sharpness', 3), when(on_fail=DISCARD, components={'minecraft:enchantments': {'sharpness': 3}})]),
    ('exact potion, short form', 'potion',
     [fn('set_potion', id='minecraft:swiftness'),
      when(on_fail=DISCARD, components={'minecraft:potion_contents': 'swiftness'})]),
    ('exact stew, default duration', 'suspicious_stew',
     [fn('set_stew_effect', effects=[{'type': 'minecraft:night_vision', 'duration': 8}]),
      when(on_fail=DISCARD, components={'minecraft:suspicious_stew_effects': [{'id': 'night_vision'}]})]),
    ('exact instrument, bare id', 'goat_horn',
     [HORN, when(on_fail=DISCARD, components={'minecraft:instrument': 'sing_goat_horn'})]),
    ('exact bundle, short template', 'bundle',
     [fn('set_components', components={'minecraft:bundle_contents': [{'id': 'minecraft:stick', 'count': 1}]}),
      when(on_fail=DISCARD, components={'minecraft:bundle_contents': [{'id': 'stick'}]})]),
    ('exact trim, bare ids', 'iron_helmet',
     [TRIM, when(on_fail=DISCARD, components={'minecraft:trim': {'material': 'gold', 'pattern': 'coast'}})]),
    ('trim filter by tag', 'iron_helmet',
     [TRIM, when(on_fail=DISCARD, predicates=has(trim={'material': '#parity:lf_metal'}))]),
    ('filter count as a decimal', 'diamond', [count(3), when(on_fail=DISCARD, count=3.0)]),
    ('filter minimum as a decimal', 'diamond', [count(3), when(on_fail=DISCARD, count={'min': 4.0})]),
    ('exact custom data', 'stick',
     [data('{a:1}'), when(on_fail=DISCARD, components={'minecraft:custom_data': '{a:1}'})]),
    ('exact custom data, other type', 'stick',
     [data('{a:1}'), when(on_fail=DISCARD, components={'minecraft:custom_data': {'a': 1}})]),
    # Custom data.
    ('custom data types', 'diamond', [data('{a:1,b:1L,c:[I;1]}')]),
    ('custom data empty tag', 'diamond', [data('{}')]),
    ('data removed by empty merge', 'diamond',
     [fn('set_components', components={'minecraft:custom_data': {}}), data('{}')]),
    # Empty stacks.
    ('discard, set_item, set_count', 'diamond', [DISCARD, item('stick'), count(3)]),
    ('set_count 0, set_item, set_count', 'diamond', [EMPTY, item('stick'), count(3)]),
    ('discard, set_count', 'diamond', [DISCARD, count(3)]),
    ('enchantments on empty book', 'book', [EMPTY, ench('sharpness', 3), ONE]),
    ('enchantments on empty sword', 'diamond_sword', [EMPTY, ench('sharpness', 3), ONE]),
    ('lore on empty', 'diamond', [EMPTY, lore('append', 'x'), ONE]),
    ('custom data on empty', 'diamond', [EMPTY, data('{a:1}'), ONE]),
    ('name on empty', 'diamond', [EMPTY, fn('set_name', name='x'), ONE]),
    ('lore, empty, append', 'diamond', [lore('replace_all', 'a'), EMPTY, lore('append', 'b'), ONE]),
    ('data, empty, more data', 'diamond', [data('{a:1}'), EMPTY, data('{b:1}'), ONE]),
    ('damage on empty sword', 'diamond_sword', [EMPTY, DAMAGED, ONE]),
    ('smelt on empty', 'iron_ore', [EMPTY, fn('furnace_smelt'), ONE]),
    ('stew on empty', 'suspicious_stew', [EMPTY, STEW, DRAWS]),
    ('instrument on empty', 'goat_horn', [EMPTY, HORN, DRAWS]),
    ('levels on empty book', 'book', [EMPTY, fn('enchant_with_levels', levels=30), DRAWS]),
    ('randomly on empty book', 'book', [EMPTY, fn('enchant_randomly', options='minecraft:sharpness'), DRAWS]),
    ('randomly on empty sword', 'diamond_sword',
     [EMPTY, fn('enchant_randomly', options='minecraft:mending'), DRAWS]),
    # Lore limit.
    ('lore 256 then append', 'diamond', [lore('replace_all', *['a'] * 256), lore('append', 'ZZ')]),
    ('lore insert past 256', 'diamond',
     [lore('replace_all', *['a'] * 200), lore('insert', *['ZZ'] * 100, offset=0)]),
    # Identifiers without a namespace.
    ('bare set_item', 'diamond', [fn('set_item', item='emerald')]),
    ('bare stew effect', 'suspicious_stew',
     [fn('set_stew_effect', effects=[{'type': 'saturation', 'duration': 5}]), DRAWS]),
    ('bare enchantment', 'diamond_sword', [fn('set_enchantments', enchantments={'sharpness': 3})]),
    ('bare instrument', 'goat_horn', [fn('set_instrument', options='ponder_goat_horn'), DRAWS]),
    # The enchantment component follows the item.
    ('lore then set_item', 'diamond', [lore('replace_all', 'a'), item('stick')]),
    ('enchantments, book, enchantments', 'diamond_sword',
     [ench('sharpness', 3), item('enchanted_book'), ench('mending', 1)]),
    ('enchantments, sword, enchantments', 'book',
     [ench('sharpness', 3), item('diamond_sword'), ench('mending', 1)]),
    ('components then enchantments', 'diamond_sword',
     [fn('set_components', components={'minecraft:enchantments': {'minecraft:sharpness': 1}}),
      ench('mending', 1)]),
    ('enchantments removed then set', 'diamond_sword',
     [fn('set_components', components={'!minecraft:enchantments': {}}), ench('mending', 1)]),
    ('enchantments on enchanted book', 'enchanted_book',
     [fn('set_components', components={'minecraft:stored_enchantments': {'minecraft:mending': 1}}),
      ench('sharpness', 2)]),
    ('enchantments removed, given, set twice', 'diamond_sword',
     [fn('set_components', components={'!enchantments': {}}),
      fn('set_components', components={'enchantments': {'sharpness': 1}}), ench('mending', 1), ench('unbreaking', 1)]),
    ('enchantments left out', 'book', [fn('set_enchantments')]),
    ('randomly over a higher level', 'diamond_sword',
     [ench('sharpness', 200), fn('enchant_randomly', options='minecraft:sharpness'), DRAWS]),
    ('levels over a higher level', 'diamond_sword',
     [ench('sharpness', 200), fn('enchant_with_levels', levels=30, options='minecraft:sharpness'), DRAWS]),
    # A book enchanted by either is a new stack; `set_enchantments` transmutes it.
    ('randomly on three books', 'book',
     [count(3), lore('replace_all', 'a'), fn('enchant_randomly', options='minecraft:sharpness')]),
    ('levels on three books', 'book',
     [count(3), lore('replace_all', 'a'), fn('enchant_with_levels', levels=30, options='minecraft:sharpness')]),
    ('enchantments on three books', 'book', [count(3), lore('replace_all', 'a'), ench('sharpness', 2)]),
    # A value equal to the item's default is no patch.
    ('empty lore', 'diamond', [lore('replace_all')]),
    ('removed default instrument', 'goat_horn',
     [fn('set_components', components={'!minecraft:instrument': {}}),
      fn('set_instrument', options='minecraft:ponder_goat_horn')]),
    ('attributes unchanged', 'diamond_sword', [fn('set_attributes', modifiers=[], replace=False)]),
    ('default flight', 'firework_rocket', [fn('set_fireworks', flight_duration=1)]),
    ('no contents', 'shulker_box',
     [fn('set_contents', component='minecraft:container', entries=[{'type': 'minecraft:empty'}])]),
    ('no banner layers', 'white_banner', [fn('set_banner_pattern', patterns=[], append=False)]),
    ('damage back to none', 'diamond_pickaxe', [patch(damage=1000), fn('set_damage', damage=1.0)]),
    # A function reads the item's own value and replaces an earlier patch or removal.
    ('explosions on a rocket', 'firework_rocket',
     [fn('set_fireworks', explosions={'values': [{'shape': 'star', 'colors': [255]}], 'mode': 'append'})]),
    ('attributes after removal', 'diamond_sword',
     [without('attribute_modifiers'), fn('set_attributes', modifiers=[ATTACK]), DRAWS]),
    ('attributes added after removal', 'diamond_sword',
     [without('attribute_modifiers'), fn('set_attributes', modifiers=[ATTACK], replace=False), DRAWS]),
    ('fireworks after removal', 'firework_rocket', [without('fireworks'), fn('set_fireworks', flight_duration=2)]),
    ('explosion after removal', 'firework_star',
     [without('firework_explosion'), fn('set_firework_explosion', shape='star')]),
    ('potion after patch', 'potion',
     [patch(potion_contents={'potion': 'minecraft:healing', 'custom_color': 5}), SWIFT]),
    ('potion after short patch', 'potion', [patch(potion_contents='minecraft:healing'), SWIFT]),
    ('potion after removal', 'potion', [without('potion_contents'), SWIFT]),
    ('random potion after removal', 'potion',
     [without('potion_contents'), fn('set_random_potion', options='minecraft:swiftness'), DRAWS]),
    ('damage after patch', 'diamond_pickaxe', [patch(damage=100), DAMAGED]),
    ('damage added after patch', 'diamond_pickaxe', [patch(damage=1000), fn('set_damage', damage=0.5, add=True)]),
    ('damage on patched maximum', 'diamond_pickaxe', [patch(max_damage=100000), DAMAGED]),
    ('damage on unbreakable', 'diamond_pickaxe', [patch(unbreakable={}), DAMAGED]),
    ('damage on a saddle', 'saddle', [patch(max_damage=100000, damage=0), DAMAGED]),
    ('amplifier after patch', 'ominous_bottle',
     [patch(ominous_bottle_amplifier=3), fn('set_ominous_bottle_amplifier', amplifier=1)]),
    ('stew after patch', 'suspicious_stew',
     [patch(suspicious_stew_effects=[{'id': 'minecraft:speed', 'duration': 60}]), STEW, DRAWS]),
    ('name after removal', 'diamond', [without('custom_name'), fn('set_name', name='hi')]),
    ('dyes after removal', 'leather_helmet', [without('dyed_color'), fn('set_random_dyes', number_of_dyes=2)]),
    ('contents after removal', 'shulker_box',
     [without('container'), fn('set_contents', component='minecraft:container',
                               entries=[{'type': 'minecraft:item', 'name': 'minecraft:stick'}])]),
    ('banner layers after removal', 'white_banner',
     [without('banner_patterns'),
      fn('set_banner_pattern', patterns=[{'pattern': 'minecraft:cross', 'color': 'red'}], append=True)]),
    ('tooltips after removal', 'diamond',
     [without('tooltip_display'), fn('toggle_tooltips', toggles={'minecraft:lore': False})]),
    ('model data after removal', 'diamond',
     [without('custom_model_data'),
      fn('set_custom_model_data', floats={'values': [1.0], 'mode': 'replace_all'})]),
    ('loot table after removal', 'chest',
     [without('container_loot'), fn('set_loot_table', loot_table_id='minecraft:chests/simple_dungeon', seed=4)]),
    ('pages after removal', 'written_book',
     [without('written_book_content'), fn('set_written_book_pages', pages=['a'], mode='replace_all')]),
    ('writable pages after removal', 'writable_book',
     [without('writable_book_content'), fn('set_writable_book_pages', pages=['a'], mode='replace_all')]),
    ('repaired saddle', 'saddle', [patch(max_damage=100000, damage=50), fn('set_damage', damage=1.0)]),
    ('damage then default patch', 'diamond_pickaxe', [DAMAGED, patch(damage=0)]),
    ('patch equal to the default', 'diamond', [patch(max_stack_size=64)]),
    ('trail and twinkle', 'firework_star', [fn('set_firework_explosion', trail=True, twinkle=True)]),
    ('amplifier too high', 'ominous_bottle', [fn('set_ominous_bottle_amplifier', amplifier=9)]),
    ('amplifier 0 on a diamond', 'diamond', [fn('set_ominous_bottle_amplifier', amplifier=0)]),
    ('tooltips by bare id', 'diamond',
     [fn('toggle_tooltips', toggles={'minecraft:lore': False, 'minecraft:trim': False}),
      fn('toggle_tooltips', toggles={'lore': True, 'trim': False})]),
    # A removal takes an earlier value away.
    ('bundle then removal', 'bundle', [BUNDLE, without('bundle_contents')]),
    ('enchantments then removal', 'diamond_sword', [ench('sharpness', 3), without('enchantments')]),
    ('name then removal', 'diamond', [fn('set_name', name='hi'), without('custom_name')]),
    ('data then removal', 'diamond', [data('{a:1}'), without('custom_data')]),
    ('lore then removal', 'diamond', [lore('replace_all', 'a'), without('lore')]),
    ('damage then removal', 'diamond_pickaxe', [DAMAGED, without('damage')]),
    ('potion then removal', 'potion', [SWIFT, without('potion_contents')]),
    ('stew then removal', 'suspicious_stew', [STEW, without('suspicious_stew_effects')]),
    ('amplifier then removal', 'ominous_bottle',
     [fn('set_ominous_bottle_amplifier', amplifier=2), without('ominous_bottle_amplifier')]),
    # Container contents.
    ('bare ids in a container', 'shulker_box', [INNER, fn('modify_contents', component='container', modifier=DAMAGED)]),
    ('filter bare ids in a container', 'shulker_box',
     [INNER, when(on_pass=without('container'), predicates=has(container={'items': {'contains': [
         {'items': 'minecraft:diamond_pickaxe', 'predicates': has(damage={'damage': 5})}]}}))]),
    ('enchanted book in a box', 'shulker_box',
     [fn('set_contents', component='minecraft:container', entries=[{
         'type': 'minecraft:item', 'name': 'minecraft:diamond_sword',
         'modifier': [ench('sharpness', 3), item('enchanted_book'), ench('mending', 1)]}]),
      fn('modify_contents', component='minecraft:container', modifier=ench('unbreaking', 1))]),
    # More empty stacks.
    ('dyes on empty', 'leather_helmet', [EMPTY, fn('set_random_dyes', number_of_dyes=2)]),
    ('map on empty', 'map', [EMPTY, fn('exploration_map', destination='#minecraft:on_treasure_maps'), ONE]),
    ('random levels on empty', 'diamond_sword',
     [EMPTY, fn('set_enchantments', enchantments={
         'minecraft:sharpness': {'type': 'minecraft:uniform', 'min': 1, 'max': 5}}), DRAWS]),
    # Tags and bare ids in filters.
    ('trim pattern tag', 'iron_helmet',
     [TRIM, when(predicates=has(trim={'pattern': '#parity:lf_coast'}), **BRANCH)]),
    ('song tag', 'music_disc_13',
     [when(predicates=has(jukebox_playable={'song': '#parity:lf_songs'}), **BRANCH)]),
    ('attribute tag', 'diamond_sword',
     [when(predicates=has(attribute_modifiers={'modifiers': {'contains': [
         {'attribute': '#parity:lf_attack'}]}}), **BRANCH)]),
    ('exact bare sound', 'diamond', [when(components={'minecraft:break_sound': 'entity.item.break'}, **BRANCH)]),
    ('exact bare tooltip', 'diamond',
     [fn('toggle_tooltips', toggles={'minecraft:lore': False}),
      when(components={'minecraft:tooltip_display': {'hidden_components': ['lore']}}, **BRANCH)]),
    # Function references.
    ('single function object', 'diamond', [fn('sequence', functions=count(6))]),
    ('single function name', 'diamond', [fn('sequence', functions='parity:lf_four')]),
    ('functions as a tag', 'diamond', [fn('sequence', functions='#parity:lf_all')]),
    ('modifier as a tag', 'diamond', '#parity:lf_all'),
    ('list holding a reference', 'diamond', ['parity:lf_four']),
    # Exact filters: an id has the default namespace, other text is as written.
    exact('model strings', custom_model_data=[{'strings': ['a']}, {'strings': ['minecraft:a']}]),
    exact('entity tags', entity_data=[{'id': 'pig', 'Tags': ['a']}, {'id': 'pig', 'Tags': ['minecraft:a']}]),
    exact('bare entity id', entity_data=[{'id': 'pig', 'Tags': ['a']}, {'id': 'minecraft:pig', 'Tags': ['a']}]),
    exact('potion name', potion_contents=[{'custom_name': 'a'}, {'custom_name': 'minecraft:a'}]),
    exact('bare potion', potion_contents=[{'potion': 'healing'}, {'potion': 'minecraft:healing'}]),
    exact('inner name', bundle_contents=[[{'id': 'stick', 'components': {'custom_name': 'a'}}],
                                         [{'id': 'stick', 'components': {'custom_name': 'minecraft:a'}}]]),
    exact('inner data', bundle_contents=[[{'id': 'stick', 'components': {'custom_data': {'k': 'a'}}}],
                                         [{'id': 'stick', 'components': {'custom_data': {'k': 'minecraft:a'}}}]]),
    exact('inner bare ids', bundle_contents=[[{'id': 'stick', 'components': {'item_model': 'a'}}],
                                             [{'id': 'minecraft:stick', 'components': {'item_model': 'minecraft:a'}}]]),
    exact('hidden components', tooltip_display=[{'hidden_components': ['lore', 'trim']},
                                                {'hidden_components': ['minecraft:trim', 'lore']}]),
    exact('long seeds', container_loot=[{'loot_table': 'a', 'seed': 9007199254740993},
                                        {'loot_table': 'a', 'seed': 9007199254740992}]),
    # The fields a codec fills in, and a flight duration above 127.
    ('exact high flight', 'firework_rocket',
     [fn('set_fireworks', flight_duration=200), when(components={'fireworks': {'flight_duration': 200}}, **BRANCH)]),
    ('exact star flags', 'firework_star',
     [fn('set_firework_explosion', shape='star'),
      when(components={'firework_explosion': {'shape': 'star', 'has_trail': False}}, **BRANCH)]),
    ('exact star in a rocket', 'firework_rocket',
     [fn('set_fireworks', explosions={'values': [{'shape': 'star', 'colors': [255]}], 'mode': 'replace_all'}),
      when(components={'fireworks': {'flight_duration': 1, 'explosions': [
          {'shape': 'star', 'colors': [255], 'fade_colors': [], 'has_twinkle': False}]}}, **BRANCH)]),
    # `PatchedDataComponentMap.fromPatch`: another item, or a saved one, drops redundant patches.
    ('stack size a new item has', 'diamond', [patch(max_stack_size=16), item('ender_pearl')]),
    ('rarity a new item has', 'diamond', [patch(rarity='rare'), item('beacon')]),
    ('removal a new item lacks', 'diamond_sword', [without('max_damage'), item('diamond')]),
    ('default item name', 'diamond',
     [fn('set_name', name={'translate': 'item.minecraft.diamond'}, target='item_name')]),
    ('inner redundant patches', 'shulker_box',
     [patch(container=[{'slot': 0, 'item': {'id': 'diamond', 'components': {'max_stack_size': 64, '!damage': {}}}}]),
      fn('modify_contents', component='container', modifier=ench('unbreaking', 1))]),
    ('inner damage to 0 and back', 'shulker_box',
     [patch(container=[{'slot': 0, 'item': {'id': 'saddle', 'components': {
         'max_damage': 100000, 'damage': 50000}}}]),
      fn('modify_contents', component='container', modifier=[fn('set_damage', damage=1.0)]),
      fn('modify_contents', component='container', modifier=DAMAGED)]),
    ('inner empty stew effects', 'shulker_box',
     [patch(container=[{'slot': 0, 'item': {'id': 'diamond', 'components': {'suspicious_stew_effects': []}}}]),
      fn('modify_contents', component='container', modifier=ench('unbreaking', 1))]),
    # Exact filters compare decoded values (#30531): a float has 32 bits, a double 64.
    ('exact model float', 'diamond',
     [fn('set_custom_model_data', floats={'values': [0.1], 'mode': 'replace_all'}),
      when(components={'custom_model_data': {'floats': [0.1]}}, **BRANCH), without('custom_model_data')]),
    ('exact other model float', 'diamond',
     [fn('set_custom_model_data', floats={'values': [0.1], 'mode': 'replace_all'}),
      when(components={'custom_model_data': {'floats': [0.1001]}}, **BRANCH), without('custom_model_data')]),
    exact('close floats', custom_model_data=[{'floats': [0.1]}, {'floats': [0.10000000149]}]),
    exact('close doubles', attribute_modifiers=[[REACH | {'amount': 0.5}], [REACH | {'amount': 0.5000000001}]]),
    exact('attribute defaults', attribute_modifiers=[[REACH], [REACH | {'slot': 'any', 'display': {'type': 'default'}}]]),
    exact('model colours', custom_model_data=[{'colors': [[1, 0, 0]]}, {'colors': [-65536]}]),
    # A default that is written out is no difference, and another value is one.
    exact('shown tooltip', tooltip_display=[{}, {'hide_tooltip': False}]),
    exact('tooltip defaults', tooltip_display=[
        {'hidden_components': ['lore']}, {'hidden_components': ['lore'], 'hide_tooltip': False, 'split_lines': True}]),
    exact('no hidden components', tooltip_display=[{'hidden_components': []}, {}]),
    exact('hidden tooltip', tooltip_display=[{}, {'hide_tooltip': True}]),
    exact('no model flags', custom_model_data=[{'strings': ['a']}, {
        'strings': ['a'], 'flags': [], 'floats': [], 'colors': []}]),
    exact('model flags', custom_model_data=[{'strings': ['a']}, {'strings': ['a'], 'flags': [False]}]),
    exact('no potion effects', potion_contents=[{'potion': 'healing'}, {'potion': 'healing', 'custom_effects': []}]),
    exact('potion effect defaults', potion_contents=[{'custom_effects': [{'id': 'speed'}]}, {'custom_effects': [
        {'id': 'speed', 'amplifier': 0, 'duration': 0, 'ambient': False, 'show_particles': True, 'show_icon': True}]}]),
    exact('potion effect icon', potion_contents=[
        {'custom_effects': [{'id': 'speed', 'show_particles': False}]},
        {'custom_effects': [{'id': 'speed', 'show_particles': False, 'show_icon': True}]}]),
    exact('use effects', use_effects=[{}, {'can_sprint': False, 'interact_vibrations': True, 'speed_multiplier': 0.2}]),
    exact('consumable', consumable=[{}, {
        'consume_seconds': 1.6, 'animation': 'eat', 'has_consume_particles': True, 'on_consume_effects': []}]),
    exact('consume effects', consumable=[
        {'on_consume_effects': [{'type': 'apply_effects', 'effects': [{'id': 'speed'}]}, {'type': 'teleport_randomly'}]},
        {'on_consume_effects': [
            {'type': 'apply_effects', 'effects': [{'id': 'speed', 'duration': 0}], 'probability': 1.0},
            {'type': 'teleport_randomly', 'diameter': 16.0, 'directional_particles': True}]}]),
    exact('inner empty patch', bundle_contents=[[{'id': 'stick'}], [{'id': 'stick', 'components': {}}]]),
    exact('inner pot side', pot_decorations=[
        {'back': {'id': 'brick'}}, {'back': {'id': 'minecraft:brick', 'count': 1, 'components': {}}}]),
    exact('profile defaults', profile=[{'name': 'a'}, {'name': 'a', 'properties': []}]),
    exact('sound range', break_sound=[{'sound_id': 'a', 'range': 0.1}, {'sound_id': 'a', 'range': 0.10000000149}]),
    exact('attribute text', attribute_modifiers=[
        [REACH | {'display': {'type': 'override', 'value': value}}] for value in ('x', 'minecraft:x')]),
    exact('attribute bare ids', attribute_modifiers=[
        [REACH | {'id': 'x'}], [REACH | {'id': 'minecraft:x', 'type': 'minecraft:attack_damage'}]]),
    exact('big model floats', custom_model_data=[{'floats': [16777216]}, {'floats': [16777217]}]),
    exact('bee data', bees=[[BEE | {'entity_data': {'id': 'bee', 'k': 1}}], [BEE | {'entity_data': {'id': 'bee', 'k': 1000}}]]),
    exact('bee ids', bees=[[BEE], [BEE | {'entity_data': {'id': 'minecraft:bee'}}]]),
    exact('decoration turn', map_decorations=[
        {'a': {'type': 'red_x', 'x': 0, 'z': 0, 'rotation': turn}} for turn in (0.1, 0.10000000149)]),
    exact('decoration place', map_decorations=[
        {'a': {'type': 'red_x', 'x': place, 'z': 0, 'rotation': 0}} for place in (0.1, 0.10000000149)]),
    exact('pot side as an id', pot_decorations=[{'back': 'brick'}, {'back': 'minecraft:brick'}]),
    exact('pot side as a record', pot_decorations=[{'back': 'brick'}, {'back': {'id': 'brick'}}]),
    exact('bundled id', bundle_contents=[['stick'], [{'id': 'stick'}]]),
    exact('cube content', sulfur_cube_content=['stone', 'minecraft:stone']),
    exact('profile name', profile=['a', {'name': 'a'}]),
    exact('sign defaults', sign_text_front=[SIGN, SIGN | {
        'filtered_messages': SIGN['messages'], 'color': 'black', 'has_glowing_text': False}]),
    exact('filtered sign', sign_text_front=[SIGN, SIGN | {'filtered_messages': ['b', '', '', '']}]),
    exact('blocks attacks', blocks_attacks=[{}, {
        'block_delay_seconds': 0, 'disable_cooldown_scale': 1,
        'damage_reductions': [{'base': 0, 'factor': 1}], 'item_damage': {'threshold': 1, 'base': 0, 'factor': 1}}]),
    exact('kinetic weapon', kinetic_weapon=[{'damage_conditions': {'max_duration_ticks': 5}}, {
        'contact_cooldown_ticks': 10, 'delay_ticks': 0, 'forward_movement': 0, 'damage_multiplier': 1,
        'damage_conditions': {'max_duration_ticks': 5, 'min_speed': 0, 'min_relative_speed': 0}}]),
    exact('equippable', equippable=[{'slot': 'head'}, {
        'slot': 'head', 'dispensable': True, 'swappable': True, 'damage_on_hurt': True,
        'equip_on_interact': False, 'can_be_sheared': False}]),
    exact('tool', tool=[{'rules': []}, {
        'rules': [], 'default_mining_speed': 1, 'damage_per_block': 1, 'can_destroy_blocks_in_creative': True}]),
    exact('piercing weapon', piercing_weapon=[{}, {'deals_knockback': True, 'dismounts': False}]),
    exact('death protection', death_protection=[{}, {'death_effects': []}]),
    exact('food', food=[{'nutrition': 1, 'saturation': 0.1}, {
        'nutrition': 1, 'saturation': 0.10000000149, 'can_always_eat': False}]),
    exact('compass', lodestone_tracker=[{}, {'tracked': True}]),
    exact('swing', attack_animation=[{}, {'type': 'whack', 'duration': 6}]),
    exact('blank book', writable_book_content=[{}, {'pages': []}]),
    exact('written book', written_book_content=[{'title': 'a', 'author': 'b'}, {
        'title': 'a', 'author': 'b', 'generation': 0, 'pages': [], 'resolved': False}]),
    exact('loot seed', container_loot=[{'loot_table': 'a'}, {'loot_table': 'a', 'seed': 0}]),
    exact('attack range', attack_range=[{}, {'min_reach': 0.0, 'max_reach': 3.0, 'hitbox_margin': 0.3}]),
    exact('weapon', weapon=[{}, {'item_damage_per_attack': 1, 'disable_blocking_for_seconds': 0.0}]),
    # A whole number loses its decimals, and is not rounded like a float.
    *(exact(f'{name} {whole}', **{name: [fields | {key: whole}, fields | {key: 3.99999999}]})
      for name, key, fields in (
          ('food', 'nutrition', {'saturation': 1}), ('tool', 'damage_per_block', {'rules': []}),
          ('weapon', 'item_damage_per_attack', {}), ('kinetic_weapon', 'delay_ticks', {}),
          ('kinetic_weapon', 'contact_cooldown_ticks', {}))
      for whole in (3, 4)),
    *(exact(f'condition ticks {whole}', kinetic_weapon=[
        {'damage_conditions': {'max_duration_ticks': ticks}} for ticks in (whole, 3.99999999)]) for whole in (3, 4)),
    *(exact(f'consume effect ticks {whole}', consumable=[{'on_consume_effects': [
        {'type': 'apply_effects', 'effects': [{'id': 'speed', 'duration': ticks}]}]} for ticks in (whole, 3.99999999)])
      for whole in (3, 4)),
    # `ItemStack.getComponents` of an empty stack is empty, so the old contents are gone.
    ('potion on empty', 'potion', [
        patch(potion_contents={'potion': 'healing', 'custom_color': 255, 'custom_name': 'a'}), EMPTY, SWIFT, ONE]),
    ('potion on a coloured one', 'potion', [patch(potion_contents={'custom_color': 255}), SWIFT]),
    ('random potion on empty', 'potion', [
        patch(potion_contents={'custom_color': 255}), EMPTY,
        fn('set_random_potion', options=['minecraft:swiftness']), ONE]),
]

# A pool's condition, then a random count. A chest gives no tool, so level 0 counts.
CONDITIONS = [
    (f'table_bonus {chances}', {'type': 'minecraft:table_bonus', 'enchantment': 'minecraft:fortune', 'chances': chances})
    for chances in ([1.0, 0.0], [0.0, 1.0], [0.5], [0.9, 0.1, 0.1])]

PACK_FILES = {
    'item_modifier/lf_four.json': count(4),
    'tags/item_modifier/lf_all.json': {'values': ['parity:lf_four']},
    'tags/trim_material/lf_metal.json': {'values': ['minecraft:gold']},
    'tags/trim_pattern/lf_coast.json': {'values': ['minecraft:coast']},
    'tags/jukebox_song/lf_songs.json': {'values': ['minecraft:13']},
    'tags/attribute/lf_attack.json': {'values': ['minecraft:attack_damage']},
}


def loot_tables():
    tables = {f'parity:lf_{i}': {'type': 'minecraft:chest', 'pools': [{'rolls': 1, 'entries': [
        {'type': 'minecraft:item', 'name': f'minecraft:{name}', 'modifier': functions}]}]}
        for i, (_, name, functions) in enumerate(CASES)}
    for i, (_, condition) in enumerate(CONDITIONS, len(CASES)):
        stick = [{'type': 'minecraft:item', 'name': 'minecraft:stick', 'modifier': [
            count({'type': 'minecraft:uniform', 'min': 1, 'max': 64})]}]
        tables[f'parity:lf_{i}'] = {'type': 'minecraft:generic', 'pools': [
            {'rolls': 1, 'condition': condition, 'entries': stick}, {'rolls': 1, 'entries': stick}]}
    return tables


def program():
    ops = []

    def cmd(text, label, result=None, admission=True):
        op = dict(op='cmd', cmd=text, label=label, admission=admission)
        if result is not None:
            op['expect_result'] = result
        ops.append(op)

    cmd('/tick freeze', 'freeze')
    cmd('/gamerule spawn_mobs false', 'no-spawns')
    cmd('/gamerule random_tick_speed 0', 'no-random-ticks')
    cmd('/forceload add 0 0 15 31', 'forceload', 2)
    ops.append(dict(op='settle', required_chunks=[[0, 0], [0, 1]]))
    cmd('/fill 0 199 0 15 199 31 stone', 'floor', 512)
    cmd('/fill 0 203 0 15 203 31 stone', 'second-floor', 512)
    cmd('/tp @s 15.5 200 15.5 0 0', 'owner-position', 1)
    for i, (label, *_) in enumerate(CASES + CONDITIONS):
        # A gap on every side, so no two chests join.
        at = f'{2 * (i % 8)} {200 + 4 * (i // 128)} {2 * (i // 8 % 16)}'
        cmd(f'/setblock {at} chest{{LootTable:"parity:lf_{i}",LootTableSeed:1L}}', f'{label}: place', 1)
        cmd(f'/execute if items block {at} container.* *', f'{label}: unpack', admission=False)
        cmd(f'/data get block {at}', f'{label}: chest', admission=False)
    cmd('/forceload remove 0 0 15 31', 'cleanup-force', 2)
    return ops


def work_dir(prefix):
    """The driver's `--work-dir`, a new one with `prefix` unless the caller gave one."""
    parser = argparse.ArgumentParser(add_help=False, allow_abbrev=False)
    parser.add_argument('--work-dir', type=Path)
    build = parser.parse_known_args()[0].work_dir
    if build is None:
        driver.lab.LOCAL.mkdir(exist_ok=True)
        build = Path(tempfile.mkdtemp(prefix=prefix, dir=driver.lab.LOCAL)) / 'run'
        sys.argv += ['--work-dir', str(build)]
    return build.resolve()


def main():
    build = work_dir('loot-functions-')
    ops = program()
    recorded = [op for op in ops if op['op'] == 'cmd' and op.get('record', True)]
    tables = loot_tables()
    driver.corpus_module.groups = lambda: [('World loot item functions', ops)]
    driver.corpus_module.advancement_loot_fixtures = lambda groups: ({}, dict(tables))
    install_pack_files(PACK_FILES)
    sys.argv.append('--allow-gaps')
    driver.main()
    compare(build, recorded, unpacked)


def unpacked(side, op, text):
    if op['label'].endswith(': chest'):
        assert 'Items' in text and 'LootTable' not in text, (side, 'chest not unpacked', op['label'], text)


def install_pack_files(files):
    """The driver writes no item modifiers or their tags."""
    install = driver.install_datapack_fixtures

    def with_files(world, *args, **kwargs):
        install(world, *args, **kwargs)
        for relative, value in files.items():
            target = world / 'datapacks/command-selector-fixture/data/parity' / relative
            target.parent.mkdir(parents=True, exist_ok=True)
            target.write_text(json.dumps(value), encoding='utf-8')
    driver.install_datapack_fixtures = with_files


def compare(build, recorded, check=lambda side, op, text: None):
    java = [json.loads(s) for s in (build / 'vanilla.jsonl').read_bytes().splitlines()]
    sides = [('Java', java)]
    if '--reference-only' not in sys.argv:
        native = [json.loads(s) for s in (build / 'rust.jsonl').read_bytes().splitlines()]
        sides.append(('Horizon', native))
    for side, rows in sides:
        assert len(recorded) == len(rows), side
        for op, row in zip(recorded, rows):
            check(side, op, json.dumps(row['messages']))
    for op, row in zip(recorded, java):
        if 'expect_result' in op:
            assert row.get('results') == [[True, op['expect_result']]], ('Java fixture', op, row)
    if '--reference-only' in sys.argv:
        return
    residuals = [dict(label=op['label'], expected=a, actual=b)
                 for op, a, b in zip(recorded, java, native) if a != b]
    report = dict(records=len(recorded), passed=len(recorded) - len(residuals), residuals=residuals,
                  reference_sha256=hashlib.sha256((build / 'vanilla.jsonl').read_bytes()).hexdigest())
    (build / 'strict-report.json').write_text(json.dumps(report, indent=2) + '\n')
    for residual in residuals[:20]:
        print(json.dumps(residual)[:600])
    print(f'Strict records: {report["passed"]}/{report["records"]}')
    if residuals:
        raise SystemExit(1)


if __name__ == '__main__':
    main()
