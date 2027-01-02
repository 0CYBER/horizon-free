"""`uuid in another dimension`: a command that names an entity by UUID finds it in every loaded level."""

GROUP = 'uuid in another dimension'

SPACE = 'uuid_afar'
X, Y, Z = 8800, 250, 8224
THERE = 'execute in the_nether run'
# (entity, NBT, the commands only this kind takes)
ENTITIES = [
    ('cow', 'NoAI:1b,Silent:1b,NoGravity:1b', (
        'effect give {u} glowing 10', 'attribute {u} max_health base set 14', 'damage {u} 3', 'data get entity {u} Health',
        'item replace entity {u} armor.head with stone', 'execute if items entity {u} armor.head stone',
        'item modify entity {u} armor.head {{function:"minecraft:set_count",count:2}}', 'data get entity {u} equipment.head',
        'item replace entity @s weapon.offhand from entity {u} armor.head', 'data get entity {u} active_effects[0].id',
        'effect clear {u} glowing', 'effect give {u} speed', 'effect clear {u}', 'enchant {u} sharpness',
        'item replace entity {u} weapon with diamond_sword', 'enchant {u} sharpness 2', 'data get entity {u} equipment.mainhand',
        'swing {u}', 'loot give @s kill {u}',
        'rotate {u} 90 0', 'data get entity {u} Rotation[0]', 'rotate {u} facing 0 200 0', 'data get entity {u} Rotation[0]',
        'rotate {u} facing entity {u} eyes', 'damage {u} 1 mob_attack by {u}', 'damage @s 1 mob_attack by {u}',
        'execute in the_nether run summon oak_boat 8 200 8 {{UUID:[I;5292528,0,0,99],NoGravity:1b}}',
        'ride {u} mount 0050c1f0-0000-0000-0000-000000000063', 'ride {u} mount 0050c1f0-0000-0000-0000-000000000063',
        'execute on vehicle run say hi', 'execute as {u} on vehicle run say hi', 'ride {u} dismount',
        'kill 0050c1f0-0000-0000-0000-000000000063',
        'summon oak_boat ~ ~ ~ {{UUID:[I;5292528,0,0,100],NoGravity:1b}}',
        'execute in the_nether run ride @s mount 0050c1f0-0000-0000-0000-000000000064',
        'execute on vehicle run say hi', 'execute in the_nether run ride @s dismount', 'execute on vehicle run say hi',
        'kill 0050c1f0-0000-0000-0000-000000000064')),
    ('armor_stand', 'NoGravity:1b', (
        'item replace entity {u} weapon.mainhand with stick', 'effect give {u} speed', 'effect clear {u}',
        'enchant {u} sharpness', 'swing {u}')),
    ('marker', '', ()),
    ('item', 'NoGravity:1b,Item:{id:"minecraft:stick"}', ()),
    ('oak_boat', 'NoGravity:1b', ()),
    ('chest_minecart', 'NoGravity:1b', ('item replace entity {u} container.0 with stick',)),
    ('arrow', 'NoGravity:1b', ()),
    ('block_display', '', ()),
    ('tnt', 'NoGravity:1b,fuse:2000', ()),
    ('mannequin', 'NoGravity:1b,profile:{name:"Afar"}', ()),
    ('falling_block', 'NoGravity:1b,Time:1,BlockState:{Name:"minecraft:sand"}', ()),
]
EVERY = (
    'data get entity {u} Pos[1]',
    'execute if entity {u}',
    'execute as {u} if entity @s',
    f'execute as {{u}} run tag @s add {SPACE}_as',
    f'tag {{u}} add {SPACE}_tag',
    'tag {u} list',
    f'execute at {{u}} if entity @e[tag={SPACE},distance=..1]',
    'execute positioned as {u} if block ~ ~-1 ~ stone',
    'execute store result entity {u} PortalCooldown int 1 run data get entity {u} Pos[0]',
    'data merge entity {u} {{Glowing:1b}}',
    'data modify entity {u} CustomName set value "Afar"',
    'data get entity {u} CustomName',
    'data remove entity {u} CustomName',
    f'scoreboard players set {{u}} {SPACE} 3',
    f'execute as {{u}} run scoreboard players add @s {SPACE} 2',
    f'scoreboard players get @e[tag={SPACE},limit=1] {SPACE}',
    'scoreboard players list {u}',
    f'execute as {{u}} if score @s {SPACE} matches 5',
    f'execute as {{u}} if predicate {{{{type:"entity_scores",entity:"this",scores:{{{{{SPACE}:5}}}}}}}}',
    f'team join {SPACE} {{u}}',
    f'team list {SPACE}',
    f'execute as {{u}} if entity @s[team={SPACE},scores={{{{{SPACE}=5}}}}]',
    'team leave {u}',
    'scoreboard players reset {u}',
    'say {u}',
    'execute as {u} run say hi',
    'execute as {u} run tag @s add seen',
    'execute as {u} if predicate {{type:"entity_properties",entity:"this",predicate:{{"minecraft:entity_type":"cow"}}}}',
    'fetchprofile entity {u}',
    'execute as {u} run loot give @p fish gameplay/fishing ~ ~ ~ mainhand',
    f'data modify storage {SPACE} from set from entity {{u}} Pos',
    f'data modify entity {{u}} data.copy set from block {X} {Y - 1} {Z + 1} Items',
    f'data modify entity {{u}} CustomName set string block {X} {Y - 1} {Z + 1} Items[0].id',
    f'data modify entity {{u}} CustomName set from entity @e[tag={SPACE}_near,distance=..20,limit=1] Tags[0]',
    'data get entity {u} CustomName',
    'data remove entity {u} CustomName',
    'tp @s ~ ~ ~ facing entity {u}',
    'data get entity @s Rotation',
    'tp @s ~ ~ ~ facing entity {u} eyes',
    'data get entity @s Rotation',
    'tp @s ~ ~ ~ 0 0',
    'tellraw @s {{"selector":"{u}"}}',
    'tellraw @s {{"nbt":"Pos[1]","entity":"{u}"}}',
    'ride {u} dismount',
    'ride {u} mount @s',
    'spreadplayers 0 0 1 4 false {u}',
    'execute in the_nether run tp {u} 8 200 8',
)
MOVES = (
    # The source's level is where `/tp` puts it.
    'tp {u} {x} 250 {z}',
    f'execute if entity @e[tag={SPACE},distance=0..]',
    'data get entity {u} Pos[1]',
    'execute in the_nether run data get entity {u} Pos[0]',
    'execute in the_nether run tp {u} 8 200 8',
    'tp @s {u}',
    'data get entity @s Pos[1]',
    'execute in overworld run tp @s {x} 250 {z}',
    'kill {u}',
    f'execute if entity @e[tag={SPACE}]',
    'data get entity {u} Pos[1]',
)


