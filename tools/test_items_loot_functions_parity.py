#!/usr/bin/env python3
"""The items loot engine's shared functions against vanilla 26.4.1 (#27684).

`/loot` and block drops use the items engine, which leaves the functions it has no
version of to the world's. Each case is one loot table with one entry and a list of
functions, on a random sequence of its own. `/loot replace block` rolls it into a chest
and `data get` reports the whole block entity. The block cases replace a wool's own
table, break it and read the dropped item. The tool cases mine one wool with each tool:
its table has a pool per `match_tool` predicate, so the chest shows which ones hold. A black
wool does the same for the component predicates, each of which vanilla must pass and fail. The mob
cases roll `/loot ... kill` for a mob whose table copies its components or saved data, and an
explosion breaks armor stands with such a table. Every record is compared whole, with no
masks. `test_loot_functions_parity` holds the same functions in the world's engine.
"""
import sys

try:
    from . import test_command_exec_parity as driver
    from . import test_loot_functions_parity as shared
except ImportError:
    import test_command_exec_parity as driver
    import test_loot_functions_parity as shared

fn, count, when, has, item, lore, data, ench = (
    shared.fn, shared.count, shared.when, shared.has, shared.item,
    shared.lore, shared.data, shared.ench)
DISCARD, DRAWS = shared.DISCARD, shared.DRAWS

# What the items engine leaves to the world's, and the functions around them in a case.
SHARED = {'discard', 'filtered', 'sequence', 'set_item', 'furnace_smelt', 'set_custom_data',
          'set_custom_model_data', 'set_enchantments', 'set_lore', 'toggle_tooltips', 'set_instrument',
          'set_ominous_bottle_amplifier', 'set_stew_effect', 'set_banner_pattern', 'set_book_cover',
          'set_writable_book_pages', 'set_written_book_pages', 'exploration_map', 'set_count', 'set_damage'}


def kinds(value):
    """Every function type in a `modifier`."""
    if isinstance(value, list):
        return {kind for entry in value for kind in kinds(entry)}
    if not isinstance(value, dict):
        return set()
    nested = (value.get(key) for key in ('functions', 'on_pass', 'on_fail', 'modifier'))
    return {value['type'].removeprefix('minecraft:')}.union(*map(kinds, nested))


VILLAGE = fn('exploration_map', destination='#minecraft:village', decoration='minecraft:red_x')
NOWHERE = fn('exploration_map', destination='#parity:lf_nowhere')
MAP_ONLY = when(on_fail=DISCARD, predicates=has(map_id={}))
PAGES = fn('set_writable_book_pages', pages=['one', 'two'], mode='append')
WRITTEN = fn('set_written_book_pages', pages=[{'text': 'one'}, {'text': 'two'}], mode='append')
LAYERS = [{'pattern': 'minecraft:creeper', 'color': 'black'}, {'pattern': 'minecraft:border', 'color': 'red'}]
RANDOM_HALF = {'type': 'minecraft:random_chance', 'chance': 0.5}

