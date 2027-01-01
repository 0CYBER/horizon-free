"""`execute summon`: the rest of the command runs as the entity it made, whatever its kind (#32895)."""

GROUP = 'execute summon'

KINDS = ['area_effect_cloud', 'experience_orb', 'evoker_fangs', 'ominous_item_spawner', 'tnt', 'falling_block', 'arrow',
         'trident', 'firework_rocket', 'snowball', 'end_crystal', 'armor_stand', 'marker', 'item_display', 'interaction',
         'oak_boat', 'minecart', 'pig']
STORAGE = 'horizon:execute_summon'
DISC = 'minecraft:music_disc_cat'


def cases(cmd, setup):
    """`ExecuteCommand.spawnEntityAndRedirect` is `source.withEntity(SummonCommand.createEntity(..))`. Data packs use
    a cloud made this way to find a player by UUID: its `Owner` is written and `on origin` gives the player. The
    second part is such a pack: a thrown disc flies back to its owner and becomes an item again."""
    x0, y0, z0 = 9408, 250, 3616
    chunk = [[(x0 >> 4) + dx, (z0 >> 4) + dz] for dx in range(-2, 3) for dz in range(-2, 3)]
    cloud = '@n[type=area_effect_cloud,tag=es_owner]'
    disc = '@e[type=item_display,tag=es_disc,limit=1]'
    ops = [cmd(f'/forceload add {x0} {z0}', False), {'op': 'wait_chunks', 'chunks': chunk},
           cmd(f'/fill {x0} {y0 - 1} {z0} {x0 + 15} {y0 - 1} {z0 + 15} stone', expect_result=256)]
    ops += setup('/scoreboard objectives add es dummy', '/clear @s', '/gamemode survival @s',
                 f'/tp @s {x0 + 8}.5 {y0} {z0 + 8}.5 0 0', '/tick freeze')
    for kind in KINDS:
        made = f'@e[type={kind},tag=es_made]'
        ops += [cmd(f'/execute positioned {x0 + 2}.5 {y0 + 1} {z0 + 2}.5 summon {kind} run tag @s add es_made', expect_result=1),
                cmd(f'/execute if entity {made}', expect_result=1), *setup(f'/kill {made}')]
    ops += setup('/tick unfreeze')

    # The disc as its thrower held it.
    ops += setup(f'/item replace entity @s weapon.mainhand with {DISC}[!jukebox_playable,max_damage=20,damage=3,'
                 'custom_data={es_disc:{speed:1.5}},lore=["",{text:"Thrown",color:"gray"}]]',
                 f'/data modify storage {STORAGE} item set from entity @s SelectedItem',
                 f'/data modify storage {STORAGE} owner set from entity @s UUID', '/clear @s')
    stack = f'{DISC}[damage=4,max_damage=20,custom_data={{es_disc:{{speed:1.5}}}},!jukebox_playable]'

    def flight(steps, home=None):
        """A disc 3.7 blocks from the eyes (or from `home`) that goes 0.8 a tick."""
        ops = setup(f'/summon item_display {x0 + 11}.5 {y0 + 1} {z0 + 10}.5 {{Tags:["es_disc"],data:{{distance:0}},'
                    'item:{id:"minecraft:stone",count:1}}', f'/data modify entity {disc} data.item set from storage {STORAGE} item')
        if home:
            ops += setup(f'/data modify entity {disc} data.home set value {home}')
        for _ in range(steps):
            ops += setup(f'/kill {cloud}')
            ops.append(cmd(f'/execute as {disc} at @s summon area_effect_cloud run tag @s add es_owner', expect_result=1))
            if home:
                ops.append(cmd(f'/data modify entity {cloud} Pos set from entity {disc} data.home', expect_result=1))
            else:
                ops += [cmd(f'/data modify entity {cloud} Owner set from storage {STORAGE} owner', expect_result=1),
                        cmd(f'/execute as {cloud} on origin at @s anchored eyes positioned ^ ^ ^ run tp {cloud} ~ ~ ~',
                            expect_result=1)]
            ops += [cmd(f'/data get entity {cloud} Pos'), cmd(f'/rotate {disc} facing entity {cloud}'),
                    cmd(f'/execute as {disc} at @s run tp @s ^ ^ ^0.8', expect_result=1),
                    cmd(f'/data get entity {disc} Pos'), cmd(f'/data get entity {disc} Rotation'),
                    cmd(f'/execute as {disc} at @s if entity @n[type=area_effect_cloud,tag=es_owner,distance=..0.5]')]
        # One more point of damage, and the check whether that broke it.
        return ops + [*setup(f'/data modify storage {STORAGE} back set from entity {disc} data.item',
                             f'/data modify storage {STORAGE} back.components."minecraft:damage" set value 4'),
                      cmd(f'/execute store result score #max es run data get entity {disc} data.item.components."minecraft:max_damage"',
                          expect_result=20),
                      # No such path: the score becomes 0.
                      cmd(f'/execute store result score #max es run data get entity {disc} data.nothing'),
                      cmd('/scoreboard players get #max es')]

    def landed():
        return setup(f'/kill {cloud}', f'/kill {disc}', '/clear @s', '/kill @e[type=item]')

    def origin(run):
        return f'/execute as {cloud} on origin if entity @s[gamemode=!creative] at @s run {run}'

    # Into the main hand: an item at the owner's feet that takes the stack from the storage.
    ops += [*flight(4), cmd(origin('summon item ~ ~ ~ {PickupDelay:0,Tags:["es_back"],Item:{id:"minecraft:stone",count:1}}')),
            cmd(f'/data modify entity @n[type=item,tag=es_back] Item set from storage {STORAGE} back', expect_result=1),
            cmd(f'/execute if items entity @n[type=item,tag=es_back] contents {stack}', expect_result=1),
            {'op': 'players_tick', 'n': 2},
            cmd('/execute unless entity @e[type=item,tag=es_back]', expect_result=1),
            cmd(f'/execute if items entity @s weapon.mainhand {stack}', expect_result=1), *landed()]
    # Into the empty offhand, through the item of a display.
    shown = '@e[type=item_display,tag=es_shown,limit=1]'
    ops += [*flight(4), cmd('/execute unless data entity @s equipment.offhand', expect_result=1),
            cmd(origin('summon item_display ~ ~ ~ {Tags:["es_shown"]}')),
            cmd(f'/data modify entity {shown} item set from storage {STORAGE} back', expect_result=1),
            cmd(origin(f'item replace entity @s weapon.offhand from entity {shown} contents')),
            cmd(f'/execute if items entity @s weapon.offhand {stack}', expect_result=1),
            cmd('/execute if data entity @s equipment.offhand', expect_result=1), *setup(f'/kill {shown}'), *landed()]
    # Into the dispenser it came from, which has no owner to ask for.
    block = f'{x0 + 8} {y0 + 2} {z0 + 8}'
    ops += [*setup(f'/setblock {block} dispenser[facing=east]{{Items:[{{Slot:0b,id:"minecraft:stone",count:1}}]}}'),
            *flight(4, home=f'[{x0 + 8}.5d,{y0 + 1}.62d,{z0 + 8}.5d]'),
            *setup(f'/data modify storage {STORAGE} back.Slot set value 1b'),
            cmd(f'/execute at {cloud} positioned ~ ~0.88 ~ if block ~ ~ ~ dispenser unless data block ~ ~ ~ Items[{{Slot:1b}}] '
                f'run data modify block ~ ~ ~ Items append from storage {STORAGE} back', expect_result=1),
            cmd(f'/execute if items block {block} container.1 {stack}', expect_result=1),
            *setup(f'/setblock {block} air'), *landed()]
    return ops + setup(f'/data remove storage {STORAGE} item', f'/data remove storage {STORAGE} owner',
                       f'/data remove storage {STORAGE} back', '/scoreboard objectives remove es', '/gamemode creative @s',
                       '/tp @s 8.5 230 8.5 0 0', f'/fill {x0} {y0 - 1} {z0} {x0 + 15} {y0 - 1} {z0 + 15} air', f'/forceload remove {x0} {z0}')
