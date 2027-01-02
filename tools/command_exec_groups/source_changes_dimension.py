"""`source changes dimension`: what a function's `@s` is once the function sent that entity to another dimension."""

GROUP = 'source changes dimension'

SPACE = 'source_left'
X, Y, Z = 8800, 250, 8224
THERE = 'execute in the_nether run'
# (name, entity, NBT)
ENTITIES = [
    ('cow', 'cow', 'NoAI:1b,Silent:1b,PersistenceRequired:1b'),
    ('marker', 'marker', ''),
    ('stand', 'armor_stand', 'NoGravity:1b'),
    ('item', 'item', 'NoGravity:1b,Item:{id:"minecraft:stick"}'),
    ('boat', 'oak_boat', 'NoGravity:1b'),
    ('display', 'block_display', ''),
    ('tnt', 'tnt', 'NoGravity:1b,fuse:2000'),
    ('falling', 'falling_block', 'NoGravity:1b,Time:1,BlockState:{Name:"minecraft:sand"}'),
    ('zombie', 'zombie', 'NoAI:1b,Silent:1b,PersistenceRequired:1b,equipment:{head:{id:"minecraft:iron_helmet"}}'),
    ('pet', 'wolf', 'NoAI:1b,Owner:[I;1,2,3,4]'),
]
FLAGS = '{type:"minecraft:entity_properties",entity:"this",predicate:{"minecraft:flags":{%s:true}}}'
LIVING = ('cow', 'armor_stand', 'zombie', 'wolf')
# Asked only of these: Horizon answers them differently for any other entity, one that did not leave included.
LIVING_ASKS = ('baby', 'is_baby', 'hurt', 'health', 'health_lost', 'healed', 'small', 'scale', 'scaled', 'scale_listed', 'scale_bare',
               'scale_set', 'scale_changed', 'scale_saved')