CASES = [case for case in shared.CASES if kinds(case[2]) <= SHARED] + [
    ('discard', 'diamond', [DISCARD]),
    ('sequence', 'diamond', [fn('sequence', functions=[count(3), lore('append', 'a')]), DRAWS]),
    ('sequence condition', 'diamond', [fn('sequence', functions=[DRAWS], condition=RANDOM_HALF), DRAWS]),
    ('smelt', 'beef', [count(3), fn('furnace_smelt')]),
    ('smelt nothing', 'diamond', [count(3), fn('furnace_smelt')]),
    ('item keeps lore', 'diamond', [lore('append', 'a'), item('stick')]),
    ('custom model data', 'diamond', [
        fn('set_custom_model_data', floats={'values': [1.5], 'mode': 'append'},
           strings={'values': ['a'], 'mode': 'append'}, flags={'values': [True], 'mode': 'append'})]),
    ('model colours', 'stick', [
        shared.patch(custom_model_data={'colors': [255], 'strings': ['ruby']}),
        fn('set_custom_model_data', colors={'mode': 'append', 'values': [
            [1, 0, 0], [0, 1, 0], [0.2, 0.4, 0.6], [0.5, 0, 1], 65280]})]),
    ('enchant', 'diamond_sword', [ench('sharpness', 3), DRAWS]),
    ('enchantment addition wraps', 'diamond_sword', [
        ench('sharpness', 1), fn('set_enchantments', add=True, enchantments={'minecraft:sharpness': 2147483647})]),
    ('enchant a book', 'book', [ench('sharpness', 3)]),
    ('tooltips', 'diamond_sword', [
        ench('sharpness', 1), fn('toggle_tooltips', toggles={'minecraft:enchantments': False})]),
    ('instrument', 'goat_horn', [fn('set_instrument', options='#minecraft:regular_goat_horns'), DRAWS]),
    ('ominous', 'ominous_bottle', [
        fn('set_ominous_bottle_amplifier', amplifier={'type': 'minecraft:uniform', 'min': 0, 'max': 4}), DRAWS]),
    ('stew', 'suspicious_stew', [shared.STEW, DRAWS]),
    ('banner', 'white_banner', [fn('set_banner_pattern', patterns=LAYERS, append=False)]),
    ('book cover', 'written_book', [fn('set_book_cover', title='T', author='A', generation=1), WRITTEN]),
    ('filtered book', 'written_book', [
        shared.patch(written_book_content={'title': 'Old', 'author': 'Ada', 'pages': ['one'], 'resolved': True}),
        fn('set_book_cover', title={'raw': 'Rude', 'filtered': 'Nice'}),
        fn('set_written_book_pages', mode='append', pages=[{'raw': 'two', 'filtered': '2'}])]),
    ('book pages', 'writable_book', [PAGES, PAGES]),
    # `data get` lists components in hash order: `lore` would share `map_id`'s slot, and
    # `item_name` `map_decorations`'s, in an order that changes between Java runs.
    ('map found', 'map', [VILLAGE, fn('set_name', name='M'), MAP_ONLY]),
    ('map found, data after', 'map', [VILLAGE, data('{a:1b}'), fn('set_name', name='M')]),
    ('map not found', 'map', [NOWHERE, lore('append', 'a')]),
    ('map not found, filtered', 'map', [NOWHERE, MAP_ONLY]),
    ('map, then another item', 'map', [VILLAGE, item('stick')]),
    ('map not found, list', 'map', [NOWHERE, when(on_fail=[DISCARD], predicates=has(map_id={}))]),
    ('map not found, sequence', 'map', [
        NOWHERE, when(on_fail=fn('sequence', functions=[DISCARD]), predicates=has(map_id={}))]),
    ('map not found, reference', 'map', [NOWHERE, when(on_fail='parity:lf_drop', predicates=has(map_id={}))]),
    ('maps in a box', 'shulker_box', [fn('set_contents', component='minecraft:container', entries=[
        {'type': 'minecraft:item', 'name': 'minecraft:map', 'modifier': modifier}
        for modifier in ([VILLAGE, MAP_ONLY], [NOWHERE, MAP_ONLY], [NOWHERE])])]),
    ('reference with a condition', 'diamond', [when(items='minecraft:diamond', on_pass='parity:lf_maybe'), DRAWS]),
    ('tag', 'diamond', '#parity:lf_all'),
    ('long flight', 'firework_rocket', [fn('set_fireworks', flight_duration=200), lore('append', 'a')]),
    ('trimmed armour', 'iron_chestplate', [shared.TRIM, lore('append', 'a')]),
    ('mixed potion', 'potion', [shared.patch(potion_contents={
        'potion': 'minecraft:swiftness', 'custom_color': 255,
        'custom_effects': [{'id': 'minecraft:speed', 'duration': 20, 'amplifier': 1}]}), lore('append', 'a')]),
    ('loaded crossbow', 'crossbow', [
        shared.patch(charged_projectiles=[{'id': 'minecraft:arrow'}]), lore('append', 'a')]),
    ('sherds', 'decorated_pot', [shared.patch(pot_decorations={
        'back': {'id': 'minecraft:brick'}, 'front': {'id': 'minecraft:arms_up_pottery_sherd'}}), lore('append', 'a')]),
    ('food', 'diamond', [shared.patch(consumable={'consume_seconds': 3.5}), lore('append', 'a')]),
    ('totem', 'diamond', [shared.patch(death_protection={}), lore('append', 'a')]),
    ('stored levels', 'enchanted_book', [
        shared.patch(stored_enchantments={'minecraft:sharpness': 2}), lore('append', 'a')]),
    ('dyed and named', 'leather_boots', [
        shared.patch(dyed_color=255, custom_name={'text': 'N', 'color': 'red'}, repair_cost=3), lore('append', 'a')]),
    ('potion on empty', 'potion', [
        shared.patch(potion_contents={'potion': 'healing', 'custom_color': 255}),
        shared.EMPTY, shared.SWIFT, shared.ONE]),
    ('random potion on empty', 'potion', [
        shared.patch(potion_contents={'custom_color': 255}), shared.EMPTY,
        fn('set_random_potion', options=['minecraft:swiftness']), shared.ONE]),
]
BLOCKS = [
    ('white', 'diamond', [lore('append', 'a')]),
    ('orange', 'diamond_sword', [ench('sharpness', 3)]),
    ('magenta', 'diamond', [data('{a:1b}'), when(on_pass=count(5), items='diamond')]),
    ('light_blue', 'diamond', [when(on_fail=DISCARD, items='minecraft:stick')]),
    ('yellow', 'raw_iron', [count(2), fn('furnace_smelt')]),
    ('lime', 'diamond', '#parity:lf_all'),
    ('pink', 'diamond', [fn('sequence', functions=[lore('append', 'a'), DRAWS]), DRAWS]),
    ('gray', 'map', [VILLAGE, MAP_ONLY]),
    ('light_gray', 'map', [NOWHERE, MAP_ONLY]),
    # Only the first set contains the broken block. A missing restriction and
    # an empty list have opposite meanings in BlockPredicate.matchesState.
    ('cyan', 'stick', [
        fn('set_count', count=2, condition=fn('match_block', blocks=['stone', 'cyan_wool'])),
        fn('set_count', count=3, condition=fn('match_block', blocks=['minecraft:stone', 'minecraft:dirt'])),
        fn('set_count', count=4, condition=fn('match_block', blocks=[])),
    ]),
]
def enchanted(**entry):
    return {'predicates': {'minecraft:enchantments': [entry]}}