def text(n):
    return f'{0x50c1f0:08x}-0000-0000-0000-{n:012x}'


def cases(cmd, setup):
    """`EntitySelector.findEntities` asks each of `MinecraftServer.getAllLevels` for its UUID and takes the first
    entity, whatever level the command runs in."""
    chunk = [[(X >> 4) + dx, (Z >> 4) + dz] for dx in range(-2, 3) for dz in range(-2, 3)]
    ops = setup(f'/scoreboard objectives add {SPACE} dummy', f'/team add {SPACE}')
    ops += [cmd(f'/forceload add {X} {Z}', False), {'op': 'wait_chunks', 'chunks': chunk},
           cmd(f'/fill {X} {Y - 1} {Z} {X + 15} {Y - 1} {Z + 15} stone', expect_result=256)]
    ops += setup(f'/setblock {X} {Y - 1} {Z + 1} barrel{{Items:[{{Slot:0b,id:"stick",count:1}}]}}')
    ops += setup(f'/{THERE} forceload add 8 8', f'/{THERE} fill 0 199 0 15 210 15 air',
                 f'/{THERE} fill 0 198 0 15 198 15 stone', f'/{THERE} fill 0 199 0 15 199 15 stone', f'/{THERE} tp @s 8.5 200 8.5')
    ops += [{'op': 'wait_chunks', 'chunks': [[0, 0]]}, {'op': 'settle'},  # the Nether then ticks what arrives there
            *setup(f'/execute in overworld run tp @s {X + 8}.5 {Y} {Z + 13}.5'),
            {'op': 'wait_chunks', 'chunks': chunk}, {'op': 'settle'}]

    def summon(kind, nbt, n, where):
        tag = f'UUID:[I;{0x50c1f0},0,0,{n}],Tags:["{SPACE}"]' + (f',{nbt}' if nbt else '')
        return f'summon {kind} {where} {{{tag}}}'

    clear = setup('/kill @e[type=!player]', f'/{THERE} kill @e[type=!player]') + [{'op': 'tick', 'n': 2}]
    near = setup(f'/summon marker {X + 8} {Y} {Z + 12} {{Tags:["{SPACE}_near"]}}')
    for n, (kind, nbt, own) in enumerate(ENTITIES, 1):
        ops += near
        ops += [cmd(f'/{THERE} {summon(kind, nbt, n, "8 200 8")}', expect_result=1), {'op': 'tick', 'n': 1}]
        ops += [cmd('/' + line.format(u=text(n), x=X + 8, z=Z + 8)) for line in (*EVERY, *own, *MOVES)]
        ops += clear
    # The same UUID in two levels: the Overworld comes first, wherever the command runs.
    twice = len(ENTITIES) + 1
    ops += [cmd(f'/{THERE} {summon("marker", "", twice, "8 200 8")}', expect_result=1),
            cmd(f'/{summon("marker", "", twice, f"{X + 8} {Y} {Z + 8}")}', expect_result=1)]
    ops += [cmd(f'/{at}{line.format(u=text(twice))}') for at in ('', THERE + ' ')
            for line in ('data get entity {u} Pos[1]', 'kill {u}', 'data get entity {u} Pos[1]', 'kill {u}')]
    ops += clear
    # `ServerPlayer.setCamera` takes the spectator into its camera's level.
    watched = text(twice + 1)
    ops += setup(f'/{THERE} {summon("armor_stand", "NoGravity:1b", twice + 1, "8 200 8")}', '/gamemode spectator')
    ops += [cmd(f'/spectate {watched}'), {'op': 'tick', 'n': 2}]
    ops += [cmd(f'/data get entity @s {path}') for path in ('Dimension', 'Pos[0]', 'Pos[1]', 'Pos[2]')]
    ops += [cmd('/spectate'), *setup('/gamemode creative', f'/execute in overworld run tp @s {X + 8}.5 {Y} {Z + 13}.5')]
    ops += clear
    return ops + setup(f'/scoreboard objectives remove {SPACE}', f'/team remove {SPACE}', '/clear @s', f'/{THERE} forceload remove 8 8', f'/{THERE} fill 0 198 0 15 199 15 air',
                       f'/fill {X} {Y - 1} {Z} {X + 15} {Y - 1} {Z + 15} air', f'/forceload remove {X} {Z}')