# What runs as the entity after it left. Each result goes to a score of its own.
AFTER = {
    'set': f'scoreboard players set @s {SPACE} 7',
    'add': f'scoreboard players add @s {SPACE} 2',
    'get': f'scoreboard players get @s {SPACE}',
    'join': f'team join {SPACE} @s',
    'here': 'execute if entity @s',
    'typed': 'execute if entity @s[type=!player]',
    'scored': f'execute if entity @s[scores={{{SPACE}=9}}]',
    'teamed': f'execute if entity @s[team={SPACE}]',
    'tagged': f'execute if entity @s[tag={SPACE}]',
    'untagged': f'execute if entity @s[tag=!{SPACE}]',
    'nbt': f'execute if entity @s[nbt={{Tags:["{SPACE}"]}}]',
    'named': 'execute if entity @s[name=Gone]',
    'near': f'execute if entity @s[x={X + 8},y={Y},z={Z + 8},distance=..3]',
    'far': f'execute if entity @s[x={X + 8},y={Y},z={Z + 8},distance=20..]',
    'pos_y': 'data get entity @s Pos[1]',
    'as': 'execute as @s if entity @s',
    'at': 'execute at @s if block ~ ~-1 ~ stone',
    'again': f'{THERE} tp @s 9 120 9',
    'tag': f'tag @s add {SPACE}_late',
    'late': f'execute if entity @s[tag={SPACE}_late]',
    'live': f'execute if entity @e[tag={SPACE}]',
    'live_late': f'execute if entity @e[tag={SPACE}_late]',
    'merge': 'data merge entity @s {CustomName:"New"}',
    'renamed': 'execute if entity @s[name=New]',
    'turn': 'rotate @s 90 0',
    'turned': 'execute if entity @s[y_rotation=89..91]',
    'tilt': 'data merge entity @s {Rotation:[0f,120f]}',
    'tilted': 'execute if entity @s[x_rotation=90]',
    'seen': 'execute if predicate {type:"minecraft:entity_properties",entity:"this",predicate:{"minecraft:components":{"minecraft:custom_name":"New"}}}',
    'unname': 'data remove entity @s CustomName',
    'cow': 'execute if entity @s[name=Cow]',
    'stick': 'execute if entity @s[name=Stick]',
    'sand': 'execute if entity @s[name="Falling Sand"]',
    'baby': 'data merge entity @s {Age:-24000}',
    'is_baby': f'execute if predicate {FLAGS % "is_baby"}',
    'fire': 'data merge entity @s {Fire:200s}',
    'on_fire': f'execute if predicate {FLAGS % "is_on_fire"}',
    'max_health': 'attribute @s max_health get',
    'armor': 'attribute @s armor get 10',
    'base_set': 'attribute @s max_health base set 14',
    'base': 'attribute @s max_health base get',
    'modify': f'attribute @s max_health modifier add {SPACE}:more 6 add_value',
    'twice': f'attribute @s max_health modifier add {SPACE}:more 6 add_value',
    'modified': 'attribute @s max_health get',
    'modifier': f'attribute @s max_health modifier value get {SPACE}:more',
    'saved': 'execute if entity @s[nbt={attributes:[{id:"minecraft:max_health",base:14d}]}]',
    'kept': 'data merge entity @s {Glowing:1b}',
    'after_load': 'attribute @s max_health get',
    'unmodify': f'attribute @s max_health modifier remove {SPACE}:more',
    'base_reset': 'attribute @s max_health base reset',
    'reset': 'attribute @s max_health get',
    'toughness_set': 'attribute @s armor_toughness base set 3',
    'toughness': 'attribute @s armor_toughness get',
    'hurt': 'data merge entity @s {Health:5f}',
    'health': 'data get entity @s Health',
    'health_lost': 'data remove entity @s Health',
    'healed': 'data get entity @s Health',
    'motion_lost': 'data remove entity @s Motion',
    'motion': 'data get entity @s Motion[0]',
    'air_lost': 'data remove entity @s Air',
    'air': 'data get entity @s Air',
    'fast': 'data merge entity @s {Motion:[11d,0d,0d]}',
    'slowed': 'execute if entity @s[nbt={Motion:[0d,0d,0d]}]',
    'pos_lost': 'data remove entity @s Pos',
    'pos_zero': 'data get entity @s Pos[1]',
    'at_zero': 'execute at @s positioned ~ ~ ~ if entity @s[x=0,y=0,z=0,distance=..1]',
    'whole': "data merge entity @s {Pos:[0d,100d,0d],NoGravity:1b}",
    'tall': 'execute if entity @s[x=0,y=101.5,z=0,dx=0,dy=0,dz=0]',
    'shrink': 'data merge entity @s {Small:1b}',
    'small': f'execute if predicate {FLAGS % "is_baby"}',
    'short': 'execute unless entity @s[x=0,y=101.5,z=0,dx=0,dy=0,dz=0]',
    'eyes': 'execute at @s anchored eyes positioned ^ ^ ^ if entity @s[distance=..1]',
    'other_item': 'data merge entity @s {Item:{id:"minecraft:diamond"}}',
    'diamond': 'execute if entity @s[name=Diamond]',
    'no_stick': 'execute unless entity @s[name=Stick]',
    'other_block': 'data merge entity @s {BlockState:"minecraft:gravel"}',
    'gravel': 'execute if entity @s[name="Falling Gravel"]',
    'bad_block': 'data merge entity @s {BlockState:"minecraft:no_such_block"}',
    'sand_again': 'execute if entity @s[name="Falling Sand"]',
    'spread': f'{THERE} spreadplayers 8 8 1 4 false @s',
    'riders': 'execute on passengers if entity @s',
    'clear': f'tag @s remove {SPACE}_late',
    'cleared': f'execute unless entity @s[tag={SPACE}_late]',
    'leave': 'team leave @s',
    'rejoin': f'team join {SPACE} @s',
    'scale': 'data merge entity @s {attributes:[{id:"scale",base:2d}]}',
    'scaled': 'attribute @s scale get 10',
    'scale_listed': 'execute if data entity @s attributes[{id:"minecraft:scale",base:2d}]',
    'scale_bare': 'execute if data entity @s attributes[{id:"scale"}]',
    'scale_set': 'attribute @s scale base set 3',
    'scale_changed': 'data merge entity @s {Glowing:0b}',
    'scale_saved': 'execute if data entity @s attributes[{id:"minecraft:scale",base:3d}]',
    'kill': 'kill @s',
    'alive': f'execute if entity @e[tag={SPACE}]',
}