# Each `match_tool` predicate and the item its pool drops.
PREDICATES = {
    'stone': {},
    'dirt': {'items': 'iron_axe'},
    'sand': {'items': ['minecraft:shears', 'minecraft:iron_axe']},
    'gravel': {'items': ['minecraft:shears']},
    'clay': {'items': '#minecraft:axes'},
    'coal': {'count': 1},
    'flint': {'count': {'min': 2.0}},
    'stick': enchanted(),
    'bone': enchanted(levels={'min': 3}),
    'string': enchanted(levels=2),
    'feather': enchanted(enchantments='sharpness'),
    'leather': enchanted(enchantments=['minecraft:unbreaking', 'sharpness'], levels={'max': 2}),
    'paper': enchanted(enchantments='#minecraft:exclusive_set/damage', levels={'min': 2, 'max': 3}),
    'brick': {'components': {'minecraft:custom_name': 'Keep'}},
    'sugar': {'components': {'custom_name': 'Other'}},
    'wheat': {'components': {'minecraft:max_damage': 250}},
    'egg': {'components': {'minecraft:lore': ['x']}},
    # An optional field written as `null` is absent.
    'potato': {'count': {'min': 2, 'max': None}},
    'beef': enchanted(levels={'min': 3, 'max': None}),
    'slime_ball': {'items': 'minecraft:iron_axe', **enchanted(enchantments='minecraft:sharpness')},
}
TOOLS = ['stick', 'shears', 'iron_axe', 'iron_axe[custom_name="Keep"]', 'iron_axe[custom_name="Other"]',
         'iron_axe[enchantments={sharpness:3}]', 'iron_axe[enchantments={smite:2}]',
         'iron_axe[enchantments={unbreaking:2,sharpness:1},custom_name="Keep"]', 'iron_axe[lore=["x"]]',
         'enchanted_book[stored_enchantments={sharpness:3}]', 'mainhand']


def has_stick(count):
    return {'items': {'contains': [{'items': 'minecraft:stick', 'count': count}]}}


# The other `predicates` of `match_tool` (#29030), and the item each one's pool drops.
COMPONENT_PREDICATES = {
    'stone': {'damage': {'durability': {'max': 50}}},
    'dirt': {'damage': {'damage': {'min': 100}}},
    'sand': {'damage': {}},
    'gravel': {'stored_enchantments': [{}]},
    'clay': {'stored_enchantments': [{'enchantments': '#minecraft:exclusive_set/damage', 'levels': {'min': 3}}]},
    'coal': {'potion_contents': {'potions': 'minecraft:healing'}},
    'flint': {'potion_contents': {'effects': {'contains': [{'minecraft:speed': {'amplifier': 1}}]}}},
    'stick': {'trim': {}},
    'bone': {'trim': {'material': '#parity:lf_metal', 'pattern': 'coast'}},
    'string': {'container': has_stick(2)},
    'feather': {'bundle_contents': has_stick(2)},
    'leather': {'firework_explosion': {'shape': 'star', 'has_trail': True}},
    'paper': {'fireworks': {'flight_duration': {'min': 3}}},
    'brick': {'writable_book_content': {'pages': {'contains': ['one']}}},
    'sugar': {'written_book_content': {'author': 'Ada', 'generation': 1}},
    'wheat': {'attribute_modifiers': {'modifiers': {'contains': [{'attribute': '#parity:lf_attack'}]}}},
    'egg': {'jukebox_playable': {'song': '#parity:lf_songs'}},
    'slime_ball': {'villager/variant': 'minecraft:desert'},
    # A component without a predicate of its own: the stack has it.
    'emerald': {'max_damage': {}},
    'quartz': {'unbreakable': {}},
    'diamond': {'custom_data': '{a:1}', 'damage': {'damage': 100}},
    'apple': {'enchantments': [{'enchantments': 'minecraft:sharpness', 'levels': {'min': 3.0}}]},
    'bread': {'enchantments': []},
    # A nested number keeps the smallest type that holds it.
    'melon_slice': {'container': {'items': {'contains': [{'predicates': {'minecraft:custom_data': {'h': 1}}}]}}},
    'cod': {'damage': {'durability': {'max': 50}, 'damage': None}},
    'carrot': {'bundle_contents': {'items': {'contains': [{'count': 3.0}]}}},
}
COMPONENT_TOOLS = [
    'stick', 'iron_axe', 'iron_axe[damage=100]', 'iron_axe[damage=220]', 'iron_axe[!damage]',
    'iron_axe[damage=100,custom_data={a:1}]', 'iron_axe[custom_data={a:1}]', 'iron_axe[enchantments={sharpness:3}]',
    'enchanted_book', 'enchanted_book[stored_enchantments={sharpness:3}]',
    'enchanted_book[stored_enchantments={mending:1}]', 'enchanted_book[enchantments={sharpness:3}]',
    'potion[potion_contents="healing"]', 'potion[potion_contents="strong_swiftness"]',
    'potion[potion_contents={custom_effects:[{id:"speed",amplifier:1,duration:20}]}]',
    'iron_chestplate[trim={material:"gold",pattern:"coast"}]', 'iron_chestplate[trim={material:"iron",pattern:"coast"}]',
    'chest[container=[{slot:3,item:{id:"stick",count:2}}]]', 'chest[container=[{slot:3,item:{id:"stick",count:3}}]]',
    'bundle[bundle_contents=[{id:"stick",count:2}]]', 'bundle[bundle_contents=[{id:"stick",count:3}]]',
    'firework_star[firework_explosion={shape:"star",has_trail:true}]', 'firework_star[firework_explosion={shape:"star"}]',
    'firework_rocket', 'firework_rocket[fireworks={flight_duration:3}]', 'firework_rocket[fireworks={flight_duration:200}]',
    'writable_book[writable_book_content={pages:["one"]}]', 'writable_book[writable_book_content={pages:["two"]}]',
    'written_book[written_book_content={title:"T",author:"Ada",generation:1}]',
    'written_book[written_book_content={title:"T",author:"Ada"}]',
    'music_disc_13', 'music_disc_cat', 'villager_spawn_egg[villager/variant="desert"]',
    'villager_spawn_egg[villager/variant="plains"]', 'iron_axe[unbreakable={}]',
    'iron_axe[enchantments={sharpness:2}]', 'iron_axe[!enchantments]',
    'chest[container=[{slot:0,item:{id:"stick",components:{custom_data:{h:1b}}}}]]',
    'chest[container=[{slot:0,item:{id:"stick",components:{custom_data:{h:1}}}}]]']