def functions():
    stored = ''.join(f'execute store result score #{name} {SPACE} run {command}\n' for name, command in AFTER.items())
    return {f'{SPACE}:leave': f'{THERE} tp @s 8 100 8\n{stored}',
            f'{SPACE}:stay': stored,
            # The first of the two sources sends both away, so the second starts after it left.
            f'{SPACE}:both': f'{THERE} tp @e[tag={SPACE}] 8 100 8\nscoreboard players add @s {SPACE} 1\n'}


def cases(cmd, setup):
    """`Entity.teleportCrossDimension` makes a new entity with the old one's UUID, and the command source keeps the
    old one: `@s` still names it, its scores and team are the new one's, and what it changes on the entity is lost."""
    chunk = [[(X >> 4) + dx, (Z >> 4) + dz] for dx in range(-2, 3) for dz in range(-2, 3)]
    ops = [cmd(f'/forceload add {X} {Z}', False), {'op': 'wait_chunks', 'chunks': chunk},
           cmd(f'/fill {X} {Y - 1} {Z} {X + 15} {Y - 1} {Z + 15} stone', expect_result=256)]
    ops += setup(f'/scoreboard objectives add {SPACE} dummy', f'/team add {SPACE}',
                 f'/{THERE} forceload add 8 8', f'/{THERE} fill 0 99 0 15 110 15 air', f'/{THERE} fill 0 98 0 15 98 15 stone',
                 f'/{THERE} tp @s 8.5 100 8.5')
    ops += [{'op': 'wait_chunks', 'chunks': [[0, 0]]}, {'op': 'settle'},  # the Nether then ticks what arrives there
            *setup(f'/execute in overworld run tp @s {X + 8}.5 {Y} {Z + 13}.5'),
            {'op': 'wait_chunks', 'chunks': chunk}, {'op': 'settle'}]
    n = 0

    def scene(kinds, call, asks):
        nonlocal n
        found, uuids = [], []
        for dx, (_, kind, nbt) in enumerate(kinds):
            n += 1
            tag = f'UUID:[I;{0x50c1ef},0,0,{n}],CustomName:"Gone",Tags:["{SPACE}"]' + (f',{nbt}' if nbt else '')
            uuids.append(f'{0x50c1ef:08x}-0000-0000-0000-{n:012x}')
            found.append(cmd(f'/summon {kind} {X + 8 + dx}.5 {Y} {Z + 8}.5 {{{tag}}}', expect_result=1))
        found += [{'op': 'tick', 'n': 1}, cmd(f'/execute as @e[tag={SPACE}] at @s run function {SPACE}:{call}')]
        found += [cmd(f'/scoreboard players get #{ask} {SPACE}') for ask in asks
                  if ask not in LIVING_ASKS or kinds[0][1] in LIVING]
        found += [cmd(f'/{THERE} scoreboard players get {uuid} {SPACE}') for uuid in uuids]
        found += [cmd(f'/team list {SPACE}'), cmd(f'/execute if entity @e[team={SPACE}]'),
                  cmd(f'/execute if entity @e[tag={SPACE}]'), cmd(f'/{THERE} execute if entity @e[tag={SPACE},distance=0..]')]
        found += [cmd(f'/{THERE} data get entity @e[tag={SPACE},limit=1] Pos[{axis}]') for axis in range(3)]
        found += setup('/kill @e[type=!player]', f'/team empty {SPACE}', f'/scoreboard players reset * {SPACE}')
        return found + [{'op': 'tick', 'n': 2}]

    for entity in ENTITIES:
        for call in ('leave', 'stay'):
            ops += scene([entity], call, AFTER)
        ops += scene([entity, entity], 'both', ())
    return ops + setup(f'/scoreboard objectives remove {SPACE}', f'/team remove {SPACE}', f'/{THERE} forceload remove 8 8',
                       f'/{THERE} fill 0 98 0 15 98 15 air', f'/fill {X} {Y - 1} {Z} {X + 15} {Y - 1} {Z + 15} air',
                       f'/forceload remove {X} {Z}')