# What a killed mob drops, and what its table copies from the mob.
MOB_DROPS = {
    'chicken': ('egg', {'include': ['chicken/variant', 'minecraft:custom_data']}),
    'sheep': ('stick', {'include': ['sheep/color']}),
    'frog': ('stick', {'include': ['frog/variant']}),
    'villager': ('stick', {'include': ['villager/variant']}),
    'zombie': ('stick', {'exclude': ['custom_data']}),
    'armor_stand': ('stick', {}),
}
MOBS = [
    ('chicken', 'variant:"minecraft:cold",data:{boss:1}'),
    # An egg has this variant already, and this chicken has no data.
    ('chicken', 'variant:"minecraft:temperate"'),
    ('sheep', 'Color:14b'),
    ('frog', 'variant:"minecraft:warm"'),
    ('villager', 'VillagerData:{type:"minecraft:desert",profession:"minecraft:none",level:1}'),
    ('zombie', 'CustomName:"Bob"'),
    ('cow', 'data:{number:1,values:[2,3]}'),
]
PACK_FILES = {
    **shared.PACK_FILES,
    'item_modifier/lf_drop.json': DISCARD,
    'item_modifier/lf_maybe.json': {**count(3), 'condition': RANDOM_HALF},
    'tags/worldgen/structure/lf_nowhere.json': {'values': []},
}


def table(kind, name, functions, sequence):
    return {'type': f'minecraft:{kind}', 'random_sequence': sequence, 'pools': [{'rolls': 1, 'entries': [
        {'type': 'minecraft:item', 'name': f'minecraft:{name}', 'modifier': functions}]}]}


def loot_tables():
    tables = {f'parity:lf_{i}': table('chest', name, functions, f'parity:lf_{i}')
              for i, (_, name, functions) in enumerate(CASES)}
    for color, name, functions in BLOCKS:
        tables[f'minecraft:blocks/{color}_wool'] = table('block', name, functions, f'parity:{color}')
    # APPEND's [] creates one child in an empty list. An index at the end
    # never grows a list, even when getOrCreate just created its parent.
    tables['minecraft:blocks/dropper'] = table('block', 'stick', [
        data('{empty:[],full:[[7]],each:[{},{}],last:[{},{}]}'),
        fn('copy_custom_data', source={'type': 'minecraft:context', 'target': 'block_entity'},
           ops=[{'source': 'x', 'target': path, 'op': 'append'} for path in (
               'empty[].tail[0]', 'fresh[][0]', 'missing[0]', 'full[1]', 'each[].b[0]', 'last[-1].b[0]')]),
    ], 'parity:append_targets')
    for mob, (name, listed) in MOB_DROPS.items():
        tables[f'minecraft:entities/{mob}'] = table(
            'entity', name, fn('copy_components', source='this', **listed), f'parity:{mob}')
    # One result per path match, including a list selected as a whole (#30874).
    tables['minecraft:blocks/barrel'] = table('block', 'stick', [
        data('{keep:[8]}'),
        fn('copy_custom_data', source={'type': 'minecraft:context', 'target': 'block_entity'},
           ops=[{'source': path, 'target': 'keep', 'op': 'append'}
                for path in ('x', 'Items', 'Items[]')]),
    ], 'parity:barrel')
    tables['minecraft:blocks/brown_wool'] = {'type': 'minecraft:block', 'pools': [
        {'rolls': 1, 'condition': {'type': 'minecraft:match_tool', 'predicate': predicate},
         'entries': [{'type': 'minecraft:item', 'name': f'minecraft:{drop}'}]}
        for drop, predicate in PREDICATES.items()]}
    # Half of them with bare ids, which name the same predicates.
    tables['minecraft:blocks/black_wool'] = {'type': 'minecraft:block', 'pools': [
        {'rolls': 1, 'condition': {'type': 'minecraft:match_tool', 'predicate': {'predicates': {
            (key if i % 2 else f'minecraft:{key}'): value for key, value in predicates.items()}}},
         'entries': [{'type': 'minecraft:item', 'name': f'minecraft:{drop}'}]}
        for i, (drop, predicates) in enumerate(COMPONENT_PREDICATES.items())]}
    # Both context provider forms read the live save, which omits the entity's own id (#30905).
    tables['minecraft:entities/cow'] = table('entity', 'stick', [
        data('{keep:[8]}'),
        fn('copy_custom_data', source={'type': 'minecraft:context', 'target': 'this'},
           ops=[{'source': 'data.number', 'target': 'number', 'op': 'replace'},
                {'source': 'data.values', 'target': 'values', 'op': 'replace'}]),
        fn('copy_custom_data', source='this',
           ops=[{'source': 'Health', 'target': 'health', 'op': 'replace'},
                {'source': 'id', 'target': 'id', 'op': 'replace'}]),
    ], 'parity:cow')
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
    for i, (label, _, _) in enumerate(CASES):
        # A gap on every side, so no two chests join.
        at = f'{2 * (i % 8)} {200 + 4 * (i // 128)} {2 * (i // 8 % 16)}'
        cmd(f'/setblock {at} chest', f'{label}: place', 1)
        cmd(f'/loot replace block {at} container.0 loot parity:lf_{i}', f'{label}: roll', admission=False)
        cmd(f'/data get block {at}', f'{label}: chest', admission=False)
    for i, (color, _, _) in enumerate(BLOCKS):
        x, z = 1 + 2 * (i % 7), 1 + 2 * (i // 7)
        at = f'{x} 207 {z}'
        # Not what a wild animal dropped nearby.
        drops = f'@e[type=item,x={x},y=207,z={z},distance=..3,limit=1]'
        cmd(f'/setblock {at} {color}_wool', f'{color}: place', 1)
        cmd(f'/setblock {at} air destroy', f'{color}: break', 1)
        cmd(f'/data get entity {drops} Item', f'{color}: drop', admission=False)
        cmd(f'/kill {drops}', f'{color}: clear', admission=False)
    drops = '@e[type=item,x=1,y=223,z=1,distance=..3,nbt={Item:{id:"minecraft:stick"}},limit=1]'
    cmd('/setblock 1 223 1 barrel{Items:[{Slot:0b,id:"minecraft:stone",count:2}]}', 'copy custom data: place', 1)
    cmd('/data get block 1 223 1', 'copy custom data: source', 1)
    cmd('/setblock 1 223 1 air destroy', 'copy custom data: break', 1)
    cmd(f'/data get entity {drops} Item', 'copy custom data: drop', 3)
    cmd(f'/kill {drops}', 'copy custom data: clear', 1)
    # The tool `mainhand` names: a stack, for `count`.
    cmd('/item replace entity @s weapon.mainhand with stick 3', 'tools: hold', 1)
    cmd('/setblock 14 207 14 brown_wool', 'tools: place', 1)
    for i, tool in enumerate(TOOLS):
        at = f'{1 + 2 * (i % 7)} 207 {9 + 2 * (i // 7)}'
        cmd(f'/setblock {at} chest', f'{tool}: place', 1)
        cmd(f'/loot replace block {at} container.0 27 mine 14 207 14 {tool}', f'{tool}: roll', admission=False)
        cmd(f'/data get block {at}', f'{tool}: tool', admission=False)
    cmd('/setblock 14 211 30 black_wool', 'components: place', 1)
    for i, tool in enumerate(COMPONENT_TOOLS):
        at = f'{1 + 2 * (i % 7)} 211 {1 + 2 * (i // 7)}'
        cmd(f'/setblock {at} chest', f'{tool}: place', 1)
        cmd(f'/loot replace block {at} container.0 27 mine 14 211 30 {tool}', f'{tool}: roll', admission=False)
        cmd(f'/data get block {at}', f'{tool}: components', admission=False)
    for i, (mob, nbt) in enumerate(MOBS):
        at = f'{1 + 2 * i} 215 1'
        label = f'{i} {mob}'
        cmd(f'/summon {mob} {1 + 2 * i}.5 215 5.5 {{NoAI:1b,NoGravity:1b,Tags:["lf_mob_{i}"],{nbt}}}',
            f'{label}: summon', 1)
        target = f'@e[tag=lf_mob_{i},limit=1]'
        if mob == 'cow':
            cmd(f'/data modify entity {target} data.number set value 7', f'{label}: edit', 1)
        cmd(f'/setblock {at} chest', f'{label}: place', 1)
        cmd(f'/loot replace block {at} container.0 kill {target}', f'{label}: roll', admission=False)
        cmd(f'/data get block {at}', f'{label}: chest', admission=False)
    drops = '@e[type=item,x=1,y=219,z=1,distance=..3,limit=1]'
    for i, nbt in enumerate(['CustomName:"Bob",data:{boss:1}', '']):
        label = f'{i} armor stand'
        cmd(f'/summon armor_stand 1.5 219 1.5 {{NoGravity:1b,Tags:["lf_stand"],{nbt}}}', f'{label}: summon', 1)
        cmd('/damage @e[tag=lf_stand,limit=1] 1 explosion', f'{label}: break', admission=False)
        cmd(f'/data get entity {drops} Item', f'{label}: drop', admission=False)
        cmd(f'/kill {drops}', f'{label}: clear', admission=False)
    drops = '@e[type=item,x=9,y=223,z=1,distance=..3,nbt={Item:{id:"minecraft:stick"}},limit=1]'
    cmd('/setblock 9 223 1 dropper', 'append targets: place', 1)
    cmd('/setblock 9 223 1 air destroy', 'append targets: break', 1)
    cmd(f'/data get entity {drops} Item', 'append targets: drop', 3)
    cmd(f'/kill {drops}', 'append targets: clear', 1)
    cmd('/forceload remove 0 0 15 31', 'cleanup-force', 2)
    return ops


def main():
    build = shared.work_dir('items-loot-functions-')
    ops = program()
    recorded = [op for op in ops if op['op'] == 'cmd' and op.get('record', True)]
    driver.corpus_module.groups = lambda: [('Items loot functions', ops)]
    driver.corpus_module.advancement_loot_fixtures = lambda groups: ({}, loot_tables())
    shared.install_pack_files(PACK_FILES)
    sys.argv.append('--allow-gaps')
    driver.main()
    chests = {'tool': (PREDICATES, TOOLS, []), 'components': (COMPONENT_PREDICATES, COMPONENT_TOOLS, [])}

    def dropped(side, op, text):
        tool, _, kind = op['label'].rpartition(': ')
        if side == 'Java' and kind in chests and tool in chests[kind][1]:
            predicates, _, drops = chests[kind]
            drops.append({drop for drop in predicates if f'"minecraft:{drop}"' in text.replace('\\', '')})
    shared.compare(build, recorded, dropped)
    for predicates, tools, drops in chests.values():
        assert len(drops) == len(tools)
        for drop, predicate in predicates.items():
            held = sum(drop in found for found in drops)
            # An empty predicate holds for every tool.
            assert 0 < held < len(tools) or not predicate, ('vanilla must pass and fail it', predicate, held)


if __name__ == '__main__':
    main()
